//! An issue's alert, resolved once the issue is no longer open, and what OneUptime AI proposed
//! for it, settled (Node's `Server/Utils/DataSecurity/DataSecurityIssueAlerts.ts`, and
//! `onIssuesClosed` of `Server/Utils/AI/DataSecurity/DataSecurityAiProposals.ts` with the
//! statements of `DataSecurityAiProposalService.ts`, at `9d77202ce4e`).
//!
//! A Critical issue can raise an alert, which pages whoever is on call until somebody
//! acknowledges it. The alert is about the issue, so it ends with it: nobody is paged for an
//! exposure that is closed. Its security case and its incident stay as they are.
//!
//! What closes an issue that has an alert queues a job in the same transaction
//! ([`EndsItsAlert`], [`jobs_of_deleted_issues`]), and the job resolves the alert. One that cannot
//! be resolved is tried again for a quarter of an hour, and then the issue's timeline says so
//! (#18835). An issue that is open again by then keeps its alert.

use super::checks::NO_OWNER;
use super::feed::{write_issue_line, IssueLine, GREEN_500, RED_500};
use super::opened_issues::{MOST_ISSUES, TRIED_AGAIN_AFTER_MS};
use super::reconciler::status;
use crate::security_data_hooks::common::{id_of, text_of};
use crate::security_event_alerting::{unresolved_state_ids, SecurityRecordKind};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_db_pg::job_with_record::JobWithRecord;
use ou_db_pg::list_order::in_list_order;
use ou_db_pg::writes_with_record::WritesWithRecord;
use ou_db_pg::{find_table, DbError, InteractionProps, PgRow, PgService, PostgresErrorTranslator};
use ou_markdown::{FeedMarkdown, MarkdownArg};
use ou_workers::queues::QueueName;
use ou_workers::JOB_BACKOFF_DELAY_FIELD;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sqlx::{PgConnection, PgPool};
use std::collections::HashMap;
use std::time::Duration;
use uuid::Uuid;

/// Resolves the alerts of issues that are no longer open.
pub const ISSUES_CLOSED_JOB: &str = "DataSecurity:IssuesClosed";

/// The most open alerts one resolution reads (`LIMIT_PER_PROJECT`).
const LIMIT_PER_PROJECT: i64 = 10_000;

/// What an alert that is where a change would put it is answered with.
const ALREADY_THERE: &str = "Alert state cannot be same as previous state.";

/// `getDataSecurityIssueFingerprint`: what everything Data Security opens elsewhere for an issue
/// carries, to be found again by.
pub fn issue_fingerprint(issue_id: Uuid) -> String {
    format!("data-security-issue:{issue_id}")
}

/// An issue that is no longer open (`ClosedDataSecurityIssue`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClosedIssue {
    /// The issue.
    pub issue_id: Uuid,
    /// Why, finishing "the issue is no longer open: ...".
    pub why: String,
}

/// Issues that closed, as the job that resolves their alerts is told of them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IssuesClosed {
    /// The project.
    pub project_id: Uuid,
    /// The issues.
    pub issues: Vec<ClosedIssue>,
}

impl IssuesClosed {
    fn job(&self, name: impl std::fmt::Display) -> JobWithRecord {
        let mut payload = json!({ "jobName": ISSUES_CLOSED_JOB, "data": self });
        payload[JOB_BACKOFF_DELAY_FIELD] = json!(TRIED_AGAIN_AFTER_MS);
        JobWithRecord {
            queue: QueueName::Worker.as_str(),
            idempotency_key: format!("data-security-issues-closed-{name}"),
            payload,
            held_for: Duration::ZERO,
        }
    }
}

/// Queues, in the transaction that closes an issue, the job that resolves its alert, if it has
/// one.
#[derive(Debug, Clone, Copy)]
pub(crate) struct EndsItsAlert {
    /// Why it closes, finishing "the issue is no longer open: ...".
    pub(crate) why: &'static str,
}

