use super::*;

#[test]
fn appliance_serial_validation_and_likeness_ranking() {
    assert_eq!(
        validate_appliance_serial(" q2hp-1234-abcd ")
            .ok()
            .as_deref(),
        Some("Q2HP-1234-ABCD")
    );
    assert!(validate_appliance_serial("").is_err());
    assert!(validate_appliance_serial("bad serial!").is_err());

    let device = NetworkDeviceRecord {
        id: "d1".to_string(),
        project_id: "p1".to_string(),
        name: "Chicago-Store-402".to_string(),
        ip_address: "10.0.0.1".to_string(),
        site_id: None,
        status: "Up".to_string(),
        neighbor_device_ids: Vec::new(),
        serial_number: None,
    };
    let rows = vec![
        TrafficUsageApplianceRow {
            serial: "Q2HP-0001".to_string(),
            name: "Chicago Store 402".to_string(),
            controller_network_id: "N_1".to_string(),
            controller_network_name: "Chicago".to_string(),
            connection_id: None,
            connection_name: "Meraki Corp".to_string(),
            last_seen_at: "2026-04-01T00:00:00.000Z".to_string(),
            octets: 1000,
        },
        TrafficUsageApplianceRow {
            serial: "Q2HP-0002".to_string(),
            name: "Austin Router".to_string(),
            controller_network_id: "N_2".to_string(),
            controller_network_name: "Austin".to_string(),
            connection_id: None,
            connection_name: "Meraki Corp".to_string(),
            last_seen_at: "2026-04-01T00:00:00.000Z".to_string(),
            octets: 9999,
        },
    ];
    let ranked =
        rank_and_filter_usage_appliances(rows, std::slice::from_ref(&device), Some(&device), None);
    assert_eq!(ranked["total"], 2);
    assert_eq!(ranked["matching"], 2);
    assert_eq!(ranked["appliances"][0]["serial"], "Q2HP-0001");
    assert_eq!(ranked["appliances"][0]["isLikely"], true);
    assert_eq!(ranked["appliances"][0]["likenessReason"], "name");
    assert_eq!(ranked["appliances"][1]["isLikely"], false);
}

