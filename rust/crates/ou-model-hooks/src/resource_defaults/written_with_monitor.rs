//! What is written with a new monitor, in one transaction, and what a create that goes on after
//! its server stopped finds done already.
//!
//! A monitor is never there without the probes it was given: nothing else would have it checked.
//! Its follow-up job ([`record_follow_up`]) goes with it too, and does the rest of the create
//! where the server stops, or where a step fails for a moment.

use super::*;
use crate::monitor_probe::probes_of_new_monitor;
use ou_db_pg::record_rows::RowWithRecord;

/// Where a monitor's job keeps the status it was created in. The job of a server that wrote a
/// monitor's probes after the monitor keeps nothing.
const FIRST_STATUS: &str = "firstStatusId";

/// A monitor's status history.
const STATUS_HISTORY: &str = "MonitorStatusTimeline";

/// What the status says that OneUptime recorded again for a monitor without any history
/// (`Monitor:KeepCurrentStateConsistent`). It is not the monitor's first one.
const RECORDED_AGAIN: &str = "This monitor's status history had been deleted";

/// What the create of a monitor's probe carries when it is made with the monitor.
const CREATED_WITH_ITS_MONITOR: &str = "createdWithItsMonitor";

fn status_in(monitor: &PgRow) -> Option<String> {
    monitor
        .get("currentMonitorStatusId")
        .and_then(relation_id::read)
}

/// Has a new monitor's probes and its follow-up job written with it.
///
/// # Errors
///
/// When its probes cannot be read: the monitor is not created without them.
pub(super) async fn write_with_monitor(
    ctx: HookContext<'_>,
    on_create: &mut OnCreate,
) -> Result<(), DbError> {
    let create_by = &on_create.create_by;
    let (Some(project_id), Some(monitor_id)) = (
        project_id_of(&create_by.data, &create_by.props),
        create_by.data.get("_id").and_then(relation_id::read),
    ) else {
        return Ok(());
    };
    let monitor_type = extract_str(create_by.data.get("monitorType")).unwrap_or_default();
    if is_probable_monitor(&monitor_type) {
        let selected = selected_probe_ids_from_misc_data(&create_by.misc_data_props);
        let probe_ids = resolve_probe_ids_for_new_monitor(ctx, &project_id, selected).await?;
        on_create.rows = probes_of_new_monitor(&project_id, &monitor_id, probe_ids)?;
    }
    let handed_on = json!({ FIRST_STATUS: status_in(&create_by.data) });
    let record = WorkspaceRecord::new(project_id, WorkspaceEventType::Monitor, monitor_id);
    on_create.job = record_follow_up::job_of_create(&record, create_by, handed_on);
    Ok(())
}

/// Tells of the probes that were written with a new monitor, as a create of each would have. The
/// monitor is checked either way: what goes wrong is logged.
pub(super) async fn announce_probes(ctx: HookContext<'_>, on_create: &mut OnCreate) {
    for RowWithRecord { table, data } in std::mem::take(&mut on_create.rows) {
        let id = data.get("_id").and_then(relation_id::read);
        let Some(id) = id.and_then(|id| Uuid::parse_str(&id).ok()) else {
            continue;
        };
        let mut create_by = CreateBy::new(data, root_props());
        create_by
            .misc_data_props
            .insert(CREATED_WITH_ITS_MONITOR.to_string(), Value::Bool(true));
        if let Err(error) = ctx.service.announce_create(table, id, create_by).await {
            tracing::error!(
                monitor_probe_id = %id,
                %error,
                "What follows a new monitor's probe could not all be done"
            );
        }
    }
}

/// Whether the monitor has a row in `table`, with what `asked` says beside.
async fn has_row(
    ctx: HookContext<'_>,
    table: &'static str,
    monitor_id: &str,
    asked: Option<(&str, Value)>,
) -> Result<bool, DbError> {
    let mut query = Map::from_iter([("monitorId".to_string(), json!(monitor_id))]);
    query.extend(asked.map(|(column, value)| (column.to_string(), value)));
    let found = ctx
        .service
        .count_by(table_named(table)?, query, Some(1), &root_props(), false)
        .await?;
    Ok(found.count > 0)
}

/// Whether the probes of a monitor are still to be added by a create that goes on. Only a server
/// that wrote them after the monitor left some to add, and only where it stopped before the
/// monitor's first status, which came next. One that nobody checks because somebody took its
/// probes off stays so.
pub(super) async fn misses_its_probes(
    ctx: HookContext<'_>,
    on_create: &OnCreate,
    monitor: &PgRow,
    monitor_id: &str,
) -> bool {
    let kept = on_create.resumed.as_ref();
    let were_written_with_it = kept.is_none_or(|kept| kept.get(FIRST_STATUS).is_some());
    if were_written_with_it
        || monitor.get("isNoProbeEnabledOnThisMonitor") == Some(&Value::Bool(true))
    {
        return false;
    }
    let of_its_own = json!({ "_type": "NotContains", "value": RECORDED_AGAIN });
    let of_its_own = Some(("rootCause", of_its_own));
    let came_further = async {
        Ok::<_, DbError>(
            has_row(ctx, STATUS_HISTORY, monitor_id, of_its_own).await?
                || has_row(ctx, "MonitorProbe", monitor_id, None).await?,
        )
    };
    !on_create.steps_left.or_left(
        came_further.await,
        true,
        "Whether a new monitor was given its probes could not be read",
    )
}

/// Whether no channel hears that the monitor was created: where the create that goes on is one of
/// long ago.
pub(super) fn is_quiet(on_create: &OnCreate) -> bool {
    let kept = on_create.resumed.as_ref();
    kept.and_then(|kept| kept.get(record_follow_up::IS_QUIET)) == Some(&Value::Bool(true))
}

/// The status a new monitor's history is to begin with; none when that is in it already. A create
/// that goes on may find the monitor in another status than it was created in.
pub(super) async fn first_status_to_write(
    ctx: HookContext<'_>,
    on_create: &OnCreate,
    monitor: &PgRow,
    monitor_id: &str,
) -> Option<String> {
    let Some(kept) = &on_create.resumed else {
        return status_in(&on_create.create_by.data).or_else(|| status_in(monitor));
    };
    let first = kept.get(FIRST_STATUS).and_then(relation_id::read);
    // Where the first one is not known, whatever is in the history may have come after it.
    let since_when = first.as_ref().and(first_status_starts_at(monitor));
    let from_then = since_when.map(|at| {
        let until_then = json!({ "_type": "LessThanOrEqual", "value": at });
        ("startsAt", until_then)
    });
    let is_written = on_create.steps_left.or_left(
        has_row(ctx, STATUS_HISTORY, monitor_id, from_then).await,
        true,
        "Whether a new monitor's first status is in its history could not be read",
    );
    if is_written {
        return None;
    }
    first.or_else(|| status_in(monitor))
}

/// When a monitor's first status starts: as it is created, to the millisecond.
pub(super) fn first_status_starts_at(monitor: &PgRow) -> Option<String> {
    let created_at = parse_timestamp(monitor.get("createdAt"))?;
    Some(created_at.to_rfc3339_opts(SecondsFormat::Millis, true))
}
