//! The UCI engines already installed with ChessBase or Fritz (#13, #53),
//! listed for the user to choose from. Nothing found here is run until the
//! user chooses it; [`crate::engine::probe`] then checks it is a UCI engine.
//!
//! ChessBase keeps an engine the user added by hand as a `.uci` file, INI text
//! naming the executable (`Filename=`), in `%APPDATA%\ChessBase\Engines.UCI`;
//! one moved to a subfolder there is deactivated. Engines installed with the
//! programs live in `Engines` or `Engines.x64` under `Common Files\ChessBase`
//! or `ChessBase` in Program Files. ChessBase's own `.eng` and `.engine`
//! engines are not UCI and are not listed.

use std::collections::HashSet;
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};

use cbformat::codepage::CodePage;

/// An engine found on this computer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    /// The name ChessBase shows, or the engine's folder or file name.
    pub name: String,
    pub path: PathBuf,
    /// Which program it came with: `ChessBase` or `Fritz`.
    pub source: &'static str,
    /// For a build the bridge installed: its version, which names its folder
    /// and finds its licence ([`crate::stockfish::licence`]).
    pub version: Option<String>,
}

/// Where to look: the roaming application data folder and the Program Files
/// folders of this computer, and the bridge's own data folder, whose
/// `engines` holds the builds it installed.
#[derive(Clone, Debug, Default)]
pub struct Roots {
    pub app_data: Option<PathBuf>,
    pub program_files: Vec<PathBuf>,
    pub bridge_data: Option<PathBuf>,
}

impl Roots {
    /// This computer's folders, from the environment; none on other systems.
    pub fn system() -> Roots {
        if !cfg!(windows) {
            return Roots::default();
        }
        let var = |name: &str| std::env::var_os(name).map(PathBuf::from);
        let mut program_files: Vec<PathBuf> =
            ["ProgramFiles", "ProgramFiles(x86)", "ProgramW6432"].iter().filter_map(|n| var(n)).collect();
        program_files.dedup();
        Roots { app_data: var("APPDATA"), program_files, bridge_data: None }
    }
}

/// The source of an engine the bridge installed itself.
pub const BRIDGE: &str = "bridge";

/// The largest `.uci` file read; ChessBase writes a few hundred bytes.
const MAX_UCI_FILE: u64 = 64 << 10;
/// The most engines listed.
const MAX_FOUND: usize = 100;

/// The engines under `roots`, each executable once, in the order found:
/// those added by hand first, then those installed with the programs.
pub fn find(roots: &Roots) -> Vec<Found> {
    find_until(roots, |_| false)
}

/// The engines [`find`] lists, up to the first one that is `enough`.
fn find_until(roots: &Roots, enough: impl Fn(&Found) -> bool) -> Vec<Found> {
    let (mut found, mut known) = (Vec::new(), HashSet::new());
    let _ = each(roots, &mut |f| {
        let key = std::fs::canonicalize(&f.path).unwrap_or_else(|_| f.path.clone());
        if !f.path.is_file() || !known.insert(key) {
            return ControlFlow::Continue(());
        }
        let last = enough(&f) || found.len() + 1 == MAX_FOUND;
        found.push(f);
        if last { ControlFlow::Break(()) } else { ControlFlow::Continue(()) }
    });
    found
}

/// Hands `add` what may be an engine under `roots`, in the list's order, until
/// it has enough.
fn each(roots: &Roots, add: &mut dyn FnMut(Found) -> ControlFlow<()>) -> ControlFlow<()> {
    // The builds the bridge installed first, each in engines\stockfish-<version>.
    if let Some(data) = &roots.bridge_data {
        for folder in folders(&data.join("engines")) {
            let Some(version) = folder.file_name().and_then(|n| n.to_str()).and_then(|n| n.strip_prefix("stockfish-"))
            else {
                continue;
            };
            for path in files(&folder).into_iter().filter(|p| is_stockfish(p)) {
                add(Found {
                    name: format!("Stockfish {version}"),
                    path,
                    source: BRIDGE,
                    version: Some(version.into()),
                })?;
            }
        }
    }
    let mut uci_folders: Vec<PathBuf> = Vec::new();
    if let Some(app_data) = &roots.app_data {
        uci_folders.push(app_data.join("ChessBase").join("Engines.UCI"));
    }
    for base in &roots.program_files {
        uci_folders.push(base.join("Common Files").join("ChessBase").join("Engines.Uci"));
    }
    for folder in &uci_folders {
        for file in files(folder).into_iter().filter(|f| has_extension(f, "uci")) {
            if let Some(f) = read_uci(&file) {
                add(f)?;
            }
        }
    }
    for base in &roots.program_files {
        for parent in [base.join("Common Files").join("ChessBase"), base.join("ChessBase")] {
            for engines in ["Engines.x64", "Engines"] {
                let folder = parent.join(engines);
                let mut candidates: Vec<PathBuf> = files(&folder);
                for sub in folders(&folder) {
                    candidates.extend(files(&sub));
                }
                for path in candidates.into_iter().filter(|p| is_stockfish(p)) {
                    add(Found { name: engine_name(&path), source: source_of(&path), path, version: None })?;
                }
            }
        }
    }
    ControlFlow::Continue(())
}

