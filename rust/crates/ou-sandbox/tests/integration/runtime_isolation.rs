//! A script runs on a thread of its own, so it cannot hold its caller's
//! runtime, and its caller's wait for it ends at its deadline (plus
//! `VMRunner`'s 5 s grace) whatever the script is doing.

use async_trait::async_trait;
use ou_sandbox::{
    HttpBridge, HttpBridgeRequest, HttpBridgeResponse, SandboxError, SandboxOptions, SandboxRunner,
    TotpProvider,
};
use serde_json::json;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[tokio::test]
async fn a_busy_script_leaves_the_callers_runtime_free() {
    // `#[tokio::test]` runs on one thread: a script computing on it would
    // stop every other task until the script's deadline.
    let ticks = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&ticks);
    let ticker = tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_millis(10)).await;
            counted.fetch_add(1, Ordering::SeqCst);
        }
    });
    let result = SandboxRunner::new()
        .run_code(
            "while (true) {}",
            SandboxOptions {
                script_timeout_ms: 400,
                fuel_limit: u64::MAX,
                ..SandboxOptions::default()
            },
        )
        .await;
    let ticked = ticks.load(Ordering::SeqCst);
    ticker.abort();
    // isolated-vm's own words: the script never waited on the host.
    assert_eq!(
        result.script_error.as_deref(),
        Some("Script execution timed out.")
    );
    assert!(
        ticked >= 10,
        "the caller's runtime ticked only {ticked} times"
    );
}

#[derive(Debug)]
struct StuckTotp;

impl TotpProvider for StuckTotp {
    fn get_code(&self, _: &str) -> Result<String, SandboxError> {
        std::thread::sleep(Duration::from_secs(30));
        Ok("123456".to_string())
    }
}

#[tokio::test]
async fn the_callers_wait_ends_at_the_deadline_plus_grace() {
    let started = Instant::now();
    let result = SandboxRunner::new()
        .run_code(
            "console.log('before'); return oneuptime.getTotpCode('stuck');",
            SandboxOptions {
                script_timeout_ms: 100,
                totp_provider: Some(Arc::new(StuckTotp)),
                ..SandboxOptions::default()
            },
        )
        .await;
    let waited = started.elapsed();
    assert_eq!(
        result.script_error.as_deref(),
        Some("Script execution timed out")
    );
    assert_eq!(result.return_value, json!(null));
    // What the script logged before it got stuck is kept.
    assert_eq!(result.log_messages, ["before"]);
    assert!(
        waited >= Duration::from_millis(5_100) && waited < Duration::from_secs(20),
        "waited {waited:?}"
    );
}

#[derive(Debug)]
struct SlowBridge;

#[async_trait]
impl HttpBridge for SlowBridge {
    async fn execute(&self, _: HttpBridgeRequest) -> Result<HttpBridgeResponse, SandboxError> {
        // Ignores the request's timeout, as a careless bridge might.
        tokio::time::sleep(Duration::from_secs(30)).await;
        Ok(HttpBridgeResponse {
            status: 200,
            status_text: "OK".to_string(),
            headers: Vec::new(),
            body: Vec::new(),
            body_failure: None,
        })
    }
}

#[tokio::test]
async fn awaiting_past_the_deadline_times_the_script_out() {
    let started = Instant::now();
    let result = SandboxRunner::new()
        .run_code(
            "console.log('asking'); await axios.get('https://example.com/'); return 'answered';",
            SandboxOptions {
                script_timeout_ms: 150,
                http_bridge: Some(Arc::new(SlowBridge)),
                ..SandboxOptions::default()
            },
        )
        .await;
    // A script waiting on the host is bounded by VMRunner's overall timer,
    // 5 s past its timeout, in that timer's words.
    assert_eq!(
        result.script_error.as_deref(),
        Some("Script execution timed out")
    );
    assert_eq!(result.log_messages, ["asking"]);
    let waited = started.elapsed();
    assert!(
        waited >= Duration::from_millis(5_150) && waited < Duration::from_secs(20),
        "waited {waited:?}"
    );
}

#[test]
fn the_callers_stack_does_not_limit_the_script() -> Result<(), Box<dyn std::error::Error>> {
    // The interpreter recurses on the native stack; a caller on a small stack
    // (256 KiB here, a Tokio worker has 2 MiB) used to overflow it, which
    // aborts the whole process, before the interpreter's own depth limit.
    let caller = std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(|| {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map(|runtime| {
                    runtime.block_on(SandboxRunner::new().run_code(
                        "function f(n) { return [f(n + 1)]; } return f(0);",
                        SandboxOptions::default(),
                    ))
                })
        })?;
    let result = caller
        .join()
        .map_err(|_| "the caller's thread panicked")??;
    assert_eq!(
        result.script_error.as_deref(),
        Some("Maximum call stack size exceeded")
    );
    Ok(())
}

/// A bridge that hands each request to another process, as a global Runner's JavaScript step's
/// does: it opens no socket here.
#[derive(Debug)]
struct ElsewhereBridge;

#[async_trait]
impl HttpBridge for ElsewhereBridge {
    async fn execute(
        &self,
        request: HttpBridgeRequest,
    ) -> Result<HttpBridgeResponse, SandboxError> {
        Ok(HttpBridgeResponse {
            status: 200,
            status_text: "OK".to_string(),
            headers: Vec::new(),
            body: format!("made elsewhere: {}", request.url).into_bytes(),
            body_failure: None,
        })
    }

    fn opens_sockets(&self) -> bool {
        false
    }
}

/// A script whose bridge opens no socket runs on a runtime with a clock and no I/O driver (whose
/// start opens a socket pair, which a step's no-network filter refuses): its timers and its HTTP
/// work as anywhere else.
#[tokio::test]
async fn a_script_whose_requests_are_made_elsewhere_runs_with_timers_and_http() {
    let result = SandboxRunner::new()
        .run_code(
            "await sleep(20); const answer = await axios.get('https://example.com/a'); return answer.data;",
            SandboxOptions {
                http_bridge: Some(Arc::new(ElsewhereBridge)),
                ..SandboxOptions::default()
            },
        )
        .await;
    assert_eq!(result.script_error, None);
    assert_eq!(
        result.return_value,
        json!("made elsewhere: https://example.com/a")
    );
    assert!(ou_sandbox::PinnedHttpBridge::new(Default::default()).opens_sockets());
}
