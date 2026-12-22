//! The page Ask AI was opened from (Node's `AIChatPageContext` and `AIChatPageContextHelper`):
//! what the Dashboard sends as `pageContext`, kept only when it is one, and what the
//! conversation remembers of it.
//!
//! It is a hint for the system prompt, never evidence and never an error: anything that is not
//! a page context is dropped whole, as Node drops it.

use serde_json::{json, Map, Value};

/// The pages that are about one record, and so carry its id (Node's `ENTITY_TYPES`).
pub const ENTITY_TYPES: [&str; 25] = [
    "Incident",
    "Alert",
    "Monitor",
    "ScheduledMaintenanceEvent",
    "TelemetryService",
    "RumApplication",
    "Resource",
    "Trace",
    "Exception",
    "AIInsight",
    "SecurityCase",
    "DataStore",
    "DataSecurityIssue",
    "DataTable",
    "CloudAccount",
    "Workflow",
    "StatusPage",
    "OnCallPolicy",
    "OnCallSchedule",
    "Team",
    "Dashboard",
    "Runbook",
    "Slo",
    "IncomingCallPolicy",
    "Form",
];

/// The pages that are about an area of the project: a list, an explorer, settings.
pub const AREA_TYPES: [&str; 22] = [
    "AIInsightsList",
    "IncidentsList",
    "AlertsList",
    "MonitorsList",
    "ScheduledMaintenanceList",
    "LogsExplorer",
    "TracesExplorer",
    "ProfilesExplorer",
    "MetricsExplorer",
    "ExceptionsList",
    "RumApplications",
    "TelemetryServicesList",
    "ResourcesList",
    "SecurityEvents",
    "DataSecurity",
    "CloudAccountsList",
    "Home",
    "ProjectSettings",
    "UserSettings",
    "OnCall",
    "StatusPagesList",
    "CreateForm",
];

/// A kind of infrastructure a page can be about (Node's `AIResourceType`), how the Dashboard
/// names one and many, and the kinds of its children a page can be about
/// (`AI_RESOURCE_SUBRESOURCE_KINDS`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResourceKind {
    /// Its name as the page context says it.
    pub name: &'static str,
    /// One, as the Dashboard names it.
    pub label: &'static str,
    /// Many, as the Dashboard names them.
    pub plural_label: &'static str,
    /// The kinds of its children a page can be about.
    pub child_kinds: &'static [&'static str],
}

