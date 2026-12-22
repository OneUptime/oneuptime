use super::*;
use ou_security::sigma::parse_definition;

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
