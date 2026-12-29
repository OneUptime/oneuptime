//! What the form asks for each SIEM security events are sent to, and which of it is a credential
//! (Node's `SecurityEventDestinationCatalog`), and a destination's settings checked as a save
//! checks them (`SecurityEventDestinationService.validateSettings`): the catalog's shape, then the
//! SIEM's own rules.

use super::siems::{validate_siem_rules, DestinationSettings, Siem, UNKNOWN_PROVIDER_MESSAGE};
use ou_model_hooks::saved_credentials::{title_of, SECURITY_EVENT_DESTINATION};
use ou_security_connectors::catalog::{ConnectorField, FieldKind, GOOGLE_SECOPS_REGIONS};
use ou_security_connectors::settings::{merge_secret_values, validate_fields};
use serde_json::{Map, Value};

/// A SIEM's entry (`SecurityEventDestinationDefinition`): what to call it, and what its form asks
/// for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DestinationDefinition {
    /// The SIEM.
    pub siem: Siem,
    /// What to call it.
    pub title: &'static str,
    /// Where it is and what is sent.
    pub config_fields: &'static [ConnectorField],
    /// How OneUptime signs in to it: written, never read back.
    pub secret_fields: &'static [ConnectorField],
}

const fn field(
    key: &'static str,
    title: &'static str,
    kind: FieldKind,
    required: bool,
) -> ConnectorField {
    if required {
        ConnectorField::required(key, title, kind)
    } else {
        ConnectorField::optional(key, title, kind)
    }
}

const GOOGLE_SECOPS_CONFIG: &[ConnectorField] = &[
    field(
        "region",
        "Region",
        FieldKind::Dropdown(GOOGLE_SECOPS_REGIONS),
        true,
    ),
    field(
        "instanceResourceName",
        "Instance resource name",
        FieldKind::Text,
        true,
    ),
];
const GOOGLE_SECOPS_SECRETS: &[ConnectorField] = &[field(
    "serviceAccountJson",
    "Service account JSON",
    FieldKind::Json,
    true,
)];

const SPLUNK_CONFIG: &[ConnectorField] = &[
    field("hecUrl", "HEC URL", FieldKind::Url, true),
    field("index", "Index", FieldKind::Text, false),
    field("sourceType", "Source type", FieldKind::Text, false),
];
const SPLUNK_SECRETS: &[ConnectorField] =
    &[field("hecToken", "HEC token", FieldKind::Password, true)];

/// The Azure clouds a Sentinel workspace is in: anything but `usgov` is read as the public one.
const AZURE_CLOUDS: &[&str] = &["public", "usgov"];

const MICROSOFT_SENTINEL_CONFIG: &[ConnectorField] = &[
    field("tenantId", "Directory (tenant) ID", FieldKind::Text, true),
    field("clientId", "Application (client) ID", FieldKind::Text, true),
    field(
        "logsIngestionEndpoint",
        "Logs ingestion endpoint",
        FieldKind::Url,
        true,
    ),
    field(
        "dcrImmutableId",
        "Data collection rule immutable ID",
        FieldKind::Text,
        true,
    ),
    field("streamName", "Stream", FieldKind::Text, false),
    field("cloud", "Cloud", FieldKind::Dropdown(AZURE_CLOUDS), false),
];
const MICROSOFT_SENTINEL_SECRETS: &[ConnectorField] = &[field(
    "clientSecret",
    "Client secret",
    FieldKind::Password,
    true,
)];

const ELASTIC_SECURITY_CONFIG: &[ConnectorField] = &[
    field(
        "elasticsearchUrl",
        "Elasticsearch URL",
        FieldKind::Url,
        true,
    ),
    field("dataStream", "Data stream", FieldKind::Text, false),
];
const ELASTIC_SECURITY_SECRETS: &[ConnectorField] =
    &[field("apiKey", "API key", FieldKind::Password, true)];

