//! Whether the services and SLOs of an incident or alert with no monitor recovered after its
//! fix, judged against how they were before it (the pure half of Node's
//! `TelemetryRemediationVerifier`).
//!
//! It never says a service recovered that it cannot tell it of: one that was not degraded
//! before the fix, one that sends too little since, an SLO not evaluated since. A fix that
//! trades one trouble for another - fast answers that are all errors - did not help.

use chrono::{DateTime, Utc};
use ou_model_hooks::js;

use super::telemetry_baseline::{time, ServiceSnapshot, SloSnapshot, SloStatus};

/// How long before the fix a service's spans and exceptions are read.
pub const PRE_WINDOW_MINUTES: i64 = 15;
/// How far back an SLO's history is read for how it was before the fix.
pub const SLO_HISTORY_LOOKBACK_MINUTES: i64 = 30;
/// How long after the fix before few exceptions say anything.
const MIN_POST_WINDOW_MINUTES: f64 = 2.0;
/// The fewest spans a share of errors, or a latency, says anything of.
const MIN_SPAN_COUNT: u64 = 20;
/// The least share of errors that is trouble.
const MIN_DEGRADED_ERROR_RATE: f64 = 0.02;
/// The fewest errors that are.
const MIN_DEGRADED_ERROR_SPAN_COUNT: u64 = 2;
/// How far the share of errors has to fall.
const MIN_ERROR_RATE_RELATIVE_DROP: f64 = 0.5;
/// The most it may still be.
const MAX_RECOVERED_ERROR_RATE: f64 = 0.02;
/// The fewest exceptions that are trouble.
const MIN_DEGRADED_EXCEPTION_COUNT: u64 = 3;
/// How far their rate has to fall.
const MIN_EXCEPTION_RATE_RELATIVE_DROP: f64 = 0.5;
/// The least rate, a minute, of exceptions a fix brought.
const MIN_REGRESSION_EXCEPTION_RATE_PER_MINUTE: f64 = 1.0;
/// The least 99th percentile that is slow, in milliseconds.
const MIN_DEGRADED_P99_MS: f64 = 500.0;
/// How far it has to fall.
const MIN_P99_RELATIVE_DROP: f64 = 0.3;
/// The burn rate an SLO with no rule of its own is in trouble at.
const DEFAULT_SLO_BURN_RATE_THRESHOLD: f64 = 1.0;
/// The most a healthy SLO burns: exactly its budget over its window.
const MAX_HEALTHY_SLO_BURN_RATE: f64 = 1.0;
/// How far a burn rate has to fall when its rule fires only far above that.
const MIN_SLO_BURN_RATE_RELATIVE_DROP: f64 = 0.5;

/// What the readings say of the fix.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecoveryVerdict {
    /// What was degraded recovered.
    Recovered,
    /// It did not, or something else got worse.
    StillDegraded,
    /// They cannot tell.
    InsufficientSignal,
}

/// What a verdict was read from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecoverySignal {
    /// The services' spans and exceptions.
    ServiceTelemetry,
    /// The SLOs.
    ServiceLevelObjective,
}

/// Whether the service recovered, in words (`TelemetryVerificationEvaluation`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecoveryEvaluation {
    /// What the readings say.
    pub verdict: RecoveryVerdict,
    /// What they were read from.
    pub signal: Option<RecoverySignal>,
    /// Whether waiting may tell more.
    pub can_wait: bool,
    /// Why, in a sentence.
    pub summary: String,
}

impl RecoveryEvaluation {
    fn of(verdict: RecoveryVerdict, signal: RecoverySignal, summary: impl Into<String>) -> Self {
        Self {
            verdict,
            signal: Some(signal),
            can_wait: false,
            summary: summary.into(),
        }
    }

    fn waiting(signal: RecoverySignal, summary: String) -> Self {
        Self {
            can_wait: true,
            ..Self::of(RecoveryVerdict::InsufficientSignal, signal, summary)
        }
    }

    fn is(&self, verdict: RecoveryVerdict) -> bool {
        self.verdict == verdict
    }

    fn is_waiting(&self) -> bool {
        self.is(RecoveryVerdict::InsufficientSignal) && self.can_wait
    }
}

/// `value` with one decimal, as JavaScript's `toFixed(1)` writes it: a tie goes up.
fn one_decimal(value: f64) -> String {
    let value = value.max(0.0);
    // Of the ties a number can be, only this one is written down by rounding to even.
    let value = if value.fract() == 0.25 {
        value + 0.01
    } else {
        value
    };
    format!("{value:.1}")
}

