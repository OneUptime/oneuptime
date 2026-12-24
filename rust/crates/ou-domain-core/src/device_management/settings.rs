//! A connection's settings (Node's `DeviceManagementConnectionSettings` and
//! `getDeviceManagementSettings`): the tenant or server it reads, and what it signs in with,
//! each checked before anything is sent anywhere.

use super::device::Provider;
use crate::live_clients::decrypt_secrets_text;
use crate::network_controller::meraki::encode;
use ou_config::EnvSource;
use serde_json::{Map, Value};
use std::net::Ipv4Addr;

/// The read intervals offered (`DEVICE_MANAGEMENT_READ_INTERVALS_IN_MINUTES`).
const READ_INTERVALS: [i64; 5] = [5, 10, 15, 30, 60];
/// The one a connection without any has.
pub const DEFAULT_READ_INTERVAL: i64 = 15;

/// The clouds an Intune tenant can be in, the worldwide one first: a connection that names none
/// of them reads that one.
pub(super) const INTUNE_CLOUDS: [&str; 4] = ["public", "gcc", "usgov", "dod"];

const ESPER_TENANT_HELP: &str = "Enter your Esper tenant: the name before .esper.cloud in your Esper console's address, like acme for acme.esper.cloud.";
const INTUNE_TENANT_HELP: &str = "Enter your tenant ID: the Directory (tenant) ID on the app registration's Overview in the Microsoft Entra admin center, or a domain of the tenant like contoso.onmicrosoft.com.";
const WORKSPACE_ONE_SERVER_HELP: &str = "Enter your Workspace ONE REST API URL, like https://as1234.awmdm.com. Find it under Groups & Settings > All Settings > System > Advanced > API > REST API.";
const SOTI_SERVER_HELP: &str = "Enter your MobiControl server's address, like https://acme.mobicontrolcloud.com: the address of its web console, without /MobiControl.";

/// `readDeviceManagementReadInterval`.
pub fn read_interval(config: Option<&Value>) -> i64 {
    config
        .and_then(|config| config.get("readIntervalInMinutes"))
        .and_then(|minutes| {
            minutes
                .as_f64()
                .or_else(|| minutes.as_str()?.trim().parse().ok())
        })
        .and_then(|minutes| {
            READ_INTERVALS
                .into_iter()
                .find(|interval| *interval as f64 == minutes)
        })
        .unwrap_or(DEFAULT_READ_INTERVAL)
}

/// Where a service's API is, and who signs in to it.
#[derive(Clone, PartialEq, Eq)]
pub enum Credentials {
    /// Esper: a tenant's API key.
    Esper {
        /// The key.
        api_key: String,
    },
    /// Intune: an app registration.
    Intune {
        /// Its Application (client) ID.
        client_id: String,
        /// Its client secret.
        client_secret: String,
        /// Microsoft's login and Graph hosts for the tenant's cloud.
        hosts: IntuneHosts,
    },
    /// Workspace ONE: an OAuth client.
    WorkspaceOneOAuth {
        /// Its Client ID.
        client_id: String,
        /// Its Client Secret.
        client_secret: String,
        /// The region of the tenant's token service.
        region: &'static str,
    },
    /// Workspace ONE: an administrator and the REST API key.
    WorkspaceOneBasic {
        /// The administrator.
        username: String,
        /// Their password.
        password: String,
        /// The REST API key.
        api_key: String,
    },
    /// SOTI: an API client and the user it signs in as.
    Soti {
        /// Its Client ID.
        client_id: String,
        /// Its Client Secret.
        client_secret: String,
        /// The user.
        username: String,
        /// Their password.
        password: String,
    },
}

/// None of it is printed.
impl std::fmt::Debug for Credentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Esper { .. } => "Credentials::Esper",
            Self::Intune { .. } => "Credentials::Intune",
            Self::WorkspaceOneOAuth { .. } => "Credentials::WorkspaceOneOAuth",
            Self::WorkspaceOneBasic { .. } => "Credentials::WorkspaceOneBasic",
            Self::Soti { .. } => "Credentials::Soti",
        })
    }
}

