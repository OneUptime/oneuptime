//! What a tool's result was read from: the words that name it (Node's `AIReadTableWords`, in
//! English, as an MCP client shows them), and the page of the dashboard that shows it
//! (`deriveCitationTarget`, `buildCitationDeepLink`).

use chrono::{DateTime, Utc};
use ou_ai::{RedactionOptions, ToolResultSerializer};
use serde_json::{json, Map, Value};
use url::form_urlencoded;

use super::args::{iso, parse_date};
use crate::caller::{encode_uri_component, js_trim, parse_node_uuid};

/// A page of the dashboard, and what it opens on (Node's `AIChatCitationTarget`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CitationTarget {
    /// The kind of page (`AIChatCitationTargetType`).
    kind: &'static str,
    /// What it opens on, such as `incidentId`.
    params: Vec<(&'static str, String)>,
}

impl CitationTarget {
    /// The page of `kind`, opened on nothing in particular.
    pub(crate) const fn page(kind: &'static str) -> Self {
        Self {
            kind,
            params: Vec::new(),
        }
    }

    /// The page with `name` set to `value`.
    pub(crate) fn with(mut self, name: &'static str, value: impl Into<String>) -> Self {
        self.params.push((name, value.into()));
        self
    }

    fn param(&self, name: &str) -> Option<&str> {
        self.params
            .iter()
            .find(|(key, _)| *key == name)
            .map(|(_, value)| value.as_str())
    }

    /// As the dashboard reads one: `{"type": "IncidentView", "params": {"incidentId": ...}}`.
    pub(crate) fn to_json(&self) -> Value {
        let mut target = Map::from_iter([("type".to_owned(), json!(self.kind))]);
        if !self.params.is_empty() {
            let params: Map<String, Value> = self
                .params
                .iter()
                .map(|(name, value)| ((*name).to_owned(), json!(value)))
                .collect();
            target.insert("params".to_owned(), Value::Object(params));
        }
        Value::Object(target)
    }
}

/// What a tool's result says it was read from: `label`, redacted, and the page that shows it.
pub(crate) fn citation(
    label: &str,
    target: Option<&CitationTarget>,
    dashboard_base_url: Option<&str>,
    project_id: &str,
    redaction: RedactionOptions,
) -> Value {
    let label = ToolResultSerializer::redact_and_omit_embedded_data(label, redaction).text;
    let mut citation = Map::from_iter([("label".to_owned(), json!(label))]);
    if let Some(target) = target {
        if let Some(url) = deep_link(dashboard_base_url, project_id, target) {
            citation.insert("url".to_owned(), json!(url));
        }
        citation.insert("target".to_owned(), target.to_json());
    }
    Value::Object(citation)
}

/// A window's ends, as the words that name a result say it: `{start} – {end}`.
pub(crate) fn window_words(start: DateTime<Utc>, end: DateTime<Utc>) -> String {
    format!("{} \u{2013} {}", iso(start), iso(end))
}

/// The page the result of the tool `name` is on when the tool names none (`deriveCitationTarget`):
/// the record its arguments name, or the list the record is of. An id that is not one names no
/// record.
pub(crate) fn derived_target(name: &str, arguments: &Map<String, Value>) -> Option<CitationTarget> {
    let given = |key: &str| {
        arguments
            .get(key)
            .and_then(Value::as_str)
            .map(js_trim)
            .filter(|text| !text.is_empty())
    };
    let record_or =
        |key: &str, param: &'static str, record: &'static str, list: &'static str| match given(key)
            .filter(|id| parse_node_uuid(id).is_some())
        {
            Some(id) => CitationTarget::page(record).with(param, id),
            None => CitationTarget::page(list),
        };
    Some(match name {
        "query_incidents" | "get_incident_timeline" => {
            record_or("incidentId", "incidentId", "IncidentView", "Incidents")
        }
        "search_incidents" => CitationTarget::page("Incidents"),
        "query_alerts" | "get_alert_timeline" => {
            record_or("alertId", "alertId", "AlertView", "Alerts")
        }
        "search_alerts" => CitationTarget::page("Alerts"),
        "query_monitors" => record_or("monitorId", "monitorId", "MonitorView", "Monitors"),
        "get_trace" => match given("traceId").filter(|id| is_trace_id(id)) {
            Some(id) => CitationTarget::page("TraceView").with("traceId", id),
            None => CitationTarget::page("Traces"),
        },
        "query_traces" => CitationTarget::page("Traces"),
        "get_profile_hotspots" | "compare_profiles" | "get_profile_function" => {
            let page = CitationTarget::page("Profiles");
            match given("serviceId").filter(|id| parse_node_uuid(id).is_some()) {
                Some(id) => page.with("serviceId", id),
                None => page,
            }
        }
        "search_logs" | "log_histogram" => CitationTarget::page("Logs"),
        "query_metrics" | "baseline_anomaly" => CitationTarget::page("Metrics"),
        "top_exceptions" | "find_code_for_exception" => CitationTarget::page("Exceptions"),
        "query_on_call_policies" | "get_on_call_status" | "query_on_call_pages" => record_or(
            "onCallPolicyId",
            "onCallDutyPolicyId",
            "OnCallPolicyView",
            "OnCallPolicies",
        ),
        "query_slos" => record_or("sloId", "sloId", "SloView", "Slos"),
        "query_runbooks" => record_or("runbookId", "runbookId", "RunbookView", "Runbooks"),
        _ => return None,
    })
}

