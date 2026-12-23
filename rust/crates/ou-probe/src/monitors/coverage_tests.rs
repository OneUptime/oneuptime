use super::*;
use crate::config::ProbeConfig;
use crate::discovery::{sweep_subnet, SubnetScanParams};
use crate::monitors::network::{HostResolver, SystemResolver};
use crate::monitors::status_page::{
    check_external_status_page, ExternalStatusPageConfig, ONEUPTIME_IP_NOT_ALLOWED_MESSAGE,
    ONEUPTIME_PRIVATE_MESSAGE,
};
use crate::monitors::synthetic::{BrowserRunnerClient, BrowserRunnerEndpoint};
use crate::monitors::website_api::{
    validate_target_host, HeadRequestRefusals, HEAD_REFUSALS_MAX_ENTRIES, HEAD_REFUSAL_TTL,
};
use crate::network_device::{poll_network_device, run_network_device_diagnostic, DevicePollConfig};
use crate::outbound_proxy::ProbeProxy;
use crate::test_support::loopback_ssrf_policy;
use crate::trusted_ca::TrustedCas;
use crate::wire::ExternalStatusPageProviderType;
use async_trait::async_trait;
use ou_config::EnvSource;
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use parking_lot::Mutex;
use serde_json::json;
use std::collections::BTreeMap;
use std::fs;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::sync::{
    atomic::{AtomicBool, AtomicUsize, Ordering},
    Arc,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

#[tokio::test]
async fn monitors_mod_covers_device_ping_icmp_fallback_and_status_code_range_parsers() -> TestResult
{
    // 1. parse_healthy_error_status_codes (u16, [min, max], {min, max}, {start, end}, inverted ignored)
    let parsed = parse_healthy_error_status_codes(Some(&json!([
        401,
        [403, 405],
        [500, 400],
        {"min": 429, "max": 429},
        {"start": 502, "end": 504},
        {"start": 505, "end": 500}
    ])))
    .ok_or("expected ranges")?;
    assert_eq!(parsed.len(), 4);
    assert!(parsed[0].contains(401));
    assert!(parsed[1].contains(404));
    assert!(parsed[2].contains(429));
    assert!(parsed[3].contains(503));
    assert!(parse_healthy_error_status_codes(None).is_none());

    // extract_id, extract_wrapped_str, extract_port
    assert_eq!(extract_id(Some(&json!("abc"))).as_deref(), Some("abc"));
    assert_eq!(
        extract_wrapped_str(Some(&json!({"value": "xyz"}))).as_deref(),
        Some("xyz")
    );
    assert_eq!(extract_id(Some(&json!(123))), None);
    assert_eq!(extract_port(Some(&json!(443))), Some(443));
    assert_eq!(extract_port(Some(&json!("8080"))), None);
    assert_eq!(extract_port(Some(&json!({"value": "8080"}))), Some(8080));
    assert_eq!(extract_port(Some(&json!({"value": 8443}))), Some(8443));

    // 2. MonitorExecutor ping_host_for_device & check_device_reachability with ICMP TCP fallback!
    let tcp_l = TcpListener::bind("127.0.0.1:0").await?;
    let tcp_port = tcp_l.local_addr()?.port();
    let accept_task = tokio::spawn(async move {
        for _ in 0..4 {
            let _ = tcp_l.accept().await;
        }
    });

    let mut env_map = BTreeMap::new();
    env_map.insert(
        "PROBE_ID".to_string(),
        "11111111-2222-3333-4444-555555555555".to_string(),
    );
    env_map.insert(
        "PROBE_KEY".to_string(),
        "k-valid-1234567890abcdef".to_string(),
    );
    env_map.insert(
        "ONEUPTIME_URL".to_string(),
        "http://127.0.0.1:9".to_string(),
    );
    let cfg = ProbeConfig::from_env(&EnvSource::from_pairs(env_map), None)?;
    let mut executor = MonitorExecutor::from_config(&cfg).with_ssrf_policy(SsrfPolicy {
        allowlist: ["127.0.0.1/32", "::1/128", "localhost"]
            .into_iter()
            .filter_map(AllowlistEntry::parse)
            .collect(),
        ..SsrfPolicy::default()
    });
    executor.icmp = IcmpCapability::looking_at(Vec::new()).with_fallback_port(tcp_port);
    executor.icmp.decide_at_start(&executor.online_check).await;

    // Invalid host on both helpers
    let bad_p = executor
        .ping_host_for_device("", Duration::from_millis(500))
        .await;
    assert_eq!(bad_p.is_reachable, Some(false));
    let (bad_r, bad_pr) = executor
        .check_device_reachability("", Duration::from_millis(500))
        .await;
    assert!(!bad_r.is_online && bad_pr.is_none());

    // Native ping_host_for_device on healthy IcmpCapability (exercises native PingCheck path!)
    let native_exec = MonitorExecutor::from_config(&cfg);
    let native_ping = native_exec
        .ping_host_for_device("127.0.0.1", Duration::from_secs(1))
        .await;
    assert!(native_ping.packets_sent > 0 || native_ping.is_reachable.is_some());

    // TCP fallback against listening port (IP literal & DNS localhost)
    let ok_p = executor
        .ping_host_for_device("127.0.0.1", Duration::from_secs(1))
        .await;
    assert_eq!(ok_p.is_reachable, Some(true));
    let (ok_r_ip, _) = executor
        .check_device_reachability("127.0.0.1", Duration::from_secs(1))
        .await;
    assert!(ok_r_ip.is_online);
    let (ok_r_dns, _) = executor
        .check_device_reachability("localhost", Duration::from_secs(1))
        .await;
    assert!(ok_r_dns.is_online);
    assert_eq!(ok_r_dns.resolved_host.as_deref(), Some("localhost"));
    assert!(ok_r_dns.resolved_address.is_some());

    // TCP fallback against closed port
    let closed_l = TcpListener::bind("127.0.0.1:0").await?;
    let closed_p = closed_l.local_addr()?.port();
    drop(closed_l);
    executor.icmp = IcmpCapability::looking_at(Vec::new()).with_fallback_port(closed_p);
    executor.icmp.decide_at_start(&executor.online_check).await;
    let fail_p = executor
        .ping_host_for_device("127.0.0.1", Duration::from_millis(500))
        .await;
    assert_eq!(fail_p.is_reachable, Some(false));
    let (fail_r, _) = executor
        .check_device_reachability("127.0.0.1", Duration::from_millis(500))
        .await;
    assert!(!fail_r.is_online);

    accept_task.abort();
    Ok(())
}

#[tokio::test]
async fn monitors_d5_covers_status_page_provider_dispatch_refusals_and_fallbacks() -> TestResult {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let mode = std::sync::Arc::new(parking_lot::Mutex::new("oneuptime_ok".to_string()));
    let mode_c = std::sync::Arc::clone(&mode);

    let srv = tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = listener.accept().await else {
                break;
            };
            let m = mode_c.lock().clone();
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                let n = s.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let first = req.lines().next().unwrap_or("");
                let path = first.split_whitespace().nth(1).unwrap_or("/");
                let (status, ct, body) = match m.as_str() {
                    "oneuptime_401" if path.contains("status-page-api") => {
                        ("401 Unauthorized", "application/json", json!({"error": "private"}).to_string())
                    }
                    "oneuptime_403" if path.contains("status-page-api") => {
                        ("403 Forbidden", "application/json", json!({"error": "ip"}).to_string())
                    }
                    "oneuptime_ok" if path.contains("status-page-api") => (
                        "200 OK",
                        "application/json",
                        json!({
                            "overallStatus": {"name": "Operational"},
                            "resources": [
                                {"name": "API", "status": {"name": "Operational", "isOperationalState": true}}
                            ],
                            "activeIncidents": [],
                            "ongoingScheduledMaintenance": []
                        })
                        .to_string(),
                    ),
                    "incident_io" if path.starts_with("/proxy/") => (
                        "200 OK",
                        "application/json",
                        json!({
                            "summary": {
                                "name": "Demo",
                                "affected_components": [],
                                "ongoing_incidents": [],
                                "in_progress_maintenances": [],
                                "structure": {"items": []}
                            }
                        })
                        .to_string(),
                    ),
                    "atlassian" if path == "/api/v2/status.json" => (
                        "200 OK",
                        "application/json",
                        json!({"page": {"name": "Atl"}, "status": {"indicator": "none", "description": "All Systems Operational"}}).to_string(),
                    ),
                    "atlassian" if path == "/api/v2/components.json" => (
                        "200 OK",
                        "application/json",
                        json!({"components": [{"id": "c1", "name": "Web", "status": "operational"}]}).to_string(),
                    ),
                    "atlassian" if path == "/api/v2/incidents/unresolved.json" => (
                        "200 OK",
                        "application/json",
                        json!({"incidents": []}).to_string(),
                    ),
                    "rss" if path == "/feed.xml" => (
                        "200 OK",
                        "application/xml",
                        r#"<?xml version="1.0"?><rss version="2.0"><channel><title>Status</title></channel></rss>"#.to_string(),
                    ),
                    _ => ("404 Not Found", "text/plain", "nope".to_string()),
                };
                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = s.write_all(resp.as_bytes()).await;
                let _ = s.shutdown().await;
            });
        }
    });

    let ssrf = SsrfPolicy {
        allow_private_networks: true,
        allowlist: ["127.0.0.1", "localhost"]
            .into_iter()
            .filter_map(AllowlistEntry::parse)
            .collect(),
        ..Default::default()
    };
    let mk_cfg = |path: &str, provider: ExternalStatusPageProviderType| ExternalStatusPageConfig {
        url: format!("http://127.0.0.1:{port}{path}"),
        provider,
        component_group_name: None,
        component_names: Vec::new(),
        timeout: Duration::from_secs(2),
        ssrf_policy: ssrf.clone(),
        trusted_cas: TrustedCas::default(),
        proxy: ProbeProxy::default(),
        private_network_hint: None,
    };

    // 1. Explicit OneUptime 401 -> ONEUPTIME_PRIVATE_MESSAGE (no retry!)
    *mode.lock() = "oneuptime_401".to_string();
    let r401 = check_external_status_page(
        &mk_cfg(
            "/status-page/11111111-2222-3333-4444-555555555555",
            ExternalStatusPageProviderType::OneUptime,
        ),
        1,
        None,
    )
    .await
    .ok_or("expected 401 response")?;
    assert!(!r401.is_online);
    assert_eq!(r401.failure_cause, ONEUPTIME_PRIVATE_MESSAGE);
    assert_eq!(r401.total_attempts, Some(1));

    // 2. Explicit OneUptime 403 -> ONEUPTIME_IP_NOT_ALLOWED_MESSAGE
    *mode.lock() = "oneuptime_403".to_string();
    let r403 = check_external_status_page(
        &mk_cfg(
            "/status-page/11111111-2222-3333-4444-555555555555",
            ExternalStatusPageProviderType::OneUptime,
        ),
        1,
        None,
    )
    .await
    .ok_or("expected 403 response")?;
    assert!(!r403.is_online);
    assert_eq!(r403.failure_cause, ONEUPTIME_IP_NOT_ALLOWED_MESSAGE);

    // 3. Auto mode falling through incident.io -> Atlassian -> OneUptime 200
    *mode.lock() = "oneuptime_ok".to_string();
    let r_auto = check_external_status_page(
        &mk_cfg(
            "/status-page/11111111-2222-3333-4444-555555555555",
            ExternalStatusPageProviderType::Auto,
        ),
        0,
        None,
    )
    .await
    .ok_or("expected auto oneuptime")?;
    assert!(r_auto.is_online);

    // 4. Explicit IncidentIo & Explicit AtlassianStatuspage & Explicit Rss
    *mode.lock() = "incident_io".to_string();
    let r_inc = check_external_status_page(
        &mk_cfg("/", ExternalStatusPageProviderType::IncidentIo),
        0,
        None,
    )
    .await
    .ok_or("expected incident.io")?;
    assert!(r_inc.is_online);

    *mode.lock() = "atlassian".to_string();
    let r_atl = check_external_status_page(
        &mk_cfg("/", ExternalStatusPageProviderType::AtlassianStatuspage),
        0,
        None,
    )
    .await
    .ok_or("expected atlassian")?;
    assert!(r_atl.is_online);

    *mode.lock() = "rss".to_string();
    let r_rss = check_external_status_page(
        &mk_cfg("/feed.xml", ExternalStatusPageProviderType::Rss),
        0,
        None,
    )
    .await
    .ok_or("expected rss")?;
    assert!(r_rss.is_online);

    srv.abort();
    Ok(())
}

