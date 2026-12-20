//! CrowdSec's decision stream as a bouncer reads it (`CrowdSecDecisionStream.ts`, #11521):
//! `GET /v1/decisions/stream` with a bouncer's API key in `X-Api-Key`.

use http::Method;
use ou_security::log_parsers::js::{js_len, js_prefix, js_trim};
use ou_security::log_parsers::json::{self, JsValue};
use ou_security_connectors::crowdsec::{
    crowdsec_user_agent, normalize_lapi_url, parse_go_duration_ms,
};
use ou_security_connectors::redaction::{redact_text, safe_body, scrub};
use ou_security_connectors::transport::{HttpRequest, HttpResponse, MAX_QUOTED_BODY_LENGTH};
use ou_security_connectors::ConnectorTransport;
use std::time::Duration;

/// Endpoint path on LAPI (`CROWDSEC_DECISION_STREAM_PATH`).
pub const CROWDSEC_DECISION_STREAM_PATH: &str = "/v1/decisions/stream";
/// Prefix of OneUptime's own decisions (`CROWDSEC_ONEUPTIME_SCENARIO_PREFIX`).
pub const CROWDSEC_ONEUPTIME_SCENARIO_PREFIX: &str = "oneuptime/";
/// Scopes requested from the decision stream (`CROWDSEC_DECISION_STREAM_SCOPES`).
pub const CROWDSEC_DECISION_STREAM_SCOPES: &str = "ip,range";
/// Request timeout (`CROWDSEC_DECISION_STREAM_TIMEOUT_IN_MS`).
pub const CROWDSEC_DECISION_STREAM_TIMEOUT: Duration = Duration::from_secs(60);
/// Command printed in remediation hints (`THREAT_INTEL_CROWDSEC_ADD_BOUNCER_COMMAND`).
pub const THREAT_INTEL_CROWDSEC_ADD_BOUNCER_COMMAND: &str =
    "sudo cscli bouncers add oneuptime-threat-intel";
/// Remediation hint when a bouncer key is missing or refused (`CROWDSEC_BOUNCER_KEY_HINT`).
pub const CROWDSEC_BOUNCER_KEY_HINT: &str = "Add a bouncer of OneUptime's own on the CrowdSec host with `sudo cscli bouncers add oneuptime-threat-intel`, and paste the key it prints with the feed's Update Credentials. A key another bouncer uses would make each of them miss what the other was sent.";
/// `DATA_SOURCE_MAX_RESPONSE_SIZE_IN_BYTES` in MiB (10 MiB).
const MAX_RESPONSE_SIZE_MIB: u64 = 10;

/// One decision as the stream sends it (`CrowdSecStreamDecision`).
#[derive(Debug, Clone, PartialEq)]
pub struct CrowdSecStreamDecision {
    /// LAPI's numeric id of the decision.
    pub id: String,
    /// Who made it (`crowdsec`, `cscli`, `CAPI`, `lists`, `console`, ...).
    pub origin: String,
    /// Why (`crowdsecurity/ssh-bf`, `lists:firehol_level1`, ...).
    pub scenario: String,
    /// `Ip` or `Range` (or another scope from an older LAPI).
    pub scope: String,
    /// `ban`, `captcha`, or a custom type.
    pub decision_type: String,
    /// Address or range.
    pub value: String,
    /// Duration remaining as LAPI formatted it (`3h59m58s`).
    pub duration: String,
    /// Duration remaining in milliseconds; `None` if unreadable.
    pub duration_in_ms: Option<f64>,
    /// Optional decision UUID.
    pub uuid: String,
    /// True for a scenario in simulation (not enforced by CrowdSec).
    pub simulated: bool,
}

/// Decoded stream response (`CrowdSecDecisionStreamPage`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CrowdSecDecisionStreamPage {
    /// `"new"`: active decisions.
    pub added: Vec<CrowdSecStreamDecision>,
    /// `"deleted"`: ended/deleted decisions.
    pub deleted: Vec<CrowdSecStreamDecision>,
    /// Entries of either list that could not be parsed as a decision.
    pub unreadable: usize,
}

/// Builds the decision stream URL with the feed's query parameters
/// (`getCrowdSecDecisionStreamUrl`).
///
/// # Errors
///
/// When `lapi_url` is not a valid http(s) Local API URL.
pub fn crowdsec_decision_stream_url(lapi_url: &str, startup: bool) -> Result<String, String> {
    let base = normalize_lapi_url(lapi_url)?;
    let query = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("startup", if startup { "true" } else { "false" })
        .append_pair("dedup", "false")
        .append_pair("scopes", CROWDSEC_DECISION_STREAM_SCOPES)
        .append_pair(
            "scenarios_not_containing",
            CROWDSEC_ONEUPTIME_SCENARIO_PREFIX,
        )
        .finish();
    Ok(format!("{base}{CROWDSEC_DECISION_STREAM_PATH}?{query}"))
}

