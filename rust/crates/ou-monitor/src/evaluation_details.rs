//! Why an incident or an alert opened, as its page explains it (`MonitorEvaluationDetailsBuilder.ts`):
//! the criteria that was met with each of its filters, what the filters found and where, what the
//! check asked and what came back. Everything in it is without secrets and of a bounded size.

mod evidence;
mod excerpt;

use crate::claimed_monitor::WEBSITE;
use crate::criteria::words::quoted::cut;
use crate::criteria::{
    number_at, stored_id, text_of, INCOMING_REQUEST, REQUEST_MONITOR_TYPES, SSL_CERTIFICATE,
};
use crate::criteria_types::monitor_type;
use crate::evaluation_summary::{
    MonitorEvaluationCriteriaResult, MonitorEvaluationFilterResult, MonitorEvaluationSummary,
};
use crate::evidence_redaction::{configured_destination_of_step, redact_text, redact_url};
use chrono::{DateTime, SecondsFormat, Utc};
use evidence::Evidence;
use ou_config::js;
use ou_monitor_text::evaluation_sentence::EvaluationSentence;
use serde::Serialize;
use serde_json::{Map, Value};

/// What a reader of the details knows how to read.
const VERSION: u32 = 1;

/// How much is kept of a value and of a message, how many filters, and how much of a URL and of
/// the reason why a check failed.
const VALUE_CHARS: usize = 300;
const MESSAGE_CHARS: usize = 1_000;
const FILTERS: usize = 20;
const PROBE_NAME_CHARS: usize = 100;
const DESTINATION_CHARS: usize = 500;
const FAILURE_CHARS: usize = 500;

/// How large the details of a record may be, and what is kept when they are larger.
const MAX_BYTES: usize = 32 * 1024;
const SHORT_MESSAGE_CHARS: usize = 200;
const SHORT_VALUE_CHARS: usize = 100;
const FIRST_FILTERS: usize = 5;

/// The check that met a criteria.
#[derive(Debug, Clone, Copy)]
pub(crate) struct DescribedCheck<'a> {
    pub(crate) monitor_type: &'a str,
    /// Whether the monitor keeps what a check was answered with on its records.
    pub(crate) keeps_response_content: bool,
    pub(crate) step: &'a Map<String, Value>,
    /// The number of the step, among how many.
    pub(crate) step_position: (usize, usize),
    pub(crate) probe_name: Option<&'a str>,
    pub(crate) check: &'a Value,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
struct EvaluationDetails<'a> {
    version: u32,
    monitor_type: &'a str,
    evaluated_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    probe_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    step_number: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    step_count: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    criteria_id: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    criteria_name: Option<String>,
    filter_condition: &'a str,
    filters: Vec<FilterDetails<'a>>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    are_filters_truncated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    request: Option<Request>,
    #[serde(skip_serializing_if = "Option::is_none")]
    response: Option<Response>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    are_response_excerpts_off: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    is_trimmed_to_size_limit: bool,
}

/// A filter with what was asked of it and what it found.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
struct FilterDetails<'a> {
    check_on: &'a str,
    #[serde(skip_serializing_if = "str::is_empty")]
    filter_type: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    value: Option<Value>,
    met: bool,
    message: String,
    /// The sentence of the message, for each reader's language. Only beside the whole message.
    #[serde(skip_serializing_if = "Option::is_none")]
    message_sentence: Option<&'a EvaluationSentence>,
    #[serde(flatten)]
    evidence: Evidence,
}

/// What a check asked.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
struct Request {
    #[serde(skip_serializing_if = "Option::is_none")]
    method: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    url: Option<String>,
    /// The host or the address of a check that asks no URL.
    #[serde(skip_serializing_if = "Option::is_none")]
    destination: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    port: Option<u64>,
}

/// What came back.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
struct Response {
    #[serde(skip_serializing_if = "Option::is_none")]
    status_code: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    response_time_in_ms: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    is_online: Option<bool>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    is_timeout: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    failure_cause: Option<String>,
}

