//! What an IoT fleet holds (`IoTDevice`): its devices, read from the `iot_*` series that they,
//! their gateway or the fleet's collector send, as Node's ingest read them
//! (`bufferIoTSnapshotMetric`, `flushIoTSnapshotBuffers` and `IoTDeviceService`'s
//! `bulkUpsert` and `bulkUpdateLatestMetrics`).
//!
//! A device is one row, by its `device.id`. Its kind is what it was last called: what says only
//! that a device is up or down names none, and is said of the same device. The fleet's own row
//! says how many rows there are and how many of these devices are online ([`refresh_counts`]).

use super::container_host::{parse_id, InventoryWriteError};
use super::snapshot::{int4, int8, keep_first, keep_newest, numeric, Reading};
use super::snapshot_throttle::{compute_fingerprint, SnapshotThrottle};
use super::{short_text, UPSERT_BATCH_SIZE};
use chrono::{DateTime, Utc};
use parking_lot::Mutex;
use sqlx::{PgPool, Postgres, QueryBuilder};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::LazyLock;
use std::time::Duration;
use uuid::Uuid;

/// The kind of a device that nothing has named one of.
const UNNAMED_KIND: &str = "Device";

/// How long after a count of a fleet's devices the next one may begin.
const BETWEEN_COUNTS: Duration = Duration::from_secs(1);

/// The fleets whose devices are counted by this process now, each with whether one of these
/// changed since.
static COUNTED: LazyLock<Mutex<HashMap<String, bool>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// `IOT_SNAPSHOT_METRIC_NAMES`.
pub fn is_snapshot_metric(name: &str) -> bool {
    matches!(
        name,
        "iot_device_up"
            | "iot_device_info"
            | "iot_battery_percent"
            | "iot_signal_strength_dbm"
            | "iot_temperature_celsius"
            | "iot_cpu_usage_ratio"
            | "iot_memory_usage_bytes"
            | "iot_memory_size_bytes"
            | "iot_uptime_seconds"
    )
}

/// One device as a request's readings say it (`IoTDeviceBufferEntry`).
#[derive(Debug, Clone, PartialEq)]
pub struct IoTEntry {
    /// `kind`: what its readings call it, if they do.
    pub kind: Option<String>,
    /// `device.id`.
    pub external_id: String,
    /// `name`.
    pub name: Option<String>,
    /// `deviceType`.
    pub device_type: Option<String>,
    /// `firmwareVersion`.
    pub firmware_version: Option<String>,
    /// `isUp`.
    pub is_up: Option<bool>,
    /// `uptimeSeconds`.
    pub uptime_seconds: Option<f64>,
    /// `latestCpuPercent`.
    pub cpu_percent: Option<f64>,
    /// `latestMemoryBytes`.
    pub memory_bytes: Option<f64>,
    /// `maxMemoryBytes`.
    pub max_memory_bytes: Option<f64>,
    /// `latestBatteryPercent`.
    pub battery_percent: Option<f64>,
    /// `latestSignalStrengthDbm`.
    pub signal_strength_dbm: Option<f64>,
    /// `latestTemperatureCelsius`.
    pub temperature_celsius: Option<f64>,
    /// The latest of its readings.
    pub observed_at: DateTime<Utc>,
}

impl IoTEntry {
    /// Whether it says what the device measured, and not only what it is and whether it is up.
    fn has_readings(&self) -> bool {
        [
            self.cpu_percent,
            self.memory_bytes,
            self.max_memory_bytes,
            self.battery_percent,
            self.signal_strength_dbm,
            self.temperature_celsius,
        ]
        .iter()
        .any(Option::is_some)
    }
}

/// What a request says of one fleet.
#[derive(Debug, Clone, Default)]
pub struct IoTSnapshot {
    /// By `externalId`.
    entries: BTreeMap<String, IoTEntry>,
}

