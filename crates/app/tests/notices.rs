//! The third-party notices the Windows app carries (#395).
//!
//! `ui/third-party-notices.txt` goes into the executable with the rest of
//! `ui/`, so the installer, the bare executable and the Store package all
//! carry it. This test builds its text from `cargo metadata` for the app's
//! Windows target and fails while the committed file differs: a change to
//! `Cargo.lock` that adds, removes or bumps a crate of that build needs
//!
//! ```text
//! UPDATE_NOTICES=1 python3 scripts/target_slot.py cargo test -p app --test notices
//! ```
//!
//! which writes the file instead. A crate whose published archive holds no
//! licence file takes its texts from `notices/<name>-<version>/`, fetched from
//! the commit its `.cargo_vcs_info.json` names; `notices/rust/` holds the
//! Rust standard library's.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;

/// The target the release builds the Windows app for.
const TARGET: &str = "x86_64-pc-windows-msvc";
/// The generated file, under the app's crate.
const NOTICES: &str = "ui/third-party-notices.txt";
/// Texts a crate's published archive lacks, under the app's crate.
const EXTRA: &str = "notices";
/// The folder of `EXTRA` that holds the Rust standard library's texts.
const RUST: &str = "rust";
/// The only source a crate of the build may come from.
const CRATES_IO: &str = "registry+https://github.com/rust-lang/crates.io-index";
/// The width of the rules between parts and texts.
const RULE: usize = 78;

const PREAMBLE: &str = "\
Third-party notices: oschess bridge for Windows

The oschess bridge is free software under the GNU Affero General Public
License 3.0 only. Its source is at https://github.com/asavis/oschess-cb-bridge.
Its Windows app is built with the third-party software listed here, under the
licences given with each. This file is generated from the app's Cargo.lock by
crates/app/tests/notices.rs.

Each crate names its source on crates.io, the exact code built into the app,
and the numbers of its licence texts. A text that several crates share is
printed once, under its number, in the last part.";

const INSTALLER: &str = "\
oschess-bridge-setup.exe is made with NSIS, https://nsis.sourceforge.io, under
the zlib/libpng licence; its LZMA compression module is under the Common
Public License 1.0, and its source is at that address. The installer also
carries Tauri's NSIS plugin, nsis_tauri_utils, under MIT OR Apache-2.0, whose
source is at https://github.com/tauri-apps/nsis-tauri-utils.";

fn app_dir() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

/// A crate the app links, and its licence texts as (file name, text).
struct Crate {
    name: String,
    version: String,
    licence: Option<String>,
    repository: Option<String>,
    texts: Vec<(String, String)>,
}

fn metadata() -> Value {
    let manifest = app_dir().join("../../Cargo.toml");
    let output = Command::new(env!("CARGO"))
        .args(["metadata", "--locked", "--format-version", "1", "--filter-platform", TARGET, "--manifest-path"])
        .arg(&manifest)
        .output()
        .expect("cargo runs");
    assert!(output.status.success(), "cargo metadata failed: {}", String::from_utf8_lossy(&output.stderr));
    serde_json::from_slice(&output.stdout).expect("cargo metadata prints JSON")
}

fn str_of<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or_else(|| panic!("{key} in {value}"))
}

