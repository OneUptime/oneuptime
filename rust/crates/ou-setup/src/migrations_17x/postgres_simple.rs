//! Rust ports of 11 self-contained PostgreSQL data migrations introduced in
//! OneUptime `17.x`:
//!
//! - `BackfillSecurityCaseNextStepCheckAt`
//! - `AddSecurityCaseStepRegressedNotificationSettingsForUsers`
//! - `AddSecurityCaseAiHandOffNotificationSettingsForUsers`
//! - `RequireTokenToAcknowledgeOnCallPages` (marker no-op)
//! - `RedactDataSecurityIssueExplanationLogs`
//! - `DeleteStatusPageResourcesThatShowNothing`
//! - `MetricScrubRulesMatchTheirPatternType`
//! - `MetricScrubRulesOfPhoneAndSsnMatchTheirPatternType`
//! - `BackfillIncidentCallTranscriptSignInAccount`
//! - `KeepManagedDeviceCheckInMonitorsOnAndroid`
//! - `RestoreContainerAppRequestMonitorTotals`

use crate::error_text;
use crate::migrations_18x::postgres_simple::migrate_metric_scrub_rules_for_patterns;
#[cfg(test)]
use crate::migrations_18x::postgres_simple::move_metric_filters_for_patterns;
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use serde_json::{Map, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

const PAGE_SIZE: i64 = 500;
const GRAY_500: &str = "#6b7280";
const MONITOR_FEED_UPDATED: &str = "MonitorUpdated";

// ============================================================================
// 1. BackfillSecurityCaseNextStepCheckAt (#10340)
// ============================================================================

const SCHEDULE_OPEN_CASES_SQL: &str = r#"UPDATE "SecurityCase"
SET "nextStepCheckAt" = now() + random() * interval '30 minutes'
WHERE "_id" = ANY($1::uuid[])
  AND "nextStepCheckAt" IS NULL
  AND "closedAt" IS NULL
  AND "deletedAt" IS NULL"#;

/// `BackfillSecurityCaseNextStepCheckAt` (`#10340`).
pub(crate) async fn backfill_security_case_next_step_check_at(pool: &PgPool) -> Result<(), String> {
    let mut last_id: Option<Uuid> = None;
    let mut scheduled: u64 = 0;
    let mut failed: usize = 0;

    loop {
        let ids: Vec<Uuid> = match last_id {
            Some(cursor) => sqlx::query_scalar(
                r#"SELECT "_id" FROM "SecurityCase"
                   WHERE "closedAt" IS NULL AND "deletedAt" IS NULL AND "_id" > $2
                   ORDER BY "_id" ASC LIMIT $1"#,
            )
            .bind(PAGE_SIZE)
            .bind(cursor)
            .fetch_all(pool)
            .await
            .map_err(error_text)?,
            None => sqlx::query_scalar(
                r#"SELECT "_id" FROM "SecurityCase"
                   WHERE "closedAt" IS NULL AND "deletedAt" IS NULL
                   ORDER BY "_id" ASC LIMIT $1"#,
            )
            .bind(PAGE_SIZE)
            .fetch_all(pool)
            .await
            .map_err(error_text)?,
        };

        if ids.is_empty() {
            break;
        }
        let page_len = ids.len();
        let next_cursor = ids.last().copied();

        match sqlx::query(SCHEDULE_OPEN_CASES_SQL)
            .bind(&ids)
            .execute(pool)
            .await
        {
            Ok(done) => scheduled += done.rows_affected(),
            Err(err) => {
                failed += page_len;
                tracing::error!(
                    "BackfillSecurityCaseNextStepCheckAt: failed to schedule page after {:?}: {err}",
                    last_id
                );
            }
        }

        if (page_len as i64) < PAGE_SIZE {
            break;
        }
        last_id = next_cursor;
    }

    tracing::info!(
        "BackfillSecurityCaseNextStepCheckAt: scheduled {scheduled} open case(s), {failed} failed."
    );
    Ok(())
}

// ============================================================================
// 2 & 3. Security case notification settings for existing project members
// ============================================================================

/// All 7 security-case notification event types seeded by
/// `UserNotificationSettingService.addSecurityCaseNotificationSettings`
/// (each with `alertByEmail = true`, `alertByPush = true`).
const SECURITY_CASE_NOTIFICATION_EVENT_TYPES: &[&str] = &[
    "Send notification when a security case opens or rises to my chosen priority",
    "Send notification when a security case is assigned to me or to a team I am on",
    "Send notification when a playbook step on a security case is waiting for my approval",
    "Send notification when a security case is about to miss, or misses, a response target",
    "Send notification when a task on a security case is assigned to me",
    "Send notification when a step of a security case I am on stops holding",
    "Send notification when OneUptime AI hands a security case to people",
];

/// `AddSecurityCaseStepRegressedNotificationSettingsForUsers` and
/// `AddSecurityCaseAiHandOffNotificationSettingsForUsers`.
pub(crate) async fn add_security_case_notification_settings_for_members(
    pool: &PgPool,
    migration_name: &str,
) -> Result<(), String> {
    let mut inserted: u64 = 0;

    for event_type in SECURITY_CASE_NOTIFICATION_EVENT_TYPES {
        let done = sqlx::query(
            r#"INSERT INTO "UserNotificationSetting" (
                   "version", "projectId", "userId", "eventType",
                   "alertByEmail", "alertByPush", "createdByActorType"
               )
               SELECT 1, m."projectId", m."userId", $1, true, true, 'System'
               FROM (
                   SELECT DISTINCT tm."projectId", tm."userId"
                   FROM "TeamMember" tm
                   INNER JOIN "Project" p ON p."_id" = tm."projectId" AND p."deletedAt" IS NULL
                   WHERE tm."hasAcceptedInvitation" = true
                     AND tm."deletedAt" IS NULL
                     AND tm."userId" IS NOT NULL
               ) m
               WHERE NOT EXISTS (
                   SELECT 1
                   FROM "UserNotificationSetting" existing
                   WHERE existing."projectId" = m."projectId"
                     AND existing."userId" = m."userId"
                     AND existing."eventType" = $1
                     AND existing."deletedAt" IS NULL
               )"#,
        )
        .bind(*event_type)
        .execute(pool)
        .await
        .map_err(error_text)?;
        inserted += done.rows_affected();
    }

    tracing::info!(
        "{migration_name}: inserted {inserted} missing security case notification setting row(s)."
    );
    Ok(())
}

