//! Rust ports of the 32 self-contained early pre-17.0.0 PostgreSQL data
//! migrations (Wave 2: `#2`..`#89`, excluding the 5 intentional no-ops and
//! 5 domain/billing-backed migrations dispatched via `DomainDataMigrationRunner`).

use crate::error_text;
use chrono::{DateTime, Datelike, Duration as ChronoDuration, Months, NaiveDate, Timelike, Utc};
use ou_auth::default_notification_settings::DEFAULT_NOTIFICATION_SETTING_EVENTS;
use ou_db_pg::list_order::{collision_changes, ListOrderItem, SortOrder};
use ou_db_pg::{whole_json, Slug};
use serde_json::Value;
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

const PAGE_SIZE: i64 = 500;
const BRAND_GREEN: &str = "#2ab57d";
const ZERO_UUID: Uuid = Uuid::nil();

/// Exact 20 bright colors from `Common/Types/BrandColors.ts` (`BrightColors`).
const BRIGHT_COLORS: &[&str] = &[
    "#000000", "#6366f1", "#22c55e", "#ef4444", "#06b6d4", "#ec4899", "#f97316", "#a855f7",
    "#ffbf53", "#14b8a6", "#6b7280", "#b70400", "#3b82f6", "#f43f5e", "#d946ef", "#8b5cf6",
    "#0ea5e9", "#10b981", "#84cc16", "#f59e0b",
];

/// Runs one of the 32 self-contained early pre-17.0.0 PG data migrations,
/// returning `None` if `name` is not handled here.
pub(super) async fn run_early_pg_migration(
    name: &str,
    pool: &PgPool,
    encryption_secret: &str,
) -> Option<Result<(), String>> {
    match name {
        "AddOwnerInfoToProjects" => Some(add_owner_info_to_projects(pool).await),
        "MigrateDefaultUserNotificationSetting" | "RefreshDefaultUserNotificationSetting" => {
            Some(seed_default_user_notification_settings(pool).await)
        }
        "AddMonitoringDatesToMonitor" => Some(add_monitoring_dates_to_monitor(pool).await),
        "AddEndedState" => Some(add_ended_state(pool).await),
        "AddDefaultGlobalConfig" => Some(add_default_global_config(pool).await),
        "AddPostedAtToPublicNotes" => Some(add_posted_at_to_public_notes(pool).await),
        "AddDowntimeMonitorStatusToStatusPage" => {
            Some(add_downtime_monitor_status_to_status_page(pool).await)
        }
        "AddEndDateToMonitorStatusTimeline" => Some(
            add_end_date_to_timeline(pool, "Monitor", "MonitorStatusTimeline", "monitorId").await,
        ),
        "AddEndDateToScheduledEventsStateTimeline" => Some(
            add_end_date_to_timeline(
                pool,
                "ScheduledMaintenance",
                "ScheduledMaintenanceStateTimeline",
                "scheduledMaintenanceId",
            )
            .await,
        ),
        "AddEndDateToIncidentStateTimeline" => Some(
            add_end_date_to_timeline(pool, "Incident", "IncidentStateTimeline", "incidentId").await,
        ),
        "AddStartDateToIncidentStateTimeline" => Some(
            add_start_date_to_timeline(pool, "Incident", "IncidentStateTimeline", "incidentId")
                .await,
        ),
        "AddStartDateToMonitorStatusTimeline" => Some(
            add_start_date_to_timeline(pool, "Monitor", "MonitorStatusTimeline", "monitorId").await,
        ),
        "AddStartDateToScheduledEventsStateTimeline" => Some(
            add_start_date_to_timeline(
                pool,
                "ScheduledMaintenance",
                "ScheduledMaintenanceStateTimeline",
                "scheduledMaintenanceId",
            )
            .await,
        ),
        "AddSecretKeyToIncomingRequestMonitor" => {
            Some(add_secret_key_to_incoming_request_monitor(pool, encryption_secret).await)
        }
        "AddTelemetryServiceColor" => Some(add_telemetry_service_color(pool).await),
        "AddEndDateToMonitorStatusTimelineWhereEndDateIsMissing" => {
            Some(add_end_date_to_monitor_status_timeline_where_missing(pool).await)
        }
        "MigrateServiceLanguageToTechStack" => {
            Some(migrate_service_language_to_tech_stack(pool).await)
        }
        "AddDefaultAlertSeverityAndStateToExistingProjects" => {
            Some(add_default_alert_severity_and_state_to_existing_projects(pool).await)
        }
        "AddIsSubscriptionConfirmedToSubscribers" => {
            Some(add_is_subscription_confirmed_to_subscribers(pool).await)
        }
        "AddIncidentNumber" => {
            Some(backfill_sequence_number(pool, "Incident", "incidentNumber").await)
        }
        "RenameRuleTypeInUserNotificationRule" => {
            Some(rename_rule_type_in_user_notification_rule(pool).await)
        }
        "AddSubscriberFooterTextToStatusPage" => {
            Some(add_subscriber_footer_text_to_status_page(pool).await)
        }
        "AddAlertNumber" => Some(backfill_sequence_number(pool, "Alert", "alertNumber").await),
        "AddScheduledMaintenanceNumber" => Some(
            backfill_sequence_number(pool, "ScheduledMaintenance", "scheduledMaintenanceNumber")
                .await,
        ),
        "UpdateRemiderDateInScheduledEvent" => {
            Some(update_reminder_date_in_scheduled_event(pool).await)
        }
        "StartOnCallUserTimeLog" => Some(start_on_call_user_time_log(pool).await),
        "LowercaseDomains" => Some(lowercase_domains(pool).await),
        "AddDefaultIncidentRolesToExistingProjects" => {
            Some(add_default_incident_roles_to_existing_projects(pool).await)
        }
        "AddDefaultIconsToIncidentRoles" => Some(add_default_icons_to_incident_roles(pool).await),
        "UpdateObserverRoleToAllowMultipleUsers" => {
            Some(update_observer_role_to_allow_multiple_users(pool).await)
        }
        "AddInstanceIdToGlobalConfig" => Some(add_instance_id_to_global_config(pool).await),
        _ => None,
    }
}

// ============================================================================
// #2 AddOwnerInfoToProjects
// ============================================================================

