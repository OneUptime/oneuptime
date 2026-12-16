//! Judging a probe's check against a monitor step's criteria, as Node's
//! `MonitorCriteriaEvaluator` judges its common path with
//! `Criteria/APIRequestCriteria` and `Criteria/CompareCriteria`: each filter
//! on the check alone, the criteria in order, the first one met deciding.
//!
//! What Node judges with stored history (filters evaluated over time, counted
//! over checks or compared with the previous check, and a criteria held until
//! its own recovery condition is met), with a script (JavaScript expressions)
//! or only in some hours is not judged here: it answers [`NotJudged`], so
//! nothing changes on a guess.

use crate::active_hours::is_criteria_active;
use crate::criteria_types::{
    extra_check_on, find_disk_metric, is_metric_backed_monitor_type, monitor_type,
    to_agent_disk_path,
};
use crate::evaluation_summary::{
    MonitorEvaluationCriteriaResult, MonitorEvaluationFilterResult, MonitorEvaluationSeries,
    MonitorEvaluationSeriesRow, MonitorEvaluationSummary,
};
use crate::grouping::{compute_series_fingerprint, WHOLE_MONITOR_FINGERPRINT};
use crate::history::{
    describe_recovered, describe_recovery_held, evaluate_over_time_filter_detailed,
    has_match_history, judge_match_history_window, match_history_filter_key,
    metric_name_for_filter, to_recovery_criteria, CriteriaInEffect, MonitorSeriesReader,
    MonitorStepSeriesScope, OverTimeOutcome,
};
use crate::js_expression::evaluate_javascript_expression;
use crate::receiving_coverage::{ReceivingCoverage, ReceivingSilence};
use chrono::{DateTime, Utc};
use ou_markdown::escape::{FeedMarkdown, MarkdownArg, MarkdownText};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, HashSet};
use uuid::Uuid;

/// The monitor types whose checks Node judges with `APIRequestCriteria`.
pub const REQUEST_MONITOR_TYPES: [&str; 5] = ["API", "Website", "IP", "Ping", "Port"];

/// What a filter checks (`CheckOn`), as Node stores it.
pub mod check_on {
    pub const IS_ONLINE: &str = "Is Online";
    pub const IS_REQUEST_TIMEOUT: &str = "Is Request Timeout";
    pub const RESPONSE_TIME: &str = "Response Time (in ms)";
    pub const RESPONSE_STATUS_CODE: &str = "Response Status Code";
    pub const RESPONSE_BODY: &str = "Response Body";
    pub const RESPONSE_HEADER: &str = "Response Header";
    pub const RESPONSE_HEADER_VALUE: &str = "Response Header Value";
    pub const PORT_DNS_LOOKUP_TIME: &str = "Port DNS Lookup Time (in ms)";
    pub const PORT_TCP_CONNECT_TIME: &str = "Port TCP Connect Time (in ms)";
    pub const PACKET_LOSS_PERCENT: &str = "Packet Loss (in %)";
    pub const JITTER: &str = "Jitter (in ms)";
    pub const JAVASCRIPT_EXPRESSION: &str = "JavaScript Expression";
    pub const EXPIRES_IN_HOURS: &str = "Expires In Hours";
    pub const EXPIRES_IN_DAYS: &str = "Expires In Days";
    pub const IS_SELF_SIGNED_CERTIFICATE: &str = "Is Self Signed Certificate";
    pub const IS_EXPIRED_CERTIFICATE: &str = "Is Expired Certificate";
    pub const IS_VALID_CERTIFICATE: &str = "Is Valid Certificate";
    pub const IS_NOT_A_VALID_CERTIFICATE: &str = "Is Not A Valid Certificate";
    pub const IS_REVOKED_CERTIFICATE: &str = "Is Revoked Certificate";
    pub const SUPPORTS_POST_QUANTUM_KEY_EXCHANGE: &str = "Supports Post-Quantum Key Exchange";
    pub const INCOMING_REQUEST: &str = "Incoming Request";
    pub const REQUEST_BODY: &str = "Request Body";
    pub const REQUEST_HEADER: &str = "Request Header";
    pub const REQUEST_HEADER_VALUE: &str = "Request Header Value";
}

/// The monitor type whose checks Node judges with `SSLMonitorCriteria`.
pub const SSL_CERTIFICATE: &str = "SSL Certificate";

/// The monitor type whose requests Node judges with `IncomingRequestCriteria`.
pub const INCOMING_REQUEST: &str = crate::incoming_request::INCOMING_REQUEST;

/// How a filter compares (`FilterType`), as Node stores it.
pub mod filter_type {
    pub const TRUE: &str = "True";
    pub const FALSE: &str = "False";
    pub const GREATER_THAN: &str = "Greater Than";
    pub const LESS_THAN: &str = "Less Than";
    pub const EQUAL_TO: &str = "Equal To";
    pub const NOT_EQUAL_TO: &str = "Not Equal To";
    pub const GREATER_THAN_OR_EQUAL_TO: &str = "Greater Than Or Equal To";
    pub const LESS_THAN_OR_EQUAL_TO: &str = "Less Than Or Equal To";
    pub const CONTAINS: &str = "Contains";
    pub const NOT_CONTAINS: &str = "Not Contains";
    pub const RECEIVED_IN_MINUTES: &str = "Recieved In Minutes";
    pub const NOT_RECEIVED_IN_MINUTES: &str = "Not Recieved In Minutes";
}

/// A criteria this port cannot judge the way Node does; the reason names it.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct NotJudged(pub String);

/// A criteria met by a check: its id, the criteria as stored, and why it was
/// met, written as Node writes a root cause.
#[derive(Debug, Clone, PartialEq)]
pub struct MetCriteria {
    pub criteria_id: String,
    pub criteria: Map<String, Value>,
    pub root_cause: String,
}

/// One per-series (or per-disk / per-log-group) criteria match produced by
/// `judge_step_async` when evaluating grouped metrics, Server `*` wildcard disks,
/// or grouped Logs / Traces monitors.
#[derive(Debug, Clone, PartialEq)]
pub struct PerSeriesMatch {
    pub criteria_id: String,
    pub criteria: Map<String, Value>,
    pub fingerprint: String,
    pub labels: Map<String, Value>,
    pub context: Option<Map<String, Value>>,
    pub root_cause: String,
}

/// What a step's criteria made of a check (`processMonitorStep`): the first
/// criteria met, which decides incidents and alerts, and the criteria whose
/// status the monitor takes (the first met that changes the status).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct StepVerdict {
    pub first_met: Option<MetCriteria>,
    pub status_met: Option<MetCriteria>,
    pub met: Vec<MetCriteria>,
    /// True when `judge_step_async` evaluated independent series/disks/groups.
    pub per_series_mode: bool,
    /// IDs of enabled active criteria evaluated during this per-series run.
    pub evaluated_criteria_ids: Vec<String>,
    /// Per-series matches ordered by criteria priority (highest priority first).
    pub series_matches: Vec<PerSeriesMatch>,
    /// When `Some(fps)` (Logs `resolvedByAttributes`), ONLY open records whose
    /// `seriesFingerprint` is in `fps` may auto-resolve; silence never auto-resolves.
    pub explicit_resolved_fingerprints: Option<Vec<String>>,
}

/// The monitor a check is judged for, and when (certificate expiry is
/// judged against the time of judging, as Node judges it).
#[derive(Debug, Clone, Copy)]
pub struct JudgedMonitor<'a> {
    pub monitor_type: &'a str,
    pub now: DateTime<Utc>,
}

fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(flag)) => *flag,
        Some(Value::Number(number)) => number.as_f64().is_some_and(|n| n != 0.0 && !n.is_nan()),
        Some(Value::String(text)) => !text.is_empty(),
        Some(_) => true,
    }
}

fn text_of<'a>(map: &'a Map<String, Value>, key: &str) -> &'a str {
    map.get(key).and_then(Value::as_str).unwrap_or_default()
}

/// A JS number as `String(n)` writes it, for the values checks carry.
pub fn js_number(value: f64) -> String {
    crate::json::js_number_text(value)
}

/// A threshold read as `CompareCriteria.convertToNumber` reads it: text
/// through `parseInt`, anything else not a number is none.
pub fn convert_to_number(value: Option<&Value>) -> Option<f64> {
    match value? {
        Value::Number(number) => number.as_f64().filter(|n| !n.is_nan()),
        Value::String(text) => parse_int(text),
        _ => None,
    }
}

/// JavaScript's `parseInt(text)`: leading blanks, a sign, then the longest run
/// of digits (hexadecimal after `0x`); none is `NaN`.
fn parse_int(text: &str) -> Option<f64> {
    let trimmed = text.trim_start();
    let (negative, unsigned) = match trimmed.as_bytes().first() {
        Some(b'-') => (true, &trimmed[1..]),
        Some(b'+') => (false, &trimmed[1..]),
        _ => (false, trimmed),
    };
    let (radix, digits) = match unsigned.get(..2) {
        Some("0x" | "0X") => (16, &unsigned[2..]),
        _ => (10, unsigned),
    };
    let run: String = digits.chars().take_while(|c| c.is_digit(radix)).collect();
    let magnitude =
        run.chars()
            .filter_map(|c| c.to_digit(radix))
            .fold(None, |total: Option<f64>, digit| {
                Some(total.unwrap_or(0.0) * f64::from(radix) + f64::from(digit))
            })?;
    Some(if negative { -magnitude } else { magnitude })
}

/// A JS value as `String(value)` writes a threshold.
fn js_string(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Number(number) => number.as_f64().map(js_number).unwrap_or_default(),
        Value::Bool(flag) => flag.to_string(),
        Value::Null => "null".to_string(),
        Value::Array(_) | Value::Object(_) => value.to_string(),
    }
}

/// A single value in a finding (`formatSingleValue`): whole numbers as they
/// are, others to two places.
fn format_single_value(value: f64) -> String {
    if value.fract() == 0.0 {
        return js_number(value);
    }
    format!("{value:.2}")
        .parse::<f64>()
        .map(js_number)
        .unwrap_or_default()
}

/// `compareCriteriaNumbers` on a single reading: the finding when met,
/// worded as `getCompareSentence` words it.
fn compare_numbers(
    label: &str,
    value: Option<f64>,
    threshold: Option<f64>,
    filter_type: &str,
) -> Option<String> {
    let value = value.filter(|value| value.is_finite())?;
    let threshold = threshold?;
    let (met, comparison) = match filter_type {
        filter_type::GREATER_THAN => (value > threshold, "above the"),
        filter_type::GREATER_THAN_OR_EQUAL_TO => (value >= threshold, "at or above the"),
        filter_type::LESS_THAN => (value < threshold, "below the"),
        filter_type::LESS_THAN_OR_EQUAL_TO => (value <= threshold, "at or below the"),
        filter_type::EQUAL_TO => (value == threshold, "equal to the"),
        filter_type::NOT_EQUAL_TO => (value != threshold, "different from the"),
        _ => return None,
    };
    let (value, threshold) = (format_single_value(value), format_single_value(threshold));
    met.then(|| format!("{label} was {value}, {comparison} {threshold} threshold."))
}

/// `compareCriteriaBoolean` on a single reading: the finding when met.
fn compare_boolean(label: &str, value: Option<&Value>, filter_type: &str) -> Option<String> {
    let value = value?.as_bool()?;
    let wanted = match filter_type {
        filter_type::TRUE => true,
        filter_type::FALSE => false,
        _ => return None,
    };
    (value == wanted).then(|| format!("{label} is {wanted}."))
}

fn number_at(response: &Value, pointer: &str) -> Option<f64> {
    response.pointer(pointer).and_then(Value::as_f64)
}

/// The response body as Node compares it: objects as JSON, nothing when empty.
fn body_text(response: &Value) -> Option<String> {
    match response.get("responseBody")? {
        Value::String(text) => Some(text.clone()),
        body @ (Value::Object(_) | Value::Array(_)) => Some(body.to_string()),
        _ => None,
    }
    .filter(|text| !text.is_empty())
}

/// A response's header names or values, lowercased as Node reads them.
fn header_texts(response: &Value, names: bool) -> Vec<String> {
    response
        .get("responseHeaders")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .map(|(name, value)| {
            let text = if names {
                name.clone()
            } else {
                js_string(value)
            };
            text.to_lowercase()
        })
        .collect()
}

/// A text filter (`Contains` / `Not Contains`): its finding when met.
///
/// Node lowercases the header names and values it reads but not the text a
/// filter asks for, so a filter written `Content-Type` never finds the header;
/// this compares the filter's text lowercased too.
fn compare_text(
    found: &[String],
    wanted: &Value,
    filter_type: &str,
    sentences: (&str, &str),
) -> Option<String> {
    if !truthy(Some(wanted)) {
        return None;
    }
    let text = js_string(wanted);
    let lowered = text.to_lowercase();
    let has = found.contains(&lowered);
    match filter_type {
        filter_type::CONTAINS if has => Some(sentences.0.replace("{{text}}", &text)),
        filter_type::NOT_CONTAINS if !has => Some(sentences.1.replace("{{text}}", &text)),
        _ => None,
    }
}

/// Whether Node judges the filter with what it stored of earlier checks.
fn is_judged_over_time(filter: &Map<String, Value>) -> bool {
    truthy(filter.get("evaluateOverTime")) && truthy(filter.get("evaluateOverTimeOptions"))
}

/// What every filter needs before it is judged on the check alone.
fn judged_on_the_check(filter: &Map<String, Value>) -> Result<(), NotJudged> {
    let check_on = text_of(filter, "checkOn");
    if check_on == check_on::JAVASCRIPT_EXPRESSION {
        return Err(NotJudged(
            "a JavaScript expression filter runs in Node's script sandbox".to_string(),
        ));
    }
    if is_judged_over_time(filter) {
        return Err(NotJudged(format!(
            "the \"{check_on}\" filter is evaluated over time, from checks stored in ClickHouse"
        )));
    }
    Ok(())
}