/// Whether a decision was made by OneUptime (`isOneUptimeDecision`).
pub fn is_oneuptime_decision(scenario: &str) -> bool {
    js_trim(scenario)
        .to_lowercase()
        .starts_with(CROWDSEC_ONEUPTIME_SCENARIO_PREFIX)
}

fn read_text(value: Option<&JsValue>) -> String {
    match value {
        Some(JsValue::String(text)) => js_trim(text).to_owned(),
        Some(JsValue::Number(number)) => {
            if number.fract() == 0.0 && number.is_finite() {
                format!("{:.0}", number)
            } else {
                number.to_string()
            }
        }
        _ => String::new(),
    }
}

fn is_decision_id(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit())
}

/// Parses one decision entry, or `None` when it is not a valid decision
/// (`readCrowdSecStreamDecision`).
pub fn read_crowdsec_stream_decision(entry: &JsValue) -> Option<CrowdSecStreamDecision> {
    let obj = entry.as_object()?;
    let id = read_text(obj.get("id"));
    let value = read_text(obj.get("value"));
    if !is_decision_id(&id) || value.is_empty() {
        return None;
    }
    let duration = read_text(obj.get("duration"));
    Some(CrowdSecStreamDecision {
        id,
        origin: read_text(obj.get("origin")),
        scenario: read_text(obj.get("scenario")),
        scope: read_text(obj.get("scope")),
        decision_type: read_text(obj.get("type")),
        value,
        duration_in_ms: parse_go_duration_ms(&duration),
        duration,
        uuid: read_text(obj.get("uuid")),
        simulated: obj.get("simulated") == Some(&JsValue::Bool(true)),
    })
}

/// Parses a stream response body into `added` and `deleted` decisions
/// (`readCrowdSecDecisionStream`).
///
/// # Errors
///
/// When the body is not a JSON object or `"new"` / `"deleted"` is neither `null` nor an array.
pub fn read_crowdsec_decision_stream(
    body: Option<&JsValue>,
) -> Result<CrowdSecDecisionStreamPage, String> {
    let Some(obj) = body.and_then(JsValue::as_object) else {
        return Err("The CrowdSec Local API answered with something other than its decision stream. Check the Local API URL: it is the address a bouncer reads, such as http://127.0.0.1:8080. A proxy in front of it may be answering in its place.".to_owned());
    };
    let mut page = CrowdSecDecisionStreamPage::default();
    for key in ["new", "deleted"] {
        let Some(entries) = obj.get(key) else {
            continue;
        };
        if matches!(entries, JsValue::Null) {
            continue;
        }
        let JsValue::Array(array) = entries else {
            return Err(format!(
                "The CrowdSec Local API's decision stream sent \"{key}\" as something other than a list of decisions."
            ));
        };
        let target = if key == "new" {
            &mut page.added
        } else {
            &mut page.deleted
        };
        for entry in array {
            if let Some(decision) = read_crowdsec_stream_decision(entry) {
                target.push(decision);
            } else {
                page.unreadable += 1;
            }
        }
    }
    Ok(page)
}

fn describe_response_body(response: &HttpResponse, api_key: &str) -> String {
    let body = safe_body(response, &[api_key]);
    match body.as_str() {
        "" => "(empty body)".to_owned(),
        body if js_len(body) > MAX_QUOTED_BODY_LENGTH => {
            format!("{}…", js_prefix(body, MAX_QUOTED_BODY_LENGTH))
        }
        body => body.to_owned(),
    }
}

/// Client for reading CrowdSec's `/v1/decisions/stream` as a bouncer (`CrowdSecDecisionStream`).
pub struct CrowdSecDecisionStream<'a> {
    transport: &'a dyn ConnectorTransport,
    lapi_url: String,
    api_key: String,
    user_agent: String,
}

impl std::fmt::Debug for CrowdSecDecisionStream<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CrowdSecDecisionStream")
            .field("lapi_url", &self.lapi_url)
            .field("user_agent", &self.user_agent)
            .finish_non_exhaustive()
    }
}

