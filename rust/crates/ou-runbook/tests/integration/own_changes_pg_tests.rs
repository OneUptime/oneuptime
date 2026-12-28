//! What OneUptime itself changed is recorded as a change once it ended (Node's
//! `OwnChangeRecorder`), on live stores: a runbook's run, also one that another server cancelled
//! while its first step ran, and a command OneUptime AI ran, when its agent's result is stored.

use super::private_record_runs_pg_tests::row;
use async_trait::async_trait;
use chrono::Utc;
use ou_cache::LocalCacheBackend;
use ou_db_ch::ClickHouseClient;
use ou_db_pg::InteractionProps;
use ou_runbook::{
    InMemoryRunbookQueue, PgRunbookStore, RunbookExecutionEngine, RunbookJobExecutor, RunbookStep,
    RunbookTriggerType, RunnerJobResult, StartRunbookRequest, WorkerStepExecutor,
};
use ou_telemetry::OwnChanges;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::sync::Arc;
use std::time::{Duration, Instant};
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn succeeded() -> RunnerJobResult {
    RunnerJobResult {
        success: true,
        output: "Status: 200 OK".to_string(),
        structured_output: None,
        exit_code: Some(0),
        error_message: None,
    }
}

/// Runs an HTTP step, while which the other server that it holds cancels the run.
#[derive(Debug)]
struct Worker(Option<(PgPool, Arc<RunbookExecutionEngine>)>);

#[async_trait]
impl WorkerStepExecutor for Worker {
    async fn execute_http_step(&self, _step: &RunbookStep) -> RunnerJobResult {
        if let Some((pool, other_server)) = &self.0 {
            let cancelled = cancel_what_runs(pool, other_server).await;
            assert!(cancelled.is_ok(), "{cancelled:?}");
        }
        succeeded()
    }

    async fn execute_ai_step(
        &self,
        _step: &RunbookStep,
        _inputs: &Map<String, Value>,
    ) -> RunnerJobResult {
        succeeded()
    }
}

async fn cancel_what_runs(pool: &PgPool, server: &RunbookExecutionEngine) -> TestResult {
    let run = sqlx::query(
        r#"SELECT "_id", "projectId" FROM "RunbookExecution" WHERE "status" = 'Running'"#,
    )
    .fetch_one(pool)
    .await?;
    let (run, project) = (run.try_get("_id")?, run.try_get("projectId")?);
    server
        .cancel_execution(run, project, &InteractionProps::root(), Utc::now())
        .await?;
    Ok(())
}

/// The titles of the changes recorded so far, once there are `count` of them.
async fn titles(clickhouse: &ClickHouseClient, count: usize) -> TestResult<Vec<String>> {
    let given_up = Instant::now() + Duration::from_secs(20);
    loop {
        let changes: Vec<Value> = clickhouse
            .query_json_rows("SELECT title FROM ChangeEventV1 ORDER BY title")
            .await?;
        if changes.len() >= count || Instant::now() > given_up {
            return Ok(changes
                .iter()
                .filter_map(|change| change["title"].as_str())
                .map(str::to_string)
                .collect());
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn a_run_and_a_command_of_oneuptime_ai_are_changes_once_they_ended() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch, clickhouse) =
        ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse_tables(&["ChangeEventV1"]).await?);
    let claims = Arc::new(LocalCacheBackend::new(100));
    let changes = OwnChanges::new(pool.clone(), clickhouse.clone(), claims);
    let store = Arc::new(PgRunbookStore::new(pool.clone()).with_own_changes(changes));
    let project = row(&pool, "Project", json!({ "name": "Acme", "slug": "acme" })).await?;

    let server = |worker: Worker| {
        let queue = Arc::new(InMemoryRunbookQueue::new());
        let engine = RunbookExecutionEngine::new(queue, Arc::new(worker));
        Arc::new(engine.with_pg_store(Arc::clone(&store)))
    };
    let other_server = server(Worker(None));
    for (name, worker) in [
        ("Flush cache", Worker(None)),
        (
            "Drain node",
            Worker(Some((pool.clone(), Arc::clone(&other_server)))),
        ),
    ] {
        let engine = server(worker);
        let runbook = json!({
            "projectId": project, "name": name, "slug": name, "isEnabled": true,
            "steps": [{ "id": "call", "title": "Call the API", "type": "HttpRequest", "order": 1 }],
        });
        let runbook = row(&pool, "Runbook", runbook).await?;
        engine.upsert_runbook(store.get_runbook(runbook).await?.ok_or("no runbook")?);
        let run = engine
            .start_execution(
                StartRunbookRequest {
                    runbook_id: runbook,
                    project_id: project,
                    trigger_type: RunbookTriggerType::Manual,
                    trigger_details: None,
                    inputs_body: None,
                    raw_body_len: None,
                    incident_id: None,
                    alert_id: None,
                    scheduled_maintenance_id: None,
                    triggered_by_user_id: None,
                },
                Utc::now(),
            )
            .await?;
        RunbookJobExecutor::with_pg_store(engine, Arc::clone(&store))
            .execute_by_id(run.id)
            .await
            .map_err(|error| error.to_string())?;
    }
    assert_eq!(
        titles(&clickhouse, 2).await?,
        [
            r#"Runbook "Drain node" was cancelled"#,
            r#"Runbook "Flush cache" ran"#,
        ]
    );

    let agent = Uuid::new_v4();
    for origin in ["AiInvestigation", "Runbook", "AiRemediation"] {
        let job = json!({
            "projectId": project, "stepId": "ai-command-1", "stepType": "Bash", "origin": origin,
            "status": "Running", "script": "systemctl restart nginx", "payload": {},
            "timeoutInMs": 1000, "runsOnGlobalRunner": false, "assignedAgentId": agent,
            "claimDeadlineAt": Utc::now(), "claimedAt": Utc::now(),
        });
        let job = row(&pool, "RunnerJob", job).await?;
        let stored = store
            .submit_job_result(job, agent, &succeeded(), Utc::now())
            .await?;
        assert_eq!(stored, Some(None), "{origin}");
    }
    assert_eq!(
        titles(&clickhouse, 3).await?,
        [
            "OneUptime AI ran systemctl restart nginx",
            r#"Runbook "Drain node" was cancelled"#,
            r#"Runbook "Flush cache" ran"#,
        ]
    );
    Ok(())
}
