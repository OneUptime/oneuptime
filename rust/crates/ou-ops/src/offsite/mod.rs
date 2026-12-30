//! Off-site backup copy (`BACKUP_OFFSITE_DESTINATION` in `config.env`,
//! `Scripts/Install/BackupOffsite.sh`): copies the PostgreSQL dump, its
//! ClickHouse folder (when made), and optionally `config.env` encrypted with
//! `BACKUP_OFFSITE_PASSPHRASE` (OpenSSL AES-256-CBC + PBKDF2-SHA256 600,000
//! iterations), then verifies sizes and prunes copies older than
//! `BACKUP_KEEP_DAYS`.
//!
//! Supported destinations:
//! - `/abs/path`: a mounted directory on this server (local filesystem copy)
//! - `s3://bucket[/prefix]`: Amazon S3 or S3-compatible storage (MinIO, R2,
//!   B2, Wasabi) via `object_store::aws::AmazonS3`
//! - `sftp://user@host[:port][/path]`: SFTP over SSH via pinned `rclone`
//!   container (`rclone/rclone:1.68.2`) with secrets passed in env vars only.

use std::fmt;
use std::fs;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use aes::cipher::{block_padding::Pkcs7, BlockEncryptMut, KeyIvInit};
use aws_lc_rs::pbkdf2;
use bytes::Bytes;
use chrono::{DateTime, Utc};
use futures::TryStreamExt;
use object_store::aws::AmazonS3Builder;
use object_store::path::Path as ObjectPath;
use object_store::{ObjectStore, ObjectStoreExt};
use rand::RngCore;
use tokio::io::AsyncReadExt;

use crate::console::Console;
use crate::dumps::{clickhouse_folder, dated_name, day_of, human_size, names_in};
use crate::runner::{Command, Input, Runner};
use crate::settings::Environment;
use crate::CONFIG_FILE;
#[cfg(any(test, feature = "testkit"))]
use aes::cipher::BlockDecryptMut;

type Aes256CbcEnc = cbc::Encryptor<aes::Aes256>;
#[cfg(any(test, feature = "testkit"))]
type Aes256CbcDec = cbc::Decryptor<aes::Aes256>;

mod local;
mod s3;
mod s3_streaming;
mod sftp;

use local::copy_to_local;
use s3::{build_s3_store, copy_to_s3, s3_object_path};
pub use s3::{upload_file_to_s3_with_chunk_size, upload_file_to_s3_with_limits};
pub use s3_streaming::{s3_part_size, s3_part_size_for_limit, S3_MAX_PARTS};
use sftp::{copy_to_sftp, rclone_command, sftp_target_of};

pub(super) struct OffsiteCopyJob<'a> {
    pub(super) env: &'a Environment,
    pub(super) install_folder: &'a Path,
    pub(super) backup_folder: &'a Path,
    pub(super) dest: &'a OffsiteDestination,
    pub(super) dump_name: &'a str,
    pub(super) keep_days: i64,
    pub(super) ch_folder_name: Option<&'a str>,
}

pub const RCLONE_IMAGE: &str = "rclone/rclone:1.68.2";
/// The OpenSSL decrypt command shown when `config.env` is copied encrypted.
pub const DECRYPT_COMMAND: &str = "openssl enc -d -aes-256-cbc -md sha256 -pbkdf2 -iter 600000";
/// Streaming part size for S3 multipart uploads (8 MiB, above S3's 5 MiB minimum part size).
pub const S3_MULTIPART_CHUNK_SIZE: usize = 8 * 1024 * 1024;
const SALTED_HEADER: &[u8; 8] = b"Salted__";
const PBKDF2_ITERATIONS: u32 = 600_000;