impl<'a> CrowdSecDecisionStream<'a> {
    /// Creates a stream reader for `lapi_url` authenticated with `api_key`.
    ///
    /// # Errors
    ///
    /// When `api_key` is empty or `lapi_url` is not a valid Local API URL.
    pub fn new(
        transport: &'a dyn ConnectorTransport,
        lapi_url: &str,
        api_key: &str,
    ) -> Result<Self, String> {
        if api_key.is_empty() {
            return Err(format!(
                "This CrowdSec feed has no bouncer API key. {CROWDSEC_BOUNCER_KEY_HINT}"
            ));
        }
        Ok(Self {
            transport,
            lapi_url: normalize_lapi_url(lapi_url)?,
            api_key: api_key.to_owned(),
            user_agent: crowdsec_user_agent(),
        })
    }

    /// Reads the stream (`startup=true` for a full read, `startup=false` for changes since the
    /// bouncer's last read).
    ///
    /// # Errors
    ///
    /// When LAPI cannot be reached, refuses the bouncer key, returns non-2xx, or returns an
    /// unrecognized payload.
    pub async fn read(&self, startup: bool) -> Result<CrowdSecDecisionStreamPage, String> {
        let url = crowdsec_decision_stream_url(&self.lapi_url, startup)?;
        let request = HttpRequest::new(Method::GET, url, CROWDSEC_DECISION_STREAM_TIMEOUT)
            .header("X-Api-Key", self.api_key.clone())
            .header("User-Agent", self.user_agent.clone())
            .header("Accept", "application/json");
        let response = self.transport.send(request).await.map_err(|error| {
            let message = scrub(&redact_text(&error.to_string()), &[self.api_key.as_str()]);
            let lower = message.to_lowercase();
            if lower.contains("maxcontentlength")
                || lower.contains("exceeds the maximum")
                || lower.contains("response too large")
            {
                format!(
                    "The CrowdSec Local API answered with more than {MAX_RESPONSE_SIZE_MIB}\u{00a0}MiB of decisions, more than one read takes."
                )
            } else {
                format!(
                    "The CrowdSec Local API could not be reached: {message} It listens on 127.0.0.1 unless told otherwise: set api.server.listen_uri in CrowdSec's config.yaml, and let OneUptime's addresses through your firewall."
                )
            }
        })?;

        let status = response.status;
        if matches!(status, 401 | 403) {
            return Err(format!(
                "The CrowdSec Local API refused the bouncer API key (HTTP {status}: {}). {CROWDSEC_BOUNCER_KEY_HINT}",
                describe_response_body(&response, &self.api_key)
            ));
        }
        if status == 404 {
            return Err("The CrowdSec Local API has no decision stream at this address (HTTP 404). Check the Local API URL: it is the address a bouncer reads, such as http://127.0.0.1:8080, without /v1.".to_owned());
        }
        if !(200..300).contains(&status) {
            return Err(format!(
                "The CrowdSec Local API's decision stream failed (HTTP {status}): {}.",
                describe_response_body(&response, &self.api_key)
            ));
        }
        let parsed = response
            .body_json
            .as_ref()
            .cloned()
            .or_else(|| json::parse(&response.body_text));
        read_crowdsec_decision_stream(parsed.as_ref())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decision_stream_url_normalizes_v1_and_sets_params() {
        let url = crowdsec_decision_stream_url("https://lapi.example.com:8080/v1/", true);
        assert_eq!(
            url.as_deref(),
            Ok("https://lapi.example.com:8080/v1/decisions/stream?startup=true&dedup=false&scopes=ip%2Crange&scenarios_not_containing=oneuptime%2F")
        );
    }

    #[test]
    fn reads_empty_null_and_populated_stream_pages() {
        let null_page = json::parse(r#"{"new":null,"deleted":null}"#);
        let read = read_crowdsec_decision_stream(null_page.as_ref());
        assert_eq!(read, Ok(CrowdSecDecisionStreamPage::default()));

        let body = json::parse(
            r#"{
                "new": [
                    {"id": 42, "origin": "crowdsec", "scenario": "crowdsecurity/ssh-bf", "scope": "Ip", "type": "ban", "value": "203.0.113.9", "duration": "3h59m58s", "simulated": false},
                    {"id": "not-a-number", "value": "1.2.3.4"}
                ],
                "deleted": [
                    {"id": 7, "origin": "CAPI", "scenario": "crowdsecurity/http-probing", "scope": "Ip", "type": "ban", "value": "198.51.100.1", "duration": "-1m"}
                ]
            }"#,
        );
        let page = read_crowdsec_decision_stream(body.as_ref());
        assert!(page.is_ok());
        if let Ok(page) = page {
            assert_eq!(page.added.len(), 1);
            assert_eq!(page.added[0].id, "42");
            assert_eq!(page.added[0].duration_in_ms, Some(14_398_000.0));
            assert_eq!(page.deleted.len(), 1);
            assert_eq!(page.deleted[0].id, "7");
            assert_eq!(page.unreadable, 1);
        }
    }
}
