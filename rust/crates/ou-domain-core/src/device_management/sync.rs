//! Bringing the stored devices and their apps in line with what the service lists (Node's
//! `ManagedDeviceSync` and `ManagedDeviceService.updateColumnsOfDevicesWithoutHooks`): what is
//! new, what changed, what is gone, and what has been gone for a month.
//!
//! A device missing from a list that was cut short is not gone. One that is gone is kept for a
//! month, so it comes back with its history if the service lists it again.

use super::device::{iso, FleetRead, Platform, ProviderApp, ProviderDevice, ProviderGroup};
use crate::network_controller::meraki::substring_utf16;
use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// How long a device that is gone is kept (`REMOVED_DEVICE_RETENTION_DAYS`).
fn removed_device_retention() -> Duration {
    Duration::days(30)
}

/// Rows one statement writes (`DEVICE_WRITE_BATCH_SIZE`).
const WRITE_CHUNK: usize = 500;

/// The columns a service's device has a say in (`READ_WRITTEN_DEVICE_COLUMNS`, the check-in
/// and the removal apart), and how long their texts may be.
const TEXT_COLUMNS: [(&str, usize); 17] = [
    ("platform", 100),
    ("deviceName", 100),
    ("alias", 100),
    ("serialNumber", 100),
    ("imei", 100),
    ("manufacturer", 100),
    ("brand", 100),
    ("model", 100),
    ("osVersion", 100),
    ("buildNumber", 100),
    ("securityPatchLevel", 100),
    ("agentVersion", 100),
    ("groupId", 100),
    ("groupName", 100),
    ("groupPath", 500),
    ("ipAddresses", 500),
    ("macAddress", 100),
];

/// The changes the summary counts (`COUNTED_DEVICE_FIELDS`): what a person would call a
/// change, not a battery that went down.
const COUNTED_COLUMNS: [&str; 15] = [
    "deviceName",
    "alias",
    "serialNumber",
    "imei",
    "manufacturer",
    "brand",
    "model",
    "osVersion",
    "buildNumber",
    "securityPatchLevel",
    "agentVersion",
    "groupId",
    "groupName",
    "groupPath",
    "isKioskMode",
];

/// A device as it is kept.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StoredDevice {
    /// Its row.
    pub id: Uuid,
    /// The service's id of it.
    pub provider_device_id: String,
    /// What the service says of it, by column: a column not told is `null`.
    pub columns: Map<String, Value>,
    /// When it last checked in.
    pub last_check_in_at: Option<DateTime<Utc>>,
    /// When it was found gone.
    pub removed_at: Option<DateTime<Utc>>,
    /// When its apps were last read.
    pub apps_read_at: Option<DateTime<Utc>>,
    /// Its host in Inventory.
    pub inventory_item_id: Option<Uuid>,
    /// How that was found.
    pub inventory_match: Option<String>,
    /// What OneUptime wrote on it.
    pub inventory_attributes: Option<Value>,
    /// Whether OneUptime archived it when the device was removed.
    pub is_item_archived_on_removal: bool,
}

impl StoredDevice {
    /// A column's text, or empty.
    pub fn text(&self, column: &str) -> &str {
        self.columns
            .get(column)
            .and_then(Value::as_str)
            .unwrap_or("")
    }

    /// A whole number's column.
    pub fn integer(&self, column: &str) -> Option<i32> {
        i32::try_from(self.columns.get(column)?.as_i64()?).ok()
    }

    /// A yes or no's.
    pub fn flag(&self, column: &str) -> Option<bool> {
        self.columns.get(column)?.as_bool()
    }

    /// What it runs.
    pub fn platform(&self) -> Platform {
        Platform::read(self.columns.get("platform").and_then(Value::as_str))
    }

    /// A field of its details.
    pub fn detail(&self, key: &str) -> Option<&Value> {
        self.columns.get("details")?.get(key)
    }

    /// When it was set up.
    pub fn provisioned_at(&self) -> Option<DateTime<Utc>> {
        super::device::date(self.columns.get("provisionedAt"))
    }
}

