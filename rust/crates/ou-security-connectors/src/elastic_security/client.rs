//! Kibana's API, for Elastic Security's detection alerts (`ElasticSecurityClient.ts`):
//!
//! - `GET /api/status`, which every Kibana serves. It answers a request it did not authenticate
//!   with the overall level alone, so an answer without a name or a version means the key was not
//!   applied, not that Kibana is well.
//! - `POST /api/detection_engine/signals/search`, a search of the space's alerts in
//!   Elasticsearch's query language. It takes a size and an order and neither `search_after` nor
//!   `from`, so a page starts at the last time of the one before it, without the alerts already
//!   read there.

use crate::redaction::{redact_text, safe_body, scrub};
use crate::transport::{quoted, ConnectorTransport, HttpRequest, HttpResponse};
use crate::{iso, ConnectorError, FetchWindow};
use http::Method;
use ou_security::log_parsers::helpers::{read_string, value_as_string};
use ou_security::log_parsers::json::{JsObject, JsValue};
use serde_json::{json, Value};
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// The most alerts of a page: a thousand whole documents are megabytes already.
pub(super) const MAX_PAGE_SIZE: usize = 1000;

const STATUS_STEP: &str = "Elastic Security status request";
const SEARCH_STEP: &str = "Elastic Security alerts search";

/// What Kibana says of itself.
pub(super) struct Status {
    pub version: String,
    pub level: String,
    pub summary: String,
    /// Whether it told more than anybody is told.
    pub is_signed_in: bool,
}

/// One alert as the search found it.
pub(super) struct Hit {
    pub id: String,
    /// When its rule made it.
    pub timestamp: String,
    /// `_id`, `_index` and `_source`, as the alert is read and hashed by.
    pub record: JsObject,
}

pub(super) struct Page {
    pub hits: Vec<Hit>,
    /// How many the search finds, and whether that is all of them.
    total: Option<(u64, bool)>,
}

pub(super) struct KibanaClient {
    base_url: String,
    api_key: String,
    transport: Arc<dyn ConnectorTransport>,
    timeout: Duration,
    request_count: AtomicU64,
}

impl fmt::Debug for KibanaClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("KibanaClient")
            .field("base_url", &self.base_url)
            .finish_non_exhaustive()
    }
}

/// What a refusal most likely means.
fn hint(status: u16) -> &'static str {
    match status {
        401 => "Kibana did not accept the API key. Paste the key's base64 encoded value (shown once as 'encoded' or 'Base64' when the key is created), and check that the key has not expired or been invalidated.",
        403 => "The API key authenticated but lacks privileges. It needs the Kibana Security feature privilege that allows viewing alerts in this space, and read plus view_index_metadata on the .alerts-security.alerts-<space-id> index.",
        404 => "Kibana answered 404. Check the Kibana URL (the origin Kibana is served from, without a trailing path) and the space id; the detection engine API lives at /api/detection_engine under that base.",
        429 => "Kibana or Elasticsearch is rate limiting requests. The poll will be retried on the next interval.",
        503 => "Kibana reports itself unavailable, usually because Elasticsearch is unreachable or still starting.",
        500.. => "Kibana or Elasticsearch failed internally. Check the Kibana server logs; the poll will be retried.",
        300..=399 => "Kibana redirected the request. Redirects are refused; use the URL Kibana is served from directly.",
        _ => "",
    }
}

impl KibanaClient {
    /// A client of `space` of the Kibana at `url`; the default space has no name of its own.
    pub(super) fn new(
        url: &str,
        space: &str,
        api_key: String,
        transport: Arc<dyn ConnectorTransport>,
        timeout: Duration,
    ) -> Self {
        let url = url.trim_end_matches('/');
        Self {
            base_url: if space.is_empty() || space == "default" {
                url.to_owned()
            } else {
                format!("{url}/s/{space}")
            },
            api_key,
            transport,
            timeout,
            request_count: AtomicU64::new(0),
        }
    }

    pub(super) fn request_count(&self) -> u64 {
        self.request_count.load(Ordering::Relaxed)
    }

    fn error(step: &str, what: &str) -> ConnectorError {
        ConnectorError::new(format!("{step} {what}"))
    }

