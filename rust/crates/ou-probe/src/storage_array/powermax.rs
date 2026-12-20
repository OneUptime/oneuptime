//! Dell PowerMax collector via Unisphere for PowerMax REST API
//! (`UnisphereClient.ts`, `PowerMaxReading.ts`, `PowerMaxOtlpBuilder.ts`, `PowerMaxPoller.ts`
//! at `9d77202ce4e`).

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
    StorageArrayConnectionTestReport, RESOURCE_KIND_NETWORK_INTERFACE, RESOURCE_KIND_VOLUME,
};
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use chrono::{DateTime, SecondsFormat, Utc};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::Duration;

const UNISPHERE_REST_BASE: &str = "/univmax/restapi";
const UNISPHERE_ENHANCED_BASE: &str = "/univmax/rest/v1";
const UNISPHERE_APPLICATION_TYPE: &str = "OneUptime";
const SERVER_PRODUCT_NAME: &str = "Unisphere for PowerMax";
const SERVER_SHORT_NAME: &str = "Unisphere";

pub const POWERMAX_ADDRESS_SHAPE: StorageArrayAddressShape = StorageArrayAddressShape {
    default_port: 8443,
    accepted_paths: &["/", "/univmax", "/univmax/restapi", "/univmax/rest"],
};

const MIN_UNISPHERE_API_VERSION: u32 = 101;
const UNISPHERE_API_VERSION_WITH_HARDWARE: u32 = 103;
const MAX_STORAGE_GROUPS_PER_ARRAY: usize = 5_000;
const MAX_VOLUMES_PER_ARRAY: usize = 10_000;
const MAX_NEW_ALERT_DETAILS_PER_ARRAY: usize = 200;
const MAX_REALTIME_STORAGE_GROUPS: usize = 100;
const ENHANCED_PAGE_SIZE: usize = 1_000;
const MAX_CACHED_ALERTS: usize = 5_000;
const DEFAULT_COLLECTION_TIMEOUT: Duration = Duration::from_secs(8 * 60);
const DEFAULT_TEST_TIMEOUT: Duration = Duration::from_secs(90);

const TB: f64 = 1024.0 * 1024.0 * 1024.0 * 1024.0;
const GB: f64 = 1024.0 * 1024.0 * 1024.0;
const MB: f64 = 1024.0 * 1024.0;
const USEC_PER_MS: f64 = 1000.0;

const KIND_STORAGE_GROUP: &str = "StorageGroup";
const KIND_SRP: &str = "StorageResourcePool";
const KIND_DIRECTOR: &str = "Director";
const KIND_SRDF_GROUP: &str = "SrdfGroup";

const SYMMETRIX_ID_ATTR: &str = "dell.powermax.symmetrix_id";
const POWERMAX_METRIC_PREFIX: &str = "powermax_";

const EP_ARRAY: &str = "array";
const EP_STORAGE_GROUPS: &str = "storage_groups";
const EP_VOLUMES: &str = "volumes";
const EP_SRPS: &str = "srps";
const EP_DIRECTORS: &str = "directors";
const EP_PORTS: &str = "ports";
const EP_SRDF_GROUPS: &str = "srdf_groups";

const ALERT_SEVERITIES: [&str; 4] = ["FATAL", "CRITICAL", "WARNING", "MINOR"];

const PERFORMANCE_CATEGORIES: [&str; 11] = [
    "Array",
    "StorageGroup",
    "SRP",
    "FEDirector",
    "FEPort",
    "BEDirector",
    "BEPort",
    "RDFDirector",
    "RDFPort",
    "RDFA",
    "RDFS",
];

const SG_SELECT: &[&str] = &[
    "id",
    "type",
    "srp",
    "service_level",
    "num_of_volumes",
    "cap_gb",
    "effective_used_capacity_gb",
    "data_reduction_ratio_to_one",
    "num_of_rdf_infos",
];
const SG_MINIMAL_SELECT: &[&str] = &["id", "num_of_volumes", "cap_gb"];
const SG_RDF_SELECT: &[&str] = &[
    "id",
    "rdf_infos.states",
    "rdf_infos.modes",
    "rdf_infos.local_rdf_group",
];
const VOLUME_SELECT: &[&str] = &[
    "id",
    "identifier",
    "type",
    "status",
    "emulation",
    "cap_gb",
    "effective_used_capacity_gb",
    "storage_groups",
];
const VOLUME_MINIMAL_SELECT: &[&str] = &["id", "cap_gb"];
const VOLUME_FILTER: &[&str] = &["num_of_storage_groups gt 0"];
const DIRECTOR_SELECT: &[&str] = &[
    "id",
    "type",
    "status",
    "director_number",
    "engine_number",
    "slot_number",
];
const PORT_SELECT: &[&str] = &[
    "id",
    "port_number",
    "director",
    "type",
    "protocol",
    "port_status",
    "max_speed",
    "negotiated_speed",
    "rx_power_level_mw",
    "tx_power_level_mw",
    "iscsi_endpoint",
    "nvmetcp_endpoint",
    "num_of_port_groups",
    "num_of_masking_views",
];
const SRDF_SELECT: &[&str] = &[
    "id",
    "label",
    "type",
    "modes",
    "offline",
    "async",
    "metro",
    "cap_gb",
    "num_of_volumes",
    "remote_rdf_group",
    "witness_degraded",
    "rdfa_properties",
    "ports",
];
const REALTIME_SG_METRICS: &[&str] = &[
    "HostIOs",
    "HostMBs",
    "ResponseTime",
    "ReadResponseTime",
    "WriteResponseTime",
    "HostReads",
    "HostWrites",
];
const REALTIME_SG_FALLBACK_METRICS: &[&str] = &[
    "HostIOs",
    "HostMBs",
    "ReadResponseTime",
    "WriteResponseTime",
];
const VOLUME_METRICS: &[&str] = &[
    "IoRate",
    "HostMBs",
    "ResponseTime",
    "ReadResponseTime",
    "WriteResponseTime",
];

type JsonObj = Map<String, Value>;

/// Bounded FIFO alert detail cache shared across PowerMax polls (`alertCache`).
#[derive(Debug, Default)]
pub struct PowerMaxAlertCache {
    inner: Mutex<AlertCacheState>,
}

#[derive(Debug, Default)]
struct AlertCacheState {
    entries: HashMap<String, JsonObj>,
    order: VecDeque<String>,
}

impl PowerMaxAlertCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn get(&self, key: &str) -> Option<JsonObj> {
        self.inner.lock().entries.get(key).cloned()
    }

    pub fn insert(&self, key: String, alert: JsonObj) {
        let mut guard = self.inner.lock();
        if guard.entries.contains_key(&key) {
            guard.order.retain(|k| k != &key);
        }
        guard.entries.insert(key.clone(), alert);
        guard.order.push_back(key);
        while guard.entries.len() > MAX_CACHED_ALERTS {
            if let Some(oldest) = guard.order.pop_front() {
                guard.entries.remove(&oldest);
            } else {
                break;
            }
        }
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.inner.lock().entries.len()
    }

    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.inner.lock().entries.is_empty()
    }
}

#[derive(Debug)]
enum UnisphereError {
    Http {
        status: u16,
        path: String,
        server_message: String,
    },
    NotRestApi(String),
    Transport(StorageArrayTransportError),
    Collection(ClassifiedStorageArrayError),
}

impl UnisphereError {
    fn is_status(&self, statuses: &[u16]) -> bool {
        matches!(self, Self::Http { status, .. } if statuses.contains(status))
    }

