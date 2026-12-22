//! Node's `CostOptimizationFixVerdict.test.ts`, with the summaries in full where Node only
//! looked for a part of them.

use chrono::{Duration, TimeZone};

use super::*;
use crate::code_fix::fix_production::verdict::MAX_PRODUCTION_SUMMARY_LENGTH;

const GIB: f64 = 1024.0 * 1024.0 * 1024.0;

fn deployed_at() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 10, 10, 10, 0, 0)
        .single()
        .unwrap_or_default()
}

fn after_deploy_hours(hours: i64) -> DateTime<Utc> {
    deployed_at()
        + Duration::minutes(COST_OPTIMIZATION_FIX_THRESHOLDS.rollout_grace_minutes)
        + Duration::hours(hours)
}

fn k8s_baseline() -> CostOptimizationMeasure {
    CostOptimizationMeasure {
        monthly_cost_usd: Some(400.0),
        cpu_request_cores: Some(2.0),
        memory_request_bytes: Some(4.0 * GIB),
        cost_sample_count: 48.0,
        oom_kill_count: 0.0,
        cpu_throttling_percent: Some(2.0),
        cpu_throttling_samples: Some(100.0),
        p99_latency_ms: Some(120.0),
        latency_span_count: Some(500.0),
    }
}

/// 40% cheaper, half the requests, throttling and p99 as they were.
fn k8s_after() -> CostOptimizationMeasure {
    CostOptimizationMeasure {
        monthly_cost_usd: Some(240.0),
        cpu_request_cores: Some(1.0),
        memory_request_bytes: Some(2.0 * GIB),
        cost_sample_count: 24.0,
        oom_kill_count: 0.0,
        cpu_throttling_percent: Some(3.0),
        cpu_throttling_samples: Some(80.0),
        p99_latency_ms: Some(125.0),
        latency_span_count: Some(400.0),
    }
}

fn unpriced(measure: CostOptimizationMeasure) -> CostOptimizationMeasure {
    CostOptimizationMeasure {
        monthly_cost_usd: None,
        ..measure
    }
}

fn target() -> String {
    describe_cost_target("checkout-api", Some("production"), Some("api"))
}

fn decide(
    kind: CostOptimizationBaselineKind,
    hours: i64,
    baseline: &CostOptimizationMeasure,
    since_deploy: Option<&CostOptimizationMeasure>,
    expected_savings_percent: f64,
    deploy_label: &str,
    target_label: &str,
) -> FixProductionVerdict {
    decide_cost_optimization_verdict(&CostOptimizationVerdictInput {
        kind,
        deployed_at: deployed_at(),
        now: after_deploy_hours(hours),
        baseline,
        since_deploy,
        expected_savings_percent,
        deploy_label,
        target_label,
    })
}

#[test]
fn the_required_reduction_is_half_the_expected_above_five_percent_and_ten_at_most() {
    assert_eq!(compute_required_reduction_percent(0.0), 10.0);
    assert_eq!(compute_required_reduction_percent(-5.0), 10.0);
    assert_eq!(compute_required_reduction_percent(f64::NAN), 10.0);
    // 6% expected: half is 3%, raised to the 5% floor.
    assert_eq!(compute_required_reduction_percent(6.0), 5.0);
    assert_eq!(compute_required_reduction_percent(14.0), 7.0);
    assert_eq!(compute_required_reduction_percent(20.0), 10.0);
    assert_eq!(compute_required_reduction_percent(50.0), 10.0);
}

#[test]
fn spend_priced_on_both_sides_is_compared_first() {
    let reduction = compute_cost_reduction(
        &CostOptimizationMeasure {
            monthly_cost_usd: Some(500.0),
            ..k8s_baseline()
        },
        &CostOptimizationMeasure {
            monthly_cost_usd: Some(325.0),
            ..k8s_after()
        },
        40.0,
    );
    assert_eq!(reduction.basis, CostReductionBasis::Cost);
    assert!((reduction.reduction_percent - 35.0).abs() < 1e-9);
    assert!(reduction.is_achieved && !reduction.is_unchanged_or_higher);
    assert_eq!(
        reduction.detail,
        "monthly cost fell 35% ($500/mo -> $325/mo, saving $175/mo)"
    );
}

