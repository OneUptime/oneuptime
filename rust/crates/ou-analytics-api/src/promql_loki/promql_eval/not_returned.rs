//! When an expression did not return a series although its data was there: a comparison did not
//! hold, `unless` took the series out, or others came before it in `topk`. Such a time ends the
//! `for:` of a Prometheus rule. A time without data says nothing: the data may be late, or come
//! seldom.
//!
//! To tell the two apart, the expression is worked out once more from the series that were read
//! for it, and then only missing data leaves a series out. The values say nothing in this: a
//! series has a sample at each step at which all was there that it is made of, and a number is
//! none where the series were missing that it is made of.

use std::collections::{btree_map, HashMap};

use super::super::*;
use super::functions::{absent, change_values, drop_names, Call};
use super::operators::{is_set_operator, labels_to_bring, Operator};
use super::{EvalValue, Evaluation, PromEvalError};

/// What a number is that is made of series, where they are there: functions take one between zero
/// and one wherever they take a number.
const KNOWN: f64 = 0.5;

/// How many times more samples than for its values are worked out at once: whether a series is on
/// both sides of an `or` is only seen at the steps of one part ([`together`]).
const MORE_AT_ONCE: usize = 5;

/// How many series an operator may make beyond one for each that it matches: every one has labels
/// of its own, which take memory.
const MAX_MORE_MATCHES: usize = 20_000;

const TOO_MANY_MATCHES: &str = "More than 20,000 series match one another.";

/// Whether an expression may leave out a series whose data is there.
fn leaves_series_out(expr: &RichPromExpr) -> bool {
    match expr {
        RichPromExpr::Number(_)
        | RichPromExpr::String(_)
        | RichPromExpr::VectorSelector(_)
        | RichPromExpr::MatrixSelector { .. } => false,
        RichPromExpr::Subquery { expr, .. } | RichPromExpr::UnaryNeg(expr) => {
            leaves_series_out(expr)
        }
        RichPromExpr::Call { name, args } => {
            asks_what_is_absent(name)
                || name.eq_ignore_ascii_case("clamp")
                || args.iter().any(leaves_series_out)
        }
        RichPromExpr::Aggregation {
            op, param, expr, ..
        } => {
            matches!(
                op,
                PromAggOp::Topk | PromAggOp::Bottomk | PromAggOp::CountValues
            ) || param.as_deref().is_some_and(leaves_series_out)
                || leaves_series_out(expr)
        }
        RichPromExpr::Binary {
            op,
            return_bool,
            lhs,
            rhs,
            ..
        } => {
            is_set_operator(*op)
                || (op.is_comparison() && !return_bool)
                || leaves_series_out(lhs)
                || leaves_series_out(rhs)
        }
    }
}

/// Whether a function answers where there is no data, and nothing where there is.
fn asks_what_is_absent(function: &str) -> bool {
    ["absent", "absent_over_time"]
        .iter()
        .any(|name| function.eq_ignore_ascii_case(name))
}

fn has_sample_at(samples: &[SamplePoint], ts_ms: i64) -> bool {
    let place = samples.binary_search_by_key(&ts_ms, |sample| sample.ts_ms);
    place.is_ok()
}

/// Leaves of `series` the samples at the steps at which `number` is known.
fn keep_where_known(series: &mut Vec<EvalSeries>, number: &[SamplePoint]) {
    change_values(series, |sample| {
        let is_known = !scalar_at(number, sample.ts_ms).is_nan();
        is_known.then_some(sample.value)
    });
}

/// `value` without the steps `unknown_at`.
fn without(value: EvalValue, unknown_at: &BTreeSet<i64>) -> EvalValue {
    match value {
        EvalValue::Vector(mut series) if !unknown_at.is_empty() => {
            change_values(&mut series, |sample| {
                let is_known = !unknown_at.contains(&sample.ts_ms);
                is_known.then_some(sample.value)
            });
            EvalValue::Vector(series)
        }
        value => value,
    }
}