/// A trace's id as the dashboard's address takes it: 16 to 64 hexadecimal digits.
pub(crate) fn is_trace_id(text: &str) -> bool {
    (16..=64).contains(&text.len()) && text.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// A profile type an address may carry: 1 to 64 of the characters profile types are written in.
fn is_safe_profile_type(text: &str) -> bool {
    (1..=64).contains(&text.len())
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._:/-".contains(&byte))
}

/// The dashboard's page of one infrastructure resource's kind (`TELEMETRY_RESOURCE_SEGMENTS`).
fn resource_segment(resource_type: &str) -> Option<&'static str> {
    Some(match resource_type {
        "Host" => "host",
        "DockerHost" => "docker",
        "PodmanHost" => "podman",
        "KubernetesCluster" => "kubernetes",
        "DockerSwarmCluster" => "docker-swarm",
        "ProxmoxCluster" => "proxmox",
        "OpenStackCloud" => "openstack",
        "VMwareVCenter" => "vmware",
        "XcpNgPool" => "xcp-ng",
        "CephCluster" => "ceph",
        "StorageArray" => "storage-arrays",
        "ServerlessFunction" => "serverless",
        "CloudResource" => "cloud",
        "IoTFleet" => "iot",
        "NetworkDevice" => "network-devices",
        "DatabaseServer" => "databases",
        _ => return None,
    })
}

/// The address of the dashboard's page a result was read from (`buildCitationDeepLink`): of the
/// caller's project, with an id only when it is one; none without a dashboard address, or a page
/// that cannot be opened.
pub(crate) fn deep_link(
    dashboard_base_url: Option<&str>,
    project_id: &str,
    target: &CitationTarget,
) -> Option<String> {
    let base = js_trim(dashboard_base_url?).trim_end_matches('/');
    if base.is_empty() {
        return None;
    }
    let uuid = |name: &str| {
        target
            .param(name)
            .map(js_trim)
            .filter(|id| parse_node_uuid(id).is_some())
    };
    // The whole list: these open with the filters their reader left there, which the result was
    // read without (`RememberingLists.ts`).
    let list = |path: &str| match path {
        "incidents" | "alerts" | "monitors" | "on-call-duty/policies" => {
            format!("{path}?filters=none")
        }
        _ => path.to_owned(),
    };
    // One record of a list, or the list when its id is none.
    let record = |path: &str, name: &str| match uuid(name) {
        Some(id) => format!("{path}/{id}"),
        None => list(path),
    };
    let path = match target.kind {
        "Logs" => "logs".to_owned(),
        "Traces" => "traces".to_owned(),
        "TraceView" => match target.param("traceId").map(js_trim) {
            Some(id) if is_trace_id(id) => format!("traces/view/{id}"),
            _ => "traces".to_owned(),
        },
        "Metrics" => "metrics".to_owned(),
        "Exceptions" => "exceptions/unresolved".to_owned(),
        "Incidents" => list("incidents"),
        "IncidentView" => record("incidents", "incidentId"),
        "Alerts" => list("alerts"),
        "AlertView" => record("alerts", "alertId"),
        "Monitors" => list("monitors"),
        "MonitorView" => record("monitors", "monitorId"),
        "OnCallPolicies" => list("on-call-duty/policies"),
        "OnCallPolicyView" => record("on-call-duty/policies", "onCallDutyPolicyId"),
        "Slos" => "slos".to_owned(),
        "SloView" => record("slos", "sloId"),
        "Runbooks" => "runbooks".to_owned(),
        "RunbookView" => record("runbooks", "runbookId"),
        "SecurityEvents" => "security-events".to_owned(),
        "RumApplications" => "rum".to_owned(),
        "RumApplicationView" => record("rum", "rumApplicationId"),
        "ServiceView" => format!("service/{}", uuid("serviceId")?),
        "Profiles" => format!("profiles{}", profiles_query(target)),
        "TelemetryResources" | "TelemetryResourceView" => {
            let segment = resource_segment(target.param("resourceType")?)?;
            match uuid("resourceId").filter(|_| target.kind == "TelemetryResourceView") {
                Some(id) => format!("{segment}/{id}"),
                None => segment.to_owned(),
            }
        }
        _ => return None,
    };
    Some(format!(
        "{base}/{}/{path}",
        encode_uri_component(project_id)
    ))
}