/// Parsed, validated off-site backup destination.
#[derive(Clone, PartialEq, Eq)]
pub enum OffsiteDestination {
    /// A mounted folder on this server.
    Local {
        /// Canonical / normalized absolute path.
        path: PathBuf,
    },
    /// Amazon S3 or S3-compatible bucket + optional prefix.
    S3 {
        /// Bucket name.
        bucket: String,
        /// Optional key prefix without leading or trailing slashes.
        prefix: String,
        /// Optional AWS region (defaults to `us-east-1`).
        region: String,
        /// Optional custom HTTP/HTTPS endpoint (MinIO, R2, B2, Wasabi).
        endpoint: Option<String>,
        /// Optional static access key ID (paired with `secret_access_key`).
        access_key_id: Option<String>,
        /// Optional static secret access key.
        secret_access_key: Option<String>,
    },
    /// SFTP server accessed via SSH key and `known_hosts` through rclone.
    Sftp {
        /// SSH username.
        user: String,
        /// SSH hostname.
        host: String,
        /// SSH port (default `22`).
        port: String,
        /// Path after `sftp://user@host[:port]/`, without trailing slashes.
        path: String,
        /// Local private key file path.
        ssh_key: PathBuf,
        /// Local `known_hosts` file path.
        known_hosts: PathBuf,
        /// Optional `IMAGE_REGISTRY` prefix for the rclone image.
        image_registry: String,
    },
}

impl fmt::Debug for OffsiteDestination {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Local { path } => f.debug_struct("Local").field("path", path).finish(),
            Self::S3 {
                bucket,
                prefix,
                region,
                endpoint,
                access_key_id,
                secret_access_key,
            } => f
                .debug_struct("S3")
                .field("bucket", bucket)
                .field("prefix", prefix)
                .field("region", region)
                .field("endpoint", endpoint)
                .field("access_key_id", access_key_id)
                .field(
                    "secret_access_key",
                    &secret_access_key.as_ref().map(|_| "[REDACTED]"),
                )
                .finish(),
            Self::Sftp {
                user,
                host,
                port,
                path,
                ssh_key,
                known_hosts,
                image_registry,
            } => f
                .debug_struct("Sftp")
                .field("user", user)
                .field("host", host)
                .field("port", port)
                .field("path", path)
                .field("ssh_key", ssh_key)
                .field("known_hosts", known_hosts)
                .field("image_registry", image_registry)
                .finish(),
        }
    }
}

impl OffsiteDestination {
    /// How the destination is shown to humans (never includes secrets).
    pub fn shown(&self) -> String {
        match self {
            Self::Local { path } => path.display().to_string(),
            Self::S3 { bucket, prefix, .. } => {
                if prefix.is_empty() {
                    format!("s3://{bucket}")
                } else {
                    format!("s3://{bucket}/{prefix}")
                }
            }
            Self::Sftp {
                user,
                host,
                port,
                path,
                ..
            } => {
                let authority = if port == "22" {
                    format!("{user}@{host}")
                } else {
                    format!("{user}@{host}:{port}")
                };
                if path.is_empty() || path == "~" {
                    format!("sftp://{authority}/~")
                } else {
                    format!("sftp://{authority}/{path}")
                }
            }
        }
    }

    /// Human-readable location of `name` inside this destination.
    pub fn shown_of(&self, name: &str) -> String {
        format!("{}/{}", self.shown().trim_end_matches('/'), name)
    }

    fn rclone_sftp_target(&self) -> Option<String> {
        let Self::Sftp { path, .. } = self else {
            return None;
        };
        Some(if path.is_empty() || path == "~" {
            "offsite:".to_string()
        } else if let Some(rest) = path.strip_prefix("~/") {
            format!("offsite:{rest}")
        } else {
            format!("offsite:/{path}")
        })
    }
}

/// Replaces any configured off-site secrets in `text` with `[hidden]`.
pub fn redact_secrets(text: &str, env: &Environment) -> String {
    let mut out = text.to_string();
    for key in [
        "BACKUP_OFFSITE_ACCESS_KEY_ID",
        "BACKUP_OFFSITE_SECRET_ACCESS_KEY",
        "BACKUP_OFFSITE_PASSPHRASE",
    ] {
        if let Some(secret) = env.get(key).filter(|s| !s.is_empty()) {
            out = out.replace(secret, "[hidden]");
        }
    }
    out
}

/// Whether `BACKUP_OFFSITE_INCLUDE_CONFIG` requests copying encrypted `config.env`.
pub fn includes_config(env: &Environment) -> bool {
    matches!(
        env.get("BACKUP_OFFSITE_INCLUDE_CONFIG")
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase()
            .as_str(),
        "true"
    )
}

