//! Domain-engine-backed Wave 5 pre-`17.0.0` platform, observability, and
//! product-analytics data migrations:
//!
//! - `ScheduleRemindersMissedByReminderRuleLookup`
//! - `SetWorkspaceSummaryTimezones`
//! - `BackfillLabelNameSortKeys`
//! - `SettleOnCallNotificationsStuckBeforeUpgrade`
//! - `NoteTestPagesAcknowledgedBeforeFirstSteps`
//! - `BackfillDataObservabilityAttentionColumns`
//! - `BackfillProductAnalyticsFromKeptSessions`

use chrono::{DateTime, SecondsFormat, Utc};
use ou_cache::DistributedLock;
use ou_db_ch::ClickHouseClient;
use ou_db_pg::data_check_health::{write_health_of, CheckHealthRow};
use ou_db_pg::natural_order::natural_sort_key;
use ou_db_pg::whole_json;
use ou_domain_core::welcome_checklist::{
    parse_welcome_checklist_state, to_welcome_checklist_state_json,
};
use ou_domain_incidents::policy_runs::user_on_call_pending::{
    settle_notifications_stuck_before_the_check, MAX_SETTLED_BEFORE_THE_CHECK_PER_STATEMENT,
};
use ou_domain_incidents::rules::{refresh_reminder_schedule, ReminderRecordKind};
use ou_domain_platform::data_observability::asset_facts::data_asset_late_at;
use ou_domain_platform::data_observability::pipeline_schedule::data_pipeline_late_at;
use ou_model_hooks::report_schedule::to_current_timezone;
use ou_workers::execution::{
    take_cron_lock, CronLeaseStore, CronLockConfig, CronLockTakeResult, JobDeadline,
    PgCronLeaseStore,
};
use ou_workers::executors::telemetry::{
    build_pa_retention_buckets, product_analytics_kept_since, PaRetentionBucket,
};
use ou_workers::ExecutorDeps;
use serde_json::Value;
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};
use uuid::Uuid;

const PAGE_SIZE: i64 = 500;
const LIMIT_MAX: i64 = 1000;
const BATCH_PROJECTS: i64 = 200;
const PAGE_ATTEMPTS: usize = 3;
const MAX_TEST_PAGE_USER_IDS: usize = 500;

pub(super) async fn run_pre17_analytics_platform_migration(
    name: &str,
    deps: &ExecutorDeps,
    locks: &Arc<dyn DistributedLock>,
) -> Option<Result<(), String>> {
    match name {
        "ScheduleRemindersMissedByReminderRuleLookup" => {
            Some(schedule_reminders_missed_by_reminder_rule_lookup(&deps.pool).await)
        }
        "SetWorkspaceSummaryTimezones" => Some(set_workspace_summary_timezones(&deps.pool).await),
        "BackfillLabelNameSortKeys" => Some(backfill_label_name_sort_keys(&deps.pool).await),
        "SettleOnCallNotificationsStuckBeforeUpgrade" => {
            Some(settle_on_call_notifications_stuck_before_upgrade(&deps.pool).await)
        }
        "NoteTestPagesAcknowledgedBeforeFirstSteps" => {
            Some(note_test_pages_acknowledged_before_first_steps(&deps.pool).await)
        }
        "BackfillDataObservabilityAttentionColumns" => {
            Some(backfill_data_observability_attention_columns(&deps.pool).await)
        }
        "BackfillProductAnalyticsFromKeptSessions" => {
            Some(backfill_product_analytics_from_kept_sessions(deps, locks).await)
        }
        _ => None,
    }
}

// ============================================================================
// 1. ScheduleRemindersMissedByReminderRuleLookup (#115)
// ============================================================================

struct ReminderKindTables {
    kind: ReminderRecordKind,
    rule_table: &'static str,
    subject_table: &'static str,
    state_table: &'static str,
    state_column: &'static str,
}

const REMINDER_KINDS: &[ReminderKindTables] = &[
    ReminderKindTables {
        kind: ReminderRecordKind::Incident,
        rule_table: "IncidentReminderRule",
        subject_table: "Incident",
        state_table: "IncidentState",
        state_column: "currentIncidentStateId",
    },
    ReminderKindTables {
        kind: ReminderRecordKind::Alert,
        rule_table: "AlertReminderRule",
        subject_table: "Alert",
        state_table: "AlertState",
        state_column: "currentAlertStateId",
    },
    ReminderKindTables {
        kind: ReminderRecordKind::ScheduledMaintenance,
        rule_table: "ScheduledMaintenanceReminderRule",
        subject_table: "ScheduledMaintenance",
        state_table: "ScheduledMaintenanceState",
        state_column: "currentScheduledMaintenanceStateId",
    },
];

async fn load_open_state_ids(
    pool: &PgPool,
    state_table: &str,
    project_id: Uuid,
) -> Result<Vec<Uuid>, sqlx::Error> {
    let sql = format!(
        r#"SELECT "_id", "order", COALESCE("isResolvedState", false) AS "isResolvedState"
           FROM "{state_table}"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY "order" ASC NULLS LAST, "_id" ASC"#
    );
    let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(project_id)
        .fetch_all(pool)
        .await?;

    let mut resolved_order: Option<i16> = None;
    let mut parsed: Vec<(Uuid, Option<i16>, bool)> = Vec::with_capacity(rows.len());
    for row in rows {
        let id: Uuid = row.try_get("_id")?;
        let order: Option<i16> = row.try_get("order").ok().flatten();
        let is_res: bool = row.try_get("isResolvedState").unwrap_or(false);
        if resolved_order.is_none() && is_res {
            resolved_order = order;
        }
        parsed.push((id, order, is_res));
    }
    Ok(parsed
        .into_iter()
        .filter(|&(_, order, is_res)| {
            if is_res {
                return false;
            }
            match (order, resolved_order) {
                (Some(o), Some(ro)) => o < ro,
                _ => true,
            }
        })
        .map(|(id, _, _)| id)
        .collect())
}