    fn is_fatal(&self) -> bool {
        match self {
            Self::Http { status, .. } => *status == 401,
            Self::NotRestApi(_) => false,
            Self::Transport(_) | Self::Collection(_) => true,
        }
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
            .unwrap_or(POWERMAX_ADDRESS_SHAPE.default_port);
        let where_str = format!("{host}:{port}");
        match self {
            Self::Collection(err) => err,
            Self::Http {
                status,
                path,
                server_message,
            } => {
                if status == 401 {
                    ClassifiedStorageArrayError::new(
                        StorageArrayCollectionErrorCode::InvalidLogin,
                        format!(
                            "Unisphere at {where_str} refused the login for {username}: the user name or password is wrong, or the account is locked."
                        ),
                    )
                } else if status == 403 {
                    let clean_path = path.split('?').next().unwrap_or(&path);
                    ClassifiedStorageArrayError::new(
                        StorageArrayCollectionErrorCode::MissingRole,
                        format!(
                            "{username} may not read what Unisphere was asked ({clean_path}). Give the user the Monitor role (and PerfMonitor for performance)."
                        ),
                    )
                } else {
                    let detail = if server_message.is_empty() {
                        format!("HTTP {status}")
                    } else {
                        server_message
                    };
                    ClassifiedStorageArrayError::new(
                        StorageArrayCollectionErrorCode::ApiError,
                        format!("Unisphere at {where_str} answered with an error: {detail}"),
                    )
                }
            }
            Self::NotRestApi(msg) => ClassifiedStorageArrayError::new(
                StorageArrayCollectionErrorCode::NotManagementServer,
                format!("{msg} Enter the address and port you open Unisphere for PowerMax at."),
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
struct UnisphereVersion {
    version: String,
    api_version: String,
    supported_api_versions: Vec<String>,
}

#[derive(Debug, Clone)]
struct UnispherePage {
    items: Vec<JsonObj>,
    total: usize,
    is_truncated: bool,
}

#[derive(Debug, Clone)]
struct UnispherePerfInstance {
    id: String,
    metrics: HashMap<String, f64>,
    timestamp_ms: Option<i64>,
}

#[derive(Debug, Clone)]
struct UnisphereTimedPoint {
    timestamp_ms: i64,
    metrics: HashMap<String, f64>,
}

fn to_query_string(pairs: &[(&str, String)]) -> String {
    let mut parts = Vec::new();
    for (key, value) in pairs {
        if value.is_empty() {
            continue;
        }
        let encoded_val = encode_uri_component(value)
            .replace("%2C", ",")
            .replace("%3B", ";")
            .replace("%28", "(")
            .replace("%29", ")");
        parts.push(format!("{}={encoded_val}", encode_uri_component(key)));
    }
    if parts.is_empty() {
        String::new()
    } else {
        format!("?{}", parts.join("&"))
    }
}

fn is_api_version_digits(s: &str) -> bool {
    (2..=3).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit())
}

pub fn read_api_version_number(value: &str) -> Option<u32> {
    let text = value.trim();
    if text.is_empty() {
        return None;
    }
    if is_api_version_digits(text) {
        return text.parse::<u32>().ok();
    }
    let stripped = if text.as_bytes().first().is_some_and(u8::is_ascii_alphabetic) {
        &text[1..]
    } else {
        text
    };
    let mut parts = stripped.split('.');
    let major = parts.next()?;
    let minor = parts.next()?;
    if major.is_empty()
        || minor.is_empty()
        || !major.bytes().all(|b| b.is_ascii_digit())
        || !minor.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    format!("{major}{minor}").parse::<u32>().ok()
}

struct UnisphereClient {
    transport: Arc<dyn StorageArrayTransport>,
    authorization: String,
    user_agent: String,
    api_version: String,
}

impl UnisphereClient {
    fn new(
        transport: Arc<dyn StorageArrayTransport>,
        username: &str,
        password: &str,
        scope_version: &str,
    ) -> Self {
        let auth = format!(
            "Basic {}",
            STANDARD.encode(format!("{username}:{password}").as_bytes())
        );
        Self {
            transport,
            authorization: auth,
            user_agent: storage_array_user_agent(scope_version),
            api_version: "101".to_string(),
        }
    }

    fn set_api_version(&mut self, ver: u32) {
        self.api_version = ver.to_string();
    }

    fn api_version_num(&self) -> u32 {
        self.api_version.parse::<u32>().unwrap_or(0)
    }

    fn headers(&self, has_body: bool) -> BTreeMap<String, String> {
        let mut h = BTreeMap::new();
        h.insert("Authorization".to_string(), self.authorization.clone());
        h.insert("Accept".to_string(), "application/json".to_string());
        h.insert("User-Agent".to_string(), self.user_agent.clone());
        h.insert(
            "Application-Type".to_string(),
            UNISPHERE_APPLICATION_TYPE.to_string(),
        );
        if has_body {
            h.insert("Content-Type".to_string(), "application/json".to_string());
        }
        h
    }

    fn parse(path: &str, resp: StorageArrayHttpResponse) -> Result<Value, UnisphereError> {
        let body = resp.body;
        if !(200..=299).contains(&resp.status) {
            let mut server_message = String::new();
            if let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(&body) {
                if let Some(msg) = json_to_text(obj.get("message")) {
                    server_message = msg;
                }
            }
            return Err(UnisphereError::Http {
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
            UnisphereError::NotRestApi(format!(
                "{clean} did not answer as Unisphere's REST API: its answer is not JSON."
            ))
        })
    }

    async fn get(&self, path: &str) -> Result<Value, UnisphereError> {
        let resp = self
            .transport
            .send(StorageArrayHttpRequest {
                method: "GET".to_string(),
                path: path.to_string(),
                headers: self.headers(false),
                body: None,
            })
            .await
            .map_err(UnisphereError::Transport)?;
        Self::parse(path, resp)
    }

    async fn post(&self, path: &str, body: &Value) -> Result<Value, UnisphereError> {
        let resp = self
            .transport
            .send(StorageArrayHttpRequest {
                method: "POST".to_string(),
                path: path.to_string(),
                headers: self.headers(true),
                body: Some(body.to_string()),
            })
            .await
            .map_err(UnisphereError::Transport)?;
        Self::parse(path, resp)
    }

    fn classic(&self, suffix: &str) -> String {
        format!("{UNISPHERE_REST_BASE}/{}{suffix}", self.api_version)
    }

    fn as_obj(val: Value) -> JsonObj {
        match val {
            Value::Object(map) => map,
            _ => Map::new(),
        }
    }

    fn text_list(val: Option<&Value>) -> Vec<String> {
        val.and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| json_to_text(Some(v)))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
    }

    async fn get_version(&self) -> Result<UnisphereVersion, UnisphereError> {
        let path = format!("{UNISPHERE_REST_BASE}/version");
        let val = self.get(&path).await?;
        let obj = match val {
            Value::Object(m) => m,
            _ => {
                return Err(UnisphereError::NotRestApi(format!(
                    "{path} did not answer as Unisphere's REST API: it names no version."
                )));
            }
        };
        let Some(version) = json_to_text(obj.get("version")) else {
            return Err(UnisphereError::NotRestApi(format!(
                "{path} did not answer as Unisphere's REST API: it names no version."
            )));
        };
        let api_version = json_to_text(obj.get("api_version")).unwrap_or_else(|| {
            read_api_version_number(&version)
                .map(|n| n.to_string())
                .unwrap_or_default()
        });
        let supported: Vec<String> = Self::text_list(obj.get("supported_api_versions"))
            .into_iter()
            .filter(|s| is_api_version_digits(s))
            .collect();
        let supported_api_versions = if supported.is_empty() {
            vec![api_version.clone()]
        } else {
            supported
        };
        Ok(UnisphereVersion {
            version,
            api_version,
            supported_api_versions,
        })
    }

    async fn list_array_ids(&self) -> Result<Vec<String>, UnisphereError> {
        let obj = Self::as_obj(self.get(&self.classic("/system/symmetrix")).await?);
        let list = obj.get("symmetrixId").or_else(|| obj.get("symmetrixIds"));
        Ok(Self::text_list(list))
    }

    async fn get_system_array(&self, sym_id: &str) -> Result<JsonObj, UnisphereError> {
        let path = self.classic(&format!(
            "/system/symmetrix/{}",
            encode_uri_component(sym_id)
        ));
        Ok(Self::as_obj(self.get(&path).await?))
    }

    async fn get_provisioning_array(&self, sym_id: &str) -> Result<JsonObj, UnisphereError> {
        let path = self.classic(&format!(
            "/sloprovisioning/symmetrix/{}",
            encode_uri_component(sym_id)
        ));
        Ok(Self::as_obj(self.get(&path).await?))
    }

    async fn get_health(&self, sym_id: &str) -> Result<JsonObj, UnisphereError> {
        let path = self.classic(&format!(
            "/system/symmetrix/{}/health",
            encode_uri_component(sym_id)
        ));
        Ok(Self::as_obj(self.get(&path).await?))
    }

    async fn list_srp_ids(&self, sym_id: &str) -> Result<Vec<String>, UnisphereError> {
        let path = self.classic(&format!(
            "/sloprovisioning/symmetrix/{}/srp",
            encode_uri_component(sym_id)
        ));
        let obj = Self::as_obj(self.get(&path).await?);
        Ok(Self::text_list(obj.get("srpId")))
    }

    async fn get_srp(&self, sym_id: &str, srp_id: &str) -> Result<JsonObj, UnisphereError> {
        let path = self.classic(&format!(
            "/sloprovisioning/symmetrix/{}/srp/{}",
            encode_uri_component(sym_id),
            encode_uri_component(srp_id)
        ));
        Ok(Self::as_obj(self.get(&path).await?))
    }

    async fn list_open_alert_ids(
        &self,
        sym_id: &str,
        severity: &str,
    ) -> Result<Vec<String>, UnisphereError> {
        let qs = to_query_string(&[
            ("acknowledged", "false".to_string()),
            ("severity", severity.to_string()),
        ]);
        let path = format!(
            "{}{qs}",
            self.classic(&format!(
                "/system/symmetrix/{}/alert",
                encode_uri_component(sym_id)
            ))
        );
        let obj = Self::as_obj(self.get(&path).await?);
        Ok(Self::text_list(obj.get("alertId")))
    }

    async fn get_alert(&self, sym_id: &str, alert_id: &str) -> Result<JsonObj, UnisphereError> {
        let path = self.classic(&format!(
            "/system/symmetrix/{}/alert/{}",
            encode_uri_component(sym_id),
            encode_uri_component(alert_id)
        ));
        Ok(Self::as_obj(self.get(&path).await?))
    }

    async fn list_director_ids(&self, sym_id: &str) -> Result<Vec<String>, UnisphereError> {
        let path = self.classic(&format!(
            "/system/symmetrix/{}/director",
            encode_uri_component(sym_id)
        ));
        let obj = Self::as_obj(self.get(&path).await?);
        Ok(Self::text_list(obj.get("directorId")))
    }

    async fn get_director(
        &self,
        sym_id: &str,
        director_id: &str,
    ) -> Result<JsonObj, UnisphereError> {
        let path = self.classic(&format!(
            "/system/symmetrix/{}/director/{}",
            encode_uri_component(sym_id),
            encode_uri_component(director_id)
        ));
        Ok(Self::as_obj(self.get(&path).await?))
    }

    async fn get_registration_details(
        &self,
        sym_id: &str,
    ) -> Result<Option<JsonObj>, UnisphereError> {
        let path = format!(
            "{UNISPHERE_REST_BASE}/performance/Array/registrationdetails/{}",
            encode_uri_component(sym_id)
        );
        let obj = Self::as_obj(self.get(&path).await?);
        Ok(obj
            .get("registrationDetailsInfo")
            .and_then(Value::as_array)
            .and_then(|arr| arr.first())
            .and_then(Value::as_object)
            .cloned())
    }

    async fn list_performance_categories(
        &self,
        sym_id: &str,
    ) -> Result<Vec<String>, UnisphereError> {
        let path = format!(
            "{UNISPHERE_ENHANCED_BASE}/systems/{}/performance-categories",
            encode_uri_component(sym_id)
        );
        let obj = Self::as_obj(self.get(&path).await?);
        let list = obj
            .get("performance_categories")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|e| {
                        e.as_object()
                            .and_then(|m| json_to_text(m.get("id")))
                            .or_else(|| json_to_text(Some(e)))
                    })
                    .collect()
            })
            .unwrap_or_default();
        Ok(list)
    }

    async fn get_performance_category(
        &self,
        sym_id: &str,
        category: &str,
    ) -> Result<Vec<UnispherePerfInstance>, UnisphereError> {
        let path = format!(
            "{UNISPHERE_ENHANCED_BASE}/systems/{}/performance-categories/{}",
            encode_uri_component(sym_id),
            encode_uri_component(category)
        );
        let obj = Self::as_obj(self.get(&path).await?);
        let mut result = Vec::new();
        for inst in obj
            .get("metric_instances")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let Some(inst_obj) = inst.as_object() else {
                continue;
            };
            let Some(id) = json_to_text(inst_obj.get("id")) else {
                continue;
            };
            let mut newest: Option<&JsonObj> = None;
            let mut newest_time: i64 = -1;
            for sample in inst_obj
                .get("metrics")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                let Some(s_obj) = sample.as_object() else {
                    continue;
                };
                let t = json_to_f64(s_obj.get("timestamp")).unwrap_or(0.0) as i64;
                if t >= newest_time {
                    newest_time = t;
                    newest = Some(s_obj);
                }
            }
            let Some(newest_obj) = newest else {
                continue;
            };
            let mut metrics = HashMap::new();
            for (k, v) in newest_obj {
                if k == "timestamp" {
                    continue;
                }
                if let Some(n) = json_to_f64(Some(v)) {
                    metrics.insert(k.clone(), n);
                }
            }
            result.push(UnispherePerfInstance {
                id,
                metrics,
                timestamp_ms: (newest_time > 0).then_some(newest_time),
            });
        }
        Ok(result)
    }

    async fn list_realtime_metrics(
        &self,
        sym_id: &str,
        category: &str,
    ) -> Result<Vec<String>, UnisphereError> {
        let path = format!(
            "{UNISPHERE_REST_BASE}/performance/realtime/help/{}/{}/metrics",
            encode_uri_component(sym_id),
            encode_uri_component(category)
        );
        let obj = Self::as_obj(self.get(&path).await?);
        Ok(Self::text_list(obj.get("metricName")))
    }

    fn read_points(val: Option<&Value>) -> Vec<UnisphereTimedPoint> {
        let mut points = Vec::new();
        for sample in val.and_then(Value::as_array).into_iter().flatten() {
            let Some(obj) = sample.as_object() else {
                continue;
            };
            let Some(ts) = json_to_f64(obj.get("timestamp")).filter(|t| *t > 0.0) else {
                continue;
            };
            let mut metrics = HashMap::new();
            for (k, v) in obj {
                if k == "timestamp" {
                    continue;
                }
                if let Some(n) = json_to_f64(Some(v)) {
                    metrics.insert(k.clone(), n);
                }
            }
            points.push(UnisphereTimedPoint {
                timestamp_ms: ts as i64,
                metrics,
            });
        }
        points.sort_by_key(|p| p.timestamp_ms);
        points
    }

    async fn get_realtime_sg_metrics(
        &self,
        sym_id: &str,
        sg_id: &str,
        start_ms: i64,
        end_ms: i64,
        metrics: &[String],
    ) -> Result<Vec<UnisphereTimedPoint>, UnisphereError> {
        let path = format!("{UNISPHERE_REST_BASE}/performance/realtime/metrics");
        let body = self
            .post(
                &path,
                &json!({
                    "symmetrixId": sym_id,
                    "category": "StorageGroups",
                    "instanceId": sg_id,
                    "metrics": metrics,
                    "startDate": start_ms,
                    "endDate": end_ms,
                }),
            )
            .await?;
        let results = body.get("resultList").and_then(|r| r.get("result"));
        Ok(Self::read_points(results))
    }

    async fn get_volume_metrics(
        &self,
        sym_id: &str,
        sg_ids: &[String],
        start_ms: i64,
        end_ms: i64,
        metrics: &[&str],
    ) -> Result<Vec<(String, Vec<UnisphereTimedPoint>)>, UnisphereError> {
        let path = format!("{UNISPHERE_REST_BASE}/performance/Volume/metrics");
        let body = self
            .post(
                &path,
                &json!({
                    "systemId": sym_id,
                    "commaSeparatedStorageGroupList": sg_ids.join(","),
                    "startDate": start_ms,
                    "endDate": end_ms,
                    "dataFormat": "Average",
                    "metrics": metrics,
                }),
            )
            .await?;
        let mut out = Vec::new();
        for entry in body
            .get("resultList")
            .and_then(|r| r.get("result"))
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let Some(obj) = entry.as_object() else {
                continue;
            };
            let Some(vol_id) = json_to_text(obj.get("volumeId")) else {
                continue;
            };
            out.push((vol_id, Self::read_points(obj.get("volumeResult"))));
        }
        Ok(out)
    }

    async fn list_enhanced(
        &self,
        sym_id: &str,
        object_type: &str,
        select: &[&str],
        filter: Option<&[&str]>,
        page_size: usize,
        max_items: usize,
    ) -> Result<UnispherePage, UnisphereError> {
        let can_page = self.api_version_num() >= UNISPHERE_API_VERSION_WITH_HARDWARE;
        let base = format!(
            "{UNISPHERE_ENHANCED_BASE}/systems/{}/{object_type}",
            encode_uri_component(sym_id)
        );
        let list_key = object_type.replace('-', "_");
        let mut base_query: Vec<(&str, String)> = vec![("select", select.join(","))];
        if let Some(f) = filter {
            if !f.is_empty() {
                base_query.push(("filter", f.join(",")));
            }
        }
        if can_page {
            base_query.push(("limit", page_size.to_string()));
            base_query.push(("expiration_delay_secs", "60".to_string()));
        }

        let mut items: Vec<JsonObj> = Vec::new();
        let mut total: Option<usize> = None;
        let mut path = format!("{base}{}", to_query_string(&base_query));
        let mut pages = 0usize;

        loop {
            pages += 1;
            let obj = Self::as_obj(self.get(&path).await?);
            let list_val = obj
                .get(&list_key)
                .or_else(|| obj.get("results"))
                .or_else(|| {
                    obj.iter()
                        .find(|(k, v)| k.as_str() != "paging" && v.is_array())
                        .map(|(_, v)| v)
                });
            for entry in list_val.and_then(Value::as_array).into_iter().flatten() {
                if let Some(m) = entry.as_object() {
                    items.push(m.clone());
                }
            }

            let paging = obj.get("paging").and_then(Value::as_object);
            if let Some(p) = paging {
                if let Some(t) = json_to_f64(p.get("total_instances")).filter(|n| *n >= 0.0) {
                    total = Some(t as usize);
                }
            }

            if items.len() >= max_items {
                items.truncate(max_items);
                let total_out = total.unwrap_or(items.len());
                return Ok(UnispherePage {
                    items,
                    total: total_out,
                    is_truncated: true,
                });
            }

            let resume_token = paging.and_then(|p| json_to_text(p.get("resume_token")));
            let remaining = paging.and_then(|p| json_to_f64(p.get("remaining_instances")));
            if !can_page || resume_token.is_none() || remaining == Some(0.0) || pages > 1_000 {
                break;
            }

            let next = paging.and_then(|p| json_to_text(p.get("next")));
            if let Some(n) = next.as_ref().filter(|n| n.starts_with("/rest/")) {
                path = format!("/univmax{n}");
            } else if let Some(n) = next.filter(|n| n.starts_with("/univmax/")) {
                path = n;
            } else if let Some(tok) = resume_token {
                let mut next_q = base_query.clone();
                next_q.push(("resume_token", tok));
                path = format!("{base}{}", to_query_string(&next_q));
            } else {
                break;
            }
        }

        let total_out = total.unwrap_or(0).max(items.len());
        Ok(UnispherePage {
            items,
            total: total_out,
            is_truncated: false,
        })
    }
}

