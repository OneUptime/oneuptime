//! Comprehensive pure unit tests for `security_case_connections::match_rules` (#16472).

use super::*;
use crate::security_signals::entities::{
    SecurityEntity, ENTITY_DATA_STORE, ENTITY_DOMAIN, ENTITY_HOST, ENTITY_IP_ADDRESS, ENTITY_OTHER,
    ENTITY_PROCESS, ENTITY_URL, ENTITY_USER,
};
use chrono::{Duration, TimeZone, Utc};
use serde_json::json;
use std::collections::HashSet;

#[test]
fn host_name_email_address_and_url_helpers_cover_all_edge_branches() {
    // is_host_name_like edge cases: empty, overlong, bad start/end, double dot, bad char, IP
    assert!(!is_host_name_like(""));
    assert!(!is_host_name_like("   "));
    assert!(!is_host_name_like(&"a".repeat(MAX_HOST_NAME_LENGTH + 1)));
    assert!(!is_host_name_like("-bad.example.com"));
    assert!(!is_host_name_like("bad.example.com-"));
    assert!(!is_host_name_like(".leading.example.com"));
    assert!(!is_host_name_like("double..dot.example.com"));
    assert!(!is_host_name_like("bad space.example.com"));
    assert!(!is_host_name_like("203.0.113.7"));
    assert!(!is_host_name_like("2001:db8::1"));
    assert!(is_host_name_like("api_01-prod.example.com"));
    assert!(is_host_name_like("db1"));

    // get_short_host_name
    assert_eq!(get_short_host_name("bad..host"), None);
    assert_eq!(get_short_host_name("barehost"), None);
    assert_eq!(
        get_short_host_name("Web-01.Prod.Example.com"),
        Some("web-01".to_string())
    );

    // Host names: empty, exact UntypedValue, exact normal, non-host-like mismatch,
    // bare entity matching fqdn resource, fqdn entity matching bare resource, non-matching
    assert_eq!(
        match_host_name(
            "",
            Some(ENTITY_HOST),
            Some("web-1"),
            SecurityConnectionReason::HostName
        ),
        None
    );
    assert_eq!(
        match_host_name(
            "web-1",
            Some(ENTITY_HOST),
            None,
            SecurityConnectionReason::HostName
        ),
        None
    );
    assert_eq!(
        match_host_name(
            "web-1",
            Some(ENTITY_OTHER),
            Some("web-1"),
            SecurityConnectionReason::HostName,
        ),
        Some(SecurityConnectionVerdict {
            certainty: SecurityConnectionCertainty::Possible,
            reason: SecurityConnectionReason::UntypedValue,
        })
    );
    assert_eq!(
        match_host_name(
            "not a host!",
            Some(ENTITY_HOST),
            Some("web-1.prod.example.com"),
            SecurityConnectionReason::HostName,
        ),
        None
    );
    assert_eq!(
        match_host_name(
            "web-1",
            Some(ENTITY_HOST),
            Some("web-1.prod.example.com"),
            SecurityConnectionReason::HostName,
        ),
        Some(SecurityConnectionVerdict {
            certainty: SecurityConnectionCertainty::Possible,
            reason: SecurityConnectionReason::ShortHostName,
        })
    );
    assert_eq!(
        match_host_name(
            "web-1.prod.example.com",
            Some(ENTITY_HOST),
            Some("web-2.prod.example.com"),
            SecurityConnectionReason::HostName,
        ),
        None
    );

    // is_email_like edge cases
    assert!(!is_email_like(""));
    assert!(!is_email_like(&format!(
        "{}@a.co",
        "a".repeat(MAX_EMAIL_LENGTH)
    )));
    assert!(!is_email_like("no-at-sign.example.com"));
    assert!(!is_email_like("@example.com"));
    assert!(!is_email_like("alice@"));
    assert!(!is_email_like("a@b@example.com"));
    assert!(!is_email_like("alice smith@example.com"));
    assert!(!is_email_like("alice@nodot"));
    assert!(!is_email_like("alice@.example.com"));
    assert!(!is_email_like("alice@example."));
    assert!(is_email_like("Alice@Example.com"));

    // match_email negative
    assert_eq!(match_email("not-an-email", Some("not-an-email")), None);
    assert_eq!(
        match_email("alice@example.com", Some("bob@example.com")),
        None
    );

    // Addresses: invalid, local, zero holders, shared (>1), private (1), public (1)
    assert_eq!(match_address("not-an-ip", 1), None);
    assert_eq!(match_address("127.0.0.1", 1), None);
    assert_eq!(match_address("203.0.113.5", 0), None);
    assert_eq!(
        match_address("203.0.113.5", 2),
        Some(SecurityConnectionVerdict {
            certainty: SecurityConnectionCertainty::Possible,
            reason: SecurityConnectionReason::SharedAddress,
        })
    );
    assert_eq!(
        match_address("10.1.2.3", 1),
        Some(SecurityConnectionVerdict {
            certainty: SecurityConnectionCertainty::Possible,
            reason: SecurityConnectionReason::PrivateAddress,
        })
    );
    assert_eq!(
        match_address("203.0.113.5", 1),
        Some(SecurityConnectionVerdict {
            certainty: SecurityConnectionCertainty::Exact,
            reason: SecurityConnectionReason::Address,
        })
    );

    // read_record_addresses & record_reports_address
    let addrs = read_record_addresses_from_str(Some(
        "127.0.0.1, 203.0.113.5 10.0.0.1, 203.0.113.5, garbage, 2001:0db8::1",
    ));
    assert_eq!(
        addrs,
        vec!["203.0.113.5", "10.0.0.1", "2001:db8:0:0:0:0:0:1"]
    );
    assert!(record_reports_address(
        Some("2001:0db8:0000::1, 203.0.113.5"),
        "2001:db8::1"
    ));
    assert!(!record_reports_address(Some("203.0.113.5"), "not-an-ip"));
    assert!(!record_reports_address(None, "203.0.113.5"));

    // has_url_scheme & get_url_host
    assert!(!has_url_scheme("example.com/path"));
    assert!(!has_url_scheme("a://short-scheme"));
    assert!(!has_url_scheme("abcdefghijklmnopq://too-long"));
    assert!(!has_url_scheme("1http://starts-with-digit"));
    assert!(!has_url_scheme("ht!tp://bad-char"));
    assert!(has_url_scheme("https://example.com"));
    assert!(has_url_scheme("s3+https-1.0://bucket.example.com"));

    assert_eq!(get_url_host(""), None);
    assert_eq!(
        get_url_host(&format!("https://{}.com", "a".repeat(MAX_URL_LENGTH))),
        None
    );
    assert_eq!(get_url_host("example.com"), None);
    assert_eq!(
        get_url_host("https://[2001:0db8::1]:8443/v1"),
        Some("2001:db8:0:0:0:0:0:1".to_string())
    );
    assert_eq!(
        get_url_host("https://API.Example.com/v1"),
        Some("api.example.com".to_string())
    );
}

