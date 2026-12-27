//! What a step of a monitor watches, as one text: its resource, metrics, filters, thresholds and
//! window. A monitor covers a recommendation when one of its steps has the text of the
//! recommendation's step.
//!
//! The Dashboard writes the texts it asks about with `MonitorRecommendationUtil`, so each part
//! here is written as `getFingerprintFromMonitorStep` and `serializeFingerprint` write it.

use crate::js;
use crate::metric_name::stored_metric_name;
use serde_json::Value;
use std::collections::BTreeSet;
use std::iter::once_with;

/// The settings a recommended monitor's step has one of: the first that is there is its kind.
const KINDS: [&str; 16] = [
    "kubernetesMonitor",
    "hostMonitor",
    "dockerMonitor",
    "dockerSwarmMonitor",
    "podmanMonitor",
    "proxmoxMonitor",
    "openstackMonitor",
    "vmwareMonitor",
    "xcpNgMonitor",
    "cephMonitor",
    "storageArrayMonitor",
    "iotMonitor",
    METRICS,
    TRACES,
    EXCEPTIONS,
    LOGS,
];
const METRICS: &str = "metricMonitor";
const TRACES: &str = "traceMonitor";
const EXCEPTIONS: &str = "exceptionMonitor";
const LOGS: &str = "logMonitor";

/// Where the settings name the resource a step watches.
const IDENTIFIERS: [&str; 7] = [
    "clusterIdentifier",
    "cloudIdentifier",
    "vcenterIdentifier",
    "hostIdentifier",
    "fleetIdentifier",
    "arrayIdentifier",
    "poolIdentifier",
];
/// The filters that keep a metric to one resource (`ATTRIBUTE_SCOPES`).
const METRIC_SCOPES: [&str; 4] = [
    "oneuptime.database.server.id",
    "oneuptime.data.store.id",
    "oneuptime.data.pipeline.id",
    "oneuptime.managed_device.connection.id",
];
/// The filters that keep logs to one resource (`LOG_SCOPE_RESOURCE_ATTRIBUTES`).
const LOG_SCOPES: [&str; 5] = [
    "resource.k8s.cluster.name",
    "resource.proxmox.cluster.name",
    "resource.openstack.cloud.name",
    "resource.xcp_ng.pool.id",
    "resource.storage.array.name",
];

const QUERY_ATTRIBUTES: &str = "/metricQueryData/filterData/attributes";
/// The window of a metric step that names none.
const DEFAULT_ROLLING_TIME: &str = "Past 1 Minute";
/// `MAX_LOG_MONITOR_GROUP_BY_ATTRIBUTES` and `MAX_LOG_MONITOR_GROUP_BY_ATTRIBUTE_LENGTH`.
const MAX_GROUP_BY_KEYS: usize = 10;
const MAX_GROUP_BY_KEY_LENGTH: usize = 256;

/// The steps of a monitor, as its `monitorSteps` column keeps them.
pub fn monitor_steps(column: Option<&Value>) -> &[Value] {
    list(column.and_then(|steps| opened(steps).get("monitorStepsInstanceArray")))
}

/// What `step` watches, or none for a step of a kind that is never recommended, such as a
/// website's.
pub fn step_fingerprint(step: &Value) -> Option<String> {
    let step = opened(step);
    let (kind, settings) = KINDS.iter().find_map(|kind| {
        let settings = step.get(*kind)?;
        (!js::is_falsy(Some(settings))).then_some((*kind, settings))
    })?;
    let queries = list(settings.pointer("/metricViewConfig/queryConfigs"));
    let formulas = list(settings.pointer("/metricViewConfig/formulaConfigs"));
    let resource = resource(kind, settings, queries);
    let others = other_settings(kind, settings, queries, &resource);
    serde_json::to_string(&(
        resource,
        kind,
        sorted(metric_names(queries)),
        sorted(texts_at(formulas, "/metricFormulaData/metricFormula")),
        sorted(texts_at(queries, "/metricAliasData/metricVariable")),
        sorted(queries.iter().map(|q| record(q.pointer(QUERY_ATTRIBUTES)))),
        sorted(conditions(step)),
        sorted(others),
    ))
    .ok()
}

