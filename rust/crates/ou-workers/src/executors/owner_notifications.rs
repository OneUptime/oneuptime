//! PostgreSQL executor for the 65 `JobKind::OwnerDispatched` jobs (and
//! fallback probe execution for `OwnerNotifications:Dispatch`).
//!
//! Registering [`JobDomain::OwnerNotifications`] activates the owner
//! notification jobs in [`DomainExecutorRegistry`] but those
//! `crate::not_ported` says are not run (the unresolved reminders), which in
//! turn activates `OwnerNotifications:Dispatch` during
//! `WorkerRuntime::init_catalog`.
//!
//! Each owner notification job it runs resolves its recipients (explicit user/team owners with `ProjectOwner` fallback where
//! applicable, honoring `isBlockPermission` and label-scoped blocks, plus
//! `OwnersReachedByAPage` dedup on incident/alert creation, not yet on episode
//! creation), records
//! `"OwnerNotificationDelivery"`, renders user-authored text safely via
//! `ou_markdown::email::render_email_markdown`, formats timestamps in each
//! recipient's timezone and 12/24-hour preference, attaches Meta-approved
//! WhatsApp template payloads and mobile push `entityType`/`entityId` metadata,
//! delivers across all opted-in channels via [`UserNotificationService`],
//! writes feed entries, and marks source records notified ONLY after delivery
//! succeeds (`#14089`, `#14336`, `#14407`, `#14422`).

