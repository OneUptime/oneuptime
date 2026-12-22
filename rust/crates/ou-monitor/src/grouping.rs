//! Incoming Request incident grouping (`IncomingRequestIncidentGrouping`) and
//! series fingerprint hashing (`MetricSeriesFingerprint`), matching Node's
//! `IncomingRequestIncidentGrouping.ts` and `MetricSeriesFingerprint.ts`.
//!
//! Extracts one or more grouping keys from an incoming webhook JSON payload
//! using `incidentGrouping.groupByJSONPath` (including `[*]` array wildcards
//! and bracket notation `['key']` / `[0]`), classifies each key as firing or
//! recovered using `recoveryPath` / `recoveryValue`, and computes stable
//! 16-char SHA-256 hex `seriesFingerprint`s so one Incoming Request monitor can
//! open, deduplicate, and resolve independent incidents/alerts per key.

use crate::criteria::stored_id;
use crate::json::truthy;
use ou_markdown::escape::{FeedMarkdown, MarkdownArg};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};

/// Sentinel fingerprint for whole-monitor (non-grouped) evaluation.
pub const WHOLE_MONITOR_FINGERPRINT: &str = "__all__";
/// Default cardinality cap for distinct grouping keys extracted from a single payload.
pub const DEFAULT_MAX_KEYS_PER_PAYLOAD: usize = 100;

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

/// One extracted grouping key from an incoming webhook payload.
#[derive(Debug, Clone, PartialEq)]
pub struct GroupingItem {
    /// Deterministic 16-char SHA-256 hex fingerprint (`seriesFingerprint`).
    pub fingerprint: String,
    /// Label map (`{ [label_key]: key_value }`) exposed to templates.
    pub labels: Map<String, Value>,
    /// Extracted raw scalar key value.
    pub key_value: String,
    /// True when the payload classifies this key as resolved/recovered.
    pub is_resolved: bool,
}

/// Result of scanning an incoming request body against a criteria's `incidentGrouping`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GroupingScan {
    /// Distinct extracted keys, capped at `maxKeysPerPayload`.
    pub items: Vec<GroupingItem>,
    /// Number of payload parts with no value at `groupByJSONPath` that are firing.
    pub firing_without_value: usize,
    /// Number of payload parts with no value at `groupByJSONPath` that reported recovered.
    pub recovered_without_value: usize,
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
    PerKeys(Vec<PerKeyMatch>),
    /// Open nothing new (all keys recovered, or background re-read of a non-silence criteria).
    NoNew,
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
) -> GroupingDecision {
    let Some(grouping) = criteria.get("incidentGrouping").and_then(Value::as_object) else {
        return GroupingDecision::WholeMonitor {
            root_cause_note: None,
        };
    };
    let Some(raw_path) = grouping
        .get("groupByJSONPath")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return GroupingDecision::WholeMonitor {
            root_cause_note: None,
        };
    };
    let Some(criteria_id) = stored_id(criteria.get("id")) else {
        return GroupingDecision::WholeMonitor {
            root_cause_note: None,
        };
    };

    if request.get("onlyCheckForIncomingRequestReceivedAt") == Some(&Value::Bool(true)) {
        if matched_on_silence {
            return GroupingDecision::WholeMonitor {
                root_cause_note: Some(
                    "**Grouping**: Requests stopped arriving, so there was no value to group by. It counts for the whole monitor rather than for one value."
                        .to_string(),
                ),
            };
        }
        return GroupingDecision::NoNew;
    }

    let body = request_body_object(request);
    let scan = scan_request_body(body.as_ref(), grouping);

    let firing_items: Vec<&GroupingItem> =
        scan.items.iter().filter(|item| !item.is_resolved).collect();

    if !firing_items.is_empty() {
        let matches = firing_items
            .into_iter()
            .map(|item| {
                let root_cause = FeedMarkdown::template(
                    &["Incoming request matched grouping key `", "`."],
                    &[MarkdownArg::Text(&item.key_value)],
                )
                .into_string();
                PerKeyMatch {
                    criteria_id: criteria_id.clone(),
                    fingerprint: item.fingerprint.clone(),
                    labels: item.labels.clone(),
                    root_cause,
                }
            })
            .collect();
        return GroupingDecision::PerKeys(matches);
    }

    if !scan.items.is_empty() {
        return GroupingDecision::NoNew;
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
        return GroupingDecision::WholeMonitor {
            root_cause_note: Some(note),
        };
    }

    GroupingDecision::NoNew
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

        for item in &scan.items {
            if !item.is_resolved {
                continue;
            }
            all_fps.insert(item.fingerprint.clone());
            if let Some(ref cid) = criteria_id {
                let entry = by_criteria.entry(cid.clone()).or_default();
                if !entry.contains(&item.fingerprint) {
                    entry.push(item.fingerprint.clone());
                }
            }
        }

        if let Some(ref cid) = criteria_id {
            if matched_criteria_id == Some(cid.as_str())
                && scan.firing_without_value == 0
                && scan.recovered_without_value > 0
            {
                whole_monitor.insert(cid.clone());
            }
        }
    }

    IncomingRequestRecoveries {
        fingerprints: all_fps.into_iter().collect(),
        fingerprints_by_criteria_id: by_criteria,
        whole_monitor_criteria_ids: whole_monitor.into_iter().collect(),
    }
}

