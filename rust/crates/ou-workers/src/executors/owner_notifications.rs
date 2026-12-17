//! PostgreSQL executor for the `JobKind::OwnerDispatched` jobs (and fallback
//! probe execution for `OwnerNotifications:Dispatch`), but the three unresolved
//! reminders, which `ou_domain_incidents` sends following the reminder rules it
//! matches, with this module's requests and delivery rows
//! ([`crate::catalog::RUN_BY_A_DOMAIN_CRATE`]).
//!
//! Registering [`JobDomain::OwnerNotifications`] activates the owner
//! notification jobs in [`DomainExecutorRegistry`] but those
//! `crate::not_ported` says are not run, which in turn activates
//! `OwnerNotifications:Dispatch` during `WorkerRuntime::init_catalog`.
//!
//! What a record's events tell its owners - created, a state changed, a note posted, members
//! added, an announcement - is [`super::owner_events`]' (in Node's words, with Node's feed
//! items); the owners added to a record are [`super::owner_added`]'. This module runs the jobs,
//! resolves owners (explicit user/team owners with the `ProjectOwner` fallback, honoring
//! `isBlockPermission` and label-scoped blocks), delivers each owner's notification once
//! across their opted-in channels through [`UserNotificationService`] and its
//! `"OwnerNotificationDelivery"` row ([`deliver_to_owner`]), and words the incident member
//! added notification and what the unresolved reminders tell (`#14089`, `#14336`, `#14407`,
//! `#14422`).