async fn schedule_reminders_missed_by_reminder_rule_lookup(pool: &PgPool) -> Result<(), String> {
    let mut scheduled: usize = 0;

    for target in REMINDER_KINDS {
        // Criteria-backed isEnabled shadow filter: when criteria IS NOT NULL,
        // isEnabled column is NULL and criteria->'isEnabled' holds 'true'.
        let select_rules_sql = format!(
            r#"SELECT "_id", "projectId"
               FROM "{}"
               WHERE "deletedAt" IS NULL
                 AND (
                     ("criteria" IS NULL AND "isEnabled" = true)
                     OR ("criteria" IS NOT NULL AND ("criteria" -> 'isEnabled') = 'true'::jsonb)
                 )
                 AND ($1::uuid IS NULL OR "_id" > $1::uuid)
               ORDER BY "_id" ASC
               LIMIT $2"#,
            target.rule_table
        );

        let mut rule_cursor: Option<Uuid> = None;
        let mut seen_projects: HashSet<Uuid> = HashSet::new();
        let mut project_ids: Vec<Uuid> = Vec::new();

        loop {
            let rows = match sqlx::query(sqlx::AssertSqlSafe(select_rules_sql.as_str()))
                .bind(rule_cursor)
                .bind(LIMIT_MAX)
                .fetch_all(pool)
                .await
            {
                Ok(rows) => rows,
                Err(err) => {
                    tracing::error!(
                        table = target.rule_table,
                        error = %err,
                        "ScheduleRemindersMissedByReminderRuleLookup: failed paging enabled rules"
                    );
                    break;
                }
            };
            let len = rows.len();
            let mut next_cursor = None;
            for row in rows {
                let Ok(id) = row.try_get::<Uuid, _>("_id") else {
                    continue;
                };
                next_cursor = Some(id);
                if let Ok(Some(pid)) = row.try_get::<Option<Uuid>, _>("projectId") {
                    if seen_projects.insert(pid) {
                        project_ids.push(pid);
                    }
                }
            }
            if (len as i64) < LIMIT_MAX || next_cursor == rule_cursor {
                break;
            }
            rule_cursor = next_cursor;
        }

        let select_subjects_sql = format!(
            r#"SELECT "_id"
               FROM "{}"
               WHERE "projectId" = $1
                 AND "deletedAt" IS NULL
                 AND "{}" = ANY($2::uuid[])
                 AND "nextReminderNotificationAt" IS NULL
                 AND ($3::uuid IS NULL OR "_id" > $3::uuid)
               ORDER BY "_id" ASC
               LIMIT $4"#,
            target.subject_table, target.state_column
        );

        for project_id in project_ids {
            let open_states = match load_open_state_ids(pool, target.state_table, project_id).await
            {
                Ok(states) if !states.is_empty() => states,
                Ok(_) => continue,
                Err(err) => {
                    tracing::error!(%project_id, table = target.state_table, error = %err, "ScheduleRemindersMissedByReminderRuleLookup: failed loading states");
                    continue;
                }
            };

            let mut subj_cursor: Option<Uuid> = None;
            loop {
                let ids: Vec<Uuid> = match sqlx::query_scalar(sqlx::AssertSqlSafe(
                    select_subjects_sql.as_str(),
                ))
                .bind(project_id)
                .bind(&open_states)
                .bind(subj_cursor)
                .bind(LIMIT_MAX)
                .fetch_all(pool)
                .await
                {
                    Ok(ids) => ids,
                    Err(err) => {
                        tracing::error!(%project_id, table = target.subject_table, error = %err, "ScheduleRemindersMissedByReminderRuleLookup: failed paging subjects");
                        break;
                    }
                };
                let len = ids.len();
                let next_cursor = ids.last().copied();
                for record_id in ids {
                    match refresh_reminder_schedule(
                        pool,
                        target.kind,
                        project_id,
                        record_id,
                        Utc::now(),
                    )
                    .await
                    {
                        Ok(Some(_)) => scheduled += 1,
                        Ok(None) => {}
                        Err(err) => {
                            tracing::error!(
                                %project_id,
                                %record_id,
                                table = target.subject_table,
                                error = %err,
                                "ScheduleRemindersMissedByReminderRuleLookup: failed refreshing schedule"
                            );
                        }
                    }
                }
                if (len as i64) < LIMIT_MAX || next_cursor == subj_cursor {
                    break;
                }
                subj_cursor = next_cursor;
            }
        }
    }

    tracing::info!(
        "ScheduleRemindersMissedByReminderRuleLookup: scheduled {scheduled} missed reminder(s)."
    );
    Ok(())
}

// ============================================================================
// 2. SetWorkspaceSummaryTimezones (#126)
// ============================================================================

async fn set_workspace_summary_timezones(pool: &PgPool) -> Result<(), String> {
    let mut seen_ids: HashSet<Uuid> = HashSet::new();
    let mut updated: u64 = 0;

    loop {
        let rows = sqlx::query(
            r#"SELECT "_id", "createdByUserId"
               FROM "WorkspaceNotificationSummary"
               WHERE "deletedAt" IS NULL AND "timezone" IS NULL
               ORDER BY "_id" ASC
               LIMIT 100"#,
        )
        .fetch_all(pool)
        .await
        .map_err(|err| err.to_string())?;

        let mut unseen: Vec<(Uuid, Option<Uuid>)> = Vec::new();
        let mut user_ids: HashSet<Uuid> = HashSet::new();
        for row in rows {
            let id: Uuid = row.try_get("_id").map_err(|err| err.to_string())?;
            if seen_ids.contains(&id) {
                continue;
            }
            let creator: Option<Uuid> = row.try_get("createdByUserId").ok().flatten();
            if let Some(uid) = creator {
                user_ids.insert(uid);
            }
            unseen.push((id, creator));
        }

        if unseen.is_empty() {
            break;
        }

        let mut user_tz: HashMap<Uuid, String> = HashMap::new();
        if !user_ids.is_empty() {
            let uid_vec: Vec<Uuid> = user_ids.into_iter().collect();
            let user_rows = sqlx::query(
                r#"SELECT "_id", "timezone"
                   FROM "User"
                   WHERE "_id" = ANY($1::uuid[]) AND "deletedAt" IS NULL"#,
            )
            .bind(&uid_vec)
            .fetch_all(pool)
            .await
            .map_err(|err| err.to_string())?;
            for u in user_rows {
                let Ok(uid) = u.try_get::<Uuid, _>("_id") else {
                    continue;
                };
                let raw_tz: Option<String> = u.try_get("timezone").ok().flatten();
                let val = raw_tz.map(Value::String);
                if let Some(canonical) = to_current_timezone(val.as_ref()) {
                    user_tz.insert(uid, canonical);
                }
            }
        }

        for (summary_id, creator) in unseen {
            seen_ids.insert(summary_id);
            let tz = creator
                .and_then(|uid| user_tz.get(&uid))
                .map(String::as_str)
                .unwrap_or("UTC");
            match sqlx::query(
                r#"UPDATE "WorkspaceNotificationSummary"
                   SET "timezone" = $2
                   WHERE "_id" = $1 AND "timezone" IS NULL AND "deletedAt" IS NULL"#,
            )
            .bind(summary_id)
            .bind(tz)
            .execute(pool)
            .await
            {
                Ok(done) => updated += done.rows_affected(),
                Err(err) => {
                    tracing::error!(
                        %summary_id,
                        error = %err,
                        "SetWorkspaceSummaryTimezones: failed updating summary"
                    );
                }
            }
        }
    }

    tracing::info!("SetWorkspaceSummaryTimezones: set timezone on {updated} summary row(s).");
    Ok(())
}

// ============================================================================
// 3. BackfillLabelNameSortKeys (#149)
// ============================================================================

async fn backfill_label_name_sort_keys(pool: &PgPool) -> Result<(), String> {
    let mut cursor: Option<Uuid> = None;
    let mut written: u64 = 0;

    loop {
        let rows = sqlx::query(
            r#"SELECT "_id", "name"
               FROM "Label"
               WHERE "deletedAt" IS NULL
                 AND "nameSortKey" IS NULL
                 AND ($1::uuid IS NULL OR "_id" > $1::uuid)
               ORDER BY "_id" ASC
               LIMIT $2"#,
        )
        .bind(cursor)
        .bind(LIMIT_MAX)
        .fetch_all(pool)
        .await
        .map_err(|err| err.to_string())?;

        if rows.is_empty() {
            break;
        }
        let len = rows.len();
        for row in rows {
            let id: Uuid = row.try_get("_id").map_err(|err| err.to_string())?;
            cursor = Some(id);
            let name: Option<String> = row.try_get("name").ok().flatten();
            let Some(name) = name else {
                continue;
            };
            let key = natural_sort_key(&name);
            match sqlx::query(
                r#"UPDATE "Label"
                   SET "nameSortKey" = $2
                   WHERE "_id" = $1 AND "name" = $3 AND "deletedAt" IS NULL"#,
            )
            .bind(id)
            .bind(&key)
            .bind(&name)
            .execute(pool)
            .await
            {
                Ok(done) => written += done.rows_affected(),
                Err(err) => {
                    tracing::error!(%id, error = %err, "BackfillLabelNameSortKeys: failed updating label");
                }
            }
        }
        if (len as i64) < LIMIT_MAX {
            break;
        }
    }

    tracing::info!("BackfillLabelNameSortKeys: wrote sort key on {written} label(s).");
    Ok(())
}

