//! What a connection's settings and credentials must be, whoever sends them
//! (`SecurityEventConnectionService`'s checks): a connection that is saved is one the poller can
//! use, so a wrong key, a missing credential or an address it may not call is said to the person
//! filling the form, not on the next poll.

use crate::catalog::{ConnectorDefinition, ConnectorField, FieldKind, Provider};
use crate::transport::ConnectorTransport;
use crate::{connector, BlockingSettings, ConnectorSettings};
use ou_security::log_parsers::js::js_trim;
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::sync::Arc;
use url::Url;

/// What a provider that is none of the catalog's is refused with.
pub const UNKNOWN_PROVIDER: &str =
    "Provider must be one of the supported security event connectors.";

/// The catalog's entry of what a request calls its provider (`getDefinitionOrThrow`).
///
/// # Errors
///
/// When it names none of them.
pub fn definition_of(provider: Option<&Value>) -> Result<&'static ConnectorDefinition, String> {
    provider
        .and_then(Value::as_str)
        .and_then(Provider::parse)
        .map(Provider::definition)
        .ok_or_else(|| UNKNOWN_PROVIDER.to_owned())
}

/// A request's `config` or `secrets`: an object, or one written as text (`parseJsonObject`).
///
/// # Errors
///
/// When it is neither.
pub fn parse_json_object(
    value: Option<&Value>,
    field_name: &str,
) -> Result<Map<String, Value>, String> {
    let refused = || format!("{field_name} must be a JSON object.");
    match value {
        None | Some(Value::Null) => Ok(Map::new()),
        Some(Value::String(text)) if text.is_empty() => Ok(Map::new()),
        Some(Value::String(text)) => match serde_json::from_str(text) {
            Ok(Value::Object(object)) => Ok(object),
            _ => Err(refused()),
        },
        Some(Value::Object(object)) => Ok(object.clone()),
        Some(_) => Err(refused()),
    }
}

fn is_json_object_text(value: &Value) -> bool {
    value
        .as_str()
        .is_some_and(|text| matches!(serde_json::from_str(text), Ok(Value::Object(_))))
}

fn text_of(value: &Value) -> String {
    value
        .as_str()
        .map_or_else(|| value.to_string(), str::to_owned)
}

/// Whether `values` are the settings `fields` describe (`validateFields`): no key the product does
/// not have - a typo must not read as a setting that was never given - every one it needs, and
/// each of its kind.
///
/// # Errors
///
/// The first thing wrong, naming the setting as the form does.
pub fn validate_fields(
    title: &str,
    fields: &[ConnectorField],
    values: &Map<String, Value>,
    label: &str,
    require_required: bool,
) -> Result<(), String> {
    validate_fields_of(title, fields, &Map::new(), values, label, require_required)
}

/// [`validate_fields`] of a connection set up as `config`, by which it has some settings and not
/// others: one it does not have is not needed, and refused when it is given, because whoever gives
/// it takes it for used.
fn validate_fields_of(
    title: &str,
    fields: &[ConnectorField],
    config: &Map<String, Value>,
    values: &Map<String, Value>,
    label: &str,
    require_required: bool,
) -> Result<(), String> {
    let by_key: BTreeMap<&str, &ConnectorField> =
        fields.iter().map(|field| (field.key, field)).collect();
    for (key, value) in values {
        let Some(field) = by_key.get(key.as_str()) else {
            return Err(format!(
                "{label} contains an unknown setting \"{key}\" for {title}."
            ));
        };
        if value.is_object() || value.is_array() {
            return Err(if field.kind == FieldKind::Json {
                format!(
                    "{} must be sent as JSON text (a string), not as a parsed object.",
                    field.title
                )
            } else {
                format!("{label} setting \"{key}\" must be a string, number or boolean.")
            });
        }
    }
    for field in fields {
        let value = values.get(field.key).filter(|value| match value {
            Value::Null => false,
            Value::String(text) => !js_trim(text).is_empty(),
            _ => true,
        });
        if let Some(choice) = field.only_when.filter(|_| !field.is_asked(config)) {
            if value.is_some() {
                return Err(format!(
                    "{} is not used when {} is \"{}\": leave it out.",
                    field.title,
                    choice.key,
                    choice.chosen(config)
                ));
            }
            continue;
        }
        let Some(value) = value else {
            if field.required && require_required {
                return Err(format!("{} is required for {title}.", field.title));
            }
            continue;
        };
        validate_value(field, value)?;
    }
    Ok(())
}

