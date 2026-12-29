//! The clouds a saving's change is made in, and how each is reached: one HTTP client, the
//! endpoints (real, or a test's fake cloud), the AWS identity OneUptime signs in to roles
//! with, what every server knows of those roles' checks, and the sessions this process keeps -
//! and what it keeps of the App Service reads an app's page asks Azure for
//! (`app_platforms::app_service_activity`).

use super::aws::{self, AwsCallerIdentity, AwsKeys};
use super::cloud::{http_client, CloudError, ConnectionSettings, Endpoints, StepOutcome};
use super::target::{is_aws_region, Target, AWS, AZURE, GCP};
use super::{azure, gcp};
use crate::app_platforms::app_service_activity::KeptAppServiceReads;
use chrono::{DateTime, Utc};
use ou_cache::CacheBackend;
use ou_config::EnvSource;
use ou_http_kit::aws_home_region;
use ou_notifications::aws_credentials::NO_AWS_CREDENTIALS_MESSAGE;
use ou_notifications::aws_role_checks::AwsRoleChecks;
use ou_notifications::aws_sts::AwsStsClient;
use ou_runtime::job_places::WaitsOutside;
use parking_lot::Mutex;
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::future::Future;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How long the AWS identity read from STS is kept (Node's `IDENTITY_CACHE_MS`).
pub const AWS_IDENTITY_KEPT: Duration = Duration::from_secs(60 * 60);
/// After the identity could not be read, when it is asked again (`FAILURE_CACHE_MS`).
pub const AWS_IDENTITY_FAILURE_KEPT: Duration = Duration::from_secs(5 * 60);

/// The variable the log names when it says where OneUptime's key would be.
const CLOUD_CONNECT_AWS_ACCESS_KEY_ID: &str = "CLOUD_CONNECT_AWS_ACCESS_KEY_ID";

/// What taking back a change that deleted or released something answers: it is gone.
pub const CANNOT_BE_UNDONE: &str =
    "This change cannot be undone: what it deleted or released is gone.";

/// A change of a kind a cloud's steps do not make (Node's `notMade`): failed as such,
/// nothing changed. No saving's plan asks for one.
pub fn not_made(provider_title: &str, kind: &str) -> CloudError {
    CloudError::settings(format!(
        "OneUptime does not make a change of this kind in {provider_title}: {kind}."
    ))
}

/// What a change that does not say what it needs fails with (Node's `needs`): `what` is
/// "which size to resize to", "what the instance's size was", ...
pub fn needs<'a>(value: Option<&'a str>, what: &str) -> Result<&'a str, CloudError> {
    value
        .filter(|value| !value.is_empty())
        .ok_or_else(|| CloudError::settings(format!("The change does not say {what}.")))
}

/// One step of a change: what it is, where, and where it got to (Node's `CloudSavingsRun`,
/// and `CloudSavingsUndoRun` when it is taken back).
#[derive(Debug, Clone, Copy)]
pub struct Run<'a> {
    /// The change's id: what OneUptime tags the snapshot and the disk it makes with.
    pub action_id: &'a str,
    /// `StopInstance`, `StopDatabase`, ...
    pub kind: &'a str,
    /// The resource, as its cloud names it.
    pub target: &'a Target,
    /// What it becomes: a size, a database class, a volume type.
    pub to: Option<&'a str>,
    /// A disk: whether a final snapshot is taken before it is deleted.
    pub final_snapshot: bool,
    /// Where this change (or its undo) is.
    pub progress: &'a Map<String, Value>,
    /// Taking it back: where the change itself got to, as its steps kept it - the size it
    /// was, the final snapshot it took - which is what its undo puts back.
    pub applied: &'a Map<String, Value>,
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

type Sessions = Arc<Mutex<HashMap<String, (AwsKeys, DateTime<Utc>)>>>;
/// The identity read last (or that none could be), when, and for how long it holds.
type KeptIdentity = Arc<Mutex<Option<(Option<AwsCallerIdentity>, Instant, Duration)>>>;

