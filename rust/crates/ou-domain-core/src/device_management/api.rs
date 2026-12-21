//! One read's requests to a device management service (Node's `EsperApiClient`,
//! `IntuneGraphClient` and `TenantServerClient` with their sign-ins, and
//! `DeviceManagementRequestPacer`).
//!
//! Every service's API is paced: so many requests a second, fewer once it asks for fewer, and
//! no more than one run may make. Nothing is sent outside the connection's own API - a next
//! page or a redirect that points elsewhere is not followed, for the sign-in would go with it
//! - and no message holds a secret.

use super::device::{short, text, Provider, LONG_TEXT};
use super::settings::{Credentials, Settings};
use super::transport::{Answer, Request, Transport, Unsent};
use crate::cloud_savings::cloud::FailureKind;
use crate::network_controller::meraki::{encode, substring_utf16};
use base64::Engine as _;
use chrono::{DateTime, Utc};
use reqwest::Method;
use serde_json::{Map, Value};
use std::sync::Arc;
use std::time::{Duration, Instant};
use url::Url;

const MAX_RATE_LIMIT_RETRIES: u32 = 4;
const MAX_RETRY_AFTER_SECONDS: f64 = 60.0;
const MAX_BACKOFF_SECONDS: f64 = 30.0;
const MAX_SERVER_ERROR_RETRIES: u32 = 2;
const MAX_REDIRECTS: u32 = 3;
/// How long before it lapses a token is asked for again.
const TOKEN_EXPIRY_MARGIN: Duration = Duration::from_secs(5 * 60);
/// The longest message a failure keeps (`MAX_LLM_PROVIDER_ERROR_LENGTH`).
const MAX_FAILURE_LENGTH: usize = 1000;
const REDACTED: &str = "[REDACTED]";
/// What a refusal of a private server adds (`PRIVATE_SERVER_HINT`).
const PRIVATE_SERVER_HINT: &str = " OneUptime Cloud reads servers on the public internet only. A server on a private network can be read by a self-hosted OneUptime.";
/// The Graph permission Intune's devices are read with (`INTUNE_READ_PERMISSION`).
pub const INTUNE_READ_PERMISSION: &str = "DeviceManagementManagedDevices.Read.All";

/// Why a read failed (`LlmProviderError`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    /// The sentence a person reads: no secret in it.
    pub message: String,
    /// How it is sorted.
    pub kind: FailureKind,
    /// The status the service answered with, when it did.
    pub status: Option<u16>,
}

impl Failure {
    /// A failure that is no answer of the service's.
    pub fn new(kind: FailureKind, message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            kind,
            status: None,
        }
    }

    fn of_status(status: u16, message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            kind: kind_of_status(status),
            status: Some(status),
        }
    }
}

/// `kindFromStatus`.
fn kind_of_status(status: u16) -> FailureKind {
    match status {
        401 => FailureKind::Authentication,
        403 => FailureKind::Permission,
        404 => FailureKind::Settings,
        429 => FailureKind::RateLimited,
        500.. => FailureKind::Unavailable,
        _ => FailureKind::Other,
    }
}

/// Why a request was not answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stop {
    /// The service, or the way to it, failed.
    Failed(Failure),
    /// The run reached its limit of requests or time (`DeviceManagementBudgetSpent`).
    BudgetSpent,
}

impl From<Failure> for Stop {
    fn from(failure: Failure) -> Self {
        Self::Failed(failure)
    }
}

/// What one run may ask.
#[derive(Debug, Clone, Copy)]
pub struct Budget {
    /// Requests, at most.
    pub max_requests: usize,
    /// How long it may go on asking.
    pub max_duration: Duration,
    /// Waits and pauses are cut to this: a test's service shares no budget and is never busy.
    pub longest_pause: Duration,
}

/// `DeviceManagementRequestPacer`.
#[derive(Debug)]
struct Pacer {
    budget: Budget,
    deadline: Instant,
    requests_per_second: f64,
    slowest: f64,
    last_request_started_at: Option<Instant>,
    used: usize,
}

