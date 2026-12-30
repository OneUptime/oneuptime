//! Unified blob storage abstraction (`ou-blob`) built on `object_store`.
//!
//! Defaults to a local persistent directory (**zero MinIO required**) and
//! supports S3 / R2 / MinIO, GCS, Azure Blob, and in-memory backends via env config.

use bytes::Bytes;
use futures::TryStreamExt;
use object_store::aws::AmazonS3Builder;
use object_store::azure::MicrosoftAzureBuilder;
use object_store::gcp::GoogleCloudStorageBuilder;
use object_store::local::LocalFileSystem;
use object_store::memory::InMemory;
use object_store::path::Path as StorePath;
use object_store::{ObjectStore, ObjectStoreExt, PutPayload};
use ou_config::EnvSource;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::Arc;
use thiserror::Error;

/// Blob storage errors.
#[derive(Debug, Error)]
pub enum BlobError {
    /// Invalid or path-traversal key.
    #[error("invalid blob key '{0}'")]
    InvalidKey(String),
    /// Requested object does not exist.
    #[error("blob not found: '{0}'")]
    NotFound(String),
    /// Configuration or backend initialization failed.
    #[error("blob store configuration error: {0}")]
    Config(String),
    /// Underlying `object_store` I/O failure.
    #[error("blob store I/O error: {0}")]
    Storage(String),
}

impl From<object_store::Error> for BlobError {
    fn from(err: object_store::Error) -> Self {
        match err {
            object_store::Error::NotFound { path, .. } => Self::NotFound(path),
            other => Self::Storage(other.to_string()),
        }
    }
}

/// Metadata for a stored blob object.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BlobMeta {
    /// Logical key path.
    pub key: String,
    /// Size in bytes.
    pub size: usize,
    /// Optional ETag string.
    pub e_tag: Option<String>,
    /// Last modification time as Unix epoch seconds, when known by the backend (`#21812`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_modified_unix_secs: Option<i64>,
}

/// Supported `ou-blob` backend configurations.
#[derive(Clone, PartialEq, Eq)]
pub enum BlobBackendConfig {
    /// Default local persistent filesystem directory (zero MinIO required).
    LocalFs {
        /// Root directory on disk (created automatically if missing).
        root_dir: PathBuf,
    },
    /// Ephemeral in-memory store for tests.
    Memory,
    /// S3 / R2 / MinIO-compatible bucket.
    S3 {
        /// Bucket name.
        bucket: String,
        /// Optional AWS region (default `us-east-1`).
        region: String,
        /// Optional custom endpoint URL (e.g. R2 or MinIO).
        endpoint: Option<String>,
        /// Access key ID.
        access_key_id: Option<String>,
        /// Secret access key.
        secret_access_key: Option<String>,
    },
    /// Google Cloud Storage bucket.
    Gcs {
        /// Bucket name.
        bucket: String,
    },
    /// Azure Blob Storage container.
    Azure {
        /// Storage account name.
        account: String,
        /// Container name.
        container: String,
        /// Access key.
        access_key: Option<String>,
    },
}

impl std::fmt::Debug for BlobBackendConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::LocalFs { root_dir } => f
                .debug_struct("LocalFs")
                .field("root_dir", root_dir)
                .finish(),
            Self::Memory => f.write_str("Memory"),
            Self::S3 {
                bucket,
                region,
                endpoint,
                access_key_id,
                secret_access_key,
            } => f
                .debug_struct("S3")
                .field("bucket", bucket)
                .field("region", region)
                .field("endpoint", endpoint)
                .field(
                    "access_key_id",
                    &access_key_id.as_ref().map(|_| "[REDACTED]"),
                )
                .field(
                    "secret_access_key",
                    &secret_access_key.as_ref().map(|_| "[REDACTED]"),
                )
                .finish(),
            Self::Gcs { bucket } => f.debug_struct("Gcs").field("bucket", bucket).finish(),
            Self::Azure {
                account,
                container,
                access_key,
            } => f
                .debug_struct("Azure")
                .field("account", account)
                .field("container", container)
                .field("access_key", &access_key.as_ref().map(|_| "[REDACTED]"))
                .finish(),
        }
    }
}

