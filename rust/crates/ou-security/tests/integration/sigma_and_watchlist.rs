//! Behavioral coverage for `sigma` rule sets and `watchlist` matching.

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
