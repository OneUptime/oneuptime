//! The server's own AWS credentials, found where every AWS SDK finds them (Node's
//! `AwsDefaultCredentialChain`).
//!
//! The sources are looked in in the AWS SDKs' order, and the first one the environment sets up is
//! taken - never passed over for the next when it fails:
//!
//! 1. Environment: `AWS_ACCESS_KEY_ID` and `AWS_SECRET_ACCESS_KEY`, with `AWS_SESSION_TOKEN`.
//! 2. A profile of the AWS shared config files, when the environment names one (`AWS_PROFILE`,
//!    `AWS_CONFIG_FILE` or `AWS_SHARED_CREDENTIALS_FILE`): its keys, or its `credential_process`,
//!    run with no shell, by its full path, only from a file the server cannot change.
//! 3. Web identity (`AWS_ROLE_ARN` and `AWS_WEB_IDENTITY_TOKEN_FILE`): the token traded at STS.
//! 4. Container credentials: Amazon ECS's endpoint, or a full URI such as the EKS Pod Identity
//!    agent's, with the token from `AWS_CONTAINER_AUTHORIZATION_TOKEN_FILE` or
//!    `AWS_CONTAINER_AUTHORIZATION_TOKEN`. A full URI is plain http only to a loopback address or
//!    one of the agents.
//! 5. The EC2 instance profile (IMDSv2), unless `AWS_EC2_METADATA_DISABLED` is `true`;
//!    `AWS_EC2_METADATA_SERVICE_ENDPOINT` or `..._ENDPOINT_MODE=IPv6` point it elsewhere.
//!
//! Credentials that expire are reused until five minutes before they do, and callers that ask at
//! the same time share one fetch. A failure that would fail the same way again is remembered for
//! ten seconds. Every failure says what to change, and never holds a key, a token or a secret.

mod sts_xml;
#[cfg(test)]
mod tests;

pub use sts_xml::{
    explain_sts_error, is_allowed_container_credentials_uri, read_sts_credentials, read_sts_error,
    read_xml_element, refresh_at, sts_host,
};

use ou_runtime::job_places::WaitsOutside;
use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, NaiveDate, TimeZone, Utc};
use ou_http_kit::{causes, tls_failure_code};
use parking_lot::Mutex;
use reqwest::{redirect, Client, Method};
use serde_json::{Map, Value};

use crate::aws_credential_process::{
    run_program, split_command_line, ProcessOutcome, CREDENTIAL_PROCESS_TIMEOUT,
    MAX_CREDENTIAL_PROCESS_OUTPUT,
};
use crate::aws_shared_config::{
    is_profile_name, merge_profile, parse_shared_file, shared_config_paths, IniProfiles,
    ProfileSetting, SharedFileKind, AWS_CONFIG_FILE, AWS_PROFILE, AWS_SHARED_CREDENTIALS_FILE,
    MAX_SHARED_FILE_LENGTH,
};
use crate::email_settings::is_aws_region;
use crate::voice_sms::{node_error_code, node_fs_error};
use sts_xml::*;

/// Where credentials came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AwsCredentialSource {
    /// Keys in the server's environment.
    Environment,
    /// A profile of the shared config files.
    Profile,
    /// A web identity token traded at STS.
    WebIdentity,
    /// Amazon ECS's endpoint or another container credentials endpoint.
    Container,
    /// The EC2 instance profile.
    InstanceProfile,
}

impl AwsCredentialSource {
    /// Node's name for it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Environment => "environment",
            Self::Profile => "profile",
            Self::WebIdentity => "web-identity",
            Self::Container => "container",
            Self::InstanceProfile => "instance-profile",
        }
    }
}

/// Every source, in the AWS SDKs' order: where the chain looks by default.
pub const AWS_DEFAULT_CREDENTIAL_SOURCES: [AwsCredentialSource; 5] = [
    AwsCredentialSource::Environment,
    AwsCredentialSource::Profile,
    AwsCredentialSource::WebIdentity,
    AwsCredentialSource::Container,
    AwsCredentialSource::InstanceProfile,
];

/// Credentials the chain found.
#[derive(Clone, PartialEq, Eq)]
pub struct AwsChainCredentials {
    /// The access key's ID.
    pub access_key_id: String,
    /// Its secret.
    pub secret_access_key: String,
    /// The session token of temporary credentials.
    pub session_token: Option<String>,
    /// When they stop working; `None` for keys that do not expire on their own.
    pub expires_at: Option<DateTime<Utc>>,
    /// Where they came from.
    pub source: AwsCredentialSource,
}

impl fmt::Debug for AwsChainCredentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AwsChainCredentials")
            .field("access_key_id", &self.access_key_id)
            .field("expires_at", &self.expires_at)
            .field("source", &self.source)
            .finish_non_exhaustive()
    }
}

/// What went wrong getting credentials, in words that say what to change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AwsCredentialChainError {
    /// What happened and what to change.
    pub message: String,
    /// Whether asking again could work: the source was busy or did not answer.
    pub is_retryable: bool,
    /// Where the credentials were looked for; `None` when nothing was there.
    pub source: Option<AwsCredentialSource>,
}

impl AwsCredentialChainError {
    fn new(message: String, is_retryable: bool, source: AwsCredentialSource) -> Self {
        Self {
            message,
            is_retryable,
            source: Some(source),
        }
    }
}

impl fmt::Display for AwsCredentialChainError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for AwsCredentialChainError {}

/// The environment the chain reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AwsEnvironment {
    /// The server's own.
    Process,
    /// These variables alone (tests).
    Given(BTreeMap<String, String>),
}

impl AwsEnvironment {
    /// A variable's value, trimmed; `""` when it is not set.
    pub fn read(&self, name: &str) -> String {
        match self {
            Self::Process => std::env::var(name).unwrap_or_default().trim().to_string(),
            Self::Given(variables) => variables
                .get(name)
                .map(|value| value.trim().to_string())
                .unwrap_or_default(),
        }
    }
}

/// One request to a credential source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AwsChainHttpRequest {
    /// `GET`, `PUT` or `POST`.
    pub method: Method,
    /// Where.
    pub url: String,
    /// Its headers.
    pub headers: Vec<(String, String)>,
    /// Its body.
    pub body: Option<String>,
    /// How long it may take.
    pub timeout: Duration,
    /// Whether it goes to a service only this machine answers (the metadata service, the
    /// container agents), which is asked directly, never through the outbound proxy.
    pub direct: bool,
}

/// An answer, whatever its status.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AwsChainHttpResponse {
    /// Its HTTP status.
    pub status: u16,
    /// Its text, no longer than [`MAX_ANSWER_LENGTH`].
    pub body_text: String,
}

