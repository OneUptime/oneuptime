//! Where backups go, and what one is there (Node's `Common/Server/Utils/Backup/BackupSettings.ts`,
//! `ee/Server/Backup/BackupLayout.ts` and `Common/Types/Backup/BackupManifest.ts`):
//!
//! ```text
//! <folder><name>/manifest.json
//! <folder><name>/postgres.dump
//! <folder><name>/clickhouse/...
//! ```
//!
//! The manifest is written last: a backup without it is not one a restore lists.

use crate::backup_engine::{
    normalize_backup_folder, BACKUP_CLICKHOUSE_FOLDER_NAME, BACKUP_MANIFEST_FILE_NAME,
    BACKUP_MANIFEST_SCHEMA_VERSION, BACKUP_POSTGRES_FILE_NAME,
};
use crate::backup_storage::BackupStorage;
use chrono::{DateTime, Utc};
use ou_crypto::{encrypt, read_stored_value, ENCRYPTED_VALUE_PREFIX};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::fmt;
use url::Url;

/// What a manifest's `encryptionCheck` holds once decrypted (`BACKUP_ENCRYPTION_CHECK_TEXT`).
const ENCRYPTION_CHECK_TEXT: &str = "oneuptime-backup-encryption-check";

/// The most a manifest may hold when it is read back (`BACKUP_MANIFEST_MAX_BYTES`).
const MANIFEST_MAX_BYTES: usize = 1024 * 1024;

/// The parts of a destination's config that sign in to it (`CREDENTIAL_CONFIG_KEYS`): with the
/// secrets, they are its credentials, which its fingerprint leaves out.
pub const CREDENTIAL_CONFIG_KEYS: [&str; 2] = ["accessKeyId", "authentication"];

fn text<'a>(config: &'a Map<String, Value>, key: &str) -> &'a str {
    config
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
}

/// Whether two settings point at the same place (`getDestinationFingerprint`): the storage, its
/// address, the bucket or container and the folder - never a credential, so a rotated key is
/// still the same destination. Kept on every run, so a backup made before the destination
/// changed reads as being at a previous destination.
pub fn destination_fingerprint(destination_type: &str, config: &Map<String, Value>) -> String {
    let mut parts = vec![
        destination_type.to_string(),
        normalize_backup_folder(config.get("folder").and_then(Value::as_str)),
    ];
    match destination_type {
        "s3-compatible" => {
            let endpoint = text(config, "endpoint");
            let address = Url::parse(endpoint).map_or_else(
                |_| endpoint.to_string(),
                |url| {
                    let port = url
                        .port()
                        .map(|port| format!(":{port}"))
                        .unwrap_or_default();
                    format!(
                        "{}://{}{port}{}",
                        url.scheme(),
                        url.host_str().unwrap_or_default(),
                        url.path()
                    )
                },
            );
            parts.push(address.to_lowercase());
            parts.push(text(config, "bucket").to_string());
        }
        "azure-blob-storage" => {
            let cloud = Some(text(config, "cloud")).filter(|cloud| !cloud.is_empty());
            parts.push(cloud.unwrap_or("public").to_string());
            parts.push(text(config, "accountName").to_string());
            parts.push(text(config, "container").to_string());
        }
        _ => parts.push(text(config, "bucket").to_string()),
    }
    hex::encode(Sha256::digest(parts.join("\n").as_bytes()))
}

/// Where a destination keeps its backups, in words a person reads (`describeLocation`): never a
/// credential.
pub fn describe_destination(destination_type: &str, config: &Map<String, Value>) -> String {
    let folder = normalize_backup_folder(config.get("folder").and_then(Value::as_str));
    let bucket = text(config, "bucket");
    match destination_type {
        "s3" => format!("s3://{bucket}/{folder}"),
        "google-cloud-storage" => format!("gs://{bucket}/{folder}"),
        "s3-compatible" => {
            let endpoint = text(config, "endpoint");
            let host = Url::parse(endpoint).ok().and_then(|url| {
                let host = url.host_str()?.to_string();
                Some(match url.port() {
                    Some(port) => format!("{host}:{port}"),
                    None => host,
                })
            });
            format!(
                "{}/{bucket}/{folder}",
                host.unwrap_or_else(|| endpoint.to_string())
            )
        }
        "azure-blob-storage" => format!(
            "{}/{}/{folder}",
            text(config, "accountName"),
            text(config, "container")
        ),
        _ => folder,
    }
}

