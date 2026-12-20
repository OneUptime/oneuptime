//! HPE 3PAR / Primera / Alletra 9000 collector via Web Services API (WSAPI v1)
//! (`HpeWsapiClient.ts`, `HpeWsapiReading.ts`, `HpeWsapiOtlpBuilder.ts`, `HpeWsapiPoller.ts`
//! at `9d77202ce4e`).

use crate::storage_array::hpe_nimble::sanitize_storage_identifier;
use crate::storage_array::otlp::StorageArrayOtlpResource;
use crate::storage_array::transport::{
    classify_transport_error, ClassifiedStorageArrayError, StorageArrayErrorContext,
    StorageArrayHttpRequest, StorageArrayHttpResponse, StorageArrayPollerDeps,
    StorageArrayTransport, StorageArrayTransportError,
};
use crate::storage_array::types::{
    encode_uri_component, json_to_f64, json_to_text, normalize_storage_array_address,
    storage_array_user_agent, StorageArrayAddress, StorageArrayAddressShape,
    StorageArrayCollectionArraySummary, StorageArrayCollectionErrorCode, StorageArrayCollectionJob,
    StorageArrayCollectionReport, StorageArrayCollectionSummary, StorageArrayConnectionTestJob,
    StorageArrayConnectionTestReport, RESOURCE_KIND_CONTROLLER, RESOURCE_KIND_DRIVE,
    RESOURCE_KIND_HOST, RESOURCE_KIND_NETWORK_INTERFACE, RESOURCE_KIND_VOLUME,
};
use chrono::SecondsFormat;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::Duration;

const HPE_WSAPI_BASE: &str = "/api/v1";
const HPE_WSAPI_SESSION_HEADER: &str = "X-HP3PAR-WSAPI-SessionKey";
const HPE_WSAPI_SERIAL_ATTR: &str = "hpe.wsapi.serial_number";

const SERVER_PRODUCT_NAME: &str = "HPE WSAPI";
const SERVER_SHORT_NAME: &str = "HPE Array";

const KIND_CPG: &str = "Cpg";
const KIND_RCG: &str = "RemoteCopyGroup";

const MAX_VOLUMES: usize = 10_000;
const MAX_ALERTS: usize = 500;
const DEFAULT_COLLECTION_TIMEOUT: Duration = Duration::from_secs(5 * 60);
const DEFAULT_TEST_TIMEOUT: Duration = Duration::from_secs(60);

const MIB_TO_BYTES: f64 = 1024.0 * 1024.0;
const KIB_TO_BYTES: f64 = 1024.0;
const MS_TO_USEC: f64 = 1000.0;
const GBPS_TO_BYTES_PER_SEC: f64 = 125_000_000.0;
const MBPS_TO_BYTES_PER_SEC: f64 = 125_000.0;
const MAX_VALID_RATIO: f64 = 10_000.0;

pub const HPE_WSAPI_ADDRESS_SHAPE: StorageArrayAddressShape = StorageArrayAddressShape {
    default_port: 443,
    accepted_paths: &["/", "/api", "/api/v1"],
};

type JsonObj = Map<String, Value>;

#[derive(Debug)]
enum WsapiError {
    Http {
        status: u16,
        path: String,
        server_message: String,
    },
    NotRestApi(String),
    Transport(StorageArrayTransportError),
    Collection(ClassifiedStorageArrayError),
}

impl WsapiError {
    fn is_status(&self, statuses: &[u16]) -> bool {
        matches!(self, Self::Http { status, .. } if statuses.contains(status))
    }

    fn describe(&self) -> String {
        match self {
            Self::Http {
                status,
                server_message,
                ..
            } => {
                if server_message.is_empty() {
                    format!("HTTP {status}")
                } else {
                    server_message.clone()
                }
            }
            Self::NotRestApi(msg) => msg.clone(),
            Self::Transport(err) => format!("{err:?}"),
            Self::Collection(err) => err.message.clone(),
        }
    }

    fn classify(
        self,
        address: Option<&StorageArrayAddress>,
        raw_address: &str,
        username: &str,
    ) -> ClassifiedStorageArrayError {
        let host = address.map(|a| a.host.as_str()).unwrap_or(raw_address);
        let port = address
            .map(|a| a.port)
            .unwrap_or(HPE_WSAPI_ADDRESS_SHAPE.default_port);
        match self {
            Self::Collection(err) => err,
            Self::Http {
                status,
                path,
                server_message,
            } => {
                let clean = path.split('?').next().unwrap_or(&path);
                let msg = if server_message.is_empty() {
                    format!("HPE WSAPI answered {clean} with HTTP {status}")
                } else {
                    format!("HPE WSAPI answered {clean} with HTTP {status}: {server_message}")
                };
                ClassifiedStorageArrayError::new(StorageArrayCollectionErrorCode::ApiError, msg)
            }
            Self::NotRestApi(msg) => ClassifiedStorageArrayError::new(
                StorageArrayCollectionErrorCode::NotManagementServer,
                msg,
            ),
            Self::Transport(err) => classify_transport_error(
                err,
                StorageArrayErrorContext {
                    host,
                    port,
                    username,
                    server_name: SERVER_SHORT_NAME,
                },
            ),
        }
    }
}

#[derive(Debug, Clone)]
struct WsapiVersion {
    version: String,
    major: u32,
}

struct HpeWsapiClient {
    transport: Arc<dyn StorageArrayTransport>,
    user_agent: String,
    session_key: Option<String>,
}

impl HpeWsapiClient {
    fn new(transport: Arc<dyn StorageArrayTransport>, scope_version: &str) -> Self {
        Self {
            transport,
            user_agent: storage_array_user_agent(scope_version),
            session_key: None,
        }
    }

    fn headers(&self, has_body: bool, include_session: bool) -> BTreeMap<String, String> {
        let mut h = BTreeMap::new();
        h.insert("Accept".to_string(), "application/json".to_string());
        h.insert("User-Agent".to_string(), self.user_agent.clone());
        if has_body {
            h.insert("Content-Type".to_string(), "application/json".to_string());
        }
        if include_session {
            if let Some(ref key) = self.session_key {
                h.insert(HPE_WSAPI_SESSION_HEADER.to_string(), key.clone());
            }
        }
        h
    }

    fn parse(path: &str, resp: StorageArrayHttpResponse) -> Result<Value, WsapiError> {
        let body = resp.body;
        if !(200..=299).contains(&resp.status) {
            let mut server_message = String::new();
            if let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(&body) {
                server_message = json_to_text(obj.get("desc"))
                    .or_else(|| json_to_text(obj.get("message")))
                    .or_else(|| json_to_text(obj.get("ref")))
                    .unwrap_or_default();
            }
            return Err(WsapiError::Http {
                status: resp.status,
                path: path.to_string(),
                server_message: server_message.chars().take(300).collect(),
            });
        }
        if body.trim().is_empty() {
            return Ok(Value::Object(Map::new()));
        }
        serde_json::from_str(&body).map_err(|_| {
            let clean = path.split('?').next().unwrap_or(path);
            let snippet: String = body.trim().chars().take(80).collect();
            WsapiError::NotRestApi(format!(
                "{clean} did not answer as HPE WSAPI: expected JSON, got {snippet}"
            ))
        })
    }

    async fn request(
        &self,
        method: &str,
        path: &str,
        body: Option<String>,
        include_session: bool,
    ) -> Result<Value, WsapiError> {
        let resp = self
            .transport
            .send(StorageArrayHttpRequest {
                method: method.to_string(),
                path: path.to_string(),
                headers: self.headers(body.is_some(), include_session),
                body,
            })
            .await
            .map_err(WsapiError::Transport)?;
        Self::parse(path, resp)
    }

    async fn get_object(&self, path: &str, include_session: bool) -> Result<JsonObj, WsapiError> {
        match self.request("GET", path, None, include_session).await? {
            Value::Object(map) => Ok(map),
            _ => Err(WsapiError::NotRestApi(format!(
                "{} did not answer as HPE WSAPI: expected a JSON object",
                path.split('?').next().unwrap_or(path)
            ))),
        }
    }

    async fn get_members(&self, path: &str) -> Result<Vec<JsonObj>, WsapiError> {
        let obj = self.get_object(path, true).await?;
        Ok(obj
            .get("members")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_object).cloned().collect())
            .unwrap_or_default())
    }

    async fn get_version(&self) -> Result<WsapiVersion, WsapiError> {
        let body = self.get_object(HPE_WSAPI_BASE, false).await?;
        if let (Some(maj), Some(min)) = (
            json_to_f64(body.get("major")),
            json_to_f64(body.get("minor")),
        ) {
            let rev = json_to_f64(body.get("revision"))
                .or_else(|| json_to_f64(body.get("build")))
                .unwrap_or(0.0);
            return Ok(WsapiVersion {
                version: format!("{}.{}.{}", maj as u32, min as u32, rev as u32),
                major: maj.max(0.0) as u32,
            });
        }
        if let Some(vs) = json_to_text(body.get("apiVersion"))
            .or_else(|| json_to_text(body.get("wsapiVersion")))
            .or_else(|| json_to_text(body.get("version")))
        {
            let mut parts = vs.split('.');
            let major = parts
                .next()
                .and_then(|p| {
                    p.trim_start_matches(|c: char| !c.is_ascii_digit())
                        .parse::<u32>()
                        .ok()
                })
                .unwrap_or(1);
            return Ok(WsapiVersion { version: vs, major });
        }
        Err(WsapiError::NotRestApi(format!(
            "{HPE_WSAPI_BASE} did not answer as HPE WSAPI: missing WSAPI version fields (major/minor or apiVersion)"
        )))
    }

    async fn login(&mut self, username: &str, password: &str) -> Result<(), WsapiError> {
        let path = format!("{HPE_WSAPI_BASE}/credentials");
        let parsed = self
            .request(
                "POST",
                &path,
                Some(json!({ "user": username, "password": password }).to_string()),
                false,
            )
            .await?;
        let Some(obj) = parsed.as_object() else {
            return Err(WsapiError::NotRestApi(format!(
                "{path} did not answer as HPE WSAPI: credentials response was not a JSON object"
            )));
        };
        let Some(key) = json_to_text(obj.get("key")) else {
            return Err(WsapiError::NotRestApi(format!(
                "{path} did not answer as HPE WSAPI: credentials response contained no session key"
            )));
        };
        self.session_key = Some(key);
        Ok(())
    }

    async fn logout(&mut self) {
        if let Some(key) = self.session_key.take() {
            self.session_key = Some(key.clone());
            let path = format!(
                "{HPE_WSAPI_BASE}/credentials/{}",
                encode_uri_component(&key)
            );
            let _ = self.request("DELETE", &path, None, true).await;
            self.session_key = None;
        }
    }

    async fn get_vlun_statistics(&self) -> Result<JsonObj, WsapiError> {
        match self
            .get_object(
                &format!(
                    "{HPE_WSAPI_BASE}/systemreporter/attime/vlunstatistics/hires;groupby:VV_NAME"
                ),
                true,
            )
            .await
        {
            Ok(obj) => Ok(obj),
            Err(err) if err.is_status(&[400, 404]) => {
                self.get_object(
                    &format!("{HPE_WSAPI_BASE}/systemreporter/attime/vlunstatistics/hires"),
                    true,
                )
                .await
            }
            Err(err) => Err(err),
        }
    }
}

