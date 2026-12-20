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
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use std::collections::BTreeSet;
use std::time::Duration;
use uuid::Uuid;

/// Reads one cloud connection's stores' configuration and access (`DATA_SECURITY_READ_CONNECTION_JOB`).
pub const READ_CONNECTION_JOB: &str = "DataSecurity:ReadConnection";
/// Payload key carrying optional AWS account IDs for a scoped read (`CONNECTION_READ_ACCOUNT_IDS_KEY`).
pub const CONNECTION_READ_ACCOUNT_IDS_KEY: &str = "accountIds";
/// How many accounts a read's deduplication key names one by one (`ACCOUNT_IDS_NAMED_IN_READ_KEY_AT_MOST`).
const ACCOUNT_IDS_NAMED_IN_READ_KEY_AT_MOST: usize = 3;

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

/// A store, as what it names of where it is decides which accounts read it (`StoreToRead`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoreToRead {
    pub provider: Option<String>,
    pub cloud_account_number: Option<String>,
}

/// Whether `text` is a 12-digit AWS account id (`isAccountId`).
pub fn is_aws_account_id(text: &str) -> bool {
    text.len() == 12 && text.bytes().all(|byte| byte.is_ascii_digit())
}

/// The accounts a read of these stores' connection needs (`getStoreReadAccountIds`, #12694):
/// each store's own AWS account, when every one of them is an AWS store that names one; `None`
/// (read every account) otherwise.
pub fn store_read_account_ids(stores: &[StoreToRead]) -> Option<Vec<String>> {
    let mut accounts = BTreeSet::new();
    for store in stores {
        let account_id = js_trim(store.cloud_account_number.as_deref().unwrap_or_default());
        if store.provider.as_deref() != Some(super::kinds::provider::AWS)
            || !is_aws_account_id(account_id)
        {
            return None;
        }
        accounts.insert(account_id.to_string());
    }
    (!accounts.is_empty()).then(|| accounts.into_iter().collect())
}

fn accounts_key_of(account_ids: &[String]) -> String {
    if account_ids.len() <= ACCOUNT_IDS_NAMED_IN_READ_KEY_AT_MOST {
        return account_ids.join("-");
    }
    let digest = Sha256::digest(account_ids.join(",").as_bytes());
    hex::encode(digest)[..32].to_string()
}

/// `queueDataSecurityConnectionRead`: reads one cloud connection's stores' configuration and
/// access now (optionally scoped to `account_ids` on an AWS organization connection).
pub async fn queue_connection_read(
    pool: &PgPool,
    project_id: Uuid,
    cloud_connection_id: Uuid,
    account_ids: Option<&[String]>,
) -> bool {
    let normalized: Vec<String> = account_ids
        .unwrap_or(&[])
        .iter()
        .map(|id| js_trim(id).to_string())
        .filter(|id| !id.is_empty())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let mut payload = json!({
        "projectId": project_id.to_string(),
        "cloudConnectionId": cloud_connection_id.to_string(),
    });
    let (key, description) = if !normalized.is_empty() {
        let joined = normalized.join(",");
        if let Some(obj) = payload.as_object_mut() {
            obj.insert(
                CONNECTION_READ_ACCOUNT_IDS_KEY.to_string(),
                Value::String(joined),
            );
        }
        (
            format!(
                "data-security-read-accounts-{cloud_connection_id}-{}",
                accounts_key_of(&normalized)
            ),
            format!(
                "the read of connection {cloud_connection_id}'s accounts {}",
                normalized.join(", ")
            ),
        )
    } else {
        (
            format!("data-security-read-{cloud_connection_id}"),
            format!("the read of connection {cloud_connection_id}"),
        )
    };
    queue(
        pool,
        READ_CONNECTION_JOB,
        key,
        payload,
        Duration::ZERO,
        &description,
    )
    .await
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

    #[test]
    fn store_read_account_ids_scopes_only_when_every_store_is_aws_with_account() {
        let aws = |acct: &str| StoreToRead {
            provider: Some("aws".to_string()),
            cloud_account_number: Some(acct.to_string()),
        };
        assert_eq!(
            store_read_account_ids(&[
                aws("222222222222"),
                aws("111111111111"),
                aws("222222222222")
            ]),
            Some(vec!["111111111111".to_string(), "222222222222".to_string()])
        );
        assert_eq!(
            store_read_account_ids(&[
                aws("111111111111"),
                StoreToRead {
                    provider: Some("gcp".to_string()),
                    cloud_account_number: Some("111111111111".to_string()),
                },
            ]),
            None
        );
        assert_eq!(store_read_account_ids(&[aws("not-an-account")]), None);
        assert_eq!(store_read_account_ids(&[]), None);
    }
}
