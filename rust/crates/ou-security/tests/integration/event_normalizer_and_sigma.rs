//! Behavioral coverage for `event_normalizer`, `sigma` rule sets, and `watchlist` matching.

use std::collections::BTreeMap;

use ou_security::event_normalizer::{
    attributes_to_json, detect_format, extract_security_events_from_body,
    format_clickhouse_datetime64_ms, format_clickhouse_datetime_secs, normalize_connection_event,
    normalize_security_event, normalize_severity, parse_event_timestamp_ms, SecurityEventFormat,
};
use ou_security::sigma::{
    parse_definition, DetectionRuleDefinition, SigmaComparisonOperator, SigmaCorrelationType,
    SigmaLevel,
};
use ou_security::watchlist::{
    ip_in_cidr, is_file_hash_entity_type, is_ip_entity_type, matches_watchlist_pattern,
    normalize_watchlist_value, parse_cidr, watchlist_entry_matches, OBSERVABLE_FILE_HASH_MD5,
    OBSERVABLE_FILE_HASH_SHA1, OBSERVABLE_FILE_HASH_SHA256, WATCHLIST_ENTITY_DOMAIN,
    WATCHLIST_ENTITY_FILE_HASH, WATCHLIST_ENTITY_IP_ADDRESS, WATCHLIST_ENTITY_USER,
};
use serde_json::{json, Value};