/// Why `criteria` was met by this check. `None` when it was not: a record that opened because
/// enough other probes agree says nothing of this probe's check.
pub(crate) fn evaluation_details(
    described: DescribedCheck<'_>,
    criteria: &Map<String, Value>,
    summary: &MonitorEvaluationSummary,
) -> Option<Value> {
    let result = result_of(criteria, summary).filter(|result| {
        result.met && result.skipped != Some(true) && !result.filters.is_empty()
    })?;
    let configured = criteria.get("filters").and_then(Value::as_array);
    let configured: Vec<&Map<String, Value>> = configured
        .into_iter()
        .flatten()
        .filter_map(Value::as_object)
        .collect();
    let filters = result.filters.iter().take(FILTERS).enumerate();
    let filters = filters.map(|(position, filter)| {
        let is_it =
            |configured: &&&Map<String, Value>| text_of(configured, "checkOn") == filter.check_on;
        let configured = configured
            .get(position)
            .filter(is_it)
            .or_else(|| configured.iter().find(is_it));
        details_of_filter(described, filter, configured.copied())
    });

    let (step_number, step_count) = described.step_position;
    let has_several_steps = step_count > 1 && step_number > 0;
    let mut details = EvaluationDetails {
        version: VERSION,
        monitor_type: described.monitor_type,
        evaluated_at: written_as_json(summary.evaluated_at),
        probe_name: described
            .probe_name
            .filter(|name| !name.is_empty())
            .map(|name| cut(name, PROBE_NAME_CHARS)),
        step_number: has_several_steps.then_some(step_number),
        step_count: has_several_steps.then_some(step_count),
        criteria_id: result.criteria_id.as_deref(),
        criteria_name: result
            .criteria_name
            .as_deref()
            .filter(|name| !name.is_empty())
            .map(|name| cut(name, VALUE_CHARS)),
        filter_condition: &result.filter_condition,
        filters: filters.collect(),
        are_filters_truncated: result.filters.len() > FILTERS,
        request: request_of(described),
        response: response_of(described),
        are_response_excerpts_off: !described.keeps_response_content,
        is_trimmed_to_size_limit: false,
    };
    details.fit_to(MAX_BYTES);
    serde_json::to_value(details).ok()
}

fn written_as_json(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// What the check says of a criteria: by its id, or by its name when it was saved without one. The
/// last one counts, which the judging of its recovery wrote.
fn result_of<'a>(
    criteria: &Map<String, Value>,
    summary: &'a MonitorEvaluationSummary,
) -> Option<&'a MonitorEvaluationCriteriaResult> {
    let id = stored_id(criteria.get("id"));
    let name = text_of(criteria, "name").trim();
    let mut results = summary.criteria_results.iter().rev();
    results.find(|result| match &id {
        Some(id) => result.criteria_id.as_ref() == Some(id),
        None => !name.is_empty() && result.criteria_name.as_deref() == Some(name),
    })
}

fn details_of_filter<'a>(
    described: DescribedCheck<'_>,
    filter: &'a MonitorEvaluationFilterResult,
    configured: Option<&Map<String, Value>>,
) -> FilterDetails<'a> {
    let message = cut(&filter.message, MESSAGE_CHARS);
    let is_whole = message == filter.message;
    let evidence = configured
        .filter(|_| filter.met)
        .map(|configured| Evidence::of(described, configured));
    FilterDetails {
        check_on: &filter.check_on,
        filter_type: &filter.filter_type,
        value: match &filter.value {
            None | Some(Value::Null) => None,
            Some(Value::Number(number)) => Some(Value::Number(number.clone())),
            Some(value) => Some(Value::String(cut(&js::value_to_string(value), VALUE_CHARS))),
        },
        met: filter.met,
        message,
        message_sentence: filter.message_sentence.as_ref().filter(|_| is_whole),
        evidence: evidence.unwrap_or_default(),
    }
}

