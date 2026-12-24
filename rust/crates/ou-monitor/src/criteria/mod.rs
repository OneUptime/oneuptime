//! Judging a probe's check against a monitor step's criteria, as Node's
//! `MonitorCriteriaEvaluator` judges its common path with
//! `Criteria/APIRequestCriteria` and `Criteria/CompareCriteria`: each filter
//! on the check alone, the criteria in order, the first one met deciding.
//!
//! Layout of this tree:
//! - [`criteria`](self): synchronous request/SSL/incoming-request filter evaluation,
//!   shared comparison helpers, and top-level dispatch.
//! - [`types`]: synchronous filter evaluators for all extended monitor types
//!   (Synthetic, Custom JS, DNS/DNSSEC, NTP, Domain, SQL/Database, External Status Page,
//!   Server, Incoming Email, Network Device, Probe Status, Telemetry, and Infrastructure;
//!   re-exported at `crate::criteria_types` for backward compatibility).
//! - `async_eval`: asynchronous evaluation adding `ou-sandbox` JavaScript expressions,
//!   and recovery criteria.
//! - `over_time`: filters judged with the checks before: a window of them, how many of them
//!   matched, or the one before.
//! - `per_series`: judging every disk, port, table row, metric series and log or trace group on
//!   its own.
//! - `recovery`: when a monitor that is off its default status comes back to it.
//!
//! What synchronous evaluation cannot judge on a single check alone (filters
//! evaluated over time, counted over checks or compared with the previous check,
//! a criteria held until its own recovery condition is met, or a JavaScript
//! expression filter requiring async sandbox evaluation) answers [`NotJudged`],
//! so nothing changes on a guess.

pub(crate) mod recovery;
pub mod types;

pub(crate) use self::per_series::{
    series_found, standing_of_each_series, LeftOut, SeriesFound, SeriesStanding,
};
pub use self::recovery::SeriesOfCheck;
use self::types::{
    device_says_nothing_of, every_series_times, extra_check_on, find_disk_metric,
    interface_matches_scope, interfaces_with_utilization, is_anomaly_filter_type,
    is_metric_backed_monitor_type, is_only_missed, judge_interface_anomaly, monitor_type,
    normalize_snmp_oid, to_agent_disk_path, unread, walked_table, EVERY_SERIES_TIMES,
};
use crate::active_hours::is_criteria_active;
use crate::anomaly::hour_baseline::BaselineWindow;
use crate::anomaly::settings::AnomalySettings;
use crate::claimed_monitor::WEBSITE;
use crate::evaluation_summary::{
    MonitorEvaluationCriteriaResult, MonitorEvaluationEvent, MonitorEvaluationFilterResult,
    MonitorEvaluationSeries, MonitorEvaluationSeriesRow, MonitorEvaluationSummary,
};
use crate::evidence_redaction::redact_url;
use crate::grouping::{compute_series_fingerprint, WHOLE_MONITOR_FINGERPRINT};
use crate::history::{
    describe_minutes, describe_recovered, describe_recovery_held, has_match_history,
    is_judged_check_by_check, judge_counted_checks, judge_match_history, judge_window,
    match_history_filter_key, metric_name_for_filter, to_recovery_criteria, without_window,
    CheckJudgement, CheckMatch, CriteriaInEffect, FilterWindow, InMemoryMonitorSeriesReader,
    InterfaceHistoryQuery, JudgedCheck, MonitorSeriesReader, MonitorStepSeriesScope, NoDataPolicy,
    OverTimeOutcome, OverTimeType, PreviousCheckComparison, DISK_PATH_ATTRIBUTE,
};
use crate::js_expression::evaluate_javascript_expression;
use crate::monitor_metrics::dns_answer_fingerprint;
use crate::receiving_coverage::{ReceivingCoverage, ReceivingSilence};
use crate::record_text::REQUEST_BODY_TEXT;
use chrono::{DateTime, Utc};
use ou_markdown::escape::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_network_events::snmp_trap::noted_trap_interface;
use serde::de::IgnoredAny;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;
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
    /// The criteria as stored, shared by all the series that met it.
    pub criteria: Arc<Map<String, Value>>,
    pub fingerprint: String,
    pub labels: Map<String, Value>,
    /// What the telemetry the series was read from calls what its labels say, when that is known
    /// to be something else: PromQL's `resource_host_name` is `resource.host.name` there.
    pub attributes: Option<Map<String, Value>>,
    pub context: Option<Map<String, Value>>,
    pub root_cause: String,
}