// ---------------- Reading structures & pure parsers ----------------

#[derive(Debug, Clone)]
struct PowerMaxCapacity {
    usable_bytes: Option<f64>,
    used_bytes: Option<f64>,
    subscribed_bytes: Option<f64>,
    data_reduction_ratio: Option<f64>,
}

#[derive(Debug, Clone)]
struct PowerMaxStorageGroup {
    id: String,
    sg_type: Option<String>,
    srp: Option<String>,
    service_level: Option<String>,
    volume_count: Option<f64>,
    capacity_bytes: Option<f64>,
    used_bytes: Option<f64>,
    data_reduction_ratio: Option<f64>,
    is_realtime: bool,
    srdf_states: Vec<String>,
    srdf_modes: Vec<String>,
    srdf_groups: Vec<String>,
}

#[derive(Debug, Clone)]
struct PowerMaxVolume {
    id: String,
    identifier: Option<String>,
    status: Option<String>,
    emulation: Option<String>,
    capacity_bytes: Option<f64>,
    used_bytes: Option<f64>,
    storage_group: Option<String>,
}

#[derive(Debug, Clone)]
struct PowerMaxSrp {
    id: String,
    emulation: Option<String>,
    usable_bytes: Option<f64>,
    used_bytes: Option<f64>,
    subscribed_bytes: Option<f64>,
    data_reduction_ratio: Option<f64>,
}

#[derive(Debug, Clone)]
struct PowerMaxDirector {
    id: String,
    role: &'static str,
    dir_type: String,
    status: Option<String>,
    is_online: bool,
    engine: Option<f64>,
    slot: Option<f64>,
}

#[derive(Debug, Clone)]
struct PowerMaxPort {
    id: String,
    director: String,
    port: String,
    protocol: String,
    port_type: Option<String>,
    status: Option<String>,
    is_online: bool,
    is_in_use: bool,
    speed_gbps: Option<f64>,
    rx_power_mw: Option<f64>,
    tx_power_mw: Option<f64>,
}

#[derive(Debug, Clone)]
struct PowerMaxSrdfGroup {
    id: String,
    label: Option<String>,
    modes: Vec<String>,
    states: Vec<String>,
    is_offline: bool,
    remote_symmetrix_id: Option<String>,
    remote_group: Option<String>,
    lag_seconds: Option<f64>,
    volume_count: Option<f64>,
    capacity_bytes: Option<f64>,
}

#[derive(Debug, Clone)]
struct PowerMaxAlert {
    id: String,
    severity: &'static str,
    alert_type: Option<String>,
    object: Option<String>,
    object_type: Option<String>,
    description: String,
    created_ms: Option<i64>,
}

#[derive(Debug, Clone, Default)]
struct PowerMaxRegistration {
    diagnostic: Option<bool>,
    realtime: Option<bool>,
    realtime_storage_groups: Vec<String>,
}

#[derive(Debug, Clone)]
struct PowerMaxArrayReading {
    symmetrix_id: String,
    model: Option<String>,
    microcode: Option<String>,
    capacity: Option<PowerMaxCapacity>,
    health_scores: Vec<(String, f64)>,
    registration: PowerMaxRegistration,
    performance: HashMap<String, Vec<UnispherePerfInstance>>,
    storage_groups: Option<Vec<PowerMaxStorageGroup>>,
    volumes: Option<Vec<PowerMaxVolume>>,
    srps: Option<Vec<PowerMaxSrp>>,
    directors: Option<Vec<PowerMaxDirector>>,
    ports: Option<Vec<PowerMaxPort>>,
    srdf_groups: Option<Vec<PowerMaxSrdfGroup>>,
    alerts: Option<Vec<PowerMaxAlert>>,
    realtime_storage_groups: BTreeMap<String, Vec<UnisphereTimedPoint>>,
    volume_performance: BTreeMap<String, UnisphereTimedPoint>,
    totals: BTreeMap<String, usize>,
    warnings: Vec<String>,
}

fn scaled(val: Option<&Value>, unit: f64) -> Option<f64> {
    json_to_f64(val).filter(|n| *n >= 0.0).map(|n| n * unit)
}

fn id_of(val: Option<&Value>) -> Option<String> {
    let v = val?;
    v.as_object()
        .and_then(|o| json_to_text(o.get("id")))
        .or_else(|| json_to_text(Some(v)))
}

fn unique_strings(values: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for v in values {
        if seen.insert(v.clone()) {
            out.push(v);
        }
    }
    out
}

fn normalize_srdf_state(state: &str) -> String {
    state
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '_' && *c != '-')
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

fn is_broken_srdf_state(state: &str) -> bool {
    matches!(
        normalize_srdf_state(state).as_str(),
        "suspended"
            | "partitioned"
            | "failedover"
            | "split"
            | "transidle"
            | "invalid"
            | "r1updated"
            | "r1updinprog"
    )
}

fn is_healthy_srdf_state(state: &str) -> bool {
    matches!(
        normalize_srdf_state(state).as_str(),
        "synchronized" | "consistent" | "activeactive" | "activebias" | "syncinprog"
    )
}

fn worst_srdf_state(states: &[String]) -> Option<String> {
    states
        .iter()
        .find(|s| is_broken_srdf_state(s))
        .or_else(|| states.iter().find(|s| is_healthy_srdf_state(s)))
        .or_else(|| states.first())
        .cloned()
}

fn srdf_group_problem(group: &PowerMaxSrdfGroup) -> Option<String> {
    if group.is_offline {
        return Some("Offline".to_string());
    }
    group
        .states
        .iter()
        .find(|s| is_broken_srdf_state(s))
        .cloned()
}

fn read_capacity(
    provisioning: Option<&JsonObj>,
    srps: Option<&[PowerMaxSrp]>,
) -> Option<PowerMaxCapacity> {
    let system = provisioning
        .and_then(|p| p.get("system_capacity"))
        .and_then(Value::as_object);
    let efficiency = provisioning
        .and_then(|p| p.get("system_efficiency"))
        .and_then(Value::as_object);

    let mut usable_bytes = system.and_then(|s| scaled(s.get("usable_total_tb"), TB));
    let mut used_bytes = system.and_then(|s| scaled(s.get("usable_used_tb"), TB));
    let mut subscribed_bytes = system.and_then(|s| scaled(s.get("subscribed_total_tb"), TB));

    if usable_bytes.is_none() {
        if let Some(list) = srps.filter(|l| !l.is_empty()) {
            let mut u = 0.0;
            let mut us = 0.0;
            let mut sub = 0.0;
            let mut seen = false;
            for srp in list {
                if let Some(sb) = srp.usable_bytes {
                    u += sb;
                    us += srp.used_bytes.unwrap_or(0.0);
                    sub += srp.subscribed_bytes.unwrap_or(0.0);
                    seen = true;
                }
            }
            if seen {
                usable_bytes = Some(u);
                used_bytes = Some(us);
                subscribed_bytes = Some(sub);
            }
        }
    }

    let data_reduction_ratio = efficiency
        .and_then(|e| json_to_f64(e.get("data_reduction_ratio_to_one")))
        .filter(|r| *r > 0.0);

    if usable_bytes.is_none()
        && used_bytes.is_none()
        && subscribed_bytes.is_none()
        && data_reduction_ratio.is_none()
    {
        return None;
    }

    Some(PowerMaxCapacity {
        usable_bytes,
        used_bytes,
        subscribed_bytes,
        data_reduction_ratio,
    })
}

fn read_health_scores(health: Option<&JsonObj>) -> Vec<(String, f64)> {
    let mut out = Vec::new();
    for entry in health
        .and_then(|h| h.get("health_score_metric"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(obj) = entry.as_object() else {
            continue;
        };
        if obj.get("expired").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        if let (Some(metric), Some(score)) = (
            json_to_text(obj.get("metric")),
            json_to_f64(obj.get("health_score")),
        ) {
            out.push((metric.to_ascii_lowercase(), score));
        }
    }
    out
}

fn read_registration(details: Option<&JsonObj>) -> PowerMaxRegistration {
    let Some(obj) = details else {
        return PowerMaxRegistration::default();
    };
    let groups = match obj.get("selectedSGs") {
        Some(Value::Array(arr)) => arr
            .iter()
            .filter_map(|v| json_to_text(Some(v)))
            .collect::<Vec<_>>(),
        other => json_to_text(other)
            .unwrap_or_default()
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .collect(),
    };
    PowerMaxRegistration {
        diagnostic: obj.get("diagnostic").and_then(Value::as_bool),
        realtime: obj.get("realtime").and_then(Value::as_bool),
        realtime_storage_groups: unique_strings(groups),
    }
}

fn read_srp(obj: &JsonObj) -> Option<PowerMaxSrp> {
    let id = json_to_text(obj.get("srpId"))?;
    let cap = obj.get("srp_capacity").and_then(Value::as_object);
    let eff = obj.get("srp_efficiency").and_then(Value::as_object);
    let ratio = eff
        .and_then(|e| json_to_f64(e.get("data_reduction_ratio_to_one")))
        .filter(|r| *r > 0.0);
    Some(PowerMaxSrp {
        id,
        emulation: json_to_text(obj.get("emulation")),
        usable_bytes: cap.and_then(|c| scaled(c.get("usable_total_tb"), TB)),
        used_bytes: cap.and_then(|c| scaled(c.get("usable_used_tb"), TB)),
        subscribed_bytes: cap.and_then(|c| scaled(c.get("subscribed_total_tb"), TB)),
        data_reduction_ratio: ratio,
    })
}

fn read_storage_group(obj: &JsonObj, rt_groups: &HashSet<String>) -> Option<PowerMaxStorageGroup> {
    let id = json_to_text(obj.get("id"))?;
    let mut states = Vec::new();
    let mut modes = Vec::new();
    let mut groups = Vec::new();
    for info in obj
        .get("rdf_infos")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(m) = info.as_object() else {
            continue;
        };
        states.extend(UnisphereClient::text_list(m.get("states")));
        modes.extend(UnisphereClient::text_list(m.get("modes")));
        if let Some(local) = id_of(m.get("local_rdf_group")) {
            groups.push(local);
        }
    }
    let ratio = json_to_f64(obj.get("data_reduction_ratio_to_one")).filter(|r| *r > 0.0);
    let is_realtime = rt_groups.contains(&id);
    Some(PowerMaxStorageGroup {
        id,
        sg_type: json_to_text(obj.get("type")),
        srp: id_of(obj.get("srp")),
        service_level: id_of(obj.get("service_level")),
        volume_count: json_to_f64(obj.get("num_of_volumes")),
        capacity_bytes: scaled(obj.get("cap_gb"), GB),
        used_bytes: scaled(obj.get("effective_used_capacity_gb"), GB),
        data_reduction_ratio: ratio,
        is_realtime,
        srdf_states: unique_strings(states),
        srdf_modes: unique_strings(modes),
        srdf_groups: unique_strings(groups),
    })
}

fn read_volume(obj: &JsonObj) -> Option<PowerMaxVolume> {
    let id = json_to_text(obj.get("id"))?;
    let first_group = obj
        .get("storage_groups")
        .and_then(Value::as_array)
        .and_then(|a| id_of(a.first()));
    Some(PowerMaxVolume {
        id,
        identifier: json_to_text(obj.get("identifier")),
        status: json_to_text(obj.get("status")),
        emulation: json_to_text(obj.get("emulation")),
        capacity_bytes: scaled(obj.get("cap_gb"), GB),
        used_bytes: scaled(obj.get("effective_used_capacity_gb"), GB),
        storage_group: first_group,
    })
}

fn director_role(dir_id: &str) -> (&'static str, &'static str) {
    let prefix = dir_id.split('-').next().unwrap_or("").to_ascii_uppercase();
    match prefix.as_str() {
        "FA" | "FN" | "SE" | "EF" | "OR" | "OS" => ("frontend", "Front end"),
        "DF" | "DN" | "DX" | "DA" => ("backend", "Back end"),
        "RF" | "RE" => ("srdf", "SRDF"),
        _ => ("infrastructure", "Infrastructure"),
    }
}

fn read_director(obj: &JsonObj) -> Option<PowerMaxDirector> {
    let id = json_to_text(obj.get("id")).or_else(|| json_to_text(obj.get("directorId")))?;
    let status = json_to_text(obj.get("status")).or_else(|| json_to_text(obj.get("availability")));
    let (role, role_words) = director_role(&id);
    let is_online = status
        .as_deref()
        .is_some_and(|s| s.eq_ignore_ascii_case("online"));
    Some(PowerMaxDirector {
        id,
        role,
        dir_type: json_to_text(obj.get("type")).unwrap_or_else(|| role_words.to_string()),
        status,
        is_online,
        engine: json_to_f64(obj.get("engine_number")),
        slot: json_to_f64(obj.get("slot_number"))
            .or_else(|| json_to_f64(obj.get("director_slot_number"))),
    })
}

