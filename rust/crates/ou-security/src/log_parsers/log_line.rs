//! One log line as the parsers read it, and the event a parser's reading becomes
//! (`SecurityLogLine.ts`).
//!
//! Every parser reads a line with `find` and slices, never a regular expression with a
//! repeat: anybody can write into a log, so the time a parser takes grows in line with the
//! line, whatever it holds.

use std::net::Ipv6Addr;

use chrono::{DateTime, Utc};
use serde_json::{Map, Value};

use super::client_address_trust::TrustedProxies;
use super::format::{
    SecurityLogFormat, SECURITY_LOG_FORMAT_ATTRIBUTE, SECURITY_LOG_ID_ATTRIBUTE,
    SECURITY_LOG_SOURCE_ATTRIBUTE, SECURITY_LOG_SOURCE_VALUE,
};
use super::helpers::{
    build_observables, build_process_fields, get_resource_id_match_key,
    get_resource_id_observables, ProcessReading, MAX_RESOURCE_ID_LENGTH,
};
use super::js::{js_len, js_number_to_string, js_prefix, js_trim};
use super::json::{js_to_string, JsObject};
use super::ocsf::{ocsf_category_for_class_uid, ocsf_class_name, OcsfSeverity};
use super::scrubbed::{
    locate_hashed_user_field, mark_address_scrubbed, read_event_address, read_event_users,
    read_scrubbed_address, scrubbed_address_attributes, ScrubbedAddressPlace, ScrubbedAddressRole,
};
use crate::normalized_event::NormalizedEvent;

/// One log line as the log parsers read it: the line, the attributes it was sent with
/// (flattened, the way the Log table stores them) and where it came from.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SecurityLogLine {
    /// The line itself.
    pub body: String,
    /// The Log row's attributes, string values as ClickHouse's `Map(String, String)` returns them.
    pub attributes: Map<String, Value>,
    /// When the line was written.
    pub time: DateTime<Utc>,
    /// The log record's own id, so an event can always be traced back to it.
    pub log_id: Option<String>,
    /// The service the log was sent under.
    pub service_name: Option<String>,
    /// The record the log was sent under (a Service, a Host, a cluster...).
    pub resource_id: Option<String>,
    /// That record's type.
    pub resource_type: Option<String>,
    /// The trace the line was written in.
    pub trace_id: Option<String>,
    /// The span the line was written in.
    pub span_id: Option<String>,
    /// The session the line was written in.
    pub session_id: Option<String>,
    /// The proxies the line's project trusts to forward a client's address. `None`: only the
    /// private addresses every project trusts.
    pub trusted_proxies: Option<TrustedProxies>,
}

/// The longest line a text parser reads; past it a line is cut, not skipped.
pub const MAX_TEXT_LINE_LENGTH: usize = 16 * 1024;

/// The longest JSON document a JSON parser reads; a bigger one is skipped.
pub const MAX_JSON_LINE_LENGTH: usize = 256 * 1024;

/// The longest message an event made from a log keeps.
pub const MAX_EVENT_MESSAGE_LENGTH: usize = 1000;

/// An IP address, a port or a host name is never longer than this.
pub(crate) const MAX_TOKEN_LENGTH: usize = 255;

/// A trace, span or session id is never longer than this.
pub const MAX_TELEMETRY_ID_LENGTH: usize = 128;

/// The most attributes an event made from one structured record keeps.
pub const MAX_RECORD_ATTRIBUTES: usize = 300;

/// The longest value of an attribute an event made from a record keeps.
pub const MAX_RECORD_ATTRIBUTE_VALUE_LENGTH: usize = 1000;

/// `${value ? `${prefix}${value}` : ""}`: a part of a message that is there only when its
/// value is.
pub(crate) fn prefixed(prefix: &str, value: &str) -> String {
    if value.is_empty() {
        String::new()
    } else {
        format!("{prefix}{value}")
    }
}

/// `cutText`: at most `limit` of JavaScript's characters, the last of them an ellipsis.
///
/// A cut between an astral character's two halves keeps the first half in JavaScript, which
/// UTF-8 - and so whatever stores the event - writes as U+FFFD; so does this, the text as long
/// in JavaScript's characters.
pub fn cut_text(text: &str, limit: usize) -> String {
    if js_len(text) <= limit {
        return text.to_owned();
    }

    let units = limit.saturating_sub(1);
    let head = js_prefix(text, units);

    if js_len(head) < units {
        format!("{head}\u{fffd}…")
    } else {
        format!("{head}…")
    }
}

