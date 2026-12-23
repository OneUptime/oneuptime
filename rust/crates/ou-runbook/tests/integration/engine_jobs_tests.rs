//! Which job an agent is handed, what it is handed with it, and what an
//! agent that holds a job may still do with it.

use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_runbook::engine::EngineError;
use ou_runbook::{
    AiCommandQuotaKind, Runbook, RunbookExecutionEngine, RunbookStep, RunbookStepType,
    RunbookTriggerType, RunnerJobOrigin, RunnerJobResult, RunnerJobStatus, StartRunbookRequest,
};
use serde_json::json;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const RUNBOOK_ONLY: &[RunnerJobOrigin] = &[RunnerJobOrigin::Runbook];

struct Jobs {
    engine: RunbookExecutionEngine,
    project_id: Uuid,
    now: DateTime<Utc>,
}

fn jobs() -> Jobs {
    let (engine, _queue) = RunbookExecutionEngine::in_memory();
    Jobs {
        engine,
        project_id: Uuid::new_v4(),
        now: Utc::now(),
    }
}

fn step(step_type: RunbookStepType, runner_id: Option<Uuid>) -> RunbookStep {
    RunbookStep {
        id: "work".to_string(),
        name: "Do the work".to_string(),
        step_type,
        script: "echo working".to_string(),
        payload: json!({}),
        runner_id,
        resource_ai_agent_id: None,
        cluster_identifier: None,
        resource_identifier: None,
        external_mcp_server_id: None,
        secret_variable_names: Vec::new(),
        claim_timeout_ms: None,
        timeout_in_ms: 0,
        continue_on_error: false,
        order: None,
        require_approval_before_running: false,
        require_approval: false,
    }
}

impl Jobs {
    /// Runs a one-step runbook until it waits on its step's job, sent at `at`.
    async fn park(
        &self,
        step: RunbookStep,
        at: DateTime<Utc>,
    ) -> Result<Uuid, Box<dyn std::error::Error>> {
        let runbook = Runbook {
            id: Uuid::new_v4(),
            project_id: self.project_id,
            name: "Restart the API".to_string(),
            is_enabled: true,
            is_webhook_enabled: false,
            webhook_secret_key: None,
            steps: vec![step],
            next_scheduled_run_at: None,
            schedule_interval_secs: None,
        };
        self.engine.upsert_runbook(runbook.clone());
        let execution = self
            .engine
            .start_execution(
                StartRunbookRequest {
                    runbook_id: runbook.id,
                    project_id: self.project_id,
                    trigger_type: RunbookTriggerType::Manual,
                    trigger_details: None,
                    inputs_body: None,
                    raw_body_len: None,
                    incident_id: None,
                    alert_id: None,
                    scheduled_maintenance_id: None,
                    triggered_by_user_id: None,
                },
                at,
            )
            .await?;
        let parked = self.engine.run_execution(execution.id, at).await?;
        Ok(parked.step_executions[0]
            .runner_job_id
            .ok_or("the step sent no job")?)
    }

    /// An AI command for `runner_id` or a dedicated agent, queued at `at`.
    fn ai_command(
        &self,
        step_type: RunbookStepType,
        runner_id: Option<Uuid>,
        kubernetes_ai_agent_id: Option<Uuid>,
        at: DateTime<Utc>,
    ) -> Result<Uuid, Box<dyn std::error::Error>> {
        Ok(self
            .engine
            .enqueue_ai_job(
                self.project_id,
                RunnerJobOrigin::AiRemediation,
                step_type,
                AiCommandQuotaKind::AiRemediation,
                "ai".to_string(),
                "kubectl get pods".to_string(),
                json!({}),
                runner_id,
                kubernetes_ai_agent_id,
                None,
                Some("prod".to_string()),
                None,
                60_000,
                at,
            )?
            .job_id)
    }

    fn claim(
        &self,
        runner_id: Uuid,
        is_global_runner: bool,
        origins: &[RunnerJobOrigin],
        step_types: &[RunbookStepType],
        cluster_identifier: Option<&str>,
    ) -> Option<Uuid> {
        self.engine
            .claim_next_runner_job(
                runner_id,
                is_global_runner,
                false,
                origins,
                step_types,
                cluster_identifier,
                self.now,
            )
            .map(|(job, _)| job.job_id)
    }
}

