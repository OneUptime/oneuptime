//! The series of a grouped metric check, as they wait to be judged.
//!
//! A check of a fleet has the data points of thousands of series. As a value of JSON each data
//! point takes more than a kilobyte, and as text a tenth of that. So a check carries each series
//! as text, and what reads the series unpacks them one at a time. What it has of a series beside
//! the data points is a text of its own: who a series is, is asked far more often. Each data point
//! of a query names the labels of its series again, which the text leaves out.
//!
//! An entry that is not packed reads the same way, and no copy of a check that is stored has a
//! packed one.

use crate::criteria::SILENT_SERIES;
use crate::evidence_redaction::METRIC_BASELINES;
use serde_json::{Map, Value};
use std::borrow::Cow;

/// The list of a metric check: each entry has the series' own data points.
pub(crate) const METRIC_SERIES: &str = "seriesBreakdown";

/// The data points of a series in each query and formula, and what goes with them.
const RESULTS: &str = "aggregatedResults";
const WITH_DATA_POINTS: [&str; 3] = [RESULTS, "arrivals", METRIC_BASELINES];
/// The labels of a series, and where a data point has them.
const LABELS: &str = "labels";
const LABELS_OF_POINT: &str = "attributes";

/// The entry of a series, packed: its fingerprint, whether the check read anything of it, how much
/// text its data points leave out, and the two texts.
pub(crate) fn packed(entry: Value) -> Value {
    let has_data = has_data(&entry);
    let Value::Object(mut about) = entry else {
        return entry;
    };
    let fingerprint = about.get("fingerprint").cloned().unwrap_or_default();
    let data = WITH_DATA_POINTS
        .iter()
        .filter_map(|field| about.remove_entry(*field));
    let mut data: Map<String, Value> = data.collect();
    let labels = about.get(LABELS);
    let left_out = labels.map_or(0, |labels| leave_out_labels(&mut data, labels));
    let as_text = |fields| {
        let mut text = Value::Object(fields).to_string();
        text.shrink_to_fit();
        Value::String(text)
    };
    Value::Array(vec![
        fingerprint,
        Value::Bool(has_data),
        Value::from(left_out),
        as_text(about),
        as_text(data),
    ])
}

/// The data points that a series has in all its results.
fn points_of(data: &mut Map<String, Value>) -> impl Iterator<Item = &mut Value> {
    let results = data.get_mut(RESULTS).and_then(Value::as_array_mut);
    let results = results.into_iter().flatten();
    let points = results.filter_map(|result| result.get_mut("data")?.as_array_mut());
    points.flatten()
}

/// Takes the labels of a series out of its data points when each has them, and says how many bytes
/// of JSON that is.
fn leave_out_labels(data: &mut Map<String, Value>, labels: &Value) -> usize {
    let has_them = |point: &mut Value| {
        let point = point.as_object().filter(|point| point.len() > 1);
        point.and_then(|point| point.get(LABELS_OF_POINT)) == Some(labels)
    };
    if !points_of(data).all(has_them) {
        return 0;
    }
    let of_each = format!("\"{LABELS_OF_POINT}\":{labels},").len();
    let mut bytes = 0;
    for point in points_of(data).filter_map(Value::as_object_mut) {
        point.remove(LABELS_OF_POINT);
        bytes += of_each;
    }
    bytes
}

/// What a packed entry has.
struct Packed<'a> {
    left_out: usize,
    about: &'a str,
    data: &'a str,
}

impl<'a> Packed<'a> {
    fn of(entry: &'a Value) -> Option<Self> {
        let [_, _, left_out, about, data] = entry.as_array()?.as_slice() else {
            return None;
        };
        Some(Self {
            left_out: usize::try_from(left_out.as_u64()?).ok()?,
            about: about.as_str()?,
            data: data.as_str()?,
        })
    }
}

fn fields_of(text: &str) -> Map<String, Value> {
    serde_json::from_str(text).unwrap_or_default()
}

/// The entry of a series as it was before it was packed.
pub(crate) fn unpacked(entry: &Value) -> Cow<'_, Value> {
    let Some(packed) = Packed::of(entry) else {
        return Cow::Borrowed(entry);
    };
    let (mut about, mut data) = (fields_of(packed.about), fields_of(packed.data));
    if let Some(labels) = about.get(LABELS).filter(|_| packed.left_out > 0) {
        for point in points_of(&mut data).filter_map(Value::as_object_mut) {
            point.insert(LABELS_OF_POINT.to_string(), labels.clone());
        }
    }
    about.append(&mut data);
    Cow::Owned(Value::Object(about))
}

/// The same without the data points of one that is packed: its labels, and what else says who it
/// is.
pub(crate) fn who_it_is(entry: &Value) -> Cow<'_, Value> {
    Packed::of(entry).map_or(Cow::Borrowed(entry), |packed| {
        Cow::Owned(Value::Object(fields_of(packed.about)))
    })
}

pub(crate) fn fingerprint_of(entry: &Value) -> Option<&str> {
    let fingerprint = match entry {
        Value::Array(packed) => packed.first(),
        entry => entry.get("fingerprint"),
    };
    fingerprint?.as_str()
}

