use super::*;

#[test]
fn reason_fills_values_numbers_and_nested_parts() {
    let inner = cloud_waf_reason(
        cloud_waf_reasons::FULL,
        [("policy", "prod-waf")],
        [("addresses", 5400.0)],
    );
    let framed = SecurityBlockReason::frame(reason_frames::NOT_APPLIED, Some(inner));
    let Some(framed) = framed else {
        return;
    };
    assert_eq!(
        framed.fill_english(),
        "Not applied: prod-waf is full: OneUptime's rules there hold 5,400 addresses, the most it keeps in one policy."
    );
    let roundtrip = SecurityBlockReason::from_json(&framed.to_json());
    assert_eq!(roundtrip, Some(framed));
}

#[test]
fn slot_planner_fills_existing_then_allocates_new_and_empties_removed() {
    let slots = vec![CloudWafValueSlot {
        index: 1,
        priority: 1,
        values: vec!["1.1.1.1".to_string(), "2.2.2.2".to_string()],
        is_frozen: false,
    }];
    let plan = plan_slots(
        &slots,
        &["3.3.3.3".to_string(), "4.4.4.4".to_string()],
        &["1.1.1.1".to_string()],
        2,
        2,
        &[2, 3],
        Some(1),
    );
    assert!(plan.is_changed);
    assert_eq!(plan.slots.len(), 2);
    assert_eq!(plan.slots[0].values, vec!["2.2.2.2", "3.3.3.3"]);
    assert_eq!(plan.slots[1].priority, 2);
    assert_eq!(plan.slots[1].values, vec!["4.4.4.4"]);
    assert!(plan.added.iter().all(|a| a.is_done));
}

#[test]
fn azure_wildcard_permission_matching_handles_actions_and_not_actions() {
    let perms = vec![(
        vec!["Microsoft.Network/*".to_string()],
        vec!["Microsoft.Network/FrontDoorWebApplicationFirewallPolicies/write".to_string()],
    )];
    assert!(is_azure_action_permitted(
        "Microsoft.Network/FrontDoorWebApplicationFirewallPolicies/read",
        &perms
    ));
    assert!(!is_azure_action_permitted(
        "Microsoft.Network/FrontDoorWebApplicationFirewallPolicies/write",
        &perms
    ));
}

#[test]
fn cloud_armor_rule_reader_parses_basic_and_user_ip_expressions() {
    let basic = build_cloud_armor_rule(
        10,
        "1a2b3c4d",
        1,
        &["203.0.113.7".to_string(), "203.0.114.0/24".to_string()],
        "origin.ip",
    );
    let parsed = read_cloud_armor_rule(&basic);
    assert_eq!(parsed.attribute.as_deref(), Some("origin.ip"));
    assert_eq!(parsed.values, vec!["203.0.113.7", "203.0.114.0/24"]);
    assert_eq!(
        read_cloud_armor_rule_index(&parsed.description, "1a2b3c4d"),
        Some(1)
    );

    assert!(is_any_oneuptime_cloud_armor_rule(&parsed.description));
    assert!(!is_any_oneuptime_cloud_armor_rule(
        "OneUptime blocklist aller Büros"
    ));

    let user_ip = build_cloud_armor_rule(
        11,
        "1a2b3c4d",
        2,
        &["203.0.113.8".to_string()],
        "origin.user_ip",
    );
    let parsed_user = read_cloud_armor_rule(&user_ip);
    assert_eq!(parsed_user.attribute.as_deref(), Some("origin.user_ip"));
    assert_eq!(parsed_user.values, vec!["203.0.113.8"]);
}