fn percent(share: f64) -> String {
    format!("{}%", one_decimal(share.max(0.0) * 100.0))
}

fn a_minute(rate: f64) -> String {
    format!("{}/min", one_decimal(rate))
}

fn milliseconds(value: f64) -> String {
    format!("{}ms", js::round(value.max(0.0)))
}

fn burn(rate: f64) -> String {
    format!("{}x", one_decimal(rate))
}

/// What is said of a list of services or SLOs, sorted by what it says.
#[derive(Debug, Default)]
struct Said {
    recovered: Vec<String>,
    still_degraded: Vec<String>,
    waiting: Vec<String>,
}

/// Whether the services recovered, each as it was before the fix (`baseline`) against how it
/// was after (`current`) (`evaluateServiceTelemetryRecovery`).
pub fn evaluate_services(
    baseline: &[ServiceSnapshot],
    current: &[ServiceSnapshot],
) -> RecoveryEvaluation {
    const SIGNAL: RecoverySignal = RecoverySignal::ServiceTelemetry;
    if baseline.is_empty() {
        return RecoveryEvaluation::of(
            RecoveryVerdict::InsufficientSignal,
            SIGNAL,
            "No linked services with telemetry baseline.",
        );
    }
    let mut said = Said::default();
    let mut regressions = Vec::new();
    let mut degraded = 0_usize;
    for before in baseline {
        let after = current
            .iter()
            .find(|service| service.service_id.eq_ignore_ascii_case(&before.service_id));
        if let Some(after) = after {
            regressions.extend(regressions_of(before, after));
        }
        if judge_service(before, after, &mut said) {
            degraded += 1;
        }
    }
    if !said.still_degraded.is_empty() || !regressions.is_empty() {
        said.still_degraded.append(&mut regressions);
        return RecoveryEvaluation::of(
            RecoveryVerdict::StillDegraded,
            SIGNAL,
            format!(
                "Service telemetry has not recovered: {}.",
                said.still_degraded.join("; ")
            ),
        );
    }
    if degraded == 0 {
        return RecoveryEvaluation::of(
            RecoveryVerdict::InsufficientSignal,
            SIGNAL,
            "Linked service telemetry showed no degraded baseline signal to verify recovery against.",
        );
    }
    if !said.waiting.is_empty() {
        return RecoveryEvaluation::waiting(
            SIGNAL,
            format!(
                "Insufficient post-remediation telemetry volume: {}.",
                said.waiting.join("; ")
            ),
        );
    }
    RecoveryEvaluation::of(
        RecoveryVerdict::Recovered,
        SIGNAL,
        format!(
            "Service telemetry recovered: {}.",
            said.recovered.join("; ")
        ),
    )
}

/// What a sentence calls a service: 'service "checkout"'.
fn service_label(service: &ServiceSnapshot) -> String {
    match &service.service_name {
        Some(name) => format!("service \"{name}\""),
        None => format!("service {}", service.service_id),
    }
}

/// Whether a service's share of errors was trouble.
fn errors_are_trouble(service: &ServiceSnapshot) -> bool {
    service.span_count >= MIN_SPAN_COUNT
        && service.error_rate >= MIN_DEGRADED_ERROR_RATE
        && service.error_span_count >= MIN_DEGRADED_ERROR_SPAN_COUNT
}

/// What got worse after the fix that was well before it.
fn regressions_of(before: &ServiceSnapshot, after: &ServiceSnapshot) -> Vec<String> {
    let minutes = after.minutes();
    if minutes <= 0.0 {
        return Vec::new();
    }
    let label = service_label(before);
    let mut worse = Vec::new();
    if !errors_are_trouble(before)
        && errors_are_trouble(after)
        && after.error_rate > (before.error_rate * 1.5).max(MIN_DEGRADED_ERROR_RATE)
    {
        worse.push(format!(
            "{label} span error rate rose to {} (baseline {})",
            percent(after.error_rate),
            percent(before.error_rate)
        ));
    }
    let rate = after.exception_rate_per_minute;
    let was = before.exception_rate_per_minute;
    if !exceptions_are_trouble(before)
        && minutes >= MIN_POST_WINDOW_MINUTES
        && after.exception_count >= MIN_DEGRADED_EXCEPTION_COUNT
        && rate > (was * 2.0).max(MIN_REGRESSION_EXCEPTION_RATE_PER_MINUTE)
    {
        worse.push(format!(
            "{label} exception rate rose to {} (baseline {})",
            a_minute(rate),
            a_minute(was)
        ));
    }
    worse
}