// ============================================================================
// 4. SettleOnCallNotificationsStuckBeforeUpgrade (#166)
// ============================================================================

async fn settle_on_call_notifications_stuck_before_upgrade(pool: &PgPool) -> Result<(), String> {
    let summary = settle_notifications_stuck_before_the_check(
        pool,
        Utc::now(),
        MAX_SETTLED_BEFORE_THE_CHECK_PER_STATEMENT,
    )
    .await
    .map_err(|err| err.to_string())?;
    tracing::info!(
        found = summary.found,
        settled = summary.settled,
        "SettleOnCallNotificationsStuckBeforeUpgrade completed."
    );
    Ok(())
}

// ============================================================================
// 5. NoteTestPagesAcknowledgedBeforeFirstSteps (#193)
// ============================================================================

/// Prepends newly discovered historical `earlier_user_ids` before existing
/// `state.test_page_acknowledged_by_user_ids` and truncates from the left to
/// 500 entries so newer live acknowledgements are never evicted.
pub(crate) fn merge_test_pages_acknowledged_before(
    existing: &[String],
    discovered_oldest_first: &[String],
) -> Option<Vec<String>> {
    let existing_set: HashSet<&str> = existing.iter().map(String::as_str).collect();
    let mut earlier: Vec<String> = Vec::new();
    let mut seen_earlier: HashSet<String> = HashSet::new();
    for uid in discovered_oldest_first {
        let low = uid.to_ascii_lowercase();
        if !existing_set.contains(low.as_str()) && seen_earlier.insert(low.clone()) {
            earlier.push(low);
        }
    }
    if earlier.is_empty() {
        return None;
    }
    earlier.extend(existing.iter().cloned());
    if earlier.len() > MAX_TEST_PAGE_USER_IDS {
        let drop_count = earlier.len() - MAX_TEST_PAGE_USER_IDS;
        earlier.drain(..drop_count);
    }
    Some(earlier)
}

async fn note_test_pages_acknowledged_before_first_steps(pool: &PgPool) -> Result<(), String> {
    let mut after_id: Option<Uuid> = None;
    let mut updated_projects: usize = 0;

    loop {
        let project_ids: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT "_id" FROM "Project"
               WHERE "deletedAt" IS NULL AND ($2::uuid IS NULL OR "_id" > $2::uuid)
               ORDER BY "_id" ASC
               LIMIT $1"#,
        )
        .bind(BATCH_PROJECTS)
        .bind(after_id)
        .fetch_all(pool)
        .await
        .map_err(|err| err.to_string())?;

        if project_ids.is_empty() {
            break;
        }
        let len = project_ids.len();
        let last = project_ids.last().copied();

        let ack_rows: Vec<(Uuid, String)> = sqlx::query_as(
            r#"SELECT "projectId", "userId"::text
               FROM (
                   SELECT "projectId", "acknowledgedByUserId" AS "userId", "acknowledgedAt"
                   FROM "UserOnCallLog"
                   WHERE "projectId" = ANY($1::uuid[])
                     AND "userNotificationEventType" = 'Test Page'
                     AND "acknowledgedAt" IS NOT NULL
                     AND "acknowledgedByUserId" IS NOT NULL
                   UNION ALL
                   SELECT "projectId", "acknowledgedByUserId" AS "userId", "acknowledgedAt"
                   FROM "OnCallDutyPolicyExecutionLog"
                   WHERE "projectId" = ANY($1::uuid[])
                     AND "userNotificationEventType" = 'Test Page'
                     AND "acknowledgedAt" IS NOT NULL
                     AND "acknowledgedByUserId" IS NOT NULL
               ) AS "acknowledged"
               GROUP BY "projectId", "userId"
               ORDER BY MIN("acknowledgedAt") ASC, "userId" ASC"#,
        )
        .bind(&project_ids)
        .fetch_all(pool)
        .await
        .map_err(|err| err.to_string())?;

        let mut by_project: HashMap<Uuid, Vec<String>> = HashMap::new();
        for (pid, uid) in ack_rows {
            by_project.entry(pid).or_default().push(uid);
        }

        for (project_id, user_ids) in by_project {
            let mut tx = pool.begin().await.map_err(|err| err.to_string())?;
            let project = sqlx::query(
                r#"SELECT "welcomeChecklistState"
                   FROM "Project"
                   WHERE "_id" = $1 AND "deletedAt" IS NULL
                   FOR UPDATE"#,
            )
            .bind(project_id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(|err| err.to_string())?;

            let current_raw = project
                .and_then(|row| whole_json(&row, "welcomeChecklistState", "Project", project_id));
            let Some(current_raw) = current_raw else {
                let _ = tx.rollback().await;
                continue;
            };
            let mut state = parse_welcome_checklist_state(Some(&current_raw));
            let Some(merged) = merge_test_pages_acknowledged_before(
                &state.test_page_acknowledged_by_user_ids,
                &user_ids,
            ) else {
                let _ = tx.rollback().await;
                continue;
            };
            state.test_page_acknowledged_by_user_ids = merged;
            let next_json = to_welcome_checklist_state_json(&state);
            sqlx::query(
                r#"UPDATE "Project" SET "welcomeChecklistState" = $2::jsonb WHERE "_id" = $1"#,
            )
            .bind(project_id)
            .bind(&next_json)
            .execute(&mut *tx)
            .await
            .map_err(|err| err.to_string())?;
            tx.commit().await.map_err(|err| err.to_string())?;
            updated_projects += 1;
        }

        if (len as i64) < BATCH_PROJECTS {
            break;
        }
        after_id = last;
    }

    tracing::info!(
        "NoteTestPagesAcknowledgedBeforeFirstSteps: updated {updated_projects} project(s)."
    );
    Ok(())
}

// ============================================================================
// 6. BackfillDataObservabilityAttentionColumns (#195)
// ============================================================================