/// Scans `body` using `grouping` config (`groupByJSONPath`, `recoveryPath`, `recoveryValue`,
/// `recoveryFilterType`, `maxKeysPerPayload`).
pub fn scan_request_body(
    body: Option<&Map<String, Value>>,
    grouping: &Map<String, Value>,
) -> GroupingScan {
    let mut scan = GroupingScan::default();
    let Some(body_map) = body else {
        scan.firing_without_value += 1;
        return scan;
    };
    let body_val = Value::Object(body_map.clone());

    let raw_group_path = grouping
        .get("groupByJSONPath")
        .and_then(Value::as_str)
        .unwrap_or("");
    let Some(group_path) = normalize_json_path(raw_group_path) else {
        if is_request_recovered(&body_val, grouping) {
            scan.recovered_without_value += 1;
        } else {
            scan.firing_without_value += 1;
        }
        return scan;
    };

    let label_key = label_key_from_path(&group_path);
    let max_keys = grouping
        .get("maxKeysPerPayload")
        .and_then(Value::as_u64)
        .filter(|&n| n > 0)
        .and_then(|n| usize::try_from(n).ok())
        .unwrap_or(DEFAULT_MAX_KEYS_PER_PAYLOAD);

    let mut seen_fingerprints: HashSet<String> = HashSet::new();
    let req_recovered = is_request_recovered(&body_val, grouping);

    let Some((prefix, suffix)) = split_at_wildcard(&group_path) else {
        // Non-array path: single key for whole payload.
        match deep_find(&body_val, &group_path).and_then(to_scalar_string) {
            Some(key_val) => push_grouping_item(
                &mut scan,
                &mut seen_fingerprints,
                &label_key,
                key_val,
                req_recovered,
            ),
            None => {
                if req_recovered {
                    scan.recovered_without_value += 1;
                } else {
                    scan.firing_without_value += 1;
                }
            }
        }
        return scan;
    };

    // Array wildcard fan-out (`alerts[*].labels.alertname` or `items[*]`).
    let arr_val = if prefix.is_empty() {
        Some(&body_val)
    } else {
        deep_find(&body_val, &prefix)
    };
    let Some(arr) = arr_val.and_then(Value::as_array) else {
        if req_recovered {
            scan.recovered_without_value += 1;
        } else {
            scan.firing_without_value += 1;
        }
        return scan;
    };
    if arr.is_empty() {
        if req_recovered {
            scan.recovered_without_value += 1;
        } else {
            scan.firing_without_value += 1;
        }
        return scan;
    }

    for element in arr {
        if scan.items.len() >= max_keys {
            break;
        }
        let key_val = if suffix.is_empty() {
            to_scalar_string(element)
        } else if element.is_object() {
            deep_find(element, &suffix).and_then(to_scalar_string)
        } else {
            None
        };
        let part_recovered = is_part_recovered(element, grouping, req_recovered);
        match key_val {
            Some(k) => push_grouping_item(
                &mut scan,
                &mut seen_fingerprints,
                &label_key,
                k,
                part_recovered,
            ),
            None => {
                if part_recovered {
                    scan.recovered_without_value += 1;
                } else {
                    scan.firing_without_value += 1;
                }
            }
        }
    }

    scan
}

