//! A Kubernetes step on the Runner against Node's `prepareStep` and
//! `KubectlScriptExecutor` (`packages/Runner/Services/RunbookExecutor.ts`,
//! `KubectlScriptExecutor.ts`): a kubectl script runs as a Bash step does,
//! with the kubeconfig the server sent, or with the Runner's own access when
//! it sent none.

use ou_config::EnvSource;
use ou_runbook::{
    ClaimedRunnerJob, RunbookStepType, RunnerConfig, RunnerJobOrigin, RunnerJobResult,
    RunnerStepExecutor,
};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;
use tempfile::TempDir;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// A Runner whose host has its own kubeconfig, writing its private
/// directories in `work_dir`.
fn runner(work_dir: &Path) -> Result<RunnerStepExecutor, Box<dyn std::error::Error>> {
    let mut executor = RunnerStepExecutor::new(
        RunnerConfig::from_env(&EnvSource::new())?,
        "runner-key-for-kubernetes-tests",
    );
    let env = BTreeMap::from([
        ("PATH".to_string(), "/usr/bin:/bin".to_string()),
        ("KUBECONFIG".to_string(), "/host/kubeconfig".to_string()),
        (
            "ONEUPTIME_RUNNER_KEY".to_string(),
            "runner-own-key".to_string(),
        ),
    ]);
    executor.base_env_override = Some(env);
    executor.work_dir = Some(work_dir.to_path_buf());
    Ok(executor)
}

fn kubernetes(payload: Value, credential: Option<Value>) -> ClaimedRunnerJob {
    ClaimedRunnerJob {
        job_id: Uuid::new_v4(),
        runbook_execution_id: None,
        origin: RunnerJobOrigin::Runbook,
        step_id: "s1".to_string(),
        step_type: RunbookStepType::Kubernetes,
        script: String::new(),
        payload,
        credential,
        inputs: json!({ "region": "eu-west" }),
        trigger: None,
        timeout_in_ms: 10_000,
        lease_expires_at: None,
        secret_values: Vec::new(),
    }
}

/// A kubeconfig credential, its text made when the test runs.
fn kubeconfig_credential() -> (Value, String) {
    let kubeconfig = format!("apiVersion: v1\nkind: Config\n# {}\n", Uuid::new_v4());
    (
        json!({ "credentialType": "Kubeconfig", "kubeconfig": kubeconfig }),
        kubeconfig,
    )
}

/// What the script saw: its KUBECONFIG, that file's text and mode, its
/// directory's mode, an input, and whether the Runner's key reached it.
const RECORDING_SCRIPT: &str = r#"
printf '%s' "$KUBECONFIG" > "$RECORD/path"
cat "$KUBECONFIG" > "$RECORD/config" 2>/dev/null
stat -c %a "$KUBECONFIG" > "$RECORD/mode" 2>/dev/null
stat -c %a "$(dirname "$KUBECONFIG")" > "$RECORD/dir-mode" 2>/dev/null
printf '%s' "${ONEUPTIME_INPUT_REGION-}|${ONEUPTIME_RUNNER_KEY-unset}" > "$RECORD/env"
echo ran
"#;

fn recording(record: &Path) -> Value {
    json!({ "script": format!("RECORD='{}'\n{RECORDING_SCRIPT}", record.display()) })
}

fn read(record: &Path, name: &str) -> String {
    std::fs::read_to_string(record.join(name)).unwrap_or_default()
}

fn refused(message: &str) -> RunnerJobResult {
    RunnerJobResult {
        success: false,
        output: String::new(),
        structured_output: None,
        exit_code: None,
        error_message: Some(message.to_string()),
    }
}

#[tokio::test]
async fn a_kubectl_script_reads_the_kubeconfig_it_was_handed_from_a_private_file() -> TestResult {
    let dir = TempDir::new()?;
    let record = dir.path().join("record");
    std::fs::create_dir(&record)?;
    let work_dir = dir.path().join("work");
    std::fs::create_dir(&work_dir)?;
    let (credential, kubeconfig) = kubeconfig_credential();

    let result = runner(&work_dir)?
        .execute(&kubernetes(recording(&record), Some(credential)))
        .await;

    assert_eq!(
        result,
        RunnerJobResult {
            success: true,
            output: "[stdout]\nran\n".to_string(),
            structured_output: None,
            exit_code: Some(0),
            error_message: None,
        }
    );
    let path = read(&record, "path");
    assert!(
        path.starts_with(&format!("{}/oneuptime-kubectl/job-", work_dir.display()))
            && path.ends_with("/config"),
        "{path}"
    );
    assert_eq!(read(&record, "config"), kubeconfig);
    assert_eq!(read(&record, "mode").trim(), "600");
    assert_eq!(read(&record, "dir-mode").trim(), "700");
    // The run's inputs reach it as a Bash step's do; the Runner's key never.
    assert_eq!(read(&record, "env"), "eu-west|unset");
    // Nothing of the kubeconfig is left once the step ends, in the Runner's
    // kubeconfig directory, which only its user may enter.
    let parent = work_dir.join("oneuptime-kubectl");
    assert_eq!(std::fs::read_dir(&parent)?.count(), 0);
    assert_eq!(
        std::fs::metadata(&parent)?.permissions().mode() & 0o777,
        0o700
    );
    assert_eq!(std::fs::read_dir(&work_dir)?.count(), 1);
    Ok(())
}