fn port_protocol(obj: &JsonObj) -> String {
    let proto = json_to_text(obj.get("protocol"))
        .unwrap_or_default()
        .to_ascii_lowercase();
    let ptype = json_to_text(obj.get("type"))
        .unwrap_or_default()
        .to_ascii_lowercase();
    if obj.get("nvmetcp_endpoint").and_then(Value::as_bool) == Some(true) {
        return "NVMe/TCP".to_string();
    }
    if proto.contains("rdf") || ptype == "rdf" {
        return if proto.contains("gige") || proto.contains("ip") {
            "SRDF over IP".to_string()
        } else {
            "SRDF over FC".to_string()
        };
    }
    if obj.get("iscsi_endpoint").and_then(Value::as_bool) == Some(true) || proto.contains("iscsi") {
        return "iSCSI".to_string();
    }
    if proto.contains("nvme") {
        return "NVMe over FC".to_string();
    }
    if proto.contains("ficon") {
        return "FICON".to_string();
    }
    if proto.contains("fc") {
        return "Fibre Channel".to_string();
    }
    if proto.contains("gige") {
        return "Ethernet".to_string();
    }
    json_to_text(obj.get("protocol"))
        .or_else(|| json_to_text(obj.get("type")))
        .unwrap_or_else(|| "Port".to_string())
}

fn read_port(obj: &JsonObj, srdf_port_ids: &HashSet<String>) -> Option<PowerMaxPort> {
    let director = id_of(obj.get("director"))?;
    let port = json_to_text(obj.get("port_number"))?;
    let id = format!("{director}:{port}");
    let status = json_to_text(obj.get("port_status"));
    let is_online = status
        .as_deref()
        .is_some_and(|s| s.eq_ignore_ascii_case("on") || s.eq_ignore_ascii_case("online"));
    let port_groups = json_to_f64(obj.get("num_of_port_groups")).unwrap_or(0.0);
    let masking_views = json_to_f64(obj.get("num_of_masking_views")).unwrap_or(0.0);
    let is_in_use = port_groups > 0.0 || masking_views > 0.0 || srdf_port_ids.contains(&id);
    Some(PowerMaxPort {
        id,
        director,
        port,
        protocol: port_protocol(obj),
        port_type: json_to_text(obj.get("type")),
        status,
        is_online,
        is_in_use,
        speed_gbps: json_to_f64(obj.get("negotiated_speed"))
            .or_else(|| json_to_f64(obj.get("max_speed"))),
        rx_power_mw: json_to_f64(obj.get("rx_power_level_mw")),
        tx_power_mw: json_to_f64(obj.get("tx_power_level_mw")),
    })
}

fn srdf_group_port_ids(obj: &JsonObj) -> Vec<String> {
    let mut ids = Vec::new();
    for entry in obj
        .get("ports")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(p) = entry.as_object() else {
            continue;
        };
        if let (Some(dir), Some(num)) =
            (id_of(p.get("director")), json_to_text(p.get("port_number")))
        {
            ids.push(format!("{dir}:{num}"));
        }
    }
    ids
}

fn read_srdf_group(
    obj: &JsonObj,
    states_by_group: &HashMap<String, Vec<String>>,
) -> Option<PowerMaxSrdfGroup> {
    let id = json_to_text(obj.get("id"))?;
    let remote = obj.get("remote_rdf_group").and_then(Value::as_object);
    let rdfa = obj.get("rdfa_properties").and_then(Value::as_object);
    let is_async = obj.get("async").and_then(Value::as_bool) == Some(true);
    let states = states_by_group.get(&id).cloned().unwrap_or_default();
    Some(PowerMaxSrdfGroup {
        id,
        label: json_to_text(obj.get("label")),
        modes: UnisphereClient::text_list(obj.get("modes")),
        states,
        is_offline: obj.get("offline").and_then(Value::as_bool) == Some(true),
        remote_symmetrix_id: remote.and_then(|r| id_of(r.get("system"))),
        remote_group: remote.and_then(|r| json_to_text(r.get("id"))),
        lag_seconds: if is_async {
            rdfa.and_then(|r| json_to_f64(r.get("r1_to_r2_lag_time")))
        } else {
            None
        },
        volume_count: json_to_f64(obj.get("num_of_volumes")),
        capacity_bytes: scaled(obj.get("cap_gb"), GB),
    })
}

fn derive_srdf_groups_from_sgs(sgs: &[PowerMaxStorageGroup]) -> Vec<PowerMaxSrdfGroup> {
    let mut by_id: BTreeMap<String, PowerMaxSrdfGroup> = BTreeMap::new();
    for sg in sgs {
        for gid in &sg.srdf_groups {
            let entry = by_id
                .entry(gid.clone())
                .or_insert_with(|| PowerMaxSrdfGroup {
                    id: gid.clone(),
                    label: None,
                    modes: Vec::new(),
                    states: Vec::new(),
                    is_offline: false,
                    remote_symmetrix_id: None,
                    remote_group: None,
                    lag_seconds: None,
                    volume_count: None,
                    capacity_bytes: None,
                });
            let mut s = entry.states.clone();
            s.extend(sg.srdf_states.iter().cloned());
            entry.states = unique_strings(s);
            let mut m = entry.modes.clone();
            m.extend(sg.srdf_modes.iter().cloned());
            entry.modes = unique_strings(m);
        }
    }
    by_id.into_values().collect()
}

fn read_alert(obj: &JsonObj) -> Option<PowerMaxAlert> {
    let id = json_to_text(obj.get("alertId"))?;
    if obj.get("acknowledged").and_then(Value::as_bool) == Some(true) {
        return None;
    }
    let state = json_to_text(obj.get("state"))
        .unwrap_or_default()
        .to_ascii_uppercase();
    if state == "CLEARED" || state == "ACKNOWLEDGED" {
        return None;
    }
    let sev = json_to_text(obj.get("severity"))
        .unwrap_or_default()
        .to_ascii_uppercase();
    let severity = match sev.as_str() {
        "FATAL" | "CRITICAL" => "critical",
        "WARNING" | "MINOR" => "warning",
        _ => return None,
    };
    let desc: String = json_to_text(obj.get("description"))
        .unwrap_or_else(|| "Unisphere alert".to_string())
        .chars()
        .take(500)
        .collect();
    Some(PowerMaxAlert {
        id,
        severity,
        alert_type: json_to_text(obj.get("type")),
        object: json_to_text(obj.get("object")),
        object_type: json_to_text(obj.get("object_type")),
        description: desc,
        created_ms: json_to_f64(obj.get("created_date_milliseconds")).map(|v| v as i64),
    })
}

fn read_port_instance_id(id: &str) -> Option<String> {
    let (dir, port_str) = id.split_once(':')?;
    let mut parts = dir.split('-');
    let prefix = parts.next()?;
    let rest = parts.next()?;
    if parts.next().is_some()
        || prefix.len() != 2
        || !prefix.bytes().all(|b| b.is_ascii_alphabetic())
        || rest.is_empty()
        || !rest.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
    {
        return None;
    }
    let port_num = port_str.parse::<u64>().ok()?;
    Some(format!("{dir}:{port_num}"))
}

// ---------------- OTLP Builder ----------------

fn usec(val: Option<f64>) -> Option<f64> {
    val.filter(|v| *v >= 0.0).map(|v| v * USEC_PER_MS)
}

fn bytes_per_sec(val: Option<f64>) -> Option<f64> {
    val.filter(|v| *v >= 0.0).map(|v| v * MB)
}

fn overall_response_time_ms(m: &HashMap<String, f64>) -> Option<f64> {
    if let Some(&rt) = m.get("ResponseTime") {
        return Some(rt);
    }
    let read = *m.get("ReadResponseTime")?;
    let write = *m.get("WriteResponseTime")?;
    let reads = *m.get("HostReads")?;
    let writes = *m.get("HostWrites")?;
    if reads < 0.0 || writes < 0.0 || reads + writes <= 0.0 {
        return None;
    }
    Some((read * reads + write * writes) / (reads + writes))
}

