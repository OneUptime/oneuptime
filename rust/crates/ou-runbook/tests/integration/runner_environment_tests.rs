//! What a Runner hands a step of its own environment when that environment
//! holds a name or value that is not UTF-8. Node's `process.env` decodes such
//! a variable lossily (U+FFFD) and goes on; the Runner must too.
//!
//! A test may not change its own process environment (that needs `unsafe`
//! here), so the test runs itself again in a child process whose environment
//! carries the variables, and the child runs the steps.

use ou_config::EnvSource;
use ou_runbook::{ClaimedRunnerJob, RunnerConfig, RunnerJobOrigin, RunnerStepExecutor};
use ou_runbook::{KubectlPosture, RunbookStepType};
use serde_json::json;
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::fs::PermissionsExt as _;
use std::process::Command;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Set in the child: run the steps instead of starting a child.
const CHILD_MARKER: &str = "OU_RUNBOOK_TEST_NOT_UTF8_CHILD";

fn job(step_type: RunbookStepType, script: &str, args: &[&str]) -> ClaimedRunnerJob {
    ClaimedRunnerJob {
        job_id: Uuid::new_v4(),
        runbook_execution_id: None,
        origin: RunnerJobOrigin::Runbook,
        step_id: "s1".to_string(),
        step_type,
        script: script.to_string(),
        payload: json!({ "args": args }),
        credential: (step_type == RunbookStepType::Kubectl).then(|| {
            json!({"apiServerUrl": "https://k8s.example", "token": format!("tok-{}", Uuid::new_v4().simple())})
        }),
        inputs: json!({}),
        trigger: None,
        timeout_in_ms: 10_000,
        lease_expires_at: None,
        secret_values: Vec::new(),
    }
}

/// Runs in the child, whose environment holds the variables that are not UTF-8.
async fn run_steps_with_the_process_environment() -> TestResult {
    let mut config = RunnerConfig::from_env(&EnvSource::new())?;
    config.kubectl_posture = KubectlPosture::default();
    let mut executor = RunnerStepExecutor::new(config, "runner-key-for-env-test");

    let bash = executor
        .execute(&job(
            RunbookStepType::Bash,
            "printf 'value=%s\\n' \"$OU_RUNBOOK_TEST_VALUE\"; env | grep -a NAME_OF_IT",
            &[],
        ))
        .await;
    assert!(bash.success, "{bash:?}");
    println!("bash-output:{}", bash.output.replace('\n', "|"));

    // kubectl runs with none of it (Node's closed list), and does not fail
    // for it: a stand-in prints what it was handed.
    let dir = tempfile::tempdir()?;
    let kubectl = dir.path().join("kubectl");
    std::fs::write(
        &kubectl,
        "#!/bin/sh\nprintf 'value=%s' \"$OU_RUNBOOK_TEST_VALUE\"\n",
    )?;
    std::fs::set_permissions(&kubectl, std::fs::Permissions::from_mode(0o755))?;
    executor.kubectl_binary = kubectl.to_string_lossy().into_owned();
    let kubectl_run = executor
        .execute(&job(RunbookStepType::Kubectl, "", &["get", "pods"]))
        .await;
    assert!(kubectl_run.success, "{kubectl_run:?}");
    println!("kubectl-output:{}", kubectl_run.output);
    Ok(())
}

#[tokio::test]
async fn steps_run_when_the_runner_environment_is_not_utf8() -> TestResult {
    if std::env::var_os(CHILD_MARKER).is_some() {
        return run_steps_with_the_process_environment().await;
    }

    let child = Command::new(std::env::current_exe()?)
        .args([
            "--exact",
            "runner_environment_tests::steps_run_when_the_runner_environment_is_not_utf8",
            "--nocapture",
        ])
        .env(CHILD_MARKER, "1")
        .env(
            "OU_RUNBOOK_TEST_VALUE",
            OsStr::from_bytes(&[b'f', b'o', 0xff, b'o']),
        )
        .env(OsStr::from_bytes(b"OU_RUNBOOK_\xffNAME_OF_IT"), "kept")
        .output()?;
    let stdout = String::from_utf8_lossy(&child.stdout);
    assert!(
        child.status.success(),
        "the child failed: {stdout}{}",
        String::from_utf8_lossy(&child.stderr)
    );
    // Decoded as Node decodes `process.env`: each bad byte becomes U+FFFD.
    assert!(
        stdout
            .contains("bash-output:[stdout]|value=fo\u{FFFD}o|OU_RUNBOOK_\u{FFFD}NAME_OF_IT=kept"),
        "{stdout}"
    );
    assert!(
        stdout.contains("kubectl-output:[stdout]\nvalue="),
        "{stdout}"
    );
    assert!(
        !stdout.contains("kubectl-output:[stdout]\nvalue=fo"),
        "{stdout}"
    );
    Ok(())
}

/// REGRESSION (#14472, finding 13): a setting Node's Runner read and this one ignores said
/// nothing; it is warned about at start, and only when it is set.
#[test]
fn settings_this_runner_ignores_are_warned_about_when_set() -> Result<(), Box<dyn std::error::Error>>
{
    let quiet = RunnerConfig::from_env(&EnvSource::new())?;
    assert!(!quiet.warnings.iter().any(|w| w.contains("CODE_AGENT_TYPE")));
    let config = RunnerConfig::from_env(&EnvSource::from_pairs([
        ("ONEUPTIME_RUNNER_NAME", "build-box"),
        ("CODE_AGENT_TYPE", "OpenCode"),
    ]))?;
    assert!(config
        .warnings
        .contains(&"ONEUPTIME_RUNNER_NAME is set, but this Runner does not read it.".to_string()));
    assert!(config.warnings.contains(
        &"CODE_AGENT_TYPE is set, but this Runner has one code agent, the in-house one, and ignores it."
            .to_string()
    ));
    assert!(!config
        .warnings
        .iter()
        .any(|w| w.contains("ONEUPTIME_RUNNER_DESCRIPTION")));
    Ok(())
}
