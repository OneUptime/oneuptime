//! One run of a script: QuickJS (`ou-js-engine`), with what the sandbox gives a script around it.

mod addresses;
mod doors;
mod formats;
mod hashes;
mod requests;
mod waiting;

use crate::error::SandboxError;
use crate::host::{HostRuntime, MemoryTracker};
use crate::js::DEADLINE_GRACE_MS;
use doors::Doors;
use ou_config::js_json::{self, JsValue};
use ou_js_engine::{Engine, Run, Step, Stopped, Surroundings};
use parking_lot::Mutex;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::oneshot;
use tokio::time::error::Elapsed;
use tokio::time::Instant;
use waiting::Waiting;

/// How soon at most a caller looks again whether a script still waits for
/// memory (`250 ms`).
const LOOK_AGAIN: Duration = Duration::from_millis(250);

/// How deep a value may nest that a script gives its host: whoever reads it goes down as deep.
const MAX_LEVELS: usize = 1_000;

/// What a value takes once it is read from its text, besides its own text.
const VALUE_BYTES: usize = 64;

/// The engine, which the first script of a process has made before its own time begins.
pub(crate) async fn engine() -> Result<Arc<Engine>, SandboxError> {
    let engine = tokio::task::spawn_blocking(Engine::shared).await;
    engine.map_err(not_started)?.map_err(not_started)
}

/// Runs `code`, the body of an async function, with `args` until it returns.
///
/// The script runs on a thread of its own, never on the caller's: a script computing until its
/// deadline would otherwise hold one of the caller's runtime threads for all that time, and every
/// task queued on it with it. The caller waits at most until the script's deadline plus
/// `DEADLINE_GRACE_MS`, whatever the script's thread is doing.
pub(crate) async fn execute(
    engine: Arc<Engine>,
    code: &str,
    args: &JsValue,
    host: Arc<HostRuntime>,
) -> Result<Option<JsValue>, SandboxError> {
    execute_on_stack(engine, code, args, host, Engine::THREAD_STACK_BYTES).await
}

async fn execute_on_stack(
    engine: Arc<Engine>,
    code: &str,
    args: &JsValue,
    host: Arc<HostRuntime>,
    stack_bytes: usize,
) -> Result<Option<JsValue>, SandboxError> {
    let (done, mut outcome) = oneshot::channel();
    let code = code.to_string();
    let args = args.clone();
    let thread_host = Arc::clone(&host);
    std::thread::Builder::new()
        .name("ou-sandbox-js".to_string())
        .stack_size(stack_bytes)
        .spawn(move || {
            let _ = done.send(run(&engine, &code, &args, &thread_host));
        })
        .map_err(not_started)?;
    let _caller = Caller(Arc::clone(&host));
    let started = Instant::now();
    let grace = Duration::from_millis(host.timeout_ms.saturating_add(DEADLINE_GRACE_MS));
    loop {
        let waited = host.memory.waited();
        let until = (started + grace + waited).max(Instant::now() + LOOK_AGAIN);
        match tokio::time::timeout_at(until, &mut outcome).await {
            // Its thread can only have panicked.
            Ok(result) => return result.unwrap_or(Err(SandboxError::EngineStopped)),
            // Meanwhile it waited for memory, or still does.
            Err(_) if host.memory.waited() > waited => {}
            Err(_) => return Err(host.overall_timeout()),
        }
    }
}

/// Does `work` until its `deadline`, which moves on while the script waits for
/// memory: that is not its time.
async fn by_deadline<T>(
    deadline: impl Fn() -> std::time::Instant,
    work: impl Future<Output = T>,
) -> Result<T, Elapsed> {
    let mut work = std::pin::pin!(work);
    loop {
        let until = deadline();
        match tokio::time::timeout_at(until.into(), &mut work).await {
            Err(_) if deadline() > until => {}
            done => return done,
        }
    }
}

/// Whoever waits for a script's result. Once gone, the script waits for no
/// memory any more.
struct Caller(Arc<HostRuntime>);

impl Drop for Caller {
    fn drop(&mut self) {
        self.0.memory.give_up();
    }
}

fn not_started(reason: impl std::fmt::Display) -> SandboxError {
    SandboxError::RuntimeError(format!("The script could not be started: {reason}"))
}

/// Runs a script on the calling thread, which has [`Engine::THREAD_STACK_BYTES`] of stack.
fn run(
    engine: &Engine,
    code: &str,
    args: &JsValue,
    host: &Arc<HostRuntime>,
) -> Result<Option<JsValue>, SandboxError> {
    let waiting = Arc::new(Mutex::new(Waiting::new(Arc::clone(host))));
    let doors = Doors::new(Arc::clone(host), Arc::clone(&waiting));
    let surroundings = if host.http_bridge.is_enabled() {
        Surroundings::All
    } else {
        Surroundings::WithoutRequests
    };
    let steps = host.fuel.limit();
    let mut run = Run::new(engine, Box::new(doors), surroundings, steps).map_err(ended)?;
    let outcome = to_the_end(&mut run, code, args, host, &waiting);
    if let Ok(steps) = run.steps_taken() {
        // Over its limit, the run has failed for it already.
        let _ = host.fuel.consume(steps);
    }
    host.timers.cancel_all();
    drop(run);
    match outcome? {
        Some(json) => returned(&json, &host.memory),
        None => Ok(None),
    }
}