async fn backfill_data_observability_attention_columns(pool: &PgPool) -> Result<(), String> {
    // 1. DataAsset.lateAt
    let mut after_id: Option<Uuid> = None;
    let mut assets_updated: u64 = 0;
    loop {
        let mut attempt = 0usize;
        let (len, last) = loop {
            attempt += 1;
            let step: Result<(usize, Option<Uuid>), sqlx::Error> = async {
                let rows = sqlx::query(
                    r#"SELECT "_id", "assetKind", "lastChangedAt", "updateIntervalInSeconds"
                       FROM "DataAsset"
                       WHERE "deletedAt" IS NULL AND ($1::uuid IS NULL OR "_id" > $1::uuid)
                       ORDER BY "_id" ASC LIMIT $2"#,
                )
                .bind(after_id)
                .bind(PAGE_SIZE)
                .fetch_all(pool)
                .await?;
                let len = rows.len();
                let mut last = None;
                let mut ids: Vec<Uuid> = Vec::new();
                let mut late_ats: Vec<DateTime<Utc>> = Vec::new();
                for row in rows {
                    let id: Uuid = row.try_get("_id")?;
                    last = Some(id);
                    let kind: String = row
                        .try_get::<Option<String>, _>("assetKind")
                        .ok()
                        .flatten()
                        .unwrap_or_default();
                    let last_changed: Option<DateTime<Utc>> =
                        row.try_get("lastChangedAt").ok().flatten();
                    let interval: Option<i64> = row
                        .try_get::<Option<i32>, _>("updateIntervalInSeconds")
                        .ok()
                        .flatten()
                        .map(i64::from);
                    if let Some(late_at) = data_asset_late_at(&kind, last_changed, interval) {
                        ids.push(id);
                        late_ats.push(late_at);
                    }
                }
                if !ids.is_empty() {
                    let done = sqlx::query(
                        r#"UPDATE "DataAsset" AS target_row
                           SET "lateAt" = page_row."lateAt"
                           FROM unnest($1::uuid[], $2::timestamptz[]) AS page_row("id", "lateAt")
                           WHERE target_row."_id" = page_row."id""#,
                    )
                    .bind(&ids)
                    .bind(&late_ats)
                    .execute(pool)
                    .await?;
                    assets_updated += done.rows_affected();
                }
                Ok((len, last))
            }
            .await;
            match step {
                Ok(v) => break v,
                Err(err) if attempt < PAGE_ATTEMPTS => {
                    tracing::warn!(attempt, error = %err, "BackfillDataObservabilityAttentionColumns: DataAsset page failed, retrying");
                }
                Err(err) => {
                    return Err(format!(
                        "BackfillDataObservabilityAttentionColumns (DataAsset) failed after {attempt} attempts: {err}"
                    ));
                }
            }
        };
        if (len as i64) < PAGE_SIZE || last.is_none() {
            break;
        }
        after_id = last;
    }

    // 2. DataPipeline.lateAt
    let mut after_id: Option<Uuid> = None;
    let mut pipelines_updated: u64 = 0;
    loop {
        let mut attempt = 0usize;
        let (len, last) = loop {
            attempt += 1;
            let step: Result<(usize, Option<Uuid>), sqlx::Error> = async {
                let rows = sqlx::query(
                    r#"SELECT "_id", "lastRunStartedAt", "expectedRunIntervalInSeconds"
                       FROM "DataPipeline"
                       WHERE "deletedAt" IS NULL AND ($1::uuid IS NULL OR "_id" > $1::uuid)
                       ORDER BY "_id" ASC LIMIT $2"#,
                )
                .bind(after_id)
                .bind(PAGE_SIZE)
                .fetch_all(pool)
                .await?;
                let len = rows.len();
                let mut last = None;
                let mut ids: Vec<Uuid> = Vec::new();
                let mut late_ats: Vec<DateTime<Utc>> = Vec::new();
                for row in rows {
                    let id: Uuid = row.try_get("_id")?;
                    last = Some(id);
                    let last_run: Option<DateTime<Utc>> =
                        row.try_get("lastRunStartedAt").ok().flatten();
                    let interval: Option<i64> = row
                        .try_get::<Option<i32>, _>("expectedRunIntervalInSeconds")
                        .ok()
                        .flatten()
                        .map(i64::from);
                    if let Some(late_at) = data_pipeline_late_at(last_run, interval) {
                        ids.push(id);
                        late_ats.push(late_at);
                    }
                }
                if !ids.is_empty() {
                    let done = sqlx::query(
                        r#"UPDATE "DataPipeline" AS target_row
                           SET "lateAt" = page_row."lateAt"
                           FROM unnest($1::uuid[], $2::timestamptz[]) AS page_row("id", "lateAt")
                           WHERE target_row."_id" = page_row."id""#,
                    )
                    .bind(&ids)
                    .bind(&late_ats)
                    .execute(pool)
                    .await?;
                    pipelines_updated += done.rows_affected();
                }
                Ok((len, last))
            }
            .await;
            match step {
                Ok(v) => break v,
                Err(err) if attempt < PAGE_ATTEMPTS => {
                    tracing::warn!(attempt, error = %err, "BackfillDataObservabilityAttentionColumns: DataPipeline page failed, retrying");
                }
                Err(err) => {
                    return Err(format!(
                        "BackfillDataObservabilityAttentionColumns (DataPipeline) failed after {attempt} attempts: {err}"
                    ));
                }
            }
        };
        if (len as i64) < PAGE_SIZE || last.is_none() {
            break;
        }
        after_id = last;
    }

    // 3. DataCheck.health & healthRank
    let mut after_id: Option<Uuid> = None;
    let mut checks_updated: usize = 0;
    loop {
        let mut attempt = 0usize;
        let (len, last) = loop {
            attempt += 1;
            let step: Result<(usize, Option<Uuid>), sqlx::Error> = async {
                let rows = sqlx::query(
                    r#"SELECT "_id", "projectId", "checkType", "isEnabled",
                              "lastRunAt", "lastRunStatus", "monitorId",
                              "health", "healthRank"
                       FROM "DataCheck"
                       WHERE "deletedAt" IS NULL AND ($1::uuid IS NULL OR "_id" > $1::uuid)
                       ORDER BY "_id" ASC LIMIT $2"#,
                )
                .bind(after_id)
                .bind(PAGE_SIZE)
                .fetch_all(pool)
                .await?;
                let len = rows.len();
                let mut last = None;
                let mut health_rows = Vec::with_capacity(len);
                for row in rows {
                    let id: Uuid = row.try_get("_id")?;
                    last = Some(id);
                    let project_id: Uuid = row.try_get("projectId")?;
                    health_rows.push(CheckHealthRow {
                        id,
                        project_id,
                        check_type: row.try_get("checkType").ok().flatten(),
                        is_enabled: row.try_get("isEnabled").ok().flatten(),
                        last_run_at: row.try_get("lastRunAt").ok().flatten(),
                        last_run_status: row.try_get("lastRunStatus").ok().flatten(),
                        monitor_id: row.try_get("monitorId").ok().flatten(),
                        health: row.try_get("health").ok().flatten(),
                        health_rank: row.try_get("healthRank").ok().flatten(),
                    });
                }
                if !health_rows.is_empty() {
                    checks_updated += write_health_of(pool, &health_rows).await;
                }
                Ok((len, last))
            }
            .await;
            match step {
                Ok(v) => break v,
                Err(err) if attempt < PAGE_ATTEMPTS => {
                    tracing::warn!(attempt, error = %err, "BackfillDataObservabilityAttentionColumns: DataCheck page failed, retrying");
                }
                Err(err) => {
                    return Err(format!(
                        "BackfillDataObservabilityAttentionColumns (DataCheck) failed after {attempt} attempts: {err}"
                    ));
                }
            }
        };
        if (len as i64) < PAGE_SIZE || last.is_none() {
            break;
        }
        after_id = last;
    }

    tracing::info!(
        assets_updated,
        pipelines_updated,
        checks_updated,
        "BackfillDataObservabilityAttentionColumns completed."
    );
    Ok(())
}

// ============================================================================
// 7. BackfillProductAnalyticsFromKeptSessions (#198)
// ============================================================================

const PA_BACKFILL_CUTOFF_KEY: &str =
    "product-analytics-backfill:BackfillProductAnalyticsFromKeptSessions:cutoff";
