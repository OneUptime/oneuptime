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
/// Queues record drafting for each project with automatic Data Security AI on, every day.
pub const DRAFT_RECORDS_SCHEDULE: &str = "DataSecurity:DraftRecordsOfProcessing";
/// Has OneUptime AI draft the records of processing of one project's stores.
pub const DRAFT_RECORDS_JOB: &str = "DataSecurity:DraftRecords";
/// Hourly schedule that queues custom data type discovery for projects with proving types, and ends
/// the changes nobody works on any more.
pub const DECIDE_DATA_TYPES_SCHEDULE: &str = "DataSecurity:DecideDataTypes";
/// Has OneUptime AI discover and prove custom data types for one project.
pub const DISCOVER_DATA_TYPES_JOB: &str = "DataSecurity:DiscoverDataTypes";
/// Has OneUptime AI suggest data types for one store's unplaced fields.
pub const SUGGEST_FIELD_TYPES_JOB: &str = "DataSecurity:SuggestFieldTypes";
/// Has OneUptime AI judge one store's undecided findings.
pub const JUDGE_FINDINGS_JOB: &str = "DataSecurity:JudgeFindings";
/// Proposes scan tuning (turn off noisy data types, add scan exclusions) for one project.
pub const TUNE_SCANS_JOB: &str = "DataSecurity:TuneScans";
/// Proposes telemetry leak code fixes for one project's services and RUM applications.
pub const PROPOSE_TELEMETRY_FIXES_JOB: &str = "DataSecurity:ProposeTelemetryFixes";
/// Has OneUptime AI name the groups of one project's issues.
pub const NAME_ISSUE_GROUPS_JOB: &str = "DataSecurity:NameIssueGroups";

/// How long the owner rules wait after a store's owners are proposed (`OWNER_RULES_DELAY_IN_MS`):
/// many are proposed at once, and one look over all of them finds the rules they share.
pub const OWNER_RULES_DELAY: Duration = Duration::from_secs(3 * 60);
/// Delay before proposing scan tuning (`TUNE_SCANS_DELAY_IN_MS`).
pub const SCAN_TUNING_DELAY: Duration = Duration::from_secs(3 * 60);
/// Delay before judging a store's findings (`JUDGE_FINDINGS_DELAY_IN_MS`).
pub const JUDGE_FINDINGS_DELAY: Duration = Duration::from_secs(2 * 60);
/// Delay before discovering custom data types (`DATA_TYPE_DISCOVERY_DELAY_IN_MS`).
pub const DATA_TYPE_DISCOVERY_DELAY: Duration = Duration::from_secs(10 * 60);
/// Delay before proposing telemetry leak fixes (`TELEMETRY_FIXES_DELAY_IN_MS`).
pub const TELEMETRY_FIXES_DELAY: Duration = Duration::from_secs(2 * 60);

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

/// Has OneUptime AI name the groups of a project's issues. That is no part of their grouping,
/// which would wait for a slow model then.
pub async fn queue_group_naming(pool: &PgPool, project_id: Uuid) -> bool {
    queue(
        pool,
        NAME_ISSUE_GROUPS_JOB,
        format!("data-security-group-names-{project_id}"),
        json!({ "projectId": project_id.to_string() }),
        Duration::ZERO,
        &format!("OneUptime AI's names for the groups of issues of project {project_id}"),
    )
    .await
}

/// `queueDataSecurityRecordDrafts`: has OneUptime AI draft the record of processing of a
/// project's stores with personal data.
pub async fn queue_record_drafting(pool: &PgPool, project_id: Uuid) -> bool {
    queue(
        pool,
        DRAFT_RECORDS_JOB,
        format!("data-security-record-drafts-{project_id}"),
        json!({ "projectId": project_id.to_string() }),
        Duration::ZERO,
        &format!("OneUptime AI's record of processing drafts for project {project_id}"),
    )
    .await
}

/// `queueDataTypeDiscovery`: has OneUptime AI find a project's own data types in the fields its
/// scans could not place, and decides the drafts being proven.
pub async fn queue_data_type_discovery(pool: &PgPool, project_id: Uuid) -> bool {
    queue(
        pool,
        DISCOVER_DATA_TYPES_JOB,
        format!("data-security-data-types-{project_id}"),
        json!({ "projectId": project_id.to_string() }),
        DATA_TYPE_DISCOVERY_DELAY,
        &format!("OneUptime AI's data types for project {project_id}"),
    )
    .await
}

/// `queueDataSecurityFieldSuggestions`: asks OneUptime AI which data type each field a store's
/// last content scan could not place holds.
pub async fn queue_field_suggestions(pool: &PgPool, project_id: Uuid, data_store_id: Uuid) -> bool {
    queue(
        pool,
        SUGGEST_FIELD_TYPES_JOB,
        format!("data-security-suggest-{data_store_id}"),
        json!({
            "projectId": project_id.to_string(),
            "dataStoreId": data_store_id.to_string(),
        }),
        Duration::ZERO,
        &format!("the field suggestions of store {data_store_id}"),
    )
    .await
}

/// `queueDataSecurityFindingVerdicts`: has OneUptime AI give its verdict on the findings of one
/// store that wait for a person.
pub async fn queue_finding_verdicts(pool: &PgPool, project_id: Uuid, data_store_id: Uuid) -> bool {
    queue(
        pool,
        JUDGE_FINDINGS_JOB,
        format!("data-security-judge-{data_store_id}"),
        json!({
            "projectId": project_id.to_string(),
            "dataStoreId": data_store_id.to_string(),
        }),
        JUDGE_FINDINGS_DELAY,
        &format!("OneUptime AI's verdicts on the findings of store {data_store_id}"),
    )
    .await
}

/// `queueDataSecurityScanTuning`: has OneUptime AI propose what the project's decisions say of
/// its scans.
pub async fn queue_scan_tuning(pool: &PgPool, project_id: Uuid) -> bool {
    queue(
        pool,
        TUNE_SCANS_JOB,
        format!("data-security-tune-scans-{project_id}"),
        json!({ "projectId": project_id.to_string() }),
        SCAN_TUNING_DELAY,
        &format!("OneUptime AI's tuning of the scans of project {project_id}"),
    )
    .await
}

/// `queueTelemetryLeakFixProposals`: has OneUptime AI propose each service's telemetry fix in its
/// code.
pub async fn queue_telemetry_fixes(pool: &PgPool, project_id: Uuid) -> bool {
    queue(
        pool,
        PROPOSE_TELEMETRY_FIXES_JOB,
        format!("data-security-telemetry-fixes-{project_id}"),
        json!({ "projectId": project_id.to_string() }),
        TELEMETRY_FIXES_DELAY,
        &format!("OneUptime AI's telemetry fixes for project {project_id}"),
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
