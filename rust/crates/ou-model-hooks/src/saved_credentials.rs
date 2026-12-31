//! A saved credential is sent only to the address it was entered for.
//!
//! Each setting that keeps a credential beside an address is a [`Setting`] here: it names which
//! of its fields are the address, and which credentials are sent there. A change of the address
//! asks for each of those credentials that it neither gives nor takes away. The same address in
//! another spelling is no change.
//!
//! A setting that is kept in columns is held to this by a hook ([`register`]). One that keeps its
//! settings and its credentials in a document each is held to it where the two are merged, for a
//! save and for a test alike ([`Setting::check_documents`]).

use crate::js;
use async_trait::async_trait;
use ou_config::each_once;
use ou_db_pg::{
    unwrap_typed_wire_scalar, DbError, HookContext, HookRegistryError, ModelHooks, OnUpdate,
    PgHookRegistry, PgRow, UpdateBy,
};
use ou_security_connectors::catalog::ConnectorField;
use serde_json::{json, Map, Value};
use std::sync::Arc;
use url::Url;

type Object = Map<String, Value>;

/// Where an MCP server's headers name the Runner it is reached through. It is no header.
pub const RUNNER_PROXY_KEY: &str = "_oneuptimeRunnerProxy";

/// The credentials that are no secret.
const CERTIFICATES: [&str; 2] = ["caCertificate", "clientCertificate"];

/// What a part of an address is, and so which spellings of it are the same.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Part {
    Url,
    Host,
    Port,
    /// A name, such as a tenant's, and the one that is meant where none is given.
    Name(&'static str),
    /// The Runner an MCP server is reached through, and what it reaches there.
    Runner,
}

/// A part of an address, and the field that holds it.
#[derive(Debug, Clone, Copy)]
struct Address {
    field: &'static str,
    part: Part,
}

const fn url(field: &'static str) -> Address {
    let part = Part::Url;
    Address { field, part }
}

const fn host(field: &'static str) -> Address {
    let part = Part::Host;
    Address { field, part }
}

const fn port(field: &'static str) -> Address {
    let part = Part::Port;
    Address { field, part }
}

const fn name(field: &'static str) -> Address {
    name_or("", field)
}

/// A name that is `usual` where none is given.
const fn name_or(usual: &'static str, field: &'static str) -> Address {
    let part = Part::Name(usual);
    Address { field, part }
}

