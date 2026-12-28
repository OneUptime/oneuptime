//! Where each tool is read from, and how (`ToolImportCatalog`), and the
//! credentials a read keeps until it is done (`ToolImportCredentials`).

use super::types::{ToolImportResourceKind as Kind, ToolImportSource};
use serde_json::{Map, Value};
use url::Url;

/// One of a tool's regions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolImportRegion {
    /// What the Dashboard sends ("US", "EU"; empty for a tool with none).
    pub value: &'static str,
    /// Its title.
    pub title: String,
    /// The host it is read from.
    pub host: &'static str,
}

/// How a tool's API key is sent (`ToolImportAuthorizationScheme`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthorizationScheme {
    /// `Authorization: GenieKey <key>`.
    GenieKey,
    /// `Authorization: Bearer <key>`.
    Bearer,
    /// `Authorization: Token token=<key>`.
    TokenToken,
    /// `Authorization: <key>`.
    Plain,
    /// `X-VO-Api-Id` and `X-VO-Api-Key`.
    ApiIdAndKey,
    /// `Authorization: OAuth <key>`.
    OAuth,
    /// Nothing: read from a file.
    None,
}

/// What a tool asks for besides its key (`ToolImportCredentialField`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CredentialField {
    /// The API key.
    ApiKey,
    /// An id sent with the key.
    ApiKeyId,
    /// The tool's API address.
    ApiUrl,
}

/// A tool, as the catalog describes it (`ToolImportSourceDefinition`).
#[derive(Debug, Clone)]
pub struct SourceDefinition {
    /// The tool.
    pub source: ToolImportSource,
    /// Its name.
    pub title: &'static str,
    /// The hosts it is read from.
    pub hosts: &'static [&'static str],
    /// Its regions (none for most).
    pub regions: &'static [(&'static str, &'static str)],
    /// What it brings over.
    pub kinds: &'static [Kind],
    /// How its key is sent.
    pub authorization_scheme: AuthorizationScheme,
    /// What the person pastes.
    pub credential_fields: &'static [CredentialField],
    /// Headers every request carries.
    pub headers: &'static [(&'static str, &'static str)],
    /// The least time between two requests.
    pub min_request_interval_ms: u64,
    /// True for a tool read from a file.
    pub is_file_upload: bool,
    /// True for a status page host.
    pub is_status_page_host: bool,
}

/// Opsgenie's US host.
pub const OPSGENIE_US_HOST: &str = "api.opsgenie.com";
/// Opsgenie's EU host.
pub const OPSGENIE_EU_HOST: &str = "api.eu.opsgenie.com";
/// incident.io's host.
pub const INCIDENT_IO_HOST: &str = "api.incident.io";
/// PagerDuty's US host.
pub const PAGERDUTY_US_HOST: &str = "api.pagerduty.com";
/// PagerDuty's EU host.
pub const PAGERDUTY_EU_HOST: &str = "api.eu.pagerduty.com";
/// Splunk On-Call's host.
pub const SPLUNK_ON_CALL_HOST: &str = "api.victorops.com";
/// UptimeRobot's host.
pub const UPTIMEROBOT_HOST: &str = "api.uptimerobot.com";
/// Pingdom's host.
pub const PINGDOM_HOST: &str = "api.pingdom.com";
/// Better Stack's host.
pub const BETTER_STACK_HOST: &str = "incidents.betterstack.com";
/// StatusCake's host.
pub const STATUSCAKE_HOST: &str = "api.statuscake.com";
/// Atlassian Statuspage's host.
pub const ATLASSIAN_STATUSPAGE_HOST: &str = "api.statuspage.io";

const ON_CALL_KINDS: &[Kind] = &[
    Kind::Person,
    Kind::Team,
    Kind::OnCallSchedule,
    Kind::OnCallPolicy,
    Kind::Service,
];
const ON_CALL_KINDS_WITHOUT_SERVICES: &[Kind] = &[
    Kind::Person,
    Kind::Team,
    Kind::OnCallSchedule,
    Kind::OnCallPolicy,
];
const INCIDENT_IO_KINDS: &[Kind] = &[
    Kind::Person,
    Kind::Team,
    Kind::OnCallSchedule,
    Kind::OnCallPolicy,
    Kind::Service,
    Kind::IncidentSeverity,
    Kind::IncidentState,
    Kind::IncidentRole,
    Kind::IncidentCustomField,
];
const PAGES_AND_SUBSCRIBERS: &[Kind] =
    &[Kind::Monitor, Kind::StatusPage, Kind::StatusPageSubscriber];

