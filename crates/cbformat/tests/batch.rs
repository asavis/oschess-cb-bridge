//! Batched reads return exactly what single reads return.

use cbformat::Error;
use cbformat::fixture::{Builder, TempDb, quiet};
use cbformat::game::MAX_BATCH_RECORDS;
use cbformat::movetable::{self, Color, Piece};
use cbformat::v2::{Database, Token};

/// `games` games of 0 to 6 plies of 1.e4 e5 2.Nf3 Nc6 3.Bb5 a6, their move
/// records back to back except game `moved`'s, which is appended at the end.
fn fixture(games: u32, moved: u32) -> TempDb {
    builder(games, moved).write(&format!("batch-{games}-{moved}"))
}

fn builder(games: u32, moved: u32) -> Builder {
    use Color::{Black as B, White as W};
    use Piece::{Bishop, Knight, Pawn};
    let line = [
        quiet(W, Pawn, "e2", "e4"),
        quiet(B, Pawn, "e7", "e5"),
        quiet(W, Knight, "g1", "f3"),
        quiet(B, Knight, "b8", "c6"),
        quiet(W, Bishop, "f1", "b5"),
        quiet(B, Pawn, "a7", "a6"),
    ];
    let words = |g: u32| {
        let mut w = vec![movetable::MOVES];
        w.extend(&line[..(g % 7) as usize]);
        w.push(movetable::END_OF_LINE);
        w
    };
    let mut b = Builder::new();
    let mut offsets = vec![0i64; games as usize + 1];
    for g in (1..=games).filter(|&g| g != moved).chain((moved > 0).then_some(moved)) {
        offsets[g as usize] = b.moves(1, &words(g));
    }
    for g in 1..=games {
        b.game(offsets[g as usize])[0x58] = (g % 3) as u8;
    }
    b
}

fn tokens(db: &Database, id: u32) -> Vec<Token> {
    db.moves_of(&db.record(id).unwrap()).unwrap().moves().unwrap().tokens().collect()
}

#[test]
fn batches_read_what_single_reads_read() {
    let f = fixture(300, 10);
    let db = Database::open(f.base()).unwrap();
    assert_eq!(db.record_count(), 300);
    for size in [1, 7, 64, 300, 1000] {
        let mut first = 1;
        while first <= 300 {
            let batch = db.batch(first, first + size - 1).unwrap();
            assert_eq!(*batch.ids().start(), first);
            for id in batch.ids() {
                let r = batch.record(id).unwrap();
                assert_eq!(r.bytes(), db.record(id).unwrap().bytes(), "record {id}, batch size {size}");
                let data = batch.moves_of(&r).unwrap();
                let got: Vec<Token> = data.moves().unwrap().tokens().collect();
                assert_eq!(got, tokens(&db, id), "moves of {id}, batch size {size}");
                assert_eq!(got.len(), (id % 7) as usize + 1);
            }
            assert_eq!(batch.ids(), first..=(first + size - 1).min(300), "batch size {size}");
            first = batch.ids().end() + 1;
        }
    }
}

#[test]
fn batch_ids_are_the_ids_asked_for() {
    let f = fixture(4, 0);
    let db = Database::open(f.base()).unwrap();
    // The batch reads one record past its end to bound its moves; that record
    // is not one of its ids.
    assert_eq!(db.batch(1, 1).unwrap().ids(), 1..=1);
    let ids: Vec<u32> = [(1, 2), (3, 4)].iter().flat_map(|&(a, b)| db.batch(a, b).unwrap().ids()).collect();
    assert_eq!(ids, [1, 2, 3, 4]);
    let batch = db.batch(1, 2).unwrap();
    assert_eq!(batch.record(3).unwrap().bytes(), db.record(3).unwrap().bytes());
}

#[test]
fn record_runs_and_batches_are_bounded() {
    let games = MAX_BATCH_RECORDS + 10;
    let f = fixture(games, 0);
    let db = Database::open(f.base()).unwrap();
    let batch = db.batch(1, u32::MAX).unwrap();
    assert_eq!(batch.ids(), 1..=MAX_BATCH_RECORDS);
    let last = batch.record(MAX_BATCH_RECORDS).unwrap();
    assert_eq!(
        tokens(&db, MAX_BATCH_RECORDS),
        batch.moves_of(&last).unwrap().moves().unwrap().tokens().collect::<Vec<_>>()
    );
    let records = db.records(1, u32::MAX).unwrap();
    assert_eq!(records.len(), MAX_BATCH_RECORDS as usize);
    let tail = db.records(MAX_BATCH_RECORDS + 1, u32::MAX).unwrap();
    assert_eq!(tail.iter().map(|r| r.id()).collect::<Vec<_>>(), (MAX_BATCH_RECORDS + 1..=games).collect::<Vec<_>>());
    for r in records.iter().chain(&tail).step_by(997) {
        assert_eq!(r.bytes(), db.record(r.id()).unwrap().bytes(), "record {}", r.id());
    }
    assert!(db.records(games + 1, u32::MAX).unwrap().is_empty());
    assert!(db.records(5, 4).unwrap().is_empty());
}