fn build_powermax_otlp(
    reading: &PowerMaxArrayReading,
    unisphere_version: &str,
    time_ms: i64,
) -> StorageArrayOtlpResource {
    let mut res =
        StorageArrayOtlpResource::new(&[(SYMMETRIX_ID_ATTR, &reading.symmetrix_id)], time_ms);

    // Array info
    res.gauge(
        "powermax_array_info",
        Some(1.0),
        &[
            ("symmetrix_id", &reading.symmetrix_id),
            ("model", reading.model.as_deref().unwrap_or("")),
            ("microcode", reading.microcode.as_deref().unwrap_or("")),
            ("unisphere_version", unisphere_version),
        ],
        None,
    );

    if let Some(cap) = &reading.capacity {
        res.gauge(
            "powermax_array_capacity_usable_bytes",
            cap.usable_bytes,
            &[],
            None,
        );
        res.gauge(
            "powermax_array_capacity_used_bytes",
            cap.used_bytes,
            &[],
            None,
        );
        if let (Some(u), Some(used)) = (cap.usable_bytes.filter(|v| *v > 0.0), cap.used_bytes) {
            res.gauge(
                "powermax_array_capacity_used_percent",
                Some(((used / u) * 100.0).min(100.0)),
                &[],
                None,
            );
        }
        res.gauge(
            "powermax_array_capacity_subscribed_bytes",
            cap.subscribed_bytes,
            &[],
            None,
        );
        res.gauge(
            "powermax_array_data_reduction_ratio",
            cap.data_reduction_ratio,
            &[],
            None,
        );
    }

    for (metric, score) in &reading.health_scores {
        res.gauge(
            "powermax_array_health_score",
            Some(*score),
            &[("health_metric", metric)],
            None,
        );
    }

    if let Some(diag) = reading.registration.diagnostic {
        let rt_str = if reading.registration.realtime == Some(true) {
            "true"
        } else {
            "false"
        };
        res.gauge(
            "powermax_array_performance_collection",
            Some(if diag { 1.0 } else { 0.0 }),
            &[("realtime", rt_str)],
            None,
        );
    }

    if let Some(array_inst) = reading.performance.get("Array").and_then(|list| {
        list.iter()
            .find(|i| i.id == reading.symmetrix_id)
            .or_else(|| list.first())
    }) {
        let at = array_inst.timestamp_ms;
        let m = &array_inst.metrics;
        let iops = m.get("HostIOs").copied();
        let mbs = m.get("HostMBs").copied();
        let read_share = m.get("PercentReads").map(|p| p / 100.0);
        let write_share = m
            .get("PercentWrites")
            .map(|p| p / 100.0)
            .or_else(|| read_share.map(|r| 1.0 - r));

        res.gauge("powermax_array_iops", iops, &[], at);
        res.gauge(
            "powermax_array_throughput_bytes",
            bytes_per_sec(mbs),
            &[],
            at,
        );
        if let (Some(rs), Some(io)) = (read_share, iops) {
            res.gauge("powermax_array_read_iops", Some(io * rs), &[], at);
        }
        if let (Some(ws), Some(io)) = (write_share, iops) {
            res.gauge("powermax_array_write_iops", Some(io * ws), &[], at);
        }
        if let (Some(rs), Some(mb)) = (read_share, mbs) {
            res.gauge(
                "powermax_array_read_throughput_bytes",
                Some(mb * rs * MB),
                &[],
                at,
            );
        }
        if let (Some(ws), Some(mb)) = (write_share, mbs) {
            res.gauge(
                "powermax_array_write_throughput_bytes",
                Some(mb * ws * MB),
                &[],
                at,
            );
        }
        res.gauge(
            "powermax_array_response_time_usec",
            usec(m.get("ReadResponseTime").copied()),
            &[("operation", "read")],
            at,
        );
        res.gauge(
            "powermax_array_response_time_usec",
            usec(m.get("WriteResponseTime").copied()),
            &[("operation", "write")],
            at,
        );
        res.gauge(
            "powermax_array_cache_hit_percent",
            m.get("PercentHit").copied(),
            &[],
            at,
        );
        res.gauge(
            "powermax_array_write_pending_percent",
            m.get("PercentCacheWP").copied(),
            &[],
            at,
        );
        res.gauge(
            "powermax_array_frontend_busy_percent",
            m.get("FEUtilization").copied(),
            &[],
            at,
        );
        res.gauge(
            "powermax_array_backend_busy_percent",
            m.get("BEUtilization").copied(),
            &[],
            at,
        );
        res.gauge(
            "powermax_array_srdf_busy_percent",
            m.get("RDFUtilization").copied(),
            &[],
            at,
        );
    }

    // Alerts
    if let Some(alerts) = &reading.alerts {
        res.gauge(
            "powermax_inventory_listed",
            Some(alerts.len() as f64),
            &[("scrape_endpoint", EP_ARRAY)],
            None,
        );
        for alert in alerts {
            let created = alert
                .created_ms
                .and_then(DateTime::<Utc>::from_timestamp_millis)
                .map(|dt| dt.to_rfc3339_opts(SecondsFormat::Millis, true))
                .unwrap_or_default();
            res.gauge(
                "powermax_alert_open",
                Some(1.0),
                &[
                    ("alert_id", &alert.id),
                    ("severity", alert.severity),
                    ("alert_type", alert.alert_type.as_deref().unwrap_or("")),
                    ("object", alert.object.as_deref().unwrap_or("")),
                    ("object_type", alert.object_type.as_deref().unwrap_or("")),
                    ("description", &alert.description),
                    ("created", &created),
                ],
                None,
            );
        }
    }

    // Storage groups
    if let Some(groups) = &reading.storage_groups {
        if !reading.totals.contains_key(KIND_STORAGE_GROUP) {
            res.gauge(
                "powermax_inventory_listed",
                Some(groups.len() as f64),
                &[("scrape_endpoint", EP_STORAGE_GROUPS)],
                None,
            );
        }
        for g in groups {
            let state = worst_srdf_state(&g.srdf_states).unwrap_or_default();
            let modes = g.srdf_modes.join(", ");
            let rt_str = if g.is_realtime { "true" } else { "false" };
            res.gauge(
                "powermax_storage_group_info",
                Some(1.0),
                &[
                    ("storage_group", &g.id),
                    ("storage_group_type", g.sg_type.as_deref().unwrap_or("")),
                    ("srp", g.srp.as_deref().unwrap_or("")),
                    ("service_level", g.service_level.as_deref().unwrap_or("")),
                    ("realtime", rt_str),
                    ("state", &state),
                    ("mode", &modes),
                ],
                None,
            );
            let lbl = [("storage_group", g.id.as_str())];
            res.gauge(
                "powermax_storage_group_capacity_bytes",
                g.capacity_bytes,
                &lbl,
                None,
            );
            res.gauge(
                "powermax_storage_group_used_bytes",
                g.used_bytes,
                &lbl,
                None,
            );
            res.gauge("powermax_storage_group_volumes", g.volume_count, &lbl, None);
            res.gauge(
                "powermax_storage_group_data_reduction_ratio",
                g.data_reduction_ratio,
                &lbl,
                None,
            );
        }
    }
    for inst in reading
        .performance
        .get("StorageGroup")
        .into_iter()
        .flatten()
    {
        let lbl = [("storage_group", inst.id.as_str())];
        let at = inst.timestamp_ms;
        let m = &inst.metrics;
        res.gauge(
            "powermax_storage_group_response_time_usec",
            usec(m.get("ResponseTime").copied()),
            &lbl,
            at,
        );
        res.gauge(
            "powermax_storage_group_read_response_time_usec",
            usec(m.get("ReadResponseTime").copied()),
            &lbl,
            at,
        );
        res.gauge(
            "powermax_storage_group_write_response_time_usec",
            usec(m.get("WriteResponseTime").copied()),
            &lbl,
            at,
        );
        res.gauge(
            "powermax_storage_group_iops",
            m.get("HostIOs").copied(),
            &lbl,
            at,
        );
        res.gauge(
            "powermax_storage_group_read_iops",
            m.get("HostReads").copied(),
            &lbl,
            at,
        );
        res.gauge(
            "powermax_storage_group_write_iops",
            m.get("HostWrites").copied(),
            &lbl,
            at,
        );
        res.gauge(
            "powermax_storage_group_throughput_bytes",
            bytes_per_sec(m.get("HostMBs").copied()),
            &lbl,
            at,
        );
        res.gauge(
            "powermax_storage_group_read_throughput_bytes",
            bytes_per_sec(m.get("HostMBReads").copied()),
            &lbl,
            at,
        );
        res.gauge(
            "powermax_storage_group_write_throughput_bytes",
            bytes_per_sec(m.get("HostMBWritten").copied()),
            &lbl,
            at,
        );
        res.gauge(
            "powermax_storage_group_cache_hit_percent",
            m.get("PercentHit").copied(),
            &lbl,
            at,
        );
        res.gauge(
            "powermax_storage_group_host_io_limit_exceeded_percent",
            m.get("HostIOLimitPercentTimeExceeded").copied(),
            &lbl,
            at,
        );
    }
    for (sg_id, points) in &reading.realtime_storage_groups {
        let lbl = [("storage_group", sg_id.as_str())];
        for pt in points {
            let at = Some(pt.timestamp_ms);
            let m = &pt.metrics;
            res.gauge(
                "powermax_storage_group_realtime_response_time_usec",
                usec(overall_response_time_ms(m)),
                &lbl,
                at,
            );
            res.gauge(
                "powermax_storage_group_realtime_read_response_time_usec",
                usec(m.get("ReadResponseTime").copied()),
                &lbl,
                at,
            );
            res.gauge(
                "powermax_storage_group_realtime_write_response_time_usec",
                usec(m.get("WriteResponseTime").copied()),
                &lbl,
                at,
            );
            res.gauge(
                "powermax_storage_group_realtime_iops",
                m.get("HostIOs").copied(),
                &lbl,
                at,
            );
            res.gauge(
                "powermax_storage_group_realtime_throughput_bytes",
                bytes_per_sec(m.get("HostMBs").copied()),
                &lbl,
                at,
            );
        }
    }

    // Volumes
    if let Some(volumes) = &reading.volumes {
        if !reading.totals.contains_key(RESOURCE_KIND_VOLUME) {
            res.gauge(
                "powermax_inventory_listed",
                Some(volumes.len() as f64),
                &[("scrape_endpoint", EP_VOLUMES)],
                None,
            );
        }
        for v in volumes {
            let mut lbls = vec![("volume", v.id.as_str())];
            if let Some(ref name) = v.identifier {
                lbls.push(("volume_name", name.as_str()));
            }
            let mut info_lbls = lbls.clone();
            info_lbls.push(("storage_group", v.storage_group.as_deref().unwrap_or("")));
            info_lbls.push(("emulation", v.emulation.as_deref().unwrap_or("")));
            info_lbls.push(("status", v.status.as_deref().unwrap_or("")));
            res.gauge("powermax_volume_info", Some(1.0), &info_lbls, None);
            res.gauge(
                "powermax_volume_capacity_bytes",
                v.capacity_bytes,
                &lbls,
                None,
            );
            res.gauge("powermax_volume_used_bytes", v.used_bytes, &lbls, None);
        }
    }
    for (vol_id, pt) in &reading.volume_performance {
        let lbl = [("volume", vol_id.as_str())];
        let at = Some(pt.timestamp_ms);
        let m = &pt.metrics;
        res.gauge(
            "powermax_volume_response_time_usec",
            usec(m.get("ResponseTime").copied()),
            &lbl,
            at,
        );
        res.gauge(
            "powermax_volume_read_response_time_usec",
            usec(m.get("ReadResponseTime").copied()),
            &lbl,
            at,
        );
        res.gauge(
            "powermax_volume_write_response_time_usec",
            usec(m.get("WriteResponseTime").copied()),
            &lbl,
            at,
        );
        res.gauge(
            "powermax_volume_iops",
            m.get("IoRate")
                .copied()
                .or_else(|| m.get("HostIOs").copied()),
            &lbl,
            at,
        );
        res.gauge(
            "powermax_volume_throughput_bytes",
            bytes_per_sec(m.get("HostMBs").copied()),
            &lbl,
            at,
        );
    }

    // SRPs
    if let Some(srps) = &reading.srps {
        res.gauge(
            "powermax_inventory_listed",
            Some(srps.len() as f64),
            &[("scrape_endpoint", EP_SRPS)],
            None,
        );
        for srp in srps {
            let lbl = [("srp", srp.id.as_str())];
            res.gauge(
                "powermax_srp_info",
                Some(1.0),
                &[
                    ("srp", &srp.id),
                    ("emulation", srp.emulation.as_deref().unwrap_or("")),
                ],
                None,
            );
            res.gauge(
                "powermax_srp_capacity_usable_bytes",
                srp.usable_bytes,
                &lbl,
                None,
            );
            res.gauge(
                "powermax_srp_capacity_used_bytes",
                srp.used_bytes,
                &lbl,
                None,
            );
            if let (Some(u), Some(used)) = (srp.usable_bytes.filter(|v| *v > 0.0), srp.used_bytes) {
                res.gauge(
                    "powermax_srp_capacity_used_percent",
                    Some(((used / u) * 100.0).min(100.0)),
                    &lbl,
                    None,
                );
            }
            res.gauge(
                "powermax_srp_capacity_subscribed_bytes",
                srp.subscribed_bytes,
                &lbl,
                None,
            );
            res.gauge(
                "powermax_srp_data_reduction_ratio",
                srp.data_reduction_ratio,
                &lbl,
                None,
            );
        }
    }
    for inst in reading.performance.get("SRP").into_iter().flatten() {
        let lbl = [("srp", inst.id.as_str())];
        let at = inst.timestamp_ms;
        let m = &inst.metrics;
        res.gauge(
            "powermax_srp_response_time_usec",
            usec(m.get("ResponseTime").copied()),
            &lbl,
            at,
        );
        res.gauge("powermax_srp_iops", m.get("HostIOs").copied(), &lbl, at);
        res.gauge(
            "powermax_srp_throughput_bytes",
            bytes_per_sec(m.get("HostMBs").copied()),
            &lbl,
            at,
        );
    }

    // Directors
    if let Some(directors) = &reading.directors {
        res.gauge(
            "powermax_inventory_listed",
            Some(directors.len() as f64),
            &[("scrape_endpoint", EP_DIRECTORS)],
            None,
        );
        for d in directors {
            let eng = d
                .engine
                .map(|v| format!("{}", v as i64))
                .unwrap_or_default();
            let slot = d.slot.map(|v| format!("{}", v as i64)).unwrap_or_default();
            res.gauge(
                "powermax_director_info",
                Some(1.0),
                &[
                    ("director", &d.id),
                    ("component", &d.id),
                    ("role", d.role),
                    ("director_type", &d.dir_type),
                    ("status", d.status.as_deref().unwrap_or("")),
                    ("engine", &eng),
                    ("slot", &slot),
                ],
                None,
            );
            if !d.is_online {
                res.gauge(
                    "powermax_director_offline",
                    Some(1.0),
                    &[
                        ("director", &d.id),
                        ("component", &d.id),
                        ("role", d.role),
                        ("status", d.status.as_deref().unwrap_or("unknown")),
                    ],
                    None,
                );
            }
        }
    }
    for cat in ["FEDirector", "BEDirector", "RDFDirector"] {
        for inst in reading.performance.get(cat).into_iter().flatten() {
            let lbl = [
                ("director", inst.id.as_str()),
                ("component", inst.id.as_str()),
            ];
            let at = inst.timestamp_ms;
            let m = &inst.metrics;
            res.gauge(
                "powermax_director_busy_percent",
                m.get("PercentBusy").copied(),
                &lbl,
                at,
            );
            res.gauge(
                "powermax_director_iops",
                m.get("HostIOs").copied().or_else(|| m.get("IOs").copied()),
                &lbl,
                at,
            );
            res.gauge(
                "powermax_director_throughput_bytes",
                bytes_per_sec(
                    m.get("HostMBs")
                        .copied()
                        .or_else(|| m.get("MBs").copied())
                        .or_else(|| m.get("MBSentAndReceived").copied()),
                ),
                &lbl,
                at,
            );
            res.gauge(
                "powermax_director_read_response_time_usec",
                usec(m.get("ReadResponseTime").copied()),
                &lbl,
                at,
            );
            res.gauge(
                "powermax_director_write_response_time_usec",
                usec(m.get("WriteResponseTime").copied()),
                &lbl,
                at,
            );
        }
    }

    // Ports
    if let Some(ports) = &reading.ports {
        res.gauge(
            "powermax_inventory_listed",
            Some(ports.len() as f64),
            &[("scrape_endpoint", EP_PORTS)],
            None,
        );
        for p in ports {
            let lbl = [
                ("port_id", p.id.as_str()),
                ("component", p.id.as_str()),
                ("director", p.director.as_str()),
                ("port", p.port.as_str()),
            ];
            let in_use = if p.is_in_use { "true" } else { "false" };
            res.gauge(
                "powermax_port_info",
                Some(1.0),
                &[
                    ("port_id", &p.id),
                    ("component", &p.id),
                    ("director", &p.director),
                    ("port", &p.port),
                    ("protocol", &p.protocol),
                    ("port_type", p.port_type.as_deref().unwrap_or("")),
                    ("status", p.status.as_deref().unwrap_or("")),
                    ("in_use", in_use),
                ],
                None,
            );
            if p.is_in_use && !p.is_online {
                res.gauge(
                    "powermax_port_offline",
                    Some(1.0),
                    &[
                        ("port_id", &p.id),
                        ("component", &p.id),
                        ("director", &p.director),
                        ("port", &p.port),
                        ("protocol", &p.protocol),
                        ("status", p.status.as_deref().unwrap_or("unknown")),
                    ],
                    None,
                );
            }
            if let Some(gbps) = p.speed_gbps.filter(|v| *v > 0.0) {
                res.gauge(
                    "powermax_port_speed_bytes",
                    Some((gbps * 1_000_000_000.0) / 8.0),
                    &lbl,
                    None,
                );
            }
            res.gauge(
                "powermax_port_rx_power_milliwatts",
                p.rx_power_mw,
                &lbl,
                None,
            );
            res.gauge(
                "powermax_port_tx_power_milliwatts",
                p.tx_power_mw,
                &lbl,
                None,
            );
        }
    }
    let mut port_perf: BTreeMap<String, &UnispherePerfInstance> = BTreeMap::new();
    for cat in ["FEPort", "BEPort", "RDFPort"] {
        for inst in reading.performance.get(cat).into_iter().flatten() {
            if let Some(pid) = read_port_instance_id(&inst.id) {
                port_perf.insert(pid, inst);
            }
        }
    }
    for (pid, inst) in port_perf {
        if let Some((dir, num)) = pid.split_once(':') {
            let lbl = [
                ("port_id", pid.as_str()),
                ("component", pid.as_str()),
                ("director", dir),
                ("port", num),
            ];
            let at = inst.timestamp_ms;
            let m = &inst.metrics;
            res.gauge(
                "powermax_port_busy_percent",
                m.get("PercentBusy").copied(),
                &lbl,
                at,
            );
            res.gauge("powermax_port_iops", m.get("IOs").copied(), &lbl, at);
            res.gauge(
                "powermax_port_read_throughput_bytes",
                bytes_per_sec(m.get("MBRead").copied()),
                &lbl,
                at,
            );
            res.gauge(
                "powermax_port_write_throughput_bytes",
                bytes_per_sec(m.get("MBWritten").copied()),
                &lbl,
                at,
            );
            res.gauge(
                "powermax_port_response_time_usec",
                usec(m.get("ResponseTime").copied()),
                &lbl,
                at,
            );
        }
    }

    // SRDF groups
    if let Some(groups) = &reading.srdf_groups {
        res.gauge(
            "powermax_inventory_listed",
            Some(groups.len() as f64),
            &[("scrape_endpoint", EP_SRDF_GROUPS)],
            None,
        );
        for g in groups {
            let mut lbl = vec![("srdf_group", g.id.as_str())];
            if let Some(ref l) = g.label {
                lbl.push(("srdf_label", l.as_str()));
            }
            let problem = srdf_group_problem(g);
            let state = problem
                .clone()
                .or_else(|| worst_srdf_state(&g.states))
                .unwrap_or_default();
            let modes = g.modes.join(", ");
            let mut info_lbl = lbl.clone();
            info_lbl.push((
                "remote_symmetrix_id",
                g.remote_symmetrix_id.as_deref().unwrap_or(""),
            ));
            info_lbl.push(("remote_srdf_group", g.remote_group.as_deref().unwrap_or("")));
            info_lbl.push(("mode", &modes));
            info_lbl.push(("state", &state));
            res.gauge("powermax_srdf_group_info", Some(1.0), &info_lbl, None);
            if let Some(ref prob) = problem {
                let mut nh_lbl = lbl.clone();
                nh_lbl.push(("state", prob.as_str()));
                nh_lbl.push((
                    "remote_symmetrix_id",
                    g.remote_symmetrix_id.as_deref().unwrap_or(""),
                ));
                res.gauge("powermax_srdf_group_not_healthy", Some(1.0), &nh_lbl, None);
            }
            res.gauge("powermax_srdf_group_lag_seconds", g.lag_seconds, &lbl, None);
            res.gauge("powermax_srdf_group_volumes", g.volume_count, &lbl, None);
            res.gauge(
                "powermax_srdf_group_capacity_bytes",
                g.capacity_bytes,
                &lbl,
                None,
            );
        }
    }
    for inst in reading.performance.get("RDFA").into_iter().flatten() {
        let lbl = [("srdf_group", inst.id.as_str())];
        let at = inst.timestamp_ms;
        let m = &inst.metrics;
        res.gauge(
            "powermax_srdf_group_throughput_bytes",
            bytes_per_sec(m.get("RDF_R1_R2_MBs").copied()),
            &lbl,
            at,
        );
        res.gauge(
            "powermax_srdf_group_response_time_usec",
            usec(m.get("RdfResponseTime").copied()),
            &lbl,
            at,
        );
        res.gauge(
            "powermax_srdf_group_cycle_time_seconds",
            m.get("AvgCycleTime").copied(),
            &lbl,
            at,
        );
    }
    for inst in reading.performance.get("RDFS").into_iter().flatten() {
        let lbl = [("srdf_group", inst.id.as_str())];
        let at = inst.timestamp_ms;
        let m = &inst.metrics;
        res.gauge(
            "powermax_srdf_group_throughput_bytes",
            bytes_per_sec(
                m.get("HostMBWritten")
                    .copied()
                    .or_else(|| m.get("HostMBs").copied()),
            ),
            &lbl,
            at,
        );
        res.gauge(
            "powermax_srdf_group_response_time_usec",
            usec(
                m.get("RDFS_WriteResponseTime")
                    .copied()
                    .or_else(|| m.get("WriteResponseTime").copied()),
            ),
            &lbl,
            at,
        );
    }

    res
}

