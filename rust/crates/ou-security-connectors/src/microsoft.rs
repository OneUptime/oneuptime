//! Asking Microsoft's APIs as an app registration does: what the connectors of Defender XDR,
//! Sentinel and Entra ID share. Each signs in to the tenant with the client credentials grant
//! (<https://learn.microsoft.com/entra/identity-platform/v2-oauth2-client-creds-grant-flow>), one
//! token for each API it asks, and follows the links an API pages with - never to another host,
//! where a token would go with it.

use crate::redaction::{bounded, redact_text, safe_body, scrub};
use crate::transport::{ConnectorTransport, HttpRequest, HttpResponse};
use crate::ConnectorError;
use http::Method;
use ou_security::log_parsers::helpers::{read_number, read_string, value_as_number};
use ou_security::log_parsers::json::{JsObject, JsValue};
use parking_lot::Mutex;
use std::collections::HashMap;
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use url::Url;

/// A token is asked for again this long before it runs out, so none runs out on its way.
const TOKEN_SLACK: Duration = Duration::from_secs(60);
/// How long one that does not say lasts.
const USUAL_TOKEN_SECONDS: f64 = 300.0;
/// The most of a refusal that is quoted.
const MAX_QUOTED_LENGTH: usize = 1000;
/// The step a refused sign-in is named by.
pub(crate) const TOKEN_STEP: &str = "token request";

/// The addresses people sign in at: Azure's public cloud, and the US Government's.
pub(crate) const PUBLIC_LOGIN: &str = "https://login.microsoftonline.com";
pub(crate) const GOVERNMENT_LOGIN: &str = "https://login.microsoftonline.us";

/// An app registration of a tenant.
pub(crate) struct App {
    pub login_host: &'static str,
    pub tenant_id: String,
    pub client_id: String,
    pub client_secret: String,
}

/// What Microsoft Entra ID said of a sign-in it refused: its `error`, and the numbers of its
/// `AADSTS` errors.
pub(crate) struct RefusedSignIn {
    pub status: u16,
    pub error: String,
    pub codes: Vec<i64>,
}

impl RefusedSignIn {
    /// Whether it is about the secret: wrong, expired, another app's, or none.
    pub(crate) fn is_of_the_secret(&self) -> bool {
        self.error == "invalid_client" || self.has(&[7_000_215, 7_000_216])
    }

    /// Whether the tenant has no such app.
    pub(crate) fn is_of_the_app(&self) -> bool {
        self.error == "unauthorized_client" || self.has(&[700_016])
    }

    /// Whether there is no such tenant.
    pub(crate) fn is_of_the_tenant(&self) -> bool {
        self.error == "invalid_tenant" || self.has(&[90_002])
    }

    pub(crate) fn has(&self, codes: &[i64]) -> bool {
        codes.iter().any(|code| self.codes.contains(code))
    }

    fn of(response: &HttpResponse) -> Self {
        let body = response.json_object();
        let text = |key: &str| body.map(|body| read_string(body, key)).unwrap_or_default();
        let described = text("error_description");
        let mut codes: Vec<i64> = match body.and_then(|body| body.get("error_codes")) {
            Some(JsValue::Array(codes)) => codes
                .iter()
                .filter_map(|code| value_as_number(Some(code)))
                .map(|code| code as i64)
                .collect(),
            _ => Vec::new(),
        };
        codes.extend(described.split("AADSTS").skip(1).filter_map(|rest| {
            let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
            digits.parse::<i64>().ok()
        }));
        Self {
            status: response.status,
            error: text("error"),
            codes,
        }
    }
}

/// What a product says a refused sign-in means.
pub(crate) type SignInHint = fn(&RefusedSignIn) -> &'static str;

/// A client of one app registration, for one read or one test: its tokens never outlive the
/// settings they were given for.
pub(crate) struct MicrosoftClient {
    /// What its errors are named after: the product it reads.
    product: &'static str,
    app: App,
    hint: SignInHint,
    transport: Arc<dyn ConnectorTransport>,
    timeout: Duration,
    /// By the API each is for.
    tokens: Mutex<HashMap<String, (String, Instant)>>,
    request_count: AtomicU64,
}

impl fmt::Debug for MicrosoftClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MicrosoftClient")
            .field("product", &self.product)
            .field("login_host", &self.app.login_host)
            .finish_non_exhaustive()
    }
}

