//! The metrics people add to an AWS read (Node's `CloudAddedMetrics` in `AwsCloudConnector` and
//! `AwsAddedMetricUnits.ts`, #9563, #9808, #10077, #14927).
//!
//! An addition is read as a key metric is - with its statistic, every five minutes, in the
//! GetMetricData calls the read makes anyway:
//!
//! - a type's addition is listed in its namespace like the namespace's key metrics, and kept
//!   for the resources of its type ([`type_additions_of_namespace`]);
//! - a resource's own is read on the series its listing found - its dimensions, kept with the
//!   addition - with no listing call each read ([`resource_additions_to_read`]);
//! - one split by a dimension reads the resource's own series with that one more, a series per
//!   value, [`CLOUD_ADDED_METRIC_MAX_SPLIT_VALUES`] at most ([`pick_split_series`]).
//!
//! GetMetricData answers values with no unit, so an addition's unit is learned by asking for it,
//! in the call that reads its values ([`plan_unit_probes`]): a query per CloudWatch unit while
//! none is known, one query of the unit it is believed to have once a day. What is learned is
//! kept in the read's state (`awsAddedMetricUnits`) by the addition's key, and its points are
//! written with it from the read that learned it.

use super::aws_catalog::{
    documented_metric_unit, key_metric, AwsKeyMetric, DEFAULT_PERIOD_SECONDS,
};
use super::aws_cloudwatch::{
    Dimension, ListedMetric, MetricQuery, MetricResult, AWS_CLOUDWATCH_UNITS,
};
use crate::cloud_connections::{CloudAddedMetric, CLOUD_ADDED_METRIC_MAX_SPLIT_VALUES};
use chrono::{DateTime, SecondsFormat, Utc};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashSet};

/// Additions a read asks the unit of, at most (`AWS_UNIT_PROBES_PER_READ`).
pub const AWS_UNIT_PROBES_PER_READ: usize = 3;
/// How often one addition is asked at most, while its unit is not learned
/// (`AWS_UNIT_PROBE_EVERY_MS`).
pub const AWS_UNIT_PROBE_EVERY_MS: i64 = 60 * 60 * 1000;
/// How long a learned unit stands before the read checks it again (`AWS_UNIT_CHECK_EVERY_MS`).
pub const AWS_UNIT_CHECK_EVERY_MS: i64 = 24 * 60 * 60 * 1000;

fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn is_older_than(iso: Option<&str>, age_ms: i64, now: DateTime<Utc>) -> bool {
    iso.and_then(ou_security::log_parsers::js::js_date_parse)
        .is_none_or(|at| (now - at).num_milliseconds() >= age_ms)
}

/// An added metric as the read reads a key metric (`toAwsAddedKeyMetric`): with its statistic,
/// every five minutes, never one a key-metric stream carries. Its unit is the one its
/// datapoints carry as the read learned it (`learned_unit`), else as they carried it when it
/// was added, else the one AWS documents for it; with none, it is stored with none.
pub fn added_key_metric(metric: &CloudAddedMetric, learned_unit: Option<&str>) -> AwsKeyMetric {
    let namespace = metric.namespace.as_deref().unwrap_or("");
    let unit = learned_unit
        .filter(|unit| !unit.is_empty())
        .map(str::to_string)
        .or_else(|| Some(metric.unit.clone()).filter(|unit| !unit.is_empty()))
        .unwrap_or_else(|| documented_metric_unit(namespace, &metric.name));
    AwsKeyMetric {
        metric_name: metric.name.clone(),
        statistic: metric.aggregation.clone(),
        unit,
        group: "traffic".to_string(),
        period_seconds: DEFAULT_PERIOD_SECONDS,
        streamed_since: None,
        only_dimension_values: BTreeMap::new(),
        only_when: None,
        only_types: None,
    }
}

/// The type-wide additions a read lists in a namespace like its key metrics, each once - never
/// one that is a key metric of it already (`getAwsTypeAdditionsOfNamespace`).
pub fn type_additions_of_namespace(
    added: &[CloudAddedMetric],
    namespace: &str,
) -> Vec<CloudAddedMetric> {
    let namespace = namespace.trim().to_lowercase();
    let mut seen: HashSet<String> = HashSet::new();
    added
        .iter()
        .filter(|metric| {
            metric.provider == "aws"
                && metric.scope == "type"
                && metric
                    .namespace
                    .as_deref()
                    .unwrap_or("")
                    .trim()
                    .to_lowercase()
                    == namespace
                && key_metric(&namespace, &metric.name).is_none()
                && seen.insert(format!(
                    "{}|{}",
                    metric.resource_type.to_lowercase(),
                    metric.name.to_lowercase()
                ))
        })
        .cloned()
        .collect()
}

