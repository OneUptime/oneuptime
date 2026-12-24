//! Where an audit log is exported to, as a save checks and keeps it (`AuditLogExportSettingsUtil`,
//! `AuditLogExportDestinationCatalog`): the settings and credentials each destination has, then
//! its own rules, each refused with a sentence naming the field.

use crate::js;
use crate::line_items::read_date;
use crate::saved_credentials::{title_of, AUDIT_LOG_EXPORT};
use crate::storage_names::{
    check_folder, has_control_or_space, is_amazon_s3_bucket, is_azure_access_key, is_azure_account,
    is_azure_container, is_cloud_storage_bucket, is_region, is_s3_compatible_bucket, is_sas_token,
};
use chrono::{DateTime, TimeDelta, Utc};
use ou_db_pg::{DbError, PgRow};
use ou_security_connectors::catalog::{ConnectorField, FieldKind};
use ou_security_connectors::google::ServiceAccount;
use ou_security_connectors::settings::{merge_secret_values, parse_json_object, validate_fields};
use serde_json::{Map, Value};
use std::fmt;
use url::Url;

/// The version of the records a new export sends (`AUDIT_LOG_EXPORT_SCHEMA_VERSION`).
pub const NEWEST_RECORD_VERSION: u8 = 3;

/// How far a browser's clock may be ahead of the server's.
const CLOCK_SKEW: TimeDelta = TimeDelta::minutes(5);

const SHORTEST_SIGNING_SECRET: usize = 8;

/// The settings that are a number: each its key, its title, and the least and the most it may be.
const NUMBERS: [(&str, &str, f64, f64); 2] = [
    ("port", "Port", 1.0, 65_535.0),
    ("maxMessageSize", "Maximum message size", 1024.0, 65_507.0),
];

const fn needed(key: &'static str, title: &'static str, kind: FieldKind) -> ConnectorField {
    ConnectorField {
        key,
        title,
        kind,
        required: true,
    }
}

/// One an export can do without, or that has a default.
const fn optional(key: &'static str, title: &'static str, kind: FieldKind) -> ConnectorField {
    ConnectorField {
        required: false,
        ..needed(key, title, kind)
    }
}

const BUCKET: ConnectorField = needed("bucket", "Bucket", FieldKind::Text);
const REGION: ConnectorField = optional("region", "Region", FieldKind::Text);
const ACCESS_KEY_ID: ConnectorField = needed("accessKeyId", "Access key ID", FieldKind::Text);
const FOLDER: ConnectorField = optional("folder", "Folder", FieldKind::Text);
const SECRET_ACCESS_KEY: ConnectorField =
    needed("secretAccessKey", "Secret access key", FieldKind::Password);

/// One of the places an audit log is exported to (`AuditLogExportDestinationDefinition`).
struct Destination {
    /// Its `destinationType`.
    kind: &'static str,
    title: &'static str,
    config: &'static [ConnectorField],
    secrets: &'static [ConnectorField],
}

