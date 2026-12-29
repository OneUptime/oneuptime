//! What a line of a state timeline moves: the line before it ends where it starts, and its record
//! takes the state of a line that does not end.
//!
//! Both are written in the transaction that writes the line ([`OnCreate::updates`]), so a record
//! and its timeline never name two states. A line that stands without them, as earlier versions
//! could leave one, gets them when its create is gone on with ([`go_on_with_line`]).
//!
//! A line fits between those either side of it, whichever time it is added at ([`place_line`]): it
//! starts after the one and before the other, and moves the record from the state of the one to
//! that of the other, down the project's list. It still does once its start or its state is
//! corrected ([`begin_update_of_lines`]), and what a delete leaves has no gap
//! ([`begin_delete_of_lines`]). All that goes with either is written in one transaction too.
//!
//! A line whose state is over already as it is written belongs to the history of its record, which is
//! in another state. So nobody is told that the record is in this one: not its owners
//! ([`place_line`]), nor the status page subscribers ([`decide_subscribers_of_line`]), and its feed
//! and its channels say what was added to the history ([`over_as_written`]). That is decided as the
//! line is written: a state that ends a moment later is news all the same.
//!
//! Each of these writes says on the record who acknowledged it now ([`AcknowledgementOfLines`]).
//!
//! Whoever writes to the timeline of a record holds its lock from before it reads the lines.