fn items(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

/// Every package outside the workspace that `app` reaches through normal
/// dependencies, the ones its executable links; build and dev dependencies
/// are not in it. In name and version order.
fn linked(meta: &Value) -> Vec<&Value> {
    let members: HashSet<&str> = items(&meta["workspace_members"]).iter().filter_map(Value::as_str).collect();
    let packages: HashMap<&str, &Value> = items(&meta["packages"]).iter().map(|p| (str_of(p, "id"), p)).collect();
    let nodes: HashMap<&str, &Value> = items(&meta["resolve"]["nodes"]).iter().map(|n| (str_of(n, "id"), n)).collect();
    let app = *members.iter().find(|id| str_of(packages[*id], "name") == "app").expect("the app package");
    let (mut seen, mut stack) = (HashSet::new(), vec![app]);
    while let Some(id) = stack.pop() {
        if !seen.insert(id) {
            continue;
        }
        for dep in items(&nodes[id]["deps"]) {
            if items(&dep["dep_kinds"]).iter().any(|kind| kind["kind"].is_null()) {
                stack.push(str_of(dep, "pkg"));
            }
        }
    }
    let mut linked: Vec<&Value> = seen.into_iter().filter(|id| !members.contains(id)).map(|id| packages[id]).collect();
    let key = |p: &Value| (str_of(p, "name").to_string(), str_of(p, "version").to_string());
    linked.sort_by_key(|p| key(p));
    linked
}

/// A licence, notice or copyright file, by its name.
fn is_licence(file: &str) -> bool {
    let file = file.to_ascii_lowercase();
    ["licen", "copying", "copyright", "notice", "unlicense"].iter().any(|start| file.starts_with(start))
}

/// `raw` as UTF-8 with LF line ends, no trailing spaces and no blank lines at
/// either end; empty when nothing is left.
fn normalise(raw: &[u8], what: &Path) -> String {
    let text = std::str::from_utf8(raw).unwrap_or_else(|e| panic!("{} is not UTF-8: {e}", what.display()));
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let lines: Vec<&str> = text.split('\n').map(str::trim_end).collect();
    lines.join("\n").trim_matches('\n').to_string()
}

/// The licence files directly in `dir`, by name, as (file name, text).
fn texts_in(dir: &Path, wanted: impl Fn(&str) -> bool) -> Vec<(String, String)> {
    let mut files: Vec<PathBuf> = fs::read_dir(dir)
        .unwrap_or_else(|e| panic!("{}: {e}", dir.display()))
        .map(|entry| entry.expect("a directory entry").path())
        .filter(|path| path.is_file() && path.file_name().and_then(|n| n.to_str()).is_some_and(&wanted))
        .collect();
    files.sort();
    files
        .into_iter()
        .map(|path| {
            let text = normalise(&fs::read(&path).expect("a readable licence file"), &path);
            (path.file_name().unwrap().to_string_lossy().into_owned(), text)
        })
        .filter(|(_, text)| !text.is_empty())
        .collect()
}

/// The crates the app links with their texts, and the folders of `EXTRA`
/// that no crate used.
fn crates(meta: &Value) -> (Vec<Crate>, Vec<String>) {
    let extra = app_dir().join(EXTRA);
    let mut unused: HashSet<String> = fs::read_dir(&extra)
        .expect("the notices folder")
        .map(|entry| entry.expect("a directory entry").file_name().to_string_lossy().into_owned())
        .filter(|name| name != RUST)
        .collect();
    let mut crates = Vec::new();
    for package in linked(meta) {
        let (name, version) = (str_of(package, "name").to_string(), str_of(package, "version").to_string());
        assert_eq!(package["source"].as_str(), Some(CRATES_IO), "{name} {version} does not come from crates.io");
        let dir = Path::new(str_of(package, "manifest_path")).parent().expect("the crate's folder").to_path_buf();
        let mut texts = texts_in(&dir, is_licence);
        if let Some(file) = package["license_file"].as_str() {
            let path = dir.join(file);
            let named = path.file_name().unwrap().to_string_lossy().into_owned();
            if !texts.iter().any(|(have, _)| *have == named) {
                texts.push((named, normalise(&fs::read(&path).expect("the license_file"), &path)));
            }
        }
        let folder = format!("{name}-{version}");
        if unused.remove(&folder) {
            texts.extend(texts_in(&extra.join(&folder), |_| true));
        }
        assert!(!texts.is_empty(), "{name} {version} has no licence text: add it under crates/app/{EXTRA}/{folder}/");
        let licence = package["license"].as_str().map(str::to_string);
        let repository = package["repository"].as_str().map(str::to_string);
        crates.push(Crate { name, version, licence, repository, texts });
    }
    let mut unused: Vec<String> = unused.into_iter().collect();
    unused.sort();
    (crates, unused)
}

/// Numbers each distinct text in the order of first use.
#[derive(Default)]
struct Texts {
    numbers: HashMap<String, usize>,
    texts: Vec<String>,
}

impl Texts {
    /// "[n] FILE, …" for `texts`, numbering the new ones.
    fn refer(&mut self, texts: &[(String, String)]) -> String {
        let refs: Vec<String> = texts
            .iter()
            .map(|(file, text)| {
                let next = self.texts.len() + 1;
                let number = *self.numbers.entry(text.clone()).or_insert(next);
                if number == next {
                    self.texts.push(text.clone());
                }
                format!("[{number}] {file}")
            })
            .collect();
        refs.join(", ")
    }
}

fn heading(out: &mut String, title: &str) {
    out.push_str(&format!("\n\n{}\n{title}\n{}\n", "=".repeat(RULE), "=".repeat(RULE)));
}

fn render(crates: &[Crate], rust: &[(String, String)]) -> String {
    let mut texts = Texts::default();
    let mut out = String::from(PREAMBLE);
    heading(&mut out, "The Rust standard library");
    out.push_str("\nBuilt into every Rust program.\n    Licence: MIT OR Apache-2.0\n");
    out.push_str("    Source: https://github.com/rust-lang/rust\n");
    out.push_str(&format!("    Texts: {}\n", texts.refer(rust)));
    heading(&mut out, "The installer");
    out.push_str(&format!("\n{INSTALLER}\n"));
    heading(&mut out, &format!("Crates ({}, for {TARGET})", crates.len()));
    for c in crates {
        out.push_str(&format!("\n{} {}\n", c.name, c.version));
        if let Some(licence) = &c.licence {
            out.push_str(&format!("    Licence: {licence}\n"));
        }
        out.push_str(&format!("    Source: https://crates.io/crates/{}/{}\n", c.name, c.version));
        if let Some(repository) = &c.repository {
            out.push_str(&format!("    Repository: {repository}\n"));
        }
        out.push_str(&format!("    Texts: {}\n", texts.refer(&c.texts)));
    }
    heading(&mut out, "Licence texts");
    for (index, text) in texts.texts.iter().enumerate() {
        out.push_str(&format!("\n[{}]\n{}\n\n{text}\n", index + 1, "-".repeat(RULE)));
    }
    out
}

/// The first line where `committed` and `expected` differ, for the message.
fn first_difference(committed: &str, expected: &str) -> String {
    let (mut old, mut new) = (committed.lines(), expected.lines());
    for number in 1.. {
        match (old.next(), new.next()) {
            (None, None) => break,
            (a, b) if a == b => {}
            (a, b) => return format!("line {number}: committed {a:?}, expected {b:?}"),
        }
    }
    "line ends or the end of the file".to_string()
}

#[test]
fn the_notices_cover_every_crate_the_windows_app_links() {
    let meta = metadata();
    let (crates, unused) = crates(&meta);
    assert!(
        unused.is_empty(),
        "crates/app/{EXTRA}/ holds texts for crates the Windows app does not link (a version bump?): {unused:?}"
    );
    let rust = texts_in(&app_dir().join(EXTRA).join(RUST), |_| true);
    assert!(!rust.is_empty(), "the Rust standard library's licence text is missing");
    let expected = render(&crates, &rust);
    let path = app_dir().join(NOTICES);
    if std::env::var_os("UPDATE_NOTICES").is_some() {
        fs::write(&path, &expected).expect("the notices file is written");
        return;
    }
    let committed = fs::read_to_string(&path).unwrap_or_default();
    assert!(
        committed == expected,
        "crates/app/{NOTICES} is out of date with Cargo.lock ({}); write it with \
         UPDATE_NOTICES=1 python3 scripts/target_slot.py cargo test -p app --test notices",
        first_difference(&committed, &expected)
    );
}

#[test]
fn every_text_is_normalised_the_same_on_every_checkout() {
    let what = Path::new("a text");
    assert_eq!(normalise(b"\xef\xbb\xbf\r\nMIT License \r\n\r\nCopyright\t\r\n\r\n", what), "MIT License\n\nCopyright");
    assert_eq!(normalise(b" \n\n", what), "");
    assert!(is_licence("LICENSE-MIT") && is_licence("license.spdx") && is_licence("COPYING"));
    assert!(is_licence("NOTICE.txt") && is_licence("UNLICENSE") && is_licence("Copyright.md"));
    assert!(!is_licence("README.md") && !is_licence("Cargo.toml"));
}