/// The encrypted `config.env` filename paired with `dump_name`:
/// `db-2026-12-04T0215Z-v18.3.0.backup` -> `config-2026-12-04T0215Z-v18.3.0.env.enc`.
pub fn encrypted_config_name(dump_name: &str) -> String {
    let stem = dump_name.strip_prefix("db-").unwrap_or(dump_name);
    let stem = stem.strip_suffix(".backup").unwrap_or(stem);
    format!("config-{stem}.env.enc")
}

/// Extracts the UTC stamp (`YYYY-MM-DDTHHMM`) from a dump or encrypted config filename.
pub fn file_made_at(name: &str) -> Option<String> {
    if let Some(dated) = dated_name(name).filter(|d| d.prefix == "db") {
        return Some(dated.stamp);
    }
    let rest = name.strip_prefix("config-")?.strip_suffix(".env.enc")?;
    parse_dated_stem(rest)
}

/// Extracts the UTC stamp (`YYYY-MM-DDTHHMM`) from a ClickHouse backup folder name.
pub fn clickhouse_folder_made_at(name: &str) -> Option<String> {
    let rest = name.strip_prefix("clickhouse-")?;
    parse_dated_stem(rest)
}

fn parse_dated_stem(rest: &str) -> Option<String> {
    let (stamp, version) = rest.split_once("Z-v")?;
    let bytes = stamp.as_bytes();
    let shaped = stamp.len() == 15
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && bytes[10] == b'T'
        && [&stamp[..4], &stamp[5..7], &stamp[8..10], &stamp[11..15]]
            .iter()
            .all(|part| part.bytes().all(|b| b.is_ascii_digit()));
    let version_ok = version
        .bytes()
        .next()
        .is_some_and(|first| first.is_ascii_alphanumeric())
        && version
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'+' | b'-'));
    (shaped && version_ok).then(|| stamp.to_string())
}

/// Encrypts `plaintext` with `passphrase` using OpenSSL's `-aes-256-cbc -md sha256 -pbkdf2 -iter 600000 -salt` format (`Salted__` || salt || ciphertext).
pub fn encrypt_config_bytes(plaintext: &[u8], passphrase: &str) -> Vec<u8> {
    let mut salt = [0u8; 8];
    rand::rngs::OsRng.fill_bytes(&mut salt);
    encrypt_config_bytes_with_salt(plaintext, passphrase, &salt)
}

/// Deterministic helper for testing OpenSSL PBKDF2-SHA256 AES-256-CBC encryption.
pub fn encrypt_config_bytes_with_salt(
    plaintext: &[u8],
    passphrase: &str,
    salt: &[u8; 8],
) -> Vec<u8> {
    let (key, iv) = derive_openssl_pbkdf2_key_iv(passphrase.as_bytes(), salt);
    let ciphertext =
        Aes256CbcEnc::new(&key.into(), &iv.into()).encrypt_padded_vec_mut::<Pkcs7>(plaintext);
    let mut out = Vec::with_capacity(SALTED_HEADER.len() + salt.len() + ciphertext.len());
    out.extend_from_slice(SALTED_HEADER);
    out.extend_from_slice(salt);
    out.extend_from_slice(&ciphertext);
    out
}

/// Decrypts bytes produced by [`encrypt_config_bytes`] or `openssl enc -aes-256-cbc -md sha256 -pbkdf2 -iter 600000 -salt`.
#[cfg(any(test, feature = "testkit"))]
pub fn decrypt_config_bytes(encrypted: &[u8], passphrase: &str) -> Result<Vec<u8>, String> {
    if encrypted.len() <= 16 || &encrypted[..8] != SALTED_HEADER {
        return Err("Encrypted config does not start with OpenSSL Salted__ header.".to_string());
    }
    let mut salt = [0u8; 8];
    salt.copy_from_slice(&encrypted[8..16]);
    let (key, iv) = derive_openssl_pbkdf2_key_iv(passphrase.as_bytes(), &salt);
    Aes256CbcDec::new(&key.into(), &iv.into())
        .decrypt_padded_vec_mut::<Pkcs7>(&encrypted[16..])
        .map_err(|_| "Could not decrypt encrypted config with the given passphrase.".to_string())
}