/// A text as a column keeps it: cut to its length, without the one character PostgreSQL has
/// no place for; `null` for none (`toDeviceColumnJson`).
fn text_value(text: &str, max: usize) -> Value {
    let text = substring_utf16(text, max).replace('\0', "");
    if text.is_empty() {
        Value::Null
    } else {
        json!(text)
    }
}

/// Details without the character PostgreSQL has no place for (`toStorableJson`).
fn storable(value: &Value) -> Value {
    match value {
        Value::String(text) => json!(text.replace('\0', "")),
        Value::Array(items) => Value::Array(items.iter().map(storable).collect()),
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(key, value)| (key.replace('\0', ""), storable(value)))
                .collect(),
        ),
        other => other.clone(),
    }
}

/// `toManagedDeviceFields`: the columns of a listed device. Its group keeps its stored name
/// when the list of groups was cut short before it.
fn columns_of(
    device: &ProviderDevice,
    groups: &HashMap<&str, &ProviderGroup>,
    is_group_list_complete: bool,
    stored: Option<&StoredDevice>,
) -> Map<String, Value> {
    let group = groups.get(device.group_id.as_str());
    let keeps_stored_group = group.is_none()
        && !device.group_id.is_empty()
        && !is_group_list_complete
        && stored.is_some_and(|stored| stored.text("groupId") == device.group_id);
    let of_group = |column: &str, said: fn(&ProviderGroup) -> &String| match (group, stored) {
        (_, Some(stored)) if keeps_stored_group => stored.text(column).to_string(),
        (Some(group), _) => said(group).clone(),
        _ => String::new(),
    };
    let texts = [
        device.platform.as_str().to_string(),
        device.name.clone(),
        device.alias.clone(),
        device.serial_number.clone(),
        device.imei.clone(),
        device.manufacturer.clone(),
        device.brand.clone(),
        device.model.clone(),
        device.os_version.clone(),
        device.build_number.clone(),
        device.security_patch_level.clone(),
        device.agent_version.clone(),
        device.group_id.clone(),
        of_group("groupName", |group| &group.name),
        of_group("groupPath", |group| &group.path),
        device.ip_addresses.join(", "),
        device.mac_address.clone(),
    ];
    let mut columns: Map<String, Value> = TEXT_COLUMNS
        .iter()
        .zip(texts)
        .map(|((column, max), text)| (column.to_string(), text_value(&text, *max)))
        .collect();
    let mut put = |column: &str, value: Value| {
        columns.insert(column.to_string(), value);
    };
    put("providerState", json!(device.state));
    put("isKioskMode", json!(device.is_kiosk_mode));
    put("batteryLevel", json!(device.battery_level));
    put("provisionedAt", json!(device.provisioned_at.map(iso)));
    put("details", storable(&Value::Object(device.details.clone())));
    columns
}

/// A new device (`ManagedDeviceCreate`).
#[derive(Debug, Clone, PartialEq)]
struct Create {
    provider_device_id: String,
    columns: Map<String, Value>,
    last_check_in_at: Option<DateTime<Utc>>,
}

/// A device that changed (`ManagedDeviceUpdate`): the columns that did.
#[derive(Debug, Clone, PartialEq)]
struct Update {
    id: Uuid,
    changes: Map<String, Value>,
}

/// What brings the stored devices in line (`ManagedDeviceSyncPlan`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SyncPlan {
    creates: Vec<Create>,
    updates: Vec<Update>,
    removals: Vec<Uuid>,
    /// Devices gone for a month: deleted.
    pub purges: Vec<Uuid>,
    counted: usize,
}

impl SyncPlan {
    /// The devices that are new.
    pub fn added_count(&self) -> usize {
        self.creates.len()
    }

    /// Those a person would say changed.
    pub fn changed_count(&self) -> usize {
        self.counted
    }

    /// Those that are gone.
    pub fn removed_count(&self) -> usize {
        self.removals.len()
    }
}

