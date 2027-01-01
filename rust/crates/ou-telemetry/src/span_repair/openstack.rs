//! The traces of an OpenStack cloud, read as they arrive (Node's `OpenStackTraces.ts`). Two
//! senders write them: OSProfiler's OTLP driver, for the requests that somebody signed, and
//! OpenStack's own libraries, oslo.middleware and oslo.messaging, for every request. The scope of
//! a span says which of the two it is from, and nobody else's span is touched.
//!
//! What a traced call was handed is never stored. Of the rest, what is known by name stays: both
//! senders are young, and what a later release adds is left out until somebody has read what it
//! holds.

use super::attributes_changed;
use crate::openstack_scrub::{
    remove_openstack_secret_fields, without_openstack_secrets, OPENSTACK_SCRUBBED_VALUE,
};
use crate::otlp_codec::{AnyValue, KeyValue, OtlpTracesRequest, ResourceSpans, SpanItemV3};
use crate::pipelines::trim_js;
use crate::service_resolution::truncate_utf16;
use serde_json::Value;
use std::borrow::Cow;
use std::collections::BTreeMap;

/// Each kind of part that a span can name, and the attribute it is named under. A log line names
/// its instance under the same one.
pub(crate) const PART_ATTRIBUTES: [(&str, &str); 10] = [
    ("Instance", "openstack.instance_id"),
    ("Volume", "openstack.volume_id"),
    ("Snapshot", "openstack.snapshot_id"),
    ("Backup", "openstack.backup_id"),
    ("Network", "openstack.network_id"),
    ("Subnet", "openstack.subnet_id"),
    ("Router", "openstack.router_id"),
    ("FloatingIp", "openstack.floating_ip_id"),
    ("Image", "openstack.image_id"),
    ("Project", "openstack.project_id"),
];

const HTTP_PATH: &str = "http.path";
const HTTP_QUERY: &str = "http.query";
const HTTP_METHOD: &str = "http.method";
const HTTP_ROUTE: &str = "http.route";
/// The full name of a traced function.
const FUNCTION_NAME: &str = "name";
const SERVICE_NAME: &str = "service.name";
/// What the driver called the service, in case the name read from it is ever wrong.
const DRIVER_SERVICE_NAME: &str = "osprofiler.service.name";
const CLOUD_NAME: &str = "openstack.cloud.name";

/// What is kept of what the driver writes on a span. `args`, `kwargs`, `result` and `db.params`
/// are what a call was handed and what it answered.
const DRIVER_ATTRIBUTES: &[&str] = &[
    HTTP_PATH,
    HTTP_QUERY,
    HTTP_METHOD,
    "http.scheme",
    "http.hostname",
    "http.port",
    "db.statement",
    FUNCTION_NAME,
    "error",
    "status_code",
];

/// The same of OpenStack's own libraries. The address in `http.url` becomes its path and query.
const OSLO_ATTRIBUTES: &[&str] = &[
    HTTP_METHOD,
    HTTP_ROUTE,
    "http.status_code",
    "http.user_agent",
    "messaging.system",
    "messaging.operation",
    "messaging.destination.name",
    "messaging.message.id",
    "rpc.method",
    "rpc.service",
    "openstack.request_id",
    "openstack.global_request_id",
    "openstack.project_id",
    "openstack.user_id",
    "openstack.domain_id",
];

/// What the server itself puts beside a span's own attributes.
const PREFIXES_OF_THE_SERVER: [&str; 3] = ["resource.", "scope.", "oneuptime."];

/// The projects that a service's name can start with.
const PROJECTS: &[&str] = &[
    "aodh",
    "barbican",
    "ceilometer",
    "cinder",
    "cloudkitty",
    "designate",
    "glance",
    "gnocchi",
    "heat",
    "ironic",
    "keystone",
    "magnum",
    "manila",
    "masakari",
    "neutron",
    "nova",
    "octavia",
    "placement",
    "senlin",
    "trove",
    "zun",
];

/// The services that do not tell the driver the name of their program.
const SERVICES_WITH_ANOTHER_NAME: &[(&str, &str)] = &[
    ("nova-osapi_compute", "nova-api"),
    ("nova-metadata", "nova-api-metadata"),
    ("keystone-public", "keystone"),
    ("keystone-admin", "keystone"),
    ("keystone-main", "keystone"),
    ("placement-placement", "placement-api"),
];

/// The driver cuts the letters of `-start` from the end of a name. What that costs the names that
/// OpenStack gives is put back.
const CUT_NAMES: &[(&str, &str)] = &[
    ("drive", "driver"),
    ("vif_drive", "vif_driver"),
    ("schedule", "scheduler"),
    ("l3-agen", "l3-agent"),
    ("ovs_dvr_agen", "ovs_dvr_agent"),
];

