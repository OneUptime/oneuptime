//! `Runner:UpdateLiveStatus`: telling a Runner's owners when it goes offline, and when it is
//! back (#12963), as Node's `Workers/Jobs/Runner/UpdateLiveStatus.ts` did. Every minute:
//!
//! 1. `Runner.connectionStatus` is written `disconnected` for each Runner still marked
//!    `connected` whose last heartbeat is older than the alive window
//!    ([`RUNNER_ALIVE_WINDOW_IN_MINUTES`]) of the time OneUptime was receiving, so Fleet, Setup
//!    Health and a cluster's AI access read the truth. Only `disconnected` is written: a
//!    heartbeat writes `connected`, and a Runner that signed off stays signed off until its next
//!    heartbeat says otherwise.
//! 2. Each Runner is read by the rules of [`decide`], and where it stands is kept in
//!    `Runner.markedOfflineAt`: a project Runner's owners - its owner users and the members of
//!    its owner teams, or the project's owners when it has none - are told once that it went
//!    offline, and once that it is back, however often it drops out and comes back in between.
//!    A global Runner has no owners: it is marked as one is, and the master admins' Outage
//!    Notifications read the mark.
//!
//! Nothing is marked offline in the grace after OneUptime's own downtime (the probes' downtime
//! grace, with the Runners' own keys and the alive window as its length), when every Runner's
//! last heartbeat is old for a reason that is not the Runner's; silence is measured in the time
//! OneUptime was receiving for the same reason. While both Runbooks and Code are switched off on
//! the server, no Runner work runs, and nobody is told.
//!
//! Each move is a compare-and-set on what was read, so of two runs at once only one makes it. What
//! its owners are owed is written down with it, and has a job of its own ([`crate::owed_notices`]):
//! whoever could not be told is told later, as long as it is still so, and nobody twice.

use ou_runtime::job_failures::one_failed;
use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_db_pg::owed_notices::{change_owing, OwedNotice};
use ou_db_pg::server_products::ServerProducts;
use ou_notifications::email_templates::EmailEnvelope;
use ou_notifications::telephony_config::build_notification_sms;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::catalog::{DomainExecutorRegistry, JobDomain};
use crate::cron::HandlerError;
use crate::execution::JobDeadline;
use crate::executors::monitors::can_mark_disconnected_in_cache;
use crate::executors::owner_notifications::resolve_project_owner_user_ids;
use crate::executors::support::{failed, ExecutorDeps};
use crate::node_dates::{dates_in_timezones, prefers_twelve_hour};
use crate::owed_notices::{self, Notice, Telling};
use crate::owner_words::PUSH_TAG_VAR;
use crate::receiving_coverage::{ComesBack, ReceivingCoverage};
use crate::user_notifications::{
    NotificationAbout, NotificationChannelsScope, SendUserNotificationRequest,
    UserNotificationService,
};

/// The job's name.
pub const RUNNER_LIVE_STATUS_JOB_NAME: &str = "Runner:UpdateLiveStatus";

/// The job that tells a Runner's owners what they are owed.
pub const RUNNER_CONNECTION_NOTICE_JOB_NAME: &str = "Runner:TellOwnersItWentOfflineOrIsBack";

/// A Runner silent for this long of the time OneUptime was receiving is offline (Node's
/// `RUNNER_ALIVE_WINDOW_IN_MINUTES`): it heartbeats every minute.
pub const RUNNER_ALIVE_WINDOW_IN_MINUTES: i64 = 5;

/// A project Runner silent for longer than this is not told of: OneUptime reading it for the
/// first time, after an upgrade, must not tell of a Runner that stopped months ago (Node's
/// `RUNNER_OFFLINE_NOTICE_LOOKBACK_IN_HOURS`).
pub const RUNNER_OFFLINE_NOTICE_LOOKBACK_IN_HOURS: i64 = 24;

/// Heartbeated within this long: running now, as two heartbeats say.
pub const RUNNER_BACK_ONLINE_HEARTBEAT_WITHIN_IN_MINUTES: i64 = 2;

/// Last found silent at least this long ago: one minute more than the five between two looks of
/// Outage Notifications, so a global Runner that was away is marked through at least one of them.
pub const RUNNER_BACK_ONLINE_AFTER_IN_MINUTES: i64 = RUNNER_ALIVE_WINDOW_IN_MINUTES + 1;

/// The cache keys of this job's own downtime grace (Node's `RUNNER_DOWNTIME_GRACE_NAMESPACE`).
pub const RUNNER_DOWNTIME_GRACE_NAMESPACE: &str = "runner-connection-status";

