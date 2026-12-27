//! Cloud bucket watched paths collected as tables for Data Observability (Node's
//! `StoragePaths.ts` and `StoragePathCollector.ts` at `9d77202ce4e`).
//!
//! Each watched path of an AWS S3 bucket, Google Cloud Storage bucket, or Azure Storage Account
//! is listed page by page (names, sizes, and modification times — never object contents) up to
//! [`MAX_OBJECTS_LISTED_PER_PATH`] objects, producing a [`CollectedTable`] of kind
//! `"Storage Path"`. The bucket is read by Data Security's readers, which sign in as every read
//! of a cloud connection does.

use crate::data_observability::asset_facts::asset_kind;
use crate::data_observability::js::clamp_utf16;
use crate::data_observability::table_health::{CollectedTable, TableHealthSnapshot};
use crate::data_security::content_scan::object_store::{
    AwsS3ObjectStoreReader, AzureBlobObjectStoreReader, GcsObjectStoreReader, Listed,
    ObjectStoreReader,
};
use crate::data_security::kinds::kind;
use chrono::{DateTime, Utc};
use ou_domain_core::cloud_savings::cloud::ConnectionSettings;
use ou_domain_core::cloud_savings::clouds::Clouds;
use std::collections::HashSet;

/// Object store kinds whose watched paths can be collected as tables (`OBJECT_STORE_KINDS`).
pub const OBJECT_STORE_KINDS: [&str; 3] = [
    "AWS S3 Bucket",
    "Google Cloud Storage Bucket",
    "Azure Storage Account",
];

/// Most watched paths kept per bucket store (`MAX_WATCHED_PATHS_PER_STORE`).
pub const MAX_WATCHED_PATHS_PER_STORE: usize = 50;
const MAX_WATCHED_PATH_LENGTH: usize = 500;
/// Most objects listed under one watched path before a reading is marked incomplete.
pub const MAX_OBJECTS_LISTED_PER_PATH: usize = 10_000;
const OBJECTS_PER_PAGE: usize = 1_000;

/// Whether `kind` is one of the cloud object store kinds (`isObjectStoreKind`).
pub fn is_object_store_kind(kind: Option<&str>) -> bool {
    kind.is_some_and(|k| OBJECT_STORE_KINDS.contains(&k))
}

/// Cleans and deduplicates newline-separated watched paths (`readWatchedPaths`).
pub fn read_watched_paths(value: Option<&str>) -> Vec<String> {
    let Some(text) = value else {
        return Vec::new();
    };
    let mut paths = Vec::new();
    let mut seen = HashSet::new();
    for line in text.split('\n') {
        let trimmed = line.trim().trim_start_matches('/');
        let path = clamp_utf16(trimmed, MAX_WATCHED_PATH_LENGTH).into_owned();
        if !path.is_empty() && seen.insert(path.clone()) {
            paths.push(path);
            if paths.len() >= MAX_WATCHED_PATHS_PER_STORE {
                break;
            }
        }
    }
    paths
}

/// Normalizes watched paths for storage (`normalizeWatchedPaths`).
pub fn normalize_watched_paths(value: Option<&str>) -> Option<String> {
    let paths = read_watched_paths(value);
    (!paths.is_empty()).then(|| paths.join("\n"))
}

/// Target container/bucket and prefix for one watched path (`readStoragePathTarget`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoragePathTarget {
    pub container: String,
    pub prefix: String,
}

pub fn read_storage_path_target(
    kind: Option<&str>,
    store_name: &str,
    path: &str,
) -> Option<StoragePathTarget> {
    if kind != Some("Azure Storage Account") {
        return Some(StoragePathTarget {
            container: store_name.to_string(),
            prefix: path.to_string(),
        });
    }
    let (container, prefix) = match path.find('/') {
        Some(idx) => (&path[..idx], &path[idx + 1..]),
        None => (path, ""),
    };
    (!container.is_empty()).then(|| StoragePathTarget {
        container: container.to_string(),
        prefix: prefix.to_string(),
    })
}

/// A bucket, or a storage account, as its cloud is asked for it.
#[derive(Debug)]
pub(crate) struct CloudStore<'a> {
    pub(crate) clouds: &'a Clouds,
    pub(crate) settings: &'a ConnectionSettings,
    pub(crate) kind: &'a str,
    /// What it is called in its cloud.
    pub(crate) name: &'a str,
    pub(crate) region: &'a str,
    pub(crate) account_number: &'a str,
}