/// The credentials that are sent to an address.
#[derive(Debug, Clone, Copy)]
enum Credentials {
    /// These columns, each with what the forms call it.
    Columns(&'static [(&'static str, &'static str)]),
    /// Every one of the document that holds the setting's credentials, but a certificate.
    Document,
}

impl Credentials {
    fn columns(&self) -> &'static [(&'static str, &'static str)] {
        match self {
            Self::Columns(columns) => columns,
            Self::Document => &[],
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct Binding {
    address: &'static [Address],
    credentials: Credentials,
}

/// A setting that keeps credentials beside the address they are sent to.
#[derive(Debug, Clone, Copy)]
pub struct Setting {
    table: &'static str,
    bindings: &'static [Binding],
}

const DATA_SOURCE: Setting = Setting {
    table: "DataSource",
    bindings: &[Binding {
        address: &[
            name("dataSourceType"),
            url("url"),
            host("databaseHost"),
            port("databasePort"),
        ],
        credentials: Credentials::Columns(&[
            ("password", "password"),
            ("apiToken", "API token"),
            ("customHeaders", "custom headers"),
        ]),
    }],
};

const DATA_BI_CONNECTION: Setting = Setting {
    table: "DataBiConnection",
    bindings: &[Binding {
        address: &[url("baseUrl")],
        credentials: Credentials::Columns(&[("credentials", "credentials")]),
    }],
};

const THREAT_INTEL_FEED: Setting = Setting {
    table: "ThreatIntelFeed",
    bindings: &[Binding {
        address: &[url("apiRootUrl"), url("listUrl")],
        credentials: Credentials::Columns(&[
            ("apiToken", "API token"),
            ("basicAuthPassword", "basic auth password"),
        ]),
    }],
};

/// The other senders of a project's email are reached at their makers' own addresses.
const PROJECT_SMTP_CONFIG: Setting = Setting {
    table: "ProjectSMTPConfig",
    bindings: &[
        Binding {
            address: &[host("hostname"), port("port")],
            credentials: Credentials::Columns(&[
                ("password", "password"),
                ("clientSecret", "client secret"),
            ]),
        },
        Binding {
            address: &[url("tokenUrl")],
            credentials: Credentials::Columns(&[("clientSecret", "client secret")]),
        },
    ],
};

const EXTERNAL_MCP_SERVER: Setting = Setting {
    table: "ExternalMcpServer",
    bindings: &[
        Binding {
            address: &[
                url("url"),
                Address {
                    field: "headers",
                    part: Part::Runner,
                },
            ],
            credentials: Credentials::Columns(&[
                ("bearerToken", "bearer token"),
                ("headers", "headers"),
                ("oauthClientSecret", "client secret"),
            ]),
        },
        Binding {
            address: &[url("oauthTokenUrl")],
            credentials: Credentials::Columns(&[("oauthClientSecret", "client secret")]),
        },
    ],
};

const WORKFLOW_VARIABLE: Setting = Setting {
    table: "WorkflowVariable",
    bindings: &[Binding {
        address: &[url("oauthTokenUrl")],
        credentials: Credentials::Columns(&[
            ("oauthClientSecret", "client secret"),
            ("oauthRefreshToken", "refresh token"),
        ]),
    }],
};

const LLM_PROVIDER: Setting = Setting {
    table: "LlmProvider",
    bindings: &[Binding {
        address: &[url("baseUrl")],
        credentials: Credentials::Columns(&[("apiKey", "API key")]),
    }],
};

const NETWORK_DEVICE: Setting = Setting {
    table: "NetworkDevice",
    bindings: &[Binding {
        // SNMP is asked of the hostname alone: `dnsName` is a name, and `otherAddresses` tell whose
        // flows, traps and logs come in.
        address: &[host("hostname"), port("snmpPort")],
        credentials: Credentials::Columns(&[
            ("snmpCommunityString", "SNMP community string"),
            ("snmpV3Auth", "SNMPv3 auth"),
            ("snmpV3AuthKey", "SNMPv3 auth key"),
            ("snmpV3PrivKey", "SNMPv3 privacy key"),
        ]),
    }],
};

const NETWORK_DEVICE_DISCOVERY_SCAN: Setting = Setting {
    table: "NetworkDeviceDiscoveryScan",
    bindings: &[Binding {
        address: &[name("cidr"), port("snmpPort")],
        credentials: Credentials::Columns(&[
            ("snmpCommunityString", "SNMP community string"),
            ("snmpConfigs", "SNMP configs"),
            ("snmpV3AuthKey", "SNMPv3 auth key"),
            ("snmpV3PrivKey", "SNMPv3 privacy key"),
        ]),
    }],
};

const OIDC_BINDINGS: &[Binding] = &[Binding {
    address: &[url("discoveryURL"), url("issuerURL")],
    credentials: Credentials::Columns(&[("clientSecret", "client secret")]),
}];

const PROJECT_OIDC: Setting = Setting {
    table: "ProjectOIDC",
    bindings: OIDC_BINDINGS,
};

const DASHBOARD_OIDC: Setting = Setting {
    table: "DashboardOIDC",
    bindings: OIDC_BINDINGS,
};

const FORM_OIDC: Setting = Setting {
    table: "FormOIDC",
    bindings: OIDC_BINDINGS,
};

const STATUS_PAGE_OIDC: Setting = Setting {
    table: "StatusPageOIDC",
    bindings: OIDC_BINDINGS,
};

/// The cloud a Microsoft tenant is in.
const CLOUD: Address = name_or("public", "cloud");

pub const SECURITY_EVENT_CONNECTION: Setting = Setting {
    table: "SecurityEventConnection",
    bindings: &[Binding {
        address: &[
            url("url"),
            url("kibanaUrl"),
            url("orgUrl"),
            url("lapiUrl"),
            url("controllerUrl"),
            name("tenantId"),
            CLOUD,
            name("region"),
            name("accountId"),
            name("instanceResourceName"),
        ],
        credentials: Credentials::Document,
    }],
};

pub const SECURITY_EVENT_DESTINATION: Setting = Setting {
    table: "SecurityEventDestination",
    bindings: &[Binding {
        address: &[
            url("hecUrl"),
            url("elasticsearchUrl"),
            url("logsIngestionEndpoint"),
            name("tenantId"),
            CLOUD,
            name("region"),
            name("instanceResourceName"),
        ],
        credentials: Credentials::Document,
    }],
};

pub(crate) const BACKUP_SETTING: Setting = Setting {
    table: "BackupSetting",
    bindings: &[Binding {
        address: &[
            // Neither the bucket nor the container: another one is on the same server.
            url("endpoint"),
            name("region"),
            name("accountName"),
            CLOUD,
        ],
        credentials: Credentials::Document,
    }],
};

pub(crate) const AUDIT_LOG_EXPORT: Setting = Setting {
    table: "AuditLogExport",
    bindings: &[Binding {
        address: &[
            url("url"),
            url("endpoint"),
            host("host"),
            port("port"),
            name("accountName"),
            CLOUD,
        ],
        credentials: Credentials::Document,
    }],
};

pub const CLOUD_CONNECTION: Setting = Setting {
    table: "CloudConnection",
    bindings: &[Binding {
        address: &[name("tenantId"), CLOUD],
        credentials: Credentials::Document,
    }],
};

pub const LLM_OBSERVABILITY_CONNECTION: Setting = Setting {
    table: "LlmObservabilityConnection",
    bindings: &[Binding {
        address: &[name("tenantId"), CLOUD],
        credentials: Credentials::Document,
    }],
};

pub const VIDEO_CALL_CONNECTION: Setting = Setting {
    table: "VideoCallConnection",
    bindings: &[Binding {
        address: &[name("tenantId"), name("accountId")],
        credentials: Credentials::Document,
    }],
};

/// A connection keeps its tenant: the region of a Workspace ONE sign-in is all that changes.
pub const DEVICE_MANAGEMENT_CONNECTION: Setting = Setting {
    table: "DeviceManagementConnection",
    bindings: &[Binding {
        address: &[name_or("na", "region")],
        credentials: Credentials::Document,
    }],
};

pub const PROJECT_CALL_SMS_CONFIG: Setting = Setting {
    table: "ProjectCallSMSConfig",
    bindings: &[Binding {
        address: &[
            url("url"),
            url("callUrl"),
            url("tokenUrl"),
            url("gatewayUrl"),
            url("endpoint"),
            url("cognitiveServicesEndpoint"),
            host("host"),
            port("port"),
            host("sipPbxHost"),
            port("sipPbxPort"),
        ],
        credentials: Credentials::Document,
    }],
};

/// The settings that are kept in columns.
const IN_COLUMNS: [Setting; 13] = [
    DATA_SOURCE,
    DATA_BI_CONNECTION,
    THREAT_INTEL_FEED,
    PROJECT_SMTP_CONFIG,
    EXTERNAL_MCP_SERVER,
    WORKFLOW_VARIABLE,
    LLM_PROVIDER,
    NETWORK_DEVICE,
    NETWORK_DEVICE_DISCOVERY_SCAN,
    PROJECT_OIDC,
    DASHBOARD_OIDC,
    FORM_OIDC,
    STATUS_PAGE_OIDC,
];

/// `value` as text without the spaces around it; none where there is nothing.
fn text_of(value: Option<&Value>) -> String {
    let value = value.map(|value| unwrap_typed_wire_scalar(value).unwrap_or_default());
    match value {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(text)) => js::trim(&text).to_string(),
        Some(other) => other.to_string(),
    }
}

/// A URL in its one spelling: the host name in small letters, no usual port, no slash at the end.
/// What follows a `#` is never sent.
fn read_url(text: &str) -> String {
    let Ok(mut url) = Url::parse(text) else {
        return text.trim_end_matches('/').to_string();
    };
    url.set_fragment(None);
    let path = url.path().trim_end_matches('/').to_string();
    url.set_path(&path);
    url.to_string()
}

fn read_host(text: &str) -> String {
    let host = text.trim_matches(['[', ']']).trim_end_matches('.');
    host.to_lowercase()
}

/// The Runner `headers` name, where the server is not reached directly.
fn read_runner(headers: Option<&Value>) -> Value {
    let parsed = headers
        .and_then(Value::as_str)
        .and_then(|text| serde_json::from_str::<Value>(text).ok());
    let headers = parsed.as_ref().or(headers);
    let Some(runner) = headers.and_then(|headers| headers.get(RUNNER_PROXY_KEY)) else {
        return Value::Null;
    };
    json!([
        text_of(runner.get("runnerId")).to_lowercase(),
        runner.get("transportMode"),
        read_url(&text_of(runner.get("targetUrl"))),
        runner.get("stdio"),
    ])
}

impl Address {
    /// What `settings` say of it, in one spelling; `null` where they name none.
    fn read(&self, settings: &Object) -> Value {
        let given = settings.get(self.field);
        let text = text_of(given);
        let read = match self.part {
            Part::Url => read_url(&text),
            Part::Host => read_host(&text),
            Part::Port => text,
            Part::Name(usual) if text.is_empty() => usual.to_string(),
            Part::Name(_) => text.to_lowercase(),
            Part::Runner => return read_runner(given),
        };
        match read.is_empty() {
            true => Value::Null,
            false => Value::String(read),
        }
    }