/// The resources' own additions a read of this account reads (`getAwsResourceAdditionsToRead`):
/// each in an account, Region and namespace the read has resources in, on the series the
/// resource's listing found. A metric that is a key metric of its namespace is read as one
/// already.
pub fn resource_additions_to_read(
    added: &[CloudAddedMetric],
    account_id: &str,
    active_pairs: &[String],
) -> Vec<CloudAddedMetric> {
    let active: HashSet<String> = active_pairs
        .iter()
        .map(|pair| pair.to_lowercase())
        .collect();
    added
        .iter()
        .filter(|metric| {
            let (Some(namespace), Some(region)) = (&metric.namespace, &metric.region) else {
                return false;
            };
            metric.provider == "aws"
                && metric.scope == "resource"
                && metric
                    .dimensions
                    .as_ref()
                    .is_some_and(|dimensions| !dimensions.is_empty())
                && metric.account_id.as_deref().unwrap_or("") == account_id
                && active.contains(&format!("{region}|{namespace}").to_lowercase())
                && key_metric(namespace, &metric.name).is_none()
        })
        .cloned()
        .collect()
}

/// A resource's own addition's dimensions, as a series is published on them.
pub fn own_dimensions(metric: &CloudAddedMetric) -> Vec<Dimension> {
    metric
        .dimensions
        .as_deref()
        .unwrap_or_default()
        .iter()
        .map(|dimension| Dimension {
            name: dimension.name.clone(),
            value: dimension.value.clone(),
        })
        .collect()
}

/// The series an addition split by a dimension reads (`pickAwsSplitSeries`, #9808): the
/// resource's own series (`own`) with that one more, a series per value, in the order of their
/// values, at most [`CLOUD_ADDED_METRIC_MAX_SPLIT_VALUES`] of them - each is a metric
/// GetMetricData bills.
pub fn pick_split_series(
    listed: &[ListedMetric],
    own: &[Dimension],
    split_by: &str,
) -> Vec<ListedMetric> {
    let value_of = |metric: &ListedMetric| {
        metric
            .dimensions
            .iter()
            .find(|dimension| dimension.name == split_by)
            .map(|dimension| dimension.value.clone())
            .unwrap_or_default()
    };
    let mut seen: HashSet<String> = HashSet::new();
    let mut picked: Vec<ListedMetric> = listed
        .iter()
        .filter(|metric| {
            let value = value_of(metric);
            !value.is_empty()
                && metric.dimensions.len() == own.len() + 1
                && own
                    .iter()
                    .all(|dimension| metric.dimensions.contains(dimension))
                && seen.insert(value)
        })
        .cloned()
        .collect();
    picked.sort_by_key(value_of);
    picked.truncate(CLOUD_ADDED_METRIC_MAX_SPLIT_VALUES);
    picked
}

/// What the reads know of an addition's unit (`AwsAddedMetricUnitState`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UnitState {
    /// The unit learned.
    pub unit: Option<String>,
    /// When it was last confirmed.
    pub checked_at: Option<String>,
    /// When it was last asked.
    pub probed_at: Option<String>,
    /// A check found another unit: every unit is asked at the next read.
    pub is_changed: bool,
}

impl UnitState {
    /// As the read state keeps it, read defensively.
    pub fn read(value: &Value) -> Self {
        let text = |key: &str| {
            value
                .get(key)
                .and_then(Value::as_str)
                .filter(|text| !text.is_empty())
                .map(str::to_string)
        };
        Self {
            unit: text("unit"),
            checked_at: text("checkedAt"),
            probed_at: text("probedAt"),
            is_changed: value.get("isChanged") == Some(&Value::Bool(true)),
        }
    }

