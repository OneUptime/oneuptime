//! Direct XAPI JSON-RPC 2.0 + RRD collector and connection tester
//! (`packages/Probe/Utils/XcpNg/XapiClient.ts` and `XapiCollector.ts` at `9d77202ce4e`).

use crate::xcp_ng::address::{
    get_xapi_host_url, normalize_certificate_fingerprint, normalize_xcp_ng_address,
    to_xapi_address, XcpNgAddress, XcpNgConnectionType,
};
use crate::xcp_ng::errors::{
    classify_xcp_ng_error, XcpNgCollectionErrorCode, XcpNgCollectorError, XcpNgErrorContext,
};
use crate::xcp_ng::http::{
    read_header, read_json_body, xcp_ng_user_agent, XcpNgHttpRequest, XcpNgTransport,
    XcpNgTransportError, XCP_NG_RRD_TIMEOUT,
};
use crate::xcp_ng::openmetrics::OpenMetricsSample;
use crate::xcp_ng::otlp::{build_stale_markers, build_xcp_ng_otlp, summarize_pools, XcpNgTarget};
use crate::xcp_ng::xapi_metrics::{
    build_xapi_formatted_metrics, parse_xapi_datetime_str, to_openmetrics_samples, HostRrdText,
    XapiHostMetricsRecord, XapiHostRecord, XapiNetworkRecord, XapiPbdRecord, XapiPifRecord,
    XapiPoolRecord, XapiPoolSnapshot, XapiSrRecord, XapiVbdRecord, XapiVdiRecord, XapiVifRecord,
    XapiVmMetricsRecord, XapiVmRecord,
};
use crate::xcp_ng::xo_rest::{
    select_new_messages, XcpNgMessageWatermark, XcpNgPoolMessage, XcpNgPoolState,
};
use crate::xcp_ng::{
    format_size, get_collection_budget, XcpNgCollectionJob, XcpNgCollectionReport,
    XcpNgCollectionSummary, XcpNgCollectorDeps, XcpNgConnectionTestJob, XcpNgConnectionTestReport,
    XcpNgXapiAccountKind, XcpNgXapiAccountSummary, XcpNgXapiPoolHost,
    XCP_NG_MAX_MESSAGES_PER_COLLECTION,
};
use chrono::{DateTime, Datelike, SecondsFormat, Timelike, Utc};
use futures::stream::{self, StreamExt};
use parking_lot::Mutex;
use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// Default connection test timeout (`XAPI_TEST_TIME_IN_MS`: 2 minutes).
pub const XAPI_TEST_TIME: Duration = Duration::from_secs(120);
/// Maximum concurrent per-host `rrd_updates` fetches (`XAPI_RRD_CONCURRENCY`).
pub const XAPI_RRD_CONCURRENCY: usize = 5;
/// Lookback window for `/rrd_updates` (`XAPI_RRD_WINDOW_IN_SECONDS`: 120s).
pub const XAPI_RRD_WINDOW_SECS: i64 = 120;
/// Maximum open messages checked per collection (`XAPI_MAX_OPEN_MESSAGE_CHECKS`).
pub const XAPI_MAX_OPEN_MESSAGE_CHECKS: usize = 50;

const XAPI_NULL_REF: &str = "OpaqueRef:NULL";
const XAPI_ORIGINATOR: &str = "OneUptime";
const MAX_MESSAGE_BODY_LENGTH: usize = 2000;
const XAPI_READ_ONLY_ROLE_NAME: &str = "read-only";

/// Formats a UTC timestamp into XAPI JSON-RPC compact form (`"20261126T04:20:30Z"`).
pub fn format_xapi_date_time(dt: DateTime<Utc>) -> String {
    format!(
        "{:04}{:02}{:02}T{:02}:{:02}:{:02}Z",
        dt.year(),
        dt.month(),
        dt.day(),
        dt.hour(),
        dt.minute(),
        dt.second()
    )
}

/// Minimal XAPI JSON-RPC 2.0 + `/rrd_updates` client (`XapiClient`).
#[derive(Debug)]
pub struct XapiClient {
    transport: Arc<dyn XcpNgTransport>,
    user_agent: String,
    next_id: AtomicU64,
}

impl XapiClient {
    /// Creates a client backed by `transport`.
    pub fn new(transport: Arc<dyn XcpNgTransport>, probe_version: &str) -> Self {
        Self {
            transport,
            user_agent: xcp_ng_user_agent(probe_version),
            next_id: AtomicU64::new(1),
        }
    }