#[test]
fn unpriced_spend_falls_back_to_the_requests() {
    let reduction = compute_cost_reduction(&unpriced(k8s_baseline()), &unpriced(k8s_after()), 50.0);
    assert_eq!(reduction.basis, CostReductionBasis::Allocation);
    assert!((reduction.reduction_percent - 50.0).abs() < 1e-9);
    assert!(reduction.is_achieved);
    assert_eq!(
        reduction.detail,
        "resource requests changed (CPU request 2 -> 1, memory request 4Gi -> 2Gi; 50% lower)"
    );
}

#[test]
fn a_change_of_one_request_is_judged_on_the_one_it_moved() {
    let reduction = compute_cost_reduction(
        &CostOptimizationMeasure {
            memory_request_bytes: Some(2.0 * GIB),
            ..unpriced(k8s_baseline())
        },
        &unpriced(k8s_after()),
        50.0,
    );
    assert_eq!(reduction.basis, CostReductionBasis::Allocation);
    assert!((reduction.reduction_percent - 50.0).abs() < 1e-9);
    assert!(reduction.is_achieved);
}

#[test]
fn spend_unchanged_or_higher_is_told() {
    let flat = compute_cost_reduction(
        &k8s_baseline(),
        &CostOptimizationMeasure {
            monthly_cost_usd: Some(400.0),
            ..k8s_after()
        },
        30.0,
    );
    assert!(!flat.is_achieved && flat.is_unchanged_or_higher);
    assert_eq!(flat.detail, "monthly cost stayed at $400/mo");
    let higher = compute_cost_reduction(
        &k8s_baseline(),
        &CostOptimizationMeasure {
            monthly_cost_usd: Some(460.0),
            ..k8s_after()
        },
        30.0,
    );
    assert!(!higher.is_achieved && higher.is_unchanged_or_higher);
    assert!((higher.reduction_percent + 15.0).abs() < 1e-9);
    assert_eq!(higher.detail, "monthly cost rose 15% ($400/mo -> $460/mo)");
}

#[test]
fn nothing_comparable_is_no_basis() {
    let empty = CostOptimizationMeasure {
        cost_sample_count: 10.0,
        ..CostOptimizationMeasure::default()
    };
    let reduction = compute_cost_reduction(&empty, &empty, 25.0);
    assert_eq!(reduction.basis, CostReductionBasis::None);
    assert!(!reduction.is_achieved);
}

#[test]
fn steady_reliability_passes_every_guardrail() {
    assert_eq!(
        evaluate_reliability_guardrails(&k8s_baseline(), &k8s_after(), None, None),
        ReliabilityGuardrailAssessment::default()
    );
}

#[test]
fn an_oomkill_where_there_were_none_or_a_faster_rate_of_them_regresses() {
    let first = evaluate_reliability_guardrails(
        &k8s_baseline(),
        &CostOptimizationMeasure {
            oom_kill_count: 2.0,
            ..k8s_after()
        },
        None,
        None,
    );
    assert!(first.has_regression && first.oom_kill_regressed);
    assert_eq!(
        first.reasons,
        vec!["2 OOMKills observed after deploy (against 0 before merge)".to_string()]
    );
    // One in the week before the merge, one in the day since: seven times the rate.
    let spiked = evaluate_reliability_guardrails(
        &CostOptimizationMeasure {
            oom_kill_count: 1.0,
            ..k8s_baseline()
        },
        &CostOptimizationMeasure {
            oom_kill_count: 1.0,
            ..k8s_after()
        },
        Some(7.0),
        Some(24 * HOUR_IN_MS),
    );
    assert!(spiked.oom_kill_regressed);
    assert_eq!(
        spiked.reasons,
        vec!["OOMKills spiked after deploy (1 observed vs 1 in the 7-day baseline)".to_string()]
    );
    // Seven in the week, one in two days: fewer.
    let lower = evaluate_reliability_guardrails(
        &CostOptimizationMeasure {
            oom_kill_count: 7.0,
            ..k8s_baseline()
        },
        &CostOptimizationMeasure {
            oom_kill_count: 1.0,
            ..k8s_after()
        },
        Some(7.0),
        Some(48 * HOUR_IN_MS),
    );
    assert!(!lower.oom_kill_regressed);
}

