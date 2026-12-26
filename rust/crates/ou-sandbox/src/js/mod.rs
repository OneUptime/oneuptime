//! Bounded zero-unsafe ECMAScript interpreter module.

pub mod ast;
pub mod axios;
pub mod builtins;
mod clock;
pub mod date;
mod date_text;
pub mod eval;
pub mod heap;
pub mod json;
pub mod lexer;
pub mod parser;
pub mod regexp;
mod regexp_automaton;
pub mod regexp_backtrack;
mod regexp_case;
mod regexp_class;
mod regexp_linear;
mod regexp_tries;
mod regexp_visits;
mod regexp_walk;
pub mod source;
pub mod utf16;
pub mod value;

use crate::error::SandboxError;
use crate::host::HostRuntime;
use crate::js::eval::Evaluator;
use crate::js::parser::parse_program;
use ou_config::js_json;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::oneshot;
use tokio::time::error::Elapsed;
use tokio::time::Instant;

/// Native stack of the thread each script runs on (`128 MiB`). The
/// interpreter recurses on the native stack (statements, expressions, calls,
/// nested values), so every run gets a thread of its own with the same deep
/// stack, whatever thread its caller is on, instead of a Tokio worker's
/// 2 MiB. A script at [`MAX_RECURSION_DEPTH`](crate::MAX_RECURSION_DEPTH)
/// uses at most about half of it in an unoptimized build; pages are only
/// touched as the stack grows.
pub const INTERPRETER_STACK_BYTES: usize = 128 * 1024 * 1024;

/// How long past a script's timeout its run goes on, once it has waited on
/// the host (`5,000 ms`, `VMRunner`'s grace before its overall timeout); the
/// caller waits no longer for the script's thread, whatever it is doing.
pub const DEADLINE_GRACE_MS: u64 = 5_000;

/// How soon at most a caller looks again whether a script still waits for
/// memory (`250 ms`).
const LOOK_AGAIN: Duration = Duration::from_millis(250);

/// Parses and executes `code` inside `host`, enforcing wall-clock timeout,
/// instruction fuel, memory budget, and timer cancellation.
///
/// The script runs on a thread of its own (with a runtime of its own), never
/// on the caller's: a script computing until its deadline would otherwise hold
/// one of the caller's runtime threads for all that time, and every task
/// queued on it with it. The caller waits at most until the script's deadline
/// plus `DEADLINE_GRACE_MS`, whatever the script's thread is doing.
pub async fn execute_js(
    code: &str,
    args: &js_json::JsValue,
    host: Arc<HostRuntime>,
) -> Result<Option<js_json::JsValue>, SandboxError> {
    execute_js_on_stack(code, args, host, INTERPRETER_STACK_BYTES).await
}

async fn execute_js_on_stack(
    code: &str,
    args: &js_json::JsValue,
    host: Arc<HostRuntime>,
    stack_bytes: usize,
) -> Result<Option<js_json::JsValue>, SandboxError> {
    let (done, mut outcome) = oneshot::channel();
    let code = code.to_string();
    let args = args.clone();
    let thread_host = Arc::clone(&host);
    // A clock always; an I/O driver only for a bridge that opens sockets here (see
    // `HttpBridge::opens_sockets`).
    let opens_sockets = host.http_bridge.opens_sockets();
    std::thread::Builder::new()
        .name("ou-sandbox-js".to_string())
        .stack_size(stack_bytes)
        .spawn(move || {
            let mut runtime = tokio::runtime::Builder::new_current_thread();
            runtime.enable_time();
            if opens_sockets {
                runtime.enable_io();
            }
            let result = runtime
                .build()
                .map_err(interpreter_unavailable)
                .and_then(|runtime| runtime.block_on(run_script(&code, &args, thread_host)));
            let _ = done.send(result);
        })
        .map_err(interpreter_unavailable)?;
    let _caller = Caller(Arc::clone(&host));
    let started = Instant::now();
    let grace = Duration::from_millis(host.timeout_ms.saturating_add(DEADLINE_GRACE_MS));
    loop {
        let waited = host.memory.waited();
        let until = (started + grace + waited).max(Instant::now() + LOOK_AGAIN);
        match tokio::time::timeout_at(until, &mut outcome).await {
            Ok(result) => return result.unwrap_or_else(interpreter_lost),
            // Meanwhile it waited for memory, or still does.
            Err(_) if host.memory.waited() > waited => {}
            Err(_) => return Err(host.overall_timeout()),
        }
    }
}

