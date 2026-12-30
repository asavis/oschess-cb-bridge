//! The masks of a database's games (#272), `<id>.masks` beside its move
//! stream: for each record, [`ROW`] bytes saying what its main line ever had,
//! so that a search by a position fragment or by material rules most games out
//! before it replays the rest ([`super::fragment`]), as ChessBase's own search
//! booster does.
//!
//! A row holds, for each side, the squares its pawns, its minor pieces
//! (knights and bishops) and its major pieces (rooks and queens) stood on at
//! some point of the main line, and the least and the most of each kind it
//! had. Every position of the line is in them, so a game whose row lacks what
//! a filter needs cannot match it ([`super::fragment::Filter::may_match`]).
//!
//! The file is built from the index's move stream the first time a database is
//! searched so ([`build`]), on at most half of the search workers, and belongs
//! to that stream's build: a new index, after the database changed, makes it
//! stale, and the next search builds it again. Layout: a 64-byte header, the
//! rows in record order, then one CRC-32 per block of [`BLOCK`] rows, which is
//! checked the first time a search reads the block.

use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use cbformat::file::read_exact_at;
use cbformat::movetable::{self, Captured, FIRST_CASTLE_960, MoveWord};
use cbformat::replay;
use chesscore::{Bitboard, Board, Color, Piece, Square};

use crate::indexdir::{self, crc32, u32_at, u64_at};
use crate::search::SearchError;
use crate::search::memory::Cancel;
use crate::search::workers::{self, threads};

use super::file::{Bad, write_at};
use super::fragment::Variant;
use super::map::Map;
use super::runs::Progress;
use super::stream::{Stream, standard};

const MAGIC: [u8; 8] = *b"OSCBMSK\0";
const VERSION: u32 = 1;
const HEADER: usize = 64;
/// Bytes of one game's row.
pub const ROW: usize = 64;
/// Rows a CRC covers, and a worker takes at a time.
pub const BLOCK: usize = 4096;
/// The kinds a row counts: pawns, knights, bishops, rooks and queens.
const COUNTED: usize = 5;
/// The most a count holds; more counts as this.
const MOST: u8 = 15;

/// The masks file beside the index at `index`: `<id>.masks`.
pub fn path_of(index: &Path) -> PathBuf {
    index.with_extension("masks")
}

/// What a game's main line ever had.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Row {
    /// For each side ([`Color::index`]), the squares its pawns, its knights
    /// and bishops, and its rooks and queens stood on.
    pub pawns: [Bitboard; 2],
    pub minors: [Bitboard; 2],
    pub majors: [Bitboard; 2],
    /// For each side and counted kind ([`Piece::index`]), its least and most.
    pub least: [[u8; COUNTED]; 2],
    pub most: [[u8; COUNTED]; 2],
    /// The index holds the game: a standard game, not deleted, whose moves
    /// could be read. Any other record matches nothing.
    pub indexed: bool,
}

impl Row {
    pub fn encode(&self) -> [u8; ROW] {
        let mut b = [0u8; ROW];
        for (i, v) in [self.pawns, self.minors, self.majors].iter().flatten().enumerate() {
            b[i * 8..i * 8 + 8].copy_from_slice(&v.to_le_bytes());
        }
        for c in 0..2 {
            for k in 0..COUNTED {
                b[48 + c * COUNTED + k] = self.least[c][k] | self.most[c][k] << 4;
            }
        }
        b[58] = u8::from(self.indexed);
        b
    }

    pub fn decode(b: &[u8]) -> Row {
        let at = |i: usize| u64::from_le_bytes(b[i * 8..i * 8 + 8].try_into().unwrap_or_default());
        let mut row = Row {
            pawns: [at(0), at(1)],
            minors: [at(2), at(3)],
            majors: [at(4), at(5)],
            indexed: b[58] & 1 != 0,
            ..Row::default()
        };
        for c in 0..2 {
            for k in 0..COUNTED {
                let v = b[48 + c * COUNTED + k];
                row.least[c][k] = v & 15;
                row.most[c][k] = v >> 4;
            }
        }
        row
    }