/// `text.slice(0, MAX_TEXT_LINE_LENGTH)`: a text parser's view of a long line.
pub(crate) fn text_line(body: &str) -> &str {
    js_prefix(body, MAX_TEXT_LINE_LENGTH)
}

/// `readWord`: the word that starts at `from`, up to the next space; empty for one longer
/// than a token.
pub fn read_word(text: &str, from: usize) -> &str {
    let Some(rest) = text.get(from..) else {
        return "";
    };

    if rest.is_empty() {
        return "";
    }

    let word = match rest.find(' ') {
        Some(end) => &rest[..end],
        None => rest,
    };

    if js_len(word) > MAX_TOKEN_LENGTH {
        ""
    } else {
        word
    }
}

/// `IP.isIPv4`: four decimal parts of 0-255, none with a leading zero.
pub(crate) fn is_ipv4(text: &str) -> bool {
    let mut parts = 0;

    for part in text.split('.') {
        parts += 1;

        if parts > 4
            || part.is_empty()
            || part.len() > 3
            || !part.bytes().all(|byte| byte.is_ascii_digit())
            || (part.len() > 1 && part.starts_with('0'))
            || part.parse::<u16>().map_or(true, |value| value > 255)
        {
            return false;
        }
    }

    parts == 4
}

/// `IP.isIPv6`: every text form of RFC 4291, and a link-local address with its zone.
pub(crate) fn is_ipv6(text: &str) -> bool {
    if let Some((address, zone)) = text.split_once('%') {
        // fe80:(?::[0-9a-f]{0,4}){0,4}%[0-9a-z]+, without case.
        let Some(rest) = address
            .get(..5)
            .filter(|prefix| prefix.eq_ignore_ascii_case("fe80:"))
            .map(|_| &address[5..])
        else {
            return false;
        };

        if zone.is_empty() || !zone.bytes().all(|byte| byte.is_ascii_alphanumeric()) {
            return false;
        }

        if rest.is_empty() {
            return true;
        }

        let Some(groups) = rest.strip_prefix(':') else {
            return false;
        };
        let groups: Vec<&str> = groups.split(':').collect();

        return groups.len() <= 4
            && groups.iter().all(|group| {
                group.len() <= 4 && group.bytes().all(|byte| byte.is_ascii_hexdigit())
            });
    }

    text.bytes()
        .all(|byte| byte.is_ascii_hexdigit() || byte == b':' || byte == b'.')
        && text.contains(':')
        && text.parse::<Ipv6Addr>().is_ok()
}

/// `IP.isIP`.
pub(crate) fn is_ip(text: &str) -> bool {
    is_ipv4(text) || is_ipv6(text)
}

/// `ObjectID.isValidUUID`.
pub(crate) fn is_valid_uuid(text: &str) -> bool {
    let bytes = text.as_bytes();

    bytes.len() == 36
        && bytes.iter().enumerate().all(|(index, byte)| match index {
            8 | 13 | 18 | 23 => *byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        })
}

/// `readIpAddressOnly`: a valid IPv4 or IPv6 address, else empty.
pub fn read_ip_address_only(value: &str) -> String {
    let candidate = js_trim(value);

    if candidate.is_empty() || js_len(candidate) > 64 {
        return String::new();
    }

    if is_ip(candidate) {
        candidate.to_owned()
    } else {
        String::new()
    }
}

fn read_scrubbed_address_value(value: &str) -> String {
    read_scrubbed_address(value)
        .map(|scrubbed| scrubbed.value)
        .unwrap_or_default()
}

/// `readIpAddress`: an address, or what a scrub rule left in its place, else empty.
pub fn read_ip_address(value: &str) -> String {
    let address = read_ip_address_only(value);

    if address.is_empty() {
        read_scrubbed_address_value(value)
    } else {
        address
    }
}

