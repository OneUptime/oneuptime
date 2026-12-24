//! Monitor check storage map builders for title, markdown, network devices, and probes.

use super::*;
use crate::monitor_types::is_metric_backed_monitor_type;
use serde_json::{Map, Value};

/// Where an incoming request has its JSON body as text, the fields in the order they were sent.
/// What reads the body as text reads this: neither `serde_json`'s objects nor a `jsonb` column
/// keep an order. Its secrets are not masked, so no copy that people read has it.
pub const REQUEST_BODY_TEXT: &str = "requestBodyText";

/// The monitor a record is written for, as its templates read it
/// (`setMonitorIdentity`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MonitorIdentity {
    pub id: String,
    pub name: Option<String>,
    pub description: Option<String>,
    pub slug: Option<String>,
    pub monitor_type: String,
}

/// `JSONFunctions.deserialize` then `JSON.stringify` of a check's date: a
/// `DateTime` as `Date.toJSON` writes it, `null` when it is no date.
pub(super) fn date_text(value: &Value) -> Json {
    let wrapped = value
        .get("_type")
        .and_then(Value::as_str)
        .is_some_and(|kind| kind == "DateTime");
    if !wrapped {
        return Json::from(value);
    }
    value
        .get("value")
        .and_then(Value::as_str)
        .and_then(|text| chrono::DateTime::parse_from_rfc3339(text).ok())
        .map_or(Json::Null, |date| {
            Json::String(
                date.with_timezone(&chrono::Utc)
                    .format("%Y-%m-%dT%H:%M:%S%.3fZ")
                    .to_string(),
            )
        })
}

/// `JSON.parse(responseBody || "{}")`, the body as it is where that throws,
/// and `{}` for a body that is an empty text (`buildTemplateStorageMap`).
pub(super) fn response_body(body: Option<&Value>) -> Json {
    let parsed = match body {
        None | Some(Value::Null) | Some(Value::Bool(false)) => Json::Object(Vec::new()),
        Some(Value::String(text)) if text.is_empty() => Json::Object(Vec::new()),
        Some(Value::Number(number)) if number.as_f64() == Some(0.0) => Json::Object(Vec::new()),
        Some(Value::String(text)) => {
            Json::parse(text).unwrap_or_else(|| Json::String(text.clone()))
        }
        Some(other) => Json::from(other),
    };
    match parsed {
        Json::String(text) if text.is_empty() => Json::Object(Vec::new()),
        other => other,
    }
}

/// The body of an incoming request, the JSON in it read; `None` when the request had none.
fn request_body(check: &Value) -> Option<Json> {
    let sent = check.get(REQUEST_BODY_TEXT).and_then(Value::as_str);
    if let Some(body) = sent.and_then(Json::parse) {
        return Some(body);
    }
    Some(match check.get("requestBody")? {
        Value::String(text) if !text.is_empty() => {
            Json::parse(text).unwrap_or_else(|| Json::String(text.clone()))
        }
        other => Json::from(other),
    })
}

/// Truncates `text` to one line of at most `MAX_EMAIL_VALUE_LENGTH_IN_TITLE` UTF-16 units
/// without splitting surrogate pairs (`MonitorTemplateUtil.toTitleLine`).
pub fn to_title_line(text: &str) -> String {
    let mut line = String::with_capacity(text.len());
    let mut prev_ws = true;
    for ch in text.chars() {
        if ch.is_whitespace() {
            if !prev_ws {
                line.push(' ');
                prev_ws = true;
            }
        } else {
            line.push(ch);
            prev_ws = false;
        }
    }
    let trimmed = line.trim_end();
    let units: Vec<u16> = trimmed.encode_utf16().collect();
    if units.len() <= MAX_EMAIL_VALUE_LENGTH_IN_TITLE {
        return trimmed.to_string();
    }
    let mut end = MAX_EMAIL_VALUE_LENGTH_IN_TITLE - 3;
    if (0xd800..=0xdbff).contains(&units[end - 1]) {
        end -= 1;
    }
    format!("{}...", String::from_utf16_lossy(&units[..end]))
}

/// Builds the storage map a title renders against (`MonitorTemplateUtil.buildTitleStorageMap`):
/// cuts sender-written Incoming Email fields and Exceptions fields to 150-char single lines so
/// they cannot crowd out a 500-char title.
pub fn title_storage_map(monitor_type: &str, map: &Json) -> Json {
    if monitor_type == "Incoming Email" {
        let Json::Object(entries) = map else {
            return map.clone();
        };
        let out = entries
            .iter()
            .map(|(k, v)| {
                if SENDER_WRITTEN_EMAIL_KEYS.contains(&k.as_str()) {
                    if let Json::String(s) = v {
                        return (k.clone(), Json::String(to_title_line(s)));
                    }
                }
                (k.clone(), v.clone())
            })
            .collect();
        return Json::Object(out);
    }
    if monitor_type == "Exceptions" {
        let Json::Object(entries) = map else {
            return map.clone();
        };
        let out = entries
            .iter()
            .map(|(k, v)| {
                if k == "exceptions" {
                    if let Json::Array(items) = v {
                        let mapped = items
                            .iter()
                            .map(|item| {
                                let Json::Object(fields) = item else {
                                    return item.clone();
                                };
                                Json::Object(
                                    fields
                                        .iter()
                                        .map(|(fk, fv)| {
                                            if fk != "url" {
                                                if let Json::String(s) = fv {
                                                    return (
                                                        fk.clone(),
                                                        Json::String(to_title_line(s)),
                                                    );
                                                }
                                            }
                                            (fk.clone(), fv.clone())
                                        })
                                        .collect(),
                                )
                            })
                            .collect();
                        return (k.clone(), Json::Array(mapped));
                    }
                }
                (k.clone(), v.clone())
            })
            .collect();
        return Json::Object(out);
    }
    map.clone()
}