/// `planManagedDeviceSync`.
pub fn plan_sync(
    stored: &[StoredDevice],
    fleet: &FleetRead,
    check_ins: &HashMap<String, DateTime<Utc>>,
    now: DateTime<Utc>,
) -> SyncPlan {
    let groups: HashMap<&str, &ProviderGroup> = fleet
        .groups
        .iter()
        .map(|group| (group.id.as_str(), group))
        .collect();
    let by_id: HashMap<&str, &StoredDevice> = stored
        .iter()
        .map(|device| (device.provider_device_id.as_str(), device))
        .collect();
    let mut plan = SyncPlan::default();
    let mut listed: HashSet<&str> = HashSet::new();
    for device in fleet
        .devices
        .iter()
        .filter(|device| listed.insert(&device.id))
    {
        let stored = by_id.get(device.id.as_str()).copied();
        let columns = columns_of(device, &groups, fleet.is_group_list_complete, stored);
        let check_in = check_ins.get(&device.id).copied();
        let Some(stored) = stored else {
            plan.creates.push(Create {
                provider_device_id: device.id.clone(),
                columns,
                last_check_in_at: check_in,
            });
            continue;
        };
        let mut changes: Map<String, Value> = columns
            .into_iter()
            .filter(|(column, value)| {
                let held = stored.columns.get(column).unwrap_or(&Value::Null);
                // Details that were never written are the same as none.
                let is_empty =
                    |value: &Value| value.is_null() || value.as_object().is_some_and(Map::is_empty);
                held != value && !(is_empty(held) && is_empty(value))
            })
            .collect();
        if changes
            .keys()
            .any(|column| COUNTED_COLUMNS.contains(&column.as_str()))
        {
            plan.counted += 1;
        }
        let is_newer = |at: &DateTime<Utc>| stored.last_check_in_at.is_none_or(|known| *at > known);
        if let Some(at) = check_in.filter(is_newer) {
            changes.insert("lastCheckInAt".to_string(), json!(iso(at)));
        }
        if stored.removed_at.is_some() {
            changes.insert("removedAt".to_string(), Value::Null);
        }
        if !changes.is_empty() {
            plan.updates.push(Update {
                id: stored.id,
                changes,
            });
        }
    }
    for stored in stored {
        if listed.contains(stored.provider_device_id.as_str()) {
            continue;
        }
        match stored.removed_at {
            Some(at) if now - at >= removed_device_retention() => plan.purges.push(stored.id),
            None if fleet.is_device_list_complete => plan.removals.push(stored.id),
            _ => {}
        }
    }
    plan
}

/// The connection whose devices are written.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Owner {
    /// The project.
    pub project_id: Uuid,
    /// The connection.
    pub connection_id: Uuid,
}