#[test]
fn a_header_file_truncated_after_opening_is_an_error() {
    // Each test's fixture has its own game count, which names its directory.
    let f = fixture(21, 0);
    let db = Database::open(f.base()).unwrap();
    assert_eq!(db.records(1, 21).unwrap().len(), 21);
    std::fs::OpenOptions::new().write(true).open(f.dir().join("db.2cbh")).unwrap().set_len(2 * 192).unwrap();
    assert!(db.records(1, 21).is_err());
    assert!(db.batch(1, 21).is_err());
    assert!(db.record(2).is_err());
    assert!(db.record(1).is_ok());
}

#[test]
fn a_batch_past_the_end_or_empty_reads_nothing() {
    let f = fixture(20, 0);
    let db = Database::open(f.base()).unwrap();
    assert_eq!(db.batch(15, 100).unwrap().ids(), 15..=20);
    assert!(db.batch(21, 30).unwrap().ids().is_empty());
    assert!(db.batch(1, 0).unwrap().ids().is_empty());
    // Outside its ids, a batch reads the record on its own.
    let empty = db.batch(1, 0).unwrap();
    let r = empty.record(5).unwrap();
    assert_eq!(r.bytes(), db.record(5).unwrap().bytes());
    assert!(empty.moves_of(&r).is_ok());
    assert!(empty.record(21).is_err());
}

/// The last id `u32::MAX` is read without overflow, in records of either
/// length. The header file is sparse: 824 GB long, or 893, and a few bytes on
/// disk, which needs a Unix file system.
#[cfg(unix)]
#[test]
fn the_largest_record_id_is_read_without_overflow() {
    for (size, f) in [(192, fixture(22, 0)), (208, builder(22, 0).version_6().write("batch-largest-id"))] {
        let file = std::fs::OpenOptions::new().write(true).open(f.dir().join("db.2cbh")).unwrap();
        file.set_len((u64::from(u32::MAX) + 1) * size).unwrap();
        let db = Database::open(f.base()).unwrap();
        assert_eq!(db.record_count(), u32::MAX);
        let ids: Vec<u32> = db.records(u32::MAX - 2, u32::MAX).unwrap().iter().map(|r| r.id()).collect();
        assert_eq!(ids, [u32::MAX - 2, u32::MAX - 1, u32::MAX]);
        assert_eq!(db.records(u32::MAX, u32::MAX).unwrap().len(), 1);
        let batch = db.batch(u32::MAX, u32::MAX).unwrap();
        assert_eq!(batch.ids(), u32::MAX..=u32::MAX);
        assert_eq!(batch.record(u32::MAX).unwrap().bytes(), db.record(u32::MAX).unwrap().bytes());
        for held in [1, 3, 40] {
            let mut buf = vec![0u8; held as usize * 192];
            assert_eq!(db.read_records(u32::MAX, &mut buf).unwrap(), 1, "one record of {size} bytes into {held}");
            assert_eq!(db.read_records(u32::MAX - 2, &mut buf).unwrap(), held.min(3));
        }
    }
}

/// A move record 4 GiB past a batch's span is read on its own. On a 32-bit
/// target its distance from the span does not fit in `usize`, and must not
/// wrap onto a frame inside the span. The move file is sparse, which needs a
/// Unix file system.
#[cfg(unix)]
#[test]
fn a_move_record_4_gib_past_the_span_is_read_on_its_own() {
    use cbformat::fixture::{bytes, framed};
    use std::os::unix::fs::FileExt;
    let f = fixture(23, 0);
    let far = (1i64 << 32) + 12;
    let null = movetable::NULL_MOVE;
    let content = bytes(&[movetable::MOVES, null, null, movetable::END_OF_LINE]);
    let cbg = std::fs::OpenOptions::new().write(true).open(f.dir().join("db.2cbg")).unwrap();
    cbg.write_all_at(&framed(1, &content), far as u64).unwrap();
    let cbh = std::fs::OpenOptions::new().write(true).open(f.dir().join("db.2cbh")).unwrap();
    cbh.write_all_at(&far.to_le_bytes(), 3 * 192 + 8).unwrap();
    let db = Database::open(f.base()).unwrap();
    let r = db.record(3).unwrap();
    let alone: Vec<Token> = db.moves_of(&r).unwrap().moves().unwrap().tokens().collect();
    assert_eq!(alone, [Token::Move(null), Token::Move(null), Token::EndOfLine]);
    let batch = db.batch(1, 1).unwrap();
    let got: Vec<Token> = batch.moves_of(&r).unwrap().moves().unwrap().tokens().collect();
    assert_eq!(got, alone);
}

