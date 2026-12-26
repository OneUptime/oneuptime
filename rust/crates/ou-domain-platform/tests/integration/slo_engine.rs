//! Comprehensive unit & HTTP integration tests for the Wave 5 SLO engine (`ou_domain_platform::slo`).
use crate::common;
use crate::common::{
    api_key_headers, bearer, master_api_key_headers, member_headers, outsider_headers,
    project_api_key_headers, send, send_json, user_headers, TestResult,
};
use axum::http::{Method, StatusCode};
use chrono::{DateTime, Duration, TimeZone, Utc};
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_db_pg::{ModelEventEmitters, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_platform::pg_store::PgPlatformStore;
use ou_domain_platform::slo::{
    calendar_month_window, compute_burn_rate, compute_counter_metric_sli, compute_error_budget,
    compute_event_sli, compute_histogram_metric_sli, compute_slo_policy_tier, compute_slo_status,
    compute_time_sli, decide_release_check, evaluate_deploy_gate, floor_to_request_step,
    is_entry_span, is_good_request_span, matches_metric_filter, merge_intervals,
    missing_recommended_burn_rate_rules, missing_recommended_policy_tiers,
    parse_release_check_options, plan_request_counting, policy_tier_exit_percentage,
    recommended_burn_rate_rules, recommended_policy_tiers, rolling_compliance_window,
    round_for_display, settled_request_step_end, validate_metric_query_config,
    validate_target_percentage, CounterSeriesSample, HistogramBucket, ReleaseCheckMeasurement,
    ReleaseCheckOptions, ReleaseCheckVerdict, TimeInterval, TimeSliInput,
};
use ou_domain_platform::state::{
    MonitorTimelineEntry, PlatformConfig, PlatformStore, SliType, SloBurnRateRuleRecord,
    SloErrorBudgetPolicyTierRecord, SloEventBucket, SloMetricKind, SloMetricQueryConfig,
    SloMultiMonitorMode, SloRecord, SloStatus, SloWindowType,
};
use ou_domain_platform::PlatformError;
use serde_json::{json, Map};
use std::collections::BTreeMap;
use std::sync::Arc;
use uuid::Uuid;

fn dt(y: i32, m: u32, d: u32, hh: u32, mm: u32, ss: u32) -> TestResult<DateTime<Utc>> {
    Utc.with_ymd_and_hms(y, m, d, hh, mm, ss)
        .single()
        .ok_or_else(|| "invalid test date".into())
}

#[test]
fn slo_target_validation_display_rounding_and_error_budget() -> TestResult {
    for bad in [0.0, -5.0, 100.0, 100.5, f64::NAN, f64::INFINITY] {
        assert!(
            validate_target_percentage(bad).is_err(),
            "expected err for {bad}"
        );
    }
    assert!(validate_target_percentage(99.9).is_ok());

    // Display-only floor rounding (never rounds up!)
    assert!((round_for_display(99.9999, 2) - 99.99).abs() < 1e-12);
    assert!((round_for_display(f64::NAN, 2) - 0.0).abs() < 1e-12);

    // Signed error budget: 99.9% target over 1000s -> allowed 1.0s; bad=1.5s -> -0.5s (-50%)
    let over = compute_error_budget(Some(1.5), None, 1000.0, 99.9)?;
    assert!((over.budget_total - 1.0).abs() < 1e-9);
    assert!((over.budget_remaining - (-0.5)).abs() < 1e-9);
    assert!((over.budget_remaining_percentage - (-50.0)).abs() < 1e-9);

    // Budget from sliPercentage only, capped at 100% above
    let full = compute_error_budget(None, Some(100.0), 1000.0, 99.0)?;
    assert!((full.budget_remaining_percentage - 100.0).abs() < 1e-9);

    // Zero total -> full 100% remaining
    let zero = compute_error_budget(Some(0.0), None, 0.0, 99.9)?;
    assert!((zero.budget_remaining_percentage - 100.0).abs() < 1e-9);

    // Missing both bad and sliPercentage -> error
    assert!(compute_error_budget(None, None, 1000.0, 99.9).is_err());

    // Burn rate: 0 when total == 0, else (bad/total)/(1 - target/100)
    assert!((compute_burn_rate(0.0, 0.0, 99.9)? - 0.0).abs() < 1e-12);
    let br = compute_burn_rate(14.4, 1000.0, 99.9)?;
    assert!((br - 14.4).abs() < 1e-9);

    Ok(())
}

#[test]
fn slo_monitor_uptime_any_down_and_average_exclude_monitoring_off_and_pre_first_check() -> TestResult
{
    let t0 = dt(2026, 3, 1, 10, 0, 0)?;
    let t1 = dt(2026, 3, 1, 10, 30, 0)?;
    let t2 = dt(2026, 3, 1, 11, 0, 0)?;
    let t3 = dt(2026, 3, 1, 12, 0, 0)?;

    // Merge intervals sanity (overlapping + adjacent + inverted skipped)
    let merged = merge_intervals(&[
        TimeInterval { start: t0, end: t2 },
        TimeInterval { start: t1, end: t3 },
        TimeInterval { start: t2, end: t0 },
    ]);
    assert_eq!(merged.len(), 1);
    assert_eq!(merged[0].start, t0);
    assert_eq!(merged[0].end, t3);

    // Critical AnyDown correctness case:
    // Monitor A Offline 10:00-11:00 (3600s), Up 11:00-12:00
    // Monitor B Up 10:30-12:00 (with monitoring off 10:00-10:30)
    // AnyDown downtime MUST be full 3600s (NOT 1800s!) over 7200s = 50% SLI.
    let timelines = vec![
        MonitorTimelineEntry {
            monitor_id: "m1".to_string(),
            status_id: "offline".to_string(),
            starts_at: t0,
            ends_at: Some(t2),
            is_monitoring_off: false,
        },
        MonitorTimelineEntry {
            monitor_id: "m1".to_string(),
            status_id: "up".to_string(),
            starts_at: t2,
            ends_at: Some(t3),
            is_monitoring_off: false,
        },
        MonitorTimelineEntry {
            monitor_id: "m2".to_string(),
            status_id: "off".to_string(),
            starts_at: t0,
            ends_at: Some(t1),
            is_monitoring_off: true,
        },
        MonitorTimelineEntry {
            monitor_id: "m2".to_string(),
            status_id: "up".to_string(),
            starts_at: t1,
            ends_at: Some(t3),
            is_monitoring_off: false,
        },
    ];

    let mids = vec!["m1".to_string(), "m2".to_string()];
    let down_ids = vec!["offline".to_string()];
    let mut fma = BTreeMap::new();

    let any_down = compute_time_sli(TimeSliInput {
        monitor_ids: &mids,
        timelines: &timelines,
        downtime_status_ids: &down_ids,
        first_measured_at: &fma,
        window_start: t0,
        window_end: t3,
        now: t3,
        mode: SloMultiMonitorMode::AnyDown,
    });
    assert!((any_down.bad_seconds - 3600.0).abs() < 1e-6);
    assert!((any_down.total_seconds - 7200.0).abs() < 1e-6);
    assert!((any_down.sli_percentage - 50.0).abs() < 1e-6);

    // MonitorSecondsAverage: m1 monitored 7200s (3600s down) + m2 monitored 5400s (0s down)
    // Total = 12600s, bad = 3600s -> SLI = (1 - 3600/12600) * 100
    let avg = compute_time_sli(TimeSliInput {
        monitor_ids: &mids,
        timelines: &timelines,
        downtime_status_ids: &down_ids,
        first_measured_at: &fma,
        window_start: t0,
        window_end: t3,
        now: t3,
        mode: SloMultiMonitorMode::MonitorSecondsAverage,
    });
    assert!((avg.bad_seconds - 3600.0).abs() < 1e-6);
    assert!((avg.total_seconds - 12600.0).abs() < 1e-6);
    assert!((avg.sli_percentage - (1.0 - 3600.0 / 12600.0) * 100.0).abs() < 1e-6);

    // firstMeasuredAt excludes pre-first-check downtime (m1 first checked at 10:30 -> only 1800s down)
    fma.insert("m1".to_string(), t1);
    let after_fma = compute_time_sli(TimeSliInput {
        monitor_ids: &["m1".to_string()],
        timelines: &timelines,
        downtime_status_ids: &down_ids,
        first_measured_at: &fma,
        window_start: t0,
        window_end: t3,
        now: t3,
        mode: SloMultiMonitorMode::AnyDown,
    });
    assert!((after_fma.bad_seconds - 1800.0).abs() < 1e-6);
    assert!((after_fma.total_seconds - 5400.0).abs() < 1e-6);

    // Empty / all monitoring-off -> 0 total seconds, 100% SLI
    let empty = compute_time_sli(TimeSliInput {
        monitor_ids: &[],
        timelines: &[],
        downtime_status_ids: &down_ids,
        first_measured_at: &fma,
        window_start: t0,
        window_end: t3,
        now: t3,
        mode: SloMultiMonitorMode::AnyDown,
    });
    assert!((empty.total_seconds - 0.0).abs() < 1e-9);
    assert!((empty.sli_percentage - 100.0).abs() < 1e-9);

    let all_off = compute_time_sli(TimeSliInput {
        monitor_ids: &["m2".to_string()],
        timelines: &timelines,
        downtime_status_ids: &down_ids,
        first_measured_at: &fma,
        window_start: t0,
        window_end: t1,
        now: t1,
        mode: SloMultiMonitorMode::MonitorSecondsAverage,
    });
    assert!((all_off.total_seconds - 0.0).abs() < 1e-9);
    Ok(())
}

#[test]
fn slo_request_sli_counting_plan_and_metric_sli_counter_histogram() -> TestResult {
    assert!(is_entry_span(true, "INTERNAL"));
    assert!(is_entry_span(false, "SERVER"));
    assert!(is_entry_span(false, "consumer"));
    assert!(!is_entry_span(false, "CLIENT"));

    assert!(is_good_request_span(
        SliType::RequestSuccess,
        false,
        999.0,
        200.0
    ));
    assert!(!is_good_request_span(
        SliType::RequestSuccess,
        true,
        10.0,
        200.0
    ));
    assert!(is_good_request_span(
        SliType::RequestLatency,
        true,
        200.0,
        200.0
    ));
    assert!(!is_good_request_span(
        SliType::RequestLatency,
        false,
        200.1,
        200.0
    ));
    assert!(is_good_request_span(SliType::Metric, false, 1.0, 1.0));

    // 5-min steps, 2-min settle delay, 6-hour chunking, 2-step restatement
    let now = dt(2026, 3, 2, 12, 6, 30)?; // minus 2m = 12:04:30 -> settled end = 12:00:00
    assert_eq!(floor_to_request_step(now), dt(2026, 3, 2, 12, 5, 0)?);
    assert_eq!(settled_request_step_end(now), dt(2026, 3, 2, 12, 0, 0)?);

    let win_start = now - Duration::days(2);
    let initial = plan_request_counting(now, win_start, None, None, true);
    assert!(initial.is_restart);
    assert_eq!(
        initial.forward,
        Some((dt(2026, 3, 2, 6, 0, 0)?, dt(2026, 3, 2, 12, 0, 0)?))
    );
    assert_eq!(initial.backfill.len(), 4); // capped at 4 x 6h backfill chunks

    // Incremental tick: restates last 2 steps (10 min)
    let next_now = dt(2026, 3, 2, 12, 13, 0)?; // settled end = 12:10:00
    let incremental = plan_request_counting(
        next_now,
        win_start,
        Some(initial.first_accumulated_bucket_start_at),
        Some(initial.last_accumulated_bucket_end_at),
        true,
    );
    assert!(!incremental.is_restart);
    assert_eq!(
        incremental.forward,
        Some((dt(2026, 3, 2, 11, 50, 0)?, dt(2026, 3, 2, 12, 10, 0)?))
    );

    // No new step settled yet -> forward is None
    let no_new = plan_request_counting(
        dt(2026, 3, 2, 12, 13, 0)?,
        win_start,
        Some(initial.first_accumulated_bucket_start_at),
        Some(dt(2026, 3, 2, 12, 10, 0)?),
        true,
    );
    assert!(no_new.forward.is_none());

    // Event SLI with service_version filter
    let buckets = vec![
        SloEventBucket {
            bucket_start: dt(2026, 3, 2, 11, 55, 0)?,
            good_count: 95,
            total_count: 100,
            service_version: Some("v2".to_string()),
        },
        SloEventBucket {
            bucket_start: dt(2026, 3, 2, 11, 55, 0)?,
            good_count: 100,
            total_count: 100,
            service_version: Some("v1".to_string()),
        },
    ];
    let v2 = compute_event_sli(
        &buckets,
        dt(2026, 3, 2, 11, 50, 0)?,
        dt(2026, 3, 2, 12, 0, 0)?,
        Some("v2"),
    );
    assert_eq!(v2.good_count, 95);
    assert_eq!(v2.total_count, 100);
    assert_eq!(v2.sli_percentage, Some(95.0));

    // Metric SLI validation rejects reserved oneuptime.* prefix & bad filters
    let reserved = SloMetricQueryConfig {
        metric_name: "oneuptime.slo.burn_rate".to_string(),
        kind: SloMetricKind::Counter,
        good_filter: Some("@status:<500".to_string()),
        good_at_or_under: None,
        filter: None,
    };
    assert!(validate_metric_query_config(&reserved).is_err());

    let bad_empty = SloMetricQueryConfig {
        metric_name: " ".to_string(),
        kind: SloMetricKind::Counter,
        good_filter: Some("@s:200".to_string()),
        good_at_or_under: None,
        filter: None,
    };
    assert!(validate_metric_query_config(&bad_empty).is_err());

    let bad_hist = SloMetricQueryConfig {
        metric_name: "http.duration".to_string(),
        kind: SloMetricKind::Histogram,
        good_filter: None,
        good_at_or_under: Some(0.0),
        filter: None,
    };
    assert!(validate_metric_query_config(&bad_hist).is_err());

    let bad_filter = SloMetricQueryConfig {
        metric_name: "http.requests".to_string(),
        kind: SloMetricKind::Counter,
        good_filter: Some("free-text-not-attr".to_string()),
        good_at_or_under: None,
        filter: None,
    };
    assert!(validate_metric_query_config(&bad_filter).is_err());

    // Counter Metric SLI evaluation with predicates (<, >=, prefix*, negated -)
    let counter_cfg = SloMetricQueryConfig {
        metric_name: "http.requests.total".to_string(),
        kind: SloMetricKind::Counter,
        good_filter: Some("@status:<500 -@env:staging".to_string()),
        good_at_or_under: None,
        filter: Some("@route:/api/*".to_string()),
    };
    let samples = vec![
        CounterSeriesSample {
            attributes: BTreeMap::from([
                ("route".to_string(), "/api/orders".to_string()),
                ("status".to_string(), "200".to_string()),
                ("env".to_string(), "prod".to_string()),
            ]),
            delta: 90,
        },
        CounterSeriesSample {
            attributes: BTreeMap::from([
                ("route".to_string(), "/api/orders".to_string()),
                ("status".to_string(), "503".to_string()),
                ("env".to_string(), "prod".to_string()),
            ]),
            delta: 10,
        },
        CounterSeriesSample {
            attributes: BTreeMap::from([
                ("route".to_string(), "/healthz".to_string()),
                ("status".to_string(), "500".to_string()),
            ]),
            delta: 50,
        },
    ];
    let counter_sli = compute_counter_metric_sli(&counter_cfg, &samples)?;
    assert_eq!(counter_sli.good_count, 90);
    assert_eq!(counter_sli.total_count, 100);
    assert_eq!(counter_sli.sli_percentage, Some(90.0));

    // Histogram Metric SLI evaluation
    let hist_cfg = SloMetricQueryConfig {
        metric_name: "http.server.request.duration".to_string(),
        kind: SloMetricKind::Histogram,
        good_filter: None,
        good_at_or_under: Some(0.3),
        filter: None,
    };
    let hist_sli = compute_histogram_metric_sli(
        &hist_cfg,
        &[
            HistogramBucket { le: 0.1, count: 40 },
            HistogramBucket { le: 0.3, count: 55 },
            HistogramBucket { le: 1.0, count: 5 },
        ],
    )?;
    assert_eq!(hist_sli.good_count, 95);
    assert_eq!(hist_sli.total_count, 100);
    assert_eq!(hist_sli.sli_percentage, Some(95.0));

    Ok(())
}

#[test]
fn slo_calendar_month_dst_recommended_rules_hysteresis_and_deploy_gate() -> TestResult {
    // Rolling default 30d
    let now = dt(2026, 3, 15, 12, 0, 0)?;
    let (r_start, r_end) = rolling_compliance_window(None, now);
    assert_eq!(r_end - r_start, Duration::days(30));

    // CalendarMonth DST spring-forward in America/New_York (March 2026: 31d - 1h = 2_674_800s)
    let mar_ny = calendar_month_window(Some("America/New_York"), dt(2026, 3, 15, 12, 0, 0)?)?;
    assert!((mar_ny.total_seconds_in_full_period - (31.0 * 86_400.0 - 3600.0)).abs() < 1e-6);

    // CalendarMonth DST fall-back in America/New_York (November 2026: 30d + 1h = 2_595_600s)
    let nov_ny = calendar_month_window(Some("America/New_York"), dt(2026, 11, 15, 12, 0, 0)?)?;
    assert!((nov_ny.total_seconds_in_full_period - (30.0 * 86_400.0 + 3600.0)).abs() < 1e-6);

    // December rollover + unknown timezone rejection
    let dec_utc = calendar_month_window(None, dt(2026, 12, 20, 0, 0, 0)?)?;
    assert_eq!(dec_utc.end_date, dt(2027, 1, 1, 0, 0, 0)?);
    assert!(calendar_month_window(Some("Mars/Olympus_Mons"), now).is_err());

    // Recommended 3-tier burn rate rules: 30d -> 14.4x, 6x, 1x (1440m refire)
    let r30 = recommended_burn_rate_rules(SloWindowType::Rolling, Some(30));
    assert_eq!(r30.len(), 3);
    assert!((r30[0].burn_rate_threshold - 14.4).abs() < 1e-9);
    assert_eq!(
        (
            r30[0].long_window_in_minutes,
            r30[0].short_window_in_minutes
        ),
        (60, 5)
    );
    assert!((r30[1].burn_rate_threshold - 6.0).abs() < 1e-9);
    assert_eq!(
        (
            r30[1].long_window_in_minutes,
            r30[1].short_window_in_minutes
        ),
        (360, 30)
    );
    assert!((r30[2].burn_rate_threshold - 1.0).abs() < 1e-9);
    assert_eq!(r30[2].refire_suppression_minutes, Some(1440));
    assert_eq!(r30[2].alert_severity, "LeastSevere");

    // 90d -> slow leak 3x; 7d -> slow leak 1x with refire = long (1008m < 1440m); CalendarMonth = 720h
    let r90 = recommended_burn_rate_rules(SloWindowType::Rolling, Some(90));
    assert!((r90[2].burn_rate_threshold - 3.0).abs() < 1e-9);
    let r7 = recommended_burn_rate_rules(SloWindowType::Rolling, Some(7));
    assert!((r7[2].burn_rate_threshold - 1.0).abs() < 1e-9);
    assert_eq!(
        r7[2].refire_suppression_minutes,
        Some(r7[2].long_window_in_minutes)
    );
    let rcal = recommended_burn_rate_rules(SloWindowType::CalendarMonth, None);
    assert!((rcal[0].burn_rate_threshold - 14.4).abs() < 1e-9);

    // Missing rules filter matches by name OR longWindowInMinutes
    let existing = vec![SloBurnRateRuleRecord {
        id: "r1".to_string(),
        slo_id: "s1".to_string(),
        project_id: "p1".to_string(),
        name: "Renamed Fast".to_string(),
        budget_percentage: 2.0,
        burn_rate_threshold: 14.4,
        long_window_in_minutes: 60,
        short_window_in_minutes: 5,
        refire_suppression_minutes: None,
        alert_severity: "MostSevere".to_string(),
        is_enabled: true,
    }];
    let missing = missing_recommended_burn_rate_rules(SloWindowType::Rolling, Some(30), &existing);
    assert_eq!(missing.len(), 2);

    // Status hysteresis: immediate entry, >=2% exit from BudgetExhausted, >=T+5% exit from AtRisk
    assert_eq!(
        compute_slo_status(0.0, SloStatus::Healthy, 25.0),
        SloStatus::BudgetExhausted
    );
    assert_eq!(
        compute_slo_status(1.99, SloStatus::BudgetExhausted, 25.0),
        SloStatus::BudgetExhausted
    );
    assert_eq!(
        compute_slo_status(2.0, SloStatus::BudgetExhausted, 25.0),
        SloStatus::AtRisk
    );
    assert_eq!(
        compute_slo_status(29.99, SloStatus::AtRisk, 25.0),
        SloStatus::AtRisk
    );
    assert_eq!(
        compute_slo_status(30.0, SloStatus::AtRisk, 25.0),
        SloStatus::Healthy
    );

    // Policy tiers hysteresis + deploy gate preserving deploymentsFrozenAt
    let rec_tiers = recommended_policy_tiers();
    assert_eq!(rec_tiers.len(), 3);
    assert_eq!(policy_tier_exit_percentage(0.0), 2.0);
    assert_eq!(policy_tier_exit_percentage(25.0), 30.0);

    let tiers: Vec<SloErrorBudgetPolicyTierRecord> = vec![
        SloErrorBudgetPolicyTierRecord {
            id: "t-caution".to_string(),
            slo_id: "s1".to_string(),
            project_id: "p1".to_string(),
            name: "Caution".to_string(),
            threshold_percentage: 50.0,
            what_we_do: "Caution".to_string(),
            freezes_deployments: false,
        },
        SloErrorBudgetPolicyTierRecord {
            id: "t-rel".to_string(),
            slo_id: "s1".to_string(),
            project_id: "p1".to_string(),
            name: "Reliability first".to_string(),
            threshold_percentage: 25.0,
            what_we_do: "Reliability".to_string(),
            freezes_deployments: true,
        },
        SloErrorBudgetPolicyTierRecord {
            id: "t-zero".to_string(),
            slo_id: "s1".to_string(),
            project_id: "p1".to_string(),
            name: "Budget exhausted".to_string(),
            threshold_percentage: 0.0,
            what_we_do: "Freeze".to_string(),
            freezes_deployments: true,
        },
    ];
    assert!(missing_recommended_policy_tiers(&tiers).is_empty());

    let entered_zero = compute_slo_policy_tier(-1.0, &tiers, None);
    assert_eq!(entered_zero.map(|t| t.id.as_str()), Some("t-zero"));
    // Stay in 0% tier at 1.9%
    assert_eq!(
        compute_slo_policy_tier(1.9, &tiers, Some("t-zero")).map(|t| t.id.as_str()),
        Some("t-zero")
    );
    // Leave 0% tier at 2.0% -> lands in t-rel (25%)
    let at_two = compute_slo_policy_tier(2.0, &tiers, Some("t-zero"));
    assert_eq!(at_two.map(|t| t.id.as_str()), Some("t-rel"));
    // Stay in t-rel at 29.9%, leave at 30.0% -> t-caution
    assert_eq!(
        compute_slo_policy_tier(29.9, &tiers, Some("t-rel")).map(|t| t.id.as_str()),
        Some("t-rel")
    );
    assert_eq!(
        compute_slo_policy_tier(30.0, &tiers, Some("t-rel")).map(|t| t.id.as_str()),
        Some("t-caution")
    );
    // Leave t-caution at 55.0% -> None
    assert!(compute_slo_policy_tier(55.0, &tiers, Some("t-caution")).is_none());
    // NaN keeps current tier
    assert_eq!(
        compute_slo_policy_tier(f64::NAN, &tiers, Some("t-caution")).map(|t| t.id.as_str()),
        Some("t-caution")
    );

    // Deploy gate preserves deploymentsFrozenAt across consecutive freezing tiers!
    let t_freeze_1 = dt(2026, 3, 10, 8, 0, 0)?;
    let t_freeze_2 = dt(2026, 3, 10, 9, 0, 0)?;
    let g1 = evaluate_deploy_gate(entered_zero, None, t_freeze_1);
    assert!(!g1.deployments_allowed);
    assert_eq!(g1.deployments_frozen_at, Some(t_freeze_1));

    let g2 = evaluate_deploy_gate(at_two, g1.deployments_frozen_at, t_freeze_2);
    assert!(!g2.deployments_allowed);
    assert_eq!(g2.deployments_frozen_at, Some(t_freeze_1)); // Preserved!

    let g3 = evaluate_deploy_gate(None, g2.deployments_frozen_at, t_freeze_2);
    assert!(g3.deployments_allowed);
    assert!(g3.deployments_frozen_at.is_none());

    // Release check option validation & pure 4-step decision
    let mut bad_opts = Map::new();
    bad_opts.insert("windowInMinutes".to_string(), json!(0));
    assert!(parse_release_check_options(&bad_opts).is_err());

    let mut bad_burn = Map::new();
    bad_burn.insert("maxBurnRate".to_string(), json!(-1));
    assert!(parse_release_check_options(&bad_burn).is_err());

    let mut bad_min = Map::new();
    bad_min.insert("minimumRequestCount".to_string(), json!(-2));
    assert!(parse_release_check_options(&bad_min).is_err());

    let mut bad_ver = Map::new();
    bad_ver.insert("serviceVersion".to_string(), json!("v".repeat(201)));
    assert!(parse_release_check_options(&bad_ver).is_err());

    let mut bad_bool = Map::new();
    bad_bool.insert("failWithStatusCode".to_string(), json!("maybe"));
    assert!(parse_release_check_options(&bad_bool).is_err());

    // minimumRequestCount=0 and total=0 -> Pass!
    let zero_ok = decide_release_check(
        SliType::Metric,
        99.9,
        &ReleaseCheckOptions {
            window_in_minutes: 1,
            max_burn_rate: 1.0,
            minimum_request_count: 0,
            service_version: Some("1.2.3".to_string()),
            include_deployment_gate: true,
            fail_with_status_code: false,
        },
        &ReleaseCheckMeasurement {
            burn_rate: 0.0,
            sli_percentage: None,
            good_request_count: Some(0),
            total_request_count: Some(0),
            measured_seconds: None,
        },
        true,
        None,
    );
    assert_eq!(zero_ok.verdict, ReleaseCheckVerdict::Pass);
    assert!(zero_ok.is_safe_to_continue);
    Ok(())
}

#[tokio::test]
async fn slo_http_release_check_412_monthly_report_and_bulk_recommended_endpoints() -> TestResult {
    let (state, store) = common::platform();
    let now = dt(2026, 3, 15, 12, 0, 0)?;
    state.config.set_now(Some(now));

    let project_id = Uuid::new_v4().to_string();
    let req_slo_id = Uuid::new_v4().to_string();
    let mon_slo_id = Uuid::new_v4().to_string();

    store.seed_slo(SloRecord {
        id: req_slo_id.clone(),
        project_id: project_id.clone(),
        name: "Checkout API Success".to_string(),
        sli_type: SliType::RequestSuccess,
        target_percentage: 99.0,
        window_type: SloWindowType::Rolling,
        window_days: Some(30),
        timezone: Some("UTC".to_string()),
        multi_monitor_mode: SloMultiMonitorMode::AnyDown,
        monitor_names: BTreeMap::new(),
        downtime_status_ids: vec![],
        monitor_timelines: vec![],
        monitor_first_measured_at: BTreeMap::new(),
        event_buckets: vec![
            SloEventBucket {
                bucket_start: now - Duration::minutes(5),
                good_count: 95,
                total_count: 100,
                service_version: Some("v2.0".to_string()),
            },
            SloEventBucket {
                bucket_start: now - Duration::minutes(5),
                good_count: 100,
                total_count: 100,
                service_version: Some("v1.0".to_string()),
            },
        ],
        metric_query_config: None,
        status: SloStatus::Healthy,
        at_risk_threshold_percentage: 25.0,
        active_policy_tier_id: None,
        active_policy_tier_name: None,
        deployments_allowed: true,
        deployments_frozen_at: None,
        monitor_ids: vec![],
    });

    store.seed_slo(SloRecord {
        id: mon_slo_id.clone(),
        project_id: project_id.clone(),
        name: "Web Frontend Uptime".to_string(),
        sli_type: SliType::MonitorUptime,
        target_percentage: 99.9,
        window_type: SloWindowType::CalendarMonth,
        window_days: None,
        timezone: Some("America/New_York".to_string()),
        multi_monitor_mode: SloMultiMonitorMode::AnyDown,
        monitor_ids: vec!["mon-1".to_string()],
        monitor_names: BTreeMap::from([("mon-1".to_string(), "Homepage".to_string())]),
        downtime_status_ids: vec!["down".to_string()],
        monitor_timelines: vec![MonitorTimelineEntry {
            monitor_id: "mon-1".to_string(),
            status_id: "up".to_string(),
            starts_at: now - Duration::days(5),
            ends_at: None,
            is_monitoring_off: false,
        }],
        monitor_first_measured_at: BTreeMap::new(),
        event_buckets: vec![],
        metric_query_config: None,
        status: SloStatus::BudgetExhausted,
        at_risk_threshold_percentage: 25.0,
        active_policy_tier_id: Some("tier-0".to_string()),
        active_policy_tier_name: Some("Budget exhausted".to_string()),
        deployments_allowed: false,
        deployments_frozen_at: Some(now - Duration::hours(2)),
    });
    // The store lists a project's SLOs, and none of another's.
    assert_eq!(state.store.list_slos(&project_id).await?.len(), 2);
    assert!(state
        .store
        .list_slos(&Uuid::new_v4().to_string())
        .await?
        .is_empty());

    let router = common::router(Arc::clone(&state));
    let auth = user_headers("user-1", &project_id);
    let apikey = api_key_headers(&project_id);

    // 1. Canary v1.0 passes (burnRate = 0 <= 1) via GET
    let pass_resp = send(
        &router,
        Method::GET,
        &format!("/api/service-level-objective/{req_slo_id}/release-check?windowInMinutes=10&serviceVersion=v1.0"),
        &apikey,
        None,
    )
    .await?;
    assert_eq!(pass_resp.status, StatusCode::OK);
    let pass_json = pass_resp.json()?;
    assert_eq!(pass_json["verdict"], "Pass");
    assert_eq!(pass_json["isSafeToContinue"], true);

    // 2. Canary v2.0 has 5% error rate on 99% target -> burnRate = 5.0 > 1.0 -> HTTP 412 when failWithStatusCode=true!
    let fail_412 = send_json(
        &router,
        Method::POST,
        &format!("/api/service-level-objective/{req_slo_id}/release-check"),
        &auth,
        &json!({
            "windowInMinutes": 10,
            "serviceVersion": "v2.0",
            "maxBurnRate": 1.0,
            "failWithStatusCode": true
        }),
    )
    .await?;
    assert_eq!(fail_412.status, StatusCode::PRECONDITION_FAILED);
    let fail_json = fail_412.json()?;
    assert_eq!(fail_json["verdict"], "Fail");
    assert_eq!(fail_json["isSafeToContinue"], false);

    // 3. Unknown canary v3.0 -> NotEnoughData + HTTP 412
    let nodata = send_json(
        &router,
        Method::POST,
        &format!("/api/service-level-objective/{req_slo_id}/release-check"),
        &auth,
        &json!({
            "serviceVersion": "v3.0",
            "minimumRequestCount": 5,
            "failWithStatusCode": true
        }),
    )
    .await?;
    assert_eq!(nodata.status, StatusCode::PRECONDITION_FAILED);
    assert_eq!(nodata.json()?["verdict"], "NotEnoughData");

    // 4. Frozen deploy gate fails on mon_slo_id, and includeDeploymentGate=false bypasses freeze!
    let frozen = send(
        &router,
        Method::GET,
        &format!("/api/service-level-objective/{mon_slo_id}/release-check?failWithStatusCode=true"),
        &auth,
        None,
    )
    .await?;
    assert_eq!(frozen.status, StatusCode::PRECONDITION_FAILED);
    assert_eq!(frozen.json()?["verdict"], "Fail");

    let bypassed = send(
        &router,
        Method::GET,
        &format!(
            "/api/service-level-objective/{mon_slo_id}/release-check?includeDeploymentGate=false"
        ),
        &auth,
        None,
    )
    .await?;
    assert_eq!(bypassed.status, StatusCode::OK);
    assert_eq!(bypassed.json()?["verdict"], "Pass");

    // 5. Validation & permission errors on release-check
    let bad_uuid = send(
        &router,
        Method::GET,
        "/api/service-level-objective/not-a-uuid/release-check",
        &auth,
        None,
    )
    .await?;
    assert_eq!(bad_uuid.status, StatusCode::BAD_REQUEST);

    let unauth = send(
        &router,
        Method::GET,
        &format!("/api/service-level-objective/{req_slo_id}/release-check"),
        &[],
        None,
    )
    .await?;
    assert_eq!(unauth.status, StatusCode::UNAUTHORIZED);

    let denied = send(
        &router,
        Method::GET,
        &format!("/api/service-level-objective/{req_slo_id}/release-check"),
        &member_headers("u2", &project_id, "UnrelatedPermission"),
        None,
    )
    .await?;
    assert_eq!(denied.status, StatusCode::UNPROCESSABLE_ENTITY);

    // 6. Monthly reports (?months=3 & ?year=2026 & invalid ?months=99)
    let rep_m = send(
        &router,
        Method::GET,
        &format!("/api/service-level-objective/{mon_slo_id}/monthly-report?months=3"),
        &auth,
        None,
    )
    .await?;
    assert_eq!(rep_m.status, StatusCode::OK);
    let rep_m_json = rep_m.json()?;
    assert_eq!(rep_m_json["months"].as_array().map(Vec::len), Some(3));
    assert_eq!(rep_m_json["monitors"][0]["name"], "Homepage");

    let rep_y = send(
        &router,
        Method::GET,
        &format!("/api/service-level-objective/{req_slo_id}/monthly-report?year=2026"),
        &auth,
        None,
    )
    .await?;
    assert_eq!(rep_y.status, StatusCode::OK);
    // Months that have not started are left out, as getSloReportMonths does.
    assert_eq!(rep_y.json()?["months"].as_array().map(Vec::len), Some(3));

    let bad_months = send(
        &router,
        Method::GET,
        &format!("/api/service-level-objective/{req_slo_id}/monthly-report?months=99"),
        &auth,
        None,
    )
    .await?;
    assert_eq!(bad_months.status, StatusCode::BAD_REQUEST);

    // 7. Recommended burn rate rules (single + bulk + idempotent re-add)
    let preview_rules = send_json(
        &router,
        Method::POST,
        "/api/service-level-objective-burn-rate-rule/recommended-rules",
        &auth,
        &json!({ "serviceLevelObjectiveId": req_slo_id }),
    )
    .await?;
    assert_eq!(preview_rules.status, StatusCode::OK);
    assert_eq!(
        preview_rules.json()?["rules"].as_array().map(Vec::len),
        Some(3)
    );

    let add_rules = send_json(
        &router,
        Method::POST,
        "/api/service-level-objective-burn-rate-rule/recommended-rules/add",
        &auth,
        &json!({ "serviceLevelObjectiveId": req_slo_id }),
    )
    .await?;
    assert_eq!(add_rules.status, StatusCode::OK);
    assert_eq!(add_rules.json()?["rules"].as_array().map(Vec::len), Some(3));

    let bulk_preview = send_json(
        &router,
        Method::POST,
        "/api/service-level-objective-burn-rate-rule/recommended-rules/bulk",
        &auth,
        &json!({ "serviceLevelObjectiveIds": [req_slo_id, mon_slo_id] }),
    )
    .await?;
    assert_eq!(bulk_preview.status, StatusCode::OK);

    let bulk_add = send_json(
        &router,
        Method::POST,
        "/api/service-level-objective-burn-rate-rule/recommended-rules/bulk/add",
        &auth,
        &json!({ "serviceLevelObjectiveIds": [req_slo_id, mon_slo_id] }),
    )
    .await?;
    assert_eq!(bulk_add.status, StatusCode::OK);
    // Only mon_slo_id still needed its 3 rules.
    let bulk_add = bulk_add.json()?;
    assert_eq!(bulk_add["results"][0]["status"], "NothingMissing");
    assert_eq!(bulk_add["results"][1]["status"], "Added");
    assert_eq!(
        bulk_add["results"][1]["rules"].as_array().map(Vec::len),
        Some(3)
    );

    // 8. Recommended policy tiers (single + bulk + read-only credential blocked)
    let preview_pol = send_json(
        &router,
        Method::POST,
        "/api/service-level-objective-error-budget-policy-tier/recommended-policy",
        &auth,
        &json!({ "serviceLevelObjectiveId": req_slo_id }),
    )
    .await?;
    assert_eq!(preview_pol.status, StatusCode::OK);
    assert_eq!(
        preview_pol.json()?["tiers"].as_array().map(Vec::len),
        Some(3)
    );

    let add_pol = send_json(
        &router,
        Method::POST,
        "/api/service-level-objective-error-budget-policy-tier/recommended-policy/add",
        &auth,
        &json!({ "serviceLevelObjectiveId": req_slo_id }),
    )
    .await?;
    assert_eq!(add_pol.status, StatusCode::OK);
    assert_eq!(add_pol.json()?["tiers"].as_array().map(Vec::len), Some(3));

    let bulk_pol = send_json(
        &router,
        Method::POST,
        "/api/service-level-objective-error-budget-policy-tier/recommended-policy/bulk",
        &auth,
        &json!({ "serviceLevelObjectiveIds": [req_slo_id, mon_slo_id] }),
    )
    .await?;
    assert_eq!(bulk_pol.status, StatusCode::OK);

    let bulk_pol_add = send_json(
        &router,
        Method::POST,
        "/api/service-level-objective-error-budget-policy-tier/recommended-policy/bulk/add",
        &auth,
        &json!({ "serviceLevelObjectiveIds": [req_slo_id, mon_slo_id] }),
    )
    .await?;
    assert_eq!(bulk_pol_add.status, StatusCode::OK);
    let bulk_pol_add = bulk_pol_add.json()?;
    assert_eq!(bulk_pol_add["results"][0]["status"], "NothingMissing");
    assert_eq!(bulk_pol_add["results"][1]["status"], "Added");
    assert_eq!(
        bulk_pol_add["results"][1]["tiers"].as_array().map(Vec::len),
        Some(3)
    );

    let ro_headers = project_api_key_headers(&project_id, true);
    let ro_resp = send_json(
        &router,
        Method::POST,
        "/api/service-level-objective-error-budget-policy-tier/recommended-policy/add",
        &ro_headers,
        &json!({ "serviceLevelObjectiveId": req_slo_id }),
    )
    .await?;
    assert_eq!(ro_resp.status, StatusCode::UNPROCESSABLE_ENTITY);

    Ok(())
}

#[tokio::test]
async fn slo_edge_cases_metric_filters_release_options_and_error_paths() -> TestResult {
    // Metric config edge cases: >300 char name, empty counter filter, >500 char filter, >10 terms, all operators
    assert!(validate_metric_query_config(&SloMetricQueryConfig {
        metric_name: "m".repeat(301),
        kind: SloMetricKind::Counter,
        good_filter: Some("@a:1".to_string()),
        good_at_or_under: None,
        filter: None,
    })
    .is_err());

    assert!(validate_metric_query_config(&SloMetricQueryConfig {
        metric_name: "req.count".to_string(),
        kind: SloMetricKind::Counter,
        good_filter: Some("   ".to_string()),
        good_at_or_under: None,
        filter: None,
    })
    .is_err());

    assert!(validate_metric_query_config(&SloMetricQueryConfig {
        metric_name: "req.count".to_string(),
        kind: SloMetricKind::Counter,
        good_filter: Some(format!("@k:{}", "x".repeat(501))),
        good_at_or_under: None,
        filter: None,
    })
    .is_err());

    assert!(validate_metric_query_config(&SloMetricQueryConfig {
        metric_name: "req.count".to_string(),
        kind: SloMetricKind::Counter,
        good_filter: Some(
            (0..11)
                .map(|i| format!("@k{i}:v"))
                .collect::<Vec<_>>()
                .join(" ")
        ),
        good_at_or_under: None,
        filter: None,
    })
    .is_err());

    // Counter operators: <=, >=, >, exact, missing attr, non-numeric compare, zero total
    let op_cfg = SloMetricQueryConfig {
        metric_name: "http.req".to_string(),
        kind: SloMetricKind::Counter,
        good_filter: Some("@code:<=299 @code:>=200 @lat:>0 @method:GET".to_string()),
        good_at_or_under: None,
        filter: None,
    };
    let op_res = compute_counter_metric_sli(
        &op_cfg,
        &[
            CounterSeriesSample {
                attributes: BTreeMap::from([
                    ("code".to_string(), "200".to_string()),
                    ("lat".to_string(), "1.5".to_string()),
                    ("method".to_string(), "GET".to_string()),
                ]),
                delta: 10,
            },
            CounterSeriesSample {
                attributes: BTreeMap::from([
                    ("code".to_string(), "not-a-number".to_string()),
                    ("lat".to_string(), "1.5".to_string()),
                    ("method".to_string(), "GET".to_string()),
                ]),
                delta: 5,
            },
            CounterSeriesSample {
                attributes: BTreeMap::new(),
                delta: 5,
            },
        ],
    )?;
    assert_eq!(op_res.good_count, 10);
    assert_eq!(op_res.total_count, 20);

    let zero_counter = compute_counter_metric_sli(&op_cfg, &[])?;
    assert!(zero_counter.sli_percentage.is_none());

    let hist_cfg = SloMetricQueryConfig {
        metric_name: "http.dur".to_string(),
        kind: SloMetricKind::Histogram,
        good_filter: None,
        good_at_or_under: Some(0.5),
        filter: None,
    };
    assert!(compute_histogram_metric_sli(&hist_cfg, &[])?
        .sli_percentage
        .is_none());

    // Release check option parsing edge cases (strings, numbers, empty strings, invalid types)
    let mut str_opts = Map::new();
    str_opts.insert("windowInMinutes".to_string(), json!("15"));
    str_opts.insert("maxBurnRate".to_string(), json!("2.5"));
    str_opts.insert("minimumRequestCount".to_string(), json!("10"));
    str_opts.insert("serviceVersion".to_string(), json!(42));
    str_opts.insert("includeDeploymentGate".to_string(), json!("0"));
    str_opts.insert("failWithStatusCode".to_string(), json!("1"));
    let parsed = parse_release_check_options(&str_opts)?;
    assert_eq!(parsed.window_in_minutes, 15);
    assert!((parsed.max_burn_rate - 2.5).abs() < 1e-9);
    assert_eq!(parsed.minimum_request_count, 10);
    assert_eq!(parsed.service_version.as_deref(), Some("42"));
    assert!(!parsed.include_deployment_gate);
    assert!(parsed.fail_with_status_code);

    let mut empty_str_opts = Map::new();
    empty_str_opts.insert("serviceVersion".to_string(), json!("   "));
    empty_str_opts.insert("includeDeploymentGate".to_string(), json!(""));
    let parsed_empty = parse_release_check_options(&empty_str_opts)?;
    assert!(parsed_empty.service_version.is_none());
    assert!(parsed_empty.include_deployment_gate);

    for (k, v) in [
        ("windowInMinutes", json!("")),
        ("windowInMinutes", json!(true)),
        ("maxBurnRate", json!("")),
        ("maxBurnRate", json!(false)),
        ("minimumRequestCount", json!("abc")),
        ("minimumRequestCount", json!({})),
        ("serviceVersion", json!([1, 2])),
        ("includeDeploymentGate", json!(123)),
    ] {
        let mut m = Map::new();
        m.insert(k.to_string(), v);
        assert!(
            parse_release_check_options(&m).is_err(),
            "expected error for {k}"
        );
    }

    // Frozen without tier name + Monitor Uptime 0 measured seconds -> NotEnoughData
    let opts = ReleaseCheckOptions {
        window_in_minutes: 10,
        max_burn_rate: 1.0,
        minimum_request_count: 1,
        service_version: None,
        include_deployment_gate: true,
        fail_with_status_code: false,
    };
    let frozen_no_tier = decide_release_check(
        SliType::MonitorUptime,
        99.9,
        &opts,
        &ReleaseCheckMeasurement {
            burn_rate: 0.0,
            sli_percentage: None,
            good_request_count: None,
            total_request_count: None,
            measured_seconds: Some(0.0),
        },
        false,
        None,
    );
    assert_eq!(frozen_no_tier.verdict, ReleaseCheckVerdict::Fail);

    let mon_no_data = decide_release_check(
        SliType::MonitorUptime,
        99.9,
        &opts,
        &ReleaseCheckMeasurement {
            burn_rate: 0.0,
            sli_percentage: None,
            good_request_count: None,
            total_request_count: None,
            measured_seconds: Some(0.0),
        },
        true,
        None,
    );
    assert_eq!(mon_no_data.verdict, ReleaseCheckVerdict::NotEnoughData);

    // HTTP error paths: missing SLO, bad UUID on monthly report, invalid year/months, default months, missing body IDs
    let (state, store) = common::platform();
    let router = common::router(Arc::clone(&state));
    let project_id = Uuid::new_v4().to_string();
    let missing_id = Uuid::new_v4().to_string();
    let auth = user_headers("u1", &project_id);

    assert_eq!(
        send(
            &router,
            Method::GET,
            &format!("/api/service-level-objective/{missing_id}/release-check"),
            &auth,
            None
        )
        .await?
        .status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        send(
            &router,
            Method::GET,
            "/api/service-level-objective/bad-uuid/monthly-report",
            &auth,
            None
        )
        .await?
        .status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send(
            &router,
            Method::GET,
            &format!("/api/service-level-objective/{missing_id}/monthly-report"),
            &auth,
            None
        )
        .await?
        .status,
        StatusCode::NOT_FOUND
    );

    // Seed an SLO to test default ?months (12), bad ?year, bad ?months string
    let slo_id = Uuid::new_v4().to_string();
    store.seed_slo(SloRecord {
        id: slo_id.clone(),
        project_id: project_id.clone(),
        name: "Latency".to_string(),
        sli_type: SliType::RequestLatency,
        target_percentage: 99.0,
        window_type: SloWindowType::Rolling,
        window_days: Some(30),
        timezone: None,
        multi_monitor_mode: SloMultiMonitorMode::AnyDown,
        monitor_names: BTreeMap::new(),
        downtime_status_ids: vec![],
        monitor_timelines: vec![],
        monitor_first_measured_at: BTreeMap::new(),
        event_buckets: vec![],
        metric_query_config: None,
        status: SloStatus::Healthy,
        at_risk_threshold_percentage: 25.0,
        active_policy_tier_id: None,
        active_policy_tier_name: None,
        deployments_allowed: true,
        deployments_frozen_at: None,
        monitor_ids: vec![],
    });
    assert_eq!(
        send(
            &router,
            Method::GET,
            &format!("/api/service-level-objective/{slo_id}/monthly-report"),
            &auth,
            None
        )
        .await?
        .json()?["months"]
            .as_array()
            .map(Vec::len),
        Some(12)
    );
    assert_eq!(
        send(
            &router,
            Method::GET,
            &format!("/api/service-level-objective/{slo_id}/monthly-report?year=abc"),
            &auth,
            None
        )
        .await?
        .status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send(
            &router,
            Method::GET,
            &format!("/api/service-level-objective/{slo_id}/monthly-report?months=abc"),
            &auth,
            None
        )
        .await?
        .status,
        StatusCode::BAD_REQUEST
    );

    // Missing serviceLevelObjectiveId & unknown SLO on recommended routes
    for path in [
        "/api/service-level-objective-burn-rate-rule/recommended-rules",
        "/api/service-level-objective-burn-rate-rule/recommended-rules/add",
        "/api/service-level-objective-error-budget-policy-tier/recommended-policy",
        "/api/service-level-objective-error-budget-policy-tier/recommended-policy/add",
    ] {
        assert_eq!(
            send_json(&router, Method::POST, path, &auth, &json!({}))
                .await?
                .status,
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            send_json(
                &router,
                Method::POST,
                path,
                &auth,
                &json!({ "serviceLevelObjectiveId": missing_id })
            )
            .await?
            .status,
            StatusCode::NOT_FOUND
        );
    }

    // The master API key reads any project's report; a token that is not a
    // session is refused; a session naming no project, or one it is not a
    // member of, is refused.
    let report = format!("/api/service-level-objective/{slo_id}/monthly-report");
    let master = master_api_key_headers(&project_id);
    assert_eq!(
        send(&router, Method::GET, &report, &master, None)
            .await?
            .status,
        StatusCode::OK
    );
    let not_a_session = [
        ("cookie", "user-token=abc"),
        ("tenantid", project_id.as_str()),
    ];
    let refused = send(&router, Method::GET, &report, &not_a_session, None).await?;
    assert_eq!(refused.status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        refused.json()?["message"],
        "AccessToken is invalid or expired. Please refresh your token."
    );
    assert_eq!(
        send(
            &router,
            Method::GET,
            &report,
            &[("authorization", bearer("u1"))],
            None
        )
        .await?
        .status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send(
            &router,
            Method::GET,
            &report,
            &outsider_headers("slo-outsider", &project_id),
            None,
        )
        .await?
        .status,
        StatusCode::UNPROCESSABLE_ENTITY
    );

    Ok(())
}

/// planRequestCounting starts over when the counting changed, when its
/// saved range is inverted, or when its cursor is ahead of the settled end
/// (a clock that went back); a restart never starts past the settled end;
/// and a tick restates no earlier than the first counted step.
#[test]
fn request_counting_is_planned_as_plan_request_counting_does() -> TestResult {
    let now = dt(2026, 3, 2, 12, 6, 30)?; // settled end 12:00
    let settled = dt(2026, 3, 2, 12, 0, 0)?;
    let win_start = now - Duration::days(2);

    let changed = plan_request_counting(
        now,
        win_start,
        Some(dt(2026, 3, 2, 6, 0, 0)?),
        Some(dt(2026, 3, 2, 11, 55, 0)?),
        false,
    );
    assert!(changed.is_restart);
    assert_eq!(changed.forward, Some((dt(2026, 3, 2, 6, 0, 0)?, settled)));

    let ahead = plan_request_counting(
        now,
        win_start,
        Some(dt(2026, 3, 2, 6, 0, 0)?),
        Some(dt(2026, 3, 2, 12, 30, 0)?),
        true,
    );
    assert!(ahead.is_restart);
    assert_eq!(ahead.last_accumulated_bucket_end_at, settled);

    let inverted = plan_request_counting(
        now,
        win_start,
        Some(dt(2026, 3, 2, 11, 55, 0)?),
        Some(dt(2026, 3, 2, 11, 50, 0)?),
        true,
    );
    assert!(inverted.is_restart);

    // A window that starts after the newest settled step: nothing to count yet.
    let future = plan_request_counting(now, dt(2026, 3, 2, 12, 20, 0)?, None, None, true);
    assert!(future.is_restart);
    assert_eq!(future.forward, None);
    assert_eq!(future.first_accumulated_bucket_start_at, settled);
    assert_eq!(future.last_accumulated_bucket_end_at, settled);
    assert!(future.backfill.is_empty());

    // Counted from 11:55 only: the restatement does not reach before it.
    let young = plan_request_counting(
        dt(2026, 3, 2, 12, 13, 0)?, // settled end 12:10
        win_start,
        Some(dt(2026, 3, 2, 11, 55, 0)?),
        Some(dt(2026, 3, 2, 12, 0, 0)?),
        true,
    );
    assert!(!young.is_restart);
    assert_eq!(
        young.forward,
        Some((dt(2026, 3, 2, 11, 55, 0)?, dt(2026, 3, 2, 12, 10, 0)?))
    );
    Ok(())
}

/// Calendar months are cut as SloUtil.getCalendarMonthWindow cuts them with
/// moment-timezone (each case below is what Node answers): a month whose
/// midnight a DST gap skips starts when the day does, and ends a month of
/// wall time later; an ambiguous midnight keeps the offset of the moment it
/// was reached from; zone names are read in any case, untrimmed, and an
/// empty one is UTC.
#[test]
fn calendar_months_are_cut_as_moment_timezone_cuts_them() -> TestResult {
    let cases = [
        // Paraguay's clocks went from 00:00 to 01:00 on 1 October 2017.
        (
            "America/Asuncion",
            dt(2017, 10, 15, 12, 0, 0)?,
            dt(2017, 10, 1, 4, 0, 0)?,
            dt(2017, 11, 1, 4, 0, 0)?,
        ),
        (
            "America/Asuncion",
            dt(2017, 9, 15, 12, 0, 0)?,
            dt(2017, 9, 1, 4, 0, 0)?,
            dt(2017, 10, 1, 4, 0, 0)?,
        ),
        // Cuba's 00:00-01:00 happened twice on 1 November 2015.
        (
            "America/Havana",
            dt(2015, 11, 15, 12, 0, 0)?,
            dt(2015, 11, 1, 5, 0, 0)?,
            dt(2015, 12, 1, 5, 0, 0)?,
        ),
        (
            "America/Havana",
            dt(2015, 10, 15, 12, 0, 0)?,
            dt(2015, 10, 1, 4, 0, 0)?,
            dt(2015, 11, 1, 4, 0, 0)?,
        ),
        (
            "america/new_york",
            dt(2024, 2, 10, 0, 0, 0)?,
            dt(2024, 2, 1, 5, 0, 0)?,
            dt(2024, 3, 1, 5, 0, 0)?,
        ),
        (
            "America_New_York",
            dt(2024, 2, 10, 0, 0, 0)?,
            dt(2024, 2, 1, 5, 0, 0)?,
            dt(2024, 3, 1, 5, 0, 0)?,
        ),
        (
            "utc",
            dt(2024, 2, 10, 0, 0, 0)?,
            dt(2024, 2, 1, 0, 0, 0)?,
            dt(2024, 3, 1, 0, 0, 0)?,
        ),
        (
            "",
            dt(2024, 2, 10, 0, 0, 0)?,
            dt(2024, 2, 1, 0, 0, 0)?,
            dt(2024, 3, 1, 0, 0, 0)?,
        ),
    ];
    for (zone, at, start, end) in cases {
        let window = calendar_month_window(Some(zone), at)?;
        assert_eq!(
            (window.start_date, window.end_date),
            (start, end),
            "{zone} {at}"
        );
        assert_eq!(
            window.total_seconds_in_full_period,
            (end - start).num_seconds() as f64,
            "{zone} {at}"
        );
    }
    let untrimmed = calendar_month_window(Some(" UTC"), dt(2024, 2, 10, 0, 0, 0)?);
    assert!(
        matches!(untrimmed, Err(PlatformError::BadData(ref m)) if m == "Unknown timezone:  UTC"),
        "{untrimmed:?}"
    );
    let end_of_time = calendar_month_window(None, DateTime::<Utc>::MAX_UTC);
    assert!(
        matches!(end_of_time, Err(PlatformError::BadData(ref m)) if m == "Invalid month end in UTC"),
        "{end_of_time:?}"
    );
    Ok(())
}

fn report_slo(project_id: &str, timezone: Option<&str>) -> SloRecord {
    SloRecord {
        id: Uuid::new_v4().to_string(),
        project_id: project_id.to_string(),
        name: "Checkout".to_string(),
        sli_type: SliType::MonitorUptime,
        target_percentage: 99.0,
        window_type: SloWindowType::CalendarMonth,
        window_days: None,
        timezone: timezone.map(str::to_string),
        multi_monitor_mode: SloMultiMonitorMode::AnyDown,
        monitor_names: BTreeMap::new(),
        downtime_status_ids: vec![],
        monitor_timelines: vec![],
        monitor_first_measured_at: BTreeMap::new(),
        event_buckets: vec![],
        metric_query_config: None,
        status: SloStatus::Healthy,
        at_risk_threshold_percentage: 25.0,
        active_policy_tier_id: None,
        active_policy_tier_name: None,
        deployments_allowed: true,
        deployments_frozen_at: None,
        monitor_ids: vec!["checkout-monitor".to_string()],
    }
}

/// A monthly report reads its period as parseSloMonthlyReportPeriod does -
/// before it looks the SLO up - cuts its months in the zone
/// getSloMonthlyReportTimezone picks (UTC for one it does not know), and
/// lists them as getSloReportMonths does, each a month of wall time on from
/// the first.
#[tokio::test]
async fn a_monthly_report_reads_its_period_zone_and_months_as_node_does() -> TestResult {
    let (state, store) = common::platform();
    state.config.set_now(Some(dt(2017, 12, 15, 12, 0, 0)?));
    let project_id = Uuid::new_v4().to_string();
    let auth = user_headers("slo-reader", &project_id);
    let asuncion = report_slo(&project_id, Some("America/Asuncion"));
    let unknown_zone = report_slo(&project_id, Some("Mars/Olympus_Mons"));
    let padded_zone = report_slo(&project_id, Some(" america/new_york "));
    let (asuncion_id, unknown_id, padded_id) = (
        asuncion.id.clone(),
        unknown_zone.id.clone(),
        padded_zone.id.clone(),
    );
    for slo in [asuncion, unknown_zone, padded_zone] {
        store.seed_slo(slo);
    }
    let router = common::router(Arc::clone(&state));
    let report =
        |id: &str, query: &str| format!("/api/service-level-objective/{id}/monthly-report{query}");

    let nobody = Uuid::new_v4().to_string();
    let refusals = [
        (nobody.as_str(), "?months=99", "The months option must be a whole number from 1 to 24: how many months the report covers, ending with the current month."),
        (asuncion_id.as_str(), "?months=3.5", "The months option must be a whole number from 1 to 24: how many months the report covers, ending with the current month."),
        (asuncion_id.as_str(), "?year=1999", "The year option must be a calendar year from 2000 to this year, such as 2025."),
        (asuncion_id.as_str(), "?year=2019", "The year option must be a calendar year from 2000 to this year, such as 2025."),
        (asuncion_id.as_str(), "?months=3&year=2017", "Ask for either months or year, not both: months covers the last few months, and year one calendar year."),
    ];
    for (id, query, message) in refusals {
        let refused = send(&router, Method::GET, &report(id, query), &auth, None).await?;
        assert_eq!(refused.status, StatusCode::BAD_REQUEST, "{query}");
        assert_eq!(refused.json()?["message"], message, "{query}");
    }

    // Asuncion's 1 October 2017 started at 01:00, so do the months after it.
    let last_three = send(
        &router,
        Method::GET,
        &report(&asuncion_id, "?months=%203%20"),
        &auth,
        None,
    )
    .await?
    .json()?;
    assert_eq!(last_three["unit"], "Seconds");
    assert_eq!(last_three["sliType"], "Monitor Uptime");
    assert_eq!(
        last_three["period"],
        json!({ "kind": "LastMonths", "months": 3 })
    );
    assert!(last_three["generatedAt"].as_str().is_some());
    assert_eq!(last_three["total"]["includesMonthToDate"], true);
    let starts: Vec<&str> = last_three["months"]
        .as_array()
        .map(|months| {
            months
                .iter()
                .filter_map(|m| m["monthStart"].as_str())
                .collect()
        })
        .unwrap_or_default();
    assert_eq!(
        starts,
        vec![
            "2017-10-01T04:00:00.000Z",
            "2017-11-01T04:00:00.000Z",
            "2017-12-01T04:00:00.000Z"
        ]
    );
    assert_eq!(last_three["months"][0]["isMonthToDate"], false);
    assert_eq!(last_three["months"][2]["isMonthToDate"], true);
    assert_eq!(last_three["months"][0]["verdict"], "NoData");
    assert!(last_three["months"][0].get("sliPercentage").is_none());

    let year = send(
        &router,
        Method::GET,
        &report(&asuncion_id, "?year=2017"),
        &auth,
        None,
    )
    .await?
    .json()?;
    assert_eq!(year["period"], json!({ "kind": "Year", "year": 2017 }));
    let year_starts: Vec<&str> = year["months"]
        .as_array()
        .map(|months| {
            months
                .iter()
                .filter_map(|m| m["monthStart"].as_str())
                .collect()
        })
        .unwrap_or_default();
    assert_eq!(year_starts.len(), 12);
    assert_eq!(year_starts.get(9), Some(&"2017-10-01T04:00:00.000Z"));
    assert_eq!(year_starts.get(10), Some(&"2017-11-01T03:00:00.000Z"));

    let default_months = send(
        &router,
        Method::GET,
        &report(&unknown_id, "?months="),
        &auth,
        None,
    )
    .await?
    .json()?;
    assert_eq!(default_months["timezone"], "UTC");
    assert_eq!(default_months["months"].as_array().map(Vec::len), Some(12));

    let padded = send(&router, Method::GET, &report(&padded_id, ""), &auth, None)
        .await?
        .json()?;
    assert_eq!(padded["timezone"], "America/New_York");
    Ok(())
}

/// A monitor whose name the report cannot read is listed with an empty
/// name, as SloMonthlyReportMeasurement's `names.get(id) || ""` lists it.
#[tokio::test]
async fn a_monthly_report_lists_a_monitor_it_cannot_name_with_no_name() -> TestResult {
    let (state, store) = common::platform();
    let project_id = Uuid::new_v4().to_string();
    let mut slo = report_slo(&project_id, None);
    slo.monitor_ids = vec!["monitor-named".to_string(), "monitor-unnamed".to_string()];
    slo.monitor_names
        .insert("monitor-named".to_string(), "Homepage".to_string());
    let slo_id = slo.id.clone();
    store.seed_slo(slo);
    let router = common::router(state);
    let report = send(
        &router,
        Method::GET,
        &format!("/api/service-level-objective/{slo_id}/monthly-report?months=1"),
        &user_headers("slo-reader", &project_id),
        None,
    )
    .await?
    .json()?;
    // Monitors are sorted worst SLI first, tie-broken by name ascending (Node: buildSloMonthlyReport).
    assert_eq!(
        report["monitors"],
        json!([
            {
                "monitorId": "monitor-unnamed",
                "name": "",
                "months": [{ "total": 0.0, "bad": 0.0, "verdict": "NoData" }],
                "total": { "total": 0.0, "bad": 0.0, "verdict": "NoData" }
            },
            {
                "monitorId": "monitor-named",
                "name": "Homepage",
                "months": [{ "total": 0.0, "bad": 0.0, "verdict": "NoData" }],
                "total": { "total": 0.0, "bad": 0.0, "verdict": "NoData" }
            }
        ])
    );
    Ok(())
}

fn policy_tier(id: &str, threshold_percentage: f64) -> SloErrorBudgetPolicyTierRecord {
    SloErrorBudgetPolicyTierRecord {
        id: id.to_string(),
        slo_id: "slo-1".to_string(),
        project_id: "project-1".to_string(),
        name: id.to_string(),
        threshold_percentage,
        what_we_do: String::new(),
        freezes_deployments: false,
    }
}

/// Tiers with one threshold are ordered by id as sortSloPolicyTiers orders
/// them - trimmed, lower-cased - so the same tiers always come out the same
/// way.
#[test]
fn policy_tiers_with_one_threshold_are_ordered_by_their_ids_in_any_case() {
    let tiers = vec![policy_tier("B-tier", 20.0), policy_tier("a-tier", 20.0)];
    assert_eq!(
        compute_slo_policy_tier(10.0, &tiers, None).map(|t| t.id.as_str()),
        Some("a-tier")
    );
}

/// A budget at or below a tier as severe as the current one, or more, enters
/// it at once - across tiers - as computeSloPolicyTier does.
#[test]
fn a_budget_enters_a_more_severe_tier_at_once() {
    let tiers = vec![
        policy_tier("t-50", 50.0),
        policy_tier("t-20", 20.0),
        policy_tier("t-5", 5.0),
    ];
    assert_eq!(
        compute_slo_policy_tier(4.0, &tiers, Some("t-50")).map(|t| t.id.as_str()),
        Some("t-5")
    );
    assert_eq!(
        compute_slo_policy_tier(20.0, &tiers, Some("t-20")).map(|t| t.id.as_str()),
        Some("t-20")
    );
}

/// mergeIntervals keeps intervals that do not touch apart; a rolling window
/// of no days is the default 30; a release check whose SLI is not known
/// gives its reason without one; a metric search term that is not
/// `@key:pred` matches nothing.
#[test]
fn intervals_windows_release_reasons_and_metric_terms_at_their_edges() -> TestResult {
    let at = |hour: u32| dt(2026, 3, 2, hour, 0, 0);
    let merged = merge_intervals(&[
        TimeInterval {
            start: at(10)?,
            end: at(12)?,
        },
        TimeInterval {
            start: at(1)?,
            end: at(2)?,
        },
    ]);
    assert_eq!(
        merged,
        vec![
            TimeInterval {
                start: at(1)?,
                end: at(2)?
            },
            TimeInterval {
                start: at(10)?,
                end: at(12)?
            },
        ]
    );

    let now = at(12)?;
    assert_eq!(
        rolling_compliance_window(Some(7), now),
        (now - Duration::days(7), now)
    );
    assert_eq!(
        rolling_compliance_window(Some(0), now),
        (now - Duration::days(30), now)
    );

    let decision = decide_release_check(
        SliType::MonitorUptime,
        99.9,
        &ReleaseCheckOptions {
            window_in_minutes: 60,
            max_burn_rate: 1.0,
            minimum_request_count: 0,
            service_version: None,
            include_deployment_gate: false,
            fail_with_status_code: false,
        },
        &ReleaseCheckMeasurement {
            burn_rate: 2.0,
            sli_percentage: None,
            good_request_count: None,
            total_request_count: None,
            measured_seconds: Some(3600.0),
        },
        true,
        None,
    );
    assert_eq!(decision.verdict, ReleaseCheckVerdict::Fail);
    assert!(
        decision.reason.ends_with("this check allows."),
        "{}",
        decision.reason
    );

    let attributes: BTreeMap<String, String> =
        [("http.route".to_string(), "/checkout".to_string())].into();
    assert!(matches_metric_filter(&attributes, "@http.route:/checkout"));
    assert!(!matches_metric_filter(&attributes, "checkout"));
    assert!(!matches_metric_filter(&attributes, "@http.route"));
    Ok(())
}

/// A bulk recommendation reads the SLOs it names as
/// readServiceLevelObjectiveIds does - one to 100 IDs, each once, in any
/// case - and answers each in `results`: Missing or Added, NothingMissing,
/// or Refused with "Service Level Objective not found." for one it cannot
/// find.
#[tokio::test]
async fn bulk_recommendations_read_their_slos_and_answer_each_as_node_does() -> TestResult {
    let (state, store) = common::platform();
    let project_id = Uuid::new_v4().to_string();
    let slo = report_slo(&project_id, None);
    let slo_id = slo.id.clone();
    store.seed_slo(slo);
    let router = common::router(Arc::clone(&state));
    let auth = user_headers("slo-admin", &project_id);
    let rules = "/api/service-level-objective-burn-rate-rule/recommended-rules/bulk";
    let policy = "/api/service-level-objective-error-budget-policy-tier/recommended-policy/bulk";
    let no_ids = "serviceLevelObjectiveIds must be a list of Service Level Objective IDs.";
    let too_many: Vec<String> = (0..101).map(|_| Uuid::new_v4().to_string()).collect();

    for path in [
        rules.to_string(),
        format!("{rules}/add"),
        policy.to_string(),
        format!("{policy}/add"),
    ] {
        for (body, message) in [
            (json!({}), no_ids.to_string()),
            (json!({ "serviceLevelObjectiveIds": [] }), no_ids.to_string()),
            (json!({ "serviceLevelObjectiveIds": "x" }), no_ids.to_string()),
            (json!({ "serviceLevelObjectiveIds": [slo_id, 7] }), no_ids.to_string()),
            (json!({ "serviceLevelObjectiveIds": ["not-an-id"] }), no_ids.to_string()),
            (
                json!({ "serviceLevelObjectiveIds": too_many }),
                "serviceLevelObjectiveIds can name at most 100 SLOs. Send the rest in another request.".to_string(),
            ),
        ] {
            let refused = send_json(&router, Method::POST, &path, &auth, &body).await?;
            assert_eq!(refused.status, StatusCode::BAD_REQUEST, "{path} {body}");
            assert_eq!(refused.json()?["message"], message.as_str(), "{path} {body}");
        }
    }

    let unknown = Uuid::new_v4().to_string();
    let named = json!({
        "serviceLevelObjectiveIds": [slo_id, format!(" {} ", slo_id.to_uppercase()), unknown]
    });
    let refused = json!({
        "serviceLevelObjectiveId": unknown,
        "status": "Refused",
        "message": "Service Level Objective not found.",
    });
    for (path, key, first, again) in [
        (rules, "rules", "Missing", "Added"),
        (policy, "tiers", "Missing", "Added"),
    ] {
        let mut refused = refused.clone();
        refused[key] = json!([]);
        let preview = send_json(&router, Method::POST, path, &auth, &named)
            .await?
            .json()?;
        assert_eq!(
            preview["results"].as_array().map(Vec::len),
            Some(2),
            "{path}"
        );
        assert_eq!(
            preview["results"][0]["serviceLevelObjectiveId"],
            slo_id.as_str()
        );
        assert_eq!(preview["results"][0]["status"], first, "{path}");
        assert_eq!(preview["results"][1], refused, "{path}");
        let added = send_json(&router, Method::POST, &format!("{path}/add"), &auth, &named)
            .await?
            .json()?;
        assert_eq!(added["results"][0]["status"], again, "{path}");
        assert_eq!(added["results"][1], refused, "{path}");
        let nothing = send_json(&router, Method::POST, &format!("{path}/add"), &auth, &named)
            .await?
            .json()?;
        assert_eq!(nothing["results"][0]["status"], "NothingMissing", "{path}");
        assert_eq!(nothing["results"][0][key], json!([]), "{path}");
    }
    Ok(())
}

#[tokio::test]
async fn r2_t3_10_pg_add_burn_rate_rules_scopes_alert_severity_by_project_id() -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_a = Uuid::new_v4();
    let project_b = Uuid::new_v4();
    let slo_a = Uuid::new_v4();
    let sev_a = Uuid::new_v4();
    let sev_b = Uuid::new_v4();

    for (pid, name) in [(project_a, "Project A"), (project_b, "Project B")] {
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, NOW(), NOW())"#,
        )
        .bind(pid)
        .bind(name)
        .bind(format!("p-{}", pid.simple()))
        .execute(&pool)
        .await?;
    }
    for (sev_id, pid, name) in [(sev_a, project_a, "Sev A"), (sev_b, project_b, "Sev B")] {
        sqlx::query(
            r#"INSERT INTO "AlertSeverity" (
                   "_id", "projectId", "name", "slug", "color", "order",
                   "version", "createdByActorType", "createdAt", "updatedAt"
               ) VALUES ($1, $2, $3, $4, '#EF4444', 1, 1, 'System', NOW(), NOW())"#,
        )
        .bind(sev_id)
        .bind(pid)
        .bind(name)
        .bind(format!("sev-{}", sev_id.simple()))
        .execute(&pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "ServiceLevelObjective" (
               "_id", "projectId", "name", "slug", "sliType", "targetPercentage",
               "windowType", "windowDays", "timezone", "isEnabled",
               "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, $2, 'SLO A', $3, 'MonitorUptime', 99.9, 'Rolling', 30, 'UTC', true, 1, 'System', NOW(), NOW())"#,
    )
    .bind(slo_a)
    .bind(project_a)
    .bind(format!("slo-{}", slo_a.simple()))
    .execute(&pool)
    .await?;

    let store = PgPlatformStore::new(pool.clone(), &PlatformConfig::default());
    let rule_cross = Uuid::new_v4();
    let rule_own = Uuid::new_v4();

    store
        .add_burn_rate_rules(vec![
            SloBurnRateRuleRecord {
                id: rule_cross.to_string(),
                slo_id: slo_a.to_string(),
                project_id: project_a.to_string(),
                name: "Cross-tenant severity attempt".to_string(),
                budget_percentage: 2.0,
                burn_rate_threshold: 14.4,
                long_window_in_minutes: 60,
                short_window_in_minutes: 5,
                refire_suppression_minutes: Some(60),
                alert_severity: sev_b.to_string(),
                is_enabled: true,
            },
            SloBurnRateRuleRecord {
                id: rule_own.to_string(),
                slo_id: slo_a.to_string(),
                project_id: project_a.to_string(),
                name: "Same-project severity".to_string(),
                budget_percentage: 5.0,
                burn_rate_threshold: 6.0,
                long_window_in_minutes: 360,
                short_window_in_minutes: 30,
                refire_suppression_minutes: Some(60),
                alert_severity: sev_a.to_string(),
                is_enabled: true,
            },
        ])
        .await?;

    let cross_stored: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "alertSeverityId" FROM "ServiceLevelObjectiveBurnRateRule" WHERE "_id" = $1"#,
    )
    .bind(rule_cross)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        cross_stored, None,
        "foreign project's AlertSeverity UUID must NOT be linked"
    );

    let own_stored: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "alertSeverityId" FROM "ServiceLevelObjectiveBurnRateRule" WHERE "_id" = $1"#,
    )
    .bind(rule_own)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        own_stored,
        Some(sev_a),
        "own project's AlertSeverity UUID must be linked"
    );

    pool.close().await;
    drop(db);
    Ok(())
}