// ============================================================================
// 4. RequireTokenToAcknowledgeOnCallPages (marker no-op)
// ============================================================================

/// `RequireTokenToAcknowledgeOnCallPages`: pure marker migration whose
/// `DataMigrations` row records when the server started requiring tokens.
pub(crate) fn require_token_to_acknowledge_on_call_pages() -> Result<(), String> {
    Ok(())
}

// ============================================================================
// 5. RedactDataSecurityIssueExplanationLogs (#10361)
// ============================================================================

const LLM_FEATURE_DATA_SECURITY_EXPLANATION: &str = "DataSecurityIssueExplanation";
const LLM_PREVIEW_NOT_KEPT: &str = "[Redacted — this content is private to the requesting user]";
const LLM_ERROR_STATUS: &str = "Error";
const LLM_ERROR_WITHOUT_DETAILS: &str = "The LLM provider request failed. Review the provider under Project Settings → AI → LLM Providers, then try again.";

/// `RedactDataSecurityIssueExplanationLogs` (`#10361`).
pub(crate) async fn redact_data_security_issue_explanation_logs(
    pool: &PgPool,
) -> Result<(), String> {
    let mut after_id: Option<Uuid> = None;
    let mut written: u64 = 0;

    loop {
        let ids: Vec<Uuid> = match after_id {
            Some(cursor) => sqlx::query_scalar(
                r#"SELECT "_id" FROM "LlmLog"
                   WHERE "feature" = $1
                     AND (
                         ("requestPrompt" IS NOT NULL AND "requestPrompt" <> $2)
                         OR ("responsePreview" IS NOT NULL AND "responsePreview" <> $2)
                         OR ("status" = $3 AND "statusMessage" IS DISTINCT FROM $4)
                     )
                     AND "_id" > $5
                   ORDER BY "_id" ASC
                   LIMIT 500"#,
            )
            .bind(LLM_FEATURE_DATA_SECURITY_EXPLANATION)
            .bind(LLM_PREVIEW_NOT_KEPT)
            .bind(LLM_ERROR_STATUS)
            .bind(LLM_ERROR_WITHOUT_DETAILS)
            .bind(cursor)
            .fetch_all(pool)
            .await
            .map_err(error_text)?,
            None => sqlx::query_scalar(
                r#"SELECT "_id" FROM "LlmLog"
                   WHERE "feature" = $1
                     AND (
                         ("requestPrompt" IS NOT NULL AND "requestPrompt" <> $2)
                         OR ("responsePreview" IS NOT NULL AND "responsePreview" <> $2)
                         OR ("status" = $3 AND "statusMessage" IS DISTINCT FROM $4)
                     )
                   ORDER BY "_id" ASC
                   LIMIT 500"#,
            )
            .bind(LLM_FEATURE_DATA_SECURITY_EXPLANATION)
            .bind(LLM_PREVIEW_NOT_KEPT)
            .bind(LLM_ERROR_STATUS)
            .bind(LLM_ERROR_WITHOUT_DETAILS)
            .fetch_all(pool)
            .await
            .map_err(error_text)?,
        };

        if !ids.is_empty() {
            let done = sqlx::query(
                r#"UPDATE "LlmLog"
                   SET "requestPrompt" = CASE WHEN "requestPrompt" IS NULL THEN NULL ELSE $2 END,
                       "responsePreview" = CASE WHEN "responsePreview" IS NULL THEN NULL ELSE $2 END,
                       "statusMessage" = CASE WHEN "status" = $3 THEN $4 ELSE "statusMessage" END
                   WHERE "_id" = ANY($5::uuid[])
                     AND "feature" = $1
                     AND (
                         ("requestPrompt" IS NOT NULL AND "requestPrompt" <> $2)
                         OR ("responsePreview" IS NOT NULL AND "responsePreview" <> $2)
                         OR ("status" = $3 AND "statusMessage" IS DISTINCT FROM $4)
                     )"#,
            )
            .bind(LLM_FEATURE_DATA_SECURITY_EXPLANATION)
            .bind(LLM_PREVIEW_NOT_KEPT)
            .bind(LLM_ERROR_STATUS)
            .bind(LLM_ERROR_WITHOUT_DETAILS)
            .bind(&ids)
            .execute(pool)
            .await
            .map_err(error_text)?;
            written += done.rows_affected();
        }

        if (ids.len() as i64) < PAGE_SIZE {
            break;
        }
        after_id = ids.last().copied();
    }

    tracing::info!(
        "RedactDataSecurityIssueExplanationLogs: redacted {written} Data Security explanation AI log row(s)."
    );
    Ok(())
}

