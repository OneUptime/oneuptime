//! A filter that compares a check with the one its probe made before it: a measured value with
//! the value it had then, a yes or a no with what it was then, a DNS answer with the answer
//! then (`PreviousCheckComparison.ts`).

use super::checks::{
    CheckComparison, CheckJudgement, CheckMatch, CheckQuery, JudgedCheck, PreviousCheck,
};
use super::counted_checks::{series_condition, MATCHED};
use super::window_options::{
    check_on_of, describe_window, filter_label, filter_type_of, is_judged_check_by_check,
    without_window, FilterWindow, NoDataPolicy,
};
use super::{metric_name_for_filter, CRITERIA_FILTER_MATCH_METRIC_NAME};
use crate::criteria::{filter_type, js_number};
use crate::criteria_types::{extra_check_on, option_number};
use chrono::{DateTime, SubsecRound as _, Utc};
use ou_monitor_text::evaluation_sentence::EvaluationText;
use serde_json::{json, Map, Value};

/// A filter beside the previous check it compares this one with.
#[derive(Debug)]
pub(crate) struct PreviousCheckComparison<'a> {
    filter: &'a Map<String, Value>,
    window: FilterWindow,
    label: String,
    checked_at: DateTime<Utc>,
    previous: Option<PreviousCheck>,
}

impl<'a> PreviousCheckComparison<'a> {
    /// Reads the previous check of `filter`: of the probe that made this one, and of
    /// `disk_path`. `matched` is what a filter that keeps a history of its matches made of this
    /// check. The error is the judgement of a filter that cannot be compared.
    pub(crate) async fn read(
        check: &JudgedCheck<'_>,
        filter: &'a Map<String, Value>,
        monitor_type: &str,
        window: FilterWindow,
        matched: Option<CheckMatch<'_>>,
        disk_path: Option<&str>,
    ) -> Result<Self, CheckJudgement> {
        let label = if is_judged_check_by_check(monitor_type, check_on_of(filter)) {
            filter_label(filter)
        } else {
            measured_value_label(filter)
        };
        let metric_name = match matched {
            Some(_) => Some(CRITERIA_FILTER_MATCH_METRIC_NAME.to_string()),
            None => metric_name_for_filter(filter),
        };
        let Some(metric_name) = metric_name else {
            return Err(CheckJudgement::not_met(format!(
                "{label} cannot be compared with the previous check, so it was not judged."
            )));
        };
        let attributes = check.attributes_of(matched, disk_path);
        let query = CheckQuery {
            from: check.checked_at - window.length(),
            // A row of the second this check was made in may be its own.
            to: check.checked_at.trunc_subsecs(0),
            step_scope: matched.is_none().then_some(check.step_scope),
            ..check.query(&metric_name, window, &attributes)
        };
        match check.reader.read_previous_check(&query).await {
            Ok(previous) => Ok(Self {
                filter,
                window,
                label,
                checked_at: check.checked_at,
                previous,
            }),
            Err(error) => {
                check.warn_unread(&metric_name, &error);
                Err(CheckJudgement::unread(format!(
                    "The previous check could not be read, so {label} was not compared with it."
                )))
            }
        }
    }