/// One filter on a request monitor's check (`APIRequestCriteria`): the
/// finding when met, `None` when not.
pub fn judge_request_filter(
    response: &Value,
    filter: &Map<String, Value>,
) -> Result<Option<String>, NotJudged> {
    judged_on_the_check(filter)?;
    let check_on = text_of(filter, "checkOn");
    let filter_type = text_of(filter, "filterType");
    let threshold = filter.get("value");
    let number = |pointer: &str| number_at(response, pointer);
    let finding = match check_on {
        check_on::IS_ONLINE => compare_boolean(check_on, response.get("isOnline"), filter_type),
        check_on::IS_REQUEST_TIMEOUT => {
            compare_boolean(check_on, response.get("isTimeout"), filter_type)
        }
        check_on::RESPONSE_TIME => compare_numbers(
            check_on,
            number("/responseTimeInMs"),
            convert_to_number(threshold),
            filter_type,
        ),
        check_on::PORT_DNS_LOOKUP_TIME => compare_numbers(
            check_on,
            number("/portTimings/dnsLookupInMs"),
            convert_to_number(threshold),
            filter_type,
        ),
        check_on::PORT_TCP_CONNECT_TIME => compare_numbers(
            check_on,
            number("/portTimings/tcpConnectInMs"),
            convert_to_number(threshold),
            filter_type,
        ),
        check_on::PACKET_LOSS_PERCENT => compare_numbers(
            check_on,
            number("/pingResponse/packetLossPercent"),
            convert_to_number(threshold),
            filter_type,
        ),
        check_on::JITTER => compare_numbers(
            check_on,
            number("/pingResponse/jitterInMs"),
            convert_to_number(threshold),
            filter_type,
        ),
        check_on::RESPONSE_STATUS_CODE => compare_numbers(
            check_on,
            number("/responseCode").filter(|code| *code != 0.0),
            convert_to_number(threshold),
            filter_type,
        ),
        check_on::RESPONSE_BODY => body_text(response).and_then(|body| {
            let wanted = threshold.filter(|value| truthy(Some(value)))?;
            let has = body.contains(&js_string(wanted));
            let text = js_string(wanted);
            match filter_type {
                filter_type::CONTAINS if has => Some(format!("Response body contains {text}.")),
                filter_type::NOT_CONTAINS if !has => {
                    Some(format!("Response body does not contain {text}."))
                }
                _ => None,
            }
        }),
        check_on::RESPONSE_HEADER => threshold.and_then(|wanted| {
            compare_text(
                &header_texts(response, true),
                wanted,
                filter_type,
                (
                    "The response has the header {{text}}.",
                    "The response does not have the header {{text}}.",
                ),
            )
        }),
        check_on::RESPONSE_HEADER_VALUE => threshold.and_then(|wanted| {
            compare_text(
                &header_texts(response, false),
                wanted,
                filter_type,
                (
                    "A response header has the value {{text}}.",
                    "No response header has the value {{text}}.",
                ),
            )
        }),
        _ => None,
    };
    Ok(finding)
}

/// A heartbeat filter's window in minutes, as `IncomingRequestCriteria`
/// reads it: text through `parseInt`, and no window when it is none or zero.
pub fn heartbeat_minutes(value: Option<&Value>) -> Option<f64> {
    if !truthy(value) {
        return None;
    }
    match value? {
        Value::String(text) => parse_int(text),
        Value::Number(number) => number.as_f64(),
        _ => None,
    }
    .filter(|minutes| *minutes != 0.0)
}

/// How many whole minutes passed between two times, either way round
/// (`OneUptimeDate.getDifferenceInMinutes`).
pub fn minutes_between(earlier: DateTime<Utc>, later: DateTime<Utc>) -> i64 {
    (later - earlier).num_milliseconds().abs() / 60_000
}

/// A request's body as `IncomingRequestCriteria` searches it: an object as
/// its JSON, nothing as empty text. Node fails on a body that is another
/// JSON value (a number has no `includes`); it is searched as its text here.
fn request_body_text(request: &Value) -> String {
    match request.get("requestBody") {
        Some(Value::String(text)) => text.clone(),
        Some(body @ (Value::Object(_) | Value::Array(_))) => body.to_string(),
        Some(body) if truthy(Some(body)) => js_string(body),
        _ => String::new(),
    }
}

/// One filter on an Incoming Request monitor's request
/// (`IncomingRequestCriteria`): the finding when met, `None` when not.
///
/// When the request was last received is measured as if OneUptime had been
/// receiving requests all the while: what Node reads of the times it was not
/// (`ReceivingCoverage`) is not ported, and Node measures the same way when
/// it cannot read them.
pub fn judge_incoming_request_filter(
    request: &Value,
    filter: &Map<String, Value>,
    now: DateTime<Utc>,
) -> Result<Option<String>, NotJudged> {
    judged_on_the_check(filter)?;
    let check_on = text_of(filter, "checkOn");
    let filter_type = text_of(filter, "filterType");
    let value = filter.get("value");
    let finding = match check_on {
        check_on::IS_ONLINE => compare_boolean(check_on, request.get("isOnline"), filter_type),
        check_on::IS_REQUEST_TIMEOUT => {
            compare_boolean(check_on, request.get("isTimeout"), filter_type)
        }
        check_on::INCOMING_REQUEST => {
            let received_at = date_at(request.get("incomingRequestReceivedAt"));
            let checked_at = date_at(request.get("checkedAt")).unwrap_or(now);
            match (heartbeat_minutes(value), received_at) {
                (Some(minutes), Some(received_at)) => {
                    let silence = minutes_between(received_at, checked_at);
                    let last_received = format!("It was received {silence} minutes ago.");
                    let window = js_number(minutes);
                    let silence = silence as f64;
                    match filter_type {
                        filter_type::RECEIVED_IN_MINUTES if silence <= minutes => Some(format!(
                            "Incoming request / heartbeat received in {window} minutes. {last_received}"
                        )),
                        filter_type::NOT_RECEIVED_IN_MINUTES if silence > minutes => Some(format!(
                            "Incoming request / heartbeat not received in {window} minutes. {last_received}"
                        )),
                        _ => None,
                    }
                }
                _ => None,
            }
        }
        check_on::REQUEST_BODY => value
            .filter(|value| truthy(Some(value)))
            .and_then(|wanted| {
                let text = js_string(wanted);
                let has = request_body_text(request).contains(&text);
                match filter_type {
                    filter_type::CONTAINS if has => Some(format!("Request body contains {text}.")),
                    filter_type::NOT_CONTAINS if !has => {
                        Some(format!("Request body does not contain {text}."))
                    }
                    _ => None,
                }
            }),
        check_on::REQUEST_HEADER | check_on::REQUEST_HEADER_VALUE => {
            let wanted = value
                .and_then(Value::as_str)
                .filter(|text| !text.is_empty());
            wanted.and_then(|text| {
                let lowered = text.to_lowercase();
                let names = check_on == check_on::REQUEST_HEADER;
                let has = request
                    .get("requestHeaders")
                    .and_then(Value::as_object)
                    .into_iter()
                    .flatten()
                    .any(|(name, header)| {
                        let found = if names {
                            name.clone()
                        } else {
                            js_string(header)
                        };
                        found.to_lowercase() == lowered
                    });
                let what = if names {
                    "Request header"
                } else {
                    "Request header value"
                };
                match filter_type {
                    filter_type::CONTAINS if has => Some(format!("{what} contains {text}.")),
                    filter_type::NOT_CONTAINS if !has => {
                        Some(format!("{what} does not contain {text}."))
                    }
                    _ => None,
                }
            })
        }
        _ => None,
    };
    Ok(finding)
}

/// A date as a check carries it: ISO text, or tagged `{"_type": "DateTime", "value"}`.
pub fn date_at(value: Option<&Value>) -> Option<DateTime<Utc>> {
    let value = value?;
    let text = value.get("value").unwrap_or(value).as_str()?;
    DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|date| date.with_timezone(&Utc))
}

/// The certificate a check read, when it read one (`sslResponse`, truthy).
fn certificate_of(response: &Value) -> Option<&Value> {
    response.get("sslResponse").filter(|ssl| truthy(Some(ssl)))
}

/// Whether the certificate checked is valid (`isValidCertificate`).
fn is_valid_certificate(response: &Value, now: DateTime<Utc>) -> bool {
    let Some(ssl) = certificate_of(response) else {
        return false;
    };
    if !truthy(response.get("isOnline")) {
        return false;
    }
    // Node: `isValidCertificate !== undefined`, so a null one is not valid.
    if let Some(valid) = ssl.get("isValidCertificate") {
        return truthy(Some(valid));
    }
    !truthy(ssl.get("isSelfSigned")) && date_at(ssl.get("expiresAt")).is_some_and(|at| at > now)
}

/// Why the certificate is not valid (`invalidCertificateReason`).
fn invalid_certificate_reason(response: &Value, now: DateTime<Utc>) -> Result<String, NotJudged> {
    if !truthy(response.get("isOnline")) {
        return Ok(
            "SSL certificate could not be checked because the endpoint is not reachable."
                .to_string(),
        );
    }
    let Some(ssl) = certificate_of(response) else {
        return Ok("SSL certificate is not valid.".to_string());
    };
    if let Some(error) = ssl
        .get("certificateValidationError")
        .filter(|error| truthy(Some(error)))
    {
        return Ok(format!(
            "SSL certificate is not valid: {}",
            js_string(error)
        ));
    }
    if is_revoked_certificate(ssl) {
        return Ok(format!(
            "SSL certificate is not valid: the certificate {}.",
            describe_revocation(ssl)
        ));
    }
    if truthy(ssl.get("isSelfSigned")) {
        return Ok("SSL certificate is not valid: the certificate is self signed.".to_string());
    }
    if date_at(ssl.get("expiresAt")).is_some_and(|at| at < now) {
        return Ok("SSL certificate is not valid: the certificate has expired.".to_string());
    }
    Ok("SSL certificate is not valid.".to_string())
}

/// Whether `sslResponse` says the certificate was revoked (`isRevokedCertificate`).
fn is_revoked_certificate(ssl: &Value) -> bool {
    ssl.get("revocationStatus").and_then(Value::as_str) == Some("Revoked")
}

/// Formats revocation timestamp and reason matching Node's `SSLMonitorCriteria.describeRevocation`:
/// `"has been revoked by its issuer[ on YYYY-MM-DD HH:MM:SS UTC][ (reason: <why>)]"`.
pub fn describe_revocation(ssl: &Value) -> String {
    let mut description = "has been revoked by its issuer".to_string();
    if let Some(revoked_at) = date_at(ssl.get("revokedAt")) {
        description.push_str(&format!(
            " on {} UTC",
            revoked_at.format("%Y-%m-%d %H:%M:%S")
        ));
    }
    if let Some(reason) = ssl
        .get("revocationReason")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|r| !r.is_empty())
    {
        description.push_str(&format!(" (reason: {reason})"));
    }
    description
}

/// A two-way certificate filter: the finding for the state the filter asks for.
fn two_way(state: bool, filter_type: &str, when_true: &str, when_false: &str) -> Option<String> {
    match (state, filter_type) {
        (true, filter_type::TRUE) => Some(when_true.to_string()),
        (false, filter_type::FALSE) => Some(when_false.to_string()),
        _ => None,
    }
}

const VALID_CERTIFICATE: &str = "SSL certificate is valid.";

/// One filter on a certificate monitor's check (`SSLMonitorCriteria`).
pub fn judge_certificate_filter(
    response: &Value,
    filter: &Map<String, Value>,
    now: DateTime<Utc>,
) -> Result<Option<String>, NotJudged> {
    judged_on_the_check(filter)?;
    let check_on = text_of(filter, "checkOn");
    let filter_type = text_of(filter, "filterType");
    let ssl = certificate_of(response);
    let expires_at = date_at(ssl.and_then(|ssl| ssl.get("expiresAt")));
    // moment's diff in whole units, cut toward zero.
    let until_expiry =
        |unit_ms: i64| expires_at.map(|at| ((at - now).num_milliseconds() / unit_ms) as f64);
    let valid = is_valid_certificate(response, now);
    match check_on {
        check_on::IS_ONLINE => Ok(compare_boolean(
            check_on,
            response.get("isOnline"),
            filter_type,
        )),
        check_on::IS_REQUEST_TIMEOUT => Ok(compare_boolean(
            check_on,
            response.get("isTimeout"),
            filter_type,
        )),
        check_on::IS_VALID_CERTIFICATE => match (valid, filter_type) {
            (true, filter_type::TRUE) => Ok(Some(VALID_CERTIFICATE.to_string())),
            (false, filter_type::FALSE) => invalid_certificate_reason(response, now).map(Some),
            _ => Ok(None),
        },
        check_on::IS_NOT_A_VALID_CERTIFICATE => match (valid, filter_type) {
            (false, filter_type::TRUE) => invalid_certificate_reason(response, now).map(Some),
            (true, filter_type::FALSE) => Ok(Some(VALID_CERTIFICATE.to_string())),
            _ => Ok(None),
        },
        check_on::IS_SELF_SIGNED_CERTIFICATE => Ok(two_way(
            truthy(ssl.and_then(|ssl| ssl.get("isSelfSigned"))),
            filter_type,
            "SSL Certificate is self signed.",
            "SSL Certificate is not self signed.",
        )),
        check_on::IS_EXPIRED_CERTIFICATE => Ok(two_way(
            expires_at.is_some_and(|at| at < now),
            filter_type,
            "SSL certificate is expired.",
            "SSL certificate is not expired.",
        )),
        check_on::EXPIRES_IN_HOURS => Ok(compare_numbers(
            check_on,
            until_expiry(3_600_000),
            convert_to_number(filter.get("value")),
            filter_type,
        )),
        check_on::EXPIRES_IN_DAYS => Ok(compare_numbers(
            check_on,
            until_expiry(86_400_000),
            convert_to_number(filter.get("value")),
            filter_type,
        )),
        check_on::IS_REVOKED_CERTIFICATE => {
            let revoked = ssl.is_some_and(is_revoked_certificate);
            match (revoked, filter_type) {
                (true, filter_type::TRUE) => {
                    Ok(ssl.map(|s| format!("SSL certificate {}.", describe_revocation(s))))
                }
                (false, filter_type::FALSE) => {
                    Ok(Some("SSL certificate is not revoked.".to_string()))
                }
                _ => Ok(None),
            }
        }
        check_on::SUPPORTS_POST_QUANTUM_KEY_EXCHANGE => {
            if !truthy(response.get("isOnline")) {
                return Ok(None);
            }
            let Some(ssl) = ssl else {
                return Ok(None);
            };
            let Some(supports_pqc) = ssl
                .get("supportsPostQuantumKeyExchange")
                .and_then(Value::as_bool)
            else {
                return Ok(None);
            };
            match (supports_pqc, filter_type) {
                (true, filter_type::TRUE) => {
                    let group = ssl
                        .get("postQuantumKeyExchangeGroup")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|g| !g.is_empty());
                    let msg = match group {
                        Some(g) => format!(
                            "Endpoint supports post-quantum hybrid TLS key exchange ({g})."
                        ),
                        None => {
                            "Endpoint supports post-quantum hybrid TLS key exchange.".to_string()
                        }
                    };
                    Ok(Some(msg))
                }
                (false, filter_type::FALSE) => Ok(Some(
                    "Endpoint does not support post-quantum hybrid TLS key exchange (classical key exchange only)."
                        .to_string(),
                )),
                _ => Ok(None),
            }
        }
        _ => Ok(None),
    }
}

