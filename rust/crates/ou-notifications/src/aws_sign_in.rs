//! What a request to one of AWS's services is signed with: an access key, the server's own AWS
//! identity, or the IAM role that a project's settings name.
//!
//! The credentials of a role are kept until shortly before they expire. AWS may stop taking them
//! before that, when somebody revokes the role's sessions, or deletes the role and makes it again.
//! They are then forgotten, and the request goes out once more with new ones.

use std::future::Future;

use crate::aws_sts::{AmazonSesRoleAssumeInput, AwsCredentials, AwsSignInError, AwsStsClient};

/// The codes with which AWS says that it does not know the credentials, or that they expired.
const NOT_TAKEN: [&str; 4] = [
    "ExpiredToken",
    "ExpiredTokenException",
    "InvalidClientTokenId",
    "UnrecognizedClientException",
];

/// The codes with which AWS says that they may not do what was asked.
pub(crate) const NOT_PERMITTED: [&str; 4] = [
    "AccessDenied",
    "AccessDeniedException",
    "UnauthorizedOperation",
    "AuthorizationError",
];

/// Whether AWS says with `code` that it does not know the credentials, or that they expired.
pub(crate) fn takes_credentials_no_more(code: &str) -> bool {
    NOT_TAKEN.contains(&code)
}

/// What a request to AWS is signed with.
#[derive(Debug, Clone)]
pub enum AwsSignIn {
    /// An access key that somebody entered.
    AccessKey(AwsCredentials),
    /// The server's own AWS identity.
    Server(AwsStsClient),
    /// An IAM role that a project's settings name.
    ProjectRole {
        sts: AwsStsClient,
        project_id: String,
        /// The settings that name it.
        config_id: String,
        role_arn: String,
        /// Whether it is checked and signed in to anew each time, as for a test.
        checks_afresh: bool,
    },
}

/// What was made of a request to AWS.
pub(crate) struct Asked<T> {
    pub(crate) outcome: T,
    /// The code AWS refused it with, or nothing.
    pub(crate) refused_with: String,
}

impl AwsSignIn {
    /// With the access key `id`, whose secret is `secret`.
    pub fn access_key(id: impl Into<String>, secret: impl Into<String>) -> Self {
        Self::AccessKey(AwsCredentials {
            access_key_id: id.into(),
            secret_access_key: secret.into(),
            session_token: None,
            expires_at: None,
        })
    }

    /// The credentials for a request to `region`.
    async fn credentials(&self, region: &str) -> Result<AwsCredentials, AwsSignInError> {
        match self {
            Self::AccessKey(key) => Ok(key.clone()),
            Self::Server(sts) => {
                // The chain's words say what is missing and where to give it.
                let found = sts.resolve_server_credentials(region).await;
                found.map_err(|problem| AwsSignInError {
                    message: format!(
                        "Amazon SES could not sign in with this server's IAM role. {problem}"
                    ),
                    is_retryable: true,
                })
            }
            Self::ProjectRole {
                sts,
                project_id,
                config_id,
                role_arn,
                checks_afresh,
            } => {
                let role = AmazonSesRoleAssumeInput {
                    project_id,
                    config_id,
                    role_arn,
                    region,
                    checks_afresh: *checks_afresh,
                };
                sts.assume_amazon_ses_role(&role).await
            }
        }
    }

    /// Forgets `refused`, so that the next request gets others. Whether there can be any.
    fn forget(&self, refused: &AwsCredentials) -> bool {
        let access_key_id = &refused.access_key_id;
        match self {
            Self::AccessKey(_) => false,
            Self::Server(sts) => sts.forget_server_credentials(access_key_id),
            Self::ProjectRole {
                sts,
                project_id,
                config_id,
                role_arn,
                ..
            } => {
                sts.forget_amazon_ses_session(project_id, config_id, role_arn, access_key_id);
                true
            }
        }
    }

    /// The outcome of `ask`, which signs a request to `region` with the credentials it is given.
    /// It is asked once more with new ones when AWS does not take those of a role: a session that
    /// was revoked may not do anything, and one of a role that is gone is not known.
    pub(crate) async fn ask<T, E, F>(
        &self,
        region: &str,
        ask: impl Fn(AwsCredentials) -> F,
    ) -> Result<T, E>
    where
        E: From<AwsSignInError>,
        F: Future<Output = Asked<Result<T, E>>>,
    {
        let credentials = self.credentials(region).await?;
        let first = ask(credentials.clone()).await;
        let refused_with = first.refused_with.as_str();
        let is_sign_in_refused =
            takes_credentials_no_more(refused_with) || NOT_PERMITTED.contains(&refused_with);
        if !is_sign_in_refused || !self.forget(&credentials) {
            return first.outcome;
        }
        let renewed = self.credentials(region).await?;
        ask(renewed).await.outcome
    }
}
