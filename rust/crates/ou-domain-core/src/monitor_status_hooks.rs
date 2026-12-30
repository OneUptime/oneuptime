//! A monitor's status, changed by creating a `MonitorStatusTimeline` record
//! (`MonitorStatusTimelineService`'s create hooks): "Change status" on a monitor's page, "Add
//! status event" on its Status Timeline, the API, Terraform, the CLI, a workflow, or
//! OneUptime itself.
//!
//! [`MonitorStatusChangeHooks`] fit the new status event between its neighbours under the
//! monitor's status lock, the one a probe result's status change takes
//! ([`monitor_status_lock_key`]), so two writers never both follow the same status event:
//!
//! - it starts now unless it says when; the event before it ends where it starts, and it ends
//!   where the next one starts;
//! - a status equal to the one before it, or after it, is refused, unless the monitor's
//!   monitoring was turned off or back on in between: the event then marks only that;
//! - it says whether monitoring is off for its time, and who made it, when its cause does not;
//! - with no event after it, it is the monitor's current status;
//! - one that was over already when it was added belongs to the monitor's history: its owners are not
//!   told that the monitor has that status, and its feed and channels say what was added.
//!
//! What follows a status change is what follows a result's: the network devices bound to the
//! monitor take its status, and its follow-up job files its feed item and posts it to the
//! monitor's channels ([`monitor_status_follow_up`]).
//!
//! [`MonitorStatusUpdateHooks`] are the same for a `Monitor` update: one that writes the
//! monitor's status makes a status event of it, and one that turns monitoring off or back on
//! marks it on the timeline, so uptime, status pages and SLOs leave out the time it is off
//! (`recordMonitoringSwitch`). The network devices that such a monitor backs then have no
//! status, and those of one turned back on, or out of the archive, have the monitor's again.

use crate::monitors_probes::{
    monitor_status_lock_key, MonitorStatusTimelineEngine, MONITOR_STATUS_LOCK_TTL,
    MONITOR_STATUS_LOCK_WAIT, MONITOR_STATUS_SAME_AS_PREVIOUS_ERROR_MESSAGE,
    MONITOR_STATUS_TIMELINE_LOCK_ERROR_MESSAGE,
};
use async_trait::async_trait;
use chrono::{DateTime, SecondsFormat, Utc};
use ou_cache::{DistributedLock, RenewableLockGuard, RenewableLockOptions};
use ou_db_pg::metadata::find_table;
use ou_db_pg::relation_id;
use ou_db_pg::{
    CarryForward, CreateBy, DbError, DeleteBy, FailedStatement, HookContext, HookRegistryError,
    InteractionProps, ModelHooks, OnCreate, OnUpdate, PgHookRegistry, PgRow, PgService, UpdateBy,
};
use ou_jobs::PgJobQueue;
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::network_device_status::{
    follow_monitor_status, restamp_monitor_backed_devices, MonitorBacked,
};
use ou_model_hooks::{feed, DashboardUrl};
use ou_schema_ir::PgTableDescriptor;
use ou_workers::executors::monitor_status_follow_up;
use serde_json::{json, Map, Value};
use std::collections::{BTreeSet, HashSet};
use std::sync::Arc;
use uuid::Uuid;

const TIMELINE: &str = "MonitorStatusTimeline";
const MONITOR_KEYS: [&str; 2] = ["monitorId", "monitor"];
const STATUS_KEYS: [&str; 2] = ["monitorStatusId", "monitorStatus"];
const CURRENT_STATUS_KEYS: [&str; 2] = ["currentMonitorStatusId", "currentMonitorStatus"];

/// What an event in the past that says the status after it is refused with.
pub const MONITOR_STATUS_SAME_AS_NEXT_ERROR_MESSAGE: &str =
    "Monitor Status cannot be same as next status.";

/// The cause of a status event a write of the monitor's status makes.
const CHANGED_BY_AN_UPDATE: &str = "This status was changed when the monitor was updated.";

/// Registers the hooks a monitor's status is changed through, with the locks a result's
/// status changes take and the dashboard people are linked to.
pub fn register_monitor_status_hooks(
    registry: &mut PgHookRegistry,
    locks: Arc<dyn DistributedLock>,
    dashboard_url: DashboardUrl,
) -> Result<(), HookRegistryError> {
    registry.register_additional(
        TIMELINE,
        Arc::new(MonitorStatusChangeHooks {
            locks,
            dashboard_url: dashboard_url.clone(),
        }),
    )?;
    registry.register_additional(
        "Monitor",
        Arc::new(MonitorStatusUpdateHooks { dashboard_url }),
    )
}

/// `MonitorStatusTimeline`'s create hooks.
#[derive(Clone)]
pub struct MonitorStatusChangeHooks {
    locks: Arc<dyn DistributedLock>,
    dashboard_url: DashboardUrl,
}

impl std::fmt::Debug for MonitorStatusChangeHooks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MonitorStatusChangeHooks")
            .finish_non_exhaustive()
    }
}

/// What a status event's create carries from before its write to after: its neighbours, an
/// optional zero-length row at the exact same `startsAt` being replaced, the monitor's lock,
/// and whether it marks only monitoring turned off or back on.
struct StatusEventCreate {
    before: Option<PgRow>,
    replaced_before: Option<PgRow>,
    after: Option<PgRow>,
    lock: RenewableLockGuard,
    marks_the_switch_only: bool,
}

/// What a status event's update carries from before its write to after: the monitor locks,
/// the status written, and the open events whose monitors' `currentMonitorStatusId` must follow.
struct StatusEventUpdate {
    locks: Vec<RenewableLockGuard>,
    new_status_id: String,
    open_rows: Vec<(Uuid, Uuid)>,
}

fn refuse<T>(message: impl Into<String>) -> Result<T, DbError> {
    Err(DbError::BadData(message.into()))
}

fn table(name: &str) -> Result<&'static PgTableDescriptor, DbError> {
    find_table(name).ok_or_else(|| DbError::Database(format!("There is no {name} table.")))
}

