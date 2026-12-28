//! Shared SSRF/IP-pinning egress guard, custom-CA HTTP client, and check/freshness runner
//! for all 12 Data Observability engines on the probe.

use super::*;
use async_trait::async_trait;
use http::{HeaderMap, HeaderName, HeaderValue, Method};
use ou_data_source_reader::http::{CheckRunError, DataCheckRestarts, EngineError};
use ou_http_kit::{
    classify_ip, pinned_client, unanswered_reason, AddressTier, AllowlistEntry, Hosts, SsrfPolicy,
};
use ou_security_connectors::transport::{
    ConnectorTransport, HttpBody, HttpRequest, HttpResponse, TransportError,
};
use std::collections::BTreeMap;
use std::net::IpAddr;

/// Maximum HTTP response body size accepted from a Data Observability HTTP API (`32 MiB`).
pub(super) const MAX_DO_HTTP_RESPONSE_BYTES: usize = 32 * 1024 * 1024;
/// Default timeout for DNS resolution before opening a database or API connection.
const DNS_LOOKUP_TIMEOUT: Duration = Duration::from_secs(10);

/// Shared collection context passed across engine collectors to avoid wide argument lists.
pub(super) struct CollectCtx<'a> {
    pub(super) connection_string: &'a str,
    pub(super) work: &'a DataObservabilityProbeStoreWork,
    pub(super) secrets: &'a [String],
    pub(super) trusted_cas: &'a TrustedCas,
    pub(super) policy: &'a SsrfPolicy,
}

/// Default SSRF policy for probe-local Data Observability collections:
/// permits public networks, RFC 1918 private VPCs, and local host-networked databases
/// (`127.0.0.0/8`, `::1`, `localhost`), while strictly rejecting cloud metadata / link-local
/// / unspecified / multicast addresses (`169.254.169.254`, `169.254.0.0/16`, `fe80::/10`,
/// `fd00:ec2::254`, `0.0.0.0`, `metadata.google.internal`, etc.).
pub fn default_data_observability_ssrf_policy() -> SsrfPolicy {
    SsrfPolicy {
        allowlist: [
            AllowlistEntry::parse("127.0.0.0/8"),
            AllowlistEntry::parse("::1/128"),
            AllowlistEntry::parse("localhost"),
        ]
        .into_iter()
        .flatten()
        .collect(),
        ..SsrfPolicy::egress(false)
    }
}

fn is_host_allowlisted(host: &str, policy: &SsrfPolicy) -> bool {
    policy
        .allowlist
        .iter()
        .any(|entry| entry.matches_host(host))
}

fn is_ip_allowed(ip: IpAddr, policy: &SsrfPolicy) -> bool {
    if policy.allowlist.iter().any(|entry| entry.matches_ip(ip)) {
        return true;
    }
    match classify_ip(ip) {
        AddressTier::Public => true,
        AddressTier::Private => policy.allow_private_networks,
        AddressTier::Forbidden => false,
    }
}

/// The hosts that a policy lets the probe connect to.
pub(super) struct AllowedHosts<'a>(pub(super) &'a SsrfPolicy);

#[async_trait]
impl Hosts for AllowedHosts<'_> {
    async fn addresses(&self, host: &str, port: u16) -> Result<Vec<IpAddr>, String> {
        resolve_and_pin_host(host, port, self.0).await
    }
}