/// The SIEM's entry (`getSecurityEventDestinationDefinition`).
pub fn definition_of(siem: Siem) -> DestinationDefinition {
    let (config_fields, secret_fields) = match siem {
        Siem::GoogleSecOps => (GOOGLE_SECOPS_CONFIG, GOOGLE_SECOPS_SECRETS),
        Siem::Splunk => (SPLUNK_CONFIG, SPLUNK_SECRETS),
        Siem::MicrosoftSentinel => (MICROSOFT_SENTINEL_CONFIG, MICROSOFT_SENTINEL_SECRETS),
        Siem::ElasticSecurity => (ELASTIC_SECURITY_CONFIG, ELASTIC_SECURITY_SECRETS),
    };
    DestinationDefinition {
        siem,
        title: siem.title(),
        config_fields,
        secret_fields,
    }
}

/// The entry of the SIEM a request names (`getDefinitionOrThrow`).
///
/// # Errors
///
/// When it names none of them.
pub fn destination_definition(provider: Option<&Value>) -> Result<DestinationDefinition, String> {
    provider
        .and_then(Value::as_str)
        .and_then(Siem::parse)
        .map(definition_of)
        .ok_or_else(|| UNKNOWN_PROVIDER_MESSAGE.to_string())
}

/// A destination's settings checked (`validateSettings`): its configuration whole, its credentials
/// whole when `require_required_secrets` (a form may leave a stored one as it is), and then, with
/// every credential there, the SIEM's own rules.
///
/// # Errors
///
/// The first thing wrong, in the words the form shows.
pub fn validate_destination_settings(
    provider: Option<&Value>,
    config: Map<String, Value>,
    secrets: Map<String, Value>,
    require_required_secrets: bool,
) -> Result<DestinationSettings, String> {
    validate_settings_of(
        &destination_definition(provider)?,
        config,
        secrets,
        require_required_secrets,
    )
}

/// [`validate_destination_settings`] for the SIEM `definition` is of.
///
/// # Errors
///
/// The first thing wrong, in the words the form shows.
pub fn validate_settings_of(
    definition: &DestinationDefinition,
    config: Map<String, Value>,
    secrets: Map<String, Value>,
    require_required_secrets: bool,
) -> Result<DestinationSettings, String> {
    validate_fields(
        definition.title,
        definition.config_fields,
        &config,
        "Configuration",
        true,
    )?;
    validate_fields(
        definition.title,
        definition.secret_fields,
        &secrets,
        "Credentials",
        require_required_secrets,
    )?;
    let settings = DestinationSettings {
        siem: definition.siem,
        config,
        secrets,
    };
    if require_required_secrets {
        validate_siem_rules(&settings)?;
    }
    Ok(settings)
}

/// A destination's stored credentials with what a form sent over them (`mergeSecrets`): a value
/// replaces the stored one, an empty one keeps it, `null` takes it away.
///
/// # Errors
///
/// When a `null` names a credential the SIEM does not have and none is stored under.
fn merge_destination_secrets(
    definition: &DestinationDefinition,
    stored: &Map<String, Value>,
    provided: &Map<String, Value>,
) -> Result<Map<String, Value>, String> {
    merge_secret_values(definition.title, definition.secret_fields, stored, provided)
}

