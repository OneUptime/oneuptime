//! The host-side pieces a caller can use directly, and the edges of the
//! limits scripts reach through them.

use ou_sandbox::{
    compute_hash_bytes, DisabledHttpBridge, HashAlgorithm, HttpBridge, HttpBridgeRequest,
    LogBuffer, MemoryTracker, SandboxError, SandboxOptions, SandboxRunner, TimerManager,
    DEFAULT_SCRIPT_TIMEOUT_MS,
};
use serde_json::json;
use std::time::Duration;

#[test]
fn the_log_buffer_reports_the_bytes_it_keeps() {
    let mut logs = LogBuffer::new(10, 8);
    assert!(logs.push("abc".to_string()));
    assert!(logs.push("\u{e9}\u{e9}".to_string()));
    assert_eq!(logs.bytes_used(), 7);
    // Past the byte cap, though well within the message and character caps.
    assert!(!logs.push("xy".to_string()));
    assert!(logs.push("z".to_string()));
    assert_eq!(logs.bytes_used(), 8);
    assert_eq!(logs.messages(), ["abc", "\u{e9}\u{e9}", "z"]);
}

#[tokio::test]
async fn the_hosts_byte_cap_drops_logs_the_scripts_character_cap_lets_through() {
    // Three bytes per character: four messages of 100,000 characters stay
    // within VMRunner's 500,000 characters, but the fourth would take the
    // host past its 1,000,000 bytes.
    let result = SandboxRunner::new()
        .run_code(
            "const message = '\u{4e2d}'.repeat(100000);
             for (let i = 0; i < 4; i++) { console.log(message); }
             console.log('the script still counted the dropped one');
             return 'done';",
            SandboxOptions::default(),
        )
        .await;
    assert_eq!(result.script_error, None);
    assert_eq!(result.log_messages.len(), 4);
    assert_eq!(
        result.log_messages[3],
        "the script still counted the dropped one"
    );
}

#[test]
fn the_memory_tracker_refuses_what_does_not_fit() {
    let tracker = MemoryTracker::new(100);
    assert_eq!(tracker.limit_bytes(), 100);
    assert_eq!(tracker.allocate(60), Ok(()));
    assert_eq!(
        tracker.allocate(41),
        Err(SandboxError::MemoryLimitExceeded {
            limit_bytes: 100,
            attempted_bytes: 101,
        })
    );
    // A refused allocation is not kept.
    assert_eq!(tracker.current_bytes(), 60);
    assert_eq!(tracker.ensure_room(40), Ok(()));
    tracker.record(50);
    assert_eq!(tracker.peak_bytes(), 110);
    assert!(tracker.check().is_err());
    tracker.release(1_000);
    assert_eq!(tracker.current_bytes(), 0);
    assert_eq!(tracker.check(), Ok(()));
}

#[tokio::test]
async fn a_hash_takes_every_chunk_and_holds_none() {
    // VMRunner's host hashes every chunk `update` was given, in turn
    // (#13960). Each goes into the hasher as it comes, so hashing in a loop
    // holds none of them, here eight times the memory the run may use.
    let result = SandboxRunner::new()
        .run_code(
            "const hash = crypto.createHash('sha256');
             const chunk = 'x'.repeat(400000);
             for (let i = 0; i < 20; i++) { hash.update(chunk); }
             for (let i = 0; i < 20; i++) {
                 crypto.createHmac('sha256', 'k').update(chunk).digest('hex');
             }
             return hash.digest('hex');",
            SandboxOptions {
                // The chunk, and the copies of it each call is given.
                memory_limit_bytes: 2 * 1024 * 1024,
                ..SandboxOptions::default()
            },
        )
        .await;
    assert_eq!(result.script_error, None, "{result:?}");
    let all = "x".repeat(400_000 * 20);
    assert_eq!(
        result.return_value,
        json!(hex::encode(compute_hash_bytes(
            HashAlgorithm::Sha256,
            all.as_bytes()
        )))
    );
}

#[test]
fn the_timer_manager_counts_its_active_timers() -> Result<(), SandboxError> {
    // A run holds all 3: the run's own deadline is none of them (#13960).
    let timers = TimerManager::new(3);
    let first = timers.register(Duration::from_millis(5))?;
    timers.register(Duration::from_millis(5))?;
    timers.register(Duration::from_millis(5))?;
    assert_eq!(timers.active_count(), 3);
    assert!(timers.register(Duration::from_millis(5)).is_err());
    timers.finish(first);
    assert_eq!(timers.active_count(), 2);
    assert_eq!(timers.cancel_all(), 2);
    assert_eq!(timers.active_count(), 0);
    Ok(())
}

#[tokio::test]
async fn edges_of_the_runner_api() {
    // A zero timeout means the default one.
    let options = SandboxOptions {
        script_timeout_ms: 0,
        ..SandboxOptions::default()
    };
    assert_eq!(
        options.effective_timeout_ms(),
        Ok(DEFAULT_SCRIPT_TIMEOUT_MS)
    );
    let result = SandboxRunner::default()
        .run_code(
            "oneuptime.captureMetric('infinite', Infinity);
             oneuptime.captureMetric('finite', 1);
             return crypto.createHash('sha256').update('oneuptime').digest('base64url');",
            options,
        )
        .await;
    assert_eq!(result.script_error, None);
    // Node: crypto.createHash('sha256').update('oneuptime').digest('base64url')
    assert_eq!(
        result.return_value,
        json!("NaGKkqGug4exc3YzZMFJeVD6C_4lieVFwL8fTQ8B-U4")
    );
    // VMRunner keeps an infinite metric; JSON could only carry it as null.
    assert_eq!(result.captured_metrics.len(), 1);
    assert_eq!(result.captured_metrics[0].name, "finite");
}

#[tokio::test]
async fn without_http_omits_network_globals_and_refuses_requests() {
    assert!(!DisabledHttpBridge.is_enabled());
    assert!(!DisabledHttpBridge.opens_sockets());

    let bridge_err = DisabledHttpBridge
        .execute(HttpBridgeRequest {
            method: "GET".to_string(),
            url: "https://example.com".to_string(),
            headers: Default::default(),
            body: None,
            timeout_ms: 1_000,
            max_response_bytes: 1_024,
            reject_unauthorized: None,
            tls_options: Default::default(),
            connect_within_ms: 1_000,
        })
        .await;
    assert!(matches!(bridge_err, Err(SandboxError::HttpError(_))));

    let hidden = SandboxRunner::default()
        .run_code(
            "return [typeof axios, typeof http, typeof https];",
            SandboxOptions::default().without_http(),
        )
        .await;
    assert_eq!(hidden.script_error, None);
    assert_eq!(
        hidden.return_value,
        json!(["undefined", "undefined", "undefined"])
    );

    let called = SandboxRunner::default()
        .run_code(
            "return await axios.get('https://example.com');",
            SandboxOptions::default().without_http(),
        )
        .await;
    assert!(
        called
            .script_error
            .as_deref()
            .is_some_and(|e| e.contains("axios is not defined")),
        "expected axios ReferenceError when HTTP disabled, got {called:?}"
    );
}
