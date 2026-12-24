//! Incoming Request incident grouping (`IncomingRequestIncidentGrouping`) and
//! series fingerprint hashing (`MetricSeriesFingerprint`), matching Node's
//! `IncomingRequestIncidentGrouping.ts` and `MetricSeriesFingerprint.ts`.
//!
//! Reads the values a request's body has at a criteria's `incidentGrouping.groupByJSONPath` (one
//! for each element of a list where it holds `[*]`), which of them have recovered
//! (`resolvedWhenJSONPath` says `resolvedWhenValue`), and the 16-character fingerprint of each,
//! so one Incoming Request monitor can open, deduplicate, and resolve an incident and an alert
//! per value.

mod note;

use crate::criteria::stored_id;
use crate::record_text::{deep_find, js_trim, Json};
use crate::snmp_tables::{each_part_of_name, readable_row};
pub use note::{GroupingNote, GroupingOutcome};
use ou_config::js::number_to_string;
use ou_markdown::escape::{FeedMarkdown, MarkdownArg};
use ou_network_events::device_text::name_in_former_writing;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};

/// Sentinel fingerprint for whole-monitor (non-grouped) evaluation.
pub const WHOLE_MONITOR_FINGERPRINT: &str = "__all__";
/// How many values of one request open an incident, unless the criteria's `maxKeysPerPayload`
/// says otherwise.
const DEFAULT_MAX_KEYS_PER_PAYLOAD: usize = 100;
/// Where a path names every element of a list.
const ARRAY_WILDCARD: &str = "[*]";