    /// Whether `changed` settings name another than the `saved` ones. One that is taken away is
    /// sent nothing, except a port (which falls back to the usual port) or a Runner proxy
    /// (removing `_oneuptimeRunnerProxy` switches requests from the Runner to direct `url`).
    fn is_moved(&self, saved: &Object, changed: &Object) -> bool {
        let (was, is) = (self.read(saved), self.read(changed));
        was != is && (!is.is_null() || matches!(self.part, Part::Port | Part::Runner))
    }
}

/// The settings of an SNMP config that are secret.
const SNMP_SECRETS: [&str; 4] = [
    "snmpCommunityString",
    "snmpV3AuthKey",
    "snmpV3PrivKey",
    "snmpV3Auth",
];

/// Whether there is a credential in `value`.
fn is_filled(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::String(text)) => !matches!(js::trim(text), "" | "{}"),
        Some(Value::Object(entries)) => entries.keys().any(|key| key != RUNNER_PROXY_KEY),
        // A scan's SNMP configs: one that names a version and no secret holds none.
        Some(Value::Array(entries)) => entries.iter().any(|entry| match entry {
            Value::Object(config) => SNMP_SECRETS.iter().any(|key| is_filled(config.get(*key))),
            entry => is_filled(Some(entry)),
        }),
        Some(_) => true,
    }
}