/// [`name_of`] the `chosen` engine in the list under `roots`, of which no more
/// is looked at than up to that engine.
pub fn listed_name(chosen: &Path, roots: &Roots) -> String {
    name_of(chosen, &find_until(roots, |f| f.path == chosen))
}

/// The name of the `chosen` engine: as `found` names it, else after its file
/// without `.exe`, as the list names an engine by its file. Both the settings
/// and `/v1/status` of an engine that has not run yet (#407) name it so.
pub fn name_of(chosen: &Path, found: &[Found]) -> String {
    match found.iter().find(|f| f.path == chosen) {
        Some(f) => f.name.clone(),
        None => {
            let path = chosen.to_string_lossy();
            path.rsplit(['\\', '/']).next().unwrap_or(&path).trim_end_matches(".exe").to_string()
        }
    }
}

/// The files directly in `folder`, sorted; none when it cannot be read.
fn files(folder: &Path) -> Vec<PathBuf> {
    entries(folder, |t| t.is_file())
}

fn folders(folder: &Path) -> Vec<PathBuf> {
    entries(folder, |t| t.is_dir())
}

fn entries(folder: &Path, keep: impl Fn(std::fs::FileType) -> bool) -> Vec<PathBuf> {
    let Ok(read) = std::fs::read_dir(folder) else { return Vec::new() };
    let mut paths: Vec<PathBuf> =
        read.flatten().filter(|e| e.file_type().is_ok_and(&keep)).map(|e| e.path()).take(1000).collect();
    paths.sort();
    paths
}

fn has_extension(path: &Path, extension: &str) -> bool {
    path.extension().is_some_and(|e| e.eq_ignore_ascii_case(extension))
}

fn is_stockfish(path: &Path) -> bool {
    has_extension(path, "exe")
        && path.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.to_ascii_lowercase().starts_with("stockfish"))
}

/// A Stockfish found in a folder: named after its folder when that names
/// Stockfish (`Stockfish 17.1`), else after its file.
fn engine_name(path: &Path) -> String {
    let folder = path.parent().and_then(|p| p.file_name()).and_then(|n| n.to_str()).unwrap_or_default();
    if folder.to_ascii_lowercase().starts_with("stockfish") {
        return folder.to_string();
    }
    path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
}

fn source_of(path: &Path) -> &'static str {
    if path.to_string_lossy().to_ascii_lowercase().contains("fritz") { "Fritz" } else { "ChessBase" }
}

/// The engine a `.uci` file names: `Name=` and `Filename=` of its `[ENGINE]`
/// section. `None` when the file cannot be read or names no executable.
fn read_uci(file: &Path) -> Option<Found> {
    if std::fs::metadata(file).ok()?.len() > MAX_UCI_FILE {
        return None;
    }
    let text = decode(&std::fs::read(file).ok()?);
    let (mut section, mut name, mut filename) = (String::new(), None, None);
    for line in text.lines().map(str::trim) {
        if let Some(header) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            section = header.trim().to_ascii_uppercase();
            continue;
        }
        if section != "ENGINE" {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else { continue };
        match key.trim().to_ascii_lowercase().as_str() {
            "name" => name = Some(value.trim().to_string()),
            "filename" => filename = Some(value.trim().trim_matches('"').to_string()),
            _ => {}
        }
    }
    let path = PathBuf::from(filename.filter(|f| !f.is_empty())?);
    let name = name.filter(|n| !n.is_empty()).unwrap_or_else(|| engine_name(&path));
    Some(Found {
        name: name.chars().take(100).collect(),
        source: source_of(&path).max(source_of(file)),
        path,
        version: None,
    })
}