/// The home Region of the partition the server runs in (`AWS_REGION`, else
/// `AWS_DEFAULT_REGION`), or us-east-1 (Node's `getServerStsRegion`).
fn server_sts_region(env: &EnvSource) -> &'static str {
    let region = ["AWS_REGION", "AWS_DEFAULT_REGION"]
        .iter()
        .filter_map(|name| env.get_non_empty(name))
        .map(|value| value.trim().to_lowercase())
        .find(|value| is_aws_region(value))
        .unwrap_or_default();
    aws_home_region(&region)
}

/// The key OneUptime was given for signing in to customers' AWS roles, if it was.
fn cloud_connect_key(env: &EnvSource) -> Option<AwsKeys> {
    let read = |name: &str| {
        let value = env.get_non_empty(name)?.trim().to_string();
        (!value.is_empty()).then_some(value)
    };
    Some(AwsKeys {
        access_key_id: read(CLOUD_CONNECT_AWS_ACCESS_KEY_ID)?,
        secret_access_key: read("CLOUD_CONNECT_AWS_SECRET_ACCESS_KEY")?,
        session_token: None,
    })
}

/// The keys of the server's own AWS identity, from the first source its environment sets up.
async fn own_keys(sts: &AwsStsClient, region: &str) -> Result<AwsKeys, String> {
    let found = sts.resolve_server_credentials(region).await?;
    Ok(AwsKeys {
        access_key_id: found.access_key_id,
        secret_access_key: found.secret_access_key,
        session_token: found.session_token,
    })
}

/// The clouds, reached as one.
#[derive(Clone)]
pub struct Clouds {
    pub(crate) http: reqwest::Client,
    /// Where each cloud API is reached (real hosts in production, or a local test base URL).
    pub endpoints: Endpoints,
    aws_identity: AwsIdentity,
    /// How many times a call is sent, at most, when its cloud fails for now.
    pub(crate) attempts: u32,
    /// The first wait before a call is sent again; each wait after it is twice as long.
    retry_base: Duration,
    /// What the last check of each connection's AWS role found, on any server.
    pub(crate) aws_role_checks: AwsRoleChecks,
    pub(crate) aws_sessions: Sessions,
    /// The cache that every server shares: AWS role sign-ins remember their temporary key IDs
    /// there (`OneUptimeAwsSessions`), so calls made in OneUptime's own sessions are recognized
    /// in CloudTrail.
    pub(crate) cache: Option<Arc<dyn CacheBackend>>,
    /// The Google token and the Entra token, kept until a minute before they end.
    pub(crate) tokens: Arc<Mutex<HashMap<String, (String, Instant)>>>,
    /// Who this OneUptime is on AWS, as STS last said.
    aws_server_identity: KeptIdentity,
    /// The App Service reads kept for a minute, and the live reads counted here while the
    /// shared cache cannot be reached.
    pub(crate) app_service_reads: Arc<Mutex<KeptAppServiceReads>>,
}

impl std::fmt::Debug for Clouds {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Clouds")
            .field("endpoints", &self.endpoints)
            .field("aws_identity", &self.aws_identity)
            .field("attempts", &self.attempts)
            .field("retry_base", &self.retry_base)
            .field("has_cache", &self.cache.is_some())
            .finish_non_exhaustive()
    }
}

impl Clouds {
    /// The real clouds, signing in to AWS roles as this server. What a check of a role found is
    /// kept in `cache`, the one that every server shares: a test of a connection and every part
    /// that reads through it go by the same check. Without one, they are held together within
    /// this server only.
    pub fn new(env: Arc<EnvSource>, cache: Option<Arc<dyn CacheBackend>>) -> Result<Self, String> {
        let mut clouds = Self::with(
            http_client()?,
            Endpoints::real(),
            AwsIdentity::Server(env, Arc::new(AwsStsClient::default())),
            Duration::from_secs(1),
        );
        clouds.aws_role_checks = AwsRoleChecks::of_this_server();
        Ok(match cache {
            Some(cache) => clouds.with_cache(cache),
            None => clouds,
        })
    }

    /// Every cloud answered at `base` (a test's fake cloud), AWS roles signed in to with
    /// `aws_keys`, and calls sent again after 10 ms.
    #[cfg(any(test, feature = "testkit"))]
    pub fn local(base: &str, aws_keys: AwsKeys) -> Result<Self, String> {
        Self::local_as(base, AwsIdentity::Fixed(aws_keys))
    }

