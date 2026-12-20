//! The Chronicle API, for the detections of one Google SecOps instance (`GoogleSecOpsClient.ts`):
//!
//! - `legacy:legacySearchDetections` lists every rule's detections, by when Google created them or
//!   by when what they found happened, page after page.
//! - `legacy:legacySearchCuratedDetections` is the same for one of Google's own rules, which it
//!   has to be named: a wildcard there is answered with nothing, and no error.
//!   `:countAllCuratedRuleSetDetections` says which of them found anything.
//! - `legacy:legacyFetchAlertsView` streams the alerts of a stretch of detection time, as a JSON
//!   list of chunks with the alerts two levels down. It has no pages: what it left out, it says.
//!
//! An answer none of these gives is an error and never "nothing found", which would move a cursor
//! past what was not read. Every failure opens with what the docs quote: `Google SecOps <step>
//! failed (HTTP <status>): `, `... returned ...`, `... timed out after <n> seconds with no
//! response.`, or `Google token exchange ...` for the sign-in.

use crate::google::{describe_sign_in_failure, ServiceAccount};
use crate::redaction::{is_request_timeout_message, redact_text, safe_body, scrub};
use crate::transport::{ConnectorTransport, HttpRequest, HttpResponse};
use crate::{iso, ConnectorError, FetchWindow};
use chrono::Utc;
use http::Method;
use ou_log_redaction::redact_error_body;
use ou_security::log_parsers::helpers::{read_string, value_as_number};
use ou_security::log_parsers::js::{js_number_to_string, js_string_to_number, js_trim};
use ou_security::log_parsers::json::{self, js_to_string, JsObject, JsValue};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Who a refused sign-in is said of (`GOOGLE_SECOPS_PROVIDER_TITLE`).
const PROVIDER_TITLE: &str = "Google SecOps";
/// OAuth2 scope for Google SecOps / Chronicle API requests.
pub const SCOPE: &str = "https://www.googleapis.com/auth/cloud-platform";
/// A token is not used in the last minute Google gives it.
const TOKEN_SLACK: Duration = Duration::from_secs(60);
/// What a token lasts when Google does not say (`TOKEN_LIFETIME_IN_SECONDS`).
const USUAL_TOKEN_SECONDS: f64 = 3600.0;
/// The most records one request is answered with: the alerts view's ceiling, and a search's page.
pub(super) const PAGE_SIZE: usize = 1000;
/// A page of detections holds the events each matched, and Node read it whole: past the 20 MB
/// every other product's answer is held to, up to what no page of Google's reaches (it cuts its
/// pages by size itself, and says so).
const MAX_RESPONSE_BYTES: usize = 128 * 1024 * 1024;

/// A stream that ended before Google said it was complete is asked for again this many times, as
/// Google's own SDK does, and what the last one had is handed back, saying so.
const STREAM_RETRIES: usize = 2;
const STREAM_RETRY_DELAY: Duration = Duration::from_millis(250);

/// The whole wildcard of a rule search: every revision of every rule.
const ALL_RULES: &str = "-";

/// What a search's answer may hold (`RECOGNIZED_SEARCH_FIELDS`): a quiet window is a bare `{}`.
const SEARCH_FIELDS: [&str; 5] = [
    "detections",
    "curatedDetections",
    "nestedDetectionSamples",
    "nextPageToken",
    "respTooLargeDetectionsTruncated",
];
/// What the curated rule counts' answer may hold (`RECOGNIZED_CURATED_COUNT_FIELDS`).
const CURATED_COUNT_FIELDS: [&str; 2] = ["curatedRuleSetCounts", "curatedRuleCounts"];
/// What a chunk of the alerts view's stream may hold (`RECOGNIZED_CHUNK_FIELDS`); `detections`
/// for a tenant still served the older shape.
const CHUNK_FIELDS: [&str; 13] = [
    "alerts",
    "fieldAggregations",
    "complete",
    "progress",
    "tooManyAlerts",
    "memoryLimitExceeded",
    "validBaselineQuery",
    "validSnapshotQuery",
    "baselineAlertsCount",
    "filteredAlertsCount",
    "queryValidationErrors",
    "runtimeErrors",
    "detections",
];

/// By what a search lists detections (`GoogleSecOpsListBasis`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Basis {
    /// When Google created them: what a poll goes by.
    Created,
    /// When what they found happened.
    Detected,
}

/// A page of a search (`SearchDetectionsResult`).
pub(super) struct SearchPage {
    pub detections: Vec<JsObject>,
    pub next: Option<String>,
    /// Whether Google cut the page for its size, the rest out of a page token's reach.
    pub is_cut: bool,
}