use super::*;
use crate::hooks::state_steps::job_of_line;
use crate::state_timeline::current_state_update_message;
use ou_db_pg::writes_with_record::WritesWithRecord;
use ou_db_pg::PgService;
use ou_schema_ir::PgTableDescriptor;
use sqlx::{AssertSqlSafe, PgConnection};
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// The tables and columns of a state timeline and its records, for what all five do alike.
#[derive(Debug, Clone, Copy)]
pub(in crate::hooks) struct TimelineSpec {
    pub(in crate::hooks) timeline_table: &'static str,
    pub(in crate::hooks) record_column: &'static str,
    /// The column of the state, and its relation.
    pub(super) state_keys: [&'static str; 2],
    pub(super) state_title: &'static str,
    pub(in crate::hooks) parent_table: &'static str,
    pub(super) parent_state_column: &'static str,
    pub(super) state_table: &'static str,
    pub(super) kind: StateTimelineRecordKind,
    pub(super) updates_resolved_at: bool,
    /// Whether the record says who acknowledged it, and when ([`AcknowledgementOfLines`]).
    pub(super) says_who_acknowledged: bool,
}

impl TimelineSpec {
    fn state_id_of(&self, line: &PgRow) -> String {
        let [state_column, _] = self.state_keys;
        id_of(line, state_column)
    }
}

pub(super) const SCHEDULED_MAINTENANCE_TIMELINE: TimelineSpec = TimelineSpec {
    timeline_table: "ScheduledMaintenanceStateTimeline",
    record_column: "scheduledMaintenanceId",
    state_keys: ["scheduledMaintenanceStateId", "scheduledMaintenanceState"],
    state_title: "Scheduled Maintenance State",
    parent_table: "ScheduledMaintenance",
    parent_state_column: "currentScheduledMaintenanceStateId",
    state_table: "ScheduledMaintenanceState",
    kind: StateTimelineRecordKind::ScheduledMaintenance,
    updates_resolved_at: false,
    says_who_acknowledged: false,
};

/// What a start is refused with that an update takes from a line.
const START_REQUIRED_MESSAGE: &str = "startsAt is required. Fill in Starts At, then try again.";

/// What an update is refused with that has two states of a record begin at one moment.
const CORRECT_ONE_START_AT_A_TIME_MESSAGE: &str =
    "Two states of a record cannot start at the same time. Correct when they start one at a time.";

/// Finds where the line that `data` makes goes on the timeline of its record, which is locked until
/// the record is in its state. The line ends where the one after it starts, and is refused where its
/// state does not fit between the two either side. Owners are told of one that moves the record.
pub(super) async fn place_line(
    ctx: HookContext<'_>,
    spec: TimelineSpec,
    data: &mut PgRow,
    side_effects: StateTransitionSideEffects,
    is_grouping_rule_reopen: bool,
) -> Result<TimelineCreate, DbError> {
    let record_id = id_of(data, spec.record_column);
    let lock = TimelineStateLock::acquire(spec.timeline_table, &record_id).await;
    let starts_at = timeline_starts_at(data.get("startsAt"));
    let (mut before, mut after) = (None, None);
    // One that is no time is refused as it is written.
    if let Some(start) = moment_of(&starts_at) {
        let mut lines = lines_of(ctx, spec, &record_id).await?;
        let place = lines.partition_point(|line| at(line, "startsAt") <= Some(start));
        after = lines.drain(place..).next();
        before = lines.pop();
    }
    data.insert("startsAt".to_string(), starts_at);
    let either_side = [before.as_ref(), after.as_ref()];
    let state_id = spec.state_id_of(data);
    check_move(ctx, spec, &state_id, either_side, is_grouping_rule_reopen).await?;
    if let Some(ends_at) = after.as_ref().and_then(|line| line.get("startsAt")) {
        data.insert("endsAt".to_string(), ends_at.clone());
    }
    if before.is_none() || is_set(data, "endsAt") {
        data.insert("isOwnerNotified".to_string(), json!(true));
    }
    Ok(TimelineCreate {
        before,
        lock,
        side_effects,
    })
}

/// Decides whether subscribers are told of the line `data` ([`decide_subscribers`]). They are not
/// where its state is over already, whatever its switch says: a public note posted with it is all
/// they get.
pub(super) fn decide_subscribers_of_line(data: &mut PgRow, skipped: &str, is_told_by_note: bool) {
    const SWITCH: &str = "shouldStatusPageSubscribersBeNotified";
    const STATUS: &str = "subscriberNotificationStatus";
    decide_subscribers(data, SWITCH, STATUS, skipped, is_told_by_note);
    // One that says nothing waits to be sent, too.
    let is_pending = data.get(STATUS).is_none_or(|status| *status == "Pending");
    if is_pending && is_set(data, "endsAt") {
        let why = json!(SUBSCRIBERS_SKIPPED_ON_PAST_STATE_MESSAGE);
        data.insert(STATUS.to_string(), json!("Skipped"));
        data.insert("subscriberNotificationStatusMessage".to_string(), why);
    }
}

/// From when to when the record was in the state of `line`, where that was over already as the line
/// was written. A line that is gone on with moved its record then, whatever came after it.
pub(super) fn over_as_written(on_create: &OnCreate, line: &PgRow) -> Option<[DateTime<Utc>; 2]> {
    if on_create.resumed.is_some() {
        return None;
    }
    Some([at(line, "startsAt")?, at(line, "endsAt")?])
}

/// Refuses the state `state_id` on a line between `before` and `after` where a record cannot move
/// from the state of the one to it, or from it to the state of the other.
async fn check_move(
    ctx: HookContext<'_>,
    spec: TimelineSpec,
    state_id: &str,
    [before, after]: [Option<&PgRow>; 2],
    is_grouping_rule_reopen: bool,
) -> Result<(), DbError> {
    let Some(neighbour) = before.or(after) else {
        return Ok(());
    };
    let project_id = id_of(neighbour, "projectId");
    let states = project_states_for_table(ctx, spec.state_table, &project_id).await?;
    let state = |id: &str| StateMoveState::among(&states, id);
    let state_of = |line: Option<&PgRow>| line.map(|line| state(&spec.state_id_of(line)));
    let refusal = StateMoveUtil::get_move_refusal(
        spec.kind,
        state_of(before).as_ref(),
        &state(state_id),
        state_of(after).as_ref(),
        is_grouping_rule_reopen,
    );
    match refusal {
        Some(refusal) => refuse(refusal),
        None => Ok(()),
    }
}

/// Has the create of a line write what the line moves, too.
pub(super) async fn move_with_line(
    ctx: HookContext<'_>,
    spec: TimelineSpec,
    on_create: &mut OnCreate,
) -> Result<(), DbError> {
    let line = &on_create.create_by.data;
    let before = on_create
        .carry_forward
        .get::<TimelineCreate>()
        .and_then(|held| held.before.as_ref());
    if let Some(before) = before {
        on_create
            .updates
            .push(end_of(spec, before, line.get("startsAt"))?);
    }
    if !is_set(line, "endsAt") {
        let by = &on_create.create_by.props;
        let state = state_of(ctx, spec, line, by).await?;
        on_create.updates.push(state);
    }
    let project_id = project_of(line, on_create.create_by.props.tenant_id.as_deref());
    let acknowledged = AcknowledgementOfLines::of(ctx, spec, project_id, HashMap::new()).await?;
    if let Some(acknowledged) = acknowledged {
        on_create.create_by.writes.push(acknowledged);
    }
    Ok(())
}

/// Queues with a line that moves its record on the job that goes on with what the move sets off
/// ([`StateSteps`]). A record's first line belongs to the record's own create, whose job goes on
/// with it.
pub(super) fn queue_steps_with_line(
    pool: Option<&PgPool>,
    timeline: &str,
    on_create: &mut OnCreate,
) {
    let line = &on_create.create_by.data;
    let has_line_before = on_create
        .carry_forward
        .get::<TimelineCreate>()
        .is_some_and(|held| held.before.is_some());
    if pool.is_none() || !has_line_before || is_set(line, "endsAt") {
        return;
    }
    if let Ok(line_id) = Uuid::parse_str(&id_of(line, "_id")) {
        on_create.job = Some(job_of_line(timeline, line_id, &on_create.create_by));
    }
}

/// Moves what `line`, which stands already, had not moved yet, under the lock of its record. `line`
/// is as it is then; the answer holds the line before it, or is none when it is gone.
pub(super) async fn go_on_with_line(
    ctx: HookContext<'_>,
    spec: TimelineSpec,
    line: &mut PgRow,
    by: &InteractionProps,
) -> Result<Option<TimelineCreate>, DbError> {
    let record_id = id_of(line, spec.record_column);
    let line_id = id_of(line, "_id");
    let lock = TimelineStateLock::acquire(spec.timeline_table, &record_id).await;
    let mut lines = lines_of(ctx, spec, &record_id).await?;
    let Some(place) = lines.iter().position(|one| id_of(one, "_id") == line_id) else {
        return Ok(None);
    };
    end_lines(ctx, spec, &mut lines).await?;
    let mut from_line = lines.split_off(place).into_iter();
    line.extend(from_line.next().unwrap_or_default());
    if !is_set(line, "endsAt") && !is_in_state_of(ctx, spec, line).await? {
        let (records, state) = state_of(ctx, spec, line, by).await?;
        ctx.service.update_by(records, state).await?;
    }
    Ok(Some(TimelineCreate {
        before: lines.pop(),
        lock,
        side_effects: StateTransitionSideEffects::default(),
    }))
}

/// Whether the record of `line` is in its state, or is gone.
async fn is_in_state_of(
    ctx: HookContext<'_>,
    spec: TimelineSpec,
    line: &PgRow,
) -> Result<bool, DbError> {
    let record = object([("_id", json!(id_of(line, spec.record_column)))]);
    let state = columns(&[spec.parent_state_column]);
    let record = find_rows(ctx, spec.parent_table, record, state, None, 1).await?;
    let is_in = |record: &PgRow| id_of(record, spec.parent_state_column) == spec.state_id_of(line);
    Ok(record.first().is_none_or(is_in))
}

/// Has every line of the timeline of a record end where the next one starts.
pub(in crate::hooks) async fn put_ends_right(
    service: &PgService,
    spec: TimelineSpec,
    record_id: Uuid,
) -> Result<(), DbError> {
    let ctx = HookContext {
        service,
        table: table(spec.timeline_table)?,
    };
    let record_id = record_id.to_string();
    let lock = TimelineStateLock::acquire(spec.timeline_table, &record_id).await;
    let mut lines = lines_of(ctx, spec, &record_id).await?;
    end_lines(ctx, spec, &mut lines).await?;
    lock.release().await;
    Ok(())
}

/// The moment a line holds in `column`.
fn at(line: &PgRow, column: &str) -> Option<DateTime<Utc>> {
    line.get(column).and_then(moment_of)
}

/// What the lines of a timeline are in order by: when each starts and, of two that start at once,
/// when each was written.
pub(in crate::hooks) fn place_in_turn(
    line: &PgRow,
) -> (Option<DateTime<Utc>>, Option<DateTime<Utc>>) {
    (at(line, "startsAt"), at(line, "createdAt"))
}

/// The lines of the timeline of a record, the first first.
async fn lines_of(
    ctx: HookContext<'_>,
    spec: TimelineSpec,
    record_id: &str,
) -> Result<Vec<PgRow>, DbError> {
    let [state_column, _] = spec.state_keys;
    let mut lines = read(
        ctx,
        spec.timeline_table,
        object([(spec.record_column, json!(record_id))]),
        &[
            "_id",
            "projectId",
            spec.record_column,
            state_column,
            "startsAt",
            "endsAt",
            "createdAt",
            "createdByUserId",
        ],
        Some(("startsAt", "DESC")),
    )
    .await?;
    lines.sort_by_key(place_in_turn);
    Ok(lines)
}

/// Has each of the `lines` of a record that does not end where the next one starts end there.
async fn end_lines(
    ctx: HookContext<'_>,
    spec: TimelineSpec,
    lines: &mut [PgRow],
) -> Result<(), DbError> {
    for (timeline, end) in right_ends(spec, lines)? {
        ctx.service.update_by(timeline, end).await?;
    }
    Ok(())
}

/// What writes the end of each of the `lines` of a record that does not end where the next one
/// starts. They hold it from here on.
fn right_ends(spec: TimelineSpec, lines: &mut [PgRow]) -> Result<Vec<RowUpdate>, DbError> {
    let mut ends = Vec::new();
    for place in 1..lines.len() {
        let (earlier, later) = lines.split_at_mut(place);
        let (Some(line), Some(next)) = (earlier.last_mut(), later.first()) else {
            continue;
        };
        let next_starts_at = at(next, "startsAt");
        if next_starts_at.is_some() && at(line, "endsAt") != next_starts_at {
            let (timeline, end) = end_of(spec, line, next.get("startsAt"))?;
            line.extend(end.data.clone());
            ends.push((timeline, end));
        }
    }
    Ok(ends)
}

/// What an update of lines carries from before its write to after.
#[derive(Debug)]
struct LinesUpdate {
    /// The project and the record of each line it writes.
    lines: HashMap<Uuid, (Uuid, Uuid)>,
    /// The locks of the records whose lines it corrects.
    locks: Vec<TimelineStateLock>,
    corrected: Arc<CorrectedStarts>,
}

/// Lines that start at another time from now on. The line before each ends there.
#[derive(Debug)]
struct CorrectedStarts {
    timeline_table: &'static str,
    line_before: HashMap<Uuid, Uuid>,
}

#[async_trait]
impl WritesWithRecord for CorrectedStarts {
    fn columns(&self) -> &'static [&'static str] {
        &["_id"]
    }

