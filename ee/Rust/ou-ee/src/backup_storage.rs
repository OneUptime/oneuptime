//! The storage a backup goes to (Node's `ee/Server/Backup/Storage`): Amazon S3, every storage
//! with an S3 API (MinIO, Cloudflare R2, Backblaze B2, Wasabi, Ceph...), Google Cloud Storage
//! through its XML API with an HMAC key, and Azure Blob Storage with a SAS token or an access
//! key.
//!
//! A large file goes up as it is written, in equal parts (an S3 multipart upload, Azure's
//! blocks), two at a time, and is read as it is needed, so a backup of any size is never whole on
//! this server, neither in its memory nor on its disk; an upload that fails, or is stopped, is
//! abandoned, so no half-file is left. Files are listed a page at a time, every page. A request
//! that had no answer, or that the storage was too busy for, is tried again, three times; every
//! failure says what is wrong and what to change, and never a secret. Every connection goes
//! through the egress policy
//! ([`GuardedClient`]): the destination may be on a private network, as a MinIO beside OneUptime
//! is, never on this server itself, nor at a cloud's metadata address.
//!
//! An S3 key needs `s3:PutObject`, `s3:GetObject`, `s3:ListBucket`, `s3:DeleteObject` and
//! `s3:AbortMultipartUpload` on the folder; a SAS token Read, Add, Create, Write, Delete and List
//! on the container.

use crate::audit_export::{
    azure_blob_host, encode_uri_component, encode_uri_path, sign_azure_shared_key, S3Request,
    S3SigningKey,
};
use crate::backup_engine::{
    cfg_str, clickhouse_string, normalize_backup_folder, said, GOOGLE_CLOUD_STORAGE_S3_ENDPOINT,
};
use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine as _;
use bytes::Bytes;
use chrono::Utc;
use futures::stream::{self, BoxStream};
use futures::{StreamExt, TryStreamExt};
use ou_http_kit::{GuardedClient, ProxyConfig, SsrfPolicy};
use parking_lot::Mutex;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use reqwest::{Method, Response, StatusCode};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::fmt;
use std::time::Duration;
use url::{Position, Url};

const MEBIBYTE: u64 = 1024 * 1024;

/// The smallest part of an upload: well above S3's 5 MiB floor, few enough requests for a large
/// dump.
const MIN_PART_SIZE: u64 = 16 * MEBIBYTE;

/// S3's limit on the parts of one upload.
const S3_MAX_PARTS: u64 = 10_000;

/// Azure's limit on the blocks of one blob.
const AZURE_MAX_BLOCKS: u64 = 50_000;

/// Parts of an upload sent at once: as many of them are in memory.
const PARTS_AT_ONCE: usize = 2;

/// Files deleted at once.
const DELETES_AT_ONCE: usize = 8;

/// How long a storage may stay silent before a request to it counts as dead.
const IDLE_TIMEOUT: Duration = Duration::from_secs(5 * 60);

/// The waits before each new try at a request, in this many times [`BackupStorage::retry_pace`].
const RETRY_WAITS: [u32; 3] = [1, 4, 15];

/// Azure Blob Storage's version of its API.
const AZURE_API_VERSION: &str = "2022-11-02";

const AZURE_TITLE: &str = "Azure Blob Storage";

/// The most of an error, of a manifest and of a page of a listing that is read.
const MAX_TEXT_BYTES: usize = 8 * 1024 * 1024;

/// A request that did not do what it was asked.
struct Refusal {
    message: String,
    /// Whether trying again soon can help, rather than changing a setting.
    is_retryable: bool,
}

/// One request: what it does, and to which file, if it is about one.
pub(crate) struct Ask<'a> {
    method: Method,
    key: Option<&'a str>,
    query: Vec<(&'static str, String)>,
    headers: Vec<(&'static str, String)>,
    body: Bytes,
    /// For its error: "write the backup".
    operation: &'static str,
    /// Whether a file that is not there is an answer rather than an error.
    may_be_missing: bool,
}

impl<'a> Ask<'a> {
    pub(crate) fn new(method: Method, key: Option<&'a str>, operation: &'static str) -> Self {
        Self {
            method,
            key,
            query: Vec::new(),
            headers: Vec::new(),
            body: Bytes::new(),
            operation,
            may_be_missing: false,
        }
    }

    fn query(mut self, name: &'static str, value: impl Into<String>) -> Self {
        self.query.push((name, value.into()));
        self
    }

    pub(crate) fn header(mut self, name: &'static str, value: impl Into<String>) -> Self {
        self.headers.push((name, value.into()));
        self
    }

    pub(crate) fn body(mut self, body: impl Into<Bytes>) -> Self {
        self.body = body.into();
        self
    }

    fn or_missing(mut self) -> Self {
        self.may_be_missing = true;
        self
    }
}

/// A bucket behind an S3 API.
pub(crate) struct S3 {
    /// `s3`, `s3-compatible` or `google-cloud-storage`.
    destination_type: String,
    bucket: String,
    region: String,
    /// `https://host/bucket` in the path, or `https://bucket.host` on Amazon S3.
    address: Url,
    access_key_id: String,
    secret_access_key: String,
}

/// A container of an Azure storage account.
pub(crate) struct Azure {
    account: String,
    container: String,
    /// `https://account.blob.core.windows.net`.
    service_url: String,
    /// The container's.
    address: Url,
    /// The access key, or else the SAS token.
    credential: AzureCredential,
}

enum AzureCredential {
    AccessKey(String),
    SasToken(String),
}

/// The storage behind a destination, which signs the requests to it.
pub(crate) enum Service {
    S3(S3),
    Azure(Azure),
}

/// A file there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredFile {
    /// Its whole key.
    pub key: String,
    /// Its size, in bytes.
    pub size: u64,
}

/// A backup destination's storage. Keys are whole: the folder included.
pub struct BackupStorage {
    http: GuardedClient,
    service: Service,
    folder: String,
    retry_pace: Duration,
    min_part_size: u64,
    /// The file and the ID of an S3 multipart upload that is not finished.
    begun_upload: Mutex<Option<(String, String)>>,
}

impl fmt::Debug for BackupStorage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BackupStorage")
            .field("at", &self.display_location(&self.folder))
            .finish_non_exhaustive()
    }
}

/// The value of `<tag>` in `xml`, its entities read; empty when there is none.
pub(crate) fn xml_text(xml: &str, tag: &str) -> String {
    let value = xml_blocks(xml, tag).next().unwrap_or_default();
    value
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&#39;", "'")
        .replace("&amp;", "&")
}

/// The inside of every `<tag>...</tag>` in `xml`, in order.
fn xml_blocks<'a>(xml: &'a str, tag: &str) -> impl Iterator<Item = &'a str> {
    let (open, close) = (format!("<{tag}>"), format!("</{tag}>"));
    let mut rest = xml;
    std::iter::from_fn(move || {
        let (_, after) = rest.split_once(open.as_str())?;
        let (block, next) = after.split_once(close.as_str())?;
        rest = next;
        Some(block)
    })
}

