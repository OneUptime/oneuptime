//! Rust ports of the 16 Wave 3 pre-`17.0.0` PostgreSQL data migrations covering
//! permissions, notification settings, secret envelopes, file visibility,
//! former-member cleanup, and chat account links:
//!
//! - `RemoveCanFromPermissions`
//! - `AddOnCallNotificationForUsers`
//! - `AddShiftReminderNotificationSettingsForUsers`
//! - `RepairHashedStringEnvelopeSecrets`
//! - `AddIncomingCallMissedNotificationSettingsForUsers`
//! - `SetFileVisibilityFromPublishedRecords`
//! - `HideImagesOfPrivateIncidents`
//! - `HideImagesOfHiddenRecordNotes`
//! - `RemoveNotificationSettingsOfFormerMembers`
//! - `HideImagesOfScheduledAnnouncements`
//! - `RemoveProjectAccessOfFormerMembers`
//! - `RemoveChatAccountLinksNotMadeBySignIn`
//! - `RemoveNotificationSettingsOfNonMembers`
//! - `AddSecurityCaseNotificationSettingsForUsers`
//! - `AddSecurityCaseTargetAndTaskNotificationSettingsForUsers`
//! - `AddIncidentSlaBreachedNotificationSettingsForUsers`
//! - `AddSecurityHuntNotificationSettingsForUsers`

use crate::error_text;
use crate::migrations_17x::postgres_simple::add_security_case_notification_settings_for_members;
use sqlx::{PgPool, Row};
use uuid::Uuid;

const PAGE_SIZE: i64 = 500;

// ============================================================================
// 1. RemoveCanFromPermissions (#26)
// ============================================================================

/// `RemoveCanFromPermissions`: strips the legacy `"Can"` prefix from
/// `TeamPermission.permission` and `ApiKeyPermission.permission`.
pub(super) async fn remove_can_from_permissions(pool: &PgPool) -> Result<(), String> {
    let team_updated = sqlx::query(
        r#"UPDATE "TeamPermission"
           SET "permission" = substring("permission" from 4),
               "version" = "version" + 1,
               "updatedAt" = now()
           WHERE "deletedAt" IS NULL
             AND left("permission", 3) = 'Can'"#,
    )
    .execute(pool)
    .await
    .map_err(error_text)?
    .rows_affected();

    let api_key_updated = sqlx::query(
        r#"UPDATE "ApiKeyPermission"
           SET "permission" = substring("permission" from 4),
               "version" = "version" + 1,
               "updatedAt" = now()
           WHERE "deletedAt" IS NULL
             AND left("permission", 3) = 'Can'"#,
    )
    .execute(pool)
    .await
    .map_err(error_text)?
    .rows_affected();

    tracing::info!(
        "RemoveCanFromPermissions: stripped 'Can' prefix from {team_updated} team permission(s) and {api_key_updated} API key permission(s)."
    );
    Ok(())
}

// ============================================================================
// 2, 3, 5, 16. User notification settings backfills
// (#49, #103, #122, #144, #145, #151, #155)
// ============================================================================

const ON_CALL_NOTIFICATION_EVENTS: &[&str] = &[
    "When user is on-call roster",
    "When user is next on-call roster",
    "When user is added to on-call policy",
    "When user is removed from on-call policy",
    "When user is no longer active on on-call roster",
];

const SHIFT_REMINDER_NOTIFICATION_EVENTS: &[&str] = &[
    "Before user's on-call shift starts",
    "User's upcoming on-call shift is reassigned",
];

const INCOMING_CALL_MISSED_EVENT: &str =
    "Send missed call notification when I am the owner of the incoming call policy";

const INCIDENT_SLA_BREACHED_EVENT: &str =
    "Send notification when an incident I own misses an SLA deadline";

const INCIDENT_CREATED_OWNER_EVENT: &str =
    "Send incident created notification when I am the owner of the incident";

const SECURITY_HUNT_FOUND_EVENT: &str =
    "Send notification when a scheduled hunt that names me or my team finds security events";

async fn insert_notification_settings_for_members(
    pool: &PgPool,
    migration_name: &str,
    events: &[&str],
    accepted_only: bool,
    alert_by_push: bool,
) -> Result<(), String> {
    let accepted_clause = if accepted_only {
        r#"AND tm."hasAcceptedInvitation" = true"#
    } else {
        ""
    };
    let sql = format!(
        r#"INSERT INTO "UserNotificationSetting" (
               "version", "projectId", "userId", "eventType",
               "alertByEmail", "alertByPush", "createdByActorType"
           )
           SELECT 1, m."projectId", m."userId", $1, true, $2, 'System'
           FROM (
               SELECT DISTINCT tm."projectId", tm."userId"
               FROM "TeamMember" tm
               INNER JOIN "Project" p ON p."_id" = tm."projectId" AND p."deletedAt" IS NULL
               WHERE tm."deletedAt" IS NULL
                 AND tm."userId" IS NOT NULL
                 {accepted_clause}
           ) m
           WHERE NOT EXISTS (
               SELECT 1
               FROM "UserNotificationSetting" existing
               WHERE existing."projectId" = m."projectId"
                 AND existing."userId" = m."userId"
                 AND existing."eventType" = $1
                 AND existing."deletedAt" IS NULL
           )"#
    );

    let mut inserted: u64 = 0;
    for event in events {
        let done = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(*event)
            .bind(alert_by_push)
            .execute(pool)
            .await
            .map_err(error_text)?;
        inserted += done.rows_affected();
    }

    tracing::info!("{migration_name}: inserted {inserted} notification setting row(s).");
    Ok(())
}

