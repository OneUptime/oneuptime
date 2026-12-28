//! Cloudflare's API as this connection reads it (`CloudflareClient.ts`): an API token, sent as a
//! bearer token, for two APIs.
//!
//! - The REST API says whether the token is active and which zones it reads, each with its
//!   account and plan (`Zone > Zone > Read`).
//! - The GraphQL Analytics API holds the firewall events (`Zone > Analytics > Read`): the
//!   `firewallEventsAdaptive` dataset of each zone, and its settings, which say what the zone's
//!   plan allows. It has no cursors: a page after the first is the rows after the last one read,
//!   by the sort order. An answer of 200 can hold errors, so the body is always read for them.
//!
//! Limits (<https://developers.cloudflare.com/fundamentals/api/reference/limits/>): 1,200 REST
//! requests and 300 GraphQL queries in five minutes. A short wait is waited out ([`Retry`]); a
//! longer one ends the read, for the next poll to go on from.

use crate::redaction::{redact_text, safe_body, scrub};
use crate::retry::{retry_after, with_attempts, Passing, Retry};
use crate::transport::{ConnectorTransport, HttpRequest, HttpResponse};
use crate::ConnectorError;
use http::Method;
use ou_security::log_parsers::helpers::{read_number, read_string};
use ou_security::log_parsers::js::{js_prefix, js_trim};
use ou_security::log_parsers::json::{JsObject, JsValue};
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use url::Url;

/// Cloudflare v4 REST API base URL.
pub const API: &str = "https://api.cloudflare.com/client/v4";
const TOKEN_STEP: &str = "Cloudflare API token check";
const ZONES_STEP: &str = "Cloudflare zones request";
pub(super) const ANALYTICS_STEP: &str = "Cloudflare GraphQL Analytics request";
const LISTS_STEP: &str = "Cloudflare lists request";
const RULES_STEP: &str = "Cloudflare custom rules request";
const ACCESS_RULES_STEP: &str = "Cloudflare IP Access Rules request";
/// Cloudflare ruleset phase for zone custom firewall rules.
pub const CUSTOM_RULES_PHASE: &str = "http_request_firewall_custom";

const ZONES_PER_PAGE: &str = "50";
/// What the GraphQL API asks to wait when its budget is spent.
const GRAPHQL_BUDGET_WAIT: Duration = Duration::from_secs(5 * 60);
/// What Cloudflare answers a token it does not know or cannot read.
const INVALID_TOKEN_CODES: [f64; 4] = [1000.0, 6003.0, 6100.0, 6111.0];
const MAX_QUOTED_LENGTH: usize = 500;
const MAX_UNRECOGNIZED_LENGTH: usize = 300;

/// Why Cloudflare could not be read, by what there is to do about it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FailureKind {
    InvalidToken,
    MissingPermission,
    RateLimited,
    Unavailable,
    Unreachable,
    BadRequest,
    NotFound,
    Busy,
    LimitReached,
    Other,
}

/// A read that failed. Its error is boxed: a failure is handed back by every request.
#[derive(Debug)]
pub(super) struct Failure {
    pub error: Box<ConnectorError>,
    pub kind: FailureKind,
    /// The HTTP status, or 0 when nothing answered.
    pub status: u16,
    /// Cloudflare's numeric error codes, where present.
    pub codes: Vec<u64>,
    /// How long Cloudflare asked to wait.
    pub wait: Option<Duration>,
    /// The zones it named as ones the token may not read.
    pub refused_zones: Vec<String>,
}

impl Failure {
    pub(super) fn new(kind: FailureKind, said: impl AsRef<str>) -> Self {
        Self {
            error: Box::new(ConnectorError::new(said)),
            kind,
            status: 0,
            codes: Vec::new(),
            wait: None,
            refused_zones: Vec::new(),
        }
    }

    fn with_status(mut self, status: u16) -> Self {
        self.status = status;
        self.error = Box::new(self.error.with_status(status));
        self
    }
}