fn push_grouping_item(
    scan: &mut GroupingScan,
    seen_fingerprints: &mut HashSet<String>,
    label_key: &str,
    key_value: String,
    is_resolved: bool,
) {
    let mut labels = Map::new();
    labels.insert(label_key.to_string(), Value::String(key_value.clone()));
    let fingerprint = compute_series_fingerprint(&labels);
    if seen_fingerprints.insert(fingerprint.clone()) {
        scan.items.push(GroupingItem {
            fingerprint,
            labels,
            key_value,
            is_resolved,
        });
    }
}

/// Normalizes a user-supplied JSONPath rooted at `requestBody` (e.g. `$.requestBody.service`,
/// `requestBody.alerts[*].name`, `$.alerts[*].name`, or `service`) to a dot/wildcard path
/// relative to the request body object.
pub fn normalize_json_path(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let without_dollar = trimmed
        .strip_prefix("$.")
        .or_else(|| trimmed.strip_prefix('$'))
        .unwrap_or(trimmed)
        .trim_start_matches('.');
    let relative = if let Some(rest) = without_dollar.strip_prefix("requestBody.") {
        rest
    } else if let Some(rest) = without_dollar.strip_prefix("requestBody[") {
        // e.g. `requestBody[*].id` -> `[*].id`
        return Some(format!("[{rest}"));
    } else if without_dollar == "requestBody"
        || without_dollar.starts_with("requestHeaders")
        || without_dollar.starts_with("incomingRequest")
    {
        return None;
    } else {
        without_dollar
    };
    let cleaned = relative.trim();
    if cleaned.is_empty() {
        None
    } else {
        Some(cleaned.to_string())
    }
}

/// Extracts the template label key from a normalized path (its last segment, e.g. `alertname`).
fn label_key_from_path(path: &str) -> String {
    let segments = parse_path_segments(path);
    segments
        .into_iter()
        .rev()
        .find(|seg| !seg.is_empty() && seg != "*")
        .unwrap_or_else(|| "groupKey".to_string())
}

fn split_at_wildcard(path: &str) -> Option<(String, String)> {
    let idx = path.find("[*]")?;
    let prefix = path[..idx].trim_end_matches('.').to_string();
    let suffix = path[idx + 3..].trim_start_matches('.').to_string();
    Some((prefix, suffix))
}

/// Traverses a JSON value using dot notation and `[index]` / `['key']` / `["key"]` brackets.
pub fn deep_find<'a>(root: &'a Value, path: &str) -> Option<&'a Value> {
    let segments = parse_path_segments(path);
    if segments.is_empty() {
        return None;
    }
    let mut cursor = root;
    for seg in segments {
        match cursor {
            Value::Object(map) => {
                cursor = map.get(&seg)?;
            }
            Value::Array(arr) => {
                let idx: usize = seg.parse().ok()?;
                cursor = arr.get(idx)?;
            }
            _ => return None,
        }
    }
    Some(cursor)
}

fn parse_path_segments(path: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut chars = path.chars().peekable();

    while let Some(c) = chars.next() {
        match c {
            '.' => {
                if !current.is_empty() {
                    out.push(std::mem::take(&mut current));
                }
            }
            '[' => {
                if !current.is_empty() {
                    out.push(std::mem::take(&mut current));
                }
                let mut bracket = String::new();
                let mut closed = false;
                for bc in chars.by_ref() {
                    if bc == ']' {
                        closed = true;
                        break;
                    }
                    bracket.push(bc);
                }
                if closed {
                    let trimmed = bracket
                        .trim()
                        .trim_matches('\'')
                        .trim_matches('"')
                        .to_string();
                    if !trimmed.is_empty() {
                        out.push(trimmed);
                    }
                } else {
                    // Unclosed bracket treated literally as segment tail.
                    current.push('[');
                    current.push_str(&bracket);
                }
            }
            other => current.push(other),
        }
    }
    if !current.is_empty() {
        out.push(current);
    }
    out
}

fn to_scalar_string(value: &Value) -> Option<String> {
    match value {
        Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_string())
            }
        }
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        Value::Null | Value::Array(_) | Value::Object(_) => None,
    }
}

