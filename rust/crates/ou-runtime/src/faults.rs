//! What a program does when its own code panics, the one error it does not handle.
//!
//! **A server keeps running** ([`keep_running`]), and so does a **probe**
//! ([`keep_running_as`]). The panic ends the work it interrupted and nothing else, as an error
//! thrown in an async function did in Node's server (`ProcessFaults.ts`, #12922): a request is
//! answered 500 ([`crate::requests`]), a queue job or scheduled run fails and is tried again as
//! any failed one is ([`caught`]), a monitor's check fails and says whose answer the probe could
//! not read, a connection closes. One request can therefore never take down what every other one
//! uses, nor one monitor the checks of all.
//!
//! The tasks it cannot do without ([`essential`]: the loops that take jobs, write what was
//! ingested, hear of changes, hand out checks) are the exception. A program that went on
//! without one would look healthy and do less than it should, so it finishes what it can and
//! exits with code 1 ([`stopping`]), and Docker or Kubernetes starts it again: Node's answer to
//! an uncaught exception.
//!
//! **Every other program** (the agents, the Runner) stops at once ([`stop_on_panic`]), and its
//! supervisor starts it again.

use crate::app_metrics::health::{self, FaultClass};
use crate::hidden_values::without_values_kept_out;
use crate::{printing, LogStream};
use chrono::{DateTime, Utc};
use ou_log_redaction::redact_log_string;
use parking_lot::Mutex;
use std::any::Any;
use std::backtrace::{Backtrace, BacktraceStatus};
use std::cell::Cell;
use std::fmt;
use std::future::Future;
use std::panic::{self, AssertUnwindSafe};
use std::pin::Pin;
use std::sync::{LazyLock, Once, OnceLock};
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::sync::watch;
use tokio::task::JoinError;

/// How long a program that lost an essential task takes to finish what it can
/// (`FAULT_EXIT_DEADLINE_MS`).
pub const FAULT_EXIT_DEADLINE: Duration = Duration::from_secs(10);

/// How long past that deadline it may still be running before it ends at once
/// (`FAULT_EXIT_OVERDUE_MS`).
const FAULT_EXIT_OVERDUE: Duration = Duration::from_secs(5);

/// What a run of a security playbook, a workflow or a runbook says of its step, or of itself,
/// that ended on a panic. What the panic said is the log's.
pub const ENDED_ON_OWN_FAULT: &str =
    "An error in OneUptime's own code ended it. The server's log says which.";

/// What this process is ("server"), once it keeps running after a panic.
static KEEPS_RUNNING_AS: OnceLock<&'static str> = OnceLock::new();

/// What the process counts of its panics.
static COUNTS: Mutex<FaultCounts> = parking_lot::const_mutex(FaultCounts {
    kept_running: 0,
    last_at: None,
});

thread_local! {
    /// The place in the code of this thread's last panic, for what catches it.
    static PANICKED_AT: Cell<Option<String>> = const { Cell::new(None) };
}

/// Why the process stops, once an essential task panicked.
static STOPPING: LazyLock<watch::Sender<Option<String>>> = LazyLock::new(|| watch::channel(None).0);

/// The panics this process went on after, since it started: for the support bundle.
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
/// written to standard error: the first thing a program that runs on does. Its supervisor
/// starts it again. A server then calls [`keep_running`], a probe [`keep_running_as`].
pub fn stop_on_panic() {
    static INSTALLED: Once = Once::new();
    INSTALLED.call_once(|| {
        let write = panic::take_hook();
        panic::set_hook(Box::new(move |info| {
            let said = said_by(info.payload());
            let at = info.location().map(ToString::to_string);
            let place = at.clone();
            let place = place.unwrap_or_else(|| "a place it does not say".to_string());
            // Now: what they are kept out for may be over when the panic is logged.
            let hidden = without_values_kept_out(&said);
            let shown = redact_log_string(hidden.as_ref().unwrap_or(&said));
            let program = KEEPS_RUNNING_AS.get().copied();
            if shown == said && !printing::has_thread() {
                write(info);
            } else {
                // `write` would print the credential in it, and wait for whoever reads it.
                let print = match program {
                    Some(_) => printing::print,
                    None => printing::print_last,
                };
                print(LogStream::Stderr, &as_printed(&place, &shown));
            }
            let Some(program) = program else {
                std::process::abort();
            };
            // A thread that is ending keeps nothing more.
            let _ = PANICKED_AT.try_with(|kept| kept.set(at));
            note(program, hidden.unwrap_or(said), place);
        }));
    });
}