/// A zone the token reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Zone {
    pub id: String,
    pub name: String,
    pub status: String,
    pub account_id: String,
    pub account_name: String,
    plan_name: String,
    pub plan_legacy_id: String,
}

/// One of an account's IP/custom lists (`CloudflareList`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct CloudflareList {
    pub id: String,
    pub name: String,
    pub description: String,
    pub num_items: u64,
}

/// One rule of a zone's custom ruleset (`CloudflareRule`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct CloudflareRule {
    pub id: String,
    pub r#ref: String,
    pub action: String,
    pub expression: String,
    pub enabled: bool,
}

/// A zone's custom rules entrypoint ruleset (`CloudflareRuleset`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct CloudflareRuleset {
    pub id: String,
    pub rules: Vec<CloudflareRule>,
}

/// What a write-permission probe asks Cloudflare without writing (`probeWriteAccess`).
#[derive(Debug, Clone, Copy)]
pub(super) enum WriteProbe<'a> {
    Lists {
        account_id: &'a str,
    },
    Rules {
        zone_id: &'a str,
        ruleset_id: Option<&'a str>,
    },
    AccessRules {
        account_id: &'a str,
    },
}

/// Outcome of a write-permission probe (`CloudflareWriteAccess`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum WriteAccess {
    Granted,
    Missing,
}

impl Zone {
    fn read(value: &JsValue) -> Option<Self> {
        let zone = value.as_object()?;
        let text = |path: &str| js_trim(&read_string(zone, path)).to_owned();
        let read = Self {
            id: text("id"),
            name: text("name"),
            status: text("status").to_lowercase(),
            account_id: text("account.id"),
            account_name: text("account.name"),
            plan_name: text("plan.name"),
            plan_legacy_id: text("plan.legacy_id").to_lowercase(),
        };
        (!read.id.is_empty() && !read.name.is_empty()).then_some(read)
    }

    /// Its plan as Cloudflare's pricing page names it: `Business Website` is Business.
    pub(super) fn plan(&self) -> &str {
        match self.plan_legacy_id.as_str() {
            "free" => "Free",
            "pro" => "Pro",
            "business" => "Business",
            "enterprise" => "Enterprise",
            _ => {
                let name = &self.plan_name;
                let kept = name.len().saturating_sub("website".len());
                match name.get(kept..) {
                    Some(last) if last.eq_ignore_ascii_case("website") => {
                        name.get(..kept).map_or("", js_trim)
                    }
                    _ => name,
                }
            }
        }
    }
}

/// Whether the token is good, and until when.
pub(super) struct TokenStatus {
    pub status: String,
    pub expires_on: Option<String>,
    /// Whose it is: a user's, or the account's own.
    pub owner: &'static str,
}

pub(super) struct CloudflareClient {
    token: String,
    transport: Arc<dyn ConnectorTransport>,
    timeout: Duration,
    retry: Retry,
    request_count: AtomicU64,
}

impl fmt::Debug for CloudflareClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CloudflareClient").finish_non_exhaustive()
    }
}

/// The errors of an answer's body: their messages, and their codes where they have one.
fn errors_of(response: &HttpResponse) -> Vec<(String, Option<f64>)> {
    let Some(JsValue::Array(errors)) = response.json_object().and_then(|body| body.get("errors"))
    else {
        return Vec::new();
    };
    errors
        .iter()
        .map(|error| match error.as_object() {
            Some(error) => (
                js_trim(&read_string(error, "message")).to_owned(),
                read_number(error, "code"),
            ),
            None => (error.as_str().unwrap_or_default().to_owned(), None),
        })
        .collect()
}

fn says(message: &str, words: &[&str]) -> bool {
    let message = message.to_lowercase();
    words.iter().any(|words| message.contains(words))
}

fn is_rate_limit(message: &str) -> bool {
    says(
        message,
        &[
            "rate limiter budget depleted",
            "rate limit",
            "too many requests",
            "too many nodes, zones and accounts",
        ],
    )
}

fn is_busy(message: &str) -> bool {
    says(
        message,
        &[
            "too many queries in progress",
            "unable to execute query",
            "please try again later",
        ],
    )
}