impl CloudStore<'_> {
    /// What reads a bucket, or a storage account's `container`.
    pub(crate) fn open(&self, container: &str) -> Result<Box<dyn ObjectStoreReader>, String> {
        let (clouds, settings) = (self.clouds.clone(), self.settings.clone());
        let (region, account) = (self.region, self.account_number);
        Ok(match self.kind {
            kind::AWS_S3_BUCKET => {
                let bucket =
                    AwsS3ObjectStoreReader::new(clouds, settings, self.name, region, account)?;
                Box::new(bucket)
            }
            kind::GCP_STORAGE_BUCKET => {
                Box::new(GcsObjectStoreReader::new(clouds, settings, self.name)?)
            }
            kind::AZURE_STORAGE_ACCOUNT => {
                let blobs =
                    AzureBlobObjectStoreReader::new(clouds, settings, self.name, container)?;
                Box::new(blobs)
            }
            other => return Err(format!("Unsupported object store kind: {other}")),
        })
    }
}

/// Aggregated metadata for one watched path (`StoragePathReading`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoragePathReading {
    pub object_count: u64,
    pub size_in_bytes: u64,
    pub newest_object_at: Option<DateTime<Utc>>,
    pub is_complete: bool,
}

/// Lists up to [`MAX_OBJECTS_LISTED_PER_PATH`] objects under `prefix` (`readStoragePath`).
pub async fn read_storage_path(
    reader: &dyn ObjectStoreReader,
    prefix: &str,
) -> Result<StoragePathReading, String> {
    let mut reading = StoragePathReading {
        object_count: 0,
        size_in_bytes: 0,
        newest_object_at: None,
        is_complete: true,
    };
    let mut next_token: Option<String> = None;

    loop {
        let page = reader
            .list_objects(
                Listed::Under(prefix),
                next_token.as_deref(),
                OBJECTS_PER_PAGE,
            )
            .await?;

        for obj in page.objects {
            reading.object_count += 1;
            reading.size_in_bytes = reading.size_in_bytes.saturating_add(obj.size_in_bytes);
            if let Some(lm) = obj.last_modified {
                if reading.newest_object_at.is_none_or(|cur| lm > cur) {
                    reading.newest_object_at = Some(lm);
                }
            }
        }

        next_token = page.next_token;
        if next_token.is_some() && reading.object_count as usize >= MAX_OBJECTS_LISTED_PER_PATH {
            reading.is_complete = false;
            break;
        }
        if next_token.is_none() {
            break;
        }
    }

    Ok(reading)
}

/// Converts a [`StoragePathReading`] into a [`CollectedTable`] (`toStoragePathTable`).
pub fn to_storage_path_table(
    container: &str,
    prefix: &str,
    reading: &StoragePathReading,
    now: DateTime<Utc>,
) -> CollectedTable {
    let seconds_since_change = reading.newest_object_at.map(|newest| {
        let diff = (now - newest).num_seconds();
        if diff > 0 {
            diff as u64
        } else {
            0
        }
    });
    CollectedTable {
        schema: container.to_string(),
        name: if prefix.is_empty() {
            "/".to_string()
        } else {
            prefix.to_string()
        },
        kind: asset_kind::STORAGE_PATH.to_string(),
        estimated_rows: reading.is_complete.then_some(reading.object_count),
        size_in_bytes: reading.is_complete.then_some(reading.size_in_bytes),
        write_count: None,
        seconds_since_change,
        read_count: None,
        seconds_since_read: None,
        columns: None,
        columns_are_inferred: false,
        is_change_time_from_data: false,
        columns_not_read: false,
        entity_set_name: None,
    }
}

