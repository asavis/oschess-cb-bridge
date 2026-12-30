//! The search memory budget is process-wide, so taking most of it on purpose
//! has its own test binary. Sparse files need a Unix file system.
#![cfg(unix)]

use std::sync::Arc;

use bridge::search::heads::{self, Built};
use bridge::search::memory::{Cancel, Hold, budget, evict_all, held};
use bridge::search::query::Sort;
use bridge::search::workers::{taken, threads};
use bridge::search::{self, BATCH_BYTES, Indexes, Members, Position, SearchError, Selection, SuggestField, Suggestion};
use cbformat::fixture::{Builder, lid_with, quiet, strings};
use cbformat::movetable::{Color, END_OF_LINE, MOVES, Piece};
use cbformat::v2::HEADER_RECORD_SIZE;
use cbformat::view::Base;

mod common;
use common::put;

/// The budget is one per process: its checks run one after another.
#[test]
fn the_search_budget() {
    retained_orders_are_evicted_and_a_full_budget_answers_busy();
    suggestion_copies_hold_their_bytes();
    concurrent_searches_share_the_workers_and_the_budget();
    a_search_in_a_position_needs_no_room_for_more_than_it_answers();
}

/// A position of the games `games` of a database of `records`, whose finding
/// takes `room` bytes besides their set, for which no sort order gives way,
/// and those among the games of a search `counts` more, for which one does.
struct Found {
    games: std::ops::RangeInclusive<u32>,
    records: u32,
    room: usize,
    counts: usize,
    scans: bool,
}

impl Position for Found {
    fn key(&self) -> u64 {
        u64::from(*self.games.end())
    }

    fn scans(&self) -> Result<bool, SearchError> {
        Ok(self.scans)
    }

    fn room(&self) -> usize {
        self.room + self.counts
    }

    fn games(&self, _: &Cancel) -> Result<Members, SearchError> {
        let _room = Hold::reserve_sparing(self.room)?;
        let members = Members::new(self.records as usize + 1)?;
        self.games.clone().for_each(|n| assert!(members.insert(n)));
        Ok(members)
    }

    fn among(&self, selected: &Members, _: &Cancel) -> Result<Option<(Members, u64)>, SearchError> {
        if self.counts == 0 {
            return Ok(None);
        }
        let _room = Hold::reserve_sparing(self.room)?;
        let _counts = Hold::reserve(self.counts)?;
        let members = Members::new(self.records as usize + 1)?;
        self.games.clone().filter(|&n| selected.contains(n)).for_each(|n| assert!(members.insert(n)));
        Ok(Some((members, self.games.clone().count() as u64)))
    }
}

/// A search beside a position is answered wherever there is room for the
/// position's set, and one worker's buffer where the position has games to
/// test, and the set kept of a search gives way to finding them (#422).
#[allow(clippy::reversed_empty_ranges)]
fn a_search_in_a_position_needs_no_room_for_more_than_it_answers() {
    const RECORDS: u32 = 1_000_000;
    const SET: usize = RECORDS as usize / 8;
    let mut b = Builder::new();
    let e4 = b.moves(1, &[MOVES, quiet(Color::White, Piece::Pawn, "e2", "e4"), END_OF_LINE]);
    b.game(e4);
    let f = b.write("budget-position");
    let file = std::fs::OpenOptions::new().write(true).open(f.dir().join("db.2cbh")).unwrap();
    file.set_len((u64::from(RECORDS) + 1) * 192).unwrap();
    let db = Base::open(f.dir().join("db.2cbh")).unwrap();
    let idx = Indexes::shared();
    let ask = |q: &str, position: &Found| {
        search::select_position(&db, &idx, Some(q), None, None, position).map(|found| match found.0 {
            Selection::Numbers(numbers) => (numbers.len(), found.2),
            _ => panic!("a search selects numbers"),
        })
    };
    let absent = Found { games: 1..=0, records: RECORDS, room: 0, counts: 0, scans: false };
    let taken = Hold::reserve(budget() - held() - SET - 1024).unwrap();
    assert_eq!(ask("moves:0..", &absent).unwrap(), (0, 0));
    drop(taken);

    let one = |games, room, scans| Found { games, records: RECORDS, room, counts: 0, scans };
    let taken = Hold::reserve(budget() - held() - SET - BATCH_BYTES - 1024).unwrap();
    for (games, scans) in [(1..=40, false), (1..=41, true)] {
        let count = u64::from(*games.end());
        assert_eq!(ask("moves:7", &one(games, 0, scans)).unwrap(), (0, count), "scans {scans}");
    }
    drop(taken);

    // The set of the search is kept, and then there is no room to find the
    // position's games beside it.
    assert_eq!(search::matching(&db, &idx, "moves:7").unwrap().unwrap().count(), 0);
    let free = BATCH_BYTES + 3 * SET;
    let taken = Hold::reserve(budget() - held() - free).unwrap();
    assert_eq!(ask("moves:7", &one(1..=60, free - SET / 2, true)).unwrap(), (0, 60));
    drop(taken);
}

