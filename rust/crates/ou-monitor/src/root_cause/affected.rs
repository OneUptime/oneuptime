//! The resources a criteria is about, the worst first (`getPlatformAffectedRows`): the series that
//! met it, or, where all of them were judged together, those whose own values it is met by.

use super::entry::{names_something, Entry, Listing};
use super::identity::Identity;
use super::list::{affected, bold, codes, joined, listed};
use super::Platform;
use crate::criteria::filter_type;
use crate::criteria_types::compared::{
    conditions_on_metrics, is_past, limit_of, stored_text, ComparedMetric,
};
use crate::json::{items, truthy};
use crate::metric_eval::convert_metric_unit;
use crate::metric_value::metric_value_text;
use crate::packed_series::{unpacked, METRIC_SERIES};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use serde_json::{Map, Value};
use std::cmp::Ordering;

/// What the rows of a query say of one resource.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Measured {
    pub(super) resource: Identity,
    pub(super) lowest: f64,
    pub(super) highest: f64,
}

/// A series that met the criteria.
pub(super) struct MetSeries<'a> {
    pub(super) labels: &'a Map<String, Value>,
    /// What each condition it met compared, in their order.
    pub(super) compared: Vec<ComparedMetric>,
    /// The resource one of its rows is of.
    pub(super) of_a_row: Option<&'a Identity>,
}

/// A resource of the list.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Affected {
    pub(super) resource: Identity,
    /// The labels of a series that name no resource.
    labels: Option<Vec<(String, String)>>,
    /// `None` for a series that sent nothing.
    value: Option<f64>,
    /// The value as it is written.
    pub(super) text: String,
    /// What the value is of, when that is not what the list is about.
    note: Option<MarkdownText>,
}

/// Which values a criteria is about (`getAffectedResourceBreachPredicate`).
pub(super) struct Breach<'a> {
    /// The type and the threshold of each condition on a metric.
    conditions: Vec<(&'a str, f64)>,
    fires: Fires,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fires {
    /// When the metric falls: a node that is not ready reports 0.
    WhenLow,
    WhenHigh,
    /// When it has one exact value: the phase of a pod.
    AtAValue,
    /// By conditions that say nothing of a single resource: all with anything to count are named.
    Otherwise,
}

impl<'a> Breach<'a> {
    pub(super) fn of(platform: Platform, criteria: &'a Map<String, Value>) -> Self {
        let conditions = conditions_on_metrics(criteria);
        let conditions: Vec<(&str, f64)> =
            conditions.filter_map(|(_, one)| limit_of(one)).collect();
        let opens = ["createIncidents", "createAlerts"]
            .iter()
            .any(|opens| truthy(criteria.get(*opens)));
        // The other platforms' criteria for a 0 say that something recovered, and so do those of
        // Kubernetes that open nothing.
        let fires_at_floor = opens && platform == Platform::Kubernetes;
        let all = |is_so: &dyn Fn(&str, f64) -> bool| {
            conditions
                .iter()
                .all(|(filter_type, threshold)| is_so(filter_type, *threshold))
        };
        let fires = if conditions.is_empty() {
            Fires::Otherwise
        } else if all(&|filter_type, threshold| match filter_type {
            filter_type::LESS_THAN | filter_type::LESS_THAN_OR_EQUAL_TO => true,
            filter_type::EQUAL_TO => fires_at_floor && threshold <= 0.0,
            _ => false,
        }) {
            Fires::WhenLow
        } else if opens && all(&|of, threshold| of == filter_type::EQUAL_TO && threshold > 0.0) {
            Fires::AtAValue
        } else if all(&|filter_type, _| {
            matches!(
                filter_type,
                filter_type::GREATER_THAN | filter_type::GREATER_THAN_OR_EQUAL_TO
            )
        }) {
            Fires::WhenHigh
        } else {
            Fires::Otherwise
        };
        Self { conditions, fires }
    }

    pub(super) fn is_lowest_worst(&self) -> bool {
        self.fires == Fires::WhenLow
    }

    /// The values that the resources at one of them are listed for.
    pub(super) fn exact_values(&self) -> impl Iterator<Item = f64> + '_ {
        let at_a_value = self.fires == Fires::AtAValue;
        let conditions = self.conditions.iter().filter(move |_| at_a_value);
        conditions.map(|(_, threshold)| *threshold)
    }

    fn is_met_by(&self, value: f64) -> bool {
        let mut conditions = self.conditions.iter();
        conditions.any(|(filter_type, threshold)| is_past(value, *threshold, filter_type))
    }
}