impl Pacer {
    fn new(budget: Budget, requests_per_second: f64, slowest: f64) -> Self {
        Self {
            budget,
            deadline: Instant::now() + budget.max_duration,
            requests_per_second,
            slowest,
            last_request_started_at: None,
            used: 0,
        }
    }

    fn has_budget_for(&self, requests: usize) -> bool {
        self.used + requests <= self.budget.max_requests && Instant::now() < self.deadline
    }

    async fn pause(&self, pause: Duration) {
        tokio::time::sleep(pause.min(self.budget.longest_pause)).await;
    }

    /// `backoffMs`: twice as long each time, give or take half.
    async fn back_off(&self, attempt: u32) {
        let base = 2f64
            .powi(i32::try_from(attempt).unwrap_or(0))
            .min(MAX_BACKOFF_SECONDS);
        let jitter = 0.5 + rand::random::<f64>();
        self.pause(Duration::from_secs_f64(base * jitter)).await;
    }

    async fn take_turn(&mut self) -> Result<(), Stop> {
        if !self.has_budget_for(1) {
            return Err(Stop::BudgetSpent);
        }
        let spacing =
            Duration::from_secs_f64(1.0 / self.requests_per_second).min(self.budget.longest_pause);
        if let Some(last) = self.last_request_started_at {
            let wait = (last + spacing).saturating_duration_since(Instant::now());
            tokio::time::sleep(wait).await;
        }
        self.last_request_started_at = Some(Instant::now());
        self.used += 1;
        Ok(())
    }
}

/// A token and when it is asked for again.
#[derive(Debug, Clone)]
struct Token {
    value: String,
    renew_at: Instant,
}

/// A connection's API.
#[derive(Debug)]
pub struct Api {
    transport: Arc<dyn Transport>,
    settings: Settings,
    base: Url,
    pacer: Pacer,
    token: Option<Token>,
    was_rate_limited: bool,
}

/// A request as its caller says it.
struct Ask<'a> {
    method: Method,
    url: String,
    body: Option<String>,
    step: &'a str,
}

impl Api {
    /// The API of a connection, for one run.
    pub fn new(
        settings: Settings,
        transport: Arc<dyn Transport>,
        budget: Budget,
    ) -> Result<Self, Failure> {
        let base = Url::parse(&settings.api_base_url()).map_err(|_| {
            Failure::new(
                FailureKind::Settings,
                "The connection names no address OneUptime can read.",
            )
        })?;
        let (requests_per_second, slowest) = match settings.provider {
            Provider::Esper | Provider::Intune => (5.0, 0.5),
            Provider::WorkspaceOne => (2.0, 0.25),
            Provider::Soti => (4.0, 0.25),
        };
        Ok(Self {
            transport,
            settings,
            base,
            pacer: Pacer::new(budget, requests_per_second, slowest),
            token: None,
            was_rate_limited: false,
        })
    }

    /// The service.
    pub fn provider(&self) -> Provider {
        self.settings.provider
    }

    /// The tenant or server.
    pub fn tenant(&self) -> &str {
        &self.settings.tenant
    }

    /// Requests made.
    pub fn request_count(&self) -> usize {
        self.pacer.used
    }

    /// Whether the service asked for fewer.
    pub fn was_rate_limited(&self) -> bool {
        self.was_rate_limited
    }

    /// Whether the run may still make so many requests.
    pub fn has_budget_for(&self, requests: usize) -> bool {
        self.pacer.has_budget_for(requests)
    }

    /// The address of `path` with `query`, under the API.
    pub fn url_of(&self, path: &str, query: &[(&str, &str)]) -> String {
        let mut url = format!("{}{path}", self.base.as_str().trim_end_matches('/'));
        for (index, (key, value)) in query.iter().enumerate() {
            url.push(if index == 0 { '?' } else { '&' });
            url.push_str(&format!("{}={}", encode(key), encode(value)));
        }
        url
    }

