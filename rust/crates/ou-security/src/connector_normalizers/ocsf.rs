//! An event in the Open Cybersecurity Schema Framework (`OcsfNormalizer.ts`,
//! <https://schema.ocsf.io/>), which is the shape OneUptime keeps: its ids are taken as they are,
//! and the names it leaves out - most of them are optional - are those OCSF gives the ids.

use super::{event_of, first_said};
use crate::log_parsers::helpers::{
    build_observables, build_process_fields, content_hash_event_uid, join_path, parse_event_time,
    payload_attributes, read_number, read_string, read_value, source_time_or_now, ProcessFields,
    ProcessReading,
};
use crate::log_parsers::js::js_trim;
use crate::log_parsers::json::{JsObject, JsValue};
use crate::log_parsers::ocsf::{ocsf_class_name, OcsfSeverity};
use crate::normalized_event::NormalizedEvent;

const PROCESS_ACTIVITY: i32 = 1007;

/// Whether a record is an OCSF event: it names its class.
pub fn is_event(event: &JsObject) -> bool {
    read_number(event, "class_uid").is_some()
}

/// The OCSF `Process` at `at`: its name, its executable's path, its command line.
fn process_at(event: &JsObject, at: &str) -> ProcessReading {
    let text = |leaf: &str| read_string(event, &format!("{at}.{leaf}"));
    ProcessReading {
        name: first_said([text("name"), text("file.name")]),
        path: first_said([
            text("file.path"),
            text("path"),
            join_path(&text("file.parent_folder"), &text("file.name")),
        ]),
        command_line: text("cmd_line"),
    }
}

/// Whether a Process Activity is a launch: its id says so, or its name when it has no id, or
/// nothing, since nearly every process event is one.
fn is_launch(event: &JsObject) -> bool {
    match read_number(event, "activity_id") {
        Some(id) => id == 1.0,
        None => {
            let name = read_string(event, "activity_name");
            matches!(js_trim(&name).to_lowercase().as_str(), "" | "launch")
        }
    }
}

/// The activity's name: the event's, or for a Process Activity the one OCSF gives its id.
fn activity_of(event: &JsObject, class: i32) -> String {
    let named = read_string(event, "activity_name");
    if !named.is_empty() || class != PROCESS_ACTIVITY {
        return named;
    }
    let id = read_number(event, "activity_id");
    [
        (0.0, "Unknown"),
        (1.0, "Launch"),
        (2.0, "Terminate"),
        (3.0, "Open"),
        (4.0, "Inject"),
        (5.0, "Set User ID"),
        (99.0, "Other"),
    ]
    .into_iter()
    .find(|(activity, _)| id == Some(*activity))
    .map(|(_, name)| name.to_owned())
    .unwrap_or_default()
}

/// The process an event is about, and its parent. A Process Activity is about its `process`,
/// which in a launch the actor's process started; in any other activity the actor's is some other
/// process. Classes without a `process` (network, file) are about the actor's.
fn processes_of(event: &JsObject, class: i32) -> ProcessFields {
    let target = process_at(event, "process");
    let actor = process_at(event, "actor.process");
    let launch = class == PROCESS_ACTIVITY && is_launch(event);
    if target.names_process() {
        let own_parent = process_at(event, "process.parent_process");
        let parent = if launch {
            own_parent.merged_with(&actor)
        } else {
            own_parent
        };
        return build_process_fields(Some(&target), Some(&parent));
    }
    if class == PROCESS_ACTIVITY {
        return build_process_fields(None, launch.then_some(&actor));
    }
    build_process_fields(
        Some(&actor),
        Some(&process_at(event, "actor.process.parent_process")),
    )
}

/// The objects of the list at `path`.
fn objects_at<'a>(event: &'a JsObject, path: &str) -> impl Iterator<Item = &'a JsObject> {
    let items = match read_value(event, path) {
        Some(JsValue::Array(items)) => items.as_slice(),
        _ => &[],
    };
    items.iter().filter_map(JsValue::as_object)
}