/// The resources whose own values meet the criteria. The rows are in the unit their source writes,
/// the thresholds in the one that is compared.
pub(super) fn of_rows(
    compared: &ComparedMetric,
    breach: &Breach<'_>,
    rows: &[Measured],
) -> Vec<Affected> {
    let (native, unit) = (compared.native_unit.as_deref(), compared.unit.as_deref());
    let in_compared_unit = |value: f64| convert_metric_unit(value, native, unit);
    let those = |is_listed: &dyn Fn(f64) -> bool| -> Vec<Affected> {
        rows.iter()
            .filter_map(|row| {
                let takes_lowest = match breach.fires {
                    Fires::WhenLow => true,
                    Fires::AtAValue => !breach.is_met_by(in_compared_unit(row.highest)),
                    Fires::WhenHigh | Fires::Otherwise => false,
                };
                let value = if takes_lowest {
                    row.lowest
                } else {
                    row.highest
                };
                is_listed(in_compared_unit(value)).then(|| Affected {
                    resource: row.resource.clone(),
                    labels: None,
                    value: Some(value),
                    text: metric_value_text(value, native, compared.metric()),
                    note: None,
                })
            })
            .collect()
    };
    let has_any = |value: f64| value > 0.0;
    let mut affected = match breach.fires {
        Fires::Otherwise => those(&has_any),
        _ => those(&|value| breach.is_met_by(value)),
    };
    // A sum or an average over the resources can be past what no single one of them is.
    if affected.is_empty() && breach.fires == Fires::WhenHigh {
        affected = those(&has_any);
    }
    worst_first(&mut affected, breach.is_lowest_worst());
    affected
}