impl PerSeriesMatch {
    /// What says which host, service or other resource the series is about
    /// (`SeriesResourceLabels.identityOf`).
    pub(crate) fn identity(&self) -> &Map<String, Value> {
        self.attributes.as_ref().unwrap_or(&self.labels)
    }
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
    /// The criteria that were not met because what they look back on, earlier checks or earlier
    /// weeks, could not be read: nobody knows whether they are, so what they opened and the
    /// status they set stay as they are.
    pub undecided_criteria_ids: Vec<String>,
    /// The series that keep the monitor's status while no criteria sets one: they met a criteria
    /// of a problem, and none that brings the monitor back since (`seriesKeepingStatus`).
    pub series_keeping_status: Vec<SeriesOfCheck>,
    /// The series behind the monitor's status once the check is acted on, for the next one to
    /// wait for; `None` when no list of them is kept (`seriesBehindStatus`).
    pub series_behind_status: Option<Vec<String>>,
    /// The series with an incident or alert open that the check found and could not judge, by
    /// fingerprint: it stays open.
    pub series_not_judged: Vec<String>,
    /// The series that have gone silent, by the criteria that is not over for them: what it opened
    /// for one of them stays open.
    pub silent_series: BTreeMap<String, HashSet<String>>,
    /// The labels that name the host, cluster or other resource of each series that was acted on,
    /// by fingerprint: a later check that does not find one asks whether its resource still
    /// reports.
    pub resources_of_series: Map<String, Value>,
}

impl StepVerdict {
    /// Names the window of telemetry that was judged in every root cause: its logs, metrics or
    /// spans are found where the check found them.
    pub(crate) fn name_window(&mut self, window: &str) {
        let first = self.first_met.iter_mut().chain(&mut self.status_met);
        let of_criteria = first.chain(&mut self.met).map(|met| &mut met.root_cause);
        let of_series = self
            .series_matches
            .iter_mut()
            .map(|series| &mut series.root_cause);
        for root_cause in of_criteria.chain(of_series) {
            root_cause.push_str(&format!("\n**Window Judged**: {window}\n"));
        }
    }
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
        Value::String(text) => parse_js_int(text),
        _ => None,
    }
}