// ---------------- Pure parsers ----------------

fn map_enum(val: Option<&Value>, table: &[(i64, &str)], fallback: &str) -> String {
    if let Some(n) = json_to_f64(val) {
        let k = n as i64;
        if let Some((_, name)) = table.iter().find(|(id, _)| *id == k) {
            return (*name).to_string();
        }
    }
    json_to_text(val)
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_else(|| fallback.to_string())
}

fn map_enum_opt(val: Option<&Value>, table: &[(i64, &str)]) -> Option<String> {
    if let Some(n) = json_to_f64(val) {
        let k = n as i64;
        if let Some((_, name)) = table.iter().find(|(id, _)| *id == k) {
            return Some((*name).to_string());
        }
    }
    json_to_text(val)
}

fn mib_to_bytes(val: Option<&Value>) -> Option<f64> {
    json_to_f64(val)
        .filter(|n| *n >= 0.0)
        .map(|n| (n * MIB_TO_BYTES).round())
}

fn valid_ratio(val: Option<&Value>) -> Option<f64> {
    json_to_f64(val).filter(|n| *n > 0.0 && *n < MAX_VALID_RATIO)
}

const RESOURCE_STATES: &[(i64, &str)] =
    &[(1, "normal"), (2, "degraded"), (3, "failed"), (4, "new")];
const PROVISIONING_TYPES: &[(i64, &str)] = &[
    (1, "Full (FPVV)"),
    (2, "Thin (TPVV)"),
    (3, "Snapshot"),
    (4, "Peer"),
    (5, "Unknown"),
    (6, "Dedup (TDVV)"),
    (7, "Dedup Store (DDS)"),
];
const RAID_TYPES: &[(i64, &str)] = &[(1, "RAID0"), (2, "RAID1"), (3, "RAID5"), (4, "RAID6")];
const DISK_TYPES: &[(i64, &str)] = &[(1, "FC"), (2, "NL"), (3, "SSD")];
const PORT_LINK_STATES: &[(i64, &str)] = &[
    (1, "config_wait"),
    (2, "alpa_wait"),
    (3, "login_wait"),
    (4, "ready"),
    (5, "loss_sync"),
    (6, "error_state"),
    (7, "unknown"),
    (8, "nonparticipate"),
    (9, "coredump"),
    (10, "offline"),
    (11, "fwdead"),
    (12, "idle_for_reset"),
    (13, "dhcp_in_progress"),
    (14, "pending_reset"),
];
const PORT_FAILOVER_STATES: &[(i64, &str)] = &[
    (1, "none"),
    (2, "failover_pending"),
    (3, "failed_over"),
    (4, "active"),
    (5, "active_down"),
    (6, "active_failed"),
    (7, "failback_pending"),
];
const PORT_MODES: &[(i64, &str)] = &[
    (1, "Suspended"),
    (2, "Target"),
    (3, "Initiator"),
    (4, "Peer"),
];
const PORT_TYPES: &[(i64, &str)] = &[
    (1, "Host"),
    (2, "Disk"),
    (3, "Free"),
    (4, "iPort"),
    (5, "RCFC"),
    (6, "Peer"),
    (7, "RCIP"),
    (8, "iSCSI"),
    (9, "CNA"),
    (10, "FS"),
    (11, "NVMe"),
];
const PORT_PROTOCOLS: &[(i64, &str)] = &[
    (1, "FC"),
    (2, "iSCSI"),
    (3, "FCoE"),
    (4, "IP"),
    (5, "SAS"),
    (6, "NVMe"),
];
const RCG_ROLES: &[(i64, &str)] = &[
    (1, "Primary"),
    (2, "Secondary"),
    (3, "Primary-Rev"),
    (4, "Secondary-Rev"),
];
const RCG_MODES: &[(i64, &str)] = &[
    (1, "Sync"),
    (2, "Periodic"),
    (3, "Async"),
    (4, "SyncLongDistance"),
];
const RCG_STATES: &[(i64, &str)] = &[
    (1, "new"),
    (2, "starting"),
    (3, "started"),
    (4, "restart"),
    (5, "stopped"),
    (6, "failsafe"),
    (7, "logging"),
];
const RCG_SYNC_STATUSES: &[(i64, &str)] = &[
    (1, "new"),
    (2, "syncing"),
    (3, "synced"),
    (4, "not_synced"),
    (5, "stale"),
    (6, "new_pre_synced"),
    (7, "new_synced_from_snap"),
    (8, "stopped"),
    (9, "failsafe"),
    (10, "logging"),
];
const HOST_PERSONAS: &[(i64, &str)] = &[
    (1, "Generic"),
    (2, "Generic-ALUA"),
    (6, "Generic-legacy"),
    (7, "HPUX-legacy"),
    (8, "AIX-legacy"),
    (9, "EGENERA"),
    (10, "ONTAP-legacy"),
    (11, "VMware"),
    (12, "OpenVMS"),
    (13, "HPUX"),
    (15, "WindowsServer"),
];

#[derive(Debug, Clone)]
struct WsapiSystem {
    identifier: String,
    name: Option<String>,
    model: Option<String>,
    system_version: Option<String>,
    master_node: Option<i64>,
    online_nodes: Vec<i64>,
    total_nodes: Option<i64>,
    total_capacity_mib: Option<f64>,
    allocated_capacity_mib: Option<f64>,
    free_capacity_mib: Option<f64>,
    failed_capacity_mib: Option<f64>,
    data_reduction_ratio: Option<f64>,
    compaction_ratio: Option<f64>,
}

#[derive(Debug, Clone)]
struct WsapiCapacity {
    total_bytes: Option<f64>,
    used_bytes: Option<f64>,
    free_bytes: Option<f64>,
    failed_bytes: Option<f64>,
    used_percent: Option<f64>,
    data_reduction_ratio: Option<f64>,
    compaction_ratio: Option<f64>,
}

#[derive(Debug, Clone)]
struct WsapiCpg {
    name: String,
    domain: Option<String>,
    status: String,
    status_detail: Option<String>,
    raid_type: Option<String>,
    disk_type: Option<String>,
    total_bytes: Option<f64>,
    used_bytes: Option<f64>,
    growth_limit_bytes: Option<f64>,
    used_percent: Option<f64>,
    volume_count: f64,
    is_not_normal: bool,
}

#[derive(Debug, Clone)]
struct WsapiVolumePerf {
    read_iops: Option<f64>,
    write_iops: Option<f64>,
    read_bytes_per_sec: Option<f64>,
    write_bytes_per_sec: Option<f64>,
    read_latency_usec: Option<f64>,
    write_latency_usec: Option<f64>,
}

#[derive(Debug, Clone)]
struct WsapiArrayPerf {
    read_iops: f64,
    write_iops: f64,
    read_bytes_per_sec: f64,
    write_bytes_per_sec: f64,
    read_latency_usec: Option<f64>,
    write_latency_usec: Option<f64>,
}

#[derive(Debug, Clone)]
struct WsapiPortPerf {
    read_bytes_per_sec: Option<f64>,
    write_bytes_per_sec: Option<f64>,
    iops: Option<f64>,
    busy_percent: Option<f64>,
}

#[derive(Debug, Clone)]
struct WsapiVolume {
    name: String,
    wwn: Option<String>,
    status: String,
    provisioning_type: Option<String>,
    cpg: Option<String>,
    capacity_bytes: Option<f64>,
    used_bytes: Option<f64>,
    snapshot_used_bytes: Option<f64>,
    data_reduction_ratio: Option<f64>,
    perf: Option<WsapiVolumePerf>,
}

#[derive(Debug, Clone)]
struct WsapiHost {
    name: String,
    domain: Option<String>,
    persona: Option<String>,
    os: Option<String>,
    active_paths: f64,
    vlun_count: f64,
    status: &'static str,
}

#[derive(Debug, Clone)]
struct WsapiNode {
    name: String,
    status: String,
    is_master: bool,
    model: Option<String>,
    system_version: Option<String>,
    cpu_busy_percent: Option<f64>,
    is_offline: bool,
}

#[derive(Debug, Clone)]
struct WsapiDisk {
    name: String,
    status: String,
    disk_type: Option<String>,
    capacity_bytes: Option<f64>,
    manufacturer: Option<String>,
    model: Option<String>,
    firmware: Option<String>,
    position: Option<String>,
    temperature_celsius: Option<f64>,
    is_unhealthy: bool,
}

#[derive(Debug, Clone)]
struct WsapiPort {
    port_id: String,
    link_state: String,
    failover_state: Option<String>,
    mode: Option<String>,
    port_type: Option<String>,
    protocol: Option<String>,
    speed_bytes_per_sec: Option<f64>,
    in_use: bool,
    is_offline: bool,
    perf: Option<WsapiPortPerf>,
}

#[derive(Debug, Clone)]
struct WsapiRcg {
    name: String,
    target: Option<String>,
    role: Option<String>,
    mode: Option<String>,
    status: String,
    sync_status: Option<String>,
    volume_count: f64,
    is_not_healthy: bool,
}

#[derive(Debug, Clone)]
struct WsapiAlert {
    id: String,
    severity: &'static str,
    component: Option<String>,
    message_code: Option<String>,
    description: String,
}

struct WsapiReading {
    wsapi_version: String,
    system: WsapiSystem,
    capacity: WsapiCapacity,
    cpgs: Vec<WsapiCpg>,
    volumes: Vec<WsapiVolume>,
    hosts: Vec<WsapiHost>,
    nodes: Vec<WsapiNode>,
    disks: Vec<WsapiDisk>,
    ports: Vec<WsapiPort>,
    rcgs: Vec<WsapiRcg>,
    alerts: Vec<WsapiAlert>,
    array_perf: Option<WsapiArrayPerf>,
    peak_cpu_percent: Option<f64>,
    is_performance_collected: bool,
    listed_endpoints: Vec<&'static str>,
}

