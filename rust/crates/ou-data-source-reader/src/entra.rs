//! Access tokens of Microsoft Entra ID, for a data source that an app, a person or a machine signs
//! in to.

use crate::http::{
    as_sentence, classify_answer, message_of, redact_answer, with_attempts, DataSourceHttpRetry,
    EngineError, MAX_PROVIDER_MESSAGE_LENGTH, MAY_PASS,
};
use chrono::Utc;
use http::Method;
use ou_config::{js, EnvSource};
use ou_http_kit::encode_uri_component;
use ou_security_connectors::transport::{ConnectorTransport, HttpBody, HttpRequest, HttpResponse};
use serde_json::Value;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

mod machine;
pub use machine::{hosts_of_the_machine, AS_THE_MACHINE};

/// Azure's own cloud. The clouds of the United States' government and of China have others.
pub(crate) const PUBLIC_AUTHORITY: &str = "login.microsoftonline.com";

const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
const LONGEST_TOKEN: usize = 20_000;
/// How long a token is good whose answer does not say it, in seconds.
const USUAL_LIFETIME: i64 = 3600;
const WORKLOAD_ASSERTION: &str = "urn:ietf:params:oauth:client-assertion-type:jwt-bearer";
/// Whoever belongs to a directory, where the connection does not say to which.
const ANY_DIRECTORY: &str = "organizations";

/// An access token, and when it ends.
#[derive(Clone)]
pub struct EntraToken {
    pub value: String,
    pub expires_at_ms: i64,
}

impl fmt::Debug for EntraToken {
    /// Without the token itself.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EntraToken")
            .field("expires_at_ms", &self.expires_at_ms)
            .finish_non_exhaustive()
    }
}

/// What a token is asked for with.
#[derive(Clone, PartialEq, Eq)]
pub struct EntraCredential {
    tenant: String,
    client_id: String,
    grant: Grant,
}

impl fmt::Debug for EntraCredential {
    /// Without what it signs in with.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EntraCredential")
            .field("tenant", &self.tenant)
            .field("client_id", &self.client_id)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, PartialEq, Eq)]
enum Grant {
    /// The app itself, with its secret.
    App { secret: String },
    /// The app itself, by what its cluster says of the workload it is.
    Workload { assertion: String },
    /// A person, through the app.
    Person { user: String, password: String },
}

/// What asks for tokens.
#[derive(Clone)]
pub struct EntraClient {
    transport: Arc<dyn ConnectorTransport>,
    /// The environment of the machine that may be signed in as.
    machine: Option<EnvSource>,
}

impl fmt::Debug for EntraClient {
    /// Without the environment, which holds secrets.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EntraClient").finish_non_exhaustive()
    }
}

impl EntraClient {
    /// Asks for the tokens of what a connection string holds, through `transport`.
    pub fn new(transport: Arc<dyn ConnectorTransport>) -> Self {
        Self {
            transport,
            machine: None,
        }
    }

    /// Asks for those of this machine too, by its environment `env`: for a program that reads its
    /// owner's data sources, and no string of somebody else's.
    pub fn as_this_machine(self, env: EnvSource) -> Self {
        Self {
            machine: Some(env),
            ..self
        }
    }

    /// Asks `authority` for a token of `credential` for `scope`.
    ///
    /// # Errors
    ///
    /// Why there is none, without the credential.
    pub async fn token(
        &self,
        credential: &EntraCredential,
        authority: &str,
        scope: &str,
    ) -> Result<EntraToken, EngineError> {
        let mut retry = DataSourceHttpRetry::new(
            self.transport.clone(),
            classify_answer,
            "Microsoft Entra ID",
        );
        credential.token_through(&mut retry, authority, scope).await
    }
}

impl EntraCredential {
    /// The app `client_id` of a directory, with its secret.
    pub fn app(tenant: &str, client_id: &str, secret: &str) -> Self {
        Self {
            tenant: tenant.to_string(),
            client_id: client_id.to_string(),
            grant: Grant::App {
                secret: secret.to_string(),
            },
        }
    }

    /// A person, who signs in through the app `client_id`.
    pub fn person(tenant: Option<&str>, client_id: &str, user: &str, password: &str) -> Self {
        Self {
            tenant: tenant.unwrap_or(ANY_DIRECTORY).to_string(),
            client_id: client_id.to_string(),
            grant: Grant::Person {
                user: user.to_string(),
                password: password.to_string(),
            },
        }
    }

