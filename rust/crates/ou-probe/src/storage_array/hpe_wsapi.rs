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

mod otlp;
mod parsers;

use otlp::*;
use parsers::*;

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

/// The newest samples of System Reporter.
struct WsapiPerformance {
    by_volume: HashMap<String, WsapiVolumePerf>,
    array: Option<WsapiArrayPerf>,
    by_port: HashMap<String, WsapiPortPerf>,
    cpu_by_node: HashMap<String, f64>,
    peak_cpu_percent: Option<f64>,
}

impl WsapiPerformance {
    /// An answer without a single sample is no performance data.
    fn has_samples(&self) -> bool {
        self.array.is_some() || !self.by_port.is_empty() || self.peak_cpu_percent.is_some()
    }
}

/// Reads what System Reporter has measured. The `warnings` say what it did not give, and that
/// inventory and capacity `are_read` without it.
async fn read_performance(
    client: &HpeWsapiClient,
    warnings: &mut Vec<String>,
    are_read: &str,
) -> WsapiPerformance {
    let mut failures = Vec::new();
    let volumes = read_optional("System Reporter VLUN statistics", &mut failures, || {
        client.get_vlun_statistics()
    })
    .await;
    let ports = read_optional("System Reporter port statistics", &mut failures, || {
        client.get_object("/api/v1/systemreporter/attime/portstatistics/hires", true)
    })
    .await;
    let cpus = read_optional("System Reporter CPU statistics", &mut failures, || {
        client.get_object("/api/v1/systemreporter/attime/cpustatistics/hires", true)
    })
    .await;

    let (by_volume, array) = read_vlun_statistics(volumes.as_ref());
    let (cpu_by_node, peak_cpu_percent) = read_cpu_statistics(cpus.as_ref());
    let performance = WsapiPerformance {
        by_volume,
        array,
        by_port: read_port_statistics(ports.as_ref()),
        cpu_by_node,
        peak_cpu_percent,
    };
    if volumes.is_none() && ports.is_none() && cpus.is_none() {
        warnings.push(format!(
            "System Reporter performance endpoints were unavailable; inventory and capacity {are_read}."
        ));
        return performance;
    }
    warnings.append(&mut failures);
    if !performance.has_samples() {
        warnings.push(format!(
            "System Reporter returned no performance samples; inventory and capacity {are_read}. Check on the array that System Reporter is enabled."
        ));
    }
    performance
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

            let without = "were collected without performance charts";
            let performance = read_performance(&client, &mut array_warnings, without).await;
            let is_perf = performance.has_samples();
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
                    .filter_map(|item| read_volume(item, &performance.by_volume))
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
            let nodes = read_nodes(raw_nodes.as_deref(), &system, &performance.cpu_by_node);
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
                    .filter_map(|item| read_port(item, &performance.by_port))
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
                array_perf: performance.array,
                peak_cpu_percent: performance.peak_cpu_percent,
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
                counts.insert(
                    KIND_CPG.to_string(),
                    raw.iter().filter_map(read_cpg).count(),
                );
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

            let without = "will still be collected";
            let performance = read_performance(&client, &mut array_warnings, without).await;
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
                    is_performance_collected: Some(Some(performance.has_samples())),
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

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;

    #[derive(Debug)]
    struct FixedStatusTransport(u16);

    #[async_trait]
    impl StorageArrayTransport for FixedStatusTransport {
        async fn send(
            &self,
            _req: StorageArrayHttpRequest,
        ) -> Result<StorageArrayHttpResponse, StorageArrayTransportError> {
            Ok(StorageArrayHttpResponse {
                status: self.0,
                headers: BTreeMap::new(),
                body: r#"{"code":1,"desc":"denied"}"#.to_string(),
            })
        }
    }

    #[tokio::test]
    async fn read_system_required_maps_401_to_invalid_login_and_403_to_missing_role(
    ) -> Result<(), String> {
        let addr =
            normalize_storage_array_address("https://3par.local:8080", HPE_WSAPI_ADDRESS_SHAPE)?;

        let client_401 = HpeWsapiClient::new(Arc::new(FixedStatusTransport(401)), "18.8.0");
        let err_401 = read_system_required(&client_401, &addr, "reader")
            .await
            .err()
            .ok_or_else(|| "expected 401 error".to_string())?;
        assert!(matches!(
            err_401,
            WsapiError::Collection(ref c) if c.code == StorageArrayCollectionErrorCode::InvalidLogin
        ));

        let client_403 = HpeWsapiClient::new(Arc::new(FixedStatusTransport(403)), "18.8.0");
        let err_403 = read_system_required(&client_403, &addr, "reader")
            .await
            .err()
            .ok_or_else(|| "expected 403 error".to_string())?;
        assert!(matches!(
            err_403,
            WsapiError::Collection(ref c) if c.code == StorageArrayCollectionErrorCode::MissingRole
        ));
        Ok(())
    }
}