/// Whether a column value sent in an update payload replaces or explicitly clears (`Value::Null`)
/// a stored credential, rather than omitting it or passing an empty/whitespace string (or typed
/// wire wrapper with an empty string) that `PgService::protect_write_columns` strips while
/// keeping the existing encrypted credential in PostgreSQL.
fn replaces_or_clears_column(value: Option<&Value>) -> bool {
    let Some(value) = value else {
        return false;
    };
    let unwrapped = unwrap_typed_wire_scalar(value).unwrap_or_else(|_| value.clone());
    match unwrapped {
        Value::Null => true,
        Value::String(text) => !js::trim(&text).is_empty(),
        Value::Object(entries)
            if entries.contains_key("_type") && entries.contains_key("value") =>
        {
            match entries.get("value") {
                Some(Value::Null) => true,
                Some(Value::String(text)) => !js::trim(text).is_empty(),
                _ => false,
            }
        }
        _ => true,
    }
}

/// What a form calls a credential, as a sentence says it: `API Token` is `API token` there.
fn in_a_sentence(title: &str) -> String {
    let is_a_name = |word: &str| word.chars().skip(1).any(char::is_uppercase);
    let words = title.split(' ').map(|word| match is_a_name(word) {
        true => word.to_string(),
        false => word.to_lowercase(),
    });
    words.collect::<Vec<_>>().join(" ")
}

/// What the form calls the credential `key`, one of `fields`.
pub fn title_of(fields: &[ConnectorField], key: &str) -> Option<&'static str> {
    let field = fields.iter().find(|field| field.key == key);
    field.map(|field| field.title)
}

/// Asks for the credentials `names` again, where there are any.
fn ask_for(names: impl IntoIterator<Item = String>) -> Result<(), String> {
    let names = each_once(names);
    let Some((last, others)) = names.split_last() else {
        return Ok(());
    };
    let why = match names.as_slice() {
        [name] if !name.ends_with('s') => {
            format!("a saved {name} is only sent to the address it was entered for")
        }
        [name] => format!("saved {name} are only sent to the address they were entered for"),
        _ => "saved credentials are only sent to the address they were entered for".to_string(),
    };
    let others: String = others.iter().map(|name| format!("{name}, the ")).collect();
    let others = match others.strip_suffix(", the ") {
        Some(others) => format!("{others} and the "),
        None => others,
    };
    Err(format!("Enter the {others}{last} again: {why}."))
}