/// Regression test for `#16565`: MonitorUptime SLOs must reject `serviceVersion` on release-check.
#[tokio::test]
async fn release_check_rejects_service_version_on_monitor_uptime_slo() -> TestResult {
    let (state, store) = common::platform();
    let project_id = Uuid::new_v4().to_string();
    let slo = report_slo(&project_id, None);
    let slo_id = slo.id.clone();
    store.seed_slo(slo);
    let router = common::router(state);

    let resp = send(
        &router,
        Method::GET,
        &format!("/api/service-level-objective/{slo_id}/release-check?serviceVersion=v1.2.3"),
        &user_headers("u-owner", &project_id),
        None,
    )
    .await?;
    assert_eq!(resp.status, StatusCode::BAD_REQUEST);
    let msg = resp.json()?["message"].as_str().unwrap_or("").to_owned();
    assert!(
        msg.contains("serviceVersion") && msg.contains("monitor uptime"),
        "expected MonitorUptime serviceVersion refusal, got {msg}"
    );
    Ok(())
}

/// Regression test for `#16563` & `#16564` (`R3-T3-03`, `R3-T3-04`):
/// - `release-check` and `monthly-report` enforce `@AccessControlColumn("labels")` on
///   `ServiceLevelObjective` via `get_slo_as_caller`.
/// - `monthly-report` filters attached `monitors` by the caller's `Monitor` RBAC (keeping the
///   SLO's aggregate `months`/`total` intact while omitting unreadable monitor IDs/names) and
///   emits Node's exact `sloMonthlyReportToJSON` schema.
#[tokio::test]
async fn slo_release_check_and_monthly_report_enforce_label_rbac_and_monitor_filtering_pg(
) -> TestResult {
    let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };

    let project_id = Uuid::new_v4();
    let label_a = Uuid::new_v4();
    let label_b = Uuid::new_v4();
    let mon_a = Uuid::new_v4();
    let mon_b = Uuid::new_v4();
    let status_up = Uuid::new_v4();
    let slo_a = Uuid::new_v4();
    let slo_b = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, 'SLO RBAC Proj', $2, NOW(), NOW())"#,
    )
    .bind(project_id)
    .bind(format!("slo-rbac-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    for (lid, name) in [(label_a, "Team A"), (label_b, "Team B")] {
        sqlx::query(
            r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, '#2563eb', NOW(), NOW())"#,
        )
        .bind(lid)
        .bind(project_id)
        .bind(name)
        .bind(format!("lbl-{}", lid.simple()))
        .execute(&pool)
        .await?;
    }

    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "isOperationalState", "priority", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Operational', 'operational', '#22c55e', true, 1, NOW(), NOW())"#,
    )
    .bind(status_up)
    .bind(project_id)
    .execute(&pool)
    .await?;

    for (mid, name, lid) in [
        (mon_a, "Visible Monitor A", label_a),
        (mon_b, "Secret Monitor B", label_b),
    ] {
        sqlx::query(
            r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "firstMeasuredAt", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, 'Website', $5, NOW() - INTERVAL '10 days', NOW(), NOW())"#,
        )
        .bind(mid)
        .bind(project_id)
        .bind(name)
        .bind(format!("mon-{}", mid.simple()))
        .bind(status_up)
        .execute(&pool)
        .await?;
        sqlx::query(r#"INSERT INTO "MonitorLabel" ("monitorId", "labelId") VALUES ($1, $2)"#)
            .bind(mid)
            .bind(lid)
            .execute(&pool)
            .await?;
        sqlx::query(
            r#"INSERT INTO "MonitorStatusTimeline"
               ("_id", "version", "projectId", "monitorId", "monitorStatusId", "startsAt", "isMonitoringOff", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, NOW() - INTERVAL '10 days', false, NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(mid)
        .bind(status_up)
        .execute(&pool)
        .await?;
    }

    for (sid, name, lid) in [(slo_a, "SLO A", label_a), (slo_b, "SLO B", label_b)] {
        sqlx::query(
            r#"INSERT INTO "ServiceLevelObjective" (
                   "_id", "projectId", "name", "slug", "sliType", "targetPercentage",
                   "windowType", "windowDays", "multiMonitorMode", "sloStatus",
                   "atRiskThresholdPercentage", "deploymentsAllowed",
                   "version", "createdByActorType", "createdAt", "updatedAt"
               ) VALUES (
                   $1, $2, $3, $4, 'Monitor Uptime', 99.9,
                   'Rolling', 30, 'Any Down', 'Healthy', 25, true,
                   1, 'System', NOW(), NOW()
               )"#,
        )
        .bind(sid)
        .bind(project_id)
        .bind(name)
        .bind(format!("slo-{}", sid.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "ServiceLevelObjectiveLabel" ("serviceLevelObjectiveId", "labelId")
               VALUES ($1, $2)"#,
        )
        .bind(sid)
        .bind(lid)
        .execute(&pool)
        .await?;
    }

    // Attach BOTH mon_a (Label A) and mon_b (Label B) to slo_a, and mon_b to slo_b.
    for (sid, mid) in [(slo_a, mon_a), (slo_a, mon_b), (slo_b, mon_b)] {
        sqlx::query(
            r#"INSERT INTO "ServiceLevelObjectiveMonitor" ("serviceLevelObjectiveId", "monitorId")
               VALUES ($1, $2)"#,
        )
        .bind(sid)
        .bind(mid)
        .execute(&pool)
        .await?;
    }

    let config = PlatformConfig::default();
    let store = Arc::new(PgPlatformStore::new(pool.clone(), &config));
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let state = Arc::new(
        ou_domain_platform::state::PlatformDomainState::for_server(
            config,
            store,
            Arc::new(ou_security::InMemoryRateLimitStore::new()),
            Arc::new(LocalCacheBackend::new(64)),
            ModelEventEmitters::recording(),
            &EnvSource::default(),
        )
        .with_hooked_service(service),
    );
    let router = common::router(state);
    let pid = project_id.to_string();

    // Label-A-restricted caller for both SLOs and Monitors.
    let uid = Uuid::new_v4().to_string();
    let label_a_headers = common::member_with_grants(
        &uid,
        &pid,
        &[
            ("ReadServiceLevelObjective", &[label_a.to_string()]),
            ("ReadProjectMonitor", &[label_a.to_string()]),
        ],
    );

    // Label-A caller MUST get 404 on Label-B SLO for BOTH release-check and monthly-report!
    let rc_b = send(
        &router,
        Method::GET,
        &format!("/api/service-level-objective/{slo_b}/release-check"),
        &label_a_headers,
        None,
    )
    .await?;
    assert_eq!(rc_b.status, StatusCode::NOT_FOUND);

    let mr_b = send(
        &router,
        Method::GET,
        &format!("/api/service-level-objective/{slo_b}/monthly-report?months=1"),
        &label_a_headers,
        None,
    )
    .await?;
    assert_eq!(mr_b.status, StatusCode::NOT_FOUND);

    // Label-A caller CAN read slo_a, and monthly-report exposes ONLY mon_a (NEVER mon_b)!
    let rc_a = send(
        &router,
        Method::GET,
        &format!("/api/service-level-objective/{slo_a}/release-check"),
        &label_a_headers,
        None,
    )
    .await?;
    assert_eq!(rc_a.status, StatusCode::OK);

    let mr_a = send(
        &router,
        Method::GET,
        &format!("/api/service-level-objective/{slo_a}/monthly-report?months=2"),
        &label_a_headers,
        None,
    )
    .await?;
    assert_eq!(mr_a.status, StatusCode::OK);
    let mr_json = mr_a.json()?;
    assert_eq!(mr_json["unit"], "Seconds");
    assert_eq!(mr_json["sliType"], "Monitor Uptime");
    assert_eq!(
        mr_json["period"],
        json!({ "kind": "LastMonths", "months": 2 })
    );
    assert!(mr_json["months"][1]["monthStart"].as_str().is_some());
    assert!(mr_json["months"][1]["monthEnd"].as_str().is_some());
    assert_eq!(mr_json["months"][1]["isMonthToDate"], true);
    assert_eq!(mr_json["months"][1]["verdict"], "OnTrack");
    assert_eq!(mr_json["total"]["includesMonthToDate"], true);
    assert_eq!(mr_json["total"]["verdict"], "OnTrack");

    let monitors = mr_json["monitors"]
        .as_array()
        .ok_or("monitors must be array")?;
    assert_eq!(
        monitors.len(),
        1,
        "secret Label-B monitor MUST be filtered out, got {monitors:?}"
    );
    assert_eq!(monitors[0]["monitorId"], mon_a.to_string());
    assert_eq!(monitors[0]["name"], "Visible Monitor A");
    assert_eq!(monitors[0]["months"].as_array().map(Vec::len), Some(2));
    assert_eq!(monitors[0]["total"]["verdict"], "OnTrack");

    // Caller with SLO read ONLY (no Monitor read permission at all): aggregate report succeeds
    // with `monitors: []`!
    let slo_only_uid = Uuid::new_v4().to_string();
    let slo_only = common::member_with_grants(
        &slo_only_uid,
        &pid,
        &[("ReadServiceLevelObjective", &[label_a.to_string()])],
    );
    let mr_no_mon = send(
        &router,
        Method::GET,
        &format!("/api/service-level-objective/{slo_a}/monthly-report?months=1"),
        &slo_only,
        None,
    )
    .await?;
    assert_eq!(mr_no_mon.status, StatusCode::OK);
    let mr_no_mon_json = mr_no_mon.json()?;
    assert_eq!(mr_no_mon_json["monitors"], json!([]));
    assert!(mr_no_mon_json["total"]["total"].as_f64().unwrap_or(0.0) > 0.0);

    pool.close().await;
    drop(db);
    Ok(())
}