/// A panic as Rust prints it: the thread, the place, what it `said`, and the calls that led to it
/// where `RUST_BACKTRACE` asks for them.
fn as_printed(place: &str, said: &str) -> String {
    let thread = std::thread::current();
    let name = thread.name().unwrap_or("<unnamed>");
    let calls = Backtrace::capture();
    let calls = match calls.status() {
        BacktraceStatus::Captured => format!("\nstack backtrace:\n{calls}"),
        _ => String::new(),
    };
    format!("thread '{name}' panicked at {place}:\n{said}{calls}")
}

/// Makes this process, a server, go on after a panic: what panicked ends, and the panic is
/// logged and counted.
pub fn keep_running() {
    keep_running_as("server");
}

/// [`keep_running`] for a process that is no server: `program` is what its logs call it. The
/// first call names it.
pub fn keep_running_as(program: &'static str) {
    KEEPS_RUNNING_AS.get_or_init(|| program);
}

/// What the logs call this process.
fn this_program() -> &'static str {
    KEEPS_RUNNING_AS.get().copied().unwrap_or("server")
}

/// Counts and logs a panic the process goes on after. From a thread of its own: the one that
/// panicked may hold a lock the log or the metrics need.
fn note(program: &'static str, said: String, at: String) {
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
                "An error in OneUptime's code ended what the {program} was doing, and the \
                 {program} keeps running. Please report it: panicked at {at}: {said}"
            );
        });
    if let Err(err) = noted {
        let said = format!("The panic above could not be counted: {err}");
        printing::print(LogStream::Stderr, &said);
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

/// A panic that ended some work and nothing else.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Panicked {
    said: String,
    /// The place in the code, where it is known.
    at: Option<String>,
}

impl Panicked {
    /// The panic that ended a task, when `error` is one: a task can also be cancelled.
    pub fn of_task(error: JoinError) -> Option<Self> {
        let payload = error.try_into_panic().ok()?;
        Some(Self::from_payload(payload.as_ref()))
    }

    /// The panic whose `payload` was caught.
    pub(crate) fn from_payload(payload: &(dyn Any + Send)) -> Self {
        if let Some(panicked) = payload.downcast_ref::<Self>() {
            return panicked.clone();
        }
        Self {
            said: said_by(payload),
            at: None,
        }
    }

    /// What it said and the place in the code, for a log.
    pub fn with_place(&self) -> String {
        match &self.at {
            Some(at) => format!("{self}, at {at}"),
            None => self.to_string(),
        }
    }
}

impl fmt::Display for Panicked {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "an error in OneUptime's code: {}", self.said)
    }
}

impl std::error::Error for Panicked {}

/// What `work` gives, or the panic that ended it, with what it panicked with.
fn here<T>(work: impl FnOnce() -> T) -> Result<T, (Panicked, Box<dyn Any + Send>)> {
    // Not the place of an earlier panic, which nothing here caught.
    let _ = PANICKED_AT.try_with(Cell::take);
    // What the work shares with others may be left as the panic found it, as an error thrown
    // half-way through left it in Node.
    panic::catch_unwind(AssertUnwindSafe(work)).map_err(|payload| {
        let mut panicked = Panicked::from_payload(payload.as_ref());
        let at = PANICKED_AT.try_with(Cell::take).ok().flatten();
        panicked.at = panicked.at.or(at);
        (panicked, payload)
    })
}

/// A future whose panic is its result.
struct Caught<F>(Pin<Box<F>>);

