//! A Microsoft Sentinel incident (Azure Resource Manager's
//! `Microsoft.SecurityInsights/incidents`) as an OCSF Incident Finding
//! (`MicrosoftSentinelNormalizer.ts`).

use super::{event_of, first_said};
use crate::log_parsers::helpers::{
    build_observables, content_hash_event_uid, parse_event_time, payload_attributes, read_string,
    read_string_array, read_value, source_time_or_now,
};
use crate::log_parsers::js::js_trim;
use crate::log_parsers::json::{JsObject, JsValue};
use crate::log_parsers::ocsf::OcsfSeverity;
use crate::mitre::{find_mitre_tactic_id_by_name, tactic_name_key};
use crate::normalized_event::NormalizedEvent;

/// Who makes the record.
pub const VENDOR_NAME: &str = "Microsoft";
/// The product its events are stored under.
pub const PRODUCT_NAME: &str = "Microsoft Sentinel";

const INCIDENT_FINDING: (i32, &str) = (2005, "Incident Finding");
const RESOURCE_TYPE: &str = "microsoft.securityinsights/incidents";

/// The two tactics of industrial control systems, which only Sentinel names.
const ICS_TACTICS: [(&str, &str); 2] = [
    ("impairprocesscontrol", "TA0106"),
    ("inhibitresponsefunction", "TA0107"),
];

/// The last part of an Azure resource id: a rule's own id, which is what a person knows it by.
fn last_segment(id: &str) -> &str {
    let trimmed = js_trim(id).trim_end_matches('/');
    trimmed.rsplit('/').next().unwrap_or(trimmed)
}

/// Sentinel names tactics; the matrix's ids are kept, as every source's are. One the matrix does
/// not have (PreAttack) keeps its name, which can still be searched for.
fn tactic_id(name: &str) -> String {
    let in_ics = || {
        let key = tactic_name_key(name);
        ICS_TACTICS
            .iter()
            .find(|(tactic, _)| *tactic == key)
            .map(|(_, id)| *id)
    };
    find_mitre_tactic_id_by_name(name)
        .or_else(in_ics)
        .unwrap_or_else(|| js_trim(name))
        .to_owned()
}

fn each_once(values: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut kept: Vec<String> = Vec::new();
    for value in values {
        let value = js_trim(&value).to_owned();
        if !value.is_empty() && !kept.contains(&value) {
            kept.push(value);
        }
    }
    kept
}

/// The names of an incident's labels.
fn labels(raw: &JsObject) -> Vec<String> {
    let Some(JsValue::Array(labels)) = read_value(raw, "properties.labels") else {
        return Vec::new();
    };
    labels
        .iter()
        .filter_map(|label| match label {
            JsValue::Object(label) => Some(read_string(label, "labelName")),
            JsValue::String(label) => Some(label.clone()),
            _ => None,
        })
        .filter(|name| !name.is_empty())
        .collect()
}

/// Whether a record is an incident: it says so, or its properties have a creation time and a title
/// or a number. Anything else, an error that slipped into a page, makes no row.
pub fn is_recognized(raw: &JsObject) -> bool {
    let has = |path: &str| !read_string(raw, path).is_empty();

    read_string(raw, "type").to_lowercase() == RESOURCE_TYPE
        || (matches!(read_value(raw, "properties"), Some(JsValue::Object(_)))
            && has("properties.createdTimeUtc")
            && (has("properties.title") || has("properties.incidentNumber")))
}

/// An incident as a security event. Its time is when Sentinel created it, which is what a poll
/// goes by: the activity it is about can be days older, and is kept among its attributes.
pub fn normalize(raw: &JsObject) -> NormalizedEvent {
    let text = |path: &str| read_string(raw, path);
    let time_at = |path: &str| parse_event_time(read_value(raw, path));
    let severity =
        OcsfSeverity::from_text(&text("properties.severity")).unwrap_or(OcsfSeverity::Unknown);
    let created = time_at("properties.createdTimeUtc");
    // It moves each time the incident changes, so it says nothing of when a copy was stored.
    let modified = match created {
        Some(_) => None,
        None => time_at("properties.lastModifiedTimeUtc"),
    };
    let (time, stored_time_range) = source_time_or_now(created.or(modified), modified.is_some());
    let title = text("properties.title");
    let number = text("properties.incidentNumber");
    let numbered = if number.is_empty() {
        "Microsoft Sentinel incident".to_owned()
    } else {
        format!("Microsoft Sentinel incident {number}")
    };
    let rules = read_string_array(raw, "properties.relatedAnalyticRuleIds");
    let tactics = read_string_array(raw, "properties.additionalData.tactics");
    let owner = [
        text("properties.owner.userPrincipalName"),
        text("properties.owner.email"),
        text("properties.owner.objectId"),
    ];

    NormalizedEvent {
        time,
        stored_time_range,
        // `name` is the incident's GUID, the same each time it is listed; its `id` ends in it.
        event_uid: match first_said([text("name"), last_segment(&text("id")).to_owned()]) {
            id if id.is_empty() => content_hash_event_uid(raw),
            id => id,
        },
        activity_name: "Create".to_owned(),
        status_name: text("properties.status"),
        message: first_said([title.clone(), text("properties.description"), numbered]),
        vendor_name: VENDOR_NAME.to_owned(),
        product_name: PRODUCT_NAME.to_owned(),
        rule_id: rules
            .first()
            .map(|rule| last_segment(rule).to_owned())
            .unwrap_or_default(),
        rule_name: title,
        mitre_tactics: each_once(tactics.iter().map(|tactic| tactic_id(tactic))),
        mitre_techniques: each_once(read_string_array(
            raw,
            "properties.additionalData.techniques",
        )),
        principal_user: first_said([owner[0].clone(), owner[1].clone()]),
        target_resource: text("properties.incidentUrl"),
        observables: build_observables(&owner.into_iter().chain(labels(raw)).collect::<Vec<_>>()),
        attributes: payload_attributes(raw),
        ..event_of(INCIDENT_FINDING, severity)
    }
}