fn read_system(raw: &JsonObj) -> Option<WsapiSystem> {
    let serial = json_to_text(raw.get("serialNumber"));
    let name = json_to_text(raw.get("name"));
    let id = json_to_text(raw.get("id"));
    let identifier =
        sanitize_storage_identifier(&[serial.as_deref(), name.as_deref(), id.as_deref()])?;
    let online_nodes = raw
        .get("onlineNodes")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|v| json_to_f64(Some(v)).map(|n| n as i64))
                .collect()
        })
        .unwrap_or_default();
    let eff = raw.get("capacityEfficiency").and_then(Value::as_object);
    Some(WsapiSystem {
        identifier,
        name,
        model: json_to_text(raw.get("model")),
        system_version: json_to_text(raw.get("systemVersion")),
        master_node: json_to_f64(raw.get("masterNode")).map(|n| n as i64),
        online_nodes,
        total_nodes: json_to_f64(raw.get("totalNodes")).map(|n| n as i64),
        total_capacity_mib: json_to_f64(raw.get("totalCapacityMiB")),
        allocated_capacity_mib: json_to_f64(raw.get("allocatedCapacityMiB")),
        free_capacity_mib: json_to_f64(raw.get("freeCapacityMiB")),
        failed_capacity_mib: json_to_f64(raw.get("failedCapacityMiB")),
        data_reduction_ratio: eff.and_then(|e| {
            valid_ratio(e.get("dataReduction")).or_else(|| valid_ratio(e.get("deduplication")))
        }),
        compaction_ratio: eff.and_then(|e| valid_ratio(e.get("compaction"))),
    })
}

fn read_capacity(raw: Option<&JsonObj>, sys: &WsapiSystem) -> WsapiCapacity {
    let all_cap = raw
        .and_then(|r| r.get("allCapacity"))
        .and_then(Value::as_object);
    let allocated = all_cap
        .and_then(|a| a.get("allocated"))
        .and_then(Value::as_object);
    let eff = all_cap
        .and_then(|a| a.get("capacityEfficiency"))
        .and_then(Value::as_object)
        .or_else(|| {
            raw.and_then(|r| r.get("capacityEfficiency"))
                .and_then(Value::as_object)
        });

    let total_mib = all_cap
        .and_then(|a| json_to_f64(a.get("totalMiB")))
        .or(sys.total_capacity_mib);
    let alloc_mib = allocated
        .and_then(|a| json_to_f64(a.get("totalAllocatedMiB")))
        .or(sys.allocated_capacity_mib);
    let free_mib = all_cap
        .and_then(|a| json_to_f64(a.get("freeMiB")))
        .or_else(|| allocated.and_then(|a| json_to_f64(a.get("freeMiB"))))
        .or(sys.free_capacity_mib);
    let failed_mib = all_cap
        .and_then(|a| json_to_f64(a.get("failedCapacityMiB")))
        .or_else(|| allocated.and_then(|a| json_to_f64(a.get("failedCapacityMiB"))))
        .or(sys.failed_capacity_mib);

    let total_bytes = total_mib
        .filter(|n| *n >= 0.0)
        .map(|n| (n * MIB_TO_BYTES).round());
    let mut used_bytes = alloc_mib
        .filter(|n| *n >= 0.0)
        .map(|n| (n * MIB_TO_BYTES).round());
    let mut free_bytes = free_mib
        .filter(|n| *n >= 0.0)
        .map(|n| (n * MIB_TO_BYTES).round());
    let failed_bytes = failed_mib
        .filter(|n| *n >= 0.0)
        .map(|n| (n * MIB_TO_BYTES).round());
    if let (Some(t), None, Some(f)) = (total_bytes, used_bytes, free_bytes) {
        used_bytes = Some((t - f).max(0.0));
    } else if let (Some(t), Some(u), None) = (total_bytes, used_bytes, free_bytes) {
        free_bytes = Some((t - u).max(0.0));
    }
    let used_percent = match (total_bytes.filter(|t| *t > 0.0), used_bytes) {
        (Some(t), Some(u)) => Some(((u / t) * 100.0).clamp(0.0, 100.0)),
        _ => None,
    };
    let drr = eff
        .and_then(|e| {
            valid_ratio(e.get("dataReduction")).or_else(|| valid_ratio(e.get("deduplication")))
        })
        .or(sys.data_reduction_ratio);
    let comp = eff
        .and_then(|e| valid_ratio(e.get("compaction")))
        .or(sys.compaction_ratio);
    WsapiCapacity {
        total_bytes,
        used_bytes,
        free_bytes,
        failed_bytes,
        used_percent,
        data_reduction_ratio: drr,
        compaction_ratio: comp,
    }
}

fn read_cpg(raw: &JsonObj) -> Option<WsapiCpg> {
    let name = json_to_text(raw.get("name"))?;
    let status = map_enum(raw.get("state"), RESOURCE_STATES, "normal");
    let is_not_normal = status == "degraded" || status == "failed";
    let usr = raw.get("UsrUsage").and_then(Value::as_object);
    let sa = raw.get("SAUsage").and_then(Value::as_object);
    let sd = raw.get("SDUsage").and_then(Value::as_object);
    let has_usage = usr.is_some() || sa.is_some() || sd.is_some();
    let total_bytes = has_usage.then(|| {
        let mib = usr
            .and_then(|u| json_to_f64(u.get("totalMiB")))
            .unwrap_or(0.0)
            + sa.and_then(|u| json_to_f64(u.get("totalMiB")))
                .unwrap_or(0.0)
            + sd.and_then(|u| json_to_f64(u.get("totalMiB")))
                .unwrap_or(0.0);
        (mib * MIB_TO_BYTES).round()
    });
    let used_bytes = has_usage.then(|| {
        let mib = usr
            .and_then(|u| json_to_f64(u.get("usedMiB")))
            .unwrap_or(0.0)
            + sa.and_then(|u| json_to_f64(u.get("usedMiB")))
                .unwrap_or(0.0)
            + sd.and_then(|u| json_to_f64(u.get("usedMiB")))
                .unwrap_or(0.0);
        (mib * MIB_TO_BYTES).round()
    });
    let sd_growth = raw.get("SDGrowth").and_then(Value::as_object);
    let growth_limit_bytes = sd_growth
        .and_then(|g| json_to_f64(g.get("limitMiB")))
        .filter(|m| *m > 0.0)
        .map(|m| (m * MIB_TO_BYTES).round());
    let denom = growth_limit_bytes.filter(|b| *b > 0.0).or(total_bytes);
    let used_percent = match (denom.filter(|d| *d > 0.0), used_bytes) {
        (Some(d), Some(u)) => Some(((u / d) * 100.0).clamp(0.0, 100.0)),
        _ => None,
    };
    let layout = raw.get("LDLayout").and_then(Value::as_object).or_else(|| {
        sd_growth
            .and_then(|g| g.get("LDLayout"))
            .and_then(Value::as_object)
    });
    let raid_type = layout.and_then(|l| map_enum_opt(l.get("RAIDType"), RAID_TYPES));
    let disk_type = layout
        .and_then(|l| l.get("diskPatterns"))
        .and_then(Value::as_array)
        .and_then(|a| a.first())
        .and_then(Value::as_object)
        .and_then(|p| map_enum_opt(p.get("diskType"), DISK_TYPES));
    let volume_count = json_to_f64(raw.get("numTPVVs")).unwrap_or(0.0)
        + json_to_f64(raw.get("numFPVVs")).unwrap_or(0.0)
        + json_to_f64(raw.get("numTDVVs")).unwrap_or(0.0);
    let mut details = Vec::new();
    for (key, lbl) in [("failedStates", "failed"), ("degradedStates", "degraded")] {
        if let Some(arr) = raw
            .get(key)
            .and_then(Value::as_array)
            .filter(|a| !a.is_empty())
        {
            let joined: Vec<String> = arr
                .iter()
                .map(|v| json_to_text(Some(v)).unwrap_or_else(|| v.to_string()))
                .collect();
            details.push(format!("{lbl}: {}", joined.join(", ")));
        }
    }
    Some(WsapiCpg {
        name,
        domain: json_to_text(raw.get("domain")),
        status,
        status_detail: (!details.is_empty()).then(|| details.join("; ")),
        raid_type,
        disk_type,
        total_bytes,
        used_bytes,
        growth_limit_bytes,
        used_percent,
        volume_count,
        is_not_normal,
    })
}

fn read_volume(
    raw: &JsonObj,
    perf_by_vol: &HashMap<String, WsapiVolumePerf>,
) -> Option<WsapiVolume> {
    let name = json_to_text(raw.get("name"))?;
    if name.starts_with('.') {
        return None;
    }
    let u_mib = raw
        .get("userSpace")
        .and_then(Value::as_object)
        .and_then(|o| json_to_f64(o.get("usedMiB")));
    let s_mib = raw
        .get("snapshotSpace")
        .and_then(Value::as_object)
        .and_then(|o| json_to_f64(o.get("usedMiB")));
    let a_mib = raw
        .get("adminSpace")
        .and_then(Value::as_object)
        .and_then(|o| json_to_f64(o.get("usedMiB")));
    let used_bytes = (u_mib.is_some() || s_mib.is_some() || a_mib.is_some()).then(|| {
        ((u_mib.unwrap_or(0.0) + s_mib.unwrap_or(0.0) + a_mib.unwrap_or(0.0)) * MIB_TO_BYTES)
            .round()
    });
    let eff = raw.get("capacityEfficiency").and_then(Value::as_object);
    let perf = perf_by_vol.get(&name).cloned();
    Some(WsapiVolume {
        name,
        wwn: json_to_text(raw.get("wwn")),
        status: map_enum(raw.get("state"), RESOURCE_STATES, "normal"),
        provisioning_type: map_enum_opt(raw.get("provisioningType"), PROVISIONING_TYPES),
        cpg: json_to_text(raw.get("userCPG")).or_else(|| json_to_text(raw.get("cpgName"))),
        capacity_bytes: mib_to_bytes(raw.get("sizeMiB")),
        used_bytes,
        snapshot_used_bytes: s_mib
            .filter(|n| *n >= 0.0)
            .map(|n| (n * MIB_TO_BYTES).round()),
        data_reduction_ratio: eff.and_then(|e| {
            valid_ratio(e.get("dataReduction")).or_else(|| valid_ratio(e.get("compaction")))
        }),
        perf,
    })
}