    /// The comparison of a DNS answer (its fingerprint, and the answer in words): it is another
    /// answer, or the same one.
    pub(crate) fn judge_answer(&self, answer: Option<&(f64, String)>) -> CheckJudgement {
        let filter_type = filter_type_of(self.filter);
        let asks_for_change = match filter_type {
            filter_type::NOT_EQUAL_TO => true,
            filter_type::EQUAL_TO => false,
            _ => {
                return CheckJudgement::not_met(format!(
                    "DNS Record Value compares the whole DNS answer with the previous check's, with Equal To or Not Equal To, and {} is neither, so it was not judged.",
                    named_filter_type(filter_type)
                ))
            }
        };
        let Some((fingerprint, answer)) = answer else {
            return CheckJudgement::not_met(
                "This check got no DNS answer, so it was not compared with the previous one."
                    .to_string(),
            );
        };
        let Some(previous) = &self.previous else {
            let missing = format!(
                "The DNS answer has no previous check in the last {}",
                self.window_name()
            );
            return match self.window.no_data {
                NoDataPolicy::Ignore => CheckJudgement::not_met(format!(
                    "{missing} to be compared with. This check's answer: {answer}."
                )),
                NoDataPolicy::Trigger => CheckJudgement::met(format!(
                    "{missing}, and its If No Data setting is Trigger. This check's answer: {answer}."
                )),
                // No answer is an answer this one is not.
                NoDataPolicy::TreatAsZero => CheckJudgement::of(
                    asks_for_change,
                    format!(
                        "{missing}, which its If No Data setting (Treat As Zero) reads as a different answer. This check's answer: {answer}."
                    ),
                ),
            };
        };
        let ago = self.how_long_ago(previous);
        let has_changed = previous.value != *fingerprint;
        let message = if has_changed {
            let was = previous.text.as_deref().filter(|text| !text.is_empty());
            format!(
                "The DNS answer is different from the previous check, {ago}: it was {}, and is now {answer}.",
                was.unwrap_or("another answer")
            )
        } else {
            format!("The DNS answer is the same as on the previous check, {ago}: {answer}.")
        };
        CheckJudgement::of(has_changed == asks_for_change, message)
    }

    /// The comparison of a yes or a no: it is met on the check that meets the filter when the
    /// one before did not. `is_met_now` says whether this check meets it.
    pub(crate) fn judge_yes_or_no(&self, is_met_now: bool, keeps_matches: bool) -> CheckJudgement {
        let label = &self.label;
        let condition = if keeps_matches {
            Some(MATCHED)
        } else {
            series_condition(self.filter)
        };
        let Some(condition) = condition else {
            return CheckJudgement::not_met(format!(
                "{label} cannot be compared with the previous check, so it was not judged."
            ));
        };
        let Some(previous) = &self.previous else {
            return match self.window.no_data {
                NoDataPolicy::TreatAsZero if is_met_now => CheckJudgement::met(format!(
                    "{label} matched on this check. It has no previous check in the last {}, which its If No Data setting (Treat As Zero) reads as one it did not match on.",
                    self.window_name()
                )),
                NoDataPolicy::TreatAsZero => {
                    CheckJudgement::not_met(format!("{label} did not match on this check."))
                }
                _ => self.judge_without_previous(),
            };
        };
        let ago = self.how_long_ago(previous);
        match (is_met_now, condition.is_met(previous.value)) {
            (true, false) => CheckJudgement::met(format!(
                "{label} matched on this check, and did not on the previous check, {ago}: it started matching."
            )),
            (true, true) => CheckJudgement::not_met(format!(
                "{label} matched on this check, as it did on the previous check, {ago}: it did not start matching on this one."
            )),
            (false, true) => CheckJudgement::not_met(format!(
                "{label} did not match on this check, though it did on the previous check, {ago}: it stopped matching."
            )),
            (false, false) => CheckJudgement::not_met(format!(
                "{label} did not match on this check, nor on the previous check, {ago}."
            )),
        }
    }

    /// The filter this check has to meet on its own to meet this one: the same comparison, with
    /// a number made from the value the previous check read. `None` when nothing is left to
    /// compare.
    pub(crate) fn filter_for_this_check(
        &self,
        disk_path: Option<&str>,
    ) -> Option<Map<String, Value>> {
        let (filter_type, threshold) = self.needed_of_this_check()?;
        let mut filter = without_window(self.filter);
        filter.insert("filterType".to_string(), json!(filter_type));
        filter.insert("value".to_string(), json!(threshold));
        if let Some(disk_path) = disk_path {
            let options = filter
                .entry("serverMonitorOptions")
                .or_insert_with(|| json!({}));
            if !options.is_object() {
                *options = json!({});
            }
            options["diskPath"] = json!(disk_path);
        }
        Some(filter)
    }