/// A search in a sort order that is kept is answered in it wherever there is
/// room for a worker's buffer and the matches: neither the set of the matches
/// nor one kept of the search evicts the order, which there would be no room
/// to build again (#422). It runs in a child with a 16 MiB budget and one
/// worker.
#[test]
fn a_kept_order_is_not_evicted_for_a_set() {
    let env = [("OSCHESS_BRIDGE_SEARCH_MIB", "16"), ("OSCHESS_BRIDGE_THREADS", "1")];
    if !common::in_child("a_kept_order_is_not_evicted_for_a_set", "BRIDGE_SEARCH_BUDGET_CHILD", &env) {
        return;
    }
    const RECORDS: u32 = 800_000;
    const SET: usize = (RECORDS as usize + 1).div_ceil(64) * 8;
    let mut b = Builder::new();
    let e4 = b.moves(1, &[MOVES, quiet(Color::White, Piece::Pawn, "e2", "e4"), END_OF_LINE]);
    let game = b.game(e4);
    put(game, 0x8a, &77i16.to_le_bytes());
    put(game, 0x18, &500i64.to_le_bytes());
    b.lid(lid_with(64, 1_000, &[(0, 500, strings(&["Solo", "Ann"]))]));
    let f = b.write("budget-kept-order");
    let file = std::fs::OpenOptions::new().write(true).open(f.dir().join("db.2cbh")).unwrap();
    file.set_len((u64::from(RECORDS) + 1) * 192).unwrap();
    let db = Base::open(f.dir().join("db.2cbh")).unwrap();
    let Built::Ready(rows) = heads::build_base(&db, 1, &f.dir().join("rows"), &|| true).unwrap() else {
        panic!("every record fits a row")
    };
    let idx = Indexes::shared();
    idx.set_heads(Arc::new(rows));
    let date = Sort::parse("date");
    drop(search::select(&db, &idx, None, None, date).unwrap());
    let numbers = |found| match found {
        Selection::Numbers(numbers) => numbers.to_vec(),
        _ => panic!("a search selects numbers"),
    };

    // Room for the buffer and most of a set.
    let taken = Hold::reserve_quietly(budget() - held() - BATCH_BYTES - SET * 3 / 4).unwrap();
    let before = idx.scanned();
    let found = search::select(&db, &idx, Some("moves:77"), None, date).unwrap();
    assert_eq!((numbers(found.0), idx.scanned() - before), (vec![1], u64::from(RECORDS)), "one pass");
    drop(taken);

    // Room for the buffer and a set, but not for the players that the search
    // finds beside them, a bit each.
    drop(search::select(&db, &idx, Some("white:Missing"), None, date).unwrap());
    let taken = Hold::reserve_quietly(budget() - held() - BATCH_BYTES - SET - 64).unwrap();
    let before = idx.scanned();
    let found = search::select(&db, &idx, Some("white:Solo"), None, date).unwrap();
    assert_eq!((numbers(found.0), idx.scanned() - before), (vec![1], u64::from(RECORDS)), "one pass");
    drop(taken);

    // Room for the buffer and the position's set, and half of another.
    let taken = Hold::reserve_quietly(budget() - held() - BATCH_BYTES - SET * 3 / 2).unwrap();
    let before = idx.scanned();
    let position = Found { games: 1..=50, records: RECORDS, room: 0, counts: 0, scans: true };
    let found = search::select_position(&db, &idx, Some("moves:77"), None, date, &position).unwrap();
    assert_eq!((numbers(found.0), found.2), (vec![1], 50));
    assert_eq!(idx.scanned() - before, u64::from(heads::BLOCK_ROWS), "the position's block");
    drop(taken);

    // Room to find the position's games beside the set kept of the search or
    // not, and to count them besides or not: the set gives way, unless there
    // is room for all of it.
    let room = BATCH_BYTES + 3 * SET;
    let position = Found { games: 1..=50, records: RECORDS, room, counts: SET / 2, scans: true };
    for quarters in 4..=16 {
        evict_all();
        drop(search::select(&db, &idx, None, None, date).unwrap());
        let free = room + quarters * SET / 4 + 1024;
        let taken = budget() - held() - free;
        assert_eq!(search::matching(&db, &idx, "moves:77").unwrap().unwrap().count(), 1);
        let taken = Hold::reserve_quietly(taken).unwrap();
        let before = idx.scanned();
        let found = search::select_position(&db, &idx, Some("moves:77"), None, date, &position).unwrap();
        assert_eq!((numbers(found.0), found.2), (vec![1], 50), "{quarters} quarters of a set");
        // The set in use, the one found and the answer, beside the replay.
        let read = if quarters >= 14 { 0 } else { u64::from(heads::BLOCK_ROWS) };
        assert_eq!(idx.scanned() - before, read, "{quarters} quarters of a set");
        drop(taken);
    }

    // Room for a sort order to be built, but not beside the games of a
    // position: it is built alone, and they are found again.
    const BUILD: usize = RECORDS as usize * 12 + BATCH_BYTES;
    let half = Found { games: 1..=RECORDS / 2, records: RECORDS, room: 0, counts: 0, scans: true };
    let list = |sort, position| {
        search::select_position(&db, &idx, None, None, sort, position).map(|found| numbers(found.0).len()).unwrap()
    };
    evict_all();
    let taken = Hold::reserve_quietly(budget() - held() - BUILD - 2 * SET).unwrap();
    assert_eq!(list(date, &half), RECORDS as usize / 2);
    drop(taken);

    // A list found before gives way to finding a position's games, and the
    // order stays.
    evict_all();
    drop(search::select(&db, &idx, None, None, date).unwrap());
    assert_eq!(list(None, &half), RECORDS as usize / 2);
    let taken = Hold::reserve_quietly(budget() - held() - SET).unwrap();
    let before = idx.scanned();
    let position = Found { games: 1..=52, records: RECORDS, room: 1 << 20, counts: 0, scans: false };
    assert_eq!((list(date, &position), idx.scanned() - before), (52, 0), "the order stays");
    drop(taken);

    // Not quite room for the position's set beside the names, which go first.
    drop(search::select(&db, &idx, Some("white:Missing"), None, date).unwrap());
    let taken = Hold::reserve_quietly(budget() - held() - SET + 64).unwrap();
    let before = idx.scanned();
    let position = Found { games: 1..=51, records: RECORDS, room: 0, counts: 0, scans: false };
    let found = search::select_position(&db, &idx, None, None, date, &position).unwrap();
    assert_eq!((found.2, idx.scanned() - before), (51, 0), "the order stays");
    drop(taken);

    // Room to find the position's games, but not beside the names: with
    // hardly any more, and with enough for all but them. The order stays, so
    // no pass reads more than the position's block.
    let room = BATCH_BYTES + 3 * SET;
    let position = Found { games: 1..=50, records: RECORDS, room, counts: 0, scans: true };
    evict_all();
    drop(search::select(&db, &idx, None, None, date).unwrap());
    for (more, players) in [(SET + 100, ["Solo", "Solo,Absent"]), (BATCH_BYTES + 3 * SET + 100, ["Sol", "So,Absent"])] {
        let taken = Hold::reserve_quietly(budget() - held() - room - more).unwrap();
        for player in players {
            let (q, before) = (format!("white:{player}"), idx.scanned());
            let found = search::select_position(&db, &idx, Some(&q), None, date, &position).unwrap();
            assert_eq!((numbers(found.0), found.2), (vec![1], 50), "{more} {q}");
            assert_eq!(idx.scanned() - before, u64::from(heads::BLOCK_ROWS), "{more} {q}");
        }
        drop(taken);
        evict_all();
        drop(search::select(&db, &idx, None, None, date).unwrap());
    }
}

