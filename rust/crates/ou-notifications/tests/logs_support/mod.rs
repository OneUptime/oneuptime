//! What the code under test logs, read back by a test that says what it logs.
//!
//! `tracing` hands its events to `log` while no `tracing` subscriber is set (its `log`
//! feature is on in this workspace), and only that path computes what a multi-line event
//! writes, which coverage counts. A process has one logger: every line from every thread
//! is kept once a test starts capturing.

use parking_lot::Mutex;

static LOGGED: Mutex<Vec<String>> = Mutex::new(Vec::new());

struct CaptureLogger;

impl log::Log for CaptureLogger {
    fn enabled(&self, _: &log::Metadata<'_>) -> bool {
        true
    }

    fn log(&self, record: &log::Record<'_>) {
        let line = format!("{} {}", record.level(), record.args());
        eprintln!("{line}");
        LOGGED.lock().push(line);
    }

    fn flush(&self) {}
}

static CAPTURE_LOGGER: CaptureLogger = CaptureLogger;

/// The lines logged in this test process.
#[derive(Debug, Clone, Copy)]
pub struct Logs;

impl Logs {
    /// Every line from now on.
    pub fn capture() -> Self {
        let _ = log::set_logger(&CAPTURE_LOGGER);
        log::set_max_level(log::LevelFilter::Trace);
        Self
    }

    /// The lines logged so far: each its level, a space, then its text.
    pub fn lines(&self) -> Vec<String> {
        LOGGED.lock().clone()
    }
}