/// The record after a run whose move offset names no record says nothing of
/// where the run's last move record ends (#166): the span a batch or a window
/// reads then ends where that move record starts, and it alone is read on its
/// own. A move record damaged on disk after the span was read shows which:
/// only the one read on its own is found damaged.
#[test]
fn a_next_record_naming_no_move_record_ends_the_span_at_the_last_one() {
    use std::io::{Seek, SeekFrom, Write};
    let f = fixture(5, 0);
    let (cbh, cbg) = (f.dir().join("db.2cbh"), f.dir().join("db.2cbg"));
    let (original_cbh, original_cbg) = (std::fs::read(&cbh).unwrap(), std::fs::read(&cbg).unwrap());
    // Game 5's move offset as written, then negative, 0, and inside the file
    // header.
    for bad in [None, Some(-1i64), Some(0), Some(11)] {
        let mut headers = original_cbh.clone();
        if let Some(bad) = bad {
            headers[5 * 192 + 8..5 * 192 + 16].copy_from_slice(&bad.to_le_bytes());
        }
        std::fs::write(&cbh, headers).unwrap();
        std::fs::write(&cbg, &original_cbg).unwrap();
        let db = Database::open(f.base()).unwrap();
        let want: Vec<Vec<Token>> = (1..=4).map(|id| tokens(&db, id)).collect();
        let records = db.records(1, 4).unwrap();
        let mut buf = Vec::with_capacity(1 << 16);
        let window = db.read_move_window(&records, Some(&db.record(5).unwrap()), &mut buf).unwrap().expect("a window");
        let batch = db.batch(1, 4).unwrap();
        // Game 4's move record damaged on disk: its magic number.
        let mut file = std::fs::OpenOptions::new().write(true).open(&cbg).unwrap();
        file.seek(SeekFrom::Start(records[3].moves_offset() as u64)).unwrap();
        file.write_all(&[0; 8]).unwrap();
        drop(file);
        let in_window = |id: usize| db.moves_in(window, &buf, &records[id - 1], 1 << 20);
        let got = |data: cbformat::v2::MoveData<'_>| data.moves().unwrap().tokens().collect::<Vec<_>>();
        for id in 1..=3 {
            assert_eq!(got(in_window(id).expect("inside the window").unwrap()), want[id - 1], "{bad:?}");
            assert_eq!(got(batch.moves_of(&records[id - 1]).unwrap()), want[id - 1], "{bad:?}");
        }
        if bad.is_some() {
            assert!(in_window(4).is_none(), "{bad:?}");
            assert!(batch.moves_of(&records[3]).is_err(), "{bad:?}: read on its own");
        } else {
            assert_eq!(got(in_window(4).expect("inside the window").unwrap()), want[3]);
            assert_eq!(got(batch.moves_of(&records[3]).unwrap()), want[3]);
        }
    }
}

#[test]
fn read_records_fills_the_callers_buffer() {
    let f = fixture(30, 0);
    let db = Database::open(f.base()).unwrap();
    let mut buf = vec![0u8; 7 * 192 + 100];
    assert_eq!(db.read_records(1, &mut buf).unwrap(), 7);
    let first = cbformat::v2::Record::from_bytes(1, buf[..192].try_into().unwrap());
    assert_eq!(first.bytes(), db.record(1).unwrap().bytes());
    assert_eq!(db.read_records(28, &mut buf).unwrap(), 3, "up to the last record");
    assert_eq!(
        cbformat::v2::Record::from_bytes(30, buf[2 * 192..3 * 192].try_into().unwrap()).bytes(),
        db.record(30).unwrap().bytes()
    );
    assert_eq!(db.read_records(0, &mut buf).unwrap(), 0);
    assert_eq!(db.read_records(31, &mut buf).unwrap(), 0);
    assert_eq!(db.read_records(1, &mut [0u8; 100]).unwrap(), 0, "a buffer smaller than a record reads none");
}