/// What the alerts view answered (`FetchAlertsResult`).
#[derive(Default)]
pub(super) struct AlertsView {
    pub alerts: Vec<JsObject>,
    /// Whether Google said the stream was done.
    pub is_complete: bool,
    /// Whether it left alerts out, for their number or their size.
    pub is_cut: bool,
    /// How many alerts matched, as far as it said, and never fewer than it gave.
    pub matched: f64,
    /// How many matched before any query, as it said.
    pub baseline: f64,
}

/// One curated rule that found something (`CuratedRuleDetectionCount`).
#[derive(Debug, Clone, PartialEq)]
pub(super) struct CuratedRule {
    /// The last part of its name (`ur_...`), the id a curated search takes.
    pub id: String,
    /// How many detections it made.
    pub count: f64,
}

pub(super) struct SecOpsClient {
    account: ServiceAccount,
    base_url: String,
    transport: Arc<dyn ConnectorTransport>,
    timeout: Duration,
    token: Mutex<Option<(String, Instant)>>,
}

impl fmt::Debug for SecOpsClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SecOpsClient")
            .field("base_url", &self.base_url)
            .finish_non_exhaustive()
    }
}

fn error(step: &str, what: &str) -> ConnectorError {
    ConnectorError::new(format!("Google SecOps {step} {what}"))
}

