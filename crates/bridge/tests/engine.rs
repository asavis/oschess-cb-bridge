//! `/v1/engine/analyze` over real loopback connections, with the scripted
//! engine of `tests/fake-uci` (#52).

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bridge::api::App;
use bridge::catalog::Catalog;
use bridge::config::Watched;
use bridge::engine::{self, Engine, EngineConfig};
use bridge::sources::Sources;

mod common;
use common::{
    ORIGIN, TestBridge, WAIT_LIMIT, app_of, exchange, get, get_reply, has_members, member, request, send, until,
};

fn fake() -> EngineConfig {
    EngineConfig::new(env!("CARGO_BIN_EXE_fake-uci").into(), Some(1), Some(16))
}

/// The port of a bridge with `engine`, and the bridge.
fn start(engine: Engine) -> (u16, TestBridge) {
    let bridge = TestBridge::new(App { engine, ..app_of([]) });
    (bridge.port, bridge)
}

/// An analysis being read: the response head, then its lines one by one.
struct Analysis {
    status: u16,
    head: String,
    reader: BufReader<TcpStream>,
}

impl Analysis {
    fn open(port: u16, query: &str) -> Analysis {
        let s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        s.set_read_timeout(Some(WAIT_LIMIT)).unwrap();
        (&s).write_all(request(port, &format!("/v1/engine/analyze?{query}")).as_bytes()).unwrap();
        let mut reader = BufReader::new(s);
        let mut head = String::new();
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            if line == "\r\n" || line.is_empty() {
                break;
            }
            head.push_str(&line);
        }
        let status = head.split(' ').nth(1).unwrap().parse().unwrap();
        Analysis { status, head, reader }
    }

    /// The next line of the chunked body; `None` at its end.
    fn line(&mut self) -> Option<String> {
        let mut size = String::new();
        self.reader.read_line(&mut size).ok()?;
        let size = usize::from_str_radix(size.trim(), 16).ok()?;
        if size == 0 {
            return None;
        }
        let mut chunk = vec![0; size + 2];
        self.reader.read_exact(&mut chunk).ok()?;
        assert!(chunk.ends_with(b"\n\r\n"), "{chunk:?}");
        Some(String::from_utf8(chunk[..size - 1].to_vec()).unwrap())
    }

    /// Every line to the end of the body.
    fn rest(&mut self) -> Vec<String> {
        std::iter::from_fn(|| self.line()).collect()
    }

    /// The lines to the end of the body, or `None` if it goes on past `limit`.
    fn rest_within(&mut self, limit: Duration) -> Option<Vec<String>> {
        let deadline = Instant::now() + limit;
        let mut lines = Vec::new();
        while Instant::now() < deadline {
            match self.line() {
                Some(line) => lines.push(line),
                None => return Some(lines),
            }
        }
        None
    }

    /// The whole body of a response that is not streamed.
    fn body(mut self) -> String {
        let mut body = String::new();
        let _ = self.reader.read_to_string(&mut body);
        body
    }
}

const BEST: &str = r#"{"bestmove":"e2e4"}"#;

/// An analysis counts as work a restart would lose while it streams, for a
/// bounded time (#61): an update waits for it, and not for one left running.
#[test]
fn an_analysis_is_work_while_it_streams() {
    let (port, bridge) = start(Engine::new(fake()));
    assert!(!bridge.app.engine.analyzing(Duration::from_secs(60)), "none yet");
    let mut a = Analysis::open(port, "stream=tab1");
    assert_eq!(a.status, 200);
    assert!(a.line().is_some(), "it streams");
    assert!(bridge.app.engine.analyzing(Duration::from_secs(60)));
    assert!(!bridge.app.engine.analyzing(Duration::ZERO), "one running past the bound counts as none");
    drop(a);
    until("the analysis ends when its client leaves", WAIT_LIMIT, || {
        !bridge.app.engine.analyzing(Duration::from_secs(60))
    });
}