const DESTINATIONS: [Destination; 6] = [
    Destination {
        kind: "s3",
        title: "Amazon S3",
        config: &[BUCKET, REGION, ACCESS_KEY_ID, FOLDER],
        secrets: &[SECRET_ACCESS_KEY],
    },
    Destination {
        kind: "s3-compatible",
        title: "S3-compatible storage",
        config: &[
            needed("endpoint", "Endpoint", FieldKind::Url),
            BUCKET,
            REGION,
            ACCESS_KEY_ID,
            FOLDER,
        ],
        secrets: &[SECRET_ACCESS_KEY],
    },
    Destination {
        kind: "google-cloud-storage",
        title: "Google Cloud Storage",
        config: &[BUCKET, FOLDER],
        secrets: &[needed(
            "serviceAccountJson",
            "Service account key",
            FieldKind::Json,
        )],
    },
    Destination {
        kind: "azure-blob-storage",
        title: "Azure Blob Storage",
        config: &[
            needed("accountName", "Storage account", FieldKind::Text),
            needed("container", "Container", FieldKind::Text),
            optional(
                "authentication",
                "Sign in with",
                FieldKind::Dropdown(&["sas", "access-key"]),
            ),
            optional(
                "cloud",
                "Cloud",
                FieldKind::Dropdown(&["public", "usgov", "china"]),
            ),
            FOLDER,
        ],
        secrets: &[
            needed("sasToken", "SAS token", FieldKind::Password),
            needed("accountKey", "Access key", FieldKind::Password),
        ],
    },
    Destination {
        kind: "webhook",
        title: "Webhook",
        config: &[
            needed("url", "URL", FieldKind::Url),
            optional(
                "bodyFormat",
                "Body format",
                FieldKind::Dropdown(&["json-array", "ndjson"]),
            ),
            optional("headerName", "Header name", FieldKind::Text),
        ],
        secrets: &[
            optional("headerValue", "Credential", FieldKind::Password),
            optional("signingSecret", "Signing secret", FieldKind::Password),
        ],
    },
    Destination {
        kind: "syslog",
        title: "Syslog",
        config: &[
            needed("host", "Host", FieldKind::Text),
            optional("port", "Port", FieldKind::Text),
            optional(
                "protocol",
                "Protocol",
                FieldKind::Dropdown(&["tls", "tcp", "udp"]),
            ),
            optional(
                "framing",
                "Framing",
                FieldKind::Dropdown(&["octet-counting", "newline"]),
            ),
            optional("maxMessageSize", "Maximum message size", FieldKind::Text),
            optional("caCertificate", "CA certificate", FieldKind::Text),
        ],
        secrets: &[],
    },
];

fn refused(message: impl Into<String>) -> DbError {
    DbError::BadData(message.into())
}

/// The setting `key`, as text; the default a choice has when nothing is chosen.
fn setting(config: &PgRow, key: &str) -> String {
    let default = match key {
        "authentication" => "sas",
        "protocol" => "tls",
        _ => "",
    };
    config
        .get(key)
        .map_or_else(|| default.to_string(), js::to_string)
}

/// Whether the form asks for `key` with what is chosen (`showWhen`).
fn is_asked_for(key: &str, config: &PgRow) -> bool {
    let signs_in_with = setting(config, "authentication");
    let protocol = setting(config, "protocol");
    match key {
        "sasToken" => signs_in_with == "sas",
        "accountKey" => signs_in_with == "access-key",
        "framing" => matches!(protocol.as_str(), "tls" | "tcp"),
        "maxMessageSize" => protocol == "udp",
        "caCertificate" => protocol == "tls",
        _ => true,
    }
}

/// What a save keeps of what is sent (`normalize`): text without the spaces around it, no empty
/// value, and nothing the choices made do not ask for.
fn kept(sent: &PgRow) -> PgRow {
    let holds = sent.iter().filter_map(|(key, value)| {
        let value = match value {
            Value::Null => return None,
            Value::String(text) => match js::trim(text) {
                "" => return None,
                text => Value::String(text.to_string()),
            },
            value => value.clone(),
        };
        Some((key.clone(), value))
    });
    holds.collect()
}

fn asked_for(fields: &[ConnectorField], config: &PgRow) -> Vec<ConnectorField> {
    let is_asked = |field: &&ConnectorField| is_asked_for(field.key, config);
    fields.iter().filter(is_asked).copied().collect()
}

/// Where an export goes and how OneUptime signs in there, as it is stored
/// (`AuditLogExportSettings`).
pub struct ExportSettings {
    /// What is no secret.
    pub config: PgRow,
    /// Its credentials.
    pub secrets: PgRow,
}

impl fmt::Debug for ExportSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ExportSettings")
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

impl ExportSettings {
    /// What the new `export` is saved with.
    ///
    /// # Errors
    ///
    /// What an export cannot run with.
    pub fn of_new(export: &PgRow) -> Result<Self, DbError> {
        let destination = destination_of(export)?;
        let config = object_in(export, "config", "Configuration")?;
        let secrets = object_in(export, "secrets", "Credentials")?;
        Self::checked(destination, &config, &secrets)
    }