/// Where a cloud's login and Graph are (`IntuneCloudHosts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IntuneHosts {
    /// Where tokens are asked.
    pub login: &'static str,
    /// Microsoft Graph.
    pub graph: &'static str,
}

/// A connection's settings (`DeviceManagementSettings`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    /// The service.
    pub provider: Provider,
    /// The Esper or Intune tenant, or the server's host, with its port when it is not 443.
    pub tenant: String,
    /// What it signs in with.
    pub credentials: Credentials,
}

impl Settings {
    /// Every secret of it: none of them is in a message.
    pub fn secrets(&self) -> Vec<String> {
        let secrets = match &self.credentials {
            Credentials::Esper { api_key } => vec![api_key],
            Credentials::Intune { client_secret, .. }
            | Credentials::WorkspaceOneOAuth { client_secret, .. } => vec![client_secret],
            Credentials::WorkspaceOneBasic {
                password, api_key, ..
            } => vec![password, api_key],
            Credentials::Soti {
                client_secret,
                password,
                ..
            } => vec![client_secret, password],
        };
        secrets
            .into_iter()
            .filter(|secret| !secret.is_empty())
            .cloned()
            .collect()
    }

    /// The service's API (`getEsperApiBaseUrl` and the others).
    pub fn api_base_url(&self) -> String {
        let tenant = &self.tenant;
        match &self.credentials {
            Credentials::Esper { .. } => format!("https://{tenant}-api.esper.cloud/api"),
            Credentials::Intune { hosts, .. } => hosts.graph.to_string(),
            Credentials::WorkspaceOneOAuth { .. } | Credentials::WorkspaceOneBasic { .. } => {
                format!("https://{tenant}/api")
            }
            Credentials::Soti { .. } => format!("https://{tenant}/MobiControl/api"),
        }
    }

    /// Where a token is asked for, when one is.
    pub fn token_url(&self) -> Option<String> {
        match &self.credentials {
            Credentials::Intune { hosts, .. } => Some(format!(
                "{}/{}/oauth2/v2.0/token",
                hosts.login,
                encode(&self.tenant)
            )),
            Credentials::WorkspaceOneOAuth { region, .. } => Some(format!(
                "https://{region}.uemauth.workspaceone.com/connect/token"
            )),
            Credentials::Soti { .. } => Some(format!("{}/token", self.api_base_url())),
            Credentials::Esper { .. } | Credentials::WorkspaceOneBasic { .. } => None,
        }
    }
}

/// `isDnsLabel`.
fn is_dns_label(text: &str) -> bool {
    (1..=63).contains(&text.len())
        && !text.starts_with('-')
        && !text.ends_with('-')
        && text
            .bytes()
            .all(|byte| byte.is_ascii_digit() || byte.is_ascii_lowercase() || byte == b'-')
}

/// What is before the first of `separators`, without the scheme.
fn host_part<'a>(text: &'a str, separators: &[char]) -> &'a str {
    let rest = text.split_once("://").map_or(text, |(_, rest)| rest);
    rest.split(separators).next().unwrap_or("")
}

/// The tenant or server a connection of `provider` reads, as it is stored: it must have one.
pub(super) fn read_tenant(provider: Provider, value: &str) -> Result<String, &'static str> {
    let (tenant, help) = match provider {
        Provider::Esper => (read_esper_tenant(value), ESPER_TENANT_HELP),
        Provider::Intune => (read_intune_tenant(value), INTUNE_TENANT_HELP),
        Provider::WorkspaceOne => (read_workspace_one_server(value), WORKSPACE_ONE_SERVER_HELP),
        Provider::Soti => (
            read_server_address(value, SOTI_SERVER_HELP),
            SOTI_SERVER_HELP,
        ),
    };
    match tenant {
        Ok(tenant) if tenant.is_empty() => Err(help),
        read => read,
    }
}

