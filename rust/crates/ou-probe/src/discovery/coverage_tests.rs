use super::*;
use crate::client::ProbeApiClient;
use crate::config::ProbeConfig;
use crate::discovery::resolvers::{
    attach_netbios_names, count_unnamed_hosts_whose_rdns_failed, probe_hosts_fping,
    query_ptr_on_server, stamp_netbios_skipped_global_probe, NetbiosConfig, ReverseDnsConfig,
};
use crate::discovery::scanner::{execute_and_report_discovery_scan, DiscoveryRunOverrides};
use crate::monitors::snmp::{
    decode_snmp_message, encode_snmp_v1_v2c_message, SnmpValue, SnmpVarbind, PDU_GET_RESPONSE,
};
use ou_config::EnvSource;
use serde_json::json;
use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::os::unix::fs::PermissionsExt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::net::UdpSocket;

type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

pub(super) fn build_dns_ptr_reply(query: &[u8], rcode: u8, ptr_name: Option<&str>) -> Vec<u8> {
    if query.len() < 12 {
        return Vec::new();
    }
    let mut out = Vec::new();
    out.extend_from_slice(&query[0..2]); // txid
    out.push(0x81); // QR=1, RD=1
    out.push(0x80 | (rcode & 0x0f)); // RA=1, rcode
    out.extend_from_slice(&1u16.to_be_bytes()); // QDCOUNT
    let ancount: u16 = if rcode == 0 && ptr_name.is_some() {
        1
    } else {
        0
    };
    out.extend_from_slice(&ancount.to_be_bytes());
    out.extend_from_slice(&0u16.to_be_bytes()); // NSCOUNT
    out.extend_from_slice(&0u16.to_be_bytes()); // ARCOUNT

    // Copy question section
    let mut off = 12usize;
    while off < query.len() {
        let len = usize::from(query[off]);
        out.push(query[off]);
        off += 1;
        if len == 0 {
            break;
        }
        if off + len <= query.len() {
            out.extend_from_slice(&query[off..off + len]);
            off += len;
        }
    }
    if off + 4 <= query.len() {
        out.extend_from_slice(&query[off..off + 4]);
    }

    if let Some(name) = ptr_name.filter(|_| rcode == 0) {
        out.extend_from_slice(&[0xc0, 0x0c]); // pointer to question name
        out.extend_from_slice(&12u16.to_be_bytes()); // PTR
        out.extend_from_slice(&1u16.to_be_bytes()); // IN
        out.extend_from_slice(&60u32.to_be_bytes()); // TTL
        let mut rdata = Vec::new();
        for lbl in name.split('.') {
            if !lbl.is_empty() {
                rdata.push(lbl.len() as u8);
                rdata.extend_from_slice(lbl.as_bytes());
            }
        }
        rdata.push(0);
        out.extend_from_slice(&(rdata.len() as u16).to_be_bytes());
        out.extend_from_slice(&rdata);
    }
    out
}

pub(super) fn build_nbstat_reply(tx_id: u16, entries: &[(&str, u8, u16)]) -> Vec<u8> {
    let mut buf = Vec::new();
    buf.extend_from_slice(&tx_id.to_be_bytes());
    buf.extend_from_slice(&0x8400u16.to_be_bytes()); // Response, AA
    buf.extend_from_slice(&0u16.to_be_bytes()); // QDCOUNT
    buf.extend_from_slice(&1u16.to_be_bytes()); // ANCOUNT
    buf.extend_from_slice(&0u16.to_be_bytes());
    buf.extend_from_slice(&0u16.to_be_bytes());
    // Answer name: root 0x00
    buf.push(0x00);
    buf.extend_from_slice(&0x0021u16.to_be_bytes()); // NBSTAT
    buf.extend_from_slice(&0x0001u16.to_be_bytes()); // IN
    buf.extend_from_slice(&0u32.to_be_bytes()); // TTL
    let rdata_len = 1 + entries.len() * 18;
    buf.extend_from_slice(&(rdata_len as u16).to_be_bytes());
    buf.push(entries.len() as u8);
    for (name, suffix, flags) in entries {
        let mut raw = [b' '; 15];
        let b = name.as_bytes();
        let n = b.len().min(15);
        raw[..n].copy_from_slice(&b[..n]);
        buf.extend_from_slice(&raw);
        buf.push(*suffix);
        buf.extend_from_slice(&flags.to_be_bytes());
    }
    buf
}

// ---------------------------------------------------------------------------
// 1. Helpers, status/progress messages, fping edge cases, and hosts file
// ---------------------------------------------------------------------------