    /// What `stored` becomes with what is `written` over it. Settings are sent whole; a
    /// credential that is not sent, or sent empty, stays, and `null` takes it away.
    ///
    /// # Errors
    ///
    /// What an export cannot run with.
    pub fn of_changed(stored: &PgRow, written: &PgRow) -> Result<Self, DbError> {
        let destination = destination_of(stored)?;
        let with_config = if written.contains_key("config") {
            written
        } else {
            stored
        };
        let config = object_in(with_config, "config", "Configuration")?;
        let given = object_in(written, "secrets", "Credentials")?;
        let secrets = merge_secret_values(
            destination.title,
            destination.secrets,
            &object_in(stored, "secrets", "Credentials")?,
            &given,
        )
        .map_err(DbError::BadData)?;
        let settings = Self::checked(destination, &config, &secrets)?;
        let was_at = object_in(stored, "config", "Configuration")?;
        AUDIT_LOG_EXPORT
            .check_documents(
                (&was_at, &settings.config),
                (&settings.secrets, &given),
                |key| title_of(destination.secrets, key),
            )
            .map_err(DbError::BadData)?;
        Ok(settings)
    }

    fn checked(
        destination: &Destination,
        config: &PgRow,
        secrets: &PgRow,
    ) -> Result<Self, DbError> {
        let (sent, mut secrets) = (kept(config), kept(secrets));
        let mut config = sent.clone();
        // One the destination does not have stays, to be refused by its name.
        let stays = |fields: &[ConnectorField], key: &str| {
            is_asked_for(key, &sent) || fields.iter().all(|field| field.key != key)
        };
        config.retain(|key, _| stays(destination.config, key));
        secrets.retain(|key, _| stays(destination.secrets, key));
        let check = |fields: &[ConnectorField], values: &PgRow, label: &str| {
            let fields = asked_for(fields, &sent);
            validate_fields(destination.title, &fields, values, label, true)
                .map_err(DbError::BadData)
        };
        check(destination.config, &config, "Configuration")?;
        check_numbers(&config)?;
        check(destination.secrets, &secrets, "Credentials")?;
        let settings = Self { config, secrets };
        check_folder(&setting(&settings.config, "folder"))?;
        settings
            .problem(destination)
            .map_or(Ok(settings), |problem| Err(refused(problem)))
    }

    fn secret(&self, key: &str) -> &str {
        let secret = self.secrets.get(key).and_then(Value::as_str);
        secret.unwrap_or_default()
    }

    /// What is wrong by the destination's own rules (`validateDestinationRules`).
    fn problem(&self, destination: &Destination) -> Option<String> {
        let read = |key: &str| setting(&self.config, key);
        let problem = match destination.kind {
            "s3" if !is_amazon_s3_bucket(&read("bucket")) => "Bucket must be an S3 bucket name: 3 to 63 lowercase letters, digits, dots and hyphens, starting and ending with a letter or digit.",
            "s3-compatible" if !is_s3_compatible_bucket(&read("bucket")) => "Bucket must be a bucket name, without slashes or spaces.",
            "s3" | "s3-compatible" => return self.access_problem(),
            "google-cloud-storage" if !is_cloud_storage_bucket(&read("bucket")) => "Bucket must be a Cloud Storage bucket name: 3 to 63 lowercase letters, digits, hyphens, underscores and dots, starting and ending with a letter or digit.",
            "google-cloud-storage" => {
                let account = ServiceAccount::read(self.secret("serviceAccountJson"));
                return account.err().map(|error| error.message().to_string());
            }
            "azure-blob-storage" if !is_azure_account(&read("accountName")) => "Storage account must be the account's name: 3 to 24 lowercase letters and digits.",
            "azure-blob-storage" if !is_azure_container(&read("container")) => "Container must be a container name: 3 to 63 lowercase letters, digits and hyphens, starting and ending with a letter or digit.",
            "azure-blob-storage" => match (self.secret("sasToken"), self.secret("accountKey")) {
                ("", key) if !is_azure_access_key(key) => "Access key must be one of the storage account's access keys, as the portal shows it.",
                (token, "") if !is_sas_token(token) => "SAS token must be a shared access signature, such as sv=...&sp=cw&...&sig=... - copy it from the storage account's Shared access signature page.",
                _ => return None,
            },
            "webhook" => return self.webhook_problem(),
            "syslog" if !is_host(&read("host")) => "Host must be a host name or an IP address, without a scheme or a port, such as syslog.example.com.",
            "syslog" => {
                let certificate = read("caCertificate");
                if certificate.is_empty() || certificate.contains("-----BEGIN CERTIFICATE-----") {
                    return None;
                }
                "CA certificate must be a PEM certificate, starting with -----BEGIN CERTIFICATE-----."
            }
            _ => return None,
        };
        Some(problem.to_string())
    }