/// A `.uci` file's text: UTF-16 with its byte order mark, UTF-8 with or
/// without one, else Windows-1252, as older ChessBase versions write it.
fn decode(bytes: &[u8]) -> String {
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        let units: Vec<u16> = rest.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect();
        return String::from_utf16_lossy(&units);
    }
    CodePage::WESTERN.utf8_or(bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Tree(PathBuf);

    impl Tree {
        fn new(name: &str) -> Tree {
            let dir = std::env::temp_dir().join(format!("bridge-engines-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Tree(dir)
        }

        fn file(&self, relative: &str, bytes: &[u8]) -> PathBuf {
            let path = self.0.join(relative);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, bytes).unwrap();
            path
        }
    }

    /// The text of a `.uci` file that names the engine `file`.
    fn uci(name: &str, file: &Path) -> String {
        format!("[ENGINE]\r\nName={name}\r\nAuthor=x\r\nFilename={}\r\n[OPTIONS]\r\nHash=64\r\n", file.display())
    }

    impl Drop for Tree {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// An engine that has not run yet is named as the settings list it (#407).
    #[test]
    fn an_engine_is_named_as_the_list_names_it() {
        let t = Tree::new("name-at");
        let roots = Roots {
            app_data: Some(t.0.join("AppData")),
            program_files: vec![t.0.join("Program Files")],
            bridge_data: Some(t.0.join("oschess-bridge")),
        };
        let installed = t.file("oschess-bridge/engines/stockfish-19/stockfish-windows-x86-64-universal.exe", b"");
        assert_eq!(listed_name(&installed, &roots), "Stockfish 19", "one the bridge installed");
        let folder = "Program Files/Common Files/ChessBase/Engines.x64/Stockfish 17.1";
        let found = t.file(&format!("{folder}/stockfish-windows-x86-64-avx2.exe"), b"");
        assert_eq!(listed_name(&found, &roots), "Stockfish 17.1", "one found in a folder");
        let lc0 = t.file("Tools/lc0.exe", b"");
        assert_eq!(listed_name(&lc0, &roots), "lc0", "one picked by its file");
        let own = t.file("Tools/engines/stockfish-17/stockfish-tuned.exe", b"");
        assert_eq!(listed_name(&own, &roots), "stockfish-tuned", "one picked in a folder like the bridge's own");
        t.file("AppData/ChessBase/Engines.UCI/Lc0.uci", uci("Lc0 0.31", &lc0).as_bytes());
        assert_eq!(listed_name(&lc0, &roots), "Lc0 0.31", "one added to ChessBase by hand");
        assert_eq!(listed_name(&t.0.join("Tools/gone.exe"), &roots), "gone", "one that is not there");
    }

    #[test]
    fn lists_engines_added_by_hand_and_installed_with_the_programs() {
        let t = Tree::new("list");
        let pf = t.0.join("Program Files");
        let sf17 =
            t.file("Program Files/ChessBase/Engines.x64/Stockfish 17.1/stockfish-windows-x86-64-avx2.exe", b"MZ");
        let sf16 = t.file("Program Files/Common Files/ChessBase/Engines/stockfish_16_x64.exe", b"MZ");
        let lc0 = t.file("Engines/lc0/lc0.exe", b"MZ");
        t.file("Program Files/ChessBase/Engines.x64/Fritz 19/Fritz19.engine", b"x");
        t.file("Program Files/ChessBase/Engines.x64/Komodo/komodo.exe", b"MZ");
        t.file("AppData/ChessBase/Engines.UCI/Lc0.uci", uci("Lc0 0.31", &lc0).as_bytes());
        // The same Stockfish added by hand is listed once, under its hand-given name.
        t.file("AppData/ChessBase/Engines.UCI/SF.uci", uci("Stockfish 17.1 (mine)", &sf17).as_bytes());
        // Deactivated, and naming no file.
        t.file("AppData/ChessBase/Engines.UCI/Inactive/Old.uci", uci("Old", &sf16).as_bytes());
        t.file("AppData/ChessBase/Engines.UCI/Empty.uci", b"[ENGINE]\r\nName=Empty\r\n");
        t.file("AppData/ChessBase/Engines.UCI/Gone.uci", uci("Gone", &t.0.join("missing.exe")).as_bytes());
        let roots = Roots { app_data: Some(t.0.join("AppData")), program_files: vec![pf], bridge_data: None };
        let found = find(&roots);
        let names: Vec<(&str, &str)> = found.iter().map(|f| (f.name.as_str(), f.source)).collect();
        assert_eq!(
            names,
            [("Lc0 0.31", "ChessBase"), ("Stockfish 17.1 (mine)", "ChessBase"), ("stockfish_16_x64", "ChessBase")]
        );
        assert_eq!(found[2].path, sf16);
    }

    #[test]
    fn lists_the_builds_the_bridge_installed_first() {
        let t = Tree::new("bridge");
        let installed = t.file("data/engines/stockfish-19/stockfish-windows-x86-64-universal.exe", b"MZ");
        t.file("data/engines/stockfish-19/Copying.txt", b"GPL");
        t.file("data/engines/.unpack-stockfish-20/stockfish/stockfish.exe", b"MZ");
        t.file("PF/ChessBase/Engines/Stockfish 16/stockfish.exe", b"MZ");
        let roots = Roots { app_data: None, program_files: vec![t.0.join("PF")], bridge_data: Some(t.0.join("data")) };
        let found = find(&roots);
        let names: Vec<(&str, &str)> = found.iter().map(|f| (f.name.as_str(), f.source)).collect();
        assert_eq!(names, [("Stockfish 19", BRIDGE), ("Stockfish 16", "ChessBase")]);
        assert_eq!(found[0].path, installed);
        let versions: Vec<Option<&str>> = found.iter().map(|f| f.version.as_deref()).collect();
        assert_eq!(versions, [Some("19"), None], "only a build the bridge installed has a version");
    }

    /// A build laid out as `stockfish::install` lays it out is listed with the
    /// version that finds its licence: the folder names are the bridge's own,
    /// and nobody else parses them.
    #[test]
    fn a_build_the_bridge_installed_names_the_version_that_finds_its_licence() {
        use crate::stockfish::{self, Arch, Build};
        let t = Tree::new("licence");
        let data = t.0.join("data");
        let build = Build::for_arch(Arch::X86_64);
        for file in [build.installed(&data), build.dir(&data).join(stockfish::LICENCE)] {
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(&file, b"MZ").unwrap();
        }
        let found = find(&Roots { bridge_data: Some(data.clone()), ..Roots::default() });
        assert_eq!(found.len(), 1);
        let version = found[0].version.as_deref().expect("a version");
        assert_eq!(version, build.version);
        let licence = stockfish::licence(&data, version).expect("a Stockfish version");
        assert_eq!(licence, build.dir(&data).join(stockfish::LICENCE));
        assert!(licence.is_file());
    }

    #[test]
    fn names_a_folder_found_stockfish_after_its_folder_and_fritz_by_its_path() {
        let t = Tree::new("names");
        t.file("PF/ChessBase/Engines/Stockfish 16/sf.exe", b"MZ");
        t.file("PF/ChessBase/Engines/Fritz 20 Engines/stockfish-fritz.exe", b"MZ");
        let found = find(&Roots { app_data: None, program_files: vec![t.0.join("PF")], bridge_data: None });
        let names: Vec<(&str, &str)> = found.iter().map(|f| (f.name.as_str(), f.source)).collect();
        assert_eq!(names, [("stockfish-fritz", "Fritz")]);
        let found = find(&Roots { app_data: None, program_files: vec![t.0.join("PF")], bridge_data: None });
        assert!(
            found.iter().all(|f| f.path.file_name().unwrap() != "sf.exe"),
            "only files named stockfish are guessed"
        );
        t.file("PF/ChessBase/Engines/Stockfish 16/stockfish.exe", b"MZ");
        let found = find(&Roots { app_data: None, program_files: vec![t.0.join("PF")], bridge_data: None });
        assert!(found.iter().any(|f| f.name == "Stockfish 16"));
    }

    #[test]
    fn reads_uci_files_in_the_encodings_chessbase_writes() {
        let t = Tree::new("encodings");
        let exe = t.file("e.exe", b"MZ");
        let text = format!("[Engine]\nname = Stöckfish\nFILENAME=\"{}\"\n", exe.display());
        let mut utf16 = vec![0xFF, 0xFE];
        utf16.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
        let mut latin = Vec::new();
        for c in text.chars() {
            latin.push(if c == 'ö' { 0xF6 } else { c as u8 });
        }
        for (label, bytes) in [("utf8", text.clone().into_bytes()), ("utf16", utf16), ("1252", latin)] {
            let file = t.file(&format!("{label}.uci"), &bytes);
            let found = read_uci(&file).unwrap_or_else(|| panic!("{label}"));
            assert_eq!((found.name.as_str(), found.path.as_path()), ("Stöckfish", exe.as_path()), "{label}");
        }
        assert_eq!(decode(&[0x80]), "€");
    }
}
