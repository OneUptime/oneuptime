//! What each connected product is called, which settings its connection has and how it is polled
//! (`Types/SecurityEvent/Connectors/SecurityEventConnectorCatalog.ts`): what the server reads of
//! it. The Dashboard's copy also holds the words, icons and choices of the connection form; a
//! test holds the two to each other.

use crate::aws_security_hub::{ACCESS_KEY, AUTH_METHOD_KEY, SERVER_IDENTITY};
use crate::setting_text;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::fmt;

/// A product OneUptime can be connected to, by what its connections store
/// (`SecurityEventConnectorProvider`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Provider {
    /// Microsoft Sentinel.
    #[serde(rename = "microsoft-sentinel")]
    MicrosoftSentinel,
    /// Microsoft Defender XDR.
    #[serde(rename = "microsoft-defender-xdr")]
    MicrosoftDefenderXdr,
    /// CrowdStrike Falcon.
    #[serde(rename = "crowdstrike-falcon")]
    CrowdStrikeFalcon,
    /// Splunk Enterprise Security.
    #[serde(rename = "splunk")]
    SplunkEnterpriseSecurity,
    /// Elastic Security.
    #[serde(rename = "elastic-security")]
    ElasticSecurity,
    /// AWS Security Hub.
    #[serde(rename = "aws-security-hub")]
    AwsSecurityHub,
    /// Okta System Log.
    #[serde(rename = "okta")]
    OktaSystemLog,
    /// Microsoft Entra ID.
    #[serde(rename = "microsoft-entra-id")]
    MicrosoftEntraId,
    /// Google Workspace.
    #[serde(rename = "google-workspace")]
    GoogleWorkspace,
    /// Cloudflare.
    #[serde(rename = "cloudflare")]
    Cloudflare,
    /// CrowdSec.
    #[serde(rename = "crowdsec")]
    CrowdSec,
    /// NeuVector.
    #[serde(rename = "neuvector")]
    NeuVector,
    /// Google SecOps.
    #[serde(rename = "google-secops")]
    GoogleSecOps,
}

impl Provider {
    /// Every product, in the catalog's order.
    pub const ALL: [Self; 13] = [
        Self::MicrosoftSentinel,
        Self::MicrosoftDefenderXdr,
        Self::CrowdStrikeFalcon,
        Self::SplunkEnterpriseSecurity,
        Self::ElasticSecurity,
        Self::AwsSecurityHub,
        Self::OktaSystemLog,
        Self::MicrosoftEntraId,
        Self::GoogleWorkspace,
        Self::Cloudflare,
        Self::CrowdSec,
        Self::NeuVector,
        Self::GoogleSecOps,
    ];

    /// What its connections store it as.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::MicrosoftSentinel => "microsoft-sentinel",
            Self::MicrosoftDefenderXdr => "microsoft-defender-xdr",
            Self::CrowdStrikeFalcon => "crowdstrike-falcon",
            Self::SplunkEnterpriseSecurity => "splunk",
            Self::ElasticSecurity => "elastic-security",
            Self::AwsSecurityHub => "aws-security-hub",
            Self::OktaSystemLog => "okta",
            Self::MicrosoftEntraId => "microsoft-entra-id",
            Self::GoogleWorkspace => "google-workspace",
            Self::Cloudflare => "cloudflare",
            Self::CrowdSec => "crowdsec",
            Self::NeuVector => "neuvector",
            Self::GoogleSecOps => "google-secops",
        }
    }

    /// The product stored as `provider` (`isSecurityEventConnectorProvider`).
    pub fn parse(provider: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.as_str() == provider)
    }

    /// Its entry in the catalog (`getSecurityEventConnectorDefinition`).
    pub fn definition(self) -> &'static ConnectorDefinition {
        // In step with ALL, so there is always one.
        match self {
            Self::MicrosoftSentinel => &MICROSOFT_SENTINEL,
            Self::MicrosoftDefenderXdr => &MICROSOFT_DEFENDER_XDR,
            Self::CrowdStrikeFalcon => &CROWDSTRIKE_FALCON,
            Self::SplunkEnterpriseSecurity => &SPLUNK,
            Self::ElasticSecurity => &ELASTIC_SECURITY,
            Self::AwsSecurityHub => &AWS_SECURITY_HUB,
            Self::OktaSystemLog => &OKTA,
            Self::MicrosoftEntraId => &MICROSOFT_ENTRA_ID,
            Self::GoogleWorkspace => &GOOGLE_WORKSPACE,
            Self::Cloudflare => &CLOUDFLARE,
            Self::CrowdSec => &CROWDSEC,
            Self::NeuVector => &NEUVECTOR,
            Self::GoogleSecOps => &GOOGLE_SECOPS,
        }
    }
}