// ============================================================================
// 6. DeleteStatusPageResourcesThatShowNothing
// ============================================================================

/// `DeleteStatusPageResourcesThatShowNothing`.
pub(crate) async fn delete_status_page_resources_that_show_nothing(
    pool: &PgPool,
) -> Result<(), String> {
    let done = sqlx::query(
        r#"DELETE FROM "StatusPageResource"
           WHERE "monitorId" IS NULL AND "monitorGroupId" IS NULL"#,
    )
    .execute(pool)
    .await
    .map_err(error_text)?;

    tracing::info!(
        "DeleteStatusPageResourcesThatShowNothing: deleted {} empty status page resource row(s).",
        done.rows_affected()
    );
    Ok(())
}

// ============================================================================
// 7 & 8. MetricScrubRulesMatchTheirPatternType (#10934) and
//        MetricScrubRulesOfPhoneAndSsnMatchTheirPatternType (#11112)
// ============================================================================

const FROZEN_IP_EMAIL_CARD_PATTERNS: &[(&str, &str)] = &[
    (
        r"(?<![0-9.])(?:25[0-5]|2[0-4][0-9]|1[0-9]{2}|[1-9]?[0-9])(?:\.(?:25[0-5]|2[0-4][0-9]|1[0-9]{2}|[1-9]?[0-9])){3}(?![0-9]|\.[0-9])",
        "ipAddress",
    ),
    (
        r"(?<![A-Za-z0-9._%+-])[A-Za-z0-9._%+-]{1,64}@[A-Za-z0-9.-]{1,253}\.[A-Za-z]{2,24}(?![A-Za-z0-9-])",
        "email",
    ),
    (r"(?<![0-9])[0-9]{12,19}(?![0-9])", "creditCard"),
];

const FROZEN_PHONE_AND_SSN_PATTERNS: &[(&str, &str)] = &[
    (
        r"(?:(?<![A-Za-z0-9+])\+[1-9][0-9 ().-]{6,22}[0-9](?![0-9]))|(?:(?<![A-Za-z0-9])(?:\([2-9][0-9]{2}\)[ ]?|[2-9][0-9]{2}[-.])[2-9][0-9]{2}[-.][0-9]{4}(?![0-9]))|(?:(?<![A-Za-z0-9+])07[0-9]{3}[ ]?[0-9]{3}[ ]?[0-9]{3}(?![0-9]))",
        "phoneNumber",
    ),
    (
        "(?:(?<![A-Za-z0-9+])\\+[1-9][0-9 \u{00A0}().-]{6,22}[0-9](?![0-9]))|(?:(?<![A-Za-z0-9])(?:\\([2-9][0-9]{2}\\)[ ]?|[2-9][0-9]{2}[-.])[2-9][0-9]{2}[-.][0-9]{4}(?![0-9]))|(?:(?<![A-Za-z0-9+])07[0-9]{3}[ ]?[0-9]{3}[ ]?[0-9]{3}(?![0-9]))",
        "phoneNumber",
    ),
    (
        r"(?<![A-Za-z0-9]|[0-9][-. ])[0-9]{3}(?:-[0-9]{2}-|\.[0-9]{2}\.| [0-9]{2} )[0-9]{4}(?![A-Za-z0-9]|[-. ][0-9])",
        "ssn",
    ),
];

/// `MetricScrubRulesMatchTheirPatternType` (`#10934`).
pub(crate) async fn metric_scrub_rules_match_their_pattern_type(
    pool: &PgPool,
) -> Result<(), String> {
    let (moved, failed) = migrate_metric_scrub_rules_for_patterns(
        pool,
        "MetricScrubRulesMatchTheirPatternType",
        FROZEN_IP_EMAIL_CARD_PATTERNS,
    )
    .await?;
    tracing::info!(
        "MetricScrubRulesMatchTheirPatternType: moved {moved} metric rule(s) ({failed} failed)."
    );
    Ok(())
}

/// `MetricScrubRulesOfPhoneAndSsnMatchTheirPatternType` (`#11112`).
pub(crate) async fn metric_scrub_rules_of_phone_and_ssn_match_their_pattern_type(
    pool: &PgPool,
) -> Result<(), String> {
    let (moved, failed) = migrate_metric_scrub_rules_for_patterns(
        pool,
        "MetricScrubRulesOfPhoneAndSsnMatchTheirPatternType",
        FROZEN_PHONE_AND_SSN_PATTERNS,
    )
    .await?;
    tracing::info!(
        "MetricScrubRulesOfPhoneAndSsnMatchTheirPatternType: moved {moved} metric rule(s) ({failed} failed)."
    );
    Ok(())
}

// ============================================================================
// 9. BackfillIncidentCallTranscriptSignInAccount (#9289)
// ============================================================================

const REMOVED_SIGN_IN_ACCOUNT_PREFIX: &str = "removed-sign-in:";
const ZOOM_SIGN_IN_REMOVED_MESSAGE: &str = "OneUptime was removed from the Zoom account this connection signed in with, so its sign-in was deleted. Reconnect Zoom in Project Settings > Workspace > Video Calls to start calls again.";

