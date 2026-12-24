//! What a line of a state timeline moves: the line before it ends where it starts, and its record
//! takes the state of a line that does not end.
//!
//! Both are written in the transaction that writes the line ([`OnCreate::updates`]), so a record
//! and its timeline never name two states. A line that stands without them, as earlier versions
//! could leave one, gets them when its create is gone on with ([`go_on_with_line`]).
//!
//! The start of a line can be corrected later ([`begin_update_of_lines`]). It stays between those
//! of the lines either side, and the line before it ends there from then on, in one transaction
//! too.

use super::*;
use crate::hooks::state_steps::job_of_line;
use ou_db_pg::writes_with_record::WritesWithRecord;
use ou_db_pg::PgService;
use ou_schema_ir::PgTableDescriptor;
use sqlx::{AssertSqlSafe, PgConnection};
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// What a start is refused with that an update takes from a line.
const START_REQUIRED_MESSAGE: &str = "startsAt is required. Fill in Starts At, then try again.";

/// What an update is refused with that has two states of a record begin at one moment.
const CORRECT_ONE_START_AT_A_TIME_MESSAGE: &str =
    "Two states of a record cannot start at the same time. Correct when they start one at a time.";

/// Has the create of a line write what the line moves, too.
pub(super) async fn move_with_line(
    ctx: HookContext<'_>,
    spec: TimelineDeleteSpec,
    on_create: &mut OnCreate,
) -> Result<(), DbError> {
    let line = &on_create.create_by.data;
    let before = on_create
        .carry_forward
        .get::<TimelineCreate>()
        .and_then(|held| held.before.as_ref());
    if let Some(before) = before {
        on_create.updates.push(end_of(spec, before, line)?);
    }
    if !is_set(line, "endsAt") {
        let by = &on_create.create_by.props;
        let state = state_of(ctx, spec, line, by).await?;
        on_create.updates.push(state);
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
/// is as it is then; the answer holds the lines either side of it, or is none when it is gone.
pub(super) async fn go_on_with_line(
    ctx: HookContext<'_>,
    spec: TimelineDeleteSpec,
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
    let (before, after) = (lines.pop(), from_line.next());
    if !is_set(line, "endsAt") {
        let record = object([("_id", json!(record_id))]);
        let state_column = columns(&[spec.parent_state_column]);
        let record = find_rows(ctx, spec.parent_table, record, state_column, None, 1).await?;
        let is_in_state = record.first().is_none_or(|record| {
            id_of(record, spec.parent_state_column) == id_of(line, spec.state_column)
        });
        if !is_in_state {
            let (records, state) = state_of(ctx, spec, line, by).await?;
            ctx.service.update_by(records, state).await?;
        }
    }
    Ok(Some(TimelineCreate {
        before,
        after,
        lock,
        side_effects: StateTransitionSideEffects::default(),
    }))
}

/// Has every line of the timeline of a record end where the next one starts.
pub(in crate::hooks) async fn put_ends_right(
    service: &PgService,
    spec: TimelineDeleteSpec,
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

/// The lines of the timeline of a record, the first first; of two that start at once, the one that
/// was written first.
async fn lines_of(
    ctx: HookContext<'_>,
    spec: TimelineDeleteSpec,
    record_id: &str,
) -> Result<Vec<PgRow>, DbError> {
    let mut lines = read(
        ctx,
        spec.timeline_table,
        object([(spec.record_column, json!(record_id))]),
        &["_id", spec.state_column, "startsAt", "endsAt", "createdAt"],
        Some(("startsAt", "DESC")),
    )
    .await?;
    lines.sort_by_key(|line| (at(line, "startsAt"), at(line, "createdAt")));
    Ok(lines)
}

/// Has each of the `lines` of a record that does not end where the next one starts end there.
async fn end_lines(
    ctx: HookContext<'_>,
    spec: TimelineDeleteSpec,
    lines: &mut [PgRow],
) -> Result<(), DbError> {
    for place in 1..lines.len() {
        let (earlier, later) = lines.split_at_mut(place);
        let (Some(line), Some(next)) = (earlier.last_mut(), later.first()) else {
            continue;
        };
        let next_starts_at = at(next, "startsAt");
        if next_starts_at.is_some() && at(line, "endsAt") != next_starts_at {
            let (timeline, end) = end_of(spec, line, next)?;
            line.extend(end.data.clone());
            ctx.service.update_by(timeline, end).await?;
        }
    }
    Ok(())
}

/// What an update of lines carries from before its write to after.
#[derive(Debug)]
struct LinesUpdate {
    /// The project and the record of each line it writes.
    lines: HashMap<Uuid, (Uuid, Uuid)>,
    /// The locks of the records whose lines it has start at another time.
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
/// it corrects is refused outside those of the lines either side of its own, and the line before
/// ends there with it. The timeline of the record is locked until then, as for a new line.
pub(super) async fn begin_update_of_lines(
    ctx: HookContext<'_>,
    spec: TimelineDeleteSpec,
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
    let (mut locks, mut line_before) = (Vec::new(), HashMap::new());
    // One that is no time is refused as it is written.
    if let Some(starts_at) = starts_at.and_then(moment_of) {
        // Each update takes the locks of its records in one order, so no two wait for each other.
        let records: BTreeSet<String> = lines.values().map(|(_, of)| of.to_string()).collect();
        for record_id in &records {
            locks.push(TimelineStateLock::acquire(spec.timeline_table, record_id).await);
        }
        for record_id in &records {
            let of_record = lines_of(ctx, spec, record_id).await?;
            let is_written =
                |line: &PgRow| id(line, "_id").is_some_and(|id| lines.contains_key(&id));
            for (place, line) in of_record.iter().enumerate() {
                if !is_written(line) || at(line, "startsAt") == Some(starts_at) {
                    continue;
                }
                let before = place.checked_sub(1).and_then(|place| of_record.get(place));
                let after = of_record.get(place + 1);
                check_corrected_start(ctx, spec, line, [before, after], starts_at).await?;
                if [before, after].into_iter().flatten().any(is_written) {
                    return refuse(CORRECT_ONE_START_AT_A_TIME_MESSAGE);
                }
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

/// Refuses that `line` starts at `starts_at` unless that is after the start of the line before it
/// and before the start of the one after it, naming the two.
async fn check_corrected_start(
    ctx: HookContext<'_>,
    spec: TimelineDeleteSpec,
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
    spec: TimelineDeleteSpec,
    line: &PgRow,
) -> Result<String, DbError> {
    let state = object([("_id", json!(id_of(line, spec.state_column)))]);
    let states = find_rows(ctx, spec.state_table, state, columns(&["name"]), None, 1).await?;
    let name = states.first().and_then(|state| state.get("name")?.as_str());
    Ok(name.unwrap_or_default().to_string())
}

/// What follows on an update of lines once `updated_ids` are written: the lines that end elsewhere
/// with them are told of, and what is measured of their records is worked out again. Answers the
/// projects they are in.
pub(super) async fn end_update_of_lines(
    ctx: HookContext<'_>,
    analytics: &dyn MeasurementAndAnalyticsSink,
    kind: MeasuredRecordKind,
    on_update: &mut OnUpdate,
    updated_ids: &[Uuid],
) -> Vec<String> {
    let Some(update) = on_update.carry_forward.take::<LinesUpdate>() else {
        return Vec::new();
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
    let mut records: BTreeMap<Uuid, BTreeSet<Uuid>> = BTreeMap::new();
    for (project, record) in updated_ids.iter().filter_map(|line| update.lines.get(line)) {
        records.entry(*project).or_default().insert(*record);
    }
    for (project, records) in &records {
        let records: Vec<Uuid> = records.iter().copied().collect();
        analytics
            .refresh_measurements_and_metrics(ctx.service, kind, *project, &records)
            .await;
    }
    records.keys().map(Uuid::to_string).collect()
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

/// The end of `line`: where `next` starts.
fn end_of(
    spec: TimelineDeleteSpec,
    line: &PgRow,
    next: &PgRow,
) -> Result<(&'static PgTableDescriptor, UpdateBy), DbError> {
    let ends_at = next.get("startsAt").cloned().unwrap_or(Value::Null);
    let end = object([("endsAt", ends_at)]);
    let end = one_row(&id_of(line, "_id"), end, InteractionProps::root());
    Ok((table(spec.timeline_table)?, end))
}

/// The state of `line` on its record, written for `by`, who changed it, and what an episode is
/// once it is resolved, or open again.
async fn state_of(
    ctx: HookContext<'_>,
    spec: TimelineDeleteSpec,
    line: &PgRow,
    by: &InteractionProps,
) -> Result<(&'static PgTableDescriptor, UpdateBy), DbError> {
    let state_id = id_of(line, spec.state_column);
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
    spec: TimelineDeleteSpec,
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