    /// Invokes one XAPI JSON-RPC 2.0 method on `POST /jsonrpc`.
    pub async fn call<T: DeserializeOwned>(
        &self,
        method: &str,
        params: Value,
    ) -> Result<T, XcpNgCollectorError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let mut headers = BTreeMap::new();
        headers.insert("User-Agent".to_string(), self.user_agent.clone());
        headers.insert("Accept".to_string(), "application/json".to_string());
        headers.insert("Content-Type".to_string(), "application/json".to_string());
        let body = json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params,
            "id": id,
        })
        .to_string();

        let resp = self
            .transport
            .send(XcpNgHttpRequest {
                method: "POST".to_string(),
                path: "/jsonrpc".to_string(),
                headers,
                body: Some(body),
            })
            .await?;

        if !(200..300).contains(&resp.status) {
            return Err(XcpNgCollectorError::NotXapi {
                message: format!("answered HTTP {} at /jsonrpc", resp.status),
                status: resp.status,
            });
        }
        let ct = read_header(&resp, "content-type");
        if !ct.contains("application/json") {
            let shown = if ct.is_empty() {
                "something that is not JSON"
            } else {
                ct
            };
            return Err(XcpNgCollectorError::NotXapi {
                message: format!(
                    "answered {shown} at /jsonrpc - XCP-ng 8.2 or later answers JSON-RPC"
                ),
                status: resp.status,
            });
        }
        let Some(json_val) = read_json_body(&resp) else {
            return Err(XcpNgCollectorError::NotXapi {
                message: "answered /jsonrpc with something that is not JSON-RPC".to_string(),
                status: resp.status,
            });
        };
        let Some(obj) = json_val.as_object() else {
            return Err(XcpNgCollectorError::NotXapi {
                message: "answered /jsonrpc with something that is not JSON-RPC".to_string(),
                status: resp.status,
            });
        };
        if let Some(err_val) = obj.get("error").filter(|v| !v.is_null()) {
            return Err(parse_xapi_error(err_val, method));
        }
        let Some(result) = obj.get("result") else {
            return Err(XcpNgCollectorError::NotXapi {
                message: "answered /jsonrpc with neither a result nor an error".to_string(),
                status: resp.status,
            });
        };
        serde_json::from_value(result.clone()).map_err(|e| XcpNgCollectorError::NotXapi {
            message: format!("answered {method} with an unexpected shape: {e}"),
            status: resp.status,
        })
    }

    /// Calls `session.login_with_password`.
    pub async fn login(
        &self,
        username: &str,
        password: &str,
    ) -> Result<String, XcpNgCollectorError> {
        self.call(
            "session.login_with_password",
            json!([username, password, "1.0", XAPI_ORIGINATOR]),
        )
        .await
    }

    /// Calls `session.logout`.
    pub async fn logout(&self, session: &str) -> Result<(), XcpNgCollectorError> {
        let _: Value = self.call("session.logout", json!([session])).await?;
        Ok(())
    }

    /// Calls `<class>.get_all_records` and decodes each entry tolerantly.
    pub async fn get_all_records<T: DeserializeOwned>(
        &self,
        session: &str,
        xapi_class: &str,
    ) -> Result<BTreeMap<String, T>, XcpNgCollectorError> {
        let raw: Value = self
            .call(&format!("{xapi_class}.get_all_records"), json!([session]))
            .await?;
        let Some(map) = raw.as_object() else {
            return Ok(BTreeMap::new());
        };
        let mut out = BTreeMap::new();
        for (k, v) in map {
            if let Ok(rec) = serde_json::from_value::<T>(v.clone()) {
                out.insert(k.clone(), rec);
            }
        }
        Ok(out)
    }

    /// Fetches `/rrd_updates?session_id=...&cf=AVERAGE&interval=60&start=...&host=true&json=true`.
    pub async fn get_rrd_updates(
        &self,
        session: &str,
        start_seconds: i64,
    ) -> Result<String, XcpNgCollectorError> {
        let mut headers = BTreeMap::new();
        headers.insert("User-Agent".to_string(), self.user_agent.clone());
        headers.insert("Accept".to_string(), "application/json".to_string());
        let encoded_session: String =
            percent_encoding::utf8_percent_encode(session, percent_encoding::NON_ALPHANUMERIC)
                .to_string();
        let path = format!(
            "/rrd_updates?session_id={encoded_session}&cf=AVERAGE&interval=60&start={start_seconds}&host=true&json=true"
        );
        let resp = self
            .transport
            .send(XcpNgHttpRequest {
                method: "GET".to_string(),
                path,
                headers,
                body: None,
            })
            .await?;
        if resp.status != 200 {
            return Err(XcpNgCollectorError::NotXapi {
                message: format!("answered HTTP {} at /rrd_updates", resp.status),
                status: resp.status,
            });
        }
        Ok(resp.body)
    }
}

fn parse_xapi_error(val: &Value, method: &str) -> XcpNgCollectorError {
    if let Some(arr) = val.as_array() {
        let code = arr
            .first()
            .and_then(Value::as_str)
            .unwrap_or("UNKNOWN")
            .to_string();
        let params: Vec<String> = arr
            .iter()
            .skip(1)
            .map(|p| {
                p.as_str()
                    .map(ToString::to_string)
                    .unwrap_or_else(|| p.to_string())
            })
            .collect();
        return XcpNgCollectorError::XapiFault {
            code,
            params,
            method: method.to_string(),
        };
    }
    let obj = val.as_object();
    let code = obj
        .and_then(|o| o.get("message").or_else(|| o.get("code")))
        .map(|v| {
            v.as_str()
                .map(ToString::to_string)
                .unwrap_or_else(|| v.to_string())
        })
        .unwrap_or_else(|| "UNKNOWN".to_string());
    let params = obj
        .and_then(|o| o.get("data"))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(|p| {
                    p.as_str()
                        .map(ToString::to_string)
                        .unwrap_or_else(|| p.to_string())
                })
                .collect()
        })
        .unwrap_or_default();
    XcpNgCollectorError::XapiFault {
        code,
        params,
        method: method.to_string(),
    }
}

#[derive(Debug, Clone)]
struct XapiCandidate {
    address: XcpNgAddress,
    trusted_fingerprint: Option<String>,
    is_entered: bool,
}

struct OpenedSession {
    client: Arc<XapiClient>,
    candidate: XapiCandidate,
    session: String,
}

#[derive(Debug, Clone)]
struct XapiLastRead {
    untimed_series: HashMap<String, OpenMetricsSample>,
    target: XcpNgTarget,
}

/// In-memory per-connection staleness tracker for XAPI collections (#11318).
#[derive(Debug, Default, Clone)]
pub struct XapiCollectorState {
    inner: Arc<Mutex<HashMap<String, XapiLastRead>>>,
}

impl XapiCollectorState {
    /// Creates an empty state map.
    pub fn new() -> Self {
        Self::default()
    }

    fn take_stale_markers(
        &self,
        connection_id: &str,
        failed_at_ms: i64,
        scope_version: &str,
    ) -> Option<Vec<Value>> {
        let last = self.inner.lock().remove(connection_id)?;
        if last.untimed_series.is_empty() {
            return None;
        }
        let stale = build_stale_markers(
            &last.untimed_series,
            failed_at_ms,
            &last.target,
            scope_version,
        );
        (stale.resource_count > 0).then_some(stale.resource_metrics)
    }
}