    fn access_problem(&self) -> Option<String> {
        let read = |key: &str| setting(&self.config, key);
        let (region, key_id) = (read("region"), read("accessKeyId"));
        let holds = |part: Option<&str>| part.is_some_and(|part| !part.is_empty());
        let has_more_than_address = Url::parse(&read("endpoint"))
            .is_ok_and(|endpoint| holds(endpoint.query()) || holds(endpoint.fragment()));
        let problem = if !region.is_empty() && !is_region(&region) {
            "Region must be a region name such as us-east-1: letters, digits and hyphens."
        } else if js::length(&key_id) > 128 || has_control_or_space(&key_id) {
            "Access key ID must be the key's ID, without spaces."
        } else if has_more_than_address {
            "Endpoint must be the storage's address without a query or a fragment, such as https://minio.example.com:9000."
        } else {
            return None;
        };
        Some(problem.to_string())
    }

    fn webhook_problem(&self) -> Option<String> {
        let header = setting(&self.config, "headerName");
        if !header.is_empty() && !is_header_name(&header) {
            return Some("Header name must be a header name such as Authorization or X-Api-Key: letters, digits and hyphens.".to_string());
        }
        let is_control = |byte: u8| byte < 32 || byte == 127;
        if self.secret("headerValue").bytes().any(is_control) {
            return Some("Credential cannot hold a line break or a control character.".to_string());
        }
        let secret = js::length(self.secret("signingSecret"));
        (secret > 0 && secret < SHORTEST_SIGNING_SECRET).then(|| {
            format!("Signing secret must be at least {SHORTEST_SIGNING_SECRET} characters long.")
        })
    }

    /// Puts them into the columns they are stored in.
    pub fn write_to(self, data: &mut PgRow) {
        let secrets = match self.secrets.is_empty() {
            true => Value::Null,
            false => Value::String(Value::Object(self.secrets).to_string()),
        };
        data.insert("config".to_string(), Value::Object(self.config));
        data.insert("secrets".to_string(), secrets);
    }
}

fn destination_of(export: &PgRow) -> Result<&'static Destination, DbError> {
    let kind = export.get("destinationType").and_then(Value::as_str);
    DESTINATIONS
        .iter()
        .find(|destination| kind == Some(destination.kind))
        .ok_or_else(|| {
            refused("Destination must be one of: Amazon S3, S3-compatible storage, Google Cloud Storage, Azure Blob Storage, Webhook or Syslog.")
        })
}

fn object_in(export: &PgRow, column: &str, name: &str) -> Result<Map<String, Value>, DbError> {
    parse_json_object(export.get(column), name).map_err(DbError::BadData)
}

fn check_numbers(config: &PgRow) -> Result<(), DbError> {
    for (key, title, least, most) in NUMBERS {
        let Some(value) = config.get(key) else {
            continue;
        };
        let number = js::to_number(value);
        if !number.is_finite() {
            return Err(refused(format!("{title} must be a number.")));
        }
        let is_whole = !value.is_boolean() && number.fract() == 0.0;
        if !is_whole || !(least..=most).contains(&number) {
            return Err(refused(format!(
                "{title} must be a whole number from {least} to {most}."
            )));
        }
    }
    Ok(())
}

fn is_header_name(value: &str) -> bool {
    let is_allowed = |byte: u8| byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&byte);
    (1..=100).contains(&value.len()) && value.bytes().all(is_allowed)
}

/// The name or the address of a syslog receiver, without a scheme, a port or a path. An IPv6
/// address holds more colons than a name with a port.
fn is_host(host: &str) -> bool {
    (1..=253).contains(&js::length(host))
        && !has_control_or_space(host)
        && !host.contains(['/', '@', '\\'])
        && host.matches(':').count() != 1
}