/// Builds helpful read-only debugging commands (`SeriesDebugHints.buildMarkdownBlock`)
/// for a breaching series based on its labels and monitor type.
pub fn build_series_debug_commands(monitor_type: &str, labels: &Map<String, Value>) -> String {
    let pick = |keys: &[&str]| -> Option<String> {
        for key in keys {
            if let Some(s) = labels
                .get(*key)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                return Some(s.to_string());
            }
        }
        None
    };

    let mut commands: Vec<String> = Vec::new();
    let k8s_ns = pick(&["resource.k8s.namespace.name", "k8s.namespace.name"]);
    let k8s_pod = pick(&["resource.k8s.pod.name", "k8s.pod.name"]);
    let k8s_node = pick(&["resource.k8s.node.name", "k8s.node.name"]);
    let k8s_container = pick(&["resource.k8s.container.name", "k8s.container.name"]);
    let docker_container = pick(&[
        "resource.container.name",
        "container.name",
        "resource.container.id",
        "container.id",
    ]);
    let host_name = pick(&[
        "resource.host.name",
        "host.name",
        "resource.oneuptime.host.name",
        "oneuptime.host.name",
    ]);

    if let Some(pod) = k8s_pod {
        let ns_flag = k8s_ns
            .as_deref()
            .map(|ns| format!(" -n {ns}"))
            .unwrap_or_default();
        commands.push(format!("- `kubectl describe pod {pod}{ns_flag}`"));
        if let Some(container) = k8s_container {
            commands.push(format!(
                "- `kubectl logs {pod}{ns_flag} -c {container} --tail=100`"
            ));
        } else {
            commands.push(format!("- `kubectl logs {pod}{ns_flag} --tail=100`"));
        }
    } else if let Some(node) = k8s_node {
        commands.push(format!("- `kubectl describe node {node}`"));
        commands.push(format!("- `kubectl top node {node}`"));
    } else if let Some(container) = docker_container {
        let cli = if monitor_type == "Podman" {
            "podman"
        } else {
            "docker"
        };
        commands.push(format!("- `{cli} inspect {container}`"));
        commands.push(format!("- `{cli} logs --tail 100 {container}`"));
    } else if let Some(host) = host_name {
        if let Some(disk) = pick(&["diskPath", "system.filesystem.mountpoint"]) {
            commands.push(format!("- `ssh {host} df -h {disk}`"));
        } else {
            commands.push(format!("- `ssh {host} uptime && df -h && free -m`"));
        }
    }

    commands.join("\n")
}

fn copy_entry(entries: &mut Vec<(String, Json)>, key: &str, value: Option<&Value>) {
    if let Some(value) = value {
        entries.push((key.to_string(), Json::from(value)));
    }
}

fn copy_entry_if_present(entries: &mut Vec<(String, Json)>, key: &str, value: Option<&Value>) {
    if let Some(value) = value.filter(|v| !v.is_null()) {
        entries.push((key.to_string(), Json::from(value)));
    }
}

fn copy_date_entry(entries: &mut Vec<(String, Json)>, key: &str, value: Option<&Value>) {
    if let Some(value) = value.filter(|v| !v.is_null()) {
        entries.push((key.to_string(), date_text(value)));
    }
}

fn populate_server_storage_map(entries: &mut Vec<(String, Json)>, check: &Value) {
    copy_entry(entries, "hostname", check.get("hostname"));
    if let Some(ts) = check.get("requestReceivedAt") {
        entries.push(("requestReceivedAt".to_string(), date_text(ts)));
    }
    copy_entry(entries, "failureCause", check.get("failureCause"));
    if let Some(infra) = check.get("basicInfrastructureMetrics") {
        if let Some(cpu) = infra.get("cpuMetrics") {
            copy_entry(entries, "cpuUsagePercent", cpu.get("percentUsed"));
            copy_entry(entries, "cpuCores", cpu.get("cores"));
        }
        if let Some(mem) = infra.get("memoryMetrics") {
            copy_entry(entries, "memoryUsagePercent", mem.get("percentUsed"));
            copy_entry(entries, "memoryFreePercent", mem.get("percentFree"));
            copy_entry(entries, "memoryTotalBytes", mem.get("total"));
        }
        if let Some(disks) = infra.get("diskMetrics").and_then(Value::as_array) {
            let mapped: Vec<Json> = disks
                .iter()
                .map(|disk| {
                    let mut fields = Vec::new();
                    copy_entry(&mut fields, "diskPath", disk.get("diskPath"));
                    copy_entry(&mut fields, "usagePercent", disk.get("percentUsed"));
                    copy_entry(&mut fields, "freePercent", disk.get("percentFree"));
                    copy_entry(&mut fields, "totalBytes", disk.get("total"));
                    object(fields)
                })
                .collect();
            entries.push(("diskMetrics".to_string(), Json::Array(mapped)));
        }
    }
    if let Some(procs) = check.get("processes").and_then(Value::as_array) {
        let mapped: Vec<Json> = procs
            .iter()
            .map(|proc_val| {
                let mut fields = Vec::new();
                copy_entry(&mut fields, "pid", proc_val.get("pid"));
                copy_entry(&mut fields, "name", proc_val.get("name"));
                copy_entry(&mut fields, "command", proc_val.get("command"));
                object(fields)
            })
            .collect();
        entries.push(("processes".to_string(), Json::Array(mapped)));
    }
}

