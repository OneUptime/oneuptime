//! Whether a connection that blocks files with CrowdStrike may (`BlockingConnectionChecks.ts`),
//! asked without changing anything: Read lists one custom IOC's id, and Write is asked with an
//! update of no IOC at all, which Falcon refuses 403 to a client without the scope.

use super::client::retry_after_seconds;
use crate::response_http::{count_in_words, describe_wait, failure, send, REQUEST_TIMEOUT};
use crate::transport::{ConnectorTransport, HttpRequest, HttpResponse};
use crate::{CheckStatus, ConnectorCheck, ConnectorError};
use chrono::Utc;
use http::Method;
use ou_security::log_parsers::helpers::read_string;
use ou_security::log_parsers::json::JsValue;
use serde_json::json;
use std::time::Instant;

/// The check's name; apart from the switch's, which the Dashboard translates.
pub const CHECK_NAME: &str = "Block with CrowdStrike Falcon";
/// The key of the check of a product's write access (`BLOCK_CHECK_KEY`).
pub const CHECK_KEY: &str = "block-permission";

const REMEDIATION: &str = "In the Falcon console, open Support and resources > API clients and keys, edit the API client and give it IOC Management: Read and Write. Or turn off Block files with CrowdStrike.";
const SCOPE_HINT: &str =
    "The connection's API client needs the IOC Management: Read and Write scopes.";
/// What the IOCs OneUptime adds say they come from.
const IOC_SOURCE: &str = "OneUptime";
const IOC_PAGE_SIZE: usize = 500;

/// The query of a page of OneUptime's IOCs, the one after `after` when it names one.
fn ioc_query(after: &str) -> String {
    let mut query = url::form_urlencoded::Serializer::new(String::new());
    query
        .append_pair("filter", &format!("source:'{IOC_SOURCE}'"))
        .append_pair("limit", &IOC_PAGE_SIZE.to_string());
    if !after.is_empty() {
        query.append_pair("after", after);
    }
    query.finish()
}

/// A client whose token is already had.
pub(super) struct Asker<'a> {
    pub(super) transport: &'a dyn ConnectorTransport,
    pub(super) host: &'a str,
    pub(super) client_secret: &'a str,
    pub(super) token: &'a str,
}

impl Asker<'_> {
    async fn ask(
        &self,
        step: &str,
        method: Method,
        path: &str,
        body: Option<String>,
    ) -> Result<HttpResponse, ConnectorError> {
        let request = HttpRequest::new(
            method,
            format!("https://{}{path}", self.host),
            REQUEST_TIMEOUT,
        )
        .header("Authorization", format!("Bearer {}", self.token))
        .header("Accept", "application/json");
        let request = match body {
            Some(body) => request.json(body),
            None => request,
        };
        let response = send(self.transport, request, step, &self.secrets()).await?;
        if response.status == 429 {
            let wait = retry_after_seconds(&response, Utc::now())
                .map(|seconds| {
                    format!(", which asked OneUptime to wait {}", describe_wait(seconds))
                })
                .unwrap_or_default();
            return Err(ConnectorError::new(format!(
                "{step} was throttled by CrowdStrike Falcon{wait}. OneUptime tries again later."
            )));
        }
        Ok(response)
    }

    fn secrets(&self) -> [&str; 2] {
        [self.client_secret, self.token]
    }

    /// How many custom IOCs Falcon holds that OneUptime added, page by page.
    async fn count_iocs(&self) -> Result<usize, ConnectorError> {
        let step = "CrowdStrike Falcon IOC list";
        let mut count = 0;
        let mut after = String::new();
        loop {
            let path = format!("/iocs/combined/indicator/v1?{}", ioc_query(&after));
            let response = self.ask(step, Method::GET, &path, None).await?;
            if !response.is_success() {
                let hint = matches!(response.status, 401 | 403).then_some(SCOPE_HINT);
                return Err(failure(step, &response, &self.secrets(), hint));
            }
            let body = response.json_object();
            let page = match body.and_then(|body| body.get("resources")) {
                Some(JsValue::Array(page)) => page.as_slice(),
                _ => &[],
            };
            count += page
                .iter()
                .filter_map(JsValue::as_object)
                .filter(|ioc| {
                    !read_string(ioc, "id").is_empty()
                        && ioc.get("deleted") != Some(&JsValue::Bool(true))
                })
                .count();
            let next = body
                .map(|body| read_string(body, "meta.pagination.after"))
                .unwrap_or_default();
            if page.len() < IOC_PAGE_SIZE || next.is_empty() || next == after {
                return Ok(count);
            }
            after = next;
        }
    }

    async fn scopes_and_iocs(&self) -> Result<(bool, bool, usize), ConnectorError> {
        let read = self
            .ask(
                "CrowdStrike Falcon IOC read check",
                Method::GET,
                "/iocs/queries/indicators/v1?limit=1",
                None,
            )
            .await?;
        let write = self
            .ask(
                "CrowdStrike Falcon IOC write check",
                Method::PATCH,
                "/iocs/entities/indicators/v1",
                Some(
                    json!({ "comment": "OneUptime connection test", "indicators": [] }).to_string(),
                ),
            )
            .await?;
        let can_read = read.is_success();
        let can_write = !matches!(write.status, 401 | 403);
        let iocs = if can_read && can_write {
            self.count_iocs().await?
        } else {
            0
        };
        Ok((can_read, can_write, iocs))
    }

    /// The check.
    pub(super) async fn check(&self) -> ConnectorCheck {
        let started = Instant::now();
        let check = |status, message: String| {
            ConnectorCheck::new(CHECK_KEY, CHECK_NAME, status, started, message)
        };
        let missing = match self.scopes_and_iocs().await {
            Ok((true, true, iocs)) => {
                return check(
                    CheckStatus::Pass,
                    format!(
                        "The API client holds IOC Management: Read and Write. OneUptime holds {} custom IOCs in Falcon.",
                        count_in_words(iocs)
                    ),
                )
                .with_details(json!({ "oneUptimeIocs": iocs }))
            }
            Ok((false, false, _)) => "IOC Management: Read and Write",
            Ok((false, true, _)) => "IOC Management: Read",
            Ok((true, false, _)) => "IOC Management: Write",
            Err(error) => {
                return check(CheckStatus::Fail, error.message().to_owned())
                    .with_remediation(REMEDIATION)
            }
        };
        check(
            CheckStatus::Fail,
            format!("The API client does not hold {missing}, so OneUptime cannot add the IOCs that block the files you block."),
        )
        .with_remediation(REMEDIATION)
    }
}
