//! The queue jobs OneUptime AI's owner work is split into, and the projects its daily schedule
//! reaches (the owners' half of Node's `Server/Utils/DataSecurity/DataSecurityJobs.ts` and
//! `DataSecurityRunner.listAutomaticAiProjectIds` at `9d77202ce4e`).
//!
//! The daily schedule only decides which projects are due; each project's owner proposals are a
//! job of their own, deduplicated by the project, and so are the owner rules a few minutes after a
//! store's owners are proposed - once for all of them. Queueing is best effort: the next day's
//! schedule reaches everything anyway.

use crate::security_data_hooks::common::{enqueue, worker_job};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::HashSet;
use std::time::Duration;
use uuid::Uuid;

/// Queues the owner proposals of each project with automatic Data Security AI on, every day.
/// Not the job's name: a job's function is found by its name, and under one name the job's
/// function replaced the schedule's in Node, so the daily run read no project.
pub const PROPOSE_STORE_OWNERS_SCHEDULE: &str = "DataSecurity:ProposeStoreOwners";
/// Has OneUptime AI propose owners for one project's stores that have none.
pub const PROPOSE_STORE_OWNERS_JOB: &str = "DataSecurity:ProposeProjectStoreOwners";
/// Has OneUptime AI propose the owner rules one project's proposed owners share.
pub const PROPOSE_OWNER_RULES_JOB: &str = "DataSecurity:ProposeOwnerRules";

/// How long the owner rules wait after a store's owners are proposed (`OWNER_RULES_DELAY_IN_MS`):
/// many are proposed at once, and one look over all of them finds the rules they share.
pub const OWNER_RULES_DELAY: Duration = Duration::from_secs(3 * 60);

/// The most projects one statement of the schedule's list returns
/// (`DISCOVERY_PROJECTS_PAGE_SIZE`).
const PROJECTS_PAGE_SIZE: i64 = 1000;

async fn queue(
    pool: &PgPool,
    name: &str,
    key: String,
    payload: Value,
    delay: Duration,
    what: &str,
) -> bool {
    // A job this server does not run is not queued: its run would only fail.
    if ou_workers::not_ported::is_not_run(name) {
        return false;
    }
    let job = worker_job(name, payload, delay, Some(key));
    enqueue(
        Some(pool),
        &job,
        &format!("DataSecurity: could not queue {what}:"),
    )
    .await
}

/// `queueDataStoreOwnerProposals`: has OneUptime AI propose owners for a project's stores that
/// have none - the stores new today, or those of a cloud connection read for the first time. One
/// job per project, and one per connection's first read.
pub async fn queue_store_owner_proposals(
    pool: &PgPool,
    project_id: Uuid,
    cloud_connection_id: Option<Uuid>,
) -> bool {
    let (key, payload) = match cloud_connection_id {
        Some(connection) => (
            format!("data-security-owners-{connection}"),
            json!({
                "projectId": project_id.to_string(),
                "cloudConnectionId": connection.to_string(),
            }),
        ),
        None => (
            format!("data-security-owners-{project_id}"),
            json!({ "projectId": project_id.to_string() }),
        ),
    };
    queue(
        pool,
        PROPOSE_STORE_OWNERS_JOB,
        key,
        payload,
        Duration::ZERO,
        &format!("OneUptime AI's owners for the stores of project {project_id}"),
    )
    .await
}

/// `queueDataStoreOwnerRuleProposals`: has OneUptime AI propose the owner rules the project's
/// proposed owners share - a few minutes after a store's owners are proposed, once for all of
/// them.
pub async fn queue_owner_rule_proposals(pool: &PgPool, project_id: Uuid) -> bool {
    queue(
        pool,
        PROPOSE_OWNER_RULES_JOB,
        format!("data-security-owner-rules-{project_id}"),
        json!({ "projectId": project_id.to_string() }),
        OWNER_RULES_DELAY,
        &format!("OneUptime AI's owner rules for project {project_id}"),
    )
    .await
}

/// `buildAutomaticAiProjectsStatement`: the projects after `$1`, in id order, with OneUptime AI
/// not turned off and automatic Data Security AI on.
const AUTOMATIC_AI_PROJECTS: &str = r#"SELECT p."_id"
FROM "Project" p
WHERE p."deletedAt" IS NULL
  AND p."_id" > $1
  AND COALESCE(p."enableAi", true) = true
  AND p."enableAutomaticDataSecurityAi" = true
ORDER BY p."_id" ASC
LIMIT $2"#;

/// `listAutomaticAiProjectIds`: every project OneUptime AI's daily owner proposals are queued
/// for, a page at a time. Each run reads the project again and stops without both switches.
pub async fn automatic_ai_projects(pool: &PgPool) -> Result<Vec<Uuid>, sqlx::Error> {
    let mut projects: Vec<Uuid> = Vec::new();
    let mut listed: HashSet<Uuid> = HashSet::new();
    let mut after = Uuid::nil();
    loop {
        let page: Vec<Uuid> = sqlx::query_scalar(AUTOMATIC_AI_PROJECTS)
            .bind(after)
            .bind(PROJECTS_PAGE_SIZE)
            .fetch_all(pool)
            .await?;
        let full = i64::try_from(page.len()).unwrap_or(0) >= PROJECTS_PAGE_SIZE;
        for project in page {
            if listed.insert(project) {
                projects.push(project);
            }
            after = project;
        }
        if !full {
            return Ok(projects);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_workers::catalog::{core_job_catalog, JobKind};

    fn spec(name: &str) -> Option<&'static ou_workers::catalog::JobSpec> {
        core_job_catalog().iter().find(|spec| spec.name == name)
    }

    #[test]
    fn each_owners_job_runs_under_nodes_time_limit() {
        // `JobDictionary.setTimeoutInMs` of each job's function, and the daily cron's own.
        assert_eq!(
            spec(PROPOSE_STORE_OWNERS_JOB).map(|spec| spec.timeout_ms),
            Some(15 * 60 * 1000)
        );
        assert_eq!(
            spec(PROPOSE_OWNER_RULES_JOB).map(|spec| spec.timeout_ms),
            Some(5 * 60 * 1000)
        );
        let schedule = spec(PROPOSE_STORE_OWNERS_SCHEDULE);
        assert_eq!(schedule.map(|spec| spec.timeout_ms), Some(10 * 60 * 1000));
        assert!(matches!(
            schedule.map(|spec| spec.kind),
            Some(JobKind::ScheduledCron { .. })
        ));
        // Queued: neither is a schedule of its own.
        for job in [PROPOSE_STORE_OWNERS_JOB, PROPOSE_OWNER_RULES_JOB] {
            assert!(
                matches!(spec(job).map(|spec| spec.kind), Some(JobKind::OneOff)),
                "{job}"
            );
        }
        assert_eq!(OWNER_RULES_DELAY, Duration::from_millis(3 * 60 * 1000));
    }
}
