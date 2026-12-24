//! What PostgreSQL's queue is given for each job a Node.js release left in one of its own.

use super::taking::NodeJob;
use crate::consumers::record_created_follow_up::RECORD_CREATED_FOLLOW_UP_JOB;
use crate::cron::HandlerError;
use crate::executors::support::{failed, ExecutorDeps};
use crate::queues::QueueName;
use chrono::{Duration, Utc};
use ou_db_pg::workspace_messaging::{
    record_created_follow_up_key, WorkspaceEventType, WorkspaceRecord,
};
use ou_db_pg::{find_table, InteractionProps, PgRow};
use ou_jobs::EnqueueJob;
use serde_json::{json, Map, Value};

/// The name a workflow's runs are queued under (`ou_workflow::run_queue::WORKFLOW_RUN_JOB_NAME`).
const WORKFLOW_RUN_JOB: &str = "Workflow:Run";

/// Where a Node.js release keeps what a run started with, by the run's log, when it is too large
/// for the job.
const RUN_ARGUMENTS_KEY_PREFIX: &str = "workflow-run-arguments-";

/// How old a record's follow-up job may be: nobody is paged for last week's incident.
const FOLLOWED_UP_WITHIN: Duration = Duration::days(1);

/// What becomes of a job of a Node.js release.
#[derive(Debug)]
pub(super) enum Carried {
    /// It goes on as this one.
    On(EnqueueJob),
    /// Nothing is left of it to do.
    Over,
    /// It is not run, and stays in Valkey, for this reason.
    Left(&'static str),
}

/// What becomes of `job`, of the queue `queue`.
pub(super) async fn carry(
    deps: &ExecutorDeps,
    queue: QueueName,
    job: NodeJob,
) -> Result<Carried, HandlerError> {
    match queue {
        QueueName::Workflow => workflow_run(deps, job).await,
        QueueName::RecordCreatedFollowUp if job.added_at < Utc::now() - FOLLOWED_UP_WITHIN => {
            Ok(Carried::Left("it is older than a day"))
        }
        _ => Ok(Carried::On(as_it_is(queue, job))),
    }
}

/// `job` with its own name and data, which the consumers of its queue read as they are.
fn as_it_is(queue: QueueName, job: NodeJob) -> EnqueueJob {
    let key = new_record(&job)
        .and_then(|record| record_created_follow_up_key(&record))
        .unwrap_or_else(|| format!("node:{}:{}", queue.as_str(), job.id));
    let mut carried = EnqueueJob::new(
        queue.as_str(),
        json!({ "jobName": job.name, "data": job.data }),
    );
    carried.max_attempts = queue.policy().retry.max_attempts;
    carried.idempotency_key = Some(key);
    carried
}

/// The new record `job` follows up on: it has one job, whoever finds that it needs it.
fn new_record(job: &NodeJob) -> Option<WorkspaceRecord> {
    let text = |name: &str| job.data.get(name).and_then(Value::as_str);
    let kind = text("recordType").and_then(WorkspaceEventType::from_table)?;
    (job.name == RECORD_CREATED_FOLLOW_UP_JOB).then_some(WorkspaceRecord::new(
        text("projectId").unwrap_or_default(),
        kind,
        text("recordId")?,
    ))
}

/// The run of a workflow that waited for a worker.
async fn workflow_run(deps: &ExecutorDeps, job: NodeJob) -> Result<Carried, HandlerError> {
    let mut data = job.data;
    let Some(log_id) = data["workflowLogId"].as_str().map(str::to_string) else {
        return Ok(Carried::Over);
    };
    // One that ran or was ended meanwhile is not run again.
    let Some(log) = scheduled_run(deps, &log_id).await? else {
        return Ok(Carried::Over);
    };
    let kept = match data["argumentsKeptOn"].as_str() {
        None => None,
        Some("RunLog") => Some(
            log.get("triggerValues")
                .and_then(Value::as_str)
                .map(str::to_string),
        ),
        Some(_) => {
            let key = format!("{RUN_ARGUMENTS_KEY_PREFIX}{log_id}");
            Some(deps.cache.get(&key).await.map_err(failed)?)
        }
    };
    if let Some(kept) = kept {
        let values = kept
            .and_then(|text| serde_json::from_str::<Value>(&text).ok())
            .filter(Value::is_object);
        let Some(values) = values else {
            return Ok(Carried::Left("what the run started with is no longer kept"));
        };
        data["data"] = values;
    }
    // Who started a test run, under the name the runner reads it by.
    data["startedByUserId"] = data["testRunStartedBy"].take();
    let queue = QueueName::Workflow;
    let mut carried = EnqueueJob::new(
        queue.as_str(),
        json!({
            "jobName": WORKFLOW_RUN_JOB,
            "isScheduledRun": false,
            "dueAt": job.added_at.to_rfc3339(),
            "data": data,
        }),
    );
    carried.max_attempts = queue.policy().retry.max_attempts;
    carried.idempotency_key = Some(log_id);
    Ok(Carried::On(carried))
}

/// The log of the run `log_id`, where it still waits for its worker.
async fn scheduled_run(deps: &ExecutorDeps, log_id: &str) -> Result<Option<PgRow>, HandlerError> {
    let Some(table) = find_table("WorkflowLog") else {
        return Ok(None);
    };
    let query = Map::from_iter([
        ("_id".to_string(), json!(log_id)),
        ("workflowStatus".to_string(), json!("Scheduled")),
    ]);
    let select = Map::from_iter([("triggerValues".to_string(), json!(true))]);
    let found = deps
        .service
        .find_by(
            table,
            query,
            Some(&select),
            None,
            0,
            1,
            &InteractionProps::root(),
            false,
        )
        .await
        .map_err(failed)?;
    Ok(found.rows.into_iter().next())
}
