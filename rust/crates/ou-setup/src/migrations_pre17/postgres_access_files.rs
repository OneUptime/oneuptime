//! Rust ports of the 24 self-contained Wave 3 pre-`17.0.0` PostgreSQL data
//! migrations covering permissions, notification settings, file visibility,
//! former-member cleanup, feed attachment links, public-note approvals,
//! presented/API key hashing, rule emptied limits, and legacy SNMP v3 columns:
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
//! - `RewriteFeedAttachmentLinks`
//! - `AddSecurityHuntNotificationSettingsForUsers`
//! - `RecordApproversAskedAboutWaitingPublicNotes`
//! - `HashMasterApiKey`
//! - `HashProjectApiKeys`
//! - `SwitchOffRulesLimitedOnlyToDeletedRecords`
//! - `MoveLegacySnmpV3AuthToColumns`
//! - `HashPresentedKeysForLookup`

use crate::error_text;
use crate::migrations_17x::postgres_simple::add_security_case_notification_settings_for_members;
use chrono::{DateTime, Utc};
use ou_crypto::{legacy_hash_bare, sha256_hex, ENCRYPTED_VALUE_PREFIX};
use ou_db_pg::rule_emptied_limits::switch_off_rules_limited_only_to_deleted_records as pg_switch_off_emptied_rules;
use serde_json::Value;
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

const PAGE_SIZE: i64 = 500;
const SNMP_PAGE_SIZE: i64 = 100;

fn redact_error(error: &sqlx::Error, secrets: &[&str]) -> String {
    let mut text = error.to_string();
    for secret in secrets {
        if !secret.is_empty() {
            text = text.replace(secret, "[REDACTED]");
        }
    }
    text
}

// ============================================================================
// 1. RemoveCanFromPermissions (#26)
// ============================================================================

