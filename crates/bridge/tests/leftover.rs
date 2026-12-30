//! What a write that did not end left beside a PGN file goes at the next
//! start, and the log tells of it by the database's id alone, without its
//! folder or name (#432). The log is one per process, so the test that opens it
//! has a binary of its own.

use std::path::Path;

use bridge::catalog::id_of;
use bridge::log;

mod common;
use common::{TestBridge, app_of};

/// Keeps what is beside a file from being removed while it lives.
struct Kept(
    #[cfg(unix)] std::path::PathBuf,
    #[cfg(windows)]
    #[allow(dead_code)]
    std::fs::File,
);

impl Kept {
    /// Keeps `file` in its folder: Unix asks the folder, Windows whoever has
    /// the file open.
    fn new(file: &Path) -> Kept {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let folder = file.parent().unwrap().to_path_buf();
            std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o555)).unwrap();
            Kept(folder)
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            // FILE_SHARE_READ alone: nobody may delete it.
            Kept(std::fs::OpenOptions::new().read(true).share_mode(1).open(file).unwrap())
        }
    }
}

#[cfg(unix)]
impl Drop for Kept {
    fn drop(&mut self) {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o755));
    }
}

#[test]
fn what_a_write_left_is_logged_by_the_databases_id() {
    let top = std::env::temp_dir().join(format!("bridge-leftover-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&top);
    let data = top.join("data");
    log::open(&data);

    // Folders and names of the user's own.
    let database = |folder: &str, name: &str| {
        let folder = top.join(folder);
        std::fs::create_dir_all(&folder).unwrap();
        let (path, left) = (folder.join(name), folder.join(format!("{name}.oschess-tmp")));
        std::fs::write(&path, "[Event \"?\"]\n\n1. e4 *\n").unwrap();
        std::fs::write(&left, "half a file").unwrap();
        (path, left)
    };
    let (gone, gone_left) = database("Jane Doe", "Private Games.pgn");
    let (stuck, stuck_left) = database("Jane Roe", "Private Stuck.pgn");
    let kept = Kept::new(&stuck_left);

    let bridge = TestBridge::new(app_of([gone.clone(), stuck.clone()]));
    drop(bridge);
    drop(kept);
    assert!(!gone_left.exists());

    let log = std::fs::read_to_string(data.join(log::FILE_NAME)).unwrap();
    let lines = |text: &str| log.lines().filter(|l| l.contains(text)).count();
    assert_eq!(
        lines(&format!(" removed what a write that did not end left beside database {}", id_of(&gone))),
        1,
        "{log}"
    );
    // A user whom permissions do not stop, such as root, removes it.
    if stuck_left.exists() {
        let line = format!(" what a write that did not end left beside database {} cannot be removed: ", id_of(&stuck));
        assert_eq!(lines(&line), 1, "{log}");
    } else {
        eprintln!("skipped for a file that stays: permissions do not apply to this user");
    }
    for private in ["Jane", "Private", "oschess-tmp", "<path>"] {
        assert!(!log.contains(private), "{private} in {log}");
    }
    std::fs::remove_dir_all(&top).unwrap();
}