    fn workload(tenant: &str, client_id: &str, assertion: &str) -> Self {
        Self {
            tenant: tenant.to_string(),
            client_id: client_id.to_string(),
            grant: Grant::Workload {
                assertion: assertion.to_string(),
            },
        }
    }

    /// [`EntraClient::token`], through what else is asked of the data source.
    pub(crate) async fn token_through(
        &self,
        retry: &mut DataSourceHttpRetry,
        authority: &str,
        scope: &str,
    ) -> Result<EntraToken, EngineError> {
        let url = format!(
            "https://{authority}/{}/oauth2/v2.0/token",
            encode_uri_component(&self.tenant)
        );
        let (who, secret, of_grant) = match &self.grant {
            Grant::App { secret } => (
                "the app",
                secret,
                vec![
                    ("grant_type", "client_credentials"),
                    ("client_secret", secret),
                ],
            ),
            Grant::Workload { assertion } => (
                "the app",
                assertion,
                vec![
                    ("grant_type", "client_credentials"),
                    ("client_assertion_type", WORKLOAD_ASSERTION),
                    ("client_assertion", assertion),
                ],
            ),
            Grant::Person { user, password } => (
                "the user",
                password,
                vec![
                    ("grant_type", "password"),
                    ("username", user),
                    ("password", password),
                ],
            ),
        };
        let mut fields = vec![("client_id", self.client_id.as_str()), ("scope", scope)];
        fields.extend(of_grant);
        let mut request = HttpRequest::new(Method::POST, url, REQUEST_TIMEOUT)
            .header("Accept", "application/json");
        request.body = Some(HttpBody::Form(
            fields
                .into_iter()
                .map(|(name, value)| (name.to_string(), value.to_string()))
                .collect(),
        ));

        let exchange = retry
            .exchange(true, false, |_| std::future::ready(Ok(request.clone())))
            .await?;
        read_token(&exchange.response).ok_or_else(|| {
            let status = exchange.response.status;
            let said = Some(message_of(&exchange.response))
                .filter(|said| !said.is_empty())
                .unwrap_or_else(|| "no token was given".to_string());
            let said = redact_answer(&said, std::slice::from_ref(secret));
            let said = as_sentence(&js::substring(&said, MAX_PROVIDER_MESSAGE_LENGTH));
            let what = if MAY_PASS.contains(&status) {
                format!("could not sign {who} in")
            } else {
                format!("refused {who}")
            };
            EngineError::plain(with_attempts(
                &format!("Microsoft Entra ID {what} ({status}): {said}"),
                exchange.attempts,
            ))
        })
    }
}