async fn add_owner_info_to_projects(pool: &PgPool) -> Result<(), String> {
    let mut after: Option<Uuid> = None;
    loop {
        let project_ids: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT "_id" FROM "Project"
               WHERE "createdOwnerEmail" IS NULL
                 AND "deletedAt" IS NULL
                 AND ($2::uuid IS NULL OR "_id" > $2::uuid)
               ORDER BY "_id" ASC
               LIMIT $1"#,
        )
        .bind(PAGE_SIZE)
        .bind(after)
        .fetch_all(pool)
        .await
        .map_err(error_text)?;

        if project_ids.is_empty() {
            break;
        }
        let page_len = project_ids.len();
        after = project_ids.last().copied();

        for project_id in project_ids {
            let perm_rows = sqlx::query(
                r#"SELECT tp."teamId",
                          COALESCE(tp."isBlockPermission", FALSE) AS "isBlock",
                          EXISTS (
                              SELECT 1 FROM "TeamPermissionLabel" tpl
                              WHERE tpl."teamPermissionId" = tp."_id"
                          ) AS "hasLabels"
                   FROM "TeamPermission" tp
                   WHERE tp."projectId" = $1
                     AND tp."permission" = 'ProjectOwner'
                     AND tp."deletedAt" IS NULL
                     AND tp."teamId" IS NOT NULL"#,
            )
            .bind(project_id)
            .fetch_all(pool)
            .await
            .map_err(error_text)?;

            let mut allow_teams: HashSet<Uuid> = HashSet::new();
            let mut block_teams: HashSet<Uuid> = HashSet::new();
            let mut relevant_teams: HashSet<Uuid> = HashSet::new();
            for row in perm_rows {
                let team_id: Uuid = row.try_get("teamId").map_err(error_text)?;
                let is_block: bool = row.try_get("isBlock").map_err(error_text)?;
                let has_labels: bool = row.try_get("hasLabels").map_err(error_text)?;
                relevant_teams.insert(team_id);
                if is_block {
                    if !has_labels {
                        block_teams.insert(team_id);
                    }
                } else {
                    allow_teams.insert(team_id);
                }
            }
            if allow_teams.is_empty() {
                continue;
            }
            let team_vec: Vec<Uuid> = relevant_teams.into_iter().collect();
            let member_rows = sqlx::query(
                r#"SELECT "userId", "teamId"
                   FROM "TeamMember"
                   WHERE "projectId" = $1
                     AND "teamId" = ANY($2::uuid[])
                     AND "hasAcceptedInvitation" = TRUE
                     AND "deletedAt" IS NULL
                     AND "userId" IS NOT NULL
                   ORDER BY "createdAt" ASC, "_id" ASC"#,
            )
            .bind(project_id)
            .bind(&team_vec)
            .fetch_all(pool)
            .await
            .map_err(error_text)?;

            let mut user_order: Vec<Uuid> = Vec::new();
            let mut teams_by_user: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
            for row in member_rows {
                let user_id: Uuid = row.try_get("userId").map_err(error_text)?;
                let team_id: Uuid = row.try_get("teamId").map_err(error_text)?;
                let entry = teams_by_user.entry(user_id).or_insert_with(|| {
                    user_order.push(user_id);
                    Vec::new()
                });
                entry.push(team_id);
            }

            let owner_id = user_order.into_iter().find(|uid| {
                teams_by_user.get(uid).is_some_and(|teams| {
                    teams.iter().any(|t| allow_teams.contains(t))
                        && !teams.iter().any(|t| block_teams.contains(t))
                })
            });
            let Some(owner_id) = owner_id else {
                continue;
            };

            let user_row = sqlx::query(
                r#"SELECT "email", "name", "companyName", "companyPhoneNumber"
                   FROM "User"
                   WHERE "_id" = $1 AND "deletedAt" IS NULL
                   LIMIT 1"#,
            )
            .bind(owner_id)
            .fetch_optional(pool)
            .await
            .map_err(error_text)?;
            let Some(user_row) = user_row else {
                continue;
            };

            let email: Option<String> = user_row.try_get("email").map_err(error_text)?;
            let name: Option<String> = user_row.try_get("name").map_err(error_text)?;
            let company: Option<String> = user_row.try_get("companyName").map_err(error_text)?;
            let phone: Option<String> =
                user_row.try_get("companyPhoneNumber").map_err(error_text)?;

            sqlx::query(
                r#"UPDATE "Project"
                   SET "createdOwnerEmail" = $2,
                       "createdOwnerPhone" = $3,
                       "createdOwnerName" = $4,
                       "createdOwnerCompanyName" = $5,
                       "version" = "version" + 1,
                       "updatedAt" = NOW()
                   WHERE "_id" = $1
                     AND "createdOwnerEmail" IS NULL
                     AND "deletedAt" IS NULL"#,
            )
            .bind(project_id)
            .bind(email)
            .bind(phone)
            .bind(name)
            .bind(company)
            .execute(pool)
            .await
            .map_err(error_text)?;
        }

        if (page_len as i64) < PAGE_SIZE {
            break;
        }
    }
    Ok(())
}

// ============================================================================
// #3 & #36 MigrateDefaultUserNotificationSetting / RefreshDefaultUserNotificationSetting
// ============================================================================

async fn seed_default_user_notification_settings(pool: &PgPool) -> Result<(), String> {
    for &(event_type, alert_by_push) in DEFAULT_NOTIFICATION_SETTING_EVENTS {
        sqlx::query(
            r#"INSERT INTO "UserNotificationSetting" (
                   "version", "projectId", "userId", "eventType",
                   "alertByEmail", "alertBySMS", "alertByCall", "alertByPush",
                   "alertByWhatsApp", "alertByTelegram", "alertByWebhook",
                   "alertBySlack", "alertByMicrosoftTeams", "alertByMattermost",
                   "alertByCustomChannel", "createdByActorType"
               )
               SELECT 1, m."projectId", m."userId", $1::text,
                      TRUE, FALSE, FALSE, $2,
                      FALSE, FALSE, FALSE,
                      FALSE, FALSE, FALSE,
                      FALSE, 'System'
               FROM (
                   SELECT DISTINCT tm."projectId", tm."userId"
                   FROM "TeamMember" tm
                   INNER JOIN "User" u
                       ON u."_id" = tm."userId"
                      AND u."isEmailVerified" = TRUE
                      AND u."deletedAt" IS NULL
                   INNER JOIN "Project" p
                       ON p."_id" = tm."projectId"
                      AND p."deletedAt" IS NULL
                   WHERE tm."hasAcceptedInvitation" = TRUE
                     AND tm."deletedAt" IS NULL
               ) m
               WHERE NOT EXISTS (
                   SELECT 1 FROM "UserNotificationSetting" existing
                   WHERE existing."projectId" = m."projectId"
                     AND existing."userId" = m."userId"
                     AND existing."eventType" = $1
                     AND existing."deletedAt" IS NULL
               )"#,
        )
        .bind(event_type)
        .bind(alert_by_push)
        .execute(pool)
        .await
        .map_err(error_text)?;
    }
    Ok(())
}

// ============================================================================
// #6 AddMonitoringDatesToMonitor
// ============================================================================

async fn add_monitoring_dates_to_monitor(pool: &PgPool) -> Result<(), String> {
    sqlx::query(
        r#"UPDATE "MonitorProbe"
           SET "nextPingAt" = NOW(), "version" = "version" + 1, "updatedAt" = NOW()
           WHERE "nextPingAt" IS NULL AND "deletedAt" IS NULL"#,
    )
    .execute(pool)
    .await
    .map_err(error_text)?;

    sqlx::query(
        r#"UPDATE "MonitorProbe"
           SET "lastPingAt" = NOW(), "version" = "version" + 1, "updatedAt" = NOW()
           WHERE "lastPingAt" IS NULL AND "deletedAt" IS NULL"#,
    )
    .execute(pool)
    .await
    .map_err(error_text)?;
    Ok(())
}

// ============================================================================
// #7 AddEndedState
// ============================================================================