fn escape_xml(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// The part size of a file of about `expected` bytes: `smallest`, or the smallest with which
/// twice as many fit `max_parts`, in whole MiB: how large the file is, is known only once it is
/// written. Every part but the last has it: Cloudflare R2 takes nothing else.
fn part_size(expected: u64, max_parts: u64, smallest: u64) -> u64 {
    let needed = expected.saturating_mul(2).div_ceil(max_parts);
    if needed <= smallest {
        return smallest;
    }
    needed.div_ceil(MEBIBYTE) * MEBIBYTE
}

/// What a storage that answered an error says of the failure, when it says nothing more exact:
/// refused, not found, busy, or its own words.
fn describe_status(
    title: &str,
    refused: String,
    missing: String,
    status: StatusCode,
    said: &str,
    operation: &str,
    detail: &str,
) -> String {
    match status.as_u16() {
        401 | 403 => refused,
        404 => missing,
        408 | 429 | 500.. => format!("{title} is busy ({said}). Try again later."),
        _ => {
            let ending = match detail.lines().next() {
                None | Some("") => ".".to_string(),
                Some(line) => format!(": {line}"),
            };
            format!("{title} could not {operation} ({said}){ending}")
        }
    }
}

/// A setting a destination cannot do without.
fn needed(value: Option<&str>, name: &str) -> Result<String, String> {
    value
        .map(str::to_string)
        .ok_or_else(|| format!("The backup destination needs its {name}."))
}

fn address(of: String) -> Result<Url, String> {
    Url::parse(&of).map_err(|err| format!("{of} is not an address: {err}."))
}

/// The region a signature for an S3-compatible endpoint names when the settings name none, read
/// from the endpoint's host the way each provider spells it (`inferS3RegionFromEndpoint`):
/// anything else signs for us-east-1, which MinIO, Ceph and most others take.
pub fn region_of_endpoint(endpoint: &str) -> String {
    let url = Url::parse(endpoint).ok();
    let host = url.as_ref().and_then(Url::host_str).unwrap_or_default();
    let labels: Vec<&str> = host.split('.').collect();
    let is_at = |domain: &str| host == domain || host.ends_with(&format!(".{domain}"));
    let region = match labels.as_slice() {
        _ if is_at("r2.cloudflarestorage.com") => "auto",
        ["s3", region, _, _, ..]
            if is_at("backblazeb2.com") || is_at("wasabisys.com") || is_at("amazonaws.com") =>
        {
            region
        }
        [region, _, _] if is_at("digitaloceanspaces.com") => region,
        _ => "us-east-1",
    };
    region.to_string()
}

impl S3 {
    fn from_config(
        destination_type: &str,
        config: &Map<String, Value>,
        secrets: &Map<String, Value>,
    ) -> Result<Self, String> {
        let bucket = needed(cfg_str(config, "bucket"), "bucket")?;
        let given_region = cfg_str(config, "region");
        let (region, at) = match destination_type {
            "google-cloud-storage" => (
                "auto".to_string(),
                format!("{GOOGLE_CLOUD_STORAGE_S3_ENDPOINT}/{bucket}"),
            ),
            "s3-compatible" => {
                let endpoint = needed(cfg_str(config, "endpoint"), "endpoint")?;
                let region = match given_region {
                    Some(region) => region.to_string(),
                    None => region_of_endpoint(&endpoint),
                };
                (
                    region,
                    format!("{}/{bucket}", endpoint.trim_end_matches('/')),
                )
            }
            _ => {
                let region = needed(given_region, "region")?;
                let domain = if region.starts_with("cn-") {
                    "amazonaws.com.cn"
                } else {
                    "amazonaws.com"
                };
                // Amazon's certificate covers one label before the region's host.
                let at = if bucket.contains('.') {
                    format!("https://s3.{region}.{domain}/{bucket}")
                } else {
                    format!("https://{bucket}.s3.{region}.{domain}")
                };
                (region, at)
            }
        };
        Ok(Self {
            destination_type: destination_type.to_string(),
            address: address(at)?,
            bucket,
            region,
            access_key_id: needed(cfg_str(config, "accessKeyId"), "access key ID")?,
            secret_access_key: needed(cfg_str(secrets, "secretAccessKey"), "secret access key")?,
        })
    }

    fn title(&self) -> &'static str {
        match self.destination_type.as_str() {
            "s3" => "Amazon S3",
            "google-cloud-storage" => "Google Cloud Storage",
            _ => "The S3-compatible storage",
        }
    }

    /// Amazon S3 is asked to encrypt what it stores (SSE-S3); MinIO without a KMS refuses to be.
    fn encryption(&self) -> Option<(&'static str, String)> {
        (self.destination_type == "s3")
            .then(|| ("x-amz-server-side-encryption", "AES256".to_string()))
    }

    fn describe_failure(&self, folder: &str, operation: &str, response: &Answer) -> String {
        let Answer { status, body, .. } = response;
        let title = self.title();
        let bucket = &self.bucket;
        let code = xml_text(body, "Code");
        let said = response.said(&code);
        let check_bucket = if self.destination_type == "s3-compatible" {
            "Check the bucket name and the endpoint"
        } else {
            "Check the bucket name"
        };
        // Amazon S3 names the bucket's region in a header, the only one a HEAD request's error has.
        let elsewhere = response.bucket_region.clone().filter(|region| {
            code.is_empty()
                && *region != self.region
                && matches!(status.as_u16(), 301 | 307 | 400 | 403)
        });
        let in_region = |region: &str| {
            let named = match region {
                "" => String::new(),
                region => format!(" ({region})"),
            };
            format!("The bucket {bucket} is in another region{named} ({said}). Set Region to the bucket's region.")
        };
        if let Some(region) = elsewhere {
            return in_region(&region);
        }
        match code.as_str() {
            "InvalidAccessKeyId" => format!("{title} does not know this access key ({said}). Check the Access key ID."),
            "SignatureDoesNotMatch" => format!("{title} refused the signature ({said}): the secret does not belong to this access key. Check the secret."),
            "AccessDenied" | "AllAccessDisabled" => format!("{title} did not let this key {operation} ({said}). Allow it to read, write, list and delete objects in {bucket}/{folder}."),
            "NoSuchBucket" => format!("The bucket {bucket} does not exist ({said}). {check_bucket}."),
            "InvalidBucketName" => format!("{title} refused the bucket name {bucket} ({said})."),
            "AuthorizationHeaderMalformed" | "PermanentRedirect" | "IllegalLocationConstraintException" => {
                let region = xml_text(body, "Region");
                in_region(&if region.is_empty() { xml_text(body, "BucketRegion") } else { region })
            }
            "RequestTimeTooSkewed" => format!("{title} refused the request because this server's clock is too far from its own ({said}). Check the server's time."),
            "EntityTooLarge" => format!("{title} refused a part as too large ({said})."),
            "QuotaExceeded" | "StorageQuotaExceeded" => format!("{title} has no room left for the backup ({said}). Free space or raise the quota."),
            "SlowDown" | "ServiceUnavailable" | "InternalError" => format!("{title} is busy ({said}). Try again later."),
            _ if matches!(status.as_u16(), 301 | 307) => in_region(""),
            _ => describe_status(
                title,
                format!("{title} refused the key ({said}). Check it, and that it may read, write, list and delete objects in the bucket."),
                format!("{title} did not find what was asked for in {bucket} ({said}). {check_bucket}."),
                *status,
                &said,
                operation,
                &xml_text(body, "Message"),
            ),
        }
    }
}

#[cfg(test)]
fn azure_service_url(account: &str, config: &Map<String, Value>) -> String {
    match cfg_str(config, "endpoint") {
        Some(endpoint) => endpoint.trim_end_matches('/').to_string(),
        None => format!(
            "https://{}",
            azure_blob_host(account, cfg_str(config, "cloud"))
        ),
    }
}

#[cfg(not(test))]
fn azure_service_url(account: &str, config: &Map<String, Value>) -> String {
    format!(
        "https://{}",
        azure_blob_host(account, cfg_str(config, "cloud"))
    )
}

impl Azure {
    fn from_config(
        config: &Map<String, Value>,
        secrets: &Map<String, Value>,
    ) -> Result<Self, String> {
        let account = needed(cfg_str(config, "accountName"), "storage account name")?;
        let container = needed(cfg_str(config, "container"), "container")?;
        let credential = if cfg_str(config, "authentication") == Some("access-key") {
            AzureCredential::AccessKey(needed(cfg_str(secrets, "accountKey"), "access key")?)
        } else {
            // `?` and all, as the portal copies it: what follows it is the token.
            let token = cfg_str(secrets, "sasToken").map(|token| token.trim_start_matches('?'));
            AzureCredential::SasToken(needed(token.filter(|t| !t.is_empty()), "SAS token")?)
        };
        let service_url = azure_service_url(&account, config);
        Ok(Self {
            address: address(format!("{service_url}/{container}"))?,
            service_url,
            account,
            container,
            credential,
        })
    }

    fn describe_failure(&self, operation: &str, response: &Answer) -> String {
        let Answer { status, body, .. } = response;
        let title = AZURE_TITLE;
        let (account, container) = (&self.account, &self.container);
        let code = xml_text(body, "Code");
        let said = response.said(&code);
        let is_sas = matches!(self.credential, AzureCredential::SasToken(_));
        let credential = if is_sas { "SAS token" } else { "access key" };
        match code.as_str() {
            "AuthenticationFailed" if is_sas => format!("Azure refused the SAS token ({said}). It may have expired, or belong to another storage account. Create a new one for the container."),
            "AuthenticationFailed" => format!("Azure refused the access key ({said}). Check that it is a current key of the storage account {account}."),
            "AuthorizationPermissionMismatch" | "AuthorizationFailure" | "AuthorizationResourceTypeMismatch" | "AuthorizationServiceMismatch" => format!("The {credential} may not {operation} in the container {container} ({said}). Give it Read, Add, Create, Write, Delete and List on the container."),
            "ContainerNotFound" => format!("The container {container} does not exist in the storage account {account} ({said}). Create it, or check the container name."),
            "AccountIsDisabled" => format!("The storage account {account} is disabled ({said})."),
            "ServerBusy" | "InternalError" | "OperationTimedOut" => format!("{title} is busy ({said}). Try again later."),
            _ => describe_status(
                title,
                format!("Azure refused the {credential} ({said}). Check it, and that it may read, write, list and delete blobs in the container {container}."),
                format!("{title} did not find what was asked for in the container {container} ({said})."),
                *status,
                &said,
                operation,
                &xml_text(body, "Message"),
            ),
        }
    }
}

/// An error a storage answered.
struct Answer {
    status: StatusCode,
    /// The region Amazon S3 says the bucket is in.
    bucket_region: Option<String>,
    body: String,
}

impl Answer {
    /// `HTTP 403, AccessDenied`.
    fn said(&self, code: &str) -> String {
        let status = self.status.as_u16();
        match code {
            "" => format!("HTTP {status}"),
            code => format!("HTTP {status}, {code}"),
        }
    }
}

/// A request, signed: where it goes, and every header it has.
pub(crate) struct Signed {
    pub(crate) url: Url,
    pub(crate) headers: HeaderMap,
}