#[test]
fn cpu_throttling_past_its_floors_regresses_and_severe_throttling_without_a_baseline_too() {
    let spiked = evaluate_reliability_guardrails(
        &CostOptimizationMeasure {
            cpu_throttling_percent: Some(4.0),
            ..k8s_baseline()
        },
        &CostOptimizationMeasure {
            cpu_throttling_percent: Some(18.0),
            cpu_throttling_samples: Some(40.0),
            ..k8s_after()
        },
        None,
        None,
    );
    assert!(spiked.has_regression && spiked.cpu_throttling_regressed);
    assert_eq!(
        spiked.reasons,
        vec!["CPU throttling spiked from 4% to 18%".to_string()]
    );
    let severe = evaluate_reliability_guardrails(
        &CostOptimizationMeasure {
            cpu_throttling_percent: None,
            ..k8s_baseline()
        },
        &CostOptimizationMeasure {
            cpu_throttling_percent: Some(32.0),
            cpu_throttling_samples: Some(20.0),
            ..k8s_after()
        },
        None,
        None,
    );
    assert_eq!(
        severe.reasons,
        vec!["CPU throttling reached 32% after deploy".to_string()]
    );
}

#[test]
fn throttling_noise_or_too_few_samples_never_regresses() {
    let low = evaluate_reliability_guardrails(
        &k8s_baseline(),
        &CostOptimizationMeasure {
            cpu_throttling_percent: Some(8.0),
            cpu_throttling_samples: Some(50.0),
            ..k8s_after()
        },
        None,
        None,
    );
    assert!(!low.cpu_throttling_regressed);
    let thin = evaluate_reliability_guardrails(
        &k8s_baseline(),
        &CostOptimizationMeasure {
            cpu_throttling_percent: Some(40.0),
            cpu_throttling_samples: Some(5.0),
            ..k8s_after()
        },
        None,
        None,
    );
    assert!(!thin.cpu_throttling_regressed);
}

#[test]
fn a_p99_a_quarter_and_50_ms_slower_over_enough_spans_regresses() {
    let regressed = evaluate_reliability_guardrails(
        &CostOptimizationMeasure {
            p99_latency_ms: Some(200.0),
            latency_span_count: Some(300.0),
            ..k8s_baseline()
        },
        &CostOptimizationMeasure {
            p99_latency_ms: Some(280.0),
            latency_span_count: Some(150.0),
            ..k8s_after()
        },
        None,
        None,
    );
    assert!(regressed.has_regression && regressed.p99_latency_regressed);
    assert_eq!(
        regressed.reasons,
        vec!["p99 latency regressed from 200 ms to 280 ms (+40%)".to_string()]
    );
    // Three times as slow, but 20 ms.
    let jitter = evaluate_reliability_guardrails(
        &CostOptimizationMeasure {
            p99_latency_ms: Some(10.0),
            latency_span_count: Some(300.0),
            ..k8s_baseline()
        },
        &CostOptimizationMeasure {
            p99_latency_ms: Some(30.0),
            latency_span_count: Some(300.0),
            ..k8s_after()
        },
        None,
        None,
    );
    assert!(!jitter.p99_latency_regressed);
    let thin = evaluate_reliability_guardrails(
        &CostOptimizationMeasure {
            p99_latency_ms: Some(200.0),
            latency_span_count: Some(300.0),
            ..k8s_baseline()
        },
        &CostOptimizationMeasure {
            p99_latency_ms: Some(500.0),
            latency_span_count: Some(20.0),
            ..k8s_after()
        },
        None,
        None,
    );
    assert!(!thin.p99_latency_regressed);
}