/// One filter on a check, by the monitor's type.
pub fn judge_filter(
    monitor: JudgedMonitor<'_>,
    response: &Value,
    filter: &Map<String, Value>,
) -> Result<Option<String>, NotJudged> {
    if REQUEST_MONITOR_TYPES.contains(&monitor.monitor_type) {
        return judge_request_filter(response, filter);
    }
    if monitor.monitor_type == SSL_CERTIFICATE {
        return judge_certificate_filter(response, filter, monitor.now);
    }
    if monitor.monitor_type == INCOMING_REQUEST {
        return judge_incoming_request_filter(response, filter, monitor.now);
    }
    crate::criteria_types::judge_extended_filter(monitor, response, filter)
}

/// A criteria's filters on a check (`isMonitorInstanceCriteriaFiltersMet`):
/// what was met, written as Node writes it, or `None` when the criteria is
/// not met. `All` (the default) needs every filter and at least one; `Any`
/// takes the first filter met.
pub fn judge_criteria(
    monitor: JudgedMonitor<'_>,
    response: &Value,
    criteria: &Map<String, Value>,
) -> Result<Option<String>, NotJudged> {
    let filters: Vec<&Map<String, Value>> = criteria
        .get("filters")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_object)
        .collect();
    let mut findings: Vec<Option<String>> = Vec::with_capacity(filters.len());
    for filter in &filters {
        findings.push(judge_filter(monitor, response, filter)?);
    }
    let met: Vec<&String> = findings.iter().flatten().collect();
    if text_of(criteria, "filterCondition") == "Any" {
        return Ok(met
            .first()
            .map(|finding| FeedMarkdown::template(&["", ""], &[MarkdownArg::Text(finding)]))
            .map(MarkdownText::into_string));
    }
    if filters.is_empty() || met.len() < filters.len() {
        return Ok(None);
    }
    let items: Vec<MarkdownText> = met
        .iter()
        .map(|finding| FeedMarkdown::template(&["\n- ", ""], &[MarkdownArg::Text(finding)]))
        .collect();
    let args: Vec<MarkdownArg<'_>> = items.iter().map(MarkdownArg::Markdown).collect();
    let joined = FeedMarkdown::join(&args, "");
    Ok(Some(
        FeedMarkdown::template(&["All filters met.", ""], &[MarkdownArg::Markdown(&joined)])
            .into_string(),
    ))
}

/// Whether meeting the criteria changes the monitor's status.
pub fn changes_monitor_status(criteria: &Map<String, Value>) -> bool {
    truthy(criteria.get("changeMonitorStatus")) && truthy(criteria.get("monitorStatusId"))
}

/// An id as stored in a step: bare, or wrapped as `{"_type": "ObjectID", "value"}`.
pub fn stored_id(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::String(id) => Some(id.clone()),
        Value::Object(wrapped) => wrapped
            .get("value")
            .and_then(Value::as_str)
            .map(str::to_string),
        _ => None,
    }
    .filter(|id| !id.is_empty())
}

/// A typed value as stored in a step (`URL`, `Hostname`, `IP`, `Port`), as
/// Node's `toString` writes it.
fn typed_text(value: Option<&Value>) -> Option<String> {
    let value = value?;
    let inner = value.get("value").unwrap_or(value);
    match inner {
        Value::String(text) => Some(text.clone()),
        Value::Number(number) => number.as_f64().map(js_number),
        _ => None,
    }
    .filter(|text| !text.is_empty())
}

/// A destination URL as Request Details in root causes writes it: userinfo
/// passwords, query strings, and fragments replaced with `[REDACTED]`.
/// (Check logs and evidence use selective masking via [`crate::evidence_redaction::redact_url`].)
pub fn redact_destination(url: &str) -> String {
    const REDACTED: &str = "[REDACTED]";
    let Some(scheme_end) = url.find("://") else {
        return url.to_string();
    };
    let authority_start = scheme_end + 3;
    let rest = &url[authority_start..];
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    let authority = match authority.rfind('@') {
        Some(at) => {
            let user_info = &authority[..at];
            let masked = match user_info.find(':') {
                Some(colon) => format!("{}:{REDACTED}", &user_info[..colon]),
                None => REDACTED.to_string(),
            };
            format!("{masked}{}", &authority[at..])
        }
        None => authority.to_string(),
    };
    let tail = &rest[authority_end..];
    let tail = match tail.find(['?', '#']) {
        Some(cut) => format!("{}{}{REDACTED}", &tail[..cut], &tail[cut..=cut]),
        None => tail.to_string(),
    };
    format!("{}{authority}{tail}", &url[..authority_start])
}

/// A response time as the root cause writes it (`formatMilliseconds`).
pub fn format_milliseconds(value: f64) -> String {
    let places = if value < 100.0 {
        2
    } else if value < 1000.0 {
        1
    } else {
        0
    };
    format!("{value:.places$} ms")
}

fn detail(label: &str, value: &str) -> MarkdownText {
    FeedMarkdown::template(&[label, ""], &[MarkdownArg::Text(value)])
}

fn section(heading: &str, details: &[MarkdownText]) -> Option<MarkdownText> {
    if details.is_empty() {
        return None;
    }
    let args: Vec<MarkdownArg<'_>> = details.iter().map(MarkdownArg::Markdown).collect();
    let joined = FeedMarkdown::join(&args, "\n");
    Some(FeedMarkdown::template(
        &[heading, ""],
        &[MarkdownArg::Markdown(&joined)],
    ))
}

/// What the root cause says of the request and the response
/// (`buildRootCauseContext`). Preserves byte-for-byte parity for HTTP/Ping/IP/Port/SSL
/// request monitors and adds rich per-type evidence (metric name, unit, series,
/// probe, device, database, DNS, NTP, status page, server, probe status) for all
/// other monitor types (`#14433` Finding 3).
pub fn request_context(
    monitor: JudgedMonitor<'_>,
    step: &Map<String, Value>,
    response: &Value,
) -> Option<MarkdownText> {
    if !matches!(
        monitor.monitor_type,
        "API"
            | "Website"
            | "Ping"
            | "IP"
            | "Port"
            | "SSL Certificate"
            | "Synthetic Monitor"
            | "Custom JavaScript Code"
    ) {
        if let Some(rich) = rich_non_request_context(monitor, step, response) {
            return Some(rich);
        }
    }

    let mut request = Vec::new();
    let destination = typed_text(step.get("monitorDestination"))
        .or_else(|| typed_text(response.get("monitorDestination")));
    request.extend(destination.map(|destination| {
        let shown = if destination.contains("://") {
            redact_destination(&destination)
        } else {
            destination
        };
        detail("- Destination: ", &shown)
    }));
    let port = typed_text(response.get("monitorDestinationPort"))
        .or_else(|| typed_text(step.get("monitorDestinationPort")));
    request.extend(port.map(|port| detail("- Destination Port: ", &port)));
    if monitor.monitor_type == "API" {
        let method = step
            .get("requestType")
            .map_or("undefined".to_string(), js_string);
        request.push(detail("- Request Method: ", &method));
    }

    let mut snapshot = Vec::new();
    let code = response.get("responseCode").filter(|code| !code.is_null());
    snapshot.extend(code.map(|code| detail("- Response Status Code: ", &js_string(code))));
    let time = number_at(response, "/responseTimeInMs").filter(|time| !time.is_nan());
    snapshot.extend(time.map(|time| detail("- Response Time: ", &format_milliseconds(time))));
    let timed_out = response.get("isTimeout").and_then(Value::as_bool);
    snapshot.extend(timed_out.map(|flag| detail("- Timed Out: ", if flag { "Yes" } else { "No" })));
    let attempts = response
        .get("totalAttempts")
        .filter(|value| !value.is_null());
    snapshot.extend(attempts.map(|value| detail("- Attempts: ", &js_string(value))));

    let mut failure = Vec::new();
    let failed = response
        .get("requestFailedDetails")
        .and_then(Value::as_object);
    for (key, label) in [
        ("failedPhase", "- Failed Phase: "),
        ("errorCode", "- Error Code: "),
        ("errorDescription", "- Error Description: "),
        ("rawErrorMessage", "- Raw Error Message: "),
    ] {
        let value = failed
            .and_then(|failed| failed.get(key))
            .filter(|value| truthy(Some(value)));
        failure.extend(value.map(|value| detail(label, &js_string(value))));
    }

    let sections: Vec<MarkdownText> = [
        section("**Request Details**\n", &request),
        section("\n\n**Response Snapshot**\n", &snapshot),
        section("\n\n**Request Failed Details**\n", &failure),
    ]
    .into_iter()
    .flatten()
    .collect();
    if sections.is_empty() {
        return None;
    }
    let args: Vec<MarkdownArg<'_>> = sections.iter().map(MarkdownArg::Markdown).collect();
    Some(FeedMarkdown::join(&args, "\n"))
}

