//! The third-party notices the Windows app carries (#395).
//!
//! `ui/third-party-notices.txt` goes into the executable with the rest of
//! `ui/`, so the installer, the bare executable and the Store package all
//! carry it. This test builds its text from `cargo tree` and `cargo metadata`
//! for the app's Windows release build, and fails while the committed file
//! differs: a change to `Cargo.lock` that adds, removes or bumps a crate of
//! that build needs
//!
//! ```text
//! UPDATE_NOTICES=1 python3 scripts/target_slot.py cargo test -p app --test notices
//! ```
//!
//! which writes the file instead. A crate whose published archive holds no
//! licence file takes its texts from `notices/<name>-<version>/`, fetched from
//! the commit its `.cargo_vcs_info.json` names. `notices/rust-<channel>/`
//! holds the standard library's, for the toolchain `rust-toolchain.toml`
//! pins: the files of its own notice, from the toolchain's
//! `share/doc/rust/COPYRIGHT-library.html` and `licenses/`; under `library/`,
//! the licence files of rust-lang/rust's `library/` at that tag for the code
//! it compiles into a program; and under `crates/`, a folder per crate from
//! crates.io that the library links for `TARGET`, as the rlibs under
//! `lib/rustlib/<TARGET>/lib` name them.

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
/// The feature the Tauri CLI turns on when it builds the release.
const RELEASE_FEATURES: [&str; 2] = ["--features", "tauri/custom-protocol"];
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

The crates are those compiled into the executable as its release builds it.
Build scripts and procedural macros run only while it is built, so neither
they nor their own dependencies are in it. Each crate names its source on
crates.io, the exact code built into the app, and the numbers of its licence
texts: every licence, notice and copyright file its published archive holds,
at any depth. A text that several crates share is printed once, under its
number, in the last part.";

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

/// The channel `rust-toolchain.toml` pins, which builds every release.
fn toolchain() -> String {
    let file = fs::read_to_string(app_dir().join("../../rust-toolchain.toml")).expect("rust-toolchain.toml");
    let line = file.lines().find_map(|line| line.trim().strip_prefix("channel")).expect("a channel line");
    line.trim().trim_start_matches('=').trim().trim_matches('"').to_string()
}

/// What `cargo <args> --manifest-path <the workspace's>` prints.
fn cargo(args: &[&str]) -> Vec<u8> {
    let output = Command::new(env!("CARGO"))
        .args(args)
        .arg("--manifest-path")
        .arg(app_dir().join("../../Cargo.toml"))
        .output()
        .expect("cargo runs");
    assert!(output.status.success(), "cargo {} failed: {}", args[0], String::from_utf8_lossy(&output.stderr));
    output.stdout
}

fn metadata() -> Value {
    let args = ["metadata", "--locked", "--format-version", "1", "--filter-platform", TARGET];
    let out = cargo(&[&args[..], &RELEASE_FEATURES[..]].concat());
    serde_json::from_slice(&out).expect("cargo metadata prints JSON")
}

/// The (name, version) of every crate from crates.io compiled into the app's
/// executable as the release builds it: `app` and its normal dependencies for
/// `TARGET`, with `RELEASE_FEATURES`. `no-proc-macro` leaves out the
/// procedural macros and what they depend on, which run only in the build, as
/// build scripts do; Cargo's unit graph for that build has the same set.
fn compiled(members: &HashSet<Member>) -> HashSet<(String, String)> {
    let args = ["tree", "--locked", "-p", "app", "-e", "normal,no-proc-macro", "--target", TARGET];
    let format = ["--prefix", "none", "--format", "{p}"];
    let out = cargo(&[&args[..], &RELEASE_FEATURES[..], &format[..]].concat());
    from_crates_io(&String::from_utf8(out).expect("cargo tree prints UTF-8"), members)
}

/// A crate of the bridge's own: name, version and folder.
type Member = (String, String, PathBuf);

/// The workspace's members, as `cargo metadata` names them.
fn members(meta: &Value) -> HashSet<Member> {
    let ids: HashSet<&str> = items(&meta["workspace_members"]).iter().filter_map(Value::as_str).collect();
    let member = |package: &Value| {
        let (name, version) = name_and_version(package);
        let folder = Path::new(str_of(package, "manifest_path")).parent().expect("the crate's folder");
        (name, version, folder.to_path_buf())
    };
    items(&meta["packages"]).iter().filter(|p| ids.contains(str_of(p, "id"))).map(member).collect()
}