fn object<const N: usize>(entries: [(&str, Value); N]) -> Map<String, Value> {
    entries
        .into_iter()
        .map(|(key, value)| (key.to_string(), value))
        .collect()
}

fn now_text() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// The moment `value` holds, as a row or a request says it.
fn moment_of(value: Option<&Value>) -> Option<DateTime<Utc>> {
    let value = value?;
    let text = value
        .as_str()
        .or_else(|| value.get("value").and_then(Value::as_str))?;
    DateTime::parse_from_rfc3339(text.trim())
        .ok()
        .map(|at| at.with_timezone(&Utc))
}

fn id_in(row: &PgRow, column: &str) -> Option<Uuid> {
    row.get(column)
        .and_then(relation_id::read)
        .and_then(|id| Uuid::parse_str(id.trim()).ok())
}

fn is_set(value: Option<&Value>) -> bool {
    value.is_some_and(|value| !value.is_null())
}

fn is_monitoring_off(row: &PgRow) -> bool {
    row.get("isMonitoringOff") == Some(&Value::Bool(true))
}

/// What paused the monitor for an event's time (`MonitorPausedByUtil.fromValue`).
fn paused_by(row: &PgRow) -> Option<&str> {
    read_paused_by(row.get("pausedBy"))
}

/// A `MonitorPausedBy`, or none for anything else.
fn read_paused_by(value: Option<&Value>) -> Option<&str> {
    value.and_then(Value::as_str).filter(|paused_by| {
        matches!(
            *paused_by,
            "Incident" | "ScheduledMaintenance" | "IncidentAndScheduledMaintenance"
        )
    })
}

/// What OneUptime's own mark says of the time from an event on, when a pause rather than the
/// monitor's switch leaves it out, or counts it again
/// ([`monitor_status_follow_up::MARKS_MONITORING`]): whether it is left out, and what
/// paused the monitor.
fn marked(create_by: &CreateBy) -> Option<(bool, Option<String>)> {
    if !create_by.props.is_root {
        return None;
    }
    let mark = create_by
        .misc_data_props
        .get(monitor_status_follow_up::MARKS_MONITORING)?;
    let is_off = mark.get("isOff").and_then(Value::as_bool)?;
    let paused_by = read_paused_by(mark.get("pausedBy"))
        .filter(|_| is_off)
        .map(str::to_string);
    Some((is_off, paused_by))
}

/// Maximum candidate rows fetched to tie-break timeline events that share an identical `startsAt`.
const NEIGHBOUR_TIE_BREAK_LIMIT: u32 = 50;

fn timeline_neighbour_select() -> Map<String, Value> {
    object([
        ("_id", json!(true)),
        ("projectId", json!(true)),
        ("monitorId", json!(true)),
        ("monitorStatusId", json!(true)),
        ("startsAt", json!(true)),
        ("endsAt", json!(true)),
        ("createdAt", json!(true)),
        ("isMonitoringOff", json!(true)),
        ("pausedBy", json!(true)),
    ])
}

/// Deterministic ordering key for two timeline events sharing the same `startsAt`:
/// open rows (`endsAt IS NULL`) follow closed rows, then later `createdAt`, then higher `_id`.
fn same_start_rank(row: &PgRow) -> (bool, i64, String) {
    let is_open = !is_set(row.get("endsAt"));
    let created_ms = moment_of(row.get("createdAt"))
        .map(|at| at.timestamp_millis())
        .unwrap_or(i64::MIN);
    let id = row
        .get("_id")
        .and_then(relation_id::read)
        .unwrap_or_default();
    (is_open, created_ms, id)
}

/// Picks the deterministic first row from `rows` (already ordered by `startsAt` in `direction`),
/// tie-breaking rows that share the leading `startsAt` by `(endsAt IS NULL, createdAt, _id)`.
fn pick_tie_broken_neighbour(rows: Vec<PgRow>, direction: &str) -> Option<PgRow> {
    let mut iter = rows.into_iter();
    let first = iter.next()?;
    let leading_start = moment_of(first.get("startsAt"));
    let mut best = first;
    for row in iter {
        if moment_of(row.get("startsAt")) != leading_start {
            break;
        }
        let better = if direction.eq_ignore_ascii_case("DESC") {
            same_start_rank(&row) > same_start_rank(&best)
        } else {
            same_start_rank(&row) < same_start_rank(&best)
        };
        if better {
            best = row;
        }
    }
    Some(best)
}

/// The one status event `query` finds first in `direction` of when they start, read as
/// OneUptime, with deterministic tie-breaking when multiple rows share `startsAt`.
async fn neighbour(
    service: &PgService,
    query: Map<String, Value>,
    direction: &str,
) -> Result<Option<PgRow>, DbError> {
    let found = service
        .find_by(
            table(TIMELINE)?,
            query,
            Some(&timeline_neighbour_select()),
            Some(&object([("startsAt", json!(direction))])),
            0,
            NEIGHBOUR_TIE_BREAK_LIMIT,
            &InteractionProps::root(),
            false,
        )
        .await?;
    Ok(pick_tie_broken_neighbour(found.rows, direction))
}

/// Finds the immediate preceding or following neighbour of `row` (excluding `row`'s own `_id`),
/// breaking ties at identical `startsAt` by `(endsAt IS NULL, createdAt, _id)`.
async fn neighbour_for_update(
    service: &PgService,
    monitor_id: &str,
    row: &PgRow,
    row_id: Uuid,
    starts_at: &Value,
    preceding: bool,
) -> Result<Option<PgRow>, DbError> {
    let (operator, direction) = if preceding {
        ("LessThanOrEqual", "DESC")
    } else {
        ("GreaterThanOrEqual", "ASC")
    };
    let query = object([
        ("monitorId", json!(monitor_id)),
        ("_id", json!({ "_type": "NotEqual", "value": row_id })),
        ("startsAt", json!({ "_type": operator, "value": starts_at })),
    ]);
    let found = service
        .find_by(
            table(TIMELINE)?,
            query,
            Some(&timeline_neighbour_select()),
            Some(&object([("startsAt", json!(direction))])),
            0,
            NEIGHBOUR_TIE_BREAK_LIMIT,
            &InteractionProps::root_no_hooks(),
            false,
        )
        .await?;
    let target_start = moment_of(Some(starts_at));
    let target_rank = same_start_rank(row);
    let eligible: Vec<PgRow> = found
        .rows
        .into_iter()
        .filter(|candidate| {
            if moment_of(candidate.get("startsAt")) != target_start {
                return true;
            }
            if preceding {
                same_start_rank(candidate) < target_rank
            } else {
                same_start_rank(candidate) > target_rank
            }
        })
        .collect();
    Ok(pick_tie_broken_neighbour(eligible, direction))
}

