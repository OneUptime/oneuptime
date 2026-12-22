use super::resolvers::*;
use super::scanner::*;
use super::*;
use crate::monitors::snmp::{
    decode_snmp_message, encode_snmp_v1_v2c_message, SnmpValue, SnmpVarbind, PDU_GET_RESPONSE,
};
use crate::test_support::{probe_client, serve};
use axum::{routing::post, Json, Router};
use ou_config::EnvSource;
use std::os::unix::fs::PermissionsExt as _;
use tokio::net::UdpSocket;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[test]
fn scan_target_parses_cidr_octet_ranges_and_enforces_32768_limit() -> TestResult {
    // CIDR /30 excludes network + broadcast -> 2 hosts.
    let cidr30 = validate_and_expand_scan_target("192.168.1.0/30", MAX_SCAN_HOSTS)?;
    assert_eq!(cidr30, vec!["192.168.1.1", "192.168.1.2"]);

    // CIDR /31 and /32 keep all addresses (RFC 3021).
    let cidr31 = validate_and_expand_scan_target("10.0.0.0/31", MAX_SCAN_HOSTS)?;
    assert_eq!(cidr31, vec!["10.0.0.0", "10.0.0.1"]);
    let cidr32 = validate_and_expand_scan_target("10.0.0.5/32", MAX_SCAN_HOSTS)?;
    assert_eq!(cidr32, vec!["10.0.0.5"]);

    // Octet-range notation (e.g. 10.16-17.0.51-52 -> 4 ascending addresses).
    let oct = validate_and_expand_scan_target("10.16-17.0.51-52", MAX_SCAN_HOSTS)?;
    assert_eq!(
        oct,
        vec!["10.16.0.51", "10.16.0.52", "10.17.0.51", "10.17.0.52",]
    );

    // /17 = 32,766 usable hosts <= 32,768 -> valid!
    let parsed_17 = parse_scan_target("10.0.0.0/17")?;
    assert_eq!(parsed_17.host_count, 32_766);

    // /16 = 65,534 hosts > 32,768 -> rejected BEFORE allocation.
    let err_16 = validate_and_expand_scan_target("10.0.0.0/16", MAX_SCAN_HOSTS)
        .err()
        .ok_or("expected /16 to exceed 32,768 host limit")?;
    assert!(err_16.contains("32,768"));

    // Reversed octet range rejected with actionable hint.
    let err_rev = parse_scan_target("10.22-16.0.1")
        .err()
        .ok_or("expected reversed range error")?;
    assert!(err_rev.contains("16-22"));
    Ok(())
}

#[test]
fn reverse_dns_and_netbios_normalization_match_node_rules() {
    assert_eq!(
        normalize_reverse_dns_name("Core-SW_01.corp.local.").as_deref(),
        Some("Core-SW_01.corp.local")
    );
    assert_eq!(
        normalize_reverse_dns_name("51.166.18.10.in-addr.arpa"),
        None
    );
    assert_eq!(normalize_reverse_dns_name("10.18.166.51"), None);
    assert_eq!(normalize_reverse_dns_name("bad..name"), None);
    assert_eq!(normalize_reverse_dns_name("-leading.corp"), None);

    assert_eq!(
        normalize_netbios_name("WB0024KDS03    \0").as_deref(),
        Some("WB0024KDS03")
    );
    assert_eq!(normalize_netbios_name("__MSBROWSE__"), None);
    assert_eq!(normalize_netbios_name("host.corp"), None);
    assert_eq!(normalize_netbios_name("10-18-167"), None);

    assert!(is_netbios_query_address_allowed("10.18.167.31"));
    assert!(is_netbios_query_address_allowed("172.16.0.1"));
    assert!(is_netbios_query_address_allowed("192.168.1.50"));
    assert!(is_netbios_query_address_allowed("100.64.10.5"));
    assert!(!is_netbios_query_address_allowed("8.8.8.8"));
    assert!(!is_netbios_query_address_allowed("127.0.0.1"));
    assert!(!is_netbios_query_address_allowed("169.254.169.254"));
}