/// How many Runners a page reads.
const RUNNER_LIVE_STATUS_PAGE_SIZE: i64 = 500;

/// The notification setting a Runner's owners turn these notices on and off with
/// (`NotificationSettingEventType.SEND_RUNNER_STATUS_CHANGED_OWNER_NOTIFICATION`).
pub const EVENT_RUNNER_STATUS_CHANGED_OWNER: &str =
    "Send runner status changed notification when I am the owner of the runner";

/// What to do with a Runner now (Node's `RunnerOfflineEpisodeAction`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunnerOfflineEpisodeAction {
    /// Silent, and not marked: it is marked, and a project Runner's owners are told - once, for
    /// the whole time it is away.
    WentOffline,
    /// Marked, heartbeated since, and silent again: it is marked again, and nobody is told.
    StillOffline,
    /// Marked, heartbeating now, and last found silent at least
    /// [`RUNNER_BACK_ONLINE_AFTER_IN_MINUTES`] ago: the mark goes, and a project Runner's owners
    /// are told it is back.
    BackOnline,
}

/// What a Runner is read with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunnerRead {
    /// Whether it is a global Runner.
    pub is_global_runner: bool,
    /// Its last heartbeat.
    pub last_alive: Option<DateTime<Utc>>,
    /// When it was last found silent, while it is away.
    pub marked_offline_at: Option<DateTime<Utc>>,
}

/// When the Runners are read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunnerLook {
    /// Now.
    pub now: DateTime<Utc>,
    /// A Runner whose last heartbeat is at or before this has been silent for the alive window
    /// of the time OneUptime was receiving. With no gap, the window ago.
    pub silent_before: DateTime<Utc>,
    /// False in the grace after OneUptime's own downtime: nothing is marked.
    pub can_mark_offline: bool,
}

/// The oldest last heartbeat a project Runner's owners are told of.
pub fn lookback_start(now: DateTime<Utc>) -> DateTime<Utc> {
    now - ChronoDuration::hours(RUNNER_OFFLINE_NOTICE_LOOKBACK_IN_HOURS)
}

/// What to do with a Runner now, by the rules of Node's `RunnerOfflineEpisodeUtil.decide`;
/// `None`: nothing. A Runner that never heartbeated is never offline: it is a setup step its
/// owners still owe it.
pub fn decide(runner: &RunnerRead, look: &RunnerLook) -> Option<RunnerOfflineEpisodeAction> {
    let last_alive = runner.last_alive?;
    let is_silent = last_alive <= look.silent_before;
    let Some(marked_offline_at) = runner.marked_offline_at else {
        if !is_silent || !look.can_mark_offline {
            return None;
        }
        if !runner.is_global_runner && last_alive < lookback_start(look.now) {
            return None;
        }
        return Some(RunnerOfflineEpisodeAction::WentOffline);
    };
    if is_silent {
        // Silent again after a heartbeat since it was marked.
        return (look.can_mark_offline && last_alive > marked_offline_at)
            .then_some(RunnerOfflineEpisodeAction::StillOffline);
    }
    let was_marked_long_enough_ago = marked_offline_at
        <= look.now - ChronoDuration::minutes(RUNNER_BACK_ONLINE_AFTER_IN_MINUTES);
    (is_heartbeating(last_alive, look.now) && was_marked_long_enough_ago)
        .then_some(RunnerOfflineEpisodeAction::BackOnline)
}

/// Whether a Runner last heard from at `last_alive` runs at `now`.
fn is_heartbeating(last_alive: DateTime<Utc>, now: DateTime<Utc>) -> bool {
    last_alive > now - ChronoDuration::minutes(RUNNER_BACK_ONLINE_HEARTBEAT_WITHIN_IN_MINUTES)
}

/// What one run did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RunnerLiveStatusRun {
    /// Whether this run could mark a Runner offline: false in the grace.
    pub can_mark_offline: bool,
    /// Whether no Runner work runs: Runbooks and Code are both off.
    pub is_runner_work_off: bool,
    /// Runners whose `connectionStatus` this run wrote `disconnected`.
    pub marked_disconnected: u64,
    /// Runners that went offline.
    pub went_offline: u64,
    /// Runners still offline.
    pub still_offline: u64,
    /// Runners back online.
    pub back_online: u64,
}

impl RunnerLiveStatusRun {
    /// How many Runners this run moved.
    pub fn moved(&self) -> u64 {
        self.marked_disconnected
            .saturating_add(self.went_offline)
            .saturating_add(self.still_offline)
            .saturating_add(self.back_online)
    }
}