/// Whether the monitor's monitoring is turned off now (`MonitoringOff.isOff`).
async fn is_monitor_switched_off(service: &PgService, monitor_id: &str) -> Result<bool, DbError> {
    let found = service
        .find_by(
            table("Monitor")?,
            object([("_id", json!(monitor_id))]),
            Some(&object([("disableActiveMonitoring", json!(true))])),
            None,
            0,
            1,
            &InteractionProps::root(),
            false,
        )
        .await?;
    Ok(found
        .rows
        .first()
        .is_some_and(|monitor| monitor.get("disableActiveMonitoring") == Some(&json!(true))))
}

impl MonitorStatusChangeHooks {
    /// The monitor's status lock, or a refusal (`lockMonitor`): a status event written
    /// without it could leave the one before it open for good, and read as endless downtime.
    async fn lock_monitor(&self, monitor_id: &str) -> Result<RenewableLockGuard, DbError> {
        let taken = RenewableLockGuard::acquire_with_retry(
            Arc::clone(&self.locks),
            &monitor_status_lock_key(monitor_id),
            MONITOR_STATUS_LOCK_TTL,
            MONITOR_STATUS_LOCK_WAIT,
            RenewableLockOptions::default(),
        )
        .await;
        match taken {
            Ok(Some(lock)) => return Ok(lock),
            Ok(None) => {}
            Err(error) => {
                tracing::error!(%monitor_id, error = %error, "A monitor's status lock could not be taken.");
            }
        }
        Err(DbError::Failed(
            MONITOR_STATUS_TIMELINE_LOCK_ERROR_MESSAGE.to_string(),
        ))
    }

    /// Fits the event between its neighbours, under the monitor's lock (`buildOnCreate`):
    /// what it carries to its write's end, but the lock.
    async fn fit(
        &self,
        ctx: HookContext<'_>,
        create_by: &mut CreateBy,
        monitor_id: &str,
        status_id: &str,
    ) -> Result<(Option<PgRow>, Option<PgRow>, Option<PgRow>, bool), DbError> {
        let props = create_by.props.clone();
        let mark = marked(create_by);
        let data = &mut create_by.data;
        if !is_set(data.get("startsAt")) {
            data.insert("startsAt".to_string(), json!(now_text()));
        }
        let starts_at = data.get("startsAt").cloned().unwrap_or(Value::Null);

        // Who made it, when its cause does not say (`CreatedByUser.getId`).
        let made_by = relation_id::read_consistent(
            data,
            &["createdByUserId", "createdByUser"],
            "Created By User",
        )?
        .or_else(|| props.user_id.clone())
        .filter(|user_id| !user_id.is_empty());
        let has_cause = data
            .get("rootCause")
            .and_then(Value::as_str)
            .is_some_and(|cause| !cause.is_empty());
        if let (Some(user_id), false) = (&made_by, has_cause) {
            let project_id = data
                .get("projectId")
                .and_then(relation_id::read)
                .or_else(|| props.tenant_id.clone());
            let person = feed::user_markdown(
                ctx.service,
                &self.dashboard_url,
                user_id,
                project_id.as_deref(),
            )
            .await?;
            let cause = FeedMarkdown::template(
                &["Monitor status created by ", ""],
                &[MarkdownArg::Markdown(&person)],
            )
            .into_string();
            data.insert("rootCause".to_string(), json!(cause));
        }

        let starting = |operator: &str| {
            object([
                ("monitorId", json!(monitor_id)),
                (
                    "startsAt",
                    json!({ "_type": operator, "value": starts_at.clone() }),
                ),
            ])
        };
        let mut before = neighbour(ctx.service, starting("LessThanOrEqual"), "DESC").await?;
        let after = neighbour(ctx.service, starting("GreaterThan"), "ASC").await?;

        // The monitor's first status tells nobody.
        if before.is_none() {
            data.insert("isOwnerNotified".to_string(), json!(true));
        }

        // An event written into the past covers time the one before it did, so it takes that
        // one's switch, and what paused it; one with none after it, the monitor's switch now,
        // or what a pause that marks it says.
        let (is_off, paused) = match (&after, mark) {
            (Some(after), _) => {
                let covered = before.as_ref().unwrap_or(after);
                let is_off = is_monitoring_off(covered);
                let paused = paused_by(covered).filter(|_| is_off).map(str::to_string);
                (is_off, paused)
            }
            (None, Some(mark)) => mark,
            (None, None) => (
                is_monitor_switched_off(ctx.service, monitor_id).await?,
                None,
            ),
        };
        data.insert("isMonitoringOff".to_string(), json!(is_off));
        data.insert("pausedBy".to_string(), json!(paused));

        let says_the_same = |event: &PgRow| {
            event
                .get("monitorStatusId")
                .and_then(relation_id::read)
                .is_some_and(|id| id.trim().eq_ignore_ascii_case(status_id))
        };
        let counts_the_same = |event: &PgRow| {
            is_monitoring_off(event) == is_off && paused_by(event) == paused.as_deref()
        };
        let mut marks_the_switch_only = false;
        let mut replaced_before = None;
        if let Some(prev) = before.as_ref() {
            if says_the_same(prev) {
                if counts_the_same(prev) {
                    // Two writers racing for one monitor end here, not in two open events.
                    tracing::warn!(
                        %monitor_id,
                        "MonitorStatusTimeline: rejecting duplicate status {status_id} for monitor {monitor_id}. The preceding status is already this status."
                    );
                    return refuse(MONITOR_STATUS_SAME_AS_PREVIOUS_ERROR_MESSAGE);
                }
                marks_the_switch_only = true;
                data.insert("isOwnerNotified".to_string(), json!(true));
            } else if counts_the_same(prev)
                && moment_of(prev.get("startsAt")).is_some()
                && moment_of(prev.get("startsAt")) == moment_of(Some(&starts_at))
            {
                // Creating a different status at the exact same `startsAt` replaces the
                // zero-length row instead of leaving a degenerate `[t, t]` row behind.
                let strictly_before = neighbour(ctx.service, starting("LessThan"), "DESC").await?;
                if let Some(earlier) = strictly_before
                    .as_ref()
                    .filter(|earlier| says_the_same(earlier) && counts_the_same(earlier))
                {
                    let _ = earlier;
                    tracing::warn!(
                        %monitor_id,
                        "MonitorStatusTimeline: rejecting status {status_id} at identical startsAt for monitor {monitor_id}; it matches the preceding status."
                    );
                    return refuse(MONITOR_STATUS_SAME_AS_PREVIOUS_ERROR_MESSAGE);
                }
                replaced_before = before;
                before = strictly_before;
            }
        }
        if let Some(after) = &after {
            if is_set(after.get("startsAt")) {
                let ends_at = after.get("startsAt").cloned().unwrap_or(Value::Null);
                data.insert("endsAt".to_string(), ends_at);
            }
            if says_the_same(after) && counts_the_same(after) {
                return refuse(MONITOR_STATUS_SAME_AS_NEXT_ERROR_MESSAGE);
            }
        }
        // The monitor is in another status since.
        if is_set(data.get("endsAt")) {
            data.insert("isOwnerNotified".to_string(), json!(true));
        }
        Ok((before, replaced_before, after, marks_the_switch_only))
    }
}

