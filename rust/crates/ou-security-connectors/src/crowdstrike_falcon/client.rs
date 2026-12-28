//! The CrowdStrike Falcon API, for its alerts (`CrowdStrikeFalconClient.ts`,
//! <https://developer.crowdstrike.com/api-reference/collections/alerts/>):
//!
//! - `POST /oauth2/token` with the client's id and secret, answered 201 with a token that lasts
//!   half an hour.
//! - `GET /alerts/queries/alerts/v2`: the ids of the alerts a filter matches, oldest first. Falcon
//!   pages by offset, and refuses `offset + limit` past 10,000.
//! - `POST /alerts/entities/alerts/v2`: the alerts of up to 1,000 ids.
//! - A 429 says when to ask again in `X-RateLimit-RetryAfter`.

use crate::redaction::{bounded, redact_text, safe_body, scrub};
use crate::transport::{ConnectorTransport, HttpRequest, HttpResponse};
use crate::{iso, ConnectorError};
use chrono::{DateTime, Utc};
use http::Method;
use ou_security::log_parsers::helpers::{read_number, value_as_number};
use ou_security::log_parsers::json::{JsObject, JsValue};
use parking_lot::Mutex;
use serde_json::json;
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// A page of ids, and as many as one read of alerts takes: a page is one request for its ids and
/// one for its alerts.
pub const PAGE_SIZE: usize = 1000;
/// How far Falcon pages.
pub const OFFSET_CEILING: usize = 10_000;

/// A token is asked for again this long before it runs out, so none runs out on its way.
const TOKEN_SLACK_SECONDS: f64 = 60.0;
const USUAL_TOKEN_SECONDS: f64 = 1799.0;
/// The most of a refusal that is quoted.
const MAX_QUOTED_LENGTH: usize = 2000;

/// Falcon's clouds and the API of each. A client of another cloud is answered 403, which reads
/// like a missing permission, so every message about one names its cloud.
pub const CLOUDS: [(&str, &str); 4] = [
    ("us-1", "api.crowdstrike.com"),
    ("us-2", "api.us-2.crowdstrike.com"),
    ("eu-1", "api.eu-1.crowdstrike.com"),
    ("us-gov-1", "api.laggar.gcw.crowdstrike.com"),
];

/// A page of alert ids.
#[derive(Debug, Clone, Default)]
pub struct IdPage {
    /// The ids, oldest alert first.
    pub ids: Vec<String>,
    /// How many alerts the filter matches, when Falcon says.
    pub total: Option<u64>,
}

/// A client of one Falcon cloud.
pub struct FalconClient {
    host: &'static str,
    client_id: String,
    client_secret: String,
    transport: Arc<dyn ConnectorTransport>,
    timeout: Duration,
    token: Mutex<Option<(String, Instant)>>,
    request_count: AtomicU64,
}

impl fmt::Debug for FalconClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FalconClient")
            .field("host", &self.host)
            .finish_non_exhaustive()
    }
}

/// The alerts created from `start` up to, but not at, `end`, in Falcon's query language.
pub fn created_between(start: DateTime<Utc>, end: DateTime<Utc>) -> String {
    format!(
        "created_timestamp:>='{}'+created_timestamp:<'{}'",
        iso(start),
        iso(end)
    )
}

impl FalconClient {
    /// A client of the API at `host`, signing in with `client_id` and `client_secret`.
    pub fn new(
        host: &'static str,
        client_id: String,
        client_secret: String,
        transport: Arc<dyn ConnectorTransport>,
        timeout: Duration,
    ) -> Self {
        Self {
            host,
            client_id,
            client_secret,
            transport,
            timeout,
            token: Mutex::new(None),
            request_count: AtomicU64::new(0),
        }
    }