/// A destination, with its credentials and the storage that reaches it
/// (`BackupDestinationSettings`, `BackupStorage`).
pub struct BackupDestination {
    /// `s3`, `s3-compatible`, `google-cloud-storage` or `azure-blob-storage`.
    pub destination_type: String,
    /// Its settings.
    pub config: Map<String, Value>,
    /// Its credentials, decrypted.
    pub secrets: Map<String, Value>,
    /// What reads and writes there.
    pub storage: BackupStorage,
}

/// Never prints a credential.
impl fmt::Debug for BackupDestination {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BackupDestination")
            .field("destination_type", &self.destination_type)
            .finish_non_exhaustive()
    }
}

impl BackupDestination {
    /// The folder of the backup `name`.
    pub fn folder_key(&self, name: &str) -> String {
        format!("{}{name}/", self.storage.folder_prefix())
    }

    /// Its PostgreSQL dump.
    pub fn postgres_key(&self, name: &str) -> String {
        format!("{}{BACKUP_POSTGRES_FILE_NAME}", self.folder_key(name))
    }

    /// Its manifest.
    pub fn manifest_key(&self, name: &str) -> String {
        format!("{}{BACKUP_MANIFEST_FILE_NAME}", self.folder_key(name))
    }

    /// ClickHouse's part of it.
    pub fn clickhouse_key(&self, name: &str) -> String {
        format!("{}{BACKUP_CLICKHOUSE_FOLDER_NAME}", self.folder_key(name))
    }

    /// ClickHouse's own record of its part: written last, so a backup with it is whole.
    pub fn clickhouse_metadata_key(&self, name: &str) -> String {
        format!("{}.backup", self.clickhouse_key(name))
    }

    /// Where the folder of the backup `name` is, as a person reads it.
    pub fn location_of(&self, name: &str) -> String {
        self.storage.display_location(&self.folder_key(name))
    }

    /// This destination's fingerprint.
    pub fn fingerprint(&self) -> String {
        destination_fingerprint(&self.destination_type, &self.config)
    }

    /// Where it keeps its backups, as a person reads it.
    pub fn describe(&self) -> String {
        describe_destination(&self.destination_type, &self.config)
    }

    /// Whether a run's backup is at this destination: by the fingerprint it was recorded with,
    /// or, for one made before runs kept it here, by the storage's type.
    pub fn holds(&self, fingerprint: Option<&str>, destination_type: Option<&str>) -> bool {
        match fingerprint {
            Some(fingerprint) => fingerprint == self.fingerprint(),
            None => destination_type.is_none_or(|kind| kind == self.destination_type),
        }
    }

    /// The manifest of the backup `name`: `None` when there is none - a backup still being
    /// written, deleted or moved.
    pub async fn read_manifest(&self, name: &str) -> Result<Option<BackupManifest>, String> {
        self.find_manifest(name).await?.transpose()
    }

    /// The same, where a manifest this release cannot read is told apart from a storage that
    /// does not say whether there is one, which is the outer error.
    pub(crate) async fn find_manifest(
        &self,
        name: &str,
    ) -> Result<Option<Result<BackupManifest, String>>, String> {
        let key = self.manifest_key(name);
        let manifest = self.storage.get_bytes(&key, MANIFEST_MAX_BYTES).await?;
        Ok(manifest.map(|manifest| BackupManifest::parse(&manifest)))
    }
}

/// The PostgreSQL part of a manifest (`BackupManifestPostgres`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ManifestPostgres {
    /// `postgres.dump`.
    pub file: String,
    /// `pg_dump-custom`.
    pub format: String,
    /// The dump's size.
    pub size_in_bytes: u64,
    /// The dump's SHA-256, in hexadecimal.
    pub sha256: String,
    /// The database it is of.
    pub database: String,
    /// The server's version.
    pub server_version: String,
    /// The pg_dump that wrote it: a restore needs a pg_restore at least this new.
    pub tool_version: String,
    /// The newest schema migration the database had.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_migration: Option<String>,
    /// How many of the records people recognise it holds.
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub counts: Map<String, Value>,
}

/// The ClickHouse part of a manifest (`BackupManifestClickhouse`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ManifestClickhouse {
    /// `clickhouse/`.
    pub folder: String,
    /// The database it is of.
    pub database: String,
    /// The server's version.
    pub server_version: String,
    /// Its size at the destination.
    pub size_in_bytes: u64,
    /// How many files it is.
    pub file_count: u64,
}

