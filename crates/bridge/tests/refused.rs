//! A database the reader refuses is told apart in the API by why, and logged
//! once with the reader's reason, by its id alone (#418). The log is one per
//! process, so the test that opens it has a binary of its own.

use std::path::{Path, PathBuf};

use bridge::catalog::id_of;
use bridge::log;
use cbformat::fixture::{Builder, quiet};
use cbformat::movetable::{Color, END_OF_LINE, MOVES, Piece};

mod common;
use common::{TestBridge, app_of, get, has_members, has_object, member, objects};

/// Writes a one-game database as `stem` in `folder`, over the one there: of
/// format version 6, or of a later one with longer records.
fn database(folder: &Path, stem: &str, later: bool) -> PathBuf {
    let mut b = Builder::new();
    let e4 = b.moves(1, &[MOVES, quiet(Color::White, Piece::Pawn, "e2", "e4"), END_OF_LINE]);
    b.game(e4);
    match later {
        true => b.format(7, &[0; 32]),
        false => b.version_6(),
    };
    let built = b.write(&format!("refused-{}", stem.replace(' ', "-")));
    for ext in ["2cbh", "2cbg", "2lid"] {
        std::fs::copy(built.dir().join(format!("db.{ext}")), folder.join(format!("{stem}.{ext}"))).unwrap();
    }
    folder.join(format!("{stem}.2cbh"))
}

/// `file` held by another program: on Windows opened with no sharing, as
/// ChessBase holds a database at times; elsewhere closed to this user, unless
/// permissions do not apply to them. Dropped, it is free again.
struct Held {
    #[cfg(windows)]
    _file: std::fs::File,
    #[cfg(unix)]
    path: PathBuf,
}

impl Held {
    #[cfg(windows)]
    fn new(path: &Path) -> Option<Held> {
        use std::os::windows::fs::OpenOptionsExt;
        Some(Held { _file: std::fs::OpenOptions::new().read(true).share_mode(0).open(path).unwrap() })
    }

    #[cfg(unix)]
    fn new(path: &Path) -> Option<Held> {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o000)).unwrap();
        let held = Held { path: path.to_path_buf() };
        std::fs::read(path).is_err().then_some(held)
    }
}

#[cfg(unix)]
impl Drop for Held {
    fn drop(&mut self) {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&self.path, std::fs::Permissions::from_mode(0o644));
    }
}

#[test]
fn a_refused_database_says_why_and_is_logged_once() {
    let top = std::env::temp_dir().join(format!("bridge-refused-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&top);
    // The databases under a folder and names of the user's own.
    let folder = top.join("Jane Doe");
    std::fs::create_dir_all(&folder).unwrap();
    let data = top.join("data");
    log::open(&data);

    let later = database(&folder, "Private Later", true);
    let cut = database(&folder, "Private Cut", false);
    let bytes = std::fs::read(&cut).unwrap();
    std::fs::write(&cut, &bytes[..bytes.len() - 1]).unwrap();
    let busy = database(&folder, "Private Busy", false);
    let held = Held::new(&busy.with_extension("2cbg"));
    if held.is_none() {
        eprintln!("skipped for a held file: permissions do not apply to this user");
    }

    let bridge = TestBridge::new(app_of([later.clone(), cut.clone(), busy.clone()]));
    let port = bridge.port;
    let row = |path: &Path| {
        let (status, body) = get(port, "/v1/databases");
        assert_eq!(status, 200, "{body}");
        let id = format!("\"{}\"", id_of(path));
        objects(&body, "databases").into_iter().find(|d| member(d, "id") == id).unwrap().to_string()
    };
    let logged = |path: &Path| {
        let line = format!(" database {} cannot be opened: ", id_of(path));
        let log = std::fs::read_to_string(data.join(log::FILE_NAME)).unwrap_or_default();
        log.lines().filter_map(|l| l.split_once(&line)).map(|(_, why)| why.to_string()).collect::<Vec<_>>()
    };

    // Looked at again and again, as an open window does.
    for _ in 0..3 {
        let newer = row(&later);
        assert!(has_members(&newer, r#""state":"unreadable","cause":"newerFormat""#), "{newer}");
        for path in [&cut, &busy].into_iter().take(1 + usize::from(held.is_some())) {
            let row = row(path);
            assert!(has_members(&row, r#""state":"unreadable""#) && !row.contains("cause"), "{row}");
        }
    }
    let (_, status) = get(port, "/v1/status");
    let unreadable = 2 + usize::from(held.is_some());
    assert!(has_object(&status, &format!(r#""unreadable":{unreadable}"#)), "{status}");
    let games = |path: &Path| get(port, &format!("/v1/databases/{}/games", id_of(path)));
    let (status, body) = games(&later);
    let error = r#"{"error":{"code":"database_unavailable","message":"The database is not ready","state":"unreadable","cause":"newerFormat"}}"#;
    assert_eq!((status, body.as_str()), (409, error));
    let (status, body) = games(&cut);
    assert!(status == 409 && !body.contains("cause"), "{status} {body}");

    let newer = "a newer format than this reader knows: .2cbh record size 224 in format version 7, expected 192 or 208";
    assert_eq!(logged(&later), [newer]);
    assert_eq!(logged(&cut), ["format error: .2cbh size 415 is not a multiple of 208"]);
    if held.is_some() {
        let busy = logged(&busy);
        assert!(busy.len() == 1 && busy[0].starts_with(".2cbg: "), "{busy:?}");
    }

    // Free again, and saved in a format the reader knows, they open; refused
    // anew, a database is logged anew.
    drop(held);
    assert_eq!(member(&row(&busy), "state"), r#""ready""#);
    database(&folder, "Private Later", false);
    let known = row(&later);
    assert!(has_members(&known, r#""state":"ready""#) && !known.contains("cause"), "{known}");
    database(&folder, "Private Later", true);
    assert!(row(&later).contains("newerFormat"));
    assert_eq!(logged(&later), [newer; 2]);

    // The same files back in place, whose database was still open, end a
    // refusal too.
    let (lid, aside) = (busy.with_extension("2lid"), folder.join("aside"));
    let before = logged(&busy).len();
    for times in 1..=2 {
        std::fs::rename(&lid, &aside).unwrap();
        assert_eq!(member(&row(&busy), "state"), r#""unreadable""#);
        assert_eq!(logged(&busy).len(), before + times);
        std::fs::rename(&aside, &lid).unwrap();
        assert_eq!(member(&row(&busy), "state"), r#""ready""#);
    }

    let log = std::fs::read_to_string(data.join(log::FILE_NAME)).unwrap();
    for private in ["Jane Doe", "Private"] {
        assert!(!log.contains(private), "{private} in {log}");
    }
    drop(bridge);
    let _ = std::fs::remove_dir_all(&top);
}
