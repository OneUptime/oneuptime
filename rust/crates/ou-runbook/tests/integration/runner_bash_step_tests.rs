//! A Bash step on the Runner against Node's `runBash`
//! (`packages/Runner/Utils/RunBash.ts`) and the host driver it runs through
//! (`executeSpawnedCommand`, `packages/Runner/Sandbox/RunnerSandboxDriver.ts`).

use ou_config::EnvSource;
use ou_runbook::{
    ClaimedRunnerJob, RunbookStepType, RunnerConfig, RunnerJobOrigin, RunnerJobResult,
    RunnerStepExecutor,
};
use serde_json::json;
use std::collections::BTreeMap;
use std::path::Path;
use std::time::{Duration, Instant};
use tempfile::TempDir;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn executor_with_path(path: &str) -> Result<RunnerStepExecutor, Box<dyn std::error::Error>> {
    let mut executor = RunnerStepExecutor::new(RunnerConfig::from_env(&EnvSource::new())?, "rk");
    let mut env = BTreeMap::new();
    env.insert("PATH".to_string(), path.to_string());
    executor.base_env_override = Some(env);
    Ok(executor)
}

fn executor() -> Result<RunnerStepExecutor, Box<dyn std::error::Error>> {
    executor_with_path("/usr/bin:/bin")
}

fn bash(script: &str, timeout_in_ms: u64) -> ClaimedRunnerJob {
    ClaimedRunnerJob {
        job_id: Uuid::new_v4(),
        runbook_execution_id: None,
        origin: RunnerJobOrigin::Runbook,
        step_id: "s1".to_string(),
        step_type: RunbookStepType::Bash,
        script: script.to_string(),
        payload: json!({}),
        credential: None,
        inputs: json!({}),
        trigger: None,
        timeout_in_ms,
        lease_expires_at: None,
        secret_values: Vec::new(),
    }
}

async fn run(
    script: &str,
    timeout_in_ms: u64,
) -> Result<RunnerJobResult, Box<dyn std::error::Error>> {
    Ok(executor()?.execute(&bash(script, timeout_in_ms)).await)
}

fn failed(output: &str, exit_code: Option<i32>, message: &str) -> RunnerJobResult {
    RunnerJobResult {
        success: false,
        output: output.to_string(),
        structured_output: None,
        exit_code,
        error_message: Some(message.to_string()),
    }
}

/// Waits a moment, then says whether `marker` exists.
async fn appears(marker: &Path, within: Duration) -> bool {
    tokio::time::sleep(within).await;
    marker.exists()
}

#[tokio::test]
async fn a_bash_step_reports_what_it_printed_on_each_stream_apart() -> TestResult {
    let both = run("echo out; echo err >&2", 10_000).await?;
    assert_eq!(
        both,
        RunnerJobResult {
            success: true,
            output: "[stdout]\nout\n\n[stderr]\nerr\n".to_string(),
            structured_output: None,
            exit_code: Some(0),
            error_message: None,
        }
    );
    assert_eq!(run("echo out", 10_000).await?.output, "[stdout]\nout\n");
    assert_eq!(run("echo err >&2", 10_000).await?.output, "[stderr]\nerr\n");
    assert_eq!(run("true", 10_000).await?.output, "");
    Ok(())
}

#[tokio::test]
async fn a_failing_bash_step_says_how_it_ended() -> TestResult {
    assert_eq!(
        run("echo partial; exit 3", 10_000).await?,
        failed("[stdout]\npartial\n", Some(3), "Exit code 3")
    );
    // Ended by a signal: no exit code.
    assert_eq!(
        run("kill -TERM $$", 10_000).await?,
        failed("", None, "Exit code ?")
    );
    // A SIGKILL reads as Node reads it, as the timeout's.
    assert_eq!(
        run("kill -KILL $$", 10_000).await?,
        failed("", None, "Killed (timeout 10000ms)")
    );
    Ok(())
}