impl Setting {
    /// The bindings whose address `changed` settings move away from the `saved` one.
    fn moved(&self, saved: &Object, changed: &Object) -> Vec<&'static Binding> {
        let is_moved = |binding: &&'static Binding| {
            let mut address = binding.address.iter();
            address.any(|part| part.is_moved(saved, changed))
        };
        self.bindings.iter().filter(is_moved).collect()
    }

    /// Refuses a change that takes a setting from the `saved` settings to the `changed` ones, at
    /// another address, and leaves it `credentials` that are not among those `given` with the
    /// change. `title_of` says what the form calls a credential.
    ///
    /// # Errors
    ///
    /// Which credentials to enter again, for the person who changes the setting.
    pub fn check_documents(
        &self,
        (saved, changed): (&Object, &Object),
        (credentials, given): (&Object, &Object),
        title_of: impl Fn(&str) -> Option<&'static str>,
    ) -> Result<(), String> {
        if self.moved(saved, changed).is_empty() {
            return Ok(());
        }
        let kept = credentials.iter().filter(|(key, value)| {
            !CERTIFICATES.contains(&key.as_str())
                && is_filled(Some(value))
                && !is_filled(given.get(*key))
        });
        ask_for(kept.map(|(key, _)| title_of(key).map_or_else(|| key.clone(), in_a_sentence)))
    }

    /// The same for a setting that is kept in columns, `row` with `data` written over it.
    ///
    /// A column only satisfies the re-entry requirement when `data` explicitly clears it
    /// (`Value::Null`) or provides a non-empty replacement that `PgService::protect_write_columns`
    /// will actually write rather than silently dropping as `""`.
    fn check_columns(&self, row: &PgRow, data: &PgRow) -> Result<(), String> {
        let mut changed = row.clone();
        changed.extend(data.clone());
        let moved = self.moved(row, &changed).into_iter();
        let kept = moved
            .flat_map(|binding| binding.credentials.columns())
            .filter(|(column, _)| {
                !replaces_or_clears_column(data.get(*column)) && is_filled(row.get(*column))
            });
        ask_for(kept.map(|(_, name)| name.to_string()))
    }

    fn is_address(&self, field: &str) -> bool {
        let mut address = self.bindings.iter().flat_map(|binding| binding.address);
        address.any(|part| part.field == field)
    }

    /// The columns [`Setting::check_columns`] reads of a saved row.
    fn columns(&self) -> Object {
        let address = self.bindings.iter().flat_map(|binding| binding.address);
        let credentials = self
            .bindings
            .iter()
            .flat_map(|binding| binding.credentials.columns());
        address
            .map(|part| part.field)
            .chain(credentials.map(|(column, _)| *column))
            .chain(["_id"])
            .map(|column| (column.to_string(), json!(true)))
            .collect()
    }
}

/// Holds the updates of a setting that is kept in columns to its rule.
#[derive(Debug)]
struct SavedCredentialHooks(Setting);

#[async_trait]
impl ModelHooks for SavedCredentialHooks {
    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let Self(setting) = self;
        if update_by.data.keys().any(|field| setting.is_address(field)) {
            let rows = ctx
                .service
                .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &setting.columns())
                .await?;
            for row in &rows {
                setting
                    .check_columns(row, &update_by.data)
                    .map_err(DbError::BadData)?;
            }
        }
        Ok(OnUpdate::new(update_by))
    }
}

/// The tables whose updates [`register`] holds to the rule.
#[cfg(test)]
pub(crate) fn tables() -> impl Iterator<Item = &'static str> {
    IN_COLUMNS.iter().map(|setting| setting.table)
}

/// Registers the rule of the settings that are kept in columns, after each table's own hooks:
/// they have put what is sent into the form it is stored in, and taken out what changes nothing.
pub(crate) fn register(registry: &mut PgHookRegistry) -> Result<(), HookRegistryError> {
    for setting in IN_COLUMNS {
        registry.register_additional(setting.table, Arc::new(SavedCredentialHooks(setting)))?;
    }
    Ok(())
}

#[cfg(test)]
#[path = "saved_credentials_tests.rs"]
mod tests;