#[tokio::test]
async fn a_runner_is_handed_its_own_jobs_oldest_first() -> TestResult {
    let j = jobs();
    let runner = Uuid::new_v4();
    let other_runner = Uuid::new_v4();
    let newer = j
        .park(step(RunbookStepType::Bash, Some(runner)), j.now)
        .await?;
    let older = j
        .park(
            step(RunbookStepType::Bash, Some(runner)),
            j.now - ChronoDuration::seconds(5),
        )
        .await?;
    j.park(step(RunbookStepType::Bash, Some(other_runner)), j.now)
        .await?;

    // Not a type it asked for: nothing.
    let javascript_only = [RunbookStepType::JavaScript];
    assert_eq!(
        j.claim(runner, false, RUNBOOK_ONLY, &javascript_only, None),
        None
    );
    let bash = [RunbookStepType::Bash];
    assert_eq!(
        j.claim(runner, false, RUNBOOK_ONLY, &bash, None),
        Some(older)
    );
    assert_eq!(
        j.claim(runner, false, RUNBOOK_ONLY, &bash, None),
        Some(newer)
    );
    // What it holds is not handed again, and another Runner's is not its.
    assert_eq!(j.claim(runner, false, RUNBOOK_ONLY, &bash, None), None);
    Ok(())
}

#[tokio::test]
async fn a_global_runner_is_handed_only_what_global_runners_run() -> TestResult {
    let j = jobs();
    let global_runner = Uuid::new_v4();
    let project_runner = Uuid::new_v4();
    // A JavaScript step of the project's own Runner, a Bash step with no
    // Runner, and an AI command: none of them a global Runner's.
    j.park(
        step(RunbookStepType::JavaScript, Some(project_runner)),
        j.now,
    )
    .await?;
    j.park(step(RunbookStepType::Bash, None), j.now).await?;
    j.ai_command(RunbookStepType::JavaScript, None, None, j.now)?;
    let global = j
        .park(step(RunbookStepType::JavaScript, None), j.now)
        .await?;

    let origins = [RunnerJobOrigin::Runbook, RunnerJobOrigin::AiRemediation];
    let types = [RunbookStepType::JavaScript, RunbookStepType::Bash];
    assert_eq!(
        j.claim(global_runner, true, &origins, &types, None),
        Some(global)
    );
    assert_eq!(j.claim(global_runner, true, &origins, &types, None), None);
    Ok(())
}

#[tokio::test]
async fn a_kubectl_step_goes_only_to_a_runner_of_its_cluster() -> TestResult {
    let j = jobs();
    let runner = Uuid::new_v4();
    let mut kubectl = step(RunbookStepType::Kubectl, Some(runner));
    kubectl.cluster_identifier = Some("prod".to_string());
    let job = j.park(kubectl, j.now).await?;
    let types = [RunbookStepType::Kubectl];
    assert_eq!(
        j.claim(runner, false, RUNBOOK_ONLY, &types, Some("staging")),
        None
    );
    assert_eq!(j.claim(runner, false, RUNBOOK_ONLY, &types, None), None);
    assert_eq!(
        j.claim(runner, false, RUNBOOK_ONLY, &types, Some("prod")),
        Some(job)
    );
    Ok(())
}

#[tokio::test]
async fn a_clusters_ai_agent_is_handed_its_oldest_command_first() -> TestResult {
    let j = jobs();
    let agent = Uuid::new_v4();
    let newer = j.ai_command(RunbookStepType::Kubectl, None, Some(agent), j.now)?;
    let older = j.ai_command(
        RunbookStepType::Kubectl,
        None,
        Some(agent),
        j.now - ChronoDuration::seconds(5),
    )?;
    let claim = || {
        j.engine
            .claim_next_dedicated_ai_agent_job(agent, true, "prod", j.now)
            .map(|job| job.job_id)
    };
    assert_eq!(claim(), Some(older));
    assert_eq!(claim(), Some(newer));
    assert_eq!(claim(), None);
    Ok(())
}