/// Computes Node's deterministic 16-char lowercase hex fingerprint from a label map
/// (`MetricSeriesFingerprint.computeFingerprint`).
pub fn compute_series_fingerprint(labels: &Map<String, Value>) -> String {
    if labels.is_empty() {
        return WHOLE_MONITOR_FINGERPRINT.to_string();
    }
    let mut keys: Vec<&String> = labels.keys().collect();
    keys.sort();
    let mut parts = Vec::with_capacity(keys.len());
    for key in keys {
        let text = match labels.get(key) {
            None | Some(Value::Null) => String::new(),
            Some(Value::String(s)) => s.clone(),
            Some(other) => other.to_string(),
        };
        parts.push(format!("{key}={text}"));
    }
    let canonical = parts.join("|");
    let digest = Sha256::digest(canonical.as_bytes());
    let mut hex = String::with_capacity(16);
    for byte in &digest[..8] {
        use std::fmt::Write as _;
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

/// The label that names a row of a network device's table.
const ROW_OF_TABLE: &str = "snmpTableRow";
/// The labels that say what a network device calls one of its ports, or a row of its tables.
const NAMES_FROM_A_DEVICE: [&str; 3] = ["interfaceName", "interfaceAlias", ROW_OF_TABLE];

/// The fingerprint of a part of a network device: a port, the optic in it, or a row of a table. A
/// name that is not plain ASCII counts the way probes wrote it before they told text from binary
/// (#17787): what is open for the part is open under the fingerprint of that.
pub(crate) fn device_part_fingerprint(labels: &Map<String, Value>) -> String {
    let mut labels = labels.clone();
    for label in NAMES_FROM_A_DEVICE {
        if let Some(Value::String(name)) = labels.get_mut(label) {
            *name = if label == ROW_OF_TABLE {
                each_part_of_name(&readable_row(name), name_in_former_writing)
            } else {
                name_in_former_writing(name)
            };
        }
    }
    compute_series_fingerprint(&labels)
}

/// The fingerprint that the part of a network device has now which an open record is about. The
/// stored one is of the name in its labels. Probes used to write a name that ends in nulls with
/// them, and a row that is named by its index was text at all times.
pub(crate) fn fingerprint_of_open_part(stored: String, labels: &Map<String, Value>) -> String {
    let names = NAMES_FROM_A_DEVICE.iter();
    let mut names = names.filter_map(|label| labels.get(*label)?.as_str());
    if names.all(|name| name.is_ascii() && readable_row(name) == name) {
        stored
    } else {
        device_part_fingerprint(labels)
    }
}

/// A value that a request has at a criteria's grouping path.
struct GroupedValue {
    text: String,
    /// Whether every part of the request with this value says that it has recovered.
    is_resolved: bool,
}

/// What a request says under a criteria's `incidentGrouping`.
#[derive(Default)]
struct GroupingScan {
    /// What the values are called in templates.
    label_key: String,
    /// Each value once, in the order of the request.
    values: Vec<GroupedValue>,
    /// How many parts of the request that fire have no value.
    firing_without_value: usize,
    /// How many that have recovered have none.
    recovered_without_value: usize,
}

/// A per-key match that should open an incident/alert scoped to `fingerprint`.
#[derive(Debug, Clone, PartialEq)]
pub struct PerKeyMatch {
    /// Matched criteria ID.
    pub criteria_id: String,
    /// Stable 16-char hex fingerprint stored in `seriesFingerprint`.
    pub fingerprint: String,
    /// Label map for template substitution.
    pub labels: Map<String, Value>,
    /// Root cause line naming the grouping key.
    pub root_cause: String,
}

/// How a matched criteria acts on an incoming request.
#[derive(Debug, Clone, PartialEq)]
pub enum GroupingDecision {
    /// Act once for the whole monitor (criteria not grouped, or no value found & firing,
    /// or background silence check matched `Not Recieved In Minutes`).
    WholeMonitor {
        /// Optional note appended to root cause when falling back to whole monitor.
        root_cause_note: Option<String>,
    },
    /// Act once per firing key (`seriesFingerprint`).
    PerKeys {
        /// The first that fire, at most `maxKeysPerPayload` of them.
        matches: Vec<PerKeyMatch>,
        /// How many more fire.
        left_out: usize,
    },
    /// Open nothing new (all keys recovered, or background re-read of a non-silence criteria).
    NoNew,
}

/// How a criteria that was met takes a request.
#[derive(Debug, Clone, PartialEq)]
pub struct TakenRequest {
    pub decision: GroupingDecision,
    /// What the monitor's log says of it. None when each value of the request opens its own, and
    /// for a criteria that does not group.
    pub note: Option<GroupingNote>,
}

impl TakenRequest {
    const UNGROUPED: Self = Self {
        decision: GroupingDecision::WholeMonitor {
            root_cause_note: None,
        },
        note: None,
    };
}

/// Everything an incoming request reports recovered across grouped criteria.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IncomingRequestRecoveries {
    /// Every fingerprint recovered by any grouped criteria.
    pub fingerprints: Vec<String>,
    /// Recovered fingerprints scoped to each criteria ID that recognized them.
    pub fingerprints_by_criteria_id: HashMap<String, Vec<String>>,
    /// Grouped criteria whose whole-monitor (non-fingerprinted) records should resolve.
    pub whole_monitor_criteria_ids: Vec<String>,
}

/// Whether `criteria` configures `incidentGrouping.groupByJSONPath`.
pub fn is_grouping_configured(criteria: &Map<String, Value>) -> bool {
    criteria
        .get("incidentGrouping")
        .and_then(|g| g.get("groupByJSONPath"))
        .and_then(Value::as_str)
        .is_some_and(|s| !s.trim().is_empty())
}

/// Whether any criteria instance inside `monitor_steps` configures
/// `incidentGrouping.groupByJSONPath` (`MonitorStep.doesAnyCriteriaGroupIncidents`).
pub fn steps_configure_grouping(monitor_steps: &Value) -> bool {
    crate::records::criteria_of_steps(monitor_steps)
        .into_iter()
        .any(is_grouping_configured)
}

/// Parses `requestBody` of an `IncomingMonitorRequest` into a JSON object (if possible).
pub fn request_body_object(request: &Value) -> Option<Map<String, Value>> {
    match request.get("requestBody")? {
        Value::Object(obj) => Some(obj.clone()),
        Value::String(text) => serde_json::from_str::<Value>(text)
            .ok()
            .and_then(|v| v.as_object().cloned()),
        _ => None,
    }
}

/// Decides how a matched `criteria` acts on `request`.
pub fn decide_for_matched_criteria(
    request: &Value,
    criteria: &Map<String, Value>,
    matched_on_silence: bool,
) -> TakenRequest {
    let Some(grouping) = criteria.get("incidentGrouping").and_then(Value::as_object) else {
        return TakenRequest::UNGROUPED;
    };
    let Some(raw_path) = grouping
        .get("groupByJSONPath")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return TakenRequest::UNGROUPED;
    };
    let Some(criteria_id) = stored_id(criteria.get("id")) else {
        return TakenRequest::UNGROUPED;
    };
    let name = criteria.get("name").and_then(Value::as_str);
    let note_of = |outcome: GroupingOutcome| GroupingNote {
        outcome,
        criteria_name: name.filter(|name| !name.is_empty()).map(str::to_string),
        path: None,
        items_without_value: None,
    };
    // One that names the path, and how many of the request's items have no value there.
    let note_with_path = |outcome: GroupingOutcome, without_value: usize| GroupingNote {
        path: Some(raw_path.to_string()),
        items_without_value: (without_value > 0).then_some(without_value),
        ..note_of(outcome)
    };

    if request.get("onlyCheckForIncomingRequestReceivedAt") == Some(&Value::Bool(true)) {
        if matched_on_silence {
            return TakenRequest {
                decision: GroupingDecision::WholeMonitor {
                    root_cause_note: Some(
                        "**Grouping**: Requests stopped arriving, so there was no value to group by. It counts for the whole monitor rather than for one value."
                            .to_string(),
                    ),
                },
                note: Some(note_of(GroupingOutcome::NoRequest)),
            };
        }
        return TakenRequest {
            decision: GroupingDecision::NoNew,
            note: Some(note_of(GroupingOutcome::ReRead)),
        };
    }

    let body = request_body_object(request);
    let scan = scan_request_body(body.as_ref(), grouping);
    let most = grouping
        .get("maxKeysPerPayload")
        .and_then(Value::as_u64)
        .filter(|&most| most > 0)
        .and_then(|most| usize::try_from(most).ok())
        .unwrap_or(DEFAULT_MAX_KEYS_PER_PAYLOAD);

    let mut firing = scan.values.iter().filter(|value| !value.is_resolved);
    let matches: Vec<PerKeyMatch> = firing
        .by_ref()
        .take(most)
        .map(|value| {
            let labels = scan.labels_of(value);
            let root_cause = FeedMarkdown::template(
                &["Incoming request matched grouping key `", "`."],
                &[MarkdownArg::Text(&value.text)],
            );
            PerKeyMatch {
                criteria_id: criteria_id.clone(),
                fingerprint: compute_series_fingerprint(&labels),
                labels,
                root_cause: root_cause.into_string(),
            }
        })
        .collect();
    if !matches.is_empty() {
        let left_out = firing.count();
        let without_value = scan.firing_without_value;
        let some_without = GroupingOutcome::SomeWithoutValue;
        return TakenRequest {
            decision: GroupingDecision::PerKeys { matches, left_out },
            note: (without_value > 0).then(|| note_with_path(some_without, without_value)),
        };
    }

    if !scan.values.is_empty() {
        let recovered = GroupingOutcome::ValuesRecovered;
        return TakenRequest {
            decision: GroupingDecision::NoNew,
            note: Some(note_with_path(recovered, scan.firing_without_value)),
        };
    }

    if scan.firing_without_value > 0 {
        let note = FeedMarkdown::template(
            &[
                "**Grouping**: The request had no value at `",
                "`, so it counts for the whole monitor rather than for one value.",
            ],
            &[MarkdownArg::Text(raw_path)],
        )
        .into_string();
        return TakenRequest {
            decision: GroupingDecision::WholeMonitor {
                root_cause_note: Some(note),
            },
            note: Some(note_with_path(GroupingOutcome::NoValue, 0)),
        };
    }

    TakenRequest {
        decision: GroupingDecision::NoNew,
        note: Some(note_with_path(GroupingOutcome::NoValueRecovered, 0)),
    }
}