#[test]
fn streams_the_lines_of_a_search_to_its_best_move() {
    let (port, bridge) = start(Engine::new(fake()));
    assert_eq!(bridge.app.engine.name().as_deref(), Some("fake-uci"));
    let mut a = Analysis::open(port, "moves=e2e4+e7e5&multipv=2&depth=6&stream=tab1");
    assert_eq!(a.status, 200);
    assert!(a.head.contains("Content-Type: application/x-ndjson"), "{}", a.head);
    assert!(a.head.contains("Transfer-Encoding: chunked"));
    assert!(a.head.contains(&format!("Access-Control-Allow-Origin: {ORIGIN}")), "{}", a.head);
    let lines = a.rest();
    assert_eq!(lines.last().unwrap(), BEST, "{lines:?}");
    // The deepest lines of both numbers are written before the best move.
    for k in [1, 2] {
        let deepest = format!(r#""info":{{"depth":6,"seldepth":8,"multipv":{k},"score":{{"cp":{}}}}}"#, 10 * k);
        assert!(lines.iter().any(|l| has_members(l, &deepest)), "{k}: {lines:?}");
    }
    assert!(lines.iter().all(|l| !l.contains("searching")));
    // The engine said its own name.
    assert_eq!(bridge.app.engine.name().as_deref(), Some("Fake UCI 1.0"));
}

/// The `nps` of the deepest line: what the fake engine was set to.
fn settings_of(lines: &[String]) -> (u64, u64, u64) {
    let line = lines.iter().rev().find(|l| l.contains(r#""nps":"#)).expect("an info line");
    let nps: u64 = line.split(r#""nps":"#).nth(1).unwrap().split(',').next().unwrap().parse().unwrap();
    (nps / 1_000_000_000, nps / 1_000 % 1_000_000, nps % 1_000)
}

#[test]
fn threads_and_hash_come_with_the_analysis_and_are_set_only_when_they_change() {
    let (port, _bridge) = start(Engine::new(fake()));
    let search = |extra: &str| {
        let mut a = Analysis::open(port, &format!("depth=2&stream=tab1{extra}"));
        assert_eq!(a.status, 200);
        settings_of(&a.rest())
    };
    // The handshake sets the configured 1 thread and 16 MB.
    assert_eq!(search(""), (1, 16, 2));
    assert_eq!(search("&threads=1&hash=64"), (1, 64, 3));
    assert_eq!(search("&threads=1&hash=64"), (1, 64, 3), "the same values set nothing");
    // Left out, a value goes back to the configured default.
    assert_eq!(search(""), (1, 16, 4));
}

#[test]
fn configured_values_above_the_limits_start_and_stay_within_them() {
    let limits = bridge::engine::limits();
    let over = EngineConfig::new(env!("CARGO_BIN_EXE_fake-uci").into(), Some(u32::MAX), Some(u32::MAX));
    let (port, _bridge) = start(Engine::new(over));
    let (_, status) = get(port, "/v1/status");
    let (threads, hash) = (u64::from(limits.max_threads), u64::from(limits.max_hash_mb));
    let engine = member(&status, "engine");
    assert!(has_members(engine, &format!(r#""threads":{{"default":{threads},"max":{threads}}}"#)), "{status}");
    assert!(has_members(engine, &format!(r#""hash":{{"default":{hash},"max":{hash}}}"#)), "{status}");
    let search = |extra: &str| {
        let mut a = Analysis::open(port, &format!("depth=2&stream=tab1{extra}"));
        assert_eq!(a.status, 200);
        settings_of(&a.rest())
    };
    // The handshake already sets the limits, not the configured values.
    assert_eq!(search(""), (threads, hash, 2));
    // A computer whose limit is 1 thread or 16 MB has nothing to change there.
    let changed = u64::from(threads != 1) + u64::from(hash != 16);
    assert_eq!(search("&threads=1&hash=16"), (1, 16, 2 + changed));
    assert_eq!(search(""), (threads, hash, 2 + 2 * changed), "back to the defaults within the limits");
}

#[test]
fn stops_the_engine_when_the_client_leaves() {
    let (port, bridge) = start(Engine::new(fake()));
    let mut a = Analysis::open(port, "stream=tab1");
    assert!(a.line().unwrap().starts_with(r#"{"info":"#));
    drop(a);
    // The engine was stopped, not lost: the next analysis finds it free.
    let mut b = Analysis::open(port, "depth=2&stream=tab1");
    assert_eq!(b.rest().last().unwrap(), BEST);
    assert!(bridge.app.engine.is_running());
}

#[test]
fn a_newer_analysis_takes_the_engine() {
    let (port, _bridge) = start(Engine::new(fake()));
    // From another view: the first hears why it ended.
    let mut first = Analysis::open(port, "stream=tab1");
    assert!(first.line().is_some());
    let mut second = Analysis::open(port, "depth=3&stream=tab2");
    let ended = first.rest();
    assert_eq!(ended.last().unwrap(), r#"{"superseded":true}"#, "{ended:?}");
    assert_eq!(second.rest().last().unwrap(), BEST);
    // From the same view: it just ends.
    let mut first = Analysis::open(port, "stream=tab1");
    assert!(first.line().is_some());
    let mut second = Analysis::open(port, "moves=d2d4&depth=3&stream=tab1");
    let ended = first.rest();
    assert!(ended.iter().all(|l| l.starts_with(r#"{"info":"#)), "{ended:?}");
    assert_eq!(second.rest().last().unwrap(), BEST);
}

#[test]
fn a_crashed_engine_ends_the_stream_and_starts_again() {
    let (port, _bridge) = start(Engine::new(fake()));
    let mut a = Analysis::open(port, "moves=h2h3&stream=tab1");
    let lines = a.rest();
    assert!(has_members(lines.last().unwrap(), r#""error":{"code":"engine_exited"}"#), "{lines:?}");
    let mut b = Analysis::open(port, "depth=2&stream=tab1");
    assert_eq!(b.rest().last().unwrap(), BEST);
}

/// The failures `bridge::fault!` raised in this test binary (#342), from the
/// first call on: a test calls it before it acts, and tells its own failures
/// by the engine's file name.
fn faults() -> Vec<String> {
    static RAISED: Mutex<Vec<String>> = Mutex::new(Vec::new());
    bridge::log::on_fault(|_, _, text| RAISED.lock().unwrap().push(text.into()));
    RAISED.lock().unwrap().clone()
}

/// An engine whose program does not start, and one that stops in the middle
/// of an analysis, are failures the bridge reports (#342), with why.
#[test]
fn an_engine_that_does_not_start_or_stops_is_reported() {
    faults();
    let raised = |prefix: &str| faults().iter().any(|f| f.starts_with(prefix));
    let id = std::process::id();
    let dir = std::env::temp_dir().join(format!("bridge-engine-faults-{id}"));
    std::fs::create_dir_all(&dir).unwrap();

    let missing = dir.join(format!("missing-{id}{}", std::env::consts::EXE_SUFFIX));
    let (port, _bridge) = start(Engine::new(EngineConfig::new(missing, Some(1), Some(16))));
    let lines = Analysis::open(port, "depth=1&stream=tab1").rest();
    assert!(has_members(lines.last().unwrap(), r#""error":{"code":"engine_failed"}"#), "{lines:?}");
    assert!(raised(&format!("the engine missing-{id} did not start: ")), "{:?}", faults());

    let crashing = fake_copy(&dir, &format!("crashing-{id}"));
    let (port, _bridge) = start(Engine::new(EngineConfig::new(crashing, Some(1), Some(16))));
    let lines = Analysis::open(port, "moves=h2h3&stream=tab1").rest();
    assert!(has_members(lines.last().unwrap(), r#""error":{"code":"engine_exited"}"#), "{lines:?}");
    assert!(raised(&format!("the engine crashing-{id} stopped during an analysis: exit")), "{:?}", faults());
    let _ = std::fs::remove_dir_all(&dir);
}

/// A chosen engine that answers `uci` and exits when asked whether it is
/// ready is reported with its exit status (#342).
#[test]
fn an_engine_that_exits_before_it_is_ready_is_reported_with_its_status() {
    faults();
    let id = std::process::id();
    let dir = std::env::temp_dir().join(format!("bridge-engine-unready-{id}"));
    std::fs::create_dir_all(&dir).unwrap();
    let name = format!("unready-{id}");
    let engine = Engine::new(EngineConfig::new(fake_copy(&dir, &name), Some(1), Some(16)));
    let (port, _bridge) = start(engine);
    assert_eq!(warm(port, "threads=1&hash=16").0, 502);
    let raised: Vec<String> = faults().into_iter().filter(|f| f.contains(&name)).collect();
    assert_eq!(raised.len(), 1, "{raised:?}");
    let expected = format!("the engine {name} did not start as an engine: The engine did not get ready (exit");
    assert!(raised[0].starts_with(&expected) && raised[0].ends_with("46)"), "{raised:?}");

    // The same with a program it started that holds its output open.
    let name = format!("forking-{id}");
    let engine = Engine::new(EngineConfig::new(fake_copy(&dir, &name), Some(1), Some(16)));
    let (port, _bridge) = start(engine);
    assert_eq!(warm(port, "threads=1&hash=16").0, 502);
    let raised: Vec<String> = faults().into_iter().filter(|f| f.contains(&name)).collect();
    assert_eq!(raised.len(), 1, "{raised:?}");
    assert!(raised[0].ends_with("44)"), "{raised:?}");
    // The copy that held the output ends by itself.
    std::thread::sleep(Duration::from_secs(3));
    let _ = std::fs::remove_dir_all(&dir);
}

/// An engine that exits rather than stop when its client leaves, and one that
/// exits while it waits for the next analysis, are reported with their exit
/// status, the idle one before the idle limit lets it go, by the look at it
/// that comes first (#410) or by the next analysis; an engine that stops as
/// asked is not (#342).
#[test]
fn an_engine_that_ends_when_stopped_or_while_idle_is_reported() {
    faults();
    let mine = |name: &str| faults().into_iter().filter(|f| f.contains(name)).collect::<Vec<_>>();
    let id = std::process::id();
    let dir = std::env::temp_dir().join(format!("bridge-engine-ends-{id}"));
    std::fs::create_dir_all(&dir).unwrap();

    let stopping = format!("stopping-{id}");
    let (port, _bridge) = start(Engine::new(EngineConfig::new(fake_copy(&dir, &stopping), Some(1), Some(16))));
    let mut a = Analysis::open(port, "stream=tab1");
    assert!(a.line().unwrap().starts_with(r#"{"info":"#));
    drop(a);
    let mut b = Analysis::open(port, "depth=2&stream=tab1");
    assert_eq!(b.rest().last().unwrap(), BEST);
    assert!(mine(&stopping).is_empty(), "a stop as asked is no failure: {:?}", mine(&stopping));
    let mut c = Analysis::open(port, "moves=d2d3&stream=tab1");
    assert!(c.line().unwrap().starts_with(r#"{"info":"#));
    drop(c);
    until("the failed stop is reported", WAIT_LIMIT, || !mine(&stopping).is_empty());
    let raised = mine(&stopping);
    assert_eq!(raised.len(), 1, "{raised:?}");
    assert!(
        raised[0].starts_with(&format!("the engine {stopping} did not stop when its client left: exit")),
        "{raised:?}"
    );
    assert!(raised[0].ends_with("43"), "{raised:?}");

    // The fake exits 400 ms after its best move, as a loaded machine may
    // delay it, past the 300 ms idle limit this test had, which then ended it
    // as idle, no failure, every time (#355). An idle limit no run reaches
    // leaves the engine to end on its own whatever the pace.
    let idle = format!("alone-{id}");
    let config = EngineConfig::new(fake_copy(&dir, &idle), Some(1), Some(16));
    let (port, bridge) = start(Engine::with_idle(config, Duration::from_secs(3600)));
    assert_eq!(Analysis::open(port, "moves=f2f3&depth=1").rest().last().unwrap(), BEST);
    until("nobody asked, and the end is reported", WAIT_LIMIT, || !mine(&idle).is_empty());
    until("nothing is looked after any more", WAIT_LIMIT, || bridge.app.engine.held() == (None, false));
    let raised = mine(&idle);
    assert_eq!(raised.len(), 1, "{raised:?}");
    assert!(raised[0].starts_with(&format!("the engine {idle} had stopped between analyses: exit")), "{raised:?}");

    // Looked at once an hour: once it has ended, the next analysis finds it so.
    let idle = format!("idle-{id}");
    let toml = dir.join("bridge.toml");
    std::fs::write(&toml, engine_line(&fake_copy(&dir, &idle))).unwrap();
    let (port, bridge) = start(Engine::following(Arc::new(Watched::new(toml)), Duration::from_secs(3600)));
    let mut a = Analysis::open(port, "moves=f2f3&depth=1&stream=tab1");
    assert_eq!(a.rest().last().unwrap(), BEST);
    until("the engine ends on its own", WAIT_LIMIT, || bridge.app.engine.has_ended());
    assert!(mine(&idle).is_empty(), "nothing noticed it yet: {:?}", mine(&idle));
    let mut b = Analysis::open(port, "depth=1&stream=tab1");
    assert_eq!(b.rest().last().unwrap(), BEST);
    until("the ended engine is reported", WAIT_LIMIT, || !mine(&idle).is_empty());
    let raised = mine(&idle);
    assert_eq!(raised.len(), 1, "{raised:?}");
    assert!(raised[0].starts_with(&format!("the engine {idle} had stopped between analyses: exit")), "{raised:?}");
    assert!(raised[0].ends_with("42"), "{raised:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_engine_that_ignores_stop_is_replaced() {
    let (port, _bridge) = start(Engine::new(fake()));
    let mut stubborn = Analysis::open(port, "moves=a2a3&stream=tab1");
    assert!(stubborn.line().is_some());
    let started = Instant::now();
    let mut next = Analysis::open(port, "depth=2&stream=tab2");
    assert_eq!(next.rest().last().unwrap(), BEST);
    assert!(started.elapsed() >= Duration::from_secs(2), "the stop grace was not waited for");
    assert_eq!(stubborn.rest().last().unwrap(), r#"{"superseded":true}"#);
}

#[test]
fn a_quiet_search_repeats_its_last_lines() {
    let (port, _bridge) = start(Engine::new(fake()));
    // From before the first line: a loaded machine may read that one only once
    // the second has come too.
    let started = Instant::now();
    let mut a = Analysis::open(port, "moves=b2b3&stream=tab1");
    let first = a.line().unwrap();
    assert_eq!(a.line().unwrap(), first);
    assert!(started.elapsed() >= Duration::from_millis(1500), "{:?}", started.elapsed());
}

#[test]
fn a_handshake_past_its_deadline_fails_however_much_the_engine_writes() {
    let dir = std::env::temp_dir().join(format!("bridge-chatty-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let chatty = dir.join(format!("fake-uci-chatty{}", std::env::consts::EXE_SUFFIX));
    std::fs::copy(env!("CARGO_BIN_EXE_fake-uci"), &chatty).unwrap();
    let (port, bridge) = start(Engine::new(EngineConfig::new(chatty, Some(1), Some(16))));
    // The handshake this test is about, at its real length.
    bridge.app.engine.set_handshake(engine::HANDSHAKE);
    let lines = Analysis::open(port, "depth=1").rest();
    // The engine writes lines without end and never `uciok`: a deadline that
    // each line put off would never come, and the answer would stop until
    // the test's patience ran out. The handshake fails at its deadline,
    // which the message names. A bound on the time the analysis took, and a
    // flood that ended in `uciok` three seconds after the deadline, stood for
    // this, which a loaded machine could break (#238).
    let last = lines.last().unwrap_or_else(|| panic!("the handshake did not end within {WAIT_LIMIT:?}"));
    assert!(has_members(last, r#""error":{"code":"engine_failed"}"#), "{lines:?}");
    assert!(member(member(last, "error"), "message").contains("uciok in time"), "{last}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// An engine that answers `uci` with nothing fails its handshake at the
/// deadline, told as the deadline: the handshake's wait for a line ends there
/// too, and a stalled engine meets it that way (#238's review).
#[test]
fn a_silent_engine_fails_its_handshake_at_its_deadline() {
    let dir = std::env::temp_dir().join(format!("bridge-silent-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let silent = dir.join(format!("fake-uci-silent{}", std::env::consts::EXE_SUFFIX));
    std::fs::copy(env!("CARGO_BIN_EXE_fake-uci"), &silent).unwrap();
    let (port, bridge) = start(Engine::new(EngineConfig::new(silent, Some(1), Some(16))));
    bridge.app.engine.set_handshake(Duration::from_millis(300));
    let lines = Analysis::open(port, "depth=1").rest();
    let last = lines.last().unwrap_or_else(|| panic!("the handshake did not end within {WAIT_LIMIT:?}"));
    assert!(has_members(last, r#""error":{"code":"engine_failed"}"#), "{lines:?}");
    assert!(member(member(last, "error"), "message").contains("uciok in time"), "{last}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_idle_engine_ends_its_process() {
    let (port, bridge) = start(Engine::with_idle(fake(), Duration::from_millis(300)));
    // It ran, or there were no best move; a loaded machine may see it end at once.
    assert_eq!(Analysis::open(port, "depth=1").rest().last().unwrap(), BEST);
    until("the idle engine still runs", WAIT_LIMIT, || !bridge.app.engine.is_running());
    // Nothing looks after an engine that does not run; the next one is again.
    assert_eq!(bridge.app.engine.held(), (None, false));
    assert_eq!(Analysis::open(port, "depth=1").rest().last().unwrap(), BEST);
    until("the next idle engine still runs", WAIT_LIMIT, || !bridge.app.engine.is_running());
    assert_eq!(bridge.app.engine.held(), (None, false));
}

/// An engine nobody uses gives its hash table back and runs on (#410); the next
/// analysis has the wanted one again, and one that finds it held sets nothing.
#[test]
fn an_engine_nobody_uses_gives_its_hash_table_back() {
    let config = EngineConfig { hash_mb: 64, ..fake() };
    let (port, bridge) = start(Engine::new(config).resting_after(Duration::from_millis(300)));
    assert_eq!(bridge.app.engine.held(), (None, false), "nothing runs before the first analysis");
    // The handshake sets Threads and Hash: two.
    assert_eq!(settings_of(&Analysis::open(port, "depth=1").rest()), (1, 64, 2));
    until("the table is held", WAIT_LIMIT, || bridge.app.engine.held() == (Some(16), true));
    // Given back and set again: four. The threads stay as they were.
    assert_eq!(settings_of(&Analysis::open(port, "depth=1").rest()), (1, 64, 4));
    // A warm-up is a use too: it sets the table and lets it go like an analysis.
    until("the table is held after the second analysis", WAIT_LIMIT, || bridge.app.engine.held().0 == Some(16));
    assert_eq!(warm(port, "").0, 200);
    until("the table is held after the warm-up", WAIT_LIMIT, || bridge.app.engine.held().0 == Some(16));
    assert_eq!(settings_of(&Analysis::open(port, "depth=1").rest()), (1, 64, 8));
}

#[test]
fn refuses_bad_input_and_a_missing_engine() {
    let (port, _bridge) = start(Engine::new(fake()));
    for (query, parameter) in [
        ("moves=e2e5", "moves"),
        ("moves=e2e4%0Aquit", "moves"),
        ("fen=8%2F8%2F8%2F8%2F8%2F8%2F8%2F8+w+-+-+0+1", "fen"),
        ("multipv=6", "multipv"),
        ("multipv=x", "multipv"),
        ("depth=0", "depth"),
        ("depth=5&movetime=100", "movetime"),
        ("stream=a%20b", "stream"),
        ("threads=0", "threads"),
        ("threads=x", "threads"),
        ("hash=15", "hash"),
        ("hash=99999999", "hash"),
        ("nodes=0", "nodes"),
        ("nodes=x", "nodes"),
        ("mate=0", "mate"),
        ("mate=100", "mate"),
        ("moves=e2e4&searchmoves=e2e4", "searchmoves"),
        ("searchmoves=e2e4%0Aquit", "searchmoves"),
        ("newgame=2", "newgame"),
        ("searchmoves=", "searchmoves"),
        ("searchmoves=+++", "searchmoves"),
    ] {
        let a = Analysis::open(port, query);
        assert_eq!(a.status, 400, "{query}");
        let body = a.body();
        assert!(body.contains(&format!(r#""parameter":"{parameter}""#)), "{query}: {body}");
    }
    let (port, _bridge) = start(Engine::none());
    let a = Analysis::open(port, "depth=1");
    assert_eq!(a.status, 409);
    assert!(a.body().contains(r#""code":"no_engine""#));
}

/// The `seldepth` of the deepest line: how many `ucinewgame` the fake engine heard, in hundreds.
fn new_games_of(lines: &[String]) -> u64 {
    let line = lines.iter().rev().find(|l| l.contains(r#""seldepth":"#)).expect("an info line");
    line.split(r#""seldepth":"#).nth(1).unwrap().split(',').next().unwrap().parse::<u64>().unwrap() / 100
}

#[test]
fn a_narrowed_search_is_acknowledged_and_reaches_the_engine() {
    let (port, _bridge) = start(Engine::new(fake()));
    let mut a = Analysis::open(port, "moves=e2e4&multipv=2&depth=6&nodes=3000&searchmoves=e7e5+c7c5&stream=tab1");
    assert_eq!(a.status, 200);
    let lines = a.rest();
    assert_eq!(lines[0], r#"{"search":{"nodes":3000,"searchmoves":["e7e5","c7c5"]}}"#, "{lines:?}");
    // The node limit ends the search before its depth, with the moves searched.
    assert_eq!(lines.last().unwrap(), r#"{"bestmove":"e7e5"}"#, "{lines:?}");
    for (k, first) in [(1, "e7e5"), (2, "c7c5")] {
        let deepest = format!(r#""info":{{"depth":3,"seldepth":5,"multipv":{k},"score":{{"cp":{}}}}}"#, 10 * k);
        assert!(
            lines.iter().any(|l| has_members(l, &deepest) && l.contains(&format!(r#""pv":["{first}""#))),
            "{k}: {lines:?}"
        );
    }
    assert!(lines.iter().all(|l| !l.contains(r#""depth":4,"#)), "{lines:?}");
    // A mate search ends by itself, with no depth or time.
    let lines = Analysis::open(port, "mate=4&stream=tab1").rest();
    assert_eq!(lines[0], r#"{"search":{"mate":4}}"#);
    assert!(lines.iter().any(|l| l.contains(r#""depth":4,"#) && l.contains(r#""score":{"mate":4}"#)), "{lines:?}");
    assert_eq!(lines.last().unwrap(), BEST);
    // A mate search that finds no mate ends at its other limit, and without one
    // it goes on like an unlimited search until the client leaves.
    let lines = Analysis::open(port, "moves=c2c3&mate=2&nodes=5000&stream=tab1").rest();
    assert_eq!(lines[0], r#"{"search":{"nodes":5000,"mate":2}}"#);
    assert_eq!(lines.last().unwrap(), BEST);
    assert!(lines.iter().all(|l| !l.contains(r#""mate":2}"#) || l.starts_with(r#"{"search":"#)), "{lines:?}");
    let mut endless = Analysis::open(port, "moves=c2c3&mate=2&stream=tab1");
    assert!(endless.rest_within(Duration::from_secs(1)).is_none(), "no mate, no bound");
    drop(endless);
    // Without a narrowing parameter nothing is acknowledged.
    let lines = Analysis::open(port, "depth=2&stream=tab1").rest();
    assert!(lines[0].starts_with(r#"{"info":"#), "{lines:?}");
    assert_eq!(new_games_of(&lines), 0);
}

#[test]
fn a_new_game_is_announced_only_when_asked() {
    let (port, _bridge) = start(Engine::new(fake()));
    let search = |extra: &str| new_games_of(&Analysis::open(port, &format!("depth=2&stream=tab1{extra}")).rest());
    assert_eq!(search("&newgame=1"), 1);
    assert_eq!(search(""), 1, "a search without it keeps the table");
    assert_eq!(search("&newgame=0"), 1);
    assert_eq!(search("&newgame=1"), 2);
    let lines = Analysis::open(port, "depth=1&newgame=1&stream=tab1").rest();
    assert_eq!(lines[0], r#"{"search":{"newgame":true}}"#, "{lines:?}");
}

#[test]
fn the_status_names_the_engine() {
    let (port, _bridge) = start(Engine::new(fake()));
    let (_, status) = get(port, "/v1/status");
    let limits = bridge::engine::limits();
    let engine = format!(
        r#""engine":{{"name":"fake-uci","threads":{{"default":1,"max":{}}},"hash":{{"default":16,"max":{}}},"search":["nodes","mate","searchmoves","newgame"]}}"#,
        limits.max_threads, limits.max_hash_mb
    );
    assert!(has_members(&status, &engine), "{status}");
    let (port, _bridge) = start(Engine::none());
    assert!(get(port, "/v1/status").1.contains(r#""engine":null"#));
}

#[test]
fn the_token_is_required() {
    let (port, _bridge) = start(Engine::new(fake()));
    let path = "/v1/engine/analyze?depth=1";
    let raw = format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: {ORIGIN}\r\nConnection: close\r\n\r\n");
    let r = send(port, &raw);
    assert_eq!(r.status, 401, "{}", r.body);
}

/// With a real engine, which the tests do not carry:
/// `BRIDGE_REAL_ENGINE=/path/to/stockfish cargo test -p bridge --test engine -- --ignored`.
#[test]
#[ignore = "needs BRIDGE_REAL_ENGINE"]
fn a_real_engine_analyses() {
    let path = std::env::var("BRIDGE_REAL_ENGINE").expect("BRIDGE_REAL_ENGINE names an engine");
    let (port, bridge) = start(Engine::new(EngineConfig::new(path.into(), Some(2), Some(64))));
    let mut a = Analysis::open(port, "moves=e2e4+e7e5+g1f3&multipv=3&depth=14&stream=real");
    let lines = a.rest();
    assert!(lines.last().unwrap().starts_with(r#"{"bestmove":""#), "{lines:?}");
    for k in 1..=3 {
        let number = format!(r#""multipv":{k},"#);
        assert!(lines.iter().any(|l| l.contains(r#""depth":14,"#) && l.contains(&number)), "{k}: {lines:?}");
    }
    assert!(bridge.app.engine.name().unwrap().starts_with("Stockfish"), "{:?}", bridge.app.engine.name());
    // A search without a limit stops when its client leaves; the engine serves the next one.
    let mut b = Analysis::open(
        port,
        "fen=r1bqkbnr%2Fpppp1ppp%2F2n5%2F4p3%2F4P3%2F5N2%2FPPPP1PPP%2FRNBQKB1R+w+KQkq+-+2+3&stream=real",
    );
    assert!(b.line().unwrap().starts_with(r#"{"info":"#));
    drop(b);
    let mut c = Analysis::open(port, "depth=8&stream=real");
    assert!(c.rest().last().unwrap().starts_with(r#"{"bestmove":""#));
    // A mate search over the moves asked for, on a fresh table (#336).
    let lines = Analysis::open(
        port,
        "fen=6k1%2F5ppp%2F8%2F8%2F8%2F8%2F5PPP%2FR5K1+w+-+-+0+1&mate=1&searchmoves=a1a8&newgame=1&stream=real",
    )
    .rest();
    assert_eq!(lines[0], r#"{"search":{"mate":1,"searchmoves":["a1a8"],"newgame":true}}"#, "{lines:?}");
    assert!(lines.iter().any(|l| l.contains(r#""score":{"mate":1}"#) && l.contains(r#""pv":["a1a8""#)), "{lines:?}");
    assert_eq!(lines.last().unwrap(), r#"{"bestmove":"a1a8"}"#);
    // A mate search with no mate to find ends at its node limit.
    let lines = Analysis::open(port, "mate=1&nodes=20000&stream=real").rest();
    assert!(lines.last().unwrap().starts_with(r#"{"bestmove":""#), "{lines:?}");
    assert!(lines.iter().all(|l| !l.contains(r#""score":{"mate":"#)), "{lines:?}");
    // The moves searched are the only ones the lines start with.
    let lines = Analysis::open(port, "multipv=2&depth=8&searchmoves=a2a3+h2h3&stream=real").rest();
    assert!(
        lines
            .iter()
            .filter(|l| l.starts_with(r#"{"info":"#))
            .all(|l| l.contains(r#""pv":["a2a3""#) || l.contains(r#""pv":["h2h3""#)),
        "{lines:?}"
    );
    // A node limit ends a search long before a depth it could not reach in time.
    let started = Instant::now();
    let lines = Analysis::open(port, "depth=60&nodes=50000&stream=real").rest();
    assert!(
        lines.last().unwrap().starts_with(r#"{"bestmove":""#) && started.elapsed() < Duration::from_secs(20),
        "{lines:?}"
    );
    // A decided position keeps its score, with no moves to give.
    for (fen, score) in [
        ("7k%2F6Q1%2F5K2%2F8%2F8%2F8%2F8%2F8+b+-+-+0+1", r#""score":{"mate":0}"#),
        ("7k%2F5Q2%2F6K1%2F8%2F8%2F8%2F8%2F8+b+-+-+0+1", r#""score":{"cp":0}"#),
    ] {
        let lines = Analysis::open(port, &format!("fen={fen}&depth=1&stream=real")).rest();
        assert!(lines.iter().any(|l| l.contains(score) && l.contains(r#""pv":[]"#)), "{fen}: {lines:?}");
        assert_eq!(lines.last().unwrap(), r#"{"bestmove":"(none)"}"#);
    }
}

/// A copy of the fake engine under another file name, so that two engines differ.
fn fake_copy(dir: &std::path::Path, name: &str) -> std::path::PathBuf {
    let path = dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
    std::fs::copy(env!("CARGO_BIN_EXE_fake-uci"), &path).unwrap();
    path
}

fn engine_line(path: &std::path::Path) -> String {
    format!("port = 39581\nengine = '{}'\nengine_threads = 1\nengine_hash = 16\n", path.display())
}

/// Writes `text` beside `path`, lets `prepare` change that file, and puts it
/// in the place of `path` whole, as the settings window saves: the engine's
/// watcher, which also looks from a thread of its own, never reads a
/// half-written file, which an empty one would be. The file's signature is its
/// size and modification time, and the new file is dated a second after the
/// one it replaces, so that the change shows at the same size too, however
/// coarse the clock.
fn replace_with(path: &Path, text: &str, prepare: impl FnOnce(&Path)) {
    let part = path.with_extension("toml.part");
    std::fs::write(&part, text).unwrap();
    if let Ok(before) = std::fs::metadata(path).and_then(|m| m.modified()) {
        let file = std::fs::File::options().write(true).open(&part).unwrap();
        file.set_modified(before + Duration::from_secs(1)).unwrap();
    }
    prepare(&part);
    std::fs::rename(&part, path).unwrap();
}

/// [`replace_with`] the file as written.
fn replace(path: &Path, text: &str) {
    replace_with(path, text, |_| {});
}

/// Until it has run, an engine is named as the settings list it (#407): the
/// build the bridge installed into its data folder by its version, and one
/// picked elsewhere by its file, even in a folder that looks the same.
#[test]
fn an_engine_that_has_not_run_is_named_as_the_settings_list_it() {
    let dir = std::env::temp_dir().join(format!("bridge-listed-{}", std::process::id()));
    let data = dir.join("data");
    let named = |engine: &Path| {
        std::fs::create_dir_all(engine.parent().unwrap()).unwrap();
        std::fs::write(engine, b"").unwrap();
        std::fs::create_dir_all(&data).unwrap();
        let toml = data.join("bridge.toml");
        std::fs::write(&toml, engine_line(engine)).unwrap();
        Engine::following(Arc::new(Watched::new(toml)), Duration::from_secs(3600)).name()
    };
    let installed = data.join("engines/stockfish-19/stockfish-windows-x86-64-universal.exe");
    assert_eq!(named(&installed).as_deref(), Some("Stockfish 19"));
    let elsewhere = dir.join("tools/engines/stockfish-17/stockfish-tuned.exe");
    assert_eq!(named(&elsewhere).as_deref(), Some("stockfish-tuned"));
    // The settings show another path to the same build as an engine of its own.
    #[cfg(unix)]
    {
        let alias = dir.join("tools/picked.exe");
        std::os::unix::fs::symlink(&installed, &alias).unwrap();
        assert_eq!(named(&alias).as_deref(), Some("picked"));
    }
    // One running bridge follows a removal and an install at the same path,
    // however the path is written.
    let toml = data.join("bridge.toml");
    std::fs::write(&toml, engine_line(&data.join("engines/./stockfish-19").join(installed.file_name().unwrap())))
        .unwrap();
    let engine = Engine::following(Arc::new(Watched::new(toml)), Duration::from_secs(3600));
    assert_eq!(engine.name().as_deref(), Some("Stockfish 19"));
    std::fs::remove_file(&installed).unwrap();
    assert_eq!(engine.name().as_deref(), Some("stockfish-windows-x86-64-universal"));
    std::fs::write(&installed, b"").unwrap();
    assert_eq!(engine.name().as_deref(), Some("Stockfish 19"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// What the status says of the engine is of one engine, also when another is
/// chosen while its name is looked up among many (#407).
#[test]
fn the_status_never_mixes_two_engines() {
    let dir = std::env::temp_dir().join(format!("bridge-mixed-{}", std::process::id()));
    let installed = dir.join("engines/stockfish-19");
    std::fs::create_dir_all(&installed).unwrap();
    for i in 0..60 {
        std::fs::write(installed.join(format!("stockfish-{i:02}.exe")), b"").unwrap();
    }
    let toml = dir.join("bridge.toml");
    let choose = |engine: &Path, hash: u32| {
        replace(&toml, &engine_line(engine).replace("engine_hash = 16", &format!("engine_hash = {hash}")));
    };
    let (listed, picked) = (installed.join("stockfish-59.exe"), dir.join("picked.exe"));
    choose(&listed, 16);
    let engine = Engine::following(Arc::new(Watched::new(toml.clone())), Duration::from_secs(3600));
    let done = std::sync::atomic::AtomicBool::new(false);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            for _ in 0..100 {
                choose(&picked, 64);
                engine.is_configured();
                choose(&listed, 16);
                engine.is_configured();
            }
            done.store(true, std::sync::atomic::Ordering::SeqCst);
        });
        while !done.load(std::sync::atomic::Ordering::SeqCst) {
            let chosen = engine.chosen().expect("an engine is always chosen");
            let pair = (chosen.name.as_str(), chosen.hash_mb);
            assert!([("Stockfish 19", 16), ("picked", 64)].contains(&pair), "{pair:?}");
        }
    });
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_engine_follows_bridge_toml() {
    let dir = std::env::temp_dir().join(format!("bridge-follow-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let toml = dir.join("bridge.toml");
    let write = |text: &str| replace(&toml, text);
    write("port = 39581\n");
    let (port, bridge) = start(Engine::following(Arc::new(Watched::new(toml.clone())), Duration::from_millis(50)));
    assert!(!bridge.app.engine.is_configured());
    let first = fake_copy(&dir, "engine-a");
    write(&engine_line(&first));
    assert_eq!(bridge.app.engine.name().as_deref(), Some("engine-a"));
    let mut a = Analysis::open(port, "depth=2");
    assert_eq!(a.rest().last().unwrap(), BEST);

    // Choosing another engine stops the running search by itself: nothing
    // calls the engine between the change and the search's end.
    let mut running = Analysis::open(port, "stream=tab1");
    assert!(running.line().is_some());
    let second = fake_copy(&dir, "engine-b");
    write(&engine_line(&second));
    let ended = running.rest_within(WAIT_LIMIT).expect("the old search ran on");
    assert!(ended.iter().all(|l| l.starts_with(r#"{"info":"#) || l == r#"{"superseded":true}"#), "{ended:?}");
    assert_eq!(bridge.app.engine.name().as_deref(), Some("engine-b"));

    // No engine at all, then a file that no longer parses keeps the engine it named.
    write("port = 39581\n");
    assert!(!bridge.app.engine.is_configured());
    write(&engine_line(&first));
    assert!(bridge.app.engine.is_configured());
    write("engine = \n");
    assert_eq!(bridge.app.engine.name().as_deref(), Some("engine-a"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// An engine told to hold back its answer to the `isready` with this number
/// (`gated`, `tests/fake-uci`), and what waits for it and lets it go on.
struct Gate(PathBuf);

impl Gate {
    fn new(engine: &Path, isready: u32) -> Gate {
        std::fs::write(engine.with_extension("hold"), isready.to_string()).unwrap();
        Gate(engine.to_path_buf())
    }

    fn reached(&self) {
        until("the engine holds its answer back", WAIT_LIMIT, || self.0.with_extension("asked").exists());
    }

    fn open(&self) {
        std::fs::remove_file(self.0.with_extension("hold")).unwrap();
    }

    /// How many `isready` the engine was sent, one at the end of each set-up.
    fn readies(&self) -> u32 {
        std::fs::read_to_string(self.0.with_extension("readies")).unwrap().parse().unwrap()
    }
}

/// An engine replaced while it starts is not used, neither by the analysis
/// nor by the warm-up that started it, though nothing looked at the file
/// meanwhile (#410). Nor is one replaced while it takes its hash table again,
/// which it answers with its next `isready`. Either is sent nothing more, and
/// the one chosen instead does not wait for it.
#[test]
fn an_engine_replaced_while_it_gets_ready_is_not_used() {
    let dir = std::env::temp_dir().join(format!("bridge-replaced-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let toml = dir.join("bridge.toml");
    let chosen = fake_copy(&dir, "engine-c");
    replace(&toml, &engine_line(&chosen));
    let engine = Engine::following(Arc::new(Watched::new(toml.clone())), Duration::from_secs(3600));
    let (port, bridge) = start(engine);
    // The first `isready` is the handshake's, the second the set-up's.
    for isready in [1, 2] {
        let program = fake_copy(&dir, &format!("gated-search-{isready}"));
        let gate = Gate::new(&program, isready);
        replace(&toml, &engine_line(&program));
        std::thread::scope(|scope| {
            let analysis = scope.spawn(|| Analysis::open(port, "depth=1&hash=64").rest());
            gate.reached();
            replace(&toml, &engine_line(&chosen));
            // The chosen one does not wait for it, for a search or a warm-up.
            assert_eq!(Analysis::open(port, "depth=1").rest().last().unwrap(), BEST);
            assert_eq!(warm(port, "hash=32"), (200, r#"{"engine":"ready"}"#.to_string()));
            assert!(!analysis.is_finished(), "the chosen engine waited for the replaced one ({isready})");
            gate.open();
            assert_eq!(analysis.join().unwrap(), Vec::<String>::new(), "the replaced engine searched ({isready})");
            assert_eq!(gate.readies(), isready, "the replaced engine was set up for the analysis");
        });

        let program = fake_copy(&dir, &format!("gated-warm-{isready}"));
        let gate = Gate::new(&program, isready);
        replace(&toml, &engine_line(&program));
        std::thread::scope(|scope| {
            let warmed = scope.spawn(|| warm(port, "hash=64"));
            gate.reached();
            replace(&toml, &engine_line(&chosen));
            assert_eq!(warm(port, "hash=96"), (200, r#"{"engine":"ready"}"#.to_string()));
            gate.open();
            assert_eq!(warmed.join().unwrap(), (200, r#"{"engine":"busy"}"#.to_string()));
            assert_eq!(gate.readies(), isready, "the replaced engine was set up for the warm-up");
        });
        // The older warm-up left alone what the newer one had set.
        assert_eq!(bridge.app.engine.held(), (Some(96), true), "{isready}");
    }
    let program = fake_copy(&dir, "gated-removed");
    let gate = Gate::new(&program, 1);
    replace(&toml, &engine_line(&program));
    std::thread::scope(|scope| {
        let warmed = scope.spawn(|| warm(port, "hash=64"));
        gate.reached();
        replace(&toml, "port = 39581\n");
        gate.open();
        assert_eq!(warmed.join().unwrap().0, 409, "no engine is chosen any more");
    });
    let _ = std::fs::remove_dir_all(&dir);
}

/// An analysis that waits while an engine gives its hash table back does not
/// start it again when it fails at that and was replaced meanwhile (#410).
#[test]
fn a_waiting_analysis_does_not_restart_a_replaced_engine() {
    let dir = std::env::temp_dir().join(format!("bridge-not-restarted-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let toml = dir.join("bridge.toml");
    let program = fake_copy(&dir, "gated-exit");
    replace(&toml, &engine_line(&program));
    // The handshake and the analysis ask first; then the table is given back.
    let gate = Gate::new(&program, 3);
    let engine = Engine::from_config_file(Arc::new(Watched::new(toml.clone())));
    let (port, bridge) = start(engine.resting_after(Duration::from_millis(300)));
    assert_eq!(Analysis::open(port, "depth=1&hash=64").rest().last().unwrap(), BEST);
    gate.reached();
    std::thread::scope(|scope| {
        let waiting = scope.spawn(|| Analysis::open(port, "depth=1&hash=64").rest());
        until("the analysis waits", WAIT_LIMIT, || bridge.app.engine.analyzing(WAIT_LIMIT));
        // Long enough for it to have taken the old engine; the rest holds without it.
        std::thread::sleep(Duration::from_millis(200));
        replace(&toml, "port = 39581\n");
        gate.open();
        waiting.join().unwrap();
    });
    assert_eq!(gate.readies(), 3, "the replaced engine was started again");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Warm-ups that come while one has the engine leave it to that one: each
/// would else wait for a start that fails and then try its own (#410).
#[test]
fn a_warm_up_leaves_the_engine_to_the_one_that_starts_it() {
    let dir = std::env::temp_dir().join(format!("bridge-warm-ups-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let program = fake_copy(&dir, "gated-start");
    let gate = Gate::new(&program, 1);
    let (port, _bridge) = start(Engine::new(EngineConfig::new(program, Some(1), Some(16))));
    std::thread::scope(|scope| {
        let first = scope.spawn(|| warm(port, ""));
        gate.reached();
        for _ in 0..5 {
            assert_eq!(warm(port, ""), (200, r#"{"engine":"busy"}"#.to_string()));
        }
        gate.open();
        assert_eq!(first.join().unwrap(), (200, r#"{"engine":"ready"}"#.to_string()));
    });
    let _ = std::fs::remove_dir_all(&dir);
}

/// A warm-up that comes while the engine gives its hash table back is no less
/// one: it waits for that, and sets the engine (#410).
#[test]
fn a_warm_up_waits_for_the_engine_to_give_its_table_back() {
    let dir = std::env::temp_dir().join(format!("bridge-gives-back-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let program = fake_copy(&dir, "gated-rest");
    // The handshake and the analysis ask first; then the table is given back.
    let gate = Gate::new(&program, 3);
    let config = EngineConfig::new(program, Some(1), Some(64));
    let (port, bridge) = start(Engine::new(config).resting_after(Duration::from_millis(300)));
    assert_eq!(settings_of(&Analysis::open(port, "depth=1").rest()), (1, 64, 2));
    gate.reached();
    std::thread::scope(|scope| {
        let warmed = scope.spawn(|| warm(port, "hash=96"));
        // Long enough for the warm-up to come first; the rest holds without it.
        std::thread::sleep(Duration::from_millis(200));
        gate.open();
        assert_eq!(warmed.join().unwrap(), (200, r#"{"engine":"ready"}"#.to_string()));
    });
    until("the table is given back again", WAIT_LIMIT, || bridge.app.engine.held() == (Some(16), true));
    // Given back, set by the warm-up, given back, set by this analysis: 2 + 4.
    assert_eq!(settings_of(&Analysis::open(port, "depth=1").rest()), (1, 64, 6));
    let _ = std::fs::remove_dir_all(&dir);
}

/// An idle engine that never gives its table back keeps no request for long:
/// one warm-up waits for it, any other leaves at once, and all of them leave,
/// with the analyses, once another engine is chosen or a newer analysis asked
/// for (#410).
#[test]
fn an_engine_stuck_at_rest_keeps_no_request() {
    let dir = std::env::temp_dir().join(format!("bridge-stuck-at-rest-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let toml = dir.join("bridge.toml");
    let (program, chosen) = (fake_copy(&dir, "gated-stuck"), fake_copy(&dir, "engine-c"));
    replace(&toml, &engine_line(&program));
    // The handshake and the analysis ask first; then the table is given back.
    let gate = Gate::new(&program, 3);
    let engine = Engine::from_config_file(Arc::new(Watched::new(toml.clone())));
    let (port, _bridge) = start(engine.resting_after(Duration::from_millis(300)));
    assert_eq!(Analysis::open(port, "depth=1&hash=64").rest().last().unwrap(), BEST);
    gate.reached();
    let busy = (200, r#"{"engine":"busy"}"#.to_string());
    std::thread::scope(|scope| {
        let warms: Vec<_> = (0..6).map(|_| scope.spawn(|| warm(port, "hash=96"))).collect();
        until("all but one warm-up left", WAIT_LIMIT, || warms.iter().filter(|w| w.is_finished()).count() >= 5);
        assert!(!warms.iter().all(|w| w.is_finished()), "no warm-up waited for the engine");
        // An analysis comes first: the last warm-up leaves the engine to it.
        let older = scope.spawn(|| Analysis::open(port, "depth=1&hash=64").rest());
        for warmed in warms {
            assert_eq!(warmed.join().unwrap(), busy);
        }
        // A newer one, of the same view, ends the wait of the older.
        let newer = scope.spawn(|| Analysis::open(port, "depth=1&hash=64").rest());
        until("one of the analyses left", WAIT_LIMIT, || older.is_finished() || newer.is_finished());
        // The chosen engine serves everybody, and nobody waits for the old one.
        replace(&toml, &engine_line(&chosen));
        assert_eq!(warm(port, "hash=80"), (200, r#"{"engine":"ready"}"#.to_string()));
        for analysis in [older, newer] {
            assert_eq!(analysis.join().unwrap(), Vec::<String>::new());
        }
    });
    assert_eq!(gate.readies(), 3, "the engine was used while it gave its table back");
    gate.open();
    let _ = std::fs::remove_dir_all(&dir);
}

/// An analysis whose client left while the engine gives its table back leaves
/// too: it neither fills the table again nor starts an engine that failed at
/// that (#410).
#[test]
fn an_analysis_whose_client_left_does_not_wake_the_engine() {
    let dir = std::env::temp_dir().join(format!("bridge-client-left-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for (name, held) in [("gated-left", (Some(16), true)), ("gated-exit", (None, false))] {
        let program = fake_copy(&dir, name);
        // The handshake and the analysis ask first; then the table is given back.
        let gate = Gate::new(&program, 3);
        let config = EngineConfig::new(program, Some(1), Some(64));
        let (port, bridge) = start(Engine::new(config).resting_after(Duration::from_millis(300)));
        assert_eq!(Analysis::open(port, "depth=1").rest().last().unwrap(), BEST);
        gate.reached();
        let waiting = Analysis::open(port, "hash=512&newgame=1&moves=d2d4");
        until("the analysis waits", WAIT_LIMIT, || bridge.app.engine.analyzing(WAIT_LIMIT));
        drop(waiting);
        until("the analysis leaves", WAIT_LIMIT, || !bridge.app.engine.analyzing(WAIT_LIMIT));
        gate.open();
        until("the engine is done with its table", WAIT_LIMIT, || bridge.app.engine.held() == held);
        assert_eq!(gate.readies(), 3, "the engine was used for a client that left ({name})");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// The database list and the engine read `bridge.toml` alike (#70), through
/// the one reader of it a start gives both (#175): a file that cannot be
/// parsed keeps the databases and the engine read before, and the next good
/// file sets both, whichever of them reads it.
#[test]
fn a_broken_file_keeps_the_databases_and_the_engine() {
    let dir = std::env::temp_dir().join(format!("bridge-broken-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let toml = dir.join("bridge.toml");
    let (first, second) = (fake_copy(&dir, "engine-c"), fake_copy(&dir, "engine-d"));
    let file = |engine: &std::path::Path, database: &str| {
        format!("{}databases = ['{}']\n", engine_line(engine), dir.join(database).display())
    };
    // Each text replaces the file whole, as a person's editor may.
    replace(&toml, &file(&first, "Old.2cbh"));
    let watched = Arc::new(Watched::new(toml.clone()));
    let catalog = Catalog::with_sources(
        Sources { config: Some(Arc::clone(&watched)), ..Sources::default() },
        Arc::new(bridge::fetch::System),
    );
    let engine = Engine::following(watched, Duration::from_secs(3600));
    let names = || catalog.entries().iter().filter(|e| e.listed()).map(|e| e.name.clone()).collect::<Vec<_>>();
    assert_eq!(names(), ["Old"]);
    assert_eq!(engine.name().as_deref(), Some("engine-c"));

    replace(&toml, &format!("{}databases = [unquoted, and more]\n", engine_line(&second)));
    assert_eq!(names(), ["Old"], "a broken file keeps the databases");
    assert_eq!(engine.name().as_deref(), Some("engine-c"), "and the engine");

    replace(&toml, &file(&second, "New database.2cbh"));
    assert_eq!(names(), ["New database"]);
    assert_eq!(engine.name().as_deref(), Some("engine-d"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// A read that fails is tried again even when the file did not change, and a
/// pipe in the file's place is never read, so nothing waits on it.
#[cfg(unix)]
#[test]
fn a_failed_read_is_tried_again_and_a_pipe_is_never_read() {
    use std::os::unix::fs::PermissionsExt;
    use std::sync::mpsc;
    let mode = |p: &Path, m: u32| std::fs::set_permissions(p, std::fs::Permissions::from_mode(m)).unwrap();
    let dir = std::env::temp_dir().join(format!("bridge-reread-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let toml = dir.join("bridge.toml");
    let first = fake_copy(&dir, "engine-a");
    let second = fake_copy(&dir, "engine-b");
    std::fs::write(&toml, engine_line(&first)).unwrap();
    let engine = Engine::following(Arc::new(Watched::new(toml.clone())), Duration::from_secs(3600));
    assert_eq!(engine.name().as_deref(), Some("engine-a"));
    // Unreadable from the moment it is in place.
    replace_with(&toml, &engine_line(&second), |part| mode(part, 0o000));
    // Skipped when the tests run as root, who reads the file anyway.
    if std::fs::read(&toml).is_err() {
        assert_eq!(engine.name().as_deref(), Some("engine-a"));
    }
    mode(&toml, 0o644);
    assert_eq!(engine.name().as_deref(), Some("engine-b"));

    let pipe = dir.join("pipe");
    assert!(std::process::Command::new("mkfifo").arg(&pipe).status().unwrap().success());
    std::fs::rename(&pipe, &toml).unwrap();
    // A read of the pipe would wait for a writer for ever: the name comes on
    // another thread, which the test gives up on at a deadline.
    let (tx, rx) = mpsc::channel();
    let asking = engine.clone();
    std::thread::spawn(move || tx.send(asking.name()));
    let name = rx.recv_timeout(WAIT_LIMIT).expect("the pipe was read");
    assert_eq!(name.as_deref(), Some("engine-b"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_probe_accepts_only_a_uci_engine() {
    // A handshake of the patience: a loaded machine can take longer than
    // `engine::HANDSHAKE` to start the fake engine, and the test is not about it.
    let probe = |program: &Path| engine::probe_within(program, WAIT_LIMIT);
    assert_eq!(probe(env!("CARGO_BIN_EXE_fake-uci").as_ref()).as_deref(), Ok("Fake UCI 1.0"));
    let dir = std::env::temp_dir().join(format!("bridge-probe-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let text = dir.join("notes.txt");
    std::fs::write(&text, "not an engine").unwrap();
    assert!(probe(&text).is_err());
    assert!(probe(&dir.join("missing.exe")).is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

/// `GET /v1/engine/warm?{query}`: the status and the body.
fn warm(port: u16, query: &str) -> (u16, String) {
    let r = get_reply(port, &format!("/v1/engine/warm?{query}"));
    (r.status, r.body)
}

/// A warm-up starts the engine with the threads and hash asked for (#110), so
/// that an analysis asking for the same sends neither and only searches.
#[test]
fn a_warm_up_starts_the_engine_set_as_the_next_analysis_asks() {
    let (port, bridge) = start(Engine::new(fake()));
    assert!(!bridge.app.engine.is_running());
    assert_eq!(warm(port, "threads=1&hash=64"), (200, r#"{"engine":"ready"}"#.to_string()));
    assert!(bridge.app.engine.is_running());
    // The handshake set Threads and Hash, and the warm-up Hash 64: three. An
    // analysis with the configured 16 MB must set Hash back: four.
    let mut a = Analysis::open(port, "depth=2");
    assert_eq!(a.status, 200);
    assert_eq!(settings_of(&a.rest()), (1, 16, 4), "the warm-up had set the hash");
    // Warmed to 64 MB again, an analysis asking for 64 MB sends nothing.
    assert_eq!(warm(port, "threads=1&hash=64").0, 200);
    let mut a = Analysis::open(port, "depth=2&threads=1&hash=64");
    assert_eq!(settings_of(&a.rest()), (1, 64, 5), "the analysis sent neither option");
}

#[test]
fn a_warm_up_leaves_a_running_analysis_alone() {
    let (port, _bridge) = start(Engine::new(fake()));
    // Without a limit: one ends before the warm-up on a loaded machine.
    let mut a = Analysis::open(port, "stream=tab1");
    assert!(a.line().is_some(), "the analysis runs");
    assert_eq!(warm(port, "hash=64"), (200, r#"{"engine":"busy"}"#.to_string()));
    let after: Vec<String> = (0..10).map(|_| a.line().expect("the analysis goes on")).collect();
    assert_eq!(settings_of(&after), (1, 16, 2), "and keeps its hash");
}

#[test]
fn a_warm_up_refuses_bad_input_and_a_missing_engine() {
    let (port, bridge) = start(Engine::new(fake()));
    for (query, parameter) in
        [("threads=0", "threads"), ("threads=x", "threads"), ("hash=15", "hash"), ("hash=x", "hash")]
    {
        let (status, body) = warm(port, query);
        assert_eq!(status, 400, "{query}");
        assert!(body.contains(parameter), "{query}: {body}");
    }
    assert!(!bridge.app.engine.is_running(), "a refused warm-up starts nothing");
    let (port, _bridge) = start(Engine::none());
    let (status, body) = warm(port, "");
    assert_eq!(status, 409);
    assert!(body.contains("no_engine"), "{body}");
}

/// An engine that cannot be started answers a warm-up `502 engine_failed`,
/// under the reason phrase of 502 (#173).
#[test]
fn a_warm_up_of_an_engine_that_cannot_start_is_a_bad_gateway() {
    let missing = std::env::temp_dir().join(format!(
        "bridge-no-such-engine-{}{}",
        std::process::id(),
        std::env::consts::EXE_SUFFIX
    ));
    let _ = std::fs::remove_file(&missing);
    let (port, bridge) = start(Engine::new(EngineConfig::new(missing, Some(1), Some(16))));
    let out = exchange(port, &request(port, "/v1/engine/warm")).unwrap();
    let (head, body) = out.split_once("\r\n\r\n").unwrap();
    assert!(head.starts_with("HTTP/1.1 502 Bad Gateway\r\n"), "{head}");
    let error = member(body, "error");
    assert!(has_members(error, r#""code":"engine_failed""#) && member(error, "message").starts_with('"'), "{body}");
    assert!(!bridge.app.engine.is_running());
}
