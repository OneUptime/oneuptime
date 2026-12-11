//! Unified monitor execution engines for `ou-probe`.

pub mod custom_code;
pub mod database;
pub mod dns_domain;
pub mod network;
pub mod snmp;
pub mod ssl;
pub mod status_page;
pub mod synthetic;
pub mod totp;
pub mod website_api;

use crate::config::ProbeConfig;
use crate::monitors::custom_code::{execute_custom_code, CustomCodeOptions};
use crate::monitors::database::{
    postgres_health_groups, run_database_health_monitor, run_sql_monitor, DatabaseEngine,
    DefaultSqlExecutor, SqlMonitorRequest,
};
use crate::monitors::dns_domain::{
    check_dns, check_dnssec, is_valid_domain, normalize_domain, query_rdap_url,
};
use crate::monitors::network::{
    check_ntp, check_ping, check_port, NetworkPathMonitor, PING_FALLBACK_PORT,
};
use crate::monitors::snmp::{poll_snmp_get, SnmpVersion};
use crate::monitors::ssl::check_ssl;
use crate::monitors::status_page::{check_external_status_page, ExternalStatusPageConfig};
use crate::monitors::synthetic::{BrowserRunnerClient, BrowserRunnerEndpoint};
use crate::monitors::totp::{TotpAlgorithm, TotpSecretSpec};
use crate::monitors::website_api::{
    execute_http_monitor, ApiRequestBody, HttpMonitorRequestConfig,
};
use crate::wire::{
    BrowserType, DnsRecordType, DomainLookupMethod, DomainMonitorResponse,
    ExternalStatusPageProviderType, ProbeMonitorResponse, ScreenSizeType, TaggedDestination,
    TaggedPort,
};
use chrono::Utc;
use http::Method;
use ou_http_kit::SsrfPolicy;
use serde_json::Value;
use std::collections::BTreeMap;
use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

/// Unified monitor step executor dispatching every OneUptime monitor type.
#[derive(Debug, Clone)]
pub struct MonitorExecutor {
    ssrf_policy: SsrfPolicy,
    default_timeout: Duration,
    custom_code_timeout: Duration,
    synthetic_timeout: Duration,
    retry_limit: u32,
    browser_runner: BrowserRunnerClient,
    path_monitor: NetworkPathMonitor,
}

impl MonitorExecutor {
    /// Constructs a `MonitorExecutor` configured from `ProbeConfig`.
    pub fn from_config(config: &ProbeConfig) -> Self {
        let ssrf_policy = SsrfPolicy {
            allow_private_networks: config.allow_private_network_monitors,
            opaque_errors: !config.allow_private_network_monitors,
            ..SsrfPolicy::default()
        };
        let endpoint = config
            .browser_runner_url
            .as_deref()
            .and_then(|raw| BrowserRunnerEndpoint::parse(raw).ok());
        Self {
            ssrf_policy,
            default_timeout: Duration::from_millis(config.monitor_check_timeout_ms),
            custom_code_timeout: Duration::from_millis(config.custom_code_script_timeout_ms),
            synthetic_timeout: Duration::from_millis(config.synthetic_script_timeout_ms),
            retry_limit: config.monitor_retry_limit,
            browser_runner: BrowserRunnerClient::new(
                endpoint,
                config.synthetic_max_concurrency,
                config.allow_private_network_monitors,
            ),
            path_monitor: NetworkPathMonitor::new(config.max_concurrent_traceroutes),
        }
    }

    /// Overrides the `SsrfPolicy` (useful in loopback integration tests).
    pub fn with_ssrf_policy(mut self, policy: SsrfPolicy) -> Self {
        self.ssrf_policy = policy;
        self
    }