fn get_known_host_candidate(
    entered: &XcpNgAddress,
    trusted_fingerprint: Option<&str>,
    pool_hosts: &[XcpNgXapiPoolHost],
    raw_address: Option<&str>,
) -> Option<XapiCandidate> {
    let address = to_xapi_address(raw_address?)?;
    if address.endpoint_key() == entered.endpoint_key() {
        return Some(XapiCandidate {
            address: entered.clone(),
            trusted_fingerprint: trusted_fingerprint.map(ToString::to_string),
            is_entered: true,
        });
    }
    let host = pool_hosts.iter().find(|candidate| {
        to_xapi_address(&candidate.address)
            .is_some_and(|a| a.endpoint_key() == address.endpoint_key())
    })?;
    let fp = normalize_certificate_fingerprint(&host.certificate_fingerprint)?;
    Some(XapiCandidate {
        address,
        trusted_fingerprint: Some(fp),
        is_entered: false,
    })
}

fn get_xapi_candidates(
    entered: &XcpNgAddress,
    trusted_fingerprint: Option<&str>,
    master_address: Option<&str>,
    pool_hosts: &[XcpNgXapiPoolHost],
) -> Vec<XapiCandidate> {
    let mut candidates = Vec::new();
    let mut seen = HashSet::new();
    let mut push = |cand: Option<XapiCandidate>| {
        if let Some(c) = cand {
            if seen.insert(c.address.endpoint_key()) {
                candidates.push(c);
            }
        }
    };
    push(get_known_host_candidate(
        entered,
        trusted_fingerprint,
        pool_hosts,
        master_address,
    ));
    push(Some(XapiCandidate {
        address: entered.clone(),
        trusted_fingerprint: trusted_fingerprint.map(ToString::to_string),
        is_entered: true,
    }));
    for host in pool_hosts {
        push(get_known_host_candidate(
            entered,
            trusted_fingerprint,
            pool_hosts,
            Some(&host.address),
        ));
    }
    candidates
}

async fn open_xapi_session(
    candidates: Vec<XapiCandidate>,
    username: &str,
    password: &str,
    pool_hosts: &[XcpNgXapiPoolHost],
    deps: &XcpNgCollectorDeps,
) -> Result<OpenedSession, XcpNgCollectorError> {
    let entered = candidates
        .iter()
        .find(|c| c.is_entered)
        .or_else(|| candidates.first())
        .cloned()
        .ok_or_else(|| {
            XcpNgCollectorError::decision(
                XcpNgCollectionErrorCode::Internal,
                "No host of the pool answered.",
            )
        })?;

    let mut queue: VecDeque<XapiCandidate> = candidates.into();
    let mut tried = HashSet::new();
    let mut first_error: Option<XcpNgCollectorError> = None;
    let mut unknown_master: Option<(XapiCandidate, String)> = None;

    while let Some(candidate) = queue.pop_front() {
        let key = candidate.address.endpoint_key();
        if !tried.insert(key.clone()) {
            continue;
        }
        let attempt: Result<OpenedSession, XcpNgCollectorError> = async {
            let pinned = (deps.resolve)(
                &candidate.address.host,
                candidate.address.port,
                "the pool master",
            )
            .await?;
            let transport = (deps.create_transport)(
                &candidate.address,
                pinned,
                candidate.trusted_fingerprint.clone(),
                None,
            );
            let client = Arc::new(XapiClient::new(transport, &deps.scope_version));
            let session = client.login(username, password).await?;
            Ok(OpenedSession {
                client,
                candidate: candidate.clone(),
                session,
            })
        }
        .await;

        match attempt {
            Ok(opened) => return Ok(opened),
            Err(err) => {
                if let XcpNgCollectorError::XapiFault {
                    ref code,
                    ref params,
                    ..
                } = err
                {
                    if code == "HOST_IS_SLAVE" {
                        let master = params.first().cloned().unwrap_or_default();
                        if let Some(master_cand) = get_known_host_candidate(
                            &entered.address,
                            entered.trusted_fingerprint.as_deref(),
                            pool_hosts,
                            Some(&master),
                        ) {
                            if !tried.contains(&master_cand.address.endpoint_key()) {
                                queue.push_front(master_cand);
                            } else if unknown_master.is_none() {
                                unknown_master = Some((candidate, master));
                            }
                        } else if unknown_master.is_none() {
                            unknown_master = Some((candidate, master));
                        }
                        continue;
                    }
                    if code == "SESSION_AUTHENTICATION_FAILED" {
                        return Err(XcpNgCollectorError::decision(
                            XcpNgCollectionErrorCode::InvalidLogin,
                            format!(
                                "XAPI at {key} refused the login for {username}: the user name or password is wrong. An Active Directory user is written with its domain, such as EXAMPLE\\oneuptime."
                            ),
                        ));
                    }
                    return Err(err);
                }

                if candidate.is_entered
                    && matches!(
                        err,
                        XcpNgCollectorError::Transport(
                            XcpNgTransportError::CertificateUntrusted { .. }
                                | XcpNgTransportError::CertificateChanged { .. }
                        ) | XcpNgCollectorError::NotXapi { .. }
                    )
                {
                    return Err(err);
                }

                if first_error.is_none() {
                    first_error = Some(err);
                }
            }
        }
    }

    if let Some((from, master)) = unknown_master {
        let master_label = if master.is_empty() {
            "an address XAPI did not give"
        } else {
            master.as_str()
        };
        return Err(XcpNgCollectorError::decision(
            XcpNgCollectionErrorCode::NotPoolMaster,
            format!(
                "{} is a member of the pool, not its master. The pool master is at {master_label}: enter that address and test again.",
                from.address.host
            ),
        ));
    }

    Err(first_error.unwrap_or_else(|| {
        XcpNgCollectorError::decision(
            XcpNgCollectionErrorCode::ConnectionFailed,
            "No host of the pool answered.",
        )
    }))
}