/// JavaScript's `parseInt(text)` via [`ou_config::js::parse_int`], mapping `NaN` to `None`.
fn parse_js_int(text: &str) -> Option<f64> {
    let value = ou_config::js::parse_int(text, None);
    (!value.is_nan()).then_some(value)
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

/// The body a check was answered with, as text: its JSON where it is an object or a list. An answer
/// of nothing has the empty text, so that "Not Contains" is met by it. There is no body where the
/// check got no answer, where a stored copy of it leaves the body out, or where the probe asked a
/// website for its headers alone, as it does until a filter reads the page.
fn body_text(monitor_type: &str, response: &Value) -> Option<String> {
    let body = response.get("responseBody");
    let text = body.map(js_string).unwrap_or_default();
    let is_empty_answer = || {
        (monitor_type == monitor_type::API || (monitor_type == WEBSITE && body.is_some()))
            && number_at(response, "/responseCode").is_some_and(|code| code != 0.0)
            && !truthy(response.get("isResponseContentOmitted"))
    };
    (!text.is_empty() || is_empty_answer()).then_some(text)
}

/// Whether the body has `wanted` in it. The Node.js probe reported the text an API answers with as
/// `{"data": "the text"}`, so a filter may have the text's quotation marks and line breaks the way
/// that JSON writes them.
fn body_contains(monitor_type: &str, body: &str, wanted: &str) -> bool {
    if body.contains(wanted) {
        return true;
    }
    if monitor_type != monitor_type::API || !wanted.contains(['"', '\\']) {
        return false;
    }
    let start = body.trim_start_matches([' ', '\t', '\n', '\r']);
    let is_text =
        !start.starts_with(['{', '[']) || serde_json::from_str::<IgnoredAny>(body).is_err();
    is_text && json!({ "data": body }).to_string().contains(wanted)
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

/// Whether Node judges the filter with what it stored of earlier checks. Never a metric's: the
/// check read its window already, and the options only say how the values of it are compared.
fn is_judged_over_time(filter: &Map<String, Value>) -> bool {
    text_of(filter, "checkOn") != extra_check_on::METRIC_VALUE
        && truthy(filter.get("evaluateOverTime"))
        && truthy(filter.get("evaluateOverTimeOptions"))
}

/// Whether a check may leave the filter undecided: it compares the check with earlier data, which
/// may be data that cannot be read, or runs an expression, which may be stopped before its end.
pub(crate) fn may_stay_undecided(filter: &Map<String, Value>) -> bool {
    is_judged_over_time(filter)
        || is_anomaly_filter_type(text_of(filter, "filterType"))
        || text_of(filter, "checkOn") == check_on::JAVASCRIPT_EXPRESSION
}

/// What every synchronous filter needs before it is judged on the check alone.
pub(crate) fn judged_on_the_check(filter: &Map<String, Value>) -> Result<(), NotJudged> {
    let check_on = text_of(filter, "checkOn");
    if check_on == check_on::JAVASCRIPT_EXPRESSION {
        return Err(NotJudged(
            "a JavaScript expression filter requires async sandbox evaluation".to_string(),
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
    monitor_type: &str,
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
        check_on::RESPONSE_BODY => body_text(monitor_type, response).and_then(|body| {
            let wanted = threshold.filter(|value| truthy(Some(value)))?;
            let text = js_string(wanted);
            let has = body_contains(monitor_type, &body, &text);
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
        Value::String(text) => parse_js_int(text),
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
    if let Some(sent) = request.get(REQUEST_BODY_TEXT).and_then(Value::as_str) {
        return sent.to_string();
    }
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
    judge_filter_with_in_effect(monitor, response, filter, false).map(CheckJudgement::finding)
}

/// Same as [`judge_filter`] while propagating whether the enclosing criteria is already
/// in effect for the evaluated monitor/series (`MetricWindowCoverage` hold).
pub(crate) fn judge_filter_with_in_effect(
    monitor: JudgedMonitor<'_>,
    response: &Value,
    filter: &Map<String, Value>,
    criteria_already_in_effect: bool,
) -> Result<CheckJudgement, NotJudged> {
    if REQUEST_MONITOR_TYPES.contains(&monitor.monitor_type) {
        return Ok(judge_request_filter(monitor.monitor_type, response, filter)?.into());
    }
    if monitor.monitor_type == SSL_CERTIFICATE {
        return Ok(judge_certificate_filter(response, filter, monitor.now)?.into());
    }
    if monitor.monitor_type == INCOMING_REQUEST {
        return Ok(judge_incoming_request_filter(response, filter, monitor.now)?.into());
    }
    self::types::judge_extended_filter_with_in_effect(
        monitor,
        response,
        filter,
        criteria_already_in_effect,
    )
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
pub(crate) fn typed_text(value: Option<&Value>) -> Option<String> {
    let value = value?;
    let inner = value.get("value").unwrap_or(value);
    match inner {
        Value::String(text) => Some(text.clone()),
        Value::Number(number) => number.as_f64().map(js_number),
        _ => None,
    }
    .filter(|text| !text.is_empty())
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

/// The sections that say something, one below the other.
fn joined<const N: usize>(sections: [Option<MarkdownText>; N]) -> Option<MarkdownText> {
    let sections: Vec<MarkdownText> = sections.into_iter().flatten().collect();
    if sections.is_empty() {
        return None;
    }
    let args: Vec<MarkdownArg<'_>> = sections.iter().map(MarkdownArg::Markdown).collect();
    Some(FeedMarkdown::join(&args, "\n"))
}

/// What the root cause says of the request and the response
/// (`buildRootCauseContext`). Preserves byte-for-byte parity for HTTP/Ping/IP/Port/SSL/NTP
/// request monitors and adds rich per-type evidence (metric name, unit, series,
/// probe, device, database, DNS, status page, server, probe status) for all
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
            | monitor_type::NTP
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
            redact_url(&destination)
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
    let time_server = response
        .get("ntpResponse")
        .filter(|ntp| ntp.get("isOnline") == Some(&Value::Bool(true)));
    snapshot.extend(time_server.into_iter().flat_map(time_server::facts));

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

    joined([
        section("**Request Details**\n", &request),
        section("\n\n**Response Snapshot**\n", &snapshot),
        section("\n\n**Request Failed Details**\n", &failure),
    ])
}

/// What the check of a network device measured: its walk's time, its ping
/// (`getNetworkDevicePingResponseDetails`) and whether the walk timed out.
fn network_device_snapshot(response: &Value) -> Vec<MarkdownText> {
    let mut lines = Vec::new();
    if let Some(time) = number_at(response, "/responseTimeInMs") {
        let walked = response.get("snmpResponse").is_some_and(Value::is_object);
        let label = if walked {
            "- SNMP Response Time: "
        } else {
            "- Response Time: "
        };
        lines.push(detail(label, &format_milliseconds(time)));
    }
    if let Some(ping) = response.get("pingResponse").filter(|ping| ping.is_object()) {
        let loss = number_at(ping, "/packetLossPercent");
        let reachable = ping
            .get("isReachable")
            .and_then(Value::as_bool)
            .unwrap_or(loss.is_some_and(|loss| loss < 100.0));
        let verdict = if reachable {
            "Reachable"
        } else {
            "Unreachable"
        };
        lines.push(detail("- ICMP Reachability: ", verdict));
        if let Some(time) = number_at(ping, "/avgRoundTripTimeInMs") {
            lines.push(detail("- ICMP Response Time: ", &format_milliseconds(time)));
        }
        if let Some(loss) = loss {
            let loss = js_number((loss * 100.0).round() / 100.0);
            lines.push(detail("- Packet Loss: ", &format!("{loss}%")));
        }
        // The poll's own cause stands on a line of its own.
        let ping_error = text_at(ping, "failureCause")
            .filter(|cause| Some(*cause) != text_at(response, "failureCause"));
        lines.extend(ping_error.map(|cause| detail("- Ping Error: ", cause)));
    }
    if let Some(timed_out) = response.get("isTimeout").and_then(Value::as_bool) {
        let timed_out = if timed_out { "Yes" } else { "No" };
        lines.push(detail("- Timed Out: ", timed_out));
    }
    lines
}

/// The text of `key`, trimmed, unless it says nothing.
fn text_at<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    let text = value.get(key).and_then(Value::as_str)?.trim();
    (!text.is_empty()).then_some(text)
}

/// Rich per-type root-cause context for Metrics/Infra, Network Device, Server,
/// Database, SQL Query, DNS/DNSSEC/Domain, External Status Page, Probe Status,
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
            if let Some(trap) = response.get("snmpTrapResponse") {
                let interface = noted_trap_interface(trap);
                if !interface.is_empty() {
                    details.push(detail("- Trap Interface: ", &interface));
                }
            }
            joined([
                section("**Network Device Context**\n", &details),
                section(
                    "\n\n**Response Snapshot**\n",
                    &network_device_snapshot(response),
                ),
            ])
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
                .or_else(|| response.get("sqlQueryMonitorResponse"))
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
            if let Some(err) = resp_obj
                .and_then(|o| o.get("queryError"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                details.push(detail("- Query Error: ", err));
            }
            section("**Database Context**\n", &details)
        }
        monitor_type::DNS | monitor_type::DNSSEC | monitor_type::DOMAIN => {
            let sub = response
                .get("dnsResponse")
                .or_else(|| response.get("dnssecResponse"))
                .or_else(|| response.get("domainResponse"));
            if let Some(dom) = sub
                .and_then(|o| o.get("domainName"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                details.push(detail("- Target: ", dom));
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

mod async_eval;
mod over_time;
mod per_series;
mod time_server;
mod words;

pub(crate) use async_eval::judge_step_async_read_only;
use async_eval::*;
pub use async_eval::{judge_step_async, AsyncJudgeContext};
use over_time::*;
use per_series::*;
pub(crate) use per_series::{counts_missing_series_as_zero, RESOURCE_STILL_REPORTS, SILENT_SERIES};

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

    #[test]
    fn a_filter_on_earlier_data_or_with_an_expression_may_stay_undecided() {
        let may = |filter: Value| filter.as_object().is_some_and(may_stay_undecided);
        assert!(may(
            json!({ "checkOn": check_on::JAVASCRIPT_EXPRESSION, "value": "true" })
        ));
        assert!(may(
            json!({ "checkOn": check_on::RESPONSE_TIME, "filterType": "Anomalously High" })
        ));
        assert!(may(json!({
            "checkOn": check_on::RESPONSE_TIME,
            "evaluateOverTime": true,
            "evaluateOverTimeOptions": { "timeValueInMinutes": 5 },
        })));
        assert!(!may(
            json!({ "checkOn": check_on::RESPONSE_TIME, "filterType": "Greater Than" })
        ));
    }

    #[test]
    fn sync_javascript_expression_filter_reports_async_sandbox_requirement(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let filter_val = json!({
            "checkOn": check_on::JAVASCRIPT_EXPRESSION,
            "filterType": filter_type::TRUE,
            "value": "{{responseStatusCode}} === 200"
        });
        let filter = filter_val.as_object().ok_or("filter object")?;
        let expected = NotJudged(
            "a JavaScript expression filter requires async sandbox evaluation".to_string(),
        );
        assert_eq!(
            judge_request_filter(monitor_type::API, &json!({}), filter),
            Err(expected.clone())
        );
        assert_eq!(
            self::types::judge_extended_filter(
                JudgedMonitor {
                    monitor_type: monitor_type::DNS,
                    now: Utc::now(),
                },
                &json!({}),
                filter,
            ),
            Err(expected)
        );
        Ok(())
    }

    #[test]
    fn sql_query_context_reads_sql_query_monitor_response_and_query_error(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let now = Utc::now();
        let step_val = json!({});
        let step = step_val.as_object().ok_or("step object")?;
        let resp = json!({
            "sqlQueryMonitorResponse": {
                "isOnline": false,
                "rowCount": 0,
                "responseTimeInMs": 42.5,
                "queryError": "relation \"orders\" does not exist"
            }
        });
        let ctx = request_context(
            JudgedMonitor {
                monitor_type: monitor_type::SQL_QUERY,
                now,
            },
            step,
            &resp,
        )
        .ok_or("expected SQL query context")?
        .into_string();
        assert!(ctx.contains("Row Count: 0"), "ctx={ctx}");
        assert!(ctx.contains("Response Time: 42.5"), "ctx={ctx}");
        assert!(
            ctx.contains("Query Error: relation \"orders\" does not exist"),
            "ctx={ctx}"
        );
        Ok(())
    }

    #[tokio::test]
    async fn network_device_wildcard_table_fanout_uses_label_table_name_and_disambiguates_duplicates(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let now = Utc::now();
        // A4-T7-09: two rows with the same `label` ("PSU") and distinct `index` ("1" vs "2")
        // must BOTH fan out independently using `index:1` / `index:2`, with `snmpTable` set to
        // `snapshot.name` ("Power Supplies") and `snmpTableRowIndex` populated.
        let step_val = json!({
            "id": "step-nd-tbl",
            "monitorCriteria": {
                "_type": "MonitorCriteria",
                "value": {
                    "monitorCriteriaInstanceArray": [{
                        "_type": "MonitorCriteriaInstance",
                        "value": {
                            "id": "crit-psu",
                            "name": "PSU Unhealthy",
                            "filterCondition": "All",
                            "filters": [{
                                "checkOn": extra_check_on::SNMP_TABLE_ROW_UNHEALTHY,
                                "filterType": "True",
                                "snmpMonitorOptions": {
                                    "tableKey": "psu",
                                    "tableRow": "*"
                                }
                            }]
                        }
                    }]
                }
            }
        });
        let step = step_val.as_object().ok_or("step object")?;
        let steps = json!({ "value": { "monitorStepsInstanceArray": [{ "value": step_val }] } });
        let response = json!({
            "snmpResponse": {
                "isOnline": true,
                "tables": [{
                    "key": "psu",
                    "name": "Power Supplies",
                    "columns": [{ "oid": "1.2.3", "name": "Status", "healthyValues": ["1"] }],
                    "rows": [
                        { "index": "1", "label": "PSU", "cells": { "1.2.3": { "isHealthy": true } } },
                        { "index": "2", "label": "PSU", "cells": { "1.2.3": { "isHealthy": false } } }
                    ]
                }]
            }
        });
        let ctx = AsyncJudgeContext {
            monitor: JudgedMonitor {
                monitor_type: monitor_type::NETWORK_DEVICE,
                now,
            },
            project_id: Uuid::new_v4(),
            monitor_id: Uuid::new_v4(),
            probe_id: None,
            monitoring_interval: Some("* * * * *"),
            monitor_steps: &steps,
            keep_response_content: false,
            series_reader: None,
            criteria_in_effect: None,
            receiving_coverage: None,
        };
        let (verdict, _summary) = judge_step_async(&ctx, step, &response).await?;
        assert_eq!(
            verdict.series_matches.len(),
            1,
            "only index:2 is unhealthy, must match independently from healthy index:1: {:?}",
            verdict.series_matches
        );
        let matched = &verdict.series_matches[0];
        assert_eq!(
            matched.labels.get("snmpTable"),
            Some(&json!("Power Supplies"))
        );
        assert_eq!(matched.labels.get("snmpTableRow"), Some(&json!("PSU")));
        assert_eq!(matched.labels.get("snmpTableRowIndex"), Some(&json!("2")));
        Ok(())
    }

    #[test]
    fn transceiver_rx_power_drop_reads_canonical_object_and_excludes_today_slot(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let now = Utc::now();
        // A4-T7-04: Single-day history (today only) has NO prior baseline -> must NOT trigger drop!
        let today_only = json!({
            "snmpResponse": {
                "isOnline": true,
                "transceivers": [{
                    "interfaceIndex": 1,
                    "interfaceName": "Te1/1",
                    "isPresent": true,
                    "health": "healthy",
                    "measurements": {
                        "rxPower": { "readings": [{ "value": -10.0 }] }
                    },
                    "rxPowerHistory": {
                        "firstDay": "2026-04-15",
                        "dailyAverageDbm": [-2.0],
                        "lastDaySamples": 3
                    }
                }]
            }
        });
        let filter_val = json!({
            "checkOn": extra_check_on::SNMP_TRANSCEIVER_RX_DROP,
            "filterType": "Greater Than",
            "value": 3.0,
            "snmpMonitorOptions": { "interfaceName": "Te1/1" }
        });
        let filter = filter_val.as_object().ok_or("filter object")?;
        assert!(
            self::types::judge_extended_filter(
                JudgedMonitor {
                    monitor_type: monitor_type::NETWORK_DEVICE,
                    now,
                },
                &today_only,
                filter,
            )?
            .is_none(),
            "today's slot alone must not form a prior baseline peak"
        );

        // Two-day history: prior day -3.0 dBm, today -1.0 dBm (excluded!), current -7.0 dBm ->
        // drop = (-3.0) - (-7.0) = 4.0 dB (NOT (-1.0) - (-7.0) = 6.0 dB!).
        let multi_day = json!({
            "snmpResponse": {
                "isOnline": true,
                "transceivers": [{
                    "interfaceIndex": 1,
                    "interfaceName": "Te1/1",
                    "isPresent": true,
                    "health": "warning",
                    "measurements": {
                        "rxPower": { "readings": [{ "value": -7.0 }] }
                    },
                    "rxPowerHistory": {
                        "firstDay": "2026-04-14",
                        "dailyAverageDbm": [-3.0, -1.0],
                        "lastDaySamples": 1
                    }
                }]
            }
        });
        // Drop > 3.0 triggers (4.0 > 3.0), while Drop > 5.0 does NOT trigger (today's -1.0 excluded!).
        assert!(self::types::judge_extended_filter(
            JudgedMonitor {
                monitor_type: monitor_type::NETWORK_DEVICE,
                now,
            },
            &multi_day,
            filter,
        )?
        .is_some());
        let high_filter_val = json!({
            "checkOn": extra_check_on::SNMP_TRANSCEIVER_RX_DROP,
            "filterType": "Greater Than",
            "value": 5.0,
            "snmpMonitorOptions": { "interfaceName": "Te1/1" }
        });
        assert!(self::types::judge_extended_filter(
            JudgedMonitor {
                monitor_type: monitor_type::NETWORK_DEVICE,
                now,
            },
            &multi_day,
            high_filter_val.as_object().ok_or("high filter")?,
        )?
        .is_none());

        // camelCase health ("alarm", "warning", "portDisabled") works identically to PascalCase.
        let camel_alarm_filter = json!({
            "checkOn": extra_check_on::SNMP_TRANSCEIVER_WARNING,
            "filterType": "True",
            "snmpMonitorOptions": { "interfaceName": "Te1/1" }
        });
        assert!(self::types::judge_extended_filter(
            JudgedMonitor {
                monitor_type: monitor_type::NETWORK_DEVICE,
                now,
            },
            &multi_day,
            camel_alarm_filter.as_object().ok_or("camel filter")?,
        )?
        .is_some());
        Ok(())
    }
}