/// Collects all recovered fingerprints across all grouped criteria in `criteria_list`.
pub fn collect_recoveries(
    request: &Value,
    criteria_list: &[&Map<String, Value>],
    matched_criteria_id: Option<&str>,
) -> IncomingRequestRecoveries {
    if request.get("onlyCheckForIncomingRequestReceivedAt") == Some(&Value::Bool(true)) {
        return IncomingRequestRecoveries::default();
    }

    let body = request_body_object(request);
    let mut all_fps: HashSet<String> = HashSet::new();
    let mut by_criteria: HashMap<String, Vec<String>> = HashMap::new();
    let mut whole_monitor: HashSet<String> = HashSet::new();

    for criteria in criteria_list {
        let Some(grouping) = criteria.get("incidentGrouping").and_then(Value::as_object) else {
            continue;
        };
        if !is_grouping_configured(criteria) {
            continue;
        }
        let scan = scan_request_body(body.as_ref(), grouping);
        let criteria_id = stored_id(criteria.get("id"));

        let recovered = scan.values.iter().filter(|value| value.is_resolved);
        let recovered: Vec<String> = recovered
            .map(|value| compute_series_fingerprint(&scan.labels_of(value)))
            .collect();
        all_fps.extend(recovered.iter().cloned());

        if let Some(cid) = criteria_id {
            if matched_criteria_id == Some(cid.as_str())
                && scan.firing_without_value == 0
                && scan.recovered_without_value > 0
            {
                whole_monitor.insert(cid.clone());
            }
            if !recovered.is_empty() {
                by_criteria.entry(cid).or_default().extend(recovered);
            }
        }
    }

    IncomingRequestRecoveries {
        fingerprints: all_fps.into_iter().collect(),
        fingerprints_by_criteria_id: by_criteria,
        whole_monitor_criteria_ids: whole_monitor.into_iter().collect(),
    }
}