/// Validates `host` against `policy`, resolves DNS if needed, rejects any forbidden or
/// disallowed IP address (including cloud IMDS / link-local), and returns deduplicated
/// IPv4-first pinned IP addresses so callers never suffer TOCTOU DNS rebinding.
pub(super) async fn resolve_and_pin_host(
    host: &str,
    port: u16,
    policy: &SsrfPolicy,
) -> Result<Vec<IpAddr>, String> {
    let bare = host
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim_end_matches('.');
    if bare.is_empty() {
        return Err("Database host is empty.".to_string());
    }

    if let Ok(ip) = bare.parse::<IpAddr>() {
        if !is_ip_allowed(ip, policy) {
            return Err(format!(
                "Refused connection to disallowed address {bare} (SSRF policy)."
            ));
        }
        return Ok(vec![ip]);
    }

    if !is_host_allowlisted(bare, policy) {
        match policy.tier_of_name(bare) {
            AddressTier::Forbidden => {
                return Err(format!(
                    "Refused connection to forbidden host {bare} (SSRF policy)."
                ));
            }
            AddressTier::Private if !policy.allow_private_networks => {
                return Err(format!(
                    "Refused connection to private host {bare} (SSRF policy)."
                ));
            }
            AddressTier::Private | AddressTier::Public => {}
        }
    }

    let lookup = tokio::time::timeout(DNS_LOOKUP_TIMEOUT, tokio::net::lookup_host((bare, port)))
        .await
        .map_err(|_| format!("Timed out resolving database host {bare}."))?
        .map_err(|err| format!("Could not resolve database host {bare}: {err}"))?;

    let mut ipv4 = Vec::new();
    let mut ipv6 = Vec::new();
    let mut saw_any = false;
    for addr in lookup {
        saw_any = true;
        let ip = addr.ip();
        if !is_ip_allowed(ip, policy) {
            return Err(format!(
                "Refused connection to host {bare}: resolved to disallowed address {ip} (SSRF policy)."
            ));
        }
        if ip.is_ipv4() {
            if !ipv4.contains(&ip) {
                ipv4.push(ip);
            }
        } else if !ipv6.contains(&ip) {
            ipv6.push(ip);
        }
    }
    if !saw_any {
        return Err(format!("Database host {bare} resolved to no IP addresses."));
    }
    ipv4.extend(ipv6);
    Ok(ipv4)
}

/// Validates a URL's scheme (`http`/`https`) and host against `policy`, returning
/// `(parsed_url, pinned_ips)`.
pub(super) async fn validate_and_pin_url(
    raw_url: &str,
    policy: &SsrfPolicy,
) -> Result<(Url, Vec<IpAddr>), String> {
    let parsed = Url::parse(raw_url).map_err(|e| format!("Invalid URL: {e}"))?;
    let scheme = parsed.scheme();
    if scheme != "http" && scheme != "https" {
        return Err(format!("Refused unsupported URL scheme \"{scheme}\"."));
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| "URL has no host.".to_string())?;
    let port = parsed.port_or_known_default().unwrap_or(443);
    let pinned = resolve_and_pin_host(host, port, policy).await?;
    Ok((parsed, pinned))
}

/// Guarded HTTP response with bounded UTF-8 body text.
#[derive(Debug, Clone)]
pub(super) struct GuardedHttpResponse {
    pub(super) status: u16,
    pub(super) headers: HeaderMap,
    pub(super) body_text: String,
}

/// Outbound HTTP client for Data Observability engines honoring `SsrfPolicy`, DNS IP pinning,
/// zero redirect following, bounded body reads, process roots (`NODE_EXTRA_CA_CERTS`), and
/// explicit [`TrustedCas`].
#[derive(Debug, Clone)]
pub(super) struct GuardedHttpClient {
    trusted_cas: TrustedCas,
    policy: SsrfPolicy,
    default_timeout: Duration,
}

impl GuardedHttpClient {
    pub(super) fn new(
        trusted_cas: &TrustedCas,
        policy: &SsrfPolicy,
        default_timeout: Duration,
    ) -> Self {
        Self {
            trusted_cas: trusted_cas.clone(),
            policy: policy.clone(),
            default_timeout,
        }
    }