#[tokio::test]
async fn discovery_helpers_messages_and_fping_cover_all_branches() -> TestResult {
    assert_eq!(get_sweep_concurrency(100, 128, 50), 50);
    assert_eq!(
        get_sweep_concurrency(100, 128, 5_000),
        MAX_OVERRIDE_SWEEP_CONCURRENCY
    );
    assert_eq!(get_sweep_concurrency(4, 128, 0), 4);
    assert_eq!(get_sweep_concurrency(5000, 64, 0), 64);
    assert!(get_segment_size(64) >= MIN_SEGMENT_SIZE);
    assert_eq!(get_icmp_batch_interval_ms(128), 8);
    assert!(get_reverse_dns_total_budget_ms(100, 32, 2000) >= DEFAULT_REVERSE_DNS_TOTAL_BUDGET_MS);
    assert_eq!(
        to_reverse_lookup_name("10.1.2.3").as_deref(),
        Some("3.2.1.10.in-addr.arpa")
    );
    assert_eq!(to_reverse_lookup_name("not-ip"), None);
    assert!(get_netbios_total_budget_ms(50, 10, 1500, 1) >= DEFAULT_NETBIOS_TOTAL_BUDGET_MS);

    // hosts_file_names (valid file + missing file)
    let tmp_hosts = std::env::temp_dir().join(format!("ou_probe_hosts_{}.txt", std::process::id()));
    std::fs::write(
        &tmp_hosts,
        "# comment\n10.0.0.10 web-01.corp.local alias\n10.0.0.10 ignored-dup\nbadline\n10.0.0.11 12345\n",
    )?;
    let parsed_hosts = hosts_file_names(&tmp_hosts);
    assert_eq!(
        parsed_hosts
            .get(&IpAddr::V4(Ipv4Addr::new(10, 0, 0, 10)))
            .map(String::as_str),
        Some("web-01.corp.local")
    );
    assert!(hosts_file_names(Path::new("/nonexistent/ou_probe_hosts_missing")).is_empty());
    let _ = std::fs::remove_file(&tmp_hosts);

    // probe_hosts_fping: empty list + missing binary -> Ok(None)
    assert_eq!(
        probe_hosts_fping(&[], 10, "fping").await,
        Ok(Some(HashSet::new()))
    );
    assert_eq!(
        probe_hosts_fping(
            &["10.0.0.1".to_string()],
            10,
            "/nonexistent/fping_missing_bin"
        )
        .await,
        Ok(None)
    );

    // build_scan_progress_message (all phases + icmp-only + snmp with/without ping)
    for (phase, icmp_only, ping_cnt) in [
        ("icmp", true, Some(5)),
        ("snmp", false, Some(5)),
        ("snmp-fallback", false, None),
        ("other", false, None),
    ] {
        let msg = build_scan_progress_message(&SubnetScanProgress {
            swept_host_count: 10,
            phase,
            phase_completed_host_count: 5,
            phase_total_host_count: 10,
            total_host_count: 20,
            discovered_hosts: vec![],
            snmp_responder_count: 2,
            responded_to_ping_count: ping_cnt,
            is_icmp_only_sweep: icmp_only,
        });
        assert!(!msg.is_empty());
    }

    // build_scan_status_message: ICMP-only incomplete + 0 alive, AND full SNMP + fallback + multi-cred + rDNS + NetBIOS notes!
    let cfg_a = DiscoverySnmpConfig {
        id: "c1".into(),
        label: "SNMPv2c public".into(),
        version: SnmpVersion::V2c,
        community: "public".into(),
        port: 161,
        v3_auth: None,
    };
    let cfg_b = DiscoverySnmpConfig {
        id: "c2".into(),
        label: "SNMPv2c private".into(),
        version: SnmpVersion::V2c,
        community: "private".into(),
        port: 1161,
        v3_auth: None,
    };

    let icmp_incomplete = build_scan_status_message(
        &SubnetScanResult {
            discovered_hosts: vec![],
            scanned_host_count: 254,
            scanned_ports: vec![],
            responder_count_by_config_id: BTreeMap::new(),
            responded_to_ping_count: Some(0),
            snmp_error_host_count: 0,
            most_common_snmp_error: None,
            icmp_filtered_fallback_host_count: 0,
            is_icmp_only_sweep: true,
            is_icmp_sweep_incomplete: true,
            reverse_dns_outcome: Some(ReverseDnsOutcome {
                address_count: 5,
                is_reverse_dns_available: false,
                failure_reason: Some("SERVFAIL".into()),
                ..Default::default()
            }),
            netbios_outcome: None,
            is_netbios_lookup_skipped_on_global_probe: true,
        },
        &[],
    );
    assert!(icmp_incomplete.contains("stopped early"));
    assert!(icmp_incomplete.ends_with(
        "… Reverse DNS got no answers (SERVFAIL). NetBIOS skipped: this is a global probe."
    ));

    let global_nb = build_scan_status_message(
        &SubnetScanResult {
            discovered_hosts: vec![],
            scanned_host_count: 10,
            scanned_ports: vec![],
            responder_count_by_config_id: BTreeMap::new(),
            responded_to_ping_count: Some(5),
            snmp_error_host_count: 0,
            most_common_snmp_error: None,
            icmp_filtered_fallback_host_count: 0,
            is_icmp_only_sweep: true,
            is_icmp_sweep_incomplete: false,
            reverse_dns_outcome: None,
            netbios_outcome: None,
            is_netbios_lookup_skipped_on_global_probe: true,
        },
        &[],
    );
    assert!(global_nb.contains("global probe"));

    let mut host_snmp = DiscoveredHost::ping_only("10.0.0.1".into());
    host_snmp.snmp_reachable = true;
    let snmp_full_msg = build_scan_status_message(
        &SubnetScanResult {
            discovered_hosts: vec![host_snmp.clone()],
            scanned_host_count: 10,
            scanned_ports: vec![161, 1161],
            responder_count_by_config_id: BTreeMap::from([("c1".into(), 1)]),
            responded_to_ping_count: None,
            snmp_error_host_count: 2,
            most_common_snmp_error: Some("wrongDigest".into()),
            icmp_filtered_fallback_host_count: 0,
            is_icmp_only_sweep: false,
            is_icmp_sweep_incomplete: false,
            reverse_dns_outcome: Some(ReverseDnsOutcome {
                address_count: 3,
                named_address_count: 1,
                failed_address_count: 1,
                is_time_budget_exhausted: true,
                is_reverse_dns_available: true,
                ..Default::default()
            }),
            netbios_outcome: Some(NetbiosOutcome {
                is_host_cap_reached: true,
                candidate_address_count: 10,
                eligible_address_count: 10,
                max_hosts: 5,
                is_time_budget_exhausted: true,
                named_address_count: 2,
                ..Default::default()
            }),
            is_netbios_lookup_skipped_on_global_probe: false,
        },
        &[cfg_a.clone(), cfg_b.clone()],
    );
    assert!(snmp_full_msg.chars().count() <= MAX_STATUS_MESSAGE_LEN);
    assert!(snmp_full_msg.contains("wrongDigest"));
    assert!(snmp_full_msg.ends_with(
        "NetBIOS skipped 5 hosts over its 5-host cap. NetBIOS hit its time limit; 5 of 5 hosts not queried."
    ));

    let snmp_zero_msg = build_scan_status_message(
        &SubnetScanResult {
            discovered_hosts: vec![],
            scanned_host_count: 4,
            scanned_ports: vec![161, 1161],
            responder_count_by_config_id: BTreeMap::new(),
            responded_to_ping_count: Some(2),
            snmp_error_host_count: 0,
            most_common_snmp_error: None,
            icmp_filtered_fallback_host_count: 0,
            is_icmp_only_sweep: false,
            is_icmp_sweep_incomplete: false,
            reverse_dns_outcome: None,
            netbios_outcome: Some(NetbiosOutcome {
                candidate_address_count: 2,
                failure_reason: Some("EACCES".into()),
                ..Default::default()
            }),
            is_netbios_lookup_skipped_on_global_probe: false,
        },
        &[cfg_a, cfg_b],
    );
    assert!(snmp_zero_msg.contains("ports 161, 1161"));
    assert!(snmp_zero_msg.contains("EACCES"));

    // host_list_digest + global probe stamping + rDNS failed count + SNMPv3 config parsing errors
    assert_eq!(host_list_digest(&[host_snmp]).len(), 64);
    let mut unnamed = vec![DiscoveredHost::ping_only("10.0.0.9".into())];
    unnamed[0].dns_hostname_status = Some("timeout".into());
    assert_eq!(count_unnamed_hosts_whose_rdns_failed(&unnamed), 1);
    assert_eq!(stamp_netbios_skipped_global_probe(&mut unnamed), 1);
    assert_eq!(
        unnamed[0].netbios_name_status.as_deref(),
        Some("skipped-global-probe")
    );

    // SNMPv3 auth config builder errors
    assert!(build_discovery_v3_auth(
        &json!({"snmpV3Username": "u", "snmpV3SecurityLevel": "bad"}),
        "cfg"
    )
    .is_err());
    assert!(build_discovery_v3_auth(
        &json!({"snmpV3Username": "u", "snmpV3SecurityLevel": "authNoPriv"}),
        "cfg"
    )
    .is_err());
    assert!(build_discovery_v3_auth(
        &json!({"snmpV3Username": "u", "snmpV3SecurityLevel": "authPriv", "snmpV3AuthKey": "k"}),
        "cfg"
    )
    .is_err());
    assert!(build_discovery_v3_auth(&json!({"snmpV3Username": "u", "snmpV3SecurityLevel": "authPriv", "snmpV3AuthProtocol": "bad", "snmpV3AuthKey": "k", "snmpV3PrivKey": "p"}), "cfg").is_err());
    assert!(build_discovery_v3_auth(&json!({"snmpV3Username": "u", "snmpV3SecurityLevel": "authPriv", "snmpV3PrivProtocol": "bad", "snmpV3AuthKey": "k", "snmpV3PrivKey": "p"}), "cfg").is_err());
    assert!(build_discovery_v3_auth(&json!({"snmpV3Username": "u", "snmpV3SecurityLevel": "authPriv", "snmpV3AuthKey": "k", "snmpV3PrivKey": "p"}), "cfg").is_ok());

    // Name normalization edge cases
    assert!(normalize_reverse_dns_name("1.0.0.10.in-addr.arpa").is_none());
    assert!(normalize_reverse_dns_name("123.456").is_none());
    assert!(normalize_reverse_dns_name("-bad").is_none());
    assert!(normalize_netbios_name("__MSBROWSE__").is_none());
    assert!(normalize_netbios_name("12345").is_none());
    assert!(is_netbios_query_address_allowed("10.0.0.1"));
    assert!(is_netbios_query_address_allowed("172.20.0.1"));
    assert!(is_netbios_query_address_allowed("192.168.1.5"));
    assert!(is_netbios_query_address_allowed("100.64.1.1"));
    assert!(!is_netbios_query_address_allowed("8.8.8.8"));
    Ok(())
}

