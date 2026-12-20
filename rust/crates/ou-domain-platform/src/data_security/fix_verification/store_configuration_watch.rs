//! A merged fix in infrastructure code, followed until it takes (Node's
//! `StoreConfigurationFixWatch.ts`, #10368, at `9d77202ce4e`).
//!
//! 1. On the fix's first check, reads the Data Security issues its task or linked pull request
//!    names, asks for their cloud connections & project evaluation to run immediately, saves
//!    `StoreConfigurationFixBaseline`, and posts `FixShipped` on open issues.
//! 2. On every check, classifies each issue (`Applied`, `Open`, `NotThisFix`), upgrades
//!    newly-applied issues to `FixedInInfrastructureCode`, asks for one re-read a day after merge,
//!    settles the verdict (`Verified`, `Watching`, `AwaitingDeploy`, `Unverifiable`), and once a
//!    day-after read still fails, emails store owners & author once (`DataSecurityFixNotAppliedNotice`).

use std::collections::HashMap;

use chrono::{DateTime, SecondsFormat, Utc};
use ou_ai::code_fix::fix_production::check::FixProductionStatus;
use ou_ai::code_fix::fix_production::data_security_target::{
    read_data_security_target_of_fix, DataSecurityFixTargetRead,
};
use ou_ai::code_fix::fix_production::store_configuration_verdict::{
    decide_store_configuration_verdict, is_a_day_after_merge, is_read_a_day_after_merge,
    StoreConfigurationFixCounts,
};
use ou_ai::code_fix::fix_production::verdict::FixProductionVerdict;
use ou_ai::code_fix::fix_production::verifier::{FixProductionVerifier, FollowedFix, VerifierRun};
use ou_ai::AiError;
use ou_db_pg::PgService;
use ou_markdown::{FeedMarkdown, MarkdownArg};
use ou_model_hooks::DashboardUrl;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::data_security::feed::ORANGE_500;
use crate::data_security::fix_not_applied_notice::{
    send_fix_not_applied_notice, FixNoticeEmailSender, NotAppliedIssue,
};
use crate::data_security::issue_resolutions::{
    mark_fixed_in_infrastructure_code, note_on_issues, resolution_fix_of,
};
use crate::data_security::jobs::{
    queue_connection_read, queue_evaluation, store_read_account_ids, StoreToRead,
};
use crate::data_security::reconciler::status;
use crate::data_security::resolution::{describe_pull_request, resolved};

/// One store's issue a `StoreConfiguration` fix watches (`StoreConfigurationFixIssue`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoreConfigurationFixIssue {
    pub issue_id: String,
    pub data_store_id: String,
    pub check_id: String,
}

/// Persisted state of a `StoreConfiguration` production watch (`StoreConfigurationFixBaseline`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoreConfigurationFixBaseline {
    pub issues: Vec<StoreConfigurationFixIssue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asked_by_user_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_asked_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub day_read_asked_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub not_applied_told_at: Option<String>,
}

/// Where one issue of a `StoreConfiguration` fix stands (`IssueStanding`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IssueStanding {
    Applied,
    Open,
    NotThisFix,
}

#[derive(Debug, Clone)]
struct WatchedIssueRow {
    id: Uuid,
    data_store_id: Option<Uuid>,
    check_id: Option<String>,
    status: String,
    resolution: Option<String>,
    resolved_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone)]
struct WatchedStoreRow {
    cloud_connection_id: Option<Uuid>,
    configuration_read_at: Option<DateTime<Utc>>,
    provider: Option<String>,
    cloud_account_number: Option<String>,
}

fn db_err(error: impl std::fmt::Display) -> AiError {
    AiError::Internal(format!(
        "StoreConfigurationFixWatch database error: {error}"
    ))
}

fn to_iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// Determines whether an issue was applied by this fix, is still open, or was settled elsewhere
/// (`StoreConfigurationFixWatch.standingOf`).
pub fn standing_of(
    issue_status: &str,
    issue_resolution: Option<&str>,
    issue_resolved_at: Option<DateTime<Utc>>,
    store_configuration_read_at: Option<DateTime<Utc>>,
    merged_at: DateTime<Utc>,
) -> IssueStanding {
    if issue_status == status::OPEN {
        return IssueStanding::Open;
    }
    let Some(resolved_at) = issue_resolved_at.filter(|_| issue_status == status::RESOLVED) else {
        return IssueStanding::NotThisFix;
    };
    if resolved_at < merged_at {
        return IssueStanding::NotThisFix;
    }
    match issue_resolution {
        Some(resolved::CHECK_PASSED | resolved::FIXED_IN_INFRASTRUCTURE_CODE) => {
            IssueStanding::Applied
        }
        Some(resolved::RESOLVED_BY_PERSON) => {
            if store_configuration_read_at.is_some_and(|read_at| read_at > resolved_at) {
                IssueStanding::Applied
            } else {
                IssueStanding::Open
            }
        }
        _ => IssueStanding::NotThisFix,
    }
}