/// Retained sort orders are evicted when a new one would not fit, and a
/// search that cannot fit even then answers `Busy`; it is served once the
/// memory is returned.
fn retained_orders_are_evicted_and_a_full_budget_answers_busy() {
    const RECORDS: u64 = 1_000_000;
    let mut b = Builder::new();
    let e4 = b.moves(1, &[MOVES, quiet(Color::White, Piece::Pawn, "e2", "e4"), END_OF_LINE]);
    b.game(e4);
    let f = b.write("budget-evict");
    let file = std::fs::OpenOptions::new().write(true).open(f.dir().join("db.2cbh")).unwrap();
    file.set_len((RECORDS + 1) * 192).unwrap();
    let db = Base::open(f.dir().join("db.2cbh")).unwrap();
    let idx = Indexes::shared();
    let order = |idx: &Arc<Indexes>, sort: &str| match search::select(&db, idx, None, None, Sort::parse(sort)) {
        Ok((Selection::Numbers(v), _)) => Ok(v.len()),
        Ok(_) => panic!("an order expected"),
        Err(e) => Err(e),
    };

    // A date order keeps 4 MB; building one takes 12 MB.
    assert_eq!(order(&idx, "date").unwrap(), RECORDS as usize);
    let retained = held();
    assert!(retained >= RECORDS as usize * 4);

    // Leave 10 MB free besides the workers' batch buffers, one for each
    // worker the pass takes, a chunk of records each at least: an ECO order
    // fits only once the date order is evicted, after which the budget holds
    // the ECO order in its place.
    let chunks = RECORDS.div_ceil((BATCH_BYTES / HEADER_RECORD_SIZE) as u64) as usize;
    let buffers = threads().min(chunks) * BATCH_BYTES;
    let taken = Hold::reserve(budget() - retained - buffers - (10 << 20)).unwrap();
    let scanned = idx.scanned();
    assert_eq!(order(&idx, "eco").unwrap(), RECORDS as usize);
    assert_eq!(held(), taken.bytes() + retained, "the date order made room");

    // With 5 MB left, evicting the ECO order is not enough for another.
    let more = Hold::reserve(budget() - held() - (5 << 20)).unwrap();
    assert!(matches!(order(&idx, "date"), Err(SearchError::Busy)));
    assert_eq!(held(), taken.bytes() + more.bytes(), "the refused build returned what it held");

    // Returned memory serves the next request, which rebuilds the date order.
    drop((taken, more));
    assert_eq!(order(&idx, "date").unwrap(), RECORDS as usize);
    assert!(idx.scanned() >= scanned + 2 * RECORDS, "the eco and date orders were built again");
}

