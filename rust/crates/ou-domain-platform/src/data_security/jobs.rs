//! The queue jobs Data Security's work is split into (Node's
//! `Server/Utils/DataSecurity/DataSecurityJobs.ts` at `9d77202ce4e`).
//!
//! The schedules only decide what is due; each piece of work - one project, one store, one
//! connection - is a job of its own, deduplicated by what it is about and keeping the latest
//! asked for, so a person saving five settings in a row queues one evaluation. Queueing is best
//! effort: the scheduled runs reach everything anyway. Nothing is queued for a job this server
//! does not run yet (`ou_workers::not_ported`).

use crate::security_data_hooks::common::{enqueue, worker_job};
use crate::security_data_hooks::data_security_jobs::queue_data_security_evaluation;
pub use crate::security_data_hooks::data_security_jobs::DATA_SECURITY_EVALUATE_PROJECT_JOB as EVALUATE_PROJECT_JOB;
use chrono::{DateTime, SecondsFormat, Utc};
use ou_database_agent::js::js_trim;
use ou_database_agent::rows::js_date_parse;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::time::Duration;
use uuid::Uuid;

/// Finds a project's stores in inventory, the Database product and the service map.
pub const DISCOVER_PROJECT_JOB: &str = "DataSecurity:DiscoverProject";
/// Assesses the exposure a Critical issue opened a security case for.
pub const ASSESS_EXPOSURE_JOB: &str = "DataSecurity:AssessExposure";
/// Emails a store's owners about issues held for OneUptime AI's analysis.
pub const NOTIFY_OWNERS_JOB: &str = "DataSecurity:NotifyOwners";
/// Has OneUptime AI work on one issue that opened, or opened again.
pub const AI_EVALUATE_ISSUE_JOB: &str = "DataSecurity:AiEvaluateIssue";

/// How long a store's owners' email waits, at a time, for OneUptime AI's work on the issues it is
/// about (`OWNER_NOTICE_WAIT_IN_MS`).
pub const OWNER_NOTICE_WAIT: Duration = Duration::from_secs(60);
/// How long it waits at most since the issues opened (`OWNER_NOTICE_MAX_WAIT_IN_MS`): then it
/// goes, with whatever analysis there is.
pub const OWNER_NOTICE_MAX_WAIT: Duration = Duration::from_secs(10 * 60);
/// Groups a project's issues by what made them.
pub const GROUP_ISSUES_JOB: &str = "DataSecurity:GroupIssues";
/// Samples one store's content.
pub const SCAN_STORE_JOB: &str = "DataSecurity:ScanStore";
/// Scans one project's telemetry (logs, traces, exceptions, AI calls, RUM, metrics).
pub const SCAN_PROJECT_TELEMETRY_JOB: &str = "DataSecurity:ScanProjectTelemetry";

/// How long the grouping waits after an evaluation (`GROUP_ISSUES_DELAY_IN_MS`): a connection's
/// read evaluates the project, then its scans do again, and one look after them groups what all
/// of them opened.
pub const GROUP_ISSUES_DELAY: Duration = Duration::from_secs(30);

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

/// `queueDataSecurityDiscovery`.
pub async fn queue_discovery(pool: &PgPool, project_id: Uuid) -> bool {
    queue(
        pool,
        DISCOVER_PROJECT_JOB,
        format!("data-security-discover-{project_id}"),
        json!({ "projectId": project_id.to_string() }),
        Duration::ZERO,
        &format!("the discovery of project {project_id}"),
    )
    .await
}

/// `queueDataStoreScan`: samples one store's content, now rather than at its next scheduled scan.
pub async fn queue_store_scan(pool: &PgPool, project_id: Uuid, data_store_id: Uuid) -> bool {
    queue(
        pool,
        SCAN_STORE_JOB,
        format!("data-security-scan-{data_store_id}"),
        json!({
            "projectId": project_id.to_string(),
            "dataStoreId": data_store_id.to_string(),
        }),
        Duration::ZERO,
        &format!("the scan of store {data_store_id}"),
    )
    .await
}

/// `queueDataSecurityEvaluation`.
pub async fn queue_evaluation(pool: &PgPool, project_id: Uuid) -> bool {
    queue_data_security_evaluation(Some(pool), &project_id.to_string()).await
}

/// `queueDataSecurityTelemetryScan`: scans one project's telemetry for sensitive data.
pub async fn queue_telemetry_scan(pool: &PgPool, project_id: Uuid) -> bool {
    queue(
        pool,
        SCAN_PROJECT_TELEMETRY_JOB,
        format!("data-security-telemetry-{project_id}"),
        json!({ "projectId": project_id.to_string() }),
        Duration::ZERO,
        &format!("the telemetry scan of project {project_id}"),
    )
    .await
}

/// `queueDataSecurityIssueGrouping`: queued by each evaluation, a little after it.
pub async fn queue_issue_grouping(pool: &PgPool, project_id: Uuid) -> bool {
    queue(
        pool,
        GROUP_ISSUES_JOB,
        format!("data-security-group-issues-{project_id}"),
        json!({ "projectId": project_id.to_string() }),
        GROUP_ISSUES_DELAY,
        &format!("the grouping of the issues of project {project_id}"),
    )
    .await
}

