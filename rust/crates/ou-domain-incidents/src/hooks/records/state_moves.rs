//! What a line of a state timeline moves: the line before it ends where it starts, and its record
//! takes the state of a line that does not end.
//!
//! Both are written in the transaction that writes the line ([`OnCreate::updates`]), so a record
//! and its timeline never name two states. A line that stands without them, as earlier versions
//! could leave one, gets them when its create is gone on with ([`go_on_with_line`]).

use super::*;
use crate::hooks::state_steps::job_of_line;
use ou_schema_ir::PgTableDescriptor;
use std::cmp::Reverse;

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
    let mut lines = read(
        ctx,
        spec.timeline_table,
        object([(spec.record_column, json!(record_id))]),
        &["_id", spec.state_column, "startsAt", "endsAt", "createdAt"],
        Some(("startsAt", "DESC")),
    )
    .await?;
    let at = |line: &PgRow, column: &str| line.get(column).and_then(moment_of);
    // The latest first; of two that start at once, the one that was written last.
    lines.sort_by_key(|line| Reverse((at(line, "startsAt"), at(line, "createdAt"))));
    let Some(place) = lines.iter().position(|one| id_of(one, "_id") == line_id) else {
        return Ok(None);
    };
    let mut from_line = lines.split_off(place).into_iter();
    let (stands, before, after) = (from_line.next(), from_line.next(), lines.pop());
    line.extend(stands.unwrap_or_default());

    for (earlier, later) in [
        (before.as_ref(), Some(&*line)),
        (Some(&*line), after.as_ref()),
    ] {
        let (Some(earlier), Some(later)) = (earlier, later) else {
            continue;
        };
        if at(earlier, "endsAt") != at(later, "startsAt") {
            let (timeline, end) = end_of(spec, earlier, later)?;
            ctx.service.update_by(timeline, end).await?;
        }
    }
    if let Some(after) = &after {
        let ends_at = after.get("startsAt").cloned().unwrap_or(Value::Null);
        line.insert("endsAt".to_string(), ends_at);
    }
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
    let states = spec.state_table.filter(|_| spec.updates_resolved_at);
    if let Some((states, project_id)) = states.zip(project_of(line, by.tenant_id.as_deref())) {
        let states = project_states_for_table(ctx, states, &project_id).await?;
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