const DEVICE_COLUMNS: &str = r#""_id", "providerDeviceId", "lastCheckInAt", "removedAt", "appsReadAt",
  "inventoryItemId", "inventoryMatch", "inventoryAttributes",
  "isInventoryItemArchivedOnRemoval" AS "isItemArchived",
  jsonb_build_object(
    'platform', "platform", 'deviceName', "deviceName", 'alias', "alias",
    'serialNumber', "serialNumber", 'imei', "imei", 'manufacturer', "manufacturer",
    'brand', "brand", 'model', "model", 'osVersion', "osVersion",
    'buildNumber', "buildNumber", 'securityPatchLevel', "securityPatchLevel",
    'agentVersion', "agentVersion", 'groupId', "groupId", 'groupName', "groupName",
    'groupPath', "groupPath", 'ipAddresses', "ipAddresses", 'macAddress', "macAddress",
    'providerState', "providerState", 'isKioskMode', "isKioskMode",
    'batteryLevel', "batteryLevel", 'details', "details",
    'provisionedAt', to_char("provisionedAt" AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"')
  ) AS "columns""#;

fn read_device(row: &sqlx::postgres::PgRow) -> Result<StoredDevice, sqlx::Error> {
    let columns: Value = row.try_get("columns")?;
    Ok(StoredDevice {
        id: row.try_get("_id")?,
        provider_device_id: row.try_get("providerDeviceId")?,
        columns: match columns {
            Value::Object(columns) => columns,
            _ => Map::new(),
        },
        last_check_in_at: row.try_get("lastCheckInAt")?,
        removed_at: row.try_get("removedAt")?,
        apps_read_at: row.try_get("appsReadAt")?,
        inventory_item_id: row.try_get("inventoryItemId")?,
        inventory_match: row.try_get("inventoryMatch")?,
        inventory_attributes: row.try_get("inventoryAttributes")?,
        is_item_archived_on_removal: row.try_get("isItemArchived")?,
    })
}

/// The connection's devices, gone ones included, in the order of their ids.
pub async fn load_devices(pool: &PgPool, owner: Owner) -> Result<Vec<StoredDevice>, sqlx::Error> {
    const PAGE: i64 = 1000;
    let sql = format!(
        r#"SELECT {DEVICE_COLUMNS} FROM "ManagedDevice"
           WHERE "projectId" = $1 AND "connectionId" = $2 AND "deletedAt" IS NULL AND "_id" > $3
           ORDER BY "_id" ASC LIMIT {PAGE}"#
    );
    let mut devices: Vec<StoredDevice> = Vec::new();
    loop {
        let after = devices.last().map_or(Uuid::nil(), |device| device.id);
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(owner.project_id)
            .bind(owner.connection_id)
            .bind(after)
            .fetch_all(pool)
            .await?;
        for row in &rows {
            devices.push(read_device(row)?);
        }
        if (rows.len() as i64) < PAGE {
            return Ok(devices);
        }
    }
}

/// Carries the plan out, the purged devices' hosts let go before
/// ([`super::hosts::release_devices`]). `applyDevicePlan`.
pub async fn apply_plan(
    pool: &PgPool,
    owner: Owner,
    plan: &SyncPlan,
    now: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    // New rows take every column by name: a column not told is null.
    for creates in plan.creates.chunks(WRITE_CHUNK) {
        let rows: Vec<Value> = creates
            .iter()
            .map(|create| {
                let mut row = create.columns.clone();
                row.insert(
                    "providerDeviceId".to_string(),
                    json!(create.provider_device_id),
                );
                row.insert(
                    "lastCheckInAt".to_string(),
                    json!(create.last_check_in_at.map(iso)),
                );
                Value::Object(row)
            })
            .collect();
        sqlx::query(
            r#"INSERT INTO "ManagedDevice" (
                 "projectId", "connectionId", "version", "createdByActorType",
                 "providerDeviceId", "platform", "deviceName", "alias", "serialNumber", "imei",
                 "manufacturer", "brand", "model", "osVersion", "buildNumber",
                 "securityPatchLevel", "agentVersion", "providerState", "lastCheckInAt",
                 "groupId", "groupName", "groupPath", "isKioskMode", "batteryLevel",
                 "ipAddresses", "macAddress", "details", "provisionedAt")
               SELECT $1, $2, 1, 'System',
                 row."providerDeviceId", row."platform", row."deviceName", row."alias",
                 row."serialNumber", row."imei", row."manufacturer", row."brand", row."model",
                 row."osVersion", row."buildNumber", row."securityPatchLevel",
                 row."agentVersion", row."providerState", row."lastCheckInAt", row."groupId",
                 row."groupName", row."groupPath", row."isKioskMode", row."batteryLevel",
                 row."ipAddresses", row."macAddress", row."details", row."provisionedAt"
               FROM jsonb_to_recordset($3::jsonb) AS row(
                 "providerDeviceId" text, "platform" text, "deviceName" text, "alias" text,
                 "serialNumber" text, "imei" text, "manufacturer" text, "brand" text,
                 "model" text, "osVersion" text, "buildNumber" text, "securityPatchLevel" text,
                 "agentVersion" text, "providerState" int, "lastCheckInAt" timestamptz,
                 "groupId" text, "groupName" text, "groupPath" text, "isKioskMode" bool,
                 "batteryLevel" int, "ipAddresses" text, "macAddress" text, "details" jsonb,
                 "provisionedAt" timestamptz)
               ON CONFLICT ("connectionId", "providerDeviceId") DO NOTHING"#,
        )
        .bind(owner.project_id)
        .bind(owner.connection_id)
        .bind(Value::Array(rows))
        .execute(pool)
        .await?;
    }
    for updates in plan.updates.chunks(WRITE_CHUNK) {
        write_columns(pool, owner, updates).await?;
    }
    if !plan.removals.is_empty() {
        sqlx::query(
            r#"UPDATE "ManagedDevice" SET "removedAt" = $3, "updatedAt" = now()
               WHERE "projectId" = $1 AND "connectionId" = $2 AND "_id" = ANY($4)"#,
        )
        .bind(owner.project_id)
        .bind(owner.connection_id)
        .bind(now)
        .bind(&plan.removals)
        .execute(pool)
        .await?;
    }
    if !plan.purges.is_empty() {
        sqlx::query(
            r#"DELETE FROM "ManagedDevice"
               WHERE "projectId" = $1 AND "connectionId" = $2 AND "_id" = ANY($3)"#,
        )
        .bind(owner.project_id)
        .bind(owner.connection_id)
        .bind(&plan.purges)
        .execute(pool)
        .await?;
    }
    Ok(())
}

