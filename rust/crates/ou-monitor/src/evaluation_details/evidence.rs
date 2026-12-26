//! What a filter that was met found in the check, and where (`MonitorEvaluationEvidence.ts`): the
//! value, what it was read from, what the names of an expression held, and the part of a body that
//! has the filter's text. What there is no such thing for is told by the filter's message alone.

use super::excerpt::{excerpt_around, excerpt_of_start, Excerpt};
use super::{DescribedCheck, VALUE_CHARS};
use crate::claimed_monitor::WEBSITE;
use crate::criteria::words::quoted::cut;
use crate::criteria::{
    body_text, check_on, filter_type, is_judged_over_time, js_string, number_at, request_body_text,
    text_as_json, text_of, INCOMING_REQUEST, REQUEST_MONITOR_TYPES,
};
use crate::criteria_types::{
    extra_check_on, judge_single_custom_code, monitor_type, resolve_result_value_path,
};
use crate::evidence_redaction::{
    is_sensitive_header_name, redact_json, redact_text, EVIDENCE_REDACTED,
};
use crate::history::{FilterWindow, OverTimeType};
use crate::js_expression::{values_of_expression, ExpressionFieldValue};
use ou_config::js;
use serde::Serialize;
use serde_json::{Map, Value};

/// How many of a response's header names are listed, and how much of each.
const LISTED_HEADERS: usize = 20;
const HEADER_NAME_CHARS: usize = 100;

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Evidence {
    /// The value of this check, as a text in English.
    #[serde(skip_serializing_if = "Option::is_none")]
    actual: Option<String>,
    /// A measured one as its number and its unit, which each language writes in its own way.
    #[serde(skip_serializing_if = "Option::is_none")]
    actual_number: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    actual_unit: Option<&'static str>,
    /// The window that was judged instead of this check's value alone.
    #[serde(skip_serializing_if = "Option::is_none")]
    window_minutes: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    window_type: Option<&'static str>,
    /// Where it was found: a field of a JSON body, a header, a path in a script's result.
    #[serde(skip_serializing_if = "Option::is_none")]
    field: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    field_values: Vec<ExpressionFieldValue>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    are_field_values_truncated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) excerpt: Option<Excerpt>,
    #[serde(skip_serializing_if = "Option::is_none")]
    excerpt_omission: Option<Omission>,
}

/// Why there is no part of the response to show.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
enum Omission {
    /// The monitor keeps nothing of its responses.
    ResponseExcerptsOff,
    /// What was found is part of a secret.
    MatchedTextMasked,
    EmptyBody,
}

impl Evidence {
    pub(super) fn of(described: DescribedCheck<'_>, filter: &Map<String, Value>) -> Self {
        let mut evidence = Self::of_this_check(described, filter);
        let window = is_judged_over_time(filter)
            .then(|| FilterWindow::of_filter(filter, described.monitor_type))
            .filter(|window| window.minutes > 0.0);
        if let Some(window) = window {
            evidence.window_minutes = Some(js::json_number(window.minutes));
            evidence.window_type = window.kind.map(OverTimeType::name);
        }
        evidence
    }

    fn of_this_check(described: DescribedCheck<'_>, filter: &Map<String, Value>) -> Self {
        let DescribedCheck {
            monitor_type,
            check,
            ..
        } = described;
        if text_of(filter, "checkOn") == check_on::JAVASCRIPT_EXPRESSION {
            return Self::of_expression(described, filter);
        }
        match monitor_type {
            of_a_request if REQUEST_MONITOR_TYPES.contains(&of_a_request) => {
                Self::of_request(described, filter)
            }
            monitor_type::NETWORK_DEVICE => Self::of_device(check, filter),
            INCOMING_REQUEST => Self::of_incoming_request(described, filter),
            monitor_type::CUSTOM_JS_CODE => check
                .get("customCodeMonitorResponse")
                .map(|run| Self::of_script(run, filter))
                .unwrap_or_default(),
            // A run for each browser and screen size: it was met by the first that meets it.
            monitor_type::SYNTHETIC_MONITOR => check
                .get("syntheticMonitorResponse")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .find(|run| judge_single_custom_code(run, None, filter).is_some())
                .map(|run| Self::of_script(run, filter))
                .unwrap_or_default(),
            _ => Self::default(),
        }
    }

