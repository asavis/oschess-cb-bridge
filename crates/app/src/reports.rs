//! Failure reports (#333): the failures #332 records, sent to oschess's
//! GlitchTip in the envelope format of Sentry, which GlitchTip speaks. They
//! are sent by default, until the user turns them off in the settings; a
//! report the user sends from the tray menu goes even then.
//!
//! What a report holds is a fixed list ([`event`]): the kind of failure and
//! where it happened, the bridge's version and channel, the versions of
//! Windows and WebView2, the app's language, how long it had run, and the end
//! of `bridge.log`, which names no path, database, game or query of the
//! user's (#117), and of the user's files the program of the chess engine
//! alone, without its folder. Every text passes through [`clean`] before it
//! leaves: paths become `<path>`, and the words of [`Context::private`], such
//! as the pairing code and the databases' names, `<private>`. A report has no
//! user, no machine name and no address.
//!
//! A report waits in the [`Outbox`], a folder in the data folder, until
//! [`deliver`] has it answered: on `2xx` it is deleted, on `429`, `5xx` or no
//! answer it waits for a later try, and on any other answer it is dropped.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

/// Where reports go: the `bridge` project of oschess's GlitchTip
/// (asavis/oschess#16588). Its key only lets a client submit events, as the
/// updater's public key only checks them. Empty, nothing is sent.
pub const DSN: &str = "https://038868ecb06a4659b6beba386440d9e5@glitchtip.oschess.org/4";

/// The `environment` of a debug build's reports, apart from the users'.
pub const DEVELOPMENT: &str = "development";

/// How many of the log's last lines a report carries.
pub const LOG_LINES: usize = 100;

/// The most reports the outbox keeps, and the most bytes; the oldest go first.
pub const MAX_FILES: usize = 20;
pub const MAX_BYTES: u64 = 512 << 10;

/// A report's text is cut to this many characters.
const TEXT_CHARS: usize = 500;

/// A Sentry DSN: `https://<key>@<host>/<project>`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Dsn {
    key: String,
    host: String,
    project: String,
}

impl Dsn {
    /// The DSN `dsn`; `None` for anything but an HTTPS DSN with a hex key and
    /// a numbered project, the empty one of a build without one included.
    pub fn parse(dsn: &str) -> Option<Dsn> {
        let (key, rest) = dsn.strip_prefix("https://")?.split_once('@')?;
        let (host, project) = rest.trim_end_matches('/').split_once('/')?;
        let key_ok = !key.is_empty() && key.chars().all(|c| c.is_ascii_hexdigit());
        let host_ok = !host.is_empty() && host.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-');
        let project_ok = !project.is_empty() && project.chars().all(|c| c.is_ascii_digit());
        (key_ok && host_ok && project_ok).then(|| Dsn { key: key.into(), host: host.into(), project: project.into() })
    }

    /// The project's envelope endpoint.
    pub fn url(&self) -> String {
        format!("https://{}/api/{}/envelope/", self.host, self.project)
    }

    /// The headers of a post from the bridge of `version`.
    pub fn headers(&self, version: &str) -> Vec<String> {
        vec![
            "Content-Type: application/x-sentry-envelope".to_string(),
            format!(
                "X-Sentry-Auth: Sentry sentry_version=7, sentry_key={}, sentry_client=oschess-bridge/{version}",
                self.key
            ),
            format!("User-Agent: oschess-bridge/{version}"),
        ]
    }
}

/// The kind of a failure, as the tag `kind` names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A window of the bridge's own did not open (#332).
    Window,
    Panic,
    /// The event loop stopped answering (#332).
    Stall,
    /// An error in a window's script (#332).
    Script,
    /// A report the user sent from the tray menu.
    Manual,
    /// A failure `bridge::fault!` raised (#342).
    Error,
    /// No WebView2 Runtime was found where a window was to be built (#389).
    WebView2,
}

impl Kind {
    pub fn tag(self) -> &'static str {
        match self {
            Kind::Window => "window",
            Kind::Panic => "panic",
            Kind::Stall => "stall",
            Kind::Script => "script",
            Kind::Manual => "manual",
            Kind::Error => "error",
            Kind::WebView2 => "webview2",
        }
    }

    fn level(self) -> &'static str {
        if self == Kind::Manual { "info" } else { "error" }
    }
}