/// `readRemoteIpAddressOnly`: an address that is not this machine's own nor "any", an IPv4
/// address written as IPv6 read as the IPv4 one; never what a scrub rule left.
pub fn read_remote_ip_address_only(value: &str) -> String {
    let mut candidate = js_trim(value);

    if let Some(prefix) = candidate.get(..7) {
        if prefix.eq_ignore_ascii_case("::ffff:") {
            let mapped = &candidate[7..];

            if !read_ip_address_only(mapped).is_empty() && !mapped.contains(':') {
                candidate = mapped;
            }
        }
    }

    let address = read_ip_address_only(candidate);

    if address.is_empty() {
        return String::new();
    }

    let lower = address.to_lowercase();

    if lower == "::1" || lower == "::" || lower == "0.0.0.0" || lower.starts_with("127.") {
        return String::new();
    }

    address
}

/// `readRemoteIpAddress`: a remote address, or what a scrub rule left in its place.
pub fn read_remote_ip_address(value: &str) -> String {
    let address = read_remote_ip_address_only(value);

    if address.is_empty() {
        read_scrubbed_address_value(value)
    } else {
        address
    }
}

/// `pickAddress`: the first address, else the first value a scrub rule left, else empty.
pub fn pick_address<S: AsRef<str>>(values: &[S]) -> String {
    let mut scrubbed = String::new();

    for value in values {
        let text = js_trim(value.as_ref());

        if text.is_empty() {
            continue;
        }

        if read_scrubbed_address(text).is_none() {
            return text.to_owned();
        }

        if scrubbed.is_empty() {
            scrubbed = text.to_owned();
        }
    }

    scrubbed
}

/// `boundAttributes`: a record's flat fields as an event's attributes, at most
/// `MAX_RECORD_ATTRIBUTES` of them in the record's order, each cut to `max_value_length`.
pub fn bound_attributes(flattened: &JsObject, max_value_length: usize) -> Map<String, Value> {
    let mut bounded = Map::new();
    let mut count = 0;

    for (key, raw) in flattened.iter() {
        if count >= MAX_RECORD_ATTRIBUTES {
            break;
        }

        if matches!(raw, super::json::JsValue::Null) {
            continue;
        }

        let value = js_to_string(raw);
        bounded.insert(key, Value::String(cut_text(&value, max_value_length)));
        count += 1;
    }

    bounded
}

/// `readPort`: a port number 1-65535, else 0.
pub fn read_port(value: &str) -> i32 {
    let candidate = js_trim(value);

    if candidate.is_empty() || candidate.len() > 5 || !candidate.bytes().all(|b| b.is_ascii_digit())
    {
        return 0;
    }

    match candidate.parse::<i32>() {
        Ok(port) if (1..=65535).contains(&port) => port,
        _ => 0,
    }
}

/// An attribute's value as JavaScript's `typeof value === "string"` / `"number"` reads it.
fn attribute_text_value(value: &Value) -> Option<String> {
    match value {
        Value::String(text) if !js_trim(text).is_empty() => {
            Some(js_prefix(js_trim(text), MAX_TOKEN_LENGTH).to_owned())
        }
        Value::Number(number) => number
            .as_f64()
            .filter(|value| value.is_finite())
            .map(js_number_to_string),
        _ => None,
    }
}

/// `readAttribute`: the first value among `keys`, as text.
pub fn read_attribute(attributes: &Map<String, Value>, keys: &[&str]) -> String {
    for key in keys {
        if let Some(text) = attributes.get(*key).and_then(attribute_text_value) {
            return text;
        }
    }

    String::new()
}

/// `readLogHost`: the host a line was written on, from the attributes OTLP and syslog set.
pub fn read_log_host(line: &SecurityLogLine) -> String {
    read_attribute(
        &line.attributes,
        &[
            "host.name",
            "resource.host.name",
            "hostname",
            "syslog.hostname",
            "_HOSTNAME",
            "k8s.node.name",
        ],
    )
}

/// The network device's id, as ingest stamps it on a line it matched to one.
pub const NETWORK_DEVICE_ID_ATTRIBUTE: &str = "networkDevice.id";
/// The network device's name.
pub const NETWORK_DEVICE_NAME_ATTRIBUTE: &str = "networkDevice.name";

/// `readLogNetworkDevice`: the network device a line came from, by a real id and its name.
pub fn read_log_network_device(attributes: &Map<String, Value>) -> Map<String, Value> {
    let mut device = Map::new();
    let Some(Value::String(id)) = attributes.get(NETWORK_DEVICE_ID_ATTRIBUTE) else {
        return device;
    };

    let id = js_trim(id);

    if !is_valid_uuid(id) {
        return device;
    }

    device.insert(
        NETWORK_DEVICE_ID_ATTRIBUTE.to_owned(),
        Value::String(id.to_owned()),
    );

    if let Some(Value::String(name)) = attributes.get(NETWORK_DEVICE_NAME_ATTRIBUTE) {
        let name = js_trim(name);

        if !name.is_empty() {
            device.insert(
                NETWORK_DEVICE_NAME_ATTRIBUTE.to_owned(),
                Value::String(cut_text(name, MAX_TOKEN_LENGTH)),
            );
        }
    }

    device
}