/// `encodeURIComponent`: every byte but the letters, digits and `-_.!~*'()` escaped.
fn encode_uri_component(text: &str) -> String {
    let mut encoded = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte) {
            encoded.push(char::from(byte));
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

/// An object, written as JSON with what reads as a secret taken out of its members
/// (`summarizeErrorObject`).
fn summarized(object: &JsObject) -> String {
    redact_error_body(&json::stringify(&JsValue::Object(object.clone())))
}

/// The error object a value holds, when it holds one.
fn error_in(value: &JsValue) -> Option<&JsObject> {
    match value.as_object()?.get("error")? {
        JsValue::Object(error) => Some(error),
        _ => None,
    }
}

/// The error object of an answer, or of the first chunk of a stream's that has one
/// (`findErrorObject`): a stream puts its error last.
fn error_of(response: &HttpResponse) -> Option<&JsObject> {
    match response.body_json.as_ref()? {
        JsValue::Array(chunks) => chunks.iter().find_map(error_in),
        body => error_in(body),
    }
}

/// Google's `ErrorInfo` of an error: its reason, and what it says of it.
fn reason_of(error: Option<&JsObject>) -> Option<(String, Option<&JsObject>)> {
    let Some(JsValue::Array(details)) = error?.get("details") else {
        return None;
    };
    details
        .iter()
        .filter_map(JsValue::as_object)
        .filter(|detail| read_string(detail, "@type").ends_with("google.rpc.ErrorInfo"))
        .find_map(|detail| {
            let reason = read_string(detail, "reason");
            let said = detail.get("metadata").and_then(JsValue::as_object);
            (!reason.is_empty()).then_some((reason, said))
        })
}

/// What a refusal most likely means, written behind the body it quotes (`describeHttpFailure`).
fn hint(response: &HttpResponse) -> String {
    let found = error_of(response);
    if let Some((reason, said)) = reason_of(found) {
        let said = |key: &str| said.map(|said| read_string(said, key)).unwrap_or_default();
        return match reason.as_str() {
            "CREDENTIALS_MISSING" => "No credential reached Google. The Authorization header was absent or unreadable.".to_owned(),
            "ACCESS_TOKEN_EXPIRED" => "The access token had expired; OneUptime mints a fresh one and retries once, so a repeat means the clock or the key is wrong.".to_owned(),
            "ACCESS_TOKEN_SCOPE_INSUFFICIENT" => "The token was minted without the Chronicle scope. Grant the service account https://www.googleapis.com/auth/cloud-platform or .../auth/chronicle.".to_owned(),
            "IAM_PERMISSION_DENIED" => {
                let permission = match said("permission") {
                    none if none.is_empty() => "the chronicle.legacies read permission for this request".to_owned(),
                    permission => permission,
                };
                let resource = match said("resource") {
                    none if none.is_empty() => "the instance".to_owned(),
                    resource => resource,
                };
                format!("The service account lacks {permission} on {resource}. Grant roles/chronicle.viewer, which includes legacySearchDetections, legacySearchCuratedDetections, countAllCuratedRuleSetDetections and legacyFetchAlertsView (roles/chronicle.admin if Viewer is not enough on this tenant).")
            }
            "SERVICE_DISABLED" => "The Chronicle API is not enabled on the project the instance is bound to. Enable it in the Google Cloud console.".to_owned(),
            "RATE_LIMIT_EXCEEDED" => {
                let of = |before: &str, value: String, after: &str| {
                    if value.is_empty() { value } else { format!("{before}{value}{after}") }
                };
                format!("Google is rate limiting this service account{}{}. Chronicle quota is per user per hour, so one service account shared across connections collides with itself.", of(" on ", said("quota_metric"), ""), of(" (limit ", said("quota_limit"), ")"))
            }
            other => format!("Google reported {other}."),
        };
    }
    let message = match found {
        Some(error) => read_string(error, "message"),
        None => response.body_text.clone(),
    }
    .to_lowercase();
    match response.status {
        400 if message.contains("cannot bind query parameter") || message.contains("unknown name") => "OneUptime sent a query parameter this endpoint does not accept. This is a OneUptime bug, not a credential or permission problem.",
        400 if message.contains("required") || message.contains("missing") => "Chronicle rejected the request for a missing required field. This is a OneUptime bug, not a credential or permission problem.",
        400 => "Chronicle rejected an argument without identifying which one. Verify the instance resource name and region in Google SecOps, and confirm the running OneUptime image includes the latest connector fixes.",
        401 => "Google refused the access token. The service-account key may be revoked, or this host's clock may be skewed.",
        403 => "Either the instance resource name is wrong, or the service account lacks access to it. Grant roles/chronicle.viewer (roles/chronicle.admin if Viewer is not enough on this tenant) — permission is checked before existence, so a wrong instance name usually reads as 403 rather than 404.",
        404 => "The route did not resolve. Check the region prefix: googleapis.com is a DNS wildcard, so a mistyped region answers with a generic 404 rather than an API error.",
        429 => "RESOURCE_EXHAUSTED. Back off before the next poll; Chronicle quota is per user per hour, so one service account shared across connections collides with itself.",
        _ => "",
    }
    .to_owned()
}

/// Whether `id` is one curated rule's: no wildcard, no revision, no path, any of which would ask
/// something else (`CURATED_RULE_ID_REGEX`).
fn is_rule_id(id: &str) -> bool {
    id.starts_with(|first: char| first.is_ascii_alphanumeric())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

/// How long a token Google gave lasts, in seconds; none for one to use once
/// (`readExpiresInSeconds`).
fn lifetime_of(expires_in: Option<&JsValue>) -> Option<f64> {
    let seconds = match expires_in {
        None | Some(JsValue::Null) => USUAL_TOKEN_SECONDS,
        Some(JsValue::String(text)) if text.is_empty() => USUAL_TOKEN_SECONDS,
        Some(JsValue::String(text)) => js_string_to_number(text),
        Some(JsValue::Number(seconds)) => *seconds,
        // Nothing else reads as a time a token lasts past the minute it is not used in.
        Some(_) => f64::NAN,
    };
    (seconds.is_finite() && seconds > 0.0).then_some(seconds)
}

/// What `legacySearchEnterpriseWideIoCs` answered (`GoogleSecOpsIocMatchesResult`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GoogleSecOpsIocMatches {
    /// Each `IoCDiscoveryInfo` object in `matches`.
    pub matches: Vec<Map<String, Value>>,
    /// Whether Google SecOps had more matches in the window than `max_matches`.
    pub more_data_available: bool,
}

/// The base Chronicle API URL for an instance in `region` (`getApiBaseUrl`).
pub fn chronicle_api_base_url(region: &str, instance: &str) -> String {
    let encoded_instance = instance
        .split('/')
        .map(encode_uri_component)
        .collect::<Vec<_>>()
        .join("/");
    format!("https://{region}-chronicle.googleapis.com/v1alpha/{encoded_instance}")
}

/// Extracts Google's `google.rpc.ErrorInfo` reason from an error response body, if present
/// (`errorInfoReason(findErrorObject(bodyText))`).
pub fn extract_error_reason(body_text: &str) -> String {
    let text = js_trim(body_text);
    if text.is_empty() {
        return String::new();
    }
    let Some(root) = json::parse(text) else {
        return String::new();
    };
    let error = match &root {
        JsValue::Array(chunks) => chunks.iter().find_map(error_in),
        body => error_in(body),
    };
    reason_of(error)
        .map(|(reason, _)| reason)
        .unwrap_or_default()
}

impl SecOpsClient {
    /// A client of the instance named `instance` in `region`.
    pub(super) fn new(
        region: &str,
        instance: &str,
        account: ServiceAccount,
        transport: Arc<dyn ConnectorTransport>,
        timeout: Duration,
    ) -> Self {
        Self {
            account,
            base_url: chronicle_api_base_url(region, instance),
            transport,
            timeout,
            token: Mutex::new(None),
        }
    }

    /// Sends `request` for `step`: what got no answer says so, without `secrets`.
    async fn send(
        &self,
        step: &str,
        request: HttpRequest,
        secrets: &[&str],
    ) -> Result<HttpResponse, ConnectorError> {
        let timeout = request.timeout;
        self.transport.send(request).await.map_err(|failed| {
            if is_request_timeout_message(&failed.message) {
                let seconds = (timeout.as_secs_f64()).round().max(1.0);
                return error(
                    step,
                    &format!(
                        "timed out after {} seconds with no response.",
                        js_number_to_string(seconds)
                    ),
                );
            }
            let why = scrub(&redact_text(&failed.to_string()), secrets);
            error(step, &format!("did not complete: {why}"))
        })
    }

    /// A token, the one it has while it lasts (`getAccessToken`).
    ///
    /// # Errors
    ///
    /// When Google refuses the key, answers with no token, or cannot be asked.
    pub(super) async fn token(&self) -> Result<String, ConnectorError> {
        let held = self.token.lock().clone();
        if let Some((token, until)) = held {
            if Instant::now() < until {
                return Ok(token);
            }
        }
        let asked = Instant::now();
        let (assertion, request) = self
            .account
            .exchange(SCOPE, None, Utc::now(), self.timeout)?;
        let secrets = [assertion.as_str(), self.account.private_key.as_str()];
        let response = self.send("token exchange", request, &secrets).await?;
        let failed = |why: &str| ConnectorError::new(format!("Google token exchange {why}"));
        if !response.is_success() {
            let why = self.refused_sign_in(&response, &secrets);
            return Err(failed(&format!("failed (HTTP {}): {why}", response.status))
                .with_status(response.status));
        }
        let body = match &response.body_json {
            Some(JsValue::Object(body)) => body,
            Some(_) => return Err(failed("returned a body that is not a JSON object.")),
            None => return Err(failed("returned a non-JSON body.")),
        };
        let token = match body.get("access_token") {
            None | Some(JsValue::Null | JsValue::Bool(false)) => String::new(),
            Some(JsValue::Number(number)) if *number == 0.0 || number.is_nan() => String::new(),
            Some(token) => js_to_string(token),
        };
        if token.is_empty() {
            return Err(failed("returned no access_token."));
        }
        // A token that says it does not last, or says nothing that reads as a time, is used once.
        *self.token.lock() = lifetime_of(body.get("expires_in")).map(|seconds| {
            let lasts = Duration::from_secs_f64(seconds.min(1e9));
            (token.clone(), asked + lasts.saturating_sub(TOKEN_SLACK))
        });
        Ok(token)
    }

    /// What follows `Google token exchange failed (HTTP <status>): ` (`describeTokenExchangeFailure`):
    /// Google's refusal as every Google sign-in of OneUptime's says it, or an answer that is not
    /// Google's - a proxy's page - as it came, redacted.
    fn refused_sign_in(&self, response: &HttpResponse, secrets: &[&str]) -> String {
        let is_google = match response.json_object().and_then(|body| body.get("error")) {
            Some(JsValue::String(code)) => !js_trim(code).is_empty(),
            Some(JsValue::Object(_)) => true,
            _ => false,
        };
        if !is_google {
            return safe_body(response, secrets);
        }
        let said = describe_sign_in_failure(
            PROVIDER_TITLE,
            &self.account.email,
            response.status,
            &response.body_text,
            secrets,
        );
        scrub(&redact_text(&said), secrets)
    }

    /// Sends what `request` makes with a token. One refused 401 is sent once more with a new one:
    /// a key can be revoked while its token lasts.
    async fn ask(
        &self,
        step: &str,
        request: impl Fn() -> HttpRequest,
    ) -> Result<HttpResponse, ConnectorError> {
        let signed = |token: &str| {
            request()
                .header("Authorization", format!("Bearer {token}"))
                .header("Accept", "application/json")
                .reading_up_to(MAX_RESPONSE_BYTES)
        };
        let token = self.token().await?;
        let mut response = self.send(step, signed(&token), &[&token]).await?;
        if response.status == 401 {
            *self.token.lock() = None;
            let token = self.token().await?;
            response = self.send(step, signed(&token), &[&token]).await?;
        }
        if response.is_success() {
            return Ok(response);
        }
        let hint = match hint(&response) {
            none if none.is_empty() => none,
            hint => format!(" — {}", redact_text(&hint)),
        };
        Err(error(
            step,
            &format!(
                "failed (HTTP {}): {}{hint}",
                response.status,
                safe_body(&response, &[])
            ),
        )
        .with_status(response.status))
    }

    fn get(&self, path: &str, query: &[(&str, &str)]) -> HttpRequest {
        let query = url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs(query)
            .finish();
        let url = format!("{}/{path}?{query}", self.base_url);
        HttpRequest::new(Method::GET, url, self.timeout)
    }

    /// The object of `step`'s answer, which has one of `fields`, or nothing at all when there is
    /// nothing to say (`parseSearchDetectionsBody`, `parseCuratedRuleCountsBody`).
    fn object_of<'a>(
        step: &str,
        response: &'a HttpResponse,
        fields: &[&str],
    ) -> Result<&'a JsObject, ConnectorError> {
        if js_trim(&response.body_text).is_empty() {
            return Err(error(step, "returned an empty body."));
        }
        let Some(body) = response.body_json.as_ref() else {
            return Err(error(step, "returned a non-JSON body."));
        };
        let unknown = || {
            let said = safe_body(response, &[]);
            error(
                step,
                &format!("returned an unrecognized response shape: {said}"),
            )
        };
        let body = body.as_object().ok_or_else(unknown)?;
        if let Some(JsValue::Object(failed)) = body.get("error") {
            return Err(error(
                step,
                &format!("returned an error in the response: {}", summarized(failed)),
            ));
        }
        if body.is_empty() || fields.iter().any(|field| body.contains_key(field)) {
            Ok(body)
        } else {
            Err(unknown())
        }
    }

    /// A page of at most `size` of the detections of `window`, by `basis`: of every rule, or of
    /// `curated`, one of Google's own; only those that alert when `alerting_only`
    /// (`searchDetections`).
    ///
    /// # Errors
    ///
    /// When Google refuses it, or cannot be asked.
    pub(super) async fn search(
        &self,
        window: FetchWindow,
        basis: Basis,
        alerting_only: bool,
        size: usize,
        curated: Option<&str>,
        next: Option<&str>,
    ) -> Result<SearchPage, ConnectorError> {
        let step = "detections search";
        let rule = match curated.map(js_trim) {
            None => ALL_RULES,
            Some(rule) if is_rule_id(rule) => rule,
            // The curated route has no wildcard: Google would answer one with an empty success.
            Some(_) => return Err(ConnectorError::new("A curated rule detections search needs one curated rule id (ur_...); legacySearchCuratedDetections has no wildcard.")),
        };
        let (start, end) = (iso(window.start), iso(window.end));
        let size = size.clamp(1, PAGE_SIZE).to_string();
        let mut query = vec![
            ("ruleId", rule),
            ("startTime", start.as_str()),
            ("endTime", end.as_str()),
            (
                "listBasis",
                match basis {
                    Basis::Created => "CREATED_TIME",
                    Basis::Detected => "DETECTION_TIME",
                },
            ),
            ("pageSize", size.as_str()),
        ];
        // Left out, both states are listed: there is no value for both.
        if alerting_only {
            query.push(("alertState", "ALERTING"));
        }
        if let Some(next) = next.filter(|next| !next.is_empty()) {
            query.push(("pageToken", next));
        }
        let method = match curated {
            Some(_) => "legacy:legacySearchCuratedDetections",
            None => "legacy:legacySearchDetections",
        };
        let response = self.ask(step, || self.get(method, &query)).await?;
        let body = Self::object_of(step, &response, &SEARCH_FIELDS)?;
        // Both lists are read, so a curated answer on either route is.
        let detections = ["detections", "curatedDetections"]
            .iter()
            .filter_map(|list| match body.get(list) {
                Some(JsValue::Array(detections)) => Some(detections),
                _ => None,
            })
            .flatten()
            .filter_map(JsValue::as_object)
            .cloned()
            .collect();
        Ok(SearchPage {
            detections,
            next: match body.get("nextPageToken") {
                Some(JsValue::String(next)) if !next.is_empty() => Some(next.clone()),
                _ => None,
            },
            is_cut: body.get("respTooLargeDetectionsTruncated") == Some(&JsValue::Bool(true)),
        })
    }

    /// Google's own rules that found something in `window`, by their ids, once each however many
    /// precisions it was counted at (`countCuratedRuleDetections`).
    ///
    /// # Errors
    ///
    /// When Google refuses it, or cannot be asked.
    pub(super) async fn curated_counts(
        &self,
        window: FetchWindow,
    ) -> Result<Vec<CuratedRule>, ConnectorError> {
        let step = "curated rule detection counts";
        let url = format!("{}:countAllCuratedRuleSetDetections", self.base_url);
        let interval = json!({ "startTime": iso(window.start), "endTime": iso(window.end) });
        let body = json!({ "interval": interval }).to_string();
        let ask = || HttpRequest::new(Method::POST, &url, self.timeout).json(body.clone());
        let response = self.ask(step, ask).await?;
        let body = Self::object_of(step, &response, &CURATED_COUNT_FIELDS)?;
        let mut counts: BTreeMap<String, f64> = BTreeMap::new();
        if let Some(JsValue::Array(rules)) = body.get("curatedRuleCounts") {
            for rule in rules.iter().filter_map(JsValue::as_object) {
                let name = match rule.get("curatedRule") {
                    Some(JsValue::String(name)) => name.as_str(),
                    _ => "",
                };
                let id = name.rsplit('/').next().unwrap_or("");
                // An int32, or an int64 written as text.
                let count = value_as_number(rule.get("count")).unwrap_or(0.0);
                if is_rule_id(id) && count > 0.0 {
                    *counts.entry(id.to_owned()).or_default() += count;
                }
            }
        }
        Ok(counts
            .into_iter()
            .map(|(id, count)| CuratedRule { id, count })
            .collect())
    }

    /// At most `most` of the alerts whose detection time is in `window`, and of the detections
    /// that do not alert too when `with_others` (`fetchDetectionAlerts`). A stream that ended
    /// before its end is asked for again, and what the last one had is handed back, saying so.
    ///
    /// # Errors
    ///
    /// When Google refuses it, or cannot be asked.
    pub(super) async fn alerts_view(
        &self,
        window: FetchWindow,
        most: usize,
        with_others: bool,
    ) -> Result<AlertsView, ConnectorError> {
        let step = "alerts fetch";
        let (start, end) = (iso(window.start), iso(window.end));
        let most_text = most.to_string();
        let query = [
            ("timeRange.startTime", start.as_str()),
            ("timeRange.endTime", end.as_str()),
            // Required: empty is every alert, those that were closed among them.
            ("snapshotQuery", ""),
            ("alertListOptions.maxReturnedAlerts", most_text.as_str()),
            (
                "includeNonAlertingDetections",
                if with_others {
                    "ALERTS_FEATURE_PREFERENCE_ENABLED"
                } else {
                    "ALERTS_FEATURE_PREFERENCE_DISABLED"
                },
            ),
        ];
        let mut view = AlertsView::default();
        for attempt in 0..=STREAM_RETRIES {
            if attempt > 0 {
                tokio::time::sleep(STREAM_RETRY_DELAY).await;
            }
            let response = self
                .ask(step, || self.get("legacy:legacyFetchAlertsView", &query))
                .await?;
            view = read_view(&response, most)?;
            if view.is_complete {
                break;
            }
            tracing::warn!(
                attempt = attempt + 1,
                attempts = STREAM_RETRIES + 1,
                "Google SecOps: the alerts stream ended without complete=true."
            );
        }
        Ok(view)
    }
}

