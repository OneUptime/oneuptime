//! Where the instance's backups go, as a save checks and keeps it (`BackupSettingsUtil`,
//! `BackupDestinationCatalog`): the settings and credentials each storage has, then the
//! storage's own rules, each refused with a sentence naming the field - so what is saved is
//! what a backup can run with, not one that fails at night.

use crate::js;
use ou_db_pg::{DbError, PgRow};
use ou_http_kit::egress::{check_address, ip_literal};
use ou_http_kit::ssrf::SsrfPolicy;
use serde_json::{json, Map, Value};
use std::time::Duration;
use url::Url;

/// The longest secret kept for a destination: far above any real key.
const MAX_SECRET_LENGTH: usize = 4096;

const MAX_FOLDER_LENGTH: usize = 512;

/// How long looking up the host of an endpoint may take.
const LOOKUP_TIMEOUT: Duration = Duration::from_secs(5);

const SAS_TOKEN: &str = "sas";
const ACCESS_KEY: &str = "access-key";

/// What an earlier version stored a choice as, and what it is.
const EARLIER_CHOICES: [(&str, &str, &str); 2] = [
    ("authentication", "sas-token", SAS_TOKEN),
    ("cloud", "us-government", "usgov"),
];

#[derive(Clone, Copy)]
enum FieldKind {
    Text,
    Url,
    Choice(&'static [&'static str]),
}

/// A setting or a credential of a storage (`BackupDestinationField`).
#[derive(Clone, Copy)]
struct Field {
    key: &'static str,
    title: &'static str,
    kind: FieldKind,
    is_required: bool,
    default: Option<&'static str>,
    /// The way to sign in to Azure that asks for it: no other keeps it.
    signs_in_with: Option<&'static str>,
}

const fn field(key: &'static str, title: &'static str) -> Field {
    Field {
        key,
        title,
        kind: FieldKind::Text,
        is_required: true,
        default: None,
        signs_in_with: None,
    }
}

const fn optional(field: Field) -> Field {
    Field {
        is_required: false,
        ..field
    }
}

const BUCKET: Field = field("bucket", "Bucket");
const REGION: Field = field("region", "Region");
const ACCESS_KEY_ID: Field = field("accessKeyId", "Access key ID");
const FOLDER: Field = optional(field("folder", "Folder"));
const SECRET_ACCESS_KEY: Field = field("secretAccessKey", "Secret access key");

/// One of the storages backups are written to (`BackupDestinationDefinition`).
pub(super) struct Storage {
    /// Its `destinationType`.
    pub(super) kind: &'static str,
    title: &'static str,
    config: &'static [Field],
    secrets: &'static [Field],
}

const STORAGES: [Storage; 4] = [
    Storage {
        kind: "s3",
        title: "Amazon S3",
        config: &[
            BUCKET,
            Field {
                default: Some("us-east-1"),
                ..REGION
            },
            ACCESS_KEY_ID,
            FOLDER,
        ],
        secrets: &[SECRET_ACCESS_KEY],
    },
    Storage {
        kind: "s3-compatible",
        title: "S3-compatible storage",
        config: &[
            Field {
                kind: FieldKind::Url,
                ..field("endpoint", "Endpoint")
            },
            BUCKET,
            ACCESS_KEY_ID,
            optional(REGION),
            FOLDER,
        ],
        secrets: &[SECRET_ACCESS_KEY],
    },
    Storage {
        kind: "google-cloud-storage",
        title: "Google Cloud Storage",
        config: &[BUCKET, field("accessKeyId", "HMAC access key"), FOLDER],
        secrets: &[field("secretAccessKey", "HMAC secret")],
    },
    Storage {
        kind: "azure-blob-storage",
        title: "Azure Blob Storage",
        config: &[
            field("accountName", "Storage account"),
            field("container", "Container"),
            Field {
                kind: FieldKind::Choice(&[SAS_TOKEN, ACCESS_KEY]),
                default: Some(SAS_TOKEN),
                ..field("authentication", "Sign in with")
            },
            Field {
                kind: FieldKind::Choice(&["public", "usgov", "china"]),
                default: Some("public"),
                ..optional(field("cloud", "Cloud"))
            },
            FOLDER,
        ],
        secrets: &[
            Field {
                signs_in_with: Some(SAS_TOKEN),
                ..field("sasToken", "SAS token")
            },
            Field {
                signs_in_with: Some(ACCESS_KEY),
                ..field("accountKey", "Access key")
            },
        ],
    },
];