/// The Docker host a container's events name.
pub const SECURITY_LOG_DOCKER_HOST_ATTRIBUTE: &str = "oneuptime.log.docker.host";
/// The Podman host a container's events name.
pub const SECURITY_LOG_PODMAN_HOST_ATTRIBUTE: &str = "oneuptime.log.podman.host";
/// The cloud resource a line is of.
pub const SECURITY_LOG_CLOUD_RESOURCE_ATTRIBUTE: &str = "oneuptime.log.cloud.resource_id";
/// The serverless function a line is of.
pub const SECURITY_LOG_FUNCTION_ATTRIBUTE: &str = "oneuptime.log.faas.name";
/// The record the log was sent under, by its id...
pub const SECURITY_LOG_RESOURCE_ID_ATTRIBUTE: &str = "oneuptime.log.resource.id";
/// ...and its type.
pub const SECURITY_LOG_RESOURCE_TYPE_ATTRIBUTE: &str = "oneuptime.log.resource.type";
/// The Log row's key the cloud resource is read from.
pub const SECURITY_LOG_ROW_CLOUD_RESOURCE_KEY: &str = "resource.cloud.resource_id";
/// The Log row's key the function is read from.
pub const SECURITY_LOG_ROW_FUNCTION_KEY: &str = "resource.faas.name";
/// The longest function name a line's `faas.name` is read as.
pub const MAX_LOG_FUNCTION_NAME_LENGTH: usize = 255;

/// `readLogContainerHost`: the Docker or Podman host a container's line was written on.
pub fn read_log_container_host(attributes: &Map<String, Value>) -> Map<String, Value> {
    let mut host_attribute = Map::new();
    let runtime = read_attribute(
        attributes,
        &["resource.container.runtime", "container.runtime"],
    )
    .to_lowercase();
    let attribute = match runtime.as_str() {
        "docker" => SECURITY_LOG_DOCKER_HOST_ATTRIBUTE,
        "podman" => SECURITY_LOG_PODMAN_HOST_ATTRIBUTE,
        _ => return host_attribute,
    };
    let host = read_attribute(attributes, &["resource.host.name", "host.name"]);

    if !host.is_empty() {
        host_attribute.insert(attribute.to_owned(), Value::String(host));
    }

    host_attribute
}

/// A row's text attribute, trimmed: empty when it is none, or longer than `limit`.
fn read_exact_attribute<'a>(
    attributes: &'a Map<String, Value>,
    key: &str,
    limit: usize,
) -> &'a str {
    let text = match attributes.get(key) {
        Some(Value::String(text)) => js_trim(text),
        _ => "",
    };

    if js_len(text) <= limit {
        text
    } else {
        ""
    }
}

/// `readLogCloudResource`: the cloud resource a line is of, an Azure ID by its key.
pub fn read_log_cloud_resource(attributes: &Map<String, Value>) -> Map<String, Value> {
    let mut resource = Map::new();
    let id = read_exact_attribute(
        attributes,
        SECURITY_LOG_ROW_CLOUD_RESOURCE_KEY,
        MAX_RESOURCE_ID_LENGTH,
    );

    if !id.is_empty() {
        resource.insert(
            SECURITY_LOG_CLOUD_RESOURCE_ATTRIBUTE.to_owned(),
            Value::String(get_resource_id_match_key(id)),
        );
    }

    resource
}

/// `readLogFunction`: the serverless function a line is of.
pub fn read_log_function(attributes: &Map<String, Value>) -> Map<String, Value> {
    let mut function = Map::new();
    let name = read_exact_attribute(
        attributes,
        SECURITY_LOG_ROW_FUNCTION_KEY,
        MAX_LOG_FUNCTION_NAME_LENGTH,
    );

    if !name.is_empty() {
        function.insert(
            SECURITY_LOG_FUNCTION_ATTRIBUTE.to_owned(),
            Value::String(name.to_owned()),
        );
    }

    function
}