#[test]
fn a_baseline_needs_enough_samples_and_a_positive_figure() {
    assert_eq!(
        decide_cost_optimization_baseline(
            CostOptimizationBaselineKind::KubernetesWorkload,
            &k8s_baseline(),
            &target()
        ),
        None
    );
    assert_eq!(
        decide_cost_optimization_baseline(
            CostOptimizationBaselineKind::CloudResource,
            &CostOptimizationMeasure {
                monthly_cost_usd: Some(250.0),
                cost_sample_count: 1.0,
                ..CostOptimizationMeasure::default()
            },
            &describe_cost_target("i-0abc123", None, None)
        ),
        None
    );
    assert_eq!(
        min_cost_samples_for_kind(CostOptimizationBaselineKind::KubernetesWorkload),
        4.0
    );
    assert_eq!(
        min_cost_samples_for_kind(CostOptimizationBaselineKind::CloudResource),
        1.0
    );
    assert_eq!(
        decide_cost_optimization_baseline(
            CostOptimizationBaselineKind::KubernetesWorkload,
            &CostOptimizationMeasure {
                cost_sample_count: 2.0,
                ..k8s_baseline()
            },
            "\"production/checkout-api\""
        ),
        Some(FixProductionVerdict::new(
            FixProductionStatus::Unverifiable,
            "\"production/checkout-api\" recorded 2 cost allocation samples in the 7 days before the fix merged: too few to establish a cost baseline."
        ))
    );
    assert_eq!(
        decide_cost_optimization_baseline(
            CostOptimizationBaselineKind::KubernetesWorkload,
            &CostOptimizationMeasure {
                monthly_cost_usd: Some(0.0),
                cpu_request_cores: Some(0.0),
                memory_request_bytes: Some(0.0),
                cost_sample_count: 24.0,
                ..CostOptimizationMeasure::default()
            },
            "\"production/checkout-api\""
        ),
        Some(FixProductionVerdict::new(
            FixProductionStatus::Unverifiable,
            "\"production/checkout-api\" had no positive baseline cost or resource request figures in the 7 days before the fix merged, so realized savings cannot be verified."
        ))
    );
}

#[test]
fn a_target_is_named_by_its_namespace_and_its_container_when_another() {
    assert_eq!(target(), "\"production/checkout-api (api)\"");
    assert_eq!(describe_cost_target("web", None, Some("web")), "\"web\"");
}

#[test]
fn cost_down_with_steady_reliability_is_verified() {
    let verified = decide(
        CostOptimizationBaselineKind::KubernetesWorkload,
        25,
        &k8s_baseline(),
        Some(&k8s_after()),
        40.0,
        "version 2.1.0",
        &target(),
    );
    assert_eq!(
        verified,
        FixProductionVerdict::new(
            FixProductionStatus::Verified,
            "Verified savings for \"production/checkout-api (api)\": monthly cost fell 40% ($400/mo -> $240/mo, saving $160/mo) in the 25 hours since version 2.1.0 shipped the right-sizing change, with zero OOMKills and no CPU throttling or p99 latency regression."
        )
    );
    let requests = decide(
        CostOptimizationBaselineKind::KubernetesWorkload,
        30,
        &unpriced(k8s_baseline()),
        Some(&unpriced(k8s_after())),
        50.0,
        "commit abc1234",
        &target(),
    );
    assert_eq!(requests.status, FixProductionStatus::Verified);
    assert!(
        requests.summary.contains("50% lower"),
        "{}",
        requests.summary
    );
}

#[test]
fn an_oomkill_regresses_with_its_reason_first_even_before_a_day() {
    let after_a_day = decide(
        CostOptimizationBaselineKind::KubernetesWorkload,
        26,
        &k8s_baseline(),
        Some(&CostOptimizationMeasure {
            monthly_cost_usd: Some(200.0),
            oom_kill_count: 3.0,
            ..k8s_after()
        }),
        50.0,
        "version 2.1.0",
        &target(),
    );
    assert_eq!(
        after_a_day,
        FixProductionVerdict::new(
            FixProductionStatus::Regressed,
            "Reliability guardrail regressed for \"production/checkout-api (api)\" after version 2.1.0 shipped the right-sizing change: 3 OOMKills observed after deploy (against 0 before merge). (Monthly cost fell 50% ($400/mo -> $200/mo, saving $200/mo).)"
        )
    );
    let early = decide(
        CostOptimizationBaselineKind::KubernetesWorkload,
        2,
        &k8s_baseline(),
        Some(&CostOptimizationMeasure {
            oom_kill_count: 1.0,
            ..CostOptimizationMeasure::default()
        }),
        40.0,
        "version 2.1.0",
        &target(),
    );
    assert_eq!(early.status, FixProductionStatus::Regressed);
    assert!(
        early.summary.contains("1 OOMKill observed after deploy"),
        "{}",
        early.summary
    );
}

