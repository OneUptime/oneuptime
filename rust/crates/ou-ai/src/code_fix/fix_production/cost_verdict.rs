//! Whether a merged right-sizing pull request (`FixCostOptimization`, #13211) both realized the
//! cost or request reduction it was opened for and kept its workload free of reliability
//! regressions (Node's `CostOptimizationFixVerdict`): the pure decisions behind the
//! CostOptimization check, so every threshold is pinned by tests.
//!
//! A right-sizing change that cuts spend at the price of OOMKills, CPU throttling or a slower
//! p99 is never verified: the reliability guardrails come first and regress it, saying why. A
//! change whose cost or requests stayed flat or rose is regressed too: the savings never came,
//! or drifted back.

use chrono::{DateTime, Utc};
use ou_data_classifier::js::number_to_string;
use serde::{Deserialize, Serialize};

use super::check::FixProductionStatus;
use super::verdict::{
    capitalize, describe_duration, fit_verdict, format_count, js_round, js_to_fixed, quote_name,
    watched_milliseconds, FixProductionVerdict, FIX_PRODUCTION_THRESHOLDS, HOUR_IN_MS,
};
use crate::change_impact::format_duration_ms;

/// What a right-sizing pull request changes (`CostOptimizationBaselineKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize, Serialize)]
pub enum CostOptimizationBaselineKind {
    KubernetesWorkload,
    CloudResource,
}

/// The hours in a month, as costs are projected (`HOURS_IN_MONTH`).
pub const HOURS_IN_MONTH: f64 = 730.0;

/// The CostOptimization check's thresholds (`COST_OPTIMIZATION_FIX_THRESHOLDS`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CostOptimizationFixThresholds {
    pub rollout_grace_minutes: i64,
    pub min_watch_hours: i64,
    pub max_watch_days: i64,
    pub baseline_days: i64,
    /// The least Kubernetes cost allocation samples a workload is judged on.
    pub min_kubernetes_cost_samples: f64,
    /// The least days of cloud cost a resource is judged on.
    pub min_cloud_cost_samples: f64,
    /// A cost or request reduction (%) that verifies on its own.
    pub min_cost_reduction_percent: f64,
    /// The least share of the expected savings that verifies (0.5 is half).
    pub min_realized_expected_share: f64,
    /// So small expected savings do not verify on 1-4% jitter.
    pub min_noise_floor_reduction_percent: f64,
    /// The least CPU throttling (%) after the deploy that is a spike.
    pub min_cpu_throttling_percent_after: f64,
    /// The least rise, in points, of CPU throttling that is a spike.
    pub cpu_throttling_min_increase_points: f64,
    /// How many times the baseline's throttling a spike is.
    pub cpu_throttling_ratio: f64,
    /// Throttling (%) that is a spike even without a baseline.
    pub severe_cpu_throttling_percent_without_baseline: f64,
    pub min_cpu_throttling_samples: f64,
    /// How many times the baseline's p99 a regression is...
    pub p99_latency_ratio: f64,
    /// ...and by at least this many milliseconds.
    pub p99_latency_min_increase_ms: f64,
    pub min_latency_spans: f64,
    /// When the baseline had OOMKills, the rise of their daily rate that regresses.
    pub oom_kill_rate_increase_ratio: f64,
}

/// The thresholds of a right-sizing fix.
pub const COST_OPTIMIZATION_FIX_THRESHOLDS: CostOptimizationFixThresholds =
    CostOptimizationFixThresholds {
        rollout_grace_minutes: FIX_PRODUCTION_THRESHOLDS.rollout_grace_minutes,
        min_watch_hours: 24,
        max_watch_days: 7,
        baseline_days: 7,
        min_kubernetes_cost_samples: 4.0,
        min_cloud_cost_samples: 1.0,
        min_cost_reduction_percent: 10.0,
        min_realized_expected_share: 0.5,
        min_noise_floor_reduction_percent: 5.0,
        min_cpu_throttling_percent_after: 10.0,
        cpu_throttling_min_increase_points: 5.0,
        cpu_throttling_ratio: 1.5,
        severe_cpu_throttling_percent_without_baseline: 25.0,
        min_cpu_throttling_samples: 10.0,
        p99_latency_ratio: 1.25,
        p99_latency_min_increase_ms: 50.0,
        min_latency_spans: 50.0,
        oom_kill_rate_increase_ratio: 1.25,
    };

