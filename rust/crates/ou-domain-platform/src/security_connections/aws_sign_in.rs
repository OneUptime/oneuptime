//! How a connection to AWS signs in (`ou_security_connectors::aws_sign_in`): to an IAM role with an
//! access key of its own, or as this server, with a role or without one.
//!
//! The server's AWS identity is one for all of its projects, so:
//!
//! - it is used only where whoever runs the server lets connections use it, and never on OneUptime
//!   Cloud ([`server_identity_refusal`]). That is asked at every sign-in, not only when a
//!   connection is saved: turning the setting off ends what was saved before it;
//! - a role is signed in to with the external id OneUptime made for the project that asks, never
//!   one that a project chooses, and only once it was seen to refuse any other ([`sign_in_to_role`]):
//!   knowing the ARN of another project's role opens nothing;
//! - what AWS answers names the server's own role and account. That is for the server's log, and the
//!   project is told what to change.
//!
//! STS is asked in the home Region of the partition a connection reads: no part of its address is
//! for a project to choose.

use async_trait::async_trait;
use ou_cache::CacheBackend;
use ou_config::EnvSource;
use ou_domain_core::cloud_savings::aws::{
    self, error_code, error_message, external_id_for_project, forget_role_session, sign_in_to_role,
    AssumeRoleOptions, RoleSignIn, RoleSignInFailure,
};
use ou_domain_core::cloud_savings::cloud::{CloudError, FailureKind};
use ou_domain_core::cloud_savings::clouds::Clouds;
use ou_http_kit::aws_home_region;
use ou_security_connectors::aws_sign_in::{
    fix_the_key, is_of_the_clock, sts_unreached, AwsKeys, AwsSignIn, AwsSignInFailure,
    AwsSignInRequest, AwsSignInStep, AwsSignedIn, FIX_THE_CLOCK,
};
use ou_security_connectors::redaction::{bounded, redact_text};
use ou_workers::ExecutorDeps;
use serde::Serialize;
use std::fmt;
use std::sync::{Arc, OnceLock};
use uuid::Uuid;

/// The setting by which whoever runs a server lets its connections sign in as the server.
pub const ALLOW_SERVER_IDENTITY: &str = "SECURITY_EVENT_CONNECTIONS_ALLOW_SERVER_AWS_IDENTITY";

/// The longest part of AWS's own words that a check quotes.
const LONGEST_QUOTE: usize = 400;

fn at_identity(message: impl Into<String>, remediation: impl Into<String>) -> AwsSignInFailure {
    AwsSignInFailure {
        step: AwsSignInStep::Identity,
        message: message.into(),
        remediation: remediation.into(),
    }
}

fn at_role(message: impl Into<String>, remediation: impl Into<String>) -> AwsSignInFailure {
    AwsSignInFailure {
        step: AwsSignInStep::Role,
        ..at_identity(message, remediation)
    }
}

/// Why connections do not sign in as this server, and what to do instead; `None` where whoever runs
/// it lets them. OneUptime Cloud (`is_cloud`) never does, whatever the setting says: its projects
/// are strangers to one another.
pub fn server_identity_refusal(env: &EnvSource, is_cloud: bool) -> Option<AwsSignInFailure> {
    let instead = if is_cloud {
        "Sign in with an access key, which can sign in to an IAM role.".to_owned()
    } else if env.is_switch_on(ALLOW_SERVER_IDENTITY) {
        return None;
    } else {
        format!("Sign in with an access key, or ask whoever runs this OneUptime to set {ALLOW_SERVER_IDENTITY}=true and restart it.")
    };
    Some(at_identity(
        "This OneUptime does not let connections sign in as its own AWS identity.",
        instead,
    ))
}

/// What a form is told to set up an IAM role that a project's connections to AWS sign in to.
/// Nothing of it is a secret: a role's trust policy names all of it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AwsRoleSetup {
    /// Whether connections may sign in as this server.
    pub is_server_identity_allowed: bool,
    /// The external id the role trusts OneUptime with.
    pub external_id: String,
    /// The principal it trusts where this server signs in to it: the server's whole AWS account.
    /// None when connections may not sign in as this server, or it has no AWS identity.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trusted_principal_arn: Option<String>,
}

/// The server's way in to AWS, for the connections of its projects.
#[derive(Clone)]
pub struct AwsSignIns {
    env: Arc<EnvSource>,
    is_cloud: bool,
    cache: Arc<dyn CacheBackend>,
    /// Made when a connection first signs in: most servers have none that does.
    clouds: Arc<OnceLock<Clouds>>,
}

/// Without the environment and the sessions, which hold keys.
impl fmt::Debug for AwsSignIns {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AwsSignIns")
            .field("is_cloud", &self.is_cloud)
            .finish_non_exhaustive()
    }
}

