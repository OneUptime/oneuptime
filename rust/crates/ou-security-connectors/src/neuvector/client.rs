//! NeuVector's controller, as far as a connection's test asks it (`NeuVectorResponseClient.ts`):
//! signed in with an API key, sent with each request, or as a user, for a session that is always
//! ended again; its summary, and whether it lists what runs. Nothing is written.

use crate::redaction::{redact_text, scrub};
use crate::response_http::{failure, REQUEST_TIMEOUT};
use crate::transport::{ConnectorTransport, HttpRequest, HttpResponse};
use crate::ConnectorError;
use http::Method;
use ou_http_kit::TlsOptions;
use ou_security::log_parsers::helpers::read_string;
use ou_security::log_parsers::js::js_trim;
use ou_security::log_parsers::json::{JsObject, JsValue};
use parking_lot::Mutex;
use serde_json::json;
use std::fmt;
use std::sync::Arc;

/// How OneUptime signs in.
#[derive(Clone)]
pub(crate) enum SignIn {
    /// `name:secret`.
    ApiKey(String),
    User {
        name: String,
        password: String,
    },
}

/// Where the controller is and how OneUptime signs in.
#[derive(Clone)]
pub(crate) struct Controller {
    pub url: String,
    pub sign_in: SignIn,
    /// The organization's own CA, that the controller's certificate is then checked against.
    pub ca: Option<String>,
}

impl fmt::Debug for Controller {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Controller")
            .field("url", &self.url)
            .finish_non_exhaustive()
    }
}

/// What the controller says of its cluster.
pub(super) struct Summary {
    pub platform: String,
    pub kubernetes: String,
    pub hosts: f64,
    pub enforcers: f64,
    pub running_pods: f64,
}

#[derive(Debug)]
pub(super) struct ControllerClient {
    controller: Controller,
    transport: Arc<dyn ConnectorTransport>,
    /// The token of a user's session.
    session: Mutex<Token>,
}

/// A session's token: never printed.
#[derive(Default)]
struct Token(String);

impl fmt::Debug for Token {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Token")
    }
}

impl ControllerClient {
    pub(super) fn new(controller: Controller, transport: Arc<dyn ConnectorTransport>) -> Self {
        Self {
            controller,
            transport,
            session: Mutex::new(Token::default()),
        }
    }

    fn secrets(&self) -> Vec<String> {
        let session = self.session.lock().0.clone();
        match &self.controller.sign_in {
            SignIn::ApiKey(key) => {
                let secret = key.split_once(':').map_or("", |(_, secret)| secret);
                vec![key.clone(), secret.to_owned(), session]
            }
            SignIn::User { password, .. } => vec![password.clone(), session],
        }
    }

    async fn ask(
        &self,
        step: &str,
        method: Method,
        path: &str,
        header: Option<(&str, String)>,
        body: Option<String>,
    ) -> Result<HttpResponse, ConnectorError> {
        let tls = TlsOptions {
            ca_pems: self.controller.ca.clone().map(|ca| vec![ca]),
            ..TlsOptions::default()
        };
        let url = format!("{}{path}", self.controller.url);
        let mut request = HttpRequest::new(method, url, REQUEST_TIMEOUT)
            .header("Accept", "application/json")
            .with_tls(tls);
        if let Some((name, value)) = header {
            request = request.header(name, value);
        }
        if let Some(body) = body {
            request = request.json(body);
        }
        self.transport.send(request).await.map_err(|failed| {
            let code = failed.code().unwrap_or_default();
            ConnectorError::new(match code {
                "DEPTH_ZERO_SELF_SIGNED_CERT" | "UNABLE_TO_VERIFY_LEAF_SIGNATURE" | "SELF_SIGNED_CERT_IN_CHAIN" | "UNABLE_TO_GET_ISSUER_CERT_LOCALLY" => format!("{step} failed because the NeuVector controller's TLS certificate is not trusted. Paste your cluster or private CA certificate under CA certificate."),
                "CERT_HAS_EXPIRED" | "CERT_NOT_YET_VALID" => format!("{step} failed because the NeuVector controller's TLS certificate is expired or not yet valid."),
                "ERR_TLS_CERT_ALTNAME_INVALID" => format!("{step} failed because the NeuVector controller's TLS certificate does not match the Controller URL hostname."),
                _ => {
                    let secrets = self.secrets();
                    let secrets: Vec<&str> = secrets.iter().map(String::as_str).collect();
                    let why = scrub(&redact_text(&failed.to_string()), &secrets);
                    format!("{step} could not be completed: {why}")
                }
            })
        })
    }

    /// The answer, when it is one of success.
    fn taken(
        &self,
        step: &str,
        response: HttpResponse,
        hint: Option<&str>,
    ) -> Result<HttpResponse, ConnectorError> {
        if response.is_success() {
            return Ok(response);
        }
        let secrets = self.secrets();
        let secrets: Vec<&str> = secrets.iter().map(String::as_str).collect();
        Err(failure(step, &response, &secrets, hint))
    }