fn read_host(raw: &JsonObj, vlun_counts: &HashMap<String, usize>) -> Option<WsapiHost> {
    let name = json_to_text(raw.get("name"))?;
    let fc = raw.get("FCPaths").and_then(Value::as_array);
    let iscsi = raw.get("iSCSIPaths").and_then(Value::as_array);
    let mut total_paths = 0usize;
    let mut active_paths = 0usize;
    for entry in fc.into_iter().flatten().chain(iscsi.into_iter().flatten()) {
        total_paths += 1;
        if let Some(obj) = entry.as_object() {
            if obj.get("portPos").is_some_and(|v| !v.is_null()) {
                active_paths += 1;
            }
        }
    }
    let status = if total_paths > 0 && active_paths == 0 {
        "no paths"
    } else {
        "online"
    };
    let vlun_count = vlun_counts.get(&name).copied().unwrap_or(0) as f64;
    Some(WsapiHost {
        name,
        domain: json_to_text(raw.get("domain")),
        persona: map_enum_opt(raw.get("persona"), HOST_PERSONAS),
        os: raw
            .get("descriptors")
            .and_then(Value::as_object)
            .and_then(|d| json_to_text(d.get("os"))),
        active_paths: active_paths as f64,
        vlun_count,
        status,
    })
}

fn read_nodes(
    raw_nodes: Option<&[JsonObj]>,
    sys: &WsapiSystem,
    cpu_by_node: &HashMap<String, f64>,
) -> Vec<WsapiNode> {
    let mut nodes = Vec::new();
    if let Some(list) = raw_nodes.filter(|l| !l.is_empty()) {
        for raw in list {
            let Some(nid) = json_to_f64(raw.get("id"))
                .or_else(|| json_to_f64(raw.get("node")))
                .map(|n| n as i64)
            else {
                continue;
            };
            let name = json_to_text(raw.get("name")).unwrap_or_else(|| format!("Node {nid}"));
            let status = if let Some(s) = raw.get("state").and_then(Value::as_str) {
                s.trim().to_ascii_lowercase()
            } else {
                match json_to_f64(raw.get("state")).map(|n| n as i64) {
                    Some(1) => "online".to_string(),
                    Some(2) => "degraded".to_string(),
                    Some(3) => "offline".to_string(),
                    _ => {
                        if sys.online_nodes.contains(&nid) {
                            "online".to_string()
                        } else {
                            "offline".to_string()
                        }
                    }
                }
            };
            let is_offline = !matches!(status.as_str(), "online" | "ok" | "normal");
            let cpu = cpu_by_node
                .get(&nid.to_string())
                .or_else(|| cpu_by_node.get(&name))
                .copied();
            nodes.push(WsapiNode {
                name,
                status,
                is_master: raw.get("master").and_then(Value::as_bool) == Some(true)
                    || raw.get("isMaster").and_then(Value::as_bool) == Some(true)
                    || sys.master_node == Some(nid),
                model: json_to_text(raw.get("model")).or_else(|| sys.model.clone()),
                system_version: json_to_text(raw.get("version"))
                    .or_else(|| sys.system_version.clone()),
                cpu_busy_percent: cpu,
                is_offline,
            });
        }
        return nodes;
    }

    let count = sys
        .total_nodes
        .or_else(|| sys.online_nodes.iter().max().map(|m| m + 1))
        .unwrap_or(0)
        .max(0);
    for nid in 0..count {
        let online = sys.online_nodes.contains(&nid);
        let name = format!("Node {nid}");
        let cpu = cpu_by_node
            .get(&nid.to_string())
            .or_else(|| cpu_by_node.get(&name))
            .copied();
        nodes.push(WsapiNode {
            name,
            status: if online { "online" } else { "offline" }.to_string(),
            is_master: sys.master_node == Some(nid),
            model: sys.model.clone(),
            system_version: sys.system_version.clone(),
            cpu_busy_percent: cpu,
            is_offline: !online,
        });
    }
    nodes
}

fn read_disk(raw: &JsonObj) -> Option<WsapiDisk> {
    let name = json_to_text(raw.get("name"))
        .or_else(|| json_to_text(raw.get("id")).map(|id| format!("PD {id}")))?;
    let status = map_enum(raw.get("state"), RESOURCE_STATES, "normal");
    let is_unhealthy = status == "degraded" || status == "failed";
    let mut position = json_to_text(raw.get("position"));
    if position.is_none() {
        if let Some(pos) = raw.get("position").and_then(Value::as_object) {
            if let Some(cage) = json_to_text(pos.get("cage")) {
                let mut parts = vec![cage];
                if let Some(mag) =
                    json_to_text(pos.get("sled")).or_else(|| json_to_text(pos.get("magazine")))
                {
                    parts.push(mag);
                }
                if let Some(dp) =
                    json_to_text(pos.get("diskPos")).or_else(|| json_to_text(pos.get("disk")))
                {
                    parts.push(dp);
                }
                position = Some(parts.join(":"));
            }
        } else if let Some(cage) = json_to_text(raw.get("cage")) {
            position = Some(format!("Cage {cage}"));
        }
    }
    Some(WsapiDisk {
        name,
        status,
        disk_type: map_enum_opt(raw.get("type"), DISK_TYPES),
        capacity_bytes: mib_to_bytes(raw.get("totalSizeMiB"))
            .or_else(|| mib_to_bytes(raw.get("sizeMiB"))),
        manufacturer: json_to_text(raw.get("manufacturer"))
            .or_else(|| json_to_text(raw.get("vendor"))),
        model: json_to_text(raw.get("model")),
        firmware: json_to_text(raw.get("fwVersion"))
            .or_else(|| json_to_text(raw.get("firmwareVersion"))),
        position,
        temperature_celsius: json_to_f64(raw.get("temperature")),
        is_unhealthy,
    })
}

fn format_port_pos(val: Option<&Value>) -> Option<String> {
    let v = val?;
    if let Some(s) = v.as_str() {
        let trimmed = s.trim();
        return (!trimmed.is_empty()).then(|| trimmed.to_string());
    }
    let obj = v.as_object()?;
    let node = json_to_f64(obj.get("node"))? as i64;
    let slot = json_to_f64(obj.get("slot"))? as i64;
    let card_port =
        json_to_f64(obj.get("cardPort")).or_else(|| json_to_f64(obj.get("port")))? as i64;
    Some(format!("{node}:{slot}:{card_port}"))
}

fn parse_wsapi_port_speed(raw: &JsonObj) -> Option<f64> {
    let val = raw.get("speed").or_else(|| raw.get("linkSpeed"));
    if let Some(n) = json_to_f64(val).filter(|n| *n > 0.0) {
        return Some(if n >= 1000.0 {
            (n * MBPS_TO_BYTES_PER_SEC).round()
        } else {
            (n * GBPS_TO_BYTES_PER_SEC).round()
        });
    }
    let text = json_to_text(val)?.to_ascii_lowercase();
    let mut num_str = String::new();
    let mut rest = "";
    for (idx, ch) in text.char_indices() {
        if ch.is_ascii_digit() || ch == '.' {
            num_str.push(ch);
        } else if !num_str.is_empty() {
            rest = text[idx..].trim_start();
            break;
        }
    }
    let num: f64 = num_str.parse().ok()?;
    if rest.starts_with("gb") {
        Some((num * GBPS_TO_BYTES_PER_SEC).round())
    } else if rest.starts_with("mb") {
        Some((num * MBPS_TO_BYTES_PER_SEC).round())
    } else {
        None
    }
}

fn read_port(raw: &JsonObj, perf_by_port: &HashMap<String, WsapiPortPerf>) -> Option<WsapiPort> {
    let port_id = format_port_pos(raw.get("portPos")).or_else(|| {
        match (
            json_to_text(raw.get("node")),
            json_to_text(raw.get("slot")),
            json_to_text(raw.get("port")),
        ) {
            (Some(n), Some(s), Some(p)) => Some(format!("{n}:{s}:{p}")),
            _ => None,
        }
    })?;
    let link_state = map_enum(
        raw.get("linkState").or_else(|| raw.get("state")),
        PORT_LINK_STATES,
        "unknown",
    );
    let failover_state =
        map_enum_opt(raw.get("failoverState"), PORT_FAILOVER_STATES).filter(|s| s != "none");
    let port_type = map_enum_opt(raw.get("type"), PORT_TYPES);
    let in_use = !port_type
        .as_deref()
        .is_some_and(|t| t.eq_ignore_ascii_case("free"));
    let is_offline = in_use && link_state != "ready";
    let perf = perf_by_port.get(&port_id).cloned();
    Some(WsapiPort {
        port_id,
        link_state,
        failover_state,
        mode: map_enum_opt(raw.get("mode"), PORT_MODES),
        port_type,
        protocol: map_enum_opt(raw.get("protocol"), PORT_PROTOCOLS),
        speed_bytes_per_sec: parse_wsapi_port_speed(raw),
        in_use,
        is_offline,
        perf,
    })
}

fn read_rcg(raw: &JsonObj) -> Option<WsapiRcg> {
    let name = json_to_text(raw.get("name"))?;
    let primary = raw
        .get("targets")
        .and_then(Value::as_array)
        .and_then(|a| a.iter().find_map(Value::as_object));
    let group_state = map_enum(
        primary
            .and_then(|p| p.get("state"))
            .or_else(|| raw.get("state")),
        RCG_STATES,
        "started",
    );
    let sync_status = primary
        .and_then(|p| p.get("syncStatus"))
        .map(|s| map_enum(Some(s), RCG_SYNC_STATUSES, "synced"));
    let bad_group = matches!(group_state.as_str(), "stopped" | "failsafe" | "logging");
    let bad_sync = sync_status.as_deref().is_some_and(|s| {
        matches!(
            s,
            "not_synced" | "stale" | "stopped" | "failsafe" | "logging"
        )
    });
    let is_not_healthy = bad_group || bad_sync;
    let status = if bad_sync {
        sync_status.clone().unwrap_or(group_state)
    } else {
        group_state
    };
    let volume_count = raw
        .get("volumes")
        .and_then(Value::as_array)
        .map(Vec::len)
        .unwrap_or(0) as f64;
    Some(WsapiRcg {
        name,
        target: primary.and_then(|p| json_to_text(p.get("targetName"))),
        role: map_enum_opt(
            primary
                .and_then(|p| p.get("role"))
                .or_else(|| raw.get("role")),
            RCG_ROLES,
        ),
        mode: map_enum_opt(
            primary
                .and_then(|p| p.get("mode"))
                .or_else(|| raw.get("mode")),
            RCG_MODES,
        ),
        status,
        sync_status,
        volume_count,
        is_not_healthy,
    })
}