/// A stream's body as the list it was before something on the way took it apart
/// (`repairJsonBody`): a comma between chunks a line apart, none before a closing bracket, and
/// brackets around one chunk after another. Nothing that was not there is made up.
fn repaired(text: &str) -> String {
    let mut fixed = String::with_capacity(text.len() + 16);
    let mut rest = text;
    while let Some(at) = rest.find(['}', ',']) {
        let (before, after) = rest.split_at(at + 1);
        let next = after.trim_start();
        let gap = &after[..after.len() - next.len()];
        if before.ends_with('}') {
            fixed.push_str(before);
            if gap.contains('\n') && next.starts_with('{') {
                fixed.push(',');
            }
        } else if next.starts_with([']', '}']) {
            fixed.push_str(&before[..at]);
        } else {
            fixed.push_str(before);
        }
        fixed.push_str(gap);
        rest = next;
    }
    fixed.push_str(rest);
    if fixed.starts_with('{') && fixed.ends_with('}') {
        format!("[{fixed}]")
    } else {
        fixed
    }
}

/// The chunks of a stream's body, which is a JSON list of them; one chunk on its own is read as
/// one (`parseAlertsJson`, `toChunkArray`).
fn chunks_of(response: &HttpResponse) -> Result<Vec<JsObject>, ConnectorError> {
    let step = "alerts fetch";
    let text = js_trim(&response.body_text);
    if text.is_empty() {
        return Err(error(step, "returned an empty body."));
    }
    let root = match &response.body_json {
        Some(root) => root.clone(),
        None => {
            json::parse(&repaired(text)).ok_or_else(|| error(step, "returned a non-JSON body."))?
        }
    };
    match root {
        JsValue::Array(chunks) => Ok(chunks
            .into_iter()
            .filter_map(|chunk| match chunk {
                JsValue::Object(chunk) => Some(chunk),
                _ => None,
            })
            .collect()),
        JsValue::Object(chunk) => Ok(vec![chunk]),
        _ => Err(error(
            step,
            &format!(
                "returned an unexpected response root: {}",
                safe_body(response, &[])
            ),
        )),
    }
}

