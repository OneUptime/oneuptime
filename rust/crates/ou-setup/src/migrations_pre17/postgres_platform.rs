//! Rust ports of the 10 self-contained Wave 5 pre-`17.0.0` PostgreSQL data
//! migrations covering episode notification rules, status page subscriber
//! unsubscribe tokens, incident custom-field variable keys, list-order
//! normalization, legacy Huntress table cleanup, first-paged-at timestamps,
//! default postmortem statuses, project milestones, runbook approval movement,
//! and cut Microsoft Teams chat IDs:
//!
//! - `RepairEpisodeNotificationRuleSeverity`
//! - `BackfillStatusPageSubscriberUnsubscribeColumns`
//! - `BackfillIncidentCustomFieldVariableKeys`
//! - `NormalizeListOrder`
//! - `DropLegacyHuntressTables`
//! - `BackfillFirstPagedAt`
//! - `AddDefaultPostmortemStatusesToExistingProjects`
//! - `BackfillProjectMilestones`
//! - `MoveRunbookApprovalsBeforeTheirSteps`
//! - `RestoreCutMicrosoftTeamsChatIds`

use crate::error_text;
use chrono::{DateTime, Utc};
use ou_crypto::{encrypt, sha256_hex};
use ou_db_pg::list_order::{
    list_order_changes, needs_normalization, sort_items, ListOrderItem, SortOrder,
};
use ou_db_pg::metadata::LIST_ORDER_SPECS;
use ou_db_pg::milestones::ActivationMilestone;
use ou_db_pg::{backfill_incident_custom_field_variable_keys_on_pool, Slug};
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

// ============================================================================
// 1. RepairEpisodeNotificationRuleSeverity (#101)
// ============================================================================

const EPISODE_RULE_BATCH_SIZE: i64 = 100;

const METHOD_FK_COLUMNS: &[&str] = &[
    "userEmailId",
    "userSmsId",
    "userCallId",
    "userPushId",
    "userWhatsAppId",
    "userTelegramId",
    "userSlackId",
    "userMicrosoftTeamsId",
    "userMattermostId",
    "userWebhookId",
];

struct EpisodeSeverityPass {
    rule_type: &'static str,
    severity_column: &'static str,
    severity_table: &'static str,
}

const EPISODE_SEVERITY_PASSES: &[EpisodeSeverityPass] = &[
    EpisodeSeverityPass {
        rule_type: "When alert episode on-call policy is executed",
        severity_column: "alertSeverityId",
        severity_table: "AlertSeverity",
    },
    EpisodeSeverityPass {
        rule_type: "When incident episode on-call policy is executed",
        severity_column: "incidentSeverityId",
        severity_table: "IncidentSeverity",
    },
];