    async fn write(
        &self,
        connection: &mut PgConnection,
        _before: &PgRow,
        after: &PgRow,
    ) -> Result<(), DbError> {
        let line = Uuid::parse_str(&id_of(after, "_id")).ok();
        let Some(line_before) = line.and_then(|line| self.line_before.get(&line)) else {
            return Ok(());
        };
        let timeline = self.timeline_table;
        sqlx::query(AssertSqlSafe(format!(
            r#"UPDATE "{timeline}" AS b
               SET "endsAt" = l."startsAt", "updatedAt" = CURRENT_TIMESTAMP,
                   "version" = b."version" + 1
               FROM "{timeline}" AS l
               WHERE b."_id" = $1 AND l."_id" = $2"#
        )))
        .bind(line_before)
        .bind(line)
        .execute(connection)
        .await
        .map_err(|error| PostgresErrorTranslator::translate_sqlx(&error, Some(timeline)))?;
        Ok(())
    }
}

/// Keeps whose lines `update_by` writes for what follows on it ([`end_update_of_lines`]). A start
/// or a state it corrects is refused where its line does not fit between those either side any
/// more, and the line before ends at the new start with it. The timeline of the record is locked
/// until then, as for a new line.
pub(super) async fn begin_update_of_lines(
    ctx: HookContext<'_>,
    spec: TimelineSpec,
    mut update_by: UpdateBy,
) -> Result<OnUpdate, DbError> {
    let id = |line: &PgRow, column: &str| Uuid::parse_str(&id_of(line, column)).ok();
    let select = columns(&["_id", "projectId", spec.record_column]);
    let lines: HashMap<Uuid, (Uuid, Uuid)> = ctx
        .service
        .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
        .await?
        .iter()
        .filter_map(|line| {
            let of = (id(line, "projectId")?, id(line, spec.record_column)?);
            Some((id(line, "_id")?, of))
        })
        .collect();

    let starts_at = update_by.data.get("startsAt");
    if starts_at.is_some_and(|at| js::is_falsy(Some(at))) {
        return refuse(START_REQUIRED_MESSAGE);
    }
    // One that is no time is refused as it is written.
    let starts_at = starts_at.and_then(moment_of);
    let state_id = read_consistent(&update_by.data, &spec.state_keys, spec.state_title)?;
    let (mut locks, mut line_before) = (Vec::new(), HashMap::new());
    if starts_at.is_some() || state_id.is_some() {
        let records: BTreeSet<String> = lines.values().map(|(_, of)| of.to_string()).collect();
        locks = lock_timelines(spec, &records).await;
        for record_id in &records {
            let of_record = lines_of(ctx, spec, record_id).await?;
            let is_written =
                |line: &PgRow| id(line, "_id").is_some_and(|id| lines.contains_key(&id));
            if let Some(state_id) = &state_id {
                check_corrected_states(ctx, spec, &of_record, is_written, state_id).await?;
            }
            let Some(starts_at) = starts_at else {
                continue;
            };
            for (place, line) in of_record.iter().enumerate() {
                if !is_written(line) || at(line, "startsAt") == Some(starts_at) {
                    continue;
                }
                let either_side = either_side_of(&of_record, place);
                check_corrected_start(ctx, spec, line, either_side, starts_at).await?;
                if either_side.into_iter().flatten().any(is_written) {
                    return refuse(CORRECT_ONE_START_AT_A_TIME_MESSAGE);
                }
                let [before, _] = either_side;
                let ends_with_it = before.and_then(|before| id(before, "_id"));
                line_before.extend(id(line, "_id").zip(ends_with_it));
            }
        }
    }
    let corrected = Arc::new(CorrectedStarts {
        timeline_table: spec.timeline_table,
        line_before,
    });
    if !corrected.line_before.is_empty() {
        update_by.writes.push(corrected.clone());
    }
    if starts_at.is_some() || state_id.is_some() {
        let projects: BTreeSet<String> = lines.values().map(|(of, _)| of.to_string()).collect();
        let record_of = lines.iter().map(|(line, (_, of))| (*line, *of)).collect();
        let acknowledged = AcknowledgementOfLines::of(ctx, spec, projects, record_of).await?;
        if let Some(acknowledged) = acknowledged {
            update_by.writes.push(acknowledged);
        }
    }
    let carried = LinesUpdate {
        lines,
        locks,
        corrected,
    };
    Ok(OnUpdate::with_carry_forward(
        update_by,
        CarryForward::new(carried),
    ))
}

