//! The shared state machine behind an instance-health notification
//! (Node's `App/FeatureSet/Workers/Jobs/InstanceHealth/InstanceHealthNotification.ts`,
//! `evaluateInstanceHealthNotification`), for a check that is told once and
//! cleared - neither told again when it turns critical nor emailed when it is
//! over (the capacity checks' own, `instance_capacity`, does both). Its entry
//! keeps whether the email said that it is critical (`notifiedAsCritical`): what
//! it did not say, the outage notifications do (`told_by_email`).
//!
//! It keeps one durable `InstanceHealthLog` stream per event type and moves
//! it through:
//!
//! ```text
//! (none) --breach--> Running --delivered--> NotificationActive --recovery--> Resolved
//!                       \--no delivery--> Failed --cooldown--> (retry)
//! ```
//!
//! `NotificationActive` is the suppression state: while it holds, a check
//! still breaching sends nothing, so the master admins get one email per
//! incident rather than one per run. A check that could not tell (`None`)
//! holds the stream where it is; a check switched off resolves what it left
//! open.

use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_notifications::email_templates::EmailEnvelope;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::executors::instance_capacity::{insert_health_log, load_master_admins, LatestHealthLog};
use crate::executors::support::ExecutorDeps;
use crate::user_notifications::{ChannelDispatcher, NotificationAbout};

/// How long a failed or half-delivered notification waits before delivery
/// is retried (`RETRY_COOLDOWN_IN_MINUTES`): long enough that a broken mail
/// setup cannot mail-bomb every master admin, short enough that a passing
/// outage heals itself.
pub const RETRY_COOLDOWN_MINUTES: i64 = 60;

/// What a notification resolved by switching its check off says, and the
/// words it is translated by (`INSTANCE_HEALTH_NOTIFICATION_WORDS.disabled`).
pub const NOTIFICATION_DISABLED_MESSAGE: &str =
    "This instance-health notification state was resolved because the notification was disabled.";

/// The detail rows an email has room for (`MAX_EMAIL_DETAIL_ROWS`): the
/// template names six; the rest stay in the log's metadata.
const MAX_EMAIL_DETAIL_ROWS: usize = 6;

/// What one check found (`InstanceHealthCheckResult`): breaching, or clear.
/// A check that could not tell is no result at all.
#[derive(Debug, Clone, PartialEq)]
pub struct InstanceHealthCheckResult {
    /// Whether the notification should be open: the one field the state
    /// machine moves by.
    pub is_breaching: bool,
    /// Whether the email says it is critical.
    pub is_critical: bool,
    /// The email's subject and headline.
    pub subject: String,
    /// The email's badge.
    pub badge_text: String,
    /// The email's detail rows, `(title, text)`, in order.
    pub details: Vec<(String, String)>,
    /// What the master admins should do about it.
    pub remediation: String,
    /// What the log says of an opened notification.
    pub breach_message: String,
    /// What the log says of a resolved one.
    pub resolved_message: String,
    /// The share measured, where the check has one.
    pub observed_percent: Option<f64>,
    /// The share it is compared with.
    pub threshold_percent: Option<i32>,
    /// The log entries' metadata.
    pub metadata: Value,
}

/// One notification to move: its stream, its email, and what its check found.
#[derive(Debug, Clone, PartialEq)]
pub struct InstanceHealthNotification<'a> {
    /// The stream (`InstanceHealthLogEventType`).
    pub event_type: &'a str,
    /// The email's template.
    pub template: &'a str,
    /// The page of the Admin Dashboard the email's button opens.
    pub health_route: &'a str,
    /// The button's words.
    pub health_page_button_text: &'a str,
    /// Whether the check is switched on.
    pub is_enabled: bool,
    /// What it found; `None` when it could not tell.
    pub check: Option<InstanceHealthCheckResult>,
}

/// What [`evaluate_instance_health_notification`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotificationOutcome {
    /// Nothing changed.
    Unchanged,
    /// The check was switched off, and what it left open was resolved.
    Disabled,
    /// Opened, and the master admins emailed: `succeeded` delivered,
    /// `failed` not, of `attempted`.
    Notified {
        /// Emails tried.
        attempted: u64,
        /// Emails delivered.
        succeeded: u64,
        /// Emails that failed.
        failed: u64,
    },
    /// It cleared, and the notification was resolved.
    Resolved,
}