const PA_BACKFILL_DONE_THROUGH_KEY: &str =
    "product-analytics-backfill:BackfillProductAnalyticsFromKeptSessions:done-through";
const PA_PROGRESS_TTL: Duration = Duration::from_secs(30 * 24 * 60 * 60);
const PA_ERASURE_JOB_NAME: &str = "Rum:ProcessSessionErasureRequests";
const PA_VALKEY_ERASURE_LOCK_KEY: &str = "cron-run:Rum:ProcessSessionErasureRequests";
const PA_MAX_RETENTION_MONTHS: i32 = 25;
const PA_MAX_EXECUTION_TIME_SECS: &str = "1800";
const PA_HTTP_TIMEOUT: Duration = Duration::from_secs(1860);
const PA_DELETE_WAIT: Duration = Duration::from_secs(30 * 60);
const PA_LOCK_WAIT: Duration = Duration::from_secs(90 * 60);
const PA_POLL_INTERVAL: Duration = Duration::from_secs(5);
const PA_IDS_PER_CHUNK: usize = 1000;

fn escape_ch_literal(value: &str) -> String {
    value.replace('\\', "\\\\").replace('\'', "\\'")
}

fn ch_datetime64_ms(dt: DateTime<Utc>) -> String {
    dt.format("%Y-%m-%d %H:%M:%S%.3f").to_string()
}

pub(crate) fn build_pa_keep_predicate(now: DateTime<Utc>, apps: &[(Uuid, Option<i32>)]) -> String {
    let floor = product_analytics_kept_since(now, PA_MAX_RETENTION_MONTHS);
    let mut clauses = vec![format!(
        "startTime >= toDateTime64('{}', 3, 'UTC')",
        ch_datetime64_ms(floor)
    )];

    for bucket in build_pa_retention_buckets(apps) {
        match bucket {
            PaRetentionBucket::Only { months, app_ids } => {
                let cutoff = product_analytics_kept_since(now, months);
                for chunk in app_ids.chunks(PA_IDS_PER_CHUNK) {
                    let list = chunk
                        .iter()
                        .map(|id| format!("'{}'", escape_ch_literal(id)))
                        .collect::<Vec<_>>()
                        .join(", ");
                    clauses.push(format!(
                        "NOT (startTime < toDateTime64('{}', 3, 'UTC') AND rumApplicationId IN ({list}))",
                        ch_datetime64_ms(cutoff)
                    ));
                }
            }
            PaRetentionBucket::AllBut {
                months,
                excluded_app_ids,
            } => {
                let cutoff = product_analytics_kept_since(now, months);
                if excluded_app_ids.is_empty() {
                    clauses.push(format!(
                        "NOT (startTime < toDateTime64('{}', 3, 'UTC'))",
                        ch_datetime64_ms(cutoff)
                    ));
                } else {
                    let not_in_parts: Vec<String> = excluded_app_ids
                        .chunks(PA_IDS_PER_CHUNK)
                        .map(|chunk| {
                            let list = chunk
                                .iter()
                                .map(|id| format!("'{}'", escape_ch_literal(id)))
                                .collect::<Vec<_>>()
                                .join(", ");
                            format!("rumApplicationId NOT IN ({list})")
                        })
                        .collect();
                    clauses.push(format!(
                        "NOT (startTime < toDateTime64('{}', 3, 'UTC') AND {})",
                        ch_datetime64_ms(cutoff),
                        not_in_parts.join(" AND ")
                    ));
                }
            }
        }
    }

    clauses.join(" AND ")
}

async fn ch_table_exists(ch: &ClickHouseClient, db: &str, table: &str) -> Result<bool, String> {
    let sql = format!("EXISTS TABLE {db}.{table}");
    let out = ch
        .query_with_settings(&sql, &[])
        .await
        .map_err(|err| err.to_string())?;
    Ok(out.trim() == "1")
}

async fn wait_for_rum_session_deletes(
    ch: &ClickHouseClient,
    db: &str,
    cluster: &str,
) -> Result<(), String> {
    let started = Instant::now();
    let sql = format!(
        "SELECT toUInt64(count()) AS paPending, any(mutation_id) AS paMutation, any(latest_fail_reason) AS paFailure \
         FROM clusterAllReplicas('{}', system.mutations) \
         WHERE database = '{}' AND table = 'RumSessionV1Local' AND NOT is_done \
           AND (position(command, 'DELETE WHERE') > 0 OR position(command, '_row_exists') > 0) \
         FORMAT JSONEachRow",
        escape_ch_literal(cluster),
        escape_ch_literal(db)
    );

    loop {
        let out = ch
            .query_with_settings(&sql, &[])
            .await
            .map_err(|err| err.to_string())?;
        let pending = out
            .lines()
            .find_map(|line| serde_json::from_str::<Value>(line).ok())
            .and_then(|row| {
                row.get("paPending")
                    .and_then(|v| v.as_u64().or_else(|| v.as_str()?.parse::<u64>().ok()))
            })
            .unwrap_or(0);
        if pending == 0 {
            return Ok(());
        }
        if started.elapsed() >= PA_DELETE_WAIT {
            return Err(format!(
                "BackfillProductAnalyticsFromKeptSessions: timed out waiting for {pending} RumSessionV1Local delete mutation(s) to finish"
            ));
        }
        tokio::time::sleep(PA_POLL_INTERVAL).await;
    }
}

fn is_eight_digits(s: &str) -> bool {
    s.len() == 8 && s.bytes().all(|b| b.is_ascii_digit())
}