/// `name=value&...`, encoded, in the order both signatures read them in.
fn encode_query(query: &[(&'static str, String)]) -> String {
    let mut pairs: Vec<String> = query
        .iter()
        .map(|(name, value)| format!("{name}={}", encode_uri_component(value)))
        .collect();
    pairs.sort();
    pairs.join("&")
}

/// The address `path` has beside `at`, with `query`.
fn at_path(at: &Url, path: &str, query: &str) -> Url {
    let mut url = at.clone();
    url.set_path(path);
    url.set_query(Some(query).filter(|query| !query.is_empty()));
    url
}

/// `host`, or `host:port` when the port is not its protocol's.
fn host_of(url: &Url) -> String {
    url[Position::BeforeHost..Position::AfterPort].to_string()
}

/// The headers of a request; an error for a name or a value that no request can carry.
pub(crate) fn headers_of<'a>(
    headers: impl IntoIterator<Item = (&'a str, &'a str)>,
) -> Result<HeaderMap, String> {
    headers
        .into_iter()
        .map(|(name, value)| {
            let name = HeaderName::from_bytes(name.as_bytes()).map_err(said)?;
            let value = HeaderValue::from_str(value).map_err(|_| {
                format!("A credential or a name in {name} holds a character no request can.")
            })?;
            Ok((name, value))
        })
        .collect()
}

impl Service {
    /// The storage a destination's settings name.
    pub(crate) fn from_config(
        destination_type: &str,
        config: &Map<String, Value>,
        secrets: &Map<String, Value>,
    ) -> Result<Self, String> {
        match destination_type {
            "s3" | "s3-compatible" | "google-cloud-storage" => {
                S3::from_config(destination_type, config, secrets).map(Self::S3)
            }
            "azure-blob-storage" => Azure::from_config(config, secrets).map(Self::Azure),
            other => Err(format!("Backups cannot go to the destination {other}.")),
        }
    }

    /// The path of a file, or of the bucket or container, encoded.
    fn path_of(&self, key: Option<&str>) -> String {
        let (Self::S3(S3 { address, .. }) | Self::Azure(Azure { address, .. })) = self;
        let base = address.path().trim_end_matches('/');
        match key {
            Some(key) => format!("{base}/{}", encode_uri_path(key)),
            None if base.is_empty() => "/".to_string(),
            None => base.to_string(),
        }
    }

    pub(crate) fn sign(&self, ask: &Ask<'_>) -> Result<Signed, String> {
        let path = self.path_of(ask.key);
        let query = encode_query(&ask.query);
        let now = Utc::now();
        match self {
            Self::S3(s3) => {
                let host = host_of(&s3.address);
                // A bucket whose files nobody can change (Object Lock) takes a file, or a part of
                // one, only with a checksum. This is the one that every S3 API knows.
                let checksum =
                    (ask.method == Method::PUT).then(|| ou_crypto::md5_base64(&ask.body));
                let own: Vec<(&str, &str)> = ask
                    .headers
                    .iter()
                    .map(|(name, value)| (*name, value.as_str()))
                    .chain(checksum.iter().map(|sum| ("content-md5", sum.as_str())))
                    .collect();
                let is_signed = |name: &str| name.starts_with("x-amz-") || name == "content-md5";
                let covered: Vec<(&str, &str)> = own
                    .iter()
                    .copied()
                    .filter(|(name, _)| is_signed(name))
                    .collect();
                let key = S3SigningKey {
                    region: &s3.region,
                    access_key_id: &s3.access_key_id,
                    secret_access_key: &s3.secret_access_key,
                };
                let signature = key.sign(
                    &S3Request {
                        method: ask.method.as_str(),
                        path: &path,
                        query: &query,
                        host: &host,
                        headers: &covered,
                        payload_sha256: &hex::encode(Sha256::digest(&ask.body)),
                    },
                    now,
                );
                let signed = signature
                    .iter()
                    .map(|(name, value)| (name.as_str(), value.as_str()));
                Ok(Signed {
                    url: at_path(&s3.address, &path, &query),
                    headers: headers_of(own.into_iter().chain(signed))?,
                })
            }
            Self::Azure(azure) => {
                let date = now.format("%a, %d %b %Y %H:%M:%S GMT").to_string();
                let mut headers: Vec<(&str, &str)> =
                    vec![("x-ms-date", &date), ("x-ms-version", AZURE_API_VERSION)];
                headers.extend(
                    ask.headers
                        .iter()
                        .map(|(name, value)| (*name, value.as_str())),
                );
                let authorization = match &azure.credential {
                    AzureCredential::SasToken(_) => None,
                    AzureCredential::AccessKey(key) => {
                        let content_type = headers
                            .iter()
                            .find(|(name, _)| *name == "content-type")
                            .map_or("", |(_, value)| *value);
                        let signed: Vec<(&str, &str)> = headers
                            .iter()
                            .copied()
                            .filter(|(name, _)| name.starts_with("x-ms-"))
                            .collect();
                        let mut resource = format!("/{}{path}", azure.account);
                        let mut query = ask.query.clone();
                        query.sort();
                        for (name, value) in query {
                            resource.push_str(&format!("\n{name}:{value}"));
                        }
                        Some(sign_azure_shared_key(
                            ask.method.as_str(),
                            &azure.account,
                            key,
                            &resource,
                            u64::try_from(ask.body.len()).ok(),
                            content_type,
                            &signed,
                        )?)
                    }
                };
                let token = match &azure.credential {
                    AzureCredential::SasToken(token) => token.as_str(),
                    AzureCredential::AccessKey(_) => "",
                };
                let query = [query.as_str(), token]
                    .into_iter()
                    .filter(|part| !part.is_empty())
                    .collect::<Vec<_>>()
                    .join("&");
                if let Some(authorization) = &authorization {
                    headers.push(("authorization", authorization));
                }
                Ok(Signed {
                    url: at_path(&azure.address, &path, &query),
                    headers: headers_of(headers)?,
                })
            }
        }
    }

    fn describe_failure(&self, folder: &str, operation: &str, answer: &Answer) -> String {
        match self {
            Self::S3(s3) => s3.describe_failure(folder, operation, answer),
            Self::Azure(azure) => azure.describe_failure(operation, answer),
        }
    }

    /// Why there was no answer at all.
    fn describe_silence(&self, why: &str) -> String {
        let why = why.trim_end_matches('.');
        match self {
            Self::S3(s3) if s3.destination_type == "s3-compatible" => {
                format!("Could not reach {}: {why}. Check the endpoint.", s3.title())
            }
            Self::S3(s3) => format!("Could not reach {}: {why}.", s3.title()),
            Self::Azure(azure) => format!(
                "Could not reach {AZURE_TITLE} at {}: {why}. Check the storage account name and the cloud.",
                host_of(&azure.address)
            ),
        }
    }

    /// What no sentence may say.
    fn secrets(&self) -> &str {
        match self {
            Self::S3(s3) => &s3.secret_access_key,
            Self::Azure(Azure {
                credential: AzureCredential::AccessKey(secret) | AzureCredential::SasToken(secret),
                ..
            }) => secret,
        }
    }

    fn max_parts(&self) -> u64 {
        match self {
            Self::S3(_) => S3_MAX_PARTS,
            Self::Azure(_) => AZURE_MAX_BLOCKS,
        }
    }

    /// What a request that writes, reads, lists or deletes does, in the storage's own terms.
    fn words(&self) -> &'static Words {
        match self {
            Self::S3(_) => &Words {
                write: "write the backup",
                read: "read the backup",
                list: "list the backups",
                delete: "delete the backup",
            },
            Self::Azure(_) => &Words {
                write: "write blobs",
                read: "read blobs",
                list: "list blobs",
                delete: "delete blobs",
            },
        }
    }
}

struct Words {
    write: &'static str,
    read: &'static str,
    list: &'static str,
    delete: &'static str,
}

/// An answer's body, up to `limit` bytes of it.
async fn read_up_to(response: &mut Response, limit: usize) -> Result<Vec<u8>, reqwest::Error> {
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        body.extend_from_slice(&chunk);
        if body.len() >= limit {
            break;
        }
    }
    Ok(body)
}

/// Where an upload's parts go.
enum Upload {
    /// An S3 multipart upload's ID.
    S3(String),
    Azure,
}

impl BackupStorage {
    /// The storage a destination's settings name, reached as `policy` allows
    /// (`BackupStorageFactory.create`).
    pub fn new(
        destination_type: &str,
        config: &Map<String, Value>,
        secrets: &Map<String, Value>,
        policy: SsrfPolicy,
        proxies: ProxyConfig,
    ) -> Result<Self, String> {
        Ok(Self {
            service: Service::from_config(destination_type, config, secrets)?,
            http: GuardedClient::new(policy, proxies, IDLE_TIMEOUT).map_err(said)?,
            folder: normalize_backup_folder(cfg_str(config, "folder")),
            retry_pace: Duration::from_secs(1),
            min_part_size: MIN_PART_SIZE,
            begun_upload: Mutex::new(None),
        })
    }