/// Cost, allocation and reliability over one window (`CostOptimizationMeasure`).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct CostOptimizationMeasure {
    /// The window's spend projected over a month, in USD, when priced.
    pub monthly_cost_usd: Option<f64>,
    /// The CPU cores requested per container on average (Kubernetes workloads).
    pub cpu_request_cores: Option<f64>,
    /// The memory requested per container on average, in bytes.
    pub memory_request_bytes: Option<f64>,
    pub cost_sample_count: f64,
    pub oom_kill_count: f64,
    /// The share (0-100) of CFS periods throttled, when cAdvisor reports them.
    pub cpu_throttling_percent: Option<f64>,
    pub cpu_throttling_samples: Option<f64>,
    /// The linked service's p99, in milliseconds.
    pub p99_latency_ms: Option<f64>,
    pub latency_span_count: Option<f64>,
}

/// What the figures are compared by (`CostReductionAssessment.basis`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CostReductionBasis {
    Cost,
    Allocation,
    None,
}

/// How far cost or requests fell (`CostReductionAssessment`).
#[derive(Debug, Clone, PartialEq)]
pub struct CostReductionAssessment {
    pub basis: CostReductionBasis,
    /// Positive is cheaper (30 is 30% cheaper), negative dearer.
    pub reduction_percent: f64,
    pub required_reduction_percent: f64,
    pub is_achieved: bool,
    pub is_unchanged_or_higher: bool,
    /// The figures before and after, as a clause.
    pub detail: String,
}

/// What the reliability guardrails found (`ReliabilityGuardrailAssessment`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ReliabilityGuardrailAssessment {
    pub has_regression: bool,
    pub oom_kill_regressed: bool,
    pub cpu_throttling_regressed: bool,
    pub p99_latency_regressed: bool,
    pub reasons: Vec<String>,
}

/// The least cost samples a kind is judged on (`minCostSamplesForKind`).
pub fn min_cost_samples_for_kind(kind: CostOptimizationBaselineKind) -> f64 {
    match kind {
        CostOptimizationBaselineKind::CloudResource => {
            COST_OPTIMIZATION_FIX_THRESHOLDS.min_cloud_cost_samples
        }
        CostOptimizationBaselineKind::KubernetesWorkload => {
            COST_OPTIMIZATION_FIX_THRESHOLDS.min_kubernetes_cost_samples
        }
    }
}

/// The workload or resource, quoted (`describeCostTarget`).
pub fn describe_cost_target(
    target_name: &str,
    namespace: Option<&str>,
    container_name: Option<&str>,
) -> String {
    let mut parts = vec![match namespace.filter(|namespace| !namespace.is_empty()) {
        Some(namespace) => format!("{namespace}/{target_name}"),
        None => target_name.to_string(),
    }];
    if let Some(container) =
        container_name.filter(|container| !container.is_empty() && *container != target_name)
    {
        parts.push(format!("({container})"));
    }
    quote_name(&parts.join(" "))
}

/// `$1,204/mo`, `$12.50/mo` (`formatUsdMonthly`).
fn format_usd_monthly(usd: f64) -> String {
    if !usd.is_finite() || usd <= 0.0 {
        return "$0/mo".to_string();
    }
    if usd >= 100.0 {
        return format!("${}/mo", format_count(usd));
    }
    format!("${}/mo", js_to_fixed(usd, 2))
}

/// `30%`, `12.5%` (`formatPercent`).
fn format_percent(percent: f64) -> String {
    if !percent.is_finite() {
        return "0%".to_string();
    }
    let rounded = js_round(percent * 10.0) / 10.0;
    if rounded.fract() == 0.0 {
        format!("{}%", number_to_string(rounded))
    } else {
        format!("{}%", js_to_fixed(rounded, 1))
    }
}

/// `500m`, `1.5` (`formatCpuCores`).
pub fn format_cpu_cores(cores: f64) -> String {
    if !cores.is_finite() {
        return "-".to_string();
    }
    if cores < 1.0 {
        return format!("{}m", number_to_string(js_round(cores * 1000.0)));
    }
    number_to_string(js_to_fixed(cores, 2).parse::<f64>().unwrap_or(0.0))
}