/// `AddOnCallNotificationForUsers`.
pub(super) async fn add_on_call_notification_for_users(pool: &PgPool) -> Result<(), String> {
    insert_notification_settings_for_members(
        pool,
        "AddOnCallNotificationForUsers",
        ON_CALL_NOTIFICATION_EVENTS,
        false,
        false,
    )
    .await
}

/// `AddShiftReminderNotificationSettingsForUsers`.
pub(super) async fn add_shift_reminder_notification_settings_for_users(
    pool: &PgPool,
) -> Result<(), String> {
    insert_notification_settings_for_members(
        pool,
        "AddShiftReminderNotificationSettingsForUsers",
        SHIFT_REMINDER_NOTIFICATION_EVENTS,
        false,
        false,
    )
    .await
}

/// `AddIncomingCallMissedNotificationSettingsForUsers`.
pub(super) async fn add_incoming_call_missed_notification_settings_for_users(
    pool: &PgPool,
) -> Result<(), String> {
    insert_notification_settings_for_members(
        pool,
        "AddIncomingCallMissedNotificationSettingsForUsers",
        &[INCOMING_CALL_MISSED_EVENT],
        true,
        false,
    )
    .await
}

/// `AddSecurityCaseNotificationSettingsForUsers` and
/// `AddSecurityCaseTargetAndTaskNotificationSettingsForUsers`.
pub(super) async fn add_security_case_notification_settings_pre17(
    pool: &PgPool,
    migration_name: &str,
) -> Result<(), String> {
    add_security_case_notification_settings_for_members(pool, migration_name).await
}

/// `AddIncidentSlaBreachedNotificationSettingsForUsers`: copies the 10
/// non-email alert channels from each member's incident-created owner setting
/// and always sets `alertByEmail = true`.
pub(super) async fn add_incident_sla_breached_notification_settings_for_users(
    pool: &PgPool,
) -> Result<(), String> {
    let done = sqlx::query(
        r#"INSERT INTO "UserNotificationSetting" (
               "version", "projectId", "userId", "eventType",
               "alertByEmail", "alertBySMS", "alertByCall", "alertByPush",
               "alertByWhatsApp", "alertByTelegram", "alertBySlack",
               "alertByMicrosoftTeams", "alertByMattermost", "alertByWebhook",
               "alertByCustomChannel", "createdByActorType"
           )
           SELECT
               1, m."projectId", m."userId", $1,
               true,
               COALESCE(src."alertBySMS", false),
               COALESCE(src."alertByCall", false),
               COALESCE(src."alertByPush", false),
               COALESCE(src."alertByWhatsApp", false),
               COALESCE(src."alertByTelegram", false),
               COALESCE(src."alertBySlack", false),
               COALESCE(src."alertByMicrosoftTeams", false),
               COALESCE(src."alertByMattermost", false),
               COALESCE(src."alertByWebhook", false),
               COALESCE(src."alertByCustomChannel", false),
               'System'
           FROM (
               SELECT DISTINCT tm."projectId", tm."userId"
               FROM "TeamMember" tm
               INNER JOIN "Project" p ON p."_id" = tm."projectId" AND p."deletedAt" IS NULL
               WHERE tm."hasAcceptedInvitation" = true
                 AND tm."deletedAt" IS NULL
                 AND tm."userId" IS NOT NULL
           ) m
           LEFT JOIN LATERAL (
               SELECT "alertBySMS", "alertByCall", "alertByPush", "alertByWhatsApp",
                      "alertByTelegram", "alertBySlack", "alertByMicrosoftTeams",
                      "alertByMattermost", "alertByWebhook", "alertByCustomChannel"
               FROM "UserNotificationSetting" s
               WHERE s."projectId" = m."projectId"
                 AND s."userId" = m."userId"
                 AND s."eventType" = $2
                 AND s."deletedAt" IS NULL
               LIMIT 1
           ) src ON true
           WHERE NOT EXISTS (
               SELECT 1
               FROM "UserNotificationSetting" existing
               WHERE existing."projectId" = m."projectId"
                 AND existing."userId" = m."userId"
                 AND existing."eventType" = $1
                 AND existing."deletedAt" IS NULL
           )"#,
    )
    .bind(INCIDENT_SLA_BREACHED_EVENT)
    .bind(INCIDENT_CREATED_OWNER_EVENT)
    .execute(pool)
    .await
    .map_err(error_text)?;

    tracing::info!(
        "AddIncidentSlaBreachedNotificationSettingsForUsers: inserted {} notification setting row(s).",
        done.rows_affected()
    );
    Ok(())
}

/// `AddSecurityHuntNotificationSettingsForUsers`.
pub(super) async fn add_security_hunt_notification_settings_for_users(
    pool: &PgPool,
) -> Result<(), String> {
    insert_notification_settings_for_members(
        pool,
        "AddSecurityHuntNotificationSettingsForUsers",
        &[SECURITY_HUNT_FOUND_EVENT],
        true,
        true,
    )
    .await
}