    async fn ask(&self, step: &str, request: HttpRequest) -> Result<HttpResponse, ConnectorError> {
        self.request_count.fetch_add(1, Ordering::Relaxed);
        let request = request
            .header("Authorization", format!("ApiKey {}", self.api_key))
            .header("kbn-xsrf", "true")
            .header("Accept", "application/json");
        let response = self.transport.send(request).await.map_err(|failed| {
            let why = scrub(&redact_text(&failed.to_string()), &[&self.api_key]);
            Self::error(step, &format!("did not complete: {why}"))
        })?;
        if response.is_success() {
            return Ok(response);
        }
        let body = safe_body(&response, &[&self.api_key]);
        let hint = match hint(response.status) {
            "" => String::new(),
            hint => format!(" — {hint}"),
        };
        Err(Self::error(
            step,
            &format!("failed (HTTP {}): {}{hint}", response.status, quoted(&body)),
        )
        .with_status(response.status))
    }

    /// The object at `key` of `step`'s answer. An answer without it is another's - a proxy's
    /// error, Kibana's own - and never "nothing found", which would move a cursor past what was
    /// not read.
    fn part<'a>(
        &self,
        step: &str,
        response: &'a HttpResponse,
        key: &str,
    ) -> Result<(&'a JsObject, &'a JsObject), ConnectorError> {
        let body = response
            .json_object()
            .ok_or_else(|| Self::error(step, "returned a non-JSON body."))?;
        match body.get(key) {
            Some(JsValue::Object(part)) => Ok((body, part)),
            _ => {
                let said = safe_body(response, &[&self.api_key]);
                Err(Self::error(
                    step,
                    &format!("returned an unrecognized response shape: {}", quoted(&said)),
                ))
            }
        }
    }

    /// What Kibana says of itself.
    ///
    /// # Errors
    ///
    /// When it refuses the key, or cannot be asked.
    pub(super) async fn status(&self) -> Result<Status, ConnectorError> {
        let url = format!("{}/api/status", self.base_url);
        let request = HttpRequest::new(Method::GET, url, self.timeout);
        let response = self.ask(STATUS_STEP, request).await?;
        let (body, status) = self.part(STATUS_STEP, &response, "status")?;
        let version = read_string(body, "version.number");
        Ok(Status {
            is_signed_in: !version.is_empty() || !read_string(body, "name").is_empty(),
            version,
            level: read_string(status, "overall.level"),
            summary: read_string(status, "overall.summary"),
        })
    }

    /// The oldest `size` alerts made from `from` up to, but not at, `until`, without those of
    /// `but`.
    ///
    /// # Errors
    ///
    /// When Kibana refuses the search, or cannot be asked.
    pub(super) async fn alerts(
        &self,
        from: &str,
        until: &str,
        size: usize,
        but: &[String],
    ) -> Result<Page, ConnectorError> {
        let range = json!({ "range": { "@timestamp": { "gte": from, "lt": until } } });
        let query = if but.is_empty() {
            range
        } else {
            json!({ "bool": { "filter": [range], "must_not": [{ "ids": { "values": but } }] } })
        };
        // Elasticsearch does not sort by `_id`, so the alerts of one moment come in any order:
        // that is what those of it already read are left out for.
        let body = json!({ "query": query, "size": size, "sort": [{ "@timestamp": "asc" }] });
        self.search(&body).await
    }

    /// How many alerts were made in `window`, and whether that is all of them.
    ///
    /// # Errors
    ///
    /// When Kibana refuses the search, or cannot be asked.
    pub(super) async fn count(&self, window: FetchWindow) -> Result<(u64, bool), ConnectorError> {
        let range = json!({ "gte": iso(window.start), "lt": iso(window.end) });
        let body = json!({
            "query": { "range": { "@timestamp": range } },
            "size": 0,
            "track_total_hits": true,
        });
        self.search(&body).await?.total.ok_or_else(|| {
            Self::error(
                SEARCH_STEP,
                "returned an unrecognized response shape: hits.total is missing.",
            )
        })
    }

    async fn search(&self, body: &Value) -> Result<Page, ConnectorError> {
        let url = format!("{}/api/detection_engine/signals/search", self.base_url);
        let request = HttpRequest::new(Method::POST, url, self.timeout).json(body.to_string());
        let response = self.ask(SEARCH_STEP, request).await?;
        let (_, found) = self.part(SEARCH_STEP, &response, "hits")?;
        let Some(JsValue::Array(hits)) = found.get("hits") else {
            return Err(Self::error(
                SEARCH_STEP,
                "returned an unrecognized response shape: hits.hits is not an array.",
            ));
        };
        // A bare number where the cluster is set to give one.
        let total = match found.get("total") {
            Some(JsValue::Number(count)) if count.is_finite() => Some((*count as u64, true)),
            Some(JsValue::Object(total)) => match total.get("value") {
                Some(JsValue::Number(count)) if count.is_finite() => {
                    Some((*count as u64, read_string(total, "relation") != "gte"))
                }
                _ => None,
            },
            _ => None,
        };
        Ok(Page {
            hits: hits
                .iter()
                .filter_map(JsValue::as_object)
                .map(hit_of)
                .collect(),
            total,
        })
    }
}