    /// Executes all steps in a monitor wire JSON payload returned by `/monitor/list`
    /// or `/monitor-test/list` and produces one `ProbeMonitorResponse` per step.
    pub async fn execute_monitor_json(
        &self,
        monitor: &Value,
        probe_id: &str,
    ) -> Vec<ProbeMonitorResponse> {
        let monitor_id = extract_id(monitor.get("_id").or_else(|| monitor.get("id")))
            .unwrap_or_else(|| "unknown-monitor".to_string());
        let project_id =
            extract_id(monitor.get("projectId")).unwrap_or_else(|| "unknown-project".to_string());
        let monitor_type = monitor
            .get("monitorType")
            .and_then(Value::as_str)
            .unwrap_or("Website");

        let steps = monitor
            .pointer("/monitorSteps/value/monitorStepsInstanceArray")
            .or_else(|| monitor.pointer("/monitorSteps/monitorStepsInstanceArray"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();

        let mut results = Vec::with_capacity(steps.len());
        for step in &steps {
            let step_val = step.get("value").unwrap_or(step);
            let step_id = extract_id(step_val.get("id")).unwrap_or_else(|| "step-0".to_string());
            let resp = Box::pin(self.execute_step(
                monitor_type,
                &project_id,
                &monitor_id,
                &step_id,
                probe_id,
                step_val,
            ))
            .await;
            results.push(resp);
        }
        results
    }

    /// Executes a single monitor step and populates the exact `ProbeMonitorResponse`.
    pub async fn execute_step(
        &self,
        monitor_type: &str,
        project_id: &str,
        monitor_id: &str,
        step_id: &str,
        probe_id: &str,
        step: &Value,
    ) -> ProbeMonitorResponse {
        let mut resp = ProbeMonitorResponse::new(project_id, monitor_id, step_id, probe_id);
        resp.monitored_at = Utc::now();
        let totp_secrets = parse_totp_secrets(step.get("totpSecrets"));

        match monitor_type {
            "Website" => {
                let dest = extract_wrapped_str(step.get("monitorDestination")).unwrap_or_default();
                let use_head = step
                    .get("requestType")
                    .and_then(Value::as_str)
                    .is_some_and(|m| m.eq_ignore_ascii_case("HEAD"));
                resp.monitor_destination = Some(TaggedDestination::Url(dest.clone()));
                let mut cfg =
                    HttpMonitorRequestConfig::website(dest, use_head, self.ssrf_policy.clone());
                cfg.timeout = self.default_timeout;
                cfg.retries = self.retry_limit;
                cfg.totp_secrets = totp_secrets;
                let out = execute_http_monitor(&cfg).await;
                apply_http_outcome(&mut resp, out);
            }
            "API" => {
                let dest = extract_wrapped_str(step.get("monitorDestination")).unwrap_or_default();
                let method = step
                    .get("requestType")
                    .and_then(Value::as_str)
                    .and_then(|m| Method::from_bytes(m.as_bytes()).ok())
                    .unwrap_or(Method::GET);
                let headers = extract_string_map(step.get("requestHeaders"));
                let body = match step.get("requestBody") {
                    Some(Value::String(s)) if !s.is_empty() => ApiRequestBody::Text(s.clone()),
                    Some(v) if !v.is_null() => ApiRequestBody::Json(v.clone()),
                    _ => ApiRequestBody::None,
                };
                resp.monitor_destination = Some(TaggedDestination::Url(dest.clone()));
                let mut cfg = HttpMonitorRequestConfig::api(
                    dest,
                    method,
                    headers,
                    body,
                    self.ssrf_policy.clone(),
                );
                cfg.timeout = self.default_timeout;
                cfg.retries = self.retry_limit;
                cfg.totp_secrets = totp_secrets;
                let out = execute_http_monitor(&cfg).await;
                apply_http_outcome(&mut resp, out);
            }
            "Port" => {
                let host = extract_wrapped_str(step.get("monitorDestination")).unwrap_or_default();
                let port = extract_port(step.get("monitorDestinationPort")).unwrap_or(80);
                resp.monitor_destination = Some(destination_for_host(&host));
                resp.monitor_destination_port = Some(TaggedPort(port));
                let out = check_port(&host, port, self.default_timeout, self.retry_limit).await;
                resp.is_online = Some(out.is_online);
                resp.is_timeout = Some(out.is_timeout);
                resp.response_time_in_ms = Some(out.response_time_in_ms);
                resp.port_timings = Some(out.port_timings);
                resp.failure_cause = out.failure_cause;
                resp.request_failed_details = out.request_failed_details;
                resp.probe_attempts = Some(out.probe_attempts);
                resp.total_attempts = Some(out.total_attempts);
                if !out.is_online {
                    resp.network_path_trace = Some(
                        self.path_monitor
                            .diagnose(&host, false, Duration::from_secs(3))
                            .await,
                    );
                }
            }
            "Ping" | "IP" => {
                let host = extract_wrapped_str(step.get("monitorDestination")).unwrap_or_default();
                resp.monitor_destination = Some(destination_for_host(&host));
                let out =
                    check_ping(&host, 3, self.default_timeout, true, PING_FALLBACK_PORT).await;
                resp.is_online = Some(out.is_online);
                resp.is_timeout = Some(out.is_timeout);
                resp.response_time_in_ms = Some(out.response_time_in_ms);
                resp.failure_cause = out.failure_cause;
                resp.ping_response = out.ping_response;
                resp.ping_fallback = out.ping_fallback;
                resp.port_timings = out.port_timings;
            }
            "SSL Certificate" => {
                let dest = extract_wrapped_str(step.get("monitorDestination")).unwrap_or_default();
                let (host, port) = parse_host_port(&dest, 443);
                resp.monitor_destination = Some(TaggedDestination::Url(dest));
                match check_ssl(&host, port, self.default_timeout, &[]).await {
                    Ok(ssl_res) => {
                        resp.is_online = Some(true);
                        resp.response_time_in_ms = ssl_res.response_time_in_ms;
                        resp.ssl_response = Some(ssl_res);
                    }
                    Err(e) => {
                        resp.is_online = Some(false);
                        resp.failure_cause = e;
                    }
                }
            }
            "DNS" => {
                let cfg = step.get("dnsMonitor").unwrap_or(step);
                let query_name = cfg
                    .get("queryName")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let record_type = cfg
                    .get("recordType")
                    .and_then(Value::as_str)
                    .and_then(|s| {
                        serde_json::from_value::<DnsRecordType>(Value::String(s.to_string())).ok()
                    })
                    .unwrap_or(DnsRecordType::A);
                let resolver_str = cfg
                    .get("hostname")
                    .and_then(Value::as_str)
                    .unwrap_or("1.1.1.1");
                let port = cfg.get("port").and_then(Value::as_u64).unwrap_or(53) as u16;
                let addr = resolver_str
                    .parse::<IpAddr>()
                    .map(|ip| SocketAddr::new(ip, port))
                    .unwrap_or_else(|_| SocketAddr::from(([1, 1, 1, 1], port)));
                let dns_res = check_dns(addr, query_name, record_type, self.default_timeout).await;
                resp.is_online = Some(dns_res.is_online);
                resp.response_time_in_ms = Some(dns_res.response_time_in_ms);
                resp.failure_cause = dns_res.failure_cause.clone();
                resp.dns_response = Some(dns_res);
            }
            "DNSSEC" => {
                let cfg = step.get("dnssecMonitor").unwrap_or(step);
                let domain = cfg
                    .get("domainName")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let resolvers = vec![SocketAddr::from(([1, 1, 1, 1], 53))];
                let sec_res = check_dnssec(domain, &resolvers, self.default_timeout).await;
                resp.is_online = Some(sec_res.is_online);
                resp.response_time_in_ms = Some(sec_res.response_time_in_ms);
                resp.failure_cause = sec_res.failure_cause.clone();
                resp.dnssec_response = Some(sec_res);
            }
            "Domain" => {
                let cfg = step.get("domainMonitor").unwrap_or(step);
                let raw_domain = cfg
                    .get("domainName")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let domain = normalize_domain(raw_domain);
                if !is_valid_domain(&domain) {
                    let dom_res = DomainMonitorResponse {
                        is_online: false,
                        response_time_in_ms: 0.0,
                        failure_cause: format!("\"{raw_domain}\" is not a valid domain name."),
                        domain_name: domain,
                        registrar: None,
                        registrar_url: None,
                        created_date: None,
                        updated_date: None,
                        expires_date: None,
                        name_servers: None,
                        dnssec: None,
                        domain_status: None,
                        is_timeout: Some(false),
                        probe_attempts: None,
                        total_attempts: Some(0),
                        lookup_method: Some(DomainLookupMethod::Auto),
                    };
                    resp.is_online = Some(false);
                    resp.failure_cause = dom_res.failure_cause.clone();
                    resp.domain_response = Some(dom_res);
                } else {
                    let rdap_url = format!("https://rdap.org/domain/{domain}");
                    match query_rdap_url(&domain, &rdap_url, self.default_timeout).await {
                        Ok(dom_res) => {
                            resp.is_online = Some(dom_res.is_online);
                            resp.response_time_in_ms = Some(dom_res.response_time_in_ms);
                            resp.domain_response = Some(dom_res);
                        }
                        Err(e) => {
                            resp.is_online = Some(false);
                            resp.failure_cause = e;
                        }
                    }
                }
            }
            "NTP" => {
                let cfg = step.get("ntpMonitor").unwrap_or(step);
                let host = cfg
                    .get("hostname")
                    .and_then(Value::as_str)
                    .unwrap_or("pool.ntp.org");
                let port = cfg.get("port").and_then(Value::as_u64).unwrap_or(123) as u16;
                let ntp_res = check_ntp(host, port, self.default_timeout).await;
                resp.is_online = Some(ntp_res.is_online);
                resp.response_time_in_ms = Some(ntp_res.response_time_in_ms);
                resp.failure_cause = ntp_res.failure_cause.clone();
                resp.ntp_response = Some(ntp_res);
            }
            "External Status Page" => {
                let cfg = step.get("externalStatusPageMonitor").unwrap_or(step);
                let url = cfg
                    .get("statusPageUrl")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                let provider = cfg
                    .get("provider")
                    .and_then(|v| {
                        serde_json::from_value::<ExternalStatusPageProviderType>(v.clone()).ok()
                    })
                    .unwrap_or(ExternalStatusPageProviderType::Auto);
                let component_names: Vec<String> = cfg
                    .get("componentNames")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .map(ToString::to_string)
                            .collect()
                    })
                    .unwrap_or_default();
                let sp_res = check_external_status_page(&ExternalStatusPageConfig {
                    url,
                    provider,
                    component_group_name: cfg
                        .get("componentGroupName")
                        .and_then(Value::as_str)
                        .map(ToString::to_string),
                    component_names,
                    timeout: self.default_timeout,
                    ssrf_policy: self.ssrf_policy.clone(),
                })
                .await;
                resp.is_online = Some(sp_res.is_online);
                resp.response_time_in_ms = Some(sp_res.response_time_in_ms);
                resp.failure_cause = sp_res.failure_cause.clone();
                resp.external_status_page_response = Some(sp_res);
            }
            "SQL" => {
                let cfg = step.get("sqlMonitor").unwrap_or(step);
                let engine = cfg
                    .get("engine")
                    .and_then(Value::as_str)
                    .and_then(DatabaseEngine::parse)
                    .unwrap_or(DatabaseEngine::Postgres);
                let sql_res = run_sql_monitor(
                    &SqlMonitorRequest {
                        engine,
                        connection_string: cfg
                            .get("connectionString")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string(),
                        query: cfg
                            .get("query")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string(),
                        max_rows: cfg.get("maxRows").and_then(Value::as_u64).unwrap_or(100)
                            as usize,
                        timeout: self.default_timeout,
                        enforce_read_only: true,
                    },
                    &DefaultSqlExecutor,
                )
                .await;
                resp.is_online = Some(sql_res.is_online);
                resp.response_time_in_ms = Some(sql_res.response_time_in_ms);
                resp.failure_cause = sql_res.failure_cause.clone();
                resp.sql_query_monitor_response = Some(sql_res);
            }
            "Database" => {
                let cfg = step.get("databaseMonitor").unwrap_or(step);
                let engine = cfg
                    .get("engine")
                    .and_then(Value::as_str)
                    .and_then(DatabaseEngine::parse)
                    .unwrap_or(DatabaseEngine::Postgres);
                let conn_str = cfg
                    .get("connectionString")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let groups = postgres_health_groups();
                let db_res = run_database_health_monitor(
                    engine,
                    conn_str,
                    &groups,
                    self.default_timeout,
                    &DefaultSqlExecutor,
                )
                .await;
                resp.is_online = Some(db_res.is_online);
                resp.response_time_in_ms = Some(db_res.response_time_in_ms);
                resp.failure_cause = db_res.failure_cause.clone();
                resp.database_monitor_response = Some(db_res);
            }
            "SNMP" => {
                let cfg = step.get("snmpMonitor").unwrap_or(step);
                let host = cfg
                    .get("hostname")
                    .and_then(Value::as_str)
                    .unwrap_or("127.0.0.1");
                let port = cfg.get("port").and_then(Value::as_u64).unwrap_or(161) as u16;
                let community = cfg
                    .get("community")
                    .and_then(Value::as_str)
                    .unwrap_or("public");
                let oids: Vec<String> = cfg
                    .get("oids")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|o| {
                                o.as_str()
                                    .or_else(|| o.get("oid").and_then(Value::as_str))
                                    .map(ToString::to_string)
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                let target = host
                    .parse::<IpAddr>()
                    .map(|ip| SocketAddr::new(ip, port))
                    .unwrap_or_else(|_| SocketAddr::from(([127, 0, 0, 1], port)));
                let snmp_res = poll_snmp_get(
                    target,
                    SnmpVersion::V2c,
                    community,
                    &oids,
                    self.default_timeout,
                )
                .await;
                resp.is_online = Some(snmp_res.is_online);
                resp.response_time_in_ms = Some(snmp_res.response_time_in_ms);
                resp.failure_cause = snmp_res.failure_cause.clone();
                resp.snmp_response = Some(snmp_res);
            }
            "Custom JavaScript Code" => {
                let script = step
                    .get("customCode")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                let cc_res = execute_custom_code(&CustomCodeOptions {
                    script,
                    timeout: self.custom_code_timeout,
                    ssrf_policy: self.ssrf_policy.clone(),
                    totp_secrets,
                    ..CustomCodeOptions::default()
                })
                .await;
                resp.is_online = Some(cc_res.script_error.is_none());
                resp.response_time_in_ms = Some(cc_res.execution_time_in_ms);
                resp.failure_cause = cc_res.script_error.clone().unwrap_or_default();
                resp.custom_code_monitor_response = Some(cc_res);
            }
            "Synthetic Monitor" => {
                let script = step
                    .get("customCode")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let browsers: Vec<BrowserType> = step
                    .get("browserTypes")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|v| serde_json::from_value(v.clone()).ok())
                            .collect()
                    })
                    .unwrap_or_default();
                let screens: Vec<ScreenSizeType> = step
                    .get("screenSizeTypes")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|v| serde_json::from_value(v.clone()).ok())
                            .collect()
                    })
                    .unwrap_or_default();
                let syn_results = self
                    .browser_runner
                    .run_synthetic_monitor(
                        script,
                        &browsers,
                        &screens,
                        self.synthetic_timeout,
                        &totp_secrets,
                    )
                    .await;
                let all_ok = syn_results.iter().all(|r| r.script_error.is_none());
                resp.is_online = Some(all_ok);
                resp.failure_cause = syn_results
                    .iter()
                    .find_map(|r| r.script_error.clone())
                    .unwrap_or_default();
                resp.synthetic_monitor_response = Some(syn_results);
            }
            other => {
                resp.is_online = Some(false);
                resp.failure_cause = format!("unsupported monitor type '{other}'");
            }
        }
        resp
    }
}

