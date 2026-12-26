//! Instance capacity health notification state machine, localized master-admin
//! emails, and hourly sample retention.

use super::words::{
    breach_log_words, log_templates, render_capacity_resolved_email, render_capacity_warning_email,
    resolved_log_words, CapacityResolvedEmail, CapacityWarningEmail,
};
use super::*;
use crate::executors::support::ExecutorDeps;
use crate::user_notifications::{ChannelDispatcher, NotificationAbout};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_i18n::to_reader_language;
use ou_notifications::email_templates::EmailEnvelope;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

// ============================================================================
// Notification State Machine + Localized Master Admin Emails
// ============================================================================

fn english_breach_message(eval: &CapacityEvaluation) -> String {
    match &eval.forecast {
        Some(forecast) if !forecast.is_empty() => format!(
            "{}: near the limit. {} {forecast}",
            eval.kind.title(),
            eval.measure
        ),
        _ => format!("{}: near the limit. {}", eval.kind.title(), eval.measure),
    }
}

fn english_resolved_message(eval: &CapacityEvaluation) -> String {
    if eval.is_not_applicable {
        format!(
            "The {} capacity notification was resolved: {}",
            eval.kind.title(),
            eval.measure
        )
    } else {
        format!("{}: healthy again. {}", eval.kind.title(), eval.measure)
    }
}

pub(super) async fn apply_health_notification_state_machine(
    deps: &ExecutorDeps,
    dispatcher: &ChannelDispatcher,
    eval: &CapacityEvaluation,
    latest: Option<&LatestHealthLog>,
    told_elsewhere: bool,
    now: DateTime<Utc>,
) -> Result<bool, sqlx::Error> {
    let is_active = latest.is_some_and(LatestHealthLog::is_active);
    let is_retryable = latest.is_some_and(LatestHealthLog::is_retryable_failure);
    let is_pending = latest.is_some_and(LatestHealthLog::is_pending_delivery);
    let is_open = is_active || is_retryable || is_pending;

    // 1. Check disabled (ClickHouse notifications turned off).
    if !eval.is_enabled {
        if is_open {
            insert_health_log_with_words(
                &deps.pool,
                &HealthLogEntry {
                    event_type: eval.kind.event_type(),
                    status: "Resolved",
                    message: log_templates::DISABLED,
                    words: Some((log_templates::DISABLED.to_string(), json!({}))),
                    completed_at: Some(now),
                    next_check_at: None,
                    capacity_before: None,
                    capacity_after: None,
                    threshold_percent: eval.threshold_percent,
                    metadata: json!({ "resolutionReason": "NotificationsDisabled" }),
                },
            )
            .await?;
            return Ok(true);
        }
        return Ok(false);
    }

    // 2. Datastore unreachable (Unknown & applicable) -> hold state.
    if eval.state == CapacityState::Unknown && !eval.is_not_applicable {
        return Ok(false);
    }

    let is_breaching = eval.state == CapacityState::NearLimit;

    // 3. Cooldown active on retry/pending while still breaching.
    if (is_retryable || is_pending)
        && is_breaching
        && latest
            .and_then(|l| l.next_check_at)
            .is_some_and(|t| t > now)
    {
        return Ok(false);
    }

    // 4. Breaching & told elsewhere -> record NotificationActive without emailing.
    if is_breaching && !is_active && told_elsewhere {
        let breach_msg = english_breach_message(eval);
        let words = breach_log_words(&eval.result, log_templates::TOLD_ELSEWHERE, None);
        let told_msg = format!(
            "{breach_msg} Not emailed: another notification already told the master admins of it."
        );
        insert_health_log_with_words(
            &deps.pool,
            &HealthLogEntry {
                event_type: eval.kind.event_type(),
                status: "NotificationActive",
                message: &told_msg,
                words: Some(words),
                completed_at: None,
                next_check_at: None,
                capacity_before: eval.observed_percent,
                capacity_after: None,
                threshold_percent: eval.threshold_percent,
                metadata: json!({
                    "toldElsewhere": true,
                    "notifiedAsCritical": eval.is_critical,
                    "incidentStartedAt": now.to_rfc3339(),
                    "capacityCheck": eval.metadata,
                }),
            },
        )
        .await?;
        return Ok(true);
    }

    // 5. Breaching & new OR critical escalation (only when previously explicitly notifiedAsCritical == Some(false)).
    let is_escalation = is_active
        && is_breaching
        && eval.is_critical
        && latest.and_then(LatestHealthLog::notified_as_critical) == Some(false);

    if is_breaching && (!is_active || is_escalation) {
        return handle_capacity_breach(deps, dispatcher, eval, latest, is_escalation, now).await;
    }

    // 6. Cleared (Healthy or not applicable) while open -> Resolved + recovery email if NotificationActive & !toldElsewhere.
    if !is_breaching && is_open {
        return handle_capacity_resolved(deps, dispatcher, eval, latest, is_active, now).await;
    }

    Ok(false)
}