async fn read_account(
    client: &XapiClient,
    session: &str,
    username: &str,
    warnings: &mut Vec<String>,
) -> XcpNgXapiAccountSummary {
    let outcome: Result<XcpNgXapiAccountSummary, XcpNgCollectorError> = async {
        let is_local_superuser: bool = client
            .call("session.get_is_local_superuser", json!([session, session]))
            .await?;
        if is_local_superuser {
            return Ok(XcpNgXapiAccountSummary {
                kind: XcpNgXapiAccountKind::Root,
                name: username.to_string(),
                roles: Vec::new(),
            });
        }

        let subject: String = client
            .call("session.get_subject", json!([session, session]))
            .await?;
        let name = client
            .call::<String>("session.get_auth_user_name", json!([session, session]))
            .await
            .ok()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| username.to_string());

        let role_refs: Vec<String> = if !subject.is_empty() && subject != XAPI_NULL_REF {
            client
                .call("subject.get_roles", json!([session, subject]))
                .await?
        } else {
            Vec::new()
        };
        let mut roles = Vec::new();
        for role_ref in role_refs.into_iter().take(20) {
            let label: String = client
                .call("role.get_name_label", json!([session, role_ref]))
                .await?;
            roles.push(label);
        }

        let normalized: Vec<String> = roles
            .iter()
            .map(|r| r.trim().to_ascii_lowercase())
            .filter(|r| !r.is_empty())
            .collect();
        let kind =
            if !normalized.is_empty() && normalized.iter().all(|r| r == XAPI_READ_ONLY_ROLE_NAME) {
                XcpNgXapiAccountKind::ReadOnly
            } else {
                XcpNgXapiAccountKind::Elevated
            };
        Ok(XcpNgXapiAccountSummary { kind, name, roles })
    }
    .await;

    match outcome {
        Ok(acc) => acc,
        Err(err) => {
            warnings.push(format!(
                "XAPI did not say which roles {username} holds ({err})."
            ));
            XcpNgXapiAccountSummary {
                kind: if username.trim().eq_ignore_ascii_case("root") {
                    XcpNgXapiAccountKind::Root
                } else {
                    XcpNgXapiAccountKind::Elevated
                },
                name: username.to_string(),
                roles: Vec::new(),
            }
        }
    }
}

#[derive(Debug, Default, Deserialize)]
struct XapiCertificateRecord {
    #[serde(default)]
    host: String,
    #[serde(rename = "type", default)]
    cert_type: String,
    #[serde(default)]
    fingerprint: String,
    #[serde(default)]
    fingerprint_sha256: String,
}

struct PoolRecords {
    snapshot: XapiPoolSnapshot,
    fingerprints: HashMap<String, String>,
}

async fn read_pool_records(
    client: &XapiClient,
    session: &str,
    warnings: &mut Vec<String>,
) -> Result<PoolRecords, XcpNgCollectorError> {
    let (pools, hosts, host_metrics, vms, vm_metrics, srs, pbds, vdis, vbds, vifs, pifs, networks) =
        tokio::try_join!(
            client.get_all_records::<XapiPoolRecord>(session, "pool"),
            client.get_all_records::<XapiHostRecord>(session, "host"),
            client.get_all_records::<XapiHostMetricsRecord>(session, "host_metrics"),
            client.get_all_records::<XapiVmRecord>(session, "VM"),
            client.get_all_records::<XapiVmMetricsRecord>(session, "VM_metrics"),
            client.get_all_records::<XapiSrRecord>(session, "SR"),
            client.get_all_records::<XapiPbdRecord>(session, "PBD"),
            client.get_all_records::<XapiVdiRecord>(session, "VDI"),
            client.get_all_records::<XapiVbdRecord>(session, "VBD"),
            client.get_all_records::<XapiVifRecord>(session, "VIF"),
            client.get_all_records::<XapiPifRecord>(session, "PIF"),
            client.get_all_records::<XapiNetworkRecord>(session, "network"),
        )?;

    let mut fingerprints = HashMap::new();
    match client
        .get_all_records::<XapiCertificateRecord>(session, "Certificate")
        .await
    {
        Ok(certs) => {
            for cert in certs.values() {
                let kind = if cert.cert_type.is_empty() {
                    "host"
                } else {
                    cert.cert_type.as_str()
                };
                if kind != "host" || cert.host.is_empty() {
                    continue;
                }
                let raw_fp = if !cert.fingerprint_sha256.is_empty() {
                    cert.fingerprint_sha256.as_str()
                } else {
                    cert.fingerprint.as_str()
                };
                if let Some(fp) = normalize_certificate_fingerprint(raw_fp) {
                    fingerprints.insert(cert.host.clone(), fp);
                }
            }
        }
        Err(err) => {
            warnings.push(format!(
                "XAPI listed no host certificates ({err}): only the pool master's own metrics are read. XCP-ng 8.2 or later lists them."
            ));
        }
    }

    Ok(PoolRecords {
        snapshot: XapiPoolSnapshot {
            pools,
            hosts,
            host_metrics,
            vms,
            vm_metrics,
            srs,
            pbds,
            vdis,
            vbds,
            vifs,
            pifs,
            networks,
            rrds: Vec::new(),
            now_seconds: 0,
        },
        fingerprints,
    })
}

fn describe_pool_state(
    pool: &XapiPoolRecord,
    hosts: &BTreeMap<String, XapiHostRecord>,
) -> XcpNgPoolState {
    let master_host_uuid = hosts
        .get(&pool.master)
        .filter(|h| !h.uuid.is_empty())
        .map(|h| h.uuid.to_ascii_lowercase());
    XcpNgPoolState {
        pool_id: pool.uuid.to_ascii_lowercase(),
        ha_enabled: pool.ha_enabled == Some(true),
        ha_host_failures_to_tolerate: pool.ha_host_failures_to_tolerate,
        ha_plan_exists_for: pool.ha_plan_exists_for,
        ha_overcommitted: pool.ha_overcommitted,
        master_host_uuid,
    }
}