use crate::affected_resources;
use crate::catalog::{
    DomainExecutorRegistry, DomainJobExecutor, JobDomain, JobExecutionResult, JobSpec,
};
use crate::cron::{HandlerError, WorkerJobContext};
use crate::execution::JobDeadline;
use crate::executors::owner_added;
use crate::executors::owner_events;
use crate::executors::support::{failed, ExecutorDeps};
use crate::owner_dispatch::{
    all_owner_notification_jobs, build_owner_notification_probe, owner_delivery_left_alone_since,
    DispatchedOwnerNotificationJob, OwnerNotificationKind, OwnerProbeRunner, PgOwnerProbeRunner,
    OWNER_NOTIFICATIONS_DISPATCH_JOB_NAME,
};
use crate::user_notifications::{
    NotificationAbout, NotificationChannelsScope, SendUserNotificationRequest,
    UserNotificationService, UserWhatsAppPayload, EVENT_ALERT_REMINDER,
    EVENT_INCIDENT_MEMBER_ADDED, EVENT_INCIDENT_REMINDER, EVENT_SCHEDULED_MAINTENANCE_REMINDER,
};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_markdown::email::render_email_markdown;
use ou_notifications::email_templates::EmailEnvelope;
use ou_notifications::telephony_config::{build_notification_sms, format_time_in_user_preference};
use ou_notifications::whatsapp_templates::{build_whatsapp_template_from_map, WhatsAppTemplateId};
use serde_json::{Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;

pub(crate) const BATCH_LIMIT: i64 = 500;
const FEED_DISPLAY_COLOR: &str = "#3b82f6";
const MAX_DELIVERY_ATTEMPTS: i32 = 5;

/// Registers the [`JobDomain::OwnerNotifications`] executor covering all 65
/// dispatched owner notification jobs and `OwnerNotifications:Dispatch`.
pub fn register(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    let executor: Arc<dyn DomainJobExecutor> =
        Arc::new(OwnerNotificationsExecutor::new(deps.clone()));
    registry.register_domain(JobDomain::OwnerNotifications, executor);
}

/// Executes every dispatched owner notification job against PostgreSQL.
#[derive(Debug, Clone)]
pub struct OwnerNotificationsExecutor {
    deps: ExecutorDeps,
    jobs_by_name: Arc<HashMap<String, DispatchedOwnerNotificationJob>>,
}

impl OwnerNotificationsExecutor {
    /// Creates an [`OwnerNotificationsExecutor`] indexed across all 65 dispatched owner jobs.
    pub fn new(deps: ExecutorDeps) -> Self {
        let jobs_by_name = all_owner_notification_jobs()
            .into_iter()
            .map(|job| (job.job_name.clone(), job))
            .collect();
        Self {
            deps,
            jobs_by_name: Arc::new(jobs_by_name),
        }
    }
}

#[async_trait]
impl DomainJobExecutor for OwnerNotificationsExecutor {
    async fn execute(
        &self,
        spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        if spec.name == OWNER_NOTIFICATIONS_DISPATCH_JOB_NAME {
            let probe = build_owner_notification_probe(&all_owner_notification_jobs(), Utc::now());
            let rows = PgOwnerProbeRunner::new(self.deps.pool.clone())
                .run_probe(&probe)
                .await
                .map_err(failed)?;
            let count = u64::try_from(rows.len()).unwrap_or(0);
            return Ok(JobExecutionResult {
                records_processed: count,
                summary: format!(
                    "{OWNER_NOTIFICATIONS_DISPATCH_JOB_NAME}: probed {count} pending source(s)"
                ),
            });
        }

        let Some(job) = self.jobs_by_name.get(spec.name) else {
            return Err(HandlerError::Failed(format!(
                "OwnerNotificationsExecutor has no definition for {}",
                spec.name
            )));
        };

        let processed = execute_owner_job(&self.deps, job, &ctx.deadline).await?;
        Ok(JobExecutionResult {
            records_processed: processed,
            summary: format!("{}: processed {processed} owner notification(s)", spec.name),
        })
    }
}

// ============================================================================
// Ownership resolution & common enrichment helpers
// ============================================================================

/// Resolves accepted `ProjectOwner` users for `project_id`, honoring
/// `TeamPermission.isBlockPermission` (unlabelled blocks exclude; label-scoped
/// blocks do not exclude here), matching Node's `TeamPermissionHolders`.
pub async fn resolve_project_owner_user_ids(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<Vec<Uuid>, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT tp."teamId",
                  COALESCE(tp."isBlockPermission", FALSE) AS "isBlock",
                  EXISTS(
                      SELECT 1 FROM "TeamPermissionLabel" tpl
                      WHERE tpl."teamPermissionId" = tp."_id"
                  ) AS "hasLabels"
           FROM "TeamPermission" tp
           WHERE tp."projectId" = $1
             AND tp."deletedAt" IS NULL
             AND tp."permission" = 'ProjectOwner'"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await?;

    let mut allow_teams = HashSet::new();
    let mut block_teams = HashSet::new();
    for row in rows {
        let team_id: Uuid = row.try_get("teamId")?;
        let is_block: bool = row.try_get("isBlock").unwrap_or(false);
        let has_labels: bool = row.try_get("hasLabels").unwrap_or(false);
        if is_block {
            if !has_labels {
                block_teams.insert(team_id);
            }
        } else {
            allow_teams.insert(team_id);
        }
    }

    if allow_teams.is_empty() {
        return Ok(Vec::new());
    }

    let allow_vec: Vec<Uuid> = allow_teams.into_iter().collect();
    let allowed_users: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT DISTINCT "userId"
           FROM "TeamMember"
           WHERE "projectId" = $1
             AND "teamId" = ANY($2::uuid[])
             AND "hasAcceptedInvitation" = TRUE
             AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(&allow_vec)
    .fetch_all(pool)
    .await?;

    if block_teams.is_empty() || allowed_users.is_empty() {
        return Ok(allowed_users);
    }

    let block_vec: Vec<Uuid> = block_teams.into_iter().collect();
    let blocked_users: HashSet<Uuid> = sqlx::query_scalar(
        r#"SELECT DISTINCT "userId"
           FROM "TeamMember"
           WHERE "projectId" = $1
             AND "teamId" = ANY($2::uuid[])
             AND "hasAcceptedInvitation" = TRUE
             AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(&block_vec)
    .fetch_all(pool)
    .await?
    .into_iter()
    .collect();

    Ok(allowed_users
        .into_iter()
        .filter(|uid| !blocked_users.contains(uid))
        .collect())
}

/// Resolves explicit owners for a resource (users + teams filtered to accepted
/// project members); when empty and `allow_project_owner_fallback` is true,
/// falls back to `ProjectOwner` holders and returns `(owners, true)`.
pub async fn resolve_resource_owners(
    pool: &PgPool,
    project_id: Uuid,
    owner_user_table: &str,
    owner_team_table: &str,
    resource_col: &str,
    resource_id: Uuid,
    allow_project_owner_fallback: bool,
) -> Result<(Vec<Uuid>, bool), sqlx::Error> {
    let sql = format!(
        r#"SELECT DISTINCT uid FROM (
               SELECT ou."userId" AS uid
               FROM "{owner_user_table}" ou
               WHERE ou."projectId" = $1
                 AND ou."{resource_col}" = $2
                 AND ou."deletedAt" IS NULL
               UNION
               SELECT tm."userId" AS uid
               FROM "{owner_team_table}" ot
               INNER JOIN "TeamMember" tm
                 ON tm."teamId" = ot."teamId"
                AND tm."projectId" = $1
                AND tm."hasAcceptedInvitation" = TRUE
                AND tm."deletedAt" IS NULL
               WHERE ot."projectId" = $1
                 AND ot."{resource_col}" = $2
                 AND ot."deletedAt" IS NULL
           ) AS raw_owners
           WHERE uid IS NOT NULL
             AND EXISTS (
                 SELECT 1 FROM "TeamMember" m
                 WHERE m."projectId" = $1
                   AND m."userId" = uid
                   AND m."hasAcceptedInvitation" = TRUE
                   AND m."deletedAt" IS NULL
             )"#
    );
    let explicit: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(project_id)
        .bind(resource_id)
        .fetch_all(pool)
        .await?;

    if !explicit.is_empty() || !allow_project_owner_fallback {
        return Ok((explicit, false));
    }

    let fallback = resolve_project_owner_user_ids(pool, project_id).await?;
    Ok((fallback, true))
}

/// Returns users who already received an out-delivered on-call page for a
/// resource (`OwnersReachedByAPage` parity). Fails open on SQL error.
pub(crate) async fn owners_reached_by_on_call_page(
    pool: &PgPool,
    project_id: Uuid,
    triggered_by_col: &str,
    resource_id: Uuid,
) -> HashSet<Uuid> {
    let sql = format!(
        r#"SELECT DISTINCT "userId"
           FROM "UserOnCallLogTimeline"
           WHERE "projectId" = $1
             AND "{triggered_by_col}" = $2
             AND "deletedAt" IS NULL
             AND "status" IN ('Sent', 'Acknowledged', 'Passed On', 'Not Answered', 'Calling')"#
    );
    sqlx::query_scalar::<_, Uuid>(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(project_id)
        .bind(resource_id)
        .fetch_all(pool)
        .await
        .unwrap_or_default()
        .into_iter()
        .collect()
}

/// What a reminder call says (Node's `sayMessage`): `sentence`, as OneUptime's, and how to
/// stop such calls.
fn reminder_call_message(sentence: &str) -> String {
    format!(
        "This is a message from OneUptime. {sentence} To unsubscribe from this notification go to User Settings in OneUptime Dashboard. Good bye."
    )
}

/// How long `secs` seconds is, as Node's `OneUptimeDate.convertSecondsToDaysHoursMinutesAndSeconds`
/// writes it in English: "2 days, 3 hours, 4 minutes, 5 seconds", each number kept on its
/// unit's line by a no-break space, and the parts that are 0 left out.
pub fn format_open_duration(secs: i64) -> String {
    let s = secs.max(0);
    [
        (s / 86_400, "days"),
        ((s % 86_400) / 3_600, "hours"),
        ((s % 3_600) / 60, "minutes"),
        (s % 60, "seconds"),
    ]
    .iter()
    .filter(|(count, _)| *count > 0)
    .map(|(count, unit)| format!("{count}\u{a0}{unit}"))
    .collect::<Vec<_>>()
    .join(", ")
}

fn format_number_label(with_prefix: Option<String>, raw_num: Option<i32>) -> String {
    with_prefix
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| raw_num.map_or_else(|| "#".to_string(), |n| format!("#{n}")))
}

fn strip_leading_hash(label: &str) -> String {
    label.trim().trim_start_matches('#').to_string()
}

pub(crate) fn render_safe_markdown(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    render_email_markdown(trimmed)
}

/// What a person chose for how the server writes to them: their time zone, their clock and
/// their language.
#[derive(Debug, Clone, Default)]
pub(crate) struct UserLocalePrefs {
    /// Their time zone (IANA), when they chose one.
    pub(crate) timezone: Option<String>,
    /// Their clock (`clockFormat`), when they chose one.
    pub(crate) clock_format: Option<String>,
    /// Their language, when they chose one.
    pub(crate) language: Option<String>,
}

pub(crate) async fn load_user_locale_prefs(pool: &PgPool, user_id: Uuid) -> UserLocalePrefs {
    let row = sqlx::query(
        r#"SELECT "timezone", "clockFormat", "language"
           FROM "User"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(user_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten();

    let Some(r) = row else {
        return UserLocalePrefs::default();
    };
    UserLocalePrefs {
        timezone: r
            .try_get::<Option<String>, _>("timezone")
            .ok()
            .flatten()
            .filter(|s| !s.trim().is_empty()),
        clock_format: r
            .try_get::<Option<String>, _>("clockFormat")
            .ok()
            .flatten()
            .filter(|s| !s.trim().is_empty()),
        language: r
            .try_get::<Option<String>, _>("language")
            .ok()
            .flatten()
            .filter(|s| !s.trim().is_empty()),
    }
}

/// The language `user_id` reads OneUptime in, when they chose one.
pub(crate) async fn load_user_language(pool: &PgPool, user_id: Uuid) -> Option<String> {
    load_user_locale_prefs(pool, user_id).await.language
}

fn format_user_time(dt: DateTime<Utc>, prefs: &UserLocalePrefs) -> String {
    format_time_in_user_preference(dt, prefs.timezone.as_deref(), prefs.clock_format.as_deref())
}

pub(crate) fn build_whatsapp_payload(
    template_id: WhatsAppTemplateId,
    pairs: &[(&str, String)],
) -> UserWhatsAppPayload {
    let mut map = HashMap::with_capacity(pairs.len());
    for (k, v) in pairs {
        map.insert((*k).to_string(), v.clone());
    }
    let built = build_whatsapp_template_from_map(template_id, map);
    UserWhatsAppPayload {
        template_key: built.template_key,
        body_template: built.body_template,
        var_order: built.ordered_param_names,
        vars: built.variables,
        preview_text: built.preview_text,
    }
}

fn set_push_entity(vars: &mut Map<String, Value>, entity_type: &str, entity_id: Uuid) {
    vars.insert(
        "pushEntityType".to_string(),
        Value::String(entity_type.to_string()),
    );
    vars.insert(
        "pushEntityId".to_string(),
        Value::String(entity_id.to_string()),
    );
}

// ============================================================================
// The feed item the incident member job writes, and the per-row resume of the kinds
// `owner_events` does not tell (#14841 tracks the incident member's)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FeedTarget {
    Incident,
    Alert,
    ScheduledMaintenance,
}

async fn write_owner_feed(
    pool: &PgPool,
    target: FeedTarget,
    project_id: Uuid,
    resource_id: Uuid,
    feed_msg: &str,
    now: DateTime<Utc>,
) -> bool {
    let (table, fk_col, event_col) = match target {
        FeedTarget::Incident => ("IncidentFeed", "incidentId", "incidentFeedEventType"),
        FeedTarget::Alert => ("AlertFeed", "alertId", "alertFeedEventType"),
        FeedTarget::ScheduledMaintenance => (
            "ScheduledMaintenanceFeed",
            "scheduledMaintenanceId",
            "scheduledMaintenanceFeedEventType",
        ),
    };
    let sql = format!(
        r#"INSERT INTO "{table}"
           ("_id", "version", "projectId", "{fk_col}", "feedInfoInMarkdown",
            "{event_col}", "displayColor", "postedAt", "createdByActorType",
            "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, 'OwnerNotificationSent', $5, $6, 'System', $6, $6)"#
    );
    match sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(resource_id)
        .bind(feed_msg)
        .bind(FEED_DISPLAY_COLOR)
        .bind(now)
        .execute(pool)
        .await
    {
        Ok(_) => true,
        Err(err) => {
            tracing::error!(
                table,
                project_id = %project_id,
                resource_id = %resource_id,
                error = %err,
                "Failed to insert owner notification feed entry"
            );
            false
        }
    }
}

fn feed_target_for_kind(kind: &str) -> Option<FeedTarget> {
    match kind {
        "IncidentReminder" | "IncidentMemberAdded" => Some(FeedTarget::Incident),
        "AlertReminder" => Some(FeedTarget::Alert),
        "ScheduledMaintenanceReminder" => Some(FeedTarget::ScheduledMaintenance),
        _ => None,
    }
}

// ============================================================================
// OwnerNotificationDelivery lifecycle (never mark Sent on failure; retry safely)
// ============================================================================

/// Which owner notification [`deliver_to_owner`] sends, and to whom: its
/// `OwnerNotificationDelivery` row.
#[derive(Debug, Clone, Copy)]
pub struct DeliveryRowParams<'a> {
    /// The project.
    pub project_id: Uuid,
    /// The notification's kind ([`OwnerNotificationKind::as_str`]).
    pub kind: &'a str,
    /// The record the owner is told of.
    pub resource_id: Uuid,
    /// The record whose notification it is.
    pub event_id: Uuid,
    /// A reminder's number; 1 for every other notification.
    pub occurrence: i32,
    /// The owner.
    pub user_id: Uuid,
    /// Whether they are told as one of the project's owners.
    pub is_project_owner: bool,
    /// Whether a feed item says whom it told (`feedStatus` starts `Pending`).
    pub writes_feed: bool,
    /// Now.
    pub now: DateTime<Utc>,
}

/// How [`deliver_to_owner`] ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OwnerDeliveryOutcome {
    /// Already marked `'Sent'` in a prior attempt — do not re-send.
    AlreadySent,
    /// Left `'Sending'` by a run that stopped while telling them: whether they were told
    /// nobody knows, and, as in Node (`OwnerNotificationDeliveries`), they are not told again.
    LeftByAStoppedRun,
    /// Exhausted prior attempts — do not spin forever.
    AlreadyFailed,
    /// At least one channel succeeded (or deferred to email rollup).
    Delivered(Option<Uuid>),
    /// User has no notification setting / no enabled channels — nothing to transmit.
    NoEnabledChannels(Option<Uuid>),
    /// Delivery failed on all attempted channels, still under retry cap (`Pending`).
    TransportFailed(Option<Uuid>),
    /// Delivery failed and reached `MAX_DELIVERY_ATTEMPTS` (`Failed`).
    Exhausted(Option<Uuid>),
}

impl OwnerDeliveryOutcome {
    /// Whether sending failed and is to be tried again.
    pub fn is_transport_failure(self) -> bool {
        matches!(self, Self::TransportFailed(_))
    }

    /// The row of a notification this call sent.
    pub fn delivered_id(self) -> Option<Uuid> {
        match self {
            Self::Delivered(id) => id,
            _ => None,
        }
    }
}

async fn mark_delivery_status(pool: &PgPool, delivery_id: Uuid, status: &str, now: DateTime<Utc>) {
    if let Err(err) = sqlx::query(
        r#"UPDATE "OwnerNotificationDelivery"
           SET "status" = $2,
               "attemptedAt" = $3,
               "updatedAt" = $3,
               "version" = "version" + 1
           WHERE "_id" = $1"#,
    )
    .bind(delivery_id)
    .bind(status)
    .bind(now)
    .execute(pool)
    .await
    {
        tracing::error!(
            delivery_id = %delivery_id,
            status,
            error = %err,
            "Failed to update OwnerNotificationDelivery status"
        );
    }
}

async fn mark_delivery_feed_status(
    pool: &PgPool,
    delivery_id: Uuid,
    feed_status: &str,
    now: DateTime<Utc>,
) {
    if let Err(err) = sqlx::query(
        r#"UPDATE "OwnerNotificationDelivery"
           SET "feedStatus" = $2,
               "updatedAt" = $3,
               "version" = "version" + 1
           WHERE "_id" = $1"#,
    )
    .bind(delivery_id)
    .bind(feed_status)
    .bind(now)
    .execute(pool)
    .await
    {
        tracing::error!(
            delivery_id = %delivery_id,
            feed_status,
            error = %err,
            "Failed to update OwnerNotificationDelivery feedStatus"
        );
    }
}

/// Inserts or claims an `OwnerNotificationDelivery` row, dispatches `req` via
/// [`UserNotificationService::send_user_notification`], and updates the row's
/// status honestly:
/// - NEVER marks `'Sent'` when all attempted channels failed or an error occurred.
/// - Reuses existing `'Pending'` rows on retry (up to [`MAX_DELIVERY_ATTEMPTS`]).
/// - Skips users whose delivery for `(projectId, kind, resourceId, eventId, occurrence, userId)`
///   is already `'Sent'`, or was left `'Sending'` by a run that stopped
///   ([`OwnerDeliveryOutcome::LeftByAStoppedRun`]).
pub async fn deliver_to_owner(
    pool: &PgPool,
    notif_service: &UserNotificationService,
    params: &DeliveryRowParams<'_>,
    req: &SendUserNotificationRequest,
) -> OwnerDeliveryOutcome {
    let existing = sqlx::query(
        r#"SELECT "_id", "status", COALESCE("attempts", 0) AS "attempts", "attemptedAt"
           FROM "OwnerNotificationDelivery"
           WHERE "projectId" = $1
             AND "kind" = $2
             AND "resourceId" = $3
             AND "eventId" = $4
             AND "occurrence" = $5
             AND "userId" = $6
             AND "deletedAt" IS NULL
           ORDER BY "createdAt" ASC
           LIMIT 1"#,
    )
    .bind(params.project_id)
    .bind(params.kind)
    .bind(params.resource_id)
    .bind(params.event_id)
    .bind(params.occurrence)
    .bind(params.user_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten();

    let (delivery_id, attempts) = if let Some(row) = existing {
        let id: Uuid = match row.try_get("_id") {
            Ok(id) => id,
            Err(_) => return OwnerDeliveryOutcome::AlreadyFailed,
        };
        let status: String = row.try_get("status").unwrap_or_default();
        let prev_attempts: i32 = row.try_get("attempts").unwrap_or(1);
        if status == "Sent" {
            return OwnerDeliveryOutcome::AlreadySent;
        }
        if status == "Failed" {
            return OwnerDeliveryOutcome::AlreadyFailed;
        }
        if status == "Sending" {
            let attempted_at: Option<DateTime<Utc>> = row.try_get("attemptedAt").ok().flatten();
            if attempted_at.is_none_or(|at| at <= owner_delivery_left_alone_since(params.now)) {
                return OwnerDeliveryOutcome::LeftByAStoppedRun;
            }
            // Another run is sending this row now.
            return OwnerDeliveryOutcome::TransportFailed(Some(id));
        }
        let next_attempts = prev_attempts.saturating_add(1);
        let claimed = sqlx::query(
            r#"UPDATE "OwnerNotificationDelivery"
               SET "status" = 'Sending',
                   "attempts" = $2,
                   "attemptedAt" = $3,
                   "updatedAt" = $3,
                   "version" = "version" + 1
               WHERE "_id" = $1 AND "status" = 'Pending' AND "deletedAt" IS NULL"#,
        )
        .bind(id)
        .bind(next_attempts)
        .bind(params.now)
        .execute(pool)
        .await;
        match claimed {
            Ok(res) if res.rows_affected() > 0 => (Some(id), next_attempts),
            _ => return OwnerDeliveryOutcome::TransportFailed(Some(id)),
        }
    } else {
        let id = Uuid::new_v4();
        let initial_feed_status = if params.writes_feed {
            "Pending"
        } else {
            "NotWritten"
        };
        let inserted = sqlx::query(
            r#"INSERT INTO "OwnerNotificationDelivery"
               ("_id", "version", "projectId", "kind", "resourceId", "eventId",
                "occurrence", "userId", "isProjectOwner", "status", "attempts",
                "attemptedAt", "feedStatus", "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, 'Sending', 1, $9, $10, 'System', $9, $9)"#,
        )
        .bind(id)
        .bind(params.project_id)
        .bind(params.kind)
        .bind(params.resource_id)
        .bind(params.event_id)
        .bind(params.occurrence)
        .bind(params.user_id)
        .bind(params.is_project_owner)
        .bind(params.now)
        .bind(initial_feed_status)
        .execute(pool)
        .await;
        match inserted {
            Ok(_) => (Some(id), 1),
            Err(err) => {
                tracing::warn!(
                    kind = params.kind,
                    resource_id = %params.resource_id,
                    user_id = %params.user_id,
                    error = %err,
                    "Failed to insert OwnerNotificationDelivery row; proceeding with direct send"
                );
                (None, 1)
            }
        }
    };

    match notif_service.send_user_notification(req).await {
        Ok(summary) => {
            if summary.succeeded > 0 {
                if let Some(did) = delivery_id {
                    mark_delivery_status(pool, did, "Sent", params.now).await;
                }
                OwnerDeliveryOutcome::Delivered(delivery_id)
            } else if summary.attempted == 0 {
                // User has no setting or all channels disabled / unverified — not a transport error.
                if let Some(did) = delivery_id {
                    mark_delivery_status(pool, did, "Sent", params.now).await;
                    if params.writes_feed {
                        mark_delivery_feed_status(pool, did, "NotWritten", params.now).await;
                    }
                }
                OwnerDeliveryOutcome::NoEnabledChannels(delivery_id)
            } else {
                tracing::warn!(
                    kind = params.kind,
                    resource_id = %params.resource_id,
                    user_id = %params.user_id,
                    attempted = summary.attempted,
                    failed = summary.failed,
                    attempts,
                    "Owner notification delivery failed on all attempted channels"
                );
                if attempts >= MAX_DELIVERY_ATTEMPTS {
                    if let Some(did) = delivery_id {
                        mark_delivery_status(pool, did, "Failed", params.now).await;
                        if params.writes_feed {
                            mark_delivery_feed_status(pool, did, "NotWritten", params.now).await;
                        }
                    }
                    OwnerDeliveryOutcome::Exhausted(delivery_id)
                } else {
                    if let Some(did) = delivery_id {
                        mark_delivery_status(pool, did, "Pending", params.now).await;
                    }
                    OwnerDeliveryOutcome::TransportFailed(delivery_id)
                }
            }
        }
        Err(err) => {
            tracing::warn!(
                kind = params.kind,
                resource_id = %params.resource_id,
                user_id = %params.user_id,
                attempts,
                error = %err,
                "Failed to send owner notification"
            );
            if attempts >= MAX_DELIVERY_ATTEMPTS {
                if let Some(did) = delivery_id {
                    mark_delivery_status(pool, did, "Failed", params.now).await;
                    if params.writes_feed {
                        mark_delivery_feed_status(pool, did, "NotWritten", params.now).await;
                    }
                }
                OwnerDeliveryOutcome::Exhausted(delivery_id)
            } else {
                if let Some(did) = delivery_id {
                    mark_delivery_status(pool, did, "Pending", params.now).await;
                }
                OwnerDeliveryOutcome::TransportFailed(delivery_id)
            }
        }
    }
}

async fn finish_owner_feed(
    pool: &PgPool,
    target: Option<FeedTarget>,
    project_id: Uuid,
    resource_id: Uuid,
    delivery_ids: &[Uuid],
    feed_msg: &str,
    now: DateTime<Utc>,
) {
    if delivery_ids.is_empty() {
        return;
    }
    let wrote = match target {
        Some(t) => write_owner_feed(pool, t, project_id, resource_id, feed_msg, now).await,
        None => false,
    };
    let status = if wrote { "Written" } else { "NotWritten" };
    for &did in delivery_ids {
        mark_delivery_feed_status(pool, did, status, now).await;
    }
}

pub(crate) async fn mark_bool_column_true(
    pool: &PgPool,
    table: &str,
    column: &str,
    row_id: Uuid,
    now: DateTime<Utc>,
) -> Result<(), HandlerError> {
    let sql = format!(
        r#"UPDATE "{table}"
           SET "{column}" = TRUE,
               "updatedAt" = $2,
               "version" = "version" + 1
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#
    );
    sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(row_id)
        .bind(now)
        .execute(pool)
        .await
        .map_err(failed)?;
    Ok(())
}

// ============================================================================
// Top-level job dispatcher (ALL 65 jobs — ZERO generic settlement fallback)
// ============================================================================

/// Returns `true` if `job_name` has a real delivery handler in this executor. The unresolved
/// reminders have none here: `ou_domain_incidents` sends them, following the reminder rules it
/// matches ([`crate::catalog::RUN_BY_A_DOMAIN_CRATE`]).
pub fn is_supported_owner_job(job_name: &str) -> bool {
    job_name == "IncidentMember:SendMemberAddedEmail"
        || owner_events::runs_job(job_name)
        || owner_added::find_owner_added_spec_by_job(job_name).is_some()
}

/// Runs multi-channel notification delivery for an owner-dispatched job. There
/// is no generic settlement fallback: a job it has no delivery for fails.
async fn execute_owner_job(
    deps: &ExecutorDeps,
    job: &DispatchedOwnerNotificationJob,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }

    let now = Utc::now();
    let mut total = 0u64;

    // 1. Take up what a run that stopped part way left: the owners still to tell, and the
    //    feed item still to write. NEVER mark `Pending` rows as `'Sent'` without actually
    //    delivering.
    if !job.kinds.is_empty() {
        let resumed = if job.kinds.iter().all(|kind| owner_events::tells_kind(*kind)) {
            owner_events::resume(deps, &job.kinds, now, deadline).await?
        } else {
            resume_pending_owner_deliveries(deps, &job.kinds, now, deadline).await?
        };
        total = total.saturating_add(resumed);
    }

    // 2. Run the job's delivery; a job without one fails.
    if let Some(told) = owner_events::run(deps, &job.job_name, deadline, now).await {
        return Ok(total.saturating_add(told?));
    }
    let sent = match job.job_name.as_str() {
        // --- Unresolved reminder jobs (3): `ou_domain_incidents`' ---
        "IncidentOwner:SendUnresolvedReminderNotification"
        | "AlertOwner:SendUnresolvedReminderNotification"
        | "ScheduledMaintenanceOwner:SendUnresolvedReminderNotification" => {
            return Err(HandlerError::Failed(format!(
                "{} is run by ou_domain_incidents' executor, which follows the reminder rules; this process did not register it.",
                job.job_name
            )));
        }
        "IncidentMember:SendMemberAddedEmail" => {
            send_incident_member_added_emails(deps, deadline, now).await?
        }
        // --- All 40 owner-added jobs (13 explicit + 27 ResourceOwnersAdded) ---
        other => {
            let Some(spec) = owner_added::find_owner_added_spec_by_job(other) else {
                return Err(HandlerError::Failed(format!(
                    "Owner notification job '{other}' has no real delivery handler; refusing to settle silently"
                )));
            };
            owner_added::send_owner_added(deps, spec, deadline, now).await?
        }
    };

    Ok(total.saturating_add(sent))
}

// ============================================================================
// Resume stalled OwnerNotificationDelivery rows (ALL 65 kinds)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ResumeSendResult {
    Delivered,
    /// User has no notification setting / disabled channels, or resource was deleted.
    NoLongerDeliverable,
    /// Transient transport failure — keep Pending until MAX_DELIVERY_ATTEMPTS.
    TransportFailed,
}

/// Resumes stalled `OwnerNotificationDelivery` rows left part way (`#14407`, `#14422`).
///
/// Claims each stalled `'Pending'` row (`Pending` -> `Sending`, incrementing `attempts`),
/// loads the live resource for ANY of the 65 owner notification kinds, builds the real
/// notification request, and sends it through [`UserNotificationService`]:
/// - Marks `'Sent'` (and writes feed -> `'Written'`/`'NotWritten'`) ONLY when delivery succeeds.
/// - Reverts to `'Pending'` on transient transport failures below `MAX_DELIVERY_ATTEMPTS`.
/// - Marks `'Failed'` / `'NotWritten'` when the resource is gone, the user has no notification
///   setting / enabled channels, or `MAX_DELIVERY_ATTEMPTS` is reached.
async fn resume_pending_owner_deliveries(
    deps: &ExecutorDeps,
    kinds: &[OwnerNotificationKind],
    now: DateTime<Utc>,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    let left_alone_since = owner_delivery_left_alone_since(now);
    let kind_names: Vec<&str> = kinds.iter().map(|k| k.as_str()).collect();
    let rows = sqlx::query(
        r#"SELECT "_id", "projectId", "kind", "resourceId", "eventId", "userId",
                  "isProjectOwner", "status", "feedStatus", COALESCE("attempts", 0) AS "attempts"
           FROM "OwnerNotificationDelivery"
           WHERE "deletedAt" IS NULL
             AND "kind" = ANY($1)
             AND ("status" = 'Pending' OR "feedStatus" = 'Pending')
             AND "attemptedAt" <= $2
           ORDER BY "attemptedAt" ASC
           LIMIT $3"#,
    )
    .bind(&kind_names)
    .bind(left_alone_since)
    .bind(BATCH_LIMIT)
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?;

    let notif_service = UserNotificationService::from_executor_deps(deps);
    let base_url = deps.public_base_url();
    let mut handled = 0u64;

    for row in rows {
        if deadline.has_passed() {
            break;
        }
        let delivery_id: Uuid = row.try_get("_id").map_err(failed)?;
        let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
        let kind: String = row.try_get("kind").map_err(failed)?;
        let resource_id: Uuid = row.try_get("resourceId").map_err(failed)?;
        let event_id: Uuid = row.try_get("eventId").unwrap_or(resource_id);
        let user_id: Uuid = row.try_get("userId").map_err(failed)?;
        let is_project_owner: bool = row.try_get("isProjectOwner").unwrap_or(false);
        let status: String = row.try_get("status").map_err(failed)?;
        let feed_status: Option<String> = row.try_get("feedStatus").ok().flatten();
        let prev_attempts: i32 = row.try_get("attempts").unwrap_or(0);

        if status == "Pending" {
            let next_attempts = prev_attempts.saturating_add(1);
            let claimed = sqlx::query(
                r#"UPDATE "OwnerNotificationDelivery"
                   SET "status" = 'Sending',
                       "attempts" = $2,
                       "attemptedAt" = $3,
                       "updatedAt" = $3,
                       "version" = "version" + 1
                   WHERE "_id" = $1
                     AND "status" = 'Pending'
                     AND "deletedAt" IS NULL"#,
            )
            .bind(delivery_id)
            .bind(next_attempts)
            .bind(now)
            .execute(&deps.pool)
            .await
            .map_err(failed)?;
            if claimed.rows_affected() == 0 {
                continue;
            }
            handled = handled.saturating_add(1);

            let req_opt = build_resume_request(
                deps,
                &base_url,
                &kind,
                project_id,
                resource_id,
                event_id,
                user_id,
                is_project_owner,
                now,
            )
            .await;

            let outcome = match req_opt {
                Some(req) => match notif_service.send_user_notification(&req).await {
                    Ok(summary) if summary.succeeded > 0 => ResumeSendResult::Delivered,
                    Ok(summary) if !summary.setting_found || summary.attempted == 0 => {
                        ResumeSendResult::NoLongerDeliverable
                    }
                    Ok(_) => ResumeSendResult::TransportFailed,
                    Err(err) => {
                        tracing::warn!(
                            delivery_id = %delivery_id,
                            kind,
                            resource_id = %resource_id,
                            user_id = %user_id,
                            error = %err,
                            "Error resuming OwnerNotificationDelivery"
                        );
                        ResumeSendResult::TransportFailed
                    }
                },
                None => ResumeSendResult::NoLongerDeliverable,
            };

            match outcome {
                ResumeSendResult::Delivered => {
                    mark_delivery_status(&deps.pool, delivery_id, "Sent", now).await;
                    if feed_status.as_deref() == Some("Pending") {
                        let wrote_feed = match feed_target_for_kind(&kind) {
                            Some(target) => {
                                write_owner_feed(
                                    &deps.pool,
                                    target,
                                    project_id,
                                    resource_id,
                                    &format!("Owner notification ({kind}) resumed and delivered."),
                                    now,
                                )
                                .await
                            }
                            None => false,
                        };
                        mark_delivery_feed_status(
                            &deps.pool,
                            delivery_id,
                            if wrote_feed { "Written" } else { "NotWritten" },
                            now,
                        )
                        .await;
                    }
                }
                ResumeSendResult::TransportFailed if next_attempts < MAX_DELIVERY_ATTEMPTS => {
                    mark_delivery_status(&deps.pool, delivery_id, "Pending", now).await;
                }
                ResumeSendResult::NoLongerDeliverable | ResumeSendResult::TransportFailed => {
                    mark_delivery_status(&deps.pool, delivery_id, "Failed", now).await;
                    if feed_status.as_deref() == Some("Pending") {
                        mark_delivery_feed_status(&deps.pool, delivery_id, "NotWritten", now).await;
                    }
                }
            }
        } else if feed_status.as_deref() == Some("Pending") {
            let claimed = sqlx::query(
                // A row left 'Sending' keeps when it was set out on: the job that runs next
                // reads that as a stopped run's, and does not hold the record back for it.
                r#"UPDATE "OwnerNotificationDelivery"
                   SET "attempts" = COALESCE("attempts", 0) + 1,
                       "attemptedAt" = CASE WHEN "status" = 'Sending' THEN "attemptedAt" ELSE $2 END,
                       "updatedAt" = $2,
                       "version" = "version" + 1
                   WHERE "_id" = $1
                     AND "feedStatus" = 'Pending'
                     AND "deletedAt" IS NULL"#,
            )
            .bind(delivery_id)
            .bind(now)
            .execute(&deps.pool)
            .await
            .map_err(failed)?;
            if claimed.rows_affected() == 0 {
                continue;
            }
            handled = handled.saturating_add(1);

            let wrote_feed = if status == "Sent" {
                match feed_target_for_kind(&kind) {
                    Some(target) => {
                        write_owner_feed(
                            &deps.pool,
                            target,
                            project_id,
                            resource_id,
                            &format!("Owner notification ({kind}) delivered."),
                            now,
                        )
                        .await
                    }
                    None => false,
                }
            } else {
                false
            };
            mark_delivery_feed_status(
                &deps.pool,
                delivery_id,
                if wrote_feed { "Written" } else { "NotWritten" },
                now,
            )
            .await;
        }
    }

    Ok(handled)
}

#[allow(clippy::too_many_arguments)]
async fn build_resume_request(
    deps: &ExecutorDeps,
    base_url: &str,
    kind: &str,
    project_id: Uuid,
    resource_id: Uuid,
    event_id: Uuid,
    user_id: Uuid,
    is_project_owner: bool,
    now: DateTime<Utc>,
) -> Option<SendUserNotificationRequest> {
    if let Some(spec) = owner_added::find_owner_added_spec_by_kind(kind) {
        return owner_added::owner_added_request(
            deps,
            spec,
            project_id,
            resource_id,
            user_id,
            None,
        )
        .await;
    }
    let pool = &deps.pool;

    match kind {
        "IncidentReminder" => {
            build_incident_reminder_request_by_id(
                pool,
                base_url,
                project_id,
                resource_id,
                user_id,
                is_project_owner,
                now,
            )
            .await
        }
        "AlertReminder" => {
            build_alert_reminder_request_by_id(
                pool,
                base_url,
                project_id,
                resource_id,
                user_id,
                is_project_owner,
                now,
            )
            .await
        }
        "ScheduledMaintenanceReminder" => {
            build_scheduled_maintenance_reminder_request_by_id(
                pool,
                base_url,
                project_id,
                resource_id,
                user_id,
                is_project_owner,
                now,
            )
            .await
        }
        "IncidentMemberAdded" => {
            build_incident_member_added_request_by_id(pool, base_url, project_id, event_id, user_id)
                .await
        }
        _ => None,
    }
}

// ============================================================================
// GROUP D: what an unresolved reminder tells an owner. `ou_domain_incidents` sends the
// reminders, following the reminder rules it matches, through `deliver_to_owner`.
// ============================================================================

/// What reminding owner `user_id` that incident `incident_id` is still open sends them, by
/// email (`IncidentOwnerUnresolvedReminder`), SMS, call, push and WhatsApp, as Node's
/// `IncidentOwner:SendUnresolvedReminderNotification` words it; `None` when the incident is
/// gone. `is_project_owner`: they are told as one of the project's owners, the incident
/// having none of its own.
#[allow(clippy::too_many_arguments)]
pub async fn build_incident_reminder_request_by_id(
    pool: &PgPool,
    base_url: &str,
    project_id: Uuid,
    incident_id: Uuid,
    user_id: Uuid,
    is_project_owner: bool,
    now: DateTime<Utc>,
) -> Option<SendUserNotificationRequest> {
    let row = sqlx::query(
        r#"SELECT i."title", i."description",
                  i."incidentNumber", i."incidentNumberWithPrefix",
                  i."declaredAt", i."createdAt",
                  st."name" AS "stateName", st."color" AS "stateColor",
                  sev."name" AS "sevName", sev."color" AS "sevColor"
           FROM "Incident" i
           LEFT JOIN "IncidentState" st ON st."_id" = i."currentIncidentStateId" AND st."deletedAt" IS NULL
           LEFT JOIN "IncidentSeverity" sev ON sev."_id" = i."incidentSeverityId" AND sev."deletedAt" IS NULL
           WHERE i."_id" = $1 AND i."projectId" = $2 AND i."deletedAt" IS NULL"#,
    )
    .bind(incident_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten()?;

    let title: String = row.try_get("title").unwrap_or_default();
    let description_md = row
        .try_get::<Option<String>, _>("description")
        .ok()
        .flatten()
        .unwrap_or_default();
    let number_label = format_number_label(
        row.try_get::<Option<String>, _>("incidentNumberWithPrefix")
            .ok()
            .flatten(),
        row.try_get::<Option<i32>, _>("incidentNumber")
            .ok()
            .flatten(),
    );
    let state_name = row
        .try_get::<Option<String>, _>("stateName")
        .ok()
        .flatten()
        .unwrap_or_else(|| "Open".to_string());
    let state_color = row
        .try_get::<Option<String>, _>("stateColor")
        .ok()
        .flatten()
        .unwrap_or_else(|| "#ef4444".to_string());
    let sev_name = row
        .try_get::<Option<String>, _>("sevName")
        .ok()
        .flatten()
        .unwrap_or_else(|| "Unspecified".to_string());
    let sev_color = row
        .try_get::<Option<String>, _>("sevColor")
        .ok()
        .flatten()
        .unwrap_or_else(|| "#ef4444".to_string());
    let declared_at = row
        .try_get::<Option<DateTime<Utc>>, _>("declaredAt")
        .ok()
        .flatten()
        .or_else(|| {
            row.try_get::<Option<DateTime<Utc>>, _>("createdAt")
                .ok()
                .flatten()
        })
        .unwrap_or(now);

    let open_duration = format_open_duration((now - declared_at).num_seconds());
    let affected =
        affected_resources::text_for_incident(pool, project_id, incident_id, "None").await;
    let prefs = load_user_locale_prefs(pool, user_id).await;
    let view_link = format!("{base_url}/dashboard/{project_id}/incidents/{incident_id}");
    let subject = format!("[Reminder] Incident {number_label} is still {state_name} - {title}");
    let reminder_sentence = format!(
        "Reminder: Incident {number_label} ({title}) is still {state_name} and has been open for {open_duration}."
    );
    let push_body = format!("{title} is still {state_name}. Open for {open_duration}.");

    let mut vars = Map::new();
    vars.insert("incidentTitle".to_string(), Value::String(title.clone()));
    vars.insert(
        "incidentNumber".to_string(),
        Value::String(number_label.clone()),
    );
    vars.insert(
        "incidentDescription".to_string(),
        Value::String(render_safe_markdown(&description_md)),
    );
    vars.insert(
        "currentState".to_string(),
        Value::String(state_name.clone()),
    );
    vars.insert("currentStateColor".to_string(), Value::String(state_color));
    vars.insert(
        "currentStateTextColor".to_string(),
        Value::String("#ffffff".to_string()),
    );
    vars.insert("incidentSeverity".to_string(), Value::String(sev_name));
    vars.insert(
        "incidentSeverityColor".to_string(),
        Value::String(sev_color),
    );
    vars.insert(
        "incidentSeverityTextColor".to_string(),
        Value::String("#ffffff".to_string()),
    );
    vars.insert("resourcesAffected".to_string(), Value::String(affected));
    vars.insert(
        "declaredAt".to_string(),
        Value::String(format_user_time(declared_at, &prefs)),
    );
    vars.insert(
        "openDuration".to_string(),
        Value::String(open_duration.clone()),
    );
    vars.insert(
        "incidentViewLink".to_string(),
        Value::String(view_link.clone()),
    );
    set_push_entity(&mut vars, "incident", incident_id);
    if !is_project_owner {
        vars.insert("isOwner".to_string(), Value::String("true".to_string()));
    }

    let whatsapp = build_whatsapp_payload(
        WhatsAppTemplateId::IncidentReminderOwnerNotification,
        &[
            ("incident_number", strip_leading_hash(&number_label)),
            ("incident_title", title.clone()),
            ("incident_state", state_name),
            ("elapsed_time", open_duration),
            ("incident_link", view_link.clone()),
        ],
    );

    Some(SendUserNotificationRequest {
        project_id,
        user_id,
        event_type: EVENT_INCIDENT_REMINDER.to_string(),
        channels: NotificationChannelsScope::All,
        email_envelope: EmailEnvelope {
            subject,
            is_subject_literal: true,
            template_type: Some("IncidentOwnerUnresolvedReminder.hbs".to_string()),
            vars,
            body: None,
            language: prefs.language,
        },
        sms_message: build_notification_sms(&reminder_sentence),
        call_message: reminder_call_message(&reminder_sentence),
        push_title: format!("Reminder: Incident {number_label} is still open"),
        push_body,
        push_url: Some(view_link),
        whatsapp: Some(whatsapp),
        telegram_html: None,
        workspace_markdown: None,
        about: NotificationAbout {
            project_id: Some(project_id),
            user_id: Some(user_id),
            incident_id: Some(incident_id),
            ..NotificationAbout::default()
        },
    })
}

/// What reminding owner `user_id` that alert `alert_id` is still open sends them
/// (`AlertOwnerUnresolvedReminder`), as [`build_incident_reminder_request_by_id`] does for an
/// incident.
#[allow(clippy::too_many_arguments)]
pub async fn build_alert_reminder_request_by_id(
    pool: &PgPool,
    base_url: &str,
    project_id: Uuid,
    alert_id: Uuid,
    user_id: Uuid,
    is_project_owner: bool,
    now: DateTime<Utc>,
) -> Option<SendUserNotificationRequest> {
    let row = sqlx::query(
        r#"SELECT a."title", a."description",
                  a."alertNumber", a."alertNumberWithPrefix", a."createdAt",
                  st."name" AS "stateName", st."color" AS "stateColor",
                  sev."name" AS "sevName", sev."color" AS "sevColor",
                  a."seriesLabels"
           FROM "Alert" a
           LEFT JOIN "AlertState" st ON st."_id" = a."currentAlertStateId" AND st."deletedAt" IS NULL
           LEFT JOIN "AlertSeverity" sev ON sev."_id" = a."alertSeverityId" AND sev."deletedAt" IS NULL
           WHERE a."_id" = $1 AND a."projectId" = $2 AND a."deletedAt" IS NULL"#,
    )
    .bind(alert_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten()?;

    let title: String = row.try_get("title").unwrap_or_default();
    let description_md = row
        .try_get::<Option<String>, _>("description")
        .ok()
        .flatten()
        .unwrap_or_default();
    let number_label = format_number_label(
        row.try_get::<Option<String>, _>("alertNumberWithPrefix")
            .ok()
            .flatten(),
        row.try_get::<Option<i32>, _>("alertNumber").ok().flatten(),
    );
    let state_name = row
        .try_get::<Option<String>, _>("stateName")
        .ok()
        .flatten()
        .unwrap_or_else(|| "Open".to_string());
    let state_color = row
        .try_get::<Option<String>, _>("stateColor")
        .ok()
        .flatten()
        .unwrap_or_else(|| "#ef4444".to_string());
    let sev_name = row
        .try_get::<Option<String>, _>("sevName")
        .ok()
        .flatten()
        .unwrap_or_else(|| "Unspecified".to_string());
    let sev_color = row
        .try_get::<Option<String>, _>("sevColor")
        .ok()
        .flatten()
        .unwrap_or_else(|| "#ef4444".to_string());
    let series_labels: Option<Value> = row.try_get("seriesLabels").ok().flatten();
    let created_at = row
        .try_get::<Option<DateTime<Utc>>, _>("createdAt")
        .ok()
        .flatten()
        .unwrap_or(now);

    let open_duration = format_open_duration((now - created_at).num_seconds());
    let prefs = load_user_locale_prefs(pool, user_id).await;
    let view_link = format!("{base_url}/dashboard/{project_id}/alerts/{alert_id}");
    let subject = format!("[Reminder] Alert {number_label} is still {state_name} - {title}");
    let reminder_sentence = format!(
        "Reminder: Alert {number_label} ({title}) is still {state_name} and has been open for {open_duration}."
    );
    let push_body = format!("{title} is still {state_name}. Open for {open_duration}.");

    let mut vars = Map::new();
    vars.insert("alertTitle".to_string(), Value::String(title.clone()));
    vars.insert(
        "alertNumber".to_string(),
        Value::String(number_label.clone()),
    );
    vars.insert(
        "alertDescription".to_string(),
        Value::String(render_safe_markdown(&description_md)),
    );
    vars.insert(
        "currentState".to_string(),
        Value::String(state_name.clone()),
    );
    vars.insert("currentStateColor".to_string(), Value::String(state_color));
    vars.insert(
        "currentStateTextColor".to_string(),
        Value::String("#ffffff".to_string()),
    );
    vars.insert("alertSeverity".to_string(), Value::String(sev_name));
    vars.insert("alertSeverityColor".to_string(), Value::String(sev_color));
    vars.insert(
        "alertSeverityTextColor".to_string(),
        Value::String("#ffffff".to_string()),
    );
    let resources_affected = affected_resources::text_for_alert(
        pool,
        project_id,
        alert_id,
        series_labels.as_ref().and_then(Value::as_object),
        "None",
    )
    .await;
    vars.insert(
        "resourcesAffected".to_string(),
        Value::String(resources_affected),
    );
    vars.insert(
        "createdAt".to_string(),
        Value::String(format_user_time(created_at, &prefs)),
    );
    vars.insert(
        "openDuration".to_string(),
        Value::String(open_duration.clone()),
    );
    vars.insert(
        "alertViewLink".to_string(),
        Value::String(view_link.clone()),
    );
    set_push_entity(&mut vars, "alert", alert_id);
    if !is_project_owner {
        vars.insert("isOwner".to_string(), Value::String("true".to_string()));
    }

    let whatsapp = build_whatsapp_payload(
        WhatsAppTemplateId::AlertReminderOwnerNotification,
        &[
            ("alert_number", strip_leading_hash(&number_label)),
            ("alert_title", title.clone()),
            ("alert_state", state_name),
            ("elapsed_time", open_duration.clone()),
            ("alert_link", view_link.clone()),
        ],
    );

    Some(SendUserNotificationRequest {
        project_id,
        user_id,
        event_type: EVENT_ALERT_REMINDER.to_string(),
        channels: NotificationChannelsScope::All,
        email_envelope: EmailEnvelope {
            subject,
            is_subject_literal: true,
            template_type: Some("AlertOwnerUnresolvedReminder.hbs".to_string()),
            vars,
            body: None,
            language: prefs.language,
        },
        sms_message: build_notification_sms(&reminder_sentence),
        call_message: reminder_call_message(&reminder_sentence),
        push_title: format!("Reminder: Alert {number_label} is still open"),
        push_body,
        push_url: Some(view_link),
        whatsapp: Some(whatsapp),
        telegram_html: None,
        workspace_markdown: None,
        about: NotificationAbout {
            project_id: Some(project_id),
            user_id: Some(user_id),
            alert_id: Some(alert_id),
            ..NotificationAbout::default()
        },
    })
}

/// What reminding owner `user_id` that scheduled maintenance event `sm_id` is still open sends
/// them (`ScheduledMaintenanceOwnerUnresolvedReminder`), as
/// [`build_incident_reminder_request_by_id`] does for an incident.
#[allow(clippy::too_many_arguments)]
pub async fn build_scheduled_maintenance_reminder_request_by_id(
    pool: &PgPool,
    base_url: &str,
    project_id: Uuid,
    sm_id: Uuid,
    user_id: Uuid,
    is_project_owner: bool,
    now: DateTime<Utc>,
) -> Option<SendUserNotificationRequest> {
    let row = sqlx::query(
        r#"SELECT sm."title", sm."description",
                  sm."scheduledMaintenanceNumber", sm."scheduledMaintenanceNumberWithPrefix",
                  sm."startsAt", sm."createdAt",
                  st."name" AS "stateName", st."color" AS "stateColor"
           FROM "ScheduledMaintenance" sm
           LEFT JOIN "ScheduledMaintenanceState" st
             ON st."_id" = sm."currentScheduledMaintenanceStateId" AND st."deletedAt" IS NULL
           WHERE sm."_id" = $1 AND sm."projectId" = $2 AND sm."deletedAt" IS NULL"#,
    )
    .bind(sm_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten()?;

    let title: String = row.try_get("title").unwrap_or_default();
    let description_md = row
        .try_get::<Option<String>, _>("description")
        .ok()
        .flatten()
        .unwrap_or_default();
    let number_label = format_number_label(
        row.try_get::<Option<String>, _>("scheduledMaintenanceNumberWithPrefix")
            .ok()
            .flatten(),
        row.try_get::<Option<i32>, _>("scheduledMaintenanceNumber")
            .ok()
            .flatten(),
    );
    let state_name = row
        .try_get::<Option<String>, _>("stateName")
        .ok()
        .flatten()
        .unwrap_or_else(|| "Scheduled".to_string());
    let state_color = row
        .try_get::<Option<String>, _>("stateColor")
        .ok()
        .flatten()
        .unwrap_or_else(|| "#3b82f6".to_string());
    // Open since it started, when it has; since it was created, before.
    let opened_at = row
        .try_get::<Option<DateTime<Utc>>, _>("startsAt")
        .ok()
        .flatten()
        .filter(|starts_at| *starts_at < now)
        .or_else(|| {
            row.try_get::<Option<DateTime<Utc>>, _>("createdAt")
                .ok()
                .flatten()
        })
        .unwrap_or(now);

    let open_duration = format_open_duration((now - opened_at).num_seconds());
    let affected =
        affected_resources::text_for_scheduled_maintenance(pool, project_id, sm_id, "None").await;
    let prefs = load_user_locale_prefs(pool, user_id).await;
    let view_link =
        format!("{base_url}/dashboard/{project_id}/scheduled-maintenance-events/{sm_id}");
    let subject =
        format!("[Reminder] Scheduled Maintenance {number_label} is still {state_name} - {title}");
    let reminder_sentence = format!(
        "Reminder: Scheduled maintenance {number_label} ({title}) is still {state_name} and has been open for {open_duration}."
    );
    let push_body = format!("{title} is still {state_name}. Open for {open_duration}.");

    let mut vars = Map::new();
    vars.insert(
        "scheduledMaintenanceTitle".to_string(),
        Value::String(title.clone()),
    );
    vars.insert(
        "scheduledMaintenanceNumber".to_string(),
        Value::String(number_label.clone()),
    );
    vars.insert(
        "scheduledMaintenanceDescription".to_string(),
        Value::String(render_safe_markdown(&description_md)),
    );
    vars.insert(
        "currentState".to_string(),
        Value::String(state_name.clone()),
    );
    vars.insert("currentStateColor".to_string(), Value::String(state_color));
    vars.insert(
        "currentStateTextColor".to_string(),
        Value::String("#ffffff".to_string()),
    );
    vars.insert("resourcesAffected".to_string(), Value::String(affected));
    vars.insert(
        "openedAt".to_string(),
        Value::String(format_user_time(opened_at, &prefs)),
    );
    vars.insert(
        "openDuration".to_string(),
        Value::String(open_duration.clone()),
    );
    vars.insert(
        "scheduledMaintenanceViewLink".to_string(),
        Value::String(view_link.clone()),
    );
    set_push_entity(&mut vars, "scheduledMaintenance", sm_id);
    if !is_project_owner {
        vars.insert("isOwner".to_string(), Value::String("true".to_string()));
    }

    let whatsapp = build_whatsapp_payload(
        WhatsAppTemplateId::ScheduledMaintenanceReminderOwnerNotification,
        &[
            ("event_number", strip_leading_hash(&number_label)),
            ("event_title", title.clone()),
            ("event_state", state_name),
            ("elapsed_time", open_duration.clone()),
            ("event_link", view_link.clone()),
        ],
    );

    Some(SendUserNotificationRequest {
        project_id,
        user_id,
        event_type: EVENT_SCHEDULED_MAINTENANCE_REMINDER.to_string(),
        channels: NotificationChannelsScope::All,
        email_envelope: EmailEnvelope {
            subject,
            is_subject_literal: true,
            template_type: Some("ScheduledMaintenanceOwnerUnresolvedReminder.hbs".to_string()),
            vars,
            body: None,
            language: prefs.language,
        },
        sms_message: build_notification_sms(&reminder_sentence),
        call_message: reminder_call_message(&reminder_sentence),
        push_title: format!("Reminder: Scheduled Maintenance {number_label} is still open"),
        push_body,
        push_url: Some(view_link),
        whatsapp: Some(whatsapp),
        telegram_html: None,
        workspace_markdown: None,
        about: NotificationAbout {
            project_id: Some(project_id),
            user_id: Some(user_id),
            scheduled_maintenance_id: Some(sm_id),
            ..NotificationAbout::default()
        },
    })
}

// ============================================================================
// The incident member added notification
// ============================================================================

async fn build_incident_member_added_request_by_id(
    pool: &PgPool,
    base_url: &str,
    project_id: Uuid,
    member_row_id: Uuid,
    user_id: Uuid,
) -> Option<SendUserNotificationRequest> {
    let row = sqlx::query(
        r#"SELECT m."incidentId", m."userId",
                  i."title", i."description", i."incidentNumber", i."incidentNumberWithPrefix",
                  p."name" AS "projectName",
                  r."name" AS "roleName",
                  st."name" AS "stateName", st."color" AS "stateColor",
                  sev."name" AS "sevName", sev."color" AS "sevColor"
           FROM "IncidentMember" m
           INNER JOIN "Incident" i ON i."_id" = m."incidentId" AND i."deletedAt" IS NULL
           LEFT JOIN "Project" p ON p."_id" = m."projectId" AND p."deletedAt" IS NULL
           LEFT JOIN "IncidentRole" r ON r."_id" = m."incidentRoleId" AND r."deletedAt" IS NULL
           LEFT JOIN "IncidentState" st ON st."_id" = i."currentIncidentStateId" AND st."deletedAt" IS NULL
           LEFT JOIN "IncidentSeverity" sev ON sev."_id" = i."incidentSeverityId" AND sev."deletedAt" IS NULL
           WHERE m."_id" = $1 AND m."projectId" = $2 AND m."deletedAt" IS NULL"#,
    )
    .bind(member_row_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten()?;

    let incident_id: Uuid = row.try_get("incidentId").ok()?;
    let title: String = row.try_get("title").unwrap_or_default();
    let description_md = row
        .try_get::<Option<String>, _>("description")
        .ok()
        .flatten()
        .unwrap_or_default();
    let number_label = format_number_label(
        row.try_get::<Option<String>, _>("incidentNumberWithPrefix")
            .ok()
            .flatten(),
        row.try_get::<Option<i32>, _>("incidentNumber")
            .ok()
            .flatten(),
    );
    let project_name = row
        .try_get::<Option<String>, _>("projectName")
        .ok()
        .flatten()
        .unwrap_or_else(|| "OneUptime".to_string());
    let role_name = row
        .try_get::<Option<String>, _>("roleName")
        .ok()
        .flatten()
        .unwrap_or_else(|| "Responder".to_string());
    let state_name = row
        .try_get::<Option<String>, _>("stateName")
        .ok()
        .flatten()
        .unwrap_or_else(|| "Open".to_string());
    let state_color = row
        .try_get::<Option<String>, _>("stateColor")
        .ok()
        .flatten()
        .unwrap_or_else(|| "#ef4444".to_string());
    let sev_name = row
        .try_get::<Option<String>, _>("sevName")
        .ok()
        .flatten()
        .unwrap_or_else(|| "Unspecified".to_string());
    let sev_color = row
        .try_get::<Option<String>, _>("sevColor")
        .ok()
        .flatten()
        .unwrap_or_else(|| "#ef4444".to_string());
    let affected =
        affected_resources::text_for_incident(pool, project_id, incident_id, "None").await;
    let prefs = load_user_locale_prefs(pool, user_id).await;

    let view_link = format!("{base_url}/dashboard/{project_id}/incidents/{incident_id}");
    let subject = format!("[Incident {number_label}] - You have been assigned as {role_name}");
    let mut vars = Map::new();
    vars.insert("incidentTitle".to_string(), Value::String(title.clone()));
    vars.insert(
        "incidentNumber".to_string(),
        Value::String(number_label.clone()),
    );
    vars.insert("incidentRole".to_string(), Value::String(role_name.clone()));
    vars.insert("projectName".to_string(), Value::String(project_name));
    vars.insert("preheader".to_string(), Value::String(subject.clone()));
    vars.insert("currentState".to_string(), Value::String(state_name));
    vars.insert("currentStateColor".to_string(), Value::String(state_color));
    vars.insert(
        "currentStateTextColor".to_string(),
        Value::String("#ffffff".to_string()),
    );
    vars.insert("incidentSeverity".to_string(), Value::String(sev_name));
    vars.insert(
        "incidentSeverityColor".to_string(),
        Value::String(sev_color),
    );
    vars.insert(
        "incidentSeverityTextColor".to_string(),
        Value::String("#ffffff".to_string()),
    );
    vars.insert("resourcesAffected".to_string(), Value::String(affected));
    vars.insert(
        "incidentDescription".to_string(),
        Value::String(render_safe_markdown(&description_md)),
    );
    vars.insert(
        "incidentViewLink".to_string(),
        Value::String(view_link.clone()),
    );
    set_push_entity(&mut vars, "incident", incident_id);

    let whatsapp = build_whatsapp_payload(
        WhatsAppTemplateId::IncidentMemberAddedNotification,
        &[
            ("incident_role", role_name.clone()),
            ("incident_number", strip_leading_hash(&number_label)),
            ("incident_title", title.clone()),
            ("incident_link", view_link.clone()),
        ],
    );

    Some(SendUserNotificationRequest {
        project_id,
        user_id,
        event_type: EVENT_INCIDENT_MEMBER_ADDED.to_string(),
        channels: NotificationChannelsScope::All,
        email_envelope: EmailEnvelope {
            subject: subject.clone(),
            is_subject_literal: true,
            template_type: Some("IncidentMemberAdded.hbs".to_string()),
            vars,
            body: None,
            language: prefs.language,
        },
        sms_message: format!(
            "OneUptime: You have been assigned as {role_name} on incident {number_label} ({title}). View: {view_link}"
        ),
        call_message: format!(
            "This is a notification from OneUptime. You have been assigned as {role_name} on incident {number_label}, {title}."
        ),
        push_title: subject,
        push_body: format!("Role: {role_name} - {title}"),
        push_url: Some(view_link),
        whatsapp: Some(whatsapp),
        telegram_html: None,
        workspace_markdown: None,
        about: NotificationAbout {
            project_id: Some(project_id),
            user_id: Some(user_id),
            incident_id: Some(incident_id),
            ..NotificationAbout::default()
        },
    })
}

async fn send_incident_member_added_emails(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
    now: DateTime<Utc>,
) -> Result<u64, HandlerError> {
    let rows = sqlx::query(
        r#"SELECT "_id", "projectId", "incidentId", "userId"
           FROM "IncidentMember"
           WHERE "deletedAt" IS NULL AND "isMemberNotified" = FALSE
           ORDER BY "createdAt" ASC
           LIMIT $1"#,
    )
    .bind(BATCH_LIMIT)
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?;

    let notif_service = UserNotificationService::from_executor_deps(deps);
    let base_url = deps.public_base_url();
    let mut processed = 0u64;

    for row in rows {
        if deadline.has_passed() {
            break;
        }
        let member_row_id: Uuid = row.try_get("_id").map_err(failed)?;
        let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
        let incident_id: Uuid = row.try_get("incidentId").map_err(failed)?;
        let user_id: Uuid = row.try_get("userId").map_err(failed)?;
        processed = processed.saturating_add(1);

        // Seed default email setting for member-added if missing so new members receive mail unless opted out.
        let _ = UserNotificationService::ensure_default_email_notification_setting(
            &deps.pool,
            project_id,
            user_id,
            EVENT_INCIDENT_MEMBER_ADDED,
        )
        .await;

        let Some(req) = build_incident_member_added_request_by_id(
            &deps.pool,
            &base_url,
            project_id,
            member_row_id,
            user_id,
        )
        .await
        else {
            mark_bool_column_true(
                &deps.pool,
                "IncidentMember",
                "isMemberNotified",
                member_row_id,
                now,
            )
            .await?;
            continue;
        };

        let outcome = deliver_to_owner(
            &deps.pool,
            &notif_service,
            &DeliveryRowParams {
                project_id,
                kind: OwnerNotificationKind::IncidentMemberAdded.as_str(),
                resource_id: incident_id,
                event_id: member_row_id,
                occurrence: 1,
                user_id,
                is_project_owner: false,
                writes_feed: true,
                now,
            },
            &req,
        )
        .await;

        if let Some(did) = outcome.delivered_id() {
            finish_owner_feed(
                &deps.pool,
                Some(FeedTarget::Incident),
                project_id,
                incident_id,
                &[did],
                "Incident member assignment notification sent.",
                now,
            )
            .await;
        }

        if !outcome.is_transport_failure() {
            mark_bool_column_true(
                &deps.pool,
                "IncidentMember",
                "isMemberNotified",
                member_row_id,
                now,
            )
            .await?;
        }
    }

    Ok(processed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_65_owner_notification_jobs_have_real_delivery_handlers() {
        let jobs = all_owner_notification_jobs();
        assert_eq!(jobs.len(), 65, "expected 65 owner notification jobs");
        // The unresolved reminders are sent by `ou_domain_incidents`, and only by it.
        let missing: Vec<String> = jobs
            .iter()
            .filter(|j| {
                !is_supported_owner_job(&j.job_name)
                    && !crate::catalog::is_run_by_a_domain_crate(&j.job_name)
            })
            .map(|j| j.job_name.clone())
            .collect();
        assert!(
            missing.is_empty(),
            "jobs missing real delivery handlers: {missing:?}"
        );
        let elsewhere: Vec<&str> = jobs
            .iter()
            .map(|j| j.job_name.as_str())
            .filter(|name| !is_supported_owner_job(name))
            .collect();
        assert_eq!(
            elsewhere,
            [
                "IncidentOwner:SendUnresolvedReminderNotification",
                "AlertOwner:SendUnresolvedReminderNotification",
                "ScheduledMaintenanceOwner:SendUnresolvedReminderNotification",
            ]
        );
    }

    #[test]
    fn owner_added_specs_have_40_unique_entries_and_distinct_event_types() {
        use crate::executors::owner_added::{find_owner_added_spec_by_job, OWNER_ADDED_SPECS};
        use crate::user_notifications::{EVENT_ALERT_OWNER_ADDED, EVENT_INCIDENT_OWNER_ADDED};
        assert_eq!(OWNER_ADDED_SPECS.len(), 40);
        let job_names: HashSet<&str> = OWNER_ADDED_SPECS.iter().map(|s| s.job_name).collect();
        assert_eq!(job_names.len(), 40);
        let inc = find_owner_added_spec_by_job("IncidentOwner:SendOwnerAddedEmail");
        assert_eq!(inc.map(|s| s.event_type), Some(EVENT_INCIDENT_OWNER_ADDED));
        let alert = find_owner_added_spec_by_job("AlertOwner:SendOwnerAddedEmail");
        assert_eq!(alert.map(|s| s.event_type), Some(EVENT_ALERT_OWNER_ADDED));
    }

    #[test]
    fn render_safe_markdown_neutralizes_raw_script_and_formats_markdown() {
        let html = render_safe_markdown("**Outage** <script>alert(1)</script>");
        assert!(html.contains("Outage"));
        assert!(!html.contains("<script>"));
    }
}