#[test]
fn event_normalizer_envelopes_severities_timestamps_and_clickhouse_json() {
    // Envelope extraction across array, events/entries/logs, single object, multi-line text, empty error
    let from_arr = extract_security_events_from_body(&json!([
        {"msg": "a"},
        "   ",
        "CEF:0|V|P|1|100|Alert|5|",
        42
    ]));
    assert!(from_arr.as_ref().is_ok_and(|v| v.len() == 2));

    for key in ["events", "entries", "logs"] {
        let env =
            extract_security_events_from_body(&json!({ key: [{"a": 1}, "CEF:0|v|p|1|1|n|3|"] }));
        assert!(env.as_ref().is_ok_and(|v| v.len() == 2), "envelope {key}");
    }
    assert!(extract_security_events_from_body(&json!({"single": true}))
        .as_ref()
        .is_ok_and(|v| v.len() == 1));
    assert!(extract_security_events_from_body(&json!(
        "CEF:0|a|b|1|1|x|5|\n\n  LEEF:1.0|a|b|1|e| "
    ))
    .as_ref()
    .is_ok_and(|v| v.len() == 2));
    assert!(extract_security_events_from_body(&json!({})).is_err());
    assert!(extract_security_events_from_body(&json!({"events": []})).is_err());
    assert!(extract_security_events_from_body(&json!(123)).is_err());
    assert!(extract_security_events_from_body(&json!("   \n  ")).is_err());

    // normalize_severity: numeric IDs, CEF 0..10 strings, text levels, unknown
    for (id, expected) in [
        (1, (1, "Informational")),
        (2, (2, "Low")),
        (3, (3, "Medium")),
        (4, (4, "High")),
        (5, (5, "Critical")),
        (6, (6, "Fatal")),
        (99, (99, "Other")),
        (42, (0, "Unknown")),
    ] {
        assert_eq!(
            normalize_severity(Some(id), None),
            (expected.0, expected.1.to_string())
        );
    }
    assert_eq!(
        normalize_severity(None, Some("   ")),
        (1, "Informational".to_string())
    );
    for (cef, expected) in [
        ("0", (1, "Informational")),
        ("1", (1, "Informational")),
        ("2", (2, "Low")),
        ("3", (2, "Low")),
        ("5", (3, "Medium")),
        ("7", (4, "High")),
        ("9", (5, "Critical")),
        ("99", (99, "Other")),
        ("emergency", (6, "Fatal")),
        ("very_high", (5, "Critical")),
        ("alert", (4, "High")),
        ("moderate", (3, "Medium")),
        ("notice", (2, "Low")),
        ("debug", (1, "Informational")),
        ("weird", (0, "Unknown")),
    ] {
        assert_eq!(
            normalize_severity(None, Some(cef)),
            (expected.0, expected.1.to_string()),
            "severity {cef}"
        );
    }

    // parse_event_timestamp_ms: ns, ms, s, float s/ms, ISO + fractional + offset, invalid
    assert_eq!(
        parse_event_timestamp_ms(Some(&json!(1_700_000_000_000_000_000i64))),
        Some(1_700_000_000_000)
    );
    assert_eq!(
        parse_event_timestamp_ms(Some(&json!(1_700_000_000_500i64))),
        Some(1_700_000_000_500)
    );
    assert_eq!(
        parse_event_timestamp_ms(Some(&json!(1_700_000_000i64))),
        Some(1_700_000_000_000)
    );
    assert_eq!(
        parse_event_timestamp_ms(Some(&json!(1_700_000_000.25f64))),
        Some(1_700_000_000_250)
    );
    assert_eq!(
        parse_event_timestamp_ms(Some(&json!(1_700_000_000_123.4f64))),
        Some(1_700_000_000_123)
    );
    assert_eq!(
        parse_event_timestamp_ms(Some(&json!("2026-01-15T10:30:00.5+02:00"))),
        parse_event_timestamp_ms(Some(&json!("2026-01-15T08:30:00.500Z")))
    );
    assert_eq!(
        parse_event_timestamp_ms(Some(&json!("2026-01-15 08:30:00-0100"))),
        parse_event_timestamp_ms(Some(&json!("2026-01-15T09:30:00Z")))
    );
    assert_eq!(parse_event_timestamp_ms(Some(&json!(""))), None);
    assert_eq!(parse_event_timestamp_ms(Some(&json!("short"))), None);
    assert_eq!(
        parse_event_timestamp_ms(Some(&json!("2026/01/15T00:00:00Z"))),
        None
    );
    assert_eq!(
        parse_event_timestamp_ms(Some(&json!("2026-13-01T00:00:00Z"))),
        None
    );
    assert_eq!(
        parse_event_timestamp_ms(Some(&json!("2026-01-15T00:00:00é"))),
        None
    );
    assert_eq!(parse_event_timestamp_ms(Some(&json!(false))), None);

    assert_eq!(
        format_clickhouse_datetime64_ms(1_700_000_000_123),
        "2023-11-14 22:13:20.123"
    );
    assert_eq!(
        format_clickhouse_datetime_secs(1_700_000_000),
        "2023-11-14 22:13:20"
    );

    // OCSF with observables, attacks, and full to_clickhouse_json serialization
    let ocsf_raw = json!({
        "class_uid": 3002,
        "class_name": "Authentication",
        "category_uid": 3,
        "category_name": "Identity & Access Management",
        "activity_name": "Logon",
        "severity_id": 4,
        "status": "Failure",
        "time": "2026-02-01T12:00:00.123Z",
        "metadata": { "uid": "ocsf-1", "product": { "vendor_name": "Okta", "name": "SystemLog" } },
        "finding_info": { "uid": "rule-1", "title": "Impossible travel" },
        "actor": { "user": { "name": "alice" }, "process": { "name": "curl" } },
        "src_endpoint": { "hostname": "edge-1", "ip": "198.51.100.7" },
        "dst_endpoint": { "hostname": "api-1", "ip": "203.0.113.9", "port": "443", "user": { "name": "svc" } },
        "process": {
            "name": "bash",
            "path": "/bin/bash",
            "cmd_line": "bash -c id",
            "parent_process": { "name": "sshd", "file": { "path": "/usr/sbin/sshd" }, "cmd_line": "sshd -D" }
        },
        "http_request": { "url": { "url_string": "https://api.example/login" } },
        "observables": [{ "value": "198.51.100.7" }, "malicious.example"],
        "attacks": [{ "tactic": { "uid": "TA0001" }, "technique": { "uid": "T1078" } }]
    });
    let norm = normalize_security_event(
        "proj-1",
        "svc-1",
        &ocsf_raw,
        None,
        30,
        Some(1_770_000_000_000),
    );
    assert_eq!(norm.event_uid, "ocsf-1");
    assert_eq!(norm.mitre_tactics, vec!["TA0001"]);
    assert_eq!(norm.mitre_techniques, vec!["T1078"]);
    assert!(norm.observables.contains(&"malicious.example".to_string()));
    let ch_json = norm.to_clickhouse_json();
    assert_eq!(ch_json["projectId"], "proj-1");
    assert_eq!(ch_json["primaryEntityType"], "Service");
    assert_eq!(ch_json["classUid"], 3002);
    assert_eq!(ch_json["targetPort"], 443);
    assert_eq!(ch_json["mitreTactics"], json!(["TA0001"]));
    assert_eq!(ch_json["mitreTechniques"], json!(["T1078"]));

    let as_conn = norm.to_normalized_event(true);
    assert_eq!(as_conn.event_uid, "ocsf-1");
    assert_eq!(as_conn.target_port, 443);

    let mut attrs = BTreeMap::new();
    attrs.insert("k".to_string(), "v".to_string());
    assert_eq!(attributes_to_json(&attrs), json!({"k": "v"}));
}

