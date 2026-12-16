//! What kube-bench found on a node (#9873, Node's `KubernetesNodeBenchmark`): the
//! chart's kube-bench pods write it as their container's termination message, read
//! into a block of the pod's stored spec (`spec.nodeBenchmark`).

use crate::js_builtins::{date_parse, is_js_white_space, trim};
use serde::{Deserialize, Serialize};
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

/// A message's list - `value.split(/\s+/)` of a text, JavaScript's whitespace (U+FEFF
/// among it, U+0085 not) - or a stored block's.
fn words_or_items(value: Option<&Value>) -> Vec<Value> {
    match value {
        Some(Value::String(text)) => text
            .split(is_js_white_space)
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

/// `readError`: why a run could not finish, on one line (`value.replace(/\s+/g, " ")
/// .trim()`, JavaScript's whitespace), and its end when it is longer than a block keeps,
/// where a log says what stopped it: its last [`NODE_BENCHMARK_ERROR_MAX_LENGTH`] UTF-16
/// units, as JavaScript's `slice` counts them. Where that cut falls inside a character
/// beyond U+FFFF, JavaScript keeps half of it, which no Rust string holds (nor Postgres'
/// jsonb, which refuses it): the half is left out.
fn read_error(value: Option<&Value>) -> Option<String> {
    let text = value?.as_str()?;
    let collapsed = text
        .split(is_js_white_space)
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if collapsed.is_empty() {
        return None;
    }
    let mut start = collapsed.len();
    let mut units = 0;
    for (index, c) in collapsed.char_indices().rev() {
        units += c.len_utf16();
        if units > NODE_BENCHMARK_ERROR_MAX_LENGTH {
            break;
        }
        start = index;
    }
    Some(collapsed[start..].to_string())
}

/// `readTime`: `new Date(value).toISOString()`, of a time `new Date` reads (as
/// [`date_parse`] reads one); `None` for an empty value or one that is no time.
pub fn read_time(value: Option<&str>) -> Option<String> {
    let value = value.filter(|value| !value.is_empty())?;
    date_parse(value).map(to_iso_string)
}

const MS_PER_DAY: i64 = 86_400_000;

/// `new Date(time).toISOString()`: "2026-11-19T22:41:07.000Z", a year before 0 or past
/// 9999 with its sign and six digits ("+275760-09-13T00:00:00.000Z").
fn to_iso_string(time: i64) -> String {
    let (year, month, day) = civil_from_days(time.div_euclid(MS_PER_DAY));
    let ms_of_day = time.rem_euclid(MS_PER_DAY);
    let year = if (0..=9999).contains(&year) {
        format!("{year:04}")
    } else if year < 0 {
        format!("-{:06}", -year)
    } else {
        format!("+{year:06}")
    };
    format!(
        "{year}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        ms_of_day / 3_600_000,
        ms_of_day / 60_000 % 60,
        ms_of_day / 1_000 % 60,
        ms_of_day % 1_000
    )
}

/// The year, month and day of a day counted from 1970-01-01 in the proleptic Gregorian
/// calendar (Howard Hinnant's `civil_from_days`, the inverse of the days `date_parse`
/// counts).
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let shifted = days + 719_468;
    let era = shifted.div_euclid(146_097);
    let day_of_era = shifted - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_from_march = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_from_march + 2) / 5 + 1;
    let month = if month_from_march < 10 {
        month_from_march + 3
    } else {
        month_from_march - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    (year, month, day)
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
    // `JSON.parse(message.trim())`, trimmed as JavaScript trims.
    let parsed: Value = serde_json::from_str(trim(message)).ok()?;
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

// ---------------------------------------------------------------------------
// A stored block as the compliance scoring reads it
// ---------------------------------------------------------------------------

/// `NodeBenchmarkTarget`: kube-bench's targets whose checks the Compliance page scores.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum NodeBenchmarkTarget {
    /// "master".
    #[serde(rename = "master")]
    Master,
    /// "etcd".
    #[serde(rename = "etcd")]
    Etcd,
    /// "controlplane".
    #[serde(rename = "controlplane")]
    ControlPlane,
    /// "node".
    #[serde(rename = "node")]
    Node,
}

impl NodeBenchmarkTarget {
    /// As kube-bench names the target.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Master => "master",
            Self::Etcd => "etcd",
            Self::ControlPlane => "controlplane",
            Self::Node => "node",
        }
    }

    /// The target of a name.
    pub fn parse(value: &str) -> Option<Self> {
        [Self::Master, Self::Etcd, Self::ControlPlane, Self::Node]
            .into_iter()
            .find(|target| target.as_str() == value)
    }
}

