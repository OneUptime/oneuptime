//! Xen Orchestra OpenMetrics & REST API client and collector
//! (`packages/Probe/Utils/XcpNg/XenOrchestraClient.ts` and `XenOrchestraCollector.ts`
//! at `9d77202ce4e`).

use crate::xcp_ng::address::{normalize_xcp_ng_address, XcpNgAddress, XcpNgConnectionType};
use crate::xcp_ng::errors::{
    classify_xcp_ng_error, XcpNgCollectionErrorCode, XcpNgCollectorError, XcpNgErrorContext,
};
use crate::xcp_ng::http::{
    read_header, read_json_body, xcp_ng_user_agent, XcpNgHttpRequest, XcpNgHttpResponse,
    XcpNgTransport,
};
use crate::xcp_ng::openmetrics::{
    parse_openmetrics_text, OpenMetricsParseResult, OpenMetricsSample,
};
use crate::xcp_ng::otlp::{
    build_stale_markers, build_xcp_ng_otlp, summarize_pools, XcpNgPoolSummary, XcpNgTarget,
};
use crate::xcp_ng::xo_rest::{
    XcpNgApiTokenSummary, XenOrchestraEventsReader, XoEventsReadRequest, XO_EVENTS_READ_BUDGET,
};
use crate::xcp_ng::{
    format_size, get_collection_budget, XcpNgCollectionJob, XcpNgCollectionReport,
    XcpNgCollectionSummary, XcpNgCollectorDeps, XcpNgConnectionTestJob, XcpNgConnectionTestReport,
};
use chrono::{SecondsFormat, TimeZone, Utc};
use parking_lot::Mutex;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::Duration;

/// Default connection test timeout (`XO_TEST_TIME_IN_MS`: 90s).
pub const XO_TEST_TIME: Duration = Duration::from_secs(90);
/// Default API token check interval (`XO_TOKEN_CHECK_INTERVAL_IN_MS`: 1 hour).
pub const XO_TOKEN_CHECK_INTERVAL: Duration = Duration::from_secs(60 * 60);

const XO_PROXY_ERROR_TEXT: &str = "There was a problem proxying this request.";
const XO_NOT_AUTHENTICATED: &str = "Query is not authenticated";
const XO_NO_CONNECTED_HOSTS: &str = "# No connected hosts";
const XO_OPENMETRICS_HEALTH_PATH: &str = "/openmetrics/health";
const XO_OPENMETRICS_METRICS_PATH: &str = "/openmetrics/metrics";
const OPENMETRICS_ACCEPT: &str =
    "application/openmetrics-text;version=1.0.0;q=0.75,text/plain;version=0.0.4;q=0.5,*/*;q=0.1";

/// OpenMetrics plugin state from `/rest/v0/plugins/openmetrics`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum XenOrchestraPluginState {
    Loaded,
    NotLoaded,
    Missing,
}

fn looks_like_html(body: &str) -> bool {
    let trimmed = body.trim_start();
    let prefix: String = trimmed.chars().take(64).collect();
    let lower = prefix.to_ascii_lowercase();
    lower.starts_with("<!doctype") || lower.starts_with("<html")
}

fn read_error_text(response: &XcpNgHttpResponse) -> String {
    if let Some(json) = read_json_body(response) {
        if let Some(err) = json.get("error").and_then(Value::as_str) {
            return err.to_string();
        }
    }
    response.body.trim().chars().take(200).collect()
}

