use super::coverage_tests::{build_dns_ptr_reply, build_nbstat_reply};
use super::resolvers::*;
use super::scanner::*;
use super::*;
use crate::monitors::snmp::{
    decode_snmp_message, encode_snmp_v1_v2c_message, SnmpValue, SnmpVarbind, PDU_GET_RESPONSE,
};
use crate::test_support::{
    dns_name, dns_question, dns_reply, own_address, probe_client, serve, write_script, FakeDns,
};
use axum::{routing::post, Json, Router};
use ou_config::EnvSource;
use std::collections::HashSet;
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
async fn a_few_addresses_are_named_by_the_hosts_file_and_the_first_server_that_answers(
) -> TestResult {
    let broken = FakeDns::start(|query| Some(dns_reply(query, 2, &[]))).await?;
    let dns = FakeDns::start(|query| {
        let name = match dns_question(query).as_str() {
            "9.0.0.10.in-addr.arpa" => "core.example.net",
            "9.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.8.b.d.0.1.0.0.2.ip6.arpa" => {
                "core6.example.net"
            }
            "8.0.0.10.in-addr.arpa" => return None,
            _ => return Some(dns_reply(query, 3, &[])),
        };
        let answer = (None, DNS_PTR_TYPE, 300, dns_name(name));
        Some(dns_reply(query, 0, &[answer]))
    })
    .await?;
    let dir = tempfile::tempdir()?;
    let hosts_file = dir.path().join("hosts");
    std::fs::write(&hosts_file, "10.0.0.1 gateway.example.com\n")?;
    let resolv_conf = dir.path().join("resolv.conf");
    let servers = format!(
        "nameserver {}\nnameserver {}\n",
        broken.address, dns.address
    );
    std::fs::write(&resolv_conf, servers)?;

    // The server says nothing about 10.0.0.8, and that 10.0.0.7 has no name.
    let mut addresses: Vec<IpAddr> = vec!["2001:db8::9".parse()?];
    for host in [1, 7, 8, 9] {
        addresses.push(IpAddr::from([10, 0, 0, host]));
    }
    let within = Duration::from_secs(2);
    let names = names_of(addresses, &hosts_file, &resolv_conf, within).await;
    let mut names: Vec<String> = names
        .iter()
        .map(|(address, name)| format!("{address} {name}"))
        .collect();
    names.sort();
    assert_eq!(
        names,
        [
            "10.0.0.1 gateway.example.com",
            "10.0.0.9 core.example.net",
            "2001:db8::9 core6.example.net",
        ]
    );
    // The hosts file has the last word, and a server that has answered is the last one asked.
    let asked = |dns: &FakeDns| -> BTreeSet<String> {
        dns.queries()
            .iter()
            .map(|query| dns_question(query))
            .collect()
    };
    assert_eq!(asked(&broken).len(), 4);
    assert!(!asked(&broken).contains("1.0.0.10.in-addr.arpa"));
    assert_eq!(asked(&dns), asked(&broken));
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
async fn a_scan_that_the_probe_s_own_code_failed_in_is_reported_as_failed() -> TestResult {
    let uploads: Arc<Mutex<Vec<Value>>> = Arc::default();
    let told = Arc::clone(&uploads);
    let app = Router::new().route(
        "/probe-ingest/probe/discovery-scan/result",
        post(move |Json(body): Json<Value>| async move {
            told.lock().push(body);
            Json(json!({ "ok": true }))
        }),
    );
    let client = probe_client(&format!("http://{}", serve(app).await?))?;
    answer_for(&client, "scan-1", async {
        std::panic::resume_unwind(Box::new("index out of bounds"))
    })
    .await;
    // A scan that ends by itself has reported what it found.
    answer_for(&client, "scan-2", async {}).await;
    let uploads = uploads.lock();
    let told = uploads
        .iter()
        .map(|report| ["scanId", "success", "statusMessage"].map(|field| report[field].clone()));
    assert_eq!(
        told.collect::<Vec<_>>(),
        [[
            json!("scan-1"),
            json!(false),
            json!("The probe could not finish this scan. The probe's log says why."),
        ]]
    );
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

/// Collects what a probe reports of its scans, at the address this gives.
async fn collect_scan_results() -> std::io::Result<(String, Arc<Mutex<Vec<Value>>>)> {
    let results: Arc<Mutex<Vec<Value>>> = Arc::default();
    let collected = Arc::clone(&results);
    let app = Router::new().route(
        "/probe-ingest/probe/discovery-scan/result",
        post(move |Json(result): Json<Value>| async move {
            collected.lock().push(result);
            Json(json!({ "ok": true }))
        }),
    );
    Ok((format!("http://{}", serve(app).await?), results))
}

/// A probe started with `settings`, beside its name and key, and with the defaults for the rest.
fn probe_with(url: &str, settings: &[(&str, &str)]) -> Result<ProbeConfig, ou_config::ConfigError> {
    let mut env = vec![
        ("ONEUPTIME_URL", url),
        ("PROBE_ID", "probe-of-a-network"),
        ("PROBE_KEY", "a-strong-random-key-for-discovery"),
    ];
    env.extend_from_slice(settings);
    ProbeConfig::from_env(&EnvSource::from_pairs(env), None)
}

/// Issue #16960: the scan's own setting says which addresses are swept, not the probe's
/// `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS`, which is about HTTP checks and off by default.
#[tokio::test]
async fn a_scan_finds_and_names_the_machines_of_a_private_network_with_the_default_settings(
) -> TestResult {
    let own_ip = own_address();
    // A switch that gives a description over SNMP but no name.
    let snmp = UdpSocket::bind((own_ip, 0)).await?;
    let snmp_port = snmp.local_addr()?.port();
    tokio::spawn(async move {
        let mut buf = [0u8; 2048];
        while let Ok((n, client)) = snmp.recv_from(&mut buf).await {
            let Ok(request) = decode_snmp_message(&buf[..n]) else {
                continue;
            };
            let description = SnmpVarbind {
                oid: "1.3.6.1.2.1.1.1.0".to_string(),
                value: SnmpValue::OctetString(b"Core switch".to_vec()),
            };
            if let Ok(reply) = encode_snmp_v1_v2c_message(
                request.version,
                "public",
                PDU_GET_RESPONSE,
                request.request_id,
                0,
                0,
                &[description],
            ) {
                let _ = snmp.send_to(&reply, client).await;
            }
        }
    });
    // It answers a NetBIOS query, and the network's DNS server knows 10.20.30.2.
    let netbios = UdpSocket::bind((own_ip, 0)).await?;
    let netbios_port = netbios.local_addr()?.port();
    tokio::spawn(async move {
        let mut buf = [0u8; 512];
        while let Ok((_, client)) = netbios.recv_from(&mut buf).await {
            let id = u16::from_be_bytes([buf[0], buf[1]]);
            let names = [(
                "CORE-SWITCH",
                NBSTAT_WORKSTATION_SUFFIX,
                NBSTAT_NAME_FLAG_ACTIVE,
            )];
            let _ = netbios
                .send_to(&build_nbstat_reply(id, &names), client)
                .await;
        }
    });
    let dns = UdpSocket::bind("127.0.0.1:0").await?;
    let dns_server = dns.local_addr()?;
    tokio::spawn(async move {
        let mut buf = [0u8; 512];
        while let Ok((n, client)) = dns.recv_from(&mut buf).await {
            let is_known = buf[12..n].starts_with(b"\x012\x0230\x0220\x0210\x07in-addr");
            let reply = if is_known {
                build_dns_ptr_reply(&buf[..n], 0, Some("gateway.corp.local"))
            } else {
                build_dns_ptr_reply(&buf[..n], 3, None)
            };
            let _ = dns.send_to(&reply, client).await;
        }
    });
    let dir = tempfile::tempdir()?;
    let hosts_file = dir.path().join("hosts");
    std::fs::write(&hosts_file, "10.20.30.1 storage.corp\n")?;
    // Every address answers a ping.
    let fping = write_script(dir.path(), "fping", "cat")?;

    let (url, results) = collect_scan_results().await?;
    let client = probe_client(&url)?;
    let overrides = DiscoveryRunOverrides {
        fping_bin: Some(fping.to_string_lossy().into_owned()),
        rdns_config: Some(ReverseDnsConfig {
            servers_override: Some(vec![dns_server]),
            hosts_file_override: Some(hosts_file),
            ..ReverseDnsConfig::default()
        }),
        netbios_config: Some(NetbiosConfig {
            port: netbios_port,
            allow_loopback_for_tests: true,
            ..NetbiosConfig::default()
        }),
        snmp_timeout_ms: Some(2_000),
        ..DiscoveryRunOverrides::default()
    };
    let icmp_scan = json!({ "cidr": "10.20.30.0/30", "isSnmpEnabled": false });
    let snmp_scan = json!({
        "cidr": format!("{own_ip}/32"),
        "isSnmpEnabled": true,
        "isNetbiosLookupEnabled": true,
        "snmpConfigs": [{
            "id": "read-only",
            "name": "Read only",
            "snmpVersion": "2c",
            "snmpCommunityString": "public",
            "snmpPort": snmp_port
        }]
    });
    // A probe that comes with OneUptime registers itself, and sends no NetBIOS queries.
    let bundled = ("REGISTER_PROBE_KEY", "a-long-random-register-probe-key-123");
    for (settings, netbios_name) in [
        (&[bundled][..], (Value::Null, json!("skipped-global-probe"))),
        (&[], (json!("CORE-SWITCH"), Value::Null)),
    ] {
        let config = probe_with(&url, settings)?;
        assert!(!config.allow_private_network_monitors);

        execute_and_report_discovery_scan(&config, &client, "scan", &icmp_scan, &overrides).await;
        let result = results.lock().pop().ok_or("no result")?;
        assert_eq!(result["success"], true, "{result}");
        let found = &result["discoveredDevices"];
        assert_eq!(found[0]["ipAddress"], "10.20.30.1");
        assert_eq!(found[0]["dnsHostname"], "storage.corp");
        assert_eq!(found[1]["ipAddress"], "10.20.30.2");
        assert_eq!(found[1]["dnsHostname"], "gateway.corp.local");

        execute_and_report_discovery_scan(&config, &client, "scan", &snmp_scan, &overrides).await;
        let result = results.lock().pop().ok_or("no result")?;
        assert_eq!(result["success"], true, "{result}");
        let found = &result["discoveredDevices"][0];
        assert_eq!(found["ipAddress"], own_ip.to_string());
        assert_eq!(found["snmpReachable"], true, "{result}");
        assert_eq!(found["sysDescr"], "Core switch");
        assert_eq!(found["dnsHostnameStatus"], "no-record");
        let named = (
            found["netbiosName"].clone(),
            found["netbiosNameStatus"].clone(),
        );
        assert_eq!(named, netbios_name, "{result}");
    }
    Ok(())
}

/// Where a system keeps the answers from fping, it ends as if nobody were there.
#[tokio::test]
async fn a_scan_asks_with_ping_where_fping_hears_nobody() -> TestResult {
    let dir = tempfile::tempdir()?;
    let deaf = write_script(dir.path(), "deaf", "cat >/dev/null; exit 1")?;
    let deaf = deaf.to_string_lossy().into_owned();
    let hears = write_script(dir.path(), "hears", "grep -x 127.0.0.1")?;
    let hosts = ["10.20.30.1".to_string()];
    let nobody = probe_hosts_fping(&hosts, 1, &hears.to_string_lossy()).await;
    assert_eq!(nobody, Ok(Some(HashSet::new())));
    let unheard = probe_hosts_fping(&hosts, 1, &deaf).await.err();
    assert_eq!(
        unheard.as_deref(),
        Some("fping hears nobody, not even this probe itself, so its answers were not used.")
    );

    // This machine is there: ping finds it, or is said not to work here.
    let scan = SubnetScanParams {
        cidr: "127.0.0.1/32".into(),
        is_snmp_enabled: false,
        snmp_configs: Vec::new(),
        max_concurrency_override: 1,
        snmp_timeout_ms: 100,
        fping_bin: deaf,
        force_ping_unavailable_for_tests: false,
    };
    let sweep = sweep_subnet(&scan, Arc::default(), |_| {}).await;
    let found = sweep.map(|sweep| sweep.discovered_hosts.len());
    assert_ne!(found, Ok(0));
    Ok(())
}

/// The Helm chart's probes have no raw sockets, without which an older fping hears nobody (#16332).
#[tokio::test]
async fn a_probe_without_raw_sockets_asks_fping_about_itself_before_a_scan() -> TestResult {
    let dir = tempfile::tempdir()?;
    let asked = dir.path().join("asked");
    let write = |name: &str, answer: &str| -> std::io::Result<String> {
        let body = format!("tee -a '{}' | {answer}", asked.display());
        Ok(write_script(dir.path(), name, &body)?
            .to_string_lossy()
            .into_owned())
    };
    let deaf = write("deaf", "grep nobody")?;
    let hears = write("hears", "grep -x 127.0.0.1")?;
    let fails = write("fails", "grep nobody; exit 4")?;
    let missing = "/nonexistent/fping";
    let with = |cap_eff| {
        Some(ProcessPrivilegeInfo {
            effective_uid: 65532,
            cap_eff: Some(cap_eff),
            cap_bnd: Some(cap_eff),
            no_new_privs: true,
        })
    };
    let net_bind_service = with(1 << 10);
    let net_raw = with(1 << 13);
    let was_asked = || std::fs::read_to_string(&asked).unwrap_or_default();

    // It is not used where it does not even hear this machine. What else goes wrong with it, the
    // addresses of the scan show at once.
    for (fping, is_used) in [
        (&*deaf, false),
        (&hears, true),
        (&fails, true),
        (missing, true),
    ] {
        let answer = can_ping_with_fping(net_bind_service, fping).await;
        assert_eq!(answer, is_used, "{fping}");
    }
    assert_eq!(was_asked(), "127.0.0.1\n".repeat(3));

    // With raw sockets it hears them, and on a system that tells no rights it may.
    assert!(can_ping_with_fping(net_raw, &deaf).await);
    assert!(can_ping_with_fping(None, &deaf).await);
    assert_eq!(was_asked(), "127.0.0.1\n".repeat(3));

    // A scan by such a probe loses no time on addresses fping cannot hear.
    std::fs::remove_file(&asked)?;
    let scan = SubnetScanParams {
        cidr: "127.0.0.2/32".into(),
        is_snmp_enabled: false,
        snmp_configs: Vec::new(),
        max_concurrency_override: 1,
        snmp_timeout_ms: 100,
        fping_bin: deaf,
        force_ping_unavailable_for_tests: false,
    };
    let _ = sweep_subnet(&scan, Arc::default(), |_| {}).await;
    let has_raw_sockets =
        current_process_privileges().is_none_or(ProcessPrivilegeInfo::has_effective_net_raw);
    assert_eq!(was_asked().contains("127.0.0.2"), has_raw_sockets);
    Ok(())
}

/// Projects that do not trust each other share the network a probe OneUptime hosts is in.
#[tokio::test]
async fn a_hosted_probe_runs_no_discovery_scan() -> TestResult {
    let dir = tempfile::tempdir()?;
    let swept = dir.path().join("swept");
    let fping = write_script(
        dir.path(),
        "fping",
        &format!("tee -a '{}'", swept.display()),
    )?;
    let (url, results) = collect_scan_results().await?;
    let client = probe_client(&url)?;
    let hosted = [
        ("REGISTER_PROBE_KEY", "a-long-random-register-probe-key-123"),
        ("BILLING_ENABLED", "true"),
        ("PROBE_ALLOW_PRIVATE_NETWORK_MONITORS", "true"),
    ];
    let config = probe_with(&url, &hosted)?;
    for target in [
        "10.0.0.0/30",
        "169.254.169.254/32",
        "127.0.0.1/32",
        "93.184.216.34/32",
    ] {
        let overrides = DiscoveryRunOverrides {
            fping_bin: Some(fping.to_string_lossy().into_owned()),
            ..DiscoveryRunOverrides::default()
        };
        let scan = json!({ "cidr": target, "isSnmpEnabled": false });
        execute_and_report_discovery_scan(&config, &client, "scan", &scan, &overrides).await;
        let result = results.lock().pop().ok_or("no result")?;
        assert_eq!(result["success"], false, "{target}");
        assert_eq!(
            result["statusMessage"],
            "Network discovery scans are not allowed on multi-tenant global probes. Select a private probe deployed on the target network instead.",
            "{target}"
        );
    }
    assert!(!swept.exists());
    Ok(())
}

/// "localhost", "(none)" and a host's own address are answers of an SNMP agent that name nothing.
#[tokio::test]
async fn a_host_whose_system_name_says_nothing_is_asked_for_its_own_names() -> TestResult {
    let dns = FakeDns::start_replying(|query| {
        let is_known = query[12..].starts_with(b"\x013\x010\x010\x0210\x07in-addr");
        vec![if is_known {
            build_dns_ptr_reply(query, 0, Some("pc-3.example.com"))
        } else {
            build_dns_ptr_reply(query, 3, None)
        }]
    })
    .await?;
    let windows = UdpSocket::bind("127.0.0.1:0").await?;
    let port = windows.local_addr()?.port();
    tokio::spawn(async move {
        let mut buf = [0u8; 512];
        while let Ok((_, from)) = windows.recv_from(&mut buf).await {
            let id = u16::from_be_bytes([buf[0], buf[1]]);
            let (suffix, flags) = (NBSTAT_WORKSTATION_SUFFIX, NBSTAT_NAME_FLAG_ACTIVE);
            let reply = build_nbstat_reply(id, &[("LAB-PC-01", suffix, flags)]);
            let _ = windows.send_to(&reply, from).await;
        }
    });
    let answering = |address: &str, sys_name: &str| DiscoveredHost {
        sys_name: Some(sys_name.to_string()),
        snmp_reachable: true,
        ..DiscoveredHost::ping_only(address.to_string())
    };
    let mut hosts = [
        answering("10.0.0.2", "core-sw"),
        answering("10.0.0.3", "localhost"),
        answering("127.0.0.1", "127.0.0.1"),
        answering("203.0.113.4", "(none)"),
    ];
    let by_dns = ReverseDnsConfig {
        servers_override: Some(vec![dns.address]),
        hosts_file_override: Some(std::path::PathBuf::from("/nonexistent-hosts")),
        ..ReverseDnsConfig::default()
    };
    attach_reverse_dns_hostnames(&mut hosts, &by_dns).await;
    // One host may be asked: the one that has no name yet comes first.
    let by_netbios = NetbiosConfig {
        port,
        max_hosts: 1,
        allow_loopback_for_tests: true,
        ..NetbiosConfig::default()
    };
    let asked = attach_netbios_names(&mut hosts, &by_netbios).await;
    assert_eq!(asked.candidate_address_count, 3);

    let names = hosts.each_ref().map(|host| {
        [
            &host.dns_hostname,
            &host.dns_hostname_status,
            &host.netbios_name,
            &host.netbios_name_status,
        ]
        .map(Option::as_deref)
    });
    assert_eq!(
        names,
        [
            [None; 4],
            [
                Some("pc-3.example.com"),
                None,
                None,
                Some("skipped-host-cap")
            ],
            [None, Some("no-record"), Some("LAB-PC-01"), None],
            [
                None,
                Some("no-record"),
                None,
                Some("skipped-ineligible-address")
            ],
        ]
    );
    Ok(())
}

/// A scan sweeps IPv4 ranges only.
#[test]
fn an_ipv6_range_is_not_a_scan_target() {
    for target in [
        "fc00::/120",
        "::1/128",
        "fe80::1/128",
        "::ffff:169.254.169.254/128",
        "fd00::1",
    ] {
        assert!(parse_scan_target(target).is_err(), "{target}");
    }
}