/// Has a script go on until it ends. Gives what it returned, as JSON.
fn to_the_end(
    run: &mut Run,
    code: &str,
    args: &JsValue,
    host: &HostRuntime,
    waiting: &Mutex<Waiting>,
) -> Result<Option<String>, SandboxError> {
    let mut step = run.start(code, &js_json::stringify(args)).map_err(ended)?;
    loop {
        step = match step {
            Step::Waits => {
                let (id, answer) = waiting.lock().wait()?;
                let answer = answer.as_deref();
                run.settle(id, answer).map_err(ended)?
            }
            Step::Returned(json) => return Ok(Some(json)),
            Step::ReturnedNothing => return Ok(None),
            Step::Failed(words) => return Err(SandboxError::RuntimeError(words)),
            Step::DoesNotParse {
                message,
                line,
                column,
            } => {
                return Err(SandboxError::SyntaxError(format!(
                    "{message} (line {line}, column {column})"
                )))
            }
            Step::OutOfSteps => {
                return Err(SandboxError::FuelExhausted {
                    limit: host.fuel.limit(),
                })
            }
        }
    }
}

/// Why a run ended before its script did.
fn ended(stopped: Stopped) -> SandboxError {
    match stopped {
        Stopped::Host(stop) => match stop.downcast::<SandboxError>() {
            Ok(error) => *error,
            Err(_) => SandboxError::EngineStopped,
        },
        stopped @ Stopped::TooDeep => SandboxError::RuntimeError(stopped.to_string()),
        Stopped::Engine(reason) => {
            tracing::error!(reason, "the script engine stopped");
            SandboxError::EngineStopped
        }
    }
}

/// Reads what a script returned. Its own memory is gone by then, and the value takes its place.
/// Nothing if it nests too deep, as in Node.js.
fn returned(json: &str, memory: &MemoryTracker) -> Result<Option<JsValue>, SandboxError> {
    memory.release(memory.current_bytes());
    read_json(json, memory)
}

/// Reads a text in JSON if there is room for its values.
fn read_json(json: &str, memory: &MemoryTracker) -> Result<Option<JsValue>, SandboxError> {
    let texts = json.len().saturating_mul(2);
    memory.ensure_room(
        values_in(json)
            .saturating_mul(VALUE_BYTES)
            .saturating_add(texts),
    )?;
    Ok(js_json::parse_levels(json, MAX_LEVELS))
}

/// How many values a text in JSON has, about: one for each comma, colon and bracket outside of its
/// texts.
fn values_in(json: &str) -> usize {
    let mut bytes = json.bytes();
    let mut count = 1;
    while let Some(byte) = bytes.next() {
        match byte {
            b',' | b':' | b'[' | b'{' => count += 1,
            b'"' => {
                while let Some(byte) = bytes.next() {
                    match byte {
                        b'\\' => {
                            bytes.next();
                        }
                        b'"' => break,
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    count
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_http_kit::SsrfPolicy;

    fn host(timeout_ms: u64) -> Arc<HostRuntime> {
        Arc::new(HostRuntime::new(
            timeout_ms,
            1_000,
            8 * 1024 * 1024,
            SsrfPolicy::default(),
            None,
            None,
        ))
    }

    #[tokio::test]
    async fn a_thread_that_cannot_start_fails_the_run() -> Result<(), SandboxError> {
        let (engine, args) = (engine().await?, JsValue::Null);
        // No system gives a thread a stack of a pebibyte.
        let given = (Arc::clone(&engine), "return 1;", host(1_000));
        let refused = execute_on_stack(given.0, given.1, &args, given.2, 1 << 50).await;
        assert!(matches!(
            refused,
            Err(SandboxError::RuntimeError(ref message)) if message.starts_with("The script could not be started: ")
        ));
        let started = execute(engine, "return 1;", &args, host(1_000)).await?;
        assert_eq!(started, Some(JsValue::Number(1.0)));
        Ok(())
    }

    #[test]
    fn a_text_in_json_says_how_many_values_it_has() {
        assert_eq!(values_in("1"), 1);
        assert_eq!(values_in(r#"[1,2,"a,b,\",c"]"#), 4);
        assert_eq!(values_in(r#"{"a":{"b":[]},"c":"{"}"#), 8);
    }
}