impl IoTSnapshot {
    /// `bufferIoTSnapshotMetric`: one reading of the fleet's devices.
    pub fn observe(&mut self, reading: &Reading<'_>, received_at: DateTime<Utc>) {
        let Some(external_id) = reading.label("device.id") else {
            return;
        };
        // The clock of a device may run ahead. It is not seen later than it was heard, or what is
        // said of it next, that it is offline, would be older.
        let observed_at = reading.observed_at.min(received_at);
        let text = |key: &str| reading.label(key).map(str::to_string);
        let mut entry = IoTEntry {
            kind: reading.label("iot.device.kind").map(short_text),
            external_id: short_text(external_id),
            name: None,
            device_type: text("iot.device.type"),
            firmware_version: text("iot.device.firmware"),
            is_up: None,
            uptime_seconds: None,
            cpu_percent: None,
            memory_bytes: None,
            max_memory_bytes: None,
            battery_percent: None,
            signal_strength_dbm: None,
            temperature_celsius: None,
            observed_at,
        };
        match reading.metric {
            "iot_device_up" => entry.is_up = Some(reading.is_on()),
            "iot_device_info" => entry.name = text("name"),
            "iot_battery_percent" => entry.battery_percent = Some(reading.value),
            "iot_signal_strength_dbm" => entry.signal_strength_dbm = Some(reading.value),
            "iot_temperature_celsius" => entry.temperature_celsius = Some(reading.value),
            "iot_cpu_usage_ratio" => entry.cpu_percent = Some(reading.value * 100.0),
            "iot_memory_usage_bytes" => entry.memory_bytes = Some(reading.whole()),
            "iot_memory_size_bytes" => entry.max_memory_bytes = Some(reading.whole()),
            "iot_uptime_seconds" => entry.uptime_seconds = Some(reading.whole()),
            _ => return,
        }
        self.fold(entry);
    }

    /// `foldIoTDeviceSnapshot`.
    fn fold(&mut self, patch: IoTEntry) {
        let Some(existing) = self.entries.get_mut(&patch.external_id) else {
            self.entries.insert(patch.external_id.clone(), patch);
            return;
        };
        let newer = patch.observed_at >= existing.observed_at;
        keep_first!(existing, patch, name, device_type, firmware_version);
        keep_newest!(
            existing,
            patch,
            newer,
            kind,
            is_up,
            uptime_seconds,
            cpu_percent,
            memory_bytes,
            max_memory_bytes,
            battery_percent,
            signal_strength_dbm,
            temperature_celsius,
        );
        existing.observed_at = existing.observed_at.max(patch.observed_at);
    }
}

/// What a request says of the IoT fleets, by fleet row id.
#[derive(Debug, Default)]
pub struct IoTInventory {
    /// By fleet.
    pub fleets: BTreeMap<String, IoTSnapshot>,
}

impl IoTInventory {
    /// Whether it holds nothing to write.
    pub fn is_empty(&self) -> bool {
        self.fleets.values().all(|fleet| fleet.entries.is_empty())
    }

    /// `flushIoTSnapshotBuffers`. Never fails: a failure is logged.
    pub async fn flush(self, pool: &PgPool, project_id: &str) {
        let throttle = SnapshotThrottle::global();
        for (fleet_id, snapshot) in self.fleets {
            let selection = throttle
                .filter_due(
                    "iot-device",
                    snapshot.entries.into_values().collect(),
                    |entry: &IoTEntry| format!("{fleet_id}:{}", entry.external_id),
                    |entry: &IoTEntry| {
                        compute_fingerprint(&[
                            entry.kind.as_deref().into(),
                            entry.name.as_deref().into(),
                            entry.device_type.as_deref().into(),
                            entry.firmware_version.as_deref().into(),
                            entry.is_up.into(),
                        ])
                    },
                )
                .await;
            if selection.due.is_empty() {
                continue;
            }
            match write_entries(pool, project_id, &fleet_id, &selection.due).await {
                Ok(is_another_count) => {
                    selection.commit();
                    if is_another_count {
                        count_devices(pool, &fleet_id).await;
                    }
                }
                Err(err) => {
                    selection.release().await;
                    tracing::warn!(
                        "IoT snapshot writeback (inventory) failed for fleet {fleet_id}: {err}"
                    );
                }
            }
        }
    }
}

/// A row of a device, as it is read: its `externalId` before what [`KnownDevice`] holds.
type DeviceRow = (String, Uuid, String, Option<bool>, DateTime<Utc>);

