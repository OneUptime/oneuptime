use super::findings::{group_entities, risk_findings_for_matches};
use super::*;
use crate::detection_reads::DetectionMatchGroup;
use ou_security::sigma::{parse_definition, DetectionRuleHeader, SigmaLevel};

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn at(text: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(text)
        .map(|at| at.with_timezone(&Utc))
        .unwrap_or_default()
}

#[test]
fn a_scheduled_run_judges_what_arrived_since_its_last_run_two_minutes_behind() {
    let now = at("2026-01-01T12:00:30.500Z");
    let range = scheduled_arrival_range(now, Some(at("2026-01-01T11:50:00.900Z")), Some(5), None);
    assert_eq!(range.arrived_after, at("2026-01-01T11:50:00Z"));
    assert_eq!(range.arrived_until, at("2026-01-01T11:58:30Z"));
    let first = scheduled_arrival_range(now, None, Some(5), None);
    assert_eq!(first.arrived_after, at("2026-01-01T11:53:30Z"));
}

#[test]
fn a_rule_off_for_long_reads_a_day_unless_it_is_catching_up_after_failures() {
    let now = at("2026-01-10T00:02:00Z");
    let last = Some(at("2026-01-01T00:00:00Z"));
    let off = scheduled_arrival_range(now, last, Some(5), None);
    assert_eq!(off.arrived_after, at("2026-01-09T00:00:00Z"));
    let failing = scheduled_arrival_range(now, last, Some(5), Some(at("2026-01-09T23:00:00Z")));
    assert_eq!(failing.arrived_after, at("2026-01-01T00:00:00Z"));
    let stretch = next_stretch(failing.arrived_after, failing.arrived_until);
    assert_eq!(stretch.arrived_until, at("2026-01-02T00:00:00Z"));
}

#[test]
fn a_failing_rule_backs_off_to_its_interval_or_an_hour() {
    let failed = at("2026-01-01T10:00:00Z");
    let rule = DetectionRule {
        id: Uuid::nil(),
        project_id: Uuid::nil(),
        name: String::new(),
        description: String::new(),
        sigma_rule_yaml: String::new(),
        interval: Some(240),
        group_by_field: None,
        distinct_count_field: None,
        match_count_threshold: 1,
        should_create_alert: None,
        should_write_detection_finding: None,
        should_create_incident: None,
        should_create_case: None,
        risk_score: None,
        alert_severity_id: None,
        incident_severity_id: None,
        last_evaluated_at: Some(at("2026-01-01T06:00:00Z")),
        evaluating_until: None,
        last_failed_at: Some(failed),
        is_enabled: true,
        is_real_time: false,
    };
    assert_eq!(rule.due_time(), at("2026-01-01T10:58:00Z"));
    assert!(!rule.counts_in_windows());
}

#[test]
fn a_stopped_run_is_judged_again_exactly() {
    assert_eq!(
        stretch_to_judge_again(
            Some(at("2026-01-01T00:00:00.400Z")),
            Some(at("2026-01-01T00:05:00Z"))
        ),
        Some(ArrivalRange {
            arrived_after: at("2026-01-01T00:00:00Z"),
            arrived_until: at("2026-01-01T00:05:00Z"),
        })
    );
    assert_eq!(
        stretch_to_judge_again(
            Some(at("2026-01-01T00:05:00Z")),
            Some(at("2026-01-01T00:05:00Z"))
        ),
        None
    );
}

#[test]
fn windows_are_cut_on_the_clock_and_a_run_reads_twelve_at_most() {
    let (start, end) = count_window(at("2026-01-01T00:07:30Z"), Some(5));
    assert_eq!(start, at("2026-01-01T00:05:00Z"));
    assert_eq!(end, at("2026-01-01T00:10:00Z"));
    let range = ArrivalRange {
        arrived_after: at("2026-01-01T00:00:00Z"),
        arrived_until: at("2026-01-01T02:00:00Z"),
    };
    let windows: Vec<ArrivalWindow> = (0..14)
        .map(|i| ArrivalWindow {
            window_start: at("2026-01-01T00:00:00Z") + Duration::minutes(5 * i),
            first_arrived_at: at("2026-01-01T00:00:10Z") + Duration::minutes(5 * i),
        })
        .collect();
    let (until, picked, first_second) = pick_arrival_windows(&windows, &range, 12);
    assert!(!first_second);
    assert_eq!(picked.len(), 12);
    assert_eq!(until, at("2026-01-01T01:00:09Z"));
}

