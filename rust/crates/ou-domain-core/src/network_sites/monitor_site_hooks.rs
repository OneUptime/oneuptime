//! The site a monitor is at, whose health counts the monitor
//! (`crate::network_site_rollup::monitors`): it is rolled up again when a monitor comes to it or
//! leaves it, and when a monitor there counts otherwise than before. A change of the monitor's
//! status is followed where the status changes
//! (`ou_model_hooks::network_device_status::follow_monitor_status`).

use super::hooks::{json_uuid_field, writes};
use super::*;
use ou_db_pg::relation_id;

/// The names a write has for the site of a monitor.
const SITE_KEYS: [&str; 2] = ["siteId", "site"];

/// What else says whether a monitor counts at its site: whether it is checked, whether it is
/// archived, and the network device it stands for.
const COUNTED_BY: [&str; 5] = [
    "isArchived",
    "disableActiveMonitoring",
    "monitorSteps",
    "networkDeviceId",
    "networkDevice",
];

/// A monitor as it was before a write: itself, its project and its site.
struct MonitorAtSite {
    id: Uuid,
    project_id: Uuid,
    site_id: Option<Uuid>,
}

struct MonitorsBefore(Vec<MonitorAtSite>);

fn columns_of_site() -> Map<String, Value> {
    ["_id", "projectId", "siteId"]
        .map(|column| (column.to_string(), Value::Bool(true)))
        .into_iter()
        .collect()
}

fn monitors_in(rows: &[PgRow]) -> MonitorsBefore {
    let monitors = rows.iter().filter_map(|row| {
        Some(MonitorAtSite {
            id: json_uuid_field(row, "_id")?,
            project_id: json_uuid_field(row, "projectId")?,
            site_id: json_uuid_field(row, "siteId"),
        })
    });
    MonitorsBefore(monitors.collect())
}

/// `ModelHooks` for `"Monitor"` that keep the health of its site with it.
#[derive(Debug, Clone, Copy, Default)]
pub struct MonitorSiteHooks;

#[async_trait]
impl ModelHooks for MonitorSiteHooks {
    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        created_row: PgRow,
    ) -> Result<PgRow, DbError> {
        if let (Some(pool), Some(project)) = (
            ctx.service.primary_pool(),
            json_uuid_field(&created_row, "projectId"),
        ) {
            roll_up_sites(pool, [(project, json_uuid_field(&created_row, "siteId"))]).await;
        }
        Ok(created_row)
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if !writes(&update_by, &SITE_KEYS) && !writes(&update_by, &COUNTED_BY) {
            return Ok(OnUpdate::new(update_by));
        }
        let before = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &columns_of_site())
            .await?;
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(monitors_in(&before)),
        ))
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(MonitorsBefore(monitors)) = on_update.carry_forward.take() else {
            return Ok(());
        };
        let Some(pool) = ctx.service.primary_pool() else {
            return Ok(());
        };
        let data = &on_update.update_by.data;
        // The site they left, and the one they came to.
        let joined = relation_id::read_consistent(data, &SITE_KEYS, "Network Site")?
            .and_then(|site| Uuid::parse_str(&site).ok());
        let updated: HashSet<&Uuid> = updated_ids.iter().collect();
        let sites = monitors
            .iter()
            .filter(|monitor| updated.contains(&monitor.id))
            .flat_map(|monitor| [monitor.site_id, joined].map(|site| (monitor.project_id, site)));
        roll_up_sites(pool, sites).await;
        Ok(())
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let before = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &columns_of_site())
            .await?;
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(monitors_in(&before)),
        ))
    }

    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(MonitorsBefore(monitors)) = on_delete.carry_forward.take() else {
            return Ok(());
        };
        let Some(pool) = ctx.service.primary_pool() else {
            return Ok(());
        };
        let deleted: HashSet<&Uuid> = deleted_ids.iter().collect();
        let sites = monitors
            .iter()
            .filter(|monitor| deleted.contains(&monitor.id))
            .map(|monitor| (monitor.project_id, monitor.site_id));
        roll_up_sites(pool, sites).await;
        Ok(())
    }
}