fn derive_openssl_pbkdf2_key_iv(passphrase: &[u8], salt: &[u8; 8]) -> ([u8; 32], [u8; 16]) {
    let mut derived = [0u8; 48];
    let iterations = NonZeroU32::new(PBKDF2_ITERATIONS).unwrap_or(NonZeroU32::MIN);
    pbkdf2::derive(
        pbkdf2::PBKDF2_HMAC_SHA256,
        iterations,
        salt,
        passphrase,
        &mut derived,
    );
    let mut key = [0u8; 32];
    let mut iv = [0u8; 16];
    key.copy_from_slice(&derived[..32]);
    iv.copy_from_slice(&derived[32..48]);
    (key, iv)
}

/// Parses and validates `BACKUP_OFFSITE_DESTINATION` and its companion settings.
pub fn parse_destination(
    env: &Environment,
    install_folder: &Path,
    backup_folder: Option<&Path>,
) -> Result<OffsiteDestination, String> {
    let raw = env.or("BACKUP_OFFSITE_DESTINATION", "");
    let destination = raw.trim();
    if let Some(rest) = destination.strip_prefix("s3://") {
        let (bucket, prefix) = match rest.split_once('/') {
            Some((bucket, prefix)) => (bucket, prefix.trim_end_matches('/')),
            None => (rest, ""),
        };
        let valid_bucket = bucket
            .bytes()
            .next()
            .is_some_and(|b| b.is_ascii_alphanumeric())
            && bucket
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'));
        if !valid_bucket || prefix.chars().any(char::is_control) {
            return Err("BACKUP_OFFSITE_DESTINATION is not s3://<bucket>/<folder>, such as s3://my-bucket/oneuptime. Its keys go in BACKUP_OFFSITE_ACCESS_KEY_ID and BACKUP_OFFSITE_SECRET_ACCESS_KEY, never in it.".to_string());
        }
        let access_key = env
            .get("BACKUP_OFFSITE_ACCESS_KEY_ID")
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(str::to_string);
        let secret_key = env
            .get("BACKUP_OFFSITE_SECRET_ACCESS_KEY")
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(str::to_string);
        if access_key.is_some() != secret_key.is_some() {
            return Err("BACKUP_OFFSITE_ACCESS_KEY_ID and BACKUP_OFFSITE_SECRET_ACCESS_KEY go together: set both, or neither to sign in as the server's instance role.".to_string());
        }
        let endpoint = env
            .get("BACKUP_OFFSITE_ENDPOINT")
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(str::to_string);
        if let Some(ep) = &endpoint {
            let ok = (ep.starts_with("http://") || ep.starts_with("https://"))
                && !ep.chars().any(char::is_whitespace);
            if !ok {
                return Err("BACKUP_OFFSITE_ENDPOINT is not the address of storage that speaks S3, such as https://<account id>.r2.cloudflarestorage.com.".to_string());
            }
        }
        let region = env
            .get("BACKUP_OFFSITE_REGION")
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .unwrap_or("us-east-1")
            .to_string();
        return Ok(OffsiteDestination::S3 {
            bucket: bucket.to_string(),
            prefix: prefix.to_string(),
            region,
            endpoint,
            access_key_id: access_key,
            secret_access_key: secret_key,
        });
    }

    if let Some(rest) = destination.strip_prefix("sftp://") {
        let (authority, path) = match rest.split_once('/') {
            Some((authority, path)) => (authority, path.trim_end_matches('/')),
            None => (rest, ""),
        };
        let Some((user, address)) = authority.split_once('@') else {
            return Err("BACKUP_OFFSITE_DESTINATION is not sftp://<user>@<host>/<folder>, such as sftp://backup@nas.example.com/oneuptime.".to_string());
        };
        if user.contains(':') {
            return Err("BACKUP_OFFSITE_DESTINATION has a password in it, so it was not read: npm run backup signs in over SSH with a key, BACKUP_OFFSITE_SSH_KEY. Take the password out of config.env.".to_string());
        }
        let (host, port) = match address.rsplit_once(':') {
            Some((host, port)) => (host, port),
            None => (address, "22"),
        };
        let user_ok = user
            .bytes()
            .next()
            .is_some_and(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_'))
            && user
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'));
        let host_ok = host
            .bytes()
            .next()
            .is_some_and(|b| b.is_ascii_alphanumeric())
            && host
                .bytes()
                .last()
                .is_some_and(|b| b.is_ascii_alphanumeric())
            && host
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'));
        let port_ok = (1..=5).contains(&port.len()) && port.bytes().all(|b| b.is_ascii_digit());
        if !user_ok || !host_ok || !port_ok || path.chars().any(char::is_control) {
            return Err("BACKUP_OFFSITE_DESTINATION is not sftp://<user>@<host>/<folder>, such as sftp://backup@nas.example.com/oneuptime.".to_string());
        }
        let home = env
            .get("HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/root"));
        let configured_key = env.or("BACKUP_OFFSITE_SSH_KEY", "");
        let ssh_key = if configured_key.is_empty() {
            ["id_ed25519", "id_ecdsa", "id_rsa"]
                .iter()
                .map(|name| home.join(".ssh").join(name))
                .find(|candidate| candidate.is_file())
                .ok_or_else(|| {
                    format!("There is no SSH key to sign in to {host} with: set BACKUP_OFFSITE_SSH_KEY in config.env to the file of a private key that server takes (in its ~/.ssh/authorized_keys), or make one with ssh-keygen -t ed25519.")
                })?
        } else if let Some(after_tilde) = configured_key.strip_prefix("~/") {
            home.join(after_tilde)
        } else if configured_key.starts_with('/') {
            PathBuf::from(&configured_key)
        } else {
            install_folder.join(&configured_key)
        };
        if !ssh_key.is_file() || fs::File::open(&ssh_key).is_err() {
            return Err(format!(
                "BACKUP_OFFSITE_SSH_KEY is {}, which is not a file this user can read.",
                ssh_key.display()
            ));
        }
        let known_hosts = home.join(".ssh/known_hosts");
        if !known_hosts.is_file() || fs::File::open(&known_hosts).is_err() {
            return Err(format!(
                "{} is not there to say which server {host} is. Connect to it once with ssh -p {port} {user}@{host}, which writes its key there, and run the backup again.",
                known_hosts.display()
            ));
        }
        return Ok(OffsiteDestination::Sftp {
            user: user.to_string(),
            host: host.to_string(),
            port: port.to_string(),
            path: path.to_string(),
            ssh_key,
            known_hosts,
            image_registry: env.or("IMAGE_REGISTRY", ""),
        });
    }

    if destination.starts_with('/') {
        let trimmed = destination.trim_end_matches('/');
        let path = PathBuf::from(if trimmed.is_empty() { "/" } else { trimmed });
        if !path.is_dir() {
            return Err(format!(
                "BACKUP_OFFSITE_DESTINATION is {}, which is not a folder on this server: mount the share there, or make the folder, and run the backup again.",
                path.display()
            ));
        }
        if let Some(backup_dir) = backup_folder.filter(|dir| dir.is_dir()) {
            let canon_dest = fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
            let canon_backup =
                fs::canonicalize(backup_dir).unwrap_or_else(|_| backup_dir.to_path_buf());
            if canon_dest == canon_backup {
                return Err("BACKUP_OFFSITE_DESTINATION is the folder the backups are made in: name a folder on another disk, or on another server.".to_string());
            }
        }
        return Ok(OffsiteDestination::Local { path });
    }

    Err("BACKUP_OFFSITE_DESTINATION is not a place npm run backup can copy to: it takes s3://<bucket>/<folder>, sftp://<user>@<host>/<folder>, or the absolute path of a folder, such as /mnt/nas/oneuptime.".to_string())
}