fn describe_pool_hosts(records: &PoolRecords) -> Vec<XcpNgXapiPoolHost> {
    let master_ref = records
        .snapshot
        .pools
        .values()
        .next()
        .map(|p| p.master.as_str())
        .unwrap_or("");
    let mut hosts: Vec<XcpNgXapiPoolHost> = records
        .snapshot
        .hosts
        .iter()
        .map(|(r, h)| XcpNgXapiPoolHost {
            uuid: h.uuid.clone(),
            name: h.name_label.clone(),
            address: h.address.clone(),
            certificate_fingerprint: records.fingerprints.get(r).cloned().unwrap_or_default(),
            is_master: r == master_ref,
        })
        .collect();
    hosts.sort_by(|a, b| a.uuid.cmp(&b.uuid));
    hosts
}

async fn read_rrds(
    opened: &OpenedSession,
    records: &PoolRecords,
    start_seconds: i64,
    deps: &XcpNgCollectorDeps,
    warnings: &mut Vec<String>,
) -> Vec<HostRrdText> {
    let master_ref = records
        .snapshot
        .pools
        .values()
        .next()
        .map(|p| p.master.clone())
        .unwrap_or_default();

    let live_hosts: Vec<(String, XapiHostRecord)> = records
        .snapshot
        .hosts
        .iter()
        .filter(|(_, h)| {
            records
                .snapshot
                .host_metrics
                .get(&h.metrics)
                .is_some_and(|m| m.live)
        })
        .map(|(r, h)| (r.clone(), h.clone()))
        .collect();

    let results: Vec<Result<HostRrdText, String>> = stream::iter(live_hosts)
        .map(|(host_ref, host)| {
            let is_master = host_ref == master_ref;
            let master_client = Arc::clone(&opened.client);
            let session = opened.session.clone();
            let fp = records.fingerprints.get(&host_ref).cloned();
            async move {
                let host_label = if host.name_label.is_empty() {
                    host.uuid.clone()
                } else {
                    host.name_label.clone()
                };
                let client = if is_master {
                    master_client
                } else {
                    let Some(url) = get_xapi_host_url(&host.address) else {
                        let shown = if host.address.is_empty() {
                            "none"
                        } else {
                            host.address.as_str()
                        };
                        return Err(format!(
                            "{host_label} has no address the probe may connect to ({shown}): its metrics and its VMs' are left out."
                        ));
                    };
                    let Some(fingerprint) = fp else {
                        return Err(format!(
                            "The pool lists no certificate for {host_label}: its metrics and its VMs' are left out."
                        ));
                    };
                    let Ok(addr) = normalize_xcp_ng_address(&url, XcpNgConnectionType::Xapi) else {
                        return Err(format!(
                            "{host_label} has no address the probe may connect to ({}): its metrics and its VMs' are left out.",
                            host.address
                        ));
                    };
                    let pinned = (deps.resolve)(&addr.host, addr.port, "the pool master")
                        .await
                        .map_err(|e| {
                            format!("{host_label} did not answer for its metrics ({e}): its metrics and its VMs' are left out this time.")
                        })?;
                    let transport = (deps.create_transport)(
                        &addr,
                        pinned,
                        Some(fingerprint),
                        Some(XCP_NG_RRD_TIMEOUT),
                    );
                    Arc::new(XapiClient::new(transport, &deps.scope_version))
                };

                let text = client
                    .get_rrd_updates(&session, start_seconds)
                    .await
                    .map_err(|e| {
                        format!("{host_label} did not answer for its metrics ({e}): its metrics and its VMs' are left out this time.")
                    })?;
                Ok(HostRrdText {
                    host_uuid: host.uuid,
                    text,
                })
            }
        })
        .buffer_unordered(XAPI_RRD_CONCURRENCY)
        .collect()
        .await;

    let mut rrds = Vec::new();
    for res in results {
        match res {
            Ok(rrd) => rrds.push(rrd),
            Err(w) => warnings.push(w),
        }
    }
    rrds.sort_by(|a, b| a.host_uuid.cmp(&b.host_uuid));
    rrds
}

#[derive(Debug, Default, Deserialize)]
struct XapiMessageRecord {
    #[serde(default)]
    uuid: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    priority: Value,
    #[serde(default)]
    cls: String,
    #[serde(default)]
    obj_uuid: String,
    #[serde(default)]
    timestamp: String,
    #[serde(default)]
    body: String,
}