impl fmt::Display for Provider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// What a setting holds (`ConnectorFieldType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldKind {
    /// Text.
    Text,
    /// A web address.
    Url,
    /// A credential.
    Password,
    /// On or off.
    Toggle,
    /// One of a few values.
    Dropdown(&'static [&'static str]),
    /// A JSON document, kept as the text it was pasted as.
    Json,
    /// A certificate or a key, in PEM.
    Pem,
}

/// One setting of a connection (`ConnectorField`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConnectorField {
    /// The key it is stored under.
    pub key: &'static str,
    /// What the form calls it.
    pub title: &'static str,
    /// What it holds.
    pub kind: FieldKind,
    /// Whether a connection needs it.
    pub required: bool,
    /// The choice of another setting it goes with; `None` for one that every connection has.
    pub only_when: Option<OnlyWhen>,
}

/// The choice a setting goes with (`showWhen` in the Dashboard's catalog): with any other, a
/// connection does not have it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OnlyWhen {
    /// The setting that is chosen.
    pub key: &'static str,
    /// What it has to be.
    pub value: &'static str,
    /// What it is in a connection that does not say.
    pub default: &'static str,
}

impl OnlyWhen {
    /// What a connection set up as `config` chose.
    pub fn chosen(&self, config: &Map<String, Value>) -> String {
        match setting_text(config, self.key) {
            none if none.is_empty() => self.default.to_owned(),
            chosen => chosen,
        }
    }
}

impl ConnectorField {
    /// The setting `key`, which the form calls `title`: one a connection needs.
    pub const fn required(key: &'static str, title: &'static str, kind: FieldKind) -> Self {
        Self {
            key,
            title,
            kind,
            required: true,
            only_when: None,
        }
    }

    /// The same, for one a connection can do without.
    pub const fn optional(key: &'static str, title: &'static str, kind: FieldKind) -> Self {
        Self {
            required: false,
            ..Self::required(key, title, kind)
        }
    }

    const fn only_when(self, choice: OnlyWhen) -> Self {
        Self {
            only_when: Some(choice),
            ..self
        }
    }

    /// Whether a connection set up as `config` has it.
    pub fn is_asked(&self, config: &Map<String, Value>) -> bool {
        self.only_when
            .is_none_or(|choice| choice.chosen(config) == choice.value)
    }
}

const fn required(key: &'static str, title: &'static str, kind: FieldKind) -> ConnectorField {
    ConnectorField::required(key, title, kind)
}

const fn optional(key: &'static str, title: &'static str, kind: FieldKind) -> ConnectorField {
    ConnectorField::optional(key, title, kind)
}

/// A second read, on a slow beat, of what a product makes readable later than a poll's overlap
/// reaches (`SecurityEventConnectorLateSweep`): once every `every_minutes` of UTC time, one poll
/// also reads from `look_back_minutes` before its cursor up to where its window starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LateSweep {
    /// How often.
    pub every_minutes: i64,
    /// How far back.
    pub look_back_minutes: i64,
}

/// What the server knows of a product that is not code (`SecurityEventConnectorDefinition`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConnectorDefinition {
    /// The product.
    pub provider: Provider,
    /// Its name.
    pub title: &'static str,
    /// The vendor its events are stored under.
    pub vendor_name: &'static str,
    /// The product they are stored under: with the vendor, what the check for records stored
    /// before asks for.
    pub product_name: &'static str,
    /// How often it is polled when the connection does not say.
    pub default_poll_interval_in_minutes: i64,
    /// Its settings.
    pub config_fields: &'static [ConnectorField],
    /// Its credentials.
    pub secret_fields: &'static [ConnectorField],
    /// What one imported record is, in its own words.
    pub imported_record_name: &'static str,
    /// How far before the saved cursor each poll starts: a record's creation time is not always
    /// when it could first be read. What is read twice is stored once.
    pub cursor_overlap_in_minutes: i64,
    /// Its late sweep, for records later than the overlap.
    pub late_sweep: Option<LateSweep>,
    /// For a product that sends its alerts to OneUptime rather than being polled for them, how to
    /// send one now (`alertsArePushed`, `howToSendTestAlert`).
    pub how_to_send_test_alert: Option<&'static str>,
}