    /// What a probe asked of a website, an API or a host.
    fn of_request(described: DescribedCheck<'_>, filter: &Map<String, Value>) -> Self {
        let check = described.check;
        let has_body = matches!(described.monitor_type, WEBSITE | monitor_type::API);
        let headers = check.get("responseHeaders");
        match text_of(filter, "checkOn") {
            check_on::RESPONSE_TIME => Self::measured(check, "/responseTimeInMs", "ms"),
            check_on::RESPONSE_STATUS_CODE => Self {
                actual: number_at(check, "/responseCode").map(js::number_to_string),
                ..Self::default()
            },
            check_on::IS_ONLINE => Self::yes_or_no(check, "/isOnline"),
            check_on::IS_REQUEST_TIMEOUT => Self::yes_or_no(check, "/isTimeout"),
            check_on::PACKET_LOSS_PERCENT => {
                Self::measured(check, "/pingResponse/packetLossPercent", "%")
            }
            check_on::JITTER => Self::measured(check, "/pingResponse/jitterInMs", "ms"),
            check_on::PORT_DNS_LOOKUP_TIME => {
                Self::measured(check, "/portTimings/dnsLookupInMs", "ms")
            }
            check_on::PORT_TCP_CONNECT_TIME => {
                Self::measured(check, "/portTimings/tcpConnectInMs", "ms")
            }
            check_on::RESPONSE_BODY if has_body => {
                let body = body_text(described.monitor_type, check).unwrap_or_default();
                Self::of_body(described, &body, filter)
            }
            check_on::RESPONSE_HEADER if has_body => Self::of_header_names(headers, filter),
            check_on::RESPONSE_HEADER_VALUE if has_body => {
                Self::of_header_value(described, headers, filter)
            }
            _ => Self::default(),
        }
    }

    fn of_device(check: &Value, filter: &Map<String, Value>) -> Self {
        let ping = |field: &str| check.pointer(&format!("/pingResponse/{field}"));
        let loss = ping("packetLossPercent").and_then(Value::as_f64);
        let is_reachable = ping("isReachable")
            .and_then(Value::as_bool)
            .or_else(|| loss.map(|loss| loss < 100.0));
        match text_of(filter, "checkOn") {
            extra_check_on::SNMP_IS_ONLINE => Self::yes_or_no(check, "/isOnline"),
            extra_check_on::SNMP_WALK_SUCCEEDING => {
                Self::yes_or_no(check, "/snmpResponse/isOnline")
            }
            extra_check_on::SNMP_RESPONSE_TIME => {
                Self::measured(check, "/snmpResponse/responseTimeInMs", "ms")
            }
            extra_check_on::ICMP_IS_REACHABLE => Self {
                actual: is_reachable.map(|is_reachable| is_reachable.to_string()),
                ..Self::default()
            },
            extra_check_on::ICMP_RESPONSE_TIME if is_reachable == Some(true) => {
                Self::measured(check, "/pingResponse/avgRoundTripTimeInMs", "ms")
            }
            extra_check_on::ICMP_PACKET_LOSS => {
                Self::measured(check, "/pingResponse/packetLossPercent", "%")
            }
            _ => Self::default(),
        }
    }

    fn of_incoming_request(described: DescribedCheck<'_>, filter: &Map<String, Value>) -> Self {
        let headers = described.check.get("requestHeaders");
        match text_of(filter, "checkOn") {
            check_on::REQUEST_BODY => {
                Self::of_body(described, &request_body_text(described.check), filter)
            }
            check_on::REQUEST_HEADER => Self::of_header_names(headers, filter),
            check_on::REQUEST_HEADER_VALUE => Self::of_header_value(described, headers, filter),
            _ => Self::default(),
        }
    }

    /// A run of a script: how long it took, what it threw or what it returned.
    fn of_script(run: &Value, filter: &Map<String, Value>) -> Self {
        match text_of(filter, "checkOn") {
            extra_check_on::EXECUTION_TIME => Self::measured(run, "/executionTimeInMS", "ms"),
            extra_check_on::ERROR => {
                let error = run.get("scriptError").and_then(Value::as_str);
                let error = error.filter(|error| !error.is_empty());
                Self {
                    actual: error.map(|error| cut(&redact_text(error), VALUE_CHARS)),
                    ..Self::default()
                }
            }
            extra_check_on::RESULT_VALUE => {
                let path = filter
                    .get("customCodeMonitorOptions")
                    .and_then(|options| options.get("resultValuePath")?.as_str())
                    .map(str::trim)
                    .filter(|path| !path.is_empty());
                let result = run.get("result");
                let found = match path {
                    Some(path) => result.and_then(|it| resolve_result_value_path(it, path)),
                    None => result,
                };
                let text = found.map(|found| match found {
                    Value::String(text) => redact_text(text),
                    found => redact_json(found).to_string(),
                });
                Self {
                    actual: text.map(|text| cut(&text, VALUE_CHARS)),
                    field: path.map(str::to_string),
                    ..Self::default()
                }
            }
            _ => Self::default(),
        }
    }

    /// An expression that is true, with what its names held.
    fn of_expression(described: DescribedCheck<'_>, filter: &Map<String, Value>) -> Self {
        let mut evidence = Self {
            actual: Some(true.to_string()),
            ..Self::default()
        };
        let expression = text_of(filter, "value");
        if expression.is_empty() {
            return evidence;
        }
        if !described.keeps_response_content {
            evidence.excerpt_omission = Some(Omission::ResponseExcerptsOff);
            return evidence;
        }
        let (values, has_more) = values_of_expression(
            (described.monitor_type, described.check),
            expression,
            VALUE_CHARS,
        );
        evidence.field_values = values;
        evidence.are_field_values_truncated = has_more;
        evidence
    }

