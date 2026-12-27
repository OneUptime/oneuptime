//! The workflows of a test's project, and which of them a write started: as a server starts them,
//! over a real PostgreSQL.

use ou_base_api::{PgAuthResolver, PgAuthSettings};
use ou_db_pg::{PgService, WorkflowTriggerEmitter, WORKFLOWS_OF_CHANGE_JOB};
use ou_workers::PgQueueBackend;
use ou_workflow::{PgRunQueue, PgWorkflowTriggerEmitter, WORKFLOW_RUN_JOB_NAME};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

/// What a workflow without **Fields to watch** is called.
pub const ANY: &str = "any change";

/// What starts the workflows of a server's projects, whose records `records` keeps. Nobody
/// carries the runs out: they wait among the jobs.
pub fn emitter(pool: &PgPool, records: &Arc<PgService>) -> Arc<dyn WorkflowTriggerEmitter> {
    let standing =
        PgAuthResolver::with_signing_key(pool.clone(), PgAuthSettings::default(), String::new());
    let runs = PgRunQueue::new(
        pool.clone(),
        Arc::clone(records),
        Arc::new(standing),
        Arc::new(PgQueueBackend::new(pool.clone())),
    );
    Arc::new(PgWorkflowTriggerEmitter::new(pool.clone(), Arc::new(runs)))
}

/// A workflow of `project` that starts on `trigger`, for a change of the column `watched`, by
/// which it is called, or for any change.
pub async fn add_workflow(
    pool: &PgPool,
    project: Uuid,
    trigger: &str,
    watched: Option<&str>,
) -> Result<(), sqlx::Error> {
    let fields: Map<String, Value> = (watched.iter())
        .map(|column| ((*column).to_string(), json!(true)))
        .collect();
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Workflow" ("_id", "version", "projectId", "name", "slug", "isEnabled",
               "isArchived", "triggerId", "triggerArguments")
           VALUES ($1, 1, $2, $3, $4, true, false, $5, $6)"#,
    )
    .bind(id)
    .bind(project)
    .bind(watched.unwrap_or(ANY))
    .bind(id.to_string())
    .bind(trigger)
    .bind(json!({ "listen-on": fields }))
    .execute(pool)
    .await?;
    Ok(())
}

/// The runs that started since this was asked last, by the name of their workflow, each with the
/// fields it was told had changed. No job is left, and none that would start one of them again.
pub async fn started(pool: &PgPool) -> Result<Vec<(String, Value)>, sqlx::Error> {
    let jobs: Vec<Value> = sqlx::query_scalar(r#"DELETE FROM "ou_jobs" RETURNING "payload""#)
        .fetch_all(pool)
        .await?;
    let mut runs = Vec::new();
    for job in jobs {
        let data = &job["data"];
        assert_ne!(job["jobName"], WORKFLOWS_OF_CHANGE_JOB, "{data}");
        if job["jobName"] != WORKFLOW_RUN_JOB_NAME {
            continue;
        }
        let name: String =
            sqlx::query_scalar(r#"SELECT "name" FROM "Workflow" WHERE "_id"::text = $1"#)
                .bind(data["workflowId"].as_str())
                .fetch_one(pool)
                .await?;
        let changed = &data["data"]["data"]["miscData"]["updatedFields"];
        runs.push((name, changed.clone()));
    }
    runs.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(runs)
}

/// The workflows that `runs` are of.
pub fn names(runs: &[(String, Value)]) -> Vec<&str> {
    runs.iter().map(|(name, _)| name.as_str()).collect()
}
