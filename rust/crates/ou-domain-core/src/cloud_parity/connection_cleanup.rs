//! Disable and delete cleanup hooks for `NetworkControllerConnection` and
//! `DeviceManagementConnection` (`A5-T2-17`, matching Node's
//! `NetworkControllerConnectionService`, `DeviceManagementConnectionService`,
//! `NetworkDeviceService.forgetControllerReadings`, and
//! `DeviceManagementConnectionAlerts`).

use super::*;
use crate::monitors_parity::{extract_auto_resolve_templates, resolve_monitor_records_with_causes};
use ou_db_pg::{find_table, PgService};

/// Attribute key carrying the device management connection UUID on metric queries.
const MANAGED_DEVICE_CONNECTION_ID_ATTR: &str = "oneuptime.managed_device.connection.id";

/// Metrics a device management connection writes about itself
/// (`MANAGED_DEVICE_CONNECTION_METRIC_NAMES`).
const MANAGED_DEVICE_CONNECTION_METRIC_NAMES: &[&str] =
    &["oneuptime.managed_device.connection.read.age"];

/// Metrics a device management connection writes for its devices
/// (`MANAGED_DEVICE_READING_METRIC_NAMES`).
const MANAGED_DEVICE_READING_METRIC_NAMES: &[&str] = &[
    "oneuptime.managed_device.check_in.age",
    "oneuptime.managed_device.security_patch.age",
    "oneuptime.managed_device.battery.level",
    "oneuptime.managed_device.battery.charging",
    "oneuptime.managed_device.storage.used",
];

/// Gray500 (`#6b7280`) matching Node `DeviceManagementConnectionAlerts`.
const MONITOR_FEED_GRAY_500: &str = "#6b7280";

/// Carry-forward payload for `NetworkControllerConnectionHooks::on_before_delete`.
pub(super) struct NetworkControllerDeleteCarry {
    pub(super) connections: Vec<(Uuid, Uuid)>,
}

/// Snapshot of a `DeviceManagementConnection` that was turned off or deleted
/// (`DeviceManagementConnectionGone`).
#[derive(Debug, Clone)]
pub(super) struct DeviceManagementConnectionGone {
    pub(super) connection_id: Uuid,
    pub(super) project_id: Uuid,
    pub(super) name: Option<String>,
    pub(super) provider: Option<String>,
}

/// Carry-forward payload for `DeviceManagementConnectionHooks::on_before_update`.
pub(super) struct DeviceManagementUpdateCarry {
    pub(super) turned_off: Vec<DeviceManagementConnectionGone>,
}

/// Carry-forward payload for `DeviceManagementConnectionHooks::on_before_delete`.
pub(super) struct DeviceManagementDeleteCarry {
    pub(super) connections: Vec<DeviceManagementConnectionGone>,
}

/// What a monitor's steps read of one device management connection
/// (`MonitorConnectionReads` in `ManagedDeviceAlertScope.ts`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MonitorConnectionReads {
    pub reads_this_connection_alone: bool,
    pub reads_connection_reading: bool,
    pub reads_device_readings: bool,
}

/// Human-readable title for a device management provider when a connection has no custom name.
fn device_management_provider_title(provider: Option<&str>) -> &'static str {
    match provider
        .map(str::trim)
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "intune" => "Microsoft Intune",
        "workspaceone" | "workspace-one" => "Omnissa Workspace ONE",
        "soti" => "SOTI MobiControl",
        _ => "Esper",
    }
}

fn connection_display_name(connection: &DeviceManagementConnectionGone) -> String {
    let trimmed = connection.name.as_deref().map(str::trim).unwrap_or("");
    if trimmed.is_empty() {
        device_management_provider_title(connection.provider.as_deref()).to_string()
    } else {
        trimmed.to_string()
    }
}

