//! PostgreSQL queries for SLO record states, open records, resolution, and monitor maintenance.

use super::*;

/// The table `name`.
pub(in super::super) fn record_table(name: &str) -> Result<&'static PgTableDescriptor, String> {
    find_table(name).ok_or_else(|| format!("No table is named {name}."))
}

/// Where an SLO's alerts and incidents are found and resolved: the records' service, whose
/// hooks move a record when its state timeline grows, and the pool reads go through. The
/// evaluation's, and the SLO, burn rate rule and policy tier hooks' (`SloRecordSourceSettings`).
#[derive(Clone, Copy)]
pub(crate) struct SloRecordsDb<'a> {
    /// The records' service, hooks and all.
    pub(crate) service: &'a PgService,
    /// The primary database.
    pub(crate) pool: &'a PgPool,
    /// Leaves out what was resolved at that moment or later, and is open: somebody opened it again.
    pub(crate) not_resolved_since: Option<DateTime<Utc>>,
}

impl<'a> SloRecordsDb<'a> {
    /// The evaluation's.
    pub(in super::super) fn of(deps: &'a ExecutorDeps) -> Self {
        Self {
            service: &deps.service,
            pool: &deps.pool,
            not_resolved_since: None,
        }
    }
}

/// The project's states of `output`'s records, as Node's `ResolvedStateUtil` tells them
/// apart: the resolved state is the first state from the top flagged resolved, and every
/// state at or below it is resolved.
#[derive(Debug, Default)]
pub(in super::super) struct RecordStates {
    pub(in super::super) resolved: Option<Uuid>,
    pub(in super::super) unresolved: Vec<Uuid>,
}

pub(in super::super) async fn record_states(
    db: SloRecordsDb<'_>,
    output: SloOutput,
    project_id: Uuid,
) -> Result<RecordStates, String> {
    let state_table = output.state_table();
    let definition = state_order::state_list_of_table(state_table)
        .ok_or_else(|| format!("No state list is defined for {state_table}."))?;
    let select: Map<String, Value> = [
        "_id",
        "order",
        "createdAt",
        "isCreatedState",
        "isAcknowledgedState",
        "isResolvedState",
    ]
    .into_iter()
    .map(|column| (column.to_string(), Value::Bool(true)))
    .collect();
    let found = db
        .service
        .find_by(
            record_table(state_table)?,
            Map::from_iter([("projectId".to_string(), json!(project_id.to_string()))]),
            Some(&select),
            None,
            0,
            500,
            &InteractionProps::root(),
            false,
        )
        .await
        .map_err(|err| format!("Failed to read the project's {state_table} rows: {err}"))?;
    let rows: Vec<state_order::StateListRow> = found
        .rows
        .iter()
        .map(|row| state_order::to_state_list_row(definition, row))
        .collect();
    let resolved = state_order::built_in_row(&rows, "isResolvedState")
        .and_then(|row| Uuid::parse_str(&row.id).ok());
    let unresolved = state_order::sort_rows(&rows)
        .into_iter()
        .filter(|row| {
            !row.has("isResolvedState")
                && state_order::reached_built_in(definition, &rows, row) != Some("isResolvedState")
        })
        .filter_map(|row| Uuid::parse_str(&row.id).ok())
        .collect();
    Ok(RecordStates {
        resolved,
        unresolved,
    })
}

/// The open records of `output` with `fingerprint`: those in a state above the project's
/// resolved one.
pub(in super::super) async fn open_slo_records(
    db: SloRecordsDb<'_>,
    output: SloOutput,
    project_id: Uuid,
    fingerprint: &str,
    unresolved: &[Uuid],
) -> Result<Vec<Uuid>, String> {
    if unresolved.is_empty() {
        return Ok(Vec::new());
    }
    let kind = output.kind();
    let sql = format!(
        r#"SELECT r."_id" FROM "{}" r
           WHERE r."projectId" = $1 AND r."seriesFingerprint" = $2 AND r."{}" = ANY($3)
             AND r."deletedAt" IS NULL
             AND NOT EXISTS (
                 SELECT 1 FROM "{}" t
                 WHERE t."{}" = r."_id" AND t."createdAt" >= $4 AND t."{}" <> ALL($3))
           ORDER BY r."createdAt" ASC, r."_id" ASC"#,
        kind.table(),
        kind.current_state_column(),
        kind.timeline_table(),
        kind.timeline_record_column(),
        kind.timeline_state_column()
    );
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(project_id)
        .bind(fingerprint)
        .bind(unresolved)
        .bind(db.not_resolved_since)
        .fetch_all(db.pool)
        .await
        .map_err(|err| format!("Failed to read the open SLO {}s: {err}", output.noun()))
}

/// The series of SLOs that have a record of `output` open, each with its project.
pub(crate) async fn open_slo_series(
    pool: &PgPool,
    output: SloOutput,
) -> Result<Vec<(Uuid, String)>, sqlx::Error> {
    let kind = output.kind();
    let sql = format!(
        r#"SELECT DISTINCT r."projectId", r."seriesFingerprint" FROM "{}" r
           JOIN "{}" s ON s."_id" = r."{}" AND NOT s."isResolvedState"
           WHERE r."seriesFingerprint" LIKE 'slo:%' AND r."deletedAt" IS NULL"#,
        kind.table(),
        output.state_table(),
        kind.current_state_column()
    );
    sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .fetch_all(pool)
        .await
}