fn read_alert(raw: &JsonObj) -> Option<WsapiAlert> {
    if let Some(st_num) = json_to_f64(raw.get("state")) {
        if (st_num as i64) != 1 {
            return None;
        }
    } else if let Some(st_txt) = json_to_text(raw.get("state")) {
        if !matches!(
            st_txt.to_ascii_lowercase().as_str(),
            "new" | "unacknowledged" | "open" | "active"
        ) {
            return None;
        }
    }
    let severity = if let Some(n) = json_to_f64(raw.get("severity")) {
        let sn = n as i64;
        if sn <= 2 {
            "critical"
        } else if sn <= 4 {
            "warning"
        } else {
            return None;
        }
    } else {
        match json_to_text(raw.get("severity"))
            .unwrap_or_default()
            .to_ascii_lowercase()
            .as_str()
        {
            "fatal" | "critical" | "major" => "critical",
            "minor" | "degraded" | "warning" => "warning",
            _ => return None,
        }
    };
    let id = json_to_text(raw.get("id"))
        .or_else(|| json_to_text(raw.get("serialNumber")))
        .unwrap_or_else(|| "unknown".to_string());
    let component = json_to_text(raw.get("component"))
        .or_else(|| json_to_text(raw.get("resourceName")))
        .or_else(|| json_to_text(raw.get("associatedResource")));
    let message_code =
        json_to_text(raw.get("messageCode")).or_else(|| json_to_text(raw.get("alertCode")));
    let description: String = json_to_text(raw.get("message"))
        .or_else(|| json_to_text(raw.get("description")))
        .or_else(|| message_code.clone())
        .unwrap_or_else(|| format!("HPE alert {id}"))
        .chars()
        .take(300)
        .collect();
    Some(WsapiAlert {
        id,
        severity,
        component,
        message_code,
        description,
    })
}

fn read_rwt(val: Option<&Value>) -> (Option<f64>, Option<f64>, Option<f64>) {
    let Some(obj) = val.and_then(Value::as_object) else {
        return (None, None, None);
    };
    (
        json_to_f64(obj.get("read")),
        json_to_f64(obj.get("write")),
        json_to_f64(obj.get("total")),
    )
}

fn read_vlun_statistics(
    raw: Option<&JsonObj>,
) -> (HashMap<String, WsapiVolumePerf>, Option<WsapiArrayPerf>) {
    let mut by_volume = HashMap::new();
    let Some(members) = raw
        .and_then(|r| r.get("members"))
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty())
    else {
        return (by_volume, None);
    };

    #[derive(Default)]
    struct Acc {
        ri: f64,
        wi: f64,
        rb: f64,
        wb: f64,
        rl_w: f64,
        wl_w: f64,
        rl_fb: f64,
        rl_cnt: usize,
        wl_fb: f64,
        wl_cnt: usize,
    }
    let mut accs: HashMap<String, Acc> = HashMap::new();
    let (mut tot_ri, mut tot_wi, mut tot_rb, mut tot_wb) = (0.0, 0.0, 0.0, 0.0);
    let (mut arr_rl_w, mut arr_wl_w, mut saw) = (0.0, 0.0, false);

    for m in members.iter().filter_map(Value::as_object) {
        let (io_r, io_w, _) = read_rwt(m.get("IO"));
        let (kb_r, kb_w, _) = read_rwt(m.get("KBytes").or_else(|| m.get("Kbytes")));
        let (ms_r, ms_w, _) = read_rwt(m.get("serviceTimeMS"));
        let ri = io_r.unwrap_or(0.0).max(0.0);
        let wi = io_w.unwrap_or(0.0).max(0.0);
        let rb = (kb_r.unwrap_or(0.0) * KIB_TO_BYTES).max(0.0);
        let wb = (kb_w.unwrap_or(0.0) * KIB_TO_BYTES).max(0.0);
        let rl = ms_r.filter(|v| *v >= 0.0).map(|v| v * MS_TO_USEC);
        let wl = ms_w.filter(|v| *v >= 0.0).map(|v| v * MS_TO_USEC);
        if io_r.is_some()
            || io_w.is_some()
            || kb_r.is_some()
            || kb_w.is_some()
            || rl.is_some()
            || wl.is_some()
        {
            saw = true;
        }
        tot_ri += ri;
        tot_wi += wi;
        tot_rb += rb;
        tot_wb += wb;
        if let Some(r) = rl.filter(|_| ri > 0.0) {
            arr_rl_w += r * ri;
        }
        if let Some(w) = wl.filter(|_| wi > 0.0) {
            arr_wl_w += w * wi;
        }
        let vol_name = json_to_text(m.get("vvName"))
            .or_else(|| json_to_text(m.get("name")))
            .or_else(|| json_to_text(m.get("elementName")));
        let Some(vname) = vol_name.filter(|n| !n.starts_with('.')) else {
            continue;
        };
        let a = accs.entry(vname).or_default();
        a.ri += ri;
        a.wi += wi;
        a.rb += rb;
        a.wb += wb;
        if let Some(r) = rl {
            a.rl_w += r * ri;
            a.rl_fb += r;
            a.rl_cnt += 1;
        }
        if let Some(w) = wl {
            a.wl_w += w * wi;
            a.wl_fb += w;
            a.wl_cnt += 1;
        }
    }

    for (vname, a) in accs {
        let rl = if a.ri > 0.0 {
            Some(a.rl_w / a.ri)
        } else if a.rl_cnt > 0 {
            Some(a.rl_fb / a.rl_cnt as f64)
        } else {
            None
        };
        let wl = if a.wi > 0.0 {
            Some(a.wl_w / a.wi)
        } else if a.wl_cnt > 0 {
            Some(a.wl_fb / a.wl_cnt as f64)
        } else {
            None
        };
        by_volume.insert(
            vname,
            WsapiVolumePerf {
                read_iops: Some(a.ri),
                write_iops: Some(a.wi),
                read_bytes_per_sec: Some(a.rb),
                write_bytes_per_sec: Some(a.wb),
                read_latency_usec: rl,
                write_latency_usec: wl,
            },
        );
    }

    let array_perf = saw.then_some(WsapiArrayPerf {
        read_iops: tot_ri,
        write_iops: tot_wi,
        read_bytes_per_sec: tot_rb,
        write_bytes_per_sec: tot_wb,
        read_latency_usec: (tot_ri > 0.0).then(|| arr_rl_w / tot_ri),
        write_latency_usec: (tot_wi > 0.0).then(|| arr_wl_w / tot_wi),
    });
    (by_volume, array_perf)
}

