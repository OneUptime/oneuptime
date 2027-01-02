//! The operators between two values, as Prometheus works them out.

use super::super::*;
use super::functions::{change_values, drop_names};
use super::{EvalValue, JoinedSeries, PromEvalError, SameLabels};
use ou_config::{TextRoom, TextTooLong};

/// An operator, as it is written in a query.
#[derive(Clone, Copy)]
pub(super) struct Operator<'q> {
    pub(super) op: BinaryOp,
    /// Whether a comparison answers 1 or 0 (`bool`).
    pub(super) return_bool: bool,
    pub(super) matching: Option<&'q VectorMatching>,
    /// Where the labels take their place that `group_left` and `group_right` copy.
    pub(super) room: &'q TextRoom,
}

/// Whether an operator picks series by their labels, and compares no values.
pub(super) const fn is_set_operator(op: BinaryOp) -> bool {
    matches!(op, BinaryOp::And | BinaryOp::Or | BinaryOp::Unless)
}

impl Operator<'_> {
    /// What it makes of two values at each of `steps`.
    pub(super) fn answer(
        self,
        left: EvalValue,
        right: EvalValue,
        steps: &[i64],
    ) -> Result<EvalValue, PromEvalError> {
        use EvalValue::{Scalar, Vector};
        let is_set_operator = is_set_operator(self.op);
        match (left, right) {
            (Vector(left), Vector(right)) if is_set_operator => {
                Ok(Vector(self.picked(left, right, steps)))
            }
            _ if is_set_operator => Err(PromEvalError::BadData(
                "set operators (and, or, unless) require two instant vectors".to_string(),
            )),
            (Vector(left), Vector(right)) => self.matched(left, right, steps).map(Vector),
            (Vector(series), Scalar(numbers)) => Ok(self.with_numbers(series, &numbers, false)),
            (Scalar(numbers), Vector(series)) => Ok(self.with_numbers(series, &numbers, true)),
            (Scalar(mut left), Scalar(right)) => {
                // A comparison of two numbers is a number too: 1 or 0.
                let operator = Self {
                    return_bool: true,
                    ..self
                };
                for (left, right) in left.iter_mut().zip(right) {
                    let value = operator.of_two(left.value, right.value, left.value);
                    left.value = value.unwrap_or(f64::NAN);
                }
                Ok(Scalar(left))
            }
            _ => Err(PromEvalError::BadData(
                "binary operator operands must be numbers or instant vectors".to_string(),
            )),
        }
    }

    /// What it makes of two numbers: `kept` or nothing, if it is a comparison without `bool`.
    fn of_two(self, left: f64, right: f64, kept: f64) -> Option<f64> {
        let holds = match self.op {
            BinaryOp::Add => return Some(left + right),
            BinaryOp::Sub => return Some(left - right),
            BinaryOp::Mul => return Some(left * right),
            BinaryOp::Div => return Some(left / right),
            BinaryOp::Mod => return Some(left % right),
            BinaryOp::Pow => return Some(left.powf(right)),
            BinaryOp::Atan2 => return Some(left.atan2(right)),
            BinaryOp::Eq => left == right,
            BinaryOp::Neq => left != right,
            BinaryOp::Gt => left > right,
            BinaryOp::Gte => left >= right,
            BinaryOp::Lt => left < right,
            BinaryOp::Lte => left <= right,
            // They compare the labels of series, and no numbers.
            BinaryOp::And | BinaryOp::Or | BinaryOp::Unless => return None,
        };
        if self.return_bool {
            Some(f64::from(holds))
        } else {
            holds.then_some(kept)
        }
    }

    /// Whether the results are values of the metric still, and keep its name.
    pub(super) fn keeps_name(self) -> bool {
        self.op.is_comparison() && !self.return_bool
    }

    /// Each sample of `series` with the number of its step. A comparison keeps the sample's value,
    /// whichever side it is on.
    fn with_numbers(
        self,
        mut series: Vec<EvalSeries>,
        numbers: &[SamplePoint],
        numbers_are_left: bool,
    ) -> EvalValue {
        if !self.keeps_name() {
            drop_names(&mut series);
        }
        change_values(&mut series, |sample| {
            let number = scalar_at(numbers, sample.ts_ms);
            let (left, right) = if numbers_are_left {
                (number, sample.value)
            } else {
                (sample.value, number)
            };
            self.of_two(left, right, sample.value)
        });
        EvalValue::Vector(series)
    }

    /// The labels that series of both sides are compared by: those of `on (...)`, or all but the
    /// name and those of `ignoring (...)`. A label without a value is none.
    pub(super) fn compared_labels(self, labels: &LabelMap) -> LabelMap {
        let is_compared = |name: &String| match self.matching {
            Some(matching) if matching.on => matching.labels.contains(name),
            Some(matching) => name != METRIC_NAME_LABEL && !matching.labels.contains(name),
            None => name != METRIC_NAME_LABEL,
        };
        labels
            .iter()
            .filter(|(name, value)| is_compared(name) && !value.is_empty())
            .map(|(name, value)| (name.clone(), value.clone()))
            .collect()
    }

    /// `and`, `or` and `unless`: at each step, the series that have a like one on the other side,
    /// or have none there.
    pub(super) fn picked(
        self,
        left: Vec<EvalSeries>,
        right: Vec<EvalSeries>,
        steps: &[i64],
    ) -> Vec<EvalSeries> {
        let first_right = left.len();
        let mut all = left;
        all.extend(right);
        let mut kept: Vec<Vec<SamplePoint>> = vec![Vec::new(); all.len()];
        let mut groups = GroupedSeries::of(&all, steps, |labels| self.compared_labels(labels));
        while let Some((_, at_steps)) = groups.next_group() {
            for (&ts_ms, values) in steps.iter().zip(at_steps) {
                let of_left = values.partition_point(|(place, _)| *place < first_right);
                let (left, right) = values.split_at(of_left);
                let picked: &[(usize, f64)] = match self.op {
                    BinaryOp::And if right.is_empty() => &[],
                    BinaryOp::Unless if !right.is_empty() => &[],
                    BinaryOp::Or if left.is_empty() => right,
                    _ => left,
                };
                for &(place, value) in picked {
                    kept[place].push(SamplePoint { ts_ms, value });
                }
            }
        }
        all.into_iter()
            .zip(kept)
            .filter(|(_, samples)| !samples.is_empty())
            .map(|(series, samples)| EvalSeries {
                labels: series.labels,
                samples,
            })
            .collect()
    }

    /// Any other operator between two vectors: at each step, every series of the side that may
    /// have many with the one it matches on the other side.
    fn matched(
        self,
        left: Vec<EvalSeries>,
        right: Vec<EvalSeries>,
        steps: &[i64],
    ) -> Result<Vec<EvalSeries>, PromEvalError> {
        let cardinality = self.matching.map(|matching| &matching.cardinality);
        let one_to_one = matches!(cardinality, None | Some(MatchCardinality::OneToOne));
        let one_is_left = matches!(cardinality, Some(MatchCardinality::OneToMany(_)));
        let (mut all, one) = if one_is_left {
            (right, left)
        } else {
            (left, right)
        };
        let first_one = all.len();
        // Where a side has nothing, there is nothing to match, and nothing to refuse.
        let mut has_many = vec![false; steps.len()];
        for series in &all {
            for_each_sample(series, steps, |step, _| has_many[step] = true);
        }
        all.extend(one);

        // The results of each series of the "many" side, by the series it matched.
        let mut results: Vec<BTreeMap<usize, Vec<SamplePoint>>> = vec![BTreeMap::new(); first_one];
        let mut groups = GroupedSeries::of(&all, steps, |labels| self.compared_labels(labels));
        while let Some((_, at_steps)) = groups.next_group() {
            for ((&ts_ms, values), has_many) in steps.iter().zip(at_steps).zip(&has_many) {
                let of_many = values.partition_point(|(place, _)| *place < first_one);
                let (many, one) = values.split_at(of_many);
                let (partner, other) = match one {
                    [] => continue,
                    [only] => *only,
                    [_, _, ..] if !has_many => continue,
                    [first, second, ..] => {
                        return Err(PromEvalError::Execution(format!(
                            "More than one series on the {} side matches {} and {}. Match on \
                             labels that are unique there, with on (...) or ignoring (...).",
                            if one_is_left { "left" } else { "right" },
                            written_labels(&all[second.0].labels),
                            written_labels(&all[first.0].labels),
                        )));
                    }
                };
                let mut is_matched = false;
                for &(place, value) in many {
                    let (left, right) = if one_is_left {
                        (other, value)
                    } else {
                        (value, other)
                    };
                    let Some(value) = self.of_two(left, right, left) else {
                        continue;
                    };
                    if one_to_one && is_matched {
                        return Err(PromEvalError::Execution(
                            "More than one series on the left side matches one series on the \
                             right. Say which side has many with group_left or group_right."
                                .to_string(),
                        ));
                    }
                    is_matched = true;
                    let samples = results[place].entry(partner).or_default();
                    samples.push(SamplePoint { ts_ms, value });
                }
            }
        }

        let mut joined = JoinedSeries::default();
        for (place, results) in results.into_iter().enumerate() {
            for (partner, samples) in results {
                let labels = self.result_labels(&all[place].labels, &all[partner].labels)?;
                let added = joined.add(vec![EvalSeries { labels, samples }]);
                added.map_err(|same| {
                    if one_to_one {
                        return same.into();
                    }
                    let SameLabels(labels) = same;
                    PromEvalError::Execution(format!(
                        "Two results of the match have the same labels, {}. List more labels in \
                         group_left (...) or group_right (...) so each result is unique.",
                        written_labels(&labels)
                    ))
                })?;
            }
        }
        Ok(joined.all)
    }

    /// The labels of what a series of the "many" side makes with the `one` it matches: its own, no
    /// more than those they are matched by where each side has one, and of the other side those
    /// that `group_left (...)` or `group_right (...)` names.
    pub(super) fn result_labels(
        self,
        many: &LabelMap,
        one: &LabelMap,
    ) -> Result<LabelMap, TextTooLong> {
        let mut labels = many.clone();
        if !self.keeps_name() {
            labels.remove(METRIC_NAME_LABEL);
        }
        let Some(matching) = self.matching else {
            return Ok(labels);
        };
        match &matching.cardinality {
            MatchCardinality::OneToOne => {
                labels.retain(|name, _| matching.labels.contains(name) == matching.on);
            }
            MatchCardinality::ManyToOne(included) | MatchCardinality::OneToMany(included) => {
                labels.retain(|name, _| !included.contains(name));
                for (name, value) in labels_to_bring(included, one) {
                    self.room.take(value.len())?;
                    labels.insert(name.clone(), value.clone());
                }
            }
        }
        Ok(labels)
    }
}