#[test]
fn throttling_or_a_slower_p99_regresses_a_cheaper_workload() {
    let throttled = decide(
        CostOptimizationBaselineKind::KubernetesWorkload,
        26,
        &CostOptimizationMeasure {
            cpu_throttling_percent: Some(3.0),
            ..k8s_baseline()
        },
        Some(&CostOptimizationMeasure {
            monthly_cost_usd: Some(220.0),
            cpu_throttling_percent: Some(24.0),
            cpu_throttling_samples: Some(60.0),
            ..k8s_after()
        }),
        45.0,
        "version 2.1.0",
        &target(),
    );
    assert_eq!(throttled.status, FixProductionStatus::Regressed);
    assert!(
        throttled
            .summary
            .contains("CPU throttling spiked from 3% to 24%"),
        "{}",
        throttled.summary
    );
    let slower = decide(
        CostOptimizationBaselineKind::KubernetesWorkload,
        26,
        &CostOptimizationMeasure {
            p99_latency_ms: Some(160.0),
            latency_span_count: Some(400.0),
            ..k8s_baseline()
        },
        Some(&CostOptimizationMeasure {
            monthly_cost_usd: Some(220.0),
            p99_latency_ms: Some(320.0),
            latency_span_count: Some(300.0),
            ..k8s_after()
        }),
        45.0,
        "version 2.1.0",
        &target(),
    );
    assert_eq!(slower.status, FixProductionStatus::Regressed);
    assert!(slower.summary.contains("+100%"), "{}", slower.summary);
}

#[test]
fn every_guardrail_regressed_is_told_within_the_summarys_column() {
    let all = decide(
        CostOptimizationBaselineKind::KubernetesWorkload,
        26,
        &CostOptimizationMeasure {
            latency_span_count: Some(400.0),
            ..k8s_baseline()
        },
        Some(&CostOptimizationMeasure {
            monthly_cost_usd: Some(200.0),
            oom_kill_count: 4.0,
            cpu_throttling_percent: Some(35.0),
            cpu_throttling_samples: Some(60.0),
            p99_latency_ms: Some(360.0),
            latency_span_count: Some(300.0),
            ..k8s_after()
        }),
        50.0,
        "version 2.1.0",
        &target(),
    );
    assert_eq!(all.status, FixProductionStatus::Regressed);
    assert!(all.summary.encode_utf16().count() <= MAX_PRODUCTION_SUMMARY_LENGTH);
    for told in ["OOMKills", "CPU throttling", "p99 latency"] {
        assert!(all.summary.contains(told), "{told}: {}", all.summary);
    }
}

#[test]
fn savings_that_never_came_regress() {
    let flat = decide(
        CostOptimizationBaselineKind::KubernetesWorkload,
        26,
        &k8s_baseline(),
        Some(&CostOptimizationMeasure {
            monthly_cost_usd: Some(400.0),
            ..k8s_after()
        }),
        40.0,
        "version 2.1.0",
        &target(),
    );
    assert_eq!(
        flat,
        FixProductionVerdict::new(
            FixProductionStatus::Regressed,
            "Cost savings were not realized for \"production/checkout-api (api)\": monthly cost stayed at $400/mo in the 26 hours since version 2.1.0 shipped the right-sizing change (expected ~40% reduction); the change may not have applied or drifted back."
        )
    );
    let higher = decide(
        CostOptimizationBaselineKind::CloudResource,
        26,
        &CostOptimizationMeasure {
            monthly_cost_usd: Some(300.0),
            cost_sample_count: 7.0,
            ..CostOptimizationMeasure::default()
        },
        Some(&CostOptimizationMeasure {
            monthly_cost_usd: Some(330.0),
            cost_sample_count: 2.0,
            ..CostOptimizationMeasure::default()
        }),
        35.0,
        "commit def5678",
        "\"prod-db-01\"",
    );
    assert_eq!(higher.status, FixProductionStatus::Regressed);
    assert!(higher.summary.contains("rose 10%"), "{}", higher.summary);
}