/// Locks the timelines of `records`. Every write takes the locks of its records in this order, so
/// no two wait for each other.
async fn lock_timelines(spec: TimelineSpec, records: &BTreeSet<String>) -> Vec<TimelineStateLock> {
    let mut locks = Vec::new();
    for record_id in records {
        locks.push(TimelineStateLock::acquire(spec.timeline_table, record_id).await);
    }
    locks
}

/// The lines before and after the one at `place`.
fn either_side_of(lines: &[PgRow], place: usize) -> [Option<&PgRow>; 2] {
    let before = place.checked_sub(1).and_then(|place| lines.get(place));
    [before, lines.get(place + 1)]
}

/// Refuses the state `state_id` on the lines of a record that `is_written` names where one of them
/// does not fit between those either side of it any more. The last one keeps its state: the record
/// is in it, and its delete is what takes it back.
async fn check_corrected_states(
    ctx: HookContext<'_>,
    spec: TimelineSpec,
    of_record: &[PgRow],
    is_written: impl Fn(&PgRow) -> bool,
    state_id: &str,
) -> Result<(), DbError> {
    let [state_column, _] = spec.state_keys;
    let mut corrected = of_record.to_vec();
    let mut places = Vec::new();
    for (place, line) in corrected.iter_mut().enumerate() {
        if is_written(line) && !spec.state_id_of(line).eq_ignore_ascii_case(state_id) {
            line.insert(state_column.to_string(), json!(state_id));
            places.push(place);
        }
    }
    for place in places {
        let either_side = either_side_of(&corrected, place);
        let [_, Some(_)] = either_side else {
            return refuse(current_state_update_message(spec.kind));
        };
        check_move(ctx, spec, state_id, either_side, false).await?;
    }
    Ok(())
}