fn is_valid_xo_id(id: &str) -> bool {
    !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

fn is_valid_user_location(location: &str) -> bool {
    location
        .strip_prefix("/rest/v0/users/")
        .is_some_and(is_valid_xo_id)
}

/// Low-level Xen Orchestra OpenMetrics + token inspection client (`XenOrchestraClient`).
#[derive(Debug)]
pub struct XenOrchestraClient {
    transport: Arc<dyn XcpNgTransport>,
    where_str: String,
    user_agent: String,
}

impl XenOrchestraClient {
    /// Creates a new client over `transport`.
    pub fn new(
        transport: Arc<dyn XcpNgTransport>,
        host: &str,
        port: u16,
        probe_version: &str,
    ) -> Self {
        Self {
            transport,
            where_str: format!("{host}:{port}"),
            user_agent: xcp_ng_user_agent(probe_version),
        }
    }

    async fn get(
        &self,
        path: &str,
        extra_headers: &[(&str, &str)],
    ) -> Result<XcpNgHttpResponse, XcpNgCollectorError> {
        let mut headers = BTreeMap::new();
        headers.insert("User-Agent".to_string(), self.user_agent.clone());
        for &(k, v) in extra_headers {
            headers.insert(k.to_string(), v.to_string());
        }
        Ok(self
            .transport
            .send(XcpNgHttpRequest {
                method: "GET".to_string(),
                path: path.to_string(),
                headers,
                body: None,
            })
            .await?)
    }

    fn plugin_not_loaded(&self) -> XcpNgCollectorError {
        XcpNgCollectorError::decision(
            XcpNgCollectionErrorCode::PluginNotLoaded,
            format!(
                "Xen Orchestra at {} answers, but its OpenMetrics plugin does not (\"{XO_PROXY_ERROR_TEXT}\"). Load openmetrics in Xen Orchestra, under Settings, then Plugins. On the Xen Orchestra Appliance it needs a Premium licence.",
                self.where_str
            ),
        )
    }

    fn not_xen_orchestra(&self, status: u16) -> XcpNgCollectorError {
        XcpNgCollectorError::decision(
            XcpNgCollectionErrorCode::NotXenOrchestra,
            format!(
                "{} answered HTTP {status} at {XO_OPENMETRICS_METRICS_PATH}, not as Xen Orchestra does. Enter the address you open Xen Orchestra at - Xen Orchestra 6.9 or later.",
                self.where_str
            ),
        )
    }

    /// Probes `/openmetrics/health` before sending any secret (`checkPluginAnswers`).
    pub async fn check_plugin_answers(&self) -> Result<(), XcpNgCollectorError> {
        let resp = self
            .get(
                XO_OPENMETRICS_HEALTH_PATH,
                &[("Accept", "application/json")],
            )
            .await?;
        if resp.status == 200 {
            if read_json_body(&resp)
                .and_then(|j| {
                    j.get("status")
                        .and_then(Value::as_str)
                        .map(ToString::to_string)
                })
                .as_deref()
                == Some("ok")
            {
                return Ok(());
            }
            return Err(self.not_xen_orchestra(resp.status));
        }
        if resp.status >= 500 && resp.body.contains(XO_PROXY_ERROR_TEXT) {
            return Err(self.plugin_not_loaded());
        }
        if resp.status == 401 {
            return Ok(());
        }
        Err(self.not_xen_orchestra(resp.status))
    }

    /// Scrapes `/openmetrics/metrics` with `Authorization: Bearer <secret>` (`readMetrics`).
    pub async fn read_metrics(&self, secret: &str) -> Result<String, XcpNgCollectorError> {
        let auth = format!("Bearer {secret}");
        let resp = self
            .get(
                XO_OPENMETRICS_METRICS_PATH,
                &[("Accept", OPENMETRICS_ACCEPT), ("Authorization", &auth)],
            )
            .await?;

        if resp.status == 200 {
            if looks_like_html(&resp.body) {
                return Err(self.not_xen_orchestra(resp.status));
            }
            return Ok(resp.body);
        }
        if resp.status == 401 {
            let err = read_error_text(&resp);
            let msg = if err == XO_NOT_AUTHENTICATED {
                format!(
                    "Xen Orchestra at {} received no OpenMetrics secret (\"{XO_NOT_AUTHENTICATED}\"): a proxy in front of it may drop the Authorization header.",
                    self.where_str
                )
            } else {
                let shown = if err.is_empty() { "401" } else { err.as_str() };
                format!(
                    "Xen Orchestra at {} refused the OpenMetrics secret (\"{shown}\"). Copy it again from Settings, then Plugins, then openmetrics.",
                    self.where_str
                )
            };
            return Err(XcpNgCollectorError::decision(
                XcpNgCollectionErrorCode::WrongSecret,
                msg,
            ));
        }
        if resp.status >= 500 && resp.body.contains(XO_PROXY_ERROR_TEXT) {
            return Err(self.plugin_not_loaded());
        }
        if resp.status == 404 && read_json_body(&resp).is_none() {
            return Err(self.not_xen_orchestra(resp.status));
        }
        let detail = read_error_text(&resp);
        Err(XcpNgCollectorError::decision(
            XcpNgCollectionErrorCode::ApiError,
            format!(
                "Xen Orchestra at {} answered HTTP {} for its metrics: {}",
                self.where_str,
                resp.status,
                if detail.is_empty() {
                    "no detail"
                } else {
                    detail.as_str()
                }
            ),
        ))
    }

    /// Checks `/rest/v0/plugins/openmetrics` with the API token (`readPluginState`).
    pub async fn read_plugin_state(
        &self,
        token: &str,
    ) -> Result<Option<XenOrchestraPluginState>, XcpNgCollectorError> {
        let cookie = format!("authenticationToken={token}");
        let resp = self
            .get(
                "/rest/v0/plugins/openmetrics",
                &[("Accept", "application/json"), ("Cookie", &cookie)],
            )
            .await?;
        if resp.status == 404 {
            return Ok(Some(XenOrchestraPluginState::Missing));
        }
        if resp.status != 200 {
            return Ok(None);
        }
        let Some(json) = read_json_body(&resp) else {
            return Ok(None);
        };
        if !json.is_object() {
            return Ok(None);
        }
        Ok(Some(
            if json.get("loaded").and_then(Value::as_bool) == Some(true) {
                XenOrchestraPluginState::Loaded
            } else {
                XenOrchestraPluginState::NotLoaded
            },
        ))
    }

    /// Validates the API token's user, expiry, read-only role, and alarm/message/backup permissions
    /// (`readApiToken`).
    pub async fn read_api_token(
        &self,
        token: &str,
    ) -> Result<XcpNgApiTokenSummary, XcpNgCollectorError> {
        let cookie = format!("authenticationToken={token}");
        let headers = [("Accept", "application/json"), ("Cookie", cookie.as_str())];

        let mut resp = self.get("/rest/v0/users/me", &headers).await?;
        if (300..400).contains(&resp.status) {
            let location = read_header(&resp, "location").to_string();
            if !is_valid_user_location(&location) {
                return Ok(XcpNgApiTokenSummary {
                    error_code: Some(XcpNgCollectionErrorCode::ApiError),
                    error_message: Some(format!(
                        "Xen Orchestra at {} sent /rest/v0/users/me somewhere the probe does not follow.",
                        self.where_str
                    )),
                    ..Default::default()
                });
            }
            resp = self.get(&location, &headers).await?;
        }

        if matches!(resp.status, 401 | 403) {
            return Ok(XcpNgApiTokenSummary {
                error_code: Some(XcpNgCollectionErrorCode::TokenRejected),
                error_message: Some(format!(
                    "Xen Orchestra at {} refused the API token: it is wrong, or it expired. Create a new one for the read-only user and save it here.",
                    self.where_str
                )),
                ..Default::default()
            });
        }

        if resp.status != 200 {
            return Ok(XcpNgApiTokenSummary {
                error_code: Some(XcpNgCollectionErrorCode::ApiError),
                error_message: Some(format!(
                    "Xen Orchestra at {} answered HTTP {} for its REST API (/rest/v0). It needs Xen Orchestra 6.9 or later.",
                    self.where_str, resp.status
                )),
                ..Default::default()
            });
        }

        let Some(user_val) = read_json_body(&resp) else {
            return Ok(XcpNgApiTokenSummary {
                error_code: Some(XcpNgCollectionErrorCode::ApiError),
                error_message: Some(format!(
                    "Xen Orchestra at {} answered /rest/v0/users/me with something that is not a user.",
                    self.where_str
                )),
                ..Default::default()
            });
        };
        let Some(user) = user_val.as_object() else {
            return Ok(XcpNgApiTokenSummary {
                error_code: Some(XcpNgCollectionErrorCode::ApiError),
                error_message: Some(format!(
                    "Xen Orchestra at {} answered /rest/v0/users/me with something that is not a user.",
                    self.where_str
                )),
                ..Default::default()
            });
        };

        let mut summary = XcpNgApiTokenSummary::default();
        if let Some(name) = user
            .get("name")
            .or_else(|| user.get("email"))
            .or_else(|| user.get("username"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            summary.user_name = Some(name.chars().take(200).collect());
        }

        let user_id = user.get("id").and_then(Value::as_str).unwrap_or("");
        if !is_valid_xo_id(user_id) {
            summary.error_code = Some(XcpNgCollectionErrorCode::ApiError);
            summary.error_message = Some(format!(
                "Xen Orchestra at {} named no user for the API token.",
                self.where_str
            ));
            return Ok(summary);
        }

        // Token expiry: inspect only the entry matching this token.
        let tokens_resp = self
            .get(
                &format!("/rest/v0/users/{user_id}/authentication_tokens"),
                &headers,
            )
            .await?;
        if tokens_resp.status == 200 {
            if let Some(list) = read_json_body(&tokens_resp).and_then(|v| v.as_array().cloned()) {
                for entry in list {
                    if entry.get("id").and_then(Value::as_str) == Some(token) {
                        if let Some(exp_ms) = entry
                            .get("expiration")
                            .and_then(Value::as_f64)
                            .filter(|v| v.is_finite())
                        {
                            if let Some(dt) =
                                Utc.timestamp_millis_opt(exp_ms.round() as i64).single()
                            {
                                summary.expires_at =
                                    Some(dt.to_rfc3339_opts(SecondsFormat::Millis, true));
                            }
                        }
                    }
                }
            }
        }

        if user.get("permission").and_then(Value::as_str) == Some("admin") {
            summary.is_read_only = Some(false);
            summary.can_read_alarms = Some(true);
            summary.can_read_messages = Some(true);
            summary.can_read_backup_logs = Some(true);
            summary.error_code = Some(XcpNgCollectionErrorCode::TokenNotReadOnly);
            summary.error_message = Some(format!(
                "The API token belongs to {}, a Xen Orchestra administrator: it can change every pool. OneUptime holds only read-only tokens: create one for a user holding a copy of the built-in Read only role.",
                summary.user_name.as_deref().unwrap_or("a user")
            ));
            return Ok(summary);
        }

        let priv_resp = self
            .get(
                &format!("/rest/v0/users/{user_id}/acl-privileges?fields=action,resource,effect"),
                &headers,
            )
            .await?;
        if priv_resp.status != 200 {
            summary.error_code = Some(XcpNgCollectionErrorCode::ApiError);
            summary.error_message = Some(format!(
                "Xen Orchestra at {} did not list the token's privileges (HTTP {}). Reading roles needs Xen Orchestra 6.9 or later.",
                self.where_str, priv_resp.status
            ));
            return Ok(summary);
        }

        let allowed: Vec<(String, String)> = read_json_body(&priv_resp)
            .and_then(|v| v.as_array().cloned())
            .unwrap_or_default()
            .into_iter()
            .filter_map(|p| {
                let obj = p.as_object()?;
                if obj.get("effect").and_then(Value::as_str) == Some("deny") {
                    return None;
                }
                let action = obj
                    .get("action")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let resource = obj
                    .get("resource")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                Some((action, resource))
            })
            .collect();

        let reads = |resource: &str| -> bool {
            allowed
                .iter()
                .any(|(a, r)| a == "read" && (r == resource || r == "*"))
        };
        let is_read_only = allowed.iter().all(|(a, _)| a == "read");
        let can_read_alarms = reads("alarm");
        let can_read_messages = reads("message");
        let can_read_backup_logs = reads("backup-log");

        summary.is_read_only = Some(is_read_only);
        summary.can_read_alarms = Some(can_read_alarms);
        summary.can_read_messages = Some(can_read_messages);
        summary.can_read_backup_logs = Some(can_read_backup_logs);

        if !is_read_only {
            let writes: Vec<String> = allowed
                .iter()
                .filter(|(a, _)| a != "read")
                .map(|(a, r)| format!("{r}:{a}"))
                .take(5)
                .collect();
            summary.error_code = Some(XcpNgCollectionErrorCode::TokenNotReadOnly);
            summary.error_message = Some(format!(
                "The API token of {} may change Xen Orchestra ({}). OneUptime holds only read-only tokens: give the user a copy of the built-in Read only role and nothing else.",
                summary.user_name.as_deref().unwrap_or("its user"),
                writes.join(", ")
            ));
            return Ok(summary);
        }

        if !can_read_alarms || !can_read_messages || !can_read_backup_logs {
            let mut missing = Vec::new();
            if !can_read_alarms {
                missing.push("alarms");
            }
            if !can_read_messages {
                missing.push("messages");
            }
            if !can_read_backup_logs {
                missing.push("backup logs");
            }
            summary.error_code = Some(XcpNgCollectionErrorCode::TokenCannotReadAlarms);
            summary.error_message = Some(format!(
                "The API token of {} cannot read {}. Give the user a copy of Xen Orchestra's built-in Read only role.",
                summary.user_name.as_deref().unwrap_or("its user"),
                missing.join(" or ")
            ));
        }

        Ok(summary)
    }
}

#[derive(Debug, Clone)]
struct TokenCheckCache {
    settings_version: i64,
    checked_at_ms: i64,
    summary: XcpNgApiTokenSummary,
}

#[derive(Debug, Default, Clone)]
struct ConnectionState {
    previous_untimed_series: HashMap<String, OpenMetricsSample>,
    previous_target: Option<XcpNgTarget>,
    counter_start_times: HashMap<String, i64>,
    token_check: Option<TokenCheckCache>,
}

/// In-memory per-connection state across Xen Orchestra collections (staleness tracking,
/// counter start times, hourly token cache).
#[derive(Debug, Default, Clone)]
pub struct XenOrchestraCollectorState {
    inner: Arc<Mutex<HashMap<String, ConnectionState>>>,
}

impl XenOrchestraCollectorState {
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
        let mut guard = self.inner.lock();
        let state = guard.get_mut(connection_id)?;
        let target = state.previous_target.clone()?;
        if state.previous_untimed_series.is_empty() {
            return None;
        }
        let prev = std::mem::take(&mut state.previous_untimed_series);
        let stale = build_stale_markers(&prev, failed_at_ms, &target, scope_version);
        (stale.resource_count > 0).then_some(stale.resource_metrics)
    }
}

/// Parses an OpenMetrics scrape and validates that at least one `xcp_*` sample is present.
pub fn read_scrape(
    body: &str,
    where_str: &str,
) -> Result<OpenMetricsParseResult, XcpNgCollectorError> {
    let parsed = parse_openmetrics_text(body);
    if !parsed.samples.iter().any(|s| s.name.starts_with("xcp_")) {
        if body.contains(XO_NO_CONNECTED_HOSTS) {
            return Err(XcpNgCollectorError::decision(
                XcpNgCollectionErrorCode::NoPools,
                format!(
                    "Xen Orchestra at {where_str} is connected to no pool (\"{XO_NO_CONNECTED_HOSTS}\"). Add or reconnect your pools in Xen Orchestra."
                ),
            ));
        }
        if parsed.samples.is_empty() && parsed.invalid_line_count > 0 {
            return Err(XcpNgCollectorError::decision(
                XcpNgCollectionErrorCode::NotXenOrchestra,
                format!(
                    "{where_str} did not answer with OpenMetrics (it began \"{}\"). Enter the address you open Xen Orchestra at.",
                    parsed.first_invalid_line.as_deref().unwrap_or("")
                ),
            ));
        }
        return Err(XcpNgCollectorError::decision(
            XcpNgCollectionErrorCode::NoPools,
            format!("Xen Orchestra at {where_str} serves no XCP-ng series: it reports no connected pool."),
        ));
    }
    Ok(parsed)
}

fn describe_pools(pools: &[XcpNgPoolSummary]) -> String {
    pools
        .iter()
        .map(|p| p.pool_name.as_deref().unwrap_or(p.pool_id.as_str()))
        .collect::<Vec<_>>()
        .join(", ")
}

fn error_ctx(address: &XcpNgAddress) -> XcpNgErrorContext<'_> {
    XcpNgErrorContext {
        host: &address.host,
        port: address.port,
        what: "Xen Orchestra",
    }
}