/// Every kind of infrastructure a page can be about.
pub const RESOURCE_KINDS: [ResourceKind; 16] = [
    ResourceKind {
        name: "Host",
        label: "Host",
        plural_label: "Hosts",
        child_kinds: &["Process", "WindowsService", "SystemdUnit"],
    },
    ResourceKind {
        name: "DockerHost",
        label: "Docker Host",
        plural_label: "Docker Hosts",
        child_kinds: &["Container"],
    },
    ResourceKind {
        name: "PodmanHost",
        label: "Podman Host",
        plural_label: "Podman Hosts",
        child_kinds: &["Container"],
    },
    ResourceKind {
        name: "KubernetesCluster",
        label: "Kubernetes Cluster",
        plural_label: "Kubernetes Clusters",
        child_kinds: &[
            "Namespace",
            "Pod",
            "Deployment",
            "StatefulSet",
            "DaemonSet",
            "Job",
            "CronJob",
            "Node",
            "Container",
            "PersistentVolumeClaim",
            "PersistentVolume",
            "HorizontalPodAutoscaler",
            "VerticalPodAutoscaler",
            "DeploymentConfig",
            "Route",
            "Service",
        ],
    },
    ResourceKind {
        name: "DockerSwarmCluster",
        label: "Docker Swarm Cluster",
        plural_label: "Docker Swarm Clusters",
        child_kinds: &[
            "Node", "Service", "Task", "Stack", "Network", "Volume", "Secret", "Config",
        ],
    },
    ResourceKind {
        name: "ProxmoxCluster",
        label: "Proxmox Cluster",
        plural_label: "Proxmox Clusters",
        child_kinds: &["Node", "Guest", "Storage"],
    },
    ResourceKind {
        name: "OpenStackCloud",
        label: "OpenStack Cloud",
        plural_label: "OpenStack Clouds",
        child_kinds: &[],
    },
    ResourceKind {
        name: "VMwareVCenter",
        label: "vCenter",
        plural_label: "vCenters",
        child_kinds: &["Host", "VirtualMachine", "Datastore", "Cluster"],
    },
    ResourceKind {
        name: "XcpNgPool",
        label: "XCP-ng Pool",
        plural_label: "XCP-ng Pools",
        child_kinds: &["Host", "VirtualMachine", "StorageRepository"],
    },
    ResourceKind {
        name: "CephCluster",
        label: "Ceph Cluster",
        plural_label: "Ceph Clusters",
        child_kinds: &["Osd", "Pool"],
    },
    ResourceKind {
        name: "StorageArray",
        label: "Storage Array",
        plural_label: "Storage Arrays",
        child_kinds: &[
            "Volume",
            "Host",
            "Pod",
            "Hardware",
            "Directory",
            "FileSystem",
            "Bucket",
        ],
    },
    ResourceKind {
        name: "ServerlessFunction",
        label: "Serverless Function",
        plural_label: "Serverless Functions",
        child_kinds: &["Instance"],
    },
    ResourceKind {
        name: "CloudResource",
        label: "Cloud Resource",
        plural_label: "Cloud Resources",
        child_kinds: &["Instance"],
    },
    ResourceKind {
        name: "IoTFleet",
        label: "IoT Fleet",
        plural_label: "IoT Fleets",
        child_kinds: &["Device"],
    },
    ResourceKind {
        name: "NetworkDevice",
        label: "Network Device",
        plural_label: "Network Devices",
        child_kinds: &["Interface"],
    },
    ResourceKind {
        name: "DatabaseServer",
        label: "Database",
        plural_label: "Databases",
        child_kinds: &[],
    },
];

/// The longest `page` kept (`MAX_PAGE_LENGTH`), in UTF-16 code units.
const MAX_PAGE_LENGTH: usize = 256;
/// The most route segments after `/dashboard` (`{1,10}` in `PAGE_TEMPLATE_REGEX`).
const MAX_PAGE_SEGMENTS: usize = 10;
/// The longest title kept (`MAX_ENTITY_TITLE_LENGTH`), in UTF-16 code units.
const MAX_ENTITY_TITLE_LENGTH: usize = 200;
/// The longest child key (`512`), in UTF-16 code units.
const MAX_SUBRESOURCE_KEY_LENGTH: usize = 512;
/// The longest Kubernetes namespace (`63`).
const MAX_NAMESPACE_LENGTH: usize = 63;

/// The child of a resource a page is about (Node's `AIResourceSubresource`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Subresource {
    /// Its kind, one its resource has.
    pub kind: String,
    /// Its name or external id, when the page names one.
    pub key: Option<String>,
    /// Its Kubernetes namespace, when it has one.
    pub namespace: Option<String>,
}

/// What the Dashboard says of the page Ask AI was opened from (Node's `AIChatPageContext`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageContext {
    /// The page's type: one of [`ENTITY_TYPES`] or of the area types.
    pub kind: String,
    /// The record on screen (a UUID, or a trace's hex id); only on an entity page.
    pub entity_id: Option<String>,
    /// How the page titles that record.
    pub entity_title: Option<String>,
    /// The kind of infrastructure, on a resource's page or the resources list.
    pub resource_type: Option<String>,
    /// The child of the resource on screen.
    pub subresource: Option<Subresource>,
    /// The page's route template (`/dashboard/:projectId/...`).
    pub page: Option<String>,
}