// ============================================================================
// 4. RepairHashedStringEnvelopeSecrets (#110)
// ============================================================================

const HASHED_STRING_ENVELOPE_PREFIX: &str = r#"{"_type":"HashedString","value":""#;

const ENVELOPE_SECRET_TARGETS: &[(&str, &str)] = &[
    ("ThreatIntelFeed", "apiToken"),
    ("ThreatIntelFeed", "basicAuthPassword"),
    ("DataSource", "password"),
    ("DataSource", "apiToken"),
    ("UserWebhook", "secret"),
];

/// `RepairHashedStringEnvelopeSecrets`: unwraps legacy
/// `{"_type":"HashedString","value":"..."}` envelopes on 5 secret columns
/// (including soft-deleted rows).
pub(super) async fn repair_hashed_string_envelope_secrets(pool: &PgPool) -> Result<(), String> {
    let mut repaired: u64 = 0;
    for &(table, column) in ENVELOPE_SECRET_TARGETS {
        let sql = format!(
            r#"UPDATE "{table}"
               SET "{column}" = ("{column}"::json ->> 'value')
               WHERE left("{column}", char_length($1)) = $1"#
        );
        match sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(HASHED_STRING_ENVELOPE_PREFIX)
            .execute(pool)
            .await
        {
            Ok(done) => repaired += done.rows_affected(),
            Err(err) => {
                tracing::error!(
                    "RepairHashedStringEnvelopeSecrets: failed on {table}.{column}: {err}"
                );
            }
        }
    }
    tracing::info!(
        "RepairHashedStringEnvelopeSecrets: unwrapped {repaired} secret envelope row(s)."
    );
    Ok(())
}

// ============================================================================
// 6, 7, 8, 10. PublishedImages SQL helpers & File visibility migrations
// (#125, #128, #129, #133)
// ============================================================================

const INLINE_IMAGE_TOKEN_PATTERN: &str = "/file/image/access-token/([a-fA-F0-9]+)";
const IMAGE_BY_ID_PATTERN: &str =
    "/file/image/([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12})";

#[derive(Debug, Clone, Copy)]
struct PublishedParent {
    table: &'static str,
    foreign_key: &'static str,
    shown_when: &'static [&'static str],
    hidden_when: &'static [&'static str],
}

#[derive(Debug, Clone, Copy)]
struct PublishedSource {
    table: &'static str,
    columns: &'static [&'static str],
    shown_when: &'static [&'static str],
    hidden_when: &'static [&'static str],
    shown_from: Option<&'static str>,
    shown_under: Option<PublishedParent>,
}

const PUBLISHED_MARKDOWN: &[PublishedSource] = &[
    PublishedSource {
        table: "Incident",
        columns: &["description"],
        shown_when: &["isVisibleOnStatusPage"],
        hidden_when: &["isPrivate"],
        shown_from: None,
        shown_under: None,
    },
    PublishedSource {
        table: "Incident",
        columns: &["postmortemNote"],
        shown_when: &["isVisibleOnStatusPage", "showPostmortemOnStatusPage"],
        hidden_when: &["isPrivate"],
        shown_from: None,
        shown_under: None,
    },
    PublishedSource {
        table: "IncidentPublicNote",
        columns: &["note"],
        shown_when: &["isPublished"],
        hidden_when: &[],
        shown_from: None,
        shown_under: Some(PublishedParent {
            table: "Incident",
            foreign_key: "incidentId",
            shown_when: &["isVisibleOnStatusPage"],
            hidden_when: &["isPrivate"],
        }),
    },
    PublishedSource {
        table: "IncidentEpisode",
        columns: &["description"],
        shown_when: &["isVisibleOnStatusPage"],
        hidden_when: &["isPrivate"],
        shown_from: None,
        shown_under: None,
    },
    PublishedSource {
        table: "IncidentEpisodePublicNote",
        columns: &["note"],
        shown_when: &["isPublished"],
        hidden_when: &[],
        shown_from: None,
        shown_under: Some(PublishedParent {
            table: "IncidentEpisode",
            foreign_key: "incidentEpisodeId",
            shown_when: &["isVisibleOnStatusPage"],
            hidden_when: &["isPrivate"],
        }),
    },
    PublishedSource {
        table: "ScheduledMaintenance",
        columns: &["description"],
        shown_when: &["isVisibleOnStatusPage"],
        hidden_when: &[],
        shown_from: None,
        shown_under: None,
    },
    PublishedSource {
        table: "ScheduledMaintenancePublicNote",
        columns: &["note"],
        shown_when: &["isPublished"],
        hidden_when: &[],
        shown_from: None,
        shown_under: Some(PublishedParent {
            table: "ScheduledMaintenance",
            foreign_key: "scheduledMaintenanceId",
            shown_when: &["isVisibleOnStatusPage"],
            hidden_when: &[],
        }),
    },
    PublishedSource {
        table: "StatusPageAnnouncement",
        columns: &["description"],
        shown_when: &[],
        hidden_when: &[],
        shown_from: Some("showAnnouncementAt"),
        shown_under: None,
    },
    PublishedSource {
        table: "StatusPage",
        columns: &["overviewPageDescription"],
        shown_when: &[],
        hidden_when: &[],
        shown_from: None,
        shown_under: None,
    },
    PublishedSource {
        table: "StatusPageGroup",
        columns: &["description"],
        shown_when: &[],
        hidden_when: &[],
        shown_from: None,
        shown_under: None,
    },
    PublishedSource {
        table: "StatusPageResource",
        columns: &["displayDescription"],
        shown_when: &[],
        hidden_when: &[],
        shown_from: None,
        shown_under: None,
    },
    PublishedSource {
        table: "Form",
        columns: &["description", "successMessage"],
        shown_when: &["isEnabled"],
        hidden_when: &[],
        shown_from: None,
        shown_under: None,
    },
];