/// The request of the check: the step's own URL or host as it was configured, with the names of
/// the monitor secrets in it and never their values, or how an Incoming Request monitor was asked.
fn request_of(described: DescribedCheck<'_>) -> Option<Request> {
    let known_method = |method: &str| {
        let method = method.to_uppercase();
        let is_known = matches!(
            method.as_str(),
            "GET" | "POST" | "DELETE" | "PUT" | "HEAD" | "PATCH"
        );
        is_known.then_some(method)
    };
    if described.monitor_type == INCOMING_REQUEST {
        let method = known_method(described.check.get("requestMethod")?.as_str()?)?;
        return Some(Request {
            method: Some(method),
            ..Request::default()
        });
    }

    let of_the_check = || configured_destination_of_step(described.check.as_object()?);
    let destination = configured_destination_of_step(described.step).or_else(of_the_check)?;
    match described.monitor_type {
        WEBSITE | monitor_type::API | SSL_CERTIFICATE | monitor_type::EXTERNAL_STATUS_PAGE => {
            let method = match text_of(described.step, "requestType") {
                _ if described.monitor_type != monitor_type::API => None,
                "" => known_method("GET"),
                method => known_method(method),
            };
            Some(Request {
                method,
                url: Some(cut(&redact_url(&destination), DESTINATION_CHARS)),
                ..Request::default()
            })
        }
        "Ping"
        | "IP"
        | "Port"
        | monitor_type::DNS
        | monitor_type::DNSSEC
        | monitor_type::DOMAIN
        | monitor_type::NTP => {
            let port = described.step.get("monitorDestinationPort");
            let port = port.map(|port| port.get("value").unwrap_or(port));
            let port = port.and_then(|port| match port {
                Value::String(text) => text.trim().parse().ok(),
                port => port.as_u64(),
            });
            Some(Request {
                destination: Some(cut(&redact_text(&destination), DESTINATION_CHARS)),
                port: port.filter(|port| *port > 0),
                ..Request::default()
            })
        }
        _ => None,
    }
}

/// What came back, for the checks that ask something of a URL or a host.
fn response_of(described: DescribedCheck<'_>) -> Option<Response> {
    let DescribedCheck {
        monitor_type,
        check,
        ..
    } = described;
    if !REQUEST_MONITOR_TYPES.contains(&monitor_type) {
        return None;
    }
    let has_status = matches!(monitor_type, WEBSITE | monitor_type::API);
    let failure = check.get("failureCause").and_then(Value::as_str);
    let failure = failure.map(str::trim).filter(|failure| !failure.is_empty());
    let response = Response {
        status_code: number_at(check, "/responseCode")
            .filter(|_| has_status)
            .map(js::json_number),
        response_time_in_ms: number_at(check, "/responseTimeInMs")
            .map(|time| js::json_number((time + 0.5).floor())),
        is_online: check.get("isOnline").and_then(Value::as_bool),
        is_timeout: check.get("isTimeout").and_then(Value::as_bool) == Some(true),
        failure_cause: failure.map(|failure| cut(&redact_text(failure), FAILURE_CHARS)),
    };
    (response != Response::default()).then_some(response)
}

impl EvaluationDetails<'_> {
    /// Leaves out what needs the most room and explains the least until the rest is small enough:
    /// the parts of responses, then the values of expressions, then the ends of the messages, then
    /// the filters after the first few.
    fn fit_to(&mut self, max_bytes: usize) {
        let steps: [fn(&mut FilterDetails<'_>); 3] = [
            |filter| filter.evidence.excerpt = None,
            |filter| filter.evidence.without_field_values(),
            |filter| {
                filter.message = cut(&filter.message, SHORT_MESSAGE_CHARS);
                filter.message_sentence = None;
                filter.evidence.cut_actual(SHORT_VALUE_CHARS);
            },
        ];
        for step in steps {
            if self.bytes() <= max_bytes {
                return;
            }
            self.filters.iter_mut().for_each(step);
            self.is_trimmed_to_size_limit = true;
        }
        if self.bytes() > max_bytes {
            self.filters.truncate(FIRST_FILTERS);
            self.are_filters_truncated = true;
        }
    }

    fn bytes(&self) -> usize {
        serde_json::to_vec(self).map_or(usize::MAX, |written| written.len())
    }
}

#[cfg(test)]
mod tests;