/// A function that only finds another one. It is a quarter of a boot's spans, a tenth of a
/// millisecond each and with nothing under them, and the call it leads to is a span of its own.
const SAYS_NOTHING: &str = "nova.network.neutron.ClientWrapper.proxy";

/// The words of a path after which the id of a part comes. Placement calls an instance a
/// consumer, and what it is allocated names it.
const PARTS_IN_PATHS: &[(&str, &str)] = &[
    ("servers", "openstack.instance_id"),
    ("allocations", "openstack.instance_id"),
    ("volumes", "openstack.volume_id"),
    ("os-volume_attachments", "openstack.volume_id"),
    ("snapshots", "openstack.snapshot_id"),
    ("backups", "openstack.backup_id"),
    ("networks", "openstack.network_id"),
    ("subnets", "openstack.subnet_id"),
    ("routers", "openstack.router_id"),
    ("floatingips", "openstack.floating_ip_id"),
    ("images", "openstack.image_id"),
    ("projects", "openstack.project_id"),
];

/// The parameters of a query that name a part, as the services ask each other.
const PARTS_IN_QUERIES: &[(&str, &str)] = &[
    ("device_id", "openstack.instance_id"),
    ("instance_uuid", "openstack.instance_id"),
    ("instance_id", "openstack.instance_id"),
    ("server_id", "openstack.instance_id"),
    ("volume_id", "openstack.volume_id"),
    ("network_id", "openstack.network_id"),
    ("subnet_id", "openstack.subnet_id"),
    ("router_id", "openstack.router_id"),
    ("project_id", "openstack.project_id"),
    ("tenant_id", "openstack.project_id"),
];

/// A request names one or two parts.
const MAX_PARTS_OF_A_SPAN: usize = 8;
const MAX_STATUS_MESSAGE_LENGTH: usize = 1024;
const STATUS_ERROR: i32 = 2;

/// Who sent a span of OpenStack's.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Sender {
    /// OSProfiler's OTLP driver.
    Driver,
    /// oslo.middleware or oslo.messaging.
    Oslo,
}

/// Who sent the spans of a scope, when it is one of OpenStack's senders.
fn sender_of_scope(name: &str) -> Option<Sender> {
    match name {
        "osprofiler.drivers.otlp" => Some(Sender::Driver),
        "oslo.messaging" | "oslo_middleware.tracing" => Some(Sender::Oslo),
        _ => None,
    }
}

pub(super) fn sender_of(row: &SpanItemV3) -> Option<Sender> {
    row.attributes
        .get("scope.name")
        .and_then(|name| sender_of_scope(name))
}

/// Whether a span is an OpenStack cloud's.
pub(crate) fn is_openstack_span(row: &SpanItemV3) -> bool {
    sender_of(row).is_some()
}

/// Gives the services of an OpenStack cloud the names that an operator knows, before anything
/// reads them: the service's row, its keys and every stored span take theirs from there. Two
/// clouds of a project both run a `nova-api`, so the cloud's name comes first.
pub(super) fn name_services(request: &mut Cow<'_, OtlpTracesRequest>) {
    for at in 0..request.resource_spans.len() {
        let Some(driver_name) = name_from_the_driver(&request.resource_spans[at]) else {
            continue;
        };
        let driver_name = driver_name.to_string();
        let Some(resource) = request.to_mut().resource_spans[at].resource.as_mut() else {
            continue;
        };
        let (service, _) = service_and_component(&driver_name);
        let stored_name = match text_of(&resource.attributes, CLOUD_NAME) {
            Some(cloud) => format!("{cloud}/{service}"),
            None => service,
        };
        set_text(&mut resource.attributes, DRIVER_SERVICE_NAME, driver_name);
        set_text(&mut resource.attributes, SERVICE_NAME, stored_name);
    }
}

fn name_from_the_driver(block: &ResourceSpans) -> Option<&str> {
    let is_openstack = block.scope_spans.iter().any(|spans| {
        let scope = spans.scope.as_ref();
        scope.is_some_and(|scope| sender_of_scope(&scope.name).is_some())
    });
    text_of(&block.resource.as_ref()?.attributes, SERVICE_NAME)
        .filter(|name| is_openstack && !trim_js(name).is_empty())
}

fn text_of<'a>(attributes: &'a [KeyValue], key: &str) -> Option<&'a str> {
    match &attributes
        .iter()
        .find(|attribute| attribute.key == key)?
        .value
    {
        AnyValue::String(text) if !text.is_empty() => Some(text),
        _ => None,
    }
}