#[test]
fn event_normalizer_cef_leef_dialects_fallbacks_and_connection_normalization() {
    // CEF raw string + CEF wrapped in object
    let cef_str = json!(
        "CEF:0|Palo Alto|PAN-OS|10.1|THREAT-1|SQL Injection|8|src=198.51.100.2 dst=10.0.0.5 dpt=443 suser=alice duser=bob shost=fw1 dhost=db1 rt=1700000000000 msg=Blocked SQLi payload=1=1 extra words"
    );
    assert_eq!(detect_format(&cef_str, None), SecurityEventFormat::Cef);
    let cef = normalize_security_event("p", "e", &cef_str, None, 7, Some(1_700_000_000_000));
    assert_eq!(cef.vendor_name, "Palo Alto");
    assert_eq!(cef.product_name, "PAN-OS");
    assert_eq!(cef.severity_id, 4);
    assert_eq!(cef.principal_user, "alice");
    assert_eq!(cef.target_user, "bob");
    assert_eq!(cef.principal_host, "fw1");
    assert_eq!(cef.target_host, "db1");
    assert_eq!(cef.principal_ip, "198.51.100.2");
    assert_eq!(cef.target_ip, "10.0.0.5");
    assert_eq!(cef.target_port, 443);
    assert_eq!(cef.message, "Blocked SQLi");
    assert_eq!(
        cef.attributes.get("payload").map(String::as_str),
        Some("1=1 extra words")
    );

    let cef_obj = json!({ "raw": "CEF:0|V|P|1|R1|Name|2|src=1.2.3.4" });
    assert_eq!(detect_format(&cef_obj, None), SecurityEventFormat::Cef);
    assert!(normalize_connection_event(&cef_obj, None).is_some());

    // LEEF raw string + LEEF wrapped in message
    let leef_str = json!(
        "LEEF:1.0|IBM|QRadar|7.5|LOGIN_FAIL|\tusrName=mallory\tsrc=198.51.100.9\tdst=10.1.1.1\tdstPort=22\tsev=9\tmsg=SSH brute force"
    );
    assert_eq!(detect_format(&leef_str, None), SecurityEventFormat::Leef);
    let leef = normalize_security_event("p", "e", &leef_str, None, 7, Some(1_700_000_000_000));
    assert_eq!(leef.vendor_name, "IBM");
    assert_eq!(leef.class_name, "LEEF");
    assert_eq!(leef.principal_user, "mallory");
    assert_eq!(leef.target_port, 22);
    assert_eq!(leef.severity_id, 5);
    assert_eq!(leef.message, "SSH brute force");

    let leef_obj = json!({ "message": "LEEF:1.0|IBM|QR|1|E1|sev=low" });
    assert_eq!(detect_format(&leef_obj, None), SecurityEventFormat::Leef);
    assert!(normalize_connection_event(&leef_obj, None).is_some());

    // Mislabelled CrowdSec and NeuVector fall back to Generic
    let fake_cs =
        json!({ "message": "not crowdsec", "user": "carol", "ip": "203.0.113.5", "level": "high" });
    let cs_fb = normalize_security_event(
        "p",
        "e",
        &fake_cs,
        Some(SecurityEventFormat::CrowdSec),
        1,
        Some(1_700_000_000_000),
    );
    assert_eq!(cs_fb.class_name, "Security Event");
    assert_eq!(cs_fb.principal_user, "carol");

    let nv_fb = normalize_security_event(
        "p",
        "e",
        &fake_cs,
        Some(SecurityEventFormat::NeuVector),
        1,
        Some(1_700_000_000_000),
    );
    assert_eq!(nv_fb.class_name, "Security Event");

    // Empty / non-object normalize_connection_event returns None
    assert!(normalize_connection_event(&json!({}), None).is_none());
    assert!(normalize_connection_event(&Value::Null, None).is_none());

    // Real UDM event via normalize_security_event & normalize_connection_event
    let udm_raw = json!({
        "metadata": {
            "event_type": "USER_LOGIN",
            "event_timestamp": "2026-02-01T12:00:00Z",
            "vendor_name": "Okta",
            "product_name": "SSO"
        },
        "principal": { "user": { "userid": "dave" }, "ip": ["198.51.100.33"] },
        "security_result": [{ "action": ["BLOCK"], "severity": "HIGH", "summary": "Blocked login" }]
    });
    assert_eq!(detect_format(&udm_raw, None), SecurityEventFormat::Udm);
    let udm_row = normalize_security_event("p", "e", &udm_raw, None, 10, Some(1_700_000_000_000));
    assert_eq!(udm_row.principal_user, "dave");
    assert!(normalize_connection_event(&udm_raw, None).is_some());

    // Real CrowdSec alert via normalize_connection_event
    let cs_raw = json!({
        "id": 77,
        "scenario": "crowdsecurity/ssh-bf",
        "message": "Ip 198.51.100.88 performed ssh-bf",
        "created_at": "2026-02-01T12:00:00Z",
        "source": { "scope": "Ip", "value": "198.51.100.88", "ip": "198.51.100.88" },
        "events_count": 10,
        "capacity": 5,
        "leakspeed": "10s",
        "simulated": false
    });
    assert_eq!(detect_format(&cs_raw, None), SecurityEventFormat::CrowdSec);
    assert!(normalize_connection_event(&cs_raw, None).is_some());

    // Real NeuVector operational event via normalize_security_event & normalize_connection_event
    let nv_raw = json!({
        "name": "User.Login.Failed",
        "notification": "event",
        "reported_at": "2026-02-01T12:00:00Z",
        "cluster_name": "prod-k8s",
        "host_name": "node-1",
        "user": "admin",
        "user_addr": "198.51.100.44",
        "enforcer_name": "enforcer-1"
    });
    assert_eq!(detect_format(&nv_raw, None), SecurityEventFormat::NeuVector);
    let nv_row = normalize_security_event("p", "e", &nv_raw, None, 10, Some(1_700_000_000_000));
    assert_eq!(nv_row.principal_user, "admin");
    assert!(normalize_connection_event(&nv_raw, None).is_some());
}

