//! An SSH step on the Runner, through a stand-in transport: what it asks
//! the transport for, and how the answer becomes the step's result.

use async_trait::async_trait;
use ou_config::EnvSource;
use ou_runbook::{
    ClaimedRunnerJob, RunbookStepType, RunnerConfig, RunnerJobOrigin, RunnerJobResult,
    RunnerStepExecutor, SshTransport,
};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

type Answer = Result<(i32, String, Option<String>), String>;

/// What the step asked the transport: host, port, user, command, pins.
type Asked = (String, u16, String, String, Vec<String>);

#[derive(Debug)]
struct StandIn {
    answer: Answer,
    asked: Mutex<Vec<Asked>>,
}

#[async_trait]
impl SshTransport for StandIn {
    async fn run_ssh(
        &self,
        hostname: &str,
        port: u16,
        username: &str,
        command: &str,
        pinned_host_keys: &[String],
        _timeout: Duration,
    ) -> Answer {
        self.asked.lock().push((
            hostname.to_string(),
            port,
            username.to_string(),
            command.to_string(),
            pinned_host_keys.to_vec(),
        ));
        self.answer.clone()
    }
}

async fn ssh(
    answer: Answer,
    payload: Value,
    credential: Option<Value>,
) -> Result<(RunnerJobResult, Vec<Asked>), Box<dyn std::error::Error>> {
    let transport = Arc::new(StandIn {
        answer,
        asked: Mutex::new(Vec::new()),
    });
    let mut executor = RunnerStepExecutor::new(
        RunnerConfig::from_env(&EnvSource::new())?,
        "runner-key-for-ssh-tests",
    );
    executor.ssh_transport = transport.clone();
    let result = executor
        .execute(&ClaimedRunnerJob {
            job_id: Uuid::new_v4(),
            runbook_execution_id: None,
            origin: RunnerJobOrigin::Runbook,
            step_id: "s1".to_string(),
            step_type: RunbookStepType::Ssh,
            script: String::new(),
            payload,
            credential,
            inputs: json!({}),
            trigger: None,
            timeout_in_ms: 10_000,
            lease_expires_at: None,
            secret_values: Vec::new(),
        })
        .await;
    let asked = transport.asked.lock().clone();
    Ok((result, asked))
}

#[tokio::test]
async fn an_ssh_step_signs_in_where_its_credential_says_and_checks_its_pins() -> TestResult {
    let (result, asked) = ssh(
        Ok((0, "up".to_string(), Some("SHA256:b".to_string()))),
        json!({
            "command": "uptime",
            "port": 2222,
            "hostKeys": ["SHA256:a", {"fingerprint": "SHA256:b"}, 5],
        }),
        Some(json!({"hostname": "db-1", "username": "ops"})),
    )
    .await?;
    assert_eq!(
        asked,
        vec![(
            "db-1".to_string(),
            2222,
            "ops".to_string(),
            "uptime".to_string(),
            vec!["SHA256:a".to_string(), "SHA256:b".to_string()],
        )]
    );
    assert_eq!(
        result,
        RunnerJobResult {
            success: true,
            output: "up".to_string(),
            exit_code: Some(0),
            error_message: None,
        }
    );
    Ok(())
}

#[tokio::test]
async fn an_ssh_step_says_when_the_host_key_was_not_checked_or_did_not_match() -> TestResult {
    let unchecked = "[OneUptime] The machine's host key was not checked: it presented SHA256:z.";
    let target = json!({"hostname": "db-1", "username": "ops", "command": "uptime"});
    let (quiet, _) = ssh(
        Ok((0, String::new(), Some("SHA256:z".to_string()))),
        target.clone(),
        None,
    )
    .await?;
    assert_eq!(quiet.output, unchecked);
    let (spoke, _) = ssh(
        Ok((0, "up".to_string(), Some("SHA256:z".to_string()))),
        target.clone(),
        None,
    )
    .await?;
    assert_eq!(spoke.output, format!("up\n{unchecked}"));

    let pinned = json!({"hostname": "db-1", "username": "ops", "command": "uptime", "hostKeys": ["SHA256:a"]});
    let (mismatch, _) = ssh(
        Ok((0, "up".to_string(), Some("SHA256:x".to_string()))),
        pinned,
        None,
    )
    .await?;
    assert!(!mismatch.success);
    assert!(mismatch
        .error_message
        .as_deref()
        .is_some_and(|message| message.contains("does not match any pinned host key")));
    Ok(())
}

#[tokio::test]
async fn an_ssh_step_reports_how_its_command_ended() -> TestResult {
    let target = json!({"hostname": "db-1", "username": "ops", "command": "false"});
    let (failed, _) = ssh(Ok((3, "out".to_string(), None)), target.clone(), None).await?;
    assert_eq!(
        failed,
        RunnerJobResult {
            success: false,
            output: "out".to_string(),
            exit_code: Some(3),
            error_message: Some("SSH command exited with code 3".to_string()),
        }
    );
    let (unreached, _) = ssh(Err("connection refused".to_string()), target, None).await?;
    assert_eq!(
        unreached,
        RunnerJobResult {
            success: false,
            output: String::new(),
            exit_code: None,
            error_message: Some("connection refused".to_string()),
        }
    );
    Ok(())
}