#[test]
fn cloud_resource_ids_endpoints_and_monitor_matching_cover_all_paths() {
    let aws_arn = "arn:aws:ec2:us-east-1:123456789012:instance/i-0abc1234def567890";
    let azure_id =
        "/subscriptions/11111111-1111-1111-1111-111111111111/resourceGroups/Prod/providers/Microsoft.Compute/virtualMachines/Vm1";
    assert!(!is_case_insensitive_resource_id(aws_arn));
    assert!(is_case_insensitive_resource_id(azure_id));
    assert_eq!(get_connection_value_key("  Web-01  "), "web-01");
    assert_eq!(
        get_connection_value_key(azure_id),
        azure_id.to_ascii_lowercase()
    );

    assert_eq!(
        match_resource_id(azure_id, Some(&azure_id.to_ascii_lowercase())),
        Some(SecurityConnectionVerdict {
            certainty: SecurityConnectionCertainty::Exact,
            reason: SecurityConnectionReason::ResourceId,
        })
    );
    assert_eq!(match_resource_id("plain-name", Some("plain-name")), None);
    assert_eq!(match_resource_id(aws_arn, None), None);

    assert!(is_log_of_cloud_resource(
        azure_id,
        Some(&azure_id.to_ascii_lowercase())
    ));
    assert!(!is_log_of_cloud_resource("", Some(aws_arn)));
    assert!(!is_log_of_cloud_resource(aws_arn, Some("other")));

    // read_cloud_endpoint_hosts
    assert_eq!(read_cloud_endpoint_hosts(None), (vec![], vec![]));
    let endpoints = json!([
        123,
        "",
        "   ",
        "https://db.prod.example.com:5432",
        "db.prod.example.com",
        "127.0.0.1",
        "203.0.113.88",
        "203.0.113.88",
        "10.0.5.5"
    ]);
    let (names, addrs) = read_cloud_endpoint_hosts(Some(&endpoints));
    assert_eq!(names, vec!["db.prod.example.com"]);
    assert_eq!(addrs, vec!["203.0.113.88", "10.0.5.5"]);

    // get_monitor_target_hosts: None, missing array, non-object step, string & nested destination,
    // dnsMonitor, dnssecMonitor, domainMonitor, snmpMonitor, local filtered, cap at 10
    assert!(get_monitor_target_hosts(None).is_empty());
    assert!(get_monitor_target_hosts(Some(&json!({ "data": {} }))).is_empty());
    let rich_steps = json!({
        "data": {
            "monitorStepsInstanceArray": [
                "not-an-object",
                {
                    "data": {
                        "monitorDestination": "https://h1.example.com/health",
                        "dnsMonitor": { "queryName": "dns.example.com" },
                        "dnssecMonitor": { "domainName": "dnssec.example.com" },
                        "domainMonitor": { "domainName": "domain.example.com" },
                        "snmpMonitor": { "hostname": "snmp.example.com" }
                    }
                },
                {
                    "value": {
                        "monitorDestination": { "value": "127.0.0.1" },
                        "dnsMonitor": { "queryName": "h6.example.com" },
                        "dnssecMonitor": { "domainName": "h7.example.com" },
                        "domainMonitor": { "domainName": "h8.example.com" },
                        "snmpMonitor": { "hostname": "h9.example.com" }
                    }
                },
                {
                    "data": {
                        "monitorDestination": "h10.example.com",
                        "dnsMonitor": { "queryName": "h11.example.com" },
                        "dnssecMonitor": { "domainName": "h12.example.com" }
                    }
                }
            ]
        }
    });
    let targets = get_monitor_target_hosts(Some(&rich_steps));
    assert_eq!(targets.len(), MONITOR_TARGET_MAX_HOSTS);
    assert!(!targets.contains(&"127.0.0.1".to_string()));
    assert!(targets.contains(&"h1.example.com".to_string()));
    assert!(targets.contains(&"snmp.example.com".to_string()));

    // match_monitor_target: empty, URL invalid host, public IP, private IP, local IP, IP mismatch,
    // URL host match vs mismatch, host name short match
    assert_eq!(match_monitor_target("", None, "a.example.com"), None);
    assert_eq!(match_monitor_target("a.example.com", None, ""), None);
    assert_eq!(
        match_monitor_target("https://bad..host/", Some(ENTITY_URL), "bad..host"),
        None
    );
    assert_eq!(
        match_monitor_target("203.0.113.9", Some(ENTITY_IP_ADDRESS), "203.0.113.9"),
        Some(SecurityConnectionVerdict {
            certainty: SecurityConnectionCertainty::Exact,
            reason: SecurityConnectionReason::MonitorTarget,
        })
    );
    assert_eq!(
        match_monitor_target("10.0.0.9", Some(ENTITY_IP_ADDRESS), "10.0.0.9"),
        Some(SecurityConnectionVerdict {
            certainty: SecurityConnectionCertainty::Possible,
            reason: SecurityConnectionReason::PrivateAddress,
        })
    );
    assert_eq!(
        match_monitor_target("127.0.0.1", Some(ENTITY_IP_ADDRESS), "127.0.0.1"),
        None
    );
    assert_eq!(
        match_monitor_target("203.0.113.9", Some(ENTITY_IP_ADDRESS), "203.0.113.10"),
        None
    );
    assert_eq!(
        match_monitor_target("web.example.com", Some(ENTITY_HOST), "203.0.113.10"),
        None
    );
    assert_eq!(
        match_monitor_target(
            "https://checkout.example.com/pay",
            Some(ENTITY_URL),
            "checkout.example.com",
        ),
        Some(SecurityConnectionVerdict {
            certainty: SecurityConnectionCertainty::Exact,
            reason: SecurityConnectionReason::MonitorTarget,
        })
    );
    assert_eq!(
        match_monitor_target(
            "https://checkout.example.com/pay",
            Some(ENTITY_URL),
            "other.example.com",
        ),
        None
    );
}