    /// The least and the most of `piece` that `color` had; a count of
    /// [`MOST`] stands for that many or more.
    pub fn range(&self, color: Color, piece: Piece) -> (u8, u8) {
        let (c, k) = (color.index(), piece.index());
        if k >= COUNTED {
            return (1, 1);
        }
        let most = self.most[c][k];
        (self.least[c][k], if most >= MOST { u8::MAX } else { most })
    }

    /// Whether a line with this row may hold the fragment's form `v`: every
    /// square it looks for saw such a man, and a square of its Or did. Kings
    /// are not kept, and never rule a game out.
    pub(super) fn may_hold(&self, v: &Variant) -> bool {
        let (p, n, b, r, q, k) = (0, 1, 2, 3, 4, 5);
        for c in 0..2 {
            let look = &v.look[c];
            if look[p] & !self.pawns[c] != 0
                || (look[n] | look[b]) & !self.minors[c] != 0
                || (look[r] | look[q]) & !self.majors[c] != 0
            {
                return false;
            }
        }
        if !v.has_or() {
            return true;
        }
        (0..2).any(|c| {
            let or = &v.or[c];
            or[p] & self.pawns[c] != 0
                || (or[n] | or[b]) & self.minors[c] != 0
                || (or[r] | or[q]) & self.majors[c] != 0
                || or[k] != 0
        })
    }

    /// The row of the position `board` alone.
    fn of(board: &Board) -> Row {
        let mut row = Row { indexed: true, ..Row::default() };
        for color in Color::ALL {
            let c = color.index();
            let of = |piece: Piece| board.colored(piece, color);
            row.pawns[c] = of(Piece::Pawn);
            row.minors[c] = of(Piece::Knight) | of(Piece::Bishop);
            row.majors[c] = of(Piece::Rook) | of(Piece::Queen);
            for (k, n) in counts(board)[c].into_iter().enumerate() {
                (row.least[c][k], row.most[c][k]) = (n.min(MOST), n.min(MOST));
            }
        }
        row
    }

    /// The row of a line from `start` (the standard start for `None`) whose
    /// move words are `words`, every position of it seen. The words are
    /// followed without a board, as [`super::follow`] follows them: each names
    /// the piece it moves and where to, what it takes and what a pawn becomes,
    /// and was checked when the stream was written ([`Mark`]).
    pub(super) fn of_line(start: Option<&Board>, mut words: impl Iterator<Item = u16>) -> Result<Row, Bad> {
        static STANDARD: OnceLock<(Row, Counts)> = OnceLock::new();
        let from = |board: &Board| (Row::of(board), counts(board));
        let (mut row, mut now) = match start {
            Some(board) => from(board),
            None => *STANDARD.get_or_init(|| from(standard())),
        };
        let marks = Marks::new();
        // The masks by a mark's number of them, the last two for the kings'.
        let mut seen = [0; 8];
        words.try_for_each(|word| {
            let mark = marks.of(word)?;
            seen[mark.mask()] |= mark.square();
            if mark.counts() {
                let (us, taken, becomes) = mark.count(&mut now);
                if let Some(k) = taken {
                    row.least[1 - us][k] = row.least[1 - us][k].min(now[1 - us][k]);
                }
                if let Some(k) = becomes {
                    let pawn = Piece::Pawn.index();
                    row.least[us][pawn] = row.least[us][pawn].min(now[us][pawn]);
                    row.most[us][k] = row.most[us][k].max(now[us][k].min(MOST));
                }
            }
            Ok(())
        })?;
        for c in 0..2 {
            row.pawns[c] |= seen[c];
            row.minors[c] |= seen[2 + c];
            row.majors[c] |= seen[4 + c];
        }
        Ok(row)
    }
}

/// How many of each counted kind ([`Piece::index`]) each side has.
pub(super) type Counts = [[u8; COUNTED]; 2];

pub(super) fn counts(board: &Board) -> Counts {
    Color::ALL.map(|color| {
        let mut of = [0; COUNTED];
        for (k, n) in of.iter_mut().enumerate() {
            *n = Piece::from_index(k).map_or(0, |piece| board.colored(piece, color).count_ones() as u8);
        }
        of
    })
}