fn set_text(attributes: &mut Vec<KeyValue>, key: &str, text: String) {
    attributes.retain(|attribute| attribute.key != key);
    attributes.push(KeyValue {
        key: key.to_string(),
        value: AnyValue::String(text),
    });
}

/// The service that the driver calls `<project>-<program>`, and its project: `nova-nova-compute`
/// is `nova-compute` of `nova`. A cloud can put a word of its own before the project, and that is
/// left off.
fn service_and_component(driver_name: &str) -> (String, String) {
    let name = trim_js(driver_name);
    let words: Vec<&str> = name.split('-').collect();
    let Some(project) = words.iter().position(|word| PROJECTS.contains(word)) else {
        let component = if words[0].is_empty() { name } else { words[0] };
        return (name.to_string(), component.to_string());
    };
    let mut service = &words[project..];
    if service.len() > 2 && service[1] == service[0] {
        service = &service[1..];
    }
    let service = service.join("-");
    let service = found(SERVICES_WITH_ANOTHER_NAME, &service).map_or(service, str::to_string);
    (service, words[project].to_string())
}

fn found(pairs: &[(&'static str, &'static str)], word: &str) -> Option<&'static str> {
    pairs
        .iter()
        .find(|(known, _)| *known == word)
        .map(|(_, value)| *value)
}

/// Puts right a span that `sender` sent: what must not be stored goes, and its name, kind, parent
/// and failure say what happened. `false`: it says nothing, and is not stored.
pub(super) fn read_span(sender: Sender, row: &mut SpanItemV3) -> bool {
    keep_known_attributes(sender, row);
    take_out_secrets(row);
    name_service_and_parts(&mut row.attributes);
    read_failure(sender, row);
    if sender == Sender::Driver {
        let function = row.attributes.get(FUNCTION_NAME).map(String::as_str);
        if function == Some(SAYS_NOTHING) && row.status_code != Some(STATUS_ERROR) {
            return false;
        }
        let name = row.name.as_deref().unwrap_or_default();
        if let Some(kind) = driver_kind(name, &row.attributes) {
            row.kind = Some(kind.to_string());
        }
        // Before OSProfiler 4.4.0 a request's first span names a parent that is never sent: the
        // second half of the trace's id.
        if row.parent_span_id.as_ref().is_some_and(|parent| {
            parent.len() == 16 && row.trace_id.len() == 32 && row.trace_id.ends_with(parent)
        }) {
            row.parent_span_id = None;
            row.is_root_span = true;
        }
    }
    let name = row.name.as_deref().unwrap_or_default();
    row.name = Some(stored_name(sender, name, &row.attributes));
    attributes_changed(row);
    true
}

fn keep_known_attributes(sender: Sender, row: &mut SpanItemV3) {
    let attributes = &mut row.attributes;
    let (known, asked) = match sender {
        Sender::Driver => (DRIVER_ATTRIBUTES, None),
        Sender::Oslo => {
            // The route is the path as the service sees it, without what a proxy put before it.
            let asked = match attributes.get("http.url") {
                Some(url) => path_and_query(url),
                None => (attributes.get(HTTP_ROUTE).map_or("", String::as_str), ""),
            };
            (
                OSLO_ATTRIBUTES,
                Some((asked.0.to_string(), asked.1.to_string())),
            )
        }
    };
    attributes.retain(|key, _| known.contains(&key.as_str()) || is_of_the_server(key));
    if let Some((path, query)) = asked {
        for (key, text) in [(HTTP_PATH, path), (HTTP_QUERY, query)] {
            if !text.is_empty() {
                attributes.insert(key.to_string(), text);
            }
        }
    }
}

fn is_of_the_server(key: &str) -> bool {
    PREFIXES_OF_THE_SERVER
        .iter()
        .any(|prefix| key.starts_with(prefix))
}

fn path_and_query(url: &str) -> (&str, &str) {
    let address = url.find("://").map_or(0, |scheme| scheme + 3);
    let Some(path) = url[address..].find('/') else {
        return ("", "");
    };
    let asked = &url[address + path..];
    asked.split_once('?').unwrap_or((asked, ""))
}

/// Takes the secrets out of every text that came with a span, before anything is read from it.
fn take_out_secrets(row: &mut SpanItemV3) {
    for (key, text) in &mut row.attributes {
        if key == HTTP_PATH || key == HTTP_ROUTE {
            take_out_of_path(text);
        } else if !is_of_the_server(key) {
            take_out_of_text(text);
        }
    }
    if let Some(message) = row.status_message.as_mut() {
        take_out_of_text(message);
    }
    for held in row.events.iter_mut().chain(row.links.iter_mut()) {
        if let Some(Value::String(name)) = held.get_mut("name") {
            take_out_of_text(name);
        }
        if let Some(attributes) = held.get_mut("attributes") {
            *attributes = remove_openstack_secret_fields(attributes, 0);
        }
    }
}