/// A device as the inventory has it.
struct KnownDevice {
    id: Uuid,
    kind: String,
    is_up: Option<bool>,
    last_seen_at: DateTime<Utc>,
}

/// What the inventory has of `devices`, by their `externalId`.
async fn known_devices(
    pool: &PgPool,
    project: Uuid,
    fleet: Uuid,
    devices: &[&str],
) -> Result<HashMap<String, KnownDevice>, sqlx::Error> {
    let read = || {
        sqlx::query_as::<_, DeviceRow>(
            r#"SELECT "externalId", "_id", "kind", "isUp", "lastSeenAt" FROM "IoTDevice"
               WHERE "projectId" = $1 AND "iotFleetId" = $2 AND "externalId" = ANY($3)
                 AND "deletedAt" IS NULL"#,
        )
        .bind(project)
        .bind(fleet)
        .bind(devices)
        .fetch_all(pool)
    };
    let mut rows = read().await?;
    let found = rows.iter().map(|(device, ..)| device);
    if found.collect::<BTreeSet<_>>().len() < rows.len() {
        merge_second_rows(pool, Some((fleet, devices))).await?;
        rows = read().await?;
    }
    Ok(rows
        .into_iter()
        .map(|(external_id, id, kind, is_up, last_seen_at)| {
            let device = KnownDevice {
                id,
                kind,
                is_up,
                last_seen_at,
            };
            (external_id, device)
        })
        .collect())
}

/// `IoTDeviceService.bulkUpsert` and then `bulkUpdateLatestMetrics`. Whether the fleet has more
/// devices since, or others of them are online.
async fn write_entries(
    pool: &PgPool,
    project_id: &str,
    fleet_id: &str,
    entries: &[IoTEntry],
) -> Result<bool, InventoryWriteError> {
    let project = parse_id(project_id)?;
    let fleet = parse_id(fleet_id)?;
    let mut is_another_count = false;
    for chunk in entries.chunks(UPSERT_BATCH_SIZE) {
        let mut devices: Vec<&str> = chunk.iter().map(|e| e.external_id.as_str()).collect();
        let known = known_devices(pool, project, fleet, &devices).await?;
        let written: Vec<(&IoTEntry, &str)> = chunk
            .iter()
            .map(|entry| {
                let named = entry.kind.as_deref();
                let kind = match known.get(&entry.external_id) {
                    // What it was called before it was last seen is over.
                    Some(known) => named
                        .filter(|_| entry.observed_at >= known.last_seen_at)
                        .unwrap_or(&known.kind),
                    None => named.unwrap_or(UNNAMED_KIND),
                };
                (entry, kind)
            })
            .collect();

        rename_kinds(pool, &known, &written).await?;
        upsert_devices(pool, project, fleet, &written).await?;
        update_latest_readings(pool, project, fleet, &written).await?;

        is_another_count |= written.iter().any(|(entry, _)| {
            known
                .get(&entry.external_id)
                .is_none_or(|known| entry.is_up.is_some() && entry.is_up != known.is_up)
        });
        devices.retain(|device| !known.contains_key(*device));
        if !devices.is_empty() {
            // Another message of a new device may have come with it and called it something else.
            merge_second_rows(pool, Some((fleet, devices.as_slice()))).await?;
        }
    }
    Ok(is_another_count)
}

/// Gives the devices that are called something else now their new kind.
async fn rename_kinds(
    pool: &PgPool,
    known: &HashMap<String, KnownDevice>,
    written: &[(&IoTEntry, &str)],
) -> Result<(), sqlx::Error> {
    let (ids, kinds): (Vec<Uuid>, Vec<&str>) = written
        .iter()
        .filter_map(|(entry, kind)| {
            let known = known.get(&entry.external_id)?;
            (known.kind != *kind).then_some((known.id, *kind))
        })
        .unzip();
    if ids.is_empty() {
        return Ok(());
    }
    sqlx::query(
        r#"UPDATE "IoTDevice" AS d SET "kind" = n."kind", "updatedAt" = now()
           FROM UNNEST($1::uuid[], $2::text[]) AS n("_id", "kind")
           WHERE d."_id" = n."_id""#,
    )
    .bind(&ids)
    .bind(&kinds)
    .execute(pool)
    .await?;
    Ok(())
}