/// The resource a step watches, or no text for a step that watches the whole project.
fn resource(kind: &str, settings: &Value, queries: &[Value]) -> String {
    let identifiers = IDENTIFIERS
        .iter()
        .filter_map(|field| settings.get(*field)?.as_str())
        .map(str::to_string);
    let metric_scopes = queries
        .iter()
        .filter_map(|query| query.pointer(QUERY_ATTRIBUTES))
        .flat_map(|attributes| METRIC_SCOPES.iter().filter_map(|key| attributes.get(*key)));
    let cloud_resources = queries
        .iter()
        .filter_map(|query| query.pointer("/eventScope/cloudResourceId"));
    let log_scopes = LOG_SCOPES
        .iter()
        .filter(|_| kind == LOGS)
        .filter_map(|key| settings.get("attributes")?.get(*key)?.as_str())
        .map(|name| js::trim(name).to_string());
    identifiers
        .chain(once_with(|| joined(settings.get("telemetryServiceIds"))))
        .chain(once_with(|| names(metric_scopes)))
        .chain(once_with(|| names(cloud_resources)))
        .chain(log_scopes)
        .find(|resource| !resource.is_empty())
        .unwrap_or_default()
}

/// Every condition of a step's criteria, those of its recovery among them.
fn conditions(step: &Value) -> impl Iterator<Item = String> + '_ {
    let criteria = step
        .get("monitorCriteria")
        .and_then(|criteria| opened(criteria).get("monitorCriteriaInstanceArray"));
    list(criteria)
        .iter()
        .flat_map(|criteria| list(opened(criteria).get("filters")))
        .map(|filter| {
            [
                "/checkOn",
                "/filterType",
                "/value",
                "/metricMonitorOptions/metricAlias",
            ]
            .map(|part| text(filter.pointer(part)))
            .join("|")
        })
}

/// What else a step asks, each as `name=value` (`getConfigValues`). What only some steps can
/// ask is named only where it is set.
fn other_settings(kind: &str, settings: &Value, queries: &[Value], resource: &str) -> Vec<String> {
    let named = |name: &str, write: fn(Option<&Value>) -> String| {
        format!("{name}={}", write(settings.get(name)))
    };
    let mut others: Vec<String> = Vec::new();
    let mut add_when_set = Vec::new();
    if kind == METRICS || !js::is_falsy(settings.get("metricViewConfig")) {
        let window = match text(settings.get("rollingTime")) {
            window if window.is_empty() && kind == METRICS => DEFAULT_ROLLING_TIME.to_string(),
            window => window,
        };
        others.push(format!("rollingTime={window}"));
        for flag in ["aggregatesWholeWindow", "judgeLatestReading"] {
            if settings.get(flag) == Some(&Value::Bool(true)) {
                others.push(format!("{flag}=true"));
            }
        }
        if resource.is_empty() {
            let keys = queries
                .iter()
                .flat_map(|query| list(query.pointer("/metricQueryData/groupByAttributeKeys")));
            add_when_set.push(("fleetGroupBy", names(keys)));
        }
    }
    match kind {
        TRACES => {
            others.extend([
                named("attributes", record),
                named("spanStatuses", joined),
                named("spanName", words),
                named("entityKeys", joined),
                named("lastXSecondsOfSpans", text),
            ]);
            let keys = group_by_keys(settings.get("groupByAttributes"));
            add_when_set.push(("groupByAttributes", keys));
        }
        EXCEPTIONS => {
            others.extend([
                named("exceptionTypes", joined),
                named("environments", names_in),
                named("message", words),
                named("entityKeys", joined),
                named("includeResolved", yes_or_no),
                named("includeArchived", yes_or_no),
                named("lastXSecondsOfExceptions", text),
            ]);
            let excluded = names_in(settings.get("excludedExceptionTypes"));
            add_when_set.push(("excludedExceptionTypes", excluded));
            if js::trim(&text(settings.get("unhandledOnly"))).eq_ignore_ascii_case("true") {
                others.push("unhandledOnly=true".to_string());
            }
        }
        LOGS => others.extend([
            named("attributes", record),
            named("severityTexts", joined),
            named("body", words),
            named("entityKeys", joined),
            named("lastXSecondsOfLogs", text),
            named("groupByAttributes", joined),
            named("resolvedByAttributes", record),
        ]),
        _ => {}
    }
    others.extend(
        add_when_set
            .into_iter()
            .filter(|(_, value)| !value.is_empty())
            .map(|(name, value)| format!("{name}={value}")),
    );
    others
}

/// What the envelope `{"_type": …, "value": …}` holds, or the value itself without one.
fn opened(json: &Value) -> &Value {
    json.get("value").unwrap_or(json)
}