/// `current` with `additions` over it (`mergeMetadata`).
fn merged(current: &Value, additions: Value) -> Value {
    let mut out = current.as_object().cloned().unwrap_or_default();
    if let Value::Object(extra) = additions {
        out.extend(extra);
    }
    Value::Object(out)
}

/// The email's variables (`sendInstanceHealthNotificationToMasterAdmins`'s
/// `vars`): its words, the server's address, and the button to the page.
fn email_vars(
    deps: &ExecutorDeps,
    notification: &InstanceHealthNotification<'_>,
    check: &InstanceHealthCheckResult,
) -> Map<String, Value> {
    let host = deps.env.get_non_empty("HOST").unwrap_or_default();
    let base = if host.is_empty() {
        String::new()
    } else {
        deps.public_base_url()
    };
    // The Admin Dashboard's page (`getAdminDashboardHealthLink`).
    let health_page_link = if base.is_empty() {
        String::new()
    } else {
        format!("{base}/admin{}", notification.health_route)
    };
    let mut vars = Map::new();
    vars.insert("subject".to_string(), json!(check.subject));
    vars.insert(
        "badgeType".to_string(),
        json!(if check.is_critical {
            "critical"
        } else {
            "warning"
        }),
    );
    vars.insert("badgeText".to_string(), json!(check.badge_text));
    vars.insert("oneuptimeHost".to_string(), json!(host));
    vars.insert("homeURL".to_string(), json!(base));
    vars.insert("healthPageLink".to_string(), json!(health_page_link));
    vars.insert(
        "healthPageButtonText".to_string(),
        json!(notification.health_page_button_text),
    );
    vars.insert("remediation".to_string(), json!(check.remediation));
    for (index, (title, text)) in check.details.iter().take(MAX_EMAIL_DETAIL_ROWS).enumerate() {
        vars.insert(format!("detail{}Title", index + 1), json!(title));
        vars.insert(format!("detail{}Text", index + 1), json!(text));
    }
    vars
}

/// Emails every master admin who can be told - not disabled, not blocked,
/// with an email - in English, as the check writes no other language
/// (`sendInstanceHealthNotificationToMasterAdmins`): `(attempted,
/// succeeded, failed)`.
async fn tell_master_admins(
    deps: &ExecutorDeps,
    dispatcher: &ChannelDispatcher,
    notification: &InstanceHealthNotification<'_>,
    check: &InstanceHealthCheckResult,
) -> (u64, u64, u64) {
    let vars = email_vars(deps, notification, check);
    let (mut attempted, mut succeeded, mut failed) = (0, 0, 0);
    for (user_id, email, _language) in load_master_admins(&deps.pool).await {
        attempted += 1;
        let envelope = EmailEnvelope {
            subject: check.subject.clone(),
            is_subject_literal: true,
            template_type: Some(notification.template.to_string()),
            vars: vars.clone(),
            body: None,
            language: None,
        };
        let about = NotificationAbout {
            user_id: Some(user_id),
            ..NotificationAbout::default()
        };
        if dispatcher
            .send_email(&email, envelope, &about, None)
            .await
            .sent
        {
            succeeded += 1;
        } else {
            failed += 1;
            tracing::error!(
                event_type = notification.event_type,
                "InstanceHealth: Failed to email an instance-health warning"
            );
        }
    }
    (attempted, succeeded, failed)
}

