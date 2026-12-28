//! A filter that counts: how many checks of its window matched, what share of them did, or how
//! often they went from matching to not matching. It counts the checks of the probe that made
//! the one being judged, never another probe's (`CheckWindowCounts.ts`).

use super::checks::{
    CheckComparison, CheckCondition, CheckJudgement, CheckMatch, CheckQuery, CheckSummary,
    JudgedCheck,
};
use super::window_options::{
    check_on_of, describe_window, filter_label, filter_type_of, FilterWindow, NoDataPolicy,
    OverTimeType,
};
use super::{is_boolean_series, metric_name_for_filter, CRITERIA_FILTER_MATCH_METRIC_NAME};
use crate::criteria::{filter_type, js_number};
use crate::criteria_types::option_number;
use serde_json::{Map, Value};

/// A row of a filter's match history whose check matched.
pub(super) const MATCHED: CheckCondition = CheckCondition {
    comparison: CheckComparison::EqualTo,
    threshold: 1.0,
    units: 1.0,
};

/// Judges `filter` over the checks of its window, those of `disk_path` for a filter on disk
/// usage. `matched` is what a filter that keeps a history of its matches made of the check
/// being judged; the others count a series of the monitor.
pub(crate) async fn judge_counted_checks(
    check: &JudgedCheck<'_>,
    filter: &Map<String, Value>,
    window: FilterWindow,
    matched: Option<CheckMatch<'_>>,
    disk_path: Option<&str>,
) -> CheckJudgement {
    let label = filter_label(filter);
    let source = match matched {
        Some(_) => Some((CRITERIA_FILTER_MATCH_METRIC_NAME.to_string(), MATCHED)),
        None => metric_name_for_filter(filter).zip(series_condition(filter)),
    };
    let kind = window.kind.filter(|kind| kind.is_counted());
    let (Some(kind), Some((metric_name, condition))) = (kind, source) else {
        return CheckJudgement::not_met(format!(
            "{label} cannot be counted over a window of checks, so it was not judged."
        ));
    };

    let attributes = check.attributes_of(matched, disk_path);
    let query = CheckQuery {
        // A filter's own key names its step already.
        step_scope: matched.is_none().then_some(check.step_scope),
        ..check.query(&metric_name, window, &attributes)
    };
    let mut checks = match check.reader.summarize_checks(&query, &condition).await {
        Ok(checks) => checks,
        Err(error) => {
            check.warn_unread(&metric_name, &error);
            return CheckJudgement::unread(format!(
                "The checks of the last {} could not be read, so {label} was not counted over them.",
                describe_window(window.minutes)
            ));
        }
    };
    // The history has this check once it has been judged.
    if let Some(matched) = matched.filter(|_| !check.is_stored) {
        checks.add(check.checked_at, matched.matched);
    }
    let counted = CountedWindow {
        check,
        window,
        kind,
        label,
        comparison: CountComparison::of_filter(filter),
    };
    counted.judge(&checks)
}

/// What a row of a monitor's series has to be for its check to match (`getSeriesCondition`).
pub(super) fn series_condition(filter: &Map<String, Value>) -> Option<CheckCondition> {
    let filter_type = filter_type_of(filter);
    let (comparison, threshold) = if is_boolean_series(check_on_of(filter)) {
        match filter_type {
            filter_type::TRUE => (CheckComparison::EqualTo, 1.0),
            filter_type::FALSE => (CheckComparison::NotEqualTo, 1.0),
            _ => return None,
        }
    } else {
        // A blank value is no number, though JavaScript reads one as 0.
        let value = filter.get("value").filter(
            |value| !matches!(value, Value::String(text) if ou_config::js::trim(text).is_empty()),
        );
        (
            CheckComparison::of_filter_type(filter_type)?,
            option_number(value)?,
        )
    };
    Some(CheckCondition {
        comparison,
        threshold,
        units: 1.0,
    })
}

/// How many checks, or what share, or how many changes a filter needs (`getCountComparison`).
#[derive(Debug, Clone, Copy)]
struct CountComparison {
    comparison: CheckComparison,
    value: f64,
}

impl CountComparison {
    fn of_filter(filter: &Map<String, Value>) -> Self {
        let options = filter.get("evaluateOverTimeOptions");
        let option = |name: &str| options.and_then(|options| options.get(name));
        Self {
            comparison: option("countFilterType")
                .and_then(Value::as_str)
                .and_then(CheckComparison::of_filter_type)
                .unwrap_or(CheckComparison::GreaterThan),
            value: option_number(option("countValue")).unwrap_or_default(),
        }
    }
}

struct CountedWindow<'a> {
    check: &'a JudgedCheck<'a>,
    window: FilterWindow,
    kind: OverTimeType,
    label: String,
    comparison: CountComparison,
}