    /// Every cloud answered at `base` (a test's fake cloud), signing in to AWS roles as
    /// `aws_identity` says, and calls sent again after 10 ms.
    #[cfg(any(test, feature = "testkit"))]
    pub fn local_as(base: &str, aws_identity: AwsIdentity) -> Result<Self, String> {
        Ok(Self::with(
            http_client()?,
            Endpoints::local(base),
            aws_identity,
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
            aws_role_checks: AwsRoleChecks::default(),
            aws_sessions: Arc::default(),
            cache: None,
            tokens: Arc::default(),
            aws_server_identity: Arc::default(),
            app_service_reads: Arc::default(),
        }
    }

    /// The same, with the cache that every server shares: what a check of an AWS role found is
    /// kept there, and the key IDs of the sessions (`OneUptimeAwsSessions`).
    #[must_use]
    pub fn with_cache(mut self, cache: Arc<dyn CacheBackend>) -> Self {
        self.aws_role_checks = self.aws_role_checks.with_cache(Arc::clone(&cache));
        self.cache = Some(cache);
        self
    }

    /// The same, holding no token of an earlier sign-in: a test of a connection says whether its
    /// key works now, not that it worked an hour ago.
    #[must_use]
    pub(crate) fn signing_in_anew(&self) -> Self {
        Self {
            tokens: Arc::default(),
            ..self.clone()
        }
    }

    /// Who this OneUptime is on AWS - the identity customers' IAM roles trust - or `None`
    /// when it has none or AWS refused it (Node's `AwsServerIdentity.getIdentity`). What
    /// STS says is kept an hour; that it could not be read, five minutes.
    pub async fn aws_server_identity(&self) -> Option<AwsCallerIdentity> {
        if let Some((identity, at, holds_for)) = self.aws_server_identity.lock().clone() {
            if at.elapsed() < holds_for {
                return identity;
            }
        }
        let identity = self.read_aws_server_identity().await;
        let holds_for = if identity.is_some() {
            AWS_IDENTITY_KEPT
        } else {
            AWS_IDENTITY_FAILURE_KEPT
        };
        *self.aws_server_identity.lock() = Some((identity.clone(), Instant::now(), holds_for));
        identity
    }

    /// Asks STS who this OneUptime's AWS identity is: the Cloud Connect key (asked in
    /// us-east-1), else the server's own credentials (asked in the home Region of the
    /// partition the server runs in).
    async fn read_aws_server_identity(&self) -> Option<AwsCallerIdentity> {
        let (region, source) = match &self.aws_identity {
            AwsIdentity::Fixed(_) => ("us-east-1", "a fixed key"),
            AwsIdentity::Server(env, _) if cloud_connect_key(env).is_some() => {
                ("us-east-1", CLOUD_CONNECT_AWS_ACCESS_KEY_ID)
            }
            AwsIdentity::Server(env, _) => {
                (server_sts_region(env), "the server's own AWS credentials")
            }
        };
        let keys = match self.aws_server_keys(region).await {
            Ok(keys) => keys,
            Err(error) => {
                let words = format!(
                    "Cloud connections: this OneUptime has no Cloud Connect access key ({CLOUD_CONNECT_AWS_ACCESS_KEY_ID}) and no AWS credentials of its own, so the IAM role way of connecting AWS is not offered. {error}"
                );
                // No AWS here at all is how most installations run: said quietly.
                if error.starts_with(NO_AWS_CREDENTIALS_MESSAGE) {
                    tracing::debug!("{words}");
                } else {
                    tracing::warn!("{words}");
                }
                return None;
            }
        };
        let ask = |keys: AwsKeys| async move { aws::caller_identity(self, &keys, region).await };
        match self.ask_aws_as_server(&keys, region, ask).await {
            Ok(identity) => Some(identity),
            Err(error) => {
                tracing::error!(
                    "Cloud connections: AWS refused this OneUptime's own identity ({source}), so the IAM role way of connecting AWS is not offered. {}",
                    error.message
                );
                None
            }
        }
    }

    /// Waits before a call's next try.
    pub(crate) async fn pause(&self, attempt: u32) {
        let factor = 2u32.saturating_pow(attempt.saturating_sub(1));
        tokio::time::sleep(self.retry_base.saturating_mul(factor))
            .outside()
            .await;
    }

    /// Waits as long as a cloud's limits ask: in full against the real clouds, and a hundredth
    /// of it against a test's fake cloud, whose tries come a hundred times as quickly.
    pub(crate) async fn wait_as_asked(&self, wait: Duration) {
        tokio::time::sleep(wait.mul_f64(self.retry_base.as_secs_f64()))
            .outside()
            .await;
    }

    /// Waits before the next of a call's three tries as long as the cloud asked (`asked`, its
    /// `Retry-After`), but never longer than the longest of the tries' own waits - four times
    /// the first - or else the try's own wait (Node's `withCloudRetries`).
    pub(crate) async fn pause_as_asked(&self, attempt: u32, asked: Option<Duration>) {
        match asked.filter(|wait| !wait.is_zero()) {
            Some(wait) => {
                tokio::time::sleep(wait.min(self.retry_base.saturating_mul(4)))
                    .outside()
                    .await
            }
            None => self.pause(attempt).await,
        }
    }

    /// The keys OneUptime signs in to a customer's AWS role with: the Cloud Connect key, else the
    /// server's own.
    pub(crate) async fn aws_server_keys(&self, region: &str) -> Result<AwsKeys, String> {
        let (env, sts) = match &self.aws_identity {
            AwsIdentity::Fixed(keys) => return Ok(keys.clone()),
            AwsIdentity::Server(env, sts) => (env, sts),
        };
        if let Some(key) = cloud_connect_key(env) {
            return Ok(key);
        }
        own_keys(sts, region).await
    }

    /// The keys of the server's own AWS identity, for reading an account as the server itself: its
    /// environment's, and never the Cloud Connect key, which signs in to roles and may do nothing
    /// else. Or why there are none, in words that say what to change.
    pub async fn aws_own_keys(&self, region: &str) -> Result<AwsKeys, String> {
        match &self.aws_identity {
            AwsIdentity::Fixed(keys) => Ok(keys.clone()),
            AwsIdentity::Server(_, sts) => own_keys(sts, region).await,
        }
    }

    /// Forgets `refused`, keys that [`Self::aws_own_keys`] gave and AWS does not take any more.
    /// Whether there can be others.
    pub fn forget_aws_own_keys(&self, refused: &AwsKeys) -> bool {
        match &self.aws_identity {
            AwsIdentity::Fixed(_) => false,
            AwsIdentity::Server(_, sts) => sts.forget_server_credentials(&refused.access_key_id),
        }
    }

    /// What AWS answers `ask`, signed with `keys`, which [`Self::aws_server_keys`] gave. When AWS
    /// does not take the server's own any more - the session of its role was ended, say - it is
    /// asked once more, with new ones.
    pub(crate) async fn ask_aws_as_server<T, F>(
        &self,
        keys: &AwsKeys,
        region: &str,
        ask: impl Fn(AwsKeys) -> F,
    ) -> Result<T, CloudError>
    where
        F: Future<Output = Result<T, CloudError>>,
    {
        let refused = match ask(keys.clone()).await {
            Err(error) if self.forget_refused_keys(keys, &error) => error,
            answer => return answer,
        };
        match self.aws_server_keys(region).await {
            Ok(renewed) => ask(renewed).await,
            Err(_) => Err(refused),
        }
    }

    /// Forgets the server's own `keys` when AWS refused them, with `error`, as ones that it does
    /// not take any more. Whether there can be others.
    fn forget_refused_keys(&self, keys: &AwsKeys, error: &CloudError) -> bool {
        match &self.aws_identity {
            AwsIdentity::Server(env, sts) if cloud_connect_key(env).is_none() => {
                sts.refused(&keys.access_key_id, &aws::error_code(&error.body))
            }
            _ => false,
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

    /// Where each cloud is reached (real hosts or a test's fake cloud).
    pub fn endpoints(&self) -> &Endpoints {
        &self.endpoints
    }

    /// Whether this `Clouds` points at a local test server (shortens write spacing / polling in tests).
    pub fn is_local(&self) -> bool {
        self.retry_base < Duration::from_secs(1)
    }

    /// Sends one signed AWS JSON 1.1 call (e.g. `wafv2` `AWSWAF_20190729.*`).
    #[allow(clippy::too_many_arguments)]
    pub async fn aws_json_1_1(
        &self,
        settings: &ConnectionSettings,
        account_id: &str,
        service: &str,
        region: &str,
        target: &str,
        body: &Value,
        step: &str,
        provider_title: &str,
        safe_to_repeat: bool,
    ) -> Result<(Value, &'static str), CloudError> {
        aws::send_json_1_1(
            self,
            settings,
            account_id,
            service,
            region,
            target,
            body,
            step,
            provider_title,
            safe_to_repeat,
        )
        .await
    }

    /// Sends one signed Azure Resource Manager request with optional `If-Match`.
    #[allow(clippy::too_many_arguments)]
    pub async fn azure_arm_request(
        &self,
        settings: &ConnectionSettings,
        method: reqwest::Method,
        path_and_query: &str,
        body: Option<&Value>,
        if_match: Option<&str>,
        step: &str,
    ) -> Result<Value, CloudError> {
        azure::arm_request(self, settings, method, path_and_query, body, if_match, step).await
    }

    /// Sends one authenticated Google Cloud API request with the `cloud-platform` scope.
    #[allow(clippy::too_many_arguments)]
    pub async fn gcp_request_json(
        &self,
        settings: &ConnectionSettings,
        method: reqwest::Method,
        url: &str,
        body: Option<&Value>,
        step: &str,
        provider_title: &str,
    ) -> Result<Value, CloudError> {
        gcp::request_json(self, settings, method, url, body, step, provider_title).await
    }

    /// Reads the `client_email` of a GCP connection's service account key.
    pub fn gcp_service_account_email(settings: &ConnectionSettings) -> Result<String, CloudError> {
        gcp::service_account_email(settings)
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

#[cfg(test)]
mod tests {
    use super::*;
    use aws_lc_rs::encoding::{AsDer, Pkcs8V1Der};
    use aws_lc_rs::rsa::{KeySize, PrivateDecryptingKey};
    use axum::http::StatusCode;
    use axum::routing::any;
    use axum::Router;
    use base64::Engine as _;
    use ou_notifications::aws_role_checks::AwsRoleCheckVerdict;
    use serde_json::json;
    use tokio::net::TcpListener;
    use uuid::Uuid;

    #[tokio::test]
    async fn clouds_helpers_identity_caching_tokens_and_dispatch_work(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let mut env = EnvSource::new();
        env.set("AWS_REGION", "us-gov-east-1");
        assert_eq!(server_sts_region(&env), "us-gov-west-1");
        assert_eq!(server_sts_region(&EnvSource::new()), "us-east-1");

        assert!(not_made("AWS", "Foo").message.contains("Foo"));
        assert_eq!(needs(Some("t3.small"), "size").ok(), Some("t3.small"));
        assert!(needs(Some(""), "size").is_err());
        assert!(needs(None, "size").is_err());

        // Local STS + AWS JSON 1.1 + Azure + GCP server
        let app = Router::new()
            .route(
                "/aws/sts/{region}/",
                any(|| async {
                    (
                        StatusCode::OK,
                        "<GetCallerIdentityResponse><GetCallerIdentityResult><Account>123456789012</Account><Arn>arn:aws:iam::123456789012:user/oneuptime</Arn><UserId>AIDA123</UserId></GetCallerIdentityResult></GetCallerIdentityResponse>",
                    )
                }),
            )
            .route(
                "/aws/wafv2/{region}/",
                any(|| async { (StatusCode::OK, json!({"WebACLs": []}).to_string()) }),
            )
            .route(
                "/azure-login/{*rest}",
                any(|| async {
                    (
                        StatusCode::OK,
                        json!({"access_token": "az-tok", "expires_in": 3600}).to_string(),
                    )
                }),
            )
            .route(
                "/azure/{*rest}",
                any(|| async { (StatusCode::OK, json!({"id": "arm-1"}).to_string()) }),
            )
            .route(
                "/gcp-token",
                any(|| async {
                    (
                        StatusCode::OK,
                        json!({"access_token": "gcp-tok", "expires_in": 3600}).to_string(),
                    )
                }),
            )
            .route(
                "/gcp/{*rest}",
                any(|| async { (StatusCode::OK, json!({"items": []}).to_string()) }),
            );
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let keys = AwsKeys {
            access_key_id: "AKIAEXAMPLE123456789".to_string(),
            secret_access_key: "secret".to_string(),
            session_token: None,
        };
        let clouds = Clouds::local(&format!("http://{addr}"), keys.clone())?;
        assert!(clouds.is_local());
        assert!(clouds
            .endpoints()
            .aws("ec2", "us-east-1")
            .contains("127.0.0.1"));
        assert!(format!("{clouds:?}").contains("Clouds"));

        // Token caching
        clouds.keep_token("k1".to_string(), "tok-1", 3600);
        assert_eq!(clouds.kept_token("k1").as_deref(), Some("tok-1"));
        clouds.keep_token("short".to_string(), "tok-2", 30);
        assert_eq!(clouds.kept_token("short"), None);

        // Wait helpers (instant under Clouds::local)
        clouds.wait_as_asked(Duration::from_millis(1)).await;
        clouds
            .pause_as_asked(1, Some(Duration::from_millis(1)))
            .await;
        clouds.pause_as_asked(1, None).await;

        // aws_server_keys & aws_server_identity (uncached + cached)
        let resolved_keys = clouds.aws_server_keys("us-east-1").await?;
        assert_eq!(resolved_keys.access_key_id, "AKIAEXAMPLE123456789");
        let id1 = clouds.aws_server_identity().await;
        assert_eq!(
            id1.as_ref().map(|i| i.account.as_str()),
            Some("123456789012")
        );
        let id2 = clouds.aws_server_identity().await;
        assert_eq!(id2, id1);

        // apply / undo dispatch on unknown provider & invalid settings
        let empty = Map::new();
        let settings = ConnectionSettings {
            project_id: Uuid::new_v4(),
            connection_id: Uuid::new_v4(),
            provider: "other".to_string(),
            config: Map::new(),
            secrets: Map::new(),
        };
        let target = Target {
            provider: "other".to_string(),
            target_type: "Instance".to_string(),
            id: "i-1".to_string(),
            location: "us-east-1".to_string(),
            account: "123".to_string(),
            resource_group: None,
            arm_id: None,
            gcp_scope: None,
        };
        let run = Run {
            action_id: "a1",
            kind: "StopInstance",
            target: &target,
            to: None,
            final_snapshot: false,
            progress: &empty,
            applied: &empty,
        };
        assert!(clouds.apply(&settings, "oracle", &run).await.is_err());
        assert!(clouds.undo(&settings, "oracle", &run).await.is_err());
        assert!(Clouds::gcp_service_account_email(&settings).is_err());

        // aws_json_1_1, azure_arm_request, gcp_request_json, gcp_service_account_email
        let mut aws_cfg = Map::new();
        aws_cfg.insert("authMethod".to_string(), json!("aws-access-key"));
        let mut aws_sec = Map::new();
        aws_sec.insert("accessKeyId".to_string(), json!("AKIA1234567890123456"));
        aws_sec.insert("secretAccessKey".to_string(), json!("secret-aws"));
        let aws_settings = ConnectionSettings {
            project_id: Uuid::new_v4(),
            connection_id: Uuid::new_v4(),
            provider: "aws".to_string(),
            config: aws_cfg,
            secrets: aws_sec,
        };
        let (waf_val, _) = clouds
            .aws_json_1_1(
                &aws_settings,
                "123456789012",
                "wafv2",
                "us-east-1",
                "AWSWAF_20190729.ListWebACLs",
                &json!({"Scope": "REGIONAL"}),
                "list web acls",
                "WAFv2",
                true,
            )
            .await
            .map_err(|e| format!("{e:?}"))?;
        assert!(waf_val["WebACLs"].is_array());

        let mut az_cfg = Map::new();
        az_cfg.insert(
            "tenantId".to_string(),
            json!("aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee"),
        );
        az_cfg.insert(
            "clientId".to_string(),
            json!("11111111-1111-1111-1111-111111111111"),
        );
        let mut az_sec = Map::new();
        az_sec.insert("clientSecret".to_string(), json!("az-secret"));
        let az_settings = ConnectionSettings {
            project_id: Uuid::new_v4(),
            connection_id: Uuid::new_v4(),
            provider: "azure".to_string(),
            config: az_cfg,
            secrets: az_sec,
        };
        let arm_val = clouds
            .azure_arm_request(
                &az_settings,
                reqwest::Method::GET,
                "/subscriptions/sub-1?api-version=2022-12-01",
                None,
                Some("*"),
                "get sub",
            )
            .await
            .map_err(|e| format!("{e:?}"))?;
        assert_eq!(arm_val["id"], "arm-1");

        let rsa = PrivateDecryptingKey::generate(KeySize::Rsa2048)?;
        let der = AsDer::<Pkcs8V1Der<'_>>::as_der(&rsa)?;
        let pem = format!(
            "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
            base64::engine::general_purpose::STANDARD.encode(der.as_ref())
        );
        let sa_json = json!({
            "type": "service_account",
            "client_email": "sa@demo.iam.gserviceaccount.com",
            "private_key": pem,
            "token_uri": "https://oauth2.googleapis.com/token"
        })
        .to_string();
        let mut gcp_sec = Map::new();
        gcp_sec.insert("serviceAccountJson".to_string(), json!(sa_json));
        let gcp_settings = ConnectionSettings {
            project_id: Uuid::new_v4(),
            connection_id: Uuid::new_v4(),
            provider: "gcp".to_string(),
            config: Map::new(),
            secrets: gcp_sec,
        };
        assert_eq!(
            Clouds::gcp_service_account_email(&gcp_settings).map_err(|e| format!("{e:?}"))?,
            "sa@demo.iam.gserviceaccount.com"
        );
        let gcp_val = clouds
            .gcp_request_json(
                &gcp_settings,
                reqwest::Method::GET,
                &format!("http://{addr}/gcp/projects/demo/zones"),
                None,
                "list zones",
                "Compute",
            )
            .await
            .map_err(|e| format!("{e:?}"))?;
        assert!(gcp_val["items"].is_array());

        // Clouds::new with EnvSource (no AWS credentials) fails gracefully
        let real_clouds = Clouds::new(Arc::new(EnvSource::new()), None)?;
        assert!(!real_clouds.is_local());
        assert!(format!("{real_clouds:?}").contains("AwsIdentity::Server"));
        let mut env_keys = EnvSource::new();
        env_keys.set("CLOUD_CONNECT_AWS_ACCESS_KEY_ID", "AKIAENV");
        env_keys.set("CLOUD_CONNECT_AWS_SECRET_ACCESS_KEY", "SECRETENV");
        let env_clouds = Clouds::new(Arc::new(env_keys), None)?;
        // Made apart, the clouds of one server go by the same checks of AWS roles.
        let (role, refused) = ("a role", AwsRoleCheckVerdict::TakesAnyExternalId);
        let now_ms = Utc::now().timestamp_millis();
        real_clouds
            .aws_role_checks
            .keep(role, refused, now_ms)
            .await;
        assert_eq!(
            env_clouds.aws_role_checks.verdict(role).await,
            Some(refused)
        );
        let env_resolved = env_clouds.aws_server_keys("us-east-1").await?;
        assert_eq!(env_resolved.access_key_id, "AKIAENV");

        // Cover wait_as_asked, pause_as_asked (Some & None), keep_token (short & valid) / kept_token, endpoints()
        clouds.wait_as_asked(Duration::from_millis(1)).await;
        clouds
            .pause_as_asked(1, Some(Duration::from_millis(1)))
            .await;
        clouds.pause_as_asked(1, None).await;
        clouds.keep_token("short-tok".into(), "val", 30);
        assert!(clouds.kept_token("short-tok").is_none());
        clouds.keep_token("good-tok".into(), "val-2", 600);
        assert_eq!(clouds.kept_token("good-tok").as_deref(), Some("val-2"));
        assert!(!clouds.endpoints().aws("s3", "us-east-1").is_empty());
        assert!(real_clouds.aws_server_keys("us-east-1").await.is_err());
        let _ = json!({});
        Ok(())
    }
}