// ---------------------------------------------------------------------------
// 2. Live UDP Reverse DNS PTR + NetBIOS NBSTAT + SNMP Subnet Sweep
// ---------------------------------------------------------------------------

#[tokio::test]
async fn discovery_live_udp_ptr_netbios_and_snmp_sweep_cover_runtime_paths() -> TestResult {
    // 1. Live UDP Reverse DNS server (handles valid PTR, unusable PTR, NXDOMAIN, SERVFAIL, REFUSED)
    let dns1 = UdpSocket::bind("127.0.0.1:0").await?;
    let dns1_addr = dns1.local_addr()?;
    let dns2 = UdpSocket::bind("127.0.0.1:0").await?;
    let dns2_addr = dns2.local_addr()?;
    let stop = Arc::new(AtomicBool::new(false));
    let st1 = Arc::clone(&stop);
    let st2 = Arc::clone(&stop);

    let d1_task = tokio::spawn(async move {
        let mut buf = [0u8; 512];
        while !st1.load(Ordering::SeqCst) {
            let Ok(Ok((n, peer))) =
                tokio::time::timeout(Duration::from_millis(50), dns1.recv_from(&mut buf)).await
            else {
                continue;
            };
            let raw = String::from_utf8_lossy(&buf[12..n]);
            let reply = if raw.starts_with("\x0210") {
                build_dns_ptr_reply(&buf[..n], 0, Some("srv-10.lab.local"))
            } else if raw.starts_with("\x0211") {
                build_dns_ptr_reply(&buf[..n], 0, Some("123.456")) // unusable name
            } else if raw.starts_with("\x0212") {
                build_dns_ptr_reply(&buf[..n], 3, None) // NXDOMAIN
            } else if raw.starts_with("\x0213") {
                build_dns_ptr_reply(&buf[..n], 2, None) // SERVFAIL -> retries on dns2!
            } else {
                build_dns_ptr_reply(&buf[..n], 5, None) // REFUSED
            };
            let _ = dns1.send_to(&reply, peer).await;
        }
    });
    let d2_task = tokio::spawn(async move {
        let mut buf = [0u8; 512];
        while !st2.load(Ordering::SeqCst) {
            let Ok(Ok((n, peer))) =
                tokio::time::timeout(Duration::from_millis(50), dns2.recv_from(&mut buf)).await
            else {
                continue;
            };
            let raw = String::from_utf8_lossy(&buf[12..n]);
            let reply = if raw.starts_with("\x0213") {
                build_dns_ptr_reply(&buf[..n], 0, Some("retry-ok.lab.local"))
            } else {
                build_dns_ptr_reply(&buf[..n], 5, None)
            };
            let _ = dns2.send_to(&reply, peer).await;
        }
    });

    let mut hosts = vec![
        DiscoveredHost::ping_only("10.0.0.10".into()),
        DiscoveredHost::ping_only("10.0.0.11".into()),
        DiscoveredHost::ping_only("10.0.0.12".into()),
        DiscoveredHost::ping_only("10.0.0.13".into()),
        DiscoveredHost::ping_only("10.0.0.14".into()),
    ];
    let rdns_out = attach_reverse_dns_hostnames(
        &mut hosts,
        &ReverseDnsConfig {
            servers_override: Some(vec![dns1_addr, dns2_addr]),
            hosts_file_override: Some(Path::new("/nonexistent/hosts").to_path_buf()),
            timeout_ms: 500,
            retry_timeout_ms: 500,
            total_budget_override_ms: Some(5_000),
            ..ReverseDnsConfig::default()
        },
    )
    .await;
    assert_eq!(rdns_out.named_address_count, 2);
    assert_eq!(hosts[0].dns_hostname.as_deref(), Some("srv-10.lab.local"));
    assert_eq!(
        hosts[1].dns_hostname_status.as_deref(),
        Some("unusable-name")
    );
    assert_eq!(hosts[2].dns_hostname_status.as_deref(), Some("no-record"));
    assert_eq!(hosts[3].dns_hostname.as_deref(), Some("retry-ok.lab.local"));
    assert_eq!(hosts[4].dns_hostname_status.as_deref(), Some("refused"));

    // Empty hosts list shortcut
    let empty_rdns = attach_reverse_dns_hostnames(&mut [], &ReverseDnsConfig::default()).await;
    assert!(empty_rdns.is_reverse_dns_available);

    // 2. Live UDP NetBIOS NBSTAT responder on 127.0.0.1
    let nb_sock = UdpSocket::bind("127.0.0.1:0").await?;
    let nb_port = nb_sock.local_addr()?.port();
    let st3 = Arc::clone(&stop);
    let nb_task = tokio::spawn(async move {
        let mut buf = [0u8; 512];
        while !st3.load(Ordering::SeqCst) {
            let Ok(Ok((n, peer))) =
                tokio::time::timeout(Duration::from_millis(50), nb_sock.recv_from(&mut buf)).await
            else {
                continue;
            };
            if n >= 2 {
                let tx_id = u16::from_be_bytes([buf[0], buf[1]]);
                let reply = build_nbstat_reply(
                    tx_id,
                    &[
                        ("WORKGROUP", 0x00, 0x8400), // group -> skipped
                        ("WIN-DC01", 0x20, 0x0400),  // file server
                        ("WIN-DC01", 0x00, 0x0400),  // workstation (preferred!)
                    ],
                );
                let _ = nb_sock.send_to(&reply, peer).await;
            }
        }
    });

    let mut nb_hosts = vec![
        DiscoveredHost::ping_only("127.0.0.1".into()),
        DiscoveredHost::ping_only("8.8.8.8".into()), // ineligible public IP!
    ];
    let nb_out = attach_netbios_names(
        &mut nb_hosts,
        &NetbiosConfig {
            port: nb_port,
            per_host_timeout_ms: 400,
            send_interval_ms: 5,
            max_hosts: 10,
            retry_passes: 0,
            total_budget_override_ms: Some(2_000),
            allow_loopback_for_tests: true,
        },
    )
    .await;
    assert_eq!(nb_out.resolved_count, 1);
    assert_eq!(nb_hosts[0].netbios_name.as_deref(), Some("WIN-DC01"));
    assert_eq!(
        nb_hosts[1].netbios_name_status.as_deref(),
        Some("skipped-ineligible-address")
    );

    // 3. Live UDP SNMP responder driving sweep_subnet on 127.0.0.1/32!
    let snmp_sock = UdpSocket::bind("127.0.0.1:0").await?;
    let snmp_port = snmp_sock.local_addr()?.port();
    let st4 = Arc::clone(&stop);
    let snmp_task = tokio::spawn(async move {
        let mut buf = [0u8; 2048];
        while !st4.load(Ordering::SeqCst) {
            let Ok(Ok((n, peer))) =
                tokio::time::timeout(Duration::from_millis(50), snmp_sock.recv_from(&mut buf))
                    .await
            else {
                continue;
            };
            let Ok(req) = decode_snmp_message(&buf[..n]) else {
                continue;
            };
            if req.community.as_deref() != Some("good-comm") {
                continue;
            }
            let vbs: Vec<SnmpVarbind> = req
                .varbinds
                .iter()
                .map(|v| {
                    let val = match v.oid.as_str() {
                        "1.3.6.1.2.1.1.1.0" => SnmpValue::OctetString(b"RouterOS".to_vec()),
                        "1.3.6.1.2.1.1.5.0" => SnmpValue::OctetString(b"core-rtr-1".to_vec()),
                        _ => SnmpValue::NoSuchObject,
                    };
                    SnmpVarbind {
                        oid: v.oid.clone(),
                        value: val,
                    }
                })
                .collect();
            if let Ok(reply) = encode_snmp_v1_v2c_message(
                req.version,
                req.community.as_deref().unwrap_or(""),
                PDU_GET_RESPONSE,
                req.request_id,
                0,
                0,
                &vbs,
            ) {
                let _ = snmp_sock.send_to(&reply, peer).await;
            }
        }
    });

    let progress_hits = Arc::new(AtomicBool::new(false));
    let ph_c = Arc::clone(&progress_hits);
    let sweep = sweep_subnet(
        &SubnetScanParams {
            cidr: "127.0.0.1/32".to_string(),
            is_snmp_enabled: true,
            snmp_configs: vec![
                DiscoverySnmpConfig {
                    id: "bad".into(),
                    label: "bad".into(),
                    version: SnmpVersion::V2c,
                    community: "wrong".into(),
                    port: snmp_port,
                    v3_auth: None,
                },
                DiscoverySnmpConfig {
                    id: "good".into(),
                    label: "good".into(),
                    version: SnmpVersion::V2c,
                    community: "good-comm".into(),
                    port: snmp_port,
                    v3_auth: None,
                },
            ],
            max_concurrency_override: 4,
            snmp_timeout_ms: 250,
            fping_bin: "/nonexistent/fping".to_string(),
            force_ping_unavailable_for_tests: true,
        },
        Arc::new(AtomicBool::new(false)),
        move |_| {
            ph_c.store(true, Ordering::SeqCst);
        },
    )
    .await?;
    assert_eq!(sweep.discovered_hosts.len(), 1);
    assert_eq!(
        sweep.discovered_hosts[0].sys_name.as_deref(),
        Some("core-rtr-1")
    );
    assert_eq!(sweep.responder_count_by_config_id.get("good"), Some(&1));

    stop.store(true, Ordering::SeqCst);
    let _ = d1_task.await;
    let _ = d2_task.await;
    let _ = nb_task.await;
    let _ = snmp_task.await;
    let _ = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0);
    Ok(())
}