fn powermax_counts(reading: &PowerMaxArrayReading) -> BTreeMap<String, usize> {
    let mut counts = BTreeMap::new();
    let mut set_count = |kind: &str, len: Option<usize>| {
        if let Some(l) = len {
            counts.insert(
                kind.to_string(),
                reading.totals.get(kind).copied().unwrap_or(l),
            );
        }
    };
    set_count(
        KIND_STORAGE_GROUP,
        reading.storage_groups.as_ref().map(Vec::len),
    );
    set_count(RESOURCE_KIND_VOLUME, reading.volumes.as_ref().map(Vec::len));
    set_count(KIND_SRP, reading.srps.as_ref().map(Vec::len));
    set_count(KIND_DIRECTOR, reading.directors.as_ref().map(Vec::len));
    set_count(
        RESOURCE_KIND_NETWORK_INTERFACE,
        reading.ports.as_ref().map(Vec::len),
    );
    set_count(KIND_SRDF_GROUP, reading.srdf_groups.as_ref().map(Vec::len));
    counts
}

// ---------------- Poller execution ----------------

fn pick_api_version(version: &UnisphereVersion) -> Result<u32, UnisphereError> {
    let mut newest = 0u32;
    if let Some(n) = read_api_version_number(&version.api_version) {
        newest = newest.max(n);
    }
    for cand in &version.supported_api_versions {
        if let Some(n) = read_api_version_number(cand) {
            newest = newest.max(n);
        }
    }
    if newest < MIN_UNISPHERE_API_VERSION {
        return Err(UnisphereError::Collection(ClassifiedStorageArrayError::new(
            StorageArrayCollectionErrorCode::UnsupportedVersion,
            format!(
                "Unisphere {} is older than OneUptime reads. Upgrade to Unisphere for PowerMax 10.1 or later (10.3 or later to see ports and SRDF groups).",
                version.version
            ),
        )));
    }
    Ok(newest)
}

async fn read_version(
    client: &UnisphereClient,
    address: &StorageArrayAddress,
    username: &str,
) -> Result<UnisphereVersion, UnisphereError> {
    let where_str = format!("{}:{}", address.host, address.port);
    match client.get_version().await {
        Ok(v) => Ok(v),
        Err(err) if err.is_status(&[401]) => {
            Err(UnisphereError::Collection(ClassifiedStorageArrayError::new(
                StorageArrayCollectionErrorCode::InvalidLogin,
                format!(
                    "Unisphere at {where_str} refused the login for {username}: the user name or password is wrong, or the account is locked or not yet set up in Unisphere."
                ),
            )))
        }
        Err(err) if err.is_status(&[403]) => {
            Err(UnisphereError::Collection(ClassifiedStorageArrayError::new(
                StorageArrayCollectionErrorCode::MissingRole,
                format!(
                    "{username} logged in to Unisphere at {where_str} but may not use its REST API. Give the user the Monitor role (and PerfMonitor for performance)."
                ),
            )))
        }
        Err(err) if err.is_status(&[404, 405]) || matches!(err, UnisphereError::NotRestApi(_)) => {
            Err(UnisphereError::Collection(ClassifiedStorageArrayError::new(
                StorageArrayCollectionErrorCode::NotManagementServer,
                format!(
                    "{where_str} is not Unisphere for PowerMax's REST API (it does not answer /univmax/restapi/version). Enter the address and port you open Unisphere at, usually port 8443."
                ),
            )))
        }
        Err(err @ UnisphereError::Http { .. }) => {
            Err(UnisphereError::Collection(ClassifiedStorageArrayError::new(
                StorageArrayCollectionErrorCode::ApiError,
                format!(
                    "Unisphere at {where_str} answered with an error: {}",
                    err.describe()
                ),
            )))
        }
        Err(err) => Err(err),
    }
}

async fn list_arrays(
    client: &UnisphereClient,
    address: &StorageArrayAddress,
    username: &str,
) -> Result<Vec<String>, UnisphereError> {
    match client.list_array_ids().await {
        Ok(ids) => Ok(ids),
        Err(err) if err.is_status(&[403]) => {
            Err(UnisphereError::Collection(ClassifiedStorageArrayError::new(
                StorageArrayCollectionErrorCode::MissingRole,
                format!(
                    "{username} logged in to Unisphere at {}:{} but may not list its arrays. Give the user the Monitor role (and PerfMonitor for performance) on every array it should read.",
                    address.host, address.port
                ),
            )))
        }
        Err(err) => Err(err),
    }
}

async fn read_array_details_or_skip(
    client: &UnisphereClient,
    sym_id: &str,
    username: &str,
    arrays: &mut Vec<StorageArrayCollectionArraySummary>,
    forbidden: &mut BTreeMap<String, ClassifiedStorageArrayError>,
) -> Result<Option<JsonObj>, UnisphereError> {
    match client.get_system_array(sym_id).await {
        Ok(details) => Ok(Some(details)),
        Err(err) if err.is_status(&[403]) => {
            let classified = ClassifiedStorageArrayError::new(
                StorageArrayCollectionErrorCode::MissingRole,
                format!(
                    "{username} may not read array {sym_id} in Unisphere. Give the user the Monitor role on it (and PerfMonitor for performance)."
                ),
            );
            arrays.push(StorageArrayCollectionArraySummary {
                id: sym_id.to_string(),
                model: None,
                os_version: None,
                is_local: true,
                is_collected: false,
                is_performance_collected: None,
                is_realtime_collected: None,
                realtime_objects: None,
                counts: BTreeMap::new(),
                warnings: vec![classified.message.clone()],
            });
            forbidden.insert(sym_id.to_string(), classified);
            Ok(None)
        }
        Err(err) => Err(err),
    }
}

fn array_summary_from_details(
    sym_id: &str,
    details: &JsonObj,
) -> StorageArrayCollectionArraySummary {
    let is_local = details.get("local").and_then(Value::as_bool) != Some(false);
    StorageArrayCollectionArraySummary {
        id: sym_id.to_string(),
        model: json_to_text(details.get("model")),
        os_version: json_to_text(details.get("microcode"))
            .or_else(|| json_to_text(details.get("ucode"))),
        is_local,
        is_collected: false,
        is_performance_collected: None,
        is_realtime_collected: None,
        realtime_objects: None,
        counts: BTreeMap::new(),
        warnings: if is_local {
            Vec::new()
        } else {
            vec![format!(
                "{sym_id} is a remote array this Unisphere sees through SRDF. Connect the Unisphere at its own site to collect it."
            )]
        },
    }
}

fn assert_some_local_array(
    arrays: &[StorageArrayCollectionArraySummary],
    forbidden: &BTreeMap<String, ClassifiedStorageArrayError>,
) -> Result<(), UnisphereError> {
    let has_readable_local = arrays
        .iter()
        .any(|a| a.is_local && !forbidden.contains_key(&a.id));
    if !has_readable_local {
        if let Some((_, first)) = forbidden.iter().next() {
            return Err(UnisphereError::Collection(first.clone()));
        }
        let msg = if arrays.is_empty() {
            "Unisphere manages no array the account can see. Check that this Unisphere manages PowerMax arrays, and that the user has the Monitor role on them.".to_string()
        } else if arrays.len() == 1 {
            "Unisphere sees one array, all remote (through SRDF). Connect the Unisphere that manages them locally.".to_string()
        } else {
            format!(
                "Unisphere sees {} arrays, all remote (through SRDF). Connect the Unisphere that manages them locally.",
                arrays.len()
            )
        };
        return Err(UnisphereError::Collection(
            ClassifiedStorageArrayError::new(StorageArrayCollectionErrorCode::NoArrays, msg),
        ));
    }
    Ok(())
}

async fn read_registration_or_warn(
    client: &UnisphereClient,
    sym_id: &str,
    warnings: &mut Vec<String>,
) -> Result<PowerMaxRegistration, UnisphereError> {
    match client.get_registration_details(sym_id).await {
        Ok(details) => Ok(read_registration(details.as_ref())),
        Err(err) => {
            if err.is_fatal() {
                return Err(err);
            }
            if err.is_status(&[403]) {
                warnings.push(format!(
                    "The account may not read whether Unisphere collects the performance of {sym_id}: give the Unisphere user the PerfMonitor role."
                ));
            } else {
                warnings.push(format!(
                    "Unisphere did not say whether it collects the performance of {sym_id}: {}",
                    err.describe()
                ));
            }
            Ok(PowerMaxRegistration::default())
        }
    }
}

async fn run_part<T, F, Fut>(
    warnings: &mut Vec<String>,
    what: &str,
    sym_id: &str,
    quiet_when_missing: bool,
    f: F,
) -> Result<Option<T>, UnisphereError>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = Result<T, UnisphereError>>,
{
    match f().await {
        Ok(val) => Ok(Some(val)),
        Err(err) => {
            if err.is_fatal() {
                return Err(err);
            }
            if quiet_when_missing && err.is_status(&[404]) {
                return Ok(None);
            }
            if err.is_status(&[403]) {
                warnings.push(format!(
                    "The account may not read the {what} of {sym_id}: give the Unisphere user the Monitor role."
                ));
            } else {
                warnings.push(format!(
                    "Unisphere did not answer the {what} of {sym_id}: {}",
                    err.describe()
                ));
            }
            Ok(None)
        }
    }
}