/// What is stored of a saved destination once it is changed, which is also what a test of the
/// change sends with: `config` is all of its settings, and the `given` credentials go over the
/// stored ones.
///
/// # Errors
///
/// The first thing wrong, in the words the form shows.
pub fn changed_settings(
    definition: &DestinationDefinition,
    (stored_config, stored_secrets): (&Map<String, Value>, &Map<String, Value>),
    (config, given): (Map<String, Value>, &Map<String, Value>),
) -> Result<DestinationSettings, String> {
    let secrets = merge_destination_secrets(definition, stored_secrets, given)?;
    let changed = validate_settings_of(definition, config, secrets, true)?;
    SECURITY_EVENT_DESTINATION.check_documents(
        (stored_config, &changed.config),
        (&changed.secrets, given),
        |key| title_of(definition.secret_fields, key),
    )?;
    Ok(changed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn object(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap_or_default()
    }

    #[test]
    fn a_provider_names_one_of_the_siems() {
        for (provider, title) in [
            ("google-secops", "Google SecOps"),
            ("splunk", "Splunk"),
            ("microsoft-sentinel", "Microsoft Sentinel"),
            ("elastic-security", "Elastic Security"),
        ] {
            assert_eq!(
                destination_definition(Some(&json!(provider))).map(|d| d.title),
                Ok(title)
            );
        }
        for provider in [json!("Splunk"), json!(""), json!(3), Value::Null] {
            assert_eq!(
                destination_definition(Some(&provider)),
                Err(UNKNOWN_PROVIDER_MESSAGE.to_string())
            );
        }
        assert_eq!(
            destination_definition(None),
            Err(UNKNOWN_PROVIDER_MESSAGE.to_string())
        );
    }

    #[test]
    fn settings_are_held_to_the_catalog_then_to_the_siem() {
        let splunk = Some(json!("splunk"));
        let config = object(json!({ "hecUrl": "https://splunk.example.com:8088" }));
        let secrets = object(json!({ "hecToken": "token" }));
        assert!(validate_destination_settings(
            splunk.as_ref(),
            config.clone(),
            secrets.clone(),
            true
        )
        .is_ok());
        // A typo is no setting that was never given.
        assert_eq!(
            validate_destination_settings(
                splunk.as_ref(),
                object(json!({ "hecUrl": "https://splunk.example.com:8088", "indx": "main" })),
                secrets.clone(),
                true
            ),
            Err("Configuration contains an unknown setting \"indx\" for Splunk.".to_string())
        );
        assert_eq!(
            validate_destination_settings(splunk.as_ref(), Map::new(), secrets.clone(), true),
            Err("HEC URL is required for Splunk.".to_string())
        );
        assert_eq!(
            validate_destination_settings(splunk.as_ref(), config.clone(), Map::new(), true),
            Err("HEC token is required for Splunk.".to_string())
        );
        // The SIEM's own rules: its token travels with every request.
        assert_eq!(
            validate_destination_settings(
                splunk.as_ref(),
                object(json!({ "hecUrl": "http://splunk.example.com:8088" })),
                secrets,
                true
            ),
            Err(
                "HEC URL must start with https://: the HEC token travels with every request."
                    .to_string()
            )
        );
        // A form that leaves a stored credential as it is is not asked for it.
        assert!(validate_destination_settings(splunk.as_ref(), config, Map::new(), false).is_ok());
        assert_eq!(
            validate_destination_settings(
                Some(&json!("microsoft-sentinel")),
                object(json!({
                    "tenantId": "contoso.onmicrosoft.com",
                    "clientId": "00000000-0000-0000-0000-000000000000",
                    "logsIngestionEndpoint": "https://dce.eastus-1.ingest.monitor.azure.com",
                    "dcrImmutableId": "dcr-00000000000000000000000000000000",
                    "cloud": "mars",
                })),
                object(json!({ "clientSecret": "s" })),
                true
            ),
            Err("Cloud must be one of: public, usgov.".to_string())
        );
    }

    #[test]
    fn a_form_s_credentials_go_over_the_stored_ones_by_a_save_s_rule() {
        let definition = definition_of(Siem::ElasticSecurity);
        let stored = object(json!({ "apiKey": "stored" }));
        assert_eq!(
            merge_destination_secrets(&definition, &stored, &object(json!({ "apiKey": "" }))),
            Ok(stored.clone())
        );
        assert_eq!(
            merge_destination_secrets(&definition, &stored, &object(json!({ "apiKey": "new" }))),
            Ok(object(json!({ "apiKey": "new" })))
        );
        assert_eq!(
            merge_destination_secrets(&definition, &stored, &object(json!({ "apiKey": null }))),
            Ok(Map::new())
        );
        assert_eq!(
            merge_destination_secrets(&definition, &stored, &object(json!({ "apKey": null }))),
            Err(
                "Credentials contains an unknown setting \"apKey\" for Elastic Security."
                    .to_string()
            )
        );
    }
}