fn is_refusal(message: &str) -> bool {
    says(
        message,
        &[
            "not authorized",
            "does not have access",
            "access denied",
            "forbidden",
        ],
    )
}

fn is_unknown_token(message: &str) -> bool {
    message.eq_ignore_ascii_case("unauthorized") || says(message, &["authentication"])
}

/// Whether a Cloudflare error message indicates a concurrent pending bulk/list operation.
pub fn is_busy_error_message(message: &str) -> bool {
    let lower = message.to_lowercase();
    (lower.contains("pending") || lower.contains("outstanding") || lower.contains("in progress"))
        && (lower.contains("operation") || lower.contains("bulk"))
}

fn is_busy_answer(response: &HttpResponse) -> bool {
    if !matches!(response.status, 400 | 409) {
        return false;
    }
    errors_of(response)
        .iter()
        .any(|(message, _)| is_busy_error_message(message))
}

/// Whether a Cloudflare error message indicates a plan/account quota limit (not a rate limit).
pub fn is_limit_message(message: &str) -> bool {
    let lower = message.to_lowercase();
    !lower.contains("rate limit")
        && (lower.contains("exceed")
            || lower.contains("maximum number")
            || lower.contains("quota")
            || lower.contains("limit reached")
            || lower.contains("too many lists")
            || lower.contains("too many items")
            || lower.contains("too many rules"))
}

/// Whether an answer may pass (`classifyCloudflareAnswer`).
fn passing(response: &HttpResponse) -> Option<Passing> {
    if response.status == 429 || is_busy_answer(response) {
        return Some(Passing::Throttled(None));
    }
    if matches!(response.status, 502..=504) {
        return Some(Passing::Unavailable);
    }
    let errors = errors_of(response);
    if errors.iter().any(|(said, _)| is_rate_limit(said)) {
        Some(Passing::Throttled(Some(GRAPHQL_BUDGET_WAIT)))
    } else if errors.iter().any(|(said, _)| is_busy(said)) {
        Some(Passing::Unavailable)
    } else {
        None
    }
}

/// Passing verdicts safe for a non-idempotent POST (only when Cloudflare turned it away before
/// doing anything: 429 or a busy bulk operation).
fn passing_post(response: &HttpResponse) -> Option<Passing> {
    if response.status == 429 || is_busy_answer(response) {
        Some(Passing::Throttled(None))
    } else {
        None
    }
}

fn encode_segment(segment: &str) -> String {
    url::form_urlencoded::byte_serialize(segment.as_bytes()).collect()
}

/// The zones a message names.
fn zones_named(message: &str) -> impl Iterator<Item = String> + '_ {
    message
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .filter(|word| word.len() == 32 && word.bytes().all(|b| b.is_ascii_hexdigit()))
        .map(str::to_lowercase)
}

impl CloudflareClient {
    /// A client that signs in with `token`.
    pub(super) fn new(
        token: String,
        transport: Arc<dyn ConnectorTransport>,
        timeout: Duration,
    ) -> Self {
        Self {
            token,
            transport,
            timeout,
            retry: Retry::default(),
            request_count: AtomicU64::new(0),
        }
    }

    /// Requests sent, the ones asked again counted each time.
    pub(super) fn request_count(&self) -> u64 {
        self.request_count.load(Ordering::Relaxed)
    }

    async fn send(&self, step: &str, request: HttpRequest) -> Result<(HttpResponse, u32), Failure> {
        self.send_with(step, request, passing).await
    }

    async fn send_with(
        &self,
        step: &str,
        request: HttpRequest,
        verdict: fn(&HttpResponse) -> Option<Passing>,
    ) -> Result<(HttpResponse, u32), Failure> {
        let request = request
            .header("Authorization", format!("Bearer {}", self.token))
            .header("Accept", "application/json");
        let asking = || {
            self.request_count.fetch_add(1, Ordering::Relaxed);
        };
        self.retry
            .send(self.transport.as_ref(), &request, verdict, asking)
            .await
            .map_err(|failed| {
                let why = self.safe(&failed.to_string());
                let said = format!("{step} did not complete: {why}");
                Failure::new(FailureKind::Unreachable, said)
            })
    }