/// Collects all watched paths of one cloud bucket into a [`TableHealthSnapshot`]
/// (`collectStoragePaths`). An error is why its cloud lets nobody in, for any of the paths.
pub async fn collect_storage_paths<F>(
    kind: Option<&str>,
    store_name: &str,
    paths: &[String],
    mut open_reader: F,
    now: DateTime<Utc>,
) -> Result<TableHealthSnapshot, String>
where
    F: FnMut(&str) -> Result<Box<dyn ObjectStoreReader>, String>,
{
    let mut tables = Vec::new();
    let mut warnings = Vec::new();
    let mut is_complete = true;
    let mut is_signed_in = false;

    for path in paths {
        let Some(target) = read_storage_path_target(kind, store_name, path) else {
            warnings.push(format!("{path} names no container."));
            continue;
        };

        let reader = match open_reader(&target.container) {
            Ok(r) => r,
            Err(err) => {
                is_complete = false;
                warnings.push(format!("{path} could not be listed: {err}"));
                continue;
            }
        };
        if !is_signed_in {
            reader.sign_in().await?;
            is_signed_in = true;
        }

        match read_storage_path(reader.as_ref(), &target.prefix).await {
            Ok(reading) => {
                if !reading.is_complete {
                    warnings.push(format!(
                        "{path} holds more than {MAX_OBJECTS_LISTED_PER_PATH} objects, so its count, size and newest object are not exact. Name a narrower path."
                    ));
                } else if reading.object_count == 0 {
                    warnings.push(format!("{path} holds no objects."));
                }
                tables.push(to_storage_path_table(
                    &target.container,
                    &target.prefix,
                    &reading,
                    now,
                ));
            }
            Err(err) => {
                is_complete = false;
                warnings.push(format!("{path} could not be listed: {err}"));
            }
        }
    }

    Ok(TableHealthSnapshot {
        engine: "storage".to_string(),
        collected_at: now,
        tables,
        is_complete,
        warnings,
        target: None,
        check_results: None,
        seconds_since_stats_reset: None,
        lineage: None,
        is_view_lineage_complete: false,
        spend: None,
        skipped_tables: None,
        unwatched_tables: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data_security::content_scan::object_store::{
        ObjectStoreListPage, ObjectStoreObject,
    };
    use async_trait::async_trait;
    use ou_domain_core::cloud_savings::aws::AwsKeys;
    use serde_json::{json, Map};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use uuid::Uuid;

    #[test]
    fn normalizes_watched_paths_and_targets() {
        let paths = read_watched_paths(Some(" /exports/daily/ \nexports/daily/\n\n/raw/events/"));
        assert_eq!(paths, vec!["exports/daily/", "raw/events/"]);
        assert!(read_watched_paths(None).is_empty());
        let target = |kind, path| {
            read_storage_path_target(Some(kind), "acme-lake", path)
                .map(|target| (target.container, target.prefix))
        };
        let is = |container: &str, prefix: &str| Some((container.into(), prefix.into()));
        assert_eq!(
            target(kind::AZURE_STORAGE_ACCOUNT, "landing/daily/2026/"),
            is("landing", "daily/2026/")
        );
        assert_eq!(
            target(kind::AZURE_STORAGE_ACCOUNT, "landing"),
            is("landing", "")
        );
        assert_eq!(target(kind::AZURE_STORAGE_ACCOUNT, ""), None);
        assert_eq!(
            target(kind::AWS_S3_BUCKET, "exports/"),
            is("acme-lake", "exports/")
        );
    }

    fn noon() -> DateTime<Utc> {
        DateTime::from_timestamp(1_780_315_200, 0).unwrap_or_default()
    }

    /// A container that holds what its name says, and counts who signs in.
    struct Container {
        name: String,
        sign_ins: Arc<AtomicUsize>,
    }

    impl Container {
        fn open(name: &str, sign_ins: &Arc<AtomicUsize>) -> Box<dyn ObjectStoreReader> {
            Box::new(Self {
                name: name.to_string(),
                sign_ins: Arc::clone(sign_ins),
            })
        }
    }

    #[async_trait]
    impl ObjectStoreReader for Container {
        fn description(&self) -> &str {
            &self.name
        }

        async fn sign_in(&self) -> Result<(), String> {
            self.sign_ins.fetch_add(1, Ordering::SeqCst);
            match self.name.as_str() {
                "locked" => Err("Nobody is let in.".to_string()),
                _ => Ok(()),
            }
        }

        async fn list_objects(
            &self,
            listed: Listed<'_>,
            next_token: Option<&str>,
            max_keys: usize,
        ) -> Result<ObjectStoreListPage, String> {
            assert_eq!(listed, Listed::Under("daily/"));
            let object = |minutes_ago: i64| ObjectStoreObject {
                key: "daily/part".to_string(),
                size_in_bytes: 10,
                last_modified: Some(noon() - chrono::Duration::minutes(minutes_ago)),
                etag: None,
            };
            let (objects, next) = match (self.name.as_str(), next_token) {
                ("two-pages", None) => (vec![object(50)], Some("2")),
                ("two-pages", _) => (vec![object(30), object(40)], None),
                ("huge", _) => (vec![object(1); max_keys], Some("more")),
                ("denied", _) => return Err("Access is denied.".to_string()),
                _ => (Vec::new(), None),
            };
            Ok(ObjectStoreListPage {
                objects,
                folders: Vec::new(),
                next_token: next.map(str::to_string),
                archived: Vec::new(),
            })
        }

        async fn read_object_start(&self, _: &str, _: usize) -> Result<Vec<u8>, String> {
            Err("What an object holds is not read.".to_string())
        }
    }

    #[tokio::test]
    async fn each_path_says_what_it_holds_or_why_that_is_not_known() -> Result<(), String> {
        let sign_ins = Arc::new(AtomicUsize::new(0));
        let paths = ["two-pages", "empty", "huge", "denied", "closed", ""]
            .map(|container| format!("{container}/daily/"));
        let open = |container: &str| match container {
            "closed" => Err("Its name is not one.".to_string()),
            name => Ok(Container::open(name, &sign_ins)),
        };
        let kind = Some(kind::AZURE_STORAGE_ACCOUNT);
        let read = collect_storage_paths(kind, "acmelake", &paths, open, noon()).await?;

        let tables: Vec<_> = read
            .tables
            .iter()
            .map(|table| {
                let holds = (table.estimated_rows, table.size_in_bytes);
                (table.schema.as_str(), holds, table.seconds_since_change)
            })
            .collect();
        assert_eq!(
            tables,
            [
                ("two-pages", (Some(3), Some(30)), Some(30 * 60)),
                ("empty", (Some(0), Some(0)), None),
                ("huge", (None, None), Some(60)),
            ]
        );
        assert_eq!(
            read.warnings,
            [
                "empty/daily/ holds no objects.",
                "huge/daily/ holds more than 10000 objects, so its count, size and newest object are not exact. Name a narrower path.",
                "denied/daily/ could not be listed: Access is denied.",
                "closed/daily/ could not be listed: Its name is not one.",
                "/daily/ names no container.",
            ]
        );
        assert!(!read.is_complete);
        assert_eq!(sign_ins.load(Ordering::SeqCst), 1);
        Ok(())
    }

    /// Whom a cloud does not let in reads none of the paths, and does not ask again for each.
    #[tokio::test]
    async fn a_failed_sign_in_is_said_once_for_all_paths() {
        let sign_ins = Arc::new(AtomicUsize::new(0));
        let paths = ["locked/daily/", "locked/weekly/"].map(str::to_string);
        let open = |name: &str| Ok(Container::open(name, &sign_ins));
        let kind = Some(kind::AZURE_STORAGE_ACCOUNT);
        let read = collect_storage_paths(kind, "acmelake", &paths, open, noon()).await;
        assert_eq!(read.err().as_deref(), Some("Nobody is let in."));
        assert_eq!(sign_ins.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn a_store_is_opened_in_its_own_cloud() -> Result<(), String> {
        let server = AwsKeys {
            access_key_id: "AKIAEXAMPLE".to_string(),
            secret_access_key: "a made-up secret".to_string(),
            session_token: None,
        };
        let clouds = Clouds::local("http://cloud.example.com", server)?;
        let settings = ConnectionSettings {
            project_id: Uuid::nil(),
            connection_id: Uuid::nil(),
            provider: "azure".to_string(),
            config: Map::from_iter([
                ("tenantId".to_string(), json!("contoso.onmicrosoft.com")),
                (
                    "clientId".to_string(),
                    json!("11111111-2222-3333-4444-555555555555"),
                ),
            ]),
            secrets: Map::from_iter([("clientSecret".to_string(), json!("a made-up secret"))]),
        };
        let opened = |kind, name| {
            let store = CloudStore {
                clouds: &clouds,
                settings: &settings,
                kind,
                name,
                region: "",
                account_number: "",
            };
            store
                .open("landing")
                .map(|reader| reader.description().to_string())
        };
        assert_eq!(opened(kind::AWS_S3_BUCKET, "acmelake")?, "s3://acmelake");
        assert_eq!(
            opened(kind::GCP_STORAGE_BUCKET, "acmelake")?,
            "gs://acmelake"
        );
        assert_eq!(
            opened(kind::AZURE_STORAGE_ACCOUNT, "acmelake")?,
            "http://cloud.example.com/azure-blob/acmelake/landing"
        );
        for (kind, name) in [
            (kind::AWS_S3_BUCKET, "Our exports"),
            (kind::GCP_STORAGE_BUCKET, "Our exports"),
            (kind::AZURE_STORAGE_ACCOUNT, "Our exports"),
            (kind::GCP_BIGQUERY_DATASET, "acmelake"),
        ] {
            assert!(opened(kind, name).is_err(), "{kind}: {name}");
        }
        Ok(())
    }
}