    /// The API's host.
    pub fn host(&self) -> &'static str {
        self.host
    }

    /// How many requests it sent, those for a token among them.
    pub fn request_count(&self) -> u64 {
        self.request_count.load(Ordering::Relaxed)
    }

    fn url(&self, path: &str) -> String {
        format!("https://{}{path}", self.host)
    }

    fn without_secrets(&self, text: &str) -> String {
        let token = self.token.lock().as_ref().map(|(token, _)| token.clone());
        scrub(text, &[&self.client_secret, token.as_deref().unwrap_or("")])
    }

    async fn send(&self, step: &str, request: HttpRequest) -> Result<HttpResponse, ConnectorError> {
        self.request_count.fetch_add(1, Ordering::Relaxed);
        self.transport.send(request).await.map_err(|error| {
            ConnectorError::new(format!(
                "CrowdStrike Falcon {step} could not be completed: {}",
                self.without_secrets(&redact_text(&error.to_string()))
            ))
        })
    }

    /// The error a refusal is, saying what Falcon said and, for a 429, when to ask again.
    fn refused(&self, step: &str, response: &HttpResponse) -> ConnectorError {
        let mut said = self.without_secrets(&safe_body(response, &[]));
        if said.is_empty() {
            said = "(empty body)".to_owned();
        }
        said = bounded(&said, MAX_QUOTED_LENGTH);
        if response.status == 429 {
            said = match response.header("x-ratelimit-retryafter") {
                Some(after) => format!(
                    "{said}; Falcon rate limited the request, X-RateLimit-RetryAfter: {after}"
                ),
                None => format!("{said}; Falcon rate limited the request and the X-RateLimit-RetryAfter header was not available"),
            };
        }
        ConnectorError::new(format!(
            "CrowdStrike Falcon {step} failed (HTTP {}): {said}",
            response.status
        ))
        .with_status(response.status)
    }

    /// A token, the one it has while it lasts.
    ///
    /// # Errors
    ///
    /// When Falcon refuses the client, or cannot be asked.
    pub async fn access_token(&self) -> Result<String, ConnectorError> {
        let held = self.token.lock().clone();
        if let Some((token, _)) = held.filter(|(_, until)| Instant::now() < *until) {
            return Ok(token);
        }
        let step = "token request";
        let request = HttpRequest::new(Method::POST, self.url("/oauth2/token"), self.timeout)
            .header("Accept", "application/json")
            .form(&[
                ("client_id", &self.client_id),
                ("client_secret", &self.client_secret),
            ]);
        let response = self.send(step, request).await?;
        if !response.is_success() {
            return Err(self.refused(step, &response));
        }
        let Some(body) = response.json_object() else {
            return Err(ConnectorError::new(format!(
                "CrowdStrike Falcon {step} returned a non-JSON body."
            )));
        };
        let token = body
            .get("access_token")
            .and_then(JsValue::as_str)
            .filter(|token| !token.is_empty());
        let Some(token) = token else {
            return Err(ConnectorError::new(format!(
                "CrowdStrike Falcon {step} returned no access_token."
            )));
        };
        let lasts = match body.get("expires_in") {
            Some(JsValue::Number(seconds)) if seconds.is_finite() && *seconds > 0.0 => *seconds,
            _ => USUAL_TOKEN_SECONDS,
        };
        let lasts = Duration::from_secs_f64((lasts - TOKEN_SLACK_SECONDS).clamp(1.0, 86_400.0));
        *self.token.lock() = Some((token.to_owned(), Instant::now() + lasts));
        Ok(token.to_owned())
    }

    /// Sends `request` with a token. One refused 401 with a token from before is sent once more
    /// with a new one: a secret rotated in the middle of a read costs a request, not the poll.
    async fn send_signed(
        &self,
        step: &str,
        request: HttpRequest,
    ) -> Result<HttpResponse, ConnectorError> {
        let had_token = self.token.lock().is_some();
        let signed = |token: String| {
            request
                .clone()
                .header("Authorization", format!("Bearer {token}"))
                .header("Accept", "application/json")
        };
        let response = self.send(step, signed(self.access_token().await?)).await?;
        if response.status != 401 || !had_token {
            return Ok(response);
        }
        *self.token.lock() = None;
        self.send(step, signed(self.access_token().await?)).await
    }

    /// The resources of `response`, which is `step`'s answer: none when Falcon wrote `null`.
    fn resources<'a>(
        &self,
        step: &str,
        response: &'a HttpResponse,
    ) -> Result<&'a [JsValue], ConnectorError> {
        if !response.is_success() {
            return Err(self.refused(step, response));
        }
        let Some(body) = response.json_object() else {
            return Err(ConnectorError::new(format!(
                "CrowdStrike Falcon {step} returned a non-JSON body."
            )));
        };
        match body.get("resources") {
            None | Some(JsValue::Null) => Ok(&[]),
            Some(JsValue::Array(resources)) => Ok(resources),
            Some(_) => {
                let said = self.without_secrets(&safe_body(response, &[]));
                Err(ConnectorError::new(format!(
                    "CrowdStrike Falcon {step} returned an unrecognized response shape: {}",
                    bounded(&said, MAX_QUOTED_LENGTH)
                )))
            }
        }
    }

    /// A page of the ids of the alerts `filter` matches, oldest first.
    ///
    /// # Errors
    ///
    /// When Falcon refuses it, or cannot be asked.
    pub async fn alert_ids(
        &self,
        filter: &str,
        limit: usize,
        offset: usize,
    ) -> Result<IdPage, ConnectorError> {
        let step = "alerts query";
        let query = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("filter", filter)
            .append_pair("sort", "created_timestamp.asc")
            .append_pair("limit", &limit.to_string())
            .append_pair("offset", &offset.to_string())
            .finish();
        let request = HttpRequest::new(
            Method::GET,
            self.url(&format!("/alerts/queries/alerts/v2?{query}")),
            self.timeout,
        );
        let response = self.send_signed(step, request).await?;
        let ids = self
            .resources(step, &response)?
            .iter()
            .filter_map(JsValue::as_str)
            .filter(|id| !id.is_empty())
            .map(str::to_owned)
            .collect();
        let total = response
            .json_object()
            .and_then(|body| read_number(body, "meta.pagination.total"))
            .filter(|total| *total >= 0.0);
        Ok(IdPage {
            ids,
            total: total.map(|total| total as u64),
        })
    }

    /// How many alerts were created in a stretch of time, as Falcon counts them; with whether it
    /// did, or only the one id asked for is known of.
    ///
    /// # Errors
    ///
    /// When Falcon refuses it, or cannot be asked.
    pub async fn count_created_between(
        &self,
        start: DateTime<Utc>,
        end: DateTime<Utc>,
    ) -> Result<(u64, bool), ConnectorError> {
        let page = self.alert_ids(&created_between(start, end), 1, 0).await?;
        Ok(match page.total {
            Some(total) => (total, true),
            None => (page.ids.len() as u64, false),
        })
    }

    /// The alerts of `ids`, at most [`PAGE_SIZE`] of them.
    ///
    /// # Errors
    ///
    /// When Falcon refuses it, or cannot be asked.
    pub async fn alerts(&self, ids: &[String]) -> Result<Vec<JsObject>, ConnectorError> {
        let step = "alerts fetch";
        let request = HttpRequest::new(
            Method::POST,
            self.url("/alerts/entities/alerts/v2"),
            self.timeout,
        )
        .json(json!({ "composite_ids": ids }).to_string());
        let response = self.send_signed(step, request).await?;
        Ok(self
            .resources(step, &response)?
            .iter()
            .filter_map(JsValue::as_object)
            .cloned()
            .collect())
    }
}

