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
//! added, an announcement - and what somebody given a role on an incident is told are
//! [`super::owner_events`]' (in Node's words, with Node's feed items); the owners added to a
//! record are [`super::owner_added`]', and a missed call to an incoming call policy is
//! [`super::missed_calls`]'. This module runs the jobs, resolves owners (explicit
//! user/team owners with the `ProjectOwner` fallback, honoring `isBlockPermission` and
//! label-scoped blocks), delivers each owner's notification once across their opted-in channels
//! through [`UserNotificationService`] and its `"OwnerNotificationDelivery"` row
//! ([`start_telling_owner`]), and words what the unresolved reminders tell (`#14089`, `#14336`,
//! `#14407`, `#14422`).

use crate::affected_resources;
use crate::catalog::{
    DomainExecutorRegistry, DomainJobExecutor, JobDomain, JobExecutionResult, JobSpec,
};
use crate::cron::{HandlerError, WorkerJobContext};
use crate::execution::JobDeadline;
use crate::executors::missed_calls;
use crate::executors::owner_added::{self, OwnerAddedSpec};
use crate::executors::owner_events::{self, date_for};
use crate::executors::support::{failed, ExecutorDeps};
use crate::notices_on_their_way;
use crate::owner_dispatch::{
    all_owner_notification_jobs, build_owner_notification_probe, owner_delivery_left_alone_since,
    DispatchedOwnerNotificationJob, OwnerProbeRunner, PgOwnerProbeRunner,
    OWNER_NOTIFICATIONS_DISPATCH_JOB_NAME,
};
use crate::user_notifications::{
    NoticeOnItsWay, NotificationAbout, NotificationChannelsScope, SendUserNotificationRequest,
    UserNotificationDeliveryOptions, UserNotificationService, UserWhatsAppPayload,
    EVENT_ALERT_REMINDER, EVENT_INCIDENT_REMINDER, EVENT_SCHEDULED_MAINTENANCE_REMINDER,
};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_markdown::email::render_email_markdown;
use ou_notifications::email_templates::EmailEnvelope;
use ou_notifications::missed_calls::{
    END_CALL_JOB, END_FORGOTTEN_CALLS_JOB, TELL_OWNERS_OF_MISSED_CALL_JOB,
};
use ou_notifications::telephony_config::build_notification_sms;
use ou_notifications::whatsapp_templates::{build_whatsapp_template_from_map, WhatsAppTemplateId};
use ou_runtime::job_places::WaitsOutside;
use serde_json::{Map, Value};
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use tokio::sync::oneshot;
use uuid::Uuid;

pub(crate) const BATCH_LIMIT: i64 = 500;
const MAX_DELIVERY_ATTEMPTS: i32 = 5;

/// Registers the [`JobDomain::OwnerNotifications`] executor covering the
/// `ou-workers`-owned dispatched owner notification jobs and
/// `OwnerNotifications:Dispatch` (unresolved reminder jobs are owned and
/// registered by `ou-domain-incidents`).
pub fn register(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    let executor: Arc<dyn DomainJobExecutor> =
        Arc::new(OwnerNotificationsExecutor::new(deps.clone()));
    registry.register_domain(JobDomain::OwnerNotifications, executor);
    registry.register_extra_jobs(&missed_calls::JOBS_NODE_DID_NOT_HAVE);
}

/// Executes `ou-workers`-owned dispatched owner notification jobs against PostgreSQL.
#[derive(Debug, Clone)]
pub struct OwnerNotificationsExecutor {
    deps: ExecutorDeps,
    jobs_by_name: Arc<HashMap<String, DispatchedOwnerNotificationJob>>,
}

impl OwnerNotificationsExecutor {
    /// Creates an [`OwnerNotificationsExecutor`] indexed across the 65 dispatched owner job
    /// specifications (unresolved reminder jobs are handled by `ou-domain-incidents`).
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

        let ended = match spec.name {
            END_CALL_JOB => Some(missed_calls::end_call(&self.deps, ctx).await?),
            END_FORGOTTEN_CALLS_JOB => Some(missed_calls::end_forgotten_calls(&self.deps).await?),
            _ => None,
        };
        if let Some(ended) = ended {
            return Ok(JobExecutionResult {
                records_processed: ended,
                summary: format!("{}: ended {ended} call(s)", spec.name),
            });
        }