impl CountedWindow<'_> {
    fn judge(&self, checks: &CheckSummary) -> CheckJudgement {
        let (label, window) = (&self.label, self.window_name());
        let Some(first_at) = checks.first_at else {
            return match self.window.no_data {
                NoDataPolicy::Ignore => CheckJudgement::not_met(format!(
                    "{label} has no checks over the last {window}, so it was not counted."
                )),
                NoDataPolicy::Trigger => CheckJudgement::met(format!(
                    "{label} has no checks over the last {window}, and its If No Data setting is Trigger."
                )),
                NoDataPolicy::TreatAsZero => self.compare(checks),
            };
        };

        // A monitor without a schedule checks as often as its checks are apart.
        let interval_ms = self
            .check
            .scheduled_interval_ms()
            .map(|interval_ms| interval_ms as f64)
            .or_else(|| checks.typical_gap_ms());
        let to = self.check.now;
        let from = to - self.window.length();
        let is_covered = match interval_ms {
            Some(interval_ms) => checks.reach_across(from, to, interval_ms),
            None => first_at <= from,
        };
        // A count only grows as the window fills: one that is past what is needed stays so.
        let is_past_already = self.kind != OverTimeType::Percentage
            && matches!(
                self.comparison.comparison,
                CheckComparison::GreaterThan | CheckComparison::GreaterThanOrEqualTo
            )
            && self.is_met(checks);
        if is_covered || is_past_already {
            return self.compare(checks);
        }

        let figure = self.describe(checks);
        let reach = describe_duration((to - first_at).num_milliseconds());
        match self.window.no_data {
            NoDataPolicy::Ignore => CheckJudgement::not_met(format!(
                "{figure} The checks reach back {reach} so far, so {} waits until they cover the last {window}.",
                self.kind.name()
            )),
            NoDataPolicy::Trigger => CheckJudgement::met(format!(
                "{figure} The checks reach back {reach} so far, not the last {window}, and its If No Data setting is Trigger."
            )),
            // The checks the window does not have yet are checks that did not match.
            NoDataPolicy::TreatAsZero => {
                let expected = interval_ms.map_or(0.0, |interval_ms| {
                    self.window.length_ms() as f64 / interval_ms
                });
                self.compare(&CheckSummary {
                    check_count: checks.check_count.max(expected as u64),
                    ..checks.clone()
                })
            }
        }
    }

    /// The window, in whole minutes, as a sentence names it.
    fn window_name(&self) -> String {
        describe_window((self.window.minutes + 0.5).floor())
    }

    fn figure(&self, checks: &CheckSummary) -> f64 {
        match self.kind {
            OverTimeType::Percentage if checks.check_count == 0 => 0.0,
            OverTimeType::Percentage => {
                checks.match_count as f64 / checks.check_count as f64 * 100.0
            }
            OverTimeType::StatusChanges => checks.change_count as f64,
            _ => checks.match_count as f64,
        }
    }

    fn is_met(&self, checks: &CheckSummary) -> bool {
        self.comparison
            .comparison
            .is_met(self.figure(checks), self.comparison.value)
    }

    fn compare(&self, checks: &CheckSummary) -> CheckJudgement {
        let (figure, needed) = (self.describe(checks), self.needed());
        if self.is_met(checks) {
            CheckJudgement::met(format!("{figure} That is {needed}."))
        } else {
            CheckJudgement::not_met(format!("{figure} The criteria needs {needed}."))
        }
    }

    /// What was counted, as a sentence.
    fn describe(&self, checks: &CheckSummary) -> String {
        let (label, window) = (&self.label, self.window_name());
        let (matched, all) = (checks.match_count, count_checks(checks.check_count));
        match self.kind {
            OverTimeType::Percentage => format!(
                "{label} matched on {}% of the checks over the last {window} ({matched} of {all}).",
                to_one_decimal(self.figure(checks))
            ),
            OverTimeType::StatusChanges => {
                let times = match checks.change_count {
                    1 => "1 time".to_string(),
                    count => format!("{count} times"),
                };
                format!(
                    "{label} changed between matching and not matching {times} over the last {window} ({all})."
                )
            }
            _ => format!("{label} matched on {matched} of the {all} over the last {window}."),
        }
    }

    /// What the criteria needs, as the end of a sentence.
    fn needed(&self) -> String {
        let relation = match self.comparison.comparison {
            CheckComparison::GreaterThan => "more than",
            CheckComparison::GreaterThanOrEqualTo => "at least",
            CheckComparison::LessThan => "fewer than",
            CheckComparison::LessThanOrEqualTo => "at most",
            CheckComparison::EqualTo => "exactly",
            CheckComparison::NotEqualTo => "anything but",
        };
        let unit = if self.kind == OverTimeType::Percentage {
            "%"
        } else {
            ""
        };
        format!("{relation} {}{unit}", to_one_decimal(self.comparison.value))
    }
}

/// "1 check", "12 checks".
pub(super) fn count_checks(count: u64) -> String {
    match count {
        1 => "1 check".to_string(),
        count => format!("{count} checks"),
    }
}

fn describe_duration(milliseconds: i64) -> String {
    match milliseconds.div_euclid(60_000) {
        ..=0 => "less than a minute".to_string(),
        1 => "1 minute".to_string(),
        minutes @ 2..120 => format!("{minutes} minutes"),
        minutes => format!("{} hours", minutes / 60),
    }
}

fn to_one_decimal(number: f64) -> String {
    js_number((number * 10.0 + 0.5).floor() / 10.0)
}