/// `BackfillIncidentCallTranscriptSignInAccount` (`#9289`).
pub(crate) async fn backfill_incident_call_transcript_sign_in_account(
    pool: &PgPool,
) -> Result<(), String> {
    let named: i64 = sqlx::query_scalar(
        r#"WITH "named" AS (
             UPDATE "IncidentVideoCall" AS "call"
             SET "transcriptSignInAccountId" = "connection"."connectedAccountId",
                 "version" = "call"."version" + 1,
                 "updatedAt" = now()
             FROM "VideoCallConnection" AS "connection"
             WHERE "call"."videoCallConnectionId" = "connection"."_id"
               AND "connection"."authMethod" = $1
               AND "connection"."connectedAccountId" IS NOT NULL
               AND "call"."transcriptSource" = $2
               AND "call"."transcriptSignInAccountId" IS NULL
               AND "call"."deletedAt" IS NULL
             RETURNING "call"."_id"
           )
           SELECT COUNT(*)::bigint FROM "named""#,
    )
    .bind("OAuth")
    .bind("Provider")
    .fetch_one(pool)
    .await
    .map_err(error_text)?;

    let marked: i64 = sqlx::query_scalar(
        r#"WITH "marked" AS (
             UPDATE "IncidentVideoCall" AS "call"
             SET "transcriptSignInAccountId" = $1 || "connection"."_id"::text,
                 "transcriptSignInRemovedAt" = now(),
                 "version" = "call"."version" + 1,
                 "updatedAt" = now()
             FROM "VideoCallConnection" AS "connection"
             WHERE "call"."videoCallConnectionId" = "connection"."_id"
               AND "connection"."provider" = $2
               AND "connection"."authMethod" = $3
               AND "connection"."connectedAccountId" IS NULL
               AND "connection"."lastError" = $4
               AND "call"."transcriptSource" = $5
               AND "call"."transcriptSignInAccountId" IS NULL
               AND "call"."deletedAt" IS NULL
             RETURNING "call"."_id"
           )
           SELECT COUNT(*)::bigint FROM "marked""#,
    )
    .bind(REMOVED_SIGN_IN_ACCOUNT_PREFIX)
    .bind("Zoom")
    .bind("OAuth")
    .bind(ZOOM_SIGN_IN_REMOVED_MESSAGE)
    .bind("Provider")
    .fetch_one(pool)
    .await
    .map_err(error_text)?;

    tracing::info!(
        "BackfillIncidentCallTranscriptSignInAccount: {named} transcript(s) named after sign-in, {marked} marked for deletion."
    );
    Ok(())
}

// ============================================================================
// 10. KeepManagedDeviceCheckInMonitorsOnAndroid (#9837)
// ============================================================================

const MANAGED_DEVICE_CHECK_IN_AGE_METRIC: &str = "oneuptime.managed_device.check_in.age";
const MANAGED_DEVICE_CONNECTION_ID_ATTR: &str = "oneuptime.managed_device.connection.id";
const MANAGED_DEVICE_PLATFORM_ATTR: &str = "oneuptime.managed_device.platform";
const NAMES_CHECK_IN_METRIC_LIKE: &str = r#"%"oneuptime.managed_device.check_in.age"%"#;

const MANAGED_DEVICE_FEED_MARKDOWN: &str = "📱 **This monitor now reads its connection's Android devices.**\n\nThe connection imports its Apple devices too since this release, and an Apple device checks in hours apart, when Apple's push service wakes it. This monitor reads the devices it read before, so it alerts as it did; the connection's **Set up alerts** offers its Apple devices a monitor of their own. Its criteria are unchanged.";

pub(crate) fn stored_metric_monitors_mut(
    monitor_steps: &mut Value,
) -> Vec<&mut Map<String, Value>> {
    let mut out = Vec::new();
    let Some(steps) = monitor_steps
        .as_object_mut()
        .and_then(|o| o.get_mut("value"))
        .and_then(Value::as_object_mut)
        .and_then(|v| v.get_mut("monitorStepsInstanceArray"))
        .and_then(Value::as_array_mut)
    else {
        return out;
    };
    for step in steps {
        if let Some(mm) = step
            .as_object_mut()
            .and_then(|o| o.get_mut("value"))
            .and_then(Value::as_object_mut)
            .and_then(|v| v.get_mut("metricMonitor"))
            .and_then(Value::as_object_mut)
        {
            out.push(mm);
        }
    }
    out
}

/// Pins every `oneuptime.managed_device.check_in.age` query that names a
/// connection and no platform to `"android"`. Returns how many queries changed.
pub(crate) fn pin_check_in_queries_to_android(monitor_steps: &mut Value) -> usize {
    let mut pinned = 0usize;
    for mm in stored_metric_monitors_mut(monitor_steps) {
        let Some(query_configs) = mm
            .get_mut("metricViewConfig")
            .and_then(Value::as_object_mut)
            .and_then(|v| v.get_mut("queryConfigs"))
            .and_then(Value::as_array_mut)
        else {
            continue;
        };
        for query in query_configs {
            let Some(filter_data) = query
                .as_object_mut()
                .and_then(|q| q.get_mut("metricQueryData"))
                .and_then(Value::as_object_mut)
                .and_then(|mqd| mqd.get_mut("filterData"))
                .and_then(Value::as_object_mut)
            else {
                continue;
            };
            if filter_data.get("metricName").and_then(Value::as_str)
                != Some(MANAGED_DEVICE_CHECK_IN_AGE_METRIC)
            {
                continue;
            }
            let Some(attrs) = filter_data
                .get_mut("attributes")
                .and_then(Value::as_object_mut)
            else {
                continue;
            };
            let has_conn = attrs
                .get(MANAGED_DEVICE_CONNECTION_ID_ATTR)
                .is_some_and(|v| {
                    !v.is_null()
                        && !matches!(v, Value::String(s) if s.is_empty())
                        && v != &Value::Bool(false)
                });
            if !has_conn || attrs.contains_key(MANAGED_DEVICE_PLATFORM_ATTR) {
                continue;
            }
            attrs.insert(
                MANAGED_DEVICE_PLATFORM_ATTR.to_string(),
                Value::String("android".to_string()),
            );
            pinned += 1;
        }
    }
    pinned
}

