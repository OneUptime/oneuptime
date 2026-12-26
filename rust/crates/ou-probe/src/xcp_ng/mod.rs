//! Agentless XCP-ng (Xen Orchestra & direct pool XAPI) collector and connection tester
//! (`packages/Probe/Jobs/XcpNg/FetchXcpNgWork.ts`, `packages/Probe/Utils/XcpNg/*`,
//! `Common/Types/XcpNg/*`, and `Common/Utils/XcpNg/*` at `9d77202ce4e`).
//!
//! Supports both connection modes over verified TLS 1.2+ with SSRF IP pinning and optional
//! exact SHA-256 certificate pinning:
//! - **`XenOrchestra`**: scrapes `/openmetrics/metrics` with bearer secret, transforms to exact
//!   XCP-ng Agent OTLP/JSON (`xcp_*` filtering, 8 per-second rate series kept as gauges,
//!   untimed series staleness markers on disappearance & failed reads), validates the optional
//!   read-only API token at most hourly, and reads pools HA/master, messages/alarms, backup
//!   runs/jobs/schedules, and 6-hourly missing patches via `/rest/v0`.
//! - **`Xapi`**: logs in over JSON-RPC 2.0 (`/jsonrpc`) with verified `HOST_IS_SLAVE` failover
//!   only to pool-vouched hosts, checks account role (`Root`/`ReadOnly`/`Elevated`), collects
//!   all pool records and concurrent per-host `/rrd_updates` mapped to `xo-server-openmetrics`
//!   series, reads pool messages with master-clock watermarks, detects cleared open messages,
//!   and always logs out cleanly.

pub mod address;
pub mod errors;
pub mod http;
pub mod openmetrics;
pub mod otlp;
pub mod xapi_collector;
pub mod xapi_metrics;
pub mod xo_collector;
pub mod xo_rest;

#[cfg(test)]
mod coverage_tests;

use crate::trusted_ca::TrustedCas;
use crate::xcp_ng::address::{XcpNgAddress, XcpNgConnectionType};
use crate::xcp_ng::errors::XcpNgCollectionErrorCode;
use crate::xcp_ng::http::{
    resolve_xcp_ng_addresses, XcpNgHttpTransport, XcpNgPresentedCertificate, XcpNgTransport,
    XcpNgTransportError,
};
use crate::xcp_ng::otlp::XcpNgPoolSummary;
use crate::xcp_ng::xapi_collector::{XapiCollector, XapiCollectorState};
use crate::xcp_ng::xo_collector::{XenOrchestraCollector, XenOrchestraCollectorState};
use crate::xcp_ng::xo_rest::{
    XcpNgApiTokenSummary, XcpNgEventsJobState, XcpNgEventsReport, XcpNgMessageWatermark,
    XcpNgPoolMessage, XcpNgPoolState,
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::future::Future;
use std::net::IpAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

/// Poll interval for `/probe/xcp-ng/work` (`XCP_NG_PROBE_WORK_POLL_INTERVAL_IN_SECONDS`).
pub const XCP_NG_PROBE_WORK_POLL_INTERVAL_SECS: u64 = 10;
/// Maximum concurrent XCP-ng collections per probe (`XCP_NG_PROBE_COLLECTION_CONCURRENCY`).
pub const XCP_NG_PROBE_COLLECTION_CONCURRENCY: usize = 4;
/// Maximum connection tests claimed per work response (`XCP_NG_PROBE_TEST_BATCH_SIZE`).
pub const XCP_NG_PROBE_TEST_BATCH_SIZE: usize = 5;
/// Uncompressed OTLP `resourceMetrics` JSON upload ceiling (`XCP_NG_COLLECTION_MAX_PAYLOAD_BYTES`: 48 MiB).
pub const XCP_NG_COLLECTION_MAX_PAYLOAD_BYTES: usize = 48 * 1024 * 1024;
/// Maximum XAPI messages per collection (`XCP_NG_MAX_MESSAGES_PER_COLLECTION`).
pub const XCP_NG_MAX_MESSAGES_PER_COLLECTION: usize = 200;
/// Maximum collection budget (`XO_MAX_COLLECTION_TIME_IN_MS`: 5 minutes).
pub const XCP_NG_MAX_COLLECTION_TIME: Duration = Duration::from_secs(5 * 60);

/// Account kind reported for XAPI connections (`XcpNgXapiAccountKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum XcpNgXapiAccountKind {
    Root,
    ReadOnly,
    Elevated,
}

/// Summary of the XAPI session account (`XcpNgXapiAccountSummary`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct XcpNgXapiAccountSummary {
    pub kind: XcpNgXapiAccountKind,
    pub name: String,
    pub roles: Vec<String>,
}

/// Pool member host metadata learned from XAPI (`XcpNgXapiPoolHost`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct XcpNgXapiPoolHost {
    pub uuid: String,
    pub name: String,
    pub address: String,
    pub certificate_fingerprint: String,
    pub is_master: bool,
}

/// One XCP-ng collection job received from `POST /probe/xcp-ng/work` (`XcpNgCollectionJob`).
#[derive(Clone)]
pub struct XcpNgCollectionJob {
    pub xcp_ng_connection_id: String,
    pub connection_name: String,
    pub connection_type: XcpNgConnectionType,
    pub address: String,
    pub trusted_certificate_fingerprint: Option<String>,
    pub collection_interval_in_minutes: u32,
    pub settings_version: i64,
    pub open_metrics_secret: Option<String>,
    pub api_token: Option<String>,
    pub username: Option<String>,
    pub password: Option<String>,
    pub xapi_pool_id: Option<String>,
    pub xapi_master_address: Option<String>,
    pub xapi_pool_hosts: Option<Vec<XcpNgXapiPoolHost>>,
    pub message_watermark: Option<XcpNgMessageWatermark>,
    pub events: Option<XcpNgEventsJobState>,
}

impl std::fmt::Debug for XcpNgCollectionJob {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("XcpNgCollectionJob")
            .field("xcp_ng_connection_id", &self.xcp_ng_connection_id)
            .field("connection_name", &self.connection_name)
            .field("connection_type", &self.connection_type)
            .field("address", &self.address)
            .field(
                "has_open_metrics_secret",
                &self.open_metrics_secret.is_some(),
            )
            .field("has_api_token", &self.api_token.is_some())
            .field("username", &self.username)
            .field("has_password", &self.password.is_some())
            .field("settings_version", &self.settings_version)
            .finish()
    }
}