/// What a backup holds (`BackupManifest`): its `manifest.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupManifest {
    /// The manifest's own version.
    pub schema_version: u32,
    /// The run that made it.
    pub backup_id: String,
    /// Its name, which is its folder's.
    pub name: String,
    /// Why it was taken.
    #[serde(default = "manual")]
    pub trigger: String,
    /// When it started.
    pub started_at: DateTime<Utc>,
    /// When it was done.
    pub finished_at: DateTime<Utc>,
    /// The OneUptime that made it.
    pub oneuptime_version: String,
    /// A value encrypted with the installation's `ENCRYPTION_SECRET`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub encryption_check: Option<String>,
    /// PostgreSQL, when it holds it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub postgres: Option<ManifestPostgres>,
    /// ClickHouse, when it holds it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clickhouse: Option<ManifestClickhouse>,
}

fn manual() -> String {
    "manual".to_string()
}

impl BackupManifest {
    /// Reads a manifest (`parseBackupManifest`), refusing one a newer OneUptime wrote, or one
    /// whose checksum is none.
    pub fn parse(bytes: &[u8]) -> Result<Self, String> {
        let value: Value =
            serde_json::from_slice(bytes).map_err(|_| "The manifest is not JSON".to_string())?;
        if let Some(schema) = value["schemaVersion"].as_u64() {
            if schema > u64::from(BACKUP_MANIFEST_SCHEMA_VERSION) {
                return Err(format!(
                    "The manifest was written by a newer OneUptime (schema {schema}). Update OneUptime to restore it"
                ));
            }
        }
        let manifest: Self = serde_json::from_value(value)
            .map_err(|err| format!("The manifest is not one: {err}"))?;
        let is_sha256 = |text: &str| {
            text.len() == 64
                && text
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        };
        if manifest
            .postgres
            .as_ref()
            .is_some_and(|postgres| !is_sha256(&postgres.sha256))
        {
            return Err("The manifest's PostgreSQL checksum is not a SHA-256".to_string());
        }
        Ok(manifest)
    }

    /// The check a manifest of this installation carries.
    pub fn encryption_check_of(secret: &str) -> String {
        encrypt(ENCRYPTION_CHECK_TEXT, secret)
    }