/// Escapes inline markdown characters for interpolated names in feed/root-cause copy.
fn escape_markdown_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        if matches!(
            ch,
            '\\' | '`' | '*' | '_' | '{' | '}' | '[' | ']' | '(' | ')' | '#' | '+' | '!' | '|'
        ) {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

/// Formats `whoDidIt` for root causes and monitor feed entries (matching Node `FeedMarkdown`).
async fn format_actor_label(pool: &PgPool, user_id: Option<Uuid>) -> Option<String> {
    let uid = user_id?;
    let row = sqlx::query(
        r#"SELECT "name", "email" FROM "User" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(uid)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten()?;
    let name: String = row
        .try_get::<Option<String>, _>("name")
        .ok()
        .flatten()
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    let email: String = row
        .try_get::<Option<String>, _>("email")
        .ok()
        .flatten()
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    if !name.is_empty() && !email.is_empty() {
        Some(format!(
            "**{}** ({})",
            escape_markdown_text(&name),
            escape_markdown_text(&email)
        ))
    } else if !name.is_empty() {
        Some(format!("**{}**", escape_markdown_text(&name)))
    } else if !email.is_empty() {
        Some(escape_markdown_text(&email))
    } else {
        None
    }
}

/// Root cause recorded when a connection is turned off (`DeviceManagementConnectionAlerts.getTurnedOffRootCause`).
pub fn device_management_turned_off_root_cause(
    connection_name: &str,
    turned_off_by: Option<&str>,
) -> String {
    let escaped = escape_markdown_text(connection_name);
    let lead = match turned_off_by.map(str::trim).filter(|s| !s.is_empty()) {
        Some(actor) => {
            format!("{actor} turned off the device management connection **{escaped}**.")
        }
        None => format!("The device management connection **{escaped}** was turned off."),
    };
    format!(
        "{lead} Nothing reads a connection while it is off, so none of its reads is overdue, and this was resolved. If the connection is turned back on and its reads still fail, its monitor opens a new one."
    )
}

/// Root cause recorded when a connection is deleted (`DeviceManagementConnectionAlerts.getDeletedRootCause`).
pub fn device_management_deleted_root_cause(
    connection_name: &str,
    deleted_by: Option<&str>,
) -> String {
    let escaped = escape_markdown_text(connection_name);
    let lead = match deleted_by.map(str::trim).filter(|s| !s.is_empty()) {
        Some(actor) => format!(
            "{actor} deleted the device management connection **{escaped}**, and its devices with it."
        ),
        None => format!(
            "The device management connection **{escaped}** was deleted, and its devices with it."
        ),
    };
    format!(
        "{lead} Nothing is read for the monitor that opened this any more, so its monitoring was turned off, and this was resolved."
    )
}

/// Monitor feed entry recorded when a monitor is turned off because its deleted connection was all it read.
pub fn device_management_deleted_monitor_feed_markdown(
    connection_name: &str,
    deleted_by: Option<&str>,
) -> String {
    let escaped = escape_markdown_text(connection_name);
    let lead = match deleted_by.map(str::trim).filter(|s| !s.is_empty()) {
        Some(actor) => format!(
            "{actor} deleted the device management connection **{escaped}** this monitor reads, and its devices with it."
        ),
        None => format!(
            "The device management connection **{escaped}** this monitor reads was deleted, and its devices with it."
        ),
    };
    format!(
        "🔌 **Monitoring was turned off: nothing is read for this monitor any more.**\n\n{lead} Its open incidents and alerts that were set to resolve on their own were resolved. To watch the devices again, connect their device manager on Inventory, Managed Devices, and set up its alerts."
    )
}

fn read_connection_ids_from_query(query: &Value) -> Vec<String> {
    let Some(attributes) = query
        .get("metricQueryData")
        .and_then(|v| v.get("filterData"))
        .and_then(|v| v.get("attributes"))
        .and_then(Value::as_object)
    else {
        return Vec::new();
    };
    let Some(value) = attributes.get(MANAGED_DEVICE_CONNECTION_ID_ATTR) else {
        return Vec::new();
    };
    match value {
        Value::String(s) => {
            if s.is_empty() {
                Vec::new()
            } else {
                vec![s.clone()]
            }
        }
        Value::Array(items) => items
            .iter()
            .filter_map(|item| match item {
                Value::String(s) if !s.is_empty() => Some(s.clone()),
                Value::Number(n) => Some(n.to_string()),
                _ => None,
            })
            .collect(),
        Value::Object(obj) => obj
            .get("value")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| match item {
                        Value::String(s) if !s.is_empty() => Some(s.clone()),
                        Value::Number(n) => Some(n.to_string()),
                        _ => None,
                    })
                    .collect()
            })
            .unwrap_or_default(),
        _ => Vec::new(),
    }
}

fn extract_step_query_configs(step: &Value) -> Option<&[Value]> {
    let step_data = step
        .get("value")
        .and_then(|v| v.get("data").or(Some(v)))
        .or_else(|| step.get("data"))
        .unwrap_or(step);
    let metric_monitor = step_data.get("metricMonitor")?;
    let view = metric_monitor
        .get("metricViewConfig")
        .or_else(|| metric_monitor.get("value").and_then(|v| v.get("metricViewConfig")))?;
    view.get("queryConfigs").and_then(Value::as_array).map(Vec::as_slice)
}

