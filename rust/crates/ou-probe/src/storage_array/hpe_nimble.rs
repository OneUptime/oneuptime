//! HPE Alletra 6000 / 5000 & HPE Nimble Storage collector via Nimble OS REST API v1
//! (`HpeNimbleClient.ts`, `HpeNimbleReading.ts`, `HpeNimbleOtlpBuilder.ts`, `HpeNimblePoller.ts`
//! at `9d77202ce4e`).

use crate::storage_array::otlp::StorageArrayOtlpResource;
use crate::storage_array::transport::{
    classify_transport_error, ClassifiedStorageArrayError, StorageArrayErrorContext,
    StorageArrayHttpRequest, StorageArrayHttpResponse, StorageArrayPollerDeps,
    StorageArrayTransport, StorageArrayTransportError,
};
use crate::storage_array::types::{
    encode_uri_component, json_to_bool, json_to_f64, json_to_text, normalize_storage_array_address,
    storage_array_user_agent, StorageArrayAddress, StorageArrayAddressShape,
    StorageArrayCollectionArraySummary, StorageArrayCollectionErrorCode, StorageArrayCollectionJob,
    StorageArrayCollectionReport, StorageArrayCollectionSummary, StorageArrayConnectionTestJob,
    StorageArrayConnectionTestReport, RESOURCE_KIND_CONTROLLER, RESOURCE_KIND_DRIVE,
    RESOURCE_KIND_HARDWARE, RESOURCE_KIND_HOST, RESOURCE_KIND_NETWORK_INTERFACE,
    RESOURCE_KIND_VOLUME, STORAGE_SYSTEM_HPE_NIMBLE,
};
use chrono::SecondsFormat;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;
use std::time::Duration;

const HPE_NIMBLE_BASE: &str = "/v1";
const HPE_NIMBLE_AUTH_HEADER: &str = "X-Auth-Token";
const HPE_NIMBLE_SCOPE_NAME: &str = "oneuptime.probe.hpe.nimble";
const HPE_NIMBLE_ID_ATTR: &str = "hpe.nimble.group_id";

const SERVER_PRODUCT_NAME: &str = "HPE Nimble OS REST API";
const SERVER_SHORT_NAME: &str = "HPE Nimble";

const KIND_POOL: &str = "NimblePool";
const KIND_PARTNER: &str = "ReplicationPartner";

const DEFAULT_PAGE_SIZE: usize = 500;
const MAX_PAGES: usize = 20;
const MAX_VOLUMES: usize = 10_000;
const MAX_ALARMS: usize = 500;
const DEFAULT_COLLECTION_TIMEOUT: Duration = Duration::from_secs(5 * 60);
const DEFAULT_TEST_TIMEOUT: Duration = Duration::from_secs(60);

const MIB_TO_BYTES: f64 = 1024.0 * 1024.0;
const MBPS_TO_BYTES_PER_SEC: f64 = 125_000.0;
const GBPS_TO_BYTES_PER_SEC: f64 = 125_000_000.0;
const MAX_VALID_RATIO: f64 = 10_000.0;

pub const HPE_NIMBLE_ADDRESS_SHAPE: StorageArrayAddressShape = StorageArrayAddressShape {
    default_port: 5392,
    accepted_paths: &["/", "/v1"],
};

type JsonObj = Map<String, Value>;

#[derive(Debug)]
enum NimbleError {
    Http {
        status: u16,
        path: String,
        server_message: String,
    },
    NotRestApi(String),
    Transport(StorageArrayTransportError),
    Collection(ClassifiedStorageArrayError),
}