/// `readEsperTenant`: `acme`, `acme.esper.cloud` or the console's address.
pub fn read_esper_tenant(value: &str) -> Result<String, &'static str> {
    let text = value.trim().to_lowercase();
    if text.is_empty() {
        return Ok(String::new());
    }
    let host = host_part(&text, &['/', '?', '#']);
    if host.contains(['@', ':']) {
        return Err(ESPER_TENANT_HELP);
    }
    let host = host.strip_suffix('.').unwrap_or(host);
    let tenant = if host.contains('.') {
        let tenant = host.strip_suffix(".esper.cloud").ok_or(ESPER_TENANT_HELP)?;
        tenant.strip_suffix("-api").unwrap_or(tenant)
    } else {
        host
    };
    if is_dns_label(tenant) {
        Ok(tenant.to_string())
    } else {
        Err(ESPER_TENANT_HELP)
    }
}

/// `isGuid`, lower case.
fn is_guid(text: &str) -> bool {
    let groups: Vec<&str> = text.split('-').collect();
    groups.len() == 5
        && groups.iter().zip([8, 4, 4, 4, 12]).all(|(group, length)| {
            group.len() == length
                && group
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        })
}

/// `readIntuneTenant`: the tenant's id or one of its domains.
pub fn read_intune_tenant(value: &str) -> Result<String, &'static str> {
    let text = value.trim().to_lowercase();
    if text.is_empty() {
        return Ok(String::new());
    }
    let text = text
        .strip_prefix('{')
        .and_then(|text| text.strip_suffix('}'))
        .unwrap_or(&text);
    let text = text.strip_suffix('.').unwrap_or(text);
    let labels: Vec<&str> = text.split('.').collect();
    let is_domain =
        text.len() <= 253 && labels.len() >= 2 && labels.iter().all(|label| is_dns_label(label));
    if is_guid(text) || is_domain {
        Ok(text.to_string())
    } else {
        Err(INTUNE_TENANT_HELP)
    }
}

/// `readIntuneClientId`: the application (client) ID, a GUID.
pub(super) fn read_intune_client_id(value: &str) -> Result<String, &'static str> {
    let client_id = value.trim().to_lowercase();
    if is_guid(&client_id) {
        Ok(client_id)
    } else {
        Err("Enter the Application (client) ID: a GUID on the app registration's Overview in the Microsoft Entra admin center.")
    }
}

/// `describeTenant`: a tenant outside Microsoft's worldwide cloud says which one it is in.
pub fn intune_tenant_title(tenant: &str, cloud: &str) -> String {
    match cloud {
        "gcc" => format!("{tenant} (Microsoft 365 GCC)"),
        "usgov" => format!("{tenant} (Microsoft 365 GCC High)"),
        "dod" => format!("{tenant} (Microsoft 365 DoD)"),
        _ => tenant.to_string(),
    }
}

/// `getIntuneCloudHosts`: an unknown cloud is the worldwide one.
fn intune_hosts(cloud: &str) -> IntuneHosts {
    let (login, graph) = match cloud {
        "usgov" => (
            "https://login.microsoftonline.us",
            "https://graph.microsoft.us",
        ),
        "dod" => (
            "https://login.microsoftonline.us",
            "https://dod-graph.microsoft.us",
        ),
        _ => (
            "https://login.microsoftonline.com",
            "https://graph.microsoft.com",
        ),
    };
    IntuneHosts { login, graph }
}

/// `isNumericLabel`: a last label that makes a browser read the host as an IPv4 address.
fn is_numeric_label(label: &str) -> bool {
    match label.strip_prefix("0x") {
        Some(digits) => digits.bytes().all(|byte| byte.is_ascii_hexdigit()),
        None => !label.is_empty() && label.bytes().all(|byte| byte.is_ascii_digit()),
    }
}

