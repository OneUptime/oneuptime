//! Timers behave as `VMRunner`'s: a script's result does not wait for timers
//! still pending when it returns, which never fire.

use ou_sandbox::{SandboxOptions, SandboxRunner};
use serde_json::json;
use std::time::{Duration, Instant};

#[tokio::test]
async fn a_script_returns_without_waiting_for_its_pending_timers() {
    // VMRunnerIsolation.test.ts, "preserves timer behavior and clears pending
    // host timers": the script returns, the late timer never fires, and there
    // is no error. The run used to wait for the timer and so time out.
    let started = Instant::now();
    let result = SandboxRunner::new()
        .run_code(
            "let cancelledTimerFired = false;
             const cancelledTimer = setTimeout(() => { cancelledTimerFired = true; }, 5);
             clearTimeout(cancelledTimer);
             let firedDuringSleep = false;
             setTimeout(() => { firedDuringSleep = true; }, 5);
             await sleep(20);
             setTimeout(() => console.log('late timer'), 60000);
             await sleep(5);
             return { cancelledTimerFired, firedDuringSleep };",
            SandboxOptions {
                script_timeout_ms: 250,
                ..SandboxOptions::default()
            },
        )
        .await;
    assert_eq!(result.script_error, None);
    assert_eq!(
        result.return_value,
        json!({ "cancelledTimerFired": false, "firedDuringSleep": true })
    );
    assert!(result.log_messages.is_empty(), "{:?}", result.log_messages);
    assert!(started.elapsed() < Duration::from_millis(250));
}

#[tokio::test]
async fn a_timer_due_after_the_script_returns_never_fires() {
    let result = SandboxRunner::new()
        .run_code(
            "setTimeout(() => console.log('too late'), 0); console.log('returning'); return 'done';",
            SandboxOptions::default(),
        )
        .await;
    assert_eq!(result.script_error, None);
    assert_eq!(result.return_value, json!("done"));
    assert_eq!(result.log_messages, ["returning"]);
}

#[tokio::test]
async fn set_timeout_takes_a_function_and_passes_it_the_rest_of_its_arguments() {
    let result = SandboxRunner::new()
        .run_code(
            "let got = null;
             setTimeout((a, b) => { got = [a, b]; }, 1, 'first', 2);
             await sleep(10);
             return got;",
            SandboxOptions::default(),
        )
        .await;
    assert_eq!(result.script_error, None);
    assert_eq!(result.return_value, json!(["first", 2]));

    // VMRunner's shim: a TypeError of its own words.
    let result = SandboxRunner::new()
        .run_code(
            "try { setTimeout('code', 1); } catch (e) { return [e.name, e.message]; }",
            SandboxOptions::default(),
        )
        .await;
    assert_eq!(
        result.return_value,
        json!(["TypeError", "setTimeout callback must be a function"])
    );
}
