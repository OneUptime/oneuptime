//! Okta's System Log (`GET {orgUrl}/api/v1/logs`), as its guide says to read it
//! (<https://developer.okta.com/docs/reference/system-log-query/>, `OktaClient.ts`):
//!
//! - `since` and `until` both set is a bounded request: ordered by `published`, a finite number of
//!   pages, the last without a `next` link. Okta warns that events delayed on their way can be
//!   missing from one, which is why a poll reads the minutes before its cursor again.
//! - The next page is the one the `Link` header names, never an address made here - and it is
//!   followed only within the organization, for the token goes with it.
//! - A refusal is a JSON object, so a body that is no array is an error and never "no events": a
//!   poll that took it for an empty window would move past events it never read.

use crate::redaction::{safe_body, scrub};
use crate::transport::{next_link, quoted, ConnectorTransport, HttpRequest, HttpResponse};
use crate::ConnectorError;
use http::Method;
use ou_security::log_parsers::json::{JsObject, JsValue};
use std::fmt;
use std::sync::Arc;
use std::time::Duration;
use url::Url;

/// The most events a page holds.
pub const MAX_PAGE_SIZE: usize = 1000;
/// What every failure of a request says it was.
pub(super) const LOGS_STEP: &str = "Okta System Log events request";
/// The most of a shape nobody expected that is quoted.
const MAX_QUOTED_SHAPE_LENGTH: usize = 300;

/// What is read when the connection's Event filter is empty: the families of events a security
/// team works, by the start of their type.
const DEFAULT_EVENT_FAMILIES: [&str; 10] = [
    "user.session",
    "user.authentication",
    "user.mfa",
    "user.account",
    "user.lifecycle",
    "security.",
    "policy.",
    "system.api_token",
    "application.user_membership",
    "group.user_membership",
];

/// The filter of [`DEFAULT_EVENT_FAMILIES`] (`OKTA_DEFAULT_EVENT_FILTER`).
pub fn default_event_filter() -> String {
    DEFAULT_EVENT_FAMILIES
        .map(|family| format!("eventType sw \"{family}\""))
        .join(" or ")
}

/// One page of the log.
#[derive(Debug, Clone, Default)]
pub struct LogPage {
    /// Its events.
    pub events: Vec<JsObject>,
    /// The next page's address; none after the last.
    pub next_url: Option<String>,
}

/// How many events a stretch of time holds, as one page of it says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LogCount {
    /// Those on the page.
    pub count: usize,
    /// Whether there are more.
    pub has_more: bool,
}

/// What to list.
#[derive(Debug, Clone, Copy)]
pub struct LogQuery<'a> {
    /// The first moment, in ISO 8601.
    pub since: &'a str,
    /// The last.
    pub until: &'a str,
    /// Events a page.
    pub limit: usize,
    /// A System Log filter expression.
    pub filter: &'a str,
}

/// A client of one organization.
pub struct OktaClient {
    org_url: Url,
    api_token: String,
    transport: Arc<dyn ConnectorTransport>,
    timeout: Duration,
}

impl fmt::Debug for OktaClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OktaClient")
            .field("org_url", &self.org_url.as_str())
            .finish_non_exhaustive()
    }
}

impl OktaClient {
    /// A client of the organization at `org_url`, signing in with `api_token`.
    pub fn new(
        org_url: Url,
        api_token: String,
        transport: Arc<dyn ConnectorTransport>,
        timeout: Duration,
    ) -> Self {
        Self {
            org_url,
            api_token,
            transport,
            timeout,
        }
    }

    fn logs_url(&self) -> Url {
        let mut url = self.org_url.clone();
        url.set_path("/api/v1/logs");
        url
    }

    /// One event, whatever its time: whether Okta takes the token for the System Log at all.
    ///
    /// # Errors
    ///
    /// When it does not, or cannot be asked.
    pub async fn probe(&self) -> Result<LogPage, ConnectorError> {
        let mut url = self.logs_url();
        url.query_pairs_mut().append_pair("limit", "1");
        self.page(url).await
    }

    /// The first page of the events published in a stretch of time, oldest first.
    ///
    /// # Errors
    ///
    /// When Okta refuses it, or cannot be asked.
    pub async fn list(&self, query: LogQuery<'_>) -> Result<LogPage, ConnectorError> {
        let mut url = self.logs_url();
        {
            let mut pairs = url.query_pairs_mut();
            pairs
                .append_pair("since", query.since)
                .append_pair("until", query.until)
                .append_pair("sortOrder", "ASCENDING")
                .append_pair("limit", &query.limit.min(MAX_PAGE_SIZE).to_string());
            if !query.filter.is_empty() {
                pairs.append_pair("filter", query.filter);
            }
        }
        self.page(url).await
    }