    /// The same, trying a request again after `retry_pace`, then 4 and 15 times that, and
    /// sending a file larger than `part_size` in parts (tests).
    #[must_use]
    pub fn with_pace(mut self, retry_pace: Duration, part_size: u64) -> Self {
        self.retry_pace = retry_pace;
        self.min_part_size = part_size;
        self
    }

    /// The folder the backups are in, as a key starts.
    pub fn folder_prefix(&self) -> &str {
        &self.folder
    }

    /// Where a file or a folder is, in words (`describeKey`).
    pub fn display_location(&self, key: &str) -> String {
        match &self.service {
            Service::S3(s3) if s3.destination_type == "google-cloud-storage" => {
                format!("gs://{}/{key}", s3.bucket)
            }
            Service::S3(s3) => format!("s3://{}/{key}", s3.bucket),
            Service::Azure(azure) => {
                format!("{}/{}/{key}", azure.service_url, azure.container)
            }
        }
    }

    /// The place a folder has in a ClickHouse `BACKUP` or `RESTORE` statement
    /// (`getClickhouseBackupEngine`): the same one this client reaches.
    pub fn clickhouse_engine(&self, folder_key: &str) -> String {
        let quoted = |parts: &[&str]| {
            let quoted: Vec<String> = parts.iter().map(|part| clickhouse_string(part)).collect();
            quoted.join(", ")
        };
        match &self.service {
            Service::S3(s3) => {
                let path = self.service.path_of(Some(folder_key));
                let url = at_path(&s3.address, &path, "");
                format!(
                    "S3({})",
                    quoted(&[url.as_str(), &s3.access_key_id, &s3.secret_access_key])
                )
            }
            Service::Azure(azure) => {
                let (url, container) = (azure.service_url.as_str(), azure.container.as_str());
                let place = match &azure.credential {
                    AzureCredential::SasToken(token) => {
                        let connection =
                            format!("BlobEndpoint={url}/;SharedAccessSignature={token}");
                        quoted(&[&connection, container, folder_key])
                    }
                    AzureCredential::AccessKey(key) => {
                        quoted(&[url, container, folder_key, &azure.account, key])
                    }
                };
                format!("AzureBlobStorage({place})")
            }
        }
    }

    async fn try_send(&self, ask: &Ask<'_>) -> Result<Option<Response>, Refusal> {
        let Signed { url, headers } = self.service.sign(ask).map_err(|message| Refusal {
            message,
            is_retryable: false,
        })?;
        let answered = self
            .http
            .send(ask.method.clone(), url, headers, ask.body.clone())
            .await;
        let mut response = answered.map_err(|none| Refusal {
            is_retryable: none.is_worth_another_try(),
            message: self.service.describe_silence(&none.to_string()),
        })?;
        let status = response.status();
        if status.is_success() {
            return Ok(Some(response));
        }
        if status == StatusCode::NOT_FOUND && ask.may_be_missing {
            return Ok(None);
        }
        let bucket_region = response
            .headers()
            .get("x-amz-bucket-region")
            .and_then(|region| region.to_str().ok())
            .map(str::to_string);
        // What of it arrives says enough.
        let body = read_up_to(&mut response, MAX_TEXT_BYTES)
            .await
            .unwrap_or_default();
        let answer = Answer {
            status,
            bucket_region,
            body: String::from_utf8_lossy(&body).into_owned(),
        };
        Err(Refusal {
            message: self
                .service
                .describe_failure(&self.folder, ask.operation, &answer),
            is_retryable: matches!(status.as_u16(), 408 | 429 | 500..),
        })
    }

    /// Sends a request, again after a short wait when what failed is worth another try. `None`
    /// when the file it is about is not there, and it may not be.
    async fn send(&self, ask: Ask<'_>) -> Result<Option<Response>, String> {
        let mut waits = RETRY_WAITS.into_iter();
        loop {
            let refusal = match self.try_send(&ask).await {
                Ok(response) => return Ok(response),
                Err(refusal) => refusal,
            };
            match waits.next().filter(|_| refusal.is_retryable) {
                Some(wait) => tokio::time::sleep(self.retry_pace * wait).await,
                None => {
                    return Err(refusal
                        .message
                        .replace(self.service.secrets(), "[REDACTED]"))
                }
            }
        }
    }

    /// Sends a request about a file that is there, or must be (not [`Ask::or_missing`]): its
    /// answer. A missing one is a failure `send` already said.
    async fn send_present(&self, ask: Ask<'_>) -> Result<Response, String> {
        let nothing = format!("The storage answered nothing to {}.", ask.operation);
        self.send(ask).await?.ok_or(nothing)
    }

    /// A request whose answer is text.
    async fn ask_text(&self, ask: Ask<'_>) -> Result<String, String> {
        let mut response = self.send_present(ask).await?;
        let body = read_up_to(&mut response, MAX_TEXT_BYTES)
            .await
            .map_err(|_| self.cut_off())?;
        Ok(String::from_utf8_lossy(&body).into_owned())
    }

    fn cut_off(&self) -> String {
        self.service
            .describe_silence("the storage stopped sending in the middle of an answer")
    }

    /// Writes a small file.
    pub async fn put_bytes(
        &self,
        key: &str,
        data: Vec<u8>,
        content_type: &str,
    ) -> Result<(), String> {
        let mut ask = Ask::new(Method::PUT, Some(key), self.service.words().write)
            .header("content-type", content_type)
            .body(data);
        match &self.service {
            Service::S3(s3) => ask.headers.extend(s3.encryption()),
            Service::Azure(_) => ask = ask.header("x-ms-blob-type", "BlockBlob"),
        }
        self.send(ask).await.map(|_| ())
    }

    /// How large the parts of a file of about `expected` bytes are, for [`Self::put_stream`].
    pub fn part_size(&self, expected: u64) -> usize {
        let size = part_size(expected, self.service.max_parts(), self.min_part_size);
        usize::try_from(size).unwrap_or(usize::MAX)
    }

    /// Writes a file as its `parts` come, each of [`Self::part_size`], but for the last. It is
    /// there once every part is: when one is an error, nothing is.
    pub async fn put_stream(
        &self,
        key: &str,
        content_type: &str,
        mut parts: BoxStream<'_, Result<Vec<u8>, String>>,
    ) -> Result<(), String> {
        let first = parts.try_next().await?.unwrap_or_default();
        let Some(second) = parts.try_next().await? else {
            return self.put_bytes(key, first, content_type).await;
        };
        let parts = stream::iter([Ok(first), Ok(second)]).chain(parts).boxed();
        let sent = self.put_parts(key, content_type, parts).await;
        if sent.is_err() {
            self.abandon_upload().await;
        }
        sent
    }

    async fn start_upload(&self, key: &str, content_type: &str) -> Result<Upload, String> {
        let Service::S3(s3) = &self.service else {
            return Ok(Upload::Azure);
        };
        let mut ask = Ask::new(Method::POST, Some(key), "start the upload")
            .query("uploads", "")
            .header("content-type", content_type);
        ask.headers.extend(s3.encryption());
        match xml_text(&self.ask_text(ask).await?, "UploadId") {
            id if id.is_empty() => Err(format!(
                "{} did not start the upload: its answer had no upload ID.",
                s3.title()
            )),
            id => {
                *self.begun_upload.lock() = Some((key.to_string(), id.clone()));
                Ok(Upload::S3(id))
            }
        }
    }

    /// Sends every part, two at a time, and has the storage make the file of them.
    async fn put_parts(
        &self,
        key: &str,
        content_type: &str,
        parts: BoxStream<'_, Result<Vec<u8>, String>>,
    ) -> Result<(), String> {
        let upload = &self.start_upload(key, content_type).await?;
        // What the storage calls each part, in order.
        let tokens: Vec<String> = parts
            .zip(stream::iter(1..))
            .map(|(part, number)| async move { self.put_part(key, upload, number, part?).await })
            .buffered(PARTS_AT_ONCE)
            .try_collect()
            .await?;
        self.finish_upload(key, content_type, upload, &tokens)
            .await?;
        *self.begun_upload.lock() = None;
        Ok(())
    }

    async fn put_part(
        &self,
        key: &str,
        upload: &Upload,
        number: u64,
        data: Vec<u8>,
    ) -> Result<String, String> {
        let ask = Ask::new(Method::PUT, Some(key), self.service.words().write).body(data);
        match upload {
            Upload::Azure => {
                // Of the same length for every block of a blob, as Azure requires.
                let id = BASE64.encode(format!("oneuptime-block-{number:06}"));
                self.send(ask.query("comp", "block").query("blockid", id.clone()))
                    .await?;
                Ok(id)
            }
            Upload::S3(id) => {
                let ask = ask
                    .query("partNumber", number.to_string())
                    .query("uploadId", id.clone());
                let response = self.send(ask).await?;
                response
                    .as_ref()
                    .and_then(|response| response.headers().get("etag")?.to_str().ok())
                    .map(str::to_string)
                    .ok_or_else(|| {
                        format!("The storage took part {number} of the backup without an ETag.")
                    })
            }
        }
    }