#[test]
fn a_correlation_that_reaches_past_the_events_kept_says_so() -> TestResult {
    let definition = |timespan: &str| {
        parse_definition(
            &format!("title: New address\ncorrelation:\n  type: new_value\n  rules: [s]\n  group-by: user\n  timespan: {timespan}\n  condition: {{field: src_ip}}\n---\nname: s\ndetection:\n  a: [x]\n  condition: a"),
            None,
        )
    };
    let notice = |timespan: &str, days: i64| match definition(timespan) {
        Ok(DetectionRuleDefinition::Correlation {
            correlation, steps, ..
        }) => describe_retention(
            &Correlation {
                correlation: &correlation,
                steps: &steps,
            },
            days,
        ),
        _ => Some("no correlation".to_string()),
    };
    assert_eq!(notice("15d", 15), None);
    assert_eq!(
        notice("30d", 15).as_deref(),
        Some("This run looked back 15 days, not the 30 days this rule asks for: security events are kept for 15 days, so a value last seen before then reads as new. Keep them for at least 30 days under Project Settings > Telemetry & APM > Data Retention, or shorten the rule's timespan to 15 days.")
    );
    Ok(())
}

#[test]
fn an_overflow_says_what_was_opened_and_recorded() {
    assert_eq!(
        describe_overflow(1234, false, 100, true),
        "This run matched 1,234 groups. Alerts, incidents and cases opened for the 100 with the most matches; every one of them is a Detection Finding. Raise the Match Count Threshold, or group by a coarser field."
    );
}