/// One XCP-ng connection test job received from `POST /probe/xcp-ng/work` (`XcpNgConnectionTestJob`).
#[derive(Clone)]
pub struct XcpNgConnectionTestJob {
    pub xcp_ng_connection_test_id: String,
    pub connection_type: XcpNgConnectionType,
    pub address: String,
    pub trusted_certificate_fingerprint: Option<String>,
    pub open_metrics_secret: Option<String>,
    pub api_token: Option<String>,
    pub username: Option<String>,
    pub password: Option<String>,
}

impl std::fmt::Debug for XcpNgConnectionTestJob {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("XcpNgConnectionTestJob")
            .field("xcp_ng_connection_test_id", &self.xcp_ng_connection_test_id)
            .field("connection_type", &self.connection_type)
            .field("address", &self.address)
            .field(
                "has_open_metrics_secret",
                &self.open_metrics_secret.is_some(),
            )
            .field("has_api_token", &self.api_token.is_some())
            .field("username", &self.username)
            .field("has_password", &self.password.is_some())
            .finish()
    }
}

/// Summary of an XCP-ng collection or connection test (`XcpNgCollectionSummary`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct XcpNgCollectionSummary {
    pub connection_type: XcpNgConnectionType,
    pub pools: Vec<XcpNgPoolSummary>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub api_token: Option<XcpNgApiTokenSummary>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub master_address: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub master_host_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub product_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub product_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub xapi_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub account: Option<XcpNgXapiAccountSummary>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resource_count: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub datapoint_count: Option<usize>,
    pub warnings: Vec<String>,
}

/// Report posted to `POST /probe/xcp-ng/collection` (`XcpNgCollectionReport`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct XcpNgCollectionReport {
    pub xcp_ng_connection_id: String,
    pub settings_version: i64,
    pub collected_at: String,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_code: Option<XcpNgCollectionErrorCode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_message: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub presented_certificate: Option<XcpNgPresentedCertificate>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<XcpNgCollectionSummary>,
    pub duration_in_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resource_metrics: Option<Vec<Value>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub xapi_pool_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub xapi_master_address: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub xapi_pool_hosts: Option<Vec<XcpNgXapiPoolHost>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub messages: Option<Vec<XcpNgPoolMessage>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message_watermark: Option<XcpNgMessageWatermark>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pool_states: Option<Vec<XcpNgPoolState>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub xapi_cleared_message_ids: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub events: Option<XcpNgEventsReport>,
}

/// Report posted to `POST /probe/xcp-ng/test` (`XcpNgConnectionTestReport`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct XcpNgConnectionTestReport {
    pub xcp_ng_connection_test_id: String,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_code: Option<XcpNgCollectionErrorCode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_message: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub presented_certificate: Option<XcpNgPresentedCertificate>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<XcpNgCollectionSummary>,
    pub duration_in_ms: u64,
}

/// Async DNS resolver hook for [`XcpNgCollectorDeps`].
pub type ResolveFuture =
    Pin<Box<dyn Future<Output = Result<Vec<IpAddr>, XcpNgTransportError>> + Send>>;

/// DNS resolver closure stored in [`XcpNgCollectorDeps`].
pub type ResolveFn = Arc<dyn Fn(&str, u16, &str) -> ResolveFuture + Send + Sync>;

/// Transport factory closure stored in [`XcpNgCollectorDeps`].
pub type TransportFactory = Arc<
    dyn Fn(&XcpNgAddress, Vec<IpAddr>, Option<String>, Option<Duration>) -> Arc<dyn XcpNgTransport>
        + Send
        + Sync,
>;

/// Injectable dependencies for [`XcpNgCollector`] (used in production and unit/integration tests).
pub struct XcpNgCollectorDeps {
    /// Resolves `(host, port, label)` to validated IPs.
    pub resolve: ResolveFn,
    /// Builds a verified TLS transport for `(address, pinned_ips, trusted_fp, request_timeout)`.
    pub create_transport: TransportFactory,
    /// Wall-clock source.
    pub now: Arc<dyn Fn() -> DateTime<Utc> + Send + Sync>,
    /// OTLP scope version (`probe_version`).
    pub scope_version: String,
    /// Maximum uncompressed OTLP metrics payload in bytes.
    pub max_payload_bytes: usize,
    /// Optional per-collection timeout override.
    pub collection_timeout: Option<Duration>,
    /// Optional connection-test timeout override.
    pub test_timeout: Option<Duration>,
    /// Optional API token recheck interval override.
    pub token_check_interval: Option<Duration>,
}

impl std::fmt::Debug for XcpNgCollectorDeps {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("XcpNgCollectorDeps")
            .field("scope_version", &self.scope_version)
            .field("max_payload_bytes", &self.max_payload_bytes)
            .field("collection_timeout", &self.collection_timeout)
            .field("test_timeout", &self.test_timeout)
            .finish()
    }
}

impl XcpNgCollectorDeps {
    /// Production dependencies using real DNS+SSRF resolution and [`XcpNgHttpTransport`].
    pub fn production(trusted_cas: TrustedCas, probe_version: String) -> Self {
        Self {
            resolve: Arc::new(|host, port, what| {
                let host = host.to_string();
                let what = what.to_string();
                Box::pin(async move { resolve_xcp_ng_addresses(&host, port, &what).await })
            }),
            create_transport: Arc::new(move |addr, pinned, fp, timeout| {
                Arc::new(XcpNgHttpTransport::new(
                    addr.host.clone(),
                    addr.port,
                    pinned,
                    fp,
                    trusted_cas.clone(),
                    timeout,
                ))
            }),
            now: Arc::new(Utc::now),
            scope_version: probe_version,
            max_payload_bytes: XCP_NG_COLLECTION_MAX_PAYLOAD_BYTES,
            collection_timeout: None,
            test_timeout: None,
            token_check_interval: None,
        }
    }
}

/// Shared per-probe in-memory state for both Xen Orchestra and XAPI collectors.
#[derive(Debug, Default, Clone)]
pub struct XcpNgCollectorState {
    pub xo: XenOrchestraCollectorState,
    pub xapi: XapiCollectorState,
}

impl XcpNgCollectorState {
    /// Creates an empty state store.
    pub fn new() -> Self {
        Self::default()
    }
}

/// Top-level XCP-ng collector & connection tester dispatcher (`FetchXcpNgWork.ts`).
#[derive(Debug)]
pub struct XcpNgCollector;

impl XcpNgCollector {
    /// Collects one XCP-ng connection using production DNS & verified TLS.
    pub async fn collect(
        job: &XcpNgCollectionJob,
        state: &XcpNgCollectorState,
        trusted_cas: TrustedCas,
        probe_version: &str,
    ) -> XcpNgCollectionReport {
        let deps = XcpNgCollectorDeps::production(trusted_cas, probe_version.to_string());
        Self::collect_with_deps(job, state, &deps).await
    }