#[test]
fn nbstat_codec_encodes_wildcard_query_and_parses_node_table() -> TestResult {
    let query = encode_nbstat_query(0x1a2b);
    assert_eq!(query.len(), NBSTAT_QUERY_LENGTH);
    assert_eq!(&query[0..2], &[0x1a, 0x2b]);
    assert_eq!(query[12], 0x20);
    assert_eq!(&query[13..15], b"CK");
    assert_eq!(&query[15..45], b"AAAAAAAAAAAAAAAAAAAAAAAAAAAAAA");
    assert_eq!(query[45], 0x00);
    assert_eq!(&query[46..50], &[0x00, 0x21, 0x00, 0x01]);

    // Build a valid NBSTAT response with a group entry, an IIS pseudo-name, and workstation <00>.
    let mut resp = Vec::new();
    resp.extend_from_slice(&0x1a2bu16.to_be_bytes());
    resp.extend_from_slice(&0x8400u16.to_be_bytes()); // R=1, OPCODE=0, RCODE=0
    resp.extend_from_slice(&0u16.to_be_bytes()); // QDCOUNT
    resp.extend_from_slice(&1u16.to_be_bytes()); // ANCOUNT
    resp.extend_from_slice(&0u16.to_be_bytes());
    resp.extend_from_slice(&0u16.to_be_bytes());
    resp.extend_from_slice(&[0xc0, 0x0c]); // compressed RR_NAME
    resp.extend_from_slice(&NBSTAT_QUESTION_TYPE.to_be_bytes());
    resp.extend_from_slice(&NBSTAT_QUESTION_CLASS_IN.to_be_bytes());
    resp.extend_from_slice(&0u32.to_be_bytes()); // TTL
    let rdata_len: u16 = 1 + 3 * NBSTAT_NODE_ENTRY_LEN as u16;
    resp.extend_from_slice(&rdata_len.to_be_bytes());
    resp.push(3); // NUM_NAMES = 3
                  // Entry 1: WORKGROUP <00> GROUP
    resp.extend_from_slice(b"WORKGROUP      ");
    resp.push(0x00);
    resp.extend_from_slice(&(NBSTAT_NAME_FLAG_GROUP | NBSTAT_NAME_FLAG_ACTIVE).to_be_bytes());
    // Entry 2: IS~WINBOX <00> UNIQUE (pseudo-name, skipped)
    resp.extend_from_slice(b"IS~WINBOX      ");
    resp.push(0x00);
    resp.extend_from_slice(&NBSTAT_NAME_FLAG_ACTIVE.to_be_bytes());
    // Entry 3: KDS-DISPLAY-03 <00> UNIQUE
    resp.extend_from_slice(b"KDS-DISPLAY-03 ");
    resp.push(0x00);
    resp.extend_from_slice(&NBSTAT_NAME_FLAG_ACTIVE.to_be_bytes());

    let parsed = parse_nbstat_response(&resp).ok_or("expected valid NBSTAT response")?;
    assert_eq!(parsed.transaction_id, 0x1a2b);
    assert_eq!(parsed.names.len(), 3);
    assert_eq!(
        choose_netbios_name(&parsed.names).as_deref(),
        Some("KDS-DISPLAY-03")
    );
    // Hostile truncated packet never panics.
    assert!(parse_nbstat_response(&[0x00, 0x01]).is_none());
    Ok(())
}