/// The names a suggestion returns are copies whose bytes are held in the
/// budget while they live; without room for them the answer is `Busy`.
fn suggestion_copies_hold_their_bytes() {
    let mut b = Builder::new();
    let e4 = b.moves(1, &[MOVES, quiet(Color::White, Piece::Pawn, "e2", "e4"), END_OF_LINE]);
    let names = ["Morphy, Paul", "Morphy, Alonzo"];
    for id in 0..2i64 {
        let g = b.game(e4);
        g[0x18..0x20].copy_from_slice(&id.to_le_bytes());
        g[0x20..0x28].copy_from_slice(&(-1i64).to_le_bytes());
    }
    let mut lid = Vec::new();
    lid.extend(184i32.to_be_bytes());
    lid.extend(2i32.to_be_bytes());
    for count in [2i64, 0] {
        lid.extend(64i32.to_be_bytes());
        lid.extend(count.to_be_bytes());
        lid.extend((-1i64).to_be_bytes());
    }
    lid.resize(184, 0);
    for name in names {
        let (last, first) = name.split_once(", ").unwrap();
        let mut r = Vec::new();
        for part in [last, first] {
            r.extend((part.len() as i32).to_le_bytes());
            r.extend(part.as_bytes());
        }
        let mut c = (r.len() as i32).to_le_bytes().to_vec();
        c.extend(r);
        c.resize(64, 0);
        lid.extend(c);
        lid.extend([0u8; 64]);
    }
    b.lid(lid);
    let f = b.write("budget-suggest");
    let db = Base::open(f.dir().join("db.2cbh")).unwrap();
    let idx = Indexes::shared();
    // The first call builds the names, groups and counts, which stay.
    drop(search::suggest(&db, &idx, SuggestField::Player, "mor", 20).ok().unwrap());
    let before = held();
    let list = search::suggest(&db, &idx, SuggestField::Player, "mor", 20).ok().unwrap();
    let copies: usize = list.iter().map(|s| s.name.len() + std::mem::size_of::<Suggestion>()).sum();
    assert_eq!(list.len(), 2);
    assert_eq!(held(), before + copies);
    drop(list);
    assert_eq!(held(), before);
    let taken = Hold::reserve(budget() - before - copies + 1).unwrap();
    assert!(matches!(search::suggest(&db, &idx, SuggestField::Player, "mor", 20), Err(SearchError::Busy)));
    drop(taken);
}