/// `512Mi`, `2Gi`, `4Ki` (`formatMemoryBytes`).
pub fn format_memory_bytes(bytes: f64) -> String {
    if !bytes.is_finite() {
        return "-".to_string();
    }
    let gibibyte = 1024.0 * 1024.0 * 1024.0;
    let mebibyte = 1024.0 * 1024.0;
    if bytes >= gibibyte {
        let gib = js_to_fixed(bytes / gibibyte, 2)
            .parse::<f64>()
            .unwrap_or(0.0);
        return format!("{}Gi", number_to_string(gib));
    }
    if bytes >= mebibyte {
        return format!("{}Mi", number_to_string(js_round(bytes / mebibyte)));
    }
    format!("{}Ki", number_to_string(js_round(bytes / 1024.0).max(1.0)))
}

/// A positive, finite figure.
fn positive(value: Option<f64>) -> Option<f64> {
    value.filter(|value| value.is_finite() && *value > 0.0)
}

/// A finite figure, none below zero.
fn not_negative(value: Option<f64>) -> Option<f64> {
    value.filter(|value| value.is_finite() && *value >= 0.0)
}

/// The least reduction that confirms savings (`computeRequiredReductionPercent`): half the
/// expected savings above a 5% noise floor, or 10% - whichever is less.
pub fn compute_required_reduction_percent(expected_savings_percent: f64) -> f64 {
    let thresholds = COST_OPTIMIZATION_FIX_THRESHOLDS;
    if !expected_savings_percent.is_finite() || expected_savings_percent <= 0.0 {
        return thresholds.min_cost_reduction_percent;
    }
    let half_expected = expected_savings_percent * thresholds.min_realized_expected_share;
    thresholds.min_cost_reduction_percent.min(
        thresholds
            .min_noise_floor_reduction_percent
            .max(half_expected),
    )
}

/// Cost since the deploy against the baseline when both are priced, else the CPU and memory
/// requests (`computeCostReduction`).
pub fn compute_cost_reduction(
    baseline: &CostOptimizationMeasure,
    since_deploy: &CostOptimizationMeasure,
    expected_savings_percent: f64,
) -> CostReductionAssessment {
    let required_reduction_percent = compute_required_reduction_percent(expected_savings_percent);
    if let (Some(base_cost), Some(since_cost)) = (
        positive(baseline.monthly_cost_usd),
        not_negative(since_deploy.monthly_cost_usd),
    ) {
        let reduction_percent = (base_cost - since_cost) / base_cost * 100.0;
        let saved = (base_cost - since_cost).max(0.0);
        let detail = if reduction_percent > 0.0 {
            format!(
                "monthly cost fell {} ({} -> {}, saving {})",
                format_percent(reduction_percent),
                format_usd_monthly(base_cost),
                format_usd_monthly(since_cost),
                format_usd_monthly(saved)
            )
        } else if reduction_percent < 0.0 {
            format!(
                "monthly cost rose {} ({} -> {})",
                format_percent(reduction_percent.abs()),
                format_usd_monthly(base_cost),
                format_usd_monthly(since_cost)
            )
        } else {
            format!("monthly cost stayed at {}", format_usd_monthly(base_cost))
        };
        return CostReductionAssessment {
            basis: CostReductionBasis::Cost,
            reduction_percent,
            required_reduction_percent,
            is_achieved: reduction_percent >= required_reduction_percent,
            is_unchanged_or_higher: reduction_percent <= 0.0,
            detail,
        };
    }
    let mut dimensions: Vec<(f64, String)> = Vec::new();
    if let (Some(base), Some(since)) = (
        positive(baseline.cpu_request_cores),
        not_negative(since_deploy.cpu_request_cores),
    ) {
        dimensions.push((
            (base - since) / base * 100.0,
            format!(
                "CPU request {} -> {}",
                format_cpu_cores(base),
                format_cpu_cores(since)
            ),
        ));
    }
    if let (Some(base), Some(since)) = (
        positive(baseline.memory_request_bytes),
        not_negative(since_deploy.memory_request_bytes),
    ) {
        dimensions.push((
            (base - since) / base * 100.0,
            format!(
                "memory request {} -> {}",
                format_memory_bytes(base),
                format_memory_bytes(since)
            ),
        ));
    }
    let reduction_percent = match dimensions.as_slice() {
        [] => {
            return CostReductionAssessment {
                basis: CostReductionBasis::None,
                reduction_percent: 0.0,
                required_reduction_percent,
                is_achieved: false,
                is_unchanged_or_higher: true,
                detail: "no comparable cost or resource request figures were recorded".to_string(),
            };
        }
        // A request left as it was (moved 1% or less) is not what the change was judged on.
        [(first, _), (second, _)] => match (first.abs() > 1.0, second.abs() > 1.0) {
            (true, false) => *first,
            (false, true) => *second,
            _ => (first + second) / 2.0,
        },
        [(only, _), ..] => *only,
    };
    let labels: Vec<&str> = dimensions.iter().map(|(_, label)| label.as_str()).collect();
    let direction = if reduction_percent >= 0.0 {
        format!("{} lower", format_percent(reduction_percent))
    } else {
        format!("{} higher", format_percent(reduction_percent.abs()))
    };
    CostReductionAssessment {
        basis: CostReductionBasis::Allocation,
        reduction_percent,
        required_reduction_percent,
        is_achieved: reduction_percent >= required_reduction_percent,
        is_unchanged_or_higher: reduction_percent <= 0.0,
        detail: format!(
            "resource requests changed ({}; {direction})",
            labels.join(", ")
        ),
    }
}

