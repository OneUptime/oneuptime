//! How long since each device checked in, and how its battery, storage and security patch are,
//! as metrics (Node's `ManagedDeviceCheckIn` and `ManagedDeviceCheckInMetrics`): one reading
//! of each a device in service at every read of its connection, which its monitors and charts
//! read. They are the readings of the device's item in Inventory. A device whose item is a host
//! that telemetry reports is told apart: it alerts as that host.

use super::device::{iso, status_of, Platform, Provider, Status};
use super::identity::{canonical, shared_names, unique_host_name, unique_name};
use super::sync::{Owner, StoredDevice};
use chrono::{DateTime, NaiveDate, Utc};
use ou_db_ch::rollup::key_for_host;
use ou_db_ch::ClickHouseClient;
use ou_db_pg::monitor_metric_retention::MonitorMetricRetention;
use ou_model_hooks::managed_devices::{self, CONNECTION_ID, PROVIDER, READ_EVERY_DEVICE};
use ou_workers::executors::telemetry::{
    build_gauge_metric_row_full, ensure_metric_type_catalog_entries,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// The kind of record the metrics are of (`ServiceType.DeviceManagementConnection`).
const ENTITY_TYPE: &str = "DeviceManagementConnection";
/// Where metrics are kept.
const METRIC_TABLE: &str = "MetricItemV3";
/// Rows one insert takes (`INSERT_BATCH_SIZE`).
const INSERT_BATCH: usize = 5000;

/// A metric: its name, what it is, and its unit.
type Metric = (&'static str, &'static str, &'static str);

const CHECK_IN_AGE: Metric = (
    "oneuptime.managed_device.check_in.age",
    "Minutes since a managed device last checked in with its device management service, as the last read of its connection found them. One reading per device in service, at every read.",
    "min",
);
const SECURITY_PATCH_AGE: Metric = (
    "oneuptime.managed_device.security_patch.age",
    "Days since an Android managed device's security patch level, as its device management service reported it at the last read of its connection: more than 90 is out of date. One reading per Android device in service whose patch level is known, at every read.",
    "d",
);
const BATTERY_LEVEL: Metric = (
    "oneuptime.managed_device.battery.level",
    "A managed device's battery, in percent, as its device management service last heard it at the last read of its connection. One reading per device in service that reports a battery, at every read.",
    "%",
);
const BATTERY_CHARGING: Metric = (
    "oneuptime.managed_device.battery.charging",
    "Whether a managed device is on its charger, as its device management service last heard it at the last read of its connection: 1 on power, 0 on its battery. One reading per device in service that reports a battery and whether it is on power, at every read.",
    "",
);
const STORAGE_USED: Metric = (
    "oneuptime.managed_device.storage.used",
    "How much of a managed device's own storage is in use, in percent, as its device management service last heard it at the last read of its connection. One reading per device in service that reports its storage and its free space, at every read.",
    "%",
);

/// Whether a metric tells how a connection's devices are
/// (`MANAGED_DEVICE_READING_METRIC_NAMES`).
pub(crate) fn is_device_metric(name: &str) -> bool {
    [
        CHECK_IN_AGE,
        SECURITY_PATCH_AGE,
        BATTERY_LEVEL,
        BATTERY_CHARGING,
        STORAGE_USED,
    ]
    .iter()
    .any(|metric| metric.0 == name)
}

/// Whether a metric tells how a connection's own reads went
/// (`MANAGED_DEVICE_CONNECTION_METRIC_NAMES`).
pub(crate) fn is_connection_metric(name: &str) -> bool {
    name == CONNECTION_READ_AGE.0
}

/// What a read found of a device (`ManagedDeviceCheckInReading`).
#[derive(Debug, Clone, Default, PartialEq)]
struct Reading {
    device: Uuid,
    name: String,
    host_name: String,
    alias: String,
    group: String,
    platform: Platform,
    age_in_minutes: i64,
    /// The patch level and its age in days.
    security_patch: Option<(String, i64)>,
    battery_level: Option<i32>,
    is_charging: Option<bool>,
    storage: Option<Storage>,
}

/// A device's storage (`ManagedDeviceStorageReading`).
#[derive(Debug, Clone, Copy, PartialEq)]
struct Storage {
    used_percent: f64,
    total_bytes: f64,
    free_bytes: f64,
}

/// `AndroidSecurityPatch.getAgeInDays`: the days since a patch level that is a day.
fn patch_age_in_days(level: &str, now: DateTime<Utc>) -> Option<i64> {
    let is_level = level.len() == 10 && level.bytes().filter(|byte| *byte == b'-').count() == 2;
    let day = NaiveDate::parse_from_str(level, "%Y-%m-%d")
        .ok()
        .filter(|_| is_level)?;
    Some((now.date_naive() - day).num_days().max(0))
}

/// `getManagedDeviceStorageReading`.
fn storage_of(device: &StoredDevice) -> Option<Storage> {
    let bytes = |key: &str| {
        super::device::number(device.detail(key))
            .map(f64::round)
            .filter(|bytes| *bytes > 0.0)
    };
    let total_bytes = bytes("storageTotalBytes")?;
    let free_bytes = bytes("storageFreeBytes").filter(|free| *free <= total_bytes)?;
    Some(Storage {
        used_percent: ((total_bytes - free_bytes) / total_bytes * 1000.0).round() / 10.0,
        total_bytes,
        free_bytes,
    })
}

/// `getManagedDeviceCheckInReadings`: the devices that are online or offline and have checked
/// in at least once, each host once.
fn readings_of(provider: Provider, devices: &[StoredDevice], as_of: DateTime<Utc>) -> Vec<Reading> {
    let shared = shared_names(devices);
    let mut seen = HashSet::new();
    devices
        .iter()
        .filter_map(|device| {
            let platform = device.platform();
            let status = status_of(
                provider,
                platform,
                device.integer("providerState"),
                device.last_check_in_at,
                device.removed_at.is_some(),
                as_of,
            );
            let last_check_in_at = device
                .last_check_in_at
                .filter(|_| matches!(status, Status::Online | Status::Offline))?;
            let host_name = canonical(&unique_host_name(device, &shared));
            if host_name.is_empty() || !seen.insert(host_name.clone()) {
                return None;
            }
            let battery_level = device
                .integer("batteryLevel")
                .filter(|level| (1..=100).contains(level));
            let patch = device.text("securityPatchLevel").trim();
            Some(Reading {
                device: device.id,
                name: unique_name(device, &shared),
                host_name,
                alias: device.text("alias").trim().to_string(),
                group: match device.text("groupPath").trim() {
                    "" => device.text("groupName").trim().to_string(),
                    path => path.to_string(),
                },
                platform,
                age_in_minutes: (as_of - last_check_in_at).num_minutes().max(0),
                security_patch: patch_age_in_days(patch, as_of)
                    .filter(|_| platform == Platform::Android)
                    .map(|age| (patch.to_string(), age)),
                battery_level,
                is_charging: device
                    .detail("isCharging")
                    .and_then(Value::as_bool)
                    .filter(|_| battery_level.is_some()),
                storage: storage_of(device),
            })
        })
        .collect()
}

/// `getManagedDeviceCheckInAttributes`.
fn attributes_of(
    owner: Owner,
    provider: Provider,
    reading: &Reading,
    is_host: bool,
) -> Map<String, Value> {
    let mut attributes = Map::new();
    let mut put = |key: &str, value: &str| {
        attributes.insert(key.to_string(), json!(value));
    };
    put(CONNECTION_ID, &owner.connection_id.to_string());
    put(PROVIDER, provider.as_str());
    put("oneuptime.managed_device.name", &reading.name);
    put(
        "oneuptime.managed_device.is_host",
        if is_host { "true" } else { "false" },
    );
    put(
        "oneuptime.managed_device.platform",
        reading.platform.as_str(),
    );
    put("resource.host.name", &reading.host_name);
    for (key, value) in [
        ("oneuptime.managed_device.alias", &reading.alias),
        ("oneuptime.managed_device.group", &reading.group),
    ] {
        if !value.is_empty() {
            put(key, value);
        }
    }
    attributes
}

/// What a metric adds to a device's attributes.
type ExtraAttributes = Vec<(&'static str, String)>;

/// A device's metrics: each with its value and what it adds to the attributes.
fn values_of(reading: &Reading) -> Vec<(Metric, f64, ExtraAttributes)> {
    let mut values = vec![(CHECK_IN_AGE, reading.age_in_minutes as f64, Vec::new())];
    if let Some((level, age)) = &reading.security_patch {
        values.push((
            SECURITY_PATCH_AGE,
            *age as f64,
            vec![(
                "oneuptime.managed_device.security_patch.level",
                level.clone(),
            )],
        ));
    }
    if let Some(level) = reading.battery_level {
        values.push((BATTERY_LEVEL, f64::from(level), Vec::new()));
    }
    if let Some(is_charging) = reading.is_charging {
        let value = if is_charging { 1.0 } else { 0.0 };
        values.push((BATTERY_CHARGING, value, Vec::new()));
    }
    if let Some(storage) = reading.storage {
        values.push((
            STORAGE_USED,
            storage.used_percent,
            vec![
                (
                    "oneuptime.managed_device.storage.free_bytes",
                    format!("{}", storage.free_bytes),
                ),
                (
                    "oneuptime.managed_device.storage.total_bytes",
                    format!("{}", storage.total_bytes),
                ),
            ],
        ));
    }
    values
}

/// The item of Inventory that a device is: its key, and its host as telemetry names it. A device
/// may have joined it by its serial number, and then has another name at its device manager.
struct HostItem {
    entity_key: String,
    host_name: Option<String>,
}

/// The items that the devices of a connection are, by device.
async fn items_of(pool: &PgPool, owner: Owner) -> Result<HashMap<Uuid, HostItem>, sqlx::Error> {
    let items: Vec<(Uuid, String, Option<String>)> = sqlx::query_as(
        r#"SELECT d."_id", i."entityKey",
             NULLIF(lower(btrim(i."identifyingAttributes" ->> 'host.name')), '')
           FROM "ManagedDevice" AS d
           JOIN "InventoryItem" AS i ON i."_id" = d."inventoryItemId" AND i."deletedAt" IS NULL
           WHERE d."projectId" = $1 AND d."connectionId" = $2 AND d."deletedAt" IS NULL"#,
    )
    .bind(owner.project_id)
    .bind(owner.connection_id)
    .fetch_all(pool)
    .await?;
    Ok(items
        .into_iter()
        .map(|(device, entity_key, host_name)| {
            let item = HostItem {
                entity_key,
                host_name,
            };
            (device, item)
        })
        .collect())
}

/// `loadHostNames`: which of the names are hosts telemetry reports.
async fn reported_hosts(
    pool: &PgPool,
    project_id: Uuid,
    names: &[String],
) -> Result<HashSet<String>, sqlx::Error> {
    let mut found = HashSet::new();
    for chunk in names.chunks(500) {
        let rows: Vec<String> = sqlx::query_scalar(
            r#"SELECT lower(btrim("hostIdentifier")) FROM "Host"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
                 AND COALESCE("isArchived", false) = false
                 AND lower(btrim("hostIdentifier")) = ANY($2::text[])"#,
        )
        .bind(project_id)
        .bind(chunk)
        .fetch_all(pool)
        .await?;
        found.extend(rows);
    }
    Ok(found)
}

/// A reading as a row of metrics, kept as long as monitors' are.
fn metric_row(
    owner: Owner,
    metric: Metric,
    value: f64,
    attributes: Map<String, Value>,
    as_of: DateTime<Utc>,
    retention_days: i64,
) -> Value {
    build_gauge_metric_row_full(
        owner.project_id,
        metric.0,
        value,
        as_of,
        attributes,
        Some(metric.2),
        retention_days,
        owner.connection_id,
        ENTITY_TYPE,
    )
}

/// Stores rows of metrics, and puts their names in the catalog
/// (`indexMetricNameServiceNameMap`).
async fn store(
    pool: &PgPool,
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    rows: &[Value],
    metrics: &[Metric],
) -> Result<(), String> {
    for batch in rows.chunks(INSERT_BATCH) {
        let mut body = String::new();
        for row in batch {
            body.push_str(&row.to_string());
            body.push('\n');
        }
        clickhouse
            .insert_json_each_row_bytes(METRIC_TABLE, body.as_bytes())
            .await
            .map_err(|error| error.to_string())?;
    }
    let entries: Vec<(&str, Option<&str>, Option<&str>)> = metrics
        .iter()
        .map(|(name, description, unit)| (*name, Some(*description), Some(*unit)))
        .collect();
    ensure_metric_type_catalog_entries(pool, project_id, &entries).await;
    Ok(())
}

/// `ManagedDeviceCheckInMetrics.record`: the devices' readings as of `as_of`, up to when the
/// service's check-ins are known. A read records its devices' hosts first
/// ([`super::hosts::record_hosts`]).
pub async fn record_check_ins(
    pool: &PgPool,
    clickhouse: &ClickHouseClient,
    owner: Owner,
    provider: Provider,
    devices: &[StoredDevice],
    as_of: DateTime<Utc>,
) -> Result<usize, String> {
    let mut readings = readings_of(provider, devices, as_of);
    if readings.is_empty() {
        return Ok(0);
    }
    let items = items_of(pool, owner)
        .await
        .map_err(|error| error.to_string())?;
    for reading in &mut readings {
        if let Some(name) = items
            .get(&reading.device)
            .and_then(|item| item.host_name.as_ref())
        {
            reading.host_name.clone_from(name);
        }
    }
    let names: Vec<String> = readings
        .iter()
        .map(|reading| reading.host_name.clone())
        .collect();
    let hosts = reported_hosts(pool, owner.project_id, &names)
        .await
        .map_err(|error| error.to_string())?;
    let retention_days = MonitorMetricRetention::shared()
        .retention_days(pool, Utc::now())
        .await;
    let project = owner.project_id.to_string();
    let mut rows = Vec::new();
    let mut metrics: Vec<Metric> = Vec::new();
    for reading in &readings {
        let is_host = hosts.contains(&reading.host_name);
        let key = match items.get(&reading.device) {
            Some(item) => item.entity_key.clone(),
            None => key_for_host(&project, &reading.host_name),
        };
        for (metric, value, more) in values_of(reading) {
            let mut attributes = attributes_of(owner, provider, reading, is_host);
            attributes.extend(
                more.into_iter()
                    .map(|(key, value)| (key.to_string(), json!(value))),
            );
            let mut row = metric_row(owner, metric, value, attributes, as_of, retention_days);
            row["entityKeys"] = json!([key]);
            row["hostEntityKey"] = json!(key);
            rows.push(row);
            if !metrics.contains(&metric) {
                metrics.push(metric);
            }
        }
    }
    store(pool, clickhouse, owner.project_id, &rows, &metrics).await?;
    Ok(readings.len())
}

/// How a read of a connection went, for its own alert
/// (`DeviceManagementConnectionReadOutcome`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadWent {
    /// It read everything.
    Success {
        /// Whether it recorded the readings of every device in service.
        every_device: bool,
    },
    /// The next one carries on.
    Partial {
        /// The same: the apps of some may wait though every device was read.
        every_device: bool,
    },
    /// It failed: the kind of failure, and why.
    Failed(&'static str, String),
    /// It is due: what the last one failed with, if it did.
    Due(Option<String>),
    /// The connection was turned off: nothing is due of it.
    Off,
}

/// A connection, as its alert's readings tell of it
/// (`DeviceManagementConnectionReadingInput`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadConnection {
    /// Whose it is.
    pub owner: Owner,
    /// Its name.
    pub name: String,
    /// Its service.
    pub provider: Provider,
    /// How often it is read.
    pub interval_minutes: i64,
    /// When it was made.
    pub created_at: Option<DateTime<Utc>>,
    /// When a read of it last worked.
    pub last_successful_read_at: Option<DateTime<Utc>>,
}

impl ReadConnection {
    /// What it is called: its name, or its service's when it has none.
    pub(crate) fn shown_name(&self) -> &str {
        match self.name.trim() {
            "" => self.provider.title(),
            name => name,
        }
    }
}

const CONNECTION_READ_AGE: Metric = (
    managed_devices::CONNECTION_READ_AGE,
    "Minutes since a device management connection last read its devices: 0 at a read that worked, more at each read that failed and whenever a read is due, and 0 once more when it is turned off, as nothing is due of it then. One reading per connection at every read, and each time a read of it is queued.",
    "min",
);

/// `getDeviceManagementConnectionReading`: the minutes since the connection last read its
/// devices, and what the alert tells with them.
fn connection_reading(
    connection: &ReadConnection,
    went: &ReadWent,
    as_of: DateTime<Utc>,
) -> (i64, Map<String, Value>) {
    let every_device = match went {
        ReadWent::Success { every_device } | ReadWent::Partial { every_device } => {
            Some(*every_device)
        }
        _ => None,
    };
    let has_worked = every_device.is_some();
    let is_overdue = matches!(went, ReadWent::Failed(..) | ReadWent::Due(_));
    let mut attributes = Map::new();
    let mut put = |key: &str, value: String| {
        attributes.insert(
            format!("oneuptime.managed_device.{key}"),
            Value::String(value),
        );
    };
    put("connection.id", connection.owner.connection_id.to_string());
    put("provider", connection.provider.as_str().to_string());
    put("connection.name", connection.shown_name().to_string());
    let (outcome, error) = match went {
        ReadWent::Success { .. } => ("success", None),
        ReadWent::Partial { .. } => ("partial", None),
        ReadWent::Failed(_, error) => ("failed", Some(error)),
        ReadWent::Due(error) => ("due", error.as_ref()),
        ReadWent::Off => ("off", None),
    };
    put("connection.read.outcome", outcome.to_string());
    put(
        "connection.read_interval",
        connection.interval_minutes.to_string(),
    );
    let last = if has_worked {
        Some(as_of)
    } else {
        connection.last_successful_read_at
    };
    if let Some(at) = last {
        put("connection.last_successful_read_at", iso(at));
    }
    if let Some(error) = error
        .map(|error| short_error(error))
        .filter(|error| !error.is_empty())
    {
        put("connection.last_error", error);
    }
    if let ReadWent::Failed(kind, _) = went {
        put("connection.read.failure_kind", (*kind).to_string());
    }
    if let Some(every_device) = every_device {
        attributes.insert(
            READ_EVERY_DEVICE.to_string(),
            json!(every_device.to_string()),
        );
    }
    let since = connection.last_successful_read_at.or(connection.created_at);
    let age = match since {
        Some(since) if is_overdue => (as_of - since).num_minutes().max(0),
        _ => 0,
    };
    (age, attributes)
}

/// `getDeviceManagementConnectionReadingError`: an error on one line, cut short.
fn short_error(error: &str) -> String {
    const MOST: usize = 500;
    let line = error.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.encode_utf16().count() <= MOST {
        return line;
    }
    let kept = crate::network_controller::meraki::substring_utf16(&line, MOST - 1);
    format!("{}…", kept.trim_end())
}

/// `DeviceManagementConnectionReadMetrics.record`: how the connections' reads went, for their
/// own alerts.
pub async fn record_connection_reads(
    pool: &PgPool,
    clickhouse: &ClickHouseClient,
    reads: &[(ReadConnection, ReadWent)],
    as_of: DateTime<Utc>,
) -> Result<(), String> {
    if reads.is_empty() {
        return Ok(());
    }
    let retention_days = MonitorMetricRetention::shared()
        .retention_days(pool, Utc::now())
        .await;
    let mut projects: Vec<(Uuid, Vec<Value>)> = Vec::new();
    for (connection, went) in reads {
        let (age, attributes) = connection_reading(connection, went, as_of);
        let row = metric_row(
            connection.owner,
            CONNECTION_READ_AGE,
            age as f64,
            attributes,
            as_of,
            retention_days,
        );
        let project_id = connection.owner.project_id;
        match projects
            .iter_mut()
            .find(|(project, _)| *project == project_id)
        {
            Some((_, rows)) => rows.push(row),
            None => projects.push((project_id, vec![row])),
        }
    }
    for (project_id, rows) in &projects {
        store(pool, clickhouse, *project_id, rows, &[CONNECTION_READ_AGE]).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;

    fn now() -> DateTime<Utc> {
        DateTime::from_timestamp(1_765_965_600, 0).unwrap_or_default()
    }

    fn device(id: &str, columns: Value, minutes_ago: Option<i64>) -> StoredDevice {
        StoredDevice {
            provider_device_id: id.to_string(),
            columns: columns.as_object().cloned().unwrap_or_default(),
            last_check_in_at: minutes_ago.map(|minutes| now() - Duration::minutes(minutes)),
            ..StoredDevice::default()
        }
    }

    fn owner() -> Owner {
        Owner {
            project_id: Uuid::from_u128(1),
            connection_id: Uuid::from_u128(2),
        }
    }

    #[test]
    fn each_device_in_service_has_its_readings() {
        let mut gone = device("d4", json!({ "deviceName": "Gone" }), Some(5));
        gone.removed_at = Some(now());
        let devices = [
            device(
                "d1",
                json!({
                    "deviceName": "Till 1", "groupName": "Stores", "batteryLevel": 80,
                    "securityPatchLevel": "2025-12-01",
                    "details": { "isCharging": false, "storageTotalBytes": 1000, "storageFreeBytes": 250 }
                }),
                Some(90),
            ),
            // Never checked in, being set up, and gone: no reading.
            device("d2", json!({ "deviceName": "New" }), None),
            device(
                "d3",
                json!({ "deviceName": "Setup", "providerState": 80 }),
                Some(1),
            ),
            gone,
            // An iPad has no Android patch, and 0 % is a battery that is not told.
            device(
                "d5",
                json!({ "platform": "ipados", "batteryLevel": 0, "securityPatchLevel": "2025-12-01",
                        "details": { "isCharging": true } }),
                Some(3),
            ),
        ];
        let readings = readings_of(Provider::Esper, &devices, now());
        let names: Vec<&str> = readings.iter().map(|reading| &*reading.name).collect();
        assert_eq!(names, vec!["Till 1", "d5"]);
        let values: Vec<Vec<(&str, f64)>> = readings
            .iter()
            .map(|reading| {
                values_of(reading)
                    .into_iter()
                    .map(|((name, _, _), value, _)| (name, value))
                    .collect()
            })
            .collect();
        assert_eq!(
            values,
            vec![
                vec![
                    ("oneuptime.managed_device.check_in.age", 90.0),
                    ("oneuptime.managed_device.security_patch.age", 16.0),
                    ("oneuptime.managed_device.battery.level", 80.0),
                    ("oneuptime.managed_device.battery.charging", 0.0),
                    ("oneuptime.managed_device.storage.used", 75.0),
                ],
                vec![("oneuptime.managed_device.check_in.age", 3.0)],
            ]
        );
        let attributes = readings
            .first()
            .map(|reading| attributes_of(owner(), Provider::Esper, reading, true))
            .unwrap_or_default();
        assert_eq!(attributes["resource.host.name"], "till 1");
        assert_eq!(attributes["oneuptime.managed_device.is_host"], "true");
        assert_eq!(attributes["oneuptime.managed_device.group"], "Stores");
        assert!(!attributes.contains_key("oneuptime.managed_device.alias"));
    }

    #[test]
    fn a_patch_level_that_is_no_day_has_no_age() {
        assert_eq!(patch_age_in_days("2025-12-17", now()), Some(0));
        assert_eq!(patch_age_in_days("2026-01-01", now()), Some(0));
        for none in ["", "2025-02-31", "2025-12", "December 2025", "25-12-1"] {
            assert_eq!(patch_age_in_days(none, now()), None, "{none}");
        }
    }

    #[test]
    fn a_connection_s_reading_counts_from_its_last_read_that_worked() {
        let connection = ReadConnection {
            owner: owner(),
            name: String::new(),
            provider: Provider::Soti,
            interval_minutes: 15,
            created_at: Some(now() - Duration::days(1)),
            last_successful_read_at: Some(now() - Duration::minutes(45)),
        };
        let reading = |went: ReadWent| connection_reading(&connection, &went, now());
        let (age, attributes) = reading(ReadWent::Failed("authentication", "no\n  good".into()));
        assert_eq!(age, 45);
        assert_eq!(
            Value::Object(attributes),
            json!({
                "oneuptime.managed_device.connection.id": owner().connection_id.to_string(),
                "oneuptime.managed_device.provider": "soti",
                "oneuptime.managed_device.connection.name": "SOTI MobiControl",
                "oneuptime.managed_device.connection.read.outcome": "failed",
                "oneuptime.managed_device.connection.read_interval": "15",
                "oneuptime.managed_device.connection.last_successful_read_at": "2025-12-17T09:15:00.000Z",
                "oneuptime.managed_device.connection.last_error": "no good",
                "oneuptime.managed_device.connection.read.failure_kind": "authentication",
            })
        );
        let whole = ReadWent::Success { every_device: true };
        let cut_short = ReadWent::Partial {
            every_device: false,
        };
        for (went, every_device) in [(whole, "true"), (cut_short, "false")] {
            let (age, attributes) = reading(went);
            assert_eq!(age, 0);
            assert_eq!(
                attributes["oneuptime.managed_device.connection.last_successful_read_at"],
                "2025-12-17T10:00:00.000Z"
            );
            assert_eq!(attributes[READ_EVERY_DEVICE], every_device);
        }
        let (age, attributes) = reading(ReadWent::Off);
        assert_eq!(age, 0);
        assert_eq!(
            Value::Object(attributes),
            json!({
                "oneuptime.managed_device.connection.id": owner().connection_id.to_string(),
                "oneuptime.managed_device.provider": "soti",
                "oneuptime.managed_device.connection.name": "SOTI MobiControl",
                "oneuptime.managed_device.connection.read.outcome": "off",
                "oneuptime.managed_device.connection.read_interval": "15",
                "oneuptime.managed_device.connection.last_successful_read_at": "2025-12-17T09:15:00.000Z",
            })
        );
        let never = ReadConnection {
            last_successful_read_at: None,
            ..connection.clone()
        };
        let (age, _) = connection_reading(&never, &ReadWent::Due(None), now());
        assert_eq!(age, 24 * 60);
        assert_eq!(short_error(&"x".repeat(600)).chars().count(), 500);
    }
}
