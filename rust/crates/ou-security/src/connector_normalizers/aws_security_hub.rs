//! An AWS Security Hub finding, in the AWS Security Finding Format, as an OCSF event
//! (`AwsSecurityHubNormalizer.ts`,
//! <https://docs.aws.amazon.com/securityhub/latest/userguide/securityhub-findings-format-syntax.html>):
//! a Compliance Finding when it is the result of a control, else a Detection Finding.

use super::{event_of, first_said, DETECTION_FINDING};
use crate::log_parsers::helpers::{
    build_observables, build_process_fields, content_hash_event_uid, parse_event_time,
    payload_attributes, read_number, read_string, read_string_array, read_value,
    source_time_or_now, ProcessReading,
};
use crate::log_parsers::js::js_trim;
use crate::log_parsers::json::{JsObject, JsValue};
use crate::log_parsers::ocsf::OcsfSeverity;
use crate::mitre::find_mitre_tactic_id_by_name;
use crate::normalized_event::NormalizedEvent;

/// Who makes the record.
pub const VENDOR_NAME: &str = "Amazon Web Services";
/// The product its events are stored under.
pub const PRODUCT_NAME: &str = "AWS Security Hub";

const COMPLIANCE_FINDING: (i32, &str) = (2003, "Compliance Finding");

/// The label, which Security Hub gives every finding; else the score a partner's product sent
/// alone, in Security Hub's own bands.
fn severity_of(finding: &JsObject) -> OcsfSeverity {
    OcsfSeverity::from_text(&read_string(finding, "Severity.Label")).unwrap_or_else(|| {
        match read_number(finding, "Severity.Normalized") {
            None => OcsfSeverity::Unknown,
            Some(score) if score < 0.0 => OcsfSeverity::Unknown,
            Some(score) if score == 0.0 => OcsfSeverity::Informational,
            Some(score) if score < 40.0 => OcsfSeverity::Low,
            Some(score) if score < 70.0 => OcsfSeverity::Medium,
            Some(score) if score < 90.0 => OcsfSeverity::High,
            Some(_) => OcsfSeverity::Critical,
        }
    })
}

fn add_once(list: &mut Vec<String>, value: String) {
    if !value.is_empty() && !list.contains(&value) {
        list.push(value);
    }
}

/// What a finding's `TTPs/{tactic}/{classifier}` types name. The tactics are ATT&CK's, kept by
/// their ids, and by their names when they are none of its. The classifier is the product's own
/// word for what happened (GuardDuty's `UnauthorizedAccess:EC2-SSHBruteForce`) and no technique's
/// id, and is the most specific there is.
fn mitre(finding: &JsObject) -> (Vec<String>, Vec<String>) {
    let (mut tactics, mut techniques) = (Vec::new(), Vec::new());
    for kind in read_string_array(finding, "Types") {
        let parts: Vec<&str> = kind.split('/').map(js_trim).collect();
        if parts.first() != Some(&"TTPs") {
            continue;
        }
        if let Some(tactic) = parts.get(1) {
            let id = find_mitre_tactic_id_by_name(tactic).unwrap_or(tactic);
            add_once(&mut tactics, id.to_owned());
        }
        if parts
            .get(2)
            .is_some_and(|classifier| !classifier.is_empty())
        {
            add_once(&mut techniques, js_trim(&parts[2..].join("/")).to_owned());
        }
    }
    (tactics, techniques)
}

fn objects<'a>(finding: &'a JsObject, path: &str) -> Vec<&'a JsObject> {
    match read_value(finding, path) {
        Some(JsValue::Array(items)) => items.iter().filter_map(JsValue::as_object).collect(),
        _ => Vec::new(),
    }
}

/// Whether a finding is of a control.
fn is_compliance(finding: &JsObject) -> bool {
    matches!(
        read_value(finding, "Compliance"),
        Some(JsValue::Object(compliance)) if !compliance.is_empty()
    )
}

/// Whether a record is a finding: it has an id, and one more of what every finding has.
pub fn is_recognized(raw: &JsObject) -> bool {
    let has = |path: &str| !read_string(raw, path).is_empty();

    has("Id") && (has("ProductArn") || has("AwsAccountId") || has("CreatedAt"))
}

