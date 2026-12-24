//! A security event in no format OneUptime knows (`GenericNormalizer.ts`): JSON of a SIEM, a
//! webhook or a script, read by the names such events use for the same thing. What none of them
//! names is still among its attributes.

use super::{event_of, first_said};
use crate::log_parsers::helpers::{
    build_observables, build_process_fields, content_hash_event_uid, parse_event_time,
    payload_attributes, prettify_event_type, read_string, read_value, source_time_or_now,
    ProcessReading,
};
use crate::log_parsers::js::{is_js_whitespace, js_trim};
use crate::log_parsers::json::JsObject;
use crate::log_parsers::ocsf::OcsfSeverity;
use crate::normalized_event::NormalizedEvent;
use serde_json::{Map, Value};

const MESSAGE: [&str; 8] = [
    "message",
    "msg",
    "summary",
    "description",
    "title",
    "alert_name",
    "alertName",
    "name",
];
const SEVERITY: [&str; 6] = [
    "severity",
    "severity_name",
    "level",
    "priority",
    "risk_level",
    "riskLevel",
];
const TIME: [&str; 10] = [
    "timestamp",
    "time",
    "@timestamp",
    "event_time",
    "eventTime",
    "created_at",
    "createdAt",
    "date",
    "detected_at",
    "detectedAt",
];
const USER: [&str; 7] = [
    "user",
    "username",
    "user_name",
    "userName",
    "account",
    "principal",
    "actor",
];
const HOST: [&str; 8] = [
    "host",
    "hostname",
    "host_name",
    "computer",
    "computer_name",
    "device",
    "device_name",
    "machine",
];
const SOURCE_IP: [&str; 9] = [
    "source_ip",
    "src_ip",
    "sourceIp",
    "srcIp",
    "client_ip",
    "clientIp",
    "ip",
    "ip_address",
    "ipAddress",
];
const TARGET_IP: [&str; 7] = [
    "destination_ip",
    "dest_ip",
    "dst_ip",
    "destinationIp",
    "target_ip",
    "targetIp",
    "server_ip",
];
const TYPE: [&str; 5] = ["event_type", "eventType", "category", "type", "action"];
const VENDOR: [&str; 3] = ["vendor", "vendor_name", "vendorName"];
const PRODUCT: [&str; 6] = [
    "product",
    "product_name",
    "productName",
    "source",
    "log_source",
    "logSource",
];
const RULE_NAME: [&str; 5] = ["rule", "rule_name", "ruleName", "signature", "detection"];
const ID: [&str; 7] = [
    "id", "uid", "uuid", "event_id", "eventId", "alert_id", "alertId",
];

// The process fields are read off the flat attributes, where a nested `process: { command_line }`
// and a dotted "process.command_line" are the same key, as are Falco's "proc.cmdline". Windows
// Security's NewProcessName and ParentProcessName hold full paths. A lowercase `image` is left
// alone, being a container's as often as a process's, and a plain `process` text is the command
// line last of all, as Splunk's CIM spells it.
const PROCESS_NAME: [&str; 6] = [
    "process_name",
    "processName",
    "process.name",
    "proc.name",
    "output_fields.proc.name",
    "comm",
];
const PROCESS_PATH: [&str; 10] = [
    "process_path",
    "processPath",
    "Image",
    "NewProcessName",
    "exe",
    "executable",
    "process.executable",
    "process.path",
    "proc.exepath",
    "output_fields.proc.exepath",
];
const COMMAND_LINE: [&str; 9] = [
    "command_line",
    "commandLine",
    "CommandLine",
    "cmdline",
    "cmd_line",
    "process.command_line",
    "proc.cmdline",
    "output_fields.proc.cmdline",
    "process",
];
const PARENT_PROCESS_NAME: [&str; 5] = [
    "parent_process_name",
    "parentProcessName",
    "process.parent.name",
    "proc.pname",
    "output_fields.proc.pname",
];
const PARENT_PROCESS_PATH: [&str; 8] = [
    "parent_process_path",
    "parentProcessPath",
    "ParentImage",
    "parent_image",
    "ParentProcessName",
    "process.parent.executable",
    "proc.pexepath",
    "output_fields.proc.pexepath",
];
const PARENT_COMMAND_LINE: [&str; 7] = [
    "parent_command_line",
    "parentCommandLine",
    "ParentCommandLine",
    "parent_cmdline",
    "process.parent.command_line",
    "proc.pcmdline",
    "output_fields.proc.pcmdline",
];