/// `RemoveCanFromPermissions`: strips the legacy `"Can"` prefix from
/// `TeamPermission.permission` and `ApiKeyPermission.permission`.
pub async fn remove_can_from_permissions(pool: &PgPool) -> Result<(), String> {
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
pub async fn add_on_call_notification_for_users(pool: &PgPool) -> Result<(), String> {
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
pub async fn add_shift_reminder_notification_settings_for_users(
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
pub async fn add_incoming_call_missed_notification_settings_for_users(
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
pub async fn add_security_case_notification_settings_pre17(
    pool: &PgPool,
    migration_name: &str,
) -> Result<(), String> {
    add_security_case_notification_settings_for_members(pool, migration_name).await
}

/// `AddIncidentSlaBreachedNotificationSettingsForUsers`: copies the 10
/// non-email alert channels from each member's incident-created owner setting
/// and always sets `alertByEmail = true`.
pub async fn add_incident_sla_breached_notification_settings_for_users(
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
pub async fn add_security_hunt_notification_settings_for_users(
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
pub async fn repair_hashed_string_envelope_secrets(pool: &PgPool) -> Result<(), String> {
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
pub async fn set_file_visibility_from_published_records(pool: &PgPool) -> Result<(), String> {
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
pub async fn hide_images_of_private_incidents(pool: &PgPool) -> Result<(), String> {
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
pub async fn hide_images_of_hidden_record_notes(pool: &PgPool) -> Result<(), String> {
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
pub async fn hide_images_of_scheduled_announcements(pool: &PgPool) -> Result<(), String> {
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
pub async fn remove_notification_settings_of_former_members(
    pool: &PgPool,
    migration_name: &str,
) -> Result<(), String> {
    remove_former_member_rows(pool, migration_name, PERSONAL_NOTIFICATION_TABLES).await
}

/// `RemoveProjectAccessOfFormerMembers`.
pub async fn remove_project_access_of_former_members(pool: &PgPool) -> Result<(), String> {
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
pub async fn remove_chat_account_links_not_made_by_sign_in(pool: &PgPool) -> Result<(), String> {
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

// ============================================================================
// 15. RewriteFeedAttachmentLinks (#152)
// ============================================================================

const FEED_ATTACHMENT_ROUTES_SERVED: &[&str] = &[
    "incident-internal-note",
    "incident-public-note",
    "alert-internal-note",
    "incident-episode-public-note",
    "scheduled-maintenance-internal-note",
    "scheduled-maintenance-public-note",
];

const FEED_ATTACHMENT_ROUTES_NOT_SERVED: &[&str] = &[
    "incident-episode-internal-note",
    "alert-episode-internal-note",
];

const FEED_TABLES: &[&str] = &[
    "IncidentFeed",
    "AlertFeed",
    "ScheduledMaintenanceFeed",
    "IncidentEpisodeFeed",
    "AlertEpisodeFeed",
];

const UUID_LENGTH: usize = 36;
const ROUTE_PREFIX: &str = "/api/";
const ROUTE_SUFFIX: &str = "/attachment/";

fn is_uuid_at(bytes: &[u8], at: usize) -> bool {
    if at + UUID_LENGTH > bytes.len() {
        return false;
    }
    for offset in 0..UUID_LENGTH {
        let b = bytes[at + offset];
        let is_dash = matches!(offset, 8 | 13 | 18 | 23);
        if is_dash {
            if b != b'-' {
                return false;
            }
        } else if !b.is_ascii_hexdigit() {
            return false;
        }
    }
    true
}

struct OldAttachmentLink {
    start: usize,
    end: usize,
    note_id_at: usize,
    is_served: bool,
}

struct LinkWords {
    link_start: usize,
    words_start: usize,
    words_end: usize,
}

fn read_old_attachment_link(text: &str, at: usize) -> Option<OldAttachmentLink> {
    let bytes = text.as_bytes();
    let route_start = at + ROUTE_PREFIX.len();
    for (is_served, routes) in [
        (true, FEED_ATTACHMENT_ROUTES_SERVED),
        (false, FEED_ATTACHMENT_ROUTES_NOT_SERVED),
    ] {
        for &route in routes {
            let tail = text.get(route_start..)?;
            let Some(after_route) = tail.strip_prefix(route) else {
                continue;
            };
            if !after_route.starts_with(ROUTE_SUFFIX) {
                continue;
            }
            let note_id_at = route_start + route.len() + ROUTE_SUFFIX.len();
            let file_id_at = note_id_at + UUID_LENGTH + 1;
            let end = file_id_at + UUID_LENGTH;
            if !is_uuid_at(bytes, note_id_at)
                || bytes.get(note_id_at + UUID_LENGTH) != Some(&b'/')
                || !is_uuid_at(bytes, file_id_at)
                || !matches!(bytes.get(end), Some(b')' | b'>'))
            {
                return None;
            }
            return Some(OldAttachmentLink {
                start: at,
                end,
                note_id_at,
                is_served,
            });
        }
    }
    None
}

fn read_link_words(text: &str, address_start: usize, floor: usize) -> Option<LinkWords> {
    let bytes = text.as_bytes();
    let close = if address_start >= 1 && bytes[address_start - 1] == b'<' {
        address_start.checked_sub(3)?
    } else {
        address_start.checked_sub(2)?
    };
    if close < floor || bytes.get(close) != Some(&b']') || bytes.get(close + 1) != Some(&b'(') {
        return None;
    }

    let mut at = close;
    while at > floor {
        at -= 1;
        let b = bytes[at];
        if b == b'\n' {
            return None;
        }
        if b != b'[' {
            continue;
        }
        let mut backslashes = 0usize;
        while at >= floor + 1 + backslashes && bytes[at - 1 - backslashes] == b'\\' {
            backslashes += 1;
        }
        if backslashes.is_multiple_of(2) {
            return Some(LinkWords {
                link_start: at,
                words_start: at + 1,
                words_end: close,
            });
        }
    }
    None
}

/// Pure linear rewriter matching `FeedAttachmentLinks.rewriteOldLinks`.
pub(crate) fn rewrite_old_feed_attachment_links(
    markdown: &str,
    project_id: &str,
) -> (String, usize) {
    let project = project_id.trim();
    if markdown.is_empty() || project.len() != UUID_LENGTH || !is_uuid_at(project.as_bytes(), 0) {
        return (markdown.to_string(), 0);
    }

    let bytes = markdown.as_bytes();
    let mut written = String::new();
    let mut copied_up_to = 0usize;
    let mut rewritten = 0usize;
    let mut floor = 0usize;

    let mut search_from = 0usize;
    while let Some(rel) = markdown[search_from..].find(ROUTE_PREFIX) {
        let at = search_from + rel;
        let Some(link) = read_old_attachment_link(markdown, at) else {
            search_from = at + 1;
            continue;
        };

        if link.is_served {
            written.push_str(&markdown[copied_up_to..link.note_id_at]);
            written.push_str(project);
            written.push('/');
            copied_up_to = link.note_id_at;
            floor = link.end;
            rewritten += 1;
            search_from = link.end;
            continue;
        }

        let words = read_link_words(markdown, link.start, floor.max(copied_up_to));
        floor = link.end;

        let Some(words) = words else {
            search_from = link.end;
            continue;
        };

        let link_end = if bytes.get(link.end) == Some(&b'>') {
            link.end + 2
        } else {
            link.end + 1
        };
        if link_end > markdown.len() {
            search_from = link.end;
            continue;
        }

        written.push_str(&markdown[copied_up_to..words.link_start]);
        written.push_str(&markdown[words.words_start..words.words_end]);
        copied_up_to = link_end;
        floor = link_end;
        rewritten += 1;
        search_from = link_end;
    }

    if rewritten == 0 {
        return (markdown.to_string(), 0);
    }

    written.push_str(&markdown[copied_up_to..]);
    (written, rewritten)
}

/// `RewriteFeedAttachmentLinks`.
pub async fn rewrite_feed_attachment_links(pool: &PgPool) -> Result<(), String> {
    let mut entries_updated: usize = 0;
    let mut links_rewritten: usize = 0;

    for &table in FEED_TABLES {
        let mut after_id: Option<Uuid> = None;
        let select_with_cursor = format!(
            r#"SELECT "_id", "projectId", "feedInfoInMarkdown"
               FROM "{table}"
               WHERE "deletedAt" IS NULL
                 AND "feedInfoInMarkdown" ILIKE '%/attachment/%'
                 AND "_id" > $2
               ORDER BY "_id" ASC
               LIMIT $1"#
        );
        let select_first = format!(
            r#"SELECT "_id", "projectId", "feedInfoInMarkdown"
               FROM "{table}"
               WHERE "deletedAt" IS NULL
                 AND "feedInfoInMarkdown" ILIKE '%/attachment/%'
               ORDER BY "_id" ASC
               LIMIT $1"#
        );
        let update_sql = format!(
            r#"UPDATE "{table}"
               SET "feedInfoInMarkdown" = $1,
                   "version" = "version" + 1,
                   "updatedAt" = now()
               WHERE "_id" = $2"#
        );

        loop {
            let rows = match after_id {
                Some(cursor) => sqlx::query(sqlx::AssertSqlSafe(select_with_cursor.as_str()))
                    .bind(PAGE_SIZE)
                    .bind(cursor)
                    .fetch_all(pool)
                    .await
                    .map_err(error_text)?,
                None => sqlx::query(sqlx::AssertSqlSafe(select_first.as_str()))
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
                let markdown: Option<String> =
                    row.try_get("feedInfoInMarkdown").map_err(error_text)?;
                let (Some(project_id), Some(markdown)) = (project_id, markdown) else {
                    continue;
                };

                let project_str = project_id.to_string();
                let (updated_markdown, count) =
                    rewrite_old_feed_attachment_links(&markdown, &project_str);
                if count == 0 {
                    continue;
                }

                match sqlx::query(sqlx::AssertSqlSafe(update_sql.as_str()))
                    .bind(&updated_markdown)
                    .bind(id)
                    .execute(pool)
                    .await
                {
                    Ok(_) => {
                        entries_updated += 1;
                        links_rewritten += count;
                    }
                    Err(err) => {
                        tracing::error!(
                            "RewriteFeedAttachmentLinks: failed updating {table} {id}: {err}"
                        );
                    }
                }
            }

            if (page_len as i64) < PAGE_SIZE {
                break;
            }
            after_id = last_id;
        }
    }

    tracing::info!(
        "RewriteFeedAttachmentLinks: updated {entries_updated} feed entry(ies) ({links_rewritten} link(s))."
    );
    Ok(())
}

// ============================================================================
// 17. RecordApproversAskedAboutWaitingPublicNotes (#159)
// ============================================================================

struct WaitingNoteSource {
    table: &'static str,
    event_type: &'static str,
    note_column: &'static str,
}

const WAITING_NOTE_SOURCES: &[WaitingNoteSource] = &[
    WaitingNoteSource {
        table: "IncidentPublicNote",
        event_type: "Incident",
        note_column: "incidentPublicNoteId",
    },
    WaitingNoteSource {
        table: "IncidentEpisodePublicNote",
        event_type: "Incident",
        note_column: "incidentEpisodePublicNoteId",
    },
    WaitingNoteSource {
        table: "ScheduledMaintenancePublicNote",
        event_type: "ScheduledMaintenance",
        note_column: "scheduledMaintenancePublicNoteId",
    },
];

#[derive(Debug, Clone)]
struct ApprovalStep {
    id: Uuid,
    order: i32,
    created_at: DateTime<Utc>,
    user_ids: Vec<Uuid>,
    team_ids: Vec<Uuid>,
}

#[derive(Debug, Clone)]
struct ApprovalRound {
    submitted_at: String,
    submitted_by_user_id: Option<Uuid>,
    approvals: Vec<(String, Option<Uuid>)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ApprovalPosition {
    step_id: Uuid,
    is_final: bool,
    is_asked_again: bool,
}

fn is_waiting_public_note(is_published: bool, approval_status: Option<&str>) -> bool {
    if !is_published {
        approval_status != Some("Rejected")
    } else {
        approval_status == Some("WaitingForApproval")
    }
}

fn parse_approval_round(value: &Value) -> Option<ApprovalRound> {
    let obj = value.as_object()?;
    let submitted_at = obj
        .get("submittedAt")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?
        .to_string();
    let submitted_by_user_id = obj
        .get("submittedByUserId")
        .and_then(Value::as_str)
        .and_then(|s| Uuid::parse_str(s.trim()).ok());
    let mut approvals = Vec::new();
    if let Some(arr) = obj.get("approvals").and_then(Value::as_array) {
        for item in arr {
            let Some(entry) = item.as_object() else {
                continue;
            };
            let Some(step_id) = entry
                .get("stepId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let user_id = entry
                .get("userId")
                .and_then(Value::as_str)
                .and_then(|s| Uuid::parse_str(s.trim()).ok());
            approvals.push((step_id.to_string(), user_id));
        }
    }
    Some(ApprovalRound {
        submitted_at,
        submitted_by_user_id,
        approvals,
    })
}

fn compute_approval_position(
    steps: &[ApprovalStep],
    round: &ApprovalRound,
) -> Option<(ApprovalPosition, usize)> {
    if steps.is_empty() {
        return None;
    }
    let mut sorted_indices: Vec<usize> = (0..steps.len()).collect();
    sorted_indices.sort_by(|&a, &b| {
        steps[a]
            .order
            .cmp(&steps[b].order)
            .then_with(|| steps[a].created_at.cmp(&steps[b].created_at))
            .then_with(|| steps[a].id.to_string().cmp(&steps[b].id.to_string()))
    });

    let approved_step_ids: HashSet<&str> = round
        .approvals
        .iter()
        .map(|(step_id, _)| step_id.as_str())
        .collect();

    let remaining: Vec<usize> = sorted_indices
        .iter()
        .copied()
        .filter(|&idx| {
            let id_str = steps[idx].id.to_string();
            !approved_step_ids.contains(id_str.as_str())
        })
        .collect();

    if remaining.is_empty() {
        let last_idx = *sorted_indices.last()?;
        Some((
            ApprovalPosition {
                step_id: steps[last_idx].id,
                is_final: true,
                is_asked_again: true,
            },
            last_idx,
        ))
    } else {
        let first_idx = remaining[0];
        Some((
            ApprovalPosition {
                step_id: steps[first_idx].id,
                is_final: remaining.len() == 1,
                is_asked_again: false,
            },
            first_idx,
        ))
    }
}

fn collect_people_to_ask(
    step: &ApprovalStep,
    round: &ApprovalRound,
    team_members: &HashMap<Uuid, Vec<Uuid>>,
) -> Vec<Uuid> {
    let mut excluded: HashSet<Uuid> = HashSet::new();
    if let Some(uid) = round.submitted_by_user_id {
        excluded.insert(uid);
    }
    for (_, uid) in &round.approvals {
        if let Some(uid) = uid {
            excluded.insert(*uid);
        }
    }

    let mut seen: HashSet<Uuid> = HashSet::new();
    let mut result: Vec<Uuid> = Vec::new();
    for &uid in &step.user_ids {
        if !excluded.contains(&uid) && seen.insert(uid) {
            result.push(uid);
        }
    }
    for &tid in &step.team_ids {
        if let Some(members) = team_members.get(&tid) {
            for &uid in members {
                if !excluded.contains(&uid) && seen.insert(uid) {
                    result.push(uid);
                }
            }
        }
    }
    result
}

async fn load_approval_steps(
    pool: &PgPool,
    project_id: Uuid,
    event_type: &str,
) -> Result<Vec<ApprovalStep>, sqlx::Error> {
    let step_rows = sqlx::query(
        r#"SELECT "_id", "order", "createdAt"
           FROM "PublicNoteApprovalStep"
           WHERE "projectId" = $1
             AND "eventType" = $2
             AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(event_type)
    .fetch_all(pool)
    .await?;

    if step_rows.is_empty() {
        return Ok(Vec::new());
    }

    let mut steps = Vec::with_capacity(step_rows.len());
    let mut step_ids = Vec::with_capacity(step_rows.len());
    for row in step_rows {
        let id: Uuid = row.try_get("_id")?;
        let order: i32 = row.try_get("order")?;
        let created_at: DateTime<Utc> = row.try_get("createdAt")?;
        step_ids.push(id);
        steps.push(ApprovalStep {
            id,
            order,
            created_at,
            user_ids: Vec::new(),
            team_ids: Vec::new(),
        });
    }

    let user_links: Vec<(Uuid, Uuid)> = sqlx::query_as(
        r#"SELECT "publicNoteApprovalStepId", "userId"
           FROM "PublicNoteApprovalStepUser"
           WHERE "publicNoteApprovalStepId" = ANY($1::uuid[])"#,
    )
    .bind(&step_ids)
    .fetch_all(pool)
    .await?;

    let team_links: Vec<(Uuid, Uuid)> = sqlx::query_as(
        r#"SELECT "publicNoteApprovalStepId", "teamId"
           FROM "PublicNoteApprovalStepTeam"
           WHERE "publicNoteApprovalStepId" = ANY($1::uuid[])"#,
    )
    .bind(&step_ids)
    .fetch_all(pool)
    .await?;

    let mut by_id: HashMap<Uuid, usize> = HashMap::with_capacity(steps.len());
    for (i, step) in steps.iter().enumerate() {
        by_id.insert(step.id, i);
    }
    for (step_id, user_id) in user_links {
        if let Some(&idx) = by_id.get(&step_id) {
            steps[idx].user_ids.push(user_id);
        }
    }
    for (step_id, team_id) in team_links {
        if let Some(&idx) = by_id.get(&step_id) {
            steps[idx].team_ids.push(team_id);
        }
    }

    Ok(steps)
}

/// `RecordApproversAskedAboutWaitingPublicNotes`.
pub async fn record_approvers_asked_about_waiting_public_notes(
    pool: &PgPool,
) -> Result<(), String> {
    let mut recorded: u64 = 0;

    for source in WAITING_NOTE_SOURCES {
        let mut after_id: Option<Uuid> = None;
        let select_first = format!(
            r#"SELECT "_id", "projectId", "isPublished", "approvalStatus", "approval"
               FROM "{}"
               WHERE "deletedAt" IS NULL
                 AND ("isPublished" = false OR "approvalStatus" = 'WaitingForApproval')
               ORDER BY "_id" ASC
               LIMIT $1"#,
            source.table
        );
        let select_cursor = format!(
            r#"SELECT "_id", "projectId", "isPublished", "approvalStatus", "approval"
               FROM "{}"
               WHERE "deletedAt" IS NULL
                 AND ("isPublished" = false OR "approvalStatus" = 'WaitingForApproval')
                 AND "_id" > $2
               ORDER BY "_id" ASC
               LIMIT $1"#,
            source.table
        );
        let insert_sql = format!(
            r#"INSERT INTO "PublicNoteApprovalRequest" (
                   "projectId", "userId", "noteId", "{}",
                   "submittedAt", "stepId", "kind", "isFinal", "isAskedAgain",
                   "version", "createdByActorType"
               ) VALUES
                   ($1, $2, $3, $3, $4, $5, 'Notifications', false, $6, 1, 'System'),
                   ($1, $2, $3, $3, $4, $5, 'Chat', $7, false, 1, 'System')
               ON CONFLICT DO NOTHING"#,
            source.note_column
        );

        loop {
            let rows = match after_id {
                Some(cursor) => sqlx::query(sqlx::AssertSqlSafe(select_cursor.as_str()))
                    .bind(PAGE_SIZE)
                    .bind(cursor)
                    .fetch_all(pool)
                    .await
                    .map_err(error_text)?,
                None => sqlx::query(sqlx::AssertSqlSafe(select_first.as_str()))
                    .bind(PAGE_SIZE)
                    .fetch_all(pool)
                    .await
                    .map_err(error_text)?,
            };

            let page_len = rows.len();
            let mut last_id = None;

            for row in rows {
                let note_id: Uuid = row.try_get("_id").map_err(error_text)?;
                last_id = Some(note_id);
                let project_id: Uuid = row.try_get("projectId").map_err(error_text)?;
                let is_published: bool = row.try_get("isPublished").map_err(error_text)?;
                let approval_status: Option<String> =
                    row.try_get("approvalStatus").map_err(error_text)?;
                let approval: Option<Value> = row.try_get("approval").map_err(error_text)?;

                if !is_waiting_public_note(is_published, approval_status.as_deref()) {
                    continue;
                }
                let Some(round) = approval.as_ref().and_then(parse_approval_round) else {
                    continue;
                };

                let steps = match load_approval_steps(pool, project_id, source.event_type).await {
                    Ok(steps) => steps,
                    Err(err) => {
                        tracing::error!(
                            "RecordApproversAskedAboutWaitingPublicNotes: failed loading steps for {} {note_id}: {err}",
                            source.table
                        );
                        continue;
                    }
                };
                let Some((position, step_idx)) = compute_approval_position(&steps, &round) else {
                    continue;
                };
                let step = &steps[step_idx];

                let mut team_members: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
                if !step.team_ids.is_empty() {
                    match sqlx::query_as::<_, (Uuid, Uuid)>(
                        r#"SELECT "teamId", "userId"
                           FROM "TeamMember"
                           WHERE "projectId" = $1
                             AND "teamId" = ANY($2::uuid[])
                             AND "hasAcceptedInvitation" = true
                             AND "deletedAt" IS NULL
                             AND "userId" IS NOT NULL"#,
                    )
                    .bind(project_id)
                    .bind(&step.team_ids)
                    .fetch_all(pool)
                    .await
                    {
                        Ok(links) => {
                            for (team_id, user_id) in links {
                                team_members.entry(team_id).or_default().push(user_id);
                            }
                        }
                        Err(err) => {
                            tracing::error!(
                                "RecordApproversAskedAboutWaitingPublicNotes: failed loading team members for {} {note_id}: {err}",
                                source.table
                            );
                            continue;
                        }
                    }
                }

                let people = collect_people_to_ask(step, &round, &team_members);
                let step_id_str = position.step_id.to_string();
                for user_id in people {
                    match sqlx::query(sqlx::AssertSqlSafe(insert_sql.as_str()))
                        .bind(project_id)
                        .bind(user_id)
                        .bind(note_id)
                        .bind(&round.submitted_at)
                        .bind(&step_id_str)
                        .bind(position.is_asked_again)
                        .bind(position.is_final)
                        .execute(pool)
                        .await
                    {
                        Ok(done) => recorded += done.rows_affected(),
                        Err(err) => {
                            tracing::error!(
                                "RecordApproversAskedAboutWaitingPublicNotes: failed recording request for {} {note_id} / user {user_id}: {err}",
                                source.table
                            );
                        }
                    }
                }
            }

            if (page_len as i64) < PAGE_SIZE {
                break;
            }
            after_id = last_id;
        }
    }

    tracing::info!(
        "RecordApproversAskedAboutWaitingPublicNotes: recorded {recorded} approval request row(s)."
    );
    Ok(())
}

// ============================================================================
// 18 & 19. HashMasterApiKey (#169) & HashProjectApiKeys (#170)
// ============================================================================

/// Returns `(normalized_lowercase_uuid, last_4_hint)` when `raw` is stored as a
/// plaintext UUID (not yet a 64-char SHA-256 hex digest).
pub(crate) fn parse_plaintext_api_key(raw: &str) -> Option<(String, String)> {
    let trimmed = raw.trim();
    if trimmed.len() != UUID_LENGTH {
        return None;
    }
    let parsed = Uuid::parse_str(trimmed).ok()?;
    let normalized = parsed.hyphenated().to_string();
    let hint = normalized[normalized.len() - 4..].to_string();
    Some((normalized, hint))
}

/// `HashMasterApiKey`: hashes plaintext `GlobalConfig.masterApiKey` values in
/// place with `legacy_hash_bare` and stores the 4-char hint (never logs or
/// binds plaintext in SQL predicates).
pub async fn hash_master_api_key(pool: &PgPool, encryption_secret: &str) -> Result<(), String> {
    let rows = sqlx::query(r#"SELECT "_id", "masterApiKey" FROM "GlobalConfig""#)
        .fetch_all(pool)
        .await
        .map_err(error_text)?;

    let mut hashed_count: u64 = 0;
    for row in rows {
        let id: Uuid = row.try_get("_id").map_err(error_text)?;
        let raw: Option<String> = row.try_get("masterApiKey").map_err(error_text)?;
        let Some(raw) = raw else {
            continue;
        };
        let Some((normalized, hint)) = parse_plaintext_api_key(&raw) else {
            continue;
        };
        let hashed = legacy_hash_bare(&normalized, encryption_secret);
        let digest = sha256_hex(raw.as_bytes());
        match sqlx::query(
            r#"UPDATE "GlobalConfig"
               SET "masterApiKey" = $1,
                   "masterApiKeyHint" = $2
               WHERE "_id" = $3
                 AND encode(sha256(convert_to("masterApiKey", 'UTF8')), 'hex') = $4"#,
        )
        .bind(&hashed)
        .bind(&hint)
        .bind(id)
        .bind(&digest)
        .execute(pool)
        .await
        {
            Ok(done) => hashed_count += done.rows_affected(),
            Err(err) => {
                tracing::error!(
                    "HashMasterApiKey: failed hashing GlobalConfig {id}: {}",
                    redact_error(&err, &[&raw, &normalized])
                );
            }
        }
    }

    tracing::info!("HashMasterApiKey: hashed {hashed_count} master API key row(s).");
    Ok(())
}

/// `HashProjectApiKeys`: hashes plaintext `ApiKey.apiKey` UUID values across
/// all rows (including soft-deleted rows) with `legacy_hash_bare` + 4-char hint.
pub async fn hash_project_api_keys(pool: &PgPool, encryption_secret: &str) -> Result<(), String> {
    let mut after_id = Uuid::nil();
    let mut hashed_count: u64 = 0;

    loop {
        let rows = sqlx::query(
            r#"SELECT "_id", "apiKey"
               FROM "ApiKey"
               WHERE "_id" > $1
                 AND "apiKey" ~* '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$'
               ORDER BY "_id" ASC
               LIMIT $2"#,
        )
        .bind(after_id)
        .bind(PAGE_SIZE)
        .fetch_all(pool)
        .await
        .map_err(error_text)?;

        let page_len = rows.len();
        let mut last_id = None;

        for row in rows {
            let id: Uuid = row.try_get("_id").map_err(error_text)?;
            last_id = Some(id);
            let raw: Option<String> = row.try_get("apiKey").map_err(error_text)?;
            let Some(raw) = raw else {
                continue;
            };
            let Some((normalized, hint)) = parse_plaintext_api_key(&raw) else {
                continue;
            };
            let hashed = legacy_hash_bare(&normalized, encryption_secret);
            let digest = sha256_hex(raw.as_bytes());
            match sqlx::query(
                r#"UPDATE "ApiKey"
                   SET "apiKey" = $1,
                       "apiKeyHint" = $2
                   WHERE "_id" = $3
                     AND encode(sha256(convert_to("apiKey", 'UTF8')), 'hex') = $4"#,
            )
            .bind(&hashed)
            .bind(&hint)
            .bind(id)
            .bind(&digest)
            .execute(pool)
            .await
            {
                Ok(done) => hashed_count += done.rows_affected(),
                Err(err) => {
                    tracing::error!(
                        "HashProjectApiKeys: failed hashing ApiKey {id}: {}",
                        redact_error(&err, &[&raw, &normalized])
                    );
                }
            }
        }

        if (page_len as i64) < PAGE_SIZE {
            break;
        }
        if let Some(next) = last_id {
            after_id = next;
        } else {
            break;
        }
    }

    tracing::info!("HashProjectApiKeys: hashed {hashed_count} project API key row(s).");
    Ok(())
}

// ============================================================================
// 20. SwitchOffRulesLimitedOnlyToDeletedRecords (#185)
// ============================================================================

/// `SwitchOffRulesLimitedOnlyToDeletedRecords` (`#9066`).
pub async fn switch_off_rules_limited_only_to_deleted_records(pool: &PgPool) -> Result<(), String> {
    let noted = pg_switch_off_emptied_rules(pool)
        .await
        .map_err(error_text)?;
    tracing::info!(
        "SwitchOffRulesLimitedOnlyToDeletedRecords: switched off/noted {} rule(s) whose lists held only deleted records.",
        noted.len()
    );
    Ok(())
}

// ============================================================================
// 21. MoveLegacySnmpV3AuthToColumns (#188)
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LegacySnmpV3Columns {
    pub username: Option<String>,
    pub security_level: Option<String>,
    pub auth_protocol: Option<String>,
    pub auth_key: Option<String>,
    pub priv_protocol: Option<String>,
    pub priv_key: Option<String>,
}

fn non_empty_json_string(obj: &serde_json::Map<String, Value>, key: &str) -> Option<String> {
    obj.get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// Returns `Some(columns)` when `snmpV3Auth` holds a usable legacy username and
/// `snmpV3Username` is blank, or `None` when `snmpV3Auth` should only be
/// cleared to `NULL`.
pub(crate) fn extract_legacy_snmp_v3_columns(
    legacy_auth: &Value,
    existing_username: Option<&str>,
) -> Option<LegacySnmpV3Columns> {
    let has_col_username = existing_username.is_some_and(|s| !s.trim().is_empty());
    if has_col_username {
        return None;
    }
    let obj = legacy_auth.as_object()?;
    let has_legacy_username = obj
        .get("username")
        .and_then(Value::as_str)
        .is_some_and(|s| !s.trim().is_empty());
    if !has_legacy_username {
        return None;
    }
    Some(LegacySnmpV3Columns {
        username: non_empty_json_string(obj, "username"),
        security_level: non_empty_json_string(obj, "securityLevel"),
        auth_protocol: non_empty_json_string(obj, "authProtocol"),
        auth_key: non_empty_json_string(obj, "authKey"),
        priv_protocol: non_empty_json_string(obj, "privProtocol"),
        priv_key: non_empty_json_string(obj, "privKey"),
    })
}

/// `MoveLegacySnmpV3AuthToColumns`: moves legacy JSON `NetworkDevice.snmpV3Auth`
/// into the 6 dedicated SNMPv3 columns (preserving values as stored for rolling
/// upgrades; includes soft-deleted rows).
pub async fn move_legacy_snmp_v3_auth_to_columns(pool: &PgPool) -> Result<(), String> {
    let mut after_id: Option<Uuid> = None;
    let mut moved: u64 = 0;
    let mut cleared_only: u64 = 0;

    loop {
        let rows = match after_id {
            Some(cursor) => sqlx::query(
                r#"SELECT "_id", "snmpV3Auth", "snmpV3Username"
                   FROM "NetworkDevice"
                   WHERE "snmpV3Auth" IS NOT NULL
                     AND "_id" > $2
                   ORDER BY "_id" ASC
                   LIMIT $1"#,
            )
            .bind(SNMP_PAGE_SIZE)
            .bind(cursor)
            .fetch_all(pool)
            .await
            .map_err(error_text)?,
            None => sqlx::query(
                r#"SELECT "_id", "snmpV3Auth", "snmpV3Username"
                   FROM "NetworkDevice"
                   WHERE "snmpV3Auth" IS NOT NULL
                   ORDER BY "_id" ASC
                   LIMIT $1"#,
            )
            .bind(SNMP_PAGE_SIZE)
            .fetch_all(pool)
            .await
            .map_err(error_text)?,
        };

        let page_len = rows.len();
        let mut last_id = None;

        for row in rows {
            let id: Uuid = row.try_get("_id").map_err(error_text)?;
            last_id = Some(id);
            let legacy_auth: Option<Value> = row.try_get("snmpV3Auth").map_err(error_text)?;
            let existing_username: Option<String> =
                row.try_get("snmpV3Username").map_err(error_text)?;
            let Some(legacy_auth) = legacy_auth else {
                continue;
            };

            if let Some(cols) =
                extract_legacy_snmp_v3_columns(&legacy_auth, existing_username.as_deref())
            {
                let res = sqlx::query(
                    r#"UPDATE "NetworkDevice"
                       SET "snmpV3Username" = $1,
                           "snmpV3SecurityLevel" = $2,
                           "snmpV3AuthProtocol" = $3,
                           "snmpV3AuthKey" = $4,
                           "snmpV3PrivProtocol" = $5,
                           "snmpV3PrivKey" = $6,
                           "snmpV3Auth" = NULL
                       WHERE "_id" = $7
                         AND "snmpV3Auth" = $8::jsonb
                         AND "snmpV3Username" IS NOT DISTINCT FROM $9"#,
                )
                .bind(&cols.username)
                .bind(&cols.security_level)
                .bind(&cols.auth_protocol)
                .bind(&cols.auth_key)
                .bind(&cols.priv_protocol)
                .bind(&cols.priv_key)
                .bind(id)
                .bind(&legacy_auth)
                .bind(&existing_username)
                .execute(pool)
                .await;
                match res {
                    Ok(done) => moved += done.rows_affected(),
                    Err(err) => {
                        let secrets: Vec<&str> = cols
                            .auth_key
                            .as_deref()
                            .into_iter()
                            .chain(cols.priv_key.as_deref())
                            .collect();
                        tracing::error!(
                            "MoveLegacySnmpV3AuthToColumns: failed moving NetworkDevice {id}: {}",
                            redact_error(&err, &secrets)
                        );
                    }
                }
            } else {
                let res = sqlx::query(
                    r#"UPDATE "NetworkDevice"
                       SET "snmpV3Auth" = NULL
                       WHERE "_id" = $1
                         AND "snmpV3Auth" = $2::jsonb
                         AND "snmpV3Username" IS NOT DISTINCT FROM $3"#,
                )
                .bind(id)
                .bind(&legacy_auth)
                .bind(&existing_username)
                .execute(pool)
                .await;
                match res {
                    Ok(done) => cleared_only += done.rows_affected(),
                    Err(err) => {
                        tracing::error!(
                            "MoveLegacySnmpV3AuthToColumns: failed clearing snmpV3Auth on NetworkDevice {id}: {err}"
                        );
                    }
                }
            }
        }

        if (page_len as i64) < SNMP_PAGE_SIZE {
            break;
        }
        after_id = last_id;
    }

    tracing::info!(
        "MoveLegacySnmpV3AuthToColumns: moved {moved} device(s), cleared {cleared_only} redundant legacy blob(s)."
    );
    Ok(())
}

// ============================================================================
// 22. HashPresentedKeysForLookup (#190)
// ============================================================================

#[derive(Debug, Clone, Copy)]
enum KeyNormalization {
    ObjectId,
    Plain,
}

#[derive(Debug, Clone, Copy)]
struct PresentedKeyTarget {
    table: &'static str,
    key_column: &'static str,
    hash_column: &'static str,
    normalization: KeyNormalization,
}

const PRESENTED_KEY_LOOKUP_TARGETS: &[PresentedKeyTarget] = &[
    PresentedKeyTarget {
        table: "TelemetryIngestionKey",
        key_column: "secretKey",
        hash_column: "secretKeyHash",
        normalization: KeyNormalization::ObjectId,
    },
    PresentedKeyTarget {
        table: "Monitor",
        key_column: "serverMonitorSecretKey",
        hash_column: "serverMonitorSecretKeyHash",
        normalization: KeyNormalization::ObjectId,
    },
    PresentedKeyTarget {
        table: "Monitor",
        key_column: "incomingRequestSecretKey",
        hash_column: "incomingRequestSecretKeyHash",
        normalization: KeyNormalization::ObjectId,
    },
    PresentedKeyTarget {
        table: "Monitor",
        key_column: "incomingEmailSecretKey",
        hash_column: "incomingEmailSecretKeyHash",
        normalization: KeyNormalization::ObjectId,
    },
    PresentedKeyTarget {
        table: "Workflow",
        key_column: "webhookSecretKey",
        hash_column: "webhookSecretKeyHash",
        normalization: KeyNormalization::Plain,
    },
    PresentedKeyTarget {
        table: "Workflow",
        key_column: "incomingEmailSecretKey",
        hash_column: "incomingEmailSecretKeyHash",
        normalization: KeyNormalization::ObjectId,
    },
];

fn normalize_presented_key(raw: &str, mode: KeyNormalization) -> Option<String> {
    if raw.is_empty() || raw.starts_with(ENCRYPTED_VALUE_PREFIX) {
        return None;
    }
    let normalized = match mode {
        KeyNormalization::ObjectId => raw.trim().to_ascii_lowercase(),
        KeyNormalization::Plain => raw.trim().to_string(),
    };
    if normalized.is_empty() {
        None
    } else {
        Some(normalized)
    }
}

/// `HashPresentedKeysForLookup`: populates the 6 lookup-hash columns for
/// plaintext presented keys (leaving the key columns untouched for rolling
/// upgrades; `PresentedKeys:ProtectAtRest` encrypts them 24h later).
pub async fn hash_presented_keys_for_lookup(
    pool: &PgPool,
    encryption_secret: &str,
) -> Result<(), String> {
    let encrypted_like = format!("{ENCRYPTED_VALUE_PREFIX}%");
    let mut written: u64 = 0;

    for target in PRESENTED_KEY_LOOKUP_TARGETS {
        let select_sql = format!(
            r#"SELECT "_id", "{}"
               FROM "{}"
               WHERE "_id" > $1
                 AND "{}" IS NOT NULL
                 AND "{}" <> ''
                 AND "{}" NOT LIKE $2
                 AND ("{}" IS NULL OR "{}" = '')
               ORDER BY "_id" ASC
               LIMIT $3"#,
            target.key_column,
            target.table,
            target.key_column,
            target.key_column,
            target.key_column,
            target.hash_column,
            target.hash_column,
        );
        let update_sql = format!(
            r#"UPDATE "{}"
               SET "{}" = $1
               WHERE "_id" = $2
                 AND ("{}" IS NULL OR "{}" = '')
                 AND encode(sha256(convert_to("{}", 'UTF8')), 'hex') = $3"#,
            target.table,
            target.hash_column,
            target.hash_column,
            target.hash_column,
            target.key_column,
        );

        let mut after_id = Uuid::nil();
        loop {
            let rows = match sqlx::query(sqlx::AssertSqlSafe(select_sql.as_str()))
                .bind(after_id)
                .bind(&encrypted_like)
                .bind(PAGE_SIZE)
                .fetch_all(pool)
                .await
            {
                Ok(rows) => rows,
                Err(err) => {
                    tracing::error!(
                        "HashPresentedKeysForLookup: failed reading {}.{}: {err}",
                        target.table,
                        target.key_column
                    );
                    break;
                }
            };

            let page_len = rows.len();
            let mut last_id = None;

            for row in rows {
                let id: Uuid = match row.try_get("_id") {
                    Ok(id) => id,
                    Err(err) => {
                        tracing::error!(
                            "HashPresentedKeysForLookup: failed decoding _id on {}: {err}",
                            target.table
                        );
                        continue;
                    }
                };
                last_id = Some(id);
                let raw: Option<String> = match row.try_get(target.key_column) {
                    Ok(v) => v,
                    Err(err) => {
                        tracing::error!(
                            "HashPresentedKeysForLookup: failed decoding {}.{} for {id}: {err}",
                            target.table,
                            target.key_column
                        );
                        continue;
                    }
                };
                let Some(raw) = raw else {
                    continue;
                };
                let Some(normalized) = normalize_presented_key(&raw, target.normalization) else {
                    continue;
                };
                let lookup_hash = legacy_hash_bare(&normalized, encryption_secret);
                let digest = sha256_hex(raw.as_bytes());
                match sqlx::query(sqlx::AssertSqlSafe(update_sql.as_str()))
                    .bind(&lookup_hash)
                    .bind(id)
                    .bind(&digest)
                    .execute(pool)
                    .await
                {
                    Ok(done) => written += done.rows_affected(),
                    Err(err) => {
                        tracing::error!(
                            "HashPresentedKeysForLookup: failed updating {}.{} for {id}: {}",
                            target.table,
                            target.hash_column,
                            redact_error(&err, &[&raw, &normalized])
                        );
                    }
                }
            }

            if (page_len as i64) < PAGE_SIZE {
                break;
            }
            if let Some(next) = last_id {
                after_id = next;
            } else {
                break;
            }
        }
    }

    tracing::info!("HashPresentedKeysForLookup: wrote {written} lookup hash(es).");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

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

    #[test]
    fn rewrite_feed_attachment_links_handles_served_unserved_and_idempotency() {
        let project = "11111111-1111-1111-1111-111111111111";
        let note = "22222222-2222-2222-2222-222222222222";
        let file = "33333333-3333-3333-3333-333333333333";

        let md = format!(
            "See [report.pdf](/api/incident-public-note/attachment/{note}/{file}) and [secret \\[1\\].log](</api/incident-episode-internal-note/attachment/{note}/{file}>)."
        );
        let (rewritten, count) = rewrite_old_feed_attachment_links(&md, project);
        assert_eq!(count, 2);
        assert_eq!(
            rewritten,
            format!(
                "See [report.pdf](/api/incident-public-note/attachment/{project}/{note}/{file}) and secret \\[1\\].log."
            )
        );

        let (second, count2) = rewrite_old_feed_attachment_links(&rewritten, project);
        assert_eq!(count2, 0);
        assert_eq!(second, rewritten);
    }

    #[test]
    fn approval_position_and_people_exclude_submitter_and_previous_approvers() {
        let submitter = Uuid::new_v4();
        let alice = Uuid::new_v4();
        let bob = Uuid::new_v4();
        let team = Uuid::new_v4();
        let step1_id = Uuid::new_v4();
        let step2_id = Uuid::new_v4();
        let now = Utc::now();

        let steps = vec![
            ApprovalStep {
                id: step2_id,
                order: 2,
                created_at: now,
                user_ids: vec![submitter, alice],
                team_ids: vec![team],
            },
            ApprovalStep {
                id: step1_id,
                order: 1,
                created_at: now,
                user_ids: vec![bob],
                team_ids: vec![],
            },
        ];

        let round = ApprovalRound {
            submitted_at: "2026-01-01T00:00:00.000Z".to_string(),
            submitted_by_user_id: Some(submitter),
            approvals: vec![(step1_id.to_string(), Some(bob))],
        };

        let result = compute_approval_position(&steps, &round);
        assert!(result.is_some());
        if let Some((pos, idx)) = result {
            assert_eq!(
                pos,
                ApprovalPosition {
                    step_id: step2_id,
                    is_final: true,
                    is_asked_again: false,
                }
            );

            let mut members = HashMap::new();
            members.insert(team, vec![bob, alice]);
            let people = collect_people_to_ask(&steps[idx], &round, &members);
            assert_eq!(people, vec![alice]);
        }
    }

    #[test]
    fn parse_plaintext_api_key_accepts_uuid_and_rejects_sha256() {
        let key = "ABCDEF01-2345-6789-ABCD-EF0123456789";
        assert_eq!(
            parse_plaintext_api_key(key),
            Some((
                "abcdef01-2345-6789-abcd-ef0123456789".to_string(),
                "6789".to_string()
            ))
        );
        let hash = legacy_hash_bare("abcdef01-2345-6789-abcd-ef0123456789", "secret");
        assert_eq!(parse_plaintext_api_key(&hash), None);
    }

    #[test]
    fn extract_legacy_snmp_v3_columns_respects_existing_username() {
        let legacy = json!({
            "username": "snmpuser",
            "securityLevel": "authPriv",
            "authProtocol": "SHA",
            "authKey": "secret-auth",
            "privProtocol": "AES",
            "privKey": ""
        });
        assert!(extract_legacy_snmp_v3_columns(&legacy, Some("already-set")).is_none());
        let extracted = extract_legacy_snmp_v3_columns(&legacy, Some("   "));
        assert_eq!(
            extracted,
            Some(LegacySnmpV3Columns {
                username: Some("snmpuser".to_string()),
                security_level: Some("authPriv".to_string()),
                auth_protocol: Some("SHA".to_string()),
                auth_key: Some("secret-auth".to_string()),
                priv_protocol: Some("AES".to_string()),
                priv_key: None,
            })
        );
    }

    #[test]
    fn normalize_presented_key_preserves_case_for_plain_and_skips_ciphertext() {
        assert_eq!(
            normalize_presented_key("  AbCdEf  ", KeyNormalization::ObjectId),
            Some("abcdef".to_string())
        );
        assert_eq!(
            normalize_presented_key("  AbCdEf  ", KeyNormalization::Plain),
            Some("AbCdEf".to_string())
        );
        assert_eq!(
            normalize_presented_key("U2FsdGVkX1abc123", KeyNormalization::Plain),
            None
        );
    }
}
