//! What a test asks of PostgreSQL, statement by statement, as sqlx tells of each.

use parking_lot::Mutex;
use std::fmt;
use std::sync::Arc;
use tracing::field::{Field, Visit};
use tracing::subscriber::DefaultGuard;
use tracing_subscriber::layer::{Context, SubscriberExt};
use tracing_subscriber::Layer;

/// The statements that read or wrote a table since somebody last asked for them.
#[derive(Clone, Default)]
pub struct Statements(Arc<Mutex<Vec<String>>>);

struct Text(String);

impl Visit for Text {
    fn record_debug(&mut self, _: &Field, value: &dyn fmt::Debug) {
        self.0.push_str(&format!("{value:?}"));
    }

    fn record_str(&mut self, _: &Field, value: &str) {
        self.0.push_str(value);
    }
}

impl<S: tracing::Subscriber> Layer<S> for Statements {
    fn on_event(&self, event: &tracing::Event<'_>, _: Context<'_, S>) {
        if event.metadata().target() == "sqlx::query" {
            let mut text = Text(String::new());
            event.record(&mut text);
            if text.0.contains(" \"") {
                self.0.lock().push(text.0);
            }
        }
    }
}

impl Statements {
    /// Hears of every statement of the test's own thread until the guard goes.
    pub fn listen() -> (Self, DefaultGuard) {
        let statements = Self::default();
        let subscriber = tracing_subscriber::registry().with(statements.clone());
        (statements, tracing::subscriber::set_default(subscriber))
    }

    /// How many there were since this was last asked, and how many of them name `table`.
    pub fn since(&self, table: &str) -> (usize, usize) {
        let statements = std::mem::take(&mut *self.0.lock());
        let table = format!("\"{table}\"");
        let of_table = statements.iter().filter(|text| text.contains(&table));
        (statements.len(), of_table.count())
    }
}