/// `getToolImportSourceDefinition`.
pub fn definition(source: ToolImportSource) -> SourceDefinition {
    let base = SourceDefinition {
        source,
        title: "",
        hosts: &[],
        regions: &[],
        kinds: &[],
        authorization_scheme: AuthorizationScheme::Bearer,
        credential_fields: &[CredentialField::ApiKey],
        headers: &[],
        min_request_interval_ms: 0,
        is_file_upload: false,
        is_status_page_host: false,
    };
    match source {
        ToolImportSource::OpsGenie => SourceDefinition {
            title: "Opsgenie",
            hosts: &[OPSGENIE_US_HOST, OPSGENIE_EU_HOST],
            regions: &[("US", OPSGENIE_US_HOST), ("EU", OPSGENIE_EU_HOST)],
            kinds: ON_CALL_KINDS,
            authorization_scheme: AuthorizationScheme::GenieKey,
            ..base
        },
        ToolImportSource::PagerDuty => SourceDefinition {
            title: "PagerDuty",
            hosts: &[PAGERDUTY_US_HOST, PAGERDUTY_EU_HOST],
            regions: &[("US", PAGERDUTY_US_HOST), ("EU", PAGERDUTY_EU_HOST)],
            kinds: ON_CALL_KINDS,
            authorization_scheme: AuthorizationScheme::TokenToken,
            headers: &[("Accept", "application/vnd.pagerduty+json;version=2")],
            ..base
        },
        ToolImportSource::IncidentIo => SourceDefinition {
            title: "incident.io",
            hosts: &[INCIDENT_IO_HOST],
            kinds: INCIDENT_IO_KINDS,
            ..base
        },
        ToolImportSource::SplunkOnCall => SourceDefinition {
            title: "Splunk On-Call",
            hosts: &[SPLUNK_ON_CALL_HOST],
            kinds: ON_CALL_KINDS_WITHOUT_SERVICES,
            authorization_scheme: AuthorizationScheme::ApiIdAndKey,
            credential_fields: &[CredentialField::ApiKeyId, CredentialField::ApiKey],
            min_request_interval_ms: 600,
            ..base
        },
        ToolImportSource::GrafanaOnCall => SourceDefinition {
            title: "Grafana OnCall",
            kinds: ON_CALL_KINDS_WITHOUT_SERVICES,
            authorization_scheme: AuthorizationScheme::Plain,
            credential_fields: &[CredentialField::ApiUrl, CredentialField::ApiKey],
            min_request_interval_ms: 1000,
            ..base
        },
        ToolImportSource::UptimeRobot => SourceDefinition {
            title: "UptimeRobot",
            hosts: &[UPTIMEROBOT_HOST],
            kinds: &[Kind::Monitor, Kind::StatusPage],
            min_request_interval_ms: 6000,
            ..base
        },
        ToolImportSource::AtlassianStatuspage => SourceDefinition {
            title: "Atlassian Statuspage",
            hosts: &[ATLASSIAN_STATUSPAGE_HOST],
            kinds: PAGES_AND_SUBSCRIBERS,
            authorization_scheme: AuthorizationScheme::OAuth,
            min_request_interval_ms: 1000,
            is_status_page_host: true,
            ..base
        },
        ToolImportSource::BetterStack => SourceDefinition {
            title: "Better Stack",
            hosts: &[BETTER_STACK_HOST],
            kinds: PAGES_AND_SUBSCRIBERS,
            min_request_interval_ms: 300,
            ..base
        },
        ToolImportSource::Pingdom => SourceDefinition {
            title: "Pingdom",
            hosts: &[PINGDOM_HOST],
            kinds: &[Kind::Monitor],
            min_request_interval_ms: 500,
            ..base
        },
        ToolImportSource::StatusCake => SourceDefinition {
            title: "StatusCake",
            hosts: &[STATUSCAKE_HOST],
            kinds: &[Kind::Monitor],
            min_request_interval_ms: 1000,
            ..base
        },
        ToolImportSource::UptimeKuma => SourceDefinition {
            title: "Uptime Kuma",
            kinds: &[Kind::Monitor],
            authorization_scheme: AuthorizationScheme::None,
            credential_fields: &[],
            is_file_upload: true,
            ..base
        },
    }
}

impl SourceDefinition {
    /// `isToolImportAddressGiven`: the person gives the tool's address.
    pub fn is_address_given(&self) -> bool {
        self.credential_fields.contains(&CredentialField::ApiUrl)
    }

