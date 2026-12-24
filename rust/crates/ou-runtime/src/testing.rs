//! What a process prints to its log, for a test that reads it as an operator does
//! (`ou_runtime::testing`).

use crate::log_lines::LogLines;
use parking_lot::Mutex;
use std::io;
use std::sync::Arc;
use tracing::level_filters::LevelFilter;
use tracing::subscriber::DefaultGuard;
use tracing_subscriber::fmt::writer::BoxMakeWriter;
use tracing_subscriber::layer::SubscriberExt as _;
use tracing_subscriber::{Layer as _, Registry};

/// What this thread prints while [`PrintedLog::listen`]'s guard lives: the lines at INFO and
/// worse, as a server whose `LOG_LEVEL` is not set.
#[derive(Debug, Clone, Default)]
pub struct PrintedLog(Arc<Mutex<Vec<u8>>>);

impl PrintedLog {
    /// Listens on this thread until the guard is dropped. The lines are text or, with the name
    /// of a process, its JSON.
    #[must_use = "it listens until this is dropped"]
    pub fn listen(&self, json_service: Option<&'static str>) -> DefaultGuard {
        let printed = self.clone();
        let writer = BoxMakeWriter::new(move || printed.clone());
        let lines = LogLines::new(writer, json_service, None).with_filter(LevelFilter::INFO);
        tracing::subscriber::set_default(Registry::default().with(lines))
    }

    /// The lines printed so far.
    pub fn lines(&self) -> Vec<String> {
        String::from_utf8_lossy(&self.0.lock())
            .lines()
            .map(str::to_string)
            .collect()
    }
}

impl io::Write for PrintedLog {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.lock().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