/// A database of format version 6, whose `.2cbh` records are 208 bytes long,
/// reads as the same database of version 5 however its records are read: alone,
/// in runs, in batches with their moves, and into a caller's buffer, whatever
/// number of records that holds.
#[test]
fn records_of_version_6_read_as_those_of_version_5() {
    let (old, new) = (builder(300, 10).write("batch-version-5"), builder(300, 10).version_6().write("batch-version-6"));
    let (old, new) = (Database::open(old.base()).unwrap(), Database::open(new.base()).unwrap());
    assert_eq!((old.format_version(), new.format_version()), (5, 6));
    assert_eq!((old.record_count(), new.record_count()), (300, 300));
    for id in 1..=300 {
        assert_eq!(new.record(id).unwrap().bytes(), old.record(id).unwrap().bytes(), "record {id}");
    }
    assert!(new.record(301).is_err());
    let bytes =
        |records: Vec<cbformat::v2::Record>| -> Vec<Vec<u8>> { records.iter().map(|r| r.bytes().to_vec()).collect() };
    for size in [1, 2, 11, 12, 13, 14, 25, 26, 27, 64, 299, 300, 1000] {
        for first in [1, 2, 150, 290, 300] {
            let last = first + size - 1;
            assert_eq!(bytes(new.records(first, last).unwrap()), bytes(old.records(first, last).unwrap()));
            let batch = new.batch(first, last).unwrap();
            for id in batch.ids() {
                let r = batch.record(id).unwrap();
                let got: Vec<Token> = batch.moves_of(&r).unwrap().moves().unwrap().tokens().collect();
                assert_eq!(got, tokens(&old, id), "moves of {id} from a batch of {size}");
            }
            // A buffer with room for part of a record more.
            let (mut a, mut b) = (vec![0u8; size as usize * 192 + 100], vec![0u8; size as usize * 192 + 100]);
            let read = new.read_records(first, &mut a).unwrap();
            assert_eq!(read, size.min(301 - first), "{size} records from {first}");
            assert_eq!(read, old.read_records(first, &mut b).unwrap());
            assert!(a == b, "{size} records from {first}, and nothing written past them");
        }
    }
}

/// A `.2cbh` of another record length, or one that is not a whole number of
/// the records its header states, is refused.
#[test]
fn a_header_file_of_another_record_length_is_refused() {
    use std::io::{Seek, SeekFrom, Write};
    let f = builder(20, 0).version_6().write("batch-lengths");
    let path = f.dir().join("db.2cbh");
    let whole = std::fs::read(&path).unwrap();
    let error = || Database::open(f.base()).err().map(|e| e.to_string()).unwrap_or_default();
    for (stated, expected) in [(192u16, "not a multiple of 192"), (224, "record size 224"), (0, "record size 0")] {
        let mut file = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        file.seek(SeekFrom::Start(0x0a)).unwrap();
        file.write_all(&stated.to_le_bytes()).unwrap();
        assert!(error().contains(expected), "{stated}: {}", error());
    }
    for cut in [whole.len() - 1, whole.len() - 16, 207, 192, 191, 0] {
        std::fs::write(&path, &whole[..cut]).unwrap();
        assert!(error().contains("is not a multiple of"), "cut to {cut}: {}", error());
    }
    std::fs::write(&path, &whole).unwrap();
    assert_eq!(Database::open(f.base()).unwrap().record_count(), 20);
}