async fn add_ended_state(pool: &PgPool) -> Result<(), String> {
    let mut after: Option<Uuid> = None;
    loop {
        let project_ids: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT "_id" FROM "Project"
               WHERE "deletedAt" IS NULL
                 AND ($2::uuid IS NULL OR "_id" > $2::uuid)
               ORDER BY "_id" ASC
               LIMIT $1"#,
        )
        .bind(PAGE_SIZE)
        .bind(after)
        .fetch_all(pool)
        .await
        .map_err(error_text)?;

        if project_ids.is_empty() {
            break;
        }
        let page_len = project_ids.len();
        after = project_ids.last().copied();

        for project_id in project_ids {
            let rows = sqlx::query(
                r#"SELECT "_id", "name", "order",
                          COALESCE("isEndedState", FALSE) AS "isEnded",
                          COALESCE("isResolvedState", FALSE) AS "isResolved",
                          "createdAt"
                   FROM "ScheduledMaintenanceState"
                   WHERE "projectId" = $1 AND "deletedAt" IS NULL
                   ORDER BY "order" ASC, "createdAt" ASC, "_id" ASC"#,
            )
            .bind(project_id)
            .fetch_all(pool)
            .await
            .map_err(error_text)?;

            let mut resolved_order: Option<i16> = None;
            let mut has_ended = false;
            let mut items: Vec<ListOrderItem> = Vec::with_capacity(rows.len());

            for row in rows {
                let id: Uuid = row.try_get("_id").map_err(error_text)?;
                let name: Option<String> = row.try_get("name").map_err(error_text)?;
                let order: i16 = row.try_get("order").map_err(error_text)?;
                let is_ended: bool = row.try_get("isEnded").map_err(error_text)?;
                let is_resolved: bool = row.try_get("isResolved").map_err(error_text)?;
                let created_at: Option<DateTime<Utc>> =
                    row.try_get("createdAt").map_err(error_text)?;

                if is_ended || name.as_deref() == Some("Ended") {
                    has_ended = true;
                }
                if is_resolved && resolved_order.is_none() {
                    resolved_order = Some(order);
                }
                items.push(ListOrderItem {
                    id: id.to_string(),
                    value: Some(f64::from(order)),
                    created_at: created_at.map(|t| t.timestamp_millis()),
                });
            }

            let Some(insert_order) = resolved_order else {
                continue;
            };
            if has_ended {
                continue;
            }

            let new_id = Uuid::new_v4();
            let bumps = collision_changes(
                &items,
                &new_id.to_string(),
                None,
                Some(f64::from(insert_order)),
                SortOrder::Ascending,
            );
            let slug = Slug::get_slug("Ended", Some(100));

            let mut tx = pool.begin().await.map_err(error_text)?;
            for change in bumps.iter().rev() {
                let Ok(sibling_id) = Uuid::parse_str(&change.id) else {
                    continue;
                };
                let next_ord = (change.value.round() as i64).clamp(1, i64::from(i16::MAX)) as i16;
                sqlx::query(
                    r#"UPDATE "ScheduledMaintenanceState"
                       SET "order" = $2, "version" = "version" + 1, "updatedAt" = NOW()
                       WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                )
                .bind(sibling_id)
                .bind(next_ord)
                .execute(&mut *tx)
                .await
                .map_err(error_text)?;
            }

            sqlx::query(
                r#"INSERT INTO "ScheduledMaintenanceState" (
                       "_id", "version", "projectId", "name", "slug", "description",
                       "color", "isEndedState", "order", "createdByActorType",
                       "createdAt", "updatedAt"
                   )
                   VALUES (
                       $1, 1, $2, 'Ended', $3,
                       'Maintenance events switch to this state when they end.',
                       '#4A4A4A', TRUE, $4, 'System', NOW(), NOW()
                   )"#,
            )
            .bind(new_id)
            .bind(project_id)
            .bind(&slug)
            .bind(insert_order)
            .execute(&mut *tx)
            .await
            .map_err(error_text)?;
            tx.commit().await.map_err(error_text)?;
        }

        if (page_len as i64) < PAGE_SIZE {
            break;
        }
    }
    Ok(())
}

// ============================================================================
// #8 AddDefaultGlobalConfig
// ============================================================================

async fn add_default_global_config(pool: &PgPool) -> Result<(), String> {
    sqlx::query(
        r#"INSERT INTO "GlobalConfig" (
               "_id", "version", "instanceId", "emailServerType",
               "sendgridFromName", "smtpFromName", "createdByActorType",
               "createdAt", "updatedAt"
           )
           VALUES ($1, 1, $2, 'Custom SMTP', 'OneUptime', 'OneUptime', 'System', NOW(), NOW())
           ON CONFLICT ("_id") DO NOTHING"#,
    )
    .bind(ZERO_UUID)
    .bind(Uuid::new_v4())
    .execute(pool)
    .await
    .map_err(error_text)?;
    Ok(())
}

// ============================================================================
// #9 AddPostedAtToPublicNotes
// ============================================================================

async fn add_posted_at_to_public_notes(pool: &PgPool) -> Result<(), String> {
    for table in ["IncidentPublicNote", "ScheduledMaintenancePublicNote"] {
        let sql = format!(
            r#"UPDATE "{table}"
               SET "postedAt" = "createdAt", "version" = "version" + 1, "updatedAt" = NOW()
               WHERE "postedAt" IS NULL AND "deletedAt" IS NULL"#
        );
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .execute(pool)
            .await
            .map_err(error_text)?;
    }
    Ok(())
}

// ============================================================================
// #11 AddDowntimeMonitorStatusToStatusPage
// ============================================================================

async fn add_downtime_monitor_status_to_status_page(pool: &PgPool) -> Result<(), String> {
    let mut after: Option<Uuid> = None;
    loop {
        let rows = sqlx::query(
            r#"SELECT "_id", "projectId"
               FROM "StatusPage"
               WHERE "projectId" IS NOT NULL
                 AND "deletedAt" IS NULL
                 AND ($2::uuid IS NULL OR "_id" > $2::uuid)
               ORDER BY "_id" ASC
               LIMIT $1"#,
        )
        .bind(PAGE_SIZE)
        .bind(after)
        .fetch_all(pool)
        .await
        .map_err(error_text)?;

        if rows.is_empty() {
            break;
        }
        let page_len = rows.len();

        for row in rows {
            let sp_id: Uuid = row.try_get("_id").map_err(error_text)?;
            let project_id: Uuid = row.try_get("projectId").map_err(error_text)?;
            after = Some(sp_id);

            let status_ids: Vec<Uuid> = sqlx::query_scalar(
                r#"SELECT "_id" FROM "MonitorStatus"
                   WHERE "projectId" = $1
                     AND COALESCE("isOperationalState", FALSE) = FALSE
                     AND "deletedAt" IS NULL"#,
            )
            .bind(project_id)
            .fetch_all(pool)
            .await
            .map_err(error_text)?;

            let mut tx = pool.begin().await.map_err(error_text)?;
            sqlx::query(r#"DELETE FROM "StatusPageDownMonitorStatus" WHERE "statusPageId" = $1"#)
                .bind(sp_id)
                .execute(&mut *tx)
                .await
                .map_err(error_text)?;

            for status_id in status_ids {
                sqlx::query(
                    r#"INSERT INTO "StatusPageDownMonitorStatus" ("statusPageId", "monitorStatusId")
                       VALUES ($1, $2)
                       ON CONFLICT DO NOTHING"#,
                )
                .bind(sp_id)
                .bind(status_id)
                .execute(&mut *tx)
                .await
                .map_err(error_text)?;
            }

            sqlx::query(
                r#"UPDATE "StatusPage"
                   SET "defaultBarColor" = $2, "version" = "version" + 1, "updatedAt" = NOW()
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(sp_id)
            .bind(BRAND_GREEN)
            .execute(&mut *tx)
            .await
            .map_err(error_text)?;
            tx.commit().await.map_err(error_text)?;
        }

        if (page_len as i64) < PAGE_SIZE {
            break;
        }
    }
    Ok(())
}

// ============================================================================
// #12, #13, #14, #15, #16, #17, #25 State/Status Timeline Dates
// ============================================================================

async fn add_end_date_to_timeline(
    pool: &PgPool,
    parent_table: &str,
    timeline_table: &str,
    fk_col: &str,
) -> Result<(), String> {
    let mut after: Option<Uuid> = None;
    let page_sql = format!(
        r#"SELECT p."_id"
           FROM "{parent_table}" p
           INNER JOIN "Project" proj ON proj."_id" = p."projectId" AND proj."deletedAt" IS NULL
           WHERE p."deletedAt" IS NULL
             AND ($2::uuid IS NULL OR p."_id" > $2::uuid)
           ORDER BY p."_id" ASC
           LIMIT $1"#
    );
    let update_sql = format!(
        r#"WITH ranked AS (
               SELECT t."_id",
                      LEAD(t."createdAt") OVER (
                          PARTITION BY t."{fk_col}"
                          ORDER BY t."createdAt" ASC, t."_id" ASC
                      ) AS next_created_at
               FROM "{timeline_table}" t
               WHERE t."endsAt" IS NULL
                 AND t."deletedAt" IS NULL
                 AND t."{fk_col}" = ANY($1::uuid[])
           )
           UPDATE "{timeline_table}" AS dst
           SET "endsAt" = ranked.next_created_at,
               "version" = dst."version" + 1,
               "updatedAt" = NOW()
           FROM ranked
           WHERE dst."_id" = ranked."_id"
             AND ranked.next_created_at IS NOT NULL
             AND dst."endsAt" IS NULL
             AND dst."deletedAt" IS NULL"#
    );

    loop {
        let ids: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(page_sql.as_str()))
            .bind(PAGE_SIZE)
            .bind(after)
            .fetch_all(pool)
            .await
            .map_err(error_text)?;
        if ids.is_empty() {
            break;
        }
        let page_len = ids.len();
        after = ids.last().copied();
        sqlx::query(sqlx::AssertSqlSafe(update_sql.as_str()))
            .bind(&ids)
            .execute(pool)
            .await
            .map_err(error_text)?;
        if (page_len as i64) < PAGE_SIZE {
            break;
        }
    }
    Ok(())
}