#[test]
fn network_parity_helpers_cover_sites_likeness_logcat_mac_cidr_wildcards_and_scope(
) -> Result<(), Box<dyn std::error::Error>> {
    // clickhouse_client_from_env
    let empty_env = EnvSource::new();
    assert!(clickhouse_client_from_env(&empty_env).is_none());
    let mut ch_env = EnvSource::new();
    ch_env.set("CLICKHOUSE_HOST", "127.0.0.1");
    ch_env.set("CLICKHOUSE_PORT", "8123");
    assert!(clickhouse_client_from_env(&ch_env).is_some());
    // The CA of the install's own is what its certificate is checked with, so one that is none
    // is no client, rather than a client no answer of which could be read.
    ch_env.set("CLICKHOUSE_TLS_CA", "not a certificate");
    assert!(clickhouse_client_from_env(&ch_env).is_none());

    // parse_delete_empty_site_ids
    let u1 = Uuid::new_v4();
    let u2 = Uuid::new_v4();
    let parsed = parse_delete_empty_site_ids(
        json!({ "siteIds": [u1.to_string(), u1.to_string(), u2.to_string()] })
            .as_object()
            .ok_or("obj")?,
    )?;
    assert_eq!(parsed, vec![u1.to_string(), u2.to_string()]);
    assert!(parse_delete_empty_site_ids(&Map::new()).is_err());
    assert!(parse_delete_empty_site_ids(json!({"siteIds": []}).as_object().ok_or("obj")?).is_err());
    assert!(
        parse_delete_empty_site_ids(json!({"siteIds": [123]}).as_object().ok_or("obj")?).is_err()
    );
    assert!(parse_delete_empty_site_ids(
        json!({"siteIds": ["not-uuid"]}).as_object().ok_or("obj")?
    )
    .is_err());

    // score_appliance_likeness across all tiers (serial=100, name=90, nameWithin=70, number=50, word=30, none=0)
    let make_dev = |name: &str, ip: &str, serial: Option<&str>| NetworkDeviceRecord {
        id: "dev-1".to_string(),
        project_id: "p1".to_string(),
        name: name.to_string(),
        ip_address: ip.to_string(),
        site_id: None,
        status: "Up".to_string(),
        neighbor_device_ids: Vec::new(),
        serial_number: serial.map(str::to_string),
    };
    let make_row = |serial: &str, name: &str, net: &str, octets: u64| TrafficUsageApplianceRow {
        serial: serial.to_string(),
        name: name.to_string(),
        controller_network_id: "N_1".to_string(),
        controller_network_name: net.to_string(),
        connection_id: None,
        connection_name: "Conn".to_string(),
        last_seen_at: "2026-04-01T00:00:00.000Z".to_string(),
        octets,
    };
    assert_eq!(
        score_appliance_likeness(
            &make_dev("x", "10.0.0.1", Some("q2hp-1")),
            &make_row("Q2HP-1", "y", "z", 1)
        )
        .0,
        100
    );
    assert_eq!(
        score_appliance_likeness(
            &make_dev("Seattle", "10.0.0.1", None),
            &make_row("S1", "MX-Seattle-HQ", "West", 1)
        )
        .1,
        Some("nameWithin")
    );
    assert_eq!(
        score_appliance_likeness(
            &make_dev("Seattle", "10.0.0.1", None),
            &make_row("S1", "Box", "North-Seattle", 1)
        )
        .1,
        Some("nameWithin")
    );
    assert_eq!(
        score_appliance_likeness(
            &make_dev("Store 4020", "10.0.0.1", None),
            &make_row("S1", "MX 4020", "Net", 1)
        ),
        (50, Some("number"), Some("4020".to_string()))
    );
    assert_eq!(
        score_appliance_likeness(
            &make_dev("Denver Router", "10.0.0.1", None),
            &make_row("S1", "Denver Firewall", "Net", 1)
        ),
        (30, Some("word"), Some("denver".to_string()))
    );
    // Generic words ("router", "firewall") alone do not match
    assert_eq!(
        score_appliance_likeness(
            &make_dev("Core Router", "10.0.0.1", None),
            &make_row("S1", "Core Router X", "Net", 1)
        )
        .0,
        70
    );
    assert_eq!(
        score_appliance_likeness(
            &make_dev("Router", "10.0.0.1", None),
            &make_row("S1", "Switch", "Firewall", 1)
        ),
        (0, None, None)
    );

    // Search filtering & linked device metadata
    let linked = make_dev("Denver", "10.0.0.1", Some("Q2-A"));
    let ranked = rank_and_filter_usage_appliances(
        vec![
            make_row("Q2-A", "Denver", "Colorado", 500),
            make_row("Q2-B", "Boston", "East", 900),
        ],
        std::slice::from_ref(&linked),
        Some(&linked),
        Some("colorado"),
    );
    assert_eq!(ranked["total"], 2);
    assert_eq!(ranked["matching"], 1);
    assert_eq!(ranked["appliances"][0]["linkedDeviceId"], "dev-1");
    assert_eq!(ranked["appliances"][0]["linkedDeviceName"], "Denver");

    // format_logcat_threadtime_line + host_log_file_name + iso_from_ms
    let line_rfc = format_logcat_threadtime_line(&json!({
        "time": "2026-04-01T12:34:56.789Z",
        "severityText": "ERROR",
        "body": "boom",
        "attributes": { "process.pid": "101", "thread.id": "202", "log.android.tag": "Net" }
    }));
    assert!(line_rfc.contains("04-01 12:34:56.789") && line_rfc.contains(" E Net: boom"));
    for (sev, ch) in [
        ("FATAL", 'F'),
        ("WARN", 'W'),
        ("DEBUG", 'D'),
        ("TRACE", 'V'),
        ("INFO", 'I'),
    ] {
        let l = format_logcat_threadtime_line(&json!({
            "time": "2026-04-01 12:34:56.789",
            "severityText": sev,
            "body": "msg",
            "attributes": { "service.name": "svc" }
        }));
        assert!(l.contains(&format!(" {ch} svc: msg")), "{l}");
    }
    assert_eq!(
        host_log_file_name("My Host #1!", "abcdef123456"),
        "my-host--1-logs-abcdef12.log"
    );
    assert_eq!(
        host_log_file_name("!!!", "abcdef123456"),
        "host-logs-abcdef12.log"
    );
    assert_eq!(iso_from_ms(0), "1970-01-01T00:00:00.000Z");

    // ip_matches_cidr (v4, v6, /0, exact, invalid)
    assert!(ip_matches_cidr("10.0.1.5", "10.0.1.0/24"));
    assert!(!ip_matches_cidr("10.0.2.5", "10.0.1.0/24"));
    assert!(ip_matches_cidr("192.168.1.1", "0.0.0.0/0"));
    assert!(ip_matches_cidr("10.0.0.1", "10.0.0.1"));
    assert!(ip_matches_cidr("2001:db8::1", "2001:db8::/32"));
    assert!(ip_matches_cidr("2001:db8::1", "::/0"));
    assert!(!ip_matches_cidr("2001:db9::1", "2001:db8::/32"));
    assert!(!ip_matches_cidr("10.0.0.1", "2001:db8::/32"));
    assert!(!ip_matches_cidr("bad-ip", "10.0.0.0/24"));
    assert!(!ip_matches_cidr("10.0.0.1", ""));
    assert!(!ip_matches_cidr("10.0.0.1", "bad/24"));
    assert!(!ip_matches_cidr("10.0.0.1", "10.0.0.0/bad"));

    // matches_network_pattern
    assert!(matches_network_pattern("core-sw-01", ""));
    assert!(matches_network_pattern("Core-SW-01", "sw-01"));
    assert!(matches_network_pattern("core-sw-01", "core-*-0?"));
    assert!(matches_network_pattern("abcbcd", "*bcd*"));
    assert!(!matches_network_pattern("core-sw-01", "edge-*"));

    // NormalizedAlertPolicyScope + format_site_materialized_path
    let s1 = Uuid::new_v4();
    let r1 = Uuid::new_v4();
    let l1 = Uuid::new_v4();
    let scope = NormalizedAlertPolicyScope::from_json(Some(&json!({
        "siteIds": [s1.to_string(), { "value": s1.to_string() }],
        "roleIds": r1.to_string(),
        "labelIds": [{ "_id": l1.to_string() }]
    })));
    assert!(!scope.is_unscoped());
    assert!(NormalizedAlertPolicyScope::from_json(None).is_unscoped());
    let scope_json = scope.to_json();
    assert_eq!(scope_json["siteIds"][0], s1.to_string());
    let labels = HashSet::from([l1]);
    assert!(scope.matches_device(Some(s1), Some(r1), &labels));
    assert!(!scope.matches_device(None, Some(r1), &labels));
    assert!(!scope.matches_device(Some(s1), None, &labels));
    assert!(!scope.matches_device(Some(s1), Some(r1), &HashSet::new()));
    assert_eq!(
        format_site_materialized_path(None, s1),
        format!("/{}/", s1.to_string().to_ascii_lowercase())
    );
    assert_eq!(
        format_site_materialized_path(Some("root/"), s1),
        format!("/root/{}/", s1.to_string().to_ascii_lowercase())
    );
    assert_eq!(
        format_site_materialized_path(Some("/root/"), s1),
        format!("/root/{}/", s1.to_string().to_ascii_lowercase())
    );
    Ok(())
}