fn recovery_path(grouping: &Map<String, Value>) -> Option<String> {
    let raw = grouping
        .get("recoveryPath")
        .or_else(|| grouping.get("resolveWhenJSONPath"))
        .and_then(Value::as_str)?;
    normalize_json_path(raw)
}

fn is_part_recovered(element: &Value, grouping: &Map<String, Value>, req_recovered: bool) -> bool {
    let Some(path) = recovery_path(grouping) else {
        return false;
    };
    let Some((_, suffix)) = split_at_wildcard(&path) else {
        return req_recovered;
    };
    if !element.is_object() || suffix.is_empty() {
        return false;
    }
    is_recovered_value(deep_find(element, &suffix), grouping)
}

fn is_request_recovered(body: &Value, grouping: &Map<String, Value>) -> bool {
    let Some(path) = recovery_path(grouping) else {
        return false;
    };
    let Some((prefix, suffix)) = split_at_wildcard(&path) else {
        return is_recovered_value(deep_find(body, &path), grouping);
    };
    let arr_val = if prefix.is_empty() {
        Some(body)
    } else {
        deep_find(body, &prefix)
    };
    let Some(arr) = arr_val.and_then(Value::as_array) else {
        return false;
    };
    if arr.is_empty() {
        return false;
    }
    arr.iter().all(|el| {
        if suffix.is_empty() {
            is_recovered_value(Some(el), grouping)
        } else {
            is_recovered_value(deep_find(el, &suffix), grouping)
        }
    })
}

fn is_recovered_value(found: Option<&Value>, grouping: &Map<String, Value>) -> bool {
    let filter_type = grouping
        .get("recoveryFilterType")
        .and_then(Value::as_str)
        .unwrap_or("Equal To");
    let expected = grouping
        .get("recoveryValue")
        .or_else(|| grouping.get("resolveWhenValue"))
        .and_then(to_scalar_string);
    let actual = found.and_then(to_scalar_string);

    match filter_type {
        "Is Empty" => actual.is_none(),
        "Is Not Empty" => actual.is_some(),
        "Equal To" => match (actual, expected) {
            (Some(a), Some(e)) => a.eq_ignore_ascii_case(&e),
            _ => false,
        },
        "Not Equal To" => match (actual, expected) {
            (Some(a), Some(e)) => !a.eq_ignore_ascii_case(&e),
            _ => false,
        },
        "Contains" => match (actual, expected) {
            (Some(a), Some(e)) => a.to_ascii_lowercase().contains(&e.to_ascii_lowercase()),
            _ => false,
        },
        "Not Contains" => match (actual, expected) {
            (Some(a), Some(e)) => !a.to_ascii_lowercase().contains(&e.to_ascii_lowercase()),
            _ => false,
        },
        _ => truthy(found),
    }
}

#[cfg(test)]
mod grouping_unit_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn bracket_index_scalar_types_and_missing_key_recovery_cover_edge_branches() {
        let mut crit = Map::new();
        crit.insert("id".to_string(), json!("c1"));
        crit.insert(
            "incidentGrouping".to_string(),
            json!({
                "groupByJSONPath": "items[0].id",
                "recoveryPath": "status",
                "recoveryValue": "ok"
            }),
        );
        // Numeric, bool, and null scalar keys via array index segment `[0]`
        let _ = decide_for_matched_criteria(
            &json!({ "requestBody": { "items": [{ "id": 42 }], "status": "firing" } }),
            &crit,
            false,
        );
        let _ = decide_for_matched_criteria(
            &json!({ "requestBody": { "items": [{ "id": true }], "status": "firing" } }),
            &crit,
            false,
        );
        let _ = decide_for_matched_criteria(
            &json!({ "requestBody": { "items": [{ "id": null }], "status": "ok" } }),
            &crit,
            false,
        );
        let _ = decide_for_matched_criteria(
            &json!({ "requestBody": { "items": [{ "id": null }], "status": "firing" } }),
            &crit,
            false,
        );
        // Unconfigured / empty groupByJSONPath -> WholeMonitor { root_cause_note: None }
        let mut empty_grp = Map::new();
        empty_grp.insert(
            "incidentGrouping".to_string(),
            json!({ "groupByJSONPath": "  " }),
        );
        assert_eq!(
            decide_for_matched_criteria(&json!({}), &empty_grp, false),
            GroupingDecision::WholeMonitor {
                root_cause_note: None
            }
        );
    }
}