    /// What signs a request in.
    async fn signed_in(&self) -> Result<(&'static str, String), ConnectorError> {
        let (name, password) = match &self.controller.sign_in {
            SignIn::ApiKey(key) => return Ok(("X-Auth-Apikey", key.clone())),
            SignIn::User { name, password } => (name, password),
        };
        let open = self.session.lock().0.clone();
        if !open.is_empty() {
            return Ok(("X-Auth-Token", open));
        }
        let step = "NeuVector authentication";
        let body = json!({ "password": { "username": name, "password": password } }).to_string();
        let response = self
            .ask(step, Method::POST, "/v1/auth", None, Some(body))
            .await?;
        let hint = (response.status == 401).then_some("Check the NeuVector Username and Password.");
        let response = self.taken(step, response, hint)?;
        let token = response
            .json_object()
            .map(|body| js_trim(&read_string(body, "token.token")).to_owned())
            .unwrap_or_default();
        if token.is_empty() {
            return Err(ConnectorError::new(
                "NeuVector authentication succeeded but returned no session token.",
            ));
        }
        self.session.lock().0.clone_from(&token);
        Ok(("X-Auth-Token", token))
    }

    async fn read(&self, step: &str, path: &str) -> Result<HttpResponse, ConnectorError> {
        let signed = self.signed_in().await?;
        let response = self
            .ask(step, Method::GET, path, Some(signed), None)
            .await?;
        let hint = match (response.status, &self.controller.sign_in) {
            (401, SignIn::ApiKey(_)) => {
                Some("Check that the NeuVector API key (name:secret) is valid and has not expired.")
            }
            (401, SignIn::User { .. }) => Some("Check the NeuVector Username and Password."),
            (403, _) => {
                Some("The NeuVector credential does not have permission to read this endpoint.")
            }
            _ => None,
        };
        self.taken(step, response, hint)
    }

    pub(super) async fn summary(&self) -> Result<Summary, ConnectorError> {
        let response = self
            .read("NeuVector system summary", "/v1/system/summary")
            .await?;
        let none = JsObject::new();
        let body = response.json_object().unwrap_or(&none);
        let summary = match body.get("summary") {
            Some(JsValue::Object(summary)) => summary,
            _ => body,
        };
        let text = |key: &str| match summary.get(key) {
            Some(JsValue::String(text)) => js_trim(text).to_owned(),
            _ => String::new(),
        };
        let number = |key: &str| match summary.get(key) {
            Some(JsValue::Number(number)) if number.is_finite() => *number,
            _ => 0.0,
        };
        Ok(Summary {
            platform: text("platform"),
            kubernetes: text("kube_version"),
            hosts: number("hosts"),
            enforcers: number("enforcers"),
            running_pods: number("running_pods"),
        })
    }

    /// Whether the controller lists a running pod.
    pub(super) async fn lists_a_pod(&self) -> Result<bool, ConnectorError> {
        let response = self
            .read(
                "NeuVector workload list",
                "/v1/workload?brief=true&view=pod&limit=1",
            )
            .await?;
        let workloads = response
            .json_object()
            .and_then(|body| body.get("workloads"));
        Ok(match workloads {
            Some(JsValue::Array(workloads)) => workloads
                .iter()
                .filter_map(JsValue::as_object)
                .any(|workload| !js_trim(&read_string(workload, "id")).is_empty()),
            _ => false,
        })
    }

    /// Ends a user's session, so the controller is left with none of OneUptime's.
    pub(super) async fn close(&self) {
        let token = std::mem::take(&mut self.session.lock().0);
        if token.is_empty() {
            return;
        }
        let header = Some(("X-Auth-Token", token));
        if let Err(error) = self
            .ask(
                "NeuVector sign out",
                Method::DELETE,
                "/v1/auth",
                header,
                None,
            )
            .await
        {
            tracing::debug!(error = %error, "a NeuVector session could not be ended");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{answer, FakeApi};
    use crate::transport::TransportError;

    #[tokio::test]
    async fn neuvector_client_covers_tls_error_codes_auth_and_close() {
        for code in [
            "DEPTH_ZERO_SELF_SIGNED_CERT",
            "CERT_HAS_EXPIRED",
            "ERR_TLS_CERT_ALTNAME_INVALID",
            "ECONNREFUSED",
        ] {
            let api = FakeApi::new(move |_, _| {
                Err(TransportError {
                    message: "tls error".to_owned(),
                    code: Some(code),
                })
            });
            let client = ControllerClient::new(
                Controller {
                    url: "https://nv.local:10443".to_owned(),
                    sign_in: SignIn::ApiKey("k:secret".to_owned()),
                    ca: None,
                },
                api,
            );
            assert!(format!("{client:?}").contains("ControllerClient"));
            assert!(client.summary().await.is_err());
        }

        let api = FakeApi::new(|req, _| {
            if req.url.ends_with("/v1/auth") && req.method == Method::POST {
                return Ok(answer(200, &json!({ "token": { "token": "" } })));
            }
            if req.url.contains("/v1/system/summary") {
                return Ok(answer(403, &json!({ "message": "forbidden" })));
            }
            Ok(answer(401, &json!({ "message": "unauth" })))
        });

        let empty_tok = ControllerClient::new(
            Controller {
                url: "https://nv.local:10443".to_owned(),
                sign_in: SignIn::User {
                    name: "admin".to_owned(),
                    password: "pw".to_owned(),
                },
                ca: None,
            },
            api.clone(),
        );
        assert!(empty_tok.summary().await.is_err());
        empty_tok.close().await;

        let forbidden = ControllerClient::new(
            Controller {
                url: "https://nv.local:10443".to_owned(),
                sign_in: SignIn::ApiKey("k:s".to_owned()),
                ca: None,
            },
            api,
        );
        assert!(forbidden.summary().await.is_err());
        assert!(forbidden.lists_a_pod().await.is_err());
    }
}