#[test]
fn too_few_samples_are_watched_and_unverifiable_once_the_week_is_over() {
    let early = decide(
        CostOptimizationBaselineKind::KubernetesWorkload,
        6,
        &k8s_baseline(),
        None,
        40.0,
        "version 2.1.0",
        &target(),
    );
    assert_eq!(
        early,
        FixProductionVerdict::new(
            FixProductionStatus::Watching,
            "Version 2.1.0 shipped the right-sizing change. Baseline spend for \"production/checkout-api (api)\" was $400/mo; savings and OOM/throttling/latency guardrails are checked once the change has run for a day."
        )
    );
    let thin = CostOptimizationMeasure {
        cost_sample_count: 2.0,
        ..k8s_after()
    };
    let watching = decide(
        CostOptimizationBaselineKind::KubernetesWorkload,
        30,
        &k8s_baseline(),
        Some(&thin),
        40.0,
        "version 2.1.0",
        &target(),
    );
    assert_eq!(watching.status, FixProductionStatus::Watching);
    assert!(
        watching.summary.ends_with(
            "; there are not enough post-deploy cost allocation samples yet to compare."
        ),
        "{}",
        watching.summary
    );
    let expired = decide(
        CostOptimizationBaselineKind::KubernetesWorkload,
        7 * 24 + 1,
        &k8s_baseline(),
        Some(&thin),
        40.0,
        "version 2.1.0",
        &target(),
    );
    assert_eq!(
        expired,
        FixProductionVerdict::new(
            FixProductionStatus::Unverifiable,
            "\"production/checkout-api (api)\" recorded 2 cost allocation samples in the 7 days since version 2.1.0 shipped the right-sizing change: too few to verify realized savings."
        )
    );
}

#[test]
fn a_small_reduction_is_watched_then_unverifiable() {
    let small = CostOptimizationMeasure {
        monthly_cost_usd: Some(384.0),
        ..k8s_after()
    };
    let watching = decide(
        CostOptimizationBaselineKind::KubernetesWorkload,
        30,
        &k8s_baseline(),
        Some(&small),
        40.0,
        "version 2.1.0",
        &target(),
    );
    assert_eq!(
        watching.summary,
        "Version 2.1.0 shipped the right-sizing change. Baseline spend for \"production/checkout-api (api)\" was $400/mo; monthly cost fell 4% ($400/mo -> $384/mo, saving $16.00/mo), below the 10% reduction threshold so far."
    );
    let expired = decide(
        CostOptimizationBaselineKind::KubernetesWorkload,
        7 * 24 + 1,
        &k8s_baseline(),
        Some(&small),
        40.0,
        "version 2.1.0",
        &target(),
    );
    assert_eq!(expired.status, FixProductionStatus::Unverifiable);
    assert!(
        expired
            .summary
            .ends_with(", below the 10% threshold needed to confirm realized savings."),
        "{}",
        expired.summary
    );
}

#[test]
fn quantities_and_money_are_said_as_node_says_them() {
    assert_eq!(format_cpu_cores(0.25), "250m");
    assert_eq!(format_cpu_cores(1.5), "1.5");
    assert_eq!(format_cpu_cores(2.0), "2");
    assert_eq!(format_memory_bytes(1.5 * GIB), "1.5Gi");
    assert_eq!(format_memory_bytes(512.0 * 1024.0 * 1024.0), "512Mi");
    assert_eq!(format_memory_bytes(100.0), "1Ki");
    assert_eq!(format_usd_monthly(1204.4), "$1,204/mo");
    assert_eq!(format_usd_monthly(12.5), "$12.50/mo");
    assert_eq!(format_usd_monthly(0.0), "$0/mo");
    assert_eq!(format_percent(12.46), "12.5%");
    assert_eq!(format_percent(30.0), "30%");

    // CostReductionBasis::None: watching before max_watch_days and Unverifiable once over!
    let no_basis_base = CostOptimizationMeasure {
        monthly_cost_usd: None,
        cpu_request_cores: None,
        memory_request_bytes: None,
        cost_sample_count: 50.0,
        ..CostOptimizationMeasure::default()
    };
    let no_basis_after = CostOptimizationMeasure {
        monthly_cost_usd: None,
        cpu_request_cores: None,
        memory_request_bytes: None,
        cost_sample_count: 50.0,
        ..CostOptimizationMeasure::default()
    };
    let waiting_basis = decide(
        CostOptimizationBaselineKind::KubernetesWorkload,
        36,
        &no_basis_base,
        Some(&no_basis_after),
        25.0,
        "version 2.1.0",
        &target(),
    );
    assert_eq!(waiting_basis.status, FixProductionStatus::Watching);
    assert!(waiting_basis.summary.contains("comparable post-deploy"));
    let over_basis = decide(
        CostOptimizationBaselineKind::KubernetesWorkload,
        7 * 24 + 1,
        &no_basis_base,
        Some(&no_basis_after),
        25.0,
        "version 2.1.0",
        &target(),
    );
    assert_eq!(over_basis.status, FixProductionStatus::Unverifiable);
    assert!(over_basis.summary.contains("No comparable cost or request"));
}