/// The products the form offers (`BackupProviderCatalog`): each its name, the storage it is
/// and its title. The first of a storage's is what settings that name none of them have.
const PROVIDERS: [(&str, &str, &str); 8] = [
    ("amazon-s3", "s3", "Amazon S3"),
    (
        "other-s3-compatible",
        "s3-compatible",
        "Other S3-compatible storage",
    ),
    ("cloudflare-r2", "s3-compatible", "Cloudflare R2"),
    ("backblaze-b2", "s3-compatible", "Backblaze B2"),
    ("wasabi", "s3-compatible", "Wasabi"),
    ("minio", "s3-compatible", "MinIO"),
    (
        "google-cloud-storage",
        "google-cloud-storage",
        "Google Cloud Storage",
    ),
    (
        "azure-blob-storage",
        "azure-blob-storage",
        "Azure Blob Storage",
    ),
];

fn refused(message: impl Into<String>) -> DbError {
    DbError::BadData(message.into())
}

/// The storage a `destinationType` names (`getDefinitionOrThrow`).
pub(super) fn storage_of(kind: &Value) -> Result<&'static Storage, DbError> {
    STORAGES
        .iter()
        .find(|storage| kind == storage.kind)
        .ok_or_else(|| {
            refused("Destination must be one of: Amazon S3, S3-compatible storage, Google Cloud Storage or Azure Blob Storage.")
        })
}

/// The object a request sent, or its text (`parseJsonObject`).
pub(super) fn read_object(value: Option<&Value>, name: &str) -> Result<PgRow, DbError> {
    let object = match value {
        None | Some(Value::Null) => Some(Map::new()),
        Some(Value::String(text)) if text.is_empty() => Some(Map::new()),
        Some(Value::String(text)) => serde_json::from_str(text).ok(),
        Some(Value::Object(object)) => Some(object.clone()),
        Some(_) => None,
    };
    object.ok_or_else(|| refused(format!("{name} must be a JSON object.")))
}

/// The provider a save keeps (`getProvider`): the one named, when it is one of this storage's,
/// or else the storage's own.
fn provider_of(storage: &Storage, named: Option<&Value>) -> Result<&'static str, DbError> {
    if let Some((name, kind, title)) = PROVIDERS
        .iter()
        .find(|(name, _, _)| named.is_some_and(|named| named == name))
    {
        if *kind == storage.kind {
            return Ok(name);
        }
        return Err(refused(format!(
            "{title} is not {}. Choose the destination again.",
            storage.title
        )));
    }
    let own = PROVIDERS.iter().find(|(_, kind, _)| *kind == storage.kind);
    Ok(own.map_or("", |(name, _, _)| name))
}

/// Where backups go and how OneUptime signs in there, as it is stored
/// (`BackupDestinationSettings`).
pub(super) struct Destination {
    storage: &'static Storage,
    provider: &'static str,
    config: PgRow,
    secrets: PgRow,
}

impl Destination {
    /// What is sent, held to what the storage takes (`BackupSettingsUtil.validate`).
    pub(super) fn checked(
        storage: &'static Storage,
        provider: Option<&Value>,
        config: &PgRow,
        secrets: &PgRow,
    ) -> Result<Self, DbError> {
        let mut config = kept(storage.config, config, None);
        for (key, earlier, current) in EARLIER_CHOICES {
            if let Some(choice) = config.get_mut(key).filter(|choice| *choice == earlier) {
                *choice = json!(current);
            }
        }
        // What a backup runs with is all there: a setting left out is stored as its default.
        for field in storage.config.iter().filter(|field| field.is_required) {
            if let Some(default) = field.default {
                config.entry(field.key).or_insert_with(|| json!(default));
            }
        }
        let signs_in_with = config.get("authentication").and_then(Value::as_str);
        let secrets = kept(storage.secrets, secrets, signs_in_with);
        check_fields(storage, storage.config, &config, None, "Configuration")?;
        check_fields(
            storage,
            storage.secrets,
            &secrets,
            signs_in_with,
            "Credentials",
        )?;
        let destination = Self {
            storage,
            provider: provider_of(storage, provider)?,
            config,
            secrets,
        };
        destination.check_rules()?;
        Ok(destination)
    }