/// Refuses that `line` starts at `starts_at` unless that is after the start of the line before it
/// and before the start of the one after it, naming the two.
async fn check_corrected_start(
    ctx: HookContext<'_>,
    spec: TimelineSpec,
    line: &PgRow,
    [before, after]: [Option<&PgRow>; 2],
    starts_at: DateTime<Utc>,
) -> Result<(), DbError> {
    let start_of = |line: Option<&PgRow>| line.and_then(|line| at(line, "startsAt"));
    let (earliest, latest) = (start_of(before), start_of(after));
    if earliest.is_none_or(|start| start < starts_at)
        && latest.is_none_or(|start| starts_at < start)
    {
        return Ok(());
    }
    let mut bounds = Vec::new();
    for (side, neighbour, start) in [("after", before, earliest), ("before", after, latest)] {
        if let (Some(neighbour), Some(start)) = (neighbour, start) {
            let state = name_of_state(ctx, spec, neighbour).await?;
            bounds.push(format!("{side} \"{state}\" ({})", millis_text(&start)));
        }
    }
    let state = name_of_state(ctx, spec, line).await?;
    refuse(format!(
        "\"{state}\" has to start {}.",
        bounds.join(" and ")
    ))
}

async fn name_of_state(
    ctx: HookContext<'_>,
    spec: TimelineSpec,
    line: &PgRow,
) -> Result<String, DbError> {
    let state = object([("_id", json!(spec.state_id_of(line)))]);
    let states = find_rows(ctx, spec.state_table, state, columns(&["name"]), None, 1).await?;
    let name = states.first().and_then(|state| state.get("name")?.as_str());
    Ok(name.unwrap_or_default().to_string())
}