#[tokio::test]
async fn reverse_dns_resolver_queries_fake_ptr_server_and_enforces_budget() -> TestResult {
    let dns_sock = UdpSocket::bind("127.0.0.1:0").await?;
    let dns_addr = dns_sock.local_addr()?;
    let (stop_tx, mut stop_rx) = tokio::sync::oneshot::channel::<()>();
    let dns_task = tokio::spawn(async move {
        let mut buf = [0u8; 1024];
        loop {
            tokio::select! {
                _ = &mut stop_rx => break,
                recv = dns_sock.recv_from(&mut buf) => {
                    let Ok((len, peer)) = recv else { break };
                    if len < 12 { continue; }
                    let mut reply = Vec::new();
                    reply.extend_from_slice(&buf[0..2]); // txid
                    reply.extend_from_slice(&0x8180u16.to_be_bytes()); // standard response NOERROR
                    reply.extend_from_slice(&1u16.to_be_bytes()); // QDCOUNT=1
                    reply.extend_from_slice(&1u16.to_be_bytes()); // ANCOUNT=1
                    reply.extend_from_slice(&0u16.to_be_bytes());
                    reply.extend_from_slice(&0u16.to_be_bytes());
                    // Echo question section
                    reply.extend_from_slice(&buf[12..len]);
                    // Answer: pointer to question, PTR IN, TTL 60, rdata "edge-gw.corp.local."
                    reply.extend_from_slice(&[0xc0, 0x0c]);
                    reply.extend_from_slice(&DNS_PTR_TYPE.to_be_bytes());
                    reply.extend_from_slice(&1u16.to_be_bytes());
                    reply.extend_from_slice(&60u32.to_be_bytes());
                    let mut rdata = Vec::new();
                    for label in ["edge-gw", "corp", "local"] {
                        rdata.push(label.len() as u8);
                        rdata.extend_from_slice(label.as_bytes());
                    }
                    rdata.push(0);
                    reply.extend_from_slice(&(rdata.len() as u16).to_be_bytes());
                    reply.extend_from_slice(&rdata);
                    let _ = dns_sock.send_to(&reply, peer).await;
                }
            }
        }
    });

    let mut hosts = vec![DiscoveredHost::ping_only("10.20.30.40".to_string())];
    let outcome = attach_reverse_dns_hostnames(
        &mut hosts,
        &ReverseDnsConfig {
            servers_override: Some(vec![dns_addr]),
            hosts_file_override: Some(std::path::PathBuf::from("/nonexistent-hosts-file")),
            timeout_ms: 1_000,
            ..ReverseDnsConfig::default()
        },
    )
    .await;
    assert_eq!(outcome.resolved_count, 1);
    assert!(outcome.is_reverse_dns_available);
    assert_eq!(hosts[0].dns_hostname.as_deref(), Some("edge-gw.corp.local"));
    assert_eq!(hosts[0].dns_hostname_status, None);

    let _ = stop_tx.send(());
    let _ = dns_task.await;
    Ok(())
}