/// A failure to report.
#[derive(Clone, Debug)]
pub struct Report {
    pub kind: Kind,
    /// The failure's line, as the log has it.
    pub message: String,
    /// Where it happened, beside the context's tags: `window`, `stage` and
    /// `busy`.
    pub tags: Vec<(&'static str, String)>,
    /// What makes two reports one failure: sent once a day per version.
    pub fingerprint: String,
    pub opening: Option<crate::opening::OpeningTiming>,
}

impl Report {
    /// The report of a page script's error, from its log line `logged`
    /// (`diagnostics::page_error_line`), which holds nothing the script's
    /// message quoted. The fingerprint is built from that line too, never from
    /// the raw message: it leaves with the report (#335).
    pub fn script(label: &str, logged: &str) -> Report {
        let first: String = logged.chars().take(160).collect();
        Report {
            opening: None,
            kind: Kind::Script,
            message: logged.to_string(),
            tags: vec![("window", label.to_string())],
            fingerprint: first,
        }
    }
}

/// What every report says about the bridge and the computer.
#[derive(Clone, Debug, Default)]
pub struct Context {
    pub version: String,
    /// `store` or `direct`.
    pub channel: &'static str,
    /// [`DEVELOPMENT`] in a debug build, else the channel.
    pub environment: &'static str,
    /// Windows' version and build, such as `10.0.26100.4652 24H2`.
    pub windows: String,
    pub webview2: String,
    /// The app's language, `uk` or `en`.
    pub language: &'static str,
    pub uptime: Duration,
    /// The end of `bridge.log`, oldest line first.
    pub log: Vec<String>,
    /// Words no report may carry: the pairing code, the databases' names, the
    /// user's and the computer's names.
    pub private: Vec<String>,
}

/// A report ready to go.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Event {
    pub kind: Kind,
    /// The event's id, 32 hex digits.
    pub id: String,
    /// The report code a user quotes: the id's first 8 digits, also the tag
    /// `report`.
    pub code: String,
    /// The envelope to post.
    pub envelope: String,
}

/// `text` without paths and without the words of `private`, shortened.
pub fn clean(text: &str, private: &[String]) -> String {
    let mut text = bridge::log::without_paths(text);
    // The longest first: a name that holds another goes whole.
    let mut words: Vec<&String> = private.iter().filter(|w| w.chars().count() >= 3).collect();
    words.sort_by_key(|w| std::cmp::Reverse(w.len()));
    for word in words {
        text = text.replace(word.as_str(), "<private>");
    }
    text.chars().take(TEXT_CHARS).collect()
}

/// The report `report` in `context`, as the event `id` at `now`.
pub fn event(report: &Report, context: &Context, id: [u8; 16], now: SystemTime) -> Event {
    let id: String = id.iter().map(|b| format!("{b:02x}")).collect();
    let code = id[..8].to_string();
    let clean = |text: &str| clean(text, &context.private);
    let mut tags = BTreeMap::new();
    tags.insert("kind", report.kind.tag().to_string());
    tags.insert("report", code.clone());
    tags.insert("channel", context.channel.to_string());
    tags.insert("windows", clean(&context.windows));
    tags.insert("webview2", clean(&context.webview2));
    tags.insert("language", context.language.to_string());
    for (name, value) in &report.tags {
        tags.insert(name, clean(value));
    }
    let from = context.log.len().saturating_sub(LOG_LINES);
    let log: Vec<String> = context.log[from..].iter().map(|l| clean(l)).collect();
    let mut extra = json!({ "log": log, "uptimeSeconds": context.uptime.as_secs() });
    if let Some(timing) = &report.opening {
        extra["opening"] = json!(timing);
    }
    let payload = json!({
        "event_id": id,
        "timestamp": now.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs(),
        "platform": "native",
        "level": report.kind.level(),
        "logger": "oschess-bridge",
        // The version alone: oschess's issue reader keeps a release's first
        // 12 characters, a web build's short SHA (asavis/oschess#16588).
        "release": context.version,
        "environment": context.environment,
        "message": { "formatted": clean(&report.message) },
        "tags": tags,
        "contexts": {
            "os": { "name": "Windows", "version": clean(&context.windows) },
            "app": { "app_version": context.version },
        },
        "extra": extra,
        "fingerprint": [report.kind.tag(), clean(&report.fingerprint)],
    })
    .to_string();
    let header = json!({ "event_id": id });
    let item = json!({ "type": "event", "length": payload.len() });
    Event { kind: report.kind, id, code, envelope: format!("{header}\n{item}\n{payload}\n") }
}

/// The reports waiting to go: `reports` in the data folder, one file each,
/// named by the time they were filed, so that the oldest sorts first, and by
/// their kind.
pub struct Outbox {
    dir: PathBuf,
}

/// The extension of a waiting report, and of one being written.
const ENVELOPE: &str = "envelope";
/// What an older version, and `bridge::files::write_atomic`, leave half
/// written when the bridge stops in the middle of a write.
const PART: &str = "part";
const TEMPORARY: &str = "tmp";

impl Outbox {
    pub fn in_data(data: &Path) -> Outbox {
        Outbox { dir: data.join("reports") }
    }

    /// Files `event` at `now`; the outbox then drops its oldest reports
    /// beyond [`MAX_FILES`] and [`MAX_BYTES`].
    pub fn put(&self, event: &Event, now: SystemTime) -> io::Result<PathBuf> {
        std::fs::create_dir_all(&self.dir)?;
        let millis = now.duration_since(UNIX_EPOCH).unwrap_or_default().as_millis();
        let path = self.dir.join(format!("{millis:015}-{}-{}.{ENVELOPE}", event.id, event.kind.tag()));
        bridge::files::write_atomic(&path, event.envelope.as_bytes())?;
        self.trim();
        Ok(path)
    }