fn read_port_statistics(raw: Option<&JsonObj>) -> HashMap<String, WsapiPortPerf> {
    let mut by_port = HashMap::new();
    for m in raw
        .and_then(|r| r.get("members"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_object)
    {
        let Some(pid) = format_port_pos(m.get("portPos")) else {
            continue;
        };
        let (io_r, io_w, io_t) = read_rwt(m.get("IO"));
        let (kb_r, kb_w, _) = read_rwt(m.get("KBytes").or_else(|| m.get("Kbytes")));
        let busy = json_to_f64(m.get("busyPct")).filter(|b| (0.0..=100.0).contains(b));
        let total_iops = io_t
            .or_else(|| {
                (io_r.is_some() || io_w.is_some())
                    .then(|| io_r.unwrap_or(0.0) + io_w.unwrap_or(0.0))
            })
            .filter(|v| *v >= 0.0);
        by_port.insert(
            pid,
            WsapiPortPerf {
                read_bytes_per_sec: kb_r.filter(|v| *v >= 0.0).map(|v| v * KIB_TO_BYTES),
                write_bytes_per_sec: kb_w.filter(|v| *v >= 0.0).map(|v| v * KIB_TO_BYTES),
                iops: total_iops,
                busy_percent: busy,
            },
        );
    }
    by_port
}

fn read_cpu_statistics(raw: Option<&JsonObj>) -> (HashMap<String, f64>, Option<f64>) {
    let mut samples: HashMap<String, Vec<f64>> = HashMap::new();
    for m in raw
        .and_then(|r| r.get("members"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_object)
    {
        let Some(node_txt) = json_to_text(m.get("node")) else {
            continue;
        };
        let pct = json_to_f64(m.get("totalPct"))
            .or_else(|| json_to_f64(m.get("busyPct")))
            .or_else(|| json_to_f64(m.get("idlePct")).map(|i| (100.0 - i).clamp(0.0, 100.0)))
            .or_else(|| {
                let u = json_to_f64(m.get("userPct"));
                let s = json_to_f64(m.get("sysPct"));
                (u.is_some() || s.is_some())
                    .then(|| (u.unwrap_or(0.0) + s.unwrap_or(0.0)).clamp(0.0, 100.0))
            });
        if let Some(p) = pct.filter(|p| (0.0..=100.0).contains(p)) {
            samples.entry(node_txt).or_default().push(p);
        }
    }
    let mut by_node = HashMap::new();
    let mut peak: Option<f64> = None;
    for (k, vals) in samples {
        let avg = vals.iter().sum::<f64>() / vals.len() as f64;
        by_node.insert(k, avg);
        peak = Some(peak.map_or(avg, |p| p.max(avg)));
    }
    (by_node, peak)
}

// ---------------- OTLP Builder ----------------

fn build_wsapi_otlp(
    r: &WsapiReading,
    time_ms: i64,
    scope_version: &str,
    max_payload_bytes: usize,
) -> (Value, usize, Vec<&'static str>) {
    let mut res =
        StorageArrayOtlpResource::new(&[(HPE_WSAPI_SERIAL_ATTR, &r.system.identifier)], time_ms);

    res.gauge(
        "hpewsapi_array_info",
        Some(1.0),
        &[
            ("serial_number", &r.system.identifier),
            (
                "array_name",
                r.system.name.as_deref().unwrap_or(&r.system.identifier),
            ),
            ("model", r.system.model.as_deref().unwrap_or("")),
            (
                "system_version",
                r.system.system_version.as_deref().unwrap_or(""),
            ),
            ("wsapi_version", &r.wsapi_version),
        ],
        None,
    );
    res.gauge(
        "hpewsapi_array_performance_collection",
        Some(if r.is_performance_collected { 1.0 } else { 0.0 }),
        &[],
        None,
    );

    for &ep in &r.listed_endpoints {
        let cnt = match ep {
            "array" => r.alerts.len(),
            "cpgs" => r.cpgs.len(),
            "volumes" => r.volumes.len(),
            "hosts" => r.hosts.len(),
            "nodes" => r.nodes.len(),
            "disks" => r.disks.len(),
            "ports" => r.ports.len(),
            "remote_copy_groups" => r.rcgs.len(),
            _ => 0,
        };
        res.gauge(
            "hpewsapi_inventory_listed",
            Some(cnt as f64),
            &[("scrape_endpoint", ep)],
            None,
        );
    }

    res.gauge(
        "hpewsapi_array_capacity_total_bytes",
        r.capacity.total_bytes,
        &[],
        None,
    );
    res.gauge(
        "hpewsapi_array_capacity_used_bytes",
        r.capacity.used_bytes,
        &[],
        None,
    );
    res.gauge(
        "hpewsapi_array_capacity_free_bytes",
        r.capacity.free_bytes,
        &[],
        None,
    );
    res.gauge(
        "hpewsapi_array_capacity_failed_bytes",
        r.capacity.failed_bytes,
        &[],
        None,
    );
    res.gauge(
        "hpewsapi_array_capacity_used_percent",
        r.capacity.used_percent,
        &[],
        None,
    );
    res.gauge(
        "hpewsapi_array_data_reduction_ratio",
        r.capacity.data_reduction_ratio,
        &[],
        None,
    );
    res.gauge(
        "hpewsapi_array_compaction_ratio",
        r.capacity.compaction_ratio,
        &[],
        None,
    );

    if let Some(perf) = &r.array_perf {
        res.gauge("hpewsapi_array_read_iops", Some(perf.read_iops), &[], None);
        res.gauge(
            "hpewsapi_array_write_iops",
            Some(perf.write_iops),
            &[],
            None,
        );
        res.gauge(
            "hpewsapi_array_read_throughput_bytes",
            Some(perf.read_bytes_per_sec),
            &[],
            None,
        );
        res.gauge(
            "hpewsapi_array_write_throughput_bytes",
            Some(perf.write_bytes_per_sec),
            &[],
            None,
        );
        res.gauge(
            "hpewsapi_array_latency_usec",
            perf.read_latency_usec,
            &[("operation", "read")],
            None,
        );
        res.gauge(
            "hpewsapi_array_latency_usec",
            perf.write_latency_usec,
            &[("operation", "write")],
            None,
        );
    }
    res.gauge(
        "hpewsapi_array_cpu_busy_percent",
        r.peak_cpu_percent,
        &[],
        None,
    );

    for a in &r.alerts {
        res.gauge(
            "hpewsapi_alert_open",
            Some(1.0),
            &[
                ("alert_id", &a.id),
                ("severity", a.severity),
                ("component", a.component.as_deref().unwrap_or("")),
                ("message_code", a.message_code.as_deref().unwrap_or("")),
                ("description", &a.description),
            ],
            None,
        );
    }

    for c in &r.cpgs {
        let lbl = [("cpg", c.name.as_str())];
        res.gauge(
            "hpewsapi_cpg_info",
            Some(1.0),
            &[
                ("cpg", &c.name),
                ("status", &c.status),
                ("status_detail", c.status_detail.as_deref().unwrap_or("")),
                ("domain", c.domain.as_deref().unwrap_or("")),
                ("raid_type", c.raid_type.as_deref().unwrap_or("")),
                ("disk_type", c.disk_type.as_deref().unwrap_or("")),
            ],
            None,
        );
        if c.is_not_normal {
            res.gauge(
                "hpewsapi_cpg_not_normal",
                Some(1.0),
                &[("cpg", &c.name), ("status", &c.status)],
                None,
            );
        }
        res.gauge(
            "hpewsapi_cpg_capacity_total_bytes",
            c.total_bytes,
            &lbl,
            None,
        );
        res.gauge("hpewsapi_cpg_capacity_used_bytes", c.used_bytes, &lbl, None);
        res.gauge(
            "hpewsapi_cpg_growth_limit_bytes",
            c.growth_limit_bytes,
            &lbl,
            None,
        );
        res.gauge(
            "hpewsapi_cpg_capacity_used_percent",
            c.used_percent,
            &lbl,
            None,
        );
        res.gauge("hpewsapi_cpg_volumes", Some(c.volume_count), &lbl, None);
    }

    for v in &r.volumes {
        let lbl = [("volume", v.name.as_str())];
        res.gauge(
            "hpewsapi_volume_info",
            Some(1.0),
            &[
                ("volume", &v.name),
                ("status", &v.status),
                ("cpg", v.cpg.as_deref().unwrap_or("")),
                (
                    "provisioning_type",
                    v.provisioning_type.as_deref().unwrap_or(""),
                ),
                ("wwn", v.wwn.as_deref().unwrap_or("")),
            ],
            None,
        );
        res.gauge(
            "hpewsapi_volume_capacity_bytes",
            v.capacity_bytes,
            &lbl,
            None,
        );
        res.gauge("hpewsapi_volume_used_bytes", v.used_bytes, &lbl, None);
        res.gauge(
            "hpewsapi_volume_snapshot_used_bytes",
            v.snapshot_used_bytes,
            &lbl,
            None,
        );
        res.gauge(
            "hpewsapi_volume_data_reduction_ratio",
            v.data_reduction_ratio,
            &lbl,
            None,
        );
        if let Some(p) = &v.perf {
            res.gauge(
                "hpewsapi_volume_read_latency_usec",
                p.read_latency_usec,
                &lbl,
                None,
            );
            res.gauge(
                "hpewsapi_volume_write_latency_usec",
                p.write_latency_usec,
                &lbl,
                None,
            );
            res.gauge("hpewsapi_volume_read_iops", p.read_iops, &lbl, None);
            res.gauge("hpewsapi_volume_write_iops", p.write_iops, &lbl, None);
            res.gauge(
                "hpewsapi_volume_read_throughput_bytes",
                p.read_bytes_per_sec,
                &lbl,
                None,
            );
            res.gauge(
                "hpewsapi_volume_write_throughput_bytes",
                p.write_bytes_per_sec,
                &lbl,
                None,
            );
        }
    }

    for h in &r.hosts {
        let lbl = [("host", h.name.as_str())];
        res.gauge(
            "hpewsapi_host_info",
            Some(1.0),
            &[
                ("host", &h.name),
                ("status", h.status),
                ("persona", h.persona.as_deref().unwrap_or("")),
                ("domain", h.domain.as_deref().unwrap_or("")),
                ("os", h.os.as_deref().unwrap_or("")),
            ],
            None,
        );
        res.gauge(
            "hpewsapi_host_active_paths",
            Some(h.active_paths),
            &lbl,
            None,
        );
        res.gauge("hpewsapi_host_vluns", Some(h.vlun_count), &lbl, None);
    }

    for n in &r.nodes {
        let lbl = [("node", n.name.as_str()), ("component", n.name.as_str())];
        let is_master = if n.is_master { "true" } else { "false" };
        res.gauge(
            "hpewsapi_node_info",
            Some(1.0),
            &[
                ("node", &n.name),
                ("component", &n.name),
                ("status", &n.status),
                ("is_master", is_master),
                ("model", n.model.as_deref().unwrap_or("")),
                ("system_version", n.system_version.as_deref().unwrap_or("")),
            ],
            None,
        );
        if n.is_offline {
            res.gauge(
                "hpewsapi_node_offline",
                Some(1.0),
                &[
                    ("node", &n.name),
                    ("component", &n.name),
                    ("status", &n.status),
                ],
                None,
            );
        }
        res.gauge(
            "hpewsapi_node_cpu_busy_percent",
            n.cpu_busy_percent,
            &lbl,
            None,
        );
    }

    for d in &r.disks {
        let lbl = [("disk", d.name.as_str()), ("component", d.name.as_str())];
        res.gauge(
            "hpewsapi_disk_info",
            Some(1.0),
            &[
                ("disk", &d.name),
                ("component", &d.name),
                ("status", &d.status),
                ("disk_type", d.disk_type.as_deref().unwrap_or("")),
                ("manufacturer", d.manufacturer.as_deref().unwrap_or("")),
                ("model", d.model.as_deref().unwrap_or("")),
                ("firmware", d.firmware.as_deref().unwrap_or("")),
                ("position", d.position.as_deref().unwrap_or("")),
            ],
            None,
        );
        if d.is_unhealthy {
            res.gauge(
                "hpewsapi_disk_unhealthy",
                Some(1.0),
                &[
                    ("disk", &d.name),
                    ("component", &d.name),
                    ("status", &d.status),
                ],
                None,
            );
        }
        res.gauge("hpewsapi_disk_capacity_bytes", d.capacity_bytes, &lbl, None);
        res.gauge(
            "hpewsapi_disk_temperature_celsius",
            d.temperature_celsius,
            &lbl,
            None,
        );
    }

    for p in &r.ports {
        let lbl = [
            ("port", p.port_id.as_str()),
            ("component", p.port_id.as_str()),
        ];
        let in_use = if p.in_use { "true" } else { "false" };
        res.gauge(
            "hpewsapi_port_info",
            Some(1.0),
            &[
                ("port", &p.port_id),
                ("component", &p.port_id),
                ("status", &p.link_state),
                ("failover_state", p.failover_state.as_deref().unwrap_or("")),
                ("mode", p.mode.as_deref().unwrap_or("")),
                ("port_type", p.port_type.as_deref().unwrap_or("")),
                ("protocol", p.protocol.as_deref().unwrap_or("")),
                ("in_use", in_use),
            ],
            None,
        );
        if p.is_offline {
            res.gauge(
                "hpewsapi_port_offline",
                Some(1.0),
                &[
                    ("port", &p.port_id),
                    ("component", &p.port_id),
                    ("status", &p.link_state),
                    ("protocol", p.protocol.as_deref().unwrap_or("")),
                ],
                None,
            );
        }
        res.gauge(
            "hpewsapi_port_speed_bytes",
            p.speed_bytes_per_sec,
            &lbl,
            None,
        );
        if let Some(perf) = &p.perf {
            res.gauge(
                "hpewsapi_port_read_throughput_bytes",
                perf.read_bytes_per_sec,
                &lbl,
                None,
            );
            res.gauge(
                "hpewsapi_port_write_throughput_bytes",
                perf.write_bytes_per_sec,
                &lbl,
                None,
            );
            res.gauge("hpewsapi_port_iops", perf.iops, &lbl, None);
            res.gauge("hpewsapi_port_busy_percent", perf.busy_percent, &lbl, None);
        }
    }

    for rcg in &r.rcgs {
        let lbl = [("rcg", rcg.name.as_str())];
        res.gauge(
            "hpewsapi_rcg_info",
            Some(1.0),
            &[
                ("rcg", &rcg.name),
                ("status", &rcg.status),
                ("mode", rcg.mode.as_deref().unwrap_or("")),
                ("role", rcg.role.as_deref().unwrap_or("")),
                ("target", rcg.target.as_deref().unwrap_or("")),
                ("sync_status", rcg.sync_status.as_deref().unwrap_or("")),
            ],
            None,
        );
        if rcg.is_not_healthy {
            res.gauge(
                "hpewsapi_rcg_not_healthy",
                Some(1.0),
                &[
                    ("rcg", &rcg.name),
                    ("status", &rcg.status),
                    ("sync_status", rcg.sync_status.as_deref().unwrap_or("")),
                ],
                None,
            );
        }
        res.gauge("hpewsapi_rcg_volumes", Some(rcg.volume_count), &lbl, None);
    }

    let mut dropped = Vec::new();
    let mut built = res.build(scope_version);
    if serde_json::to_vec(&built)
        .map(|v| v.len())
        .unwrap_or(usize::MAX)
        > max_payload_bytes
        && res.drop_metrics("hpewsapi_volume_") > 0
    {
        res.drop_datapoints("hpewsapi_inventory_listed", "scrape_endpoint", "volumes");
        dropped.push("volumes");
        built = res.build(scope_version);
    }
    if serde_json::to_vec(&built)
        .map(|v| v.len())
        .unwrap_or(usize::MAX)
        > max_payload_bytes
        && res.drop_metrics("hpewsapi_disk_") > 0
    {
        res.drop_datapoints("hpewsapi_inventory_listed", "scrape_endpoint", "disks");
        dropped.push("physical disks");
        built = res.build(scope_version);
    }
    (built, res.datapoint_count(), dropped)
}

// ---------------- Poller execution ----------------

async fn connect_wsapi(
    address_raw: &str,
    username: &str,
    password: &str,
    trusted_fingerprint: Option<&str>,
    deps: &StorageArrayPollerDeps,
) -> Result<(StorageArrayAddress, HpeWsapiClient, WsapiVersion), WsapiError> {
    let address =
        normalize_storage_array_address(address_raw, HPE_WSAPI_ADDRESS_SHAPE).map_err(|msg| {
            WsapiError::Collection(ClassifiedStorageArrayError::new(
                StorageArrayCollectionErrorCode::InvalidAddress,
                msg,
            ))
        })?;
    let pinned = (deps.resolve)(address.host.clone(), address.port)
        .await
        .map_err(WsapiError::Transport)?;
    let transport = (deps.create_transport)(
        &address,
        pinned,
        trusted_fingerprint.map(ToString::to_string),
    );
    let mut client = HpeWsapiClient::new(transport, &deps.scope_version);

    let version = match client.get_version().await {
        Ok(v) => v,
        Err(err) if matches!(err, WsapiError::NotRestApi(_)) || err.is_status(&[404, 405]) => {
            return Err(WsapiError::Collection(ClassifiedStorageArrayError::new(
                StorageArrayCollectionErrorCode::NotManagementServer,
                format!(
                    "{}:{} did not answer as HPE WSAPI (/api/v1): {}",
                    address.host,
                    address.port,
                    err.describe()
                ),
            )));
        }
        Err(err) => return Err(err),
    };
    if version.major < 1 {
        return Err(WsapiError::Collection(ClassifiedStorageArrayError::new(
            StorageArrayCollectionErrorCode::UnsupportedVersion,
            format!(
                "HPE WSAPI version {} is not supported (WSAPI v1 or later is required).",
                version.version
            ),
        )));
    }
    if let Err(err) = client.login(username, password).await {
        client.logout().await;
        if err.is_status(&[401, 403]) {
            return Err(WsapiError::Collection(ClassifiedStorageArrayError::new(
                StorageArrayCollectionErrorCode::InvalidLogin,
                format!(
                    "HPE WSAPI at {}:{} refused login for user \"{username}\".",
                    address.host, address.port
                ),
            )));
        }
        if matches!(err, WsapiError::NotRestApi(_)) || err.is_status(&[404]) {
            return Err(WsapiError::Collection(ClassifiedStorageArrayError::new(
                StorageArrayCollectionErrorCode::NotManagementServer,
                format!(
                    "{}:{} did not accept WSAPI credentials at /api/v1/credentials: {}",
                    address.host,
                    address.port,
                    err.describe()
                ),
            )));
        }
        return Err(err);
    }
    Ok((address, client, version))
}

async fn read_system_required(
    client: &HpeWsapiClient,
    address: &StorageArrayAddress,
    username: &str,
) -> Result<WsapiSystem, WsapiError> {
    let raw = match client
        .get_object(&format!("{HPE_WSAPI_BASE}/system"), true)
        .await
    {
        Ok(obj) => obj,
        Err(err) if err.is_status(&[403]) => {
            return Err(WsapiError::Collection(ClassifiedStorageArrayError::new(
                StorageArrayCollectionErrorCode::MissingRole,
                format!(
                    "User \"{username}\" logged in to {}:{} but was denied GET /api/v1/system. Assign the browse role.",
                    address.host, address.port
                ),
            )));
        }
        Err(err) if err.is_status(&[401]) => {
            return Err(WsapiError::Collection(ClassifiedStorageArrayError::new(
                StorageArrayCollectionErrorCode::InvalidLogin,
                format!(
                    "WSAPI session for \"{username}\" was rejected by {}:{}.",
                    address.host, address.port
                ),
            )));
        }
        Err(err) => return Err(err),
    };
    read_system(&raw).ok_or_else(|| {
        WsapiError::Collection(ClassifiedStorageArrayError::new(
            StorageArrayCollectionErrorCode::NoArrays,
            format!(
                "GET /api/v1/system at {}:{} returned no array serial number or name.",
                address.host, address.port
            ),
        ))
    })
}

async fn read_optional<T, F, Fut>(label: &str, warnings: &mut Vec<String>, f: F) -> Option<T>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = Result<T, WsapiError>>,
{
    match f().await {
        Ok(v) => Some(v),
        Err(err) if err.is_status(&[403]) => {
            warnings.push(format!(
                "Could not read {label}: account lacks permission (HTTP 403)."
            ));
            None
        }
        Err(WsapiError::Http { status, .. }) if status == 404 || status == 501 => {
            warnings.push(format!(
                "{label} is not exposed by this array's WSAPI version (HTTP {status})."
            ));
            None
        }
        Err(err) => {
            warnings.push(format!("Could not read {label}: {}.", err.describe()));
            None
        }
    }
}

fn check_budget(
    started_ms: i64,
    budget: Duration,
    deps: &StorageArrayPollerDeps,
) -> Result<(), WsapiError> {
    let elapsed = ((deps.now)().timestamp_millis() - started_ms).max(0) as u64;
    if elapsed > budget.as_millis() as u64 {
        return Err(WsapiError::Collection(ClassifiedStorageArrayError::new(
            StorageArrayCollectionErrorCode::TimedOut,
            format!(
                "Reading the HPE array took longer than {} seconds.",
                budget.as_secs()
            ),
        )));
    }
    Ok(())
}

/// Executes an HPE 3PAR / Primera / Alletra 9000 WSAPI collection (`HpeWsapiPoller.collect`).
pub async fn collect_hpe_wsapi(
    job: &StorageArrayCollectionJob,
    deps: &StorageArrayPollerDeps,
) -> StorageArrayCollectionReport {
    let started_at = (deps.now)();
    let started_ms = started_at.timestamp_millis();
    let budget = deps
        .collection_timeout
        .unwrap_or(DEFAULT_COLLECTION_TIMEOUT);
    let normalized = normalize_storage_array_address(&job.address, HPE_WSAPI_ADDRESS_SHAPE).ok();

    let result: Result<(Value, StorageArrayCollectionSummary), WsapiError> = async {
        let (address, mut client, version) = connect_wsapi(
            &job.address,
            &job.username,
            &job.password,
            job.trusted_certificate_fingerprint.as_deref(),
            deps,
        )
        .await?;

        let inner = async {
            let system = read_system_required(&client, &address, &job.username).await?;
            let mut array_warnings = Vec::new();
            let mut listed_endpoints: Vec<&'static str> = Vec::new();

            let raw_cap = read_optional("overall capacity", &mut array_warnings, || {
                client.get_object("/api/v1/capacity", true)
            })
            .await;
            let capacity = read_capacity(raw_cap.as_ref(), &system);
            check_budget(started_ms, budget, deps)?;

            let mut perf_warnings = Vec::new();
            let vlun_stats = read_optional(
                "System Reporter VLUN statistics",
                &mut perf_warnings,
                || client.get_vlun_statistics(),
            )
            .await;
            let port_stats = read_optional(
                "System Reporter port statistics",
                &mut perf_warnings,
                || client.get_object("/api/v1/systemreporter/attime/portstatistics/hires", true),
            )
            .await;
            let cpu_stats = read_optional(
                "System Reporter CPU statistics",
                &mut perf_warnings,
                || client.get_object("/api/v1/systemreporter/attime/cpustatistics/hires", true),
            )
            .await;

            let (perf_by_vol, array_perf) = read_vlun_statistics(vlun_stats.as_ref());
            let port_perf = read_port_statistics(port_stats.as_ref());
            let (cpu_by_node, peak_cpu_percent) = read_cpu_statistics(cpu_stats.as_ref());
            let is_perf = vlun_stats.is_some() || port_stats.is_some() || cpu_stats.is_some();
            if !is_perf {
                array_warnings.push(
                    "System Reporter performance endpoints were unavailable; inventory and capacity were collected without performance charts."
                        .to_string(),
                );
            }
            check_budget(started_ms, budget, deps)?;

            let cpgs = if let Some(raw) = read_optional("CPGs", &mut array_warnings, || {
                client.get_members("/api/v1/cpgs")
            })
            .await
            {
                listed_endpoints.push("cpgs");
                raw.iter().filter_map(read_cpg).collect::<Vec<_>>()
            } else {
                Vec::new()
            };

            let volumes = if let Some(raw) = read_optional("volumes", &mut array_warnings, || {
                client.get_members("/api/v1/volumes")
            })
            .await
            {
                if raw.len() > MAX_VOLUMES {
                    array_warnings.push(format!(
                        "Volume list capped at {MAX_VOLUMES} of {} volumes.",
                        raw.len()
                    ));
                } else {
                    listed_endpoints.push("volumes");
                }
                raw.iter()
                    .take(MAX_VOLUMES)
                    .filter_map(|item| read_volume(item, &perf_by_vol))
                    .collect::<Vec<_>>()
            } else {
                Vec::new()
            };

            let raw_vluns = read_optional("VLUNs", &mut array_warnings, || {
                client.get_members("/api/v1/vluns")
            })
            .await;
            let mut vlun_counts: HashMap<String, usize> = HashMap::new();
            for v in raw_vluns.into_iter().flatten() {
                if let Some(h) = json_to_text(v.get("hostname")) {
                    *vlun_counts.entry(h).or_insert(0) += 1;
                }
            }

            let hosts = if let Some(raw) = read_optional("hosts", &mut array_warnings, || {
                client.get_members("/api/v1/hosts")
            })
            .await
            {
                listed_endpoints.push("hosts");
                raw.iter()
                    .filter_map(|item| read_host(item, &vlun_counts))
                    .collect::<Vec<_>>()
            } else {
                Vec::new()
            };
            check_budget(started_ms, budget, deps)?;

            let mut node_warnings = Vec::new();
            let raw_nodes = read_optional("controller nodes", &mut node_warnings, || {
                client.get_members("/api/v1/nodes")
            })
            .await;
            let nodes = read_nodes(raw_nodes.as_deref(), &system, &cpu_by_node);
            if !nodes.is_empty() || raw_nodes.is_some() {
                listed_endpoints.push("nodes");
            }

            let disks = if let Some(raw) =
                read_optional("physical disks", &mut array_warnings, || {
                    client.get_members("/api/v1/physicaldisks")
                })
                .await
            {
                listed_endpoints.push("disks");
                raw.iter().filter_map(read_disk).collect::<Vec<_>>()
            } else {
                Vec::new()
            };

            let ports = if let Some(raw) = read_optional("ports", &mut array_warnings, || {
                client.get_members("/api/v1/ports")
            })
            .await
            {
                listed_endpoints.push("ports");
                raw.iter()
                    .filter_map(|item| read_port(item, &port_perf))
                    .collect::<Vec<_>>()
            } else {
                Vec::new()
            };

            let rcgs = if let Some(raw) =
                read_optional("Remote Copy groups", &mut array_warnings, || {
                    client.get_members("/api/v1/remotecopygroups")
                })
                .await
            {
                listed_endpoints.push("remote_copy_groups");
                raw.iter().filter_map(read_rcg).collect::<Vec<_>>()
            } else {
                Vec::new()
            };

            let alerts = if let Some(raw) = read_optional("alerts", &mut array_warnings, || {
                client.get_members("/api/v1/alerts")
            })
            .await
            {
                listed_endpoints.push("array");
                raw.iter()
                    .filter_map(read_alert)
                    .take(MAX_ALERTS)
                    .collect::<Vec<_>>()
            } else {
                Vec::new()
            };
            check_budget(started_ms, budget, deps)?;

            let mut counts = BTreeMap::new();
            counts.insert(KIND_CPG.to_string(), cpgs.len());
            counts.insert(RESOURCE_KIND_VOLUME.to_string(), volumes.len());
            counts.insert(RESOURCE_KIND_HOST.to_string(), hosts.len());
            counts.insert(RESOURCE_KIND_CONTROLLER.to_string(), nodes.len());
            counts.insert(RESOURCE_KIND_DRIVE.to_string(), disks.len());
            counts.insert(RESOURCE_KIND_NETWORK_INTERFACE.to_string(), ports.len());
            counts.insert(KIND_RCG.to_string(), rcgs.len());

            let reading = WsapiReading {
                wsapi_version: version.version.clone(),
                system,
                capacity,
                cpgs,
                volumes,
                hosts,
                nodes,
                disks,
                ports,
                rcgs,
                alerts,
                array_perf,
                peak_cpu_percent,
                is_performance_collected: is_perf,
                listed_endpoints,
            };

            let (resource_metric, datapoint_count, dropped) = build_wsapi_otlp(
                &reading,
                started_ms,
                &deps.scope_version,
                deps.max_payload_bytes,
            );
            if !dropped.is_empty() {
                array_warnings.push(format!(
                    "Left out {} to stay within the upload size limit.",
                    dropped.join(" and ")
                ));
            }
            let payload_bytes = serde_json::to_vec(&vec![&resource_metric])
                .map(|v| v.len())
                .unwrap_or(usize::MAX);
            if payload_bytes > deps.max_payload_bytes {
                return Err(WsapiError::Collection(ClassifiedStorageArrayError::new(
                    StorageArrayCollectionErrorCode::PayloadTooLarge,
                    format!(
                        "Collected data ({} MiB) exceeds the {} MiB upload limit.",
                        (payload_bytes as f64 / (1024.0 * 1024.0)).round() as u64,
                        (deps.max_payload_bytes as f64 / (1024.0 * 1024.0)).round() as u64
                    ),
                )));
            }

            let summary = StorageArrayCollectionSummary {
                server_product_name: Some(SERVER_PRODUCT_NAME.to_string()),
                server_version: Some(version.version.clone()),
                api_version: Some(version.version),
                arrays: vec![StorageArrayCollectionArraySummary {
                    id: reading.system.identifier,
                    model: reading.system.model,
                    os_version: reading.system.system_version,
                    is_local: true,
                    is_collected: true,
                    is_performance_collected: Some(Some(is_perf)),
                    is_realtime_collected: None,
                    realtime_objects: None,
                    counts,
                    warnings: array_warnings,
                }],
                resource_count: Some(1),
                datapoint_count: Some(datapoint_count),
                warnings: Vec::new(),
            };
            Ok((resource_metric, summary))
        }
        .await;

        client.logout().await;
        inner
    }
    .await;

    let duration_in_ms = ((deps.now)() - started_at).num_milliseconds().max(0) as u64;
    match result {
        Ok((resource_metric, summary)) => StorageArrayCollectionReport {
            storage_array_connection_id: job.storage_array_connection_id.clone(),
            settings_version: job.settings_version,
            collected_at: started_at.to_rfc3339_opts(SecondsFormat::Millis, true),
            status: "Succeeded".to_string(),
            error_code: None,
            error_message: None,
            presented_certificate: None,
            summary: Some(summary),
            resource_metrics: Some(vec![resource_metric]),
            duration_in_ms,
        },
        Err(err) => {
            let classified = err.classify(normalized.as_ref(), &job.address, &job.username);
            StorageArrayCollectionReport {
                storage_array_connection_id: job.storage_array_connection_id.clone(),
                settings_version: job.settings_version,
                collected_at: started_at.to_rfc3339_opts(SecondsFormat::Millis, true),
                status: "Failed".to_string(),
                error_code: Some(classified.code),
                error_message: Some(classified.message),
                presented_certificate: classified.presented_certificate.map(|c| *c),
                summary: None,
                resource_metrics: None,
                duration_in_ms,
            }
        }
    }
}

/// Executes an HPE 3PAR / Primera / Alletra 9000 WSAPI connection test (`HpeWsapiPoller.test`).
pub async fn test_hpe_wsapi(
    job: &StorageArrayConnectionTestJob,
    deps: &StorageArrayPollerDeps,
) -> StorageArrayConnectionTestReport {
    let started_at = (deps.now)();
    let started_ms = started_at.timestamp_millis();
    let budget = deps.test_timeout.unwrap_or(DEFAULT_TEST_TIMEOUT);
    let normalized = normalize_storage_array_address(&job.address, HPE_WSAPI_ADDRESS_SHAPE).ok();

    let result: Result<StorageArrayCollectionSummary, WsapiError> = async {
        let (address, mut client, version) = connect_wsapi(
            &job.address,
            &job.username,
            &job.password,
            job.trusted_certificate_fingerprint.as_deref(),
            deps,
        )
        .await?;

        let inner = async {
            let system = read_system_required(&client, &address, &job.username).await?;
            let mut array_warnings = Vec::new();
            let mut counts = BTreeMap::new();

            if let Some(raw) = read_optional("CPGs", &mut array_warnings, || {
                client.get_members("/api/v1/cpgs")
            })
            .await
            {
                counts.insert(KIND_CPG.to_string(), raw.iter().filter_map(read_cpg).count());
            }
            if let Some(raw) = read_optional("volumes", &mut array_warnings, || {
                client.get_members("/api/v1/volumes")
            })
            .await
            {
                let empty = HashMap::new();
                counts.insert(
                    RESOURCE_KIND_VOLUME.to_string(),
                    raw.iter()
                        .take(MAX_VOLUMES)
                        .filter_map(|v| read_volume(v, &empty))
                        .count(),
                );
            }
            if let Some(raw) = read_optional("hosts", &mut array_warnings, || {
                client.get_members("/api/v1/hosts")
            })
            .await
            {
                counts.insert(RESOURCE_KIND_HOST.to_string(), raw.len());
            }
            if let Some(raw) = read_optional("ports", &mut array_warnings, || {
                client.get_members("/api/v1/ports")
            })
            .await
            {
                counts.insert(RESOURCE_KIND_NETWORK_INTERFACE.to_string(), raw.len());
            }

            let mut perf_warnings = Vec::new();
            let vlun_perf = read_optional(
                "System Reporter VLUN statistics",
                &mut perf_warnings,
                || client.get_vlun_statistics(),
            )
            .await
            .is_some();
            let is_perf = if vlun_perf
                || read_optional(
                    "System Reporter CPU statistics",
                    &mut perf_warnings,
                    || client.get_object("/api/v1/systemreporter/attime/cpustatistics/hires", true),
                )
                .await
                .is_some()
            {
                true
            } else {
                array_warnings.push(
                    "System Reporter performance endpoints were unavailable; inventory and capacity will still be collected."
                        .to_string(),
                );
                false
            };

            check_budget(started_ms, budget, deps)?;
            Ok(StorageArrayCollectionSummary {
                server_product_name: Some(SERVER_PRODUCT_NAME.to_string()),
                server_version: Some(version.version.clone()),
                api_version: Some(version.version),
                arrays: vec![StorageArrayCollectionArraySummary {
                    id: system.identifier,
                    model: system.model,
                    os_version: system.system_version,
                    is_local: true,
                    is_collected: true,
                    is_performance_collected: Some(Some(is_perf)),
                    is_realtime_collected: None,
                    realtime_objects: None,
                    counts,
                    warnings: array_warnings,
                }],
                resource_count: None,
                datapoint_count: None,
                warnings: Vec::new(),
            })
        }
        .await;

        client.logout().await;
        inner
    }
    .await;

    let duration_in_ms = ((deps.now)() - started_at).num_milliseconds().max(0) as u64;
    match result {
        Ok(summary) => StorageArrayConnectionTestReport {
            storage_array_connection_test_id: job.storage_array_connection_test_id.clone(),
            status: "Succeeded".to_string(),
            error_code: None,
            error_message: None,
            presented_certificate: None,
            summary: Some(summary),
            duration_in_ms,
        },
        Err(err) => {
            let classified = err.classify(normalized.as_ref(), &job.address, &job.username);
            StorageArrayConnectionTestReport {
                storage_array_connection_test_id: job.storage_array_connection_test_id.clone(),
                status: "Failed".to_string(),
                error_code: Some(classified.code),
                error_message: Some(classified.message),
                presented_certificate: classified.presented_certificate.map(|c| *c),
                summary: None,
                duration_in_ms,
            }
        }
    }
}