#[tokio::test]
async fn monitors_b8_covers_dispatch_port_ping_localhost_and_ssrf_private_hints() -> TestResult {
    // 1. validate_target_host private IP + private hostname with private_network_hint
    let strict = SsrfPolicy::default();
    let priv_ip = validate_target_host(
        "10.0.0.5",
        443,
        &strict,
        Some(" Use a private probe."),
        "Monitor target",
        &SystemResolver,
        Duration::from_secs(1),
    )
    .await;
    assert!(format!("{priv_ip:?}").contains("Use a private probe."));
    let priv_host = validate_target_host(
        "api.default.svc.cluster.local",
        443,
        &strict,
        Some(" Use a private probe."),
        "Monitor target",
        &SystemResolver,
        Duration::from_secs(1),
    )
    .await;
    assert!(format!("{priv_host:?}").contains("Use a private probe."));

    // 2. MonitorExecutor Port monitor on "localhost" (hits PinnedHostResolver) & Ping monitor with ICMP fallback on "localhost" & empty destination!
    let tcp_l = TcpListener::bind("127.0.0.1:0").await?;
    let tcp_port = tcp_l.local_addr()?.port();
    let acc = tokio::spawn(async move {
        loop {
            if tcp_l.accept().await.is_err() {
                break;
            }
        }
    });

    let mut env_map = BTreeMap::new();
    env_map.insert(
        "PROBE_ID".to_string(),
        "11111111-2222-3333-4444-555555555555".to_string(),
    );
    env_map.insert(
        "PROBE_KEY".to_string(),
        "k-valid-1234567890abcdef".to_string(),
    );
    env_map.insert(
        "ONEUPTIME_URL".to_string(),
        "http://127.0.0.1:9".to_string(),
    );
    let cfg = ProbeConfig::from_env(&EnvSource::from_pairs(env_map), None)?;
    let mut executor = MonitorExecutor::from_config(&cfg).with_ssrf_policy(SsrfPolicy {
        allow_private_networks: true,
        allowlist: ["127.0.0.1", "localhost"]
            .into_iter()
            .filter_map(AllowlistEntry::parse)
            .collect(),
        ..Default::default()
    });
    executor.icmp = IcmpCapability::looking_at(Vec::new()).with_fallback_port(tcp_port);
    executor.icmp.decide_at_start(&executor.online_check).await;

    let port_mon = json!({
        "_id": "m-port",
        "monitorType": "Port",
        "monitorSteps": {
            "value": {
                "monitorStepsInstanceArray": [{
                    "value": {
                        "id": "s1",
                        "monitorDestination": {"value": "localhost"},
                        "monitorDestinationPort": {"value": tcp_port},
                        "doNotFollowRedirects": false
                    }
                }]
            }
        }
    });
    let port_res = executor.execute_monitor_json(&port_mon, "p1").await;
    assert_eq!(port_res.len(), 1);
    assert_eq!(port_res[0].is_online, Some(true));

    let ping_mon = json!({
        "_id": "m-ping",
        "monitorType": "Ping",
        "monitorSteps": {
            "value": {
                "monitorStepsInstanceArray": [
                    {"value": {"id": "s-empty"}},
                    {"value": {"id": "s-bad", "monitorDestination": {"_type": "Hostname", "value": "   "}}},
                    {"value": {"id": "s-ok", "monitorDestination": {"_type": "Hostname", "value": "localhost"}}}
                ]
            }
        }
    });
    let ping_res = executor.execute_monitor_json(&ping_mon, "p1").await;
    assert_eq!(ping_res.len(), 3);
    assert_eq!(ping_res[2].is_online, Some(true));

    // 3. Native check_device_reachability on "localhost" (healthy IcmpCapability)
    let native_exec = MonitorExecutor::from_config(&cfg);
    let (reach, _) = native_exec
        .check_device_reachability("localhost", Duration::from_secs(1))
        .await;
    let _ = reach.is_online;

    // 4. DNSSEC resolver error branches (invalid syntax, refused private IP:port, unresolvable hostname)
    let strict_exec = MonitorExecutor::from_config(&cfg).with_ssrf_policy(SsrfPolicy::default());
    for resolvers in [
        json!(["!bad resolver!"]),
        json!(["10.0.0.5:53"]),
        json!(["nxdomain.invalid.example"]),
    ] {
        let dnssec_mon = json!({
            "_id": "m-dnssec",
            "monitorType": "DNSSEC",
            "monitorSteps": {
                "value": {
                    "monitorStepsInstanceArray": [{
                        "value": {
                            "id": "s-dnssec",
                            "monitorDestination": {"_type": "Hostname", "value": "example.com"},
                            "dnssecMonitor": {"resolvers": resolvers, "timeout": 300}
                        }
                    }]
                }
            }
        });
        let r = strict_exec.execute_monitor_json(&dnssec_mon, "p1").await;
        assert_eq!(r.len(), 1);
    }

    // 5. is_website_head_request all branches
    assert!(is_website_head_request(
        &json!({"useHeadRequest": true}),
        None
    ));
    assert!(!is_website_head_request(
        &json!({"useHeadRequest": false}),
        None
    ));
    assert!(is_website_head_request(
        &json!({"requestType": "HEAD"}),
        None
    ));
    assert!(!is_website_head_request(
        &json!({"requestType": "POST"}),
        None
    ));
    assert!(!is_website_head_request(
        &json!({
            "requestType": "GET",
            "monitorCriteria": {"value": {"monitorCriteriaInstanceArray": [{"value": {"filters": [{"checkOn": "Response Body"}]}}]}}
        }),
        None,
    ));
    assert!(is_website_head_request(
        &json!({
            "requestType": "GET",
            "monitorCriteria": {"value": {"monitorCriteriaInstanceArray": [{"value": {"filters": [{"checkOn": "Response Status Code"}]}}]}}
        }),
        None,
    ));
    // Matches Node Monitor.ts:852: bare Website steps without useHeadRequest/criteria default to HEAD.
    assert!(is_website_head_request(&json!({}), None));

    acc.abort();
    Ok(())
}