    /// The waiting reports, oldest first.
    pub fn waiting(&self) -> Vec<PathBuf> {
        self.files(ENVELOPE)
    }

    fn files(&self, extension: &str) -> Vec<PathBuf> {
        let Ok(entries) = std::fs::read_dir(&self.dir) else { return Vec::new() };
        let mut files: Vec<PathBuf> =
            entries.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == extension)).collect();
        files.sort();
        files
    }

    /// Drops the reports beyond the caps, oldest first, and what a crash left
    /// half written. Called by the one filing, so nothing else is written.
    fn trim(&self) {
        for part in [PART, TEMPORARY].into_iter().flat_map(|left| self.files(left)) {
            let _gone = std::fs::remove_file(part);
        }
        let mut files: Vec<(PathBuf, u64)> = self
            .waiting()
            .into_iter()
            .map(|p| {
                let size = std::fs::metadata(&p).map_or(0, |m| m.len());
                (p, size)
            })
            .collect();
        let mut total: u64 = files.iter().map(|(_, size)| size).sum();
        while files.len() > MAX_FILES || (total > MAX_BYTES && files.len() > 1) {
            let (oldest, size) = files.remove(0);
            if std::fs::remove_file(&oldest).is_ok() {
                bridge::log!("report: the outbox is full, so its oldest report is dropped");
            }
            total = total.saturating_sub(size);
        }
    }

    /// Drops every waiting report but those sent by hand: the user turned the
    /// reports off. Answers how many went.
    pub fn drop_automatic(&self) -> usize {
        let automatic = self.waiting().into_iter().filter(|f| !by_hand(f));
        automatic.filter(|f| std::fs::remove_file(f).is_ok()).count()
    }

    /// The file that records which failures went today.
    fn seen(&self) -> PathBuf {
        self.dir.join("seen.json")
    }

    /// The code of the report the failure `fingerprint` of `kind` in
    /// `version` went as on `day` (days since 1970), if it went already: one
    /// failure goes at most once a day per version, so that one that repeats
    /// does not flood the project, and the user still has a code to quote.
    pub fn sent_today(&self, version: &str, kind: Kind, fingerprint: &str, day: u64) -> Option<String> {
        let key = seen_key(version, kind, fingerprint);
        self.read_seen().remove(&key).filter(|(d, _)| *d == day).map(|(_, code)| code)
    }

    /// Records that the failure went on `day` as the report `code`. Records
    /// older than yesterday are forgotten.
    pub fn remember(&self, version: &str, kind: Kind, fingerprint: &str, day: u64, code: &str) {
        let mut seen = self.read_seen();
        seen.retain(|_, (d, _)| *d + 1 >= day);
        seen.insert(seen_key(version, kind, fingerprint), (day, code.to_string()));
        let bytes = serde_json::to_vec(&seen).unwrap_or_default();
        let written =
            std::fs::create_dir_all(&self.dir).and_then(|()| bridge::files::write_atomic(&self.seen(), &bytes));
        if let Err(e) = written {
            bridge::log!("report: seen.json cannot be written: {e}");
        }
    }

    fn read_seen(&self) -> BTreeMap<String, (u64, String)> {
        std::fs::read(self.seen()).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default()
    }
}

/// What names a failure in `seen.json`: no message, only a digest.
fn seen_key(version: &str, kind: Kind, fingerprint: &str) -> String {
    let mut digest = bridge::sha256::Sha256::new();
    digest.update(format!("{version}\n{}\n{fingerprint}", kind.tag()).as_bytes());
    bridge::sha256::hex(&digest.finish())[..16].to_string()
}

/// Whether the waiting report `file` was sent by hand, by its name.
fn by_hand(file: &Path) -> bool {
    file.file_stem().and_then(|s| s.to_str()).is_some_and(|s| s.ends_with(&format!("-{}", Kind::Manual.tag())))
}

/// How a post is made: the system's `curl.exe` on Windows, a stand-in in
/// tests.
pub trait Transport {
    /// Posts `body` to `url` and answers the HTTP status; `Err` when no
    /// answer came.
    fn post(&self, url: &str, headers: &[String], body: &Path) -> Result<u16, String>;
}

/// What becomes of a report after a post.
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Sent,
    /// No answer, `429` or `5xx`: it waits for a later try.
    Again,
    /// Any other answer: sending it again would get the same.
    Dropped,
}

pub fn outcome(answer: &Result<u16, String>) -> Outcome {
    match answer {
        Ok(200..=299) => Outcome::Sent,
        Ok(429 | 500..) | Err(_) => Outcome::Again,
        Ok(_) => Outcome::Dropped,
    }
}

/// How long the sender waits after `failures` tries in a row got no
/// delivery: a minute, doubled each time, at most an hour.
pub fn retry_after(failures: u32) -> Duration {
    let minutes = 1u64 << failures.saturating_sub(1).min(6);
    Duration::from_secs(minutes * 60).min(Duration::from_secs(3600))
}