/// The values `grouping` finds in a request's `body`, each firing or recovered, and the parts of
/// the request that have none (`scanRequestBody`).
fn scan_request_body(
    body: Option<&Map<String, Value>>,
    grouping: &Map<String, Value>,
) -> GroupingScan {
    let mut scan = GroupingScan::default();
    // A body that is no JSON object names no value, and cannot recover.
    let Some(body) = body else {
        scan.count_without_value(false);
        return scan;
    };
    let body = Json::from(&Value::Object(body.clone()));
    let recovery = Recovery::of(grouping);
    let is_request_recovered = recovery.as_ref().is_some_and(|sign| sign.is_in(&body));
    let path = grouping.get("groupByJSONPath").and_then(Value::as_str);
    let Some(path) = path.and_then(path_in_body) else {
        scan.count_without_value(is_request_recovered);
        return scan;
    };
    scan.label_key = label_key_from_path(path);
    let mut places = HashMap::new();

    let Some((list, rest)) = split_at_wildcard(path) else {
        let value = deep_find(&body, path);
        scan.add(value, is_request_recovered, &mut places);
        return scan;
    };
    let Some(elements) = elements_at(&body, list).filter(|elements| !elements.is_empty()) else {
        scan.count_without_value(is_request_recovered);
        return scan;
    };
    for element in &elements {
        let is_recovered = recovery
            .as_ref()
            .is_some_and(|sign| sign.is_in_part(element, is_request_recovered));
        scan.add(in_element(element, rest), is_recovered, &mut places);
    }
    scan
}