/// Xen Orchestra OpenMetrics + REST events collector & tester (`XenOrchestraCollector`).
#[derive(Debug)]
pub struct XenOrchestraCollector;

impl XenOrchestraCollector {
    /// Collects one Xen Orchestra connection, attaching failed-read stale markers when applicable.
    pub async fn collect_with_deps(
        job: &XcpNgCollectionJob,
        state_store: &XenOrchestraCollectorState,
        deps: &XcpNgCollectorDeps,
    ) -> XcpNgCollectionReport {
        let mut report = Self::read(job, state_store, deps).await;
        if report.status == "Failed" {
            let failed_at_ms = chrono::DateTime::parse_from_rfc3339(&report.collected_at)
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
        state_store: &XenOrchestraCollectorState,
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

        let address =
            match normalize_xcp_ng_address(&job.address, XcpNgConnectionType::XenOrchestra) {
                Ok(addr) => addr,
                Err(err) => {
                    report.error_code = Some(XcpNgCollectionErrorCode::InvalidAddress);
                    report.error_message = Some(err);
                    return Self::finish(report, started_at, deps);
                }
            };
        let where_str = address.endpoint_key();

        let Some(secret) = job.open_metrics_secret.as_deref().filter(|s| !s.is_empty()) else {
            report.error_code = Some(XcpNgCollectionErrorCode::WrongSecret);
            report.error_message = Some(
                "No OpenMetrics secret is saved for this Xen Orchestra. Enter it on the connection's page."
                    .to_string(),
            );
            return Self::finish(report, started_at, deps);
        };

        let budget = deps
            .collection_timeout
            .unwrap_or_else(|| get_collection_budget(job.collection_interval_in_minutes));

        let outcome: Result<(), XcpNgCollectorError> = async {
            let pinned = (deps.resolve)(&address.host, address.port, "Xen Orchestra").await?;
            let transport = (deps.create_transport)(
                &address,
                pinned,
                job.trusted_certificate_fingerprint.clone(),
                None,
            );
            let client = XenOrchestraClient::new(
                Arc::clone(&transport),
                &address.host,
                address.port,
                &deps.scope_version,
            );

            let scrape_time_ms = (deps.now)().timestamp_millis();
            let body = match tokio::time::timeout(budget, client.read_metrics(secret)).await {
                Ok(res) => res?,
                Err(_) => {
                    return Err(XcpNgCollectorError::decision(
                        XcpNgCollectionErrorCode::TimedOut,
                        format!(
                            "Reading Xen Orchestra at {where_str} took longer than {} seconds. Collect it less often, or check Xen Orchestra's load.",
                            budget.as_secs().max(1)
                        ),
                    ));
                }
            };

            let parsed = read_scrape(&body, &where_str)?;
            let target = XcpNgTarget {
                host: address.host.clone(),
                port: address.port,
            };

            let (prev_untimed, mut counter_starts) = {
                let mut guard = state_store.inner.lock();
                let st = guard
                    .entry(job.xcp_ng_connection_id.clone())
                    .or_default();
                (st.previous_untimed_series.clone(), st.counter_start_times.clone())
            };

            let built = build_xcp_ng_otlp(
                &parsed.samples,
                scrape_time_ms,
                &target,
                &deps.scope_version,
                Some(&prev_untimed),
                Some(&mut counter_starts),
            );

            let payload_bytes = serde_json::to_vec(&built.resource_metrics)
                .map(|b| b.len())
                .unwrap_or(0);
            if payload_bytes > deps.max_payload_bytes {
                return Err(XcpNgCollectorError::decision(
                    XcpNgCollectionErrorCode::PayloadTooLarge,
                    format!(
                        "This Xen Orchestra's read is {} of metrics, more than the {} one probe upload takes. Use the XCP-ng Agent for it.",
                        format_size(payload_bytes),
                        format_size(deps.max_payload_bytes)
                    ),
                ));
            }

            {
                let mut guard = state_store.inner.lock();
                let st = guard
                    .entry(job.xcp_ng_connection_id.clone())
                    .or_default();
                st.previous_untimed_series = built.untimed_series;
                st.previous_target = Some(target);
                st.counter_start_times = counter_starts;
            }

            let mut warnings = Vec::new();
            if parsed.invalid_line_count > 0 {
                warnings.push(format!(
                    "{} line(s) of Xen Orchestra's answer were not OpenMetrics and were left out, the first: {}",
                    parsed.invalid_line_count,
                    parsed.first_invalid_line.as_deref().unwrap_or("")
                ));
            }

            let pools = summarize_pools(&parsed.samples);
            let mut api_token_summary = None;

            if let Some(token) = job.api_token.as_deref().filter(|s| !s.is_empty()) {
                let checked = Self::check_token_at_most_hourly(
                    &client,
                    token,
                    &job.xcp_ng_connection_id,
                    job.settings_version,
                    state_store,
                    deps,
                )
                .await;

                if let Some(events_state) = job.events.as_ref() {
                    let pool_ids: Vec<String> = pools.iter().map(|p| p.pool_id.clone()).collect();
                    let events_report = XenOrchestraEventsReader::read(XoEventsReadRequest {
                        transport: Arc::clone(&transport),
                        where_str: where_str.clone(),
                        token: token.to_string(),
                        state: events_state,
                        pool_ids: &pool_ids,
                        token_summary: Some(&checked),
                        now: Arc::clone(&deps.now),
                        budget: XO_EVENTS_READ_BUDGET.min(budget),
                        probe_version: &deps.scope_version,
                    })
                    .await;
                    warnings.extend(events_report.warnings.clone());
                    report.events = Some(events_report);
                }

                api_token_summary = Some(checked);
            }

            report.status = "Succeeded".to_string();
            report.resource_metrics = Some(built.resource_metrics);
            report.summary = Some(XcpNgCollectionSummary {
                connection_type: XcpNgConnectionType::XenOrchestra,
                pools,
                api_token: api_token_summary,
                master_address: None,
                master_host_name: None,
                product_name: None,
                product_version: None,
                xapi_version: None,
                account: None,
                resource_count: Some(built.resource_count),
                datapoint_count: Some(built.datapoint_count),
                warnings,
            });
            Ok(())
        }
        .await;

        if let Err(err) = outcome {
            let classified = classify_xcp_ng_error(
                &err,
                error_ctx(&address),
                job.trusted_certificate_fingerprint.as_deref(),
            );
            report.status = "Failed".to_string();
            report.error_code = Some(classified.code);
            report.error_message = Some(classified.message);
            report.presented_certificate = classified.presented_certificate;
        }

        Self::finish(report, started_at, deps)
    }

    async fn check_token_at_most_hourly(
        client: &XenOrchestraClient,
        token: &str,
        connection_id: &str,
        settings_version: i64,
        state_store: &XenOrchestraCollectorState,
        deps: &XcpNgCollectorDeps,
    ) -> XcpNgApiTokenSummary {
        let now_ms = (deps.now)().timestamp_millis();
        let interval_ms = i64::try_from(
            deps.token_check_interval
                .unwrap_or(XO_TOKEN_CHECK_INTERVAL)
                .as_millis(),
        )
        .unwrap_or(3_600_000);

        {
            let guard = state_store.inner.lock();
            if let Some(last) = guard
                .get(connection_id)
                .and_then(|st| st.token_check.as_ref())
            {
                if last.settings_version == settings_version
                    && now_ms.saturating_sub(last.checked_at_ms) < interval_ms
                {
                    return last.summary.clone();
                }
            }
        }

        match client.read_api_token(token).await {
            Ok(summary) => {
                let mut guard = state_store.inner.lock();
                let st = guard.entry(connection_id.to_string()).or_default();
                st.token_check = Some(TokenCheckCache {
                    settings_version,
                    checked_at_ms: now_ms,
                    summary: summary.clone(),
                });
                summary
            }
            Err(err) => XcpNgApiTokenSummary {
                error_code: Some(XcpNgCollectionErrorCode::ApiError),
                error_message: Some(format!("The API token could not be checked: {err}")),
                ..Default::default()
            },
        }
    }

    /// Runs a Xen Orchestra connection test (`XenOrchestraCollector.test`).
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

        let address =
            match normalize_xcp_ng_address(&job.address, XcpNgConnectionType::XenOrchestra) {
                Ok(addr) => addr,
                Err(err) => {
                    report.error_code = Some(XcpNgCollectionErrorCode::InvalidAddress);
                    report.error_message = Some(err);
                    return Self::finish_test(report, started_at, deps);
                }
            };
        let where_str = address.endpoint_key();

        let mut summary = XcpNgCollectionSummary {
            connection_type: XcpNgConnectionType::XenOrchestra,
            pools: Vec::new(),
            api_token: None,
            master_address: None,
            master_host_name: None,
            product_name: None,
            product_version: None,
            xapi_version: None,
            account: None,
            resource_count: None,
            datapoint_count: None,
            warnings: Vec::new(),
        };

        let test_timeout = deps.test_timeout.unwrap_or(XO_TEST_TIME);

        let outcome: Result<(), XcpNgCollectorError> = async {
            let pinned = (deps.resolve)(&address.host, address.port, "Xen Orchestra").await?;
            let transport = (deps.create_transport)(
                &address,
                pinned,
                job.trusted_certificate_fingerprint.clone(),
                None,
            );
            let client = XenOrchestraClient::new(
                transport,
                &address.host,
                address.port,
                &deps.scope_version,
            );

            match tokio::time::timeout(
                test_timeout,
                Self::test_with_client(&client, job, &where_str, &mut summary),
            )
            .await
            {
                Ok(res) => res,
                Err(_) => Err(XcpNgCollectorError::decision(
                    XcpNgCollectionErrorCode::TimedOut,
                    format!(
                        "Xen Orchestra at {where_str} did not finish the test within {} seconds.",
                        test_timeout.as_secs().max(1)
                    ),
                )),
            }
        }
        .await;

        match outcome {
            Ok(()) => {
                report.status = "Succeeded".to_string();
                report.summary = Some(summary);
            }
            Err(err) => {
                let classified = classify_xcp_ng_error(
                    &err,
                    error_ctx(&address),
                    job.trusted_certificate_fingerprint.as_deref(),
                );
                report.status = "Failed".to_string();
                report.error_code = Some(classified.code);
                report.error_message = Some(classified.message);
                report.presented_certificate = classified.presented_certificate;
                if !summary.pools.is_empty() || summary.api_token.is_some() {
                    report.summary = Some(summary);
                }
            }
        }

        Self::finish_test(report, started_at, deps)
    }