        let processed = if spec.name == TELL_OWNERS_OF_MISSED_CALL_JOB {
            missed_calls::tell_owners(&self.deps, ctx).await?
        } else if let Some(job) = self.jobs_by_name.get(spec.name) {
            execute_owner_job(&self.deps, job, &ctx.deadline).await?
        } else {
            return Err(HandlerError::Failed(format!(
                "OwnerNotificationsExecutor has no definition for {}",
                spec.name
            )));
        };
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
pub async fn load_user_language(pool: &PgPool, user_id: Uuid) -> Option<String> {
    load_user_locale_prefs(pool, user_id).await.language
}

/// The WhatsApp message of `template_id`, with its values.
pub fn build_whatsapp_payload(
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
// OwnerNotificationDelivery lifecycle (never mark Sent on failure; retry safely)
// ============================================================================

/// How many owners of a record are told at the same time: one whose webhook is away and asked
/// again holds up no other.
pub(crate) const OWNERS_TOLD_AT_ONCE: usize = 10;

/// Which owner notification [`start_telling_owner`] sends, and to whom: its
/// `OwnerNotificationDelivery` row.
#[derive(Debug, Clone, Copy)]
pub struct DeliveryRowParams {
    /// The project.
    pub project_id: Uuid,
    /// The notification's kind ([`crate::owner_dispatch::OwnerNotificationKind::as_str`]).
    pub kind: &'static str,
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

/// How telling an owner ended ([`start_telling_owner`]).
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
    /// Delivery failed on all attempted channels, or what it takes could not be read; still
    /// under retry cap (`Pending`).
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

/// Whether an owner was told already could not be read, or that they are told now not written.
fn told_later(params: &DeliveryRowParams, error: &sqlx::Error) -> OwnerDeliveryOutcome {
    tracing::error!(
        kind = params.kind,
        resource_id = %params.resource_id,
        user_id = %params.user_id,
        error = %error,
        "an owner is not told now, as the database cannot keep that they were; a later run tells them"
    );
    OwnerDeliveryOutcome::TransportFailed(None)
}

/// Waits until each of `owners` whom somebody started to tell ([`start_telling_owner`]) is told or
/// cannot be told: how many are told, and why each of the others is not.
pub async fn owners_told(
    owners: Vec<Result<Result<Settled, OwnerDeliveryOutcome>, sqlx::Error>>,
) -> (u64, Vec<String>) {
    let (mut told, mut not_told) = (0, Vec::new());
    for owner in owners {
        let outcome = match owner {
            Ok(Ok(settled)) => settled.outside().await.unwrap_or(BROKEN_OFF),
            Ok(Err(outcome)) => outcome,
            Err(error) => {
                not_told.push(error.to_string());
                continue;
            }
        };
        if outcome.is_transport_failure() {
            not_told.push("no channel of theirs took it".to_string());
        } else if matches!(outcome, OwnerDeliveryOutcome::Delivered(_)) {
            told += 1;
        }
    }
    (told, not_told)
}

/// Hears what came of telling an owner, once that is noted on their row.
pub type Settled = oneshot::Receiver<OwnerDeliveryOutcome>;

/// Telling them broke off: what their row says decides whether a later run tells them.
const BROKEN_OFF: OwnerDeliveryOutcome = OwnerDeliveryOutcome::TransportFailed(None);

/// Inserts or claims an `OwnerNotificationDelivery` row and hands `req` to every method of the
/// owner, without waiting for their providers: what comes of it is noted on the row behind
/// whoever tells them. A run that is cut off stops no owner in between.
///
/// - Reuses existing `'Pending'` rows on retry (up to [`MAX_DELIVERY_ATTEMPTS`]).
/// - Skips users whose delivery for `(projectId, kind, resourceId, eventId, occurrence, userId)`
///   is already `'Sent'`, or was left `'Sending'` by a run that stopped
///   ([`OwnerDeliveryOutcome::LeftByAStoppedRun`]).
/// - Sends nothing while the row can be neither read nor written: a later run does.
///
/// # Errors
///
/// How it ended, when nobody is told now.
pub async fn start_telling_owner(
    pool: &PgPool,
    notif_service: &UserNotificationService,
    params: &DeliveryRowParams,
    req: &SendUserNotificationRequest,
) -> Result<Settled, OwnerDeliveryOutcome> {
    let options = UserNotificationDeliveryOptions::default();
    start_telling_owner_with(pool, notif_service, params, req, options).await
}

/// [`start_telling_owner`] with `options` of its delivery.
///
/// # Errors
///
/// How it ended, when nobody is told now.
pub async fn start_telling_owner_with(
    pool: &PgPool,
    notif_service: &UserNotificationService,
    params: &DeliveryRowParams,
    req: &SendUserNotificationRequest,
    options: UserNotificationDeliveryOptions,
) -> Result<Settled, OwnerDeliveryOutcome> {
    let (pool, service) = (pool.clone(), notif_service.clone());
    let (params, req) = (*params, req.clone());
    let telling = async move {
        let (delivery_id, attempts) = claim_delivery(&pool, &params).await?;
        let owner = OwnerBeingTold {
            delivery_id,
            attempts,
            params,
            notice: service
                .start_user_notification_with_options(&req, &options)
                .await,
        };
        let (noted, settled) = oneshot::channel();
        notices_on_their_way::start(async move {
            // Nobody may wait for it.
            let _ = noted.send(owner.settle(&pool).await);
        });
        Ok(settled)
    };
    let told = notices_on_their_way::to_its_end(telling).await;
    told.unwrap_or(Err(BROKEN_OFF))
}

/// Notes that an owner is being told, on their row, which it makes for the first try: its id, and
/// the number of this try. How it ended when they are not told now.
async fn claim_delivery(
    pool: &PgPool,
    params: &DeliveryRowParams,
) -> Result<(Uuid, i32), OwnerDeliveryOutcome> {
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
    .map_err(|error| told_later(params, &error))?;

    if let Some(row) = existing {
        let id: Uuid = match row.try_get("_id") {
            Ok(id) => id,
            Err(_) => return Err(OwnerDeliveryOutcome::AlreadyFailed),
        };
        let status: String = row.try_get("status").unwrap_or_default();
        let prev_attempts: i32 = row.try_get("attempts").unwrap_or(1);
        if status == "Sent" {
            return Err(OwnerDeliveryOutcome::AlreadySent);
        }
        if status == "Failed" {
            return Err(OwnerDeliveryOutcome::AlreadyFailed);
        }
        if status == "Sending" {
            let attempted_at: Option<DateTime<Utc>> = row.try_get("attemptedAt").ok().flatten();
            if attempted_at.is_none_or(|at| at <= owner_delivery_left_alone_since(params.now)) {
                return Err(OwnerDeliveryOutcome::LeftByAStoppedRun);
            }
            // Another run is sending this row now.
            return Err(OwnerDeliveryOutcome::TransportFailed(Some(id)));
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
            Ok(res) if res.rows_affected() > 0 => Ok((id, next_attempts)),
            _ => Err(OwnerDeliveryOutcome::TransportFailed(Some(id))),
        }
    } else {
        let id = Uuid::new_v4();
        let initial_feed_status = if params.writes_feed {
            "Pending"
        } else {
            "NotWritten"
        };
        sqlx::query(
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
        .await
        .map_err(|error| told_later(params, &error))?;
        Ok((id, 1))
    }
}

/// An owner whose methods were handed a notification: their row says `'Sending'`.
struct OwnerBeingTold {
    delivery_id: Uuid,
    attempts: i32,
    params: DeliveryRowParams,
    /// The error when their methods could not be read.
    notice: Result<NoticeOnItsWay, sqlx::Error>,
}

impl OwnerBeingTold {
    /// Waits until one of the owner's methods has told them, or all have failed, and notes it on
    /// their row: `'Sent'` only when they were told or have nothing switched on, `'Pending'` for
    /// a later run when all failed, up to [`MAX_DELIVERY_ATTEMPTS`].
    async fn settle(self, pool: &PgPool) -> OwnerDeliveryOutcome {
        let (id, params) = (self.delivery_id, self.params);
        let told = match self.notice {
            Ok(notice) => Ok(notice.told().outside().await),
            Err(error) => Err(error),
        };
        let (status, tells_nobody, outcome) = match &told {
            Ok(told) if told.succeeded > 0 => {
                ("Sent", false, OwnerDeliveryOutcome::Delivered(Some(id)))
            }
            // No setting for it, or no method that is switched on and verified.
            Ok(told) if told.attempted == 0 => (
                "Sent",
                true,
                OwnerDeliveryOutcome::NoEnabledChannels(Some(id)),
            ),
            _ if self.attempts >= MAX_DELIVERY_ATTEMPTS => {
                ("Failed", true, OwnerDeliveryOutcome::Exhausted(Some(id)))
            }
            _ => (
                "Pending",
                false,
                OwnerDeliveryOutcome::TransportFailed(Some(id)),
            ),
        };
        if status != "Sent" {
            tracing::warn!(
                kind = params.kind,
                resource_id = %params.resource_id,
                user_id = %params.user_id,
                attempts = self.attempts,
                error = told.err().map(tracing::field::display),
                "an owner could not be told by any of their methods"
            );
        }
        mark_delivery_status(pool, id, status, params.now).await;
        if tells_nobody && params.writes_feed {
            mark_delivery_feed_status(pool, id, "NotWritten", params.now).await;
        }
        outcome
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
// Top-level job dispatcher (`ou-workers`-owned owner jobs — zero generic settlement fallback)
// ============================================================================

/// Returns `true` if `job_name` has a real delivery handler in this executor. The unresolved
/// reminders have none here: `ou_domain_incidents` sends them, following the reminder rules it
/// matches ([`crate::catalog::RUN_BY_A_DOMAIN_CRATE`]).
pub fn is_supported_owner_job(job_name: &str) -> bool {
    owner_events::runs_job(job_name)
        || owner_added::find_owner_added_spec_by_job(job_name).is_some()
}

/// Runs multi-channel notification delivery for an owner-dispatched job: what a run that
/// stopped part way left is taken up first, then the rows due. There is no generic settlement
/// fallback: a job it has no delivery for fails.
async fn execute_owner_job(
    deps: &ExecutorDeps,
    job: &DispatchedOwnerNotificationJob,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let name = job.job_name.as_str();
    if owner_events::runs_job(name) {
        let resumed = owner_events::resume(deps, &job.kinds, now, deadline).await?;
        let told = owner_events::run(deps, name, deadline, now).await?;
        return Ok(resumed.saturating_add(told));
    }
    let Some(spec) = owner_added::find_owner_added_spec_by_job(name) else {
        return Err(HandlerError::Failed(
            if crate::catalog::is_run_by_a_domain_crate(name) {
                format!("{name} is run by ou_domain_incidents' executor, which follows the reminder rules; this process did not register it.")
            } else {
                format!("Owner notification job '{name}' has no real delivery handler; refusing to settle silently")
            },
        ));
    };
    let resumed = resume_owner_added(deps, spec, now, deadline).await?;
    let sent = owner_added::send_owner_added(deps, spec, deadline, now).await?;
    Ok(resumed.saturating_add(sent))
}

// ============================================================================
// What a stopped run of an owner-added job left
// ============================================================================

/// Takes up the rows of `spec`'s kind a stopped run left `'Pending'`
/// (`OwnerNotificationDeliveries.resume`, `#14407`, `#14422`): claims each (`Pending` ->
/// `Sending`, incrementing `attempts`), reads the record again and tells its new owner
/// ([`settle_told_again`]).
///
/// Telling a record's new owners writes no feed item, so a row that waits for one is settled.
async fn resume_owner_added(
    deps: &ExecutorDeps,
    spec: &'static OwnerAddedSpec,
    now: DateTime<Utc>,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    let pool = &deps.pool;
    let kind = spec.kind.as_str();
    let left_alone_since = owner_delivery_left_alone_since(now);
    sqlx::query(
        r#"UPDATE "OwnerNotificationDelivery"
           SET "feedStatus" = 'NotWritten', "updatedAt" = $2, "version" = "version" + 1
           WHERE "deletedAt" IS NULL AND "kind" = $1 AND "feedStatus" = 'Pending'"#,
    )
    .bind(kind)
    .bind(now)
    .execute(pool)
    .await
    .map_err(failed)?;
    let rows = sqlx::query(
        r#"SELECT "_id", "projectId", "resourceId", "userId", COALESCE("attempts", 0) AS "attempts"
           FROM "OwnerNotificationDelivery"
           WHERE "deletedAt" IS NULL AND "kind" = $1 AND "status" = 'Pending'
             AND "attemptedAt" <= $2
           ORDER BY "attemptedAt" ASC
           LIMIT $3"#,
    )
    .bind(kind)
    .bind(left_alone_since)
    .bind(BATCH_LIMIT)
    .fetch_all(pool)
    .await
    .map_err(failed)?;

    let mut handled = 0u64;
    for row in rows {
        if deadline.has_passed() {
            break;
        }
        // A run that is cut off stops no owner in between.
        let telling = notices_on_their_way::to_its_end(tell_again(deps.clone(), spec, row, now));
        if let Some(is_told) = telling.await {
            handled = handled.saturating_add(u64::from(is_told.map_err(failed)?));
        }
    }

    Ok(handled)
}

/// Claims `row`, reads its record again and tells its new owner; whether another run did not.
async fn tell_again(
    deps: ExecutorDeps,
    spec: &'static OwnerAddedSpec,
    row: PgRow,
    now: DateTime<Utc>,
) -> Result<bool, sqlx::Error> {
    let delivery_id: Uuid = row.try_get("_id")?;
    let project_id: Uuid = row.try_get("projectId")?;
    let resource_id: Uuid = row.try_get("resourceId")?;
    let user_id: Uuid = row.try_get("userId")?;
    let prev_attempts: i32 = row.try_get("attempts").unwrap_or(0);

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
    .await?;
    if claimed.rows_affected() == 0 {
        return Ok(false);
    }

    let request =
        owner_added::owner_added_request(&deps, spec, project_id, resource_id, user_id, None);
    let notice = match request.await {
        Ok(request) => {
            let notifications = UserNotificationService::from_executor_deps(&deps);
            notifications.start_user_notification(&request).await
        }
        Err(error) => Err(error),
    };
    notices_on_their_way::start(async move {
        settle_told_again(&deps.pool, delivery_id, next_attempts, notice, now).await;
    });
    Ok(true)
}

/// Notes on an owner's row what came of telling them again:
/// - `'Sent'` ONLY when they were told.
/// - `'Pending'` again when the record could not be read or nothing could be sent, below
///   `MAX_DELIVERY_ATTEMPTS`.
/// - `'Failed'` when the record is gone, they have no notification setting or enabled channels,
///   or `MAX_DELIVERY_ATTEMPTS` is reached.
async fn settle_told_again(
    pool: &PgPool,
    delivery_id: Uuid,
    attempts: i32,
    notice: Result<NoticeOnItsWay, sqlx::Error>,
    now: DateTime<Utc>,
) {
    let told = match notice {
        Ok(notice) => Ok(notice.told().outside().await),
        Err(error) => Err(error),
    };
    let status = match &told {
        Ok(told) if told.succeeded > 0 => "Sent",
        Ok(told) if told.attempted == 0 => "Failed",
        Err(sqlx::Error::RowNotFound) => "Failed",
        _ if attempts < MAX_DELIVERY_ATTEMPTS => "Pending",
        _ => "Failed",
    };
    if let Err(error) = told {
        tracing::error!(
            delivery_id = %delivery_id,
            attempts,
            status,
            error = %error,
            "an owner added to a record could not be told of it"
        );
    }
    mark_delivery_status(pool, delivery_id, status, now).await;
}

// ============================================================================
// GROUP D: what an unresolved reminder tells an owner. `ou_domain_incidents` sends the
// reminders, following the reminder rules it matches, through `start_telling_owner`.
// ============================================================================

/// What reminding owner `user_id` that incident `incident_id` is still open sends them, by
/// email (`IncidentOwnerUnresolvedReminder`), SMS, call, push and WhatsApp, as Node's
/// `IncidentOwner:SendUnresolvedReminderNotification` words it; `None` when the incident is
/// gone. `is_project_owner`: they are told as one of the project's owners, the incident
/// having none of its own.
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
        Value::String(date_for(declared_at, &prefs)),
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

    vars.insert(
        crate::owner_words::PUSH_TAG_VAR.to_string(),
        Value::String("incident-reminder".to_string()),
    );
    vars.insert(
        crate::owner_words::PUSH_REQUIRE_INTERACTION_VAR.to_string(),
        Value::Bool(true),
    );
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
        Value::String(date_for(created_at, &prefs)),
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

    vars.insert(
        crate::owner_words::PUSH_TAG_VAR.to_string(),
        Value::String("alert-reminder".to_string()),
    );
    vars.insert(
        crate::owner_words::PUSH_REQUIRE_INTERACTION_VAR.to_string(),
        Value::Bool(true),
    );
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
        Value::String(date_for(opened_at, &prefs)),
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

    vars.insert(
        crate::owner_words::PUSH_TAG_VAR.to_string(),
        Value::String("scheduled-maintenance-reminder".to_string()),
    );
    vars.insert(
        crate::owner_words::PUSH_REQUIRE_INTERACTION_VAR.to_string(),
        Value::Bool(true),
    );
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::find_job_spec;
    use crate::cron::WorkerJobContext;
    use crate::execution::DeadlineReason;
    use crate::owner_dispatch::OwnerNotificationKind;
    use crate::queues::QueueName;
    use crate::test_helpers::{capture_mail_service, seed_row, test_deps, unreachable_pg_pool};
    use crate::user_notifications::{
        ChannelDispatcher, EVENT_INCIDENT_OWNER_ADDED, EVENT_MONITOR_OWNER_ADDED,
    };
    use chrono::Duration as ChronoDuration;
    use ou_config::EnvSource;
    use serde_json::json;
    use std::time::Duration;

    /// Tells an owner, and waits for what comes of it.
    async fn deliver_to_owner(
        pool: &PgPool,
        service: &UserNotificationService,
        params: &DeliveryRowParams,
        request: &SendUserNotificationRequest,
    ) -> OwnerDeliveryOutcome {
        match start_telling_owner(pool, service, params, request).await {
            Ok(settled) => settled.await.unwrap_or(BROKEN_OFF),
            Err(outcome) => outcome,
        }
    }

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
        assert_eq!(owner_added::OWNER_ADDED_SPECS.len(), 40);
        let job_names: HashSet<&str> = owner_added::OWNER_ADDED_SPECS
            .iter()
            .map(|s| s.job_name)
            .collect();
        assert_eq!(job_names.len(), 40);
        let inc = owner_added::find_owner_added_spec_by_job("IncidentOwner:SendOwnerAddedEmail");
        assert_eq!(inc.map(|s| s.event_type), Some(EVENT_INCIDENT_OWNER_ADDED));
        let mon = owner_added::find_owner_added_spec_by_job("MonitorOwner:SendOwnerAddedEmail");
        assert_eq!(mon.map(|s| s.event_type), Some(EVENT_MONITOR_OWNER_ADDED));
    }

    #[test]
    fn render_safe_markdown_and_pure_formatters_work() {
        let html = render_safe_markdown("**Outage** <script>alert(1)</script>");
        assert!(html.contains("Outage"));
        assert!(!html.contains("<script>"));
        assert_eq!(render_safe_markdown("   "), "");

        assert_eq!(
            format_open_duration(2 * 86_400 + 3 * 3_600 + 4 * 60 + 5),
            "2\u{a0}days, 3\u{a0}hours, 4\u{a0}minutes, 5\u{a0}seconds"
        );
        assert_eq!(format_open_duration(0), "");
        assert_eq!(format_open_duration(-50), "");
        assert_eq!(
            format_number_label(Some("INC-9".to_string()), Some(9)),
            "INC-9"
        );
        assert_eq!(format_number_label(Some("  ".to_string()), Some(9)), "#9");
        assert_eq!(format_number_label(None, None), "#");
        assert_eq!(strip_leading_hash("#42"), "42");
        assert_eq!(strip_leading_hash("INC-7"), "INC-7");
        assert!(reminder_call_message("Still open.").contains("Still open."));
        assert!(OwnerDeliveryOutcome::TransportFailed(None).is_transport_failure());
        assert!(!OwnerDeliveryOutcome::AlreadySent.is_transport_failure());
        let id = Uuid::new_v4();
        assert_eq!(
            OwnerDeliveryOutcome::Delivered(Some(id)).delivered_id(),
            Some(id)
        );
        assert_eq!(OwnerDeliveryOutcome::AlreadyFailed.delivered_id(), None);
    }

    /// The reminders write when the record began as the email about the new record does: in
    /// Node's six zones, or in the zone and on the clock its reader chose (#17421).
    #[tokio::test]
    async fn a_reminder_says_when_the_record_began_as_the_other_emails_to_owners_do(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let project = seed_row(&pool, "", "Project", json!({ "name": "Acme" })).await?;
        let ana = seed_row(&pool, "", "User", json!({ "email": "ana@example.com" })).await?;
        let ben = seed_row(
            &pool,
            "",
            "User",
            json!({ "email": "ben@example.com", "timezone": "Europe/Berlin", "clockFormat": "24-hour" }),
        )
        .await?;
        let mut of_kinds = Map::new();
        for table in [
            "IncidentSeverity",
            "AlertSeverity",
            "IncidentState",
            "AlertState",
            "ScheduledMaintenanceState",
        ] {
            let row = json!({ "name": "Open", "color": "#f59e0b", "order": 1 });
            let id = seed_row(&pool, &project, table, row).await?;
            of_kinds.insert(table.to_string(), json!(id));
        }
        let now = "2027-01-05T00:00:00Z".parse::<DateTime<Utc>>()?;
        let project_id = Uuid::parse_str(&project)?;
        let six_zones = "Dec 24, 2026, 10:15 AM UTC<br/>Dec 24, 2026, 10:15 AM GMT<br/>\
            Dec 24, 2026, 5:15 AM EST<br/>Dec 24, 2026, 2:15 AM PST<br/>\
            Dec 24, 2026, 3:45 PM IST<br/>Dec 24, 2026, 9:15 PM AEDT";
        for (began, reader, expected) in [
            ("2026-12-24T10:15:00Z", &ana, six_zones),
            ("2026-12-24T10:15:00Z", &ben, "Dec 24, 2026, 11:15 CET"),
            ("2026-07-01T10:15:00Z", &ben, "Jul 1, 2026, 12:15 CEST"),
        ] {
            let reader = Uuid::parse_str(reader)?;
            let incident = json!({
                "title": "Checkout down", "declaredAt": began,
                "incidentSeverityId": of_kinds["IncidentSeverity"],
                "currentIncidentStateId": of_kinds["IncidentState"],
            });
            let alert = json!({
                "title": "Queue lag", "createdAt": began,
                "alertSeverityId": of_kinds["AlertSeverity"],
                "currentAlertStateId": of_kinds["AlertState"],
            });
            let maintenance = json!({
                "title": "Upgrade", "startsAt": began, "endsAt": now,
                "currentScheduledMaintenanceStateId": of_kinds["ScheduledMaintenanceState"],
            });
            let url = "https://oneuptime.example.com";
            let id = Uuid::parse_str(&seed_row(&pool, &project, "Incident", incident).await?)?;
            let of_incident = build_incident_reminder_request_by_id(
                &pool, url, project_id, id, reader, false, now,
            )
            .await
            .ok_or("the incident's reminder")?;
            let id = Uuid::parse_str(&seed_row(&pool, &project, "Alert", alert).await?)?;
            let of_alert =
                build_alert_reminder_request_by_id(&pool, url, project_id, id, reader, false, now)
                    .await
                    .ok_or("the alert's reminder")?;
            let id = seed_row(&pool, &project, "ScheduledMaintenance", maintenance).await?;
            let of_maintenance = build_scheduled_maintenance_reminder_request_by_id(
                &pool,
                url,
                project_id,
                Uuid::parse_str(&id)?,
                reader,
                false,
                now,
            )
            .await
            .ok_or("the maintenance event's reminder")?;
            for (reminder, when) in [
                (of_incident, "declaredAt"),
                (of_alert, "createdAt"),
                (of_maintenance, "openedAt"),
            ] {
                assert_eq!(reminder.email_envelope.vars[when], expected, "{when}");
            }
        }
        Ok(())
    }

    #[tokio::test]
    async fn live_project_owners_deliver_to_owner_resume_and_reminders(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let now = Utc::now();

        let proj_id = Uuid::parse_str(
            &seed_row(&pool, "", "Project", json!({ "name": "OwnerNotifProj" })).await?,
        )?;
        let pid_str = proj_id.to_string();

        // Users: alice (allowed, timezone/lang prefs), bob (blocked by unlabelled block), carol (label-blocked only -> still allowed!)
        let alice = Uuid::parse_str(
            &seed_row(
                &pool,
                "",
                "User",
                json!({
                    "email": "alice-on@example.com",
                    "name": "Alice",
                    "timezone": "America/New_York",
                    "clockFormat": "24h",
                    "language": "de"
                }),
            )
            .await?,
        )?;
        let bob = Uuid::parse_str(
            &seed_row(
                &pool,
                "",
                "User",
                json!({ "email": "bob-on@example.com", "name": "Bob" }),
            )
            .await?,
        )?;
        let carol = Uuid::parse_str(
            &seed_row(
                &pool,
                "",
                "User",
                json!({ "email": "carol-on@example.com", "name": "Carol" }),
            )
            .await?,
        )?;

        // Exercise empty project owners before teams exist
        assert!(resolve_project_owner_user_ids(&pool, proj_id)
            .await?
            .is_empty());

        let allow_team = Uuid::parse_str(
            &seed_row(&pool, &pid_str, "Team", json!({ "name": "Owners" })).await?,
        )?;
        let block_team = Uuid::parse_str(
            &seed_row(&pool, &pid_str, "Team", json!({ "name": "BlockedOwners" })).await?,
        )?;
        let label_block_team = Uuid::parse_str(
            &seed_row(&pool, &pid_str, "Team", json!({ "name": "LabelBlocked" })).await?,
        )?;
        let label_id = Uuid::parse_str(
            &seed_row(
                &pool,
                &pid_str,
                "Label",
                json!({ "name": "Restricted", "color": "#ff0000" }),
            )
            .await?,
        )?;

        for uid in [alice, bob, carol] {
            seed_row(
                &pool,
                &pid_str,
                "TeamMember",
                json!({ "teamId": allow_team, "userId": uid, "hasAcceptedInvitation": true }),
            )
            .await?;
        }
        seed_row(
            &pool,
            &pid_str,
            "TeamMember",
            json!({ "teamId": block_team, "userId": bob, "hasAcceptedInvitation": true }),
        )
        .await?;
        seed_row(
            &pool,
            &pid_str,
            "TeamMember",
            json!({ "teamId": label_block_team, "userId": carol, "hasAcceptedInvitation": true }),
        )
        .await?;

        seed_row(
            &pool,
            &pid_str,
            "TeamPermission",
            json!({ "teamId": allow_team, "permission": "ProjectOwner", "isBlockPermission": false }),
        )
        .await?;
        seed_row(
            &pool,
            &pid_str,
            "TeamPermission",
            json!({ "teamId": block_team, "permission": "ProjectOwner", "isBlockPermission": true }),
        )
        .await?;
        let label_perm_id = Uuid::parse_str(
            &seed_row(
                &pool,
                &pid_str,
                "TeamPermission",
                json!({ "teamId": label_block_team, "permission": "ProjectOwner", "isBlockPermission": true }),
            )
            .await?,
        )?;
        sqlx::query(
            r#"INSERT INTO "TeamPermissionLabel" ("teamPermissionId", "labelId") VALUES ($1, $2)"#,
        )
        .bind(label_perm_id)
        .bind(label_id)
        .execute(&pool)
        .await?;

        let owners = resolve_project_owner_user_ids(&pool, proj_id).await?;
        assert!(owners.contains(&alice));
        assert!(owners.contains(&carol));
        assert!(!owners.contains(&bob));

        // Locale prefs: existing user vs missing user
        let alice_prefs = load_user_locale_prefs(&pool, alice).await;
        assert_eq!(alice_prefs.timezone.as_deref(), Some("America/New_York"));
        assert_eq!(alice_prefs.language.as_deref(), Some("de"));
        let missing_prefs = load_user_locale_prefs(&pool, Uuid::new_v4()).await;
        assert!(missing_prefs.timezone.is_none());

        // 2. OwnerNotificationsExecutor::execute: Dispatch probe, unknown job, passed deadline, domain-crate reminder error
        let deps = test_deps(pool.clone());
        let executor = OwnerNotificationsExecutor::new(deps.clone());
        let ctx_ok = WorkerJobContext::new(
            OWNER_NOTIFICATIONS_DISPATCH_JOB_NAME,
            QueueName::Worker,
            json!({}),
            JobDeadline::with_timeout(Duration::from_secs(30)),
        );
        let dispatch_spec = find_job_spec(OWNER_NOTIFICATIONS_DISPATCH_JOB_NAME, false)
            .ok_or("dispatch spec missing")?;
        let dispatch_res = executor.execute(dispatch_spec, &ctx_ok).await?;
        assert!(dispatch_res.summary.contains("probed"));

        let other_spec = find_job_spec("HardDelete:HardDeleteItemsInDatabase", false)
            .ok_or("other spec missing")?;
        assert!(executor.execute(other_spec, &ctx_ok).await.is_err());

        // Passed deadline returns Ok(0)
        let expired_dl = JobDeadline::none();
        expired_dl.end(DeadlineReason::Timeout("expired".to_string()));
        let expired_ctx = WorkerJobContext::new(
            "IncidentOwner:SendOwnerAddedEmail",
            QueueName::Worker,
            json!({}),
            expired_dl,
        );
        let inc_added_spec = find_job_spec("IncidentOwner:SendOwnerAddedEmail", false)
            .ok_or("inc added spec missing")?;
        let exp_res = executor.execute(inc_added_spec, &expired_ctx).await?;
        assert_eq!(exp_res.records_processed, 0);

        // Domain-crate reminder job returns explicit error
        let inc_rem_spec = find_job_spec("IncidentOwner:SendUnresolvedReminderNotification", false)
            .ok_or("inc reminder spec missing")?;
        let rem_err = executor.execute(inc_rem_spec, &ctx_ok).await;
        assert!(rem_err.is_err());

        // 3. Seed Incident, Alert, ScheduledMaintenance and test all 3 reminder builders (found + missing)
        let inc_sev = seed_row(
            &pool,
            &pid_str,
            "IncidentSeverity",
            json!({ "name": "Sev1", "color": "#dc2626", "order": 1 }),
        )
        .await?;
        let inc_state = seed_row(
            &pool,
            &pid_str,
            "IncidentState",
            json!({ "name": "Identified", "color": "#f59e0b", "order": 1 }),
        )
        .await?;
        let inc_id = Uuid::parse_str(
            &seed_row(
                &pool,
                &pid_str,
                "Incident",
                json!({
                    "title": "Checkout 500s",
                    "description": "Errors in **checkout**",
                    "incidentNumber": 12,
                    "incidentNumberWithPrefix": "INC-12",
                    "declaredAt": now - ChronoDuration::hours(3),
                    "incidentSeverityId": inc_sev,
                    "currentIncidentStateId": inc_state
                }),
            )
            .await?,
        )?;
        assert!(build_incident_reminder_request_by_id(
            &pool,
            "https://ou.test",
            proj_id,
            Uuid::new_v4(),
            alice,
            false,
            now,
        )
        .await
        .is_none());
        let inc_rem = build_incident_reminder_request_by_id(
            &pool,
            "https://ou.test",
            proj_id,
            inc_id,
            alice,
            false,
            now,
        )
        .await
        .ok_or("expected incident reminder")?;
        assert_eq!(inc_rem.event_type, EVENT_INCIDENT_REMINDER);
        assert!(inc_rem.email_envelope.subject.contains("INC-12"));
        assert_eq!(
            inc_rem
                .email_envelope
                .vars
                .get("isOwner")
                .and_then(Value::as_str),
            Some("true")
        );
        assert!(inc_rem.whatsapp.is_some());

        let alrt_sev = seed_row(
            &pool,
            &pid_str,
            "AlertSeverity",
            json!({ "name": "High", "color": "#dc2626", "order": 1 }),
        )
        .await?;
        let alrt_state = seed_row(
            &pool,
            &pid_str,
            "AlertState",
            json!({ "name": "Triggered", "color": "#f59e0b", "order": 1 }),
        )
        .await?;
        let alrt_id = Uuid::parse_str(
            &seed_row(
                &pool,
                &pid_str,
                "Alert",
                json!({
                    "title": "High Latency",
                    "description": "p99 > 2s",
                    "alertNumber": 5,
                    "alertSeverityId": alrt_sev,
                    "currentAlertStateId": alrt_state,
                    "seriesLabels": { "service": "api", "env": "prod" }
                }),
            )
            .await?,
        )?;
        assert!(build_alert_reminder_request_by_id(
            &pool,
            "https://ou.test",
            proj_id,
            Uuid::new_v4(),
            alice,
            true,
            now,
        )
        .await
        .is_none());
        let alrt_rem = build_alert_reminder_request_by_id(
            &pool,
            "https://ou.test",
            proj_id,
            alrt_id,
            alice,
            true,
            now,
        )
        .await
        .ok_or("expected alert reminder")?;
        assert_eq!(alrt_rem.event_type, EVENT_ALERT_REMINDER);
        assert!(alrt_rem.email_envelope.subject.contains("#5"));
        assert!(!alrt_rem.email_envelope.vars.contains_key("isOwner"));

        let sm_state = seed_row(
            &pool,
            &pid_str,
            "ScheduledMaintenanceState",
            json!({ "name": "Ongoing", "color": "#2563eb", "order": 1 }),
        )
        .await?;
        let sm_id = Uuid::parse_str(
            &seed_row(
                &pool,
                &pid_str,
                "ScheduledMaintenance",
                json!({
                    "title": "PG Upgrade",
                    "description": "Major upgrade",
                    "scheduledMaintenanceNumber": 3,
                    "scheduledMaintenanceNumberWithPrefix": "SM-3",
                    "startsAt": now - ChronoDuration::hours(2),
                    "endsAt": now + ChronoDuration::hours(2),
                    "currentScheduledMaintenanceStateId": sm_state
                }),
            )
            .await?,
        )?;
        assert!(build_scheduled_maintenance_reminder_request_by_id(
            &pool,
            "https://ou.test",
            proj_id,
            Uuid::new_v4(),
            alice,
            false,
            now,
        )
        .await
        .is_none());
        let sm_rem = build_scheduled_maintenance_reminder_request_by_id(
            &pool,
            "https://ou.test",
            proj_id,
            sm_id,
            alice,
            false,
            now,
        )
        .await
        .ok_or("expected scheduled maintenance reminder")?;
        assert_eq!(sm_rem.event_type, EVENT_SCHEDULED_MAINTENANCE_REMINDER);
        assert!(sm_rem.email_envelope.subject.contains("SM-3"));

        // 4. deliver_to_owner state machine: NoEnabledChannels, Delivered, AlreadySent, AlreadyFailed, LeftByAStoppedRun, concurrent Sending, Pending->TransportFailed->Exhausted, Err->Exhausted
        let (ok_mail, ok_sent) = capture_mail_service(&pool, false);
        let (fail_mail, _) = capture_mail_service(&pool, true);
        let ok_svc = UserNotificationService::new(ChannelDispatcher::new(
            pool.clone(),
            Some(ok_mail),
            &EnvSource::new(),
            false,
            "https://ou.test",
        ));
        let fail_svc = UserNotificationService::new(ChannelDispatcher::new(
            pool.clone(),
            Some(fail_mail),
            &EnvSource::new(),
            false,
            "https://ou.test",
        ));
        let db_err_svc = UserNotificationService::new(ChannelDispatcher::new(
            unreachable_pg_pool()?,
            None,
            &EnvSource::new(),
            false,
            "https://ou.test",
        ));

        let ev_no_chan = Uuid::new_v4();
        let params_no_chan = DeliveryRowParams {
            project_id: proj_id,
            kind: OwnerNotificationKind::IncidentOwnerAdded.as_str(),
            resource_id: inc_id,
            event_id: ev_no_chan,
            occurrence: 1,
            user_id: alice,
            is_project_owner: false,
            writes_feed: true,
            now,
        };
        let out_no_chan = deliver_to_owner(&pool, &ok_svc, &params_no_chan, &inc_rem).await;
        assert!(matches!(
            out_no_chan,
            OwnerDeliveryOutcome::NoEnabledChannels(Some(_))
        ));
        // Repeat hits AlreadySent
        assert_eq!(
            deliver_to_owner(&pool, &ok_svc, &params_no_chan, &inc_rem).await,
            OwnerDeliveryOutcome::AlreadySent
        );

        // Give alice a verified email + verified SMS (unconfigured SMS always fails without rollup deferral)
        seed_row(
            &pool,
            &pid_str,
            "UserEmail",
            json!({ "userId": alice, "email": "alice-on@example.com", "verificationCode": "1", "isVerified": true }),
        )
        .await?;
        seed_row(
            &pool,
            &pid_str,
            "UserSMS",
            json!({ "userId": alice, "phone": "+15551230099", "verificationCode": "1", "isVerified": true }),
        )
        .await?;
        seed_row(
            &pool,
            &pid_str,
            "UserNotificationSetting",
            json!({ "userId": alice, "eventType": EVENT_INCIDENT_REMINDER, "alertByEmail": false, "alertBySMS": true }),
        )
        .await?;
        seed_row(
            &pool,
            &pid_str,
            "UserNotificationSetting",
            json!({ "userId": alice, "eventType": EVENT_INCIDENT_OWNER_ADDED, "alertByEmail": true }),
        )
        .await?;

        // Fail -> Pending (attempts 1..4) -> Exhausted (attempt 5) -> AlreadyFailed
        let ev_fail = Uuid::new_v4();
        let params_fail = DeliveryRowParams {
            project_id: proj_id,
            kind: OwnerNotificationKind::IncidentReminder.as_str(),
            resource_id: inc_id,
            event_id: ev_fail,
            occurrence: 1,
            user_id: alice,
            is_project_owner: false,
            writes_feed: true,
            now,
        };
        for _ in 1..MAX_DELIVERY_ATTEMPTS {
            let r = deliver_to_owner(&pool, &fail_svc, &params_fail, &inc_rem).await;
            assert!(matches!(r, OwnerDeliveryOutcome::TransportFailed(Some(_))));
        }
        let ex = deliver_to_owner(&pool, &fail_svc, &params_fail, &inc_rem).await;
        assert!(matches!(ex, OwnerDeliveryOutcome::Exhausted(Some(_))));
        assert_eq!(
            deliver_to_owner(&pool, &fail_svc, &params_fail, &inc_rem).await,
            OwnerDeliveryOutcome::AlreadyFailed
        );

        // DB error inside notif_service: Pending then Exhausted
        let ev_dberr = Uuid::new_v4();
        let params_dberr = DeliveryRowParams {
            project_id: proj_id,
            kind: OwnerNotificationKind::IncidentReminder.as_str(),
            resource_id: inc_id,
            event_id: ev_dberr,
            occurrence: 2,
            user_id: alice,
            is_project_owner: false,
            writes_feed: true,
            now,
        };
        for _ in 1..MAX_DELIVERY_ATTEMPTS {
            assert!(matches!(
                deliver_to_owner(&pool, &db_err_svc, &params_dberr, &inc_rem).await,
                OwnerDeliveryOutcome::TransportFailed(Some(_))
            ));
        }
        assert!(matches!(
            deliver_to_owner(&pool, &db_err_svc, &params_dberr, &inc_rem).await,
            OwnerDeliveryOutcome::Exhausted(Some(_))
        ));

        // Stale Sending -> LeftByAStoppedRun; fresh Sending -> TransportFailed
        let ev_stale = Uuid::new_v4();
        seed_row(
            &pool,
            &pid_str,
            "OwnerNotificationDelivery",
            json!({
                "kind": OwnerNotificationKind::IncidentReminder.as_str(),
                "resourceId": inc_id,
                "eventId": ev_stale,
                "occurrence": 1,
                "userId": alice,
                "isProjectOwner": false,
                "status": "Sending",
                "attempts": 1,
                "attemptedAt": now - ChronoDuration::hours(2),
                "feedStatus": "NotWritten"
            }),
        )
        .await?;
        assert_eq!(
            deliver_to_owner(
                &pool,
                &ok_svc,
                &DeliveryRowParams {
                    event_id: ev_stale,
                    ..params_fail
                },
                &inc_rem,
            )
            .await,
            OwnerDeliveryOutcome::LeftByAStoppedRun
        );

        let ev_fresh = Uuid::new_v4();
        seed_row(
            &pool,
            &pid_str,
            "OwnerNotificationDelivery",
            json!({
                "kind": OwnerNotificationKind::IncidentReminder.as_str(),
                "resourceId": inc_id,
                "eventId": ev_fresh,
                "occurrence": 1,
                "userId": alice,
                "isProjectOwner": false,
                "status": "Sending",
                "attempts": 1,
                "attemptedAt": now,
                "feedStatus": "NotWritten"
            }),
        )
        .await?;
        assert!(matches!(
            deliver_to_owner(
                &pool,
                &ok_svc,
                &DeliveryRowParams {
                    event_id: ev_fresh,
                    ..params_fail
                },
                &inc_rem,
            )
            .await,
            OwnerDeliveryOutcome::TransportFailed(Some(_))
        ));

        // One who was told already is not told again when that cannot be read, nor anybody else.
        sqlx::query(
            r#"ALTER TABLE "OwnerNotificationDelivery" RENAME COLUMN "attempts" TO "notReadable""#,
        )
        .execute(&pool)
        .await?;
        for event_id in [ev_no_chan, Uuid::new_v4()] {
            let of_owner_added = SendUserNotificationRequest {
                event_type: EVENT_INCIDENT_OWNER_ADDED.to_string(),
                ..inc_rem.clone()
            };
            let params = DeliveryRowParams {
                event_id,
                ..params_no_chan
            };
            assert_eq!(
                deliver_to_owner(&pool, &ok_svc, &params, &of_owner_added).await,
                OwnerDeliveryOutcome::TransportFailed(None)
            );
        }
        sqlx::query(
            r#"ALTER TABLE "OwnerNotificationDelivery" RENAME COLUMN "notReadable" TO "attempts""#,
        )
        .execute(&pool)
        .await?;
        assert!(ok_sent.lock().await.is_empty());

        // 5. resume_owner_added: Delivered, NoLongerDeliverable (missing record & user without setting), TransportFailed -> Pending & Failed
        let Some(owner_added_spec) =
            owner_added::find_owner_added_spec_by_job("IncidentOwner:SendOwnerAddedEmail")
        else {
            return Err("spec missing".into());
        };
        let old_at = now - ChronoDuration::hours(2);
        // Row A: valid incident + alice (has setting) -> Delivered (with capture mail)
        let d_ok = seed_row(
            &pool,
            &pid_str,
            "OwnerNotificationDelivery",
            json!({
                "kind": owner_added_spec.kind.as_str(),
                "resourceId": inc_id,
                "eventId": Uuid::new_v4(),
                "occurrence": 1,
                "userId": alice,
                "isProjectOwner": false,
                "status": "Pending",
                "attempts": 1,
                "attemptedAt": old_at,
                "feedStatus": "Pending"
            }),
        )
        .await?;
        // Row B: deleted/missing incident -> Failed (NoLongerDeliverable)
        let d_missing = seed_row(
            &pool,
            &pid_str,
            "OwnerNotificationDelivery",
            json!({
                "kind": owner_added_spec.kind.as_str(),
                "resourceId": Uuid::new_v4(),
                "eventId": Uuid::new_v4(),
                "occurrence": 1,
                "userId": alice,
                "isProjectOwner": false,
                "status": "Pending",
                "attempts": 1,
                "attemptedAt": old_at,
                "feedStatus": "NotWritten"
            }),
        )
        .await?;
        // Row C: valid incident + carol (no setting) -> Failed (NoLongerDeliverable)
        let d_no_set = seed_row(
            &pool,
            &pid_str,
            "OwnerNotificationDelivery",
            json!({
                "kind": owner_added_spec.kind.as_str(),
                "resourceId": inc_id,
                "eventId": Uuid::new_v4(),
                "occurrence": 1,
                "userId": carol,
                "isProjectOwner": false,
                "status": "Pending",
                "attempts": 1,
                "attemptedAt": old_at,
                "feedStatus": "NotWritten"
            }),
        )
        .await?;

        let (mail_for_deps, resumed_emails) = capture_mail_service(&pool, false);
        let deps_ok = deps.clone().with_mail_service(mail_for_deps);
        let deadline = JobDeadline::with_timeout(Duration::from_secs(30));
        let resumed = resume_owner_added(&deps_ok, owner_added_spec, now, &deadline).await?;
        notices_on_their_way::finish().await;
        assert_eq!(resumed, 3);
        let st_ok: String = sqlx::query_scalar(
            r#"SELECT "status" FROM "OwnerNotificationDelivery" WHERE "_id" = $1"#,
        )
        .bind(Uuid::parse_str(&d_ok)?)
        .fetch_one(&pool)
        .await?;
        let st_missing: String = sqlx::query_scalar(
            r#"SELECT "status" FROM "OwnerNotificationDelivery" WHERE "_id" = $1"#,
        )
        .bind(Uuid::parse_str(&d_missing)?)
        .fetch_one(&pool)
        .await?;
        let st_no_set: String = sqlx::query_scalar(
            r#"SELECT "status" FROM "OwnerNotificationDelivery" WHERE "_id" = $1"#,
        )
        .bind(Uuid::parse_str(&d_no_set)?)
        .fetch_one(&pool)
        .await?;
        assert_eq!(st_ok, "Sent");
        assert_eq!(st_missing, "Failed");
        assert_eq!(st_no_set, "Failed");

        // A row whose record cannot be read waits, and is told when it can (#17598).
        resumed_emails.lock().await.clear();
        let unread = seed_row(
            &pool,
            &pid_str,
            "OwnerNotificationDelivery",
            json!({
                "kind": owner_added_spec.kind.as_str(),
                "resourceId": inc_id,
                "eventId": Uuid::new_v4(),
                "occurrence": 1,
                "userId": alice,
                "isProjectOwner": false,
                "status": "Pending",
                "attempts": 1,
                "attemptedAt": old_at,
                "feedStatus": "NotWritten"
            }),
        )
        .await?;
        let state_of_unread = || {
            sqlx::query_as::<_, (String, i32)>(
                r#"SELECT "status", "attempts" FROM "OwnerNotificationDelivery" WHERE "_id"::text = $1"#,
            )
            .bind(&unread)
            .fetch_one(&pool)
        };
        sqlx::query(r#"ALTER TABLE "Incident" RENAME COLUMN "title" TO "notReadable""#)
            .execute(&pool)
            .await?;
        assert_eq!(
            resume_owner_added(&deps_ok, owner_added_spec, now, &deadline).await?,
            1
        );
        notices_on_their_way::finish().await;
        sqlx::query(r#"ALTER TABLE "Incident" RENAME COLUMN "notReadable" TO "title""#)
            .execute(&pool)
            .await?;
        assert_eq!(state_of_unread().await?, ("Pending".to_string(), 2));
        assert!(resumed_emails.lock().await.is_empty());
        let in_an_hour = now + ChronoDuration::hours(1);
        assert_eq!(
            resume_owner_added(&deps_ok, owner_added_spec, in_an_hour, &deadline).await?,
            1
        );
        notices_on_their_way::finish().await;
        assert_eq!(state_of_unread().await?, ("Sent".to_string(), 3));
        assert_eq!(resumed_emails.lock().await.len(), 1);

        // Row D: failing mail -> Pending (under cap), then Failed (at cap)
        let d_retry = seed_row(
            &pool,
            &pid_str,
            "OwnerNotificationDelivery",
            json!({
                "kind": owner_added_spec.kind.as_str(),
                "resourceId": inc_id,
                "eventId": Uuid::new_v4(),
                "occurrence": 1,
                "userId": alice,
                "isProjectOwner": false,
                "status": "Pending",
                "attempts": 3,
                "attemptedAt": old_at,
                "feedStatus": "NotWritten"
            }),
        )
        .await?;
        let (mail_fail_deps, _) = capture_mail_service(&pool, true);
        let deps_fail = deps.with_mail_service(mail_fail_deps);
        assert_eq!(
            resume_owner_added(&deps_fail, owner_added_spec, now, &deadline).await?,
            1
        );
        notices_on_their_way::finish().await;
        let st_retry1: String = sqlx::query_scalar(
            r#"SELECT "status" FROM "OwnerNotificationDelivery" WHERE "_id" = $1"#,
        )
        .bind(Uuid::parse_str(&d_retry)?)
        .fetch_one(&pool)
        .await?;
        assert_eq!(st_retry1, "Pending");
        // Advance now so it's left alone again -> reaches attempt 5 -> Failed
        let later = now + ChronoDuration::hours(2);
        assert_eq!(
            resume_owner_added(&deps_fail, owner_added_spec, later, &deadline).await?,
            1
        );
        notices_on_their_way::finish().await;
        let st_retry2: String = sqlx::query_scalar(
            r#"SELECT "status" FROM "OwnerNotificationDelivery" WHERE "_id" = $1"#,
        )
        .bind(Uuid::parse_str(&d_retry)?)
        .fetch_one(&pool)
        .await?;
        assert_eq!(st_retry2, "Failed");

        Ok(())
    }
}