impl GroupingScan {
    fn count_without_value(&mut self, is_recovered: bool) {
        if is_recovered {
            self.recovered_without_value += 1;
        } else {
            self.firing_without_value += 1;
        }
    }

    /// Adds what a part of the request has at the path. `places` says where each value stands:
    /// one that is there several times fires while one of its parts does.
    fn add(&mut self, value: Option<Json>, is_resolved: bool, places: &mut HashMap<String, usize>) {
        let Some(text) = value.as_ref().and_then(scalar_text) else {
            self.count_without_value(is_resolved);
            return;
        };
        if let Some(known) = places.get(&text).and_then(|&at| self.values.get_mut(at)) {
            known.is_resolved &= is_resolved;
            return;
        }
        places.insert(text.clone(), self.values.len());
        self.values.push(GroupedValue { text, is_resolved });
    }

    /// The label a value gives its incident.
    fn labels_of(&self, value: &GroupedValue) -> Map<String, Value> {
        Map::from_iter([(self.label_key.clone(), Value::String(value.text.clone()))])
    }
}

/// What says that a value has recovered: a path of the request's body, and exactly this there.
struct Recovery<'a> {
    path: &'a str,
    value: &'a str,
}

impl<'a> Recovery<'a> {
    /// `getRecoveryPath`: nothing a criteria groups recovers unless it names both.
    fn of(grouping: &'a Map<String, Value>) -> Option<Self> {
        let setting = |name: &str| grouping.get(name).and_then(Value::as_str);
        Some(Self {
            path: path_in_body(setting("resolvedWhenJSONPath")?)?,
            value: setting("resolvedWhenValue")?,
        })
    }

    /// Whether the request as a whole says so (`isRequestRecovered`): with a `[*]`, when each
    /// element of the list does, and there is one.
    fn is_in(&self, body: &Json) -> bool {
        let Some((list, rest)) = split_at_wildcard(self.path) else {
            return self.is_said_by(deep_find(body, self.path));
        };
        let elements = elements_at(body, list).unwrap_or_default();
        let says_so = |element: &Json| self.is_said_by(in_element(element, rest));
        !elements.is_empty() && elements.iter().all(says_so)
    }

    /// Whether one element of the grouping's list does (`isPartRecovered`): by its own field,
    /// where the path has a `[*]`.
    fn is_in_part(&self, element: &Json, is_request_recovered: bool) -> bool {
        match split_at_wildcard(self.path) {
            Some((_, rest)) if matches!(element, Json::Object(_) | Json::Array(_)) => {
                self.is_said_by(in_element(element, rest))
            }
            _ => is_request_recovered,
        }
    }

    fn is_said_by(&self, found: Option<Json>) -> bool {
        let text = found.as_ref().and_then(scalar_text);
        text.is_some_and(|text| text == self.value)
    }
}

/// `normalizePath`: what a path names in the request's body. It starts with `requestBody.`, and
/// may stand in `{{ }}`.
fn path_in_body(raw: &str) -> Option<&str> {
    let path = js_trim(raw);
    let wrapped = path.strip_prefix("{{");
    let path = wrapped
        .and_then(|inner| inner.strip_suffix("}}"))
        .map_or(path, js_trim);
    let path = path.strip_prefix("requestBody.")?;
    (!path.is_empty()).then_some(path)
}

/// A path's last name, without what stands in brackets (`labelKeyFromPath`).
fn label_key_from_path(path: &str) -> String {
    let path = path.replace(ARRAY_WILDCARD, "");
    let mut names = String::with_capacity(path.len());
    let mut rest = path.as_str();
    while let Some((before, bracket)) = rest.split_once('[') {
        let Some((_, after)) = bracket.split_once(']') else {
            break;
        };
        names.push_str(before);
        rest = after;
    }
    names.push_str(rest);
    let last = names.rsplit('.').find(|name| !name.is_empty());
    last.unwrap_or("key").to_string()
}