/// Whether the check read anything of a series. One that is only known to be missing says nothing
/// of itself.
pub(crate) fn has_data(entry: &Value) -> bool {
    if let Value::Array(packed) = entry {
        return packed.get(1) == Some(&Value::Bool(true));
    }
    let results = entry.get(RESULTS).and_then(Value::as_array);
    results.into_iter().flatten().any(|result| {
        let points = result.get("data").and_then(Value::as_array);
        points.is_some_and(|points| !points.is_empty())
    })
}

/// How many bytes the texts of a packed entry have.
pub(crate) fn size_packed(entry: &Value) -> Option<usize> {
    Packed::of(entry).map(|packed| packed.about.len() + packed.data.len())
}

/// How many bytes the JSON of a packed entry has once it is unpacked.
pub(crate) fn size_unpacked(entry: &Value) -> Option<usize> {
    // One brace of each text is gone then, for a comma.
    Packed::of(entry).map(|packed| packed.about.len() + packed.data.len() + packed.left_out - 1)
}

/// The check with its series as they are.
pub(crate) fn with_series_unpacked(check: &Value) -> Cow<'_, Value> {
    let is_packed = |list: &&str| {
        let list = check.get(*list).and_then(Value::as_array);
        list.is_some_and(|list| list.iter().any(|entry| Packed::of(entry).is_some()))
    };
    let lists = [METRIC_SERIES, SILENT_SERIES];
    if !lists.iter().any(is_packed) {
        return Cow::Borrowed(check);
    }
    let fields = check.as_object().into_iter().flatten();
    let fields = fields.map(|(name, value)| {
        let value = match value {
            Value::Array(list) if lists.contains(&name.as_str()) => {
                let list = list.iter().map(|entry| unpacked(entry).into_owned());
                Value::Array(list.collect())
            }
            value => value.clone(),
        };
        (name.clone(), value)
    });
    Cow::Owned(Value::Object(fields.collect()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_packed_series_says_who_it_is_and_reads_as_it_was() {
        let labels = json!({ "disk": "\"C:\\\"", "host": "wëb" });
        let point =
            |value: f64| json!({ "timestamp": "2027-01-01T00:00:00+00:00", "value": value });
        let of_series = |value: f64| {
            let mut point = point(value);
            point["attributes"] = labels.clone();
            point
        };
        let of_another = json!({ "attributes": { "host": "web" }, "value": 1 });
        for (data, has_any, leaves_out) in [
            (
                [
                    json!([of_series(0.1), of_series(3.0)]),
                    json!([of_series(1.0)]),
                ],
                true,
                true,
            ),
            ([json!([]), json!([of_series(0.1)])], true, true),
            // That of a formula without a query has no labels.
            ([json!([of_series(0.1)]), json!([point(1.0)])], true, false),
            (
                [json!([of_series(0.1), of_another]), json!([])],
                true,
                false,
            ),
            ([json!([{ "attributes": labels }]), json!([])], true, false),
            ([json!([]), json!([])], false, false),
        ] {
            let who = json!({ "fingerprint": "fp-1", "labels": labels });
            let mut entry = who.clone();
            let [a, b] = data;
            entry["aggregatedResults"] =
                json!([{ "alias": "a", "data": a }, { "alias": "b", "data": b }]);
            entry["arrivals"] = json!([null, { "newestArrivalMs": 1 }]);
            let packed = packed(entry.clone());
            assert!(packed.is_array());
            let size = entry.to_string().len();
            assert_eq!(size_unpacked(&packed), Some(size));
            let texts = size_packed(&packed).unwrap_or_default();
            assert_eq!(texts < size, leaves_out, "{entry}");
            for one in [&entry, &packed] {
                assert_eq!(fingerprint_of(one), Some("fp-1"));
                assert_eq!(has_data(one), has_any);
                assert_eq!(unpacked(one).as_ref(), &entry);
            }
            assert_eq!(who_it_is(&packed).as_ref(), &who);
        }
    }

    #[test]
    fn what_is_no_series_stays_what_it_is() {
        for other in [json!("no entry"), json!(["no", "entry"]), Value::Null] {
            assert_eq!(packed(other.clone()), other);
            assert_eq!(unpacked(&other).as_ref(), &other);
            assert_eq!(size_unpacked(&other), None);
            assert!(!has_data(&other));
        }
    }

    #[test]
    fn a_check_reads_as_if_its_series_had_never_been_packed() {
        let check = json!({
            "metricResult": [{ "alias": "a", "data": [] }],
            "seriesBreakdown": [{ "fingerprint": "one", "aggregatedResults": [] }],
            "silentSeries": [{ "fingerprint": "two", "aggregatedResults": [] }],
        });
        assert!(matches!(with_series_unpacked(&check), Cow::Borrowed(_)));
        for list in ["seriesBreakdown", "silentSeries"] {
            let mut of_packed = check.clone();
            of_packed[list][0] = packed(check[list][0].clone());
            assert_ne!(of_packed, check);
            assert_eq!(with_series_unpacked(&of_packed).as_ref(), &check);
        }
    }
}