fn take_out_of_text(text: &mut String) {
    if let Some(without) = without_openstack_secrets(text, false) {
        *text = without;
    }
}

/// A console's token is a way into an instance, and the one secret that an API holds in its path.
fn take_out_of_path(path: &mut String) {
    const TOKENS: &str = "os-console-auth-tokens";
    if path.contains(TOKENS) {
        let mut is_token = false;
        let segments: Vec<&str> = path
            .split('/')
            .map(|segment| {
                let stored = if is_token {
                    OPENSTACK_SCRUBBED_VALUE
                } else {
                    segment
                };
                is_token = !is_token && segment == TOKENS;
                stored
            })
            .collect();
        *path = segments.join("/");
    }
    take_out_of_text(path);
}

/// Writes which service a span is from and which parts its request names, in the words that logs
/// use. The first part of each kind is named.
fn name_service_and_parts(attributes: &mut BTreeMap<String, String>) {
    if let Some(driver_name) = attributes.get("resource.osprofiler.service.name") {
        let (service, component) = service_and_component(driver_name);
        attributes.insert("openstack.service".to_string(), service);
        attributes.insert("openstack.component".to_string(), component);
    }
    let asked = |key: &str| attributes.get(key).map_or("", String::as_str);
    let mut named: Vec<(&str, String)> = Vec::new();
    for (attribute, id) in parts_of_request(asked(HTTP_PATH), asked(HTTP_QUERY)) {
        if !named.iter().any(|(known, _)| *known == attribute) {
            named.push((attribute, id.to_string()));
        }
    }
    for (attribute, id) in named {
        attributes.insert(attribute.to_string(), id);
    }
}

/// The parts that a request names, each with its attribute. A cloud can put an API under a prefix
/// of its own, so a known word is looked for wherever it stands.
fn parts_of_request<'a>(path: &'a str, query: &'a str) -> Vec<(&'static str, &'a str)> {
    let mut parts: Vec<(&'static str, &'a str)> = Vec::new();
    let mut add = |attribute: &'static str, id: &'a str| {
        if parts.len() < MAX_PARTS_OF_A_SPAN && !parts.contains(&(attribute, id)) {
            parts.push((attribute, id));
        }
    };
    let mut before = None;
    for segment in path.split('/') {
        if let Some(word) = before.filter(|_| is_part_id(segment)) {
            // Cinder's paths have the project right after the version: /v3/<project>/volumes.
            let of_version = || is_api_version(word).then_some("openstack.project_id");
            if let Some(attribute) = found(PARTS_IN_PATHS, word).or_else(of_version) {
                add(attribute, segment);
            }
        }
        before = Some(segment);
    }
    // One parameter given with several values is a list, and is about none of them.
    let mut asked: Vec<(&str, &'static str, Option<&'a str>)> = Vec::new();
    for (parameter, value) in query.split('&').filter_map(|pair| pair.split_once('=')) {
        let Some(attribute) = found(PARTS_IN_QUERIES, parameter) else {
            continue;
        };
        match asked.iter_mut().find(|(known, ..)| *known == parameter) {
            Some((_, _, known)) => *known = known.filter(|known| *known == value),
            None => asked.push((parameter, attribute, Some(value))),
        }
    }
    for (_, attribute, value) in asked {
        if let Some(id) = value.filter(|value| is_part_id(value)) {
            add(attribute, id);
        }
    }
    parts
}

/// Whether `text` can name a part: a UUID, or the 32 hex digits that Keystone names a project by.
fn is_part_id(text: &str) -> bool {
    let bytes = text.as_bytes();
    match bytes.len() {
        36 => bytes.iter().enumerate().all(|(at, byte)| match at {
            8 | 13 | 18 | 23 => *byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        }),
        32 => bytes.iter().all(u8::is_ascii_hexdigit),
        _ => false,
    }
}

/// `v3`, `v2.1`.
fn is_api_version(segment: &str) -> bool {
    segment.strip_prefix('v').is_some_and(|number| {
        number.bytes().any(|byte| byte.is_ascii_digit())
            && number
                .bytes()
                .all(|byte| byte.is_ascii_digit() || byte == b'.')
    })
}

/// A path without what makes it one of its kind, so that the same call has the same name each
/// time.
fn path_in_name(path: &str) -> String {
    let mut name = String::with_capacity(path.len());
    for (at, segment) in path.split('/').enumerate() {
        if at > 0 {
            name.push('/');
        }
        let is_number = !segment.is_empty() && segment.bytes().all(|byte| byte.is_ascii_digit());
        name.push_str(if is_number || is_part_id(segment) {
            "{id}"
        } else {
            segment
        });
    }
    name
}

