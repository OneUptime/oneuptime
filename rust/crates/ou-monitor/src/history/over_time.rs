//! A filter judged by the values its checks had over a window: their average, their sum, every
//! one of them or any of them, whichever probe made them (`EvaluateOverTime.ts`).

use super::checks::{CheckComparison, CheckCondition, CheckQuery, CheckSummary, JudgedCheck};
use super::window_options::{
    check_on_of, filter_type_of, FilterWindow, NoDataPolicy, OverTimeType,
};
use super::{is_boolean_series, metric_name_for_filter, WindowAggregate, DISK_PATH_ATTRIBUTE};
use crate::criteria::words::compared::{
    boolean_found, label_of, number_found, percentile_of_filter, readings_found, reduced,
    Condition, NumberStyle, Readings,
};
use crate::criteria::{check_on, convert_to_number, filter_type, js_number};
use crate::criteria_types::extra_check_on;
use ou_monitor_text::evaluation_sentence::{EvaluationText, SentenceValue};
use serde_json::{Map, Value};

/// What a window says of a filter.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum OverTimeOutcome {
    /// The window was judged: the finding when it meets the filter.
    Data(Option<EvaluationText>),
    /// The window has too few checks to be judged, so the filter's If No Data setting is: the
    /// finding when it matches on that.
    NoData(Option<EvaluationText>),
    /// The checks could not be read.
    Unread,
}

/// Judges `filter` over the checks in its window, which are the rows that also have
/// `attributes`: a disk's, an interface's.
pub(crate) async fn judge_window(
    check: &JudgedCheck<'_>,
    filter: &Map<String, Value>,
    window: FilterWindow,
    attributes: &[(String, String)],
) -> OverTimeOutcome {
    let (Some(metric_name), Some(kind)) = (metric_name_for_filter(filter), window.kind) else {
        return OverTimeOutcome::NoData(None);
    };
    let series = SeriesWindow {
        check,
        filter,
        window,
        kind,
        query: check.query(&metric_name, window, attributes),
    };
    if window.minutes <= 0.0 {
        return series.no_data("No evaluation window configured.");
    }
    let judged = match kind {
        OverTimeType::Average
        | OverTimeType::Sum
        | OverTimeType::Maximum
        | OverTimeType::Minimum
        | OverTimeType::Percentile => series.judge_aggregate().await,
        _ => series.judge_every_or_any().await,
    };
    judged.unwrap_or_else(|error| {
        check.warn_unread(&metric_name, &error);
        OverTimeOutcome::Unread
    })
}

struct SeriesWindow<'a> {
    check: &'a JudgedCheck<'a>,
    filter: &'a Map<String, Value>,
    window: FilterWindow,
    kind: OverTimeType,
    query: CheckQuery<'a>,
}

