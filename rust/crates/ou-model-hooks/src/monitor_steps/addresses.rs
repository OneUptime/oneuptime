//! Where a step's check goes: its address and its port (#18166).
//!
//! One that is none was saved as it came. Its check asked nobody, so the monitor went offline
//! and opened incidents for a typing mistake, and its page in the Dashboard could not be opened.

use super::refused;
use crate::js;
use ou_config::placeholders::placeholders;
use ou_db_pg::typed_values::{
    hostname_from_text, ip_from_text, port_from_text, refused_value, stored_url,
};
use ou_db_pg::DbError;
use serde_json::{json, Map, Value};

const ADDRESS: &str = "monitorDestination";
const PORT: &str = "monitorDestinationPort";
const NOT_A_PORT: &str = "Port is not in valid format.";

/// Reads where a step goes as the types the Dashboard reads it with (`MonitorStep.fromJSON`),
/// and refuses what is none in their words.
pub(super) fn read_step(step: &mut Map<String, Value>) -> Result<(), DbError> {
    if let Some(address) = step.get_mut(ADDRESS) {
        if let Some(read) = read_address(address).map_err(refused)? {
            *address = read;
        }
    }
    if let Some(port) = step.get(PORT) {
        match read_port(port).map_err(refused)? {
            Some(port) => step.insert(PORT.to_string(), json!({ "_type": "Port", "value": port })),
            None => step.remove(PORT),
        };
    }
    Ok(())
}

/// An address as it is saved; `None` for what names none.
fn read_address(written: &Value) -> Result<Option<Value>, String> {
    let value = match written {
        Value::Object(typed) => typed.get("value"),
        _ => Some(written),
    };
    let text = value.and_then(Value::as_str);
    let kind = match (written.get("_type").and_then(Value::as_str), text) {
        (Some(kind @ ("URL" | "Hostname" | "IP")), _) => kind,
        (_, Some(text)) if !js::trim(text).is_empty() => kind_of(js::trim(text)),
        _ => return Ok(None),
    };
    let read = match (kind, text) {
        ("URL", Some(text)) if text.contains("://") => text.to_string(),
        // Without a scheme no check could ask it: it is completed.
        ("URL", Some(text)) => stored_url(js::trim(text)),
        ("URL", None) => return Ok(None),
        // The server fills a secret in when it gives a probe the monitor.
        (_, Some(text)) if names_a_secret(text) => js::trim(text).to_string(),
        ("IP", text) => ip_from_text(js::trim(text.unwrap_or_default()))?,
        (_, Some(text)) => hostname_from_text(text)?,
        (_, None) => match value.filter(|value| !js::is_falsy(Some(value))) {
            None => String::new(),
            Some(value) => {
                let value = refused_value(&value.to_string());
                return Err(format!("Hostname {value} is not in valid format."));
            }
        },
    };
    Ok(Some(json!({ "_type": kind, "value": read })))
}

/// What an address written without its type is.
fn kind_of(text: &str) -> &'static str {
    if text.contains("://") {
        "URL"
    } else if ip_from_text(text).is_ok() {
        "IP"
    } else {
        "Hostname"
    }
}

fn names_a_secret(text: &str) -> bool {
    placeholders(text).any(|found| found.inner.starts_with("monitorSecrets."))
}

/// The port a step names, typed or as a bare number or text; `None` for what names none.
fn read_port(written: &Value) -> Result<Option<u16>, String> {
    if js::is_falsy(Some(written)) {
        return Ok(None);
    }
    let value = match written {
        Value::Object(typed) => typed.get("value").unwrap_or(&Value::Null),
        _ => written,
    };
    let text = match value {
        Value::Null => String::new(),
        Value::String(text) => text.clone(),
        Value::Number(_) => match js::to_number(value) {
            number if number.fract() == 0.0 => format!("{number:.0}"),
            _ => return Err(NOT_A_PORT.to_string()),
        },
        _ => return Err(NOT_A_PORT.to_string()),
    };
    match port_from_text(&text)? {
        0 => Err(NOT_A_PORT.to_string()),
        port => Ok(Some(port)),
    }
}