    async fn finish_upload(
        &self,
        key: &str,
        content_type: &str,
        upload: &Upload,
        tokens: &[String],
    ) -> Result<(), String> {
        const XML: &str = r#"<?xml version="1.0" encoding="utf-8"?>"#;
        let ask = match upload {
            Upload::Azure => {
                let blocks: String = tokens
                    .iter()
                    .map(|id| format!("<Latest>{}</Latest>", escape_xml(id)))
                    .collect();
                Ask::new(Method::PUT, Some(key), self.service.words().write)
                    .query("comp", "blocklist")
                    .header("x-ms-blob-content-type", content_type)
                    .body(format!("{XML}<BlockList>{blocks}</BlockList>"))
            }
            Upload::S3(id) => {
                let parts: String = tokens
                    .iter()
                    .zip(1..)
                    .map(|(etag, number): (_, u64)| {
                        let etag = escape_xml(etag);
                        format!("<Part><PartNumber>{number}</PartNumber><ETag>{etag}</ETag></Part>")
                    })
                    .collect();
                Ask::new(Method::POST, Some(key), "finish the upload")
                    .query("uploadId", id.clone())
                    .body(format!(
                        "{XML}<CompleteMultipartUpload>{parts}</CompleteMultipartUpload>"
                    ))
            }
        };
        let body = self
            .ask_text(ask.header("content-type", "application/xml"))
            .await?;
        // S3 can answer 200 and still fail the upload: the error is in the body.
        if !body.contains("<Error>") {
            return Ok(());
        }
        let answer = Answer {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            bucket_region: None,
            body,
        };
        Err(self
            .service
            .describe_failure(&self.folder, "finish the upload", &answer))
    }

    /// Abandons the parts of an upload that was begun and is not finished, if there is one: it
    /// failed, or was stopped in the middle. What cannot be abandoned expires: Azure's blocks
    /// after a week, S3's parts with the bucket's rule for incomplete uploads.
    pub async fn abandon_upload(&self) {
        let begun = self.begun_upload.lock().take();
        if let Some((key, id)) = begun {
            let ask = Ask::new(Method::DELETE, Some(&key), "abandon the upload")
                .query("uploadId", id)
                .or_missing();
            let _ = self.send(ask).await;
        }
    }

    /// Reads a file as it comes, whatever its size.
    pub async fn get_stream(
        &self,
        key: &str,
    ) -> Result<BoxStream<'_, Result<Bytes, String>>, String> {
        let ask = Ask::new(Method::GET, Some(key), self.service.words().read);
        let response = self.send_present(ask).await?;
        let chunks = stream::try_unfold(response, move |mut response| async move {
            let chunk = response.chunk().await.map_err(|_| self.cut_off())?;
            Ok::<_, String>(chunk.map(|chunk| (chunk, response)))
        });
        Ok(chunks.boxed())
    }

    /// Reads a small file, whole; `None` when there is none (`readSmallObject`).
    pub async fn get_bytes(&self, key: &str, limit: usize) -> Result<Option<Vec<u8>>, String> {
        let ask = Ask::new(Method::GET, Some(key), self.service.words().read).or_missing();
        let Some(mut response) = self.send(ask).await? else {
            return Ok(None);
        };
        let body = read_up_to(&mut response, limit + 1)
            .await
            .map_err(|_| self.cut_off())?;
        if body.len() > limit {
            return Err(format!(
                "{} is larger than the {limit} bytes OneUptime reads of it.",
                self.display_location(key)
            ));
        }
        Ok(Some(body))
    }

    /// How large a file is; `None` when there is none.
    pub async fn object_size(&self, key: &str) -> Result<Option<u64>, String> {
        let ask = Ask::new(Method::HEAD, Some(key), self.service.words().read).or_missing();
        let response = self.send(ask).await?;
        Ok(response.map(|response| {
            let length = response.headers().get("content-length");
            length
                .and_then(|length| length.to_str().ok()?.parse().ok())
                .unwrap_or(0)
        }))
    }

    /// The key of every file that starts with `prefix`.
    pub async fn list_prefix(&self, prefix: &str) -> Result<Vec<String>, String> {
        let files = self.list(prefix).await?;
        Ok(files.into_iter().map(|file| file.key).collect())
    }

    /// Every file whose key starts with `prefix`.
    pub async fn list(&self, prefix: &str) -> Result<Vec<StoredFile>, String> {
        let (files, _) = self.list_all(prefix, false).await?;
        Ok(files)
    }

    /// The key of every folder right in the folder `prefix`, with the `/` it ends with. The
    /// files in them, millions in a backup of much telemetry, are not listed.
    pub async fn list_folders(&self, prefix: &str) -> Result<Vec<String>, String> {
        let (_, folders) = self.list_all(prefix, true).await?;
        Ok(folders)
    }

    /// The files whose keys start with `prefix`, or with `by_folder` only those right there, and
    /// the folders beside them.
    async fn list_all(
        &self,
        prefix: &str,
        by_folder: bool,
    ) -> Result<(Vec<StoredFile>, Vec<String>), String> {
        let mut files: Vec<StoredFile> = Vec::new();
        let mut folders: Vec<String> = Vec::new();
        let mut marker = String::new();
        loop {
            let mut ask =
                Ask::new(Method::GET, None, self.service.words().list).query("prefix", prefix);
            ask = match &self.service {
                // Version 1 of ListObjects is the one every S3 API answers.
                Service::S3(_) => ask.query("max-keys", "1000"),
                Service::Azure(_) => ask
                    .query("restype", "container")
                    .query("comp", "list")
                    .query("maxresults", "5000"),
            };
            if by_folder {
                ask = ask.query("delimiter", "/");
            }
            if !marker.is_empty() {
                ask = ask.query("marker", marker.clone());
            }
            let page = self.ask_text(ask).await?;
            let (file, key, size, folder, name) = match &self.service {
                Service::S3(_) => ("Contents", "Key", "Size", "CommonPrefixes", "Prefix"),
                Service::Azure(_) => ("Blob", "Name", "Content-Length", "BlobPrefix", "Name"),
            };
            files.extend(xml_blocks(&page, file).map(|block| StoredFile {
                key: xml_text(block, key),
                size: xml_text(block, size).parse().unwrap_or(0),
            }));
            folders.extend(xml_blocks(&page, folder).map(|block| xml_text(block, name)));
            let mut next = xml_text(&page, "NextMarker");
            if xml_text(&page, "IsTruncated") == "true" && next.is_empty() {
                // Without a delimiter S3 names none: the last key is it.
                let last = files.last().map(|file| &file.key).max(folders.last());
                next = last.cloned().unwrap_or_default();
            }
            if next.is_empty() || next == marker {
                return Ok((files, folders));
            }
            marker = next;
        }
    }

    /// Deletes every file whose key starts with `prefix` (a backup's folder), a few at a time.
    /// Answers how many: none, when the folder is already gone.
    pub async fn delete_prefix(&self, prefix: &str) -> Result<usize, String> {
        let delete = self.service.words().delete;
        let deletes = self
            .list_prefix(prefix)
            .await?
            .into_iter()
            .map(|key| async move {
                self.send(Ask::new(Method::DELETE, Some(&key), delete).or_missing())
                    .await
            });
        stream::iter(deletes)
            .buffer_unordered(DELETES_AT_ONCE)
            .try_fold(0, |deleted, _| async move { Ok(deleted + 1) })
            .await
    }
}

#[cfg(test)]
#[path = "../tests/support/object_storage.rs"]
mod object_storage;

#[cfg(test)]
mod tests {
    use super::object_storage::{ObjectStorage, Refusal as Scripted};
    use super::*;
    use ou_http_kit::AllowlistEntry;
    use serde_json::json;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn map(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap_or_default()
    }

