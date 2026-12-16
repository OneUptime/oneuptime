//! The clouds a saving's change is made in, and how each is reached: one HTTP client, the
//! endpoints (real, or a test's fake cloud), the AWS identity OneUptime signs in to roles
//! with, and the role checks and sessions this process keeps.

use super::aws::{self, AwsKeys, RoleVerdict};
use super::cloud::{http_client, CloudError, ConnectionSettings, Endpoints, StepOutcome};
use super::target::{Target, AWS, AZURE, GCP};
use super::{azure, gcp};
use chrono::{DateTime, Utc};
use ou_config::EnvSource;
use ou_notifications::aws_sts::AwsStsClient;
use parking_lot::Mutex;
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Stops an instance: kept on, started again by its undo.
pub const KIND_STOP_INSTANCE: &str = "StopInstance";
/// Stops an RDS database.
pub const KIND_STOP_DATABASE: &str = "StopDatabase";

/// The tracking issue named when a change of a kind this server does not make yet is met.
pub const NOT_PORTED_ISSUE: &str = "https://github.com/OneUptime/oneuptime/issues/14468";

/// A change of a kind this server does not make yet: failed as such, nothing changed.
pub fn not_ported(kind: &str) -> CloudError {
    CloudError::settings(format!(
        "This OneUptime does not make a change of this kind yet ({kind}), so nothing was changed. Make it in your cloud's console; {NOT_PORTED_ISSUE} tracks it."
    ))
}

/// One step of a change: what it is, where, and where it got to.
#[derive(Debug, Clone, Copy)]
pub struct Run<'a> {
    /// `StopInstance`, `StopDatabase`, ...
    pub kind: &'a str,
    /// The resource, as its cloud names it.
    pub target: &'a Target,
    /// Where this change (or its undo) is.
    pub progress: &'a Map<String, Value>,
}

/// Where the AWS keys OneUptime signs in to customers' roles with come from.
#[derive(Clone)]
pub enum AwsIdentity {
    /// `CLOUD_CONNECT_AWS_ACCESS_KEY_ID` and `CLOUD_CONNECT_AWS_SECRET_ACCESS_KEY`, else
    /// the server's own AWS credentials (environment, ECS, web identity, EC2).
    Server(Arc<EnvSource>, Arc<AwsStsClient>),
    /// Fixed keys: a test's.
    Fixed(AwsKeys),
}

impl std::fmt::Debug for AwsIdentity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Server(..) => f.write_str("AwsIdentity::Server"),
            Self::Fixed(_) => f.write_str("AwsIdentity::Fixed"),
        }
    }
}

type RoleChecks = Arc<Mutex<HashMap<String, (RoleVerdict, Instant)>>>;
type Sessions = Arc<Mutex<HashMap<String, (AwsKeys, DateTime<Utc>)>>>;

/// The clouds, reached as one.
#[derive(Clone, Debug)]
pub struct Clouds {
    pub(crate) http: reqwest::Client,
    pub(crate) endpoints: Endpoints,
    aws_identity: AwsIdentity,
    /// How many times a call is sent, at most, when its cloud fails for now.
    pub(crate) attempts: u32,
    /// The first wait before a call is sent again; each wait after it is twice as long.
    retry_base: Duration,
    pub(crate) aws_role_checks: RoleChecks,
    pub(crate) aws_sessions: Sessions,
    /// The Google token and the Entra token, kept until a minute before they end.
    pub(crate) tokens: Arc<Mutex<HashMap<String, (String, Instant)>>>,
}

impl Clouds {
    /// The real clouds, signing in to AWS roles as this server.
    pub fn new(env: Arc<EnvSource>) -> Result<Self, String> {
        Ok(Self::with(
            http_client()?,
            Endpoints::real(),
            AwsIdentity::Server(env, Arc::new(AwsStsClient::default())),
            Duration::from_secs(1),
        ))
    }

    /// Every cloud answered at `base` (a test's fake cloud), AWS roles signed in to with
    /// `aws_keys`, and calls sent again after 10 ms.
    pub fn local(base: &str, aws_keys: AwsKeys) -> Result<Self, String> {
        Ok(Self::with(
            http_client()?,
            Endpoints::local(base),
            AwsIdentity::Fixed(aws_keys),
            Duration::from_millis(10),
        ))
    }

    fn with(
        http: reqwest::Client,
        endpoints: Endpoints,
        aws_identity: AwsIdentity,
        retry_base: Duration,
    ) -> Self {
        Self {
            http,
            endpoints,
            aws_identity,
            attempts: 3,
            retry_base,
            aws_role_checks: Arc::default(),
            aws_sessions: Arc::default(),
            tokens: Arc::default(),
        }
    }

    /// Waits before a call's next try.
    pub(crate) async fn pause(&self, attempt: u32) {
        let factor = 2u32.saturating_pow(attempt.saturating_sub(1));
        tokio::time::sleep(self.retry_base.saturating_mul(factor)).await;
    }

    /// The keys OneUptime signs in to a customer's AWS role with.
    pub(crate) async fn aws_server_keys(&self, region: &str) -> Result<AwsKeys, String> {
        match &self.aws_identity {
            AwsIdentity::Fixed(keys) => Ok(keys.clone()),
            AwsIdentity::Server(env, sts) => {
                if let (Some(access_key_id), Some(secret_access_key)) = (
                    env.get_non_empty("CLOUD_CONNECT_AWS_ACCESS_KEY_ID"),
                    env.get_non_empty("CLOUD_CONNECT_AWS_SECRET_ACCESS_KEY"),
                ) {
                    return Ok(AwsKeys {
                        access_key_id,
                        secret_access_key,
                        session_token: None,
                    });
                }
                let found = sts.resolve_server_credentials(region).await?;
                Ok(AwsKeys {
                    access_key_id: found.access_key_id,
                    secret_access_key: found.secret_access_key,
                    session_token: found.session_token,
                })
            }
        }
    }

    /// A token kept for `key`, while it holds.
    pub(crate) fn kept_token(&self, key: &str) -> Option<String> {
        self.tokens
            .lock()
            .get(key)
            .and_then(|(token, until)| (Instant::now() < *until).then(|| token.clone()))
    }

    /// Keeps a token for `key` until a minute before it ends.
    pub(crate) fn keep_token(&self, key: String, token: &str, expires_in_seconds: u64) {
        let lifetime = Duration::from_secs(expires_in_seconds.saturating_sub(60));
        if lifetime.is_zero() {
            return;
        }
        self.tokens
            .lock()
            .insert(key, (token.to_string(), Instant::now() + lifetime));
    }

    /// Makes one step of a change.
    pub async fn apply(
        &self,
        settings: &ConnectionSettings,
        provider: &str,
        run: &Run<'_>,
    ) -> Result<StepOutcome, CloudError> {
        match provider {
            AWS => aws::apply(self, settings, run).await,
            AZURE => azure::apply(self, settings, run).await,
            GCP => gcp::apply(self, settings, run).await,
            other => Err(CloudError::settings(format!(
                "OneUptime does not act on savings in {other}."
            ))),
        }
    }

    /// Takes one step of a change back.
    pub async fn undo(
        &self,
        settings: &ConnectionSettings,
        provider: &str,
        run: &Run<'_>,
    ) -> Result<StepOutcome, CloudError> {
        match provider {
            AWS => aws::undo(self, settings, run).await,
            AZURE => azure::undo(self, settings, run).await,
            GCP => gcp::undo(self, settings, run).await,
            other => Err(CloudError::settings(format!(
                "OneUptime does not act on savings in {other}."
            ))),
        }
    }
}
