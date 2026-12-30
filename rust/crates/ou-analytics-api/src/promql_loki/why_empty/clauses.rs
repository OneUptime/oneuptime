//! The labels a query names beside its selectors: those it groups series by or joins them on,
//! copies from one side of a join to the other, or reads in a function. Prometheus takes one that
//! is not there for empty, so a join on it finds nothing, and nothing says why.
//!
//! What is left out, by `without`, `ignoring` or `!=`, does not have to be there.

use std::collections::BTreeSet;

use super::wording::labels_not_of;
use super::Reason;
use crate::promql_loki::metric_names::METRIC_NAME_LABEL;
use crate::promql_loki::promql_parser::{
    BinaryOp, Grouping, MatchCardinality, PromAggOp, RichPromExpr, VectorSelector,
};

/// A metric that a selector of a query picks.
#[derive(Debug)]
pub(super) struct Picked<'a> {
    pub(super) selector: &'a VectorSelector,
    pub(super) metric: &'a str,
    /// The labels of its series, where all of them are known.
    pub(super) labels: Option<&'a BTreeSet<String>>,
}

/// The reasons that `expr` names labels its metrics do not have, one for each metric. `picked` is
/// what its selectors pick.
pub(super) fn labels_not_there(expr: &RichPromExpr, picked: &[Picked<'_>]) -> Vec<Reason> {
    let mut clauses = Clauses {
        picked,
        missing: Vec::new(),
    };
    clauses.part(expr);
    let missing = clauses.missing.into_iter();
    missing
        .map(|of| labels_not_of(of.metric, of.missing, of.labels))
        .collect()
}

/// The labels a query names that a metric does not have.
struct NotOf<'a> {
    metric: &'a str,
    labels: &'a BTreeSet<String>,
    missing: Vec<String>,
}

struct Clauses<'a> {
    picked: &'a [Picked<'a>],
    missing: Vec<NotOf<'a>>,
}

/// What the series of a part of a query are made of.
struct Part<'a> {
    /// The first metric in it, and its labels.
    metric: Option<(&'a str, &'a BTreeSet<String>)>,
    /// Those any of its metrics has, and those its functions write. None where that is not known.
    labels: Option<BTreeSet<&'a str>>,
}

impl<'a> Part<'a> {
    /// A number, which has no labels.
    const NUMBER: Self = Self {
        metric: None,
        labels: Some(BTreeSet::new()),
    };
    const NOT_KNOWN: Self = Self {
        metric: None,
        labels: None,
    };

    fn and(self, other: Self) -> Self {
        let labels = self.labels.zip(other.labels);
        Self {
            metric: self.metric.or(other.metric),
            labels: labels.map(|(mut labels, others)| {
                labels.extend(others);
                labels
            }),
        }
    }

    fn with(mut self, written: Option<&'a str>) -> Self {
        if let Some(labels) = &mut self.labels {
            labels.extend(written);
        }
        self
    }
}

impl<'a> Clauses<'a> {
    /// What the series of `expr` are made of, once the labels named in it were looked for.
    fn part(&mut self, expr: &'a RichPromExpr) -> Part<'a> {
        match expr {
            RichPromExpr::VectorSelector(picked)
            | RichPromExpr::MatrixSelector {
                selector: picked, ..
            } => self.of_selector(&picked.selector),
            RichPromExpr::Number(_) | RichPromExpr::String(_) => Part::NUMBER,
            RichPromExpr::Subquery { expr, .. } | RichPromExpr::UnaryNeg(expr) => self.part(expr),
            RichPromExpr::Call { name, args } => self.of_call(name, args),
            RichPromExpr::Aggregation {
                op,
                grouping,
                param,
                expr,
            } => {
                let param = param.as_deref();
                if let Some(param) = param {
                    self.part(param);
                }
                let part = self.part(expr);
                if let Some(Grouping::By(labels)) = grouping {
                    self.look_for(labels.iter().map(String::as_str), &part);
                }
                let counted = param.filter(|_| *op == PromAggOp::CountValues);
                part.with(counted.and_then(text))
            }
            RichPromExpr::Binary {
                op,
                matching,
                lhs,
                rhs,
                ..
            } => {
                let left = self.part(lhs);
                // What `unless` takes away does not have to be there.
                let is_left_out = *op == BinaryOp::Unless;
                let right = if is_left_out {
                    Part::NOT_KNOWN
                } else {
                    self.part(rhs)
                };
                if let Some(matching) = matching {
                    let joined_on = matching.labels.iter().map(String::as_str);
                    if matching.on {
                        self.look_for(joined_on.clone(), &left);
                        self.look_for(joined_on, &right);
                    }
                    match &matching.cardinality {
                        MatchCardinality::OneToOne => {}
                        MatchCardinality::ManyToOne(copied) => {
                            self.look_for(copied.iter().map(String::as_str), &right);
                        }
                        MatchCardinality::OneToMany(copied) => {
                            self.look_for(copied.iter().map(String::as_str), &left);
                        }
                    }
                }
                if is_left_out {
                    left
                } else {
                    left.and(right)
                }
            }
        }
    }

    fn of_selector(&self, selector: &VectorSelector) -> Part<'a> {
        let picked = self.picked.iter().find(|of| of.selector == selector);
        let Some((metric, labels)) = picked.and_then(|of| Some((of.metric, of.labels?))) else {
            return Part::NOT_KNOWN;
        };
        Part {
            metric: Some((metric, labels)),
            labels: Some(labels.iter().map(String::as_str).collect()),
        }
    }