/// Moves `notification`'s stream by what its check found, `latest` being its
/// newest entry (`evaluateInstanceHealthNotification`):
///
/// - switched off: what it left open is resolved;
/// - could not tell: it holds where it is;
/// - breaching while a failed or pending delivery cools down: it waits;
/// - breaching and not yet told: a `Running` entry first, then every master
///   admin emailed, then `NotificationActive` - or `Failed`, retried after
///   the cooldown, when no email went out;
/// - clear while open: `Resolved`.
pub async fn evaluate_instance_health_notification(
    deps: &ExecutorDeps,
    dispatcher: &ChannelDispatcher,
    notification: &InstanceHealthNotification<'_>,
    latest: Option<&LatestHealthLog>,
    now: DateTime<Utc>,
) -> Result<NotificationOutcome, sqlx::Error> {
    let pool = &deps.pool;
    let is_active = latest.is_some_and(LatestHealthLog::is_active);
    let is_retryable = latest.is_some_and(LatestHealthLog::is_retryable_failure);
    let is_pending = latest.is_some_and(LatestHealthLog::is_pending_delivery);
    let is_open = is_active || is_retryable || is_pending;

    if !notification.is_enabled {
        // Switching a check off ends the cycle it left open, or switching it
        // on again would inherit a stale NotificationActive and stay silent.
        if !is_open {
            return Ok(NotificationOutcome::Unchanged);
        }
        let id = insert_health_log(
            pool,
            notification.event_type,
            "Resolved",
            NOTIFICATION_DISABLED_MESSAGE,
            Some(now),
            None,
            None,
            None,
            None,
            json!({ "resolutionReason": "NotificationsDisabled" }),
        )
        .await?;
        set_words(pool, id, NOTIFICATION_DISABLED_MESSAGE).await?;
        return Ok(NotificationOutcome::Disabled);
    }

    // The check could not tell: hold the stream rather than guess.
    let Some(check) = &notification.check else {
        return Ok(NotificationOutcome::Unchanged);
    };

    let is_cooling_down = latest
        .and_then(|log| log.next_check_at)
        .is_some_and(|next| next > now);
    if (is_retryable || is_pending) && is_cooling_down && check.is_breaching {
        return Ok(NotificationOutcome::Unchanged);
    }

    if check.is_breaching && !is_active {
        let retry_at = now + ChronoDuration::minutes(RETRY_COOLDOWN_MINUTES);
        let metadata = merged(
            &check.metadata,
            json!({ "notifiedAsCritical": check.is_critical }),
        );
        // Pending delivery is kept before any email goes out: a worker that
        // dies while it sends leaves a cooldown, not a burst of duplicates.
        let id = insert_health_log(
            pool,
            notification.event_type,
            "Running",
            &format!("{} Notification delivery is pending.", check.breach_message),
            None,
            Some(retry_at),
            check.observed_percent,
            None,
            check.threshold_percent,
            metadata.clone(),
        )
        .await?;
        let (attempted, succeeded, failed) =
            tell_master_admins(deps, dispatcher, notification, check).await;
        let is_delivered = succeeded > 0;
        let message = if is_delivered {
            format!(
                "{} Notification email delivery: {succeeded} succeeded, {failed} failed.",
                check.breach_message
            )
        } else {
            format!(
                "{} No notification email was delivered; retrying after a cooldown.",
                check.breach_message
            )
        };
        sqlx::query(
            r#"UPDATE "InstanceHealthLog"
               SET "status" = $2, "message" = $3, "completedAt" = $4, "nextCheckAt" = $5,
                   "metadata" = $6, "updatedAt" = NOW()
               WHERE "_id" = $1"#,
        )
        .bind(id)
        .bind(if is_delivered {
            "NotificationActive"
        } else {
            "Failed"
        })
        .bind(message)
        .bind((!is_delivered).then_some(now))
        .bind((!is_delivered).then_some(retry_at))
        .bind(merged(
            &metadata,
            json!({ "notificationDelivery": {
                "attempted": attempted, "succeeded": succeeded, "failed": failed,
            } }),
        ))
        .execute(pool)
        .await?;
        return Ok(NotificationOutcome::Notified {
            attempted,
            succeeded,
            failed,
        });
    }

    if !check.is_breaching && is_open {
        insert_health_log(
            pool,
            notification.event_type,
            "Resolved",
            &check.resolved_message,
            Some(now),
            None,
            None,
            check.observed_percent,
            check.threshold_percent,
            merged(
                &check.metadata,
                json!({ "resolutionReason": "ConditionCleared" }),
            ),
        )
        .await?;
        return Ok(NotificationOutcome::Resolved);
    }

    Ok(NotificationOutcome::Unchanged)
}

/// The entry's words, so Instance Logs writes it in its reader's language
/// (`InstanceHealthLogWords`): a sentence with no values.
async fn set_words(pool: &PgPool, id: Uuid, template: &str) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"UPDATE "InstanceHealthLog"
           SET "messageTemplate" = $2, "messageValues" = '{}'::jsonb
           WHERE "_id" = $1"#,
    )
    .bind(id)
    .bind(template)
    .execute(pool)
    .await?;
    Ok(())
}
