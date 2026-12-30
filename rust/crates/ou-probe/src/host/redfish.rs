//! Out-of-band bare-metal BMC collector via DMTF Redfish v1
//! (`packages/Probe/Utils/Host/RedfishHostCollector.ts` at `9d77202ce4e`).
//!
//! Reads only standard GET endpoints under `/redfish/v1/Systems` and
//! `/redfish/v1/Chassis` over verified HTTPS (strict CA chain or SHA-256
//! certificate pinning) — never sends power/reset POST actions.

use crate::host::otlp::{
    build_host_otlp_metrics, HostHardwareMetricSnapshot, HostMemorySnapshot, HostMetricsSnapshot,
};
use crate::host::tls::{HostHttpClient, HostHttpRequest, HostTransportError, MappedHostError};
use crate::host::types::{
    HostCollectionCredentials, HostCollectionErrorCode, HostCollectionJob, HostCollectionProtocol,
    HostCollectionReport, HostCollectionSummary, HostConnectionTestJob, HostConnectionTestReport,
    HostPresentedIdentity,
};
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use chrono::{DateTime, SecondsFormat, Utc};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::sync::Arc;

const REDFISH_SYSTEMS_PATH: &str = "/redfish/v1/Systems";
const REDFISH_CHASSIS_PATH: &str = "/redfish/v1/Chassis";
const MAX_STORAGE_CONTROLLERS: usize = 8;
const MAX_DRIVES: usize = 32;

type RedfishObj = Map<String, Value>;

#[derive(Debug)]
struct RedfishFailure {
    error_code: HostCollectionErrorCode,
    message: String,
    presented_identity: Option<Box<HostPresentedIdentity>>,
}

impl RedfishFailure {
    fn new(error_code: HostCollectionErrorCode, message: impl Into<String>) -> Self {
        Self {
            error_code,
            message: message.into(),
            presented_identity: None,
        }
    }

    fn from_transport(err: HostTransportError) -> Self {
        let mapped: MappedHostError = err.into_mapped();
        Self {
            error_code: mapped.error_code,
            message: mapped.error_message,
            presented_identity: mapped.presented_identity.map(Box::new),
        }
    }
}

fn as_object(val: Option<&Value>) -> Option<&RedfishObj> {
    val.and_then(Value::as_object)
}

fn as_array(val: Option<&Value>) -> &[Value] {
    val.and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[])
}