/// `isServerHost`: a host name, or an IPv4 address written as one.
fn is_server_host(host: &str) -> bool {
    if host.is_empty() || host.len() > 253 {
        return false;
    }
    let mut labels = host.split('.');
    if is_numeric_label(host.rsplit('.').next().unwrap_or("")) {
        return host.parse::<Ipv4Addr>().is_ok();
    }
    labels.all(is_dns_label)
}

/// `readServerAddress`: a server's host and port, however its address was pasted. It is only
/// ever reached over https.
fn read_server_address(value: &str, help: &'static str) -> Result<String, &'static str> {
    let text = value.trim();
    if text.is_empty() {
        return Ok(String::new());
    }
    if let Some((scheme, _)) = text.split_once("://") {
        if !scheme.eq_ignore_ascii_case("https") {
            return Err("OneUptime connects to the server over HTTPS only. Enter its address starting with https://.");
        }
    }
    let address = host_part(text, &['/', '?', '#', '\\']).to_lowercase();
    if address.contains('@') {
        return Err(help);
    }
    let (host, port) = match address.rsplit_once(':') {
        None => (address.as_str(), None),
        Some((host, port)) => {
            let is_number = !port.is_empty()
                && port.len() <= 5
                && port.bytes().all(|byte| byte.is_ascii_digit());
            match port.parse::<u16>() {
                Ok(port) if is_number && port > 0 => (host, Some(port).filter(|port| *port != 443)),
                _ => return Err(help),
            }
        }
    };
    let host = host.strip_suffix('.').unwrap_or(host);
    if !is_server_host(host) {
        return Err(help);
    }
    Ok(match port {
        Some(port) => format!("{host}:{port}"),
        None => host.to_string(),
    })
}

/// `readWorkspaceOneServer`: the REST API's host; the console's of the hosted service
/// (`cn1234`) is the API's (`as1234`).
pub fn read_workspace_one_server(value: &str) -> Result<String, &'static str> {
    let address = read_server_address(value, WORKSPACE_ONE_SERVER_HELP)?;
    let (host, port) = match address.split_once(':') {
        Some((host, port)) => (host, format!(":{port}")),
        None => (address.as_str(), String::new()),
    };
    let api_host = host
        .strip_prefix("cn")
        .and_then(|rest| rest.strip_suffix(".awmdm.com"))
        .filter(|number| !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit()))
        .map_or_else(
            || host.to_string(),
            |number| format!("as{number}.awmdm.com"),
        );
    Ok(format!("{api_host}{port}"))
}

/// `readGeneratedCredential`: visible ASCII of a length credentials have.
fn generated(value: &str, help: &'static str, min: usize) -> Result<String, &'static str> {
    let text = value.trim();
    let is_credential =
        (min..=512).contains(&text.len()) && text.bytes().all(|byte| (0x21..=0x7e).contains(&byte));
    if is_credential {
        Ok(text.to_string())
    } else {
        Err(help)
    }
}

/// `readWorkspaceOneClientId`.
pub(super) fn read_workspace_one_client_id(value: &str) -> Result<String, &'static str> {
    generated(
        value,
        "Enter the OAuth client's Client ID. Workspace ONE shows it under Groups & Settings > Configurations > OAuth Client Management.",
        4,
    )
}

/// `readWorkspaceOneClientSecret`.
pub(super) fn read_workspace_one_client_secret(value: &str) -> Result<String, &'static str> {
    generated(
        value,
        "Enter the OAuth client's Client Secret. Workspace ONE shows it once, when the OAuth client is made: if it is lost, regenerate it on the client.",
        10,
    )
}

/// `readWorkspaceOneApiKey`.
pub(super) fn read_workspace_one_api_key(value: &str) -> Result<String, &'static str> {
    generated(
        value,
        "Enter the REST API key. Find it under Groups & Settings > All Settings > System > Advanced > API > REST API.",
        10,
    )
}