impl ConnectorDefinition {
    /// Whether the product sends its alerts: such a connection is never polled
    /// (`areSecurityEventConnectorAlertsPushed`).
    pub const fn alerts_are_pushed(&self) -> bool {
        self.how_to_send_test_alert.is_some()
    }

    /// What the form calls the setting `key`.
    pub fn field_title(&self, key: &str) -> &'static str {
        self.config_fields
            .iter()
            .chain(self.secret_fields)
            .find(|field| field.key == key)
            .map_or("Setting", |field| field.title)
    }
}

/// What a connection whose product sends its alerts says when asked to poll
/// (`PUSHED_ALERTS_NOTHING_TO_POLL`).
pub const PUSHED_ALERTS_NOTHING_TO_POLL: &str = "This connection's alerts are sent to OneUptime as they happen, so there is nothing to poll, preview or import.";

/// The switch that lets OneUptime block through a connection (`BLOCK_INDICATORS_KEY`).
pub const BLOCK_INDICATORS_KEY: &str = "blockIndicators";

const MICROSOFT_CLOUDS: FieldKind = FieldKind::Dropdown(&["public", "usgov"]);
const TENANT_ID: ConnectorField = required("tenantId", "Directory (tenant) ID", FieldKind::Text);
const CLIENT_ID: ConnectorField = required("clientId", "Application (client) ID", FieldKind::Text);
const CLIENT_SECRET: ConnectorField =
    required("clientSecret", "Client secret", FieldKind::Password);
const SERVICE_ACCOUNT_JSON: ConnectorField = required(
    "serviceAccountJson",
    "Service account JSON",
    FieldKind::Json,
);

/// What the catalog leaves at its usual value.
const USUAL: ConnectorDefinition = ConnectorDefinition {
    provider: Provider::MicrosoftSentinel,
    title: "",
    vendor_name: "",
    product_name: "",
    default_poll_interval_in_minutes: 5,
    config_fields: &[],
    secret_fields: &[],
    imported_record_name: "alert",
    cursor_overlap_in_minutes: 1,
    late_sweep: None,
    how_to_send_test_alert: None,
};

static MICROSOFT_SENTINEL: ConnectorDefinition = ConnectorDefinition {
    provider: Provider::MicrosoftSentinel,
    title: "Microsoft Sentinel",
    vendor_name: "Microsoft",
    product_name: "Microsoft Sentinel",
    config_fields: &[
        TENANT_ID,
        CLIENT_ID,
        required("subscriptionId", "Subscription ID", FieldKind::Text),
        required("resourceGroup", "Resource group", FieldKind::Text),
        required("workspaceName", "Workspace name", FieldKind::Text),
        optional("cloud", "Cloud", MICROSOFT_CLOUDS),
    ],
    secret_fields: &[CLIENT_SECRET],
    imported_record_name: "incident",
    ..USUAL
};

static MICROSOFT_DEFENDER_XDR: ConnectorDefinition = ConnectorDefinition {
    provider: Provider::MicrosoftDefenderXdr,
    title: "Microsoft Defender XDR",
    vendor_name: "Microsoft",
    product_name: "Microsoft Defender XDR",
    config_fields: &[
        TENANT_ID,
        CLIENT_ID,
        optional("cloud", "Cloud", MICROSOFT_CLOUDS),
        optional(
            BLOCK_INDICATORS_KEY,
            "Block domains, addresses and files with Defender",
            FieldKind::Toggle,
        ),
    ],
    secret_fields: &[CLIENT_SECRET],
    ..USUAL
};