/// Searches running at once share one set of workers and the budget: with room
/// for two workers' buffers, eight non-matching searches each finish or are
/// answered `Busy`, every byte and worker comes back, and with no room for a
/// single buffer a search is refused at once.
fn concurrent_searches_share_the_workers_and_the_budget() {
    const RECORDS: u64 = 1_000_000;
    let mut b = Builder::new();
    let e4 = b.moves(1, &[MOVES, quiet(Color::White, Piece::Pawn, "e2", "e4"), END_OF_LINE]);
    b.game(e4);
    let f = b.write("budget-concurrent");
    let file = std::fs::OpenOptions::new().write(true).open(f.dir().join("db.2cbh")).unwrap();
    file.set_len((RECORDS + 1) * 192).unwrap();
    let db = Base::open(f.dir().join("db.2cbh")).unwrap();
    // Not registered for eviction, so that the accounting below is exact.
    let idx = Indexes::default();
    // The first search loads the names; after it, only scans need memory.
    assert!(search::select(&db, &idx, Some("needle"), None, None).is_ok());
    let before = held();
    let room = Hold::reserve(budget() - before - 2 * BATCH_BYTES).unwrap();
    let results: Vec<Result<(), SearchError>> = std::thread::scope(|s| {
        let running: Vec<_> = (0..8)
            .map(|i| {
                let (db, idx) = (&db, &idx);
                s.spawn(move || search::select(db, idx, Some(&format!("needle{i}")), None, None).map(|_| ()))
            })
            .collect();
        running.into_iter().map(|h| h.join().unwrap()).collect()
    });
    assert!(results.iter().all(|r| matches!(r, Ok(()) | Err(SearchError::Busy))), "{results:?}");
    assert!(results.iter().any(Result::is_ok), "{results:?}");
    assert_eq!(taken(), 0, "every worker came back");
    assert_eq!(held(), before + room.bytes(), "every byte came back");
    drop(room);
    let all = Hold::reserve(budget() - held()).unwrap();
    let scanned = idx.scanned();
    assert!(matches!(search::select(&db, &idx, Some("needle-last"), None, None), Err(SearchError::Busy)));
    // Refused at once, before a record is read: a search never waits for
    // memory. A bound on the time the refusal took stood for this, which a
    // loaded machine could break (#238).
    assert_eq!(idx.scanned(), scanned, "refused without reading");
    assert_eq!(taken(), 0, "and without keeping a worker");
    drop(all);
    assert_eq!(held(), before);
}
