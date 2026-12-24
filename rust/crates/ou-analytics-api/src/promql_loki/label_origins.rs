//! Which attributes the labels of a PromQL series came from (Node's `PromQLLabelOrigins.ts`).
//!
//! PromQL names an attribute its own way: the resource's `resource.host.name` is the label
//! `resource_host_name`, and `job` is made of its service. Logs, spans and a host's own row know
//! the attribute, not the label. Read back, a label is ambiguous: `resource_host_name` may have
//! been `resource.host_name`, or a key that has underscores. So it is never guessed: the rows a
//! query reads say what made each label's value.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use parking_lot::Mutex;
use serde_json::Value;

use super::metric_names::{labels_with_origins, METRIC_NAME_LABEL, POINT_LABELS};
use super::LabelMap;

/// The attributes that made a label's value, each with its own.
type Origin = Vec<(String, String)>;

/// The attributes that made each value of each label of the rows a query read: none once two
/// rows differ in them, for then no one attribute is the label's.
#[derive(Debug, Default)]
pub struct LabelOrigins(Mutex<HashMap<String, HashMap<String, Option<Origin>>>>);

/// The labels of a series, as the telemetry they came from names them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SeriesAttributes {
    pub attributes: BTreeMap<String, String>,
    /// The labels that cannot be told in attributes: one that the expression made or that only a
    /// metric has, and one that came from different attributes.
    pub not_carried: Vec<String>,
}

impl LabelOrigins {
    /// Remembers what the labels are made of that a row's `attributes` make.
    pub(in crate::promql_loki) fn record(&self, attributes: &Value) {
        let Some(attributes) = attributes.as_object() else {
            return;
        };
        let mut made_of: BTreeMap<String, Origin> = BTreeMap::new();
        let labels = labels_with_origins(attributes, |label, key, value| {
            let origin = made_of.entry(label.to_string()).or_default();
            origin.push((key.to_string(), value.to_string()));
        });
        let mut origins = self.0.lock();
        for (label, origin) in made_of {
            let Some(value) = labels.get(&label) else {
                continue;
            };
            origins
                .entry(label)
                .or_default()
                .entry(value.clone())
                .and_modify(|known| {
                    if known.as_ref() != Some(&origin) {
                        *known = None;
                    }
                })
                .or_insert(Some(origin));
        }
    }

    /// The attributes that `labels` came from. Two labels that say different values of one
    /// attribute, as those of two series an expression joined may, leave it out.
    pub fn attributes_of(&self, labels: &LabelMap) -> SeriesAttributes {
        let origins = self.0.lock();
        let mut attributes: BTreeMap<String, String> = BTreeMap::new();
        let mut not_carried: BTreeSet<&str> = BTreeSet::new();
        let mut labels_of: HashMap<String, Vec<&str>> = HashMap::new();
        let mut differing: BTreeSet<String> = BTreeSet::new();
        // An empty label is none in PromQL.
        for (label, value) in labels.iter().filter(|(_, value)| !value.is_empty()) {
            let is_of_metrics_alone =
                label == METRIC_NAME_LABEL || POINT_LABELS.contains(&label.as_str());
            let origin = origins
                .get(label)
                .filter(|_| !is_of_metrics_alone)
                .and_then(|by_value| by_value.get(value)?.as_ref());
            let Some(origin) = origin else {
                not_carried.insert(label);
                continue;
            };
            for (key, value) in origin {
                labels_of.entry(key.clone()).or_default().push(label);
                let kept = attributes
                    .entry(key.clone())
                    .or_insert_with(|| value.clone());
                if kept != value {
                    differing.insert(key.clone());
                }
            }
        }
        for key in differing {
            attributes.remove(&key);
            not_carried.extend(labels_of.remove(&key).into_iter().flatten());
        }
        SeriesAttributes {
            attributes,
            not_carried: not_carried.into_iter().map(str::to_string).collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// What the labels of a series are told as after `rows` were read.
    fn told(rows: &[Value], labels: &[(&str, &str)]) -> (Value, String) {
        let origins = LabelOrigins::default();
        for row in rows {
            origins.record(row);
        }
        let labels = labels
            .iter()
            .map(|(label, value)| (label.to_string(), value.to_string()))
            .collect();
        let told = origins.attributes_of(&labels);
        (json!(told.attributes), told.not_carried.join(","))
    }

    #[test]
    fn a_label_is_told_as_the_attributes_that_made_it() {
        let web = json!({
            "resource.host.name": "web-1",
            "resource.service.instance.id": "pod-7",
            "resource.service.name": "checkout",
            "resource.service.namespace": "shop",
            "http.route": "/pay",
            "http_route": "/pay",
            "x.y": "1",
            "x_y": "2",
            "le": "0.5",
        });
        let api = json!({ "http.method": "GET", "service": "api" });
        let other_key = json!({ "http_method": "GET", "service": "web" });
        let rows = [web, api, other_key];
        for (labels, attributes, not_carried) in [
            (
                &[("resource_host_name", "web-1"), ("empty", "")][..],
                json!({ "resource.host.name": "web-1" }),
                "",
            ),
            (
                &[("job", "shop/checkout"), ("instance", "pod-7")],
                json!({
                    "resource.service.instance.id": "pod-7",
                    "resource.service.name": "checkout",
                    "resource.service.namespace": "shop",
                }),
                "",
            ),
            // Two attributes that make one label are both of it.
            (&[("x_y", "1;2")], json!({ "x.y": "1", "x_y": "2" }), ""),
            // One value that came from different attributes, a value and labels that no row had,
            // and those that only a metric has.
            (&[("http_method", "GET")], json!({}), "http_method"),
            (
                &[("team", "a"), ("resource_host_name", "web-2")],
                json!({}),
                "resource_host_name,team",
            ),
            (
                &[("__name__", "requests"), ("le", "0.5"), ("quantile", "0.9")],
                json!({}),
                "__name__,le,quantile",
            ),
        ] {
            let expected = (attributes, not_carried.to_string());
            assert_eq!(told(&rows, labels), expected, "{labels:?}");
        }
    }

    #[test]
    fn labels_that_say_different_values_of_an_attribute_leave_it_out() {
        let rows = [
            json!({ "resource.service.name": "checkout", "zone": "a" }),
            json!({ "resource.service.name": "cart" }),
        ];
        let joined = [
            ("job", "cart"),
            ("resource_service_name", "checkout"),
            ("zone", "a"),
        ];
        let expected = (
            json!({ "zone": "a" }),
            "job,resource_service_name".to_string(),
        );
        assert_eq!(told(&rows, &joined), expected);
    }
}