#[tokio::test]
async fn netbios_resolver_queries_fake_udp_nbstat_server_and_respects_policy() -> TestResult {
    let nb_sock = UdpSocket::bind("127.0.0.1:0").await?;
    let nb_port = nb_sock.local_addr()?.port();
    let (stop_tx, mut stop_rx) = tokio::sync::oneshot::channel::<()>();
    let nb_task = tokio::spawn(async move {
        let mut buf = [0u8; 512];
        loop {
            tokio::select! {
                _ = &mut stop_rx => break,
                recv = nb_sock.recv_from(&mut buf) => {
                    let Ok((len, peer)) = recv else { break };
                    if len < 2 { continue; }
                    let mut resp = Vec::new();
                    resp.extend_from_slice(&buf[0..2]); // echo txid
                    resp.extend_from_slice(&0x8400u16.to_be_bytes());
                    resp.extend_from_slice(&0u16.to_be_bytes());
                    resp.extend_from_slice(&1u16.to_be_bytes());
                    resp.extend_from_slice(&0u16.to_be_bytes());
                    resp.extend_from_slice(&0u16.to_be_bytes());
                    resp.extend_from_slice(&[0xc0, 0x0c]);
                    resp.extend_from_slice(&NBSTAT_QUESTION_TYPE.to_be_bytes());
                    resp.extend_from_slice(&NBSTAT_QUESTION_CLASS_IN.to_be_bytes());
                    resp.extend_from_slice(&0u32.to_be_bytes());
                    let rdata_len: u16 = 1 + NBSTAT_NODE_ENTRY_LEN as u16;
                    resp.extend_from_slice(&rdata_len.to_be_bytes());
                    resp.push(1);
                    resp.extend_from_slice(b"WIN-POS-TERM01 ");
                    resp.push(0x00);
                    resp.extend_from_slice(&NBSTAT_NAME_FLAG_ACTIVE.to_be_bytes());
                    let _ = nb_sock.send_to(&resp, peer).await;
                }
            }
        }
    });

    let mut hosts = vec![
        DiscoveredHost::ping_only("127.0.0.1".to_string()),
        DiscoveredHost::ping_only("8.8.8.8".to_string()),
    ];
    let outcome = attach_netbios_names(
        &mut hosts,
        &NetbiosConfig {
            port: nb_port,
            per_host_timeout_ms: 400,
            send_interval_ms: 1,
            retry_passes: 0,
            allow_loopback_for_tests: true,
            ..NetbiosConfig::default()
        },
    )
    .await;
    assert_eq!(outcome.resolved_count, 1);
    assert_eq!(hosts[0].netbios_name.as_deref(), Some("WIN-POS-TERM01"));
    assert_eq!(hosts[0].netbios_name_status, None);
    // Public IP is refused by address policy and stamped skipped-ineligible-address!
    assert_eq!(hosts[1].netbios_name, None);
    assert_eq!(
        hosts[1].netbios_name_status.as_deref(),
        Some("skipped-ineligible-address")
    );

    let _ = stop_tx.send(());
    let _ = nb_task.await;
    Ok(())
}

