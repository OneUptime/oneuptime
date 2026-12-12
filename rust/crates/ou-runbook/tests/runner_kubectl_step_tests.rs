//! A kubectl step on the Runner against Node's `KubectlExecutor`
//! (`packages/Runner/Services/KubectlExecutor.ts`): its argv, its run, and
//! how its result reads.

use ou_config::EnvSource;
use ou_runbook::{
    ClaimedRunnerJob, RunbookStepType, RunnerConfig, RunnerJobOrigin, RunnerJobResult,
    RunnerStepExecutor,
};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;
use std::time::{Duration, Instant};
use tempfile::TempDir;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// A Runner whose kubectl is a script with `body`, in `dir`.
fn runner_with_kubectl(
    dir: &Path,
    body: &str,
) -> Result<RunnerStepExecutor, Box<dyn std::error::Error>> {
    let kubectl = dir.join("kubectl");
    std::fs::write(&kubectl, format!("#!/bin/sh\n{body}\n"))?;
    std::fs::set_permissions(&kubectl, std::fs::Permissions::from_mode(0o755))?;
    let mut executor = RunnerStepExecutor::new(
        RunnerConfig::from_env(&EnvSource::new())?,
        "runner-key-for-kubectl-tests",
    );
    let mut env = BTreeMap::new();
    env.insert("PATH".to_string(), "/usr/bin:/bin".to_string());
    executor.base_env_override = Some(env);
    executor.kubectl_binary = kubectl.to_string_lossy().into_owned();
    Ok(executor)
}

fn kubectl(args: Value, timeout_in_ms: u64) -> ClaimedRunnerJob {
    ClaimedRunnerJob {
        job_id: Uuid::new_v4(),
        runbook_execution_id: None,
        origin: RunnerJobOrigin::Runbook,
        step_id: "s1".to_string(),
        step_type: RunbookStepType::Kubectl,
        script: String::new(),
        payload: json!({ "args": args }),
        credential: None,
        inputs: json!({}),
        trigger: None,
        timeout_in_ms,
        lease_expires_at: None,
        secret_values: Vec::new(),
    }
}

async fn run(
    body: &str,
    timeout_in_ms: u64,
) -> Result<RunnerJobResult, Box<dyn std::error::Error>> {
    let dir = TempDir::new()?;
    Ok(runner_with_kubectl(dir.path(), body)?
        .execute(&kubectl(json!(["get", "pods"]), timeout_in_ms))
        .await)
}

fn failed(output: &str, exit_code: Option<i32>, message: &str) -> RunnerJobResult {
    RunnerJobResult {
        success: false,
        output: output.to_string(),
        exit_code,
        error_message: Some(message.to_string()),
    }
}

#[tokio::test]
async fn a_kubectl_step_without_an_argv_is_refused_before_kubectl_runs() -> TestResult {
    let dir = TempDir::new()?;
    let marker = dir.path().join("ran");
    let runner = runner_with_kubectl(dir.path(), &format!("touch {}", marker.display()))?;
    for args in [
        Value::Null,
        json!([]),
        json!("get pods"),
        // A word that is not a string is not dropped: the command it
        // belongs to is refused whole.
        json!(["delete", 5, "pod", "web"]),
    ] {
        assert_eq!(
            runner.execute(&kubectl(args.clone(), 10_000)).await,
            failed("", None, "Kubectl job arrived without an argv to run."),
            "{args}"
        );
    }
    assert!(!marker.exists());
    Ok(())
}

#[tokio::test]
async fn a_kubectl_step_reports_each_stream_apart() -> TestResult {
    assert_eq!(
        run("echo pods; echo warning >&2", 10_000).await?,
        RunnerJobResult {
            success: true,
            output: "[stdout]\npods\n\n[stderr]\nwarning\n".to_string(),
            exit_code: Some(0),
            error_message: None,
        }
    );
    // A NUL byte is kept as U+FFFD.
    assert_eq!(
        run("printf 'a\\000b'", 10_000).await?.output,
        "[stdout]\na\u{FFFD}b"
    );
    Ok(())
}