    /// A body: the part around the filter's text, with the field that it is in, or how the body
    /// begins when it does not have the text.
    fn of_body(described: DescribedCheck<'_>, body: &str, filter: &Map<String, Value>) -> Self {
        if !described.keeps_response_content {
            return Self::without_excerpt(Omission::ResponseExcerptsOff);
        }
        // A body may be a text as JSON writes it, with quotation marks and escapes.
        let is_quoted = body.trim_start().starts_with('"');
        let inside = is_quoted.then(|| serde_json::from_str::<String>(body).ok());
        let inside = inside.flatten();
        let text = inside.as_deref().unwrap_or(body);
        let wanted = filter.get("value").map(js_string).unwrap_or_default();
        let found = excerpt_around(text, &wanted)
            .or_else(|| inside.as_ref().and_then(|_| excerpt_around(body, &wanted)))
            .or_else(|| {
                let written = text_as_json(described.monitor_type, body, &wanted)?;
                excerpt_around(&written, &wanted)
            });
        if let Some(found) = found {
            let is_masked = found.excerpt.is_none();
            return Self {
                field: found.path.filter(|path| !path.is_empty()),
                excerpt: found.excerpt,
                excerpt_omission: is_masked.then_some(Omission::MatchedTextMasked),
                ..Self::default()
            };
        }
        match excerpt_of_start(text) {
            Some(start) => Self {
                excerpt: Some(start),
                ..Self::default()
            },
            None => Self::without_excerpt(Omission::EmptyBody),
        }
    }

    /// The headers that came, and the one that a filter found.
    fn of_header_names(headers: Option<&Value>, filter: &Map<String, Value>) -> Self {
        let headers = headers.and_then(Value::as_object).into_iter().flatten();
        let names: Vec<String> = headers.map(|(name, _)| name.to_lowercase()).collect();
        let listed = names.iter().take(LISTED_HEADERS);
        let listed: Vec<String> = listed.map(|name| cut(name, HEADER_NAME_CHARS)).collect();
        let mut listed = listed.join(", ");
        if names.len() > LISTED_HEADERS {
            listed.push_str(", …");
        }
        let wanted = text_of(filter, "value").to_lowercase();
        let is_found =
            text_of(filter, "filterType") == filter_type::CONTAINS && names.contains(&wanted);
        Self {
            actual: (!names.is_empty()).then(|| cut(&listed, VALUE_CHARS)),
            field: is_found.then(|| cut(&wanted, HEADER_NAME_CHARS)),
            ..Self::default()
        }
    }

    /// The header that has the value a filter looks for. It is masked where the header is one that
    /// has a credential.
    fn of_header_value(
        described: DescribedCheck<'_>,
        headers: Option<&Value>,
        filter: &Map<String, Value>,
    ) -> Self {
        let wanted = filter.get("value").map(js_string).unwrap_or_default();
        let wanted = wanted.to_lowercase();
        if text_of(filter, "filterType") != filter_type::CONTAINS || wanted.is_empty() {
            return Self::default();
        }
        let mut headers = headers.and_then(Value::as_object).into_iter().flatten();
        let Some((name, value)) =
            headers.find(|(_, value)| js_string(value).to_lowercase() == wanted)
        else {
            return Self::default();
        };
        let field = Some(cut(&name.to_lowercase(), HEADER_NAME_CHARS));
        if !described.keeps_response_content {
            return Self {
                field,
                ..Self::without_excerpt(Omission::ResponseExcerptsOff)
            };
        }
        let actual = if is_sensitive_header_name(name) {
            EVIDENCE_REDACTED.to_string()
        } else {
            cut(&redact_text(&js_string(value)), VALUE_CHARS)
        };
        Self {
            actual: Some(actual),
            field,
            ..Self::default()
        }
    }

    /// A measured number: in whole ones from 100 on, else with at most two digits after the point.
    fn measured(from: &Value, pointer: &str, unit: &'static str) -> Self {
        let Some(value) = number_at(from, pointer) else {
            return Self::default();
        };
        let digits = if value.abs() >= 100.0 { 1.0 } else { 100.0 };
        let value = (value * digits + 0.5).floor() / digits;
        let between = if unit == "%" { "" } else { " " };
        Self {
            actual: Some(format!("{}{between}{unit}", js::number_to_string(value))),
            actual_number: Some(js::json_number(value)),
            actual_unit: Some(unit),
            ..Self::default()
        }
    }

    fn yes_or_no(from: &Value, pointer: &str) -> Self {
        let value = from.pointer(pointer).and_then(Value::as_bool);
        Self {
            actual: value.map(|value| value.to_string()),
            ..Self::default()
        }
    }

    fn without_excerpt(why: Omission) -> Self {
        Self {
            excerpt_omission: Some(why),
            ..Self::default()
        }
    }

    /// Leaves out the parts that need the most room and explain the least.
    pub(super) fn without_field_values(&mut self) {
        self.field_values = Vec::new();
        self.are_field_values_truncated = false;
    }

    pub(super) fn cut_actual(&mut self, max: usize) {
        self.actual = self.actual.as_deref().map(|actual| cut(actual, max));
    }
}