async fn handle_capacity_breach(
    deps: &ExecutorDeps,
    dispatcher: &ChannelDispatcher,
    eval: &CapacityEvaluation,
    latest: Option<&LatestHealthLog>,
    is_escalation: bool,
    now: DateTime<Utc>,
) -> Result<bool, sqlx::Error> {
    let incident_started_at = latest
        .and_then(LatestHealthLog::incident_started_at)
        .unwrap_or(now);
    let next_retry = now + ChronoDuration::minutes(RETRY_COOLDOWN_MINUTES);
    let breach_msg = english_breach_message(eval);
    let pending_msg = if is_escalation {
        format!(
            "{breach_msg} It is critical now, so the master admins are told again. Notification delivery is pending."
        )
    } else {
        format!("{breach_msg} Notification delivery is pending.")
    };
    let pending_words = breach_log_words(
        &eval.result,
        if is_escalation {
            log_templates::PENDING_CRITICAL
        } else {
            log_templates::PENDING
        },
        None,
    );
    let mut meta = json!({
        "capacityCheck": eval.metadata,
        "notifiedAsCritical": eval.is_critical,
        "incidentStartedAt": incident_started_at.to_rfc3339(),
    });

    // Step 5a: Durable pending row BEFORE sending email.
    let log_id = insert_health_log_with_words(
        &deps.pool,
        &HealthLogEntry {
            event_type: eval.kind.event_type(),
            status: "Running",
            message: &pending_msg,
            words: Some(pending_words),
            completed_at: None,
            next_check_at: Some(next_retry),
            capacity_before: eval.observed_percent,
            capacity_after: None,
            threshold_percent: eval.threshold_percent,
            metadata: meta.clone(),
        },
    )
    .await?;

    // Step 5b: Send localized InstanceCapacityWarning.hbs to every active master admin.
    let (attempted, succeeded, failed_cnt) =
        send_capacity_warning_to_master_admins(deps, dispatcher, eval, now).await;

    if let Some(obj) = meta.as_object_mut() {
        obj.insert(
            "notificationDelivery".to_string(),
            json!({ "attempted": attempted, "succeeded": succeeded, "failed": failed_cnt }),
        );
    }

    // Step 5c: Finalize row — if ANY email succeeded, mark NotificationActive (never Failed!).
    if succeeded > 0 {
        let msg = format!(
            "{breach_msg} Notification email delivery: {succeeded} succeeded, {failed_cnt} failed."
        );
        let mut extra = Map::new();
        extra.insert("succeeded".to_string(), json!(succeeded));
        extra.insert("failed".to_string(), json!(failed_cnt));
        let (tpl, vals) = breach_log_words(&eval.result, log_templates::DELIVERED, Some(extra));
        sqlx::query(
            r#"UPDATE "InstanceHealthLog"
               SET "status" = 'NotificationActive',
                   "message" = $2,
                   "messageTemplate" = $3,
                   "messageValues" = $4,
                   "completedAt" = NULL,
                   "nextCheckAt" = NULL,
                   "metadata" = $5,
                   "updatedAt" = NOW()
               WHERE "_id" = $1"#,
        )
        .bind(log_id)
        .bind(msg)
        .bind(tpl)
        .bind(vals)
        .bind(&meta)
        .execute(&deps.pool)
        .await?;
    } else {
        let msg =
            format!("{breach_msg} No notification email was delivered; retrying after a cooldown.");
        let (tpl, vals) = breach_log_words(&eval.result, log_templates::NONE_DELIVERED, None);
        sqlx::query(
            r#"UPDATE "InstanceHealthLog"
               SET "status" = 'Failed',
                   "message" = $2,
                   "messageTemplate" = $3,
                   "messageValues" = $4,
                   "completedAt" = $5,
                   "nextCheckAt" = $6,
                   "metadata" = $7,
                   "updatedAt" = NOW()
               WHERE "_id" = $1"#,
        )
        .bind(log_id)
        .bind(msg)
        .bind(tpl)
        .bind(vals)
        .bind(now)
        .bind(next_retry)
        .bind(&meta)
        .execute(&deps.pool)
        .await?;
    }
    Ok(true)
}