/// Posts every waiting report, oldest first, until one must wait. Answers
/// whether one still waits. `automatic` is asked right before each report
/// goes: once the user turned the reports off, only reports sent by hand go
/// and the rest are dropped, even within a pass that began before (#335).
pub fn deliver(
    outbox: &Outbox,
    dsn: &Dsn,
    version: &str,
    transport: &dyn Transport,
    automatic: &dyn Fn() -> bool,
) -> bool {
    let (url, headers) = (dsn.url(), dsn.headers(version));
    for file in outbox.waiting() {
        if !by_hand(&file) && !automatic() {
            forget(&file);
            continue;
        }
        let answer = transport.post(&url, &headers, &file);
        match outcome(&answer) {
            Outcome::Sent => forget(&file),
            Outcome::Dropped => {
                bridge::log!("report: refused with {}, so it is dropped", answer.unwrap_or(0));
                forget(&file);
            }
            Outcome::Again => {
                if let Err(e) = answer {
                    bridge::log!("report: {e}; it waits for a later try");
                }
                return true;
            }
        }
    }
    false
}

/// The most of the log's end [`log_tail`] reads.
const LOG_TAIL_BYTES: u64 = 64 << 10;

/// How the versions up to 1.2612.3001 worded the lines that could hold a path,
/// a value of the settings or an engine's name from a file (#432). [`clean`] knows a path by its start,
/// which a relative one lacks, so no such line goes with a report. A line of
/// today says none of these words.
const OLDER_WITH_PATHS: [&str; 5] = [
    " left by a write that did not end",
    " was downloaded and not installed: ",
    " the Stockfish download was refused: ",
    " Stockfish update: ",
    " Stockfish offer: ",
];

/// The last lines of the log at `path`, oldest first: from at most its last
/// 64 KiB, without the line that cut runs through and those worded as in
/// [`OLDER_WITH_PATHS`]. None when it cannot be read.
pub fn log_tail(path: &Path) -> Vec<String> {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut file) = std::fs::File::open(path) else { return Vec::new() };
    let from = file.metadata().map_or(0, |m| m.len()).saturating_sub(LOG_TAIL_BYTES);
    let mut bytes = Vec::new();
    if file.seek(SeekFrom::Start(from)).and_then(|_| file.take(LOG_TAIL_BYTES).read_to_end(&mut bytes)).is_err() {
        return Vec::new();
    }
    let mut lines: Vec<String> = String::from_utf8_lossy(&bytes).lines().map(String::from).collect();
    if from > 0 && !lines.is_empty() {
        lines.remove(0);
    }
    lines.retain(|line| !OLDER_WITH_PATHS.iter().any(|words| line.contains(words)));
    lines
}

/// Removes a report that went or was dropped; one that stays would go again.
fn forget(file: &Path) {
    if let Err(e) = std::fs::remove_file(file) {
        bridge::log!("report: a report that went cannot be removed: {e}");
    }
}