/// `getDeviceColumnsUpdateSql`: each device's own changes, and nothing else of it.
async fn write_columns(pool: &PgPool, owner: Owner, updates: &[Update]) -> Result<(), sqlx::Error> {
    let named: HashSet<&String> = updates
        .iter()
        .flat_map(|update| update.changes.keys())
        .collect();
    let set = |column: &str, cast: &str| {
        named
            .iter()
            .any(|named| *named == column)
            .then(|| match cast {
                "jsonb" => format!(
                    r#""{column}" = CASE WHEN change."columns" ? '{column}' THEN NULLIF(change."columns" -> '{column}', 'null'::jsonb) ELSE device."{column}" END"#
                ),
                _ => format!(
                    r#""{column}" = CASE WHEN change."columns" ? '{column}' THEN (change."columns" ->> '{column}')::{cast} ELSE device."{column}" END"#
                ),
            })
    };
    let others = [
        ("providerState", "integer"),
        ("batteryLevel", "integer"),
        ("isKioskMode", "boolean"),
        ("lastCheckInAt", "timestamptz"),
        ("removedAt", "timestamptz"),
        ("provisionedAt", "timestamptz"),
        ("details", "jsonb"),
    ];
    let assignments: Vec<String> = TEXT_COLUMNS
        .iter()
        .map(|(column, _)| (*column, "text"))
        .chain(others)
        .filter_map(|(column, cast)| set(column, cast))
        .collect();
    if assignments.is_empty() {
        return Ok(());
    }
    let sql = format!(
        r#"UPDATE "ManagedDevice" AS device
           SET {}, "updatedAt" = now(), "version" = device."version" + 1
           FROM (SELECT entry."id", entry."columns"::jsonb AS "columns"
                 FROM unnest($3::uuid[], $4::text[]) AS entry("id", "columns")) AS change
           WHERE device."_id" = change."id" AND device."projectId" = $1
             AND device."connectionId" = $2 AND device."deletedAt" IS NULL"#,
        assignments.join(", ")
    );
    let ids: Vec<Uuid> = updates.iter().map(|update| update.id).collect();
    let changes: Vec<String> = updates
        .iter()
        .map(|update| Value::Object(update.changes.clone()).to_string())
        .collect();
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(owner.project_id)
        .bind(owner.connection_id)
        .bind(&ids)
        .bind(&changes)
        .execute(pool)
        .await?;
    Ok(())
}