/// `— hint`, after what was said; nothing for no hint.
fn hinted(hint: &str) -> String {
    if hint.is_empty() {
        String::new()
    } else {
        format!(" — {hint}")
    }
}

/// What an API names its error with: Graph's `Authorization_RequestDenied`, the Management API's
/// `AF20022`. The redaction blanks every member called `code`, as one can be a credential, so it is
/// read apart, and only when it is made as a name is.
fn error_code(response: &HttpResponse) -> Option<String> {
    let body = response.json_object()?;
    let code = read_string(body, "error.code");
    let is_name = (2..=80).contains(&code.len())
        && code.starts_with(|first: char| first.is_ascii_alphabetic())
        && code.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
    is_name.then_some(code)
}

impl MicrosoftClient {
    pub(crate) fn new(
        product: &'static str,
        app: App,
        hint: SignInHint,
        transport: Arc<dyn ConnectorTransport>,
        timeout: Duration,
    ) -> Self {
        Self {
            product,
            app,
            hint,
            transport,
            timeout,
            tokens: Mutex::new(HashMap::new()),
            request_count: AtomicU64::new(0),
        }
    }

    /// How many requests it sent, those for a token among them.
    pub(crate) fn request_count(&self) -> u64 {
        self.request_count.load(Ordering::Relaxed)
    }

    /// The tenant, as an address names it.
    pub(crate) fn tenant(&self) -> String {
        url::form_urlencoded::byte_serialize(self.app.tenant_id.as_bytes()).collect()
    }

    /// A request of its own timeout.
    pub(crate) fn request(&self, method: Method, url: impl Into<String>) -> HttpRequest {
        HttpRequest::new(method, url, self.timeout)
    }

    fn without_secrets(&self, text: &str) -> String {
        let tokens: Vec<String> = self
            .tokens
            .lock()
            .values()
            .map(|(token, _)| token.clone())
            .collect();
        let mut secrets: Vec<&str> = vec![&self.app.client_secret];
        secrets.extend(tokens.iter().map(String::as_str));
        scrub(text, &secrets)
    }

    /// What `response` said, safe to quote.
    fn said(&self, response: &HttpResponse) -> String {
        match self.without_secrets(&safe_body(response, &[])) {
            body if body.is_empty() => "(empty body)".to_owned(),
            body => bounded(&body, MAX_QUOTED_LENGTH),
        }
    }

    /// The error `what` happened at `step`.
    pub(crate) fn error(&self, step: &str, what: &str) -> ConnectorError {
        ConnectorError::new(format!("{} {step} {what}", self.product))
    }

    /// The error a refusal of `step` is, with what it most likely means.
    pub(crate) fn refused(
        &self,
        step: &str,
        response: &HttpResponse,
        hint: &str,
    ) -> ConnectorError {
        let code = error_code(response);
        let named = code
            .as_deref()
            .map(|code| format!(" (error code {code})"))
            .unwrap_or_default();
        let error = self
            .error(
                step,
                &format!(
                    "failed (HTTP {}): {}{named}{}",
                    response.status,
                    self.said(response),
                    hinted(hint)
                ),
            )
            .with_status(response.status);
        match code {
            Some(code) => error.with_code(code),
            None => error,
        }
    }

    async fn send(&self, step: &str, request: HttpRequest) -> Result<HttpResponse, ConnectorError> {
        self.request_count.fetch_add(1, Ordering::Relaxed);
        self.transport.send(request).await.map_err(|error| {
            let why = self.without_secrets(&redact_text(&error.to_string()));
            self.error(step, &format!("did not complete: {why}"))
        })
    }