/// The one open record of `output` a source may have, found by its fingerprint
/// (`findOpenSloRecordAlert`, `findOpenSloRecordIncident`).
pub(in super::super) async fn find_open_slo_record(
    db: SloRecordsDb<'_>,
    output: SloOutput,
    project_id: Uuid,
    fingerprint: &str,
) -> Result<Option<Uuid>, String> {
    let states = record_states(db, output, project_id).await?;
    Ok(
        open_slo_records(db, output, project_id, fingerprint, &states.unresolved)
            .await?
            .into_iter()
            .next(),
    )
}

/// Resolves every open record of `output` with `fingerprint`, saying `root_cause`
/// (`resolveOpenAlertsByFingerprint`, `resolveOpenIncidentsByFingerprint`): a state timeline
/// row into the project's resolved state, through its service, whose hooks move the record.
/// One that is resolved already - a race with a hook resolving it too - is left alone; one
/// that fails costs the others nothing, and the first failure is the answer.
pub(crate) async fn resolve_open_slo_records(
    db: SloRecordsDb<'_>,
    output: SloOutput,
    project_id: Uuid,
    fingerprint: &str,
    root_cause: &str,
    source_description: &str,
) -> Result<(), String> {
    let states = record_states(db, output, project_id).await?;
    let open = open_slo_records(db, output, project_id, fingerprint, &states.unresolved).await?;
    if open.is_empty() {
        return Ok(());
    }
    // Read only once something is open: a project with nothing open needs no resolved state.
    let resolved = states
        .resolved
        .ok_or_else(|| "No resolved state found for the project".to_string())?;
    let kind = output.kind();
    let timeline = record_table(kind.timeline_table())?;
    let mut first_error = None;
    for record_id in open {
        let mut data = Map::new();
        data.insert(
            kind.timeline_record_column().to_string(),
            json!(record_id.to_string()),
        );
        data.insert(
            kind.timeline_state_column().to_string(),
            json!(resolved.to_string()),
        );
        data.insert("projectId".to_string(), json!(project_id.to_string()));
        data.insert("rootCause".to_string(), json!(root_cause));
        match db
            .service
            .create(timeline, data, &InteractionProps::root(), Vec::new())
            .await
        {
            Ok(_) => {}
            Err(DbError::BadData(message)) if message == kind.same_state_message() => {
                tracing::debug!(
                    "{record_id} - {} already in resolved state; skipping duplicate state timeline (concurrent race).",
                    kind.table()
                );
            }
            Err(err) => {
                tracing::error!(
                    project_id = %project_id,
                    "Error resolving open {} {record_id} for {source_description}: {err}",
                    output.noun()
                );
                first_error.get_or_insert(format!(
                    "Failed to resolve {} {record_id}: {err}",
                    output.noun()
                ));
            }
        }
    }
    first_error.map_or(Ok(()), Err)
}

/// Whether a monitor of the SLO is attached to a scheduled maintenance event in progress -
/// in its project's ongoing state, or a state of its own placed between ongoing and ended
/// (`isAnySloMonitorUnderOngoingMaintenance`). Never for a request SLI, which measures no
/// monitors.
pub(in super::super) async fn is_any_slo_monitor_under_ongoing_maintenance(
    ctx: &RecordContext<'_>,
) -> Result<bool, String> {
    if !ctx.measures_monitors {
        return Ok(false);
    }
    let state_ids: Vec<Uuid> =
        resolve_in_progress_maintenance_state_ids(&ctx.deps.service, &ctx.project_id.to_string())
            .await
            .map_err(|err| format!("Failed to read the in-progress maintenance states: {err}"))?
            .iter()
            .filter_map(|id| Uuid::try_parse(id).ok())
            .collect();
    if state_ids.is_empty() {
        return Ok(false);
    }
    sqlx::query_scalar(
        r#"SELECT EXISTS (
               SELECT 1
               FROM "ScheduledMaintenance" sm
               JOIN "ScheduledMaintenanceMonitor" smm ON smm."scheduledMaintenanceId" = sm."_id"
               JOIN "ServiceLevelObjectiveMonitor" slom ON slom."monitorId" = smm."monitorId"
               WHERE sm."projectId" = $1 AND sm."deletedAt" IS NULL
                 AND sm."currentScheduledMaintenanceStateId" = ANY($2)
                 AND slom."serviceLevelObjectiveId" = $3
           )"#,
    )
    .bind(ctx.project_id)
    .bind(&state_ids)
    .bind(ctx.slo_id)
    .fetch_one(&ctx.deps.pool)
    .await
    .map_err(|err| {
        format!(
            "Failed to read the maintenance of SLO {}'s monitors: {err}",
            ctx.slo_id
        )
    })
}