    /// `text` without what reads as a credential, and without the token.
    fn safe(&self, text: &str) -> String {
        scrub(&redact_text(text), &[&self.token])
    }

    /// What an answer's errors say, else its body.
    fn said(&self, errors: &[(String, Option<f64>)], response: &HttpResponse) -> String {
        let said: Vec<String> = errors
            .iter()
            .filter(|(message, _)| !message.is_empty())
            .map(|(message, code)| match code {
                Some(code) => format!("{message} ({code})"),
                None => message.clone(),
            })
            .collect();
        if !said.is_empty() {
            return self.safe(&said.join("; "));
        }
        match safe_body(response, &[&self.token]).as_str() {
            "" => "no error message".to_owned(),
            body => js_prefix(body, MAX_UNRECOGNIZED_LENGTH).to_owned(),
        }
    }

    pub(super) fn unrecognized(&self, step: &str, response: &HttpResponse) -> Failure {
        let body = match response.body_json {
            Some(_) => {
                let body = safe_body(response, &[&self.token]);
                js_prefix(&body, MAX_UNRECOGNIZED_LENGTH).to_owned()
            }
            None => "a body that is not JSON".to_owned(),
        };
        let said = format!("{step} returned an unrecognized response: {body}");
        Failure::new(FailureKind::Other, said).with_status(response.status)
    }

    async fn rest(&self, step: &str, url: &str) -> Result<HttpResponse, Failure> {
        self.rest_method(Method::GET, step, url, None).await
    }

    async fn rest_method(
        &self,
        method: Method,
        step: &str,
        url: &str,
        body: Option<String>,
    ) -> Result<HttpResponse, Failure> {
        let is_post = method == Method::POST;
        let mut request = HttpRequest::new(method, url, self.timeout);
        if let Some(body) = body {
            request = request.json(body);
        }
        let verdict = if is_post { passing_post } else { passing };
        let (response, attempts) = self.send_with(step, request, verdict).await?;
        let body = response.json_object();
        if response.is_success() {
            return match body {
                None => Err(self.unrecognized(step, &response)),
                Some(body) if body.get("success") == Some(&JsValue::Bool(false)) => {
                    Err(self.rest_failure(step, &response, attempts))
                }
                Some(_) => Ok(response),
            };
        }
        Err(self.rest_failure(step, &response, attempts))
    }

    fn rest_failure(&self, step: &str, response: &HttpResponse, attempts: u32) -> Failure {
        let errors = errors_of(response);
        let status = response.status;
        let codes: Vec<u64> = errors
            .iter()
            .filter_map(|(_, code)| {
                code.filter(|c| c.is_finite() && *c >= 0.0)
                    .map(|c| c as u64)
            })
            .collect();
        let has_limit = errors.iter().any(|(message, _)| is_limit_message(message));
        let kind = if status == 429 {
            FailureKind::RateLimited
        } else if status >= 500 {
            FailureKind::Unavailable
        } else if is_busy_answer(response) {
            FailureKind::Busy
        } else if status == 401
            || errors
                .iter()
                .any(|(_, code)| code.is_some_and(|code| INVALID_TOKEN_CODES.contains(&code)))
        {
            FailureKind::InvalidToken
        } else if status == 403 && !has_limit {
            FailureKind::MissingPermission
        } else if status == 404 {
            FailureKind::NotFound
        } else if has_limit {
            FailureKind::LimitReached
        } else {
            FailureKind::BadRequest
        };
        let said = format!(
            "{step} failed (HTTP {status}): {}.",
            self.said(&errors, response)
        );
        Failure {
            codes,
            wait: retry_after(response),
            ..Failure::new(kind, with_attempts(said, attempts)).with_status(status)
        }
    }

