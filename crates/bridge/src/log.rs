//! The bridge's log (#117): a line, with the UTC time, for each start and for
//! each thing that went wrong. A line goes to standard error, and once
//! [`open`] has named the data folder, to `bridge.log` there as well: the
//! Windows app has no standard error, so the file is where its lines stay.
//!
//! A line names a database by its API id (`catalog::id_of`), never by its
//! name, title or path, and carries no game or query, as `cbtool profile`
//! does (#83), so that a user can attach the file to an issue as it is. A file
//! of the bridge's own is named by its fixed name, a database's file by its
//! extension ([`error`]), and a chess engine by its name or its program's file
//! name. Whatever a line is given, no path is written: [`write`] replaces each
//! by `<path>` ([`without_paths`], #432).

use std::fmt;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::sync::lock;

/// The log's name in the data folder.
pub const FILE_NAME: &str = "bridge.log";

/// Where [`open`] moves a log over [`CAP`], replacing the one moved before.
pub const OLD_FILE_NAME: &str = "bridge.log.1";

/// What stands in for a path in the log.
const PATH: &str = "<path>";

/// The size over which [`open`] starts a new log: 1 MiB.
pub const CAP: u64 = 1 << 20;

/// The log file, once open.
static FILE: Mutex<Option<File>> = Mutex::new(None);

/// Writes a line to the log: `log!("indexing database {id} failed: {why}")`.
#[macro_export]
macro_rules! log {
    ($($arg:tt)*) => {
        $crate::log::write(format_args!($($arg)*))
    };
}

/// Writes a line for a failure that should not happen while the bridge works
/// normally (#342), as [`log!`] does, and hands it to the sink [`on_fault`]
/// set, which the app reports: `fault!("the engine did not start: {e}")`. A
/// failure that ordinary conditions explain, such as no network or a busy
/// database, stays a [`log!`] line.
#[macro_export]
macro_rules! fault {
    ($($arg:tt)*) => {
        $crate::log::fault(file!(), line!(), format_args!($($arg)*))
    };
}

/// What [`fault!`] hands each failure to: the source file and line that raised
/// it, and its line as the log has it.
type FaultSink = Box<dyn Fn(&str, u32, &str) + Send + Sync>;

/// A failure [`fault!`] raised: its source file, line and text.
type Raised = (&'static str, u32, String);

/// The failures most kept while no sink is set; later ones are logged alone.
const EARLY_FAULTS: usize = 32;

/// Where [`fault!`] hands its failures: the sink once set, and until then the
/// failures raised before it, such as those of the bridge's start, which runs
/// before the app's reports do.
struct Faults {
    sink: OnceLock<FaultSink>,
    early: Mutex<Vec<Raised>>,
}

impl Faults {
    const fn new() -> Faults {
        Faults { sink: OnceLock::new(), early: Mutex::new(Vec::new()) }
    }

    fn raise(&self, file: &'static str, line: u32, text: String) {
        if self.sink.get().is_none() {
            // Checked again under the lock that `set` takes: a failure is
            // kept for the sink, or the sink is there to take it.
            let mut early = lock(&self.early);
            if self.sink.get().is_none() {
                if early.len() < EARLY_FAULTS {
                    early.push((file, line, text));
                }
                return;
            }
        }
        if let Some(sink) = self.sink.get() {
            sink(file, line, &text);
        }
    }

    /// Sets the sink, if none is, and hands it the failures raised before.
    fn set(&self, sink: FaultSink) {
        let waiting = {
            let mut early = lock(&self.early);
            if self.sink.set(sink).is_err() {
                return;
            }
            std::mem::take(&mut *early)
        };
        if let Some(sink) = self.sink.get() {
            for (file, line, text) in waiting {
                sink(file, line, &text);
            }
        }
    }
}

static FAULTS: Faults = Faults::new();

/// Sets what [`fault!`] hands its failures to, and hands it those raised
/// before; only the first call sets it. The sink runs on the thread that
/// raised the failure, under whatever locks that thread holds, so it only
/// queues.
pub fn on_fault(sink: impl Fn(&str, u32, &str) + Send + Sync + 'static) {
    FAULTS.set(Box::new(sink));
}

/// Writes the line of a failure raised at `file`:`line` and hands it to the
/// sink, or keeps it for the sink to come. Called by [`fault!`].
pub fn fault(file: &'static str, line: u32, message: fmt::Arguments<'_>) {
    let text = without_paths(&message.to_string());
    write(format_args!("{text}"));
    FAULTS.raise(file, line, text);
}

/// Sends the lines from now on to `bridge.log` in `dir` as well, making the
/// folder when it is missing. A log over [`CAP`] is moved aside to
/// `bridge.log.1` first, and the lines there lose the paths an older version
/// wrote ([`clean`]). When the file cannot be opened, lines go to standard
/// error alone.
pub fn open(dir: &Path) {
    let mut file = lock(&FILE);
    // The file open before, if any, is closed first, so it can be moved aside.
    *file = None;
    match open_file(dir) {
        Ok(opened) => *file = Some(opened),
        Err(e) => {
            drop(file);
            write(format_args!("{FILE_NAME} cannot be opened: {e}"));
        }
    }
}

/// `bridge.log` in `dir`, opened to append, after moving it aside when it is
/// over [`CAP`]. A log that cannot be moved is appended to all the same.
fn open_file(dir: &Path) -> std::io::Result<File> {
    std::fs::create_dir_all(dir)?;
    let path = dir.join(FILE_NAME);
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > CAP) {
        let _ = std::fs::rename(&path, dir.join(OLD_FILE_NAME));
    }
    for name in [FILE_NAME, OLD_FILE_NAME] {
        clean(&dir.join(name));
    }
    OpenOptions::new().create(true).append(true).open(path)
}