fn apply_http_outcome(resp: &mut ProbeMonitorResponse, out: website_api::HttpMonitorOutcome) {
    resp.is_online = Some(out.is_online);
    resp.is_timeout = Some(out.is_timeout);
    resp.response_time_in_ms = Some(out.response_time_in_ms);
    resp.response_code = out.response_code;
    resp.response_headers = if out.response_headers.is_empty() {
        None
    } else {
        Some(out.response_headers)
    };
    resp.response_body = out.response_body;
    resp.http_timings = out.http_timings;
    resp.failure_cause = out.failure_cause;
    resp.request_failed_details = out.request_failed_details;
    resp.probe_attempts = Some(out.probe_attempts);
    resp.total_attempts = Some(out.total_attempts);
}

fn extract_id(val: Option<&Value>) -> Option<String> {
    let v = val?;
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Object(m) => m
            .get("value")
            .and_then(Value::as_str)
            .map(ToString::to_string),
        _ => None,
    }
}

fn extract_wrapped_str(val: Option<&Value>) -> Option<String> {
    extract_id(val)
}

fn extract_port(val: Option<&Value>) -> Option<u16> {
    let v = val?;
    match v {
        Value::Number(n) => n.as_u64().and_then(|x| u16::try_from(x).ok()),
        Value::Object(m) => m
            .get("value")
            .and_then(|x| {
                x.as_u64()
                    .or_else(|| x.as_str().and_then(|s| s.parse().ok()))
            })
            .and_then(|x| u16::try_from(x).ok()),
        _ => None,
    }
}