/// Writes each device, with its kind.
async fn upsert_devices(
    pool: &PgPool,
    project: Uuid,
    fleet: Uuid,
    devices: &[(&IoTEntry, &str)],
) -> Result<(), sqlx::Error> {
    let mut query = QueryBuilder::<Postgres>::new(
        r#"INSERT INTO "IoTDevice" (
          "projectId", "iotFleetId", "kind", "externalId", "name", "deviceType",
          "firmwareVersion", "isUp", "uptimeSeconds", "lastSeenAt", "version",
          "createdByActorType") "#,
    );
    query.push_values(devices, |mut row, (entry, kind)| {
        let short = |value: &Option<String>| value.as_deref().map(short_text);
        row.push_bind(project)
            .push_bind(fleet)
            .push_bind(*kind)
            .push_bind(&entry.external_id)
            .push_bind(short(&entry.name))
            .push_bind(short(&entry.device_type))
            .push_bind(short(&entry.firmware_version))
            .push_bind(entry.is_up)
            .push_bind(int4(entry.uptime_seconds))
            .push_bind(entry.observed_at)
            .push_bind(0_i32)
            .push("'System'");
    });
    query.push(
        r#" ON CONFLICT ("projectId", "iotFleetId", "kind", "externalId") DO UPDATE SET
          "name" = COALESCE(EXCLUDED."name", "IoTDevice"."name"),
          "deviceType" = COALESCE(EXCLUDED."deviceType", "IoTDevice"."deviceType"),
          "firmwareVersion" = COALESCE(EXCLUDED."firmwareVersion", "IoTDevice"."firmwareVersion"),
          "isUp" = COALESCE(EXCLUDED."isUp", "IoTDevice"."isUp"),
          "uptimeSeconds" = COALESCE(EXCLUDED."uptimeSeconds", "IoTDevice"."uptimeSeconds"),
          "lastSeenAt" = EXCLUDED."lastSeenAt",
          "updatedAt" = now()
        WHERE EXCLUDED."lastSeenAt" >= "IoTDevice"."lastSeenAt""#,
    );
    query.build().execute(pool).await?;
    Ok(())
}