/// Main verification entrypoint for a `StoreConfiguration` fix
/// (`StoreConfigurationFixWatch.verify`).
pub async fn verify_store_configuration(
    verifier: &FixProductionVerifier,
    dashboard: &DashboardUrl,
    email_sender: Option<&dyn FixNoticeEmailSender>,
    fix: &mut FollowedFix,
    run: &mut VerifierRun,
) -> Result<(), AiError> {
    let pool = verifier.pool();
    let service = verifier.db();
    let merged_at = fix.merged_at_of(run.now);
    let mut baseline: Option<StoreConfigurationFixBaseline> = fix.baseline("storeConfiguration");

    if baseline.is_none() {
        let target = read_data_security_target_of_fix(pool, fix)
            .await
            .map_err(db_err)?;
        let Some(target) = target else {
            verifier
                .settle(
                    fix,
                    run,
                    FixProductionVerdict::new(
                        FixProductionStatus::Unverifiable,
                        "The Data Security issues this fix was opened for no longer exist, so whether its change was applied cannot be told.",
                    ),
                    None,
                )
                .await?;
            return Ok(());
        };
        baseline = Some(start_watching(verifier, fix, &target, run.now).await?);
    }

    let Some(mut baseline) = baseline else {
        return Ok(());
    };
    let issues = read_issues(pool, fix.project_id, &baseline)
        .await
        .map_err(db_err)?;
    let stores = read_stores(pool, fix.project_id, &issues)
        .await
        .map_err(db_err)?;

    let mut counts = StoreConfigurationFixCounts::default();
    let mut to_upgrade: Vec<Uuid> = Vec::new();
    let mut open: Vec<&WatchedIssueRow> = Vec::new();
    let mut open_after_a_day: Vec<&WatchedIssueRow> = Vec::new();

    for issue in &issues {
        let store = issue.data_store_id.and_then(|id| stores.get(&id));
        match standing_of(
            &issue.status,
            issue.resolution.as_deref(),
            issue.resolved_at,
            store.and_then(|s| s.configuration_read_at),
            merged_at,
        ) {
            IssueStanding::Applied => {
                counts.applied += 1;
                if issue.resolution.as_deref() != Some(resolved::FIXED_IN_INFRASTRUCTURE_CODE) {
                    to_upgrade.push(issue.id);
                }
            }
            IssueStanding::Open => {
                counts.open += 1;
                open.push(issue);
                if is_read_a_day_after_merge(
                    store.and_then(|s| s.configuration_read_at),
                    merged_at,
                    run.now,
                ) {
                    counts.open_after_a_day += 1;
                    open_after_a_day.push(issue);
                }
            }
            IssueStanding::NotThisFix => {
                counts.not_this_fix += 1;
            }
        }
    }

    let task_id = baseline
        .task_id
        .as_deref()
        .and_then(|id| Uuid::parse_str(id).ok());
    if !to_upgrade.is_empty() {
        let resolution_fix = resolution_fix_of(fix, task_id, None, None, None);
        mark_fixed_in_infrastructure_code(
            pool,
            service,
            fix.project_id,
            &to_upgrade,
            &resolution_fix,
            run.now,
        )
        .await;
    }

    // A day after the merge, the stores still open are read once more before anyone is told.
    if open.len() > open_after_a_day.len()
        && is_a_day_after_merge(merged_at, run.now)
        && baseline.day_read_asked_at.is_none()
    {
        let open_stores: Vec<&WatchedStoreRow> = open
            .iter()
            .filter_map(|issue| issue.data_store_id.and_then(|id| stores.get(&id)))
            .collect();
        ask_for_read(pool, fix.project_id, &open_stores).await;
        baseline.day_read_asked_at = Some(to_iso(run.now));
        verifier
            .save_baseline(fix, "storeConfiguration", json!(baseline))
            .await?;
    }

    let verdict = decide_store_configuration_verdict(merged_at, run.now, counts);
    let status = verdict.status;
    verifier.settle(fix, run, verdict, None).await?;

    // Merged, not applied: told once, to the owners and the author.
    if !open_after_a_day.is_empty()
        && baseline.not_applied_told_at.is_none()
        && status != FixProductionStatus::Unverifiable
    {
        baseline.not_applied_told_at = Some(to_iso(run.now));
        verifier
            .save_baseline(fix, "storeConfiguration", json!(baseline))
            .await?;

        let resolution_fix = resolution_fix_of(fix, task_id, None, None, None);
        let notice_issues: Vec<NotAppliedIssue> = open_after_a_day
            .iter()
            .filter_map(|issue| {
                Some(NotAppliedIssue {
                    issue_id: issue.id,
                    data_store_id: issue.data_store_id?,
                    check_id: issue.check_id.clone().unwrap_or_default(),
                })
            })
            .collect();
        let author_user_id = baseline
            .asked_by_user_id
            .as_deref()
            .and_then(|id| Uuid::parse_str(id).ok());
        send_fix_not_applied_notice(
            pool,
            service,
            dashboard,
            email_sender,
            fix.project_id,
            &resolution_fix,
            &notice_issues,
            author_user_id,
        )
        .await;
    }

    Ok(())
}