    /// A file as it is written, in parts of `size` bytes.
    fn parts_of(file: &str, size: usize) -> BoxStream<'_, Result<Vec<u8>, String>> {
        let parts = file.as_bytes().chunks(size);
        stream::iter(parts.map(|part| Ok(part.to_vec()))).boxed()
    }

    /// The policy of a backup, and this server's own address, where the fakes are.
    fn policy() -> SsrfPolicy {
        SsrfPolicy {
            allow_private_networks: true,
            allowlist: AllowlistEntry::parse("127.0.0.1").into_iter().collect(),
            ..SsrfPolicy::default()
        }
    }

    fn storage_of(
        destination_type: &str,
        config: Value,
        secrets: Value,
    ) -> Result<BackupStorage, String> {
        let made = BackupStorage::new(
            destination_type,
            &map(config),
            &map(secrets),
            policy(),
            ProxyConfig::default(),
        );
        made.map(|storage| storage.with_pace(Duration::from_millis(1), 8))
    }

    fn s3_at(endpoint: &str) -> Result<BackupStorage, String> {
        storage_of(
            "s3-compatible",
            json!({ "endpoint": endpoint, "bucket": "b", "accessKeyId": "AK" }),
            json!({ "secretAccessKey": "s3cret" }),
        )
    }

    fn azure_at(endpoint: &str, authentication: &str) -> Result<BackupStorage, String> {
        storage_of(
            "azure-blob-storage",
            json!({ "endpoint": endpoint, "accountName": "acc", "container": "c",
                    "authentication": authentication }),
            json!({ "sasToken": "?sv=1&sig=s3cret", "accountKey": BASE64.encode("the key") }),
        )
    }

    #[test]
    fn a_destination_says_where_it_is_and_what_it_lacks() {
        let aws =
            json!({ "bucket": "b", "region": "eu-west-1", "accessKeyId": "AK", "folder": "/f" });
        let secret = json!({ "secretAccessKey": "it's" });
        let dotted = json!({ "bucket": "a.b", "region": "cn-north-1", "accessKeyId": "AK" });
        let azure = json!({ "accountName": "acc", "container": "c", "cloud": "usgov" });
        let keyed =
            json!({ "accountName": "acc", "container": "c", "authentication": "access-key" });
        for (kind, config, secrets, location, engine) in [
            (
                "s3",
                &aws,
                &secret,
                "s3://b/f/x",
                "S3('https://b.s3.eu-west-1.amazonaws.com/f/x', 'AK', 'it\\'s')",
            ),
            (
                "s3",
                &dotted,
                &secret,
                "s3://a.b/f/x",
                "S3('https://s3.cn-north-1.amazonaws.com.cn/a.b/f/x', 'AK', 'it\\'s')",
            ),
            (
                "google-cloud-storage",
                &aws,
                &secret,
                "gs://b/f/x",
                "S3('https://storage.googleapis.com/b/f/x', 'AK', 'it\\'s')",
            ),
            (
                "azure-blob-storage",
                &azure,
                &json!({ "sasToken": "??sv=1&sig=z" }),
                "https://acc.blob.core.usgovcloudapi.net/c/f/x",
                "AzureBlobStorage('BlobEndpoint=https://acc.blob.core.usgovcloudapi.net/;SharedAccessSignature=sv=1&sig=z', 'c', 'f/x')",
            ),
            (
                "azure-blob-storage",
                &keyed,
                &json!({ "accountKey": "a2V5" }),
                "https://acc.blob.core.windows.net/c/f/x",
                "AzureBlobStorage('https://acc.blob.core.windows.net', 'c', 'f/x', 'acc', 'a2V5')",
            ),
        ] {
            let storage = storage_of(kind, config.clone(), secrets.clone());
            let said = storage.as_ref().map(|storage| {
                (storage.display_location("f/x"), storage.clickhouse_engine("f/x"))
            });
            assert_eq!(said, Ok((location.to_string(), engine.to_string())), "{kind}");
        }
        let storage = storage_of("s3", aws.clone(), secret.clone());
        assert_eq!(
            storage.map(|storage| (storage.folder_prefix().to_string(), format!("{storage:?}"))),
            Ok((
                "f/".to_string(),
                "BackupStorage { at: \"s3://b/f/\", .. }".to_string()
            ))
        );
        for (kind, config, secrets, lacks) in [
            (
                "s3",
                json!({}),
                json!({}),
                "The backup destination needs its bucket.",
            ),
            (
                "s3",
                json!({ "bucket": "b" }),
                json!({}),
                "The backup destination needs its region.",
            ),
            (
                "s3",
                json!({ "bucket": "b", "region": "r" }),
                json!({}),
                "The backup destination needs its access key ID.",
            ),
            (
                "s3",
                aws,
                json!({}),
                "The backup destination needs its secret access key.",
            ),
            (
                "s3-compatible",
                json!({ "bucket": "b" }),
                json!({}),
                "The backup destination needs its endpoint.",
            ),
            (
                "s3-compatible",
                json!({ "bucket": "b", "endpoint": "minio" }),
                json!({}),
                "minio/b is not an address: relative URL without a base.",
            ),
            (
                "azure-blob-storage",
                json!({}),
                json!({}),
                "The backup destination needs its storage account name.",
            ),
            (
                "azure-blob-storage",
                json!({ "accountName": "a" }),
                json!({}),
                "The backup destination needs its container.",
            ),
            (
                "azure-blob-storage",
                azure,
                json!({}),
                "The backup destination needs its SAS token.",
            ),
            (
                "azure-blob-storage",
                keyed,
                json!({}),
                "The backup destination needs its access key.",
            ),
            (
                "azure-blob-storage",
                json!({ "accountName": "a", "container": "c", "endpoint": "here" }),
                json!({ "sasToken": "t" }),
                "here/c is not an address: relative URL without a base.",
            ),
            (
                "local",
                json!({}),
                json!({}),
                "Backups cannot go to the destination local.",
            ),
        ] {
            let refused = storage_of(kind, config, secrets).map(|_| ());
            assert_eq!(refused, Err(lacks.to_string()));
        }
    }

    #[test]
    fn the_region_is_read_from_a_providers_endpoint() {
        for (endpoint, region) in [
            ("https://abc.r2.cloudflarestorage.com", "auto"),
            ("https://s3.us-west-004.backblazeb2.com", "us-west-004"),
            ("https://s3.eu-central-2.wasabisys.com", "eu-central-2"),
            ("https://s3.wasabisys.com", "us-east-1"),
            ("https://s3.eu-west-3.amazonaws.com", "eu-west-3"),
            ("https://fra1.digitaloceanspaces.com", "fra1"),
            ("http://minio:9000", "us-east-1"),
            ("not one", "us-east-1"),
        ] {
            assert_eq!(region_of_endpoint(endpoint), region, "{endpoint}");
        }
    }

    #[test]
    fn a_part_fits_the_storages_limit_in_whole_mebibytes() {
        assert_eq!(part_size(0, S3_MAX_PARTS, MIN_PART_SIZE), MIN_PART_SIZE);
        let tebibyte = 1024 * 1024 * MEBIBYTE;
        let part = part_size(tebibyte, S3_MAX_PARTS, MIN_PART_SIZE);
        assert_eq!(part, 210 * MEBIBYTE);
        assert!((2 * tebibyte).div_ceil(part) <= S3_MAX_PARTS);
        assert_eq!(
            part_size(tebibyte, AZURE_MAX_BLOCKS, MIN_PART_SIZE),
            42 * MEBIBYTE
        );
    }

    #[test]
    fn an_s3_compatible_storage_given_a_region_signs_for_it() -> TestResult {
        let s3 = S3::from_config(
            "s3-compatible",
            &map(
                json!({ "endpoint": "https://minio.acme.test", "bucket": "b",
                         "region": "eu-central-1", "accessKeyId": "AK" }),
            ),
            &map(json!({ "secretAccessKey": "the-secret-key" })),
        )?;
        assert_eq!(s3.region, "eu-central-1");
        Ok(())
    }

    #[test]
    fn amazon_s3_signs_the_encryption_it_is_asked_for() -> TestResult {
        let s3 = S3::from_config(
            "s3",
            &map(json!({ "bucket": "b", "region": "eu-west-1", "accessKeyId": "AK" })),
            &map(json!({ "secretAccessKey": "the-secret-key" })),
        )?;
        let title = s3.title();
        let mut ask = Ask::new(Method::POST, Some("f/a b.dump"), "start the upload")
            .query("uploads", "")
            .query("a", "1/2");
        ask.headers.extend(s3.encryption());
        let service = Service::S3(s3);
        let signed = service.sign(&ask)?;
        assert_eq!(
            signed.url.as_str(),
            "https://b.s3.eu-west-1.amazonaws.com/f/a%20b.dump?a=1%2F2&uploads="
        );
        let authorization = signed.headers["authorization"].to_str()?;
        assert!(authorization.contains(
            "SignedHeaders=host;x-amz-content-sha256;x-amz-date;x-amz-server-side-encryption,"
        ));
        assert_eq!(signed.headers["x-amz-server-side-encryption"], "AES256");
        // The bucket itself, for a listing.
        assert_eq!(service.path_of(None), "/");
        assert_eq!(title, "Amazon S3");
        Ok(())
    }

    /// A bucket with Object Lock takes nothing without it, neither a file nor a part of one.
    #[test]
    fn what_an_s3_api_is_sent_to_keep_carries_a_signed_checksum() -> TestResult {
        let storage = s3_at("http://minio:9000")?;
        let write = Ask::new(Method::PUT, Some("f/a"), "write the backup").body(b"abc".as_slice());
        let signed = storage.service.sign(&write)?;
        assert_eq!(signed.headers["content-md5"], "kAFQmDzST7DWlj99KOF/cg==");
        let authorization = signed.headers["authorization"].to_str()?;
        let covered = "SignedHeaders=content-md5;host;x-amz-content-sha256;x-amz-date,";
        assert!(authorization.contains(covered), "{authorization}");
        let read = Ask::new(Method::GET, Some("f/a"), "read the backup");
        let signed = storage.service.sign(&read)?;
        assert!(!signed.headers.contains_key("content-md5"));
        Ok(())
    }

    #[test]
    fn a_failure_says_what_is_wrong_and_what_to_change() -> TestResult {
        let error = |code: &str| {
            format!("<Error><Code>{code}</Code><Message>Because.\nMore</Message></Error>")
        };
        let answer = |status: u16, body: String| -> Result<Answer, Box<dyn std::error::Error>> {
            Ok(Answer {
                status: StatusCode::from_u16(status)?,
                bucket_region: None,
                body,
            })
        };
        let minio = s3_at("http://minio:9000")?;
        let s3 = storage_of(
            "s3",
            json!({ "bucket": "b", "region": "eu-west-1", "accessKeyId": "AK" }),
            json!({ "secretAccessKey": "the-secret-key" }),
        )?;
        let gcs = storage_of(
            "google-cloud-storage",
            json!({ "bucket": "b", "accessKeyId": "AK" }),
            json!({ "secretAccessKey": "the-secret-key" }),
        )?;
        let said = |storage: &BackupStorage, answer: &Answer| {
            storage
                .service
                .describe_failure("f/", "write the backup", answer)
        };
        for (storage, status, code, words) in [
            (&s3, 403, "InvalidAccessKeyId", "Amazon S3 does not know this access key (HTTP 403, InvalidAccessKeyId). Check the Access key ID."),
            (&gcs, 403, "SignatureDoesNotMatch", "Google Cloud Storage refused the signature (HTTP 403, SignatureDoesNotMatch): the secret does not belong to this access key. Check the secret."),
            (&minio, 403, "AccessDenied", "The S3-compatible storage did not let this key write the backup (HTTP 403, AccessDenied). Allow it to read, write, list and delete objects in b/f/."),
            (&s3, 404, "NoSuchBucket", "The bucket b does not exist (HTTP 404, NoSuchBucket). Check the bucket name."),
            (&minio, 404, "NoSuchBucket", "The bucket b does not exist (HTTP 404, NoSuchBucket). Check the bucket name and the endpoint."),
            (&s3, 400, "InvalidBucketName", "Amazon S3 refused the bucket name b (HTTP 400, InvalidBucketName)."),
            (&s3, 403, "RequestTimeTooSkewed", "Amazon S3 refused the request because this server's clock is too far from its own (HTTP 403, RequestTimeTooSkewed). Check the server's time."),
            (&s3, 400, "EntityTooLarge", "Amazon S3 refused a part as too large (HTTP 400, EntityTooLarge)."),
            (&minio, 507, "QuotaExceeded", "The S3-compatible storage has no room left for the backup (HTTP 507, QuotaExceeded). Free space or raise the quota."),
            (&s3, 503, "SlowDown", "Amazon S3 is busy (HTTP 503, SlowDown). Try again later."),
            (&s3, 403, "Other", "Amazon S3 refused the key (HTTP 403, Other). Check it, and that it may read, write, list and delete objects in the bucket."),
            (&s3, 404, "NoSuchKey", "Amazon S3 did not find what was asked for in b (HTTP 404, NoSuchKey). Check the bucket name."),
            (&s3, 500, "Oops", "Amazon S3 is busy (HTTP 500, Oops). Try again later."),
            (&s3, 409, "Conflict", "Amazon S3 could not write the backup (HTTP 409, Conflict): Because."),
        ] {
            assert_eq!(said(storage, &answer(status, error(code))?), words);
        }
        assert_eq!(
            said(&s3, &answer(418, String::new())?),
            "Amazon S3 could not write the backup (HTTP 418)."
        );
        // Another region: the error's, the header's, or none it names.
        let moved =
            "<Error><Code>AuthorizationHeaderMalformed</Code><Region>us-west-2</Region></Error>";
        let redirected =
            "<Error><Code>PermanentRedirect</Code><BucketRegion>us-west-1</BucketRegion></Error>";
        for (status, header, body, named, code) in [
            (
                400,
                None,
                moved,
                " (us-west-2)",
                ", AuthorizationHeaderMalformed",
            ),
            (301, None, redirected, " (us-west-1)", ", PermanentRedirect"),
            (301, None, "", "", ""),
            (403, Some("us-east-2"), "", " (us-east-2)", ""),
        ] {
            let mut elsewhere = answer(status, body.to_string())?;
            elsewhere.bucket_region = header.map(str::to_string);
            assert_eq!(
                said(&s3, &elsewhere),
                format!("The bucket b is in another region{named} (HTTP {status}{code}). Set Region to the bucket's region.")
            );
        }

        let sas = azure_at("https://acc.example", "sas")?;
        let key = azure_at("https://acc.example", "access-key")?;
        let said = |storage: &BackupStorage, answer: &Answer| {
            storage
                .service
                .describe_failure("f/", "write blobs", answer)
        };
        for (storage, status, code, words) in [
            (&sas, 403, "AuthenticationFailed", "Azure refused the SAS token (HTTP 403, AuthenticationFailed). It may have expired, or belong to another storage account. Create a new one for the container."),
            (&key, 403, "AuthenticationFailed", "Azure refused the access key (HTTP 403, AuthenticationFailed). Check that it is a current key of the storage account acc."),
            (&sas, 403, "AuthorizationPermissionMismatch", "The SAS token may not write blobs in the container c (HTTP 403, AuthorizationPermissionMismatch). Give it Read, Add, Create, Write, Delete and List on the container."),
            (&key, 404, "ContainerNotFound", "The container c does not exist in the storage account acc (HTTP 404, ContainerNotFound). Create it, or check the container name."),
            (&key, 403, "AccountIsDisabled", "The storage account acc is disabled (HTTP 403, AccountIsDisabled)."),
            (&key, 503, "ServerBusy", "Azure Blob Storage is busy (HTTP 503, ServerBusy). Try again later."),
            (&key, 401, "Other", "Azure refused the access key (HTTP 401, Other). Check it, and that it may read, write, list and delete blobs in the container c."),
            (&sas, 404, "BlobNotFound", "Azure Blob Storage did not find what was asked for in the container c (HTTP 404, BlobNotFound)."),
            (&sas, 400, "InvalidBlockId", "Azure Blob Storage could not write blobs (HTTP 400, InvalidBlockId): Because."),
        ] {
            assert_eq!(said(storage, &answer(status, error(code))?), words);
        }
        Ok(())
    }

    #[tokio::test]
    async fn files_of_any_size_go_up_and_come_back_from_s3_and_azure() -> TestResult {
        let held = ObjectStorage::start(2).await?;
        let large = "0123456789abcdefghijKLMNOP";
        for storage in [
            s3_at(&held.endpoint)?,
            azure_at(&held.endpoint, "sas")?,
            azure_at(&held.endpoint, "access-key")?,
        ] {
            storage
                .put_bytes("f/a&b/small", b"hello".to_vec(), "text/plain")
                .await?;
            // Eight bytes a part, in the tests.
            let size = storage.part_size(26);
            assert_eq!(size, 8);
            held.take_requests();
            storage
                .put_stream("f/a&b/whole", "text/plain", parts_of("01234567", size))
                .await?;
            assert_eq!(held.take_requests().len(), 1);
            // Larger than a part: four of them, then the file they make.
            storage
                .put_stream("f/a&b/large", "text/plain", parts_of(large, size))
                .await?;
            assert!(held.take_requests().len() >= 5);
            assert_eq!(held.unfinished_uploads(), 0);
            assert_eq!(held.read("f/a&b/large"), Some(large.as_bytes().to_vec()));
            assert_eq!(held.read("f/a&b/whole"), Some(b"01234567".to_vec()));
            held.write("f/other", "kept");

            // Listed two at a time, every page.
            let keys = storage.list_prefix("f/a&b/").await?;
            assert_eq!(keys, vec!["f/a&b/large", "f/a&b/small", "f/a&b/whole"]);
            let files = storage.list("f/a&b/").await?;
            let sizes: Vec<u64> = files.iter().map(|file| file.size).collect();
            assert_eq!(sizes, vec![26, 5, 8]);
            assert_eq!(storage.object_size("f/a&b/large").await?, Some(26));
            assert_eq!(storage.object_size("f/none").await?, None);
            assert_eq!(
                storage.get_bytes("f/a&b/small", 5).await?,
                Some(b"hello".to_vec())
            );
            assert_eq!(storage.get_bytes("f/none", 5).await?, None);
            let too_large = storage.get_bytes("f/a&b/small", 4).await;
            assert!(too_large.is_err_and(|err| err
                .ends_with("f/a&b/small is larger than the 4 bytes OneUptime reads of it.")));
            let back: Vec<Bytes> = storage
                .get_stream("f/a&b/large")
                .await?
                .try_collect()
                .await?;
            assert_eq!(back.concat(), large.as_bytes());

            assert_eq!(storage.delete_prefix("f/a&b/").await?, 3);
            assert_eq!(storage.delete_prefix("f/a&b/").await?, 0);
            assert_eq!(held.keys(), vec!["f/other"]);
        }
        Ok(())
    }

    #[tokio::test]
    async fn folders_are_listed_without_the_files_in_them() -> TestResult {
        let held = ObjectStorage::start(2).await?;
        for key in [
            "f/a&b/1",
            "f/a&b/2",
            "f/a&b/c/3",
            "f/b/1",
            "f/b/2",
            "f/c/1",
            "f/d",
            "g/1",
        ] {
            held.write(key, "x");
        }
        let s3 = s3_at(&held.endpoint)?;
        for storage in [&s3, &azure_at(&held.endpoint, "sas")?] {
            // Three folders and a file, two at a time.
            assert_eq!(
                storage.list_folders("f/").await?,
                vec!["f/a&b/", "f/b/", "f/c/"]
            );
            assert_eq!(held.take_requests().len(), 2);
            assert_eq!(storage.list_folders("f/c/").await?, Vec::<String>::new());
            held.take_requests();
        }
        // A storage that does not say where the next page starts: after what it listed last.
        held.answer(Scripted {
            to: "GET ?".to_string(),
            times: 1,
            status: 200,
            headers: Vec::new(),
            body: "<ListBucketResult><Prefix>f/</Prefix><IsTruncated>true</IsTruncated><CommonPrefixes><Prefix>f/b/</Prefix></CommonPrefixes></ListBucketResult>".to_string(),
        });
        assert_eq!(s3.list_folders("f/").await?, vec!["f/b/", "f/c/"]);
        Ok(())
    }

    #[tokio::test]
    async fn a_busy_storage_is_asked_again_and_one_that_refuses_is_not() -> TestResult {
        let held = ObjectStorage::start(2).await?;
        let storage = s3_at(&held.endpoint)?;
        held.write("f/x", "there");
        held.refuse("HEAD f/x", 3, 503, "SlowDown");
        assert_eq!(storage.object_size("f/x").await?, Some(5));
        assert_eq!(held.take_requests().len(), 4);
        // Four times at most.
        held.refuse("GET f/x", 9, 500, "InternalError");
        let busy = storage.get_bytes("f/x", 9).await;
        assert_eq!(
            busy,
            Err(
                "The S3-compatible storage is busy (HTTP 500, InternalError). Try again later."
                    .to_string()
            )
        );
        assert_eq!(held.take_requests().len(), 4);
        held.refuse("GET ?", 1, 403, "AccessDenied");
        assert!(storage.delete_prefix("f/").await.is_err());
        assert_eq!(held.take_requests().len(), 1);
        // A secret the storage repeats is never said.
        held.answer(Scripted {
            to: "DELETE f/x".to_string(),
            times: 1,
            status: 400,
            headers: vec![("x-amz-bucket-region", "us-east-1".to_string())],
            body: "<Error><Code>Odd</Code><Message>s3cret</Message></Error>".to_string(),
        });
        assert_eq!(
            storage.delete_prefix("f/").await,
            Err(
                "The S3-compatible storage could not delete the backup (HTTP 400, Odd): [REDACTED]"
                    .to_string()
            )
        );
        Ok(())
    }

    #[tokio::test]
    async fn an_upload_that_fails_is_abandoned() -> TestResult {
        let held = ObjectStorage::start(2).await?;
        let file = "0123456789abcdefghij";
        let storage = s3_at(&held.endpoint)?;
        let upload = || storage.put_stream("f/dump", "text/plain", parts_of(file, 8));

        held.refuse("POST f/dump?uploads=", 1, 403, "AccessDenied");
        assert!(upload()
            .await
            .is_err_and(|err| err.contains("did not let this key start the upload")));
        let answer = |to: &str, body: &str| Scripted {
            to: to.to_string(),
            times: 1,
            status: 200,
            headers: Vec::new(),
            body: body.to_string(),
        };
        held.answer(answer("POST f/dump?uploads=", "<Nothing/>"));
        assert_eq!(
            upload().await,
            Err(
                "The S3-compatible storage did not start the upload: its answer had no upload ID."
                    .to_string()
            )
        );
        // A part it refuses, one it takes without saying which, and a finish that fails in a 200.
        held.refuse("PUT f/dump?partNumber=2", 1, 403, "AccessDenied");
        assert!(upload().await.is_err());
        held.answer(answer("PUT f/dump?partNumber=1", ""));
        assert_eq!(
            upload().await,
            Err("The storage took part 1 of the backup without an ETag.".to_string())
        );
        held.answer(answer(
            "POST f/dump?uploadId=",
            "<Error><Code>InternalError</Code></Error>",
        ));
        assert_eq!(
            upload().await,
            Err(
                "The S3-compatible storage is busy (HTTP 500, InternalError). Try again later."
                    .to_string()
            )
        );
        assert_eq!(held.unfinished_uploads(), 0);
        assert!(held.keys().is_empty());

        // What writes the file fails, in its first part or in a later one: nothing of it is
        // taken for the whole of it.
        for written in ["", "01234567", file] {
            let failing = parts_of(written, 8)
                .chain(stream::iter([Err("it stopped".to_string())]))
                .boxed();
            let sent = storage.put_stream("f/dump", "text/plain", failing).await;
            assert_eq!(sent, Err("it stopped".to_string()));
        }
        assert_eq!(held.unfinished_uploads(), 0);
        // Stopped in the middle of an upload.
        let stopped = tokio::time::timeout(
            Duration::from_millis(500),
            storage.put_stream(
                "f/dump",
                "text/plain",
                parts_of(file, 8).chain(stream::pending()).boxed(),
            ),
        );
        assert!(stopped.await.is_err());
        assert_eq!(held.unfinished_uploads(), 1);
        storage.abandon_upload().await;
        assert_eq!(held.unfinished_uploads(), 0);
        assert!(held.keys().is_empty());

        // Azure keeps uncommitted blocks to itself, and drops them after a week.
        let azure = azure_at(&held.endpoint, "sas")?;
        held.refuse("PUT f/dump?blockid=", 1, 403, "AuthorizationFailure");
        assert!(azure
            .put_stream("f/dump", "text/plain", parts_of(file, 8))
            .await
            .is_err());
        assert!(held.keys().is_empty());
        Ok(())
    }

    /// A server that promises more than it sends, then hangs up: to each of `requests`.
    async fn cut_off_server(requests: usize) -> std::io::Result<String> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let endpoint = format!("http://{}", listener.local_addr()?);
        tokio::spawn(async move {
            for _ in 0..requests {
                let (mut stream, _) = listener.accept().await?;
                let mut request = [0u8; 4096];
                let _ = stream.read(&mut request).await;
                let _ = stream
                    .write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 100\r\n\r\nhalf")
                    .await;
            }
            Ok::<(), std::io::Error>(())
        });
        Ok(endpoint)
    }

    #[tokio::test]
    async fn a_storage_that_cannot_be_reached_or_stops_is_named() -> TestResult {
        let cut_off = s3_at(&cut_off_server(3).await?)?;
        let stopped = "Could not reach The S3-compatible storage: the storage stopped sending in the middle of an answer. Check the endpoint.";
        assert_eq!(cut_off.get_bytes("x", 9).await, Err(stopped.to_string()));
        assert_eq!(cut_off.list_prefix("x").await, Err(stopped.to_string()));
        let read: Result<Vec<Bytes>, String> = cut_off.get_stream("x").await?.try_collect().await;
        assert_eq!(read, Err(stopped.to_string()));

        // Nothing listens there.
        let unreachable = azure_at("http://127.0.0.1:1", "sas")?;
        assert_eq!(
            unreachable.object_size("x").await,
            Err("Could not reach Azure Blob Storage at 127.0.0.1:1: Connection refused (os error 111). Check the storage account name and the cloud.".to_string())
        );
        // This server itself, a policy without the tests' exception refuses, at once.
        let refused = BackupStorage::new(
            "s3-compatible",
            &map(json!({ "endpoint": "http://127.0.0.1:1", "bucket": "b", "accessKeyId": "AK" })),
            &map(json!({ "secretAccessKey": "the-secret-key" })),
            SsrfPolicy {
                allow_private_networks: true,
                ..SsrfPolicy::default()
            },
            ProxyConfig::default(),
        )?;
        assert_eq!(
            refused.object_size("x").await,
            Err("Could not reach The S3-compatible storage: a private, loopback, or link-local address is blocked. Check the endpoint.".to_string())
        );
        let amazon = storage_of(
            "s3",
            json!({ "bucket": "b", "region": "r", "accessKeyId": "AK" }),
            json!({ "secretAccessKey": "the-secret-key" }),
        )?;
        assert_eq!(
            amazon.service.describe_silence("it did not answer."),
            "Could not reach Amazon S3: it did not answer."
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_credential_no_request_can_carry_is_refused() -> TestResult {
        let storage = storage_of(
            "s3-compatible",
            json!({ "endpoint": "http://127.0.0.1:1", "bucket": "b", "accessKeyId": "a\nb" }),
            json!({ "secretAccessKey": "the-secret-key" }),
        )?;
        assert_eq!(
            storage.object_size("x").await,
            Err(
                "A credential or a name in authorization holds a character no request can."
                    .to_string()
            )
        );
        let keyed = storage_of(
            "azure-blob-storage",
            json!({ "accountName": "a", "container": "c", "authentication": "access-key" }),
            json!({ "accountKey": "not base64!" }),
        )?;
        assert!(keyed
            .object_size("x")
            .await
            .is_err_and(|err| err.starts_with("Invalid Azure accountKey base64")));
        Ok(())
    }
}