    /// `isAllowedUrl`: an address of the connection's own API, and nothing else.
    fn is_allowed(&self, address: &str) -> bool {
        let Ok(url) = Url::parse(address) else {
            return false;
        };
        let is_under_the_api = match self.settings.provider {
            Provider::Intune => ["/v1.0/", "/beta/"]
                .iter()
                .any(|prefix| url.path().starts_with(prefix)),
            _ => format!("{}/", url.path().trim_end_matches('/'))
                .to_lowercase()
                .starts_with(&format!(
                    "{}/",
                    self.base.path().trim_end_matches('/').to_lowercase()
                )),
        };
        url.scheme() == "https"
            && url.username().is_empty()
            && url.password().is_none()
            && url.host() == self.base.host()
            && url.port_or_known_default() == self.base.port_or_known_default()
            && is_under_the_api
    }

    /// What a message calls the service: who answered.
    fn who(&self) -> String {
        match self.settings.provider {
            Provider::Esper => "Esper".to_string(),
            Provider::Intune => "Microsoft Graph".to_string(),
            provider => format!("The {} server", provider.title()),
        }
    }

    /// What lies outside the API, in a message.
    fn bounds(&self) -> String {
        let host = self.base.host_str().unwrap_or("");
        match self.settings.provider {
            Provider::Esper => format!("the tenant's API ({host})"),
            Provider::Intune => format!("Graph ({host})"),
            _ => format!("the server ({host})"),
        }
    }

    /// `LlmProviderError.redact`: no secret in what a person reads, nor a token.
    fn redact(&self, message: &str) -> String {
        let mut secrets = self.settings.secrets();
        secrets.extend(self.token.iter().map(|token| token.value.clone()));
        secrets.extend(self.basic_authorization());
        let mut message = message.to_string();
        for secret in secrets.iter().filter(|secret| secret.len() >= 4) {
            message = message.replace(secret.as_str(), REDACTED);
        }
        if message.encode_utf16().count() > MAX_FAILURE_LENGTH {
            const MARKER: &str = "... (truncated)";
            let kept = substring_utf16(&message, MAX_FAILURE_LENGTH - MARKER.len());
            return format!("{kept}{MARKER}");
        }
        message
    }

    /// The Basic credentials a sign-in sends.
    fn basic_authorization(&self) -> Option<String> {
        let (name, password) = match &self.settings.credentials {
            Credentials::WorkspaceOneBasic {
                username, password, ..
            } => (username, password),
            Credentials::Soti {
                client_id,
                client_secret,
                ..
            } => (client_id, client_secret),
            _ => return None,
        };
        Some(base64::engine::general_purpose::STANDARD.encode(format!("{name}:{password}")))
    }

    /// Sends one request, twice when it could not be made (`send`).
    async fn send(&mut self, step: &str, request: impl Fn() -> Request) -> Result<Answer, Stop> {
        let mut attempts = 0;
        loop {
            self.pacer.take_turn().await?;
            attempts += 1;
            let unsent = match self.transport.send(request()).await {
                Ok(answer) => return Ok(answer),
                Err(unsent) => unsent,
            };
            let is_server = matches!(
                self.settings.provider,
                Provider::WorkspaceOne | Provider::Soti
            );
            match &unsent {
                // Asking a second time does not move a server to where it may be reached.
                Unsent::Refused(reason) if is_server => {
                    let message = format!(
                        "OneUptime did not connect to the {} server for the {step}: {reason}",
                        self.settings.provider.title()
                    );
                    return Err(Failure::new(FailureKind::Settings, self.redact(&message)).into());
                }
                _ if attempts <= 1 => self.pacer.back_off(0).await,
                _ => {
                    let message = format!(
                        "{} {step} did not complete: {}",
                        self.settings.provider.title(),
                        unsent.message()
                    );
                    return Err(
                        Failure::new(FailureKind::Unavailable, self.redact(&message)).into(),
                    );
                }
            }
        }
    }