/// The version of the records somebody picked for an export (`readSchemaVersion`).
///
/// # Errors
///
/// When it is none of the versions there are.
pub fn read_record_version(picked: &Value) -> Result<u8, DbError> {
    let number = match picked {
        Value::Number(_) | Value::String(_) => js::to_number(picked),
        _ => f64::NAN,
    };
    let mut versions = 1..=NEWEST_RECORD_VERSION;
    versions
        .find(|version| f64::from(*version) == number)
        .ok_or_else(|| refused("Record Version must be 1, 2 or 3."))
}

/// From when on entries are exported (`readStartsAt`); none when nothing is written.
///
/// # Errors
///
/// When it is no time, or one still to come.
pub fn read_start(value: Option<&Value>) -> Result<Option<DateTime<Utc>>, DbError> {
    let is_written = |value: &&Value| !value.is_null() && value.as_str() != Some("");
    let Some(written) = value.filter(is_written) else {
        return Ok(None);
    };
    let start = read_date(Some(written)).ok_or_else(|| {
        refused("Export From must be a date and time, such as 2026-01-31T00:00:00Z.")
    })?;
    if start > Utc::now() + CLOCK_SKEW {
        return Err(refused(
            "Export From cannot be in the future. Leave it empty to export from now on.",
        ));
    }
    Ok(Some(start))
}