    /// As the read state keeps it.
    pub fn to_json(&self) -> Value {
        let mut kept = Map::new();
        if let Some(unit) = &self.unit {
            kept.insert("unit".to_string(), json!(unit));
        }
        if let Some(checked_at) = &self.checked_at {
            kept.insert("checkedAt".to_string(), json!(checked_at));
        }
        if let Some(probed_at) = &self.probed_at {
            kept.insert("probedAt".to_string(), json!(probed_at));
        }
        if self.is_changed {
            kept.insert("isChanged".to_string(), json!(true));
        }
        Value::Object(kept)
    }
}

/// The units the reads learned of the additions that are still added
/// (`state.awsAddedMetricUnits`).
pub fn read_units(
    state: &Map<String, Value>,
    added: &[CloudAddedMetric],
) -> BTreeMap<String, UnitState> {
    let kept = state.get("awsAddedMetricUnits").and_then(Value::as_object);
    added
        .iter()
        .filter_map(|metric| {
            let value = kept?.get(&metric.key)?;
            Some((metric.key.clone(), UnitState::read(value)))
        })
        .collect()
}

/// The units as the read state keeps them.
pub fn units_json(units: &BTreeMap<String, UnitState>) -> Value {
    Value::Object(
        units
            .iter()
            .map(|(key, state)| (key.clone(), state.to_json()))
            .collect(),
    )
}

/// An addition one call reads, as a probe of its unit asks it: a series of it
/// (`AwsUnitProbeAddition`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnitProbeAddition {
    /// The addition's key.
    pub key: String,
    /// The call's query of the series.
    pub query_id: String,
    /// The unit it is believed to have without a probe: kept or documented, "" for none.
    pub believed_unit: String,
    /// The series.
    pub namespace: String,
    /// Its metric.
    pub metric_name: String,
    /// Its dimensions.
    pub dimensions: Vec<Dimension>,
}

/// How a probe asks (`AwsUnitProbe.kind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeKind {
    /// A query per unit.
    Every,
    /// One, of the unit it is believed to have.
    Check,
}

/// A probe of one addition's unit, riding in the call that reads it (`AwsUnitProbe`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnitProbe {
    /// The addition's key.
    pub key: String,
    /// How it asks.
    pub kind: ProbeKind,
    /// The unit a check confirms.
    pub unit: Option<String>,
    /// The addition's own query in the call, whose times a check is held to.
    pub query_id: String,
    /// The series the probe's queries ask of.
    pub namespace: String,
    /// Its metric.
    pub metric_name: String,
    /// Its dimensions.
    pub dimensions: Vec<Dimension>,
    /// Its probe queries' ids start with this.
    pub prefix: String,
}

/// Which additions read in one call have their unit asked this read, and how
/// (`planAwsUnitProbes`): in the order they are read, each once, within `probes_left` and the
/// queries the call has `room` for.
pub fn plan_unit_probes(
    additions: &[UnitProbeAddition],
    units: &BTreeMap<String, UnitState>,
    now: DateTime<Utc>,
    room: usize,
    probes_left: usize,
) -> Vec<UnitProbe> {
    let mut probes: Vec<UnitProbe> = Vec::new();
    let mut seen: HashSet<&str> = HashSet::new();
    let mut room = room;
    let empty = UnitState::default();
    for addition in additions {
        if probes.len() >= probes_left || !seen.insert(addition.key.as_str()) {
            continue;
        }
        let state = units.get(&addition.key).unwrap_or(&empty);
        // Only one of CloudWatch's own units can be asked for: any other is no unit known.
        let candidate = state
            .unit
            .clone()
            .filter(|unit| !unit.is_empty())
            .unwrap_or_else(|| addition.believed_unit.clone());
        let unit = AWS_CLOUDWATCH_UNITS
            .contains(&candidate.as_str())
            .then_some(candidate);
        let kind = if state.is_changed || unit.is_none() {
            // Asked every unit: once an hour, but at once after a check found another.
            (state.is_changed
                || is_older_than(state.probed_at.as_deref(), AWS_UNIT_PROBE_EVERY_MS, now))
            .then_some(ProbeKind::Every)
        } else {
            (is_older_than(state.checked_at.as_deref(), AWS_UNIT_CHECK_EVERY_MS, now)
                && is_older_than(state.probed_at.as_deref(), AWS_UNIT_PROBE_EVERY_MS, now))
            .then_some(ProbeKind::Check)
        };
        let Some(kind) = kind else {
            continue;
        };
        let size = if kind == ProbeKind::Every {
            AWS_CLOUDWATCH_UNITS.len()
        } else {
            1
        };
        if size > room {
            continue;
        }
        room -= size;
        let prefix = format!("u{}", probes.len());
        probes.push(UnitProbe {
            key: addition.key.clone(),
            kind,
            unit: if kind == ProbeKind::Check { unit } else { None },
            query_id: addition.query_id.clone(),
            namespace: addition.namespace.clone(),
            metric_name: addition.metric_name.clone(),
            dimensions: addition.dimensions.clone(),
            prefix,
        });
    }
    probes
}

