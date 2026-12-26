//! The job that is written together with a change that workflows wait for (`WorkflowsOfChange`):
//! the worker starts them with what the job holds, and tries it again where it could not.

use async_trait::async_trait;
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_db_pg::{
    DbError, InMemoryPgExecutor, PgService, PgServiceConfig, WorkflowChange,
    WorkflowTriggerEmitter, WorkflowTriggerEvent, WORKFLOWS_OF_CHANGE_JOB,
};
use ou_workers::execution::NoopBootMigrationHooks;
use ou_workers::queues::QueueName;
use ou_workers::{
    register_queue_consumers, ExecutorDeps, JobProcessOutcome, NamedJobRequest, WorkerConfig,
    WorkerRuntime,
};
use parking_lot::Mutex;
use serde_json::{json, Map};
use sqlx::postgres::PgPoolOptions;
use std::sync::Arc;
use uuid::Uuid;

/// What starts workflows, which it cannot while it is away.
#[derive(Default)]
struct Workflows {
    is_away: Mutex<bool>,
    started: Mutex<Vec<WorkflowChange>>,
}

#[async_trait]
impl WorkflowTriggerEmitter for Workflows {
    async fn emit_workflow(&self, _event: WorkflowTriggerEvent) {}

    async fn emit_change(&self, change: &WorkflowChange) -> Result<(), DbError> {
        if *self.is_away.lock() {
            return Err(DbError::Database("no connection".to_string()));
        }
        self.started.lock().push(change.clone());
        Ok(())
    }
}

#[tokio::test]
async fn a_changes_job_starts_the_workflows_that_wait_for_it(
) -> Result<(), Box<dyn std::error::Error>> {
    let workflows = Arc::new(Workflows::default());
    let config = PgServiceConfig {
        workflow_emitter: Some(workflows.clone()),
        ..PgServiceConfig::default()
    };
    let service = PgService::new(Arc::new(InMemoryPgExecutor::new()), config);
    let pool = PgPoolOptions::new().connect_lazy("postgres://localhost/unused")?;
    let cache = Arc::new(LocalCacheBackend::new(10));
    let deps = ExecutorDeps::new(pool, Arc::new(service), cache);
    let env = EnvSource::from_pairs([("WORKER_QUEUES", "all")]);
    let runtime = WorkerRuntime::in_memory(WorkerConfig::from_env(&env));
    runtime
        .boot(true, true, &NoopBootMigrationHooks, &[])
        .await?;
    register_queue_consumers(&runtime, &deps);

    let change = WorkflowChange::new(WorkflowTriggerEvent {
        table_name: "Incident".to_string(),
        trigger: "on-update".to_string(),
        record_id: Uuid::new_v4().to_string(),
        tenant_id: Some(Uuid::new_v4().to_string()),
        data: Map::from_iter([("title".to_string(), json!("Checkout is down"))]),
        is_part_of_create: false,
        heard_only_where_watched: true,
        updated_custom_fields: None,
    });
    let held = change.job().payload["data"].clone();
    let follow_ups = QueueName::RecordCreatedFollowUp;
    for (is_away, data, is_done) in [
        (true, held.clone(), false),
        (false, held, true),
        (false, json!({ "id": change.id }), false),
    ] {
        *workflows.is_away.lock() = is_away;
        let job = NamedJobRequest::one_off(follow_ups, WORKFLOWS_OF_CHANGE_JOB, data);
        runtime.enqueue_named_job(job).await?;
        let outcome = runtime.process_next_job(follow_ups).await?;
        let (succeeded, is_tried_again) = match &outcome {
            Some(JobProcessOutcome::OneOff {
                succeeded, nack, ..
            }) => (*succeeded, nack.is_some()),
            other => return Err(format!("no job was done: {other:?}").into()),
        };
        assert_eq!((succeeded, is_tried_again), (is_done, !is_done));
    }
    assert_eq!(*workflows.started.lock(), [change]);
    Ok(())
}
