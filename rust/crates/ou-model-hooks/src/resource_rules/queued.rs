//! The job that applies its project's rules to a new resource when whoever made it did not: the
//! server stopped, or the database did not answer. It is queued in the transaction that writes the
//! resource, waits while the rules are applied, and is taken back once they are. The rules of a
//! new monitor are part of what its own follow-up job does ([`crate::record_follow_up`]).

use super::*;
use ou_db_pg::job_with_record::JobWithRecord;
use sqlx::PgConnection;
use std::time::Duration;

/// Applies its project's rules to a new resource. `ou-workers` runs it.
pub const APPLY_RULES_JOB: &str = "ResourceRules:ApplyToNewResource";

/// How long whoever makes a resource has to apply its rules.
const HELD_FOR: Duration = Duration::from_secs(45);

/// The job of the new resource `id` of `kind`; none for a monitor.
fn job_of(kind: &RuledResource, project_id: &str, id: &str) -> Option<JobWithRecord> {
    (kind.table != "Monitor").then(|| JobWithRecord {
        queue: "Worker",
        idempotency_key: format!("new-resource-rules:{}:{id}", kind.table),
        payload: json!({
            "jobName": APPLY_RULES_JOB,
            "data": { "table": kind.table, "projectId": project_id, "recordId": id },
        }),
        held_for: HELD_FOR,
    })
}

/// Queues the job of a resource that ingest or discovery makes with SQL of its own, on the
/// connection and in the transaction that writes it. [`apply_rules_to_discovered_resource`] is
/// called once that is committed. A table whose rules this engine does not apply is passed over.
///
/// # Errors
///
/// When the job cannot be written. The resource is not to be written then either.
pub async fn queue_rules_of_discovered_resource(
    conn: &mut PgConnection,
    table: &str,
    project_id: &str,
    id: &str,
) -> Result<(), sqlx::Error> {
    match ruled_resource(table).and_then(|kind| job_of(kind, project_id, id)) {
        Some(job) => job.queue_on(conn).await,
        None => Ok(()),
    }
}

/// Ends the job of a resource whose rules `applied` says of how it went: it is taken back, or runs
/// at once where a step failed that may go better. Where neither can be written it runs by itself,
/// and adds what is not there yet.
pub(super) async fn end_job(
    pool: &PgPool,
    kind: &RuledResource,
    (project_id, id): (Uuid, Uuid),
    applied: &Result<(), DbError>,
) {
    let Some(job) = job_of(kind, &project_id.to_string(), &id.to_string()) else {
        return;
    };
    let ended = match applied {
        Err(error) if !error.is_refusal() => job.let_go(pool).await,
        _ => job.take_back(pool).await,
    };
    if let Err(error) = ended {
        tracing::warn!(
            resource_id = %id,
            "The job that applies {} rules runs by itself: it could not be ended: {error}",
            kind.noun,
        );
    }
}

/// Runs the job, which was told `data`.
///
/// # Errors
///
/// When a rule could not be applied, and may be at another try.
pub async fn apply_queued_rules(
    pool: &PgPool,
    service: &PgService,
    dashboard_url: &DashboardUrl,
    data: &Value,
) -> Result<(), DbError> {
    let text = |key: &str| data.get(key).and_then(Value::as_str);
    let id = |key: &str| text(key).and_then(|id| Uuid::try_parse(id).ok());
    let kind = text("table").and_then(ruled_resource);
    let (Some(kind), Some(project_id), Some(id)) = (kind, id("projectId"), id("recordId")) else {
        return Err(DbError::BadData(
            "The job does not say which new resource it is for.".to_string(),
        ));
    };
    match apply_rules_to_new_resource(pool, service, dashboard_url, kind, project_id, id).await {
        Err(error) if !error.is_refusal() => Err(error),
        _ => Ok(()),
    }
}

/// Queues the job of each resource of `kind` that is created through its table.
#[derive(Debug)]
pub(super) struct RulesJobHooks {
    pub(super) kind: &'static RuledResource,
}

#[async_trait]
impl ModelHooks for RulesJobHooks {
    async fn on_create_permitted(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
    ) -> Result<(), DbError> {
        // The job of a monitor's own hooks goes on with all of its create.
        if on_create.job.is_some() {
            return Ok(());
        }
        let create_by = &on_create.create_by;
        let read = |column: &str| create_by.data.get(column).and_then(read_id);
        let project_id = read("projectId").or_else(|| create_by.props.normalized_tenant_id());
        if let (Some(project_id), Some(id)) = (project_id, read("_id")) {
            on_create.job = job_of(self.kind, &project_id, &id);
        }
        Ok(())
    }
}