#[tokio::test]
async fn a_bash_step_is_killed_at_its_timeout_with_everything_it_started() -> TestResult {
    let dir = TempDir::new()?;
    let marker = dir.path().join("late");
    let started = Instant::now();
    // Five seconds, so that what the step prints first is printed before its
    // time is up however loaded the machine is; its background job would
    // touch the marker three seconds after that.
    let result = run(
        &format!(
            "echo before; (sleep 8; touch {}) & sleep 60",
            marker.display()
        ),
        5_000,
    )
    .await?;
    // Killed at its timeout, long before its sleep would have ended.
    assert!(
        started.elapsed() < Duration::from_secs(30),
        "{:?}",
        started.elapsed()
    );
    assert_eq!(
        result,
        failed("[stdout]\nbefore\n", None, "Killed (timeout 5000ms)")
    );
    // The background job died with the step instead of running on.
    assert!(!appears(&marker, Duration::from_secs(6)).await);
    Ok(())
}

#[tokio::test]
async fn a_bash_step_leaves_nothing_running_when_it_ends() -> TestResult {
    let dir = TempDir::new()?;
    let marker = dir.path().join("late");
    let result = run(
        &format!(
            "nohup sh -c 'sleep 1; touch {}' >/dev/null 2>&1 & echo started",
            marker.display()
        ),
        10_000,
    )
    .await?;
    assert!(result.success, "{result:?}");
    assert!(!appears(&marker, Duration::from_millis(1_500)).await);
    Ok(())
}

#[tokio::test]
async fn a_bash_step_without_a_timeout_runs_to_its_end() -> TestResult {
    // Node sets no timer for a timeout of 0.
    let result = run("sleep 1.2; echo late", 0).await?;
    assert!(result.success, "{result:?}");
    assert_eq!(result.output, "[stdout]\nlate\n");
    Ok(())
}

#[tokio::test]
async fn a_bash_step_keeps_at_most_50000_bytes_of_output() -> TestResult {
    let result = run("head -c 60000 /dev/zero | tr '\\0' A", 10_000).await?;
    assert!(result.success, "{result:?}");
    assert_eq!(
        result.output,
        format!(
            "[stdout]\n{}\n... [output truncated]",
            "A".repeat(50_000 - 9)
        )
    );
    // A character the cut splits is kept as U+FFFD, as Node decodes it.
    let accents = run(
        "for i in $(seq 30000); do printf '\\303\\251'; done",
        10_000,
    )
    .await?;
    assert_eq!(
        accents.output,
        format!(
            "[stdout]\n{}\u{FFFD}\n... [output truncated]",
            "\u{e9}".repeat((50_000 - 9) / 2)
        )
    );
    Ok(())
}

#[tokio::test]
async fn a_bash_step_that_cannot_start_says_why() -> TestResult {
    let result = executor_with_path("/nonexistent")?
        .execute(&bash("echo hi", 10_000))
        .await;
    assert_eq!(result, failed("", None, "spawn bash ENOENT"));
    Ok(())
}

#[tokio::test]
async fn a_bash_step_sent_without_inputs_gets_no_input_variables() -> TestResult {
    let listing = "env | grep '^ONEUPTIME_' | sort";
    let without = executor()?
        .execute(&ClaimedRunnerJob {
            inputs: serde_json::Value::Null,
            trigger: Some("Manual".to_string()),
            ..bash(listing, 10_000)
        })
        .await;
    assert_eq!(without.output, "");
    let with = executor()?
        .execute(&ClaimedRunnerJob {
            inputs: json!({"Region": "eu"}),
            trigger: Some("Manual".to_string()),
            ..bash(listing, 10_000)
        })
        .await;
    assert_eq!(
        with.output,
        "[stdout]\nONEUPTIME_INPUTS={\"Region\":\"eu\"}\nONEUPTIME_INPUT_REGION=eu\nONEUPTIME_TRIGGER=Manual\n"
    );
    Ok(())
}

#[tokio::test]
async fn a_bash_script_the_system_cannot_hand_to_bash_says_why() -> TestResult {
    // A NUL byte cannot be passed in an argument.
    assert_eq!(
        run("echo a\0b", 10_000).await?,
        failed("", None, "spawn bash nul byte found in provided data")
    );
    Ok(())
}
