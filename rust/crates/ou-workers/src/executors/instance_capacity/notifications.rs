//! Instance capacity health notification state machine, emails, and sample retention.

use super::readers::*;
use super::*;
use crate::executors::support::ExecutorDeps;
use crate::user_notifications::{ChannelDispatcher, NotificationAbout};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_i18n::to_reader_language;
use ou_markdown::escape::safe_html_escape;
use ou_notifications::email_templates::EmailEnvelope;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::HashSet;
use uuid::Uuid;

// ============================================================================
// Notification State Machine + Master Admin Emails
// ============================================================================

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
            insert_health_log(
                &deps.pool,
                eval.kind.event_type(),
                "Resolved",
                "This instance-health notification state was resolved because the notification was disabled.",
                Some(now),
                None,
                None,
                None,
                eval.threshold_percent,
                json!({ "resolutionReason": "NotificationsDisabled" }),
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
        insert_health_log(
            &deps.pool,
            eval.kind.event_type(),
            "NotificationActive",
            &format!(
                "{} capacity notification deduplicated (already active on partner stream).",
                eval.kind.title()
            ),
            None,
            None,
            eval.observed_percent,
            None,
            eval.threshold_percent,
            json!({
                "toldElsewhere": true,
                "notifiedAsCritical": eval.is_critical,
                "incidentStartedAt": now.to_rfc3339(),
                "capacityCheck": eval.metadata,
            }),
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
        let incident_started_at = latest
            .and_then(LatestHealthLog::incident_started_at)
            .unwrap_or(now);
        let next_retry = now + ChronoDuration::minutes(RETRY_COOLDOWN_MINUTES);
        let pending_msg = if eval.is_critical {
            format!(
                "Sending critical capacity warning email for {}...",
                eval.kind.title()
            )
        } else {
            format!(
                "Sending capacity warning email for {}...",
                eval.kind.title()
            )
        };
        let mut meta = json!({
            "capacityCheck": eval.metadata,
            "notifiedAsCritical": eval.is_critical,
            "incidentStartedAt": incident_started_at.to_rfc3339(),
        });

        // Step 5a: Durable pending row BEFORE sending email.
        let log_id = insert_health_log(
            &deps.pool,
            eval.kind.event_type(),
            "Running",
            &pending_msg,
            None,
            Some(next_retry),
            eval.observed_percent,
            None,
            eval.threshold_percent,
            meta.clone(),
        )
        .await?;

        // Step 5b: Send InstanceCapacityWarning.hbs to every active master admin.
        let (attempted, succeeded, failed_cnt) =
            send_capacity_warning_to_master_admins(deps, dispatcher, eval).await;

        if let Some(obj) = meta.as_object_mut() {
            obj.insert(
                "notificationDelivery".to_string(),
                json!({ "attempted": attempted, "succeeded": succeeded, "failed": failed_cnt }),
            );
        }

        // Step 5c: Finalize row — if ANY email succeeded, mark NotificationActive (never Failed!).
        if succeeded > 0 {
            let msg = format!(
                "{} Sent warning email to {succeeded}/{attempted} master admin(s).",
                eval.measure
            );
            sqlx::query(
                r#"UPDATE "InstanceHealthLog"
                   SET "status" = 'NotificationActive',
                       "message" = $2,
                       "completedAt" = NULL,
                       "nextCheckAt" = NULL,
                       "metadata" = $3,
                       "updatedAt" = NOW()
                   WHERE "_id" = $1"#,
            )
            .bind(log_id)
            .bind(msg)
            .bind(&meta)
            .execute(&deps.pool)
            .await?;
        } else {
            let msg = if attempted == 0 {
                format!(
                    "{} No eligible master admins found to notify.",
                    eval.measure
                )
            } else {
                format!(
                    "{} Failed to deliver capacity warning email ({failed_cnt}/{attempted} failed).",
                    eval.measure
                )
            };
            sqlx::query(
                r#"UPDATE "InstanceHealthLog"
                   SET "status" = 'Failed',
                       "message" = $2,
                       "completedAt" = $3,
                       "nextCheckAt" = $4,
                       "metadata" = $5,
                       "updatedAt" = NOW()
                   WHERE "_id" = $1"#,
            )
            .bind(log_id)
            .bind(msg)
            .bind(now)
            .bind(next_retry)
            .bind(&meta)
            .execute(&deps.pool)
            .await?;
        }
        return Ok(true);
    }

    // 6. Cleared (Healthy or not applicable) while open -> Resolved + recovery email if NotificationActive & !toldElsewhere.
    if !is_breaching && is_open {
        let reason = if eval.is_not_applicable {
            "NotApplicable"
        } else {
            "ConditionCleared"
        };
        let mut meta = json!({
            "capacityCheck": eval.metadata,
            "resolutionReason": reason,
        });
        let resolved_msg = if eval.is_not_applicable {
            format!(
                "{} capacity notification no longer applies.",
                eval.kind.title()
            )
        } else {
            format!("{} is healthy again. {}", eval.kind.title(), eval.measure)
        };
        let resolved_id = insert_health_log(
            &deps.pool,
            eval.kind.event_type(),
            "Resolved",
            &resolved_msg,
            Some(now),
            None,
            None,
            eval.observed_percent,
            eval.threshold_percent,
            meta.clone(),
        )
        .await?;

        let should_send_resolved = is_active && latest.is_some_and(|l| !l.told_elsewhere());
        if should_send_resolved {
            let started_at = latest
                .and_then(|l| l.incident_started_at().or(Some(l.created_at)))
                .unwrap_or(now);
            let lasted_ms = (now - started_at).num_milliseconds().max(0) as f64;
            let (attempted, succeeded, failed_cnt) =
                send_capacity_resolved_to_master_admins(deps, dispatcher, eval, lasted_ms).await;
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
        return Ok(true);
    }

    Ok(false)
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
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "InstanceHealthLog"
           ("_id", "createdAt", "updatedAt", "version", "eventType", "status", "message",
            "completedAt", "nextCheckAt",
            "capacityBeforePercent", "capacityAfterPercent", "thresholdPercent", "metadata")
           VALUES ($1, NOW(), NOW(), 1, $2, $3, $4,
                   $5, $6,
                   $7::float8::numeric, $8::float8::numeric, $9, $10)"#,
    )
    .bind(id)
    .bind(event_type)
    .bind(status)
    .bind(message)
    .bind(completed_at)
    .bind(next_check_at)
    .bind(capacity_before)
    .bind(capacity_after)
    .bind(threshold_percent)
    .bind(metadata)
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
    let health_link = if base_url.is_empty() {
        String::new()
    } else {
        format!("{base_url}/admin/health/capacity")
    };
    let subject = if host.is_empty() {
        eval.subject.clone()
    } else {
        format!("{} on {host}", eval.subject)
    };

    let mut details: Vec<(&str, String)> = vec![
        ("What is running out:", eval.kind.title().to_string()),
        ("How close it is:", eval.measure.clone()),
    ];
    if let Some(ref fc) = eval.forecast {
        details.push(("When it runs out:", fc.clone()));
    }
    if !eval.limit_summary.is_empty() {
        details.push(("Its limit:", eval.limit_summary.clone()));
    }
    details.push(("The setting to change:", eval.remediation.clone()));

    let mut vars = Map::new();
    vars.insert("subject".to_string(), json!(subject));
    vars.insert(
        "badgeType".to_string(),
        json!(if eval.is_critical {
            "critical"
        } else {
            "warning"
        }),
    );
    vars.insert(
        "badgeText".to_string(),
        json!(if eval.is_critical {
            "Capacity Critical"
        } else {
            "Capacity Warning"
        }),
    );
    vars.insert("oneuptimeHost".to_string(), json!(host));
    vars.insert("homeURL".to_string(), json!(base_url));
    vars.insert("healthPageLink".to_string(), json!(health_link));
    vars.insert("healthPageButtonText".to_string(), json!("View Capacity"));
    vars.insert("remediation".to_string(), json!(eval.remediation));
    for (idx, (title, text)) in details.into_iter().take(6).enumerate() {
        let n = idx + 1;
        vars.insert(format!("detail{n}Title"), json!(title));
        vars.insert(format!("detail{n}Text"), json!(text));
    }

    let mut attempted = 0u64;
    let mut succeeded = 0u64;
    let mut failed_cnt = 0u64;

    for (user_id, email, lang) in admins {
        attempted += 1;
        let envelope = EmailEnvelope {
            subject: subject.clone(),
            is_subject_literal: true,
            template_type: Some("InstanceCapacityWarning.hbs".to_string()),
            vars: vars.clone(),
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
    let raw_subject = if eval.is_not_applicable {
        format!(
            "{} capacity notification no longer applies",
            eval.kind.title()
        )
    } else {
        format!("Healthy again: {}", eval.kind.title())
    };
    let subject = if host.is_empty() {
        raw_subject
    } else {
        format!("{raw_subject} on {host}")
    };

    let base_msg = if eval.is_not_applicable {
        format!(
            "{} capacity notification no longer applies.",
            eval.kind.title()
        )
    } else {
        format!(
            "{} is healthy again. {} It lasted {}.",
            eval.kind.title(),
            eval.measure,
            format_duration_ms(lasted_ms)
        )
    };
    let mut html = safe_html_escape(&base_msg);
    if !base_url.is_empty() {
        let link = format!("{base_url}/admin/health/capacity");
        html.push_str(&format!(
            "<br/><br/><a href=\"{}\">View Capacity</a>",
            safe_html_escape(&link)
        ));
    }

    let mut vars = Map::new();
    vars.insert("subject".to_string(), json!(subject));
    vars.insert("message".to_string(), json!(html));

    let mut attempted = 0u64;
    let mut succeeded = 0u64;
    let mut failed_cnt = 0u64;

    for (user_id, email, lang) in admins {
        attempted += 1;
        let envelope = EmailEnvelope {
            subject: subject.clone(),
            is_subject_literal: true,
            template_type: Some("SimpleMessage.hbs".to_string()),
            vars: vars.clone(),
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
               ("_id", "createdAt", "updatedAt", "version", "check", "scope", "value", "limit", "sampledAt")
               VALUES ($1, NOW(), NOW(), 1, $2, $3, $4::float8::numeric, $5::float8::numeric, $6)"#,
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