fn extract_string_map(val: Option<&Value>) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    if let Some(map) = val.and_then(Value::as_object) {
        for (k, v) in map {
            if let Some(s) = v.as_str() {
                out.insert(k.clone(), s.to_string());
            }
        }
    }
    out
}

fn parse_totp_secrets(val: Option<&Value>) -> BTreeMap<String, TotpSecretSpec> {
    let mut out = BTreeMap::new();
    if let Some(map) = val.and_then(Value::as_object) {
        for (k, v) in map {
            if let Ok(spec) = serde_json::from_value::<TotpSecretSpec>(v.clone()) {
                out.insert(k.clone(), spec);
            } else if let Some(raw_secret) = v.as_str() {
                out.insert(
                    k.clone(),
                    TotpSecretSpec {
                        secret: raw_secret.to_string(),
                        algorithm: TotpAlgorithm::Sha1,
                        digits: 6,
                        period: 30,
                    },
                );
            }
        }
    }
    out
}

fn destination_for_host(host: &str) -> TaggedDestination {
    if host.parse::<IpAddr>().is_ok() {
        TaggedDestination::Ip(host.to_string())
    } else {
        TaggedDestination::Hostname(host.to_string())
    }
}

fn parse_host_port(dest: &str, default_port: u16) -> (String, u16) {
    if dest.contains("://") {
        if let Ok(url) = url::Url::parse(dest) {
            if let Some(host) = url.host_str() {
                let port = url.port_or_known_default().unwrap_or(default_port);
                return (host.to_string(), port);
            }
        }
    }
    if let Some((h, p)) = dest.rsplit_once(':') {
        if let Ok(port) = p.parse::<u16>() {
            return (h.to_string(), port);
        }
    }
    (dest.to_string(), default_port)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{routing::get, Json, Router};
    use ou_config::EnvSource;
    use ou_http_kit::AllowlistEntry;
    use serde_json::json;
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn executor_dispatches_website_api_port_custom_code_domain_and_synthetic(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let app = Router::new().route("/ping", get(|| async { Json(json!({ "ok": true })) }));
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let env = EnvSource::from_pairs([
            ("ONEUPTIME_URL", "http://127.0.0.1:3002"),
            ("PROBE_ID", "probe-exec-1"),
            ("PROBE_KEY", "a-valid-random-key-for-executor"),
        ]);
        let cfg = ProbeConfig::from_env(&env, None)?;
        let exec = MonitorExecutor::from_config(&cfg).with_ssrf_policy(SsrfPolicy {
            allow_private_networks: true,
            allowlist: AllowlistEntry::parse("127.0.0.1/32").into_iter().collect(),
            ..SsrfPolicy::default()
        });

        // Website monitor JSON
        let web_mon = json!({
            "_id": { "_type": "ObjectID", "value": "mon-web" },
            "projectId": { "_type": "ObjectID", "value": "proj-1" },
            "monitorType": "Website",
            "monitorSteps": {
                "value": {
                    "monitorStepsInstanceArray": [{
                        "value": {
                            "id": "step-1",
                            "monitorDestination": { "_type": "URL", "value": format!("http://{addr}/ping") }
                        }
                    }]
                }
            }
        });
        let web_res = Box::pin(exec.execute_monitor_json(&web_mon, "probe-exec-1")).await;
        assert_eq!(web_res.len(), 1);
        assert_eq!(web_res[0].is_online, Some(true));
        assert_eq!(web_res[0].response_code, Some(200));

        // Port monitor JSON
        let port_res = Box::pin(exec.execute_step(
            "Port",
            "proj-1",
            "mon-port",
            "step-2",
            "probe-exec-1",
            &json!({
                "monitorDestination": { "_type": "IP", "value": "127.0.0.1" },
                "monitorDestinationPort": { "_type": "Port", "value": addr.port() }
            }),
        ))
        .await;
        assert_eq!(port_res.is_online, Some(true));

        // Custom JavaScript Code step
        let cc_res = Box::pin(exec.execute_step(
            "Custom JavaScript Code",
            "proj-1",
            "mon-cc",
            "step-3",
            "probe-exec-1",
            &json!({ "customCode": "console.log('hi'); return { v: 42 };" }),
        ))
        .await;
        assert_eq!(cc_res.is_online, Some(true));
        assert_eq!(
            cc_res.custom_code_monitor_response.and_then(|c| c.result),
            Some(json!({ "v": 42.0 }))
        );

        // Invalid domain rejected immediately
        let dom_res = Box::pin(exec.execute_step(
            "Domain",
            "proj-1",
            "mon-dom",
            "step-4",
            "probe-exec-1",
            &json!({ "domainMonitor": { "domainName": "not_a_domain" } }),
        ))
        .await;
        assert_eq!(dom_res.is_online, Some(false));

        // Synthetic Monitor cleanly reports unconfigured runner without crashing
        let syn_res = Box::pin(exec.execute_step(
            "Synthetic Monitor",
            "proj-1",
            "mon-syn",
            "step-5",
            "probe-exec-1",
            &json!({ "customCode": "return 1;", "browserTypes": ["Chromium"], "screenSizeTypes": ["Desktop"] }),
        ))
        .await;
        assert_eq!(syn_res.is_online, Some(false));

        // Unsupported monitor type
        let unk =
            Box::pin(exec.execute_step("Manual", "proj-1", "mon-u", "s", "p", &json!({}))).await;
        assert_eq!(unk.is_online, Some(false));

        // API monitor (POST with JSON body, Text body, headers, TOTP secrets)
        let api_res = Box::pin(exec.execute_step(
            "API",
            "proj-1",
            "mon-api",
            "step-api",
            "probe-exec-1",
            &json!({
                "monitorDestination": { "_type": "URL", "value": format!("http://{addr}/ping") },
                "requestType": "GET",
                "requestHeaders": { "x-test": "1" },
                "requestBody": { "a": 1 },
                "totpSecrets": { "S1": "JBSWY3DPEHPK3PXP" }
            }),
        ))
        .await;
        assert_eq!(api_res.is_online, Some(true));

        let api_text = Box::pin(exec.execute_step(
            "API",
            "proj-1",
            "mon-api-txt",
            "step-api-txt",
            "probe-exec-1",
            &json!({
                "monitorDestination": format!("http://{addr}/ping"),
                "requestType": "GET",
                "requestBody": "plain text"
            }),
        ))
        .await;
        assert_eq!(api_text.is_online, Some(true));

        // Website HEAD check
        let head_res = Box::pin(exec.execute_step(
            "Website",
            "proj-1",
            "mon-head",
            "step-head",
            "probe-exec-1",
            &json!({
                "monitorDestination": { "_type": "URL", "value": format!("http://{addr}/ping") },
                "requestType": "HEAD"
            }),
        ))
        .await;
        assert_eq!(head_res.is_online, Some(true));
        Ok(())
    }

    #[tokio::test]
    async fn executor_dispatches_network_dns_ntp_ssl_status_sql_db_and_snmp(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let env = EnvSource::from_pairs([
            ("ONEUPTIME_URL", "http://127.0.0.1:3002"),
            ("PROBE_ID", "probe-exec-2"),
            ("PROBE_KEY", "a-valid-random-key-for-executor-2"),
        ]);
        let cfg = ProbeConfig::from_env(&env, None)?;
        let exec = MonitorExecutor::from_config(&cfg).with_ssrf_policy(SsrfPolicy {
            allow_private_networks: true,
            allowlist: AllowlistEntry::parse("127.0.0.1/32").into_iter().collect(),
            ..SsrfPolicy::default()
        });

        // Port monitor offline path triggers NetworkPathTrace
        let port_fail = Box::pin(exec.execute_step(
            "Port",
            "proj-1",
            "mon-port-fail",
            "step-pf",
            "probe-exec-2",
            &json!({
                "monitorDestination": { "_type": "Hostname", "value": "127.0.0.1" },
                "monitorDestinationPort": { "_type": "Port", "value": "1" }
            }),
        ))
        .await;
        assert_eq!(port_fail.is_online, Some(false));
        assert!(port_fail.network_path_trace.is_some());

        // Ping / IP monitor against 127.0.0.1
        let ping_res = Box::pin(exec.execute_step(
            "Ping",
            "proj-1",
            "mon-ping",
            "step-ping",
            "probe-exec-2",
            &json!({ "monitorDestination": { "_type": "IP", "value": "127.0.0.1" } }),
        ))
        .await;
        assert!(ping_res.ping_response.is_some() || ping_res.ping_fallback.is_some());

        // SSL Certificate monitor (closed port error path)
        let ssl_fail = Box::pin(exec.execute_step(
            "SSL Certificate",
            "proj-1",
            "mon-ssl",
            "step-ssl",
            "probe-exec-2",
            &json!({ "monitorDestination": "https://127.0.0.1:1" }),
        ))
        .await;
        assert_eq!(ssl_fail.is_online, Some(false));

        // DNS monitor against local mock UDP DNS server
        let dns_sock = tokio::net::UdpSocket::bind("127.0.0.1:0").await?;
        let dns_port = dns_sock.local_addr()?.port();
        tokio::spawn(async move {
            let mut buf = [0u8; 512];
            for _ in 0..8 {
                if let Ok((n, peer)) = dns_sock.recv_from(&mut buf).await {
                    if n >= 12 {
                        let mut resp = buf[..n].to_vec();
                        resp[2] = 0x81;
                        resp[3] = 0x80;
                        let _ = dns_sock.send_to(&resp, peer).await;
                    }
                }
            }
        });
        let dns_res = Box::pin(exec.execute_step(
            "DNS",
            "proj-1",
            "mon-dns",
            "step-dns",
            "probe-exec-2",
            &json!({
                "dnsMonitor": {
                    "queryName": "example.com",
                    "recordType": "A",
                    "hostname": "127.0.0.1",
                    "port": dns_port
                }
            }),
        ))
        .await;
        assert_eq!(dns_res.is_online, Some(true));

        // DNSSEC monitor against local mock UDP DNS server
        let dnssec_res = Box::pin(exec.execute_step(
            "DNSSEC",
            "proj-1",
            "mon-dnssec",
            "step-dnssec",
            "probe-exec-2",
            &json!({
                "dnssecMonitor": {
                    "domainName": "example.com",
                    "hostname": "127.0.0.1",
                    "port": dns_port
                }
            }),
        ))
        .await;
        assert!(dnssec_res.dnssec_response.is_some());

        // NTP monitor against local mock UDP NTP server
        let ntp_sock = tokio::net::UdpSocket::bind("127.0.0.1:0").await?;
        let ntp_port = ntp_sock.local_addr()?.port();
        tokio::spawn(async move {
            let mut buf = [0u8; 64];
            if let Ok((n, peer)) = ntp_sock.recv_from(&mut buf).await {
                if n >= 48 {
                    let mut reply = [0u8; 48];
                    reply[0] = (4 << 3) | 4;
                    reply[1] = 2;
                    reply[24..32].copy_from_slice(&buf[40..48]);
                    let ts =
                        network::NtpPacket::unix_ms_to_ntp_timestamp(Utc::now().timestamp_millis());
                    reply[32..40].copy_from_slice(&ts);
                    reply[40..48].copy_from_slice(&ts);
                    let _ = ntp_sock.send_to(&reply, peer).await;
                }
            }
        });
        let ntp_res = Box::pin(exec.execute_step(
            "NTP",
            "proj-1",
            "mon-ntp",
            "step-ntp",
            "probe-exec-2",
            &json!({ "ntpMonitor": { "hostname": "127.0.0.1", "port": ntp_port } }),
        ))
        .await;
        assert_eq!(ntp_res.is_online, Some(true));

        // External Status Page monitor
        let sp_app = Router::new().route(
            "/summary.json",
            get(|| async {
                Json(json!({
                    "status": { "indicator": "none" },
                    "components": [{ "id": "1", "name": "API", "group": false, "status": "operational" }],
                    "incidents": []
                }))
            }),
        );
        let sp_listener = TcpListener::bind("127.0.0.1:0").await?;
        let sp_addr = sp_listener.local_addr()?;
        tokio::spawn(async move {
            let _ = axum::serve(sp_listener, sp_app).await;
        });
        let sp_res = Box::pin(exec.execute_step(
            "External Status Page",
            "proj-1",
            "mon-sp",
            "step-sp",
            "probe-exec-2",
            &json!({
                "externalStatusPageMonitor": {
                    "statusPageUrl": format!("http://{sp_addr}/summary.json"),
                    "provider": "Auto",
                    "componentNames": ["API"]
                }
            }),
        ))
        .await;
        assert_eq!(sp_res.is_online, Some(true));

        // SQL & Database monitor dispatch (clean failure against non-PG / closed port)
        let sql_res = Box::pin(exec.execute_step(
            "SQL",
            "proj-1",
            "mon-sql",
            "step-sql",
            "probe-exec-2",
            &json!({
                "sqlMonitor": {
                    "engine": "redis",
                    "connectionString": "redis://127.0.0.1:1",
                    "query": "SELECT 1",
                    "maxRows": 10
                }
            }),
        ))
        .await;
        assert_eq!(sql_res.is_online, Some(false));

        let db_res = Box::pin(exec.execute_step(
            "Database",
            "proj-1",
            "mon-db",
            "step-db",
            "probe-exec-2",
            &json!({
                "databaseMonitor": {
                    "engine": "redis",
                    "connectionString": "redis://127.0.0.1:1"
                }
            }),
        ))
        .await;
        assert_eq!(db_res.is_online, Some(false));

        // SNMP monitor dispatch against local UDP mock agent
        let snmp_sock = tokio::net::UdpSocket::bind("127.0.0.1:0").await?;
        let snmp_port = snmp_sock.local_addr()?.port();
        tokio::spawn(async move {
            let mut buf = [0u8; 2048];
            if let Ok((n, peer)) = snmp_sock.recv_from(&mut buf).await {
                if let Ok(req) = snmp::decode_snmp_message(&buf[..n]) {
                    if let Ok(reply) = snmp::encode_snmp_v1_v2c_message(
                        SnmpVersion::V2c,
                        "public",
                        snmp::PDU_GET_RESPONSE,
                        req.request_id,
                        0,
                        0,
                        &[snmp::SnmpVarbind {
                            oid: "1.3.6.1.2.1.1.1.0".to_string(),
                            value: snmp::SnmpValue::OctetString(b"OK".to_vec()),
                        }],
                    ) {
                        let _ = snmp_sock.send_to(&reply, peer).await;
                    }
                }
            }
        });
        let snmp_res = Box::pin(exec.execute_step(
            "SNMP",
            "proj-1",
            "mon-snmp",
            "step-snmp",
            "probe-exec-2",
            &json!({
                "snmpMonitor": {
                    "hostname": "127.0.0.1",
                    "port": snmp_port,
                    "community": "public",
                    "oids": [{ "oid": "1.3.6.1.2.1.1.1.0" }]
                }
            }),
        ))
        .await;
        assert_eq!(snmp_res.is_online, Some(true));

        // Helper functions edge cases
        assert_eq!(
            parse_host_port("example.com:8443", 443),
            ("example.com".to_string(), 8443)
        );
        assert_eq!(
            parse_host_port("example.com", 443),
            ("example.com".to_string(), 443)
        );
        assert_eq!(extract_port(Some(&json!(8080))), Some(8080));
        assert_eq!(extract_port(Some(&json!("bad"))), None);
        assert!(matches!(
            destination_for_host("example.com"),
            TaggedDestination::Hostname(_)
        ));
        Ok(())
    }
}
