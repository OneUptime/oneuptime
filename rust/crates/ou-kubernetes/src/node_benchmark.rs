//! What kube-bench found on a node (#9873, Node's `KubernetesNodeBenchmark`): the
//! chart's kube-bench pods write it as their container's termination message, read
//! into a block of the pod's stored spec (`spec.nodeBenchmark`).

use chrono::{DateTime, NaiveDate, SecondsFormat, Utc};
use serde_json::{json, Map, Value};
use std::collections::BTreeSet;

/// The label the chart's kube-bench pods carry, and its value.
pub const NODE_BENCHMARK_COMPONENT_LABEL: &str = "component";
/// `NODE_BENCHMARK_COMPONENT`.
pub const NODE_BENCHMARK_COMPONENT: &str = "node-benchmark";
/// The kube-bench container of those pods.
pub const NODE_BENCHMARK_CONTAINER: &str = "kube-bench";
/// The version of the message the chart writes.
pub const NODE_BENCHMARK_MESSAGE_VERSION: i64 = 1;
/// The version of the block stored on the pod.
pub const NODE_BENCHMARK_BLOCK_VERSION: i64 = 1;
/// The longest termination message the kubelet keeps.
pub const NODE_BENCHMARK_MESSAGE_MAX_LENGTH: usize = 4096;
/// The most checks of one result a block keeps.
const MAX_CHECKS: usize = 500;
/// The longest error a block keeps (its end).
pub const NODE_BENCHMARK_ERROR_MAX_LENGTH: usize = 300;

/// The targets kube-bench runs, in Node's order.
pub const NODE_BENCHMARK_TARGETS: [&str; 4] = ["master", "etcd", "controlplane", "node"];

/// `isNodeBenchmarkCheckId`: `^[0-9]{1,3}(\.[0-9]{1,3}){0,4}$`.
pub fn is_node_benchmark_check_id(value: &str) -> bool {
    let parts: Vec<&str> = value.split('.').collect();
    (1..=5).contains(&parts.len())
        && parts
            .iter()
            .all(|part| (1..=3).contains(&part.len()) && part.bytes().all(|b| b.is_ascii_digit()))
}

/// `isNodeBenchmarkName`: at most 40 characters of `^[a-z][a-z0-9]*(-[a-z0-9.]+)+$`.
pub fn is_node_benchmark_name(value: &str) -> bool {
    if value.len() > 40 {
        return false;
    }
    let mut groups = value.split('-');
    let Some(head) = groups.next() else {
        return false;
    };
    let mut head_chars = head.chars();
    if !head_chars.next().is_some_and(|c| c.is_ascii_lowercase())
        || !head_chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
    {
        return false;
    }
    let rest: Vec<&str> = groups.collect();
    !rest.is_empty()
        && rest.iter().all(|group| {
            !group.is_empty()
                && group
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '.')
        })
}

fn compare_check_ids(a: &str, b: &str) -> std::cmp::Ordering {
    let number = |part: &str| part.parse::<f64>().unwrap_or(f64::NAN);
    let left: Vec<f64> = a.split('.').map(number).collect();
    let right: Vec<f64> = b.split('.').map(number).collect();
    for index in 0..left.len().max(right.len()) {
        let difference =
            left.get(index).copied().unwrap_or(-1.0) - right.get(index).copied().unwrap_or(-1.0);
        if difference != 0.0 && !difference.is_nan() {
            return if difference < 0.0 {
                std::cmp::Ordering::Less
            } else {
                std::cmp::Ordering::Greater
            };
        }
    }
    std::cmp::Ordering::Equal
}

/// `sortCheckIds`: each id once, in check order.
pub fn sort_check_ids<'a>(ids: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut unique: Vec<String> = Vec::new();
    for id in ids {
        if seen.insert(id.to_string()) {
            unique.push(id.to_string());
        }
    }
    unique.sort_by(|a, b| compare_check_ids(a, b));
    unique
}