static CROWDSTRIKE_FALCON: ConnectorDefinition = ConnectorDefinition {
    provider: Provider::CrowdStrikeFalcon,
    title: "CrowdStrike Falcon",
    vendor_name: "CrowdStrike",
    product_name: "Falcon",
    config_fields: &[
        required("clientId", "Client ID", FieldKind::Text),
        required(
            "cloud",
            "Falcon cloud",
            FieldKind::Dropdown(&["us-1", "us-2", "eu-1", "us-gov-1"]),
        ),
        optional(
            BLOCK_INDICATORS_KEY,
            "Block files with CrowdStrike",
            FieldKind::Toggle,
        ),
    ],
    secret_fields: &[CLIENT_SECRET],
    ..USUAL
};

static SPLUNK: ConnectorDefinition = ConnectorDefinition {
    provider: Provider::SplunkEnterpriseSecurity,
    title: "Splunk Enterprise Security",
    vendor_name: "Splunk",
    product_name: "Splunk Enterprise Security",
    config_fields: &[
        required("url", "Splunk management URL", FieldKind::Url),
        optional("searchString", "Search query", FieldKind::Text),
        optional("username", "Username", FieldKind::Text),
    ],
    secret_fields: &[
        optional("apiToken", "Authentication token", FieldKind::Password),
        optional("password", "Password", FieldKind::Password),
    ],
    imported_record_name: "notable event",
    ..USUAL
};

static ELASTIC_SECURITY: ConnectorDefinition = ConnectorDefinition {
    provider: Provider::ElasticSecurity,
    title: "Elastic Security",
    vendor_name: "Elastic",
    product_name: "Elastic Security",
    config_fields: &[
        required("kibanaUrl", "Kibana URL", FieldKind::Url),
        optional("space", "Kibana space", FieldKind::Text),
    ],
    secret_fields: &[required("apiKey", "API key", FieldKind::Password)],
    ..USUAL
};

/// A connection to AWS that signs in with an access key of its own, as one that does not say does.
const WITH_AN_ACCESS_KEY: OnlyWhen = OnlyWhen {
    key: AUTH_METHOD_KEY,
    value: ACCESS_KEY,
    default: ACCESS_KEY,
};

/// Security Hub is told of a finding after the time its service set: within five minutes mostly,
/// and up to a day when the delivery is retried.
static AWS_SECURITY_HUB: ConnectorDefinition = ConnectorDefinition {
    provider: Provider::AwsSecurityHub,
    title: "AWS Security Hub",
    vendor_name: "Amazon Web Services",
    product_name: "AWS Security Hub",
    config_fields: &[
        required("region", "Region", FieldKind::Text),
        optional(
            AUTH_METHOD_KEY,
            "How OneUptime signs in",
            FieldKind::Dropdown(&[ACCESS_KEY, SERVER_IDENTITY]),
        ),
        required("accessKeyId", "Access key ID", FieldKind::Text).only_when(WITH_AN_ACCESS_KEY),
        optional("roleArn", "IAM role ARN", FieldKind::Text),
    ],
    secret_fields: &[
        required("secretAccessKey", "Secret access key", FieldKind::Password)
            .only_when(WITH_AN_ACCESS_KEY),
        optional("sessionToken", "Session token", FieldKind::Password)
            .only_when(WITH_AN_ACCESS_KEY),
    ],
    imported_record_name: "finding",
    cursor_overlap_in_minutes: 10,
    late_sweep: Some(LateSweep {
        every_minutes: 60,
        look_back_minutes: 180,
    }),
    ..USUAL
};

/// Okta warns that a bounded request can leave out delayed events.
static OKTA: ConnectorDefinition = ConnectorDefinition {
    provider: Provider::OktaSystemLog,
    title: "Okta System Log",
    vendor_name: "Okta",
    product_name: "Okta System Log",
    config_fields: &[
        required("orgUrl", "Okta organization URL", FieldKind::Url),
        optional("filter", "Event filter", FieldKind::Text),
    ],
    secret_fields: &[required("apiToken", "API token", FieldKind::Password)],
    imported_record_name: "log event",
    cursor_overlap_in_minutes: 5,
    ..USUAL
};