/// `KeepManagedDeviceCheckInMonitorsOnAndroid` (`#9837`).
pub(crate) async fn keep_managed_device_check_in_monitors_on_android(
    pool: &PgPool,
) -> Result<(), String> {
    let mut last_id: Option<Uuid> = None;
    let mut pinned_monitors: usize = 0;
    let mut failed: usize = 0;

    loop {
        let rows = match last_id {
            Some(cursor) => sqlx::query(
                r#"SELECT "_id", "projectId", "monitorSteps"
                   FROM "Monitor"
                   WHERE "monitorSteps" IS NOT NULL
                     AND "monitorType" = 'Metrics'
                     AND "monitorSteps"::text LIKE $2
                     AND "_id" > $3
                   ORDER BY "_id" ASC LIMIT $1"#,
            )
            .bind(PAGE_SIZE)
            .bind(NAMES_CHECK_IN_METRIC_LIKE)
            .bind(cursor)
            .fetch_all(pool)
            .await
            .map_err(error_text)?,
            None => sqlx::query(
                r#"SELECT "_id", "projectId", "monitorSteps"
                   FROM "Monitor"
                   WHERE "monitorSteps" IS NOT NULL
                     AND "monitorType" = 'Metrics'
                     AND "monitorSteps"::text LIKE $2
                   ORDER BY "_id" ASC LIMIT $1"#,
            )
            .bind(PAGE_SIZE)
            .bind(NAMES_CHECK_IN_METRIC_LIKE)
            .fetch_all(pool)
            .await
            .map_err(error_text)?,
        };

        let page_len = rows.len();
        let mut page_last = None;

        for row in rows {
            let id: Uuid = row.try_get("_id").map_err(error_text)?;
            page_last = Some(id);
            let project_id: Option<Uuid> = row.try_get("projectId").map_err(error_text)?;
            let stored: Option<Value> = row.try_get("monitorSteps").map_err(error_text)?;
            let (Some(project_id), Some(before)) = (project_id, stored) else {
                continue;
            };

            let mut updated = before.clone();
            if pin_check_in_queries_to_android(&mut updated) == 0 {
                continue;
            }

            match sqlx::query(
                r#"UPDATE "Monitor" SET "monitorSteps" = $1::jsonb
                   WHERE "_id" = $2 AND "monitorSteps" = $3::jsonb"#,
            )
            .bind(&updated)
            .bind(id)
            .bind(&before)
            .execute(pool)
            .await
            {
                Ok(done) => {
                    if done.rows_affected() == 0 {
                        continue;
                    }
                    pinned_monitors += 1;
                    if let Err(err) =
                        insert_monitor_feed(pool, project_id, id, MANAGED_DEVICE_FEED_MARKDOWN)
                            .await
                    {
                        tracing::error!(
                            "KeepManagedDeviceCheckInMonitorsOnAndroid: could not tell monitor {id}'s feed: {err}"
                        );
                    }
                }
                Err(err) => {
                    failed += 1;
                    tracing::error!(
                        "KeepManagedDeviceCheckInMonitorsOnAndroid: could not update monitor {id}: {err}"
                    );
                }
            }
        }

        if (page_len as i64) < PAGE_SIZE {
            break;
        }
        last_id = page_last;
    }

    tracing::info!(
        "KeepManagedDeviceCheckInMonitorsOnAndroid: {pinned_monitors} monitor(s) pinned to Android ({failed} failed)."
    );
    Ok(())
}

// ============================================================================
// 11. RestoreContainerAppRequestMonitorTotals (#10837)
// ============================================================================