impl BlobBackendConfig {
    /// Resolves `BlobBackendConfig` from environment variables alongside whether
    /// the caller explicitly configured `BLOB_STORE_BACKEND` or `BLOB_STORE_LOCAL_DIR`.
    pub fn from_env_with_explicit(env: &EnvSource) -> Result<(Self, bool), BlobError> {
        let explicit_backend = env.get_non_empty("BLOB_STORE_BACKEND");
        let explicit_dir = env.get_non_empty("BLOB_STORE_LOCAL_DIR");
        let is_explicit = explicit_backend.is_some() || explicit_dir.is_some();
        let backend = explicit_backend
            .unwrap_or_else(|| "local".to_string())
            .to_ascii_lowercase();
        let config = match backend.as_str() {
            "local" | "fs" => {
                let dir = explicit_dir.unwrap_or_else(|| "./data/blobs".to_string());
                Self::LocalFs {
                    root_dir: PathBuf::from(dir),
                }
            }
            "memory" => Self::Memory,
            "s3" | "r2" | "minio" => {
                let bucket = env.get_non_empty("BLOB_STORE_S3_BUCKET").ok_or_else(|| {
                    BlobError::Config("BLOB_STORE_S3_BUCKET is required".to_string())
                })?;
                Self::S3 {
                    bucket,
                    region: env
                        .get_non_empty("BLOB_STORE_S3_REGION")
                        .unwrap_or_else(|| "us-east-1".to_string()),
                    endpoint: env.get_non_empty("BLOB_STORE_S3_ENDPOINT"),
                    access_key_id: env.get_non_empty("BLOB_STORE_S3_ACCESS_KEY_ID"),
                    secret_access_key: env.get_non_empty("BLOB_STORE_S3_SECRET_ACCESS_KEY"),
                }
            }
            "gcs" => {
                let bucket = env.get_non_empty("BLOB_STORE_GCS_BUCKET").ok_or_else(|| {
                    BlobError::Config("BLOB_STORE_GCS_BUCKET is required".to_string())
                })?;
                Self::Gcs { bucket }
            }
            "azure" => {
                let account = env
                    .get_non_empty("BLOB_STORE_AZURE_ACCOUNT")
                    .ok_or_else(|| {
                        BlobError::Config("BLOB_STORE_AZURE_ACCOUNT is required".to_string())
                    })?;
                let container =
                    env.get_non_empty("BLOB_STORE_AZURE_CONTAINER")
                        .ok_or_else(|| {
                            BlobError::Config("BLOB_STORE_AZURE_CONTAINER is required".to_string())
                        })?;
                Self::Azure {
                    account,
                    container,
                    access_key: env.get_non_empty("BLOB_STORE_AZURE_ACCESS_KEY"),
                }
            }
            other => {
                return Err(BlobError::Config(format!(
                    "unsupported BLOB_STORE_BACKEND '{other}'"
                )));
            }
        };
        Ok((config, is_explicit))
    }
}

/// Validated wrapper over an `object_store::ObjectStore`.
#[derive(Clone)]
pub struct BlobStore {
    inner: Arc<dyn ObjectStore>,
    backend_name: &'static str,
}

impl std::fmt::Debug for BlobStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BlobStore")
            .field("backend", &self.backend_name)
            .finish()
    }
}