    /// The columns it is stored in.
    pub(super) fn write_to(self, data: &mut PgRow) {
        let secrets = match self.secrets.is_empty() {
            true => Value::Null,
            false => json!(Value::Object(self.secrets).to_string()),
        };
        data.insert("destinationType".to_string(), json!(self.storage.kind));
        data.insert("destinationProvider".to_string(), json!(self.provider));
        data.insert("config".to_string(), Value::Object(self.config));
        data.insert("secrets".to_string(), secrets);
    }

    fn setting(&self, key: &str) -> String {
        self.config.get(key).map(js::to_string).unwrap_or_default()
    }

    fn secret(&self, key: &str) -> &str {
        self.secrets
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
    }

    /// The storage's own rules (`validateDestinationRules`).
    fn check_rules(&self) -> Result<(), DbError> {
        check_folder(&self.setting("folder"))?;
        let is_too_long = |secret: &Value| {
            secret
                .as_str()
                .is_some_and(|secret| js::length(secret) > MAX_SECRET_LENGTH)
        };
        if self.secrets.values().any(is_too_long) {
            return Err(refused(
                "A credential is longer than any key a storage gives out. Paste it again.",
            ));
        }
        let problem = match self.storage.kind {
            "azure-blob-storage" => self.azure_problem(),
            _ => self.bucket_problem().or_else(|| self.key_problem()),
        };
        problem.map_or(Ok(()), |problem| Err(refused(problem)))
    }