    /// Asks the GraphQL Analytics API `query`, and hands back the zones it answers with.
    pub(super) async fn zones_of(
        &self,
        query: &str,
        variables: &serde_json::Value,
    ) -> Result<Vec<JsObject>, Failure> {
        let body = serde_json::json!({ "query": query, "variables": variables });
        let request = HttpRequest::new(Method::POST, format!("{API}/graphql"), self.timeout)
            .json(body.to_string());
        let (response, attempts) = self.send(ANALYTICS_STEP, request).await?;
        let errors = errors_of(&response);
        if !response.is_success() || errors.iter().any(|(message, _)| !message.is_empty()) {
            return Err(self.graphql_failure(&response, &errors, attempts));
        }
        let Some(data) = response
            .json_object()
            .and_then(|body| body.get("data")?.as_object())
        else {
            return Err(self.unrecognized(ANALYTICS_STEP, &response));
        };
        let zones = data
            .get("viewer")
            .and_then(JsValue::as_object)
            .and_then(|viewer| viewer.get("zones"));
        Ok(match zones {
            Some(JsValue::Array(zones)) => zones
                .iter()
                .filter_map(|zone| zone.as_object().cloned())
                .collect(),
            _ => Vec::new(),
        })
    }

    fn graphql_failure(
        &self,
        response: &HttpResponse,
        errors: &[(String, Option<f64>)],
        attempts: u32,
    ) -> Failure {
        let status = response.status;
        let any = |is: fn(&str) -> bool| errors.iter().any(|(said, _)| is(said));
        let kind = if status == 429 || any(is_rate_limit) {
            FailureKind::RateLimited
        } else if status >= 500 || any(is_busy) {
            FailureKind::Unavailable
        } else if status == 403 || any(is_refusal) {
            FailureKind::MissingPermission
        } else if status == 401 || any(is_unknown_token) {
            FailureKind::InvalidToken
        } else {
            FailureKind::Other
        };
        let mut refused_zones: Vec<String> = Vec::new();
        for (message, _) in errors.iter().filter(|(said, _)| is_refusal(said)) {
            for zone in zones_named(message) {
                if !refused_zones.contains(&zone) {
                    refused_zones.push(zone);
                }
            }
        }
        // GraphQL's codes are in its own words, if anywhere.
        let messages: Vec<_> = errors
            .iter()
            .map(|(said, _)| (said.clone(), None))
            .collect();
        let said = self.said(&messages, response);
        let said = format!(
            "{ANALYTICS_STEP} failed (HTTP {status}): {}.",
            js_prefix(&said, MAX_QUOTED_LENGTH)
        );
        Failure {
            wait: (kind == FailureKind::RateLimited)
                .then(|| {
                    retry_after(response).or(any(is_rate_limit).then_some(GRAPHQL_BUDGET_WAIT))
                })
                .flatten(),
            refused_zones,
            ..Failure::new(kind, with_attempts(said, attempts)).with_status(status)
        }
    }

    async fn token_status(&self, path: &str, owner: &'static str) -> Result<TokenStatus, Failure> {
        let response = self.rest(TOKEN_STEP, &format!("{API}{path}")).await?;
        let result = response
            .json_object()
            .and_then(|body| body.get("result")?.as_object());
        let text = |key: &str| {
            result
                .map(|result| js_trim(&read_string(result, key)).to_owned())
                .unwrap_or_default()
        };
        let status = text("status").to_lowercase();
        if status.is_empty() {
            return Err(self.unrecognized(TOKEN_STEP, &response));
        }
        Ok(TokenStatus {
            status,
            expires_on: Some(text("expires_on")).filter(|at| !at.is_empty()),
            owner,
        })
    }

    /// Whether the token is active. One that `account` owns is not known where a user's are, so
    /// it is asked for there when the first place refuses it.
    pub(super) async fn verify_token(&self, account: &str) -> Result<TokenStatus, Failure> {
        let refused = match self.token_status("/user/tokens/verify", "user").await {
            Err(refused)
                if matches!(
                    refused.kind,
                    FailureKind::InvalidToken | FailureKind::MissingPermission
                ) && !account.is_empty() =>
            {
                refused
            }
            answered => return answered,
        };
        self.token_status(&format!("/accounts/{account}/tokens/verify"), "account")
            .await
            .map_err(|_| refused)
    }