#[async_trait]
impl WritesWithRecord for EndsItsAlert {
    fn columns(&self) -> &'static [&'static str] {
        &["_id", "projectId", "dataStoreId", "status", "alertId"]
    }

    async fn write(
        &self,
        connection: &mut PgConnection,
        before: &PgRow,
        after: &PgRow,
    ) -> Result<(), DbError> {
        let (was, is) = (text_of(before, "status"), text_of(after, "status"));
        let id = |column: &str| Uuid::parse_str(&id_of(after, column)?).ok();
        let (Some(issue_id), Some(project_id), Some(store_id), Some(_)) =
            (id("_id"), id("projectId"), id("dataStoreId"), id("alertId"))
        else {
            return Ok(());
        };
        if was == is || is == Some(status::OPEN) {
            return Ok(());
        }
        let why = self.why.to_string();
        let closed = IssuesClosed {
            project_id,
            issues: vec![ClosedIssue { issue_id, why }],
        };
        let job = closed.job(store_id);
        job.gather_on(connection, &["data", "issues"], MOST_ISSUES)
            .await
            .map_err(|error| {
                PostgresErrorTranslator::translate_sqlx(&error, Some("DataSecurityIssue"))
            })
    }
}

/// The jobs that resolve the alerts of `issues`, which go with their stores, for the delete that
/// takes them.
pub(crate) fn jobs_of_deleted_issues(
    project_id: Uuid,
    issues: &[Uuid],
    why: &str,
) -> Vec<JobWithRecord> {
    let most = usize::try_from(MOST_ISSUES).unwrap_or(1);
    let job_of = |issues: &[Uuid]| {
        let closed = issues.iter().map(|&issue_id| ClosedIssue {
            issue_id,
            why: why.to_string(),
        });
        let closed = IssuesClosed {
            project_id,
            issues: closed.collect(),
        };
        closed.job(Uuid::new_v4())
    };
    issues.chunks(most).map(job_of).collect()
}

/// Runs the job: resolves the open alerts of the issues that are not open, and says so on the
/// timeline of each that is there still. How many it resolved.
///
/// # Errors
///
/// When an alert could not be resolved and may be with another try. On the last one its issue's
/// timeline says so.
pub(super) async fn run(
    service: &PgService,
    pool: &PgPool,
    closed: &IssuesClosed,
    is_last_try: bool,
) -> Result<u64, String> {
    let ids: Vec<Uuid> = closed.issues.iter().map(|issue| issue.issue_id).collect();
    // The issues that are there still, and whether each is open.
    let there: Vec<(Uuid, bool)> = sqlx::query_as(
        r#"SELECT issue."_id", issue."status" = $2 AND store."_id" IS NOT NULL
           FROM "DataSecurityIssue" issue
           LEFT JOIN "DataStore" store
             ON store."_id" = issue."dataStoreId" AND store."deletedAt" IS NULL
           WHERE issue."_id" = ANY($1) AND issue."deletedAt" IS NULL"#,
    )
    .bind(&ids)
    .bind(status::OPEN)
    .fetch_all(pool)
    .await
    .map_err(|error| error.to_string())?;
    let there: HashMap<Uuid, bool> = there.into_iter().collect();
    let by_fingerprint: HashMap<String, &ClosedIssue> = closed
        .issues
        .iter()
        .filter(|issue| there.get(&issue.issue_id) != Some(&true))
        .map(|issue| (issue_fingerprint(issue.issue_id), issue))
        .collect();
    if by_fingerprint.is_empty() {
        return Ok(0);
    }
    let project_id = closed.project_id;
    let (mut resolved, mut failed) = (0, None);
    for (alert_id, fingerprint) in open_alerts(service, pool, project_id, &by_fingerprint).await? {
        let Some(issue) = by_fingerprint.get(&fingerprint).copied() else {
            continue;
        };
        let (event_type, color, line) = match resolve(
            service, pool, project_id, alert_id, &issue.why,
        )
        .await
        {
            Ok(()) => {
                resolved += 1;
                let line = FeedMarkdown::template(
                    &[
                        "Its alert was resolved, so nobody is paged for it any more: ",
                        ".",
                    ],
                    &[MarkdownArg::Text(&issue.why)],
                );
                ("AlertResolved", GREEN_500, line)
            }
            // Somebody resolved it a moment before: the alert is where this would put it.
            Err(DbError::BadData(message)) if message == ALREADY_THERE => continue,
            Err(error) => {
                tracing::error!("DataSecurity: could not resolve alert {alert_id} of project {project_id}: {error}");
                let is_refused = error.is_refusal();
                if !is_refused {
                    failed = Some(error);
                    if !is_last_try {
                        continue;
                    }
                }
                let line = FeedMarkdown::template(
                    &["OneUptime could not resolve this issue's alert. Resolve it yourself, so that nobody is paged for it any more."],
                    &[],
                );
                ("AlertRaised", RED_500, line)
            }
        };
        if there.contains_key(&issue.issue_id) {
            let line = IssueLine {
                event_type,
                color,
                markdown: line.as_str(),
            };
            write_issue_line(service, project_id, issue.issue_id, line, None).await;
        }
    }
    match failed {
        Some(error) => Err(format!("An alert could not be resolved: {error}")),
        None => Ok(resolved),
    }
}