async fn read_messages(
    client: &XapiClient,
    session: &str,
    pool_id: &str,
    master_ref: &str,
    watermark: Option<&XcpNgMessageWatermark>,
    now: DateTime<Utc>,
    warnings: &mut Vec<String>,
) -> (Vec<XcpNgPoolMessage>, XcpNgMessageWatermark) {
    let Some(wm) = watermark else {
        let start = client
            .call::<String>("host.get_servertime", json!([session, master_ref]))
            .await
            .ok()
            .and_then(|s| parse_xapi_datetime_str(&s))
            .unwrap_or(now);
        return (
            Vec::new(),
            XcpNgMessageWatermark {
                read_until: start.to_rfc3339_opts(SecondsFormat::Millis, true),
                uuids_at_read_until: Vec::new(),
            },
        );
    };

    let since = DateTime::parse_from_rfc3339(&wm.read_until)
        .map(|dt| dt.with_timezone(&Utc) - chrono::Duration::seconds(1))
        .unwrap_or(now);

    let raw_res = client
        .call::<Value>(
            "message.get_since",
            json!([session, format_xapi_date_time(since)]),
        )
        .await;
    match raw_res {
        Ok(val) => {
            let mut received = Vec::new();
            if let Some(map) = val.as_object() {
                for entry in map.values() {
                    let Ok(rec) = serde_json::from_value::<XapiMessageRecord>(entry.clone()) else {
                        continue;
                    };
                    if rec.uuid.is_empty() || rec.name.is_empty() {
                        continue;
                    }
                    let Some(ts) = parse_xapi_datetime_str(&rec.timestamp) else {
                        continue;
                    };
                    let prio = rec
                        .priority
                        .as_u64()
                        .or_else(|| rec.priority.as_str().and_then(|s| s.trim().parse().ok()))
                        .and_then(|n| u8::try_from(n).ok())
                        .filter(|&n| (1..=5).contains(&n))
                        .unwrap_or(5);
                    let body = if rec.body.chars().count() > MAX_MESSAGE_BODY_LENGTH {
                        let prefix: String =
                            rec.body.chars().take(MAX_MESSAGE_BODY_LENGTH - 1).collect();
                        format!("{prefix}…")
                    } else {
                        rec.body
                    };
                    received.push(XcpNgPoolMessage {
                        uuid: rec.uuid,
                        pool_id: pool_id.to_string(),
                        name: rec.name,
                        priority: prio,
                        object_class: rec.cls,
                        object_uuid: rec.obj_uuid,
                        timestamp: ts.to_rfc3339_opts(SecondsFormat::Millis, true),
                        body,
                    });
                }
            }
            select_new_messages(wm, received, XCP_NG_MAX_MESSAGES_PER_COLLECTION)
        }
        Err(err) => {
            warnings.push(format!(
                "The pool's messages could not be read ({err}); they are read again next time."
            ));
            (Vec::new(), wm.clone())
        }
    }
}

async fn find_cleared_xapi_messages(
    client: &XapiClient,
    session: &str,
    open_ids: &[String],
) -> Vec<String> {
    let mut unique = Vec::new();
    for id in open_ids {
        if !unique.contains(id) {
            unique.push(id.clone());
        }
    }
    let mut cleared = Vec::new();
    for id in unique.into_iter().take(XAPI_MAX_OPEN_MESSAGE_CHECKS) {
        match client
            .call::<Value>("message.get_by_uuid", json!([session, id]))
            .await
        {
            Ok(_) => {}
            Err(XcpNgCollectorError::XapiFault { ref code, .. }) if code == "UUID_INVALID" => {
                cleared.push(id);
            }
            Err(_) => break,
        }
    }
    cleared
}

fn describe_master(summary: &mut XcpNgCollectionSummary, master: Option<&XapiHostRecord>) {
    let Some(m) = master else { return };
    if !m.name_label.is_empty() {
        summary.master_host_name = Some(m.name_label.clone());
    }
    if let Some(v) = m
        .software_version
        .get("product_brand")
        .filter(|s| !s.is_empty())
    {
        summary.product_name = Some(v.clone());
    }
    if let Some(v) = m
        .software_version
        .get("product_version")
        .filter(|s| !s.is_empty())
    {
        summary.product_version = Some(v.clone());
    }
    if let Some(v) = m.software_version.get("xapi").filter(|s| !s.is_empty()) {
        summary.xapi_version = Some(v.clone());
    }
}

/// Direct XAPI JSON-RPC + RRD collector & connection tester (`XapiCollector`).
#[derive(Debug)]
pub struct XapiCollector;

impl XapiCollector {
    /// Collects one XAPI pool, attaching stale markers on failure (#11318).
    pub async fn collect_with_deps(
        job: &XcpNgCollectionJob,
        state_store: &XapiCollectorState,
        deps: &XcpNgCollectorDeps,
    ) -> XcpNgCollectionReport {
        let mut report = Self::read(job, state_store, deps).await;
        if report.status == "Failed" {
            let failed_at_ms = DateTime::parse_from_rfc3339(&report.collected_at)
                .map(|dt| dt.timestamp_millis())
                .unwrap_or_else(|_| (deps.now)().timestamp_millis());
            if let Some(markers) = state_store.take_stale_markers(
                &job.xcp_ng_connection_id,
                failed_at_ms,
                &deps.scope_version,
            ) {
                report.resource_metrics = Some(markers);
            }
        }
        report
    }

