//! The conformance corpus of `docs/search-grammar.md`, run against the fixture
//! that document defines. Both are read from the document itself, so the two
//! cannot drift apart.

use std::collections::HashMap;
use std::sync::Arc;

use bridge::search::heads::{self, BLOCK_ROWS, Built};
use bridge::search::memory::Cancel;
use bridge::search::{self, Indexes, Members, Position, SearchError, Selection, SuggestField};
use cbformat::fixture::{Builder, TempDb, quiet};
use cbformat::movetable::{Color, END_OF_LINE, MOVES, Piece};
use cbformat::view::Base;

mod common;
use common::{DOC, WAIT_LIMIT, block, block_in, classic_fixture, fixture, lid, poll, put};

/// Whether this is the child that runs the test's body. A test that holds a
/// search and checks which one a newer one supersedes runs alone in a child
/// process of its own: the workers are the process's, and a held search that
/// met them taken by another test would answer busy, and sent again would be
/// a newer search (#238). Sparse files, and so those tests, need Unix.
#[cfg(unix)]
fn in_child(name: &str) -> bool {
    common::in_child(name, "BRIDGE_SEARCH_CHILD", &[])
}

/// `ask`, asked again while it answers `WorkersBusy`, up to [`WAIT_LIMIT`]:
/// the search workers are the process's, and this binary's other tests can
/// hold them for longer than a pass waits for one (`workers::WAIT`) on a
/// loaded machine, as heads' `asked()` and the library's `unbusy` know (#247,
/// #251). Busy is the bridge's answer to that, not the answer under test, and
/// a busy answer is never kept.
fn unbusy<T>(mut ask: impl FnMut() -> Result<T, SearchError>) -> Result<T, SearchError> {
    let answer = poll(WAIT_LIMIT, || match ask() {
        Err(SearchError::WorkersBusy) => None,
        answer => Some(answer),
    });
    answer.unwrap_or_else(|| panic!("every worker stayed taken for {WAIT_LIMIT:?}"))
}

#[test]
fn blocks_read_the_same_with_crlf_line_ends() {
    let crlf = DOC.replace('\n', "\r\n");
    for tag in ["fixture", "corpus"] {
        assert_eq!(block_in(&crlf, tag), block(tag), "{tag}");
    }
}

fn numbers(db: &Base, idx: &Indexes, q: &str) -> Result<Vec<u32>, String> {
    match unbusy(|| search::select(db, idx, Some(q), None, None)) {
        Ok((Selection::All { descending }, _)) => {
            let all = 1..=db.record_count();
            Ok(if descending { all.rev().collect() } else { all.collect() })
        }
        Ok((Selection::Numbers(v), _)) => Ok(v.to_vec()),
        Err(SearchError::Unsupported(q)) => Err(q),
        Err(e) => panic!("{e:?}"),
    }
}

/// The lines of the corpus whose result on `db` is not the one written.
fn corpus_failures(db: &Base, idx: &Indexes) -> Vec<String> {
    let lines = block("corpus");
    assert!(lines.len() > 50, "the corpus was read");
    let mut failures = Vec::new();
    let every: Vec<u32> = (1..=db.record_count()).collect();
    for line in lines {
        let (q, want) = line.rsplit_once("=>").unwrap();
        let (q, want) = (q.trim(), want.trim());
        let found = numbers(db, idx, q);
        // A position's few games are read and tested one by one (#422), with
        // the answers of a pass.
        if let Ok(pass) = &found
            && *pass != in_position(db, idx, q, &Found::of(&every)).0
        {
            failures.push(format!("{q:?}: other games in a position of every record than {pass:?}"));
        }
        let got = match found {
            Ok(v) if v.is_empty() => "none".to_string(),
            Ok(v) => v.iter().map(u32::to_string).collect::<Vec<_>>().join(" "),
            Err(qualifier) => format!("unsupported {qualifier}"),
        };
        if got != want {
            failures.push(format!("{q:?}: want {want}, got {got}"));
        }
    }
    failures
}

