//! The event loop's watchdog (#332, `crate::busy`): a thread asks the event
//! loop for a beat every [`BEAT`]. When none has come for `busy::STALL`, it
//! logs and reports what the event loop was running (#333), and once the
//! beats come back, how long the stall lasted.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tauri::AppHandle;

use super::reporting;
use crate::busy::{self, BUSY, Event, Watch};
use crate::reports::{Kind, Report};
use bridge::sync::lock;

/// How often the event loop is asked for a beat.
const BEAT: Duration = Duration::from_secs(5);

/// Only an actual event-loop reply sets this timestamp.
static LAST_REPLY: Mutex<Option<Instant>> = Mutex::new(None);

pub fn heartbeat_age(now: Instant) -> Option<Duration> {
    lock(&LAST_REPLY).map(|beat| now.saturating_duration_since(beat))
}

pub fn start(app: &AppHandle) {
    let app = app.clone();
    let spawned = std::thread::Builder::new().name("event-loop-watch".into()).spawn(move || {
        let start = Instant::now();
        let asked = Arc::new(AtomicBool::new(false));
        let mut watch = Watch::default();
        loop {
            // One beat asked at a time: a stalled event loop does not pile them up.
            if !asked.swap(true, Ordering::AcqRel) {
                let answered = asked.clone();
                let posted = app.run_on_main_thread(move || {
                    *lock(&LAST_REPLY) = Some(Instant::now());
                    answered.store(false, Ordering::Release);
                });
                // The event loop has ended: the app is exiting.
                if posted.is_err() {
                    return;
                }
            }
            std::thread::sleep(BEAT);
            let (beat, now) = (lock(&LAST_REPLY).unwrap_or(start), Instant::now());
            match watch.check(beat, now) {
                Some(Event::Stopped { silent }) => {
                    let running = BUSY.current();
                    let what = running.as_ref().map_or_else(|| "none".to_string(), |(what, _)| what.clone());
                    let line = busy::stopped_line(silent, running, now);
                    bridge::log!("{line}");
                    // Reported from this thread: the event loop is what failed (#333).
                    let tags = vec![("busy", what.clone())];
                    reporting::file(Report {
                        flyout_timing: None,
                        kind: Kind::Stall,
                        message: line,
                        tags,
                        fingerprint: what,
                    });
                }
                Some(Event::Answered { after }) => {
                    bridge::log!("the event loop answered again after {} s", after.as_secs());
                }
                None => {}
            }
        }
    });
    if let Err(e) = spawned {
        bridge::fault!("the event loop is not watched: {e}");
    }
}