    /// The zones the token reads, of `account` or of them all, by name; at most `max_pages` of
    /// fifty.
    pub(super) async fn zones(&self, account: &str, max_pages: u64) -> Result<Vec<Zone>, Failure> {
        let mut zones = Vec::new();
        let (mut page, mut pages) = (1, 1);
        while page <= pages && page <= max_pages {
            let number = page.to_string();
            let mut query = vec![
                ("page", number.as_str()),
                ("per_page", ZONES_PER_PAGE),
                ("order", "name"),
                ("direction", "asc"),
            ];
            if !account.is_empty() {
                query.push(("account.id", account));
            }
            let url = Url::parse_with_params(&format!("{API}/zones"), query)
                .map_err(|error| Failure::new(FailureKind::Other, error.to_string()))?;
            let response = self.rest(ZONES_STEP, url.as_str()).await?;
            let body = response.json_object();
            let Some(JsValue::Array(found)) = body.and_then(|body| body.get("result")) else {
                return Err(self.unrecognized(ZONES_STEP, &response));
            };
            zones.extend(found.iter().filter_map(Zone::read));
            pages = body
                .and_then(|body| read_number(body, "result_info.total_pages"))
                .map_or(1, |pages| pages.max(1.0) as u64);
            page += 1;
        }
        Ok(zones)
    }

    /// The account's lists, of every kind (`CloudflareClient.listLists`).
    pub(super) async fn list_lists(
        &self,
        account_id: &str,
    ) -> Result<Vec<CloudflareList>, Failure> {
        let url = format!("{API}/accounts/{}/rules/lists", encode_segment(account_id));
        let response = self.rest(LISTS_STEP, &url).await?;
        let Some(JsValue::Array(items)) =
            response.json_object().and_then(|body| body.get("result"))
        else {
            return Err(self.unrecognized(LISTS_STEP, &response));
        };
        Ok(items
            .iter()
            .filter_map(|item| {
                let obj = item.as_object()?;
                let id = js_trim(&read_string(obj, "id")).to_owned();
                let name = js_trim(&read_string(obj, "name")).to_owned();
                if id.is_empty() || name.is_empty() {
                    return None;
                }
                Some(CloudflareList {
                    id,
                    name,
                    description: js_trim(&read_string(obj, "description")).to_owned(),
                    num_items: read_number(obj, "num_items")
                        .filter(|n| n.is_finite() && *n >= 0.0)
                        .map_or(0, |n| n as u64),
                })
            })
            .collect())
    }

    /// The zone's entry point of the custom rules phase, or `None` on 404
    /// (`CloudflareClient.getCustomRulesEntrypoint`).
    pub(super) async fn get_custom_rules_entrypoint(
        &self,
        zone_id: &str,
    ) -> Result<Option<CloudflareRuleset>, Failure> {
        let url = format!(
            "{API}/zones/{}/rulesets/phases/{CUSTOM_RULES_PHASE}/entrypoint",
            encode_segment(zone_id)
        );
        let response = match self.rest(RULES_STEP, &url).await {
            Ok(response) => response,
            Err(failure) if failure.kind == FailureKind::NotFound => return Ok(None),
            Err(failure) => return Err(failure),
        };
        let Some(result) = response
            .json_object()
            .and_then(|body| body.get("result")?.as_object())
        else {
            return Err(self.unrecognized(RULES_STEP, &response));
        };
        let id = js_trim(&read_string(result, "id")).to_owned();
        if id.is_empty() {
            return Err(self.unrecognized(RULES_STEP, &response));
        }
        let rules = match result.get("rules") {
            Some(JsValue::Array(items)) => items
                .iter()
                .filter_map(|item| {
                    let obj = item.as_object()?;
                    Some(CloudflareRule {
                        id: js_trim(&read_string(obj, "id")).to_owned(),
                        r#ref: js_trim(&read_string(obj, "ref")).to_owned(),
                        action: js_trim(&read_string(obj, "action")).to_owned(),
                        expression: js_trim(&read_string(obj, "expression")).to_owned(),
                        enabled: obj.get("enabled") != Some(&JsValue::Bool(false)),
                    })
                })
                .collect(),
            _ => Vec::new(),
        };
        Ok(Some(CloudflareRuleset { id, rules }))
    }