/// A request that got no answer: why, in a few words.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AwsChainHttpError {
    /// Why.
    pub message: String,
    /// Whether the time it was given ran out.
    pub is_timeout: bool,
}

/// Sends the chain's requests (tests hand in one of their own).
#[async_trait]
pub trait AwsChainHttpClient: Send + Sync + fmt::Debug {
    /// Sends `request`: any answer is returned, whatever its status.
    async fn send(
        &self,
        request: AwsChainHttpRequest,
    ) -> Result<AwsChainHttpResponse, AwsChainHttpError>;
}

/// The variables the chain reads.
pub const AWS_ACCESS_KEY_ID_ENV: &str = "AWS_ACCESS_KEY_ID";
/// The secret beside it.
pub const AWS_SECRET_ACCESS_KEY_ENV: &str = "AWS_SECRET_ACCESS_KEY";
/// A temporary key's session token.
pub const AWS_SESSION_TOKEN_ENV: &str = "AWS_SESSION_TOKEN";
/// The role a web identity assumes.
pub const AWS_ROLE_ARN_ENV: &str = "AWS_ROLE_ARN";
/// Where the web identity token is.
pub const AWS_WEB_IDENTITY_TOKEN_FILE_ENV: &str = "AWS_WEB_IDENTITY_TOKEN_FILE";
/// The web identity session's name.
pub const AWS_ROLE_SESSION_NAME_ENV: &str = "AWS_ROLE_SESSION_NAME";
/// A path on Amazon ECS's credentials endpoint.
pub const AWS_CONTAINER_CREDENTIALS_RELATIVE_URI_ENV: &str =
    "AWS_CONTAINER_CREDENTIALS_RELATIVE_URI";
/// Another container credentials endpoint, such as the EKS Pod Identity agent.
pub const AWS_CONTAINER_CREDENTIALS_FULL_URI_ENV: &str = "AWS_CONTAINER_CREDENTIALS_FULL_URI";
/// The container endpoint's authorization token.
pub const AWS_CONTAINER_AUTHORIZATION_TOKEN_ENV: &str = "AWS_CONTAINER_AUTHORIZATION_TOKEN";
/// Where the container endpoint's authorization token is (EKS Pod Identity).
pub const AWS_CONTAINER_AUTHORIZATION_TOKEN_FILE_ENV: &str =
    "AWS_CONTAINER_AUTHORIZATION_TOKEN_FILE";
/// Whether the instance metadata service is turned off.
pub const AWS_EC2_METADATA_DISABLED_ENV: &str = "AWS_EC2_METADATA_DISABLED";
/// Where the instance metadata service is.
pub const AWS_EC2_METADATA_SERVICE_ENDPOINT_ENV: &str = "AWS_EC2_METADATA_SERVICE_ENDPOINT";
/// `IPv6` for the metadata service's IPv6 address.
pub const AWS_EC2_METADATA_SERVICE_ENDPOINT_MODE_ENV: &str =
    "AWS_EC2_METADATA_SERVICE_ENDPOINT_MODE";
/// The server's Region.
pub const AWS_REGION_ENV: &str = "AWS_REGION";
/// The server's Region, as older SDKs read it.
pub const AWS_DEFAULT_REGION_ENV: &str = "AWS_DEFAULT_REGION";

/// Amazon ECS's credentials endpoint: a relative URI is a path on it.
pub const ECS_CREDENTIALS_ENDPOINT: &str = "http://169.254.170.2";
/// The metadata service's IPv4 address.
pub const EC2_METADATA_ENDPOINT_IPV4: &str = "http://169.254.169.254";
/// The metadata service's IPv6 address.
pub const EC2_METADATA_ENDPOINT_IPV6: &str = "http://[fd00:ec2::254]";
const EC2_METADATA_TOKEN_PATH: &str = "/latest/api/token";
const EC2_METADATA_CREDENTIALS_PATH: &str = "/latest/meta-data/iam/security-credentials/";
const EC2_METADATA_TOKEN_TTL_HEADER: &str = "X-aws-ec2-metadata-token-ttl-seconds";
const EC2_METADATA_TOKEN_HEADER: &str = "X-aws-ec2-metadata-token";
/// Six hours, as the SDKs ask; one token serves the three reads of a fetch.
const EC2_METADATA_TOKEN_TTL_SECONDS: u32 = 21_600;

/// Credentials are fetched again this long before they expire.
pub const AWS_CREDENTIALS_REFRESH_BEFORE_EXPIRY: Duration = Duration::from_secs(5 * 60);
/// Credentials a source gave without an expiry are fetched again after this.
pub const AWS_CREDENTIALS_WITHOUT_EXPIRY_REUSE: Duration = Duration::from_secs(15 * 60);
/// A failure that would fail the same way again is remembered this long.
pub const AWS_CREDENTIALS_FAILURE_MEMO: Duration = Duration::from_secs(10);

/// How long STS may take to answer.
pub const STS_TIMEOUT: Duration = Duration::from_secs(5);
/// How long a container endpoint may take.
pub const CONTAINER_CREDENTIALS_TIMEOUT: Duration = Duration::from_secs(2);
/// How long the metadata service may take, for each request.
pub const EC2_METADATA_TIMEOUT: Duration = Duration::from_secs(2);

/// The longest token file read.
pub const MAX_TOKEN_FILE_LENGTH: usize = 64 * 1024;
/// The longest answer kept.
pub const MAX_ANSWER_LENGTH: usize = 64 * 1024;
/// How much of a source's own words goes into a message.
const MAX_DETAIL_LENGTH: usize = 300;

const ROLE_SESSION_NAME_PREFIX: &str = "oneuptime";

/// What every message about missing credentials starts with.
pub const NO_AWS_CREDENTIALS_MESSAGE: &str = "This server has no AWS credentials. Give it an IAM role: IAM roles for service accounts or EKS Pod Identity on Amazon EKS, a task role on Amazon ECS, or an instance profile on Amazon EC2.";

/// The hosts a full container credentials URI may name over plain http.
const PLAIN_HTTP_CONTAINER_HOSTS: [&str; 5] = [
    "169.254.170.2",
    "169.254.170.23",
    "[fd00:ec2::23]",
    "localhost",
    "[::1]",
];

const EKS_POD_IDENTITY_HOSTS: [&str; 2] = ["169.254.170.23", "[fd00:ec2::23]"];

/// Settings of a profile that sign in a way OneUptime does not read from one.
const UNREAD_PROFILE_SIGN_INS: [&str; 4] = [
    "role_arn",
    "sso_session",
    "sso_start_url",
    "web_identity_token_file",
];

/// Whether a value can go into an HTTP header as it is: one line of printable text.
pub fn is_header_safe(value: &str) -> bool {
    !value.is_empty() && !value.chars().any(|c| c < ' ' || c == '\u{7f}')
}