fn populate_dns_ntp_domain_storage_map(
    monitor_type: &str,
    entries: &mut Vec<(String, Json)>,
    check: &Value,
) {
    match monitor_type {
        "DNS" => {
            copy_entry(entries, "isOnline", check.get("isOnline"));
            let dns = check.get("dnsResponse");
            copy_entry_if_present(
                entries,
                "responseTimeInMs",
                dns.and_then(|d| d.get("responseTimeInMs"))
                    .or_else(|| check.get("responseTimeInMs")),
            );
            copy_entry_if_present(
                entries,
                "failureCause",
                dns.and_then(|d| d.get("failureCause"))
                    .or_else(|| check.get("failureCause")),
            );
            copy_entry_if_present(
                entries,
                "isTimeout",
                dns.and_then(|d| d.get("isTimeout"))
                    .or_else(|| check.get("isTimeout")),
            );
            copy_entry_if_present(
                entries,
                "isDnssecValid",
                dns.and_then(|d| d.get("isDnssecValid")),
            );
            if let Some(records) = dns.and_then(|d| d.get("records")).and_then(Value::as_array) {
                let mapped: Vec<Json> = records
                    .iter()
                    .map(|rec| {
                        let mut fields = Vec::new();
                        copy_entry_if_present(&mut fields, "type", rec.get("type"));
                        copy_entry_if_present(&mut fields, "value", rec.get("value"));
                        copy_entry_if_present(&mut fields, "ttl", rec.get("ttl"));
                        object(fields)
                    })
                    .collect();
                let values: Vec<Json> = records
                    .iter()
                    .filter_map(|rec| rec.get("value").map(Json::from))
                    .collect();
                entries.push(("records".to_string(), Json::Array(mapped)));
                entries.push(("recordValues".to_string(), Json::Array(values)));
            }
        }
        "NTP" => {
            copy_entry(entries, "isOnline", check.get("isOnline"));
            let ntp = check.get("ntpResponse");
            copy_entry_if_present(
                entries,
                "isSynchronized",
                ntp.and_then(|n| n.get("isSynchronized")),
            );
            copy_entry_if_present(
                entries,
                "responseTimeInMs",
                ntp.and_then(|n| n.get("responseTimeInMs"))
                    .or_else(|| check.get("responseTimeInMs")),
            );
            copy_entry_if_present(
                entries,
                "failureCause",
                ntp.and_then(|n| n.get("failureCause"))
                    .or_else(|| check.get("failureCause")),
            );
            copy_entry_if_present(
                entries,
                "isTimeout",
                ntp.and_then(|n| n.get("isTimeout"))
                    .or_else(|| check.get("isTimeout")),
            );
            for key in [
                "serverAddress",
                "port",
                "stratum",
                "kissCode",
                "leapIndicator",
                "referenceId",
                "clockOffsetInMs",
                "roundTripDelayInMs",
                "rootDelayInMs",
                "rootDispersionInMs",
            ] {
                copy_entry_if_present(entries, key, ntp.and_then(|n| n.get(key)));
            }
            for date_key in ["serverTime", "referenceTime"] {
                copy_date_entry(entries, date_key, ntp.and_then(|n| n.get(date_key)));
            }
        }
        "Domain" => {
            copy_entry(entries, "isOnline", check.get("isOnline"));
            let dom = check.get("domainResponse");
            copy_entry_if_present(
                entries,
                "responseTimeInMs",
                dom.and_then(|d| d.get("responseTimeInMs"))
                    .or_else(|| check.get("responseTimeInMs")),
            );
            copy_entry_if_present(
                entries,
                "failureCause",
                dom.and_then(|d| d.get("failureCause"))
                    .or_else(|| check.get("failureCause")),
            );
            for key in [
                "domainName",
                "registrar",
                "nameServers",
                "domainStatus",
                "dnssec",
                "lookupMethod",
            ] {
                copy_entry_if_present(entries, key, dom.and_then(|d| d.get(key)));
            }
            for date_key in ["createdDate", "updatedDate", "expiresDate"] {
                copy_date_entry(entries, date_key, dom.and_then(|d| d.get(date_key)));
            }
        }
        "DNSSEC" => {
            copy_entry(entries, "isOnline", check.get("isOnline"));
            let dnssec = check.get("dnssecResponse");
            copy_entry_if_present(
                entries,
                "responseTimeInMs",
                dnssec
                    .and_then(|d| d.get("responseTimeInMs"))
                    .or_else(|| check.get("responseTimeInMs")),
            );
            copy_entry_if_present(
                entries,
                "failureCause",
                dnssec
                    .and_then(|d| d.get("failureCause"))
                    .or_else(|| check.get("failureCause")),
            );
            for key in [
                "domainName",
                "isZoneSigned",
                "isParentDsPresent",
                "isChainValid",
                "resolverConsensusAd",
                "isNameserverConsistent",
                "daysUntilSignatureExpiry",
            ] {
                copy_entry_if_present(entries, key, dnssec.and_then(|d| d.get(key)));
            }
            copy_date_entry(
                entries,
                "earliestSignatureExpiration",
                dnssec.and_then(|d| d.get("earliestSignatureExpiration")),
            );
            if let Some(arr) = dnssec
                .and_then(|d| d.get("dnskeys"))
                .and_then(Value::as_array)
            {
                entries.push(("dnskeyCount".to_string(), Json::Number(arr.len() as f64)));
            }
            if let Some(arr) = dnssec
                .and_then(|d| d.get("parentDsRecords"))
                .and_then(Value::as_array)
            {
                entries.push(("dsRecordCount".to_string(), Json::Number(arr.len() as f64)));
            }
            if let Some(arr) = dnssec
                .and_then(|d| d.get("rrsigs"))
                .and_then(Value::as_array)
            {
                entries.push(("rrsigCount".to_string(), Json::Number(arr.len() as f64)));
            }
        }
        _ => {}
    }
}

