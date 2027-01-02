//! What a request was answered with, and what an incoming one brought.

use super::*;
use crate::criteria::words::expected::window_of;
use crate::criteria::words::numbers::{hundredths, snippet};
use crate::criteria::{date_at, js_string, minutes_between, start_of_js_text, truthy};
use crate::evidence_redaction::{redact_headers, redact_text, EVIDENCE_REDACTED};
use ou_config::js::utf16_prefix;

/// How much of a body its start is taken from: what is masked in it may run past the end of what a
/// sentence shows.
const SAMPLED_BODY_CHARS: usize = 2_000;

pub(super) fn is_online(judged: Judged<'_>) -> Option<EvaluationText> {
    let is_online = judged.response.get("isOnline")?.as_bool()?;
    let checked_at = date_at(judged.response.get("monitoredAt")).unwrap_or(judged.now);
    let sentence = if is_online {
        EvaluationSentence::new("Monitor reported online status at {{time}}.")
    } else {
        EvaluationSentence::new("Monitor reported offline status at {{time}}.")
    };
    Some(
        sentence
            .with("time", SentenceValue::time(checked_at))
            .into(),
    )
}

pub(super) fn is_timeout(judged: Judged<'_>) -> EvaluationText {
    let is_timeout = judged.response.get("isTimeout").and_then(Value::as_bool);
    EvaluationSentence::new(match is_timeout {
        Some(true) => "Request timed out.",
        Some(false) => "Request completed before timeout.",
        None => "Timeout information was unavailable.",
    })
    .into()
}

pub(super) fn response_time(judged: Judged<'_>) -> EvaluationText {
    let Some(time) = judged.number("/responseTimeInMs") else {
        return EvaluationSentence::new("Response time metric was not recorded").into();
    };
    let observation = EvaluationSentence::new("Response Time (in ms) was {{value}} ms")
        .with("value", hundredths(time));
    match window_of(judged.monitor_type, judged.filter) {
        Some(window) => EvaluationSentence::new("{{observation}} {{window}}")
            .with("observation", observation)
            .with("window", window)
            .into(),
        None => observation.into(),
    }
}

pub(super) fn status_code(judged: Judged<'_>) -> EvaluationText {
    match judged.number("/responseCode").filter(|code| *code != 0.0) {
        Some(code) => EvaluationSentence::new("Response Status Code was {{code}}.")
            .with("code", ou_config::js::number_to_string(code))
            .into(),
        None => EvaluationSentence::new("Response status code was not recorded").into(),
    }
}

/// The headers or the body of a "Response" or a "Request". `None` for a monitor whose records may
/// not quote them.
pub(super) fn content(judged: Judged<'_>, of: &str) -> Option<EvaluationText> {
    let fields = if of == "Request" {
        ("/requestHeaders", "requestBody")
    } else {
        ("/responseHeaders", "responseBody")
    };
    let headers = judged.at(fields.0).and_then(Value::as_object);
    let (what, words) = match judged.check_on() {
        check_on::RESPONSE_HEADER | check_on::REQUEST_HEADER => {
            let names = headers.into_iter().flatten().map(|(name, _)| name);
            let names: Vec<String> = names.map(|name| name.to_lowercase()).collect();
            if names.is_empty() {
                return Some(format!("{of} headers were empty.").into());
            }
            return Some(format!("{of} headers present: {}.", listed(&names)).into());
        }
        check_on::RESPONSE_HEADER_VALUE | check_on::REQUEST_HEADER_VALUE => {
            let values = headers.map(redact_headers).into_iter().flatten();
            let values: Vec<String> = values
                .map(|(_, value)| match js_string(&value) {
                    masked if masked == EVIDENCE_REDACTED => masked,
                    value => value.to_lowercase(),
                })
                .collect();
            ("header values", listed(&values))
        }
        _ => {
            let body = judged.response.get(fields.1);
            let body = body.filter(|body| truthy(Some(body)));
            let start = body.map(|body| start_of_js_text(body, SAMPLED_BODY_CHARS));
            let start = start.unwrap_or_default();
            let start = redact_text(utf16_prefix(&start, SAMPLED_BODY_CHARS));
            ("body", snippet(&start))
        }
    };
    if words.is_empty() {
        let were = if what == "body" { "was" } else { "were" };
        return Some(format!("{of} {what} {were} empty.").into());
    }
    let sample = if what == "body" { " sample" } else { "" };
    let quotes_content = judged.quotes_content;
    quotes_content.then(|| format!("{of} {what}{sample}: {words}.").into())
}

/// How long ago the last request of a monitor that waits for them came.
pub(super) fn last_heartbeat(judged: Judged<'_>) -> Option<EvaluationText> {
    let received_at = date_at(judged.response.get("incomingRequestReceivedAt"))?;
    let checked_at = date_at(judged.response.get("checkedAt")).unwrap_or(judged.now);
    let minutes = hundredths(minutes_between(received_at, checked_at) as f64);
    let checked_at = SentenceValue::time(checked_at).english();
    Some(
        format!("Last incoming request was {minutes} minutes ago (checked at {checked_at}).")
            .into(),
    )
}