/// Whether a Runner went offline or is back, for its owners' notice.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RunnerConnectionChange {
    /// It went offline.
    WentOffline,
    /// It is back online.
    BackOnline,
}

/// The Runners, each with what a [`RunnerRow`] is read from.
const RUNNERS: &str = r#"SELECT r."_id", r."name", r."description", r."projectId", p."name" AS "projectName",
                  COALESCE(r."isGlobalRunner", FALSE) AS "isGlobalRunner",
                  r."lastAlive", r."markedOfflineAt"
           FROM "Runner" r
           LEFT JOIN "Project" p ON p."_id" = r."projectId"
           WHERE r."deletedAt" IS NULL"#;

/// A Runner as a pass reads it: where it stands, and what its notice names.
#[derive(Debug, Clone)]
struct RunnerRow {
    id: Uuid,
    name: Option<String>,
    description: Option<String>,
    project_id: Option<Uuid>,
    project_name: Option<String>,
    is_global_runner: bool,
    last_alive: Option<DateTime<Utc>>,
    marked_offline_at: Option<DateTime<Utc>>,
}

impl RunnerRow {
    fn of(row: &PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("_id")?,
            name: row.try_get("name")?,
            description: row.try_get("description")?,
            project_id: row.try_get("projectId")?,
            project_name: row.try_get("projectName")?,
            is_global_runner: row.try_get("isGlobalRunner")?,
            last_alive: row.try_get("lastAlive")?,
            marked_offline_at: row.try_get("markedOfflineAt")?,
        })
    }

    fn read(&self) -> RunnerRead {
        RunnerRead {
            is_global_runner: self.is_global_runner,
            last_alive: self.last_alive,
            marked_offline_at: self.marked_offline_at,
        }
    }
}

/// The Runners each pass of a run reads, a page at a time by id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pass {
    /// Still marked `connected`, and silent for the alive window.
    StillConnectedButSilent,
    /// Global Runners silent and not marked yet: however long ago they went silent.
    GlobalSilentNotMarked,
    /// Project Runners silent and not marked yet, that went silent within the lookback.
    ProjectSilentNotMarked,
    /// Runners marked offline that heartbeated within the lookback: back now, or back for a
    /// while and silent again. One marked that has not heartbeated since is left alone - it
    /// stays marked until it does.
    MarkedAndHeartbeatedSince,
}

impl Pass {
    /// What the pass reads, `$2` onwards being [`Self::moments`].
    fn condition(self) -> &'static str {
        match self {
            Pass::StillConnectedButSilent => {
                r#"r."connectionStatus" = 'connected' AND r."lastAlive" <= $2"#
            }
            Pass::GlobalSilentNotMarked => {
                r#"r."isGlobalRunner" = TRUE AND r."markedOfflineAt" IS NULL AND r."lastAlive" <= $2"#
            }
            Pass::ProjectSilentNotMarked => {
                r#"r."isGlobalRunner" = FALSE AND r."markedOfflineAt" IS NULL AND r."lastAlive" >= $3 AND r."lastAlive" <= $2"#
            }
            Pass::MarkedAndHeartbeatedSince => {
                r#"r."markedOfflineAt" IS NOT NULL AND r."lastAlive" > $2"#
            }
        }
    }

    fn moments(self, silent_before: DateTime<Utc>, now: DateTime<Utc>) -> Vec<DateTime<Utc>> {
        match self {
            Pass::StillConnectedButSilent | Pass::GlobalSilentNotMarked => vec![silent_before],
            Pass::ProjectSilentNotMarked => vec![silent_before, lookback_start(now)],
            Pass::MarkedAndHeartbeatedSince => vec![lookback_start(now)],
        }
    }
}

/// A page of the Runners `pass` reads, after `after` by id.
async fn read_page(
    pool: &PgPool,
    pass: Pass,
    after: Option<Uuid>,
    silent_before: DateTime<Utc>,
    now: DateTime<Utc>,
) -> Result<Vec<RunnerRow>, sqlx::Error> {
    let sql = format!(
        r#"{RUNNERS}
             AND ($1::uuid IS NULL OR r."_id" > $1)
             AND {}
           ORDER BY r."_id" ASC
           LIMIT {RUNNER_LIVE_STATUS_PAGE_SIZE}"#,
        pass.condition(),
    );
    let mut query = sqlx::query(sqlx::AssertSqlSafe(sql)).bind(after);
    for moment in pass.moments(silent_before, now) {
        query = query.bind(moment);
    }
    let rows = query.fetch_all(pool).await?;
    rows.iter().map(RunnerRow::of).collect()
}