/// What a parser read of a line, before it is an event (`LogSecurityEventInput`). Empty text
/// is "not said", as `undefined` is in Node.
#[derive(Debug, Clone)]
pub struct LogSecurityEventInput<'a> {
    /// The line read.
    pub line: &'a SecurityLogLine,
    /// The format it was read as.
    pub format: SecurityLogFormat,
    /// The OCSF class.
    pub class_uid: i32,
    /// The class's name for a record no OCSF class fits (class 0).
    pub class_name: String,
    /// The activity.
    pub activity_name: String,
    /// The outcome.
    pub status_name: String,
    /// How much it matters.
    pub severity: OcsfSeverity,
    /// The one-line summary.
    pub message: String,
    /// The record's own time; the line's when `None`.
    pub time: Option<DateTime<Utc>>,
    /// Who made the record, when the line says so itself.
    pub vendor_name: String,
    /// The product that made it, when the line says so itself.
    pub product_name: String,
    /// The rule that found it.
    pub rule_id: String,
    /// That rule's name.
    pub rule_name: String,
    /// The source's own id for the record.
    pub event_uid: String,
    /// Ids it may have been stored under before.
    pub event_uid_aliases: Vec<String>,
    /// Which of a line's records it is, for a line that holds several.
    pub record_index: Option<usize>,
    /// Who acted.
    pub principal_user: String,
    /// The host that acted.
    pub principal_host: String,
    /// The address it came from, or what a scrub rule left of it.
    pub principal_ip: String,
    /// The acting process.
    pub principal_process: String,
    /// The process the line is about.
    pub process: Option<ProcessReading>,
    /// Its parent.
    pub parent_process: Option<ProcessReading>,
    /// Who was acted on.
    pub target_user: String,
    /// The host acted on.
    pub target_host: String,
    /// The address it went to, or what a scrub rule left of it.
    pub target_ip: String,
    /// The port it went to.
    pub target_port: i32,
    /// The resource acted on.
    pub target_resource: String,
    /// The cloud resources the record is about.
    pub resource_ids: Vec<String>,
    /// What the parser read, already flat.
    pub attributes: Map<String, Value>,
    /// MITRE ATT&CK tactics.
    pub mitre_tactics: Vec<String>,
    /// MITRE ATT&CK techniques.
    pub mitre_techniques: Vec<String>,
}

impl<'a> LogSecurityEventInput<'a> {
    /// A reading with nothing said but what every event says.
    pub fn new(
        line: &'a SecurityLogLine,
        format: SecurityLogFormat,
        class_uid: i32,
        severity: OcsfSeverity,
    ) -> Self {
        Self {
            line,
            format,
            class_uid,
            class_name: String::new(),
            activity_name: String::new(),
            status_name: String::new(),
            severity,
            message: String::new(),
            time: None,
            vendor_name: String::new(),
            product_name: String::new(),
            rule_id: String::new(),
            rule_name: String::new(),
            event_uid: String::new(),
            event_uid_aliases: Vec::new(),
            record_index: None,
            principal_user: String::new(),
            principal_host: String::new(),
            principal_ip: String::new(),
            principal_process: String::new(),
            process: None,
            parent_process: None,
            target_user: String::new(),
            target_host: String::new(),
            target_ip: String::new(),
            target_port: 0,
            target_resource: String::new(),
            resource_ids: Vec::new(),
            attributes: Map::new(),
            mitre_tactics: Vec::new(),
            mitre_techniques: Vec::new(),
        }
    }
}

/// `readEventHost`: a host the event names, unless it is what a scrub rule left of an address.
pub fn read_event_host(value: &str) -> String {
    let text = js_trim(value);

    if !text.is_empty() && read_scrubbed_address(text).is_some() {
        String::new()
    } else {
        text.to_owned()
    }
}

/// `readTelemetryId`: a trace, span or session id, empty for none (all zeros, too long).
pub fn read_telemetry_id(value: Option<&str>) -> String {
    let id = js_trim(value.unwrap_or(""));

    if id.is_empty() || js_len(id) > MAX_TELEMETRY_ID_LENGTH {
        return String::new();
    }

    if id.chars().all(|c| c == '0' || c == '-') {
        return String::new();
    }

    id.to_owned()
}

fn merge(target: &mut Map<String, Value>, source: Map<String, Value>) {
    for (key, value) in source {
        target.insert(key, value);
    }
}