#[test]
fn lookups_kinds_mentions_windows_owners_observables_and_log_resources() {
    let aws_arn = "arn:aws:ec2:us-east-1:123456789012:instance/i-0abc1234def567890";
    let entities = vec![
        SecurityEntity::new(ENTITY_HOST, ""),
        SecurityEntity::new(ENTITY_HOST, "barehost"),
        SecurityEntity::new(ENTITY_HOST, "barehost"), // duplicate skipped
        SecurityEntity::new(ENTITY_HOST, "api-1.prod.example.com"),
        SecurityEntity::new(ENTITY_IP_ADDRESS, "127.0.0.1"), // local ignored
        SecurityEntity::new(ENTITY_IP_ADDRESS, "2001:0db8::1"),
        SecurityEntity::new(ENTITY_IP_ADDRESS, "203.0.113.7"),
        SecurityEntity::new(ENTITY_URL, "https://127.0.0.1/local"), // local URL ignored
        SecurityEntity::new(ENTITY_URL, "https://[2001:0db8::2]/v1"),
        SecurityEntity::new(ENTITY_URL, "https://app.example.com/v1"),
        SecurityEntity::new(ENTITY_USER, "not-an-email-user"),
        SecurityEntity::new(ENTITY_USER, "alice@example.com"),
        SecurityEntity::new(ENTITY_OTHER, aws_arn),
        SecurityEntity::new(ENTITY_OTHER, aws_arn), // duplicate resource id skipped
    ];
    let lookups = get_security_connection_lookups(&entities);
    assert!(lookups.host_name_prefixes.contains(&"barehost".to_string()));
    assert!(lookups
        .host_name_query_values
        .contains(&"api-1".to_string()));
    assert!(lookups.resource_ids.contains(&aws_arn.to_string()));
    assert!(lookups
        .url_hosts
        .contains(&"2001:db8:0:0:0:0:0:2".to_string()));

    // get_lookup_kinds_of + was_looked_up_everywhere
    assert_eq!(
        get_lookup_kinds_of(&SecurityEntity::new(ENTITY_IP_ADDRESS, "203.0.113.7")).len(),
        4
    );
    assert_eq!(
        get_lookup_kinds_of(&SecurityEntity::new(ENTITY_URL, "https://a.example.com")),
        &[SecurityConnectionKind::Monitor]
    );
    assert_eq!(
        get_lookup_kinds_of(&SecurityEntity::new(ENTITY_USER, "alice@example.com")),
        &[SecurityConnectionKind::User]
    );
    assert_eq!(
        get_lookup_kinds_of(&SecurityEntity::new(ENTITY_OTHER, aws_arn)),
        &[SecurityConnectionKind::CloudResource]
    );
    assert_eq!(
        get_lookup_kinds_of(&SecurityEntity::new(ENTITY_HOST, "api-1")).len(),
        8
    );

    let mut unsure = HashSet::new();
    unsure.insert(SecurityConnectionKind::Monitor);
    assert!(!was_looked_up_everywhere(
        &SecurityEntity::new(ENTITY_URL, "https://a.example.com"),
        &unsure
    ));
    assert!(was_looked_up_everywhere(
        &SecurityEntity::new(ENTITY_USER, "alice@example.com"),
        &unsure
    ));

    // get_monitor_mention_texts covers bare host prefixes, IPv6 URL host, IPv6 address, short name
    let mentions = get_monitor_mention_texts(&lookups);
    assert!(mentions.contains(&"\"barehost.".to_string()));
    assert!(mentions.contains(&"[2001:db8:0:0:0:0:0:2]".to_string()));
    assert!(mentions.contains(&"[2001:0db8::1]".to_string()));
    assert!(mentions.contains(&"//api-1/".to_string()));

    // Windows: clamp_to_now future vs past, get_event_connection_window, get_case_connection_window (>24h clamp)
    let now = Utc
        .with_ymd_and_hms(2026, 2, 1, 12, 0, 0)
        .single()
        .unwrap_or_else(Utc::now);
    let recent = now - Duration::minutes(10);
    let ev_win = get_event_connection_window(recent, now);
    assert_eq!(ev_win.end, now);
    let past = now - Duration::hours(5);
    let ev_past = get_event_connection_window(past, now);
    assert_eq!(ev_past.end, past + Duration::minutes(30));

    let long_case = get_case_connection_window(
        Some(now - Duration::hours(72)),
        Some(now - Duration::hours(1)),
        None,
        now,
    );
    assert_eq!(
        long_case.end - long_case.start,
        Duration::hours(SECURITY_CONNECTION_MAX_WINDOW_IN_HOURS)
    );
    let fallback_case = get_case_connection_window(None, None, None, now);
    assert_eq!(fallback_case.end, now);

    // read_security_log_owners_from_json & dedupe_security_log_owners
    assert!(read_security_log_owners_from_json(None).is_empty());
    let azure_id =
        "/subscriptions/11111111-1111-1111-1111-111111111111/resourceGroups/Prod/providers/Microsoft.Compute/virtualMachines/Vm1";
    let cloud_kind = SecurityConnectionKind::CloudResource.as_str();
    let fn_kind = SecurityConnectionKind::ServerlessFunction.as_str();
    let mut raw_owners = vec![
        json!("not-an-object"),
        json!({ "kind": "unknown", "value": "x" }),
        json!({ "kind": SecurityConnectionKind::Host.as_str(), "value": "web-1" }), // unsupported kind for log owner
        json!({ "kind": fn_kind, "value": "" }),
        json!({ "kind": fn_kind, "value": "x".repeat(SECURITY_LOG_FUNCTION_NAME_MAX_LENGTH + 1) }),
        json!({ "kind": cloud_kind, "value": azure_id }),
        json!({ "kind": cloud_kind, "value": azure_id.to_ascii_lowercase() }), // deduped
        json!({ "kind": fn_kind, "value": "fn-pay" }),
        json!({ "kind": fn_kind, "value": "fn-pay" }), // deduped
    ];
    for i in 0..25 {
        raw_owners.push(json!({ "kind": fn_kind, "value": format!("fn-{i}") }));
    }
    let parsed_owners = read_security_log_owners_from_json(Some(&Value::Array(raw_owners)));
    assert_eq!(parsed_owners.len(), SECURITY_LOG_OWNERS_MAX);

    let mut typed_owners = vec![
        SecurityLogOwner {
            kind: SecurityConnectionKind::Host,
            value: "ignored".to_string(),
        },
        SecurityLogOwner {
            kind: SecurityConnectionKind::ServerlessFunction,
            value: "  ".to_string(),
        },
        SecurityLogOwner {
            kind: SecurityConnectionKind::CloudResource,
            value: azure_id.to_string(),
        },
        SecurityLogOwner {
            kind: SecurityConnectionKind::CloudResource,
            value: azure_id.to_ascii_lowercase(),
        },
        SecurityLogOwner {
            kind: SecurityConnectionKind::ServerlessFunction,
            value: "fn-a".to_string(),
        },
    ];
    for i in 0..25 {
        typed_owners.push(SecurityLogOwner {
            kind: SecurityConnectionKind::ServerlessFunction,
            value: format!("fn-extra-{i}"),
        });
    }
    let deduped = dedupe_security_log_owners(typed_owners);
    assert_eq!(deduped.len(), SECURITY_LOG_OWNERS_MAX);

    // get_record_security_values, get_observable_search_values, get_log_attribute_search_values
    let rec_vals = get_record_security_values(
        &[None, Some(""), Some("Web-1"), Some("web-1"), Some(aws_arn)],
        &["10.0.0.1", "203.0.113.55", "127.0.0.1"],
    );
    assert_eq!(rec_vals, vec!["web-1", aws_arn, "203.0.113.55"]);

    let obs = get_observable_search_values(
        &[
            "".to_string(),
            azure_id.to_string(),
            aws_arn.to_string(),
            "MixedCase".to_string(),
        ],
        4,
    );
    assert_eq!(obs.len(), 4);
    assert_eq!(
        get_log_attribute_search_values(SECURITY_LOG_CLOUD_RESOURCE_ATTRIBUTE, azure_id).len(),
        3
    );
    assert_eq!(
        get_log_attribute_search_values("other.attr", azure_id),
        vec![azure_id.to_string()]
    );

    // read_log_resources_from_json
    let valid_id = Uuid::new_v4().to_string();
    let kind_of = |t: &str| (t == "Host").then_some(SecurityConnectionKind::Host);
    assert!(read_log_resources_from_json(None, kind_of).is_empty());
    let mut raw_res = vec![
        json!("bad"),
        json!({ "id": valid_id }),
        json!({ "type": "Host" }),
        json!({ "type": "Unknown", "id": valid_id }),
        json!({ "type": "Host", "id": "not-a-uuid" }),
    ];
    for _ in 0..10 {
        raw_res.push(json!({ "type": "Host", "id": Uuid::new_v4().to_string() }));
    }
    let parsed_res = read_log_resources_from_json(Some(&Value::Array(raw_res)), kind_of);
    assert_eq!(parsed_res.len(), MAX_REQUEST_LOG_RESOURCES);
}