#[tokio::test]
async fn discovery_d3_covers_fping_scripts_icmp_only_failure_and_cancellation() -> TestResult {
    let dir = std::env::temp_dir().join(format!("ou-probe-fping-cov-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir)?;
    let write_script =
        |name: &str, body: &str| -> Result<String, Box<dyn std::error::Error + Send + Sync>> {
            let path = dir.join(name);
            std::fs::write(&path, format!("#!/bin/sh\n{body}\n"))?;
            let mut perms = std::fs::metadata(&path)?.permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&path, perms)?;
            Ok(path.to_string_lossy().into_owned())
        };

    let hosts = vec!["10.0.0.1".to_string(), "10.0.0.2".to_string()];

    // 1. fping exits 0 and prints valid asked host
    let ok_bin = write_script("ok.sh", "cat >/dev/null\necho 10.0.0.1")?;
    let ok_res = probe_hosts_fping(&hosts, 10, &ok_bin).await?;
    assert_eq!(ok_res.as_ref().map(|s| s.contains("10.0.0.1")), Some(true));

    // 2. fping exits 2 with stderr
    let exit2_bin = write_script("exit2.sh", "cat >/dev/null\necho 'bad flag' >&2\nexit 2")?;
    let exit2_err = probe_hosts_fping(&hosts, 10, &exit2_bin)
        .await
        .err()
        .ok_or("expected exit2 err")?;
    assert!(exit2_err.contains("stopped with 2"));

    // 3. fping exits 0 with non-empty stderr
    let stderr_bin = write_script(
        "stderr.sh",
        "cat >/dev/null\necho 'permission denied' >&2\nexit 0",
    )?;
    let stderr_err = probe_hosts_fping(&hosts, 10, &stderr_bin)
        .await
        .err()
        .ok_or("expected stderr err")?;
    assert!(stderr_err.contains("reported an error"));

    // 4. fping prints unasked host
    let unasked_bin = write_script("unasked.sh", "cat >/dev/null\necho 192.168.99.99")?;
    let unasked_err = probe_hosts_fping(&hosts, 10, &unasked_bin)
        .await
        .err()
        .ok_or("expected unasked err")?;
    assert!(unasked_err.contains("not asked to ping"));

    // 5. empty hosts short-circuit & missing binary returns Ok(None)
    assert_eq!(
        probe_hosts_fping(&[], 10, &ok_bin).await?.map(|s| s.len()),
        Some(0)
    );
    assert!(probe_hosts_fping(&hosts, 10, "/nonexistent/fping-cov")
        .await?
        .is_none());

    // 6. ICMP-only sweep where ping is unavailable -> returns error message
    let icmp_only_err = sweep_subnet(
        &SubnetScanParams {
            cidr: "10.0.0.1/32".into(),
            is_snmp_enabled: false,
            snmp_configs: Vec::new(),
            max_concurrency_override: 2,
            snmp_timeout_ms: 100,
            fping_bin: "/nonexistent/fping".into(),
            force_ping_unavailable_for_tests: true,
        },
        Arc::new(AtomicBool::new(false)),
        |_| {},
    )
    .await
    .err()
    .ok_or("expected icmp-only failure")?;
    assert!(icmp_only_err.contains("ICMP only"));

    // 7. ICMP+SNMP sweep with fping returning empty alive set -> Phase 3 snmp-fallback runs on skipped host!
    // Asked again, whether it hears this machine at all, it does.
    let empty_fping = write_script(
        "empty.sh",
        r#"cat >/dev/null
[ -e "$0.asked" ] && echo 127.0.0.1 && exit
touch "$0.asked"
exit 1"#,
    )?;
    let sock = UdpSocket::bind("127.0.0.1:0").await?;
    let snmp_port = sock.local_addr()?.port();
    let stop = Arc::new(AtomicBool::new(false));
    let st_c = Arc::clone(&stop);
    let snmp_srv = tokio::spawn(async move {
        let mut buf = [0u8; 2048];
        while !st_c.load(Ordering::SeqCst) {
            let Ok(Ok((n, peer))) =
                tokio::time::timeout(Duration::from_millis(50), sock.recv_from(&mut buf)).await
            else {
                continue;
            };
            let Ok(req) = decode_snmp_message(&buf[..n]) else {
                continue;
            };
            let vbs: Vec<SnmpVarbind> = req
                .varbinds
                .iter()
                .map(|vb| SnmpVarbind {
                    oid: vb.oid.clone(),
                    value: SnmpValue::OctetString(b"fallback-sw".to_vec()),
                })
                .collect();
            if let Ok(reply) = encode_snmp_v1_v2c_message(
                req.version,
                req.community.as_deref().unwrap_or("public"),
                PDU_GET_RESPONSE,
                req.request_id,
                0,
                0,
                &vbs,
            ) {
                let _ = sock.send_to(&reply, peer).await;
            }
        }
    });
    let saw_fallback = Arc::new(AtomicBool::new(false));
    let sf_c = Arc::clone(&saw_fallback);
    let fb_res = sweep_subnet(
        &SubnetScanParams {
            cidr: "127.0.0.1/32".into(),
            is_snmp_enabled: true,
            snmp_configs: vec![DiscoverySnmpConfig {
                id: "c1".into(),
                label: "c1".into(),
                version: SnmpVersion::V2c,
                community: "public".into(),
                port: snmp_port,
                v3_auth: None,
            }],
            max_concurrency_override: 2,
            snmp_timeout_ms: 250,
            fping_bin: empty_fping,
            force_ping_unavailable_for_tests: false,
        },
        Arc::new(AtomicBool::new(false)),
        move |p| {
            if p.phase == "snmp-fallback" {
                sf_c.store(true, Ordering::SeqCst);
            }
        },
    )
    .await?;
    assert!(saw_fallback.load(Ordering::SeqCst));
    assert_eq!(fb_res.icmp_filtered_fallback_host_count, 1);
    assert_eq!(fb_res.discovered_hosts.len(), 1);

    // 8. Cancelled sweep returns Err("Scan cancelled.")
    let cancel_err = sweep_subnet(
        &SubnetScanParams {
            cidr: "127.0.0.1/32".into(),
            is_snmp_enabled: false,
            snmp_configs: Vec::new(),
            max_concurrency_override: 2,
            snmp_timeout_ms: 100,
            fping_bin: ok_bin,
            force_ping_unavailable_for_tests: false,
        },
        Arc::new(AtomicBool::new(true)),
        |_| {},
    )
    .await
    .err()
    .ok_or("expected cancelled")?;
    assert!(cancel_err.contains("cancelled"));

    stop.store(true, Ordering::SeqCst);
    let _ = snmp_srv.await;
    let _ = std::fs::remove_dir_all(&dir);

    // 9. query_ptr_on_server RCODE 5 (REFUSED), RCODE 2 (SERVFAIL), and timeout + attach_netbios_names empty targets!
    let dns_sock = UdpSocket::bind("127.0.0.1:0").await?;
    let dns_port = dns_sock.local_addr()?.port();
    let dns_stop = Arc::new(AtomicBool::new(false));
    let ds_c = Arc::clone(&dns_stop);
    let rcode_mode = Arc::new(parking_lot::Mutex::new(5u8));
    let rm_c = Arc::clone(&rcode_mode);
    let dns_srv = tokio::spawn(async move {
        let mut buf = [0u8; 512];
        while !ds_c.load(Ordering::SeqCst) {
            let Ok(Ok((n, peer))) =
                tokio::time::timeout(Duration::from_millis(40), dns_sock.recv_from(&mut buf)).await
            else {
                continue;
            };
            let rc = *rm_c.lock();
            if rc == 99 {
                continue; // silent timeout
            }
            let reply = build_dns_ptr_reply(&buf[..n], rc, None);
            let _ = dns_sock.send_to(&reply, peer).await;
        }
    });
    let dns_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), dns_port);
    let _ = query_ptr_on_server("10.0.0.1", dns_addr, Duration::from_millis(300)).await;
    *rcode_mode.lock() = 2;
    let _ = query_ptr_on_server("10.0.0.1", dns_addr, Duration::from_millis(300)).await;
    *rcode_mode.lock() = 99;
    let _ = query_ptr_on_server("10.0.0.1", dns_addr, Duration::from_millis(80)).await;
    dns_stop.store(true, Ordering::SeqCst);
    let _ = dns_srv.await;

    let mut already_named: Vec<DiscoveredHost> = vec![serde_json::from_value(json!({
        "ipAddress": "10.0.0.5",
        "sysName": "already.named",
        "dnsHostname": "already.named",
        "snmpReachable": true
    }))?];
    let nb_empty = attach_netbios_names(&mut already_named, &NetbiosConfig::default()).await;
    assert_eq!(nb_empty.eligible_address_count, 0);

    // 10. execute_and_report_discovery_scan end-to-end (normal + global probe NetBIOS skip + failure + timeout!)
    let uploaded = Arc::new(parking_lot::Mutex::new(Vec::<serde_json::Value>::new()));
    let up_c = Arc::clone(&uploaded);
    let cp_l = TcpListener::bind("127.0.0.1:0").await?;
    let cp_p = cp_l.local_addr()?.port();
    let cp_srv = tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = cp_l.accept().await else {
                break;
            };
            let up = Arc::clone(&up_c);
            tokio::spawn(async move {
                let mut buf = [0u8; 32_768];
                let n = s.read(&mut buf).await.unwrap_or(0);
                let txt = String::from_utf8_lossy(&buf[..n]);
                if let Some((_, body)) = txt.split_once("\r\n\r\n") {
                    if let Ok(v) = serde_json::from_str::<serde_json::Value>(body) {
                        up.lock().push(v);
                    }
                }
                let _ = s
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}",
                    )
                    .await;
                let _ = s.shutdown().await;
            });
        }
    });
    let mk_cfg = |global: bool| -> Result<ProbeConfig, Box<dyn std::error::Error + Send + Sync>> {
        let mut m: BTreeMap<String, String> = BTreeMap::new();
        m.insert(
            "PROBE_ID".into(),
            "11111111-2222-3333-4444-555555555555".into(),
        );
        m.insert("PROBE_KEY".into(), "k-valid-1234567890abcdef".into());
        m.insert("ONEUPTIME_URL".into(), format!("http://127.0.0.1:{cp_p}"));
        if global {
            m.insert(
                "REGISTER_PROBE_KEY".into(),
                "reg-key-valid-1234567890abcdef".into(),
            );
        }
        Ok(ProbeConfig::from_env(&EnvSource::from_pairs(m), None)?)
    };

    let cfg_local = mk_cfg(false)?;
    let client_local = ProbeApiClient::new(&cfg_local)?;
    let cfg_global = mk_cfg(true)?;
    let client_global = ProbeApiClient::new(&cfg_global)?;

    // Failure case (ICMP-only with force_ping_unavailable -> reports failure)
    execute_and_report_discovery_scan(
        &cfg_local,
        &client_local,
        "scan-fail",
        &json!({"cidr": "10.0.0.1/32", "isSnmpEnabled": false, "isNetbiosEnabled": true}),
        &DiscoveryRunOverrides {
            force_ping_unavailable: true,
            scan_timeout_override: Some(Duration::from_secs(2)),
            ..DiscoveryRunOverrides::default()
        },
    )
    .await;

    // Success case with fast fake fping script on both local and global probe!
    let dir2 = std::env::temp_dir().join(format!("ou-probe-fping-b8-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir2)?;
    let fast_ok = dir2.join("fast.sh");
    std::fs::write(&fast_ok, "#!/bin/sh\ncat >/dev/null\necho 93.184.216.34\n")?;
    let mut p2 = std::fs::metadata(&fast_ok)?.permissions();
    p2.set_mode(0o755);
    std::fs::set_permissions(&fast_ok, p2)?;
    let fast_slow = dir2.join("slow.sh");
    std::fs::write(&fast_slow, "#!/bin/sh\nsleep 2\n")?;
    let mut p3 = std::fs::metadata(&fast_slow)?.permissions();
    p3.set_mode(0o755);
    std::fs::set_permissions(&fast_slow, p3)?;

    let fast_rdns = ReverseDnsConfig {
        total_budget_override_ms: Some(10),
        timeout_ms: 10,
        retry_timeout_ms: 10,
        // No DNS server of the machine the test runs on is asked.
        servers_override: Some(Vec::new()),
        ..ReverseDnsConfig::default()
    };
    let fast_nb = NetbiosConfig {
        total_budget_override_ms: Some(10),
        per_host_timeout_ms: 10,
        retry_passes: 0,
        ..NetbiosConfig::default()
    };
    execute_and_report_discovery_scan(
        &cfg_global,
        &client_global,
        "scan-global",
        &json!({"cidr": "93.184.216.34/32", "isSnmpEnabled": false, "isNetbiosLookupEnabled": true}),
        &DiscoveryRunOverrides {
            fping_bin: Some(fast_ok.to_string_lossy().into_owned()),
            rdns_config: Some(fast_rdns.clone()),
            netbios_config: Some(fast_nb.clone()),
            scan_timeout_override: Some(Duration::from_secs(2)),
            ..DiscoveryRunOverrides::default()
        },
    )
    .await;
    execute_and_report_discovery_scan(
        &cfg_local,
        &client_local,
        "scan-timeout",
        &json!({"cidr": "10.0.0.1/32", "isSnmpEnabled": false}),
        &DiscoveryRunOverrides {
            fping_bin: Some(fast_slow.to_string_lossy().into_owned()),
            scan_timeout_override: Some(Duration::from_millis(25)),
            ..DiscoveryRunOverrides::default()
        },
    )
    .await;

    assert!(uploaded.lock().len() >= 3);
    let _ = std::fs::remove_dir_all(&dir2);
    cp_srv.abort();
    Ok(())
}

#[tokio::test]
async fn discovery_range_expansion_and_rdns_budget_and_no_server_edge_paths() -> TestResult {
    // 1. expand_scan_targets_bounded: start_ip-end_ip range, dedup, CIDR + cap truncation
    let expanded = expand_scan_targets_bounded(
        "192.168.1.10-192.168.1.13, 192.168.1.11, 10.0.0.1/32, 10.0.0.2/32",
        5,
    );
    assert_eq!(
        expanded,
        vec![
            "192.168.1.10",
            "192.168.1.11",
            "192.168.1.12",
            "192.168.1.13",
            "10.0.0.1"
        ]
    );
    assert!(expand_scan_targets_bounded("", 10).is_empty());
    assert!(expand_scan_targets_bounded("192.168.1.10-192.168.1.5", 10).is_empty());

    // 2. attach_reverse_dns_hostnames: no nameserver configured -> unreachable + failure_budget -> skipped-no-resolver!
    let mut no_srv_hosts = vec![
        DiscoveredHost::ping_only("10.0.0.1".into()),
        DiscoveredHost::ping_only("10.0.0.2".into()),
        DiscoveredHost::ping_only("10.0.0.3".into()),
    ];
    let no_srv_out = attach_reverse_dns_hostnames(
        &mut no_srv_hosts,
        &ReverseDnsConfig {
            servers_override: Some(Vec::new()),
            hosts_file_override: Some(Path::new("/nonexistent/hosts").to_path_buf()),
            concurrency: 1,
            failure_budget: 1,
            timeout_ms: 50,
            retry_timeout_ms: 50,
            total_budget_override_ms: Some(2_000),
        },
    )
    .await;
    assert!(!no_srv_out.is_reverse_dns_available);
    assert_eq!(
        no_srv_hosts[0].dns_hostname_status.as_deref(),
        Some("unreachable")
    );
    assert_eq!(
        no_srv_hosts[1].dns_hostname_status.as_deref(),
        Some("skipped-no-resolver")
    );

    let mut bad_ip_hosts = vec![DiscoveredHost::ping_only("not-an-ip".into())];
    let _ = attach_reverse_dns_hostnames(
        &mut bad_ip_hosts,
        &ReverseDnsConfig {
            servers_override: Some(Vec::new()),
            hosts_file_override: Some(Path::new("/nonexistent/hosts").to_path_buf()),
            concurrency: 1,
            failure_budget: 5,
            timeout_ms: 50,
            retry_timeout_ms: 50,
            total_budget_override_ms: Some(2_000),
        },
    )
    .await;
    assert_eq!(
        bad_ip_hosts[0].dns_hostname_status.as_deref(),
        Some("failed")
    );

    // 3. RCODE 4 (other error) + silent timeout UDP socket -> retry pass exercises timeout & RCODE other!
    let silent_sock = UdpSocket::bind("127.0.0.1:0").await?;
    let silent_addr = silent_sock.local_addr()?;
    let rcode4_sock = UdpSocket::bind("127.0.0.1:0").await?;
    let rcode4_addr = rcode4_sock.local_addr()?;
    let stop = Arc::new(AtomicBool::new(false));
    let st_c = Arc::clone(&stop);
    let r4_task = tokio::spawn(async move {
        let mut buf = [0u8; 512];
        while !st_c.load(Ordering::SeqCst) {
            let Ok(Ok((n, peer))) =
                tokio::time::timeout(Duration::from_millis(40), rcode4_sock.recv_from(&mut buf))
                    .await
            else {
                continue;
            };
            let reply = build_dns_ptr_reply(&buf[..n], 4, None);
            let _ = rcode4_sock.send_to(&reply, peer).await;
        }
    });

    let mut r4_hosts = vec![DiscoveredHost::ping_only("10.0.0.20".into())];
    let r4_out = attach_reverse_dns_hostnames(
        &mut r4_hosts,
        &ReverseDnsConfig {
            servers_override: Some(vec![rcode4_addr, silent_addr]),
            hosts_file_override: Some(Path::new("/nonexistent/hosts").to_path_buf()),
            concurrency: 1,
            failure_budget: 5,
            timeout_ms: 80,
            retry_timeout_ms: 60,
            total_budget_override_ms: Some(2_000),
        },
    )
    .await;
    assert!(r4_out
        .failure_reason
        .as_deref()
        .is_some_and(|s| s.contains("RCODE 4")));

    // Time-budget exhausted branch (tiny budget + silent UDP socket)
    let mut tb_hosts = vec![
        DiscoveredHost::ping_only("10.0.0.21".into()),
        DiscoveredHost::ping_only("10.0.0.22".into()),
    ];
    let tb_out = attach_reverse_dns_hostnames(
        &mut tb_hosts,
        &ReverseDnsConfig {
            servers_override: Some(vec![silent_addr]),
            hosts_file_override: Some(Path::new("/nonexistent/hosts").to_path_buf()),
            concurrency: 1,
            failure_budget: 10,
            timeout_ms: 60,
            retry_timeout_ms: 60,
            total_budget_override_ms: Some(20),
        },
    )
    .await;
    assert!(tb_out.is_time_budget_exhausted);
    assert_eq!(
        tb_hosts[1].dns_hostname_status.as_deref(),
        Some("skipped-time-budget")
    );

    stop.store(true, Ordering::SeqCst);
    let _ = r4_task.await;
    drop(silent_sock);
    Ok(())
}
