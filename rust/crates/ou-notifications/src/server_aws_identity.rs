//! Which AWS identity this server signs in as (Node's `ServerAwsIdentityService`), for the Admin
//! Dashboard's Amazon SES card when the server's own email signs in with its IAM role.
//!
//! The server's own credentials, from the chain its Amazon SES email signs in with
//! ([`AwsDefaultCredentialChain`]), are asked of AWS with `sts:GetCallerIdentity`, which needs no
//! permission at all: the answer is the identity's ARN and account and where the credentials came
//! from - or why there are none, in the chain's words, which name what to change and never a key, a
//! token or what a `credential_process` printed. Credentials AWS no longer takes are dropped, so
//! the next email fetches new ones.

use ou_runtime::job_places::WaitsOutside;
use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use reqwest::{redirect, Client};
use serde::Serialize;

use crate::aws_credentials::{
    read_xml_element, sts_host, AwsChainCredentials, AwsCredentialSource, AwsDefaultCredentialChain,
};
use crate::aws_sign_in::takes_credentials_no_more;
use crate::email::sign_aws_sigv4;
use crate::email_settings::is_aws_region;
use crate::no_answer::WhyNoAnswer;

/// How long AWS may take to say who the server is.
pub const SERVER_AWS_IDENTITY_TIMEOUT: Duration = Duration::from_secs(10);

const FALLBACK_REGION: &str = "us-east-1";

/// Where the server's credentials came from, finer than the chain's source.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ServerAwsIdentityVia {
    /// `AWS_ACCESS_KEY_ID` and `AWS_SECRET_ACCESS_KEY` in the server's environment.
    Environment,
    /// A profile of the AWS shared config files: its keys or its `credential_process`.
    Profile,
    /// IAM roles for service accounts, or another OIDC provider the role trusts.
    WebIdentity,
    /// The EKS Pod Identity agent.
    EksPodIdentity,
    /// Amazon ECS's task role.
    EcsTaskRole,
    /// Another container credentials endpoint.
    Container,
    /// The EC2 instance profile.
    InstanceProfile,
}

/// What the Admin Dashboard's Amazon SES card reads (Node's `ServerAwsIdentityAnswer`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerAwsIdentityAnswer {
    /// Whether AWS took the server's credentials.
    pub is_signed_in: bool,
    /// Who AWS says the server is.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub arn: Option<String>,
    /// Its account.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    /// Where the credentials came from, when the server has a source.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub via: Option<ServerAwsIdentityVia>,
    /// Why it could not sign in: never a key or a token.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
}

/// The Region the email sends from, as the route reads it: trimmed, at most 40 characters.
pub fn read_identity_region(value: Option<&str>) -> Option<String> {
    let trimmed = value?.trim();
    (!trimmed.is_empty()).then(|| trimmed.chars().take(40).collect())
}

/// Asks AWS which identity the server signs in as.
#[derive(Debug, Clone)]
pub struct ServerAwsIdentityCheck {
    /// The chain the server's Amazon SES email signs in with.
    pub chain: Arc<AwsDefaultCredentialChain>,
    /// Where STS is asked instead of `https://sts.<region>.amazonaws.com` (tests).
    pub sts_origin: Option<String>,
    http: Client,
}

impl Default for ServerAwsIdentityCheck {
    fn default() -> Self {
        Self::new(AwsDefaultCredentialChain::shared(), None)
    }
}

impl ServerAwsIdentityCheck {
    /// A check of `chain`'s credentials, asking STS at `sts_origin` when one is given.
    pub fn new(chain: Arc<AwsDefaultCredentialChain>, sts_origin: Option<String>) -> Self {
        let http = ou_http_kit::trusting_process_roots(Client::builder())
            .redirect(redirect::Policy::none())
            .timeout(SERVER_AWS_IDENTITY_TIMEOUT)
            .build()
            .unwrap_or_default();
        Self {
            chain,
            sts_origin,
            http,
        }
    }

    /// The Region STS is asked in: the email's, when it is a Region code; else the server's own
    /// (`AWS_REGION`); else `us-east-1`.
    pub fn region(&self, region: Option<&str>) -> String {
        let named = region.unwrap_or_default().trim().to_lowercase();
        if !named.is_empty() && is_aws_region(&named) {
            return named;
        }
        self.chain
            .region()
            .unwrap_or_else(|| FALLBACK_REGION.to_string())
    }