/// `KubernetesNodeBenchmarkBlock`: what one kube-bench run found on one node.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KubernetesNodeBenchmarkBlock {
    /// `version`.
    pub version: i64,
    /// `benchmark`: the benchmark kube-bench scored, "cis-1.12".
    pub benchmark: String,
    /// `targets`: the targets it ran on this node.
    #[serde(default)]
    pub targets: Vec<NodeBenchmarkTarget>,
    /// `pass`: scored checks, by their result.
    #[serde(default)]
    pub pass: Vec<String>,
    /// `fail`.
    #[serde(default)]
    pub fail: Vec<String>,
    /// `warn`: scored checks kube-bench could not check, or skipped.
    #[serde(default)]
    pub warn: Vec<String>,
    /// `manual`: the checks the benchmark marks manual, never scored.
    #[serde(default)]
    pub manual: Vec<String>,
    /// `error`: why kube-bench could not finish, as it said; no results then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// `finishedAt`: when the run finished, as the kubelet says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<String>,
}

impl KubernetesNodeBenchmarkBlock {
    /// `toNodeBenchmarkBlock`, typed: a stored block read back, defensively; `None` for
    /// anything else.
    pub fn from_stored(value: &Value) -> Option<Self> {
        to_node_benchmark_block(value).and_then(|block| serde_json::from_value(block).ok())
    }
}

// ---------------------------------------------------------------------------
// Benchmarks and their families
// ---------------------------------------------------------------------------
//
// kube-bench's benchmarks come in families that number their controls one way: the
// generic CIS Kubernetes Benchmark (cis-1.12, cis-1.11), whose sections 1 to 4 number
// them as OneUptime's CIS Kubernetes Benchmark v2.0 does, and the managed platforms'
// (CIS Amazon EKS, GKE and AKS Benchmarks), which score only the worker nodes, in a
// section 3 of their own. A family's controls are scored under a requirement that names
// the family where its numbers are its own: "EKS 3.2.1", never "3.2.1".

/// `NodeBenchmarkFamily`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum NodeBenchmarkFamily {
    /// "cis": the generic CIS Kubernetes Benchmark.
    #[serde(rename = "cis")]
    Cis,
    /// "eks".
    #[serde(rename = "eks")]
    Eks,
    /// "gke".
    #[serde(rename = "gke")]
    Gke,
    /// "aks".
    #[serde(rename = "aks")]
    Aks,
}

impl NodeBenchmarkFamily {
    /// As kube-bench's benchmark names start.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Cis => "cis",
            Self::Eks => "eks",
            Self::Gke => "gke",
            Self::Aks => "aks",
        }
    }

    /// The family of a name.
    pub fn parse(value: &str) -> Option<Self> {
        [Self::Cis, Self::Eks, Self::Gke, Self::Aks]
            .into_iter()
            .find(|family| family.as_str() == value)
    }

    /// `NODE_BENCHMARK_FAMILY_PREFIX`: the family's prefix on its requirements, none for
    /// the generic benchmark's.
    pub fn prefix(self) -> &'static str {
        match self {
            Self::Cis => "",
            Self::Eks => "EKS ",
            Self::Gke => "GKE ",
            Self::Aks => "AKS ",
        }
    }
}