#[test]
fn risk_findings_only_score_grouped_entities_not_sample_observables() {
    let make_rule = |group_by_field: Option<&str>, risk_score: Option<i64>| DetectionRule {
        id: Uuid::new_v4(),
        project_id: Uuid::new_v4(),
        name: "Test Rule".to_string(),
        description: String::new(),
        sigma_rule_yaml: String::new(),
        interval: Some(5),
        group_by_field: group_by_field.map(str::to_string),
        distinct_count_field: None,
        match_count_threshold: 1,
        should_create_alert: None,
        should_write_detection_finding: None,
        should_create_incident: None,
        should_create_case: None,
        risk_score,
        alert_severity_id: None,
        incident_severity_id: None,
        last_evaluated_at: None,
        evaluating_until: None,
        last_failed_at: None,
        is_enabled: true,
        is_real_time: false,
    };
    let header = DetectionRuleHeader {
        id: "r1".to_string(),
        title: "Test Rule".to_string(),
        description: String::new(),
        level: SigmaLevel::High,
        mitre_tactics: vec!["TA0006".to_string()],
        mitre_techniques: vec!["T1110".to_string()],
    };
    let seen_at = at("2026-01-01T12:00:00Z");

    // 1. A rule that groups by nothing adds no risk even when matched events carry observables.
    let ungrouped_rule = make_rule(None, None);
    let ungrouped_match = DetectionMatchGroup {
        group_value: String::new(),
        match_count: 3,
        sample_observables: vec![
            "203.0.113.5".to_string(),
            "alice@example.com".to_string(),
            "198.51.100.7".to_string(),
        ],
        ..DetectionMatchGroup::default()
    };
    assert!(
        !group_entities(&ungrouped_rule, &ungrouped_match).is_empty(),
        "case entities still include sample observables"
    );
    let ungrouped_risk = risk_findings_for_matches(
        &ungrouped_rule,
        &header,
        "Rule A",
        "High",
        seen_at,
        &[ungrouped_match],
        |_| (None, Vec::new()),
    );
    assert!(ungrouped_risk.is_empty());

    // 2. A rule grouped by principalUser adds risk only to that user, never to IPs in observables.
    let user_rule = make_rule(Some("principalUser"), Some(80));
    let user_match = DetectionMatchGroup {
        group_value: "root".to_string(),
        match_count: 1,
        sample_observables: vec!["198.51.100.7".to_string(), "203.0.113.5".to_string()],
        ..DetectionMatchGroup::default()
    };
    let user_risk = risk_findings_for_matches(
        &user_rule,
        &header,
        "Rule C",
        "High",
        seen_at,
        &[user_match],
        |_| (Some("f1".to_string()), Vec::new()),
    );
    assert_eq!(user_risk.len(), 1);
    assert_eq!(
        user_risk[0].entities,
        vec![("User".to_string(), "root".to_string())]
    );
    assert_eq!(user_risk[0].observation.points, 80);

    // 3. A rule grouped by a non-risk entity type (processName) adds nothing despite IP observables.
    let process_rule = make_rule(Some("processName"), None);
    let process_match = DetectionMatchGroup {
        group_value: "powershell.exe".to_string(),
        match_count: 2,
        sample_observables: vec!["203.0.113.5".to_string()],
        ..DetectionMatchGroup::default()
    };
    assert!(risk_findings_for_matches(
        &process_rule,
        &header,
        "Rule Proc",
        "High",
        seen_at,
        &[process_match],
        |_| (None, Vec::new()),
    )
    .is_empty());

    // 4. A correlation rule adds risk only to each risk-eligible group_fields entry, not observables.
    let corr_rule = make_rule(None, None);
    let corr_match = DetectionMatchGroup {
        group_value: "alice | 203.0.113.7".to_string(),
        group_fields: Some(vec![
            ("principalUser".to_string(), "alice".to_string()),
            ("principalIp".to_string(), "203.0.113.7".to_string()),
            ("targetResource".to_string(), "s3://bucket".to_string()),
        ]),
        match_count: 4,
        sample_observables: vec!["198.51.100.99".to_string(), "bob@example.com".to_string()],
        ..DetectionMatchGroup::default()
    };
    let corr_risk = risk_findings_for_matches(
        &corr_rule,
        &header,
        "Rule Corr",
        "High",
        seen_at,
        &[corr_match],
        |_| (None, Vec::new()),
    );
    assert_eq!(corr_risk.len(), 1);
    assert_eq!(
        corr_risk[0].entities,
        vec![
            ("User".to_string(), "alice".to_string()),
            ("IP Address".to_string(), "203.0.113.7".to_string()),
        ]
    );
    assert_eq!(corr_risk[0].observation.points, 50);

    // 5. A rule grouped by a data store scores the data store itself and ignores other observables.
    let store = "data-store:cloud:aws:AWS S3 Bucket:arn:aws:s3:::orders-exports";
    let store_rule = make_rule(Some("oneuptime.data_store.entity"), None);
    let store_match = DetectionMatchGroup {
        group_value: store.to_string(),
        match_count: 1,
        sample_observables: vec!["203.0.113.99".to_string()],
        ..DetectionMatchGroup::default()
    };
    let store_risk = risk_findings_for_matches(
        &store_rule,
        &header,
        "Rule Store",
        "High",
        seen_at,
        &[store_match],
        |_| (None, Vec::new()),
    );
    assert_eq!(store_risk.len(), 1);
    assert_eq!(
        store_risk[0].entities,
        vec![("Data Store".to_string(), store.to_string())]
    );

    // 6. Zero risk score or Informational severity yields no risk findings.
    let zero_rule = make_rule(Some("principalIp"), Some(0));
    let ip_match = DetectionMatchGroup {
        group_value: "203.0.113.5".to_string(),
        match_count: 1,
        ..DetectionMatchGroup::default()
    };
    assert!(risk_findings_for_matches(
        &zero_rule,
        &header,
        "Zero",
        "Critical",
        seen_at,
        std::slice::from_ref(&ip_match),
        |_| (None, Vec::new()),
    )
    .is_empty());
    let info_rule = make_rule(Some("principalIp"), None);
    assert!(risk_findings_for_matches(
        &info_rule,
        &header,
        "Info",
        "Informational",
        seen_at,
        &[ip_match],
        |_| (None, Vec::new()),
    )
    .is_empty());
}