async fn handle_capacity_resolved(
    deps: &ExecutorDeps,
    dispatcher: &ChannelDispatcher,
    eval: &CapacityEvaluation,
    latest: Option<&LatestHealthLog>,
    is_active: bool,
    now: DateTime<Utc>,
) -> Result<bool, sqlx::Error> {
    let reason = if eval.is_not_applicable {
        "NotApplicable"
    } else {
        "ConditionCleared"
    };
    let mut meta = json!({
        "capacityCheck": eval.metadata,
        "resolutionReason": reason,
    });
    let resolved_msg = english_resolved_message(eval);
    let resolved_words = resolved_log_words(&eval.result);
    let resolved_id = insert_health_log_with_words(
        &deps.pool,
        &HealthLogEntry {
            event_type: eval.kind.event_type(),
            status: "Resolved",
            message: &resolved_msg,
            words: Some(resolved_words),
            completed_at: Some(now),
            next_check_at: None,
            capacity_before: None,
            capacity_after: eval.observed_percent,
            threshold_percent: eval.threshold_percent,
            metadata: meta.clone(),
        },
    )
    .await?;

    let should_send_resolved = is_active && latest.is_some_and(|l| !l.told_elsewhere());
    if should_send_resolved {
        let started_at = latest
            .and_then(|l| l.incident_started_at().or(Some(l.created_at)))
            .unwrap_or(now);
        let lasted_ms = (now - started_at).num_milliseconds().max(0) as f64;
        let (attempted, succeeded, failed_cnt) =
            send_capacity_resolved_to_master_admins(deps, dispatcher, eval, lasted_ms, now).await;
        if let Some(obj) = meta.as_object_mut() {
            obj.insert(
                "resolvedEmailDelivery".to_string(),
                json!({ "attempted": attempted, "succeeded": succeeded, "failed": failed_cnt }),
            );
            obj.insert("resolvedEmailDelivered".to_string(), json!(succeeded > 0));
        }
        if let Err(err) = sqlx::query(
            r#"UPDATE "InstanceHealthLog"
               SET "metadata" = $2, "updatedAt" = NOW()
               WHERE "_id" = $1"#,
        )
        .bind(resolved_id)
        .bind(&meta)
        .execute(&deps.pool)
        .await
        {
            tracing::warn!(
                log_id = %resolved_id,
                error = %err,
                "Failed to persist resolvedEmailDelivery metadata on InstanceHealthLog"
            );
        }
    }
    Ok(true)
}

/// Writes one `InstanceHealthLog` entry and answers its id.
#[allow(clippy::too_many_arguments)]
pub async fn insert_health_log(
    pool: &PgPool,
    event_type: &str,
    status: &str,
    message: &str,
    completed_at: Option<DateTime<Utc>>,
    next_check_at: Option<DateTime<Utc>>,
    capacity_before: Option<f64>,
    capacity_after: Option<f64>,
    threshold_percent: Option<i32>,
    metadata: Value,
) -> Result<Uuid, sqlx::Error> {
    insert_health_log_with_words(
        pool,
        &HealthLogEntry {
            event_type,
            status,
            message,
            words: None,
            completed_at,
            next_check_at,
            capacity_before,
            capacity_after,
            threshold_percent,
            metadata,
        },
    )
    .await
}

struct HealthLogEntry<'a> {
    event_type: &'a str,
    status: &'a str,
    message: &'a str,
    words: Option<(String, Value)>,
    completed_at: Option<DateTime<Utc>>,
    next_check_at: Option<DateTime<Utc>>,
    capacity_before: Option<f64>,
    capacity_after: Option<f64>,
    threshold_percent: Option<i32>,
    metadata: Value,
}

