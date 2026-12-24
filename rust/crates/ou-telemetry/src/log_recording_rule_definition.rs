//! A log recording rule's definition: which logs it reads, what it computes from them each minute,
//! and what it splits that by.
//!
//! The dashboard's editor checks one as it is written
//! (`Common/Types/Log/LogRecordingRuleDefinition.ts`). Someone who saves a rule through the API,
//! MCP or Terraform has no editor: the same is said here, in the same words, and what is accepted
//! is stored as the editor would, so the worker computes what the list of rules shows.

use crate::ingestion_keys::is_uuid;
use crate::validation::TelemetryValidationError;
use ou_config::js;
use serde_json::{json, Map, Value};
use std::collections::HashSet;

/// `LOG_RECORDING_RULE_AGGREGATION_TYPES`.
const AGGREGATIONS: [&str; 10] = [
    "Count", "Avg", "Sum", "Min", "Max", "P50", "P75", "P90", "P95", "P99",
];
/// The one aggregation that reads no attribute.
const COUNT: &str = "Count";
/// `LogSeverity`.
const SEVERITIES: [&str; 7] = [
    "Unspecified",
    "Information",
    "Warning",
    "Error",
    "Trace",
    "Debug",
    "Fatal",
];

const MAX_GROUP_BY_ATTRIBUTES: usize = 5;
const MAX_ATTRIBUTE_FILTERS: usize = 10;
const MAX_TELEMETRY_SERVICES: usize = 100;
const MAX_ATTRIBUTE_KEY_LENGTH: usize = 256;
const MAX_ATTRIBUTE_VALUE_LENGTH: usize = 1000;
const MAX_BODY_LENGTH: usize = 500;
const MAX_UNIT_LENGTH: usize = 50;

/// Attributes OneUptime writes on the metrics its rules compute.
const RESERVED_ATTRIBUTE_PREFIX: &str = "oneuptime.derived.";

fn refused<T>(reason: impl Into<String>) -> Result<T, TelemetryValidationError> {
    Err(TelemetryValidationError(reason.into()))
}

/// What a create or an update stores for the definition it sends
/// (`LogRecordingRuleService.getDefinitionToStore`): refused with the first thing wrong with it,
/// else with its texts trimmed and without empty rows and repeats.
pub fn log_recording_rule_definition_to_store(
    raw: Option<&Value>,
) -> Result<Value, TelemetryValidationError> {
    let read;
    let definition = match raw {
        None | Some(Value::Null) => return refused("Definition is required."),
        Some(Value::String(text)) if text.is_empty() => return refused("Definition is required."),
        // The dashboard's JSON fields send text.
        Some(Value::String(text)) => {
            read = serde_json::from_str::<Value>(text).ok();
            read.as_ref()
        }
        sent => sent,
    };
    let Some(Value::Object(definition)) = definition else {
        return refused("Definition is not valid JSON.");
    };

    let filter = filter_to_store(sent(definition, "filter"))?;
    let aggregation = aggregation(definition.get("aggregationType"))?;
    let value_attribute = value_attribute(sent(definition, "valueAttribute"), aggregation)?;
    let group_by = group_by_to_store(sent(definition, "groupByAttributes"))?;
    let unit = match sent(definition, "unit") {
        None => "",
        Some(Value::String(unit)) => js::trim(unit),
        Some(_) => return refused("The unit must be text (e.g. ms)."),
    };
    if js::utf16_len(unit) > MAX_UNIT_LENGTH {
        return refused(format!(
            "The unit must be {MAX_UNIT_LENGTH} characters or fewer."
        ));
    }

    let mut stored = json!({
        "filter": filter,
        "aggregationType": aggregation,
        "groupByAttributes": group_by,
        "unit": unit,
    });
    if let Some(attribute) = value_attribute {
        stored["valueAttribute"] = json!(attribute);
    }
    Ok(stored)
}

/// A field that was sent: null is none.
fn sent<'a>(json: &'a Map<String, Value>, field: &str) -> Option<&'a Value> {
    json.get(field).filter(|value| !value.is_null())
}