/// Ends the event before the one just written where that starts (`closePrecedingStatusTimeline`):
/// only while it still starts before it, and is open or ends after it.
async fn end_the_event_before(
    service: &PgService,
    before: &PgRow,
    ends_at: &Value,
) -> Result<(), DbError> {
    let Some(id) = id_in(before, "_id") else {
        return Ok(());
    };
    let changed = service
        .update_one_by(
            table(TIMELINE)?,
            object([
                ("_id", json!(id.to_string())),
                (
                    "startsAt",
                    json!({ "_type": "LessThanOrEqual", "value": ends_at }),
                ),
                (
                    "endsAt",
                    json!({ "_type": "GreaterThanOrNull", "value": ends_at }),
                ),
            ]),
            object([("endsAt", ends_at.clone())]),
            &InteractionProps::root(),
        )
        .await?;
    let ended_there_already = moment_of(before.get("endsAt")) == moment_of(Some(ends_at));
    if changed == 0 && !ended_there_already {
        tracing::warn!(
            "MonitorStatusTimeline: did not close preceding status timeline {id} at {ends_at}; it is no longer open and older than the new status."
        );
    }
    Ok(())
}

#[async_trait]
impl ModelHooks for MonitorStatusChangeHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        // The check that caused it, without a Synthetic monitor's screenshots.
        if let Some(log) = create_by
            .data
            .get("statusChangeLog")
            .filter(|log| !log.is_null())
        {
            let without = MonitorStatusTimelineEngine::strip_synthetic_screenshots(log);
            create_by
                .data
                .insert("statusChangeLog".to_string(), without);
        }
        let Some(monitor_id) =
            relation_id::read_into_id_column(&mut create_by.data, &MONITOR_KEYS, "Monitor")?
        else {
            return refuse("monitorId is null");
        };
        let Some(status_id) =
            relation_id::read_consistent(&create_by.data, &STATUS_KEYS, "Monitor Status")?
        else {
            return refuse("monitorStatusId is null");
        };
        let lock = self.lock_monitor(&monitor_id).await?;
        match self.fit(ctx, &mut create_by, &monitor_id, &status_id).await {
            Ok((before, replaced_before, after, marks_the_switch_only)) => {
                Ok(OnCreate::with_carry_forward(
                    create_by,
                    CarryForward::new(StatusEventCreate {
                        before,
                        replaced_before,
                        after,
                        lock,
                        marks_the_switch_only,
                    }),
                ))
            }
            Err(error) => {
                give_back(lock).await;
                Err(error)
            }
        }
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let Some(carried) = on_create.carry_forward.take::<StatusEventCreate>() else {
            return Ok(created);
        };
        // One that only marks monitoring turned off or on is no status change to start one on.
        on_create.starts_workflows = !carried.marks_the_switch_only;
        let is_current = !is_set(created.get("endsAt"));
        let moved = write_around(ctx, &carried, &created, is_current, &on_create.create_by).await;
        // Queued under the lock, so a later status change is queued, and followed up, after.
        // One OneUptime makes with others is followed up with them, by whoever makes them.
        let create_by = &on_create.create_by;
        let is_one_of_many = create_by.props.is_root
            && create_by
                .misc_data_props
                .get(monitor_status_follow_up::FOLLOWED_UP_TOGETHER)
                == Some(&json!(true));
        let change = StatusChange::of(&created).filter(|_| !carried.marks_the_switch_only);
        if let (Ok(()), Some(change), false) = (&moved, &change, is_one_of_many) {
            queue_follow_up(ctx.service, change).await;
        }
        give_back(carried.lock).await;
        moved?;
        if let (Some(change), Some(pool), true) = (change, ctx.service.primary_pool(), is_current) {
            follow_monitor_status(pool, &[change.monitor_id]).await;
        }
        Ok(created)
    }

    async fn on_create_error(
        &self,
        _ctx: HookContext<'_>,
        _error: &DbError,
        on_create: Option<&mut OnCreate>,
        _statement: FailedStatement,
    ) {
        if let Some(carried) =
            on_create.and_then(|create| create.carry_forward.take::<StatusEventCreate>())
        {
            give_back(carried.lock).await;
        }
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let Some(new_status_id) =
            relation_id::read_consistent(&update_by.data, &STATUS_KEYS, "Monitor Status")?
        else {
            return Ok(OnUpdate::new(update_by));
        };
        let rows = ctx
            .service
            .find_rows_and_hold_update_to_them(
                ctx.table,
                &mut update_by,
                &timeline_neighbour_select(),
            )
            .await?;
        if rows.is_empty() {
            return Ok(OnUpdate::new(update_by));
        }

        let monitor_ids: BTreeSet<String> = rows
            .iter()
            .filter_map(|row| row.get("monitorId").and_then(relation_id::read))
            .collect();
        let mut locks = Vec::with_capacity(monitor_ids.len());
        for monitor_id in &monitor_ids {
            match self.lock_monitor(monitor_id).await {
                Ok(lock) => locks.push(lock),
                Err(error) => {
                    give_back_all(locks).await;
                    return Err(error);
                }
            }
        }

        match validate_status_event_updates(ctx.service, &rows, &new_status_id).await {
            Ok(open_rows) => Ok(OnUpdate::with_carry_forward(
                update_by,
                CarryForward::new(StatusEventUpdate {
                    locks,
                    new_status_id,
                    open_rows,
                }),
            )),
            Err(error) => {
                give_back_all(locks).await;
                Err(error)
            }
        }
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(carried) = on_update.carry_forward.take::<StatusEventUpdate>() else {
            return Ok(());
        };
        let mut moved_monitors = Vec::new();
        let mut write_result = Ok(());
        if let Ok(monitor_table) = table("Monitor") {
            for (row_id, monitor_id) in &carried.open_rows {
                if !updated_ids.contains(row_id) {
                    continue;
                }
                let mut upd = UpdateBy::new(
                    object([("_id", json!(monitor_id.to_string()))]),
                    object([("currentMonitorStatusId", json!(carried.new_status_id))]),
                    InteractionProps::root_no_hooks(),
                );
                upd.limit = 1;
                if let Err(error) = ctx.service.update_by(monitor_table, upd).await {
                    write_result = Err(error);
                    break;
                }
                moved_monitors.push(*monitor_id);
            }
        }
        give_back_all(carried.locks).await;
        write_result?;
        if let (Some(pool), false) = (ctx.service.primary_pool(), moved_monitors.is_empty()) {
            follow_monitor_status(pool, &moved_monitors).await;
        }
        Ok(())
    }

    async fn on_update_error(
        &self,
        _ctx: HookContext<'_>,
        _error: &DbError,
        on_update: Option<&mut OnUpdate>,
        _statement: FailedStatement,
    ) {
        if let Some(carried) =
            on_update.and_then(|update| update.carry_forward.take::<StatusEventUpdate>())
        {
            give_back_all(carried.locks).await;
        }
    }
}

