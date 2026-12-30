//! A Stockfish that was downloaded and cannot be put in place is logged and
//! reported without the data folder's path, also when `OSCHESS_BRIDGE_HOME`
//! gives a relative one (#432). The variable, the current folder and the log
//! belong to a process, so the test runs itself again as one of its own.

use std::borrow::Cow;
use std::path::Path;
use std::sync::Mutex;
use std::time::UNIX_EPOCH;

use app::reports::{self, Context, Kind, Report};
use bridge::stockfish::{self, Arch, Build, Transport};
use bridge::{folders, log};

/// Set in the process that installs.
const INSTALLS: &str = "OSCHESS_TEST_INSTALLS";
/// The data folder, as a user may give it.
const HOME: &str = "SensitiveFolder/Profile";

/// Brings the build without a network.
struct Fake;

impl Transport for Fake {
    fn download(&self, _: &str, to: &Path, _: u64) -> Result<(), String> {
        std::fs::write(to, "hello world").map_err(|e| e.to_string())
    }

    fn extract(&self, _: &Path, members: &[String], to: &Path) -> Result<(), String> {
        for name in members {
            let path = to.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "a file").unwrap();
        }
        Ok(())
    }

    fn fetch(&self, url: &str, _: u64) -> Result<Vec<u8>, String> {
        panic!("an installation looks nothing up: {url}")
    }
}

#[test]
fn a_failed_install_names_no_folder() {
    if std::env::var_os(INSTALLS).is_some() {
        return install();
    }
    let top = std::env::temp_dir().join(format!("bridge-install-log-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&top);
    std::fs::create_dir_all(&top).unwrap();
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "a_failed_install_names_no_folder", "--nocapture"])
        .current_dir(&top)
        .env(INSTALLS, "1")
        .env("OSCHESS_BRIDGE_HOME", HOME)
        .output()
        .unwrap();
    let said = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(out.status.success(), "{said}");
    assert!(top.join(HOME).join(log::FILE_NAME).is_file(), "it ran in its own folder: {said}");
    std::fs::remove_dir_all(&top).unwrap();
}

/// Installs a build whose folder cannot be replaced, and looks at the log, the
/// failure raised and the report made of both.
fn install() {
    static RAISED: Mutex<Vec<String>> = Mutex::new(Vec::new());
    let data = folders::data_dir().unwrap();
    log::open(&data);
    log::on_fault(|_, _, text| RAISED.lock().unwrap().push(text.to_string()));

    let build = Build {
        version: Cow::Borrowed("20"),
        arch: Arch::X86_64,
        asset: "test.zip",
        size: 11,
        // SHA-256 of "hello world".
        sha256: Cow::Borrowed("b94d27b9934d3e08a52e52d7da7dabfac484efe37a5380ee9088f7ace2efcde9"),
        exe: "stockfish-test.exe",
    };
    // A partial installation, which is moved aside first: not over a file,
    // and on Windows not while a file in it is open either.
    let engines = data.join("engines");
    std::fs::create_dir_all(engines.join("stockfish-20")).unwrap();
    std::fs::write(engines.join(".previous-stockfish-20"), "in the way").unwrap();
    let _open = std::fs::File::create(engines.join("stockfish-20").join("open")).unwrap();

    let shown = stockfish::install(&data, &build, &Fake, &mut |_| {}).unwrap_err();
    assert!(shown.contains("SensitiveFolder"), "the user is told which folder: {shown}");
    // As the automatic update logs it.
    bridge::log!("Stockfish update: {shown}");

    let raised = RAISED.lock().unwrap().clone();
    assert_eq!(raised.len(), 1, "{raised:?}");
    assert!(raised[0].starts_with("Stockfish 20 was downloaded and not installed: <path>: "), "{raised:?}");
    let text = std::fs::read_to_string(data.join(log::FILE_NAME)).unwrap();
    assert_eq!(text.matches("<path>: ").count(), 2, "{text}");
    let report = Report {
        kind: Kind::Error,
        message: raised[0].clone(),
        tags: vec![],
        fingerprint: raised[0].clone(),
        opening: None,
    };
    let context = Context { log: text.lines().map(String::from).collect(), ..Context::default() };
    let event = reports::event(&report, &context, [1; 16], UNIX_EPOCH);
    assert!(event.envelope.contains("was downloaded and not installed"), "{}", event.envelope);
    for held in [&text, &raised[0], &event.envelope] {
        assert!(!held.contains("SensitiveFolder") && !held.contains("Profile"), "{held}");
    }
}