/// Rich per-type root-cause context for Metrics/Infra, Network Device, Server,
/// Database, SQL Query, DNS/DNSSEC/Domain/NTP, External Status Page, Probe Status,
/// Incoming Request/Email, and Logs/Traces/Exceptions (`#14433` Finding 3).
fn rich_non_request_context(
    monitor: JudgedMonitor<'_>,
    step: &Map<String, Value>,
    response: &Value,
) -> Option<MarkdownText> {
    let mut details: Vec<MarkdownText> = Vec::new();
    let mtype = monitor.monitor_type;

    if let Some(probe_name) = response
        .get("probeName")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        details.push(detail("- Probe: ", probe_name));
    }

    if is_metric_backed_monitor_type(mtype) {
        let metric_name = response
            .pointer("/metricViewConfig/queryConfigs/0/metricQueryData/filterData/metricName")
            .or_else(|| {
                step.get("metricMonitor").and_then(|v| {
                    v.pointer(
                        "/metricViewConfig/queryConfigs/0/metricQueryData/filterData/metricName",
                    )
                })
            })
            .or_else(|| response.get("metricName"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if let Some(name) = metric_name {
            details.push(detail("- Metric: ", name));
        }
        let unit = response
            .pointer("/metricViewConfig/queryConfigs/0/metricQueryData/filterData/unit")
            .or_else(|| response.get("unit"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if let Some(u) = unit {
            details.push(detail("- Unit: ", u));
        }
        if let Some(series_labels) = response
            .get("seriesLabels")
            .and_then(Value::as_object)
            .filter(|m| !m.is_empty())
        {
            details.push(detail(
                "- Series: ",
                &format_series_label_summary(series_labels),
            ));
        }
        if let Some(results) = response.get("metricResult").and_then(Value::as_array) {
            let mut sample_count = 0usize;
            let mut latest_val: Option<f64> = None;
            for r in results {
                if let Some(arr) = r.get("data").and_then(Value::as_array) {
                    sample_count += arr.len();
                    if let Some(v) = arr
                        .last()
                        .and_then(|pt| pt.get("value").or_else(|| pt.get("aggValue")))
                        .and_then(Value::as_f64)
                    {
                        latest_val = Some(v);
                    }
                }
            }
            if sample_count > 0 {
                details.push(detail("- Samples Evaluated: ", &sample_count.to_string()));
            }
            if let Some(val) = latest_val {
                let formatted = match unit {
                    Some(u) => format!("{val} {u}"),
                    None => val.to_string(),
                };
                details.push(detail("- Latest Measured Value: ", &formatted));
            }
        }
        return section("**Metric Evaluation Context**\n", &details);
    }

    match mtype {
        monitor_type::NETWORK_DEVICE => {
            if let Some(sys_name) = response
                .pointer("/snmpResponse/systemInfo/sysName")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                details.push(detail("- Device: ", sys_name));
            }
            if let Some(host) = typed_text(step.get("monitorDestination"))
                .or_else(|| typed_text(response.get("hostname")))
                .or_else(|| typed_text(response.get("ipAddress")))
            {
                details.push(detail("- Address: ", &host));
            }
            if let Some(online) = response.get("isOnline").and_then(Value::as_bool) {
                details.push(detail("- Reachable: ", if online { "Yes" } else { "No" }));
            }
            if let Some(ifaces) = response
                .pointer("/snmpResponse/interfaces")
                .and_then(Value::as_array)
            {
                let down = ifaces
                    .iter()
                    .filter(|i| {
                        i.get("isAdministrativelyUp").and_then(Value::as_bool) == Some(true)
                            && i.get("isOperationallyUp").and_then(Value::as_bool) == Some(false)
                    })
                    .count();
                details.push(detail(
                    "- Interfaces: ",
                    &format!("{} total, {down} down", ifaces.len()),
                ));
            }
            if let Some(trap_oid) = response
                .pointer("/snmpTrapResponse/trapOid")
                .or_else(|| response.pointer("/snmpTrapResponse/oid"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                details.push(detail("- SNMP Trap OID: ", trap_oid));
            }
            if let Some(trap_iface) = response
                .pointer("/snmpTrapResponse/interfaceName")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                details.push(detail("- Trap Interface: ", trap_iface));
            }
            section("**Network Device Context**\n", &details)
        }
        monitor_type::SERVER => {
            if let Some(host) = response
                .get("hostname")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                details.push(detail("- Hostname: ", host));
            }
            if let Some(cpu) = response
                .pointer("/basicInfrastructureMetrics/cpuMetrics/percentUsed")
                .and_then(Value::as_f64)
            {
                details.push(detail("- CPU Usage: ", &format!("{cpu:.1}%")));
            }
            if let Some(mem) = response
                .pointer("/basicInfrastructureMetrics/memoryMetrics/percentUsed")
                .and_then(Value::as_f64)
            {
                details.push(detail("- Memory Usage: ", &format!("{mem:.1}%")));
            }
            section("**Server Context**\n", &details)
        }
        monitor_type::DATABASE | monitor_type::SQL_QUERY => {
            let resp_obj = response
                .get("databaseMonitorResponse")
                .or_else(|| response.get("sqlQueryResponse"))
                .or_else(|| response.get("sqlResponse"));
            if let Some(ver) = resp_obj
                .and_then(|o| o.get("engineVersion"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                details.push(detail("- Engine Version: ", ver));
            }
            if let Some(rows) = resp_obj
                .and_then(|o| o.get("rowCount"))
                .and_then(Value::as_u64)
            {
                details.push(detail("- Row Count: ", &rows.to_string()));
            }
            if let Some(rt) = resp_obj
                .and_then(|o| o.get("responseTimeInMs"))
                .or_else(|| response.get("responseTimeInMs"))
                .and_then(Value::as_f64)
            {
                details.push(detail("- Response Time: ", &format_milliseconds(rt)));
            }
            if let Some(err) = resp_obj
                .and_then(|o| o.get("connectionError"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                details.push(detail("- Connection Error: ", err));
            }
            section("**Database Context**\n", &details)
        }
        monitor_type::DNS | monitor_type::DNSSEC | monitor_type::DOMAIN | monitor_type::NTP => {
            let sub = response
                .get("dnsResponse")
                .or_else(|| response.get("dnssecResponse"))
                .or_else(|| response.get("domainResponse"))
                .or_else(|| response.get("ntpResponse"));
            if let Some(dom) = sub
                .and_then(|o| o.get("domainName").or_else(|| o.get("serverAddress")))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                details.push(detail("- Target: ", dom));
            }
            if let Some(offset) = sub
                .and_then(|o| o.get("clockOffsetInMs"))
                .and_then(Value::as_f64)
            {
                details.push(detail("- Clock Offset: ", &format!("{offset:.2} ms")));
            }
            if let Some(stratum) = sub.and_then(|o| o.get("stratum")).and_then(Value::as_u64) {
                details.push(detail("- Stratum: ", &stratum.to_string()));
            }
            if let Some(days) = sub
                .and_then(|o| o.get("daysUntilSignatureExpiry"))
                .and_then(Value::as_f64)
            {
                details.push(detail(
                    "- Days Until Signature Expiry: ",
                    &format!("{days:.1}"),
                ));
            }
            if let Some(rt) = sub
                .and_then(|o| o.get("responseTimeInMs"))
                .or_else(|| response.get("responseTimeInMs"))
                .and_then(Value::as_f64)
            {
                details.push(detail("- Response Time: ", &format_milliseconds(rt)));
            }
            section("**Check Context**\n", &details)
        }
        monitor_type::EXTERNAL_STATUS_PAGE => {
            if let Some(esp) = response.get("externalStatusPageResponse") {
                if let Some(st) = esp.get("overallStatus").and_then(Value::as_str) {
                    details.push(detail("- Overall Status: ", st));
                }
                if let Some(cnt) = esp.get("activeIncidentCount").and_then(Value::as_u64) {
                    details.push(detail("- Active Incidents: ", &cnt.to_string()));
                }
                if let Some(prov) = esp.get("provider").and_then(Value::as_str) {
                    details.push(detail("- Provider: ", prov));
                }
            }
            section("**External Status Page Context**\n", &details)
        }
        monitor_type::PROBE_STATUS => {
            if let Some(conn) = response
                .get("connectedProbeCount")
                .or_else(|| response.get("connectedProbesCount"))
                .and_then(Value::as_u64)
            {
                details.push(detail("- Connected Probes: ", &conn.to_string()));
            }
            if let Some(disc) = response
                .get("disconnectedProbeCount")
                .or_else(|| response.get("disconnectedProbesCount"))
                .and_then(Value::as_u64)
            {
                details.push(detail("- Disconnected Probes: ", &disc.to_string()));
            }
            if let Some(behind) = response
                .get("behindProbeCount")
                .or_else(|| response.get("probesBehindCount"))
                .and_then(Value::as_u64)
            {
                details.push(detail("- Behind Probes: ", &behind.to_string()));
            }
            section("**Probe Status Context**\n", &details)
        }
        monitor_type::INCOMING_EMAIL => {
            if let Some(from) = response
                .get("emailFrom")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                details.push(detail("- From: ", from));
            }
            if let Some(subject) = response
                .get("emailSubject")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                details.push(detail("- Subject: ", subject));
            }
            section("**Incoming Email Context**\n", &details)
        }
        INCOMING_REQUEST => None,
        _ => section("**Check Context**\n", &details),
    }
}

/// The root cause Node writes when a criteria is met (`processMonitorStep`).
pub fn render_root_cause(
    criteria: &Map<String, Value>,
    filters_met: &str,
    context: Option<&MarkdownText>,
    failure_cause: Option<&str>,
) -> String {
    let name = criteria
        .get("name")
        .map_or("undefined".to_string(), js_string);
    let mut rendered = FeedMarkdown::template(
        &[
            "\n**Created because the following criteria was met**:\n\n**Criteria Name**: ",
            "\n",
        ],
        &[MarkdownArg::Text(&name)],
    );
    let met = FeedMarkdown::as_markdown(filters_met);
    rendered = FeedMarkdown::template(
        &["", "\n**Filter Conditions Met**: ", "\n"],
        &[
            MarkdownArg::Markdown(&rendered),
            MarkdownArg::Markdown(&met),
        ],
    );
    for context in context.into_iter() {
        rendered = FeedMarkdown::template(
            &["", "\n", "\n"],
            &[
                MarkdownArg::Markdown(&rendered),
                MarkdownArg::Markdown(context),
            ],
        );
    }
    for cause in failure_cause.filter(|cause| !cause.is_empty()).into_iter() {
        rendered = FeedMarkdown::template(
            &["", "\n**Cause**: ", "\n"],
            &[MarkdownArg::Markdown(&rendered), MarkdownArg::Text(cause)],
        );
    }
    rendered.into_string()
}

/// A step's criteria on a check, in order (`processMonitorStep`): once one is
/// met, a later criteria is judged only while no met criteria has set the
/// status and it would set one.
pub fn judge_step(
    monitor: JudgedMonitor<'_>,
    step: &Map<String, Value>,
    response: &Value,
) -> Result<StepVerdict, NotJudged> {
    let instances: Vec<&Map<String, Value>> = step
        .get("monitorCriteria")
        .and_then(|criteria| criteria.pointer("/value/monitorCriteriaInstanceArray"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|instance| instance.get("value").and_then(Value::as_object))
        .collect();
    let mut verdict = StepVerdict::default();
    for criteria in instances {
        let judged_past_first = !verdict.met.is_empty();
        if judged_past_first && (verdict.status_met.is_some() || !changes_monitor_status(criteria))
        {
            continue;
        }
        if criteria.get("isEnabled") == Some(&Value::Bool(false)) {
            continue;
        }
        if !is_criteria_active(criteria, monitor.now) {
            continue;
        }
        if crate::retry_hints::has_recovery_condition(criteria) {
            return Err(NotJudged(
                "a criteria held until its recovery condition is met requires async CriteriaInEffect evaluation"
                    .to_string(),
            ));
        }
        let Some(filters_met) = judge_criteria(monitor, response, criteria)? else {
            continue;
        };
        let context = request_context(monitor, step, response);
        let failure_cause = response.get("failureCause").and_then(Value::as_str);
        let met = MetCriteria {
            criteria_id: stored_id(criteria.get("id")).unwrap_or_default(),
            criteria: criteria.clone(),
            root_cause: render_root_cause(criteria, &filters_met, context.as_ref(), failure_cause),
        };
        if judged_past_first {
            // Judged for the status alone: it opens nothing.
            verdict.status_met = Some(met);
            continue;
        }
        if changes_monitor_status(criteria) {
            verdict.status_met = Some(met.clone());
        }
        verdict.first_met = Some(met.clone());
        verdict.met.push(met);
    }
    Ok(verdict)
}

/// Judges an Incoming Request monitor filter using [`ReceivingCoverage`] to
/// exclude stretches when OneUptime itself was not receiving (`ReceivingSilence`,
/// issue #2825 / #14208).
pub async fn judge_incoming_request_filter_with_coverage(
    request: &Value,
    filter: &Map<String, Value>,
    now: DateTime<Utc>,
    coverage: Option<&ReceivingCoverage>,
) -> Result<Option<String>, NotJudged> {
    judged_on_the_check(filter)?;
    if text_of(filter, "checkOn") != check_on::INCOMING_REQUEST {
        return judge_incoming_request_filter(request, filter, now);
    }
    let filter_type = text_of(filter, "filterType");
    let value = filter.get("value");
    let received_at = date_at(request.get("incomingRequestReceivedAt"));
    let checked_at = date_at(request.get("checkedAt")).unwrap_or(now);
    let finding = match (heartbeat_minutes(value), received_at) {
        (Some(minutes), Some(received_at)) => {
            let silence =
                ReceivingSilence::measure(coverage, received_at, checked_at, minutes).await;
            let last_received = ReceivingSilence::describe(&silence, "received", "requests");
            let window = js_number(minutes);
            let receiving = silence.receiving_minutes as f64;
            match filter_type {
                filter_type::RECEIVED_IN_MINUTES if receiving <= minutes => Some(format!(
                    "Incoming request / heartbeat received in {window} minutes. {last_received}"
                )),
                filter_type::NOT_RECEIVED_IN_MINUTES if receiving > minutes => Some(format!(
                    "Incoming request / heartbeat not received in {window} minutes. {last_received}"
                )),
                _ => None,
            }
        }
        _ => None,
    };
    Ok(finding)
}

/// Full asynchronous context for judging a monitor step, including ClickHouse
/// over-time/match-history series, `ou-sandbox` JS expressions, active hours,
/// `ReceivingCoverage`, and `CriteriaRecovery` / `CriteriaInEffect`.
#[derive(Debug, Clone, Copy)]
pub struct AsyncJudgeContext<'a> {
    pub monitor: JudgedMonitor<'a>,
    pub project_id: Uuid,
    pub monitor_id: Uuid,
    pub probe_id: Option<Uuid>,
    pub monitoring_interval: Option<&'a str>,
    pub monitor_steps: &'a Value,
    pub keep_response_content: bool,
    pub series_reader: Option<&'a dyn MonitorSeriesReader>,
    pub criteria_in_effect: Option<&'a CriteriaInEffect>,
    pub receiving_coverage: Option<&'a ReceivingCoverage>,
}

/// Evaluates one filter instantaneously (ignoring `evaluateOverTime`), handling
/// JavaScript expressions via `ou-sandbox`, receiving-aware silence filters,
/// and all standard & extended checks.
async fn judge_filter_instantaneous(
    ctx: &AsyncJudgeContext<'_>,
    response: &Value,
    filter: &Map<String, Value>,
) -> Result<Option<String>, NotJudged> {
    let check_on_str = text_of(filter, "checkOn");
    if check_on_str == check_on::JAVASCRIPT_EXPRESSION {
        let expr = filter
            .get("value")
            .and_then(Value::as_str)
            .unwrap_or_default();
        return Ok(evaluate_javascript_expression(
            ctx.monitor.monitor_type,
            response,
            expr,
            ctx.keep_response_content,
        )
        .await);
    }

    // Strip evaluateOverTime flags so the instantaneous check runs cleanly.
    let stripped_owned;
    let effective_filter = if is_judged_over_time(filter) {
        let mut copy = filter.clone();
        copy.remove("evaluateOverTime");
        copy.remove("evaluateOverTimeOptions");
        stripped_owned = copy;
        &stripped_owned
    } else {
        filter
    };

    if ctx.monitor.monitor_type == monitor_type::SERVER
        && check_on_str == check_on::IS_ONLINE
        && response.get("isOnline").and_then(Value::as_bool).is_none()
    {
        let offline_minutes = if is_judged_over_time(filter) {
            filter
                .get("evaluateOverTimeOptions")
                .and_then(|v| v.get("timeValueInMinutes"))
                .and_then(|v| convert_to_number(Some(v)))
                .filter(|&m| m > 0.0)
                .unwrap_or(3.0)
        } else {
            3.0
        };
        if let Some(received_at) = date_at(response.get("requestReceivedAt")) {
            let checked_at = date_at(response.get("timeNow")).unwrap_or(ctx.monitor.now);
            let silence = ReceivingSilence::measure(
                ctx.receiving_coverage,
                received_at,
                checked_at,
                offline_minutes,
            )
            .await;
            let is_online = (silence.receiving_minutes as f64) < offline_minutes;
            return Ok(compare_boolean(
                check_on_str,
                Some(&Value::Bool(is_online)),
                text_of(effective_filter, "filterType"),
            ));
        }
        return Ok(compare_boolean(
            check_on_str,
            Some(&Value::Bool(false)),
            text_of(effective_filter, "filterType"),
        ));
    }

    if let Some(coverage) = ctx.receiving_coverage {
        if ctx.monitor.monitor_type == INCOMING_REQUEST
            && check_on_str == check_on::INCOMING_REQUEST
        {
            return judge_incoming_request_filter_with_coverage(
                response,
                effective_filter,
                ctx.monitor.now,
                Some(coverage),
            )
            .await;
        }
        if ctx.monitor.monitor_type == monitor_type::INCOMING_EMAIL
            && check_on_str == extra_check_on::EMAIL_RECEIVED_AT
        {
            let received_at = date_at(response.get("emailReceivedAt"));
            let checked_at = date_at(response.get("checkedAt")).unwrap_or(ctx.monitor.now);
            let ft = text_of(effective_filter, "filterType");
            let finding = match (
                heartbeat_minutes(effective_filter.get("value")),
                received_at,
            ) {
                (Some(minutes), Some(received_at)) => {
                    let silence =
                        ReceivingSilence::measure(Some(coverage), received_at, checked_at, minutes)
                            .await;
                    let last_received = ReceivingSilence::describe(&silence, "received", "emails");
                    let window = js_number(minutes);
                    let receiving = silence.receiving_minutes as f64;
                    match ft {
                        filter_type::RECEIVED_IN_MINUTES if receiving <= minutes => Some(format!(
                            "Incoming email received in {window} minutes. {last_received}"
                        )),
                        filter_type::NOT_RECEIVED_IN_MINUTES if receiving > minutes => {
                            Some(format!(
                                "Incoming email not received in {window} minutes. {last_received}"
                            ))
                        }
                        _ => None,
                    }
                }
                _ => None,
            };
            return Ok(finding);
        }
    }

    judge_filter(ctx.monitor, response, effective_filter)
}