const AZURE_RESOURCE_ID_ATTR: &str = "azuremonitor.resource_id";
const NAMES_AZURE_RESOURCE_LIKE: &str = r#"%"azuremonitor.resource_id"%"#;
const CONTAINER_APP_ARM_TYPE: &str = "microsoft.app/containerapps";
const CONTAINER_APP_SUMMED_METRICS: &[&str] = &["azure_requests_total", "azure_requests_count"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RestoredContainerAppMetric {
    pub resource_name: String,
    pub metric_name: String,
}

fn parse_azure_container_app_name(resource_id: &str) -> Option<String> {
    let segments: Vec<&str> = resource_id
        .trim()
        .split('/')
        .filter(|s| !s.is_empty())
        .collect();
    if segments.len() < 2
        || !segments[0].eq_ignore_ascii_case("subscriptions")
        || segments[1].is_empty()
    {
        return None;
    }
    let providers_idx = segments
        .iter()
        .enumerate()
        .skip(2)
        .filter(|(_, s)| s.eq_ignore_ascii_case("providers"))
        .map(|(i, _)| i)
        .next_back()?;
    let namespace = *segments.get(providers_idx + 1)?;
    let rest = &segments[providers_idx + 2..];
    if namespace.is_empty() || rest.len() < 2 || !rest.len().is_multiple_of(2) {
        return None;
    }
    let mut types = Vec::with_capacity(rest.len() / 2);
    let mut names = Vec::with_capacity(rest.len() / 2);
    for [kind, name] in rest.as_chunks::<2>().0 {
        types.push(*kind);
        names.push(*name);
    }
    let full_type = format!("{namespace}/{}", types.join("/")).to_ascii_lowercase();
    if full_type != CONTAINER_APP_ARM_TYPE {
        return None;
    }
    Some(names.join("/"))
}

/// Whether a stored `metricMonitor` reads in 1-minute buckets (`<= 3 hours`,
/// and not `aggregatesWholeWindow: true`).
pub(crate) fn is_minute_read_interval(metric_monitor: &Map<String, Value>) -> bool {
    if metric_monitor
        .get("aggregatesWholeWindow")
        .and_then(Value::as_bool)
        == Some(true)
    {
        return false;
    }
    let Some(rolling) = metric_monitor
        .get("rollingTime")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
    else {
        // Default RollingTime is Past1Minute / Past1Hour — both use 1-minute buckets.
        return true;
    };

    if matches!(
        rolling.as_str(),
        "past 1 minute"
            | "past 5 minutes"
            | "past 10 minutes"
            | "past 15 minutes"
            | "past 30 minutes"
            | "past 1 hour"
            | "past 2 hours"
            | "past 3 hours"
            | "1 minute"
            | "5 minutes"
            | "10 minutes"
            | "15 minutes"
            | "30 minutes"
            | "1 hour"
            | "2 hours"
            | "3 hours"
    ) {
        return true;
    }

    // Parse generic "<past> <N> <unit>" durations (<= 180 minutes uses 1-minute buckets).
    let stripped = rolling.strip_prefix("past ").unwrap_or(rolling.as_str());
    let mut parts = stripped.split_whitespace();
    if let (Some(num_str), Some(unit)) = (parts.next(), parts.next()) {
        if let Ok(n) = num_str.parse::<u64>() {
            let mins = match unit {
                "minute" | "minutes" | "min" | "mins" | "m" => Some(n),
                "hour" | "hours" | "hr" | "hrs" | "h" => Some(n.saturating_mul(60)),
                "day" | "days" | "d" => Some(n.saturating_mul(1440)),
                _ => None,
            };
            if let Some(m) = mins {
                return m <= 180;
            }
        }
    }

    false
}

/// Restores `Avg`/unset Container App `Requests` queries on 1-minute metric
/// steps to `"Sum"`. Returns every restored `(resource_name, metric_name)`.
pub(crate) fn restore_container_app_request_totals(
    monitor_steps: &mut Value,
) -> Vec<RestoredContainerAppMetric> {
    let mut restored = Vec::new();
    for mm in stored_metric_monitors_mut(monitor_steps) {
        if !is_minute_read_interval(mm) {
            continue;
        }
        let Some(query_configs) = mm
            .get_mut("metricViewConfig")
            .and_then(Value::as_object_mut)
            .and_then(|v| v.get_mut("queryConfigs"))
            .and_then(Value::as_array_mut)
        else {
            continue;
        };
        for query in query_configs {
            let Some(filter_data) = query
                .as_object_mut()
                .and_then(|q| q.get_mut("metricQueryData"))
                .and_then(Value::as_object_mut)
                .and_then(|mqd| mqd.get_mut("filterData"))
                .and_then(Value::as_object_mut)
            else {
                continue;
            };
            let is_average = match filter_data.get("aggegationType") {
                None | Some(Value::Null) => true,
                Some(Value::String(s)) if s.is_empty() || s == "Avg" => true,
                _ => false,
            };
            if !is_average {
                continue;
            }
            let Some(metric_name) = filter_data
                .get("metricName")
                .and_then(Value::as_str)
                .map(str::to_string)
            else {
                continue;
            };
            if !CONTAINER_APP_SUMMED_METRICS
                .contains(&metric_name.trim().to_ascii_lowercase().as_str())
            {
                continue;
            }
            let Some(resource_id) = filter_data
                .get("attributes")
                .and_then(Value::as_object)
                .and_then(|a| a.get(AZURE_RESOURCE_ID_ATTR))
                .and_then(Value::as_str)
            else {
                continue;
            };
            let Some(resource_name) = parse_azure_container_app_name(resource_id) else {
                continue;
            };
            filter_data.insert(
                "aggegationType".to_string(),
                Value::String("Sum".to_string()),
            );
            restored.push(RestoredContainerAppMetric {
                resource_name,
                metric_name,
            });
        }
    }
    restored
}

pub(crate) fn container_app_feed_markdown(restored: &[RestoredContainerAppMetric]) -> String {
    let mut grouped: Vec<(String, Vec<String>)> = Vec::new();
    for item in restored {
        if let Some((_, metrics)) = grouped
            .iter_mut()
            .find(|(name, _)| *name == item.resource_name)
        {
            if !metrics.contains(&item.metric_name) {
                metrics.push(item.metric_name.clone());
            }
        } else {
            grouped.push((item.resource_name.clone(), vec![item.metric_name.clone()]));
        }
    }

    let lines: Vec<MarkdownText> = grouped
        .iter()
        .map(|(name, metrics)| {
            let codes: Vec<MarkdownText> = metrics
                .iter()
                .map(|m| FeedMarkdown::code(m))
                .collect();
            let code_args: Vec<MarkdownArg<'_>> =
                codes.iter().map(MarkdownArg::Markdown).collect();
            let list = if code_args.len() < 2 {
                FeedMarkdown::join(&code_args, ", ")
            } else {
                let head = FeedMarkdown::join(&code_args[..code_args.len() - 1], ", ");
                let tail = &codes[codes.len() - 1];
                FeedMarkdown::builder()
                    .markdown(&head)
                    .lit(" and ")
                    .markdown(tail)
                    .build()
            };
            FeedMarkdown::builder()
                .lit("Azure reports the requests of the Container App **")
                .text(name)
                .lit("** once per status code category, so their **Avg** is the average status code category. This monitor now reads ")
                .markdown(&list)
                .lit(" with **Sum**, which adds them up, as the Container App's **Metrics** tab does.")
                .build()
        })
        .collect();
    let line_args: Vec<MarkdownArg<'_>> = lines.iter().map(MarkdownArg::Markdown).collect();
    let body = FeedMarkdown::join(&line_args, "\n\n");

    let heading = if grouped.len() > 1 {
        "each Container App's total requests"
    } else {
        "the Container App's total requests"
    };

    FeedMarkdown::builder()
        .lit("📊 **This monitor now reads ")
        .lit(heading)
        .lit(".**\n\n")
        .markdown(&body)
        .lit("\n\nIts criteria are unchanged.")
        .build()
        .into_string()
}

pub(crate) async fn insert_monitor_feed(
    pool: &PgPool,
    project_id: Uuid,
    monitor_id: Uuid,
    markdown: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO "MonitorFeed"
               ("_id", "version", "projectId", "monitorId",
                "monitorFeedEventType", "displayColor",
                "feedInfoInMarkdown", "postedAt", "createdByActorType")
           VALUES ($1, 1, $2, $3, $4, $5, $6, now(), 'System')"#,
    )
    .bind(Uuid::now_v7())
    .bind(project_id)
    .bind(monitor_id)
    .bind(MONITOR_FEED_UPDATED)
    .bind(GRAY_500)
    .bind(markdown)
    .execute(pool)
    .await?;
    Ok(())
}