/// `RepairEpisodeNotificationRuleSeverity`.
pub(super) async fn repair_episode_notification_rule_severity(pool: &PgPool) -> Result<(), String> {
    let mut created_total: u64 = 0;
    let mut deleted_total: u64 = 0;

    for pass in EPISODE_SEVERITY_PASSES {
        let mut severity_cache: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
        let mut left_in_place: i64 = 0;

        let select_batch_sql = format!(
            r#"SELECT "_id", "projectId", "userId", "notifyAfterMinutes",
                      "userEmailId", "userSmsId", "userCallId", "userPushId",
                      "userWhatsAppId", "userTelegramId", "userSlackId",
                      "userMicrosoftTeamsId", "userMattermostId", "userWebhookId"
               FROM "UserNotificationRule"
               WHERE "deletedAt" IS NULL
                 AND "ruleType" = $1
                 AND "{}" IS NULL
               ORDER BY "_id" ASC
               OFFSET $2 LIMIT $3"#,
            pass.severity_column
        );
        let select_severities_sql = format!(
            r#"SELECT "_id" FROM "{}"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
               LIMIT 1000"#,
            pass.severity_table
        );
        let insert_sql = format!(
            r#"INSERT INTO "UserNotificationRule" (
                   "version", "projectId", "userId", "ruleType",
                   "notifyAfterMinutes", "{}",
                   "userEmailId", "userSmsId", "userCallId", "userPushId",
                   "userWhatsAppId", "userTelegramId", "userSlackId",
                   "userMicrosoftTeamsId", "userMattermostId", "userWebhookId",
                   "isOptOut", "pushNotificationLevel", "repeatEveryMinutes",
                   "createdByActorType"
               ) VALUES (
                   1, $1, $2, $3, $4, $5,
                   $6, $7, $8, $9, $10, $11, $12, $13, $14, $15,
                   false, 'Critical', 0, 'System'
               )"#,
            pass.severity_column
        );

        loop {
            let rows = sqlx::query(sqlx::AssertSqlSafe(select_batch_sql.as_str()))
                .bind(pass.rule_type)
                .bind(left_in_place)
                .bind(EPISODE_RULE_BATCH_SIZE)
                .fetch_all(pool)
                .await
                .map_err(error_text)?;

            if rows.is_empty() {
                break;
            }

            for row in rows {
                let rule_id: Uuid = row.try_get("_id").map_err(error_text)?;
                let project_id: Option<Uuid> = row.try_get("projectId").map_err(error_text)?;
                let user_id: Option<Uuid> = row.try_get("userId").map_err(error_text)?;
                let notify_after: i32 = row
                    .try_get::<Option<i32>, _>("notifyAfterMinutes")
                    .map_err(error_text)?
                    .unwrap_or(0);

                let (Some(project_id), Some(user_id)) = (project_id, user_id) else {
                    left_in_place += 1;
                    continue;
                };

                let mut fks: [Option<Uuid>; 10] = [None; 10];
                let mut active_fks: Vec<(&str, Uuid)> = Vec::new();
                for (i, &col) in METHOD_FK_COLUMNS.iter().enumerate() {
                    let val: Option<Uuid> = row.try_get(col).map_err(error_text)?;
                    fks[i] = val;
                    if let Some(id) = val {
                        active_fks.push((col, id));
                    }
                }
                if active_fks.is_empty() {
                    left_in_place += 1;
                    continue;
                }

                let severities = if let Some(cached) = severity_cache.get(&project_id) {
                    cached.clone()
                } else {
                    let loaded: Vec<Uuid> =
                        sqlx::query_scalar(sqlx::AssertSqlSafe(select_severities_sql.as_str()))
                            .bind(project_id)
                            .fetch_all(pool)
                            .await
                            .map_err(error_text)?;
                    severity_cache.insert(project_id, loaded.clone());
                    loaded
                };

                if severities.is_empty() {
                    left_in_place += 1;
                    continue;
                }

                let mut fk_predicates = String::new();
                for (idx, (col, _)) in active_fks.iter().enumerate() {
                    fk_predicates.push_str(&format!(r#" AND "{col}" = ${}"#, idx + 5));
                }
                let exists_sql = format!(
                    r#"SELECT "_id" FROM "UserNotificationRule"
                       WHERE "deletedAt" IS NULL
                         AND "projectId" = $1
                         AND "userId" = $2
                         AND "ruleType" = $3
                         AND "{}" = $4{fk_predicates}
                       LIMIT 1"#,
                    pass.severity_column
                );

                for sev_id in severities {
                    let mut check =
                        sqlx::query_scalar::<_, Uuid>(sqlx::AssertSqlSafe(exists_sql.as_str()))
                            .bind(project_id)
                            .bind(user_id)
                            .bind(pass.rule_type)
                            .bind(sev_id);
                    for &(_, fk_val) in &active_fks {
                        check = check.bind(fk_val);
                    }
                    let existing = check.fetch_optional(pool).await.map_err(error_text)?;
                    if existing.is_some() {
                        continue;
                    }

                    sqlx::query(sqlx::AssertSqlSafe(insert_sql.as_str()))
                        .bind(project_id)
                        .bind(user_id)
                        .bind(pass.rule_type)
                        .bind(notify_after)
                        .bind(sev_id)
                        .bind(fks[0])
                        .bind(fks[1])
                        .bind(fks[2])
                        .bind(fks[3])
                        .bind(fks[4])
                        .bind(fks[5])
                        .bind(fks[6])
                        .bind(fks[7])
                        .bind(fks[8])
                        .bind(fks[9])
                        .execute(pool)
                        .await
                        .map_err(error_text)?;
                    created_total += 1;
                }

                let del = sqlx::query(
                    r#"UPDATE "UserNotificationRule"
                       SET "deletedAt" = now()
                       WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                )
                .bind(rule_id)
                .execute(pool)
                .await
                .map_err(error_text)?;
                deleted_total += del.rows_affected();
            }
        }
    }

    tracing::info!(
        "RepairEpisodeNotificationRuleSeverity: created {created_total} replacement rule(s), soft-deleted {deleted_total} NULL-severity original(s)."
    );
    Ok(())
}

// ============================================================================
// 2. BackfillStatusPageSubscriberUnsubscribeColumns (#117)
// ============================================================================

const SUBSCRIBER_BATCH_SIZE: i64 = 1000;

fn mint_unsubscribe_token_hex() -> String {
    let mut entropy = [0u8; 32];
    entropy[..16].copy_from_slice(Uuid::new_v4().as_bytes());
    entropy[16..].copy_from_slice(Uuid::new_v4().as_bytes());
    sha256_hex(&entropy)
}

/// `BackfillStatusPageSubscriberUnsubscribeColumns`: backfills encrypted
/// unsubscribe tokens and `isAddedByTeam` across ALL `StatusPageSubscriber`
/// rows (intentionally including soft-deleted rows).
pub(super) async fn backfill_status_page_subscriber_unsubscribe_columns(
    pool: &PgPool,
    encryption_secret: &str,
) -> Result<(), String> {
    let mut after_id: Option<Uuid> = None;
    let mut tokens_minted: u64 = 0;
    let mut added_by_team_marked: u64 = 0;

    loop {
        let rows = sqlx::query(
            r#"SELECT "_id",
                      ("unsubscribeToken" IS NULL) AS "needsToken",
                      ("isAddedByTeam" = false AND "createdByUserId" IS NOT NULL) AS "needsAddedByTeam"
               FROM "StatusPageSubscriber"
               WHERE ($2::uuid IS NULL OR "_id" > $2::uuid)
               ORDER BY "_id" ASC
               LIMIT $1"#,
        )
        .bind(SUBSCRIBER_BATCH_SIZE)
        .bind(after_id)
        .fetch_all(pool)
        .await
        .map_err(error_text)?;

        let len = rows.len();
        let mut last_id = None;
        let mut token_ids: Vec<Uuid> = Vec::new();
        let mut encrypted_tokens: Vec<String> = Vec::new();
        let mut team_ids: Vec<Uuid> = Vec::new();

        for row in rows {
            let id: Uuid = row.try_get("_id").map_err(error_text)?;
            last_id = Some(id);
            let needs_token: bool = row.try_get("needsToken").map_err(error_text)?;
            let needs_added_by_team: bool = row.try_get("needsAddedByTeam").map_err(error_text)?;
            if needs_token {
                let raw_token = mint_unsubscribe_token_hex();
                token_ids.push(id);
                encrypted_tokens.push(encrypt(&raw_token, encryption_secret));
            }
            if needs_added_by_team {
                team_ids.push(id);
            }
        }

        if !token_ids.is_empty() {
            let done = sqlx::query(
                r#"UPDATE "StatusPageSubscriber" AS "subscriber"
                   SET "unsubscribeToken" = "minted"."token"
                   FROM unnest($1::uuid[], $2::text[]) AS "minted"("id", "token")
                   WHERE "subscriber"."_id" = "minted"."id"
                     AND "subscriber"."unsubscribeToken" IS NULL"#,
            )
            .bind(&token_ids)
            .bind(&encrypted_tokens)
            .execute(pool)
            .await
            .map_err(error_text)?;
            tokens_minted += done.rows_affected();
        }

        if !team_ids.is_empty() {
            let done = sqlx::query(
                r#"UPDATE "StatusPageSubscriber"
                   SET "isAddedByTeam" = true
                   WHERE "_id" = ANY($1::uuid[])
                     AND "createdByUserId" IS NOT NULL
                     AND "isAddedByTeam" = false"#,
            )
            .bind(&team_ids)
            .execute(pool)
            .await
            .map_err(error_text)?;
            added_by_team_marked += done.rows_affected();
        }

        if (len as i64) < SUBSCRIBER_BATCH_SIZE {
            break;
        }
        after_id = last_id;
    }

    tracing::info!(
        "BackfillStatusPageSubscriberUnsubscribeColumns: minted {tokens_minted} token(s), marked {added_by_team_marked} subscriber(s) as added by team."
    );
    Ok(())
}

// ============================================================================
// 3. BackfillIncidentCustomFieldVariableKeys (#118)
// ============================================================================

/// `BackfillIncidentCustomFieldVariableKeys`.
pub(super) async fn backfill_incident_custom_field_variable_keys(
    pool: &PgPool,
) -> Result<(), String> {
    backfill_incident_custom_field_variable_keys_on_pool(
        pool,
        "BackfillIncidentCustomFieldVariableKeys",
    )
    .await
    .map_err(error_text)
}

// ============================================================================
// 4. NormalizeListOrder (#123)
// ============================================================================

/// `NormalizeListOrder`: normalizes duplicate or NULL list-order values across
/// all 40 non-numbered-list ordered tables in `LIST_ORDER_SPECS`.
pub(super) async fn normalize_list_order(pool: &PgPool) -> Result<(), String> {
    let mut updated_rows: u64 = 0;

    for spec in LIST_ORDER_SPECS.iter().filter(|s| !s.is_numbered_list) {
        let mut select_cols = vec![
            r#""_id"::text AS "id""#.to_string(),
            r#""createdAt""#.to_string(),
            format!(r#""{}"::double precision AS "val""#, spec.column),
        ];
        for (i, scope_col) in spec.scope_columns.iter().enumerate() {
            select_cols.push(format!(r#""{scope_col}"::text AS "scope_{i}""#));
        }
        let select_sql = format!(
            r#"SELECT {} FROM "{}" WHERE "deletedAt" IS NULL ORDER BY "_id" ASC"#,
            select_cols.join(", "),
            spec.table_name
        );

        let rows = match sqlx::query(sqlx::AssertSqlSafe(select_sql.as_str()))
            .fetch_all(pool)
            .await
        {
            Ok(rows) => rows,
            Err(err) => {
                tracing::error!(
                    "NormalizeListOrder: failed reading {}: {err}",
                    spec.table_name
                );
                continue;
            }
        };

        let mut grouped: HashMap<Vec<Option<String>>, Vec<ListOrderItem>> = HashMap::new();
        for row in rows {
            let id: String = match row.try_get("id") {
                Ok(v) => v,
                Err(_) => continue,
            };
            let created_at: Option<DateTime<Utc>> = row.try_get("createdAt").ok().flatten();
            let val: Option<f64> = row.try_get("val").ok().flatten();
            let mut scope_key = Vec::with_capacity(spec.scope_columns.len());
            for i in 0..spec.scope_columns.len() {
                let col_alias = format!("scope_{i}");
                let sv: Option<String> = row.try_get(col_alias.as_str()).ok().flatten();
                scope_key.push(sv);
            }
            grouped.entry(scope_key).or_default().push(ListOrderItem {
                id,
                value: val.filter(|v| v.is_finite()),
                created_at: created_at.map(|dt| dt.timestamp_millis()),
            });
        }

        let sort_order = SortOrder::from_descending(spec.descending);
        let mut ids_to_update: Vec<Uuid> = Vec::new();
        let mut vals_to_update: Vec<i32> = Vec::new();

        for items in grouped.values() {
            if !needs_normalization(items) {
                continue;
            }
            let ordered = sort_items(items, sort_order);
            for change in list_order_changes(&ordered, sort_order) {
                if let Ok(uuid) = Uuid::parse_str(&change.id) {
                    ids_to_update.push(uuid);
                    vals_to_update.push(change.value.round() as i32);
                }
            }
        }

        if ids_to_update.is_empty() {
            continue;
        }

        let update_sql = format!(
            r#"UPDATE "{}" AS t
               SET "{}" = v.val
               FROM unnest($1::uuid[], $2::integer[]) AS v(id, val)
               WHERE t."_id" = v.id AND t."deletedAt" IS NULL"#,
            spec.table_name, spec.column
        );
        match sqlx::query(sqlx::AssertSqlSafe(update_sql.as_str()))
            .bind(&ids_to_update)
            .bind(&vals_to_update)
            .execute(pool)
            .await
        {
            Ok(done) => updated_rows += done.rows_affected(),
            Err(err) => {
                tracing::error!(
                    "NormalizeListOrder: failed updating {}: {err}",
                    spec.table_name
                );
            }
        }
    }

    tracing::info!("NormalizeListOrder: normalized {updated_rows} row(s).");
    Ok(())
}

// ============================================================================
// 5. DropLegacyHuntressTables (#142)
// ============================================================================

const DROP_LEGACY_HUNTRESS_TABLES_SQL: &str = r#"DROP TABLE IF EXISTS "HuntressIncidentReport", "HuntressConnectionLabel", "HuntressConnectionOnCallDutyPolicy", "HuntressConnection""#;

/// `DropLegacyHuntressTables`.
pub(super) async fn drop_legacy_huntress_tables(pool: &PgPool) -> Result<(), String> {
    let (has_connection_table, has_report_table): (bool, bool) = sqlx::query_as(
        r#"SELECT to_regclass('"HuntressConnection"') IS NOT NULL,
                  to_regclass('"HuntressIncidentReport"') IS NOT NULL"#,
    )
    .fetch_one(pool)
    .await
    .map_err(error_text)?;

    if !has_connection_table {
        if has_report_table {
            sqlx::query(DROP_LEGACY_HUNTRESS_TABLES_SQL)
                .execute(pool)
                .await
                .map_err(error_text)?;
        }
        return Ok(());
    }

    let unmoved = match sqlx::query_scalar::<_, i32>(
        r#"SELECT COUNT(*)::int
           FROM "HuntressConnection" "connection"
           WHERE "connection"."deletedAt" IS NULL
             AND NOT EXISTS (
                 SELECT 1 FROM "Workflow" "workflow"
                 WHERE "workflow"."_id" = "connection"."_id"
             )"#,
    )
    .fetch_one(pool)
    .await
    {
        Ok(count) => count,
        Err(err) => {
            let still_exists: bool =
                sqlx::query_scalar(r#"SELECT to_regclass('"HuntressConnection"') IS NOT NULL"#)
                    .fetch_one(pool)
                    .await
                    .unwrap_or(true);
            if !still_exists {
                return Ok(());
            }
            return Err(error_text(err));
        }
    };

    if unmoved != 0 {
        tracing::warn!(
            "DropLegacyHuntressTables: keeping legacy Huntress tables because {unmoved} connection(s) have not moved to Workflows yet."
        );
        return Ok(());
    }

    sqlx::query(DROP_LEGACY_HUNTRESS_TABLES_SQL)
        .execute(pool)
        .await
        .map_err(error_text)?;

    tracing::info!("DropLegacyHuntressTables: dropped legacy Huntress tables.");
    Ok(())
}

// ============================================================================
// 6. BackfillFirstPagedAt (#143)
// ============================================================================

struct FirstPagedTarget {
    table: &'static str,
    step_column: &'static str,
    measurement_table: Option<&'static str>,
}

const FIRST_PAGED_TARGETS: &[FirstPagedTarget] = &[
    FirstPagedTarget {
        table: "Incident",
        step_column: "triggeredByIncidentId",
        measurement_table: Some("IncidentMeasurement"),
    },
    FirstPagedTarget {
        table: "Alert",
        step_column: "triggeredByAlertId",
        measurement_table: Some("AlertMeasurement"),
    },
    FirstPagedTarget {
        table: "AlertEpisode",
        step_column: "triggeredByAlertEpisodeId",
        measurement_table: None,
    },
    FirstPagedTarget {
        table: "IncidentEpisode",
        step_column: "triggeredByIncidentEpisodeId",
        measurement_table: None,
    },
];

const PAGE_WENT_OUT_STATUSES: &[&str] = &[
    "Notification Sent",
    "Successfully Acknowledged",
    "Passed On",
];

const FIRST_PAGED_BATCH_SIZE: i64 = 500;

/// `BackfillFirstPagedAt` (intentionally includes soft-deleted rows).
pub(super) async fn backfill_first_paged_at(pool: &PgPool) -> Result<(), String> {
    for target in FIRST_PAGED_TARGETS {
        let select_sql = format!(
            r#"SELECT "_id" FROM "{}"
               WHERE "firstPagedAt" IS NULL
                 AND ($2::uuid IS NULL OR "_id" > $2::uuid)
               ORDER BY "_id" ASC
               LIMIT $1"#,
            target.table
        );
        let fill_sql = format!(
            r#"WITH "paged" AS (
                   SELECT "{}" AS "recordId", MIN("createdAt") AS "firstPagedAt"
                   FROM "OnCallDutyPolicyExecutionLogTimeline"
                   WHERE "{}" = ANY($1::uuid[])
                     AND "alertSentToUserId" IS NOT NULL
                     AND "status" = ANY($2::text[])
                   GROUP BY "{}"
               ), "filled" AS (
                   UPDATE "{}" AS "record"
                   SET "firstPagedAt" = "paged"."firstPagedAt"
                   FROM "paged"
                   WHERE "record"."_id" = "paged"."recordId"
                     AND "record"."firstPagedAt" IS NULL
                   RETURNING "record"."_id"
               )
               SELECT COUNT(*)::bigint FROM "filled""#,
            target.step_column, target.step_column, target.step_column, target.table
        );

        let mut after_id: Option<Uuid> = None;
        let mut filled: i64 = 0;

        loop {
            let ids: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(select_sql.as_str()))
                .bind(FIRST_PAGED_BATCH_SIZE)
                .bind(after_id)
                .fetch_all(pool)
                .await
                .map_err(error_text)?;

            if ids.is_empty() {
                break;
            }
            let len = ids.len();
            let last = ids.last().copied();
            let count: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(fill_sql.as_str()))
                .bind(&ids)
                .bind(PAGE_WENT_OUT_STATUSES)
                .fetch_one(pool)
                .await
                .map_err(error_text)?;
            filled += count;

            if (len as i64) < FIRST_PAGED_BATCH_SIZE {
                break;
            }
            after_id = last;
        }

        if filled > 0 {
            if let Some(m_table) = target.measurement_table {
                let requeue_sql = format!(
                    r#"UPDATE "{m_table}"
                       SET "backfillRequestedAt" = now(),
                           "backfillCursorCreatedAt" = NULL,
                           "backfillCursorId" = NULL,
                           "backfillCompletedAt" = NULL
                       WHERE "startAnchorType" = 'First Paged At'
                          OR "endAnchorType" = 'First Paged At'"#
                );
                sqlx::query(sqlx::AssertSqlSafe(requeue_sql.as_str()))
                    .execute(pool)
                    .await
                    .map_err(error_text)?;
            }
        }

        tracing::info!(
            "BackfillFirstPagedAt: filled {filled} row(s) on {}.",
            target.table
        );
    }

    Ok(())
}

// ============================================================================
// 7. AddDefaultPostmortemStatusesToExistingProjects (#148)
// ============================================================================

struct DefaultPostmortemStatusSpec {
    name: &'static str,
    description: &'static str,
    color: &'static str,
    order: i16,
    is_not_started: bool,
    is_draft: bool,
    is_completed: bool,
}

const DEFAULT_POSTMORTEM_STATUSES: &[DefaultPostmortemStatusSpec] = &[
    DefaultPostmortemStatusSpec {
        name: "Not Started",
        description: "Nobody has written this postmortem yet.",
        color: "#6b7280",
        order: 1,
        is_not_started: true,
        is_draft: false,
        is_completed: false,
    },
    DefaultPostmortemStatusSpec {
        name: "Draft",
        description: "The postmortem is being written.",
        color: "#ffbf53",
        order: 2,
        is_not_started: false,
        is_draft: true,
        is_completed: false,
    },
    DefaultPostmortemStatusSpec {
        name: "Completed",
        description: "The postmortem is written and done.",
        color: "#2ab57d",
        order: 3,
        is_not_started: false,
        is_draft: false,
        is_completed: true,
    },
    DefaultPostmortemStatusSpec {
        name: "Not Needed",
        description: "This incident does not need a postmortem.",
        color: "#c2c2c2",
        order: 4,
        is_not_started: false,
        is_draft: false,
        is_completed: false,
    },
];

const POSTMORTEM_STATUS_BACKFILL_SQL: &str = r#"WITH "statuses" AS (
    SELECT "projectId",
        (ARRAY_AGG("_id" ORDER BY "order" ASC NULLS LAST, "createdAt" ASC) FILTER (WHERE "isNotStartedStatus" = true))[1] AS "notStartedId",
        (ARRAY_AGG("_id" ORDER BY "order" ASC NULLS LAST, "createdAt" ASC) FILTER (WHERE "isDraftStatus" = true))[1] AS "draftId",
        (ARRAY_AGG("_id" ORDER BY "order" ASC NULLS LAST, "createdAt" ASC) FILTER (WHERE "isCompletedStatus" = true))[1] AS "completedId"
    FROM "IncidentPostmortemStatus"
    WHERE "deletedAt" IS NULL
    GROUP BY "projectId"
),
"batch" AS (
    SELECT "incident"."_id" AS "incidentId",
        CASE
            WHEN "incident"."showPostmortemOnStatusPage" = true
             AND COALESCE("incident"."postmortemNote", '') ~ '[^[:space:]]'
                THEN COALESCE("statuses"."completedId", "statuses"."notStartedId")
            WHEN COALESCE("incident"."postmortemNote", '') ~ '[^[:space:]]'
                THEN COALESCE("statuses"."draftId", "statuses"."notStartedId")
            ELSE "statuses"."notStartedId"
        END AS "statusId"
    FROM "Incident" AS "incident"
    INNER JOIN "statuses" ON "statuses"."projectId" = "incident"."projectId"
    WHERE "incident"."postmortemStatusId" IS NULL
      AND "statuses"."notStartedId" IS NOT NULL
    LIMIT 5000
)
UPDATE "Incident"
SET "postmortemStatusId" = "batch"."statusId"
FROM "batch"
WHERE "Incident"."_id" = "batch"."incidentId"
  AND "Incident"."postmortemStatusId" IS NULL"#;

/// `AddDefaultPostmortemStatusesToExistingProjects`.
pub(super) async fn add_default_postmortem_statuses_to_existing_projects(
    pool: &PgPool,
) -> Result<(), String> {
    let mut after_id: Option<Uuid> = None;
    let mut seeded_statuses: u64 = 0;

    loop {
        let project_ids: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT "_id" FROM "Project"
               WHERE "deletedAt" IS NULL AND ($2::uuid IS NULL OR "_id" > $2::uuid)
               ORDER BY "_id" ASC LIMIT $1"#,
        )
        .bind(1000_i64)
        .bind(after_id)
        .fetch_all(pool)
        .await
        .map_err(error_text)?;

        if project_ids.is_empty() {
            break;
        }
        let len = project_ids.len();
        let last = project_ids.last().copied();

        for project_id in project_ids {
            let existing = sqlx::query(
                r#"SELECT "name", "isNotStartedStatus", "isDraftStatus", "isCompletedStatus"
                   FROM "IncidentPostmortemStatus"
                   WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(project_id)
            .fetch_all(pool)
            .await
            .map_err(error_text)?;

            let mut existing_names: HashSet<String> = HashSet::new();
            let mut has_not_started = false;
            let mut has_draft = false;
            let mut has_completed = false;

            for row in existing {
                if let Ok(Some(name)) = row.try_get::<Option<String>, _>("name") {
                    existing_names.insert(name);
                }
                if row
                    .try_get::<bool, _>("isNotStartedStatus")
                    .unwrap_or(false)
                {
                    has_not_started = true;
                }
                if row.try_get::<bool, _>("isDraftStatus").unwrap_or(false) {
                    has_draft = true;
                }
                if row.try_get::<bool, _>("isCompletedStatus").unwrap_or(false) {
                    has_completed = true;
                }
            }

            for spec in DEFAULT_POSTMORTEM_STATUSES {
                if existing_names.contains(spec.name)
                    || (spec.is_not_started && has_not_started)
                    || (spec.is_draft && has_draft)
                    || (spec.is_completed && has_completed)
                {
                    continue;
                }
                let slug = Slug::get_slug(spec.name, Some(100));
                let done = sqlx::query(
                    r#"INSERT INTO "IncidentPostmortemStatus" (
                           "_id", "version", "projectId", "name", "slug", "description",
                           "color", "order", "isNotStartedStatus", "isDraftStatus",
                           "isCompletedStatus", "isArchived", "createdByActorType"
                       ) VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9, $10, false, 'System')"#,
                )
                .bind(Uuid::new_v4())
                .bind(project_id)
                .bind(spec.name)
                .bind(&slug)
                .bind(spec.description)
                .bind(spec.color)
                .bind(spec.order)
                .bind(spec.is_not_started)
                .bind(spec.is_draft)
                .bind(spec.is_completed)
                .execute(pool)
                .await
                .map_err(error_text)?;
                seeded_statuses += done.rows_affected();
            }
        }

        if len < 1000 {
            break;
        }
        after_id = last;
    }

    let mut backfilled_incidents: u64 = 0;
    loop {
        let done = sqlx::query(POSTMORTEM_STATUS_BACKFILL_SQL)
            .execute(pool)
            .await
            .map_err(error_text)?;
        let affected = done.rows_affected();
        backfilled_incidents += affected;
        if affected == 0 {
            break;
        }
    }

    tracing::info!(
        "AddDefaultPostmortemStatusesToExistingProjects: seeded {seeded_statuses} status(es), backfilled {backfilled_incidents} incident(s)."
    );
    Ok(())
}