impl BlobStore {
    /// Constructs a `BlobStore` from `BlobBackendConfig`.
    pub fn from_config(config: &BlobBackendConfig) -> Result<Self, BlobError> {
        let cfg_err = |e: object_store::Error| BlobError::Config(e.to_string());
        match config {
            BlobBackendConfig::LocalFs { root_dir } => {
                std::fs::create_dir_all(root_dir).map_err(|e| {
                    BlobError::Config(format!("failed to create {}: {e}", root_dir.display()))
                })?;
                let fs = LocalFileSystem::new_with_prefix(root_dir).map_err(cfg_err)?;
                Ok(Self {
                    inner: Arc::new(fs),
                    backend_name: "local-fs",
                })
            }
            BlobBackendConfig::Memory => Ok(Self {
                inner: Arc::new(InMemory::new()),
                backend_name: "memory",
            }),
            BlobBackendConfig::S3 {
                bucket,
                region,
                endpoint,
                access_key_id,
                secret_access_key,
            } => {
                let mut builder = AmazonS3Builder::new()
                    .with_bucket_name(bucket)
                    .with_region(region)
                    .with_allow_http(true)
                    .with_disable_bulk_delete(true);
                if let Some(ep) = endpoint {
                    builder = builder.with_endpoint(ep);
                }
                if let Some(ak) = access_key_id {
                    builder = builder.with_access_key_id(ak);
                }
                if let Some(sk) = secret_access_key {
                    builder = builder.with_secret_access_key(sk);
                }
                let store = builder.build().map_err(cfg_err)?;
                Ok(Self {
                    inner: Arc::new(store),
                    backend_name: "s3",
                })
            }
            BlobBackendConfig::Gcs { bucket } => {
                if bucket.trim().is_empty() {
                    return Err(BlobError::Config(
                        "GCS bucket name must not be empty".to_string(),
                    ));
                }
                let store = GoogleCloudStorageBuilder::new()
                    .with_bucket_name(bucket)
                    .build()
                    .map_err(cfg_err)?;
                Ok(Self {
                    inner: Arc::new(store),
                    backend_name: "gcs",
                })
            }
            BlobBackendConfig::Azure {
                account,
                container,
                access_key,
            } => {
                let mut builder = MicrosoftAzureBuilder::new()
                    .with_account(account)
                    .with_container_name(container);
                if let Some(ak) = access_key {
                    builder = builder.with_access_key(ak);
                }
                let store = builder.build().map_err(cfg_err)?;
                Ok(Self {
                    inner: Arc::new(store),
                    backend_name: "azure",
                })
            }
        }
    }

