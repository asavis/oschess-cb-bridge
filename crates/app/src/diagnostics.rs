//! The log lines of failures that used to vanish (#332): panics, which the
//! tray app's missing standard error swallowed, and errors in the windows'
//! scripts, which reached no log at all. The log holds no path (#117), so text
//! of several lines has its paths replaced ([`without_paths`]) before the lines
//! are joined.

use bridge::log::without_paths;
use bridge::sync::lock;
use std::collections::HashMap;
use std::sync::Mutex;

/// The longest message of a page's script the log keeps, in characters.
const MESSAGE_CHARS: usize = 300;

/// How many script errors of one window a run logs.
pub const PAGE_ERRORS: u32 = 20;

/// `text` with what it quotes replaced by `<text>` (#333): a panic's message
/// quotes the value it failed on, `` `Петренко` `` or the `Debug` of an
/// error, and a script's error the text it could not parse, and either may be
/// a name from a database. Double quotes and backticks always quote; a single
/// quote only when it opens a word, so that the apostrophe of `can't` stays.
/// A quote with no end quotes the rest of its line.
pub fn without_quotes(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let opens = match c {
            '"' | '`' => true,
            '\'' => i == 0 || matches!(chars[i - 1], ' ' | '(' | '[' | '{' | '=' | ':' | ','),
            _ => false,
        };
        if !opens {
            out.push(c);
            i += 1;
            continue;
        }
        out.push(c);
        out.push_str("<text>");
        let mut j = i + 1;
        while j < chars.len() && chars[j] != '\n' {
            if chars[j] == '\\' {
                j += 2;
                continue;
            }
            // A single quote closes before what is no letter: `'x' is`, `'x')`.
            let closes = chars[j] == c && (c != '\'' || chars.get(j + 1).is_none_or(|n| !n.is_alphanumeric()));
            if closes {
                break;
            }
            j += 1;
        }
        if j < chars.len() && chars[j] == c {
            out.push(c);
            j += 1;
        }
        i = j.min(chars.len());
    }
    out
}

/// A source file as a panic names it, short enough to name no folder of the
/// machine that built it: a dependency's from its crate's folder on, this
/// workspace's as it is (relative), any other by its last two parts.
pub fn source_file(file: &str) -> String {
    let parts: Vec<&str> = file.split(['/', '\\']).filter(|p| !p.is_empty()).collect();
    // `…/registry/src/<index>/<crate>-<version>/src/lib.rs`
    if let Some(at) = parts.windows(2).position(|w| w == ["registry", "src"])
        && parts.len() > at + 3
    {
        return parts[at + 3..].join("/");
    }
    // `…/git/checkouts/<repository>-<hash>/<revision>/…`
    if let Some(at) = parts.windows(2).position(|w| w == ["git", "checkouts"])
        && parts.len() > at + 4
    {
        return parts[at + 2..].join("/");
    }
    let absolute = file.starts_with(['/', '\\']) || file.as_bytes().get(1) == Some(&b':');
    if absolute { parts[parts.len().saturating_sub(2)..].join("/") } else { parts.join("/") }
}

/// The log line of a panic in the thread `thread` at `location` (file and
/// line), with its message.
pub fn panic_line(thread: Option<&str>, location: Option<(&str, u32)>, message: &str) -> String {
    let thread = thread.unwrap_or("unnamed");
    let at = location.map_or_else(|| "an unknown place".to_string(), |(f, l)| format!("{}:{l}", source_file(f)));
    // Paths go line by line, before the lines are joined: one runs to its line's end.
    format!("panic in the thread {thread} at {at}: {}", one_line(&without_paths(&without_quotes(message))))
}

/// The log line of an error in the script of the window `label`: its
/// message, shortened, and the script and line it names.
pub fn page_error_line(label: &str, message: &str, source: Option<&str>, line: Option<u32>) -> String {
    let message: String = one_line(&without_paths(&without_quotes(message))).chars().take(MESSAGE_CHARS).collect();
    // A script is named by its file: `http://tauri.localhost/settings.js` is `settings.js`.
    let script = source.and_then(|s| s.rsplit('/').next()).filter(|s| !s.is_empty());
    let at = match (script, line) {
        (Some(s), Some(l)) => format!(" at {}:{l}", without_paths(s)),
        (Some(s), None) => format!(" in {}", without_paths(s)),
        _ => String::new(),
    };
    format!("the {label} page: {message}{at}")
}

fn one_line(text: &str) -> String {
    text.split(['\r', '\n']).map(str::trim).filter(|l| !l.is_empty()).collect::<Vec<_>>().join(" / ")
}

/// The runtime logs native creation errors with their target and HRESULT.
struct RuntimeLogger;

impl log::Log for RuntimeLogger {
    fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
        metadata.level() == log::Level::Error
    }

    fn log(&self, record: &log::Record<'_>) {
        if self.enabled(record.metadata()) {
            bridge::log!("{}: {}", record.target(), one_line(&without_paths(&record.args().to_string())));
        }
    }

    fn flush(&self) {}
}

pub fn install_runtime_logger() {
    match log::set_logger(&RuntimeLogger) {
        Ok(()) => log::set_max_level(log::LevelFilter::Error),
        Err(e) => bridge::log!("the runtime logger could not be installed: {e}"),
    }
}

/// Whether a window's script error is logged: a page that throws in a loop
/// must not fill the log, whose size is capped.
#[derive(Debug, PartialEq, Eq)]
pub enum Admit {
    Yes,
    /// The last one logged; the log says the rest are left out.
    Last,
    No,
}