/// `readSotiClientId`.
pub(super) fn read_soti_client_id(value: &str) -> Result<String, &'static str> {
    generated(
        value,
        "Enter the API client's Client ID. Make one in the MobiControl web console under Global Settings > Services > API Client.",
        4,
    )
}

/// `readSotiClientSecret`.
pub(super) fn read_soti_client_secret(value: &str) -> Result<String, &'static str> {
    generated(
        value,
        "Enter the API client's Client Secret. MobiControl shows it once, when the API client is made.",
        10,
    )
}

/// `readEsperApiKey`.
pub(super) fn read_esper_api_key(value: &str) -> Result<String, &'static str> {
    let key = value.trim();
    if key.is_empty() {
        return Err(
            "Enter the Esper API key. Make one in the Esper console under API Key Management.",
        );
    }
    let is_bearer = key
        .get(..7)
        .is_some_and(|start| start.eq_ignore_ascii_case("bearer "));
    let key = if is_bearer { &key[7..] } else { key };
    generated(
        key,
        "This is not an Esper API key: a key is letters and digits, with no spaces. Copy it again from the Esper console.",
        10,
    )
}

/// `readIntuneClientSecret`.
pub(super) fn read_intune_client_secret(value: &str) -> Result<String, &'static str> {
    let secret = value.trim();
    if secret.is_empty() {
        return Err("Enter the client secret's value. Make one under Certificates & secrets on the app registration.");
    }
    if is_guid(&secret.to_lowercase()) {
        return Err("This is the client secret's ID. Copy its Value instead: Microsoft shows it once, when the secret is made.");
    }
    generated(
        secret,
        "This is not a client secret: a secret's value is letters, digits and symbols, with no spaces. Copy it again from Certificates & secrets.",
        10,
    )
}

fn has_control_character(text: &str) -> bool {
    text.chars()
        .any(|ch| (ch as u32) < 0x20 || ch as u32 == 0x7f)
}

/// `readDeviceManagementUsername`.
fn read_username(value: &str, help: &'static str) -> Result<String, &'static str> {
    let text = value.trim();
    if text.is_empty() || text.encode_utf16().count() > 256 || has_control_character(text) {
        return Err(help);
    }
    Ok(text.to_string())
}

/// `readDeviceManagementPassword`: as it was typed, spaces and all.
fn read_password(value: &str, help: &'static str) -> Result<String, &'static str> {
    let is_password = !value.trim().is_empty()
        && value.encode_utf16().count() <= 512
        && !has_control_character(value);
    if is_password {
        Ok(value.to_string())
    } else {
        Err(help)
    }
}

/// `readWorkspaceOneUsername`.
pub(super) fn read_workspace_one_username(value: &str) -> Result<String, &'static str> {
    read_username(
        value,
        "Enter the username of the administrator OneUptime signs in as.",
    )
}

/// `readWorkspaceOnePassword`.
pub(super) fn read_workspace_one_password(value: &str) -> Result<String, &'static str> {
    read_password(
        value,
        "Enter the password of the administrator OneUptime signs in as.",
    )
}

/// `readSotiUsername`.
pub(super) fn read_soti_username(value: &str) -> Result<String, &'static str> {
    read_username(
        value,
        "Enter the username of the MobiControl user OneUptime signs in as.",
    )
}

/// `readSotiPassword`.
pub(super) fn read_soti_password(value: &str) -> Result<String, &'static str> {
    read_password(
        value,
        "Enter the password of the MobiControl user OneUptime signs in as.",
    )
}