/// Evaluates one filter with full async support: JavaScript expressions (`ou-sandbox`),
/// ClickHouse `EvaluateOverTime` series windows, `CriteriaFilterMatchHistory`, and
/// instantaneous filters.
async fn judge_filter_async(
    ctx: &AsyncJudgeContext<'_>,
    step_id: &str,
    step_scope: &MonitorStepSeriesScope,
    response: &Value,
    filter: &Map<String, Value>,
    match_history_checks: &mut Vec<(String, bool, DateTime<Utc>)>,
    seen_history_keys: &mut HashSet<String>,
) -> Result<Option<String>, NotJudged> {
    let check_on_str = text_of(filter, "checkOn");
    let over_time = is_judged_over_time(filter);
    let is_server_is_online =
        ctx.monitor.monitor_type == monitor_type::SERVER && check_on_str == check_on::IS_ONLINE;

    if over_time {
        if has_match_history(ctx.monitor.monitor_type, check_on_str) {
            let instant = judge_filter_instantaneous(ctx, response, filter).await?;
            let matched = instant.is_some();
            let fkey = match_history_filter_key(step_id, filter);
            if seen_history_keys.insert(fkey.clone()) {
                match_history_checks.push((fkey.clone(), matched, ctx.monitor.now));
            }
            if let Some(reader) = ctx.series_reader {
                return Ok(judge_match_history_window(
                    reader,
                    ctx.project_id,
                    ctx.monitor_id,
                    ctx.probe_id,
                    &fkey,
                    filter,
                    matched,
                    ctx.monitoring_interval,
                    ctx.monitor.now,
                )
                .await);
            }
            // No ClickHouse series reader attached: return instant result only if no window configured, else None.
            return Ok(None);
        }

        if metric_name_for_filter(filter).is_some() {
            if let Some(reader) = ctx.series_reader {
                let mut extra_attrs: Vec<(String, String)> = Vec::new();
                if ctx.monitor.monitor_type == monitor_type::SERVER
                    && check_on_str == extra_check_on::DISK_USAGE_PERCENT
                {
                    if let Some(wanted) = filter
                        .get("serverMonitorOptions")
                        .and_then(|v| v.get("diskPath"))
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty() && *s != "*")
                    {
                        let disks = response
                            .pointer("/basicInfrastructureMetrics/diskMetrics")
                            .and_then(Value::as_array)
                            .map(Vec::as_slice)
                            .unwrap_or(&[]);
                        let resolved = find_disk_metric(disks, Some(wanted))
                            .and_then(|d| d.get("diskPath"))
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(ToString::to_string)
                            .unwrap_or_else(|| to_agent_disk_path(Some(wanted)));
                        extra_attrs.push(("diskPath".to_string(), resolved));
                    }
                }
                match evaluate_over_time_filter_detailed(
                    reader,
                    ctx.project_id,
                    ctx.monitor_id,
                    filter,
                    ctx.monitoring_interval,
                    Some(step_scope),
                    &extra_attrs,
                    ctx.monitor.now,
                )
                .await
                {
                    OverTimeOutcome::Data(res) => return Ok(res),
                    OverTimeOutcome::NoData(no_data_res) => {
                        // Server `Is Online` is exempted from NoDataPolicy::Ignore so a silent
                        // server with 0 samples still trips offline after `timeValueInMinutes`!
                        if is_server_is_online {
                            return judge_filter_instantaneous(ctx, response, filter).await;
                        }
                        return Ok(no_data_res);
                    }
                }
            }
            // No series reader attached: Server `Is Online` still judges silence window.
            if is_server_is_online {
                return judge_filter_instantaneous(ctx, response, filter).await;
            }
            let opts = filter.get("evaluateOverTimeOptions");
            let policy = opts
                .and_then(|o| o.get("onNoDataPolicy"))
                .and_then(Value::as_str)
                .unwrap_or("Ignore");
            if policy == "Trigger" {
                let mins = convert_to_number(opts.and_then(|o| o.get("timeValueInMinutes")))
                    .map(|n| n.round() as i64)
                    .unwrap_or(0);
                return Ok(Some(format!(
                    "{check_on_str} has no data over the last {mins} minutes."
                )));
            }
            return Ok(None);
        }
    }

    judge_filter_instantaneous(ctx, response, filter).await
}

/// Evaluates all filters of `criteria` asynchronously, returning `(met_summary, criteria_result)`.
async fn judge_criteria_async(
    ctx: &AsyncJudgeContext<'_>,
    step_id: &str,
    step_scope: &MonitorStepSeriesScope,
    response: &Value,
    criteria: &Map<String, Value>,
    match_history_checks: &mut Vec<(String, bool, DateTime<Utc>)>,
    seen_history_keys: &mut HashSet<String>,
) -> Result<(Option<String>, MonitorEvaluationCriteriaResult), NotJudged> {
    let filters: Vec<&Map<String, Value>> = criteria
        .get("filters")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_object)
        .collect();
    let filter_condition = match text_of(criteria, "filterCondition") {
        "Any" => "Any".to_string(),
        _ => "All".to_string(),
    };

    let mut filter_results = Vec::with_capacity(filters.len());
    let mut met_findings: Vec<String> = Vec::new();
    for filter in &filters {
        let finding = judge_filter_async(
            ctx,
            step_id,
            step_scope,
            response,
            filter,
            match_history_checks,
            seen_history_keys,
        )
        .await?;
        let is_met = finding.is_some();
        let msg = finding.clone().unwrap_or_default();
        if let Some(f) = finding {
            met_findings.push(f);
        }
        filter_results.push(MonitorEvaluationFilterResult {
            check_on: text_of(filter, "checkOn").to_string(),
            filter_type: text_of(filter, "filterType").to_string(),
            value: filter.get("value").cloned(),
            met: is_met,
            message: msg,
        });
    }

    let summary_text = if filter_condition == "Any" {
        met_findings
            .first()
            .map(|finding| FeedMarkdown::template(&["", ""], &[MarkdownArg::Text(finding)]))
            .map(MarkdownText::into_string)
    } else if filters.is_empty() || met_findings.len() < filters.len() {
        None
    } else {
        let items: Vec<MarkdownText> = met_findings
            .iter()
            .map(|finding| FeedMarkdown::template(&["\n- ", ""], &[MarkdownArg::Text(finding)]))
            .collect();
        let args: Vec<MarkdownArg<'_>> = items.iter().map(MarkdownArg::Markdown).collect();
        let joined = FeedMarkdown::join(&args, "");
        Some(
            FeedMarkdown::template(&["All filters met.", ""], &[MarkdownArg::Markdown(&joined)])
                .into_string(),
        )
    };

    let result = MonitorEvaluationCriteriaResult {
        criteria_id: stored_id(criteria.get("id")),
        criteria_name: criteria
            .get("name")
            .and_then(Value::as_str)
            .map(ToString::to_string),
        filter_condition,
        met: summary_text.is_some(),
        message: summary_text.clone().unwrap_or_default(),
        filters: filter_results,
    };
    Ok((summary_text, result))
}

/// Full asynchronous step evaluator supporting all monitor types, ClickHouse
/// over-time & match-history filters, `ou-sandbox` JS expressions,
/// `CriteriaActiveHours`, `CriteriaRecovery` holds, and `MonitorEvaluationSummary`.
pub async fn judge_step_async(
    ctx: &AsyncJudgeContext<'_>,
    step: &Map<String, Value>,
    response: &Value,
) -> Result<(StepVerdict, MonitorEvaluationSummary), NotJudged> {
    let step_id = stored_id(step.get("id")).unwrap_or_else(|| "default".to_string());
    let step_scope = MonitorStepSeriesScope::for_step(&step_id, ctx.monitor_steps);

    let instances: Vec<&Map<String, Value>> = step
        .get("monitorCriteria")
        .and_then(|criteria| criteria.pointer("/value/monitorCriteriaInstanceArray"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|instance| instance.get("value").and_then(Value::as_object))
        .collect();

    let mut verdict = StepVerdict::default();
    let mut summary = MonitorEvaluationSummary::new(ctx.monitor.now);
    let mut match_history_checks: Vec<(String, bool, DateTime<Utc>)> = Vec::new();
    let mut seen_history_keys: HashSet<String> = HashSet::new();

    // Check whether this evaluation runs in per-series mode:
    //   1. Server `*` wildcard disk fan-out (`#14430`)
    //   2. Metric / Infrastructure `seriesBreakdown` (`#14431`)
    //   3. Logs / Traces `groupBreakdown` or `resolvedByAttributes` (`#14431`)
    let per_series_handled = judge_step_per_series(
        ctx,
        step,
        &step_id,
        &step_scope,
        &instances,
        response,
        &mut verdict,
        &mut summary,
        &mut match_history_checks,
        &mut seen_history_keys,
    )
    .await?;

    if !per_series_handled {
        for criteria in &instances {
            if criteria.get("isEnabled") == Some(&Value::Bool(false)) {
                continue;
            }
            if !is_criteria_active(criteria, ctx.monitor.now) {
                summary
                    .criteria_results
                    .push(MonitorEvaluationCriteriaResult {
                        criteria_id: stored_id(criteria.get("id")),
                        criteria_name: criteria
                            .get("name")
                            .and_then(Value::as_str)
                            .map(ToString::to_string),
                        filter_condition: match text_of(criteria, "filterCondition") {
                            "Any" => "Any".to_string(),
                            _ => "All".to_string(),
                        },
                        met: false,
                        message: "Skipped: outside configured active hours.".to_string(),
                        filters: Vec::new(),
                    });
                continue;
            }

            let judged_past_first = !verdict.met.is_empty();
            if judged_past_first
                && (verdict.status_met.is_some() || !changes_monitor_status(criteria))
            {
                // Still record match-history checks for unjudged enabled criteria so
                // recovery on later checks is never missed in ClickHouse!
                record_unjudged_match_history(
                    ctx,
                    &step_id,
                    response,
                    criteria,
                    &mut match_history_checks,
                    &mut seen_history_keys,
                )
                .await;
                continue;
            }

            let (mut filters_met, mut crit_result) = judge_criteria_async(
                ctx,
                &step_id,
                &step_scope,
                response,
                criteria,
                &mut match_history_checks,
                &mut seen_history_keys,
            )
            .await?;

            // CriteriaRecovery: if trigger filters did NOT match, but this criteria is
            // currently in effect and has recoveryFilters, hold it until recoveryFilters match.
            if filters_met.is_none()
                && crate::retry_hints::has_recovery_condition(criteria)
                && ctx
                    .criteria_in_effect
                    .is_some_and(|cie| cie.is_in_effect(criteria))
            {
                let recovery_criteria = to_recovery_criteria(criteria);
                let (rec_met, rec_result) = judge_criteria_async(
                    ctx,
                    &step_id,
                    &step_scope,
                    response,
                    &recovery_criteria,
                    &mut match_history_checks,
                    &mut seen_history_keys,
                )
                .await?;

                if rec_met.is_none() {
                    let (held_rc, held_msg) = describe_recovery_held(&rec_result);
                    crit_result.met = true;
                    crit_result.message = held_msg;
                    filters_met = Some(held_rc);
                } else {
                    crit_result.message = describe_recovered(&rec_result);
                }
            }

            summary.criteria_results.push(crit_result);

            let Some(filters_met) = filters_met else {
                continue;
            };

            let context = request_context(ctx.monitor, step, response);
            let failure_cause = response.get("failureCause").and_then(Value::as_str);
            let met = MetCriteria {
                criteria_id: stored_id(criteria.get("id")).unwrap_or_default(),
                criteria: (*criteria).clone(),
                root_cause: render_root_cause(
                    criteria,
                    &filters_met,
                    context.as_ref(),
                    failure_cause,
                ),
            };
            if judged_past_first {
                verdict.status_met = Some(met);
                continue;
            }
            if changes_monitor_status(criteria) {
                verdict.status_met = Some(met.clone());
            }
            verdict.first_met = Some(met.clone());
            verdict.met.push(met);
        }
    }

    // Best-effort match-history persistence after evaluation.
    if !match_history_checks.is_empty() {
        if let Some(reader) = ctx.series_reader {
            if let Err(err) = reader
                .record_match_history(
                    ctx.project_id,
                    ctx.monitor_id,
                    ctx.probe_id,
                    Some(&step_id),
                    &match_history_checks,
                )
                .await
            {
                tracing::debug!(error = %err, "failed to record criteria filter match history");
            }
        }
    }

    Ok((verdict, summary))
}

async fn record_unjudged_match_history(
    ctx: &AsyncJudgeContext<'_>,
    step_id: &str,
    response: &Value,
    criteria: &Map<String, Value>,
    match_history_checks: &mut Vec<(String, bool, DateTime<Utc>)>,
    seen_history_keys: &mut HashSet<String>,
) {
    if ctx.series_reader.is_none() {
        return;
    }
    let filters = criteria
        .get("filters")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_object);
    for filter in filters {
        if is_judged_over_time(filter)
            && has_match_history(ctx.monitor.monitor_type, text_of(filter, "checkOn"))
        {
            let fkey = match_history_filter_key(step_id, filter);
            if seen_history_keys.insert(fkey.clone()) {
                let matched = judge_filter_instantaneous(ctx, response, filter)
                    .await
                    .ok()
                    .flatten()
                    .is_some();
                match_history_checks.push((fkey, matched, ctx.monitor.now));
            }
        }
    }
}