/// Copies the PostgreSQL dump, optional ClickHouse folder, and optional
/// encrypted `config.env` off this server, then verifies sizes and prunes old
/// copies when `keep_days > 0`.
#[allow(clippy::too_many_arguments)]
pub async fn copy_backup(
    env: &Environment,
    runner: &dyn Runner,
    install_folder: &Path,
    backup_folder: &Path,
    dump_name: &str,
    keep_days: i64,
    ch_folder_name: Option<&str>,
    console: &mut Console<'_>,
) -> bool {
    let dest = match parse_destination(env, install_folder, Some(backup_folder)) {
        Ok(dest) => dest,
        Err(error) => {
            console.say(&error);
            console.say(&format!(
                "The backup was not copied off this server. It is still in {}.",
                backup_folder.display()
            ));
            return false;
        }
    };
    let job = OffsiteCopyJob {
        env,
        install_folder,
        backup_folder,
        dest: &dest,
        dump_name,
        keep_days,
        ch_folder_name,
    };
    match &dest {
        OffsiteDestination::Local { path } => copy_to_local(&job, path, console),
        OffsiteDestination::S3 { .. } => copy_to_s3(&job, console).await,
        OffsiteDestination::Sftp { .. } => copy_to_sftp(&job, runner, console),
    }
}