/// Evaluates what a Metrics monitor's steps read of `connection_id`
/// (`ManagedDeviceAlertScope.getMonitorConnectionReads`).
pub fn get_monitor_connection_reads(
    monitor_steps: Option<&Value>,
    connection_id: &str,
) -> MonitorConnectionReads {
    let mut reads = MonitorConnectionReads::default();
    let Some(steps_root) = monitor_steps else {
        return reads;
    };
    let steps_container = steps_root
        .get("value")
        .or_else(|| steps_root.get("data"))
        .unwrap_or(steps_root);
    let Some(steps) = steps_container
        .get("monitorStepsInstanceArray")
        .and_then(Value::as_array)
    else {
        return reads;
    };
    if steps.is_empty() {
        return reads;
    }

    let mut is_alone = true;
    for step in steps {
        let queries = extract_step_query_configs(step).unwrap_or(&[]);
        if queries.is_empty() {
            is_alone = false;
            continue;
        }
        for query in queries {
            let metric_name = query
                .get("metricQueryData")
                .and_then(|v| v.get("filterData"))
                .and_then(|v| v.get("metricName"))
                .and_then(Value::as_str);
            let connection_ids = read_connection_ids_from_query(query);
            let names_this = connection_ids
                .iter()
                .any(|id| id.eq_ignore_ascii_case(connection_id));
            let is_connection_reading = metric_name
                .is_some_and(|name| MANAGED_DEVICE_CONNECTION_METRIC_NAMES.contains(&name));
            let is_device_reading = metric_name
                .is_some_and(|name| MANAGED_DEVICE_READING_METRIC_NAMES.contains(&name));

            if names_this && is_connection_reading {
                reads.reads_connection_reading = true;
            }
            if names_this && is_device_reading {
                reads.reads_device_readings = true;
            }
            if !(is_connection_reading || is_device_reading)
                || connection_ids.len() != 1
                || !names_this
            {
                is_alone = false;
            }
        }
    }
    reads.reads_this_connection_alone = is_alone;
    reads
}

struct CandidateMonitor {
    id: Uuid,
    monitor_steps: Option<Value>,
    disable_active_monitoring: bool,
    reads: MonitorConnectionReads,
}

async fn find_monitors_of_connection(
    pool: &PgPool,
    project_id: Uuid,
    connection_id: Uuid,
) -> Result<Vec<CandidateMonitor>, sqlx::Error> {
    let conn_id_str = connection_id.to_string();
    let pattern = format!("%{conn_id_str}%");
    let rows = sqlx::query(
        r#"SELECT "_id", "monitorSteps", COALESCE("disableActiveMonitoring", FALSE) AS "disableActiveMonitoring"
           FROM "Monitor"
           WHERE "projectId" = $1
             AND "monitorType" = 'Metrics'
             AND "deletedAt" IS NULL
             AND "monitorSteps"::text ILIKE $2
           LIMIT 1000"#,
    )
    .bind(project_id)
    .bind(&pattern)
    .fetch_all(pool)
    .await?;

    let mut out = Vec::new();
    for row in rows {
        let id: Uuid = row.try_get("_id")?;
        let steps: Option<Value> = row.try_get("monitorSteps")?;
        let disabled: bool = row.try_get("disableActiveMonitoring")?;
        let reads = get_monitor_connection_reads(steps.as_ref(), &conn_id_str);
        if reads.reads_connection_reading || reads.reads_device_readings {
            out.push(CandidateMonitor {
                id,
                monitor_steps: steps,
                disable_active_monitoring: disabled,
                reads,
            });
        }
    }
    Ok(out)
}