    /// Returns the active backend label (`local-fs`, `memory`, `s3`, `gcs`, `azure`).
    #[cfg(any(test, feature = "testkit"))]
    pub fn backend_name(&self) -> &'static str {
        self.backend_name
    }

    fn parse_key(key: &str) -> Result<StorePath, BlobError> {
        if key.is_empty()
            || key.starts_with('/')
            || key.contains('\0')
            || key.contains('\\')
            || key
                .split('/')
                .any(|seg| seg == ".." || seg == "." || seg.is_empty())
        {
            return Err(BlobError::InvalidKey(key.to_string()));
        }
        StorePath::parse(key).map_err(|_| BlobError::InvalidKey(key.to_string()))
    }

    /// Stores `bytes` under `key`, returning metadata.
    pub async fn put(&self, key: &str, bytes: Bytes) -> Result<BlobMeta, BlobError> {
        let path = Self::parse_key(key)?;
        let size = bytes.len();
        let res = self.inner.put(&path, PutPayload::from(bytes)).await?;
        let now_unix_secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .ok()
            .and_then(|d| i64::try_from(d.as_secs()).ok());
        Ok(BlobMeta {
            key: key.to_string(),
            size,
            e_tag: res.e_tag,
            last_modified_unix_secs: now_unix_secs,
        })
    }

    /// Reads the complete bytes of `key`.
    pub async fn get(&self, key: &str) -> Result<Bytes, BlobError> {
        let path = Self::parse_key(key)?;
        let res = self.inner.get(&path).await?;
        Ok(res.bytes().await?)
    }

    /// Reads object metadata without downloading payload bytes.
    pub async fn head(&self, key: &str) -> Result<BlobMeta, BlobError> {
        let path = Self::parse_key(key)?;
        let meta = self.inner.head(&path).await?;
        Ok(BlobMeta {
            key: key.to_string(),
            size: usize::try_from(meta.size).unwrap_or(usize::MAX),
            e_tag: meta.e_tag,
            last_modified_unix_secs: Some(meta.last_modified.timestamp()),
        })
    }

    /// Deletes an object at `key`.
    pub async fn delete(&self, key: &str) -> Result<(), BlobError> {
        let path = Self::parse_key(key)?;
        self.inner.delete(&path).await?;
        Ok(())
    }

    /// Lists all object keys under `prefix` (or all keys if `prefix` is empty).
    pub async fn list_prefix(&self, prefix: &str) -> Result<Vec<BlobMeta>, BlobError> {
        let store_prefix = if prefix.is_empty() {
            None
        } else {
            Some(Self::parse_key(prefix)?)
        };
        let metas: Vec<object_store::ObjectMeta> =
            self.inner.list(store_prefix.as_ref()).try_collect().await?;
        let mut out: Vec<BlobMeta> = metas
            .into_iter()
            .map(|m| BlobMeta {
                key: m.location.to_string(),
                size: usize::try_from(m.size).unwrap_or(usize::MAX),
                e_tag: m.e_tag,
                last_modified_unix_secs: Some(m.last_modified.timestamp()),
            })
            .collect();
        out.sort_by(|a, b| a.key.cmp(&b.key));
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    impl BlobBackendConfig {
        /// Resolves `BlobBackendConfig` from environment variables (`BLOB_STORE_BACKEND`),
        /// defaulting to `LocalFs` at `BLOB_STORE_LOCAL_DIR` (default `./data/blobs`).
        fn from_env(env: &EnvSource) -> Result<Self, BlobError> {
            Self::from_env_with_explicit(env).map(|(config, _)| config)
        }
    }

    #[tokio::test]
    async fn local_fs_and_memory_round_trip_and_path_traversal_refusal(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempdir()?;
        let local_cfg = BlobBackendConfig::LocalFs {
            root_dir: dir.path().join("blobs"),
        };
        let local = BlobStore::from_config(&local_cfg)?;
        assert_eq!(format!("{local:?}"), r#"BlobStore { backend: "local-fs" }"#);
        assert_eq!(local.backend_name(), "local-fs");

        let mem = BlobStore::from_config(&BlobBackendConfig::Memory)?;
        assert_eq!(mem.backend_name(), "memory");

        for store in [&local, &mem] {
            let meta = store
                .put(
                    "replays/proj-1/chunk-0.bin",
                    Bytes::from_static(b"hello-blob"),
                )
                .await?;
            assert_eq!(meta.size, 10);
            assert_eq!(
                store.get("replays/proj-1/chunk-0.bin").await?,
                Bytes::from_static(b"hello-blob")
            );
            let head = store.head("replays/proj-1/chunk-0.bin").await?;
            assert_eq!(head.size, 10);

            store
                .put("replays/proj-1/chunk-1.bin", Bytes::from_static(b"second"))
                .await?;
            let listed = store.list_prefix("replays/proj-1").await?;
            assert_eq!(listed.len(), 2);
            let all = store.list_prefix("").await?;
            assert_eq!(all.len(), 2);

            store.delete("replays/proj-1/chunk-0.bin").await?;
            assert!(matches!(
                store.get("replays/proj-1/chunk-0.bin").await,
                Err(BlobError::NotFound(_))
            ));
            assert!(matches!(
                store.head("replays/proj-1/chunk-0.bin").await,
                Err(BlobError::NotFound(_))
            ));

            // Path traversal and object_store parser rejection
            for bad_key in ["", "/etc/passwd", "a/../b", "a/./b", "a//b", "a\0b", "a/"] {
                assert!(matches!(
                    store.put(bad_key, Bytes::from_static(b"x")).await,
                    Err(BlobError::InvalidKey(_))
                ));
            }
        }
        Ok(())
    }

    #[tokio::test]
    async fn keys_with_control_characters_are_refused_before_reaching_the_store(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let store = BlobStore::from_config(&BlobBackendConfig::Memory)?;
        // `object_store` refuses a path segment holding an ASCII control character; the
        // caller gets the same InvalidKey as for a traversal, never a storage error.
        for key in ["logs/line\nbreak.txt", "tab\tkey", "bell\u{7}", "del\u{7f}"] {
            assert!(matches!(
                store.put(key, Bytes::from_static(b"x")).await,
                Err(BlobError::InvalidKey(k)) if k == key
            ));
            assert!(matches!(
                store.get(key).await,
                Err(BlobError::InvalidKey(_))
            ));
            assert!(matches!(
                store.head(key).await,
                Err(BlobError::InvalidKey(_))
            ));
            assert!(matches!(
                store.delete(key).await,
                Err(BlobError::InvalidKey(_))
            ));
            assert!(matches!(
                store.list_prefix(key).await,
                Err(BlobError::InvalidKey(_))
            ));
        }
        assert!(store.list_prefix("").await?.is_empty());
        Ok(())
    }

    #[test]
    fn env_config_parses_all_backends() -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(
            BlobBackendConfig::from_env(&EnvSource::new())?,
            BlobBackendConfig::LocalFs {
                root_dir: PathBuf::from("./data/blobs")
            }
        );
        assert_eq!(
            BlobBackendConfig::from_env(&EnvSource::from_pairs([(
                "BLOB_STORE_BACKEND",
                "memory"
            )]))?,
            BlobBackendConfig::Memory
        );

        let s3_cfg = BlobBackendConfig::from_env(&EnvSource::from_pairs([
            ("BLOB_STORE_BACKEND", "s3"),
            ("BLOB_STORE_S3_BUCKET", "ou-blobs"),
            ("BLOB_STORE_S3_ENDPOINT", "http://127.0.0.1:9000"),
            ("BLOB_STORE_S3_ACCESS_KEY_ID", "minioadmin"),
            ("BLOB_STORE_S3_SECRET_ACCESS_KEY", "minioadmin"),
        ]))?;
        let s3 = BlobStore::from_config(&s3_cfg)?;
        assert_eq!(s3.backend_name(), "s3");
        // S3 without optional endpoint / credentials, and invalid empty bucket triggering cfg_err
        let s3_minimal = BlobStore::from_config(&BlobBackendConfig::S3 {
            bucket: "ou-minimal".to_string(),
            region: "us-east-1".to_string(),
            endpoint: None,
            access_key_id: None,
            secret_access_key: None,
        })?;
        assert_eq!(s3_minimal.backend_name(), "s3");
        assert!(BlobStore::from_config(&BlobBackendConfig::Azure {
            account: "ouacct".to_string(),
            container: "blobs".to_string(),
            access_key: Some("!!!not-valid-base64!!!".to_string()),
        })
        .is_err());

        let gcs_cfg = BlobBackendConfig::from_env(&EnvSource::from_pairs([
            ("BLOB_STORE_BACKEND", "gcs"),
            ("BLOB_STORE_GCS_BUCKET", "ou-gcs"),
        ]))?;
        assert!(matches!(gcs_cfg, BlobBackendConfig::Gcs { .. }));

        let az_cfg = BlobBackendConfig::from_env(&EnvSource::from_pairs([
            ("BLOB_STORE_BACKEND", "azure"),
            ("BLOB_STORE_AZURE_ACCOUNT", "ouacct"),
            ("BLOB_STORE_AZURE_CONTAINER", "blobs"),
            (
                "BLOB_STORE_AZURE_ACCESS_KEY",
                "c2VjcmV0a2V5c2VjcmV0a2V5c2VjcmV0a2V5",
            ),
        ]))?;
        let az = BlobStore::from_config(&az_cfg)?;
        assert_eq!(az.backend_name(), "azure");
        let az_no_key = BlobStore::from_config(&BlobBackendConfig::Azure {
            account: "ouacct".to_string(),
            container: "blobs".to_string(),
            access_key: None,
        })?;
        assert_eq!(az_no_key.backend_name(), "azure");

        // Error cases
        assert!(BlobBackendConfig::from_env(&EnvSource::from_pairs([(
            "BLOB_STORE_BACKEND",
            "s3"
        )]))
        .is_err());
        assert!(BlobBackendConfig::from_env(&EnvSource::from_pairs([(
            "BLOB_STORE_BACKEND",
            "gcs"
        )]))
        .is_err());
        assert!(BlobBackendConfig::from_env(&EnvSource::from_pairs([(
            "BLOB_STORE_BACKEND",
            "azure"
        )]))
        .is_err());
        assert!(BlobBackendConfig::from_env(&EnvSource::from_pairs([
            ("BLOB_STORE_BACKEND", "azure"),
            ("BLOB_STORE_AZURE_ACCOUNT", "acct"),
        ]))
        .is_err());
        assert!(BlobBackendConfig::from_env(&EnvSource::from_pairs([(
            "BLOB_STORE_BACKEND",
            "ftp"
        )]))
        .is_err());

        // Exercise BlobStore::from_config error & GCS paths
        let dir = tempfile::tempdir()?;
        let blocking_file = dir.path().join("not-a-dir");
        std::fs::write(&blocking_file, b"x")?;
        assert!(BlobStore::from_config(&BlobBackendConfig::LocalFs {
            root_dir: blocking_file.join("sub"),
        })
        .is_err());
        assert_eq!(BlobStore::from_config(&gcs_cfg)?.backend_name(), "gcs");
        let io_err = BlobError::from(object_store::Error::Generic {
            store: "test",
            source: Box::new(std::io::Error::other("boom")),
        });
        assert!(io_err.to_string().contains("boom"));
        Ok(())
    }

    #[test]
    fn blob_backend_config_redacts_secrets_in_debug() {
        let s3 = BlobBackendConfig::S3 {
            bucket: "b".into(),
            region: "us-east-1".into(),
            endpoint: None,
            access_key_id: Some("AKIA_SECRET_ID".into()),
            secret_access_key: Some("S3_SUPER_SECRET".into()),
        };
        let s3_dbg = format!("{s3:?}");
        assert!(s3_dbg.contains("[REDACTED]"));
        assert!(!s3_dbg.contains("AKIA_SECRET_ID"));
        assert!(!s3_dbg.contains("S3_SUPER_SECRET"));

        let az = BlobBackendConfig::Azure {
            account: "acct".into(),
            container: "c".into(),
            access_key: Some("AZURE_SUPER_SECRET".into()),
        };
        let az_dbg = format!("{az:?}");
        assert!(az_dbg.contains("[REDACTED]"));
        assert!(!az_dbg.contains("AZURE_SUPER_SECRET"));

        let local = BlobBackendConfig::LocalFs {
            root_dir: PathBuf::from("/tmp/blobs"),
        };
        assert!(format!("{local:?}").contains("/tmp/blobs"));
        assert_eq!(format!("{:?}", BlobBackendConfig::Memory), "Memory");
        let gcs = BlobBackendConfig::Gcs {
            bucket: "my-gcs-bucket".into(),
        };
        assert!(format!("{gcs:?}").contains("my-gcs-bucket"));

        // Backslash keys are refused across all platforms.
        assert!(matches!(
            BlobStore::parse_key(r"a\..\b"),
            Err(BlobError::InvalidKey(_))
        ));
        assert!(matches!(
            BlobStore::parse_key(r"folder\file.txt"),
            Err(BlobError::InvalidKey(_))
        ));
        // Empty GCS bucket and malformed Azure access key fail config validation cleanly.
        assert!(matches!(
            BlobStore::from_config(&BlobBackendConfig::Gcs {
                bucket: String::new(),
            }),
            Err(BlobError::Config(_))
        ));
        assert!(matches!(
            BlobStore::from_config(&BlobBackendConfig::Azure {
                account: "acct".into(),
                container: "c".into(),
                access_key: Some("not-valid-base64!!!".into()),
            }),
            Err(BlobError::Config(_))
        ));
    }
}