async fn add_start_date_to_timeline(
    pool: &PgPool,
    parent_table: &str,
    timeline_table: &str,
    fk_col: &str,
) -> Result<(), String> {
    let mut after: Option<Uuid> = None;
    let page_sql = format!(
        r#"SELECT t."_id"
           FROM "{timeline_table}" t
           INNER JOIN "{parent_table}" p ON p."_id" = t."{fk_col}" AND p."deletedAt" IS NULL
           INNER JOIN "Project" proj ON proj."_id" = p."projectId" AND proj."deletedAt" IS NULL
           WHERE t."startsAt" IS NULL
             AND t."deletedAt" IS NULL
             AND ($2::uuid IS NULL OR t."_id" > $2::uuid)
           ORDER BY t."_id" ASC
           LIMIT $1"#
    );
    let update_sql = format!(
        r#"UPDATE "{timeline_table}"
           SET "startsAt" = "createdAt", "version" = "version" + 1, "updatedAt" = NOW()
           WHERE "_id" = ANY($1::uuid[])
             AND "startsAt" IS NULL
             AND "deletedAt" IS NULL"#
    );

    loop {
        let ids: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(page_sql.as_str()))
            .bind(PAGE_SIZE)
            .bind(after)
            .fetch_all(pool)
            .await
            .map_err(error_text)?;
        if ids.is_empty() {
            break;
        }
        let page_len = ids.len();
        after = ids.last().copied();
        sqlx::query(sqlx::AssertSqlSafe(update_sql.as_str()))
            .bind(&ids)
            .execute(pool)
            .await
            .map_err(error_text)?;
        if (page_len as i64) < PAGE_SIZE {
            break;
        }
    }
    Ok(())
}

async fn add_end_date_to_monitor_status_timeline_where_missing(
    pool: &PgPool,
) -> Result<(), String> {
    let mut after: Option<Uuid> = None;
    loop {
        let monitor_ids: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT m."_id"
               FROM "Monitor" m
               INNER JOIN "Project" p ON p."_id" = m."projectId" AND p."deletedAt" IS NULL
               WHERE m."deletedAt" IS NULL
                 AND ($2::uuid IS NULL OR m."_id" > $2::uuid)
               ORDER BY m."_id" ASC
               LIMIT $1"#,
        )
        .bind(PAGE_SIZE)
        .bind(after)
        .fetch_all(pool)
        .await
        .map_err(error_text)?;

        if monitor_ids.is_empty() {
            break;
        }
        let page_len = monitor_ids.len();
        after = monitor_ids.last().copied();

        sqlx::query(
            r#"WITH all_timelines AS (
                   SELECT t."_id",
                          LEAD(t."createdAt") OVER (
                              PARTITION BY t."monitorId"
                              ORDER BY t."createdAt" ASC, t."_id" ASC
                          ) AS next_created_at
                   FROM "MonitorStatusTimeline" t
                   WHERE t."deletedAt" IS NULL
                     AND t."monitorId" = ANY($1::uuid[])
               )
               UPDATE "MonitorStatusTimeline" AS dst
               SET "endsAt" = all_timelines.next_created_at,
                   "version" = dst."version" + 1,
                   "updatedAt" = NOW()
               FROM all_timelines
               WHERE dst."_id" = all_timelines."_id"
                 AND dst."endsAt" IS NULL
                 AND all_timelines.next_created_at IS NOT NULL
                 AND dst."deletedAt" IS NULL"#,
        )
        .bind(&monitor_ids)
        .execute(pool)
        .await
        .map_err(error_text)?;

        if (page_len as i64) < PAGE_SIZE {
            break;
        }
    }
    Ok(())
}

// ============================================================================
// #21 AddSecretKeyToIncomingRequestMonitor
// ============================================================================

async fn add_secret_key_to_incoming_request_monitor(
    pool: &PgPool,
    encryption_secret: &str,
) -> Result<(), String> {
    let mut after: Option<Uuid> = None;
    loop {
        let monitor_ids: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT "_id" FROM "Monitor"
               WHERE "monitorType" = 'Incoming Request'
                 AND ("incomingRequestSecretKey" IS NULL OR "incomingRequestSecretKey" = '')
                 AND "deletedAt" IS NULL
                 AND ($2::uuid IS NULL OR "_id" > $2::uuid)
               ORDER BY "_id" ASC
               LIMIT $1"#,
        )
        .bind(PAGE_SIZE)
        .bind(after)
        .fetch_all(pool)
        .await
        .map_err(error_text)?;

        if monitor_ids.is_empty() {
            break;
        }
        let page_len = monitor_ids.len();
        after = monitor_ids.last().copied();

        for monitor_id in monitor_ids {
            let plain = monitor_id.to_string();
            let encrypted = ou_crypto::encrypt(&plain, encryption_secret);
            let hash = ou_crypto::legacy_hash_bare(&plain.to_ascii_lowercase(), encryption_secret);
            sqlx::query(
                r#"UPDATE "Monitor"
                   SET "incomingRequestSecretKey" = $2,
                       "incomingRequestSecretKeyHash" = $3,
                       "version" = "version" + 1,
                       "updatedAt" = NOW()
                   WHERE "_id" = $1
                     AND ("incomingRequestSecretKey" IS NULL OR "incomingRequestSecretKey" = '')
                     AND "deletedAt" IS NULL"#,
            )
            .bind(monitor_id)
            .bind(&encrypted)
            .bind(&hash)
            .execute(pool)
            .await
            .map_err(error_text)?;
        }

        if (page_len as i64) < PAGE_SIZE {
            break;
        }
    }
    Ok(())
}

// ============================================================================
// #22 AddTelemetryServiceColor
// ============================================================================

async fn add_telemetry_service_color(pool: &PgPool) -> Result<(), String> {
    let mut after: Option<Uuid> = None;
    loop {
        let ids: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT "_id" FROM "Service"
               WHERE ("serviceColor" IS NULL OR "serviceColor" = '')
                 AND "deletedAt" IS NULL
                 AND ($2::uuid IS NULL OR "_id" > $2::uuid)
               ORDER BY "_id" ASC
               LIMIT $1"#,
        )
        .bind(PAGE_SIZE)
        .bind(after)
        .fetch_all(pool)
        .await
        .map_err(error_text)?;

        if ids.is_empty() {
            break;
        }
        let page_len = ids.len();
        after = ids.last().copied();

        for id in ids {
            let color = BRIGHT_COLORS[(Uuid::new_v4().as_u128() as usize) % BRIGHT_COLORS.len()];
            sqlx::query(
                r#"UPDATE "Service"
                   SET "serviceColor" = $2, "version" = "version" + 1, "updatedAt" = NOW()
                   WHERE "_id" = $1
                     AND ("serviceColor" IS NULL OR "serviceColor" = '')
                     AND "deletedAt" IS NULL"#,
            )
            .bind(id)
            .bind(color)
            .execute(pool)
            .await
            .map_err(error_text)?;
        }

        if (page_len as i64) < PAGE_SIZE {
            break;
        }
    }
    Ok(())
}

// ============================================================================
// #32 MigrateServiceLanguageToTechStack
// ============================================================================

async fn migrate_service_language_to_tech_stack(pool: &PgPool) -> Result<(), String> {
    sqlx::query(
        r#"UPDATE "Service"
           SET "techStack" = CASE
                   WHEN "serviceLanguage" IS NOT NULL AND "serviceLanguage" <> ''
                   THEN jsonb_build_array("serviceLanguage")
                   ELSE '[]'::jsonb
               END,
               "version" = "version" + 1,
               "updatedAt" = NOW()
           WHERE "techStack" IS NULL AND "deletedAt" IS NULL"#,
    )
    .execute(pool)
    .await
    .map_err(error_text)?;
    Ok(())
}