/// `buildLogSecurityEvent`: a parser's reading of a line as the security event it becomes.
/// The vendor and product are the format's unless the line named its own, the class and
/// category OCSF's, and every event says where it came from: the logs, its format and the id
/// of the log record.
pub fn build_log_security_event(input: LogSecurityEventInput<'_>) -> NormalizedEvent {
    let line = input.line;
    let (category_uid, category_name) = ocsf_category_for_class_uid(input.class_uid);
    let class_name = {
        let own = if input.class_uid == 0 {
            js_trim(&input.class_name)
        } else {
            ""
        };

        if !own.is_empty() {
            own.to_owned()
        } else {
            ocsf_class_name(input.class_uid)
                .unwrap_or("Base Event")
                .to_owned()
        }
    };
    let log_id = line.log_id.clone().unwrap_or_default();

    let principal_host = read_event_host(&input.principal_host);
    let target_host = read_event_host(&input.target_host);

    let principal_address = read_event_address(&input.principal_ip);
    let target_address = read_event_address(&input.target_ip);

    let mut attributes = input.attributes;
    attributes.insert(
        SECURITY_LOG_SOURCE_ATTRIBUTE.to_owned(),
        Value::String(SECURITY_LOG_SOURCE_VALUE.to_owned()),
    );
    attributes.insert(
        SECURITY_LOG_FORMAT_ATTRIBUTE.to_owned(),
        Value::String(input.format.as_str().to_owned()),
    );

    // An address a scrub rule hid is no address; the event says a rule hid it, unless the
    // parser marked it itself (it knows where it read it).
    for (role, reading) in [
        (ScrubbedAddressRole::Principal, &principal_address),
        (ScrubbedAddressRole::Target, &target_address),
    ] {
        if let Some(scrubbed) = &reading.scrubbed {
            if !attributes.contains_key(scrubbed_address_attributes(role).hidden) {
                mark_address_scrubbed(
                    &mut attributes,
                    role,
                    scrubbed,
                    ScrubbedAddressPlace::LogBody,
                );
            }
        }
    }

    let principal_field = locate_hashed_user_field(
        &input.principal_user,
        &line.attributes,
        Some(&line.body),
        &[],
    );
    let target_field =
        locate_hashed_user_field(&input.target_user, &line.attributes, Some(&line.body), &[]);
    let (principal_user, target_user) = read_event_users(
        &input.principal_user,
        &input.target_user,
        &mut attributes,
        Some("log"),
        &principal_field,
        &target_field,
    );

    if !log_id.is_empty() {
        attributes.insert(
            SECURITY_LOG_ID_ATTRIBUTE.to_owned(),
            Value::String(log_id.clone()),
        );
    }

    if let Some(service) = line.service_name.as_deref().filter(|name| !name.is_empty()) {
        attributes.insert(
            "oneuptime.log.service".to_owned(),
            Value::String(service.to_owned()),
        );
    }

    let resource_id = js_trim(line.resource_id.as_deref().unwrap_or(""));
    let resource_type = js_trim(line.resource_type.as_deref().unwrap_or(""));

    if !resource_type.is_empty() && is_valid_uuid(resource_id) {
        attributes.insert(
            SECURITY_LOG_RESOURCE_ID_ATTRIBUTE.to_owned(),
            Value::String(resource_id.to_owned()),
        );
        attributes.insert(
            SECURITY_LOG_RESOURCE_TYPE_ATTRIBUTE.to_owned(),
            Value::String(resource_type.to_owned()),
        );
    }

    merge(&mut attributes, read_log_network_device(&line.attributes));
    merge(&mut attributes, read_log_container_host(&line.attributes));
    merge(&mut attributes, read_log_cloud_resource(&line.attributes));
    merge(&mut attributes, read_log_function(&line.attributes));

    let record_suffix = input
        .record_index
        .map(|index| format!(":{index}"))
        .unwrap_or_default();
    let event_uid = if !input.event_uid.is_empty() {
        input.event_uid.clone()
    } else if !log_id.is_empty() {
        format!("log:{log_id}{record_suffix}")
    } else {
        String::new()
    };
    let event_uid_aliases: Vec<String> = if input.event_uid.is_empty() {
        Vec::new()
    } else {
        input
            .event_uid_aliases
            .into_iter()
            .filter(|alias| !alias.is_empty() && *alias != event_uid)
            .collect()
    };

    let vendor = js_trim(&input.vendor_name);
    let product = js_trim(&input.product_name);
    let process = build_process_fields(input.process.as_ref(), input.parent_process.as_ref());
    let principal_ip = principal_address.address;
    let target_ip = target_address.address;

    let mut observed: Vec<String> = vec![
        principal_user.clone(),
        target_user.clone(),
        principal_host.clone(),
        target_host.clone(),
        principal_ip.clone(),
        target_ip.clone(),
    ];
    observed.extend(get_resource_id_observables(&input.resource_ids));

    NormalizedEvent {
        time: input.time.unwrap_or(line.time),
        event_uid,
        event_uid_aliases,
        stored_time_range: Default::default(),
        category_uid,
        category_name: category_name.to_owned(),
        class_uid: input.class_uid,
        class_name,
        activity_name: input.activity_name,
        severity_id: input.severity.id(),
        severity_name: input.severity.as_str().to_owned(),
        status_name: input.status_name,
        message: cut_text(&input.message, MAX_EVENT_MESSAGE_LENGTH),
        vendor_name: cut_text(
            if vendor.is_empty() {
                input.format.vendor_name()
            } else {
                vendor
            },
            MAX_TOKEN_LENGTH,
        ),
        product_name: cut_text(
            if product.is_empty() {
                input.format.product_name()
            } else {
                product
            },
            MAX_TOKEN_LENGTH,
        ),
        rule_id: cut_text(js_trim(&input.rule_id), MAX_TOKEN_LENGTH),
        rule_name: cut_text(js_trim(&input.rule_name), MAX_TOKEN_LENGTH),
        mitre_tactics: input.mitre_tactics,
        mitre_techniques: input.mitre_techniques,
        observables: build_observables(&observed),
        principal_user,
        principal_host,
        principal_ip,
        principal_process: js_trim(&input.principal_process).to_owned(),
        process_name: process.process_name,
        process_path: process.process_path,
        process_command_line: process.process_command_line,
        parent_process_name: process.parent_process_name,
        parent_process_path: process.parent_process_path,
        parent_process_command_line: process.parent_process_command_line,
        target_user,
        target_host,
        target_ip,
        target_port: input.target_port,
        target_resource: js_trim(&input.target_resource).to_owned(),
        attributes,
        trace_id: Some(read_telemetry_id(line.trace_id.as_deref())),
        span_id: Some(read_telemetry_id(line.span_id.as_deref())),
        session_id: Some(read_telemetry_id(line.session_id.as_deref())),
        request_outcome: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_told_as_node_tells_them() {
        for (text, is_address) in [
            ("203.0.113.7", true),
            ("01.2.3.4", false),
            ("256.1.1.1", false),
            ("1.2.3", false),
            ("2001:db8::1", true),
            ("::", true),
            ("::ffff:192.0.2.1", true),
            ("2001:db8::1:192.0.2.1", true),
            ("1:2:3:4:5:6:7:8", true),
            ("1:2:3:4:5:6:7:8:9", false),
            ("fe80::1%eth0", true),
            ("FE80::1%eth0", true),
            ("2001:db8::1%eth0", false),
            ("[2001:db8::1]", false),
            ("2001:0db8:85a3:::8a2e:0370:7334", false),
            (" 203.0.113.7", false),
            ("26.7.38.18", true),
        ] {
            assert_eq!(is_ip(text), is_address, "{text}");
        }
    }

    #[test]
    fn a_word_is_read_up_to_its_space() {
        assert_eq!(read_word("from 203.0.113.7 port", 5), "203.0.113.7");
        assert_eq!(read_word("x", 5), "");
        assert_eq!(read_word(&"a".repeat(300), 0), "");
    }

    #[test]
    fn text_is_cut_with_an_ellipsis() {
        assert_eq!(cut_text("abcdef", 4), "abc…");
        assert_eq!(cut_text("abc", 4), "abc");
    }

    #[test]
    fn telemetry_ids_are_read_as_node_reads_them() {
        assert_eq!(read_telemetry_id(Some(" abc ")), "abc");
        assert_eq!(read_telemetry_id(Some("00000000-0000")), "");
        assert_eq!(read_telemetry_id(Some(&"a".repeat(129))), "");
        assert_eq!(read_telemetry_id(None), "");
    }
}