/// The Runner `id`, unless it is gone.
async fn read_runner(pool: &PgPool, id: Uuid) -> Result<Option<RunnerRow>, sqlx::Error> {
    let sql = format!(r#"{RUNNERS} AND r."_id" = $1"#);
    let row = sqlx::query(sqlx::AssertSqlSafe(sql)).bind(id);
    let row = row.fetch_optional(pool).await?;
    row.as_ref().map(RunnerRow::of).transpose()
}

/// Writes `disconnected` on a Runner still marked `connected`, only if it is still what was
/// read: a heartbeat that landed since keeps it connected.
async fn mark_disconnected(pool: &PgPool, runner: &RunnerRow) -> Result<bool, sqlx::Error> {
    let done = sqlx::query(
        r#"UPDATE "Runner" SET "connectionStatus" = 'disconnected'
           WHERE "_id" = $1 AND "connectionStatus" = 'connected' AND "lastAlive" = $2"#,
    )
    .bind(runner.id)
    .bind(runner.last_alive)
    .execute(pool)
    .await?;
    Ok(done.rows_affected() > 0)
}

/// Marks the Runner offline now, only if it still stands as it was read, with what is `owed` for
/// it.
async fn mark_offline(
    pool: &PgPool,
    runner: &RunnerRow,
    now: DateTime<Utc>,
    owed: Option<&OwedNotice>,
) -> Result<bool, sqlx::Error> {
    let mark = sqlx::query(
        r#"UPDATE "Runner" SET "markedOfflineAt" = $2
           WHERE "_id" = $1 AND "markedOfflineAt" IS NOT DISTINCT FROM $3 AND "lastAlive" = $4"#,
    )
    .bind(runner.id)
    .bind(now)
    .bind(runner.marked_offline_at)
    .bind(runner.last_alive);
    change_owing(pool, mark, owed).await
}

/// Takes the mark away, with what is `owed` for it: the Runner is back. Only if it is still the
/// mark read.
async fn clear_offline(
    pool: &PgPool,
    runner: &RunnerRow,
    owed: Option<&OwedNotice>,
) -> Result<bool, sqlx::Error> {
    let clear = sqlx::query(
        r#"UPDATE "Runner" SET "markedOfflineAt" = NULL
           WHERE "_id" = $1 AND "markedOfflineAt" = $2"#,
    )
    .bind(runner.id)
    .bind(runner.marked_offline_at);
    change_owing(pool, clear, owed).await
}

/// The Runner's owners: its owner users, and the members of its owner teams, each once.
async fn runner_owners(pool: &PgPool, runner_id: Uuid) -> Result<Vec<Uuid>, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT DISTINCT "userId"
           FROM (
               SELECT "userId" FROM "RunnerOwnerUser"
               WHERE "runnerId" = $1 AND "deletedAt" IS NULL
               UNION
               SELECT tm."userId"
               FROM "RunnerOwnerTeam" rot
               INNER JOIN "TeamMember" tm ON tm."teamId" = rot."teamId"
               WHERE rot."runnerId" = $1
                 AND rot."deletedAt" IS NULL
                 AND tm."deletedAt" IS NULL
                 AND COALESCE(tm."hasAcceptedInvitation", FALSE) = TRUE
           ) owners
           WHERE "userId" IS NOT NULL"#,
    )
    .bind(runner_id)
    .fetch_all(pool)
    .await
}

/// What a Runner's owners are told of a change (Node's `RunnerConnectionNotification`): the
/// title, the email's subject, and the sentence every channel opens with.
pub fn notice_words(change: RunnerConnectionChange, runner_name: &str) -> (String, String, String) {
    match change {
        RunnerConnectionChange::WentOffline => (
            format!("{runner_name} is offline"),
            format!("[Runner Offline] {runner_name}"),
            format!(
                "Runner {runner_name} has not heartbeated for {RUNNER_ALIVE_WINDOW_IN_MINUTES} minutes. Until it is back, the runbook steps and AI code fixes sent to it wait, and a runbook step fails if it is not back in time."
            ),
        ),
        RunnerConnectionChange::BackOnline => (
            format!("{runner_name} is back online"),
            format!("[Runner Back Online] {runner_name}"),
            format!(
                "Runner {runner_name} is heartbeating again, and runs the runbook steps and AI code fixes sent to it."
            ),
        ),
    }
}

/// What a Runner's owners are owed: that it went offline, or that it is back.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RunnerConnectionNotice {
    runner_id: Uuid,
    change: RunnerConnectionChange,
}