fn words_or_items(value: Option<&Value>) -> Vec<Value> {
    match value {
        Some(Value::String(text)) => text
            .split(char::is_whitespace)
            .map(|word| Value::String(word.to_string()))
            .collect(),
        Some(Value::Array(items)) => items.clone(),
        _ => Vec::new(),
    }
}

fn read_check_ids(value: Option<&Value>) -> Vec<String> {
    let items = words_or_items(value);
    let ids: Vec<&str> = items
        .iter()
        .filter_map(Value::as_str)
        .filter(|id| is_node_benchmark_check_id(id))
        .take(MAX_CHECKS)
        .collect();
    sort_check_ids(ids)
}

fn read_targets(value: Option<&Value>) -> Vec<String> {
    let items = words_or_items(value);
    let named: BTreeSet<&str> = items.iter().filter_map(Value::as_str).collect();
    NODE_BENCHMARK_TARGETS
        .iter()
        .filter(|target| named.contains(*target))
        .map(|target| (*target).to_string())
        .collect()
}

fn read_error(value: Option<&Value>) -> Option<String> {
    let text = value?.as_str()?;
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return None;
    }
    let chars: Vec<char> = collapsed.chars().collect();
    let start = chars.len().saturating_sub(NODE_BENCHMARK_ERROR_MAX_LENGTH);
    Some(chars[start..].iter().collect())
}

/// `new Date(value).toISOString()` for the times the kubelet writes.
pub fn read_time(value: Option<&str>) -> Option<String> {
    let value = value.filter(|value| !value.is_empty())?;
    let parsed: DateTime<Utc> = DateTime::parse_from_rfc3339(value.trim())
        .map(|time| time.with_timezone(&Utc))
        .ok()
        .or_else(|| {
            NaiveDate::parse_from_str(value.trim(), "%Y-%m-%d")
                .ok()
                .and_then(|date| date.and_hms_opt(0, 0, 0))
                .map(|time| time.and_utc())
        })?;
    Some(parsed.to_rfc3339_opts(SecondsFormat::Millis, true))
}

fn read_block(plain: &Map<String, Value>, finished_at: Option<&str>) -> Option<Value> {
    let benchmark = plain
        .get("benchmark")
        .and_then(Value::as_str)
        .filter(|name| is_node_benchmark_name(name))?;
    let error = read_error(plain.get("error"));
    let read = |key: &str| {
        if error.is_some() {
            Vec::new()
        } else {
            read_check_ids(plain.get(key))
        }
    };
    // withoutRepeats: a check is in one result only, the worst.
    let fail: Vec<String> = sort_check_ids(read("fail").iter().map(String::as_str));
    let warn: Vec<String> = read("warn")
        .into_iter()
        .filter(|id| !fail.contains(id))
        .collect();
    let pass: Vec<String> = read("pass")
        .into_iter()
        .filter(|id| !fail.contains(id) && !warn.contains(id))
        .collect();
    let manual: Vec<String> = read("manual")
        .into_iter()
        .filter(|id| !fail.contains(id) && !warn.contains(id) && !pass.contains(id))
        .collect();
    if error.is_none() && pass.len() + fail.len() + warn.len() + manual.len() == 0 {
        return None;
    }
    let mut block = json!({
        "version": NODE_BENCHMARK_BLOCK_VERSION,
        "benchmark": benchmark,
        "targets": read_targets(plain.get("targets")),
        "pass": pass,
        "fail": fail,
        "warn": warn,
        "manual": manual,
    });
    if let Some(map) = block.as_object_mut() {
        if let Some(error) = error {
            map.insert("error".into(), Value::String(error));
        }
        if let Some(time) = read_time(finished_at) {
            map.insert("finishedAt".into(), Value::String(time));
        }
    }
    Some(block)
}