    /// Where credentials of `source` came from, in the answer's words.
    pub fn via_of(&self, source: Option<AwsCredentialSource>) -> Option<ServerAwsIdentityVia> {
        Some(match source? {
            AwsCredentialSource::Environment => ServerAwsIdentityVia::Environment,
            AwsCredentialSource::Profile => ServerAwsIdentityVia::Profile,
            AwsCredentialSource::WebIdentity => ServerAwsIdentityVia::WebIdentity,
            AwsCredentialSource::InstanceProfile => ServerAwsIdentityVia::InstanceProfile,
            AwsCredentialSource::Container => match self.chain.container_agent() {
                Some("ecs") => ServerAwsIdentityVia::EcsTaskRole,
                Some("eks-pod-identity") => ServerAwsIdentityVia::EksPodIdentity,
                _ => ServerAwsIdentityVia::Container,
            },
        })
    }

    /// Which identity the server signs in as, for the email's Region `region`.
    pub async fn check(&self, region: Option<&str>) -> ServerAwsIdentityAnswer {
        let region = self.region(region);
        let credentials = match self.chain.credentials(Some(&region)).await {
            Ok(credentials) => credentials,
            Err(error) => {
                return ServerAwsIdentityAnswer {
                    is_signed_in: false,
                    arn: None,
                    account: None,
                    via: self.via_of(error.source),
                    problem: Some(error.message),
                }
            }
        };
        let via = self.via_of(Some(credentials.source));
        match self.caller_identity(&credentials, &region).await {
            Ok((arn, account)) => ServerAwsIdentityAnswer {
                is_signed_in: true,
                arn: Some(arn),
                account: Some(account),
                via,
                problem: None,
            },
            Err(failure) => {
                // Credentials AWS does not take any more: the next email fetches new ones.
                if takes_credentials_no_more(&failure.code) {
                    self.chain.forget(&credentials.access_key_id);
                }
                ServerAwsIdentityAnswer {
                    is_signed_in: false,
                    arn: None,
                    account: None,
                    via,
                    problem: Some(format!(
                        "AWS did not say which identity this server signs in as. {}",
                        failure.message
                    )),
                }
            }
        }
    }

    /// `sts:GetCallerIdentity`, signed with `credentials`: the identity's ARN and account.
    async fn caller_identity(
        &self,
        credentials: &AwsChainCredentials,
        region: &str,
    ) -> Result<(String, String), CallerIdentityFailure> {
        let url = match self.sts_origin.as_deref() {
            Some(origin) => format!("{}/", origin.trim_end_matches('/')),
            None => format!("https://{}/", sts_host(region)),
        };
        let body = "Action=GetCallerIdentity&Version=2011-06-15";
        let secrets: Vec<&str> = std::iter::once(credentials.secret_access_key.as_str())
            .chain(credentials.session_token.as_deref())
            .collect();
        let failure = |code: String, message: String| CallerIdentityFailure {
            code,
            message: scrub(&message, &secrets),
        };
        let headers = sign_aws_sigv4(
            "POST",
            &url,
            region,
            "sts",
            credentials.access_key_id.trim(),
            &credentials.secret_access_key,
            credentials.session_token.as_deref(),
            body.as_bytes(),
            Utc::now(),
        )
        .map_err(|error| {
            failure(
                String::new(),
                format!("The AWS request could not be signed: {error}"),
            )
        })?;
        let response = self
            .http
            .post(&url)
            .headers(headers)
            .header(
                reqwest::header::CONTENT_TYPE,
                "application/x-www-form-urlencoded; charset=utf-8",
            )
            .header(reqwest::header::ACCEPT, "application/xml")
            .body(body)
            .send()
            .outside()
            .await
            .map_err(|error| {
                let host = error.url().and_then(url::Url::host_str).unwrap_or("AWS");
                let why = WhyNoAnswer::of(&error);
                failure(
                    String::new(),
                    format!("AWS sign-in check did not complete: {host} did not answer: {why}."),
                )
            })?;
        let status = response.status().as_u16();
        let text = response.text().await.unwrap_or_default();
        if !(200..300).contains(&status) {
            let code = read_xml_element(&text, "Code").unwrap_or_default();
            let message = read_xml_element(&text, "Message").unwrap_or_default();
            let detail = match (code.is_empty(), message.is_empty()) {
                (true, false) => message,
                (false, false) => format!("{code}: {message}"),
                (false, true) => code.clone(),
                (true, true) => plain_sts_body(&text),
            };
            let problem = if detail.is_empty() {
                format!("AWS sign-in check failed with HTTP {status}.")
            } else {
                format!("AWS sign-in check failed with HTTP {status}: {detail}")
            };
            return Err(failure(code, problem));
        }
        let account = read_xml_element(&text, "Account").unwrap_or_default();
        if account.is_empty() {
            return Err(failure(
                String::new(),
                "AWS did not say which account the credential belongs to.".to_string(),
            ));
        }
        Ok((read_xml_element(&text, "Arn").unwrap_or_default(), account))
    }
}