/// The three reliability guardrails after the deploy (`evaluateReliabilityGuardrails`): an
/// OOMKill where there were none, or more of them; a CPU throttling spike; a slower p99.
/// Telemetry that is missing or thin never fails one.
pub fn evaluate_reliability_guardrails(
    baseline: &CostOptimizationMeasure,
    since_deploy: &CostOptimizationMeasure,
    baseline_window_days: Option<f64>,
    watched_ms: Option<i64>,
) -> ReliabilityGuardrailAssessment {
    let thresholds = COST_OPTIMIZATION_FIX_THRESHOLDS;
    let mut assessment = ReliabilityGuardrailAssessment::default();
    let base_oom = if baseline.oom_kill_count.is_finite() {
        baseline.oom_kill_count.max(0.0)
    } else {
        0.0
    };
    let since_oom = if since_deploy.oom_kill_count.is_finite() {
        since_deploy.oom_kill_count.max(0.0)
    } else {
        0.0
    };
    if since_oom > 0.0 {
        if base_oom == 0.0 {
            assessment.oom_kill_regressed = true;
            assessment.reasons.push(format!(
                "{} OOMKill{} observed after deploy (against 0 before merge)",
                format_count(since_oom),
                if since_oom == 1.0 { "" } else { "s" }
            ));
        } else {
            let base_days = baseline_window_days
                .unwrap_or(thresholds.baseline_days as f64)
                .max(1.0);
            let watched = watched_ms.unwrap_or(thresholds.min_watch_hours * HOUR_IN_MS) as f64;
            let watched_days = (watched / (24 * HOUR_IN_MS) as f64).max(1.0 / 24.0);
            let base_per_day = base_oom / base_days;
            let since_per_day = since_oom / watched_days;
            if since_oom > base_oom
                || since_per_day >= base_per_day * thresholds.oom_kill_rate_increase_ratio
            {
                assessment.oom_kill_regressed = true;
                assessment.reasons.push(format!(
                    "OOMKills spiked after deploy ({} observed vs {} in the {}-day baseline)",
                    format_count(since_oom),
                    format_count(base_oom),
                    number_to_string(base_days)
                ));
            }
        }
    }
    let has_enough_throttle_samples = since_deploy
        .cpu_throttling_samples
        .is_none_or(|samples| samples >= thresholds.min_cpu_throttling_samples);
    if let Some(since_throttle) = since_deploy
        .cpu_throttling_percent
        .filter(|throttle| throttle.is_finite() && has_enough_throttle_samples)
    {
        let safe_since = since_throttle.max(0.0);
        match baseline
            .cpu_throttling_percent
            .filter(|throttle| throttle.is_finite())
        {
            Some(base_throttle) => {
                let safe_base = base_throttle.max(0.0);
                let ratio_met =
                    safe_base == 0.0 || safe_since >= safe_base * thresholds.cpu_throttling_ratio;
                if safe_since >= thresholds.min_cpu_throttling_percent_after
                    && safe_since - safe_base >= thresholds.cpu_throttling_min_increase_points
                    && ratio_met
                {
                    assessment.cpu_throttling_regressed = true;
                    assessment.reasons.push(format!(
                        "CPU throttling spiked from {} to {}",
                        format_percent(safe_base),
                        format_percent(safe_since)
                    ));
                }
            }
            None => {
                if safe_since >= thresholds.severe_cpu_throttling_percent_without_baseline {
                    assessment.cpu_throttling_regressed = true;
                    assessment.reasons.push(format!(
                        "CPU throttling reached {} after deploy",
                        format_percent(safe_since)
                    ));
                }
            }
        }
    }
    let has_enough_latency_spans = baseline
        .latency_span_count
        .is_none_or(|spans| spans >= thresholds.min_latency_spans)
        && since_deploy
            .latency_span_count
            .is_none_or(|spans| spans >= thresholds.min_latency_spans);
    if let (Some(base_p99), Some(since_p99), true) = (
        positive(baseline.p99_latency_ms),
        since_deploy.p99_latency_ms.filter(|p99| p99.is_finite()),
        has_enough_latency_spans,
    ) {
        let ratio = since_p99 / base_p99;
        if ratio >= thresholds.p99_latency_ratio
            && since_p99 - base_p99 >= thresholds.p99_latency_min_increase_ms
        {
            assessment.p99_latency_regressed = true;
            assessment.reasons.push(format!(
                "p99 latency regressed from {} to {} (+{}%)",
                format_duration_ms(base_p99),
                format_duration_ms(since_p99),
                number_to_string(js_round((ratio - 1.0) * 100.0))
            ));
        }
    }
    assessment.has_regression = !assessment.reasons.is_empty();
    assessment
}