#[tokio::test]
async fn full_discovery_scan_multi_credential_snmp_progress_and_global_probe_netbios_skip(
) -> TestResult {
    // Fake SNMP agent that only accepts the SECOND credential ("corp-ro").
    let snmp_sock = UdpSocket::bind("127.0.0.1:0").await?;
    let snmp_port = snmp_sock.local_addr()?.port();
    let (stop_tx, mut stop_rx) = tokio::sync::oneshot::channel::<()>();
    let snmp_task = tokio::spawn(async move {
        let mut buf = [0u8; 4096];
        loop {
            tokio::select! {
                _ = &mut stop_rx => break,
                recv = snmp_sock.recv_from(&mut buf) => {
                    let Ok((len, peer)) = recv else { break };
                    let Ok(req) = decode_snmp_message(&buf[..len]) else { continue };
                    if req.community.as_deref() != Some("corp-ro") {
                        continue;
                    }
                    let vbs = vec![
                        SnmpVarbind {
                            oid: "1.3.6.1.2.1.1.1.0".to_string(),
                            value: SnmpValue::OctetString(b"Arista EOS 4.31".to_vec()),
                        },
                        SnmpVarbind {
                            oid: "1.3.6.1.2.1.1.2.0".to_string(),
                            value: SnmpValue::ObjectIdentifier("1.3.6.1.4.1.30065.1.3011".to_string()),
                        },
                        SnmpVarbind {
                            oid: "1.3.6.1.2.1.1.5.0".to_string(),
                            value: SnmpValue::OctetString(b"leaf-sw-01".to_vec()),
                        },
                    ];
                    if let Ok(pkt) = encode_snmp_v1_v2c_message(
                        req.version,
                        "corp-ro",
                        PDU_GET_RESPONSE,
                        req.request_id,
                        0,
                        0,
                        &vbs,
                    ) {
                        let _ = snmp_sock.send_to(&pkt, peer).await;
                    }
                }
            }
        }
    });

    let uploads: Arc<Mutex<Vec<Value>>> = Arc::default();
    let uploads_c = Arc::clone(&uploads);
    let app = Router::new().route(
        "/probe-ingest/probe/discovery-scan/result",
        post(move |Json(body): Json<Value>| {
            let uploads = Arc::clone(&uploads_c);
            async move {
                uploads.lock().push(body);
                Json(json!({ "ok": true }))
            }
        }),
    );
    let cp_addr = serve(app).await?;
    let cp_url = format!("http://{cp_addr}");
    let env = EnvSource::from_pairs([
        ("ONEUPTIME_URL", cp_url.as_str()),
        ("PROBE_ID", "probe-disc-e2e"),
        ("PROBE_KEY", "a-strong-random-key-for-discovery-e2e"),
    ]);
    let cfg = ProbeConfig::from_env(&env, None)?;
    let client = probe_client(&format!("http://{cp_addr}"))?;

    let scan = json!({
        "id": "scan-multi-1",
        "cidr": "127.0.0.1/32",
        "isSnmpEnabled": true,
        "snmpConfigs": [
            {
                "id": "cred-wrong",
                "name": "Wrong community",
                "snmpVersion": "2c",
                "snmpCommunityString": "wrong",
                "snmpPort": snmp_port
            },
            {
                "id": "cred-corp",
                "name": "Corp switches",
                "snmpVersion": "2c",
                "snmpCommunityString": "corp-ro",
                "snmpPort": snmp_port
            }
        ]
    });

    execute_and_report_discovery_scan(
        &cfg,
        &client,
        "scan-multi-1",
        &scan,
        &DiscoveryRunOverrides {
            rdns_config: Some(ReverseDnsConfig {
                servers_override: Some(Vec::new()),
                hosts_file_override: Some(std::path::PathBuf::from("/nonexistent-hosts")),
                ..ReverseDnsConfig::default()
            }),
            force_ping_unavailable: true,
            snmp_timeout_ms: Some(250),
            progress_interval_override: Some(Duration::ZERO),
            ssrf_policy: Some(crate::test_support::loopback_ssrf_policy()),
            ..DiscoveryRunOverrides::default()
        },
    )
    .await;

    let posted = uploads.lock().clone();
    assert!(
        posted.len() >= 2,
        "expected at least one partial progress upload plus final upload, got: {posted:?}"
    );
    assert_eq!(posted[0]["isPartial"], true);
    assert_eq!(posted[0]["scanId"], "scan-multi-1");
    let final_msg = posted.last().ok_or("expected final upload")?;
    assert!(final_msg.get("isPartial").is_none());
    assert_eq!(final_msg["success"], true);
    assert_eq!(final_msg["scannedHostCount"], 1);
    let devices = final_msg["discoveredDevices"]
        .as_array()
        .ok_or("expected discoveredDevices array")?;
    assert_eq!(devices.len(), 1);
    assert_eq!(devices[0]["ipAddress"], "127.0.0.1");
    assert_eq!(devices[0]["snmpReachable"], true);
    assert_eq!(devices[0]["snmpConfigId"], "cred-corp");
    assert_eq!(devices[0]["sysName"], "leaf-sw-01");
    let status_msg = final_msg["statusMessage"].as_str().unwrap_or_default();
    assert!(status_msg.contains("Corp switches on 1"));
    assert!(status_msg.contains("No host answered: Wrong community"));

    // Verify global probe refuses NetBIOS and records skipped-global-probe!
    let mut hosts_gp = vec![DiscoveredHost::ping_only("10.0.0.5".to_string())];
    assert_eq!(stamp_netbios_skipped_global_probe(&mut hosts_gp), 1);
    assert_eq!(
        hosts_gp[0].netbios_name_status.as_deref(),
        Some("skipped-global-probe")
    );

    let _ = stop_tx.send(());
    let _ = snmp_task.await;
    Ok(())
}