    fn request(&self, method: Method, url: &str, headers: Vec<(&'static str, String)>) -> Request {
        let (label, private_network_hint) = match self.settings.provider {
            Provider::Esper => ("Data source", ""),
            Provider::Intune => ("Microsoft Intune", ""),
            Provider::WorkspaceOne => ("Workspace ONE UEM server", PRIVATE_SERVER_HINT),
            Provider::Soti => ("SOTI MobiControl server", PRIVATE_SERVER_HINT),
        };
        Request {
            method,
            url: url.to_string(),
            headers,
            body: None,
            label,
            private_network_hint,
        }
    }

    /// The headers a request is signed in with (`authorize`), its token asked for when there
    /// is none or it is about to lapse.
    async fn authorize(&mut self) -> Result<Vec<(&'static str, String)>, Stop> {
        match &self.settings.credentials {
            Credentials::Esper { api_key } => {
                return Ok(vec![("authorization", format!("Bearer {api_key}"))]);
            }
            Credentials::WorkspaceOneBasic { api_key, .. } => {
                let api_key = api_key.clone();
                let basic = self.basic_authorization().unwrap_or_default();
                return Ok(vec![
                    ("authorization", format!("Basic {basic}")),
                    ("aw-tenant-code", api_key),
                ]);
            }
            _ => {}
        }
        let token = match &self.token {
            Some(token) if Instant::now() < token.renew_at => token.value.clone(),
            _ => self.request_token().await?,
        };
        Ok(vec![("authorization", format!("Bearer {token}"))])
    }

    /// `getToken`, `requestToken`.
    async fn request_token(&mut self) -> Result<String, Stop> {
        let Some(url) = self.settings.token_url() else {
            return Ok(String::new());
        };
        let mut headers = vec![
            ("accept", "application/json".to_string()),
            (
                "content-type",
                "application/x-www-form-urlencoded".to_string(),
            ),
        ];
        let form: Vec<(&str, String)> = match &self.settings.credentials {
            Credentials::Intune {
                client_id,
                client_secret,
                hosts,
            } => vec![
                ("client_id", client_id.clone()),
                ("client_secret", client_secret.clone()),
                ("scope", format!("{}/.default", hosts.graph)),
                ("grant_type", "client_credentials".to_string()),
            ],
            Credentials::WorkspaceOneOAuth {
                client_id,
                client_secret,
                ..
            } => vec![
                ("grant_type", "client_credentials".to_string()),
                ("client_id", client_id.clone()),
                ("client_secret", client_secret.clone()),
            ],
            Credentials::Soti {
                username, password, ..
            } => {
                let basic = self.basic_authorization().unwrap_or_default();
                headers.push(("authorization", format!("Basic {basic}")));
                vec![
                    ("grant_type", "password".to_string()),
                    ("username", username.clone()),
                    ("password", password.clone()),
                ]
            }
            _ => Vec::new(),
        };
        let body = url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs(form)
            .finish();
        let request = Request {
            body: Some(body),
            ..self.request(Method::POST, &url, headers)
        };
        let answer = self.send("token request", || request.clone()).await?;
        // Who signs OneUptime in, and what a token is asked of.
        let (service, refuser) = match &self.settings.credentials {
            Credentials::WorkspaceOneOAuth { region, .. } => (
                "The Workspace ONE token service",
                format!("The Workspace ONE token service ({region}.uemauth.workspaceone.com)"),
            ),
            Credentials::Soti { .. } => (
                "The MobiControl server",
                "The MobiControl server".to_string(),
            ),
            _ => ("Microsoft Entra", "Microsoft Entra".to_string()),
        };
        if !answer.is_success() {
            let (kind, hint, said) = read_token_error(self.settings.provider, &answer);
            let message = [
                format!(
                    "{refuser} refused OneUptime's sign-in (HTTP {}).",
                    answer.status
                ),
                hint.to_string(),
                said,
            ]
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
            return Err(Failure {
                message: self.redact(&message),
                kind,
                status: Some(answer.status),
            }
            .into());
        }
        let token = answer
            .json
            .as_ref()
            .and_then(|body| body.get("access_token"))
            .and_then(Value::as_str)
            .filter(|token| !token.is_empty());
        let Some(token) = token else {
            return Err(Failure {
                message: format!("{service} answered OneUptime's sign-in without a token."),
                kind: FailureKind::Other,
                status: Some(answer.status),
            }
            .into());
        };
        let lifetime = answer
            .json
            .as_ref()
            .and_then(|body| super::device::number(body.get("expires_in")))
            .filter(|seconds| *seconds > 0.0)
            .map_or(Duration::from_secs(10 * 60), |seconds| {
                Duration::from_secs_f64(seconds.min(86_400.0))
            });
        self.token = Some(Token {
            value: token.to_string(),
            renew_at: Instant::now()
                + lifetime
                    .saturating_sub(TOKEN_EXPIRY_MARGIN)
                    .max(Duration::from_secs(60)),
        });
        Ok(token.to_string())
    }

    /// A GET of `path`.
    pub async fn get(
        &mut self,
        path: &str,
        query: &[(&str, &str)],
        step: &str,
    ) -> Result<Answer, Stop> {
        let url = self.url_of(path, query);
        self.get_url(url, step).await
    }

    /// A GET of an address the API gave: its next page.
    pub async fn get_url(&mut self, url: String, step: &str) -> Result<Answer, Stop> {
        self.ask(Ask {
            method: Method::GET,
            url,
            body: None,
            step,
        })
        .await
    }

    /// A POST of JSON `body` to `path`.
    pub async fn post_json(
        &mut self,
        path: &str,
        body: &Value,
        step: &str,
    ) -> Result<Answer, Stop> {
        let url = self.url_of(path, &[]);
        self.ask(Ask {
            method: Method::POST,
            url,
            body: Some(body.to_string()),
            step,
        })
        .await
    }

    /// Pre-checks `url` against the transport's egress guard when the token endpoint lives on a
    /// different host than the tenant API server (Workspace ONE OAuth), preventing outbound token
    /// calls for disallowed tenant servers (#16094).
    async fn check_target_allowed(&self, url: &str, step: &str) -> Result<(), Stop> {
        let probe = self.request(Method::GET, url, Vec::new());
        if let Err(unsent) = self.transport.check_allowed(&probe).await {
            let message = match &unsent {
                Unsent::Refused(reason) => format!(
                    "OneUptime did not connect to the {} server for the {step}: {reason}",
                    self.settings.provider.title()
                ),
                Unsent::Failed(reason) => format!(
                    "{} {step} did not complete: {reason}",
                    self.settings.provider.title()
                ),
            };
            let kind = match unsent {
                Unsent::Refused(_) => FailureKind::Settings,
                Unsent::Failed(_) => FailureKind::Unavailable,
            };
            return Err(Failure::new(kind, self.redact(&message)).into());
        }
        Ok(())
    }

    /// The address a next page is at, resolved against the API: `Err` when it is outside it.
    pub fn next_page(&self, next: &str, step: &str) -> Result<String, Failure> {
        let address = self
            .base
            .join(next.trim())
            .map(|url| url.to_string())
            .unwrap_or_default();
        if self.is_allowed(&address) {
            return Ok(address);
        }
        let whose = match self.settings.provider {
            Provider::Esper => "Esper's".to_string(),
            _ => "Microsoft Graph's".to_string(),
        };
        Err(Failure::new(
            FailureKind::Other,
            format!(
                "{whose} {step} gave a next page outside {}; it was not read.",
                self.bounds()
            ),
        ))
    }

    /// `getUrl`, `requestUrl`: the answer, redirects within the API followed, a lapsed sign-in
    /// renewed once, rate limits waited out and a server error tried again.
    async fn ask(&mut self, ask: Ask<'_>) -> Result<Answer, Stop> {
        let step = ask.step;
        let mut url = ask.url.clone();
        let (mut redirects, mut rate_limit_retries, mut server_error_retries) = (0, 0, 0);
        let mut is_sign_in_renewed = false;
        loop {
            if !self.is_allowed(&url) {
                let whose = match self.settings.provider {
                    Provider::Esper => "Esper's".to_string(),
                    Provider::Intune => "Microsoft Graph's".to_string(),
                    provider => format!("The {} server's", provider.title()),
                };
                return Err(Failure::new(
                    FailureKind::Other,
                    format!(
                        "{whose} {step} pointed OneUptime to an address outside {}; nothing was sent there.",
                        self.bounds()
                    ),
                )
                .into());
            }
            if self.settings.provider == Provider::WorkspaceOne {
                self.check_target_allowed(&url, step).await?;
            }
            let accept = match self.settings.provider {
                Provider::WorkspaceOne => "application/json;version=1",
                _ => "application/json",
            };
            let mut headers = vec![("accept", accept.to_string())];
            if ask.body.is_some() {
                headers.push(("content-type", "application/json".to_string()));
            }
            headers.extend(self.authorize().await?);
            let request = Request {
                body: ask.body.clone(),
                ..self.request(ask.method.clone(), &url, headers)
            };
            let answer = self.send(step, || request.clone()).await?;
            let status = answer.status;
            if answer.is_success() {
                return Ok(answer);
            }
            if (300..400).contains(&status) {
                let next = answer
                    .header("location")
                    .filter(|_| redirects < MAX_REDIRECTS && ask.method == Method::GET)
                    .and_then(|location| Url::parse(&url).ok()?.join(location).ok());
                let Some(next) = next else {
                    return Err(Failure {
                        kind: FailureKind::Other,
                        ..Failure::of_status(status, format!(
                            "{} answered the {step} with a redirect OneUptime could not follow (HTTP {status}).",
                            self.who()
                        ))
                    }
                    .into());
                };
                redirects += 1;
                url = next.to_string();
                continue;
            }
            if status == 401 && !is_sign_in_renewed && self.token.take().is_some() {
                is_sign_in_renewed = true;
                continue;
            }
            let said = self.said(&answer);
            if status == 429 {
                self.was_rate_limited = true;
                self.pacer.requests_per_second =
                    (self.pacer.requests_per_second / 2.0).max(self.pacer.slowest);
                let retry_after = retry_after_seconds(answer.header("retry-after"), Utc::now());
                let is_quota = self.settings.provider == Provider::WorkspaceOne
                    && said.to_lowercase().contains("quota");
                if rate_limit_retries >= MAX_RATE_LIMIT_RETRIES
                    || retry_after.is_some_and(|seconds| seconds > MAX_RETRY_AFTER_SECONDS)
                    || is_quota
                {
                    let asked = format!(
                        "{} asked OneUptime to slow down (HTTP 429) on the {step}",
                        self.who()
                    );
                    let message = match self.settings.provider {
                        Provider::Esper => format!(
                            "{asked}: the tenant's API is busy with other requests too. {said}"
                        ),
                        Provider::Intune => format!(
                            "{asked}: the tenant's Intune API is busy with other requests too. {said}"
                        ),
                        _ => format!("{asked}. {said}"),
                    };
                    return Err(Failure::of_status(status, self.redact(message.trim())).into());
                }
                rate_limit_retries += 1;
                match retry_after {
                    Some(seconds) => self.pacer.pause(Duration::from_secs_f64(seconds)).await,
                    None => self.pacer.back_off(rate_limit_retries).await,
                }
                continue;
            }
            if status >= 500 && server_error_retries < MAX_SERVER_ERROR_RETRIES {
                server_error_retries += 1;
                self.pacer.back_off(server_error_retries).await;
                continue;
            }
            return Err(self.refusal(status, &said, step).into());
        }
    }

    /// What the service said went wrong (`readEsperError`, `readGraphError`,
    /// `readWorkspaceOneError`, `readSotiError`).
    fn said(&self, answer: &Answer) -> String {
        let empty = Map::new();
        let body = answer
            .json
            .as_ref()
            .and_then(Value::as_object)
            .unwrap_or(&empty);
        let whole = || super::device::clean(&answer.text, LONG_TEXT);
        match self.settings.provider {
            Provider::Esper => {
                let mut parts: Vec<&str> = Vec::new();
                let texts = ["message", "detail", "error"]
                    .iter()
                    .filter_map(|key| body.get(*key)?.as_str());
                let errors = body
                    .get("errors")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str);
                for part in texts.chain(errors).map(str::trim) {
                    if !part.is_empty() && !parts.contains(&part) {
                        parts.push(part);
                    }
                }
                let said = if parts.is_empty() {
                    answer.text.trim().to_string()
                } else {
                    parts.join(" ")
                };
                substring_utf16(&said, LONG_TEXT).to_string()
            }
            Provider::Intune => {
                let error = body.get("error").and_then(Value::as_object);
                let of = |key: &str| {
                    error
                        .and_then(|error| error.get(key))
                        .and_then(Value::as_str)
                        .unwrap_or("")
                };
                let message = match of("message") {
                    "" => first_lines(&answer.text),
                    message => first_lines(message),
                };
                [of("code").to_string(), message]
                    .into_iter()
                    .filter(|part| !part.is_empty())
                    .collect::<Vec<_>>()
                    .join(": ")
            }
            Provider::WorkspaceOne => {
                let message = body.get("message").or_else(|| body.get("Message"));
                let mut said = match message {
                    Some(Value::Object(message)) => {
                        super::device::clean(&Value::Object(message.clone()).to_string(), LONG_TEXT)
                    }
                    message => text(message, LONG_TEXT),
                };
                if said.is_empty() {
                    said = whole();
                }
                let code =
                    super::device::number(body.get("errorCode").or_else(|| body.get("ErrorCode")));
                match code {
                    Some(code) if !said.is_empty() => format!("{said} (error code {code})"),
                    _ => said,
                }
            }
            Provider::Soti => {
                let message = text(
                    body.get("Message").or_else(|| body.get("message")),
                    LONG_TEXT,
                );
                let detail = text(
                    body.get("Data")
                        .and_then(Value::as_array)
                        .and_then(|data| data.first()),
                    LONG_TEXT,
                );
                let error = short(body.get("error"));
                let description = text(body.get("error_description"), LONG_TEXT);
                if !message.is_empty() {
                    if detail.is_empty() || detail == message {
                        message
                    } else {
                        format!("{message} {detail}")
                    }
                } else if !error.is_empty() {
                    if description.is_empty() {
                        error
                    } else {
                        format!("{error}: {description}")
                    }
                } else {
                    whole()
                }
            }
        }
    }

