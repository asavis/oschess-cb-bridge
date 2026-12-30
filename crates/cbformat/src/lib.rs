//! Readers for ChessBase database files.
//!
//! [`v2`] reads the `.2cbh` family written by ChessBase 17 and later, and
//! [`cbh`] the classic `.cbh` family, both into the model of [`game`];
//! [`view::Base`] reads either the same way, and [`pgn`] writes games of both.
//! [`pgnfile`] reads a PGN file as a database, through an index it builds.
//! [`dbitems`] reads the list of databases ChessBase's database window shows.
//! [`replay`] plays decoded moves on a [`chesscore::Board`], checking each
//! move word against the position. [`Limits`] bounds what rendering one game
//! may read.

use std::fmt;
use std::path::PathBuf;

mod bytes;
pub mod cbh;
pub mod codepage;
pub mod dbitems;
pub mod file;
#[cfg(feature = "fixture")]
pub mod fixture;
#[cfg(feature = "fixture")]
pub mod fixture_cbh;
pub mod game;
mod limits;
pub mod movetable;
pub mod pgn;
pub mod pgnfile;
mod recordfile;
pub mod replay;
mod signs;
pub mod v2;
pub mod view;

pub use limits::Limits;

#[derive(Debug)]
pub enum Error {
    Io(PathBuf, std::io::Error),
    Format(String),
    /// A database the reader does not open because its header file states a
    /// format later than it knows. It is what that header suggests: the files
    /// are not examined further, and may be damaged or locked as well.
    Newer(String),
    NoSuchGame(u32),
    Move {
        ply: u32,
        reason: replay::MoveError,
    },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io(path, e) => write!(f, "{}: {e}", path.display()),
            Error::Format(msg) => write!(f, "format error: {msg}"),
            Error::Newer(msg) => write!(f, "a newer format than this reader knows: {msg}"),
            Error::NoSuchGame(id) => write!(f, "no game with id {id}"),
            Error::Move { ply, reason } => write!(f, "move {ply}: {reason}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Io(_, e) => Some(e),
            _ => None,
        }
    }
}

pub type Result<T> = std::result::Result<T, Error>;

/// The README, whose example `cargo test` compiles.
#[cfg(doctest)]
#[doc = include_str!("../../../README.md")]
struct Readme;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_and_source() {
        let io = Error::Io(PathBuf::from("db.2cbh"), std::io::Error::new(std::io::ErrorKind::NotFound, "missing"));
        assert_eq!(io.to_string(), "db.2cbh: missing");
        assert!(std::error::Error::source(&io).is_some());
        assert_eq!(Error::Format("x".into()).to_string(), "format error: x");
        assert_eq!(Error::Newer("x".into()).to_string(), "a newer format than this reader knows: x");
        assert_eq!(Error::NoSuchGame(7).to_string(), "no game with id 7");
        let null = replay::MoveError::NullMove;
        assert_eq!(Error::Move { ply: 3, reason: null }.to_string(), "move 3: null move");
        assert!(std::error::Error::source(&Error::NoSuchGame(1)).is_none());
    }
}