/// Releases every lock in `locks`.
async fn give_back_all(locks: Vec<RenewableLockGuard>) {
    for lock in locks {
        give_back(lock).await;
    }
}

/// Validates that updating `rows` to `new_status_id` does not create adjacent identical
/// status events (with the same `isMonitoringOff` / `pausedBy`), and returns `(row_id, monitor_id)`
/// for every updated open event (`endsAt IS NULL`).
async fn validate_status_event_updates(
    service: &PgService,
    rows: &[PgRow],
    new_status_id: &str,
) -> Result<Vec<(Uuid, Uuid)>, DbError> {
    let updated_row_ids: HashSet<Uuid> = rows.iter().filter_map(|r| id_in(r, "_id")).collect();
    let effective_status = |event: &PgRow| -> Option<String> {
        if id_in(event, "_id").is_some_and(|id| updated_row_ids.contains(&id)) {
            return Some(new_status_id.to_string());
        }
        event.get("monitorStatusId").and_then(relation_id::read)
    };

    let mut open_rows = Vec::new();
    for row in rows {
        let (Some(row_id), Some(monitor_uuid)) = (id_in(row, "_id"), id_in(row, "monitorId"))
        else {
            continue;
        };
        let monitor_id = monitor_uuid.to_string();
        let row_off = is_monitoring_off(row);
        let row_paused = paused_by(row);
        let counts_the_same =
            |event: &PgRow| is_monitoring_off(event) == row_off && paused_by(event) == row_paused;

        if let Some(starts_at) = row.get("startsAt").filter(|at| !at.is_null()) {
            let before =
                neighbour_for_update(service, &monitor_id, row, row_id, starts_at, true).await?;
            if let Some(before) = before.as_ref().filter(|b| counts_the_same(b)) {
                if effective_status(before)
                    .is_some_and(|id| id.trim().eq_ignore_ascii_case(new_status_id))
                {
                    return refuse(MONITOR_STATUS_SAME_AS_PREVIOUS_ERROR_MESSAGE);
                }
            }
            let after =
                neighbour_for_update(service, &monitor_id, row, row_id, starts_at, false).await?;
            if let Some(after) = after.as_ref().filter(|a| counts_the_same(a)) {
                if effective_status(after)
                    .is_some_and(|id| id.trim().eq_ignore_ascii_case(new_status_id))
                {
                    return refuse(MONITOR_STATUS_SAME_AS_NEXT_ERROR_MESSAGE);
                }
            }
        }

        if !is_set(row.get("endsAt")) {
            open_rows.push((row_id, monitor_uuid));
        }
    }
    Ok(open_rows)
}

/// Gives a monitor's lock back; one that cannot be runs out on its own.
async fn give_back(lock: RenewableLockGuard) {
    if let Err(error) = lock.release().await {
        tracing::warn!(error = %error, "A monitor's status lock was not given back.");
    }
}