async fn list_with_fallback(
    client: &UnisphereClient,
    sym_id: &str,
    object_type: &str,
    select: &[&str],
    minimal_select: &[&str],
    filter: Option<&[&str]>,
    max_items: usize,
) -> Result<UnispherePage, UnisphereError> {
    match client
        .list_enhanced(
            sym_id,
            object_type,
            select,
            filter,
            ENHANCED_PAGE_SIZE,
            max_items,
        )
        .await
    {
        Ok(p) => Ok(p),
        Err(err) if err.is_status(&[400]) => {
            client
                .list_enhanced(
                    sym_id,
                    object_type,
                    minimal_select,
                    filter,
                    ENHANCED_PAGE_SIZE,
                    max_items,
                )
                .await
        }
        Err(err) => Err(err),
    }
}

async fn read_one_array(
    client: &UnisphereClient,
    address: &StorageArrayAddress,
    api_version: u32,
    sym_id: &str,
    details: &JsonObj,
    alert_cache: &PowerMaxAlertCache,
    deps: &StorageArrayPollerDeps,
) -> Result<PowerMaxArrayReading, UnisphereError> {
    let mut warnings = Vec::new();
    let mut totals = BTreeMap::new();

    let mut reading = PowerMaxArrayReading {
        symmetrix_id: sym_id.to_string(),
        model: json_to_text(details.get("model")),
        microcode: json_to_text(details.get("microcode"))
            .or_else(|| json_to_text(details.get("ucode"))),
        capacity: None,
        health_scores: Vec::new(),
        registration: PowerMaxRegistration::default(),
        performance: HashMap::new(),
        storage_groups: None,
        volumes: None,
        srps: None,
        directors: None,
        ports: None,
        srdf_groups: None,
        alerts: None,
        realtime_storage_groups: BTreeMap::new(),
        volume_performance: BTreeMap::new(),
        totals: BTreeMap::new(),
        warnings: Vec::new(),
    };

    reading.srps = run_part(
        &mut warnings,
        "storage resource pools",
        sym_id,
        false,
        || async {
            let mut srps = Vec::new();
            for srp_id in client.list_srp_ids(sym_id).await? {
                if let Some(srp) = read_srp(&client.get_srp(sym_id, &srp_id).await?) {
                    srps.push(srp);
                }
            }
            Ok(srps)
        },
    )
    .await?;

    let prov = run_part(&mut warnings, "capacity", sym_id, false, || {
        client.get_provisioning_array(sym_id)
    })
    .await?;
    reading.capacity = read_capacity(prov.as_ref(), reading.srps.as_deref());

    let health = run_part(&mut warnings, "health scores", sym_id, true, || {
        client.get_health(sym_id)
    })
    .await?;
    reading.health_scores = read_health_scores(health.as_ref());

    reading.registration = read_registration_or_warn(client, sym_id, &mut warnings).await?;
    let rt_set: HashSet<String> = reading
        .registration
        .realtime_storage_groups
        .iter()
        .cloned()
        .collect();

    // Storage groups
    let groups_page = run_part(&mut warnings, "storage groups", sym_id, false, || {
        list_with_fallback(
            client,
            sym_id,
            "storage-groups",
            SG_SELECT,
            SG_MINIMAL_SELECT,
            None,
            MAX_STORAGE_GROUPS_PER_ARRAY,
        )
    })
    .await?;
    if let Some(page) = groups_page {
        let mut groups: Vec<PowerMaxStorageGroup> = page
            .items
            .iter()
            .filter_map(|item| read_storage_group(item, &rt_set))
            .collect();
        if page.is_truncated {
            totals.insert(KIND_STORAGE_GROUP.to_string(), page.total);
            warnings.push(format!(
                "Only the first {} of {} storage groups of {sym_id} are listed.",
                groups.len(),
                page.total
            ));
        }
        let has_replicated = page
            .items
            .iter()
            .any(|item| json_to_f64(item.get("num_of_rdf_infos")).unwrap_or(0.0) > 0.0);
        if has_replicated {
            let rdf_page = run_part(
                &mut warnings,
                "the SRDF states of its storage groups",
                sym_id,
                false,
                || {
                    client.list_enhanced(
                        sym_id,
                        "storage-groups",
                        SG_RDF_SELECT,
                        Some(&["num_of_rdf_infos gt 0"]),
                        ENHANCED_PAGE_SIZE,
                        MAX_STORAGE_GROUPS_PER_ARRAY,
                    )
                },
            )
            .await?;
            if let Some(rp) = rdf_page {
                for item in &rp.items {
                    if let Some(with_states) = read_storage_group(item, &rt_set) {
                        if let Some(group) = groups.iter_mut().find(|g| g.id == with_states.id) {
                            group.srdf_states = with_states.srdf_states;
                            group.srdf_modes = with_states.srdf_modes;
                            group.srdf_groups = with_states.srdf_groups;
                        }
                    }
                }
            }
        }
        reading.storage_groups = Some(groups);
    }

    // Volumes
    let volumes_page = run_part(&mut warnings, "volumes", sym_id, false, || {
        list_with_fallback(
            client,
            sym_id,
            "volumes",
            VOLUME_SELECT,
            VOLUME_MINIMAL_SELECT,
            Some(VOLUME_FILTER),
            MAX_VOLUMES_PER_ARRAY,
        )
    })
    .await?;
    if let Some(page) = volumes_page {
        let vols: Vec<PowerMaxVolume> = page.items.iter().filter_map(read_volume).collect();
        if page.is_truncated {
            totals.insert(RESOURCE_KIND_VOLUME.to_string(), page.total);
            warnings.push(format!(
                "Only the first {} of {} volumes of {sym_id} are listed. Their storage groups' figures cover every volume.",
                vols.len(),
                page.total
            ));
        }
        reading.volumes = Some(vols);
    }

    // Directors, ports, SRDF groups
    if api_version >= UNISPHERE_API_VERSION_WITH_HARDWARE {
        let states_by_group: HashMap<String, Vec<String>> =
            derive_srdf_groups_from_sgs(reading.storage_groups.as_deref().unwrap_or(&[]))
                .into_iter()
                .map(|g| (g.id, g.states))
                .collect();
        let mut srdf_port_ids: HashSet<String> = HashSet::new();
        let srdf_page = run_part(&mut warnings, "SRDF groups", sym_id, false, || {
            client.list_enhanced(
                sym_id,
                "rdf-groups",
                SRDF_SELECT,
                None,
                ENHANCED_PAGE_SIZE,
                10_000,
            )
        })
        .await?;
        if let Some(page) = srdf_page {
            let mut srdf_groups = Vec::new();
            for item in &page.items {
                if let Some(g) = read_srdf_group(item, &states_by_group) {
                    for pid in srdf_group_port_ids(item) {
                        srdf_port_ids.insert(pid);
                    }
                    srdf_groups.push(g);
                }
            }
            reading.srdf_groups = Some(srdf_groups);
        }

        let dir_page = run_part(&mut warnings, "directors", sym_id, false, || {
            client.list_enhanced(
                sym_id,
                "directors",
                DIRECTOR_SELECT,
                None,
                ENHANCED_PAGE_SIZE,
                10_000,
            )
        })
        .await?;
        if let Some(page) = dir_page {
            reading.directors = Some(page.items.iter().filter_map(read_director).collect());
        }

        let port_page = run_part(&mut warnings, "ports", sym_id, false, || {
            client.list_enhanced(
                sym_id,
                "ports",
                PORT_SELECT,
                None,
                ENHANCED_PAGE_SIZE,
                10_000,
            )
        })
        .await?;
        if let Some(page) = port_page {
            reading.ports = Some(
                page.items
                    .iter()
                    .filter_map(|item| read_port(item, &srdf_port_ids))
                    .collect(),
            );
        }
    } else {
        reading.directors = run_part(&mut warnings, "directors", sym_id, false, || async {
            let mut dirs = Vec::new();
            for dir_id in client.list_director_ids(sym_id).await? {
                if let Some(d) = read_director(&client.get_director(sym_id, &dir_id).await?) {
                    dirs.push(d);
                }
            }
            Ok(dirs)
        })
        .await?;
        if let Some(ref sgs) = reading.storage_groups {
            reading.srdf_groups = Some(derive_srdf_groups_from_sgs(sgs));
        }
    }

    // Open alerts (with bounded cross-poll detail cache)
    let mut alert_warnings = Vec::new();
    let alerts_res = run_part(&mut warnings, "alerts", sym_id, false, || async {
        let mut ids = Vec::new();
        let mut seen = BTreeSet::new();
        for sev in ALERT_SEVERITIES {
            for id in client.list_open_alert_ids(sym_id, sev).await? {
                if seen.insert(id.clone()) {
                    ids.push(id);
                }
            }
        }
        let mut out = Vec::new();
        let mut read_new = 0usize;
        let mut unread = 0usize;
        for id in ids {
            let cache_key = format!("{}:{}|{id}", address.host, address.port);
            let detail = if let Some(cached) = alert_cache.get(&cache_key) {
                cached
            } else {
                if read_new >= MAX_NEW_ALERT_DETAILS_PER_ARRAY {
                    unread += 1;
                    continue;
                }
                read_new += 1;
                match client.get_alert(sym_id, &id).await {
                    Ok(d) => {
                        alert_cache.insert(cache_key, d.clone());
                        d
                    }
                    Err(err) if err.is_status(&[404]) => continue,
                    Err(err) => return Err(err),
                }
            };
            if let Some(a) = read_alert(&detail) {
                out.push(a);
            }
        }
        if unread > 0 {
            alert_warnings.push(format!(
                "{unread} more open alerts of {sym_id} are read in the next collections."
            ));
        }
        Ok(out)
    })
    .await?;
    warnings.extend(alert_warnings);
    reading.alerts = alerts_res;

    // Diagnostic performance
    if reading.registration.diagnostic != Some(false) {
        match client.list_performance_categories(sym_id).await {
            Ok(available) => {
                for cat in PERFORMANCE_CATEGORIES {
                    if !available.is_empty() && !available.iter().any(|c| c == cat) {
                        continue;
                    }
                    match client.get_performance_category(sym_id, cat).await {
                        Ok(instances) => {
                            reading.performance.insert(cat.to_string(), instances);
                        }
                        Err(err) => {
                            if err.is_fatal() {
                                return Err(err);
                            }
                            if !err.is_status(&[400, 404]) {
                                warnings.push(format!(
                                    "Unisphere did not answer the {cat} performance of {sym_id}: {}",
                                    err.describe()
                                ));
                            }
                        }
                    }
                }
            }
            Err(err) => {
                if err.is_fatal() {
                    return Err(err);
                }
                if err.is_status(&[403]) {
                    warnings.push(format!(
                        "The account may not read the performance of {sym_id}: give the Unisphere user the PerfMonitor role."
                    ));
                } else {
                    warnings.push(format!(
                        "Unisphere did not answer the performance of {sym_id}: {}",
                        err.describe()
                    ));
                }
            }
        }
    }

    // Real-time storage group & volume metrics
    if reading.registration.realtime == Some(true)
        && !reading.registration.realtime_storage_groups.is_empty()
    {
        let end_ms = (deps.now)().timestamp_millis();
        let groups: Vec<String> = reading
            .registration
            .realtime_storage_groups
            .iter()
            .take(MAX_REALTIME_STORAGE_GROUPS)
            .cloned()
            .collect();
        let mut metrics: Vec<String> = REALTIME_SG_FALLBACK_METRICS
            .iter()
            .map(|s| (*s).to_string())
            .collect();
        match client.list_realtime_metrics(sym_id, "StorageGroups").await {
            Ok(avail) => {
                let wanted: Vec<String> = REALTIME_SG_METRICS
                    .iter()
                    .filter(|m| avail.iter().any(|a| a == *m))
                    .map(|s| (*s).to_string())
                    .collect();
                if !wanted.is_empty() {
                    metrics = wanted;
                }
            }
            Err(err) if err.is_fatal() => return Err(err),
            Err(_) => {}
        }
        for sg_id in &groups {
            match client
                .get_realtime_sg_metrics(sym_id, sg_id, end_ms - 5 * 60_000, end_ms, &metrics)
                .await
            {
                Ok(pts) if !pts.is_empty() => {
                    reading.realtime_storage_groups.insert(sg_id.clone(), pts);
                }
                Ok(_) => {}
                Err(err) if err.is_fatal() => return Err(err),
                Err(err) => warnings.push(format!(
                    "Unisphere did not answer the real-time figures of storage group {sg_id} on {sym_id}: {}",
                    err.describe()
                )),
            }
        }
        match client
            .get_volume_metrics(sym_id, &groups, end_ms - 15 * 60_000, end_ms, VOLUME_METRICS)
            .await
        {
            Ok(vols) => {
                for (vol_id, pts) in vols {
                    if let Some(newest) = pts.into_iter().last() {
                        reading.volume_performance.insert(vol_id, newest);
                    }
                }
            }
            Err(err) if err.is_fatal() => return Err(err),
            Err(err) => warnings.push(format!(
                "Unisphere did not answer the volume figures of the real-time storage groups on {sym_id}: {}",
                err.describe()
            )),
        }
    }

    reading.totals = totals;
    reading.warnings = warnings;
    Ok(reading)
}