/// What is typed as a device's addresses is stored in the form that its traps, logs and flows
/// are matched by, or refused.
#[test]
fn a_device_is_given_only_addresses_it_can_be_matched_by() {
    let settled = |written: Value| {
        let mut data = written.as_object().cloned().unwrap_or_default();
        hooks::settle_addresses(&mut data)
            .map(|()| Value::Object(data))
            .map_err(|refusal| refusal.to_string())
    };
    let typed = |mac: Value, others: Value| json!({ "macAddress": mac, "otherAddresses": others });

    let stored = settled(typed(
        json!(" AA-BB-CC-dd-ee-ff "),
        json!("10.255.0.1;  2001:DB8:0::1\n10.255.0.1"),
    ));
    let expected = typed(json!("aa:bb:cc:dd:ee:ff"), json!("10.255.0.1, 2001:db8::1"));
    assert_eq!(stored, Ok(expected));
    for mac in ["aabb.ccdd.eeff", "AABBCCDDEEFF"] {
        let stored = settled(typed(json!(mac), json!("::ffff:10.0.0.2,")));
        let expected = typed(json!("aa:bb:cc:dd:ee:ff"), json!("10.0.0.2"));
        assert_eq!(stored, Ok(expected), "{mac}");
    }
    let cleared = settled(typed(json!("  "), json!(" , ")));
    assert_eq!(cleared, Ok(typed(Value::Null, Value::Null)));
    for untouched in [json!({}), typed(Value::Null, Value::Null)] {
        assert_eq!(settled(untouched.clone()), Ok(untouched));
    }
    let learned = json!({ "macAddress": "aa:bb:cc:dd:ee:ff", "isMacAddressLearned": true });
    assert_eq!(settled(learned.clone()), Ok(learned));

    let eleven: Vec<String> = (1..=11).map(|host| format!("10.0.0.{host}")).collect();
    for (mac, others, refusal) in [
        (json!(12345), Value::Null, "MAC Address must be text."),
        (
            json!("aa:bb:cc"),
            Value::Null,
            "MAC Address must be six pairs of hex digits, for example aa:bb:cc:dd:ee:ff. Dashes, dots and bare hex are accepted too.",
        ),
        (Value::Null, json!(["10.255.0.1"]), "Other Addresses must be text."),
        (
            Value::Null,
            json!("10.255.0.1, core.example.com, 10.0.0.256"),
            "Other Addresses takes IP addresses only, separated by commas. Not an IP address: core.example.com, 10.0.0.256.",
        ),
        (
            Value::Null,
            json!(eleven.join(" ")),
            "Other Addresses takes up to 10 addresses.",
        ),
    ] {
        assert_eq!(settled(typed(mac, others)), Err(refusal.to_string()));
    }
}