/// The event's JSON in `envelope`, the third of its lines.
pub fn payload(envelope: &str) -> Option<Value> {
    serde_json::from_str(envelope.lines().nth(2)?).ok()
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;

    const KEY: &str = "0123456789abcdef0123456789abcdef";

    fn dsn() -> Dsn {
        Dsn::parse(&format!("https://{KEY}@glitchtip.example.org/4")).unwrap()
    }

    fn context() -> Context {
        Context {
            version: "1.2610.1601".into(),
            channel: "store",
            environment: "store",
            windows: "10.0.26100.4652 24H2".into(),
            webview2: "131.0.2903.70".into(),
            language: "uk",
            uptime: Duration::from_secs(3600),
            log: (0..150).map(|n| format!("2026-10-16T10:00:00Z line {n}")).collect(),
            private: vec!["Mega Database 2024".into(), "Olena".into(), "tokentokentokentoken".into()],
        }
    }

    fn window_report() -> Report {
        Report {
            opening: None,
            kind: Kind::Window,
            message: "the settings window stopped at \"built\" after 10 s".into(),
            tags: vec![("window", "settings".into()), ("stage", "built".into())],
            fingerprint: "settings built".into(),
        }
    }

    #[test]
    fn flyout_timeout_carries_only_observed_steps_for_its_attempt() {
        use crate::opening::{CREATION_LIMIT, Check, FlyoutStep, LIMIT, Openings, PageStep};
        use std::time::Instant;

        let openings = Openings::default();
        let start = Instant::now();
        let label = "flyout-1";
        let a = openings.request(label, start).unwrap();
        // Another opening of the same label replaced the first.
        let start = start + CREATION_LIMIT;
        let b = openings.request(label, start).unwrap();
        openings.observe(label, Some(a), FlyoutStep::Document(404), start);
        assert!(matches!(openings.check(label, a, start), Check::Done));
        let at = |ms| start + Duration::from_millis(ms);
        openings.observe(label, Some(b), FlyoutStep::Navigation, at(21));
        // The native build result and page callbacks can arrive out of order.
        openings.observe(label, None, FlyoutStep::Page(PageStep::Script), at(50));
        openings.built(label, b, at(52));
        openings.observe(label, Some(b), FlyoutStep::Document(200), at(55));
        openings.observe(label, Some(b), FlyoutStep::Document(304), at(62));

        let mut report = window_report();
        report.fingerprint = "flyout built".into();
        report.tags[0].1 = "flyout".into();
        openings.created(label, b, at(64));
        let end = at(64) + LIMIT;
        let Check::Overdue(overdue) = openings.check(label, b, end) else { panic!("overdue flyout") };
        report.opening = Some(overdue.timing(end, Some(Duration::from_millis(313))));
        let p = payload(&event(&report, &context(), [1; 16], UNIX_EPOCH).envelope).unwrap();
        let timing = &p["extra"]["opening"];
        assert_eq!(
            timing,
            &json!({
                "checkpointsMs": {"handle": 52, "created": 64, "navigation": 21, "document": 55, "script": 50},
                "documentStatus": 200, "elapsedMs": 10064, "heartbeatAgeMs": 313
            })
        );
        assert_eq!(p["fingerprint"], json!(["window", "flyout built"]));

        openings.ready(label);
        assert!(matches!(openings.check(label, b, end), Check::Done));
        let empty = openings.request("flyout-2", start).unwrap();
        let end = start + CREATION_LIMIT;
        let Check::Overdue(overdue) = openings.check("flyout-2", empty, end) else { panic!("overdue creation") };
        let timing = overdue.timing(end, None);
        assert_eq!(
            json!(timing),
            json!({
                "checkpointsMs": {}, "documentStatus": null, "elapsedMs": 60000, "heartbeatAgeMs": null
            })
        );
        assert!(serde_json::from_str::<PageStep>(r#""a private path""#).is_err());
    }

    #[test]
    fn a_settings_failure_keeps_its_group_and_carries_only_native_checkpoints() {
        use crate::opening::{Check, LIMIT, Openings};
        use std::time::Instant;

        let start = Instant::now();
        let openings = Openings::default();
        let attempt = openings.request("settings", start).unwrap();
        openings.built("settings", attempt, start + Duration::from_millis(30));
        let created = start + Duration::from_secs(45);
        openings.created("settings", attempt, created);
        let end = created + LIMIT;
        let Check::Overdue(opening) = openings.check("settings", attempt, end) else { panic!("overdue page") };
        let mut report = window_report();
        report.opening = Some(opening.timing(end, None));
        let p = payload(&event(&report, &context(), [1; 16], UNIX_EPOCH).envelope).unwrap();
        assert_eq!(p["fingerprint"], json!(["window", "settings built"]));
        assert_eq!(
            p["extra"]["opening"],
            json!({
                "checkpointsMs": {"handle": 30, "created": 45000},
                "documentStatus": null, "elapsedMs": 55000, "heartbeatAgeMs": null
            })
        );
    }

    #[test]
    fn a_dsn_is_read_strictly() {
        let dsn = dsn();
        assert_eq!(dsn.url(), "https://glitchtip.example.org/api/4/envelope/");
        let auth = &dsn.headers("1.2")[1];
        assert_eq!(
            auth,
            &format!("X-Sentry-Auth: Sentry sentry_version=7, sentry_key={KEY}, sentry_client=oschess-bridge/1.2")
        );
        for bad in [
            "",
            "http://abc@host/1",
            "https://@host/1",
            "https://xyz!@host/1",
            "https://abc@host/",
            "https://abc@host/a",
            "https://abc@ho st/1",
        ] {
            assert_eq!(Dsn::parse(bad), None, "{bad:?}");
        }
        assert_eq!(Dsn::parse(DSN).is_some(), !DSN.is_empty(), "the built-in DSN, when there is one, is valid");
    }

    #[test]
    fn an_event_holds_the_fixed_fields() {
        let event = event(&window_report(), &context(), [0xab; 16], UNIX_EPOCH + Duration::from_secs(1_792_141_000));
        assert_eq!(event.id, "ab".repeat(16));
        assert_eq!(event.code, "abababab");
        let lines: Vec<&str> = event.envelope.lines().collect();
        assert_eq!(lines.len(), 3);
        let header: Value = serde_json::from_str(lines[0]).unwrap();
        assert_eq!(header["event_id"], event.id);
        let item: Value = serde_json::from_str(lines[1]).unwrap();
        assert_eq!(item["type"], "event");
        assert_eq!(item["length"], lines[2].len());
        let p = payload(&event.envelope).unwrap();
        assert_eq!(p["level"], "error");
        assert_eq!(p["release"], "1.2610.1601");
        assert_eq!(p["environment"], "store");
        assert_eq!(p["timestamp"], 1_792_141_000);
        assert_eq!(p["tags"]["kind"], "window");
        assert_eq!(p["tags"]["report"], "abababab");
        assert_eq!(p["tags"]["window"], "settings");
        assert_eq!(p["tags"]["stage"], "built");
        assert_eq!(p["tags"]["webview2"], "131.0.2903.70");
        assert_eq!(p["fingerprint"], json!(["window", "settings built"]));
        let log = p["extra"]["log"].as_array().unwrap();
        assert_eq!(log.len(), LOG_LINES, "the end of the log only");
        assert_eq!(log[LOG_LINES - 1], "2026-10-16T10:00:00Z line 149");
        // Nothing names the user or the machine.
        let fields: Vec<&String> = p.as_object().unwrap().keys().collect();
        for absent in ["user", "server_name", "request", "breadcrumbs", "modules"] {
            assert!(!fields.iter().any(|f| *f == absent), "{absent} is not sent");
        }
    }

    /// The allow-list holds: a path, a database's name, the pairing code and
    /// the user's name, put in the log and in the message, do not leave.
    #[test]
    fn nothing_private_leaves() {
        let mut context = context();
        context.log.push(
            r"2026-10-16T10:00:00Z cannot open C:\Users\Olena\Documents\ChessBase\Mega Database 2024.cbh: denied"
                .into(),
        );
        context.log.push("2026-10-16T10:00:00Z served Mega Database 2024 with tokentokentokentoken".into());
        let report = Report {
            opening: None,
            kind: Kind::Panic,
            message: "panic in the thread main at x.rs:1: Olena's C:/Users/Olena/x.toml".into(),
            tags: vec![],
            fingerprint: "x.rs:1".into(),
        };
        let event = event(&report, &context, [1; 16], SystemTime::now());
        for private in ["Olena", "Mega Database", "tokentokentokentoken", r"C:\Users", "C:/Users", "ChessBase"] {
            assert!(!event.envelope.contains(private), "{private} left in the report");
        }
        let p = payload(&event.envelope).unwrap();
        assert_eq!(p["message"]["formatted"], "panic in the thread main at x.rs:1: <private>'s <path>");
        let log = p["extra"]["log"].as_array().unwrap();
        assert_eq!(log[LOG_LINES - 2], "2026-10-16T10:00:00Z cannot open <path>: denied");
        assert_eq!(log[LOG_LINES - 1], "2026-10-16T10:00:00Z served <private> with <private>");
    }

    #[test]
    fn a_manual_report_is_not_an_error() {
        let report = Report {
            opening: None,
            kind: Kind::Manual,
            message: "a report by hand".into(),
            tags: vec![],
            fingerprint: "manual".into(),
        };
        let p = payload(&event(&report, &context(), [2; 16], SystemTime::now()).envelope).unwrap();
        assert_eq!(p["level"], "info");
        assert_eq!(p["tags"]["kind"], "manual");
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("oschess-bridge-reports-{name}-{}", std::process::id()));
        let _ignored = std::fs::remove_dir_all(&dir);
        dir
    }

    fn filed(outbox: &Outbox, n: u8, at: u64) -> PathBuf {
        let event = event(&window_report(), &context(), [n; 16], UNIX_EPOCH + Duration::from_secs(at));
        outbox.put(&event, UNIX_EPOCH + Duration::from_secs(at)).unwrap()
    }

    #[test]
    fn the_outbox_keeps_the_newest_reports_within_its_caps() {
        let dir = scratch("caps");
        let outbox = Outbox::in_data(&dir);
        let first = filed(&outbox, 1, 1000);
        for n in 2..=(MAX_FILES as u8 + 3) {
            filed(&outbox, n, 1000 + u64::from(n));
        }
        let waiting = outbox.waiting();
        assert_eq!(waiting.len(), MAX_FILES);
        assert!(!waiting.contains(&first), "the oldest went first");
        assert!(waiting.windows(2).all(|w| w[0] < w[1]), "oldest first");
        // By size: a report as big as the cap leaves only itself.
        let big = Event {
            kind: Kind::Window,
            id: "f".repeat(32),
            code: "ffffffff".into(),
            envelope: "x".repeat(MAX_BYTES as usize),
        };
        outbox.put(&big, UNIX_EPOCH + Duration::from_secs(5000)).unwrap();
        assert_eq!(outbox.waiting().len(), 1);
        // What a crash left half written goes at the next filing.
        std::fs::write(dir.join("reports").join("000-left.part"), "half").unwrap();
        filed(&outbox, 99, 6000);
        assert!(
            std::fs::read_dir(dir.join("reports"))
                .unwrap()
                .flatten()
                .all(|e| e.path().extension() != Some("part".as_ref()))
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_failure_goes_once_a_day_per_version() {
        let dir = scratch("seen");
        let outbox = Outbox::in_data(&dir);
        let sent = |version: &str, fingerprint: &str, day| outbox.sent_today(version, Kind::Window, fingerprint, day);
        assert_eq!(sent("1.0", "settings built", 20_000), None);
        outbox.remember("1.0", Kind::Window, "settings built", 20_000, "3f9a1c2e");
        // The same failure again that day gives the code it went as.
        assert_eq!(sent("1.0", "settings built", 20_000).as_deref(), Some("3f9a1c2e"));
        assert_eq!(sent("1.0", "settings requested", 20_000), None, "another failure");
        assert_eq!(sent("1.1", "settings built", 20_000), None, "another version");
        assert_eq!(sent("1.0", "settings built", 20_001), None, "the next day");
        assert_eq!(outbox.sent_today("1.0", Kind::Panic, "settings built", 20_000), None, "another kind");
        // The record stays small: days before yesterday are forgotten.
        outbox.remember("1.0", Kind::Panic, "x.rs:1", 20_010, "0badc0de");
        let seen: BTreeMap<String, (u64, String)> =
            serde_json::from_slice(&std::fs::read(outbox.seen()).unwrap()).unwrap();
        assert_eq!(seen.len(), 1);
        let text = std::fs::read_to_string(outbox.seen()).unwrap();
        assert!(!text.contains("x.rs"), "a failure is named by a digest only");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The lines an older version wrote with a path stay out of a report, and
    /// those around them and today's go (#432).
    #[test]
    fn an_older_versions_path_leaves_with_no_report() {
        let dir = scratch("older");
        std::fs::create_dir_all(&dir).unwrap();
        let log = dir.join("bridge.log");
        let old = [
            r"T1 removed MarkerTree\Games.pgn.oschess-tmp left by a write that did not end",
            r"T1 MarkerTree\Games.pgn.oschess-tmp left by a write that did not end cannot be removed: denied",
            r"T1 Stockfish 21 was downloaded and not installed: MarkerTree (1)/Profile\engines\stockfish-21: denied",
            r"T1 Stockfish update: MarkerTree (1)/Profile\engines\stockfish-21: denied",
            r"T1 Stockfish update: bridge.toml: line 1: not a value: \MarkerTree\PrivateEngine.exe",
            r"T1 Stockfish update: Stockfish Portable\bridge.toml: line 1: not a value: MarkerFolder\PrivateEngine.exe",
            r"T1 Stockfish offer: Stockfish 21 in place of MarkerTree\stockfish-17\engine.exe, told in a notice",
            r"T1 the Stockfish download was refused: The download failed (exit code: 23): MarkerTree\x.zip",
        ];
        let kept = [
            "T1 the bridge 1.2612.3001 starts on port 39581",
            "T2 updating Stockfish: Stockfish 21 installed and chosen",
            "T2 a notice offers Stockfish 21",
            "T2 updating Stockfish: an older build stays for now: stockfish-19: denied",
            "T2 Stockfish 21 cannot be installed after its download: stockfish-21: denied",
            "T2 Stockfish is not updated: bridge.toml: line 1: not a value",
            "T2 curl refused the Stockfish download: The download failed (exit code: 23)",
            "T2 removed what a write that did not end left beside database 0123456789abcdef",
        ];
        std::fs::write(&log, [&old[..], &kept[..]].concat().join("\r\n")).unwrap();
        let context = Context { log: log_tail(&log), ..context() };
        assert_eq!(context.log, kept);
        let event = event(&window_report(), &context, [1; 16], UNIX_EPOCH);
        assert!(!event.envelope.contains("Marker") && event.envelope.contains("T2 curl refused"), "{}", event.envelope);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_log_tail_drops_the_cut_line() {
        let dir = scratch("tail");
        std::fs::create_dir_all(&dir).unwrap();
        let log = dir.join("bridge.log");
        assert!(log_tail(&log).is_empty(), "no log yet");
        std::fs::write(&log, "one\ntwo\n").unwrap();
        assert_eq!(log_tail(&log), ["one", "two"]);
        let line = "x".repeat(99);
        let big: String = (0..1000).map(|n| format!("{n:04} {line}\n")).collect();
        std::fs::write(&log, &big).unwrap();
        let tail = log_tail(&log);
        assert_eq!(tail.last().unwrap(), &format!("0999 {line}"));
        assert!(tail.iter().all(|l| l.len() == 104), "no line cut in half");
        assert!(tail.len() < 1000);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn answers_decide_what_becomes_of_a_report() {
        assert_eq!(outcome(&Ok(200)), Outcome::Sent);
        assert_eq!(outcome(&Ok(202)), Outcome::Sent);
        assert_eq!(outcome(&Ok(429)), Outcome::Again);
        assert_eq!(outcome(&Ok(503)), Outcome::Again);
        assert_eq!(outcome(&Err("no answer".into())), Outcome::Again);
        assert_eq!(outcome(&Ok(400)), Outcome::Dropped);
        assert_eq!(outcome(&Ok(403)), Outcome::Dropped);
        assert_eq!(outcome(&Ok(301)), Outcome::Dropped);
        assert_eq!([1, 2, 3, 7, 50].map(retry_after), [60, 120, 240, 3600, 3600].map(Duration::from_secs));
    }

    /// Answers posts from a list, and keeps what it was given.
    struct Fake {
        answers: RefCell<Vec<Result<u16, String>>>,
        posted: RefCell<Vec<(String, Vec<String>, String)>>,
    }

    impl Transport for Fake {
        fn post(&self, url: &str, headers: &[String], body: &Path) -> Result<u16, String> {
            self.posted.borrow_mut().push((url.into(), headers.to_vec(), std::fs::read_to_string(body).unwrap()));
            self.answers.borrow_mut().remove(0)
        }
    }

    #[test]
    fn delivery_stops_at_the_first_report_that_must_wait() {
        let dir = scratch("deliver");
        let outbox = Outbox::in_data(&dir);
        let files: Vec<PathBuf> = (1..=4).map(|n| filed(&outbox, n, 1000 + u64::from(n))).collect();
        let first = std::fs::read_to_string(&files[0]).unwrap();
        let fake =
            Fake { answers: RefCell::new(vec![Ok(200), Ok(400), Err("no answer".into())]), posted: RefCell::default() };
        assert!(deliver(&outbox, &dsn(), "1.2", &fake, &|| true), "one still waits");
        assert_eq!(outbox.waiting(), files[2..], "sent and refused ones are gone, the rest wait in order");
        let posted = fake.posted.borrow();
        assert_eq!(posted.len(), 3);
        assert_eq!(posted[0].0, "https://glitchtip.example.org/api/4/envelope/");
        assert!(posted[0].1.iter().any(|h| h.starts_with("X-Sentry-Auth: Sentry sentry_version=7")));
        assert_eq!(posted[0].2, first, "the file is posted as it is");
        drop(posted);
        let fake = Fake { answers: RefCell::new(vec![Ok(200), Ok(200)]), posted: RefCell::default() };
        assert!(!deliver(&outbox, &dsn(), "1.2", &fake, &|| true));
        assert!(outbox.waiting().is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn filed_as(outbox: &Outbox, kind: Kind, n: u8) -> PathBuf {
        let report = Report { opening: None, kind, message: "x".into(), tags: vec![], fingerprint: "x".into() };
        let at = UNIX_EPOCH + Duration::from_secs(1000 + u64::from(n));
        outbox.put(&event(&report, &context(), [n; 16], at), at).unwrap()
    }

    /// With the reports turned off, nothing filed before goes but a report
    /// sent by hand (#333).
    #[test]
    fn turned_off_only_reports_by_hand_go() {
        let dir = scratch("off");
        let outbox = Outbox::in_data(&dir);
        filed_as(&outbox, Kind::Window, 1);
        let manual = filed_as(&outbox, Kind::Manual, 2);
        filed_as(&outbox, Kind::Panic, 3);
        let fake = Fake { answers: RefCell::new(vec![Ok(200)]), posted: RefCell::default() };
        assert!(!deliver(&outbox, &dsn(), "1.2", &fake, &|| false));
        assert_eq!(fake.posted.borrow().len(), 1, "only the report by hand was posted");
        assert!(outbox.waiting().is_empty(), "the others were dropped, the one by hand went");
        // Turning them off drops what waits at once, but the ones by hand.
        filed_as(&outbox, Kind::Window, 4);
        let manual_again = filed_as(&outbox, Kind::Manual, 5);
        filed_as(&outbox, Kind::Stall, 6);
        assert_eq!(outbox.drop_automatic(), 2);
        assert_eq!(outbox.waiting(), [manual_again]);
        assert!(manual.file_name().unwrap().to_string_lossy().ends_with("-manual.envelope"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Turned off in the middle of a pass, the reports after that do not go
    /// (#335): the switch is asked before each one.
    #[test]
    fn turned_off_during_a_pass_stops_the_rest() {
        let dir = scratch("off-during");
        let outbox = Outbox::in_data(&dir);
        let first = filed_as(&outbox, Kind::Window, 1);
        let first_text = std::fs::read_to_string(&first).unwrap();
        filed_as(&outbox, Kind::Panic, 2);
        let manual = filed_as(&outbox, Kind::Manual, 3);
        filed_as(&outbox, Kind::Stall, 4);
        let fake = Fake { answers: RefCell::new(vec![Ok(200), Ok(200)]), posted: RefCell::default() };
        let asked = std::cell::Cell::new(0);
        // On for the first report, off from then on.
        let automatic = || {
            asked.set(asked.get() + 1);
            asked.get() == 1
        };
        assert!(!deliver(&outbox, &dsn(), "1.2", &fake, &automatic));
        let posted = fake.posted.borrow();
        assert_eq!(posted.len(), 2, "the first one and the one by hand");
        assert_eq!(posted[0].2, first_text, "the first one went whole");
        assert!(posted[1].2.contains("\"kind\":\"manual\""), "the second post is the report by hand");
        assert!(outbox.waiting().is_empty());
        assert!(!manual.exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A script's error quotes what it failed on, and that leaves in no part
    /// of the report, its fingerprint included (#335).
    #[test]
    fn a_script_error_report_holds_nothing_it_quoted() {
        let logged = crate::diagnostics::page_error_line(
            "settings",
            r#"Unexpected token 'S', "Synthetic Player Private" is not valid JSON"#,
            Some("http://tauri.localhost/settings.js"),
            Some(48),
        );
        let report = Report::script("settings", &logged);
        let event = event(&report, &context(), [3; 16], SystemTime::now());
        assert!(!event.envelope.contains("Synthetic"), "{}", event.envelope);
        let p = payload(&event.envelope).unwrap();
        assert_eq!(p["tags"]["window"], "settings");
        assert_eq!(p["fingerprint"][0], "script");
        assert!(p["fingerprint"][1].as_str().unwrap().contains("is not valid JSON"));
    }
}