/// A probe's queries, beside the call's own: its samples per period in a unit each
/// (`buildAwsUnitProbeQueries`). Each is known by its unit's place in CloudWatch's units.
pub fn unit_probe_queries(probe: &UnitProbe, period_seconds: i64) -> Vec<MetricQuery> {
    let units: Vec<(usize, &str)> = match probe.kind {
        ProbeKind::Every => AWS_CLOUDWATCH_UNITS.iter().copied().enumerate().collect(),
        ProbeKind::Check => {
            let unit = probe.unit.as_deref().unwrap_or("");
            vec![(
                AWS_CLOUDWATCH_UNITS
                    .iter()
                    .position(|known| *known == unit)
                    .unwrap_or(0),
                unit,
            )]
        }
    };
    units
        .into_iter()
        .map(|(place, unit)| MetricQuery {
            id: format!("{}x{place}", probe.prefix),
            namespace: probe.namespace.clone(),
            metric_name: probe.metric_name.clone(),
            dimensions: probe.dimensions.clone(),
            statistic: "SampleCount".to_string(),
            period_seconds,
            unit: Some(unit.to_string()),
        })
        .collect()
}

/// Whether a result is one of a probe's queries - "u", the probe's place, "x", its unit's place
/// - and none of the call's own (`isAwsUnitProbeResult`).
pub fn is_unit_probe_result(id: &str) -> bool {
    let Some(rest) = id.strip_prefix('u') else {
        return false;
    };
    let Some((probe, unit)) = rest.split_once('x') else {
        return false;
    };
    let digits = |text: &str| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    digits(probe) && digits(unit)
}

