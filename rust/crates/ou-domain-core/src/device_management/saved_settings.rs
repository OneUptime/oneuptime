//! What is saved of a connection (Node's `validateDeviceManagementConfig` and
//! `DeviceManagementConnectionService`): its settings and its credentials, read just as its test
//! and its reads take them, so that one that can never work is refused when it is saved.

use super::connected_already::assert_same_tenant;
use super::device::Provider;
use super::settings::{
    read_esper_api_key, read_intune_client_id, read_intune_client_secret, read_soti_client_id,
    read_soti_client_secret, read_soti_password, read_soti_username, read_tenant,
    read_workspace_one_api_key, read_workspace_one_client_id, read_workspace_one_client_secret,
    read_workspace_one_password, read_workspace_one_username, DEFAULT_READ_INTERVAL, INTUNE_CLOUDS,
};
use crate::cloud_connections::connection_settings::{is_set, read_interval, refuse_unknown};
use crate::network_controller::meraki::substring_utf16;
use ou_model_hooks::saved_credentials::DEVICE_MANAGEMENT_CONNECTION;
use serde_json::{json, Map, Value};

const READ_INTERVAL: &str = "readIntervalInMinutes";
/// How a Workspace ONE connection signs in: with an OAuth client, or an administrator's account.
const SIGN_INS: [&str; 2] = ["oauth", "basic"];
/// The regions of Workspace ONE's token service.
const REGIONS: [&str; 4] = ["na", "emea", "apac", "uat"];
/// The longest name a connection is given.
const MAX_NAME_LENGTH: usize = 50;

/// How the text of a credential is read: as it is stored, or what to enter.
type Reader = fn(&str) -> Result<String, &'static str>;

/// The settings a connection takes (`CONFIG_KEYS`).
fn settings_of(provider: Provider) -> &'static [&'static str] {
    match provider {
        Provider::Esper => &["tenant", READ_INTERVAL],
        Provider::Intune => &["tenant", "clientId", "cloud", READ_INTERVAL],
        Provider::WorkspaceOne => &[
            "tenant",
            "authMethod",
            "region",
            "clientId",
            "username",
            READ_INTERVAL,
        ],
        Provider::Soti => &["tenant", "clientId", "username", READ_INTERVAL],
    }
}

/// The credentials a connection takes (`getDeviceManagementSecretRules`).
fn credentials_of(provider: Provider, config: &Value) -> &'static [(&'static str, Reader)] {
    match provider {
        Provider::Esper => &[("apiKey", read_esper_api_key)],
        Provider::Intune => &[("clientSecret", read_intune_client_secret)],
        Provider::WorkspaceOne if signs_in_with_an_account(provider, config) => &[
            ("password", read_workspace_one_password),
            ("apiKey", read_workspace_one_api_key),
        ],
        Provider::WorkspaceOne => &[("clientSecret", read_workspace_one_client_secret)],
        Provider::Soti => &[
            ("clientSecret", read_soti_client_secret),
            ("password", read_soti_password),
        ],
    }
}

/// Whether it is a Workspace ONE connection that signs in with an administrator's account.
fn signs_in_with_an_account(provider: Provider, config: &Value) -> bool {
    provider == Provider::WorkspaceOne && config["authMethod"] == SIGN_INS[1]
}

/// A connection of the service, as a sentence names it.
fn connection_of(provider: Provider) -> &'static str {
    match provider {
        Provider::Esper => "an Esper connection",
        Provider::Intune => "an Intune connection",
        Provider::WorkspaceOne => "a Workspace ONE connection",
        Provider::Soti => "a SOTI connection",
    }
}

/// A setting that is one of `choices`, the first where it is not set.
fn one_of(title: &str, choices: &[&str], given: Option<&Value>) -> Result<String, String> {
    let chosen = match given.filter(is_set) {
        None => choices.first(),
        Some(given) => choices.iter().find(|choice| given == **choice),
    };
    chosen
        .map(|choice| choice.to_string())
        .ok_or_else(|| format!("{title} must be one of {}.", choices.join(", ")))
}

/// Settings as they are stored; what the service does not take is left out.
fn read_config(provider: Provider, given: &Map<String, Value>) -> Result<Value, String> {
    let text = |key: &str| given.get(key).and_then(Value::as_str).unwrap_or("");
    let interval = read_interval(given.get(READ_INTERVAL), DEFAULT_READ_INTERVAL)
        .map_err(|offered| format!("Read every takes a number of minutes: one of {offered}."))?;
    let mut config = json!({
        "tenant": read_tenant(provider, text("tenant"))?,
        READ_INTERVAL: interval,
    });
    match provider {
        Provider::Esper => {}
        Provider::Intune => {
            config["clientId"] = json!(read_intune_client_id(text("clientId"))?);
            config["cloud"] = json!(one_of("Cloud", &INTUNE_CLOUDS, given.get("cloud"))?);
        }
        Provider::WorkspaceOne => {
            let sign_in = one_of("Sign in with", &SIGN_INS, given.get("authMethod"))?;
            config["authMethod"] = json!(sign_in);
            if signs_in_with_an_account(provider, &config) {
                config["username"] = json!(read_workspace_one_username(text("username"))?);
            } else {
                config["region"] = json!(one_of("Region", &REGIONS, given.get("region"))?);
                config["clientId"] = json!(read_workspace_one_client_id(text("clientId"))?);
            }
        }
        Provider::Soti => {
            config["clientId"] = json!(read_soti_client_id(text("clientId"))?);
            config["username"] = json!(read_soti_username(text("username"))?);
        }
    }
    Ok(config)
}