impl AwsSignIns {
    /// Over the server's stores.
    pub fn new(deps: &ExecutorDeps) -> Self {
        Self {
            env: Arc::clone(&deps.env),
            is_cloud: deps.billing_enabled || deps.env.is_switch_on("BILLING_ENABLED"),
            cache: Arc::clone(&deps.cache),
            clouds: Arc::default(),
        }
    }

    /// The same, asking AWS through `clouds`: a test's fake one.
    #[cfg(any(test, feature = "testkit"))]
    #[must_use]
    pub fn with_clouds(mut self, clouds: Clouds) -> Self {
        self.clouds = Arc::new(OnceLock::from(clouds));
        self
    }

    fn clouds(&self) -> Result<&Clouds, String> {
        if let Some(clouds) = self.clouds.get() {
            return Ok(clouds);
        }
        let made = Clouds::new(Arc::clone(&self.env), Some(Arc::clone(&self.cache)))?;
        Ok(self.clouds.get_or_init(|| made))
    }

    fn server_identity_refusal(&self) -> Option<AwsSignInFailure> {
        server_identity_refusal(&self.env, self.is_cloud)
    }

    /// What signs in the connection `connection_id` of the project, or settings that are not saved.
    /// A test signs in anew, so that it says what AWS answers now; what it found of a saved
    /// connection's role is what the polls after it go by.
    pub fn of(
        &self,
        project_id: Uuid,
        connection_id: Option<Uuid>,
        is_test: bool,
    ) -> Arc<dyn AwsSignIn> {
        Arc::new(ConnectionSignIn {
            server: self.clone(),
            project_id: project_id.to_string(),
            connection_id: connection_id.unwrap_or_default().to_string(),
            options: AssumeRoleOptions {
                no_cache: is_test,
                keeps_verdict: connection_id.is_some(),
            },
        })
    }

    /// What the project's form shows of a role to set up.
    pub async fn role_setup(&self, project_id: Uuid) -> AwsRoleSetup {
        let is_allowed = self.server_identity_refusal().is_none();
        let identity = match self.clouds() {
            Ok(clouds) if is_allowed => clouds.aws_server_identity().await,
            _ => None,
        };
        AwsRoleSetup {
            is_server_identity_allowed: is_allowed,
            external_id: external_id_for_project(&project_id.to_string()),
            trusted_principal_arn: identity.map(|identity| identity.trusted_principal_arn()),
        }
    }
}

/// One connection's sign-in.
#[derive(Debug)]
struct ConnectionSignIn {
    server: AwsSignIns,
    project_id: String,
    connection_id: String,
    options: AssumeRoleOptions,
}

/// The connection's own key, as the server's clouds take one.
fn own_key(request: &AwsSignInRequest<'_>) -> Option<aws::AwsKeys> {
    request.own_key.map(|key| aws::AwsKeys {
        access_key_id: key.access_key_id.clone(),
        secret_access_key: key.secret_access_key.clone(),
        session_token: Some(key.session_token.clone()).filter(|token| !token.is_empty()),
    })
}

fn signed_in(keys: aws::AwsKeys, is_kept: bool) -> AwsSignedIn {
    AwsSignedIn {
        keys: AwsKeys {
            access_key_id: keys.access_key_id,
            secret_access_key: keys.secret_access_key,
            session_token: keys.session_token.unwrap_or_default(),
        },
        is_kept,
    }
}

#[async_trait]
impl AwsSignIn for ConnectionSignIn {
    async fn sign_in(
        &self,
        request: &AwsSignInRequest<'_>,
    ) -> Result<AwsSignedIn, AwsSignInFailure> {
        let own_key = own_key(request);
        if own_key.is_none() {
            if let Some(refusal) = self.server.server_identity_refusal() {
                return Err(refusal);
            }
        }
        let clouds = self.server.clouds().map_err(|why| {
            tracing::error!(
                "Security event connections: AWS cannot be asked from this server. {why}"
            );
            at_identity(
                "This server could not ask AWS.",
                "Ask whoever runs this OneUptime to look at the server's log, which says why.",
            )
        })?;
        let region = aws_home_region(request.region);
        let Some(role_arn) = request.role_arn else {
            return match own_key {
                // Without a role, its requests are signed with the key itself.
                Some(key) => Ok(signed_in(key, false)),
                None => match clouds.aws_own_keys(region).await {
                    Ok(keys) => Ok(signed_in(keys, true)),
                    Err(why) => Err(self.without_server_credentials(&why)),
                },
            };
        };
        let role = RoleSignIn {
            project_id: &self.project_id,
            connection_id: &self.connection_id,
            role_arn,
            region,
            own_key: own_key.as_ref(),
        };
        match sign_in_to_role(clouds, &role, self.options).await {
            Ok(session) => {
                let is_kept = session.issued.is_none();
                Ok(signed_in(session.keys, is_kept))
            }
            Err(failure) => Err(self.said(failure, &role)),
        }
    }