/// Maximum distinct series / disks / log groups judged in a single per-series evaluation.
const MAX_PER_SERIES_EVALUATED: usize = 100;

fn criteria_has_wildcard_disk(criteria: &Map<String, Value>) -> bool {
    let check_arr = |key: &str| {
        criteria
            .get(key)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_object)
            .any(|f| {
                text_of(f, "checkOn") == extra_check_on::DISK_USAGE_PERCENT
                    && f.get("serverMonitorOptions")
                        .and_then(|v| v.get("diskPath"))
                        .and_then(Value::as_str)
                        .map(str::trim)
                        == Some("*")
            })
    };
    check_arr("filters") || check_arr("recoveryFilters")
}

fn narrow_wildcard_disk_criteria(
    criteria: &Map<String, Value>,
    disk_path: &str,
) -> Map<String, Value> {
    let mut copy = criteria.clone();
    for arr_key in ["filters", "recoveryFilters"] {
        if let Some(Value::Array(arr)) = copy.get_mut(arr_key) {
            for item in arr.iter_mut() {
                if let Some(fobj) = item.as_object_mut() {
                    if text_of(fobj, "checkOn") == extra_check_on::DISK_USAGE_PERCENT {
                        if let Some(Value::Object(opts)) = fobj.get_mut("serverMonitorOptions") {
                            if opts.get("diskPath").and_then(Value::as_str).map(str::trim)
                                == Some("*")
                            {
                                opts.insert(
                                    "diskPath".to_string(),
                                    Value::String(disk_path.to_string()),
                                );
                            }
                        }
                    }
                }
            }
        }
    }
    copy
}

fn format_series_label_summary(labels: &Map<String, Value>) -> String {
    let mut keys: Vec<&String> = labels.keys().collect();
    keys.sort();
    let mut parts = Vec::with_capacity(keys.len());
    for k in keys {
        let display_k = k.strip_prefix("resource.").unwrap_or(k);
        let val = match labels.get(k) {
            None | Some(Value::Null) => String::new(),
            Some(Value::String(s)) => s.clone(),
            Some(other) => other.to_string(),
        };
        parts.push(format!("{display_k}={val}"));
    }
    parts.join(", ")
}

fn labels_to_btree(labels: &Map<String, Value>) -> BTreeMap<String, String> {
    labels
        .iter()
        .map(|(k, v)| {
            let val = match v {
                Value::String(s) => s.clone(),
                Value::Null => String::new(),
                other => other.to_string(),
            };
            (k.clone(), val)
        })
        .collect()
}

fn extract_unique_server_disks(response: &Value) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut disks = Vec::new();
    let Some(arr) = response
        .pointer("/basicInfrastructureMetrics/diskMetrics")
        .and_then(Value::as_array)
    else {
        return disks;
    };
    for disk in arr {
        if disks.len() >= MAX_PER_SERIES_EVALUATED {
            break;
        }
        let Some(path) = disk
            .get("diskPath")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        if seen.insert(path.to_string()) {
            disks.push(path.to_string());
        }
    }
    disks
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum NetworkDeviceWildcardKind {
    Interface,
    TableRow(String),
    Transceiver,
}

#[derive(Debug, Clone)]
struct NetworkDeviceFanOutEntity {
    kind: NetworkDeviceWildcardKind,
    entity_name: String,
    value_kind: &'static str,
    heading: &'static str,
    display_label: String,
    labels: Map<String, Value>,
    context: Option<Map<String, Value>>,
}

impl NetworkDeviceFanOutEntity {
    fn matches_wildcard_kind(&self, wanted: &NetworkDeviceWildcardKind) -> bool {
        &self.kind == wanted
    }
}

fn criteria_network_device_wildcard_kind(
    criteria: &Map<String, Value>,
) -> Option<NetworkDeviceWildcardKind> {
    for arr_key in ["filters", "recoveryFilters"] {
        let Some(filters) = criteria.get(arr_key).and_then(Value::as_array) else {
            continue;
        };
        for f in filters.iter().filter_map(Value::as_object) {
            let co = text_of(f, "checkOn");
            let opts = f.get("snmpMonitorOptions");
            match co {
                extra_check_on::SNMP_INTERFACE_IS_DOWN
                | extra_check_on::SNMP_INTERFACE_UTILIZATION
                | extra_check_on::SNMP_INTERFACE_ERRORS
                | extra_check_on::SNMP_FIBRE_CHANNEL_COUNTER => {
                    if opts
                        .and_then(|o| o.get("interfaceName"))
                        .and_then(Value::as_str)
                        .map(str::trim)
                        == Some("*")
                    {
                        return Some(NetworkDeviceWildcardKind::Interface);
                    }
                }
                extra_check_on::SNMP_TABLE_VALUE | extra_check_on::SNMP_TABLE_ROW_UNHEALTHY => {
                    if opts
                        .and_then(|o| o.get("tableRow"))
                        .and_then(Value::as_str)
                        .map(str::trim)
                        == Some("*")
                    {
                        if let Some(tkey) = opts
                            .and_then(|o| o.get("tableKey"))
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                        {
                            return Some(NetworkDeviceWildcardKind::TableRow(tkey.to_string()));
                        }
                    }
                }
                extra_check_on::SNMP_TRANSCEIVER_NOT_DETECTED
                | extra_check_on::SNMP_TRANSCEIVER_ALARM
                | extra_check_on::SNMP_TRANSCEIVER_WARNING
                | extra_check_on::SNMP_TRANSCEIVER_READING
                | extra_check_on::SNMP_TRANSCEIVER_RX_DROP
                    if opts
                        .and_then(|o| o.get("interfaceName"))
                        .and_then(Value::as_str)
                        .map(str::trim)
                        == Some("*") =>
                {
                    return Some(NetworkDeviceWildcardKind::Transceiver);
                }
                _ => {}
            }
        }
    }
    None
}

