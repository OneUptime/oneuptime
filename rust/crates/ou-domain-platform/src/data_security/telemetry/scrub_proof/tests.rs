use super::evaluator::*;
use super::planner::*;
use super::*;

#[test]
fn placeholder_detection_matches_redacted_masked_and_hashed() {
    assert!(is_scrub_placeholder("[REDACTED]"));
    assert!(is_scrub_placeholder("prefix [REDACTED] suffix"));
    assert!(is_scrub_placeholder("a***@example.com"));
    assert!(is_scrub_placeholder("[HASHED:0123456789abcdef]"));
    assert!(is_scrub_placeholder("[HASHED:deadbeef]"));
    assert!(!is_scrub_placeholder("[HASHED:not-hex!]"));
    assert!(!is_scrub_placeholder("plain value"));
    assert!(!is_scrub_placeholder(""));
}

#[test]
fn planner_orders_candidates_narrowest_first() {
    let target = ScrubTarget {
        signal: ScrubRuleSignal::Log,
        field: ScrubbedField::Attributes,
        key: Some("user.email".to_string()),
    };
    let finding = ScrubPlanFinding {
        data_type_id: "email-address",
        data_category: None,
        location: "attributes.user.email",
        target: &target,
        project_type: None,
    };
    let candidates = plan_scrub_rule_candidates(&finding, &[], None);
    assert_eq!(candidates.len(), 2);
    assert_eq!(candidates[0].source, ScrubRuleSource::TypePattern);
    assert_eq!(candidates[0].pattern_type, "email");
    assert_eq!(candidates[0].scrub_action, "mask");
    assert_eq!(candidates[1].source, ScrubRuleSource::NamedKeys);
    assert_eq!(candidates[1].attribute_keys, vec!["user.email"]);
}

#[test]
fn planner_hashes_ip_address_when_security_events_reads_logs() {
    let target = ScrubTarget {
        signal: ScrubRuleSignal::Log,
        field: ScrubbedField::Attributes,
        key: Some("client.address".to_string()),
    };
    let finding = ScrubPlanFinding {
        data_type_id: "ip-address",
        data_category: None,
        location: "attributes.client.address",
        target: &target,
        project_type: None,
    };
    let without_se = plan_scrub_rule_candidates(&finding, &[], None);
    assert_eq!(without_se[0].scrub_action, "redact");
    assert!(!without_se[0].hashes_for_security_events);

    let with_se = plan_scrub_rule_candidates(&finding, &["logs"], None);
    assert_eq!(with_se[0].scrub_action, "hash");
    assert!(with_se[0].hashes_for_security_events);
}

#[test]
fn planner_adds_context_shape_before_named_keys() {
    let target = ScrubTarget {
        signal: ScrubRuleSignal::Trace,
        field: ScrubbedField::Attributes,
        key: Some("bank.routing".to_string()),
    };
    let finding = ScrubPlanFinding {
        data_type_id: "us-bank-routing-number",
        data_category: None,
        location: "attributes.bank.routing",
        target: &target,
        project_type: None,
    };
    let candidates = plan_scrub_rule_candidates(&finding, &[], None);
    assert!(candidates
        .iter()
        .any(|c| c.source == ScrubRuleSource::ContextPattern));
    assert!(candidates
        .iter()
        .any(|c| c.source == ScrubRuleSource::NamedKeys));
}

#[test]
fn unproven_fallback_prefers_named_keys_for_secrets() {
    let target = ScrubTarget {
        signal: ScrubRuleSignal::Log,
        field: ScrubbedField::Attributes,
        key: Some("api.secret".to_string()),
    };
    let finding = ScrubPlanFinding {
        data_type_id: "aws-access-key",
        data_category: None,
        location: "attributes.api.secret",
        target: &target,
        project_type: None,
    };
    let candidates = plan_scrub_rule_candidates(&finding, &[], None);
    let picked = pick_unproven_scrub_rule_candidate(&candidates, &finding);
    assert_eq!(
        picked.as_ref().map(|c| c.source),
        Some(ScrubRuleSource::NamedKeys)
    );
}

#[test]
fn read_as_sent_number_matches_json_roundtrip_only() {
    assert!(read_as_sent_number("4539148803436467").is_some());
    assert!(read_as_sent_number("0").is_some());
    assert!(read_as_sent_number("-42").is_some());
    assert!(read_as_sent_number("02012345678").is_none());
    assert!(read_as_sent_number("abc").is_none());
}

#[test]
fn merge_rules_rejects_overlapping_parent_child_keys() {
    let a = ScrubRuleCandidate {
        source: ScrubRuleSource::NamedKeys,
        signal: ScrubRuleSignal::Log,
        pattern_type: "namedKeys".to_string(),
        custom_regex: None,
        attribute_keys: vec!["db".to_string()],
        scrub_action: "redact".to_string(),
        fields_to_scrub: "attributes".to_string(),
        hashes_for_security_events: false,
    };
    let b = ScrubRuleCandidate {
        attribute_keys: vec!["db.password".to_string()],
        ..a.clone()
    };
    assert!(!can_merge_scrub_rules(&a, &b, None, None));

    let c = ScrubRuleCandidate {
        attribute_keys: vec!["api_key".to_string()],
        ..a.clone()
    };
    assert!(can_merge_scrub_rules(&b, &c, None, None));
    assert_eq!(
        merge_scrub_rule_keys(&b.attribute_keys, &c.attribute_keys),
        vec!["db.password".to_string(), "api_key".to_string()]
    );
}