// ============================================================================
// #35 AddDefaultAlertSeverityAndStateToExistingProjects
// ============================================================================

async fn add_default_alert_severity_and_state_to_existing_projects(
    pool: &PgPool,
) -> Result<(), String> {
    let mut after: Option<Uuid> = None;
    let default_severities: &[(&str, &str, &str, i16)] = &[
        (
            "High",
            "Issues causing very high impact to customers. Immediate attention is required.",
            "#b70400",
            1,
        ),
        (
            "Low",
            "Issues causing low impact to customers.",
            "#ffbf53",
            2,
        ),
    ];
    let default_states: &[(&str, &str, &str, bool, bool, bool, i16)] = &[
        (
            "Identified",
            "When an alert is created, it belongs to this state",
            "#fd625e",
            true,
            false,
            false,
            1,
        ),
        (
            "Acknowledged",
            "When an alert is acknowledged, it belongs to this state.",
            "#ffbf53",
            false,
            true,
            false,
            2,
        ),
        (
            "Resolved",
            "When an alert is resolved, it belongs to this state.",
            "#2ab57d",
            false,
            false,
            true,
            3,
        ),
    ];

    loop {
        let project_ids: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT "_id" FROM "Project"
               WHERE "deletedAt" IS NULL
                 AND ($2::uuid IS NULL OR "_id" > $2::uuid)
               ORDER BY "_id" ASC
               LIMIT $1"#,
        )
        .bind(PAGE_SIZE)
        .bind(after)
        .fetch_all(pool)
        .await
        .map_err(error_text)?;

        if project_ids.is_empty() {
            break;
        }
        let page_len = project_ids.len();
        after = project_ids.last().copied();

        for project_id in project_ids {
            let sev_names: Vec<String> = sqlx::query_scalar(
                r#"SELECT "name" FROM "AlertSeverity"
                   WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "name" IS NOT NULL"#,
            )
            .bind(project_id)
            .fetch_all(pool)
            .await
            .map_err(error_text)?;
            let sev_set: HashSet<String> = sev_names.into_iter().collect();

            for &(name, desc, color, order) in default_severities {
                if sev_set.contains(name) {
                    continue;
                }
                let slug = Slug::get_slug(name, Some(100));
                sqlx::query(
                    r#"INSERT INTO "AlertSeverity" (
                           "_id", "version", "projectId", "name", "slug",
                           "description", "color", "order", "createdByActorType",
                           "createdAt", "updatedAt"
                       )
                       VALUES ($1, 1, $2, $3, $4, $5, $6, $7, 'System', NOW(), NOW())"#,
                )
                .bind(Uuid::new_v4())
                .bind(project_id)
                .bind(name)
                .bind(&slug)
                .bind(desc)
                .bind(color)
                .bind(order)
                .execute(pool)
                .await
                .map_err(error_text)?;
            }

            let state_names: Vec<String> = sqlx::query_scalar(
                r#"SELECT "name" FROM "AlertState"
                   WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "name" IS NOT NULL"#,
            )
            .bind(project_id)
            .fetch_all(pool)
            .await
            .map_err(error_text)?;
            let state_set: HashSet<String> = state_names.into_iter().collect();

            for &(name, desc, color, is_created, is_ack, is_res, order) in default_states {
                if state_set.contains(name) {
                    continue;
                }
                sqlx::query(
                    r#"INSERT INTO "AlertState" (
                           "_id", "version", "projectId", "name", "description", "color",
                           "isCreatedState", "isAcknowledgedState", "isResolvedState",
                           "order", "createdByActorType", "createdAt", "updatedAt"
                       )
                       VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9, 'System', NOW(), NOW())"#,
                )
                .bind(Uuid::new_v4())
                .bind(project_id)
                .bind(name)
                .bind(desc)
                .bind(color)
                .bind(is_created)
                .bind(is_ack)
                .bind(is_res)
                .bind(order)
                .execute(pool)
                .await
                .map_err(error_text)?;
            }
        }

        if (page_len as i64) < PAGE_SIZE {
            break;
        }
    }
    Ok(())
}

// ============================================================================
// #38 AddIsSubscriptionConfirmedToSubscribers
// ============================================================================

async fn add_is_subscription_confirmed_to_subscribers(pool: &PgPool) -> Result<(), String> {
    let mut after: Option<Uuid> = None;
    loop {
        let ids: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT "_id" FROM "StatusPageSubscriber"
               WHERE "deletedAt" IS NULL
                 AND (
                     COALESCE("isSubscriptionConfirmed", FALSE) = FALSE
                     OR "subscriptionConfirmationToken" IS NULL
                     OR "subscriptionConfirmationToken" = ''
                 )
                 AND ($2::uuid IS NULL OR "_id" > $2::uuid)
               ORDER BY "_id" ASC
               LIMIT $1"#,
        )
        .bind(PAGE_SIZE)
        .bind(after)
        .fetch_all(pool)
        .await
        .map_err(error_text)?;

        if ids.is_empty() {
            break;
        }
        let page_len = ids.len();
        after = ids.last().copied();

        sqlx::query(
            r#"UPDATE "StatusPageSubscriber"
               SET "isSubscriptionConfirmed" = TRUE,
                   "subscriptionConfirmationToken" = COALESCE(
                       NULLIF("subscriptionConfirmationToken", ''),
                       (100000 + floor(random() * 900000)::int)::text
                   ),
                   "version" = "version" + 1,
                   "updatedAt" = NOW()
               WHERE "_id" = ANY($1::uuid[]) AND "deletedAt" IS NULL"#,
        )
        .bind(&ids)
        .execute(pool)
        .await
        .map_err(error_text)?;

        if (page_len as i64) < PAGE_SIZE {
            break;
        }
    }
    Ok(())
}

// ============================================================================
// #39, #42, #43 AddIncidentNumber / AddAlertNumber / AddScheduledMaintenanceNumber
// ============================================================================

async fn backfill_sequence_number(
    pool: &PgPool,
    table: &str,
    number_col: &str,
) -> Result<(), String> {
    let mut after: Option<Uuid> = None;
    let update_sql = format!(
        r#"WITH numbered AS (
               SELECT r."_id",
                      ROW_NUMBER() OVER (
                          PARTITION BY r."projectId"
                          ORDER BY r."createdAt" ASC, r."_id" ASC
                      )::integer AS seq_num
               FROM "{table}" r
               WHERE r."projectId" = ANY($1::uuid[])
                 AND r."deletedAt" IS NULL
           )
           UPDATE "{table}" AS dst
           SET "{number_col}" = numbered.seq_num,
               "version" = dst."version" + 1,
               "updatedAt" = NOW()
           FROM numbered
           WHERE dst."_id" = numbered."_id"
             AND dst."deletedAt" IS NULL
             AND dst."{number_col}" IS DISTINCT FROM numbered.seq_num"#
    );

    loop {
        let project_ids: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT "_id" FROM "Project"
               WHERE "deletedAt" IS NULL
                 AND ($2::uuid IS NULL OR "_id" > $2::uuid)
               ORDER BY "_id" ASC
               LIMIT $1"#,
        )
        .bind(PAGE_SIZE)
        .bind(after)
        .fetch_all(pool)
        .await
        .map_err(error_text)?;

        if project_ids.is_empty() {
            break;
        }
        let page_len = project_ids.len();
        after = project_ids.last().copied();

        sqlx::query(sqlx::AssertSqlSafe(update_sql.as_str()))
            .bind(&project_ids)
            .execute(pool)
            .await
            .map_err(error_text)?;

        if (page_len as i64) < PAGE_SIZE {
            break;
        }
    }
    Ok(())
}

// ============================================================================
// #40 RenameRuleTypeInUserNotificationRule
// ============================================================================