/// What one entry of a stream's list of errors says (`errorTextOf`).
fn error_text(entry: &JsValue) -> String {
    match entry {
        JsValue::String(text) => text.clone(),
        JsValue::Object(object) => {
            for key in ["errorText", "message", "error", "description"] {
                if let Some(JsValue::String(said)) = object
                    .get(key)
                    .filter(|said| matches!(said, JsValue::String(text) if !text.is_empty()))
                {
                    let mut details = JsObject::new();
                    for (other, value) in object.iter().filter(|(other, _)| other != key) {
                        details.insert(other, value.clone());
                    }
                    return if details.is_empty() {
                        said.clone()
                    } else {
                        format!("{said}; {}", summarized(&details))
                    };
                }
            }
            summarized(object)
        }
        other => js_to_string(other),
    }
}

/// What the alerts view's chunks say together (`parseAlertsBody`). An error anywhere in the
/// stream fails it, even after good chunks: a stream puts its error last.
fn read_view(response: &HttpResponse, most: usize) -> Result<AlertsView, ConnectorError> {
    let step = "alerts fetch";
    let chunks = chunks_of(response)?;
    if let Some(failed) = chunks.iter().find_map(|chunk| match chunk.get("error") {
        Some(JsValue::Object(failed)) => Some(failed),
        _ => None,
    }) {
        return Err(error(
            step,
            &format!(
                "returned an error in the response stream: {}",
                summarized(failed)
            ),
        ));
    }
    if !chunks
        .iter()
        .any(|chunk| CHUNK_FIELDS.iter().any(|field| chunk.contains_key(field)))
    {
        let said = safe_body(response, &[]);
        return Err(error(
            step,
            &format!("returned an unrecognized response shape: {said}"),
        ));
    }

    // Each chunk can say the alerts of the ones before it again, newer; one without an id is
    // kept on its own.
    let mut alerts: Vec<JsObject> = Vec::new();
    let mut known: HashMap<String, usize> = HashMap::new();
    for chunk in &chunks {
        let nested = match chunk.get("alerts") {
            Some(JsValue::Object(list)) => list.get("alerts"),
            _ => None,
        };
        let lists = [nested, chunk.get("alerts"), chunk.get("detections")];
        for list in lists {
            let Some(JsValue::Array(list)) = list else {
                continue;
            };
            for alert in list.iter().filter_map(JsValue::as_object) {
                let id = match alert.get("id") {
                    Some(JsValue::String(id)) if !id.is_empty() => Some(id),
                    _ => None,
                };
                match id
                    .and_then(|id| known.get(id))
                    .and_then(|at| alerts.get_mut(*at))
                {
                    Some(kept) => *kept = alert.clone(),
                    None => {
                        if let Some(id) = id {
                            known.insert(id.clone(), alerts.len());
                        }
                        alerts.push(alert.clone());
                    }
                }
            }
        }
    }
    // A count can be absent from a chunk, which is not zero: the last chunk that says it.
    let last = |field: &str| {
        chunks
            .iter()
            .rev()
            .find_map(|chunk| value_as_number(chunk.get(field)))
    };
    let last_switch = |field: &str| {
        chunks
            .iter()
            .rev()
            .find_map(|chunk| match chunk.get(field) {
                Some(JsValue::Bool(value)) => Some(*value),
                _ => None,
            })
    };
    let any_true = |field: &str| {
        chunks
            .iter()
            .any(|chunk| chunk.get(field) == Some(&JsValue::Bool(true)))
    };
    let baseline = last("baselineAlertsCount").unwrap_or(0.0);
    let filtered = last("filteredAlertsCount").unwrap_or(0.0);
    let returned = alerts.len() as f64;
    // Google's ceiling can cut the list without saying so; where it counts nothing, as many as
    // were asked for may not be all.
    let says_counts = chunks.iter().any(|chunk| {
        chunk.contains_key("filteredAlertsCount") || chunk.contains_key("baselineAlertsCount")
    });
    let is_cut_by_count = any_true("tooManyAlerts")
        || filtered.max(baseline) > returned
        || (alerts.len() >= most && !says_counts);

    // Chronicle can answer 200 and say in the stream that it did not take the query.
    let errors_of = |field: &str| {
        let mut said: Vec<String> = Vec::new();
        for chunk in &chunks {
            if let Some(JsValue::Array(entries)) = chunk.get(field) {
                for text in entries.iter().map(error_text) {
                    if !text.is_empty() && !said.contains(&text) {
                        said.push(text);
                    }
                }
            }
        }
        said
    };
    let mut refusals: Vec<String> = ["validSnapshotQuery", "validBaselineQuery"]
        .into_iter()
        .filter(|field| last_switch(field) == Some(false))
        .map(|field| format!("{field}=false"))
        .collect();
    refusals.extend(errors_of("queryValidationErrors"));
    refusals.extend(errors_of("runtimeErrors"));
    if !refusals.is_empty() {
        let why = redact_text(&refusals.join("; "));
        return Err(error(
            "alerts query",
            &format!("was rejected by Chronicle on an HTTP 200: {why}"),
        ));
    }

    let is_cut_by_size = any_true("memoryLimitExceeded");
    if is_cut_by_count || is_cut_by_size {
        tracing::warn!(
            too_many = is_cut_by_count,
            memory_limit = is_cut_by_size,
            "Google SecOps: the alerts view left alerts out of a window; it has no pages, so the window is read in halves."
        );
    }
    Ok(AlertsView {
        is_complete: last_switch("complete") == Some(true),
        is_cut: is_cut_by_count || is_cut_by_size,
        matched: baseline.max(filtered).max(returned),
        baseline,
        alerts,
    })
}