fn exceptions_are_trouble(service: &ServiceSnapshot) -> bool {
    service.exception_count >= MIN_DEGRADED_EXCEPTION_COUNT
        && service.exception_rate_per_minute > 0.0
}

/// Judges one service: whether it was degraded before the fix at all.
fn judge_service(
    before: &ServiceSnapshot,
    after: Option<&ServiceSnapshot>,
    said: &mut Said,
) -> bool {
    let label = service_label(before);
    let had_errors = errors_are_trouble(before);
    let had_exceptions = exceptions_are_trouble(before);
    let was_slow =
        before.span_count >= MIN_SPAN_COUNT && before.p99_duration_ms >= MIN_DEGRADED_P99_MS;
    if !had_errors && !had_exceptions && !was_slow {
        return false;
    }
    let Some((after, minutes)) = after
        .map(|after| (after, after.minutes()))
        .filter(|(_, minutes)| *minutes > 0.0)
    else {
        said.waiting.push(format!(
            "{label} has no post-remediation telemetry window yet"
        ));
        return true;
    };
    let too_few_spans = format!(
        "{label} has only {} post-remediation span(s) (need {MIN_SPAN_COUNT})",
        after.span_count
    );
    let mut recovered = Vec::new();
    let mut still_degraded = Vec::new();
    let mut waiting = Vec::new();
    if had_errors {
        let (was, is) = (before.error_rate, after.error_rate);
        if after.span_count < MIN_SPAN_COUNT {
            waiting.push(too_few_spans.clone());
        } else if is <= was * (1.0 - MIN_ERROR_RATE_RELATIVE_DROP) && is <= MAX_RECOVERED_ERROR_RATE
        {
            recovered.push(format!(
                "span error rate dropped from {} to {}",
                percent(was),
                percent(is)
            ));
        } else {
            still_degraded.push(format!(
                "{label} span error rate remains {} (baseline {})",
                percent(is),
                percent(was)
            ));
        }
    }
    if had_exceptions {
        let (was, is) = (
            before.exception_rate_per_minute,
            after.exception_rate_per_minute,
        );
        let recovers_at = was * (1.0 - MIN_EXCEPTION_RATE_RELATIVE_DROP);
        let remains = format!(
            "{label} exception rate remains {} (baseline {})",
            a_minute(is),
            a_minute(was)
        );
        let is_surely_as_bad = minutes >= MIN_POST_WINDOW_MINUTES
            || (after.exception_count >= MIN_DEGRADED_EXCEPTION_COUNT && is >= was);
        if is > recovers_at && is_surely_as_bad {
            still_degraded.push(remains);
        } else if minutes < MIN_POST_WINDOW_MINUTES {
            waiting.push(format!(
                "{label} post-remediation window is under {MIN_POST_WINDOW_MINUTES} minute(s)"
            ));
        } else if before.span_count >= MIN_SPAN_COUNT && after.span_count < MIN_SPAN_COUNT {
            // Quiet because nothing reaches it any more.
            waiting.push(too_few_spans.clone());
        } else {
            recovered.push(format!(
                "exception rate dropped from {} to {}",
                a_minute(was),
                a_minute(is)
            ));
        }
    }
    if was_slow {
        let (was, is) = (before.p99_duration_ms, after.p99_duration_ms);
        let is_all_there_was = !had_errors && !had_exceptions;
        if is_all_there_was && after.span_count < MIN_SPAN_COUNT {
            waiting.push(too_few_spans);
        } else if is_all_there_was && is <= was * (1.0 - MIN_P99_RELATIVE_DROP) {
            recovered.push(format!(
                "p99 latency dropped from {} to {}",
                milliseconds(was),
                milliseconds(is)
            ));
        } else if is_all_there_was {
            still_degraded.push(format!(
                "{label} p99 latency remains {} (baseline {})",
                milliseconds(is),
                milliseconds(was)
            ));
        } else if after.span_count >= MIN_SPAN_COUNT && is > was * 1.5 && is >= MIN_DEGRADED_P99_MS
        {
            still_degraded.push(format!(
                "{label} p99 latency worsened to {} (baseline {})",
                milliseconds(is),
                milliseconds(was)
            ));
        }
    }
    if still_degraded.is_empty() && waiting.is_empty() && !recovered.is_empty() {
        said.recovered
            .push(format!("{label} ({})", recovered.join(", ")));
    }
    said.still_degraded.append(&mut still_degraded);
    said.waiting.append(&mut waiting);
    true
}