fn aggregation(raw: Option<&Value>) -> Result<&'static str, TelemetryValidationError> {
    let Some(raw) = raw.filter(|value| js::truthy(value)) else {
        return refused("Choose an aggregation.");
    };
    match AGGREGATIONS
        .iter()
        .find(|known| raw.as_str() == Some(**known))
    {
        Some(known) => Ok(*known),
        None => refused(format!(
            "Unknown aggregation \"{}\". Choose one of: {}.",
            js::value_to_string(raw),
            AGGREGATIONS.join(", ")
        )),
    }
}

/// The attribute everything but Count reads.
fn value_attribute<'a>(
    raw: Option<&'a Value>,
    aggregation: &str,
) -> Result<Option<&'a str>, TelemetryValidationError> {
    let attribute = match raw {
        None => "",
        Some(Value::String(key)) => js::trim(key),
        Some(_) => return refused("The numeric attribute must be an attribute key."),
    };
    if aggregation == COUNT {
        return Ok(None);
    }
    if attribute.is_empty() {
        return refused("Choose the numeric attribute to aggregate (e.g. latency).");
    }
    check_attribute_key(attribute, "The numeric attribute")?;
    Ok(Some(attribute))
}

fn group_by_to_store(raw: Option<&Value>) -> Result<Vec<&str>, TelemetryValidationError> {
    let rows = match raw {
        None => return Ok(Vec::new()),
        Some(Value::Array(rows)) => rows,
        Some(_) => return refused("Group by must be a list of attribute keys."),
    };
    // A row left blank groups by nothing.
    let is_blank = |row: &&Value| row.as_str().is_some_and(|key| js::trim(key).is_empty());
    if rows.iter().filter(|row| !is_blank(row)).count() > MAX_GROUP_BY_ATTRIBUTES {
        return refused(format!(
            "A rule can group by at most {MAX_GROUP_BY_ATTRIBUTES} attributes."
        ));
    }
    let mut keys: Vec<&str> = Vec::new();
    for (index, row) in rows.iter().enumerate() {
        let Some(key) = row.as_str().map(js::trim) else {
            return refused(format!(
                "Group by attribute #{} must be an attribute key.",
                index + 1
            ));
        };
        if key.is_empty() {
            continue;
        }
        check_attribute_key(key, &format!("Group by attribute \"{key}\""))?;
        if key
            .to_ascii_lowercase()
            .starts_with(RESERVED_ATTRIBUTE_PREFIX)
        {
            return refused(format!("Group by attribute \"{key}\" is in the reserved {RESERVED_ATTRIBUTE_PREFIX} namespace, which OneUptime writes on derived metrics."));
        }
        if keys.contains(&key) {
            return refused(format!("Group by attribute \"{key}\" is listed twice."));
        }
        keys.push(key);
    }
    Ok(keys)
}

/// Which logs the rule reads (`getFilterValidationError`): every filter may be left out, and they
/// hold together.
fn filter_to_store(raw: Option<&Value>) -> Result<Value, TelemetryValidationError> {
    let none = Map::new();
    let filter = match raw {
        None => &none,
        Some(Value::Object(filter)) => filter,
        Some(_) => return refused("The log filter is not valid."),
    };
    let services = services_to_store(sent(filter, "telemetryServiceIds"))?;
    let severities = severities_to_store(sent(filter, "severityTexts"))?;
    let body = match sent(filter, "body") {
        None => "",
        Some(Value::String(body)) => js::trim(body),
        Some(_) => return refused("The body filter must be text."),
    };
    if js::utf16_len(body) > MAX_BODY_LENGTH {
        return refused(format!(
            "The body filter must be {MAX_BODY_LENGTH} characters or fewer."
        ));
    }
    let attributes = attribute_filters_to_store(sent(filter, "attributeFilters"))?;
    Ok(json!({
        "telemetryServiceIds": services,
        "severityTexts": severities,
        "body": body,
        "attributeFilters": attributes,
    }))
}

fn services_to_store(raw: Option<&Value>) -> Result<Vec<String>, TelemetryValidationError> {
    let rows = match raw {
        None => return Ok(Vec::new()),
        Some(Value::Array(rows)) => rows,
        Some(_) => return refused("Telemetry services must be a list of service ids."),
    };
    if rows.len() > MAX_TELEMETRY_SERVICES {
        return refused(format!(
            "A rule can be limited to at most {MAX_TELEMETRY_SERVICES} telemetry services."
        ));
    }
    let mut ids: Vec<String> = Vec::new();
    for row in rows {
        // Plain text, or the `{ _type: "ObjectID", value }` an id is sent as.
        let id = row
            .as_str()
            .or_else(|| row.get("value").and_then(Value::as_str));
        let Some(valid) = id.map(js::trim).filter(|id| is_uuid(id)) else {
            let shown = id.map_or_else(|| js::value_to_string(row), str::to_string);
            return refused(format!("\"{shown}\" is not a telemetry service id."));
        };
        let valid = valid.to_ascii_lowercase();
        if !ids.contains(&valid) {
            ids.push(valid);
        }
    }
    Ok(ids)
}