/// The records of the lines that an update wrote, by their projects.
pub(super) type RecordsOfLines = BTreeMap<Uuid, BTreeSet<Uuid>>;

/// What follows on an update of lines once `updated_ids` are written: the lines that end elsewhere
/// with them are told of. Answers whose lines they are.
pub(super) async fn end_update_of_lines(
    ctx: HookContext<'_>,
    on_update: &mut OnUpdate,
    updated_ids: &[Uuid],
) -> RecordsOfLines {
    let mut records = RecordsOfLines::new();
    let Some(update) = on_update.carry_forward.take::<LinesUpdate>() else {
        return records;
    };
    for lock in update.locks {
        lock.release().await;
    }
    let line_before = &update.corrected.line_before;
    let ended: Vec<Uuid> = updated_ids
        .iter()
        .filter_map(|line| line_before.get(line).copied())
        .collect();
    let timeline = ctx.table.table_name;
    ctx.service
        .announce_update(timeline, &ended, &["endsAt"])
        .await;
    for (project, record) in updated_ids.iter().filter_map(|line| update.lines.get(line)) {
        records.entry(*project).or_default().insert(*record);
    }
    records
}

/// Works out again what is measured of `records`.
pub(super) async fn measure_again(
    ctx: HookContext<'_>,
    analytics: &dyn MeasurementAndAnalyticsSink,
    kind: MeasuredRecordKind,
    records: &RecordsOfLines,
) {
    for (project, records) in records {
        let records: Vec<Uuid> = records.iter().copied().collect();
        analytics
            .refresh_measurements_and_metrics(ctx.service, kind, *project, &records)
            .await;
    }
}

