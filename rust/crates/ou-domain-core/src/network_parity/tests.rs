use super::*;

#[test]
fn network_parity_helpers_cover_sites_logcat_mac_cidr_wildcards_and_scope(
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
