//! What a program does when its own code panics, the one error it does not handle.
//!
//! **A server keeps running** ([`keep_running`]). The panic ends the work it interrupted and
//! nothing else, as an error thrown in an async function did in Node's server
//! (`ProcessFaults.ts`, #12922): a request is answered 500 ([`crate::requests`]), a queue job
//! or scheduled run fails and is tried again as any failed one is ([`caught`]), a connection
//! closes. One request can therefore never take down what every other one uses.
//!
//! The tasks a server cannot do without ([`essential`]: the loops that take jobs, write what
//! was ingested, hear of changes) are the exception. A server that went on without one would
//! look healthy and do less than it should, so it finishes what it can and exits with code 1
//! ([`stopping`]), and Docker or Kubernetes starts it again: Node's answer to an uncaught
//! exception.
//!
//! **Every other program** (the agents, the probe, the Runner) stops at once
//! ([`stop_on_panic`]), and its supervisor starts it again.

use crate::app_metrics::health::{self, FaultClass};
use chrono::{DateTime, Utc};
use parking_lot::Mutex;
use std::any::Any;
use std::fmt;
use std::future::Future;
use std::panic::{self, AssertUnwindSafe};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Once};
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::sync::watch;

/// How long a server that lost an essential task takes to finish what it can
/// (`FAULT_EXIT_DEADLINE_MS`).
pub const FAULT_EXIT_DEADLINE: Duration = Duration::from_secs(10);

/// How long past that deadline it may still be running before it ends at once
/// (`FAULT_EXIT_OVERDUE_MS`).
const FAULT_EXIT_OVERDUE: Duration = Duration::from_secs(5);

/// Whether this process keeps running after a panic.
static KEEPS_RUNNING: AtomicBool = AtomicBool::new(false);

/// What the process counts of its panics.
static COUNTS: Mutex<FaultCounts> = parking_lot::const_mutex(FaultCounts {
    kept_running: 0,
    last_at: None,
});

/// Why the process stops, once an essential task panicked.
static STOPPING: LazyLock<watch::Sender<Option<String>>> = LazyLock::new(|| watch::channel(None).0);

/// The panics a server went on after, since it started: for the support bundle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FaultCounts {
    /// How many.
    pub kept_running: u64,
    /// When the last one was.
    pub last_at: Option<DateTime<Utc>>,
}

/// The panics this process went on after.
pub fn fault_counts() -> FaultCounts {
    *COUNTS.lock()
}

/// Makes a panic anywhere in this process end it at once, by `SIGABRT`, once its message is
/// written to standard error: the first thing a program does ([`crate::start_program`]). Its
/// supervisor starts it again. A server then calls [`keep_running`].
pub fn stop_on_panic() {
    static INSTALLED: Once = Once::new();
    INSTALLED.call_once(|| {
        let write = panic::take_hook();
        panic::set_hook(Box::new(move |info| {
            write(info);
            if !KEEPS_RUNNING.load(Ordering::SeqCst) {
                std::process::abort();
            }
            let said = said_by(info.payload());
            let at = info.location().map_or_else(
                || "a place it does not say".to_string(),
                ToString::to_string,
            );
            note(said, at);
        }));
    });
}

/// Makes this process, a server, go on after a panic: what panicked ends, and the panic is
/// logged and counted.
pub fn keep_running() {
    KEEPS_RUNNING.store(true, Ordering::SeqCst);
}

/// Counts and logs a panic the process goes on after. From a thread of its own: the one that
/// panicked may hold a lock the log or the metrics need.
fn note(said: String, at: String) {
    let noted = std::thread::Builder::new()
        .name("panic-noted".to_string())
        .spawn(move || {
            {
                let mut counts = COUNTS.lock();
                counts.kept_running += 1;
                counts.last_at = Some(Utc::now());
            }
            health::record_fault(FaultClass::CodeFault, "Panic");
            tracing::error!(
                "An error in OneUptime's code ended what the server was doing, and the server \
                 keeps running. Please report it: panicked at {at}: {said}"
            );
        });
    if let Err(err) = noted {
        eprintln!("The panic above could not be counted: {err}");
    }
}

/// What a panic's payload says.
fn said_by(payload: &(dyn Any + Send)) -> String {
    payload
        .downcast_ref::<&str>()
        .map(ToString::to_string)
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "it does not say why".to_string())
}

/// A panic that ended some work and nothing else, by what it said.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Panicked(String);

impl Panicked {
    /// The panic whose `payload` was caught.
    pub(crate) fn from_payload(payload: &(dyn Any + Send)) -> Self {
        Self(said_by(payload))
    }
}

impl fmt::Display for Panicked {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "an error in OneUptime's code: {}", self.0)
    }
}

impl std::error::Error for Panicked {}

/// A future whose panic is its result.
struct Caught<F>(Pin<Box<F>>);

impl<F: Future> Future for Caught<F> {
    type Output = std::thread::Result<F::Output>;