    async fn test_with_client(
        client: &XenOrchestraClient,
        job: &XcpNgConnectionTestJob,
        where_str: &str,
        summary: &mut XcpNgCollectionSummary,
    ) -> Result<(), XcpNgCollectorError> {
        if let Err(err) = client.check_plugin_answers().await {
            if matches!(
                err,
                XcpNgCollectorError::Decision {
                    code: XcpNgCollectionErrorCode::PluginNotLoaded,
                    ..
                }
            ) {
                if let Some(token) = job.api_token.as_deref().filter(|s| !s.is_empty()) {
                    if let Ok(Some(state)) = client.read_plugin_state(token).await {
                        match state {
                            XenOrchestraPluginState::Missing => {
                                return Err(XcpNgCollectorError::decision(
                                    XcpNgCollectionErrorCode::PluginUnavailable,
                                    format!(
                                        "Xen Orchestra at {where_str} has no OpenMetrics plugin to load: it needs Xen Orchestra 6.9 or later, and on the Xen Orchestra Appliance a Premium licence. Without one, connect each pool with XAPI instead."
                                    ),
                                ));
                            }
                            XenOrchestraPluginState::NotLoaded => {
                                return Err(XcpNgCollectorError::decision(
                                    XcpNgCollectionErrorCode::PluginNotLoaded,
                                    format!(
                                        "Xen Orchestra at {where_str} has the OpenMetrics plugin, but it is not loaded. Load openmetrics under Settings, then Plugins, and turn on Auto-load so it comes back after a restart."
                                    ),
                                ));
                            }
                            XenOrchestraPluginState::Loaded => {}
                        }
                    }
                }
            }
            return Err(err);
        }

        let Some(secret) = job.open_metrics_secret.as_deref().filter(|s| !s.is_empty()) else {
            return Err(XcpNgCollectorError::decision(
                XcpNgCollectionErrorCode::WrongSecret,
                "Enter the OpenMetrics plugin's secret, from Settings, then Plugins, then openmetrics in Xen Orchestra.",
            ));
        };

        let body = client.read_metrics(secret).await?;
        let parsed = read_scrape(&body, where_str)?;
        summary.pools = summarize_pools(&parsed.samples);
        if summary.pools.is_empty() {
            return Err(XcpNgCollectorError::decision(
                XcpNgCollectionErrorCode::NoPools,
                format!("Xen Orchestra at {where_str} reports no pool."),
            ));
        }

        let Some(token) = job.api_token.as_deref().filter(|s| !s.is_empty()) else {
            summary.warnings.push(format!(
                "Xen Orchestra answers with {} pool(s): {}. No API token was given: metrics need none; alarms and backups will.",
                summary.pools.len(),
                describe_pools(&summary.pools)
            ));
            return Ok(());
        };

        let token_summary = client.read_api_token(token).await?;
        let token_err = token_summary.error_code.map(|code| {
            (
                code,
                token_summary
                    .error_message
                    .clone()
                    .unwrap_or_else(|| "The API token is not usable.".to_string()),
            )
        });
        summary.api_token = Some(token_summary);
        if let Some((code, msg)) = token_err {
            return Err(XcpNgCollectorError::decision(code, msg));
        }
        Ok(())
    }

    fn finish(
        mut report: XcpNgCollectionReport,
        started_at: chrono::DateTime<Utc>,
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
        started_at: chrono::DateTime<Utc>,
        deps: &XcpNgCollectorDeps,
    ) -> XcpNgConnectionTestReport {
        let elapsed = (deps.now)()
            .signed_duration_since(started_at)
            .num_milliseconds();
        report.duration_in_ms = u64::try_from(elapsed.max(0)).unwrap_or(0);
        report
    }
}