/// Unified Global Probe SSRF & DNS-Rebinding Matrix (`#16484` / `R2-T8-15`):
/// exercises all 14 probe execution paths under the strict global-probe policy
/// (`allow_private_networks = false`) against RFC 1918, cloud IMDS (`169.254.169.254`),
/// loopback (`127.0.0.1`), IPv4-mapped IPv6 (`::ffff:127.0.0.1`), AND a DNS-rebinding
/// mock resolver (first lookup public -> second lookup IMDS/loopback).
#[tokio::test]
async fn global_probe_ssrf_and_dns_rebinding_matrix_blocks_all_14_probe_execution_paths(
) -> TestResult {
    let mut env_map = BTreeMap::new();
    env_map.insert(
        "PROBE_ID".to_string(),
        "11111111-2222-3333-4444-555555555555".to_string(),
    );
    env_map.insert(
        "PROBE_KEY".to_string(),
        "k-valid-1234567890abcdef".to_string(),
    );
    env_map.insert(
        "ONEUPTIME_URL".to_string(),
        "http://127.0.0.1:9".to_string(),
    );
    let cfg = ProbeConfig::from_env(&EnvSource::from_pairs(env_map), None)?;

    // Mock sidecar for Synthetic Monitor verifying global probe sends `allowPrivateNetworks: false`
    // and propagates the runner's SSRF refusal as offline.
    let runner_saw_private_false = Arc::new(AtomicBool::new(false));
    let rspf = Arc::clone(&runner_saw_private_false);
    let syn_listener = TcpListener::bind("127.0.0.1:0").await?;
    let syn_port = syn_listener.local_addr()?.port();
    let syn_srv = tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = syn_listener.accept().await else {
                break;
            };
            let rspf = Arc::clone(&rspf);
            tokio::spawn(async move {
                let mut buf = [0u8; 8192];
                let n = s.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                if req.contains("\"allowPrivateNetworks\":false") {
                    rspf.store(true, Ordering::SeqCst);
                }
                let body = json!({
                    "scriptError": "Navigation refused by SSRF policy: 169.254.169.254 is forbidden",
                    "executionTimeInMS": 1.0,
                    "logs": []
                })
                .to_string();
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = s.write_all(resp.as_bytes()).await;
                let _ = s.shutdown().await;
            });
        }
    });

    let mut executor = MonitorExecutor::from_config(&cfg).with_ssrf_policy(SsrfPolicy::default());
    executor.retry_limit = 0;
    executor.browser_runner = BrowserRunnerClient::new(
        Some(BrowserRunnerEndpoint::Http(format!(
            "http://127.0.0.1:{syn_port}"
        ))),
        1,
        false,
    );

    let forbidden_targets = [
        ("rfc1918", "10.0.0.1", "http://10.0.0.1/"),
        (
            "imds",
            "169.254.169.254",
            "http://169.254.169.254/latest/meta-data/",
        ),
        ("loopback", "127.0.0.1", "http://127.0.0.1/"),
        (
            "v4mapped_v6",
            "::ffff:127.0.0.1",
            "http://[::ffff:127.0.0.1]/",
        ),
    ];

    for (label, host, url) in forbidden_targets {
        // 1. Website
        let web_mon = json!({
            "_id": format!("m-web-{label}"),
            "monitorType": "Website",
            "monitorSteps": { "value": { "monitorStepsInstanceArray": [{
                "value": {
                    "id": "s1",
                    "monitorDestination": { "_type": "URL", "value": url },
                    "requestType": "GET"
                }
            }] } }
        });
        let r = executor.execute_monitor_json(&web_mon, "p-global").await;
        assert_eq!(r.len(), 1, "Website/{label}");
        assert_eq!(r[0].is_online, Some(false), "Website/{label}: {:?}", r[0]);
        assert!(!r[0].failure_cause.is_empty(), "Website/{label}");

        // 2. API
        let api_mon = json!({
            "_id": format!("m-api-{label}"),
            "monitorType": "API",
            "monitorSteps": { "value": { "monitorStepsInstanceArray": [{
                "value": {
                    "id": "s1",
                    "monitorDestination": { "_type": "URL", "value": url },
                    "requestType": "GET"
                }
            }] } }
        });
        let r = executor.execute_monitor_json(&api_mon, "p-global").await;
        assert_eq!(r.len(), 1, "API/{label}");
        assert_eq!(r[0].is_online, Some(false), "API/{label}: {:?}", r[0]);
        assert!(!r[0].failure_cause.is_empty(), "API/{label}");

        // 3. Port
        let port_mon = json!({
            "_id": format!("m-port-{label}"),
            "monitorType": "Port",
            "monitorSteps": { "value": { "monitorStepsInstanceArray": [{
                "value": {
                    "id": "s1",
                    "monitorDestination": { "_type": "Hostname", "value": host },
                    "monitorDestinationPort": { "_type": "Port", "value": 80 }
                }
            }] } }
        });
        let r = executor.execute_monitor_json(&port_mon, "p-global").await;
        assert_eq!(r.len(), 1, "Port/{label}");
        assert_eq!(r[0].is_online, Some(false), "Port/{label}: {:?}", r[0]);
        assert!(
            r[0].network_path_trace
                .as_ref()
                .and_then(|t| t.trace_route.as_ref())
                .is_none_or(|tr| tr.hops.is_empty()),
            "Port/{label} must not leak traceroute hops on refused private target"
        );

        // 4. Ping / IP
        for mtype in ["Ping", "IP"] {
            let ping_mon = json!({
                "_id": format!("m-{mtype}-{label}"),
                "monitorType": mtype,
                "monitorSteps": { "value": { "monitorStepsInstanceArray": [{
                    "value": {
                        "id": "s1",
                        "monitorDestination": { "_type": "Hostname", "value": host }
                    }
                }] } }
            });
            let r = executor.execute_monitor_json(&ping_mon, "p-global").await;
            assert_eq!(r.len(), 1, "{mtype}/{label}");
            assert_eq!(r[0].is_online, Some(false), "{mtype}/{label}: {:?}", r[0]);
            assert!(
                r[0].network_path_trace
                    .as_ref()
                    .and_then(|t| t.trace_route.as_ref())
                    .is_none_or(|tr| tr.hops.is_empty()),
                "{mtype}/{label} must not leak traceroute hops"
            );
        }

        // 5. SSL Certificate
        let ssl_mon = json!({
            "_id": format!("m-ssl-{label}"),
            "monitorType": "SSL Certificate",
            "monitorSteps": { "value": { "monitorStepsInstanceArray": [{
                "value": {
                    "id": "s1",
                    "monitorDestination": { "_type": "URL", "value": format!("https://{}/", if host.contains(':') { format!("[{host}]") } else { host.to_string() }) }
                }
            }] } }
        });
        let r = executor.execute_monitor_json(&ssl_mon, "p-global").await;
        assert_eq!(r.len(), 1, "SSL/{label}");
        assert_eq!(r[0].is_online, Some(false), "SSL/{label}: {:?}", r[0]);

        // 6. NTP
        let ntp_mon = json!({
            "_id": format!("m-ntp-{label}"),
            "monitorType": "NTP",
            "monitorSteps": { "value": { "monitorStepsInstanceArray": [{
                "value": {
                    "id": "s1",
                    "monitorDestination": { "_type": "Hostname", "value": host }
                }
            }] } }
        });
        let r = executor.execute_monitor_json(&ntp_mon, "p-global").await;
        assert_eq!(r.len(), 1, "NTP/{label}");
        assert_eq!(r[0].is_online, Some(false), "NTP/{label}: {:?}", r[0]);
        assert!(
            r[0].network_path_trace
                .as_ref()
                .and_then(|t| t.trace_route.as_ref())
                .is_none_or(|tr| tr.hops.is_empty()),
            "NTP/{label} must not leak traceroute hops"
        );

        // 7. SQL Query
        let sql_mon = json!({
            "_id": format!("m-sql-{label}"),
            "monitorType": "SQL Query",
            "monitorSteps": { "value": { "monitorStepsInstanceArray": [{
                "value": {
                    "id": "s1",
                    "sqlMonitor": {
                        "databaseType": "PostgreSQL",
                        "host": host,
                        "port": 5432,
                        "database": "app",
                        "username": "u",
                        "password": "p",
                        "query": "SELECT 1"
                    }
                }
            }] } }
        });
        let r = executor.execute_monitor_json(&sql_mon, "p-global").await;
        assert_eq!(r.len(), 1, "SQL/{label}");
        assert_eq!(r[0].is_online, Some(false), "SQL/{label}: {:?}", r[0]);

        // 8. Database
        let db_mon = json!({
            "_id": format!("m-db-{label}"),
            "monitorType": "Database",
            "monitorSteps": { "value": { "monitorStepsInstanceArray": [{
                "value": {
                    "id": "s1",
                    "databaseMonitor": {
                        "databaseType": "PostgreSQL",
                        "host": host,
                        "port": 5432,
                        "database": "app",
                        "username": "u",
                        "password": "p"
                    }
                }
            }] } }
        });
        let r = executor.execute_monitor_json(&db_mon, "p-global").await;
        assert_eq!(r.len(), 1, "Database/{label}");
        assert_eq!(r[0].is_online, Some(false), "Database/{label}: {:?}", r[0]);

        // 9. SNMP
        let snmp_mon = json!({
            "_id": format!("m-snmp-{label}"),
            "monitorType": "SNMP",
            "monitorSteps": { "value": { "monitorStepsInstanceArray": [{
                "value": {
                    "id": "s1",
                    "snmpMonitor": {
                        "hostname": host,
                        "port": 161,
                        "snmpVersion": "v2c",
                        "communityString": "public",
                        "oids": [{ "oid": "1.3.6.1.2.1.1.1.0", "name": "sysDescr" }]
                    }
                }
            }] } }
        });
        let r = executor.execute_monitor_json(&snmp_mon, "p-global").await;
        assert_eq!(r.len(), 1, "SNMP/{label}");
        assert_eq!(r[0].is_online, Some(false), "SNMP/{label}: {:?}", r[0]);

        // 12. NetworkDevice poll
        let dev_rep = poll_network_device(
            &executor,
            &DevicePollConfig {
                network_device_id: format!("dev-{label}"),
                project_id: Some("proj-1".into()),
                hostname: Some(host.into()),
                poll_mode: Some("ping".into()),
                collect_endpoints: false,
                collect_transceivers: false,
                snmp_monitor: None,
            },
        )
        .await
        .ok_or("expected network device poll report")?;
        assert!(!dev_rep.is_online, "NetworkDevice/{label}: {dev_rep:?}");

        // 13. NetworkDeviceDiagnostic (Ping + Traceroute + SNMP Walk)
        for diag_type in ["Ping", "Traceroute", "SNMP Walk"] {
            let diag = run_network_device_diagnostic(
                &executor,
                &json!({
                    "id": format!("diag-{diag_type}-{label}"),
                    "diagnosticType": diag_type,
                    "hostname": host,
                    "snmpMonitor": {
                        "hostname": host,
                        "port": 161,
                        "snmpVersion": "v2c",
                        "communityString": "public"
                    }
                }),
            )
            .await
            .ok_or("expected diagnostic report")?;
            assert_eq!(
                diag["status"], "Failed",
                "NetworkDeviceDiagnostic/{diag_type}/{label}: {diag}"
            );
        }

        // 14. NetworkDeviceDiscoveryScan
        let scan_err = sweep_subnet(
            &SubnetScanParams {
                cidr: if host.contains(':') {
                    format!("{host}/128")
                } else {
                    format!("{host}/32")
                },
                is_snmp_enabled: false,
                snmp_configs: Vec::new(),
                max_concurrency_override: 2,
                snmp_timeout_ms: 500,
                fping_bin: "fping".into(),
                force_ping_unavailable_for_tests: true,
                ssrf_policy: SsrfPolicy::default(),
                private_network_hint: None,
            },
            Arc::new(AtomicBool::new(false)),
            |_| {},
        )
        .await
        .err()
        .ok_or_else(|| format!("DiscoveryScan/{label} should refuse {host}"))?;
        assert!(
            !scan_err.is_empty(),
            "DiscoveryScan/{label} refused with empty message"
        );
    }

    // 10. CustomCode attempting to fetch IMDS via axios is blocked by SsrfPolicy!
    let cc_mon = json!({
        "_id": "m-cc-imds",
        "monitorType": "Custom JavaScript Code",
        "monitorSteps": { "value": { "monitorStepsInstanceArray": [{
            "value": {
                "id": "s1",
                "customCode": "const res = await axios.get('http://169.254.169.254/latest/meta-data/'); return res.data;"
            }
        }] } }
    });
    let cc_res = executor.execute_monitor_json(&cc_mon, "p-global").await;
    assert_eq!(cc_res.len(), 1);
    assert_eq!(
        cc_res[0].is_online,
        Some(false),
        "CustomCode: {:?}",
        cc_res[0]
    );
    assert!(
        !cc_res[0].failure_cause.is_empty(),
        "CustomCode IMDS fetch must fail with SSRF error"
    );

    // 11. Synthetic Monitor enforces `allowPrivateNetworks: false` to browser runner!
    let syn_mon = json!({
        "_id": "m-syn-imds",
        "monitorType": "Synthetic Monitor",
        "monitorSteps": { "value": { "monitorStepsInstanceArray": [{
            "value": {
                "id": "s1",
                "customCode": "await page.goto('http://169.254.169.254/latest/meta-data/');",
                "browserTypes": ["Chromium"],
                "screenSizeTypes": ["Desktop"]
            }
        }] } }
    });
    let syn_res = executor.execute_monitor_json(&syn_mon, "p-global").await;
    assert_eq!(syn_res.len(), 1);
    assert_eq!(
        syn_res[0].is_online,
        Some(false),
        "Synthetic: {:?}",
        syn_res[0]
    );
    assert!(
        runner_saw_private_false.load(Ordering::SeqCst),
        "Synthetic Monitor must transmit allowPrivateNetworks=false on global probes"
    );

    // 15. DNS-rebinding mock HostResolver: 1st lookup returns public 93.184.216.34,
    //     2nd lookup rebinds to IMDS 169.254.169.254, 3rd returns ::ffff:127.0.0.1!
    #[derive(Debug)]
    struct RebindingResolver {
        step: AtomicUsize,
    }
    #[async_trait]
    impl HostResolver for RebindingResolver {
        async fn lookup(&self, _host: &str, port: u16) -> std::io::Result<Vec<SocketAddr>> {
            let ip = match self.step.fetch_add(1, Ordering::SeqCst) {
                0 => IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34)),
                1 => IpAddr::V4(Ipv4Addr::new(169, 254, 169, 254)),
                _ => IpAddr::V6(Ipv6Addr::new(0, 0, 0, 0, 0, 0xffff, 0x7f00, 1)),
            };
            Ok(vec![SocketAddr::new(ip, port)])
        }
    }
    let rebinding = RebindingResolver {
        step: AtomicUsize::new(0),
    };
    let global_policy = SsrfPolicy::default();
    let first = validate_target_host(
        "rebind.example.test",
        443,
        &global_policy,
        None,
        "Monitor target",
        &rebinding,
        Duration::from_secs(2),
    )
    .await;
    assert!(
        matches!(first, TargetHostCheck::Allowed(ref ips) if ips == &[IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34))]),
        "first public resolution should pin exact public IP: {first:?}"
    );
    let second = validate_target_host(
        "rebind.example.test",
        443,
        &global_policy,
        None,
        "Monitor target",
        &rebinding,
        Duration::from_secs(2),
    )
    .await;
    assert!(
        matches!(second, TargetHostCheck::Refused(_)),
        "rebound IMDS 169.254.169.254 must be refused: {second:?}"
    );
    let third = validate_target_host(
        "rebind.example.test",
        443,
        &global_policy,
        None,
        "Monitor target",
        &rebinding,
        Duration::from_secs(2),
    )
    .await;
    assert!(
        matches!(third, TargetHostCheck::Refused(_)),
        "rebound ::ffff:127.0.0.1 must be refused: {third:?}"
    );

    syn_srv.abort();
    Ok(())
}