/// `getDeviceManagementSettings`: the connection's settings read and checked. `Err` is a
/// sentence for the person, with no secret in it.
pub fn read_settings(
    provider: &str,
    config: Option<&Value>,
    secrets: &Map<String, Value>,
) -> Result<Settings, &'static str> {
    let config_text = |key: &str| {
        config
            .and_then(|config| config.get(key))
            .and_then(Value::as_str)
            .unwrap_or("")
    };
    let secret = |key: &str| secrets.get(key).and_then(Value::as_str).unwrap_or("");
    let provider = Provider::read(provider);
    let tenant = read_tenant(provider, config_text("tenant"))?;
    let credentials = match provider {
        Provider::Esper => Credentials::Esper {
            api_key: read_esper_api_key(secret("apiKey"))?,
        },
        Provider::Intune => Credentials::Intune {
            client_id: read_intune_client_id(config_text("clientId"))?,
            client_secret: read_intune_client_secret(secret("clientSecret"))?,
            hosts: intune_hosts(config_text("cloud")),
        },
        Provider::WorkspaceOne if config_text("authMethod") == "basic" => {
            Credentials::WorkspaceOneBasic {
                username: read_workspace_one_username(config_text("username"))?,
                password: read_workspace_one_password(secret("password"))?,
                api_key: read_workspace_one_api_key(secret("apiKey"))?,
            }
        }
        Provider::WorkspaceOne => Credentials::WorkspaceOneOAuth {
            client_id: read_workspace_one_client_id(config_text("clientId"))?,
            client_secret: read_workspace_one_client_secret(secret("clientSecret"))?,
            region: match config_text("region") {
                "emea" => "emea",
                "apac" => "apac",
                "uat" => "uat",
                _ => "na",
            },
        },
        Provider::Soti => Credentials::Soti {
            client_id: read_soti_client_id(config_text("clientId"))?,
            client_secret: read_soti_client_secret(secret("clientSecret"))?,
            username: read_soti_username(config_text("username"))?,
            password: read_soti_password(secret("password"))?,
        },
    };
    Ok(Settings {
        provider,
        tenant,
        credentials,
    })
}

/// A connection's secrets, decrypted.
pub fn read_secrets(text: Option<&str>, env: &EnvSource) -> Result<Map<String, Value>, String> {
    let secret = env
        .encryption_secret()
        .unwrap_or_else(|| "secret".to_string());
    let previous = env.previous_encryption_secret();
    match text {
        Some(raw) => decrypt_secrets_text(raw, Some(&secret), previous.as_deref())
            .map_err(|_| "The connection's credentials could not be read.".to_string()),
        None => Ok(Map::new()),
    }
}