/// The kind of infrastructure `name` names, when it is one.
pub fn resource_kind(name: &str) -> Option<&'static ResourceKind> {
    RESOURCE_KINDS.iter().find(|kind| kind.name == name)
}

/// Whether `value` is a page type (`AIChatPageContextHelper.isValidType`).
pub fn is_valid_type(value: &str) -> bool {
    ENTITY_TYPES.contains(&value) || AREA_TYPES.contains(&value)
}

/// Whether pages of `kind` are about one record (`isEntityType`).
pub fn is_entity_type(kind: &str) -> bool {
    ENTITY_TYPES.contains(&kind)
}

/// A UUID as `UUID_REGEX` reads one: 8-4-4-4-12 hexadecimal digits, either case.
pub fn is_uuid_text(text: &str) -> bool {
    let groups: Vec<&str> = text.split('-').collect();
    groups.len() == 5
        && groups
            .iter()
            .zip([8usize, 4, 4, 4, 12])
            .all(|(group, length)| {
                group.len() == length && group.bytes().all(|byte| byte.is_ascii_hexdigit())
            })
}

/// A trace's id as `TRACE_ID_REGEX` reads one: 8 to 64 hexadecimal digits.
fn is_trace_id(text: &str) -> bool {
    (8..=64).contains(&text.len()) && text.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// One route segment as the page template allows it: lower-case words joined by single
/// hyphens, or a parameter.
fn is_page_segment(segment: &str) -> bool {
    if segment == ":projectId" || segment == ":id" {
        return true;
    }
    !segment.is_empty()
        && segment
            .split('-')
            .all(|word| !word.is_empty() && word.bytes().all(|byte| byte.is_ascii_lowercase()))
}

/// A page's route template, as `page` may hold it (`AIChatPageContextHelper.sanitizePage`).
pub fn sanitize_page(value: &Value) -> Option<String> {
    let page = value.as_str()?;
    if page.encode_utf16().count() > MAX_PAGE_LENGTH {
        return None;
    }
    let rest = page.strip_prefix("/dashboard")?;
    let rest = rest.strip_prefix('/')?;
    let segments: Vec<&str> = rest.split('/').collect();
    let fits = (1..=MAX_PAGE_SEGMENTS).contains(&segments.len())
        && segments.iter().all(|segment| is_page_segment(segment));
    fits.then(|| page.to_string())
}

/// Whether `ch` is one of `[\u0000-\u001F\u007F]`.
fn is_control(ch: char) -> bool {
    ch <= '\u{1f}' || ch == '\u{7f}'
}

/// The first `units` UTF-16 code units of `text`, as JavaScript's `substring(0, units)` gives
/// them (a pair cut in half is replaced).
pub fn utf16_prefix(text: &str, units: usize) -> String {
    let encoded: Vec<u16> = text.encode_utf16().collect();
    if encoded.len() <= units {
        return text.to_string();
    }
    String::from_utf16_lossy(&encoded[..units])
}

/// `text` with JavaScript's white space (`\s`) runs made one space, trimmed.
pub fn collapse_white_space(text: &str) -> String {
    text.split(crate::llm::is_js_white_space)
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// A title as the page context keeps it: control characters made spaces, white space
/// collapsed, trimmed, then held to 200 code units.
fn sanitize_entity_title(title: &str) -> Option<String> {
    let without_controls: String = title
        .chars()
        .map(|ch| if is_control(ch) { ' ' } else { ch })
        .collect();
    let title = utf16_prefix(
        &collapse_white_space(&without_controls),
        MAX_ENTITY_TITLE_LENGTH,
    );
    (!title.is_empty()).then_some(title)
}

/// A Kubernetes namespace as `^[a-z0-9](?:[-a-z0-9]*[a-z0-9])?$` reads one.
fn is_namespace(text: &str) -> bool {
    let bytes = text.as_bytes();
    let edge = |byte: &u8| byte.is_ascii_lowercase() || byte.is_ascii_digit();
    match (bytes.first(), bytes.last()) {
        (Some(first), Some(last)) => {
            edge(first) && edge(last) && bytes.iter().all(|byte| edge(byte) || *byte == b'-')
        }
        _ => false,
    }
}

/// The child of the resource a page is about, or `Err` when what was sent is not one (which
/// drops the whole page context, as Node drops it).
fn sanitize_subresource(raw: &Value, resource_type: Option<&str>) -> Result<Subresource, ()> {
    let child = raw.as_object().ok_or(())?;
    let resource = resource_type.and_then(resource_kind).ok_or(())?;
    let kind = child.get("kind").and_then(Value::as_str).ok_or(())?;
    if !resource.child_kinds.contains(&kind) {
        return Err(());
    }
    let mut subresource = Subresource {
        kind: kind.to_string(),
        key: None,
        namespace: None,
    };
    if let Some(key) = child.get("key") {
        let key = key.as_str().ok_or(())?;
        if key.trim().is_empty()
            || key.encode_utf16().count() > MAX_SUBRESOURCE_KEY_LENGTH
            || key.chars().any(is_control)
        {
            return Err(());
        }
        subresource.key = Some(key.trim().to_string());
    }
    if let Some(namespace) = child.get("namespace") {
        let namespace = namespace.as_str().ok_or(())?;
        if resource.name != "KubernetesCluster"
            || namespace.len() > MAX_NAMESPACE_LENGTH
            || !is_namespace(namespace)
        {
            return Err(());
        }
        subresource.namespace = Some(namespace.to_string());
    }
    Ok(subresource)
}

impl PageContext {
    /// The page context `value` is, or `None` when it is not one
    /// (`AIChatPageContextHelper.sanitize`).
    pub fn sanitize(value: &Value) -> Option<Self> {
        let json = value.as_object()?;
        let kind = json.get("type").and_then(Value::as_str)?;
        if !is_valid_type(kind) {
            return None;
        }
        let mut context = Self {
            kind: kind.to_string(),
            entity_id: None,
            entity_title: None,
            resource_type: None,
            subresource: None,
            page: json.get("page").and_then(sanitize_page),
        };
        if kind == "Resource" || kind == "ResourcesList" {
            let resource_type = json.get("resourceType").and_then(Value::as_str)?;
            resource_kind(resource_type)?;
            context.resource_type = Some(resource_type.to_string());
        }
        if is_entity_type(kind) {
            let entity_id = json
                .get("entityId")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or_default();
            let is_id = if kind == "Trace" {
                is_trace_id(entity_id)
            } else {
                is_uuid_text(entity_id)
            };
            // An entity context without a usable id is meaningless: dropped whole.
            if !is_id {
                return None;
            }
            context.entity_id = Some(entity_id.to_string());
            if kind == "Resource" {
                if let Some(raw) = json.get("subresource") {
                    context.subresource =
                        Some(sanitize_subresource(raw, context.resource_type.as_deref()).ok()?);
                }
            }
            if let Some(title) = json.get("entityTitle").and_then(Value::as_str) {
                context.entity_title = sanitize_entity_title(title);
            }
        }
        Some(context)
    }

    /// Whether the page is about one record.
    pub fn is_entity(&self) -> bool {
        self.entity_id.is_some()
    }

    /// Which subject and page this is (`AIChatPageContextHelper.getIdentity`): two contexts
    /// with the same identity are the same page of the same subject.
    pub fn identity(&self) -> String {
        let text = |value: Option<&str>| value.map_or(Value::Null, |text| json!(text));
        let sub = self.subresource.as_ref();
        Value::Array(vec![
            json!(self.kind),
            text(self.entity_id.as_deref()),
            text(self.resource_type.as_deref()),
            text(sub.map(|sub| sub.kind.as_str())),
            text(sub.and_then(|sub| sub.key.as_deref())),
            text(sub.and_then(|sub| sub.namespace.as_deref())),
            text(self.page.as_deref()),
        ])
        .to_string()
    }

    /// The page context as `AIConversation.pageContext` keeps it, with Node's keys.
    pub fn to_json(&self) -> Value {
        let mut json = Map::new();
        json.insert("type".to_string(), json!(self.kind));
        if let Some(page) = &self.page {
            json.insert("page".to_string(), json!(page));
        }
        if let Some(resource_type) = &self.resource_type {
            json.insert("resourceType".to_string(), json!(resource_type));
        }
        if let Some(entity_id) = &self.entity_id {
            json.insert("entityId".to_string(), json!(entity_id));
        }
        if let Some(sub) = &self.subresource {
            let mut child = Map::new();
            child.insert("kind".to_string(), json!(sub.kind));
            if let Some(key) = &sub.key {
                child.insert("key".to_string(), json!(key));
            }
            if let Some(namespace) = &sub.namespace {
                child.insert("namespace".to_string(), json!(namespace));
            }
            json.insert("subresource".to_string(), Value::Object(child));
        }
        if let Some(title) = &self.entity_title {
            json.insert("entityTitle".to_string(), json!(title));
        }
        Value::Object(json)
    }
}

/// What a turn is told of the page: `pageContext: null` detaches the conversation from its
/// subject; a page context that is none is left out, as one never sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RequestedPageContext {
    /// `null`: the conversation forgets its subject.
    Detach,
    /// Nothing usable was sent: the conversation keeps its subject.
    Keep,
    /// The page the question was asked on.
    Set(PageContext),
}

impl RequestedPageContext {
    /// What `pageContext` in a request's body asks for.
    pub fn of_body(value: Option<&Value>) -> Self {
        match value {
            Some(Value::Null) => Self::Detach,
            Some(value) => PageContext::sanitize(value).map_or(Self::Keep, Self::Set),
            None => Self::Keep,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "0e5c9d1a-2b3c-4d5e-8f90-a1b2c3d4e5f6";

    #[test]
    fn an_incident_page_keeps_its_id_title_and_page() {
        let context = PageContext::sanitize(&json!({
            "type": "Incident",
            "entityId": format!(" {ID} "),
            "entityTitle": "  Checkout\u{0007} is\n\n down  ",
            "page": "/dashboard/:projectId/incidents/:id/timeline",
        }));
        assert_eq!(
            context,
            Some(PageContext {
                kind: "Incident".to_string(),
                entity_id: Some(ID.to_string()),
                entity_title: Some("Checkout is down".to_string()),
                resource_type: None,
                subresource: None,
                page: Some("/dashboard/:projectId/incidents/:id/timeline".to_string()),
            })
        );
    }

    #[test]
    fn what_is_not_a_page_context_is_dropped_whole() {
        for value in [
            json!(null),
            json!("Incident"),
            json!({"type": "Nope"}),
            json!({"type": "Incident"}),
            json!({"type": "Incident", "entityId": "not-a-uuid"}),
            json!({"type": "Resource", "entityId": ID}),
            json!({"type": "Resource", "entityId": ID, "resourceType": "Toaster"}),
            json!({"type": "Resource", "entityId": ID, "resourceType": "Host",
                   "subresource": {"kind": "Pod"}}),
            json!({"type": "Resource", "entityId": ID, "resourceType": "Host",
                   "subresource": {"kind": "Process", "namespace": "default"}}),
            json!({"type": "Resource", "entityId": ID, "resourceType": "Host",
                   "subresource": {"kind": "Process", "key": "a\u{0001}b"}}),
            json!({"type": "Resource", "entityId": ID, "resourceType": "Host",
                   "subresource": null}),
            json!({"type": "ResourcesList"}),
        ] {
            assert_eq!(PageContext::sanitize(&value), None, "{value}");
        }
    }

    #[test]
    fn a_trace_page_takes_a_hex_id_and_an_area_page_takes_none() {
        let trace =
            PageContext::sanitize(&json!({"type": "Trace", "entityId": "4bf92f3577b34da6"}));
        assert_eq!(
            trace.map(|context| context.entity_id),
            Some(Some("4bf92f3577b34da6".to_string()))
        );
        let list = PageContext::sanitize(&json!({"type": "IncidentsList", "entityId": ID}));
        assert_eq!(list.map(|context| context.entity_id), Some(None));
    }

    #[test]
    fn a_kubernetes_child_keeps_its_namespace() {
        let context = PageContext::sanitize(&json!({
            "type": "Resource",
            "entityId": ID,
            "resourceType": "KubernetesCluster",
            "subresource": {"kind": "Pod", "key": " api-7d9 ", "namespace": "prod-eu"},
        }));
        assert_eq!(
            context.and_then(|context| context.subresource),
            Some(Subresource {
                kind: "Pod".to_string(),
                key: Some("api-7d9".to_string()),
                namespace: Some("prod-eu".to_string()),
            })
        );
    }

    #[test]
    fn only_a_route_template_is_kept_as_the_page() {
        assert_eq!(
            sanitize_page(&json!("/dashboard/:projectId/settings/api-keys")),
            Some("/dashboard/:projectId/settings/api-keys".to_string())
        );
        for page in [
            "/dashboard",
            "/dashboard/",
            "/dashboard/Settings",
            "/dashboard/a--b",
            "/dashboard/-a",
            "/dashboard/:other",
            "/dashboard/1234",
            "/status-page/x",
            "/dashboard/a/b/c/d/e/f/g/h/i/j/k",
        ] {
            assert_eq!(sanitize_page(&json!(page)), None, "{page}");
        }
    }

    #[test]
    fn the_identity_tells_pages_and_subjects_apart() {
        let incident = |page: Option<&str>| PageContext {
            kind: "Incident".to_string(),
            entity_id: Some(ID.to_string()),
            entity_title: Some("ignored".to_string()),
            resource_type: None,
            subresource: None,
            page: page.map(str::to_string),
        };
        assert_eq!(
            incident(None).identity(),
            format!(r#"["Incident","{ID}",null,null,null,null,null]"#)
        );
        assert_ne!(
            incident(None).identity(),
            incident(Some("/dashboard/:projectId/incidents/:id")).identity()
        );
        let mut retitled = incident(None);
        retitled.entity_title = Some("other".to_string());
        assert_eq!(incident(None).identity(), retitled.identity());
    }

    #[test]
    fn a_kept_page_context_reads_back_as_itself() {
        let value = json!({
            "type": "Resource",
            "entityId": ID,
            "resourceType": "KubernetesCluster",
            "subresource": {"kind": "Pod", "key": "api", "namespace": "prod"},
            "entityTitle": "Prod",
            "page": "/dashboard/:projectId/kubernetes/:id",
        });
        let context = PageContext::sanitize(&value);
        assert_eq!(
            context
                .as_ref()
                .and_then(|context| PageContext::sanitize(&context.to_json())),
            context
        );

        // Minimal context (no optional fields) + subresource with only kind
        let minimal = PageContext {
            kind: "Overview".to_string(),
            page: None,
            resource_type: None,
            entity_id: None,
            subresource: Some(Subresource {
                kind: "Pod".to_string(),
                key: None,
                namespace: None,
            }),
            entity_title: None,
        };
        let min_json = minimal.to_json();
        assert_eq!(min_json["type"], "Overview");
        assert!(min_json.get("page").is_none());
        assert_eq!(min_json["subresource"]["kind"], "Pod");
    }

    #[test]
    fn null_detaches_and_nonsense_keeps() {
        assert_eq!(
            RequestedPageContext::of_body(Some(&Value::Null)),
            RequestedPageContext::Detach
        );
        assert_eq!(
            RequestedPageContext::of_body(Some(&json!({"type": "Nope"}))),
            RequestedPageContext::Keep
        );
        assert_eq!(
            RequestedPageContext::of_body(None),
            RequestedPageContext::Keep
        );
    }
}