/// The settings of a new connection as they are stored, or what is wrong with them.
pub(crate) fn new_config(provider: Provider, given: &Map<String, Value>) -> Result<Value, String> {
    let connection = connection_of(provider);
    refuse_unknown("Settings", given, settings_of(provider), connection)?;
    read_config(provider, given)
}

/// The settings of a saved connection, with those `given` in place of the `stored` ones.
pub(crate) fn changed_config(
    provider: Provider,
    stored: &Map<String, Value>,
    given: &Map<String, Value>,
) -> Result<Value, String> {
    let connection = connection_of(provider);
    refuse_unknown("Settings", given, settings_of(provider), connection)?;
    let mut merged = stored.clone();
    merged.extend(given.clone());
    let changed = read_config(provider, &merged)?;
    assert_same_tenant(provider, &Value::Object(stored.clone()), &changed)?;
    Ok(changed)
}

/// The credentials of a connection with the settings `config` as they are stored: each one
/// `given`, else the one `kept` (`readSecrets`).
pub(crate) fn credentials(
    provider: Provider,
    config: &Value,
    given: &Map<String, Value>,
    kept: &Map<String, Value>,
) -> Result<Map<String, Value>, String> {
    let taken = credentials_of(provider, config);
    let names: Vec<&str> = taken.iter().map(|(name, _)| *name).collect();
    let mut connection = connection_of(provider).to_string();
    if signs_in_with_an_account(provider, config) {
        connection.push_str(" that signs in with an administrator's account");
    } else if provider == Provider::WorkspaceOne {
        connection.push_str(" that signs in with an OAuth client");
    }
    refuse_unknown("Credentials", given, &names, &connection)?;
    let mut credentials = Map::new();
    for (name, read) in taken {
        let value = given.get(*name).filter(is_set).or_else(|| kept.get(*name));
        let text = value.and_then(Value::as_str).unwrap_or("");
        credentials.insert(name.to_string(), json!(read(text)?));
    }
    Ok(credentials)
}

/// What is stored of a saved connection once it is changed, its settings and its credentials:
/// those `given` over the `stored` ones. This is what a test of the change reads with, too.
pub(crate) fn changed_connection(
    provider: Provider,
    (stored_config, stored_secrets): (&Map<String, Value>, &Map<String, Value>),
    (given_config, given_secrets): (&Map<String, Value>, &Map<String, Value>),
) -> Result<(Value, Map<String, Value>), String> {
    let config = changed_config(provider, stored_config, given_config)?;
    let none = Map::new();
    let kept = match signs_in_as_before(provider, stored_config, &config) {
        true => stored_secrets,
        false => &none,
    };
    let secrets = credentials(provider, &config, given_secrets, kept)?;
    check_sign_in(stored_config, &config, (&secrets, given_secrets))?;
    Ok((config, secrets))
}

/// Whether a connection with `changed` settings signs in the way it did. One that does not takes
/// the new way's credentials: the old ones are not kept.
pub(crate) fn signs_in_as_before(
    provider: Provider,
    stored_config: &Map<String, Value>,
    changed: &Value,
) -> bool {
    let stored_config = Value::Object(stored_config.clone());
    signs_in_with_an_account(provider, &stored_config)
        == signs_in_with_an_account(provider, changed)
}

/// Refuses settings that are `changed` to sign in somewhere else, with credentials that are not
/// among those `given` with the change.
pub(crate) fn check_sign_in(
    stored_config: &Map<String, Value>,
    changed: &Value,
    (secrets, given): (&Map<String, Value>, &Map<String, Value>),
) -> Result<(), String> {
    let Some(changed) = changed.as_object() else {
        return Ok(());
    };
    DEVICE_MANAGEMENT_CONNECTION.check_documents(
        (stored_config, changed),
        (secrets, given),
        |key| (key == "clientSecret").then_some("Client secret"),
    )
}

/// What a connection saved without a name is called (`getDefaultName`).
pub(crate) fn default_name(provider: Provider, config: &Value) -> String {
    let tenant = config["tenant"].as_str().unwrap_or("");
    let name = format!("{} {tenant}", provider.short_title());
    substring_utf16(name.trim(), MAX_NAME_LENGTH).to_string()
}