fn verdict(status: FixProductionStatus, summary: String) -> FixProductionVerdict {
    fit_verdict(FixProductionVerdict::new(status, &summary))
}

/// A baseline too thin to compare with: Unverifiable at once, before any deploy
/// (`decideCostOptimizationBaseline`).
pub fn decide_cost_optimization_baseline(
    kind: CostOptimizationBaselineKind,
    baseline: &CostOptimizationMeasure,
    target_label: &str,
) -> Option<FixProductionVerdict> {
    let min_samples = min_cost_samples_for_kind(kind);
    let has_baseline_value = positive(baseline.monthly_cost_usd).is_some()
        || positive(baseline.cpu_request_cores).is_some()
        || positive(baseline.memory_request_bytes).is_some();
    if baseline.cost_sample_count >= min_samples && has_baseline_value {
        return None;
    }
    let days = COST_OPTIMIZATION_FIX_THRESHOLDS.baseline_days;
    if baseline.cost_sample_count < min_samples {
        return Some(verdict(
            FixProductionStatus::Unverifiable,
            format!(
                "{} recorded {} cost allocation sample{} in the {days} days before the fix merged: too few to establish a cost baseline.",
                capitalize(target_label),
                format_count(baseline.cost_sample_count),
                if baseline.cost_sample_count == 1.0 { "" } else { "s" }
            ),
        ));
    }
    Some(verdict(
        FixProductionStatus::Unverifiable,
        format!(
            "{} had no positive baseline cost or resource request figures in the {days} days before the fix merged, so realized savings cannot be verified.",
            capitalize(target_label)
        ),
    ))
}

/// What a deployed right-sizing fix's verdict is decided on.
#[derive(Debug, Clone, Copy)]
pub struct CostOptimizationVerdictInput<'a> {
    pub kind: CostOptimizationBaselineKind,
    pub deployed_at: DateTime<Utc>,
    pub now: DateTime<Utc>,
    pub baseline: &'a CostOptimizationMeasure,
    /// None until the deployed fix has run a day, unless an OOMKill came first.
    pub since_deploy: Option<&'a CostOptimizationMeasure>,
    pub expected_savings_percent: f64,
    pub deploy_label: &'a str,
    pub target_label: &'a str,
}