    pub(super) async fn send(
        &self,
        method: Method,
        raw_url: &str,
        headers: &[(String, String)],
        body: Option<Vec<u8>>,
        timeout: Option<Duration>,
    ) -> Result<GuardedHttpResponse, String> {
        let (parsed, pinned_ips) = validate_and_pin_url(raw_url, &self.policy).await?;
        let req_timeout = timeout.unwrap_or(self.default_timeout);

        let builder = self
            .trusted_cas
            .trusted_by(Client::builder())
            .redirect(reqwest::redirect::Policy::none())
            .timeout(req_timeout);

        let client = pinned_client(builder, &parsed, pinned_ips)
            .build()
            .map_err(|e| e.to_string())?;
        let mut header_map = HeaderMap::new();
        for (k, v) in headers {
            if let (Ok(name), Ok(val)) = (
                HeaderName::from_bytes(k.as_bytes()),
                HeaderValue::from_str(v),
            ) {
                header_map.insert(name, val);
            }
        }

        let mut req = client.request(method, parsed).headers(header_map);
        if let Some(payload) = body {
            req = req.body(payload);
        }

        let unanswered = |error: reqwest::Error| unanswered_reason(&error, &[]).to_string();
        let mut resp = req.send().await.map_err(unanswered)?;
        let status = resp.status().as_u16();
        let resp_headers = resp.headers().clone();

        let mut bytes = Vec::new();
        while let Some(chunk) = resp.chunk().await.map_err(unanswered)? {
            if bytes.len().saturating_add(chunk.len()) > MAX_DO_HTTP_RESPONSE_BYTES {
                return Err(format!(
                    "Response body exceeded maximum allowed size ({MAX_DO_HTTP_RESPONSE_BYTES} bytes)."
                ));
            }
            bytes.extend_from_slice(&chunk);
        }

        let body_text = String::from_utf8_lossy(&bytes).into_owned();
        Ok(GuardedHttpResponse {
            status,
            headers: resp_headers,
            body_text,
        })
    }

    #[cfg(test)]
    pub(super) async fn send_json(
        &self,
        method: Method,
        raw_url: &str,
        extra_headers: &[(String, String)],
        json_body: Option<&Value>,
        timeout: Option<Duration>,
    ) -> Result<GuardedHttpResponse, String> {
        let mut headers = Vec::with_capacity(extra_headers.len() + 2);
        headers.push(("Accept".to_string(), "application/json".to_string()));
        let body = if let Some(val) = json_body {
            headers.push(("Content-Type".to_string(), "application/json".to_string()));
            Some(val.to_string().into_bytes())
        } else {
            None
        };
        headers.extend(extra_headers.iter().cloned());
        self.send(method, raw_url, &headers, body, timeout).await
    }
}

/// How the readers shared with the server send their requests, none of which sets TLS options or a
/// size limit of its own.
#[async_trait]
impl ConnectorTransport for GuardedHttpClient {
    async fn send(&self, request: HttpRequest) -> Result<HttpResponse, TransportError> {
        let mut headers = request.headers;
        let body = request.body.map(|body| match body {
            HttpBody::Text(text) => text,
            HttpBody::Form(fields) => {
                headers.push((
                    "Content-Type".to_string(),
                    "application/x-www-form-urlencoded".to_string(),
                ));
                url::form_urlencoded::Serializer::new(String::new())
                    .extend_pairs(fields)
                    .finish()
            }
        });
        let answer = GuardedHttpClient::send(
            self,
            request.method,
            &request.url,
            &headers,
            body.map(String::into_bytes),
            Some(request.timeout),
        )
        .await
        .map_err(TransportError::new)?;
        let mut answered: BTreeMap<String, String> = BTreeMap::new();
        for (name, value) in &answer.headers {
            let Ok(value) = value.to_str() else {
                continue;
            };
            answered
                .entry(name.as_str().to_string())
                .and_modify(|values| {
                    values.push_str(", ");
                    values.push_str(value);
                })
                .or_insert_with(|| value.to_string());
        }
        Ok(HttpResponse::new(answer.status, answer.body_text, answered))
    }
}

/// Converts a JSON value to a [`Cell`] matching `ou-database-agent::rows::Cell`.
pub(super) fn json_value_to_cell(val: &Value) -> Cell {
    match val {
        Value::Null => Cell::Null,
        Value::Bool(b) => Cell::Bool(*b),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Cell::Int(i)
            } else if let Some(u) = n.as_u64() {
                Cell::UInt(u)
            } else if let Some(f) = n.as_f64() {
                Cell::Float(f)
            } else {
                Cell::Text(n.to_string())
            }
        }
        Value::String(s) => Cell::Text(s.clone()),
        other => Cell::Text(other.to_string()),
    }
}

/// Converts a JSON object row (lowercased keys) into a [`Row`].
pub(super) fn json_map_to_row(map: &Map<String, Value>) -> Row {
    Row {
        cells: map
            .iter()
            .map(|(k, v)| (k.to_ascii_lowercase(), json_value_to_cell(v)))
            .collect(),
    }
}

