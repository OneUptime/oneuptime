//! An issue's alert, resolved once the issue is no longer open, and what OneUptime AI proposed
//! for it, settled (Node's `Server/Utils/DataSecurity/DataSecurityIssueAlerts.ts`, and
//! `onIssuesClosed` of `Server/Utils/AI/DataSecurity/DataSecurityAiProposals.ts` with the
//! statements of `DataSecurityAiProposalService.ts`, at `9d77202ce4e`).
//!
//! A Critical issue can raise an alert, which pages whoever is on call until somebody
//! acknowledges it. The alert is about the issue, so it ends with it: nobody is paged for an
//! exposure that is closed. Its security case and its incident stay as they are. Best effort: an
//! alert that cannot be resolved is logged, and the issue's own change stands.

use super::checks::NO_OWNER;
use super::feed::{write_issue_line, IssueLine, GREEN_500};
use crate::security_event_alerting::{unresolved_state_ids, SecurityRecordKind};
use chrono::{DateTime, Utc};
use ou_db_pg::{find_table, DbError, InteractionProps, PgService};
use ou_markdown::{FeedMarkdown, MarkdownArg};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::HashMap;
use uuid::Uuid;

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
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClosedIssue {
    /// The issue.
    pub issue_id: Uuid,
    /// Why, finishing "the issue is no longer open: ...".
    pub why: String,
}

/// `resolveForClosedIssues`: resolves the open alerts of the issues that closed, and says so on
/// each issue's timeline unless the timeline is gone with it. How many it resolved.
pub async fn resolve_for_closed_issues(
    service: &PgService,
    pool: &PgPool,
    project_id: Uuid,
    issues: &[ClosedIssue],
    note_on_issue: bool,
) -> u64 {
    if issues.is_empty() {
        return 0;
    }
    match resolve(service, pool, project_id, issues, note_on_issue).await {
        Ok(resolved) => resolved,
        Err(error) => {
            tracing::error!("DataSecurity: could not resolve the alerts of closed issues in project {project_id}: {error}");
            0
        }
    }
}

async fn resolve(
    service: &PgService,
    pool: &PgPool,
    project_id: Uuid,
    issues: &[ClosedIssue],
    note_on_issue: bool,
) -> Result<u64, String> {
    let by_fingerprint: HashMap<String, &ClosedIssue> = issues
        .iter()
        .map(|issue| (issue_fingerprint(issue.issue_id), issue))
        .collect();
    let fingerprints: Vec<String> = by_fingerprint.keys().cloned().collect();
    // Open: above the project's resolved state.
    let open_states: Vec<Uuid> =
        unresolved_state_ids(service, SecurityRecordKind::Alert, project_id)
            .await?
            .iter()
            .filter_map(|id| Uuid::parse_str(id).ok())
            .collect();
    let alerts: Vec<(Uuid, Option<String>)> = sqlx::query_as(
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
    .map_err(|e| e.to_string())?;
    if alerts.is_empty() {
        return Ok(0);
    }
    let resolved_state: Uuid = sqlx::query_scalar(
        r#"SELECT "_id" FROM "AlertState"
           WHERE "projectId" = $1 AND "isResolvedState" = true AND "deletedAt" IS NULL
           ORDER BY "order" ASC LIMIT 1"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| e.to_string())?
    .ok_or("the project has no resolved alert state")?;
    let timelines =
        find_table("AlertStateTimeline").ok_or("the AlertStateTimeline table is unknown")?;
    let mut resolved = 0;
    for (alert_id, fingerprint) in alerts {
        let Some(issue) = fingerprint.and_then(|key| by_fingerprint.get(&key).copied()) else {
            continue;
        };
        let timeline = Map::from_iter([
            ("projectId".to_string(), json!(project_id.to_string())),
            ("alertId".to_string(), json!(alert_id.to_string())),
            ("alertStateId".to_string(), json!(resolved_state.to_string())),
            (
                "rootCause".to_string(),
                json!(format!(
                    "Resolved by Data Security, as the issue it was raised for is no longer open: {}.",
                    issue.why
                )),
            ),
        ]);
        match service
            .create(timelines, timeline, &InteractionProps::root(), Vec::new())
            .await
        {
            Ok(_) => resolved += 1,
            // Somebody resolved it a moment before: the alert is where this would put it.
            Err(DbError::BadData(message)) if message == ALREADY_THERE => continue,
            Err(error) => {
                tracing::error!("DataSecurity: could not resolve alert {alert_id} of project {project_id}: {error}");
                continue;
            }
        }
        if note_on_issue {
            let line = FeedMarkdown::template(
                &[
                    "Its alert was resolved, so nobody is paged for it any more: ",
                    ".",
                ],
                &[MarkdownArg::Text(&issue.why)],
            );
            write_issue_line(
                service,
                project_id,
                issue.issue_id,
                IssueLine {
                    event_type: "AlertResolved",
                    color: GREEN_500,
                    markdown: line.as_str(),
                },
                None,
            )
            .await;
        }
    }
    Ok(resolved)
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