#[tokio::test]
async fn a_kubectl_script_with_no_kubeconfig_uses_the_runners_own_access() -> TestResult {
    let dir = TempDir::new()?;
    let record = dir.path().join("record");
    std::fs::create_dir(&record)?;

    let result = runner(dir.path())?
        .execute(&kubernetes(recording(&record), None))
        .await;

    assert!(result.success, "{result:?}");
    assert_eq!(read(&record, "path"), "/host/kubeconfig");
    Ok(())
}

#[tokio::test]
async fn a_kubernetes_step_runs_only_what_node_runs() -> TestResult {
    let dir = TempDir::new()?;
    let record = dir.path().join("record");
    std::fs::create_dir(&record)?;
    let runner = runner(dir.path())?;
    let api_credential = json!({ "apiServerUrl": "https://k8s.example:6443", "token": "t" });
    let action = json!({ "action": "scale", "resource": "deployment/web", "replicas": 3 });

    let cases = [
        // A credential that is no kubeconfig would leave the script on the
        // Runner's own access: a cluster the step never named.
        (
            kubernetes(recording(&record), Some(api_credential.clone())),
            "This kubectl step was handed a credential that is not a kubeconfig, so it was not run.",
        ),
        (
            kubernetes(
                recording(&record),
                Some(json!({ "credentialType": "Kubeconfig", "kubeconfig": "  " })),
            ),
            "This kubectl step was handed a credential that is not a kubeconfig, so it was not run.",
        ),
        // A step written as an API action acts with the credential the
        // server resolved, which it must have been sent; one that names no
        // workload kind Node knows (a blank script is no script) is refused
        // before anything is sent.
        (
            kubernetes(action.clone(), None),
            "Kubernetes step arrived without its credential.",
        ),
        (
            kubernetes(Value::Null, Some(api_credential.clone())),
            "Kubernetes step arrived without its instructions.",
        ),
        (
            kubernetes(action, Some(api_credential.clone())),
            "Unsupported workload kind: ",
        ),
        (
            kubernetes(json!({ "script": "  \n" }), Some(api_credential)),
            "Unsupported workload kind: ",
        ),
    ];
    for (job, message) in cases {
        assert_eq!(runner.execute(&job).await, refused(message), "{job:?}");
    }
    // None of them ran the script.
    assert_eq!(std::fs::read_dir(&record)?.count(), 0);
    Ok(())
}

#[tokio::test]
async fn a_kubeconfig_that_cannot_be_written_is_said_so() -> TestResult {
    let dir = TempDir::new()?;
    let record = dir.path().join("record");
    std::fs::create_dir(&record)?;
    let (credential, _) = kubeconfig_credential();

    // A temporary directory that is a file: no directory can be made in it.
    let file = dir.path().join("a-file");
    std::fs::write(&file, "")?;
    let result = runner(&file)?
        .execute(&kubernetes(recording(&record), Some(credential.clone())))
        .await;
    assert!(
        result.error_message.as_deref().is_some_and(
            |message| message.starts_with("Could not prepare the kubeconfig for this step: ")
        ) && !result.success,
        "{result:?}"
    );

    // A link where the Runner's kubeconfig directory belongs: nothing is
    // written where it leads (Node's words).
    let work_dir = dir.path().join("work");
    let elsewhere = dir.path().join("elsewhere");
    std::fs::create_dir(&work_dir)?;
    std::fs::create_dir(&elsewhere)?;
    std::os::unix::fs::symlink(&elsewhere, work_dir.join("oneuptime-kubectl"))?;
    let result = runner(&work_dir)?
        .execute(&kubernetes(recording(&record), Some(credential)))
        .await;
    assert_eq!(
        result,
        refused(&format!(
            "Could not prepare the kubeconfig for this step: {}/oneuptime-kubectl exists but is not a directory (a symlink or file is in its place).",
            work_dir.display()
        ))
    );
    assert_eq!(std::fs::read_dir(&elsewhere)?.count(), 0);
    assert_eq!(std::fs::read_dir(&record)?.count(), 0);
    Ok(())
}