    async fn read(
        job: &XcpNgCollectionJob,
        state_store: &XapiCollectorState,
        deps: &XcpNgCollectorDeps,
    ) -> XcpNgCollectionReport {
        let started_at = (deps.now)();
        let mut report = XcpNgCollectionReport {
            xcp_ng_connection_id: job.xcp_ng_connection_id.clone(),
            settings_version: job.settings_version,
            collected_at: started_at.to_rfc3339_opts(SecondsFormat::Millis, true),
            status: "Failed".to_string(),
            error_code: None,
            error_message: None,
            presented_certificate: None,
            summary: None,
            duration_in_ms: 0,
            resource_metrics: None,
            xapi_pool_id: None,
            xapi_master_address: None,
            xapi_pool_hosts: None,
            messages: None,
            message_watermark: None,
            pool_states: None,
            xapi_cleared_message_ids: None,
            events: None,
        };

        let entered = match normalize_xcp_ng_address(&job.address, XcpNgConnectionType::Xapi) {
            Ok(addr) => addr,
            Err(err) => {
                report.error_code = Some(XcpNgCollectionErrorCode::InvalidAddress);
                report.error_message = Some(err);
                return Self::finish(report, started_at, deps);
            }
        };

        let (Some(username), Some(password)) = (
            job.username.as_deref().filter(|s| !s.is_empty()),
            job.password.as_deref().filter(|s| !s.is_empty()),
        ) else {
            report.error_code = Some(XcpNgCollectionErrorCode::InvalidLogin);
            report.error_message = Some(
                "No XAPI account is saved for this pool. Enter it on the connection's page."
                    .to_string(),
            );
            return Self::finish(report, started_at, deps);
        };

        let budget = deps
            .collection_timeout
            .unwrap_or_else(|| get_collection_budget(job.collection_interval_in_minutes));
        let mut reached_address = entered.clone();
        let pool_hosts = job.xapi_pool_hosts.as_deref().unwrap_or(&[]);

        let work = async {
            let candidates = get_xapi_candidates(
                &entered,
                job.trusted_certificate_fingerprint.as_deref(),
                job.xapi_master_address.as_deref(),
                pool_hosts,
            );
            let opened =
                open_xapi_session(candidates, username, password, pool_hosts, deps).await?;
            reached_address = opened.candidate.address.clone();

            let inner: Result<(), XcpNgCollectorError> = async {
                let mut warnings = Vec::new();
                let account =
                    read_account(&opened.client, &opened.session, username, &mut warnings).await;
                let mut records =
                    read_pool_records(&opened.client, &opened.session, &mut warnings).await?;

                let Some(pool) = records.snapshot.pools.values().next().cloned() else {
                    return Err(XcpNgCollectorError::decision(
                        XcpNgCollectionErrorCode::NoPools,
                        format!("XAPI at {} reports no pool.", reached_address.endpoint_key()),
                    ));
                };

                if let Some(expected_pool) = job.xapi_pool_id.as_deref().filter(|s| !s.is_empty())
                {
                    if !pool.uuid.eq_ignore_ascii_case(expected_pool) {
                        return Err(XcpNgCollectorError::decision(
                            XcpNgCollectionErrorCode::NotPoolMaster,
                            format!(
                                "{} now answers for another pool ({}), not the one this connection reads ({expected_pool}): it may have been ejected from it. Enter the address of the pool's master.",
                                reached_address.host, pool.uuid
                            ),
                        ));
                    }
                }

                let scrape_time_ms = (deps.now)().timestamp_millis();
                let now_seconds = scrape_time_ms / 1000;
                let rrds = read_rrds(
                    &opened,
                    &records,
                    now_seconds - XAPI_RRD_WINDOW_SECS,
                    deps,
                    &mut warnings,
                )
                .await;
                let pool_id_lower = pool.uuid.to_ascii_lowercase();
                let (messages, next_wm) = read_messages(
                    &opened.client,
                    &opened.session,
                    &pool_id_lower,
                    &pool.master,
                    job.message_watermark.as_ref(),
                    (deps.now)(),
                    &mut warnings,
                )
                .await;

                records.snapshot.rrds = rrds;
                records.snapshot.now_seconds = now_seconds;
                let samples = to_openmetrics_samples(build_xapi_formatted_metrics(&records.snapshot));
                let target = XcpNgTarget {
                    host: reached_address.host.clone(),
                    port: reached_address.port,
                };
                let prev_untimed = state_store
                    .inner
                    .lock()
                    .get(&job.xcp_ng_connection_id)
                    .map(|l| l.untimed_series.clone());
                let built = build_xcp_ng_otlp(
                    &samples,
                    scrape_time_ms,
                    &target,
                    &deps.scope_version,
                    prev_untimed.as_ref(),
                    None,
                );

                let payload_bytes = serde_json::to_vec(&built.resource_metrics)
                    .map(|b| b.len())
                    .unwrap_or(0);
                if payload_bytes > deps.max_payload_bytes {
                    return Err(XcpNgCollectorError::decision(
                        XcpNgCollectionErrorCode::PayloadTooLarge,
                        format!(
                            "This pool's read is {} of metrics, more than the {} one probe upload takes.",
                            format_size(payload_bytes),
                            format_size(deps.max_payload_bytes)
                        ),
                    ));
                }

                let open_ids: Vec<String> = job
                    .events
                    .as_ref()
                    .and_then(|e| {
                        e.pools
                            .iter()
                            .find(|p| p.pool_id.eq_ignore_ascii_case(&pool_id_lower))
                    })
                    .map(|p| p.open_message_ids.clone())
                    .unwrap_or_default();
                let cleared =
                    find_cleared_xapi_messages(&opened.client, &opened.session, &open_ids).await;

                state_store.inner.lock().insert(
                    job.xcp_ng_connection_id.clone(),
                    XapiLastRead {
                        untimed_series: built.untimed_series,
                        target,
                    },
                );

                let mut summary = XcpNgCollectionSummary {
                    connection_type: XcpNgConnectionType::Xapi,
                    pools: summarize_pools(&samples),
                    api_token: None,
                    master_address: Some(reached_address.host.clone()),
                    master_host_name: None,
                    product_name: None,
                    product_version: None,
                    xapi_version: None,
                    account: Some(account),
                    resource_count: Some(built.resource_count),
                    datapoint_count: Some(built.datapoint_count),
                    warnings: warnings.into_iter().take(20).collect(),
                };
                describe_master(&mut summary, records.snapshot.hosts.get(&pool.master));

                report.status = "Succeeded".to_string();
                report.resource_metrics = Some(built.resource_metrics);
                report.summary = Some(summary);
                report.xapi_pool_id = Some(pool_id_lower);
                report.xapi_master_address = Some(reached_address.url.clone());
                report.xapi_pool_hosts = Some(describe_pool_hosts(&records));
                report.messages = Some(messages);
                report.message_watermark = Some(next_wm);
                report.xapi_cleared_message_ids = Some(cleared);
                report.pool_states = Some(vec![describe_pool_state(&pool, &records.snapshot.hosts)]);
                Ok(())
            }
            .await;

            let _ = opened.client.logout(&opened.session).await;
            inner
        };

        let outcome = match tokio::time::timeout(budget, work).await {
            Ok(res) => res,
            Err(_) => Err(XcpNgCollectorError::decision(
                XcpNgCollectionErrorCode::TimedOut,
                format!(
                    "Reading the pool at {} took longer than {} seconds. Collect it less often, or check the pool master's load.",
                    entered.endpoint_key(),
                    budget.as_secs().max(1)
                ),
            )),
        };

        if let Err(err) = outcome {
            let classified = classify_xcp_ng_error(
                &err,
                XcpNgErrorContext {
                    host: &reached_address.host,
                    port: reached_address.port,
                    what: "the pool master",
                },
                job.trusted_certificate_fingerprint.as_deref(),
            );
            report.status = "Failed".to_string();
            report.error_code = Some(classified.code);
            report.error_message = Some(classified.message);
            report.presented_certificate = classified.presented_certificate;
        }

        Self::finish(report, started_at, deps)
    }