    /// The failure an answer is (`graphFailure`, `failure`).
    fn refusal(&self, status: u16, said: &str, step: &str) -> Failure {
        let answered = format!("{} answered the {step} with HTTP {status}", self.who());
        let mut kind = kind_of_status(status);
        let mut hint = String::new();
        let lower = said.to_lowercase();
        match (self.settings.provider, status) {
            (Provider::Intune, 403) => {
                hint = format!("The app registration needs the application permission {INTUNE_READ_PERMISSION} on Microsoft Graph, with admin consent.");
            }
            (Provider::Intune, 400) if lower.contains("not applicable to target tenant") => {
                kind = FailureKind::Settings;
                hint = "The tenant may have no Intune license.".to_string();
            }
            (Provider::WorkspaceOne, 403) => {
                hint = "Give OneUptime's admin role the permissions API > REST: Devices and Apps, Read, at the organization group whose devices it reads.".to_string();
            }
            (Provider::WorkspaceOne, 400)
                if lower.contains("organization group") && lower.contains("access") =>
            {
                kind = FailureKind::Permission;
                hint = "Make the OAuth client, or the administrator, at the organization group whose devices OneUptime reads.".to_string();
            }
            (Provider::Soti, 403) => {
                hint = "Give the MobiControl user the permissions Web Console Access and View Installed Applications, and View Groups on the device groups to read.".to_string();
            }
            _ => {}
        }
        let message = if self.settings.provider == Provider::Esper {
            let said = if said.is_empty() {
                "no reason given"
            } else {
                said
            };
            format!("{answered}: {said}")
        } else {
            let said = if said.is_empty() {
                String::new()
            } else {
                format!(": {said}")
            };
            let is_sentence =
                self.settings.provider != Provider::Intune && said.ends_with(['.', '?', '!']);
            let stop = if is_sentence { "" } else { "." };
            let hint = if hint.is_empty() {
                hint
            } else {
                format!(" {hint}")
            };
            format!("{answered}{said}{stop}{hint}")
        };
        Failure {
            message: self.redact(&message),
            kind,
            status: Some(status),
        }
    }
}