impl NimbleError {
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
            .unwrap_or(HPE_NIMBLE_ADDRESS_SHAPE.default_port);
        match self {
            Self::Collection(err) => err,
            Self::Http {
                status,
                path,
                server_message,
            } => {
                let clean = path.split('?').next().unwrap_or(&path);
                let msg = if server_message.is_empty() {
                    format!("HPE Nimble OS REST API answered {clean} with HTTP {status}")
                } else {
                    format!(
                        "HPE Nimble OS REST API answered {clean} with HTTP {status}: {server_message}"
                    )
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

struct HpeNimbleClient {
    transport: Arc<dyn StorageArrayTransport>,
    user_agent: String,
    session_token: Option<String>,
    token_id: Option<String>,
}

impl HpeNimbleClient {
    fn new(transport: Arc<dyn StorageArrayTransport>, scope_version: &str) -> Self {
        Self {
            transport,
            user_agent: storage_array_user_agent(scope_version),
            session_token: None,
            token_id: None,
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
            if let Some(ref tok) = self.session_token {
                h.insert(HPE_NIMBLE_AUTH_HEADER.to_string(), tok.clone());
            }
        }
        h
    }

    fn parse(path: &str, resp: StorageArrayHttpResponse) -> Result<Value, NimbleError> {
        let body = resp.body;
        if !(200..=299).contains(&resp.status) {
            let mut server_message = String::new();
            if let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(&body) {
                if let Some(first) = obj
                    .get("messages")
                    .and_then(Value::as_array)
                    .and_then(|a| a.first())
                    .and_then(Value::as_object)
                {
                    if let Some(t) = json_to_text(first.get("text")) {
                        server_message = t;
                    }
                }
                if server_message.is_empty() {
                    server_message = json_to_text(obj.get("message"))
                        .or_else(|| json_to_text(obj.get("error")))
                        .unwrap_or_default();
                }
            }
            return Err(NimbleError::Http {
                status: resp.status,
                path: path.to_string(),
                server_message: server_message.chars().take(300).collect(),
            });
        }
        if body.trim().is_empty() {
            return Ok(Value::Null);
        }
        serde_json::from_str(&body).map_err(|_| {
            let clean = path.split('?').next().unwrap_or(path);
            NimbleError::NotRestApi(format!(
                "{clean} did not answer as HPE Nimble OS REST API: response was not JSON"
            ))
        })
    }

    async fn request(
        &self,
        method: &str,
        path: &str,
        body: Option<String>,
        include_session: bool,
    ) -> Result<Value, NimbleError> {
        let resp = self
            .transport
            .send(StorageArrayHttpRequest {
                method: method.to_string(),
                path: path.to_string(),
                headers: self.headers(body.is_some(), include_session),
                body,
            })
            .await
            .map_err(NimbleError::Transport)?;
        Self::parse(path, resp)
    }

    async fn login(&mut self, username: &str, password: &str) -> Result<(), NimbleError> {
        let path = format!("{HPE_NIMBLE_BASE}/tokens");
        let payload = self
            .request(
                "POST",
                &path,
                Some(
                    json!({
                        "data": {
                            "username": username,
                            "password": password,
                            "app_name": "OneUptime",
                        }
                    })
                    .to_string(),
                ),
                false,
            )
            .await?;
        let Some(data) = payload.get("data").and_then(Value::as_object) else {
            return Err(NimbleError::NotRestApi(format!(
                "{path} did not answer as HPE Nimble OS REST API: login response lacked a data envelope"
            )));
        };
        let Some(tok) = json_to_text(data.get("session_token")) else {
            return Err(NimbleError::NotRestApi(format!(
                "{path} did not answer as HPE Nimble OS REST API: login response lacked session_token"
            )));
        };
        self.session_token = Some(tok);
        self.token_id = json_to_text(data.get("id"));
        Ok(())
    }

    async fn logout(&mut self) {
        let tok = self.session_token.take();
        let id = self.token_id.take();
        if let (Some(tok), Some(id)) = (tok, id) {
            self.session_token = Some(tok);
            let path = format!("{HPE_NIMBLE_BASE}/tokens/{}", encode_uri_component(&id));
            let _ = self.request("DELETE", &path, None, true).await;
            self.session_token = None;
        }
    }

    async fn get_detail_list(&self, resource: &str) -> Result<Vec<JsonObj>, NimbleError> {
        let mut results = Vec::new();
        let mut start_row = 0usize;
        for _ in 0..MAX_PAGES {
            let path = format!(
                "{HPE_NIMBLE_BASE}/{resource}/detail?startRow={start_row}&pageSize={DEFAULT_PAGE_SIZE}"
            );
            let payload = self.request("GET", &path, None, true).await?;
            let Some(obj) = payload.as_object() else {
                return Err(NimbleError::NotRestApi(format!(
                    "{path} did not answer as HPE Nimble OS REST API: response was not an object"
                )));
            };
            let Some(arr) = obj.get("data").and_then(Value::as_array) else {
                return Err(NimbleError::NotRestApi(format!(
                    "{path} did not answer as HPE Nimble OS REST API: response lacked a data array"
                )));
            };
            let items: Vec<JsonObj> = arr.iter().filter_map(Value::as_object).cloned().collect();
            let count = items.len();
            results.extend(items);
            if count == 0 {
                break;
            }
            start_row += count;
            if let Some(total) = json_to_f64(obj.get("totalRows")) {
                if (start_row as f64) >= total {
                    break;
                }
            } else if count < DEFAULT_PAGE_SIZE {
                break;
            }
        }
        Ok(results)
    }
}

// ---------------- Pure parsers ----------------

#[derive(Debug, Clone)]
struct NimbleIdentity {
    identifier: String,
    group_id: Option<String>,
    serial_number: Option<String>,
    name: String,
    model: Option<String>,
    os_version: Option<String>,
    array_count: usize,
}

#[derive(Debug, Clone)]
struct NimbleCapacity {
    total_bytes: Option<f64>,
    used_bytes: Option<f64>,
    free_bytes: Option<f64>,
    snapshot_used_bytes: Option<f64>,
    used_percent: Option<f64>,
    data_reduction_ratio: Option<f64>,
    compression_ratio: Option<f64>,
    dedupe_ratio: Option<f64>,
}

#[derive(Debug, Clone)]
struct NimblePool {
    name: String,
    status: String,
    all_flash: Option<bool>,
    dedupe_enabled: Option<bool>,
    total_bytes: Option<f64>,
    used_bytes: Option<f64>,
    used_percent: Option<f64>,
    volume_count: f64,
}

#[derive(Debug, Clone)]
struct NimbleVolume {
    name: String,
    serial_number: Option<String>,
    pool: Option<String>,
    status: String,
    provisioning_type: String,
    perf_policy: Option<String>,
    capacity_bytes: Option<f64>,
    used_bytes: Option<f64>,
    snapshot_used_bytes: Option<f64>,
    data_reduction_ratio: Option<f64>,
    read_latency_usec: Option<f64>,
    write_latency_usec: Option<f64>,
    read_iops: Option<f64>,
    write_iops: Option<f64>,
    read_bytes_per_sec: Option<f64>,
    write_bytes_per_sec: Option<f64>,
    mapped_initiator_groups: Vec<String>,
}

#[derive(Debug, Clone)]
struct NimbleArrayPerf {
    read_latency_usec: Option<f64>,
    write_latency_usec: Option<f64>,
    read_iops: f64,
    write_iops: f64,
    read_bytes_per_sec: f64,
    write_bytes_per_sec: f64,
}

#[derive(Debug, Clone)]
struct NimbleHost {
    name: String,
    protocol: Option<String>,
    initiator_count: f64,
    volume_count: f64,
    status: &'static str,
}

#[derive(Debug, Clone)]
struct NimbleController {
    name: String,
    array_name: Option<String>,
    status: String,
    status_detail: String,
    model: Option<String>,
    os_version: Option<String>,
    temperature_celsius: Option<f64>,
    is_unhealthy: bool,
}

#[derive(Debug, Clone)]
struct NimbleDisk {
    name: String,
    array_name: Option<String>,
    status: String,
    status_detail: Option<String>,
    disk_type: Option<String>,
    capacity_bytes: Option<f64>,
    model: Option<String>,
    firmware: Option<String>,
    position: Option<String>,
    temperature_celsius: Option<f64>,
    is_unhealthy: bool,
}

#[derive(Debug, Clone)]
struct NimbleShelf {
    name: String,
    array_name: Option<String>,
    status: String,
    status_detail: Option<String>,
    model: Option<String>,
    position: Option<String>,
    temperature_celsius: Option<f64>,
    is_unhealthy: bool,
}

#[derive(Debug, Clone)]
struct NimblePort {
    name: String,
    array_name: Option<String>,
    status: String,
    protocol: &'static str,
    port_type: Option<String>,
    in_use: bool,
    speed_bytes_per_sec: Option<f64>,
    is_offline: bool,
}

#[derive(Debug, Clone)]
struct NimblePartner {
    name: String,
    target: Option<String>,
    partner_type: Option<String>,
    status: &'static str,
    status_detail: Option<String>,
    paused: bool,
    is_unhealthy: bool,
}

#[derive(Debug, Clone)]
struct NimbleAlarm {
    id: String,
    severity: &'static str,
    category: Option<String>,
    object_name: Option<String>,
    description: String,
}

struct NimbleReading {
    identity: NimbleIdentity,
    capacity: NimbleCapacity,
    pools: Vec<NimblePool>,
    volumes: Vec<NimbleVolume>,
    hosts: Vec<NimbleHost>,
    controllers: Vec<NimbleController>,
    disks: Vec<NimbleDisk>,
    shelves: Vec<NimbleShelf>,
    ports: Vec<NimblePort>,
    partners: Vec<NimblePartner>,
    alarms: Vec<NimbleAlarm>,
    array_perf: Option<NimbleArrayPerf>,
    listed_endpoints: Vec<&'static str>,
}

fn non_neg(val: Option<&Value>) -> Option<f64> {
    json_to_f64(val).filter(|n| *n >= 0.0)
}

fn valid_ratio(val: Option<&Value>) -> Option<f64> {
    json_to_f64(val)
        .filter(|n| *n > 0.0 && *n <= MAX_VALID_RATIO)
        .map(|n| (n * 100.0).round() / 100.0)
}

fn valid_temp(val: Option<&Value>) -> Option<f64> {
    json_to_f64(val).filter(|n| *n > 0.0 && *n <= 150.0)
}

pub(crate) fn sanitize_storage_identifier(candidates: &[Option<&str>]) -> Option<String> {
    for cand in candidates.iter().flatten() {
        let mut collapsed = String::new();
        let mut prev_dash = false;
        for ch in cand.trim().chars() {
            if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-') {
                collapsed.push(ch);
                prev_dash = false;
            } else if !prev_dash {
                collapsed.push('-');
                prev_dash = true;
            }
        }
        let trimmed: String = collapsed
            .trim_start_matches(|c: char| !c.is_ascii_alphanumeric())
            .chars()
            .take(64)
            .collect();
        if let Some(first) = trimmed.chars().next() {
            if first.is_ascii_alphanumeric()
                && trimmed
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
            {
                return Some(trimmed);
            }
        }
    }
    None
}

fn parse_nimble_os_version(raw: Option<String>) -> Option<String> {
    let s = raw?;
    let mut parts = Vec::new();
    let mut current = String::new();
    for ch in s.chars() {
        if ch.is_ascii_digit() {
            current.push(ch);
        } else if ch == '.' && !current.is_empty() && parts.len() < 3 {
            parts.push(std::mem::take(&mut current));
        } else {
            break;
        }
    }
    if !current.is_empty() && parts.len() < 4 {
        parts.push(current);
    }
    if parts.len() >= 2 {
        Some(parts.join("."))
    } else {
        Some(s)
    }
}

fn read_group_and_capacity(
    groups: &[JsonObj],
    arrays: &[JsonObj],
) -> Option<(NimbleIdentity, NimbleCapacity)> {
    let group = groups.first();
    let leader = arrays
        .iter()
        .find(|a| json_to_text(a.get("role")).is_some_and(|r| r.eq_ignore_ascii_case("leader")))
        .or_else(|| arrays.first());
    if group.is_none() && leader.is_none() {
        return None;
    }

    let group_id = group.and_then(|g| json_to_text(g.get("id")));
    let serial_number = leader
        .and_then(|l| json_to_text(l.get("serial")))
        .or_else(|| group.and_then(|g| json_to_text(g.get("serial"))));
    let raw_name = group
        .and_then(|g| json_to_text(g.get("name")))
        .or_else(|| leader.and_then(|l| json_to_text(l.get("name"))))
        .or_else(|| leader.and_then(|l| json_to_text(l.get("full_name"))));
    let identifier = sanitize_storage_identifier(&[
        serial_number.as_deref(),
        raw_name.as_deref(),
        group_id.as_deref(),
    ])?;

    let model = leader
        .and_then(|l| json_to_text(l.get("extended_model")))
        .or_else(|| leader.and_then(|l| json_to_text(l.get("model"))))
        .or_else(|| group.and_then(|g| json_to_text(g.get("model"))));
    let os_version = parse_nimble_os_version(
        group
            .and_then(|g| json_to_text(g.get("version_current")))
            .or_else(|| leader.and_then(|l| json_to_text(l.get("version")))),
    );

    let (mut sum_total, mut saw_total) = (0.0, false);
    let (mut sum_used, mut saw_used) = (0.0, false);
    let (mut sum_snap, mut saw_snap) = (0.0, false);
    let (mut sum_avail, mut saw_avail) = (0.0, false);

    for arr in arrays {
        if let Some(c) = non_neg(arr.get("usable_capacity_bytes")) {
            sum_total += c;
            saw_total = true;
        }
        let vol_u = non_neg(arr.get("vol_usage_bytes"));
        let snap_u = non_neg(arr.get("snap_usage_bytes"));
        if let Some(d) = non_neg(arr.get("usage")) {
            sum_used += d;
            saw_used = true;
        } else if vol_u.is_some() || snap_u.is_some() {
            sum_used += vol_u.unwrap_or(0.0) + snap_u.unwrap_or(0.0);
            saw_used = true;
        }
        if let Some(s) = snap_u {
            sum_snap += s;
            saw_snap = true;
        }
        if let Some(av) = non_neg(arr.get("available_bytes")) {
            sum_avail += av;
            saw_avail = true;
        }
    }

    let group_total = group.and_then(|g| non_neg(g.get("usable_capacity_bytes")));
    let group_vol_used = group.and_then(|g| {
        non_neg(g.get("compressed_vol_usage_bytes"))
            .or_else(|| non_neg(g.get("vol_usage_compressed_bytes")))
    });
    let group_snap_used = group.and_then(|g| {
        non_neg(g.get("compressed_snap_usage_bytes"))
            .or_else(|| non_neg(g.get("snap_usage_compressed_bytes")))
    });
    let group_used = if group_vol_used.is_some() || group_snap_used.is_some() {
        Some(group_vol_used.unwrap_or(0.0) + group_snap_used.unwrap_or(0.0))
    } else {
        group.and_then(|g| non_neg(g.get("usage")))
    };

    let total_bytes = group_total.or(saw_total.then_some(sum_total));
    let snapshot_used_bytes = group_snap_used.or(saw_snap.then_some(sum_snap));
    let used_bytes = group_used.or_else(|| {
        if saw_used {
            Some(sum_used)
        } else if let (Some(t), true) = (total_bytes, saw_avail) {
            Some((t - sum_avail).max(0.0))
        } else {
            None
        }
    });
    let free_bytes = match (total_bytes, used_bytes) {
        (Some(t), Some(u)) => Some((t - u).max(0.0)),
        _ if saw_avail => Some(sum_avail),
        _ => None,
    };
    let used_percent = match (total_bytes.filter(|t| *t > 0.0), used_bytes) {
        (Some(t), Some(u)) => Some(((u / t) * 10_000.0).round() / 100.0),
        _ => None,
    };

    let compression_ratio = group
        .and_then(|g| valid_ratio(g.get("compression_ratio")))
        .or_else(|| group.and_then(|g| valid_ratio(g.get("savings_compression"))))
        .or_else(|| leader.and_then(|l| valid_ratio(l.get("vol_compression"))));
    let dedupe_ratio = group
        .and_then(|g| valid_ratio(g.get("dedupe_ratio")))
        .or_else(|| group.and_then(|g| valid_ratio(g.get("savings_dedupe"))));
    let mut drr = group
        .and_then(|g| valid_ratio(g.get("data_reduction_ratio")))
        .or_else(|| group.and_then(|g| valid_ratio(g.get("savings_data_reduction"))));
    if drr.is_none() {
        let uv = group.and_then(|g| non_neg(g.get("vol_usage_uncompressed_bytes")));
        let us = group.and_then(|g| non_neg(g.get("snap_usage_uncompressed_bytes")));
        if (uv.is_some() || us.is_some()) && used_bytes.is_some_and(|u| u > 0.0) {
            let ratio = (uv.unwrap_or(0.0) + us.unwrap_or(0.0)) / used_bytes.unwrap_or(1.0);
            if ratio > 0.0 && ratio <= MAX_VALID_RATIO {
                drr = Some((ratio * 100.0).round() / 100.0);
            }
        } else if let (Some(c), Some(d)) = (compression_ratio, dedupe_ratio) {
            let prod = c * d;
            if prod > 0.0 && prod <= MAX_VALID_RATIO {
                drr = Some((prod * 100.0).round() / 100.0);
            }
        } else {
            drr = compression_ratio.or(dedupe_ratio);
        }
    }

    Some((
        NimbleIdentity {
            name: raw_name.unwrap_or_else(|| identifier.clone()),
            identifier,
            group_id,
            serial_number,
            model,
            os_version,
            array_count: arrays.len().max(1),
        },
        NimbleCapacity {
            total_bytes,
            used_bytes,
            free_bytes,
            snapshot_used_bytes,
            used_percent,
            data_reduction_ratio: drr,
            compression_ratio,
            dedupe_ratio,
        },
    ))
}

fn read_pool(raw: &JsonObj) -> Option<NimblePool> {
    let name = json_to_text(raw.get("name"))?;
    let total_bytes = non_neg(raw.get("capacity"));
    let free_bytes = non_neg(raw.get("free_space"));
    let used_bytes = non_neg(raw.get("usage")).or_else(|| match (total_bytes, free_bytes) {
        (Some(t), Some(f)) => Some((t - f).max(0.0)),
        _ => None,
    });
    let used_percent = match (total_bytes.filter(|t| *t > 0.0), used_bytes) {
        (Some(t), Some(u)) => Some(((u / t) * 10_000.0).round() / 100.0),
        _ => None,
    };
    let status = if json_to_bool(raw.get("usage_valid")) == Some(false) {
        "degraded"
    } else {
        "online"
    };
    Some(NimblePool {
        name,
        status: status.to_string(),
        all_flash: json_to_bool(raw.get("all_flash")),
        dedupe_enabled: json_to_bool(raw.get("dedupe_enabled")),
        total_bytes,
        used_bytes,
        used_percent,
        volume_count: non_neg(raw.get("vol_count")).unwrap_or(0.0).round(),
    })
}

fn read_volume(raw: &JsonObj) -> Option<NimbleVolume> {
    let name = json_to_text(raw.get("name"))?;
    let capacity_bytes = non_neg(raw.get("size")).map(|m| (m * MIB_TO_BYTES).round());
    let vol_used = non_neg(raw.get("vol_usage_compressed_bytes"));
    let snap_used = non_neg(raw.get("snap_usage_compressed_bytes"));
    let total_usage = non_neg(raw.get("total_usage_bytes")).or_else(|| {
        if vol_used.is_some() || snap_used.is_some() {
            Some(vol_used.unwrap_or(0.0) + snap_used.unwrap_or(0.0))
        } else {
            None
        }
    });
    let mut drr = valid_ratio(raw.get("data_reduction_ratio"))
        .or_else(|| valid_ratio(raw.get("compression_ratio")));
    if drr.is_none() {
        if let (Some(vu), Some(uncomp)) = (
            vol_used.filter(|v| *v > 0.0),
            non_neg(raw.get("vol_usage_uncompressed_bytes")).filter(|v| *v > 0.0),
        ) {
            let r = uncomp / vu;
            if r > 0.0 && r <= MAX_VALID_RATIO {
                drr = Some((r * 100.0).round() / 100.0);
            }
        }
    }
    let status = if let Some(vs) = json_to_text(raw.get("vol_state")) {
        vs.to_ascii_lowercase()
    } else if json_to_bool(raw.get("online")) == Some(false) {
        "offline".to_string()
    } else {
        "online".to_string()
    };
    let mut prov = vec![
        if json_to_bool(raw.get("thinly_provisioned")) == Some(false) {
            "Thick"
        } else {
            "Thin"
        },
    ];
    if json_to_bool(raw.get("dedupe_enabled")) == Some(true) {
        prov.push("Dedup");
    }
    let stats = raw.get("avg_stats_last_5mins").and_then(Value::as_object);
    let mut mapped = BTreeSet::new();
    for acl in raw
        .get("access_control_records")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if let Some(ig) = acl
            .as_object()
            .and_then(|a| json_to_text(a.get("initiator_group_name")))
        {
            mapped.insert(ig);
        }
    }
    Some(NimbleVolume {
        name,
        serial_number: json_to_text(raw.get("serial_number")),
        pool: json_to_text(raw.get("pool_name")),
        status,
        provisioning_type: prov.join(" · "),
        perf_policy: json_to_text(raw.get("perfpolicy_name")),
        capacity_bytes,
        used_bytes: total_usage,
        snapshot_used_bytes: snap_used,
        data_reduction_ratio: drr,
        read_latency_usec: stats.and_then(|s| non_neg(s.get("read_latency"))),
        write_latency_usec: stats.and_then(|s| non_neg(s.get("write_latency"))),
        read_iops: stats.and_then(|s| non_neg(s.get("read_iops"))),
        write_iops: stats.and_then(|s| non_neg(s.get("write_iops"))),
        read_bytes_per_sec: stats.and_then(|s| non_neg(s.get("read_throughput"))),
        write_bytes_per_sec: stats.and_then(|s| non_neg(s.get("write_throughput"))),
        mapped_initiator_groups: mapped.into_iter().collect(),
    })
}

fn aggregate_array_perf(volumes: &[NimbleVolume]) -> Option<NimbleArrayPerf> {
    let mut saw = false;
    let (mut r_iops, mut w_iops, mut r_bps, mut w_bps) = (0.0, 0.0, 0.0, 0.0);
    let (mut wr_lat, mut wr_w, mut ww_lat, mut ww_w) = (0.0, 0.0, 0.0, 0.0);
    let (mut ur_sum, mut ur_cnt, mut uw_sum, mut uw_cnt) = (0.0, 0usize, 0.0, 0usize);
    for v in volumes {
        if v.read_iops.is_none()
            && v.write_iops.is_none()
            && v.read_latency_usec.is_none()
            && v.write_latency_usec.is_none()
            && v.read_bytes_per_sec.is_none()
            && v.write_bytes_per_sec.is_none()
        {
            continue;
        }
        saw = true;
        let ri = v.read_iops.unwrap_or(0.0);
        let wi = v.write_iops.unwrap_or(0.0);
        r_iops += ri;
        w_iops += wi;
        r_bps += v.read_bytes_per_sec.unwrap_or(0.0);
        w_bps += v.write_bytes_per_sec.unwrap_or(0.0);
        if let Some(rl) = v.read_latency_usec {
            if ri > 0.0 {
                wr_lat += rl * ri;
                wr_w += ri;
            }
            ur_sum += rl;
            ur_cnt += 1;
        }
        if let Some(wl) = v.write_latency_usec {
            if wi > 0.0 {
                ww_lat += wl * wi;
                ww_w += wi;
            }
            uw_sum += wl;
            uw_cnt += 1;
        }
    }
    if !saw {
        return None;
    }
    let read_latency_usec = if wr_w > 0.0 {
        Some(((wr_lat / wr_w) * 100.0).round() / 100.0)
    } else if ur_cnt > 0 {
        Some(((ur_sum / ur_cnt as f64) * 100.0).round() / 100.0)
    } else {
        None
    };
    let write_latency_usec = if ww_w > 0.0 {
        Some(((ww_lat / ww_w) * 100.0).round() / 100.0)
    } else if uw_cnt > 0 {
        Some(((uw_sum / uw_cnt as f64) * 100.0).round() / 100.0)
    } else {
        None
    };
    Some(NimbleArrayPerf {
        read_latency_usec,
        write_latency_usec,
        read_iops: (r_iops * 100.0).round() / 100.0,
        write_iops: (w_iops * 100.0).round() / 100.0,
        read_bytes_per_sec: r_bps.round(),
        write_bytes_per_sec: w_bps.round(),
    })
}

fn read_host(raw: &JsonObj, vol_counts: &HashMap<String, usize>) -> Option<NimbleHost> {
    let name = json_to_text(raw.get("name"))?;
    let iscsi_cnt = raw
        .get("iscsi_initiators")
        .and_then(Value::as_array)
        .map(Vec::len)
        .unwrap_or(0);
    let fc_cnt = raw
        .get("fc_initiators")
        .and_then(Value::as_array)
        .map(Vec::len)
        .unwrap_or(0);
    let raw_proto = json_to_text(raw.get("access_protocol"))
        .unwrap_or_default()
        .to_ascii_lowercase();
    let protocol = match raw_proto.as_str() {
        "fc" => Some("FC".to_string()),
        "iscsi" => Some("iSCSI".to_string()),
        "" if fc_cnt > 0 => Some("FC".to_string()),
        "" if iscsi_cnt > 0 => Some("iSCSI".to_string()),
        "" => None,
        other => Some(other.to_ascii_uppercase()),
    };
    let volume_count = vol_counts.get(&name).copied().unwrap_or(0) as f64;
    Some(NimbleHost {
        name,
        protocol,
        initiator_count: (iscsi_cnt + fc_cnt) as f64,
        volume_count,
        status: "online",
    })
}

fn is_nimble_health_ok(value: Option<&str>) -> bool {
    let Some(v) = value else {
        return true;
    };
    matches!(
        v.trim().to_ascii_lowercase().as_str(),
        "ok" | "okay"
            | "normal"
            | "power_ok"
            | "power_okay"
            | "fan_ok"
            | "fan_okay"
            | "temp_ok"
            | "temperature_ok"
            | "temperature_okay"
            | "not_applicable"
            | "na"
    )
}

fn max_sensor_temp(val: Option<&Value>) -> Option<f64> {
    let mut peak: Option<f64> = None;
    for sensor in val.and_then(Value::as_array).into_iter().flatten() {
        let Some(obj) = sensor.as_object() else {
            continue;
        };
        let t = valid_temp(obj.get("current_value"))
            .or_else(|| valid_temp(obj.get("value")))
            .or_else(|| valid_temp(obj.get("temperature")));
        if let Some(temp) = t {
            peak = Some(peak.map_or(temp, |p| p.max(temp)));
        }
    }
    peak
}

fn has_fail_or_crit(s: &str) -> bool {
    let lower = s.to_ascii_lowercase();
    lower.contains("fail") || lower.contains("crit")
}

fn read_controller(raw: &JsonObj, multi_array: bool) -> Option<NimbleController> {
    let short_name =
        json_to_text(raw.get("name")).or_else(|| json_to_text(raw.get("ctrlr_side")))?;
    let array_name = json_to_text(raw.get("array_name"));
    let lower_short = short_name.to_ascii_lowercase();
    let has_prefix = lower_short == "controller"
        || (lower_short.starts_with("controller")
            && lower_short
                .as_bytes()
                .get("controller".len())
                .is_some_and(|b| !b.is_ascii_alphanumeric() && *b != b'_'));
    let base_name = if has_prefix {
        short_name
    } else {
        format!("Controller {short_name}")
    };
    let name = match (&array_name, multi_array) {
        (Some(an), true) => format!("{an} / {base_name}"),
        _ => base_name,
    };

    let raw_state = json_to_text(raw.get("state"))
        .unwrap_or_else(|| "active".to_string())
        .to_ascii_lowercase();
    let mut issues = Vec::new();
    for (field, prefix) in [
        ("power_status", "power"),
        ("fan_status", "fan"),
        ("temp_status", "temp"),
    ] {
        if let Some(v) = json_to_text(raw.get(field)) {
            if !is_nimble_health_ok(Some(&v)) {
                issues.push(format!("{prefix}: {v}"));
            }
        }
    }
    let nvdimm = json_to_text(raw.get("nvdimm_status"))
        .or_else(|| json_to_text(raw.get("nvdimm_battery_status")))
        .or_else(|| json_to_text(raw.get("battery_status")));
    if let Some(v) = nvdimm {
        if !is_nimble_health_ok(Some(&v)) {
            issues.push(format!("nvdimm: {v}"));
        }
    }

    let bad_state = !matches!(raw_state.as_str(), "active" | "standby" | "online");
    let is_unhealthy = bad_state || !issues.is_empty();
    let status = if matches!(raw_state.as_str(), "none" | "offline" | "failed") {
        "offline".to_string()
    } else if issues.iter().any(|i| has_fail_or_crit(i)) {
        "failed".to_string()
    } else if is_unhealthy {
        if raw_state == "solo" {
            "solo".to_string()
        } else {
            "degraded".to_string()
        }
    } else {
        raw_state.clone()
    };

    let mut chars = raw_state.chars();
    let state_label = match chars.next() {
        Some(first) => format!("{}{}", first.to_ascii_uppercase(), chars.as_str()),
        None => String::new(),
    };
    let status_detail = if issues.is_empty() {
        state_label
    } else {
        format!("{state_label} · {}", issues.join(", "))
    };

    Some(NimbleController {
        name,
        array_name,
        status,
        status_detail,
        model: json_to_text(raw.get("model")),
        os_version: parse_nimble_os_version(json_to_text(raw.get("version"))),
        temperature_celsius: max_sensor_temp(raw.get("temperature_sensors")),
        is_unhealthy,
    })
}

fn read_disk(raw: &JsonObj, multi_array: bool) -> Option<NimbleDisk> {
    let slot = json_to_text(raw.get("slot"));
    let serial = json_to_text(raw.get("serial"));
    let id_text = json_to_text(raw.get("id"));
    let array_name = json_to_text(raw.get("array_name"));
    let shelf_loc = json_to_text(raw.get("shelf_location"));
    let base_label = match (&slot, &shelf_loc) {
        (Some(sl), Some(loc)) => format!("{loc} Slot {sl}"),
        (Some(sl), None) => format!("Slot {sl}"),
        (None, _) => serial.or(id_text)?,
    };
    let name = match (&array_name, multi_array) {
        (Some(an), true) => format!("{an} / {base_label}"),
        _ => base_label,
    };
    let raw_state = json_to_text(raw.get("state"))
        .unwrap_or_else(|| "in use".to_string())
        .to_ascii_lowercase();
    let raid_state = json_to_text(raw.get("raid_state"))
        .unwrap_or_else(|| "okay".to_string())
        .to_ascii_lowercase();
    let is_crit = |s: &str| matches!(s, "failed" | "t_fail" | "removed" | "absent" | "faulty");
    let is_warn = |s: &str| matches!(s, "foreign" | "degraded" | "resynchronizing" | "rebuilding");
    let (status, is_unhealthy) = if is_crit(&raw_state)
        || is_crit(&raid_state)
        || is_warn(&raw_state)
        || is_warn(&raid_state)
    {
        let st = if raw_state == "in use" || raw_state == "valid" {
            raid_state.clone()
        } else {
            raw_state.clone()
        };
        (st, true)
    } else {
        let st = if raw_state == "valid" || raw_state == "in use" {
            "online".to_string()
        } else {
            raw_state.clone()
        };
        (st, false)
    };
    let is_dfc = json_to_bool(raw.get("is_dfc")) == Some(true);
    let disk_type = json_to_text(raw.get("type")).map(|t| {
        if is_dfc {
            format!("{} Cache", t.to_ascii_uppercase())
        } else {
            t.to_ascii_uppercase()
        }
    });
    let status_detail =
        (!raid_state.is_empty() && raid_state != "n/a").then(|| format!("RAID: {raid_state}"));
    let position = match (shelf_loc, slot) {
        (Some(loc), Some(sl)) => Some(format!("{loc} Slot {sl}")),
        (Some(loc), None) => Some(loc),
        (None, Some(sl)) => Some(format!("Slot {sl}")),
        (None, None) => None,
    };
    Some(NimbleDisk {
        name,
        array_name,
        status,
        status_detail,
        disk_type,
        capacity_bytes: non_neg(raw.get("size")),
        model: json_to_text(raw.get("model")),
        firmware: json_to_text(raw.get("firmware_version")),
        position,
        temperature_celsius: valid_temp(raw.get("temperature")),
        is_unhealthy,
    })
}

fn read_shelf(raw: &JsonObj, multi_array: bool) -> Option<NimbleShelf> {
    let base_name = json_to_text(raw.get("shelf_serial"))
        .map(|s| format!("Shelf {s}"))
        .or_else(|| json_to_text(raw.get("id")).map(|id| format!("Shelf {id}")))?;
    let array_name = json_to_text(raw.get("array_name"));
    let chassis_type = json_to_text(raw.get("chassis_type"));
    let name = match (&array_name, multi_array) {
        (Some(an), true) => format!("{an} / {base_name}"),
        _ => base_name,
    };
    let mut issues = Vec::new();
    if let Some(v) = json_to_text(raw.get("status")) {
        if !is_nimble_health_ok(Some(&v)) {
            issues.push(v);
        }
    }
    for (field, label) in [
        ("psu_overall_status", "PSU"),
        ("fan_overall_status", "Fan"),
        ("temp_overall_status", "Temp"),
    ] {
        if let Some(v) = json_to_text(raw.get(field)) {
            if !is_nimble_health_ok(Some(&v)) {
                issues.push(format!("{label}: {v}"));
            }
        }
    }
    let mut peak_temp: Option<f64> = None;
    for ctrl in raw
        .get("ctrlrs")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if let Some(t) = ctrl
            .as_object()
            .and_then(|c| max_sensor_temp(c.get("ctrlr_sensors")))
        {
            peak_temp = Some(peak_temp.map_or(t, |p| p.max(t)));
        }
    }
    let is_unhealthy = !issues.is_empty();
    let status = if is_unhealthy {
        if issues.iter().any(|i| has_fail_or_crit(i)) {
            "failed".to_string()
        } else {
            "degraded".to_string()
        }
    } else {
        "online".to_string()
    };
    let status_detail = if !issues.is_empty() {
        Some(issues.join(", "))
    } else {
        chassis_type.clone()
    };
    Some(NimbleShelf {
        name,
        array_name,
        status,
        status_detail,
        model: json_to_text(raw.get("model_ext")).or_else(|| json_to_text(raw.get("model"))),
        position: chassis_type,
        temperature_celsius: peak_temp,
        is_unhealthy,
    })
}

fn parse_link_speed(val: Option<&Value>) -> Option<f64> {
    if let Some(n) = json_to_f64(val).filter(|v| *v > 0.0) {
        return Some(if n >= 1000.0 {
            (n * MBPS_TO_BYTES_PER_SEC).round()
        } else {
            (n * GBPS_TO_BYTES_PER_SEC).round()
        });
    }
    let text = json_to_text(val)?;
    let lower = text.to_ascii_lowercase();
    let mut digits = String::new();
    let mut rest = "";
    for (idx, ch) in lower.char_indices() {
        if ch.is_ascii_digit() {
            digits.push(ch);
        } else if !digits.is_empty() {
            rest = lower[idx..].trim_start();
            break;
        }
    }
    let num: f64 = digits.parse().ok()?;
    if rest.starts_with('m') {
        Some((num * MBPS_TO_BYTES_PER_SEC).round())
    } else if rest.starts_with('g') {
        Some((num * GBPS_TO_BYTES_PER_SEC).round())
    } else {
        None
    }
}

fn read_network_interface(raw: &JsonObj, multi_array: bool) -> Option<NimblePort> {
    let nic_name = json_to_text(raw.get("name"))?;
    let present = json_to_bool(raw.get("is_present")).or_else(|| json_to_bool(raw.get("present")));
    if present == Some(false) {
        return None;
    }
    let array_name = json_to_text(raw.get("array_name"));
    let ctrl_name = json_to_text(raw.get("controller_name"));
    let base_name = match ctrl_name {
        Some(c) => format!("{c}:{nic_name}"),
        None => nic_name,
    };
    let name = match (&array_name, multi_array) {
        (Some(an), true) => format!("{an} / {base_name}"),
        _ => base_name,
    };
    let has_ip = raw
        .get("ip_list")
        .and_then(Value::as_array)
        .is_some_and(|a| !a.is_empty());
    let nic_type = json_to_text(raw.get("nic_type"));
    let in_use = has_ip
        || nic_type
            .as_deref()
            .is_some_and(|t| t.eq_ignore_ascii_case("mgmt"));
    let raw_link = json_to_text(raw.get("link_status"))
        .unwrap_or_default()
        .to_ascii_lowercase();
    let is_up = matches!(raw_link.as_str(), "link_status_up" | "up" | "online");
    let is_down = matches!(raw_link.as_str(), "link_status_down" | "down" | "offline");
    let status = if is_up {
        "up"
    } else if is_down {
        if in_use {
            "down"
        } else {
            "unused"
        }
    } else if in_use {
        "unknown"
    } else {
        "unused"
    };
    Some(NimblePort {
        name,
        array_name,
        status: status.to_string(),
        protocol: "Ethernet",
        port_type: nic_type,
        in_use,
        speed_bytes_per_sec: parse_link_speed(
            raw.get("link_speed").or_else(|| raw.get("max_link_speed")),
        ),
        is_offline: in_use && is_down,
    })
}

fn read_fc_port(raw: &JsonObj, multi_array: bool) -> Option<NimblePort> {
    let port_name = json_to_text(raw.get("name")).or_else(|| json_to_text(raw.get("id")))?;
    let array_name = json_to_text(raw.get("array_name"));
    let ctrl_name = json_to_text(raw.get("controller_name"));
    let base_name = match ctrl_name {
        Some(c) => format!("{c}:{port_name}"),
        None => port_name,
    };
    let name = match (&array_name, multi_array) {
        (Some(an), true) => format!("{an} / {base_name}"),
        _ => base_name,
    };
    let link_info = raw.get("link_info").and_then(Value::as_object);
    let op = link_info
        .and_then(|l| json_to_text(l.get("operational_status")))
        .unwrap_or_default()
        .to_ascii_lowercase();
    let online = json_to_bool(raw.get("online"));
    let is_up = op.contains("operational") && !op.contains("non");
    let is_down = op.contains("link_down")
        || op.contains("offline")
        || op.contains("down")
        || op.contains("fault");
    let in_use = online == Some(true) || is_up;
    let status = if is_up {
        "up"
    } else if online == Some(false) {
        "unused"
    } else if is_down {
        "down"
    } else {
        "unknown"
    };
    Some(NimblePort {
        name,
        array_name,
        status: status.to_string(),
        protocol: "FC",
        port_type: Some("Target".to_string()),
        in_use,
        speed_bytes_per_sec: link_info.and_then(|l| {
            parse_link_speed(l.get("link_speed").or_else(|| l.get("max_link_speed")))
        }),
        is_offline: in_use && is_down,
    })
}

fn read_partner(raw: &JsonObj) -> Option<NimblePartner> {
    let name = json_to_text(raw.get("name"))?;
    let is_alive = json_to_bool(raw.get("is_alive"));
    let paused = json_to_bool(raw.get("paused")) == Some(true);
    let err_detail = json_to_text(raw.get("last_sync_error"))
        .or_else(|| json_to_text(raw.get("last_keepalive_error")));
    let (status, is_unhealthy) = if is_alive == Some(false) {
        ("unreachable", true)
    } else if paused {
        ("paused", true)
    } else if err_detail.is_some() {
        ("sync_error", true)
    } else {
        ("reachable", false)
    };
    Some(NimblePartner {
        name,
        target: json_to_text(raw.get("hostname"))
            .or_else(|| json_to_text(raw.get("repl_hostname"))),
        partner_type: json_to_text(raw.get("partner_type")),
        status,
        status_detail: err_detail,
        paused,
        is_unhealthy,
    })
}

fn read_alarm(raw: &JsonObj) -> Option<NimbleAlarm> {
    let status = json_to_text(raw.get("status"))
        .unwrap_or_else(|| "open".to_string())
        .to_ascii_lowercase();
    if status != "open" {
        return None;
    }
    if json_to_f64(raw.get("ack_time")).is_some_and(|t| t > 0.0) {
        return None;
    }
    let sev = json_to_text(raw.get("severity"))
        .unwrap_or_default()
        .to_ascii_lowercase();
    let severity = match sev.as_str() {
        "critical" | "fatal" => "critical",
        "warning" | "minor" => "warning",
        _ => return None,
    };
    let id = json_to_text(raw.get("id"))
        .or_else(|| json_to_text(raw.get("curr_onset_event_id")))
        .unwrap_or_else(|| "unknown".to_string());
    let category = json_to_text(raw.get("category"));
    let object_name =
        json_to_text(raw.get("object_name")).or_else(|| json_to_text(raw.get("array")));
    let desc: String = json_to_text(raw.get("activity"))
        .or_else(|| json_to_text(raw.get("description")))
        .unwrap_or_else(|| match &category {
            Some(c) => format!("Nimble {c} alarm"),
            None => "Nimble alarm".to_string(),
        })
        .chars()
        .take(240)
        .collect();
    Some(NimbleAlarm {
        id,
        severity,
        category,
        object_name,
        description: desc,
    })
}

// ---------------- OTLP Builder ----------------

fn build_nimble_resource(
    r: &NimbleReading,
    time_ms: i64,
    scope_version: &str,
    include_volumes: bool,
    include_disks: bool,
) -> (Value, usize) {
    let mut res = StorageArrayOtlpResource::new(
        &[
            ("storage.array.name", &r.identity.name),
            ("storage.system", STORAGE_SYSTEM_HPE_NIMBLE),
            (HPE_NIMBLE_ID_ATTR, &r.identity.identifier),
        ],
        time_ms,
    );

    let array_count_str = r.identity.array_count.to_string();
    res.gauge(
        "hpenimble_array_info",
        Some(1.0),
        &[
            (
                "group_id",
                r.identity
                    .group_id
                    .as_deref()
                    .unwrap_or(&r.identity.identifier),
            ),
            (
                "serial_number",
                r.identity.serial_number.as_deref().unwrap_or(""),
            ),
            ("array_name", &r.identity.name),
            ("model", r.identity.model.as_deref().unwrap_or("")),
            ("os_version", r.identity.os_version.as_deref().unwrap_or("")),
            ("array_count", &array_count_str),
        ],
        None,
    );

    for &ep in &r.listed_endpoints {
        if (!include_volumes && ep == "volumes") || (!include_disks && ep == "disks") {
            continue;
        }
        res.gauge(
            "hpenimble_inventory_listed",
            Some(1.0),
            &[("scrape_endpoint", ep)],
            None,
        );
    }

    res.gauge(
        "hpenimble_array_capacity_total_bytes",
        r.capacity.total_bytes,
        &[],
        None,
    );
    res.gauge(
        "hpenimble_array_capacity_used_bytes",
        r.capacity.used_bytes,
        &[],
        None,
    );
    res.gauge(
        "hpenimble_array_capacity_free_bytes",
        r.capacity.free_bytes,
        &[],
        None,
    );
    res.gauge(
        "hpenimble_array_capacity_used_percent",
        r.capacity.used_percent,
        &[],
        None,
    );
    res.gauge(
        "hpenimble_array_snapshot_used_bytes",
        r.capacity.snapshot_used_bytes,
        &[],
        None,
    );
    res.gauge(
        "hpenimble_array_data_reduction_ratio",
        r.capacity.data_reduction_ratio,
        &[],
        None,
    );
    res.gauge(
        "hpenimble_array_compression_ratio",
        r.capacity.compression_ratio,
        &[],
        None,
    );
    res.gauge(
        "hpenimble_array_dedupe_ratio",
        r.capacity.dedupe_ratio,
        &[],
        None,
    );

    if let Some(perf) = &r.array_perf {
        res.gauge(
            "hpenimble_array_latency_usec",
            perf.read_latency_usec,
            &[("operation", "read")],
            None,
        );
        res.gauge(
            "hpenimble_array_latency_usec",
            perf.write_latency_usec,
            &[("operation", "write")],
            None,
        );
        res.gauge("hpenimble_array_read_iops", Some(perf.read_iops), &[], None);
        res.gauge(
            "hpenimble_array_write_iops",
            Some(perf.write_iops),
            &[],
            None,
        );
        res.gauge(
            "hpenimble_array_read_throughput_bytes",
            Some(perf.read_bytes_per_sec),
            &[],
            None,
        );
        res.gauge(
            "hpenimble_array_write_throughput_bytes",
            Some(perf.write_bytes_per_sec),
            &[],
            None,
        );
    }

    for alarm in &r.alarms {
        res.gauge(
            "hpenimble_alarm_open",
            Some(1.0),
            &[
                ("alarm_id", &alarm.id),
                ("severity", alarm.severity),
                ("category", alarm.category.as_deref().unwrap_or("")),
                ("object_name", alarm.object_name.as_deref().unwrap_or("")),
                ("description", &alarm.description),
            ],
            None,
        );
    }

    for p in &r.pools {
        let af = match p.all_flash {
            Some(true) => "true",
            Some(false) => "false",
            None => "",
        };
        let dd = match p.dedupe_enabled {
            Some(true) => "true",
            Some(false) => "false",
            None => "",
        };
        res.gauge(
            "hpenimble_pool_info",
            Some(1.0),
            &[
                ("pool", &p.name),
                ("status", &p.status),
                ("all_flash", af),
                ("dedupe_enabled", dd),
            ],
            None,
        );
        let lbl = [("pool", p.name.as_str())];
        res.gauge(
            "hpenimble_pool_capacity_total_bytes",
            p.total_bytes,
            &lbl,
            None,
        );
        res.gauge(
            "hpenimble_pool_capacity_used_bytes",
            p.used_bytes,
            &lbl,
            None,
        );
        res.gauge(
            "hpenimble_pool_capacity_used_percent",
            p.used_percent,
            &lbl,
            None,
        );
        res.gauge("hpenimble_pool_volumes", Some(p.volume_count), &lbl, None);
    }

    if include_volumes {
        for v in &r.volumes {
            res.gauge(
                "hpenimble_volume_info",
                Some(1.0),
                &[
                    ("volume", &v.name),
                    ("pool", v.pool.as_deref().unwrap_or("")),
                    ("status", &v.status),
                    ("provisioning_type", &v.provisioning_type),
                    ("serial_number", v.serial_number.as_deref().unwrap_or("")),
                    ("perf_policy", v.perf_policy.as_deref().unwrap_or("")),
                ],
                None,
            );
            let lbl = [("volume", v.name.as_str())];
            res.gauge(
                "hpenimble_volume_capacity_bytes",
                v.capacity_bytes,
                &lbl,
                None,
            );
            res.gauge("hpenimble_volume_used_bytes", v.used_bytes, &lbl, None);
            res.gauge(
                "hpenimble_volume_snapshot_used_bytes",
                v.snapshot_used_bytes,
                &lbl,
                None,
            );
            res.gauge(
                "hpenimble_volume_data_reduction_ratio",
                v.data_reduction_ratio,
                &lbl,
                None,
            );
            res.gauge(
                "hpenimble_volume_read_latency_usec",
                v.read_latency_usec,
                &lbl,
                None,
            );
            res.gauge(
                "hpenimble_volume_write_latency_usec",
                v.write_latency_usec,
                &lbl,
                None,
            );
            res.gauge("hpenimble_volume_read_iops", v.read_iops, &lbl, None);
            res.gauge("hpenimble_volume_write_iops", v.write_iops, &lbl, None);
            res.gauge(
                "hpenimble_volume_read_throughput_bytes",
                v.read_bytes_per_sec,
                &lbl,
                None,
            );
            res.gauge(
                "hpenimble_volume_write_throughput_bytes",
                v.write_bytes_per_sec,
                &lbl,
                None,
            );
        }
    }

    for h in &r.hosts {
        res.gauge(
            "hpenimble_host_info",
            Some(1.0),
            &[
                ("host", &h.name),
                ("protocol", h.protocol.as_deref().unwrap_or("")),
                ("status", h.status),
            ],
            None,
        );
        let lbl = [("host", h.name.as_str())];
        res.gauge(
            "hpenimble_host_initiators",
            Some(h.initiator_count),
            &lbl,
            None,
        );
        res.gauge("hpenimble_host_volumes", Some(h.volume_count), &lbl, None);
    }

    for c in &r.controllers {
        res.gauge(
            "hpenimble_controller_info",
            Some(1.0),
            &[
                ("component", &c.name),
                ("array_name", c.array_name.as_deref().unwrap_or("")),
                ("status", &c.status),
                ("status_detail", &c.status_detail),
                ("model", c.model.as_deref().unwrap_or("")),
                ("os_version", c.os_version.as_deref().unwrap_or("")),
            ],
            None,
        );
        if c.is_unhealthy {
            res.gauge(
                "hpenimble_controller_unhealthy",
                Some(1.0),
                &[
                    ("component", &c.name),
                    ("array_name", c.array_name.as_deref().unwrap_or("")),
                    ("status", &c.status),
                    ("status_detail", &c.status_detail),
                ],
                None,
            );
        }
        res.gauge(
            "hpenimble_controller_temperature_celsius",
            c.temperature_celsius,
            &[
                ("component", &c.name),
                ("array_name", c.array_name.as_deref().unwrap_or("")),
            ],
            None,
        );
    }

    if include_disks {
        for d in &r.disks {
            res.gauge(
                "hpenimble_disk_info",
                Some(1.0),
                &[
                    ("component", &d.name),
                    ("array_name", d.array_name.as_deref().unwrap_or("")),
                    ("status", &d.status),
                    ("status_detail", d.status_detail.as_deref().unwrap_or("")),
                    ("disk_type", d.disk_type.as_deref().unwrap_or("")),
                    ("model", d.model.as_deref().unwrap_or("")),
                    ("firmware", d.firmware.as_deref().unwrap_or("")),
                    ("position", d.position.as_deref().unwrap_or("")),
                ],
                None,
            );
            if d.is_unhealthy {
                res.gauge(
                    "hpenimble_disk_unhealthy",
                    Some(1.0),
                    &[
                        ("component", &d.name),
                        ("array_name", d.array_name.as_deref().unwrap_or("")),
                        ("status", &d.status),
                        ("status_detail", d.status_detail.as_deref().unwrap_or("")),
                    ],
                    None,
                );
            }
            let lbl = [("component", d.name.as_str())];
            res.gauge(
                "hpenimble_disk_capacity_bytes",
                d.capacity_bytes,
                &lbl,
                None,
            );
            res.gauge(
                "hpenimble_disk_temperature_celsius",
                d.temperature_celsius,
                &lbl,
                None,
            );
        }
    }

    for s in &r.shelves {
        res.gauge(
            "hpenimble_shelf_info",
            Some(1.0),
            &[
                ("component", &s.name),
                ("array_name", s.array_name.as_deref().unwrap_or("")),
                ("status", &s.status),
                ("status_detail", s.status_detail.as_deref().unwrap_or("")),
                ("model", s.model.as_deref().unwrap_or("")),
                ("position", s.position.as_deref().unwrap_or("")),
            ],
            None,
        );
        if s.is_unhealthy {
            res.gauge(
                "hpenimble_shelf_unhealthy",
                Some(1.0),
                &[
                    ("component", &s.name),
                    ("array_name", s.array_name.as_deref().unwrap_or("")),
                    ("status", &s.status),
                    ("status_detail", s.status_detail.as_deref().unwrap_or("")),
                ],
                None,
            );
        }
        res.gauge(
            "hpenimble_shelf_temperature_celsius",
            s.temperature_celsius,
            &[("component", &s.name)],
            None,
        );
    }

    for p in &r.ports {
        let in_use = if p.in_use { "true" } else { "false" };
        res.gauge(
            "hpenimble_port_info",
            Some(1.0),
            &[
                ("component", &p.name),
                ("array_name", p.array_name.as_deref().unwrap_or("")),
                ("status", &p.status),
                ("protocol", p.protocol),
                ("port_type", p.port_type.as_deref().unwrap_or("")),
                ("in_use", in_use),
            ],
            None,
        );
        if p.is_offline {
            res.gauge(
                "hpenimble_port_offline",
                Some(1.0),
                &[
                    ("component", &p.name),
                    ("array_name", p.array_name.as_deref().unwrap_or("")),
                    ("status", &p.status),
                    ("protocol", p.protocol),
                ],
                None,
            );
        }
        res.gauge(
            "hpenimble_port_speed_bytes",
            p.speed_bytes_per_sec,
            &[("component", &p.name)],
            None,
        );
    }

    for rp in &r.partners {
        let paused = if rp.paused { "true" } else { "false" };
        res.gauge(
            "hpenimble_partner_info",
            Some(1.0),
            &[
                ("partner", &rp.name),
                ("status", rp.status),
                ("status_detail", rp.status_detail.as_deref().unwrap_or("")),
                ("target", rp.target.as_deref().unwrap_or("")),
                ("partner_type", rp.partner_type.as_deref().unwrap_or("")),
                ("paused", paused),
            ],
            None,
        );
        if rp.is_unhealthy {
            res.gauge(
                "hpenimble_partner_unhealthy",
                Some(1.0),
                &[
                    ("partner", &rp.name),
                    ("status", rp.status),
                    ("target", rp.target.as_deref().unwrap_or("")),
                    ("status_detail", rp.status_detail.as_deref().unwrap_or("")),
                ],
                None,
            );
        }
    }

    let dp = res.datapoint_count();
    (
        res.build_with_scope(HPE_NIMBLE_SCOPE_NAME, scope_version),
        dp,
    )
}

fn build_nimble_otlp(
    reading: &NimbleReading,
    time_ms: i64,
    scope_version: &str,
    max_payload_bytes: usize,
) -> (Value, usize, Vec<&'static str>) {
    let (full, dp) = build_nimble_resource(reading, time_ms, scope_version, true, true);
    if serde_json::to_vec(&full)
        .map(|v| v.len())
        .unwrap_or(usize::MAX)
        <= max_payload_bytes
    {
        return (full, dp, Vec::new());
    }
    let (no_vols, dp) = build_nimble_resource(reading, time_ms, scope_version, false, true);
    if serde_json::to_vec(&no_vols)
        .map(|v| v.len())
        .unwrap_or(usize::MAX)
        <= max_payload_bytes
    {
        return (no_vols, dp, vec!["volumes"]);
    }
    let (trimmed, dp) = build_nimble_resource(reading, time_ms, scope_version, false, false);
    (trimmed, dp, vec!["volumes", "disks"])
}

// ---------------- Poller execution ----------------

async fn connect_nimble(
    address_raw: &str,
    username: &str,
    password: &str,
    trusted_fingerprint: Option<&str>,
    deps: &StorageArrayPollerDeps,
) -> Result<(StorageArrayAddress, HpeNimbleClient), NimbleError> {
    let address =
        normalize_storage_array_address(address_raw, HPE_NIMBLE_ADDRESS_SHAPE).map_err(|msg| {
            NimbleError::Collection(ClassifiedStorageArrayError::new(
                StorageArrayCollectionErrorCode::InvalidAddress,
                msg,
            ))
        })?;
    let pinned = (deps.resolve)(address.host.clone(), address.port)
        .await
        .map_err(NimbleError::Transport)?;
    let transport = (deps.create_transport)(
        &address,
        pinned,
        trusted_fingerprint.map(ToString::to_string),
    );
    let mut client = HpeNimbleClient::new(transport, &deps.scope_version);
    if let Err(err) = client.login(username, password).await {
        client.logout().await;
        if err.is_status(&[401]) {
            return Err(NimbleError::Collection(ClassifiedStorageArrayError::new(
                StorageArrayCollectionErrorCode::InvalidLogin,
                format!(
                    "HPE Nimble OS REST API at {}:{} refused login for user \"{username}\".",
                    address.host, address.port
                ),
            )));
        }
        if err.is_status(&[403]) {
            return Err(NimbleError::Collection(ClassifiedStorageArrayError::new(
                StorageArrayCollectionErrorCode::MissingRole,
                format!(
                    "User \"{username}\" does not have permission to log in to the Nimble OS REST API at {}:{}.",
                    address.host, address.port
                ),
            )));
        }
        if matches!(err, NimbleError::NotRestApi(_)) || err.is_status(&[404, 405]) {
            return Err(NimbleError::Collection(ClassifiedStorageArrayError::new(
                StorageArrayCollectionErrorCode::NotManagementServer,
                format!(
                    "{}:{} did not answer as HPE Nimble OS REST API (/v1/tokens): {}",
                    address.host,
                    address.port,
                    err.describe()
                ),
            )));
        }
        return Err(err);
    }
    Ok((address, client))
}

async fn read_group_required(
    client: &HpeNimbleClient,
    address: &StorageArrayAddress,
    username: &str,
) -> Result<(NimbleIdentity, NimbleCapacity), NimbleError> {
    let groups = match client.get_detail_list("groups").await {
        Ok(g) => g,
        Err(err) if err.is_status(&[403]) => {
            return Err(NimbleError::Collection(ClassifiedStorageArrayError::new(
                StorageArrayCollectionErrorCode::MissingRole,
                format!(
                    "User \"{username}\" may not read /v1/groups/detail on {}:{}. Assign the guest or operator role.",
                    address.host, address.port
                ),
            )));
        }
        Err(err) if matches!(err, NimbleError::NotRestApi(_)) || err.is_status(&[404]) => {
            return Err(NimbleError::Collection(ClassifiedStorageArrayError::new(
                StorageArrayCollectionErrorCode::NotManagementServer,
                format!(
                    "{}:{} did not serve /v1/groups/detail: {}",
                    address.host,
                    address.port,
                    err.describe()
                ),
            )));
        }
        Err(err) => return Err(err),
    };

    let arrays = match client.get_detail_list("arrays").await {
        Ok(a) => a,
        Err(err) if err.is_status(&[403]) => {
            return Err(NimbleError::Collection(ClassifiedStorageArrayError::new(
                StorageArrayCollectionErrorCode::MissingRole,
                format!(
                    "User \"{username}\" may not read /v1/arrays/detail on {}:{}. Assign the guest or operator role.",
                    address.host, address.port
                ),
            )));
        }
        Err(err) => return Err(err),
    };

    if groups.is_empty() && arrays.is_empty() {
        return Err(NimbleError::Collection(ClassifiedStorageArrayError::new(
            StorageArrayCollectionErrorCode::NoArrays,
            format!(
                "GET /v1/arrays/detail at {}:{} returned no arrays.",
                address.host, address.port
            ),
        )));
    }

    read_group_and_capacity(&groups, &arrays).ok_or_else(|| {
        NimbleError::Collection(ClassifiedStorageArrayError::new(
            StorageArrayCollectionErrorCode::NoArrays,
            format!(
                "Nimble OS REST API at {}:{} returned no valid array serial or group ID.",
                address.host, address.port
            ),
        ))
    })
}

async fn read_optional_list(
    client: &HpeNimbleClient,
    resource: &str,
    label: &str,
    warnings: &mut Vec<String>,
    ignore_not_found: bool,
) -> Option<Vec<JsonObj>> {
    match client.get_detail_list(resource).await {
        Ok(list) => Some(list),
        Err(err) if err.is_status(&[403]) => {
            warnings.push(format!(
                "Could not read {label}: account lacks permission (HTTP 403)."
            ));
            None
        }
        Err(NimbleError::Http { status, .. }) if status == 404 || status == 501 => {
            if !ignore_not_found {
                warnings.push(format!(
                    "{label} is not exposed by this Nimble OS release (HTTP {status})."
                ));
            }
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
) -> Result<(), NimbleError> {
    let elapsed = ((deps.now)().timestamp_millis() - started_ms).max(0) as u64;
    if elapsed > budget.as_millis() as u64 {
        return Err(NimbleError::Collection(ClassifiedStorageArrayError::new(
            StorageArrayCollectionErrorCode::TimedOut,
            format!(
                "Reading the HPE Nimble array took longer than {} seconds.",
                budget.as_secs()
            ),
        )));
    }
    Ok(())
}

/// Executes an HPE Nimble / Alletra 6000 collection (`HpeNimblePoller.collect`).
pub async fn collect_hpe_nimble(
    job: &StorageArrayCollectionJob,
    deps: &StorageArrayPollerDeps,
) -> StorageArrayCollectionReport {
    let started_at = (deps.now)();
    let started_ms = started_at.timestamp_millis();
    let budget = deps
        .collection_timeout
        .unwrap_or(DEFAULT_COLLECTION_TIMEOUT);
    let normalized = normalize_storage_array_address(&job.address, HPE_NIMBLE_ADDRESS_SHAPE).ok();

    let result: Result<(Value, StorageArrayCollectionSummary), NimbleError> = async {
        let (address, mut client) = connect_nimble(
            &job.address,
            &job.username,
            &job.password,
            job.trusted_certificate_fingerprint.as_deref(),
            deps,
        )
        .await?;

        let inner = async {
            let (identity, capacity) =
                read_group_required(&client, &address, &job.username).await?;
            check_budget(started_ms, budget, deps)?;

            let mut array_warnings = Vec::new();
            let mut listed_endpoints: Vec<&'static str> = Vec::new();
            let multi_array = identity.array_count > 1;

            let pools = if let Some(raw) =
                read_optional_list(&client, "pools", "pools", &mut array_warnings, false).await
            {
                listed_endpoints.push("pools");
                raw.iter().filter_map(read_pool).collect::<Vec<_>>()
            } else {
                Vec::new()
            };

            let volumes = if let Some(raw) =
                read_optional_list(&client, "volumes", "volumes", &mut array_warnings, false).await
            {
                listed_endpoints.push("volumes");
                raw.iter()
                    .filter_map(read_volume)
                    .take(MAX_VOLUMES)
                    .collect::<Vec<_>>()
            } else {
                Vec::new()
            };

            let array_perf = aggregate_array_perf(&volumes);
            let mut vol_counts_by_ig: HashMap<String, usize> = HashMap::new();
            for v in &volumes {
                for ig in &v.mapped_initiator_groups {
                    *vol_counts_by_ig.entry(ig.clone()).or_insert(0) += 1;
                }
            }
            check_budget(started_ms, budget, deps)?;

            let hosts = if let Some(raw) = read_optional_list(
                &client,
                "initiator_groups",
                "initiator groups",
                &mut array_warnings,
                false,
            )
            .await
            {
                listed_endpoints.push("hosts");
                raw.iter()
                    .filter_map(|r| read_host(r, &vol_counts_by_ig))
                    .collect::<Vec<_>>()
            } else {
                Vec::new()
            };

            let controllers = if let Some(raw) = read_optional_list(
                &client,
                "controllers",
                "controllers",
                &mut array_warnings,
                false,
            )
            .await
            {
                listed_endpoints.push("controllers");
                raw.iter()
                    .filter_map(|r| read_controller(r, multi_array))
                    .collect::<Vec<_>>()
            } else {
                Vec::new()
            };

            let disks = if let Some(raw) = read_optional_list(
                &client,
                "disks",
                "physical disks",
                &mut array_warnings,
                false,
            )
            .await
            {
                listed_endpoints.push("disks");
                raw.iter()
                    .filter_map(|r| read_disk(r, multi_array))
                    .collect::<Vec<_>>()
            } else {
                Vec::new()
            };

            let shelves = if let Some(raw) = read_optional_list(
                &client,
                "shelves",
                "drive shelves",
                &mut array_warnings,
                false,
            )
            .await
            {
                listed_endpoints.push("shelves");
                raw.iter()
                    .filter_map(|r| read_shelf(r, multi_array))
                    .collect::<Vec<_>>()
            } else {
                Vec::new()
            };
            check_budget(started_ms, budget, deps)?;

            let mut ports = Vec::new();
            let raw_nics = read_optional_list(
                &client,
                "network_interfaces",
                "network interfaces",
                &mut array_warnings,
                false,
            )
            .await;
            let raw_fc = read_optional_list(
                &client,
                "fibre_channel_ports",
                "Fibre Channel ports",
                &mut array_warnings,
                true,
            )
            .await;
            if raw_nics.is_some() || raw_fc.is_some() {
                if let Some(nics) = raw_nics {
                    ports.extend(
                        nics.iter()
                            .filter_map(|r| read_network_interface(r, multi_array)),
                    );
                }
                if let Some(fcs) = raw_fc {
                    ports.extend(fcs.iter().filter_map(|r| read_fc_port(r, multi_array)));
                }
                listed_endpoints.push("ports");
            }

            let partners = if let Some(raw) = read_optional_list(
                &client,
                "replication_partners",
                "replication partners",
                &mut array_warnings,
                false,
            )
            .await
            {
                listed_endpoints.push("replication_partners");
                raw.iter().filter_map(read_partner).collect::<Vec<_>>()
            } else {
                Vec::new()
            };

            let alarms = if let Some(raw) =
                read_optional_list(&client, "alarms", "alarms", &mut array_warnings, false).await
            {
                listed_endpoints.push("array");
                raw.iter()
                    .filter_map(read_alarm)
                    .take(MAX_ALARMS)
                    .collect::<Vec<_>>()
            } else {
                Vec::new()
            };
            check_budget(started_ms, budget, deps)?;

            let mut counts = BTreeMap::new();
            counts.insert(KIND_POOL.to_string(), pools.len());
            counts.insert(RESOURCE_KIND_VOLUME.to_string(), volumes.len());
            counts.insert(RESOURCE_KIND_HOST.to_string(), hosts.len());
            counts.insert(RESOURCE_KIND_CONTROLLER.to_string(), controllers.len());
            counts.insert(RESOURCE_KIND_DRIVE.to_string(), disks.len());
            counts.insert(RESOURCE_KIND_HARDWARE.to_string(), shelves.len());
            counts.insert(RESOURCE_KIND_NETWORK_INTERFACE.to_string(), ports.len());
            counts.insert(KIND_PARTNER.to_string(), partners.len());

            let has_perf = array_perf.is_some();
            let reading = NimbleReading {
                identity,
                capacity,
                pools,
                volumes,
                hosts,
                controllers,
                disks,
                shelves,
                ports,
                partners,
                alarms,
                array_perf,
                listed_endpoints,
            };

            let (resource_metric, datapoint_count, dropped) = build_nimble_otlp(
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
                return Err(NimbleError::Collection(ClassifiedStorageArrayError::new(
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
                server_version: Some(
                    reading
                        .identity
                        .os_version
                        .clone()
                        .unwrap_or_else(|| "v1".to_string()),
                ),
                api_version: Some("v1".to_string()),
                arrays: vec![StorageArrayCollectionArraySummary {
                    id: reading.identity.identifier,
                    model: reading.identity.model,
                    os_version: reading.identity.os_version,
                    is_local: true,
                    is_collected: true,
                    is_performance_collected: Some(Some(has_perf)),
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

/// Executes an HPE Nimble / Alletra 6000 connection test (`HpeNimblePoller.test`).
pub async fn test_hpe_nimble(
    job: &StorageArrayConnectionTestJob,
    deps: &StorageArrayPollerDeps,
) -> StorageArrayConnectionTestReport {
    let started_at = (deps.now)();
    let started_ms = started_at.timestamp_millis();
    let budget = deps.test_timeout.unwrap_or(DEFAULT_TEST_TIMEOUT);
    let normalized = normalize_storage_array_address(&job.address, HPE_NIMBLE_ADDRESS_SHAPE).ok();

    let result: Result<StorageArrayCollectionSummary, NimbleError> = async {
        let (address, mut client) = connect_nimble(
            &job.address,
            &job.username,
            &job.password,
            job.trusted_certificate_fingerprint.as_deref(),
            deps,
        )
        .await?;

        let inner = async {
            let (identity, _) = read_group_required(&client, &address, &job.username).await?;
            check_budget(started_ms, budget, deps)?;
            let mut array_warnings = Vec::new();
            let mut counts = BTreeMap::new();
            if let Some(raw) =
                read_optional_list(&client, "pools", "pools", &mut array_warnings, false).await
            {
                counts.insert(KIND_POOL.to_string(), raw.len());
            }
            let mut is_perf: Option<bool> = None;
            if let Some(raw) =
                read_optional_list(&client, "volumes", "volumes", &mut array_warnings, false).await
            {
                let vols: Vec<NimbleVolume> = raw.iter().filter_map(read_volume).collect();
                counts.insert(RESOURCE_KIND_VOLUME.to_string(), vols.len());
                is_perf = Some(aggregate_array_perf(&vols).is_some());
            }
            Ok(StorageArrayCollectionSummary {
                server_product_name: Some(SERVER_PRODUCT_NAME.to_string()),
                server_version: Some(
                    identity
                        .os_version
                        .clone()
                        .unwrap_or_else(|| "v1".to_string()),
                ),
                api_version: Some("v1".to_string()),
                arrays: vec![StorageArrayCollectionArraySummary {
                    id: identity.identifier,
                    model: identity.model,
                    os_version: identity.os_version,
                    is_local: true,
                    is_collected: true,
                    is_performance_collected: Some(is_perf),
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