/// Why `sts:GetCallerIdentity` did not answer who the server is.
#[derive(Debug, Clone, PartialEq, Eq)]
struct CallerIdentityFailure {
    /// AWS's error code, when it named one.
    code: String,
    /// What happened, the request's secrets taken out.
    message: String,
}

/// `text` with every secret of at least four characters replaced.
fn scrub(text: &str, secrets: &[&str]) -> String {
    secrets
        .iter()
        .filter(|secret| secret.chars().count() >= 4)
        .fold(text.to_string(), |text, secret| {
            text.replace(secret, "[redacted]")
        })
}

/// Extracts stated plain-text refusal words from an STS error body, omitting raw XML/HTML
/// markup and raw JSON blobs, collapsing whitespace, and capping length at 500 characters.
fn plain_sts_body(text: &str) -> String {
    let trimmed = text.trim();
    if trimmed.is_empty() || trimmed.starts_with(['<', '{', '[']) {
        return String::new();
    }
    trimmed
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(500)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::aws_credentials::{AwsChainOptions, AwsCredentialSource, AwsEnvironment};
    use axum::http::StatusCode;
    use axum::routing::any;
    use axum::Router;
    use std::collections::BTreeMap;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use tokio::net::TcpListener;

    #[test]
    fn the_region_is_read_as_node_reads_it() {
        assert_eq!(
            read_identity_region(Some("  eu-west-1 ")),
            Some("eu-west-1".to_string())
        );
        assert_eq!(read_identity_region(Some("   ")), None);
        assert_eq!(read_identity_region(None), None);
        assert_eq!(
            read_identity_region(Some(&"x".repeat(50))).map(|region| region.len()),
            Some(40)
        );
    }

    #[test]
    fn an_answer_carries_only_what_it_has() -> Result<(), serde_json::Error> {
        let answer = ServerAwsIdentityAnswer {
            is_signed_in: false,
            arn: None,
            account: None,
            via: Some(ServerAwsIdentityVia::EksPodIdentity),
            problem: Some("No role.".to_string()),
        };
        assert_eq!(
            serde_json::to_value(&answer)?,
            serde_json::json!({ "isSignedIn": false, "via": "eks-pod-identity", "problem": "No role." })
        );
        assert_eq!(
            scrub("a SECRET and TOKEN and abc", &["SECRET", "TOKEN", "abc"]),
            "a [redacted] and [redacted] and abc"
        );
        Ok(())
    }

    #[tokio::test]
    async fn server_aws_identity_via_mapping_and_sts_error_variants(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // Test every `via` mapping branch
        for (env_pairs, src, expected_via) in [
            (
                vec![],
                AwsCredentialSource::Profile,
                ServerAwsIdentityVia::Profile,
            ),
            (
                vec![],
                AwsCredentialSource::WebIdentity,
                ServerAwsIdentityVia::WebIdentity,
            ),
            (
                vec![],
                AwsCredentialSource::InstanceProfile,
                ServerAwsIdentityVia::InstanceProfile,
            ),
            (
                vec![(
                    "AWS_CONTAINER_CREDENTIALS_RELATIVE_URI",
                    "/v2/credentials/1",
                )],
                AwsCredentialSource::Container,
                ServerAwsIdentityVia::EcsTaskRole,
            ),
            (
                vec![
                    (
                        "AWS_CONTAINER_CREDENTIALS_FULL_URI",
                        "http://169.254.170.23/v1/credentials",
                    ),
                    (
                        "AWS_CONTAINER_AUTHORIZATION_TOKEN_FILE",
                        "/var/run/secrets/eks.amazonaws.com/token",
                    ),
                ],
                AwsCredentialSource::Container,
                ServerAwsIdentityVia::EksPodIdentity,
            ),
            (
                vec![(
                    "AWS_CONTAINER_CREDENTIALS_FULL_URI",
                    "http://127.0.0.1:8080/creds",
                )],
                AwsCredentialSource::Container,
                ServerAwsIdentityVia::Container,
            ),
        ] {
            let env = AwsEnvironment::Given(
                env_pairs
                    .into_iter()
                    .map(|(k, v)| (k.to_owned(), v.to_owned()))
                    .collect::<BTreeMap<_, _>>(),
            );
            let chain = Arc::new(AwsDefaultCredentialChain::new(AwsChainOptions {
                env,
                ..AwsChainOptions::default()
            }));
            let check = ServerAwsIdentityCheck::new(chain, None);
            assert_eq!(check.via_of(Some(src)), Some(expected_via));
        }

        // Mock STS returning error variants (message only, code only, plain text, missing Account)
        let mode = Arc::new(AtomicUsize::new(0));
        let app = Router::new().fallback(any({
            let mode = Arc::clone(&mode);
            move || {
                let mode = Arc::clone(&mode);
                async move {
                    match mode.load(Ordering::SeqCst) {
                        0 => (
                            StatusCode::FORBIDDEN,
                            "<ErrorResponse><Error><Message>Only message</Message></Error></ErrorResponse>",
                        ),
                        1 => (
                            StatusCode::FORBIDDEN,
                            "<ErrorResponse><Error><Code>InvalidClientTokenId</Code></Error></ErrorResponse>",
                        ),
                        2 => (StatusCode::BAD_GATEWAY, "raw gateway error text"),
                        3 => (
                            StatusCode::OK,
                            "<GetCallerIdentityResponse><GetCallerIdentityResult><Arn>arn:aws:iam::123456789012:root</Arn></GetCallerIdentityResult></GetCallerIdentityResponse>",
                        ),
                        4 => (
                            StatusCode::BAD_GATEWAY,
                            "<!DOCTYPE html><html><body>502 Bad Gateway</body></html>",
                        ),
                        _ => (StatusCode::INTERNAL_SERVER_ERROR, r#"{"error":500}"#),
                    }
                }
            }
        }));
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}", listener.local_addr()?);
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let env = AwsEnvironment::Given(BTreeMap::from([
            ("AWS_ACCESS_KEY_ID".to_owned(), "AKIA1234567890".to_owned()),
            (
                "AWS_SECRET_ACCESS_KEY".to_owned(),
                "SUPERSECRETKEY1234".to_owned(),
            ),
        ]));
        let chain = Arc::new(AwsDefaultCredentialChain::new(AwsChainOptions {
            env: env.clone(),
            sources: vec![AwsCredentialSource::Environment],
            ..AwsChainOptions::default()
        }));
        let check = ServerAwsIdentityCheck::new(chain, Some(base));

        for (m, expected_substr) in [
            (0, "Only message"),
            (1, "InvalidClientTokenId"),
            (2, "raw gateway error text"),
            (3, "which account"),
        ] {
            mode.store(m, Ordering::SeqCst);
            let ans = check.check(Some("us-east-1")).await;
            assert!(!ans.is_signed_in);
            assert!(
                ans.problem
                    .as_deref()
                    .unwrap_or_default()
                    .contains(expected_substr),
                "mode {m}: {:?}",
                ans.problem
            );
        }

        // Raw HTML and unstructured JSON never leak into the user-facing problem text.
        for (m, expected_suffix) in [
            (4, "AWS sign-in check failed with HTTP 502."),
            (5, "AWS sign-in check failed with HTTP 500."),
        ] {
            mode.store(m, Ordering::SeqCst);
            let ans = check.check(Some("us-east-1")).await;
            assert!(!ans.is_signed_in);
            let problem = ans.problem.as_deref().unwrap_or_default();
            assert!(problem.ends_with(expected_suffix), "mode {m}: {problem:?}");
            assert!(!problem.contains("<html>"), "mode {m}: {problem:?}");
            assert!(!problem.contains(r#"{"error""#), "mode {m}: {problem:?}");
        }

        // Connection failure against closed port
        let dead_chain = Arc::new(AwsDefaultCredentialChain::new(AwsChainOptions {
            env,
            sources: vec![AwsCredentialSource::Environment],
            ..AwsChainOptions::default()
        }));
        let dead_check =
            ServerAwsIdentityCheck::new(dead_chain, Some("http://127.0.0.1:1".to_owned()));
        let dead_ans = dead_check.check(Some("us-east-1")).await;
        assert!(!dead_ans.is_signed_in);
        assert!(dead_ans
            .problem
            .as_deref()
            .unwrap_or_default()
            .contains("did not complete"));

        srv.abort();
        Ok(())
    }
}