#[test]
fn sigma_types_correlation_shapes_and_rule_set_errors() {
    // SigmaComparisonOperator parse, sql, holds
    for (name, sql, expected_gt_5_5, expected_5_5) in [
        ("gt", ">", false, false),
        ("gte", ">=", true, true),
        ("lt", "<", false, false),
        ("lte", "<=", true, true),
        ("eq", "=", true, true),
        ("neq", "!=", false, false),
    ] {
        let parsed = SigmaComparisonOperator::parse(name);
        assert!(parsed.is_some());
        if let Some(op) = parsed {
            assert_eq!(op.sql(), sql);
            assert_eq!(op.holds(5, 5), expected_5_5);
            assert_eq!(op.holds(5, 5), expected_gt_5_5);
        }
    }
    assert!(SigmaComparisonOperator::parse("approx").is_none());
    assert!(SigmaComparisonOperator::Gt.holds(6, 5));
    assert!(SigmaComparisonOperator::Lt.holds(4, 5));
    assert!(SigmaComparisonOperator::Neq.holds(4, 5));

    // SigmaCorrelationType & SigmaLevel Display/parse/is_temporal
    for kind in SigmaCorrelationType::ALL {
        assert_eq!(SigmaCorrelationType::parse(kind.as_str()), Some(kind));
        assert_eq!(kind.to_string(), kind.as_str());
    }
    assert!(SigmaCorrelationType::Temporal.is_temporal());
    assert!(SigmaCorrelationType::TemporalOrdered.is_temporal());
    assert!(!SigmaCorrelationType::EventCount.is_temporal());
    assert_eq!(SigmaLevel::Critical.as_str(), "critical");
    assert_eq!(SigmaLevel::of("informational"), SigmaLevel::Informational);
    assert_eq!(SigmaLevel::of("low"), SigmaLevel::Low);
    assert_eq!(SigmaLevel::of("high"), SigmaLevel::High);
    assert_eq!(SigmaLevel::of("critical"), SigmaLevel::Critical);
    assert_eq!(SigmaLevel::of("other"), SigmaLevel::Medium);
    assert_eq!(SigmaLevel::Informational.as_str(), "informational");
    assert_eq!(SigmaLevel::Low.as_str(), "low");
    assert_eq!(SigmaLevel::Medium.as_str(), "medium");
    assert_eq!(SigmaLevel::High.as_str(), "high");

    // Single rule header / rules / correlation_type / rule_type
    let single_yaml = r#"
title: Single Test Rule
id: 11111111-1111-4111-8111-111111111111
name: r_single
description: Detects test
level: high
tags:
  - attack.initial_access
  - attack.t1078
detection:
  selection:
    principalUser: alice
  condition: selection
"#;
    let single = parse_definition(single_yaml, None);
    assert!(single.is_ok());
    if let Ok(def) = single {
        assert_eq!(def.header().title, "Single Test Rule");
        assert_eq!(def.rules().len(), 1);
        assert_eq!(def.correlation_type(), None);
        assert_eq!(def.rule_type(), "single-event");
    }

    // Correlation types: event_count, value_count, temporal (with nested event_count step), temporal_ordered, new_value
    let rule_a = r#"
title: Rule A
id: 22222222-2222-4222-8222-222222222222
name: rule_a
detection:
  selection:
    principalUser: alice
  condition: selection
"#;
    let rule_b = r#"
title: Rule B
id: 33333333-3333-4333-8333-333333333333
name: rule_b
detection:
  selection:
    activityName: Logon
  condition: selection
"#;

    let nested_temporal = format!(
        "{rule_a}\n---\n{rule_b}\n---\ntitle: Burst A\nname: burst_a\ncorrelation:\n  type: event_count\n  rules:\n    - rule_a\n  group-by:\n    - principalUser\n  timespan: 5m\n  condition:\n    gte: 3\n---\ntitle: Ordered Chain\ncorrelation:\n  type: temporal_ordered\n  rules:\n    - burst_a\n    - rule_b\n  group-by:\n    - principalUser\n  timespan: 15m\n"
    );
    let parsed_nested = parse_definition(&nested_temporal, None);
    assert!(parsed_nested.is_ok(), "{parsed_nested:?}");
    if let Ok(def) = parsed_nested {
        assert_eq!(def.header().title, "Ordered Chain");
        assert_eq!(def.rule_type(), "temporal-ordered");
        assert_eq!(def.rules().len(), 2);
        assert!(matches!(def, DetectionRuleDefinition::Correlation { .. }));
    }

    // Valid new_value & value_count & temporal
    let new_val = format!(
        "{rule_a}\n---\ntitle: New IP\ncorrelation:\n  type: new_value\n  rules: [rule_a]\n  group-by: [principalUser]\n  timespan: 7d\n  condition:\n    field: principalIp\n"
    );
    assert_eq!(
        parse_definition(&new_val, None).map(|d| d.rule_type()),
        Ok("new-value")
    );
    let val_cnt = format!(
        "{rule_a}\n---\ntitle: Many IPs\ncorrelation:\n  type: value_count\n  rules: [rule_a]\n  group-by: [principalUser]\n  timespan: 1h\n  condition:\n    field: principalIp\n    gte: 5\n"
    );
    assert_eq!(
        parse_definition(&val_cnt, None).map(|d| d.rule_type()),
        Ok("value-count")
    );
    let temporal_ok = format!(
        "{rule_a}\n---\n{rule_b}\n---\ntitle: Both\ncorrelation:\n  type: temporal\n  rules: [rule_a, rule_b]\n  group-by: [principalUser]\n  timespan: 10m\n  condition:\n    gte: 2\n"
    );
    assert_eq!(
        parse_definition(&temporal_ok, None).map(|d| d.rule_type()),
        Ok("temporal")
    );

    // Every validation error path in rule_set.rs
    let invalid_cases = [
        // Duplicate names
        format!("{rule_a}\n---\n{rule_a}"),
        // Multiple rules without correlation
        format!("{rule_a}\n---\n{rule_b}"),
        // Self-reading correlation
        "title: Self\nname: c1\ncorrelation:\n  type: event_count\n  rules: [c1]\n  timespan: 5m\n  condition:\n    gte: 2\n".to_string(),
        // Cycle between correlations
        "title: C1\nname: c1\ncorrelation:\n  type: temporal\n  rules: [c2, c1]\n  timespan: 5m\n---\ntitle: C2\nname: c2\ncorrelation:\n  type: temporal\n  rules: [c1, c2]\n  timespan: 5m\n".to_string(),
        // Two outermost correlations
        format!("{rule_a}\n---\ntitle: C1\ncorrelation:\n  type: event_count\n  rules: [rule_a]\n  timespan: 5m\n  condition:\n    gte: 2\n---\ntitle: C2\ncorrelation:\n  type: event_count\n  rules: [rule_a]\n  timespan: 5m\n  condition:\n    gte: 3\n"),
        // Unreferenced orphan rule
        format!("{rule_a}\n---\n{rule_b}\n---\ntitle: C1\ncorrelation:\n  type: event_count\n  rules: [rule_a]\n  timespan: 5m\n  condition:\n    gte: 2\n"),
        // event_count missing condition
        format!("{rule_a}\n---\ntitle: C1\ncorrelation:\n  type: event_count\n  rules: [rule_a]\n  timespan: 5m\n"),
        // event_count with condition.field
        format!("{rule_a}\n---\ntitle: C1\ncorrelation:\n  type: event_count\n  rules: [rule_a]\n  timespan: 5m\n  condition:\n    field: principalIp\n    gte: 2\n"),
        // value_count missing condition.field
        format!("{rule_a}\n---\ntitle: C1\ncorrelation:\n  type: value_count\n  rules: [rule_a]\n  timespan: 5m\n  condition:\n    gte: 2\n"),
        // value_count missing comparisons
        format!("{rule_a}\n---\ntitle: C1\ncorrelation:\n  type: value_count\n  rules: [rule_a]\n  timespan: 5m\n  condition:\n    field: principalIp\n"),
        // temporal with field
        format!("{rule_a}\n---\n{rule_b}\n---\ntitle: C1\ncorrelation:\n  type: temporal\n  rules: [rule_a, rule_b]\n  timespan: 5m\n  condition:\n    field: principalIp\n    gte: 2\n"),
        // temporal with bad threshold
        format!("{rule_a}\n---\n{rule_b}\n---\ntitle: C1\ncorrelation:\n  type: temporal\n  rules: [rule_a, rule_b]\n  timespan: 5m\n  condition:\n    gte: 99\n"),
        // temporal_ordered with condition
        format!("{rule_a}\n---\n{rule_b}\n---\ntitle: C1\ncorrelation:\n  type: temporal_ordered\n  rules: [rule_a, rule_b]\n  timespan: 5m\n  condition:\n    lt: 2\n"),
        // new_value timespan out of 1d..30d
        format!("{rule_a}\n---\ntitle: C1\ncorrelation:\n  type: new_value\n  rules: [rule_a]\n  group-by: [principalUser]\n  timespan: 1h\n  condition:\n    field: principalIp\n"),
        // event_count timespan > 24h
        format!("{rule_a}\n---\ntitle: C1\ncorrelation:\n  type: event_count\n  rules: [rule_a]\n  timespan: 48h\n  condition:\n    gte: 2\n"),
        // new_value missing group-by
        format!("{rule_a}\n---\ntitle: C1\ncorrelation:\n  type: new_value\n  rules: [rule_a]\n  timespan: 7d\n  condition:\n    field: principalIp\n"),
        // new_value missing field
        format!("{rule_a}\n---\ntitle: C1\ncorrelation:\n  type: new_value\n  rules: [rule_a]\n  group-by: [principalUser]\n  timespan: 7d\n"),
        // new_value with comparisons
        format!("{rule_a}\n---\ntitle: C1\ncorrelation:\n  type: new_value\n  rules: [rule_a]\n  group-by: [principalUser]\n  timespan: 7d\n  condition:\n    field: principalIp\n    gte: 2\n"),
        // event_count reading another correlation (not temporal)
        format!("{rule_a}\n---\ntitle: Inner\nname: inner\ncorrelation:\n  type: event_count\n  rules: [rule_a]\n  timespan: 5m\n  condition:\n    gte: 2\n---\ntitle: Outer\ncorrelation:\n  type: event_count\n  rules: [inner]\n  timespan: 5m\n  condition:\n    gte: 2\n"),
        // temporal reading a value_count step (must be event_count)
        format!("{rule_a}\n---\n{rule_b}\n---\ntitle: Inner\nname: inner\ncorrelation:\n  type: value_count\n  rules: [rule_a]\n  timespan: 5m\n  condition:\n    field: principalIp\n    gte: 2\n---\ntitle: Outer\ncorrelation:\n  type: temporal\n  rules: [inner, rule_b]\n  timespan: 10m\n"),
        // temporal reading an event_count step with `lt` instead of `gt`/`gte`
        format!("{rule_a}\n---\n{rule_b}\n---\ntitle: Inner\nname: inner\ncorrelation:\n  type: event_count\n  rules: [rule_a]\n  timespan: 5m\n  condition:\n    lt: 3\n---\ntitle: Outer\ncorrelation:\n  type: temporal\n  rules: [inner, rule_b]\n  timespan: 10m\n"),
    ];
    for (idx, yaml) in invalid_cases.iter().enumerate() {
        assert!(
            parse_definition(yaml, None).is_err(),
            "case {idx} should fail"
        );
    }

    // Resolver error on nested count step missing external reference
    let missing_ref = format!(
        "{rule_b}\n---\ntitle: Burst\nname: burst\ncorrelation:\n  type: event_count\n  rules: [missing_ext]\n  timespan: 5m\n  condition:\n    gte: 2\n---\ntitle: Outer\ncorrelation:\n  type: temporal\n  rules: [burst, rule_b]\n  timespan: 10m\n"
    );
    let resolver = |_: &str| None;
    assert!(parse_definition(&missing_ref, Some(&resolver)).is_err());
    // Without resolver, unresolved reference still parses cleanly
    assert!(parse_definition(&missing_ref, None).is_ok());
}