fn validate_value(field: &ConnectorField, value: &Value) -> Result<(), String> {
    let title = field.title;
    match field.kind {
        FieldKind::Dropdown(options) if !options.contains(&text_of(value).as_str()) => {
            Err(format!("{title} must be one of: {}.", options.join(", ")))
        }
        FieldKind::Toggle if !value.is_boolean() => Err(format!("{title} must be true or false.")),
        FieldKind::Json if !is_json_object_text(value) => {
            Err(format!("{title} must be a JSON object."))
        }
        FieldKind::Url => {
            let url = Url::parse(js_trim(&text_of(value)))
                .map_err(|_| format!("{title} must be an absolute https URL."))?;
            if !matches!(url.scheme(), "http" | "https") {
                return Err(format!("{title} must be an http or https URL."));
            }
            if !url.username().is_empty() || url.password().is_some() {
                return Err(format!("{title} must not embed credentials in the URL."));
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

/// `stored` with what a form sent over it (`mergeSecrets`), for a connection set up as `config`.
/// Credentials are never read back, so a form cannot send the ones it did not change: a value
/// replaces the stored one, an empty one keeps it, and `null` takes it away - without which an
/// optional credential could never be cleared, and a revoked one would go on being used. A stored
/// one that a connection set up so does not have is not kept.
///
/// # Errors
///
/// When a `null` names a credential the product does not have and none is stored under: a typo in
/// what to clear must not read as done.
pub fn merge_secrets(
    definition: &ConnectorDefinition,
    config: &Map<String, Value>,
    stored: &Map<String, Value>,
    provided: &Map<String, Value>,
) -> Result<Map<String, Value>, String> {
    let fields = definition.secret_fields;
    let mut stored = stored.clone();
    for field in fields.iter().filter(|field| !field.is_asked(config)) {
        stored.remove(field.key);
    }
    merge_secret_values(definition.title, fields, &stored, provided)
}

/// [`merge_secrets`] for any form whose credentials `secret_fields` describe, such as a security
/// event destination's: the product is `title`.
///
/// # Errors
///
/// When a `null` names a credential the product does not have and none is stored under.
pub fn merge_secret_values(
    title: &str,
    secret_fields: &[ConnectorField],
    stored: &Map<String, Value>,
    provided: &Map<String, Value>,
) -> Result<Map<String, Value>, String> {
    let mut merged = stored.clone();
    for (key, value) in provided {
        match value {
            Value::Null => {
                let is_known = secret_fields.iter().any(|field| field.key == key);
                if !is_known && !stored.contains_key(key) {
                    return Err(format!(
                        "Credentials contains an unknown setting \"{key}\" for {title}."
                    ));
                }
                merged.remove(key);
            }
            Value::String(text) if text.is_empty() => {}
            value => {
                merged.insert(key.clone(), value.clone());
            }
        }
    }
    Ok(merged)
}

/// The settings a form holds, checked whole (`validateSettings`): the catalog's shape, the
/// product's own rules, and whether the server may call the address.
///
/// A product this server does not read yet is held to the catalog alone, so its connection can
/// still be saved: the poll that cannot read it says so.
///
/// # Errors
///
/// The first thing wrong, for the person filling the form.
pub async fn validate_settings(
    settings: ConnectorSettings,
    transport: &Arc<dyn ConnectorTransport>,
) -> Result<ConnectorSettings, String> {
    let definition = settings.provider.definition();
    validate_shape(&settings, true)?;
    connector(settings.provider, Arc::clone(transport))
        .validate_settings(&settings)
        .map_err(|error| error.message().to_owned())?;
    for field in definition.config_fields {
        let url = settings.config.get(field.key).and_then(Value::as_str);
        match url.map(js_trim).filter(|url| !url.is_empty()) {
            Some(url) if field.kind == FieldKind::Url => transport
                .assert_url_allowed(url)
                .await
                .map_err(|error| error.to_string())?,
            _ => {}
        }
    }
    Ok(settings)
}

/// The settings of a form that is still being filled in (`validateCredentials`): its credentials
/// whole, and no setting it has not got to yet asked for. A form reads a product's own choices -
/// an account, a zone - with the credentials before either is picked.
///
/// # Errors
///
/// The first thing wrong, for the person filling the form.
pub fn validate_credentials(settings: ConnectorSettings) -> Result<ConnectorSettings, String> {
    validate_shape(&settings, false)?;
    Ok(settings)
}

/// The catalog's shape: every setting one the connection has, of its kind, and the credentials
/// whole; the rest whole too when `is_whole`.
fn validate_shape(settings: &ConnectorSettings, is_whole: bool) -> Result<(), String> {
    let definition = settings.provider.definition();
    let config = &settings.config;
    for (label, fields, values, is_needed) in [
        ("Configuration", definition.config_fields, config, is_whole),
        (
            "Credentials",
            definition.secret_fields,
            &settings.secrets,
            true,
        ),
    ] {
        validate_fields_of(definition.title, fields, config, values, label, is_needed)?;
    }
    Ok(())
}

/// Whether blocking is on in a connection's `blockingSettings`, for the project whose blocklist it
/// enforces (`readCloudflareBlockingSettings`).
pub fn blocking_of(
    blocking_settings: Option<&Value>,
    project_id: &str,
) -> Option<BlockingSettings> {
    let settings = blocking_settings?.as_object()?;
    (settings.get("isEnabled") == Some(&Value::Bool(true))).then(|| BlockingSettings {
        project_id: project_id.to_owned(),
        zone_ids: settings
            .get("zoneIds")
            .and_then(Value::as_array)
            .map(|zones| {
                zones
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_lowercase)
                    .collect()
            })
            .unwrap_or_default(),
    })
}

/// Whether a poll interval is one a connection may have (`validatePollInterval`).
///
/// # Errors
///
/// When it is not a whole number of minutes from one to a day's.
pub fn validate_poll_interval(value: Option<&Value>) -> Result<(), String> {
    let is_allowed = match value {
        None => true,
        Some(Value::Number(number)) => number
            .as_f64()
            .is_some_and(|minutes| minutes.fract() == 0.0 && (1.0..=1440.0).contains(&minutes)),
        Some(_) => false,
    };
    if is_allowed {
        Ok(())
    } else {
        Err("Poll interval must be a whole number of minutes between 1 and 1440.".to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn blocking_of_and_validate_poll_interval_cover_edge_cases() {
        assert!(blocking_of(None, "proj-1").is_none());
        assert!(blocking_of(Some(&json!("not-an-object")), "proj-1").is_none());
        assert!(blocking_of(Some(&json!({ "isEnabled": false })), "proj-1").is_none());

        let enabled = blocking_of(
            Some(&json!({ "isEnabled": true, "zoneIds": ["Z1", "z2", 42] })),
            "proj-1",
        );
        assert_eq!(
            enabled,
            Some(BlockingSettings {
                project_id: "proj-1".to_owned(),
                zone_ids: vec!["z1".to_owned(), "z2".to_owned()],
            })
        );

        let no_zones = blocking_of(Some(&json!({ "isEnabled": true })), "proj-2");
        assert_eq!(
            no_zones,
            Some(BlockingSettings {
                project_id: "proj-2".to_owned(),
                zone_ids: Vec::new(),
            })
        );

        assert!(validate_poll_interval(None).is_ok());
        assert!(validate_poll_interval(Some(&json!(1))).is_ok());
        assert!(validate_poll_interval(Some(&json!(1440))).is_ok());
        assert!(validate_poll_interval(Some(&json!(0))).is_err());
        assert!(validate_poll_interval(Some(&json!(1441))).is_err());
        assert!(validate_poll_interval(Some(&json!(1.5))).is_err());
        assert!(validate_poll_interval(Some(&json!("5"))).is_err());
    }
}