/// What Google SecOps answered an alert's update (`GoogleSecOpsImportResult`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct AlertUpdate {
    /// Whether it took it.
    pub(super) ok: bool,
    /// Its status.
    pub(super) status: u16,
    /// What it said when it did not, redacted.
    pub(super) error_text: String,
}

impl SecOpsClient {
    /// Updates the alert `alert_id` with `feedback` through the Chronicle API's
    /// `legacyUpdateAlert` (`updateAlertFeedback`): Google's answer, whatever its status. One
    /// refused 401 is sent once more with a new token.
    ///
    /// # Errors
    ///
    /// When nothing answered, or Google refused the key's sign-in.
    pub(super) async fn update_alert_feedback(
        &self,
        alert_id: &str,
        feedback: &serde_json::Value,
    ) -> Result<AlertUpdate, ConnectorError> {
        let url = format!("{}/legacy:legacyUpdateAlert", self.base_url);
        let body = json!({ "alertId": alert_id, "feedback": feedback }).to_string();
        let signed = |token: &str| {
            HttpRequest::new(Method::POST, url.clone(), self.timeout)
                .header("Authorization", format!("Bearer {token}"))
                .header("Accept", "application/json")
                .json(body.clone())
        };
        let token = self.token().await?;
        let mut response = self.send("alert update", signed(&token), &[&token]).await?;
        if response.status == 401 {
            *self.token.lock() = None;
            let token = self.token().await?;
            response = self.send("alert update", signed(&token), &[&token]).await?;
        }
        let ok = response.is_success();
        Ok(AlertUpdate {
            ok,
            status: response.status,
            error_text: if ok {
                String::new()
            } else {
                safe_body(&response, &[])
            },
        })
    }