/// The token of an answer that gives one.
fn read_token(response: &HttpResponse) -> Option<EntraToken> {
    let answer: Value = serde_json::from_str(&response.body_text).ok()?;
    let value = js::trim(answer.get("access_token")?.as_str()?);
    if response.status >= 400 || value.is_empty() {
        return None;
    }
    let seconds = answer.get("expires_in").and_then(|seconds| {
        seconds
            .as_i64()
            .or_else(|| seconds.as_str()?.parse::<i64>().ok())
    });
    Some(EntraToken {
        value: js::substring(value, LONGEST_TOKEN),
        expires_at_ms: Utc::now().timestamp_millis()
            + 1000
                * seconds
                    .filter(|seconds| *seconds > 0)
                    .unwrap_or(USUAL_LIFETIME),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_security_connectors::testing::{answer, field_of, FakeApi};
    use serde_json::json;

    /// The fields of the form that a request carries, without their order.
    fn form(request: &HttpRequest) -> Vec<(String, String)> {
        let mut fields = match &request.body {
            Some(HttpBody::Form(fields)) => fields.clone(),
            _ => Vec::new(),
        };
        fields.sort();
        fields
    }

    #[tokio::test]
    async fn a_token_is_asked_for_with_what_there_is() -> Result<(), String> {
        for (credential, directory, expected) in [
            (
                EntraCredential::app("contoso.example", "app", "s3cret"),
                "contoso.example",
                vec![
                    ("client_id", "app"),
                    ("client_secret", "s3cret"),
                    ("grant_type", "client_credentials"),
                    ("scope", "https://database.example/.default"),
                ],
            ),
            (
                EntraCredential::person(None, "app", "ann@example.com", "p&ss"),
                "organizations",
                vec![
                    ("client_id", "app"),
                    ("grant_type", "password"),
                    ("password", "p&ss"),
                    ("scope", "https://database.example/.default"),
                    ("username", "ann@example.com"),
                ],
            ),
            (
                EntraCredential::workload("a/b", "app", "signed"),
                "a%2Fb",
                vec![
                    ("client_assertion", "signed"),
                    ("client_assertion_type", WORKLOAD_ASSERTION),
                    ("client_id", "app"),
                    ("grant_type", "client_credentials"),
                    ("scope", "https://database.example/.default"),
                ],
            ),
        ] {
            let api = FakeApi::new(|_, _| {
                Ok(answer(
                    200,
                    &json!({"access_token": " abc ", "expires_in": "60"}),
                ))
            });
            let before = Utc::now().timestamp_millis();
            let token = EntraClient::new(api.clone())
                .token(
                    &credential,
                    "login.example.com",
                    "https://database.example/.default",
                )
                .await
                .map_err(EngineError::into_message)?;
            assert_eq!(token.value, "abc");
            let lasts = token.expires_at_ms - before;
            assert!((60_000..120_000).contains(&lasts), "{lasts}");
            let requests = api.requests();
            assert_eq!(requests.len(), 1);
            assert_eq!(
                requests[0].url,
                format!("https://login.example.com/{directory}/oauth2/v2.0/token")
            );
            let expected: Vec<(String, String)> = expected
                .into_iter()
                .map(|(name, value)| (name.to_string(), value.to_string()))
                .collect();
            assert_eq!(form(&requests[0]), expected);
        }
        Ok(())
    }

    #[tokio::test]
    async fn no_token_is_told_without_the_secret() {
        let app = EntraCredential::app("tenant", "app", "s3cret");
        let person = EntraCredential::person(Some("tenant"), "app", "ann@example.com", "pa55word");
        for (credential, status, body, said) in [
            (
                &app,
                401,
                json!({"error": "invalid_client", "error_description": "AADSTS7000215: Invalid client secret s3cret provided"}),
                "Microsoft Entra ID refused the app (401): AADSTS7000215: Invalid client secret **** provided.",
            ),
            (
                &person,
                400,
                json!({"error": "invalid_grant", "error_description": "AADSTS50076: pa55word needs a second factor."}),
                "Microsoft Entra ID refused the user (400): AADSTS50076: **** needs a second factor.",
            ),
            // An answer that says it is fine and has nothing in it.
            (
                &app,
                200,
                json!({}),
                "Microsoft Entra ID refused the app (200): no token was given.",
            ),
        ] {
            let api = FakeApi::new(move |_, _| Ok(answer(status, &body)));
            let refused = EntraClient::new(api)
                .token(credential, PUBLIC_AUTHORITY, "https://database.example/.default")
                .await;
            assert_eq!(refused.err().map(EngineError::into_message).as_deref(), Some(said));
        }
    }

    /// A machine whose environment holds `settings`, and the API it asks.
    fn machine(settings: &[(&str, &str)]) -> (Arc<FakeApi>, EntraClient) {
        let api = FakeApi::new(|_, _| Ok(answer(200, &json!({"access_token": "abc"}))));
        let env = EnvSource::from_pairs(settings.iter().copied());
        let client = EntraClient::new(api.clone()).as_this_machine(env);
        (api, client)
    }

    const SCOPE: &str = "https://database.example/.default";

    #[tokio::test]
    async fn a_machine_is_who_its_environment_says() -> Result<(), Box<dyn std::error::Error>> {
        // The app that its environment names, whichever the string names.
        let (api, client) = machine(&[
            ("AZURE_TENANT_ID", "tenant"),
            ("AZURE_CLIENT_ID", "own"),
            ("AZURE_CLIENT_SECRET", "s3cret"),
        ]);
        let token = client
            .token_of_the_machine(Some("other"), "login.example.com", SCOPE)
            .await
            .map_err(EngineError::into_message)?;
        assert_eq!(token.value, "abc");
        let asked = &api.requests()[0];
        assert_eq!(
            asked.url,
            "https://login.example.com/tenant/oauth2/v2.0/token"
        );
        assert_eq!(field_of(asked, "client_secret").as_deref(), Some("s3cret"));
        assert_eq!(field_of(asked, "client_id").as_deref(), Some("own"));

        // The app of a workload, by what its cluster wrote into a file.
        let file = std::env::temp_dir().join(format!("entra-{}", std::process::id()));
        std::fs::write(&file, "signed\n")?;
        let (api, client) = machine(&[
            ("AZURE_TENANT_ID", "tenant"),
            ("AZURE_CLIENT_ID", "own"),
            ("AZURE_FEDERATED_TOKEN_FILE", &file.to_string_lossy()),
        ]);
        let token = client
            .token_of_the_machine(Some("other"), "login.example.com", SCOPE)
            .await;
        std::fs::remove_file(&file)?;
        assert!(token.is_ok());
        let asked = &api.requests()[0];
        assert_eq!(
            field_of(asked, "client_assertion").as_deref(),
            Some("signed")
        );
        assert_eq!(field_of(asked, "client_id").as_deref(), Some("other"));
        let token = client
            .token_of_the_machine(None, "login.example.com", SCOPE)
            .await;
        let gone = token
            .err()
            .map(EngineError::into_message)
            .unwrap_or_default();
        assert!(gone.starts_with("The file of AZURE_FEDERATED_TOKEN_FILE could not be read"));
        Ok(())
    }

    #[tokio::test]
    async fn a_managed_identity_is_asked_for_on_the_machine() -> Result<(), String> {
        for (settings, client_id, url, header) in [
            (
                vec![],
                None,
                "http://169.254.169.254/metadata/identity/oauth2/token?api-version=2018-02-01&resource=https%3A%2F%2Fdatabase.example",
                ("Metadata", "true"),
            ),
            (
                vec![("AZURE_CLIENT_ID", "own")],
                None,
                "http://169.254.169.254/metadata/identity/oauth2/token?api-version=2018-02-01&resource=https%3A%2F%2Fdatabase.example&client_id=own",
                ("Metadata", "true"),
            ),
            (
                vec![
                    ("IDENTITY_ENDPOINT", "http://127.0.0.1:4141/msi/token"),
                    ("IDENTITY_HEADER", "of-the-app"),
                ],
                Some("app"),
                "http://127.0.0.1:4141/msi/token?api-version=2019-08-01&resource=https%3A%2F%2Fdatabase.example&client_id=app",
                ("X-IDENTITY-HEADER", "of-the-app"),
            ),
        ] {
            let (api, client) = machine(&settings);
            let token = client
                .token_of_the_machine(client_id, "login.example.com", SCOPE)
                .await
                .map_err(EngineError::into_message)?;
            assert_eq!(token.value, "abc");
            let asked = &api.requests()[0];
            assert_eq!(asked.url, url);
            let sent = asked.headers.iter().find(|(name, _)| name == header.0);
            assert_eq!(sent.map(|(_, value)| value.as_str()), Some(header.1));
        }

        let api = FakeApi::new(|_, _| {
            Ok(answer(
                400,
                &json!({"error": "invalid_request", "error_description": "Identity not found"}),
            ))
        });
        let without = EntraClient::new(api).as_this_machine(EnvSource::new());
        let refused = without
            .token_of_the_machine(None, "login.example.com", SCOPE)
            .await;
        assert_eq!(
            refused.err().map(EngineError::into_message).as_deref(),
            Some("This machine's managed identity gave no token (400): Identity not found.")
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_client_of_no_machine_has_no_identity_of_its_own() {
        let api = FakeApi::new(|_, _| Ok(answer(200, &json!({"access_token": "abc"}))));
        let refused = EntraClient::new(api.clone())
            .token_of_the_machine(Some("app"), "login.example.com", SCOPE)
            .await;
        let said = refused.err().map(EngineError::into_message);
        assert_eq!(said.as_deref(), Some(AS_THE_MACHINE));
        assert!(api.requests().is_empty());
    }

    #[test]
    fn a_machines_own_hosts_are_known() {
        let env =
            EnvSource::from_pairs([("IDENTITY_ENDPOINT", "http://169.254.130.2:8081/msi/token")]);
        assert_eq!(
            hosts_of_the_machine(&env),
            ["169.254.169.254", "169.254.130.2"]
        );
        assert_eq!(hosts_of_the_machine(&EnvSource::new()), ["169.254.169.254"]);
        let client = EntraClient::new(FakeApi::new(|_, _| Ok(answer(200, &json!({})))))
            .as_this_machine(EnvSource::from_pairs([("AZURE_CLIENT_SECRET", "s3cret")]));
        assert!(!format!("{client:?}").contains("s3cret"));
    }
}