/// A database the reader cannot open is of a newer format, not damaged, when
/// its header names a later version or longer records than any known and its
/// file is made up of such records (#418).
#[test]
fn a_later_format_is_told_apart_from_damage() {
    let error = |f: &TempDb| Database::open(f.base()).err().expect("the database is refused");
    let newer = |f: &TempDb, expected: &str| match error(f) {
        Error::Newer(what) => assert!(what.contains(expected), "{what}"),
        e => panic!("{e}"),
    };
    let damaged = |f: &TempDb| assert!(matches!(error(f), Error::Format(_)), "{}", error(f));

    let later = builder(20, 0).format(7, &[0; 32]).write("later-longer");
    newer(&later, ".2cbh record size 224 in format version 7, expected 192 or 208");
    newer(&builder(20, 0).format(6, &[0; 32]).write("later-length-alone"), "record size 224 in format version 6");
    newer(&builder(0, 0).format(7, &[0; 32]).write("later-empty"), "record size 224");
    newer(&builder(20, 0).format(7, &[0; 8]).write("later-between"), "record size 200");
    damaged(&builder(20, 0).format(6, &[0; 8]).write("known-between"));

    // Cut short, or with a record length that is no length, it is damaged.
    let path = later.dir().join("db.2cbh");
    let whole = std::fs::read(&path).unwrap();
    for cut in [whole.len() - 1, 225, 223, 191, 0] {
        std::fs::write(&path, &whole[..cut]).unwrap();
        damaged(&later);
    }
    // 1, 104 and 208 divide a file of one 208-byte record; the two short ones
    // would not hold the header itself.
    let empty = builder(0, 0).format(7, &[0; 16]).write("later-one-record");
    let one = std::fs::read(empty.dir().join("db.2cbh")).unwrap();
    for (bytes, size) in [(&whole, 0u16), (&one, 1), (&one, 104)] {
        let mut short = bytes.clone();
        short[0x0a..0x0c].copy_from_slice(&size.to_le_bytes());
        std::fs::write(&path, short).unwrap();
        damaged(&later);
    }
    // A file that is not there is neither.
    std::fs::write(&path, &whole).unwrap();
    std::fs::remove_file(&path).unwrap();
    assert!(matches!(error(&later), Error::Io(..)));

    // A later version whose records have a known length is read. A `.2lid`
    // header that states more than known is the version's too; one that states
    // less, or that the file does not hold whole, is damaged.
    // `size` and `types` as stated, then each entry's container size and
    // count, in a file of `len` bytes.
    let lid = |size: i32, types: i32, entries: &[(i32, i64)], len: usize| {
        let mut b = [size.to_be_bytes(), types.to_be_bytes()].concat();
        for (container, count) in entries {
            b.extend(container.to_be_bytes());
            b.extend(count.to_be_bytes());
            b.extend((-1i64).to_be_bytes());
        }
        b.resize(len, 0);
        b
    };
    const BIG: i32 = 1 << 21;
    for (version, more) in [(7, 16), (7, 0), (6, 16)] {
        let f = builder(20, 0).format(version, &vec![0; more]).write(&format!("version-{version}-{more}"));
        let db = Database::open(f.base()).unwrap();
        assert_eq!((db.record_count(), db.format_version()), (20, version));
        let path = f.dir().join("db.2lid");
        for (bytes, what) in [
            (lid(808, 40, &[(16, 2)], 808 + 32), "size 808 for 40 types"),
            (lid(70_000, 1, &[(16, 2)], 70_000 + 32), "size 70000 for 1 types"),
            (lid(28, 1, &[(BIG, 2)], 28 + 2 * BIG as usize), "type 0 container size 2097152"),
            (lid(48, 2, &[(16, 3), (BIG, 1)], 48 + 2 * (BIG as usize + 16) + 16), "type 1 container size 2097152"),
            (lid(28, 1, &[(BIG, 0)], 28), "type 0 container size 2097152"),
        ] {
            std::fs::write(&path, &bytes).unwrap();
            match version {
                7 => newer(&f, &format!(".2lid header: {what}, in format version 7")),
                _ => damaged(&f),
            }
            // One byte short of what the header states.
            std::fs::write(&path, &bytes[..bytes.len() - 1]).unwrap();
            damaged(&f);
        }
        let mut broken = vec![vec![0; 184]];
        broken.extend([(-1, 1), (16, -1), (BIG, -1), (BIG, i64::MAX)].map(|entry| lid(28, 1, &[entry], 28)));
        broken.extend([[(BIG, 0), (16, -1)], [(16, -1), (BIG, 0)], [(BIG, 0), (-1, 0)]].map(|e| lid(48, 2, &e, 48)));
        broken.push(lid(808, 40, &[(16, 0), (16, -1)], 808));
        broken.extend([-1, 0, 2, 40, i32::MAX].map(|types| lid(28, types, &[(16, 0)], 28)));
        broken.extend((-1..8).flat_map(|size| [-1, 0, 1, 40].map(|types| lid(size, types, &[], 8))));
        broken.extend([0, 7, 8, 27].map(|len| lid(28, 1, &[(16, 0)], len)));
        for bytes in broken {
            std::fs::write(&path, bytes).unwrap();
            damaged(&f);
        }
        std::fs::remove_file(&path).unwrap();
        assert!(matches!(error(&f), Error::Io(..)));
    }
}