fn list(value: Option<&Value>) -> &[Value] {
    value
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
}

/// In JavaScript's order of texts, by UTF-16 units.
fn sorted(texts: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut texts: Vec<String> = texts.into_iter().collect();
    texts.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
    texts
}

/// The metrics of the queries. A monitor may name one in the capitals its exporter writes.
fn metric_names(queries: &[Value]) -> impl Iterator<Item = String> + '_ {
    texts_at(queries, "/metricQueryData/filterData/metricName")
        .map(|name| stored_metric_name(&name))
}

/// The texts found at `pointer` in the `items`.
fn texts_at<'a>(items: &'a [Value], pointer: &'a str) -> impl Iterator<Item = String> + 'a {
    items
        .iter()
        .filter_map(move |item| item.pointer(pointer)?.as_str())
        .filter(|text| !text.is_empty())
        .map(str::to_string)
}

/// `String(value)`. A typed value, such as an id or a search, is the text it holds, and a filter
/// by patterns names the one it has, or all of them.
fn written(value: &Value) -> String {
    let is_by_patterns = matches!(
        value.get("_type").and_then(Value::as_str),
        Some("Wildcard" | "NotWildcard")
    );
    match value.get("value") {
        Some(held @ (Value::String(_) | Value::Number(_) | Value::Bool(_))) => js::to_string(held),
        Some(Value::Array(patterns)) if is_by_patterns => match patterns.as_slice() {
            [pattern] => js::to_string(pattern),
            patterns => {
                let patterns: Vec<String> = patterns.iter().map(js::to_string).collect();
                format!("({})", patterns.join(" OR "))
            }
        },
        _ => js::to_string(value),
    }
}

/// `String(value ?? "")`.
fn text(value: Option<&Value>) -> String {
    value
        .filter(|value| !value.is_null())
        .map(written)
        .unwrap_or_default()
}

/// `value || ""`.
fn words(value: Option<&Value>) -> String {
    text(value.filter(|value| !js::is_falsy(Some(value))))
}

/// `Boolean(value)`.
fn yes_or_no(value: Option<&Value>) -> String {
    (!js::is_falsy(value)).to_string()
}

/// A filter on attributes, however its keys are ordered (`getStableRecordKey`).
fn record(value: Option<&Value>) -> String {
    let mut entries: Vec<(&String, &Value)> = value
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .collect();
    entries.sort_by(|(a, _), (b, _)| a.encode_utf16().cmp(b.encode_utf16()));
    entries
        .into_iter()
        .map(|(key, value)| format!("{key}={}", written(value)))
        .collect::<Vec<_>>()
        .join(",")
}

/// A list as it is written, but for its order.
fn joined(value: Option<&Value>) -> String {
    sorted(list(value).iter().map(written)).join(",")
}

/// The names among `values`, each once and without the spaces around it.
fn names<'a>(values: impl IntoIterator<Item = &'a Value>) -> String {
    let names: BTreeSet<&str> = values
        .into_iter()
        .filter_map(Value::as_str)
        .map(js::trim)
        .filter(|name| !name.is_empty())
        .collect();
    sorted(names.into_iter().map(str::to_string)).join(",")
}

/// The names in a list, or the one name written without a list.
fn names_in(value: Option<&Value>) -> String {
    match value {
        Some(Value::Array(items)) => names(items),
        value => names(value),
    }
}