    fn forget(&self, request: &AwsSignInRequest<'_>, refused: &AwsKeys) -> bool {
        let Ok(clouds) = self.server.clouds() else {
            return false;
        };
        let refused = aws::AwsKeys {
            access_key_id: refused.access_key_id.clone(),
            secret_access_key: String::new(),
            session_token: None,
        };
        let own_key = own_key(request);
        let Some(role_arn) = request.role_arn else {
            return own_key.is_none() && clouds.forget_aws_own_keys(&refused);
        };
        let role = RoleSignIn {
            project_id: &self.project_id,
            connection_id: &self.connection_id,
            role_arn,
            region: aws_home_region(request.region),
            own_key: own_key.as_ref(),
        };
        forget_role_session(clouds, &role, &refused);
        true
    }
}

impl ConnectionSignIn {
    fn without_server_credentials(&self, why: &str) -> AwsSignInFailure {
        tracing::warn!(
            project_id = %self.project_id,
            connection_id = %self.connection_id,
            "Security event connections: this server has no AWS credentials to sign in to AWS with. {why}"
        );
        at_identity(
            "This server has no AWS credentials of its own that work.",
            "Ask whoever runs this OneUptime to give the server an AWS identity, such as an IAM role for its pod or its instance: the server's log says what was tried.",
        )
    }

    /// Why the role was not signed in to, for the project.
    fn said(&self, failure: RoleSignInFailure, role: &RoleSignIn<'_>) -> AwsSignInFailure {
        let external_id = external_id_for_project(&self.project_id);
        match failure {
            RoleSignInFailure::NoServerIdentity(why) => self.without_server_credentials(&why),
            RoleSignInFailure::TakesAnyExternalId => at_role(
                "The role lets OneUptime sign in without your project's external ID, so any project on this server that knows its ARN could read your AWS account through OneUptime. OneUptime does not use it.",
                format!("Add \"Condition\": {{\"StringEquals\": {{\"sts:ExternalId\": \"{external_id}\"}}}} to the statement of the role's trust policy that trusts OneUptime, and test again."),
            ),
            RoleSignInFailure::NoSession => at_role(
                "AWS let OneUptime in to the role and gave it no credentials.",
                "Test again in a minute; polling tries again on its own.",
            ),
            RoleSignInFailure::Check(error) | RoleSignInFailure::SignIn(error) => {
                if role.own_key.is_none() {
                    tracing::warn!(
                        project_id = %self.project_id,
                        connection_id = %self.connection_id,
                        role_arn = %role.role_arn,
                        "Security event connections: this server was not let in to an AWS role. {}",
                        error.message
                    );
                }
                refused(&error, role, &external_id)
            }
        }
    }
}

/// What AWS's refusal of a sign-in to `role` means. Its own words are quoted to the project whose
/// own key was refused, and to no other: they name who asked.
fn refused(error: &CloudError, role: &RoleSignIn<'_>, external_id: &str) -> AwsSignInFailure {
    let words = error_message(&error.body);
    let is_own = role.own_key.is_some();
    let quoted = match words.trim() {
        said if is_own && !said.is_empty() => {
            format!(": {}", bounded(&redact_text(said), LONGEST_QUOTE))
        }
        _ => ".".to_owned(),
    };
    match error.kind {
        FailureKind::RateLimited => at_identity(
            "AWS asked OneUptime to slow down while it signed in.",
            "Wait a minute and test again; polling tries again on its own.",
        ),
        FailureKind::Unavailable => at_identity(
            "AWS did not answer while OneUptime signed in to the role.",
            sts_unreached(role.region),
        ),
        _ if is_of_the_clock(&words) => {
            at_identity("AWS did not take the time of OneUptime's request.", FIX_THE_CLOCK)
        }
        FailureKind::Authentication if is_own => at_identity(
            format!("AWS did not accept the access key{quoted}"),
            fix_the_key(&error_code(&error.body)),
        ),
        FailureKind::Authentication => at_identity(
            "AWS did not accept this server's own AWS credentials.",
            "Ask whoever runs this OneUptime to check the AWS identity of the server: its log has what AWS answered.",
        ),
        _ if is_own => at_role(
            format!("AWS did not let the access key sign in to the role{quoted}"),
            format!("Check that the role exists and that its trust policy trusts the AWS account of the access key. If the policy asks for an external ID, it has to be {external_id}. The access key's own user also has to be allowed sts:AssumeRole on the role."),
        ),
        _ => at_role(
            "AWS did not let OneUptime sign in to the role.",
            format!("Check that the role exists and that its trust policy trusts this OneUptime with your project's external ID, {external_id}: the connection's form shows the policy to copy. The AWS identity this server runs as also has to be allowed sts:AssumeRole on the role."),
        ),
    }
}