/// A device without a name is named after its hostname, and that is the name an import records.
/// One without either is left as it came, so that the refusal says which of the two is missing.
#[test]
fn a_device_without_a_name_is_named_after_its_hostname() -> Result<(), DbError> {
    let named = |written: Value| {
        let mut data = written.as_object().cloned().unwrap_or_default();
        hooks::settle_name(&mut data);
        Value::Object(data)
    };
    let hostname = " Core-SW-01.example.com ";
    let after_hostname = json!({ "hostname": hostname, "name": "Core-SW-01.example.com" });
    assert_eq!(named(json!({ "hostname": hostname })), after_hostname);
    for none in [Value::Null, json!(""), json!("   "), json!("\t\n")] {
        let written = json!({ "hostname": hostname, "name": none });
        assert_eq!(named(written), after_hostname, "{none:?}");
    }
    let given = json!({ "hostname": hostname, "name": " Core switch\n" });
    let kept = json!({ "hostname": hostname, "name": "Core switch" });
    assert_eq!(named(given), kept);

    for as_it_came in [
        json!({}),
        json!({ "name": "" }),
        json!({ "name": " ", "hostname": " " }),
        json!({ "name": ["Core switch"], "hostname": "10.0.0.7" }),
    ] {
        assert_eq!(named(as_it_came.clone()), as_it_came);
    }

    let mut imported = json!({ "hostname": "10.0.0.7", "discoveredNameSource": "address" })
        .as_object()
        .cloned()
        .unwrap_or_default();
    hooks::settle_name(&mut imported);
    hooks::record_discovered_name(&mut imported)?;
    assert_eq!(imported["discoveredName"], "10.0.0.7");
    Ok(())
}