impl RunnerConnectionNotice {
    /// What is owed for the `change` of `runner` at `at`: nothing for a global one, which nobody
    /// owns. While one of a Runner waits, another of the same change is not written.
    fn owed_for(
        runner: &RunnerRow,
        change: RunnerConnectionChange,
        at: DateTime<Utc>,
    ) -> Option<OwedNotice> {
        if runner.is_global_runner || runner.project_id.is_none() {
            return None;
        }
        let what = match change {
            RunnerConnectionChange::WentOffline => "offline",
            RunnerConnectionChange::BackOnline => "online",
        };
        let key = format!("runner-{what}:{}", runner.id);
        let notice = Self {
            runner_id: runner.id,
            change,
        };
        let owed = notice.owed(format!("{key}:{}", at.timestamp_millis()));
        Some(owed.unless_owed(key))
    }

    /// Whether it is still so of `runner`: one that heartbeats again is not told of as offline.
    fn is_so_of(self, runner: &RunnerRow) -> bool {
        let is_heartbeating = (runner.last_alive).is_some_and(|at| is_heartbeating(at, Utc::now()));
        match self.change {
            RunnerConnectionChange::WentOffline => {
                runner.marked_offline_at.is_some() && !is_heartbeating
            }
            RunnerConnectionChange::BackOnline => runner.marked_offline_at.is_none(),
        }
    }
}

#[async_trait]
impl Notice for RunnerConnectionNotice {
    const JOB: &'static str = RUNNER_CONNECTION_NOTICE_JOB_NAME;
    const DOMAIN: JobDomain = JobDomain::Runner;

    /// Tells a project Runner's owners - or the project's, when it has none - each on every
    /// channel their "Runner status changed" setting has on: seeded first for one who joined
    /// before the setting existed.
    async fn tell(
        &self,
        deps: &ExecutorDeps,
        telling: &mut Telling<'_>,
    ) -> Result<(), HandlerError> {
        let runner = read_runner(&deps.pool, self.runner_id).await;
        let runner = runner.map_err(failed)?;
        let Some(runner) = runner.filter(|runner| self.is_so_of(runner)) else {
            return Ok(());
        };
        if is_runner_work_off(deps).await {
            return Ok(());
        }
        let requests = requests_to_owners(deps, &runner, self.change).await;
        let service = UserNotificationService::from_executor_deps(deps);
        telling
            .tell_people(&service, requests.map_err(failed)?, true)
            .await;
        Ok(())
    }
}

/// Registers the job that tells the owners.
pub fn register_notice(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    owed_notices::register_notice::<RunnerConnectionNotice>(registry, deps);
}

/// What each owner of `runner`, or of its project when it has none, is told of `change`.
async fn requests_to_owners(
    deps: &ExecutorDeps,
    runner: &RunnerRow,
    change: RunnerConnectionChange,
) -> Result<Vec<SendUserNotificationRequest>, sqlx::Error> {
    let (Some(project_id), Some(last_alive)) = (runner.project_id, runner.last_alive) else {
        return Ok(Vec::new());
    };
    let mut owners = runner_owners(&deps.pool, runner.id).await?;
    let is_owner = !owners.is_empty();
    if !is_owner {
        owners = resolve_project_owner_user_ids(&deps.pool, project_id).await?;
    }
    // Each owner's time zone and clock.
    let clocks: HashMap<Uuid, (Option<String>, Option<String>)> = sqlx::query_as(
        r#"SELECT "_id", "timezone", "clockFormat" FROM "User" WHERE "_id" = ANY($1)"#,
    )
    .bind(&owners)
    .fetch_all(&deps.pool)
    .await?
    .into_iter()
    .map(|(id, timezone, clock): (Uuid, Option<String>, Option<String>)| (id, (timezone, clock)))
    .collect();

    let named = |name: &Option<String>, otherwise: &str| {
        let name = name.clone().filter(|name| !name.trim().is_empty());
        name.unwrap_or_else(|| otherwise.to_string())
    };
    let runner_name = named(&runner.name, "Runner");
    let project_name = named(&runner.project_name, "Project");
    let view_runner_link = format!(
        "{}/dashboard/{project_id}/runbooks/runners/{}",
        deps.public_base_url(),
        runner.id
    );
    let (title, subject, summary) = notice_words(change, &runner_name);
    let is_offline = change == RunnerConnectionChange::WentOffline;
    let request_to = |user_id: Uuid| {
        let (timezone, clock_format) = clocks.get(&user_id).cloned().unwrap_or_default();
        let last_heartbeat = dates_in_timezones(
            last_alive,
            &timezone.as_deref().into_iter().collect::<Vec<_>>(),
            prefers_twelve_hour(clock_format.as_deref()),
        )
        .join("<br/>");
        let mut vars = Map::new();
        let mut set = |key: &str, value: String| {
            vars.insert(key.to_string(), Value::String(value));
        };
        set("title", title.clone());
        set("summary", summary.clone());
        set("runnerName", runner_name.clone());
        set(
            "runnerDescription",
            runner.description.clone().unwrap_or_default(),
        );
        set(
            "runnerStatus",
            if is_offline { "Offline" } else { "Online" }.to_string(),
        );
        set("lastHeartbeat", last_heartbeat);
        set("projectName", project_name.clone());
        set("viewRunnerLink", view_runner_link.clone());
        if is_offline {
            set("isOffline", "true".to_string());
        }
        if is_owner {
            set("isOwner", "true".to_string());
        }
        // That this Runner is back takes the place of its being offline, not of another Runner's.
        set(PUSH_TAG_VAR, format!("runner-status-changed-{}", runner.id));
        SendUserNotificationRequest {
            project_id,
            user_id,
            event_type: EVENT_RUNNER_STATUS_CHANGED_OWNER.to_string(),
            channels: NotificationChannelsScope::All,
            email_envelope: EmailEnvelope {
                subject: subject.clone(),
                is_subject_literal: true,
                template_type: Some("RunnerConnectionStatusChange.hbs".to_string()),
                vars,
                body: None,
                language: None,
            },
            sms_message: build_notification_sms(&summary),
            call_message: format!(
                "This is a message from OneUptime. {summary} To unsubscribe from this notification go to User Settings in OneUptime Dashboard. Good bye."
            ),
            push_title: title.clone(),
            push_body: format!("{summary} Tap to see the Runner."),
            push_url: Some(view_runner_link.clone()),
            whatsapp: None,
            telegram_html: None,
            workspace_markdown: None,
            about: NotificationAbout {
                project_id: Some(project_id),
                user_id: Some(user_id),
                ..NotificationAbout::default()
            },
        }
    };
    Ok(owners.into_iter().map(request_to).collect())
}

