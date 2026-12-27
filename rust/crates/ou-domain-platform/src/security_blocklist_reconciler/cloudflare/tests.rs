use super::*;
use serde_json::json;

#[test]
fn parses_skip_rules_and_oneuptime_comments() {
    let expr = "(ip.src in { 203.0.113.7 198.51.100.0/24 }) or ip.src eq 203.0.113.9 and not ip.src eq 203.0.113.10";
    assert_eq!(
        read_skip_rule_addresses(expr),
        vec!["203.0.113.7", "198.51.100.0/24", "203.0.113.9"]
    );
    // A rule may name a host in any script beside the addresses.
    let expr = "http.host eq \"İZMİR.example.com\" or ip.src eq 203.0.113.11 or not (ip.src in {203.0.113.12})";
    assert_eq!(read_skip_rule_addresses(expr), vec!["203.0.113.11"]);
    assert!(is_oneuptime_comment("OneUptime case CASE-12 until lifted"));
    assert!(is_oneuptime_comment(
        "OneUptime blocklist until 2026-11-21 10:00 UTC"
    ));
    assert!(!is_oneuptime_comment("Added manually by ops"));
    let pid = Uuid::new_v4();
    assert_eq!(
        read_list_project_id(&list_description(pid)),
        Some(pid.to_string().to_lowercase())
    );
}

#[test]
fn read_failure_at_and_describe_rule_problems_cover_all_zone_states() {
    // read_failure_at
    assert_eq!(read_failure_at(None), None);
    assert_eq!(read_failure_at(Some(&json!({}))), None);
    assert_eq!(
        read_failure_at(Some(
            &json!({ "error": "  ", "errorAt": "2026-01-01T00:00:00Z" })
        )),
        None
    );
    assert_eq!(
        read_failure_at(Some(&json!({ "error": "boom", "errorAt": "  " }))),
        None
    );
    assert_eq!(
        read_failure_at(Some(
            &json!({ "error": "boom", "errorAt": " 2026-01-01T00:00:00Z " })
        )),
        Some("2026-01-01T00:00:00Z".to_string())
    );

    let zone = |name: &str, state: CloudflareRuleState| ZoneStatus {
        id: format!("z-{name}"),
        name: name.to_string(),
        plan: CloudflarePlan::Pro,
        rules_used: 1,
        rules_limit: 20,
        rules: vec![ZoneRuleStatus {
            action: Action::Block.as_str().to_string(),
            state,
            rule_id: None,
        }],
        skip_addresses: None,
    };
    let status_with = |zones: Vec<ZoneStatus>| BlockingStatus {
        checked_at: "2026-01-01T00:00:00Z".to_string(),
        account_id: "acct-1".to_string(),
        plan: CloudflarePlan::Pro,
        actions: Vec::new(),
        zones,
        usage: UsageStatus {
            items: 0,
            limit: None,
        },
        setup_done_for: None,
        removal_done_for: None,
        removal_left: None,
        error: None,
        error_at: None,
    };

    // 0 problems -> None
    assert_eq!(
        describe_rule_problems(
            &status_with(vec![zone("a.example", CloudflareRuleState::Enforcing)]),
            Action::Block
        ),
        None
    );

    // 1 problem across each broken state
    for (state, verb) in [
        (CloudflareRuleState::TurnedOff, "was turned off"),
        (CloudflareRuleState::Deleted, "was deleted"),
        (CloudflareRuleState::Changed, "was changed"),
        (CloudflareRuleState::NotSetUp, "is not set up yet"),
    ] {
        let msg =
            describe_rule_problems(&status_with(vec![zone("a.example", state)]), Action::Block);
        assert_eq!(
            msg.as_deref(),
            Some(format!("Your rule in a.example {verb}: blocks there are not enforced").as_str())
        );
    }

    // 2 zones, same state -> plural verb
    assert_eq!(
        describe_rule_problems(
            &status_with(vec![
                zone("a.example", CloudflareRuleState::TurnedOff),
                zone("b.example", CloudflareRuleState::TurnedOff),
            ]),
            Action::Block
        )
        .as_deref(),
        Some(
            "Your rules in a.example and b.example were turned off: blocks there are not enforced"
        )
    );

    // >3 zones, same state -> "and N more"
    assert_eq!(
        describe_rule_problems(
            &status_with(vec![
                zone("a.example", CloudflareRuleState::NotSetUp),
                zone("b.example", CloudflareRuleState::NotSetUp),
                zone("c.example", CloudflareRuleState::NotSetUp),
                zone("d.example", CloudflareRuleState::NotSetUp),
            ]),
            Action::Block
        )
        .as_deref(),
        Some(
            "Your rules in a.example, b.example, c.example and 1 more are not set up yet: blocks there are not enforced"
        )
    );

    // Mixed states -> generic "are not in place"
    assert_eq!(
        describe_rule_problems(
            &status_with(vec![
                zone("a.example", CloudflareRuleState::TurnedOff),
                zone("b.example", CloudflareRuleState::Deleted),
            ]),
            Action::Block
        )
        .as_deref(),
        Some(
            "Your rules in a.example and b.example are not in place: blocks there are not enforced"
        )
    );
}