// ============================================================================
// 8. BackfillProjectMilestones (#164)
// ============================================================================

const MILESTONE_BATCH_SIZE: i64 = 200;
const DELIVERED_NOTIFICATION_STATUSES: &[&str] =
    &["Sent", "Acknowledged", "Passed On", "Not Answered"];
const ARCHIVED_POLICY_STATUS_MESSAGE: &str =
    "Not executed: this on-call policy is archived, so it paged no one. Unarchive it to use it again.";

/// `BackfillProjectMilestones` (intentionally includes soft-deleted rows).
pub(super) async fn backfill_project_milestones(pool: &PgPool) -> Result<(), String> {
    let mut after_id: Option<Uuid> = None;
    let mut inserted_total: u64 = 0;

    let simple_sources: &[(ActivationMilestone, &str)] = &[
        (
            ActivationMilestone::FirstMonitorCreated,
            r#"SELECT "projectId", MIN("createdAt") AS "reachedAt"
               FROM "Monitor"
               WHERE "projectId" = ANY($1::uuid[])
               GROUP BY "projectId""#,
        ),
        (
            ActivationMilestone::FirstCheckResultReceived,
            r#"SELECT "projectId", MIN("reachedAt") AS "reachedAt"
               FROM (
                   SELECT "projectId", "createdAt" AS "reachedAt"
                   FROM "MonitorProbe"
                   WHERE "projectId" = ANY($1::uuid[]) AND "lastPingAt" IS NOT NULL
                   UNION ALL
                   SELECT "projectId", "createdAt" AS "reachedAt"
                   FROM "Monitor"
                   WHERE "projectId" = ANY($1::uuid[])
                     AND (
                         "serverMonitorRequestReceivedAt" IS NOT NULL
                         OR "incomingEmailMonitorLastEmailReceivedAt" IS NOT NULL
                         OR "incomingMonitorRequest" IS NOT NULL
                     )
               ) AS "results"
               GROUP BY "projectId""#,
        ),
        (
            ActivationMilestone::FirstIncidentOrAlertAcknowledged,
            r#"SELECT "projectId", MIN("reachedAt") AS "reachedAt"
               FROM (
                   SELECT "timeline"."projectId", "timeline"."createdAt" AS "reachedAt"
                   FROM "IncidentStateTimeline" AS "timeline"
                   JOIN "IncidentState" AS "state" ON "state"."_id" = "timeline"."incidentStateId"
                   WHERE "timeline"."projectId" = ANY($1::uuid[])
                     AND "timeline"."createdByUserId" IS NOT NULL
                     AND ("state"."isAcknowledgedState" = true OR "state"."isResolvedState" = true)
                   UNION ALL
                   SELECT "timeline"."projectId", "timeline"."createdAt" AS "reachedAt"
                   FROM "AlertStateTimeline" AS "timeline"
                   JOIN "AlertState" AS "state" ON "state"."_id" = "timeline"."alertStateId"
                   WHERE "timeline"."projectId" = ANY($1::uuid[])
                     AND "timeline"."createdByUserId" IS NOT NULL
                     AND ("state"."isAcknowledgedState" = true OR "state"."isResolvedState" = true)
               ) AS "acknowledgements"
               GROUP BY "projectId""#,
        ),
        (
            ActivationMilestone::SecondMemberJoined,
            r#"SELECT "projectId", "joinedAt" AS "reachedAt"
               FROM (
                   SELECT "projectId", "joinedAt",
                          ROW_NUMBER() OVER (PARTITION BY "projectId" ORDER BY "joinedAt", "userId") AS "position"
                   FROM (
                       SELECT "projectId", "userId",
                              MIN(COALESCE("invitationAcceptedAt", "createdAt")) AS "joinedAt"
                       FROM "TeamMember"
                       WHERE "projectId" = ANY($1::uuid[])
                         AND "hasAcceptedInvitation" = true
                         AND "userId" IS NOT NULL
                       GROUP BY "projectId", "userId"
                   ) AS "members"
               ) AS "ranked"
               WHERE "position" = 2"#,
        ),
        (
            ActivationMilestone::FirstStatusPageMonitorAdded,
            r#"SELECT "projectId", MIN("createdAt") AS "reachedAt"
               FROM "StatusPageResource"
               WHERE "projectId" = ANY($1::uuid[])
                 AND ("monitorId" IS NOT NULL OR "monitorGroupId" IS NOT NULL)
               GROUP BY "projectId""#,
        ),
        (
            ActivationMilestone::FirstStatusPageSubscriberAdded,
            r#"SELECT "projectId", MIN("createdAt") AS "reachedAt"
               FROM "StatusPageSubscriber"
               WHERE "projectId" = ANY($1::uuid[])
                 AND "isSubscriptionConfirmed" = true
               GROUP BY "projectId""#,
        ),
        (
            ActivationMilestone::FirstLogsReceived,
            r#"SELECT "projectId", MIN("createdAt") AS "reachedAt"
               FROM "TelemetryUsageBilling"
               WHERE "projectId" = ANY($1::uuid[]) AND "productType" = 'Logs'
               GROUP BY "projectId""#,
        ),
        (
            ActivationMilestone::FirstTracesReceived,
            r#"SELECT "projectId", MIN("createdAt") AS "reachedAt"
               FROM "TelemetryUsageBilling"
               WHERE "projectId" = ANY($1::uuid[]) AND "productType" = 'Traces'
               GROUP BY "projectId""#,
        ),
        (
            ActivationMilestone::FirstMetricsReceived,
            r#"SELECT "projectId", MIN("createdAt") AS "reachedAt"
               FROM "TelemetryUsageBilling"
               WHERE "projectId" = ANY($1::uuid[]) AND "productType" = 'Metrics'
               GROUP BY "projectId""#,
        ),
        (
            ActivationMilestone::FirstExceptionsReceived,
            r#"SELECT "projectId", MIN("createdAt") AS "reachedAt"
               FROM "TelemetryUsageBilling"
               WHERE "projectId" = ANY($1::uuid[]) AND "exceptionDataIngestedInGB" > 0
               GROUP BY "projectId""#,
        ),
        (
            ActivationMilestone::FirstProfilesReceived,
            r#"SELECT "projectId", MIN("createdAt") AS "reachedAt"
               FROM "TelemetryUsageBilling"
               WHERE "projectId" = ANY($1::uuid[]) AND "productType" = 'Profiles'
               GROUP BY "projectId""#,
        ),
    ];

    loop {
        let project_ids: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT "_id" FROM "Project"
               WHERE ($2::uuid IS NULL OR "_id" > $2::uuid)
               ORDER BY "_id" ASC
               LIMIT $1"#,
        )
        .bind(MILESTONE_BATCH_SIZE)
        .bind(after_id)
        .fetch_all(pool)
        .await
        .map_err(error_text)?;

        if project_ids.is_empty() {
            break;
        }
        let len = project_ids.len();
        let last = project_ids.last().copied();

        for &(milestone, source_sql) in simple_sources {
            let sql = format!(
                r#"WITH "reached" AS ({source_sql})
                   INSERT INTO "ProjectMilestone" ("projectId", "milestone", "reachedAt", "wasBackfilled", "version",
                       "createdByActorType")
                   SELECT "projectId", $2::varchar, "reachedAt", true, 1, 'System'
                   FROM "reached"
                   WHERE "projectId" IS NOT NULL AND "reachedAt" IS NOT NULL
                   ON CONFLICT ("projectId", "milestone") DO NOTHING"#
            );
            let done = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(&project_ids)
                .bind(milestone.as_str())
                .execute(pool)
                .await
                .map_err(error_text)?;
            inserted_total += done.rows_affected();
        }

        // FirstNotificationDelivered (needs $2 status array)
        let notif_done = sqlx::query(
            r#"WITH "reached" AS (
                   SELECT "projectId", MIN("createdAt") AS "reachedAt"
                   FROM "UserOnCallLogTimeline"
                   WHERE "projectId" = ANY($1::uuid[])
                     AND "status" = ANY($2::text[])
                   GROUP BY "projectId"
               )
               INSERT INTO "ProjectMilestone" ("projectId", "milestone", "reachedAt", "wasBackfilled", "version",
                   "createdByActorType")
               SELECT "projectId", $3::varchar, "reachedAt", true, 1, 'System'
               FROM "reached"
               WHERE "projectId" IS NOT NULL AND "reachedAt" IS NOT NULL
               ON CONFLICT ("projectId", "milestone") DO NOTHING"#,
        )
        .bind(&project_ids)
        .bind(DELIVERED_NOTIFICATION_STATUSES)
        .bind(ActivationMilestone::FirstNotificationDelivered.as_str())
        .execute(pool)
        .await
        .map_err(error_text)?;
        inserted_total += notif_done.rows_affected();

        // FirstOnCallPolicyExecuted (needs $2 archived policy message)
        let oncall_done = sqlx::query(
            r#"WITH "reached" AS (
                   SELECT "projectId", MIN("createdAt") AS "reachedAt"
                   FROM "OnCallDutyPolicyExecutionLog"
                   WHERE "projectId" = ANY($1::uuid[])
                     AND "onCallDutyPolicyId" IS NOT NULL
                     AND "statusMessage" IS DISTINCT FROM $2
                   GROUP BY "projectId"
               )
               INSERT INTO "ProjectMilestone" ("projectId", "milestone", "reachedAt", "wasBackfilled", "version",
                   "createdByActorType")
               SELECT "projectId", $3::varchar, "reachedAt", true, 1, 'System'
               FROM "reached"
               WHERE "projectId" IS NOT NULL AND "reachedAt" IS NOT NULL
               ON CONFLICT ("projectId", "milestone") DO NOTHING"#,
        )
        .bind(&project_ids)
        .bind(ARCHIVED_POLICY_STATUS_MESSAGE)
        .bind(ActivationMilestone::FirstOnCallPolicyExecuted.as_str())
        .execute(pool)
        .await
        .map_err(error_text)?;
        inserted_total += oncall_done.rows_affected();

        if (len as i64) < MILESTONE_BATCH_SIZE {
            break;
        }
        after_id = last;
    }

    tracing::info!("BackfillProjectMilestones: inserted {inserted_total} milestone row(s).");
    Ok(())
}