/// Whether the grace after OneUptime's own downtime has passed, so Runners may be marked offline
/// (the probes' `ProbeConnectionDowntimeGrace` with the Runners' keys and the alive window as its
/// length). Read once each tick: it is what records that the ticks are running.
async fn can_mark_offline(deps: &ExecutorDeps) -> bool {
    let grace_secs =
        u64::try_from(RUNNER_ALIVE_WINDOW_IN_MINUTES.saturating_mul(60)).unwrap_or(300);
    let cache = deps.cache.as_ref();
    can_mark_disconnected_in_cache(cache, RUNNER_DOWNTIME_GRACE_NAMESPACE, grace_secs).await
}

/// Whether no Runner work runs on the server: Runbooks and Code are both switched off.
async fn is_runner_work_off(deps: &ExecutorDeps) -> bool {
    let mut warnings = Vec::new();
    ServerProducts::from_env(Arc::clone(&deps.service), &deps.env, &mut warnings)
        .off_product_of_server_work_table("Runner")
        .await
        .is_some()
}

/// One run at `now`: every Runner aged out, then every Runner read by its episode.
pub async fn update_runner_live_status_at(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
    now: DateTime<Utc>,
) -> Result<RunnerLiveStatusRun, HandlerError> {
    let can_mark_offline = can_mark_offline(deps).await;
    let mut run = RunnerLiveStatusRun {
        can_mark_offline,
        ..RunnerLiveStatusRun::default()
    };
    if !can_mark_offline {
        tracing::debug!(
            "{RUNNER_LIVE_STATUS_JOB_NAME} is in its grace after OneUptime's own downtime: no Runner is marked offline yet."
        );
    }
    // The alive window of the time OneUptime was receiving: with no gap, five minutes ago. While
    // that cannot be read no Runner is called offline: the next run looks again (#17766).
    let coverage = ReceivingCoverage::new(deps.pool.clone());
    let silent_before = coverage
        .get_heartbeat_cutoff(RUNNER_ALIVE_WINDOW_IN_MINUTES, now, ComesBack::SOON)
        .await
        .map_err(failed)?;
    let look = RunnerLook {
        now,
        silent_before,
        can_mark_offline,
    };

    if can_mark_offline {
        let pass = Pass::StillConnectedButSilent;
        walk_pass(deps, deadline, pass, &look, &mut run).await?;
    }
    if is_runner_work_off(deps).await {
        run.is_runner_work_off = true;
        return Ok(run);
    }
    if can_mark_offline {
        for pass in [Pass::GlobalSilentNotMarked, Pass::ProjectSilentNotMarked] {
            walk_pass(deps, deadline, pass, &look, &mut run).await?;
        }
    }
    let pass = Pass::MarkedAndHeartbeatedSince;
    walk_pass(deps, deadline, pass, &look, &mut run).await?;
    Ok(run)
}