/// One series for all that have the same labels, as those on both sides of an `or` may: it is
/// there when each of them is. Which of them the expression returned, only their values say.
pub(super) fn together(value: EvalValue) -> EvalValue {
    let series = match value {
        EvalValue::Vector(series) => series,
        value => return value,
    };
    let mut first: HashMap<&LabelMap, usize> = HashMap::with_capacity(series.len());
    let mut places = Vec::with_capacity(series.len());
    for (place, one) in series.iter().enumerate() {
        places.push(*first.entry(&one.labels).or_insert(place));
    }
    if first.len() == series.len() {
        return EvalValue::Vector(series);
    }
    let mut distinct: BTreeMap<usize, EvalSeries> = BTreeMap::new();
    for (place, one) in places.into_iter().zip(series) {
        match distinct.entry(place) {
            btree_map::Entry::Vacant(free) => {
                free.insert(one);
            }
            btree_map::Entry::Occupied(mut same) => {
                let samples = &mut same.get_mut().samples;
                samples.retain(|sample| has_sample_at(&one.samples, sample.ts_ms));
            }
        }
    }
    EvalValue::Vector(distinct.into_values().collect())
}

/// `absent` and `absent_over_time` at each step: they ask whether there is data, and that is
/// known in any case.
fn known_at_each_step(call: Call<'_>) -> EvalValue {
    let labels = match call.args.first() {
        Some(
            RichPromExpr::VectorSelector(picked)
            | RichPromExpr::MatrixSelector {
                selector: picked, ..
            },
        ) => absent_labels_from_selector(&picked.selector),
        _ => LabelMap::new(),
    };
    absent(&[], labels, call.steps)
}

impl Evaluation<'_> {
    /// For each of `answered`, which the expression answers at `steps`: the steps at which it did
    /// not return it, although the data was there that it is worked out from.
    pub(in crate::promql_loki) fn not_returned(
        mut self,
        answered: &[EvalSeries],
        steps: &[i64],
    ) -> Result<Vec<Vec<i64>>, PromEvalError> {
        let mut not_returned = vec![Vec::new(); answered.len()];
        let is_whole = |series: &EvalSeries| series.samples.len() == steps.len();
        if answered.iter().all(is_whole) || !leaves_series_out(self.expr) {
            return Ok(not_returned);
        }
        self.asks_for_data = true;
        self.steps_at_once = self.steps_at_once.saturating_mul(MORE_AT_ONCE);
        let places: HashMap<&LabelMap, usize> = answered
            .iter()
            .enumerate()
            .map(|(place, series)| (&series.labels, place))
            .collect();
        for steps in steps.chunks(self.steps_at_once) {
            // One number is there at each step.
            let EvalValue::Vector(there) = self.value(self.expr, steps)? else {
                break;
            };
            for series in there {
                let Some(&place) = places.get(&series.labels) else {
                    continue;
                };
                let returned = &answered[place].samples;
                let times = series.samples.iter().map(|sample| sample.ts_ms);
                not_returned[place].extend(times.filter(|ts_ms| !has_sample_at(returned, *ts_ms)));
            }
        }
        Ok(not_returned)
    }

    /// When there is data for what `op` makes of `input`.
    pub(super) fn data_of_aggregation(
        &mut self,
        op: PromAggOp,
        grouping: Option<&Grouping>,
        parameter: Option<&RichPromExpr>,
        input: EvalValue,
        steps: &[i64],
    ) -> Result<EvalValue, PromEvalError> {
        let (op, parameter) = match op {
            // Every series they rank.
            PromAggOp::Topk | PromAggOp::Bottomk => return Ok(input),
            // Without the label it makes of the values: nobody knows which of them there might
            // have been.
            PromAggOp::CountValues => (PromAggOp::Group, None),
            op => (op, parameter),
        };
        let before = std::mem::take(&mut self.unknown_at);
        let value = self.aggregated(op, grouping, parameter, input, steps)?;
        let unknown_at = std::mem::replace(&mut self.unknown_at, before);
        Ok(without(value, &unknown_at))
    }

    /// When there is data for what a function answers.
    pub(super) fn data_of_call(&mut self, call: Call<'_>) -> Result<EvalValue, PromEvalError> {
        if asks_what_is_absent(call.name) {
            return Ok(known_at_each_step(call));
        }
        if call.name.eq_ignore_ascii_case("scalar") {
            return self.data_of_scalar(call);
        }
        let before = std::mem::take(&mut self.unknown_at);
        let value = self.call(call)?;
        let unknown_at = std::mem::replace(&mut self.unknown_at, before);
        Ok(without(value, &unknown_at))
    }

    /// `scalar` is known where there are series. Several of them make no number, whatever they
    /// are.
    fn data_of_scalar(&mut self, call: Call<'_>) -> Result<EvalValue, PromEvalError> {
        let mut is_there = vec![false; call.steps.len()];
        for series in self.vector(call, 0)? {
            for_each_sample(&series, call.steps, |step, _| is_there[step] = true);
        }
        let samples = call.steps.iter().zip(is_there);
        let samples = samples.map(|(&ts_ms, is_there)| SamplePoint {
            ts_ms,
            value: if is_there { KNOWN } else { f64::NAN },
        });
        Ok(EvalValue::Scalar(samples.collect()))
    }

    /// Takes down where a number is not known that a function or an aggregation takes.
    pub(super) fn note_unknown(&mut self, number: &[SamplePoint]) {
        if self.asks_for_data {
            let unknown = number.iter().filter(|sample| sample.value.is_nan());
            self.unknown_at.extend(unknown.map(|sample| sample.ts_ms));
        }
    }
}