/// Parses a non-negative integer count from an optional JSON value.
pub(super) fn read_count_json(value: Option<&Value>) -> Option<u64> {
    let cell = json_value_to_cell(value?);
    read_count(&cell)
}

/// Stringifies an optional JSON value, clamped to `max_utf16` code units.
pub(super) fn stringify_json(value: Option<&Value>, max_utf16: usize) -> String {
    let raw = match value {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Bool(b)) => b.to_string(),
        Some(Value::Number(n)) => n.to_string(),
        Some(other) => other.to_string(),
    };
    utf16_prefix(raw.trim(), max_utf16).to_string()
}

/// Async query runner implemented by each Data Observability engine client for executing
/// planned read-only aggregate checks, failing-row samples, and freshness column reads.
#[async_trait]
pub(super) trait CheckQueryRunner {
    async fn run_check_query(
        &mut self,
        sql: &str,
        params: &[String],
        max_bytes_scanned: Option<u64>,
    ) -> Result<Vec<Row>, EngineError>;
}

/// Executes all planned checks (with failing-row sampling + masking and once-per-check transient
/// restart via [`DataCheckRestarts`]) and freshness reads through `runner`.
pub(super) async fn execute_checks_and_freshness<R: CheckQueryRunner>(
    work: &DataObservabilityProbeStoreWork,
    secrets: &[String],
    collected_at: DateTime<Utc>,
    runner: &mut R,
) -> (
    Vec<String>,
    Option<Vec<DataCheckRunResult>>,
    HashMap<String, Option<u64>>,
) {
    execute_checks_and_freshness_with_restarts(
        work,
        secrets,
        collected_at,
        runner,
        DataCheckRestarts::new(),
    )
    .await
}