fn populate_database_and_status_page_storage_map(
    monitor_type: &str,
    entries: &mut Vec<(String, Json)>,
    check: &Value,
) {
    match monitor_type {
        "SQL Query" => {
            copy_entry(entries, "isOnline", check.get("isOnline"));
            let sql = check
                .get("sqlQueryResponse")
                .or_else(|| check.get("sqlResponse"));
            copy_entry_if_present(
                entries,
                "responseTimeInMs",
                sql.and_then(|s| s.get("responseTimeInMs"))
                    .or_else(|| check.get("responseTimeInMs")),
            );
            copy_entry_if_present(
                entries,
                "failureCause",
                sql.and_then(|s| s.get("failureCause"))
                    .or_else(|| check.get("failureCause")),
            );
            copy_entry_if_present(
                entries,
                "isTimeout",
                sql.and_then(|s| s.get("isTimeout"))
                    .or_else(|| check.get("isTimeout")),
            );
            copy_entry_if_present(
                entries,
                "connectionError",
                sql.and_then(|s| s.get("connectionError")),
            );
            copy_entry_if_present(entries, "rowCount", sql.and_then(|s| s.get("rowCount")));
            copy_entry_if_present(entries, "rows", sql.and_then(|s| s.get("rows")));
            copy_entry_if_present(entries, "columns", sql.and_then(|s| s.get("columns")));
            if let Some(first) = sql
                .and_then(|s| s.get("rows"))
                .and_then(Value::as_array)
                .and_then(|arr| arr.first())
            {
                entries.push(("firstRow".to_string(), Json::from(first)));
            }
        }
        "Database" => {
            copy_entry(entries, "isOnline", check.get("isOnline"));
            let db = check.get("databaseMonitorResponse");
            copy_entry_if_present(
                entries,
                "responseTimeInMs",
                db.and_then(|d| d.get("responseTimeInMs"))
                    .or_else(|| check.get("responseTimeInMs")),
            );
            copy_entry_if_present(
                entries,
                "failureCause",
                db.and_then(|d| d.get("failureCause"))
                    .or_else(|| check.get("failureCause")),
            );
            copy_entry_if_present(
                entries,
                "connectionError",
                db.and_then(|d| d.get("connectionError")),
            );
            copy_entry_if_present(
                entries,
                "engineVersion",
                db.and_then(|d| d.get("engineVersion")),
            );
            let collected = db
                .and_then(|d| d.get("collectedGroups"))
                .and_then(Value::as_array)
                .map(|arr| Json::Array(arr.iter().map(Json::from).collect()))
                .unwrap_or_else(|| Json::Array(Vec::new()));
            entries.push(("collectedGroups".to_string(), collected));
            let unavailable_raw = db
                .and_then(|d| d.get("unavailableGroups"))
                .and_then(Value::as_array);
            let mut unavailable_mapped = Vec::new();
            let mut issue_parts = Vec::new();
            if let Some(arr) = unavailable_raw {
                for status in arr {
                    let mut fields = Vec::new();
                    copy_entry_if_present(&mut fields, "group", status.get("group"));
                    copy_entry_if_present(&mut fields, "reason", status.get("reason"));
                    copy_entry_if_present(&mut fields, "message", status.get("message"));
                    copy_entry_if_present(&mut fields, "remediation", status.get("remediation"));
                    unavailable_mapped.push(object(fields));
                    let grp = status
                        .get("group")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    let msg = status
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    if !grp.is_empty() || !msg.is_empty() {
                        issue_parts.push(format!("{grp}: {msg}"));
                    }
                }
            }
            entries.push((
                "unavailableGroups".to_string(),
                Json::Array(unavailable_mapped),
            ));
            entries.push((
                "collectionIssueSummary".to_string(),
                Json::String(issue_parts.join("; ")),
            ));
            let metrics = db
                .and_then(|d| d.get("metrics"))
                .filter(|v| v.is_object())
                .map(Json::from)
                .unwrap_or_else(|| Json::Object(Vec::new()));
            entries.push(("metrics".to_string(), metrics));
        }
        "External Status Page" => {
            copy_entry(entries, "isOnline", check.get("isOnline"));
            let esp = check.get("externalStatusPageResponse");
            copy_entry_if_present(
                entries,
                "responseTimeInMs",
                esp.and_then(|e| e.get("responseTimeInMs"))
                    .or_else(|| check.get("responseTimeInMs")),
            );
            copy_entry_if_present(
                entries,
                "failureCause",
                esp.and_then(|e| e.get("failureCause"))
                    .or_else(|| check.get("failureCause")),
            );
            copy_entry_if_present(
                entries,
                "overallStatus",
                esp.and_then(|e| e.get("overallStatus")),
            );
            copy_entry_if_present(
                entries,
                "activeIncidentCount",
                esp.and_then(|e| e.get("activeIncidentCount")),
            );
            copy_entry_if_present(entries, "provider", esp.and_then(|e| e.get("provider")));
            copy_entry_if_present(
                entries,
                "componentGroup",
                esp.and_then(|e| e.get("componentGroupName")),
            );
            let comp_names_vec: Vec<String> = esp
                .and_then(|e| e.get("componentNames"))
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(ToString::to_string)
                        .collect()
                })
                .unwrap_or_default();
            let single_comp = esp
                .and_then(|e| e.get("componentName"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty());
            if let Some(name) = single_comp {
                entries.push(("componentName".to_string(), Json::String(name.to_string())));
                let names_arr = if comp_names_vec.is_empty() {
                    vec![Json::String(name.to_string())]
                } else {
                    comp_names_vec.into_iter().map(Json::String).collect()
                };
                entries.push(("componentNames".to_string(), Json::Array(names_arr)));
            } else if !comp_names_vec.is_empty() {
                entries.push((
                    "componentName".to_string(),
                    Json::String(comp_names_vec.join(", ")),
                ));
                entries.push((
                    "componentNames".to_string(),
                    Json::Array(comp_names_vec.into_iter().map(Json::String).collect()),
                ));
            }
            if let Some(comps) = esp
                .and_then(|e| e.get("componentStatuses"))
                .and_then(Value::as_array)
            {
                let mapped: Vec<Json> = comps
                    .iter()
                    .map(|c| {
                        let mut fields = Vec::new();
                        copy_entry_if_present(&mut fields, "name", c.get("name"));
                        copy_entry_if_present(&mut fields, "status", c.get("status"));
                        copy_entry_if_present(&mut fields, "description", c.get("description"));
                        copy_entry_if_present(&mut fields, "groupName", c.get("groupName"));
                        object(fields)
                    })
                    .collect();
                entries.push(("componentStatuses".to_string(), Json::Array(mapped)));
            }
        }
        _ => {}
    }
}