    /// Probes whether the token holds a write permission without creating anything
    /// (`CloudflareClient.probeWriteAccess`).
    pub(super) async fn probe_write_access(
        &self,
        probe: WriteProbe<'_>,
    ) -> Result<WriteAccess, Failure> {
        let (url, body, step) = match probe {
            WriteProbe::Lists { account_id } => (
                format!("{API}/accounts/{}/rules/lists", encode_segment(account_id)),
                serde_json::json!({ "name": "", "kind": "ip", "description": "" }),
                LISTS_STEP,
            ),
            WriteProbe::Rules {
                zone_id,
                ruleset_id: Some(ruleset_id),
            } => (
                format!(
                    "{API}/zones/{}/rulesets/{}/rules",
                    encode_segment(zone_id),
                    encode_segment(ruleset_id)
                ),
                serde_json::json!({ "action": "block", "expression": "", "position": { "index": 1 } }),
                RULES_STEP,
            ),
            WriteProbe::Rules {
                zone_id,
                ruleset_id: None,
            } => (
                format!("{API}/zones/{}/rulesets", encode_segment(zone_id)),
                serde_json::json!({
                    "name": "",
                    "kind": "zone",
                    "phase": CUSTOM_RULES_PHASE,
                    "rules": [{ "action": "block", "expression": "" }],
                }),
                RULES_STEP,
            ),
            WriteProbe::AccessRules { account_id } => (
                format!(
                    "{API}/accounts/{}/firewall/access_rules/rules",
                    encode_segment(account_id)
                ),
                serde_json::json!({
                    "mode": "block",
                    "configuration": { "target": "ip", "value": "" },
                    "notes": "",
                }),
                ACCESS_RULES_STEP,
            ),
        };
        match self
            .rest_method(Method::POST, step, &url, Some(body.to_string()))
            .await
        {
            Ok(_) => Ok(WriteAccess::Granted),
            Err(failure)
                if failure.kind == FailureKind::MissingPermission
                    || (failure.status == 401 && failure.codes.contains(&10_000)) =>
            {
                Ok(WriteAccess::Missing)
            }
            Err(failure)
                if matches!(
                    failure.kind,
                    FailureKind::BadRequest | FailureKind::NotFound | FailureKind::LimitReached
                ) =>
            {
                Ok(WriteAccess::Granted)
            }
            Err(failure) => Err(failure),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{answer, timed_out, FakeApi};
    use serde_json::json;
    use std::collections::BTreeMap;

    fn body_contains(req: &HttpRequest, needle: &str) -> bool {
        match &req.body {
            Some(crate::transport::HttpBody::Text(text)) => text.contains(needle),
            Some(crate::transport::HttpBody::Form(fields)) => fields
                .iter()
                .any(|(k, v)| k.contains(needle) || v.contains(needle)),
            None => false,
        }
    }

    #[tokio::test]
    async fn cloudflare_client_covers_graphql_errors_invalid_token_and_probes() {
        let api = FakeApi::new(|req, _| {
            if req.url.contains("/user/tokens/verify") {
                return Ok(answer(
                    401,
                    &json!({ "success": false, "errors": [{ "code": 6003, "message": "Invalid token" }] }),
                ));
            }
            if req.url.contains("/accounts/acct-1/tokens/verify") {
                return Ok(answer(
                    200,
                    &json!({ "success": true, "result": { "status": "active", "expires_on": "2027-01-01T00:00:00Z" } }),
                ));
            }
            if req.url.contains("/graphql") {
                if body_contains(req, "rate_limit") {
                    return Ok(answer(
                        200,
                        &json!({ "errors": [{ "message": "rate limiter budget depleted" }] }),
                    ));
                }
                if body_contains(req, "refused_zone") {
                    return Ok(answer(
                        200,
                        &json!({
                            "errors": [{
                                "message": "not authorized for zone aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
                            }]
                        }),
                    ));
                }
                if body_contains(req, "unauth") {
                    return Ok(answer(
                        200,
                        &json!({ "errors": [{ "message": "unauthorized" }] }),
                    ));
                }
                if body_contains(req, "bad_body") {
                    return Ok(HttpResponse::new(
                        200,
                        "not-json".to_owned(),
                        BTreeMap::new(),
                    ));
                }
                return Ok(answer(
                    200,
                    &json!({ "data": { "viewer": { "zones": [] } } }),
                ));
            }
            if req.url.contains("/rules/lists") && req.method == Method::POST {
                return Ok(answer(
                    400,
                    &json!({ "success": false, "errors": [{ "code": 10001, "message": "bad name" }] }),
                ));
            }
            if req.url.contains("/rulesets/phases/") {
                return Ok(answer(404, &json!({ "success": false, "errors": [] })));
            }
            if req.url.contains("/rulesets/rs-1/rules") {
                return Ok(answer(
                    401,
                    &json!({ "success": false, "errors": [{ "code": 10000, "message": "Authentication error" }] }),
                ));
            }
            if req.url.contains("/access_rules/rules") {
                return Ok(answer(
                    403,
                    &json!({ "success": false, "errors": [{ "code": 9109, "message": "maximum number of rules exceeded" }] }),
                ));
            }
            if req.url.contains("/zones?") {
                return Err(timed_out());
            }
            Ok(answer(
                409,
                &json!({ "success": false, "errors": [{ "message": "pending bulk operation in progress" }] }),
            ))
        });

        let client = CloudflareClient::new("secret-tok".to_owned(), api, Duration::from_secs(5));
        assert!(format!("{client:?}").contains("CloudflareClient"));

        let verified = client.verify_token("acct-1").await;
        assert!(verified.is_ok_and(|t| t.owner == "account" && t.status == "active"));

        let rl = client.zones_of("query rate_limit", &json!({})).await.err();
        assert_eq!(rl.as_ref().map(|f| f.kind), Some(FailureKind::RateLimited));
        assert_eq!(rl.and_then(|f| f.wait), Some(GRAPHQL_BUDGET_WAIT));

        let rz = client
            .zones_of("query refused_zone", &json!({}))
            .await
            .err();
        assert_eq!(
            rz.as_ref().map(|f| f.kind),
            Some(FailureKind::MissingPermission)
        );
        assert_eq!(
            rz.map(|f| f.refused_zones),
            Some(vec!["aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_owned()])
        );

        let ua = client.zones_of("query unauth", &json!({})).await.err();
        assert_eq!(ua.map(|f| f.kind), Some(FailureKind::InvalidToken));

        let bad = client.zones_of("query bad_body", &json!({})).await.err();
        assert_eq!(bad.map(|f| f.kind), Some(FailureKind::Other));

        assert_eq!(
            client.get_custom_rules_entrypoint("z1").await.ok(),
            Some(None)
        );
        assert_eq!(
            client
                .probe_write_access(WriteProbe::Lists { account_id: "a1" })
                .await
                .ok(),
            Some(WriteAccess::Granted)
        );
        assert_eq!(
            client
                .probe_write_access(WriteProbe::Rules {
                    zone_id: "z1",
                    ruleset_id: Some("rs-1"),
                })
                .await
                .ok(),
            Some(WriteAccess::Missing)
        );
        assert_eq!(
            client
                .probe_write_access(WriteProbe::AccessRules { account_id: "a1" })
                .await
                .ok(),
            Some(WriteAccess::Granted)
        );
        assert_eq!(
            client.zones("a1", 1).await.err().map(|f| f.kind),
            Some(FailureKind::Unreachable)
        );
        assert!(client.request_count() > 0);
    }
}