/// The script errors each window logged in this run.
#[derive(Default)]
pub struct PageErrors {
    counts: Mutex<HashMap<String, u32>>,
}

impl PageErrors {
    pub fn admit(&self, label: &str) -> Admit {
        let mut counts = lock(&self.counts);
        let count = counts.entry(label.to_string()).or_default();
        *count = count.saturating_add(1);
        match (*count).cmp(&PAGE_ERRORS) {
            std::cmp::Ordering::Less => Admit::Yes,
            std::cmp::Ordering::Equal => Admit::Last,
            std::cmp::Ordering::Greater => Admit::No,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runtime_errors_reach_the_bridge_log_with_their_target() {
        let dir = std::env::temp_dir().join(format!("bridge-runtime-log-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        bridge::log::open(&dir);
        install_runtime_logger();
        log::error!(target: "tauri_runtime_wry", r"creation failed 0x80004005 in C:\\Users\\Fixture\\profile");
        log::warn!(target: "tauri_runtime_wry", "runtime warning marker");
        let text = std::fs::read_to_string(dir.join(bridge::log::FILE_NAME)).unwrap();
        assert!(text.contains("tauri_runtime_wry: creation failed 0x80004005 in <path>"), "{text}");
        assert!(!text.contains("Fixture") && !text.contains("runtime warning marker"), "{text}");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_panic_names_no_folder_of_the_build_machine() {
        let dependency = r"C:\Users\runneradmin\.cargo\registry\src\index.crates.io-1949cf8c6b5b557f\tao-0.34.5\src\platform_impl\windows\event_loop.rs";
        assert_eq!(source_file(dependency), "tao-0.34.5/src/platform_impl/windows/event_loop.rs");
        assert_eq!(source_file(r"crates\app\src\desktop\windows.rs"), "crates/app/src/desktop/windows.rs");
        assert_eq!(source_file("/rustc/abc/library/core/src/option.rs"), "src/option.rs");
        let git = "/home/u/.cargo/git/checkouts/wry-1a2b3c/0d9e8f7/src/lib.rs";
        assert_eq!(source_file(git), "wry-1a2b3c/0d9e8f7/src/lib.rs");
    }

    #[test]
    fn what_a_message_quotes_leaves_it() {
        let cases = [
            (
                "byte index 3 is not a char boundary; it is inside 'е' (bytes 2..4) of `Петренко`",
                "byte index 3 is not a char boundary; it is inside '<text>' (bytes 2..4) of `<text>`",
            ),
            (
                r#"called `Result::unwrap()` on an `Err` value: Parse { header: "White \"Olena\"" }"#,
                r#"called `<text>` on an `<text>` value: Parse { header: "<text>" }"#,
            ),
            (
                r#"Unexpected token 'O', "Olena Petrenko" is not valid JSON"#,
                r#"Unexpected token '<text>', "<text>" is not valid JSON"#,
            ),
            ("Cannot read properties of null (reading 'append')", "Cannot read properties of null (reading '<text>')"),
            ("an open \"quote runs to the end\nnext line", "an open \"<text>\nnext line"),
        ];
        for (text, expected) in cases {
            assert_eq!(without_quotes(text), expected, "{text}");
        }
        for text in ["can't open it, it's gone", "index out of bounds: the len is 3 but the index is 7"] {
            assert_eq!(without_quotes(text), text);
        }
        assert!(!panic_line(None, None, "of `Olena Petrenko`").contains("Olena"));
        assert!(!page_error_line("settings", "\"Olena\" is not valid JSON", None, None).contains("Olena"));
    }

    #[test]
    fn the_panic_line() {
        let line = panic_line(
            Some("tokio-runtime-worker"),
            Some((r"crates\app\src\desktop\windows.rs", 71)),
            "cannot read C:\\Users\\Olena\\app.json\nsecond line",
        );
        assert_eq!(
            line,
            "panic in the thread tokio-runtime-worker at crates/app/src/desktop/windows.rs:71: cannot read <path> / second line"
        );
        assert_eq!(panic_line(None, None, "boom"), "panic in the thread unnamed at an unknown place: boom");
    }

    #[test]
    fn the_page_error_line() {
        let line =
            page_error_line("settings", "TypeError: x is null", Some("http://tauri.localhost/settings.js"), Some(48));
        assert_eq!(line, "the settings page: TypeError: x is null at settings.js:48");
        assert_eq!(
            page_error_line("flyout", "failure settings.error", None, None),
            "the flyout page: failure settings.error"
        );
        let long = "x".repeat(1000);
        assert_eq!(page_error_line("flyout", &long, None, None).len(), "the flyout page: ".len() + MESSAGE_CHARS);
    }

    #[test]
    fn a_page_logs_a_bounded_number_of_errors() {
        let errors = PageErrors::default();
        let admitted: Vec<Admit> = (0..PAGE_ERRORS + 2).map(|_| errors.admit("settings")).collect();
        assert!(admitted[..PAGE_ERRORS as usize - 1].iter().all(|a| *a == Admit::Yes));
        assert_eq!(admitted[PAGE_ERRORS as usize - 1], Admit::Last);
        assert!(admitted[PAGE_ERRORS as usize..].iter().all(|a| *a == Admit::No));
        assert_eq!(errors.admit("flyout"), Admit::Yes, "each window has its own count");
    }
}