/// Most records are readable within five minutes, Identity Protection's within ten, the slowest
/// within two hours.
static MICROSOFT_ENTRA_ID: ConnectorDefinition = ConnectorDefinition {
    provider: Provider::MicrosoftEntraId,
    title: "Microsoft Entra ID",
    vendor_name: "Microsoft",
    product_name: "Microsoft Entra ID",
    config_fields: &[
        TENANT_ID,
        CLIENT_ID,
        optional(
            "cloud",
            "Cloud",
            FieldKind::Dropdown(&["public", "gcc", "usgov", "dod"]),
        ),
        optional(
            "includeBackgroundSignIns",
            "Background and app sign-ins",
            FieldKind::Toggle,
        ),
        optional(
            "includeMicrosoft365Audit",
            "Microsoft 365 audit log",
            FieldKind::Toggle,
        ),
    ],
    secret_fields: &[CLIENT_SECRET],
    imported_record_name: "record",
    cursor_overlap_in_minutes: 10,
    late_sweep: Some(LateSweep {
        every_minutes: 60,
        look_back_minutes: 180,
    }),
    ..USUAL
};

static GOOGLE_WORKSPACE: ConnectorDefinition = ConnectorDefinition {
    provider: Provider::GoogleWorkspace,
    title: "Google Workspace",
    vendor_name: "Google",
    product_name: "Google Workspace",
    config_fields: &[
        required("adminEmail", "Administrator email", FieldKind::Text),
        optional("includeDrive", "Drive activity", FieldKind::Toggle),
    ],
    secret_fields: &[SERVICE_ACCOUNT_JSON],
    imported_record_name: "audit event",
    cursor_overlap_in_minutes: 5,
    late_sweep: Some(LateSweep {
        every_minutes: 60,
        look_back_minutes: 180,
    }),
    ..USUAL
};

static CLOUDFLARE: ConnectorDefinition = ConnectorDefinition {
    provider: Provider::Cloudflare,
    title: "Cloudflare",
    vendor_name: "Cloudflare",
    product_name: "Cloudflare WAF",
    config_fields: &[
        required("accountId", "Account", FieldKind::Text),
        optional("zoneIds", "Zones", FieldKind::Text),
    ],
    secret_fields: &[required("apiToken", "API token", FieldKind::Password)],
    imported_record_name: "firewall event",
    cursor_overlap_in_minutes: 10,
    ..USUAL
};

static CROWDSEC: ConnectorDefinition = ConnectorDefinition {
    provider: Provider::CrowdSec,
    title: "CrowdSec",
    vendor_name: "CrowdSec",
    product_name: "CrowdSec",
    config_fields: &[
        optional("lapiUrl", "Local API URL", FieldKind::Url),
        optional("machineId", "Machine ID", FieldKind::Text),
        optional(
            BLOCK_INDICATORS_KEY,
            "Block addresses with CrowdSec",
            FieldKind::Toggle,
        ),
        optional(
            "challengeWithCaptcha",
            "Challenge with a captcha",
            FieldKind::Toggle,
        ),
    ],
    secret_fields: &[
        optional("password", "Machine password", FieldKind::Password),
        optional("caCertificate", "CA certificate", FieldKind::Pem),
        optional("clientCertificate", "Client certificate", FieldKind::Pem),
        optional("clientKey", "Client key", FieldKind::Pem),
    ],
    cursor_overlap_in_minutes: 0,
    how_to_send_test_alert: Some("Add the connection's notification to CrowdSec as its Send alerts says, then send a test alert on the CrowdSec host: sudo cscli notifications test oneuptime"),
    ..USUAL
};

static NEUVECTOR: ConnectorDefinition = ConnectorDefinition {
    provider: Provider::NeuVector,
    title: "NeuVector",
    vendor_name: "NeuVector",
    product_name: "NeuVector",
    config_fields: &[
        optional("controllerUrl", "Controller URL", FieldKind::Url),
        optional("username", "Username", FieldKind::Text),
    ],
    secret_fields: &[
        optional("apiKey", "API key", FieldKind::Password),
        optional("password", "Password", FieldKind::Password),
        optional("caCertificate", "CA certificate", FieldKind::Pem),
    ],
    cursor_overlap_in_minutes: 0,
    how_to_send_test_alert: Some("Add the connection's JSON webhook and a Response Rule in NeuVector as its Send alerts says, then trigger a matching event in the cluster."),
    ..USUAL
};