/// What is wrong with an SLO at a time.
#[derive(Debug, Clone, Copy, Default)]
struct SloTrouble {
    burns: bool,
    status: bool,
    rule_fires: bool,
}

impl SloTrouble {
    fn of(slo: &SloSnapshot, threshold: f64) -> Self {
        if slo.slo_status.is_some_and(SloStatus::is_unmeasured) {
            return Self::default();
        }
        Self {
            burns: slo
                .current_burn_rate
                .is_some_and(|rate| rate > 0.0 && rate >= threshold),
            status: matches!(
                slo.slo_status,
                Some(SloStatus::AtRisk | SloStatus::BudgetExhausted)
            ),
            rule_fires: slo.has_firing_burn_rate_rule == Some(true),
        }
    }

    fn any(self) -> bool {
        self.burns || self.status || self.rule_fires
    }
}

/// Whether the SLOs recovered, each as it was before the fix (`baseline`) against how it stands
/// now (`current`), the fix done at `done_at` (`evaluateSloRecovery`).
///
/// An SLO is judged only once it was evaluated after the fix. A burn that stopped is recovery,
/// though the budget it spent stays spent for weeks.
pub fn evaluate_slos(
    baseline: &[SloSnapshot],
    current: &[SloSnapshot],
    done_at: DateTime<Utc>,
) -> RecoveryEvaluation {
    const SIGNAL: RecoverySignal = RecoverySignal::ServiceLevelObjective;
    if baseline.is_empty() {
        return RecoveryEvaluation::of(
            RecoveryVerdict::InsufficientSignal,
            SIGNAL,
            "No linked SLO baseline was found.",
        );
    }
    let mut said = Said::default();
    let mut degraded = 0_usize;
    for before in baseline {
        let after = current
            .iter()
            .find(|slo| slo.slo_id.eq_ignore_ascii_case(&before.slo_id));
        if judge_slo(before, after, done_at, &mut said) {
            degraded += 1;
        }
    }
    if !said.still_degraded.is_empty() {
        return RecoveryEvaluation::of(
            RecoveryVerdict::StillDegraded,
            SIGNAL,
            format!("SLO recovery not met: {}.", said.still_degraded.join("; ")),
        );
    }
    if degraded == 0 {
        return RecoveryEvaluation::of(
            RecoveryVerdict::InsufficientSignal,
            SIGNAL,
            "Linked SLOs showed no active burn-rate or budget degradation to verify recovery against.",
        );
    }
    if !said.waiting.is_empty() {
        return RecoveryEvaluation::waiting(
            SIGNAL,
            format!(
                "Waiting for fresh SLO evaluation: {}.",
                said.waiting.join("; ")
            ),
        );
    }
    RecoveryEvaluation::of(
        RecoveryVerdict::Recovered,
        SIGNAL,
        format!("SLO recovered: {}.", said.recovered.join("; ")),
    )
}