async fn backfill_product_analytics_from_kept_sessions(
    deps: &ExecutorDeps,
    locks: &Arc<dyn DistributedLock>,
) -> Result<(), String> {
    let Some(ch) = deps.clickhouse.as_ref() else {
        return Err(
            "data migration \"BackfillProductAnalyticsFromKeptSessions\" requires ClickHouse"
                .to_string(),
        );
    };
    let db = ch.database().to_string();
    let cluster = deps
        .env
        .get_non_empty("CLICKHOUSE_CLUSTER_NAME")
        .unwrap_or_else(|| "oneuptime".to_string());

    for table in [
        "RumSessionV1",
        "RumProductAnalyticsUserV1",
        "RumProductAnalyticsSessionV1",
    ] {
        if !ch_table_exists(ch, &db, table).await? {
            tracing::info!(
                table,
                "BackfillProductAnalyticsFromKeptSessions: table missing; skipping."
            );
            return Ok(());
        }
    }

    let cutoff: DateTime<Utc> = match deps
        .cache
        .get(PA_BACKFILL_CUTOFF_KEY)
        .await
        .map_err(|err| err.to_string())?
        .and_then(|s| DateTime::parse_from_rfc3339(&s).ok())
    {
        Some(dt) => dt.with_timezone(&Utc),
        None => {
            let now = Utc::now();
            deps.cache
                .set(
                    PA_BACKFILL_CUTOFF_KEY,
                    now.to_rfc3339_opts(SecondsFormat::Millis, true),
                    PA_PROGRESS_TTL,
                )
                .await
                .map_err(|err| err.to_string())?;
            now
        }
    };

    let done_through = deps
        .cache
        .get(PA_BACKFILL_DONE_THROUGH_KEY)
        .await
        .map_err(|err| err.to_string())?
        .filter(|s| is_eight_digits(s));

    let now = Utc::now();
    let floor = product_analytics_kept_since(now, PA_MAX_RETENTION_MONTHS);

    let app_rows = sqlx::query(
        r#"SELECT "_id", "productAnalyticsRetentionInMonths"
           FROM "RumApplication"
           WHERE "deletedAt" IS NULL
             AND ("productAnalyticsRetentionInMonths" IS NULL OR "productAnalyticsRetentionInMonths" <> 13)"#,
    )
    .fetch_all(&deps.pool)
    .await
    .map_err(|err| err.to_string())?;

    let mut non_default_apps: Vec<(Uuid, Option<i32>)> = Vec::with_capacity(app_rows.len());
    for row in app_rows {
        let id: Uuid = row.try_get("_id").map_err(|err| err.to_string())?;
        let months: Option<i32> = row
            .try_get::<Option<i32>, _>("productAnalyticsRetentionInMonths")
            .ok()
            .flatten();
        non_default_apps.push((id, months));
    }

    let keep_predicate = build_pa_keep_predicate(now, &non_default_apps);
    let partitions_sql = format!(
        "SELECT DISTINCT partition AS paPartition \
         FROM clusterAllReplicas('{}', system.parts) \
         WHERE database = '{}' AND table = 'RumSessionV1Local' AND active \
           AND partition >= toString(toYYYYMMDD(toDateTime64('{}', 3, 'UTC'))) \
           AND partition <= toString(toYYYYMMDD(toDateTime64('{}', 3, 'UTC'))) \
         ORDER BY paPartition DESC \
         FORMAT JSONEachRow",
        escape_ch_literal(&cluster),
        escape_ch_literal(&db),
        ch_datetime64_ms(floor),
        ch_datetime64_ms(cutoff)
    );

    let partitions_out = ch
        .query_with_settings(&partitions_sql, &[])
        .await
        .map_err(|err| err.to_string())?;

    let mut partitions: Vec<String> = Vec::new();
    for line in partitions_out.lines().filter(|l| !l.trim().is_empty()) {
        let parsed: Value = serde_json::from_str(line).map_err(|err| err.to_string())?;
        let part = parsed
            .get("paPartition")
            .and_then(Value::as_str)
            .ok_or_else(|| "missing paPartition in ClickHouse parts output".to_string())?;
        if !is_eight_digits(part) {
            return Err(format!(
                "BackfillProductAnalyticsFromKeptSessions: unexpected partition name {part:?}"
            ));
        }
        partitions.push(part.to_string());
    }

    let long_ch = ch
        .with_request_timeout(PA_HTTP_TIMEOUT)
        .map_err(|err| err.to_string())?;
    let lease_store: Arc<dyn CronLeaseStore> = Arc::new(PgCronLeaseStore::new(deps.pool.clone()));
    let cutoff_ch = ch_datetime64_ms(cutoff);
    let mut backfilled_days: usize = 0;

    for partition in partitions {
        if done_through
            .as_deref()
            .is_some_and(|d| partition.as_str() >= d)
        {
            continue;
        }

        wait_for_rum_session_deletes(ch, &db, &cluster).await?;

        // Acquire PG cron lease on Rum:ProcessSessionErasureRequests (plus optional Valkey lock).
        let lock_started = Instant::now();
        let owner_id = format!("pa-backfill-{}", Uuid::new_v4());
        let (lease_guard, day_deadline) = loop {
            let day_deadline = JobDeadline::with_timeout(PA_HTTP_TIMEOUT);
            match take_cron_lock(
                Arc::clone(&lease_store),
                PA_ERASURE_JOB_NAME,
                &owner_id,
                day_deadline.clone(),
                CronLockConfig::default(),
            )
            .await
            {
                CronLockTakeResult::Taken(guard) => break (guard, day_deadline),
                CronLockTakeResult::HeldByAnotherRun => {
                    if lock_started.elapsed() >= PA_LOCK_WAIT {
                        return Err(format!(
                            "BackfillProductAnalyticsFromKeptSessions: timed out waiting for {PA_ERASURE_JOB_NAME} lock on partition {partition}"
                        ));
                    }
                    tokio::time::sleep(PA_POLL_INTERVAL).await;
                }
                CronLockTakeResult::Unavailable => {
                    return Err(
                        "BackfillProductAnalyticsFromKeptSessions: cron lease store unavailable"
                            .to_string(),
                    );
                }
            }
        };

        let valkey_lease = if deps.valkey.is_some() {
            locks
                .acquire(PA_VALKEY_ERASURE_LOCK_KEY, Duration::from_secs(1860))
                .await
                .ok()
                .flatten()
        } else {
            None
        };

        let day_result: Result<(), String> = async {
            wait_for_rum_session_deletes(ch, &db, &cluster).await?;

            // 1. RumProductAnalyticsUserV1
            let user_query_id = format!(
                "BackfillProductAnalyticsFromKeptSessions:RumProductAnalyticsUserV1:{partition}"
            );
            let user_sql = format!(
                "INSERT INTO {db}.RumProductAnalyticsUserV1 \
                 (projectId, rumApplicationId, personKey, month, firstSeen, lastSeen, sessions, deviceType, countryCode) \
                 SELECT \
                   projectId, \
                   rumApplicationId, \
                   if(identifiedUserKey != '', concat('u:', identifiedUserKey), concat('v:', visitorId)) AS personKey, \
                   toStartOfMonth(startTime) AS month, \
                   minSimpleState(startTime) AS firstSeen, \
                   maxSimpleState(startTime) AS lastSeen, \
                   uniqState(sessionId) AS sessions, \
                   argMaxStateIf(multiIf((deviceType IN ('ios', 'android')), if(least(viewportWidth, viewportHeight) >= 600, 'tablet', 'mobile'), (deviceType IN ('desktop', 'mobile', 'tablet')), toString(deviceType), ''), startTime, deviceType != '') AS deviceType, \
                   argMaxStateIf(toString(countryCode), startTime, countryCode != '') AS countryCode \
                 FROM {db}.RumSessionV1 \
                 WHERE toYYYYMMDD(startTime) = {partition} \
                   AND startTime < toDateTime64('{cutoff_ch}', 3, 'UTC') \
                   AND ({keep_predicate}) \
                   AND ((isFinalized = 1) AND (isPinnedCopy = 0) AND ((identifiedUserKey != '') OR (visitorId != ''))) \
                 GROUP BY projectId, rumApplicationId, personKey, month"
            );
            long_ch
                .execute_with_settings(
                    &user_sql,
                    &[
                        ("query_id", user_query_id.as_str()),
                        ("max_execution_time", PA_MAX_EXECUTION_TIME_SECS),
                        ("insert_distributed_sync", "1"),
                        ("optimize_aggregation_in_order", "1"),
                    ],
                )
                .await
                .map_err(|err| err.to_string())?;

            // 2. RumProductAnalyticsSessionV1
            let session_query_id = format!(
                "BackfillProductAnalyticsFromKeptSessions:RumProductAnalyticsSessionV1:{partition}"
            );
            let session_sql = format!(
                "INSERT INTO {db}.RumProductAnalyticsSessionV1 \
                 (projectId, rumApplicationId, startTime, sessionId, endTime, durationMs, pageCount, errorCount, frustrationCount, identifiedUserKey, visitorId, deviceType, browserName, osName, countryCode, appVersion, entryPage, pages, isFinalized, replayRetentionDate) \
                 SELECT \
                   projectId, \
                   rumApplicationId, \
                   startTime, \
                   sessionId, \
                   maxSimpleState(endTime) AS endTime, \
                   maxSimpleState(toInt64(durationMs)) AS durationMs, \
                   maxSimpleState(pageCount) AS pageCount, \
                   maxSimpleState(errorCount) AS errorCount, \
                   maxSimpleState(toInt32((((rageClickCount + deadClickCount) + errorClickCount) + refreshRageCount) + customSignalFrustrationCount)) AS frustrationCount, \
                   maxSimpleState(identifiedUserKey) AS identifiedUserKey, \
                   maxSimpleState(visitorId) AS visitorId, \
                   maxSimpleState(multiIf((deviceType IN ('ios', 'android')), if(least(viewportWidth, viewportHeight) >= 600, 'tablet', 'mobile'), (deviceType IN ('desktop', 'mobile', 'tablet')), toString(deviceType), '')) AS deviceType, \
                   maxSimpleState(if((recorderKind = 'rn-view-tree') OR (browserName = 'Unknown'), '', toString(browserName))) AS browserName, \
                   maxSimpleState(multiIf(osName = 'Unknown', '', recorderKind = 'rn-view-tree', splitByChar(' ', toString(osName))[1], toString(osName))) AS osName, \
                   maxSimpleState(toString(countryCode)) AS countryCode, \
                   maxSimpleState(multiIf(appVersion != '', toString(appVersion), (recorderKind = 'rn-view-tree') AND (browserVersion != 'unknown'), toString(browserVersion), '')) AS appVersion, \
                   maxSimpleState(if((splitByChar('?', multiIf(startsWith(fragment(entryUrl), '/'), fragment(entryUrl), startsWith(fragment(entryUrl), '!/'), substring(fragment(entryUrl), 2), ''))[1]) = '', path(entryUrl), concat(if(endsWith(path(entryUrl), '/'), substring(path(entryUrl), 1, length(path(entryUrl)) - 1), path(entryUrl)), splitByChar('?', multiIf(startsWith(fragment(entryUrl), '/'), fragment(entryUrl), startsWith(fragment(entryUrl), '!/'), substring(fragment(entryUrl), 2), ''))[1]))) AS entryPage, \
                   groupUniqArrayArraySimpleState(routes) AS pages, \
                   maxSimpleState(isFinalized) AS isFinalized, \
                   maxSimpleState(retentionDate) AS replayRetentionDate \
                 FROM {db}.RumSessionV1 \
                 WHERE toYYYYMMDD(startTime) = {partition} \
                   AND startTime < toDateTime64('{cutoff_ch}', 3, 'UTC') \
                   AND ({keep_predicate}) \
                 GROUP BY projectId, rumApplicationId, startTime, sessionId"
            );
            long_ch
                .execute_with_settings(
                    &session_sql,
                    &[
                        ("query_id", session_query_id.as_str()),
                        ("max_execution_time", PA_MAX_EXECUTION_TIME_SECS),
                        ("insert_distributed_sync", "1"),
                        ("optimize_aggregation_in_order", "1"),
                    ],
                )
                .await
                .map_err(|err| err.to_string())?;

            Ok(())
        }
        .await;

        if let Some(vl) = valkey_lease {
            let _ = locks.release(&vl).await;
        }
        lease_guard.release().await;

        day_result?;
        if day_deadline.has_passed() {
            return Err(format!(
                "BackfillProductAnalyticsFromKeptSessions: lost erasure lease while backfilling partition {partition}"
            ));
        }

        deps.cache
            .set(PA_BACKFILL_DONE_THROUGH_KEY, partition, PA_PROGRESS_TTL)
            .await
            .map_err(|err| err.to_string())?;
        backfilled_days += 1;
    }

    tracing::info!(
        backfilled_days,
        "BackfillProductAnalyticsFromKeptSessions completed."
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::routing::any;
    use axum::Router;
    use ou_cache::{CacheBackend, LocalCacheBackend};
    use ou_db_ch::ClickHouseConfig;
    use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn merge_test_pages_acknowledged_prepends_earlier_and_keeps_newest_500() {
        let existing: Vec<String> = (0..498).map(|i| format!("live-{i}")).collect();
        let earlier = vec![
            "old-1".to_string(),
            "old-2".to_string(),
            "old-3".to_string(),
            "LIVE-0".to_string(),
        ];
        let merged = merge_test_pages_acknowledged_before(&existing, &earlier);
        assert!(merged.is_some());
        if let Some(list) = merged {
            assert_eq!(list.len(), 500);
            // old-1 dropped from left; old-2 and old-3 precede live-0..live-497
            assert_eq!(list[0], "old-2");
            assert_eq!(list[1], "old-3");
            assert_eq!(list[2], "live-0");
            assert_eq!(list[499], "live-497");
        }
        assert!(merge_test_pages_acknowledged_before(&existing, &["live-0".to_string()]).is_none());
    }

    /// The copy keeps the months that the job which enforces the retention keeps on that day.
    #[test]
    fn an_upgrade_copies_the_whole_months_an_application_keeps(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (short, long) = (Uuid::from_u128(3), Uuid::from_u128(25));
        let choices = [(short, Some(3)), (long, Some(25))];
        for (now, first_of_all, first_of_three, first_of_thirteen) in [
            ("2026-12-31T23:59:59Z", "2024-12", "2026-10", "2025-12"),
            ("2027-01-01T00:00:00Z", "2025-01", "2026-11", "2026-01"),
        ] {
            let since = |month: &str| format!("toDateTime64('{month}-01 00:00:00.000', 3, 'UTC')");
            let expected = [
                format!("startTime >= {}", since(first_of_all)),
                format!(
                    "NOT (startTime < {} AND rumApplicationId IN ('{short}'))",
                    since(first_of_three)
                ),
                format!(
                    "NOT (startTime < {} AND rumApplicationId NOT IN ('{short}', '{long}'))",
                    since(first_of_thirteen)
                ),
            ];
            let predicate = build_pa_keep_predicate(now.parse()?, &choices);
            assert_eq!(predicate, expected.join(" AND "), "{now}");
        }
        Ok(())
    }

    #[test]
    fn build_pa_keep_predicate_includes_floor_custom_and_default_buckets() {
        let now = Utc::now();
        let short_app = Uuid::new_v4();
        let long_app = Uuid::new_v4();
        let pred = build_pa_keep_predicate(now, &[(short_app, Some(3)), (long_app, Some(25))]);
        assert!(pred.contains("startTime >= toDateTime64("));
        assert!(pred.contains(&short_app.to_string()));
        assert!(
            pred.contains(&format!(
                "rumApplicationId NOT IN ('{short_app}', '{long_app}')"
            )) || pred.contains(&format!(
                "rumApplicationId NOT IN ('{long_app}', '{short_app}')"
            ))
        );
        // Same retention bucket groups apps + None uses default floor
        let short_app_2 = Uuid::new_v4();
        let pred_grouped = build_pa_keep_predicate(
            now,
            &[
                (short_app, Some(3)),
                (short_app_2, Some(3)),
                (long_app, None),
            ],
        );
        assert!(pred_grouped.contains(&short_app.to_string()));
        assert!(pred_grouped.contains(&short_app_2.to_string()));
        let pred_empty = build_pa_keep_predicate(now, &[]);
        assert!(pred_empty.contains("NOT (startTime < toDateTime64("));
    }

    #[tokio::test]
    async fn backfill_data_observability_attention_columns_errors_after_retries_on_dead_pool(
    ) -> Result<(), Box<dyn std::error::Error>> {
        crate::test_logged();
        let dead_pool = sqlx::postgres::PgPoolOptions::new()
            .acquire_timeout(Duration::from_millis(25))
            .connect_lazy("postgres://127.0.0.1:1/unused")?;
        let res = backfill_data_observability_attention_columns(&dead_pool).await;
        assert!(res.err().is_some_and(|e| e.contains("failed after")));
        assert!(set_workspace_summary_timezones(&dead_pool).await.is_err());
        assert!(backfill_label_name_sort_keys(&dead_pool).await.is_err());
        assert!(
            settle_on_call_notifications_stuck_before_upgrade(&dead_pool)
                .await
                .is_err()
        );
        assert!(note_test_pages_acknowledged_before_first_steps(&dead_pool)
            .await
            .is_err());
        // ScheduleRemindersMissedByReminderRuleLookup logs and continues per target
        schedule_reminders_missed_by_reminder_rule_lookup(&dead_pool).await?;
        Ok(())
    }

    #[tokio::test]
    async fn backfill_product_analytics_executes_partition_backfill_and_handles_bad_parts(
    ) -> Result<(), Box<dyn std::error::Error>> {
        crate::test_logged();
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let project_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'PaProj', 'pa-proj')"#,
        )
        .bind(project_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "RumApplication" ("_id", "version", "projectId", "name", "slug", "appIdentifier", "productAnalyticsRetentionInMonths")
               VALUES ($1, 1, $3, 'AppShort', 'app-short', 'app-short-id', 3), ($2, 1, $3, 'AppLong', 'app-long', 'app-long-id', 25)"#,
        )
        .bind(Uuid::new_v4())
        .bind(Uuid::new_v4())
        .bind(project_id)
        .execute(&pool)
        .await?;

        let inserts = Arc::new(AtomicUsize::new(0));
        let mode = Arc::new(std::sync::Mutex::new("ok"));
        let inserts_srv = Arc::clone(&inserts);
        let mode_srv = Arc::clone(&mode);
        let app = Router::new().fallback(any(move |body: String| {
            let inserts_srv = Arc::clone(&inserts_srv);
            let mode_srv = Arc::clone(&mode_srv);
            async move {
                let q = body.trim();
                let current_mode = mode_srv.lock().map(|g| *g).unwrap_or("ok");
                if q.starts_with("EXISTS TABLE") {
                    if current_mode == "exists_err" {
                        return (
                            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                            "exists fail".to_string(),
                        );
                    }
                    if current_mode == "missing_table" {
                        return (axum::http::StatusCode::OK, "0\n".to_string());
                    }
                    return (axum::http::StatusCode::OK, "1\n".to_string());
                }
                if q.contains("system.parts") {
                    if current_mode == "parts_err" {
                        return (
                            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                            "parts fail".to_string(),
                        );
                    }
                    let body = match current_mode {
                        "missing_field" => "{\"other\":1}\n".to_string(),
                        "bad_part" => "{\"paPartition\":\"bad\"}\n".to_string(),
                        _ => "{\"paPartition\":\"20260115\"}\n{\"paPartition\":\"20260114\"}\n"
                            .to_string(),
                    };
                    return (axum::http::StatusCode::OK, body);
                }
                if q.contains("system.mutations") {
                    if current_mode == "mutations_err" {
                        return (
                            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                            "mut fail".to_string(),
                        );
                    }
                    return (
                        axum::http::StatusCode::OK,
                        "{\"paPending\":0,\"paMutation\":\"\",\"paFailure\":\"\"}\n".to_string(),
                    );
                }
                if q.starts_with("INSERT INTO") {
                    if current_mode == "insert_user_fail" && q.contains("RumProductAnalyticsUserV1")
                    {
                        return (
                            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                            "user insert fail".to_string(),
                        );
                    }
                    if current_mode == "insert_sess_fail"
                        && q.contains("RumProductAnalyticsSessionV1")
                    {
                        return (
                            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                            "sess insert fail".to_string(),
                        );
                    }
                    inserts_srv.fetch_add(1, Ordering::Relaxed);
                }
                (axum::http::StatusCode::OK, String::new())
            }
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let ch = ClickHouseClient::new(ClickHouseConfig::new(format!("http://{addr}")))?;
        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        ));
        let cache = Arc::new(LocalCacheBackend::new(64));
        let locks: Arc<dyn DistributedLock> = Arc::clone(&cache) as Arc<dyn DistributedLock>;
        let cache_backend: Arc<dyn CacheBackend> = Arc::clone(&cache) as Arc<dyn CacheBackend>;
        cache
            .set(
                PA_BACKFILL_DONE_THROUGH_KEY,
                "20260115".to_string(),
                Duration::from_secs(60),
            )
            .await?;

        let mut deps = ExecutorDeps::new(pool.clone(), service, cache_backend);
        deps.clickhouse = Some(ch);

        // 0. Without the ou_cron_leases table, the cron lease store reports Unavailable
        sqlx::query(r#"DROP TABLE "ou_cron_leases""#)
            .execute(&pool)
            .await?;
        assert!(backfill_product_analytics_from_kept_sessions(&deps, &locks)
            .await
            .err()
            .is_some_and(|e| e.contains("cron lease store unavailable")));

        // With it, the partition backfill acquires its lease.
        ou_jobs::PgJobQueue::new(pool.clone())
            .ensure_schema()
            .await?;

        // 1. Happy path: skips 20260115 (already done_through), backfills 20260114 (2 INSERTs)
        backfill_product_analytics_from_kept_sessions(&deps, &locks).await?;
        assert_eq!(inserts.load(Ordering::Relaxed), 2);
        assert_eq!(
            cache.get(PA_BACKFILL_DONE_THROUGH_KEY).await?.as_deref(),
            Some("20260114")
        );

        // 2. Missing table skips cleanly
        if let Ok(mut g) = mode.lock() {
            *g = "missing_table";
        }
        backfill_product_analytics_from_kept_sessions(&deps, &locks).await?;

        // 3. Missing paPartition field errors
        if let Ok(mut g) = mode.lock() {
            *g = "missing_field";
        }
        assert!(backfill_product_analytics_from_kept_sessions(&deps, &locks)
            .await
            .err()
            .is_some_and(|e| e.contains("missing paPartition")));

        // 4. Non-8-digit partition name errors
        if let Ok(mut g) = mode.lock() {
            *g = "bad_part";
        }
        assert!(backfill_product_analytics_from_kept_sessions(&deps, &locks)
            .await
            .err()
            .is_some_and(|e| e.contains("unexpected partition name")));

        // 4b. ClickHouse HTTP error branches (exists, parts, mutations, user insert, session insert)
        for err_mode in [
            "exists_err",
            "parts_err",
            "mutations_err",
            "insert_user_fail",
            "insert_sess_fail",
        ] {
            let _ = cache.delete(PA_BACKFILL_DONE_THROUGH_KEY).await;
            if let Ok(mut g) = mode.lock() {
                *g = err_mode;
            }
            assert!(
                backfill_product_analytics_from_kept_sessions(&deps, &locks)
                    .await
                    .is_err(),
                "expected error for {err_mode}"
            );
        }

        // 5. No ClickHouse configured errors
        deps.clickhouse = None;
        assert!(backfill_product_analytics_from_kept_sessions(&deps, &locks)
            .await
            .err()
            .is_some_and(|e| e.contains("requires ClickHouse")));

        srv.abort();
        Ok(())
    }
}