/// The name that a span is stored under. What the driver writes is:
///
/// ```text
/// WSGI_POST_/compute/v2.1/servers/<id>   a request that a service answered
/// REQUESTS_GET_10.0.0.1                  one that it sent
/// SQL_SELECT                             a statement
/// rpc, compute_api, neutron_api          a traced function, whose name is in `name`
/// ```
///
/// oslo.middleware writes `HTTP POST /servers`, and oslo.messaging's names stand as they came.
fn stored_name(sender: Sender, name: &str, attributes: &BTreeMap<String, String>) -> String {
    if let Some(request) = request_name(sender, name, attributes) {
        return request;
    }
    if sender == Sender::Oslo {
        return name.to_string();
    }
    if let Some(operation) = name.strip_prefix("SQL_") {
        return format!("SQL {operation}");
    }
    let word = found(CUT_NAMES, name).unwrap_or(name);
    match attributes.get(FUNCTION_NAME).filter(|f| !f.is_empty()) {
        Some(function) => format!("{word} {}", short_function_name(function)),
        None => word.to_string(),
    }
}

/// The name of a request: its method, and its path without the ids.
fn request_name(
    sender: Sender,
    name: &str,
    attributes: &BTreeMap<String, String>,
) -> Option<String> {
    let (asked, space) = match sender {
        Sender::Driver => {
            let answered = name.strip_prefix("WSGI_");
            (answered.or_else(|| name.strip_prefix("REQUESTS_"))?, '_')
        }
        Sender::Oslo => (name.strip_prefix("HTTP ")?, ' '),
    };
    if let (Some(method), Some(path)) = (attributes.get(HTTP_METHOD), attributes.get(HTTP_PATH)) {
        return Some(format!("{method} {}", path_in_name(path)));
    }
    // Its attributes were taken off on the way here, and its name says the same.
    let (method, path) = asked.split_once(space)?;
    let mut path = Some(path.to_string()).filter(|path| path.starts_with('/'))?;
    take_out_of_path(&mut path);
    Some(format!("{method} {}", path_in_name(&path)))
}

/// A function without its package: `ComputeManager.build_and_run_instance`. Its whole name stays
/// in its attribute.
fn short_function_name(whole: &str) -> &str {
    let name = whole.split(".<locals>").next().unwrap_or(whole);
    name.rfind('.')
        .filter(|last| *last > 0)
        .and_then(|last| name[..last].rfind('.'))
        .map_or(name, |class| &name[class + 1..])
}

/// The kind of a span that the driver calls something else. A call from one service to another by
/// message has two spans of a function each, one on either side, and those are its producer and
/// its consumer. What the driver calls a client for the `api` in its name is a function inside
/// its service.
fn driver_kind(name: &str, attributes: &BTreeMap<String, String>) -> Option<&'static str> {
    if name.starts_with("WSGI_") {
        return Some("SPAN_KIND_SERVER");
    }
    let function = attributes.get(FUNCTION_NAME).filter(|f| !f.is_empty())?;
    if name != "rpc" {
        return Some("SPAN_KIND_INTERNAL");
    }
    if function.contains(".rpcapi.") {
        return Some("SPAN_KIND_PRODUCER");
    }
    // nova-scheduler sends the wrapper that oslo.messaging puts around the method, and no other.
    let is_answered =
        function.contains(".manager.") || function.starts_with("oslo_messaging.rpc.server.");
    Some(if is_answered {
        "SPAN_KIND_CONSUMER"
    } else {
        "SPAN_KIND_INTERNAL"
    })
}

/// Marks a span that failed, with what went wrong. The driver never sets a span's status: it
/// writes `error` and an event.
fn read_failure(sender: Sender, row: &mut SpanItemV3) {
    let (raised, code) = match sender {
        Sender::Driver => {
            let error = row.attributes.get("error").map(String::as_str);
            let raised = error == Some("true") && !is_only_not_found(&row.events);
            (raised, "status_code")
        }
        Sender::Oslo => (row.status_code == Some(STATUS_ERROR), "http.status_code"),
    };
    let server_error = row
        .attributes
        .get(code)
        .and_then(|code| code.trim().parse::<u32>().ok())
        .filter(|code| *code >= 500);
    if !raised && server_error.is_none() {
        return;
    }
    let words = match sender {
        Sender::Driver => failure_in_events(&row.events),
        // Its first line: a traceback comes after it, and its exception's event has that.
        Sender::Oslo if raised => {
            let message = row.status_message.as_deref().unwrap_or_default();
            let message = truncate_utf16(message, MAX_STATUS_MESSAGE_LENGTH);
            trim_js(message.split('\n').next().unwrap_or_default()).to_string()
        }
        Sender::Oslo => String::new(),
    };
    row.status_code = Some(STATUS_ERROR);
    row.status_message = Some(match server_error {
        Some(code) if words.is_empty() => format!("HTTP {code}"),
        _ => words,
    });
}