    fn poll(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Self::Output> {
        // What the work shares with others may be left as the panic found it, as an error
        // thrown half-way through left it in Node. The work itself is never polled again.
        match panic::catch_unwind(AssertUnwindSafe(|| self.0.as_mut().poll(context))) {
            Ok(Poll::Pending) => Poll::Pending,
            Ok(Poll::Ready(output)) => Poll::Ready(Ok(output)),
            Err(payload) => Poll::Ready(Err(payload)),
        }
    }
}

/// Runs `work`, whose panic is an error of its own and ends nothing else.
pub async fn caught<F: Future>(work: F) -> Result<F::Output, Panicked> {
    Caught(Box::pin(work))
        .await
        .map_err(|payload| Panicked::from_payload(payload.as_ref()))
}

/// Runs `task`, called `name` in the logs, which the server cannot do without: when it
/// panics, the server stops ([`stopping`]).
pub async fn essential<F: Future>(name: &'static str, task: F) -> F::Output {
    match Caught(Box::pin(task)).await {
        Ok(output) => output,
        Err(payload) => {
            let said = said_by(payload.as_ref());
            let first = STOPPING.send_if_modified(|reason| {
                let is_first = reason.is_none();
                if is_first {
                    *reason = Some(format!(
                        "{name} ended on an error in OneUptime's code, and the server cannot do \
                         without it: {said}"
                    ));
                }
                is_first
            });
            if first {
                tracing::error!(
                    "{name} ended on an error in OneUptime's code: {said}. The server cannot do \
                     without it: it exits with code 1, so Docker or Kubernetes starts it again, \
                     after up to {} s finishing its work and saving its data.",
                    FAULT_EXIT_DEADLINE.as_secs()
                );
            }
            panic::resume_unwind(payload)
        }
    }
}

/// Resolves once an [`essential`] task panicked, with why the server stops.
pub async fn stopping() -> String {
    let mut stopping = STOPPING.subscribe();
    loop {
        if let Some(reason) = stopping.borrow_and_update().clone() {
            return reason;
        }
        if stopping.changed().await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

/// Whether an [`essential`] task panicked, so the server stops.
pub fn is_stopping() -> bool {
    STOPPING.borrow().is_some()
}

/// Ends the process with code 1 if it is still running when its last
/// [`FAULT_EXIT_DEADLINE`] is [`FAULT_EXIT_OVERDUE`] past, however stuck its tasks are.
pub fn exit_when_overdue() {
    let overdue = FAULT_EXIT_DEADLINE + FAULT_EXIT_OVERDUE;
    let watching = std::thread::Builder::new()
        .name("exit-when-overdue".to_string())
        .spawn(move || {
            std::thread::sleep(overdue);
            eprintln!(
                "The server did not stop within {} s of an error in its code. Exiting now.",
                overdue.as_secs()
            );
            std::process::exit(1);
        });
    if let Err(err) = watching {
        tracing::error!("Nothing ends the server if it takes too long to stop: {err}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// Panics, saying `payload` (without the linted `panic!` macro).
    fn panics(payload: impl Any + Send) {
        panic::resume_unwind(Box::new(payload))
    }

    #[tokio::test]
    async fn caught_work_gives_its_result_or_what_its_panic_said() {
        assert_eq!(caught(async { 7 }).await, Ok(7));
        // Also after it waited: the panic is in a later poll than the first.
        let said = |payload: Box<dyn Any + Send>| async move {
            tokio::task::yield_now().await;
            panic::resume_unwind(payload)
        };
        for (payload, words) in [
            (Box::new("in place") as Box<dyn Any + Send>, "in place"),
            (Box::new("made up".to_string()), "made up"),
            (Box::new(7_u8), "it does not say why"),
        ] {
            let caught: Result<(), Panicked> = caught(said(payload)).await;
            assert_eq!(caught, Err(Panicked(words.to_string())));
        }
        assert_eq!(
            Panicked("no".to_string()).to_string(),
            "an error in OneUptime's code: no"
        );
    }

    #[tokio::test]
    async fn an_essential_tasks_panic_stops_the_server_and_nothing_else_does() -> TestResult {
        assert_eq!(essential("The counter", async { 7 }).await, 7);
        let stops = tokio::spawn(stopping());
        assert!(tokio::spawn(async { panics("a request's") }).await.is_err());
        tokio::task::yield_now().await;
        assert!(!stops.is_finished());
        assert!(!is_stopping());

        // Whoever waits for the task still hears that it panicked.
        let task = tokio::spawn(essential("The queue Workflow", async {
            panics("no such column")
        }));
        assert!(task.await.is_err_and(|err| err.is_panic()));
        let why = tokio::time::timeout(Duration::from_secs(5), stops).await??;
        assert_eq!(
            why,
            "The queue Workflow ended on an error in OneUptime's code, and the server cannot do \
             without it: no such column"
        );

        // The first is why; a later one changes nothing.
        let later = tokio::spawn(essential("The cache", async { panics("later") }));
        assert!(later.await.is_err());
        assert_eq!(stopping().await, why);
        assert!(is_stopping());
        Ok(())
    }

    /// The panics this file is about reach their handlers only where they unwind: a release
    /// profile set to abort would end the server on each.
    #[test]
    fn release_builds_unwind() -> TestResult {
        let repository = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
        for manifest in ["rust/Cargo.toml", "ee/Rust/Cargo.toml"] {
            let manifest = std::fs::read_to_string(repository.join(manifest))?;
            let release = manifest
                .split("[profile.release]")
                .nth(1)
                .ok_or("no release profile")?;
            assert!(release.contains("\npanic = \"unwind\"\n"), "{release}");
        }
        Ok(())
    }
}
