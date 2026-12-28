//! Which network device a monitor checks: worked out when it is made, and again when its probes
//! or its address change. What Node's `MonitorService` has `MonitorDeviceLink` do, and its
//! `MonitorProbeService` has `MonitorTieOnProbeChange` do.
//!
//! Two sites can each have a 10.0.0.5, so the device at the address a monitor checks is the one
//! its probes see there. A probe added to the monitor, taken off it or exchanged for another can
//! make it another device. Switching a probe off or on changes nothing: it is the monitor's
//! still.

use super::*;
use crate::monitors_probes::{
    follow_probes_of, tie_after_address_change, tie_new_monitor, MonitorBeforeWrite, AUTOMATIC_TIE,
};

/// What marks the rows a new monitor is created with, in what `ou-model-hooks` hands on with
/// them. They are written one by one, and what the first of them sees is not what they all do:
/// [`NewMonitorTieHooks`] works the tie out once, when they are all there.
const CREATED_WITH_ITS_MONITOR: &str = "createdWithItsMonitor";

/// The rows a write found, each with the monitor it is of.
struct RowsOfMonitors(Vec<(Uuid, Uuid)>);

impl RowsOfMonitors {
    fn read<'a>(rows: impl Iterator<Item = &'a PgRow>) -> Self {
        Self(
            rows.filter_map(|row| Some((id_in(row, "_id")?, id_in(row, "monitorId")?)))
                .collect(),
        )
    }

    /// Follows the monitors of the rows that were `written`.
    async fn follow(self, service: &PgService, written: &[Uuid]) {
        let written: HashSet<Uuid> = written.iter().copied().collect();
        let monitors: Vec<Uuid> = self
            .0
            .into_iter()
            .filter_map(|(row, monitor)| written.contains(&row).then_some(monitor))
            .collect();
        follow_probes_of(service, &monitors).await;
    }
}

fn id_in(row: &PgRow, column: &str) -> Option<Uuid> {
    let id = row.get(column).and_then(relation_id::read)?;
    Uuid::parse_str(id.trim()).ok()
}

fn columns<const N: usize>(names: [&str; N]) -> Map<String, Value> {
    Map::from_iter(names.map(|name| (name.to_string(), json!(true))))
}

/// Has a monitor's network device follow its probes.
#[derive(Debug, Clone, Copy, Default)]
pub struct MonitorProbeTieFollowUpHooks;

#[async_trait]
impl ModelHooks for MonitorProbeTieFollowUpHooks {
    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let CreateBy {
            props,
            misc_data_props,
            ..
        } = &on_create.create_by;
        let is_marked = misc_data_props.get(CREATED_WITH_ITS_MONITOR) == Some(&json!(true));
        if !(props.is_root && is_marked) {
            follow_probes_of(ctx.service, id_in(&created, "monitorId").as_slice()).await;
        }
        Ok(created)
    }

    /// The monitors whose row is given another probe, with the update held to the rows read.
    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let probe = relation_id::read_consistent(&update_by.data, &["probeId", "probe"], "Probe")?;
        let Some(probe) = probe else {
            return Ok(OnUpdate::new(update_by));
        };
        let select = columns(["_id", "monitorId", "probeId"]);
        let rows = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
            .await?;
        let has_it = |row: &&PgRow| {
            let had = row.get("probeId").and_then(relation_id::read);
            had.is_some_and(|had| had.trim().eq_ignore_ascii_case(probe.trim()))
        };
        let given_another = RowsOfMonitors::read(rows.iter().filter(|row| !has_it(row)));
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(given_another),
        ))
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if let Some(rows) = on_update.carry_forward.take::<RowsOfMonitors>() {
            rows.follow(ctx.service, updated_ids).await;
        }
        Ok(())
    }

    /// The monitors the rows are of, read while they are there, with the delete held to them.
    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let select = columns(["_id", "monitorId"]);
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
            .await?;
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(RowsOfMonitors::read(rows.iter())),
        ))
    }

    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if let Some(rows) = on_delete.carry_forward.take::<RowsOfMonitors>() {
            rows.follow(ctx.service, deleted_ids).await;
        }
        Ok(())
    }

    async fn on_hard_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        self.on_delete_success(ctx, on_delete, deleted_ids).await
    }
}

/// Ties a new monitor to the network device that its probes see at the address it checks, once
/// the probes it is created with are its own. Node works this out before it writes the monitor
/// (`MonitorDeviceLink.findDeviceOfNewMonitor`). A monitor that is given another address goes
/// with it to the device there.
#[derive(Debug, Clone, Copy, Default)]
pub struct NewMonitorTieHooks;

#[async_trait]
impl ModelHooks for NewMonitorTieHooks {
    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        mut created: PgRow,
    ) -> Result<PgRow, DbError> {
        // Somebody picked its device, or it was made for one.
        let has_device = ["networkDeviceId", "autoProvisionedNetworkDeviceId"]
            .iter()
            .any(|column| id_in(&created, column).is_some());
        let monitor = id_in(&created, "_id").filter(|_| !has_device);
        if let Some(monitor) = monitor {
            if let Some(device) = tie_new_monitor(ctx.service, monitor).await {
                created.insert("networkDeviceId".to_string(), json!(device));
                created.insert("networkDeviceTieSource".to_string(), json!(AUTOMATIC_TIE));
            }
        }
        Ok(created)
    }

    /// One monitor's edit, a form's, that names no device itself: each of several would go to a
    /// device of its own. One made for its device stays that device's.
    async fn on_update_permitted(
        &self,
        ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        let writes = |column: &str| update_by.data.contains_key(column);
        if !writes("monitorSteps") || writes("networkDeviceId") || writes("networkDevice") {
            return Ok(());
        }
        let Some(pool) = ctx.service.primary_pool() else {
            return Ok(());
        };
        let select = columns([
            "_id",
            "projectId",
            "monitorType",
            "monitorSteps",
            "networkDeviceId",
            "autoProvisionedNetworkDeviceId",
        ]);
        let rows = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, update_by, &select)
            .await?;
        let [stored] = rows.as_slice() else {
            return Ok(());
        };
        let (Some(id), Some(project), Some(device), None) = (
            id_in(stored, "_id"),
            id_in(stored, "projectId"),
            id_in(stored, "networkDeviceId"),
            id_in(stored, "autoProvisionedNetworkDeviceId"),
        ) else {
            return Ok(());
        };
        let type_in = |row: &PgRow| Some(row.get("monitorType")?.as_str()?.to_string());
        let written_type = type_in(&update_by.data).filter(|written| !written.is_empty());
        let monitor = MonitorBeforeWrite {
            id,
            project,
            monitor_type: &written_type.or_else(|| type_in(stored)).unwrap_or_default(),
            steps: stored.get("monitorSteps"),
            device,
        };
        let tie = tie_after_address_change(pool, &monitor, update_by.data.get("monitorSteps"))
            .await
            .map_err(|error| DbError::Database(error.to_string()))?;
        if let Some(device) = tie {
            let set = &mut update_by.server_set_columns;
            set.insert("networkDeviceId".to_string(), json!(device));
            set.insert("networkDeviceTieSource".to_string(), json!(AUTOMATIC_TIE));
        }
        Ok(())
    }
}