/// What a delete took from the timeline of a record.
#[derive(Debug)]
pub(super) struct StateRemoved {
    pub(super) project_id: String,
    pub(super) record_id: String,
    /// The state of the line that is gone, of several the last one.
    pub(super) state_id: String,
    /// Who had moved the record there; empty when no person did.
    pub(super) set_by_user_id: String,
    /// The state the record is in now, that of its last line.
    pub(super) state_now: String,
}

/// What a delete of lines carries from before its write to after.
#[derive(Debug)]
struct LinesDelete {
    removed: Vec<StateRemoved>,
    /// The locks of the records whose lines it takes.
    locks: Vec<TimelineStateLock>,
}

/// Has the delete of lines write what becomes of those it leaves, too: each ends where the next one
/// starts, and the last one, which has no end, is the state of its record. A record keeps its only
/// line, and its last one where the delete names several (`rows_kept`). The timeline of the record
/// is locked until then, as for a new line.
pub(super) async fn begin_delete_of_lines(
    ctx: HookContext<'_>,
    spec: TimelineSpec,
    mut delete_by: DeleteBy,
) -> Result<OnDelete, DbError> {
    // OneUptime's own deletes by query (old rows, clean-ups) move no line unless they name one by
    // its id.
    let names_line = delete_by.query.get("_id").and_then(read_id).is_some();
    if delete_by.props.is_root && !names_line {
        return Ok(OnDelete::new(delete_by));
    }
    let select = columns(&["_id", spec.record_column]);
    let rows = ctx
        .service
        .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
        .await?;
    let gone: HashSet<String> = rows.iter().map(|row| id_of(row, "_id")).collect();
    let records = rows.iter().map(|row| id_of(row, spec.record_column));
    let records: BTreeSet<String> = records.collect();
    let locks = lock_timelines(spec, &records).await;
    let (mut removed, mut updates) = (Vec::new(), Vec::new());
    let (mut projects, mut record_of) = (BTreeSet::new(), HashMap::new());
    for record_id in &records {
        let lines = lines_of(ctx, spec, record_id).await?;
        let (taken, mut left): (Vec<_>, Vec<_>) = lines
            .into_iter()
            .partition(|line| gone.contains(&id_of(line, "_id")));
        // Another delete was faster.
        let Some(line) = taken.last() else {
            continue;
        };
        updates.extend(right_ends(spec, &mut left)?);
        let Some(last) = left.last() else {
            return refuse(only_state_delete_message(spec.kind));
        };
        if is_set(last, "endsAt") {
            updates.push(end_of(spec, last, None)?);
        }
        if !is_in_state_of(ctx, spec, last).await? {
            updates.push(state_of(ctx, spec, last, &delete_by.props).await?);
        }
        projects.insert(id_of(line, "projectId"));
        let ids = [id_of(line, "_id"), record_id.clone()].map(|id| Uuid::parse_str(&id).ok());
        if let [Some(line_id), Some(record_id)] = ids {
            record_of.insert(line_id, record_id);
        }
        removed.push(StateRemoved {
            project_id: id_of(line, "projectId"),
            record_id: record_id.clone(),
            state_id: spec.state_id_of(line),
            set_by_user_id: id_of(line, "createdByUserId"),
            state_now: spec.state_id_of(last),
        });
    }
    let acknowledged = AcknowledgementOfLines::of(ctx, spec, projects, record_of).await?;
    if let Some(acknowledged) = acknowledged {
        delete_by.reads.push(acknowledged);
    }
    let carried = CarryForward::new(LinesDelete { removed, locks });
    let mut on_delete = OnDelete::with_carry_forward(delete_by, carried);
    on_delete.updates = updates;
    Ok(on_delete)
}