/// The attributes a trace step counts its spans by (`getGroupByAttributes`).
fn group_by_keys(value: Option<&Value>) -> String {
    let mut keys: Vec<String> = Vec::new();
    for key in list(value).iter().filter_map(Value::as_str).map(js::trim) {
        let usable = !key.is_empty()
            && js::length(key) <= MAX_GROUP_BY_KEY_LENGTH
            && key != "__proto__"
            && !keys.iter().any(|seen| seen == key);
        if usable && keys.len() < MAX_GROUP_BY_KEYS {
            keys.push(key.to_string());
        }
    }
    sorted(keys).join(",")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// `ou-domain-core`'s tests hold the text of every recommended monitor to what the
    /// Dashboard's code writes; this is one step of each shape.
    #[test]
    fn a_step_is_the_text_of_all_it_watches() {
        let metrics_of_every_host = json!({
            "_type": "MonitorStep",
            "value": {
                "metricMonitor": {
                    "rollingTime": "Past 5 Minutes",
                    "aggregatesWholeWindow": true,
                    "judgeLatestReading": true,
                    "metricViewConfig": {
                        "queryConfigs": [{
                            "metricAliasData": { "metricVariable": "busy" },
                            "metricQueryData": {
                                "filterData": {
                                    "metricName": "system.cpu.utilization",
                                    "attributes": {
                                        "state": "user",
                                        "cpu": 0,
                                        "name": { "_type": "NotWildcard", "value": ["a*", "b"] },
                                        "mode": { "_type": "Wildcard", "value": ["auto*"] },
                                    },
                                },
                                "groupByAttributeKeys": ["region", "host.name", " ", "region"],
                            },
                        }],
                        "formulaConfigs": [
                            { "metricFormulaData": { "metricFormula": "busy * 100" } },
                        ],
                    },
                },
                "monitorCriteria": { "value": { "monitorCriteriaInstanceArray": [
                    { "value": { "filters": [{
                        "checkOn": "Metric Value",
                        "filterType": "Greater Than",
                        "value": 80,
                        "metricMonitorOptions": { "metricAlias": "percent" },
                    }] } },
                    { "value": { "filters": [{ "checkOn": "Is Online" }] } },
                ] } },
            },
        });
        let spans = json!({ "traceMonitor": {
            "telemetryServiceIds": ["shop", { "_type": "ObjectID", "value": "pay" }],
            "attributes": { "http.method": "GET" },
            "spanStatuses": [2, 1],
            "spanName": "GET /items",
            "lastXSecondsOfSpans": 300,
            "groupByAttributes": ["service.name", " http.route ", "__proto__", 7],
        } });
        let exceptions = json!({ "exceptionMonitor": {
            "exceptionTypes": ["TypeError"],
            "environments": " eu ",
            "includeResolved": true,
            "lastXSecondsOfExceptions": 600,
            "excludedExceptionTypes": ["ANR", "ANR", "Abort"],
            "unhandledOnly": "true",
        } });
        let logs = json!({ "logMonitor": {
            "attributes": { "resource.k8s.cluster.name": "prod" },
            "severityTexts": ["Warning", "Error"],
            "body": "a \"timeout\"",
            "lastXSecondsOfLogs": 120,
            "groupByAttributes": ["pod"],
            "resolvedByAttributes": { "state": "ok" },
        } });
        let website = json!({ "monitorDestination": { "value": "https://example.com" } });
        for (step, text) in [
            (
                metrics_of_every_host,
                r#"["","metricMonitor",["system.cpu.utilization"],["busy * 100"],["busy"],["cpu=0,mode=auto*,name=(a* OR b),state=user"],["Is Online|||","Metric Value|Greater Than|80|percent"],["aggregatesWholeWindow=true","fleetGroupBy=host.name,region","judgeLatestReading=true","rollingTime=Past 5 Minutes"]]"#,
            ),
            (
                spans,
                r#"["pay,shop","traceMonitor",[],[],[],[],[],["attributes=http.method=GET","entityKeys=","groupByAttributes=http.route,service.name","lastXSecondsOfSpans=300","spanName=GET /items","spanStatuses=1,2"]]"#,
            ),
            (
                exceptions,
                r#"["","exceptionMonitor",[],[],[],[],[],["entityKeys=","environments=eu","exceptionTypes=TypeError","excludedExceptionTypes=ANR,Abort","includeArchived=false","includeResolved=true","lastXSecondsOfExceptions=600","message=","unhandledOnly=true"]]"#,
            ),
            (
                logs,
                r#"["prod","logMonitor",[],[],[],[],[],["attributes=resource.k8s.cluster.name=prod","body=a \"timeout\"","entityKeys=","groupByAttributes=pod","lastXSecondsOfLogs=120","resolvedByAttributes=state=ok","severityTexts=Error,Warning"]]"#,
            ),
            (website, ""),
        ] {
            let written = step_fingerprint(&step).unwrap_or_default();
            assert_eq!(written, text);
        }
    }

    #[test]
    fn the_steps_of_a_monitor_are_read_with_and_without_their_envelope() {
        let steps = json!({ "monitorStepsInstanceArray": [{ "id": 1 }, { "id": 2 }] });
        assert_eq!(monitor_steps(Some(&steps)).len(), 2);
        let sent = json!({ "_type": "MonitorSteps", "value": steps });
        assert_eq!(monitor_steps(Some(&sent)).len(), 2);
        for nothing in [None, Some(&json!(null)), Some(&json!({})), Some(&json!([]))] {
            assert!(monitor_steps(nothing).is_empty());
        }
    }
}
