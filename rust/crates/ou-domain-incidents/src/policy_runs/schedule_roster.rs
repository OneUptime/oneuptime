//! Production executors for schedule roster refresh and layer-change announcements (the
//! notification-rule severity backfill is in `severity_rule_backfill`, the weekly readiness
//! digest in `crate::readiness::digest`)
//! (`#14414` Finding 7, `#14417` Finding 1, `#14397` Finding 4).

use crate::escalation::schedule_layer_inputs;
use crate::policy_runs::chat_people::PolicyChannels;
use crate::policy_runs::on_call_time::keep_time_of_schedule;
use crate::policy_runs::policy_rosters::{Rosters, StoredRoster};
use crate::policy_runs::schedule_handoff::{
    read_handoff_policies, tell_schedule_handoff, HandoffDeps, HandoffTurn, PolicyHandoff,
    ServerUrl,
};
use crate::policy_runs::shift_reminders::{propagate_shift_config_change, ShiftReminderDeps};
use crate::policy_runs::without_cover::{self, WithoutCover};
use crate::public_note_approvals::PublicNoteAsks;
use crate::schedule_math::{
    is_turn_pausing, is_turn_resuming, off_hours_until, roster_turn_key, OverrideContext,
    ScheduleResolution, ScheduleRosterSnapshot, UserOverrideRecord,
};
use crate::state::{DomainError, OnCallStore, StoredUserOverride};
use chrono::{DateTime, Utc};
use ou_cache::redis_semaphore::{LockRequest, Semaphore};
use ou_model_hooks::schedules_due::{leave_due, BY_ID, OF_PEOPLE};
use ou_notifications::workspace_bot_posts::WorkspaceBotPosts;
use ou_notifications::workspace_user_groups::{
    groups_following_schedules, request_sync_for_schedules, SyncCache, WorkspaceUserGroupSync,
};
use ou_runtime::job_failures::one_failed;
use ou_workers::user_notifications::{ChannelDispatcher, UserNotificationService};
use sqlx::PgPool;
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
    /// Its people were told of the new roster, or why whoever is on call was not covered, and that
    /// was stored.
    Changed,
}

/// Works out who is on call in `schedule_id` now and next, and when, and tells the people of
/// a change before it stores it (Node's
/// `OnCallDutyPolicyScheduleService.refreshCurrentUserIdAndHandoffTimeInSchedule`):
///
/// - it is worked out for the schedule and for each policy that pages it, with that policy's own
///   overrides, as its pages are ([`work_out`]);
/// - the turn of active hours a roster is in is kept between the turn's windows, so a person is
///   told once for a turn, not at each of its windows;
/// - the same rosters are nobody's news, and are not written again, unless somebody was to cover
///   for whoever is on call from now on, and cannot be paged ([`without_cover`]);
/// - a changed one tells its people through their notification settings, once for each
///   policy that it is another one for ([`tell_schedule_handoff`]); only then is it stored, so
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

/// Who is on call in one schedule, as it was kept and as it is now.
struct WorkedOut {
    previous: Rosters,
    new: Rosters,
    /// What that is to each policy that pages whoever is on call.
    handoffs: Vec<PolicyHandoff>,
}

/// Works out who is on call in `schedule_id` at `now`, and who is next; none when the schedule is
/// gone. A schedule follows its own overrides and those of the whole project, and, when exactly one
/// policy in service pages it, that policy's own too, as its pages do. With several, each policy
/// that has overrides of its own is worked out by itself.
async fn work_out(
    pool: &PgPool,
    oncall_store: &dyn OnCallStore,
    schedule_id: Uuid,
    now: DateTime<Utc>,
) -> Result<Option<WorkedOut>, DomainError> {
    let Some(schedule) = oncall_store.get_schedule(&schedule_id.to_string()).await? else {
        return Ok(None);
    };
    let Some(previous) = Rosters::read(pool, schedule_id).await.map_err(db_err)? else {
        return Ok(None);
    };
    let policies = read_handoff_policies(pool, schedule_id)
        .await
        .map_err(db_err)?;
    let layers = schedule_layer_inputs(oncall_store, &schedule).await?;
    let stored: Vec<StoredUserOverride> = oncall_store.list_overrides(&schedule.project_id).await?;
    let overrides: Vec<UserOverrideRecord> =
        stored.iter().map(|entry| entry.record.clone()).collect();
    let context = OverrideContext::in_schedule(&schedule.id);
    let snapshot = |policy: Option<&str>| {
        ScheduleResolution::roster_snapshot(
            &layers,
            &overrides,
            context.for_policy(policy),
            schedule.covers_only_active_hours,
            now,
        )
    };
    let only = match policies.as_slice() {
        [only] => Some(only.policy_id.to_string()),
        _ => None,
    };
    let in_schedule = snapshot(only.as_deref());
    let mut handoffs = Vec::with_capacity(policies.len());
    for policy in policies {
        let id = policy.policy_id.to_string();
        let has_own = overrides.iter().any(|entry| {
            entry.policy_id().is_some() && entry.applies_in(OverrideContext::of_policy(Some(&id)))
        });
        let own = (has_own && only.is_none()).then(|| snapshot(Some(&id)));
        let previous = previous.of(policy.policy_id).clone();
        let (new, turn) = roster_after(&previous, own.as_ref().unwrap_or(&in_schedule));
        let without_cover = WithoutCover::of(&stored, context.for_policy(Some(&id)), &new, now);
        handoffs.push(PolicyHandoff {
            policy,
            previous,
            new,
            turn,
            without_cover,
        });
    }
    let without_cover = handoffs
        .iter_mut()
        .filter_map(|handoff| handoff.without_cover.as_mut());
    without_cover::read_told(pool, schedule_id, without_cover.collect())
        .await
        .map_err(db_err)?;
    let (of_schedule, _) = roster_after(previous.of_schedule(), &in_schedule);
    let of_policies = handoffs
        .iter()
        .map(|handoff| (handoff.policy.policy_id, handoff.new.clone()));
    let new = Rosters::new(of_schedule, of_policies);
    Ok(Some(WorkedOut {
        previous,
        new,
        handoffs,
    }))
}