/// Writes what the devices measured, of those that say it. The readings of a device are as old as
/// its own clock says, so what is said of it by another is none of them.
async fn update_latest_readings(
    pool: &PgPool,
    project: Uuid,
    fleet: Uuid,
    devices: &[(&IoTEntry, &str)],
) -> Result<(), sqlx::Error> {
    let measured: Vec<_> = devices.iter().filter(|(e, _)| e.has_readings()).collect();
    if measured.is_empty() {
        return Ok(());
    }
    let mut query = QueryBuilder::<Postgres>::new(
        r#"UPDATE "IoTDevice" AS p SET
          "latestCpuPercent" = COALESCE(v."cpu", p."latestCpuPercent"),
          "latestMemoryBytes" = COALESCE(v."mem", p."latestMemoryBytes"),
          "maxMemoryBytes" = COALESCE(v."maxMem", p."maxMemoryBytes"),
          "latestMemoryPercent" = COALESCE(v."memPct", p."latestMemoryPercent"),
          "latestBatteryPercent" = COALESCE(v."battery", p."latestBatteryPercent"),
          "latestSignalStrengthDbm" = COALESCE(v."signal", p."latestSignalStrengthDbm"),
          "latestTemperatureCelsius" = COALESCE(v."temp", p."latestTemperatureCelsius"),
          "metricsUpdatedAt" = v."observedAt",
          "updatedAt" = now()
        FROM ("#,
    );
    query.push_values(measured, |mut row, (entry, kind)| {
        let memory_percent = match (entry.memory_bytes, entry.max_memory_bytes) {
            (Some(used), Some(max)) if max > 0.0 => Some((used / max) * 100.0),
            _ => None,
        };
        row.push_bind(*kind)
            .push_bind(&entry.external_id)
            .push_bind(numeric(entry.cpu_percent))
            .push_unseparated("::numeric")
            .push_bind(int8(entry.memory_bytes))
            .push_bind(int8(entry.max_memory_bytes));
        for value in [
            memory_percent,
            entry.battery_percent,
            entry.signal_strength_dbm,
            entry.temperature_celsius,
        ] {
            row.push_bind(numeric(value)).push_unseparated("::numeric");
        }
        row.push_bind(entry.observed_at);
    });
    query
        .push(
            r#") AS v("kind", "externalId", "cpu", "mem", "maxMem", "memPct", "battery",
            "signal", "temp", "observedAt")
          WHERE p."projectId" = "#,
        )
        .push_bind(project)
        .push(r#" AND p."iotFleetId" = "#)
        .push_bind(fleet)
        .push(
            r#" AND p."kind" = v."kind" AND p."externalId" = v."externalId"
            AND (p."metricsUpdatedAt" IS NULL OR v."observedAt" >= p."metricsUpdatedAt")"#,
        );
    query.build().execute(pool).await?;
    Ok(())
}

/// What a row says of its device, and when it was said.
const SAID: [(&str, &str); 12] = [
    ("name", "lastSeenAt"),
    ("deviceType", "lastSeenAt"),
    ("firmwareVersion", "lastSeenAt"),
    ("isUp", "lastSeenAt"),
    ("uptimeSeconds", "lastSeenAt"),
    ("latestCpuPercent", "metricsUpdatedAt"),
    ("latestMemoryBytes", "metricsUpdatedAt"),
    ("maxMemoryBytes", "metricsUpdatedAt"),
    ("latestMemoryPercent", "metricsUpdatedAt"),
    ("latestBatteryPercent", "metricsUpdatedAt"),
    ("latestSignalStrengthDbm", "metricsUpdatedAt"),
    ("latestTemperatureCelsius", "metricsUpdatedAt"),
];

/// Leaves each device one row: the one with a kind that something named, and of these the one
/// seen last. It has what was said last of the device in any of them. Looks at the devices `of` a
/// fleet, or at all there are, and answers how many had more than one.
pub async fn merge_second_rows(
    pool: &PgPool,
    of: Option<(Uuid, &[&str])>,
) -> Result<u64, sqlx::Error> {
    let of_a_fleet = r#"AND "iotFleetId" = $1 AND "externalId" = ANY($2)"#;
    let of_a_fleet = if of.is_some() { of_a_fleet } else { "" };
    let last_said: String = SAID
        .iter()
        .map(|(column, at)| {
            format!(
                r#", (ARRAY_AGG("{column}" ORDER BY "{at}" DESC NULLS LAST)
                     FILTER (WHERE "{column}" IS NOT NULL))[1] AS "{column}""#
            )
        })
        .collect();
    let kept: String = SAID
        .iter()
        .map(|(column, at)| {
            format!(
                r#""{column}" = CASE WHEN s."{at}" > d."{at}"
                     THEN COALESCE(s."{column}", d."{column}")
                     ELSE COALESCE(d."{column}", s."{column}") END, "#
            )
        })
        .collect();
    let sql = format!(
        r#"WITH "device" AS (
               SELECT "iotFleetId", "externalId" FROM "IoTDevice"
               WHERE "deletedAt" IS NULL {of_a_fleet}
               GROUP BY "iotFleetId", "externalId" HAVING COUNT(*) > 1
           ), "row" AS (
               SELECT d."_id", FIRST_VALUE(d."_id") OVER (
                          PARTITION BY d."iotFleetId", d."externalId"
                          ORDER BY d."kind" <> '{UNNAMED_KIND}' DESC, d."lastSeenAt" DESC, d."_id"
                      ) AS "kept"
               FROM "IoTDevice" AS d JOIN "device" USING ("iotFleetId", "externalId")
               WHERE d."deletedAt" IS NULL
           ), "gone" AS (
               DELETE FROM "IoTDevice" AS d USING "row" AS r
               WHERE d."_id" = r."_id" AND r."_id" <> r."kept"
               RETURNING r."kept", d.*
           ), "said" AS (
               SELECT "kept", MAX("lastSeenAt") AS "lastSeenAt",
                      MAX("metricsUpdatedAt") AS "metricsUpdatedAt"{last_said}
               FROM "gone" GROUP BY "kept"
           )
           UPDATE "IoTDevice" AS d
           SET {kept}"lastSeenAt" = GREATEST(d."lastSeenAt", s."lastSeenAt"),
               "metricsUpdatedAt" = GREATEST(d."metricsUpdatedAt", s."metricsUpdatedAt"),
               "updatedAt" = now()
           FROM "said" AS s WHERE d."_id" = s."kept""#
    );
    let mut query = sqlx::query(sqlx::AssertSqlSafe(sql));
    if let Some((fleet, devices)) = of {
        query = query.bind(fleet).bind(devices);
    }
    Ok(query.execute(pool).await?.rows_affected())
}