/// `MANAGED_NODE_BENCHMARK_FAMILIES`: the managed platforms' families, whose control
/// plane is the provider's.
pub const MANAGED_NODE_BENCHMARK_FAMILIES: [NodeBenchmarkFamily; 3] = [
    NodeBenchmarkFamily::Eks,
    NodeBenchmarkFamily::Gke,
    NodeBenchmarkFamily::Aks,
];

/// `NODE_BENCHMARK_FOR_PROVIDER`: the benchmark each managed platform's cluster should
/// run, by the provider the agent names - the benchmark kube-bench v0.16.0 ships newest.
pub const NODE_BENCHMARK_FOR_PROVIDER: [(&str, &str); 3] = [
    ("EKS", "eks-1.8.0"),
    ("GKE", "gke-1.9.0"),
    ("AKS", "aks-1.8"),
];

/// The benchmark `NODE_BENCHMARK_FOR_PROVIDER` gives a provider.
pub fn node_benchmark_for_provider(provider: &str) -> Option<&'static str> {
    NODE_BENCHMARK_FOR_PROVIDER
        .iter()
        .find(|(name, _)| *name == provider)
        .map(|(_, benchmark)| *benchmark)
}

/// Digits, 1 to 3 of them (`[0-9]{1,3}`).
fn is_short_number(text: &str) -> bool {
    (1..=3).contains(&text.len()) && text.bytes().all(|byte| byte.is_ascii_digit())
}

/// `GENERIC_NODE_CHECK`: `/^(2\.[0-9]{1,3}|[134]\.[0-9]{1,3}\.[0-9]{1,3})$/`.
fn is_generic_node_check(text: &str) -> bool {
    let parts: Vec<&str> = text.split('.').collect();
    match parts.as_slice() {
        ["2", second] => is_short_number(second),
        [first, second, third] => {
            matches!(*first, "1" | "3" | "4") && is_short_number(second) && is_short_number(third)
        }
        _ => false,
    }
}

/// `MANAGED_NODE_CHECK`: `/^3\.[0-9]{1,3}\.[0-9]{1,3}$/`.
fn is_managed_node_check(text: &str) -> bool {
    let parts: Vec<&str> = text.split('.').collect();
    matches!(parts.as_slice(), ["3", second, third] if is_short_number(second) && is_short_number(third))
}

/// `getNodeBenchmarkFamily`: a benchmark's family - `None` for one the page does not
/// score (rh-1.9, k3s-cis-1.9). The generic benchmark's names start `cis-<digit>`.
pub fn get_node_benchmark_family(benchmark: &str) -> Option<NodeBenchmarkFamily> {
    if benchmark
        .strip_prefix("cis-")
        .is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_digit()))
    {
        return Some(NodeBenchmarkFamily::Cis);
    }
    MANAGED_NODE_BENCHMARK_FAMILIES
        .into_iter()
        .find(|family| benchmark.starts_with(&format!("{}-", family.as_str())))
}

/// `getNodeBenchmarkRequirement`: the requirement a family's check is scored under,
/// "4.2.1", "EKS 3.2.1".
pub fn get_node_benchmark_requirement(family: NodeBenchmarkFamily, check_id: &str) -> String {
    format!("{}{check_id}", family.prefix())
}

/// `readNodeBenchmarkRequirement`: the family and check a requirement names, or `None`
/// for one no family's checks are scored under.
pub fn read_node_benchmark_requirement(requirement: &str) -> Option<(NodeBenchmarkFamily, String)> {
    for family in MANAGED_NODE_BENCHMARK_FAMILIES {
        if let Some(check_id) = requirement.strip_prefix(family.prefix()) {
            return is_managed_node_check(check_id).then(|| (family, check_id.to_string()));
        }
    }
    is_generic_node_check(requirement).then(|| (NodeBenchmarkFamily::Cis, requirement.to_string()))
}

/// `isNodeBenchmarkRequirement`.
pub fn is_node_benchmark_requirement(requirement: &str) -> bool {
    read_node_benchmark_requirement(requirement).is_some()
}

#[cfg(test)]
mod kube_bench_tests;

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