/// When a 429 says to ask again, from now, in seconds: Falcon gives the moment in seconds since
/// 1970 (`readFalconRetryAfter`).
pub(super) fn retry_after_seconds(response: &HttpResponse, now: DateTime<Utc>) -> Option<f64> {
    let header = JsValue::String(response.header("x-ratelimit-retryafter")?.to_owned());
    let at = value_as_number(Some(&header)).filter(|at| *at > 0.0)?;
    Some((at - now.timestamp_millis() as f64 / 1000.0).max(1.0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{answer, timed_out, with_header, FakeApi};
    use std::collections::BTreeMap;

    fn form_contains(req: &HttpRequest, needle: &str) -> bool {
        match &req.body {
            Some(crate::transport::HttpBody::Form(fields)) => {
                fields.iter().any(|(_, v)| v.contains(needle))
            }
            Some(crate::transport::HttpBody::Text(text)) => text.contains(needle),
            None => false,
        }
    }

    #[tokio::test]
    async fn falcon_client_covers_errors_non_json_bad_shapes_and_retry_after() {
        let api = FakeApi::new(|req, _| {
            if req.url.ends_with("/oauth2/token") {
                if form_contains(req, "bad-secret") {
                    return Ok(answer(401, &json!({ "errors": [{ "message": "denied" }] })));
                }
                if form_contains(req, "empty-tok") {
                    return Ok(answer(200, &json!({ "access_token": "" })));
                }
                return Ok(answer(
                    201,
                    &json!({ "access_token": "tok-1", "expires_in": 1800 }),
                ));
            }
            if req.url.contains("filter=nonjson") {
                return Ok(HttpResponse::new(
                    200,
                    "not-json".to_owned(),
                    BTreeMap::new(),
                ));
            }
            if req.url.contains("filter=badshape") {
                return Ok(answer(200, &json!({ "resources": "oops" })));
            }
            if req.url.contains("filter=nullres") {
                return Ok(answer(200, &json!({ "resources": null })));
            }
            if req.url.contains("filter=timeout") {
                return Err(timed_out());
            }
            Ok(answer(
                403,
                &json!({ "errors": [{ "message": "forbidden" }] }),
            ))
        });

        let bad = FalconClient::new(
            "api.crowdstrike.com",
            "id".into(),
            "bad-secret".into(),
            api.clone(),
            Duration::from_secs(5),
        );
        assert!(format!("{bad:?}").contains("FalconClient"));
        assert!(bad.alert_ids("x", 1, 0).await.is_err());

        let empty = FalconClient::new(
            "api.crowdstrike.com",
            "id".into(),
            "empty-tok".into(),
            api.clone(),
            Duration::from_secs(5),
        );
        assert!(empty.alert_ids("x", 1, 0).await.is_err());

        let ok = FalconClient::new(
            "api.crowdstrike.com",
            "id".into(),
            "good-secret".into(),
            api,
            Duration::from_secs(5),
        );
        assert_eq!(ok.host(), "api.crowdstrike.com");
        assert!(ok.alert_ids("nonjson", 1, 0).await.is_err());
        assert!(ok.alert_ids("badshape", 1, 0).await.is_err());
        let null_page = ok.alert_ids("nullres", 1, 0).await;
        assert!(null_page.is_ok_and(|p| p.ids.is_empty() && p.total.is_none()));
        assert!(ok.alert_ids("timeout", 1, 0).await.is_err());
        assert!(ok.alerts(&["a1".into()]).await.is_err());
        assert!(ok.request_count() > 0);

        let now = Utc::now();
        let resp = with_header(
            HttpResponse::new(429, String::new(), BTreeMap::new()),
            "x-ratelimit-retryafter",
            &(now.timestamp() + 30).to_string(),
        );
        assert!(retry_after_seconds(&resp, now).is_some_and(|s| s >= 1.0));
    }
}