    /// Collects one XCP-ng connection using injectable [`XcpNgCollectorDeps`].
    pub async fn collect_with_deps(
        job: &XcpNgCollectionJob,
        state: &XcpNgCollectorState,
        deps: &XcpNgCollectorDeps,
    ) -> XcpNgCollectionReport {
        match job.connection_type {
            XcpNgConnectionType::Xapi => {
                XapiCollector::collect_with_deps(job, &state.xapi, deps).await
            }
            XcpNgConnectionType::XenOrchestra => {
                XenOrchestraCollector::collect_with_deps(job, &state.xo, deps).await
            }
        }
    }

    /// Tests one XCP-ng connection using production DNS & verified TLS.
    pub async fn test(
        job: &XcpNgConnectionTestJob,
        trusted_cas: TrustedCas,
        probe_version: &str,
    ) -> XcpNgConnectionTestReport {
        let deps = XcpNgCollectorDeps::production(trusted_cas, probe_version.to_string());
        Self::test_with_deps(job, &deps).await
    }

    /// Tests one XCP-ng connection using injectable [`XcpNgCollectorDeps`].
    pub async fn test_with_deps(
        job: &XcpNgConnectionTestJob,
        deps: &XcpNgCollectorDeps,
    ) -> XcpNgConnectionTestReport {
        match job.connection_type {
            XcpNgConnectionType::Xapi => XapiCollector::test_with_deps(job, deps).await,
            XcpNgConnectionType::XenOrchestra => {
                XenOrchestraCollector::test_with_deps(job, deps).await
            }
        }
    }
}

/// Computes the collection time budget (`getCollectionBudgetInMs`: 1..=5 minutes).
pub fn get_collection_budget(interval_in_minutes: u32) -> Duration {
    let mins = u64::from(interval_in_minutes.max(1));
    Duration::from_secs(mins.saturating_mul(60)).min(XCP_NG_MAX_COLLECTION_TIME)
}

/// Formats byte sizes as `"48 MiB"`, `"2.5 MiB"`, `"300 KiB"` (`formatSize`).
pub fn format_size(bytes: usize) -> String {
    let mib = (bytes as f64) / (1024.0 * 1024.0);
    if mib >= 10.0 {
        return format!("{} MiB", mib.round() as u64);
    }
    if mib >= 1.0 {
        return format!("{mib:.1} MiB");
    }
    let kib = ((bytes as f64) / 1024.0).round().max(1.0) as u64;
    format!("{kib} KiB")
}

/// Parses one raw JSON collection job from `/probe/xcp-ng/work`, accepting both Node's exact
/// field names (`connectionName`, `address`, `collectionIntervalInMinutes`, `xapiPoolId`, ...)
/// and Rust `ou-ingest` aliases (`name`, `endpointUrl`).
pub fn parse_collection_job(raw: &Value) -> Option<XcpNgCollectionJob> {
    let id = read_non_empty(raw, &["xcpNgConnectionId", "id"])?;
    let connection_name = read_non_empty(raw, &["connectionName", "name"]).unwrap_or_default();
    let connection_type =
        XcpNgConnectionType::from_str_or_default(raw.get("connectionType").and_then(Value::as_str));
    let address = read_string_or_empty(raw, &["address", "endpointUrl"]);
    let trusted_certificate_fingerprint = read_non_empty(raw, &["trustedCertificateFingerprint"]);
    let collection_interval_in_minutes = raw
        .get("collectionIntervalInMinutes")
        .and_then(Value::as_u64)
        .and_then(|v| u32::try_from(v).ok())
        .filter(|&v| v > 0)
        .unwrap_or(1);
    let settings_version = raw
        .get("settingsVersion")
        .or_else(|| raw.get("collectionSettingsVersion"))
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let xapi_pool_hosts = raw
        .get("xapiPoolHosts")
        .filter(|v| !v.is_null())
        .and_then(|v| serde_json::from_value::<Vec<XcpNgXapiPoolHost>>(v.clone()).ok());
    let message_watermark = raw
        .get("messageWatermark")
        .filter(|v| !v.is_null())
        .and_then(|v| serde_json::from_value::<XcpNgMessageWatermark>(v.clone()).ok());
    let events = raw
        .get("events")
        .filter(|v| !v.is_null())
        .and_then(|v| serde_json::from_value::<XcpNgEventsJobState>(v.clone()).ok());

    Some(XcpNgCollectionJob {
        xcp_ng_connection_id: id,
        connection_name,
        connection_type,
        address,
        trusted_certificate_fingerprint,
        collection_interval_in_minutes,
        settings_version,
        open_metrics_secret: read_non_empty(raw, &["openMetricsSecret"]),
        api_token: read_non_empty(raw, &["apiToken"]),
        username: read_non_empty(raw, &["username"]),
        password: read_password(raw),
        xapi_pool_id: read_non_empty(raw, &["xapiPoolId"]),
        xapi_master_address: read_non_empty(raw, &["xapiMasterAddress"]),
        xapi_pool_hosts,
        message_watermark,
        events,
    })
}

/// Parses one raw JSON connection test job from `/probe/xcp-ng/work`.
pub fn parse_connection_test_job(raw: &Value) -> Option<XcpNgConnectionTestJob> {
    let id = read_non_empty(raw, &["xcpNgConnectionTestId", "id"])?;
    let connection_type =
        XcpNgConnectionType::from_str_or_default(raw.get("connectionType").and_then(Value::as_str));
    let address = read_string_or_empty(raw, &["address", "endpointUrl"]);
    Some(XcpNgConnectionTestJob {
        xcp_ng_connection_test_id: id,
        connection_type,
        address,
        trusted_certificate_fingerprint: read_non_empty(raw, &["trustedCertificateFingerprint"]),
        open_metrics_secret: read_non_empty(raw, &["openMetricsSecret"]),
        api_token: read_non_empty(raw, &["apiToken"]),
        username: read_non_empty(raw, &["username"]),
        password: read_password(raw),
    })
}

