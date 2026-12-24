//! What the code under test logs, for the tests that say what it logs.

use parking_lot::Mutex;
use std::future::Future;
use std::sync::Arc;
use tracing::instrument::WithSubscriber;
use tracing_subscriber::EnvFilter;

type AnyError = Box<dyn std::error::Error + Send + Sync>;

/// What `work` returns, and what `module` logs while it runs, one line for each event, as a
/// plain subscriber writes it. Only that module's own events: what the database driver says of a
/// slow statement on a busy machine is no line of theirs.
pub async fn logged_while<T>(
    module: &str,
    work: impl Future<Output = T>,
) -> Result<(T, Vec<String>), AnyError> {
    #[derive(Clone, Default)]
    struct Lines(Arc<Mutex<Vec<u8>>>);
    impl std::io::Write for Lines {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let lines = Lines::default();
    let writer = lines.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(move || writer.clone())
        .with_ansi(false)
        .without_time()
        .with_target(false)
        .with_env_filter(EnvFilter::new(format!("{module}=trace")))
        .finish();
    let returned = work.with_subscriber(subscriber).await;
    let text = String::from_utf8(lines.0.lock().clone())?;
    Ok((returned, text.lines().map(str::to_string).collect()))
}