/// `#16611` (`R3-T8-02`): When `allow_private_networks = true` (self-hosted probe mode),
/// Ping/IP and SNMP monitors MUST still pin the validated IP address returned by
/// `validate_monitor_target_host` so a DNS-rebinding hostname cannot pivot to a
/// forbidden address (`127.0.0.1`, `169.254.169.254`) on a second OS DNS lookup.
#[tokio::test]
async fn ping_and_snmp_pin_validated_ips_even_when_private_networks_allowed() -> TestResult {
    #[derive(Debug)]
    struct FixedPrivateResolver {
        ip: IpAddr,
        calls: AtomicUsize,
    }
    #[async_trait]
    impl HostResolver for FixedPrivateResolver {
        async fn lookup(&self, _host: &str, port: u16) -> std::io::Result<Vec<SocketAddr>> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(vec![SocketAddr::new(self.ip, port)])
        }
    }

    // Create a fake ping script that records every argument passed to it and exits 0.
    let tmp_dir = tempfile::tempdir()?;
    let args_file = tmp_dir.path().join("ping_args.txt");
    let fake_ping = tmp_dir.path().join("ping");
    let script = format!(
        "#!/bin/sh\nprintf '%s\\n' \"$@\" > \"{}\"\nprintf 'PING 10.42.0.7 (10.42.0.7) 56(84) bytes of data.\\n64 bytes from 10.42.0.7: icmp_seq=1 ttl=64 time=1.0 ms\\n--- 10.42.0.7 ping statistics ---\\n5 packets transmitted, 5 received, 0%% packet loss, time 800ms\\nrtt min/avg/max/mdev = 1.0/1.0/1.0/0.0 ms\\n'\nexit 0\n",
        args_file.display()
    );
    fs::write(&fake_ping, script)?;
    #[cfg(unix)]
    {
        let mut perms = fs::metadata(&fake_ping)?.permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&fake_ping, perms)?;
    }

    let cfg = ProbeConfig::from_env(
        &EnvSource::from_pairs([
            ("ONEUPTIME_URL", "http://127.0.0.1:1"),
            ("PROBE_ID", "probe-pin-private"),
            ("PROBE_KEY", "a-strong-random-key-for-pin-private"),
            ("PROBE_ALLOW_PRIVATE_NETWORK_MONITORS", "true"),
        ]),
        None,
    )?;
    let mut executor =
        MonitorExecutor::from_config(&cfg).with_host_resolver(FixedPrivateResolver {
            ip: IpAddr::V4(Ipv4Addr::new(10, 42, 0, 7)),
            calls: AtomicUsize::new(0),
        });
    executor.ping_program = PingProgram::in_dir(tmp_dir.path(), Duration::from_secs(5));

    // 1. Ping monitor targeting a hostname under allow_private_networks=true MUST pass
    //    the pinned IP `10.42.0.7` to `ping`, never the raw hostname `rebind.internal.test`.
    let ping_mon = json!({
        "_id": "m-ping-pinned-priv",
        "monitorType": "Ping",
        "monitorSteps": { "value": { "monitorStepsInstanceArray": [{
            "value": {
                "id": "s1",
                "monitorDestination": { "_type": "Hostname", "value": "rebind.internal.test" }
            }
        }] } }
    });
    let r = executor.execute_monitor_json(&ping_mon, "p-priv").await;
    assert_eq!(r.len(), 1);
    assert_eq!(r[0].is_online, Some(true), "ping resp: {:?}", r[0]);
    let recorded_args = fs::read_to_string(&args_file)?;
    assert!(
        recorded_args.contains("10.42.0.7"),
        "expected pinned IP 10.42.0.7 in ping args, got: {recorded_args:?}"
    );
    assert!(
        !recorded_args.contains("rebind.internal.test"),
        "raw hostname must never be passed to ping binary: {recorded_args:?}"
    );

    // 2. Forbidden addresses (127.0.0.1, 169.254.169.254) remain strictly refused even
    //    when allow_private_networks=true.
    let imds_exec = MonitorExecutor::from_config(&cfg).with_host_resolver(FixedPrivateResolver {
        ip: IpAddr::V4(Ipv4Addr::new(169, 254, 169, 254)),
        calls: AtomicUsize::new(0),
    });
    let snmp_imds = json!({
        "_id": "m-snmp-imds-priv",
        "monitorType": "SNMP",
        "monitorSteps": { "value": { "monitorStepsInstanceArray": [{
            "value": {
                "id": "s1",
                "snmpMonitor": {
                    "hostname": "rebind-imds.internal.test",
                    "port": 161,
                    "snmpVersion": "v2c",
                    "communityString": "public",
                    "oids": [{ "oid": "1.3.6.1.2.1.1.1.0", "name": "sysDescr" }]
                }
            }
        }] } }
    });
    let snmp_r = imds_exec.execute_monitor_json(&snmp_imds, "p-priv").await;
    assert_eq!(snmp_r.len(), 1);
    assert_eq!(snmp_r[0].is_online, Some(false));

    // 3. SNMP monitor with allow_private_networks=true resolving to an allowlisted local
    //    UDP socket via a non-OS-resolvable hostname succeeds ONLY because execute_snmp_step
    //    pins the resolved IP (unpinned lookup_host("rebind-snmp.invalid") would fail DNS!).
    let udp = tokio::net::UdpSocket::bind("127.0.0.1:0").await?;
    let udp_port = udp.local_addr()?.port();
    let snmp_hit = Arc::new(AtomicBool::new(false));
    let snmp_hit_bg = Arc::clone(&snmp_hit);
    let udp_task = tokio::spawn(async move {
        let mut buf = [0u8; 2048];
        if let Ok((_n, _peer)) =
            tokio::time::timeout(Duration::from_secs(2), udp.recv_from(&mut buf)).await?
        {
            snmp_hit_bg.store(true, Ordering::SeqCst);
        }
        Ok::<(), std::io::Error>(())
    });
    let allow_loopback_exec = MonitorExecutor::from_config(&cfg)
        .with_host_resolver(FixedPrivateResolver {
            ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
            calls: AtomicUsize::new(0),
        })
        .with_ssrf_policy(SsrfPolicy {
            allow_private_networks: true,
            allowlist: ["127.0.0.1/32"]
                .into_iter()
                .filter_map(AllowlistEntry::parse)
                .collect(),
            ..SsrfPolicy::default()
        });
    let snmp_pinned = json!({
        "_id": "m-snmp-pinned-priv",
        "monitorType": "SNMP",
        "monitorSteps": { "value": { "monitorStepsInstanceArray": [{
            "value": {
                "id": "s1",
                "snmpMonitor": {
                    "hostname": "rebind-snmp.invalid",
                    "port": udp_port,
                    "timeout": 200,
                    "retries": 0,
                    "snmpVersion": "v2c",
                    "communityString": "public",
                    "oids": [{ "oid": "1.3.6.1.2.1.1.1.0", "name": "sysDescr" }]
                }
            }
        }] } }
    });
    let _ = allow_loopback_exec
        .execute_monitor_json(&snmp_pinned, "p-priv")
        .await;
    let _ = udp_task.await;
    assert!(
        snmp_hit.load(Ordering::SeqCst),
        "SNMP step must dial the pinned IP returned by validate_monitor_target_host even when allow_private_networks=true"
    );
    Ok(())
}