/// The kind is written as it is called now, not as this migration once called it: the change of the
/// schema that renamed that name in its turn has run by now, and no page asks for it.
async fn rename_rule_type_in_user_notification_rule(pool: &PgPool) -> Result<(), String> {
    sqlx::query(
        r#"UPDATE "UserNotificationRule" AS r
           SET "ruleType" = 'When incident on-call policy is executed',
               "version" = r."version" + 1,
               "updatedAt" = NOW()
           FROM "Project" p
           WHERE r."projectId" = p."_id"
             AND p."deletedAt" IS NULL
             AND r."deletedAt" IS NULL
             AND r."ruleType" = 'When incident is created during on call'"#,
    )
    .execute(pool)
    .await
    .map_err(error_text)?;
    Ok(())
}

// ============================================================================
// #41 AddSubscriberFooterTextToStatusPage
// ============================================================================

async fn add_subscriber_footer_text_to_status_page(pool: &PgPool) -> Result<(), String> {
    sqlx::query(
        r#"UPDATE "StatusPage" AS sp
           SET "subscriberEmailNotificationFooterText" =
                   'This is an automated email sent to you because you are subscribed to '
                   || COALESCE(NULLIF(sp."pageTitle", ''), sp."name", '')
                   || '.',
               "version" = sp."version" + 1,
               "updatedAt" = NOW()
           FROM "Project" p
           WHERE sp."projectId" = p."_id"
             AND p."deletedAt" IS NULL
             AND sp."deletedAt" IS NULL
             AND (
                 sp."subscriberEmailNotificationFooterText" IS NULL
                 OR sp."subscriberEmailNotificationFooterText" = ''
             )"#,
    )
    .execute(pool)
    .await
    .map_err(error_text)?;
    Ok(())
}

// ============================================================================
// #44 UpdateRemiderDateInScheduledEvent
// ============================================================================

pub(crate) fn next_subscriber_notification_before_event(
    starts_at: DateTime<Utc>,
    send_before: Option<&Value>,
    now: DateTime<Utc>,
) -> Option<DateTime<Utc>> {
    let items = send_before?.as_array()?;
    let mut earliest: Option<DateTime<Utc>> = None;

    for item in items {
        let obj = item.as_object()?;
        let inner = obj.get("value").and_then(Value::as_object).unwrap_or(obj);
        let interval_type = inner.get("intervalType").and_then(Value::as_str)?;
        let count_i64 = inner
            .get("intervalCount")
            .and_then(|v| {
                v.as_i64()
                    .or_else(|| v.as_f64().map(|f| f as i64))
                    .or_else(|| v.as_str().and_then(|s| s.parse::<i64>().ok()))
            })
            .unwrap_or(0);
        if count_i64 <= 0 {
            continue;
        }
        let candidate = match interval_type {
            "Hour" => ChronoDuration::try_hours(count_i64)
                .and_then(|before| starts_at.checked_sub_signed(before)),
            "Day" => ChronoDuration::try_days(count_i64)
                .and_then(|before| starts_at.checked_sub_signed(before)),
            "Week" => ChronoDuration::try_weeks(count_i64)
                .and_then(|before| starts_at.checked_sub_signed(before)),
            "Month" => u32::try_from(count_i64).ok().and_then(|m| {
                let d =
                    NaiveDate::from_ymd_opt(starts_at.year(), starts_at.month(), starts_at.day())?
                        .checked_sub_months(Months::new(m))?;
                d.and_hms_nano_opt(
                    starts_at.hour(),
                    starts_at.minute(),
                    starts_at.second(),
                    starts_at.nanosecond(),
                )
                .map(|ndt| ndt.and_utc())
            }),
            "Year" => u32::try_from(count_i64.saturating_mul(12))
                .ok()
                .and_then(|m| {
                    let d = NaiveDate::from_ymd_opt(
                        starts_at.year(),
                        starts_at.month(),
                        starts_at.day(),
                    )?
                    .checked_sub_months(Months::new(m))?;
                    d.and_hms_nano_opt(
                        starts_at.hour(),
                        starts_at.minute(),
                        starts_at.second(),
                        starts_at.nanosecond(),
                    )
                    .map(|ndt| ndt.and_utc())
                }),
            _ => None,
        };
        if let Some(ts) = candidate.filter(|ts| *ts > now) {
            if earliest.is_none_or(|cur| ts < cur) {
                earliest = Some(ts);
            }
        }
    }

    earliest
}