#[test]
fn telemetry_search_shapes_ipv6_re2_statements_and_row_parsing_cover_all_branches() {
    // is_telemetry_search_text, is_file_hash_like, is_full_host_name
    assert!(!is_telemetry_search_text("abc")); // too short
    assert!(!is_telemetry_search_text("has space"));
    assert!(is_telemetry_search_text("valid-token"));
    assert!(is_file_hash_like("d41d8cd98f00b204e9800998ecf8427e"));
    assert!(!is_file_hash_like("zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz"));
    assert!(!is_full_host_name("barehost"));
    assert!(!is_full_host_name("host.a")); // 1-char TLD
    assert!(!is_full_host_name("host.123")); // numeric TLD
    assert!(is_full_host_name("api.example.com"));

    // get_short_ipv6_address: non-8-group, no zero run >= 2, longest run compressed
    assert_eq!(get_short_ipv6_address("not-ipv6"), "not-ipv6");
    assert_eq!(
        get_short_ipv6_address("2001:db8:1:2:3:4:5:6"),
        "2001:db8:1:2:3:4:5:6"
    );
    assert_eq!(
        get_short_ipv6_address("2001:db8:0:0:1:0:0:0"),
        "2001:db8:0:0:1::"
    );
    assert_eq!(
        get_short_ipv6_address("2001:db8:0:0:0:0:0:1"),
        "2001:db8::1"
    );

    // get_telemetry_value_shape: all 7 shapes + every None branch
    let aws_arn = "arn:aws:ec2:us-east-1:123456789012:instance/i-0abc1234def567890";
    assert_eq!(
        get_telemetry_value_shape(&SecurityEntity::new(ENTITY_PROCESS, "sshd")),
        None
    );
    assert_eq!(
        get_telemetry_value_shape(&SecurityEntity::new(ENTITY_DATA_STORE, "db-prod")),
        None
    );
    assert_eq!(
        get_telemetry_value_shape(&SecurityEntity::new(ENTITY_IP_ADDRESS, "127.0.0.1")),
        None
    );
    assert_eq!(
        get_telemetry_value_shape(&SecurityEntity::new(ENTITY_IP_ADDRESS, "203.0.113.5")),
        Some(SecurityTelemetryValueShape::Ipv4Address)
    );
    assert_eq!(
        get_telemetry_value_shape(&SecurityEntity::new(ENTITY_IP_ADDRESS, "2001:db8::1")),
        Some(SecurityTelemetryValueShape::Ipv6Address)
    );
    assert_eq!(
        get_telemetry_value_shape(&SecurityEntity::new(ENTITY_URL, "https://localhost/admin")),
        None
    );
    assert_eq!(
        get_telemetry_value_shape(&SecurityEntity::new(ENTITY_URL, "https://sub.localhost/a")),
        None
    );
    assert_eq!(
        get_telemetry_value_shape(&SecurityEntity::new(ENTITY_URL, "https://127.0.0.1/a")),
        None
    );
    assert_eq!(
        get_telemetry_value_shape(&SecurityEntity::new(
            ENTITY_URL,
            "https://api.example.com/a"
        )),
        Some(SecurityTelemetryValueShape::Url)
    );
    assert_eq!(
        get_telemetry_value_shape(&SecurityEntity::new(ENTITY_USER, "alice@example.com")),
        Some(SecurityTelemetryValueShape::Email)
    );
    assert_eq!(
        get_telemetry_value_shape(&SecurityEntity::new(ENTITY_USER, "alice_admin")),
        None
    );
    assert_eq!(
        get_telemetry_value_shape(&SecurityEntity::new(ENTITY_OTHER, aws_arn)),
        Some(SecurityTelemetryValueShape::ResourceId)
    );
    assert_eq!(
        get_telemetry_value_shape(&SecurityEntity::new(
            ENTITY_OTHER,
            "d41d8cd98f00b204e9800998ecf8427e"
        )),
        Some(SecurityTelemetryValueShape::Hash)
    );
    assert_eq!(
        get_telemetry_value_shape(&SecurityEntity::new(ENTITY_DOMAIN, "payments.example.com")),
        Some(SecurityTelemetryValueShape::Name)
    );
    assert_eq!(
        get_telemetry_value_shape(&SecurityEntity::new(ENTITY_OTHER, "bareword")),
        None
    );

    // Spellings + RE2 patterns for IPv6, Hash, Name, ResourceId, non-word boundary
    let ipv6_spellings = get_telemetry_attribute_spellings(
        "2001:0DB8:0000:0000::1",
        SecurityTelemetryValueShape::Ipv6Address,
    );
    assert!(ipv6_spellings.contains(&"2001:db8::1".to_string()));
    let hash_spellings = get_telemetry_attribute_spellings(
        "d41d8cd98f00b204e9800998ecf8427e",
        SecurityTelemetryValueShape::Hash,
    );
    assert!(hash_spellings.contains(&"D41D8CD98F00B204E9800998ECF8427E".to_string()));
    let ipv6_pat =
        get_telemetry_message_pattern("2001:db8::1", SecurityTelemetryValueShape::Ipv6Address);
    assert!(ipv6_pat.contains("0-9A-Za-z_:.-"));
    let non_word_pat = get_telemetry_message_pattern(
        "/subscriptions/1111/rg/foo/",
        SecurityTelemetryValueShape::ResourceId,
    );
    assert!(non_word_pat.starts_with("(?i)(?:"));

    // get_telemetry_search_values cap (has_more_values = true) + dedup
    let mut many_entities = vec![
        SecurityEntity::new(ENTITY_IP_ADDRESS, "203.0.113.1"),
        SecurityEntity::new(ENTITY_IP_ADDRESS, "203.0.113.1"), // duplicate
        SecurityEntity::new(ENTITY_PROCESS, "skipped"),
    ];
    for i in 2..=15 {
        many_entities.push(SecurityEntity::new(
            ENTITY_IP_ADDRESS,
            &format!("203.0.113.{i}"),
        ));
    }
    let search = get_telemetry_search_values(&many_entities);
    assert_eq!(search.values.len(), SECURITY_TELEMETRY_MAX_VALUES);
    assert!(search.has_more_values);

    // get_telemetry_places sorting (count desc, message before attribute on tie, alpha on tie, truncate 3)
    let places = get_telemetry_places(
        5,
        &[
            ("resource.service.name".to_string(), 99, "skip".to_string()),
            ("".to_string(), 50, "skip".to_string()),
            ("zero.key".to_string(), 0, "skip".to_string()),
            ("b.attr".to_string(), 5, "v1".to_string()),
            ("a.attr".to_string(), 5, "".to_string()),
            ("top.attr".to_string(), 10, "v2".to_string()),
        ],
    );
    assert_eq!(places.len(), SECURITY_TELEMETRY_MAX_LISTED);
    assert_eq!(places[0].key, "top.attr");
    assert_eq!(places[1].key, SECURITY_TELEMETRY_MESSAGE_PLACE);
    assert_eq!(places[2].key, "a.attr");
    assert_eq!(places[2].value, None);

    // build_security_telemetry_mentions_statement: empty, invalid db, invalid table, Spans table
    let window = SecurityConnectionWindow {
        start: Utc
            .with_ymd_and_hms(2026, 1, 1, 0, 0, 0)
            .single()
            .unwrap_or_else(Utc::now),
        end: Utc
            .with_ymd_and_hms(2026, 1, 2, 0, 0, 0)
            .single()
            .unwrap_or_else(Utc::now),
    };
    assert_eq!(
        build_security_telemetry_mentions_statement(
            SecurityTelemetryTable::Logs,
            "default",
            "LogItemV3",
            Uuid::nil(),
            window,
            &[],
            &TelemetryServiceFilter::default(),
        ),
        Ok(None)
    );
    assert!(build_security_telemetry_mentions_statement(
        SecurityTelemetryTable::Logs,
        "bad-db!",
        "LogItemV3",
        Uuid::nil(),
        window,
        &search.values[..1],
        &TelemetryServiceFilter::default(),
    )
    .is_err());
    assert!(build_security_telemetry_mentions_statement(
        SecurityTelemetryTable::Logs,
        "default",
        "bad-table!",
        Uuid::nil(),
        window,
        &search.values[..1],
        &TelemetryServiceFilter::default(),
    )
    .is_err());
    // What is searched are the logs and the spans of the services that one may read.
    let of_one_service = TelemetryServiceFilter {
        service_ids: Some(vec!["s1".to_string()]),
        ..TelemetryServiceFilter::default()
    };
    for (table, name, end, searched) in [
        (
            SecurityTelemetryTable::Logs,
            "LogItemV3",
            " AND time <= ",
            "multiSearchAny",
        ),
        (
            SecurityTelemetryTable::Spans,
            "SpanItemV3",
            " AND startTime <= ",
            "hasAny",
        ),
    ] {
        let statement = build_security_telemetry_mentions_statement(
            table,
            "default",
            name,
            Uuid::nil(),
            window,
            &search.values[..1],
            &of_one_service,
        );
        let sql = statement.ok().flatten().map(|statement| statement.sql);
        let asked = sql.as_deref().and_then(|sql| sql.split_once(end));
        let before = asked.and_then(|(_, asked)| asked.split_once(searched));
        assert!(
            before.is_some_and(|(before, _)| before.contains(" AND primaryEntityId IN ")),
            "{sql:?}"
        );
    }
    let span_stmt = build_security_telemetry_mentions_statement(
        SecurityTelemetryTable::Spans,
        "default",
        "SpanItemV3",
        Uuid::nil(),
        window,
        &search.values[..2],
        &TelemetryServiceFilter::default(),
    );
    assert!(span_stmt
        .ok()
        .flatten()
        .is_some_and(|s| s.sql.contains("SpanItemV3") && s.sql.contains("startTime")));

    // read_security_telemetry_mention_row: invalid rows + full valid row with object-tuple format
    assert!(read_security_telemetry_mention_row(&json!("not-object"), 2).is_none());
    assert!(
        read_security_telemetry_mention_row(&json!({ "valueIndex": 0, "totalCount": 1 }), 2)
            .is_none()
    );
    assert!(
        read_security_telemetry_mention_row(&json!({ "valueIndex": 3, "totalCount": 1 }), 2)
            .is_none()
    );
    assert!(
        read_security_telemetry_mention_row(&json!({ "valueIndex": 1, "totalCount": 0 }), 2)
            .is_none()
    );
    let src_id = Uuid::new_v4().to_string();
    let row = json!({
        "valueIndex": 1,
        "totalCount": 7,
        "messageTotal": 12,
        "lastSeenAt": "2026-01-01 05:00:00.000",
        "sourceCount": 1,
        "sources": [
            [1], // too short -> skipped
            [2, "Service", "not-a-uuid"], // bad uuid -> skipped
            { "1": 4, "2": "Service", "3": src_id }
        ],
        "places": [
            [
                "client.ip\x00203.0.113.1",
                "client.ip\x00203.0.113.01",
                "\0leading-sep",
                "no-sep",
                123
            ],
            [5, 2, 3, 1, 1]
        ]
    });
    let parsed = read_security_telemetry_mention_row(&row, 2);
    assert!(parsed.is_some());
    if let Some(parsed) = parsed {
        assert_eq!(parsed.value_index, 1);
        assert_eq!(parsed.count, 7);
        assert_eq!(parsed.message_count, 7); // clamped to count
        assert_eq!(parsed.sources.len(), 1);
        assert_eq!(parsed.attribute_keys.len(), 1);
        assert_eq!(parsed.attribute_keys[0].0, "client.ip");
        assert_eq!(parsed.attribute_keys[0].1, 7);
        assert_eq!(parsed.attribute_keys[0].2, "203.0.113.1");
    }
}