// ============================================================================
// 9. MoveRunbookApprovalsBeforeTheirSteps (#172)
// ============================================================================

fn can_step_require_approval(step: &Value) -> bool {
    step.as_object()
        .and_then(|o| o.get("type"))
        .and_then(Value::as_str)
        .is_some_and(|t| !t.is_empty() && t != "Manual")
}

fn has_approval_after_step(step: &Value) -> bool {
    can_step_require_approval(step)
        && step
            .as_object()
            .and_then(|o| o.get("requireApproval"))
            .and_then(Value::as_bool)
            == Some(true)
}

fn step_order_number(step: &Value) -> f64 {
    step.as_object()
        .and_then(|o| o.get("order"))
        .and_then(Value::as_f64)
        .filter(|n| n.is_finite())
        .unwrap_or(0.0)
}

fn approval_after_last_step_id(last_step: &Value, taken_ids: &HashSet<String>) -> String {
    let base = last_step
        .as_object()
        .and_then(|o| o.get("id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|id| format!("{id}-approval"))
        .unwrap_or_else(|| "approval-after-last-step".to_string());
    if !taken_ids.contains(&base) {
        return base;
    }
    let mut suffix = 2usize;
    loop {
        let candidate = format!("{base}-{suffix}");
        if !taken_ids.contains(&candidate) {
            return candidate;
        }
        suffix += 1;
    }
}

/// Pure raw-JSON transform matching `RunbookApprovalsMove.moveApprovalsBeforeTheirSteps`
/// without deserializing into a typed `RunbookStep` (preserving all unknown JSON keys).
pub(crate) fn move_runbook_approvals_raw_json(steps_value: &Value) -> Option<Value> {
    let steps = steps_value.as_array()?;
    if !steps.iter().any(has_approval_after_step) {
        return None;
    }

    let mut run_order: Vec<usize> = (0..steps.len()).collect();
    run_order.sort_by(|&a, &b| {
        let oa = step_order_number(&steps[a]);
        let ob = step_order_number(&steps[b]);
        oa.total_cmp(&ob).then_with(|| a.cmp(&b))
    });

    let mut approved_before: HashSet<usize> = HashSet::new();
    let mut is_approved_after_last = false;

    for (pos, &idx) in run_order.iter().enumerate() {
        if !has_approval_after_step(&steps[idx]) {
            continue;
        }
        if let Some(&next_idx) = run_order.get(pos + 1) {
            if can_step_require_approval(&steps[next_idx]) {
                approved_before.insert(next_idx);
            }
        } else {
            is_approved_after_last = true;
        }
    }

    let mut taken_ids: HashSet<String> = HashSet::new();
    let mut max_order: i64 = 0;
    let mut new_steps: Vec<Value> =
        Vec::with_capacity(steps.len() + usize::from(is_approved_after_last));

    for (idx, step) in steps.iter().enumerate() {
        let mut cloned = step.clone();
        if let Some(obj) = cloned.as_object_mut() {
            if let Some(id) = obj.get("id").and_then(Value::as_str) {
                taken_ids.insert(id.to_string());
            }
            let ord = step_order_number(&Value::Object(obj.clone())).round() as i64;
            max_order = max_order.max(ord);
            obj.remove("requireApproval");
            if approved_before.contains(&idx) {
                obj.insert(
                    "requireApprovalBeforeRunning".to_string(),
                    Value::Bool(true),
                );
            }
        }
        new_steps.push(cloned);
    }

    if is_approved_after_last {
        if let Some(&last_idx) = run_order.last() {
            let new_id = approval_after_last_step_id(&steps[last_idx], &taken_ids);
            let new_order = (max_order + 1).max(steps.len() as i64);
            new_steps.push(json!({
                "id": new_id,
                "order": new_order,
                "type": "Manual",
                "title": "Approve the result",
                "description": "Check what the steps above did, then mark this step complete to finish the run.",
                "config": {}
            }));
        }
    }

    Some(Value::Array(new_steps))
}

/// `MoveRunbookApprovalsBeforeTheirSteps`.
pub(super) async fn move_runbook_approvals_before_their_steps(pool: &PgPool) -> Result<(), String> {
    let rows = sqlx::query(
        r#"SELECT "_id", "steps"
           FROM "Runbook"
           WHERE "deletedAt" IS NULL
             AND "steps" IS NOT NULL
             AND "steps"::text LIKE '%"requireApproval"%'
           ORDER BY "_id""#,
    )
    .fetch_all(pool)
    .await
    .map_err(error_text)?;

    let mut moved: u64 = 0;
    for row in rows {
        let id: Uuid = row.try_get("_id").map_err(error_text)?;
        let before: Option<Value> = row.try_get("steps").map_err(error_text)?;
        let Some(before) = before else {
            continue;
        };
        let Some(after) = move_runbook_approvals_raw_json(&before) else {
            continue;
        };
        match sqlx::query(
            r#"UPDATE "Runbook"
               SET "steps" = $1::jsonb,
                   "updatedAt" = now(),
                   "version" = "version" + 1
               WHERE "_id" = $2
                 AND "deletedAt" IS NULL
                 AND "steps" = $3::jsonb"#,
        )
        .bind(&after)
        .bind(id)
        .bind(&before)
        .execute(pool)
        .await
        {
            Ok(done) => moved += done.rows_affected(),
            Err(err) => {
                tracing::error!(
                    "MoveRunbookApprovalsBeforeTheirSteps: failed updating Runbook {id}: {err}"
                );
            }
        }
    }

    tracing::info!("MoveRunbookApprovalsBeforeTheirSteps: moved {moved} runbook(s).");
    Ok(())
}

// ============================================================================
// 10. RestoreCutMicrosoftTeamsChatIds (#191)
// ============================================================================

const TEAMS_CUT_LENGTH_UTF16: usize = 100;
const WORKSPACE_STORED_ID_MAX_UTF16: usize = 500;

fn utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}

pub(crate) fn utf16_prefix(s: &str, max_units: usize) -> String {
    let mut units = 0usize;
    let mut byte_end = 0usize;
    for (idx, ch) in s.char_indices() {
        let ch_units = ch.len_utf16();
        if units + ch_units > max_units {
            break;
        }
        units += ch_units;
        byte_end = idx + ch.len_utf8();
    }
    s[..byte_end].to_string()
}

pub(crate) fn build_unambiguous_teams_cut_map(chat_ids: &HashSet<String>) -> Vec<(String, String)> {
    let mut by_cut: HashMap<String, Vec<String>> = HashMap::new();
    for id in chat_ids {
        if utf16_len(id) > TEAMS_CUT_LENGTH_UTF16 {
            let cut = utf16_prefix(id, TEAMS_CUT_LENGTH_UTF16);
            by_cut.entry(cut).or_default().push(id.clone());
        }
    }
    let mut out = Vec::new();
    for (cut, mut wholes) in by_cut {
        if wholes.len() == 1 {
            if let Some(whole) = wholes.pop() {
                if utf16_len(&whole) <= WORKSPACE_STORED_ID_MAX_UTF16 {
                    out.push((cut, whole));
                }
            }
        }
    }
    out
}

/// `RestoreCutMicrosoftTeamsChatIds`.
pub(super) async fn restore_cut_microsoft_teams_chat_ids(pool: &PgPool) -> Result<(), String> {
    let rows = sqlx::query(
        r#"SELECT "projectId", "miscData"->'availableChats' AS "availableChats"
           FROM "WorkspaceProjectAuthToken"
           WHERE "workspaceType" = 'MicrosoftTeams'
             AND jsonb_typeof("miscData"->'availableChats') = 'object'"#,
    )
    .fetch_all(pool)
    .await
    .map_err(error_text)?;

    let mut by_project: HashMap<Uuid, HashSet<String>> = HashMap::new();
    for row in rows {
        let project_id: Option<Uuid> = row.try_get("projectId").map_err(error_text)?;
        let available: Option<Value> = row.try_get("availableChats").map_err(error_text)?;
        let (Some(project_id), Some(Value::Object(map))) = (project_id, available) else {
            continue;
        };
        let set = by_project.entry(project_id).or_default();
        for (key, val) in map {
            if !key.is_empty() {
                set.insert(key);
            }
            if let Some(id) = val
                .as_object()
                .and_then(|o| o.get("id"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                set.insert(id.to_string());
            }
        }
    }

    let mut restored: u64 = 0;
    for (project_id, chat_ids) in by_project {
        let pairs = build_unambiguous_teams_cut_map(&chat_ids);
        if pairs.is_empty() {
            continue;
        }
        let cuts: Vec<String> = pairs.iter().map(|(c, _)| c.clone()).collect();
        let wholes: Vec<String> = pairs.iter().map(|(_, w)| w.clone()).collect();

        for table in ["WorkspaceLiveMessage", "WorkspaceNotificationLog"] {
            let sql = format!(
                r#"UPDATE "{table}" AS "row"
                   SET "channelId" = "chat"."id"
                   FROM unnest($2::text[], $3::text[]) AS "chat"("cutId", "id")
                   WHERE "row"."projectId" = $1
                     AND "row"."workspaceType" = 'MicrosoftTeams'
                     AND "row"."channelId" = "chat"."cutId""#
            );
            match sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(project_id)
                .bind(&cuts)
                .bind(&wholes)
                .execute(pool)
                .await
            {
                Ok(done) => restored += done.rows_affected(),
                Err(err) => {
                    tracing::error!(
                        "RestoreCutMicrosoftTeamsChatIds: failed updating {table} for project {project_id}: {err}"
                    );
                }
            }
        }
    }

    tracing::info!(
        "RestoreCutMicrosoftTeamsChatIds: restored {restored} Microsoft Teams chat ID row(s)."
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn move_runbook_approvals_preserves_unknown_keys_and_handles_last_step() {
        let raw = json!([
            {
                "id": "step-1",
                "order": 1,
                "type": "Bash",
                "title": "Run script",
                "requireApproval": true,
                "customExtra": 42
            },
            {
                "id": "step-2",
                "order": 2,
                "type": "Bash",
                "title": "Finish",
                "requireApproval": true
            }
        ]);

        let moved = move_runbook_approvals_raw_json(&raw);
        assert!(moved.is_some());
        if let Some(Value::Array(steps)) = moved {
            assert_eq!(steps.len(), 3);
            assert!(steps[0].get("requireApproval").is_none());
            assert_eq!(steps[0]["customExtra"], json!(42));
            assert_eq!(steps[1]["requireApprovalBeforeRunning"], json!(true));
            assert!(steps[1].get("requireApproval").is_none());
            assert_eq!(steps[2]["type"], json!("Manual"));
            assert_eq!(steps[2]["id"], json!("step-2-approval"));
            assert_eq!(steps[2]["order"], json!(3));
            // Idempotent
            assert!(move_runbook_approvals_raw_json(&Value::Array(steps)).is_none());
        }

        // Only requireApproval: false -> untouched!
        let untouched = json!([
            { "id": "s1", "order": 1, "type": "Bash", "requireApproval": false }
        ]);
        assert!(move_runbook_approvals_raw_json(&untouched).is_none());
    }

    #[test]
    fn build_unambiguous_teams_cut_map_drops_ambiguous_and_overlong_ids() {
        let prefix = "19:".to_string() + &"a".repeat(97);
        let good = format!("{prefix}-unique-tail");
        let amb_prefix = "19:".to_string() + &"b".repeat(97);
        let amb1 = format!("{amb_prefix}-one");
        let amb2 = format!("{amb_prefix}-two");
        let overlong = "19:".to_string() + &"c".repeat(500);
        let short = "19:short".to_string();

        let ids = HashSet::from([good.clone(), amb1, amb2, overlong, short]);
        let map = build_unambiguous_teams_cut_map(&ids);
        assert_eq!(map, vec![(prefix, good)]);
    }

    #[test]
    fn mint_unsubscribe_token_hex_is_64_lowercase_hex_chars() {
        let token = mint_unsubscribe_token_hex();
        assert_eq!(token.len(), 64);
        assert!(token
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)));
    }
}