    /// The comparison of a measured value, once this check has been judged by the filter
    /// [`Self::filter_for_this_check`] gives: `finding` is what that found, when it was met.
    pub(crate) fn judge_value(&self, finding: Option<EvaluationText>) -> CheckJudgement {
        let (label, filter_type) = (&self.label, filter_type_of(self.filter));
        if self.previous.is_none() && self.window.no_data != NoDataPolicy::TreatAsZero {
            return self.judge_without_previous();
        }
        let Some((_, threshold)) = self.needed_of_this_check() else {
            return CheckJudgement::not_met(format!(
                "{label} compares a number with the previous check's, and {} does not, so it was not judged.",
                named_filter_type(filter_type)
            ));
        };
        let compared_with = match &self.previous {
            Some(previous) => format!(
                "The previous check, {}, read {}",
                self.how_long_ago(previous),
                to_two_decimals(previous.value)
            ),
            None => format!(
                "It has no previous check in the last {}, so it was compared with 0 (its If No Data setting is Treat As Zero)",
                self.window_name()
            ),
        };
        let relation = self.relation();
        let threshold = to_two_decimals(threshold);
        let needed = match CheckComparison::of_filter_type(filter_type) {
            Some(CheckComparison::GreaterThan) => format!("more than {threshold}"),
            Some(CheckComparison::GreaterThanOrEqualTo) => format!("at least {threshold}"),
            Some(CheckComparison::LessThan) => format!("less than {threshold}"),
            Some(CheckComparison::LessThanOrEqualTo) => format!("at most {threshold}"),
            Some(CheckComparison::EqualTo) => format!("exactly {threshold}"),
            _ => format!("anything but {threshold}"),
        };
        match finding {
            Some(finding) => CheckJudgement::met(format!(
                "{label} is {relation} the previous check. {compared_with}, so this check needed {needed}: {finding}"
            )),
            None => CheckJudgement::not_met(format!(
                "{label} is not {relation} the previous check. {compared_with}, so this check needed {needed}."
            )),
        }
    }

    fn judge_without_previous(&self) -> CheckJudgement {
        let missing = format!(
            "{} has no previous check in the last {}",
            self.label,
            self.window_name()
        );
        if self.window.no_data == NoDataPolicy::Trigger {
            CheckJudgement::met(format!("{missing}, and its If No Data setting is Trigger."))
        } else {
            CheckJudgement::not_met(format!("{missing}, so it was not compared with one."))
        }
    }

    /// How this check is compared, and with what (`getPreviousCheckComparison`). Without a
    /// previous check, one that read 0.
    fn needed_of_this_check(&self) -> Option<(&'static str, f64)> {
        let previous = match &self.previous {
            Some(previous) => previous.value,
            None if self.window.no_data == NoDataPolicy::TreatAsZero => 0.0,
            None => return None,
        };
        if !previous.is_finite() {
            return None;
        }
        let change = Change::of_filter(self.filter);
        let amount = if change.is_share {
            previous.abs() * change.value / 100.0
        } else {
            change.value
        };
        // A share of nothing is nothing: any move away from it is more than that.
        let is_from_nothing = change.is_share && change.value > 0.0 && previous == 0.0;
        let (filter_type, threshold) =
            match CheckComparison::of_filter_type(filter_type_of(self.filter))? {
                CheckComparison::EqualTo => (filter_type::EQUAL_TO, previous),
                CheckComparison::NotEqualTo => (filter_type::NOT_EQUAL_TO, previous),
                CheckComparison::GreaterThanOrEqualTo if !is_from_nothing => {
                    (filter_type::GREATER_THAN_OR_EQUAL_TO, previous + amount)
                }
                CheckComparison::LessThanOrEqualTo if !is_from_nothing => {
                    (filter_type::LESS_THAN_OR_EQUAL_TO, previous - amount)
                }
                CheckComparison::GreaterThan | CheckComparison::GreaterThanOrEqualTo => {
                    (filter_type::GREATER_THAN, previous + amount)
                }
                CheckComparison::LessThan | CheckComparison::LessThanOrEqualTo => {
                    (filter_type::LESS_THAN, previous - amount)
                }
            };
        Some((filter_type, round_to(threshold, 1e10)))
    }

