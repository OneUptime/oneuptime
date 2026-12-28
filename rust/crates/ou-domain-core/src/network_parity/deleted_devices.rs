//! The monitors OneUptime made for network devices that are about to be deleted
//! (`NetworkDeviceService.onBeforeDelete`). The database keeps a device while a monitor made for
//! it is there, so that no device takes a running monitor away with it unseen: the monitors go
//! first, each through the monitors' own delete.

use crate::network_alert_policy_engine::PolicyEngine;
use ou_db_pg::{find_table, DbError, DeleteBy, InteractionProps, PgService};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::BTreeMap;
use uuid::Uuid;

/// The most monitors one delete takes.
const MONITORS_PER_DELETE: usize = 1_000;

const MAY_NOT_DELETE_EVERY_MONITOR: &str = "You do not have permission to delete every auto-provisioned monitor linked to this Network Device.";
const NOT_EVERY_MONITOR_WAS_DELETED: &str =
    "Could not delete every auto-provisioned monitor linked to this Network Device.";

/// Deletes the monitors made for the devices of `device_ids`, by project, for the caller
/// `props` who is deleting those devices.
///
/// A policy's monitors go as OneUptime itself: nobody chose them one by one, so nobody needs
/// permission on each of them. The others - an auto-import rule's, "Add Monitor"'s - go as the
/// caller, who must be allowed to delete every one of them, of every device: one that is refused
/// refuses the whole delete, before the first monitor is gone.
pub(super) async fn delete_monitors_made_for_devices(
    (service, pool): (&PgService, &PgPool),
    policies: &PolicyEngine<'_>,
    props: &InteractionProps,
    device_ids: &BTreeMap<Uuid, Vec<Uuid>>,
) -> Result<(), DbError> {
    let monitors = find_table("Monitor").ok_or_else(|| DbError::NotFound("Monitor".to_string()))?;
    let only_id = Map::from_iter([("_id".to_string(), Value::Bool(true))]);
    let mut allowed: Vec<DeleteBy> = Vec::new();
    for (project_id, device_ids) in device_ids {
        let mut props = props.clone();
        props.tenant_id = Some(project_id.to_string());
        for ids in monitors_no_policy_owns(pool, *project_id, device_ids)
            .await?
            .chunks(MONITORS_PER_DELETE)
        {
            let mut query = Map::new();
            let ids_text: Vec<String> = ids.iter().map(Uuid::to_string).collect();
            query.insert(
                "_id".to_string(),
                json!({ "_type": "Includes", "value": ids_text }),
            );
            let mut delete = DeleteBy::new(query, props.clone());
            delete.limit = u32::try_from(ids.len()).unwrap_or(u32::MAX);
            let found = service
                .find_rows_and_hold_delete_to_them(monitors, &mut delete, &only_id)
                .await;
            let may_delete = match found {
                Ok(rows) => rows.len(),
                // Not one: the caller may delete no monitors at all.
                Err(DbError::NotAuthorized(_)) => 0,
                Err(error) => return Err(error),
            };
            if may_delete < ids.len() {
                return Err(DbError::NotAuthorized(
                    MAY_NOT_DELETE_EVERY_MONITOR.to_string(),
                ));
            }
            allowed.push(delete);
        }
    }

    for (project_id, device_ids) in device_ids {
        policies
            .delete_policy_monitors_of_devices(*project_id, device_ids)
            .await?;
    }
    if allowed.is_empty() {
        return Ok(());
    }
    for delete in allowed {
        service.delete_by(monitors, delete).await?;
    }
    for (project_id, device_ids) in device_ids {
        let left = monitors_no_policy_owns(pool, *project_id, device_ids).await?;
        if !left.is_empty() {
            return Err(DbError::NotAuthorized(
                NOT_EVERY_MONITOR_WAS_DELETED.to_string(),
            ));
        }
    }
    Ok(())
}

/// The monitors made for `device_ids` that are no policy's.
async fn monitors_no_policy_owns(
    pool: &PgPool,
    project_id: Uuid,
    device_ids: &[Uuid],
) -> Result<Vec<Uuid>, DbError> {
    sqlx::query_scalar(
        r#"SELECT "_id" FROM "Monitor"
           WHERE "projectId" = $1 AND "autoProvisionedNetworkDeviceId" = ANY($2)
             AND "networkAlertPolicyId" IS NULL AND "deletedAt" IS NULL
           ORDER BY "_id" ASC"#,
    )
    .bind(project_id)
    .bind(device_ids)
    .fetch_all(pool)
    .await
    .map_err(|error| DbError::Database(error.to_string()))
}