/// The labels of `series` that `group_left (...)` or `group_right (...)` takes from it, those it
/// `names`. One without a value is none.
pub(super) fn labels_to_bring<'l>(
    names: &'l LabelNames,
    series: &'l LabelMap,
) -> impl Iterator<Item = (&'l String, &'l String)> {
    let with_value = series.iter().filter(|(_, value)| !value.is_empty());
    with_value.filter(|(name, _)| names.contains(name))
}

/// Labels as Prometheus writes them: `up{instance="a", job="api"}`.
fn written_labels(labels: &LabelMap) -> String {
    let name = labels.get(METRIC_NAME_LABEL).map_or("", String::as_str);
    let others = labels
        .iter()
        .filter(|(label, _)| *label != METRIC_NAME_LABEL);
    let others: Vec<String> = others
        .map(|(label, value)| format!("{label}={}", json!(value)))
        .collect();
    if others.is_empty() && !name.is_empty() {
        return name.to_string();
    }
    format!("{name}{{{}}}", others.join(", "))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    /// What some metrics are at four steps, `-` where they have no value then.
    const METRICS: [&str; 9] = [
        r#"temp{job="api", room="a"} 60 60 40 55"#,
        r#"temp{job="api", room="b"} 40 70 40 -"#,
        r#"limit{job="api", room="a"} 50 50 50 50"#,
        r#"limit{job="api", room="b"} 50 50 30 50"#,
        r#"info{job="api", version="1"} 1 1 - -"#,
        r#"info{job="api", version="2"} - - 2 2"#,
        r#"twice{job="api", n="1"} 1 1 1 1"#,
        r#"twice{job="api", n="2"} 1 1 - -"#,
        r#"late{job="api"} - - 5 6"#,
    ];
    const STEPS: [i64; 4] = [0, 1, 2, 3];

    /// The metrics by their names, and `both`, a selector that picks two of them.
    fn metrics() -> Result<SeriesBySelector, String> {
        let mut by_name: BTreeMap<String, Vec<RawSeries>> = BTreeMap::new();
        for metric in METRICS {
            let (selector, values) = metric.split_at(metric.find('}').ok_or(metric)? + 1);
            let RichPromExpr::VectorSelector(selector) = parse_promql_rich(selector)? else {
                return Err(format!("{metric} has no labels"));
            };
            let name = selector.selector.metric_name.ok_or(metric)?;
            let matchers = selector.selector.matchers.into_iter();
            let mut labels: LabelMap = matchers.map(|label| (label.name, label.value)).collect();
            labels.insert(METRIC_NAME_LABEL.to_string(), name.clone());
            let values = STEPS.into_iter().zip(values.split_whitespace());
            let samples = values.filter_map(|(ts_ms, value)| {
                let value = value.parse().ok()?;
                Some(SamplePoint { ts_ms, value })
            });
            let series = RawSeries {
                labels,
                samples: samples.collect(),
                stale_timestamps_ms: Vec::new(),
            };
            if name == "temp" || name == "limit" {
                by_name
                    .entry("both".to_string())
                    .or_default()
                    .push(series.clone());
            }
            by_name.entry(name).or_default().push(series);
        }
        Ok(SeriesBySelector::named(by_name))
    }

    /// What `query` is at the steps, written as the metrics are.
    fn chart(query: &str) -> Result<Vec<String>, String> {
        let expr = parse_promql_rich(query)?;
        let series = metrics()?;
        let time = WorkTime::of(Duration::from_secs(30), Arc::default());
        let evaluation = Evaluation::of(&expr, &series, (STEPS[0], STEPS[3]), &time);
        let chart = evaluation.looking_back(1).over(&STEPS);
        let chart = chart.map_err(|error| error.to_string())?;
        let written = chart.iter().map(|series| {
            let mut values = ["-", "-", "-", "-"].map(str::to_string);
            for_each_sample(series, &STEPS, |step, value| {
                values[step] = format_prom_value(value);
            });
            format!("{} {}", written_labels(&series.labels), values.join(" "))
        });
        Ok(written.collect())
    }

    #[test]
    fn a_comparison_keeps_the_name_and_arithmetic_does_not() -> Result<(), String> {
        for (query, expected) in [
            (
                "temp > 50",
                &[
                    r#"temp{job="api", room="a"} 60 60 - 55"#,
                    r#"temp{job="api", room="b"} - 70 - -"#,
                ][..],
            ),
            // The metric's value, though it is on the right.
            (
                "50 < temp",
                &[
                    r#"temp{job="api", room="a"} 60 60 - 55"#,
                    r#"temp{job="api", room="b"} - 70 - -"#,
                ],
            ),
            (
                "temp > limit",
                &[
                    r#"temp{job="api", room="a"} 60 60 - 55"#,
                    r#"temp{job="api", room="b"} - 70 40 -"#,
                ],
            ),
            ("limit == 30", &[r#"limit{job="api", room="b"} - - 30 -"#]),
            (
                "temp != 40",
                &[
                    r#"temp{job="api", room="a"} 60 60 - 55"#,
                    r#"temp{job="api", room="b"} - 70 - -"#,
                ],
            ),
            // With `bool` it is no temperature any more.
            (
                "temp > bool 50",
                &[
                    r#"{job="api", room="a"} 1 1 0 1"#,
                    r#"{job="api", room="b"} 0 1 0 -"#,
                ],
            ),
            (
                "temp <= bool limit",
                &[
                    r#"{job="api", room="a"} 0 0 1 0"#,
                    r#"{job="api", room="b"} 1 0 0 -"#,
                ],
            ),
            (
                "temp - limit",
                &[
                    r#"{job="api", room="a"} 10 10 -10 5"#,
                    r#"{job="api", room="b"} -10 20 10 -"#,
                ],
            ),
            (
                "2 * temp",
                &[
                    r#"{job="api", room="a"} 120 120 80 110"#,
                    r#"{job="api", room="b"} 80 140 80 -"#,
                ],
            ),
            (
                "temp % 7",
                &[
                    r#"{job="api", room="a"} 4 4 5 6"#,
                    r#"{job="api", room="b"} 5 0 5 -"#,
                ],
            ),
            (
                "temp ^ 2 / temp",
                &[
                    r#"{job="api", room="a"} 60 60 40 55"#,
                    r#"{job="api", room="b"} 40 70 40 -"#,
                ],
            ),
            // `on (...)` keeps the labels it names and no other.
            (
                "temp >= on (room) limit",
                &[r#"{room="a"} 60 60 - 55"#, r#"{room="b"} - 70 40 -"#],
            ),
            (
                "temp + on (__name__, room) temp",
                &[r#"{room="a"} 120 120 80 110"#, r#"{room="b"} 80 140 80 -"#],
            ),
            // Two numbers compared are a number: 1 or 0.
            ("1 > bool 2", &["{} 0 0 0 0"]),
            ("2 > bool 1", &["{} 1 1 1 1"]),
            ("7 - 2 * 3", &["{} 1 1 1 1"]),
        ] {
            assert_eq!(chart(query)?, expected, "{query}");
        }
        Ok(())
    }

    /// Series match at each step by all the labels that are to be compared, those that one of
    /// them has not among them.
    #[test]
    fn series_are_matched_by_every_label_that_is_not_left_out() -> Result<(), String> {
        let shares = &[
            r#"{job="api", room="a"} 0.6 0.46153846153846156 0.5 1"#,
            r#"{job="api", room="b"} 0.4 0.5384615384615384 0.5 -"#,
        ][..];
        let by_version = &[
            r#"{job="api", room="a", version="1"} 60 60 - -"#,
            r#"{job="api", room="a", version="2"} - - 80 110"#,
            r#"{job="api", room="b", version="1"} 40 70 - -"#,
            r#"{job="api", room="b", version="2"} - - 80 -"#,
        ];
        for (query, expected) in [
            ("temp / ignoring (room, job) group_left sum(temp)", shares),
            // The sum of all has no `job`.
            ("temp / ignoring (room) group_left sum(temp)", &[]),
            ("temp / sum(temp)", &[]),
            ("temp / on () group_left sum(temp)", shares),
            ("temp / scalar(sum(temp))", shares),
            ("sum(temp) - sum(limit)", &["{} 0 30 0 -45"]),
            // The version there is at each step.
            ("temp * on (job) group_left (version) info", by_version),
            ("info * on (job) group_right (version) temp", by_version),
            (
                "temp > on (job) group_left (version) (info * 20)",
                &[
                    r#"temp{job="api", room="a", version="1"} 60 60 - -"#,
                    r#"temp{job="api", room="a", version="2"} - - - 55"#,
                    r#"temp{job="api", room="b", version="1"} 40 70 - -"#,
                ],
            ),
            // A label that the other side has not is none of the result.
            (
                r#"label_replace(late, "n", "x", "", "") * on (job) group_left (n) info"#,
                &[r#"{job="api"} - - 10 12"#],
            ),
            // There are two of `twice` only where there is nothing to match them with.
            (
                "late * on (job) group_left (n) twice",
                &[r#"{job="api", n="1"} - - 5 6"#],
            ),
            ("late * on (job) twice", &[r#"{job="api"} - - 5 6"#]),
            ("nothing * on (job) temp", &[]),
            ("temp * on (job) nothing", &[]),
            // Only one of the two rooms is warm enough to be matched.
            ("temp > on (job) (info * 60)", &[r#"{job="api"} - 70 - -"#]),
            (
                "both * on (__name__, room) group_left temp",
                &[
                    r#"{job="api", room="a"} 3600 3600 1600 3025"#,
                    r#"{job="api", room="b"} 1600 4900 1600 -"#,
                ],
            ),
        ] {
            assert_eq!(chart(query)?, expected, "{query}");
        }
        Ok(())
    }

    #[test]
    fn a_match_that_is_not_clear_is_refused() {
        let two_limits = |side: &str| {
            format!(
                "More than one series on the {side} side matches limit{{job=\"api\", room=\"b\"}} \
                 and limit{{job=\"api\", room=\"a\"}}. Match on labels that are unique there, with \
                 on (...) or ignoring (...)."
            )
        };
        let same_results = |labels: &str| {
            format!(
                "Two results of the match have the same labels, {labels}. List more labels in \
                 group_left (...) or group_right (...) so each result is unique."
            )
        };
        for (query, refusal) in [
            ("temp + on (job) limit", two_limits("right")),
            ("temp > ignoring (room) limit", two_limits("right")),
            (
                "temp * on (job) group_left (version) limit",
                two_limits("right"),
            ),
            (
                "limit * on (job) group_right (version) temp",
                two_limits("left"),
            ),
            (
                "temp + on (job) info",
                "More than one series on the left side matches one series on the right. Say which \
                 side has many with group_left or group_right."
                    .to_string(),
            ),
            (
                "temp * on (job) group_left (room) info",
                same_results(r#"{job="api"}"#),
            ),
            (
                "both * on (job) group_left info",
                same_results(r#"{job="api", room="a"}"#),
            ),
            (
                "temp and 1",
                "set operators (and, or, unless) require two instant vectors".to_string(),
            ),
            (
                r#"temp + "1""#,
                "binary operator operands must be numbers or instant vectors".to_string(),
            ),
        ] {
            assert_eq!(chart(query), Err(refusal), "{query}");
        }
    }

    #[test]
    fn set_operators_pick_series_at_each_step() -> Result<(), String> {
        for (query, expected) in [
            (
                "temp and limit",
                &[
                    r#"temp{job="api", room="a"} 60 60 40 55"#,
                    r#"temp{job="api", room="b"} 40 70 40 -"#,
                ][..],
            ),
            (
                "temp and (limit < 40)",
                &[r#"temp{job="api", room="b"} - - 40 -"#],
            ),
            (
                "temp unless (limit < 40)",
                &[
                    r#"temp{job="api", room="a"} 60 60 40 55"#,
                    r#"temp{job="api", room="b"} 40 70 - -"#,
                ],
            ),
            (
                "temp > 50 or limit",
                &[
                    r#"limit{job="api", room="a"} - - 50 -"#,
                    r#"limit{job="api", room="b"} 50 - 30 50"#,
                    r#"temp{job="api", room="a"} 60 60 - 55"#,
                    r#"temp{job="api", room="b"} - 70 - -"#,
                ],
            ),
            (
                "temp > 50 or on (job) late",
                &[
                    r#"late{job="api"} - - 5 -"#,
                    r#"temp{job="api", room="a"} 60 60 - 55"#,
                    r#"temp{job="api", room="b"} - 70 - -"#,
                ],
            ),
        ] {
            assert_eq!(chart(query)?, expected, "{query}");
        }
        Ok(())
    }

    /// A thousand series of a thousand points, with a path of a thousand letters each: 1 GB, if
    /// each point had the labels of its series for itself.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_labels_of_a_series_are_kept_once_for_all_of_its_points(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let name = "x".repeat(1_000);
        let steps: Vec<i64> = (0..1_000).collect();
        let thousand = || {
            let series = (0..1_000).map(|n| EvalSeries {
                labels: [("path".to_string(), format!("/{n}/{name}"))].into(),
                samples: steps
                    .iter()
                    .map(|&ts_ms| SamplePoint { ts_ms, value: 1.0 })
                    .collect(),
            });
            EvalValue::Vector(series.collect())
        };
        let room = TextRoom::of_megabytes(1);
        let before = ou_testkit::most_memory_kb()?;
        for (op, found) in [
            (BinaryOp::Add, 1_000),
            (BinaryOp::And, 1_000),
            (BinaryOp::Or, 1_000),
            (BinaryOp::Unless, 0),
        ] {
            let operator = Operator {
                op,
                return_bool: false,
                matching: None,
                room: &room,
            };
            let EvalValue::Vector(series) = operator.answer(thousand(), thousand(), &steps)? else {
                return Err(format!("{op:?} answers no vector").into());
            };
            assert_eq!(series.len(), found, "{op:?}");
        }
        let taken = ou_testkit::most_memory_kb()? - before;
        assert!(taken < 300_000, "{taken} kB");
        Ok(())
    }
}