/// The values a check's templates read (`MonitorTemplateUtil.buildTemplateStorageMap`)
/// across EVERY monitor type supported by OneUptime.
pub fn storage_map(monitor: &MonitorIdentity, check: &Value) -> Json {
    let mut entries: Vec<(String, Json)> = Vec::new();
    match monitor.monitor_type.as_str() {
        "API" | "Website" => {
            entries.push((
                "responseBody".to_string(),
                response_body(check.get("responseBody")),
            ));
            copy_entry(
                &mut entries,
                "responseHeaders",
                check.get("responseHeaders"),
            );
            copy_entry(
                &mut entries,
                "responseStatusCode",
                check.get("responseCode"),
            );
            copy_entry(
                &mut entries,
                "responseTimeInMs",
                check.get("responseTimeInMs"),
            );
            copy_entry(&mut entries, "isOnline", check.get("isOnline"));
        }
        "Incoming Request" => {
            if let Some(body) = request_body(check) {
                entries.push(("requestBody".to_string(), body));
            }
            copy_entry(&mut entries, "requestHeaders", check.get("requestHeaders"));
            copy_entry(&mut entries, "requestMethod", check.get("requestMethod"));
            copy_date_entry(
                &mut entries,
                "incomingRequestReceivedAt",
                check.get("incomingRequestReceivedAt"),
            );
        }
        "Incoming Email" => {
            let text_or_empty = |key: &str| -> String {
                check
                    .get(key)
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string()
            };
            let subject = text_or_empty("emailSubject");
            let from = text_or_empty("emailFrom");
            let to = text_or_empty("emailTo");
            let body = text_or_empty("emailBody");
            let has_email = !subject.is_empty()
                || !from.is_empty()
                || !to.is_empty()
                || !body.is_empty()
                || check.get("onlyCheckForIncomingEmailReceivedAt") != Some(&Value::Bool(true));
            let received_at = if has_email {
                check
                    .get("emailReceivedAt")
                    .and_then(|v| match date_text(v) {
                        Json::String(s) => Some(s),
                        _ => None,
                    })
                    .unwrap_or_default()
            } else {
                String::new()
            };
            entries.push(("emailSubject".to_string(), Json::String(subject)));
            entries.push(("emailFrom".to_string(), Json::String(from)));
            entries.push(("emailTo".to_string(), Json::String(to)));
            entries.push(("emailBody".to_string(), Json::String(body)));
            entries.push(("emailReceivedAt".to_string(), Json::String(received_at)));
        }
        "Ping" | "IP" | "Port" => {
            for key in ["isOnline", "responseTimeInMs", "failureCause", "isTimeout"] {
                copy_entry(&mut entries, key, check.get(key));
            }
        }
        "SSL Certificate" => {
            copy_entry(&mut entries, "isOnline", check.get("isOnline"));
            let certificate = check.get("sslResponse");
            for key in [
                "isSelfSigned",
                "createdAt",
                "expiresAt",
                "commonName",
                "organizationalUnit",
                "organization",
                "locality",
                "state",
                "country",
                "serialNumber",
                "fingerprint",
                "fingerprint256",
            ] {
                if let Some(value) = certificate.and_then(|certificate| certificate.get(key)) {
                    entries.push((key.to_string(), date_text(value)));
                }
            }
            copy_entry(&mut entries, "failureCause", check.get("failureCause"));
        }
        "Server" => populate_server_storage_map(&mut entries, check),
        "Custom JavaScript Code" => {
            let cc = check.get("customCodeMonitorResponse");
            let exec_ms = cc.and_then(|c| {
                c.get("executionTimeInMS")
                    .or_else(|| c.get("executionTimeInMs"))
            });
            copy_entry_if_present(&mut entries, "executionTimeInMs", exec_ms);
            copy_entry_if_present(&mut entries, "result", cc.and_then(|c| c.get("result")));
            copy_entry_if_present(
                &mut entries,
                "scriptError",
                cc.and_then(|c| c.get("scriptError")),
            );
            let logs = cc
                .and_then(|c| c.get("logMessages"))
                .and_then(Value::as_array)
                .map(|arr| Json::Array(arr.iter().map(Json::from).collect()))
                .unwrap_or_else(|| Json::Array(Vec::new()));
            entries.push(("logMessages".to_string(), logs));
            copy_entry_if_present(&mut entries, "failureCause", check.get("failureCause"));
        }
        "Synthetic Monitor" => {
            let runs = check
                .get("syntheticMonitorResponse")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .map(|run| {
                            let mut fields = Vec::new();
                            let exec_ms = run
                                .get("executionTimeInMS")
                                .or_else(|| run.get("executionTimeInMs"));
                            copy_entry_if_present(&mut fields, "executionTimeInMs", exec_ms);
                            copy_entry_if_present(&mut fields, "result", run.get("result"));
                            copy_entry_if_present(
                                &mut fields,
                                "scriptError",
                                run.get("scriptError"),
                            );
                            let logs = run
                                .get("logMessages")
                                .and_then(Value::as_array)
                                .map(|l| Json::Array(l.iter().map(Json::from).collect()))
                                .unwrap_or_else(|| Json::Array(Vec::new()));
                            fields.push(("logMessages".to_string(), logs));
                            copy_entry_if_present(
                                &mut fields,
                                "screenshots",
                                run.get("screenshots"),
                            );
                            copy_entry_if_present(
                                &mut fields,
                                "browserType",
                                run.get("browserType"),
                            );
                            copy_entry_if_present(
                                &mut fields,
                                "screenSizeType",
                                run.get("screenSizeType"),
                            );
                            object(fields)
                        })
                        .collect()
                })
                .unwrap_or_default();
            entries.push(("syntheticResponses".to_string(), Json::Array(runs)));
            copy_entry_if_present(&mut entries, "failureCause", check.get("failureCause"));
        }
        "Network Device" => populate_network_device_storage_map(&mut entries, check),
        other @ ("DNS" | "NTP" | "Domain" | "DNSSEC") => {
            populate_dns_ntp_domain_storage_map(other, &mut entries, check);
        }
        other @ ("SQL Query" | "Database" | "External Status Page") => {
            populate_database_and_status_page_storage_map(other, &mut entries, check);
        }
        "Probe Status" => populate_probe_status_storage_map(&mut entries, check),
        "Exceptions" => {
            if let Some(cnt) = check.get("exceptionCount").and_then(Value::as_f64) {
                if cnt.is_finite() {
                    entries.push(("exceptionCount".to_string(), Json::Number(cnt)));
                }
            }
            let exceptions = check
                .get("exceptions")
                .and_then(Value::as_array)
                .map(|arr| Json::Array(arr.iter().map(Json::from).collect()))
                .unwrap_or_else(|| Json::Array(Vec::new()));
            entries.push(("exceptions".to_string(), exceptions));
        }
        other if is_metric_backed_monitor_type(other) => {
            let metric_name = check
                .pointer("/metricViewConfig/queryConfigs/0/metricQueryData/filterData/metricName")
                .or_else(|| check.get("metricName"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            entries.push(("metricName".to_string(), Json::String(metric_name)));
        }
        _ => {}
    }
    for key in [
        "seriesResourceSuffix",
        "seriesResourceSummary",
        "seriesResourceBlock",
        "seriesDebugCommands",
        "seriesResourceDebugCommands",
    ] {
        entries.push((key.to_string(), Json::String(String::new())));
    }
    push_monitor_identity(&mut entries, monitor);
    object(entries)
}