    /// The page at `next_url`, which the page before it named.
    ///
    /// # Errors
    ///
    /// When it is outside the organization, or Okta refuses it or cannot be asked.
    pub async fn next(&self, next_url: &str) -> Result<LogPage, ConnectorError> {
        let url = Url::parse(next_url).map_err(|_| {
            ConnectorError::new(format!(
                "{LOGS_STEP} returned a next link that is not a URL; it was not followed."
            ))
        })?;
        if url.origin() != self.org_url.origin() {
            return Err(ConnectorError::new(format!(
                "{LOGS_STEP} returned a next link outside the Okta organization URL ({}); it was not followed.",
                host_of(&url)
            )));
        }
        self.page(url).await
    }

    /// How many events a stretch of time holds, up to a page of them.
    ///
    /// # Errors
    ///
    /// When Okta refuses it, or cannot be asked.
    pub async fn count(
        &self,
        since: &str,
        until: &str,
        filter: &str,
    ) -> Result<LogCount, ConnectorError> {
        let page = self
            .list(LogQuery {
                since,
                until,
                limit: MAX_PAGE_SIZE,
                filter,
            })
            .await?;
        Ok(LogCount {
            count: page.events.len(),
            has_more: page.next_url.is_some() && !page.events.is_empty(),
        })
    }

    async fn page(&self, url: Url) -> Result<LogPage, ConnectorError> {
        let request = HttpRequest::new(Method::GET, url, self.timeout)
            .header("Authorization", format!("SSWS {}", self.api_token))
            .header("Accept", "application/json");
        let response = self.transport.send(request).await.map_err(|error| {
            ConnectorError::new(format!(
                "{LOGS_STEP} did not complete: {}",
                scrub(&error.to_string(), &[&self.api_token])
            ))
        })?;
        if !response.is_success() {
            let said = safe_body(&response, &[&self.api_token]);
            return Err(ConnectorError::new(format!(
                "{LOGS_STEP} failed (HTTP {}): {}{}",
                response.status,
                quoted(&said),
                what_the_status_means(response.status)
            ))
            .with_status(response.status));
        }
        Ok(LogPage {
            events: self.events_of(&response)?,
            next_url: response.header("link").and_then(next_link),
        })
    }

    fn events_of(&self, response: &HttpResponse) -> Result<Vec<JsObject>, ConnectorError> {
        match &response.body_json {
            None => Err(ConnectorError::new(format!(
                "{LOGS_STEP} returned a non-JSON body."
            ))),
            Some(JsValue::Array(items)) => Ok(items
                .iter()
                .filter_map(JsValue::as_object)
                .cloned()
                .collect()),
            Some(_) => {
                let said = safe_body(response, &[&self.api_token]);
                Err(ConnectorError::new(format!(
                    "{LOGS_STEP} returned an unrecognized response shape: {}",
                    ou_security::log_parsers::js::js_prefix(&said, MAX_QUOTED_SHAPE_LENGTH)
                )))
            }
        }
    }
}

/// An address's host, with its port when it is not the usual one.
pub(crate) fn host_of(url: &Url) -> String {
    let host = url.host_str().unwrap_or_default();
    match url.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_owned(),
    }
}

/// What a status of Okta's means and what to do about it, after what Okta said
/// (`describeHttpFailure`).
fn what_the_status_means(status: u16) -> String {
    let hint = match status {
        400 => "Okta rejected the request parameters. Usually the Event filter is not a valid System Log filter expression (operators are eq, ne, co, sw, ew, pr, gt, ge, lt and le joined with and/or; the published attribute cannot be filtered), or the requested range starts more than 180 days ago.",
        401 => "Okta did not accept the API token. SSWS tokens expire after 30 days without use and are deprovisioned when the admin who created them is deactivated; create a new token and update the credentials.",
        403 => "The token authenticated but is not allowed to read the System Log. API tokens inherit the privileges of the admin who created them: use a token created by a Read-only Administrator or Super Administrator, and check the token's network zone restriction allows requests from OneUptime.",
        404 => "Okta answered 404. Check the Okta organization URL: it must be the org's base URL such as https://acme.okta.com, without a path.",
        429 => "Okta is rate limiting the token. System Log requests share the org's API rate limit and each token is capped at a percentage of it; the poll will be retried on the next interval.",
        500.. => "Okta failed internally or the query took longer than Okta's 30 second limit. The poll will be retried.",
        300..=399 => "Okta redirected the request. Redirects are refused; use the org's own URL (not the -admin URL) directly.",
        _ => return String::new(),
    };
    format!(" — {hint}")
}