/// The alerts of the project that are open and about one of the issues: each one's id and its
/// issue's fingerprint.
async fn open_alerts(
    service: &PgService,
    pool: &PgPool,
    project_id: Uuid,
    by_fingerprint: &HashMap<String, &ClosedIssue>,
) -> Result<Vec<(Uuid, String)>, String> {
    let fingerprints: Vec<&str> = by_fingerprint.keys().map(String::as_str).collect();
    // Open: above the project's resolved state.
    let open_states: Vec<Uuid> =
        unresolved_state_ids(service, SecurityRecordKind::Alert, project_id)
            .await?
            .iter()
            .filter_map(|id| Uuid::parse_str(id).ok())
            .collect();
    sqlx::query_as(
        r#"SELECT "_id", "seriesFingerprint" FROM "Alert"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
             AND "seriesFingerprint" = ANY($2) AND "currentAlertStateId" = ANY($3)
           LIMIT $4"#,
    )
    .bind(project_id)
    .bind(&fingerprints)
    .bind(&open_states)
    .bind(LIMIT_PER_PROJECT)
    .fetch_all(pool)
    .await
    .map_err(|error| error.to_string())
}

/// Resolves one alert, saying why its issue is no longer open.
async fn resolve(
    service: &PgService,
    pool: &PgPool,
    project_id: Uuid,
    alert_id: Uuid,
    why: &str,
) -> Result<(), DbError> {
    let resolved_state: Option<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT "_id" FROM "AlertState"
           WHERE "projectId" = $1 AND "isResolvedState" = true AND "deletedAt" IS NULL
           ORDER BY {} LIMIT 1"#,
        in_list_order("AlertState")
    )))
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|error| PostgresErrorTranslator::translate_sqlx(&error, Some("AlertState")))?;
    let resolved_state = resolved_state
        .ok_or_else(|| DbError::BadData("The project has no resolved alert state.".to_string()))?;
    let timelines = find_table("AlertStateTimeline")
        .ok_or_else(|| DbError::Database("No table is named AlertStateTimeline.".to_string()))?;
    let root_cause = format!(
        "Resolved by Data Security, as the issue it was raised for is no longer open: {why}."
    );
    let timeline = Map::from_iter([
        ("projectId".to_string(), json!(project_id.to_string())),
        ("alertId".to_string(), json!(alert_id.to_string())),
        (
            "alertStateId".to_string(),
            json!(resolved_state.to_string()),
        ),
        ("rootCause".to_string(), json!(root_cause)),
    ]);
    service
        .create(timelines, timeline, &InteractionProps::root(), Vec::new())
        .await
        .map(drop)
}