/// `writeApps`: a device's apps brought in line with what the service lists, each once, and
/// how many there are and when they were read kept on the device.
pub async fn write_apps(
    pool: &PgPool,
    owner: Owner,
    device_id: Uuid,
    apps: &[ProviderApp],
    now: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    let mut seen = HashSet::new();
    let rows: Vec<Value> = apps
        .iter()
        .filter(|app| seen.insert(app.package_name.as_str()))
        .map(|app| {
            json!({
                "packageName": app.package_name.replace('\0', ""),
                "appName": text_value(&app.app_name, 100),
                "versionName": text_value(&app.version_name, 100),
                "versionCode": text_value(&app.version_code, 100),
                "state": text_value(&app.state, 100),
                "isKioskApp": app.is_kiosk_app,
                "isManagedByService": app.is_managed_by_service,
            })
        })
        .collect();
    let rows = Value::Array(rows);
    let mut tx = pool.begin().await?;
    sqlx::query(
        r#"DELETE FROM "ManagedDeviceApp"
           WHERE "managedDeviceId" = $1
             AND "packageName" <> ALL(
               SELECT app."packageName" FROM jsonb_to_recordset($2::jsonb) AS app("packageName" text))"#,
    )
    .bind(device_id)
    .bind(&rows)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ManagedDeviceApp" AS held (
             "projectId", "connectionId", "managedDeviceId", "version", "createdByActorType",
             "packageName", "appName", "versionName", "versionCode", "state", "isKioskApp",
             "isManagedByService")
           SELECT $1, $2, $3, 1, 'System', app."packageName", app."appName", app."versionName",
             app."versionCode", app."state", app."isKioskApp", app."isManagedByService"
           FROM jsonb_to_recordset($4::jsonb) AS app(
             "packageName" text, "appName" text, "versionName" text, "versionCode" text,
             "state" text, "isKioskApp" bool, "isManagedByService" bool)
           ON CONFLICT ("managedDeviceId", "packageName") DO UPDATE
           SET "appName" = EXCLUDED."appName", "versionName" = EXCLUDED."versionName",
               "versionCode" = EXCLUDED."versionCode", "state" = EXCLUDED."state",
               "isKioskApp" = EXCLUDED."isKioskApp",
               "isManagedByService" = EXCLUDED."isManagedByService",
               "updatedAt" = now()
           WHERE (held."appName", held."versionName", held."versionCode", held."state",
                  held."isKioskApp", held."isManagedByService")
             IS DISTINCT FROM (EXCLUDED."appName", EXCLUDED."versionName",
                  EXCLUDED."versionCode", EXCLUDED."state", EXCLUDED."isKioskApp",
                  EXCLUDED."isManagedByService")"#,
    )
    .bind(owner.project_id)
    .bind(owner.connection_id)
    .bind(device_id)
    .bind(&rows)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        r#"UPDATE "ManagedDevice" SET "appsReadAt" = $2, "appCount" = $3, "updatedAt" = now()
           WHERE "_id" = $1"#,
    )
    .bind(device_id)
    .bind(now)
    .bind(i32::try_from(apps.len()).unwrap_or(i32::MAX))
    .execute(&mut *tx)
    .await?;
    tx.commit().await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now() -> DateTime<Utc> {
        DateTime::from_timestamp(1_765_965_600, 0).unwrap_or_default()
    }

    fn device(id: &str, name: &str) -> ProviderDevice {
        ProviderDevice {
            id: id.to_string(),
            name: name.to_string(),
            group_id: "g1".to_string(),
            ..ProviderDevice::default()
        }
    }

    fn fleet(devices: Vec<ProviderDevice>) -> FleetRead {
        FleetRead {
            devices,
            groups: vec![ProviderGroup {
                id: "g1".to_string(),
                name: "Stores".to_string(),
                path: "All/Stores".to_string(),
            }],
            is_device_list_complete: true,
            is_group_list_complete: true,
            ..FleetRead::default()
        }
    }

    /// The device as it is kept once the plan that made it was carried out.
    fn kept(number: u128, fleet: &FleetRead) -> Vec<StoredDevice> {
        plan_sync(&[], fleet, &HashMap::new(), now())
            .creates
            .into_iter()
            .enumerate()
            .map(|(index, create)| StoredDevice {
                id: Uuid::from_u128(number + index as u128),
                provider_device_id: create.provider_device_id,
                columns: create.columns,
                ..StoredDevice::default()
            })
            .collect()
    }

    #[test]
    fn a_device_is_added_once_with_its_group_and_then_left_as_it_is() {
        let fleet = fleet(vec![device("a", "Till 1"), device("a", "Till 1")]);
        let plan = plan_sync(&[], &fleet, &HashMap::new(), now());
        assert_eq!(plan.added_count(), 1);
        let stored = kept(1, &fleet);
        assert_eq!(
            stored.first().map(|device| device.text("groupPath")),
            Some("All/Stores")
        );
        assert_eq!(
            plan_sync(&stored, &fleet, &HashMap::new(), now()),
            SyncPlan::default()
        );
    }

    #[test]
    fn only_what_changed_is_written_and_a_battery_is_no_change_to_count() {
        let stored = kept(
            1,
            &fleet(vec![device("a", "Till 1"), device("b", "Till 2")]),
        );
        let mut drained = device("a", "Till 1");
        drained.battery_level = Some(40);
        let renamed = device("b", "Till 3");
        let check_ins = HashMap::from([("a".to_string(), now())]);
        let plan = plan_sync(&stored, &fleet(vec![drained, renamed]), &check_ins, now());
        let changes: Vec<Value> = plan
            .updates
            .iter()
            .map(|update| Value::Object(update.changes.clone()))
            .collect();
        assert_eq!(
            changes,
            vec![
                json!({ "batteryLevel": 40, "lastCheckInAt": "2025-12-17T10:00:00.000Z" }),
                json!({ "deviceName": "Till 3" }),
            ]
        );
        assert_eq!(plan.changed_count(), 1);
    }

    #[test]
    fn a_device_is_gone_only_when_the_whole_list_lacks_it() {
        let stored = kept(1, &fleet(vec![device("a", "Till 1")]));
        let mut cut_short = fleet(Vec::new());
        cut_short.is_device_list_complete = false;
        let none = HashMap::new();
        assert_eq!(
            plan_sync(&stored, &cut_short, &none, now()),
            SyncPlan::default()
        );
        let plan = plan_sync(&stored, &fleet(Vec::new()), &none, now());
        assert_eq!(plan.removed_count(), 1);
        // Gone for a month: deleted. Back before: the same device again.
        let mut gone = stored;
        for device in &mut gone {
            device.removed_at = Some(now() - Duration::days(30));
        }
        let plan = plan_sync(&gone, &fleet(Vec::new()), &none, now());
        assert_eq!((plan.removed_count(), plan.purges.len()), (0, 1));
        let back = plan_sync(&gone, &fleet(vec![device("a", "Till 1")]), &none, now());
        assert_eq!(
            back.updates.first().map(|update| update.changes.clone()),
            json!({ "removedAt": null }).as_object().cloned()
        );
        assert_eq!(back.changed_count(), 0);
    }

    #[test]
    fn a_group_keeps_its_name_when_the_groups_were_cut_short() {
        let stored = kept(1, &fleet(vec![device("a", "Till 1")]));
        let mut without = fleet(vec![device("a", "Till 1")]);
        without.groups.clear();
        without.is_group_list_complete = false;
        let none = HashMap::new();
        assert_eq!(
            plan_sync(&stored, &without, &none, now()),
            SyncPlan::default()
        );
        without.is_group_list_complete = true;
        assert_eq!(
            plan_sync(&stored, &without, &none, now()).changed_count(),
            1
        );
    }

    #[test]
    fn what_postgres_has_no_place_for_is_left_out() {
        assert_eq!(text_value("a\0b", 10), json!("ab"));
        assert_eq!(text_value("\0", 10), Value::Null);
        assert_eq!(storable(&json!({ "a\0": ["b\0"] })), json!({ "a": ["b"] }));
    }
}
