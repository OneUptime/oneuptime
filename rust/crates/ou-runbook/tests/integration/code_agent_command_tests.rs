//! The code agent's run_command tool against Node's
//! (`packages/Runner/CodeAgents/InHouseCodeAgent.ts`, toolRunCommand).

use ou_runbook::code_agent::describe_command_timeout;
use ou_runbook::{
    CodeAgentError, ReproductionStateMachine, RunnerSandboxConfig, RunnerSandboxDriver,
    SecretRedactor, WorkingCopy, WorkspaceToolRuntime,
};
use serde_json::json;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use tempfile::TempDir;

type TestResult = Result<(), Box<dyn std::error::Error>>;

async fn runtime(dir: &Path) -> Result<WorkspaceToolRuntime, CodeAgentError> {
    WorkspaceToolRuntime::new(
        WorkingCopy::open(dir).await?,
        RunnerSandboxDriver::new(RunnerSandboxConfig::default()),
        Arc::new(SecretRedactor::new()),
    )
}

async fn run_command(runtime: &mut WorkspaceToolRuntime, command: &str) -> (String, bool) {
    let mut repro = ReproductionStateMachine::new(false, None);
    runtime
        .execute_tool(
            "run_command",
            &json!({ "command": command }),
            false,
            &mut repro,
        )
        .await
}

#[tokio::test]
async fn a_failing_command_is_a_result_the_model_reads() -> TestResult {
    // Node: a command's exit code is a result, not a failure of the tool.
    let dir = TempDir::new()?;
    let mut runtime = runtime(dir.path()).await?;
    assert_eq!(
        run_command(&mut runtime, "echo built; echo broken >&2; exit 3").await,
        ("Exit code: 3\nbuilt\nbroken".to_string(), false)
    );
    assert_eq!(
        run_command(&mut runtime, "true").await,
        ("Exit code: 0".to_string(), false)
    );
    // A command killed by a signal has no exit code.
    assert_eq!(
        run_command(&mut runtime, "echo going; kill -9 $$").await,
        ("Exit code: unknown\ngoing".to_string(), false)
    );
    Ok(())
}

#[tokio::test]
async fn a_command_out_of_time_is_a_result_that_says_what_to_do() -> TestResult {
    let dir = TempDir::new()?;
    // Five seconds, so that what the command prints first is printed before
    // its time is up however loaded the machine is.
    let mut runtime = runtime(dir.path())
        .await?
        .with_command_timeout(Duration::from_secs(5));
    assert_eq!(
        run_command(&mut runtime, "echo started; sleep 60").await,
        (
            "Command timed out after 5 seconds, the longest a command may run here. Run a \
             smaller part of it, such as one test file or one package. If the whole of it \
             must run, say so in your summary: the project's Time Limit per Command (Project \
             Settings → AI → AI Features → More settings → Limits per run) lets a command run \
             for up to 120 minutes.\nstarted"
                .to_string(),
            false
        )
    );
    Ok(())
}

#[test]
fn a_time_limit_reads_as_node_writes_it() {
    for (timeout, words) in [
        (Duration::from_millis(400), "0 seconds"),
        (Duration::from_secs(1), "1 second"),
        (Duration::from_millis(1500), "2 seconds"),
        (Duration::from_secs(30), "30 seconds"),
        (Duration::from_secs(60), "1 minute"),
        (Duration::from_secs(90), "90 seconds"),
        (Duration::from_secs(120), "2 minutes"),
    ] {
        assert_eq!(describe_command_timeout(timeout), words);
    }
}

#[tokio::test]
async fn a_command_gets_the_runners_environment_without_its_secrets() -> TestResult {
    // Node gives a command the Runner's environment less its own settings and the
    // pipeline's git credentials, with CI=true (getCodeFixCommandEnvironment). Each
    // test runs in a process of its own, so these stay here.
    std::env::set_var("CODE_AGENT_PROBE", "visible");
    std::env::set_var("ONEUPTIME_RUNNER_PROBE_KEY", "runner-secret");
    std::env::set_var("ONEUPTIME_GIT_ACCESS_TOKEN", "git-secret");
    let dir = TempDir::new()?;
    let mut runtime = runtime(dir.path()).await?;
    assert_eq!(
        run_command(
            &mut runtime,
            "echo \"probe=$CODE_AGENT_PROBE runner=$ONEUPTIME_RUNNER_PROBE_KEY \
             git=$ONEUPTIME_GIT_ACCESS_TOKEN ci=$CI\""
        )
        .await,
        (
            "Exit code: 0\nprobe=visible runner= git= ci=true".to_string(),
            false
        )
    );
    Ok(())
}