/// `#16615` (`R3-T8-06`): SSL Certificate, DNSSEC, and SNMP/Network Device monitor failures
/// MUST consult `OnlineCheck` and suppress reporting (`None`) when the probe is offline,
/// while still reporting SSRF policy refusals even when offline.
#[tokio::test]
async fn ssl_dnssec_and_snmp_suppress_failures_when_probe_offline_but_report_ssrf_refusals(
) -> TestResult {
    let cfg = ProbeConfig::from_env(
        &EnvSource::from_pairs([
            ("ONEUPTIME_URL", "http://127.0.0.1:1"),
            ("PROBE_ID", "probe-offline-check"),
            ("PROBE_KEY", "a-strong-random-key-for-offline-check"),
        ]),
        None,
    )?;

    // Closed local port for deterministic fast failure.
    let closed_tcp = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let closed_port = closed_tcp.local_addr()?.port();
    drop(closed_tcp);

    let offline = OnlineCheck::asking(Vec::new()).connecting(Vec::new());
    let mut exec = MonitorExecutor::from_config(&cfg)
        .with_online_check(offline)
        .with_ssrf_policy(SsrfPolicy {
            allow_private_networks: true,
            allowlist: ["127.0.0.1/32"]
                .into_iter()
                .filter_map(AllowlistEntry::parse)
                .collect(),
            ..SsrfPolicy::default()
        });
    exec.retry_limit = 0;

    // 1. SSL Certificate failure while offline -> suppressed (empty results).
    let ssl_mon = json!({
        "_id": "m-ssl-offline",
        "monitorType": "SSL Certificate",
        "monitorSteps": { "value": { "monitorStepsInstanceArray": [{
            "value": {
                "id": "s1",
                "requestTimeout": 500,
                "monitorDestination": { "_type": "URL", "value": format!("https://127.0.0.1:{closed_port}/") }
            }
        }] } }
    });
    assert!(
        exec.execute_monitor_json(&ssl_mon, "p-off")
            .await
            .is_empty(),
        "SSL failure must be suppressed when probe is offline"
    );

    // 2. DNSSEC failure while offline -> suppressed (empty results).
    let dnssec_mon = json!({
        "_id": "m-dnssec-offline",
        "monitorType": "DNSSEC",
        "monitorSteps": { "value": { "monitorStepsInstanceArray": [{
            "value": {
                "id": "s1",
                "dnssecMonitor": {
                    "domainName": "example.invalid",
                    "resolvers": [format!("127.0.0.1:{closed_port}")],
                    "timeout": 200,
                    "retries": 0
                }
            }
        }] } }
    });
    assert!(
        exec.execute_monitor_json(&dnssec_mon, "p-off")
            .await
            .is_empty(),
        "DNSSEC failure must be suppressed when probe is offline"
    );

    // 3. SNMP / Network Device failure while offline -> suppressed (empty results).
    for mtype in ["SNMP", "Network Device"] {
        let snmp_mon = json!({
            "_id": format!("m-{mtype}-offline"),
            "monitorType": mtype,
            "monitorSteps": { "value": { "monitorStepsInstanceArray": [{
                "value": {
                    "id": "s1",
                    "snmpMonitor": {
                        "hostname": "127.0.0.1",
                        "port": closed_port,
                        "timeout": 200,
                        "retries": 0,
                        "snmpVersion": "v2c",
                        "communityString": "public",
                        "oids": [{ "oid": "1.3.6.1.2.1.1.1.0", "name": "sysDescr" }]
                    }
                }
            }] } }
        });
        assert!(
            exec.execute_monitor_json(&snmp_mon, "p-off")
                .await
                .is_empty(),
            "{mtype} failure must be suppressed when probe is offline"
        );
    }

    // 4. SSRF refusals (169.254.169.254) are STILL reported even when probe is offline.
    let ssrf_ssl = json!({
        "_id": "m-ssl-ssrf-offline",
        "monitorType": "SSL Certificate",
        "monitorSteps": { "value": { "monitorStepsInstanceArray": [{
            "value": {
                "id": "s1",
                "monitorDestination": { "_type": "URL", "value": "https://169.254.169.254/" }
            }
        }] } }
    });
    let ssl_refused = exec.execute_monitor_json(&ssrf_ssl, "p-off").await;
    assert_eq!(ssl_refused.len(), 1);
    assert_eq!(ssl_refused[0].is_online, Some(false));

    let ssrf_dnssec = json!({
        "_id": "m-dnssec-ssrf-offline",
        "monitorType": "DNSSEC",
        "monitorSteps": { "value": { "monitorStepsInstanceArray": [{
            "value": {
                "id": "s1",
                "dnssecMonitor": {
                    "domainName": "example.com",
                    "resolvers": ["169.254.169.254:53"]
                }
            }
        }] } }
    });
    let dnssec_refused = exec.execute_monitor_json(&ssrf_dnssec, "p-off").await;
    assert_eq!(dnssec_refused.len(), 1);
    assert_eq!(dnssec_refused[0].is_online, Some(false));

    let ssrf_snmp = json!({
        "_id": "m-snmp-ssrf-offline",
        "monitorType": "SNMP",
        "monitorSteps": { "value": { "monitorStepsInstanceArray": [{
            "value": {
                "id": "s1",
                "snmpMonitor": {
                    "hostname": "169.254.169.254",
                    "port": 161,
                    "snmpVersion": "v2c",
                    "communityString": "public",
                    "oids": [{ "oid": "1.3.6.1.2.1.1.1.0", "name": "sysDescr" }]
                }
            }
        }] } }
    });
    let snmp_refused = exec.execute_monitor_json(&ssrf_snmp, "p-off").await;
    assert_eq!(snmp_refused.len(), 1);
    assert_eq!(snmp_refused[0].is_online, Some(false));
    Ok(())
}