/// Takes the paths out of the log at `path`. The versions before #432 wrote
/// some, and a user attaches the log as it is. A log without any is left
/// alone, and so is one that cannot be read or replaced: the bridge starts all
/// the same.
fn clean(path: &Path) {
    let Ok(bytes) = std::fs::read(path) else { return };
    let text = String::from_utf8_lossy(&bytes);
    let cleaned = without_paths(&text);
    if cleaned != text {
        let _ = crate::files::write_atomic(path, cleaned.as_bytes());
    }
}

/// Writes `message`, without the paths in it, as a line, after the time: to the
/// log file once open, and to standard error. Called by [`log!`].
pub fn write(message: fmt::Arguments<'_>) {
    let line = format!("{} {}\n", timestamp(now()), without_paths(&message.to_string()));
    put(&FILE, &line, &mut std::io::stderr());
}

/// Appends `line` to the file `file` holds, if any, and then writes it to
/// `stderr`. Neither can fail the caller: standard error is optional, full or
/// closed at times, and a line it refuses still reaches the file. The
/// standard library's printing macros would panic there instead, and a start
/// would stop at its first line.
fn put(file: &Mutex<Option<File>>, line: &str, stderr: &mut dyn Write) {
    append(file, line);
    // `Stderr` writes the whole line under its own lock.
    let _ = stderr.write_all(line.as_bytes());
}

/// Appends `line` whole to the file `file` holds, if any: under the lock, so
/// the lines of threads at the same time never mix. A line the file refuses
/// is lost from the file alone.
fn append(file: &Mutex<Option<File>>, line: &str) {
    if let Some(file) = lock(file).as_mut() {
        let _ = file.write_all(line.as_bytes());
    }
}