fn collect_relative_files(root: &Path) -> Result<Vec<(String, PathBuf, u64)>, String> {
    let mut out = Vec::new();
    collect_recursive(root, root, &mut out)?;
    out.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(out)
}

fn collect_recursive(
    base: &Path,
    current: &Path,
    out: &mut Vec<(String, PathBuf, u64)>,
) -> Result<(), String> {
    let entries = fs::read_dir(current).map_err(|e| e.to_string())?;
    for entry in entries {
        let entry = entry.map_err(|e| e.to_string())?;
        let path = entry.path();
        if path.is_dir() {
            collect_recursive(base, &path, out)?;
        } else if path.is_file() {
            let rel = path
                .strip_prefix(base)
                .map_err(|e| e.to_string())?
                .to_string_lossy()
                .replace('\\', "/");
            let size = fs::metadata(&path).map_err(|e| e.to_string())?.len();
            out.push((rel, path, size));
        }
    }
    Ok(())
}

fn prepare_encrypted_config(
    env: &Environment,
    install_folder: &Path,
    dump_name: &str,
    console: &mut Console<'_>,
) -> Option<(String, Vec<u8>)> {
    let name = encrypted_config_name(dump_name);
    let passphrase = env.or("BACKUP_OFFSITE_PASSPHRASE", "");
    if passphrase.is_empty() {
        console.say("config.env was not copied off this server: BACKUP_OFFSITE_INCLUDE_CONFIG is true, and BACKUP_OFFSITE_PASSPHRASE, the passphrase it is encrypted with, is empty. Set it in config.env, and keep it somewhere other than this server.");
        return None;
    }
    let config_path = install_folder.join(CONFIG_FILE);
    let Ok(raw) = fs::read(&config_path) else {
        console.say(&format!(
            "config.env was not copied off this server: there is no config.env in {}.",
            install_folder.display()
        ));
        return None;
    };
    Some((name, encrypt_config_bytes(&raw, &passphrase)))
}