    fn bucket_problem(&self) -> Option<&'static str> {
        let bucket = self.setting("bucket");
        let region = self.setting("region");
        match self.storage.kind {
            "s3" if !is_amazon_s3_bucket(&bucket) => Some("Bucket must be an S3 bucket name: 3 to 63 lowercase letters, digits, dots and hyphens, starting and ending with a letter or digit."),
            "s3" if !is_region(&region) => Some("Region must be a region name such as us-east-1: letters, digits and hyphens."),
            "google-cloud-storage" if !is_cloud_storage_bucket(&bucket) => Some("Bucket must be a Cloud Storage bucket name: 3 to 63 lowercase letters, digits, hyphens, underscores and dots, starting and ending with a letter or digit."),
            "s3-compatible" if !is_s3_compatible_bucket(&bucket) => Some("Bucket must be a bucket name, without slashes or spaces."),
            "s3-compatible" if !region.is_empty() && !is_region(&region) => Some("Region must be a region name such as us-east-1, or empty."),
            "s3-compatible" => {
                let endpoint = Url::parse(&self.setting("endpoint")).ok()?;
                let holds = |part: Option<&str>| part.is_some_and(|part| !part.is_empty());
                (holds(endpoint.query()) || holds(endpoint.fragment())).then_some("Endpoint must be the storage's address without a query or a fragment, such as https://minio.example.com:9000.")
            }
            _ => None,
        }
    }

    fn key_problem(&self) -> Option<&'static str> {
        let key_id = self.setting("accessKeyId");
        if js::length(&key_id) > 128 || has_control_or_space(&key_id) {
            return Some("Access key ID must be the key's ID, without spaces.");
        }
        has_control_or_space(self.secret("secretAccessKey"))
            .then_some("Secret access key cannot hold spaces or line breaks.")
    }

    fn azure_problem(&self) -> Option<&'static str> {
        if !is_azure_account(&self.setting("accountName")) {
            return Some(
                "Storage account must be the account's name: 3 to 24 lowercase letters and digits.",
            );
        }
        if !is_azure_container(&self.setting("container")) {
            return Some("Container must be a container name: 3 to 63 lowercase letters, digits and hyphens, starting and ending with a letter or digit.");
        }
        let (token, key) = (self.secret("sasToken"), self.secret("accountKey"));
        if !token.is_empty() && !is_sas_token(token) {
            return Some("SAS token must be a shared access signature, such as sv=...&sp=racwdl&...&sig=... - copy it from the storage account's Shared access signature page.");
        }
        (!key.is_empty() && !is_azure_access_key(key)).then_some(
            "Access key must be one of the storage account's access keys, as the portal shows it.",
        )
    }

    /// Refuses an address OneUptime never connects to (`assertTargetsAllowed`): the only one a
    /// person types is the endpoint of an S3-compatible storage. It may be on a private network,
    /// as that of a MinIO beside OneUptime is: whoever sets backups up runs the network. Its
    /// refusal says why for the same reason.
    pub(super) async fn check_address_allowed(&self) -> Result<(), DbError> {
        if self.storage.kind != "s3-compatible" {
            return Ok(());
        }
        let endpoint = self.setting("endpoint");
        let url = Url::parse(&endpoint).map_err(|_| {
            refused(format!(
                "Invalid backup destination endpoint URL: {endpoint}"
            ))
        })?;
        let host = url.host_str().unwrap_or_default();
        let host = host.trim_start_matches('[').trim_end_matches(']');
        let not_allowed = |why: &str| {
            refused(format!(
                "Backup destination endpoint host {host} is not allowed: {why}."
            ))
        };
        if let Some(address) = ip_literal(host) {
            return match check_address(address, false) {
                Some(blocked) => Err(not_allowed(blocked.reason)),
                None => Ok(()),
            };
        }
        let names = SsrfPolicy {
            allow_private_networks: true,
            ..SsrfPolicy::default()
        };
        names
            .validate_hostname(host)
            .map_err(|err| not_allowed(&err.to_string()))?;
        let unresolved = |why: String| {
            refused(format!(
                "Could not resolve backup destination endpoint host {host}{why}"
            ))
        };
        let lookup = tokio::net::lookup_host((host, 0));
        let mut addresses = tokio::time::timeout(LOOKUP_TIMEOUT, lookup)
            .await
            .map_err(|_| unresolved(format!(": DNS lookup timed out for {host}.")))?
            .map_err(|err| unresolved(format!(": {err}")))?
            .map(|address| address.ip())
            .peekable();
        if addresses.peek().is_none() {
            return Err(unresolved(".".to_string()));
        }
        let blocked = addresses.find_map(|ip| Some((ip, check_address(ip, false)?)));
        blocked.map_or(Ok(()), |(ip, blocked)| {
            Err(refused(format!(
                "Backup destination endpoint host {host} resolves to {ip}, which is not allowed: {}.",
                blocked.reason
            )))
        })
    }
}

/// The credentials an edit saves (`mergeSecrets`): one sent replaces the stored one, an empty
/// one keeps it and `null` removes it.
pub(super) fn merge_secrets(
    storage: &Storage,
    mut stored: PgRow,
    sent: PgRow,
) -> Result<PgRow, DbError> {
    for (key, value) in sent {
        if value.is_null() {
            let is_known = storage.secrets.iter().any(|field| field.key == key);
            if stored.remove(&key).is_none() && !is_known {
                return Err(unknown_setting("Credentials", &key, storage));
            }
        } else if value != "" {
            stored.insert(key, value);
        }
    }
    Ok(stored)
}

fn unknown_setting(what: &str, key: &str, storage: &Storage) -> DbError {
    refused(format!(
        "{what} contains an unknown setting \"{key}\" for {}.",
        storage.title
    ))
}