/// The monitor's own values, each it has (`setMonitorIdentity`).
pub(super) fn push_monitor_identity(entries: &mut Vec<(String, Json)>, monitor: &MonitorIdentity) {
    let mut identity = |key: &str, value: Option<&str>| {
        if let Some(value) = value.filter(|value| !value.is_empty()) {
            entries.push((key.to_string(), Json::String(value.to_string())));
        }
    };
    identity("monitorName", monitor.name.as_deref());
    identity("monitorId", Some(&monitor.id));
    identity("monitorDescription", monitor.description.as_deref());
    identity("monitorSlug", monitor.slug.as_deref());
    identity("monitorType", Some(&monitor.monitor_type));
}

/// The values a record's templates read before any check (`MonitorTemplateUtil
/// .buildStorageMapBeforeCheck`): the series' renderings, empty - nothing was reported, and a
/// monitor that is not grouped has none - and the monitor's own. A value only a check reports
/// is not in it, and a placeholder of one is left as written.
pub fn storage_map_before_check(monitor: &MonitorIdentity) -> Json {
    let mut entries: Vec<(String, Json)> = [
        "seriesResourceSuffix",
        "seriesResourceSummary",
        "seriesResourceBlock",
        "seriesDebugCommands",
    ]
    .iter()
    .map(|key| (key.to_string(), Json::String(String::new())))
    .collect();
    push_monitor_identity(&mut entries, monitor);
    object(entries)
}