fn hit_of(hit: &JsObject) -> Hit {
    let source = match hit.get("_source") {
        Some(JsValue::Object(source)) => source.clone(),
        _ => JsObject::new(),
    };
    let (id, index) = (
        value_as_string(hit.get("_id")),
        value_as_string(hit.get("_index")),
    );
    let timestamp = value_as_string(source.get("@timestamp"));
    let mut record = JsObject::new();
    record.insert("_id".to_owned(), JsValue::String(id.clone()));
    record.insert("_index".to_owned(), JsValue::String(index));
    record.insert("_source".to_owned(), JsValue::Object(source));
    Hit {
        id,
        timestamp,
        record,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{answer, timed_out, FakeApi};
    use chrono::Utc;
    use std::collections::BTreeMap;

    #[tokio::test]
    async fn kibana_client_covers_errors_non_json_and_unrecognized_shapes() {
        let api = FakeApi::new(|req, _| {
            if req.url.contains("/s/timeout") {
                return Err(timed_out());
            }
            if req.url.contains("/s/nonjson") {
                return Ok(HttpResponse::new(
                    200,
                    "<html>hi</html>".to_owned(),
                    BTreeMap::new(),
                ));
            }
            if req.url.contains("/s/badshape") {
                return Ok(answer(200, &json!({ "unexpected": 1 })));
            }
            if req.url.contains("/s/badhits") {
                return Ok(answer(200, &json!({ "hits": { "hits": "nope" } })));
            }
            if req.url.contains("/s/nototal") {
                return Ok(answer(200, &json!({ "hits": { "hits": [] } })));
            }
            if req.url.contains("/s/numtotal") {
                return Ok(answer(
                    200,
                    &json!({ "hits": { "hits": [{ "_id": "1" }], "total": 7 } }),
                ));
            }
            Ok(answer(401, &json!({ "message": "denied" })))
        });

        let now = Utc::now();
        let window = FetchWindow {
            start: now - chrono::Duration::minutes(5),
            end: now,
        };

        let c_to = KibanaClient::new(
            "https://kb.test",
            "timeout",
            "k".into(),
            api.clone(),
            Duration::from_secs(5),
        );
        assert!(format!("{c_to:?}").contains("KibanaClient"));
        assert!(c_to.status().await.is_err());

        let c_nj = KibanaClient::new(
            "https://kb.test",
            "nonjson",
            "k".into(),
            api.clone(),
            Duration::from_secs(5),
        );
        assert!(c_nj.status().await.is_err());

        let c_bs = KibanaClient::new(
            "https://kb.test",
            "badshape",
            "k".into(),
            api.clone(),
            Duration::from_secs(5),
        );
        assert!(c_bs.status().await.is_err());

        let c_bh = KibanaClient::new(
            "https://kb.test",
            "badhits",
            "k".into(),
            api.clone(),
            Duration::from_secs(5),
        );
        assert!(c_bh
            .alerts(
                "2026-01-01T00:00:00Z",
                "2026-01-02T00:00:00Z",
                5,
                &["id1".into()]
            )
            .await
            .is_err());

        let c_nt = KibanaClient::new(
            "https://kb.test",
            "nototal",
            "k".into(),
            api.clone(),
            Duration::from_secs(5),
        );
        assert!(c_nt.count(window).await.is_err());

        let c_num = KibanaClient::new(
            "https://kb.test",
            "numtotal",
            "k".into(),
            api.clone(),
            Duration::from_secs(5),
        );
        assert_eq!(c_num.count(window).await.ok(), Some((7, true)));

        let c_401 = KibanaClient::new(
            "https://kb.test",
            "default",
            "k".into(),
            api,
            Duration::from_secs(5),
        );
        assert!(c_401.status().await.is_err());
    }
}