/// Has the fleet's own row say how many devices it has, now that one of them came, or went on or
/// off. Devices that send for themselves do so one by one, and those of a large fleet at once: here
/// one count runs at a time, and another one after it when a device changed meanwhile.
async fn count_devices(pool: &PgPool, fleet_id: &str) {
    {
        let mut counted = COUNTED.lock();
        if let Some(has_changed) = counted.get_mut(fleet_id) {
            *has_changed = true;
            return;
        }
        counted.insert(fleet_id.to_string(), false);
    }
    let (pool, fleet) = (pool.clone(), fleet_id.to_string());
    let counting = tokio::spawn(async move {
        loop {
            if let Err(err) = refresh_counts(&pool, std::slice::from_ref(&fleet)).await {
                tracing::warn!("The devices of IoT fleet {fleet} could not be counted: {err}");
            }
            if !has_changed_since(&fleet) {
                break;
            }
            tokio::time::sleep(BETWEEN_COUNTS).await;
        }
    });
    // The count goes on by itself when it takes longer.
    if let Ok(Err(err)) = tokio::time::timeout(BETWEEN_COUNTS, counting).await {
        tracing::warn!("The count of the devices of IoT fleet {fleet_id} stopped: {err}");
    }
}

/// Whether a device of a fleet changed while its devices were counted. The count of one of which
/// none did is over.
fn has_changed_since(fleet_id: &str) -> bool {
    let mut counted = COUNTED.lock();
    let has_changed = counted.insert(fleet_id.to_string(), false) == Some(true);
    if !has_changed {
        counted.remove(fleet_id);
    }
    has_changed
}

/// Writes how many devices the inventory has of each fleet, and how many of them are online, to the
/// fleet's own row, where that says something else.
pub async fn refresh_counts(pool: &PgPool, fleet_ids: &[String]) -> Result<(), sqlx::Error> {
    if fleet_ids.is_empty() {
        return Ok(());
    }
    let mut transaction = pool.begin().await?;
    // The rows are held before anything is counted: of two requests written at once, the one that
    // counts last has the devices of both.
    sqlx::query(
        r#"SELECT 1 FROM "IoTFleet"
            WHERE "_id" = ANY($1::text[]::uuid[])
            ORDER BY "_id"
              FOR NO KEY UPDATE"#,
    )
    .bind(fleet_ids)
    .execute(&mut *transaction)
    .await?;
    sqlx::query(
        r#"UPDATE "IoTFleet" AS f
              SET "deviceCount" = held."devices",
                  "onlineDeviceCount" = held."online",
                  "updatedAt" = now()
             FROM (
               SELECT fleet."_id",
                      COUNT(d."_id")::int AS "devices",
                      COUNT(d."_id") FILTER (WHERE d."isUp" IS TRUE)::int AS "online"
                 FROM "IoTFleet" AS fleet
                 LEFT JOIN "IoTDevice" AS d
                   ON d."iotFleetId" = fleet."_id" AND d."deletedAt" IS NULL
                WHERE fleet."_id" = ANY($1::text[]::uuid[])
                GROUP BY fleet."_id"
             ) AS held
            WHERE f."_id" = held."_id"
              AND (f."deviceCount", f."onlineDeviceCount")
                IS DISTINCT FROM (held."devices", held."online")"#,
    )
    .bind(fleet_ids)
    .execute(&mut *transaction)
    .await?;
    transaction.commit().await
}