/// What STS takes as a `RoleSessionName`: 2 to 64 of `[\w+=,.@-]`.
fn is_role_session_name(name: &str) -> bool {
    (2..=64).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_+=,.@-".contains(&b))
}

/// An IAM role or instance profile name: 1 to 128 of `[\w+=,.@-]`.
fn is_iam_role_name(name: &str) -> bool {
    (1..=128).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_+=,.@-".contains(&b))
}

/// A time limit in words: "2 seconds", "1 second", "500 milliseconds".
pub fn describe_time_limit(limit: Duration) -> String {
    let milliseconds = limit.as_millis();
    if milliseconds < 1000 {
        let unit = if milliseconds == 1 {
            "millisecond"
        } else {
            "milliseconds"
        };
        return format!("{milliseconds} {unit}");
    }
    let seconds = (milliseconds + 500) / 1000;
    let unit = if seconds == 1 { "second" } else { "seconds" };
    format!("{seconds} {unit}")
}

/// The words a failed request is said in: the code of the TLS or system error under it
/// (`CERT_HAS_EXPIRED`, `ECONNREFUSED`), else its innermost words.
fn describe_network_error(error: &reqwest::Error) -> String {
    if let Some(code) = tls_failure_code(error) {
        return code;
    }
    let mut innermost = error.to_string();
    for cause in causes(error) {
        let io = cause.downcast_ref::<std::io::Error>();
        if let Some(code) = io.and_then(node_error_code) {
            return code.to_string();
        }
        innermost = cause.to_string();
    }
    if innermost.is_empty() {
        "the request failed".to_string()
    } else {
        innermost
    }
}

/// Sends the chain's requests with reqwest: never following a redirect, STS through the
/// outbound proxy the environment names, a service only this machine answers directly.
#[derive(Debug, Clone)]
pub struct ReqwestChainHttp {
    outbound: Client,
    direct: Client,
}

impl Default for ReqwestChainHttp {
    fn default() -> Self {
        let build = |builder: reqwest::ClientBuilder| {
            builder
                .redirect(redirect::Policy::none())
                .build()
                .unwrap_or_default()
        };
        // Each trusting this process's roots, where the trust-roots scan sees it.
        Self {
            outbound: build(ou_http_kit::trusting_process_roots(Client::builder())),
            direct: build(ou_http_kit::trusting_process_roots(Client::builder()).no_proxy()),
        }
    }
}

#[async_trait]
impl AwsChainHttpClient for ReqwestChainHttp {
    async fn send(
        &self,
        request: AwsChainHttpRequest,
    ) -> Result<AwsChainHttpResponse, AwsChainHttpError> {
        let client = if request.direct {
            &self.direct
        } else {
            &self.outbound
        };
        let mut builder = client
            .request(request.method.clone(), &request.url)
            .timeout(request.timeout);
        for (name, value) in &request.headers {
            builder = builder.header(name, value);
        }
        if let Some(body) = &request.body {
            builder = builder.body(body.clone());
        }
        let failed = |error: reqwest::Error| AwsChainHttpError {
            message: if error.is_timeout() {
                format!("timed out after {}", describe_time_limit(request.timeout))
            } else {
                describe_network_error(&error)
            },
            is_timeout: error.is_timeout(),
        };
        let mut response = builder.send().outside().await.map_err(failed)?;
        let status = response.status().as_u16();
        let mut bytes: Vec<u8> = Vec::new();
        while bytes.len() < MAX_ANSWER_LENGTH {
            match response.chunk().await.map_err(failed)? {
                Some(chunk) => bytes.extend_from_slice(&chunk),
                None => break,
            }
        }
        let mut body_text = String::from_utf8_lossy(&bytes).into_owned();
        if let Some((end, _)) = body_text.char_indices().nth(MAX_ANSWER_LENGTH) {
            body_text.truncate(end);
        }
        Ok(AwsChainHttpResponse { status, body_text })
    }
}

/// Whether the server could change a file, as a `credential_process` asks before it runs from
/// one (Node's `defaultCanWriteFile`): it cannot only when the file is on a read-only mount, or
/// it may not write the file and the file is another user's. Anything else - the file gone, its
/// owner unknown - is taken as a file it could change.
pub fn default_can_write_file(path: &str) -> bool {
    #[cfg(unix)]
    {
        use rustix::fs::{access, Access};
        use rustix::io::Errno;
        match access(path, Access::WRITE_OK) {
            Ok(()) => true,
            Err(error) if error == Errno::ROFS => false,
            Err(error) if error == Errno::ACCESS || error == Errno::PERM => std::fs::metadata(path)
                .map_or(true, |metadata| {
                    use std::os::unix::fs::MetadataExt as _;
                    metadata.uid() == rustix::process::getuid().as_raw()
                }),
            Err(_) => true,
        }
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        true
    }
}

/// How the chain is built; [`AwsChainOptions::default`] is the server's.
#[derive(Clone)]
pub struct AwsChainOptions {
    /// The environment read.
    pub env: AwsEnvironment,
    /// What sends its requests.
    pub http: Arc<dyn AwsChainHttpClient>,
    /// The time.
    pub now: Arc<dyn Fn() -> DateTime<Utc> + Send + Sync>,
    /// Whether the server could change a file: a `credential_process` runs only from one it
    /// cannot.
    pub can_write_file: Arc<dyn Fn(&str) -> bool + Send + Sync>,
    /// Where `~/.aws` is: `HOME` when `None`.
    pub home_directory: Option<String>,
    /// The sources looked in, in order: every one, in the SDKs' order, when empty.
    pub sources: Vec<AwsCredentialSource>,
    /// How a web identity's sessions are named: `oneuptime-<time>`.
    pub role_session_name_prefix: Option<String>,
    /// Where STS is asked instead of `https://sts.<region>.amazonaws.com` (tests).
    pub sts_origin: Option<String>,
}

impl fmt::Debug for AwsChainOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AwsChainOptions")
            .field("env", &self.env)
            .field("http", &self.http)
            .field("home_directory", &self.home_directory)
            .field("sources", &self.sources)
            .field("sts_origin", &self.sts_origin)
            .finish_non_exhaustive()
    }
}

impl Default for AwsChainOptions {
    fn default() -> Self {
        Self {
            env: AwsEnvironment::Process,
            http: Arc::new(ReqwestChainHttp::default()),
            now: Arc::new(Utc::now),
            can_write_file: Arc::new(default_can_write_file),
            home_directory: None,
            sources: Vec::new(),
            role_session_name_prefix: None,
            sts_origin: None,
        }
    }
}