#[tokio::test]
async fn a_failing_kubectl_step_gives_kubectls_reason() -> TestResult {
    assert_eq!(
        run(
            "echo first >&2; echo '  Error from server (Forbidden): no  ' >&2; echo >&2; exit 1",
            10_000
        )
        .await?,
        failed(
            "[stderr]\nfirst\n  Error from server (Forbidden): no  \n\n",
            Some(1),
            "Exit code 1: Error from server (Forbidden): no"
        )
    );
    assert_eq!(
        run("exit 2", 10_000).await?,
        failed("", Some(2), "Exit code 2")
    );
    assert_eq!(
        run("kill -TERM $$", 10_000).await?,
        failed("", None, "Exit code ?")
    );
    // The reason is capped at 500 characters.
    let long = run("printf 'E%.0s' $(seq 600) >&2; exit 1", 10_000).await?;
    assert_eq!(
        long.error_message,
        Some(format!("Exit code 1: {}...", "E".repeat(500)))
    );
    Ok(())
}

#[tokio::test]
async fn a_kubectl_step_is_killed_at_its_timeout() -> TestResult {
    let started = Instant::now();
    assert_eq!(
        run("echo partial; sleep 30", 1_000).await?,
        failed("[stdout]\npartial\n", None, "Killed (timeout 1000ms)")
    );
    assert!(started.elapsed() < Duration::from_secs(5));
    // Killed without a word: the API server is likely out of reach.
    assert_eq!(
        run("sleep 30", 1_000).await?,
        failed(
            "",
            None,
            "Killed (timeout 1000ms): kubectl produced no output at all, so the Kubernetes API server is probably unreachable from this Runner. Check the API server address, the network path from the Runner (firewall, egress policy, proxy settings) and the CA certificate."
        )
    );
    // No timeout for 0.
    assert!(run("sleep 1.2", 0).await?.success);
    Ok(())
}

#[tokio::test]
async fn a_kubectl_step_keeps_the_end_of_stderr_and_cuts_stdout_to_fit() -> TestResult {
    let result = run(
        "head -c 1000100 /dev/zero | tr '\\0' a; printf 'x%.0s' $(seq 20000) >&2; echo END >&2",
        30_000,
    )
    .await?;
    let stderr = format!("{}END\n", "x".repeat(8_000 - 4));
    let stderr_section = format!("[stderr]\n... [earlier stderr truncated]\n{stderr}");
    let budget = 1_000_000 - stderr_section.len() - 1 - 9;
    assert_eq!(
        result.output,
        format!(
            "[stdout]\n{}\n... [output truncated: stdout cut at {budget} bytes; stderr follows]\n{stderr_section}",
            "a".repeat(budget)
        )
    );
    assert!(result.success);
    // Cut alone, stdout says nothing follows it.
    let alone = run("head -c 1000100 /dev/zero | tr '\\0' b", 30_000).await?;
    assert_eq!(
        alone.output,
        format!(
            "[stdout]\n{}\n... [output truncated: stdout cut at 999991 bytes]",
            "b".repeat(999_991)
        )
    );
    Ok(())
}

#[tokio::test]
async fn a_kubectl_step_that_cannot_start_says_why() -> TestResult {
    let dir = TempDir::new()?;
    let mut runner = runner_with_kubectl(dir.path(), "exit 0")?;
    runner.kubectl_binary = dir.path().join("missing").to_string_lossy().into_owned();
    assert_eq!(
        runner.execute(&kubectl(json!(["get", "pods"]), 10_000)).await,
        failed(
            "",
            None,
            "kubectl is not installed on this Runner. Use the oneuptime/runner image (which bundles kubectl) or install kubectl on the host."
        )
    );
    let not_executable = dir.path().join("not-executable");
    std::fs::write(&not_executable, "")?;
    runner.kubectl_binary = not_executable.to_string_lossy().into_owned();
    assert_eq!(
        runner
            .execute(&kubectl(json!(["get", "pods"]), 10_000))
            .await,
        failed("", None, "spawn kubectl EACCES")
    );
    Ok(())
}