/// Forgets Meraki controller readings attached to project `NetworkDevice` rows and refreshes
/// their derived manufacturer (`NetworkDeviceService.forgetControllerReadings`).
pub async fn forget_network_controller_readings(
    pool: &PgPool,
    project_id: Uuid,
    connection_id: Uuid,
) -> Result<usize, sqlx::Error> {
    let conn_id_str = connection_id.to_string();
    let forgotten_ids: Vec<Uuid> = sqlx::query_scalar(
        r#"WITH "forgotten" AS (
               UPDATE "NetworkDevice" AS nd
               SET "discoveredDetails" = nd."discoveredDetails" - 'controller'
               WHERE nd."projectId" = $1
                 AND (nd."discoveredDetails" -> 'controller' -> 'readBy' ->> 'id') = $2
               RETURNING nd."_id"
           )
           SELECT "_id" FROM "forgotten""#,
    )
    .bind(project_id)
    .bind(&conn_id_str)
    .fetch_all(pool)
    .await?;

    sqlx::query(
        r#"UPDATE "NetworkDevice" AS nd
           SET "discoveredDetails" = nd."discoveredDetails" - 'controllerLinks'
           WHERE nd."projectId" = $1
             AND (nd."discoveredDetails" -> 'controllerLinks' -> 'readBy' ->> 'id') = $2"#,
    )
    .bind(project_id)
    .bind(&conn_id_str)
    .execute(pool)
    .await?;

    if !forgotten_ids.is_empty() {
        if let Err(err) =
            crate::network_manufacturer::refresh_manufacturer(pool, &forgotten_ids).await
        {
            tracing::error!(
                connection_id = %connection_id,
                count = forgotten_ids.len(),
                error = %err,
                "Failed to refresh network device manufacturers after forgetting controller readings"
            );
        }
    }
    Ok(forgotten_ids.len())
}

/// Resolves auto-resolvable open alerts/incidents on monitors that read only a disabled
/// `DeviceManagementConnection`'s own reading (`DeviceManagementConnectionAlerts.onConnectionsTurnedOff`).
pub(super) async fn on_device_management_connections_turned_off(
    service: &PgService,
    connections: &[DeviceManagementConnectionGone],
    turned_off_by_user_id: Option<Uuid>,
) {
    let Some(pool) = service.primary_pool() else {
        return;
    };
    let actor = format_actor_label(pool, turned_off_by_user_id).await;
    for conn in connections {
        let candidates =
            match find_monitors_of_connection(pool, conn.project_id, conn.connection_id).await {
                Ok(c) => c,
                Err(err) => {
                    tracing::error!(
                        connection_id = %conn.connection_id,
                        error = %err,
                        "Failed to load monitors for turned-off device management connection"
                    );
                    continue;
                }
            };
        let display_name = connection_display_name(conn);
        let root_cause =
            device_management_turned_off_root_cause(&display_name, actor.as_deref());
        for candidate in candidates {
            if !candidate.reads.reads_this_connection_alone
                || !candidate.reads.reads_connection_reading
                || candidate.reads.reads_device_readings
            {
                continue;
            }
            let templates = extract_auto_resolve_templates(candidate.monitor_steps.as_ref());
            if templates.is_empty() {
                continue;
            }
            resolve_monitor_records_with_causes(
                pool,
                service,
                conn.project_id,
                candidate.id,
                &templates,
                &root_cause,
                &root_cause,
            )
            .await;
        }
    }
}

/// Resolves auto-resolvable open alerts/incidents, disables active monitoring, and writes
/// a `MonitorFeed` entry for monitors that read only a deleted `DeviceManagementConnection`
/// (`DeviceManagementConnectionAlerts.onConnectionsDeleted`).
pub(super) async fn on_device_management_connections_deleted(
    service: &PgService,
    connections: &[DeviceManagementConnectionGone],
    deleted_by_user_id: Option<Uuid>,
) {
    let Some(pool) = service.primary_pool() else {
        return;
    };
    let actor = format_actor_label(pool, deleted_by_user_id).await;
    let monitor_table = find_table("Monitor");
    for conn in connections {
        let candidates =
            match find_monitors_of_connection(pool, conn.project_id, conn.connection_id).await {
                Ok(c) => c,
                Err(err) => {
                    tracing::error!(
                        connection_id = %conn.connection_id,
                        error = %err,
                        "Failed to load monitors for deleted device management connection"
                    );
                    continue;
                }
            };
        let display_name = connection_display_name(conn);
        let root_cause = device_management_deleted_root_cause(&display_name, actor.as_deref());
        let feed_md =
            device_management_deleted_monitor_feed_markdown(&display_name, actor.as_deref());
        for candidate in candidates {
            if !candidate.reads.reads_this_connection_alone {
                continue;
            }
            let templates = extract_auto_resolve_templates(candidate.monitor_steps.as_ref());
            if !templates.is_empty() {
                resolve_monitor_records_with_causes(
                    pool,
                    service,
                    conn.project_id,
                    candidate.id,
                    &templates,
                    &root_cause,
                    &root_cause,
                )
                .await;
            }
            if candidate.disable_active_monitoring {
                continue;
            }
            if let Some(table) = monitor_table {
                let mut query = Map::new();
                query.insert("_id".to_string(), json!(candidate.id));
                let mut data = Map::new();
                data.insert("disableActiveMonitoring".to_string(), Value::Bool(true));
                let mut props = InteractionProps::root();
                props.tenant_id = Some(conn.project_id.to_string());
                if let Err(err) = service
                    .update_by(table, UpdateBy::new(query, data, props))
                    .await
                {
                    tracing::error!(
                        connection_id = %conn.connection_id,
                        monitor_id = %candidate.id,
                        error = %err,
                        "Failed to disable active monitoring on monitor after device management connection deletion"
                    );
                    continue;
                }
            }
            if let Err(err) = sqlx::query(
                r#"INSERT INTO "MonitorFeed" (
                       "_id", "projectId", "monitorId", "feedInfoInMarkdown",
                       "monitorFeedEventType", "displayColor", "postedAt",
                       "version", "createdAt", "updatedAt"
                   ) VALUES ($1, $2, $3, $4, 'MonitorUpdated', $5, NOW(), 1, NOW(), NOW())"#,
            )
            .bind(Uuid::new_v4())
            .bind(conn.project_id)
            .bind(candidate.id)
            .bind(&feed_md)
            .bind(MONITOR_FEED_GRAY_500)
            .execute(pool)
            .await
            {
                tracing::error!(
                    connection_id = %conn.connection_id,
                    monitor_id = %candidate.id,
                    error = %err,
                    "Failed to record MonitorFeed entry after device management connection deletion"
                );
            }
        }
    }
}