/// The roster that `snapshot` is after `previous`, and the turn of active hours it moved in.
fn roster_after(
    previous: &StoredRoster,
    snapshot: &ScheduleRosterSnapshot,
) -> (StoredRoster, HandoffTurn) {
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
    let person = |id: &Option<String>| id.as_deref().and_then(|id| Uuid::parse_str(id).ok());
    let roster = StoredRoster {
        current_user_id: person(&snapshot.current_user_id),
        handoff_at: snapshot.roster_handoff_at,
        next_user_id: person(&snapshot.next_user_id),
        next_handoff_at: snapshot.roster_next_handoff_at,
        start_at: snapshot.roster_start_at,
        next_start_at: snapshot.roster_next_start_at,
        turn_key: roster_turn_key(previous.turn_key.as_deref(), current_turn, next_turn),
        off_hours_until: snapshot.roster_off_hours_until,
    };
    (roster, turn)
}

async fn refresh_locked_schedule_roster(
    deps: &HandoffDeps<'_>,
    schedule_id: Uuid,
    now: DateTime<Utc>,
) -> Result<RosterRefresh, DomainError> {
    let worked_out = work_out(deps.pool, deps.oncall_store, schedule_id, now).await?;
    let Some(WorkedOut {
        previous,
        mut new,
        handoffs,
    }) = worked_out
    else {
        return Ok(RosterRefresh::Missing);
    };
    let untold: Vec<&String> = handoffs
        .iter()
        .filter_map(|handoff| handoff.without_cover.as_ref())
        .flat_map(|without| &without.untold)
        .collect();
    if previous.is_same(&new) && untold.is_empty() {
        return Ok(RosterRefresh::Unchanged);
    }
    tell_schedule_handoff(deps, schedule_id, &handoffs, now).await?;
    without_cover::note_told(deps.pool, schedule_id, &untold)
        .await
        .map_err(db_err)?;
    let on_call: Vec<(Uuid, Uuid)> = handoffs
        .iter()
        .filter_map(|handoff| Some((handoff.policy.policy_id, handoff.new.current_user_id?)))
        .collect();
    if let Err(error) = keep_time_of_schedule(deps.pool, schedule_id, &on_call, now).await {
        tracing::error!(%schedule_id, %error, "Could not keep the on-call time of a schedule's people; it is tried again on the next run");
        new.leave_due(now);
    }
    new.store(deps.pool, schedule_id, &previous)
        .await
        .map_err(db_err)?;
    let on_call_before = previous.of_schedule().current_user_id;
    if on_call_before != new.of_schedule().current_user_id {
        groups_follow_the_roster(deps, schedule_id).await;
    }
    Ok(RosterRefresh::Changed)
}