/// Byte for byte what Google SecOps's first connector stored its events under, so a connection
/// carried over from it knows what it imported.
static GOOGLE_SECOPS: ConnectorDefinition = ConnectorDefinition {
    provider: Provider::GoogleSecOps,
    title: "Google SecOps",
    vendor_name: "Google",
    product_name: "Google SecOps",
    config_fields: &[
        required(
            "region",
            "Region",
            FieldKind::Dropdown(GOOGLE_SECOPS_REGIONS),
        ),
        required(
            "instanceResourceName",
            "Instance resource name",
            FieldKind::Text,
        ),
        optional(
            "closeAlertsWhenCaseCloses",
            "Close alerts when their case closes",
            FieldKind::Toggle,
        ),
    ],
    secret_fields: &[SERVICE_ACCOUNT_JSON],
    imported_record_name: "detection",
    ..USUAL
};

/// The regional endpoints of chronicle.googleapis.com (`GOOGLE_SECOPS_SUPPORTED_REGIONS`,
/// <https://cloud.google.com/chronicle/docs/reference/rest>).
pub const GOOGLE_SECOPS_REGIONS: &[&str] = &[
    "us",
    "eu",
    "europe",
    "africa-south1",
    "asia-east1",
    "asia-northeast1",
    "asia-northeast3",
    "asia-south1",
    "asia-southeast1",
    "asia-southeast2",
    "australia-southeast1",
    "europe-central2",
    "europe-west12",
    "europe-west2",
    "europe-west3",
    "europe-west6",
    "europe-west9",
    "me-central1",
    "me-central2",
    "me-west1",
    "northamerica-northeast2",
    "southamerica-east1",
];

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// The text of the TypeScript module `name`, which the Dashboard draws its form from.
    fn typescript(name: &str) -> Result<String, std::io::Error> {
        std::fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../../packages/Common/Types/SecurityEvent")
                .join(name),
        )
    }

    /// The first value after `name:` in `entry`, a string or a number.
    fn value_of(entry: &str, name: &str) -> Option<String> {
        let after = entry
            .split_once(&format!("\n      {name}:"))?
            .1
            .trim_start();
        Some(match after.strip_prefix('"') {
            Some(text) => text.split('"').next()?.to_owned(),
            None => after.split([',', '\n']).next()?.trim().to_owned(),
        })
    }

    /// A setting's key, its title, whether it is needed, and the choice it goes with: of which
    /// setting, what it has to be, and what that is by default.
    type Written = (String, String, bool, Option<[String; 3]>);

    /// The settings `list` holds, with the names the TypeScript gives some keys read off where they
    /// are declared.
    fn fields_of(entry: &str, list: &str, constants: &str) -> Vec<Written> {
        let Some((_, after)) = entry.split_once(&format!("\n      {list}: [")) else {
            return Vec::new();
        };
        let fields = after.split("\n      ],").next().unwrap_or("");
        let quoted = |text: &str, before: &str| {
            let (_, after) = text.split_once(before)?;
            Some(after.split('"').next()?.to_owned())
        };
        fields
            .split("\n          key: ")
            .skip(1)
            .map(|field| {
                let key = field.split(',').next().unwrap_or("").trim();
                let key = if key.starts_with('"') {
                    key.trim_matches('"').to_owned()
                } else {
                    constants
                        .split_once(&format!("export const {key}: string ="))
                        .and_then(|(_, value)| value.split('"').nth(1))
                        .unwrap_or(key)
                        .to_owned()
                };
                let title = field
                    .split_once("title: translationKey(")
                    .and_then(|(_, title)| title.split('"').nth(1))
                    .unwrap_or("")
                    .to_owned();
                let choice = quoted(field, "showWhen: { key: \"").and_then(|chosen| {
                    let value = quoted(field.split_once("showWhen:")?.1, "values: [\"")?;
                    let (_, chooser) =
                        entry.split_once(&format!("\n          key: \"{chosen}\","))?;
                    let default = quoted(chooser, "defaultValue: \"")?;
                    Some([chosen, value, default])
                });
                (key, title, field.contains("required: true"), choice)
            })
            .collect()
    }

    /// The catalog the server polls by is the one the Dashboard's form is made of.
    #[test]
    fn the_catalog_is_the_dashboards() -> TestResult {
        let source = typescript("Connectors/SecurityEventConnectorCatalog.ts")?;
        let providers = typescript("Connectors/SecurityEventConnectorProvider.ts")?;
        let constants = format!(
            "{source}{}{}",
            typescript("CrowdSec/CrowdSecConnectionSettings.ts")?,
            typescript("NeuVector/NeuVectorConnectionSettings.ts")?
        );
        let entries: Vec<&str> = source
            .split("\n      provider: SecurityEventConnectorProvider.")
            .skip(1)
            .collect();
        assert_eq!(entries.len(), Provider::ALL.len());
        for entry in entries {
            let name = entry.split(',').next().unwrap_or("");
            let stored = providers
                .split_once(&format!("  {name} = \""))
                .and_then(|(_, value)| value.split('"').next())
                .ok_or(name)?;
            let provider = Provider::parse(stored).ok_or(stored)?;
            let definition = provider.definition();
            assert_eq!(definition.provider, provider);
            let said = |name: &str| value_of(entry, name);
            assert_eq!(said("title").as_deref(), Some(definition.title));
            assert_eq!(said("vendorName").as_deref(), Some(definition.vendor_name));
            assert_eq!(
                said("productName").as_deref(),
                Some(definition.product_name)
            );
            assert_eq!(
                said("importedRecordName").as_deref(),
                Some(definition.imported_record_name),
                "{stored}"
            );
            assert_eq!(
                said("defaultPollIntervalInMinutes"),
                Some(definition.default_poll_interval_in_minutes.to_string())
            );
            assert_eq!(
                said("cursorOverlapInMinutes"),
                Some(definition.cursor_overlap_in_minutes.to_string()),
                "{stored}"
            );
            let sweep = definition.late_sweep.map(|sweep| {
                format!(
                    "{{ everyMinutes: {}, lookBackMinutes: {} }}",
                    sweep.every_minutes, sweep.look_back_minutes
                )
            });
            assert_eq!(
                sweep.is_some_and(|sweep| entry.contains(&format!("\n      lateSweep: {sweep},"))),
                entry.contains("\n      lateSweep:"),
                "{stored}"
            );
            assert_eq!(
                said("howToSendTestAlert").as_deref(),
                definition.how_to_send_test_alert
            );
            assert_eq!(
                said("alertsArePushed").as_deref() == Some("true"),
                definition.alerts_are_pushed()
            );
            for (list, fields) in [
                ("configFields", definition.config_fields),
                ("secretFields", definition.secret_fields),
            ] {
                let here: Vec<Written> = fields
                    .iter()
                    .map(|field| {
                        let choice = field
                            .only_when
                            .map(|only| [only.key, only.value, only.default].map(str::to_owned));
                        let (key, title) = (field.key.to_owned(), field.title.to_owned());
                        (key, title, field.required, choice)
                    })
                    .collect();
                assert_eq!(here, fields_of(entry, list, &constants), "{stored} {list}");
            }
        }
        let regions: Vec<String> = typescript("GoogleSecOpsRegion.ts")?
            .split('"')
            .skip(1)
            .step_by(2)
            .map(str::to_owned)
            .collect();
        assert_eq!(regions, GOOGLE_SECOPS_REGIONS);
        Ok(())
    }

    /// A normalizer names its product as the product's events are stored.
    #[test]
    fn each_normalizer_names_its_product_as_the_catalog_does() {
        use ou_security::connector_normalizers::{crowdsec, crowdstrike_falcon, neuvector, okta};
        for (provider, vendor, product) in [
            (
                Provider::OktaSystemLog,
                okta::VENDOR_NAME,
                okta::PRODUCT_NAME,
            ),
            (
                Provider::CrowdStrikeFalcon,
                crowdstrike_falcon::VENDOR_NAME,
                crowdstrike_falcon::PRODUCT_NAME,
            ),
            (
                Provider::CrowdSec,
                crowdsec::VENDOR_NAME,
                crowdsec::PRODUCT_NAME,
            ),
            (
                Provider::NeuVector,
                neuvector::VENDOR_NAME,
                neuvector::PRODUCT_NAME,
            ),
        ] {
            let definition = provider.definition();
            assert_eq!(
                (definition.vendor_name, definition.product_name),
                (vendor, product)
            );
        }
    }

    #[test]
    fn provider_display_and_catalog_definitions_cover_every_provider() {
        for provider in Provider::ALL {
            assert_eq!(provider.to_string(), provider.as_str());
            let def = provider.definition();
            assert_eq!(def.provider, provider);
            assert!(!def.title.is_empty());
        }
    }
}