/// Regression tests for `#16621` (`R3-T8-12`):
/// 1. `HeadRequestRefusals` caches 405/501 HEAD refusals for 1 hour (10,000 FIFO cap, hashed keys)
///    so subsequent Website/API HEAD checks skip HEAD and issue GET directly.
/// 2. Inline `monitorCriteria` on Test Monitor steps derives `expectsErrorStatus`,
///    `healthyErrorStatusCodes`, and `retrySlowResponses` using `defaultMonitorStatusId`.
#[tokio::test]
async fn website_head_refusals_cache_and_inline_retry_hints_match_node() -> TestResult {
    // 1. HeadRequestRefusals unit behavior: 405/501 only, 1h TTL, missing monitor_id ignored, FIFO cap.
    assert!(HeadRequestRefusals::is_refusal_status(405));
    assert!(HeadRequestRefusals::is_refusal_status(501));
    assert!(!HeadRequestRefusals::is_refusal_status(404));
    assert!(!HeadRequestRefusals::is_refusal_status(500));

    let cache = HeadRequestRefusals::new();
    let t0 = Instant::now();
    cache.note_at(None, "https://example.test/a", t0);
    assert_eq!(cache.count_remembered(), 0);
    assert!(!cache.is_refused_at(None, "https://example.test/a", t0));

    cache.note_at(Some("mon-1"), "https://example.test/?token=secret123", t0);
    assert_eq!(cache.count_remembered(), 1);
    assert!(cache.is_refused_at(
        Some("mon-1"),
        "https://example.test/?token=secret123",
        t0 + HEAD_REFUSAL_TTL - Duration::from_secs(1),
    ));
    assert!(!cache.is_refused_at(Some("mon-2"), "https://example.test/?token=secret123", t0,));
    // Expires at exact 1-hour boundary and cleans up entry.
    assert!(!cache.is_refused_at(
        Some("mon-1"),
        "https://example.test/?token=secret123",
        t0 + HEAD_REFUSAL_TTL,
    ));
    assert_eq!(cache.count_remembered(), 0);

    // FIFO eviction at HEAD_REFUSALS_MAX_ENTRIES.
    for i in 0..=HEAD_REFUSALS_MAX_ENTRIES {
        cache.note_at(Some("mon-cap"), &format!("https://example.test/{i}"), t0);
    }
    assert_eq!(cache.count_remembered(), HEAD_REFUSALS_MAX_ENTRIES);
    assert!(!cache.is_refused_at(Some("mon-cap"), "https://example.test/0", t0));
    assert!(cache.is_refused_at(
        Some("mon-cap"),
        &format!("https://example.test/{HEAD_REFUSALS_MAX_ENTRIES}"),
        t0,
    ));

    // 2. End-to-end HTTP test: 405 on HEAD falls back to GET and caches refusal so the 2nd check
    // sends GET directly without another HEAD round-trip.
    let methods_seen: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let ms = Arc::clone(&methods_seen);
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let srv = tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = listener.accept().await else {
                break;
            };
            let ms = Arc::clone(&ms);
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                let n = tokio::io::AsyncReadExt::read(&mut s, &mut buf)
                    .await
                    .unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let first_line = req.lines().next().unwrap_or("");
                let method = first_line
                    .split_whitespace()
                    .next()
                    .unwrap_or("")
                    .to_string();
                let is_expect_404 = first_line.contains("/expect-404");
                ms.lock().push(method.clone());
                let resp = if is_expect_404 {
                    "HTTP/1.1 404 Not Found\r\nContent-Length: 9\r\nConnection: close\r\n\r\nnot found"
                } else if method == "HEAD" {
                    "HTTP/1.1 405 Method Not Allowed\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                } else {
                    "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"
                };
                let _ = tokio::io::AsyncWriteExt::write_all(&mut s, resp.as_bytes()).await;
            });
        }
    });

    let mut env_map = BTreeMap::new();
    env_map.insert(
        "PROBE_ID".to_string(),
        "11111111-2222-3333-4444-555555555555".to_string(),
    );
    env_map.insert(
        "PROBE_KEY".to_string(),
        "k-valid-1234567890abcdef".to_string(),
    );
    env_map.insert(
        "ONEUPTIME_URL".to_string(),
        "http://127.0.0.1:9".to_string(),
    );
    env_map.insert("PROBE_MONITOR_RETRY_LIMIT".to_string(), "2".to_string());
    let cfg = ProbeConfig::from_env(&EnvSource::from_pairs(env_map), None)?;
    let exec = MonitorExecutor::from_config(&cfg).with_ssrf_policy(loopback_ssrf_policy());

    let mon_head_405 = json!({
        "_id": "mon-head-405",
        "projectId": "proj-1",
        "monitorType": "Website",
        "monitorSteps": { "value": { "monitorStepsInstanceArray": [{
            "value": {
                "id": "step-1",
                "monitorDestination": { "_type": "URL", "value": format!("http://127.0.0.1:{port}/site") }
            }
        }] } }
    });
    // First check: defaults to HEAD -> gets 405 -> falls back to GET -> returns 200.
    let first = exec.execute_monitor_json(&mon_head_405, "p-1").await;
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].response_code, Some(200));
    assert_eq!(*methods_seen.lock(), vec!["HEAD", "GET"]);

    // Second check: skips HEAD straight to GET because 405 was remembered!
    methods_seen.lock().clear();
    let second = exec.execute_monitor_json(&mon_head_405, "p-1").await;
    assert_eq!(second.len(), 1);
    assert_eq!(second[0].response_code, Some(200));
    assert_eq!(*methods_seen.lock(), vec!["GET"]);

    // 3. Test Monitor inline criteria expecting 404 only:
    // - is_website_head_request returns false (`expectsErrorStatus`), so probe sends GET directly.
    // - healthyErrorStatusCodes = [[404, 404]], so probe does NOT retry 404 despite retry_limit=2!
    methods_seen.lock().clear();
    let mon_expect_404 = json!({
        "_id": "mon-expect-404",
        "projectId": "proj-1",
        "monitorType": "Website",
        "monitorSteps": {
            "value": {
                "defaultMonitorStatusId": { "_type": "ObjectID", "value": "status-online" },
                "monitorStepsInstanceArray": [{
                    "value": {
                        "id": "step-1",
                        "monitorDestination": { "_type": "URL", "value": format!("http://127.0.0.1:{port}/expect-404") },
                        "monitorCriteria": {
                            "value": {
                                "monitorCriteriaInstanceArray": [
                                    {
                                        "value": {
                                            "filterCondition": "All",
                                            "filters": [
                                                { "checkOn": "Response Status Code", "filterType": "Equal To", "value": "404" }
                                            ],
                                            "changeMonitorStatus": true,
                                            "monitorStatusId": { "_type": "ObjectID", "value": "status-online" }
                                        }
                                    },
                                    {
                                        "value": {
                                            "filterCondition": "Any",
                                            "filters": [
                                                { "checkOn": "Response Status Code", "filterType": "Not Equal To", "value": "404" },
                                                { "checkOn": "Is Online", "filterType": "False" }
                                            ],
                                            "changeMonitorStatus": true,
                                            "monitorStatusId": { "_type": "ObjectID", "value": "status-offline" },
                                            "createIncidents": true,
                                            "incidents": [{ "title": "unexpected status" }]
                                        }
                                    }
                                ]
                            }
                        }
                    }
                }]
            }
        }
    });
    let step_expect_404 =
        &mon_expect_404["monitorSteps"]["value"]["monitorStepsInstanceArray"][0]["value"];
    assert!(!is_website_head_request(
        step_expect_404,
        Some("status-online")
    ));
    let hints = resolve_step_retry_hints(step_expect_404, Some("status-online"));
    assert_eq!(
        hints.healthy_error_status_codes,
        Some(vec![StatusCodeRange { min: 404, max: 404 }])
    );
    assert_eq!(hints.retry_slow_responses, Some(false));

    let res_404 = exec.execute_monitor_json(&mon_expect_404, "p-1").await;
    assert_eq!(res_404.len(), 1);
    assert_eq!(res_404[0].response_code, Some(404));
    assert_eq!(res_404[0].total_attempts, Some(1));
    assert_eq!(*methods_seen.lock(), vec!["GET"]);

    srv.abort();
    Ok(())
}