/// The first of `names` the event says something under.
fn first_of(event: &JsObject, names: &[&str]) -> String {
    names
        .iter()
        .map(|name| read_string(event, name))
        .find(|said| !said.is_empty())
        .unwrap_or_default()
}

/// The first of `names` among the flat attributes that is not blank.
fn first_flat(attributes: &Map<String, Value>, names: &[&str]) -> String {
    names
        .iter()
        .filter_map(|name| attributes.get(*name)?.as_str())
        .find(|said| !js_trim(said).is_empty())
        .unwrap_or_default()
        .to_owned()
}

/// A security event of any JSON object.
pub fn normalize(event: &JsObject) -> NormalizedEvent {
    let severity = OcsfSeverity::from_text(&first_of(event, &SEVERITY)).unwrap_or_default();
    let time = TIME
        .iter()
        .find_map(|name| parse_event_time(read_value(event, name)));
    let (time, stored_time_range) = source_time_or_now(time, false);
    let class_name = match first_of(event, &TYPE) {
        none if none.is_empty() => "Base Event".to_owned(),
        kind => prettify_event_type(&kind.replace(
            |letter: char| is_js_whitespace(letter) || matches!(letter, '.' | '-'),
            "_",
        )),
    };
    let principal_user = first_of(event, &USER);
    let principal_host = first_of(event, &HOST);
    let principal_ip = first_of(event, &SOURCE_IP);
    let target_ip = first_of(event, &TARGET_IP);
    let attributes = payload_attributes(event);
    let process = build_process_fields(
        Some(&ProcessReading {
            name: first_flat(&attributes, &PROCESS_NAME),
            path: first_flat(&attributes, &PROCESS_PATH),
            command_line: first_flat(&attributes, &COMMAND_LINE),
        }),
        Some(&ProcessReading {
            name: first_flat(&attributes, &PARENT_PROCESS_NAME),
            path: first_flat(&attributes, &PARENT_PROCESS_PATH),
            command_line: first_flat(&attributes, &PARENT_COMMAND_LINE),
        }),
    );

    NormalizedEvent {
        time,
        stored_time_range,
        event_uid: match first_of(event, &ID) {
            id if id.is_empty() => content_hash_event_uid(event),
            id => id,
        },
        status_name: read_string(event, "status"),
        message: first_said([first_of(event, &MESSAGE), "Security event".to_owned()]),
        vendor_name: first_of(event, &VENDOR),
        product_name: first_of(event, &PRODUCT),
        rule_id: first_of(event, &["rule_id", "ruleId"]),
        rule_name: first_of(event, &RULE_NAME),
        principal_process: read_string(event, "process"),
        process_name: process.process_name,
        process_path: process.process_path,
        process_command_line: process.process_command_line,
        parent_process_name: process.parent_process_name,
        parent_process_path: process.parent_process_path,
        parent_process_command_line: process.parent_process_command_line,
        target_user: read_string(event, "target_user"),
        target_host: read_string(event, "target_host"),
        target_resource: read_string(event, "target"),
        observables: build_observables(&[
            &principal_user,
            &principal_host,
            &principal_ip,
            &target_ip,
        ]),
        principal_user,
        principal_host,
        principal_ip,
        target_ip,
        attributes,
        ..event_of((0, &class_name), severity)
    }
}