pub(super) fn populate_network_device_storage_map(
    entries: &mut Vec<(String, Json)>,
    check: &Value,
) {
    let copy_if_present = |entries: &mut Vec<(String, Json)>, key: &str, value: Option<&Value>| {
        if let Some(value) = value.filter(|v| !v.is_null()) {
            entries.push((key.to_string(), Json::from(value)));
        }
    };
    if let Some(is_online) = check.get("isOnline") {
        entries.push(("isOnline".to_string(), Json::from(is_online)));
    }
    let snmp = check.get("snmpResponse");
    copy_if_present(
        entries,
        "responseTimeInMs",
        snmp.and_then(|s| s.get("responseTimeInMs")),
    );
    copy_if_present(
        entries,
        "failureCause",
        snmp.and_then(|s| s.get("failureCause"))
            .or_else(|| check.get("failureCause")),
    );
    copy_if_present(entries, "isTimeout", snmp.and_then(|s| s.get("isTimeout")));

    if let Some(oids) = snmp
        .and_then(|s| s.get("oidResponses"))
        .and_then(Value::as_array)
    {
        let mapped: Vec<Json> = oids
            .iter()
            .map(|o| {
                let mut fields = Vec::new();
                copy_if_present(&mut fields, "oid", o.get("oid"));
                copy_if_present(&mut fields, "name", o.get("name"));
                copy_if_present(&mut fields, "value", o.get("value"));
                copy_if_present(&mut fields, "type", o.get("type"));
                object(fields)
            })
            .collect();
        entries.push(("oidResponses".to_string(), Json::Array(mapped)));
        for o in oids {
            if let (Some(name), Some(val)) = (o.get("name").and_then(Value::as_str), o.get("value"))
            {
                if !name.is_empty() {
                    entries.push((name.to_string(), Json::from(val)));
                }
            }
        }
    }

    if let Some(ifaces) = snmp
        .and_then(|s| s.get("interfaces"))
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty())
    {
        let mut up_count = 0usize;
        let mut down_list: Vec<Json> = Vec::new();
        for iface in ifaces {
            let admin_up = iface
                .get("isAdministrativelyUp")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let oper_up = iface
                .get("isOperationallyUp")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if admin_up && oper_up {
                up_count += 1;
            } else if admin_up && !oper_up {
                let mut fields = Vec::new();
                copy_if_present(&mut fields, "name", iface.get("name"));
                let alias = iface
                    .get("alias")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                fields.push(("alias".to_string(), Json::String(alias)));
                copy_if_present(&mut fields, "interfaceIndex", iface.get("interfaceIndex"));
                down_list.push(object(fields));
            }
        }
        entries.push((
            "interfacesTotal".to_string(),
            Json::Number(ifaces.len() as f64),
        ));
        entries.push(("interfacesUp".to_string(), Json::Number(up_count as f64)));
        entries.push((
            "interfacesDown".to_string(),
            Json::Number(down_list.len() as f64),
        ));
        entries.push(("downInterfaces".to_string(), Json::Array(down_list)));
    }

    copy_if_present(
        entries,
        "interfaceWalkFailure",
        snmp.and_then(|s| s.get("interfaceWalkFailure")),
    );

    if let Some(tables) = snmp
        .and_then(|s| s.get("tables"))
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty())
    {
        let mut table_entries: Vec<(String, Json)> = Vec::new();
        for table in tables {
            let key = table.get("key").and_then(Value::as_str);
            if let Some(key) = key.filter(|key| !key.is_empty()) {
                table_entries.push((key.to_string(), snmp_table_variables(table)));
            }
        }
        if !table_entries.is_empty() {
            entries.push(("tables".to_string(), object(table_entries)));
        }
    }

    if let Some(sys) = snmp.and_then(|s| s.get("systemInfo")) {
        for field in ["sysName", "sysDescr", "sysObjectId", "sysLocation"] {
            let val = sys
                .get(field)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let already_set = entries.iter().any(|(k, _)| k == field);
            if !val.is_empty() || !already_set {
                if let Some(existing) = entries.iter_mut().find(|(k, _)| k == field) {
                    existing.1 = Json::String(val);
                } else {
                    entries.push((field.to_string(), Json::String(val)));
                }
            }
        }
    }

    if let Some(trap) = check.get("snmpTrapResponse").filter(|v| v.is_object()) {
        copy_if_present(
            entries,
            "trapOid",
            trap.get("trapOid").or_else(|| trap.get("oid")),
        );
        copy_if_present(
            entries,
            "trapSourceIp",
            trap.get("sourceIpAddress").or_else(|| trap.get("sourceIp")),
        );
        let varbinds_raw = trap
            .get("varbinds")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let varbinds: Vec<Json> = varbinds_raw
            .iter()
            .map(|vb| {
                let mut fields = Vec::new();
                copy_if_present(&mut fields, "oid", vb.get("oid"));
                copy_if_present(&mut fields, "value", vb.get("value"));
                object(fields)
            })
            .collect();
        entries.push(("trapVarbinds".to_string(), Json::Array(varbinds)));

        // Extract interface label and RMON alarm fields when present, defaulting to "".
        let mut trap_iface = trap
            .get("interfaceName")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let mut alarm_counter = String::new();
        let mut alarm_value = String::new();
        let mut alarm_threshold = String::new();
        let mut alarm_direction = String::new();
        let trap_oid = trap
            .get("trapOid")
            .or_else(|| trap.get("oid"))
            .and_then(Value::as_str)
            .unwrap_or_default();
        if trap_oid == "1.3.6.1.2.1.16.0.1" {
            alarm_direction = "rising".to_string();
        } else if trap_oid == "1.3.6.1.2.1.16.0.2" {
            alarm_direction = "falling".to_string();
        }
        for vb in &varbinds_raw {
            let oid = vb.get("oid").and_then(Value::as_str).unwrap_or_default();
            let val = vb
                .get("value")
                .map(|v| match v {
                    Value::String(s) => s.clone(),
                    other => other.to_string(),
                })
                .unwrap_or_default();
            if trap_iface.is_none()
                && (oid.starts_with("1.3.6.1.2.1.2.2.1.2.")
                    || oid.starts_with("1.3.6.1.2.1.31.1.1.1.1."))
                && !val.trim().is_empty()
            {
                trap_iface = Some(val.trim().to_string());
            } else if oid.starts_with("1.3.6.1.2.1.16.3.1.1.3.") {
                alarm_counter = val;
            } else if oid.starts_with("1.3.6.1.2.1.16.3.1.1.5.") {
                alarm_value = val;
            } else if (oid.starts_with("1.3.6.1.2.1.16.3.1.1.7.")
                || oid.starts_with("1.3.6.1.2.1.16.3.1.1.8."))
                && alarm_threshold.is_empty()
            {
                alarm_threshold = val;
            }
        }
        entries.push((
            "trapInterface".to_string(),
            Json::String(trap_iface.unwrap_or_default()),
        ));
        entries.push(("trapAlarmCounter".to_string(), Json::String(alarm_counter)));
        entries.push(("trapAlarmValue".to_string(), Json::String(alarm_value)));
        entries.push((
            "trapAlarmThreshold".to_string(),
            Json::String(alarm_threshold),
        ));
        entries.push((
            "trapAlarmDirection".to_string(),
            Json::String(alarm_direction),
        ));
    }
}