/// What a save keeps of what is sent (`AuditLogExportSettingsUtil.normalize`): text without the
/// spaces around it, no empty value, and nothing another choice than the one made asks for.
fn kept(fields: &[Field], sent: &PgRow, signs_in_with: Option<&str>) -> PgRow {
    let is_of_another_choice = |key: &str| {
        let field = fields.iter().find(|field| field.key == key);
        field.is_some_and(|field| {
            field.signs_in_with.is_some() && field.signs_in_with != signs_in_with
        })
    };
    let kept = sent.iter().filter_map(|(key, value)| {
        let value = match value {
            Value::Null => return None,
            Value::String(text) => match js::trim(text) {
                "" => return None,
                text => json!(text),
            },
            value => value.clone(),
        };
        (!is_of_another_choice(key)).then(|| (key.clone(), value))
    });
    kept.collect()
}

/// Whether `values` are the settings `fields` describe (`validateFields`): each one the storage
/// has, all it needs, and each of its kind.
fn check_fields(
    storage: &Storage,
    fields: &[Field],
    values: &PgRow,
    signs_in_with: Option<&str>,
    what: &str,
) -> Result<(), DbError> {
    for (key, value) in values {
        if !fields.iter().any(|field| field.key == key) {
            return Err(unknown_setting(what, key, storage));
        }
        if value.is_object() || value.is_array() {
            return Err(refused(format!(
                "{what} setting \"{key}\" must be a string, number or boolean."
            )));
        }
    }
    let asked_for = fields
        .iter()
        .filter(|field| field.signs_in_with.is_none() || field.signs_in_with == signs_in_with);
    for field in asked_for {
        let title = field.title;
        let Some(value) = values.get(field.key) else {
            if field.is_required {
                let of = storage.title;
                return Err(refused(format!("{title} is required for {of}.")));
            }
            continue;
        };
        let value = js::to_string(value);
        match field.kind {
            FieldKind::Text => {}
            FieldKind::Choice(choices) => {
                if !choices.contains(&value.as_str()) {
                    let choices = choices.join(", ");
                    return Err(refused(format!("{title} must be one of: {choices}.")));
                }
            }
            FieldKind::Url => {
                let url = Url::parse(&value)
                    .map_err(|_| refused(format!("{title} must be an absolute https URL.")))?;
                if !matches!(url.scheme(), "http" | "https") {
                    return Err(refused(format!("{title} must be an http or https URL.")));
                }
                if !url.username().is_empty() || url.password().is_some_and(|word| !word.is_empty())
                {
                    return Err(refused(format!(
                        "{title} must not embed credentials in the URL."
                    )));
                }
            }
        }
    }
    Ok(())
}

/// A folder inside a bucket (`describeFolderProblem`): some storage would read a `.` or `..`
/// part as a path of its own.
fn check_folder(folder: &str) -> Result<(), DbError> {
    if js::length(folder) > MAX_FOLDER_LENGTH {
        return Err(refused(format!(
            "Folder can be at most {MAX_FOLDER_LENGTH} characters long."
        )));
    }
    if folder.bytes().any(|b| b < 32 || b == 127 || b == b'\\') {
        return Err(refused(
            "Folder cannot hold a backslash or a control character.",
        ));
    }
    if folder.split('/').any(|part| matches!(part, "." | "..")) {
        return Err(refused("Folder cannot hold a \".\" or \"..\" part."));
    }
    Ok(())
}

fn has_control_or_space(value: &str) -> bool {
    value.bytes().any(|b| b <= 32 || b == 127)
}

fn is_lowercase_or_digit(byte: u8) -> bool {
    byte.is_ascii_lowercase() || byte.is_ascii_digit()
}

/// A name of 3 to `longest` lowercase letters, digits and `others`, from and to a letter or
/// digit.
fn is_name(value: &str, longest: usize, others: &[u8]) -> bool {
    let is_edge = |edge: Option<&u8>| edge.is_some_and(|byte| is_lowercase_or_digit(*byte));
    let bytes = value.as_bytes();
    (3..=longest).contains(&bytes.len())
        && is_edge(bytes.first())
        && is_edge(bytes.last())
        && bytes
            .iter()
            .all(|byte| is_lowercase_or_digit(*byte) || others.contains(byte))
}