/// The packages from crates.io in `cargo tree`'s lines. It prints one as
/// `name vX`, and any other with its source after it, both with ` (*)` when
/// repeated. A member of the workspace, matched by name, version and folder,
/// is the bridge's own. Any other source fails, a path inside the repository
/// included: its notice would need a source of its own.
fn from_crates_io(tree: &str, members: &HashSet<Member>) -> HashSet<(String, String)> {
    let mut found = HashSet::new();
    for line in tree.lines() {
        let line = line.trim_end().trim_end_matches(" (*)");
        let mut words = line.splitn(3, ' ');
        let (Some(name), Some(version)) = (words.next(), words.next()) else { continue };
        let version = version.strip_prefix('v').unwrap_or_else(|| panic!("cargo tree printed {line:?}"));
        match words.next() {
            None => {
                found.insert((name.to_string(), version.to_string()));
            }
            Some(source) => {
                let folder = source.strip_prefix('(').and_then(|s| s.strip_suffix(')')).unwrap_or(source);
                let member = (name.to_string(), version.to_string(), PathBuf::from(folder));
                assert!(members.contains(&member), "{name} {version} comes from {source}: not crates.io, not a member");
            }
        }
    }
    found
}

fn str_of<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or_else(|| panic!("{key} in {value}"))
}