fn fit_into_one_upload(
    resources: &mut [(StorageArrayCollectionArraySummary, StorageArrayOtlpResource)],
    warnings: &mut Vec<String>,
    scope_version: &str,
    max_payload_bytes: usize,
) -> Result<Vec<Value>, UnisphereError> {
    let build_all = |items: &[(StorageArrayCollectionArraySummary, StorageArrayOtlpResource)]| {
        items
            .iter()
            .map(|(_, r)| r.build(scope_version))
            .collect::<Vec<Value>>()
    };

    let mut built = build_all(resources);
    let mut size = serde_json::to_vec(&built)
        .map(|v| v.len())
        .unwrap_or(usize::MAX);
    if size <= max_payload_bytes {
        return Ok(built);
    }

    let mut indices: Vec<usize> = (0..resources.len()).collect();
    indices.sort_by(|&a, &b| {
        resources[b]
            .1
            .datapoint_count()
            .cmp(&resources[a].1.datapoint_count())
    });

    for idx in indices {
        let dropped = resources[idx]
            .1
            .drop_metrics(&format!("{POWERMAX_METRIC_PREFIX}volume_"));
        if dropped > 0 {
            resources[idx].1.drop_datapoints(
                "powermax_inventory_listed",
                "scrape_endpoint",
                EP_VOLUMES,
            );
            let w = format!(
                "The volumes of {} were left out of this collection: all of it is larger than one probe upload may be. Read this Unisphere less often, or connect its arrays through more than one Unisphere.",
                resources[idx].0.id
            );
            resources[idx].0.warnings.push(w.clone());
            warnings.push(w);
        }
        built = build_all(resources);
        size = serde_json::to_vec(&built)
            .map(|v| v.len())
            .unwrap_or(usize::MAX);
        if size <= max_payload_bytes {
            return Ok(built);
        }
    }

    Err(UnisphereError::Collection(ClassifiedStorageArrayError::new(
        StorageArrayCollectionErrorCode::PayloadTooLarge,
        format!(
            "The collection is {} MiB of metrics, more than one probe upload may be ({} MiB), even without its volumes.",
            (size as f64 / (1024.0 * 1024.0)).round() as u64,
            (max_payload_bytes as f64 / (1024.0 * 1024.0)).round() as u64
        ),
    )))
}

async fn connect_powermax(
    address_raw: &str,
    username: &str,
    password: &str,
    trusted_fingerprint: Option<&str>,
    deps: &StorageArrayPollerDeps,
) -> Result<(StorageArrayAddress, UnisphereClient, UnisphereVersion, u32), UnisphereError> {
    let address =
        normalize_storage_array_address(address_raw, POWERMAX_ADDRESS_SHAPE).map_err(|msg| {
            UnisphereError::Collection(ClassifiedStorageArrayError::new(
                StorageArrayCollectionErrorCode::InvalidAddress,
                msg,
            ))
        })?;
    let pinned = (deps.resolve)(address.host.clone(), address.port)
        .await
        .map_err(UnisphereError::Transport)?;
    let transport = (deps.create_transport)(
        &address,
        pinned,
        trusted_fingerprint.map(ToString::to_string),
    );
    let mut client = UnisphereClient::new(transport, username, password, &deps.scope_version);
    let version = read_version(&client, &address, username).await?;
    let api_version = pick_api_version(&version)?;
    client.set_api_version(api_version);
    Ok((address, client, version, api_version))
}

/// Executes a Dell PowerMax collection job (`PowerMaxPoller.collect`).
pub async fn collect_powermax(
    job: &StorageArrayCollectionJob,
    alert_cache: &PowerMaxAlertCache,
    deps: &StorageArrayPollerDeps,
) -> StorageArrayCollectionReport {
    let started_at = (deps.now)();
    let timeout = deps
        .collection_timeout
        .unwrap_or(DEFAULT_COLLECTION_TIMEOUT);
    let normalized = normalize_storage_array_address(&job.address, POWERMAX_ADDRESS_SHAPE).ok();

    let fut = async {
        let (address, client, version, api_version) = connect_powermax(
            &job.address,
            &job.username,
            &job.password,
            job.trusted_certificate_fingerprint.as_deref(),
            deps,
        )
        .await?;

        let mut arrays: Vec<StorageArrayCollectionArraySummary> = Vec::new();
        let mut forbidden: BTreeMap<String, ClassifiedStorageArrayError> = BTreeMap::new();
        let mut resources: Vec<(StorageArrayCollectionArraySummary, StorageArrayOtlpResource)> =
            Vec::new();
        let mut warnings: Vec<String> = Vec::new();

        for sym_id in list_arrays(&client, &address, &job.username).await? {
            let Some(details) = read_array_details_or_skip(
                &client,
                &sym_id,
                &job.username,
                &mut arrays,
                &mut forbidden,
            )
            .await?
            else {
                continue;
            };
            let mut entry = array_summary_from_details(&sym_id, &details);
            if !entry.is_local {
                arrays.push(entry);
                continue;
            }
            let reading = read_one_array(
                &client,
                &address,
                api_version,
                &sym_id,
                &details,
                alert_cache,
                deps,
            )
            .await?;
            entry.is_performance_collected = Some(reading.registration.diagnostic);
            entry.is_realtime_collected = Some(reading.registration.realtime);
            entry.realtime_objects = Some(
                reading
                    .registration
                    .realtime_storage_groups
                    .iter()
                    .take(MAX_REALTIME_STORAGE_GROUPS)
                    .cloned()
                    .collect(),
            );
            entry.counts = powermax_counts(&reading);
            entry.warnings.extend(reading.warnings.iter().cloned());
            entry.is_collected = true;
            let otlp =
                build_powermax_otlp(&reading, &version.version, started_at.timestamp_millis());
            arrays.push(entry.clone());
            resources.push((entry, otlp));
        }

        assert_some_local_array(&arrays, &forbidden)?;
        if api_version < UNISPHERE_API_VERSION_WITH_HARDWARE {
            warnings.push(format!(
                "Unisphere {} lists no ports or SRDF groups for a read-only account. Upgrade to Unisphere for PowerMax 10.3 or later to see them.",
                version.version
            ));
        }

        let resource_metrics = fit_into_one_upload(
            &mut resources,
            &mut warnings,
            &deps.scope_version,
            deps.max_payload_bytes,
        )?;
        // Propagate any trim warnings added to resource summaries back to `arrays`.
        for (res_summary, _) in &resources {
            if let Some(a) = arrays.iter_mut().find(|a| a.id == res_summary.id) {
                a.warnings = res_summary.warnings.clone();
            }
        }
        let datapoint_count: usize = resources.iter().map(|(_, r)| r.datapoint_count()).sum();

        Ok::<_, UnisphereError>((
            resource_metrics,
            StorageArrayCollectionSummary {
                server_product_name: Some(SERVER_PRODUCT_NAME.to_string()),
                server_version: Some(version.version),
                api_version: Some(api_version.to_string()),
                arrays,
                resource_count: Some(resources.len()),
                datapoint_count: Some(datapoint_count),
                warnings,
            },
        ))
    };

    let outcome = match tokio::time::timeout(timeout, fut).await {
        Ok(res) => res,
        Err(_) => {
            let where_str = normalized
                .as_ref()
                .map(|a| format!("{}:{}", a.host, a.port))
                .unwrap_or_else(|| job.address.clone());
            Err(UnisphereError::Collection(ClassifiedStorageArrayError::new(
                StorageArrayCollectionErrorCode::TimedOut,
                format!(
                    "The collection of Unisphere at {where_str} took longer than {} seconds. Unisphere may be overloaded: read it every 10 minutes, or check its health.",
                    timeout.as_secs()
                ),
            )))
        }
    };

    let duration_in_ms = ((deps.now)() - started_at).num_milliseconds().max(0) as u64;
    match outcome {
        Ok((resource_metrics, summary)) => StorageArrayCollectionReport {
            storage_array_connection_id: job.storage_array_connection_id.clone(),
            settings_version: job.settings_version,
            collected_at: started_at.to_rfc3339_opts(SecondsFormat::Millis, true),
            status: "Succeeded".to_string(),
            error_code: None,
            error_message: None,
            presented_certificate: None,
            summary: Some(summary),
            resource_metrics: Some(resource_metrics),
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

/// Executes a Dell PowerMax connection test (`PowerMaxPoller.test`).
pub async fn test_powermax(
    job: &StorageArrayConnectionTestJob,
    deps: &StorageArrayPollerDeps,
) -> StorageArrayConnectionTestReport {
    let started_at = (deps.now)();
    let timeout = deps.test_timeout.unwrap_or(DEFAULT_TEST_TIMEOUT);
    let normalized = normalize_storage_array_address(&job.address, POWERMAX_ADDRESS_SHAPE).ok();

    let fut = async {
        let (address, client, version, api_version) = connect_powermax(
            &job.address,
            &job.username,
            &job.password,
            job.trusted_certificate_fingerprint.as_deref(),
            deps,
        )
        .await?;

        let mut arrays: Vec<StorageArrayCollectionArraySummary> = Vec::new();
        let mut forbidden: BTreeMap<String, ClassifiedStorageArrayError> = BTreeMap::new();
        let mut warnings: Vec<String> = Vec::new();

        for sym_id in list_arrays(&client, &address, &job.username).await? {
            let Some(details) = read_array_details_or_skip(
                &client,
                &sym_id,
                &job.username,
                &mut arrays,
                &mut forbidden,
            )
            .await?
            else {
                continue;
            };
            let mut entry = array_summary_from_details(&sym_id, &details);
            if !entry.is_local {
                arrays.push(entry);
                continue;
            }
            let reg = read_registration_or_warn(&client, &sym_id, &mut entry.warnings).await?;
            entry.is_performance_collected = Some(reg.diagnostic);
            entry.is_realtime_collected = Some(reg.realtime);
            entry.realtime_objects = Some(
                reg.realtime_storage_groups
                    .iter()
                    .take(MAX_REALTIME_STORAGE_GROUPS)
                    .cloned()
                    .collect(),
            );

            let max_items = if api_version >= UNISPHERE_API_VERSION_WITH_HARDWARE {
                1
            } else {
                usize::MAX
            };
            for (kind, obj_type, filter, label) in [
                (KIND_STORAGE_GROUP, "storage-groups", None, "storage groups"),
                (
                    RESOURCE_KIND_VOLUME,
                    "volumes",
                    Some(VOLUME_FILTER),
                    "volumes",
                ),
            ] {
                match client
                    .list_enhanced(&sym_id, obj_type, &["id"], filter, 1, max_items)
                    .await
                {
                    Ok(page) => {
                        entry.counts.insert(kind.to_string(), page.total);
                    }
                    Err(err) => {
                        if err.is_fatal() {
                            return Err(err);
                        }
                        entry.warnings.push(format!(
                            "The account could not count the {label} of {sym_id}: {}",
                            err.describe()
                        ));
                    }
                }
            }

            if reg.diagnostic == Some(true) {
                match client.list_performance_categories(&sym_id).await {
                    Ok(_) => {}
                    Err(err) => {
                        if err.is_fatal() {
                            return Err(err);
                        }
                        if err.is_status(&[403]) {
                            entry.warnings.push(format!(
                                "The account may not read the performance of {sym_id}. Give the Unisphere user the PerfMonitor role, as well as Monitor."
                            ));
                        } else {
                            entry.warnings.push(format!(
                                "Unisphere did not answer the performance of {sym_id}: {}",
                                err.describe()
                            ));
                        }
                    }
                }
            } else if reg.diagnostic == Some(false) {
                entry.warnings.push(format!(
                    "Performance collection is off for {sym_id}: turn it on in Unisphere at Settings > Performance > System Registrations (Diagnostic). Until then, its inventory and alerts are collected, its performance is not."
                ));
            }
            arrays.push(entry);
        }

        assert_some_local_array(&arrays, &forbidden)?;
        if api_version < UNISPHERE_API_VERSION_WITH_HARDWARE {
            warnings.push(format!(
                "Unisphere {} lists no ports or SRDF groups for a read-only account. Upgrade to Unisphere for PowerMax 10.3 or later to see them; directors, storage groups, volumes and performance are read either way.",
                version.version
            ));
        }

        Ok::<_, UnisphereError>(StorageArrayCollectionSummary {
            server_product_name: Some(SERVER_PRODUCT_NAME.to_string()),
            server_version: Some(version.version),
            api_version: Some(api_version.to_string()),
            arrays,
            resource_count: None,
            datapoint_count: None,
            warnings,
        })
    };

    let outcome = match tokio::time::timeout(timeout, fut).await {
        Ok(res) => res,
        Err(_) => {
            let where_str = normalized
                .as_ref()
                .map(|a| format!("{}:{}", a.host, a.port))
                .unwrap_or_else(|| job.address.clone());
            Err(UnisphereError::Collection(ClassifiedStorageArrayError::new(
                StorageArrayCollectionErrorCode::TimedOut,
                format!(
                    "The test of Unisphere at {where_str} took longer than {} seconds. Unisphere may be overloaded: read it every 10 minutes, or check its health.",
                    timeout.as_secs()
                ),
            )))
        }
    };

    let duration_in_ms = ((deps.now)() - started_at).num_milliseconds().max(0) as u64;
    match outcome {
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