fn is_amazon_s3_bucket(value: &str) -> bool {
    is_name(value, 63, b".-") && !value.contains("..")
}

fn is_cloud_storage_bucket(value: &str) -> bool {
    let longest = if value.contains('.') { 222 } else { 63 };
    is_name(value, longest, b"-_.")
}

/// A bucket of another S3-compatible storage: rules differ - MinIO and Ceph take upper case and
/// underscores in older buckets - so only what can never be one is refused.
fn is_s3_compatible_bucket(value: &str) -> bool {
    (1..=255).contains(&js::length(value))
        && !value.contains(['/', '\\'])
        && !has_control_or_space(value)
}

fn is_region(value: &str) -> bool {
    (1..=50).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn is_azure_account(value: &str) -> bool {
    is_name(value, 24, b"")
}

fn is_azure_container(value: &str) -> bool {
    is_name(value, 63, b"-") && !value.contains("--")
}

/// A shared access signature: the query of an address, signed.
fn is_sas_token(value: &str) -> bool {
    let token = value.strip_prefix('?').unwrap_or(value);
    let is_signature = |part: &str| part.len() > 4 && part.starts_with("sig=");
    !has_control_or_space(token) && token.split('&').any(is_signature)
}

/// An access key as Azure's portal shows it: base64.
fn is_azure_access_key(value: &str) -> bool {
    let length = value.len();
    let is_of_base64 = |(at, byte): (usize, u8)| {
        byte.is_ascii_alphanumeric()
            || matches!(byte, b'+' | b'/')
            || (byte == b'=' && at + 2 >= length)
    };
    length >= 16 && length.is_multiple_of(4) && value.bytes().enumerate().all(is_of_base64)
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const SAS: &str =
        "?sv=2022-11-02&ss=b&srt=co&sp=racwdl&se=2027-01-01T00:00:00Z&spr=https&sig=abc123%2Fdef%3D";

    fn stored(
        kind: &str,
        provider: &str,
        config: &Value,
        secrets: &Value,
    ) -> Result<Value, String> {
        let destination = || {
            Destination::checked(
                storage_of(&json!(kind))?,
                Some(&json!(provider)),
                &read_object(Some(config), "Configuration")?,
                &read_object(Some(secrets), "Credentials")?,
            )
        };
        let destination = destination().map_err(|err| err.to_string())?;
        let mut data = Map::new();
        destination.write_to(&mut data);
        Ok(Value::Object(data))
    }

    #[test]
    fn every_way_the_form_signs_in_to_azure_is_saved_and_so_is_every_cloud() -> TestResult {
        let key = "MDEyMzQ1Njc4OWFiY2RlZg==";
        let typed = json!({ "sasToken": SAS, "accountKey": key });
        for (authentication, credential) in [
            ("sas", json!({ "sasToken": SAS })),
            ("access-key", json!({ "accountKey": key })),
        ] {
            for cloud in ["public", "usgov", "china"] {
                let config = json!({ "accountName": "acmebackups", "container": "backups",
                                     "authentication": authentication, "cloud": cloud });
                let saved = stored("azure-blob-storage", "azure-blob-storage", &config, &typed)?;
                assert_eq!(saved["config"], config);
                assert_eq!(saved["secrets"], json!(credential.to_string()));
            }
        }
        // Names an earlier version stored.
        let earlier = json!({ "accountName": "acmebackups", "container": "backups",
                              "authentication": "sas-token", "cloud": "us-government" });
        let saved = stored("azure-blob-storage", "", &earlier, &typed)?;
        assert_eq!(saved["destinationProvider"], "azure-blob-storage");
        assert_eq!(saved["config"]["authentication"], "sas");
        assert_eq!(saved["config"]["cloud"], "usgov");
        assert_eq!(
            saved["secrets"],
            json!(json!({ "sasToken": SAS }).to_string())
        );
        Ok(())
    }

    #[test]
    fn a_destination_is_kept_as_it_was_typed_with_the_product_it_was_picked_as() -> TestResult {
        let secrets = json!({ "secretAccessKey": " a-secret-key " });
        let config = json!({ "bucket": " acme-backups ", "accessKeyId": "AKIAEXAMPLE",
                             "folder": "", "region": null });
        assert_eq!(
            stored("s3", "", &config, &secrets)?,
            json!({
                "destinationType": "s3",
                "destinationProvider": "amazon-s3",
                "config": { "bucket": "acme-backups", "accessKeyId": "AKIAEXAMPLE",
                            "region": "us-east-1" },
                "secrets": r#"{"secretAccessKey":"a-secret-key"}"#,
            })
        );
        let config = json!({ "endpoint": "https://minio.example.com:9000", "bucket": "Old_Bucket",
                             "accessKeyId": "minio-admin" });
        for provider in [
            "cloudflare-r2",
            "backblaze-b2",
            "wasabi",
            "minio",
            "other-s3-compatible",
        ] {
            let saved = stored("s3-compatible", provider, &config, &secrets)?;
            assert_eq!(saved["destinationProvider"], provider);
            assert_eq!(saved["config"], config);
        }
        let config = json!({ "bucket": "acme_backups.eu", "accessKeyId": "GOOG1EXAMPLE" });
        let saved = stored("google-cloud-storage", "unknown", &config, &secrets)?;
        assert_eq!(saved["destinationProvider"], "google-cloud-storage");
        Ok(())
    }

    /// The refusals Node's tests expect (`BackupSettings.test.ts`), and the catalog's.
    #[test]
    fn what_a_backup_cannot_run_with_is_refused_with_the_field_named() {
        let s3 = json!({ "bucket": "acme-backups", "region": "eu-west-1", "accessKeyId": "AKIA" });
        let minio = json!({ "endpoint": "https://minio.example.com:9000", "bucket": "backups",
                            "accessKeyId": "minio-admin" });
        let gcs = json!({ "bucket": "acme", "accessKeyId": "GOOG1EXAMPLE" });
        let azure = json!({ "accountName": "acmebackups", "container": "backups" });
        let secret = json!({ "secretAccessKey": "a-secret-key" });
        let token = json!({ "sasToken": SAS });
        let with = |config: &Value, key: &str, value: Value| {
            let mut config = config.clone();
            config[key] = value;
            config
        };
        let long = "a".repeat(MAX_SECRET_LENGTH + 1);
        for (kind, config, secrets, said) in [
            ("ftp", json!({}), json!({}), "Destination must be one of: Amazon S3, S3-compatible storage, Google Cloud Storage or Azure Blob Storage."),
            ("s3", json!("{"), json!({}), "Configuration must be a JSON object."),
            ("s3", s3.clone(), json!([]), "Credentials must be a JSON object."),
            ("s3", with(&s3, "bucket", json!("Acme_Backups")), secret.clone(), "Bucket must be an S3 bucket name"),
            ("s3", with(&s3, "bucket", json!("acme..backups")), secret.clone(), "Bucket must be an S3 bucket name"),
            ("s3", with(&s3, "region", json!("eu west 1")), secret.clone(), "Region must be a region name such as us-east-1: letters, digits and hyphens."),
            ("s3", with(&s3, "accessKeyId", json!("AKIA EXAMPLE")), secret.clone(), "Access key ID must be the key's ID, without spaces."),
            ("s3", s3.clone(), json!({ "secretAccessKey": "abc\ndef" }), "Secret access key cannot hold spaces or line breaks."),
            ("s3", s3.clone(), json!({ "secretAccessKey": long }), "A credential is longer than any key a storage gives out. Paste it again."),
            ("s3", with(&s3, "folder", json!("backups/../other")), secret.clone(), "Folder cannot hold a \".\" or \"..\" part."),
            ("s3", with(&s3, "folder", json!("a\\b")), secret.clone(), "Folder cannot hold a backslash or a control character."),
            ("s3", with(&s3, "bucket", json!(" ")), secret.clone(), "Bucket is required for Amazon S3."),
            ("s3", s3.clone(), json!({}), "Secret access key is required for Amazon S3."),
            ("s3", with(&s3, "endpoint", json!("https://x.example")), secret.clone(), "Configuration contains an unknown setting \"endpoint\" for Amazon S3."),
            ("s3", with(&s3, "bucket", json!(["acme"])), secret.clone(), "Configuration setting \"bucket\" must be a string, number or boolean."),
            ("s3-compatible", with(&minio, "bucket", json!("backups/oneuptime")), secret.clone(), "Bucket must be a bucket name, without slashes or spaces."),
            ("s3-compatible", with(&minio, "endpoint", json!("https://minio.example.com:9000/?x=1")), secret.clone(), "Endpoint must be the storage's address without a query or a fragment"),
            ("s3-compatible", with(&minio, "endpoint", json!("minio")), secret.clone(), "Endpoint must be an absolute https URL."),
            ("s3-compatible", with(&minio, "endpoint", json!("ftp://minio.example.com")), secret.clone(), "Endpoint must be an http or https URL."),
            ("s3-compatible", with(&minio, "endpoint", json!("https://me:word@minio.example.com")), secret.clone(), "Endpoint must not embed credentials in the URL."),
            ("s3-compatible", with(&minio, "region", json!("a b")), secret.clone(), "Region must be a region name such as us-east-1, or empty."),
            ("google-cloud-storage", with(&gcs, "bucket", json!("Acme")), secret.clone(), "Bucket must be a Cloud Storage bucket name"),
            ("google-cloud-storage", gcs.clone(), json!({}), "HMAC secret is required for Google Cloud Storage."),
            ("azure-blob-storage", with(&azure, "accountName", json!("AcmeBackups")), token.clone(), "Storage account must be the account's name: 3 to 24 lowercase letters and digits."),
            ("azure-blob-storage", with(&azure, "container", json!("oneuptime_backups")), token.clone(), "Container must be a container name"),
            ("azure-blob-storage", azure.clone(), json!({ "sasToken": "not-a-token" }), "SAS token must be a shared access signature"),
            ("azure-blob-storage", azure.clone(), json!({ "accountKey": "a2V5" }), "SAS token is required for Azure Blob Storage."),
            ("azure-blob-storage", with(&azure, "authentication", json!("access-key")), json!({ "accountKey": "not base64!" }), "Access key must be one of the storage account's access keys, as the portal shows it."),
            ("azure-blob-storage", with(&azure, "authentication", json!("password")), token.clone(), "Sign in with must be one of: sas, access-key."),
            ("azure-blob-storage", with(&azure, "cloud", json!("mars")), token.clone(), "Cloud must be one of: public, usgov, china."),
        ] {
            let given = stored(kind, "", &config, &secrets);
            assert!(
                given.as_ref().is_err_and(|err| err.contains(said)),
                "{said}: {given:?}"
            );
        }
        let given = stored("s3", "minio", &s3, &secret);
        let said = "MinIO is not Amazon S3. Choose the destination again.";
        assert!(
            given.as_ref().is_err_and(|err| err.contains(said)),
            "{given:?}"
        );
    }

    #[test]
    fn a_credential_that_is_sent_goes_over_the_stored_one() -> TestResult {
        let azure = storage_of(&json!("azure-blob-storage"))?;
        let object = |value: Value| value.as_object().cloned().unwrap_or_default();
        let stored = object(json!({ "sasToken": "old", "left": "over" }));
        let merged = |sent: Value| merge_secrets(azure, stored.clone(), object(sent));
        assert_eq!(merged(json!({ "sasToken": "" }))?, stored);
        assert_eq!(
            merged(json!({ "sasToken": "new", "left": null, "accountKey": null }))?,
            object(json!({ "sasToken": "new" }))
        );
        let given = merged(json!({ "password": null })).map_err(|err| err.to_string());
        let said = "Credentials contains an unknown setting \"password\" for Azure Blob Storage.";
        assert!(
            given.as_ref().is_err_and(|err| err.contains(said)),
            "{given:?}"
        );
        Ok(())
    }
}