pub(super) fn collect_mdm_connections(rows: &[PgRow]) -> Vec<DeviceManagementConnectionGone> {
    rows.iter()
        .filter_map(|row| {
            Some(DeviceManagementConnectionGone {
                connection_id: extract_uuid_value(row.get("_id"))?,
                project_id: extract_uuid_value(row.get("projectId"))?,
                name: row.get("name").and_then(Value::as_str).map(str::to_string),
                provider: row
                    .get("provider")
                    .and_then(Value::as_str)
                    .map(str::to_string),
            })
        })
        .collect()
}

pub(super) fn collect_turned_off_mdm_connections(
    rows: &[PgRow],
) -> Vec<DeviceManagementConnectionGone> {
    rows.iter()
        .filter(|row| row.get("isEnabled") != Some(&Value::Bool(false)))
        .filter_map(|row| {
            Some(DeviceManagementConnectionGone {
                connection_id: extract_uuid_value(row.get("_id"))?,
                project_id: extract_uuid_value(row.get("projectId"))?,
                name: row.get("name").and_then(Value::as_str).map(str::to_string),
                provider: row
                    .get("provider")
                    .and_then(Value::as_str)
                    .map(str::to_string),
            })
        })
        .collect()
}

pub(super) async fn cleanup_deleted_mdm_connections(
    ctx: HookContext<'_>,
    on_delete: &mut OnDelete,
    deleted_ids: &[Uuid],
) {
    let Some(carry) = on_delete
        .carry_forward
        .take::<DeviceManagementDeleteCarry>()
    else {
        return;
    };
    let deleted: HashSet<Uuid> = deleted_ids.iter().copied().collect();
    let connections: Vec<DeviceManagementConnectionGone> = carry
        .connections
        .iter()
        .filter(|c| deleted.contains(&c.connection_id))
        .cloned()
        .collect();
    if !connections.is_empty() {
        let actor_id = on_delete
            .delete_by
            .props
            .user_id
            .as_deref()
            .and_then(|s| Uuid::parse_str(s.trim()).ok());
        on_device_management_connections_deleted(ctx.service, &connections, actor_id).await;
    }
}

pub(super) async fn forget_deleted_network_controllers(
    ctx: HookContext<'_>,
    on_delete: &mut OnDelete,
    deleted_ids: &[Uuid],
) {
    let Some(pool) = ctx.service.primary_pool() else {
        return;
    };
    let Some(carry) = on_delete
        .carry_forward
        .take::<NetworkControllerDeleteCarry>()
    else {
        return;
    };
    let deleted: HashSet<Uuid> = deleted_ids.iter().copied().collect();
    for &(conn_id, project_id) in &carry.connections {
        if !deleted.contains(&conn_id) {
            continue;
        }
        if let Err(err) = forget_network_controller_readings(pool, project_id, conn_id).await {
            tracing::error!(
                connection_id = %conn_id,
                project_id = %project_id,
                error = %err,
                "Network controller connection was deleted, but its device readings could not be forgotten"
            );
        }
    }
}