/// `text` with every path in it replaced by `<path>`: from a drive (`C:\`,
/// `C:/`), a UNC, namespace or escaped start (`\\`, `\\?\`, `\??\`), or a `/`
/// that opens a word, to the first character a Windows file name cannot hold
/// (a double quote, `<`, `>`, `|`, `*`, a `?` outside a namespace prefix, a
/// colon that is no drive's) or the end of the line. A name may hold spaces,
/// brackets, apostrophes and backticks, so they do not end it: a path in
/// single quotes takes the rest of its line with it, as a message loses more
/// than it must rather than keep part of a name.
pub fn without_paths(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < chars.len() {
        if path_starts(&chars, i) {
            out.push_str(PATH);
            let start = i;
            while i < chars.len() && !path_ends(&chars, start, i) {
                i += 1;
            }
            continue;
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

fn path_starts(chars: &[char], i: usize) -> bool {
    let at = |n: usize| chars.get(i + n).copied();
    let word_start = i == 0 || !chars[i - 1].is_alphanumeric();
    let drive = chars[i].is_ascii_alphabetic() && at(1) == Some(':') && matches!(at(2), Some('\\' | '/'));
    let unc = chars[i] == '\\' && at(1) == Some('\\');
    // `\??\C:\…`, the NT form of a path.
    let nt = chars[i] == '\\' && at(1) == Some('?') && at(2) == Some('?') && at(3) == Some('\\');
    let rooted = chars[i] == '/' && at(1).is_some_and(|c| c.is_alphanumeric() || c == '.') && word_start;
    (drive && word_start) || unc || nt || rooted
}

/// Whether the character at `at` ends the path that starts at `start`.
fn path_ends(chars: &[char], start: usize, at: usize) -> bool {
    let near = |n: isize| at.checked_add_signed(n).and_then(|i| chars.get(i)).copied();
    match chars[at] {
        '"' | '<' | '>' | '|' | '*' | '\n' | '\r' => true,
        // `\\?\`, `\??\`: a namespace prefix, not the end of a name.
        '?' => !(matches!(near(-1), Some('\\' | '?')) && matches!(near(1), Some('\\' | '?'))),
        // A drive's colon: its letter opens the path or follows a separator,
        // as in `\\?\C:\`.
        ':' => {
            let letter = near(-1).is_some_and(|c| c.is_ascii_alphabetic());
            let opens = at == start + 1 || matches!(near(-2), Some('\\' | '/'));
            !(letter && opens)
        }
        _ => false,
    }
}

/// `e` as a line may carry it: an I/O error names its file by the extension
/// alone, never by its path, which holds the user's name and the database's.
pub fn error(e: &cbformat::Error) -> String {
    match e {
        cbformat::Error::Io(path, io) => match extension(path) {
            Some(ext) => format!(".{ext}: {io}"),
            None => io.to_string(),
        },
        other => other.to_string(),
    }
}

/// The extension of `path` when it looks like one of a database's files or
/// the bridge's own: a few ASCII letters and digits. Anything else could be
/// part of a folder's name.
fn extension(path: &Path) -> Option<&str> {
    let ext = path.extension()?.to_str()?;
    ((1..=8).contains(&ext.len()) && ext.bytes().all(|b| b.is_ascii_alphanumeric())).then_some(ext)
}

/// Seconds since 1970-01-01T00:00:00Z, negative for a clock set before it.
fn now() -> i64 {
    seconds(SystemTime::now())
}

/// Seconds from 1970-01-01T00:00:00Z to `time`, negative before it.
fn seconds(time: SystemTime) -> i64 {
    match time.duration_since(UNIX_EPOCH) {
        Ok(d) => i64::try_from(d.as_secs()).unwrap_or(i64::MAX),
        Err(e) => i64::try_from(e.duration().as_secs()).map_or(i64::MIN, |s| -s),
    }
}

/// `time` in RFC 3339 to the second, as the database list writes file times
/// (#298): `None` for a time outside the years 0000 to 9999, which RFC 3339's
/// four-digit year cannot hold (a Windows file time reaches the year 30827).
pub fn rfc3339(time: SystemTime) -> Option<String> {
    rfc3339_of(seconds(time))
}

/// [`rfc3339`] of the time `secs` seconds after 1970-01-01T00:00:00Z.
fn rfc3339_of(secs: i64) -> Option<String> {
    let (year, _, _) = civil_from_days(secs.div_euclid(86_400));
    (0..=9999).contains(&year).then(|| timestamp(secs))
}

/// `secs` seconds after 1970-01-01T00:00:00Z, in ISO 8601 to the second:
/// `2026-09-27T15:04:05Z`.
fn timestamp(secs: i64) -> String {
    let (days, time) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    let (year, month, day) = civil_from_days(days);
    format!("{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z", time / 3600, time / 60 % 60, time % 60)
}

/// The date `days` days after 1970-01-01 in the proleptic Gregorian calendar,
/// by Howard Hinnant's `civil_from_days`: a year counted from March, so that
/// the leap day ends it, in eras of 400 years.
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let day_of_era = z.rem_euclid(146_097);
    let year_of_era = (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_from_march = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_from_march + 2) / 5 + 1;
    let month = if month_from_march < 10 { month_from_march + 3 } else { month_from_march - 9 };
    (year_of_era + era * 400 + i64::from(month <= 2), month, day)
}

/// For the tests that open the log: the log is one per process, and the
/// tests of a binary run beside each other.
#[cfg(test)]
pub(crate) mod testing {
    use std::sync::{Mutex, MutexGuard};

    use crate::sync::lock;

    /// The log held by one test, which closes it when dropped.
    pub(crate) struct Held(#[allow(dead_code)] MutexGuard<'static, ()>);

    /// Waits until no other test holds the log, then holds it. Every test that
    /// opens the log, itself or through `start::prepare`, holds it first.
    pub(crate) fn hold() -> Held {
        static ONE: Mutex<()> = Mutex::new(());
        Held(lock(&ONE))
    }

    impl Drop for Held {
        fn drop(&mut self) {
            *lock(&super::FILE) = None;
        }
    }

    /// A failure `fault!` raised: its source file, line and text.
    pub(crate) type Raised = (String, u32, String);

    static RAISED: Mutex<Vec<Raised>> = Mutex::new(Vec::new());

    /// The failures `fault!` raised in this test binary since its first call,
    /// which sets the sink: a test calls it before it acts, and again after,
    /// and tells its own failures by what their text names.
    pub(crate) fn faults() -> Vec<Raised> {
        super::on_fault(|file, line, text| lock(&RAISED).push((file.into(), line, text.into())));
        lock(&RAISED).clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("bridge-log-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn times_are_utc_in_iso_8601_to_the_second() {
        for (secs, text) in [
            (0, "1970-01-01T00:00:00Z"),
            (-1, "1969-12-31T23:59:59Z"),
            (951_868_799, "2000-02-29T23:59:59Z"),
            (1_790_521_445, "2026-09-27T15:04:05Z"),
            (4_107_542_400, "2100-03-01T00:00:00Z"),
        ] {
            assert_eq!(timestamp(secs), text, "{secs}");
        }
        let now = timestamp(now());
        assert_eq!((now.len(), &now[4..5], &now[10..11], &now[19..]), (20, "-", "T", "Z"), "{now}");
        let at = |secs: i64| match u64::try_from(secs) {
            Ok(s) => UNIX_EPOCH + std::time::Duration::from_secs(s),
            Err(_) => UNIX_EPOCH - std::time::Duration::from_secs(secs.unsigned_abs()),
        };
        for secs in [0, -1, -86_401, 1_790_521_445] {
            assert_eq!(seconds(at(secs)), secs);
        }
        assert_eq!(rfc3339(at(1_790_521_445)).as_deref(), Some("2026-09-27T15:04:05Z"));
        // RFC 3339 holds the years 0000 to 9999 only. Their bounds are checked
        // in seconds: a Windows `SystemTime` cannot hold a time before 1601
        // (#302).
        for (secs, text) in [
            (253_402_300_799, Some("9999-12-31T23:59:59Z")),
            (253_402_300_800, None),
            (-62_167_219_200, Some("0000-01-01T00:00:00Z")),
            (-62_167_219_201, None),
        ] {
            assert_eq!(rfc3339_of(secs).as_deref(), text, "{secs}");
        }
    }

    #[test]
    fn a_log_over_the_cap_is_moved_aside_at_the_start() {
        let dir = folder("cap");
        std::fs::create_dir_all(&dir).unwrap();
        let old = vec![b'x'; CAP as usize + 1];
        std::fs::write(dir.join(FILE_NAME), &old).unwrap();
        std::fs::write(dir.join(OLD_FILE_NAME), "the log moved aside before\n").unwrap();
        let file = Mutex::new(Some(open_file(&dir).unwrap()));
        append(&file, "a line\n");
        drop(file);
        assert_eq!(std::fs::read(dir.join(OLD_FILE_NAME)).unwrap(), old, "the one before is replaced");
        assert_eq!(std::fs::read_to_string(dir.join(FILE_NAME)).unwrap(), "a line\n");

        // A log at the cap or under it is appended to.
        let file = Mutex::new(Some(open_file(&dir).unwrap()));
        append(&file, "another\n");
        drop(file);
        assert_eq!(std::fs::read_to_string(dir.join(FILE_NAME)).unwrap(), "a line\nanother\n");
        assert_eq!(std::fs::read(dir.join(OLD_FILE_NAME)).unwrap().len(), old.len());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn lines_of_threads_at_the_same_time_stay_whole() {
        let dir = folder("whole");
        let file = Mutex::new(Some(open_file(&dir).unwrap()));
        let lines: Vec<String> =
            (0..8).map(|t| format!("{}\n", char::from(b'a' + t).to_string().repeat(9000))).collect();
        std::thread::scope(|s| {
            for line in &lines {
                let file = &file;
                s.spawn(move || (0..50).for_each(|_| append(file, line)));
            }
        });
        drop(file);
        let text = std::fs::read_to_string(dir.join(FILE_NAME)).unwrap();
        assert_eq!(text.lines().count(), 8 * 50);
        assert!(text.split_inclusive('\n').all(|l| lines.iter().any(|w| w == l)), "a line was cut");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_line_reaches_the_file_when_standard_error_fails() {
        /// Standard error on a full disk or a closed pipe.
        struct Refusing(usize);
        impl Write for Refusing {
            fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
                self.0 += 1;
                Err(std::io::Error::from(std::io::ErrorKind::BrokenPipe))
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Err(std::io::Error::from(std::io::ErrorKind::BrokenPipe))
            }
        }
        let dir = folder("stderr");
        let file = Mutex::new(Some(open_file(&dir).unwrap()));
        let mut stderr = Refusing(0);
        put(&file, "a line\n", &mut stderr);
        put(&file, "another\n", &mut stderr);
        drop(file);
        assert_eq!(stderr.0, 2, "each line was offered to standard error");
        assert_eq!(std::fs::read_to_string(dir.join(FILE_NAME)).unwrap(), "a line\nanother\n");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_line_has_the_time_and_goes_to_the_open_log() {
        let held = testing::hold();
        let dir = folder("open");
        open(&dir);
        crate::log!("database {} failed: {}", "0123456789abcdef", 7);
        // Other tests may log beside this one.
        let text = std::fs::read_to_string(dir.join(FILE_NAME)).unwrap();
        let line = text.lines().find(|l| l.contains("0123456789abcdef")).unwrap();
        let (time, message) = line.split_once(' ').unwrap();
        assert_eq!(message, "database 0123456789abcdef failed: 7");
        assert!(time.len() == 20 && time.ends_with('Z'), "{time}");
        drop(held);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A failure raised before the sink is set reaches it once it is: the
    /// bridge's start runs before the app's reports (#342). Past the bound,
    /// the earliest are kept.
    #[test]
    fn a_fault_raised_before_the_sink_reaches_it_when_it_is_set() {
        let faults = Faults::new();
        for n in 0..EARLY_FAULTS + 3 {
            faults.raise("src/start.rs", 7, format!("early {n}"));
        }
        let got = std::sync::Arc::new(Mutex::new(Vec::new()));
        let into = std::sync::Arc::clone(&got);
        faults.set(Box::new(move |file, line, text| lock(&into).push(format!("{file}:{line} {text}"))));
        faults.raise("src/engine.rs", 9, "later".into());
        let got = lock(&got).clone();
        assert_eq!(got.len(), EARLY_FAULTS + 1);
        assert_eq!(got[0], "src/start.rs:7 early 0");
        assert_eq!(got[EARLY_FAULTS - 1], format!("src/start.rs:7 early {}", EARLY_FAULTS - 1));
        assert_eq!(got[EARLY_FAULTS], "src/engine.rs:9 later");
        assert!(lock(&faults.early).is_empty());
    }

    /// A failure goes to the sink with where it was raised (#342); a plain
    /// line does not.
    #[test]
    fn a_fault_reaches_the_sink_with_its_place_and_a_log_line_does_not() {
        let before = testing::faults().len();
        let token = format!("fault-{}", std::process::id());
        crate::log!("{token}: a plain line");
        let line = line!() + 1;
        crate::fault!("{token}: a failure {}", 7);
        let raised: Vec<_> = testing::faults().into_iter().skip(before).filter(|f| f.2.starts_with(&token)).collect();
        assert_eq!(raised.len(), 1, "{raised:?}");
        let (file, at, text) = &raised[0];
        assert!(file.replace('\\', "/").ends_with("src/log.rs"), "{file}");
        assert_eq!((*at, text.as_str()), (line, format!("{token}: a failure 7").as_str()));
    }

    /// A line given a path is written without it (#432), and so is a failure,
    /// in the log and for the sink.
    #[test]
    fn no_line_holds_a_path() {
        let held = testing::hold();
        let dir = folder("paths");
        open(&dir);
        let (before, token) = (testing::faults().len(), format!("paths-{}", std::process::id()));
        crate::log!("{token} plain {}: denied", r"C:\Users\Jane Doe\Private Games.pgn");
        crate::fault!("{token} fault {}: denied", "/home/jane/Private Games.pgn");
        let text = std::fs::read_to_string(dir.join(FILE_NAME)).unwrap();
        let lines: Vec<&str> = text.lines().filter_map(|l| Some(l.split_once(&token)?.1)).collect();
        assert_eq!(lines, [" plain <path>: denied", " fault <path>: denied"]);
        let raised: Vec<_> = testing::faults().into_iter().skip(before).filter(|f| f.2.starts_with(&token)).collect();
        assert_eq!(raised.len(), 1, "{raised:?}");
        assert_eq!(raised[0].2, format!("{token} fault <path>: denied"));
        drop(held);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The log an older version left loses its paths when it is opened, the one
    /// moved aside as well, and keeps its other lines (#432).
    #[test]
    fn an_older_log_loses_its_paths() {
        let dir = folder("older");
        std::fs::create_dir_all(&dir).unwrap();
        let old = "T1 the bridge starts\nT2 removed C:\\Users\\Jane\\Private.pgn.oschess-tmp\nT3 ready: 3/4\n";
        let cleaned = "T1 the bridge starts\nT2 removed <path>\nT3 ready: 3/4\n";
        for name in [FILE_NAME, OLD_FILE_NAME] {
            std::fs::write(dir.join(name), old).unwrap();
        }
        let file = Mutex::new(Some(open_file(&dir).unwrap()));
        append(&file, "T4 a new line\n");
        assert_eq!(std::fs::read_to_string(dir.join(FILE_NAME)).unwrap(), format!("{cleaned}T4 a new line\n"));
        assert_eq!(std::fs::read_to_string(dir.join(OLD_FILE_NAME)).unwrap(), cleaned);
        drop(file);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn paths_leave_the_text() {
        let cases = [
            (r"cannot open C:\Users\Олена Петренко\Documents\ChessBase\Mega 2024.cbh", "cannot open <path>"),
            (r#"Os { message: "C:\\Users\\Olena\\bridge.toml" } at once"#, r#"Os { message: "<path>" } at once"#),
            (r"read \\server\share\db.pgn: denied", "read <path>: denied"),
            (
                r"cannot open C:\x\Mega 2024.cbh: Access is denied. (os error 5)",
                "cannot open <path>: Access is denied. (os error 5)",
            ),
            // A name may hold an apostrophe or a backtick (#334).
            (r"cannot open C:\Users\O'Neil\Documents\ChessBase\Private.cbh: denied", "cannot open <path>: denied"),
            (r#"Os { path: "C:\\Users\\O'Neil\\db`s.cbh" }"#, r#"Os { path: "<path>" }"#),
            (r"read C:\x\it`s.pgn", "read <path>"),
            ("in '/home/o'neil/x.toml' now", "in '<path>"),
            // Namespace prefixes hold a `?` and a drive after them (#334).
            (r"cannot open \\?\UNC\SyntheticServer\PrivateShare\Private.cbh: denied", "cannot open <path>: denied"),
            (r"cannot open \\?\C:\Users\Olena\Private.cbh: denied", "cannot open <path>: denied"),
            (r"cannot open \\.\C:\Users\Olena\Private.cbh", "cannot open <path>"),
            (r"cannot open \??\C:\Users\Olena\Private.cbh: denied", "cannot open <path>: denied"),
            (r#"Os { path: "\\\\?\\UNC\\Server\\Share\\x.cbh" }"#, r#"Os { path: "<path>" }"#),
            ("is it C:\\x? no", "is it <path>? no"),
            ("no file /home/olena/.config/oschess-bridge/bridge.toml", "no file <path>"),
            (r"c:/Program Files (x86)/ChessBase/Mega.cbh", "<path>"),
            ("line one C:\\a\nline two", "line one <path>\nline two"),
        ];
        for (text, expected) in cases {
            assert_eq!(without_paths(text), expected, "{text}");
        }
    }

    #[test]
    fn text_without_paths_stays() {
        for text in [
            "index out of bounds: the len is 3 but the index is 7",
            "called `Result::unwrap()` on an `Err` value: 3/4 done, ratio 1:2",
            "TypeError: Cannot read properties of null (reading 'append')",
        ] {
            assert_eq!(without_paths(text), text);
        }
    }

    #[test]
    fn an_io_error_names_its_file_by_the_extension_alone() {
        let io =
            |path: &str| cbformat::Error::Io(std::path::PathBuf::from(path), std::io::Error::other("the disk is gone"));
        let home = std::env::temp_dir().join("Jane Doe");
        let db = home.join("My Games.2cbg");
        assert_eq!(error(&io(db.to_str().unwrap())), ".2cbg: the disk is gone");
        assert_eq!(error(&io("C:\\Users\\J. R. Smith")), "the disk is gone");
        assert_eq!(error(&io("C:\\Users\\Jane\\Documents\\ChessBase")), "the disk is gone");
        assert_eq!(error(&cbformat::Error::Format("record at 0x10: bad".into())), "format error: record at 0x10: bad");
    }
}