/// The path of a list before the first `[*]`, and the path into its elements after it.
fn split_at_wildcard(path: &str) -> Option<(&str, &str)> {
    let (list, rest) = path.split_once(ARRAY_WILDCARD)?;
    Some((
        list.strip_suffix('.').unwrap_or(list),
        rest.strip_prefix('.').unwrap_or(rest),
    ))
}

/// The elements of the list `path` names, when it names one.
fn elements_at(body: &Json, path: &str) -> Option<Vec<Json>> {
    match deep_find(body, path)? {
        Json::Array(elements) => Some(elements),
        _ => None,
    }
}

/// What an element of a list has at the path into it: itself, where there is none.
fn in_element(element: &Json, path: &str) -> Option<Json> {
    match element {
        _ if path.is_empty() => Some(element.clone()),
        Json::Object(_) | Json::Array(_) => deep_find(element, path),
        _ => None,
    }
}

/// `toScalarString`: a value as text, unless there is none to group by.
fn scalar_text(value: &Json) -> Option<String> {
    let text = match value {
        Json::String(text) => text.clone(),
        Json::Number(number) => number_to_string(*number),
        Json::Bool(flag) => flag.to_string(),
        Json::Null | Json::Array(_) | Json::Object(_) => return None,
    };
    (!text.is_empty()).then_some(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn labels(of_part: &Value) -> Map<String, Value> {
        of_part.as_object().cloned().unwrap_or_default()
    }

    /// Issue #17787: what is open for a part whose name a probe wrote in hex stays open for it when
    /// the name is read as text.
    #[test]
    fn a_part_of_a_device_is_one_part_however_its_name_is_written() {
        for (in_hex, as_text) in [
            (
                json!({ "interfaceName": "Gi0/1", "interfaceAlias": "42:c3:bc:72:6f" }),
                json!({ "interfaceName": "Gi0/1", "interfaceAlias": "Büro" }),
            ),
            (
                json!({ "interfaceAlias": "42:c3:bc:72:6f:20:2f:20:31" }),
                json!({ "interfaceAlias": "Büro / 1" }),
            ),
            // Two columns name it, and each was written by itself.
            (
                json!({ "snmpTable": "Lüfter", "snmpTableRow": "42:c3:bc:72:6f / Fan 1" }),
                json!({ "snmpTable": "Lüfter", "snmpTableRow": "Büro / Fan 1" }),
            ),
            (
                json!({ "interfaceName": "00:1b:54:c2:7a:01" }),
                json!({ "interfaceName": "00:1b:54:c2:7a:01" }),
            ),
        ] {
            let (in_hex, as_text) = (labels(&in_hex), labels(&as_text));
            let stored = compute_series_fingerprint(&in_hex);
            assert_eq!(device_part_fingerprint(&in_hex), stored, "{in_hex:?}");
            assert_eq!(device_part_fingerprint(&as_text), stored, "{as_text:?}");
            let open = fingerprint_of_open_part(stored.clone(), &in_hex);
            assert_eq!(open, stored, "{in_hex:?}");
        }
        // Stored under a fingerprint that the part has no more: a name with the null that its
        // device puts at the end, a row that one column names, and one that its index names.
        let row = |name: &str| json!({ "snmpTable": "Fans", "snmpTableRow": name });
        for (stored, as_text) in [
            (
                json!({ "interfaceName": "4f:6e:20:62:61:74:74:65:72:79:00" }),
                json!({ "interfaceName": "On battery" }),
            ),
            (row("42:c3:bc:72:6f:20:2f:20:31"), row("Büro / 1")),
            (row("Büro"), row("Büro")),
        ] {
            let stored = labels(&stored);
            let open = fingerprint_of_open_part(compute_series_fingerprint(&stored), &stored);
            let now = device_part_fingerprint(&labels(&as_text));
            assert_eq!(open, now, "{stored:?}");
        }
    }
}