/// Judges one SLO: whether it was in trouble before the fix.
fn judge_slo(
    before: &SloSnapshot,
    after: Option<&SloSnapshot>,
    done_at: DateTime<Utc>,
    said: &mut Said,
) -> bool {
    let named = after.unwrap_or(before);
    let label = match &named.slo_name {
        Some(name) => format!("SLO \"{name}\""),
        None => format!("SLO {}", named.slo_id),
    };
    let threshold = [
        before.burn_rate_threshold,
        after.and_then(|slo| slo.burn_rate_threshold),
    ]
    .into_iter()
    .flatten()
    .find(|threshold| *threshold > 0.0)
    .unwrap_or(DEFAULT_SLO_BURN_RATE_THRESHOLD);
    let was = SloTrouble::of(before, threshold);
    let Some(after) = after else {
        if was.any() {
            said.waiting
                .push(format!("{label} is not currently readable"));
        }
        return was.any();
    };
    if after.slo_status.is_some_and(SloStatus::is_unmeasured) {
        return false;
    }
    let is = SloTrouble::of(after, threshold);
    let rule_resolved = after.rule_resolved_after_remediation == Some(true);
    let rate = after.current_burn_rate.filter(|rate| rate.is_finite());
    let status = after.slo_status.map_or("degraded", SloStatus::as_str);
    if !was.any() && !rule_resolved {
        // Nothing says how it was before; in trouble now is trouble all the same.
        if is.any() {
            let detail = match rate {
                Some(rate) => {
                    format!("burn rate {} (threshold {})", burn(rate), burn(threshold))
                }
                None => format!("status {status}"),
            };
            said.still_degraded
                .push(format!("{label} remains degraded ({detail})"));
        }
        return false;
    }
    let is_evaluated_since = after
        .last_evaluated_at
        .as_deref()
        .and_then(time)
        .is_some_and(|at| at > done_at);
    if !is_evaluated_since {
        said.waiting.push(format!(
            "{label} has not been re-evaluated since remediation completed"
        ));
        return true;
    }
    if is.rule_fires {
        let detail = rate.map_or_else(String::new, |rate| format!(" (burn rate {})", burn(rate)));
        said.still_degraded
            .push(format!("{label} still has a firing burn-rate rule{detail}"));
        return true;
    }
    if was.burns || was.rule_fires || rule_resolved {
        let Some(rate) = rate else {
            said.waiting
                .push(format!("{label} has no current burn-rate measurement"));
            return true;
        };
        let fell = before.current_burn_rate.is_some_and(|before| {
            before > 0.0 && rate <= before * (1.0 - MIN_SLO_BURN_RATE_RELATIVE_DROP)
        });
        if rate < threshold && (rate <= MAX_HEALTHY_SLO_BURN_RATE || fell || rule_resolved) {
            let from = before
                .current_burn_rate
                .map_or_else(String::new, |before| format!(" from {}", burn(before)));
            said.recovered.push(format!(
                "{label} burn rate dropped{from} to {} (threshold {})",
                burn(rate),
                burn(threshold)
            ));
        } else {
            said.still_degraded.push(format!(
                "{label} burn rate remains {} (threshold {})",
                burn(rate),
                burn(threshold)
            ));
        }
        return true;
    }
    // Only its status was in trouble: its budget ran low with no burn to see.
    if after.slo_status == Some(SloStatus::Healthy) && rate.is_none_or(|rate| rate < threshold) {
        said.recovered.push(format!("{label} returned to Healthy"));
    } else {
        said.still_degraded
            .push(format!("{label} remains {status}"));
    }
    true
}