fn items(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

fn name_and_version(package: &Value) -> (String, String) {
    (str_of(package, "name").to_string(), str_of(package, "version").to_string())
}

/// The packages from crates.io compiled into the app's executable
/// ([`compiled`]), in name and version order.
fn linked(meta: &Value) -> Vec<&Value> {
    let mut wanted = compiled(&members(meta));
    let mut linked: Vec<&Value> = items(&meta["packages"])
        .iter()
        .filter(|p| p["source"].as_str() == Some(CRATES_IO))
        .filter(|p| wanted.remove(&name_and_version(p)))
        .collect();
    assert!(wanted.is_empty(), "cargo tree names packages from crates.io that cargo metadata does not: {wanted:?}");
    linked.sort_by_key(|p| name_and_version(p));
    linked
}

/// A licence, notice or copyright file, by its path in the crate with `/`
/// between folders: its name says so, or it lies in a `LICENSES` folder,
/// where the REUSE layout keeps one text per licence.
fn is_licence(path: &str) -> bool {
    let path = path.to_ascii_lowercase();
    let mut parts = path.rsplit('/');
    let name = parts.next().unwrap_or_default();
    ["licen", "copying", "copyright", "notice", "unlicense"].iter().any(|start| name.starts_with(start))
        || parts.any(|folder| folder == "licenses" || folder == "licences")
}

/// `raw` as UTF-8 with LF line ends, no trailing spaces and no blank lines at
/// either end; empty when nothing is left.
fn normalise(raw: &[u8], what: &Path) -> String {
    let text = std::str::from_utf8(raw).unwrap_or_else(|e| panic!("{} is not UTF-8: {e}", what.display()));
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let lines: Vec<&str> = text.split('\n').map(str::trim_end).collect();
    lines.join("\n").trim_matches('\n').to_string()
}

/// The files under `dir`, at any depth, whose path from `dir` (with `/`
/// between folders) `wanted` accepts, as (that path, text), in path order. A
/// file with no text once normalised is left out.
fn texts_in(dir: &Path, wanted: impl Fn(&str) -> bool) -> Vec<(String, String)> {
    let mut found = Vec::new();
    let mut folders = vec![dir.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(&folder).unwrap_or_else(|e| panic!("{}: {e}", folder.display())) {
            let entry = entry.expect("a directory entry");
            let (path, kind) = (entry.path(), entry.file_type().expect("a file type"));
            if kind.is_dir() {
                folders.push(path);
            } else if kind.is_file() {
                let relative = path.strip_prefix(dir).expect("a path under the folder");
                let parts: Vec<String> =
                    relative.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
                let relative = parts.join("/");
                if wanted(&relative) {
                    let text = normalise(&fs::read(&path).expect("a readable licence file"), &path);
                    if !text.is_empty() {
                        found.push((relative, text));
                    }
                }
            }
        }
    }
    found.sort();
    found
}

/// A crate's licence texts: every licence, notice or copyright file in its
/// folder `dir` at any depth, then its declared `license_file` when that is
/// none of them, then every file of `extra`, if given. Blank files give none.
fn crate_texts(dir: &Path, license_file: Option<&str>, extra: Option<&Path>) -> Vec<(String, String)> {
    let mut texts = texts_in(dir, is_licence);
    if let Some(file) = license_file {
        let named = file.replace('\\', "/");
        let named = named.trim_start_matches("./").to_string();
        if !texts.iter().any(|(have, _)| *have == named) {
            let path = dir.join(file);
            let text = normalise(&fs::read(&path).expect("the license_file"), &path);
            if !text.is_empty() {
                texts.push((named, text));
            }
        }
    }
    if let Some(extra) = extra {
        texts.extend(texts_in(extra, |_| true));
    }
    texts
}

/// The Rust standard library's own texts, every file of `dir` outside
/// `crates/`, and the crates from crates.io it links, one folder of
/// `dir/crates` each, named `<name>-<version>`.
fn standard_library(dir: &Path) -> (Vec<(String, String)>, Vec<Crate>) {
    let own = texts_in(dir, |path| !path.starts_with("crates/"));
    let mut crates = Vec::new();
    let from_crates_io = dir.join("crates");
    for entry in fs::read_dir(&from_crates_io).unwrap_or_else(|e| panic!("{}: {e}", from_crates_io.display())) {
        let entry = entry.expect("a directory entry");
        if !entry.file_type().expect("a file type").is_dir() {
            continue;
        }
        let folder = entry.file_name().to_string_lossy().into_owned();
        let (name, version) = folder.rsplit_once('-').unwrap_or_else(|| panic!("{folder} is not <name>-<version>"));
        let texts = texts_in(&entry.path(), |_| true);
        assert!(!texts.is_empty(), "{folder} of the standard library has no licence text");
        let (name, version) = (name.to_string(), version.to_string());
        crates.push(Crate { name, version, licence: None, repository: None, texts });
    }
    crates.sort_by(|a, b| (&a.name, &a.version).cmp(&(&b.name, &b.version)));
    (own, crates)
}

/// The crates the app links with their texts, and the folders of `EXTRA`
/// that no crate used, leaving out `rust`, the standard library's.
fn crates(meta: &Value, rust: &str) -> (Vec<Crate>, Vec<String>) {
    let extra = app_dir().join(EXTRA);
    let mut unused: HashSet<String> = fs::read_dir(&extra)
        .expect("the notices folder")
        .map(|entry| entry.expect("a directory entry").file_name().to_string_lossy().into_owned())
        .filter(|name| name != rust)
        .collect();
    let mut crates = Vec::new();
    for package in linked(meta) {
        let (name, version) = name_and_version(package);
        let dir = Path::new(str_of(package, "manifest_path")).parent().expect("the crate's folder");
        let folder = format!("{name}-{version}");
        let own = unused.remove(&folder).then(|| extra.join(&folder));
        let texts = crate_texts(dir, package["license_file"].as_str(), own.as_deref());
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

/// A crate's entry: its name, version, licence, source, repository and the
/// numbers of its texts.
fn entry(out: &mut String, texts: &mut Texts, c: &Crate) {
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

fn render(crates: &[Crate], channel: &str, rust: &[(String, String)], rust_crates: &[Crate]) -> String {
    let mut texts = Texts::default();
    let mut out = String::from(PREAMBLE);
    heading(&mut out, &format!("The Rust standard library (Rust {channel})"));
    out.push_str("\nBuilt into every Rust program. Its own notice, COPYRIGHT-library.txt, names\n");
    out.push_str("the licence of each part; the Unicode tables of library/core/src/unicode\n");
    out.push_str("are under Unicode-3.0. The texts under library/ come with the parts it\n");
    out.push_str("compiles into a program: compiler_builtins, with code ported from LLVM's\n");
    out.push_str("compiler-rt (MIT AND Apache-2.0 WITH LLVM-exception), its libm (MIT), and\n");
    out.push_str("core's simd and arch modules.\n    Licence: Apache-2.0 OR MIT\n");
    out.push_str(&format!("    Source: https://github.com/rust-lang/rust/tree/{channel}/library\n"));
    out.push_str(&format!("    Texts: {}\n", texts.refer(rust)));
    out.push_str(&format!("\nFor {TARGET} it links these crates from crates.io:\n"));
    for c in rust_crates {
        entry(&mut out, &mut texts, c);
    }
    heading(&mut out, "The installer");
    out.push_str(&format!("\n{INSTALLER}\n"));
    heading(&mut out, &format!("Crates ({}, for {TARGET})", crates.len()));
    for c in crates {
        entry(&mut out, &mut texts, c);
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
    let channel = toolchain();
    let rust = format!("rust-{channel}");
    let rust_dir = app_dir().join(EXTRA).join(&rust);
    assert!(
        rust_dir.is_dir(),
        "the toolchain is {channel}: add crates/app/{EXTRA}/{rust}/ as CLAUDE.md (\"Code\") says"
    );
    let (rust_texts, rust_crates) = standard_library(&rust_dir);
    assert!(!rust_texts.is_empty(), "crates/app/{EXTRA}/{rust}/ holds no text of the standard library's own");
    let meta = metadata();
    let (crates, unused) = crates(&meta, &rust);
    assert!(
        unused.is_empty(),
        "crates/app/{EXTRA}/ holds texts for crates the Windows app does not link (a version bump?): {unused:?}"
    );
    let expected = render(&crates, &channel, &rust_texts, &rust_crates);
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
fn a_crate_gives_every_licence_file_at_any_depth_and_never_a_blank_one() {
    let dir = std::env::temp_dir().join(format!("oschess-notices-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("src/tables")).unwrap();
    fs::create_dir_all(dir.join("extra")).unwrap();
    fs::write(dir.join("LICENSE-MIT"), "MIT\r\n").unwrap();
    fs::write(dir.join("src/tables/LICENSE-UNICODE"), "Unicode").unwrap();
    fs::write(dir.join("src/lib.rs"), "// LICENSE").unwrap();
    fs::write(dir.join("NOTICE"), "\n \n").unwrap();
    fs::write(dir.join("TERMS"), "\u{feff} \r\n").unwrap();
    fs::write(dir.join("extra/READ"), "upstream").unwrap();
    // The REUSE layout: a pointer at the root, the texts in LICENSES/.
    let reuse = dir.join("reuse");
    fs::create_dir_all(reuse.join("LICENSES")).unwrap();
    fs::create_dir_all(reuse.join("src/LicenseProtection")).unwrap();
    fs::write(reuse.join("LICENSE"), "See LICENSES/.").unwrap();
    fs::write(reuse.join("LICENSES/MIT.txt"), "MIT text").unwrap();
    fs::write(reuse.join("LICENSES/BSD-3-Clause.txt"), "BSD text").unwrap();
    fs::write(reuse.join("src/LicenseProtection/mod.rs"), "// code").unwrap();
    let reused = crate_texts(&reuse, None, None);
    fs::remove_dir_all(&reuse).unwrap();
    let texts = crate_texts(&dir, Some("TERMS"), None);
    let blank_only = crate_texts(&dir.join("extra"), Some("../TERMS"), None);
    let with_extra = crate_texts(&dir.join("src/tables"), None, Some(&dir.join("extra")));
    fs::remove_dir_all(&dir).unwrap();
    let pair = |a: &str, b: &str| (a.to_string(), b.to_string());
    assert_eq!(texts, [pair("LICENSE-MIT", "MIT"), pair("src/tables/LICENSE-UNICODE", "Unicode")]);
    assert!(blank_only.is_empty(), "{blank_only:?}");
    assert_eq!(with_extra, [pair("LICENSE-UNICODE", "Unicode"), pair("READ", "upstream")]);
    let want = [pair("LICENSE", "See LICENSES/."), pair("LICENSES/BSD-3-Clause.txt", "BSD text")];
    assert_eq!(reused, [&want[..], &[pair("LICENSES/MIT.txt", "MIT text")]].concat());
}

fn workspace() -> HashSet<Member> {
    let member = |name: &str, version: &str| (name.to_string(), version.to_string(), Path::new("/w/crates").join(name));
    HashSet::from([member("app", "1.4.0"), member("base64", "0.22.1"), member("bridge", "0.1.0")])
}

#[test]
fn the_tree_keeps_crates_from_crates_io_apart_from_the_workspace_s() {
    let tree = "app v1.4.0 (/w/crates/app)\nbase64 v0.22.1\nbase64 v0.22.1 (/w/crates/base64)\n\
                serde v1.0.0\nserde v1.0.0 (*)\nbridge v0.1.0 (/w/crates/bridge) (*)\n\n";
    let pair = |a: &str, b: &str| (a.to_string(), b.to_string());
    assert_eq!(from_crates_io(tree, &workspace()), HashSet::from([pair("base64", "0.22.1"), pair("serde", "1.0.0")]));
}

#[test]
#[should_panic(expected = "not crates.io, not a member")]
fn a_crate_from_git_fails() {
    from_crates_io("app v1.4.0 (/w/crates/app)\nfoo v1.0.0 (https://github.com/x/foo#abc123)\n", &workspace());
}

#[test]
#[should_panic(expected = "not crates.io, not a member")]
fn a_path_crate_inside_the_repository_that_is_no_member_fails() {
    from_crates_io("app v1.4.0 (/w/crates/app)\nexternal v0.1.0 (/w/vendor/external)\n", &workspace());
}

#[test]
fn every_text_is_normalised_the_same_on_every_checkout() {
    let what = Path::new("a text");
    assert_eq!(normalise(b"\xef\xbb\xbf\r\nMIT License \r\n\r\nCopyright\t\r\n\r\n", what), "MIT License\n\nCopyright");
    assert_eq!(normalise(b" \n\n", what), "");
    assert!(is_licence("LICENSE-MIT") && is_licence("license.spdx") && is_licence("COPYING"));
    assert!(is_licence("NOTICE.txt") && is_licence("UNLICENSE") && is_licence("Copyright.md"));
    assert!(is_licence("LICENSES/MIT.txt") && is_licence("third/licences/zlib.txt") && is_licence("src/spin/LICENSE"));
    assert!(!is_licence("README.md") && !is_licence("Cargo.toml"));
    assert!(!is_licence("src/Windows/Win32/Security/LicenseProtection/mod.rs"));
}