    /// Runs a direct XAPI connection test (`XapiCollector.test`).
    pub async fn test_with_deps(
        job: &XcpNgConnectionTestJob,
        deps: &XcpNgCollectorDeps,
    ) -> XcpNgConnectionTestReport {
        let started_at = (deps.now)();
        let mut report = XcpNgConnectionTestReport {
            xcp_ng_connection_test_id: job.xcp_ng_connection_test_id.clone(),
            status: "Failed".to_string(),
            error_code: None,
            error_message: None,
            presented_certificate: None,
            summary: None,
            duration_in_ms: 0,
        };

        let entered = match normalize_xcp_ng_address(&job.address, XcpNgConnectionType::Xapi) {
            Ok(addr) => addr,
            Err(err) => {
                report.error_code = Some(XcpNgCollectionErrorCode::InvalidAddress);
                report.error_message = Some(err);
                return Self::finish_test(report, started_at, deps);
            }
        };

        let (Some(username), Some(password)) = (
            job.username.as_deref().filter(|s| !s.is_empty()),
            job.password.as_deref().filter(|s| !s.is_empty()),
        ) else {
            report.error_code = Some(XcpNgCollectionErrorCode::InvalidLogin);
            report.error_message = Some("Enter the XAPI user name and password.".to_string());
            return Self::finish_test(report, started_at, deps);
        };

        let test_timeout = deps.test_timeout.unwrap_or(XAPI_TEST_TIME);
        let work = async {
            let opened = open_xapi_session(
                vec![XapiCandidate {
                    address: entered.clone(),
                    trusted_fingerprint: job.trusted_certificate_fingerprint.clone(),
                    is_entered: true,
                }],
                username,
                password,
                &[],
                deps,
            )
            .await?;

            let inner: Result<XcpNgCollectionSummary, XcpNgCollectorError> = async {
                let mut warnings = Vec::new();
                let account =
                    read_account(&opened.client, &opened.session, username, &mut warnings).await;
                let mut records =
                    read_pool_records(&opened.client, &opened.session, &mut warnings).await?;
                let Some(pool) = records.snapshot.pools.values().next().cloned() else {
                    return Err(XcpNgCollectorError::decision(
                        XcpNgCollectionErrorCode::NoPools,
                        format!("XAPI at {} reports no pool.", entered.endpoint_key()),
                    ));
                };

                records.snapshot.now_seconds = (deps.now)().timestamp();
                let samples =
                    to_openmetrics_samples(build_xapi_formatted_metrics(&records.snapshot));
                let unvouched: Vec<String> = describe_pool_hosts(&records)
                    .into_iter()
                    .filter(|h| !h.is_master && h.certificate_fingerprint.is_empty())
                    .map(|h| if h.name.is_empty() { h.uuid } else { h.name })
                    .collect();
                if !unvouched.is_empty() {
                    warnings.push(format!(
                        "The pool lists no certificate for {}: their metrics will be left out.",
                        unvouched.join(", ")
                    ));
                }

                let mut summary = XcpNgCollectionSummary {
                    connection_type: XcpNgConnectionType::Xapi,
                    pools: summarize_pools(&samples),
                    api_token: None,
                    master_address: Some(entered.host.clone()),
                    master_host_name: None,
                    product_name: None,
                    product_version: None,
                    xapi_version: None,
                    account: Some(account),
                    resource_count: None,
                    datapoint_count: None,
                    warnings,
                };
                describe_master(&mut summary, records.snapshot.hosts.get(&pool.master));
                Ok(summary)
            }
            .await;

            let _ = opened.client.logout(&opened.session).await;
            inner
        };

        let outcome = match tokio::time::timeout(test_timeout, work).await {
            Ok(res) => res,
            Err(_) => Err(XcpNgCollectorError::decision(
                XcpNgCollectionErrorCode::TimedOut,
                format!(
                    "The pool at {} did not finish the test within {} seconds.",
                    entered.endpoint_key(),
                    test_timeout.as_secs().max(1)
                ),
            )),
        };

        match outcome {
            Ok(summary) => {
                report.status = "Succeeded".to_string();
                report.summary = Some(summary);
            }
            Err(err) => {
                let classified = classify_xcp_ng_error(
                    &err,
                    XcpNgErrorContext {
                        host: &entered.host,
                        port: entered.port,
                        what: "the pool master",
                    },
                    job.trusted_certificate_fingerprint.as_deref(),
                );
                report.status = "Failed".to_string();
                report.error_code = Some(classified.code);
                report.error_message = Some(classified.message);
                report.presented_certificate = classified.presented_certificate;
            }
        }

        Self::finish_test(report, started_at, deps)
    }

    fn finish(
        mut report: XcpNgCollectionReport,
        started_at: DateTime<Utc>,
        deps: &XcpNgCollectorDeps,
    ) -> XcpNgCollectionReport {
        let elapsed = (deps.now)()
            .signed_duration_since(started_at)
            .num_milliseconds();
        report.duration_in_ms = u64::try_from(elapsed.max(0)).unwrap_or(0);
        report
    }

    fn finish_test(
        mut report: XcpNgConnectionTestReport,
        started_at: DateTime<Utc>,
        deps: &XcpNgCollectorDeps,
    ) -> XcpNgConnectionTestReport {
        let elapsed = (deps.now)()
            .signed_duration_since(started_at)
            .num_milliseconds();
        report.duration_in_ms = u64::try_from(elapsed.max(0)).unwrap_or(0);
        report
    }
}