/// `queueDataSecurityExposureAssessment`: one job per case - a second exposure joining the case
/// while it waits is assessed with it.
pub async fn queue_exposure_assessment(
    pool: &PgPool,
    project_id: Uuid,
    security_case_id: Uuid,
    issue_id: Uuid,
) -> bool {
    queue(
        pool,
        ASSESS_EXPOSURE_JOB,
        format!("data-security-exposure-{security_case_id}"),
        json!({
            "projectId": project_id.to_string(),
            "securityCaseId": security_case_id.to_string(),
            "dataSecurityIssueId": issue_id.to_string(),
        }),
        Duration::ZERO,
        &format!("the exposure assessment of security case {security_case_id}"),
    )
    .await
}

/// `queueDataSecurityAiEvaluation`: has OneUptime AI work on an issue that opened, or opened
/// again - one job per issue, so an issue that flaps while its job waits is worked on once.
pub async fn queue_ai_evaluation(pool: &PgPool, project_id: Uuid, issue_id: Uuid) -> bool {
    queue(
        pool,
        AI_EVALUATE_ISSUE_JOB,
        format!("data-security-ai-{issue_id}"),
        json!({
            "projectId": project_id.to_string(),
            "dataSecurityIssueId": issue_id.to_string(),
        }),
        Duration::ZERO,
        &format!("OneUptime AI's work on issue {issue_id}"),
    )
    .await
}

/// `queueDataSecurityOwnerNotice`: the email a store's owners get about issues that opened on
/// it, held while OneUptime AI works on them - one job per store and batch of issues, and one per
/// wait. False when it could not be queued: the caller sends the email now instead.
pub async fn queue_owner_notice(pool: &PgPool, notice: &HeldOwnerNotice) -> bool {
    let batch = format!(
        "{}-{}",
        notice.data_store_id,
        notice.opened_at.timestamp_millis()
    );
    let issue_ids: Vec<String> = notice.issue_ids.iter().map(Uuid::to_string).collect();
    queue(
        pool,
        NOTIFY_OWNERS_JOB,
        format!("data-security-owner-notice-{batch}-{}", notice.attempt),
        json!({
            "projectId": notice.project_id.to_string(),
            "dataStoreId": notice.data_store_id.to_string(),
            "issueIds": issue_ids.join(","),
            "openedAt": notice.opened_at.to_rfc3339_opts(SecondsFormat::Millis, true),
            "attempt": notice.attempt.to_string(),
        }),
        OWNER_NOTICE_WAIT,
        &format!("the owners' email of store {}", notice.data_store_id),
    )
    .await
}

/// A store's owners' email, held while OneUptime AI works on its new issues
/// (`HeldOwnerNotice`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeldOwnerNotice {
    /// The project.
    pub project_id: Uuid,
    /// The store.
    pub data_store_id: Uuid,
    /// The issues.
    pub issue_ids: Vec<Uuid>,
    /// When they opened: what the longest wait is counted from.
    pub opened_at: DateTime<Utc>,
    /// How many times it waited already.
    pub attempt: u32,
}

impl HeldOwnerNotice {
    /// `readHeldOwnerNotice`: a held notice as its job's payload carries it.
    pub fn read(payload: &Value) -> Option<Self> {
        let text = |key: &str| {
            payload
                .get(key)
                .and_then(Value::as_str)
                .map(js_trim)
                .unwrap_or_default()
        };
        let id = |key: &str| Uuid::parse_str(text(key)).ok();
        let issue_ids: Vec<Uuid> = text("issueIds")
            .split(',')
            .filter_map(|id| Uuid::parse_str(js_trim(id)).ok())
            .collect();
        if issue_ids.is_empty() {
            return None;
        }
        // `Number(attempt)`, a whole number above zero, else the first.
        let attempt = text("attempt")
            .parse::<f64>()
            .ok()
            .filter(|attempt| {
                attempt.fract() == 0.0 && *attempt >= 1.0 && *attempt <= f64::from(u32::MAX)
            })
            .map_or(1, |attempt| {
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let attempt = attempt as u32;
                attempt
            });
        Some(Self {
            project_id: id("projectId")?,
            data_store_id: id("dataStoreId")?,
            issue_ids,
            opened_at: DateTime::from_timestamp_millis(js_date_parse(text("openedAt"))?)?,
            attempt,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_held_notice_is_read_as_node_queued_it() {
        let (project, store) = (Uuid::new_v4(), Uuid::new_v4());
        let issues = [Uuid::new_v4(), Uuid::new_v4()];
        let payload = json!({
            "projectId": project.to_string(),
            "dataStoreId": store.to_string(),
            "issueIds": format!("{}, {},nope", issues[0], issues[1]),
            "openedAt": "2026-12-17T08:00:00.000Z",
            "attempt": "2",
        });
        let notice = HeldOwnerNotice::read(&payload);
        assert_eq!(
            notice.as_ref().map(|n| (n.project_id, n.data_store_id)),
            Some((project, store))
        );
        assert_eq!(notice.as_ref().map(|n| n.attempt), Some(2));
        assert_eq!(notice.map(|n| n.issue_ids), Some(issues.to_vec()));
        assert_eq!(
            HeldOwnerNotice::read(&json!({ "projectId": project.to_string() })),
            None
        );
    }
}