/// The series that met the criteria, each with what was compared of it. `compared` is what the
/// list is about.
pub(super) fn of_series(
    platform: Platform,
    compared: &ComparedMetric,
    breach: &Breach<'_>,
    series: &[MetSeries<'_>],
) -> Vec<Affected> {
    let is_lowest_worst = breach.is_lowest_worst();
    let mut affected: Vec<Affected> = series
        .iter()
        .map(|one| {
            let mut met = one.compared.iter();
            // A series that met only another condition is valued by that one, which is named.
            let own = met.find(|of| of.slot == compared.slot);
            let judged = own.or(one.compared.first());
            let note = judged
                .filter(|_| own.is_none())
                .map(|other| match &other.title {
                    Some(title) => FeedMarkdown::template(&["", ""], &[MarkdownArg::Text(title)]),
                    None => FeedMarkdown::code(&other.alias),
                });
            let value = judged.and_then(|judged| judged.worst(is_lowest_worst));
            let written = judged.zip(value).map(|(judged, value)| {
                metric_value_text(value, judged.unit.as_deref(), judged.metric())
            });
            let mut resource = Identity::read(platform, one.labels);
            if let Some(row) = one.of_a_row {
                resource = resource.completed_by(platform, row);
            }
            let labels = (!names_something(platform, &resource)).then(|| {
                let labels = one.labels.iter();
                let labels = labels.filter_map(|(label, value)| {
                    let label = label.strip_prefix("resource.").unwrap_or(label);
                    Some((label.to_string(), stored_text(value)?))
                });
                labels.collect::<Vec<_>>()
            });
            Affected {
                resource,
                labels: labels.filter(|labels| !labels.is_empty()),
                value,
                text: written.unwrap_or_else(|| "no data".to_string()),
                note,
            }
        })
        .collect();
    worst_first(&mut affected, is_lowest_worst);
    affected
}

/// The worst first; then what is valued by another condition, in another unit, as it came; a
/// series without a value last.
fn worst_first(affected: &mut [Affected], is_lowest_worst: bool) {
    let place = |one: &Affected| match (one.value, &one.note) {
        (None, _) => 2,
        (Some(_), Some(_)) => 1,
        (Some(_), None) => 0,
    };
    affected.sort_by(|one, other| {
        place(one).cmp(&place(other)).then_with(|| {
            let (Some(value), Some(of_other)) = (one.value, other.value) else {
                return Ordering::Equal;
            };
            match (place(one), is_lowest_worst) {
                (0, true) => value.total_cmp(&of_other),
                (0, false) => of_other.total_cmp(&value),
                _ => Ordering::Equal,
            }
        })
    });
}

impl Affected {
    /// Whether the entry says more than what the monitor watches.
    fn is_named(&self, platform: Platform) -> bool {
        self.labels.is_some() || names_something(platform, &self.resource)
    }

    /// Whether the value is one of the metric the list is about.
    pub(super) fn is_valued(&self) -> bool {
        self.value.is_some() && self.note.is_none()
    }

    fn entry(&self, listing: &Listing<'_>) -> Entry {
        let Some(labels) = &self.labels else {
            return listing.entry_of(&self.resource);
        };
        let labels: Vec<String> = labels
            .iter()
            .map(|(label, value)| format!("{label}={value}"))
            .collect();
        Entry::series(codes(labels.iter().map(String::as_str)))
    }

    fn value(&self) -> MarkdownText {
        let value = bold(&self.text);
        match &self.note {
            Some(note) => {
                let parts = [&value, note].map(MarkdownArg::Markdown);
                FeedMarkdown::template(&["", " (", ")"], &parts)
            }
            None => value,
        }
    }
}

/// The list of the affected resources; `None` when it would name nothing.
pub(super) fn list(listing: &Listing<'_>, affected_ones: &[Affected]) -> Option<MarkdownText> {
    let platform = listing.platform;
    let mut named = affected_ones.iter();
    let is_told = match platform {
        Platform::Kubernetes => !affected_ones.is_empty(),
        _ => named.any(|one| one.is_named(platform)),
    };
    let resources = listed(affected_ones).iter();
    let resources = resources.map(|one| (one.entry(listing), one.value()));
    let noun = match platform {
        Platform::DockerSwarm => ("Affected Tasks", "affected tasks"),
        _ => ("Affected Resources", "affected resources"),
    };
    is_told.then(|| affected(noun, resources.collect(), affected_ones.len()))
}

fn count_of_points(result: &Value) -> usize {
    items(result.get("data")).len()
}

/// How much was read, where no resource can be named.
pub(super) fn summary(check: &Value) -> Option<MarkdownText> {
    let results = items(check.get("metricResult"));
    let mut counts: Vec<usize> = results.iter().map(count_of_points).collect();
    if counts.iter().all(|count| *count == 0) {
        // The check of many series has the data points only in these.
        for series in items(check.get(METRIC_SERIES)) {
            let series = unpacked(series);
            let results = items(series.get("aggregatedResults")).iter();
            for (count, result) in counts.iter_mut().zip(results) {
                *count += count_of_points(result);
            }
        }
    }
    let counts: Vec<MarkdownText> = counts
        .into_iter()
        .filter(|count| *count > 0)
        .map(|count| {
            let count = count.to_string();
            let count = [MarkdownArg::Text(&count)];
            FeedMarkdown::template(&["- ", " metric data point(s) returned"], &count)
        })
        .collect();
    let is_told = !counts.is_empty();
    is_told.then(|| super::list::section("Metric Summary", &joined(&counts, "\n")))
}