/// Stores who is on call in `schedule_id` now, for the schedule and for each policy that pages it
/// ([`work_out`]), keeps their on-call time ([`keep_time_of_schedule`]), tells nobody, and bumps
/// `shiftConfigVersion` (`A4-T2-08`).
///
/// Used as a standalone fallback when no [`ScheduleChangeTeller`] is wired; when a teller is
/// wired, [`ScheduleChangeTeller::tell`] runs the full hand-off + reminder propagation path.
pub(crate) async fn refresh_schedule_roster_and_bump_shift_config(
    pool: &PgPool,
    oncall_store: &dyn OnCallStore,
    schedule_id: Uuid,
    now: DateTime<Utc>,
) -> Result<(), DomainError> {
    let worked_out = work_out(pool, oncall_store, schedule_id, now).await?;
    if let Some(WorkedOut {
        previous,
        mut new,
        handoffs,
    }) = worked_out
    {
        if !previous.is_same(&new) {
            let on_call: Vec<(Uuid, Uuid)> = handoffs
                .iter()
                .filter_map(|handoff| {
                    Some((handoff.policy.policy_id, handoff.new.current_user_id?))
                })
                .collect();
            if let Err(error) = keep_time_of_schedule(pool, schedule_id, &on_call, now).await {
                tracing::error!(%schedule_id, %error, "Could not keep the on-call time of a schedule's people; it is tried again on the next run");
                new.leave_due(now);
            }
            new.store(pool, schedule_id, &previous)
                .await
                .map_err(db_err)?;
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

/// Schedules of which a policy has a roster of its own ([`Rosters`]) whose hand-off is due, or whose
/// next shift with nobody on call: an override of that policy begins or ends then.
const DUE_FOR_A_POLICY: &str = r#"SELECT DISTINCT own."schedule_id" FROM "ou_policy_rosters" own
   JOIN "OnCallDutyPolicySchedule" schedule
     ON schedule."_id" = own."schedule_id" AND schedule."deletedAt" IS NULL
   WHERE COALESCE(own."handoff_at", own."next_start_at") <= $1
     AND ($2::uuid IS NULL OR own."schedule_id" > $2)
   ORDER BY own."schedule_id" ASC LIMIT $3"#;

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
/// whose hand-off is due, whose next shift is due with nobody on call, for itself or for one of its
/// policies, that has no roster yet, whose on-call hours begin or end with nobody on call, or where
/// somebody was to cover for whoever is on call and cannot be paged, read in bounded batches by id
/// so a large install neither reads them all at once nor misses those past a limit, each refreshed
/// once a run ([`refresh_one_schedule_roster`]). Returns how many it looked at.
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
        DUE_FOR_A_POLICY,
        NO_ROSTER,
        NOBODY_IN_ON_CALL_HOURS,
        without_cover::UNTOLD,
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
    #[cfg(any(test, feature = "testing"))]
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
        let handoff = self.handoff_deps(oncall_store, server);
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
        let handoff = self.handoff_deps(oncall_store, server);
        for schedule_id in schedule_ids {
            refresh_changed_schedule(&handoff, *schedule_id, now).await;
        }
    }

    /// Tells a write of user overrides once it is saved ([`tell_overrides`]).
    pub async fn tell_overrides(
        &self,
        oncall_store: &dyn OnCallStore,
        server: &ServerUrl,
        project_id: Uuid,
        people: &OverriddenPeople,
        now: DateTime<Utc>,
    ) {
        let handoff = self.handoff_deps(oncall_store, server);
        tell_overrides(&handoff, project_id, people, now).await;
    }

    fn handoff_deps<'a>(
        &'a self,
        oncall_store: &'a dyn OnCallStore,
        server: &'a ServerUrl,
    ) -> HandoffDeps<'a> {
        HandoffDeps {
            pool: &self.pool,
            oncall_store,
            notifications: &self.notifications,
            public_base_url: server.as_str(),
            locks: &self.locks,
            channels: &self.channels,
            user_groups: self.user_groups.as_ref(),
        }
    }
}

/// Tells of overrides that were written, or whose cover can be paged from now on (Node's
/// `refreshRostersForOverrideUser` and `propagateShiftChangeForOverrides`): the roster of every
/// schedule somebody overridden is in is worked out again and its people told, then those
/// schedules' shift version moves on and the reminders look again at their people and at everyone
/// the overrides name. Never fails: what goes wrong is logged, and a roster is worked out by the
/// next run of [`run_refresh_handoff_time`].
pub(super) async fn tell_overrides(
    deps: &HandoffDeps<'_>,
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
    .fetch_all(deps.pool)
    .await
    {
        Ok(schedules) => schedules,
        Err(err) => {
            tracing::error!(%project_id, error = %err, "Could not read the schedules a user override changes; the next run of the job that hands schedules over works them out");
            leave_due(
                deps.pool,
                Some(project_id),
                OF_PEOPLE,
                &people.overridden,
                now,
            )
            .await;
            Vec::new()
        }
    };
    for schedule_id in &schedules {
        refresh_changed_schedule(deps, *schedule_id, now).await;
    }
    let reminders = ShiftReminderDeps {
        pool: deps.pool,
        oncall_store: deps.oncall_store,
        notifications: deps.notifications,
        public_base_url: deps.public_base_url,
        cache: None,
    };
    let everyone: Vec<Uuid> = people
        .overridden
        .iter()
        .chain(&people.covers)
        .copied()
        .collect();
    propagate_shift_config_change(&reminders, &schedules, Some(project_id), &everyone, now).await;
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