/// `BackupOffsite.sh --test`: writes, reads, lists and deletes a probe file at
/// `BACKUP_OFFSITE_DESTINATION`. Exit code: 0 ok, 1 failed, 2 could not run.
pub async fn test_destination(
    env: &Environment,
    runner: &dyn Runner,
    install_folder: &Path,
    now: DateTime<Utc>,
    console: &mut Console<'_>,
) -> i32 {
    if env.or("BACKUP_OFFSITE_DESTINATION", "").trim().is_empty() {
        console.say(
            "BACKUP_OFFSITE_DESTINATION is empty in config.env: backups stay on this server only.",
        );
        return 0;
    }
    let dest = match parse_destination(env, install_folder, None) {
        Ok(dest) => dest,
        Err(error) => {
            console.say(&error);
            return 1;
        }
    };
    let probe_name = format!(
        "oneuptime-offsite-test-{}-{}.txt",
        now.format("%Y%m%dT%H%M%SZ"),
        std::process::id()
    );
    let body = "OneUptime wrote this file to check that npm run backup can copy backups here. It is deleted right away; if it is still here, delete it.\n";
    let shown = dest.shown();
    let ok = match &dest {
        OffsiteDestination::Local { path } => {
            let probe_path = path.join(&probe_name);
            let written = fs::write(&probe_path, body).is_ok();
            let read_matches =
                written && fs::read_to_string(&probe_path).is_ok_and(|content| content == body);
            let listed = read_matches && names_in(path).contains(&probe_name);
            let deleted = fs::remove_file(&probe_path).is_ok();
            written && read_matches && listed && deleted
        }
        OffsiteDestination::S3 { .. } => {
            let (store, prefix) = match build_s3_store(&dest) {
                Ok(built) => built,
                Err(error) => {
                    console.warn(&redact_secrets(&error, env));
                    console.say(&format!("Could not initialize S3 client for {shown}."));
                    return 1;
                }
            };
            let Ok(obj_path) = s3_object_path(&prefix, &probe_name) else {
                return 1;
            };
            let written = match store.put(&obj_path, Bytes::from(body).into()).await {
                Ok(_) => true,
                Err(error) => {
                    console.warn(&redact_secrets(&error.to_string(), env));
                    false
                }
            };
            let read_ok = if written {
                match store.get(&obj_path).await {
                    Ok(res) => res
                        .bytes()
                        .await
                        .is_ok_and(|b| b.as_ref() == body.as_bytes()),
                    Err(error) => {
                        console.warn(&redact_secrets(&error.to_string(), env));
                        false
                    }
                }
            } else {
                false
            };
            let head_ok = if read_ok {
                match store.head(&obj_path).await {
                    Ok(_) => true,
                    Err(error) => {
                        console.warn(&redact_secrets(&error.to_string(), env));
                        false
                    }
                }
            } else {
                false
            };
            let deleted = match store.delete(&obj_path).await {
                Ok(_) => true,
                Err(error) => {
                    console.warn(&redact_secrets(&error.to_string(), env));
                    false
                }
            };
            written && read_ok && head_ok && deleted
        }
        OffsiteDestination::Sftp { .. } => {
            let Some(target) = dest.rclone_sftp_target() else {
                return 2;
            };
            let Some(write_cmd) = rclone_command(
                &dest,
                &["-i".to_string()],
                &["rcat".to_string(), sftp_target_of(&target, &probe_name)],
            ) else {
                return 2;
            };
            let write_res = runner.run(&write_cmd.stdin(Input::Bytes(body.as_bytes().to_vec())));
            if write_res.error.is_some() {
                if let Some(err) = &write_res.error {
                    console.warn(&redact_secrets(err, env));
                }
                return 2;
            }
            if !write_res.stderr.trim().is_empty() {
                console.warn(&redact_secrets(write_res.stderr.trim(), env));
            }
            let write_ok = write_res.succeeded();
            let read_ok = write_ok
                && rclone_command(
                    &dest,
                    &[],
                    &["cat".to_string(), sftp_target_of(&target, &probe_name)],
                )
                .is_some_and(|cmd| {
                    let res = runner.run(&cmd);
                    if !res.stderr.trim().is_empty() {
                        console.warn(&redact_secrets(res.stderr.trim(), env));
                    }
                    res.succeeded() && res.stdout == body
                });
            let deleted = rclone_command(
                &dest,
                &[],
                &[
                    "deletefile".to_string(),
                    sftp_target_of(&target, &probe_name),
                ],
            )
            .is_some_and(|cmd| {
                let res = runner.run(&cmd);
                if !res.stderr.trim().is_empty() {
                    console.warn(&redact_secrets(res.stderr.trim(), env));
                }
                res.succeeded()
            });
            write_ok && read_ok && deleted
        }
    };
    if !ok {
        console.say(&format!(
            "npm run backup could not verify write/read/list/delete at {shown}."
        ));
        return 1;
    }
    if includes_config(env) && env.or("BACKUP_OFFSITE_PASSPHRASE", "").is_empty() {
        console.say(&format!(
            "npm run backup can copy backups to {shown}, but not config.env: BACKUP_OFFSITE_INCLUDE_CONFIG is true, and BACKUP_OFFSITE_PASSPHRASE, the passphrase it is encrypted with, is empty."
        ));
        return 1;
    }
    console.say(&format!(
        "npm run backup wrote, read, listed and deleted a test file at {shown}."
    ));
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offsite_destination_debug_redacts_s3_secret_access_key() {
        let s3 = OffsiteDestination::S3 {
            bucket: "backups".to_string(),
            prefix: "prod".to_string(),
            region: "us-east-1".to_string(),
            endpoint: Some("https://minio.local".to_string()),
            access_key_id: Some("AKIAEXAMPLE".to_string()),
            secret_access_key: Some("wJalrXUtnFEMI/K7MDENG/bPxRfiCYSECRETKEY".to_string()),
        };
        let debug_text = format!("{s3:?}");
        assert!(
            !debug_text.contains("wJalrXUtnFEMI/K7MDENG/bPxRfiCYSECRETKEY"),
            "Debug must redact S3 secret_access_key: {debug_text}"
        );
        assert!(debug_text.contains("[REDACTED]"), "{debug_text}");
        assert!(debug_text.contains("AKIAEXAMPLE"), "{debug_text}");
    }
}