async fn update_reminder_date_in_scheduled_event(pool: &PgPool) -> Result<(), String> {
    let started = Utc::now();
    let mut after: Option<Uuid> = None;

    loop {
        let rows = sqlx::query(
            r#"SELECT "_id", "startsAt", "sendSubscriberNotificationsOnBeforeTheEvent"
               FROM "ScheduledMaintenance"
               WHERE "sendSubscriberNotificationsOnBeforeTheEvent" IS NOT NULL
                 AND "startsAt" > $1
                 AND "deletedAt" IS NULL
                 AND ($3::uuid IS NULL OR "_id" > $3::uuid)
               ORDER BY "_id" ASC
               LIMIT $2"#,
        )
        .bind(started)
        .bind(PAGE_SIZE)
        .bind(after)
        .fetch_all(pool)
        .await
        .map_err(error_text)?;

        if rows.is_empty() {
            break;
        }
        let page_len = rows.len();

        for row in rows {
            let id: Uuid = row.try_get("_id").map_err(error_text)?;
            after = Some(id);
            let starts_at: DateTime<Utc> = row.try_get("startsAt").map_err(error_text)?;
            let send_before = whole_json(
                &row,
                "sendSubscriberNotificationsOnBeforeTheEvent",
                "ScheduledMaintenance",
                id,
            );
            if send_before.is_none() {
                continue;
            }
            let next_at = next_subscriber_notification_before_event(
                starts_at,
                send_before.as_ref(),
                Utc::now(),
            );
            if let Err(err) = sqlx::query(
                r#"UPDATE "ScheduledMaintenance"
                   SET "nextSubscriberNotificationBeforeTheEventAt" = $2,
                       "version" = "version" + 1,
                       "updatedAt" = NOW()
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(id)
            .bind(next_at)
            .execute(pool)
            .await
            {
                tracing::error!(
                    %id,
                    error = %err,
                    "UpdateRemiderDateInScheduledEvent: could not update event"
                );
            }
        }

        if (page_len as i64) < PAGE_SIZE {
            break;
        }
    }
    Ok(())
}

// ============================================================================
// #50 StartOnCallUserTimeLog
// ============================================================================

async fn start_on_call_user_time_log(pool: &PgPool) -> Result<(), String> {
    // Phase 1: direct users on escalation rules.
    if let Err(err) = sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyTimeLog" (
               "version", "projectId", "onCallDutyPolicyId",
               "onCallDutyPolicyEscalationRuleId", "userId",
               "teamId", "onCallDutyPolicyScheduleId", "startsAt",
               "createdByActorType", "createdAt", "updatedAt"
           )
           SELECT DISTINCT 1, r."projectId", r."onCallDutyPolicyId",
                  r."onCallDutyPolicyEscalationRuleId", r."userId",
                  NULL::uuid, NULL::uuid, NOW(), 'System', NOW(), NOW()
           FROM "OnCallDutyPolicyEscalationRuleUser" r
           INNER JOIN "User" u ON u."_id" = r."userId" AND u."deletedAt" IS NULL
           WHERE r."deletedAt" IS NULL
             AND r."projectId" IS NOT NULL
             AND r."onCallDutyPolicyId" IS NOT NULL
             AND r."onCallDutyPolicyEscalationRuleId" IS NOT NULL
             AND NOT EXISTS (
                 SELECT 1 FROM "OnCallDutyPolicyTimeLog" tl
                 WHERE tl."projectId" = r."projectId"
                   AND tl."onCallDutyPolicyId" = r."onCallDutyPolicyId"
                   AND tl."onCallDutyPolicyEscalationRuleId" = r."onCallDutyPolicyEscalationRuleId"
                   AND tl."userId" = r."userId"
                   AND tl."teamId" IS NULL
                   AND tl."onCallDutyPolicyScheduleId" IS NULL
                   AND tl."endsAt" IS NULL
                   AND tl."deletedAt" IS NULL
             )"#,
    )
    .execute(pool)
    .await
    {
        tracing::error!(error = %err, "StartOnCallUserTimeLog: direct user phase failed");
    }

    // Phase 2: team members on escalation rules.
    if let Err(err) = sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyTimeLog" (
               "version", "projectId", "onCallDutyPolicyId",
               "onCallDutyPolicyEscalationRuleId", "userId",
               "teamId", "onCallDutyPolicyScheduleId", "startsAt",
               "createdByActorType", "createdAt", "updatedAt"
           )
           SELECT DISTINCT 1, r."projectId", r."onCallDutyPolicyId",
                  r."onCallDutyPolicyEscalationRuleId", tm."userId",
                  r."teamId", NULL::uuid, NOW(), 'System', NOW(), NOW()
           FROM "OnCallDutyPolicyEscalationRuleTeam" r
           INNER JOIN "TeamMember" tm ON tm."teamId" = r."teamId" AND tm."deletedAt" IS NULL
           INNER JOIN "User" u ON u."_id" = tm."userId" AND u."deletedAt" IS NULL
           WHERE r."deletedAt" IS NULL
             AND r."projectId" IS NOT NULL
             AND r."onCallDutyPolicyId" IS NOT NULL
             AND r."onCallDutyPolicyEscalationRuleId" IS NOT NULL
             AND r."teamId" IS NOT NULL
             AND NOT EXISTS (
                 SELECT 1 FROM "OnCallDutyPolicyTimeLog" tl
                 WHERE tl."projectId" = r."projectId"
                   AND tl."onCallDutyPolicyId" = r."onCallDutyPolicyId"
                   AND tl."onCallDutyPolicyEscalationRuleId" = r."onCallDutyPolicyEscalationRuleId"
                   AND tl."userId" = tm."userId"
                   AND tl."teamId" = r."teamId"
                   AND tl."onCallDutyPolicyScheduleId" IS NULL
                   AND tl."endsAt" IS NULL
                   AND tl."deletedAt" IS NULL
             )"#,
    )
    .execute(pool)
    .await
    {
        tracing::error!(error = %err, "StartOnCallUserTimeLog: team phase failed");
    }

    // Phase 3: current users on escalation rule schedules.
    if let Err(err) = sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyTimeLog" (
               "version", "projectId", "onCallDutyPolicyId",
               "onCallDutyPolicyEscalationRuleId", "userId",
               "teamId", "onCallDutyPolicyScheduleId", "startsAt",
               "createdByActorType", "createdAt", "updatedAt"
           )
           SELECT DISTINCT 1, r."projectId", r."onCallDutyPolicyId",
                  r."onCallDutyPolicyEscalationRuleId", s."currentUserIdOnRoster",
                  NULL::uuid, r."onCallDutyPolicyScheduleId", NOW(), 'System', NOW(), NOW()
           FROM "OnCallDutyPolicyEscalationRuleSchedule" r
           INNER JOIN "OnCallDutyPolicySchedule" s
               ON s."_id" = r."onCallDutyPolicyScheduleId"
              AND s."deletedAt" IS NULL
              AND s."currentUserIdOnRoster" IS NOT NULL
           INNER JOIN "User" u ON u."_id" = s."currentUserIdOnRoster" AND u."deletedAt" IS NULL
           WHERE r."deletedAt" IS NULL
             AND r."projectId" IS NOT NULL
             AND r."onCallDutyPolicyId" IS NOT NULL
             AND r."onCallDutyPolicyEscalationRuleId" IS NOT NULL
             AND NOT EXISTS (
                 SELECT 1 FROM "OnCallDutyPolicyTimeLog" tl
                 WHERE tl."projectId" = r."projectId"
                   AND tl."onCallDutyPolicyId" = r."onCallDutyPolicyId"
                   AND tl."onCallDutyPolicyEscalationRuleId" = r."onCallDutyPolicyEscalationRuleId"
                   AND tl."userId" = s."currentUserIdOnRoster"
                   AND tl."teamId" IS NULL
                   AND tl."onCallDutyPolicyScheduleId" = r."onCallDutyPolicyScheduleId"
                   AND tl."endsAt" IS NULL
                   AND tl."deletedAt" IS NULL
             )"#,
    )
    .execute(pool)
    .await
    {
        tracing::error!(error = %err, "StartOnCallUserTimeLog: schedule phase failed");
    }

    Ok(())
}

// ============================================================================
// #51 LowercaseDomains
// ============================================================================

fn is_valid_domain_label(label: &str) -> bool {
    let bytes = label.as_bytes();
    if bytes.is_empty() || bytes.len() > 63 {
        return false;
    }
    bytes[0].is_ascii_alphanumeric()
        && bytes[bytes.len() - 1].is_ascii_alphanumeric()
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || *b == b'-')
}

pub(crate) fn is_valid_domain(domain: &str) -> bool {
    if domain.is_empty() || domain.len() > 253 {
        return false;
    }
    let labels: Vec<&str> = domain.split('.').collect();
    if labels.len() < 2 {
        return false;
    }
    let Some(tld) = labels.last() else {
        return false;
    };
    if tld.len() < 2 || tld.len() > 63 || !tld.bytes().all(|b| b.is_ascii_alphabetic()) {
        return false;
    }
    labels[..labels.len() - 1]
        .iter()
        .all(|l| is_valid_domain_label(l))
}

pub(crate) fn is_valid_subdomain(sub: &str) -> bool {
    if sub.is_empty() || sub.len() > 253 {
        return false;
    }
    sub.split('.').all(is_valid_domain_label)
}

