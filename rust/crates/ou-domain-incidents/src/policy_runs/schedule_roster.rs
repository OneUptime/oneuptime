//! Production executors for schedule roster refresh and layer-change announcements (the
//! notification-rule severity backfill is in `severity_rule_backfill`, the weekly readiness
//! digest in `crate::readiness::digest`)
//! (`#14414` Finding 7, `#14417` Finding 1, `#14397` Finding 4).

use crate::escalation::schedule_layer_inputs;
use crate::policy_runs::chat_people::PolicyChannels;
use crate::policy_runs::on_call_time::keep_time_of_schedule;
use crate::policy_runs::schedule_handoff::{
    single_attached_policy_id, tell_schedule_handoff, HandoffDeps, HandoffTurn, ServerUrl,
    StoredRoster,
};
use crate::policy_runs::shift_reminders::{propagate_shift_config_change, ShiftReminderDeps};
use crate::public_note_approvals::PublicNoteAsks;
use crate::schedule_math::{
    is_turn_pausing, is_turn_resuming, off_hours_until, roster_turn_key, ScheduleResolution,
    UserOverrideRecord,
};
use crate::state::{DomainError, OnCallStore};
use chrono::{DateTime, Utc};
use ou_cache::redis_semaphore::{LockRequest, Semaphore};
use ou_db_pg::announce_update;
use ou_model_hooks::schedules_due::{leave_due, BY_ID, OF_PEOPLE};
use ou_notifications::workspace_bot_posts::WorkspaceBotPosts;
use ou_notifications::workspace_user_groups::{
    groups_following_schedules, request_sync_for_schedules, SyncCache, WorkspaceUserGroupSync,
};
use ou_runtime::job_failures::one_failed;
use ou_workers::user_notifications::{ChannelDispatcher, UserNotificationService};
use sqlx::{PgPool, Row};
use std::collections::HashSet;
use std::sync::{Arc, OnceLock};
use uuid::Uuid;

/// Job name for refreshing on-call schedule rosters & handoffs.
pub const REFRESH_HANDOFF_TIME: &str = "OnCallDutySchedule:RefreshHandoffTime";
/// Job name for sending upcoming on-call shift reminders.
pub const SEND_SHIFT_REMINDERS: &str = "OnCallDutySchedule:SendShiftReminders";
/// Job name for notifying responders after schedule layer edits settle.
pub const TELL_LAYER_CHANGES: &str = "OnCallDutySchedule:TellLayerChanges";
/// Job name for giving responders their notification rules on newly created severities.
pub const BACKFILL_NOTIFICATION_RULES_FOR_NEW_SEVERITIES: &str =
    "OnCallDutyPolicy:BackfillNotificationRulesForNewSeverities";

/// What one roster refresh did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RosterRefresh {
    /// The schedule is gone.
    Missing,
    /// The same people, the same times, the same turn: nobody to tell, nothing written.
    Unchanged,
    /// Its people were told, and the new roster stored.
    Changed,
}