impl Operator<'_> {
    /// When there is data for what it makes of two values, given when there is for each of them.
    pub(super) fn data(
        self,
        left: EvalValue,
        right: EvalValue,
        steps: &[i64],
    ) -> Result<EvalValue, PromEvalError> {
        use EvalValue::{Scalar, Vector};
        Ok(match (self.op, left, right) {
            (BinaryOp::And, Vector(left), Vector(right)) => Vector(self.picked(left, right, steps)),
            // What would have taken a series out of the left side is not asked for: without it the
            // series is returned.
            (BinaryOp::Unless, Vector(left), Vector(_)) => Vector(left),
            (BinaryOp::Or, Vector(mut left), Vector(right)) => {
                left.extend(right);
                Vector(left)
            }
            // It refuses them.
            (op, left, right) if is_set_operator(op) => return self.answer(left, right, steps),
            (_, Vector(left), Vector(right)) => Vector(self.both_there(left, right, steps)?),
            (_, Vector(mut series), Scalar(number)) | (_, Scalar(number), Vector(mut series)) => {
                if !self.keeps_name() {
                    drop_names(&mut series);
                }
                keep_where_known(&mut series, &number);
                Vector(series)
            }
            (_, Scalar(mut left), Scalar(right)) => {
                for (left, right) in left.iter_mut().zip(right) {
                    let is_known = !left.value.is_nan() && !right.value.is_nan();
                    left.value = if is_known { KNOWN } else { f64::NAN };
                }
                Scalar(left)
            }
            (_, left, right) => return self.answer(left, right, steps),
        })
    }

    /// Each series that may come of two that match, at the steps at which both are there. Where a
    /// side has one for each series of the other, several may match here: which of them a
    /// comparison leaves, only the values say.
    fn both_there(
        self,
        left: Vec<EvalSeries>,
        right: Vec<EvalSeries>,
        steps: &[i64],
    ) -> Result<Vec<EvalSeries>, PromEvalError> {
        let cardinality = self.matching.map(|matching| &matching.cardinality);
        let (mut all, one, included) = match cardinality {
            Some(MatchCardinality::OneToMany(labels)) => (right, left, Some(labels)),
            Some(MatchCardinality::ManyToOne(labels)) => (left, right, Some(labels)),
            None | Some(MatchCardinality::OneToOne) => (left, right, None),
        };
        let first_one = all.len();
        all.extend(one);
        // The first of those that bring the same labels stands for them all.
        let mut first_with: HashMap<Vec<(&String, &String)>, usize> = HashMap::new();
        let stands_for: Vec<usize> = (first_one..all.len())
            .map(|place| {
                let included = included.into_iter();
                let brought = included.flat_map(|names| labels_to_bring(names, &all[place].labels));
                *first_with.entry(brought.collect()).or_insert(place)
            })
            .collect();

        let most = first_one + MAX_MORE_MATCHES;
        let mut made = Vec::new();
        let mut groups = GroupedSeries::of(&all, steps, |labels| self.compared_labels(labels));
        while let Some((_, at_steps)) = groups.next_group() {
            // By the places of the two that match.
            let mut there: BTreeMap<(usize, usize), Vec<SamplePoint>> = BTreeMap::new();
            for (&ts_ms, values) in steps.iter().zip(at_steps) {
                let of_many = values.partition_point(|(place, _)| *place < first_one);
                let (many, one) = values.split_at(of_many);
                let one = one.iter().map(|(place, _)| stands_for[place - first_one]);
                let one: BTreeSet<usize> = one.collect();
                if made.len() + there.len().max(many.len() * one.len()) > most {
                    return Err(PromEvalError::Execution(TOO_MANY_MATCHES.to_string()));
                }
                for &(place, value) in many {
                    for &partner in &one {
                        let samples = there.entry((place, partner)).or_default();
                        samples.push(SamplePoint { ts_ms, value });
                    }
                }
            }
            for ((place, partner), samples) in there {
                let labels = self.result_labels(&all[place].labels, &all[partner].labels)?;
                made.push(EvalSeries { labels, samples });
            }
        }
        Ok(made)
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    const MINUTE_MS: i64 = 60_000;

    /// What some metrics are at five minutes, `-` where they have no data then.
    const METRICS: [&str; 16] = [
        r#"cpu{host="web-1"} 9 9 2 9 9"#,
        r#"cpu{host="web-2"} 9 - 9 3 -"#,
        r#"cpu{host="web-3"} 9 9 9 9 9"#,
        r#"limit{host="web-1"} 5 5 5 5 5"#,
        r#"limit{host="web-2"} 5 5 5 - 5"#,
        r#"limit{host="web-3"} 5 10 5 5 5"#,
        r#"load{host="web-1"} 1 5 1 5 -"#,
        r#"load{host="web-2"} 2 2 2 2 2"#,
        r#"deploys{host="web-1"} 1 1 1 2 2"#,
        r#"deploys{host="web-3"} 1 1 1 1 -"#,
        r#"maintenance{host="web-3"} 0 1 1 0 -"#,
        r#"idle{host="web-1"} 1 0 1 1 1"#,
        r#"placed{host="web-1", node="a"} 1 1 0 0 1"#,
        r#"placed{host="web-1", node="b"} 0 0 1 1 -"#,
        r#"up{job="kubelet"} - 1 1 - -"#,
        r#"lowest{} 5 5 - 5 5"#,
    ];

    fn steps() -> [i64; 5] {
        [0, 1, 2, 3, 4].map(|minute| minute * MINUTE_MS)
    }

    /// A series that has a value at each minute from the first on, or none.
    fn raw_series(labels: LabelMap, values: impl Iterator<Item = Option<f64>>) -> RawSeries {
        let samples = values.zip(0..).filter_map(|(value, minute)| {
            let ts_ms = minute * MINUTE_MS;
            value.map(|value| SamplePoint { ts_ms, value })
        });
        RawSeries {
            labels,
            samples: samples.collect(),
            stale_timestamps_ms: Vec::new(),
        }
    }

    fn metrics() -> Result<SeriesBySelector, String> {
        let mut by_name: BTreeMap<String, Vec<RawSeries>> = BTreeMap::new();
        for metric in METRICS {
            let (selector, values) = metric.split_at(metric.find('}').ok_or(metric)? + 1);
            let RichPromExpr::VectorSelector(selector) = parse_promql_rich(selector)? else {
                return Err(format!("{metric} is no selector"));
            };
            let name = selector.selector.metric_name.ok_or(metric)?;
            let matchers = selector.selector.matchers.into_iter();
            let mut labels: LabelMap = matchers.map(|label| (label.name, label.value)).collect();
            labels.insert(METRIC_NAME_LABEL.to_string(), name.clone());
            let values = values.split_whitespace().map(|value| value.parse().ok());
            let series = raw_series(labels, values);
            by_name.entry(name).or_default().push(series);
        }
        Ok(SeriesBySelector::named(by_name))
    }

    /// The labels of each series that `query` did not return at some minute although its data was
    /// there, and those minutes.
    fn not_returned(query: &str, series: &SeriesBySelector) -> Result<Vec<String>, String> {
        let expr = parse_promql_rich(query)?;
        let time = WorkTime::of(Duration::from_secs(30), Arc::default());
        let steps = steps();
        // A sample stands for its own minute only.
        let evaluation =
            || Evaluation::of(&expr, series, (0, 4 * MINUTE_MS), &time).looking_back(1);
        let written = |error: PromEvalError| format!("{query}: {error}");
        let answered = evaluation().over(&steps).map_err(written)?;
        let not_returned = evaluation().not_returned(&answered, &steps);
        let told = answered.iter().zip(not_returned.map_err(written)?);
        let told = told.filter(|(_, times)| !times.is_empty());
        Ok(told
            .map(|(series, times)| {
                let labels = series.labels.iter();
                let labels = labels.filter(|(name, _)| *name != METRIC_NAME_LABEL);
                let labels: Vec<&str> = labels.map(|(_, value)| value.as_str()).collect();
                let minutes = times.iter().map(|time| (time / MINUTE_MS).to_string());
                let minutes: Vec<String> = minutes.collect();
                format!("{}: {}", labels.join(" "), minutes.join(" "))
            })
            .collect())
    }

    /// What Prometheus ends the `for:` of a rule at, and what it cannot know.
    #[test]
    fn a_series_is_not_returned_when_its_data_was_there_and_the_expression_did_not_hold(
    ) -> Result<(), String> {
        let series = metrics()?;
        for (query, expected) in [
            // Its gaps are all there is to say of it.
            ("cpu", &[][..]),
            ("cpu > 5", &["web-1: 2", "web-2: 3"]),
            // As an imported rule marks each series that its expression returns.
            ("(cpu > 5) * 0 + 1", &["web-1: 2", "web-2: 3"]),
            ("-(5 < cpu)", &["web-1: 2", "web-2: 3"]),
            ("cpu > bool 5", &[]),
            // There was no limit in the minute in which web-2 was at 3.
            ("cpu > limit", &["web-1: 2", "web-3: 1"]),
            ("cpu > on (host) limit", &["web-1: 2", "web-3: 1"]),
            ("cpu > 5 and changes(deploys[2m]) == 0", &["web-1: 2 3"]),
            (
                "cpu > 5 unless on (host) maintenance == 1",
                &["web-1: 2", "web-2: 3", "web-3: 1 2"],
            ),
            (
                "cpu > 5 and on () (vector(time()) % 120 == 0)",
                &["web-1: 1 2 3", "web-2: 3", "web-3: 1 3"],
            ),
            ("absent(up)", &[": 1 2"]),
            ("absent_over_time(up[2m])", &[": 1 2 3"]),
            ("topk(1, load)", &["web-1: 0 2", "web-2: 1 3"]),
            // In the minutes 1 and 4 the one side of web-2 has no data that it has in others.
            (
                "max by (host) (cpu) > 5 or max by (host) (load) > 4",
                &["web-1: 2", "web-2: 3"],
            ),
            ("count(cpu < 5)", &[": 0 1 4"]),
            // Nobody knows what values there might have been.
            (r#"count_values("limit", limit)"#, &[]),
            (r#"count(count_values("limit", limit)) > 1"#, &[": 0 2 3 4"]),
            (
                "cpu * on (host) group_left (node) (placed == 1)",
                &["web-1 a: 2 3", "web-1 b: 0 1"],
            ),
            // In minute 2 there is no number to compare with.
            ("cpu > scalar(lowest)", &["web-2: 3"]),
            ("clamp_min(cpu, scalar(lowest)) > 5", &["web-2: 3"]),
            // Nothing divided by nothing is no number, and more than none.
            ("idle / idle > 0", &["web-1: 1"]),
            ("max_over_time((cpu > 5)[2m:1m])", &["web-2: 4"]),
        ] {
            assert_eq!(not_returned(query, &series)?, expected, "{query}");
        }
        Ok(())
    }

    /// Each of many series with each of those that may match it has labels of its own, which take
    /// memory.
    #[test]
    fn a_match_of_too_many_series_is_refused() -> Result<(), String> {
        let two_hundred = |name: &str, label: &str, value_of: fn(usize) -> f64| {
            let series = (0..200).map(|number| {
                let labels = [
                    (METRIC_NAME_LABEL.to_string(), name.to_string()),
                    (label.to_string(), number.to_string()),
                ];
                let values = [Some(value_of(number)), Some(0.0)];
                raw_series(labels.into(), values.into_iter())
            });
            (name.to_string(), series.collect::<Vec<RawSeries>>())
        };
        let series = SeriesBySelector::named(
            [
                two_hundred("pods", "pod", |_| 1.0),
                two_hundred("chosen", "node", |number| f64::from(u8::from(number == 0))),
            ]
            .into(),
        );
        let query = "pods * on () group_left (node) (chosen == 1)";
        let refused = not_returned(query, &series);
        assert_eq!(refused, Err(format!("{query}: {TOO_MANY_MATCHES}")));
        Ok(())
    }

    /// Of the labels that `group_left` names, those a series has are remembered of it, and no place
    /// for each of the others: for a thousand series and a hundred thousand labels they take 2 GB.
    #[cfg(target_os = "linux")]
    #[test]
    fn labels_that_are_brought_from_no_series_take_no_memory(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let thousand = |name: &str, values: [f64; 2]| {
            let series = (0..1_000).map(|host| {
                let labels = [
                    (METRIC_NAME_LABEL.to_string(), name.to_string()),
                    ("host".to_string(), host.to_string()),
                    ("version".to_string(), format!("1.{host}")),
                ];
                raw_series(labels.into(), values.into_iter().map(Some))
            });
            (name.to_string(), series.collect::<Vec<RawSeries>>())
        };
        let series = [thousand("cpu", [1.0, 3.0]), thousand("node", [2.0, 2.0])];
        let series = SeriesBySelector::named(series.into());
        let names: Vec<String> = (0..100_000).map(|place| format!("n{place}")).collect();
        let names = names.join(",");
        let before = ou_testkit::most_memory_kb()?;
        let query = format!("cpu > on (host) group_left (version, {names}) node");
        let not_returned = not_returned(&query, &series)?;
        assert_eq!(not_returned.len(), 1_000);
        assert_eq!(not_returned[0], "0 1.0: 0");
        let taken = ou_testkit::most_memory_kb()? - before;
        assert!(taken < 300_000, "{taken} kB");
        Ok(())
    }

    /// As deep as the parser lets an expression be, on a stack as small as a thread of the
    /// server's has.
    #[tokio::test]
    async fn the_deepest_expression_is_asked_when_its_data_was_there() -> Result<(), String> {
        let depth = MAX_PROMQL_DEPTH - 3;
        let (before, after) = ("clamp(".repeat(depth), ", 0, 9)".repeat(depth));
        let expr = parse_promql_rich(&format!("{before}cpu > 5{after}"))?;
        let series = metrics()?;
        let not_returned = work_out(move |time| {
            let evaluation =
                || Evaluation::of(&expr, &series, (0, 4 * MINUTE_MS), time).looking_back(1);
            let answered = evaluation().over(&steps())?;
            evaluation().not_returned(&answered, &steps())
        });
        let not_returned = not_returned.await.map_err(|error| error.to_string())?;
        assert_eq!(not_returned[0], [2 * MINUTE_MS]);
        Ok(())
    }
}