    /// How this check has to stand to the previous one: "more than 50% above", "below", "the
    /// same as".
    fn relation(&self) -> String {
        let change = Change::of_filter(self.filter);
        let amount = format!(
            "{}{}",
            to_two_decimals(change.value),
            if change.is_share { "%" } else { "" }
        );
        let changes = change.value > 0.0;
        match CheckComparison::of_filter_type(filter_type_of(self.filter)) {
            Some(CheckComparison::GreaterThan) if changes => format!("more than {amount} above"),
            Some(CheckComparison::GreaterThan) => "above".to_string(),
            Some(CheckComparison::GreaterThanOrEqualTo) if changes => {
                format!("at least {amount} above")
            }
            Some(CheckComparison::GreaterThanOrEqualTo) => "at or above".to_string(),
            Some(CheckComparison::LessThan) if changes => format!("more than {amount} below"),
            Some(CheckComparison::LessThan) => "below".to_string(),
            Some(CheckComparison::LessThanOrEqualTo) if changes => {
                format!("at least {amount} below")
            }
            Some(CheckComparison::LessThanOrEqualTo) => "at or below".to_string(),
            Some(CheckComparison::EqualTo) => "the same as".to_string(),
            Some(CheckComparison::NotEqualTo) => "different from".to_string(),
            None => "compared with".to_string(),
        }
    }

    fn window_name(&self) -> String {
        describe_window(self.window.minutes)
    }

    fn how_long_ago(&self, previous: &PreviousCheck) -> String {
        match (self.checked_at - previous.at).num_minutes() {
            ..=0 => "less than a minute ago".to_string(),
            1 => "1 minute ago".to_string(),
            minutes @ 2..120 => format!("{minutes} minutes ago"),
            minutes => format!("{} hours ago", minutes / 60),
        }
    }
}

/// How far from the previous check's value this one's has to be (`getPreviousCheckChange`).
struct Change {
    /// Whether it is a percentage of the previous value.
    is_share: bool,
    value: f64,
}

impl Change {
    fn of_filter(filter: &Map<String, Value>) -> Self {
        let options = filter.get("evaluateOverTimeOptions");
        let option = |name: &str| options.and_then(|options| options.get(name));
        Self {
            is_share: option("changeType").and_then(Value::as_str) == Some("Percentage"),
            value: option_number(option("changeValue"))
                .filter(|value| *value >= 0.0)
                .unwrap_or_default(),
        }
    }
}

/// What a filter on a measured value checks: its threshold comes from the previous check, so
/// the filter's own is not named.
fn measured_value_label(filter: &Map<String, Value>) -> String {
    let check_on = check_on_of(filter);
    if check_on == extra_check_on::DATABASE_METRIC {
        if let Some(metric_name) = metric_name_for_filter(filter) {
            return metric_name;
        }
    }
    check_on.to_string()
}

fn named_filter_type(filter_type: &str) -> &str {
    if filter_type.is_empty() {
        "no condition"
    } else {
        filter_type
    }
}

fn to_two_decimals(number: f64) -> String {
    js_number(round_to(number, 100.0))
}

/// `number` to one part in `parts`, half a part rounding up as JavaScript's `Math.round` does.
fn round_to(number: f64, parts: f64) -> f64 {
    (number * parts + 0.5).floor() / parts
}