/// `readNodeBenchmarkMessage`: the block a kube-bench container's termination message
/// says, or `None` for a message that is not the chart's.
pub fn read_node_benchmark_message(message: &str, finished_at: Option<&str>) -> Option<Value> {
    if crate::js::utf16_len(message) > NODE_BENCHMARK_MESSAGE_MAX_LENGTH {
        return None;
    }
    let parsed: Value = serde_json::from_str(message.trim()).ok()?;
    let plain = parsed.as_object()?;
    let version = plain.get("oneuptimeNodeBenchmark").and_then(Value::as_f64);
    if version != Some(NODE_BENCHMARK_MESSAGE_VERSION as f64) {
        return None;
    }
    read_block(plain, finished_at)
}

/// `toNodeBenchmarkBlock`: a stored block read back, or `None`.
pub fn to_node_benchmark_block(value: &Value) -> Option<Value> {
    let plain = value.as_object()?;
    if plain.get("version").and_then(Value::as_f64) != Some(NODE_BENCHMARK_BLOCK_VERSION as f64) {
        return None;
    }
    read_block(plain, plain.get("finishedAt").and_then(Value::as_str))
}

/// `isNodeBenchmarkPod`: whether the pod's labels make it one of the chart's kube-bench pods.
pub fn is_node_benchmark_pod(labels: &Map<String, Value>) -> bool {
    labels
        .get(NODE_BENCHMARK_COMPONENT_LABEL)
        .and_then(Value::as_str)
        == Some(NODE_BENCHMARK_COMPONENT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_charts_message_into_a_block() {
        let message = r#"{"oneuptimeNodeBenchmark":1,"benchmark":"cis-1.9","targets":"node master",
            "pass":"4.1.1 4.1.10 4.1.2","fail":["4.2.1","4.1.2"],"warn":"4.2.1 4.2.6","manual":"4.3.1 bogus"}"#;
        let block = read_node_benchmark_message(message, Some("2026-01-02T03:04:05Z"));
        assert_eq!(
            block,
            Some(json!({
                "version": 1,
                "benchmark": "cis-1.9",
                "targets": ["master", "node"],
                "pass": ["4.1.1", "4.1.10"],
                "fail": ["4.1.2", "4.2.1"],
                "warn": ["4.2.6"],
                "manual": ["4.3.1"],
                "finishedAt": "2026-01-02T03:04:05.000Z"
            }))
        );
    }

    #[test]
    fn refuses_what_is_not_the_charts() {
        assert_eq!(read_node_benchmark_message("not json", None), None);
        assert_eq!(
            read_node_benchmark_message(
                r#"{"oneuptimeNodeBenchmark":2,"benchmark":"cis-1.9","pass":"1.1"}"#,
                None
            ),
            None
        );
        assert_eq!(
            read_node_benchmark_message(
                r#"{"oneuptimeNodeBenchmark":1,"benchmark":"CIS","pass":"1.1"}"#,
                None
            ),
            None
        );
        assert_eq!(
            read_node_benchmark_message(
                r#"{"oneuptimeNodeBenchmark":1,"benchmark":"cis-1.9"}"#,
                None
            ),
            None
        );
        let errored = read_node_benchmark_message(
            r#"{"oneuptimeNodeBenchmark":1,"benchmark":"eks-1.8.0","error":"  failed\n to run ","pass":"1.1"}"#,
            None,
        );
        assert_eq!(
            errored.as_ref().and_then(|b| b.get("error")),
            Some(&json!("failed to run"))
        );
        assert_eq!(
            errored.as_ref().and_then(|b| b.get("pass")),
            Some(&json!([]))
        );
        assert!(is_node_benchmark_name("aks-1.8"));
        assert!(!is_node_benchmark_name("cis"));
        assert!(is_node_benchmark_check_id("1.2.3.4.5"));
        assert!(!is_node_benchmark_check_id("1.2.3.4.5.6"));
        assert!(!is_node_benchmark_check_id("1234"));
    }
}