#[tokio::test]
async fn a_job_is_handed_only_the_secrets_its_project_has() -> TestResult {
    let j = jobs();
    let runner = Uuid::new_v4();
    j.engine
        .set_project_secret(j.project_id, "DB_PASSWORD", "hunter2");
    j.engine.set_project_secret(j.project_id, "EMPTY", "");
    let mut psql = step(RunbookStepType::Bash, Some(runner));
    psql.script = "psql -W {{variables.DB_PASSWORD}} -c '{{variables.EMPTY}}'".to_string();
    psql.payload = json!({
        "auth": "{{variables.DB_PASSWORD}}",
        "list": ["user:{{variables.DB_PASSWORD}}", "plain"],
        "port": 5432,
        "tls": true,
        "proxy": null,
    });
    psql.secret_variable_names = vec![
        "DB_PASSWORD".to_string(),
        "EMPTY".to_string(),
        "NOT_SET".to_string(),
    ];
    j.park(psql, j.now).await?;
    let (job, secrets) = j
        .engine
        .claim_next_runner_job(
            runner,
            false,
            false,
            RUNBOOK_ONLY,
            &[RunbookStepType::Bash],
            None,
            j.now,
        )
        .ok_or("no job handed")?;
    assert_eq!(secrets.script, "psql -W hunter2 -c ''");
    assert_eq!(
        secrets.payload,
        json!({
            "auth": "hunter2",
            "list": ["user:hunter2", "plain"],
            "port": 5432,
            "tls": true,
            "proxy": null,
        })
    );
    // Only a value there is to hide is hidden; a secret the project does
    // not have is handed over as nothing. (Node refuses such a step at
    // claim - the variables port is a follow-up.)
    assert_eq!(secrets.secret_values, vec!["hunter2".to_string()]);
    assert_eq!(job.resolved_secret_values, vec!["hunter2".to_string()]);
    // The stored job keeps its placeholders.
    assert!(job.script.contains("{{variables.DB_PASSWORD}}"));
    Ok(())
}

#[tokio::test]
async fn an_agent_whose_run_was_cancelled_is_refused_and_its_result_ignored() -> TestResult {
    let j = jobs();
    let runner = Uuid::new_v4();
    let job = j
        .park(step(RunbookStepType::Bash, Some(runner)), j.now)
        .await?;
    let bash = [RunbookStepType::Bash];
    assert_eq!(j.claim(runner, false, RUNBOOK_ONLY, &bash, None), Some(job));
    assert_eq!(j.engine.heartbeat_job(job, runner, j.now)?, None);
    let execution_id = j
        .engine
        .get_job(job)
        .and_then(|held| held.runbook_execution_id)
        .ok_or("job has no run")?;
    j.engine
        .cancel_execution(execution_id, j.project_id, None, j.now)?;
    assert_eq!(
        j.engine.get_job(job).map(|held| held.status),
        Some(RunnerJobStatus::Cancelled)
    );
    assert!(matches!(
        j.engine.heartbeat_job(job, runner, j.now),
        Err(EngineError::ExecutionNotFound)
    ));
    let late = RunnerJobResult {
        success: true,
        output: "restarted anyway".to_string(),
        structured_output: None,
        exit_code: Some(0),
        error_message: None,
    };
    assert!(
        !j.engine
            .submit_job_result(job, runner, None, late, j.now)
            .await?
    );
    Ok(())
}

#[tokio::test]
async fn an_agent_cannot_report_for_another_agents_job() -> TestResult {
    let j = jobs();
    let runner = Uuid::new_v4();
    let stranger = Uuid::new_v4();
    let job = j
        .park(step(RunbookStepType::Bash, Some(runner)), j.now)
        .await?;
    assert_eq!(
        j.claim(runner, false, RUNBOOK_ONLY, &[RunbookStepType::Bash], None),
        Some(job)
    );
    let forged = RunnerJobResult {
        success: true,
        output: "all good".to_string(),
        structured_output: None,
        exit_code: Some(0),
        error_message: None,
    };
    assert!(matches!(
        j.engine
            .submit_job_result(job, stranger, None, forged, j.now)
            .await,
        Err(EngineError::ExecutionNotFound)
    ));
    assert!(matches!(
        j.engine.heartbeat_job(job, stranger, j.now),
        Err(EngineError::ExecutionNotFound)
    ));
    assert_eq!(
        j.engine.get_job(job).map(|held| held.status),
        Some(RunnerJobStatus::Claimed)
    );
    Ok(())
}

#[tokio::test]
async fn an_ai_command_queued_before_ai_was_turned_off_is_failed_at_claim() -> TestResult {
    // AiCommandKillSwitch.getClaimRefusal, read as the job leaves
    // OneUptime: failed (RunnerJobService.submitResult), never served.
    let j = jobs();
    let runner = Uuid::new_v4();
    let agent = Uuid::new_v4();
    let for_runner = j.ai_command(RunbookStepType::Bash, Some(runner), None, j.now)?;
    let for_agent = j.ai_command(RunbookStepType::Kubectl, None, Some(agent), j.now)?;
    j.engine
        .kill_switch
        .set_project_ai_enabled(j.project_id, false);

    let origins = [RunnerJobOrigin::AiRemediation];
    assert_eq!(
        j.claim(runner, false, &origins, &[RunbookStepType::Bash], None),
        None
    );
    assert_eq!(
        j.engine
            .claim_next_dedicated_ai_agent_job(agent, true, "prod", j.now)
            .map(|job| job.job_id),
        None
    );
    for job_id in [for_runner, for_agent] {
        let job = j.engine.get_job(job_id).ok_or("job gone")?;
        assert_eq!(job.status, RunnerJobStatus::Failed);
        let result = job.result.ok_or("no result")?;
        assert!(!result.success);
        assert_eq!(result.output, "");
        assert_eq!(
            result.error_message.as_deref(),
            Some("OneUptime AI was turned off for this project (Enable AI) before this command left OneUptime, so its agent did not run it.")
        );
    }
    Ok(())
}

