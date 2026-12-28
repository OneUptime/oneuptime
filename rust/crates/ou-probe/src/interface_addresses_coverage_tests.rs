use super::*;

type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

fn build_nlmsg(msg_type: u16, flags: u16, payload: &[u8]) -> Vec<u8> {
    let total = NLMSG_HDRLEN + payload.len();
    let aligned = nlmsg_align(total);
    let mut out = vec![0u8; aligned];
    out[0..4].copy_from_slice(&(total as u32).to_ne_bytes());
    out[4..6].copy_from_slice(&msg_type.to_ne_bytes());
    out[6..8].copy_from_slice(&flags.to_ne_bytes());
    out[NLMSG_HDRLEN..NLMSG_HDRLEN + payload.len()].copy_from_slice(payload);
    out
}

fn build_rtattr(rta_type: u16, data: &[u8]) -> Vec<u8> {
    let total = RTA_HDRLEN + data.len();
    let aligned = nlmsg_align(total);
    let mut out = vec![0u8; aligned];
    out[0..2].copy_from_slice(&(total as u16).to_ne_bytes());
    out[2..4].copy_from_slice(&rta_type.to_ne_bytes());
    out[RTA_HDRLEN..RTA_HDRLEN + data.len()].copy_from_slice(data);
    out
}

#[tokio::test]
async fn interface_addresses_covers_if_inet6_netlink_chunk_and_capture_discovery() -> TestResult {
    // 1. parse_proc_if_inet6_by_interface (valid, link-local, loopback, invalid/short lines, dedup)
    let sample = "\
00000000000000000000000000000001 01 80 10 80       lo
fe8000000000000002155dfffe001234 02 40 20 80     eth0
20010db8000000000000000000000001 02 40 00 80     eth0
20010db8000000000000000000000001 02 40 00 80     eth0
short line
zzzz0000000000000000000000000001 02 40 00 80     eth0
20010db8000000000000000000000002 03 zz 00 80     eth1
20010db8000000000000000000000002 03 40 00 80 -badif
";
    let by_if = parse_proc_if_inet6_by_interface(sample);
    assert_eq!(by_if.get("lo").map(Vec::len), Some(1));
    assert_eq!(by_if.get("eth0").map(Vec::len), Some(2));
    assert!(by_if.contains_key("-badif"));
    let cap = build_capture_interfaces(
        true,
        &[
            SysNetInterfaceEntry {
                name: "-badif".into(),
                operstate: Some("up".into()),
                flags: Some(0x1003),
                ifindex: Some(9),
            },
            SysNetInterfaceEntry {
                name: "eth0".into(),
                operstate: Some("up".into()),
                flags: Some(0x1003),
                ifindex: Some(2),
            },
        ],
        &by_if,
    );
    assert!(!cap.iter().any(|c| c.name == "-badif"));
    assert!(cap.iter().any(|c| c.name == "eth0"));

    // 2. parse_rtnetlink_addr_chunk: NOOP + RTM_NEWADDR (IPv4 with IFA_LOCAL & IFA_LABEL + IPv6) + DONE + NLMSG_ERROR
    let mut v4_payload = vec![AF_INET_U8, 24, 0, 0, 2, 0, 0, 0];
    v4_payload.extend_from_slice(&build_rtattr(IFA_ADDRESS, &[10, 0, 0, 1]));
    v4_payload.extend_from_slice(&build_rtattr(IFA_LOCAL, &[10, 0, 0, 2]));
    v4_payload.extend_from_slice(&build_rtattr(IFA_LABEL, b"eth0@if5\0"));

    let mut v6_payload = vec![AF_INET6_U8, 64, 0, 0, 3, 0, 0, 0];
    let v6_bytes: [u8; 16] = "2001:db8::1".parse::<Ipv6Addr>()?.octets();
    v6_payload.extend_from_slice(&build_rtattr(IFA_ADDRESS, &v6_bytes));

    let mut chunk_bytes = Vec::new();
    chunk_bytes.extend_from_slice(&build_nlmsg(NLMSG_NOOP, 0, &[]));
    chunk_bytes.extend_from_slice(&build_nlmsg(RTM_NEWADDR, NLM_F_MULTI, &v4_payload));
    chunk_bytes.extend_from_slice(&build_nlmsg(RTM_NEWADDR, NLM_F_MULTI, &v6_payload));
    chunk_bytes.extend_from_slice(&build_nlmsg(NLMSG_ERROR, 0, &0i32.to_ne_bytes()));
    chunk_bytes.extend_from_slice(&build_nlmsg(NLMSG_DONE, NLM_F_MULTI, &[]));

    let chunk = parse_rtnetlink_addr_chunk(&chunk_bytes).map_err(|e| format!("errno {e}"))?;
    assert!(chunk.done && chunk.is_multipart);
    assert_eq!(chunk.addresses.len(), 2);
    assert_eq!(chunk.addresses[0].address, "10.0.0.2/24"); // IFA_LOCAL preferred over IFA_ADDRESS!
    assert_eq!(chunk.addresses[1].address, "2001:db8::1/64");

    let err_chunk = build_nlmsg(NLMSG_ERROR, 0, &(-13i32).to_ne_bytes());
    assert_eq!(parse_rtnetlink_addr_chunk(&err_chunk), Err(-13));

    let grouped = group_netlink_addresses_by_interface(
        &chunk.addresses,
        &BTreeMap::from([(3u32, "ens3".to_string())]),
    );
    assert_eq!(grouped.get("eth0"), Some(&vec!["10.0.0.2/24".to_string()]));
    assert_eq!(
        grouped.get("ens3"),
        Some(&vec!["2001:db8::1/64".to_string()])
    );

    // 3. Live local discovery + setting parsing + check-in merge
    let setting = read_host_addresses_setting(Some("10.0.0.5/24, 127.0.0.1, bad-ip, 2001:db8::9"));
    assert_eq!(setting.addresses, vec!["10.0.0.5", "2001:db8::9"]);
    assert_eq!(setting.invalid, vec!["127.0.0.1", "bad-ip"]);
    assert!(read_host_addresses_setting(None).addresses.is_empty());
    let merged = for_check_in(&["192.168.1.5".into()], &["10.0.0.5".into()]);
    assert_eq!(merged, vec!["10.0.0.5", "192.168.1.5"]);
    let _ = list_local_interface_addresses();
    let ifaces = list_capture_interfaces().await;
    assert!(!ifaces.is_empty());
    assert!(!is_valid_capture_interface_name(""));
    assert!(!is_valid_capture_interface_name("-eth0"));
    Ok(())
}