async fn insert_health_log_with_words(
    pool: &PgPool,
    entry: &HealthLogEntry<'_>,
) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    let (message_template, message_values) = match entry.words.as_ref() {
        Some((tpl, vals)) => (Some(tpl.as_str()), Some(vals)),
        None => (None, None),
    };
    sqlx::query(
        r#"INSERT INTO "InstanceHealthLog"
           ("_id", "createdAt", "updatedAt", "version", "eventType", "status", "message",
            "messageTemplate", "messageValues",
            "completedAt", "nextCheckAt",
            "capacityBeforePercent", "capacityAfterPercent", "thresholdPercent", "metadata",
            "createdByActorType")
           VALUES ($1, NOW(), NOW(), 1, $2, $3, $4,
                   $5, $6,
                   $7, $8,
                   $9::float8::numeric, $10::float8::numeric, $11, $12, 'System')"#,
    )
    .bind(id)
    .bind(entry.event_type)
    .bind(entry.status)
    .bind(entry.message)
    .bind(message_template)
    .bind(message_values)
    .bind(entry.completed_at)
    .bind(entry.next_check_at)
    .bind(entry.capacity_before)
    .bind(entry.capacity_after)
    .bind(entry.threshold_percent)
    .bind(&entry.metadata)
    .execute(pool)
    .await?;
    Ok(id)
}

/// The master admins an instance health notification is emailed to - not
/// disabled, not blocked, with an email - as `(id, email, reader language)`;
/// none when they cannot be read.
pub async fn load_master_admins(pool: &PgPool) -> Vec<(Uuid, String, String)> {
    let rows: Vec<(Uuid, Option<String>, Option<String>)> = match sqlx::query_as(
        r#"SELECT "_id", "email", "language"
           FROM "User"
           WHERE "deletedAt" IS NULL
             AND "isMasterAdmin" = TRUE
             AND COALESCE("isDisabled", FALSE) = FALSE
             AND COALESCE("isBlocked", FALSE) = FALSE
             AND "email" IS NOT NULL
           ORDER BY "_id" ASC
           LIMIT 500"#,
    )
    .fetch_all(pool)
    .await
    {
        Ok(rows) => rows,
        Err(err) => {
            tracing::error!(
                error = %err,
                "Failed to load master admin users for instance capacity notification"
            );
            Vec::new()
        }
    };

    rows.into_iter()
        .filter_map(|(id, email, lang)| {
            let clean = email?.trim().to_string();
            if clean.is_empty() {
                return None;
            }
            let reader_lang = to_reader_language(lang.as_deref()).to_string();
            Some((id, clean, reader_lang))
        })
        .collect()
}

pub(super) async fn send_capacity_warning_to_master_admins(
    deps: &ExecutorDeps,
    dispatcher: &ChannelDispatcher,
    eval: &CapacityEvaluation,
    now: DateTime<Utc>,
) -> (u64, u64, u64) {
    let admins = load_master_admins(&deps.pool).await;
    if admins.is_empty() {
        return (0, 0, 0);
    }

    let host = deps.env.get_non_empty("HOST").unwrap_or_default();
    let base_url = if host.is_empty() {
        String::new()
    } else {
        deps.public_base_url().trim_end_matches('/').to_string()
    };

    let mut rendered_by_lang: HashMap<String, CapacityWarningEmail> = HashMap::new();
    let mut attempted = 0u64;
    let mut succeeded = 0u64;
    let mut failed_cnt = 0u64;

    for (user_id, email, lang) in admins {
        attempted += 1;
        let rendered = rendered_by_lang.entry(lang.clone()).or_insert_with(|| {
            render_capacity_warning_email(&eval.result, &host, &base_url, now, &lang)
        });
        let envelope = EmailEnvelope {
            subject: rendered.subject.clone(),
            is_subject_literal: true,
            template_type: Some("InstanceCapacityWarning.hbs".to_string()),
            vars: rendered.vars.clone(),
            body: None,
            language: (lang != "en").then_some(lang),
        };
        let about = NotificationAbout {
            user_id: Some(user_id),
            ..NotificationAbout::default()
        };
        let out = dispatcher.send_email(&email, envelope, &about, None).await;
        if out.sent {
            succeeded += 1;
        } else {
            failed_cnt += 1;
        }
    }

    (attempted, succeeded, failed_cnt)
}

