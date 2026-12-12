//! What the Runner holds secret never shows in a `{:?}`: a log line or an
//! error that prints one of its values must not print its key, a step's
//! credential or the secrets a step was handed.

use ou_config::EnvSource;
use ou_runbook::{
    ClaimedRunnerJob, CodeFixBackendClient, RunnerConfig, RunnerIngestClient, RunnerStepExecutor,
    SecretRedactor,
};
use serde_json::json;
use std::collections::BTreeMap;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[test]
fn what_the_runner_holds_secret_is_never_printed() -> TestResult {
    // Made at run time: neither is a credential anywhere.
    let runner_key = format!("runner-key-{}", Uuid::new_v4());
    let secret = format!("step-secret-{}", Uuid::new_v4());

    let mut env = EnvSource::new();
    env.set("ONEUPTIME_RUNNER_ID", Uuid::new_v4().to_string());
    env.set("ONEUPTIME_RUNNER_KEY", runner_key.clone());
    let config = RunnerConfig::from_env(&env)?;
    let job_id = Uuid::new_v4();
    let job: ClaimedRunnerJob = serde_json::from_value(json!({
        "jobId": job_id,
        "stepId": "restart-web",
        "stepType": "Bash",
        "script": format!("echo {secret}"),
        "payload": { "token": secret },
        "credential": { "password": secret },
        "inputs": { "password": secret },
        "secretValues": [secret],
    }))?;
    let mut executor = RunnerStepExecutor::new(config.clone(), runner_key.clone());
    executor.base_env_override = Some(BTreeMap::from([(
        "ONEUPTIME_RUNNER_KEY".to_string(),
        runner_key.clone(),
    )]));
    let ingest = RunnerIngestClient::new("http://127.0.0.1:9", job_id, runner_key.clone())?;
    let backend = CodeFixBackendClient::new("http://127.0.0.1:9", "runner", runner_key.clone())?;
    let redactor = SecretRedactor::new();
    redactor.set_runner_key(Some(runner_key.clone()));
    redactor.register(&secret, "PASSWORD");

    let printed = [
        format!("{config:?}"),
        format!("{job:?}"),
        format!("{executor:?}"),
        format!("{ingest:?}"),
        format!("{backend:?}"),
        format!("{redactor:?}"),
    ];
    for shown in &printed {
        assert!(!shown.contains(&runner_key), "the Runner's key: {shown}");
        assert!(!shown.contains(&secret), "a step's secret: {shown}");
    }
    // What names each is still there.
    assert!(printed[1].contains(&job_id.to_string()) && printed[1].contains("restart-web"));
    assert!(printed[0].contains("oneuptime_url") && printed[2].contains("kubectl_binary"));
    assert!(printed[3].contains("127.0.0.1:9") && printed[4].contains("127.0.0.1:9"));
    assert!(printed[5].contains("registered: 1"));
    Ok(())
}