#[tokio::test]
async fn discovery_validates_v3_credentials_orders_adaptively_and_handles_icmp_only_and_fping(
) -> TestResult {
    // 1. Unrecognized SNMPv3 security level fails upfront before sweeping.
    let bad_scan = json!({
        "id": "scan-bad-v3",
        "cidr": "10.0.0.1/32",
        "snmpConfigs": [{
            "id": "c1",
            "snmpVersion": "3",
            "snmpV3Username": "netops",
            "snmpV3SecurityLevel": "bogus"
        }]
    });
    assert!(resolve_snmp_configs(&bad_scan, "bad").is_err());

    // 2. Adaptive ordering prioritizes configs with more hits, breaking ties by declared order.
    let multi_scan = json!({
        "snmpConfigs": [
            { "id": "a", "name": "A", "snmpVersion": "2c", "snmpCommunityString": "a" },
            { "id": "b", "name": "B", "snmpVersion": "2c", "snmpCommunityString": "b" },
            { "id": "c", "name": "C", "snmpVersion": "3", "snmpV3Username": "u", "snmpV3SecurityLevel": "authPriv", "snmpV3AuthProtocol": "sha256", "snmpV3AuthKey": "authpass123", "snmpV3PrivProtocol": "aes256", "snmpV3PrivKey": "privpass123" }
        ]
    });
    let cfgs = resolve_snmp_configs(&multi_scan, "multi")?;
    assert_eq!(cfgs.len(), 3);
    assert!(cfgs[2].v3_auth.is_some());
    let mut hits = HashMap::new();
    hits.insert("b".to_string(), 5);
    hits.insert("c".to_string(), 5);
    let ordered = order_configs_by_success(&cfgs, &hits);
    let ids: Vec<&str> = ordered.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(ids, vec!["b", "c", "a"]);

    // 3. Missing fping binary returns Ok(None) so caller falls back cleanly to per-host ping.
    let missing = probe_hosts_fping(
        &["127.0.0.1".to_string()],
        10,
        "/definitely-missing-fping-bin",
    )
    .await?;
    assert!(missing.is_none());

    // 4. ICMP-only scan with unavailable ping fails cleanly and omits discoveredDevices on failure report.
    let uploads: Arc<Mutex<Vec<Value>>> = Arc::default();
    let uploads_c = Arc::clone(&uploads);
    let app = Router::new().route(
        "/probe-ingest/probe/discovery-scan/result",
        post(move |Json(body): Json<Value>| {
            let uploads = Arc::clone(&uploads_c);
            async move {
                uploads.lock().push(body);
                Json(json!({ "ok": true }))
            }
        }),
    );
    let cp_addr = serve(app).await?;
    let cp_url = format!("http://{cp_addr}");
    let env = EnvSource::from_pairs([
        ("ONEUPTIME_URL", cp_url.as_str()),
        ("PROBE_ID", "probe-icmp-only"),
        ("PROBE_KEY", "a-strong-random-key-for-icmp-only"),
    ]);
    let cfg = ProbeConfig::from_env(&env, None)?;
    let client = probe_client(&cp_url)?;
    let icmp_scan = json!({
        "id": "scan-icmp-fail",
        "cidr": "10.0.0.1/32",
        "isSnmpEnabled": false
    });
    execute_and_report_discovery_scan(
        &cfg,
        &client,
        "scan-icmp-fail",
        &icmp_scan,
        &DiscoveryRunOverrides {
            force_ping_unavailable: true,
            ssrf_policy: Some(crate::test_support::loopback_ssrf_policy()),
            ..DiscoveryRunOverrides::default()
        },
    )
    .await;
    let posted = uploads.lock().clone();
    let fail_msg = posted.last().ok_or("expected failure report")?;
    assert_eq!(fail_msg["success"], false);
    assert!(fail_msg.get("discoveredDevices").is_none());
    assert!(fail_msg["statusMessage"]
        .as_str()
        .unwrap_or_default()
        .contains("ICMP only"));
    Ok(())
}