#[cfg(test)]
mod node_answers;

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn row(value: Value) -> PgRow {
        value.as_object().cloned().unwrap_or_default()
    }

    fn saved(kind: &str, config: &Value, secrets: &Value) -> Result<Value, String> {
        let export = json!({ "destinationType": kind, "config": config, "secrets": secrets });
        let mut data = PgRow::new();
        ExportSettings::of_new(&row(export))
            .map_err(|error| error.to_string())?
            .write_to(&mut data);
        Ok(Value::Object(data))
    }

    /// The refusals Node's tests expect (`AuditLogExportSettings.test.ts`), and the catalog's.
    #[test]
    fn what_an_export_cannot_run_with_is_refused_with_the_field_named() {
        let s3 = json!({ "bucket": "acme-logs", "accessKeyId": "AKIAEXAMPLE" });
        let minio = json!({ "endpoint": "https://minio.example.com:9000", "bucket": "logs",
                            "accessKeyId": "minio-admin" });
        let azure = json!({ "accountName": "acmelogs", "container": "audit-logs" });
        let hook = json!({ "url": "https://logs.example.com/oneuptime" });
        let host = json!({ "host": "syslog.example.com" });
        let secret = json!({ "secretAccessKey": "a-secret-key" });
        let none = json!({});
        let with = |config: &Value, key: &str, value: Value| {
            let mut config = config.clone();
            config[key] = value;
            config
        };
        for (kind, config, secrets, said) in [
            (" padded ", none.clone(), none.clone(), "Destination must be one of: Amazon S3, S3-compatible storage, Google Cloud Storage, Azure Blob Storage, Webhook or Syslog."),
            ("s3", json!("[]"), none.clone(), "Configuration must be a JSON object."),
            ("s3", none.clone(), secret.clone(), "Bucket is required for Amazon S3."),
            ("s3", with(&s3, "bucket", json!("Acme_Logs")), secret.clone(), "Bucket must be an S3 bucket name"),
            ("s3", with(&s3, "region", json!("eu west 1")), secret.clone(), "Region must be a region name such as us-east-1"),
            ("s3", with(&s3, "folder", json!("a/../b")), secret.clone(), "Folder cannot hold a \".\" or \"..\" part."),
            ("s3", with(&s3, "url", json!("https://x.example.com")), secret.clone(), "Configuration contains an unknown setting \"url\" for Amazon S3."),
            ("s3", s3.clone(), json!(""), "Secret access key is required for Amazon S3."),
            ("s3-compatible", with(&minio, "endpoint", json!("https://minio.example.com/?x=1")), secret.clone(), "Endpoint must be the storage's address without a query or a fragment"),
            ("google-cloud-storage", json!({ "bucket": "acme-logs" }), json!({ "serviceAccountJson": "{}" }), "Service account JSON must contain client_email and private_key as strings."),
            ("azure-blob-storage", azure.clone(), none.clone(), "SAS token is required for Azure Blob Storage."),
            ("azure-blob-storage", azure.clone(), json!({ "sasToken": "not-a-token" }), "SAS token must be a shared access signature"),
            ("azure-blob-storage", with(&azure, "authentication", json!("access-key")), json!({ "accountKey": "not base64!" }), "Access key must be one of the storage account's access keys"),
            ("webhook", none.clone(), none.clone(), "URL is required for Webhook."),
            ("webhook", with(&hook, "headerName", json!("X Key")), none.clone(), "Header name must be a header name"),
            ("webhook", hook.clone(), json!({ "headerValue": "a\nb" }), "Credential cannot hold a line break or a control character."),
            ("webhook", hook.clone(), json!({ "signingSecret": "short" }), "Signing secret must be at least 8 characters long."),
            ("syslog", none.clone(), none.clone(), "Host is required for Syslog."),
            ("syslog", with(&host, "port", json!(0)), none.clone(), "Port must be a whole number from 1 to 65535."),
            ("syslog", with(&host, "protocol", json!("http")), none.clone(), "Protocol must be one of: tls, tcp, udp."),
            ("syslog", json!({ "host": "syslog.example.com", "protocol": "udp", "maxMessageSize": 100 }), none.clone(), "Maximum message size must be a whole number from 1024 to 65507."),
            ("syslog", with(&host, "caCertificate", json!("a certificate")), none.clone(), "CA certificate must be a PEM certificate"),
        ] {
            let given = saved(kind, &config, &secrets);
            assert!(
                given.as_ref().is_err_and(|error| error.contains(said)),
                "{said}: {given:?}"
            );
        }
    }

    #[test]
    fn an_export_is_kept_as_it_was_typed_without_what_its_choices_do_not_ask_for(
    ) -> Result<(), String> {
        let typed = json!({ "host": " syslog.example.com ", "port": "514", "protocol": "udp",
                            "framing": "newline", "caCertificate": "", "maxMessageSize": null });
        assert_eq!(
            saved("syslog", &typed, &json!(""))?,
            json!({ "config": { "host": "syslog.example.com", "port": "514", "protocol": "udp" },
                    "secrets": null })
        );
        let stored = row(json!({
            "destinationType": "webhook",
            "config": { "url": "https://logs.example.com/a", "headerName": "X-Api-Key" },
            "secrets": "{\"headerValue\":\"key\",\"signingSecret\":\"0123456789\"}",
        }));
        let changed = |written: Value| -> Result<Value, String> {
            let mut data = PgRow::new();
            ExportSettings::of_changed(&stored, &row(written))
                .map_err(|error| error.to_string())?
                .write_to(&mut data);
            Ok(Value::Object(data))
        };
        assert_eq!(
            changed(json!({ "config": { "url": "https://LOGS.example.com/a/" } }))?,
            json!({ "config": { "url": "https://LOGS.example.com/a/" }, "secrets": stored["secrets"] })
        );
        let another = json!({ "url": "https://logs.example.com/b" });
        let refused = changed(json!({ "config": another }))
            .err()
            .unwrap_or_default();
        assert!(refused.contains("Enter the credential and the signing secret again: "));
        let given = json!({ "headerValue": "other", "signingSecret": null });
        assert_eq!(
            changed(json!({ "config": another, "secrets": given }))?,
            json!({ "config": another, "secrets": "{\"headerValue\":\"other\"}" })
        );
        assert_eq!(
            changed(json!({ "secrets": { "headerValue": null, "signingSecret": "" } }))?,
            json!({ "config": stored["config"], "secrets": "{\"signingSecret\":\"0123456789\"}" })
        );
        Ok(())
    }

    #[test]
    fn an_export_starts_at_a_time_that_has_come() -> Result<(), DbError> {
        assert_eq!(read_start(None)?, None);
        assert_eq!(read_start(Some(&json!("")))?, None);
        let start = read_start(Some(&json!({ "_type": "DateTime", "value": "2026-01-31" })))?;
        assert_eq!(start.map(|at| at.timestamp()), Some(1_769_817_600));
        for (written, said) in [
            (json!("soon"), "Export From must be a date and time"),
            (
                json!("2999-01-01T00:00:00Z"),
                "Export From cannot be in the future.",
            ),
        ] {
            let given = read_start(Some(&written)).map_err(|error| error.to_string());
            assert!(given.is_err_and(|error| error.starts_with(said)), "{said}");
        }
        Ok(())
    }
}