/// The ids `attacks` gives of a `part`, a tactic or a technique, each once.
fn attack_ids(event: &JsObject, part: &str) -> Vec<String> {
    let mut ids = Vec::new();
    for attack in objects_at(event, "attacks") {
        let id =
            first_said(["uid", "id"].map(|leaf| read_string(attack, &format!("{part}.{leaf}"))));
        if !id.is_empty() && !ids.contains(&id) {
            ids.push(id);
        }
    }
    ids
}

/// An OCSF event as a security event.
pub fn normalize(event: &JsObject) -> NormalizedEvent {
    let text = |path: &str| read_string(event, path);
    let class = read_number(event, "class_uid").map_or(0, |uid| uid as i32);
    let class_name = first_said([
        text("class_name"),
        ocsf_class_name(class).unwrap_or("Base Event").to_owned(),
    ]);
    let severity = match read_number(event, "severity_id") {
        Some(id) => OcsfSeverity::from_id(id),
        None => OcsfSeverity::from_text(&text("severity")).unwrap_or_default(),
    };
    let time = ["time", "time_dt", "metadata.logged_time"]
        .iter()
        .find_map(|path| read_value(event, path));
    let (time, stored_time_range) = source_time_or_now(parse_event_time(time), false);
    let principal_user = first_said([text("actor.user.name"), text("actor.user.email_addr")]);
    let principal_host = first_said([text("src_endpoint.hostname"), text("device.hostname")]);
    let principal_ip = first_said([text("src_endpoint.ip"), text("device.ip")]);
    let target_user = text("user.name");
    let target_host = text("dst_endpoint.hostname");
    let target_ip = text("dst_endpoint.ip");
    let mut named = vec![
        principal_user.clone(),
        target_user.clone(),
        principal_host.clone(),
        target_host.clone(),
        principal_ip.clone(),
        target_ip.clone(),
    ];
    named.extend(objects_at(event, "observables").map(|one| read_string(one, "value")));
    let process = processes_of(event, class);
    let of_class = event_of((class, &class_name), severity);

    NormalizedEvent {
        time,
        stored_time_range,
        event_uid: match text("metadata.uid") {
            uid if uid.is_empty() => content_hash_event_uid(event),
            uid => uid,
        },
        category_uid: read_number(event, "category_uid")
            .map_or(of_class.category_uid, |uid| uid as i32),
        category_name: first_said([text("category_name"), of_class.category_name]),
        activity_name: activity_of(event, class),
        status_name: first_said([text("status"), text("disposition")]),
        message: first_said([text("message"), text("finding_info.title"), class_name]),
        vendor_name: text("metadata.product.vendor_name"),
        product_name: text("metadata.product.name"),
        rule_id: first_said([text("metadata.rule.uid"), text("finding_info.uid")]),
        rule_name: first_said([text("metadata.rule.name"), text("finding_info.title")]),
        mitre_tactics: attack_ids(event, "tactic"),
        mitre_techniques: attack_ids(event, "technique"),
        principal_user,
        principal_host,
        principal_ip,
        principal_process: first_said([text("actor.process.name"), text("actor.process.cmd_line")]),
        process_name: process.process_name,
        process_path: process.process_path,
        process_command_line: process.process_command_line,
        parent_process_name: process.parent_process_name,
        parent_process_path: process.parent_process_path,
        parent_process_command_line: process.parent_process_command_line,
        target_user,
        target_host,
        target_ip,
        target_port: read_number(event, "dst_endpoint.port").map_or(0, |port| port as i32),
        target_resource: first_said([
            text("resources.name"),
            text("resources.uid"),
            text("api.operation"),
            text("http_request.url.hostname"),
        ]),
        observables: build_observables(&named),
        attributes: payload_attributes(event),
        ..of_class
    }
}