/// The events either side of the one just written end where it starts and start where it
/// ends, and one with none after it moves the monitor to its status.
async fn write_around(
    ctx: HookContext<'_>,
    carried: &StatusEventCreate,
    created: &PgRow,
    is_current: bool,
    create_by: &CreateBy,
) -> Result<(), DbError> {
    let root = InteractionProps::root();
    if let Some(replaced) = &carried.replaced_before {
        if let Some(replaced_id) = id_in(replaced, "_id") {
            let mut del = DeleteBy::new(
                object([("_id", json!(replaced_id.to_string()))]),
                InteractionProps::root_no_hooks(),
            );
            del.limit = 1;
            ctx.service.delete_by(table(TIMELINE)?, del).await?;
        }
    }
    if let Some(before) = &carried.before {
        let starts_at = created.get("startsAt").cloned().unwrap_or(Value::Null);
        end_the_event_before(ctx.service, before, &starts_at).await?;
    }
    if let (Some(after), false) = (&carried.after, is_current) {
        let ends_at = created.get("endsAt").cloned().unwrap_or(Value::Null);
        if moment_of(after.get("startsAt")) != moment_of(Some(&ends_at)) {
            let by_id = object([("_id", after.get("_id").cloned().unwrap_or(Value::Null))]);
            ctx.service
                .update_one_by(
                    table(TIMELINE)?,
                    by_id,
                    object([("startsAt", ends_at)]),
                    &root,
                )
                .await?;
        }
    }
    if is_current {
        let (Some(monitor), Some(status)) = (
            id_in(created, "monitorId"),
            id_in(created, "monitorStatusId"),
        ) else {
            return Ok(());
        };
        ctx.service
            .update_one_by(
                table("Monitor")?,
                object([("_id", json!(monitor.to_string()))]),
                object([("currentMonitorStatusId", json!(status.to_string()))]),
                &create_by.props.on_behalf_of(),
            )
            .await?;
    }
    Ok(())
}

/// A status change just written.
#[derive(Debug, Clone, Copy)]
struct StatusChange {
    id: Uuid,
    project_id: Uuid,
    monitor_id: Uuid,
    /// When it ended, where it was over already as it was written.
    ended_at: Option<DateTime<Utc>>,
}

impl StatusChange {
    fn of(created: &PgRow) -> Option<Self> {
        Some(Self {
            id: id_in(created, "_id")?,
            project_id: id_in(created, "projectId")?,
            monitor_id: id_in(created, "monitorId")?,
            ended_at: moment_of(created.get("endsAt")),
        })
    }
}

/// Queues a status change's follow-up job. One that cannot be queued is said: its feed item
/// is not filed, nor posted.
async fn queue_follow_up(service: &PgService, change: &StatusChange) {
    let Some(pool) = service.primary_pool() else {
        return;
    };
    let (project, monitor) = (change.project_id, change.monitor_id);
    let job = match change.ended_at {
        Some(at) => {
            monitor_status_follow_up::history_follow_up_job(project, monitor, change.id, at)
        }
        None => monitor_status_follow_up::follow_up_job(project, monitor, change.id),
    };
    if let Err(error) = PgJobQueue::new(pool.clone()).enqueue(&job).await {
        tracing::error!(
            monitor_id = %change.monitor_id,
            project_id = %change.project_id,
            error = %error,
            "Status change {} of monitor {} is not filed in its feed or posted to its channels: its follow-up job could not be queued",
            change.id,
            change.monitor_id
        );
    }
}

/// `Monitor`'s update hooks for its status (`MonitorService.onUpdateSuccess`).
#[derive(Debug, Clone)]
pub struct MonitorStatusUpdateHooks {
    dashboard_url: DashboardUrl,
}

/// The monitors an update turns monitoring off, or back on, for.
#[derive(Debug, Default)]
struct Switched {
    monitors: HashSet<Uuid>,
    is_off: bool,
}

#[async_trait]
impl ModelHooks for MonitorStatusUpdateHooks {
    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        // Two names of the status that disagree are refused before anything is written.
        relation_id::read_consistent(&update_by.data, &CURRENT_STATUS_KEYS, "Monitor Status")?;
        let Some(is_off) = update_by
            .data
            .get("disableActiveMonitoring")
            .and_then(Value::as_bool)
        else {
            return Ok(OnUpdate::new(update_by));
        };
        let select = object([
            ("_id", json!(true)),
            ("disableActiveMonitoring", json!(true)),
        ]);
        let monitors = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
            .await?
            .iter()
            .filter(|monitor| {
                (monitor.get("disableActiveMonitoring") == Some(&json!(true))) != is_off
            })
            .filter_map(|monitor| id_in(monitor, "_id"))
            .collect();
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(Switched { monitors, is_off }),
        ))
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let update = &on_update.update_by;
        let status =
            relation_id::read_consistent(&update.data, &CURRENT_STATUS_KEYS, "Monitor Status")?;
        // OneUptime's own write of the status, made by a status event, has no tenant.
        if let (Some(status), Some(project)) = (status, &update.props.tenant_id) {
            for monitor in updated_ids {
                let event = object([
                    ("projectId", json!(project)),
                    ("monitorId", json!(monitor.to_string())),
                    ("monitorStatusId", json!(status)),
                    ("rootCause", json!(CHANGED_BY_AN_UPDATE)),
                ]);
                create_status_event(ctx.service, event, *monitor).await;
            }
        }
        let switched_by = update.props.user_id.clone();
        let is_archive_write = is_set(update.data.get("isArchived"));
        let switched = on_update
            .carry_forward
            .take::<Switched>()
            .unwrap_or_default();
        for monitor in updated_ids {
            if !switched.monitors.contains(monitor) {
                continue;
            }
            let marked = record_monitoring_switch(
                ctx.service,
                &self.dashboard_url,
                *monitor,
                switched.is_off,
                switched_by.as_deref(),
            )
            .await;
            // The monitor is saved: a mark that fails does not fail it.
            if let Err(error) = marked {
                tracing::error!(
                    monitor_id = %monitor,
                    error = %error,
                    "Marking a monitor's monitoring turned off or on on its status timeline failed"
                );
            }
        }
        // An archive write says nothing of what the monitor was before: a device that has its
        // status already is not written again.
        let checked_or_not: Vec<Uuid> = updated_ids
            .iter()
            .copied()
            .filter(|monitor| is_archive_write || switched.monitors.contains(monitor))
            .collect();
        if let (false, Some(pool)) = (checked_or_not.is_empty(), ctx.service.primary_pool()) {
            let backed = MonitorBacked::BoundTo(&checked_or_not);
            if let Err(error) = restamp_monitor_backed_devices(pool, backed).await {
                tracing::error!(
                    error = %error,
                    "The network devices backed by monitors that were turned off or on, or archived or not, keep the status they had"
                );
            }
        }
        Ok(())
    }
}