#[test]
fn the_conformance_corpus_holds() {
    let f = fixture("search-corpus", &[]);
    let db = Base::open(f.dir().join("db.2cbh")).unwrap();
    let failures = corpus_failures(&db, &Indexes::default());
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The same records written in the classic format give the same results:
/// its guiding text keeps its title in its text record, and its annotators
/// are a table of their own.
#[test]
fn the_conformance_corpus_holds_on_a_classic_copy() {
    let f = classic_fixture("search-corpus-classic", &[]);
    let db = Base::open(f.dir().join("db.cbh")).unwrap();
    let failures = corpus_failures(&db, &Indexes::default());
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The set the explorer narrows positions by (#268): the records a search
/// selects, which one pass finds and the next positions reuse under the
/// search's text, the latest four of them. A search without terms selects
/// none, and a qualifier only the Library has is refused as in a list.
#[test]
fn a_search_set_is_found_once_and_kept_with_the_latest() {
    let f = fixture("search-matching", &[]);
    let db = Base::open(f.dir().join("db.2cbh")).unwrap();
    let idx = Indexes::default();
    let set = unbusy(|| search::matching(&db, &idx, "tc:blitz")).unwrap().unwrap();
    assert_eq!(set.iter().collect::<Vec<_>>(), [7, 10]);
    let scanned = idx.scanned();
    assert!(scanned > 0);
    let again = unbusy(|| search::matching(&db, &idx, "  tc:blitz ")).unwrap().unwrap();
    assert!(std::sync::Arc::ptr_eq(&set, &again));
    assert_eq!(idx.scanned(), scanned, "a kept set needs no pass");
    assert!(unbusy(|| search::matching(&db, &idx, "sort:date")).unwrap().is_none());
    assert!(matches!(search::matching(&db, &idx, "tag:x"), Err(SearchError::Unsupported(q)) if q == "tag"));
    for q in ["tc:normal", "tc:rapid", "tc:corr", "whiteelo:2500.."] {
        unbusy(|| search::matching(&db, &idx, q)).unwrap();
    }
    let kept = idx.scanned();
    let after = unbusy(|| search::matching(&db, &idx, "tc:blitz")).unwrap().unwrap();
    assert!(!std::sync::Arc::ptr_eq(&set, &after), "four later searches pushed it out");
    assert!(idx.scanned() > kept);
    assert_eq!(after.iter().collect::<Vec<_>>(), [7, 10]);
}

/// A position of the records `games`, found after `before` ran, by a scan of
/// every game when `scans`.
struct Found<'a> {
    games: &'a [u32],
    scans: bool,
    before: &'a dyn Fn(),
}

impl<'a> Found<'a> {
    fn of(games: &'a [u32]) -> Found<'a> {
        Found { games, scans: false, before: &|| () }
    }
}

impl Position for Found<'_> {
    fn key(&self) -> u64 {
        self.games.iter().map(|&n| u64::from(n)).sum()
    }

    fn scans(&self) -> Result<bool, SearchError> {
        Ok(self.scans)
    }

    fn games(&self, _: &Cancel) -> Result<Members, SearchError> {
        (self.before)();
        let members = Members::new(self.games.iter().max().map_or(0, |&n| n as usize + 1))?;
        self.games.iter().for_each(|&n| assert!(members.insert(n)));
        Ok(members)
    }
}

/// A request superseded while its position's games are found, with nothing
/// left to look at after, answers `Superseded` (#422): with a search whose set
/// is kept, with another, with none, and for a position without games. Nothing
/// is kept of it.
#[test]
fn a_request_superseded_as_it_ends_is_not_answered() {
    let f = fixture("search-superseded-late", &[]);
    let db = Base::open(f.dir().join("db.2cbh")).unwrap();
    let idx = Indexes::default();
    unbusy(|| search::matching(&db, &idx, "tc:blitz")).unwrap();
    let newer = || drop(search::select(&db, &idx, Some(""), Some("tab"), None).unwrap());
    for q in [Some("tc:blitz"), Some("tc:rapid"), None] {
        for games in [&[3, 7, 10][..], &[]] {
            let list = |before: &dyn Fn()| {
                let position = Found { before, ..Found::of(games) };
                unbusy(|| search::select_position(&db, &idx, q, Some("tab"), None, &position))
            };
            let superseded = list(&newer).map(|_| ());
            assert!(matches!(superseded, Err(SearchError::Superseded)), "{q:?} {games:?}: {superseded:?}");
            let asked = std::cell::Cell::new(false);
            let (_, _, all) = list(&|| asked.set(true)).unwrap();
            assert!(asked.get(), "{q:?} {games:?}: what the superseded one found was kept");
            assert_eq!(all, games.len() as u64);
        }
    }
}

/// A list whose set is kept, and for which no worker came free as the games of
/// the set were replayed, answers so: it does not wait for one again (#422).
#[test]
fn a_list_waits_for_a_worker_once() {
    struct Waited;
    impl Position for Waited {
        fn key(&self) -> u64 {
            1
        }
        fn games(&self, _: &Cancel) -> Result<Members, SearchError> {
            panic!("another wait")
        }
        fn among(&self, _: &Members, _: &Cancel) -> Result<Option<(Members, u64)>, SearchError> {
            Err(SearchError::WorkersBusy)
        }
    }
    let f = fixture("search-waits-once", &[]);
    let db = Base::open(f.dir().join("db.2cbh")).unwrap();
    let idx = Indexes::default();
    unbusy(|| search::matching(&db, &idx, "tc:blitz")).unwrap();
    let found = search::select_position(&db, &idx, Some("tc:blitz"), None, None, &Waited).map(|_| ());
    assert!(matches!(found, Err(SearchError::WorkersBusy)), "{found:?}");
}

/// A sorted list with no room for its order beside what it found is found again
/// once the order is built, and only then: not where the order was kept from
/// the start, nor in number order, which needs none (#422).
#[test]
fn a_list_with_no_room_is_found_again_beside_its_order() {
    struct Full {
        key: u64,
        asked: std::cell::Cell<u32>,
    }
    impl Position for Full {
        fn key(&self) -> u64 {
            self.key
        }
        fn games(&self, _: &Cancel) -> Result<Members, SearchError> {
            self.asked.set(self.asked.get() + 1);
            let members = Members::new(12)?;
            assert!(members.insert(7));
            if self.asked.get() == 1 { Err(SearchError::Busy) } else { Ok(members) }
        }
    }
    let f = fixture("search-found-again", &[]);
    let db = Base::open(f.dir().join("db.2cbh")).unwrap();
    let idx = Indexes::default();
    let date = search::query::Sort::parse("date");
    for (key, sort, answered) in [(1, None, false), (2, date, true), (3, date, false)] {
        let full = Full { key, asked: Default::default() };
        let found = search::select_position(&db, &idx, None, None, sort, &full).map(|found| found.2);
        assert_eq!((found.ok(), full.asked.get()), (answered.then_some(1), 1 + u32::from(answered)), "list {key}");
    }
}

/// The numbers and the count before the search that `q` in `position` selects.
fn in_position(db: &Base, idx: &Indexes, q: &str, position: &Found<'_>) -> (Vec<u32>, u64) {
    let found = unbusy(|| search::select_position(db, idx, Some(q), None, None, position)).unwrap();
    let Selection::Numbers(numbers) = found.0 else { panic!("a search selects numbers") };
    (numbers.to_vec(), found.2)
}

/// The records that a search beside a position reads, and what it selects
/// (#422): the blocks that hold games of the position, but every record once
/// for a search that selects few games of the database by a single value in
/// each term, in a position whose games a scan would find. The set of such a
/// search is kept, and none is read while a set is, the explorer's too.
#[test]
fn a_position_reads_only_the_records_it_must() {
    const BLOCK: u32 = BLOCK_ROWS;
    const ALL: u32 = 2 * BLOCK + 3000;
    let mut b = Builder::new();
    let e4 = b.moves(1, &[MOVES, quiet(Color::White, Piece::Pawn, "e2", "e4"), END_OF_LINE]);
    for n in 1..=ALL {
        put(b.game(e4), 0x8a, &((n % 100) as i16).to_le_bytes());
    }
    b.lid(lid(&["x".to_string()], &[], &[]));
    let f = b.write("search-position-reads");
    let db = Base::open(f.dir().join("db.2cbh")).unwrap();
    let Built::Ready(rows) = heads::build_base(&db, 1, &f.dir().join("rows"), &|| true).unwrap() else {
        panic!("every record fits a row")
    };
    let idx = Indexes::default();
    idx.set_heads(Arc::new(rows));
    // The records that `q` reads among `count` games from record `first` on,
    // whose answer it checks.
    let reads = |q: &str, matches: fn(u32) -> bool, (first, count): (u32, usize), scans: bool| {
        let before = idx.scanned();
        let games: Vec<u32> = (first..).take(count).collect();
        let (found, all) = in_position(&db, &idx, q, &Found { scans, ..Found::of(&games) });
        let want: Vec<u32> = games.iter().copied().filter(|&n| matches(n % 100)).collect();
        assert!(found == want && all == games.len() as u64, "{q}: {} of {all}, not {}", found.len(), want.len());
        (idx.scanned() - before) as u32
    };
    let few = |moves| moves == 7;
    assert_eq!(reads("moves:7", few, (1, 0), false), 0, "no games");
    assert_eq!(reads("moves:7", few, (100, 1000), false), BLOCK, "games of one block");
    assert_eq!(reads("moves:7", few, (BLOCK, 2), false), 2 * BLOCK, "of two");
    assert_eq!(reads("moves:7", few, (ALL - 9, 10), false), 3000, "of the last");
    assert_eq!(reads("moves:7", few, (2, 1000), true), ALL, "a scan to save");
    assert_eq!(reads("moves:7", few, (3, 32_700), true), 0, "the set kept");
    assert_eq!(reads("moves:7", few, (4, 1000), false), 0, "the set kept");
    let half = |moves| moves >= 50;
    assert_eq!(reads("moves:50..", half, (1, 1000), true), BLOCK, "a broad search");
    assert_eq!(reads("moves:50..", half, (2, 1000), true), BLOCK, "whose set is not kept");
    unbusy(|| search::matching(&db, &idx, "moves:50..")).unwrap();
    assert_eq!(reads("moves:50..", half, (3, 1000), true), 0, "until the explorer keeps it");
    let two = |moves| moves == 8 || moves == 9;
    assert_eq!(reads("moves:8,9", two, (1, 1000), true), BLOCK, "two values in a term");
    // Two of every five games, which a sample at a fixed step could all miss.
    let fifths = |moves| moves % 5 >= 3;
    let q = format!("moves:{}", (0..100).filter(|m| m % 5 >= 3).map(|m| m.to_string()).collect::<Vec<_>>().join(","));
    assert_eq!(reads(&q, fifths, (1, 1000), true), BLOCK, "a kind that repeats");
    // Without the rows, the database's own records are read, a batch each, and
    // no sample of them tells a narrow search.
    let plain = Indexes::default();
    for scans in [false, true] {
        let before = plain.scanned();
        let games = [107, 108, 109 + u32::from(scans)];
        let (found, all) = in_position(&db, &plain, "moves:7", &Found { scans, ..Found::of(&games) });
        assert_eq!((found.as_slice(), all), (&[107][..], 3));
        assert!((1..=u64::from(BLOCK)).contains(&(plain.scanned() - before)), "scans {scans}");
    }
    // Games past the records read, as of a file cut short, are not selected.
    let (found, all) = in_position(&db, &plain, "moves:7,55", &Found::of(&[7, 8, ALL + 100, ALL + 107]));
    assert_eq!((found.as_slice(), all), (&[7][..], 4));
}

/// [`unbusy`] asks a call again while it answers `WorkersBusy`, returns the
/// first answer that is not busy, and passes any other error through. A real
/// busy answer comes only after the product's `workers::WAIT` (5 s): with the
/// one worker of a child held while a search started, the search failed 3 of
/// 3 on `WorkersBusy` without [`unbusy`] and passed 3 of 3 with it. That
/// reproduction costs the binary 5 s a run, which no load can slow, so it was
/// kept out of the suite; heads' `a_query_answered_busy_is_asked_again`
/// shows the product's busy answer itself.
#[test]
fn unbusy_asks_again_while_the_workers_are_busy() {
    // Counted here, not in a static the binary's other tests also add to.
    let mut calls = 0;
    let answer = unbusy(|| {
        calls += 1;
        if calls <= 3 { Err(SearchError::WorkersBusy) } else { Ok(7) }
    });
    assert!(matches!(answer, Ok(7)), "{answer:?}");
    assert_eq!(calls, 4, "each busy answer was asked again, and the first other answer kept");
    assert!(matches!(unbusy(|| Err::<(), _>(SearchError::Superseded)), Err(SearchError::Superseded)));
}

#[test]
fn results_are_cached_and_the_url_sort_wins() {
    let f = fixture("search-cache", &[]);
    let db = Base::open(f.dir().join("db.2cbh")).unwrap();
    let idx = Indexes::default();
    let first = unbusy(|| search::select(&db, &idx, Some("player:morphy sort:white"), None, None)).ok().unwrap();
    let again = unbusy(|| search::select(&db, &idx, Some("player:morphy sort:white"), None, None)).ok().unwrap();
    let (Selection::Numbers(a), Selection::Numbers(b)) = (first.0, again.0) else { panic!("numbers expected") };
    assert!(std::sync::Arc::ptr_eq(&a, &b), "the second request reuses the first result");
    // The URL's sort wins over the query's token.
    let by_param = unbusy(|| {
        search::select(&db, &idx, Some("player:morphy sort:white"), None, search::query::Sort::parse("number-desc"))
    });
    let Ok((Selection::Numbers(v), sort)) = by_param else { panic!("numbers expected") };
    assert_eq!((v.as_slice(), sort.name().as_str()), (&[9, 3, 2, 1][..], "number-desc"));
}

#[test]
fn suggestions_by_prefix_and_count() {
    let f = fixture("search-suggest", &[]);
    let db = Base::open(f.dir().join("db.2cbh")).unwrap();
    let idx = Indexes::default();
    let s = |field, prefix: &str| -> HashMap<String, u32> {
        suggested(&db, &idx, field, prefix, 20).unwrap().into_iter().collect()
    };
    let ordered = |field, prefix: &str| -> Vec<(String, u32)> { suggested(&db, &idx, field, prefix, 20).unwrap() };
    assert_eq!(ordered(SuggestField::Player, "m"), [("Morphy, Paul".to_string(), 4), ("Tal, Mikhail".to_string(), 2)]);
    assert_eq!(ordered(SuggestField::Player, "LA"), [("Lasker, Emanuel".to_string(), 4)]);
    assert_eq!(s(SuggestField::Player, "mik").get("Tal, Mikhail"), Some(&2));
    // Nimzowitsch annotated two games but played none.
    assert!(!s(SuggestField::Player, "n").contains_key("Nimzowitsch, Aron"));
    assert_eq!(ordered(SuggestField::Annotator, "n"), [("Nimzowitsch, Aron".to_string(), 2)]);
    assert_eq!(ordered(SuggestField::Annotator, "t"), [("Tal, Mikhail".to_string(), 1)]);
    // The guiding text in London is not counted.
    assert_eq!(ordered(SuggestField::Event, "l"), [("London".to_string(), 1)]);
    assert_eq!(ordered(SuggestField::Event, "st"), [("St Petersburg".to_string(), 3)]);
    let all = ordered(SuggestField::Player, "a");
    assert_eq!(all, [("Anderssen, Adolf".to_string(), 3)]);
    assert_eq!(suggested(&db, &idx, SuggestField::Event, "", 1).unwrap().len(), 1, "limit applies");
}

/// Guiding texts and analyses have header layouts of their own: they are found
/// and sorted by their title and author, an analysis by its date and moves too
/// (#349), and any field only games have leaves them out.
#[test]
fn texts_and_analyses_by_their_own_layout() {
    let extra = [
        "11 | analysis | - | - | Morphy's openings | 1914.05.01 | - | * | - | 40 | 0 | 0 | Tal, Mikhail | -",
        "12 | text     | - | - | Aaa survey        | ????.??.?? | - | * | - | 0 | 0 | 0 | Steinitz, Wilhelm | -",
    ];
    let f = fixture("search-other", &extra);
    let db = Base::open(f.dir().join("db.2cbh")).unwrap();
    let idx = Indexes::default();
    let q = |text: &str| numbers(&db, &idx, text).unwrap();
    assert_eq!(q("openings"), [11], "a word finds the title");
    assert_eq!(q("morphy"), [1, 2, 3, 9, 11], "and a title that names a player");
    assert_eq!(q("event:survey"), [12]);
    assert_eq!(q("annotator:tal"), [10, 11], "the author is the annotator");
    assert_eq!(q("steinitz"), [4, 9, 12], "a word finds the author");
    assert_eq!(q("player:tal"), [7, 10], "players are game fields");
    assert_eq!(q("-result:1-0 steinitz"), [4], "a game-only term leaves them out, negated too");
    assert_eq!(q("-result:1-0 openings"), Vec::<u32>::new(), "an analysis no less than a guiding text");
    assert_eq!(q("sort:tournament")[..3], [12, 8, 9], "titles sort among tournaments");
    assert_eq!(q("sort:annotator")[7..], [3, 5, 12, 10, 11], "authors sort as annotators");
    assert_eq!(q("sort:white")[..3], [8, 11, 12], "no other key: first ascending, by number");
    // An analysis has a date and moves, a guiding text neither (#349).
    assert_eq!(q("date:1914"), [5, 6, 11]);
    assert_eq!(q("date:1914 openings"), [11]);
    assert_eq!(q("date:1914,3000,>=3001"), [5, 6, 11], "any date of a term");
    assert_eq!(q("-date:1914"), [1, 2, 3, 4, 7, 9, 10], "negated, the text is still left out");
    assert_eq!(q("moves:>=40"), [3, 4, 10, 11]);
    assert_eq!(q("-moves:>=40"), [1, 2, 5, 6, 7, 9]);
    assert_eq!(q("date:1914 result:*"), Vec::<u32>::new(), "a game-only term still leaves the analysis out");
    assert_eq!(q("sort:date"), [10, 7, 6, 11, 5, 4, 3, 2, 1, 8, 9, 12], "dates sort among the games'");
    assert_eq!(q("sort:moves"), [4, 10, 3, 11, 5, 6, 2, 9, 1, 7, 8, 12]);
    // Neither is counted for suggestions.
    let annotators = suggested(&db, &idx, SuggestField::Annotator, "t", 20).unwrap();
    assert_eq!(annotators, [("Tal, Mikhail".to_string(), 1)]);
    assert!(suggested(&db, &idx, SuggestField::Event, "aaa", 20).unwrap().is_empty());
}

/// Suggestions as (name, games) pairs.
fn suggested(
    db: &Base,
    idx: &Indexes,
    field: SuggestField,
    prefix: &str,
    limit: usize,
) -> Result<Vec<(String, u32)>, SearchError> {
    unbusy(|| search::suggest(db, idx, field, prefix, limit))
        .map(|list| list.iter().map(|s| (s.name.clone(), s.games)).collect())
}

type Edit<'a> = &'a dyn Fn(&mut [u8; 192]);

/// A database of games sharing one move record, each header set by its edit,
/// with `players` as player entities 0, 1, … and no tournaments.
fn raw_db(name: &str, players: &[&str], edits: &[Edit<'_>]) -> TempDb {
    let mut b = Builder::new();
    let e4 = b.moves(1, &[MOVES, quiet(Color::White, Piece::Pawn, "e2", "e4"), END_OF_LINE]);
    for edit in edits {
        edit(b.game(e4));
    }
    let players: Vec<String> = players.iter().map(|p| p.to_string()).collect();
    b.lid(lid(&players, &[], &[]));
    b.write(name)
}

fn set_i64(rec: &mut [u8; 192], at: usize, v: i64) {
    put(rec, at, &v.to_le_bytes());
}

fn sorted(db: &Base, idx: &Indexes, sort: &str) -> Vec<u32> {
    numbers(db, idx, &format!("sort:{sort}")).unwrap()
}

/// Names are matched and told apart in full, however long: two names that
/// share 140 bytes and differ at the end are both found and both suggested.
#[test]
fn long_names_are_matched_and_suggested_in_full() {
    let (a, b) = (format!("{}SuffixA", "é".repeat(70)), format!("{}SuffixB", "é".repeat(70)));
    let f = raw_db(
        "search-long-names",
        &[&a, &b],
        &[&|r| (set_i64(r, 0x18, 0), set_i64(r, 0x20, 0)).1, &|r| (set_i64(r, 0x18, 1), set_i64(r, 0x20, 1)).1],
    );
    let db = Base::open(f.dir().join("db.2cbh")).unwrap();
    let idx = Indexes::default();
    assert_eq!(numbers(&db, &idx, "player:suffixa").unwrap(), [1]);
    assert_eq!(numbers(&db, &idx, "player:SuffixB").unwrap(), [2]);
    assert_eq!(suggested(&db, &idx, SuggestField::Player, "éé", 20).unwrap(), [(a, 1), (b, 1)]);
}

/// ECO codes sort as shown: ChessBase's hidden sub-code does not order two
/// games with the same code, which stay in number order both ways.
#[test]
fn equal_eco_codes_keep_number_order() {
    let eco = |v: u16| move |r: &mut [u8; 192]| put(r, 0x80, &v.to_le_bytes());
    let (b52_2, b52_1, a00) = (eco(153 * 128 + 2), eco(153 * 128 + 1), eco(128));
    let f = raw_db("search-eco-sub", &["x"], &[&b52_2, &b52_1, &a00]);
    let db = Base::open(f.dir().join("db.2cbh")).unwrap();
    let idx = Indexes::default();
    assert_eq!(numbers(&db, &idx, "eco:B52").unwrap(), [1, 2]);
    assert_eq!(sorted(&db, &idx, "eco"), [3, 1, 2]);
    assert_eq!(sorted(&db, &idx, "eco-desc"), [1, 2, 3]);
}

/// An empty name, a missing entity and a record without the field all sort as
/// the same empty key, in number order.
#[test]
fn empty_and_missing_names_share_a_rank() {
    let empty = |r: &mut [u8; 192]| set_i64(r, 0x18, 0);
    let missing = |r: &mut [u8; 192]| set_i64(r, 0x18, -1);
    let named = |r: &mut [u8; 192]| set_i64(r, 0x18, 1);
    let text = |r: &mut [u8; 192]| r[0] |= 2;
    let f = raw_db("search-empty-names", &["", "Zed"], &[&empty, &missing, &named, &text]);
    let db = Base::open(f.dir().join("db.2cbh")).unwrap();
    let idx = Indexes::default();
    assert_eq!(sorted(&db, &idx, "white"), [1, 2, 4, 3]);
    assert_eq!(sorted(&db, &idx, "white-desc"), [3, 1, 2, 4]);
}

/// Two entities with one name are one suggestion, and a game that has that
/// name on both sides counts once.
#[test]
fn a_game_counts_once_per_name() {
    let both = |r: &mut [u8; 192]| (set_i64(r, 0x18, 0), set_i64(r, 0x20, 1)).1;
    let f = raw_db("search-same-name", &["Same, Person", "Same, Person"], &[&both]);
    let db = Base::open(f.dir().join("db.2cbh")).unwrap();
    let idx = Indexes::default();
    assert_eq!(numbers(&db, &idx, "player:same").unwrap(), [1]);
    assert_eq!(suggested(&db, &idx, SuggestField::Player, "same", 20).unwrap(), [("Same, Person".into(), 1)]);
}

/// A sort order that could never fit in the memory budget is refused before
/// anything is allocated: 200 million records need 2.4 GB to sort. Sparse
/// files need Unix.
#[cfg(unix)]
#[test]
fn a_sort_that_cannot_fit_is_refused_up_front() {
    let f = common::sparse("search-too-large", 200_000_000);
    let db = Base::open(f.dir().join("db.2cbh")).unwrap();
    let idx = Indexes::default();
    assert!(matches!(
        search::select(&db, &idx, None, None, search::query::Sort::parse("date")),
        Err(SearchError::TooLarge)
    ));
    // Refused before it reads: a bound on the time it took stood for this,
    // and failed on a loaded machine however little was done (#238).
    assert_eq!(idx.scanned(), 0, "not a record was read");
}

/// A newer search on the same database stops the one still scanning, each of
/// its workers at its next batch: the first, having read a part of the
/// database, answers `Superseded` while the second waits at its start, before
/// it reads a record. Sparse files need Unix.
#[cfg(unix)]
#[test]
fn a_newer_search_stops_the_older_one() {
    if !in_child("a_newer_search_stops_the_older_one") {
        return;
    }
    const RECORDS: u64 = 8_000_000;
    let f = common::sparse("search-superseded", RECORDS);
    let db = std::sync::Arc::new(Base::open(f.dir().join("db.2cbh")).unwrap());
    let idx = std::sync::Arc::new(Indexes::default());
    let run = |q: &'static str| {
        let (db, idx) = (db.clone(), idx.clone());
        std::thread::spawn(move || {
            let r = search::select(&db, &idx, Some(q), Some("tab"), None);
            r.map(|(selection, _)| matches!(selection, Selection::Numbers(ref v) if v.is_empty()))
        })
    };
    let first = run("needle");
    common::until("the first search read a record", WAIT_LIMIT, || idx.scanned() > 0);
    // The second is the newest in the stream as it waits at its start,
    // having read nothing, until it is let go.
    let held = idx.gate().hold(1);
    let second = run("other");
    assert!(held.arrived(1, WAIT_LIMIT));
    let superseded = idx.scanned();
    let first = first.join().unwrap();
    assert!(matches!(first, Err(SearchError::Superseded)), "{first:?}");
    let first_read = idx.scanned();
    let batch = search::BATCH_BYTES / cbformat::v2::HEADER_RECORD_SIZE;
    let batches = (search::workers::threads() * batch) as u64;
    assert!(
        first_read - superseded <= batches,
        "the first search read {} records once superseded, more than a batch of each worker",
        first_read - superseded
    );
    assert!(first_read < RECORDS, "the first search read all {RECORDS} records");
    drop(held);
    let second = second.join().unwrap();
    assert!(matches!(second, Ok(true)), "the second search, let go, finds nothing: {second:?}");
}

/// Names sort ignoring case only: `alpha` and `ALPHA` are one key, so their
/// games stay in number order in both directions.
#[test]
fn names_sort_ignoring_case() {
    let white = |id: i64| move |r: &mut [u8; 192]| (set_i64(r, 0x18, id), set_i64(r, 0x20, -1)).1;
    let (alpha, upper, zulu) = (white(0), white(1), white(2));
    let f = raw_db("search-case", &["alpha", "ALPHA", "zulu"], &[&zulu, &alpha, &upper]);
    let db = Base::open(f.dir().join("db.2cbh")).unwrap();
    let idx = Indexes::default();
    assert_eq!(sorted(&db, &idx, "white"), [2, 3, 1]);
    assert_eq!(sorted(&db, &idx, "white-desc"), [1, 2, 3]);
    // Suggestions still tell the two spellings apart.
    let s = suggested(&db, &idx, SuggestField::Player, "alp", 20).unwrap();
    assert_eq!(s, [("ALPHA".into(), 1), ("alpha".into(), 1)]);
}

/// Of many matching names only the best `limit` come back, in order: most
/// games first, then by name.
#[test]
fn suggestions_keep_the_best_of_many() {
    const NAMES: usize = 20_000;
    let names: Vec<String> = (0..NAMES).map(|i| format!("a{i:06}")).collect();
    let refs: Vec<&str> = names.iter().map(String::as_str).collect();
    // One game each, a second game for every 1,000th name.
    let player = |i: usize| move |r: &mut [u8; 192]| (set_i64(r, 0x18, i as i64), set_i64(r, 0x20, i as i64)).1;
    let edits: Vec<_> = (0..NAMES).chain((999..NAMES).step_by(1000)).map(player).collect();
    let edits: Vec<Edit<'_>> = edits.iter().map(|e| e as Edit<'_>).collect();
    let f = raw_db("search-top", &refs, &edits);
    let db = Base::open(f.dir().join("db.2cbh")).unwrap();
    let idx = Indexes::default();
    let s = suggested(&db, &idx, SuggestField::Player, "a", 20).unwrap();
    let want: Vec<(String, u32)> = (999..NAMES)
        .step_by(1000)
        .map(|i| (format!("a{i:06}"), 2))
        .chain((0..).filter(|i| i % 1000 != 999).map(|i| (format!("a{i:06}"), 1)))
        .take(20)
        .collect();
    assert_eq!(s, want);
    assert_eq!(suggested(&db, &idx, SuggestField::Player, "a01", 3).unwrap().len(), 3);
}

/// A search started without a stream is never superseded; one in a stream
/// is, by any later request with `q` in the same stream, an empty one too.
#[cfg(unix)]
#[test]
fn only_the_same_stream_supersedes() {
    if !in_child("only_the_same_stream_supersedes") {
        return;
    }
    let f = common::sparse("search-streams", 100_000);
    let db = std::sync::Arc::new(Base::open(f.dir().join("db.2cbh")).unwrap());
    let idx = std::sync::Arc::new(Indexes::default());
    let held = idx.gate().hold(2);
    let run = |q: &'static str, stream: Option<&'static str>| {
        let (db1, idx1) = (db.clone(), idx.clone());
        std::thread::spawn(move || search::select(&db1, &idx1, Some(q), stream, None).map(|_| ()))
    };
    let named = run("needle", Some("tab"));
    assert!(held.arrived(1, WAIT_LIMIT));
    let unnamed = run("pin", None);
    assert!(held.arrived(2, WAIT_LIMIT));
    assert!(search::select(&db, &idx, Some(""), Some("tab"), None).is_ok(), "an empty q");
    drop(held);
    assert!(matches!(named.join().unwrap(), Err(SearchError::Superseded)));
    assert!(unnamed.join().unwrap().is_ok());
}

/// Suggestions, name searches and name sorts agree between a 2CBH and a
/// classic copy of the fixture with more guiding texts, whose titles and
/// authors the two formats keep in different places.
#[test]
fn classic_and_2cbh_copies_agree() {
    let extra = [
        "11 | text | - | - | Aaa survey | ????.??.?? | - | * | - | 0 | 0 | 0 | Steinitz, Wilhelm | -",
        "12 | game | Tal, Mikhail | Morphy, Paul | Aaa survey | 1960.05.07 | 3 | 1-0 | A00 | 12 | 2700 | 0 | Tal, Mikhail | normal",
        "13 | text | - | - | Zugzwang | ????.??.?? | - | * | - | 0 | 0 | 0 | - | -",
    ];
    let (f2, fc) = (fixture("search-pair-2cbh", &extra), classic_fixture("search-pair-cbh", &extra));
    let two = Base::open(f2.dir().join("db.2cbh")).unwrap();
    let classic = Base::open(fc.dir().join("db.cbh")).unwrap();
    let (i2, ic) = (Indexes::default(), Indexes::default());
    for field in [SuggestField::Player, SuggestField::Event, SuggestField::Annotator] {
        for prefix in ["", "a", "c", "l", "m", "mik", "n", "p", "r", "s", "st", "t", "w", "z"] {
            let (a, b) = (suggested(&two, &i2, field, prefix, 20), suggested(&classic, &ic, field, prefix, 20));
            assert_eq!(a.unwrap(), b.unwrap(), "{field:?} {prefix:?}");
        }
    }
    let queries = [
        "survey",
        "zugzwang",
        "event:survey",
        "annotator:steinitz",
        "annotator:tal",
        "steinitz",
        "tal",
        "-annotator:nimzo",
        "result:1-0 tal",
        "sort:tournament",
        "sort:tournament-desc",
        "sort:annotator",
        "sort:annotator-desc",
        "sort:white",
        "sort:black-desc",
        "sort:date",
        "sort:round",
        "sort:eco-desc",
        "player:tal sort:tournament",
    ];
    for q in queries {
        assert_eq!(numbers(&two, &i2, q), numbers(&classic, &ic, q), "{q}");
    }
    assert_eq!(numbers(&classic, &ic, "event:survey").unwrap(), [11, 12]);
    assert_eq!(numbers(&classic, &ic, "annotator:steinitz").unwrap(), [11]);
    assert_eq!(numbers(&classic, &ic, "sort:tournament").unwrap()[..3], [11, 12, 8], "titles sort among tournaments");
    assert_eq!(suggested(&classic, &ic, SuggestField::Annotator, "t", 20).unwrap(), [("Tal, Mikhail".into(), 2)]);
}