/// What a move word adds to a row, from the move table, in four bytes: the
/// square a man ends on (bits 0-5) and the mask it is of (6-8: pawns, minor
/// pieces, major pieces, kings, white's then black's of each), for castling
/// the rook's; and where the word changes a side's counts ([`Mark::COUNTS`]),
/// the kind it takes (10-12, with [`Mark::TAKES`]) and the kind a pawn becomes
/// (14-16, with [`Mark::BECOMES`]). A word that names no move of standard
/// chess has none, 0.
#[derive(Clone, Copy, Default)]
pub(super) struct Mark(u32);

/// The marks of the move words.
#[derive(Clone, Copy)]
pub(super) struct Marks(&'static [Mark]);

impl Marks {
    pub fn new() -> Marks {
        static MARKS: OnceLock<Vec<Mark>> = OnceLock::new();
        let made = || (0..FIRST_CASTLE_960).map(|word| Mark::of(word).unwrap_or_default()).collect();
        Marks(MARKS.get_or_init(made))
    }

    /// The mark of `word`; `Corrupt` when it names no move of standard chess,
    /// which no stream holds.
    #[inline]
    pub fn of(self, word: u16) -> Result<Mark, Bad> {
        let mark = self.0.get(usize::from(word)).filter(|m| m.0 & Mark::NAMED != 0);
        mark.copied().ok_or(Bad::Corrupt("stream word"))
    }
}

impl Mark {
    const COUNTS: u32 = 1 << 9;
    const TAKES: u32 = 1 << 13;
    const BECOMES: u32 = 1 << 17;
    const NAMED: u32 = 1 << 18;

    fn of(word: u16) -> Option<Mark> {
        // Each kind's mask: pawns, knights, bishops, rooks, queens, kings.
        let mask = |piece: Piece, color: Color| ([0, 1, 1, 2, 2, 3][piece.index()] * 2 + color.index() as u32) << 6;
        let to = replay::standard_move(word)?.to;
        let bits = match movetable::decode(word)? {
            MoveWord::Normal { color, piece, captured, promotion, .. } => {
                let taken = match captured {
                    Captured::Nothing => None,
                    Captured::EnPassant | Captured::Pawn => Some(Piece::Pawn),
                    Captured::Knight => Some(Piece::Knight),
                    Captured::Bishop => Some(Piece::Bishop),
                    Captured::Rook => Some(Piece::Rook),
                    Captured::Queen => Some(Piece::Queen),
                };
                let becomes = promotion.map(Piece::from);
                to.index() as u32
                    | mask(becomes.unwrap_or(piece.into()), color.into())
                    | taken.map_or(0, |p| Mark::COUNTS | Mark::TAKES | (p.index() as u32) << 10)
                    | becomes.map_or(0, |p| Mark::COUNTS | Mark::BECOMES | (p.index() as u32) << 14)
            }
            MoveWord::Castle { color, side } => {
                let file = if side == movetable::CastleSide::Short { 5 } else { 3 };
                Square::new(file, to.rank()).index() as u32 | mask(Piece::Rook, color.into())
            }
            MoveWord::Null | MoveWord::Castle960 { .. } => return None,
        };
        Some(Mark(bits | Mark::NAMED))
    }

    fn mask(self) -> usize {
        (self.0 >> 6 & 7) as usize
    }

    fn square(self) -> Bitboard {
        1 << (self.0 & 63)
    }

    /// Whether the word changes a side's counts: it captures or promotes.
    #[inline]
    pub(super) fn counts(self) -> bool {
        self.0 & Mark::COUNTS != 0
    }

    /// Changes the counts `now` as the word does; the side that moves, the
    /// kind it takes of the other's, and the kind a pawn of its own becomes.
    /// The words were checked when the stream was written, so a man taken was
    /// there; damage must not make a count wrap.
    #[inline]
    pub(super) fn count(self, now: &mut Counts) -> (usize, Option<usize>, Option<usize>) {
        let us = self.mask() & 1;
        let kind = |flag: u32, at: u32| (self.0 & flag != 0).then_some((self.0 >> at & 7) as usize % COUNTED);
        let (taken, becomes) = (kind(Mark::TAKES, 10), kind(Mark::BECOMES, 14));
        if let Some(k) = taken {
            now[1 - us][k] = now[1 - us][k].saturating_sub(1);
        }
        if let Some(k) = becomes {
            now[us][Piece::Pawn.index()] = now[us][Piece::Pawn.index()].saturating_sub(1);
            now[us][k] = now[us][k].saturating_add(1);
        }
        (us, taken, becomes)
    }
}

/// The masks of the games of one build of an index, open.
pub struct Masks {
    pub path: PathBuf,
    pub build_id: u64,
    first: u32,
    last: u32,
    map: Map,
    crcs: Vec<u32>,
    /// Whether each block was checked against its CRC.
    checked: Vec<AtomicBool>,
}

impl Masks {
    /// The masks at `path` when they were built for the stream `stream` and
    /// read back whole; `None` otherwise.
    pub fn open(path: &Path, stream: &Stream) -> Option<Masks> {
        let file = File::open(path).ok()?;
        let len = file.metadata().ok()?.len();
        let mut h = [0u8; HEADER];
        read_exact_at(&file, &mut h, 0).ok()?;
        let header = &stream.header;
        if h[0..8] != MAGIC
            || u32_at(&h, 8) != VERSION
            || u32_at(&h, 12) as usize != ROW
            || u32_at(&h, 16) as usize != BLOCK
            || u32_at(&h, 20) != header.first_record
            || u32_at(&h, 24) != header.last_record
            || u64_at(&h, 32) != header.build_id
            || crc32(&h[..60]) != u32_at(&h, 60)
        {
            return None;
        }
        let records = rows(header.first_record, header.last_record);
        let blocks = records.div_ceil(BLOCK);
        let table_at = (HEADER + records * ROW) as u64;
        if u32_at(&h, 40) as usize != blocks || len != table_at + blocks as u64 * 4 {
            return None;
        }
        let mut table = vec![0u8; blocks * 4];
        read_exact_at(&file, &mut table, table_at).ok()?;
        if crc32(&table) != u32_at(&h, 44) {
            return None;
        }
        let map = Map::new(&file, usize::try_from(len).ok()?).ok()?;
        Some(Masks {
            path: path.to_path_buf(),
            build_id: header.build_id,
            first: header.first_record,
            last: header.last_record,
            map,
            crcs: table.as_chunks::<4>().0.iter().map(|c| u32::from_le_bytes(*c)).collect(),
            checked: (0..blocks).map(|_| AtomicBool::new(false)).collect(),
        })
    }

    /// The rows of block `block`, records `first + block * BLOCK` on, checked
    /// against their CRC the first time; damage is `Corrupt`.
    pub fn block(&self, block: usize) -> Result<&[u8], Bad> {
        let records = rows(self.first, self.last);
        let start = block * BLOCK;
        let n = records.saturating_sub(start).min(BLOCK);
        let at = HEADER + start * ROW;
        let bytes = self.map.bytes().get(at..at + n * ROW).ok_or(Bad::Corrupt("masks block"))?;
        let checked = self.checked.get(block).ok_or(Bad::Corrupt("masks block"))?;
        if !checked.load(Ordering::Relaxed) {
            if crc32(bytes) != self.crcs[block] {
                return Err(Bad::Corrupt("masks block"));
            }
            checked.store(true, Ordering::Relaxed);
        }
        Ok(bytes)
    }
}

fn rows(first: u32, last: u32) -> usize {
    (u64::from(last) + 1).saturating_sub(u64::from(first)) as usize
}

/// Why a build of masks did not end with them.
#[derive(Debug)]
pub struct Unbuilt {
    /// For the log; it names no path.
    pub why: String,
    /// The build was stopped, or wanted a worker or memory that searches
    /// held: worth trying again at once.
    pub again: bool,
}

impl Unbuilt {
    fn io(what: &str, e: std::io::Error) -> Unbuilt {
        Unbuilt { why: format!("{what}: {e}"), again: false }
    }
}

/// Builds the masks of the games of `stream` at `path`: written beside it as
/// `<path>.partial`, then renamed, and opened. Each worker takes a block of
/// [`BLOCK`] records at a time, follows their main lines through the stream's
/// words and writes their rows; `progress` counts the records done, and
/// `cancel` stops the build at its next block.
pub fn build(stream: &Stream, path: &Path, progress: &Progress, cancel: &Cancel) -> Result<Masks, Unbuilt> {
    let io = |e: std::io::Error| Unbuilt::io("writing the masks", e);
    let header = stream.header;
    let records = rows(header.first_record, header.last_record);
    let blocks = records.div_ceil(BLOCK);
    let partial = indexdir::partial(path);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(io)?;
    }
    let file = File::options().read(true).write(true).create(true).truncate(true).open(&partial).map_err(io)?;
    let crcs: Vec<AtomicU32> = (0..blocks).map(|_| AtomicU32::new(0)).collect();
    progress.start("masks", records as u64);
    let next = workers::Parts::new(blocks);
    let want = blocks.min((threads() / 2).max(1));
    let written = workers::run(want, BLOCK * ROW, cancel, |w| {
        let mut buf = w.buffer()?;
        while let Some(block) = next.take(w, cancel)? {
            let first = header.first_record + (block * BLOCK) as u32;
            let n = records.saturating_sub(block * BLOCK).min(BLOCK);
            for (i, number) in (first..first + n as u32).enumerate() {
                let record = stream.record(number).map_err(|_| SearchError::IndexDamaged)?;
                let row = if record.entry.indexed() {
                    let start = record.start().map_err(|_| SearchError::IndexDamaged)?;
                    Row::of_line(start.as_ref(), record.words()).map_err(|_| SearchError::IndexDamaged)?
                } else {
                    Row::default()
                };
                buf[i * ROW..(i + 1) * ROW].copy_from_slice(&row.encode());
            }
            let bytes = &buf[..n * ROW];
            write_at(&file, (HEADER + block * BLOCK * ROW) as u64, bytes).map_err(|_| SearchError::Busy)?;
            crcs[block].store(crc32(bytes), Ordering::Relaxed);
            progress.done.fetch_add(n as u64, Ordering::Relaxed);
        }
        Ok(())
    });
    let finish = || -> Result<(), Unbuilt> {
        written.map_err(|e| Unbuilt {
            again: matches!(e, SearchError::Busy | SearchError::WorkersBusy | SearchError::Superseded),
            why: format!("building the masks: {e:?}"),
        })?;
        let table: Vec<u8> = crcs.iter().flat_map(|c| c.load(Ordering::Relaxed).to_le_bytes()).collect();
        write_at(&file, (HEADER + records * ROW) as u64, &table).map_err(io)?;
        let mut h = [0u8; HEADER];
        h[0..8].copy_from_slice(&MAGIC);
        h[8..12].copy_from_slice(&VERSION.to_le_bytes());
        h[12..16].copy_from_slice(&(ROW as u32).to_le_bytes());
        h[16..20].copy_from_slice(&(BLOCK as u32).to_le_bytes());
        h[20..24].copy_from_slice(&header.first_record.to_le_bytes());
        h[24..28].copy_from_slice(&header.last_record.to_le_bytes());
        h[32..40].copy_from_slice(&header.build_id.to_le_bytes());
        h[40..44].copy_from_slice(&(blocks as u32).to_le_bytes());
        h[44..48].copy_from_slice(&crc32(&table).to_le_bytes());
        let crc = crc32(&h[..60]);
        h[60..64].copy_from_slice(&crc.to_le_bytes());
        write_at(&file, 0, &h).map_err(io)?;
        file.sync_all().map_err(io)?;
        Ok(())
    };
    let result = finish();
    drop(file);
    if let Err(why) = result {
        let _ = std::fs::remove_file(&partial);
        return Err(why);
    }
    indexdir::replace(&partial, path).map_err(|e| Unbuilt::io("renaming the masks", e))?;
    Masks::open(path, stream).ok_or_else(|| Unbuilt { why: "the new masks do not read back".into(), again: false })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::RandomGames;

    #[test]
    fn a_row_reads_back_as_written() {
        let row = Row {
            pawns: [0x00ff_0000_0000_ff00, 1],
            minors: [2, 3],
            majors: [4, u64::MAX],
            least: [[0, 1, 2, 3, 4], [5, 6, 7, 8, 15]],
            most: [[8, 2, 2, 3, 9], [8, 7, 7, 9, 15]],
            indexed: true,
        };
        assert_eq!(Row::decode(&row.encode()), row);
        assert_eq!(Row::decode(&Row::default().encode()), Row::default());
        assert_eq!(row.range(Color::Black, Piece::Queen), (15, u8::MAX));
        assert_eq!(row.range(Color::White, Piece::King), (1, 1));
    }

    /// Following a line's words alone gives the row its boards give, each
    /// position counted in full, at every length of the line: through captures
    /// of every kind, en passant, castling on both sides and promotions to
    /// every piece, from the standard start and from set-up ones, one a
    /// promotion short of as many knights as a count holds, over many random
    /// games.
    #[test]
    fn a_followed_row_is_the_boards() {
        let starts = [
            None,
            Some("r3k2r/pppq1ppp/2n1bn2/3pp3/1b1PP3/2N1BN2/PPPQ1PPP/R3K2R w KQkq - 0 1"),
            Some("r3k2r/1P4P1/8/8/8/8/1p4p1/R3K2R w KQkq - 0 1"),
            Some("4k3/8/8/8/3pP3/8/8/4K3 b - e3 0 1"),
            Some("8/k5P1/8/8/8/8/NNNNNNN1/KNNNNNNN w - - 0 1"),
        ];
        // Plies, captures by the kind taken, en passant, castling to each
        // side, and promotions by the kind a pawn becomes.
        let (mut plies, mut taken, mut en_passant, mut castled, mut became) = (0, [0; 5], 0, [0; 2], [0; 5]);
        let mut games = RandomGames::new();
        for fen in starts {
            let start = fen.map_or_else(Board::startpos, |f| Board::from_fen(f).unwrap());
            for _ in 0..120 {
                let (mut words, mut seen) = (Vec::new(), Row::of(&start));
                for (mut board, mv, word) in games.game(&start, 160) {
                    match movetable::decode(word).unwrap() {
                        MoveWord::Castle { side, .. } => {
                            castled[usize::from(side == movetable::CastleSide::Long)] += 1;
                        }
                        MoveWord::Normal { captured, promotion, .. } => {
                            en_passant += u32::from(captured == Captured::EnPassant);
                            if let Some((piece, _)) = board.piece_at(mv.to) {
                                taken[piece.index()] += 1;
                            }
                            if let Some(piece) = promotion.map(Piece::from) {
                                became[piece.index()] += 1;
                            }
                        }
                        word => panic!("{word:?}"),
                    }
                    board.play_unchecked(mv);
                    words.push(word);
                    plies += 1;
                    let now = Row::of(&board);
                    for c in 0..2 {
                        seen.pawns[c] |= now.pawns[c];
                        seen.minors[c] |= now.minors[c];
                        seen.majors[c] |= now.majors[c];
                        for k in 0..COUNTED {
                            seen.least[c][k] = seen.least[c][k].min(now.least[c][k]);
                            seen.most[c][k] = seen.most[c][k].max(now.most[c][k]);
                        }
                    }
                    let followed = Row::of_line(fen.map(|_| &start), words.iter().copied()).unwrap();
                    assert_eq!(followed, seen, "{mv} at ply {} from {fen:?}", words.len());
                }
            }
        }
        let rare = [taken.as_slice(), &castled, &became[1..], &[en_passant]].concat();
        assert!(plies > 20_000 && rare.iter().all(|&n| n > 5), "{plies} {rare:?}");
        for word in [0, movetable::NULL_MOVE, FIRST_CASTLE_960, u16::MAX] {
            assert!(Row::of_line(None, [word].into_iter()).is_err(), "{word:#x} names no move of standard chess");
        }
    }
}
