//! What a process prints to its log, for a test that reads it as an operator does, what it
//! answers a request with, and a program whose log nobody reads (`ou_runtime::testing`).

use crate::log_lines::LogLines;
use crate::{build_runtime_router, RuntimeState};
use axum::body::{to_bytes, Body};
use axum::http::header::RETRY_AFTER;
use axum::http::Request;
use axum::response::IntoResponse;
use axum::routing::get;
use axum::Router;
use ou_wire::{build_error_response, ErrorField, ExceptionCode, HEADER_REQUEST_ID};
use parking_lot::Mutex;
use serde_json::Value;
use std::future::ready;
use std::io::{self, PipeReader, PipeWriter, Read as _, Write as _};
use std::net::TcpStream;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};
use tower::ServiceExt as _;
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

/// The id of the request [`answered`] asks with: `0f1e2d3c` is the reference its answer gives.
const REQUEST_ID: &str = "0f1e2d3c-4b5a-4697-8877-665544332211";

/// What a request was answered with, and what the log says of it.
#[derive(Debug)]
pub struct Answered {
    /// The answer's status.
    pub status: u16,
    /// Its `Retry-After`.
    pub retry_after: Option<String>,
    /// Its JSON.
    pub body: Value,
    /// The lines logged for the request, each without its time.
    pub log: Vec<String>,
}

/// Asks a server for `/api/asked`, which answers with what `make` gives.
pub async fn answered<A>(
    make: impl FnOnce() -> A + Clone + Send + Sync + 'static,
) -> io::Result<Answered>
where
    A: IntoResponse + Send + 'static,
{
    let state = RuntimeState::new("api", "OneUptime", "18.8.0", "sha");
    state.gate().open();
    let routes = Router::new().route("/api/asked", get(move || ready(make())));
    let request = Request::builder()
        .uri("/api/asked")
        .header(HEADER_REQUEST_ID, REQUEST_ID)
        .body(Body::empty())
        .map_err(io::Error::other)?;
    let printed = PrintedLog::default();
    let listening = printed.listen(None);
    let answer = build_runtime_router(state, routes).oneshot(request).await;
    let answer = answer.map_err(io::Error::other)?;
    drop(listening);
    let status = answer.status().as_u16();
    let retry_after = answer.headers().get(RETRY_AFTER);
    let retry_after = retry_after.map(|seconds| String::from_utf8_lossy(seconds.as_bytes()).into());
    let body = to_bytes(answer.into_body(), usize::MAX).await;
    let body = body.map_err(io::Error::other)?;
    let lines = printed.lines();
    let without_time = |line: &String| line.split_once(' ').map(|(_, rest)| rest.to_string());
    Ok(Answered {
        status,
        retry_after,
        body: serde_json::from_slice(&body)?,
        log: lines.iter().filter_map(without_time).collect(),
    })
}

/// What [`answered`] is told, in `field`, of a failure nobody can explain to the person.
pub fn unexplained(field: ErrorField) -> Value {
    let code = ExceptionCode::ServerException;
    Value::Object(build_error_response(code, "", field, None, Some(REQUEST_ID), None).body)
}

/// Longer than a program takes to start, or to stop.
const LIMIT: Duration = Duration::from_secs(60);

/// Runs `program` while nobody reads what it prints, as in a container whose node is too busy to
/// keep its log (#18362). Once it answers `path` on `port` with 200, it is told to stop, with
/// SIGTERM. Returns how it ended.
pub fn run_unread(mut program: Command, port: u16, path: &str) -> io::Result<ExitStatus> {
    let (_reader, output) = full_pipe()?;
    program.stdin(Stdio::null());
    program.stdout(output.try_clone()?).stderr(output);
    let mut running = Running(program.spawn()?);
    until("an answer", || match running.0.try_wait()? {
        Some(status) => Err(io::Error::other(format!("the program ended: {status}"))),
        None => Ok(is_answered(port, path).unwrap_or(false).then_some(())),
    })?;
    let told = Command::new("kill")
        .args(["-TERM", &running.0.id().to_string()])
        .status()?;
    if !told.success() {
        return Err(io::Error::other("the program could not be told to stop"));
    }
    until("its end", || running.0.try_wait())
}

/// Ends a program that a test gives up on.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// A pipe that takes nothing more until somebody reads it.
fn full_pipe() -> io::Result<(PipeReader, PipeWriter)> {
    let (reader, writer) = io::pipe()?;
    let mut fills = writer.try_clone()?;
    let (wrote, written) = mpsc::channel();
    // What finds no room waits for it until the reader is gone.
    std::thread::spawn(
        move || {
            while fills.write_all(&[b'.'; 4096]).is_ok() && wrote.send(()).is_ok() {}
        },
    );
    while written.recv_timeout(Duration::from_millis(500)).is_ok() {}
    Ok((reader, writer))
}

/// Whether `path` is answered with 200 on `port`.
fn is_answered(port: u16, path: &str) -> io::Result<bool> {
    let mut asks = TcpStream::connect(("127.0.0.1", port))?;
    asks.set_read_timeout(Some(Duration::from_secs(5)))?;
    write!(
        asks,
        "GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n"
    )?;
    let mut answer = String::new();
    asks.read_to_string(&mut answer)?;
    Ok(answer.starts_with("HTTP/1.1 200 "))
}

/// Tries until `found` has something, [`LIMIT`] at most.
fn until<T>(what: &str, mut found: impl FnMut() -> io::Result<Option<T>>) -> io::Result<T> {
    let started = Instant::now();
    while started.elapsed() < LIMIT {
        if let Some(value) = found()? {
            return Ok(value);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Err(io::Error::other(format!("waited too long for {what}")))
}