#[tokio::test]
async fn global_probe_discovery_scan_refuses_private_loopback_imds_and_ipv6_ranges_without_probing(
) -> TestResult {
    // Sentinel script that fails the test by touching a marker file if fping is ever invoked.
    let dir = tempfile::tempdir()?;
    let fping_marker = dir.path().join("fping-invoked");
    let fake_fping = dir.path().join("fake-fping.sh");
    std::fs::write(
        &fake_fping,
        format!(
            "#!/bin/sh\ntouch '{}'\ncat >/dev/null\necho 93.184.216.34\n",
            fping_marker.display()
        ),
    )?;
    std::fs::set_permissions(&fake_fping, std::fs::Permissions::from_mode(0o755))?;

    // Sentinel hosts file and UDP DNS/SNMP listeners to prove no PTR, /etc/hosts, or SNMP traffic occurs.
    let fake_hosts = dir.path().join("hosts");
    std::fs::write(&fake_hosts, "93.184.216.34 secret-internal-name.corp\n")?;
    let udp_hits = Arc::new(AtomicUsize::new(0));
    let udp_sock = UdpSocket::bind("127.0.0.1:0").await?;
    let udp_port = udp_sock.local_addr()?.port();
    let udp_hits_bg = Arc::clone(&udp_hits);
    let udp_task = tokio::spawn(async move {
        let mut buf = [0u8; 2048];
        while udp_sock.recv_from(&mut buf).await.is_ok() {
            udp_hits_bg.fetch_add(1, Ordering::SeqCst);
        }
    });

    let uploads: Arc<Mutex<Vec<Value>>> = Arc::default();
    let uploads_c = Arc::clone(&uploads);
    let app = Router::new().route(
        "/probe-ingest/probe/discovery-scan/result",
        post(move |Json(body): Json<Value>| {
            let uploads = Arc::clone(&uploads_c);
            async move {
                uploads.lock().push(body);
                Json(json!({ "ok": true }))
            }
        }),
    );
    let cp_url = format!("http://{}", serve(app).await?);

    // 1. Self-hosted global probe with default `allow_private_network_monitors = false`.
    let env_global = EnvSource::from_pairs([
        ("ONEUPTIME_URL", cp_url.as_str()),
        ("PROBE_ID", "probe-global-ssrf"),
        ("PROBE_KEY", "a-strong-random-key-for-global-ssrf"),
        ("REGISTER_PROBE_KEY", "a-strong-register-key-global-ssrf"),
    ]);
    let cfg_global = ProbeConfig::from_env(&env_global, None)?;
    assert!(cfg_global.is_global_probe());
    assert!(!cfg_global.allow_private_network_monitors);
    let client = probe_client(&cp_url)?;

    for blocked_cidr in [
        "10.0.0.0/30",
        "172.16.0.1/32",
        "192.168.1.0/30",
        "127.0.0.1/32",
        "169.254.169.254/32",
        "100.64.0.1/32",
        "100.100.100.200/32",
        "168.63.129.16/32",
        "0.0.0.0/32",
        "fc00::/120",
        "::1/128",
        "fe80::1/128",
        "::ffff:127.0.0.1/128",
        "::ffff:169.254.169.254/128",
    ] {
        uploads.lock().clear();
        execute_and_report_discovery_scan(
            &cfg_global,
            &client,
            "scan-ssrf",
            &json!({
                "id": "scan-ssrf",
                "cidr": blocked_cidr,
                "isSnmpEnabled": true,
                "snmpConfigs": [{
                    "id": "c1",
                    "name": "c1",
                    "snmpVersion": "2c",
                    "snmpCommunityString": "public",
                    "snmpPort": udp_port
                }]
            }),
            &DiscoveryRunOverrides {
                fping_bin: Some(fake_fping.to_string_lossy().into_owned()),
                rdns_config: Some(ReverseDnsConfig {
                    servers_override: Some(vec![SocketAddr::new(
                        IpAddr::V4(Ipv4Addr::LOCALHOST),
                        udp_port,
                    )]),
                    hosts_file_override: Some(fake_hosts.clone()),
                    ..ReverseDnsConfig::default()
                }),
                snmp_timeout_ms: Some(150),
                ..DiscoveryRunOverrides::default()
            },
        )
        .await;
        let posted = uploads.lock().clone();
        let report = posted.last().ok_or("expected refusal report")?;
        assert_eq!(
            report["success"], false,
            "global probe must refuse discovery target {blocked_cidr}: {report}"
        );
        assert!(
            report["statusMessage"]
                .as_str()
                .unwrap_or_default()
                .contains("not allowed"),
            "expected SSRF refusal message for {blocked_cidr}, got {report}"
        );
    }
    assert!(
        !fping_marker.exists(),
        "fping must never be invoked for refused CIDRs"
    );
    assert_eq!(
        udp_hits.load(Ordering::SeqCst),
        0,
        "SNMP and PTR packets must never be sent for refused CIDRs"
    );

    // 2. When a non-multi-tenant global probe sweeps a PUBLIC address with allow_private_networks=false,
    //    it must still skip /etc/hosts and PTR lookups so internal names are never leaked.
    uploads.lock().clear();
    execute_and_report_discovery_scan(
        &cfg_global,
        &client,
        "scan-public-no-rdns",
        &json!({
            "id": "scan-public-no-rdns",
            "cidr": "93.184.216.34/32",
            "isSnmpEnabled": false,
            "isNetbiosLookupEnabled": true
        }),
        &DiscoveryRunOverrides {
            fping_bin: Some(fake_fping.to_string_lossy().into_owned()),
            rdns_config: Some(ReverseDnsConfig {
                servers_override: Some(vec![SocketAddr::new(
                    IpAddr::V4(Ipv4Addr::LOCALHOST),
                    udp_port,
                )]),
                hosts_file_override: Some(fake_hosts.clone()),
                ..ReverseDnsConfig::default()
            }),
            ..DiscoveryRunOverrides::default()
        },
    )
    .await;
    let posted = uploads.lock().clone();
    let pub_report = posted.last().ok_or("expected public report")?;
    assert_eq!(pub_report["success"], true);
    let dev = &pub_report["discoveredDevices"][0];
    assert_eq!(dev["ipAddress"], "93.184.216.34");
    assert!(
        dev.get("dnsHostname").is_none() || dev["dnsHostname"].is_null(),
        "global probe must not leak /etc/hosts or PTR hostnames when allow_private_networks=false: {dev}"
    );
    assert_eq!(
        udp_hits.load(Ordering::SeqCst),
        0,
        "PTR DNS queries must be skipped when allow_private_networks=false"
    );

    // 3. Multi-tenant global probe (`BILLING_ENABLED=true` + `REGISTER_PROBE_KEY`) refuses
    //    even public targets in `execute_and_report_discovery_scan` (defense-in-depth).
    let env_mt = EnvSource::from_pairs([
        ("ONEUPTIME_URL", cp_url.as_str()),
        ("PROBE_ID", "probe-mt-global"),
        ("PROBE_KEY", "a-strong-random-key-for-mt-global"),
        ("REGISTER_PROBE_KEY", "a-strong-register-key-mt-global"),
        ("BILLING_ENABLED", "true"),
    ]);
    let cfg_mt = ProbeConfig::from_env(&env_mt, None)?;
    uploads.lock().clear();
    execute_and_report_discovery_scan(
        &cfg_mt,
        &client,
        "scan-mt-refused",
        &json!({ "id": "scan-mt-refused", "cidr": "93.184.216.34/32", "isSnmpEnabled": false }),
        &DiscoveryRunOverrides::default(),
    )
    .await;
    let mt_posted = uploads.lock().clone();
    let mt_report = mt_posted.last().ok_or("expected multi-tenant refusal")?;
    assert_eq!(mt_report["success"], false);
    assert!(mt_report["statusMessage"]
        .as_str()
        .unwrap_or_default()
        .contains("not allowed on multi-tenant global probes"));

    udp_task.abort();
    Ok(())
}