/// What the SLOs and the services say together (`combineVerificationEvaluations`): anything
/// still degraded wins; anything still to be waited for holds off a recovery the other shows.
pub fn combine(
    slos: Option<RecoveryEvaluation>,
    services: Option<RecoveryEvaluation>,
) -> Option<RecoveryEvaluation> {
    let (slos, services) = match (slos, services) {
        (Some(slos), Some(services)) => (slos, services),
        (one, other) => return one.or(other),
    };
    let together = |holds: &dyn Fn(&RecoveryEvaluation) -> bool| -> Option<RecoveryEvaluation> {
        match (holds(&slos), holds(&services)) {
            (true, true) => Some(RecoveryEvaluation {
                summary: format!("{} {}", slos.summary, services.summary),
                ..slos.clone()
            }),
            (true, false) => Some(slos.clone()),
            (false, true) => Some(services.clone()),
            (false, false) => None,
        }
    };
    together(&|evaluation| evaluation.is(RecoveryVerdict::StillDegraded))
        .or_else(|| together(&RecoveryEvaluation::is_waiting))
        .or_else(|| together(&|evaluation| evaluation.is(RecoveryVerdict::Recovered)))
        .or_else(|| {
            Some(RecoveryEvaluation {
                summary: format!("{} {}", slos.summary, services.summary),
                ..slos.clone()
            })
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SERVICE: &str = "c8b1c0de-0000-4000-8000-000000000001";
    const SLO: &str = "c8b1c0de-0000-4000-8000-000000000002";

    /// A quiet service over `minutes`.
    fn service(minutes: i64) -> ServiceSnapshot {
        ServiceSnapshot {
            service_id: SERVICE.to_string(),
            service_name: Some("checkout".to_string()),
            window_start: "2026-12-17T08:00:00.000Z".to_string(),
            window_end: format!("2026-12-17T08:{minutes:02}:00.000Z"),
            span_count: 100,
            error_span_count: 0,
            error_rate: 0.0,
            p99_duration_ms: 40.0,
            exception_count: 0,
            exception_rate_per_minute: 0.0,
        }
    }

    fn failing() -> ServiceSnapshot {
        ServiceSnapshot {
            error_span_count: 25,
            error_rate: 0.25,
            ..service(15)
        }
    }

    fn said(before: ServiceSnapshot, after: Option<ServiceSnapshot>) -> (RecoveryVerdict, String) {
        let after: Vec<ServiceSnapshot> = after.into_iter().collect();
        let evaluation = evaluate_services(&[before], &after);
        (evaluation.verdict, evaluation.summary)
    }

    #[test]
    fn a_tie_is_rounded_up_as_javascript_does() {
        for (value, text) in [
            (0.25, "0.3"),
            (0.75, "0.8"),
            (1.25, "1.3"),
            (14.449, "14.4"),
        ] {
            assert_eq!(one_decimal(value), text);
        }
        assert_eq!(one_decimal(-3.0), "0.0");
    }

    #[test]
    fn a_service_whose_errors_stopped_recovered() {
        assert_eq!(
            said(failing(), Some(service(5))),
            (
                RecoveryVerdict::Recovered,
                "Service telemetry recovered: service \"checkout\" (span error rate dropped from 25.0% to 0.0%).".to_string()
            )
        );
    }

    #[test]
    fn a_service_still_failing_is_still_degraded() {
        let after = ServiceSnapshot {
            error_span_count: 9,
            error_rate: 0.09,
            ..service(5)
        };
        assert_eq!(
            said(failing(), Some(after)),
            (
                RecoveryVerdict::StillDegraded,
                "Service telemetry has not recovered: service \"checkout\" span error rate remains 9.0% (baseline 25.0%).".to_string()
            )
        );
    }

    #[test]
    fn a_service_that_went_silent_is_not_called_recovered() {
        let silent = ServiceSnapshot {
            span_count: 3,
            ..service(5)
        };
        let evaluation = evaluate_services(&[failing()], &[silent]);
        assert_eq!(evaluation.verdict, RecoveryVerdict::InsufficientSignal);
        assert!(evaluation.can_wait);
        assert_eq!(
            evaluation.summary,
            "Insufficient post-remediation telemetry volume: service \"checkout\" has only 3 post-remediation span(s) (need 20)."
        );
        // Nothing read since the fix is a wait too.
        assert!(evaluate_services(&[failing()], &[]).can_wait);
    }

    #[test]
    fn a_fix_that_trades_one_trouble_for_another_did_not_help() {
        let slow = ServiceSnapshot {
            p99_duration_ms: 2_000.0,
            ..service(15)
        };
        let fast_errors = ServiceSnapshot {
            error_span_count: 60,
            error_rate: 0.6,
            exception_count: 30,
            exception_rate_per_minute: 6.0,
            p99_duration_ms: 12.4,
            ..service(5)
        };
        assert_eq!(
            said(slow.clone(), Some(fast_errors)),
            (
                RecoveryVerdict::StillDegraded,
                "Service telemetry has not recovered: service \"checkout\" span error rate rose to 60.0% (baseline 0.0%); service \"checkout\" exception rate rose to 6.0/min (baseline 0.0/min).".to_string()
            )
        );
        assert_eq!(
            said(slow, Some(service(5))).1,
            "Service telemetry recovered: service \"checkout\" (p99 latency dropped from 2000ms to 40ms)."
        );
    }

    #[test]
    fn exceptions_are_given_two_minutes_to_stop() {
        let raising = ServiceSnapshot {
            exception_count: 45,
            exception_rate_per_minute: 3.0,
            ..service(15)
        };
        let after = |minutes: i64, count: u64, rate: f64| ServiceSnapshot {
            exception_count: count,
            exception_rate_per_minute: rate,
            ..service(minutes)
        };
        assert_eq!(
            said(raising.clone(), Some(after(1, 0, 0.0))),
            (
                RecoveryVerdict::InsufficientSignal,
                "Insufficient post-remediation telemetry volume: service \"checkout\" post-remediation window is under 2 minute(s).".to_string()
            )
        );
        // As many as before is as bad, however short the time.
        assert_eq!(
            said(raising.clone(), Some(after(1, 4, 4.0))).0,
            RecoveryVerdict::StillDegraded
        );
        assert_eq!(
            said(raising.clone(), Some(after(4, 4, 1.0))).1,
            "Service telemetry recovered: service \"checkout\" (exception rate dropped from 3.0/min to 1.0/min)."
        );
        // Quiet because nothing reaches the service any more.
        let silent = ServiceSnapshot {
            span_count: 0,
            ..after(4, 0, 0.0)
        };
        assert_eq!(
            said(raising, Some(silent)).0,
            RecoveryVerdict::InsufficientSignal
        );
    }

    #[test]
    fn a_service_that_was_well_says_nothing_of_the_fix() {
        let evaluation = evaluate_services(&[service(15)], &[service(5)]);
        assert_eq!(evaluation.verdict, RecoveryVerdict::InsufficientSignal);
        assert!(!evaluation.can_wait);
        assert_eq!(
            evaluate_services(&[], &[]).summary,
            "No linked services with telemetry baseline."
        );
    }

    fn slo(status: SloStatus, rate: f64, evaluated_at: &str) -> SloSnapshot {
        SloSnapshot {
            slo_name: Some("Checkout".to_string()),
            slo_status: Some(status),
            current_burn_rate: Some(rate),
            burn_rate_threshold: Some(6.0),
            has_firing_burn_rate_rule: Some(false),
            last_evaluated_at: Some(evaluated_at.to_string()),
            ..SloSnapshot::new(SLO, "2026-12-17T08:10:00.000Z")
        }
    }

    fn judged(before: SloSnapshot, after: Option<SloSnapshot>) -> RecoveryEvaluation {
        let after: Vec<SloSnapshot> = after.into_iter().collect();
        evaluate_slos(&[before], &after, DateTime::<Utc>::UNIX_EPOCH + SINCE_EPOCH)
    }

    /// 2026-12-17T08:05:00Z, when the fix was done.
    const SINCE_EPOCH: chrono::Duration = chrono::Duration::seconds(1_797_494_700);
    const BEFORE: &str = "2026-12-17T08:04:00.000Z";
    const SINCE: &str = "2026-12-17T08:09:00.000Z";

    #[test]
    fn a_burn_that_stopped_is_recovery_though_the_budget_stays_spent() {
        let evaluation = judged(
            slo(SloStatus::BudgetExhausted, 14.0, BEFORE),
            Some(slo(SloStatus::BudgetExhausted, 0.5, SINCE)),
        );
        assert_eq!(evaluation.verdict, RecoveryVerdict::Recovered);
        assert_eq!(
            evaluation.summary,
            "SLO recovered: SLO \"Checkout\" burn rate dropped from 14.0x to 0.5x (threshold 6.0x)."
        );
    }

    #[test]
    fn an_slo_is_judged_only_once_it_was_evaluated_after_the_fix() {
        let before = slo(SloStatus::AtRisk, 14.0, BEFORE);
        let stale = judged(before.clone(), Some(slo(SloStatus::Healthy, 0.1, BEFORE)));
        assert!(stale.can_wait);
        assert_eq!(
            stale.summary,
            "Waiting for fresh SLO evaluation: SLO \"Checkout\" has not been re-evaluated since remediation completed."
        );
        assert!(judged(before.clone(), None).can_wait);
        let burning = judged(before.clone(), Some(slo(SloStatus::AtRisk, 9.0, SINCE)));
        assert_eq!(
            burning.summary,
            "SLO recovery not met: SLO \"Checkout\" burn rate remains 9.0x (threshold 6.0x)."
        );
        let mut firing = slo(SloStatus::AtRisk, 2.0, SINCE);
        firing.has_firing_burn_rate_rule = Some(true);
        assert_eq!(
            judged(before, Some(firing)).summary,
            "SLO recovery not met: SLO \"Checkout\" still has a firing burn-rate rule (burn rate 2.0x)."
        );
    }

    #[test]
    fn an_slo_that_measures_nothing_says_nothing() {
        let evaluation = judged(
            slo(SloStatus::AtRisk, 14.0, BEFORE),
            Some(slo(SloStatus::Paused, 0.0, SINCE)),
        );
        assert_eq!(evaluation.verdict, RecoveryVerdict::InsufficientSignal);
        assert!(!evaluation.can_wait);
        // Only its status was in trouble, and it is well again.
        assert_eq!(
            judged(
                slo(SloStatus::AtRisk, 0.2, BEFORE),
                Some(slo(SloStatus::Healthy, 0.2, SINCE))
            )
            .summary,
            "SLO recovered: SLO \"Checkout\" returned to Healthy."
        );
        // Nothing known from before, and in trouble now.
        assert_eq!(
            judged(
                SloSnapshot::new(SLO, BEFORE),
                Some(slo(SloStatus::AtRisk, 9.0, SINCE))
            )
            .summary,
            "SLO recovery not met: SLO \"Checkout\" remains degraded (burn rate 9.0x (threshold 6.0x))."
        );
    }

    #[test]
    fn what_is_still_degraded_wins_and_what_is_awaited_holds_off_a_recovery() {
        let services = |verdict, can_wait| RecoveryEvaluation {
            verdict,
            signal: Some(RecoverySignal::ServiceTelemetry),
            can_wait,
            summary: "Services.".to_string(),
        };
        let slos = |verdict, can_wait| RecoveryEvaluation {
            verdict,
            signal: Some(RecoverySignal::ServiceLevelObjective),
            can_wait,
            summary: "SLOs.".to_string(),
        };
        use RecoveryVerdict::{InsufficientSignal, Recovered, StillDegraded};
        let both = |one: RecoveryEvaluation, other: RecoveryEvaluation| {
            combine(Some(one), Some(other))
                .map(|evaluation| (evaluation.verdict, evaluation.can_wait, evaluation.summary))
        };
        assert_eq!(
            both(slos(Recovered, false), services(StillDegraded, false)),
            Some((StillDegraded, false, "Services.".to_string()))
        );
        assert_eq!(
            both(slos(Recovered, false), services(InsufficientSignal, true)),
            Some((InsufficientSignal, true, "Services.".to_string()))
        );
        assert_eq!(
            both(slos(Recovered, false), services(InsufficientSignal, false)),
            Some((Recovered, false, "SLOs.".to_string()))
        );
        assert_eq!(
            both(slos(Recovered, false), services(Recovered, false)),
            Some((Recovered, false, "SLOs. Services.".to_string()))
        );
        assert_eq!(
            both(
                slos(InsufficientSignal, false),
                services(InsufficientSignal, false)
            ),
            Some((InsufficientSignal, false, "SLOs. Services.".to_string()))
        );
        assert_eq!(combine(None, None), None);

        // Cover p99-only drop, p99-only still degraded, and p99 worsened > 1.5x alongside errors!
        let slow_only_before = ServiceSnapshot {
            span_count: 50,
            error_rate: 0.0,
            p99_duration_ms: 4_000.0,
            ..service(15)
        };
        let slow_recovered_after = ServiceSnapshot {
            span_count: 50,
            error_rate: 0.0,
            p99_duration_ms: 1_000.0,
            ..service(5)
        };
        let eval_p99_ok = evaluate_services(
            std::slice::from_ref(&slow_only_before),
            &[slow_recovered_after],
        );
        assert_eq!(eval_p99_ok.verdict, RecoveryVerdict::Recovered);
        assert!(eval_p99_ok.summary.contains("p99 latency dropped"));

        let slow_stuck_after = ServiceSnapshot {
            span_count: 50,
            error_rate: 0.0,
            p99_duration_ms: 3_800.0,
            ..service(5)
        };
        let eval_p99_stuck = evaluate_services(&[slow_only_before], &[slow_stuck_after]);
        assert_eq!(eval_p99_stuck.verdict, RecoveryVerdict::StillDegraded);
        assert!(eval_p99_stuck.summary.contains("p99 latency remains"));

        let err_and_slow_before = ServiceSnapshot {
            span_count: 50,
            error_span_count: 12,
            error_rate: 0.24,
            exception_count: 10,
            exception_rate_per_minute: 2.0,
            p99_duration_ms: 2_500.0,
            ..service(15)
        };
        let err_fixed_p99_worse = ServiceSnapshot {
            span_count: 50,
            error_span_count: 0,
            error_rate: 0.0,
            exception_count: 0,
            exception_rate_per_minute: 0.0,
            p99_duration_ms: 5_000.0,
            ..service(5)
        };
        let eval_p99_worse = evaluate_services(&[err_and_slow_before], &[err_fixed_p99_worse]);
        assert_eq!(eval_p99_worse.verdict, RecoveryVerdict::StillDegraded);
        assert!(eval_p99_worse.summary.contains("p99 latency worsened"));
    }
}