async fn lowercase_domains(pool: &PgPool) -> Result<(), String> {
    let mut after: Option<Uuid> = None;
    loop {
        let rows = sqlx::query(
            r#"SELECT "_id", "domain" FROM "Domain"
               WHERE "deletedAt" IS NULL
                 AND ($2::uuid IS NULL OR "_id" > $2::uuid)
               ORDER BY "_id" ASC
               LIMIT $1"#,
        )
        .bind(PAGE_SIZE)
        .bind(after)
        .fetch_all(pool)
        .await
        .map_err(error_text)?;

        if rows.is_empty() {
            break;
        }
        let page_len = rows.len();

        for row in rows {
            let id: Uuid = row.try_get("_id").map_err(error_text)?;
            after = Some(id);
            let domain: Option<String> = row.try_get("domain").map_err(error_text)?;
            let Some(domain) = domain.filter(|d| !d.is_empty()) else {
                continue;
            };
            let normalized = domain.trim().to_ascii_lowercase();
            if !is_valid_domain(&normalized) {
                tracing::warn!(%id, "LowercaseDomains: skipping invalid Domain");
                continue;
            }
            if normalized == domain {
                continue;
            }
            if let Err(err) = sqlx::query(
                r#"UPDATE "Domain"
                   SET "domain" = $2, "version" = "version" + 1, "updatedAt" = NOW()
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(id)
            .bind(&normalized)
            .execute(pool)
            .await
            {
                tracing::error!(%id, error = %err, "LowercaseDomains: could not update Domain");
            }
        }

        if (page_len as i64) < PAGE_SIZE {
            break;
        }
    }

    let mut after_sp: Option<Uuid> = None;
    loop {
        let rows = sqlx::query(
            r#"SELECT "_id", "fullDomain", "subdomain" FROM "StatusPageDomain"
               WHERE "deletedAt" IS NULL
                 AND ($2::uuid IS NULL OR "_id" > $2::uuid)
               ORDER BY "_id" ASC
               LIMIT $1"#,
        )
        .bind(PAGE_SIZE)
        .bind(after_sp)
        .fetch_all(pool)
        .await
        .map_err(error_text)?;

        if rows.is_empty() {
            break;
        }
        let page_len = rows.len();

        for row in rows {
            let id: Uuid = row.try_get("_id").map_err(error_text)?;
            after_sp = Some(id);
            let full_domain: String = row
                .try_get::<Option<String>, _>("fullDomain")
                .map_err(error_text)?
                .unwrap_or_default();
            let subdomain: String = row
                .try_get::<Option<String>, _>("subdomain")
                .map_err(error_text)?
                .unwrap_or_default();

            let next_full = full_domain.trim().to_ascii_lowercase();
            let raw_sub = subdomain.trim().to_ascii_lowercase();
            let next_sub = if raw_sub.is_empty() || raw_sub == "@" {
                String::new()
            } else {
                if !is_valid_subdomain(&raw_sub) {
                    tracing::warn!(%id, "LowercaseDomains: skipping invalid StatusPageDomain subdomain");
                    continue;
                }
                raw_sub
            };

            if next_full == full_domain && next_sub == subdomain {
                continue;
            }
            if let Err(err) = sqlx::query(
                r#"UPDATE "StatusPageDomain"
                   SET "fullDomain" = $2, "subdomain" = $3,
                       "version" = "version" + 1, "updatedAt" = NOW()
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(id)
            .bind(&next_full)
            .bind(&next_sub)
            .execute(pool)
            .await
            {
                tracing::error!(
                    %id,
                    error = %err,
                    "LowercaseDomains: could not update StatusPageDomain"
                );
            }
        }

        if (page_len as i64) < PAGE_SIZE {
            break;
        }
    }

    Ok(())
}

// ============================================================================
// #53 AddDefaultIncidentRolesToExistingProjects
// ============================================================================

async fn add_default_incident_roles_to_existing_projects(pool: &PgPool) -> Result<(), String> {
    let mut after: Option<Uuid> = None;
    loop {
        let project_ids: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT p."_id" FROM "Project" p
               WHERE p."deletedAt" IS NULL
                 AND NOT EXISTS (
                     SELECT 1 FROM "IncidentRole" r
                     WHERE r."projectId" = p."_id" AND r."deletedAt" IS NULL
                 )
                 AND ($2::uuid IS NULL OR p."_id" > $2::uuid)
               ORDER BY p."_id" ASC
               LIMIT $1"#,
        )
        .bind(PAGE_SIZE)
        .bind(after)
        .fetch_all(pool)
        .await
        .map_err(error_text)?;

        if project_ids.is_empty() {
            break;
        }
        let page_len = project_ids.len();
        after = project_ids.last().copied();

        for project_id in project_ids {
            let slug = Slug::get_slug("Incident Commander", Some(100));
            sqlx::query(
                r#"INSERT INTO "IncidentRole" (
                       "_id", "version", "projectId", "name", "slug", "description",
                       "color", "roleIcon", "isPrimaryRole", "isDeleteable",
                       "canAssignMultipleUsers", "createdByActorType",
                       "createdAt", "updatedAt"
                   )
                   VALUES (
                       $1, 1, $2, 'Incident Commander', $3,
                       'Primary decision maker during an incident. Responsible for coordinating the response and making final decisions.',
                       '#a855f7', 'ShieldCheck', TRUE, FALSE, FALSE, 'System', NOW(), NOW()
                   )"#,
            )
            .bind(Uuid::new_v4())
            .bind(project_id)
            .bind(&slug)
            .execute(pool)
            .await
            .map_err(error_text)?;
        }

        if (page_len as i64) < PAGE_SIZE {
            break;
        }
    }
    Ok(())
}

// ============================================================================
// #54 AddDefaultIconsToIncidentRoles
// ============================================================================

async fn add_default_icons_to_incident_roles(pool: &PgPool) -> Result<(), String> {
    sqlx::query(
        r#"UPDATE "IncidentRole"
           SET "roleIcon" = CASE
                   WHEN LOWER(COALESCE("name", '')) LIKE '%commander%' THEN 'ShieldCheck'
                   WHEN LOWER(COALESCE("name", '')) LIKE '%responder%' THEN 'Wrench'
                   WHEN LOWER(COALESCE("name", '')) LIKE '%communication%'
                     OR LOWER(COALESCE("name", '')) LIKE '%lead%' THEN 'Announcement'
                   WHEN LOWER(COALESCE("name", '')) LIKE '%observer%' THEN 'Activity'
                   ELSE 'User'
               END,
               "version" = "version" + 1,
               "updatedAt" = NOW()
           WHERE ("roleIcon" IS NULL OR "roleIcon" = '')
             AND "deletedAt" IS NULL"#,
    )
    .execute(pool)
    .await
    .map_err(error_text)?;
    Ok(())
}

// ============================================================================
// #55 UpdateObserverRoleToAllowMultipleUsers
// ============================================================================

async fn update_observer_role_to_allow_multiple_users(pool: &PgPool) -> Result<(), String> {
    sqlx::query(
        r#"UPDATE "IncidentRole"
           SET "canAssignMultipleUsers" = TRUE,
               "version" = "version" + 1,
               "updatedAt" = NOW()
           WHERE "name" = 'Observer'
             AND COALESCE("canAssignMultipleUsers", FALSE) = FALSE
             AND COALESCE("isPrimaryRole", FALSE) = FALSE
             AND "deletedAt" IS NULL"#,
    )
    .execute(pool)
    .await
    .map_err(error_text)?;
    Ok(())
}

// ============================================================================
// #89 AddInstanceIdToGlobalConfig
// ============================================================================

async fn add_instance_id_to_global_config(pool: &PgPool) -> Result<(), String> {
    sqlx::query(
        r#"UPDATE "GlobalConfig"
           SET "instanceId" = $1, "version" = "version" + 1, "updatedAt" = NOW()
           WHERE "_id" = $2
             AND "instanceId" IS NULL
             AND "deletedAt" IS NULL"#,
    )
    .bind(Uuid::new_v4())
    .bind(ZERO_UUID)
    .execute(pool)
    .await
    .map_err(error_text)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use serde_json::json;

    #[test]
    fn domain_and_subdomain_validation_matches_node_rules() {
        assert!(is_valid_domain("status.example.com"));
        assert!(is_valid_domain("a-b.co.uk"));
        assert!(!is_valid_domain("localhost"));
        assert!(!is_valid_domain("-bad.example.com"));
        assert!(!is_valid_domain("bad.example.123"));

        assert!(is_valid_subdomain("status"));
        assert!(is_valid_subdomain("a.b-c"));
        assert!(!is_valid_subdomain("-bad"));
        assert!(!is_valid_subdomain(""));
    }

    #[test]
    fn reminder_before_event_picks_earliest_future_interval() -> Result<(), String> {
        let now = Utc
            .with_ymd_and_hms(2026, 6, 1, 10, 0, 0)
            .single()
            .ok_or_else(|| "invalid now".to_string())?;
        let starts_at = Utc
            .with_ymd_and_hms(2026, 6, 3, 10, 0, 0)
            .single()
            .ok_or_else(|| "invalid starts_at".to_string())?;
        let intervals = json!([
            { "_type": "Recurring", "value": { "intervalType": "Day", "intervalCount": 5 } },
            { "_type": "Recurring", "value": { "intervalType": "Day", "intervalCount": 1 } },
            { "_type": "Recurring", "value": { "intervalType": "Hour", "intervalCount": 2 } }
        ]);
        let next = next_subscriber_notification_before_event(starts_at, Some(&intervals), now);
        assert_eq!(next, Utc.with_ymd_and_hms(2026, 6, 2, 10, 0, 0).single());

        // Longer ago than any date: that one is left out, and the others are read as they are.
        for unit in ["Hour", "Day", "Week", "Month", "Year"] {
            let with_one_too_long = json!([
                { "_type": "Recurring", "value": { "intervalType": unit, "intervalCount": i64::MAX } },
                { "_type": "Recurring", "value": { "intervalType": "Hour", "intervalCount": 2 } }
            ]);
            assert_eq!(
                next_subscriber_notification_before_event(starts_at, Some(&with_one_too_long), now),
                Utc.with_ymd_and_hms(2026, 6, 3, 8, 0, 0).single(),
                "{unit}"
            );
        }
        Ok(())
    }
}