    fn of_call(&mut self, name: &str, args: &'a [RichPromExpr]) -> Part<'a> {
        // Which of its arguments are labels it reads, and which is one it writes.
        let (read, written) = match name {
            // Its labels are those it is asked about.
            "absent" | "absent_over_time" => return Part::NOT_KNOWN,
            "label_replace" => (args.get(3..4), args.get(1)),
            "label_join" => (args.get(3..), args.get(1)),
            "sort_by_label" | "sort_by_label_desc" => (args.get(1..), None),
            _ => (None, None),
        };
        let mut part = Part::NUMBER;
        for arg in args {
            part = part.and(self.part(arg));
        }
        let read = read.unwrap_or_default().iter().filter_map(text);
        self.look_for(read.filter(|label| !label.is_empty()), &part);
        part.with(written.and_then(text))
    }

    /// Notes those of `labels` that no series of `part` has.
    fn look_for(&mut self, labels: impl Iterator<Item = &'a str>, part: &Part<'a>) {
        let (Some((metric, own)), Some(known)) = (part.metric, &part.labels) else {
            return;
        };
        for label in labels {
            if label == METRIC_NAME_LABEL || known.contains(label) {
                continue;
            }
            let of_metric = self.missing.iter_mut().find(|of| of.metric == metric);
            match of_metric {
                Some(of) if of.missing.iter().any(|missing| missing == label) => {}
                Some(of) => of.missing.push(label.to_string()),
                None => self.missing.push(NotOf {
                    metric,
                    labels: own,
                    missing: vec![label.to_string()],
                }),
            }
        }
    }
}

fn text(expr: &RichPromExpr) -> Option<&str> {
    match expr {
        RichPromExpr::String(text) => Some(text),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::promql_loki::parse_promql_rich;

    type TestResult = Result<(), Box<dyn std::error::Error>>;
    type NotThere = (String, Vec<String>);

    /// The labels that `query` names and its metrics do not have, by metric. `requests` have a job
    /// and a route, `buckets` those and `le`, `info` a job and a version, and of `many` not all
    /// points were read.
    fn not_there(query: &str) -> Result<Vec<NotThere>, Box<dyn std::error::Error>> {
        let labels = |labels: &[&str]| -> BTreeSet<String> {
            labels.iter().map(ToString::to_string).collect()
        };
        let metrics = [
            ("requests", Some(labels(&["job", "route"]))),
            ("buckets", Some(labels(&["job", "le", "route"]))),
            ("info", Some(labels(&["job", "version"]))),
            ("many", None),
        ];
        let selectors: Vec<VectorSelector> = metrics
            .iter()
            .map(|(metric, _)| match parse_promql_rich(metric)? {
                RichPromExpr::VectorSelector(picked) => Ok(picked.selector),
                other => Err(format!("{metric} is no selector but {other:?}")),
            })
            .collect::<Result<_, _>>()?;
        let picked: Vec<Picked<'_>> = metrics
            .iter()
            .zip(&selectors)
            .map(|((metric, labels), selector)| Picked {
                selector,
                metric,
                labels: labels.as_ref(),
            })
            .collect();
        let expr = parse_promql_rich(query)?;
        labels_not_there(&expr, &picked)
            .into_iter()
            .map(|reason| match reason {
                Reason::MissingLabels {
                    metric, missing, ..
                } => Ok((metric, missing)),
                other => Err(format!("{query}: {other:?}").into()),
            })
            .collect()
    }

    #[test]
    fn a_label_that_is_named_beside_a_selector_has_to_be_there() -> TestResult {
        for (query, told) in [
            // Grouped by it.
            (
                "sum by (rout) (rate(requests[5m])) > 9",
                vec![("requests", vec!["rout"])],
            ),
            (
                "topk by (zone, job, region) (3, requests)",
                vec![("requests", vec!["zone", "region"])],
            ),
            (
                "histogram_quantile(0.9, sum by (le) (rate(requests[5m])))",
                vec![("requests", vec!["le"])],
            ),
            // Joined on it: each side has to have it.
            (
                "requests * on (job, route) info",
                vec![("info", vec!["route"])],
            ),
            (
                "requests and on (version) info",
                vec![("requests", vec!["version"])],
            ),
            (
                "requests / on (zone) sum by (zone) (info)",
                vec![("info", vec!["zone"]), ("requests", vec!["zone"])],
            ),
            // Copied from the side that has one series for many of the other.
            (
                "requests * on (job) group_left (versoin) info",
                vec![("info", vec!["versoin"])],
            ),
            (
                "info * on (job) group_right (versoin) requests",
                vec![("info", vec!["versoin"])],
            ),
            // Read by a function.
            (
                r#"label_replace(requests, "path", "$1", "rout", "/(.*)")"#,
                vec![("requests", vec!["rout"])],
            ),
            (
                r#"label_join(requests, "both", "-", "job", "rout", "zone")"#,
                vec![("requests", vec!["rout", "zone"])],
            ),
            (
                r#"sort_by_label(requests, "rout")"#,
                vec![("requests", vec!["rout"])],
            ),
            // Wherever it stands, and once.
            (
                "max_over_time((-(sum by (rout) (requests)))[5m:1m]) > on (rout) (requests - 1)",
                vec![("requests", vec!["rout"])],
            ),
        ] {
            let told: Vec<(String, Vec<String>)> = told
                .into_iter()
                .map(|(metric, labels)| {
                    let labels = labels.iter().map(ToString::to_string).collect();
                    (metric.to_string(), labels)
                })
                .collect();
            assert_eq!(not_there(query)?, told, "{query}");
        }
        Ok(())
    }

    #[test]
    fn nothing_is_told_of_a_label_that_is_there_or_may_be() -> TestResult {
        for query in [
            "sum by (job, route) (requests)",
            "count by (__name__, job) (requests)",
            "sum by (le, job) (rate(buckets[5m]))",
            "requests * on (job) group_left (version) info",
            // A function writes it.
            r#"sum by (path) (label_replace(requests, "path", "$1", "route", "/(.*)"))"#,
            r#"label_join(requests, "id", "-", "job", "route") / on (id) label_join(info, "id", "", "job")"#,
            r#"sum by (value) (count_values("value", requests))"#,
            // One of the metrics below has it.
            "sum by (version, route) (requests or info)",
            // Written for no label at all.
            r#"label_replace(requests, "kind", "web", "", "")"#,
            "requests or on () vector(0)",
            // What is left out may be missing.
            "sum without (zone) (requests) / ignoring (zone, region) info",
            // So may what is taken away, and what is asked whether it is there.
            "requests unless on (job) sum by (zone) (info)",
            "absent(sum by (zone) (info))",
            "sum by (zone) (absent(info))",
            // Not all of its points were read, or it was not looked at.
            "sum by (zone) (many)",
            "requests * on (job) group_left (zone) (many + info)",
            "sum by (zone) (another)",
            // A number has no labels to look for.
            "requests * on (job) group_left (zone) vector(1)",
        ] {
            let told = not_there(query)?;
            assert!(told.is_empty(), "{query}: {told:?}");
        }
        Ok(())
    }
}
