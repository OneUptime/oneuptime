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

mod otlp;
mod parsers;

use otlp::*;
pub(crate) use parsers::sanitize_storage_identifier;
use parsers::*;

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

            finalize_nimble_collection(reading, counts, has_perf, array_warnings, started_ms, deps)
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

fn finalize_nimble_collection(
    reading: NimbleReading,
    counts: BTreeMap<String, usize>,
    has_perf: bool,
    mut array_warnings: Vec<String>,
    started_ms: i64,
    deps: &StorageArrayPollerDeps,
) -> Result<(Value, StorageArrayCollectionSummary), NimbleError> {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nimble_error_classify_handles_not_rest_api_and_transport_errors() {
        let addr =
            normalize_storage_array_address("https://nimble.local:5392", HPE_NIMBLE_ADDRESS_SHAPE)
                .ok();
        let not_api = NimbleError::NotRestApi("html page".to_string()).classify(
            addr.as_ref(),
            "https://nimble.local:5392",
            "admin",
        );
        assert_eq!(
            not_api.code,
            StorageArrayCollectionErrorCode::NotManagementServer
        );
        assert_eq!(not_api.message, "html page");

        let transport = NimbleError::Transport(StorageArrayTransportError::ConnectionTimedOut(
            "timed out".to_string(),
        ))
        .classify(addr.as_ref(), "https://nimble.local:5392", "admin");
        assert_eq!(
            transport.code,
            StorageArrayCollectionErrorCode::ConnectionTimedOut
        );
        assert!(transport.message.contains("nimble.local"));
    }
}