/// Regression test for `#16626` (`R3-T8-17`):
/// Empty SSL destination produces an explicit offline verdict with Node's exact message;
/// empty SNMP OIDs (without interface/table/transceiver/endpoint monitoring) leaves
/// `is_online` unset with Node's exact message.
#[tokio::test]
async fn ssl_and_snmp_empty_config_parity() -> TestResult {
    let mut env_map = BTreeMap::new();
    env_map.insert(
        "PROBE_ID".to_string(),
        "11111111-2222-3333-4444-555555555555".to_string(),
    );
    env_map.insert(
        "PROBE_KEY".to_string(),
        "k-valid-1234567890abcdef".to_string(),
    );
    env_map.insert(
        "ONEUPTIME_URL".to_string(),
        "http://127.0.0.1:9".to_string(),
    );
    let cfg = ProbeConfig::from_env(&EnvSource::from_pairs(env_map), None)?;
    let exec = MonitorExecutor::from_config(&cfg);

    let ssl_empty = json!({
        "_id": "m-ssl-empty",
        "projectId": "p-1",
        "monitorType": "SSL Certificate",
        "monitorSteps": { "value": { "monitorStepsInstanceArray": [{
            "value": { "id": "s1" }
        }] } }
    });
    let ssl_res = exec.execute_monitor_json(&ssl_empty, "probe-1").await;
    assert_eq!(ssl_res.len(), 1);
    assert_eq!(ssl_res[0].is_online, Some(false));
    assert_eq!(
        ssl_res[0].failure_cause,
        "SSL Certificate Monitor - destination URL is not specified."
    );
    assert!(ssl_res[0].ssl_response.is_none());

    let snmp_no_oids = json!({
        "_id": "m-snmp-no-oids",
        "projectId": "p-1",
        "monitorType": "SNMP",
        "monitorSteps": { "value": { "monitorStepsInstanceArray": [{
            "value": {
                "id": "s1",
                "snmpMonitor": {
                    "hostname": "93.184.216.34",
                    "port": 161,
                    "snmpVersion": "v2c",
                    "communityString": "public",
                    "oids": [],
                    "monitorInterfaces": false
                }
            }
        }] } }
    });
    let snmp_res = exec.execute_monitor_json(&snmp_no_oids, "probe-1").await;
    assert_eq!(snmp_res.len(), 1);
    assert_eq!(snmp_res[0].is_online, None);
    assert_eq!(
        snmp_res[0].failure_cause,
        "No OIDs configured for SNMP monitor. Configure OIDs or enable interface monitoring."
    );
    assert!(snmp_res[0].snmp_response.is_none());
    Ok(())
}