/// Same as [`execute_checks_and_freshness`], with an explicit [`DataCheckRestarts`] controller
/// (for deterministic no-sleep tests).
pub(super) async fn execute_checks_and_freshness_with_restarts<R: CheckQueryRunner>(
    work: &DataObservabilityProbeStoreWork,
    secrets: &[String],
    collected_at: DateTime<Utc>,
    runner: &mut R,
    mut restarts: DataCheckRestarts,
) -> (
    Vec<String>,
    Option<Vec<DataCheckRunResult>>,
    HashMap<String, Option<u64>>,
) {
    let mut extra_warnings = Vec::new();
    let mut check_results = Vec::new();
    let sanitize = |msg: &str| sanitize_error_message(msg, secrets);

    for check in &work.checks {
        let max_bytes = check.limits.as_ref().and_then(|l| l.max_bytes_scanned);
        let run = match runner
            .run_check_query(&check.sql, &check.params, max_bytes)
            .await
        {
            Ok(rows) => Ok((rows, None)),
            Err(first) => match restarts.begin_restart(&first).await {
                None => Err(CheckRunError {
                    message: first.into_message(),
                    restart_note: None,
                }),
                Some(wait_ms) => match runner
                    .run_check_query(&check.sql, &check.params, max_bytes)
                    .await
                {
                    Ok(rows) => Ok((rows, Some(DataCheckRestarts::finish_restart_ok(&first)))),
                    Err(again) => Err(restarts.finish_restart_err(again, wait_ms)),
                },
            },
        };
        match run {
            Ok((rows, restarted_after)) => {
                let values: Vec<DataCheckSegmentValue> =
                    read_check_rows(&check.check_type, check.is_segmented, &rows)
                        .into_iter()
                        .map(Into::into)
                        .collect();
                let failing_rows = match &check.sample {
                    None => None,
                    Some(sample) => {
                        if values.iter().any(|v| v.value > 0.0) {
                            match runner
                                .run_check_query(&sample.sql, &sample.params, max_bytes)
                                .await
                            {
                                Ok(sample_rows) => {
                                    Some(mask_failing_rows(&sample_rows, &sample.masked_columns))
                                }
                                Err(_) => None,
                            }
                        } else {
                            Some(Vec::new())
                        }
                    }
                };
                check_results.push(DataCheckRunResult {
                    check_id: check.check_id.clone(),
                    values,
                    error: None,
                    failing_rows,
                    restarted_after: restarted_after.map(|msg| sanitize(&msg)),
                });
            }
            Err(error) => {
                check_results.push(DataCheckRunResult {
                    check_id: check.check_id.clone(),
                    values: Vec::new(),
                    error: Some(error.describe(&sanitize, MAX_CHECK_ERROR_LENGTH)),
                    failing_rows: None,
                    restarted_after: None,
                });
            }
        }
    }

    let mut freshness_ages = HashMap::new();
    for read in &work.freshness_reads {
        let Some(sql) = read.sql.as_deref() else {
            freshness_ages.insert(read.table_key.clone(), None);
            continue;
        };
        let max_bytes = read.limits.as_ref().and_then(|l| l.max_bytes_scanned);
        match runner.run_check_query(sql, &read.params, max_bytes).await {
            Ok(rows) => {
                let age = rows
                    .first()
                    .and_then(|row| read_freshness_age(row.get("value"), collected_at));
                freshness_ages.insert(read.table_key.clone(), age);
            }
            Err(error) => {
                extra_warnings.push(format!(
                    "The freshness column of {} could not be read: {}",
                    read.table_key,
                    utf16_prefix(&sanitize(&error.into_message()), 200),
                ));
            }
        }
    }

    let reported_checks = (!work.checks.is_empty()).then_some(check_results);
    (extra_warnings, reported_checks, freshness_ages)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_data_source_reader::http::DataSourceBusy;
    use std::collections::VecDeque;

    struct FakeFreshnessRunner {
        collected_at: DateTime<Utc>,
    }

    #[async_trait]
    impl CheckQueryRunner for FakeFreshnessRunner {
        async fn run_check_query(
            &mut self,
            sql: &str,
            _params: &[String],
            _max_bytes_scanned: Option<u64>,
        ) -> Result<Vec<Row>, EngineError> {
            if sql.contains("OK_TABLE") {
                let ts = self.collected_at - chrono::Duration::seconds(90);
                Ok(vec![Row {
                    cells: vec![("value".to_string(), Cell::Time(ts))],
                }])
            } else {
                Err(EngineError::plain("boom with super-secret-pw"))
            }
        }
    }

    #[tokio::test]
    async fn execute_checks_and_freshness_handles_none_sql_age_and_scrubbed_errors() {
        let collected_at = Utc::now();
        let work = DataObservabilityProbeStoreWork {
            data_store_id: "store-1".to_string(),
            engine: Some("bigquery".to_string()),
            probe_connection_variable: "BQ_CONN".to_string(),
            max_tables: 100,
            max_columns: 1000,
            exclusions: Vec::new(),
            checks: Vec::new(),
            freshness_reads: vec![
                PlannedFreshnessRead {
                    table_key: "ds.skipped".to_string(),
                    sql: None,
                    params: Vec::new(),
                    limits: None,
                },
                PlannedFreshnessRead {
                    table_key: "ds.ok".to_string(),
                    sql: Some("SELECT MAX(ts) AS value FROM OK_TABLE".to_string()),
                    params: Vec::new(),
                    limits: None,
                },
                PlannedFreshnessRead {
                    table_key: "ds.failing".to_string(),
                    sql: Some("SELECT MAX(ts) AS value FROM BAD_TABLE".to_string()),
                    params: Vec::new(),
                    limits: None,
                },
            ],
            wait_when_busy: false,
            query_history_lookback_in_seconds: 0,
            watched_tables: Vec::new(),
            skipped_tables: None,
        };
        let secrets = vec!["super-secret-pw".to_string()];
        let mut runner = FakeFreshnessRunner { collected_at };

        let (warnings, check_results, ages) =
            execute_checks_and_freshness(&work, &secrets, collected_at, &mut runner).await;

        assert!(check_results.is_none());
        assert_eq!(ages.get("ds.skipped"), Some(&None));
        assert_eq!(ages.get("ds.ok"), Some(&Some(90)));
        assert!(!ages.contains_key("ds.failing"));
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("ds.failing"));
        assert!(!warnings[0].contains("super-secret-pw"));
    }

    struct ScriptedCheckRunner {
        answers: VecDeque<Result<Vec<Row>, EngineError>>,
        calls: usize,
    }

    #[async_trait]
    impl CheckQueryRunner for ScriptedCheckRunner {
        async fn run_check_query(
            &mut self,
            _sql: &str,
            _params: &[String],
            _max_bytes_scanned: Option<u64>,
        ) -> Result<Vec<Row>, EngineError> {
            self.calls += 1;
            self.answers.pop_front().unwrap_or_else(|| Ok(Vec::new()))
        }
    }

    #[tokio::test]
    async fn execute_checks_restarts_once_on_busy_and_marks_outage_on_double_busy(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let mk_check = |id: &str| PlannedDataCheck {
            check_id: id.to_string(),
            check_type: "null_rate".to_string(),
            is_segmented: false,
            sql: "SELECT 1 AS value".to_string(),
            params: Vec::new(),
            sample: None,
            limits: None,
        };
        let work = DataObservabilityProbeStoreWork {
            data_store_id: "store-1".to_string(),
            engine: Some("databricks".to_string()),
            probe_connection_variable: "DBX_CONN".to_string(),
            max_tables: 100,
            max_columns: 1000,
            exclusions: Vec::new(),
            checks: vec![
                mk_check("recover"),
                mk_check("plain-fail"),
                mk_check("double-busy"),
                mk_check("after-outage"),
            ],
            freshness_reads: Vec::new(),
            wait_when_busy: false,
            query_history_lookback_in_seconds: 0,
            watched_tables: Vec::new(),
            skipped_tables: None,
        };
        let busy = |msg: &str| {
            EngineError::busy(
                msg,
                DataSourceBusy {
                    code: Some("TEMPORARILY_UNAVAILABLE".to_string()),
                    wait_in_ms: None,
                },
            )
        };
        let ok_row = |v: i64| {
            Ok(vec![Row {
                cells: vec![("value".to_string(), Cell::Int(v))],
            }])
        };

        let mut runner = ScriptedCheckRunner {
            answers: VecDeque::from([
                // 1. recover: fails busy with secret, restarts and succeeds.
                Err(busy("Warehouse busy with secret-tok")),
                ok_row(5),
                // 2. plain-fail: non-busy error does not restart.
                Err(EngineError::plain("SQL compilation error")),
                // 3. double-busy: fails busy twice -> restart note + warehouse marked down.
                Err(busy("First transient outage")),
                Err(busy("Still unavailable with secret-tok")),
                // 4. after-outage: warehouse is down so only 1 try (no restart).
                Err(busy("Still down")),
            ]),
            calls: 0,
        };

        let (_, results, _) = execute_checks_and_freshness_with_restarts(
            &work,
            &["secret-tok".to_string()],
            Utc::now(),
            &mut runner,
            DataCheckRestarts::new().without_sleep(),
        )
        .await;
        let checks = results.ok_or("expected check results")?;
        assert_eq!(checks.len(), 4);
        assert_eq!(runner.calls, 6, "2 + 1 + 2 + 1 calls expected");

        assert_eq!(checks[0].error, None);
        assert_eq!(checks[0].values[0].value, 5.0);
        let note = checks[0]
            .restarted_after
            .as_deref()
            .ok_or("expected restarted_after")?;
        assert!(note.contains("Warehouse busy"), "{note}");
        assert!(!note.contains("secret-tok"), "{note}");

        assert!(checks[1]
            .error
            .as_deref()
            .is_some_and(|e| e.contains("SQL compilation error") && !e.contains("started again")));
        assert_eq!(checks[1].restarted_after, None);

        let double_err = checks[2].error.as_deref().ok_or("expected double error")?;
        assert!(
            double_err.contains("The check was started again 10 seconds after"),
            "{double_err}"
        );
        assert!(!double_err.contains("secret-tok"), "{double_err}");
        assert_eq!(checks[2].restarted_after, None);

        assert!(checks[3]
            .error
            .as_deref()
            .is_some_and(|e| e.contains("Still down") && !e.contains("started again")));
        Ok(())
    }
}