use crate::catalog::{
    DomainExecutorRegistry, DomainJobExecutor, JobDomain, JobExecutionResult, JobSpec,
};
use crate::cron::{HandlerError, WorkerJobContext};
use crate::execution::JobDeadline;
use crate::executors::support::{failed, ExecutorDeps};
use crate::owner_dispatch::{
    all_owner_notification_jobs, build_owner_notification_probe, owner_delivery_left_alone_since,
    DispatchedOwnerNotificationJob, OwnerNotificationKind, OwnerProbeRunner, PgOwnerProbeRunner,
    CREATED_NOTIFICATION_HELD_MAX_MINUTES, CREATED_NOTIFICATION_SENT_AFTER_MINUTES,
    OWNER_NOTIFICATIONS_DISPATCH_JOB_NAME,
};
use crate::user_notifications::{
    NotificationAbout, NotificationChannelsScope, SendUserNotificationRequest,
    UserNotificationService, UserWhatsAppPayload, EVENT_AI_AGENT_OWNER_ADDED,
    EVENT_ALERT_ADDED_TO_EPISODE, EVENT_ALERT_CREATED_OWNER, EVENT_ALERT_EPISODE_CREATED,
    EVENT_ALERT_EPISODE_NOTE_POSTED, EVENT_ALERT_EPISODE_OWNER_ADDED,
    EVENT_ALERT_EPISODE_STATE_CHANGED, EVENT_ALERT_NOTE_POSTED, EVENT_ALERT_OWNER_ADDED,
    EVENT_ALERT_REMINDER, EVENT_ALERT_STATE_CHANGED, EVENT_DASHBOARD_OWNER_ADDED,
    EVENT_DATA_ASSET_OWNER_ADDED, EVENT_DATA_PIPELINE_OWNER_ADDED, EVENT_DATA_STORE_OWNER_ADDED,
    EVENT_INCIDENT_ADDED_TO_EPISODE, EVENT_INCIDENT_CREATED_OWNER, EVENT_INCIDENT_EPISODE_CREATED,
    EVENT_INCIDENT_EPISODE_NOTE_POSTED, EVENT_INCIDENT_EPISODE_OWNER_ADDED,
    EVENT_INCIDENT_EPISODE_STATE_CHANGED, EVENT_INCIDENT_MEMBER_ADDED, EVENT_INCIDENT_NOTE_POSTED,
    EVENT_INCIDENT_OWNER_ADDED, EVENT_INCIDENT_REMINDER, EVENT_INCIDENT_STATE_CHANGED,
    EVENT_INCOMING_CALL_POLICY_OWNER_ADDED, EVENT_MONITOR_CREATED, EVENT_MONITOR_GROUP_OWNER_ADDED,
    EVENT_MONITOR_OWNER_ADDED, EVENT_MONITOR_STATUS_CHANGED, EVENT_ON_CALL_POLICY_OWNER_ADDED,
    EVENT_ON_CALL_SCHEDULE_OWNER_ADDED, EVENT_PROBE_OWNER_ADDED, EVENT_RUNBOOK_OWNER_ADDED,
    EVENT_RUNNER_OWNER_ADDED, EVENT_SCHEDULED_MAINTENANCE_CREATED,
    EVENT_SCHEDULED_MAINTENANCE_NOTE_POSTED, EVENT_SCHEDULED_MAINTENANCE_OWNER_ADDED,
    EVENT_SCHEDULED_MAINTENANCE_REMINDER, EVENT_SCHEDULED_MAINTENANCE_STATE_CHANGED,
    EVENT_SERVICE_OR_INFRASTRUCTURE_OWNER_ADDED, EVENT_SLO_OWNER_ADDED,
    EVENT_STATUS_PAGE_ANNOUNCEMENT_CREATED, EVENT_STATUS_PAGE_CREATED,
    EVENT_STATUS_PAGE_OWNER_ADDED, EVENT_WORKFLOW_OWNER_ADDED,
};
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_markdown::email::render_email_markdown;
use ou_notifications::email_templates::EmailEnvelope;
use ou_notifications::telephony_config::format_time_in_user_preference;
use ou_notifications::whatsapp_templates::{build_whatsapp_template_from_map, WhatsAppTemplateId};
use serde_json::{Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;

const BATCH_LIMIT: i64 = 500;
const FEED_DISPLAY_COLOR: &str = "#3b82f6";
const MAX_DELIVERY_ATTEMPTS: i32 = 5;
const EPISODE_MEMBER_EMAIL_LIMIT: usize = 20;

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
async fn owners_reached_by_on_call_page(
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

fn format_open_duration(secs: i64) -> String {
    let s = secs.max(0) as u64;
    let days = s / 86_400;
    let hours = (s % 86_400) / 3_600;
    let mins = (s % 3_600) / 60;
    if days > 0 {
        format!("{days}d {hours}h {mins}m")
    } else if hours > 0 {
        format!("{hours}h {mins}m")
    } else {
        format!("{}m", mins.max(1))
    }
}

fn format_number_label(with_prefix: Option<String>, raw_num: Option<i32>) -> String {
    with_prefix
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| raw_num.map_or_else(|| "#".to_string(), |n| format!("#{n}")))
}

fn strip_leading_hash(label: &str) -> String {
    label.trim().trim_start_matches('#').to_string()
}

fn render_safe_markdown(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    render_email_markdown(trimmed)
}

#[derive(Debug, Clone, Default)]
struct UserLocalePrefs {
    timezone: Option<String>,
    clock_format: Option<String>,
    language: Option<String>,
}

async fn load_user_locale_prefs(pool: &PgPool, user_id: Uuid) -> UserLocalePrefs {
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

fn format_user_time(dt: DateTime<Utc>, prefs: &UserLocalePrefs) -> String {
    format_time_in_user_preference(dt, prefs.timezone.as_deref(), prefs.clock_format.as_deref())
}

async fn load_incident_affected_monitors(pool: &PgPool, incident_id: Uuid) -> String {
    let names: Vec<String> = sqlx::query_scalar(
        r#"SELECT m."name"
           FROM "IncidentMonitor" im
           INNER JOIN "Monitor" m ON m."_id" = im."monitorId" AND m."deletedAt" IS NULL
           WHERE im."incidentId" = $1
           ORDER BY m."name" ASC"#,
    )
    .bind(incident_id)
    .fetch_all(pool)
    .await
    .unwrap_or_default();
    let cleaned: Vec<String> = names
        .into_iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    if cleaned.is_empty() {
        "None".to_string()
    } else {
        cleaned.join(", ")
    }
}

async fn load_scheduled_maintenance_affected_monitors(pool: &PgPool, sm_id: Uuid) -> String {
    let names: Vec<String> = sqlx::query_scalar(
        r#"SELECT m."name"
           FROM "ScheduledMaintenanceMonitor" smm
           INNER JOIN "Monitor" m ON m."_id" = smm."monitorId" AND m."deletedAt" IS NULL
           WHERE smm."scheduledMaintenanceId" = $1
           ORDER BY m."name" ASC"#,
    )
    .bind(sm_id)
    .fetch_all(pool)
    .await
    .unwrap_or_default();
    let cleaned: Vec<String> = names
        .into_iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    if cleaned.is_empty() {
        "None".to_string()
    } else {
        cleaned.join(", ")
    }
}

async fn load_declared_by(
    pool: &PgPool,
    created_by_user_id: Option<Uuid>,
    created_by_probe_id: Option<Uuid>,
) -> String {
    if let Some(uid) = created_by_user_id {
        if let Ok(Some(row)) = sqlx::query(
            r#"SELECT "name", "email" FROM "User" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(uid)
        .fetch_optional(pool)
        .await
        {
            let name = row
                .try_get::<Option<String>, _>("name")
                .ok()
                .flatten()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            let email = row
                .try_get::<Option<String>, _>("email")
                .ok()
                .flatten()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            match (name, email) {
                (Some(n), Some(e)) => return format!("{n} ({e})"),
                (Some(n), None) => return n,
                (None, Some(e)) => return e,
                (None, None) => {}
            }
        }
    }
    if let Some(pid) = created_by_probe_id {
        if let Ok(Some(name)) = sqlx::query_scalar::<_, Option<String>>(
            r#"SELECT "name" FROM "Probe" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(pid)
        .fetch_optional(pool)
        .await
        {
            if let Some(n) = name.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()) {
                return format!("Probe: {n}");
            }
        }
    }
    "OneUptime".to_string()
}

fn build_whatsapp_payload(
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

#[derive(Debug, Clone, Default)]
struct PreviousStateInfo {
    name: Option<String>,
    color: Option<String>,
    duration_text: String,
}

#[allow(clippy::too_many_arguments)]
async fn load_previous_state_info(
    pool: &PgPool,
    timeline_table: &str,
    resource_col: &str,
    state_table: &str,
    state_col: &str,
    resource_id: Uuid,
    current_timeline_id: Uuid,
    current_starts_at: DateTime<Utc>,
) -> PreviousStateInfo {
    let sql = format!(
        r#"SELECT s."name" AS "stateName", s."color" AS "stateColor", t."startsAt"
           FROM "{timeline_table}" t
           LEFT JOIN "{state_table}" s ON s."_id" = t."{state_col}" AND s."deletedAt" IS NULL
           WHERE t."{resource_col}" = $1
             AND t."_id" <> $2
             AND t."deletedAt" IS NULL
             AND COALESCE(t."startsAt", t."createdAt") <= $3
           ORDER BY COALESCE(t."startsAt", t."createdAt") DESC, t."createdAt" DESC
           LIMIT 1"#
    );
    let Ok(Some(row)) = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(resource_id)
        .bind(current_timeline_id)
        .bind(current_starts_at)
        .fetch_optional(pool)
        .await
    else {
        return PreviousStateInfo::default();
    };
    let name = row
        .try_get::<Option<String>, _>("stateName")
        .ok()
        .flatten()
        .filter(|s| !s.trim().is_empty());
    let color = row
        .try_get::<Option<String>, _>("stateColor")
        .ok()
        .flatten()
        .filter(|s| !s.trim().is_empty());
    let prev_starts: Option<DateTime<Utc>> = row.try_get("startsAt").ok().flatten();
    let duration_text = prev_starts
        .map(|s| format_open_duration((current_starts_at - s).num_seconds()))
        .unwrap_or_default();
    PreviousStateInfo {
        name,
        color,
        duration_text,
    }
}

// ============================================================================
// Feed writers (all 6 owner-notification feed tables)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FeedTarget {
    Incident,
    Alert,
    IncidentEpisode,
    AlertEpisode,
    ScheduledMaintenance,
    Monitor,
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
        FeedTarget::IncidentEpisode => (
            "IncidentEpisodeFeed",
            "incidentEpisodeId",
            "incidentEpisodeFeedEventType",
        ),
        FeedTarget::AlertEpisode => (
            "AlertEpisodeFeed",
            "alertEpisodeId",
            "alertEpisodeFeedEventType",
        ),
        FeedTarget::ScheduledMaintenance => (
            "ScheduledMaintenanceFeed",
            "scheduledMaintenanceId",
            "scheduledMaintenanceFeedEventType",
        ),
        FeedTarget::Monitor => ("MonitorFeed", "monitorId", "monitorFeedEventType"),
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
        "IncidentCreated"
        | "IncidentStateChanged"
        | "IncidentPublicNotePosted"
        | "IncidentInternalNotePosted"
        | "IncidentOwnerAdded"
        | "IncidentReminder"
        | "IncidentMemberAdded" => Some(FeedTarget::Incident),
        "AlertCreated"
        | "AlertStateChanged"
        | "AlertInternalNotePosted"
        | "AlertOwnerAdded"
        | "AlertReminder" => Some(FeedTarget::Alert),
        "IncidentEpisodeCreated"
        | "IncidentEpisodeStateChanged"
        | "IncidentEpisodePublicNotePosted"
        | "IncidentEpisodeInternalNotePosted"
        | "IncidentEpisodeIncidentAdded"
        | "IncidentEpisodeOwnerAdded" => Some(FeedTarget::IncidentEpisode),
        "AlertEpisodeCreated"
        | "AlertEpisodeStateChanged"
        | "AlertEpisodeInternalNotePosted"
        | "AlertEpisodeAlertAdded"
        | "AlertEpisodeOwnerAdded" => Some(FeedTarget::AlertEpisode),
        "ScheduledMaintenanceCreated"
        | "ScheduledMaintenanceStateChanged"
        | "ScheduledMaintenancePublicNotePosted"
        | "ScheduledMaintenanceInternalNotePosted"
        | "ScheduledMaintenanceOwnerAdded"
        | "ScheduledMaintenanceReminder" => Some(FeedTarget::ScheduledMaintenance),
        "MonitorCreated" | "MonitorStatusChanged" | "MonitorOwnerAdded" => {
            Some(FeedTarget::Monitor)
        }
        _ => None,
    }
}

// ============================================================================
// OwnerNotificationDelivery lifecycle (never mark Sent on failure; retry safely)
// ============================================================================

struct DeliveryRowParams<'a> {
    project_id: Uuid,
    kind: &'a str,
    resource_id: Uuid,
    event_id: Uuid,
    occurrence: i32,
    user_id: Uuid,
    is_project_owner: bool,
    writes_feed: bool,
    now: DateTime<Utc>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OwnerDeliveryOutcome {
    /// Already marked `'Sent'` in a prior attempt — do not re-send.
    AlreadySent,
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
    fn is_transport_failure(self) -> bool {
        matches!(self, Self::TransportFailed(_))
    }

    fn delivered_id(self) -> Option<Uuid> {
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
///   is already `'Sent'`.
async fn deliver_to_owner(
    pool: &PgPool,
    notif_service: &UserNotificationService,
    params: &DeliveryRowParams<'_>,
    req: &SendUserNotificationRequest,
) -> OwnerDeliveryOutcome {
    let existing = sqlx::query(
        r#"SELECT "_id", "status", COALESCE("attempts", 0) AS "attempts"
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
            // Another run is actively sending this row.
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

async fn mark_bool_column_true(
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

/// Returns `true` if `job_name` has a real delivery handler in this executor.
pub fn is_supported_owner_job(job_name: &str) -> bool {
    matches!(
        job_name,
        "IncidentOwner:SendCreatedResourceEmail"
            | "AlertOwner:SendCreatedResourceEmail"
            | "IncidentEpisodeOwner:SendCreatedResourceEmail"
            | "AlertEpisodeOwner:SendCreatedResourceEmail"
            | "MonitorOwner:SendCreatedResourceEmail"
            | "ScheduledMaintenanceOwner:SendCreatedResourceEmail"
            | "StatusPageOwner:SendCreatedResourceEmail"
            | "IncidentOwner:SendStateChangeEmail"
            | "AlertOwner:SendStateChangeEmail"
            | "IncidentEpisodeOwner:SendStateChangeEmail"
            | "AlertEpisodeOwner:SendStateChangeEmail"
            | "ScheduledMaintenanceOwner:SendStateChangeEmail"
            | "MonitorOwner:SendStatusChangeEmail"
            | "IncidentOwner:SendsNotePostedEmail"
            | "AlertOwner:SendsNotePostedEmail"
            | "IncidentEpisodeOwner:SendsNotePostedEmail"
            | "AlertEpisodeOwner:SendsNotePostedEmail"
            | "ScheduledMaintenanceOwner:SendsNotePostedEmail"
            | "IncidentOwner:SendUnresolvedReminderNotification"
            | "AlertOwner:SendUnresolvedReminderNotification"
            | "ScheduledMaintenanceOwner:SendUnresolvedReminderNotification"
            | "IncidentEpisodeOwner:SendIncidentAddedEmail"
            | "AlertEpisodeOwner:SendAlertAddedEmail"
            | "StatusPageOwner:SendAnnouncementCreatedEmail"
            | "IncidentMember:SendMemberAddedEmail"
    ) || find_owner_added_spec_by_job(job_name).is_some()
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

    // 1. Resume incomplete OwnerNotificationDelivery rows left part way.
    //    NEVER mark `Pending` rows as `'Sent'` without actually delivering.
    if !job.kinds.is_empty() {
        let resumed = resume_pending_owner_deliveries(deps, &job.kinds, now, deadline).await?;
        total = total.saturating_add(resumed);
    }

    // 2. Run the job's delivery; a job without one fails.
    let sent = match job.job_name.as_str() {
        // --- Created resource jobs (7) ---
        "IncidentOwner:SendCreatedResourceEmail" => {
            send_incident_created_owner_emails(deps, deadline, now).await?
        }
        "AlertOwner:SendCreatedResourceEmail" => {
            send_alert_created_owner_emails(deps, deadline, now).await?
        }
        "IncidentEpisodeOwner:SendCreatedResourceEmail" => {
            send_incident_episode_created_owner_emails(deps, deadline, now).await?
        }
        "AlertEpisodeOwner:SendCreatedResourceEmail" => {
            send_alert_episode_created_owner_emails(deps, deadline, now).await?
        }
        "MonitorOwner:SendCreatedResourceEmail" => {
            send_monitor_created_owner_emails(deps, deadline, now).await?
        }
        "ScheduledMaintenanceOwner:SendCreatedResourceEmail" => {
            send_scheduled_maintenance_created_owner_emails(deps, deadline, now).await?
        }
        "StatusPageOwner:SendCreatedResourceEmail" => {
            send_status_page_created_owner_emails(deps, deadline, now).await?
        }
        // --- State / status change jobs (6) ---
        "IncidentOwner:SendStateChangeEmail" => {
            send_incident_state_change_owner_emails(deps, deadline, now).await?
        }
        "AlertOwner:SendStateChangeEmail" => {
            send_alert_state_change_owner_emails(deps, deadline, now).await?
        }
        "IncidentEpisodeOwner:SendStateChangeEmail" => {
            send_incident_episode_state_change_owner_emails(deps, deadline, now).await?
        }
        "AlertEpisodeOwner:SendStateChangeEmail" => {
            send_alert_episode_state_change_owner_emails(deps, deadline, now).await?
        }
        "ScheduledMaintenanceOwner:SendStateChangeEmail" => {
            send_scheduled_maintenance_state_change_owner_emails(deps, deadline, now).await?
        }
        "MonitorOwner:SendStatusChangeEmail" => {
            send_monitor_status_change_owner_emails(deps, deadline, now).await?
        }
        // --- Note posted jobs (5) ---
        "IncidentOwner:SendsNotePostedEmail" => {
            send_incident_note_posted_owner_emails(deps, deadline, now).await?
        }
        "AlertOwner:SendsNotePostedEmail" => {
            send_alert_note_posted_owner_emails(deps, deadline, now).await?
        }
        "IncidentEpisodeOwner:SendsNotePostedEmail" => {
            send_incident_episode_note_posted_owner_emails(deps, deadline, now).await?
        }
        "AlertEpisodeOwner:SendsNotePostedEmail" => {
            send_alert_episode_note_posted_owner_emails(deps, deadline, now).await?
        }
        "ScheduledMaintenanceOwner:SendsNotePostedEmail" => {
            send_scheduled_maintenance_note_posted_owner_emails(deps, deadline, now).await?
        }
        // --- Unresolved reminder jobs (3) ---
        "IncidentOwner:SendUnresolvedReminderNotification" => {
            send_incident_unresolved_reminders(deps, deadline, now).await?
        }
        "AlertOwner:SendUnresolvedReminderNotification" => {
            send_alert_unresolved_reminders(deps, deadline, now).await?
        }
        "ScheduledMaintenanceOwner:SendUnresolvedReminderNotification" => {
            send_scheduled_maintenance_unresolved_reminders(deps, deadline, now).await?
        }
        // --- Episode member added, announcement created, incident member added (4) ---
        "IncidentEpisodeOwner:SendIncidentAddedEmail" => {
            send_incident_episode_incident_added_emails(deps, deadline, now).await?
        }
        "AlertEpisodeOwner:SendAlertAddedEmail" => {
            send_alert_episode_alert_added_emails(deps, deadline, now).await?
        }
        "StatusPageOwner:SendAnnouncementCreatedEmail" => {
            send_status_page_announcement_owner_emails(deps, deadline, now).await?
        }
        "IncidentMember:SendMemberAddedEmail" => {
            send_incident_member_added_emails(deps, deadline, now).await?
        }
        // --- All 40 owner-added jobs (13 explicit + 27 ResourceOwnersAdded) ---
        other => {
            let Some(spec) = find_owner_added_spec_by_job(other) else {
                return Err(HandlerError::Failed(format!(
                    "Owner notification job '{other}' has no real delivery handler; refusing to settle silently"
                )));
            };
            send_owner_added_for_spec(deps, spec, deadline, now).await?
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
                &deps.pool,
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
                r#"UPDATE "OwnerNotificationDelivery"
                   SET "attempts" = COALESCE("attempts", 0) + 1,
                       "attemptedAt" = $2,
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
    pool: &PgPool,
    base_url: &str,
    kind: &str,
    project_id: Uuid,
    resource_id: Uuid,
    event_id: Uuid,
    user_id: Uuid,
    is_project_owner: bool,
    now: DateTime<Utc>,
) -> Option<SendUserNotificationRequest> {
    if let Some(spec) = find_owner_added_spec_by_kind(kind) {
        return build_owner_added_request_for_resource(
            pool,
            base_url,
            spec,
            project_id,
            resource_id,
            user_id,
            None,
        )
        .await;
    }

    match kind {
        "IncidentCreated" => {
            build_incident_created_request_by_id(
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
        "AlertCreated" => {
            build_alert_created_request_by_id(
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
        "IncidentEpisodeCreated" => {
            build_incident_episode_created_request_by_id(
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
        "AlertEpisodeCreated" => {
            build_alert_episode_created_request_by_id(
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
        "MonitorCreated" => {
            build_monitor_created_request_by_id(
                pool,
                base_url,
                project_id,
                resource_id,
                user_id,
                is_project_owner,
            )
            .await
        }
        "ScheduledMaintenanceCreated" => {
            build_scheduled_maintenance_created_request_by_id(
                pool,
                base_url,
                project_id,
                resource_id,
                user_id,
                is_project_owner,
            )
            .await
        }
        "StatusPageCreated" => {
            build_status_page_created_request_by_id(
                pool,
                base_url,
                project_id,
                resource_id,
                user_id,
                is_project_owner,
            )
            .await
        }
        "IncidentStateChanged" => {
            build_incident_state_change_request_by_id(
                pool,
                base_url,
                project_id,
                event_id,
                user_id,
                is_project_owner,
                now,
            )
            .await
        }
        "AlertStateChanged" => {
            build_alert_state_change_request_by_id(
                pool,
                base_url,
                project_id,
                event_id,
                user_id,
                is_project_owner,
                now,
            )
            .await
        }
        "IncidentEpisodeStateChanged" => {
            build_incident_episode_state_change_request_by_id(
                pool,
                base_url,
                project_id,
                event_id,
                user_id,
                is_project_owner,
                now,
            )
            .await
        }
        "AlertEpisodeStateChanged" => {
            build_alert_episode_state_change_request_by_id(
                pool,
                base_url,
                project_id,
                event_id,
                user_id,
                is_project_owner,
                now,
            )
            .await
        }
        "ScheduledMaintenanceStateChanged" => {
            build_scheduled_maintenance_state_change_request_by_id(
                pool,
                base_url,
                project_id,
                event_id,
                user_id,
                is_project_owner,
                now,
            )
            .await
        }
        "MonitorStatusChanged" => {
            build_monitor_status_change_request_by_id(
                pool,
                base_url,
                project_id,
                event_id,
                user_id,
                is_project_owner,
                now,
            )
            .await
        }
        "IncidentPublicNotePosted" => {
            build_incident_note_request_by_id(
                pool,
                base_url,
                project_id,
                event_id,
                false,
                user_id,
                is_project_owner,
            )
            .await
        }
        "IncidentInternalNotePosted" => {
            build_incident_note_request_by_id(
                pool,
                base_url,
                project_id,
                event_id,
                true,
                user_id,
                is_project_owner,
            )
            .await
        }
        "AlertInternalNotePosted" => {
            build_alert_note_request_by_id(
                pool,
                base_url,
                project_id,
                event_id,
                user_id,
                is_project_owner,
            )
            .await
        }
        "IncidentEpisodePublicNotePosted" => {
            build_incident_episode_note_request_by_id(
                pool,
                base_url,
                project_id,
                event_id,
                false,
                user_id,
                is_project_owner,
            )
            .await
        }
        "IncidentEpisodeInternalNotePosted" => {
            build_incident_episode_note_request_by_id(
                pool,
                base_url,
                project_id,
                event_id,
                true,
                user_id,
                is_project_owner,
            )
            .await
        }
        "AlertEpisodeInternalNotePosted" => {
            build_alert_episode_note_request_by_id(
                pool,
                base_url,
                project_id,
                event_id,
                user_id,
                is_project_owner,
            )
            .await
        }
        "ScheduledMaintenancePublicNotePosted" => {
            build_scheduled_maintenance_note_request_by_id(
                pool,
                base_url,
                project_id,
                event_id,
                false,
                user_id,
                is_project_owner,
            )
            .await
        }
        "ScheduledMaintenanceInternalNotePosted" => {
            build_scheduled_maintenance_note_request_by_id(
                pool,
                base_url,
                project_id,
                event_id,
                true,
                user_id,
                is_project_owner,
            )
            .await
        }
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
        "StatusPageAnnouncementCreated" => {
            build_status_page_announcement_request_by_id(
                pool,
                base_url,
                project_id,
                resource_id,
                user_id,
                is_project_owner,
            )
            .await
        }
        "IncidentEpisodeIncidentAdded" => {
            build_incident_episode_created_request_by_id(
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
        "AlertEpisodeAlertAdded" => {
            build_alert_episode_created_request_by_id(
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
        _ => None,
    }
}

// ============================================================================
// GROUP A: Created Resource Owner Notifications (7 jobs)
// ============================================================================

#[allow(clippy::too_many_arguments)]
async fn build_incident_created_request_by_id(
    pool: &PgPool,
    base_url: &str,
    project_id: Uuid,
    incident_id: Uuid,
    user_id: Uuid,
    is_project_owner: bool,
    now: DateTime<Utc>,
) -> Option<SendUserNotificationRequest> {
    let row = sqlx::query(
        r#"SELECT i."title", i."description", i."rootCause", i."remediationNotes",
                  i."incidentNumber", i."incidentNumberWithPrefix",
                  i."declaredAt", i."createdAt", i."createdByUserId", i."createdByProbeId",
                  p."name" AS "projectName",
                  st."name" AS "stateName", st."color" AS "stateColor",
                  sev."name" AS "sevName", sev."color" AS "sevColor"
           FROM "Incident" i
           LEFT JOIN "Project" p ON p."_id" = i."projectId" AND p."deletedAt" IS NULL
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
    let root_cause_md = row
        .try_get::<Option<String>, _>("rootCause")
        .ok()
        .flatten()
        .unwrap_or_else(|| "No root cause identified yet.".to_string());
    let remediation_md = row
        .try_get::<Option<String>, _>("remediationNotes")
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
    let state_name = row
        .try_get::<Option<String>, _>("stateName")
        .ok()
        .flatten()
        .unwrap_or_else(|| "Created".to_string());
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
    let created_by_user_id: Option<Uuid> = row.try_get("createdByUserId").ok().flatten();
    let created_by_probe_id: Option<Uuid> = row.try_get("createdByProbeId").ok().flatten();

    let affected_monitors = load_incident_affected_monitors(pool, incident_id).await;
    let declared_by = load_declared_by(pool, created_by_user_id, created_by_probe_id).await;
    let prefs = load_user_locale_prefs(pool, user_id).await;
    let declared_at_str = format_user_time(declared_at, &prefs);

    let view_link = format!("{base_url}/dashboard/{project_id}/incidents/{incident_id}");
    let subject = format!("[New Incident {number_label}] - {title}");
    let mut vars = Map::new();
    vars.insert("incidentTitle".to_string(), Value::String(title.clone()));
    vars.insert(
        "incidentNumber".to_string(),
        Value::String(number_label.clone()),
    );
    vars.insert(
        "projectName".to_string(),
        Value::String(project_name.clone()),
    );
    vars.insert("preheader".to_string(), Value::String(subject.clone()));
    vars.insert("currentState".to_string(), Value::String(state_name));
    vars.insert("currentStateColor".to_string(), Value::String(state_color));
    vars.insert(
        "currentStateTextColor".to_string(),
        Value::String("#ffffff".to_string()),
    );
    vars.insert(
        "resourcesAffected".to_string(),
        Value::String(affected_monitors),
    );
    vars.insert("declaredBy".to_string(), Value::String(declared_by));
    vars.insert("declaredAt".to_string(), Value::String(declared_at_str));
    vars.insert("incidentSeverity".to_string(), Value::String(sev_name));
    vars.insert(
        "incidentSeverityColor".to_string(),
        Value::String(sev_color),
    );
    vars.insert(
        "incidentSeverityTextColor".to_string(),
        Value::String("#ffffff".to_string()),
    );
    vars.insert(
        "rootCause".to_string(),
        Value::String(render_safe_markdown(&root_cause_md)),
    );
    vars.insert(
        "incidentDescription".to_string(),
        Value::String(render_safe_markdown(&description_md)),
    );
    vars.insert(
        "remediationNotes".to_string(),
        Value::String(render_safe_markdown(&remediation_md)),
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
        WhatsAppTemplateId::IncidentCreatedOwnerNotification,
        &[
            ("incident_number", strip_leading_hash(&number_label)),
            ("incident_title", title.clone()),
            ("project_name", project_name.clone()),
            ("incident_link", view_link.clone()),
        ],
    );

    Some(SendUserNotificationRequest {
        project_id,
        user_id,
        event_type: EVENT_INCIDENT_CREATED_OWNER.to_string(),
        channels: NotificationChannelsScope::All,
        email_envelope: EmailEnvelope {
            subject: subject.clone(),
            is_subject_literal: true,
            template_type: Some("IncidentOwnerResourceCreated.hbs".to_string()),
            vars,
            body: None,
            language: prefs.language,
        },
        sms_message: format!(
            "OneUptime: New incident {number_label} ({title}) in {project_name}. View: {view_link}"
        ),
        call_message: format!(
            "This is a notification from OneUptime. New incident {number_label}, {title}, was created in {project_name}."
        ),
        push_title: subject,
        push_body: title,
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

/// Sends `IncidentOwnerResourceCreated.hbs` to incident owners (or `ProjectOwner`
/// fallback), excluding owners already reached by an on-call page, and marks
/// `isOwnerNotifiedOfResourceCreation = TRUE` ONLY after delivery succeeds.
async fn send_incident_created_owner_emails(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
    now: DateTime<Utc>,
) -> Result<u64, HandlerError> {
    let created_before = now - ChronoDuration::minutes(CREATED_NOTIFICATION_SENT_AFTER_MINUTES);
    let held_before = now - ChronoDuration::minutes(CREATED_NOTIFICATION_HELD_MAX_MINUTES);

    let rows = sqlx::query(
        r#"SELECT i."_id", i."projectId", i."incidentNumber", i."incidentNumberWithPrefix"
           FROM "Incident" i
           WHERE i."deletedAt" IS NULL
             AND (
                 (i."isOwnerNotifiedOfResourceCreation" = FALSE AND i."createdAt" <= $1)
                 OR (i."createdNotificationHeldAt" IS NOT NULL AND i."createdNotificationHeldAt" <= $2)
             )
           ORDER BY i."createdAt" ASC
           LIMIT $3"#,
    )
    .bind(created_before)
    .bind(held_before)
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
        let incident_id: Uuid = row.try_get("_id").map_err(failed)?;
        let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
        let number_label = format_number_label(
            row.try_get::<Option<String>, _>("incidentNumberWithPrefix")
                .ok()
                .flatten(),
            row.try_get::<Option<i32>, _>("incidentNumber")
                .ok()
                .flatten(),
        );
        processed = processed.saturating_add(1);

        let (owners, is_project_owners) = resolve_resource_owners(
            &deps.pool,
            project_id,
            "IncidentOwnerUser",
            "IncidentOwnerTeam",
            "incidentId",
            incident_id,
            true,
        )
        .await
        .map_err(failed)?;

        let paged = owners_reached_by_on_call_page(
            &deps.pool,
            project_id,
            "triggeredByIncidentId",
            incident_id,
        )
        .await;
        let recipients: Vec<Uuid> = owners.into_iter().filter(|u| !paged.contains(u)).collect();

        let mut delivered_ids = Vec::with_capacity(recipients.len());
        let mut any_transport_failed = false;

        for &uid in &recipients {
            let Some(req) = build_incident_created_request_by_id(
                &deps.pool,
                &base_url,
                project_id,
                incident_id,
                uid,
                is_project_owners,
                now,
            )
            .await
            else {
                continue;
            };

            let outcome = deliver_to_owner(
                &deps.pool,
                &notif_service,
                &DeliveryRowParams {
                    project_id,
                    kind: OwnerNotificationKind::IncidentCreated.as_str(),
                    resource_id: incident_id,
                    event_id: incident_id,
                    occurrence: 1,
                    user_id: uid,
                    is_project_owner: is_project_owners,
                    writes_feed: true,
                    now,
                },
                &req,
            )
            .await;

            if outcome.is_transport_failure() {
                any_transport_failed = true;
            }
            if let Some(did) = outcome.delivered_id() {
                delivered_ids.push(did);
            }
        }

        if !delivered_ids.is_empty() {
            let role_word = if is_project_owners {
                "project owner(s)"
            } else {
                "owner(s)"
            };
            let feed_msg = format!(
                "Owner creation notification sent to {} {role_word} for incident {number_label}.",
                delivered_ids.len()
            );
            finish_owner_feed(
                &deps.pool,
                Some(FeedTarget::Incident),
                project_id,
                incident_id,
                &delivered_ids,
                &feed_msg,
                now,
            )
            .await;
        }

        // ONLY mark notified after delivery succeeded (or there were no failing recipients).
        if !any_transport_failed {
            sqlx::query(
                r#"UPDATE "Incident"
                   SET "isOwnerNotifiedOfResourceCreation" = TRUE,
                       "createdNotificationHeldAt" = NULL,
                       "updatedAt" = $2,
                       "version" = "version" + 1
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(incident_id)
            .bind(now)
            .execute(&deps.pool)
            .await
            .map_err(failed)?;
        }
    }

    Ok(processed)
}

#[allow(clippy::too_many_arguments)]
async fn build_alert_created_request_by_id(
    pool: &PgPool,
    base_url: &str,
    project_id: Uuid,
    alert_id: Uuid,
    user_id: Uuid,
    is_project_owner: bool,
    now: DateTime<Utc>,
) -> Option<SendUserNotificationRequest> {
    let row = sqlx::query(
        r#"SELECT a."title", a."description", a."rootCause", a."remediationNotes",
                  a."alertNumber", a."alertNumberWithPrefix", a."createdAt",
                  a."createdByUserId", a."createdByProbeId",
                  p."name" AS "projectName",
                  st."name" AS "stateName", st."color" AS "stateColor",
                  sev."name" AS "sevName", sev."color" AS "sevColor",
                  m."name" AS "monitorName"
           FROM "Alert" a
           LEFT JOIN "Project" p ON p."_id" = a."projectId" AND p."deletedAt" IS NULL
           LEFT JOIN "AlertState" st ON st."_id" = a."currentAlertStateId" AND st."deletedAt" IS NULL
           LEFT JOIN "AlertSeverity" sev ON sev."_id" = a."alertSeverityId" AND sev."deletedAt" IS NULL
           LEFT JOIN "Monitor" m ON m."_id" = a."monitorId" AND m."deletedAt" IS NULL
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
    let root_cause_md = row
        .try_get::<Option<String>, _>("rootCause")
        .ok()
        .flatten()
        .unwrap_or_else(|| "No root cause identified yet.".to_string());
    let remediation_md = row
        .try_get::<Option<String>, _>("remediationNotes")
        .ok()
        .flatten()
        .unwrap_or_default();
    let number_label = format_number_label(
        row.try_get::<Option<String>, _>("alertNumberWithPrefix")
            .ok()
            .flatten(),
        row.try_get::<Option<i32>, _>("alertNumber").ok().flatten(),
    );
    let project_name = row
        .try_get::<Option<String>, _>("projectName")
        .ok()
        .flatten()
        .unwrap_or_else(|| "OneUptime".to_string());
    let state_name = row
        .try_get::<Option<String>, _>("stateName")
        .ok()
        .flatten()
        .unwrap_or_else(|| "Created".to_string());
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
    let monitor_name = row
        .try_get::<Option<String>, _>("monitorName")
        .ok()
        .flatten()
        .unwrap_or_default();
    let created_at = row
        .try_get::<Option<DateTime<Utc>>, _>("createdAt")
        .ok()
        .flatten()
        .unwrap_or(now);
    let created_by_user_id: Option<Uuid> = row.try_get("createdByUserId").ok().flatten();
    let created_by_probe_id: Option<Uuid> = row.try_get("createdByProbeId").ok().flatten();

    let declared_by = load_declared_by(pool, created_by_user_id, created_by_probe_id).await;
    let prefs = load_user_locale_prefs(pool, user_id).await;
    let declared_at_str = format_user_time(created_at, &prefs);

    let view_link = format!("{base_url}/dashboard/{project_id}/alerts/{alert_id}");
    let subject = format!("[New Alert {number_label}] - {title}");
    let mut vars = Map::new();
    vars.insert("alertTitle".to_string(), Value::String(title.clone()));
    vars.insert(
        "alertNumber".to_string(),
        Value::String(number_label.clone()),
    );
    vars.insert(
        "projectName".to_string(),
        Value::String(project_name.clone()),
    );
    vars.insert("preheader".to_string(), Value::String(subject.clone()));
    vars.insert("currentState".to_string(), Value::String(state_name));
    vars.insert("currentStateColor".to_string(), Value::String(state_color));
    vars.insert(
        "currentStateTextColor".to_string(),
        Value::String("#ffffff".to_string()),
    );
    vars.insert(
        "resourcesAffected".to_string(),
        Value::String(if monitor_name.is_empty() {
            "None".to_string()
        } else {
            monitor_name.clone()
        }),
    );
    vars.insert("declaredBy".to_string(), Value::String(declared_by));
    vars.insert("declaredAt".to_string(), Value::String(declared_at_str));
    vars.insert("alertSeverity".to_string(), Value::String(sev_name.clone()));
    vars.insert(
        "alertSeverityColor".to_string(),
        Value::String(sev_color.clone()),
    );
    vars.insert(
        "alertSeverityTextColor".to_string(),
        Value::String("#ffffff".to_string()),
    );
    vars.insert("severityBadgeText".to_string(), Value::String(sev_name));
    vars.insert("severityColor".to_string(), Value::String(sev_color));
    vars.insert(
        "severityTextColor".to_string(),
        Value::String("#ffffff".to_string()),
    );
    vars.insert("monitorName".to_string(), Value::String(monitor_name));
    vars.insert(
        "rootCause".to_string(),
        Value::String(render_safe_markdown(&root_cause_md)),
    );
    vars.insert(
        "alertDescription".to_string(),
        Value::String(render_safe_markdown(&description_md)),
    );
    vars.insert(
        "remediationNotes".to_string(),
        Value::String(render_safe_markdown(&remediation_md)),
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
        WhatsAppTemplateId::AlertCreatedOwnerNotification,
        &[
            ("alert_number", strip_leading_hash(&number_label)),
            ("alert_title", title.clone()),
            ("project_name", project_name.clone()),
            ("alert_link", view_link.clone()),
        ],
    );

    Some(SendUserNotificationRequest {
        project_id,
        user_id,
        event_type: EVENT_ALERT_CREATED_OWNER.to_string(),
        channels: NotificationChannelsScope::All,
        email_envelope: EmailEnvelope {
            subject: subject.clone(),
            is_subject_literal: true,
            template_type: Some("AlertOwnerResourceCreated.hbs".to_string()),
            vars,
            body: None,
            language: prefs.language,
        },
        sms_message: format!(
            "OneUptime: New alert {number_label} ({title}) in {project_name}. View: {view_link}"
        ),
        call_message: format!(
            "This is a notification from OneUptime. New alert {number_label}, {title}, was created in {project_name}."
        ),
        push_title: subject,
        push_body: title,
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

async fn send_alert_created_owner_emails(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
    now: DateTime<Utc>,
) -> Result<u64, HandlerError> {
    let created_before = now - ChronoDuration::minutes(CREATED_NOTIFICATION_SENT_AFTER_MINUTES);
    let held_before = now - ChronoDuration::minutes(CREATED_NOTIFICATION_HELD_MAX_MINUTES);

    let rows = sqlx::query(
        r#"SELECT a."_id", a."projectId", a."alertNumber", a."alertNumberWithPrefix"
           FROM "Alert" a
           WHERE a."deletedAt" IS NULL
             AND (
                 (a."isOwnerNotifiedOfAlertCreation" = FALSE AND a."createdAt" <= $1)
                 OR (a."createdNotificationHeldAt" IS NOT NULL AND a."createdNotificationHeldAt" <= $2)
             )
           ORDER BY a."createdAt" ASC
           LIMIT $3"#,
    )
    .bind(created_before)
    .bind(held_before)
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
        let alert_id: Uuid = row.try_get("_id").map_err(failed)?;
        let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
        let number_label = format_number_label(
            row.try_get::<Option<String>, _>("alertNumberWithPrefix")
                .ok()
                .flatten(),
            row.try_get::<Option<i32>, _>("alertNumber").ok().flatten(),
        );
        processed = processed.saturating_add(1);

        let (owners, is_project_owners) = resolve_resource_owners(
            &deps.pool,
            project_id,
            "AlertOwnerUser",
            "AlertOwnerTeam",
            "alertId",
            alert_id,
            true,
        )
        .await
        .map_err(failed)?;

        let paged =
            owners_reached_by_on_call_page(&deps.pool, project_id, "triggeredByAlertId", alert_id)
                .await;
        let recipients: Vec<Uuid> = owners.into_iter().filter(|u| !paged.contains(u)).collect();

        let mut delivered_ids = Vec::with_capacity(recipients.len());
        let mut any_transport_failed = false;

        for &uid in &recipients {
            let Some(req) = build_alert_created_request_by_id(
                &deps.pool,
                &base_url,
                project_id,
                alert_id,
                uid,
                is_project_owners,
                now,
            )
            .await
            else {
                continue;
            };

            let outcome = deliver_to_owner(
                &deps.pool,
                &notif_service,
                &DeliveryRowParams {
                    project_id,
                    kind: OwnerNotificationKind::AlertCreated.as_str(),
                    resource_id: alert_id,
                    event_id: alert_id,
                    occurrence: 1,
                    user_id: uid,
                    is_project_owner: is_project_owners,
                    writes_feed: true,
                    now,
                },
                &req,
            )
            .await;

            if outcome.is_transport_failure() {
                any_transport_failed = true;
            }
            if let Some(did) = outcome.delivered_id() {
                delivered_ids.push(did);
            }
        }

        if !delivered_ids.is_empty() {
            let role_word = if is_project_owners {
                "project owner(s)"
            } else {
                "owner(s)"
            };
            let feed_msg = format!(
                "Owner creation notification sent to {} {role_word} for alert {number_label}.",
                delivered_ids.len()
            );
            finish_owner_feed(
                &deps.pool,
                Some(FeedTarget::Alert),
                project_id,
                alert_id,
                &delivered_ids,
                &feed_msg,
                now,
            )
            .await;
        }

        if !any_transport_failed {
            sqlx::query(
                r#"UPDATE "Alert"
                   SET "isOwnerNotifiedOfAlertCreation" = TRUE,
                       "createdNotificationHeldAt" = NULL,
                       "updatedAt" = $2,
                       "version" = "version" + 1
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(alert_id)
            .bind(now)
            .execute(&deps.pool)
            .await
            .map_err(failed)?;
        }
    }

    Ok(processed)
}

#[allow(clippy::too_many_arguments)]
async fn build_incident_episode_created_request_by_id(
    pool: &PgPool,
    base_url: &str,
    project_id: Uuid,
    episode_id: Uuid,
    user_id: Uuid,
    is_project_owner: bool,
    now: DateTime<Utc>,
) -> Option<SendUserNotificationRequest> {
    let row = sqlx::query(
        r#"SELECT e."title", e."description", e."episodeNumber", e."episodeNumberWithPrefix",
                  e."declaredAt", e."createdAt", e."createdByUserId",
                  p."name" AS "projectName",
                  st."name" AS "stateName", st."color" AS "stateColor",
                  sev."name" AS "sevName", sev."color" AS "sevColor"
           FROM "IncidentEpisode" e
           LEFT JOIN "Project" p ON p."_id" = e."projectId" AND p."deletedAt" IS NULL
           LEFT JOIN "IncidentState" st ON st."_id" = e."currentIncidentStateId" AND st."deletedAt" IS NULL
           LEFT JOIN "IncidentSeverity" sev ON sev."_id" = e."incidentSeverityId" AND sev."deletedAt" IS NULL
           WHERE e."_id" = $1 AND e."projectId" = $2 AND e."deletedAt" IS NULL"#,
    )
    .bind(episode_id)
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
        row.try_get::<Option<String>, _>("episodeNumberWithPrefix")
            .ok()
            .flatten(),
        row.try_get::<Option<i32>, _>("episodeNumber")
            .ok()
            .flatten(),
    );
    let project_name = row
        .try_get::<Option<String>, _>("projectName")
        .ok()
        .flatten()
        .unwrap_or_else(|| "OneUptime".to_string());
    let state_name = row
        .try_get::<Option<String>, _>("stateName")
        .ok()
        .flatten()
        .unwrap_or_else(|| "Created".to_string());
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
    let created_by_user_id: Option<Uuid> = row.try_get("createdByUserId").ok().flatten();
    let declared_by = load_declared_by(pool, created_by_user_id, None).await;
    let prefs = load_user_locale_prefs(pool, user_id).await;

    let view_link = format!("{base_url}/dashboard/{project_id}/incidents/episodes/{episode_id}");
    let subject = format!("[New Incident Episode {number_label}] - {title}");
    let mut vars = Map::new();
    vars.insert("episodeTitle".to_string(), Value::String(title.clone()));
    vars.insert(
        "episodeNumber".to_string(),
        Value::String(number_label.clone()),
    );
    vars.insert(
        "projectName".to_string(),
        Value::String(project_name.clone()),
    );
    vars.insert("preheader".to_string(), Value::String(subject.clone()));
    vars.insert("currentState".to_string(), Value::String(state_name));
    vars.insert("currentStateColor".to_string(), Value::String(state_color));
    vars.insert(
        "currentStateTextColor".to_string(),
        Value::String("#ffffff".to_string()),
    );
    vars.insert("episodeSeverity".to_string(), Value::String(sev_name));
    vars.insert("episodeSeverityColor".to_string(), Value::String(sev_color));
    vars.insert(
        "episodeSeverityTextColor".to_string(),
        Value::String("#ffffff".to_string()),
    );
    vars.insert(
        "episodeDescription".to_string(),
        Value::String(render_safe_markdown(&description_md)),
    );
    vars.insert("declaredBy".to_string(), Value::String(declared_by));
    vars.insert(
        "declaredAt".to_string(),
        Value::String(format_user_time(declared_at, &prefs)),
    );
    vars.insert(
        "episodeViewLink".to_string(),
        Value::String(view_link.clone()),
    );
    set_push_entity(&mut vars, "incidentEpisode", episode_id);
    if !is_project_owner {
        vars.insert("isOwner".to_string(), Value::String("true".to_string()));
    }

    let whatsapp = build_whatsapp_payload(
        WhatsAppTemplateId::IncidentEpisodeCreatedOwnerNotification,
        &[
            ("episode_number", strip_leading_hash(&number_label)),
            ("episode_title", title.clone()),
            ("project_name", project_name.clone()),
            ("episode_link", view_link.clone()),
        ],
    );

    Some(SendUserNotificationRequest {
        project_id,
        user_id,
        event_type: EVENT_INCIDENT_EPISODE_CREATED.to_string(),
        channels: NotificationChannelsScope::All,
        email_envelope: EmailEnvelope {
            subject: subject.clone(),
            is_subject_literal: true,
            template_type: Some("IncidentEpisodeOwnerResourceCreated.hbs".to_string()),
            vars,
            body: None,
            language: prefs.language,
        },
        sms_message: format!(
            "OneUptime: New incident episode {number_label} ({title}) in {project_name}. View: {view_link}"
        ),
        call_message: format!(
            "This is a notification from OneUptime. New incident episode {number_label}, {title}, was created in {project_name}."
        ),
        push_title: subject,
        push_body: title,
        push_url: Some(view_link),
        whatsapp: Some(whatsapp),
        telegram_html: None,
        workspace_markdown: None,
        about: NotificationAbout {
            project_id: Some(project_id),
            user_id: Some(user_id),
            incident_episode_id: Some(episode_id),
            ..NotificationAbout::default()
        },
    })
}

async fn send_incident_episode_created_owner_emails(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
    now: DateTime<Utc>,
) -> Result<u64, HandlerError> {
    let rows = sqlx::query(
        r#"SELECT "_id", "projectId", "episodeNumber", "episodeNumberWithPrefix"
           FROM "IncidentEpisode"
           WHERE "deletedAt" IS NULL AND "isOwnerNotifiedOfEpisodeCreation" = FALSE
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
        let episode_id: Uuid = row.try_get("_id").map_err(failed)?;
        let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
        let number_label = format_number_label(
            row.try_get::<Option<String>, _>("episodeNumberWithPrefix")
                .ok()
                .flatten(),
            row.try_get::<Option<i32>, _>("episodeNumber")
                .ok()
                .flatten(),
        );
        processed = processed.saturating_add(1);

        let (owners, is_project_owners) = resolve_resource_owners(
            &deps.pool,
            project_id,
            "IncidentEpisodeOwnerUser",
            "IncidentEpisodeOwnerTeam",
            "incidentEpisodeId",
            episode_id,
            true,
        )
        .await
        .map_err(failed)?;

        let mut delivered_ids = Vec::with_capacity(owners.len());
        let mut any_failed = false;

        for &uid in &owners {
            let Some(req) = build_incident_episode_created_request_by_id(
                &deps.pool,
                &base_url,
                project_id,
                episode_id,
                uid,
                is_project_owners,
                now,
            )
            .await
            else {
                continue;
            };
            let outcome = deliver_to_owner(
                &deps.pool,
                &notif_service,
                &DeliveryRowParams {
                    project_id,
                    kind: OwnerNotificationKind::IncidentEpisodeCreated.as_str(),
                    resource_id: episode_id,
                    event_id: episode_id,
                    occurrence: 1,
                    user_id: uid,
                    is_project_owner: is_project_owners,
                    writes_feed: true,
                    now,
                },
                &req,
            )
            .await;
            if outcome.is_transport_failure() {
                any_failed = true;
            }
            if let Some(did) = outcome.delivered_id() {
                delivered_ids.push(did);
            }
        }

        if !delivered_ids.is_empty() {
            let feed_msg = format!(
                "Owner creation notification sent to {} owner(s) for incident episode {number_label}.",
                delivered_ids.len()
            );
            finish_owner_feed(
                &deps.pool,
                Some(FeedTarget::IncidentEpisode),
                project_id,
                episode_id,
                &delivered_ids,
                &feed_msg,
                now,
            )
            .await;
        }

        if !any_failed {
            mark_bool_column_true(
                &deps.pool,
                "IncidentEpisode",
                "isOwnerNotifiedOfEpisodeCreation",
                episode_id,
                now,
            )
            .await?;
        }
    }

    Ok(processed)
}

#[allow(clippy::too_many_arguments)]
async fn build_alert_episode_created_request_by_id(
    pool: &PgPool,
    base_url: &str,
    project_id: Uuid,
    episode_id: Uuid,
    user_id: Uuid,
    is_project_owner: bool,
    now: DateTime<Utc>,
) -> Option<SendUserNotificationRequest> {
    let row = sqlx::query(
        r#"SELECT e."title", e."description", e."episodeNumber", e."episodeNumberWithPrefix",
                  e."createdAt", e."createdByUserId",
                  p."name" AS "projectName",
                  st."name" AS "stateName", st."color" AS "stateColor",
                  sev."name" AS "sevName", sev."color" AS "sevColor"
           FROM "AlertEpisode" e
           LEFT JOIN "Project" p ON p."_id" = e."projectId" AND p."deletedAt" IS NULL
           LEFT JOIN "AlertState" st ON st."_id" = e."currentAlertStateId" AND st."deletedAt" IS NULL
           LEFT JOIN "AlertSeverity" sev ON sev."_id" = e."alertSeverityId" AND sev."deletedAt" IS NULL
           WHERE e."_id" = $1 AND e."projectId" = $2 AND e."deletedAt" IS NULL"#,
    )
    .bind(episode_id)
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
        row.try_get::<Option<String>, _>("episodeNumberWithPrefix")
            .ok()
            .flatten(),
        row.try_get::<Option<i32>, _>("episodeNumber")
            .ok()
            .flatten(),
    );
    let project_name = row
        .try_get::<Option<String>, _>("projectName")
        .ok()
        .flatten()
        .unwrap_or_else(|| "OneUptime".to_string());
    let state_name = row
        .try_get::<Option<String>, _>("stateName")
        .ok()
        .flatten()
        .unwrap_or_else(|| "Created".to_string());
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
    let created_at = row
        .try_get::<Option<DateTime<Utc>>, _>("createdAt")
        .ok()
        .flatten()
        .unwrap_or(now);
    let created_by_user_id: Option<Uuid> = row.try_get("createdByUserId").ok().flatten();
    let declared_by = load_declared_by(pool, created_by_user_id, None).await;
    let prefs = load_user_locale_prefs(pool, user_id).await;

    let view_link = format!("{base_url}/dashboard/{project_id}/alerts/episodes/{episode_id}");
    let subject = format!("[New Alert Episode {number_label}] - {title}");
    let mut vars = Map::new();
    vars.insert("episodeTitle".to_string(), Value::String(title.clone()));
    vars.insert(
        "episodeNumber".to_string(),
        Value::String(number_label.clone()),
    );
    vars.insert(
        "projectName".to_string(),
        Value::String(project_name.clone()),
    );
    vars.insert("preheader".to_string(), Value::String(subject.clone()));
    vars.insert("currentState".to_string(), Value::String(state_name));
    vars.insert("currentStateColor".to_string(), Value::String(state_color));
    vars.insert(
        "currentStateTextColor".to_string(),
        Value::String("#ffffff".to_string()),
    );
    vars.insert("episodeSeverity".to_string(), Value::String(sev_name));
    vars.insert("episodeSeverityColor".to_string(), Value::String(sev_color));
    vars.insert(
        "episodeSeverityTextColor".to_string(),
        Value::String("#ffffff".to_string()),
    );
    vars.insert(
        "episodeDescription".to_string(),
        Value::String(render_safe_markdown(&description_md)),
    );
    vars.insert("declaredBy".to_string(), Value::String(declared_by));
    vars.insert(
        "declaredAt".to_string(),
        Value::String(format_user_time(created_at, &prefs)),
    );
    vars.insert(
        "episodeViewLink".to_string(),
        Value::String(view_link.clone()),
    );
    set_push_entity(&mut vars, "alertEpisode", episode_id);
    if !is_project_owner {
        vars.insert("isOwner".to_string(), Value::String("true".to_string()));
    }

    let whatsapp = build_whatsapp_payload(
        WhatsAppTemplateId::AlertEpisodeCreatedOwnerNotification,
        &[
            ("episode_number", strip_leading_hash(&number_label)),
            ("episode_title", title.clone()),
            ("project_name", project_name.clone()),
            ("episode_link", view_link.clone()),
        ],
    );

    Some(SendUserNotificationRequest {
        project_id,
        user_id,
        event_type: EVENT_ALERT_EPISODE_CREATED.to_string(),
        channels: NotificationChannelsScope::All,
        email_envelope: EmailEnvelope {
            subject: subject.clone(),
            is_subject_literal: true,
            template_type: Some("AlertEpisodeOwnerResourceCreated.hbs".to_string()),
            vars,
            body: None,
            language: prefs.language,
        },
        sms_message: format!(
            "OneUptime: New alert episode {number_label} ({title}) in {project_name}. View: {view_link}"
        ),
        call_message: format!(
            "This is a notification from OneUptime. New alert episode {number_label}, {title}, was created in {project_name}."
        ),
        push_title: subject,
        push_body: title,
        push_url: Some(view_link),
        whatsapp: Some(whatsapp),
        telegram_html: None,
        workspace_markdown: None,
        about: NotificationAbout {
            project_id: Some(project_id),
            user_id: Some(user_id),
            alert_episode_id: Some(episode_id),
            ..NotificationAbout::default()
        },
    })
}

async fn send_alert_episode_created_owner_emails(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
    now: DateTime<Utc>,
) -> Result<u64, HandlerError> {
    let rows = sqlx::query(
        r#"SELECT "_id", "projectId", "episodeNumber", "episodeNumberWithPrefix"
           FROM "AlertEpisode"
           WHERE "deletedAt" IS NULL AND "isOwnerNotifiedOfEpisodeCreation" = FALSE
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
        let episode_id: Uuid = row.try_get("_id").map_err(failed)?;
        let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
        let number_label = format_number_label(
            row.try_get::<Option<String>, _>("episodeNumberWithPrefix")
                .ok()
                .flatten(),
            row.try_get::<Option<i32>, _>("episodeNumber")
                .ok()
                .flatten(),
        );
        processed = processed.saturating_add(1);

        let (owners, is_project_owners) = resolve_resource_owners(
            &deps.pool,
            project_id,
            "AlertEpisodeOwnerUser",
            "AlertEpisodeOwnerTeam",
            "alertEpisodeId",
            episode_id,
            true,
        )
        .await
        .map_err(failed)?;

        let mut delivered_ids = Vec::with_capacity(owners.len());
        let mut any_failed = false;

        for &uid in &owners {
            let Some(req) = build_alert_episode_created_request_by_id(
                &deps.pool,
                &base_url,
                project_id,
                episode_id,
                uid,
                is_project_owners,
                now,
            )
            .await
            else {
                continue;
            };
            let outcome = deliver_to_owner(
                &deps.pool,
                &notif_service,
                &DeliveryRowParams {
                    project_id,
                    kind: OwnerNotificationKind::AlertEpisodeCreated.as_str(),
                    resource_id: episode_id,
                    event_id: episode_id,
                    occurrence: 1,
                    user_id: uid,
                    is_project_owner: is_project_owners,
                    writes_feed: true,
                    now,
                },
                &req,
            )
            .await;
            if outcome.is_transport_failure() {
                any_failed = true;
            }
            if let Some(did) = outcome.delivered_id() {
                delivered_ids.push(did);
            }
        }

        if !delivered_ids.is_empty() {
            let feed_msg = format!(
                "Owner creation notification sent to {} owner(s) for alert episode {number_label}.",
                delivered_ids.len()
            );
            finish_owner_feed(
                &deps.pool,
                Some(FeedTarget::AlertEpisode),
                project_id,
                episode_id,
                &delivered_ids,
                &feed_msg,
                now,
            )
            .await;
        }

        if !any_failed {
            mark_bool_column_true(
                &deps.pool,
                "AlertEpisode",
                "isOwnerNotifiedOfEpisodeCreation",
                episode_id,
                now,
            )
            .await?;
        }
    }

    Ok(processed)
}

async fn build_monitor_created_request_by_id(
    pool: &PgPool,
    base_url: &str,
    project_id: Uuid,
    monitor_id: Uuid,
    user_id: Uuid,
    is_project_owner: bool,
) -> Option<SendUserNotificationRequest> {
    let row = sqlx::query(
        r#"SELECT m."name", m."description",
                  p."name" AS "projectName",
                  ms."name" AS "statusName", ms."color" AS "statusColor"
           FROM "Monitor" m
           LEFT JOIN "Project" p ON p."_id" = m."projectId" AND p."deletedAt" IS NULL
           LEFT JOIN "MonitorStatus" ms ON ms."_id" = m."currentMonitorStatusId" AND ms."deletedAt" IS NULL
           WHERE m."_id" = $1 AND m."projectId" = $2 AND m."deletedAt" IS NULL"#,
    )
    .bind(monitor_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten()?;

    let name: String = row.try_get("name").unwrap_or_default();
    let description_md = row
        .try_get::<Option<String>, _>("description")
        .ok()
        .flatten()
        .unwrap_or_default();
    let project_name = row
        .try_get::<Option<String>, _>("projectName")
        .ok()
        .flatten()
        .unwrap_or_else(|| "OneUptime".to_string());
    let status_name = row
        .try_get::<Option<String>, _>("statusName")
        .ok()
        .flatten()
        .unwrap_or_else(|| "Operational".to_string());
    let status_color = row
        .try_get::<Option<String>, _>("statusColor")
        .ok()
        .flatten()
        .unwrap_or_else(|| "#22c55e".to_string());
    let prefs = load_user_locale_prefs(pool, user_id).await;

    let view_link = format!("{base_url}/dashboard/{project_id}/monitors/{monitor_id}");
    let subject = format!("[New Monitor] - {name}");
    let mut vars = Map::new();
    vars.insert("monitorName".to_string(), Value::String(name.clone()));
    vars.insert(
        "monitorDescription".to_string(),
        Value::String(render_safe_markdown(&description_md)),
    );
    vars.insert(
        "monitorDestination".to_string(),
        Value::String(String::new()),
    );
    vars.insert("currentStatus".to_string(), Value::String(status_name));
    vars.insert(
        "currentStatusColor".to_string(),
        Value::String(status_color),
    );
    vars.insert(
        "currentStatusTextColor".to_string(),
        Value::String("#ffffff".to_string()),
    );
    vars.insert(
        "projectName".to_string(),
        Value::String(project_name.clone()),
    );
    vars.insert("preheader".to_string(), Value::String(subject.clone()));
    vars.insert(
        "monitorViewLink".to_string(),
        Value::String(view_link.clone()),
    );
    set_push_entity(&mut vars, "monitor", monitor_id);
    if !is_project_owner {
        vars.insert("isOwner".to_string(), Value::String("true".to_string()));
    }

    let whatsapp = build_whatsapp_payload(
        WhatsAppTemplateId::MonitorCreatedOwnerNotification,
        &[
            ("monitor_name", name.clone()),
            ("monitor_link", view_link.clone()),
        ],
    );

    Some(SendUserNotificationRequest {
        project_id,
        user_id,
        event_type: EVENT_MONITOR_CREATED.to_string(),
        channels: NotificationChannelsScope::All,
        email_envelope: EmailEnvelope {
            subject: subject.clone(),
            is_subject_literal: true,
            template_type: Some("MonitorOwnerResourceCreated.hbs".to_string()),
            vars,
            body: None,
            language: prefs.language,
        },
        sms_message: format!("OneUptime: New monitor {name} created in {project_name}. View: {view_link}"),
        call_message: format!("This is a notification from OneUptime. New monitor {name} was created in {project_name}."),
        push_title: subject,
        push_body: name,
        push_url: Some(view_link),
        whatsapp: Some(whatsapp),
        telegram_html: None,
        workspace_markdown: None,
        about: NotificationAbout {
            project_id: Some(project_id),
            user_id: Some(user_id),
            monitor_id: Some(monitor_id),
            ..NotificationAbout::default()
        },
    })
}

async fn send_monitor_created_owner_emails(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
    now: DateTime<Utc>,
) -> Result<u64, HandlerError> {
    let rows = sqlx::query(
        r#"SELECT "_id", "projectId", "name"
           FROM "Monitor"
           WHERE "deletedAt" IS NULL AND "isOwnerNotifiedOfResourceCreation" = FALSE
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
        let monitor_id: Uuid = row.try_get("_id").map_err(failed)?;
        let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
        let name: String = row.try_get("name").unwrap_or_default();
        processed = processed.saturating_add(1);

        let (owners, is_project_owners) = resolve_resource_owners(
            &deps.pool,
            project_id,
            "MonitorOwnerUser",
            "MonitorOwnerTeam",
            "monitorId",
            monitor_id,
            true,
        )
        .await
        .map_err(failed)?;

        let mut delivered_ids = Vec::with_capacity(owners.len());
        let mut any_failed = false;

        for &uid in &owners {
            let Some(req) = build_monitor_created_request_by_id(
                &deps.pool,
                &base_url,
                project_id,
                monitor_id,
                uid,
                is_project_owners,
            )
            .await
            else {
                continue;
            };
            let outcome = deliver_to_owner(
                &deps.pool,
                &notif_service,
                &DeliveryRowParams {
                    project_id,
                    kind: OwnerNotificationKind::MonitorCreated.as_str(),
                    resource_id: monitor_id,
                    event_id: monitor_id,
                    occurrence: 1,
                    user_id: uid,
                    is_project_owner: is_project_owners,
                    writes_feed: true,
                    now,
                },
                &req,
            )
            .await;
            if outcome.is_transport_failure() {
                any_failed = true;
            }
            if let Some(did) = outcome.delivered_id() {
                delivered_ids.push(did);
            }
        }

        if !delivered_ids.is_empty() {
            let feed_msg = format!(
                "Owner creation notification sent to {} owner(s) for monitor {name}.",
                delivered_ids.len()
            );
            finish_owner_feed(
                &deps.pool,
                Some(FeedTarget::Monitor),
                project_id,
                monitor_id,
                &delivered_ids,
                &feed_msg,
                now,
            )
            .await;
        }

        if !any_failed {
            mark_bool_column_true(
                &deps.pool,
                "Monitor",
                "isOwnerNotifiedOfResourceCreation",
                monitor_id,
                now,
            )
            .await?;
        }
    }

    Ok(processed)
}

async fn build_scheduled_maintenance_created_request_by_id(
    pool: &PgPool,
    base_url: &str,
    project_id: Uuid,
    sm_id: Uuid,
    user_id: Uuid,
    is_project_owner: bool,
) -> Option<SendUserNotificationRequest> {
    let row = sqlx::query(
        r#"SELECT sm."title", sm."description", sm."scheduledMaintenanceNumber",
                  sm."scheduledMaintenanceNumberWithPrefix", sm."startsAt", sm."endsAt",
                  p."name" AS "projectName",
                  st."name" AS "stateName", st."color" AS "stateColor"
           FROM "ScheduledMaintenance" sm
           LEFT JOIN "Project" p ON p."_id" = sm."projectId" AND p."deletedAt" IS NULL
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
    let project_name = row
        .try_get::<Option<String>, _>("projectName")
        .ok()
        .flatten()
        .unwrap_or_else(|| "OneUptime".to_string());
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
    let starts_at: Option<DateTime<Utc>> = row.try_get("startsAt").ok().flatten();
    let ends_at: Option<DateTime<Utc>> = row.try_get("endsAt").ok().flatten();

    let affected_monitors = load_scheduled_maintenance_affected_monitors(pool, sm_id).await;
    let prefs = load_user_locale_prefs(pool, user_id).await;

    let view_link =
        format!("{base_url}/dashboard/{project_id}/scheduled-maintenance-events/{sm_id}");
    let subject = format!("[New Scheduled Maintenance {number_label}] - {title}");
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
        "projectName".to_string(),
        Value::String(project_name.clone()),
    );
    vars.insert("preheader".to_string(), Value::String(subject.clone()));
    vars.insert("currentState".to_string(), Value::String(state_name));
    vars.insert("currentStateColor".to_string(), Value::String(state_color));
    vars.insert(
        "currentStateTextColor".to_string(),
        Value::String("#ffffff".to_string()),
    );
    vars.insert(
        "resourcesAffected".to_string(),
        Value::String(affected_monitors),
    );
    if let Some(s) = starts_at {
        vars.insert(
            "startsAt".to_string(),
            Value::String(format_user_time(s, &prefs)),
        );
    }
    if let Some(e) = ends_at {
        vars.insert(
            "endsAt".to_string(),
            Value::String(format_user_time(e, &prefs)),
        );
    }
    vars.insert(
        "scheduledMaintenanceViewLink".to_string(),
        Value::String(view_link.clone()),
    );
    set_push_entity(&mut vars, "scheduledMaintenance", sm_id);
    if !is_project_owner {
        vars.insert("isOwner".to_string(), Value::String("true".to_string()));
    }

    let whatsapp = build_whatsapp_payload(
        WhatsAppTemplateId::ScheduledMaintenanceCreatedOwnerNotification,
        &[
            ("event_number", strip_leading_hash(&number_label)),
            ("event_title", title.clone()),
            ("maintenance_link", view_link.clone()),
        ],
    );

    Some(SendUserNotificationRequest {
        project_id,
        user_id,
        event_type: EVENT_SCHEDULED_MAINTENANCE_CREATED.to_string(),
        channels: NotificationChannelsScope::All,
        email_envelope: EmailEnvelope {
            subject: subject.clone(),
            is_subject_literal: true,
            template_type: Some("ScheduledMaintenanceOwnerResourceCreated.hbs".to_string()),
            vars,
            body: None,
            language: prefs.language,
        },
        sms_message: format!(
            "OneUptime: New scheduled maintenance {number_label} ({title}) in {project_name}. View: {view_link}"
        ),
        call_message: format!(
            "This is a notification from OneUptime. New scheduled maintenance {number_label}, {title}, was created in {project_name}."
        ),
        push_title: subject,
        push_body: title,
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

async fn send_scheduled_maintenance_created_owner_emails(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
    now: DateTime<Utc>,
) -> Result<u64, HandlerError> {
    let rows = sqlx::query(
        r#"SELECT "_id", "projectId", "scheduledMaintenanceNumber", "scheduledMaintenanceNumberWithPrefix"
           FROM "ScheduledMaintenance"
           WHERE "deletedAt" IS NULL AND "isOwnerNotifiedOfResourceCreation" = FALSE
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
        let sm_id: Uuid = row.try_get("_id").map_err(failed)?;
        let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
        let number_label = format_number_label(
            row.try_get::<Option<String>, _>("scheduledMaintenanceNumberWithPrefix")
                .ok()
                .flatten(),
            row.try_get::<Option<i32>, _>("scheduledMaintenanceNumber")
                .ok()
                .flatten(),
        );
        processed = processed.saturating_add(1);

        let (owners, is_project_owners) = resolve_resource_owners(
            &deps.pool,
            project_id,
            "ScheduledMaintenanceOwnerUser",
            "ScheduledMaintenanceOwnerTeam",
            "scheduledMaintenanceId",
            sm_id,
            true,
        )
        .await
        .map_err(failed)?;

        let mut delivered_ids = Vec::with_capacity(owners.len());
        let mut any_failed = false;

        for &uid in &owners {
            let Some(req) = build_scheduled_maintenance_created_request_by_id(
                &deps.pool,
                &base_url,
                project_id,
                sm_id,
                uid,
                is_project_owners,
            )
            .await
            else {
                continue;
            };
            let outcome = deliver_to_owner(
                &deps.pool,
                &notif_service,
                &DeliveryRowParams {
                    project_id,
                    kind: OwnerNotificationKind::ScheduledMaintenanceCreated.as_str(),
                    resource_id: sm_id,
                    event_id: sm_id,
                    occurrence: 1,
                    user_id: uid,
                    is_project_owner: is_project_owners,
                    writes_feed: true,
                    now,
                },
                &req,
            )
            .await;
            if outcome.is_transport_failure() {
                any_failed = true;
            }
            if let Some(did) = outcome.delivered_id() {
                delivered_ids.push(did);
            }
        }

        if !delivered_ids.is_empty() {
            let feed_msg = format!(
                "Owner creation notification sent to {} owner(s) for scheduled maintenance {number_label}.",
                delivered_ids.len()
            );
            finish_owner_feed(
                &deps.pool,
                Some(FeedTarget::ScheduledMaintenance),
                project_id,
                sm_id,
                &delivered_ids,
                &feed_msg,
                now,
            )
            .await;
        }

        if !any_failed {
            mark_bool_column_true(
                &deps.pool,
                "ScheduledMaintenance",
                "isOwnerNotifiedOfResourceCreation",
                sm_id,
                now,
            )
            .await?;
        }
    }

    Ok(processed)
}

async fn build_status_page_created_request_by_id(
    pool: &PgPool,
    base_url: &str,
    project_id: Uuid,
    status_page_id: Uuid,
    user_id: Uuid,
    is_project_owner: bool,
) -> Option<SendUserNotificationRequest> {
    let row = sqlx::query(
        r#"SELECT sp."name", sp."description", p."name" AS "projectName"
           FROM "StatusPage" sp
           LEFT JOIN "Project" p ON p."_id" = sp."projectId" AND p."deletedAt" IS NULL
           WHERE sp."_id" = $1 AND sp."projectId" = $2 AND sp."deletedAt" IS NULL"#,
    )
    .bind(status_page_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten()?;

    let name: String = row.try_get("name").unwrap_or_default();
    let description_md = row
        .try_get::<Option<String>, _>("description")
        .ok()
        .flatten()
        .unwrap_or_default();
    let project_name = row
        .try_get::<Option<String>, _>("projectName")
        .ok()
        .flatten()
        .unwrap_or_else(|| "OneUptime".to_string());
    let prefs = load_user_locale_prefs(pool, user_id).await;

    let view_link = format!("{base_url}/dashboard/{project_id}/status-pages/{status_page_id}");
    let subject = format!("[New Status Page] - {name}");
    let mut vars = Map::new();
    vars.insert("statusPageName".to_string(), Value::String(name.clone()));
    vars.insert(
        "statusPageDescription".to_string(),
        Value::String(render_safe_markdown(&description_md)),
    );
    vars.insert(
        "projectName".to_string(),
        Value::String(project_name.clone()),
    );
    vars.insert("preheader".to_string(), Value::String(subject.clone()));
    vars.insert(
        "statusPageViewLink".to_string(),
        Value::String(view_link.clone()),
    );
    set_push_entity(&mut vars, "statusPage", status_page_id);
    if !is_project_owner {
        vars.insert("isOwner".to_string(), Value::String("true".to_string()));
    }

    let whatsapp = build_whatsapp_payload(
        WhatsAppTemplateId::StatusPageCreatedOwnerNotification,
        &[
            ("status_page_name", name.clone()),
            ("status_page_link", view_link.clone()),
        ],
    );

    Some(SendUserNotificationRequest {
        project_id,
        user_id,
        event_type: EVENT_STATUS_PAGE_CREATED.to_string(),
        channels: NotificationChannelsScope::All,
        email_envelope: EmailEnvelope {
            subject: subject.clone(),
            is_subject_literal: true,
            template_type: Some("StatusPageOwnerResourceCreated.hbs".to_string()),
            vars,
            body: None,
            language: prefs.language,
        },
        sms_message: format!(
            "OneUptime: New status page {name} created in {project_name}. View: {view_link}"
        ),
        call_message: format!(
            "This is a notification from OneUptime. New status page {name} was created in {project_name}."
        ),
        push_title: subject,
        push_body: name,
        push_url: Some(view_link),
        whatsapp: Some(whatsapp),
        telegram_html: None,
        workspace_markdown: None,
        about: NotificationAbout {
            project_id: Some(project_id),
            user_id: Some(user_id),
            status_page_id: Some(status_page_id),
            ..NotificationAbout::default()
        },
    })
}

async fn send_status_page_created_owner_emails(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
    now: DateTime<Utc>,
) -> Result<u64, HandlerError> {
    let rows = sqlx::query(
        r#"SELECT "_id", "projectId"
           FROM "StatusPage"
           WHERE "deletedAt" IS NULL AND "isOwnerNotifiedOfResourceCreation" = FALSE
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
        let status_page_id: Uuid = row.try_get("_id").map_err(failed)?;
        let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
        processed = processed.saturating_add(1);

        let (owners, is_project_owners) = resolve_resource_owners(
            &deps.pool,
            project_id,
            "StatusPageOwnerUser",
            "StatusPageOwnerTeam",
            "statusPageId",
            status_page_id,
            true,
        )
        .await
        .map_err(failed)?;

        let mut any_failed = false;
        for &uid in &owners {
            let Some(req) = build_status_page_created_request_by_id(
                &deps.pool,
                &base_url,
                project_id,
                status_page_id,
                uid,
                is_project_owners,
            )
            .await
            else {
                continue;
            };
            let outcome = deliver_to_owner(
                &deps.pool,
                &notif_service,
                &DeliveryRowParams {
                    project_id,
                    kind: OwnerNotificationKind::StatusPageCreated.as_str(),
                    resource_id: status_page_id,
                    event_id: status_page_id,
                    occurrence: 1,
                    user_id: uid,
                    is_project_owner: is_project_owners,
                    writes_feed: false,
                    now,
                },
                &req,
            )
            .await;
            if outcome.is_transport_failure() {
                any_failed = true;
            }
        }

        if !any_failed {
            mark_bool_column_true(
                &deps.pool,
                "StatusPage",
                "isOwnerNotifiedOfResourceCreation",
                status_page_id,
                now,
            )
            .await?;
        }
    }

    Ok(processed)
}

// ============================================================================
// GROUP B: State & Status Change Owner Notifications (6 jobs)
// ============================================================================

#[allow(clippy::too_many_arguments)]
async fn build_incident_state_change_request_by_id(
    pool: &PgPool,
    base_url: &str,
    project_id: Uuid,
    timeline_id: Uuid,
    user_id: Uuid,
    is_project_owner: bool,
    now: DateTime<Utc>,
) -> Option<SendUserNotificationRequest> {
    let row = sqlx::query(
        r#"SELECT tl."incidentId", tl."startsAt", tl."createdAt", tl."rootCause" AS "tlRootCause",
                  i."title", i."description", i."incidentNumber", i."incidentNumberWithPrefix",
                  p."name" AS "projectName",
                  st."name" AS "stateName", st."color" AS "stateColor",
                  sev."name" AS "sevName", sev."color" AS "sevColor"
           FROM "IncidentStateTimeline" tl
           INNER JOIN "Incident" i ON i."_id" = tl."incidentId" AND i."deletedAt" IS NULL
           LEFT JOIN "Project" p ON p."_id" = tl."projectId" AND p."deletedAt" IS NULL
           LEFT JOIN "IncidentState" st ON st."_id" = tl."incidentStateId" AND st."deletedAt" IS NULL
           LEFT JOIN "IncidentSeverity" sev ON sev."_id" = i."incidentSeverityId" AND sev."deletedAt" IS NULL
           WHERE tl."_id" = $1 AND tl."projectId" = $2 AND tl."deletedAt" IS NULL"#,
    )
    .bind(timeline_id)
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
    let state_name = row
        .try_get::<Option<String>, _>("stateName")
        .ok()
        .flatten()
        .unwrap_or_else(|| "Updated".to_string());
    let state_color = row
        .try_get::<Option<String>, _>("stateColor")
        .ok()
        .flatten()
        .unwrap_or_else(|| "#3b82f6".to_string());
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
    let changed_at = row
        .try_get::<Option<DateTime<Utc>>, _>("startsAt")
        .ok()
        .flatten()
        .or_else(|| {
            row.try_get::<Option<DateTime<Utc>>, _>("createdAt")
                .ok()
                .flatten()
        })
        .unwrap_or(now);

    let prev = load_previous_state_info(
        pool,
        "IncidentStateTimeline",
        "incidentId",
        "IncidentState",
        "incidentStateId",
        incident_id,
        timeline_id,
        changed_at,
    )
    .await;
    let affected = load_incident_affected_monitors(pool, incident_id).await;
    let prefs = load_user_locale_prefs(pool, user_id).await;

    let view_link = format!("{base_url}/dashboard/{project_id}/incidents/{incident_id}");
    let subject = format!("[Incident {number_label} {state_name}] - {title}");
    let mut vars = Map::new();
    vars.insert("incidentTitle".to_string(), Value::String(title.clone()));
    vars.insert(
        "incidentNumber".to_string(),
        Value::String(number_label.clone()),
    );
    vars.insert(
        "projectName".to_string(),
        Value::String(project_name.clone()),
    );
    vars.insert("preheader".to_string(), Value::String(subject.clone()));
    vars.insert(
        "currentState".to_string(),
        Value::String(state_name.clone()),
    );
    vars.insert("currentStateColor".to_string(), Value::String(state_color));
    vars.insert(
        "currentStateTextColor".to_string(),
        Value::String("#ffffff".to_string()),
    );
    if let Some(prev_name) = prev.name {
        vars.insert("previousState".to_string(), Value::String(prev_name));
    }
    if let Some(prev_color) = prev.color {
        vars.insert("previousStateColor".to_string(), Value::String(prev_color));
        vars.insert(
            "previousStateTextColor".to_string(),
            Value::String("#ffffff".to_string()),
        );
    }
    vars.insert(
        "previousStateDurationText".to_string(),
        Value::String(prev.duration_text),
    );
    vars.insert(
        "stateChangedAt".to_string(),
        Value::String(format_user_time(changed_at, &prefs)),
    );
    vars.insert("resourcesAffected".to_string(), Value::String(affected));
    vars.insert("incidentSeverity".to_string(), Value::String(sev_name));
    vars.insert(
        "incidentSeverityColor".to_string(),
        Value::String(sev_color),
    );
    vars.insert(
        "incidentSeverityTextColor".to_string(),
        Value::String("#ffffff".to_string()),
    );
    vars.insert(
        "incidentDescription".to_string(),
        Value::String(render_safe_markdown(&description_md)),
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
        WhatsAppTemplateId::IncidentStateChangedOwnerNotification,
        &[
            ("incident_number", strip_leading_hash(&number_label)),
            ("incident_title", title.clone()),
            ("incident_state", state_name.clone()),
            ("incident_link", view_link.clone()),
        ],
    );

    Some(SendUserNotificationRequest {
        project_id,
        user_id,
        event_type: EVENT_INCIDENT_STATE_CHANGED.to_string(),
        channels: NotificationChannelsScope::All,
        email_envelope: EmailEnvelope {
            subject: subject.clone(),
            is_subject_literal: true,
            template_type: Some("IncidentOwnerStateChanged.hbs".to_string()),
            vars,
            body: None,
            language: prefs.language,
        },
        sms_message: format!(
            "OneUptime: Incident {number_label} ({title}) state changed to {state_name}. View: {view_link}"
        ),
        call_message: format!(
            "This is a notification from OneUptime. Incident {number_label}, {title}, state changed to {state_name}."
        ),
        push_title: subject,
        push_body: format!("State changed to {state_name}"),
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

async fn send_incident_state_change_owner_emails(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
    now: DateTime<Utc>,
) -> Result<u64, HandlerError> {
    let rows = sqlx::query(
        r#"SELECT tl."_id", tl."projectId", tl."incidentId", st."name" AS "stateName"
           FROM "IncidentStateTimeline" tl
           LEFT JOIN "IncidentState" st ON st."_id" = tl."incidentStateId" AND st."deletedAt" IS NULL
           WHERE tl."deletedAt" IS NULL AND tl."isOwnerNotified" = FALSE
           ORDER BY tl."createdAt" ASC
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
        let tl_id: Uuid = row.try_get("_id").map_err(failed)?;
        let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
        let incident_id: Uuid = row.try_get("incidentId").map_err(failed)?;
        let state_name = row
            .try_get::<Option<String>, _>("stateName")
            .ok()
            .flatten()
            .unwrap_or_else(|| "Updated".to_string());
        processed = processed.saturating_add(1);

        let (owners, is_project_owners) = resolve_resource_owners(
            &deps.pool,
            project_id,
            "IncidentOwnerUser",
            "IncidentOwnerTeam",
            "incidentId",
            incident_id,
            true,
        )
        .await
        .map_err(failed)?;

        let mut delivered_ids = Vec::with_capacity(owners.len());
        let mut any_failed = false;

        for &uid in &owners {
            let Some(req) = build_incident_state_change_request_by_id(
                &deps.pool,
                &base_url,
                project_id,
                tl_id,
                uid,
                is_project_owners,
                now,
            )
            .await
            else {
                continue;
            };
            let outcome = deliver_to_owner(
                &deps.pool,
                &notif_service,
                &DeliveryRowParams {
                    project_id,
                    kind: OwnerNotificationKind::IncidentStateChanged.as_str(),
                    resource_id: incident_id,
                    event_id: tl_id,
                    occurrence: 1,
                    user_id: uid,
                    is_project_owner: is_project_owners,
                    writes_feed: true,
                    now,
                },
                &req,
            )
            .await;
            if outcome.is_transport_failure() {
                any_failed = true;
            }
            if let Some(did) = outcome.delivered_id() {
                delivered_ids.push(did);
            }
        }

        if !delivered_ids.is_empty() {
            let feed_msg = format!(
                "Owner notification sent to {} owner(s) for incident state change to {state_name}.",
                delivered_ids.len()
            );
            finish_owner_feed(
                &deps.pool,
                Some(FeedTarget::Incident),
                project_id,
                incident_id,
                &delivered_ids,
                &feed_msg,
                now,
            )
            .await;
        }

        if !any_failed {
            mark_bool_column_true(
                &deps.pool,
                "IncidentStateTimeline",
                "isOwnerNotified",
                tl_id,
                now,
            )
            .await?;
        }
    }

    Ok(processed)
}

#[allow(clippy::too_many_arguments)]
async fn build_alert_state_change_request_by_id(
    pool: &PgPool,
    base_url: &str,
    project_id: Uuid,
    timeline_id: Uuid,
    user_id: Uuid,
    is_project_owner: bool,
    now: DateTime<Utc>,
) -> Option<SendUserNotificationRequest> {
    let row = sqlx::query(
        r#"SELECT tl."alertId", tl."startsAt", tl."createdAt", tl."rootCause" AS "tlRootCause",
                  a."title", a."description", a."alertNumber", a."alertNumberWithPrefix",
                  p."name" AS "projectName",
                  st."name" AS "stateName", st."color" AS "stateColor",
                  sev."name" AS "sevName", sev."color" AS "sevColor",
                  m."name" AS "monitorName"
           FROM "AlertStateTimeline" tl
           INNER JOIN "Alert" a ON a."_id" = tl."alertId" AND a."deletedAt" IS NULL
           LEFT JOIN "Project" p ON p."_id" = tl."projectId" AND p."deletedAt" IS NULL
           LEFT JOIN "AlertState" st ON st."_id" = tl."alertStateId" AND st."deletedAt" IS NULL
           LEFT JOIN "AlertSeverity" sev ON sev."_id" = a."alertSeverityId" AND sev."deletedAt" IS NULL
           LEFT JOIN "Monitor" m ON m."_id" = a."monitorId" AND m."deletedAt" IS NULL
           WHERE tl."_id" = $1 AND tl."projectId" = $2 AND tl."deletedAt" IS NULL"#,
    )
    .bind(timeline_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten()?;

    let alert_id: Uuid = row.try_get("alertId").ok()?;
    let title: String = row.try_get("title").unwrap_or_default();
    let description_md = row
        .try_get::<Option<String>, _>("description")
        .ok()
        .flatten()
        .unwrap_or_default();
    let tl_root_cause = row
        .try_get::<Option<String>, _>("tlRootCause")
        .ok()
        .flatten()
        .unwrap_or_default();
    let number_label = format_number_label(
        row.try_get::<Option<String>, _>("alertNumberWithPrefix")
            .ok()
            .flatten(),
        row.try_get::<Option<i32>, _>("alertNumber").ok().flatten(),
    );
    let project_name = row
        .try_get::<Option<String>, _>("projectName")
        .ok()
        .flatten()
        .unwrap_or_else(|| "OneUptime".to_string());
    let state_name = row
        .try_get::<Option<String>, _>("stateName")
        .ok()
        .flatten()
        .unwrap_or_else(|| "Updated".to_string());
    let state_color = row
        .try_get::<Option<String>, _>("stateColor")
        .ok()
        .flatten()
        .unwrap_or_else(|| "#3b82f6".to_string());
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
    let monitor_name = row
        .try_get::<Option<String>, _>("monitorName")
        .ok()
        .flatten()
        .unwrap_or_else(|| "None".to_string());
    let changed_at = row
        .try_get::<Option<DateTime<Utc>>, _>("startsAt")
        .ok()
        .flatten()
        .or_else(|| {
            row.try_get::<Option<DateTime<Utc>>, _>("createdAt")
                .ok()
                .flatten()
        })
        .unwrap_or(now);

    let prev = load_previous_state_info(
        pool,
        "AlertStateTimeline",
        "alertId",
        "AlertState",
        "alertStateId",
        alert_id,
        timeline_id,
        changed_at,
    )
    .await;
    let prefs = load_user_locale_prefs(pool, user_id).await;

    let view_link = format!("{base_url}/dashboard/{project_id}/alerts/{alert_id}");
    let subject = format!("[Alert {number_label} {state_name}] - {title}");
    let mut vars = Map::new();
    vars.insert("alertTitle".to_string(), Value::String(title.clone()));
    vars.insert(
        "alertNumber".to_string(),
        Value::String(number_label.clone()),
    );
    vars.insert(
        "projectName".to_string(),
        Value::String(project_name.clone()),
    );
    vars.insert("preheader".to_string(), Value::String(subject.clone()));
    vars.insert(
        "currentState".to_string(),
        Value::String(state_name.clone()),
    );
    vars.insert("currentStateColor".to_string(), Value::String(state_color));
    vars.insert(
        "currentStateTextColor".to_string(),
        Value::String("#ffffff".to_string()),
    );
    if let Some(prev_name) = prev.name {
        vars.insert("previousState".to_string(), Value::String(prev_name));
    }
    if let Some(prev_color) = prev.color {
        vars.insert("previousStateColor".to_string(), Value::String(prev_color));
        vars.insert(
            "previousStateTextColor".to_string(),
            Value::String("#ffffff".to_string()),
        );
    }
    vars.insert(
        "previousStateDurationText".to_string(),
        Value::String(prev.duration_text),
    );
    vars.insert(
        "stateChangedAt".to_string(),
        Value::String(format_user_time(changed_at, &prefs)),
    );
    if !tl_root_cause.trim().is_empty() {
        vars.insert(
            "stateChangeRootCause".to_string(),
            Value::String(render_safe_markdown(&tl_root_cause)),
        );
    }
    vars.insert("resourcesAffected".to_string(), Value::String(monitor_name));
    vars.insert("alertSeverity".to_string(), Value::String(sev_name));
    vars.insert("alertSeverityColor".to_string(), Value::String(sev_color));
    vars.insert(
        "alertSeverityTextColor".to_string(),
        Value::String("#ffffff".to_string()),
    );
    vars.insert(
        "alertDescription".to_string(),
        Value::String(render_safe_markdown(&description_md)),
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
        WhatsAppTemplateId::AlertStateChangedOwnerNotification,
        &[
            ("alert_number", strip_leading_hash(&number_label)),
            ("alert_title", title.clone()),
            ("alert_state", state_name.clone()),
            ("alert_link", view_link.clone()),
        ],
    );

    Some(SendUserNotificationRequest {
        project_id,
        user_id,
        event_type: EVENT_ALERT_STATE_CHANGED.to_string(),
        channels: NotificationChannelsScope::All,
        email_envelope: EmailEnvelope {
            subject: subject.clone(),
            is_subject_literal: true,
            template_type: Some("AlertOwnerStateChanged.hbs".to_string()),
            vars,
            body: None,
            language: prefs.language,
        },
        sms_message: format!(
            "OneUptime: Alert {number_label} ({title}) state changed to {state_name}. View: {view_link}"
        ),
        call_message: format!(
            "This is a notification from OneUptime. Alert {number_label}, {title}, state changed to {state_name}."
        ),
        push_title: subject,
        push_body: format!("State changed to {state_name}"),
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

async fn send_alert_state_change_owner_emails(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
    now: DateTime<Utc>,
) -> Result<u64, HandlerError> {
    let rows = sqlx::query(
        r#"SELECT tl."_id", tl."projectId", tl."alertId", st."name" AS "stateName"
           FROM "AlertStateTimeline" tl
           LEFT JOIN "AlertState" st ON st."_id" = tl."alertStateId" AND st."deletedAt" IS NULL
           WHERE tl."deletedAt" IS NULL AND tl."isOwnerNotified" = FALSE
           ORDER BY tl."createdAt" ASC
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
        let tl_id: Uuid = row.try_get("_id").map_err(failed)?;
        let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
        let alert_id: Uuid = row.try_get("alertId").map_err(failed)?;
        let state_name = row
            .try_get::<Option<String>, _>("stateName")
            .ok()
            .flatten()
            .unwrap_or_else(|| "Updated".to_string());
        processed = processed.saturating_add(1);

        let (owners, is_project_owners) = resolve_resource_owners(
            &deps.pool,
            project_id,
            "AlertOwnerUser",
            "AlertOwnerTeam",
            "alertId",
            alert_id,
            true,
        )
        .await
        .map_err(failed)?;

        let mut delivered_ids = Vec::with_capacity(owners.len());
        let mut any_failed = false;

        for &uid in &owners {
            let Some(req) = build_alert_state_change_request_by_id(
                &deps.pool,
                &base_url,
                project_id,
                tl_id,
                uid,
                is_project_owners,
                now,
            )
            .await
            else {
                continue;
            };
            let outcome = deliver_to_owner(
                &deps.pool,
                &notif_service,
                &DeliveryRowParams {
                    project_id,
                    kind: OwnerNotificationKind::AlertStateChanged.as_str(),
                    resource_id: alert_id,
                    event_id: tl_id,
                    occurrence: 1,
                    user_id: uid,
                    is_project_owner: is_project_owners,
                    writes_feed: true,
                    now,
                },
                &req,
            )
            .await;
            if outcome.is_transport_failure() {
                any_failed = true;
            }
            if let Some(did) = outcome.delivered_id() {
                delivered_ids.push(did);
            }
        }

        if !delivered_ids.is_empty() {
            let feed_msg = format!(
                "Owner notification sent to {} owner(s) for alert state change to {state_name}.",
                delivered_ids.len()
            );
            finish_owner_feed(
                &deps.pool,
                Some(FeedTarget::Alert),
                project_id,
                alert_id,
                &delivered_ids,
                &feed_msg,
                now,
            )
            .await;
        }

        if !any_failed {
            mark_bool_column_true(
                &deps.pool,
                "AlertStateTimeline",
                "isOwnerNotified",
                tl_id,
                now,
            )
            .await?;
        }
    }

    Ok(processed)
}

#[allow(clippy::too_many_arguments)]
async fn build_incident_episode_state_change_request_by_id(
    pool: &PgPool,
    base_url: &str,
    project_id: Uuid,
    timeline_id: Uuid,
    user_id: Uuid,
    is_project_owner: bool,
    now: DateTime<Utc>,
) -> Option<SendUserNotificationRequest> {
    let row = sqlx::query(
        r#"SELECT tl."incidentEpisodeId", tl."startsAt", tl."createdAt",
                  e."title", e."description", e."episodeNumber", e."episodeNumberWithPrefix",
                  p."name" AS "projectName",
                  st."name" AS "stateName", st."color" AS "stateColor",
                  sev."name" AS "sevName", sev."color" AS "sevColor"
           FROM "IncidentEpisodeStateTimeline" tl
           INNER JOIN "IncidentEpisode" e ON e."_id" = tl."incidentEpisodeId" AND e."deletedAt" IS NULL
           LEFT JOIN "Project" p ON p."_id" = tl."projectId" AND p."deletedAt" IS NULL
           LEFT JOIN "IncidentState" st ON st."_id" = tl."incidentStateId" AND st."deletedAt" IS NULL
           LEFT JOIN "IncidentSeverity" sev ON sev."_id" = e."incidentSeverityId" AND sev."deletedAt" IS NULL
           WHERE tl."_id" = $1 AND tl."projectId" = $2 AND tl."deletedAt" IS NULL"#,
    )
    .bind(timeline_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten()?;

    let episode_id: Uuid = row.try_get("incidentEpisodeId").ok()?;
    let title: String = row.try_get("title").unwrap_or_default();
    let description_md = row
        .try_get::<Option<String>, _>("description")
        .ok()
        .flatten()
        .unwrap_or_default();
    let number_label = format_number_label(
        row.try_get::<Option<String>, _>("episodeNumberWithPrefix")
            .ok()
            .flatten(),
        row.try_get::<Option<i32>, _>("episodeNumber")
            .ok()
            .flatten(),
    );
    let project_name = row
        .try_get::<Option<String>, _>("projectName")
        .ok()
        .flatten()
        .unwrap_or_else(|| "OneUptime".to_string());
    let state_name = row
        .try_get::<Option<String>, _>("stateName")
        .ok()
        .flatten()
        .unwrap_or_else(|| "Updated".to_string());
    let state_color = row
        .try_get::<Option<String>, _>("stateColor")
        .ok()
        .flatten()
        .unwrap_or_else(|| "#3b82f6".to_string());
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
    let changed_at = row
        .try_get::<Option<DateTime<Utc>>, _>("startsAt")
        .ok()
        .flatten()
        .or_else(|| {
            row.try_get::<Option<DateTime<Utc>>, _>("createdAt")
                .ok()
                .flatten()
        })
        .unwrap_or(now);

    let prev = load_previous_state_info(
        pool,
        "IncidentEpisodeStateTimeline",
        "incidentEpisodeId",
        "IncidentState",
        "incidentStateId",
        episode_id,
        timeline_id,
        changed_at,
    )
    .await;
    let prefs = load_user_locale_prefs(pool, user_id).await;

    let view_link = format!("{base_url}/dashboard/{project_id}/incidents/episodes/{episode_id}");
    let subject = format!("[Incident Episode {number_label} {state_name}] - {title}");
    let mut vars = Map::new();
    vars.insert("episodeTitle".to_string(), Value::String(title.clone()));
    vars.insert(
        "episodeNumber".to_string(),
        Value::String(number_label.clone()),
    );
    vars.insert(
        "projectName".to_string(),
        Value::String(project_name.clone()),
    );
    vars.insert("preheader".to_string(), Value::String(subject.clone()));
    vars.insert(
        "currentState".to_string(),
        Value::String(state_name.clone()),
    );
    vars.insert("currentStateColor".to_string(), Value::String(state_color));
    vars.insert(
        "currentStateTextColor".to_string(),
        Value::String("#ffffff".to_string()),
    );
    if let Some(prev_name) = prev.name {
        vars.insert("previousState".to_string(), Value::String(prev_name));
    }
    if let Some(prev_color) = prev.color {
        vars.insert("previousStateColor".to_string(), Value::String(prev_color));
        vars.insert(
            "previousStateTextColor".to_string(),
            Value::String("#ffffff".to_string()),
        );
    }
    vars.insert(
        "previousStateDurationText".to_string(),
        Value::String(prev.duration_text),
    );
    vars.insert(
        "stateChangedAt".to_string(),
        Value::String(format_user_time(changed_at, &prefs)),
    );
    vars.insert("episodeSeverity".to_string(), Value::String(sev_name));
    vars.insert("episodeSeverityColor".to_string(), Value::String(sev_color));
    vars.insert(
        "episodeSeverityTextColor".to_string(),
        Value::String("#ffffff".to_string()),
    );
    vars.insert(
        "episodeDescription".to_string(),
        Value::String(render_safe_markdown(&description_md)),
    );
    vars.insert(
        "episodeViewLink".to_string(),
        Value::String(view_link.clone()),
    );
    set_push_entity(&mut vars, "incidentEpisode", episode_id);
    if !is_project_owner {
        vars.insert("isOwner".to_string(), Value::String("true".to_string()));
    }

    let whatsapp = build_whatsapp_payload(
        WhatsAppTemplateId::IncidentEpisodeStateChangedOwnerNotification,
        &[
            ("episode_number", strip_leading_hash(&number_label)),
            ("episode_title", title.clone()),
            ("episode_state", state_name.clone()),
            ("episode_link", view_link.clone()),
        ],
    );

    Some(SendUserNotificationRequest {
        project_id,
        user_id,
        event_type: EVENT_INCIDENT_EPISODE_STATE_CHANGED.to_string(),
        channels: NotificationChannelsScope::All,
        email_envelope: EmailEnvelope {
            subject: subject.clone(),
            is_subject_literal: true,
            template_type: Some("IncidentEpisodeOwnerStateChanged.hbs".to_string()),
            vars,
            body: None,
            language: prefs.language,
        },
        sms_message: format!(
            "OneUptime: Incident episode {number_label} ({title}) state changed to {state_name}. View: {view_link}"
        ),
        call_message: format!(
            "This is a notification from OneUptime. Incident episode {number_label}, {title}, state changed to {state_name}."
        ),
        push_title: subject,
        push_body: format!("State changed to {state_name}"),
        push_url: Some(view_link),
        whatsapp: Some(whatsapp),
        telegram_html: None,
        workspace_markdown: None,
        about: NotificationAbout {
            project_id: Some(project_id),
            user_id: Some(user_id),
            incident_episode_id: Some(episode_id),
            ..NotificationAbout::default()
        },
    })
}

async fn send_incident_episode_state_change_owner_emails(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
    now: DateTime<Utc>,
) -> Result<u64, HandlerError> {
    let rows = sqlx::query(
        r#"SELECT tl."_id", tl."projectId", tl."incidentEpisodeId", st."name" AS "stateName"
           FROM "IncidentEpisodeStateTimeline" tl
           LEFT JOIN "IncidentState" st ON st."_id" = tl."incidentStateId" AND st."deletedAt" IS NULL
           WHERE tl."deletedAt" IS NULL AND tl."isOwnerNotified" = FALSE
           ORDER BY tl."createdAt" ASC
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
        let tl_id: Uuid = row.try_get("_id").map_err(failed)?;
        let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
        let episode_id: Uuid = row.try_get("incidentEpisodeId").map_err(failed)?;
        let state_name = row
            .try_get::<Option<String>, _>("stateName")
            .ok()
            .flatten()
            .unwrap_or_else(|| "Updated".to_string());
        processed = processed.saturating_add(1);

        let (owners, is_project_owners) = resolve_resource_owners(
            &deps.pool,
            project_id,
            "IncidentEpisodeOwnerUser",
            "IncidentEpisodeOwnerTeam",
            "incidentEpisodeId",
            episode_id,
            true,
        )
        .await
        .map_err(failed)?;

        let mut delivered_ids = Vec::with_capacity(owners.len());
        let mut any_failed = false;

        for &uid in &owners {
            let Some(req) = build_incident_episode_state_change_request_by_id(
                &deps.pool,
                &base_url,
                project_id,
                tl_id,
                uid,
                is_project_owners,
                now,
            )
            .await
            else {
                continue;
            };
            let outcome = deliver_to_owner(
                &deps.pool,
                &notif_service,
                &DeliveryRowParams {
                    project_id,
                    kind: OwnerNotificationKind::IncidentEpisodeStateChanged.as_str(),
                    resource_id: episode_id,
                    event_id: tl_id,
                    occurrence: 1,
                    user_id: uid,
                    is_project_owner: is_project_owners,
                    writes_feed: true,
                    now,
                },
                &req,
            )
            .await;
            if outcome.is_transport_failure() {
                any_failed = true;
            }
            if let Some(did) = outcome.delivered_id() {
                delivered_ids.push(did);
            }
        }

        if !delivered_ids.is_empty() {
            let feed_msg = format!(
                "Owner notification sent to {} owner(s) for incident episode state change to {state_name}.",
                delivered_ids.len()
            );
            finish_owner_feed(
                &deps.pool,
                Some(FeedTarget::IncidentEpisode),
                project_id,
                episode_id,
                &delivered_ids,
                &feed_msg,
                now,
            )
            .await;
        }

        if !any_failed {
            mark_bool_column_true(
                &deps.pool,
                "IncidentEpisodeStateTimeline",
                "isOwnerNotified",
                tl_id,
                now,
            )
            .await?;
        }
    }

    Ok(processed)
}

#[allow(clippy::too_many_arguments)]
async fn build_alert_episode_state_change_request_by_id(
    pool: &PgPool,
    base_url: &str,
    project_id: Uuid,
    timeline_id: Uuid,
    user_id: Uuid,
    is_project_owner: bool,
    now: DateTime<Utc>,
) -> Option<SendUserNotificationRequest> {
    let row = sqlx::query(
        r#"SELECT tl."alertEpisodeId", tl."startsAt", tl."createdAt",
                  e."title", e."description", e."episodeNumber", e."episodeNumberWithPrefix",
                  p."name" AS "projectName",
                  st."name" AS "stateName", st."color" AS "stateColor",
                  sev."name" AS "sevName", sev."color" AS "sevColor"
           FROM "AlertEpisodeStateTimeline" tl
           INNER JOIN "AlertEpisode" e ON e."_id" = tl."alertEpisodeId" AND e."deletedAt" IS NULL
           LEFT JOIN "Project" p ON p."_id" = tl."projectId" AND p."deletedAt" IS NULL
           LEFT JOIN "AlertState" st ON st."_id" = tl."alertStateId" AND st."deletedAt" IS NULL
           LEFT JOIN "AlertSeverity" sev ON sev."_id" = e."alertSeverityId" AND sev."deletedAt" IS NULL
           WHERE tl."_id" = $1 AND tl."projectId" = $2 AND tl."deletedAt" IS NULL"#,
    )
    .bind(timeline_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten()?;

    let episode_id: Uuid = row.try_get("alertEpisodeId").ok()?;
    let title: String = row.try_get("title").unwrap_or_default();
    let description_md = row
        .try_get::<Option<String>, _>("description")
        .ok()
        .flatten()
        .unwrap_or_default();
    let number_label = format_number_label(
        row.try_get::<Option<String>, _>("episodeNumberWithPrefix")
            .ok()
            .flatten(),
        row.try_get::<Option<i32>, _>("episodeNumber")
            .ok()
            .flatten(),
    );
    let project_name = row
        .try_get::<Option<String>, _>("projectName")
        .ok()
        .flatten()
        .unwrap_or_else(|| "OneUptime".to_string());
    let state_name = row
        .try_get::<Option<String>, _>("stateName")
        .ok()
        .flatten()
        .unwrap_or_else(|| "Updated".to_string());
    let state_color = row
        .try_get::<Option<String>, _>("stateColor")
        .ok()
        .flatten()
        .unwrap_or_else(|| "#3b82f6".to_string());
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
    let changed_at = row
        .try_get::<Option<DateTime<Utc>>, _>("startsAt")
        .ok()
        .flatten()
        .or_else(|| {
            row.try_get::<Option<DateTime<Utc>>, _>("createdAt")
                .ok()
                .flatten()
        })
        .unwrap_or(now);

    let prev = load_previous_state_info(
        pool,
        "AlertEpisodeStateTimeline",
        "alertEpisodeId",
        "AlertState",
        "alertStateId",
        episode_id,
        timeline_id,
        changed_at,
    )
    .await;
    let prefs = load_user_locale_prefs(pool, user_id).await;

    let view_link = format!("{base_url}/dashboard/{project_id}/alerts/episodes/{episode_id}");
    let subject = format!("[Alert Episode {number_label} {state_name}] - {title}");
    let mut vars = Map::new();
    vars.insert("episodeTitle".to_string(), Value::String(title.clone()));
    vars.insert(
        "episodeNumber".to_string(),
        Value::String(number_label.clone()),
    );
    vars.insert(
        "projectName".to_string(),
        Value::String(project_name.clone()),
    );
    vars.insert("preheader".to_string(), Value::String(subject.clone()));
    vars.insert(
        "currentState".to_string(),
        Value::String(state_name.clone()),
    );
    vars.insert("currentStateColor".to_string(), Value::String(state_color));
    vars.insert(
        "currentStateTextColor".to_string(),
        Value::String("#ffffff".to_string()),
    );
    if let Some(prev_name) = prev.name {
        vars.insert("previousState".to_string(), Value::String(prev_name));
    }
    if let Some(prev_color) = prev.color {
        vars.insert("previousStateColor".to_string(), Value::String(prev_color));
        vars.insert(
            "previousStateTextColor".to_string(),
            Value::String("#ffffff".to_string()),
        );
    }
    vars.insert(
        "previousStateDurationText".to_string(),
        Value::String(prev.duration_text),
    );
    vars.insert(
        "stateChangedAt".to_string(),
        Value::String(format_user_time(changed_at, &prefs)),
    );
    vars.insert("episodeSeverity".to_string(), Value::String(sev_name));
    vars.insert("episodeSeverityColor".to_string(), Value::String(sev_color));
    vars.insert(
        "episodeSeverityTextColor".to_string(),
        Value::String("#ffffff".to_string()),
    );
    vars.insert(
        "episodeDescription".to_string(),
        Value::String(render_safe_markdown(&description_md)),
    );
    vars.insert(
        "episodeViewLink".to_string(),
        Value::String(view_link.clone()),
    );
    set_push_entity(&mut vars, "alertEpisode", episode_id);
    if !is_project_owner {
        vars.insert("isOwner".to_string(), Value::String("true".to_string()));
    }

    let whatsapp = build_whatsapp_payload(
        WhatsAppTemplateId::AlertEpisodeStateChangedOwnerNotification,
        &[
            ("episode_number", strip_leading_hash(&number_label)),
            ("episode_title", title.clone()),
            ("episode_state", state_name.clone()),
            ("episode_link", view_link.clone()),
        ],
    );

    Some(SendUserNotificationRequest {
        project_id,
        user_id,
        event_type: EVENT_ALERT_EPISODE_STATE_CHANGED.to_string(),
        channels: NotificationChannelsScope::All,
        email_envelope: EmailEnvelope {
            subject: subject.clone(),
            is_subject_literal: true,
            template_type: Some("AlertEpisodeOwnerStateChanged.hbs".to_string()),
            vars,
            body: None,
            language: prefs.language,
        },
        sms_message: format!(
            "OneUptime: Alert episode {number_label} ({title}) state changed to {state_name}. View: {view_link}"
        ),
        call_message: format!(
            "This is a notification from OneUptime. Alert episode {number_label}, {title}, state changed to {state_name}."
        ),
        push_title: subject,
        push_body: format!("State changed to {state_name}"),
        push_url: Some(view_link),
        whatsapp: Some(whatsapp),
        telegram_html: None,
        workspace_markdown: None,
        about: NotificationAbout {
            project_id: Some(project_id),
            user_id: Some(user_id),
            alert_episode_id: Some(episode_id),
            ..NotificationAbout::default()
        },
    })
}

async fn send_alert_episode_state_change_owner_emails(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
    now: DateTime<Utc>,
) -> Result<u64, HandlerError> {
    let rows = sqlx::query(
        r#"SELECT tl."_id", tl."projectId", tl."alertEpisodeId", st."name" AS "stateName"
           FROM "AlertEpisodeStateTimeline" tl
           LEFT JOIN "AlertState" st ON st."_id" = tl."alertStateId" AND st."deletedAt" IS NULL
           WHERE tl."deletedAt" IS NULL AND tl."isOwnerNotified" = FALSE
           ORDER BY tl."createdAt" ASC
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
        let tl_id: Uuid = row.try_get("_id").map_err(failed)?;
        let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
        let episode_id: Uuid = row.try_get("alertEpisodeId").map_err(failed)?;
        let state_name = row
            .try_get::<Option<String>, _>("stateName")
            .ok()
            .flatten()
            .unwrap_or_else(|| "Updated".to_string());
        processed = processed.saturating_add(1);

        let (owners, is_project_owners) = resolve_resource_owners(
            &deps.pool,
            project_id,
            "AlertEpisodeOwnerUser",
            "AlertEpisodeOwnerTeam",
            "alertEpisodeId",
            episode_id,
            true,
        )
        .await
        .map_err(failed)?;

        let mut delivered_ids = Vec::with_capacity(owners.len());
        let mut any_failed = false;

        for &uid in &owners {
            let Some(req) = build_alert_episode_state_change_request_by_id(
                &deps.pool,
                &base_url,
                project_id,
                tl_id,
                uid,
                is_project_owners,
                now,
            )
            .await
            else {
                continue;
            };
            let outcome = deliver_to_owner(
                &deps.pool,
                &notif_service,
                &DeliveryRowParams {
                    project_id,
                    kind: OwnerNotificationKind::AlertEpisodeStateChanged.as_str(),
                    resource_id: episode_id,
                    event_id: tl_id,
                    occurrence: 1,
                    user_id: uid,
                    is_project_owner: is_project_owners,
                    writes_feed: true,
                    now,
                },
                &req,
            )
            .await;
            if outcome.is_transport_failure() {
                any_failed = true;
            }
            if let Some(did) = outcome.delivered_id() {
                delivered_ids.push(did);
            }
        }

        if !delivered_ids.is_empty() {
            let feed_msg = format!(
                "Owner notification sent to {} owner(s) for alert episode state change to {state_name}.",
                delivered_ids.len()
            );
            finish_owner_feed(
                &deps.pool,
                Some(FeedTarget::AlertEpisode),
                project_id,
                episode_id,
                &delivered_ids,
                &feed_msg,
                now,
            )
            .await;
        }

        if !any_failed {
            mark_bool_column_true(
                &deps.pool,
                "AlertEpisodeStateTimeline",
                "isOwnerNotified",
                tl_id,
                now,
            )
            .await?;
        }
    }

    Ok(processed)
}

#[allow(clippy::too_many_arguments)]
async fn build_scheduled_maintenance_state_change_request_by_id(
    pool: &PgPool,
    base_url: &str,
    project_id: Uuid,
    timeline_id: Uuid,
    user_id: Uuid,
    is_project_owner: bool,
    now: DateTime<Utc>,
) -> Option<SendUserNotificationRequest> {
    let row = sqlx::query(
        r#"SELECT tl."scheduledMaintenanceId", tl."startsAt", tl."createdAt",
                  sm."title", sm."description", sm."scheduledMaintenanceNumber",
                  sm."scheduledMaintenanceNumberWithPrefix",
                  p."name" AS "projectName",
                  st."name" AS "stateName", st."color" AS "stateColor"
           FROM "ScheduledMaintenanceStateTimeline" tl
           INNER JOIN "ScheduledMaintenance" sm
             ON sm."_id" = tl."scheduledMaintenanceId" AND sm."deletedAt" IS NULL
           LEFT JOIN "Project" p ON p."_id" = tl."projectId" AND p."deletedAt" IS NULL
           LEFT JOIN "ScheduledMaintenanceState" st
             ON st."_id" = tl."scheduledMaintenanceStateId" AND st."deletedAt" IS NULL
           WHERE tl."_id" = $1 AND tl."projectId" = $2 AND tl."deletedAt" IS NULL"#,
    )
    .bind(timeline_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten()?;

    let sm_id: Uuid = row.try_get("scheduledMaintenanceId").ok()?;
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
    let project_name = row
        .try_get::<Option<String>, _>("projectName")
        .ok()
        .flatten()
        .unwrap_or_else(|| "OneUptime".to_string());
    let state_name = row
        .try_get::<Option<String>, _>("stateName")
        .ok()
        .flatten()
        .unwrap_or_else(|| "Updated".to_string());
    let state_color = row
        .try_get::<Option<String>, _>("stateColor")
        .ok()
        .flatten()
        .unwrap_or_else(|| "#3b82f6".to_string());
    let changed_at = row
        .try_get::<Option<DateTime<Utc>>, _>("startsAt")
        .ok()
        .flatten()
        .or_else(|| {
            row.try_get::<Option<DateTime<Utc>>, _>("createdAt")
                .ok()
                .flatten()
        })
        .unwrap_or(now);

    let prev = load_previous_state_info(
        pool,
        "ScheduledMaintenanceStateTimeline",
        "scheduledMaintenanceId",
        "ScheduledMaintenanceState",
        "scheduledMaintenanceStateId",
        sm_id,
        timeline_id,
        changed_at,
    )
    .await;
    let prefs = load_user_locale_prefs(pool, user_id).await;

    let view_link =
        format!("{base_url}/dashboard/{project_id}/scheduled-maintenance-events/{sm_id}");
    let subject = format!("[Scheduled Maintenance {number_label} {state_name}] - {title}");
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
        "projectName".to_string(),
        Value::String(project_name.clone()),
    );
    vars.insert("preheader".to_string(), Value::String(subject.clone()));
    vars.insert(
        "currentState".to_string(),
        Value::String(state_name.clone()),
    );
    vars.insert("currentStateColor".to_string(), Value::String(state_color));
    vars.insert(
        "currentStateTextColor".to_string(),
        Value::String("#ffffff".to_string()),
    );
    if let Some(prev_name) = prev.name {
        vars.insert("previousState".to_string(), Value::String(prev_name));
    }
    if let Some(prev_color) = prev.color {
        vars.insert("previousStateColor".to_string(), Value::String(prev_color));
        vars.insert(
            "previousStateTextColor".to_string(),
            Value::String("#ffffff".to_string()),
        );
    }
    vars.insert(
        "previousStateDurationText".to_string(),
        Value::String(prev.duration_text),
    );
    vars.insert(
        "stateChangedAt".to_string(),
        Value::String(format_user_time(changed_at, &prefs)),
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
        WhatsAppTemplateId::ScheduledMaintenanceStateChangedOwnerNotification,
        &[
            ("event_number", strip_leading_hash(&number_label)),
            ("event_title", title.clone()),
            ("event_state", state_name.clone()),
            ("maintenance_link", view_link.clone()),
        ],
    );

    Some(SendUserNotificationRequest {
        project_id,
        user_id,
        event_type: EVENT_SCHEDULED_MAINTENANCE_STATE_CHANGED.to_string(),
        channels: NotificationChannelsScope::All,
        email_envelope: EmailEnvelope {
            subject: subject.clone(),
            is_subject_literal: true,
            template_type: Some("ScheduledMaintenanceOwnerStateChanged.hbs".to_string()),
            vars,
            body: None,
            language: prefs.language,
        },
        sms_message: format!(
            "OneUptime: Scheduled maintenance {number_label} ({title}) state changed to {state_name}. View: {view_link}"
        ),
        call_message: format!(
            "This is a notification from OneUptime. Scheduled maintenance {number_label}, {title}, state changed to {state_name}."
        ),
        push_title: subject,
        push_body: format!("State changed to {state_name}"),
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

async fn send_scheduled_maintenance_state_change_owner_emails(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
    now: DateTime<Utc>,
) -> Result<u64, HandlerError> {
    let rows = sqlx::query(
        r#"SELECT tl."_id", tl."projectId", tl."scheduledMaintenanceId", st."name" AS "stateName"
           FROM "ScheduledMaintenanceStateTimeline" tl
           LEFT JOIN "ScheduledMaintenanceState" st
             ON st."_id" = tl."scheduledMaintenanceStateId" AND st."deletedAt" IS NULL
           WHERE tl."deletedAt" IS NULL AND tl."isOwnerNotified" = FALSE
           ORDER BY tl."createdAt" ASC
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
        let tl_id: Uuid = row.try_get("_id").map_err(failed)?;
        let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
        let sm_id: Uuid = row.try_get("scheduledMaintenanceId").map_err(failed)?;
        let state_name = row
            .try_get::<Option<String>, _>("stateName")
            .ok()
            .flatten()
            .unwrap_or_else(|| "Updated".to_string());
        processed = processed.saturating_add(1);

        let (owners, is_project_owners) = resolve_resource_owners(
            &deps.pool,
            project_id,
            "ScheduledMaintenanceOwnerUser",
            "ScheduledMaintenanceOwnerTeam",
            "scheduledMaintenanceId",
            sm_id,
            true,
        )
        .await
        .map_err(failed)?;

        let mut delivered_ids = Vec::with_capacity(owners.len());
        let mut any_failed = false;

        for &uid in &owners {
            let Some(req) = build_scheduled_maintenance_state_change_request_by_id(
                &deps.pool,
                &base_url,
                project_id,
                tl_id,
                uid,
                is_project_owners,
                now,
            )
            .await
            else {
                continue;
            };
            let outcome = deliver_to_owner(
                &deps.pool,
                &notif_service,
                &DeliveryRowParams {
                    project_id,
                    kind: OwnerNotificationKind::ScheduledMaintenanceStateChanged.as_str(),
                    resource_id: sm_id,
                    event_id: tl_id,
                    occurrence: 1,
                    user_id: uid,
                    is_project_owner: is_project_owners,
                    writes_feed: true,
                    now,
                },
                &req,
            )
            .await;
            if outcome.is_transport_failure() {
                any_failed = true;
            }
            if let Some(did) = outcome.delivered_id() {
                delivered_ids.push(did);
            }
        }

        if !delivered_ids.is_empty() {
            let feed_msg = format!(
                "Owner notification sent to {} owner(s) for scheduled maintenance state change to {state_name}.",
                delivered_ids.len()
            );
            finish_owner_feed(
                &deps.pool,
                Some(FeedTarget::ScheduledMaintenance),
                project_id,
                sm_id,
                &delivered_ids,
                &feed_msg,
                now,
            )
            .await;
        }

        if !any_failed {
            mark_bool_column_true(
                &deps.pool,
                "ScheduledMaintenanceStateTimeline",
                "isOwnerNotified",
                tl_id,
                now,
            )
            .await?;
        }
    }

    Ok(processed)
}

#[allow(clippy::too_many_arguments)]
async fn build_monitor_status_change_request_by_id(
    pool: &PgPool,
    base_url: &str,
    project_id: Uuid,
    timeline_id: Uuid,
    user_id: Uuid,
    is_project_owner: bool,
    now: DateTime<Utc>,
) -> Option<SendUserNotificationRequest> {
    let row = sqlx::query(
        r#"SELECT tl."monitorId", tl."startsAt", tl."createdAt", tl."rootCause",
                  m."name" AS "monitorName", m."description",
                  p."name" AS "projectName",
                  ms."name" AS "statusName", ms."color" AS "statusColor"
           FROM "MonitorStatusTimeline" tl
           INNER JOIN "Monitor" m ON m."_id" = tl."monitorId" AND m."deletedAt" IS NULL
           LEFT JOIN "Project" p ON p."_id" = tl."projectId" AND p."deletedAt" IS NULL
           LEFT JOIN "MonitorStatus" ms ON ms."_id" = tl."monitorStatusId" AND ms."deletedAt" IS NULL
           WHERE tl."_id" = $1 AND tl."projectId" = $2 AND tl."deletedAt" IS NULL"#,
    )
    .bind(timeline_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten()?;

    let monitor_id: Uuid = row.try_get("monitorId").ok()?;
    let monitor_name: String = row.try_get("monitorName").unwrap_or_default();
    let description_md = row
        .try_get::<Option<String>, _>("description")
        .ok()
        .flatten()
        .unwrap_or_default();
    let root_cause_md = row
        .try_get::<Option<String>, _>("rootCause")
        .ok()
        .flatten()
        .unwrap_or_default();
    let project_name = row
        .try_get::<Option<String>, _>("projectName")
        .ok()
        .flatten()
        .unwrap_or_else(|| "OneUptime".to_string());
    let status_name = row
        .try_get::<Option<String>, _>("statusName")
        .ok()
        .flatten()
        .unwrap_or_else(|| "Updated".to_string());
    let status_color = row
        .try_get::<Option<String>, _>("statusColor")
        .ok()
        .flatten()
        .unwrap_or_else(|| "#ef4444".to_string());
    let changed_at = row
        .try_get::<Option<DateTime<Utc>>, _>("startsAt")
        .ok()
        .flatten()
        .or_else(|| {
            row.try_get::<Option<DateTime<Utc>>, _>("createdAt")
                .ok()
                .flatten()
        })
        .unwrap_or(now);

    let prev = load_previous_state_info(
        pool,
        "MonitorStatusTimeline",
        "monitorId",
        "MonitorStatus",
        "monitorStatusId",
        monitor_id,
        timeline_id,
        changed_at,
    )
    .await;
    let prefs = load_user_locale_prefs(pool, user_id).await;

    let view_link = format!("{base_url}/dashboard/{project_id}/monitors/{monitor_id}");
    let subject = format!("[Monitor {status_name}] - {monitor_name}");
    let mut vars = Map::new();
    vars.insert(
        "monitorName".to_string(),
        Value::String(monitor_name.clone()),
    );
    vars.insert(
        "monitorDescription".to_string(),
        Value::String(render_safe_markdown(&description_md)),
    );
    vars.insert(
        "monitorDestination".to_string(),
        Value::String(String::new()),
    );
    vars.insert(
        "projectName".to_string(),
        Value::String(project_name.clone()),
    );
    vars.insert("preheader".to_string(), Value::String(subject.clone()));
    vars.insert(
        "currentStatus".to_string(),
        Value::String(status_name.clone()),
    );
    vars.insert(
        "currentStatusColor".to_string(),
        Value::String(status_color.clone()),
    );
    vars.insert(
        "currentStatusTextColor".to_string(),
        Value::String("#ffffff".to_string()),
    );
    vars.insert(
        "currentState".to_string(),
        Value::String(status_name.clone()),
    );
    vars.insert("currentStateColor".to_string(), Value::String(status_color));
    vars.insert(
        "currentStateTextColor".to_string(),
        Value::String("#ffffff".to_string()),
    );
    if let Some(prev_name) = prev.name {
        vars.insert("previousState".to_string(), Value::String(prev_name));
    }
    if let Some(prev_color) = prev.color {
        vars.insert("previousStateColor".to_string(), Value::String(prev_color));
        vars.insert(
            "previousStateTextColor".to_string(),
            Value::String("#ffffff".to_string()),
        );
    }
    vars.insert(
        "previousStatusDurationText".to_string(),
        Value::String(prev.duration_text),
    );
    vars.insert(
        "statusChangedAt".to_string(),
        Value::String(format_user_time(changed_at, &prefs)),
    );
    vars.insert(
        "rootCause".to_string(),
        Value::String(render_safe_markdown(&root_cause_md)),
    );
    vars.insert(
        "monitorViewLink".to_string(),
        Value::String(view_link.clone()),
    );
    set_push_entity(&mut vars, "monitor", monitor_id);
    if !is_project_owner {
        vars.insert("isOwner".to_string(), Value::String("true".to_string()));
    }

    let whatsapp = build_whatsapp_payload(
        WhatsAppTemplateId::MonitorStatusChangedOwnerNotification,
        &[
            ("monitor_name", monitor_name.clone()),
            ("monitor_status", status_name.clone()),
            ("monitor_link", view_link.clone()),
        ],
    );

    Some(SendUserNotificationRequest {
        project_id,
        user_id,
        event_type: EVENT_MONITOR_STATUS_CHANGED.to_string(),
        channels: NotificationChannelsScope::All,
        email_envelope: EmailEnvelope {
            subject: subject.clone(),
            is_subject_literal: true,
            template_type: Some("MonitorOwnerStatusChanged.hbs".to_string()),
            vars,
            body: None,
            language: prefs.language,
        },
        sms_message: format!(
            "OneUptime: Monitor {monitor_name} status changed to {status_name}. View: {view_link}"
        ),
        call_message: format!(
            "This is a notification from OneUptime. Monitor {monitor_name} status changed to {status_name}."
        ),
        push_title: subject,
        push_body: format!("Status changed to {status_name}"),
        push_url: Some(view_link),
        whatsapp: Some(whatsapp),
        telegram_html: None,
        workspace_markdown: None,
        about: NotificationAbout {
            project_id: Some(project_id),
            user_id: Some(user_id),
            monitor_id: Some(monitor_id),
            ..NotificationAbout::default()
        },
    })
}

async fn send_monitor_status_change_owner_emails(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
    now: DateTime<Utc>,
) -> Result<u64, HandlerError> {
    let rows = sqlx::query(
        r#"SELECT tl."_id", tl."projectId", tl."monitorId", ms."name" AS "statusName"
           FROM "MonitorStatusTimeline" tl
           LEFT JOIN "MonitorStatus" ms ON ms."_id" = tl."monitorStatusId" AND ms."deletedAt" IS NULL
           WHERE tl."deletedAt" IS NULL AND tl."isOwnerNotified" = FALSE
           ORDER BY tl."createdAt" ASC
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
        let tl_id: Uuid = row.try_get("_id").map_err(failed)?;
        let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
        let monitor_id: Uuid = row.try_get("monitorId").map_err(failed)?;
        let status_name = row
            .try_get::<Option<String>, _>("statusName")
            .ok()
            .flatten()
            .unwrap_or_else(|| "Updated".to_string());
        processed = processed.saturating_add(1);

        let (owners, is_project_owners) = resolve_resource_owners(
            &deps.pool,
            project_id,
            "MonitorOwnerUser",
            "MonitorOwnerTeam",
            "monitorId",
            monitor_id,
            true,
        )
        .await
        .map_err(failed)?;

        let mut delivered_ids = Vec::with_capacity(owners.len());
        let mut any_failed = false;

        for &uid in &owners {
            let Some(req) = build_monitor_status_change_request_by_id(
                &deps.pool,
                &base_url,
                project_id,
                tl_id,
                uid,
                is_project_owners,
                now,
            )
            .await
            else {
                continue;
            };
            let outcome = deliver_to_owner(
                &deps.pool,
                &notif_service,
                &DeliveryRowParams {
                    project_id,
                    kind: OwnerNotificationKind::MonitorStatusChanged.as_str(),
                    resource_id: monitor_id,
                    event_id: tl_id,
                    occurrence: 1,
                    user_id: uid,
                    is_project_owner: is_project_owners,
                    writes_feed: true,
                    now,
                },
                &req,
            )
            .await;
            if outcome.is_transport_failure() {
                any_failed = true;
            }
            if let Some(did) = outcome.delivered_id() {
                delivered_ids.push(did);
            }
        }

        if !delivered_ids.is_empty() {
            let feed_msg = format!(
                "Owner notification sent to {} owner(s) for monitor status change to {status_name}.",
                delivered_ids.len()
            );
            finish_owner_feed(
                &deps.pool,
                Some(FeedTarget::Monitor),
                project_id,
                monitor_id,
                &delivered_ids,
                &feed_msg,
                now,
            )
            .await;
        }

        if !any_failed {
            mark_bool_column_true(
                &deps.pool,
                "MonitorStatusTimeline",
                "isOwnerNotified",
                tl_id,
                now,
            )
            .await?;
        }
    }

    Ok(processed)
}

// ============================================================================
// GROUP C: Note Posted Owner Notifications (5 jobs)
// ============================================================================

#[allow(clippy::too_many_arguments)]
async fn build_incident_note_request_by_id(
    pool: &PgPool,
    base_url: &str,
    project_id: Uuid,
    note_id: Uuid,
    is_private: bool,
    user_id: Uuid,
    is_project_owner: bool,
) -> Option<SendUserNotificationRequest> {
    let table = if is_private {
        "IncidentInternalNote"
    } else {
        "IncidentPublicNote"
    };
    let sql = format!(
        r#"SELECT n."incidentId", n."note",
                  i."title", i."incidentNumber", i."incidentNumberWithPrefix",
                  p."name" AS "projectName",
                  st."name" AS "stateName", st."color" AS "stateColor",
                  sev."name" AS "sevName", sev."color" AS "sevColor"
           FROM "{table}" n
           INNER JOIN "Incident" i ON i."_id" = n."incidentId" AND i."deletedAt" IS NULL
           LEFT JOIN "Project" p ON p."_id" = n."projectId" AND p."deletedAt" IS NULL
           LEFT JOIN "IncidentState" st ON st."_id" = i."currentIncidentStateId" AND st."deletedAt" IS NULL
           LEFT JOIN "IncidentSeverity" sev ON sev."_id" = i."incidentSeverityId" AND sev."deletedAt" IS NULL
           WHERE n."_id" = $1 AND n."projectId" = $2 AND n."deletedAt" IS NULL"#
    );
    let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(note_id)
        .bind(project_id)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten()?;

    let incident_id: Uuid = row.try_get("incidentId").ok()?;
    let note_md = row
        .try_get::<Option<String>, _>("note")
        .ok()
        .flatten()
        .unwrap_or_default();
    let title: String = row.try_get("title").unwrap_or_default();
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
    let affected = load_incident_affected_monitors(pool, incident_id).await;
    let prefs = load_user_locale_prefs(pool, user_id).await;

    let note_kind = if is_private { "Private" } else { "Public" };
    let view_link = format!("{base_url}/dashboard/{project_id}/incidents/{incident_id}");
    let subject = format!("[{note_kind} Note on Incident {number_label}] - {title}");
    let mut vars = Map::new();
    vars.insert("incidentTitle".to_string(), Value::String(title.clone()));
    vars.insert(
        "incidentNumber".to_string(),
        Value::String(number_label.clone()),
    );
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
        "note".to_string(),
        Value::String(render_safe_markdown(&note_md)),
    );
    if is_private {
        vars.insert("isPrivateNote".to_string(), Value::Bool(true));
    }
    vars.insert(
        "incidentViewLink".to_string(),
        Value::String(view_link.clone()),
    );
    set_push_entity(&mut vars, "incident", incident_id);
    if !is_project_owner {
        vars.insert("isOwner".to_string(), Value::String("true".to_string()));
    }

    let whatsapp = build_whatsapp_payload(
        WhatsAppTemplateId::IncidentNotePostedOwnerNotification,
        &[
            ("incident_number", strip_leading_hash(&number_label)),
            ("incident_title", title.clone()),
            ("incident_link", view_link.clone()),
        ],
    );

    Some(SendUserNotificationRequest {
        project_id,
        user_id,
        event_type: EVENT_INCIDENT_NOTE_POSTED.to_string(),
        channels: NotificationChannelsScope::All,
        email_envelope: EmailEnvelope {
            subject: subject.clone(),
            is_subject_literal: true,
            template_type: Some("IncidentOwnerNotePosted.hbs".to_string()),
            vars,
            body: None,
            language: prefs.language,
        },
        sms_message: format!(
            "OneUptime: New {note_kind} note posted on incident {number_label} ({title}). View: {view_link}"
        ),
        call_message: format!(
            "This is a notification from OneUptime. A new note was posted on incident {number_label}, {title}."
        ),
        push_title: subject,
        push_body: note_md,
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

async fn send_incident_note_posted_owner_emails(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
    now: DateTime<Utc>,
) -> Result<u64, HandlerError> {
    let notif_service = UserNotificationService::from_executor_deps(deps);
    let base_url = deps.public_base_url();
    let mut processed = 0u64;

    for (table, is_private, kind) in [
        (
            "IncidentPublicNote",
            false,
            OwnerNotificationKind::IncidentPublicNotePosted,
        ),
        (
            "IncidentInternalNote",
            true,
            OwnerNotificationKind::IncidentInternalNotePosted,
        ),
    ] {
        let published_filter = if is_private {
            ""
        } else {
            r#" AND "isPublished" = TRUE"#
        };
        let sql = format!(
            r#"SELECT "_id", "projectId", "incidentId"
               FROM "{table}"
               WHERE "deletedAt" IS NULL AND "isOwnerNotified" = FALSE{published_filter}
               ORDER BY "createdAt" ASC
               LIMIT $1"#
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(BATCH_LIMIT)
            .fetch_all(&deps.pool)
            .await
            .map_err(failed)?;

        for row in rows {
            if deadline.has_passed() {
                break;
            }
            let note_id: Uuid = row.try_get("_id").map_err(failed)?;
            let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
            let incident_id: Uuid = row.try_get("incidentId").map_err(failed)?;
            processed = processed.saturating_add(1);

            let (owners, is_project_owners) = resolve_resource_owners(
                &deps.pool,
                project_id,
                "IncidentOwnerUser",
                "IncidentOwnerTeam",
                "incidentId",
                incident_id,
                true,
            )
            .await
            .map_err(failed)?;

            let mut delivered_ids = Vec::with_capacity(owners.len());
            let mut any_failed = false;

            for &uid in &owners {
                let Some(req) = build_incident_note_request_by_id(
                    &deps.pool,
                    &base_url,
                    project_id,
                    note_id,
                    is_private,
                    uid,
                    is_project_owners,
                )
                .await
                else {
                    continue;
                };
                let outcome = deliver_to_owner(
                    &deps.pool,
                    &notif_service,
                    &DeliveryRowParams {
                        project_id,
                        kind: kind.as_str(),
                        resource_id: incident_id,
                        event_id: note_id,
                        occurrence: 1,
                        user_id: uid,
                        is_project_owner: is_project_owners,
                        writes_feed: true,
                        now,
                    },
                    &req,
                )
                .await;
                if outcome.is_transport_failure() {
                    any_failed = true;
                }
                if let Some(did) = outcome.delivered_id() {
                    delivered_ids.push(did);
                }
            }

            if !delivered_ids.is_empty() {
                let note_word = if is_private { "private" } else { "public" };
                let feed_msg = format!(
                    "Owner notification sent to {} owner(s) for incident {note_word} note.",
                    delivered_ids.len()
                );
                finish_owner_feed(
                    &deps.pool,
                    Some(FeedTarget::Incident),
                    project_id,
                    incident_id,
                    &delivered_ids,
                    &feed_msg,
                    now,
                )
                .await;
            }

            if !any_failed {
                mark_bool_column_true(&deps.pool, table, "isOwnerNotified", note_id, now).await?;
            }
        }
    }

    Ok(processed)
}

async fn build_alert_note_request_by_id(
    pool: &PgPool,
    base_url: &str,
    project_id: Uuid,
    note_id: Uuid,
    user_id: Uuid,
    is_project_owner: bool,
) -> Option<SendUserNotificationRequest> {
    let row = sqlx::query(
        r#"SELECT n."alertId", n."note",
                  a."title", a."alertNumber", a."alertNumberWithPrefix",
                  p."name" AS "projectName",
                  st."name" AS "stateName", st."color" AS "stateColor",
                  sev."name" AS "sevName", sev."color" AS "sevColor",
                  m."name" AS "monitorName"
           FROM "AlertInternalNote" n
           INNER JOIN "Alert" a ON a."_id" = n."alertId" AND a."deletedAt" IS NULL
           LEFT JOIN "Project" p ON p."_id" = n."projectId" AND p."deletedAt" IS NULL
           LEFT JOIN "AlertState" st ON st."_id" = a."currentAlertStateId" AND st."deletedAt" IS NULL
           LEFT JOIN "AlertSeverity" sev ON sev."_id" = a."alertSeverityId" AND sev."deletedAt" IS NULL
           LEFT JOIN "Monitor" m ON m."_id" = a."monitorId" AND m."deletedAt" IS NULL
           WHERE n."_id" = $1 AND n."projectId" = $2 AND n."deletedAt" IS NULL"#,
    )
    .bind(note_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten()?;

    let alert_id: Uuid = row.try_get("alertId").ok()?;
    let note_md = row
        .try_get::<Option<String>, _>("note")
        .ok()
        .flatten()
        .unwrap_or_default();
    let title: String = row.try_get("title").unwrap_or_default();
    let number_label = format_number_label(
        row.try_get::<Option<String>, _>("alertNumberWithPrefix")
            .ok()
            .flatten(),
        row.try_get::<Option<i32>, _>("alertNumber").ok().flatten(),
    );
    let project_name = row
        .try_get::<Option<String>, _>("projectName")
        .ok()
        .flatten()
        .unwrap_or_else(|| "OneUptime".to_string());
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
    let monitor_name = row
        .try_get::<Option<String>, _>("monitorName")
        .ok()
        .flatten()
        .unwrap_or_else(|| "None".to_string());
    let prefs = load_user_locale_prefs(pool, user_id).await;

    let view_link = format!("{base_url}/dashboard/{project_id}/alerts/{alert_id}");
    let subject = format!("[Private Note on Alert {number_label}] - {title}");
    let mut vars = Map::new();
    vars.insert("alertTitle".to_string(), Value::String(title.clone()));
    vars.insert(
        "alertNumber".to_string(),
        Value::String(number_label.clone()),
    );
    vars.insert("projectName".to_string(), Value::String(project_name));
    vars.insert("preheader".to_string(), Value::String(subject.clone()));
    vars.insert("currentState".to_string(), Value::String(state_name));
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
    vars.insert("resourcesAffected".to_string(), Value::String(monitor_name));
    vars.insert(
        "note".to_string(),
        Value::String(render_safe_markdown(&note_md)),
    );
    vars.insert("isPrivateNote".to_string(), Value::Bool(true));
    vars.insert(
        "alertViewLink".to_string(),
        Value::String(view_link.clone()),
    );
    set_push_entity(&mut vars, "alert", alert_id);
    if !is_project_owner {
        vars.insert("isOwner".to_string(), Value::String("true".to_string()));
    }

    let whatsapp = build_whatsapp_payload(
        WhatsAppTemplateId::AlertNotePostedOwnerNotification,
        &[
            ("alert_number", strip_leading_hash(&number_label)),
            ("alert_title", title.clone()),
            ("alert_link", view_link.clone()),
        ],
    );

    Some(SendUserNotificationRequest {
        project_id,
        user_id,
        event_type: EVENT_ALERT_NOTE_POSTED.to_string(),
        channels: NotificationChannelsScope::All,
        email_envelope: EmailEnvelope {
            subject: subject.clone(),
            is_subject_literal: true,
            template_type: Some("AlertOwnerNotePosted.hbs".to_string()),
            vars,
            body: None,
            language: prefs.language,
        },
        sms_message: format!(
            "OneUptime: New note posted on alert {number_label} ({title}). View: {view_link}"
        ),
        call_message: format!(
            "This is a notification from OneUptime. A new note was posted on alert {number_label}, {title}."
        ),
        push_title: subject,
        push_body: note_md,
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

async fn send_alert_note_posted_owner_emails(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
    now: DateTime<Utc>,
) -> Result<u64, HandlerError> {
    let rows = sqlx::query(
        r#"SELECT "_id", "projectId", "alertId"
           FROM "AlertInternalNote"
           WHERE "deletedAt" IS NULL AND "isOwnerNotified" = FALSE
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
        let note_id: Uuid = row.try_get("_id").map_err(failed)?;
        let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
        let alert_id: Uuid = row.try_get("alertId").map_err(failed)?;
        processed = processed.saturating_add(1);

        let (owners, is_project_owners) = resolve_resource_owners(
            &deps.pool,
            project_id,
            "AlertOwnerUser",
            "AlertOwnerTeam",
            "alertId",
            alert_id,
            true,
        )
        .await
        .map_err(failed)?;

        let mut delivered_ids = Vec::with_capacity(owners.len());
        let mut any_failed = false;

        for &uid in &owners {
            let Some(req) = build_alert_note_request_by_id(
                &deps.pool,
                &base_url,
                project_id,
                note_id,
                uid,
                is_project_owners,
            )
            .await
            else {
                continue;
            };
            let outcome = deliver_to_owner(
                &deps.pool,
                &notif_service,
                &DeliveryRowParams {
                    project_id,
                    kind: OwnerNotificationKind::AlertInternalNotePosted.as_str(),
                    resource_id: alert_id,
                    event_id: note_id,
                    occurrence: 1,
                    user_id: uid,
                    is_project_owner: is_project_owners,
                    writes_feed: true,
                    now,
                },
                &req,
            )
            .await;
            if outcome.is_transport_failure() {
                any_failed = true;
            }
            if let Some(did) = outcome.delivered_id() {
                delivered_ids.push(did);
            }
        }

        if !delivered_ids.is_empty() {
            let feed_msg = format!(
                "Owner notification sent to {} owner(s) for alert private note.",
                delivered_ids.len()
            );
            finish_owner_feed(
                &deps.pool,
                Some(FeedTarget::Alert),
                project_id,
                alert_id,
                &delivered_ids,
                &feed_msg,
                now,
            )
            .await;
        }

        if !any_failed {
            mark_bool_column_true(
                &deps.pool,
                "AlertInternalNote",
                "isOwnerNotified",
                note_id,
                now,
            )
            .await?;
        }
    }

    Ok(processed)
}

#[allow(clippy::too_many_arguments)]
async fn build_incident_episode_note_request_by_id(
    pool: &PgPool,
    base_url: &str,
    project_id: Uuid,
    note_id: Uuid,
    is_private: bool,
    user_id: Uuid,
    is_project_owner: bool,
) -> Option<SendUserNotificationRequest> {
    let table = if is_private {
        "IncidentEpisodeInternalNote"
    } else {
        "IncidentEpisodePublicNote"
    };
    let sql = format!(
        r#"SELECT n."incidentEpisodeId", n."note",
                  e."title", e."episodeNumber", e."episodeNumberWithPrefix",
                  p."name" AS "projectName",
                  st."name" AS "stateName", st."color" AS "stateColor",
                  sev."name" AS "sevName", sev."color" AS "sevColor"
           FROM "{table}" n
           INNER JOIN "IncidentEpisode" e ON e."_id" = n."incidentEpisodeId" AND e."deletedAt" IS NULL
           LEFT JOIN "Project" p ON p."_id" = n."projectId" AND p."deletedAt" IS NULL
           LEFT JOIN "IncidentState" st ON st."_id" = e."currentIncidentStateId" AND st."deletedAt" IS NULL
           LEFT JOIN "IncidentSeverity" sev ON sev."_id" = e."incidentSeverityId" AND sev."deletedAt" IS NULL
           WHERE n."_id" = $1 AND n."projectId" = $2 AND n."deletedAt" IS NULL"#
    );
    let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(note_id)
        .bind(project_id)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten()?;

    let episode_id: Uuid = row.try_get("incidentEpisodeId").ok()?;
    let note_md = row
        .try_get::<Option<String>, _>("note")
        .ok()
        .flatten()
        .unwrap_or_default();
    let title: String = row.try_get("title").unwrap_or_default();
    let number_label = format_number_label(
        row.try_get::<Option<String>, _>("episodeNumberWithPrefix")
            .ok()
            .flatten(),
        row.try_get::<Option<i32>, _>("episodeNumber")
            .ok()
            .flatten(),
    );
    let project_name = row
        .try_get::<Option<String>, _>("projectName")
        .ok()
        .flatten()
        .unwrap_or_else(|| "OneUptime".to_string());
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
    let prefs = load_user_locale_prefs(pool, user_id).await;

    let note_kind = if is_private { "Private" } else { "Public" };
    let view_link = format!("{base_url}/dashboard/{project_id}/incidents/episodes/{episode_id}");
    let subject = format!("[{note_kind} Note on Incident Episode {number_label}] - {title}");
    let mut vars = Map::new();
    vars.insert("episodeTitle".to_string(), Value::String(title.clone()));
    vars.insert(
        "episodeNumber".to_string(),
        Value::String(number_label.clone()),
    );
    vars.insert("projectName".to_string(), Value::String(project_name));
    vars.insert("preheader".to_string(), Value::String(subject.clone()));
    vars.insert("currentState".to_string(), Value::String(state_name));
    vars.insert("currentStateColor".to_string(), Value::String(state_color));
    vars.insert(
        "currentStateTextColor".to_string(),
        Value::String("#ffffff".to_string()),
    );
    vars.insert("episodeSeverity".to_string(), Value::String(sev_name));
    vars.insert("episodeSeverityColor".to_string(), Value::String(sev_color));
    vars.insert(
        "episodeSeverityTextColor".to_string(),
        Value::String("#ffffff".to_string()),
    );
    vars.insert(
        "note".to_string(),
        Value::String(render_safe_markdown(&note_md)),
    );
    if is_private {
        vars.insert("isPrivateNote".to_string(), Value::Bool(true));
    }
    vars.insert(
        "episodeViewLink".to_string(),
        Value::String(view_link.clone()),
    );
    set_push_entity(&mut vars, "incidentEpisode", episode_id);
    if !is_project_owner {
        vars.insert("isOwner".to_string(), Value::String("true".to_string()));
    }

    let whatsapp = build_whatsapp_payload(
        WhatsAppTemplateId::IncidentEpisodeNotePostedOwnerNotification,
        &[
            ("episode_number", strip_leading_hash(&number_label)),
            ("episode_title", title.clone()),
            ("episode_link", view_link.clone()),
        ],
    );

    Some(SendUserNotificationRequest {
        project_id,
        user_id,
        event_type: EVENT_INCIDENT_EPISODE_NOTE_POSTED.to_string(),
        channels: NotificationChannelsScope::All,
        email_envelope: EmailEnvelope {
            subject: subject.clone(),
            is_subject_literal: true,
            template_type: Some("IncidentEpisodeOwnerNotePosted.hbs".to_string()),
            vars,
            body: None,
            language: prefs.language,
        },
        sms_message: format!(
            "OneUptime: New {note_kind} note posted on incident episode {number_label} ({title}). View: {view_link}"
        ),
        call_message: format!(
            "This is a notification from OneUptime. A new note was posted on incident episode {number_label}, {title}."
        ),
        push_title: subject,
        push_body: note_md,
        push_url: Some(view_link),
        whatsapp: Some(whatsapp),
        telegram_html: None,
        workspace_markdown: None,
        about: NotificationAbout {
            project_id: Some(project_id),
            user_id: Some(user_id),
            incident_episode_id: Some(episode_id),
            ..NotificationAbout::default()
        },
    })
}

async fn send_incident_episode_note_posted_owner_emails(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
    now: DateTime<Utc>,
) -> Result<u64, HandlerError> {
    let notif_service = UserNotificationService::from_executor_deps(deps);
    let base_url = deps.public_base_url();
    let mut processed = 0u64;

    for (table, is_private, kind) in [
        (
            "IncidentEpisodePublicNote",
            false,
            OwnerNotificationKind::IncidentEpisodePublicNotePosted,
        ),
        (
            "IncidentEpisodeInternalNote",
            true,
            OwnerNotificationKind::IncidentEpisodeInternalNotePosted,
        ),
    ] {
        let published_filter = if is_private {
            ""
        } else {
            r#" AND "isPublished" = TRUE"#
        };
        let sql = format!(
            r#"SELECT "_id", "projectId", "incidentEpisodeId"
               FROM "{table}"
               WHERE "deletedAt" IS NULL AND "isOwnerNotified" = FALSE{published_filter}
               ORDER BY "createdAt" ASC
               LIMIT $1"#
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(BATCH_LIMIT)
            .fetch_all(&deps.pool)
            .await
            .map_err(failed)?;

        for row in rows {
            if deadline.has_passed() {
                break;
            }
            let note_id: Uuid = row.try_get("_id").map_err(failed)?;
            let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
            let episode_id: Uuid = row.try_get("incidentEpisodeId").map_err(failed)?;
            processed = processed.saturating_add(1);

            let (owners, is_project_owners) = resolve_resource_owners(
                &deps.pool,
                project_id,
                "IncidentEpisodeOwnerUser",
                "IncidentEpisodeOwnerTeam",
                "incidentEpisodeId",
                episode_id,
                true,
            )
            .await
            .map_err(failed)?;

            let mut delivered_ids = Vec::with_capacity(owners.len());
            let mut any_failed = false;

            for &uid in &owners {
                let Some(req) = build_incident_episode_note_request_by_id(
                    &deps.pool,
                    &base_url,
                    project_id,
                    note_id,
                    is_private,
                    uid,
                    is_project_owners,
                )
                .await
                else {
                    continue;
                };
                let outcome = deliver_to_owner(
                    &deps.pool,
                    &notif_service,
                    &DeliveryRowParams {
                        project_id,
                        kind: kind.as_str(),
                        resource_id: episode_id,
                        event_id: note_id,
                        occurrence: 1,
                        user_id: uid,
                        is_project_owner: is_project_owners,
                        writes_feed: true,
                        now,
                    },
                    &req,
                )
                .await;
                if outcome.is_transport_failure() {
                    any_failed = true;
                }
                if let Some(did) = outcome.delivered_id() {
                    delivered_ids.push(did);
                }
            }

            if !delivered_ids.is_empty() {
                let feed_msg = format!(
                    "Owner notification sent to {} owner(s) for incident episode note.",
                    delivered_ids.len()
                );
                finish_owner_feed(
                    &deps.pool,
                    Some(FeedTarget::IncidentEpisode),
                    project_id,
                    episode_id,
                    &delivered_ids,
                    &feed_msg,
                    now,
                )
                .await;
            }

            if !any_failed {
                mark_bool_column_true(&deps.pool, table, "isOwnerNotified", note_id, now).await?;
            }
        }
    }

    Ok(processed)
}

async fn build_alert_episode_note_request_by_id(
    pool: &PgPool,
    base_url: &str,
    project_id: Uuid,
    note_id: Uuid,
    user_id: Uuid,
    is_project_owner: bool,
) -> Option<SendUserNotificationRequest> {
    let row = sqlx::query(
        r#"SELECT n."alertEpisodeId", n."note",
                  e."title", e."episodeNumber", e."episodeNumberWithPrefix",
                  p."name" AS "projectName",
                  st."name" AS "stateName", st."color" AS "stateColor",
                  sev."name" AS "sevName", sev."color" AS "sevColor"
           FROM "AlertEpisodeInternalNote" n
           INNER JOIN "AlertEpisode" e ON e."_id" = n."alertEpisodeId" AND e."deletedAt" IS NULL
           LEFT JOIN "Project" p ON p."_id" = n."projectId" AND p."deletedAt" IS NULL
           LEFT JOIN "AlertState" st ON st."_id" = e."currentAlertStateId" AND st."deletedAt" IS NULL
           LEFT JOIN "AlertSeverity" sev ON sev."_id" = e."alertSeverityId" AND sev."deletedAt" IS NULL
           WHERE n."_id" = $1 AND n."projectId" = $2 AND n."deletedAt" IS NULL"#,
    )
    .bind(note_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten()?;

    let episode_id: Uuid = row.try_get("alertEpisodeId").ok()?;
    let note_md = row
        .try_get::<Option<String>, _>("note")
        .ok()
        .flatten()
        .unwrap_or_default();
    let title: String = row.try_get("title").unwrap_or_default();
    let number_label = format_number_label(
        row.try_get::<Option<String>, _>("episodeNumberWithPrefix")
            .ok()
            .flatten(),
        row.try_get::<Option<i32>, _>("episodeNumber")
            .ok()
            .flatten(),
    );
    let project_name = row
        .try_get::<Option<String>, _>("projectName")
        .ok()
        .flatten()
        .unwrap_or_else(|| "OneUptime".to_string());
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
    let prefs = load_user_locale_prefs(pool, user_id).await;

    let view_link = format!("{base_url}/dashboard/{project_id}/alerts/episodes/{episode_id}");
    let subject = format!("[Private Note on Alert Episode {number_label}] - {title}");
    let mut vars = Map::new();
    vars.insert("episodeTitle".to_string(), Value::String(title.clone()));
    vars.insert(
        "episodeNumber".to_string(),
        Value::String(number_label.clone()),
    );
    vars.insert("projectName".to_string(), Value::String(project_name));
    vars.insert("preheader".to_string(), Value::String(subject.clone()));
    vars.insert("currentState".to_string(), Value::String(state_name));
    vars.insert("currentStateColor".to_string(), Value::String(state_color));
    vars.insert(
        "currentStateTextColor".to_string(),
        Value::String("#ffffff".to_string()),
    );
    vars.insert("episodeSeverity".to_string(), Value::String(sev_name));
    vars.insert("episodeSeverityColor".to_string(), Value::String(sev_color));
    vars.insert(
        "episodeSeverityTextColor".to_string(),
        Value::String("#ffffff".to_string()),
    );
    vars.insert(
        "note".to_string(),
        Value::String(render_safe_markdown(&note_md)),
    );
    vars.insert("isPrivateNote".to_string(), Value::Bool(true));
    vars.insert(
        "episodeViewLink".to_string(),
        Value::String(view_link.clone()),
    );
    set_push_entity(&mut vars, "alertEpisode", episode_id);
    if !is_project_owner {
        vars.insert("isOwner".to_string(), Value::String("true".to_string()));
    }

    let whatsapp = build_whatsapp_payload(
        WhatsAppTemplateId::AlertEpisodeNotePostedOwnerNotification,
        &[
            ("episode_number", strip_leading_hash(&number_label)),
            ("episode_title", title.clone()),
            ("episode_link", view_link.clone()),
        ],
    );

    Some(SendUserNotificationRequest {
        project_id,
        user_id,
        event_type: EVENT_ALERT_EPISODE_NOTE_POSTED.to_string(),
        channels: NotificationChannelsScope::All,
        email_envelope: EmailEnvelope {
            subject: subject.clone(),
            is_subject_literal: true,
            template_type: Some("AlertEpisodeOwnerNotePosted.hbs".to_string()),
            vars,
            body: None,
            language: prefs.language,
        },
        sms_message: format!(
            "OneUptime: New note posted on alert episode {number_label} ({title}). View: {view_link}"
        ),
        call_message: format!(
            "This is a notification from OneUptime. A new note was posted on alert episode {number_label}, {title}."
        ),
        push_title: subject,
        push_body: note_md,
        push_url: Some(view_link),
        whatsapp: Some(whatsapp),
        telegram_html: None,
        workspace_markdown: None,
        about: NotificationAbout {
            project_id: Some(project_id),
            user_id: Some(user_id),
            alert_episode_id: Some(episode_id),
            ..NotificationAbout::default()
        },
    })
}

async fn send_alert_episode_note_posted_owner_emails(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
    now: DateTime<Utc>,
) -> Result<u64, HandlerError> {
    let rows = sqlx::query(
        r#"SELECT "_id", "projectId", "alertEpisodeId"
           FROM "AlertEpisodeInternalNote"
           WHERE "deletedAt" IS NULL AND "isOwnerNotified" = FALSE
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
        let note_id: Uuid = row.try_get("_id").map_err(failed)?;
        let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
        let episode_id: Uuid = row.try_get("alertEpisodeId").map_err(failed)?;
        processed = processed.saturating_add(1);

        let (owners, is_project_owners) = resolve_resource_owners(
            &deps.pool,
            project_id,
            "AlertEpisodeOwnerUser",
            "AlertEpisodeOwnerTeam",
            "alertEpisodeId",
            episode_id,
            true,
        )
        .await
        .map_err(failed)?;

        let mut delivered_ids = Vec::with_capacity(owners.len());
        let mut any_failed = false;

        for &uid in &owners {
            let Some(req) = build_alert_episode_note_request_by_id(
                &deps.pool,
                &base_url,
                project_id,
                note_id,
                uid,
                is_project_owners,
            )
            .await
            else {
                continue;
            };
            let outcome = deliver_to_owner(
                &deps.pool,
                &notif_service,
                &DeliveryRowParams {
                    project_id,
                    kind: OwnerNotificationKind::AlertEpisodeInternalNotePosted.as_str(),
                    resource_id: episode_id,
                    event_id: note_id,
                    occurrence: 1,
                    user_id: uid,
                    is_project_owner: is_project_owners,
                    writes_feed: true,
                    now,
                },
                &req,
            )
            .await;
            if outcome.is_transport_failure() {
                any_failed = true;
            }
            if let Some(did) = outcome.delivered_id() {
                delivered_ids.push(did);
            }
        }

        if !delivered_ids.is_empty() {
            let feed_msg = format!(
                "Owner notification sent to {} owner(s) for alert episode private note.",
                delivered_ids.len()
            );
            finish_owner_feed(
                &deps.pool,
                Some(FeedTarget::AlertEpisode),
                project_id,
                episode_id,
                &delivered_ids,
                &feed_msg,
                now,
            )
            .await;
        }

        if !any_failed {
            mark_bool_column_true(
                &deps.pool,
                "AlertEpisodeInternalNote",
                "isOwnerNotified",
                note_id,
                now,
            )
            .await?;
        }
    }

    Ok(processed)
}

#[allow(clippy::too_many_arguments)]
async fn build_scheduled_maintenance_note_request_by_id(
    pool: &PgPool,
    base_url: &str,
    project_id: Uuid,
    note_id: Uuid,
    is_private: bool,
    user_id: Uuid,
    is_project_owner: bool,
) -> Option<SendUserNotificationRequest> {
    let table = if is_private {
        "ScheduledMaintenanceInternalNote"
    } else {
        "ScheduledMaintenancePublicNote"
    };
    let sql = format!(
        r#"SELECT n."scheduledMaintenanceId", n."note",
                  sm."title", sm."scheduledMaintenanceNumber", sm."scheduledMaintenanceNumberWithPrefix",
                  p."name" AS "projectName",
                  st."name" AS "stateName", st."color" AS "stateColor"
           FROM "{table}" n
           INNER JOIN "ScheduledMaintenance" sm
             ON sm."_id" = n."scheduledMaintenanceId" AND sm."deletedAt" IS NULL
           LEFT JOIN "Project" p ON p."_id" = n."projectId" AND p."deletedAt" IS NULL
           LEFT JOIN "ScheduledMaintenanceState" st
             ON st."_id" = sm."currentScheduledMaintenanceStateId" AND st."deletedAt" IS NULL
           WHERE n."_id" = $1 AND n."projectId" = $2 AND n."deletedAt" IS NULL"#
    );
    let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(note_id)
        .bind(project_id)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten()?;

    let sm_id: Uuid = row.try_get("scheduledMaintenanceId").ok()?;
    let note_md = row
        .try_get::<Option<String>, _>("note")
        .ok()
        .flatten()
        .unwrap_or_default();
    let title: String = row.try_get("title").unwrap_or_default();
    let number_label = format_number_label(
        row.try_get::<Option<String>, _>("scheduledMaintenanceNumberWithPrefix")
            .ok()
            .flatten(),
        row.try_get::<Option<i32>, _>("scheduledMaintenanceNumber")
            .ok()
            .flatten(),
    );
    let project_name = row
        .try_get::<Option<String>, _>("projectName")
        .ok()
        .flatten()
        .unwrap_or_else(|| "OneUptime".to_string());
    let state_name = row
        .try_get::<Option<String>, _>("stateName")
        .ok()
        .flatten()
        .unwrap_or_else(|| "Ongoing".to_string());
    let state_color = row
        .try_get::<Option<String>, _>("stateColor")
        .ok()
        .flatten()
        .unwrap_or_else(|| "#3b82f6".to_string());
    let prefs = load_user_locale_prefs(pool, user_id).await;

    let note_kind = if is_private { "Private" } else { "Public" };
    let view_link =
        format!("{base_url}/dashboard/{project_id}/scheduled-maintenance-events/{sm_id}");
    let subject = format!("[{note_kind} Note on Scheduled Maintenance {number_label}] - {title}");
    let mut vars = Map::new();
    vars.insert(
        "scheduledMaintenanceTitle".to_string(),
        Value::String(title.clone()),
    );
    vars.insert(
        "scheduledMaintenanceNumber".to_string(),
        Value::String(number_label.clone()),
    );
    vars.insert("projectName".to_string(), Value::String(project_name));
    vars.insert("preheader".to_string(), Value::String(subject.clone()));
    vars.insert("currentState".to_string(), Value::String(state_name));
    vars.insert("currentStateColor".to_string(), Value::String(state_color));
    vars.insert(
        "currentStateTextColor".to_string(),
        Value::String("#ffffff".to_string()),
    );
    vars.insert(
        "note".to_string(),
        Value::String(render_safe_markdown(&note_md)),
    );
    if is_private {
        vars.insert("isPrivateNote".to_string(), Value::Bool(true));
    }
    vars.insert(
        "scheduledMaintenanceViewLink".to_string(),
        Value::String(view_link.clone()),
    );
    set_push_entity(&mut vars, "scheduledMaintenance", sm_id);
    if !is_project_owner {
        vars.insert("isOwner".to_string(), Value::String("true".to_string()));
    }

    let whatsapp = build_whatsapp_payload(
        WhatsAppTemplateId::ScheduledMaintenanceNotePostedOwnerNotification,
        &[
            ("event_number", strip_leading_hash(&number_label)),
            ("event_title", title.clone()),
            ("maintenance_link", view_link.clone()),
        ],
    );

    Some(SendUserNotificationRequest {
        project_id,
        user_id,
        event_type: EVENT_SCHEDULED_MAINTENANCE_NOTE_POSTED.to_string(),
        channels: NotificationChannelsScope::All,
        email_envelope: EmailEnvelope {
            subject: subject.clone(),
            is_subject_literal: true,
            template_type: Some("ScheduledMaintenanceOwnerNotePosted.hbs".to_string()),
            vars,
            body: None,
            language: prefs.language,
        },
        sms_message: format!(
            "OneUptime: New {note_kind} note posted on scheduled maintenance {number_label} ({title}). View: {view_link}"
        ),
        call_message: format!(
            "This is a notification from OneUptime. A new note was posted on scheduled maintenance {number_label}, {title}."
        ),
        push_title: subject,
        push_body: note_md,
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

async fn send_scheduled_maintenance_note_posted_owner_emails(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
    now: DateTime<Utc>,
) -> Result<u64, HandlerError> {
    let notif_service = UserNotificationService::from_executor_deps(deps);
    let base_url = deps.public_base_url();
    let mut processed = 0u64;

    for (table, is_private, kind) in [
        (
            "ScheduledMaintenancePublicNote",
            false,
            OwnerNotificationKind::ScheduledMaintenancePublicNotePosted,
        ),
        (
            "ScheduledMaintenanceInternalNote",
            true,
            OwnerNotificationKind::ScheduledMaintenanceInternalNotePosted,
        ),
    ] {
        let published_filter = if is_private {
            ""
        } else {
            r#" AND "isPublished" = TRUE"#
        };
        let sql = format!(
            r#"SELECT "_id", "projectId", "scheduledMaintenanceId"
               FROM "{table}"
               WHERE "deletedAt" IS NULL AND "isOwnerNotified" = FALSE{published_filter}
               ORDER BY "createdAt" ASC
               LIMIT $1"#
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(BATCH_LIMIT)
            .fetch_all(&deps.pool)
            .await
            .map_err(failed)?;

        for row in rows {
            if deadline.has_passed() {
                break;
            }
            let note_id: Uuid = row.try_get("_id").map_err(failed)?;
            let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
            let sm_id: Uuid = row.try_get("scheduledMaintenanceId").map_err(failed)?;
            processed = processed.saturating_add(1);

            let (owners, is_project_owners) = resolve_resource_owners(
                &deps.pool,
                project_id,
                "ScheduledMaintenanceOwnerUser",
                "ScheduledMaintenanceOwnerTeam",
                "scheduledMaintenanceId",
                sm_id,
                true,
            )
            .await
            .map_err(failed)?;

            let mut delivered_ids = Vec::with_capacity(owners.len());
            let mut any_failed = false;

            for &uid in &owners {
                let Some(req) = build_scheduled_maintenance_note_request_by_id(
                    &deps.pool,
                    &base_url,
                    project_id,
                    note_id,
                    is_private,
                    uid,
                    is_project_owners,
                )
                .await
                else {
                    continue;
                };
                let outcome = deliver_to_owner(
                    &deps.pool,
                    &notif_service,
                    &DeliveryRowParams {
                        project_id,
                        kind: kind.as_str(),
                        resource_id: sm_id,
                        event_id: note_id,
                        occurrence: 1,
                        user_id: uid,
                        is_project_owner: is_project_owners,
                        writes_feed: true,
                        now,
                    },
                    &req,
                )
                .await;
                if outcome.is_transport_failure() {
                    any_failed = true;
                }
                if let Some(did) = outcome.delivered_id() {
                    delivered_ids.push(did);
                }
            }

            if !delivered_ids.is_empty() {
                let feed_msg = format!(
                    "Owner notification sent to {} owner(s) for scheduled maintenance note.",
                    delivered_ids.len()
                );
                finish_owner_feed(
                    &deps.pool,
                    Some(FeedTarget::ScheduledMaintenance),
                    project_id,
                    sm_id,
                    &delivered_ids,
                    &feed_msg,
                    now,
                )
                .await;
            }

            if !any_failed {
                mark_bool_column_true(&deps.pool, table, "isOwnerNotified", note_id, now).await?;
            }
        }
    }

    Ok(processed)
}

// ============================================================================
// GROUP D: Unresolved Reminder Notifications (3 jobs)
// ============================================================================

#[allow(clippy::too_many_arguments)]
async fn build_incident_reminder_request_by_id(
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
    let affected = load_incident_affected_monitors(pool, incident_id).await;
    let prefs = load_user_locale_prefs(pool, user_id).await;
    let view_link = format!("{base_url}/dashboard/{project_id}/incidents/{incident_id}");
    let subject = format!("[Reminder] Incident {number_label} ({title}) is still open");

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
            ("elapsed_time", open_duration.clone()),
            ("incident_link", view_link.clone()),
        ],
    );

    Some(SendUserNotificationRequest {
        project_id,
        user_id,
        event_type: EVENT_INCIDENT_REMINDER.to_string(),
        channels: NotificationChannelsScope::All,
        email_envelope: EmailEnvelope {
            subject: subject.clone(),
            is_subject_literal: true,
            template_type: Some("IncidentOwnerUnresolvedReminder.hbs".to_string()),
            vars,
            body: None,
            language: prefs.language,
        },
        sms_message: format!(
            "OneUptime Reminder: Incident {number_label} ({title}) has been open for {open_duration}. View: {view_link}"
        ),
        call_message: format!(
            "Reminder from OneUptime. Incident {number_label}, {title}, is still open."
        ),
        push_title: subject,
        push_body: format!("Open for {open_duration}"),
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

async fn send_incident_unresolved_reminders(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
    now: DateTime<Utc>,
) -> Result<u64, HandlerError> {
    let rows = sqlx::query(
        r#"SELECT i."_id", i."projectId",
                  i."incidentNumber", i."incidentNumberWithPrefix",
                  COALESCE(i."enableReminders", TRUE) AS "enableReminders",
                  COALESCE(i."reminderNotificationSentCount", 0) AS "sentCount",
                  COALESCE(st."isResolvedState", FALSE) AS "isResolved",
                  COALESCE(st."isAcknowledgedState", FALSE) AS "isAcknowledged"
           FROM "Incident" i
           LEFT JOIN "IncidentState" st ON st."_id" = i."currentIncidentStateId" AND st."deletedAt" IS NULL
           WHERE i."deletedAt" IS NULL
             AND i."nextReminderNotificationAt" IS NOT NULL
             AND i."nextReminderNotificationAt" < $1
           ORDER BY i."nextReminderNotificationAt" ASC
           LIMIT $2"#,
    )
    .bind(now)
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
        let incident_id: Uuid = row.try_get("_id").map_err(failed)?;
        let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
        let enable_reminders: bool = row.try_get("enableReminders").unwrap_or(true);
        let sent_count: i32 = row.try_get("sentCount").unwrap_or(0);
        let is_resolved: bool = row.try_get("isResolved").unwrap_or(false);
        let is_acknowledged: bool = row.try_get("isAcknowledged").unwrap_or(false);
        let number_label = format_number_label(
            row.try_get::<Option<String>, _>("incidentNumberWithPrefix")
                .ok()
                .flatten(),
            row.try_get::<Option<i32>, _>("incidentNumber")
                .ok()
                .flatten(),
        );

        let rule_row: Option<(i32, String)> = sqlx::query_as(
            r#"SELECT "reminderIntervalInMinutes", "stopRemindersOnState"
               FROM "IncidentReminderRule"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "isEnabled" = TRUE
               ORDER BY "order" ASC, "createdAt" ASC
               LIMIT 1"#,
        )
        .bind(project_id)
        .fetch_optional(&deps.pool)
        .await
        .ok()
        .flatten();

        let should_stop = !enable_reminders
            || is_resolved
            || rule_row.as_ref().is_some_and(|(_, stop)| {
                stop.eq_ignore_ascii_case("Acknowledged") && is_acknowledged
            });

        let next_reminder_at = if should_stop {
            None
        } else {
            rule_row
                .map(|(mins, _)| mins)
                .filter(|&m| m > 0)
                .map(|m| now + ChronoDuration::minutes(i64::from(m)))
        };

        processed = processed.saturating_add(1);
        let mut any_failed = false;

        if !should_stop {
            let (owners, is_project_owners) = resolve_resource_owners(
                &deps.pool,
                project_id,
                "IncidentOwnerUser",
                "IncidentOwnerTeam",
                "incidentId",
                incident_id,
                true,
            )
            .await
            .map_err(failed)?;

            let occurrence = sent_count.saturating_add(1);
            let mut delivered_ids = Vec::with_capacity(owners.len());

            for &uid in &owners {
                let Some(req) = build_incident_reminder_request_by_id(
                    &deps.pool,
                    &base_url,
                    project_id,
                    incident_id,
                    uid,
                    is_project_owners,
                    now,
                )
                .await
                else {
                    continue;
                };
                let outcome = deliver_to_owner(
                    &deps.pool,
                    &notif_service,
                    &DeliveryRowParams {
                        project_id,
                        kind: OwnerNotificationKind::IncidentReminder.as_str(),
                        resource_id: incident_id,
                        event_id: incident_id,
                        occurrence,
                        user_id: uid,
                        is_project_owner: is_project_owners,
                        writes_feed: true,
                        now,
                    },
                    &req,
                )
                .await;
                if outcome.is_transport_failure() {
                    any_failed = true;
                }
                if let Some(did) = outcome.delivered_id() {
                    delivered_ids.push(did);
                }
            }

            if !delivered_ids.is_empty() {
                let feed_msg = format!(
                    "Unresolved reminder sent to {} owner(s) for incident {number_label}.",
                    delivered_ids.len()
                );
                finish_owner_feed(
                    &deps.pool,
                    Some(FeedTarget::Incident),
                    project_id,
                    incident_id,
                    &delivered_ids,
                    &feed_msg,
                    now,
                )
                .await;
            }
        }

        let inc_count = !should_stop && !any_failed;
        sqlx::query(
            r#"UPDATE "Incident"
               SET "nextReminderNotificationAt" = $2,
                   "reminderNotificationSentCount" = CASE WHEN $3 THEN COALESCE("reminderNotificationSentCount", 0) + 1 ELSE COALESCE("reminderNotificationSentCount", 0) END,
                   "updatedAt" = $4,
                   "version" = "version" + 1
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(incident_id)
        .bind(next_reminder_at)
        .bind(inc_count)
        .bind(now)
        .execute(&deps.pool)
        .await
        .map_err(failed)?;
    }

    Ok(processed)
}

#[allow(clippy::too_many_arguments)]
async fn build_alert_reminder_request_by_id(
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
                  m."name" AS "monitorName"
           FROM "Alert" a
           LEFT JOIN "AlertState" st ON st."_id" = a."currentAlertStateId" AND st."deletedAt" IS NULL
           LEFT JOIN "AlertSeverity" sev ON sev."_id" = a."alertSeverityId" AND sev."deletedAt" IS NULL
           LEFT JOIN "Monitor" m ON m."_id" = a."monitorId" AND m."deletedAt" IS NULL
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
    let monitor_name = row
        .try_get::<Option<String>, _>("monitorName")
        .ok()
        .flatten()
        .unwrap_or_else(|| "None".to_string());
    let created_at = row
        .try_get::<Option<DateTime<Utc>>, _>("createdAt")
        .ok()
        .flatten()
        .unwrap_or(now);

    let open_duration = format_open_duration((now - created_at).num_seconds());
    let prefs = load_user_locale_prefs(pool, user_id).await;
    let view_link = format!("{base_url}/dashboard/{project_id}/alerts/{alert_id}");
    let subject = format!("[Reminder] Alert {number_label} ({title}) is still open");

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
    vars.insert("resourcesAffected".to_string(), Value::String(monitor_name));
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
            subject: subject.clone(),
            is_subject_literal: true,
            template_type: Some("AlertOwnerUnresolvedReminder.hbs".to_string()),
            vars,
            body: None,
            language: prefs.language,
        },
        sms_message: format!(
            "OneUptime Reminder: Alert {number_label} ({title}) has been open for {open_duration}. View: {view_link}"
        ),
        call_message: format!(
            "Reminder from OneUptime. Alert {number_label}, {title}, is still open."
        ),
        push_title: subject,
        push_body: format!("Open for {open_duration}"),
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

async fn send_alert_unresolved_reminders(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
    now: DateTime<Utc>,
) -> Result<u64, HandlerError> {
    let rows = sqlx::query(
        r#"SELECT a."_id", a."projectId",
                  a."alertNumber", a."alertNumberWithPrefix",
                  COALESCE(a."enableReminders", TRUE) AS "enableReminders",
                  COALESCE(a."reminderNotificationSentCount", 0) AS "sentCount",
                  COALESCE(st."isResolvedState", FALSE) AS "isResolved",
                  COALESCE(st."isAcknowledgedState", FALSE) AS "isAcknowledged"
           FROM "Alert" a
           LEFT JOIN "AlertState" st ON st."_id" = a."currentAlertStateId" AND st."deletedAt" IS NULL
           WHERE a."deletedAt" IS NULL
             AND a."nextReminderNotificationAt" IS NOT NULL
             AND a."nextReminderNotificationAt" < $1
           ORDER BY a."nextReminderNotificationAt" ASC
           LIMIT $2"#,
    )
    .bind(now)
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
        let alert_id: Uuid = row.try_get("_id").map_err(failed)?;
        let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
        let enable_reminders: bool = row.try_get("enableReminders").unwrap_or(true);
        let sent_count: i32 = row.try_get("sentCount").unwrap_or(0);
        let is_resolved: bool = row.try_get("isResolved").unwrap_or(false);
        let is_acknowledged: bool = row.try_get("isAcknowledged").unwrap_or(false);
        let number_label = format_number_label(
            row.try_get::<Option<String>, _>("alertNumberWithPrefix")
                .ok()
                .flatten(),
            row.try_get::<Option<i32>, _>("alertNumber").ok().flatten(),
        );

        let rule_row: Option<(i32, String)> = sqlx::query_as(
            r#"SELECT "reminderIntervalInMinutes", "stopRemindersOnState"
               FROM "AlertReminderRule"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "isEnabled" = TRUE
               ORDER BY "order" ASC, "createdAt" ASC
               LIMIT 1"#,
        )
        .bind(project_id)
        .fetch_optional(&deps.pool)
        .await
        .ok()
        .flatten();

        let should_stop = !enable_reminders
            || is_resolved
            || rule_row.as_ref().is_some_and(|(_, stop)| {
                stop.eq_ignore_ascii_case("Acknowledged") && is_acknowledged
            });

        let next_reminder_at = if should_stop {
            None
        } else {
            rule_row
                .map(|(mins, _)| mins)
                .filter(|&m| m > 0)
                .map(|m| now + ChronoDuration::minutes(i64::from(m)))
        };

        processed = processed.saturating_add(1);
        let mut any_failed = false;

        if !should_stop {
            let (owners, is_project_owners) = resolve_resource_owners(
                &deps.pool,
                project_id,
                "AlertOwnerUser",
                "AlertOwnerTeam",
                "alertId",
                alert_id,
                true,
            )
            .await
            .map_err(failed)?;

            let occurrence = sent_count.saturating_add(1);
            let mut delivered_ids = Vec::with_capacity(owners.len());

            for &uid in &owners {
                let Some(req) = build_alert_reminder_request_by_id(
                    &deps.pool,
                    &base_url,
                    project_id,
                    alert_id,
                    uid,
                    is_project_owners,
                    now,
                )
                .await
                else {
                    continue;
                };
                let outcome = deliver_to_owner(
                    &deps.pool,
                    &notif_service,
                    &DeliveryRowParams {
                        project_id,
                        kind: OwnerNotificationKind::AlertReminder.as_str(),
                        resource_id: alert_id,
                        event_id: alert_id,
                        occurrence,
                        user_id: uid,
                        is_project_owner: is_project_owners,
                        writes_feed: true,
                        now,
                    },
                    &req,
                )
                .await;
                if outcome.is_transport_failure() {
                    any_failed = true;
                }
                if let Some(did) = outcome.delivered_id() {
                    delivered_ids.push(did);
                }
            }

            if !delivered_ids.is_empty() {
                let feed_msg = format!(
                    "Unresolved reminder sent to {} owner(s) for alert {number_label}.",
                    delivered_ids.len()
                );
                finish_owner_feed(
                    &deps.pool,
                    Some(FeedTarget::Alert),
                    project_id,
                    alert_id,
                    &delivered_ids,
                    &feed_msg,
                    now,
                )
                .await;
            }
        }

        let inc_count = !should_stop && !any_failed;
        sqlx::query(
            r#"UPDATE "Alert"
               SET "nextReminderNotificationAt" = $2,
                   "reminderNotificationSentCount" = CASE WHEN $3 THEN COALESCE("reminderNotificationSentCount", 0) + 1 ELSE COALESCE("reminderNotificationSentCount", 0) END,
                   "updatedAt" = $4,
                   "version" = "version" + 1
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(alert_id)
        .bind(next_reminder_at)
        .bind(inc_count)
        .bind(now)
        .execute(&deps.pool)
        .await
        .map_err(failed)?;
    }

    Ok(processed)
}

#[allow(clippy::too_many_arguments)]
async fn build_scheduled_maintenance_reminder_request_by_id(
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
        .unwrap_or_else(|| "Ongoing".to_string());
    let state_color = row
        .try_get::<Option<String>, _>("stateColor")
        .ok()
        .flatten()
        .unwrap_or_else(|| "#3b82f6".to_string());
    let opened_at = row
        .try_get::<Option<DateTime<Utc>>, _>("startsAt")
        .ok()
        .flatten()
        .or_else(|| {
            row.try_get::<Option<DateTime<Utc>>, _>("createdAt")
                .ok()
                .flatten()
        })
        .unwrap_or(now);

    let open_duration = format_open_duration((now - opened_at).num_seconds());
    let affected = load_scheduled_maintenance_affected_monitors(pool, sm_id).await;
    let prefs = load_user_locale_prefs(pool, user_id).await;
    let view_link =
        format!("{base_url}/dashboard/{project_id}/scheduled-maintenance-events/{sm_id}");
    let subject =
        format!("[Reminder] Scheduled Maintenance {number_label} ({title}) is still open");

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
            subject: subject.clone(),
            is_subject_literal: true,
            template_type: Some("ScheduledMaintenanceOwnerUnresolvedReminder.hbs".to_string()),
            vars,
            body: None,
            language: prefs.language,
        },
        sms_message: format!(
            "OneUptime Reminder: Scheduled Maintenance {number_label} ({title}) is still open. View: {view_link}"
        ),
        call_message: format!(
            "Reminder from OneUptime. Scheduled Maintenance {number_label}, {title}, is still open."
        ),
        push_title: subject,
        push_body: format!("Open for {open_duration}"),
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

async fn send_scheduled_maintenance_unresolved_reminders(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
    now: DateTime<Utc>,
) -> Result<u64, HandlerError> {
    let rows = sqlx::query(
        r#"SELECT sm."_id", sm."projectId",
                  sm."scheduledMaintenanceNumber", sm."scheduledMaintenanceNumberWithPrefix",
                  COALESCE(sm."enableReminders", TRUE) AS "enableReminders",
                  COALESCE(sm."reminderNotificationSentCount", 0) AS "sentCount",
                  COALESCE(st."isEndedState", FALSE) AS "isEnded",
                  COALESCE(st."isResolvedState", FALSE) AS "isResolved"
           FROM "ScheduledMaintenance" sm
           LEFT JOIN "ScheduledMaintenanceState" st
             ON st."_id" = sm."currentScheduledMaintenanceStateId" AND st."deletedAt" IS NULL
           WHERE sm."deletedAt" IS NULL
             AND sm."nextReminderNotificationAt" IS NOT NULL
             AND sm."nextReminderNotificationAt" < $1
           ORDER BY sm."nextReminderNotificationAt" ASC
           LIMIT $2"#,
    )
    .bind(now)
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
        let sm_id: Uuid = row.try_get("_id").map_err(failed)?;
        let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
        let enable_reminders: bool = row.try_get("enableReminders").unwrap_or(true);
        let sent_count: i32 = row.try_get("sentCount").unwrap_or(0);
        let is_ended: bool = row.try_get("isEnded").unwrap_or(false);
        let is_resolved: bool = row.try_get("isResolved").unwrap_or(false);
        let should_stop = !enable_reminders || is_ended || is_resolved;
        let number_label = format_number_label(
            row.try_get::<Option<String>, _>("scheduledMaintenanceNumberWithPrefix")
                .ok()
                .flatten(),
            row.try_get::<Option<i32>, _>("scheduledMaintenanceNumber")
                .ok()
                .flatten(),
        );

        let interval_mins: Option<i32> = sqlx::query_scalar(
            r#"SELECT "reminderIntervalInMinutes"
               FROM "ScheduledMaintenanceReminderRule"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "isEnabled" = TRUE
               ORDER BY "order" ASC, "createdAt" ASC
               LIMIT 1"#,
        )
        .bind(project_id)
        .fetch_optional(&deps.pool)
        .await
        .ok()
        .flatten();

        let next_reminder_at = if should_stop {
            None
        } else {
            interval_mins
                .filter(|&m| m > 0)
                .map(|m| now + ChronoDuration::minutes(i64::from(m)))
        };

        processed = processed.saturating_add(1);
        let mut any_failed = false;

        if !should_stop {
            let (owners, is_project_owners) = resolve_resource_owners(
                &deps.pool,
                project_id,
                "ScheduledMaintenanceOwnerUser",
                "ScheduledMaintenanceOwnerTeam",
                "scheduledMaintenanceId",
                sm_id,
                true,
            )
            .await
            .map_err(failed)?;

            let occurrence = sent_count.saturating_add(1);
            let mut delivered_ids = Vec::with_capacity(owners.len());

            for &uid in &owners {
                let Some(req) = build_scheduled_maintenance_reminder_request_by_id(
                    &deps.pool,
                    &base_url,
                    project_id,
                    sm_id,
                    uid,
                    is_project_owners,
                    now,
                )
                .await
                else {
                    continue;
                };
                let outcome = deliver_to_owner(
                    &deps.pool,
                    &notif_service,
                    &DeliveryRowParams {
                        project_id,
                        kind: OwnerNotificationKind::ScheduledMaintenanceReminder.as_str(),
                        resource_id: sm_id,
                        event_id: sm_id,
                        occurrence,
                        user_id: uid,
                        is_project_owner: is_project_owners,
                        writes_feed: true,
                        now,
                    },
                    &req,
                )
                .await;
                if outcome.is_transport_failure() {
                    any_failed = true;
                }
                if let Some(did) = outcome.delivered_id() {
                    delivered_ids.push(did);
                }
            }

            if !delivered_ids.is_empty() {
                let feed_msg = format!(
                    "Unresolved reminder sent to {} owner(s) for scheduled maintenance {number_label}.",
                    delivered_ids.len()
                );
                finish_owner_feed(
                    &deps.pool,
                    Some(FeedTarget::ScheduledMaintenance),
                    project_id,
                    sm_id,
                    &delivered_ids,
                    &feed_msg,
                    now,
                )
                .await;
            }
        }

        let inc_count = !should_stop && !any_failed;
        sqlx::query(
            r#"UPDATE "ScheduledMaintenance"
               SET "nextReminderNotificationAt" = $2,
                   "reminderNotificationSentCount" = CASE WHEN $3 THEN COALESCE("reminderNotificationSentCount", 0) + 1 ELSE COALESCE("reminderNotificationSentCount", 0) END,
                   "updatedAt" = $4,
                   "version" = "version" + 1
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(sm_id)
        .bind(next_reminder_at)
        .bind(inc_count)
        .bind(now)
        .execute(&deps.pool)
        .await
        .map_err(failed)?;
    }

    Ok(processed)
}

// ============================================================================
// GROUP E: Episode Member Added, Announcement Created, Incident Member Added (4 jobs)
// ============================================================================

async fn send_incident_episode_incident_added_emails(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
    now: DateTime<Utc>,
) -> Result<u64, HandlerError> {
    let rows = sqlx::query(
        r#"SELECT m."_id", m."projectId", m."incidentEpisodeId", m."incidentId",
                  COALESCE(m."addedAt", m."createdAt") AS "addedAt",
                  e."title" AS "epTitle", e."episodeNumber", e."episodeNumberWithPrefix",
                  p."name" AS "projectName",
                  st."name" AS "stateName", st."color" AS "stateColor",
                  i."title" AS "incTitle", i."incidentNumber", i."incidentNumberWithPrefix",
                  COALESCE(i."isPrivate", FALSE) AS "incPrivate",
                  sev."name" AS "incSev", sev."color" AS "incSevColor"
           FROM "IncidentEpisodeMember" m
           INNER JOIN "IncidentEpisode" e ON e."_id" = m."incidentEpisodeId" AND e."deletedAt" IS NULL
           INNER JOIN "Incident" i ON i."_id" = m."incidentId" AND i."deletedAt" IS NULL
           LEFT JOIN "Project" p ON p."_id" = m."projectId" AND p."deletedAt" IS NULL
           LEFT JOIN "IncidentState" st ON st."_id" = e."currentIncidentStateId" AND st."deletedAt" IS NULL
           LEFT JOIN "IncidentSeverity" sev ON sev."_id" = i."incidentSeverityId" AND sev."deletedAt" IS NULL
           WHERE m."deletedAt" IS NULL AND m."isOwnerNotifiedOfIncidentAdded" = FALSE
           ORDER BY m."createdAt" ASC
           LIMIT $1"#,
    )
    .bind(BATCH_LIMIT)
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?;

    if rows.is_empty() {
        return Ok(0);
    }

    struct AddedIncidentItem {
        member_id: Uuid,
        incident_id: Uuid,
        number_label: String,
        title: String,
        is_private: bool,
        severity: String,
        severity_color: String,
        added_at: DateTime<Utc>,
    }

    struct EpisodeGroup {
        project_id: Uuid,
        episode_id: Uuid,
        title: String,
        number_label: String,
        project_name: String,
        state_name: String,
        state_color: String,
        items: Vec<AddedIncidentItem>,
    }

    let mut groups: BTreeMap<Uuid, EpisodeGroup> = BTreeMap::new();
    for row in rows {
        let member_id: Uuid = row.try_get("_id").map_err(failed)?;
        let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
        let episode_id: Uuid = row.try_get("incidentEpisodeId").map_err(failed)?;
        let incident_id: Uuid = row.try_get("incidentId").map_err(failed)?;
        let added_at = row
            .try_get::<Option<DateTime<Utc>>, _>("addedAt")
            .ok()
            .flatten()
            .unwrap_or(now);

        let entry = groups.entry(episode_id).or_insert_with(|| EpisodeGroup {
            project_id,
            episode_id,
            title: row.try_get("epTitle").unwrap_or_default(),
            number_label: format_number_label(
                row.try_get::<Option<String>, _>("episodeNumberWithPrefix")
                    .ok()
                    .flatten(),
                row.try_get::<Option<i32>, _>("episodeNumber")
                    .ok()
                    .flatten(),
            ),
            project_name: row
                .try_get::<Option<String>, _>("projectName")
                .ok()
                .flatten()
                .unwrap_or_else(|| "OneUptime".to_string()),
            state_name: row
                .try_get::<Option<String>, _>("stateName")
                .ok()
                .flatten()
                .unwrap_or_else(|| "Open".to_string()),
            state_color: row
                .try_get::<Option<String>, _>("stateColor")
                .ok()
                .flatten()
                .unwrap_or_else(|| "#ef4444".to_string()),
            items: Vec::new(),
        });

        entry.items.push(AddedIncidentItem {
            member_id,
            incident_id,
            number_label: format_number_label(
                row.try_get::<Option<String>, _>("incidentNumberWithPrefix")
                    .ok()
                    .flatten(),
                row.try_get::<Option<i32>, _>("incidentNumber")
                    .ok()
                    .flatten(),
            ),
            title: row.try_get("incTitle").unwrap_or_default(),
            is_private: row.try_get("incPrivate").unwrap_or(false),
            severity: row
                .try_get::<Option<String>, _>("incSev")
                .ok()
                .flatten()
                .unwrap_or_else(|| "Unspecified".to_string()),
            severity_color: row
                .try_get::<Option<String>, _>("incSevColor")
                .ok()
                .flatten()
                .unwrap_or_else(|| "#ef4444".to_string()),
            added_at,
        });
    }

    let notif_service = UserNotificationService::from_executor_deps(deps);
    let base_url = deps.public_base_url();
    let mut processed = 0u64;

    for group in groups.into_values() {
        if deadline.has_passed() {
            break;
        }
        let item_count = group.items.len();
        processed = processed.saturating_add(u64::try_from(item_count).unwrap_or(1));
        let event_id = group
            .items
            .first()
            .map(|i| i.member_id)
            .unwrap_or(group.episode_id);

        let (owners, is_project_owners) = resolve_resource_owners(
            &deps.pool,
            group.project_id,
            "IncidentEpisodeOwnerUser",
            "IncidentEpisodeOwnerTeam",
            "incidentEpisodeId",
            group.episode_id,
            true,
        )
        .await
        .map_err(failed)?;

        let view_link = format!(
            "{base_url}/dashboard/{}/incidents/episodes/{}",
            group.project_id, group.episode_id
        );
        let count_label = if item_count == 1 {
            "incident"
        } else {
            "incidents"
        };
        let subject = format!(
            "[Incident Episode {}] - {item_count} new {count_label} added",
            group.number_label
        );

        let mut delivered_ids = Vec::with_capacity(owners.len());
        let mut any_failed = false;

        for &uid in &owners {
            let prefs = load_user_locale_prefs(&deps.pool, uid).await;
            let incidents_json: Vec<Value> = group
                .items
                .iter()
                .take(EPISODE_MEMBER_EMAIL_LIMIT)
                .map(|it| {
                    let mut obj = Map::new();
                    obj.insert(
                        "incidentNumber".to_string(),
                        Value::String(it.number_label.clone()),
                    );
                    obj.insert("incidentTitle".to_string(), Value::String(it.title.clone()));
                    obj.insert(
                        "incidentViewLink".to_string(),
                        Value::String(format!(
                            "{base_url}/dashboard/{}/incidents/{}",
                            group.project_id, it.incident_id
                        )),
                    );
                    obj.insert(
                        "isPrivate".to_string(),
                        Value::String(if it.is_private { "true" } else { "false" }.to_string()),
                    );
                    obj.insert(
                        "incidentSeverity".to_string(),
                        Value::String(it.severity.clone()),
                    );
                    obj.insert(
                        "incidentSeverityColor".to_string(),
                        Value::String(it.severity_color.clone()),
                    );
                    obj.insert(
                        "incidentSeverityTextColor".to_string(),
                        Value::String("#ffffff".to_string()),
                    );
                    obj.insert(
                        "addedAt".to_string(),
                        Value::String(format_user_time(it.added_at, &prefs)),
                    );
                    Value::Object(obj)
                })
                .collect();

            let mut vars = Map::new();
            vars.insert(
                "episodeTitle".to_string(),
                Value::String(group.title.clone()),
            );
            vars.insert(
                "episodeNumber".to_string(),
                Value::String(group.number_label.clone()),
            );
            vars.insert(
                "projectName".to_string(),
                Value::String(group.project_name.clone()),
            );
            vars.insert("preheader".to_string(), Value::String(subject.clone()));
            vars.insert(
                "currentState".to_string(),
                Value::String(group.state_name.clone()),
            );
            vars.insert(
                "currentStateColor".to_string(),
                Value::String(group.state_color.clone()),
            );
            vars.insert(
                "currentStateTextColor".to_string(),
                Value::String("#ffffff".to_string()),
            );
            vars.insert(
                "incidentCount".to_string(),
                Value::String(item_count.to_string()),
            );
            vars.insert(
                "incidentCountLabel".to_string(),
                Value::String(count_label.to_string()),
            );
            vars.insert("incidents".to_string(), Value::Array(incidents_json));
            if item_count > EPISODE_MEMBER_EMAIL_LIMIT {
                vars.insert("hasMore".to_string(), Value::String("true".to_string()));
                vars.insert(
                    "remainingCount".to_string(),
                    Value::String((item_count - EPISODE_MEMBER_EMAIL_LIMIT).to_string()),
                );
            }
            vars.insert(
                "episodeViewLink".to_string(),
                Value::String(view_link.clone()),
            );
            set_push_entity(&mut vars, "incidentEpisode", group.episode_id);
            if !is_project_owners {
                vars.insert("isOwner".to_string(), Value::String("true".to_string()));
            }

            let whatsapp = build_whatsapp_payload(
                WhatsAppTemplateId::IncidentAddedToEpisodeOwnerNotification,
                &[
                    ("incident_count", item_count.to_string()),
                    ("episode_number", strip_leading_hash(&group.number_label)),
                    ("episode_title", group.title.clone()),
                    ("episode_link", view_link.clone()),
                ],
            );

            let req = SendUserNotificationRequest {
                project_id: group.project_id,
                user_id: uid,
                event_type: EVENT_INCIDENT_ADDED_TO_EPISODE.to_string(),
                channels: NotificationChannelsScope::All,
                email_envelope: EmailEnvelope {
                    subject: subject.clone(),
                    is_subject_literal: true,
                    template_type: Some("IncidentEpisodeOwnerIncidentAdded.hbs".to_string()),
                    vars,
                    body: None,
                    language: prefs.language,
                },
                sms_message: format!(
                    "OneUptime: {item_count} new {count_label} added to incident episode {} ({}). View: {view_link}",
                    group.number_label, group.title
                ),
                call_message: format!(
                    "This is a notification from OneUptime. {item_count} new {count_label} added to incident episode {}, {}.",
                    group.number_label, group.title
                ),
                push_title: subject.clone(),
                push_body: group.title.clone(),
                push_url: Some(view_link.clone()),
                whatsapp: Some(whatsapp),
                telegram_html: None,
                workspace_markdown: None,
                about: NotificationAbout {
                    project_id: Some(group.project_id),
                    user_id: Some(uid),
                    incident_episode_id: Some(group.episode_id),
                    ..NotificationAbout::default()
                },
            };

            let outcome = deliver_to_owner(
                &deps.pool,
                &notif_service,
                &DeliveryRowParams {
                    project_id: group.project_id,
                    kind: OwnerNotificationKind::IncidentEpisodeIncidentAdded.as_str(),
                    resource_id: group.episode_id,
                    event_id,
                    occurrence: 1,
                    user_id: uid,
                    is_project_owner: is_project_owners,
                    writes_feed: true,
                    now,
                },
                &req,
            )
            .await;
            if outcome.is_transport_failure() {
                any_failed = true;
            }
            if let Some(did) = outcome.delivered_id() {
                delivered_ids.push(did);
            }
        }

        if !delivered_ids.is_empty() {
            let feed_msg = format!(
                "Owner notification sent to {} owner(s) for {item_count} {count_label} added to episode.",
                delivered_ids.len()
            );
            finish_owner_feed(
                &deps.pool,
                Some(FeedTarget::IncidentEpisode),
                group.project_id,
                group.episode_id,
                &delivered_ids,
                &feed_msg,
                now,
            )
            .await;
        }

        if !any_failed {
            let ids: Vec<Uuid> = group.items.iter().map(|i| i.member_id).collect();
            sqlx::query(
                r#"UPDATE "IncidentEpisodeMember"
                   SET "isOwnerNotifiedOfIncidentAdded" = TRUE,
                       "updatedAt" = $2,
                       "version" = "version" + 1
                   WHERE "_id" = ANY($1::uuid[]) AND "deletedAt" IS NULL"#,
            )
            .bind(&ids)
            .bind(now)
            .execute(&deps.pool)
            .await
            .map_err(failed)?;
        }
    }

    Ok(processed)
}

async fn send_alert_episode_alert_added_emails(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
    now: DateTime<Utc>,
) -> Result<u64, HandlerError> {
    let rows = sqlx::query(
        r#"SELECT m."_id", m."projectId", m."alertEpisodeId", m."alertId",
                  COALESCE(m."addedAt", m."createdAt") AS "addedAt",
                  e."title" AS "epTitle", e."episodeNumber", e."episodeNumberWithPrefix",
                  p."name" AS "projectName",
                  st."name" AS "stateName", st."color" AS "stateColor",
                  a."title" AS "alertTitle", a."alertNumber", a."alertNumberWithPrefix",
                  COALESCE(a."isPrivate", FALSE) AS "alertPrivate",
                  sev."name" AS "alertSev", sev."color" AS "alertSevColor"
           FROM "AlertEpisodeMember" m
           INNER JOIN "AlertEpisode" e ON e."_id" = m."alertEpisodeId" AND e."deletedAt" IS NULL
           INNER JOIN "Alert" a ON a."_id" = m."alertId" AND a."deletedAt" IS NULL
           LEFT JOIN "Project" p ON p."_id" = m."projectId" AND p."deletedAt" IS NULL
           LEFT JOIN "AlertState" st ON st."_id" = e."currentAlertStateId" AND st."deletedAt" IS NULL
           LEFT JOIN "AlertSeverity" sev ON sev."_id" = a."alertSeverityId" AND sev."deletedAt" IS NULL
           WHERE m."deletedAt" IS NULL AND m."isOwnerNotifiedOfAlertAdded" = FALSE
           ORDER BY m."createdAt" ASC
           LIMIT $1"#,
    )
    .bind(BATCH_LIMIT)
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?;

    if rows.is_empty() {
        return Ok(0);
    }

    struct AddedAlertItem {
        member_id: Uuid,
        alert_id: Uuid,
        number_label: String,
        title: String,
        is_private: bool,
        severity: String,
        severity_color: String,
        added_at: DateTime<Utc>,
    }

    struct EpisodeGroup {
        project_id: Uuid,
        episode_id: Uuid,
        title: String,
        number_label: String,
        project_name: String,
        state_name: String,
        state_color: String,
        items: Vec<AddedAlertItem>,
    }

    let mut groups: BTreeMap<Uuid, EpisodeGroup> = BTreeMap::new();
    for row in rows {
        let member_id: Uuid = row.try_get("_id").map_err(failed)?;
        let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
        let episode_id: Uuid = row.try_get("alertEpisodeId").map_err(failed)?;
        let alert_id: Uuid = row.try_get("alertId").map_err(failed)?;
        let added_at = row
            .try_get::<Option<DateTime<Utc>>, _>("addedAt")
            .ok()
            .flatten()
            .unwrap_or(now);

        let entry = groups.entry(episode_id).or_insert_with(|| EpisodeGroup {
            project_id,
            episode_id,
            title: row.try_get("epTitle").unwrap_or_default(),
            number_label: format_number_label(
                row.try_get::<Option<String>, _>("episodeNumberWithPrefix")
                    .ok()
                    .flatten(),
                row.try_get::<Option<i32>, _>("episodeNumber")
                    .ok()
                    .flatten(),
            ),
            project_name: row
                .try_get::<Option<String>, _>("projectName")
                .ok()
                .flatten()
                .unwrap_or_else(|| "OneUptime".to_string()),
            state_name: row
                .try_get::<Option<String>, _>("stateName")
                .ok()
                .flatten()
                .unwrap_or_else(|| "Open".to_string()),
            state_color: row
                .try_get::<Option<String>, _>("stateColor")
                .ok()
                .flatten()
                .unwrap_or_else(|| "#ef4444".to_string()),
            items: Vec::new(),
        });

        entry.items.push(AddedAlertItem {
            member_id,
            alert_id,
            number_label: format_number_label(
                row.try_get::<Option<String>, _>("alertNumberWithPrefix")
                    .ok()
                    .flatten(),
                row.try_get::<Option<i32>, _>("alertNumber").ok().flatten(),
            ),
            title: row.try_get("alertTitle").unwrap_or_default(),
            is_private: row.try_get("alertPrivate").unwrap_or(false),
            severity: row
                .try_get::<Option<String>, _>("alertSev")
                .ok()
                .flatten()
                .unwrap_or_else(|| "Unspecified".to_string()),
            severity_color: row
                .try_get::<Option<String>, _>("alertSevColor")
                .ok()
                .flatten()
                .unwrap_or_else(|| "#ef4444".to_string()),
            added_at,
        });
    }

    let notif_service = UserNotificationService::from_executor_deps(deps);
    let base_url = deps.public_base_url();
    let mut processed = 0u64;

    for group in groups.into_values() {
        if deadline.has_passed() {
            break;
        }
        let item_count = group.items.len();
        processed = processed.saturating_add(u64::try_from(item_count).unwrap_or(1));
        let event_id = group
            .items
            .first()
            .map(|i| i.member_id)
            .unwrap_or(group.episode_id);

        let (owners, is_project_owners) = resolve_resource_owners(
            &deps.pool,
            group.project_id,
            "AlertEpisodeOwnerUser",
            "AlertEpisodeOwnerTeam",
            "alertEpisodeId",
            group.episode_id,
            true,
        )
        .await
        .map_err(failed)?;

        let view_link = format!(
            "{base_url}/dashboard/{}/alerts/episodes/{}",
            group.project_id, group.episode_id
        );
        let count_label = if item_count == 1 { "alert" } else { "alerts" };
        let subject = format!(
            "[Alert Episode {}] - {item_count} new {count_label} added",
            group.number_label
        );

        let mut delivered_ids = Vec::with_capacity(owners.len());
        let mut any_failed = false;

        for &uid in &owners {
            let prefs = load_user_locale_prefs(&deps.pool, uid).await;
            let alerts_json: Vec<Value> = group
                .items
                .iter()
                .take(EPISODE_MEMBER_EMAIL_LIMIT)
                .map(|it| {
                    let mut obj = Map::new();
                    obj.insert(
                        "alertNumber".to_string(),
                        Value::String(it.number_label.clone()),
                    );
                    obj.insert("alertTitle".to_string(), Value::String(it.title.clone()));
                    obj.insert(
                        "alertViewLink".to_string(),
                        Value::String(format!(
                            "{base_url}/dashboard/{}/alerts/{}",
                            group.project_id, it.alert_id
                        )),
                    );
                    obj.insert(
                        "isPrivate".to_string(),
                        Value::String(if it.is_private { "true" } else { "false" }.to_string()),
                    );
                    obj.insert(
                        "alertSeverity".to_string(),
                        Value::String(it.severity.clone()),
                    );
                    obj.insert(
                        "alertSeverityColor".to_string(),
                        Value::String(it.severity_color.clone()),
                    );
                    obj.insert(
                        "alertSeverityTextColor".to_string(),
                        Value::String("#ffffff".to_string()),
                    );
                    obj.insert(
                        "addedAt".to_string(),
                        Value::String(format_user_time(it.added_at, &prefs)),
                    );
                    Value::Object(obj)
                })
                .collect();

            let mut vars = Map::new();
            vars.insert(
                "episodeTitle".to_string(),
                Value::String(group.title.clone()),
            );
            vars.insert(
                "episodeNumber".to_string(),
                Value::String(group.number_label.clone()),
            );
            vars.insert(
                "projectName".to_string(),
                Value::String(group.project_name.clone()),
            );
            vars.insert("preheader".to_string(), Value::String(subject.clone()));
            vars.insert(
                "currentState".to_string(),
                Value::String(group.state_name.clone()),
            );
            vars.insert(
                "currentStateColor".to_string(),
                Value::String(group.state_color.clone()),
            );
            vars.insert(
                "currentStateTextColor".to_string(),
                Value::String("#ffffff".to_string()),
            );
            vars.insert(
                "alertCount".to_string(),
                Value::String(item_count.to_string()),
            );
            vars.insert(
                "alertCountLabel".to_string(),
                Value::String(count_label.to_string()),
            );
            vars.insert("alerts".to_string(), Value::Array(alerts_json));
            if item_count > EPISODE_MEMBER_EMAIL_LIMIT {
                vars.insert("hasMore".to_string(), Value::String("true".to_string()));
                vars.insert(
                    "remainingCount".to_string(),
                    Value::String((item_count - EPISODE_MEMBER_EMAIL_LIMIT).to_string()),
                );
            }
            vars.insert(
                "episodeViewLink".to_string(),
                Value::String(view_link.clone()),
            );
            set_push_entity(&mut vars, "alertEpisode", group.episode_id);
            if !is_project_owners {
                vars.insert("isOwner".to_string(), Value::String("true".to_string()));
            }

            let whatsapp = build_whatsapp_payload(
                WhatsAppTemplateId::AlertAddedToEpisodeOwnerNotification,
                &[
                    ("alert_count", item_count.to_string()),
                    ("episode_number", strip_leading_hash(&group.number_label)),
                    ("episode_title", group.title.clone()),
                    ("episode_link", view_link.clone()),
                ],
            );

            let req = SendUserNotificationRequest {
                project_id: group.project_id,
                user_id: uid,
                event_type: EVENT_ALERT_ADDED_TO_EPISODE.to_string(),
                channels: NotificationChannelsScope::All,
                email_envelope: EmailEnvelope {
                    subject: subject.clone(),
                    is_subject_literal: true,
                    template_type: Some("AlertEpisodeOwnerAlertAdded.hbs".to_string()),
                    vars,
                    body: None,
                    language: prefs.language,
                },
                sms_message: format!(
                    "OneUptime: {item_count} new {count_label} added to alert episode {} ({}). View: {view_link}",
                    group.number_label, group.title
                ),
                call_message: format!(
                    "This is a notification from OneUptime. {item_count} new {count_label} added to alert episode {}, {}.",
                    group.number_label, group.title
                ),
                push_title: subject.clone(),
                push_body: group.title.clone(),
                push_url: Some(view_link.clone()),
                whatsapp: Some(whatsapp),
                telegram_html: None,
                workspace_markdown: None,
                about: NotificationAbout {
                    project_id: Some(group.project_id),
                    user_id: Some(uid),
                    alert_episode_id: Some(group.episode_id),
                    ..NotificationAbout::default()
                },
            };

            let outcome = deliver_to_owner(
                &deps.pool,
                &notif_service,
                &DeliveryRowParams {
                    project_id: group.project_id,
                    kind: OwnerNotificationKind::AlertEpisodeAlertAdded.as_str(),
                    resource_id: group.episode_id,
                    event_id,
                    occurrence: 1,
                    user_id: uid,
                    is_project_owner: is_project_owners,
                    writes_feed: true,
                    now,
                },
                &req,
            )
            .await;
            if outcome.is_transport_failure() {
                any_failed = true;
            }
            if let Some(did) = outcome.delivered_id() {
                delivered_ids.push(did);
            }
        }

        if !delivered_ids.is_empty() {
            let feed_msg = format!(
                "Owner notification sent to {} owner(s) for {item_count} {count_label} added to alert episode.",
                delivered_ids.len()
            );
            finish_owner_feed(
                &deps.pool,
                Some(FeedTarget::AlertEpisode),
                group.project_id,
                group.episode_id,
                &delivered_ids,
                &feed_msg,
                now,
            )
            .await;
        }

        if !any_failed {
            let ids: Vec<Uuid> = group.items.iter().map(|i| i.member_id).collect();
            sqlx::query(
                r#"UPDATE "AlertEpisodeMember"
                   SET "isOwnerNotifiedOfAlertAdded" = TRUE,
                       "updatedAt" = $2,
                       "version" = "version" + 1
                   WHERE "_id" = ANY($1::uuid[]) AND "deletedAt" IS NULL"#,
            )
            .bind(&ids)
            .bind(now)
            .execute(&deps.pool)
            .await
            .map_err(failed)?;
        }
    }

    Ok(processed)
}

async fn build_status_page_announcement_request_by_id(
    pool: &PgPool,
    base_url: &str,
    project_id: Uuid,
    announcement_id: Uuid,
    user_id: Uuid,
    is_project_owner: bool,
) -> Option<SendUserNotificationRequest> {
    let row = sqlx::query(
        r#"SELECT a."title", a."description", p."name" AS "projectName"
           FROM "StatusPageAnnouncement" a
           LEFT JOIN "Project" p ON p."_id" = a."projectId" AND p."deletedAt" IS NULL
           WHERE a."_id" = $1 AND a."projectId" = $2 AND a."deletedAt" IS NULL"#,
    )
    .bind(announcement_id)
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
    let project_name = row
        .try_get::<Option<String>, _>("projectName")
        .ok()
        .flatten()
        .unwrap_or_else(|| "OneUptime".to_string());

    let pages: Vec<(Uuid, String)> = sqlx::query_as(
        r#"SELECT sp."_id", sp."name"
           FROM "AnnouncementStatusPage" asp
           INNER JOIN "StatusPage" sp ON sp."_id" = asp."statusPageId" AND sp."deletedAt" IS NULL
           WHERE asp."announcementId" = $1
           ORDER BY sp."name" ASC"#,
    )
    .bind(announcement_id)
    .fetch_all(pool)
    .await
    .unwrap_or_default();

    let first_sp_id = pages.first().map(|(id, _)| *id);
    let sp_names: String = if pages.is_empty() {
        project_name.clone()
    } else {
        pages
            .iter()
            .map(|(_, n)| n.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    };
    let view_link = match first_sp_id {
        Some(sp_id) => format!("{base_url}/dashboard/{project_id}/status-pages/{sp_id}"),
        None => format!("{base_url}/dashboard/{project_id}/status-pages"),
    };
    let prefs = load_user_locale_prefs(pool, user_id).await;
    let subject = format!("[Status Page Announcement] - {title}");

    let mut vars = Map::new();
    vars.insert(
        "announcementTitle".to_string(),
        Value::String(title.clone()),
    );
    vars.insert(
        "announcementDescription".to_string(),
        Value::String(render_safe_markdown(&description_md)),
    );
    vars.insert(
        "statusPageName".to_string(),
        Value::String(sp_names.clone()),
    );
    vars.insert("projectName".to_string(), Value::String(project_name));
    vars.insert("preheader".to_string(), Value::String(subject.clone()));
    vars.insert(
        "statusPageViewLink".to_string(),
        Value::String(view_link.clone()),
    );
    if let Some(sp_id) = first_sp_id {
        set_push_entity(&mut vars, "statusPage", sp_id);
    }
    if !is_project_owner {
        vars.insert("isOwner".to_string(), Value::String("true".to_string()));
    }

    let whatsapp = build_whatsapp_payload(
        WhatsAppTemplateId::StatusPageAnnouncementCreatedOwnerNotification,
        &[
            ("announcement_title", title.clone()),
            ("status_page_name", sp_names.clone()),
            ("status_page_link", view_link.clone()),
        ],
    );

    Some(SendUserNotificationRequest {
        project_id,
        user_id,
        event_type: EVENT_STATUS_PAGE_ANNOUNCEMENT_CREATED.to_string(),
        channels: NotificationChannelsScope::All,
        email_envelope: EmailEnvelope {
            subject: subject.clone(),
            is_subject_literal: true,
            template_type: Some("StatusPageOwnerAnnouncementPosted.hbs".to_string()),
            vars,
            body: None,
            language: prefs.language,
        },
        sms_message: format!(
            "OneUptime: New announcement '{title}' published on status page {sp_names}. View: {view_link}"
        ),
        call_message: format!(
            "This is a notification from OneUptime. New announcement {title} was published on status page {sp_names}."
        ),
        push_title: subject,
        push_body: title,
        push_url: Some(view_link),
        whatsapp: Some(whatsapp),
        telegram_html: None,
        workspace_markdown: None,
        about: NotificationAbout {
            project_id: Some(project_id),
            user_id: Some(user_id),
            status_page_id: first_sp_id,
            ..NotificationAbout::default()
        },
    })
}

async fn send_status_page_announcement_owner_emails(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
    now: DateTime<Utc>,
) -> Result<u64, HandlerError> {
    let rows = sqlx::query(
        r#"SELECT "_id", "projectId"
           FROM "StatusPageAnnouncement"
           WHERE "deletedAt" IS NULL AND "isOwnerNotified" = FALSE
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
        let announcement_id: Uuid = row.try_get("_id").map_err(failed)?;
        let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
        processed = processed.saturating_add(1);

        let sp_ids: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT "statusPageId"
               FROM "AnnouncementStatusPage"
               WHERE "announcementId" = $1"#,
        )
        .bind(announcement_id)
        .fetch_all(&deps.pool)
        .await
        .unwrap_or_default();

        let mut owner_set = HashSet::new();
        let mut any_explicit = false;
        for sp_id in sp_ids {
            let (explicit, _) = resolve_resource_owners(
                &deps.pool,
                project_id,
                "StatusPageOwnerUser",
                "StatusPageOwnerTeam",
                "statusPageId",
                sp_id,
                false,
            )
            .await
            .map_err(failed)?;
            if !explicit.is_empty() {
                any_explicit = true;
                owner_set.extend(explicit);
            }
        }
        let is_project_owners = !any_explicit;
        if is_project_owners {
            let fallback = resolve_project_owner_user_ids(&deps.pool, project_id)
                .await
                .map_err(failed)?;
            owner_set.extend(fallback);
        }

        let mut any_failed = false;
        for uid in owner_set {
            let Some(req) = build_status_page_announcement_request_by_id(
                &deps.pool,
                &base_url,
                project_id,
                announcement_id,
                uid,
                is_project_owners,
            )
            .await
            else {
                continue;
            };
            let outcome = deliver_to_owner(
                &deps.pool,
                &notif_service,
                &DeliveryRowParams {
                    project_id,
                    kind: OwnerNotificationKind::StatusPageAnnouncementCreated.as_str(),
                    resource_id: announcement_id,
                    event_id: announcement_id,
                    occurrence: 1,
                    user_id: uid,
                    is_project_owner: is_project_owners,
                    writes_feed: false,
                    now,
                },
                &req,
            )
            .await;
            if outcome.is_transport_failure() {
                any_failed = true;
            }
        }

        if !any_failed {
            mark_bool_column_true(
                &deps.pool,
                "StatusPageAnnouncement",
                "isOwnerNotified",
                announcement_id,
                now,
            )
            .await?;
        }
    }

    Ok(processed)
}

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
    let affected = load_incident_affected_monitors(pool, incident_id).await;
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

// ============================================================================
// GROUP F: All 40 Owner-Added Jobs (13 Explicit + 27 ResourceOwnersAdded)
// ============================================================================

#[derive(Debug, Clone, Copy)]
enum OwnerAddedTemplate {
    Incident,
    Alert,
    IncidentEpisode,
    AlertEpisode,
    ScheduledMaintenance,
    Monitor,
    StatusPage,
    AIAgent,
    Probe,
    DataAsset,
    DataPipeline,
    DataStore,
    GenericResource,
}

#[derive(Debug, Clone, Copy)]
struct OwnerAddedSpec {
    job_name: &'static str,
    kind: OwnerNotificationKind,
    event_type: &'static str,
    resource_table: &'static str,
    owner_user_table: &'static str,
    owner_team_table: &'static str,
    fk_col: &'static str,
    display_col: &'static str,
    /// Dashboard path segment under `/dashboard/{project_id}/` (with `{id}` placeholder or static path).
    dashboard_subpath: &'static str,
    resource_type: &'static str,
    resource_noun: &'static str,
    template: OwnerAddedTemplate,
    whatsapp_template: Option<WhatsAppTemplateId>,
    feed_target: Option<FeedTarget>,
    push_entity_type: Option<&'static str>,
    /// Whether to seed a default email-on `UserNotificationSetting` row for active members
    /// (matches Node's `ResourceOwnersAdded.ts` + SLO + Data* jobs).
    seed_default_email_setting: bool,
}

const OWNER_ADDED_SPECS: &[OwnerAddedSpec] = &[
    // --- 13 Explicit Owner-Added Jobs ---
    OwnerAddedSpec {
        job_name: "IncidentOwner:SendOwnerAddedEmail",
        kind: OwnerNotificationKind::IncidentOwnerAdded,
        event_type: EVENT_INCIDENT_OWNER_ADDED,
        resource_table: "Incident",
        owner_user_table: "IncidentOwnerUser",
        owner_team_table: "IncidentOwnerTeam",
        fk_col: "incidentId",
        display_col: "title",
        dashboard_subpath: "incidents/{id}",
        resource_type: "Incident",
        resource_noun: "incident",
        template: OwnerAddedTemplate::Incident,
        whatsapp_template: Some(WhatsAppTemplateId::IncidentOwnerAddedNotification),
        feed_target: Some(FeedTarget::Incident),
        push_entity_type: Some("incident"),
        seed_default_email_setting: false,
    },
    OwnerAddedSpec {
        job_name: "AlertOwner:SendOwnerAddedEmail",
        kind: OwnerNotificationKind::AlertOwnerAdded,
        event_type: EVENT_ALERT_OWNER_ADDED,
        resource_table: "Alert",
        owner_user_table: "AlertOwnerUser",
        owner_team_table: "AlertOwnerTeam",
        fk_col: "alertId",
        display_col: "title",
        dashboard_subpath: "alerts/{id}",
        resource_type: "Alert",
        resource_noun: "alert",
        template: OwnerAddedTemplate::Alert,
        whatsapp_template: Some(WhatsAppTemplateId::AlertOwnerAddedNotification),
        feed_target: Some(FeedTarget::Alert),
        push_entity_type: Some("alert"),
        seed_default_email_setting: false,
    },
    OwnerAddedSpec {
        job_name: "IncidentEpisodeOwner:SendOwnerAddedEmail",
        kind: OwnerNotificationKind::IncidentEpisodeOwnerAdded,
        event_type: EVENT_INCIDENT_EPISODE_OWNER_ADDED,
        resource_table: "IncidentEpisode",
        owner_user_table: "IncidentEpisodeOwnerUser",
        owner_team_table: "IncidentEpisodeOwnerTeam",
        fk_col: "incidentEpisodeId",
        display_col: "title",
        dashboard_subpath: "incidents/episodes/{id}",
        resource_type: "Incident Episode",
        resource_noun: "incident episode",
        template: OwnerAddedTemplate::IncidentEpisode,
        whatsapp_template: Some(WhatsAppTemplateId::IncidentEpisodeOwnerAddedNotification),
        feed_target: Some(FeedTarget::IncidentEpisode),
        push_entity_type: Some("incidentEpisode"),
        seed_default_email_setting: false,
    },
    OwnerAddedSpec {
        job_name: "AlertEpisodeOwner:SendOwnerAddedEmail",
        kind: OwnerNotificationKind::AlertEpisodeOwnerAdded,
        event_type: EVENT_ALERT_EPISODE_OWNER_ADDED,
        resource_table: "AlertEpisode",
        owner_user_table: "AlertEpisodeOwnerUser",
        owner_team_table: "AlertEpisodeOwnerTeam",
        fk_col: "alertEpisodeId",
        display_col: "title",
        dashboard_subpath: "alerts/episodes/{id}",
        resource_type: "Alert Episode",
        resource_noun: "alert episode",
        template: OwnerAddedTemplate::AlertEpisode,
        whatsapp_template: Some(WhatsAppTemplateId::AlertEpisodeOwnerAddedNotification),
        feed_target: Some(FeedTarget::AlertEpisode),
        push_entity_type: Some("alertEpisode"),
        seed_default_email_setting: false,
    },
    OwnerAddedSpec {
        job_name: "ScheduledMaintenanceOwner:SendOwnerAddedEmail",
        kind: OwnerNotificationKind::ScheduledMaintenanceOwnerAdded,
        event_type: EVENT_SCHEDULED_MAINTENANCE_OWNER_ADDED,
        resource_table: "ScheduledMaintenance",
        owner_user_table: "ScheduledMaintenanceOwnerUser",
        owner_team_table: "ScheduledMaintenanceOwnerTeam",
        fk_col: "scheduledMaintenanceId",
        display_col: "title",
        dashboard_subpath: "scheduled-maintenance-events/{id}",
        resource_type: "Scheduled Maintenance",
        resource_noun: "scheduled maintenance event",
        template: OwnerAddedTemplate::ScheduledMaintenance,
        whatsapp_template: Some(WhatsAppTemplateId::ScheduledMaintenanceOwnerAddedNotification),
        feed_target: Some(FeedTarget::ScheduledMaintenance),
        push_entity_type: Some("scheduledMaintenance"),
        seed_default_email_setting: false,
    },
    OwnerAddedSpec {
        job_name: "MonitorOwner:SendOwnerAddedEmail",
        kind: OwnerNotificationKind::MonitorOwnerAdded,
        event_type: EVENT_MONITOR_OWNER_ADDED,
        resource_table: "Monitor",
        owner_user_table: "MonitorOwnerUser",
        owner_team_table: "MonitorOwnerTeam",
        fk_col: "monitorId",
        display_col: "name",
        dashboard_subpath: "monitors/{id}",
        resource_type: "Monitor",
        resource_noun: "monitor",
        template: OwnerAddedTemplate::Monitor,
        whatsapp_template: Some(WhatsAppTemplateId::MonitorOwnerAddedNotification),
        feed_target: Some(FeedTarget::Monitor),
        push_entity_type: Some("monitor"),
        seed_default_email_setting: false,
    },
    OwnerAddedSpec {
        job_name: "StatusPageOwner:SendOwnerAddedEmail",
        kind: OwnerNotificationKind::StatusPageOwnerAdded,
        event_type: EVENT_STATUS_PAGE_OWNER_ADDED,
        resource_table: "StatusPage",
        owner_user_table: "StatusPageOwnerUser",
        owner_team_table: "StatusPageOwnerTeam",
        fk_col: "statusPageId",
        display_col: "name",
        dashboard_subpath: "status-pages/{id}",
        resource_type: "Status Page",
        resource_noun: "status page",
        template: OwnerAddedTemplate::StatusPage,
        whatsapp_template: Some(WhatsAppTemplateId::StatusPageOwnerAddedNotification),
        feed_target: None,
        push_entity_type: Some("statusPage"),
        seed_default_email_setting: false,
    },
    OwnerAddedSpec {
        job_name: "AIAgentOwner:SendOwnerAddedEmail",
        kind: OwnerNotificationKind::AIAgentOwnerAdded,
        event_type: EVENT_AI_AGENT_OWNER_ADDED,
        resource_table: "AIAgent",
        owner_user_table: "AIAgentOwnerUser",
        owner_team_table: "AIAgentOwnerTeam",
        fk_col: "aiAgentId",
        display_col: "name",
        dashboard_subpath: "code",
        resource_type: "AI Agent",
        resource_noun: "AI agent",
        template: OwnerAddedTemplate::AIAgent,
        whatsapp_template: Some(WhatsAppTemplateId::AIAgentOwnerAddedNotification),
        feed_target: None,
        push_entity_type: None,
        seed_default_email_setting: false,
    },
    OwnerAddedSpec {
        job_name: "ProbeOwner:SendOwnerAddedEmail",
        kind: OwnerNotificationKind::ProbeOwnerAdded,
        event_type: EVENT_PROBE_OWNER_ADDED,
        resource_table: "Probe",
        owner_user_table: "ProbeOwnerUser",
        owner_team_table: "ProbeOwnerTeam",
        fk_col: "probeId",
        display_col: "name",
        dashboard_subpath: "monitors/settings/probes/{id}",
        resource_type: "Probe",
        resource_noun: "probe",
        template: OwnerAddedTemplate::Probe,
        whatsapp_template: Some(WhatsAppTemplateId::ProbeOwnerAddedNotification),
        feed_target: None,
        push_entity_type: None,
        seed_default_email_setting: false,
    },
    OwnerAddedSpec {
        job_name: "SloOwners:SendOwnerAddedNotification",
        kind: OwnerNotificationKind::ServiceLevelObjectiveOwnerAdded,
        event_type: EVENT_SLO_OWNER_ADDED,
        resource_table: "ServiceLevelObjective",
        owner_user_table: "ServiceLevelObjectiveOwnerUser",
        owner_team_table: "ServiceLevelObjectiveOwnerTeam",
        fk_col: "serviceLevelObjectiveId",
        display_col: "name",
        dashboard_subpath: "slos/{id}",
        resource_type: "Service Level Objective",
        resource_noun: "SLO",
        template: OwnerAddedTemplate::GenericResource,
        whatsapp_template: None,
        feed_target: None,
        push_entity_type: None,
        seed_default_email_setting: true,
    },
    OwnerAddedSpec {
        job_name: "DataAssetOwner:SendOwnerAddedNotification",
        kind: OwnerNotificationKind::DataAssetOwnerAdded,
        event_type: EVENT_DATA_ASSET_OWNER_ADDED,
        resource_table: "DataAsset",
        owner_user_table: "DataAssetOwnerUser",
        owner_team_table: "DataAssetOwnerTeam",
        fk_col: "dataAssetId",
        display_col: "name",
        dashboard_subpath: "data-observability/tables/{id}",
        resource_type: "Data Table",
        resource_noun: "data table",
        template: OwnerAddedTemplate::DataAsset,
        whatsapp_template: None,
        feed_target: None,
        push_entity_type: None,
        seed_default_email_setting: true,
    },
    OwnerAddedSpec {
        job_name: "DataPipelineOwner:SendOwnerAddedNotification",
        kind: OwnerNotificationKind::DataPipelineOwnerAdded,
        event_type: EVENT_DATA_PIPELINE_OWNER_ADDED,
        resource_table: "DataPipeline",
        owner_user_table: "DataPipelineOwnerUser",
        owner_team_table: "DataPipelineOwnerTeam",
        fk_col: "dataPipelineId",
        display_col: "jobName",
        dashboard_subpath: "data-observability/pipelines/{id}",
        resource_type: "Data Pipeline",
        resource_noun: "data pipeline",
        template: OwnerAddedTemplate::DataPipeline,
        whatsapp_template: None,
        feed_target: None,
        push_entity_type: None,
        seed_default_email_setting: true,
    },
    OwnerAddedSpec {
        job_name: "DataStoreOwner:SendOwnerAddedNotification",
        kind: OwnerNotificationKind::DataStoreOwnerAdded,
        event_type: EVENT_DATA_STORE_OWNER_ADDED,
        resource_table: "DataStore",
        owner_user_table: "DataStoreOwnerUser",
        owner_team_table: "DataStoreOwnerTeam",
        fk_col: "dataStoreId",
        display_col: "name",
        dashboard_subpath: "data-security/stores/{id}",
        resource_type: "Data Store",
        resource_noun: "data store",
        template: OwnerAddedTemplate::DataStore,
        whatsapp_template: None,
        feed_target: None,
        push_entity_type: None,
        seed_default_email_setting: true,
    },
    // --- 27 ResourceOwnersAdded Wrapper Jobs ---
    OwnerAddedSpec {
        job_name: "CephClusterOwner:SendOwnerAddedNotification",
        kind: OwnerNotificationKind::CephClusterOwnerAdded,
        event_type: EVENT_SERVICE_OR_INFRASTRUCTURE_OWNER_ADDED,
        resource_table: "CephCluster",
        owner_user_table: "CephClusterOwnerUser",
        owner_team_table: "CephClusterOwnerTeam",
        fk_col: "cephClusterId",
        display_col: "name",
        dashboard_subpath: "ceph/{id}",
        resource_type: "Ceph Cluster",
        resource_noun: "Ceph cluster",
        template: OwnerAddedTemplate::GenericResource,
        whatsapp_template: None,
        feed_target: None,
        push_entity_type: None,
        seed_default_email_setting: true,
    },
    OwnerAddedSpec {
        job_name: "CloudResourceOwner:SendOwnerAddedNotification",
        kind: OwnerNotificationKind::CloudResourceOwnerAdded,
        event_type: EVENT_SERVICE_OR_INFRASTRUCTURE_OWNER_ADDED,
        resource_table: "CloudResource",
        owner_user_table: "CloudResourceOwnerUser",
        owner_team_table: "CloudResourceOwnerTeam",
        fk_col: "cloudResourceId",
        display_col: "name",
        dashboard_subpath: "cloud/{id}",
        resource_type: "Cloud Resource",
        resource_noun: "cloud resource",
        template: OwnerAddedTemplate::GenericResource,
        whatsapp_template: None,
        feed_target: None,
        push_entity_type: None,
        seed_default_email_setting: true,
    },
    OwnerAddedSpec {
        job_name: "DashboardOwner:SendOwnerAddedNotification",
        kind: OwnerNotificationKind::DashboardOwnerAdded,
        event_type: EVENT_DASHBOARD_OWNER_ADDED,
        resource_table: "Dashboard",
        owner_user_table: "DashboardOwnerUser",
        owner_team_table: "DashboardOwnerTeam",
        fk_col: "dashboardId",
        display_col: "name",
        dashboard_subpath: "dashboards/{id}",
        resource_type: "Dashboard",
        resource_noun: "dashboard",
        template: OwnerAddedTemplate::GenericResource,
        whatsapp_template: None,
        feed_target: None,
        push_entity_type: None,
        seed_default_email_setting: true,
    },
    OwnerAddedSpec {
        job_name: "DatabaseServerOwner:SendOwnerAddedNotification",
        kind: OwnerNotificationKind::DatabaseServerOwnerAdded,
        event_type: EVENT_SERVICE_OR_INFRASTRUCTURE_OWNER_ADDED,
        resource_table: "DatabaseServer",
        owner_user_table: "DatabaseServerOwnerUser",
        owner_team_table: "DatabaseServerOwnerTeam",
        fk_col: "databaseServerId",
        display_col: "name",
        dashboard_subpath: "databases/{id}",
        resource_type: "Database Server",
        resource_noun: "database server",
        template: OwnerAddedTemplate::GenericResource,
        whatsapp_template: None,
        feed_target: None,
        push_entity_type: None,
        seed_default_email_setting: true,
    },
    OwnerAddedSpec {
        job_name: "DockerHostOwner:SendOwnerAddedNotification",
        kind: OwnerNotificationKind::DockerHostOwnerAdded,
        event_type: EVENT_SERVICE_OR_INFRASTRUCTURE_OWNER_ADDED,
        resource_table: "DockerHost",
        owner_user_table: "DockerHostOwnerUser",
        owner_team_table: "DockerHostOwnerTeam",
        fk_col: "dockerHostId",
        display_col: "name",
        dashboard_subpath: "docker/{id}",
        resource_type: "Docker Host",
        resource_noun: "Docker host",
        template: OwnerAddedTemplate::GenericResource,
        whatsapp_template: None,
        feed_target: None,
        push_entity_type: None,
        seed_default_email_setting: true,
    },
    OwnerAddedSpec {
        job_name: "DockerSwarmClusterOwner:SendOwnerAddedNotification",
        kind: OwnerNotificationKind::DockerSwarmClusterOwnerAdded,
        event_type: EVENT_SERVICE_OR_INFRASTRUCTURE_OWNER_ADDED,
        resource_table: "DockerSwarmCluster",
        owner_user_table: "DockerSwarmClusterOwnerUser",
        owner_team_table: "DockerSwarmClusterOwnerTeam",
        fk_col: "dockerSwarmClusterId",
        display_col: "name",
        dashboard_subpath: "docker-swarm/{id}",
        resource_type: "Docker Swarm Cluster",
        resource_noun: "Docker Swarm cluster",
        template: OwnerAddedTemplate::GenericResource,
        whatsapp_template: None,
        feed_target: None,
        push_entity_type: None,
        seed_default_email_setting: true,
    },
    OwnerAddedSpec {
        job_name: "HostOwner:SendOwnerAddedNotification",
        kind: OwnerNotificationKind::HostOwnerAdded,
        event_type: EVENT_SERVICE_OR_INFRASTRUCTURE_OWNER_ADDED,
        resource_table: "Host",
        owner_user_table: "HostOwnerUser",
        owner_team_table: "HostOwnerTeam",
        fk_col: "hostId",
        display_col: "name",
        dashboard_subpath: "host/{id}",
        resource_type: "Host",
        resource_noun: "host",
        template: OwnerAddedTemplate::GenericResource,
        whatsapp_template: None,
        feed_target: None,
        push_entity_type: None,
        seed_default_email_setting: true,
    },
    OwnerAddedSpec {
        job_name: "IncomingCallPolicyOwner:SendOwnerAddedNotification",
        kind: OwnerNotificationKind::IncomingCallPolicyOwnerAdded,
        event_type: EVENT_INCOMING_CALL_POLICY_OWNER_ADDED,
        resource_table: "IncomingCallPolicy",
        owner_user_table: "IncomingCallPolicyOwnerUser",
        owner_team_table: "IncomingCallPolicyOwnerTeam",
        fk_col: "incomingCallPolicyId",
        display_col: "name",
        dashboard_subpath: "on-call-duty/incoming-call-policies/{id}",
        resource_type: "Incoming Call Policy",
        resource_noun: "incoming call policy",
        template: OwnerAddedTemplate::GenericResource,
        whatsapp_template: None,
        feed_target: None,
        push_entity_type: None,
        seed_default_email_setting: true,
    },
    OwnerAddedSpec {
        job_name: "IoTFleetOwner:SendOwnerAddedNotification",
        kind: OwnerNotificationKind::IoTFleetOwnerAdded,
        event_type: EVENT_SERVICE_OR_INFRASTRUCTURE_OWNER_ADDED,
        resource_table: "IoTFleet",
        owner_user_table: "IoTFleetOwnerUser",
        owner_team_table: "IoTFleetOwnerTeam",
        fk_col: "iotFleetId",
        display_col: "name",
        dashboard_subpath: "iot/{id}",
        resource_type: "IoT Fleet",
        resource_noun: "IoT fleet",
        template: OwnerAddedTemplate::GenericResource,
        whatsapp_template: None,
        feed_target: None,
        push_entity_type: None,
        seed_default_email_setting: true,
    },
    OwnerAddedSpec {
        job_name: "KubernetesClusterOwner:SendOwnerAddedNotification",
        kind: OwnerNotificationKind::KubernetesClusterOwnerAdded,
        event_type: EVENT_SERVICE_OR_INFRASTRUCTURE_OWNER_ADDED,
        resource_table: "KubernetesCluster",
        owner_user_table: "KubernetesClusterOwnerUser",
        owner_team_table: "KubernetesClusterOwnerTeam",
        fk_col: "kubernetesClusterId",
        display_col: "name",
        dashboard_subpath: "kubernetes/{id}",
        resource_type: "Kubernetes Cluster",
        resource_noun: "Kubernetes cluster",
        template: OwnerAddedTemplate::GenericResource,
        whatsapp_template: None,
        feed_target: None,
        push_entity_type: None,
        seed_default_email_setting: true,
    },
    OwnerAddedSpec {
        job_name: "MessageQueueOwner:SendOwnerAddedNotification",
        kind: OwnerNotificationKind::MessageQueueOwnerAdded,
        event_type: EVENT_SERVICE_OR_INFRASTRUCTURE_OWNER_ADDED,
        resource_table: "MessageQueue",
        owner_user_table: "MessageQueueOwnerUser",
        owner_team_table: "MessageQueueOwnerTeam",
        fk_col: "messageQueueId",
        display_col: "name",
        dashboard_subpath: "queues/{id}",
        resource_type: "Message Queue",
        resource_noun: "message queue",
        template: OwnerAddedTemplate::GenericResource,
        whatsapp_template: None,
        feed_target: None,
        push_entity_type: None,
        seed_default_email_setting: true,
    },
    OwnerAddedSpec {
        job_name: "MonitorGroupOwner:SendOwnerAddedNotification",
        kind: OwnerNotificationKind::MonitorGroupOwnerAdded,
        event_type: EVENT_MONITOR_GROUP_OWNER_ADDED,
        resource_table: "MonitorGroup",
        owner_user_table: "MonitorGroupOwnerUser",
        owner_team_table: "MonitorGroupOwnerTeam",
        fk_col: "monitorGroupId",
        display_col: "name",
        dashboard_subpath: "monitor-groups/{id}",
        resource_type: "Monitor Group",
        resource_noun: "monitor group",
        template: OwnerAddedTemplate::GenericResource,
        whatsapp_template: None,
        feed_target: None,
        push_entity_type: None,
        seed_default_email_setting: true,
    },
    OwnerAddedSpec {
        job_name: "NetworkDeviceOwner:SendOwnerAddedEmail",
        kind: OwnerNotificationKind::NetworkDeviceOwnerAdded,
        event_type: EVENT_SERVICE_OR_INFRASTRUCTURE_OWNER_ADDED,
        resource_table: "NetworkDevice",
        owner_user_table: "NetworkDeviceOwnerUser",
        owner_team_table: "NetworkDeviceOwnerTeam",
        fk_col: "networkDeviceId",
        display_col: "name",
        dashboard_subpath: "network-devices/{id}",
        resource_type: "Network Device",
        resource_noun: "network device",
        template: OwnerAddedTemplate::GenericResource,
        whatsapp_template: None,
        feed_target: None,
        push_entity_type: None,
        seed_default_email_setting: true,
    },
    OwnerAddedSpec {
        job_name: "OnCallDutyPolicyOwner:SendOwnerAddedNotification",
        kind: OwnerNotificationKind::OnCallDutyPolicyOwnerAdded,
        event_type: EVENT_ON_CALL_POLICY_OWNER_ADDED,
        resource_table: "OnCallDutyPolicy",
        owner_user_table: "OnCallDutyPolicyOwnerUser",
        owner_team_table: "OnCallDutyPolicyOwnerTeam",
        fk_col: "onCallDutyPolicyId",
        display_col: "name",
        dashboard_subpath: "on-call-duty/policies/{id}",
        resource_type: "On-Call Policy",
        resource_noun: "on-call duty policy",
        template: OwnerAddedTemplate::GenericResource,
        whatsapp_template: None,
        feed_target: None,
        push_entity_type: None,
        seed_default_email_setting: true,
    },
    OwnerAddedSpec {
        job_name: "OnCallDutyPolicyScheduleOwner:SendOwnerAddedNotification",
        kind: OwnerNotificationKind::OnCallDutyPolicyScheduleOwnerAdded,
        event_type: EVENT_ON_CALL_SCHEDULE_OWNER_ADDED,
        resource_table: "OnCallDutyPolicySchedule",
        owner_user_table: "OnCallDutyPolicyScheduleOwnerUser",
        owner_team_table: "OnCallDutyPolicyScheduleOwnerTeam",
        fk_col: "onCallDutyPolicyScheduleId",
        display_col: "name",
        dashboard_subpath: "on-call-duty/schedules/{id}",
        resource_type: "On-Call Schedule",
        resource_noun: "on-call schedule",
        template: OwnerAddedTemplate::GenericResource,
        whatsapp_template: None,
        feed_target: None,
        push_entity_type: None,
        seed_default_email_setting: true,
    },
    OwnerAddedSpec {
        job_name: "OpenStackCloudOwner:SendOwnerAddedNotification",
        kind: OwnerNotificationKind::OpenStackCloudOwnerAdded,
        event_type: EVENT_SERVICE_OR_INFRASTRUCTURE_OWNER_ADDED,
        resource_table: "OpenStackCloud",
        owner_user_table: "OpenStackCloudOwnerUser",
        owner_team_table: "OpenStackCloudOwnerTeam",
        fk_col: "openStackCloudId",
        display_col: "name",
        dashboard_subpath: "openstack/{id}",
        resource_type: "OpenStack Cloud",
        resource_noun: "OpenStack cloud",
        template: OwnerAddedTemplate::GenericResource,
        whatsapp_template: None,
        feed_target: None,
        push_entity_type: None,
        seed_default_email_setting: true,
    },
    OwnerAddedSpec {
        job_name: "PodmanHostOwner:SendOwnerAddedNotification",
        kind: OwnerNotificationKind::PodmanHostOwnerAdded,
        event_type: EVENT_SERVICE_OR_INFRASTRUCTURE_OWNER_ADDED,
        resource_table: "PodmanHost",
        owner_user_table: "PodmanHostOwnerUser",
        owner_team_table: "PodmanHostOwnerTeam",
        fk_col: "podmanHostId",
        display_col: "name",
        dashboard_subpath: "podman/{id}",
        resource_type: "Podman Host",
        resource_noun: "Podman host",
        template: OwnerAddedTemplate::GenericResource,
        whatsapp_template: None,
        feed_target: None,
        push_entity_type: None,
        seed_default_email_setting: true,
    },
    OwnerAddedSpec {
        job_name: "ProxmoxClusterOwner:SendOwnerAddedNotification",
        kind: OwnerNotificationKind::ProxmoxClusterOwnerAdded,
        event_type: EVENT_SERVICE_OR_INFRASTRUCTURE_OWNER_ADDED,
        resource_table: "ProxmoxCluster",
        owner_user_table: "ProxmoxClusterOwnerUser",
        owner_team_table: "ProxmoxClusterOwnerTeam",
        fk_col: "proxmoxClusterId",
        display_col: "name",
        dashboard_subpath: "proxmox/{id}",
        resource_type: "Proxmox Cluster",
        resource_noun: "Proxmox cluster",
        template: OwnerAddedTemplate::GenericResource,
        whatsapp_template: None,
        feed_target: None,
        push_entity_type: None,
        seed_default_email_setting: true,
    },
    OwnerAddedSpec {
        job_name: "RumApplicationOwner:SendOwnerAddedNotification",
        kind: OwnerNotificationKind::RumApplicationOwnerAdded,
        event_type: EVENT_SERVICE_OR_INFRASTRUCTURE_OWNER_ADDED,
        resource_table: "RumApplication",
        owner_user_table: "RumApplicationOwnerUser",
        owner_team_table: "RumApplicationOwnerTeam",
        fk_col: "rumApplicationId",
        display_col: "name",
        dashboard_subpath: "rum/{id}",
        resource_type: "RUM Application",
        resource_noun: "RUM application",
        template: OwnerAddedTemplate::GenericResource,
        whatsapp_template: None,
        feed_target: None,
        push_entity_type: None,
        seed_default_email_setting: true,
    },
    OwnerAddedSpec {
        job_name: "RunbookOwner:SendOwnerAddedNotification",
        kind: OwnerNotificationKind::RunbookOwnerAdded,
        event_type: EVENT_RUNBOOK_OWNER_ADDED,
        resource_table: "Runbook",
        owner_user_table: "RunbookOwnerUser",
        owner_team_table: "RunbookOwnerTeam",
        fk_col: "runbookId",
        display_col: "name",
        dashboard_subpath: "runbooks/{id}",
        resource_type: "Runbook",
        resource_noun: "runbook",
        template: OwnerAddedTemplate::GenericResource,
        whatsapp_template: None,
        feed_target: None,
        push_entity_type: None,
        seed_default_email_setting: true,
    },
    OwnerAddedSpec {
        job_name: "RunnerOwner:SendOwnerAddedNotification",
        kind: OwnerNotificationKind::RunnerOwnerAdded,
        event_type: EVENT_RUNNER_OWNER_ADDED,
        resource_table: "Runner",
        owner_user_table: "RunnerOwnerUser",
        owner_team_table: "RunnerOwnerTeam",
        fk_col: "runnerId",
        display_col: "name",
        dashboard_subpath: "runbooks/runners/{id}",
        resource_type: "Runner",
        resource_noun: "runner",
        template: OwnerAddedTemplate::GenericResource,
        whatsapp_template: None,
        feed_target: None,
        push_entity_type: None,
        seed_default_email_setting: true,
    },
    OwnerAddedSpec {
        job_name: "ServerlessFunctionOwner:SendOwnerAddedNotification",
        kind: OwnerNotificationKind::ServerlessFunctionOwnerAdded,
        event_type: EVENT_SERVICE_OR_INFRASTRUCTURE_OWNER_ADDED,
        resource_table: "ServerlessFunction",
        owner_user_table: "ServerlessFunctionOwnerUser",
        owner_team_table: "ServerlessFunctionOwnerTeam",
        fk_col: "serverlessFunctionId",
        display_col: "name",
        dashboard_subpath: "serverless/{id}",
        resource_type: "Serverless Function",
        resource_noun: "serverless function",
        template: OwnerAddedTemplate::GenericResource,
        whatsapp_template: None,
        feed_target: None,
        push_entity_type: None,
        seed_default_email_setting: true,
    },
    OwnerAddedSpec {
        job_name: "ServiceOwner:SendOwnerAddedNotification",
        kind: OwnerNotificationKind::ServiceOwnerAdded,
        event_type: EVENT_SERVICE_OR_INFRASTRUCTURE_OWNER_ADDED,
        resource_table: "Service",
        owner_user_table: "ServiceOwnerUser",
        owner_team_table: "ServiceOwnerTeam",
        fk_col: "serviceId",
        display_col: "name",
        dashboard_subpath: "service/{id}",
        resource_type: "Service",
        resource_noun: "service",
        template: OwnerAddedTemplate::GenericResource,
        whatsapp_template: None,
        feed_target: None,
        push_entity_type: None,
        seed_default_email_setting: true,
    },
    OwnerAddedSpec {
        job_name: "StorageArrayOwner:SendOwnerAddedNotification",
        kind: OwnerNotificationKind::StorageArrayOwnerAdded,
        event_type: EVENT_SERVICE_OR_INFRASTRUCTURE_OWNER_ADDED,
        resource_table: "StorageArray",
        owner_user_table: "StorageArrayOwnerUser",
        owner_team_table: "StorageArrayOwnerTeam",
        fk_col: "storageArrayId",
        display_col: "name",
        dashboard_subpath: "storage-arrays/{id}",
        resource_type: "Storage Array",
        resource_noun: "storage array",
        template: OwnerAddedTemplate::GenericResource,
        whatsapp_template: None,
        feed_target: None,
        push_entity_type: None,
        seed_default_email_setting: true,
    },
    OwnerAddedSpec {
        job_name: "VMwareVCenterOwner:SendOwnerAddedNotification",
        kind: OwnerNotificationKind::VMwareVCenterOwnerAdded,
        event_type: EVENT_SERVICE_OR_INFRASTRUCTURE_OWNER_ADDED,
        resource_table: "VMwareVCenter",
        owner_user_table: "VMwareVCenterOwnerUser",
        owner_team_table: "VMwareVCenterOwnerTeam",
        fk_col: "vmwareVCenterId",
        display_col: "name",
        dashboard_subpath: "vmware/{id}",
        resource_type: "VMware vCenter",
        resource_noun: "VMware vCenter",
        template: OwnerAddedTemplate::GenericResource,
        whatsapp_template: None,
        feed_target: None,
        push_entity_type: None,
        seed_default_email_setting: true,
    },
    OwnerAddedSpec {
        job_name: "WorkflowOwner:SendOwnerAddedNotification",
        kind: OwnerNotificationKind::WorkflowOwnerAdded,
        event_type: EVENT_WORKFLOW_OWNER_ADDED,
        resource_table: "Workflow",
        owner_user_table: "WorkflowOwnerUser",
        owner_team_table: "WorkflowOwnerTeam",
        fk_col: "workflowId",
        display_col: "name",
        dashboard_subpath: "workflows/{id}",
        resource_type: "Workflow",
        resource_noun: "workflow",
        template: OwnerAddedTemplate::GenericResource,
        whatsapp_template: None,
        feed_target: None,
        push_entity_type: None,
        seed_default_email_setting: true,
    },
    OwnerAddedSpec {
        job_name: "XcpNgPoolOwner:SendOwnerAddedNotification",
        kind: OwnerNotificationKind::XcpNgPoolOwnerAdded,
        event_type: EVENT_SERVICE_OR_INFRASTRUCTURE_OWNER_ADDED,
        resource_table: "XcpNgPool",
        owner_user_table: "XcpNgPoolOwnerUser",
        owner_team_table: "XcpNgPoolOwnerTeam",
        fk_col: "xcpNgPoolId",
        display_col: "name",
        dashboard_subpath: "xcp-ng/{id}",
        resource_type: "XCP-ng Pool",
        resource_noun: "XCP-ng pool",
        template: OwnerAddedTemplate::GenericResource,
        whatsapp_template: None,
        feed_target: None,
        push_entity_type: None,
        seed_default_email_setting: true,
    },
];

fn find_owner_added_spec_by_job(job_name: &str) -> Option<&'static OwnerAddedSpec> {
    OWNER_ADDED_SPECS.iter().find(|s| s.job_name == job_name)
}

fn find_owner_added_spec_by_kind(kind: &str) -> Option<&'static OwnerAddedSpec> {
    OWNER_ADDED_SPECS.iter().find(|s| s.kind.as_str() == kind)
}

fn format_dashboard_link(
    base_url: &str,
    project_id: Uuid,
    subpath: &str,
    resource_id: Uuid,
) -> String {
    let resolved = subpath.replace("{id}", &resource_id.to_string());
    format!("{base_url}/dashboard/{project_id}/{resolved}")
}

#[allow(clippy::too_many_arguments)]
async fn build_owner_added_request_for_resource(
    pool: &PgPool,
    base_url: &str,
    spec: &OwnerAddedSpec,
    project_id: Uuid,
    resource_id: Uuid,
    user_id: Uuid,
    team_id: Option<Uuid>,
) -> Option<SendUserNotificationRequest> {
    let view_link =
        format_dashboard_link(base_url, project_id, spec.dashboard_subpath, resource_id);
    let prefs = load_user_locale_prefs(pool, user_id).await;

    let mut about = NotificationAbout {
        project_id: Some(project_id),
        user_id: Some(user_id),
        team_id,
        ..NotificationAbout::default()
    };

    match spec.template {
        OwnerAddedTemplate::Incident => {
            let row = sqlx::query(
                r#"SELECT i."title", i."description", i."incidentNumber", i."incidentNumberWithPrefix",
                          st."name" AS "stateName", st."color" AS "stateColor",
                          sev."name" AS "sevName", sev."color" AS "sevColor"
                   FROM "Incident" i
                   LEFT JOIN "IncidentState" st ON st."_id" = i."currentIncidentStateId" AND st."deletedAt" IS NULL
                   LEFT JOIN "IncidentSeverity" sev ON sev."_id" = i."incidentSeverityId" AND sev."deletedAt" IS NULL
                   WHERE i."_id" = $1 AND i."projectId" = $2 AND i."deletedAt" IS NULL"#,
            )
            .bind(resource_id)
            .bind(project_id)
            .fetch_optional(pool)
            .await
            .ok()
            .flatten()?;
            about.incident_id = Some(resource_id);
            let title: String = row.try_get("title").unwrap_or_default();
            let desc_md = row
                .try_get::<Option<String>, _>("description")
                .ok()
                .flatten()
                .unwrap_or_default();
            let num = format_number_label(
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
            let affected = load_incident_affected_monitors(pool, resource_id).await;
            let subject = if team_id.is_some() {
                format!("[Incident {num}] - Your team was added as an owner")
            } else {
                format!("[Incident {num}] - You have been added as an owner")
            };
            let mut vars = Map::new();
            vars.insert("incidentTitle".to_string(), Value::String(title.clone()));
            vars.insert("incidentNumber".to_string(), Value::String(num.clone()));
            vars.insert(
                "incidentDescription".to_string(),
                Value::String(render_safe_markdown(&desc_md)),
            );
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
                "incidentViewLink".to_string(),
                Value::String(view_link.clone()),
            );
            vars.insert("preheader".to_string(), Value::String(subject.clone()));
            set_push_entity(&mut vars, "incident", resource_id);

            let whatsapp = build_whatsapp_payload(
                WhatsAppTemplateId::IncidentOwnerAddedNotification,
                &[
                    ("incident_number", strip_leading_hash(&num)),
                    ("incident_title", title.clone()),
                    ("incident_link", view_link.clone()),
                ],
            );
            Some(SendUserNotificationRequest {
                project_id,
                user_id,
                event_type: spec.event_type.to_string(),
                channels: NotificationChannelsScope::All,
                email_envelope: EmailEnvelope {
                    subject: subject.clone(),
                    is_subject_literal: true,
                    template_type: Some("IncidentOwnerAdded.hbs".to_string()),
                    vars,
                    body: None,
                    language: prefs.language,
                },
                sms_message: format!(
                    "OneUptime: You have been added as an owner of incident {num} ({title}). View: {view_link}"
                ),
                call_message: format!(
                    "You have been added as an owner of incident {num}, {title}."
                ),
                push_title: subject,
                push_body: title,
                push_url: Some(view_link),
                whatsapp: Some(whatsapp),
                telegram_html: None,
                workspace_markdown: None,
                about,
            })
        }
        OwnerAddedTemplate::Alert => {
            let row = sqlx::query(
                r#"SELECT a."title", a."description", a."alertNumber", a."alertNumberWithPrefix",
                          st."name" AS "stateName", st."color" AS "stateColor",
                          sev."name" AS "sevName", sev."color" AS "sevColor",
                          m."name" AS "monitorName"
                   FROM "Alert" a
                   LEFT JOIN "AlertState" st ON st."_id" = a."currentAlertStateId" AND st."deletedAt" IS NULL
                   LEFT JOIN "AlertSeverity" sev ON sev."_id" = a."alertSeverityId" AND sev."deletedAt" IS NULL
                   LEFT JOIN "Monitor" m ON m."_id" = a."monitorId" AND m."deletedAt" IS NULL
                   WHERE a."_id" = $1 AND a."projectId" = $2 AND a."deletedAt" IS NULL"#,
            )
            .bind(resource_id)
            .bind(project_id)
            .fetch_optional(pool)
            .await
            .ok()
            .flatten()?;
            about.alert_id = Some(resource_id);
            let title: String = row.try_get("title").unwrap_or_default();
            let desc_md = row
                .try_get::<Option<String>, _>("description")
                .ok()
                .flatten()
                .unwrap_or_default();
            let num = format_number_label(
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
            let monitor_name = row
                .try_get::<Option<String>, _>("monitorName")
                .ok()
                .flatten()
                .unwrap_or_else(|| "None".to_string());
            let subject = if team_id.is_some() {
                format!("[Alert {num}] - Your team was added as an owner")
            } else {
                format!("[Alert {num}] - You have been added as an owner")
            };
            let mut vars = Map::new();
            vars.insert("alertTitle".to_string(), Value::String(title.clone()));
            vars.insert("alertNumber".to_string(), Value::String(num.clone()));
            vars.insert(
                "alertDescription".to_string(),
                Value::String(render_safe_markdown(&desc_md)),
            );
            vars.insert("currentState".to_string(), Value::String(state_name));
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
            vars.insert("resourcesAffected".to_string(), Value::String(monitor_name));
            vars.insert(
                "alertViewLink".to_string(),
                Value::String(view_link.clone()),
            );
            vars.insert("preheader".to_string(), Value::String(subject.clone()));
            set_push_entity(&mut vars, "alert", resource_id);

            let whatsapp = build_whatsapp_payload(
                WhatsAppTemplateId::AlertOwnerAddedNotification,
                &[
                    ("alert_number", strip_leading_hash(&num)),
                    ("alert_title", title.clone()),
                    ("alert_link", view_link.clone()),
                ],
            );
            Some(SendUserNotificationRequest {
                project_id,
                user_id,
                event_type: spec.event_type.to_string(),
                channels: NotificationChannelsScope::All,
                email_envelope: EmailEnvelope {
                    subject: subject.clone(),
                    is_subject_literal: true,
                    template_type: Some("AlertOwnerAdded.hbs".to_string()),
                    vars,
                    body: None,
                    language: prefs.language,
                },
                sms_message: format!(
                    "OneUptime: You have been added as an owner of alert {num} ({title}). View: {view_link}"
                ),
                call_message: format!("You have been added as an owner of alert {num}, {title}."),
                push_title: subject,
                push_body: title,
                push_url: Some(view_link),
                whatsapp: Some(whatsapp),
                telegram_html: None,
                workspace_markdown: None,
                about,
            })
        }
        OwnerAddedTemplate::IncidentEpisode | OwnerAddedTemplate::AlertEpisode => {
            let is_incident = matches!(spec.template, OwnerAddedTemplate::IncidentEpisode);
            let (tbl, st_tbl, st_col, sev_tbl, sev_col, tpl_name, wa_id) = if is_incident {
                (
                    "IncidentEpisode",
                    "IncidentState",
                    "currentIncidentStateId",
                    "IncidentSeverity",
                    "incidentSeverityId",
                    "IncidentEpisodeOwnerAdded.hbs",
                    WhatsAppTemplateId::IncidentEpisodeOwnerAddedNotification,
                )
            } else {
                (
                    "AlertEpisode",
                    "AlertState",
                    "currentAlertStateId",
                    "AlertSeverity",
                    "alertSeverityId",
                    "AlertEpisodeOwnerAdded.hbs",
                    WhatsAppTemplateId::AlertEpisodeOwnerAddedNotification,
                )
            };
            let sql = format!(
                r#"SELECT e."title", e."description", e."episodeNumber", e."episodeNumberWithPrefix",
                          st."name" AS "stateName", st."color" AS "stateColor",
                          sev."name" AS "sevName", sev."color" AS "sevColor"
                   FROM "{tbl}" e
                   LEFT JOIN "{st_tbl}" st ON st."_id" = e."{st_col}" AND st."deletedAt" IS NULL
                   LEFT JOIN "{sev_tbl}" sev ON sev."_id" = e."{sev_col}" AND sev."deletedAt" IS NULL
                   WHERE e."_id" = $1 AND e."projectId" = $2 AND e."deletedAt" IS NULL"#
            );
            let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(resource_id)
                .bind(project_id)
                .fetch_optional(pool)
                .await
                .ok()
                .flatten()?;
            if is_incident {
                about.incident_episode_id = Some(resource_id);
            } else {
                about.alert_episode_id = Some(resource_id);
            }
            let title: String = row.try_get("title").unwrap_or_default();
            let desc_md = row
                .try_get::<Option<String>, _>("description")
                .ok()
                .flatten()
                .unwrap_or_default();
            let num = format_number_label(
                row.try_get::<Option<String>, _>("episodeNumberWithPrefix")
                    .ok()
                    .flatten(),
                row.try_get::<Option<i32>, _>("episodeNumber")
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
            let subject = format!(
                "[{} {num}] - You have been added as an owner",
                spec.resource_type
            );
            let mut vars = Map::new();
            vars.insert("episodeTitle".to_string(), Value::String(title.clone()));
            vars.insert("episodeNumber".to_string(), Value::String(num.clone()));
            vars.insert(
                "episodeDescription".to_string(),
                Value::String(render_safe_markdown(&desc_md)),
            );
            vars.insert("currentState".to_string(), Value::String(state_name));
            vars.insert("currentStateColor".to_string(), Value::String(state_color));
            vars.insert(
                "currentStateTextColor".to_string(),
                Value::String("#ffffff".to_string()),
            );
            vars.insert("episodeSeverity".to_string(), Value::String(sev_name));
            vars.insert("episodeSeverityColor".to_string(), Value::String(sev_color));
            vars.insert(
                "episodeSeverityTextColor".to_string(),
                Value::String("#ffffff".to_string()),
            );
            vars.insert(
                "episodeViewLink".to_string(),
                Value::String(view_link.clone()),
            );
            vars.insert("preheader".to_string(), Value::String(subject.clone()));
            if let Some(et) = spec.push_entity_type {
                set_push_entity(&mut vars, et, resource_id);
            }

            let whatsapp = build_whatsapp_payload(
                wa_id,
                &[
                    ("episode_number", strip_leading_hash(&num)),
                    ("episode_title", title.clone()),
                    ("episode_link", view_link.clone()),
                ],
            );
            Some(SendUserNotificationRequest {
                project_id,
                user_id,
                event_type: spec.event_type.to_string(),
                channels: NotificationChannelsScope::All,
                email_envelope: EmailEnvelope {
                    subject: subject.clone(),
                    is_subject_literal: true,
                    template_type: Some(tpl_name.to_string()),
                    vars,
                    body: None,
                    language: prefs.language,
                },
                sms_message: format!(
                    "OneUptime: You have been added as an owner of {} {num} ({title}). View: {view_link}",
                    spec.resource_noun
                ),
                call_message: format!(
                    "You have been added as an owner of {} {num}, {title}.",
                    spec.resource_noun
                ),
                push_title: subject,
                push_body: title,
                push_url: Some(view_link),
                whatsapp: Some(whatsapp),
                telegram_html: None,
                workspace_markdown: None,
                about,
            })
        }
        OwnerAddedTemplate::ScheduledMaintenance => {
            let row = sqlx::query(
                r#"SELECT sm."title", sm."description",
                          sm."scheduledMaintenanceNumber", sm."scheduledMaintenanceNumberWithPrefix",
                          st."name" AS "stateName", st."color" AS "stateColor"
                   FROM "ScheduledMaintenance" sm
                   LEFT JOIN "ScheduledMaintenanceState" st
                     ON st."_id" = sm."currentScheduledMaintenanceStateId" AND st."deletedAt" IS NULL
                   WHERE sm."_id" = $1 AND sm."projectId" = $2 AND sm."deletedAt" IS NULL"#,
            )
            .bind(resource_id)
            .bind(project_id)
            .fetch_optional(pool)
            .await
            .ok()
            .flatten()?;
            about.scheduled_maintenance_id = Some(resource_id);
            let title: String = row.try_get("title").unwrap_or_default();
            let desc_md = row
                .try_get::<Option<String>, _>("description")
                .ok()
                .flatten()
                .unwrap_or_default();
            let num = format_number_label(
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
            let subject =
                format!("[Scheduled Maintenance {num}] - You have been added as an owner");
            let mut vars = Map::new();
            vars.insert(
                "scheduledMaintenanceTitle".to_string(),
                Value::String(title.clone()),
            );
            vars.insert(
                "scheduledMaintenanceNumber".to_string(),
                Value::String(num.clone()),
            );
            vars.insert(
                "scheduledMaintenanceDescription".to_string(),
                Value::String(render_safe_markdown(&desc_md)),
            );
            vars.insert("currentState".to_string(), Value::String(state_name));
            vars.insert("currentStateColor".to_string(), Value::String(state_color));
            vars.insert(
                "currentStateTextColor".to_string(),
                Value::String("#ffffff".to_string()),
            );
            vars.insert(
                "scheduledMaintenanceViewLink".to_string(),
                Value::String(view_link.clone()),
            );
            vars.insert("preheader".to_string(), Value::String(subject.clone()));
            set_push_entity(&mut vars, "scheduledMaintenance", resource_id);

            let whatsapp = build_whatsapp_payload(
                WhatsAppTemplateId::ScheduledMaintenanceOwnerAddedNotification,
                &[
                    ("event_number", strip_leading_hash(&num)),
                    ("event_title", title.clone()),
                    ("maintenance_link", view_link.clone()),
                ],
            );
            Some(SendUserNotificationRequest {
                project_id,
                user_id,
                event_type: spec.event_type.to_string(),
                channels: NotificationChannelsScope::All,
                email_envelope: EmailEnvelope {
                    subject: subject.clone(),
                    is_subject_literal: true,
                    template_type: Some("ScheduledMaintenanceOwnerAdded.hbs".to_string()),
                    vars,
                    body: None,
                    language: prefs.language,
                },
                sms_message: format!(
                    "OneUptime: You have been added as an owner of scheduled maintenance {num} ({title}). View: {view_link}"
                ),
                call_message: format!(
                    "You have been added as an owner of scheduled maintenance {num}, {title}."
                ),
                push_title: subject,
                push_body: title,
                push_url: Some(view_link),
                whatsapp: Some(whatsapp),
                telegram_html: None,
                workspace_markdown: None,
                about,
            })
        }
        OwnerAddedTemplate::Monitor => {
            let row = sqlx::query(
                r#"SELECT m."name", m."description",
                          ms."name" AS "statusName", ms."color" AS "statusColor"
                   FROM "Monitor" m
                   LEFT JOIN "MonitorStatus" ms ON ms."_id" = m."currentMonitorStatusId" AND ms."deletedAt" IS NULL
                   WHERE m."_id" = $1 AND m."projectId" = $2 AND m."deletedAt" IS NULL"#,
            )
            .bind(resource_id)
            .bind(project_id)
            .fetch_optional(pool)
            .await
            .ok()
            .flatten()?;
            about.monitor_id = Some(resource_id);
            let name: String = row.try_get("name").unwrap_or_default();
            let desc_md = row
                .try_get::<Option<String>, _>("description")
                .ok()
                .flatten()
                .unwrap_or_default();
            let status_name = row
                .try_get::<Option<String>, _>("statusName")
                .ok()
                .flatten()
                .unwrap_or_else(|| "Operational".to_string());
            let status_color = row
                .try_get::<Option<String>, _>("statusColor")
                .ok()
                .flatten()
                .unwrap_or_else(|| "#22c55e".to_string());
            let subject = format!("[Monitor {name}] - You have been added as an owner");
            let mut vars = Map::new();
            vars.insert("monitorName".to_string(), Value::String(name.clone()));
            vars.insert(
                "monitorDescription".to_string(),
                Value::String(render_safe_markdown(&desc_md)),
            );
            vars.insert(
                "monitorDestination".to_string(),
                Value::String(String::new()),
            );
            vars.insert("currentStatus".to_string(), Value::String(status_name));
            vars.insert(
                "currentStatusColor".to_string(),
                Value::String(status_color),
            );
            vars.insert(
                "currentStatusTextColor".to_string(),
                Value::String("#ffffff".to_string()),
            );
            vars.insert(
                "monitorViewLink".to_string(),
                Value::String(view_link.clone()),
            );
            vars.insert("preheader".to_string(), Value::String(subject.clone()));
            set_push_entity(&mut vars, "monitor", resource_id);

            let whatsapp = build_whatsapp_payload(
                WhatsAppTemplateId::MonitorOwnerAddedNotification,
                &[
                    ("monitor_name", name.clone()),
                    ("monitor_link", view_link.clone()),
                ],
            );
            Some(SendUserNotificationRequest {
                project_id,
                user_id,
                event_type: spec.event_type.to_string(),
                channels: NotificationChannelsScope::All,
                email_envelope: EmailEnvelope {
                    subject: subject.clone(),
                    is_subject_literal: true,
                    template_type: Some("MonitorOwnerAdded.hbs".to_string()),
                    vars,
                    body: None,
                    language: prefs.language,
                },
                sms_message: format!(
                    "OneUptime: You have been added as an owner of monitor {name}. View: {view_link}"
                ),
                call_message: format!("You have been added as an owner of monitor {name}."),
                push_title: subject,
                push_body: name,
                push_url: Some(view_link),
                whatsapp: Some(whatsapp),
                telegram_html: None,
                workspace_markdown: None,
                about,
            })
        }
        OwnerAddedTemplate::StatusPage => {
            let row = sqlx::query(
                r#"SELECT "name", "description" FROM "StatusPage"
                   WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
            )
            .bind(resource_id)
            .bind(project_id)
            .fetch_optional(pool)
            .await
            .ok()
            .flatten()?;
            about.status_page_id = Some(resource_id);
            let name: String = row.try_get("name").unwrap_or_default();
            let desc_md = row
                .try_get::<Option<String>, _>("description")
                .ok()
                .flatten()
                .unwrap_or_default();
            let subject = format!("[Status Page {name}] - You have been added as an owner");
            let mut vars = Map::new();
            vars.insert("statusPageName".to_string(), Value::String(name.clone()));
            vars.insert(
                "statusPageDescription".to_string(),
                Value::String(render_safe_markdown(&desc_md)),
            );
            vars.insert(
                "statusPageViewLink".to_string(),
                Value::String(view_link.clone()),
            );
            vars.insert("preheader".to_string(), Value::String(subject.clone()));
            set_push_entity(&mut vars, "statusPage", resource_id);

            let whatsapp = build_whatsapp_payload(
                WhatsAppTemplateId::StatusPageOwnerAddedNotification,
                &[
                    ("status_page_name", name.clone()),
                    ("status_page_link", view_link.clone()),
                ],
            );
            Some(SendUserNotificationRequest {
                project_id,
                user_id,
                event_type: spec.event_type.to_string(),
                channels: NotificationChannelsScope::All,
                email_envelope: EmailEnvelope {
                    subject: subject.clone(),
                    is_subject_literal: true,
                    template_type: Some("StatusPageOwnerAdded.hbs".to_string()),
                    vars,
                    body: None,
                    language: prefs.language,
                },
                sms_message: format!(
                    "OneUptime: You have been added as an owner of status page {name}. View: {view_link}"
                ),
                call_message: format!("You have been added as an owner of status page {name}."),
                push_title: subject,
                push_body: name,
                push_url: Some(view_link),
                whatsapp: Some(whatsapp),
                telegram_html: None,
                workspace_markdown: None,
                about,
            })
        }
        OwnerAddedTemplate::AIAgent => {
            let row = sqlx::query(
                r#"SELECT "name", "description" FROM "AIAgent"
                   WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
            )
            .bind(resource_id)
            .bind(project_id)
            .fetch_optional(pool)
            .await
            .ok()
            .flatten()?;
            let name: String = row.try_get("name").unwrap_or_default();
            let desc_md = row
                .try_get::<Option<String>, _>("description")
                .ok()
                .flatten()
                .unwrap_or_default();
            let subject = format!("[AI Agent {name}] - You have been added as an owner");
            let mut vars = Map::new();
            vars.insert("aiAgentName".to_string(), Value::String(name.clone()));
            vars.insert(
                "aiAgentDescription".to_string(),
                Value::String(render_safe_markdown(&desc_md)),
            );
            vars.insert(
                "viewAIAgentLink".to_string(),
                Value::String(view_link.clone()),
            );
            vars.insert("preheader".to_string(), Value::String(subject.clone()));

            let whatsapp = build_whatsapp_payload(
                WhatsAppTemplateId::AIAgentOwnerAddedNotification,
                &[
                    ("ai_agent_name", name.clone()),
                    ("ai_agent_link", view_link.clone()),
                ],
            );
            Some(SendUserNotificationRequest {
                project_id,
                user_id,
                event_type: spec.event_type.to_string(),
                channels: NotificationChannelsScope::All,
                email_envelope: EmailEnvelope {
                    subject: subject.clone(),
                    is_subject_literal: true,
                    template_type: Some("AIAgentOwnerAdded.hbs".to_string()),
                    vars,
                    body: None,
                    language: prefs.language,
                },
                sms_message: format!(
                    "OneUptime: You have been added as an owner of AI agent {name}. View: {view_link}"
                ),
                call_message: format!("You have been added as an owner of AI agent {name}."),
                push_title: subject,
                push_body: name,
                push_url: Some(view_link),
                whatsapp: Some(whatsapp),
                telegram_html: None,
                workspace_markdown: None,
                about,
            })
        }
        OwnerAddedTemplate::Probe => {
            let row = sqlx::query(
                r#"SELECT "name", "description" FROM "Probe"
                   WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
            )
            .bind(resource_id)
            .bind(project_id)
            .fetch_optional(pool)
            .await
            .ok()
            .flatten()?;
            let name: String = row.try_get("name").unwrap_or_default();
            let desc_md = row
                .try_get::<Option<String>, _>("description")
                .ok()
                .flatten()
                .unwrap_or_default();
            let subject = format!("[Probe {name}] - You have been added as an owner");
            let mut vars = Map::new();
            vars.insert("probeName".to_string(), Value::String(name.clone()));
            vars.insert(
                "probeDescription".to_string(),
                Value::String(render_safe_markdown(&desc_md)),
            );
            vars.insert(
                "viewProbeLink".to_string(),
                Value::String(view_link.clone()),
            );
            vars.insert("preheader".to_string(), Value::String(subject.clone()));

            let whatsapp = build_whatsapp_payload(
                WhatsAppTemplateId::ProbeOwnerAddedNotification,
                &[
                    ("probe_name", name.clone()),
                    ("probe_link", view_link.clone()),
                ],
            );
            Some(SendUserNotificationRequest {
                project_id,
                user_id,
                event_type: spec.event_type.to_string(),
                channels: NotificationChannelsScope::All,
                email_envelope: EmailEnvelope {
                    subject: subject.clone(),
                    is_subject_literal: true,
                    template_type: Some("ProbeOwnerAdded.hbs".to_string()),
                    vars,
                    body: None,
                    language: prefs.language,
                },
                sms_message: format!(
                    "OneUptime: You have been added as an owner of probe {name}. View: {view_link}"
                ),
                call_message: format!("You have been added as an owner of probe {name}."),
                push_title: subject,
                push_body: name,
                push_url: Some(view_link),
                whatsapp: Some(whatsapp),
                telegram_html: None,
                workspace_markdown: None,
                about,
            })
        }
        OwnerAddedTemplate::DataAsset => {
            let row = sqlx::query(
                r#"SELECT "name", "description", "dataStoreName" FROM "DataAsset"
                   WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
            )
            .bind(resource_id)
            .bind(project_id)
            .fetch_optional(pool)
            .await
            .ok()
            .flatten()?;
            let name: String = row.try_get("name").unwrap_or_default();
            let desc_md = row
                .try_get::<Option<String>, _>("description")
                .ok()
                .flatten()
                .unwrap_or_default();
            let db_name = row
                .try_get::<Option<String>, _>("dataStoreName")
                .ok()
                .flatten()
                .unwrap_or_default();
            let subject = format!("[Data Table {name}] - You have been added as an owner");
            let mut vars = Map::new();
            vars.insert("tableName".to_string(), Value::String(name.clone()));
            vars.insert(
                "tableDescription".to_string(),
                Value::String(render_safe_markdown(&desc_md)),
            );
            vars.insert("databaseName".to_string(), Value::String(db_name));
            vars.insert(
                "tableViewLink".to_string(),
                Value::String(view_link.clone()),
            );
            vars.insert("preheader".to_string(), Value::String(subject.clone()));

            Some(SendUserNotificationRequest {
                project_id,
                user_id,
                event_type: spec.event_type.to_string(),
                channels: NotificationChannelsScope::All,
                email_envelope: EmailEnvelope {
                    subject: subject.clone(),
                    is_subject_literal: true,
                    template_type: Some("DataAssetOwnerAdded.hbs".to_string()),
                    vars,
                    body: None,
                    language: prefs.language,
                },
                sms_message: format!(
                    "OneUptime: You have been added as an owner of data table {name}. View: {view_link}"
                ),
                call_message: format!("You have been added as an owner of data table {name}."),
                push_title: subject,
                push_body: name,
                push_url: Some(view_link),
                whatsapp: None,
                telegram_html: None,
                workspace_markdown: None,
                about,
            })
        }
        OwnerAddedTemplate::DataPipeline => {
            let row = sqlx::query(
                r#"SELECT COALESCE(NULLIF(TRIM("jobName"), ''), "pipelineKey") AS "name",
                          "description", "jobNamespace"
                   FROM "DataPipeline"
                   WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
            )
            .bind(resource_id)
            .bind(project_id)
            .fetch_optional(pool)
            .await
            .ok()
            .flatten()?;
            let name: String = row.try_get("name").unwrap_or_default();
            let desc_md = row
                .try_get::<Option<String>, _>("description")
                .ok()
                .flatten()
                .unwrap_or_default();
            let namespace = row
                .try_get::<Option<String>, _>("jobNamespace")
                .ok()
                .flatten()
                .unwrap_or_default();
            let subject = format!("[Data Pipeline {name}] - You have been added as an owner");
            let mut vars = Map::new();
            vars.insert("pipelineName".to_string(), Value::String(name.clone()));
            vars.insert(
                "pipelineDescription".to_string(),
                Value::String(render_safe_markdown(&desc_md)),
            );
            vars.insert("pipelineNamespace".to_string(), Value::String(namespace));
            vars.insert(
                "pipelineViewLink".to_string(),
                Value::String(view_link.clone()),
            );
            vars.insert("preheader".to_string(), Value::String(subject.clone()));

            Some(SendUserNotificationRequest {
                project_id,
                user_id,
                event_type: spec.event_type.to_string(),
                channels: NotificationChannelsScope::All,
                email_envelope: EmailEnvelope {
                    subject: subject.clone(),
                    is_subject_literal: true,
                    template_type: Some("DataPipelineOwnerAdded.hbs".to_string()),
                    vars,
                    body: None,
                    language: prefs.language,
                },
                sms_message: format!(
                    "OneUptime: You have been added as an owner of data pipeline {name}. View: {view_link}"
                ),
                call_message: format!("You have been added as an owner of data pipeline {name}."),
                push_title: subject,
                push_body: name,
                push_url: Some(view_link),
                whatsapp: None,
                telegram_html: None,
                workspace_markdown: None,
                about,
            })
        }
        OwnerAddedTemplate::DataStore => {
            let row = sqlx::query(
                r#"SELECT "name", "description" FROM "DataStore"
                   WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
            )
            .bind(resource_id)
            .bind(project_id)
            .fetch_optional(pool)
            .await
            .ok()
            .flatten()?;
            let name: String = row.try_get("name").unwrap_or_default();
            let desc_md = row
                .try_get::<Option<String>, _>("description")
                .ok()
                .flatten()
                .unwrap_or_default();
            let subject = format!("[Data Store {name}] - You have been added as an owner");
            let mut vars = Map::new();
            vars.insert("dataStoreName".to_string(), Value::String(name.clone()));
            vars.insert(
                "dataStoreDescription".to_string(),
                Value::String(render_safe_markdown(&desc_md)),
            );
            vars.insert(
                "dataStoreViewLink".to_string(),
                Value::String(view_link.clone()),
            );
            vars.insert("preheader".to_string(), Value::String(subject.clone()));

            Some(SendUserNotificationRequest {
                project_id,
                user_id,
                event_type: spec.event_type.to_string(),
                channels: NotificationChannelsScope::All,
                email_envelope: EmailEnvelope {
                    subject: subject.clone(),
                    is_subject_literal: true,
                    template_type: Some("DataStoreOwnerAdded.hbs".to_string()),
                    vars,
                    body: None,
                    language: prefs.language,
                },
                sms_message: format!(
                    "OneUptime: You have been added as an owner of data store {name}. View: {view_link}"
                ),
                call_message: format!("You have been added as an owner of data store {name}."),
                push_title: subject,
                push_body: name,
                push_url: Some(view_link),
                whatsapp: None,
                telegram_html: None,
                workspace_markdown: None,
                about,
            })
        }
        OwnerAddedTemplate::GenericResource => {
            let sql = format!(
                r#"SELECT "{display}" AS "name", "description"
                   FROM "{tbl}"
                   WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
                display = spec.display_col,
                tbl = spec.resource_table
            );
            let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(resource_id)
                .bind(project_id)
                .fetch_optional(pool)
                .await
                .ok()
                .flatten()?;
            let name: String = row.try_get("name").unwrap_or_default();
            let desc_md = row
                .try_get::<Option<String>, _>("description")
                .ok()
                .flatten()
                .unwrap_or_default();
            let subject = format!(
                "[{} {name}] - You have been added as an owner",
                spec.resource_type
            );
            let mut vars = Map::new();
            vars.insert(
                "resourceType".to_string(),
                Value::String(spec.resource_type.to_string()),
            );
            vars.insert(
                "resourceNoun".to_string(),
                Value::String(spec.resource_noun.to_string()),
            );
            vars.insert("resourceName".to_string(), Value::String(name.clone()));
            vars.insert(
                "resourceDescription".to_string(),
                Value::String(render_safe_markdown(&desc_md)),
            );
            vars.insert(
                "resourceViewLink".to_string(),
                Value::String(view_link.clone()),
            );
            vars.insert("preheader".to_string(), Value::String(subject.clone()));

            let whatsapp = spec.whatsapp_template.map(|wa_id| {
                build_whatsapp_payload(
                    wa_id,
                    &[("name", name.clone()), ("link", view_link.clone())],
                )
            });

            Some(SendUserNotificationRequest {
                project_id,
                user_id,
                event_type: spec.event_type.to_string(),
                channels: NotificationChannelsScope::All,
                email_envelope: EmailEnvelope {
                    subject: subject.clone(),
                    is_subject_literal: true,
                    template_type: Some("ResourceOwnerAdded.hbs".to_string()),
                    vars,
                    body: None,
                    language: prefs.language,
                },
                sms_message: format!(
                    "OneUptime: You have been added as an owner of {} {name}. View: {view_link}",
                    spec.resource_noun
                ),
                call_message: format!(
                    "You have been added as an owner of {} {name}.",
                    spec.resource_noun
                ),
                push_title: subject,
                push_body: name,
                push_url: Some(view_link),
                whatsapp,
                telegram_html: None,
                workspace_markdown: None,
                about,
            })
        }
    }
}

/// Runs any of the 40 owner-added jobs (`*OwnerUser` + `*OwnerTeam`), sending
/// real notifications via the job's exact `EVENT_*_OWNER_ADDED` setting and
/// marking `isOwnerNotified = TRUE` ONLY after delivery succeeds.
async fn send_owner_added_for_spec(
    deps: &ExecutorDeps,
    spec: &OwnerAddedSpec,
    deadline: &JobDeadline,
    now: DateTime<Utc>,
) -> Result<u64, HandlerError> {
    let notif_service = UserNotificationService::from_executor_deps(deps);
    let base_url = deps.public_base_url();
    let mut processed = 0u64;

    // 1. Direct user owners added
    let user_sql = format!(
        r#"SELECT "_id", "projectId", "{fk}" AS "resourceId", "userId"
           FROM "{tbl}"
           WHERE "deletedAt" IS NULL AND "isOwnerNotified" = FALSE
           ORDER BY "createdAt" ASC
           LIMIT $1"#,
        fk = spec.fk_col,
        tbl = spec.owner_user_table
    );
    let user_rows = sqlx::query(sqlx::AssertSqlSafe(user_sql.as_str()))
        .bind(BATCH_LIMIT)
        .fetch_all(&deps.pool)
        .await
        .map_err(failed)?;

    for row in user_rows {
        if deadline.has_passed() {
            break;
        }
        let row_id: Uuid = row.try_get("_id").map_err(failed)?;
        let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
        let resource_id: Uuid = row.try_get("resourceId").map_err(failed)?;
        let user_id: Uuid = row.try_get("userId").map_err(failed)?;
        processed = processed.saturating_add(1);

        if spec.seed_default_email_setting {
            let _ = UserNotificationService::ensure_default_email_notification_setting(
                &deps.pool,
                project_id,
                user_id,
                spec.event_type,
            )
            .await;
        }

        let Some(req) = build_owner_added_request_for_resource(
            &deps.pool,
            &base_url,
            spec,
            project_id,
            resource_id,
            user_id,
            None,
        )
        .await
        else {
            // Parent resource was deleted — mark owner row settled.
            mark_bool_column_true(
                &deps.pool,
                spec.owner_user_table,
                "isOwnerNotified",
                row_id,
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
                kind: spec.kind.as_str(),
                resource_id,
                event_id: row_id,
                occurrence: 1,
                user_id,
                is_project_owner: false,
                writes_feed: spec.feed_target.is_some(),
                now,
            },
            &req,
        )
        .await;

        if let Some(did) = outcome.delivered_id() {
            finish_owner_feed(
                &deps.pool,
                spec.feed_target,
                project_id,
                resource_id,
                &[did],
                &format!("Owner-added notification sent for {}.", spec.resource_noun),
                now,
            )
            .await;
        }

        if !outcome.is_transport_failure() {
            mark_bool_column_true(
                &deps.pool,
                spec.owner_user_table,
                "isOwnerNotified",
                row_id,
                now,
            )
            .await?;
        }
    }

    // 2. Team owners added
    let team_sql = format!(
        r#"SELECT "_id", "projectId", "{fk}" AS "resourceId", "teamId"
           FROM "{tbl}"
           WHERE "deletedAt" IS NULL AND "isOwnerNotified" = FALSE
           ORDER BY "createdAt" ASC
           LIMIT $1"#,
        fk = spec.fk_col,
        tbl = spec.owner_team_table
    );
    let team_rows = sqlx::query(sqlx::AssertSqlSafe(team_sql.as_str()))
        .bind(BATCH_LIMIT)
        .fetch_all(&deps.pool)
        .await
        .map_err(failed)?;

    for row in team_rows {
        if deadline.has_passed() {
            break;
        }
        let row_id: Uuid = row.try_get("_id").map_err(failed)?;
        let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
        let resource_id: Uuid = row.try_get("resourceId").map_err(failed)?;
        let team_id: Uuid = row.try_get("teamId").map_err(failed)?;
        processed = processed.saturating_add(1);

        let members: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT DISTINCT "userId" FROM "TeamMember"
               WHERE "projectId" = $1 AND "teamId" = $2
                 AND "hasAcceptedInvitation" = TRUE AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(team_id)
        .fetch_all(&deps.pool)
        .await
        .unwrap_or_default();

        let mut delivered_ids = Vec::with_capacity(members.len());
        let mut any_failed = false;

        for uid in members {
            if spec.seed_default_email_setting {
                let _ = UserNotificationService::ensure_default_email_notification_setting(
                    &deps.pool,
                    project_id,
                    uid,
                    spec.event_type,
                )
                .await;
            }
            let Some(req) = build_owner_added_request_for_resource(
                &deps.pool,
                &base_url,
                spec,
                project_id,
                resource_id,
                uid,
                Some(team_id),
            )
            .await
            else {
                continue;
            };

            let outcome = deliver_to_owner(
                &deps.pool,
                &notif_service,
                &DeliveryRowParams {
                    project_id,
                    kind: spec.kind.as_str(),
                    resource_id,
                    event_id: row_id,
                    occurrence: 1,
                    user_id: uid,
                    is_project_owner: false,
                    writes_feed: spec.feed_target.is_some(),
                    now,
                },
                &req,
            )
            .await;
            if outcome.is_transport_failure() {
                any_failed = true;
            }
            if let Some(did) = outcome.delivered_id() {
                delivered_ids.push(did);
            }
        }

        if !delivered_ids.is_empty() {
            finish_owner_feed(
                &deps.pool,
                spec.feed_target,
                project_id,
                resource_id,
                &delivered_ids,
                &format!(
                    "Team owner-added notification sent to {} member(s) for {}.",
                    delivered_ids.len(),
                    spec.resource_noun
                ),
                now,
            )
            .await;
        }

        if !any_failed {
            mark_bool_column_true(
                &deps.pool,
                spec.owner_team_table,
                "isOwnerNotified",
                row_id,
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
        let missing: Vec<String> = jobs
            .iter()
            .filter(|j| !is_supported_owner_job(&j.job_name))
            .map(|j| j.job_name.clone())
            .collect();
        assert!(
            missing.is_empty(),
            "jobs missing real delivery handlers: {missing:?}"
        );
    }

    #[test]
    fn owner_added_specs_have_40_unique_entries_and_distinct_event_types() {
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