/// What the chain remembers between fetches.
#[derive(Debug, Default)]
struct ChainState {
    /// The credentials in hand, and when they are fetched again.
    cached: Option<(AwsChainCredentials, DateTime<Utc>)>,
    /// A failure that would fail the same way again, and until when it is answered.
    last_failure: Option<(AwsCredentialChainError, DateTime<Utc>)>,
    /// How many fetches have ended: one that ended while a caller waited is that caller's too.
    fetches: u64,
    /// What the last fetch ended with.
    last_outcome: Option<Result<AwsChainCredentials, AwsCredentialChainError>>,
}

/// The server's AWS credentials (Node's `AwsDefaultCredentialChain`).
#[derive(Debug)]
pub struct AwsDefaultCredentialChain {
    options: AwsChainOptions,
    sources: Vec<AwsCredentialSource>,
    role_session_name_prefix: String,
    state: Mutex<ChainState>,
    fetching: tokio::sync::Mutex<()>,
}

static SHARED: LazyLock<Arc<AwsDefaultCredentialChain>> =
    LazyLock::new(|| Arc::new(AwsDefaultCredentialChain::new(AwsChainOptions::default())));

impl AwsDefaultCredentialChain {
    /// A chain built with `options`.
    pub fn new(options: AwsChainOptions) -> Self {
        let sources = if options.sources.is_empty() {
            AWS_DEFAULT_CREDENTIAL_SOURCES.to_vec()
        } else {
            options.sources.clone()
        };
        // A prefix STS would refuse, with the time after it, is OneUptime's own.
        let prefix = options
            .role_session_name_prefix
            .as_deref()
            .map(str::trim)
            .unwrap_or_default()
            .to_string();
        let now_ms = (options.now)().timestamp_millis();
        let role_session_name_prefix =
            if !prefix.is_empty() && is_role_session_name(&format!("{prefix}-{now_ms}")) {
                prefix
            } else {
                ROLE_SESSION_NAME_PREFIX.to_string()
            };
        Self {
            options,
            sources,
            role_session_name_prefix,
            state: Mutex::new(ChainState::default()),
            fetching: tokio::sync::Mutex::new(()),
        }
    }

    /// The one chain of this process, over its environment: what it fetches is shared by
    /// everything that signs as the server.
    pub fn shared() -> Arc<Self> {
        Arc::clone(&SHARED)
    }

    fn env(&self, name: &str) -> String {
        self.options.env.read(name)
    }

    /// Reads an environment variable from this chain's configured environment (`Process` or `Given`).
    pub fn read_env(&self, name: &str) -> String {
        self.env(name)
    }

    fn now(&self) -> DateTime<Utc> {
        (self.options.now)()
    }

    /// Where credentials would come from, without fetching them: the first source the
    /// environment sets up, the instance profile when nothing else is, or `None` when the
    /// metadata service is turned off too - or is not one of the sources looked in.
    pub fn source(&self) -> Option<AwsCredentialSource> {
        self.sources
            .iter()
            .copied()
            .find(|source| self.is_set_up(*source))
    }

    fn is_set_up(&self, source: AwsCredentialSource) -> bool {
        let set = |name: &str| !self.env(name).is_empty();
        match source {
            AwsCredentialSource::Environment => {
                set(AWS_ACCESS_KEY_ID_ENV) || set(AWS_SECRET_ACCESS_KEY_ENV)
            }
            AwsCredentialSource::Profile => {
                set(AWS_PROFILE) || set(AWS_CONFIG_FILE) || set(AWS_SHARED_CREDENTIALS_FILE)
            }
            AwsCredentialSource::WebIdentity => {
                set(AWS_ROLE_ARN_ENV) && set(AWS_WEB_IDENTITY_TOKEN_FILE_ENV)
            }
            AwsCredentialSource::Container => {
                set(AWS_CONTAINER_CREDENTIALS_RELATIVE_URI_ENV)
                    || set(AWS_CONTAINER_CREDENTIALS_FULL_URI_ENV)
            }
            AwsCredentialSource::InstanceProfile => !self.is_instance_metadata_disabled(),
        }
    }