fn collect_network_device_fanout_entities(
    instances: &[&Map<String, Value>],
    response: &Value,
) -> Vec<NetworkDeviceFanOutEntity> {
    let mut want_interfaces = false;
    let mut want_transceivers = false;
    let mut want_tables: Vec<String> = Vec::new();
    for c in instances {
        if c.get("isEnabled") == Some(&Value::Bool(false)) {
            continue;
        }
        match criteria_network_device_wildcard_kind(c) {
            Some(NetworkDeviceWildcardKind::Interface) => want_interfaces = true,
            Some(NetworkDeviceWildcardKind::Transceiver) => want_transceivers = true,
            Some(NetworkDeviceWildcardKind::TableRow(tkey)) if !want_tables.contains(&tkey) => {
                want_tables.push(tkey);
            }
            Some(NetworkDeviceWildcardKind::TableRow(_)) | None => {}
        }
    }

    let mut entities: Vec<NetworkDeviceFanOutEntity> = Vec::new();
    let snmp = response.get("snmpResponse");

    if want_interfaces {
        let mut seen = HashSet::new();
        if let Some(ifaces) = snmp
            .and_then(|s| s.get("interfaces"))
            .and_then(Value::as_array)
        {
            for iface in ifaces {
                if entities.len() >= MAX_PER_SERIES_EVALUATED {
                    break;
                }
                let Some(name) = iface
                    .get("name")
                    .or_else(|| iface.get("interfaceName"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    continue;
                };
                if !seen.insert(name.to_ascii_lowercase()) {
                    continue;
                }
                let mut labels = Map::new();
                labels.insert("interfaceName".to_string(), Value::String(name.to_string()));
                let alias = iface
                    .get("alias")
                    .or_else(|| iface.get("interfaceAlias"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let context = alias.map(|a| {
                    let mut m = Map::new();
                    m.insert("interfaceAlias".to_string(), Value::String(a.to_string()));
                    m
                });
                let display_label = match alias {
                    Some(a) => format!("{name} ({a})"),
                    None => name.to_string(),
                };
                entities.push(NetworkDeviceFanOutEntity {
                    kind: NetworkDeviceWildcardKind::Interface,
                    entity_name: name.to_string(),
                    value_kind: "interface",
                    heading: "Interface",
                    display_label,
                    labels,
                    context,
                });
            }
        }
    }

    if want_transceivers {
        let mut seen = HashSet::new();
        if let Some(transceivers) = snmp
            .and_then(|s| s.get("transceivers"))
            .and_then(Value::as_array)
        {
            for tr in transceivers {
                if entities.len() >= MAX_PER_SERIES_EVALUATED {
                    break;
                }
                let Some(name) = tr
                    .get("interfaceName")
                    .or_else(|| tr.get("name"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    continue;
                };
                if !seen.insert(name.to_ascii_lowercase()) {
                    continue;
                }
                let mut labels = Map::new();
                labels.insert("interfaceName".to_string(), Value::String(name.to_string()));
                entities.push(NetworkDeviceFanOutEntity {
                    kind: NetworkDeviceWildcardKind::Transceiver,
                    entity_name: name.to_string(),
                    value_kind: "transceiver",
                    heading: "Transceiver",
                    display_label: name.to_string(),
                    labels,
                    context: None,
                });
            }
        }
    }

    for table_key in want_tables {
        let mut seen = HashSet::new();
        let rows: Vec<&Value> = match snmp.and_then(|s| s.get("tables")) {
            Some(Value::Array(arr)) => arr
                .iter()
                .find(|t| {
                    t.get("key")
                        .and_then(Value::as_str)
                        .is_some_and(|k| k.eq_ignore_ascii_case(&table_key))
                })
                .and_then(|t| t.get("rows").and_then(Value::as_array))
                .map(|r| r.iter().collect())
                .unwrap_or_default(),
            Some(Value::Object(map)) => map
                .get(&table_key)
                .and_then(|t| t.get("rows").and_then(Value::as_array))
                .map(|r| r.iter().collect())
                .unwrap_or_default(),
            _ => Vec::new(),
        };
        for row in rows {
            if entities.len() >= MAX_PER_SERIES_EVALUATED {
                break;
            }
            let Some(row_name) = row
                .get("name")
                .or_else(|| row.get("key"))
                .or_else(|| row.get("index"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            if !seen.insert(row_name.to_ascii_lowercase()) {
                continue;
            }
            let mut labels = Map::new();
            labels.insert("snmpTable".to_string(), Value::String(table_key.clone()));
            labels.insert(
                "snmpTableRow".to_string(),
                Value::String(row_name.to_string()),
            );
            entities.push(NetworkDeviceFanOutEntity {
                kind: NetworkDeviceWildcardKind::TableRow(table_key.clone()),
                entity_name: row_name.to_string(),
                value_kind: "snmp_table_row",
                heading: "Table Row",
                display_label: format!("{table_key}: {row_name}"),
                labels,
                context: None,
            });
        }
    }

    entities
}

fn narrow_network_device_wildcard_criteria(
    criteria: &Map<String, Value>,
    entity: &NetworkDeviceFanOutEntity,
) -> Map<String, Value> {
    let mut copy = criteria.clone();
    for arr_key in ["filters", "recoveryFilters"] {
        if let Some(Value::Array(arr)) = copy.get_mut(arr_key) {
            for item in arr.iter_mut() {
                let Some(fobj) = item.as_object_mut() else {
                    continue;
                };
                let co = text_of(fobj, "checkOn").to_string();
                let Some(Value::Object(opts)) = fobj.get_mut("snmpMonitorOptions") else {
                    continue;
                };
                match &entity.kind {
                    NetworkDeviceWildcardKind::Interface => {
                        if matches!(
                            co.as_str(),
                            extra_check_on::SNMP_INTERFACE_IS_DOWN
                                | extra_check_on::SNMP_INTERFACE_UTILIZATION
                                | extra_check_on::SNMP_INTERFACE_ERRORS
                                | extra_check_on::SNMP_FIBRE_CHANNEL_COUNTER
                        ) && opts
                            .get("interfaceName")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            == Some("*")
                        {
                            opts.insert(
                                "interfaceName".to_string(),
                                Value::String(entity.entity_name.clone()),
                            );
                        }
                    }
                    NetworkDeviceWildcardKind::Transceiver => {
                        if matches!(
                            co.as_str(),
                            extra_check_on::SNMP_TRANSCEIVER_NOT_DETECTED
                                | extra_check_on::SNMP_TRANSCEIVER_ALARM
                                | extra_check_on::SNMP_TRANSCEIVER_WARNING
                                | extra_check_on::SNMP_TRANSCEIVER_READING
                                | extra_check_on::SNMP_TRANSCEIVER_RX_DROP
                        ) && opts
                            .get("interfaceName")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            == Some("*")
                        {
                            opts.insert(
                                "interfaceName".to_string(),
                                Value::String(entity.entity_name.clone()),
                            );
                        }
                    }
                    NetworkDeviceWildcardKind::TableRow(tkey) => {
                        if matches!(
                            co.as_str(),
                            extra_check_on::SNMP_TABLE_VALUE
                                | extra_check_on::SNMP_TABLE_ROW_UNHEALTHY
                        ) && opts.get("tableRow").and_then(Value::as_str).map(str::trim)
                            == Some("*")
                            && opts
                                .get("tableKey")
                                .and_then(Value::as_str)
                                .is_some_and(|k| k.trim().eq_ignore_ascii_case(tkey))
                        {
                            opts.insert(
                                "tableRow".to_string(),
                                Value::String(entity.entity_name.clone()),
                            );
                        }
                    }
                }
            }
        }
    }
    copy
}

#[allow(clippy::too_many_arguments)]
async fn judge_criteria_with_recovery(
    ctx: &AsyncJudgeContext<'_>,
    step_id: &str,
    step_scope: &MonitorStepSeriesScope,
    response: &Value,
    eval_criteria: &Map<String, Value>,
    original_criteria: &Map<String, Value>,
    series_fingerprint: Option<&str>,
    match_history_checks: &mut Vec<(String, bool, DateTime<Utc>)>,
    seen_history_keys: &mut HashSet<String>,
) -> Result<(Option<String>, MonitorEvaluationCriteriaResult), NotJudged> {
    let (mut filters_met, mut crit_result) = judge_criteria_async(
        ctx,
        step_id,
        step_scope,
        response,
        eval_criteria,
        match_history_checks,
        seen_history_keys,
    )
    .await?;

    if filters_met.is_none()
        && crate::retry_hints::has_recovery_condition(original_criteria)
        && ctx
            .criteria_in_effect
            .is_some_and(|cie| cie.is_in_effect_for_series(original_criteria, series_fingerprint))
    {
        let recovery_criteria = to_recovery_criteria(eval_criteria);
        let (rec_met, rec_result) = judge_criteria_async(
            ctx,
            step_id,
            step_scope,
            response,
            &recovery_criteria,
            match_history_checks,
            seen_history_keys,
        )
        .await?;

        if rec_met.is_none() {
            let (held_rc, held_msg) = describe_recovery_held(&rec_result);
            crit_result.met = true;
            crit_result.message = held_msg;
            filters_met = Some(held_rc);
        } else {
            crit_result.message = describe_recovered(&rec_result);
        }
    }

    Ok((filters_met, crit_result))
}

fn record_per_series_hit(
    verdict: &mut StepVerdict,
    criteria: &Map<String, Value>,
    criteria_id: &str,
    fingerprint: String,
    labels: Map<String, Value>,
    context: Option<Map<String, Value>>,
    root_cause: String,
) {
    let met_entry = MetCriteria {
        criteria_id: criteria_id.to_string(),
        criteria: criteria.clone(),
        root_cause: root_cause.clone(),
    };
    if verdict.first_met.is_none() {
        verdict.first_met = Some(met_entry.clone());
    }
    if verdict.status_met.is_none() && changes_monitor_status(criteria) {
        verdict.status_met = Some(met_entry.clone());
    }
    if !verdict.met.iter().any(|m| m.criteria_id == criteria_id) {
        verdict.met.push(met_entry);
    }
    verdict.series_matches.push(PerSeriesMatch {
        criteria_id: criteria_id.to_string(),
        criteria: criteria.clone(),
        fingerprint,
        labels,
        context,
        root_cause,
    });
}

#[allow(clippy::too_many_arguments)]
async fn judge_step_per_series(
    ctx: &AsyncJudgeContext<'_>,
    step: &Map<String, Value>,
    step_id: &str,
    step_scope: &MonitorStepSeriesScope,
    instances: &[&Map<String, Value>],
    response: &Value,
    verdict: &mut StepVerdict,
    summary: &mut MonitorEvaluationSummary,
    match_history_checks: &mut Vec<(String, bool, DateTime<Utc>)>,
    seen_history_keys: &mut HashSet<String>,
) -> Result<bool, NotJudged> {
    let mtype = ctx.monitor.monitor_type;

    // Mode A: Server monitor with `*` wildcard disk path (`#14430`).
    if mtype == monitor_type::SERVER
        && response.get("onlyCheckRequestReceivedAt") != Some(&Value::Bool(true))
        && instances.iter().any(|c| {
            c.get("isEnabled") != Some(&Value::Bool(false))
                && is_criteria_active(c, ctx.monitor.now)
                && criteria_has_wildcard_disk(c)
        })
    {
        let disks = extract_unique_server_disks(response);
        if !disks.is_empty() {
            verdict.per_series_mode = true;
            let mut series_rows: Vec<MonitorEvaluationSeriesRow> = disks
                .iter()
                .map(|dp| {
                    let mut labels = Map::new();
                    labels.insert("diskPath".to_string(), Value::String(dp.clone()));
                    MonitorEvaluationSeriesRow {
                        fingerprint: compute_series_fingerprint(&labels),
                        labels: labels_to_btree(&labels),
                        value_kind: "disk".to_string(),
                        value: None,
                        unit: Some("%".to_string()),
                        metric_name: Some("Disk Usage (in %)".to_string()),
                        met_criteria_ids: Vec::new(),
                        is_keeping_status: None,
                    }
                })
                .collect();

            for criteria in instances {
                if criteria.get("isEnabled") == Some(&Value::Bool(false)) {
                    continue;
                }
                if !is_criteria_active(criteria, ctx.monitor.now) {
                    summary
                        .criteria_results
                        .push(MonitorEvaluationCriteriaResult {
                            criteria_id: stored_id(criteria.get("id")),
                            criteria_name: criteria
                                .get("name")
                                .and_then(Value::as_str)
                                .map(ToString::to_string),
                            filter_condition: match text_of(criteria, "filterCondition") {
                                "Any" => "Any".to_string(),
                                _ => "All".to_string(),
                            },
                            met: false,
                            message: "Skipped: outside configured active hours.".to_string(),
                            filters: Vec::new(),
                        });
                    continue;
                }
                let cid = stored_id(criteria.get("id")).unwrap_or_default();
                if !cid.is_empty() {
                    verdict.evaluated_criteria_ids.push(cid.clone());
                }

                if criteria_has_wildcard_disk(criteria) {
                    let mut any_disk_met = false;
                    let mut first_crit_result: Option<MonitorEvaluationCriteriaResult> = None;
                    for (idx, disk_path) in disks.iter().enumerate() {
                        let narrowed = narrow_wildcard_disk_criteria(criteria, disk_path);
                        let mut labels = Map::new();
                        labels.insert("diskPath".to_string(), Value::String(disk_path.clone()));
                        let fp = compute_series_fingerprint(&labels);
                        let (filters_met, crit_result) = judge_criteria_with_recovery(
                            ctx,
                            step_id,
                            step_scope,
                            response,
                            &narrowed,
                            criteria,
                            Some(&fp),
                            match_history_checks,
                            seen_history_keys,
                        )
                        .await?;
                        if first_crit_result.is_none() || filters_met.is_some() {
                            first_crit_result = Some(crit_result);
                        }
                        if let Some(fm) = filters_met {
                            any_disk_met = true;
                            if let Some(row) = series_rows.get_mut(idx) {
                                row.met_criteria_ids.push(cid.clone());
                            }
                            let label_note = FeedMarkdown::template(
                                &["**Disk**: `", "`\n"],
                                &[MarkdownArg::Text(disk_path)],
                            )
                            .into_string();
                            let combined_fm = format!("{label_note}{fm}");
                            let context = request_context(ctx.monitor, step, response);
                            let failure_cause =
                                response.get("failureCause").and_then(Value::as_str);
                            let rc = render_root_cause(
                                criteria,
                                &combined_fm,
                                context.as_ref(),
                                failure_cause,
                            );
                            record_per_series_hit(verdict, criteria, &cid, fp, labels, None, rc);
                        }
                    }
                    if let Some(mut cr) = first_crit_result {
                        cr.met = any_disk_met;
                        summary.criteria_results.push(cr);
                    }
                } else {
                    let (filters_met, crit_result) = judge_criteria_with_recovery(
                        ctx,
                        step_id,
                        step_scope,
                        response,
                        criteria,
                        criteria,
                        Some(WHOLE_MONITOR_FINGERPRINT),
                        match_history_checks,
                        seen_history_keys,
                    )
                    .await?;
                    summary.criteria_results.push(crit_result);
                    if let Some(fm) = filters_met {
                        let context = request_context(ctx.monitor, step, response);
                        let failure_cause = response.get("failureCause").and_then(Value::as_str);
                        let rc = render_root_cause(criteria, &fm, context.as_ref(), failure_cause);
                        record_per_series_hit(
                            verdict,
                            criteria,
                            &cid,
                            WHOLE_MONITOR_FINGERPRINT.to_string(),
                            Map::new(),
                            None,
                            rc,
                        );
                    }
                }
            }
            summary.series_judged = Some(series_rows.len());
            summary.series = Some(MonitorEvaluationSeries {
                count: series_rows.len(),
                rows: series_rows,
            });
            return Ok(true);
        }
    }

    // Mode A2: Network Device `*` wildcard per-entity fan-out for interfaces, SNMP table rows,
    // and optical transceivers (`PerEntityCriteriaFanOut`, `#14433` Finding 4).
    if mtype == monitor_type::NETWORK_DEVICE
        && response.get("snmpTrapResponse").is_none_or(Value::is_null)
        && response.get("isStalePoll") != Some(&Value::Bool(true))
        && instances.iter().any(|c| {
            c.get("isEnabled") != Some(&Value::Bool(false))
                && is_criteria_active(c, ctx.monitor.now)
                && criteria_network_device_wildcard_kind(c).is_some()
        })
    {
        let entities = collect_network_device_fanout_entities(instances, response);
        if !entities.is_empty() {
            verdict.per_series_mode = true;
            let mut series_rows: Vec<MonitorEvaluationSeriesRow> = entities
                .iter()
                .map(|ent| MonitorEvaluationSeriesRow {
                    fingerprint: compute_series_fingerprint(&ent.labels),
                    labels: labels_to_btree(&ent.labels),
                    value_kind: ent.value_kind.to_string(),
                    value: None,
                    unit: None,
                    metric_name: Some(ent.display_label.clone()),
                    met_criteria_ids: Vec::new(),
                    is_keeping_status: None,
                })
                .collect();

            for criteria in instances {
                if criteria.get("isEnabled") == Some(&Value::Bool(false)) {
                    continue;
                }
                if !is_criteria_active(criteria, ctx.monitor.now) {
                    summary
                        .criteria_results
                        .push(MonitorEvaluationCriteriaResult {
                            criteria_id: stored_id(criteria.get("id")),
                            criteria_name: criteria
                                .get("name")
                                .and_then(Value::as_str)
                                .map(ToString::to_string),
                            filter_condition: match text_of(criteria, "filterCondition") {
                                "Any" => "Any".to_string(),
                                _ => "All".to_string(),
                            },
                            met: false,
                            message: "Skipped: outside configured active hours.".to_string(),
                            filters: Vec::new(),
                        });
                    continue;
                }
                let cid = stored_id(criteria.get("id")).unwrap_or_default();
                if !cid.is_empty() {
                    verdict.evaluated_criteria_ids.push(cid.clone());
                }

                if let Some(kind) = criteria_network_device_wildcard_kind(criteria) {
                    let mut any_ent_met = false;
                    let mut first_crit_result: Option<MonitorEvaluationCriteriaResult> = None;
                    for (idx, ent) in entities.iter().enumerate() {
                        if !ent.matches_wildcard_kind(&kind) {
                            continue;
                        }
                        let narrowed = narrow_network_device_wildcard_criteria(criteria, ent);
                        let fp = compute_series_fingerprint(&ent.labels);
                        let (filters_met, crit_result) = judge_criteria_with_recovery(
                            ctx,
                            step_id,
                            step_scope,
                            response,
                            &narrowed,
                            criteria,
                            Some(&fp),
                            match_history_checks,
                            seen_history_keys,
                        )
                        .await?;
                        if first_crit_result.is_none() || filters_met.is_some() {
                            first_crit_result = Some(crit_result);
                        }
                        if let Some(fm) = filters_met {
                            any_ent_met = true;
                            if let Some(row) = series_rows.get_mut(idx) {
                                row.met_criteria_ids.push(cid.clone());
                            }
                            let label_note = FeedMarkdown::template(
                                &["**", "**: `", "`\n"],
                                &[
                                    MarkdownArg::Text(ent.heading),
                                    MarkdownArg::Text(&ent.display_label),
                                ],
                            )
                            .into_string();
                            let combined_fm = format!("{label_note}{fm}");
                            let context = request_context(ctx.monitor, step, response);
                            let failure_cause =
                                response.get("failureCause").and_then(Value::as_str);
                            let rc = render_root_cause(
                                criteria,
                                &combined_fm,
                                context.as_ref(),
                                failure_cause,
                            );
                            record_per_series_hit(
                                verdict,
                                criteria,
                                &cid,
                                fp,
                                ent.labels.clone(),
                                ent.context.clone(),
                                rc,
                            );
                        }
                    }
                    if let Some(mut cr) = first_crit_result {
                        cr.met = any_ent_met;
                        summary.criteria_results.push(cr);
                    }
                } else {
                    let (filters_met, crit_result) = judge_criteria_with_recovery(
                        ctx,
                        step_id,
                        step_scope,
                        response,
                        criteria,
                        criteria,
                        Some(WHOLE_MONITOR_FINGERPRINT),
                        match_history_checks,
                        seen_history_keys,
                    )
                    .await?;
                    summary.criteria_results.push(crit_result);
                    if let Some(fm) = filters_met {
                        let context = request_context(ctx.monitor, step, response);
                        let failure_cause = response.get("failureCause").and_then(Value::as_str);
                        let rc = render_root_cause(criteria, &fm, context.as_ref(), failure_cause);
                        record_per_series_hit(
                            verdict,
                            criteria,
                            &cid,
                            WHOLE_MONITOR_FINGERPRINT.to_string(),
                            Map::new(),
                            None,
                            rc,
                        );
                    }
                }
            }
            summary.series_judged = Some(series_rows.len());
            summary.series = Some(MonitorEvaluationSeries {
                count: series_rows.len(),
                rows: series_rows,
            });
            return Ok(true);
        }
    }

    // Mode B: Metric / Infrastructure `seriesBreakdown` (`#14431`).
    if is_metric_backed_monitor_type(mtype) {
        if let Some(series_arr) = response
            .get("seriesBreakdown")
            .and_then(Value::as_array)
            .filter(|a| !a.is_empty())
        {
            verdict.per_series_mode = true;
            let capped = &series_arr[..series_arr.len().min(MAX_PER_SERIES_EVALUATED)];
            let mut series_rows: Vec<MonitorEvaluationSeriesRow> = Vec::with_capacity(capped.len());
            type SeriesPayloadEntry = (
                String,
                Map<String, Value>,
                Option<Map<String, Value>>,
                Value,
            );
            let mut series_payloads: Vec<SeriesPayloadEntry> = Vec::with_capacity(capped.len());

            for item in capped {
                let labels = item
                    .get("labels")
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                let fp = item
                    .get("fingerprint")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
                    .unwrap_or_else(|| compute_series_fingerprint(&labels));
                let context = item.get("context").and_then(Value::as_object).cloned();

                let mut view = response.clone();
                if let Some(obj) = view.as_object_mut() {
                    if let Some(agg) = item
                        .get("aggregatedResults")
                        .or_else(|| item.get("metricResult"))
                    {
                        obj.insert("metricResult".to_string(), agg.clone());
                    }
                    if let Some(b) = item.get("metricBaselinesByAlias") {
                        obj.insert("metricBaselinesByAlias".to_string(), b.clone());
                    }
                    if let Some(b) = item.get("metricBaseline") {
                        obj.insert("metricBaseline".to_string(), b.clone());
                    }
                    if let Some(cov) = item.get("metricWindowCoverage") {
                        obj.insert("metricWindowCoverage".to_string(), cov.clone());
                    }
                    obj.insert("seriesLabels".to_string(), Value::Object(labels.clone()));
                }

                let first_val = item
                    .get("aggregatedResults")
                    .or_else(|| item.get("metricResult"))
                    .and_then(Value::as_array)
                    .and_then(|a| a.first())
                    .and_then(|r| r.get("data"))
                    .and_then(Value::as_array)
                    .and_then(|d| d.last())
                    .and_then(|pt| pt.get("value"))
                    .and_then(Value::as_f64);

                series_rows.push(MonitorEvaluationSeriesRow {
                    fingerprint: fp.clone(),
                    labels: labels_to_btree(&labels),
                    value_kind: "metric".to_string(),
                    value: first_val,
                    unit: None,
                    metric_name: None,
                    met_criteria_ids: Vec::new(),
                    is_keeping_status: None,
                });
                series_payloads.push((fp, labels, context, view));
            }

            for criteria in instances {
                if criteria.get("isEnabled") == Some(&Value::Bool(false)) {
                    continue;
                }
                if !is_criteria_active(criteria, ctx.monitor.now) {
                    summary
                        .criteria_results
                        .push(MonitorEvaluationCriteriaResult {
                            criteria_id: stored_id(criteria.get("id")),
                            criteria_name: criteria
                                .get("name")
                                .and_then(Value::as_str)
                                .map(ToString::to_string),
                            filter_condition: match text_of(criteria, "filterCondition") {
                                "Any" => "Any".to_string(),
                                _ => "All".to_string(),
                            },
                            met: false,
                            message: "Skipped: outside configured active hours.".to_string(),
                            filters: Vec::new(),
                        });
                    continue;
                }
                let cid = stored_id(criteria.get("id")).unwrap_or_default();
                if !cid.is_empty() {
                    verdict.evaluated_criteria_ids.push(cid.clone());
                }

                let mut any_series_met = false;
                let mut first_crit_result: Option<MonitorEvaluationCriteriaResult> = None;
                for (idx, (fp, labels, context, view)) in series_payloads.iter().enumerate() {
                    let (filters_met, crit_result) = judge_criteria_with_recovery(
                        ctx,
                        step_id,
                        step_scope,
                        view,
                        criteria,
                        criteria,
                        Some(fp),
                        match_history_checks,
                        seen_history_keys,
                    )
                    .await?;
                    if first_crit_result.is_none() || filters_met.is_some() {
                        first_crit_result = Some(crit_result);
                    }
                    if let Some(fm) = filters_met {
                        any_series_met = true;
                        if let Some(row) = series_rows.get_mut(idx) {
                            row.met_criteria_ids.push(cid.clone());
                        }
                        let label_summary = format_series_label_summary(labels);
                        let combined_fm = if label_summary.is_empty() {
                            fm
                        } else {
                            let prefix = FeedMarkdown::template(
                                &["**Series**: `", "`\n"],
                                &[MarkdownArg::Text(&label_summary)],
                            )
                            .into_string();
                            format!("{prefix}{fm}")
                        };
                        let req_ctx = request_context(ctx.monitor, step, view);
                        let failure_cause = view.get("failureCause").and_then(Value::as_str);
                        let rc = render_root_cause(
                            criteria,
                            &combined_fm,
                            req_ctx.as_ref(),
                            failure_cause,
                        );
                        record_per_series_hit(
                            verdict,
                            criteria,
                            &cid,
                            fp.clone(),
                            labels.clone(),
                            context.clone(),
                            rc,
                        );
                    }
                }
                if let Some(mut cr) = first_crit_result {
                    cr.met = any_series_met;
                    summary.criteria_results.push(cr);
                }
            }

            summary.series_judged = Some(series_rows.len());
            summary.series = Some(MonitorEvaluationSeries {
                count: series_rows.len(),
                rows: series_rows,
            });
            return Ok(true);
        }
    }

    // Mode C: Logs / Traces `groupBreakdown` or `resolvedByAttributes` (`#14431`).
    if matches!(mtype, monitor_type::LOGS | monitor_type::TRACES)
        && (response.get("groupBreakdown").is_some()
            || response.get("hasResolvedByAttributes") == Some(&Value::Bool(true)))
    {
        verdict.per_series_mode = true;
        if response.get("hasResolvedByAttributes") == Some(&Value::Bool(true)) {
            let mut resolved_fps: Vec<String> = Vec::new();
            if let Some(arr) = response.get("resolvedGroups").and_then(Value::as_array) {
                for item in arr {
                    let labels = item
                        .get("labels")
                        .and_then(Value::as_object)
                        .cloned()
                        .unwrap_or_default();
                    let fp = item
                        .get("fingerprint")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToString::to_string)
                        .unwrap_or_else(|| compute_series_fingerprint(&labels));
                    if !resolved_fps.contains(&fp) {
                        resolved_fps.push(fp);
                    }
                }
            }
            verdict.explicit_resolved_fingerprints = Some(resolved_fps);
        }

        let groups_slice = response
            .get("groupBreakdown")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let capped = &groups_slice[..groups_slice.len().min(MAX_PER_SERIES_EVALUATED)];
        let count_field = if mtype == monitor_type::LOGS {
            "logCount"
        } else {
            "spanCount"
        };

        let mut series_rows: Vec<MonitorEvaluationSeriesRow> = Vec::with_capacity(capped.len());
        type GroupPayloadEntry = (
            String,
            Map<String, Value>,
            Option<Map<String, Value>>,
            Value,
        );
        let mut group_payloads: Vec<GroupPayloadEntry> = Vec::with_capacity(capped.len());

        for item in capped {
            let labels = item
                .get("labels")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            let fp = item
                .get("fingerprint")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
                .unwrap_or_else(|| compute_series_fingerprint(&labels));
            let context = item.get("context").and_then(Value::as_object).cloned();
            let count_val = item.get("count").and_then(Value::as_f64).unwrap_or(0.0);

            let mut view = response.clone();
            if let Some(obj) = view.as_object_mut() {
                obj.insert(count_field.to_string(), serde_json::json!(count_val));
                if let Some(b) = item.get("countBaseline") {
                    obj.insert("countBaseline".to_string(), b.clone());
                }
                obj.insert("seriesLabels".to_string(), Value::Object(labels.clone()));
                if let Some(ref c) = context {
                    obj.insert("groupContext".to_string(), Value::Object(c.clone()));
                }
            }

            series_rows.push(MonitorEvaluationSeriesRow {
                fingerprint: fp.clone(),
                labels: labels_to_btree(&labels),
                value_kind: if mtype == monitor_type::LOGS {
                    "log_group".to_string()
                } else {
                    "span_group".to_string()
                },
                value: Some(count_val),
                unit: None,
                metric_name: None,
                met_criteria_ids: Vec::new(),
                is_keeping_status: None,
            });
            group_payloads.push((fp, labels, context, view));
        }

        for criteria in instances {
            if criteria.get("isEnabled") == Some(&Value::Bool(false)) {
                continue;
            }
            if !is_criteria_active(criteria, ctx.monitor.now) {
                summary
                    .criteria_results
                    .push(MonitorEvaluationCriteriaResult {
                        criteria_id: stored_id(criteria.get("id")),
                        criteria_name: criteria
                            .get("name")
                            .and_then(Value::as_str)
                            .map(ToString::to_string),
                        filter_condition: match text_of(criteria, "filterCondition") {
                            "Any" => "Any".to_string(),
                            _ => "All".to_string(),
                        },
                        met: false,
                        message: "Skipped: outside configured active hours.".to_string(),
                        filters: Vec::new(),
                    });
                continue;
            }
            let cid = stored_id(criteria.get("id")).unwrap_or_default();
            if !cid.is_empty() {
                verdict.evaluated_criteria_ids.push(cid.clone());
            }

            let mut any_group_met = false;
            let mut first_crit_result: Option<MonitorEvaluationCriteriaResult> = None;
            for (idx, (fp, labels, context, view)) in group_payloads.iter().enumerate() {
                let (filters_met, crit_result) = judge_criteria_with_recovery(
                    ctx,
                    step_id,
                    step_scope,
                    view,
                    criteria,
                    criteria,
                    Some(fp),
                    match_history_checks,
                    seen_history_keys,
                )
                .await?;
                if first_crit_result.is_none() || filters_met.is_some() {
                    first_crit_result = Some(crit_result);
                }
                if let Some(fm) = filters_met {
                    any_group_met = true;
                    if let Some(row) = series_rows.get_mut(idx) {
                        row.met_criteria_ids.push(cid.clone());
                    }
                    let label_summary = format_series_label_summary(labels);
                    let combined_fm = if label_summary.is_empty() {
                        fm
                    } else {
                        let prefix = FeedMarkdown::template(
                            &["**Group**: `", "`\n"],
                            &[MarkdownArg::Text(&label_summary)],
                        )
                        .into_string();
                        format!("{prefix}{fm}")
                    };
                    let req_ctx = request_context(ctx.monitor, step, view);
                    let failure_cause = view.get("failureCause").and_then(Value::as_str);
                    let rc =
                        render_root_cause(criteria, &combined_fm, req_ctx.as_ref(), failure_cause);
                    record_per_series_hit(
                        verdict,
                        criteria,
                        &cid,
                        fp.clone(),
                        labels.clone(),
                        context.clone(),
                        rc,
                    );
                }
            }
            if let Some(mut cr) = first_crit_result {
                cr.met = any_group_met;
                summary.criteria_results.push(cr);
            }
        }

        summary.series_judged = Some(series_rows.len());
        summary.series = Some(MonitorEvaluationSeries {
            count: series_rows.len(),
            rows: series_rows,
        });
        return Ok(true);
    }

    Ok(false)
}

#[cfg(test)]
mod wave4_criteria_tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn network_device_wildcard_interface_fans_out_per_entity(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let now = Utc::now();
        let step_val = json!({
            "id": "step-nd-1",
            "monitorDestination": "10.0.0.1",
            "monitorCriteria": {
                "_type": "MonitorCriteria",
                "value": {
                    "monitorCriteriaInstanceArray": [{
                        "_type": "MonitorCriteriaInstance",
                        "value": {
                            "id": "crit-if-down",
                            "name": "Any Interface Down",
                            "filterCondition": "All",
                            "changeMonitorStatus": true,
                            "monitorStatusId": "00000000-0000-0000-0000-000000000002",
                            "filters": [{
                                "checkOn": extra_check_on::SNMP_INTERFACE_IS_DOWN,
                                "filterType": "True",
                                "snmpMonitorOptions": {
                                    "interfaceName": "*"
                                }
                            }]
                        }
                    }]
                }
            }
        });
        let step = step_val.as_object().ok_or("step object")?;
        let response = json!({
            "hostname": "10.0.0.1",
            "snmpResponse": {
                "isOnline": true,
                "systemInfo": { "sysName": "core-sw-01" },
                "interfaces": [
                    { "name": "eth0", "operStatus": "up", "adminStatus": "up" },
                    { "name": "eth1", "operStatus": "down", "adminStatus": "up" }
                ]
            }
        });
        let steps_root = json!({
            "_type": "MonitorSteps",
            "value": { "monitorStepsInstanceArray": [{ "_type": "MonitorStep", "value": step_val }] }
        });
        let ctx = AsyncJudgeContext {
            monitor: JudgedMonitor {
                monitor_type: monitor_type::NETWORK_DEVICE,
                now,
            },
            project_id: Uuid::new_v4(),
            monitor_id: Uuid::new_v4(),
            probe_id: None,
            monitoring_interval: Some("*/5 * * * *"),
            monitor_steps: &steps_root,
            keep_response_content: true,
            series_reader: None,
            criteria_in_effect: None,
            receiving_coverage: None,
        };
        let (verdict, summary) = judge_step_async(&ctx, step, &response).await?;
        assert!(
            verdict.per_series_mode,
            "wildcard '*' must engage per-series fan-out"
        );
        assert_eq!(summary.series_judged, Some(2));
        let hits: Vec<&PerSeriesMatch> = verdict
            .series_matches
            .iter()
            .filter(|m| m.criteria_id == "crit-if-down")
            .collect();
        assert_eq!(hits.len(), 1);
        assert_eq!(
            hits[0].labels.get("interfaceName").and_then(Value::as_str),
            Some("eth1")
        );
        assert!(
            hits[0].root_cause.contains("core-sw-01"),
            "rootCause should include rich network device context: {}",
            hits[0].root_cause
        );
        Ok(())
    }

    #[test]
    fn rich_non_request_context_formats_metric_and_device_details(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let now = Utc::now();
        let step_val = json!({
            "metricMonitor": {
                "metricViewConfig": {
                    "queryConfigs": [{
                        "metricQueryData": {
                            "filterData": { "metricName": "system.cpu.utilization", "unit": "%" }
                        }
                    }]
                }
            }
        });
        let step = step_val.as_object().ok_or("step object")?;
        let resp = json!({
            "metricResult": [{ "alias": "a", "data": [{ "value": 92.5 }] }],
            "seriesLabels": { "resource.host.name": "web-01" }
        });
        let ctx = request_context(
            JudgedMonitor {
                monitor_type: monitor_type::METRICS,
                now,
            },
            step,
            &resp,
        )
        .ok_or("expected metric context")?
        .into_string();
        assert!(ctx.contains("system.cpu.utilization"), "ctx={ctx}");
        assert!(ctx.contains("92.5"), "ctx={ctx}");
        assert!(ctx.contains("web-01"), "ctx={ctx}");
        Ok(())
    }
}