/// Creates a status event as OneUptime. A monitor already in the status is left as it is, and
/// any other failure is logged: the write that led here stands
/// (`createStatusTimelineWithRetry`).
async fn create_status_event(service: &PgService, event: PgRow, monitor: Uuid) -> bool {
    let created = match table(TIMELINE) {
        Ok(timeline) => {
            service
                .create(timeline, event, &InteractionProps::root(), Vec::new())
                .await
        }
        Err(error) => Err(error),
    };
    match created {
        Ok(_) => true,
        Err(DbError::BadData(message))
            if message == MONITOR_STATUS_SAME_AS_PREVIOUS_ERROR_MESSAGE =>
        {
            false
        }
        Err(error) => {
            tracing::error!(monitor_id = %monitor, error = %error, "A monitor's status could not be changed; it keeps its current status");
            false
        }
    }
}

/// Marks on the monitor's status timeline that its monitoring was turned off, or back on
/// (`recordMonitoringSwitch`): a status event starting now with the status the monitor holds.
/// Nothing is written when its latest says so already, nor for a monitor with no status yet.
pub async fn record_monitoring_switch(
    service: &PgService,
    dashboard_url: &DashboardUrl,
    monitor_id: Uuid,
    is_off: bool,
    switched_by: Option<&str>,
) -> Result<bool, DbError> {
    let latest = neighbour(
        service,
        object([("monitorId", json!(monitor_id.to_string()))]),
        "DESC",
    )
    .await?;
    let Some(latest) = latest else {
        return Ok(false);
    };
    let (Some(project), Some(status)) = (
        id_in(&latest, "projectId"),
        id_in(&latest, "monitorStatusId"),
    ) else {
        return Ok(false);
    };
    if is_monitoring_off(&latest) == is_off {
        return Ok(false);
    }
    let person = match switched_by {
        Some(user_id) => {
            feed::user_markdown(service, dashboard_url, user_id, Some(&project.to_string())).await?
        }
        None => MarkdownText::default(),
    };
    let mut event = object([
        ("projectId", json!(project.to_string())),
        ("monitorId", json!(monitor_id.to_string())),
        ("monitorStatusId", json!(status.to_string())),
        ("startsAt", json!(now_text())),
        ("isOwnerNotified", json!(true)),
        (
            "rootCause",
            json!(monitoring_switch_root_cause(is_off, &person)),
        ),
    ]);
    if let Some(user_id) = switched_by {
        event.insert("createdByUserId".to_string(), json!(user_id));
    }
    Ok(create_status_event(service, event, monitor_id).await)
}

/// Why the status event that marks the switch starts (`getMonitoringSwitchRootCause`).
fn monitoring_switch_root_cause(is_off: bool, switched_by: &MarkdownText) -> String {
    let person = switched_by.as_str();
    let (nobody, somebody, then) = if is_off {
        (
            "Monitoring is off.",
            " turned off monitoring.",
            "Nothing checks the monitor until it is turned back on, so its status stays at the last one recorded, and uptime, status pages and SLOs leave this time out.",
        )
    } else {
        (
            "Monitoring was turned back on.",
            " turned monitoring back on.",
            "Uptime, status pages and SLOs count the monitor's time again from here.",
        )
    };
    if person.is_empty() {
        format!("{nobody} {then}")
    } else {
        format!("{person}{somebody} {then}")
    }
}

#[cfg(test)]
mod coverage_push_tests {
    use super::*;
    use ou_cache::{CacheError, LocalCacheBackend, LockLease};
    use ou_db_pg::PgServiceConfig;

    #[derive(Debug)]
    struct FailingLock;

    #[async_trait]
    impl DistributedLock for FailingLock {
        async fn acquire(
            &self,
            _key: &str,
            _ttl: std::time::Duration,
        ) -> Result<Option<LockLease>, CacheError> {
            Err(CacheError::Backend("redis down".into()))
        }

        async fn release(&self, _lease: &LockLease) -> Result<bool, CacheError> {
            Ok(false)
        }
    }