/// A deployed right-sizing fix, measured (`decideCostOptimizationVerdict`): an OOMKill regresses
/// it at once; else it is watched for a day, then a guardrail regresses it, savings achieved
/// verify it, cost unchanged or higher regresses it, and too little either way is watched until
/// the week is over and then Unverifiable.
pub fn decide_cost_optimization_verdict(
    input: &CostOptimizationVerdictInput<'_>,
) -> FixProductionVerdict {
    let thresholds = COST_OPTIMIZATION_FIX_THRESHOLDS;
    let watched = watched_milliseconds(
        input.deployed_at,
        input.now,
        thresholds.rollout_grace_minutes,
    );
    let is_over = watched >= thresholds.max_watch_days * 24 * HOUR_IN_MS;
    let target = input.target_label;
    let watching = |reason: &str| {
        let baseline = match positive(input.baseline.monthly_cost_usd) {
            Some(cost) => format!(
                "Baseline spend for {target} was {}",
                format_usd_monthly(cost)
            ),
            None => format!("Watching {target} against its pre-merge resource baseline"),
        };
        verdict(
            FixProductionStatus::Watching,
            format!(
                "{} shipped the right-sizing change. {baseline}; {reason}",
                capitalize(input.deploy_label)
            ),
        )
    };
    let a_day = "savings and OOM/throttling/latency guardrails are checked once the change has run for a day.";
    let Some(since) = input.since_deploy else {
        return watching(a_day);
    };
    let guardrails = evaluate_reliability_guardrails(
        input.baseline,
        since,
        Some(thresholds.baseline_days as f64),
        Some(watched),
    );
    let regressed = |guardrails: &ReliabilityGuardrailAssessment| {
        let reduction =
            compute_cost_reduction(input.baseline, since, input.expected_savings_percent);
        let cost_note = if reduction.basis == CostReductionBasis::None {
            String::new()
        } else {
            format!(" ({}.)", capitalize(&reduction.detail))
        };
        verdict(
            FixProductionStatus::Regressed,
            format!(
                "Reliability guardrail regressed for {target} after {} shipped the right-sizing change: {}.{cost_note}",
                input.deploy_label,
                guardrails.reasons.join("; ")
            ),
        )
    };
    // An OOMKill is a reliability failure at once: never a day's wait.
    if guardrails.oom_kill_regressed {
        return regressed(&guardrails);
    }
    if watched < thresholds.min_watch_hours * HOUR_IN_MS {
        return watching(a_day);
    }
    if guardrails.has_regression {
        return regressed(&guardrails);
    }
    let since_words = format!(
        "in the {} since {} shipped the right-sizing change",
        describe_duration(watched),
        input.deploy_label
    );
    if since.cost_sample_count < min_cost_samples_for_kind(input.kind) {
        if is_over {
            return verdict(
                FixProductionStatus::Unverifiable,
                format!(
                    "{} recorded {} cost allocation sample{} {since_words}: too few to verify realized savings.",
                    capitalize(target),
                    format_count(since.cost_sample_count),
                    if since.cost_sample_count == 1.0 { "" } else { "s" }
                ),
            );
        }
        return watching(
            "there are not enough post-deploy cost allocation samples yet to compare.",
        );
    }
    let reduction = compute_cost_reduction(input.baseline, since, input.expected_savings_percent);
    if reduction.basis == CostReductionBasis::None {
        if is_over {
            return verdict(
                FixProductionStatus::Unverifiable,
                format!(
                    "No comparable cost or request allocation data was recorded for {target} in the {} since {} shipped the change.",
                    describe_duration(watched),
                    input.deploy_label
                ),
            );
        }
        return watching("waiting for comparable post-deploy cost or allocation readings.");
    }
    if reduction.is_achieved {
        return verdict(
            FixProductionStatus::Verified,
            format!(
                "Verified savings for {target}: {} {since_words}, with zero OOMKills and no CPU throttling or p99 latency regression.",
                reduction.detail
            ),
        );
    }
    if reduction.is_unchanged_or_higher {
        let expected = if input.expected_savings_percent > 0.0 {
            format!(
                " (expected ~{} reduction)",
                format_percent(input.expected_savings_percent)
            )
        } else {
            String::new()
        };
        return verdict(
            FixProductionStatus::Regressed,
            format!(
                "Cost savings were not realized for {target}: {} {since_words}{expected}; the change may not have applied or drifted back.",
                reduction.detail
            ),
        );
    }
    if is_over {
        return verdict(
            FixProductionStatus::Unverifiable,
            format!(
                "{} showed only a {} reduction ({}) {since_words}, below the {} threshold needed to confirm realized savings.",
                capitalize(target),
                format_percent(reduction.reduction_percent),
                reduction.detail,
                format_percent(reduction.required_reduction_percent)
            ),
        );
    }
    watching(&format!(
        "{}, below the {} reduction threshold so far.",
        reduction.detail,
        format_percent(reduction.required_reduction_percent)
    ))
}

#[cfg(test)]
mod tests;