const KEPT_MARKDOWN: &[PublishedSource] = &[PublishedSource {
    table: "Incident",
    columns: &["customFields"],
    shown_when: &["isVisibleOnStatusPage"],
    hidden_when: &["isPrivate"],
    shown_from: None,
    shown_under: None,
}];

fn source_text_sql(source: &PublishedSource) -> String {
    let cols: Vec<String> = source
        .columns
        .iter()
        .map(|col| format!(r#""{col}"::text"#))
        .collect();
    format!("concat_ws(' ', {})", cols.join(", "))
}

fn parent_shown_sql(parent: &PublishedParent, child_table: &str) -> String {
    let mut parts = vec![
        format!(
            r#""parentRecord"."_id" = "{child_table}"."{}""#,
            parent.foreign_key
        ),
        format!(r#""parentRecord"."projectId" = "{child_table}"."projectId""#),
        r#""parentRecord"."deletedAt" IS NULL"#.to_string(),
    ];
    for col in parent.shown_when {
        parts.push(format!(r#""parentRecord"."{col}" = true"#));
    }
    for col in parent.hidden_when {
        parts.push(format!(r#""parentRecord"."{col}" IS NOT TRUE"#));
    }
    format!(
        r#"EXISTS (SELECT 1 FROM "{}" AS "parentRecord" WHERE {})"#,
        parent.table,
        parts.join(" AND ")
    )
}

fn shown_where_sql(source: &PublishedSource, now_expr: Option<&str>) -> String {
    let mut parts = vec![r#""deletedAt" IS NULL"#.to_string()];
    for col in source.shown_when {
        parts.push(format!(r#""{col}" = true"#));
    }
    for col in source.hidden_when {
        parts.push(format!(r#""{col}" IS NOT TRUE"#));
    }
    if let Some(parent) = &source.shown_under {
        parts.push(parent_shown_sql(parent, source.table));
    }
    if let (Some(col), Some(now)) = (source.shown_from, now_expr) {
        parts.push(format!(r#""{col}" <= {now}"#));
    }
    parts.join(" AND ")
}

fn hidden_where_sql(source: &PublishedSource, include_under_hidden: bool) -> Option<String> {
    let mut hidden_conditions = Vec::new();
    for col in source.hidden_when {
        hidden_conditions.push(format!(r#""{col}" IS TRUE"#));
    }
    if include_under_hidden {
        if let Some(parent) = &source.shown_under {
            hidden_conditions.push(format!("NOT {}", parent_shown_sql(parent, source.table)));
        }
    }
    if hidden_conditions.is_empty() {
        return None;
    }
    Some(format!(
        r#""deletedAt" IS NULL AND ({})"#,
        hidden_conditions.join(" OR ")
    ))
}

fn not_an_icon_sql() -> &'static str {
    r#"NOT EXISTS (SELECT 1 FROM "Probe" WHERE "Probe"."iconFileId" = "file"."_id") AND NOT EXISTS (SELECT 1 FROM "AIAgent" WHERE "AIAgent"."iconFileId" = "file"."_id")"#
}

fn token_union_sql(sources: &[PublishedSource], now_expr: Option<&str>) -> String {
    sources
        .iter()
        .map(|source| {
            let text = source_text_sql(source);
            let where_sql = shown_where_sql(source, now_expr);
            format!(
                r#"SELECT "projectId", (regexp_matches({text}, '{INLINE_IMAGE_TOKEN_PATTERN}', 'g'))[1] AS "token" FROM "{}" WHERE {where_sql} AND {text} LIKE '%/file/image/access-token/%'"#,
                source.table
            )
        })
        .collect::<Vec<_>>()
        .join(" UNION ALL ")
}

fn id_union_sql(sources: &[PublishedSource], now_expr: Option<&str>) -> String {
    sources
        .iter()
        .map(|source| {
            let text = source_text_sql(source);
            let where_sql = shown_where_sql(source, now_expr);
            format!(
                r#"SELECT "projectId", lower((regexp_matches({text}, '{IMAGE_BY_ID_PATTERN}', 'g'))[1]) AS "fileId" FROM "{}" WHERE {where_sql} AND {text} LIKE '%/file/image/%'"#,
                source.table
            )
        })
        .collect::<Vec<_>>()
        .join(" UNION ALL ")
}

fn all_published_and_kept_sources() -> Vec<PublishedSource> {
    let mut all = Vec::with_capacity(PUBLISHED_MARKDOWN.len() + KEPT_MARKDOWN.len());
    all.extend_from_slice(PUBLISHED_MARKDOWN);
    all.extend_from_slice(KEPT_MARKDOWN);
    all
}

pub(crate) fn publish_shown_images_sql() -> String {
    let union = token_union_sql(PUBLISHED_MARKDOWN, Some("now()"));
    format!(
        r#"UPDATE "File" AS "file"
           SET "isPublic" = true
           FROM ({union}) AS "shown"
           WHERE "file"."imageAccessToken" = "shown"."token"
             AND "file"."projectId" = "shown"."projectId"
             AND "file"."isPublic" = false
             AND "file"."deletedAt" IS NULL"#
    )
}

pub(crate) fn hide_unshown_files_sql() -> String {
    let all = all_published_and_kept_sources();
    let tokens = token_union_sql(&all, None);
    let ids = id_union_sql(&all, None);
    let not_icon = not_an_icon_sql();
    format!(
        r#"WITH "shownToken" AS (SELECT "token" FROM ({tokens}) AS "tokens"),
                "shownId"    AS (SELECT "fileId" FROM ({ids}) AS "ids")
           UPDATE "File" AS "file"
           SET "isPublic" = false
           WHERE "file"."isPublic" = true
             AND {not_icon}
             AND NOT EXISTS (SELECT 1 FROM "shownToken" WHERE "shownToken"."token" = "file"."imageAccessToken")
             AND NOT EXISTS (SELECT 1 FROM "shownId" WHERE "shownId"."fileId" = "file"."_id"::text)"#
    )
}

pub(crate) fn hide_hidden_images_sql(include_under_hidden: bool) -> String {
    let all = all_published_and_kept_sources();
    let hidden_tokens: Vec<String> = all
        .iter()
        .filter_map(|source| {
            let where_sql = hidden_where_sql(source, include_under_hidden)?;
            let text = source_text_sql(source);
            Some(format!(
                r#"SELECT "projectId", (regexp_matches({text}, '{INLINE_IMAGE_TOKEN_PATTERN}', 'g'))[1] AS "token" FROM "{}" WHERE {where_sql} AND {text} LIKE '%/file/image/access-token/%'"#,
                source.table
            ))
        })
        .collect();
    let hidden_ids: Vec<String> = all
        .iter()
        .filter_map(|source| {
            let where_sql = hidden_where_sql(source, include_under_hidden)?;
            let text = source_text_sql(source);
            Some(format!(
                r#"SELECT "projectId", lower((regexp_matches({text}, '{IMAGE_BY_ID_PATTERN}', 'g'))[1]) AS "fileId" FROM "{}" WHERE {where_sql} AND {text} LIKE '%/file/image/%'"#,
                source.table
            ))
        })
        .collect();
    let shown_tokens = token_union_sql(&all, None);
    let shown_ids = id_union_sql(&all, None);
    let not_icon = not_an_icon_sql();
    format!(
        r#"WITH "hiddenToken" AS ({}),
                "hiddenId"    AS ({}),
                "shownToken"  AS (SELECT "token" FROM ({shown_tokens}) AS "tokens"),
                "shownId"     AS (SELECT "fileId" FROM ({shown_ids}) AS "ids")
           UPDATE "File" AS "file"
           SET "isPublic" = false
           WHERE "file"."isPublic" = true
             AND {not_icon}
             AND (
                 EXISTS (
                     SELECT 1 FROM "hiddenToken"
                     WHERE "hiddenToken"."token" = "file"."imageAccessToken"
                       AND ("file"."projectId" IS NULL OR "hiddenToken"."projectId" = "file"."projectId")
                 )
                 OR EXISTS (
                     SELECT 1 FROM "hiddenId"
                     WHERE "hiddenId"."fileId" = "file"."_id"::text
                       AND ("file"."projectId" IS NULL OR "hiddenId"."projectId" = "file"."projectId")
                 )
             )
             AND NOT EXISTS (SELECT 1 FROM "shownToken" WHERE "shownToken"."token" = "file"."imageAccessToken")
             AND NOT EXISTS (SELECT 1 FROM "shownId" WHERE "shownId"."fileId" = "file"."_id"::text)"#,
        hidden_tokens.join(" UNION ALL "),
        hidden_ids.join(" UNION ALL ")
    )
}

pub(crate) fn hide_not_yet_shown_images_sql() -> String {
    let all = all_published_and_kept_sources();
    let not_yet_shown: Vec<String> = PUBLISHED_MARKDOWN
        .iter()
        .filter_map(|source| {
            let col = source.shown_from?;
            let text = source_text_sql(source);
            Some(format!(
                r#"SELECT "projectId", (regexp_matches({text}, '{INLINE_IMAGE_TOKEN_PATTERN}', 'g'))[1] AS "token" FROM "{}" WHERE "deletedAt" IS NULL AND "{col}" > now() AND {text} LIKE '%/file/image/access-token/%'"#,
                source.table
            ))
        })
        .collect();
    let shown_tokens = token_union_sql(&all, Some("now()"));
    let shown_ids = id_union_sql(&all, Some("now()"));
    let not_icon = not_an_icon_sql();
    format!(
        r#"WITH "notYetShown" AS ({}),
                "shownToken"  AS (SELECT "token" FROM ({shown_tokens}) AS "tokens"),
                "shownId"     AS (SELECT "fileId" FROM ({shown_ids}) AS "ids")
           UPDATE "File" AS "file"
           SET "isPublic" = false
           WHERE "file"."isPublic" = true
             AND {not_icon}
             AND EXISTS (
                 SELECT 1 FROM "notYetShown"
                 WHERE "notYetShown"."token" = "file"."imageAccessToken"
                   AND "notYetShown"."projectId" = "file"."projectId"
             )
             AND NOT EXISTS (SELECT 1 FROM "shownToken" WHERE "shownToken"."token" = "file"."imageAccessToken")
             AND NOT EXISTS (SELECT 1 FROM "shownId" WHERE "shownId"."fileId" = "file"."_id"::text)"#,
        not_yet_shown.join(" UNION ALL ")
    )
}

/// `SetFileVisibilityFromPublishedRecords`.
pub(super) async fn set_file_visibility_from_published_records(
    pool: &PgPool,
) -> Result<(), String> {
    let publish_sql = publish_shown_images_sql();
    let published = sqlx::query(sqlx::AssertSqlSafe(publish_sql.as_str()))
        .execute(pool)
        .await
        .map_err(error_text)?
        .rows_affected();

    let hide_sql = hide_unshown_files_sql();
    let hidden = sqlx::query(sqlx::AssertSqlSafe(hide_sql.as_str()))
        .execute(pool)
        .await
        .map_err(error_text)?
        .rows_affected();

    tracing::info!(
        "SetFileVisibilityFromPublishedRecords: published {published} file(s), hid {hidden} file(s)."
    );
    Ok(())
}

/// `HideImagesOfPrivateIncidents`.
pub(super) async fn hide_images_of_private_incidents(pool: &PgPool) -> Result<(), String> {
    let sql = hide_hidden_images_sql(false);
    let hidden = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .execute(pool)
        .await
        .map_err(error_text)?
        .rows_affected();
    tracing::info!("HideImagesOfPrivateIncidents: hid {hidden} file(s).");
    Ok(())
}

/// `HideImagesOfHiddenRecordNotes`.
pub(super) async fn hide_images_of_hidden_record_notes(pool: &PgPool) -> Result<(), String> {
    let sql = hide_hidden_images_sql(true);
    let hidden = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .execute(pool)
        .await
        .map_err(error_text)?
        .rows_affected();
    tracing::info!("HideImagesOfHiddenRecordNotes: hid {hidden} file(s).");
    Ok(())
}

/// `HideImagesOfScheduledAnnouncements`.
pub(super) async fn hide_images_of_scheduled_announcements(pool: &PgPool) -> Result<(), String> {
    let sql = hide_not_yet_shown_images_sql();
    let hidden = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .execute(pool)
        .await
        .map_err(error_text)?
        .rows_affected();
    tracing::info!("HideImagesOfScheduledAnnouncements: hid {hidden} file(s).");
    Ok(())
}

// ============================================================================
// 9, 11, 13. Former-member cleanup (#131, #134, #139)
// ============================================================================

struct CleanupTable {
    table: &'static str,
    extra_where: &'static str,
}

/// Exact 16 personal notification tables in removal order (`UserNotificationRule`
/// first so no notification method is left with rules pointing at it).
const PERSONAL_NOTIFICATION_TABLES: &[CleanupTable] = &[
    CleanupTable {
        table: "UserNotificationRule",
        extra_where: "",
    },
    CleanupTable {
        table: "UserEmail",
        extra_where: "",
    },
    CleanupTable {
        table: "UserSMS",
        extra_where: "",
    },
    CleanupTable {
        table: "UserCall",
        extra_where: "",
    },
    CleanupTable {
        table: "UserWhatsApp",
        extra_where: "",
    },
    CleanupTable {
        table: "UserTelegram",
        extra_where: "",
    },
    CleanupTable {
        table: "UserPush",
        extra_where: "",
    },
    CleanupTable {
        table: "UserWebhook",
        extra_where: "",
    },
    CleanupTable {
        table: "UserSlack",
        extra_where: "",
    },
    CleanupTable {
        table: "UserMicrosoftTeams",
        extra_where: "",
    },
    CleanupTable {
        table: "UserMattermost",
        extra_where: "",
    },
    CleanupTable {
        table: "UserNotificationSetting",
        extra_where: "",
    },
    CleanupTable {
        table: "UserNotificationEmailRollupSetting",
        extra_where: "",
    },
    CleanupTable {
        table: "UserNotificationEmailRollupItem",
        extra_where: r#" AND "sentAt" IS NULL"#,
    },
    CleanupTable {
        table: "UserIncomingCallNumber",
        extra_where: "",
    },
    CleanupTable {
        table: "UserOnCallShiftReminder",
        extra_where: "",
    },
];

/// Exact 3 project access tables cleaned by `RemoveProjectAccessOfFormerMembers`.
const PROJECT_ACCESS_TABLES: &[CleanupTable] = &[
    CleanupTable {
        table: "McpOAuthGrant",
        extra_where: "",
    },
    CleanupTable {
        table: "UserProjectSsoConsent",
        extra_where: "",
    },
    CleanupTable {
        table: "UserProjectSsoIdentity",
        extra_where: "",
    },
];

async fn is_accepted_project_member(
    pool: &PgPool,
    project_id: Uuid,
    user_id: Uuid,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT EXISTS (
               SELECT 1
               FROM "TeamMember"
               WHERE "projectId" = $1
                 AND "userId" = $2
                 AND "hasAcceptedInvitation" = true
                 AND "deletedAt" IS NULL
           )"#,
    )
    .bind(project_id)
    .bind(user_id)
    .fetch_one(pool)
    .await
}

async fn remove_former_member_rows(
    pool: &PgPool,
    migration_name: &str,
    tables: &[CleanupTable],
) -> Result<(), String> {
    let union_sql = tables
        .iter()
        .map(|entry| {
            format!(
                r#"SELECT "projectId", "userId" FROM "{}" WHERE "projectId" IS NOT NULL AND "userId" IS NOT NULL AND "deletedAt" IS NULL{}"#,
                entry.table, entry.extra_where
            )
        })
        .collect::<Vec<_>>()
        .join(" UNION ALL ");

    let select_sql = format!(
        r#"SELECT DISTINCT r."projectId", r."userId"
           FROM ({union_sql}) AS r
           WHERE NOT EXISTS (
               SELECT 1
               FROM "TeamMember" tm
               WHERE tm."projectId" = r."projectId"
                 AND tm."userId" = r."userId"
                 AND tm."hasAcceptedInvitation" = true
                 AND tm."deletedAt" IS NULL
           )
           ORDER BY r."projectId" ASC, r."userId" ASC"#
    );

    let pairs: Vec<(Uuid, Uuid)> = sqlx::query_as(sqlx::AssertSqlSafe(select_sql.as_str()))
        .fetch_all(pool)
        .await
        .map_err(error_text)?;

    let mut cleaned_pairs: usize = 0;
    let mut deleted_rows: u64 = 0;

    for (project_id, user_id) in pairs {
        match is_accepted_project_member(pool, project_id, user_id).await {
            Ok(true) => continue,
            Ok(false) => {}
            Err(err) => {
                tracing::error!(
                    "{migration_name}: failed to re-check membership for project {project_id}, user {user_id}: {err}"
                );
                continue;
            }
        }

        let mut pair_ok = true;
        for entry in tables {
            let delete_sql = format!(
                r#"DELETE FROM "{}" WHERE "projectId" = $1 AND "userId" = $2{}"#,
                entry.table, entry.extra_where
            );
            match sqlx::query(sqlx::AssertSqlSafe(delete_sql.as_str()))
                .bind(project_id)
                .bind(user_id)
                .execute(pool)
                .await
            {
                Ok(done) => deleted_rows += done.rows_affected(),
                Err(err) => {
                    pair_ok = false;
                    tracing::error!(
                        "{migration_name}: failed to delete from {} for project {project_id}, user {user_id}: {err}",
                        entry.table
                    );
                }
            }
        }
        if pair_ok {
            cleaned_pairs += 1;
        }
    }

    tracing::info!(
        "{migration_name}: cleaned {cleaned_pairs} former-member pair(s), deleted {deleted_rows} row(s)."
    );
    Ok(())
}

/// `RemoveNotificationSettingsOfFormerMembers` and
/// `RemoveNotificationSettingsOfNonMembers`.
pub(super) async fn remove_notification_settings_of_former_members(
    pool: &PgPool,
    migration_name: &str,
) -> Result<(), String> {
    remove_former_member_rows(pool, migration_name, PERSONAL_NOTIFICATION_TABLES).await
}

/// `RemoveProjectAccessOfFormerMembers`.
pub(super) async fn remove_project_access_of_former_members(pool: &PgPool) -> Result<(), String> {
    remove_former_member_rows(
        pool,
        "RemoveProjectAccessOfFormerMembers",
        PROJECT_ACCESS_TABLES,
    )
    .await
}

// ============================================================================
// 12. RemoveChatAccountLinksNotMadeBySignIn (#138)
// ============================================================================

/// `RemoveChatAccountLinksNotMadeBySignIn`: removes `WorkspaceUserAuthToken`
/// rows not linked by sign-in along with matching `UserSlack` /
/// `UserMicrosoftTeams` rows and their dependent `UserNotificationRule` rows.
pub(super) async fn remove_chat_account_links_not_made_by_sign_in(
    pool: &PgPool,
) -> Result<(), String> {
    let mut after_id: Option<Uuid> = None;
    let mut removed: usize = 0;

    loop {
        let rows = match after_id {
            Some(cursor) => sqlx::query(
                r#"SELECT "_id", "projectId", "userId", "workspaceType"
                   FROM "WorkspaceUserAuthToken"
                   WHERE "deletedAt" IS NULL
                     AND ("miscData" ->> 'linkedBySignIn') IS DISTINCT FROM 'true'
                     AND "_id" > $2
                   ORDER BY "_id" ASC
                   LIMIT $1"#,
            )
            .bind(PAGE_SIZE)
            .bind(cursor)
            .fetch_all(pool)
            .await
            .map_err(error_text)?,
            None => sqlx::query(
                r#"SELECT "_id", "projectId", "userId", "workspaceType"
                   FROM "WorkspaceUserAuthToken"
                   WHERE "deletedAt" IS NULL
                     AND ("miscData" ->> 'linkedBySignIn') IS DISTINCT FROM 'true'
                   ORDER BY "_id" ASC
                   LIMIT $1"#,
            )
            .bind(PAGE_SIZE)
            .fetch_all(pool)
            .await
            .map_err(error_text)?,
        };

        let page_len = rows.len();
        let mut last_id = None;

        for row in rows {
            let id: Uuid = row.try_get("_id").map_err(error_text)?;
            last_id = Some(id);
            let project_id: Option<Uuid> = row.try_get("projectId").map_err(error_text)?;
            let user_id: Option<Uuid> = row.try_get("userId").map_err(error_text)?;
            let workspace_type: Option<String> =
                row.try_get("workspaceType").map_err(error_text)?;

            let deleted = match sqlx::query(
                r#"DELETE FROM "WorkspaceUserAuthToken"
                   WHERE "_id" = $1
                     AND "deletedAt" IS NULL
                     AND ("miscData" ->> 'linkedBySignIn') IS DISTINCT FROM 'true'"#,
            )
            .bind(id)
            .execute(pool)
            .await
            {
                Ok(done) => done.rows_affected(),
                Err(err) => {
                    tracing::error!(
                        "RemoveChatAccountLinksNotMadeBySignIn: failed deleting token {id}: {err}"
                    );
                    continue;
                }
            };

            if deleted == 0 {
                continue;
            }
            removed += 1;

            let (Some(project_id), Some(user_id), Some(ws)) = (project_id, user_id, workspace_type)
            else {
                continue;
            };

            if ws == "Slack" {
                if let Err(err) = sqlx::query(
                    r#"DELETE FROM "UserNotificationRule"
                       WHERE "projectId" = $1
                         AND "userSlackId" IN (
                             SELECT "_id" FROM "UserSlack"
                             WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL
                         )"#,
                )
                .bind(project_id)
                .bind(user_id)
                .execute(pool)
                .await
                {
                    tracing::error!(
                        "RemoveChatAccountLinksNotMadeBySignIn: failed deleting Slack rules for {project_id}/{user_id}: {err}"
                    );
                }
                if let Err(err) = sqlx::query(
                    r#"DELETE FROM "UserSlack"
                       WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL"#,
                )
                .bind(project_id)
                .bind(user_id)
                .execute(pool)
                .await
                {
                    tracing::error!(
                        "RemoveChatAccountLinksNotMadeBySignIn: failed deleting UserSlack for {project_id}/{user_id}: {err}"
                    );
                }
            } else if ws == "MicrosoftTeams" {
                if let Err(err) = sqlx::query(
                    r#"DELETE FROM "UserNotificationRule"
                       WHERE "projectId" = $1
                         AND "userMicrosoftTeamsId" IN (
                             SELECT "_id" FROM "UserMicrosoftTeams"
                             WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL
                         )"#,
                )
                .bind(project_id)
                .bind(user_id)
                .execute(pool)
                .await
                {
                    tracing::error!(
                        "RemoveChatAccountLinksNotMadeBySignIn: failed deleting Teams rules for {project_id}/{user_id}: {err}"
                    );
                }
                if let Err(err) = sqlx::query(
                    r#"DELETE FROM "UserMicrosoftTeams"
                       WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL"#,
                )
                .bind(project_id)
                .bind(user_id)
                .execute(pool)
                .await
                {
                    tracing::error!(
                        "RemoveChatAccountLinksNotMadeBySignIn: failed deleting UserMicrosoftTeams for {project_id}/{user_id}: {err}"
                    );
                }
            }
        }

        if (page_len as i64) < PAGE_SIZE {
            break;
        }
        after_id = last_id;
    }

    tracing::info!(
        "RemoveChatAccountLinksNotMadeBySignIn: removed {removed} unlinked chat account token(s)."
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn published_images_sql_covers_expected_sources_and_protects_icons() {
        let publish = publish_shown_images_sql();
        assert!(publish.contains(r#"FROM "Incident""#));
        assert!(publish.contains(r#"FROM "Form""#));
        assert!(publish.contains(r#""showAnnouncementAt" <= now()"#));
        assert!(!publish.contains(r#""customFields""#));

        let hide_unshown = hide_unshown_files_sql();
        assert!(hide_unshown.contains(r#""customFields""#));
        assert!(hide_unshown.contains(r#"FROM "Probe""#));
        assert!(hide_unshown.contains(r#"FROM "AIAgent""#));
        assert!(!hide_unshown.contains(r#""showAnnouncementAt" <= now()"#));

        let hide_private = hide_hidden_images_sql(false);
        assert!(hide_private.contains(r#""isPrivate" IS TRUE"#));
        assert!(!hide_private.contains(r#"NOT EXISTS (SELECT 1 FROM "Incident""#));

        let hide_notes = hide_hidden_images_sql(true);
        assert!(hide_notes.contains(r#"NOT EXISTS (SELECT 1 FROM "Incident""#));
        assert!(hide_notes.contains(r#"FROM "ScheduledMaintenancePublicNote""#));

        let hide_future = hide_not_yet_shown_images_sql();
        assert!(hide_future.contains(r#""showAnnouncementAt" > now()"#));
        assert!(hide_future.contains(r#""showAnnouncementAt" <= now()"#));
    }
}