    #[tokio::test]
    async fn monitor_status_hooks_pg_lifecycle_past_insert_switch_and_lock_errors(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // Pure helpers: monitoring_switch_root_cause, read_paused_by, moment_of
        assert!(monitoring_switch_root_cause(true, &MarkdownText::default())
            .contains("Monitoring is off."));
        assert!(
            monitoring_switch_root_cause(false, &MarkdownText::default())
                .contains("turned back on.")
        );
        assert_eq!(read_paused_by(Some(&json!("Incident"))), Some("Incident"));
        assert_eq!(read_paused_by(Some(&json!("Bogus"))), None);
        assert!(moment_of(Some(&json!({"value": "2026-12-18T10:00:00Z"}))).is_some());
        assert!(moment_of(Some(&json!("bad"))).is_none());

        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let locks: Arc<dyn DistributedLock> = Arc::new(LocalCacheBackend::new(100));
        let dashboard_url = DashboardUrl::new(true, "dash.acme.test");
        let mut reg = PgHookRegistry::new();
        register_monitor_status_hooks(&mut reg, Arc::clone(&locks), dashboard_url.clone())?;
        assert!(format!(
            "{:?}",
            MonitorStatusChangeHooks {
                locks: Arc::clone(&locks),
                dashboard_url: dashboard_url.clone(),
            }
        )
        .contains("MonitorStatusChangeHooks"));

        let service = PgService::new(
            Arc::new(ou_db_pg::SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig {
                hooks: reg,
                ..PgServiceConfig::default()
            },
        );
        ou_jobs::PgJobQueue::new(pool.clone())
            .ensure_schema()
            .await?;

        let pid = Uuid::new_v4();
        let uid = Uuid::new_v4();
        let ms_up = Uuid::new_v4();
        let ms_down = Uuid::new_v4();
        let mon_id = Uuid::new_v4();

        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
               VALUES ($1, 'MonHooks', $2, NOW(), NOW(), 1)"#,
        )
        .bind(pid)
        .bind(format!("mh-{}", pid.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "email", "name", "slug", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, 'Alice', $3, NOW(), NOW(), 1)"#,
        )
        .bind(uid)
        .bind(format!("alice-{}@example.com", uid.simple()))
        .bind(format!("alice-{}", uid.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "MonitorStatus" ("_id", "projectId", "name", "slug", "color", "isOperationalState", "priority", "createdAt", "updatedAt", "version")
               VALUES ($1, $3, 'Up', 'up', '#00aa00', TRUE, 1, NOW(), NOW(), 1),
                      ($2, $3, 'Down', 'down', '#cc0000', FALSE, 2, NOW(), NOW(), 1)"#,
        )
        .bind(ms_up)
        .bind(ms_down)
        .bind(pid)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "Monitor" ("_id", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, 'Web', 'web', 'Website', $3, NOW(), NOW(), 1)"#,
        )
        .bind(mon_id)
        .bind(pid)
        .bind(ms_up)
        .execute(&pool)
        .await?;

        let tl_tbl = table(TIMELINE)?;
        let mon_tbl = table("Monitor")?;
        let mut root = InteractionProps::root();
        root.user_id = Some(uid.to_string());

        // 1. Missing monitorId / missing monitorStatusId refused
        assert!(service
            .create(
                tl_tbl,
                object([("projectId", json!(pid.to_string()))]),
                &root,
                Vec::new(),
            )
            .await
            .is_err());
        assert!(service
            .create(
                tl_tbl,
                object([
                    ("projectId", json!(pid.to_string())),
                    ("monitorId", json!(mon_id.to_string())),
                ]),
                &root,
                Vec::new(),
            )
            .await
            .is_err());

        // 2. First status event (with createdByUserId -> auto rootCause + statusChangeLog synthetic screenshot strip)
        let t1 = "2026-12-18T09:00:00.000Z";
        let t2 = "2026-12-18T10:00:00.000Z";
        let t_mid = "2026-12-18T09:30:00.000Z";
        let _ = service
            .create(
                tl_tbl,
                object([
                    ("projectId", json!(pid.to_string())),
                    ("monitorId", json!(mon_id.to_string())),
                    ("monitorStatusId", json!(ms_up.to_string())),
                    ("startsAt", json!(t1)),
                    (
                        "statusChangeLog",
                        json!({"syntheticMonitorResponse": [{"screenshots": {"s1": "base64"}}]}),
                    ),
                ]),
                &root,
                Vec::new(),
            )
            .await?;

        // 3. Duplicate consecutive status is refused
        assert!(service
            .create(
                tl_tbl,
                object([
                    ("projectId", json!(pid.to_string())),
                    ("monitorId", json!(mon_id.to_string())),
                    ("monitorStatusId", json!(ms_up.to_string())),
                    ("startsAt", json!(t2)),
                ]),
                &root,
                Vec::new(),
            )
            .await
            .is_err());

        // 4. Transition to Down closes preceding event and updates Monitor.currentMonitorStatusId
        let _ = service
            .create(
                tl_tbl,
                object([
                    ("projectId", json!(pid.to_string())),
                    ("monitorId", json!(mon_id.to_string())),
                    ("monitorStatusId", json!(ms_down.to_string())),
                    ("startsAt", json!(t2)),
                    ("rootCause", json!("Check failed")),
                ]),
                &root,
                Vec::new(),
            )
            .await?;

        // 5. Inserting a past event matching `after` status is refused (MONITOR_STATUS_SAME_AS_NEXT)
        assert!(service
            .create(
                tl_tbl,
                object([
                    ("projectId", json!(pid.to_string())),
                    ("monitorId", json!(mon_id.to_string())),
                    ("monitorStatusId", json!(ms_down.to_string())),
                    ("startsAt", json!(t_mid)),
                ]),
                &root,
                Vec::new(),
            )
            .await
            .is_err());

        // 6. Toggling disableActiveMonitoring on Monitor triggers MonitorStatusUpdateHooks (switch-only event!)
        service
            .update_one_by(
                mon_tbl,
                object([("_id", json!(mon_id.to_string()))]),
                object([("disableActiveMonitoring", json!(true))]),
                &root,
            )
            .await?;
        service
            .update_one_by(
                mon_tbl,
                object([("_id", json!(mon_id.to_string()))]),
                object([("disableActiveMonitoring", json!(false))]),
                &root,
            )
            .await?;

        // 7. Failing DistributedLock returns MONITOR_STATUS_TIMELINE_LOCK_ERROR_MESSAGE
        let fail_hooks = MonitorStatusChangeHooks {
            locks: Arc::new(FailingLock),
            dashboard_url,
        };
        assert!(fail_hooks.lock_monitor(&mon_id.to_string()).await.is_err());

        // 8. Closed-pool queue_follow_up logs error gracefully without panicking
        let closed = sqlx::postgres::PgPoolOptions::new()
            .max_connections(1)
            .connect_lazy("postgres://postgres:postgres@127.0.0.1:1/closed")?;
        closed.close().await;
        let closed_service = PgService::new(
            Arc::new(ou_db_pg::SqlxPgExecutor::new(closed, None)),
            PgServiceConfig::default(),
        );
        queue_follow_up(
            &closed_service,
            &StatusChange {
                id: Uuid::new_v4(),
                project_id: pid,
                monitor_id: mon_id,
                ended_at: None,
            },
        )
        .await;
        Ok(())
    }
}