/// Does `work` until its `deadline`, which moves on while the script waits for
/// memory: that is not its time.
pub(crate) async fn by_deadline<T>(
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

async fn run_script(
    code: &str,
    args: &js_json::JsValue,
    host: Arc<HostRuntime>,
) -> Result<Option<js_json::JsValue>, SandboxError> {
    let _tracking = heap::track_on_this_thread(Arc::clone(&host.memory));
    let _clock = clock::keep_on_this_thread(Arc::clone(&host));
    let code = parse_program(code)?;
    let evaluator = Evaluator::new(Arc::clone(&host));
    let root_env = evaluator.create_root_env(args)?;

    let program = evaluator.run_program(&code.body, root_env);
    let res = by_deadline(|| host.deadline(), program).await;
    evaluator.cancel_all_timers();

    let outcome = match res {
        Ok(Ok(js_val)) => match host
            .check_budget(0)
            .and_then(|()| js_val.to_json(&host.memory))
        {
            Ok(json_opt) => Ok(json_opt),
            // Node's VMRunner.serializeReturnValue catches JSON.stringify failure on
            // circular return values, and on values too deep for its stack, and
            // resolves with `undefined` (no script error, `#14459` Finding 2).
            Err(SandboxError::RuntimeError(ref msg))
                if msg.contains("Converting circular structure to JSON")
                    || msg == value::TOO_DEEP_TO_COPY =>
            {
                Ok(None)
            }
            Err(err) => Err(evaluator.report_error(err)),
        },
        // What it threw can be made of a text that was cut short.
        Ok(Err(err)) => Err(host.cut_short().unwrap_or(err)),
        Err(_) => Err(host.overall_timeout()),
    };
    evaluator.end();
    outcome
}

fn interpreter_unavailable(err: std::io::Error) -> SandboxError {
    SandboxError::NotStarted(err.to_string())
}

/// The script's thread ended without an answer (it can only have panicked).
fn interpreter_lost(
    _: oneshot::error::RecvError,
) -> Result<Option<js_json::JsValue>, SandboxError> {
    Err(SandboxError::EngineStopped)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_http_kit::SsrfPolicy;

    fn host(timeout_ms: u64) -> Arc<HostRuntime> {
        Arc::new(HostRuntime::new(
            timeout_ms,
            1_000,
            1024 * 1024,
            SsrfPolicy::default(),
            None,
            None,
        ))
    }

    #[tokio::test]
    async fn a_thread_that_cannot_start_fails_the_run() {
        // No system gives a thread a stack of a pebibyte.
        let refused =
            execute_js_on_stack("return 1;", &js_json::JsValue::Null, host(1_000), 1 << 50).await;
        let refused = refused.err().filter(SandboxError::has_cut_the_script_short);
        let says = refused.map(|error| error.to_string()).unwrap_or_default();
        assert!(
            says.starts_with("The script could not be started: "),
            "{says}"
        );
        let started =
            execute_js_on_stack("return 1;", &js_json::JsValue::Null, host(1_000), 1 << 20).await;
        assert_eq!(started, Ok(Some(js_json::JsValue::Number(1.0))));
    }

    #[test]
    fn a_thread_that_ends_without_an_answer_fails_the_run() {
        let (done, outcome) = oneshot::channel::<Result<Option<js_json::JsValue>, SandboxError>>();
        drop(done);
        let lost = outcome.blocking_recv().unwrap_or_else(interpreter_lost);
        assert_eq!(lost, Err(SandboxError::EngineStopped));
        assert_eq!(
            SandboxError::EngineStopped.to_string(),
            "The script stopped without a result"
        );
    }
}