    /// Whether the person gives more than the key (`needsMoreThanTheKey`).
    fn needs_more_than_the_key(&self) -> bool {
        self.credential_fields
            .iter()
            .any(|field| *field != CredentialField::ApiKey)
    }
}

/// `resolveToolImportRegion`: the region a read names, or none when it names
/// one the tool does not have.
pub fn resolve_region(
    source: ToolImportSource,
    region: Option<&Value>,
) -> Option<ToolImportRegion> {
    let definition = definition(source);
    let given = match region {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) if text.is_empty() => None,
        Some(other) => Some(other),
    };
    if definition.regions.is_empty() {
        return match given {
            None => Some(ToolImportRegion {
                value: "",
                title: definition.title.to_string(),
                host: definition.hosts.first().copied().unwrap_or_default(),
            }),
            Some(_) => None,
        };
    }
    let pick = |value: &str| {
        definition
            .regions
            .iter()
            .find(|(candidate, _)| *candidate == value)
            .map(|(value, host)| ToolImportRegion {
                value,
                title: format!("{value} ({host})"),
                host,
            })
    };
    match given {
        None => definition
            .regions
            .first()
            .and_then(|(value, _)| pick(value)),
        Some(Value::String(text)) => pick(text),
        Some(_) => None,
    }
}

// ---------------------------------------------------------------------------
// Credentials (`ToolImportCredentials`).
// ---------------------------------------------------------------------------

/// What a read is given to reach the tool. Never logged, never answered.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct ToolImportCredentials {
    /// The API key.
    pub api_key: String,
    /// The id sent with it.
    pub api_key_id: Option<String>,
    /// The tool's API address.
    pub api_url: Option<String>,
}

impl std::fmt::Debug for ToolImportCredentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ToolImportCredentials")
            .field("api_key", &"[REDACTED]")
            .field(
                "api_key_id",
                &self.api_key_id.as_ref().map(|_| "[REDACTED]"),
            )
            .field("api_url", &self.api_url)
            .finish()
    }
}

/// The longest API address accepted.
pub const TOOL_IMPORT_MAX_API_URL_LENGTH: usize = 500;
/// The longest API id accepted.
pub const TOOL_IMPORT_MAX_API_KEY_ID_LENGTH: usize = 128;

/// `isToolImportApiKeyId`.
pub fn is_api_key_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= TOOL_IMPORT_MAX_API_KEY_ID_LENGTH
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

/// A tool's API address, as a read uses it (`ToolImportApiAddress`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolImportApiAddress {
    /// The origin and the base path.
    pub url: String,
    /// The scheme, host and port.
    pub origin: String,
    /// The path the API is under, without a trailing slash.
    pub base_path: String,
    /// The host, lowercased.
    pub hostname: String,
    /// Whether it is https.
    pub is_https: bool,
}

fn is_base_path_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_' | '~' | '%' | '/')
}

/// `readToolImportApiUrl`: the address a person pasted, or none when it is not one.
pub fn read_api_url(value: Option<&str>) -> Option<ToolImportApiAddress> {
    let text = value.unwrap_or_default().trim();
    if text.is_empty() || text.encode_utf16().count() > TOOL_IMPORT_MAX_API_URL_LENGTH {
        return None;
    }
    let parsed = Url::parse(text).ok()?;
    let is_https = match parsed.scheme() {
        "https" => true,
        "http" => false,
        _ => return None,
    };
    let hostname = parsed.host_str()?.to_ascii_lowercase();
    if hostname.is_empty()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some_and(|query| !query.is_empty())
        || parsed
            .fragment()
            .is_some_and(|fragment| !fragment.is_empty())
    {
        return None;
    }
    let mut base_path = parsed.path().trim_end_matches('/').to_string();
    if base_path.to_ascii_lowercase().ends_with("/api/v1") {
        base_path.truncate(base_path.len() - "/api/v1".len());
    }
    let base_path = base_path.trim_end_matches('/').to_string();
    if !base_path.chars().all(is_base_path_char)
        || base_path.contains("//")
        || base_path.split('/').any(|part| part == ".." || part == ".")
    {
        return None;
    }
    let origin = parsed.origin().ascii_serialization();
    Some(ToolImportApiAddress {
        url: format!("{origin}{base_path}"),
        origin,
        base_path,
        hostname,
        is_https,
    })
}