impl SeriesWindow<'_> {
    fn check_on(&self) -> &str {
        check_on_of(self.filter)
    }

    /// The number the filter compares with. An NTP clock is compared to a fraction of a
    /// millisecond; everything else to a whole number.
    fn threshold(&self) -> Option<f64> {
        let value = self.filter.get("value");
        let is_ntp = matches!(
            self.check_on(),
            extra_check_on::NTP_CLOCK_OFFSET
                | extra_check_on::NTP_STRATUM
                | extra_check_on::NTP_RESPONSE_TIME
                | extra_check_on::NTP_ROOT_DISPERSION
        );
        match value {
            Some(Value::String(text)) if is_ntp => Some(ou_config::js::parse_float(text)),
            value => convert_to_number(value),
        }
        .filter(|threshold| threshold.is_finite())
    }

    /// How many of the threshold's units one of the kept values is: certificates keep the days
    /// they have left.
    fn units(&self) -> f64 {
        if self.check_on() == check_on::EXPIRES_IN_HOURS {
            24.0
        } else {
            1.0
        }
    }

    /// What a check's value has to be to match, when the filter says.
    fn condition(&self) -> Option<CheckCondition> {
        let filter_type = filter_type_of(self.filter);
        let (comparison, threshold) = if is_boolean_series(self.check_on()) {
            match filter_type {
                filter_type::TRUE => (CheckComparison::GreaterThanOrEqualTo, 1.0),
                filter_type::FALSE => (CheckComparison::LessThan, 1.0),
                _ => return None,
            }
        } else {
            (
                CheckComparison::of_filter_type(filter_type)?,
                self.threshold()?,
            )
        };
        Some(CheckCondition {
            comparison,
            threshold,
            units: self.units(),
        })
    }

    async fn judge_aggregate(&self) -> Result<OverTimeOutcome, String> {
        let is_percentile = self.kind == OverTimeType::Percentile;
        let percentile = is_percentile.then(|| percentile_of_filter(self.filter));
        let query = &self.query;
        let checks = self
            .check
            .reader
            .read_window_aggregate(
                query.project_id,
                query.monitor_id,
                query.metric_name,
                query.from,
                query.to,
                query.step_scope,
                percentile,
                query.attributes,
            )
            .await?;
        if checks.sample_count == 0 {
            return Ok(self.no_data(&self.nothing_recorded()));
        }
        let value = self
            .value_of(&checks)
            .map(|value| value * self.units())
            .filter(|value| value.is_finite());
        Ok(OverTimeOutcome::Data(
            value.and_then(|value| self.compare(value)),
        ))
    }

    /// The finding when the whole window's `value` meets the filter.
    fn compare(&self, value: f64) -> Option<EvaluationText> {
        let condition = self.condition_in_words()?;
        if !condition.is_met_by(value) {
            return None;
        }
        let percentile = percentile_of_filter(self.filter);
        let subject = reduced(self.label(), Some(self.kind), percentile);
        number_found(subject, NumberStyle::default(), value, condition).map(EvaluationText::from)
    }

    /// What the filter checks: of a server's disks, each is judged by itself.
    fn label(&self) -> SentenceValue {
        let mut attributes = self.query.attributes.iter();
        let disk_path = attributes.find(|(name, _)| name == DISK_PATH_ATTRIBUTE);
        label_of(self.filter, disk_path.map(|(_, path)| path.as_str()))
    }

    fn condition_in_words(&self) -> Option<Condition<'_>> {
        Some(Condition {
            filter_type: filter_type_of(self.filter),
            threshold: self.threshold()?,
        })
    }

    /// What the checks that met the filter read, and how many of them there are.
    fn matched(&self, checks: &CheckSummary) -> Option<EvaluationText> {
        let label = self.label();
        if is_boolean_series(self.check_on()) {
            let is_true = filter_type_of(self.filter) == filter_type::TRUE;
            return Some(boolean_found(label, Some(self.kind), is_true).into());
        }
        // A value that cannot be read is said to be no number: the filter is met all the same.
        let read = |value: Option<f64>| value.map_or(f64::NAN, |value| value * self.units());
        let readings = Readings {
            lowest: read(checks.lowest),
            highest: read(checks.highest),
            count: checks.match_count,
            total: checks.check_count,
        };
        let condition = self.condition_in_words()?;
        readings_found(label, NumberStyle::default(), readings, condition).map(EvaluationText::from)
    }

    fn value_of(&self, checks: &WindowAggregate) -> Option<f64> {
        match self.kind {
            OverTimeType::Sum => checks.sum,
            OverTimeType::Maximum => checks.max,
            OverTimeType::Minimum => checks.min,
            OverTimeType::Percentile => checks.percentile_value,
            _ => checks.avg,
        }
    }

    /// Judges a filter that every check of the window has to match, or any of them.
    async fn judge_every_or_any(&self) -> Result<OverTimeOutcome, String> {
        // A filter that compares with nothing still needs its window: what a missing check
        // stands for is the same.
        let condition = self.condition();
        let checks = self
            .check
            .reader
            .summarize_checks(
                &self.query,
                &condition.unwrap_or(CheckCondition {
                    comparison: CheckComparison::EqualTo,
                    threshold: f64::NAN,
                    units: 1.0,
                }),
            )
            .await?;
        if checks.check_count == 0 {
            return Ok(self.no_data(&self.nothing_recorded()));
        }
        let is_any_value = self.kind == OverTimeType::AnyValue;
        if !is_any_value && !self.is_covered(&checks) {
            return Ok(self.no_data(&format!(
                "Only {} data point(s) recorded so far - not enough to cover the last {} minutes.",
                checks.check_count,
                self.minutes()
            )));
        }
        let is_met = if is_any_value {
            checks.match_count > 0
        } else {
            checks.match_count == checks.check_count
        };
        let finding = is_met.then(|| self.matched(&checks)).flatten();
        Ok(OverTimeOutcome::Data(finding))
    }

    /// Whether the checks reach from one end of the window to the other, as far as a monitor
    /// that checks as often as this one can. A monitor without a schedule checks as often as
    /// its checks are apart, so one check says nothing (`isAggregateWindowCovered`).
    fn is_covered(&self, checks: &CheckSummary) -> bool {
        self.check
            .scheduled_interval_ms()
            .or((checks.widest_gap_ms > 0).then_some(checks.widest_gap_ms))
            .is_some_and(|interval_ms| {
                checks.reach_across(self.query.from, self.query.to, interval_ms as f64)
            })
    }

    fn minutes(&self) -> String {
        js_number(self.window.minutes)
    }

    fn nothing_recorded(&self) -> String {
        format!(
            "No data was recorded for {} in the last {} minutes.",
            self.check_on(),
            self.minutes()
        )
    }

    /// What the filter's If No Data setting makes of a window that cannot be judged for
    /// `reason`.
    fn no_data(&self, reason: &str) -> OverTimeOutcome {
        let check_on = self.check_on();
        let finding = match self.window.no_data {
            NoDataPolicy::Ignore => None,
            NoDataPolicy::Trigger => Some(format!(
                "{check_on} has no data over the last {} minutes. {reason}",
                self.minutes()
            )),
            NoDataPolicy::TreatAsZero => self
                .condition()
                .filter(|condition| condition.is_met(0.0))
                .map(|condition| {
                    if is_boolean_series(check_on) {
                        format!("{check_on} is false (treated as zero/false due to no data).")
                    } else {
                        format!(
                            "{check_on} was 0 (treated as zero due to no data), meeting the {} threshold.",
                            format_value(condition.threshold)
                        )
                    }
                }),
        };
        OverTimeOutcome::NoData(finding.map(EvaluationText::from))
    }
}

/// A number with at most two decimals.
fn format_value(value: f64) -> String {
    if value.fract() == 0.0 {
        return js_number(value);
    }
    format!("{value:.2}")
        .parse::<f64>()
        .map(js_number)
        .unwrap_or_default()
}