/// Every Runner `pass` reads, a page at a time, each moved as the pass moves it, until the
/// deadline. One Runner that fails costs only itself: it is logged, and read again next minute.
async fn walk_pass(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
    pass: Pass,
    look: &RunnerLook,
    run: &mut RunnerLiveStatusRun,
) -> Result<(), HandlerError> {
    let page_size = usize::try_from(RUNNER_LIVE_STATUS_PAGE_SIZE).unwrap_or(500);
    let mut after = None;
    loop {
        if deadline.has_passed() {
            return Ok(());
        }
        let page = read_page(&deps.pool, pass, after, look.silent_before, look.now)
            .await
            .map_err(failed)?;
        let Some(last) = page.last() else {
            return Ok(());
        };
        after = Some(last.id);
        for runner in &page {
            if deadline.has_passed() {
                return Ok(());
            }
            let moved = match pass {
                Pass::StillConnectedButSilent => {
                    mark_runner_disconnected(&deps.pool, runner, run).await
                }
                _ => move_by_episode(&deps.pool, runner, look, run).await,
            };
            if let Err(error) = moved {
                tracing::error!(
                    runner_id = %runner.id,
                    error = %error,
                    "{RUNNER_LIVE_STATUS_JOB_NAME}: could not update Runner {}: {error}",
                    runner.id,
                );
                one_failed("Runners", &error);
            }
        }
        if page.len() < page_size {
            return Ok(());
        }
    }
}

/// Writes `disconnected` on a Runner of the first pass, counting it when it was still as read.
async fn mark_runner_disconnected(
    pool: &PgPool,
    runner: &RunnerRow,
    run: &mut RunnerLiveStatusRun,
) -> Result<(), sqlx::Error> {
    if runner.last_alive.is_some() && mark_disconnected(pool, runner).await? {
        run.marked_disconnected += 1;
    }
    Ok(())
}

/// Reads `runner` by its episode and makes the move [`decide`] says, with what its owners are owed
/// for a change.
async fn move_by_episode(
    pool: &PgPool,
    runner: &RunnerRow,
    look: &RunnerLook,
    run: &mut RunnerLiveStatusRun,
) -> Result<(), sqlx::Error> {
    let owed_for = |change| RunnerConnectionNotice::owed_for(runner, change, look.now);
    // Another run may have moved it first: it wrote down what is owed.
    match decide(&runner.read(), look) {
        None => {}
        Some(RunnerOfflineEpisodeAction::WentOffline) => {
            let owed = owed_for(RunnerConnectionChange::WentOffline);
            let is_moved = mark_offline(pool, runner, look.now, owed.as_ref()).await?;
            run.went_offline += u64::from(is_moved);
        }
        Some(RunnerOfflineEpisodeAction::StillOffline) => {
            let is_moved = mark_offline(pool, runner, look.now, None).await?;
            run.still_offline += u64::from(is_moved);
        }
        Some(RunnerOfflineEpisodeAction::BackOnline) => {
            let owed = owed_for(RunnerConnectionChange::BackOnline);
            let is_moved = clear_offline(pool, runner, owed.as_ref()).await?;
            run.back_online += u64::from(is_moved);
        }
    }
    Ok(())
}