async fn start_watching(
    verifier: &FixProductionVerifier,
    fix: &mut FollowedFix,
    target: &DataSecurityFixTargetRead,
    now: DateTime<Utc>,
) -> Result<StoreConfigurationFixBaseline, AiError> {
    let pool = verifier.pool();
    let service: &PgService = verifier.db();
    let project_id = fix.project_id;
    let rows = sqlx::query(
        r#"SELECT "_id", "dataStoreId", "checkId", "status" FROM "DataSecurityIssue"
           WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(&target.issue_ids)
    .fetch_all(pool)
    .await
    .map_err(db_err)?;

    let mut issues = Vec::with_capacity(rows.len());
    let mut kept = Vec::new();
    let mut open_issue_ids = Vec::new();
    for row in rows {
        let id: Uuid = row.try_get("_id").map_err(db_err)?;
        let data_store_id: Option<Uuid> = row.try_get("dataStoreId").map_err(db_err)?;
        let check_id: Option<String> = row.try_get("checkId").map_err(db_err)?;
        let status_str: String = row
            .try_get::<Option<String>, _>("status")
            .map_err(db_err)?
            .unwrap_or_default();
        if let (Some(store_id), Some(check)) =
            (data_store_id, check_id.as_deref().filter(|s| !s.is_empty()))
        {
            kept.push(StoreConfigurationFixIssue {
                issue_id: id.to_string(),
                data_store_id: store_id.to_string(),
                check_id: check.to_string(),
            });
        }
        if status_str == status::OPEN {
            open_issue_ids.push(id);
        }
        issues.push(WatchedIssueRow {
            id,
            data_store_id,
            check_id,
            status: status_str,
            resolution: None,
            resolved_at: None,
        });
    }

    let baseline = StoreConfigurationFixBaseline {
        issues: kept,
        task_id: target.task_id.map(|id| id.to_string()),
        asked_by_user_id: target.asked_by_user_id.map(|id| id.to_string()),
        read_asked_at: Some(to_iso(now)),
        day_read_asked_at: None,
        not_applied_told_at: None,
    };

    let stores_map = read_stores(pool, project_id, &issues)
        .await
        .map_err(db_err)?;
    let store_refs: Vec<&WatchedStoreRow> = stores_map.values().collect();
    ask_for_read(pool, project_id, &store_refs).await;

    verifier
        .save_baseline(fix, "storeConfiguration", json!(baseline))
        .await?;

    let fix_map = resolution_fix_of(fix, None, None, None, None).to_map();
    let pr = describe_pull_request(Some(&fix_map));
    let line = FeedMarkdown::template(
        &[
            "The fix in ",
            " merged. The store is being read again: the issue resolves as fixed in infrastructure code once its check passes - after the change is applied.",
        ],
        &[MarkdownArg::Markdown(&pr)],
    );
    note_on_issues(
        pool,
        service,
        project_id,
        &open_issue_ids,
        "FixShipped",
        None,
        ORANGE_500,
        line.as_str(),
        None,
    )
    .await;

    Ok(baseline)
}

async fn read_issues(
    pool: &PgPool,
    project_id: Uuid,
    baseline: &StoreConfigurationFixBaseline,
) -> Result<Vec<WatchedIssueRow>, sqlx::Error> {
    let ids: Vec<Uuid> = baseline
        .issues
        .iter()
        .filter_map(|issue| Uuid::parse_str(&issue.issue_id).ok())
        .collect();
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let rows = sqlx::query(
        r#"SELECT "_id", "dataStoreId", "checkId", "status", "resolution", "resolvedAt"
           FROM "DataSecurityIssue"
           WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(&ids)
    .fetch_all(pool)
    .await?;
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        out.push(WatchedIssueRow {
            id: row.try_get("_id")?,
            data_store_id: row.try_get("dataStoreId")?,
            check_id: row.try_get("checkId")?,
            status: row
                .try_get::<Option<String>, _>("status")?
                .unwrap_or_default(),
            resolution: row.try_get("resolution")?,
            resolved_at: row.try_get("resolvedAt")?,
        });
    }
    Ok(out)
}

async fn read_stores(
    pool: &PgPool,
    project_id: Uuid,
    issues: &[WatchedIssueRow],
) -> Result<HashMap<Uuid, WatchedStoreRow>, sqlx::Error> {
    let mut ids: Vec<Uuid> = issues.iter().filter_map(|i| i.data_store_id).collect();
    ids.sort();
    ids.dedup();
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let rows = sqlx::query(
        r#"SELECT "_id", "cloudConnectionId", "configurationReadAt", "provider", "cloudAccountNumber"
           FROM "DataStore"
           WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(&ids)
    .fetch_all(pool)
    .await?;
    let mut map = HashMap::with_capacity(rows.len());
    for row in rows {
        let id: Uuid = row.try_get("_id")?;
        map.insert(
            id,
            WatchedStoreRow {
                cloud_connection_id: row.try_get("cloudConnectionId")?,
                configuration_read_at: row.try_get("configurationReadAt")?,
                provider: row.try_get("provider")?,
                cloud_account_number: row.try_get("cloudAccountNumber")?,
            },
        );
    }
    Ok(map)
}

async fn ask_for_read(pool: &PgPool, project_id: Uuid, stores: &[&WatchedStoreRow]) {
    let mut by_connection: HashMap<Uuid, Vec<StoreToRead>> = HashMap::new();
    for store in stores {
        let Some(connection_id) = store.cloud_connection_id else {
            continue;
        };
        by_connection
            .entry(connection_id)
            .or_default()
            .push(StoreToRead {
                provider: store.provider.clone(),
                cloud_account_number: store.cloud_account_number.clone(),
            });
    }
    for (connection_id, conn_stores) in by_connection {
        let account_ids = store_read_account_ids(&conn_stores);
        queue_connection_read(pool, project_id, connection_id, account_ids.as_deref()).await;
    }
    queue_evaluation(pool, project_id).await;
}

#[cfg(test)]
mod tests {
    use chrono::Duration;

    use super::*;

    #[test]
    fn standing_of_classifies_open_applied_person_resolved_and_not_this_fix() {
        let merged = DateTime::parse_from_rfc3339("2026-12-01T00:00:00Z")
            .map(|dt| dt.with_timezone(&Utc))
            .unwrap_or_default();
        let after = merged + Duration::hours(1);
        let before = merged - Duration::hours(1);

        assert_eq!(
            standing_of("Open", None, None, None, merged),
            IssueStanding::Open
        );
        assert_eq!(
            standing_of("Resolved", Some("CheckPassed"), Some(after), None, merged),
            IssueStanding::Applied
        );
        assert_eq!(
            standing_of("Resolved", Some("CheckPassed"), Some(before), None, merged),
            IssueStanding::NotThisFix
        );
        assert_eq!(
            standing_of("Resolved", Some("FixedFromHere"), Some(after), None, merged),
            IssueStanding::NotThisFix
        );
        assert_eq!(
            standing_of("Accepted", None, None, None, merged),
            IssueStanding::NotThisFix
        );
        // ResolvedByPerson counts as Applied only once a read AFTER resolvedAt still finds it resolved.
        assert_eq!(
            standing_of(
                "Resolved",
                Some("ResolvedByPerson"),
                Some(after),
                Some(after + Duration::minutes(10)),
                merged,
            ),
            IssueStanding::Applied
        );
        assert_eq!(
            standing_of(
                "Resolved",
                Some("ResolvedByPerson"),
                Some(after),
                Some(merged),
                merged,
            ),
            IssueStanding::Open
        );
    }
}