/// What a probe's answers say of its addition's unit, as the read state keeps it
/// (`readAwsUnitProbe`): learned or confirmed, found changed, or - no data in the window -
/// asked again an hour later.
pub fn read_unit_probe(
    probe: &UnitProbe,
    results: &[MetricResult],
    state: Option<&UnitState>,
    now: DateTime<Utc>,
) -> UnitState {
    let at = iso(now);
    let previous = state.cloned().unwrap_or_default();
    let own = results.iter().find(|result| result.id == probe.query_id);
    let probe_prefix = format!("{}x", probe.prefix);
    let of_probe: Vec<&MetricResult> = results
        .iter()
        .filter(|result| result.id.starts_with(&probe_prefix))
        .collect();
    if probe.kind == ProbeKind::Every {
        let mut best: Option<&str> = None;
        let mut most = 0.0_f64;
        for result in &of_probe {
            let unit = result
                .id
                .split('x')
                .nth(1)
                .and_then(|place| place.parse::<usize>().ok())
                .and_then(|place| AWS_CLOUDWATCH_UNITS.get(place));
            let samples: f64 = result
                .values
                .iter()
                .filter(|value| value.is_finite() && **value > 0.0)
                .sum();
            if let Some(unit) = unit {
                if samples > most {
                    most = samples;
                    best = Some(unit);
                }
            }
        }
        return match best {
            Some(unit) => UnitState {
                unit: Some(unit.to_string()),
                checked_at: Some(at.clone()),
                probed_at: Some(at),
                is_changed: false,
            },
            None => UnitState {
                is_changed: false,
                probed_at: Some(at),
                ..previous
            },
        };
    }
    // A check: no value in the window says nothing.
    let Some(own) = own.filter(|own| !own.timestamps.is_empty()) else {
        return UnitState {
            probed_at: Some(at),
            ..previous
        };
    };
    let mut checked: HashSet<i64> = HashSet::new();
    for result in &of_probe {
        for (time, value) in result.timestamps.iter().zip(&result.values) {
            if *value > 0.0 {
                checked.insert(*time);
            }
        }
    }
    if own.timestamps.iter().all(|time| checked.contains(time)) {
        UnitState {
            unit: probe.unit.clone().or(previous.unit),
            checked_at: Some(at.clone()),
            probed_at: Some(at),
            is_changed: false,
        }
    } else {
        UnitState {
            is_changed: true,
            probed_at: Some(at),
            ..previous
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cloud_connections::CloudAddedMetricDimension;

    fn at(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text)
            .map(|at| at.with_timezone(&Utc))
            .unwrap_or_default()
    }

    fn addition(name: &str, scope: &str) -> CloudAddedMetric {
        CloudAddedMetric {
            key: format!("{scope}|aws::rds::dbinstance|||{}", name.to_lowercase()),
            provider: "aws".to_string(),
            scope: scope.to_string(),
            resource_type: "AWS::RDS::DBInstance".to_string(),
            cloud_resource_id: (scope == "resource").then(|| "c1".to_string()),
            azure_resource_id: None,
            account_id: (scope == "resource").then(|| "123456789012".to_string()),
            region: (scope == "resource").then(|| "us-east-1".to_string()),
            dimensions: (scope == "resource").then(|| {
                vec![CloudAddedMetricDimension {
                    name: "DBInstanceIdentifier".to_string(),
                    value: "orders".to_string(),
                }]
            }),
            resource_labels: None,
            namespace: Some("AWS/RDS".to_string()),
            name: name.to_string(),
            aggregation: "Average".to_string(),
            grain: None,
            unit: String::new(),
            split_by: None,
            resource_label_keys: None,
            added_at: "2026-12-18T09:00:00.000Z".to_string(),
            added_by_user_id: None,
        }
    }

    fn dimension(name: &str, value: &str) -> Dimension {
        Dimension {
            name: name.to_string(),
            value: value.to_string(),
        }
    }

    fn listed(dimensions: Vec<Dimension>) -> ListedMetric {
        ListedMetric {
            namespace: "AWS/ApplicationELB".to_string(),
            metric_name: "RequestCount".to_string(),
            dimensions,
        }
    }

    #[test]
    fn additions_are_read_where_the_read_has_resources_and_never_as_a_key_metric_again() {
        let swap = addition("SwapUsage", "type");
        let cpu = addition("CPUUtilization", "type");
        let own = addition("BinLogDiskUsage", "resource");
        let mut elsewhere = addition("OldestReplicationSlotLag", "resource");
        elsewhere.region = Some("eu-west-1".to_string());
        let added = vec![swap.clone(), swap.clone(), cpu, own.clone(), elsewhere];
        assert_eq!(type_additions_of_namespace(&added, "AWS/RDS"), vec![swap]);
        assert!(type_additions_of_namespace(&added, "AWS/EC2").is_empty());
        assert_eq!(
            resource_additions_to_read(&added, "123456789012", &["us-east-1|AWS/RDS".to_string()]),
            vec![own.clone()]
        );
        assert!(
            resource_additions_to_read(&added, "999", &["us-east-1|AWS/RDS".to_string()])
                .is_empty()
        );
        // Its unit: learned, else kept, else documented.
        let key = added_key_metric(&own, None);
        assert_eq!(
            (
                key.statistic.as_str(),
                key.period_seconds,
                key.unit.as_str()
            ),
            ("Average", 300, "Bytes")
        );
        assert_eq!(added_key_metric(&own, Some("Seconds")).unit, "Seconds");
    }

    #[test]
    fn a_split_reads_the_resources_own_series_with_one_more_dimension_each_value_once() {
        let own = vec![dimension("LoadBalancer", "app/web/1")];
        let zone = |value: &str| {
            listed(vec![
                dimension("LoadBalancer", "app/web/1"),
                dimension("AvailabilityZone", value),
            ])
        };
        let picked = pick_split_series(
            &[
                zone("us-east-1b"),
                zone("us-east-1a"),
                zone("us-east-1a"),
                listed(own.clone()),
                listed(vec![
                    dimension("LoadBalancer", "app/other/2"),
                    dimension("AvailabilityZone", "us-east-1c"),
                ]),
            ],
            &own,
            "AvailabilityZone",
        );
        assert_eq!(picked, vec![zone("us-east-1a"), zone("us-east-1b")]);
    }

    fn probe_addition(key: &str, believed: &str) -> UnitProbeAddition {
        UnitProbeAddition {
            key: key.to_string(),
            query_id: "q0".to_string(),
            believed_unit: believed.to_string(),
            namespace: "AWS/RDS".to_string(),
            metric_name: "SwapUsage".to_string(),
            dimensions: Vec::new(),
        }
    }

    #[test]
    fn a_unit_is_asked_every_unit_while_unknown_and_checked_once_a_day_once_known() {
        let now = at("2026-12-18T10:00:00Z");
        let mut units = BTreeMap::new();
        // Unknown: every unit, within the room the call has.
        let probes = plan_unit_probes(&[probe_addition("a", "")], &units, now, 500, 3);
        assert_eq!(probes.len(), 1);
        assert_eq!(probes[0].kind, ProbeKind::Every);
        assert_eq!(
            unit_probe_queries(&probes[0], 300).len(),
            AWS_CLOUDWATCH_UNITS.len()
        );
        assert!(plan_unit_probes(&[probe_addition("a", "")], &units, now, 10, 3).is_empty());
        // Believed, never checked: one query of that unit.
        let probes = plan_unit_probes(&[probe_addition("b", "Bytes")], &units, now, 500, 3);
        assert_eq!(probes[0].kind, ProbeKind::Check);
        let queries = unit_probe_queries(&probes[0], 300);
        assert_eq!(queries.len(), 1);
        assert_eq!(queries[0].id, "u0x3");
        assert_eq!(queries[0].unit.as_deref(), Some("Bytes"));
        assert_eq!(queries[0].statistic, "SampleCount");
        // Checked within the day: nothing.
        units.insert(
            "b".to_string(),
            UnitState {
                unit: Some("Bytes".to_string()),
                checked_at: Some("2026-12-18T09:00:00.000Z".to_string()),
                probed_at: Some("2026-12-18T08:00:00.000Z".to_string()),
                is_changed: false,
            },
        );
        assert!(plan_unit_probes(&[probe_addition("b", "Bytes")], &units, now, 500, 3).is_empty());
        assert!(is_unit_probe_result("u0x14"));
        assert!(!is_unit_probe_result("q4"));
        assert!(!is_unit_probe_result("u0y1"));
    }

    #[test]
    fn a_probes_answers_teach_the_unit_confirm_it_or_find_it_changed() {
        let now = at("2026-12-18T10:00:00Z");
        let result = |id: &str, values: &[f64]| MetricResult {
            id: id.to_string(),
            timestamps: (0..values.len())
                .map(|i| i64::try_from(i).unwrap_or(0) * 300_000)
                .collect(),
            values: values.to_vec(),
        };
        let every = UnitProbe {
            key: "a".to_string(),
            kind: ProbeKind::Every,
            unit: None,
            query_id: "q0".to_string(),
            namespace: "AWS/RDS".to_string(),
            metric_name: "SwapUsage".to_string(),
            dimensions: Vec::new(),
            prefix: "u0".to_string(),
        };
        let learned = read_unit_probe(
            &every,
            &[
                result("q0", &[5.0]),
                result("u0x3", &[2.0, 3.0]),
                result("u0x26", &[1.0]),
            ],
            None,
            now,
        );
        assert_eq!(learned.unit.as_deref(), Some("Bytes"));
        assert_eq!(
            learned.checked_at.as_deref(),
            Some("2026-12-18T10:00:00.000Z")
        );
        // Nothing in the window: asked again an hour later.
        let quiet = read_unit_probe(&every, &[], None, now);
        assert_eq!((quiet.unit, quiet.probed_at.is_some()), (None, true));
        let check = UnitProbe {
            kind: ProbeKind::Check,
            unit: Some("Bytes".to_string()),
            ..every
        };
        let confirmed = read_unit_probe(
            &check,
            &[result("q0", &[5.0, 6.0]), result("u0x3", &[1.0, 1.0])],
            Some(&learned),
            now,
        );
        assert_eq!(
            (confirmed.unit.as_deref(), confirmed.is_changed),
            (Some("Bytes"), false)
        );
        let changed = read_unit_probe(
            &check,
            &[result("q0", &[5.0, 6.0]), result("u0x3", &[1.0, 0.0])],
            Some(&learned),
            now,
        );
        assert!(changed.is_changed);
        assert_eq!(changed.unit.as_deref(), Some("Bytes"));
        // Kept and read back.
        assert_eq!(UnitState::read(&changed.to_json()), changed);
    }
}