fn read_non_empty(raw: &Value, keys: &[&str]) -> Option<String> {
    for key in keys {
        if let Some(val) = raw.get(*key).and_then(Value::as_str) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

/// The password as it was saved: spaces at its ends belong to it.
fn read_password(raw: &Value) -> Option<String> {
    let password = raw.get("password")?.as_str()?;
    (!password.is_empty()).then(|| password.to_string())
}

fn read_string_or_empty(raw: &Value, keys: &[&str]) -> String {
    for key in keys {
        if let Some(val) = raw.get(*key).and_then(Value::as_str) {
            return val.to_string();
        }
    }
    String::new()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{localhost_leaf, pem_of, self_signed_localhost_leaf, TestCa};
    use crate::xcp_ng::http::{XcpNgHttpRequest, XcpNgHttpResponse};
    use crate::xcp_ng::xo_rest::XcpNgPoolEventsJobState;
    use async_trait::async_trait;
    use axum::http::header::CONTENT_TYPE;
    use axum::http::StatusCode;
    use axum::routing::get;
    use axum::Router;
    use http_body_util::BodyExt;
    use hyper::server::conn::http1;
    use hyper::service::service_fn;
    use hyper_util::rt::TokioIo;
    use parking_lot::Mutex;
    use rustls_pki_types::{CertificateDer, PrivateKeyDer};
    use serde_json::json;
    use sha2::{Digest, Sha256};
    use std::collections::BTreeMap;
    use std::net::{Ipv4Addr, SocketAddr};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use tower::ServiceExt;

    type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

    const SAMPLE_XO_OPENMETRICS: &str = "\
# HELP xcp_pool_connected Indicates if a pool is connected\n\
# TYPE xcp_pool_connected gauge\n\
xcp_pool_connected{pool_id=\"11111111-1111-1111-1111-111111111111\",pool_name=\"ProdPool\"} 1\n\
# TYPE xcp_host_status gauge\n\
xcp_host_status{pool_id=\"11111111-1111-1111-1111-111111111111\",pool_name=\"ProdPool\",uuid=\"22222222-2222-2222-2222-222222222222\",power_state=\"Running\",enabled=\"true\"} 1 1700000000\n\
# TYPE xcp_vm_status gauge\n\
xcp_vm_status{pool_id=\"11111111-1111-1111-1111-111111111111\",pool_name=\"ProdPool\",uuid=\"33333333-3333-3333-3333-333333333333\",power_state=\"Running\"} 1 1700000000\n\
# TYPE xcp_sr_physical_size_bytes gauge\n\
xcp_sr_physical_size_bytes{pool_id=\"11111111-1111-1111-1111-111111111111\",pool_name=\"ProdPool\",sr_uuid=\"44444444-4444-4444-4444-444444444444\"} 1099511627776 1700000000\n\
# TYPE xcp_host_network_receive_bytes_total counter\n\
xcp_host_network_receive_bytes_total{pool_id=\"11111111-1111-1111-1111-111111111111\",pool_name=\"ProdPool\",uuid=\"22222222-2222-2222-2222-222222222222\"} 4096 1700000000\n\
# EOF\n";

    #[derive(Debug)]
    struct MockXoTransport {
        fail_scrape: AtomicBool,
        admin_token: AtomicBool,
        plugin_missing: AtomicBool,
        token_checks: AtomicUsize,
    }

    impl MockXoTransport {
        fn new() -> Self {
            Self {
                fail_scrape: AtomicBool::new(false),
                admin_token: AtomicBool::new(false),
                plugin_missing: AtomicBool::new(false),
                token_checks: AtomicUsize::new(0),
            }
        }
    }

    #[async_trait]
    impl XcpNgTransport for MockXoTransport {
        async fn send(
            &self,
            req: XcpNgHttpRequest,
        ) -> Result<XcpNgHttpResponse, XcpNgTransportError> {
            let mut headers = BTreeMap::new();
            headers.insert(
                "content-type".to_string(),
                vec!["application/json".to_string()],
            );

            if req.path == "/openmetrics/health" {
                if self.plugin_missing.load(Ordering::SeqCst) {
                    return Ok(XcpNgHttpResponse {
                        status: 500,
                        headers: BTreeMap::new(),
                        body: "There was a problem proxying this request.".to_string(),
                    });
                }
                return Ok(XcpNgHttpResponse {
                    status: 200,
                    headers,
                    body: r#"{"status":"ok"}"#.to_string(),
                });
            }
            if req.path == "/rest/v0/plugins/openmetrics" {
                return Ok(XcpNgHttpResponse {
                    status: 404,
                    headers,
                    body: r#"{"error":"not found"}"#.to_string(),
                });
            }
            if req.path == "/openmetrics/metrics" {
                if self.fail_scrape.load(Ordering::SeqCst) {
                    return Err(XcpNgTransportError::ConnectionRefused("down".to_string()));
                }
                if req.headers.get("Authorization").map(String::as_str)
                    != Some("Bearer good-secret")
                {
                    return Ok(XcpNgHttpResponse {
                        status: 401,
                        headers,
                        body: r#"{"error":"Query authentication does not match server setting"}"#
                            .to_string(),
                    });
                }
                return Ok(XcpNgHttpResponse {
                    status: 200,
                    headers: BTreeMap::new(),
                    body: SAMPLE_XO_OPENMETRICS.to_string(),
                });
            }
            if req.path == "/rest/v0/users/me" {
                self.token_checks.fetch_add(1, Ordering::SeqCst);
                let mut h = BTreeMap::new();
                h.insert(
                    "location".to_string(),
                    vec!["/rest/v0/users/u-ro".to_string()],
                );
                return Ok(XcpNgHttpResponse {
                    status: 307,
                    headers: h,
                    body: String::new(),
                });
            }
            if req.path == "/rest/v0/users/u-ro" {
                let perm = if self.admin_token.load(Ordering::SeqCst) {
                    "admin"
                } else {
                    "none"
                };
                return Ok(XcpNgHttpResponse {
                    status: 200,
                    headers,
                    body: json!({ "id": "u-ro", "email": "ro@example.com", "permission": perm })
                        .to_string(),
                });
            }
            if req.path == "/rest/v0/users/u-ro/authentication_tokens" {
                return Ok(XcpNgHttpResponse {
                    status: 200,
                    headers,
                    body: json!([{ "id": "tok-ro-123", "expiration": 1_800_000_000_000_i64 }])
                        .to_string(),
                });
            }
            if req.path.starts_with("/rest/v0/users/u-ro/acl-privileges") {
                return Ok(XcpNgHttpResponse {
                    status: 200,
                    headers,
                    body: json!([
                        { "action": "read", "resource": "alarm", "effect": "allow" },
                        { "action": "read", "resource": "message", "effect": "allow" },
                        { "action": "read", "resource": "backup-log", "effect": "allow" }
                    ])
                    .to_string(),
                });
            }
            if req.path.starts_with("/rest/v0/pools") {
                return Ok(XcpNgHttpResponse {
                    status: 200,
                    headers,
                    body: json!([{
                        "id": "11111111-1111-1111-1111-111111111111",
                        "HA_enabled": true,
                        "master": "22222222-2222-2222-2222-222222222222"
                    }])
                    .to_string(),
                });
            }
            if req.path.starts_with("/rest/v0/messages") {
                return Ok(XcpNgHttpResponse {
                    status: 200,
                    headers,
                    body: json!([{
                        "id": "msg-1",
                        "name": "VM_CRASHED",
                        "time": 1_700_000_100,
                        "$pool": "11111111-1111-1111-1111-111111111111",
                        "$object": "33333333-3333-3333-3333-333333333333",
                        "body": "crash"
                    }])
                    .to_string(),
                });
            }
            if req.path.starts_with("/rest/v0/alarms") {
                return Ok(XcpNgHttpResponse {
                    status: 200,
                    headers,
                    body: "[]".to_string(),
                });
            }
            if req.path.starts_with("/rest/v0/backup-logs")
                || req.path.starts_with("/rest/v0/backup-jobs")
                || req.path.starts_with("/rest/v0/schedules")
                || req.path.starts_with("/rest/v0/hosts")
            {
                return Ok(XcpNgHttpResponse {
                    status: 200,
                    headers,
                    body: "[]".to_string(),
                });
            }
            Ok(XcpNgHttpResponse {
                status: 404,
                headers,
                body: "{}".to_string(),
            })
        }
    }

    fn make_deps(transport: Arc<dyn XcpNgTransport>) -> XcpNgCollectorDeps {
        XcpNgCollectorDeps {
            resolve: Arc::new(|_, _, _| {
                Box::pin(async { Ok(vec![IpAddr::V4(Ipv4Addr::new(10, 0, 0, 5))]) })
            }),
            create_transport: Arc::new(move |_, _, _, _| Arc::clone(&transport)),
            now: Arc::new(Utc::now),
            scope_version: "10.0.0".to_string(),
            max_payload_bytes: XCP_NG_COLLECTION_MAX_PAYLOAD_BYTES,
            collection_timeout: Some(Duration::from_secs(10)),
            test_timeout: Some(Duration::from_secs(10)),
            token_check_interval: Some(Duration::from_secs(3600)),
        }
    }

    #[tokio::test]
    async fn xen_orchestra_collects_caches_token_reads_events_and_emits_stale_markers_on_failure(
    ) -> TestResult {
        let transport = Arc::new(MockXoTransport::new());
        let deps = make_deps(transport.clone());
        let state = XcpNgCollectorState::new();
        let job = XcpNgCollectionJob {
            xcp_ng_connection_id: "xo-conn-1".to_string(),
            connection_name: "Prod XO".to_string(),
            connection_type: XcpNgConnectionType::XenOrchestra,
            address: "https://xo.lab.internal".to_string(),
            trusted_certificate_fingerprint: None,
            collection_interval_in_minutes: 1,
            settings_version: 3,
            open_metrics_secret: Some("good-secret".to_string()),
            api_token: Some("tok-ro-123".to_string()),
            username: None,
            password: None,
            xapi_pool_id: None,
            xapi_master_address: None,
            xapi_pool_hosts: None,
            message_watermark: None,
            events: Some(XcpNgEventsJobState {
                pools: vec![XcpNgPoolEventsJobState {
                    pool_id: "11111111-1111-1111-1111-111111111111".to_string(),
                    message_watermark: Some(XcpNgMessageWatermark {
                        read_until: "2023-11-14T22:13:20.000Z".to_string(),
                        uuids_at_read_until: Vec::new(),
                    }),
                    open_message_ids: vec!["msg-gone".to_string()],
                }],
                backup_watermark: None,
                check_patches: false,
            }),
        };

        let r1 = XcpNgCollector::collect_with_deps(&job, &state, &deps).await;
        assert_eq!(r1.status, "Succeeded");
        let summary = r1.summary.as_ref().ok_or("missing summary")?;
        assert_eq!(summary.pools.len(), 1);
        assert_eq!(summary.pools[0].host_count, 1);
        assert_eq!(summary.pools[0].running_vm_count, 1);
        assert_eq!(summary.pools[0].storage_repository_count, 1);
        assert_eq!(
            summary.api_token.as_ref().and_then(|t| t.is_read_only),
            Some(true)
        );
        let events = r1.events.as_ref().ok_or("missing events")?;
        assert_eq!(events.pools.len(), 1);
        assert_eq!(events.pools[0].messages.len(), 1);
        assert_eq!(events.pools[0].messages[0].name, "VM_CRASHED");
        assert_eq!(events.pools[0].cleared_message_ids, vec!["msg-gone"]);
        assert_eq!(transport.token_checks.load(Ordering::SeqCst), 1);

        // Secrets never leak into reports.
        let wire = serde_json::to_string(&r1)?;
        assert!(!wire.contains("good-secret"));
        assert!(!wire.contains("tok-ro-123"));

        // Second collection reuses hourly token cache (still 1 check).
        let r2 = XcpNgCollector::collect_with_deps(&job, &state, &deps).await;
        assert_eq!(r2.status, "Succeeded");
        assert_eq!(transport.token_checks.load(Ordering::SeqCst), 1);

        // Third collection fails -> emits stale marker for untimed xcp_pool_connected (#11318).
        transport.fail_scrape.store(true, Ordering::SeqCst);
        let r3 = XcpNgCollector::collect_with_deps(&job, &state, &deps).await;
        assert_eq!(r3.status, "Failed");
        assert_eq!(
            r3.error_code,
            Some(XcpNgCollectionErrorCode::ConnectionRefused)
        );
        let stale = r3
            .resource_metrics
            .as_ref()
            .ok_or("expected stale markers on failed read")?;
        assert_eq!(stale.len(), 1);
        assert_eq!(
            stale[0]["scopeMetrics"][0]["metrics"][0]["gauge"]["dataPoints"][0]["flags"],
            json!(1)
        );

        // Fourth consecutive failure sends no duplicate stale markers.
        let r4 = XcpNgCollector::collect_with_deps(&job, &state, &deps).await;
        assert_eq!(r4.status, "Failed");
        assert!(r4.resource_metrics.is_none());

        // Connection test distinguishes PluginUnavailable and refuses admin token.
        transport.fail_scrape.store(false, Ordering::SeqCst);
        transport.plugin_missing.store(true, Ordering::SeqCst);
        let test_job = XcpNgConnectionTestJob {
            xcp_ng_connection_test_id: "xt-1".to_string(),
            connection_type: XcpNgConnectionType::XenOrchestra,
            address: "https://xo.lab.internal".to_string(),
            trusted_certificate_fingerprint: None,
            open_metrics_secret: Some("good-secret".to_string()),
            api_token: Some("tok-ro-123".to_string()),
            username: None,
            password: None,
        };
        let t_unavail = XcpNgCollector::test_with_deps(&test_job, &deps).await;
        assert_eq!(
            t_unavail.error_code,
            Some(XcpNgCollectionErrorCode::PluginUnavailable)
        );

        transport.plugin_missing.store(false, Ordering::SeqCst);
        transport.admin_token.store(true, Ordering::SeqCst);
        let t_admin = XcpNgCollector::test_with_deps(&test_job, &deps).await;
        assert_eq!(
            t_admin.error_code,
            Some(XcpNgCollectionErrorCode::TokenNotReadOnly)
        );
        Ok(())
    }

    #[tokio::test]
    async fn xapi_follows_verified_host_is_slave_collects_rrds_messages_and_logs_out() -> TestResult
    {
        #[derive(Debug)]
        struct HostMockXapi {
            host: String,
            logouts: Arc<AtomicUsize>,
        }

        #[async_trait]
        impl XcpNgTransport for HostMockXapi {
            async fn send(
                &self,
                req: XcpNgHttpRequest,
            ) -> Result<XcpNgHttpResponse, XcpNgTransportError> {
                let mut headers = BTreeMap::new();
                headers.insert(
                    "content-type".to_string(),
                    vec!["application/json".to_string()],
                );

                if req.path.starts_with("/rrd_updates") {
                    return Ok(XcpNgHttpResponse {
                        status: 200,
                        headers,
                        body: json!({
                            "meta": { "legend": ["AVERAGE:host:h-master:cpu_avg"] },
                            "data": [{ "t": 1_700_000_060, "values": [0.35] }]
                        })
                        .to_string(),
                    });
                }

                let rpc: Value = serde_json::from_str(req.body.as_deref().unwrap_or("{}"))
                    .unwrap_or(Value::Null);
                let method = rpc.get("method").and_then(Value::as_str).unwrap_or("");
                let ok = |result: Value| XcpNgHttpResponse {
                    status: 200,
                    headers: headers.clone(),
                    body: json!({ "jsonrpc": "2.0", "id": 1, "result": result }).to_string(),
                };

                if method == "session.login_with_password" {
                    if self.host == "10.0.0.11" {
                        return Ok(XcpNgHttpResponse {
                            status: 200,
                            headers,
                            body: json!({
                                "jsonrpc": "2.0",
                                "id": 1,
                                "error": { "message": "HOST_IS_SLAVE", "data": ["10.0.0.10"] }
                            })
                            .to_string(),
                        });
                    }
                    return Ok(ok(json!("OpaqueRef:sess-1")));
                }
                if method == "session.logout" {
                    self.logouts.fetch_add(1, Ordering::SeqCst);
                    return Ok(ok(json!("")));
                }
                if method == "session.get_is_local_superuser" {
                    return Ok(ok(json!(true)));
                }
                if method == "pool.get_all_records" {
                    return Ok(ok(json!({
                        "OpaqueRef:p1": {
                            "uuid": "aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa",
                            "name_label": "XAPI-Pool",
                            "master": "OpaqueRef:h1",
                            "ha_enabled": true,
                            "ha_host_failures_to_tolerate": "1",
                            "ha_plan_exists_for": "1",
                            "ha_overcommitted": false
                        }
                    })));
                }
                if method == "host.get_all_records" {
                    return Ok(ok(json!({
                        "OpaqueRef:h1": {
                            "uuid": "h-master",
                            "name_label": "xcp-master",
                            "address": "10.0.0.10",
                            "enabled": true,
                            "metrics": "OpaqueRef:hm1",
                            "other_config": { "boot_time": "1700000000" },
                            "tags": [],
                            "software_version": { "product_brand": "XCP-ng", "product_version": "8.3.0", "xapi": "24.19.0" }
                        }
                    })));
                }
                if method == "host_metrics.get_all_records" {
                    return Ok(ok(json!({ "OpaqueRef:hm1": { "live": true } })));
                }
                if method == "Certificate.get_all_records" {
                    return Ok(ok(json!({
                        "OpaqueRef:c1": {
                            "host": "OpaqueRef:h1",
                            "type": "host",
                            "fingerprint_sha256": "AA:BB:CC:DD:EE:FF:00:11:22:33:44:55:66:77:88:99:AA:BB:CC:DD:EE:FF:00:11:22:33:44:55:66:77:88:99"
                        }
                    })));
                }
                if method == "host.get_servertime" {
                    return Ok(ok(json!("20231114T22:13:20Z")));
                }
                if method == "message.get_by_uuid" {
                    return Ok(XcpNgHttpResponse {
                        status: 200,
                        headers,
                        body: json!({ "jsonrpc": "2.0", "id": 1, "error": { "message": "UUID_INVALID", "data": [] } }).to_string(),
                    });
                }
                Ok(ok(json!({})))
            }
        }

        let logouts = Arc::new(AtomicUsize::new(0));
        let logouts_c = Arc::clone(&logouts);
        let deps = XcpNgCollectorDeps {
            resolve: Arc::new(|host, _, _| {
                let ip: IpAddr = host
                    .parse()
                    .unwrap_or(IpAddr::V4(Ipv4Addr::new(10, 0, 0, 10)));
                Box::pin(async move { Ok(vec![ip]) })
            }),
            create_transport: Arc::new(move |addr, _, _, _| {
                Arc::new(HostMockXapi {
                    host: addr.host.clone(),
                    logouts: Arc::clone(&logouts_c),
                })
            }),
            now: Arc::new(Utc::now),
            scope_version: "10.0.0".to_string(),
            max_payload_bytes: XCP_NG_COLLECTION_MAX_PAYLOAD_BYTES,
            collection_timeout: Some(Duration::from_secs(10)),
            test_timeout: Some(Duration::from_secs(10)),
            token_check_interval: None,
        };

        let state = XcpNgCollectorState::new();
        let job = XcpNgCollectionJob {
            xcp_ng_connection_id: "xapi-conn-1".to_string(),
            connection_name: "Direct Pool".to_string(),
            connection_type: XcpNgConnectionType::Xapi,
            // Entered address is now a slave (10.0.0.11); pool vouched for 10.0.0.10 with its cert fp!
            address: "https://10.0.0.11".to_string(),
            trusted_certificate_fingerprint: None,
            collection_interval_in_minutes: 1,
            settings_version: 1,
            open_metrics_secret: None,
            api_token: None,
            username: Some("root".to_string()),
            password: Some("xapi-secret-pw".to_string()),
            xapi_pool_id: Some("aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa".to_string()),
            xapi_master_address: None,
            xapi_pool_hosts: Some(vec![XcpNgXapiPoolHost {
                uuid: "h-master".to_string(),
                name: "xcp-master".to_string(),
                address: "10.0.0.10".to_string(),
                certificate_fingerprint: "AA:BB:CC:DD:EE:FF:00:11:22:33:44:55:66:77:88:99:AA:BB:CC:DD:EE:FF:00:11:22:33:44:55:66:77:88:99".to_string(),
                is_master: true,
            }]),
            message_watermark: None,
            events: Some(XcpNgEventsJobState {
                pools: vec![XcpNgPoolEventsJobState {
                    pool_id: "aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa".to_string(),
                    message_watermark: None,
                    open_message_ids: vec!["dismissed-msg".to_string()],
                }],
                backup_watermark: None,
                check_patches: false,
            }),
        };

        let report = XcpNgCollector::collect_with_deps(&job, &state, &deps).await;
        assert_eq!(
            report.status, "Succeeded",
            "expected failover to succeed: {report:?}"
        );
        assert_eq!(
            report.xapi_master_address.as_deref(),
            Some("https://10.0.0.10")
        );
        assert_eq!(
            report.xapi_pool_id.as_deref(),
            Some("aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa")
        );
        assert_eq!(
            report.xapi_cleared_message_ids.as_deref(),
            Some(&["dismissed-msg".to_string()][..])
        );
        assert_eq!(
            report
                .pool_states
                .as_ref()
                .map(|s| (s[0].ha_enabled, s[0].ha_plan_exists_for)),
            Some((true, Some(1)))
        );
        assert_eq!(logouts.load(Ordering::SeqCst), 1);
        let wire = serde_json::to_string(&report)?;
        assert!(!wire.contains("xapi-secret-pw"));

        // Ejected host answering for a DIFFERENT pool UUID is rejected as NotPoolMaster.
        let mut wrong_pool_job = job.clone();
        wrong_pool_job.xapi_pool_id = Some("bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb".to_string());
        let rejected = XcpNgCollector::collect_with_deps(&wrong_pool_job, &state, &deps).await;
        assert_eq!(rejected.status, "Failed");
        assert_eq!(
            rejected.error_code,
            Some(XcpNgCollectionErrorCode::NotPoolMaster)
        );
        Ok(())
    }

    async fn serve_https_router(
        app: Router,
        cert_der: Vec<u8>,
        key: PrivateKeyDer<'static>,
    ) -> Result<(SocketAddr, tokio::task::JoinHandle<()>), Box<dyn std::error::Error + Send + Sync>>
    {
        let server_cfg = rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::aws_lc_rs::default_provider(),
        ))
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_single_cert(vec![CertificateDer::from(cert_der)], key)?;
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(server_cfg));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let task = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let acceptor = acceptor.clone();
                let app = app.clone();
                tokio::spawn(async move {
                    let Ok(tls) = acceptor.accept(stream).await else {
                        return;
                    };
                    let io = TokioIo::new(tls);
                    let svc = service_fn(move |req: ::http::Request<hyper::body::Incoming>| {
                        let app = app.clone();
                        async move {
                            let (parts, incoming) = req.into_parts();
                            let bytes = incoming
                                .collect()
                                .await
                                .map(|c| c.to_bytes())
                                .unwrap_or_default();
                            let axum_req =
                                ::http::Request::from_parts(parts, axum::body::Body::from(bytes));
                            app.oneshot(axum_req).await
                        }
                    });
                    let _ = http1::Builder::new().serve_connection(io, svc).await;
                });
            }
        });
        Ok((addr, task))
    }

    #[tokio::test]
    async fn real_tls_transport_aborts_untrusted_and_changed_certs_before_sending_secrets(
    ) -> TestResult {
        let http_hits = Arc::new(AtomicUsize::new(0));
        let h1 = Arc::clone(&http_hits);
        let h2 = Arc::clone(&http_hits);
        let app = Router::new()
            .route(
                "/openmetrics/health",
                get(move || {
                    let hits = Arc::clone(&h1);
                    async move {
                        hits.fetch_add(1, Ordering::SeqCst);
                        (
                            StatusCode::OK,
                            [(CONTENT_TYPE, "application/json")],
                            r#"{"status":"ok"}"#,
                        )
                    }
                }),
            )
            .route(
                "/openmetrics/metrics",
                get(move || {
                    let hits = Arc::clone(&h2);
                    async move {
                        hits.fetch_add(1, Ordering::SeqCst);
                        (
                            StatusCode::OK,
                            [(CONTENT_TYPE, "application/openmetrics-text; version=1.0.0")],
                            SAMPLE_XO_OPENMETRICS,
                        )
                    }
                }),
            );

        let (cert_der, key_der) = self_signed_localhost_leaf()?;
        let expected_fp = Sha256::digest(&cert_der)
            .iter()
            .map(|b| format!("{b:02X}"))
            .collect::<Vec<_>>()
            .join(":");
        let (addr, _srv) = serve_https_router(app.clone(), cert_der, key_der).await?;

        let make_tls_deps = |target_ip: IpAddr, cas: TrustedCas| -> XcpNgCollectorDeps {
            XcpNgCollectorDeps {
                resolve: Arc::new(move |_, _, _| Box::pin(async move { Ok(vec![target_ip]) })),
                create_transport: Arc::new(move |a, pinned, fp, timeout| {
                    Arc::new(XcpNgHttpTransport::new(
                        a.host.clone(),
                        a.port,
                        pinned,
                        fp,
                        cas.clone(),
                        timeout,
                    ))
                }),
                now: Arc::new(Utc::now),
                scope_version: "10.0.0".to_string(),
                max_payload_bytes: XCP_NG_COLLECTION_MAX_PAYLOAD_BYTES,
                collection_timeout: Some(Duration::from_secs(10)),
                test_timeout: Some(Duration::from_secs(10)),
                token_check_interval: None,
            }
        };

        // 1. Unpinned self-signed cert aborts handshake before HTTP bytes.
        let mut test_job = XcpNgConnectionTestJob {
            xcp_ng_connection_test_id: "tls-xo-1".to_string(),
            connection_type: XcpNgConnectionType::XenOrchestra,
            address: format!("https://xo.example.test:{}", addr.port()),
            trusted_certificate_fingerprint: None,
            open_metrics_secret: Some("super-secret-bearer".to_string()),
            api_token: None,
            username: None,
            password: None,
        };
        let untrusted = XcpNgCollector::test_with_deps(
            &test_job,
            &make_tls_deps(addr.ip(), TrustedCas::default()),
        )
        .await;
        assert_eq!(untrusted.status, "Failed");
        assert_eq!(
            untrusted.error_code,
            Some(XcpNgCollectionErrorCode::UntrustedCertificate)
        );
        assert_eq!(
            untrusted
                .presented_certificate
                .as_ref()
                .map(|c| c.fingerprint256.as_str()),
            Some(expected_fp.as_str())
        );
        assert_eq!(http_hits.load(Ordering::SeqCst), 0);

        // 2. Wrong pin against CA-signed leaf aborts with CertificateChanged before HTTP bytes.
        let ca = TestCa::new()?;
        let (ca_cert, ca_key) = localhost_leaf(&ca)?;
        let (ca_addr, _ca_srv) = serve_https_router(app, ca_cert, ca_key).await?;
        let (trusted_cas, _) = TrustedCas::from_pem(&pem_of(ca.cert.as_ref()));
        let wrong_pin_job = XcpNgConnectionTestJob {
            xcp_ng_connection_test_id: "tls-xo-2".to_string(),
            connection_type: XcpNgConnectionType::XenOrchestra,
            address: format!("https://xo-ca.example.test:{}", ca_addr.port()),
            trusted_certificate_fingerprint: Some(
                "00:11:22:33:44:55:66:77:88:99:AA:BB:CC:DD:EE:FF:00:11:22:33:44:55:66:77:88:99:AA:BB:CC:DD:EE:FF".to_string(),
            ),
            open_metrics_secret: Some("super-secret-bearer".to_string()),
            api_token: None,
            username: None,
            password: None,
        };
        let changed = XcpNgCollector::test_with_deps(
            &wrong_pin_job,
            &make_tls_deps(ca_addr.ip(), trusted_cas),
        )
        .await;
        assert_eq!(changed.status, "Failed");
        assert_eq!(
            changed.error_code,
            Some(XcpNgCollectionErrorCode::CertificateChanged)
        );
        assert_eq!(http_hits.load(Ordering::SeqCst), 0);

        // 3. Exact pin succeeds over real TLS.
        test_job.trusted_certificate_fingerprint = Some(expected_fp);
        let ok = XcpNgCollector::test_with_deps(
            &test_job,
            &make_tls_deps(addr.ip(), TrustedCas::default()),
        )
        .await;
        assert_eq!(
            ok.status, "Succeeded",
            "expected pinned TLS test to succeed: {ok:?}"
        );
        assert_eq!(ok.summary.as_ref().map(|s| s.pools.len()), Some(1));
        assert!(http_hits.load(Ordering::SeqCst) >= 2);
        Ok(())
    }

    #[test]
    fn parses_xcp_ng_jobs_from_node_and_rust_ingest_shapes() -> TestResult {
        let raw = json!({
            "xcpNgConnectionId": "c-1",
            "name": "Lab XO",
            "connectionType": "XenOrchestra",
            "address": "https://xo.lab",
            "openMetricsSecret": "sec",
            "collectionIntervalInMinutes": 2,
            "settingsVersion": 9
        });
        let job = parse_collection_job(&raw).ok_or("expected parsed job")?;
        assert_eq!(job.xcp_ng_connection_id, "c-1");
        assert_eq!(job.connection_name, "Lab XO");
        assert_eq!(job.collection_interval_in_minutes, 2);
        assert_eq!(job.settings_version, 9);
        Ok(())
    }

    /// A pool that refuses every login, and the user name and the password of each.
    #[derive(Debug, Default)]
    struct RefusedLogins(Mutex<Vec<[Value; 2]>>);

    #[async_trait]
    impl XcpNgTransport for RefusedLogins {
        async fn send(
            &self,
            req: XcpNgHttpRequest,
        ) -> Result<XcpNgHttpResponse, XcpNgTransportError> {
            let sent: Value =
                serde_json::from_str(req.body.as_deref().unwrap_or("{}")).unwrap_or(Value::Null);
            if sent["method"] == "session.login_with_password" {
                let login = [0, 1].map(|at| sent["params"][at].clone());
                self.0.lock().push(login);
            }
            let refused = json!({"message": "SESSION_AUTHENTICATION_FAILED", "data": ["root"]});
            let json_type = vec!["application/json".to_string()];
            Ok(XcpNgHttpResponse {
                status: 200,
                headers: BTreeMap::from([("content-type".to_string(), json_type)]),
                body: json!({"jsonrpc": "2.0", "id": 1, "error": refused}).to_string(),
            })
        }
    }

    #[tokio::test]
    async fn a_password_logs_in_as_it_was_saved_with_the_spaces_at_its_ends() -> TestResult {
        let logins = Arc::new(RefusedLogins::default());
        let pool: Arc<dyn XcpNgTransport> = logins.clone();
        let deps = XcpNgCollectorDeps {
            resolve: Arc::new(|_, _, _| {
                Box::pin(async { Ok(vec![IpAddr::V4(Ipv4Addr::new(10, 0, 0, 10))]) })
            }),
            create_transport: Arc::new(move |_, _, _, _| Arc::clone(&pool)),
            now: Arc::new(Utc::now),
            scope_version: "10.0.0".to_string(),
            max_payload_bytes: XCP_NG_COLLECTION_MAX_PAYLOAD_BYTES,
            collection_timeout: Some(Duration::from_secs(10)),
            test_timeout: Some(Duration::from_secs(10)),
            token_check_interval: None,
        };
        let work = |password: &str| {
            json!({
                "id": "c-1",
                "connectionType": "Xapi",
                "address": "https://10.0.0.10",
                "username": " root ",
                "password": password,
            })
        };
        let mut told = [None, None];
        for password in [" two words ", ""] {
            let read = parse_collection_job(&work(password)).ok_or("a read")?;
            let state = XcpNgCollectorState::new();
            let read = XcpNgCollector::collect_with_deps(&read, &state, &deps).await;
            let test = parse_connection_test_job(&work(password)).ok_or("a test")?;
            let test = XcpNgCollector::test_with_deps(&test, &deps).await;
            told = [read.error_message, test.error_message];
        }
        let login = json!(["root", " two words "]);
        assert_eq!(json!(*logins.0.lock()), json!([login, login]));
        // The empty one logged in nowhere: it is missing.
        let missing = [
            "No XAPI account is saved for this pool. Enter it on the connection's page.",
            "Enter the XAPI user name and password.",
        ];
        assert_eq!(told, missing.map(|text| Some(text.to_string())));
        Ok(())
    }
}