#[tokio::test]
async fn an_agent_holding_an_ai_command_when_ai_is_turned_off_is_told_to_stop() -> TestResult {
    // RunnerJobService.getStopReasonOfHeldJob: the lease is still renewed,
    // so the agent reports what it did, and it is told why to stop.
    let j = jobs();
    let runner = Uuid::new_v4();
    let job = j.ai_command(RunbookStepType::Bash, Some(runner), None, j.now)?;
    let origins = [RunnerJobOrigin::AiRemediation];
    assert_eq!(
        j.claim(runner, false, &origins, &[RunbookStepType::Bash], None),
        Some(job)
    );
    assert_eq!(j.engine.heartbeat_job(job, runner, j.now)?, None);
    j.engine
        .kill_switch
        .set_project_ai_enabled(j.project_id, false);
    assert_eq!(
        j.engine.heartbeat_job(job, runner, j.now)?.as_deref(),
        Some("OneUptime AI was turned off for this project (Enable AI) while its agent held this command.")
    );
    let held = j.engine.get_job(job).ok_or("job gone")?;
    assert_eq!(held.status, RunnerJobStatus::Running);
    assert_eq!(
        held.lease_expires_at,
        Some(j.now + ChronoDuration::seconds(30))
    );
    Ok(())
}

fn report(success: bool, output: &str) -> RunnerJobResult {
    RunnerJobResult {
        success,
        output: output.to_string(),
        structured_output: None,
        exit_code: Some(if success { 0 } else { 1 }),
        error_message: None,
    }
}

#[tokio::test]
async fn only_the_agent_that_claimed_a_job_may_report_on_it() -> TestResult {
    // Node holds a heartbeat and a result to the job's assignedAgentId
    // (RunnerJobService.heartbeatJob, submitResult): the agent that
    // claimed it, not any agent a job without a Runner of its own might
    // have gone to.
    let j = jobs();
    let claimer = Uuid::new_v4();
    let other_global_runner = Uuid::new_v4();
    let step_job = j
        .park(step(RunbookStepType::JavaScript, None), j.now)
        .await?;
    // A report on a job nobody holds yet is not taken.
    assert!(
        !j.engine
            .submit_job_result(step_job, claimer, None, report(true, "early"), j.now)
            .await?
    );
    assert_eq!(
        j.claim(
            claimer,
            true,
            RUNBOOK_ONLY,
            &[RunbookStepType::JavaScript],
            None
        ),
        Some(step_job)
    );

    let agent = Uuid::new_v4();
    let other_agent = Uuid::new_v4();
    let command = j.ai_command(RunbookStepType::Kubectl, None, Some(agent), j.now)?;
    assert_eq!(
        j.engine
            .claim_next_dedicated_ai_agent_job(agent, true, "prod", j.now)
            .map(|job| job.job_id),
        Some(command)
    );

    for (job, holder, stranger) in [
        (step_job, claimer, other_global_runner),
        (command, agent, other_agent),
    ] {
        assert!(matches!(
            j.engine.heartbeat_job(job, stranger, j.now),
            Err(EngineError::ExecutionNotFound)
        ));
        assert!(matches!(
            j.engine
                .submit_job_result(job, stranger, None, report(false, "forged"), j.now)
                .await,
            Err(EngineError::ExecutionNotFound)
        ));
        assert_eq!(j.engine.heartbeat_job(job, holder, j.now)?, None);
        assert!(
            j.engine
                .submit_job_result(job, holder, None, report(true, "done"), j.now)
                .await?
        );
        let finished = j.engine.get_job(job).ok_or("job gone")?;
        assert_eq!(finished.status, RunnerJobStatus::Completed);
        assert_eq!(
            finished.result.map(|result| result.output).as_deref(),
            Some("done")
        );
    }
    Ok(())
}
