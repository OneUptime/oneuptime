//! What an IoT fleet holds (`IoTDevice`): its devices, read from the `iot_*` series the
//! fleet's collector or gateway sends as Node's ingest read them
//! (`bufferIoTSnapshotMetric`, `flushIoTSnapshotBuffers` and `IoTDeviceService`'s
//! `bulkUpsert` and `bulkUpdateLatestMetrics`), and the fleet's own counts
//! (`deriveIoTFleetSnapshotExtras`).

use super::container_host::{parse_id, InventoryWriteError};
use super::heartbeat::{self, count_value, Extras, IOT_FLEET};
use super::snapshot::{int4, int8, keep_first, keep_newest, numeric, Reading};
use super::snapshot_throttle::{compute_fingerprint, SnapshotThrottle};
use super::{short_text, UPSERT_BATCH_SIZE};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use sqlx::{PgPool, Postgres, QueryBuilder};
use std::collections::BTreeMap;

/// `IOT_MAX_FUTURE_CLOCK_SKEW_MINUTES`: a device's clock may run this far ahead; a reading
/// further ahead is dated when it arrived, or the device would read as seen for as long as
/// its clock is wrong.
const MAX_FUTURE_CLOCK_SKEW_MINUTES: i64 = 5;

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
    /// `kind`: `Device`, or what its readings call it.
    pub kind: String,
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

/// What a request says of one fleet.
#[derive(Debug, Clone, Default)]
pub struct IoTSnapshot {
    /// By `<kind>|<externalId>`.
    entries: BTreeMap<String, IoTEntry>,
    saw_device_identity: bool,
    saw_device_up: bool,
}

impl IoTSnapshot {
    /// `bufferIoTSnapshotMetric`: one reading of the fleet's devices.
    pub fn observe(&mut self, reading: &Reading<'_>, received_at: DateTime<Utc>) {
        let Some(external_id) = reading.label("device.id") else {
            return;
        };
        let latest = received_at + ChronoDuration::minutes(MAX_FUTURE_CLOCK_SKEW_MINUTES);
        let observed_at = if reading.observed_at > latest {
            received_at
        } else {
            reading.observed_at
        };
        let text = |key: &str| reading.label(key).map(str::to_string);
        let mut entry = IoTEntry {
            kind: short_text(reading.label("iot.device.kind").unwrap_or("Device")),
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
            "iot_device_up" => {
                entry.is_up = Some(reading.is_on());
                self.saw_device_identity = true;
                self.saw_device_up = true;
            }
            "iot_device_info" => {
                entry.name = text("name");
                self.saw_device_identity = true;
            }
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
        let key = format!("{}|{}", patch.kind, patch.external_id);
        let Some(existing) = self.entries.get_mut(&key) else {
            self.entries.insert(key, patch);
            return;
        };
        let newer = patch.observed_at >= existing.observed_at;
        keep_first!(existing, patch, name, device_type, firmware_version);
        keep_newest!(
            existing,
            patch,
            newer,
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

    /// `deriveIoTFleetSnapshotExtras`.
    fn extras(&self) -> Extras {
        let online = self
            .entries
            .values()
            .filter(|entry| entry.is_up == Some(true))
            .count();
        vec![
            ("agentVersion", None),
            (
                "deviceCount",
                self.saw_device_identity
                    .then(|| count_value(self.entries.len())),
            ),
            (
                "onlineDeviceCount",
                self.saw_device_up.then(|| count_value(online)),
            ),
        ]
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
            let extras = snapshot.extras();
            let selection = throttle
                .filter_due(
                    "iot-device",
                    snapshot.entries.into_values().collect(),
                    |entry: &IoTEntry| format!("{fleet_id}:{}:{}", entry.kind, entry.external_id),
                    |entry: &IoTEntry| {
                        compute_fingerprint(&[
                            entry.name.as_deref().into(),
                            entry.device_type.as_deref().into(),
                            entry.firmware_version.as_deref().into(),
                            entry.is_up.into(),
                        ])
                    },
                )
                .await;
            if !selection.due.is_empty() {
                match write_entries(pool, project_id, &fleet_id, &selection.due).await {
                    Ok(()) => selection.commit(),
                    Err(err) => {
                        selection.release().await;
                        tracing::warn!(
                            "IoT snapshot writeback (inventory) failed for fleet {fleet_id}: {err}"
                        );
                    }
                }
            }
            if extras.iter().any(|(_, value)| value.is_some()) {
                heartbeat::write_extras(pool, &IOT_FLEET, &fleet_id, &extras).await;
            }
        }
    }
}

/// `IoTDeviceService.bulkUpsert` and then `bulkUpdateLatestMetrics`.
pub async fn write_entries(
    pool: &PgPool,
    project_id: &str,
    fleet_id: &str,
    entries: &[IoTEntry],
) -> Result<(), InventoryWriteError> {
    let project = parse_id(project_id)?;
    let fleet = parse_id(fleet_id)?;
    for chunk in entries.chunks(UPSERT_BATCH_SIZE) {
        let mut query = QueryBuilder::<Postgres>::new(
            r#"INSERT INTO "IoTDevice" (
              "projectId", "iotFleetId", "kind", "externalId", "name", "deviceType",
              "firmwareVersion", "isUp", "uptimeSeconds", "lastSeenAt", "version",
              "createdByActorType") "#,
        );
        query.push_values(chunk, |mut row, entry| {
            let short = |value: &Option<String>| value.as_deref().map(short_text);
            row.push_bind(project)
                .push_bind(fleet)
                .push_bind(&entry.kind)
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
    }
    for chunk in entries.chunks(UPSERT_BATCH_SIZE) {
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
        query.push_values(chunk, |mut row, entry| {
            let memory_percent = match (entry.memory_bytes, entry.max_memory_bytes) {
                (Some(used), Some(max)) if max > 0.0 => Some((used / max) * 100.0),
                _ => None,
            };
            row.push_bind(&entry.kind)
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
    }
    Ok(())
}
