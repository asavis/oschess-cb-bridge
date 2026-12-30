//! A Stockfish that was downloaded and cannot be put in place is logged and
//! reported without the data folder's path, however `OSCHESS_BRIDGE_HOME`
//! spells it (#432). The variable, the current folder and the log belong to a
//! process, so the test runs itself again as one of its own for each spelling.

use std::borrow::Cow;
use std::path::Path;
use std::sync::Mutex;
use std::time::UNIX_EPOCH;

use app::reports::{self, Context, Kind, Report};
use bridge::stockfish::{self, Arch, Build, Transport};
use bridge::{folders, log};

/// Set in the process that installs.
const INSTALLS: &str = "OSCHESS_TEST_INSTALLS";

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
    let absolute = top.join("Sensitive Whole").join("Profile");
    let mut homes = vec!["SensitiveFolder/Profile", "Sensitive Slash/Profile/", absolute.to_str().unwrap(), "0", "."];
    if cfg!(unix) {
        // No name on Windows holds a colon.
        homes.push("sub:SensitiveFolder/Profile");
    }
    for home in homes {
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "a_failed_install_names_no_folder", "--nocapture"])
            .current_dir(&top)
            .env(INSTALLS, "1")
            .env("OSCHESS_BRIDGE_HOME", home)
            .output()
            .unwrap();
        let said = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        assert!(out.status.success(), "{home}: {said}");
        assert!(top.join(home).join(log::FILE_NAME).is_file(), "{home}: it ran in its own folder: {said}");
    }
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
    let place = engines.join("stockfish-20").display().to_string();
    assert!(shown.shown.starts_with(&place), "the user is told which folder: {shown:?}");

    let raised = RAISED.lock().unwrap().clone();
    assert_eq!(raised.len(), 1, "{raised:?}");
    // Whole, with its numbers, also where the data folder's name is one of them.
    let reason = shown.shown.strip_prefix(&place).unwrap();
    let line = format!("Stockfish 20 cannot be installed after its download: stockfish-20{reason}");
    assert_eq!(raised[0], line);
    let text = std::fs::read_to_string(data.join(log::FILE_NAME)).unwrap();
    assert_eq!(text.matches(&line).count(), 1, "{text}");
    let report = Report {
        kind: Kind::Error,
        message: raised[0].clone(),
        tags: vec![],
        fingerprint: raised[0].clone(),
        opening: None,
    };
    let context = Context { log: reports::log_tail(&data.join(log::FILE_NAME)), ..Context::default() };
    let event = reports::event(&report, &context, [1; 16], UNIX_EPOCH);
    assert_eq!(event.envelope.matches("cannot be installed after its download").count(), 3, "{}", event.envelope);
    for held in [&text, &raised[0], &event.envelope] {
        assert!(!held.contains("Sensitive") && !held.contains("Profile"), "{held}");
    }
}