pub(super) async fn send_capacity_resolved_to_master_admins(
    deps: &ExecutorDeps,
    dispatcher: &ChannelDispatcher,
    eval: &CapacityEvaluation,
    lasted_ms: f64,
    now: DateTime<Utc>,
) -> (u64, u64, u64) {
    let admins = load_master_admins(&deps.pool).await;
    if admins.is_empty() {
        return (0, 0, 0);
    }

    let host = deps.env.get_non_empty("HOST").unwrap_or_default();
    let base_url = if host.is_empty() {
        String::new()
    } else {
        deps.public_base_url().trim_end_matches('/').to_string()
    };

    let mut rendered_by_lang: HashMap<String, CapacityResolvedEmail> = HashMap::new();
    let mut attempted = 0u64;
    let mut succeeded = 0u64;
    let mut failed_cnt = 0u64;

    for (user_id, email, lang) in admins {
        attempted += 1;
        let rendered = rendered_by_lang.entry(lang.clone()).or_insert_with(|| {
            render_capacity_resolved_email(
                &eval.result,
                &host,
                &base_url,
                Some(lasted_ms),
                now,
                &lang,
            )
        });
        let mut vars = Map::new();
        vars.insert("subject".to_string(), json!(rendered.subject));
        vars.insert("message".to_string(), json!(rendered.html));

        let envelope = EmailEnvelope {
            subject: rendered.subject.clone(),
            is_subject_literal: true,
            template_type: Some("SimpleMessage.hbs".to_string()),
            vars,
            body: None,
            language: (lang != "en").then_some(lang),
        };
        let about = NotificationAbout {
            user_id: Some(user_id),
            ..NotificationAbout::default()
        };
        let out = dispatcher.send_email(&email, envelope, &about, None).await;
        if out.sent {
            succeeded += 1;
        } else {
            failed_cnt += 1;
        }
    }

    (attempted, succeeded, failed_cnt)
}

// ============================================================================
// Hourly InstanceCapacitySample Recording & 400-Day Pruning
// ============================================================================

pub(super) async fn record_and_prune_samples(
    pool: &PgPool,
    samples: &[CapacitySampleReading],
    now: DateTime<Utc>,
) -> Result<(u64, u64), sqlx::Error> {
    if samples.is_empty() {
        return Ok((0, 0));
    }

    let recent_cutoff = now - ChronoDuration::minutes(SAMPLE_THROTTLE_MINUTES);
    let recent_rows: Vec<(String, String)> = sqlx::query_as(
        r#"SELECT DISTINCT "check", "scope"
           FROM "InstanceCapacitySample"
           WHERE "deletedAt" IS NULL
             AND "sampledAt" > $1"#,
    )
    .bind(recent_cutoff)
    .fetch_all(pool)
    .await?;

    let recent: HashSet<(String, String)> = recent_rows.into_iter().collect();
    let mut written = 0u64;

    for sample in samples {
        if sample.scope.is_empty() || sample.scope.len() > 500 || !sample.value.is_finite() {
            continue;
        }
        if recent.contains(&(sample.check.to_string(), sample.scope.clone())) {
            continue;
        }
        sqlx::query(
            r#"INSERT INTO "InstanceCapacitySample"
               ("_id", "createdAt", "updatedAt", "version", "check", "scope", "value", "limit", "sampledAt",
                   "createdByActorType")
               VALUES ($1, NOW(), NOW(), 1, $2, $3, $4::float8::numeric, $5::float8::numeric, $6,
                       'System')"#,
        )
        .bind(Uuid::new_v4())
        .bind(sample.check)
        .bind(&sample.scope)
        .bind(sample.value)
        .bind(sample.limit.filter(|v| v.is_finite()))
        .bind(now)
        .execute(pool)
        .await?;
        written += 1;
    }

    let prune_cutoff = now - ChronoDuration::days(SAMPLE_RETENTION_DAYS);
    let mut pruned = 0u64;
    for _ in 0..DELETE_MAX_BATCHES {
        let res = sqlx::query(
            r#"DELETE FROM "InstanceCapacitySample"
               WHERE "_id" IN (
                 SELECT "_id" FROM "InstanceCapacitySample"
                 WHERE "sampledAt" < $1
                 ORDER BY "_id" ASC
                 LIMIT $2
               )"#,
        )
        .bind(prune_cutoff)
        .bind(DELETE_BATCH_SIZE)
        .execute(pool)
        .await?;
        let n = res.rows_affected();
        pruned = pruned.saturating_add(n);
        if (n as i64) < DELETE_BATCH_SIZE {
            break;
        }
    }

    Ok((written, pruned))
}