/// `encodeToolImportCredentials`: what the run keeps (encrypted) until the read is done.
pub fn encode_credentials(source: ToolImportSource, credentials: &ToolImportCredentials) -> String {
    if !definition(source).needs_more_than_the_key() {
        return credentials.api_key.clone();
    }
    let mut stored = Map::new();
    stored.insert("apiKey".into(), Value::String(credentials.api_key.clone()));
    if let Some(id) = credentials.api_key_id.as_ref().filter(|id| !id.is_empty()) {
        stored.insert("apiKeyId".into(), Value::String(id.clone()));
    }
    if let Some(url) = credentials.api_url.as_ref().filter(|url| !url.is_empty()) {
        stored.insert("apiUrl".into(), Value::String(url.clone()));
    }
    Value::Object(stored).to_string()
}

/// `decodeToolImportCredentials`.
pub fn decode_credentials(
    source: ToolImportSource,
    stored: Option<&str>,
) -> Option<ToolImportCredentials> {
    let stored = stored.filter(|stored| !stored.is_empty())?;
    if !definition(source).needs_more_than_the_key() {
        return Some(ToolImportCredentials {
            api_key: stored.to_string(),
            ..ToolImportCredentials::default()
        });
    }
    let value: Value = serde_json::from_str(stored).ok()?;
    let record = value.as_object()?;
    let api_key = record
        .get("apiKey")
        .and_then(Value::as_str)
        .filter(|key| !key.is_empty())?;
    let text = |key: &str| {
        record
            .get(key)
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .map(ToString::to_string)
    };
    Some(ToolImportCredentials {
        api_key: api_key.to_string(),
        api_key_id: text("apiKeyId"),
        api_url: text("apiUrl"),
    })
}

/// `getToolImportSecrets`: what is taken out of any text a read keeps or says.
pub fn secrets_of(credentials: Option<&ToolImportCredentials>) -> Vec<String> {
    let Some(credentials) = credentials else {
        return Vec::new();
    };
    [
        credentials.api_key.clone(),
        credentials.api_key_id.clone().unwrap_or_default(),
    ]
    .into_iter()
    .filter(|secret| secret.chars().count() >= 4)
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn regions_resolve_as_node_resolves_them() {
        let us = resolve_region(ToolImportSource::PagerDuty, None);
        assert_eq!(us.map(|region| region.host), Some(PAGERDUTY_US_HOST));
        let eu = resolve_region(ToolImportSource::OpsGenie, Some(&json!("EU")));
        assert_eq!(eu.map(|region| region.host), Some(OPSGENIE_EU_HOST));
        assert!(resolve_region(ToolImportSource::OpsGenie, Some(&json!("AU"))).is_none());
        let single = resolve_region(ToolImportSource::IncidentIo, Some(&json!("")));
        assert_eq!(single.map(|region| region.host), Some(INCIDENT_IO_HOST));
        assert!(resolve_region(ToolImportSource::IncidentIo, Some(&json!("US"))).is_none());
    }

    #[test]
    fn an_api_address_is_read_to_its_base() {
        let address = read_api_url(Some("https://oncall.example.com/oncall/api/v1/"));
        assert_eq!(
            address.as_ref().map(|a| a.url.as_str()),
            Some("https://oncall.example.com/oncall")
        );
        assert_eq!(address.map(|a| a.base_path), Some("/oncall".to_string()));
        assert!(read_api_url(Some("https://user:pw@example.com")).is_none());
        assert!(read_api_url(Some("ftp://example.com")).is_none());
        assert!(read_api_url(Some("https://example.com/?a=1")).is_none());
    }

    #[test]
    fn credentials_round_trip() {
        let credentials = ToolImportCredentials {
            api_key: "key-123".into(),
            api_key_id: Some("id-1".into()),
            api_url: None,
        };
        let stored = encode_credentials(ToolImportSource::SplunkOnCall, &credentials);
        assert_eq!(
            decode_credentials(ToolImportSource::SplunkOnCall, Some(&stored)),
            Some(credentials)
        );
        assert_eq!(
            encode_credentials(
                ToolImportSource::PagerDuty,
                &ToolImportCredentials {
                    api_key: "abc".into(),
                    ..ToolImportCredentials::default()
                }
            ),
            "abc"
        );
        assert!(!format!(
            "{:?}",
            ToolImportCredentials {
                api_key: "very-secret".into(),
                ..ToolImportCredentials::default()
            }
        )
        .contains("very-secret"));
    }
}