/// `RestoreContainerAppRequestMonitorTotals` (`#10837`).
pub(crate) async fn restore_container_app_request_monitor_totals(
    pool: &PgPool,
) -> Result<(), String> {
    let mut last_id: Option<Uuid> = None;
    let mut moved: usize = 0;
    let mut failed: usize = 0;

    loop {
        let rows = match last_id {
            Some(cursor) => sqlx::query(
                r#"SELECT "_id", "projectId", "monitorSteps"
                   FROM "Monitor"
                   WHERE "monitorSteps" IS NOT NULL
                     AND "monitorType" = 'Metrics'
                     AND "monitorSteps"::text LIKE $2
                     AND "_id" > $3
                   ORDER BY "_id" ASC LIMIT $1"#,
            )
            .bind(PAGE_SIZE)
            .bind(NAMES_AZURE_RESOURCE_LIKE)
            .bind(cursor)
            .fetch_all(pool)
            .await
            .map_err(error_text)?,
            None => sqlx::query(
                r#"SELECT "_id", "projectId", "monitorSteps"
                   FROM "Monitor"
                   WHERE "monitorSteps" IS NOT NULL
                     AND "monitorType" = 'Metrics'
                     AND "monitorSteps"::text LIKE $2
                   ORDER BY "_id" ASC LIMIT $1"#,
            )
            .bind(PAGE_SIZE)
            .bind(NAMES_AZURE_RESOURCE_LIKE)
            .fetch_all(pool)
            .await
            .map_err(error_text)?,
        };

        let page_len = rows.len();
        let mut page_last = None;

        for row in rows {
            let id: Uuid = row.try_get("_id").map_err(error_text)?;
            page_last = Some(id);
            let project_id: Option<Uuid> = row.try_get("projectId").map_err(error_text)?;
            let stored: Option<Value> = row.try_get("monitorSteps").map_err(error_text)?;
            let (Some(project_id), Some(before)) = (project_id, stored) else {
                continue;
            };

            let mut updated = before.clone();
            let restored = restore_container_app_request_totals(&mut updated);
            if restored.is_empty() {
                continue;
            }

            match sqlx::query(
                r#"UPDATE "Monitor" SET "monitorSteps" = $1::jsonb
                   WHERE "_id" = $2 AND "monitorSteps" = $3::jsonb"#,
            )
            .bind(&updated)
            .bind(id)
            .bind(&before)
            .execute(pool)
            .await
            {
                Ok(done) => {
                    if done.rows_affected() == 0 {
                        continue;
                    }
                    moved += 1;
                    let markdown = container_app_feed_markdown(&restored);
                    if let Err(err) = insert_monitor_feed(pool, project_id, id, &markdown).await {
                        tracing::error!(
                            "RestoreContainerAppRequestMonitorTotals: could not tell monitor {id}'s feed: {err}"
                        );
                    }
                }
                Err(err) => {
                    failed += 1;
                    tracing::error!(
                        "RestoreContainerAppRequestMonitorTotals: could not update monitor {id}: {err}"
                    );
                }
            }
        }

        if (page_len as i64) < PAGE_SIZE {
            break;
        }
        last_id = page_last;
    }

    tracing::info!(
        "RestoreContainerAppRequestMonitorTotals: {moved} monitor(s) moved to Sum ({failed} failed)."
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn pins_check_in_queries_with_connection_and_no_platform() {
        let mut steps = json!({
            "_type": "MonitorSteps",
            "value": {
                "monitorStepsInstanceArray": [
                    {
                        "_type": "MonitorStep",
                        "value": {
                            "metricMonitor": {
                                "metricViewConfig": {
                                    "queryConfigs": [
                                        {
                                            "metricQueryData": {
                                                "filterData": {
                                                    "metricName": "oneuptime.managed_device.check_in.age",
                                                    "attributes": {
                                                        "oneuptime.managed_device.connection.id": "conn-1"
                                                    }
                                                }
                                            }
                                        },
                                        {
                                            "metricQueryData": {
                                                "filterData": {
                                                    "metricName": "oneuptime.managed_device.check_in.age",
                                                    "attributes": {
                                                        "oneuptime.managed_device.connection.id": "conn-1",
                                                        "oneuptime.managed_device.platform": "ios"
                                                    }
                                                }
                                            }
                                        }
                                    ]
                                }
                            }
                        }
                    }
                ]
            }
        });

        assert_eq!(pin_check_in_queries_to_android(&mut steps), 1);
        assert_eq!(
            steps["value"]["monitorStepsInstanceArray"][0]["value"]["metricMonitor"]
                ["metricViewConfig"]["queryConfigs"][0]["metricQueryData"]["filterData"]
                ["attributes"]["oneuptime.managed_device.platform"],
            "android"
        );
        assert_eq!(
            steps["value"]["monitorStepsInstanceArray"][0]["value"]["metricMonitor"]
                ["metricViewConfig"]["queryConfigs"][1]["metricQueryData"]["filterData"]
                ["attributes"]["oneuptime.managed_device.platform"],
            "ios"
        );
        // Second run is a no-op.
        assert_eq!(pin_check_in_queries_to_android(&mut steps), 0);
    }

    #[test]
    fn restores_container_app_requests_only_on_minute_steps() {
        let mut steps = json!({
            "_type": "MonitorSteps",
            "value": {
                "monitorStepsInstanceArray": [
                    {
                        "_type": "MonitorStep",
                        "value": {
                            "metricMonitor": {
                                "rollingTime": "Past 1 Hour",
                                "metricViewConfig": {
                                    "queryConfigs": [
                                        {
                                            "metricQueryData": {
                                                "filterData": {
                                                    "metricName": "azure_requests_total",
                                                    "aggegationType": "Avg",
                                                    "attributes": {
                                                        "azuremonitor.resource_id": "/subscriptions/sub-1/resourceGroups/rg/providers/Microsoft.App/containerApps/api-app"
                                                    }
                                                }
                                            }
                                        }
                                    ]
                                }
                            }
                        }
                    },
                    {
                        "_type": "MonitorStep",
                        "value": {
                            "metricMonitor": {
                                "rollingTime": "Past 6 Hours",
                                "metricViewConfig": {
                                    "queryConfigs": [
                                        {
                                            "metricQueryData": {
                                                "filterData": {
                                                    "metricName": "azure_requests_total",
                                                    "aggegationType": "Avg",
                                                    "attributes": {
                                                        "azuremonitor.resource_id": "/subscriptions/sub-1/resourceGroups/rg/providers/Microsoft.App/containerApps/api-app"
                                                    }
                                                }
                                            }
                                        }
                                    ]
                                }
                            }
                        }
                    }
                ]
            }
        });

        let restored = restore_container_app_request_totals(&mut steps);
        assert_eq!(
            restored,
            vec![RestoredContainerAppMetric {
                resource_name: "api-app".to_string(),
                metric_name: "azure_requests_total".to_string(),
            }]
        );
        assert_eq!(
            steps["value"]["monitorStepsInstanceArray"][0]["value"]["metricMonitor"]
                ["metricViewConfig"]["queryConfigs"][0]["metricQueryData"]["filterData"]
                ["aggegationType"],
            "Sum"
        );
        assert_eq!(
            steps["value"]["monitorStepsInstanceArray"][1]["value"]["metricMonitor"]
                ["metricViewConfig"]["queryConfigs"][0]["metricQueryData"]["filterData"]
                ["aggegationType"],
            "Avg"
        );
        let md = container_app_feed_markdown(&restored);
        assert!(md.contains("the Container App's total requests"));
        assert!(md.contains("**api-app**"));
        assert!(md.contains("`azure_requests_total`"));
    }

    #[test]
    fn moves_17x_frozen_scrub_patterns_to_pattern_types() {
        let filters = json!([
            {
                "checkOn": "Attribute",
                "attributeKey": "user.email",
                "conditionType": "Matches Regex",
                "value": FROZEN_IP_EMAIL_CARD_PATTERNS[1].0
            }
        ]);
        let updated = move_metric_filters_for_patterns(
            &filters,
            Some("user.email"),
            FROZEN_IP_EMAIL_CARD_PATTERNS,
        );
        assert_eq!(
            updated,
            Some(json!([
                {
                    "checkOn": "Attribute",
                    "attributeKey": "user.email",
                    "conditionType": "Matches Pattern Type",
                    "value": "email"
                }
            ]))
        );

        let phone_filters = json!([
            {
                "checkOn": "Attribute",
                "attributeKey": "user.phone",
                "conditionType": "Matches Regex",
                "value": FROZEN_PHONE_AND_SSN_PATTERNS[1].0
            }
        ]);
        let updated_phone = move_metric_filters_for_patterns(
            &phone_filters,
            Some("user.phone"),
            FROZEN_PHONE_AND_SSN_PATTERNS,
        );
        assert_eq!(
            updated_phone,
            Some(json!([
                {
                    "checkOn": "Attribute",
                    "attributeKey": "user.phone",
                    "conditionType": "Matches Pattern Type",
                    "value": "phoneNumber"
                }
            ]))
        );
    }
}