/// A finding as a security event. Its time is when its product created it, which is what a poll
/// goes by: when the activity was first seen can be days before, and is kept among its attributes.
pub fn normalize(raw: &JsObject) -> NormalizedEvent {
    let text = |path: &str| read_string(raw, path);
    let time_at = |path: &str| parse_event_time(read_value(raw, path));
    let created = time_at("CreatedAt");
    // It moves each time the finding changes, so it says nothing of when a copy was stored.
    let updated = match created {
        Some(_) => None,
        None => time_at("UpdatedAt"),
    };
    let (time, stored_time_range) = source_time_or_now(
        created.or(updated).or_else(|| time_at("FirstObservedAt")),
        updated.is_some(),
    );
    let (class, untitled) = if is_compliance(raw) {
        (COMPLIANCE_FINDING, "AWS Security Hub control finding")
    } else {
        (DETECTION_FINDING, "AWS Security Hub finding")
    };
    let title = text("Title");
    let (mitre_tactics, mitre_techniques) = mitre(raw);

    let resources = objects(raw, "Resources");
    let resource_ids: Vec<String> = resources
        .iter()
        .map(|resource| read_string(resource, "Id"))
        .collect();
    // Who and what a finding is about is in the details of its resources: an IAM finding has a
    // user's key, an EC2 one the instance.
    let user = resources
        .iter()
        .map(|resource| {
            first_said(
                [
                    "Details.AwsIamAccessKey.PrincipalName",
                    "Details.AwsIamAccessKey.UserName",
                    "Details.AwsIamUser.UserName",
                ]
                .map(|path| read_string(resource, path)),
            )
        })
        .find(|user| !user.is_empty())
        .unwrap_or_default();
    let host = resources
        .iter()
        .filter(|resource| read_string(resource, "Type") == "AwsEc2Instance")
        .map(|resource| read_string(resource, "Id"))
        .find(|id| !id.is_empty())
        .map(|id| id.rsplit('/').next().unwrap_or_default().to_owned())
        .unwrap_or_default();

    let source_ip = first_said([text("Network.SourceIpV4"), text("Network.SourceIpV6")]);
    let target_ip = first_said([
        text("Network.DestinationIpV4"),
        text("Network.DestinationIpV6"),
    ]);
    let port = read_number(raw, "Network.DestinationPort").unwrap_or(0.0);
    let (process_name, process_path) = (text("Process.Name"), text("Process.Path"));
    let mut named = vec![
        user.clone(),
        host.clone(),
        source_ip.clone(),
        target_ip.clone(),
        text("Network.SourceDomain"),
        text("Network.DestinationDomain"),
    ];
    named.extend(resource_ids.iter().cloned());
    named.extend([text("AwsAccountId"), process_name.clone()]);
    named.extend(
        objects(raw, "Malware").iter().map(|malware| {
            first_said([read_string(malware, "Name"), read_string(malware, "Path")])
        }),
    );
    named.extend(
        objects(raw, "ThreatIntelIndicators")
            .iter()
            .map(|indicator| read_string(indicator, "Value")),
    );
    // The format has no command line of a process, and of its parent only the number.
    let process = build_process_fields(
        Some(&ProcessReading {
            name: process_name.clone(),
            path: process_path.clone(),
            command_line: String::new(),
        }),
        None,
    );

    NormalizedEvent {
        time,
        stored_time_range,
        event_uid: match text("Id") {
            id if id.is_empty() => content_hash_event_uid(raw),
            id => id,
        },
        activity_name: "Create".to_owned(),
        // The retired name of it is still what some products send.
        status_name: first_said([text("Workflow.Status"), text("WorkflowState")]),
        message: first_said([title.clone(), text("Description"), untitled.to_owned()]),
        vendor_name: VENDOR_NAME.to_owned(),
        product_name: PRODUCT_NAME.to_owned(),
        rule_id: text("GeneratorId"),
        rule_name: title,
        mitre_tactics,
        mitre_techniques,
        principal_user: user,
        principal_ip: source_ip,
        principal_process: first_said([process_name, process_path]),
        process_name: process.process_name,
        process_path: process.process_path,
        target_host: host,
        target_ip,
        target_port: port.clamp(0.0, f64::from(i32::MAX)) as i32,
        target_resource: resource_ids.into_iter().next().unwrap_or_default(),
        observables: build_observables(&named),
        attributes: payload_attributes(raw),
        ..event_of(class, severity_of(raw))
    }
}