/// `DataSecurityAiProposals.onIssuesClosed`: what OneUptime AI made for an issue is proven by
/// its check passing, never by its own word, and what still waited for a person is no longer
/// needed.
pub async fn settle_proposals(
    pool: &PgPool,
    issue_ids: &[Uuid],
    check_passed: bool,
    at: DateTime<Utc>,
) {
    for issue_id in issue_ids {
        if let Err(error) = settle(pool, *issue_id, check_passed, at).await {
            tracing::error!("DataSecurity AI: could not settle the proposals of closed issue {issue_id}: {error}");
        }
        if check_passed {
            if let Err(error) = prove_owner_rules(pool, *issue_id, at).await {
                tracing::error!("DataSecurity AI: could not prove the owner rules of closed issue {issue_id}: {error}");
            }
        }
    }
}

async fn settle(
    pool: &PgPool,
    issue_id: Uuid,
    check_passed: bool,
    at: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    if check_passed {
        sqlx::query(
            r#"UPDATE "DataSecurityAiProposal" SET "verifiedAt" = $2
               WHERE "dataSecurityIssueId" = $1
                 AND "status" IN ('Applied', 'AppliedWithoutAsking')
                 AND "verifiedAt" IS NULL AND "deletedAt" IS NULL"#,
        )
        .bind(issue_id)
        .bind(at)
        .execute(pool)
        .await?;
    }
    sqlx::query(
        r#"UPDATE "DataSecurityAiProposal" SET "status" = 'Expired', "expiredAt" = $2
           WHERE "dataSecurityIssueId" = $1 AND "status" = 'Proposed' AND "deletedAt" IS NULL"#,
    )
    .bind(issue_id)
    .bind(at)
    .execute(pool)
    .await?;
    Ok(())
}

/// `proveOwnerRules`: a store's "Nobody owns this sensitive store" passed, so an owner rule
/// OneUptime AI proposed that set owners on the store is proven by it.
async fn prove_owner_rules(
    pool: &PgPool,
    issue_id: Uuid,
    at: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    let issue: Option<(Uuid, Uuid, String)> = sqlx::query_as(
        r#"SELECT "projectId", "dataStoreId", "checkId" FROM "DataSecurityIssue"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(issue_id)
    .fetch_optional(pool)
    .await?;
    let Some((project_id, data_store_id, _)) = issue.filter(|(_, _, check)| check == NO_OWNER)
    else {
        return Ok(());
    };
    let rules: Vec<(Uuid, Option<Value>)> = sqlx::query_as(
        r#"SELECT "_id", "result" FROM "DataSecurityAiProposal"
           WHERE "projectId" = $1 AND "kind" = 'CreateOwnerRule' AND "status" = 'Applied'
             AND "verifiedAt" IS NULL AND "deletedAt" IS NULL
           LIMIT 200"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await?;
    let store = data_store_id.to_string();
    for (rule_id, result) in rules {
        let set_owners_on_store = result
            .as_ref()
            .and_then(|result| result.get("owners"))
            .and_then(Value::as_array)
            .is_some_and(|owners| {
                owners.iter().any(|row| {
                    row.get("dataStoreId")
                        .and_then(Value::as_str)
                        .is_some_and(|id| id.eq_ignore_ascii_case(&store))
                })
            });
        if set_owners_on_store {
            sqlx::query(
                r#"UPDATE "DataSecurityAiProposal" SET "verifiedAt" = $2
                   WHERE "_id" = $1 AND "status" = 'Applied' AND "verifiedAt" IS NULL
                     AND "deletedAt" IS NULL"#,
            )
            .bind(rule_id)
            .bind(at)
            .execute(pool)
            .await?;
        }
    }
    Ok(())
}