/// What the Profiler opens on: the service, the kind of profile and the window.
fn profiles_query(target: &CitationTarget) -> String {
    let mut query = form_urlencoded::Serializer::new(String::new());
    let mut any = false;
    let mut add = |name: &str, value: &str| {
        query.append_pair(name, value);
        any = true;
    };
    if let Some(id) = target
        .param("serviceId")
        .map(js_trim)
        .filter(|id| parse_node_uuid(id).is_some())
    {
        add("serviceId", id);
    }
    if let Some(kind) = target
        .param("profileType")
        .map(js_trim)
        .filter(|kind| is_safe_profile_type(kind))
    {
        add("profileType", kind);
    }
    for name in ["startTime", "endTime"] {
        if let Some(at) = target.param(name).map(js_trim).and_then(parse_date) {
            add(name, &iso(at));
        }
    }
    if any {
        format!("?{}", query.finish())
    } else {
        String::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PROJECT: &str = "a1111111-1111-4111-8111-111111111111";
    const RECORD: &str = "b2222222-2222-4222-8222-222222222222";
    const BASE: &str = "https://oneuptime.test/dashboard/";

    fn link(target: &CitationTarget) -> Option<String> {
        deep_link(Some(BASE), PROJECT, target)
    }

    #[test]
    fn a_link_opens_the_callers_project_and_only_on_an_id() {
        let page = |path: &str| Some(format!("https://oneuptime.test/dashboard/{PROJECT}/{path}"));
        for (target, wanted) in [
            (CitationTarget::page("Logs"), page("logs")),
            (
                CitationTarget::page("Exceptions"),
                page("exceptions/unresolved"),
            ),
            (
                CitationTarget::page("IncidentView").with("incidentId", RECORD),
                page(&format!("incidents/{RECORD}")),
            ),
            (
                CitationTarget::page("IncidentView").with("incidentId", "../admin"),
                page("incidents?filters=none"),
            ),
            (
                CitationTarget::page("SloView").with("sloId", "../admin"),
                page("slos"),
            ),
            (
                CitationTarget::page("TraceView").with("traceId", "0af7651916cd43dd8448eb211c80319c"),
                page("traces/view/0af7651916cd43dd8448eb211c80319c"),
            ),
            (
                CitationTarget::page("TraceView").with("traceId", "../x"),
                page("traces"),
            ),
            (
                CitationTarget::page("ServiceView").with("serviceId", "checkout"),
                None,
            ),
            (
                CitationTarget::page("TelemetryResourceView")
                    .with("resourceType", "KubernetesCluster")
                    .with("resourceId", RECORD),
                page(&format!("kubernetes/{RECORD}")),
            ),
            (
                CitationTarget::page("TelemetryResources").with("resourceType", "Toaster"),
                None,
            ),
            (
                CitationTarget::page("Profiles")
                    .with("serviceId", RECORD)
                    .with("profileType", "cpu")
                    .with("startTime", "2026-01-01T00:00:00Z"),
                page(&format!(
                    "profiles?serviceId={RECORD}&profileType=cpu&startTime=2026-01-01T00%3A00%3A00.000Z"
                )),
            ),
            (CitationTarget::page("Profiles"), page("profiles")),
        ] {
            assert_eq!(link(&target), wanted, "{target:?}");
        }
        assert_eq!(
            deep_link(None, PROJECT, &CitationTarget::page("Logs")),
            None
        );
        assert_eq!(
            deep_link(Some(" / "), PROJECT, &CitationTarget::page("Logs")),
            None
        );
    }

    /// These lists open with the filters their reader left there. "2 active incidents" opens both.
    #[test]
    fn a_link_to_a_list_that_remembers_its_filters_asks_for_all_of_it() {
        for (kind, path) in [
            ("Incidents", "incidents"),
            ("Alerts", "alerts"),
            ("Monitors", "monitors"),
            ("OnCallPolicies", "on-call-duty/policies"),
        ] {
            assert_eq!(
                link(&CitationTarget::page(kind)),
                Some(format!(
                    "https://oneuptime.test/dashboard/{PROJECT}/{path}?filters=none"
                )),
            );
        }
    }

    #[test]
    fn a_result_is_on_the_record_its_arguments_name_or_on_the_list() {
        let derived = |name: &str, arguments: Value| {
            let arguments = arguments.as_object().cloned().unwrap_or_default();
            derived_target(name, &arguments)
        };
        for (name, arguments, wanted) in [
            (
                "get_incident_timeline",
                json!({ "incidentId": RECORD }),
                Some(CitationTarget::page("IncidentView").with("incidentId", RECORD)),
            ),
            (
                "get_incident_timeline",
                json!({ "incidentId": "the one from today" }),
                Some(CitationTarget::page("Incidents")),
            ),
            (
                "query_on_call_policies",
                json!({ "onCallPolicyId": RECORD }),
                Some(CitationTarget::page("OnCallPolicyView").with("onCallDutyPolicyId", RECORD)),
            ),
            (
                "get_trace",
                json!({ "traceId": "0af7651916cd43dd8448eb211c80319c" }),
                Some(
                    CitationTarget::page("TraceView")
                        .with("traceId", "0af7651916cd43dd8448eb211c80319c"),
                ),
            ),
            ("get_trace", json!({}), Some(CitationTarget::page("Traces"))),
            ("lookup_context", json!({ "incidentId": RECORD }), None),
        ] {
            assert_eq!(derived(name, arguments), wanted, "{name}");
        }
    }

    #[test]
    fn a_citation_names_what_was_read_with_its_words_redacted() {
        let target = CitationTarget::page("IncidentView").with("incidentId", RECORD);
        assert_eq!(
            citation(
                "Incident of ana@example.com",
                Some(&target),
                Some(BASE),
                PROJECT,
                RedactionOptions::default()
            ),
            json!({
                "label": "Incident of [redacted-email]",
                "url": format!("https://oneuptime.test/dashboard/{PROJECT}/incidents/{RECORD}"),
                "target": { "type": "IncidentView", "params": { "incidentId": RECORD } },
            })
        );
        assert_eq!(
            citation(
                "Services",
                None,
                Some(BASE),
                PROJECT,
                RedactionOptions::default()
            ),
            json!({ "label": "Services" })
        );
    }

    #[test]
    fn resource_segment_maps_all_infrastructure_kinds_and_rejects_unknown() {
        for (kind, seg) in [
            ("Host", Some("host")),
            ("DockerHost", Some("docker")),
            ("PodmanHost", Some("podman")),
            ("KubernetesCluster", Some("kubernetes")),
            ("DockerSwarmCluster", Some("docker-swarm")),
            ("ProxmoxCluster", Some("proxmox")),
            ("OpenStackCloud", Some("openstack")),
            ("VMwareVCenter", Some("vmware")),
            ("XcpNgPool", Some("xcp-ng")),
            ("CephCluster", Some("ceph")),
            ("StorageArray", Some("storage-arrays")),
            ("ServerlessFunction", Some("serverless")),
            ("CloudResource", Some("cloud")),
            ("IoTFleet", Some("iot")),
            ("NetworkDevice", Some("network-devices")),
            ("DatabaseServer", Some("databases")),
            ("UnknownResource", None),
        ] {
            assert_eq!(resource_segment(kind), seg, "{kind}");
        }
    }
}