fn as_str(val: Option<&Value>) -> Option<String> {
    val.and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

fn as_f64(val: Option<&Value>) -> Option<f64> {
    val.and_then(Value::as_f64).filter(|n| n.is_finite())
}

/// Maps DMTF Redfish `Status.Health` (`"OK"`, `"Warning"`, `"Critical"`) into a
/// numeric severity gauge: `0 = OK`, `1 = Warning`, `2 = Critical`.
pub fn map_redfish_health_code(status_val: Option<&Value>) -> Option<f64> {
    let status = as_object(status_val)?;
    let state = as_str(status.get("State"))
        .unwrap_or_default()
        .to_ascii_lowercase();
    if state == "absent" || state == "unavailableoffline" {
        return None;
    }
    let health = as_str(status.get("Health"))
        .or_else(|| as_str(status.get("HealthRollup")))
        .unwrap_or_default()
        .to_ascii_lowercase();
    match health.as_str() {
        "ok" => Some(0.0),
        "warning" => Some(1.0),
        "critical" => Some(2.0),
        _ => None,
    }
}

/// Maps DMTF Redfish `PowerState` into `1` (On/PoweringOn) or `0` (Off/PoweringOff).
pub fn map_redfish_power_state(power_state: Option<&str>) -> Option<f64> {
    match power_state?.trim().to_ascii_lowercase().as_str() {
        "on" | "poweringon" => Some(1.0),
        "off" | "poweringoff" => Some(0.0),
        _ => None,
    }
}

fn make_basic_auth_header(credentials: &HostCollectionCredentials) -> String {
    let raw = format!(
        "{}:{}",
        credentials.username.as_deref().unwrap_or(""),
        credentials.password.as_deref().unwrap_or("")
    );
    format!("Basic {}", STANDARD.encode(raw.as_bytes()))
}

async fn fetch_redfish_json(
    client: &dyn HostHttpClient,
    path: &str,
    auth_header: &str,
    required: bool,
) -> Result<Option<RedfishObj>, RedfishFailure> {
    if !path.starts_with('/') {
        return Ok(None);
    }

    let mut headers = BTreeMap::new();
    headers.insert("Accept".to_string(), "application/json".to_string());
    headers.insert("Authorization".to_string(), auth_header.to_string());

    let res = client
        .request(HostHttpRequest {
            method: "GET".to_string(),
            path: path.to_string(),
            headers,
            body: None,
        })
        .await
        .map_err(RedfishFailure::from_transport)?;

    if res.status_code == 401 {
        return Err(RedfishFailure::new(
            HostCollectionErrorCode::AuthenticationFailed,
            "Redfish BMC authentication was rejected (HTTP 401). Polling has been paused to prevent BMC lockout. Check the read-only BMC username and password and click Try again.",
        ));
    }

    if res.status_code == 403 {
        return Err(RedfishFailure::new(
            HostCollectionErrorCode::PermissionDenied,
            "Redfish BMC denied access (HTTP 403). Grant the monitoring user the ReadOnly Redfish role.",
        ));
    }

    if !(200..300).contains(&res.status_code) {
        if required {
            return Err(RedfishFailure::new(
                HostCollectionErrorCode::ProtocolError,
                format!("Redfish endpoint {path} returned HTTP {}.", res.status_code),
            ));
        }
        return Ok(None);
    }

    match serde_json::from_str::<Value>(&res.body) {
        Ok(Value::Object(obj)) => Ok(Some(obj)),
        _ => {
            if required {
                Err(RedfishFailure::new(
                    HostCollectionErrorCode::ProtocolError,
                    format!("Redfish endpoint {path} did not return valid JSON."),
                ))
            } else {
                Ok(None)
            }
        }
    }
}

fn first_member_odata_id(collection: Option<&RedfishObj>) -> Option<String> {
    let col = collection?;
    for item in as_array(col.get("Members")) {
        if let Some(id) = as_str(as_object(Some(item)).and_then(|o| o.get("@odata.id"))) {
            return Some(id);
        }
    }
    None
}

/// Raw JSON payloads collected from Redfish GET endpoints.
#[derive(Debug, Default)]
pub struct RedfishCollectedData {
    /// First `/redfish/v1/Systems/<id>` resource.
    pub system: Option<RedfishObj>,
    /// First `/redfish/v1/Chassis/<id>` resource.
    pub chassis: Option<RedfishObj>,
    /// Chassis `Power` resource.
    pub power: Option<RedfishObj>,
    /// Chassis `Thermal` resource.
    pub thermal: Option<RedfishObj>,
    /// Storage `Drives` resources.
    pub drives: Vec<RedfishObj>,
}

/// Normalizes collected Redfish BMC JSON into [`HostMetricsSnapshot`] and
/// [`HostCollectionSummary`] (`buildRedfishHostSnapshot`).
pub fn build_redfish_host_snapshot(
    data: &RedfishCollectedData,
    host_identifier: &str,
    collected_at_ms: i64,
) -> (HostMetricsSnapshot, HostCollectionSummary) {
    let system = data.system.as_ref();
    let chassis = data.chassis.as_ref();
    let mut hardware_metrics: Vec<HostHardwareMetricSnapshot> = Vec::new();

    let hostname = as_str(system.and_then(|s| s.get("HostName")))
        .or_else(|| as_str(system.and_then(|s| s.get("Name"))))
        .or_else(|| as_str(chassis.and_then(|c| c.get("Name"))));
    let manufacturer = as_str(system.and_then(|s| s.get("Manufacturer")))
        .or_else(|| as_str(chassis.and_then(|c| c.get("Manufacturer"))));
    let model = as_str(system.and_then(|s| s.get("Model")))
        .or_else(|| as_str(chassis.and_then(|c| c.get("Model"))));
    let serial_number = as_str(system.and_then(|s| s.get("SerialNumber")))
        .or_else(|| as_str(chassis.and_then(|c| c.get("SerialNumber"))));
    let firmware_version = as_str(system.and_then(|s| s.get("BiosVersion")));

    let proc_summary = as_object(system.and_then(|s| s.get("ProcessorSummary")));
    let cpu_cores = as_f64(proc_summary.and_then(|p| p.get("LogicalProcessorCount")))
        .or_else(|| as_f64(proc_summary.and_then(|p| p.get("CoreCount"))))
        .or_else(|| as_f64(proc_summary.and_then(|p| p.get("Count"))));

    let mem_summary = as_object(system.and_then(|s| s.get("MemorySummary")));
    let total_memory_bytes = as_f64(mem_summary.and_then(|m| m.get("TotalSystemMemoryGiB")))
        .filter(|gib| *gib > 0.0)
        .map(|gib| (gib * 1024.0 * 1024.0 * 1024.0).round());

    // Server power state & overall health
    if let Some(power_state_num) =
        map_redfish_power_state(as_str(system.and_then(|s| s.get("PowerState"))).as_deref())
    {
        hardware_metrics.push(HostHardwareMetricSnapshot {
            name: "hw.host.power_state".to_string(),
            unit: Some("1".to_string()),
            description: Some("Bare-metal server power state (1=On, 0=Off).".to_string()),
            value: power_state_num,
            attributes: BTreeMap::new(),
        });
    }

    if let Some(system_health) = map_redfish_health_code(system.and_then(|s| s.get("Status"))) {
        hardware_metrics.push(HostHardwareMetricSnapshot {
            name: "hw.host.health".to_string(),
            unit: Some("1".to_string()),
            description: Some(
                "Bare-metal system health rollup (0=OK, 1=Warning, 2=Critical).".to_string(),
            ),
            value: system_health,
            attributes: BTreeMap::new(),
        });
    }

    // Chassis power consumption & PSUs
    if let Some(ref power) = data.power {
        for control in as_array(power.get("PowerControl")) {
            let Some(obj) = as_object(Some(control)) else {
                continue;
            };
            if let Some(watts) = as_f64(obj.get("PowerConsumedWatts")).filter(|w| *w >= 0.0) {
                let id = as_str(obj.get("Name"))
                    .or_else(|| as_str(obj.get("MemberId")))
                    .unwrap_or_else(|| "chassis".to_string());
                hardware_metrics.push(HostHardwareMetricSnapshot {
                    name: "hw.power".to_string(),
                    unit: Some("W".to_string()),
                    description: Some("Chassis power consumption in watts.".to_string()),
                    value: watts,
                    attributes: BTreeMap::from([("hw.id".to_string(), id)]),
                });
            }
        }

        for psu in as_array(power.get("PowerSupplies")) {
            let Some(obj) = as_object(Some(psu)) else {
                continue;
            };
            let id = as_str(obj.get("Name"))
                .or_else(|| as_str(obj.get("MemberId")))
                .unwrap_or_else(|| "psu".to_string());
            if let Some(health_code) = map_redfish_health_code(obj.get("Status")) {
                hardware_metrics.push(HostHardwareMetricSnapshot {
                    name: "hw.power_supply.status".to_string(),
                    unit: Some("1".to_string()),
                    description: Some(
                        "Power supply health (0=OK, 1=Warning, 2=Critical).".to_string(),
                    ),
                    value: health_code,
                    attributes: BTreeMap::from([("hw.id".to_string(), id.clone())]),
                });
            }
            if let Some(output_watts) = as_f64(obj.get("PowerOutputWatts"))
                .or_else(|| as_f64(obj.get("LastPowerOutputWatts")))
                .filter(|w| *w >= 0.0)
            {
                hardware_metrics.push(HostHardwareMetricSnapshot {
                    name: "hw.power_supply.output_watts".to_string(),
                    unit: Some("W".to_string()),
                    description: None,
                    value: output_watts,
                    attributes: BTreeMap::from([("hw.id".to_string(), id)]),
                });
            }
        }
    }

    // Chassis thermal sensors (temperatures & fans)
    if let Some(ref thermal) = data.thermal {
        for temp in as_array(thermal.get("Temperatures")) {
            let Some(obj) = as_object(Some(temp)) else {
                continue;
            };
            let id = as_str(obj.get("Name"))
                .or_else(|| as_str(obj.get("MemberId")))
                .unwrap_or_else(|| "temp".to_string());
            if let Some(celsius) = as_f64(obj.get("ReadingCelsius")) {
                hardware_metrics.push(HostHardwareMetricSnapshot {
                    name: "hw.temperature".to_string(),
                    unit: Some("Cel".to_string()),
                    description: Some(
                        "Hardware temperature sensor reading in Celsius.".to_string(),
                    ),
                    value: celsius,
                    attributes: BTreeMap::from([("hw.id".to_string(), id.clone())]),
                });
            }
            if let Some(health_code) = map_redfish_health_code(obj.get("Status")) {
                hardware_metrics.push(HostHardwareMetricSnapshot {
                    name: "hw.temperature.status".to_string(),
                    unit: Some("1".to_string()),
                    description: Some(
                        "Hardware temperature sensor health (0=OK, 1=Warning, 2=Critical)."
                            .to_string(),
                    ),
                    value: health_code,
                    attributes: BTreeMap::from([("hw.id".to_string(), id)]),
                });
            }
        }

        for fan in as_array(thermal.get("Fans")) {
            let Some(obj) = as_object(Some(fan)) else {
                continue;
            };
            let id = as_str(obj.get("Name"))
                .or_else(|| as_str(obj.get("FanName")))
                .or_else(|| as_str(obj.get("MemberId")))
                .unwrap_or_else(|| "fan".to_string());
            if let Some(reading) = as_f64(obj.get("Reading")).filter(|r| *r >= 0.0) {
                hardware_metrics.push(HostHardwareMetricSnapshot {
                    name: "hw.fan.speed".to_string(),
                    unit: Some(
                        as_str(obj.get("ReadingUnits")).unwrap_or_else(|| "RPM".to_string()),
                    ),
                    description: Some("Chassis fan speed reading.".to_string()),
                    value: reading,
                    attributes: BTreeMap::from([("hw.id".to_string(), id.clone())]),
                });
            }
            if let Some(health_code) = map_redfish_health_code(obj.get("Status")) {
                hardware_metrics.push(HostHardwareMetricSnapshot {
                    name: "hw.fan.status".to_string(),
                    unit: Some("1".to_string()),
                    description: Some(
                        "Chassis fan health (0=OK, 1=Warning, 2=Critical).".to_string(),
                    ),
                    value: health_code,
                    attributes: BTreeMap::from([("hw.id".to_string(), id)]),
                });
            }
        }
    }

    // Physical storage drives
    for drive in &data.drives {
        let id = as_str(drive.get("Name"))
            .or_else(|| as_str(drive.get("Id")))
            .unwrap_or_else(|| "drive".to_string());
        let mut attrs = BTreeMap::from([("hw.id".to_string(), id)]);
        if let Some(drive_model) = as_str(drive.get("Model")) {
            attrs.insert("hw.model".to_string(), drive_model);
        }
        if let Some(drive_serial) = as_str(drive.get("SerialNumber")) {
            attrs.insert("hw.serial_number".to_string(), drive_serial);
        }
        if let Some(health_code) = map_redfish_health_code(drive.get("Status")) {
            hardware_metrics.push(HostHardwareMetricSnapshot {
                name: "hw.disk.status".to_string(),
                unit: Some("1".to_string()),
                description: Some(
                    "Physical drive health (0=OK, 1=Warning, 2=Critical).".to_string(),
                ),
                value: health_code,
                attributes: attrs.clone(),
            });
        }
        if let Some(cap) = as_f64(drive.get("CapacityBytes")).filter(|c| *c > 0.0) {
            hardware_metrics.push(HostHardwareMetricSnapshot {
                name: "hw.disk.capacity_bytes".to_string(),
                unit: Some("By".to_string()),
                description: None,
                value: cap,
                attributes: attrs,
            });
        }
    }

    let mut extra_resource_attributes = BTreeMap::new();
    if let Some(ref m) = manufacturer {
        extra_resource_attributes.insert("hw.vendor".to_string(), m.clone());
    }
    if let Some(ref m) = model {
        extra_resource_attributes.insert("hw.model".to_string(), m.clone());
    }
    if let Some(ref s) = serial_number {
        extra_resource_attributes.insert("hw.serial_number".to_string(), s.clone());
    }
    if let Some(ref f) = firmware_version {
        extra_resource_attributes.insert("hw.firmware.version".to_string(), f.clone());
    }

    let os_description = match (&manufacturer, &model) {
        (Some(m), Some(md)) => Some(format!("{m} {md}")),
        (Some(m), None) => Some(m.clone()),
        (None, Some(md)) => Some(md.clone()),
        (None, None) => None,
    };

    let snapshot = HostMetricsSnapshot {
        host_identifier: host_identifier.to_string(),
        collected_at_ms,
        protocol: HostCollectionProtocol::Redfish,
        os_type: Some("hardware".to_string()),
        os_description: os_description.clone(),
        os_version: firmware_version.clone(),
        arch: None,
        ip_addresses: Vec::new(),
        cpu_cores,
        cpu_utilization: None,
        memory: total_memory_bytes.map(|total| HostMemorySnapshot {
            total_bytes: total,
            used_bytes: 0.0,
            free_bytes: total,
            inactive_bytes: None,
            cached_bytes: None,
            buffered_bytes: None,
            slab_reclaimable_bytes: None,
            slab_unreclaimable_bytes: None,
        }),
        swap: None,
        load_average: None,
        uptime_seconds: None,
        filesystems: Vec::new(),
        network_interfaces: Vec::new(),
        disks: Vec::new(),
        process_counts_by_status: BTreeMap::new(),
        processes: Vec::new(),
        systemd_units: Vec::new(),
        windows_services: Vec::new(),
        hardware_metrics,
        extra_resource_attributes,
    };

    let summary = HostCollectionSummary {
        hostname,
        os_type: Some("hardware".to_string()),
        os_description,
        os_version: firmware_version.clone(),
        manufacturer,
        model,
        serial_number,
        firmware_version,
        cpu_cores: cpu_cores.map(|c| c.round().max(0.0) as u64),
        total_memory_bytes: total_memory_bytes.map(|b| b.round().max(0.0) as u64),
        ..HostCollectionSummary::default()
    };

    (snapshot, summary)
}

/// Runs a full Redfish BMC collection using the supplied HTTP/HTTPS client factory.
pub async fn collect_redfish_host<F, Fut>(
    job: &HostCollectionJob,
    now: &(dyn Fn() -> DateTime<Utc> + Send + Sync),
    create_client: F,
) -> HostCollectionReport
where
    F: FnOnce(&str, u16, bool, Option<&str>) -> Fut,
    Fut: std::future::Future<Output = Result<Arc<dyn HostHttpClient>, HostTransportError>>,
{
    let started_at = now();
    let res = collect_redfish_inner(job, now, create_client).await;
    let finished_at = now();
    let duration_ms =
        u64::try_from((finished_at - started_at).num_milliseconds().max(0)).unwrap_or(0);

    match res {
        Ok((resource_metrics, summary)) => HostCollectionReport {
            host_id: job.host_id.clone(),
            settings_version: job.settings_version,
            succeeded: true,
            collected_at: finished_at.to_rfc3339_opts(SecondsFormat::Millis, true),
            duration_ms,
            resource_metrics: Some(resource_metrics),
            summary: Some(summary),
            error_code: None,
            error_message: None,
            presented_identity: None,
        },
        Err(failure) => HostCollectionReport {
            host_id: job.host_id.clone(),
            settings_version: job.settings_version,
            succeeded: false,
            collected_at: finished_at.to_rfc3339_opts(SecondsFormat::Millis, true),
            duration_ms,
            resource_metrics: None,
            summary: None,
            error_code: Some(failure.error_code),
            error_message: Some(failure.message),
            presented_identity: failure.presented_identity.map(|id| *id),
        },
    }
}

async fn collect_redfish_inner<F, Fut>(
    job: &HostCollectionJob,
    now: &(dyn Fn() -> DateTime<Utc> + Send + Sync),
    create_client: F,
) -> Result<(Vec<Value>, HostCollectionSummary), RedfishFailure>
where
    F: FnOnce(&str, u16, bool, Option<&str>) -> Fut,
    Fut: std::future::Future<Output = Result<Arc<dyn HostHttpClient>, HostTransportError>>,
{
    if job
        .credentials
        .username
        .as_deref()
        .is_none_or(str::is_empty)
        || job
            .credentials
            .password
            .as_deref()
            .is_none_or(str::is_empty)
    {
        return Err(RedfishFailure::new(
            HostCollectionErrorCode::AuthenticationFailed,
            "Redfish BMC monitoring requires a username and password.",
        ));
    }

    let auth_header = make_basic_auth_header(&job.credentials);
    let client = create_client(
        &job.address,
        job.port,
        job.use_tls,
        job.trusted_identity_fingerprint.as_deref(),
    )
    .await
    .map_err(RedfishFailure::from_transport)?;

    let systems_col =
        fetch_redfish_json(client.as_ref(), REDFISH_SYSTEMS_PATH, &auth_header, true).await?;
    let system_path = first_member_odata_id(systems_col.as_ref());
    let system = match system_path {
        Some(ref path) => fetch_redfish_json(client.as_ref(), path, &auth_header, false).await?,
        None => None,
    };

    // Read storage drives under the system's Storage collection.
    let mut drives: Vec<RedfishObj> = Vec::new();
    let storage_ref = as_str(
        as_object(system.as_ref().and_then(|s| s.get("Storage"))).and_then(|o| o.get("@odata.id")),
    );
    if let Some(ref sref) = storage_ref {
        if let Some(storage_col) =
            fetch_redfish_json(client.as_ref(), sref, &auth_header, false).await?
        {
            let mut controller_count = 0usize;
            for member in as_array(storage_col.get("Members")) {
                if controller_count >= MAX_STORAGE_CONTROLLERS || drives.len() >= MAX_DRIVES {
                    break;
                }
                let Some(ctrl_path) =
                    as_str(as_object(Some(member)).and_then(|m| m.get("@odata.id")))
                else {
                    continue;
                };
                controller_count += 1;
                let Some(ctrl) =
                    fetch_redfish_json(client.as_ref(), &ctrl_path, &auth_header, false).await?
                else {
                    continue;
                };
                for drive_ref in as_array(ctrl.get("Drives")) {
                    if drives.len() >= MAX_DRIVES {
                        break;
                    }
                    let Some(drive_path) =
                        as_str(as_object(Some(drive_ref)).and_then(|d| d.get("@odata.id")))
                    else {
                        continue;
                    };
                    if let Some(drive) =
                        fetch_redfish_json(client.as_ref(), &drive_path, &auth_header, false)
                            .await?
                    {
                        drives.push(drive);
                    }
                }
            }
        }
    }

    // Read chassis Power and Thermal telemetry.
    let chassis_col =
        fetch_redfish_json(client.as_ref(), REDFISH_CHASSIS_PATH, &auth_header, false).await?;
    let chassis_path = first_member_odata_id(chassis_col.as_ref());
    let chassis = match chassis_path {
        Some(ref path) => fetch_redfish_json(client.as_ref(), path, &auth_header, false).await?,
        None => None,
    };

    let power_path = as_str(
        as_object(chassis.as_ref().and_then(|c| c.get("Power"))).and_then(|o| o.get("@odata.id")),
    );
    let thermal_path = as_str(
        as_object(chassis.as_ref().and_then(|c| c.get("Thermal"))).and_then(|o| o.get("@odata.id")),
    );

    let power = match power_path {
        Some(ref p) => fetch_redfish_json(client.as_ref(), p, &auth_header, false).await?,
        None => None,
    };
    let thermal = match thermal_path {
        Some(ref t) => fetch_redfish_json(client.as_ref(), t, &auth_header, false).await?,
        None => None,
    };

    let finished_at_ms = now().timestamp_millis();
    let (snapshot, mut summary) = build_redfish_host_snapshot(
        &RedfishCollectedData {
            system,
            chassis,
            power,
            thermal,
            drives,
        },
        &job.host_identifier,
        finished_at_ms,
    );
    let built = build_host_otlp_metrics(&snapshot);
    summary.resource_count = Some(built.resource_count);
    summary.datapoint_count = Some(built.datapoint_count);
    Ok((built.resource_metrics, summary))
}

/// Runs a lightweight Redfish BMC connection test.
pub async fn test_redfish_host<F, Fut>(
    job: &HostConnectionTestJob,
    now: &(dyn Fn() -> DateTime<Utc> + Send + Sync),
    create_client: F,
) -> HostConnectionTestReport
where
    F: FnOnce(&str, u16, bool, Option<&str>) -> Fut,
    Fut: std::future::Future<Output = Result<Arc<dyn HostHttpClient>, HostTransportError>>,
{
    let started_at = now();
    let res = test_redfish_inner(job, now, create_client).await;
    let finished_at = now();
    let duration_ms =
        u64::try_from((finished_at - started_at).num_milliseconds().max(0)).unwrap_or(0);

    match res {
        Ok(summary) => HostConnectionTestReport {
            host_connection_test_id: job.host_connection_test_id.clone(),
            succeeded: true,
            duration_ms,
            summary: Some(summary),
            error_code: None,
            error_message: None,
            presented_identity: None,
        },
        Err(failure) => HostConnectionTestReport {
            host_connection_test_id: job.host_connection_test_id.clone(),
            succeeded: false,
            duration_ms,
            summary: None,
            error_code: Some(failure.error_code),
            error_message: Some(failure.message),
            presented_identity: failure.presented_identity.map(|id| *id),
        },
    }
}

async fn test_redfish_inner<F, Fut>(
    job: &HostConnectionTestJob,
    now: &(dyn Fn() -> DateTime<Utc> + Send + Sync),
    create_client: F,
) -> Result<HostCollectionSummary, RedfishFailure>
where
    F: FnOnce(&str, u16, bool, Option<&str>) -> Fut,
    Fut: std::future::Future<Output = Result<Arc<dyn HostHttpClient>, HostTransportError>>,
{
    if job
        .credentials
        .username
        .as_deref()
        .is_none_or(str::is_empty)
        || job
            .credentials
            .password
            .as_deref()
            .is_none_or(str::is_empty)
    {
        return Err(RedfishFailure::new(
            HostCollectionErrorCode::AuthenticationFailed,
            "Redfish BMC monitoring requires a username and password.",
        ));
    }

    let auth_header = make_basic_auth_header(&job.credentials);
    let client = create_client(
        &job.address,
        job.port,
        job.use_tls,
        job.trusted_identity_fingerprint.as_deref(),
    )
    .await
    .map_err(RedfishFailure::from_transport)?;

    let systems_col =
        fetch_redfish_json(client.as_ref(), REDFISH_SYSTEMS_PATH, &auth_header, true).await?;
    let system_path = first_member_odata_id(systems_col.as_ref());
    let system = match system_path {
        Some(ref path) => fetch_redfish_json(client.as_ref(), path, &auth_header, false).await?,
        None => None,
    };

    let (_, summary) = build_redfish_host_snapshot(
        &RedfishCollectedData {
            system,
            ..RedfishCollectedData::default()
        },
        &job.address,
        now().timestamp_millis(),
    );
    Ok(summary)
}
