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

    fn to_json(&self) -> Value {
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
    // A list, or one record of it when its id is one.
    let record = |list: &str, name: &str| match uuid(name) {
        Some(id) => format!("{list}/{id}"),
        None => list.to_owned(),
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
        "Incidents" => "incidents".to_owned(),
        "IncidentView" => record("incidents", "incidentId"),
        "Alerts" => "alerts".to_owned(),
        "AlertView" => record("alerts", "alertId"),
        "Monitors" => "monitors".to_owned(),
        "MonitorView" => record("monitors", "monitorId"),
        "OnCallPolicies" => "on-call-duty/policies".to_owned(),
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
                page("incidents"),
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
}