impl<F: Future> Future for Caught<F> {
    type Output = Result<F::Output, (Panicked, Box<dyn Any + Send>)>;

    fn poll(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Self::Output> {
        // The work is never polled again after its panic.
        match here(|| self.0.as_mut().poll(context)) {
            Ok(Poll::Pending) => Poll::Pending,
            Ok(Poll::Ready(output)) => Poll::Ready(Ok(output)),
            Err(ended) => Poll::Ready(Err(ended)),
        }
    }
}

/// Runs `work`, whose panic is an error of its own and ends nothing else.
pub async fn caught<F: Future>(work: F) -> Result<F::Output, Panicked> {
    let ended = Caught(Box::pin(work)).await;
    ended.map_err(|(panicked, _)| panicked)
}

/// Runs `part` of the caller's work on a thread that it may block (`spawn_blocking`). Its panic
/// goes on in the caller, as if the part had run there: it is the caller's work that is
/// [`caught`] or not. The error is a runtime that shuts down.
pub async fn blocking<T: Send + 'static>(
    part: impl FnOnce() -> T + Send + 'static,
) -> Result<T, JoinError> {
    let ran = tokio::task::spawn_blocking(|| here(part)).await?;
    Ok(ran.unwrap_or_else(|(panicked, _)| panic::resume_unwind(Box::new(panicked))))
}

/// Runs `task`, called `name` in the logs, which the program cannot do without: when it
/// panics, the program stops ([`stopping`]).
pub async fn essential<F: Future>(name: &'static str, task: F) -> F::Output {
    match Caught(Box::pin(task)).await {
        Ok(output) => output,
        Err((panicked, payload)) => {
            let (program, said) = (this_program(), panicked.said);
            let first = STOPPING.send_if_modified(|reason| {
                let is_first = reason.is_none();
                if is_first {
                    *reason = Some(format!(
                        "{name} ended on an error in OneUptime's code, and the {program} cannot do \
                         without it: {said}"
                    ));
                }
                is_first
            });
            if first {
                tracing::error!(
                    "{name} ended on an error in OneUptime's code: {said}. The {program} cannot do \
                     without it: it exits with code 1, so Docker or Kubernetes starts it again, \
                     after up to {} s finishing its work and saving its data.",
                    FAULT_EXIT_DEADLINE.as_secs()
                );
            }
            panic::resume_unwind(payload)
        }
    }
}

/// Resolves once an [`essential`] task panicked, with why the program stops.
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

/// Whether an [`essential`] task panicked, so the program stops.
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
            let said = format!(
                "The {} did not stop within {} s of an error in its code. Exiting now.",
                this_program(),
                overdue.as_secs()
            );
            printing::print_last(LogStream::Stderr, &said);
            std::process::exit(1);
        });
    if let Err(err) = watching {
        tracing::error!(
            "Nothing ends the {} if it takes too long to stop: {err}",
            this_program()
        );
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
            let words = format!("an error in OneUptime's code: {words}");
            let caught = caught.map_err(|panicked| panicked.to_string());
            assert_eq!(caught, Err(words));
        }
    }

    #[tokio::test]
    async fn a_panic_on_another_thread_goes_on_in_the_work_it_is_a_part_of() -> TestResult {
        let says = |said: &str| Panicked {
            said: said.to_string(),
            at: None,
        };
        assert_eq!(caught(blocking(|| 7)).await??, 7);
        let ended = caught(blocking(|| panics("in a part of it"))).await;
        assert_eq!(ended.err(), Some(says("in a part of it")));

        let ended = tokio::spawn(async { panics("a loop's") }).await;
        let ended = ended.err().and_then(Panicked::of_task);
        assert_eq!(ended, Some(says("a loop's")));
        let stopped = tokio::spawn(std::future::pending::<()>());
        stopped.abort();
        let stopped = stopped.await.err().ok_or("the task was not stopped")?;
        assert_eq!(Panicked::of_task(stopped), None);
        Ok(())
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