/// The roster `schedule_id` stores, or `None` when the schedule is gone.
pub(super) async fn read_stored_roster(
    pool: &PgPool,
    schedule_id: Uuid,
) -> Result<Option<StoredRoster>, DomainError> {
    let row = sqlx::query(
        r#"SELECT "currentUserIdOnRoster", "rosterHandoffAt", "nextUserIdOnRoster",
                  "rosterNextHandoffAt", "rosterStartAt", "rosterNextStartAt",
                  "rosterTurnKey", "rosterOffHoursUntil"
           FROM "OnCallDutyPolicySchedule"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(schedule_id)
    .fetch_optional(pool)
    .await
    .map_err(db_err)?;
    let Some(row) = row else {
        return Ok(None);
    };
    Ok(Some(StoredRoster {
        current_user_id: row.try_get("currentUserIdOnRoster").map_err(db_err)?,
        handoff_at: row.try_get("rosterHandoffAt").map_err(db_err)?,
        next_user_id: row.try_get("nextUserIdOnRoster").map_err(db_err)?,
        next_handoff_at: row.try_get("rosterNextHandoffAt").map_err(db_err)?,
        start_at: row.try_get("rosterStartAt").map_err(db_err)?,
        next_start_at: row.try_get("rosterNextStartAt").map_err(db_err)?,
        turn_key: row.try_get("rosterTurnKey").map_err(db_err)?,
        off_hours_until: row.try_get("rosterOffHoursUntil").map_err(db_err)?,
    }))
}

/// Stores `roster` on `schedule_id` in place of `previous`, as Node's refresh writes it: none
/// of the schedule's hooks run, and the workflows that wait for its updates start. A layer
/// change waiting on `rosterRefreshDueAt` is left waiting: `TellLayerChanges` tells it.
async fn store_roster(
    pool: &PgPool,
    schedule_id: Uuid,
    previous: &StoredRoster,
    roster: &StoredRoster,
) -> Result<(), DomainError> {
    sqlx::query(
        r#"UPDATE "OnCallDutyPolicySchedule"
           SET "currentUserIdOnRoster" = $2,
               "rosterHandoffAt" = $3,
               "nextUserIdOnRoster" = $4,
               "rosterNextHandoffAt" = $5,
               "rosterStartAt" = $6,
               "rosterNextStartAt" = $7,
               "rosterTurnKey" = $8,
               "rosterOffHoursUntil" = $9,
               "version" = "version" + 1,
               "updatedAt" = NOW()
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(schedule_id)
    .bind(roster.current_user_id)
    .bind(roster.handoff_at)
    .bind(roster.next_user_id)
    .bind(roster.next_handoff_at)
    .bind(roster.start_at)
    .bind(roster.next_start_at)
    .bind(
        roster
            .turn_key
            .as_deref()
            .map(|key| key.chars().take(500).collect::<String>()),
    )
    .bind(roster.off_hours_until)
    .execute(pool)
    .await
    .map_err(db_err)?;
    let changed = previous.columns_unlike(roster);
    announce_update("OnCallDutyPolicySchedule", &[schedule_id], &changed).await;
    Ok(())
}

/// Works out who is on call in `schedule_id` now and next, and when, and tells the people of
/// a change before it stores it (Node's
/// `OnCallDutyPolicyScheduleService.refreshCurrentUserIdAndHandoffTimeInSchedule`):
///
/// - a schedule that exactly one policy in service pages is worked out with that policy's
///   own overrides too, as its pages are;
/// - the turn of active hours the roster is in is kept between the turn's windows, so a
///   person is told once for a turn, not at each of its windows;
/// - the same roster is nobody's news, and is not written again;
/// - a changed one tells its people through their notification settings, once for each
///   policy that pages the schedule ([`tell_schedule_handoff`]); only then is it stored, so
///   a failed send is sent again on the next run rather than never;
/// - their on-call time is kept ([`keep_time_of_schedule`]). When that fails, the roster is
///   stored with its hand-off due: the next run finds the time to keep, and nobody to tell.
///
/// One refresh of a schedule at a time, across processes (Node's per-schedule
/// `Semaphore.lock`, on the same Valkey key): a second waits, then finds the roster stored
/// and nothing to tell, so nobody is paged twice for one change. When the lock cannot be
/// had within 15 seconds, it goes on without it, as Node does.
pub async fn refresh_one_schedule_roster(
    deps: &HandoffDeps<'_>,
    schedule_id: Uuid,
    now: DateTime<Utc>,
) -> Result<RosterRefresh, DomainError> {
    let lock = match deps
        .locks
        .lock(LockRequest {
            lock_timeout: Some(std::time::Duration::from_secs(60)),
            acquire_timeout: Some(std::time::Duration::from_secs(15)),
            retry_interval: Some(std::time::Duration::from_millis(200)),
            acquire_attempts_limit: Some(100),
            ..LockRequest::new(
                "OnCallDutyPolicyScheduleService.refreshRoster",
                schedule_id.to_string(),
            )
        })
        .await
    {
        Ok(lock) => Some(lock),
        Err(err) => {
            tracing::debug!(schedule_id = %schedule_id, error = %err, "Proceeding with roster refresh without a per-schedule lock (could not acquire)");
            None
        }
    };
    let refreshed = refresh_locked_schedule_roster(deps, schedule_id, now).await;
    if let Some(lock) = lock {
        if let Err(err) = deps.locks.release(&lock).await {
            tracing::error!(schedule_id = %schedule_id, error = %err, "Could not release a schedule's roster refresh lock");
        }
    }
    refreshed
}

async fn refresh_locked_schedule_roster(
    deps: &HandoffDeps<'_>,
    schedule_id: Uuid,
    now: DateTime<Utc>,
) -> Result<RosterRefresh, DomainError> {
    let Some(schedule) = deps
        .oncall_store
        .get_schedule(&schedule_id.to_string())
        .await?
    else {
        return Ok(RosterRefresh::Missing);
    };
    let Some(previous) = read_stored_roster(deps.pool, schedule_id).await? else {
        return Ok(RosterRefresh::Missing);
    };
    let policy_id = single_attached_policy_id(deps.pool, schedule_id)
        .await?
        .map(|id| id.to_string());
    let layers = schedule_layer_inputs(deps.oncall_store, &schedule).await?;
    let overrides: Vec<UserOverrideRecord> = deps
        .oncall_store
        .list_overrides(&schedule.project_id)
        .await?
        .into_iter()
        .map(|o| o.record)
        .collect();
    let snapshot = ScheduleResolution::roster_snapshot(
        &layers,
        &overrides,
        policy_id.as_deref(),
        schedule.covers_only_active_hours,
        now,
    );

    let previous_user = previous.current_user_id.map(|id| id.to_string());
    let current_turn = snapshot.roster_turn_key.as_deref();
    let next_turn = snapshot.next_turn_key.as_deref();
    let turn = HandoffTurn {
        is_resuming: is_turn_resuming(
            previous_user.as_deref(),
            previous.turn_key.as_deref(),
            current_turn,
        ),
        is_pausing: is_turn_pausing(
            previous_user.as_deref(),
            previous.turn_key.as_deref(),
            current_turn,
            next_turn,
        ),
        current_turn_ends_at: snapshot.current_turn_ends_at,
        next_turn_ends_at: snapshot.next_turn_ends_at,
    };
    let mut new = StoredRoster {
        current_user_id: snapshot
            .current_user_id
            .as_deref()
            .and_then(|id| Uuid::parse_str(id).ok()),
        handoff_at: snapshot.roster_handoff_at,
        next_user_id: snapshot
            .next_user_id
            .as_deref()
            .and_then(|id| Uuid::parse_str(id).ok()),
        next_handoff_at: snapshot.roster_next_handoff_at,
        start_at: snapshot.roster_start_at,
        next_start_at: snapshot.roster_next_start_at,
        turn_key: roster_turn_key(previous.turn_key.as_deref(), current_turn, next_turn),
        off_hours_until: snapshot.roster_off_hours_until,
    };
    if previous.is_same(&new) {
        return Ok(RosterRefresh::Unchanged);
    }
    tell_schedule_handoff(deps, schedule_id, &previous, &new, &turn, now).await?;
    if let Err(error) =
        keep_time_of_schedule(deps.pool, schedule_id, new.current_user_id, now).await
    {
        tracing::error!(%schedule_id, %error, "Could not keep the on-call time of a schedule's people; it is tried again on the next run");
        new.handoff_at = Some(now);
    }
    store_roster(deps.pool, schedule_id, &previous, &new).await?;
    if previous.current_user_id != new.current_user_id {
        groups_follow_the_roster(deps, schedule_id).await;
    }
    Ok(RosterRefresh::Changed)
}

/// Refreshes the persisted roster columns of `schedule_id` using its current single-attached
/// policy context (so policy-scoped overrides apply immediately after attaching or detaching a
/// schedule on an escalation rule) and bumps `shiftConfigVersion` (`A4-T2-08`).
///
/// Used as a standalone fallback when no [`ScheduleChangeTeller`] is wired; when a teller is
/// wired, [`ScheduleChangeTeller::tell`] runs the full hand-off + reminder propagation path.
pub(crate) async fn refresh_schedule_roster_and_bump_shift_config(
    pool: &PgPool,
    oncall_store: &dyn OnCallStore,
    schedule_id: Uuid,
    now: DateTime<Utc>,
) -> Result<(), DomainError> {
    if let Some(schedule) = oncall_store.get_schedule(&schedule_id.to_string()).await? {
        if let Some(previous) = read_stored_roster(pool, schedule_id).await? {
            let policy_id = single_attached_policy_id(pool, schedule_id)
                .await?
                .map(|id| id.to_string());
            let layers = schedule_layer_inputs(oncall_store, &schedule).await?;
            let overrides: Vec<UserOverrideRecord> = oncall_store
                .list_overrides(&schedule.project_id)
                .await?
                .into_iter()
                .map(|o| o.record)
                .collect();
            let snapshot = ScheduleResolution::roster_snapshot(
                &layers,
                &overrides,
                policy_id.as_deref(),
                schedule.covers_only_active_hours,
                now,
            );
            let new = StoredRoster {
                current_user_id: snapshot
                    .current_user_id
                    .as_deref()
                    .and_then(|id| Uuid::parse_str(id).ok()),
                handoff_at: snapshot.roster_handoff_at,
                next_user_id: snapshot
                    .next_user_id
                    .as_deref()
                    .and_then(|id| Uuid::parse_str(id).ok()),
                next_handoff_at: snapshot.roster_next_handoff_at,
                start_at: snapshot.roster_start_at,
                next_start_at: snapshot.roster_next_start_at,
                turn_key: roster_turn_key(
                    previous.turn_key.as_deref(),
                    snapshot.roster_turn_key.as_deref(),
                    snapshot.next_turn_key.as_deref(),
                ),
                off_hours_until: snapshot.roster_off_hours_until,
            };
            if !previous.is_same(&new) {
                store_roster(pool, schedule_id, &previous, &new).await?;
            }
        }
    }
    sqlx::query(
        r#"UPDATE "OnCallDutyPolicySchedule"
           SET "shiftConfigVersion" = COALESCE("shiftConfigVersion", 0) + 1,
               "updatedAt" = NOW()
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(schedule_id)
    .execute(pool)
    .await
    .map_err(db_err)?;
    Ok(())
}

/// Somebody else is on call in `schedule_id`, whose new roster is saved: the Slack user groups
/// and Microsoft Teams tags that follow the schedule take them (Node's
/// `requestSyncForSchedules`). With the server's engine they are looked at now, in the
/// background, so neither the refresh nor its lock waits for the workspace, as in Node; without
/// one they are due at their own job's next round. Never fails: a group that could not be
/// looked at is looked at again by that job.
async fn groups_follow_the_roster(deps: &HandoffDeps<'_>, schedule_id: Uuid) {
    let Some(engine) = deps.user_groups else {
        request_sync_for_schedules(deps.pool, &[schedule_id]).await;
        return;
    };
    let engine = Arc::clone(engine);
    ou_runtime::requests::spawn(async move {
        let groups = groups_following_schedules(engine.pool(), &[schedule_id]).await;
        if !groups.is_empty() {
            engine
                .request_sync(&groups, &mut SyncCache::default())
                .await;
        }
    });
}

/// How many schedules one read of [`run_refresh_handoff_time`] takes (Node's `BATCH_SIZE`).
const HANDOFF_BATCH_SIZE: i64 = 500;

/// Schedules whose hand-off is due (Node's first predicate).
const DUE_HANDOFF: &str = r#"SELECT "_id" FROM "OnCallDutyPolicySchedule"
   WHERE "deletedAt" IS NULL AND "rosterHandoffAt" <= $1
     AND ($2::uuid IS NULL OR "_id" > $2)
   ORDER BY "_id" ASC LIMIT $3"#;

/// Schedules with nobody on call whose next shift is due (Node's second predicate).
const DUE_NEXT_START: &str = r#"SELECT "_id" FROM "OnCallDutyPolicySchedule"
   WHERE "deletedAt" IS NULL AND "rosterNextStartAt" <= $1 AND "rosterHandoffAt" IS NULL
     AND ($2::uuid IS NULL OR "_id" > $2)
   ORDER BY "_id" ASC LIMIT $3"#;

/// Schedules with no roster at all - except one whose layer change waits on
/// `rosterRefreshDueAt`, which `TellLayerChanges` tells (Node's third predicate).
const NO_ROSTER: &str = r#"SELECT "_id" FROM "OnCallDutyPolicySchedule"
   WHERE "deletedAt" IS NULL AND "currentUserIdOnRoster" IS NULL
     AND "rosterHandoffAt" IS NULL AND "rosterNextStartAt" IS NULL
     AND "rosterRefreshDueAt" IS NULL
     AND ($1::uuid IS NULL OR "_id" > $1)
   ORDER BY "_id" ASC LIMIT $2"#;

/// Schedules that cover only their layers' active hours, with nobody on call and no off hours that
/// go on: their on-call hours may have begun with nobody there, or have ended since
/// ([`refresh_after_on_call_hours`]). Node's job looked at them at their next shift only, so a
/// schedule with nobody left went on as it was through every evening and morning until then.
const NOBODY_IN_ON_CALL_HOURS: &str = r#"SELECT "_id" FROM "OnCallDutyPolicySchedule"
   WHERE "deletedAt" IS NULL AND "coversOnlyActiveHours" AND "currentUserIdOnRoster" IS NULL
     AND ("rosterOffHoursUntil" IS NULL OR "rosterOffHoursUntil" <= $1)
     AND "rosterRefreshDueAt" IS NULL
     AND ($2::uuid IS NULL OR "_id" > $2)
   ORDER BY "_id" ASC LIMIT $3"#;

/// Refreshes the roster of a schedule with nobody on call once its on-call hours have begun or
/// ended since it was stored: what nobody on call is, off hours or a gap, is then another thing. It
/// is left as it is until then, not stored anew with every run.
async fn refresh_after_on_call_hours(
    deps: &HandoffDeps<'_>,
    schedule_id: Uuid,
    now: DateTime<Utc>,
) -> Result<RosterRefresh, DomainError> {
    let Some(schedule) = deps
        .oncall_store
        .get_schedule(&schedule_id.to_string())
        .await?
    else {
        return Ok(RosterRefresh::Missing);
    };
    let layers = schedule_layer_inputs(deps.oncall_store, &schedule).await?;
    let off_hours_until = off_hours_until(schedule.covers_only_active_hours, &layers, now);
    if off_hours_until == schedule.roster_off_hours_until {
        return Ok(RosterRefresh::Unchanged);
    }
    refresh_one_schedule_roster(deps, schedule_id, now).await
}

/// Runs `OnCallDutySchedule:RefreshHandoffTime` (Node's job of that name): every schedule
/// whose hand-off is due, whose next shift is due with nobody on call, that has no roster yet, or
/// whose on-call hours begin or end with nobody on call, read in bounded batches by id so a large
/// install neither reads them all at once nor misses those past a limit, each refreshed once a run
/// ([`refresh_one_schedule_roster`]). Returns how many it looked at.
pub async fn run_refresh_handoff_time(
    deps: &HandoffDeps<'_>,
    now: DateTime<Utc>,
    has_passed: &(dyn Fn() -> bool + Send + Sync),
) -> Result<u64, DomainError> {
    let mut seen: HashSet<Uuid> = HashSet::new();
    let mut processed = 0u64;
    for predicate in [
        DUE_HANDOFF,
        DUE_NEXT_START,
        NO_ROSTER,
        NOBODY_IN_ON_CALL_HOURS,
    ] {
        if has_passed() {
            break;
        }
        let mut after: Option<Uuid> = None;
        while !has_passed() {
            let batch: Vec<Uuid> = if predicate == NO_ROSTER {
                sqlx::query_scalar(predicate)
                    .bind(after)
                    .bind(HANDOFF_BATCH_SIZE)
                    .fetch_all(deps.pool)
                    .await
            } else {
                sqlx::query_scalar(predicate)
                    .bind(now)
                    .bind(after)
                    .bind(HANDOFF_BATCH_SIZE)
                    .fetch_all(deps.pool)
                    .await
            }
            .map_err(db_err)?;
            for schedule_id in &batch {
                if has_passed() {
                    break;
                }
                if !seen.insert(*schedule_id) {
                    continue;
                }
                processed = processed.saturating_add(1);
                let refreshed = if predicate == NOBODY_IN_ON_CALL_HOURS {
                    refresh_after_on_call_hours(deps, *schedule_id, now).await
                } else {
                    refresh_one_schedule_roster(deps, *schedule_id, now).await
                };
                if let Err(err) = refreshed {
                    tracing::error!(
                        schedule_id = %schedule_id,
                        error = %err,
                        "Error refreshing current user and handoff time for schedule"
                    );
                    one_failed("on-call schedules", &err);
                }
            }
            if i64::try_from(batch.len()).unwrap_or(i64::MAX) < HANDOFF_BATCH_SIZE {
                break;
            }
            after = batch.last().copied();
        }
    }
    Ok(processed)
}

/// What tells a change of a schedule's layers at once, where it is saved
/// (`ScheduleLayersSave`): the database, how people are told through their notification
/// settings, and the locks that keep two refreshes of one schedule apart. The server gives
/// it to the API; without it a save is held for `TellLayerChanges`.
///
/// With it goes what asks the people who approve public notes
/// ([`public_note_asks`](Self::public_note_asks)): it tells them through the same settings and
/// channels, from the same hooks.
pub struct ScheduleChangeTeller {
    pool: PgPool,
    notifications: UserNotificationService,
    locks: Semaphore,
    channels: PolicyChannels,
    user_groups: Option<Arc<WorkspaceUserGroupSync>>,
    public_notes: PublicNoteAsks,
}

impl std::fmt::Debug for ScheduleChangeTeller {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScheduleChangeTeller")
            .field("user_groups", &self.user_groups.is_some())
            .finish_non_exhaustive()
    }
}

impl ScheduleChangeTeller {
    /// A teller writing to `pool`, telling people through `notifications` and the policies'
    /// feeds and channels through `channels`, locking with `locks`.
    pub fn new(
        pool: PgPool,
        notifications: UserNotificationService,
        locks: Semaphore,
        channels: PolicyChannels,
    ) -> Self {
        let posts = WorkspaceBotPosts::new(pool.clone(), Arc::clone(&channels.service));
        let public_notes =
            PublicNoteAsks::new(pool.clone(), notifications.clone(), &channels, posts);
        Self {
            pool,
            notifications,
            locks,
            channels,
            user_groups: None,
            public_notes,
        }
    }

    /// The same, replacing the messages that asked people to approve a public note through
    /// `posts`.
    #[must_use]
    pub fn with_bot_posts(mut self, posts: WorkspaceBotPosts) -> Self {
        self.public_notes = PublicNoteAsks::new(
            self.pool.clone(),
            self.notifications.clone(),
            &self.channels,
            posts,
        );
        self
    }

    /// The same, putting whoever comes on call in the Slack user groups and Microsoft Teams
    /// tags that follow the schedule at once, through `user_groups` (the server's engine);
    /// without it they are left due for their own job's next round.
    #[must_use]
    pub fn with_user_groups(mut self, user_groups: Arc<WorkspaceUserGroupSync>) -> Self {
        self.user_groups = Some(user_groups);
        self
    }

    /// Tells the change of `schedule_id`'s layers once (Node's `ScheduleLayersSave`, steps 6):
    /// who is on call is worked out and its people told as a hand-off tells them
    /// ([`refresh_one_schedule_roster`], best-effort), then the schedule's shift version moves
    /// on and its reminders look again at its people and at `user_ids`, the people the change
    /// names ([`propagate_shift_config_change`]).
    pub async fn tell(
        &self,
        oncall_store: &dyn OnCallStore,
        server: &ServerUrl,
        project_id: Uuid,
        schedule_id: Uuid,
        user_ids: &[Uuid],
        now: DateTime<Utc>,
    ) {
        let handoff = HandoffDeps {
            pool: &self.pool,
            oncall_store,
            notifications: &self.notifications,
            public_base_url: server.as_str(),
            locks: &self.locks,
            channels: &self.channels,
            user_groups: self.user_groups.as_ref(),
        };
        tell_layer_change(&handoff, Some(project_id), schedule_id, user_ids, now).await;
    }

    /// What asks the people who approve public notes.
    pub fn public_note_asks(&self) -> &PublicNoteAsks {
        &self.public_notes
    }

    /// The policies' feeds and channels it tells.
    pub fn channels(&self) -> &PolicyChannels {
        &self.channels
    }

    /// The channels it reaches people on: the server's own.
    pub(crate) fn dispatcher(&self) -> &ChannelDispatcher {
        self.notifications.dispatcher()
    }

    /// Works out again who is on call in each of `schedule_ids`, and tells whoever comes or goes.
    /// Never fails: what goes wrong is logged, and done by the next run of
    /// [`run_refresh_handoff_time`].
    pub(crate) async fn refresh_rosters(
        &self,
        oncall_store: &dyn OnCallStore,
        server: &ServerUrl,
        schedule_ids: &[Uuid],
        now: DateTime<Utc>,
    ) {
        let handoff = HandoffDeps {
            pool: &self.pool,
            oncall_store,
            notifications: &self.notifications,
            public_base_url: server.as_str(),
            locks: &self.locks,
            channels: &self.channels,
            user_groups: self.user_groups.as_ref(),
        };
        for schedule_id in schedule_ids {
            refresh_changed_schedule(&handoff, *schedule_id, now).await;
        }
    }

    /// Tells a write of user overrides once it is saved (Node's
    /// `refreshRostersForOverrideUser` and `propagateShiftChangeForOverrides`): the roster of
    /// every schedule somebody overridden is in is worked out again and its people told, then
    /// those schedules' shift version moves on and the reminders look again at their people and
    /// at everyone the overrides name. Never fails: what goes wrong is logged, and a roster is
    /// worked out by the next run of [`run_refresh_handoff_time`].
    pub async fn tell_overrides(
        &self,
        oncall_store: &dyn OnCallStore,
        server: &ServerUrl,
        project_id: Uuid,
        people: &OverriddenPeople,
        now: DateTime<Utc>,
    ) {
        let schedules: Vec<Uuid> = match sqlx::query_scalar(
            r#"SELECT DISTINCT "onCallDutyPolicyScheduleId" FROM "OnCallDutyPolicyScheduleLayerUser"
               WHERE "projectId" = $1 AND "userId" = ANY($2) AND "deletedAt" IS NULL
                 AND "onCallDutyPolicyScheduleId" IS NOT NULL"#,
        )
        .bind(project_id)
        .bind(&people.overridden)
        .fetch_all(&self.pool)
        .await
        {
            Ok(schedules) => schedules,
            Err(err) => {
                tracing::error!(%project_id, error = %err, "Could not read the schedules a user override changes; the next run of the job that hands schedules over works them out");
                leave_due(
                    &self.pool,
                    Some(project_id),
                    OF_PEOPLE,
                    &people.overridden,
                    now,
                )
                .await;
                Vec::new()
            }
        };
        self.refresh_rosters(oncall_store, server, &schedules, now)
            .await;
        let reminders = ShiftReminderDeps {
            pool: &self.pool,
            oncall_store,
            notifications: &self.notifications,
            public_base_url: server.as_str(),
            cache: None,
        };
        let everyone: Vec<Uuid> = people
            .overridden
            .iter()
            .chain(&people.covers)
            .copied()
            .collect();
        propagate_shift_config_change(&reminders, &schedules, Some(project_id), &everyone, now)
            .await;
    }
}

/// The people a write of user overrides names, as they were before it and as they are after.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OverriddenPeople {
    /// Who is away.
    pub overridden: Vec<Uuid>,
    /// Who covers for them.
    pub covers: Vec<Uuid>,
}

/// Where the app puts its [`ScheduleChangeTeller`] once it is built: the hooks that tell
/// through it are registered before there is one.
#[derive(Debug, Clone, Default)]
pub struct ScheduleChangeTellerRelay(Arc<OnceLock<Arc<ScheduleChangeTeller>>>);

impl ScheduleChangeTellerRelay {
    /// Puts `teller` here; `false` when one was put here before, which stays.
    pub fn fill(&self, teller: Arc<ScheduleChangeTeller>) -> bool {
        self.0.set(teller).is_ok()
    }

    /// The teller, once there is one.
    pub fn get(&self) -> Option<&ScheduleChangeTeller> {
        self.0.get().map(Arc::as_ref)
    }
}

/// Works out who is on call in a schedule that was changed, and tells the people of it. When that
/// fails, the next run of [`run_refresh_handoff_time`] does it, and goes on until it is done.
async fn refresh_changed_schedule(deps: &HandoffDeps<'_>, schedule_id: Uuid, now: DateTime<Utc>) {
    if let Err(err) = refresh_one_schedule_roster(deps, schedule_id, now).await {
        tracing::error!(%schedule_id, error = %err, "Could not work out who is on call in a changed on-call schedule and tell them; the next run of the job that hands schedules over does it");
        leave_due(deps.pool, None, BY_ID, &[schedule_id], now).await;
    }
}

/// One change of a schedule's layers, told: its roster worked out and its people told (the feeds
/// and reminders hear of the change even when that fails), then its shift version and reminders
/// (`ScheduleLayerChanges.tell`, before its hold is let go).
pub async fn tell_layer_change(
    deps: &HandoffDeps<'_>,
    project_id: Option<Uuid>,
    schedule_id: Uuid,
    user_ids: &[Uuid],
    now: DateTime<Utc>,
) {
    refresh_changed_schedule(deps, schedule_id, now).await;
    let reminders = ShiftReminderDeps {
        pool: deps.pool,
        oncall_store: deps.oncall_store,
        notifications: deps.notifications,
        public_base_url: deps.public_base_url,
        cache: None,
    };
    let stats =
        propagate_shift_config_change(&reminders, &[schedule_id], project_id, user_ids, now).await;
    tracing::debug!(schedule_id = %schedule_id, ?stats, "Told the reminders of a change to an on-call schedule's layers");
}

/// At most how many waiting layer changes one run tells (Node's
/// `ScheduleLayerChanges.MAX_CHANGES_PER_RUN`).
const LAYER_CHANGES_PER_RUN: i64 = 100;

/// Runs `OnCallDutySchedule:TellLayerChanges` (Node's `ScheduleLayerChanges.tellDueChanges`):
/// each schedule whose layers were changed through the API and have been quiet since
/// (`rosterRefreshDueAt`), oldest first, has its change told once ([`tell_layer_change`]):
/// its roster worked out and its people told as a hand-off tells them, its shift version
/// moved on, and its reminders' catch-ups and reassigned notices sent. Its change is then let
/// go - unless its layers were written again meanwhile, which waits for its own quiet period. A
/// roster that could not be worked out is left to [`run_refresh_handoff_time`], and holds up no
/// other schedule.
pub async fn run_tell_layer_changes(
    deps: &HandoffDeps<'_>,
    now: DateTime<Utc>,
    has_passed: &(dyn Fn() -> bool + Send + Sync),
) -> Result<u64, DomainError> {
    if has_passed() {
        return Ok(0);
    }
    let due: Vec<(Uuid, Option<Uuid>, DateTime<Utc>)> = sqlx::query_as(
        r#"SELECT "_id", "projectId", "rosterRefreshDueAt"
           FROM "OnCallDutyPolicySchedule"
           WHERE "deletedAt" IS NULL
             AND "rosterRefreshDueAt" <= $1
           ORDER BY "rosterRefreshDueAt" ASC
           LIMIT $2"#,
    )
    .bind(now)
    .bind(LAYER_CHANGES_PER_RUN)
    .fetch_all(deps.pool)
    .await
    .map_err(db_err)?;

    let mut told = 0u64;
    for (schedule_id, project_id, due_at) in due {
        if has_passed() {
            break;
        }
        tell_layer_change(deps, project_id, schedule_id, &[], now).await;
        // Let go only of the change as read: a write since has moved it.
        sqlx::query(
            r#"UPDATE "OnCallDutyPolicySchedule" SET "rosterRefreshDueAt" = NULL
               WHERE "_id" = $1 AND "rosterRefreshDueAt" = $2"#,
        )
        .bind(schedule_id)
        .bind(due_at)
        .execute(deps.pool)
        .await
        .map_err(db_err)?;
        told = told.saturating_add(1);
    }
    Ok(told)
}

fn db_err(err: sqlx::Error) -> DomainError {
    tracing::error!(error = %err, "schedule_roster job database error");
    DomainError::ServiceUnavailable(
        "Your request could not be completed right now. Please try again in a few minutes."
            .to_string(),
    )
}
