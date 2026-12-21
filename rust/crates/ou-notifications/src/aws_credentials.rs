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

use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, NaiveDate, TimeZone, Utc};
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

/// The words a failed request is said in: the code of the system error under it (`ECONNREFUSED`),
/// else its innermost words.
fn describe_network_error(error: &reqwest::Error) -> String {
    let mut source: Option<&(dyn std::error::Error + 'static)> = Some(error);
    let mut innermost = error.to_string();
    while let Some(current) = source {
        if let Some(io) = current.downcast_ref::<std::io::Error>() {
            if let Some(code) = node_error_code(io) {
                return code.to_string();
            }
        }
        innermost = current.to_string();
        source = current.source();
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
            direct: build(ou_http_kit::trusting_process_roots(
                Client::builder().no_proxy(),
            )),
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
        let mut response = builder.send().await.map_err(failed)?;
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

    /// Forgets the credentials and any failure remembered, so the next call fetches again: AWS
    /// said the ones in hand expired or are not known.
    pub fn invalidate(&self) {
        let mut state = self.state.lock();
        state.cached = None;
        state.last_failure = None;
        state.last_outcome = None;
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

/// When credentials fetched at `fetched_at` are fetched again: five minutes before they expire,
/// or - for ones that expire sooner - halfway to it. Ones without an expiry are reused for
/// fifteen minutes.
pub fn refresh_at(credentials: &AwsChainCredentials, fetched_at: DateTime<Utc>) -> DateTime<Utc> {
    let span = |duration: Duration| chrono::Duration::from_std(duration).unwrap_or_default();
    let Some(expires_at) = credentials.expires_at else {
        return fetched_at + span(AWS_CREDENTIALS_WITHOUT_EXPIRY_REUSE);
    };
    let early = expires_at - span(AWS_CREDENTIALS_REFRESH_BEFORE_EXPIRY);
    if early > fetched_at {
        return early;
    }
    let half_ms = ((expires_at - fetched_at).num_milliseconds() / 2).max(0);
    fetched_at + chrono::Duration::milliseconds(half_ms)
}

/// The STS endpoint of a Region: `sts.{region}.amazonaws.com`, or `amazonaws.com.cn` in the
/// China partition.
pub fn sts_host(region: &str) -> String {
    let value = region.trim().to_lowercase();
    let domain = if value.starts_with("cn-") {
        "amazonaws.com.cn"
    } else {
        "amazonaws.com"
    };
    format!("sts.{value}.{domain}")
}

/// Whether a full container credentials URI may be asked: https anywhere, or plain http to a
/// loopback address or the ECS or EKS Pod Identity agent.
pub fn is_allowed_container_credentials_uri(uri: &str) -> bool {
    let Ok(parsed) = url::Url::parse(uri) else {
        return false;
    };
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return false;
    }
    match parsed.scheme() {
        "https" => true,
        "http" => {
            let host = parsed.host_str().unwrap_or_default().to_lowercase();
            if PLAIN_HTTP_CONTAINER_HOSTS.contains(&host.as_str()) {
                return true;
            }
            // The loopback block, 127.0.0.0/8.
            let octets: Vec<&str> = host.split('.').collect();
            octets.len() == 4
                && octets.first() == Some(&"127")
                && octets.iter().all(|octet| {
                    (1..=3).contains(&octet.len())
                        && octet.bytes().all(|b| b.is_ascii_digit())
                        && octet.parse::<u16>().is_ok_and(|number| number <= 255)
                })
        }
        _ => false,
    }
}

/// A URL's host as `URL.host` says it: with its port when it is not the scheme's own.
fn url_host(parsed: &url::Url) -> Option<String> {
    let host = parsed.host_str()?;
    Some(match parsed.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_string(),
    })
}

fn host_of(url: &str) -> String {
    url::Url::parse(url)
        .ok()
        .and_then(|parsed| url_host(&parsed))
        .unwrap_or_else(|| url.to_string())
}

/// Which agent a container credentials address is, in words.
fn describe_container_endpoint(url: &str) -> String {
    let host = host_of(url);
    if host == "169.254.170.2" {
        return "the Amazon ECS credentials endpoint (169.254.170.2)".to_string();
    }
    if EKS_POD_IDENTITY_HOSTS.contains(&host.as_str()) {
        return format!("the EKS Pod Identity agent ({host})");
    }
    format!("the container credentials endpoint ({host})")
}

/// An STS refusal, in words that say what to change. The token never reaches the message,
/// whatever STS echoes.
pub fn explain_sts_error(
    answer: &AwsChainHttpResponse,
    role_arn: &str,
    secrets: &[&str],
) -> AwsCredentialChainError {
    let (code, message) = read_sts_error(&answer.body_text);
    let status = if code.is_empty() {
        format!("HTTP {}", answer.status)
    } else {
        format!("HTTP {} {code}", answer.status)
    };
    let said = said_part(&message, secrets, "AWS STS said");
    let is_retryable = is_retryable_status(answer.status)
        || matches!(
            code.as_str(),
            "Throttling" | "IDPCommunicationError" | "ExpiredTokenException"
        );
    let meaning = match code.as_str() {
        "AccessDenied" => format!("AWS STS did not let this server assume the role {role_arn} ({status}). Check that the role's trust policy allows sts:AssumeRoleWithWebIdentity for this cluster's OIDC provider and OneUptime's service account."),
        "InvalidIdentityToken" => format!("AWS STS did not accept this server's web identity token for the role {role_arn} ({status}). Check that the token's issuer, the cluster's OIDC provider, is an identity provider in IAM."),
        "ExpiredTokenException" => format!("This server's web identity token has expired ({status}). It is read again on the next try."),
        "IDPRejectedClaim" => format!("AWS STS did not accept a claim in this server's web identity token for the role {role_arn} ({status}). Check the conditions in the role's trust policy."),
        "RegionDisabledException" => format!("AWS STS is not turned on in this server's Region for the account of the role {role_arn} ({status}). Turn it on in IAM's account settings."),
        _ if is_retryable => format!("AWS STS could not give this server credentials just now ({status}). It is asked again on the next try."),
        _ => format!("AWS STS did not give this server credentials for the role {role_arn} ({status})."),
    };
    AwsCredentialChainError::new(
        format!("{meaning}{said}"),
        is_retryable,
        AwsCredentialSource::WebIdentity,
    )
}

/// An STS error's code and words, from its JSON or its XML.
pub fn read_sts_error(body: &str) -> (String, String) {
    let trimmed = body.trim();
    if trimmed.starts_with('{') {
        let error = parse_json_object(trimmed).and_then(|parsed| parsed.get("Error").cloned());
        let text = |name: &str| {
            error
                .as_ref()
                .and_then(|error| error.get(name))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string()
        };
        return (text("Code"), text("Message"));
    }
    (
        read_xml_element(trimmed, "Code").unwrap_or_default(),
        read_xml_element(trimmed, "Message").unwrap_or_default(),
    )
}

/// The credentials in an `AssumeRoleWithWebIdentity` answer: JSON when STS honoured
/// `Accept: application/json`, otherwise its XML.
pub fn read_sts_credentials(body: &str) -> Option<AwsChainCredentials> {
    let trimmed = body.trim();
    let source = AwsCredentialSource::WebIdentity;
    if trimmed.starts_with('{') {
        let credentials = parse_json_object(trimmed)?
            .get("AssumeRoleWithWebIdentityResponse")?
            .get("AssumeRoleWithWebIdentityResult")?
            .get("Credentials")?
            .as_object()?
            .clone();
        return to_credentials(
            credentials.get("AccessKeyId"),
            credentials.get("SecretAccessKey"),
            credentials.get("SessionToken"),
            credentials.get("Expiration"),
            source,
        );
    }
    let text = |name: &str| read_xml_element(trimmed, name).map(Value::String);
    to_credentials(
        text("AccessKeyId").as_ref(),
        text("SecretAccessKey").as_ref(),
        text("SessionToken").as_ref(),
        text("Expiration").as_ref(),
        source,
    )
}

/// The text of the first `<name>...</name>` in a short XML answer, with the five predefined
/// entities decoded.
pub fn read_xml_element(xml: &str, name: &str) -> Option<String> {
    let open = format!("<{name}>");
    let close = format!("</{name}>");
    let start = xml.find(&open)? + open.len();
    let end = start + xml.get(start..)?.find(&close)?;
    Some(
        xml.get(start..end)?
            .replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&quot;", "\"")
            .replace("&apos;", "'")
            .replace("&amp;", "&")
            .trim()
            .to_string(),
    )
}

/// Credentials as a source wrote them, or `None` when a key is missing or would not fit in a
/// header.
fn to_credentials(
    access_key_id: Option<&Value>,
    secret_access_key: Option<&Value>,
    session_token: Option<&Value>,
    expiration: Option<&Value>,
    source: AwsCredentialSource,
) -> Option<AwsChainCredentials> {
    let text = |value: Option<&Value>| {
        value
            .and_then(Value::as_str)
            .map(|text| text.trim().to_string())
            .unwrap_or_default()
    };
    let access_key_id = text(access_key_id);
    let secret_access_key = text(secret_access_key);
    let session_token = text(session_token);
    if !is_header_safe(&access_key_id)
        || !is_header_safe(&secret_access_key)
        || (!session_token.is_empty() && !is_header_safe(&session_token))
    {
        return None;
    }
    Some(AwsChainCredentials {
        access_key_id,
        secret_access_key,
        session_token: Some(session_token).filter(|token| !token.is_empty()),
        expires_at: expiration.and_then(read_expiration),
        source,
    })
}

/// STS's JSON gives seconds since the epoch; its XML, ECS, EKS and EC2 ISO 8601.
fn read_expiration(value: &Value) -> Option<DateTime<Utc>> {
    if let Some(seconds) = value.as_f64().filter(|seconds| seconds.is_finite()) {
        #[allow(clippy::cast_possible_truncation)]
        let milliseconds = (seconds * 1000.0).round() as i64;
        return Utc.timestamp_millis_opt(milliseconds).single();
    }
    let text = value.as_str()?.trim();
    if text.is_empty() {
        return None;
    }
    if let Ok(time) = DateTime::parse_from_rfc3339(text) {
        return Some(time.with_timezone(&Utc));
    }
    // A date alone is its first moment, in UTC.
    NaiveDate::parse_from_str(text, "%Y-%m-%d")
        .ok()
        .and_then(|day| day.and_hms_opt(0, 0, 0))
        .map(|time| time.and_utc())
}

fn parse_json_object(text: &str) -> Option<Map<String, Value>> {
    match serde_json::from_str::<Value>(text).ok()? {
        Value::Object(object) => Some(object),
        _ => None,
    }
}

/// A number as JavaScript writes it: `2`, not `2.0`.
fn js_number(number: f64) -> String {
    if number.fract() == 0.0 && number.abs() < 1e15 {
        #[allow(clippy::cast_possible_truncation)]
        let whole = number as i64;
        whole.to_string()
    } else {
        number.to_string()
    }
}

/// Throttled, timed out on the source's side, or the source's own failure.
const fn is_retryable_status(status: u16) -> bool {
    status == 429 || status == 408 || status >= 500
}

/// ` <who>: <words>.` from a source's answer, made safe to show: every secret replaced,
/// whitespace collapsed, cut to a line. Empty when it said nothing.
fn said_part(text: &str, secrets: &[&str], who: &str) -> String {
    let mut said = text.to_string();
    for secret in secrets {
        if secret.chars().count() >= 4 {
            said = said.replace(secret, "[redacted]");
        }
    }
    let said = said.split_whitespace().collect::<Vec<_>>().join(" ");
    if said.is_empty() {
        return String::new();
    }
    let said = if said.chars().count() > MAX_DETAIL_LENGTH {
        format!(
            "{}…",
            said.chars().take(MAX_DETAIL_LENGTH).collect::<String>()
        )
    } else {
        said
    };
    // The message ends as a sentence, whatever the source's words end with.
    let ends = said.ends_with(['.', '!', '?', '…']);
    format!(" {who}: {said}{}", if ends { "" } else { "." })
}

fn capitalize(text: &str) -> String {
    let mut characters = text.chars();
    match characters.next() {
        Some(first) => first.to_uppercase().chain(characters).collect(),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    #[test]
    fn a_container_uri_is_plain_http_only_to_this_machine_or_an_agent() {
        for allowed in [
            "https://credentials.example.com/role",
            "http://169.254.170.2/v2/credentials",
            "http://169.254.170.23/v1/credentials",
            "http://[fd00:ec2::23]/v1/credentials",
            "http://localhost:8080/credentials",
            "http://127.0.0.1:9911/x",
            "http://[::1]/x",
        ] {
            assert!(is_allowed_container_credentials_uri(allowed), "{allowed}");
        }
        for refused in [
            "http://credentials.example.com/role",
            "http://128.0.0.1/x",
            "http://127.0.0.256/x",
            "https://user:secret@credentials.example.com/",
            "ftp://127.0.0.1/x",
            "not a url",
        ] {
            assert!(!is_allowed_container_credentials_uri(refused), "{refused}");
        }
    }

    #[test]
    fn credentials_are_fetched_again_before_they_expire() -> Result<(), String> {
        let at = |text: &str| {
            DateTime::parse_from_rfc3339(text)
                .map(|time| time.with_timezone(&Utc))
                .map_err(|error| error.to_string())
        };
        let fetched = at("2026-12-17T12:00:00Z")?;
        let credentials = |expires_at: Option<DateTime<Utc>>| AwsChainCredentials {
            access_key_id: "AKIA".to_string(),
            secret_access_key: "secret".to_string(),
            session_token: None,
            expires_at,
            source: AwsCredentialSource::Container,
        };
        assert_eq!(
            refresh_at(&credentials(None), fetched),
            at("2026-12-17T12:15:00Z")?
        );
        assert_eq!(
            refresh_at(&credentials(Some(at("2026-12-17T13:00:00Z")?)), fetched),
            at("2026-12-17T12:55:00Z")?
        );
        assert_eq!(
            refresh_at(&credentials(Some(at("2026-12-17T12:04:00Z")?)), fetched),
            at("2026-12-17T12:02:00Z")?
        );
        assert_eq!(
            refresh_at(&credentials(Some(at("2026-12-17T11:00:00Z")?)), fetched),
            fetched
        );
        Ok(())
    }

    #[test]
    fn sts_answers_are_read_as_json_or_xml_and_refusals_hide_the_token() {
        let json = r#"{"AssumeRoleWithWebIdentityResponse":{"AssumeRoleWithWebIdentityResult":{"Credentials":{"AccessKeyId":"ASIA1","SecretAccessKey":"s1","SessionToken":"t1","Expiration":1797508800}}}}"#;
        let read = read_sts_credentials(json);
        assert_eq!(
            read.as_ref()
                .map(|c| (c.access_key_id.as_str(), c.session_token.as_deref())),
            Some(("ASIA1", Some("t1")))
        );
        assert_eq!(
            read.and_then(|c| c.expires_at).map(|t| t.timestamp()),
            Some(1_797_508_800)
        );
        let xml = "<AssumeRoleWithWebIdentityResponse><Credentials><AccessKeyId>ASIA2</AccessKeyId><SecretAccessKey>a&amp;b</SecretAccessKey><SessionToken>t2</SessionToken><Expiration>2026-12-17T13:00:00Z</Expiration></Credentials></AssumeRoleWithWebIdentityResponse>";
        let read = read_sts_credentials(xml);
        assert_eq!(
            read.as_ref().map(|c| c.secret_access_key.as_str()),
            Some("a&b")
        );
        assert!(read_sts_credentials("<Credentials></Credentials>").is_none());

        let refusal = AwsChainHttpResponse {
            status: 400,
            body_text: "<ErrorResponse><Error><Code>InvalidIdentityToken</Code><Message>Token eyJTOKENVALUE is not valid</Message></Error></ErrorResponse>".to_string(),
        };
        let error = explain_sts_error(
            &refusal,
            "arn:aws:iam::111122223333:role/r",
            &["eyJTOKENVALUE"],
        );
        assert!(!error.is_retryable);
        assert_eq!(
            error.message,
            "AWS STS did not accept this server's web identity token for the role arn:aws:iam::111122223333:role/r (HTTP 400 InvalidIdentityToken). Check that the token's issuer, the cluster's OIDC provider, is an identity provider in IAM. AWS STS said: Token [redacted] is not valid."
        );
        let throttled = AwsChainHttpResponse {
            status: 400,
            body_text: r#"{"Error":{"Code":"Throttling","Message":"Rate exceeded"}}"#.to_string(),
        };
        let error = explain_sts_error(&throttled, "arn:aws:iam::1:role/r", &[]);
        assert!(error.is_retryable);
        assert!(error.message.starts_with(
            "AWS STS could not give this server credentials just now (HTTP 400 Throttling)."
        ));
    }

    #[test]
    fn a_source_s_words_are_cut_to_a_line_and_end_as_a_sentence() {
        assert_eq!(
            said_part("  no\n role  ", &[], "It said"),
            " It said: no role."
        );
        assert_eq!(said_part("done!", &[], "It said"), " It said: done!");
        assert_eq!(said_part("", &[], "It said"), "");
        let long = "x".repeat(400);
        let said = said_part(&long, &[], "It said");
        assert!(said.ends_with("x…"));
        assert_eq!(said.chars().count(), " It said: ".chars().count() + 301);
        assert_eq!(
            said_part("abc secret abc", &["abc"], "It said"),
            " It said: abc secret abc."
        );
    }

    #[test]
    fn words_and_names_follow_node() {
        assert_eq!(
            describe_time_limit(Duration::from_millis(500)),
            "500 milliseconds"
        );
        assert_eq!(describe_time_limit(Duration::from_secs(1)), "1 second");
        assert_eq!(describe_time_limit(Duration::from_secs(30)), "30 seconds");
        assert_eq!(sts_host(" CN-North-1 "), "sts.cn-north-1.amazonaws.com.cn");
        assert_eq!(sts_host("eu-west-1"), "sts.eu-west-1.amazonaws.com");
        assert!(is_role_session_name("oneuptime-1797508800000"));
        assert!(!is_role_session_name("x"));
        assert!(!is_role_session_name("has space"));
        assert!(!is_header_safe("ASIA\tX"));
        assert!(is_header_safe("ASIAX"));
        assert_eq!(
            describe_container_endpoint("http://169.254.170.23/v1/credentials"),
            "the EKS Pod Identity agent (169.254.170.23)"
        );
        assert_eq!(
            describe_container_endpoint("http://127.0.0.1:9000/x"),
            "the container credentials endpoint (127.0.0.1:9000)"
        );
        assert_eq!(js_number(2.0), "2");
        assert_eq!(js_number(1.5), "1.5");
    }

    #[tokio::test]
    async fn aws_credential_chain_debug_display_control_chars_ecs_imds_and_token_files(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // AwsCredentialSource::as_str & Debug/Display impls
        for (src, name) in [
            (AwsCredentialSource::Environment, "environment"),
            (AwsCredentialSource::Profile, "profile"),
            (AwsCredentialSource::WebIdentity, "web-identity"),
            (AwsCredentialSource::Container, "container"),
            (AwsCredentialSource::InstanceProfile, "instance-profile"),
        ] {
            assert_eq!(src.as_str(), name);
        }
        let creds = AwsChainCredentials {
            access_key_id: "AKIA1234567890".to_owned(),
            secret_access_key: "SUPER_SECRET".to_owned(),
            session_token: Some("SESS".to_owned()),
            expires_at: None,
            source: AwsCredentialSource::Environment,
        };
        let cdbg = format!("{creds:?}");
        assert!(cdbg.contains("AKIA1234567890"));
        assert!(!cdbg.contains("SUPER_SECRET"));
        let err = AwsCredentialChainError::new(
            "bad creds".to_owned(),
            false,
            AwsCredentialSource::Profile,
        );
        assert_eq!(format!("{err}"), "bad creds");
        let opts_dbg = format!("{:?}", AwsChainOptions::default());
        assert!(opts_dbg.contains("AwsChainOptions"));

        // Control character in environment credentials
        let bad_env = AwsEnvironment::Given(std::collections::BTreeMap::from([
            ("AWS_ACCESS_KEY_ID".to_owned(), "AKIA\nBAD".to_owned()),
            ("AWS_SECRET_ACCESS_KEY".to_owned(), "SECRET".to_owned()),
        ]));
        let env_err = AwsDefaultCredentialChain::new(AwsChainOptions {
            env: bad_env,
            sources: vec![AwsCredentialSource::Environment],
            ..AwsChainOptions::default()
        })
        .credentials(Some("us-east-1"))
        .await;
        assert!(env_err.is_err_and(|e| e.message.contains("control character")));

        // Oversized shared credentials file (> MAX_SHARED_FILE_LENGTH)
        let tmp = tempfile::tempdir()?;
        let big_file = tmp.path().join("big_creds");
        std::fs::write(&big_file, vec![b'a'; MAX_SHARED_FILE_LENGTH + 16])?;
        let big_env = AwsEnvironment::Given(std::collections::BTreeMap::from([(
            "AWS_SHARED_CREDENTIALS_FILE".to_owned(),
            big_file.to_string_lossy().into_owned(),
        )]));
        let big_err = AwsDefaultCredentialChain::new(AwsChainOptions {
            env: big_env,
            sources: vec![AwsCredentialSource::Profile],
            home_directory: Some(tmp.path().to_string_lossy().into_owned()),
            ..AwsChainOptions::default()
        })
        .credentials(Some("us-east-1"))
        .await;
        assert!(big_err.is_err_and(|e| e.message.contains("longer than")));

        // Empty token file & oversized token file for WebIdentity
        let empty_tok = tmp.path().join("empty.jwt");
        std::fs::write(&empty_tok, "   ")?;
        let wi_empty = AwsDefaultCredentialChain::new(AwsChainOptions {
            env: AwsEnvironment::Given(std::collections::BTreeMap::from([
                (
                    "AWS_ROLE_ARN".to_owned(),
                    "arn:aws:iam::123456789012:role/wi".to_owned(),
                ),
                (
                    "AWS_WEB_IDENTITY_TOKEN_FILE".to_owned(),
                    empty_tok.to_string_lossy().into_owned(),
                ),
            ])),
            sources: vec![AwsCredentialSource::WebIdentity],
            ..AwsChainOptions::default()
        })
        .credentials(Some("us-east-1"))
        .await;
        assert!(wi_empty.is_err_and(|e| e.message.contains("is empty")));

        let newline_tok = tmp.path().join("bad.jwt");
        std::fs::write(&newline_tok, "header.payload\n.sig")?;
        let wi_nl = AwsDefaultCredentialChain::new(AwsChainOptions {
            env: AwsEnvironment::Given(std::collections::BTreeMap::from([
                (
                    "AWS_ROLE_ARN".to_owned(),
                    "arn:aws:iam::123456789012:role/wi".to_owned(),
                ),
                (
                    "AWS_WEB_IDENTITY_TOKEN_FILE".to_owned(),
                    newline_tok.to_string_lossy().into_owned(),
                ),
            ])),
            sources: vec![AwsCredentialSource::WebIdentity],
            ..AwsChainOptions::default()
        })
        .credentials(Some("us-east-1"))
        .await;
        assert!(wi_nl.is_err_and(|e| e.message.contains("not a token")));

        // Container endpoint with control character in authorization token
        let bad_ecs_tok = AwsDefaultCredentialChain::new(AwsChainOptions {
            env: AwsEnvironment::Given(std::collections::BTreeMap::from([
                (
                    "AWS_CONTAINER_CREDENTIALS_RELATIVE_URI".to_owned(),
                    "/v2/credentials/1".to_owned(),
                ),
                (
                    "AWS_CONTAINER_AUTHORIZATION_TOKEN".to_owned(),
                    "bad\ntok".to_owned(),
                ),
            ])),
            sources: vec![AwsCredentialSource::Container],
            ..AwsChainOptions::default()
        })
        .credentials(Some("us-east-1"))
        .await;
        assert!(bad_ecs_tok.is_err_and(|e| e.message.contains("control character")));

        // Container endpoint HTTP error & missing credentials JSON via mock AwsChainHttpClient
        #[derive(Debug)]
        struct StubHttp {
            status: u16,
            body: String,
            transport_err: bool,
        }
        #[async_trait]
        impl AwsChainHttpClient for StubHttp {
            async fn send(
                &self,
                _req: AwsChainHttpRequest,
            ) -> Result<AwsChainHttpResponse, AwsChainHttpError> {
                if self.transport_err {
                    Err(AwsChainHttpError {
                        message: "connect refused".to_owned(),
                        is_timeout: false,
                    })
                } else {
                    Ok(AwsChainHttpResponse {
                        status: self.status,
                        body_text: self.body.clone(),
                    })
                }
            }
        }

        let ecs_err = AwsDefaultCredentialChain::new(AwsChainOptions {
            env: AwsEnvironment::Given(std::collections::BTreeMap::from([(
                "AWS_CONTAINER_CREDENTIALS_RELATIVE_URI".to_owned(),
                "/v2/credentials/1".to_owned(),
            )])),
            http: Arc::new(StubHttp {
                status: 200,
                body: "{}".to_owned(),
                transport_err: true,
            }),
            sources: vec![AwsCredentialSource::Container],
            ..AwsChainOptions::default()
        })
        .credentials(Some("us-east-1"))
        .await;
        assert!(ecs_err.is_err_and(|e| e.message.contains("did not answer")));

        let ecs_empty = AwsDefaultCredentialChain::new(AwsChainOptions {
            env: AwsEnvironment::Given(std::collections::BTreeMap::from([(
                "AWS_CONTAINER_CREDENTIALS_RELATIVE_URI".to_owned(),
                "/v2/credentials/1".to_owned(),
            )])),
            http: Arc::new(StubHttp {
                status: 200,
                body: "{}".to_owned(),
                transport_err: false,
            }),
            sources: vec![AwsCredentialSource::Container],
            ..AwsChainOptions::default()
        })
        .credentials(Some("us-east-1"))
        .await;
        assert!(ecs_empty.is_err_and(|e| e.message.contains("answered without credentials")));

        // IMDSv2 IPv6 mode + transport error (first attempt hop limit message)
        let imds_v6 = AwsDefaultCredentialChain::new(AwsChainOptions {
            env: AwsEnvironment::Given(std::collections::BTreeMap::from([(
                "AWS_EC2_METADATA_SERVICE_ENDPOINT_MODE".to_owned(),
                "IPv6".to_owned(),
            )])),
            http: Arc::new(StubHttp {
                status: 200,
                body: String::new(),
                transport_err: true,
            }),
            sources: vec![AwsCredentialSource::InstanceProfile],
            ..AwsChainOptions::default()
        })
        .credentials(Some("us-east-1"))
        .await;
        assert!(imds_v6.is_err_and(|e| e.message.contains("hop limit")));

        // Profile with unparseable credential_process & empty credential_process
        let creds_bad_proc = tmp.path().join("bad_proc");
        std::fs::write(
            &creds_bad_proc,
            "[default]\ncredential_process = \"unterminated\n",
        )?;
        let proc_err = AwsDefaultCredentialChain::new(AwsChainOptions {
            env: AwsEnvironment::Given(std::collections::BTreeMap::from([(
                "AWS_SHARED_CREDENTIALS_FILE".to_owned(),
                creds_bad_proc.to_string_lossy().into_owned(),
            )])),
            sources: vec![AwsCredentialSource::Profile],
            home_directory: Some(tmp.path().to_string_lossy().into_owned()),
            ..AwsChainOptions::default()
        })
        .credentials(Some("us-east-1"))
        .await;
        assert!(proc_err.is_err_and(|e| e.message.contains("is not one program")));

        let creds_empty_proc = tmp.path().join("empty_proc");
        std::fs::write(&creds_empty_proc, "[default]\ncredential_process = \"\"\n")?;
        let proc_empty = AwsDefaultCredentialChain::new(AwsChainOptions {
            env: AwsEnvironment::Given(std::collections::BTreeMap::from([(
                "AWS_SHARED_CREDENTIALS_FILE".to_owned(),
                creds_empty_proc.to_string_lossy().into_owned(),
            )])),
            sources: vec![AwsCredentialSource::Profile],
            home_directory: Some(tmp.path().to_string_lossy().into_owned()),
            ..AwsChainOptions::default()
        })
        .credentials(Some("us-east-1"))
        .await;
        assert!(proc_empty.is_err_and(|e| e.message.contains("is empty")));

        // Profile credential_process failure variants (with can_write_file = false):
        // missing binary, oversized output, non-JSON, missing Version, missing keys, bad Expiration, expired Expiration, killed by signal!
        let run_cp = |cmd: &str, name: &str| {
            let p = tmp.path().join(name);
            let _ = std::fs::write(&p, format!("[default]\ncredential_process = {cmd}\n"));
            AwsDefaultCredentialChain::new(AwsChainOptions {
                env: AwsEnvironment::Given(std::collections::BTreeMap::from([(
                    "AWS_SHARED_CREDENTIALS_FILE".to_owned(),
                    p.to_string_lossy().into_owned(),
                )])),
                sources: vec![AwsCredentialSource::Profile],
                home_directory: Some(tmp.path().to_string_lossy().into_owned()),
                can_write_file: Arc::new(|_| false),
                ..AwsChainOptions::default()
            })
        };
        assert!(run_cp("/nonexistent/oneuptime-cp-bin", "cp_missing")
            .credentials(None)
            .await
            .is_err_and(|e| e.message.contains("could not be started")));
        assert!(run_cp(
            "/bin/sh -c 'head -c 200000 /dev/zero | tr \"\\0\" A'",
            "cp_big"
        )
        .credentials(None)
        .await
        .is_err_and(|e| e.message.contains("printed more than")));
        assert!(run_cp("/bin/sh -c 'kill -9 $$'", "cp_kill")
            .credentials(None)
            .await
            .is_err_and(|e| e.message.contains("was stopped by")));
        assert!(run_cp("/bin/echo not-json", "cp_nojson")
            .credentials(None)
            .await
            .is_err_and(|e| e.message.contains("JSON object")));
        assert!(run_cp("/bin/echo '{}'", "cp_noversion")
            .credentials(None)
            .await
            .is_err_and(|e| e.message.contains("no Version")));
        assert!(run_cp("/bin/echo '{\"Version\":1}'", "cp_nokeys")
            .credentials(None)
            .await
            .is_err_and(|e| e.message.contains("no AccessKeyId")));
        assert!(run_cp(
            "/bin/echo '{\"Version\":1,\"AccessKeyId\":\"AKIA1\",\"SecretAccessKey\":\"SEC1\",\"Expiration\":\"not-a-date\"}'",
            "cp_baddate"
        )
        .credentials(None)
        .await
        .is_err_and(|e| e.message.contains("not a date")));
        assert!(run_cp(
            "/bin/echo '{\"Version\":1,\"AccessKeyId\":\"AKIA1\",\"SecretAccessKey\":\"SEC1\",\"Expiration\":\"2000-01-01T00:00:00Z\"}'",
            "cp_expired"
        )
        .credentials(None)
        .await
        .is_err_and(|e| e.message.contains("expired at")));

        // Profile with control character in aws_secret_access_key & partial keys & unreadable dir
        let creds_ctrl = tmp.path().join("ctrl_creds");
        std::fs::write(
            &creds_ctrl,
            "[default]\naws_access_key_id = AKIA1\naws_secret_access_key = SEC\x07BAD\n",
        )?;
        assert!(AwsDefaultCredentialChain::new(AwsChainOptions {
            env: AwsEnvironment::Given(std::collections::BTreeMap::from([(
                "AWS_SHARED_CREDENTIALS_FILE".to_owned(),
                creds_ctrl.to_string_lossy().into_owned(),
            )])),
            sources: vec![AwsCredentialSource::Profile],
            home_directory: Some(tmp.path().to_string_lossy().into_owned()),
            ..AwsChainOptions::default()
        })
        .credentials(None)
        .await
        .is_err_and(|e| e.message.contains("control character")));

        let creds_partial = tmp.path().join("partial_creds");
        std::fs::write(
            &creds_partial,
            "[default]\naws_secret_access_key = ONLY_SEC\n",
        )?;
        assert!(AwsDefaultCredentialChain::new(AwsChainOptions {
            env: AwsEnvironment::Given(std::collections::BTreeMap::from([(
                "AWS_SHARED_CREDENTIALS_FILE".to_owned(),
                creds_partial.to_string_lossy().into_owned(),
            )])),
            sources: vec![AwsCredentialSource::Profile],
            home_directory: Some(tmp.path().to_string_lossy().into_owned()),
            ..AwsChainOptions::default()
        })
        .credentials(None)
        .await
        .is_err());

        // Environment partial key (only secret)
        assert!(AwsDefaultCredentialChain::new(AwsChainOptions {
            env: AwsEnvironment::Given(std::collections::BTreeMap::from([(
                "AWS_SECRET_ACCESS_KEY".to_owned(),
                "ONLY_SEC".to_owned(),
            )])),
            sources: vec![AwsCredentialSource::Environment],
            ..AwsChainOptions::default()
        })
        .credentials(None)
        .await
        .is_err());

        // WebIdentity: invalid role ARN, STS transport failure, STS empty credentials, custom session name
        let valid_tok = tmp.path().join("valid.jwt");
        std::fs::write(&valid_tok, "eyJ.valid.token")?;
        assert!(AwsDefaultCredentialChain::new(AwsChainOptions {
            env: AwsEnvironment::Given(std::collections::BTreeMap::from([
                ("AWS_ROLE_ARN".to_owned(), "not-an-arn".to_owned()),
                (
                    "AWS_WEB_IDENTITY_TOKEN_FILE".to_owned(),
                    valid_tok.to_string_lossy().into_owned(),
                ),
            ])),
            sources: vec![AwsCredentialSource::WebIdentity],
            ..AwsChainOptions::default()
        })
        .credentials(None)
        .await
        .is_err_and(|e| e.message.contains("is not the ARN")));

        assert!(AwsDefaultCredentialChain::new(AwsChainOptions {
            env: AwsEnvironment::Given(std::collections::BTreeMap::from([
                (
                    "AWS_ROLE_ARN".to_owned(),
                    "arn:aws:iam::111122223333:role/oneuptime".to_owned(),
                ),
                (
                    "AWS_WEB_IDENTITY_TOKEN_FILE".to_owned(),
                    valid_tok.to_string_lossy().into_owned(),
                ),
                (
                    "AWS_ROLE_SESSION_NAME".to_owned(),
                    "custom-session".to_owned(),
                ),
            ])),
            http: Arc::new(StubHttp {
                status: 200,
                body: String::new(),
                transport_err: true,
            }),
            sources: vec![AwsCredentialSource::WebIdentity],
            ..AwsChainOptions::default()
        })
        .credentials(Some("us-west-2"))
        .await
        .is_err_and(|e| e.message.contains("AWS STS could not be reached")));

        assert!(AwsDefaultCredentialChain::new(AwsChainOptions {
            env: AwsEnvironment::Given(std::collections::BTreeMap::from([
                (
                    "AWS_ROLE_ARN".to_owned(),
                    "arn:aws:iam::111122223333:role/oneuptime".to_owned(),
                ),
                (
                    "AWS_WEB_IDENTITY_TOKEN_FILE".to_owned(),
                    valid_tok.to_string_lossy().into_owned(),
                ),
            ])),
            http: Arc::new(StubHttp {
                status: 200,
                body: r#"{"AssumeRoleWithWebIdentityResponse":{}}"#.to_owned(),
                transport_err: false,
            }),
            sources: vec![AwsCredentialSource::WebIdentity],
            ..AwsChainOptions::default()
        })
        .credentials(None)
        .await
        .is_err_and(|e| e.message.contains("answered without credentials")));

        // IMDSv2 second-request transport error ("stopped answering")
        #[derive(Debug)]
        struct SecondFailsHttp(std::sync::atomic::AtomicUsize);
        #[async_trait]
        impl AwsChainHttpClient for SecondFailsHttp {
            async fn send(
                &self,
                _req: AwsChainHttpRequest,
            ) -> Result<AwsChainHttpResponse, AwsChainHttpError> {
                if self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
                    Ok(AwsChainHttpResponse {
                        status: 200,
                        body_text: "imds-token".to_owned(),
                    })
                } else {
                    Err(AwsChainHttpError {
                        message: "reset".to_owned(),
                        is_timeout: false,
                    })
                }
            }
        }
        assert!(AwsDefaultCredentialChain::new(AwsChainOptions {
            http: Arc::new(SecondFailsHttp(std::sync::atomic::AtomicUsize::new(0))),
            sources: vec![AwsCredentialSource::InstanceProfile],
            ..AwsChainOptions::default()
        })
        .credentials(None)
        .await
        .is_err_and(|e| e.message.contains("stopped answering")));

        // credential_process: relative path, writable config file, TooMuchOutput, and Killed (Unix)
        #[cfg(unix)]
        {
            let dir = tempfile::tempdir()?;
            let home = dir.path().to_string_lossy().into_owned();
            let cfg_rel = dir.path().join("cfg_rel");
            std::fs::write(&cfg_rel, "[default]\ncredential_process = relative_bin\n")?;
            let err_rel = AwsDefaultCredentialChain::new(AwsChainOptions {
                env: AwsEnvironment::Given(BTreeMap::from([(
                    "AWS_CONFIG_FILE".to_owned(),
                    cfg_rel.to_string_lossy().into_owned(),
                )])),
                home_directory: Some(home.clone()),
                sources: vec![AwsCredentialSource::Profile],
                can_write_file: Arc::new(|_| false),
                ..AwsChainOptions::default()
            })
            .credentials(None)
            .await;
            assert!(
                err_rel
                    .as_ref()
                    .is_err_and(|e| e.message.contains("without its full path")),
                "{err_rel:?}"
            );

            let writable_script = dir.path().join("writable.sh");
            std::fs::write(&writable_script, "#!/bin/sh\necho ok\n")?;
            std::fs::set_permissions(&writable_script, std::fs::Permissions::from_mode(0o755))?;
            let cfg_writable = dir.path().join("cfg_writable");
            std::fs::write(
                &cfg_writable,
                format!(
                    "[default]\ncredential_process = {}\n",
                    writable_script.display()
                ),
            )?;
            let err_writable = AwsDefaultCredentialChain::new(AwsChainOptions {
                env: AwsEnvironment::Given(BTreeMap::from([(
                    "AWS_CONFIG_FILE".to_owned(),
                    cfg_writable.to_string_lossy().into_owned(),
                )])),
                home_directory: Some(home.clone()),
                sources: vec![AwsCredentialSource::Profile],
                can_write_file: Arc::new(|_| true),
                ..AwsChainOptions::default()
            })
            .credentials(None)
            .await;
            assert!(
                err_writable
                    .as_ref()
                    .is_err_and(|e| e.message.contains("read-only")),
                "{err_writable:?}"
            );

            // Script that outputs > 64KB -> TooMuchOutput
            let noisy_script = dir.path().join("noisy.sh");
            std::fs::write(
                &noisy_script,
                "#!/bin/sh\nhead -c 70000 /dev/zero | tr '\\0' 'a'\n",
            )?;
            std::fs::set_permissions(&noisy_script, std::fs::Permissions::from_mode(0o755))?;
            let cfg_noisy = dir.path().join("cfg_noisy");
            std::fs::write(
                &cfg_noisy,
                format!(
                    "[default]\ncredential_process = {}\n",
                    noisy_script.display()
                ),
            )?;
            let err_noisy = AwsDefaultCredentialChain::new(AwsChainOptions {
                env: AwsEnvironment::Given(BTreeMap::from([(
                    "AWS_CONFIG_FILE".to_owned(),
                    cfg_noisy.to_string_lossy().into_owned(),
                )])),
                home_directory: Some(home.clone()),
                sources: vec![AwsCredentialSource::Profile],
                can_write_file: Arc::new(|_| false),
                ..AwsChainOptions::default()
            })
            .credentials(None)
            .await;
            assert!(
                err_noisy
                    .as_ref()
                    .is_err_and(|e| e.message.contains("printed more than")),
                "{err_noisy:?}"
            );

            // Script that kills itself with SIGKILL -> Killed
            let kill_script = dir.path().join("kill.sh");
            std::fs::write(&kill_script, "#!/bin/sh\nkill -9 $$\n")?;
            std::fs::set_permissions(&kill_script, std::fs::Permissions::from_mode(0o755))?;
            let cfg_kill = dir.path().join("cfg_kill");
            std::fs::write(
                &cfg_kill,
                format!(
                    "[default]\ncredential_process = {}\n",
                    kill_script.display()
                ),
            )?;
            let err_kill = AwsDefaultCredentialChain::new(AwsChainOptions {
                env: AwsEnvironment::Given(BTreeMap::from([(
                    "AWS_CONFIG_FILE".to_owned(),
                    cfg_kill.to_string_lossy().into_owned(),
                )])),
                home_directory: Some(home),
                sources: vec![AwsCredentialSource::Profile],
                can_write_file: Arc::new(|_| false),
                ..AwsChainOptions::default()
            })
            .credentials(None)
            .await;
            assert!(
                err_kill
                    .as_ref()
                    .is_err_and(|e| e.message.contains("was stopped by")),
                "{err_kill:?}"
            );
        }

        Ok(())
    }
}