/// `Runner:UpdateLiveStatus`: one run now, as the worker runs it every minute.
pub async fn update_runner_live_status(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<RunnerLiveStatusRun, HandlerError> {
    let run = update_runner_live_status_at(deps, deadline, Utc::now()).await?;
    if run.moved() > 0 {
        tracing::debug!(
            "{RUNNER_LIVE_STATUS_JOB_NAME}: {} marked Disconnected, {} went offline, {} still offline, {} back online.",
            run.marked_disconnected,
            run.went_offline,
            run.still_offline,
            run.back_online,
        );
    }
    Ok(run)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_helpers::{capture_mail_service, seed_row};
    use ou_cache::{CacheBackend, LocalCacheBackend};
    use ou_config::EnvSource;
    use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
    use serde_json::json;

    #[tokio::test]
    async fn live_pg_runner_live_status_covers_all_transitions_and_products_off(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let (mail_svc, _sent) = capture_mail_service(&pool, false);
        let pg_service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        ));
        let cache = Arc::new(LocalCacheBackend::new(128));
        let deps = ExecutorDeps::new(
            pool.clone(),
            Arc::clone(&pg_service),
            Arc::clone(&cache) as Arc<dyn CacheBackend>,
        )
        .with_mail_service(mail_svc);

        // 1. SERVER_PRODUCTS=monitors turns off Runbooks & Code -> is_runner_work_off = true!
        let mut off_env = EnvSource::new();
        off_env.set("SERVER_PRODUCTS", "monitors");
        let off_deps = deps.clone().with_env(off_env);
        let off_run = update_runner_live_status(&off_deps, &JobDeadline::none()).await?;
        assert!(off_run.is_runner_work_off);

        // 2. Seed Project, owner User, owner Team, and Runners across all 4 passes:
        //    - silent connected global Runner (marked disconnected + WentOffline)
        //    - silent connected project Runner (marked disconnected + WentOffline + notifies owner)
        //    - marked-offline project Runner that heartbeated recently (BackOnline + notifies owner)
        //    - marked-offline global Runner that heartbeated then went silent again (StillOffline)
        let pid = Uuid::new_v4();
        let pid_str = pid.to_string();
        seed_row(
            &pool,
            &pid_str,
            "Project",
            json!({ "_id": pid, "name": "RunProj", "slug": "runproj" }),
        )
        .await?;
        let owner_id = Uuid::new_v4();
        seed_row(
            &pool,
            &pid_str,
            "User",
            json!({ "_id": owner_id, "email": "runown@example.com", "name": "Run Owner" }),
        )
        .await?;
        let team_id = Uuid::new_v4();
        seed_row(
            &pool,
            &pid_str,
            "Team",
            json!({ "_id": team_id, "name": "RunOps", "slug": "runops" }),
        )
        .await?;
        seed_row(
            &pool,
            &pid_str,
            "TeamMember",
            json!({ "teamId": team_id, "userId": owner_id, "hasAcceptedInvitation": true }),
        )
        .await?;

        let now = Utc::now();
        let global_silent = Uuid::new_v4();
        seed_row(
            &pool,
            "",
            "Runner",
            json!({
                "_id": global_silent,
                "projectId": null,
                "name": "Global-1",
                "key": "rk-g1",
                "isGlobalRunner": true,
                "connectionStatus": "connected",
                "lastAlive": (now - ChronoDuration::minutes(20)).to_rfc3339()
            }),
        )
        .await?;
        let proj_silent = Uuid::new_v4();
        seed_row(
            &pool,
            &pid_str,
            "Runner",
            json!({
                "_id": proj_silent,
                "name": "Proj-Silent",
                "description": "Edge runner",
                "key": "rk-p1",
                "isGlobalRunner": false,
                "connectionStatus": "connected",
                "lastAlive": (now - ChronoDuration::minutes(15)).to_rfc3339()
            }),
        )
        .await?;
        seed_row(
            &pool,
            &pid_str,
            "RunnerOwnerUser",
            json!({ "runnerId": proj_silent, "userId": owner_id }),
        )
        .await?;
        seed_row(
            &pool,
            &pid_str,
            "RunnerOwnerTeam",
            json!({ "runnerId": proj_silent, "teamId": team_id }),
        )
        .await?;

        let proj_back = Uuid::new_v4();
        seed_row(
            &pool,
            &pid_str,
            "Runner",
            json!({
                "_id": proj_back,
                "name": "Proj-Back",
                "key": "rk-p2",
                "isGlobalRunner": false,
                "connectionStatus": "connected",
                "lastAlive": (now - ChronoDuration::seconds(30)).to_rfc3339(),
                "markedOfflineAt": (now - ChronoDuration::minutes(20)).to_rfc3339()
            }),
        )
        .await?;
        let global_still = Uuid::new_v4();
        seed_row(
            &pool,
            "",
            "Runner",
            json!({
                "_id": global_still,
                "projectId": null,
                "name": "Global-Still",
                "key": "rk-g2",
                "isGlobalRunner": true,
                "connectionStatus": "disconnected",
                "lastAlive": (now - ChronoDuration::minutes(10)).to_rfc3339(),
                "markedOfflineAt": (now - ChronoDuration::minutes(25)).to_rfc3339()
            }),
        )
        .await?;

        // The run above, with Runbooks and Code off, was the first after a downtime.
        let wait = format!("{RUNNER_DOWNTIME_GRACE_NAMESPACE}-disconnect-grace");
        cache.delete(&wait).await?;

        let run = update_runner_live_status(&deps, &JobDeadline::none()).await?;
        assert!(run.can_mark_offline);
        assert_eq!(run.marked_disconnected, 2);
        assert_eq!(run.went_offline, 2);
        assert_eq!(run.still_offline, 1);
        assert_eq!(run.back_online, 1);
        assert!(run.moved() >= 6);
        Ok(())
    }
}