/// The tenant a connection names, however it is written: what a failed read is told of when
/// its settings could not be read.
pub fn tenant_of(provider: &str, config: Option<&Value>) -> String {
    let tenant = config
        .and_then(|config| config.get("tenant"))
        .and_then(Value::as_str)
        .unwrap_or("");
    read_tenant(Provider::read(provider), tenant).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn settings(provider: &str, config: Value, secrets: Value) -> Result<Settings, &'static str> {
        let secrets = secrets.as_object().cloned().unwrap_or_default();
        read_settings(provider, Some(&config), &secrets)
    }

    #[test]
    fn an_esper_tenant_is_read_from_any_of_its_addresses() {
        for written in [
            "acme",
            " ACME ",
            "acme.esper.cloud",
            "https://acme.esper.cloud/devices?x=1",
            "https://acme-api.esper.cloud/api/",
        ] {
            assert_eq!(
                read_esper_tenant(written),
                Ok("acme".to_string()),
                "{written}"
            );
        }
        for wrong in [
            "acme.example.com",
            "user@acme.esper.cloud",
            "-acme",
            "acme:8080",
            "evil.com/.esper.cloud",
        ] {
            assert!(read_esper_tenant(wrong).is_err(), "{wrong}");
        }
        let esper = settings(
            "esper",
            json!({ "tenant": "acme" }),
            json!({ "apiKey": "Bearer 0123456789ab" }),
        );
        assert_eq!(
            esper.map(|settings| (settings.api_base_url(), settings.secrets())),
            Ok((
                "https://acme-api.esper.cloud/api".to_string(),
                vec!["0123456789ab".to_string()]
            ))
        );
    }

    #[test]
    fn a_server_is_read_over_https_only_and_by_its_host() {
        let soti = |address: &str| read_server_address(address, SOTI_SERVER_HELP);
        assert_eq!(
            soti("https://Acme.mobicontrolcloud.com/MobiControl"),
            Ok("acme.mobicontrolcloud.com".to_string())
        );
        assert_eq!(soti("10.1.2.3:8443"), Ok("10.1.2.3:8443".to_string()));
        assert_eq!(
            soti("soti.example.com:443"),
            Ok("soti.example.com".to_string())
        );
        for wrong in [
            "http://soti.example.com",
            "user@soti.example.com",
            "soti.example.com:0",
            "soti.example.com:99999",
            // Hosts a browser reads as another IPv4 address.
            "0x7f000001",
            "2130706433",
            "127.1",
            "soti..example.com",
        ] {
            assert!(soti(wrong).is_err(), "{wrong}");
        }
        assert_eq!(
            read_workspace_one_server("https://cn1234.awmdm.com/AirWatch"),
            Ok("as1234.awmdm.com".to_string())
        );
        assert_eq!(
            read_workspace_one_server("cnexample.awmdm.com"),
            Ok("cnexample.awmdm.com".to_string())
        );
    }

    #[test]
    fn each_service_s_settings_are_checked_and_its_token_is_asked_where_it_is() {
        let guid = "11111111-2222-3333-4444-555555555555";
        let intune = settings(
            "intune",
            json!({ "tenant": format!("{{{guid}}}"), "clientId": guid, "cloud": "dod" }),
            json!({ "clientSecret": "abc~DEF.123456" }),
        );
        assert_eq!(
            intune.map(|settings| (settings.api_base_url(), settings.token_url())),
            Ok((
                "https://dod-graph.microsoft.us".to_string(),
                Some(format!(
                    "https://login.microsoftonline.us/{guid}/oauth2/v2.0/token"
                ))
            ))
        );
        // The secret's ID is not the secret.
        assert!(settings(
            "intune",
            json!({ "tenant": guid, "clientId": guid }),
            json!({ "clientSecret": guid })
        )
        .is_err_and(|message| message.contains("client secret's ID")));
        let workspace_one = settings(
            "workspaceone",
            json!({ "tenant": "as1.awmdm.com", "clientId": "abcd", "region": "emea" }),
            json!({ "clientSecret": "0123456789" }),
        );
        assert_eq!(
            workspace_one.map(|settings| settings.token_url()),
            Ok(Some(
                "https://emea.uemauth.workspaceone.com/connect/token".to_string()
            ))
        );
        let soti = settings(
            "soti",
            json!({ "tenant": "soti.example.com", "clientId": "abcd", "username": "reader" }),
            json!({ "clientSecret": "0123456789", "password": " kept as typed " }),
        );
        assert_eq!(
            soti.map(|settings| (settings.token_url(), settings.secrets())),
            Ok((
                Some("https://soti.example.com/MobiControl/api/token".to_string()),
                vec!["0123456789".to_string(), " kept as typed ".to_string()]
            ))
        );
        assert!(settings("esper", json!({}), json!({ "apiKey": "0123456789" })).is_err());
    }

    #[test]
    fn what_signs_in_is_not_printed() {
        let credentials = Credentials::Esper {
            api_key: "0123456789ab".to_string(),
        };
        assert!(!format!("{credentials:?}").contains("0123456789ab"));
    }

    #[test]
    fn a_connection_is_read_every_fifteen_minutes_unless_it_says_otherwise() {
        assert_eq!(read_interval(None), 15);
        assert_eq!(
            read_interval(Some(&json!({ "readIntervalInMinutes": 5 }))),
            5
        );
        assert_eq!(
            read_interval(Some(&json!({ "readIntervalInMinutes": 7 }))),
            15
        );
    }
}