/// What a delete of lines took from each record, once `deleted_ids` are gone.
pub(super) async fn end_delete_of_lines(
    on_delete: &mut OnDelete,
    deleted_ids: &[Uuid],
) -> Vec<StateRemoved> {
    let Some(delete) = on_delete.carry_forward.take::<LinesDelete>() else {
        return Vec::new();
    };
    for lock in delete.locks {
        lock.release().await;
    }
    if deleted_ids.is_empty() {
        return Vec::new();
    }
    delete.removed
}

/// Whether the feed of a record tells of `change` already, which is asked when the create of its
/// `line` is gone on with.
pub(super) async fn is_told_already(
    ctx: HookContext<'_>,
    feeds: &RecordFeeds,
    on_create: &OnCreate,
    line: &PgRow,
    change: &StateChange<'_>,
) -> Result<bool, DbError> {
    let written_at = line.get("createdAt").and_then(moment_of);
    match written_at.filter(|_| on_create.resumed.is_some()) {
        Some(written_at) => feeds.is_told_of(ctx.service, change, written_at).await,
        None => Ok(false),
    }
}

/// The update of one row, and its table.
type RowUpdate = (&'static PgTableDescriptor, UpdateBy);

/// The end of `line`: where the next one starts, or none of the last.
fn end_of(
    spec: TimelineSpec,
    line: &PgRow,
    next_starts_at: Option<&Value>,
) -> Result<RowUpdate, DbError> {
    let end = object([("endsAt", json!(next_starts_at))]);
    let end = one_row(&id_of(line, "_id"), end, InteractionProps::root());
    Ok((table(spec.timeline_table)?, end))
}

/// The state of `line` on its record, written for `by`, who changed it, and what an episode is
/// once it is resolved, or open again.
async fn state_of(
    ctx: HookContext<'_>,
    spec: TimelineSpec,
    line: &PgRow,
    by: &InteractionProps,
) -> Result<RowUpdate, DbError> {
    let state_id = spec.state_id_of(line);
    let mut state = object([(spec.parent_state_column, json!(state_id))]);
    let project_id = project_of(line, by.tenant_id.as_deref());
    if let Some(project_id) = project_id.filter(|_| spec.updates_resolved_at) {
        let states = project_states_for_table(ctx, spec.state_table, &project_id).await?;
        if is_resolved_among(&states, &state_id) {
            state.extend(what_resolving_writes(ctx, spec, line).await?);
        } else {
            state.insert("resolvedAt".to_string(), Value::Null);
        }
    }
    let state = one_row(&id_of(line, spec.record_column), state, by.on_behalf_of());
    Ok((table(spec.parent_table)?, state))
}

/// What `line` writes on the episode it resolves, beside its state: since when it is resolved,
/// which stays as it is while the episode moves on from one resolved state to another, and that an
/// alert episode has stopped to flap.
async fn what_resolving_writes(
    ctx: HookContext<'_>,
    spec: TimelineSpec,
    line: &PgRow,
) -> Result<PgRow, DbError> {
    let read: &[&str] = if spec.parent_table == "AlertEpisode" {
        &["resolvedAt", "isFlapping"]
    } else {
        &["resolvedAt"]
    };
    let episode = object([("_id", json!(id_of(line, spec.record_column)))]);
    let episode = find_rows(ctx, spec.parent_table, episode, columns(read), None, 1).await?;
    let has = |column: &str| episode.first().is_some_and(|row| is_set(row, column));
    let since = line.get("startsAt").filter(|at| !at.is_null()).cloned();
    let since = since.unwrap_or_else(|| json!(now_text()));
    let mut written = PgRow::new();
    if has("isFlapping") {
        written.insert("isFlapping".to_string(), json!(false));
        written.insert("flappingResolvedAt".to_string(), since.clone());
    }
    if !has("resolvedAt") {
        written.insert("resolvedAt".to_string(), since);
    }
    Ok(written)
}

fn one_row(id: &str, data: PgRow, props: InteractionProps) -> UpdateBy {
    let mut update = UpdateBy::new(object([("_id", json!(id))]), data, props);
    update.limit = 1;
    update
}