    /// Whether the credentials stored in the backup can be read here (`readsBackupEncryption`):
    /// `None` when the manifest does not say what they were encrypted with.
    pub fn reads_encryption(&self, secret: &str, previous: Option<&str>) -> Option<bool> {
        let check = self.encryption_check.as_deref()?;
        Some(
            check.starts_with(ENCRYPTED_VALUE_PREFIX)
                && read_stored_value(check, secret, previous).as_deref()
                    == Some(ENCRYPTION_CHECK_TEXT),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_http_kit::{ProxyConfig, SsrfPolicy};
    use serde_json::json;

    fn config(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap_or_default()
    }

    /// What Node's `BackupSettingsUtil` answered for settings (`fixtures/node_backup_places.json`).
    #[derive(Deserialize)]
    struct NodeAnswers {
        /// The settings, the folder.
        folders: Vec<(Map<String, Value>, String)>,
        /// The storage's type, the settings, the fingerprint, where it is in words.
        destinations: Vec<(String, Map<String, Value>, String, String)>,
    }

    #[test]
    fn backups_go_on_to_the_place_they_went_to_before_the_update() -> Result<(), serde_json::Error>
    {
        let node: NodeAnswers =
            serde_json::from_str(include_str!("../tests/fixtures/node_backup_places.json"))?;
        assert!(node.folders.len() > 15 && node.destinations.len() > 15);
        for (config, folder) in &node.folders {
            let set = config.get("folder").and_then(Value::as_str);
            assert_eq!(&normalize_backup_folder(set), folder, "{config:?}");
        }
        for (kind, config, fingerprint, location) in &node.destinations {
            assert_eq!(
                &destination_fingerprint(kind, config),
                fingerprint,
                "{kind} {config:?}"
            );
            assert_eq!(
                &describe_destination(kind, config),
                location,
                "{kind} {config:?}"
            );
        }
        Ok(())
    }

    #[test]
    fn a_destination_is_the_same_whatever_its_key_and_says_where_it_is() {
        let azure = config(json!({ "accountName": "acme", "container": "backups" }));
        let other_cloud = config(json!({ "accountName": "acme", "container": "backups",
                                         "cloud": "usgovernment" }));
        let fingerprint = destination_fingerprint("azure-blob-storage", &azure);
        assert_ne!(
            fingerprint,
            destination_fingerprint("azure-blob-storage", &other_cloud)
        );
        assert_eq!(
            fingerprint,
            destination_fingerprint(
                "azure-blob-storage",
                &config(json!({ "accountName": "acme", "container": "backups",
                                "cloud": "", "authentication": "sas" }))
            )
        );
        // An endpoint that is not an address is kept as it was written.
        let odd = config(json!({ "endpoint": "minio:9000", "bucket": "b" }));
        assert_ne!(
            destination_fingerprint("s3-compatible", &odd),
            destination_fingerprint("s3", &odd)
        );
        let unparsed = config(json!({ "endpoint": "minio 9000", "bucket": "b" }));
        assert_eq!(
            destination_fingerprint("s3-compatible", &unparsed),
            destination_fingerprint(
                "s3-compatible",
                &config(json!({ "endpoint": "minio 9000", "bucket": "b", "region": "r" }))
            )
        );
        assert_ne!(
            destination_fingerprint("s3-compatible", &unparsed),
            destination_fingerprint("s3-compatible", &odd)
        );
        assert_eq!(
            describe_destination("s3-compatible", &odd),
            "minio:9000/b/oneuptime/backups/"
        );

        for (kind, settings, said) in [
            ("s3", json!({ "bucket": "b", "folder": "f" }), "s3://b/f/"),
            (
                "google-cloud-storage",
                json!({ "bucket": "b" }),
                "gs://b/oneuptime/backups/",
            ),
            (
                "s3-compatible",
                json!({ "endpoint": "https://minio.acme.test:9000/", "bucket": "b" }),
                "minio.acme.test:9000/b/oneuptime/backups/",
            ),
            (
                "azure-blob-storage",
                json!({ "accountName": "acme", "container": "c" }),
                "acme/c/oneuptime/backups/",
            ),
            ("tape", json!({ "folder": "f" }), "f/"),
        ] {
            assert_eq!(
                describe_destination(kind, &config(settings)),
                said,
                "{kind}"
            );
        }
    }

    #[test]
    fn a_backup_recorded_without_a_fingerprint_is_known_by_its_storage() -> Result<(), String> {
        let settings = config(json!({ "bucket": "b", "region": "eu-west-1", "accessKeyId": "AK" }));
        let secrets = config(json!({ "secretAccessKey": "the-secret-key" }));
        let destination = BackupDestination {
            destination_type: "s3".to_string(),
            storage: BackupStorage::new(
                "s3",
                &settings,
                &secrets,
                SsrfPolicy::default(),
                ProxyConfig::default(),
            )?,
            config: settings,
            secrets,
        };
        assert!(destination.holds(None, None));
        assert!(destination.holds(None, Some("s3")));
        assert!(!destination.holds(None, Some("azure-blob-storage")));
        assert!(destination.holds(Some(&destination.fingerprint()), Some("azure-blob-storage")));
        let printed = format!("{destination:?}");
        assert!(
            printed.contains("s3") && !printed.contains("the-secret-key"),
            "{printed}"
        );
        Ok(())
    }

    #[test]
    fn a_manifest_that_names_no_trigger_is_of_a_backup_a_person_asked_for() -> Result<(), String> {
        let manifest = BackupManifest::parse(
            json!({
                "schemaVersion": 1,
                "backupId": "b",
                "name": "20261201T020000Z-0f3a9c1b",
                "startedAt": "2026-12-01T02:00:00Z",
                "finishedAt": "2026-12-01T02:10:00Z",
                "oneuptimeVersion": "18.8.0",
            })
            .to_string()
            .as_bytes(),
        )?;
        assert_eq!(manifest.trigger, "manual");
        assert_eq!(manifest.reads_encryption("sec", None), None);

        let mut with_check = manifest.clone();
        with_check.encryption_check = Some(BackupManifest::encryption_check_of("old"));
        assert_eq!(with_check.reads_encryption("old", None), Some(true));
        assert_eq!(with_check.reads_encryption("new", Some("old")), Some(true));
        assert_eq!(with_check.reads_encryption("wrong", None), Some(false));
        with_check.encryption_check = Some(ENCRYPTION_CHECK_TEXT.to_string());
        assert_eq!(with_check.reads_encryption("wrong", None), Some(false));
        Ok(())
    }
}