/// `firstLines`: Entra's and Graph's messages go on with trace ids.
fn first_lines(text: &str) -> String {
    let line = text.lines().next().unwrap_or("");
    let line = line.split(" Trace ID:").next().unwrap_or("");
    substring_utf16(line.trim(), 400).to_string()
}

/// `RetryAfter.parseSeconds`: seconds, or a date.
fn retry_after_seconds(value: Option<&str>, now: DateTime<Utc>) -> Option<f64> {
    let text = value?.trim();
    if let Ok(seconds) = text.parse::<f64>() {
        return (seconds.is_finite() && seconds >= 0.0).then_some(seconds);
    }
    let at = DateTime::parse_from_rfc2822(text).ok()?.with_timezone(&Utc);
    Some((at - now).num_milliseconds().max(0) as f64 / 1000.0)
}

/// `readTokenError`, `readWorkspaceOneTokenError`, `readSotiTokenError`: how a refused sign-in
/// is sorted, what to do about it, and what was said.
fn read_token_error(provider: Provider, answer: &Answer) -> (FailureKind, &'static str, String) {
    let body = super::device::object(answer.json.as_ref());
    let of = |key: &str| body.get(key).and_then(Value::as_str).unwrap_or("");
    let (error, description) = (of("error"), first_lines(of("error_description")));
    let status = answer.status;
    let is_client_refused = matches!(error, "invalid_client" | "unauthorized_client");
    let joined = [error.to_string(), description.clone()]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(": ");
    let plain = || first_lines(&answer.text);
    match provider {
        Provider::Soti => {
            let said = if joined.is_empty() { plain() } else { joined };
            if is_client_refused {
                return (
                    FailureKind::Authentication,
                    "MobiControl refused the API client's ID or secret.",
                    said,
                );
            }
            match (error, status) {
                ("invalid_grant", _) => (
                    FailureKind::Authentication,
                    "MobiControl refused the user's username or password, or the user may not sign in to the web console.",
                    said,
                ),
                (_, 429) => (
                    FailureKind::RateLimited,
                    "MobiControl asked OneUptime to slow down.",
                    said,
                ),
                (_, 404) => (
                    FailureKind::Settings,
                    "No MobiControl API answered at this address.",
                    said,
                ),
                _ => (kind_of_status(status), "", said),
            }
        }
        Provider::WorkspaceOne => {
            if is_client_refused || status == 401 {
                return (
                    FailureKind::Authentication,
                    "The token service refused the OAuth client's ID or secret, or the client is in another region.",
                    joined,
                );
            }
            match status {
                429 => (
                    FailureKind::RateLimited,
                    "The token service asked OneUptime to slow down.",
                    joined,
                ),
                404 => (
                    FailureKind::Settings,
                    "No token service answered at this region's address.",
                    joined,
                ),
                _ => {
                    let said = if joined.is_empty() { plain() } else { joined };
                    (kind_of_status(status), "", said)
                }
            }
        }
        Provider::Intune | Provider::Esper => {
            let codes: Vec<i64> = body
                .get("error_codes")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|code| super::device::number(Some(code)))
                .map(|code| code as i64)
                .collect();
            let said = if of("error_description").is_empty() {
                plain()
            } else {
                description
            };
            let has = |wanted: &[i64]| wanted.iter().any(|code| codes.contains(code));
            if has(&[7_000_215, 7_000_222]) {
                return (
                    FailureKind::Authentication,
                    "Microsoft Entra refused the client secret: it is wrong, has expired, or is another app registration's.",
                    said,
                );
            }
            if has(&[700_016]) {
                return (
                    FailureKind::Settings,
                    "Microsoft Entra has no app registration with this Application (client) ID in the tenant.",
                    said,
                );
            }
            if has(&[90_002, 900_023]) {
                return (
                    FailureKind::Settings,
                    "Microsoft Entra has no such tenant in this cloud.",
                    said,
                );
            }
            if is_client_refused {
                return (
                    FailureKind::Authentication,
                    "Microsoft Entra refused the app registration's credentials.",
                    said,
                );
            }
            if status == 429 {
                return (
                    FailureKind::RateLimited,
                    "Microsoft Entra asked OneUptime to slow down.",
                    said,
                );
            }
            (kind_of_status(status), "", said)
        }
    }
}