fn event_text<'a>(event: &'a Value, key: &str) -> &'a str {
    event["attributes"][key].as_str().unwrap_or_default()
}

/// Whether what went wrong is only that something is not there. Every client of OpenStack asks
/// for a name as if it were an id first, so a request that is about to succeed raises this. The
/// event stays on the span.
fn is_only_not_found(events: &[Value]) -> bool {
    events
        .iter()
        .map(|event| event_text(event, "error.kind"))
        .find(|kind| !kind.is_empty())
        .is_some_and(|kind| kind.ends_with("NotFound"))
}

fn failure_in_events(events: &[Value]) -> String {
    let words = events
        .iter()
        .map(|event| {
            (
                event_text(event, "error.kind"),
                event_text(event, "message"),
            )
        })
        .find(|(kind, message)| !kind.is_empty() || !message.is_empty());
    let text = match words {
        Some((kind, message)) if !kind.is_empty() && !message.is_empty() => {
            format!("{kind}: {message}")
        }
        Some((kind, message)) => format!("{kind}{message}"),
        None => String::new(),
    };
    truncate_utf16(&text, MAX_STATUS_MESSAGE_LENGTH)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kept_times::keep_fixed_times;
    use crate::otlp_codec::{decode_traces_json, span_to_row, OtlpSpanLink, RowMaterializeContext};
    use crate::span_repair::{apply_span_repairs, repair_request};
    use serde_json::json;
    use std::time::{Duration, Instant};

    type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

    /// What Node's own code (`9d77202ce4e`) made of the spans that two real clouds sent, of its
    /// tests' cases and of generated ones.
    const NODE: &[u8] = include_bytes!("../../tests/fixtures/node_openstack_traces.json.gz");
    const RECORDINGS: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../packages/Common/Tests/Fixtures/OpenStack/traces"
    );
    const INSTANCE: &str = "5f2a3a1c-7c11-4a55-9b1e-0a7a7d3f9c11";
    const TRACE: &str = "4e3e0ec6293840b1850409eb1d4b0dee";

    fn node() -> TestResult<Value> {
        let unpacked = flate2::read::GzDecoder::new(NODE);
        Ok(serde_json::from_reader(unpacked)?)
    }

    fn list(value: &Value) -> TestResult<&Vec<Value>> {
        Ok(value.as_array().ok_or("a list")?)
    }

    fn text(value: &Value) -> &str {
        value.as_str().unwrap_or_default()
    }

    /// The rows of an OTLP document's spans, in order. `None`: it is not stored.
    fn rows(document: &[u8]) -> TestResult<Vec<Option<SpanItemV3>>> {
        let context = RowMaterializeContext {
            project_id: "project".to_string(),
            primary_entity_id: "service".to_string(),
            primary_entity_type: "OpenTelemetry".to_string(),
            entity_keys: Vec::new(),
            scalar_entity_keys: Default::default(),
            resource_stamps: BTreeMap::new(),
            retention_days: 15,
            now: chrono::Utc::now(),
        };
        let request = repair_request(Cow::Owned(decode_traces_json(document)?));
        let mut rows = Vec::new();
        for block in &request.resource_spans {
            for spans in &block.scope_spans {
                let scope = spans.scope.as_ref();
                for span in &spans.spans {
                    let mut row = span_to_row(span, block.resource.as_ref(), scope, &context);
                    let is_stored = apply_span_repairs(&mut row);
                    rows.push(is_stored.then_some(row));
                }
            }
        }
        Ok(rows)
    }

    /// A row as Node's answers are written: name, kind, parent, why it failed, its own attributes
    /// and those of its events.
    fn as_node_says_it(row: &SpanItemV3) -> Value {
        let own: BTreeMap<&String, &String> = row
            .attributes
            .iter()
            .filter(|(key, _)| !key.starts_with("resource.") && !key.starts_with("scope."))
            .collect();
        let events: Vec<BTreeMap<&String, String>> = row
            .events
            .iter()
            .filter_map(|event| event["attributes"].as_object())
            .map(|attributes| {
                let written = |value: &Value| {
                    value
                        .as_str()
                        .map_or_else(|| value.to_string(), str::to_string)
                };
                attributes
                    .iter()
                    .map(|(key, value)| (key, written(value)))
                    .collect()
            })
            .collect();
        let failure = row
            .status_message
            .as_ref()
            .filter(|_| row.status_code == Some(STATUS_ERROR));
        json!([
            row.name,
            row.kind,
            row.parent_span_id.as_deref().unwrap_or(""),
            failure,
            own,
            events
        ])
    }

    fn assert_as_node(name: &str, rows: &[Option<SpanItemV3>], node: &[Value]) {
        assert_eq!(rows.len(), node.len(), "{name}");
        for (at, (row, expected)) in rows.iter().zip(node).enumerate() {
            let said = row.as_ref().map_or(Value::Null, as_node_says_it);
            assert_eq!(said, *expected, "{name}, span {at}");
        }
    }

    fn driver_span(name: &str, attributes: Value, events: Value) -> Value {
        json!({"resourceSpans": [{
            "resource": {"attributes": [
                {"key": "service.name", "value": {"stringValue": "nova-nova-compute"}},
            ]},
            "scopeSpans": [{
                "scope": {"name": "osprofiler.drivers.otlp"},
                "spans": [{
                    "traceId": TRACE, "spanId": "1c089ea828fe4f3d", "name": name, "kind": 1,
                    "attributes": attributes, "events": events,
                }],
            }],
        }]})
    }

    fn only_row(document: &Value) -> TestResult<SpanItemV3> {
        let row = rows(document.to_string().as_bytes())?.pop().flatten();
        Ok(row.ok_or("a row")?)
    }

    fn string(key: &str, value: &str) -> Value {
        json!({"key": key, "value": {"stringValue": value}})
    }

    #[test]
    fn what_two_real_clouds_sent_is_stored_as_node_stored_it() -> TestResult {
        keep_fixed_times();
        let node = node()?;
        let recordings = node["recordings"].as_object().ok_or("recordings")?;
        assert_eq!(recordings.len(), 48);
        let mut stored = 0;
        for (name, expected) in recordings {
            let document = std::fs::read(format!("{RECORDINGS}/{name}.json"))?;
            let rows = rows(&document)?;
            assert_as_node(name, &rows, list(expected)?);
            stored += rows.iter().flatten().count();

            let request = repair_request(Cow::Owned(decode_traces_json(&document)?));
            let services: Vec<Option<&str>> = request
                .resource_spans
                .iter()
                .map(|block| text_of(&block.resource.as_ref()?.attributes, SERVICE_NAME))
                .collect();
            assert_eq!(json!(services), node["recordedServices"][name], "{name}");
        }
        assert!(stored > 3_500, "{stored}");
        Ok(())
    }

    #[test]
    fn generated_spans_are_stored_as_node_stored_them() -> TestResult {
        keep_fixed_times();
        let node = node()?;
        for sender in ["driver", "oslo"] {
            let rows = rows(node[sender]["document"].to_string().as_bytes())?;
            assert!(rows.len() > 1_000, "{sender}: {}", rows.len());
            assert_as_node(sender, &rows, list(&node[sender]["expected"])?);
        }
        Ok(())
    }

    #[test]
    fn services_parts_and_paths_are_read_as_node_read_them() -> TestResult {
        let node = node()?;
        for case in list(&node["services"])? {
            let (service, component) = service_and_component(text(&case[0]));
            assert_eq!(
                json!([service, component]),
                json!([case[1], case[2]]),
                "{case}"
            );
        }
        assert_eq!(json!(PART_ATTRIBUTES), node["parts"]);
        for case in list(&node["requests"])? {
            let parts = parts_of_request(text(&case[0]), text(&case[1]));
            assert_eq!(json!(parts), case[2], "{case}");
        }
        for case in list(&node["names"])? {
            assert_eq!(path_in_name(text(&case[0])), text(&case[1]), "{case}");
        }
        Ok(())
    }

    #[test]
    fn a_secret_goes_wherever_a_span_holds_it() -> TestResult {
        let secret = "gAAAAABpZm9vAbCdEfGh_-12AbCdEfGh_-12AbCdEfGh";
        let document = driver_span(
            "WSGI_GET_/v2.1/servers",
            json!([
                string("http.method", "GET"),
                string("http.path", &format!("/proxy/{secret}/servers")),
                string("http.query", &format!("token={secret}")),
                {"key": "args", "value": {"arrayValue": {"values": [{"stringValue": secret}]}}},
                {"key": "kwargs", "value": {"kvlistValue": {"values": [string("admin_password", secret)]}}},
            ]),
            json!([{"name": format!("token={secret}"), "attributes": [
                string("message", &format!("password={secret}")),
                string("password", secret),
                {"key": "held", "value": {"arrayValue": {"values": [{"stringValue": secret}]}}},
            ]}]),
        );
        let row = only_row(&document)?;
        assert!(!serde_json::to_string(&row)?.contains(secret), "{row:?}");
        assert_eq!(row.name.as_deref(), Some("GET /proxy/[REDACTED]/servers"));
        assert_eq!(row.sent.own.len(), 0);
        assert!(row.attributes.keys().all(|key| !key.contains("args")));

        let mut row = row;
        let scope = row.attributes.get_mut("scope.name").ok_or("a scope")?;
        *scope = "oslo.messaging".to_string();
        row.status_code = Some(1);
        row.status_message = Some(format!("password={secret}"));
        row.links = vec![
            json!(OtlpSpanLink::default()),
            json!({"attributes": {"token": secret, "note": format!("token={secret}")}}),
        ];
        assert!(apply_span_repairs(&mut row));
        assert_eq!(row.status_code, Some(1));
        assert!(!serde_json::to_string(&row)?.contains(secret), "{row:?}");
        Ok(())
    }

    #[test]
    fn every_token_of_a_console_goes_from_a_path_and_from_a_name() -> TestResult {
        let tokens =
            format!("/v2.1/os-console-auth-tokens/{INSTANCE}/x/os-console-auth-tokens/another-one");
        let row = only_row(&driver_span(
            &format!("WSGI_GET_{tokens}"),
            json!([string("http.method", "GET"), string("http.path", &tokens)]),
            json!([]),
        ))?;
        let path = "/v2.1/os-console-auth-tokens/[REDACTED]/x/os-console-auth-tokens/[REDACTED]";
        assert_eq!(row.attributes[HTTP_PATH], path);
        assert_eq!(row.name.as_deref(), Some(format!("GET {path}").as_str()));

        // An agent can take an attribute off on the way, and the name holds the same.
        for (name, stored) in [
            (format!("WSGI_GET_{tokens}"), format!("GET {path}")),
            (
                format!("WSGI_DELETE_/v2.1/servers/{INSTANCE}"),
                "DELETE /v2.1/servers/{id}".to_string(),
            ),
            (
                "REQUESTS_GET_10.0.0.1".to_string(),
                "REQUESTS_GET_10.0.0.1".to_string(),
            ),
        ] {
            let row = only_row(&driver_span(&name, json!([]), json!([])))?;
            assert_eq!(row.name, Some(stored));
        }
        Ok(())
    }

    #[test]
    fn a_failure_without_words_of_its_own_says_its_status() -> TestResult {
        for (attributes, message) in [
            (
                json!([{"key": "status_code", "value": {"intValue": 503}}]),
                "HTTP 503",
            ),
            (json!([{"key": "error", "value": {"boolValue": true}}]), ""),
        ] {
            let row = only_row(&driver_span("REQUESTS_GET_10.0.0.1", attributes, json!([])))?;
            assert_eq!(row.status_code, Some(STATUS_ERROR));
            assert_eq!(row.status_message.as_deref(), Some(message));
        }
        Ok(())
    }

    #[test]
    fn a_span_of_anybody_else_is_left_as_it_came() -> TestResult {
        let mut document = driver_span(
            "WSGI_GET_/v2.1/servers",
            json!([
                string("args", "kept"),
                string("scope.name", "osprofiler.drivers.otlp")
            ]),
            json!([]),
        );
        document["resourceSpans"][0]["scopeSpans"][0]["scope"]["name"] = json!("my.app");
        let row = only_row(&document)?;
        assert_eq!(row.name.as_deref(), Some("WSGI_GET_/v2.1/servers"));
        assert_eq!(row.attributes["args"], "kept");
        assert_eq!(row.attributes["resource.service.name"], "nova-nova-compute");
        let request = decode_traces_json(document.to_string().as_bytes())?;
        assert!(matches!(
            repair_request(Cow::Borrowed(&request)),
            Cow::Borrowed(_)
        ));
        Ok(())
    }

    #[test]
    fn a_long_request_is_read_once() -> TestResult {
        let path = format!("/servers/{}", "x/".repeat(512 * 1024));
        let tokens = "/os-console-auth-tokens".repeat(40 * 1024);
        let query = format!(
            "{}{}",
            "device_id=1&".repeat(80 * 1024),
            "a=b&".repeat(1024)
        );
        let started = Instant::now();
        for path in [&path, &tokens] {
            let row = only_row(&driver_span(
                &format!("WSGI_GET_{path}"),
                json!([
                    string("http.method", "GET"),
                    string("http.path", path),
                    string("http.query", &query)
                ]),
                json!([]),
            ))?;
            assert!(row.name.is_some_and(|name| name.starts_with("GET /")));
        }
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "{:?}",
            started.elapsed()
        );
        Ok(())
    }
}