#[test]
fn watchlist_cidrs_wildcards_hashes_and_normalization() {
    assert_eq!(normalize_watchlist_value(" \"foo\" "), "foo");
    assert_eq!(normalize_watchlist_value("'bar'"), "bar");
    assert_eq!(normalize_watchlist_value(" baz "), "baz");

    assert!(is_ip_entity_type(WATCHLIST_ENTITY_IP_ADDRESS));
    assert!(is_ip_entity_type("CIDR"));
    assert!(!is_ip_entity_type(WATCHLIST_ENTITY_USER));
    assert!(is_file_hash_entity_type(WATCHLIST_ENTITY_FILE_HASH));
    assert!(is_file_hash_entity_type("hash"));
    assert!(!is_file_hash_entity_type(WATCHLIST_ENTITY_DOMAIN));

    assert!(parse_cidr("192.0.2.0/33").is_none());
    assert!(parse_cidr("2001:db8::/129").is_none());
    assert!(parse_cidr("not-a-cidr").is_none());
    assert!(ip_in_cidr("198.51.100.7", "0.0.0.0/0"));
    assert!(ip_in_cidr("2001:db8::1", "::/0"));
    assert!(ip_in_cidr("::ffff:198.51.100.7", "198.51.100.0/24"));
    assert!(!ip_in_cidr("2001:db8::1", "198.51.100.0/24"));
    assert!(!ip_in_cidr("not-an-ip", "198.51.100.0/24"));
    assert!(!ip_in_cidr("198.51.100.7", "bad"));

    assert!(!matches_watchlist_pattern("", "abc"));
    assert!(!matches_watchlist_pattern("abc", ""));
    assert!(matches_watchlist_pattern("exact", "EXACT"));
    assert!(matches_watchlist_pattern(
        "*.evil.example",
        "a.b.evil.example"
    ));
    assert!(matches_watchlist_pattern("a**b*c", "axxxbyyyc"));
    assert!(!matches_watchlist_pattern(
        "prefix*mid*end",
        "wrongprefixmidend"
    ));
    assert!(!matches_watchlist_pattern(
        "prefix*missing*end",
        "prefixend"
    ));
    assert!(!matches_watchlist_pattern("ab*ba", "aba"));

    assert!(!watchlist_entry_matches(WATCHLIST_ENTITY_USER, "", "alice"));
    assert!(watchlist_entry_matches(
        WATCHLIST_ENTITY_IP_ADDRESS,
        "198.51.100.7",
        "::ffff:198.51.100.7"
    ));
    assert!(watchlist_entry_matches(
        WATCHLIST_ENTITY_IP_ADDRESS,
        "198.51.100.0/24",
        "198.51.100.55"
    ));
    assert!(watchlist_entry_matches(
        WATCHLIST_ENTITY_FILE_HASH,
        "deadbeef",
        &format!("{OBSERVABLE_FILE_HASH_SHA256}DEADBEEF")
    ));
    assert!(watchlist_entry_matches(
        WATCHLIST_ENTITY_FILE_HASH,
        "deadbeef",
        &format!("{OBSERVABLE_FILE_HASH_SHA1}deadbeef")
    ));
    assert!(watchlist_entry_matches(
        WATCHLIST_ENTITY_FILE_HASH,
        "deadbeef",
        &format!("{OBSERVABLE_FILE_HASH_MD5}deadbeef")
    ));
    assert!(watchlist_entry_matches(
        WATCHLIST_ENTITY_DOMAIN,
        "*.bad.example",
        "sub.bad.example"
    ));
}