fn severities_to_store(raw: Option<&Value>) -> Result<Vec<&str>, TelemetryValidationError> {
    let rows = match raw {
        None => return Ok(Vec::new()),
        Some(Value::Array(rows)) => rows,
        Some(_) => return refused("Severities must be a list."),
    };
    let mut severities: Vec<&str> = Vec::new();
    for row in rows {
        let Some(severity) = row.as_str().filter(|text| SEVERITIES.contains(text)) else {
            return refused(format!(
                "\"{}\" is not a log severity. Use one of: {}.",
                js::value_to_string(row),
                SEVERITIES.join(", ")
            ));
        };
        if !severities.contains(&severity) {
            severities.push(severity);
        }
    }
    Ok(severities)
}

fn attribute_filters_to_store(raw: Option<&Value>) -> Result<Vec<Value>, TelemetryValidationError> {
    let rows = match raw {
        None => return Ok(Vec::new()),
        Some(Value::Array(rows)) => rows,
        Some(_) => return refused("Attribute filters must be a list."),
    };
    // A row left blank filters nothing.
    let is_blank = |row: &Value| {
        row.is_object()
            && ["key", "value"]
                .iter()
                .all(|field| text_or_number(row.get(field)).is_none_or(|text| text.is_empty()))
    };
    if rows.iter().filter(|row| !is_blank(row)).count() > MAX_ATTRIBUTE_FILTERS {
        return refused(format!(
            "A rule can have at most {MAX_ATTRIBUTE_FILTERS} attribute filters."
        ));
    }
    let mut seen: HashSet<String> = HashSet::new();
    let mut filters = Vec::new();
    for (index, row) in rows.iter().enumerate() {
        let number = index + 1;
        if !row.is_object() {
            return refused(format!("Attribute filter #{number} is not valid."));
        }
        let (Some(key), Some(value)) = (
            text_or_number(row.get("key")),
            text_or_number(row.get("value")),
        ) else {
            return refused(format!(
                "Attribute filter #{number} needs a key and a value."
            ));
        };
        if key.is_empty() && value.is_empty() {
            continue;
        }
        if key.is_empty() || value.is_empty() {
            return refused(
                "Each attribute filter needs both a key and a value (or remove the row).",
            );
        }
        check_attribute_key(&key, &format!("Attribute filter \"{key}\""))?;
        if js::utf16_len(&value) > MAX_ATTRIBUTE_VALUE_LENGTH {
            return refused(format!("The value of attribute filter \"{key}\" must be {MAX_ATTRIBUTE_VALUE_LENGTH} characters or fewer."));
        }
        if !seen.insert(key.to_ascii_lowercase()) {
            return refused(format!("Attribute filter \"{key}\" is listed twice. A log carries one value per attribute."));
        }
        filters.push(json!({ "key": key, "value": value }));
    }
    Ok(filters)
}

/// A text or a number as text, trimmed; none for anything else.
fn text_or_number(value: Option<&Value>) -> Option<String> {
    match value {
        Some(text @ (Value::String(_) | Value::Number(_))) => {
            Some(js::trim(&js::value_to_string(text)).to_string())
        }
        _ => None,
    }
}

/// The shape the log explorer's own filters accept (`LOG_RECORDING_RULE_ATTRIBUTE_KEY_PATTERN`).
fn check_attribute_key(key: &str, subject: &str) -> Result<(), TelemetryValidationError> {
    if js::utf16_len(key) > MAX_ATTRIBUTE_KEY_LENGTH {
        return refused(format!(
            "{subject} must be {MAX_ATTRIBUTE_KEY_LENGTH} characters or fewer."
        ));
    }
    if !key
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || b"._:/-".contains(&byte))
    {
        return refused(format!(
            "{subject} may only contain letters, digits and . _ : / - characters."
        ));
    }
    Ok(())
}