    /// Which agent the container credentials come from: `"ecs"` (a relative path),
    /// `"eks-pod-identity"` or `"other"`; `None` when the container is not the source.
    pub fn container_agent(&self) -> Option<&'static str> {
        if self.source() != Some(AwsCredentialSource::Container) {
            return None;
        }
        if !self
            .env(AWS_CONTAINER_CREDENTIALS_RELATIVE_URI_ENV)
            .is_empty()
        {
            return Some("ecs");
        }
        let host = host_of(&self.env(AWS_CONTAINER_CREDENTIALS_FULL_URI_ENV));
        Some(if EKS_POD_IDENTITY_HOSTS.contains(&host.as_str()) {
            "eks-pod-identity"
        } else {
            "other"
        })
    }

    /// The server's Region, as the platform tells it (`AWS_REGION`, `AWS_DEFAULT_REGION`).
    pub fn region(&self) -> Option<String> {
        [AWS_REGION_ENV, AWS_DEFAULT_REGION_ENV]
            .into_iter()
            .map(|name| self.env(name).to_lowercase())
            .find(|value| !value.is_empty() && is_aws_region(value))
    }

    /// Credentials to sign the next request with. `region_hint` is the Region the request goes
    /// to: STS is asked there when the server does not say which Region it runs in.
    pub async fn credentials(
        &self,
        region_hint: Option<&str>,
    ) -> Result<AwsChainCredentials, AwsCredentialChainError> {
        let source = self.source();
        // Keys in the environment are read as they are, every time.
        if source == Some(AwsCredentialSource::Environment) {
            return self.read_environment();
        }
        let seen = {
            let state = self.state.lock();
            if let Some(answered) = self.remembered(&state) {
                return answered;
            }
            state.fetches
        };
        let _fetching = self.fetching.lock().await;
        {
            let state = self.state.lock();
            // A fetch ended while this caller waited: its answer is this caller's too.
            if state.fetches != seen {
                if let Some(outcome) = &state.last_outcome {
                    return outcome.clone();
                }
            }
            if let Some(answered) = self.remembered(&state) {
                return answered;
            }
        }
        let outcome = self.fetch_from(source, region_hint).await;
        let ended_at = self.now();
        let mut state = self.state.lock();
        match &outcome {
            Ok(credentials) => {
                state.cached = Some((credentials.clone(), refresh_at(credentials, ended_at)));
                state.last_failure = None;
            }
            Err(error) if !error.is_retryable => {
                state.last_failure = Some((error.clone(), ended_at + AWS_CREDENTIALS_FAILURE_MEMO));
            }
            Err(_) => {}
        }
        state.fetches = state.fetches.wrapping_add(1);
        state.last_outcome = Some(outcome.clone());
        outcome
    }

    /// The credentials in hand, or the failure remembered, while they hold.
    fn remembered(
        &self,
        state: &ChainState,
    ) -> Option<Result<AwsChainCredentials, AwsCredentialChainError>> {
        let now = self.now();
        if let Some((credentials, refresh_at)) = &state.cached {
            if *refresh_at > now {
                return Some(Ok(credentials.clone()));
            }
        }
        match &state.last_failure {
            Some((error, until)) if *until > now => Some(Err(error.clone())),
            _ => None,
        }
    }

    /// Forgets the credentials of `access_key_id`, which AWS said expired or are not known, so the
    /// next call fetches others. Ones fetched since stay. Whether there can be others: keys in the
    /// environment are the only ones.
    pub fn forget(&self, access_key_id: &str) -> bool {
        let mut state = self.state.lock();
        let kept = state.cached.as_ref().map(|(kept, _)| &kept.access_key_id);
        if kept.is_some_and(|kept| kept == access_key_id) {
            state.cached = None;
            state.last_outcome = None;
        }
        self.source() != Some(AwsCredentialSource::Environment)
    }

    fn is_instance_metadata_disabled(&self) -> bool {
        self.env(AWS_EC2_METADATA_DISABLED_ENV).to_lowercase() == "true"
    }

    async fn fetch_from(
        &self,
        source: Option<AwsCredentialSource>,
        region_hint: Option<&str>,
    ) -> Result<AwsChainCredentials, AwsCredentialChainError> {
        match source {
            Some(AwsCredentialSource::Environment) => self.read_environment(),
            Some(AwsCredentialSource::Profile) => self.read_profile().await,
            Some(AwsCredentialSource::WebIdentity) => self.read_web_identity(region_hint).await,
            Some(AwsCredentialSource::Container) => self.read_container().await,
            Some(AwsCredentialSource::InstanceProfile) => self.read_instance_profile().await,
            None => Err(AwsCredentialChainError {
                message: NO_AWS_CREDENTIALS_MESSAGE.to_string(),
                is_retryable: false,
                source: None,
            }),
        }
    }

    fn read_environment(&self) -> Result<AwsChainCredentials, AwsCredentialChainError> {
        let source = AwsCredentialSource::Environment;
        let access_key_id = self.env(AWS_ACCESS_KEY_ID_ENV);
        let secret_access_key = self.env(AWS_SECRET_ACCESS_KEY_ENV);
        let session_token = self.env(AWS_SESSION_TOKEN_ENV);
        if access_key_id.is_empty() || secret_access_key.is_empty() {
            let (set, missing) = if access_key_id.is_empty() {
                (AWS_SECRET_ACCESS_KEY_ENV, AWS_ACCESS_KEY_ID_ENV)
            } else {
                (AWS_ACCESS_KEY_ID_ENV, AWS_SECRET_ACCESS_KEY_ENV)
            };
            return Err(AwsCredentialChainError::new(
                format!("{set} is set on this server, but {missing} is not. Set both, or neither to use the server's IAM role."),
                false,
                source,
            ));
        }
        if !is_header_safe(&access_key_id)
            || !is_header_safe(&secret_access_key)
            || (!session_token.is_empty() && !is_header_safe(&session_token))
        {
            return Err(AwsCredentialChainError::new(
                format!("{AWS_ACCESS_KEY_ID_ENV}, {AWS_SECRET_ACCESS_KEY_ENV} or {AWS_SESSION_TOKEN_ENV} holds a line break or another control character. Set them again, each on one line."),
                false,
                source,
            ));
        }
        Ok(AwsChainCredentials {
            access_key_id,
            secret_access_key,
            session_token: Some(session_token).filter(|token| !token.is_empty()),
            expires_at: None,
            source,
        })
    }

    fn home_directory(&self) -> String {
        if let Some(home) = self.options.home_directory.as_deref() {
            return home.to_string();
        }
        let home = self.env("HOME");
        if home.is_empty() {
            "/root".to_string()
        } else {
            home
        }
    }

    /// The profile the environment names, from the shared config and credentials files: its
    /// keys, or what its `credential_process` prints. Every message names the profile and the
    /// files, never a value of them.
    async fn read_profile(&self) -> Result<AwsChainCredentials, AwsCredentialChainError> {
        let source = AwsCredentialSource::Profile;
        let fail = |message: String| Err(AwsCredentialChainError::new(message, false, source));
        let home = self.home_directory();
        let paths = shared_config_paths(|name| self.env(name), Path::new(&home));
        if !is_profile_name(&paths.profile) {
            return fail(format!("{AWS_PROFILE} is not the name of a profile. Set it to the name of one in the AWS config file, such as oneuptime."));
        }
        let config = self
            .read_shared_file(
                SharedFileKind::Config,
                &paths.config_file,
                paths.is_config_file_named.then_some(AWS_CONFIG_FILE),
            )
            .await?;
        let credentials = self
            .read_shared_file(
                SharedFileKind::Credentials,
                &paths.credentials_file,
                paths
                    .is_credentials_file_named
                    .then_some(AWS_SHARED_CREDENTIALS_FILE),
            )
            .await?;
        let profile = format!("The AWS profile {}", paths.profile);
        let Some(settings) = merge_profile(&paths, &config, &credentials) else {
            return fail(format!(
                "{profile} is in neither {} nor {}. Add it to one of them, or set {AWS_PROFILE} to a profile that is there.",
                paths.config_file, paths.credentials_file
            ));
        };
        let value = |name: &str| {
            settings
                .get(name)
                .map(|setting| setting.value.clone())
                .unwrap_or_default()
        };
        let access_key_id = value("aws_access_key_id");
        let secret_access_key = value("aws_secret_access_key");
        let session_token = value("aws_session_token");
        if !access_key_id.is_empty() || !secret_access_key.is_empty() {
            if access_key_id.is_empty() || secret_access_key.is_empty() {
                let (has, lacks) = if access_key_id.is_empty() {
                    ("aws_secret_access_key", "aws_access_key_id")
                } else {
                    ("aws_access_key_id", "aws_secret_access_key")
                };
                return fail(format!(
                    "{profile} has {has} but not {lacks}. Give it both."
                ));
            }
            if !is_header_safe(&access_key_id)
                || !is_header_safe(&secret_access_key)
                || (!session_token.is_empty() && !is_header_safe(&session_token))
            {
                return fail(format!("{profile}'s aws_access_key_id, aws_secret_access_key or aws_session_token holds a control character. Write each on one line."));
            }
            return Ok(AwsChainCredentials {
                access_key_id,
                secret_access_key,
                session_token: Some(session_token).filter(|token| !token.is_empty()),
                expires_at: None,
                source,
            });
        }
        if let Some(process) = settings.get("credential_process") {
            return self.read_credential_process(&paths.profile, process).await;
        }
        let other_sign_in = UNREAD_PROFILE_SIGN_INS
            .into_iter()
            .find(|name| settings.contains_key(*name));
        fail(match other_sign_in {
            Some(other) => format!("{profile} signs in with {other}, which OneUptime does not read from a profile. Give the profile a credential_process, or aws_access_key_id and aws_secret_access_key."),
            None => format!("{profile} has no credentials. Give it a credential_process (such as IAM Roles Anywhere's aws_signing_helper), or aws_access_key_id and aws_secret_access_key."),
        })
    }

    /// One shared file's profiles. A file the environment names must be there; one at its
    /// default place (`~/.aws`) may be missing.
    async fn read_shared_file(
        &self,
        kind: SharedFileKind,
        file: &str,
        named_by: Option<&str>,
    ) -> Result<IniProfiles, AwsCredentialChainError> {
        let source = AwsCredentialSource::Profile;
        let text = match tokio::fs::read(file).await {
            Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
            Err(error) => {
                if named_by.is_none() && error.kind() == std::io::ErrorKind::NotFound {
                    return Ok(IniProfiles::new());
                }
                let reason = node_fs_error(&error, "open", Some(Path::new(file)));
                return Err(AwsCredentialChainError::new(
                    match named_by {
                        Some(named_by) => format!("{named_by} names {file}, which could not be read: {reason}. Mount the file there, where OneUptime can read it."),
                        None => format!("The AWS {} file {file} could not be read: {reason}.", kind.as_str()),
                    },
                    false,
                    source,
                ));
            }
        };
        if text.encode_utf16().count() > MAX_SHARED_FILE_LENGTH {
            return Err(AwsCredentialChainError::new(
                format!(
                    "The AWS {} file {file} is longer than {} MB, so it is not read. A profile takes a few lines.",
                    kind.as_str(),
                    MAX_SHARED_FILE_LENGTH / 1024 / 1024
                ),
                false,
                source,
            ));
        }
        Ok(parse_shared_file(&text, kind))
    }

    /// What a profile's `credential_process` prints, run with no shell, by its full path, in its
    /// time, from a file the server cannot change. Only the program's path reaches a message.
    async fn read_credential_process(
        &self,
        profile_name: &str,
        setting: &ProfileSetting,
    ) -> Result<AwsChainCredentials, AwsCredentialChainError> {
        let source = AwsCredentialSource::Profile;
        let fail = |message: String, is_retryable: bool| {
            Err(AwsCredentialChainError::new(message, is_retryable, source))
        };
        let file = &setting.file;
        let place = format!("the credential_process of the AWS profile {profile_name} in {file}");
        let words = match split_command_line(&setting.value) {
            Ok(words) => words,
            Err(problem) => {
                return fail(
                    format!("{} is not one program: {problem}.", capitalize(&place)),
                    false,
                )
            }
        };
        let Some((program, args)) = words.split_first() else {
            return fail(
                format!("{} is not one program: it is empty.", capitalize(&place)),
                false,
            );
        };
        if !Path::new(program).is_absolute() || program.contains('\0') {
            return fail(
                format!("{} names its program without its full path. Write the full path, such as /usr/local/bin/aws_signing_helper.", capitalize(&place)),
                false,
            );
        }
        // A file anything in the server could write is a way to run a program as it.
        if (self.options.can_write_file)(file) {
            return fail(
                format!("OneUptime runs a credential_process only from a file it cannot change, and it can change {file}. Mount the file read-only: end its Docker Compose volume with :ro (a Kubernetes ConfigMap or Secret volume is read-only already)."),
                false,
            );
        }
        let shown: String = program.chars().take(200).collect();
        let named =
            format!("The credential_process program {shown} of the AWS profile {profile_name}");
        let stdout = match run_program(
            program,
            args,
            &self.options.env,
            CREDENTIAL_PROCESS_TIMEOUT,
        )
        .await
        {
            ProcessOutcome::NotStarted { reason } => {
                return fail(format!("{named} could not be started ({reason}). Check that it is at that path in the server's container, and that OneUptime may run it."), false)
            }
            ProcessOutcome::TimedOut => {
                return fail(
                    format!(
                        "{named} did not finish within {}, so it was stopped. It is run again on the next try.",
                        describe_time_limit(CREDENTIAL_PROCESS_TIMEOUT)
                    ),
                    true,
                )
            }
            ProcessOutcome::TooMuchOutput => {
                return fail(
                    format!(
                        "{named} printed more than {} KB, so it was stopped: credentials are a few hundred bytes.",
                        MAX_CREDENTIAL_PROCESS_OUTPUT / 1024
                    ),
                    false,
                )
            }
            ProcessOutcome::Killed { signal } => {
                let signal: String = signal.chars().take(20).collect();
                return fail(format!("{named} was stopped by {signal} before it finished. It is run again on the next try."), true);
            }
            ProcessOutcome::Exited { code, stdout } => {
                if code != 0 {
                    return fail(format!("{named} exited with code {code}. Run it in the server's container to see why: OneUptime never reads what it writes to stderr."), false);
                }
                stdout
            }
        };
        let Some(record) = parse_json_object(stdout.trim()) else {
            return fail(format!("{named} did not print its credentials as a JSON object. It must print {{\"Version\": 1, \"AccessKeyId\": ..., \"SecretAccessKey\": ..., \"SessionToken\": ..., \"Expiration\": ...}}."), false);
        };
        let version = record.get("Version");
        if version.and_then(Value::as_f64) != Some(1.0) {
            let printed = match version.and_then(Value::as_f64) {
                Some(number) if number.is_finite() => format!("Version {}", js_number(number)),
                _ => "no Version".to_string(),
            };
            return fail(
                format!("{named} printed {printed}, and OneUptime reads Version 1."),
                false,
            );
        }
        let Some(credentials) = to_credentials(
            record.get("AccessKeyId"),
            record.get("SecretAccessKey"),
            record.get("SessionToken"),
            record.get("Expiration"),
            source,
        ) else {
            return fail(format!("{named} printed no AccessKeyId and SecretAccessKey OneUptime could use: both must be there, each on one line."), false);
        };
        let expiration = record.get("Expiration").filter(|value| !value.is_null());
        if expiration.is_some() && credentials.expires_at.is_none() {
            return fail(format!("{named} printed an Expiration that is not a date. Print it in ISO 8601, such as 2026-11-20T12:00:00Z."), false);
        }
        if let Some(expires_at) = credentials.expires_at {
            if expires_at <= self.now() {
                return fail(
                    format!(
                        "{named} printed credentials that expired at {}. It is run again on the next try.",
                        expires_at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
                    ),
                    true,
                );
            }
        }
        Ok(credentials)
    }

    /// IRSA, or any OIDC provider the role trusts: the token in the file, traded at STS for an
    /// hour of the role's credentials.
    async fn read_web_identity(
        &self,
        region_hint: Option<&str>,
    ) -> Result<AwsChainCredentials, AwsCredentialChainError> {
        let source = AwsCredentialSource::WebIdentity;
        let role_arn = self.env(AWS_ROLE_ARN_ENV);
        let token_file = self.env(AWS_WEB_IDENTITY_TOKEN_FILE_ENV);
        if !role_arn.starts_with("arn:") || !is_header_safe(&role_arn) {
            return Err(AwsCredentialChainError::new(
                format!("{AWS_ROLE_ARN_ENV} is not the ARN of an IAM role. Set it to one, such as arn:aws:iam::111122223333:role/oneuptime."),
                false,
                source,
            ));
        }
        let token = self
            .read_token_file(&token_file, "web identity token", source)
            .await?;
        let hint = region_hint.unwrap_or_default().trim().to_lowercase();
        let region = self.region().unwrap_or_else(|| {
            if !hint.is_empty() && is_aws_region(&hint) {
                hint
            } else {
                "us-east-1".to_string()
            }
        });
        let host = sts_host(&region);
        let session_name = self.env(AWS_ROLE_SESSION_NAME_ENV);
        let session_name = if is_role_session_name(&session_name) {
            session_name
        } else {
            format!(
                "{}-{}",
                self.role_session_name_prefix,
                self.now().timestamp_millis()
            )
        };
        let body = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("Action", "AssumeRoleWithWebIdentity")
            .append_pair("Version", "2011-06-15")
            .append_pair("RoleArn", &role_arn)
            .append_pair("RoleSessionName", &session_name)
            .append_pair("WebIdentityToken", &token)
            .finish();
        let url = match self.options.sts_origin.as_deref() {
            Some(origin) => format!("{}/", origin.trim_end_matches('/')),
            None => format!("https://{host}/"),
        };
        let answer = self
            .options
            .http
            .send(AwsChainHttpRequest {
                method: Method::POST,
                url,
                headers: vec![
                    (
                        "Content-Type".to_string(),
                        "application/x-www-form-urlencoded; charset=utf-8".to_string(),
                    ),
                    ("Accept".to_string(), "application/json".to_string()),
                ],
                body: Some(body),
                timeout: STS_TIMEOUT,
                direct: false,
            })
            .await
            .map_err(|error| {
                AwsCredentialChainError::new(
                    format!("AWS STS could not be reached at {host}: {}. Check that this server can reach it over HTTPS (port 443).", error.message),
                    true,
                    source,
                )
            })?;
        if !(200..300).contains(&answer.status) {
            return Err(explain_sts_error(&answer, &role_arn, &[token.as_str()]));
        }
        read_sts_credentials(&answer.body_text).ok_or_else(|| {
            AwsCredentialChainError::new(
                format!("AWS STS answered without credentials for the role {role_arn}. It is asked again on the next try."),
                true,
                source,
            )
        })
    }

    /// Amazon ECS's task role, or the EKS Pod Identity agent: one GET, its answer the
    /// credentials.
    async fn read_container(&self) -> Result<AwsChainCredentials, AwsCredentialChainError> {
        let source = AwsCredentialSource::Container;
        let relative = self.env(AWS_CONTAINER_CREDENTIALS_RELATIVE_URI_ENV);
        let url = if relative.is_empty() {
            let url = self.env(AWS_CONTAINER_CREDENTIALS_FULL_URI_ENV);
            if !is_allowed_container_credentials_uri(&url) || !is_header_safe(&url) {
                return Err(AwsCredentialChainError::new(
                    format!("{AWS_CONTAINER_CREDENTIALS_FULL_URI_ENV} must be an https address, or http to a loopback address or the ECS or EKS Pod Identity agent (169.254.170.2, 169.254.170.23)."),
                    false,
                    source,
                ));
            }
            url
        } else {
            if !relative.starts_with('/') || !is_header_safe(&relative) {
                return Err(AwsCredentialChainError::new(
                    format!("{AWS_CONTAINER_CREDENTIALS_RELATIVE_URI_ENV} is not a path on Amazon ECS's credentials endpoint. Leave it as Amazon ECS sets it."),
                    false,
                    source,
                ));
            }
            format!("{ECS_CREDENTIALS_ENDPOINT}{relative}")
        };
        let endpoint = describe_container_endpoint(&url);
        let mut headers = vec![("Accept".to_string(), "application/json".to_string())];
        let token_file = self.env(AWS_CONTAINER_AUTHORIZATION_TOKEN_FILE_ENV);
        let authorization = if token_file.is_empty() {
            self.env(AWS_CONTAINER_AUTHORIZATION_TOKEN_ENV)
        } else {
            self.read_token_file(&token_file, "container authorization token", source)
                .await?
        };
        if !authorization.is_empty() {
            if !is_header_safe(&authorization) {
                return Err(AwsCredentialChainError::new(
                    format!("The container authorization token holds a line break or another control character, so {endpoint} cannot be asked with it."),
                    false,
                    source,
                ));
            }
            headers.push(("Authorization".to_string(), authorization.clone()));
        }
        let answer = self
            .options
            .http
            .send(AwsChainHttpRequest {
                method: Method::GET,
                url,
                headers,
                body: None,
                timeout: CONTAINER_CREDENTIALS_TIMEOUT,
                // The agent answers on this machine only, never through a proxy.
                direct: true,
            })
            .await
            .map_err(|error| {
                AwsCredentialChainError::new(
                    format!(
                        "{} did not answer: {}.",
                        capitalize(&endpoint),
                        error.message
                    ),
                    true,
                    source,
                )
            })?;
        if !(200..300).contains(&answer.status) {
            return Err(AwsCredentialChainError::new(
                format!(
                    "{} refused to give this server credentials (HTTP {}).{}",
                    capitalize(&endpoint),
                    answer.status,
                    said_part(&answer.body_text, &[authorization.as_str()], "It said")
                ),
                is_retryable_status(answer.status),
                source,
            ));
        }
        parse_json_object(&answer.body_text)
            .and_then(|record| {
                to_credentials(
                    record.get("AccessKeyId"),
                    record.get("SecretAccessKey"),
                    record.get("Token"),
                    record.get("Expiration"),
                    source,
                )
            })
            .ok_or_else(|| {
                AwsCredentialChainError::new(
                    format!(
                        "{} answered without credentials. It is asked again on the next try.",
                        capitalize(&endpoint)
                    ),
                    true,
                    source,
                )
            })
    }

    /// The EC2 instance profile: a session token (IMDSv2), the role's name, then its
    /// credentials - three requests to the metadata service.
    async fn read_instance_profile(&self) -> Result<AwsChainCredentials, AwsCredentialChainError> {
        let source = AwsCredentialSource::InstanceProfile;
        let endpoint = self.instance_metadata_endpoint()?;
        let service = format!("the EC2 instance metadata service ({})", host_of(&endpoint));
        let ask = |method: Method, path: String, headers: Vec<(String, String)>, is_first: bool| {
            let service = &service;
            let url = format!("{endpoint}{path}");
            async move {
                self.options
                    .http
                    .send(AwsChainHttpRequest {
                        method,
                        url,
                        headers,
                        body: None,
                        timeout: EC2_METADATA_TIMEOUT,
                        // The metadata service answers this machine only, never a proxy.
                        direct: true,
                    })
                    .await
                    .map_err(|error| {
                        if is_first {
                            // Off EC2 nothing answers at that address. On EC2, a container one
                            // hop further than the instance allows gets no answer either.
                            AwsCredentialChainError::new(
                                format!("{NO_AWS_CREDENTIALS_MESSAGE} {} did not answer ({}); in a container on Amazon EC2, the instance's metadata hop limit must be 2 or more.", capitalize(service), error.message),
                                false,
                                source,
                            )
                        } else {
                            // It answered a moment ago: it is there, and may answer again.
                            AwsCredentialChainError::new(
                                format!("{} stopped answering ({}). It is asked again on the next try.", capitalize(service), error.message),
                                true,
                                source,
                            )
                        }
                    })
            }
        };
        let token_answer = ask(
            Method::PUT,
            EC2_METADATA_TOKEN_PATH.to_string(),
            vec![(
                EC2_METADATA_TOKEN_TTL_HEADER.to_string(),
                EC2_METADATA_TOKEN_TTL_SECONDS.to_string(),
            )],
            true,
        )
        .await?;
        let session_token = token_answer.body_text.trim().to_string();
        if token_answer.status != 200 || !is_header_safe(&session_token) {
            return Err(AwsCredentialChainError::new(
                format!(
                    "{NO_AWS_CREDENTIALS_MESSAGE} {} did not give a session token (HTTP {}).",
                    capitalize(&service),
                    token_answer.status
                ),
                is_retryable_status(token_answer.status),
                source,
            ));
        }
        let token_header = vec![(EC2_METADATA_TOKEN_HEADER.to_string(), session_token)];
        let role_answer = ask(
            Method::GET,
            EC2_METADATA_CREDENTIALS_PATH.to_string(),
            token_header.clone(),
            false,
        )
        .await?;
        if role_answer.status == 404 {
            return Err(AwsCredentialChainError::new(
                "This EC2 instance has no IAM role. Attach an instance profile to it, or give the server an IAM role another way.".to_string(),
                false,
                source,
            ));
        }
        let role_name = role_answer
            .body_text
            .split('\n')
            .map(str::trim)
            .find(|line| !line.is_empty())
            .unwrap_or_default()
            .to_string();
        if role_answer.status != 200 || !is_iam_role_name(&role_name) {
            return Err(AwsCredentialChainError::new(
                format!(
                    "{} did not name the instance's IAM role (HTTP {}).",
                    capitalize(&service),
                    role_answer.status
                ),
                is_retryable_status(role_answer.status),
                source,
            ));
        }
        let credentials_answer = ask(
            Method::GET,
            format!("{EC2_METADATA_CREDENTIALS_PATH}{role_name}"),
            token_header,
            false,
        )
        .await?;
        let record = (credentials_answer.status == 200)
            .then(|| parse_json_object(&credentials_answer.body_text))
            .flatten();
        let code = record
            .as_ref()
            .and_then(|record| record.get("Code"))
            .cloned();
        let is_success = code
            .as_ref()
            .is_none_or(|code| code.as_str() == Some("Success"));
        let credentials = record.filter(|_| is_success).and_then(|record| {
            to_credentials(
                record.get("AccessKeyId"),
                record.get("SecretAccessKey"),
                record.get("Token"),
                record.get("Expiration"),
                source,
            )
        });
        credentials.ok_or_else(|| {
            let said_code = code
                .as_ref()
                .and_then(Value::as_str)
                .filter(|code| !code.is_empty())
                .map(|code| format!(", {}", code.chars().take(60).collect::<String>()))
                .unwrap_or_default();
            AwsCredentialChainError::new(
                format!(
                    "{} did not give the credentials of the IAM role {role_name} (HTTP {}{said_code}). It is asked again on the next try.",
                    capitalize(&service),
                    credentials_answer.status
                ),
                true,
                source,
            )
        })
    }

    /// Where the metadata service is, without a trailing slash.
    fn instance_metadata_endpoint(&self) -> Result<String, AwsCredentialChainError> {
        let configured = self.env(AWS_EC2_METADATA_SERVICE_ENDPOINT_ENV);
        if configured.is_empty() {
            return Ok(
                if self
                    .env(AWS_EC2_METADATA_SERVICE_ENDPOINT_MODE_ENV)
                    .to_lowercase()
                    == "ipv6"
                {
                    EC2_METADATA_ENDPOINT_IPV6.to_string()
                } else {
                    EC2_METADATA_ENDPOINT_IPV4.to_string()
                },
            );
        }
        url::Url::parse(&configured)
            .ok()
            .filter(|parsed| {
                matches!(parsed.scheme(), "http" | "https")
                    && parsed.username().is_empty()
                    && parsed.password().is_none()
                    && is_header_safe(&configured)
            })
            .and_then(|parsed| Some(format!("{}://{}", parsed.scheme(), url_host(&parsed)?)))
            .ok_or_else(|| {
                AwsCredentialChainError::new(
                    format!("{AWS_EC2_METADATA_SERVICE_ENDPOINT_ENV} is not an http or https address, such as http://169.254.169.254."),
                    false,
                    AwsCredentialSource::InstanceProfile,
                )
            })
    }

    async fn read_token_file(
        &self,
        path: &str,
        what: &str,
        source: AwsCredentialSource,
    ) -> Result<String, AwsCredentialChainError> {
        let token = match tokio::fs::read(path).await {
            Ok(bytes) => String::from_utf8_lossy(&bytes).trim().to_string(),
            Err(error) => {
                // Mounted by the platform, and rotated: a moment later it may be there.
                let reason = node_fs_error(&error, "open", Some(Path::new(path)));
                return Err(AwsCredentialChainError::new(
                    format!("The {what} at {path} could not be read: {reason}."),
                    true,
                    source,
                ));
            }
        };
        if token.is_empty() {
            return Err(AwsCredentialChainError::new(
                format!("The {what} at {path} is empty."),
                true,
                source,
            ));
        }
        if token.encode_utf16().count() > MAX_TOKEN_FILE_LENGTH || !is_header_safe(&token) {
            return Err(AwsCredentialChainError::new(
                format!(
                    "The {what} at {path} is not a token: it is longer than {} KB or holds a line break.",
                    MAX_TOKEN_FILE_LENGTH / 1024
                ),
                false,
                source,
            ));
        }
        Ok(token)
    }
}