    /// A token for the API `resource` names, the one it has while it lasts.
    ///
    /// # Errors
    ///
    /// When Microsoft Entra ID refuses the app, or cannot be asked.
    pub(crate) async fn token(&self, resource: &str) -> Result<String, ConnectorError> {
        let held = self.tokens.lock().get(resource).cloned();
        if let Some((token, _)) = held.filter(|(_, until)| Instant::now() < *until) {
            return Ok(token);
        }
        let app = &self.app;
        let url = format!("{}/{}/oauth2/v2.0/token", app.login_host, self.tenant());
        let request = self
            .request(Method::POST, url)
            .header("Accept", "application/json")
            .form(&[
                ("grant_type", "client_credentials"),
                ("client_id", &app.client_id),
                ("client_secret", &app.client_secret),
                ("scope", &format!("{resource}/.default")),
            ]);
        let response = self.send(TOKEN_STEP, request).await?;
        if !response.is_success() {
            let hint = (self.hint)(&RefusedSignIn::of(&response));
            return Err(self.refused(TOKEN_STEP, &response, hint));
        }
        let body = response.json_object();
        let token = body
            .and_then(|body| body.get("access_token"))
            .and_then(JsValue::as_str)
            .filter(|token| !token.is_empty())
            .ok_or_else(|| self.error(TOKEN_STEP, "returned no access_token."))?;
        let seconds = body
            .and_then(|body| read_number(body, "expires_in"))
            .filter(|seconds| *seconds > 0.0)
            .unwrap_or(USUAL_TOKEN_SECONDS);
        let lasts = Duration::from_secs_f64(seconds.min(86_400.0)).saturating_sub(TOKEN_SLACK);
        let held = (token.to_owned(), Instant::now() + lasts);
        self.tokens.lock().insert(resource.to_owned(), held);
        Ok(token.to_owned())
    }

    /// Sends `request` to the API `resource` names with a token for it, and hands back the answer
    /// whatever its status. One refused 401 with a token from before is sent once more with a new
    /// one: a token can be revoked between pages.
    ///
    /// # Errors
    ///
    /// When the app cannot sign in, or no answer came back.
    pub(crate) async fn ask(
        &self,
        step: &str,
        resource: &str,
        request: HttpRequest,
    ) -> Result<HttpResponse, ConnectorError> {
        let had_token = self.tokens.lock().contains_key(resource);
        let signed = |token: String| {
            request
                .clone()
                .header("Authorization", format!("Bearer {token}"))
                .header("Accept", "application/json")
        };
        let response = self.send(step, signed(self.token(resource).await?)).await?;
        if response.status != 401 || !had_token {
            return Ok(response);
        }
        self.tokens.lock().remove(resource);
        self.send(step, signed(self.token(resource).await?)).await
    }

    /// The object `response`, which is `step`'s answer, holds.
    ///
    /// # Errors
    ///
    /// When it holds none.
    pub(crate) fn object<'a>(
        &self,
        step: &str,
        response: &'a HttpResponse,
    ) -> Result<&'a JsObject, ConnectorError> {
        response
            .json_object()
            .ok_or_else(|| self.error(step, "returned a non-JSON body."))
    }

    /// The objects of the list `body` has as `value`.
    ///
    /// # Errors
    ///
    /// When it has none.
    pub(crate) fn values(
        &self,
        step: &str,
        body: &JsObject,
    ) -> Result<Vec<JsObject>, ConnectorError> {
        match body.get("value") {
            Some(JsValue::Array(values)) => Ok(values
                .iter()
                .filter_map(JsValue::as_object)
                .cloned()
                .collect()),
            _ => Err(self.error(
                step,
                "returned an unrecognized response shape: no \"value\" list.",
            )),
        }
    }

    /// `link`, which an answer gave, when it stays at `host`.
    ///
    /// # Errors
    ///
    /// When it is no address, or leads anywhere else: the token would go there.
    pub(crate) fn followed(
        &self,
        step: &str,
        host: &str,
        link: &str,
    ) -> Result<String, ConnectorError> {
        let link = Url::parse(link).map_err(|_| self.error(step, "returned an unusable link."))?;
        let stays = Url::parse(host).is_ok_and(|host| host.origin() == link.origin());
        if stays && link.scheme() == "https" {
            return Ok(link.into());
        }
        Err(self.error(
            step,
            &format!(
                "returned a link on an unexpected host: {}",
                redact_text(link.host_str().unwrap_or("none"))
            ),
        ))
    }
}

/// Whether `text` is a GUID, as Azure writes ids.
pub(crate) fn is_guid(text: &str) -> bool {
    text.len() == 36
        && text.bytes().enumerate().all(|(index, byte)| match index {
            8 | 13 | 18 | 23 => byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        })
}

/// Whether `text` can name a tenant: its GUID, or one of its verified domains. Anything else would
/// only be told by a sign-in that fails.
pub(crate) fn is_tenant(text: &str) -> bool {
    (1..=255).contains(&text.len())
        && text.starts_with(|first: char| first.is_ascii_alphanumeric())
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))
}