pub(super) fn populate_probe_status_storage_map(entries: &mut Vec<(String, Json)>, check: &Value) {
    let probes_raw = check
        .get("probes")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut connected_names: Vec<String> = Vec::new();
    let mut disconnected_names: Vec<String> = Vec::new();
    let mut behind_names: Vec<String> = Vec::new();
    let mut first_behind_work: Vec<String> = Vec::new();
    let mut probes_json: Vec<Json> = Vec::with_capacity(probes_raw.len());

    for p in &probes_raw {
        let name = p
            .get("probeName")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Probe")
            .to_string();
        let is_connected = p
            .get("isConnected")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let is_behind = p.get("isBehind").and_then(Value::as_bool).unwrap_or(false);
        let is_global = p
            .get("isGlobalProbe")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let last_alive = p
            .get("lastAliveAt")
            .and_then(|v| match date_text(v) {
                Json::String(s) => Some(s),
                _ => None,
            })
            .unwrap_or_default();

        if is_connected {
            connected_names.push(name.clone());
            if is_behind {
                if behind_names.is_empty() {
                    if let Some(arr) = p.get("behindOn").and_then(Value::as_array) {
                        first_behind_work = arr
                            .iter()
                            .filter_map(Value::as_str)
                            .map(ToString::to_string)
                            .collect();
                    }
                }
                behind_names.push(name.clone());
            }
        } else {
            disconnected_names.push(name.clone());
        }

        probes_json.push(object(vec![
            ("probeName".to_string(), Json::String(name)),
            ("isConnected".to_string(), Json::Bool(is_connected)),
            ("isBehind".to_string(), Json::Bool(is_behind)),
            ("isGlobalProbe".to_string(), Json::Bool(is_global)),
            ("lastAliveAt".to_string(), Json::String(last_alive)),
        ]));
    }

    let connected_count = if probes_raw.is_empty() {
        check
            .get("connectedProbeCount")
            .or_else(|| check.get("connectedProbesCount"))
            .and_then(Value::as_u64)
            .unwrap_or(0) as usize
    } else {
        connected_names.len()
    };
    let disconnected_count = if probes_raw.is_empty() {
        check
            .get("disconnectedProbeCount")
            .or_else(|| check.get("disconnectedProbesCount"))
            .and_then(Value::as_u64)
            .unwrap_or(0) as usize
    } else {
        disconnected_names.len()
    };
    let behind_count = if probes_raw.is_empty() {
        check
            .get("behindProbeCount")
            .or_else(|| check.get("probesBehindCount"))
            .and_then(Value::as_u64)
            .unwrap_or(0) as usize
    } else {
        behind_names.len()
    };

    let total = connected_count + disconnected_count;
    let summary = if total == 0 {
        "This monitor watches no probe that still exists.".to_string()
    } else if disconnected_count == 0 {
        if behind_count > 0 {
            if total == 1 {
                let on_monitors = first_behind_work.is_empty()
                    || first_behind_work
                        .iter()
                        .any(|w| w.eq_ignore_ascii_case("MonitorChecks"));
                let on_devices = first_behind_work
                    .iter()
                    .any(|w| w.eq_ignore_ascii_case("DevicePolls"));
                let work_clause = if on_monitors && on_devices {
                    "its monitors and network devices are checked less often than set"
                } else if on_devices {
                    "its network devices are polled less often than set"
                } else {
                    "its monitors are checked less often than set"
                };
                format!(
                    "{} is connected, but behind: {work_clause}.",
                    behind_names.join(", ")
                )
            } else {
                let verb = if behind_count == 1 { "is" } else { "are" };
                format!(
                    "All {total} probes are connected; {behind_count} {verb} behind: {}.",
                    behind_names.join(", ")
                )
            }
        } else if total == 1 {
            format!("{} is connected.", connected_names.join(", "))
        } else {
            format!("All {total} probes are connected.")
        }
    } else if total == 1 {
        format!("{} is disconnected.", disconnected_names.join(", "))
    } else {
        let verb = if disconnected_count == 1 { "is" } else { "are" };
        format!(
            "{disconnected_count} of {total} probes {verb} disconnected: {}.",
            disconnected_names.join(", ")
        )
    };

    entries.push(("probeStatusSummary".to_string(), Json::String(summary)));
    entries.push((
        "connectedProbeCount".to_string(),
        Json::Number(connected_count as f64),
    ));
    entries.push((
        "disconnectedProbeCount".to_string(),
        Json::Number(disconnected_count as f64),
    ));
    entries.push((
        "behindProbeCount".to_string(),
        Json::Number(behind_count as f64),
    ));
    entries.push((
        "connectedProbeNames".to_string(),
        Json::String(connected_names.join(", ")),
    ));
    entries.push((
        "disconnectedProbeNames".to_string(),
        Json::String(disconnected_names.join(", ")),
    ));
    entries.push((
        "behindProbeNames".to_string(),
        Json::String(behind_names.join(", ")),
    ));
    entries.push(("probes".to_string(), Json::Array(probes_json)));
}

/// The rows of an SNMP table a template can name. It writes a sentence, and no report.
const MAX_ROWS_OF_A_TABLE: usize = 50;

/// An SNMP table as templates read it: `{{tables.vpn.unhealthyRows.0.name}}`
/// (`SnmpTableTemplateUtil`).
fn snmp_table_variables(table: &Value) -> Json {
    let list = |field: &str| {
        table
            .get(field)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
    };
    let row_variables = |row: &Value| {
        let values = list("columns").map(|column| {
            let cell = column.get("oid").and_then(Value::as_str);
            let cell = cell.and_then(|oid| row.get("cells")?.get(oid)?.get("display"));
            let shown = cell.map_or_else(|| Json::String(String::new()), Json::from);
            (column_variable(column), shown)
        });
        let mut variables = Vec::new();
        copy_entry_if_present(&mut variables, "name", row.get("label"));
        copy_entry_if_present(&mut variables, "index", row.get("index"));
        variables.push(("values".to_string(), object(values.collect())));
        object(variables)
    };
    let is_unhealthy = |row: &Value| {
        let cells = row.get("cells").and_then(Value::as_object);
        let mut cells = cells.into_iter().flat_map(Map::values);
        cells.any(|cell| cell.get("isHealthy") == Some(&Value::Bool(false)))
    };
    let (mut rows, mut unhealthy_rows) = (Vec::new(), Vec::new());
    let (mut row_count, mut unhealthy_row_count) = (0.0, 0.0);
    for row in list("rows") {
        let shown = row_variables(row);
        if is_unhealthy(row) {
            unhealthy_row_count += 1.0;
            if unhealthy_rows.len() < MAX_ROWS_OF_A_TABLE {
                unhealthy_rows.push(shown.clone());
            }
        }
        row_count += 1.0;
        if rows.len() < MAX_ROWS_OF_A_TABLE {
            rows.push(shown);
        }
    }
    let mut variables = Vec::new();
    copy_entry_if_present(&mut variables, "name", table.get("name"));
    variables.extend([
        ("rowCount".to_string(), Json::Number(row_count)),
        ("rows".to_string(), Json::Array(rows)),
        (
            "unhealthyRowCount".to_string(),
            Json::Number(unhealthy_row_count),
        ),
        ("unhealthyRows".to_string(), Json::Array(unhealthy_rows)),
    ]);
    copy_entry_if_present(&mut variables, "failureCause", table.get("failureCause"));
    object(variables)
}

/// The name of a column in the path of a variable, which ends at a blank or a dot: "TX Power (dBm)"
/// is `tx_power_dbm`.
fn column_variable(column: &Value) -> String {
    let text = |field: &str| {
        column
            .get(field)
            .and_then(Value::as_str)
            .unwrap_or_default()
    };
    let words = text("name").to_lowercase();
    let words: Vec<&str> = words
        .split(|c: char| !c.is_ascii_lowercase() && !c.is_ascii_digit())
        .filter(|word| !word.is_empty())
        .collect();
    if words.is_empty() {
        return text("oid").replace('.', "_");
    }
    words.join("_")
}