    /// Searches enterprise-wide IOC matches in `window` (`searchEnterpriseIocMatches`).
    ///
    /// # Errors
    ///
    /// When Google refuses it, returns non-JSON, or cannot be asked.
    pub(super) async fn search_enterprise_ioc_matches(
        &self,
        window: FetchWindow,
        max_matches: usize,
    ) -> Result<GoogleSecOpsIocMatches, ConnectorError> {
        let step = "IOC matches search";
        let (start, end) = (iso(window.start), iso(window.end));
        let max_text = max_matches.max(1).to_string();
        let query = [
            ("timestampRange.startTime", start.as_str()),
            ("timestampRange.endTime", end.as_str()),
            ("maxMatchesToReturn", max_text.as_str()),
            ("addMandiantAttributes", "true"),
        ];
        let response = self
            .ask(step, || {
                self.get("legacy:legacySearchEnterpriseWideIoCs", &query)
            })
            .await?;
        let text = if response.body_text.is_empty() {
            "{}"
        } else {
            response.body_text.as_str()
        };
        let parsed: Value = serde_json::from_str(text).map_err(|_| {
            error(
                step,
                &format!("returned a non-JSON body: {}", safe_body(&response, &[])),
            )
        })?;
        let root = parsed.as_object();
        let matches = root
            .and_then(|obj| obj.get("matches"))
            .and_then(Value::as_array)
            .map(|items| items.iter().filter_map(Value::as_object).cloned().collect())
            .unwrap_or_default();
        let more_data_available = root
            .and_then(|obj| obj.get("moreDataAvailable"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        Ok(GoogleSecOpsIocMatches {
            matches,
            more_data_available,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stream_taken_apart_on_its_way_is_put_together_again() {
        for (body, list) in [
            ("{\"a\":1}\n{\"a\":2}\n", "[{\"a\":1},\n{\"a\":2}]"),
            (
                "[{\"a\":{\"b\":1}},\n{\"a\":2},\n]",
                "[{\"a\":{\"b\":1}},\n{\"a\":2}\n]",
            ),
            ("{\"a\":1} {\"a\":2}", "[{\"a\":1} {\"a\":2}]"),
        ] {
            assert_eq!(repaired(body.trim()), list);
        }
    }

    #[test]
    fn an_instance_name_is_written_into_the_address_as_encodeuricomponent_writes_each_part() {
        assert_eq!(encode_uri_component("p-1_a.b!~*'()"), "p-1_a.b!~*'()");
        assert_eq!(encode_uri_component("a+b=c:d@é"), "a%2Bb%3Dc%3Ad%40%C3%A9");
    }

    #[test]
    fn a_token_lasts_as_long_as_google_says_and_one_that_says_no_time_is_used_once() {
        let at = |value: Value| lifetime_of(Some(&json_of(&value)));
        assert_eq!(lifetime_of(None), Some(3600.0));
        assert_eq!(at(json!(null)), Some(3600.0));
        assert_eq!(at(json!("")), Some(3600.0));
        assert_eq!(at(json!(3599)), Some(3599.0));
        assert_eq!(at(json!(" 120 ")), Some(120.0));
        for unusable in [json!(0), json!(-5), json!("soon"), json!({}), json!(false)] {
            assert_eq!(at(unusable.clone()), None, "{unusable}");
        }
    }

    fn json_of(value: &Value) -> JsValue {
        json::parse(&value.to_string()).unwrap_or(JsValue::Null)
    }
}
