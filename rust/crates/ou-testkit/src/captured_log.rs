//! What the code under test writes to the log, for a test that reads it.

use std::fmt::{Debug, Write as _};
use std::sync::{Arc, Mutex, PoisonError};
use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::subscriber::DefaultGuard;
use tracing::{Event, Metadata, Subscriber};

/// The lines this thread writes to the log while [`CapturedLog::listen`]'s guard lives, each as
/// `LEVEL message name=value ...`.
#[derive(Debug, Clone, Default)]
pub struct CapturedLog {
    lines: Arc<Mutex<Vec<String>>>,
}

impl CapturedLog {
    /// Listens on this thread until the guard is dropped.
    #[must_use = "it listens until this is dropped"]
    pub fn listen(&self) -> DefaultGuard {
        tracing::subscriber::set_default(self.clone())
    }

    /// The lines written so far.
    pub fn lines(&self) -> Vec<String> {
        self.lines
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

#[derive(Default)]
struct Line {
    message: String,
    fields: String,
}

impl Visit for Line {
    fn record_debug(&mut self, field: &Field, value: &dyn Debug) {
        let written = if field.name() == "message" {
            write!(self.message, "{value:?}")
        } else {
            write!(self.fields, " {}={value:?}", field.name())
        };
        debug_assert!(written.is_ok(), "writing to a String cannot fail");
    }
}

impl Subscriber for CapturedLog {
    fn enabled(&self, _: &Metadata<'_>) -> bool {
        true
    }

    fn new_span(&self, _: &Attributes<'_>) -> Id {
        Id::from_u64(1)
    }

    fn record(&self, _: &Id, _: &Record<'_>) {}

    fn record_follows_from(&self, _: &Id, _: &Id) {}

    fn event(&self, event: &Event<'_>) {
        let mut line = Line::default();
        event.record(&mut line);
        let Line { message, fields } = line;
        self.lines
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(format!("{} {message}{fields}", event.metadata().level()));
    }

    fn enter(&self, _: &Id) {}

    fn exit(&self, _: &Id) {}
}

#[cfg(test)]
mod tests {
    use super::CapturedLog;

    #[test]
    fn it_keeps_what_is_written_while_it_listens() {
        let log = CapturedLog::default();
        tracing::warn!("before");
        {
            let _listening = log.listen();
            let _span = tracing::info_span!("work", id = 1).entered();
            tracing::warn!(
                key = "HOST",
                tries = 2,
                "The host {} does not answer.",
                "db"
            );
        }
        tracing::warn!("after");
        assert_eq!(
            log.lines(),
            ["WARN The host db does not answer. key=\"HOST\" tries=2"]
        );
    }
}
