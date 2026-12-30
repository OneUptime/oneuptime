//! What the endpoints that take another tool's telemetry share when they write it as
//! OpenTelemetry (Node's `OtlpJson`).

use crate::otlp_bridge::kv_str;
use chrono::NaiveDate;
use ou_config::js;
use ou_monitor::probe_flow_syslog::map_syslog_severity;
use ou_telemetry::otlp_codec::{
    log_severity_number_from_text, AnyValue, InstrumentationScope, KeyValue, OtlpLogRecord,
    OtlpLogsRequest, OtlpMetric, OtlpMetricsRequest, OtlpResource, OtlpSpan, OtlpTracesRequest,
    ResourceLogs, ResourceMetrics, ResourceSpans, ScopeLogs, ScopeMetrics, ScopeSpans,
};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, HashSet};

/// How deep a record's fields are read: an object below is kept as its JSON.
pub(crate) const MAX_FIELD_LEVELS: usize = 8;

/// Text longer than this is no number.
const MAX_NUMBER_TEXT_LENGTH: usize = 64;

/// The severity number of a level's word: as every log ingest reads one, and for the few words
/// only these tools write (Datadog's `ok` and `success`, Sentry's `log`). 0, which is stored as
/// `Unspecified`, for any other word.
pub(crate) fn severity_from_word(word: &str) -> i32 {
    let number = log_severity_number_from_text(word);
    if number > 0 {
        return number;
    }
    match js::trim(word).to_ascii_lowercase().as_str() {
        "log" | "ok" | "success" => 9,
        _ => 0,
    }
}

/// The severity number of a syslog severity, 0 (emergency) to 7 (debug), sent as a number or as
/// its digit.
pub(crate) fn severity_from_syslog_number(value: &Value) -> Option<i32> {
    let code = (0..=7_u8).find(|code| match value {
        Value::Number(number) => number.as_f64() == Some(f64::from(*code)),
        Value::String(text) => js::trim(text) == code.to_string(),
        _ => false,
    })?;
    Some(map_syslog_severity(code).2)
}

/// A value as a name: text without the white space around it, or a number. `None` when it is
/// blank or anything else.
pub(crate) fn name_of(value: &Value) -> Option<String> {
    let name = match value {
        Value::String(text) => js::trim(text).to_string(),
        Value::Number(number) => number_text(number),
        _ => return None,
    };
    (!name.is_empty()).then_some(name)
}

/// A number as JavaScript writes it, a whole one with all its digits.
pub(crate) fn number_text(number: &serde_json::Number) -> String {
    match (number.is_f64(), number.as_f64()) {
        (true, Some(float)) => js::number_to_string(float),
        _ => number.to_string(),
    }
}

/// The time a number, or text that is one, states: seconds since the epoch, with a fraction or
/// not, or the milli-, micro- or nanoseconds some clients send, in nanoseconds. The number's size
/// tells its unit: past 1e11 it is no time in seconds but one in milliseconds, past 1e14
/// microseconds, past 1e17 nanoseconds. The digits are moved, not multiplied, so none are lost.
/// `None` for 0, for less and for anything else.
pub(crate) fn epoch_unix_nano(value: &Value) -> Option<u64> {
    let text = name_of(value).filter(|text| text.len() <= MAX_NUMBER_TEXT_LENGTH)?;
    let (whole, fraction) = match text.split_once('.') {
        Some((whole, fraction)) => (whole, Some(fraction)),
        None => (text.as_str(), None),
    };
    let are_digits =
        |digits: &str| !digits.is_empty() && digits.bytes().all(|digit| digit.is_ascii_digit());
    if !are_digits(whole) || !fraction.is_none_or(are_digits) {
        return None;
    }
    let magnitude: f64 = text.parse().ok()?;
    let places = [(1e17, 9), (1e14, 6), (1e11, 3)]
        .into_iter()
        .find(|(above, _)| magnitude > *above)
        .map_or(0, |(_, places)| places);
    let (seconds, rest) = whole.split_at(whole.len().checked_sub(places)?);
    let digits = seconds.chars().chain(
        rest.chars()
            .chain(fraction.unwrap_or_default().chars())
            .chain("000000000".chars())
            .take(9),
    );
    // Past the year 2262 nanoseconds do not fit what stores them.
    let unix_nano: i64 = digits.collect::<String>().parse().ok()?;
    u64::try_from(unix_nano)
        .ok()
        .filter(|unix_nano| *unix_nano > 0)
}

/// The time a value states: a number, or text that is one ([`epoch_unix_nano`]), or an ISO 8601
/// date and time ([`iso_unix_nano`]).
pub(crate) fn stated_unix_nano(value: &Value) -> Option<u64> {
    epoch_unix_nano(value).or_else(|| {
        let unix_nano = u64::try_from(iso_unix_nano(js::trim(value.as_str()?))?).ok()?;
        (unix_nano > 0).then_some(unix_nano)
    })
}

/// The time that a number of milliseconds since the epoch is, in nanoseconds.
/// Returns `None` for non-positive, non-finite, or timestamps past ClickHouse's `DateTime64(9)`
/// ceiling (`i64::MAX` nanoseconds, the year 2262).
pub(crate) fn milliseconds_unix_nano(value: &Value) -> Option<u64> {
    const MAX_STORABLE_MS: u64 = (i64::MAX as u64) / 1_000_000;
    let ms = if let Some(whole) = value.as_u64() {
        whole
    } else if let Some(whole) = value.as_i64() {
        u64::try_from(whole).ok()?
    } else {
        let float = value.as_f64()?;
        if !float.is_finite() || float < 1.0 || float > MAX_STORABLE_MS as f64 {
            return None;
        }
        float as u64
    };
    if ms == 0 || ms > MAX_STORABLE_MS {
        return None;
    }
    ms.checked_mul(1_000_000)
        .filter(|unix_nano| *unix_nano > 0 && *unix_nano <= i64::MAX as u64)
}

/// An ISO 8601 date and time as nanoseconds since the epoch: `2026-11-14T08:00:00.123456789Z`,
/// with a space for the `T`, its seconds, its fraction and its zone optional (`Z`, `UTC`, `GMT`,
/// `+01:00`, `+0100` or `+01`, after a space or not). Without a zone it is UTC.
fn iso_unix_nano(text: &str) -> Option<i64> {
    let bytes = text.as_bytes();
    let is = |at: usize, one_of: &[u8]| bytes.get(at).is_some_and(|byte| one_of.contains(byte));
    let number = |from: usize, digits: usize| {
        let digits = bytes.get(from..from + digits)?;
        digits.iter().try_fold(0_i64, |number, digit| {
            digit
                .is_ascii_digit()
                .then(|| number * 10 + i64::from(digit - b'0'))
        })
    };
    let part = |from: usize| u32::try_from(number(from, 2)?).ok();
    if !(is(4, b"-") && is(7, b"-") && is(10, b"Tt ") && is(13, b":")) {
        return None;
    }
    let date = NaiveDate::from_ymd_opt(i32::try_from(number(0, 4)?).ok()?, part(5)?, part(8)?)?;
    let (hour, minute) = (part(11)?, part(14)?);

    let (mut at, mut second, mut nanos) = (16, 0, 0);
    if is(at, b":") {
        second = part(at + 1)?;
        at += 3;
        if is(at, b".,") {
            let places = bytes
                .get(at + 1..)?
                .iter()
                .take_while(|byte| byte.is_ascii_digit())
                .count();
            if !(1..=12).contains(&places) {
                return None;
            }
            let kept = places.min(9);
            nanos = number(at + 1, kept)? * 10_i64.pow(u32::try_from(9 - kept).ok()?);
            at += 1 + places;
        }
    }
    if is(at, b" ") {
        at += 1;
    }
    let offset_seconds = match bytes.get(at..)? {
        b"" | b"Z" | b"z" | b"UTC" | b"GMT" => 0,
        [sign @ (b'+' | b'-'), offset @ ..] => {
            let minutes_at = match offset {
                [_, _] => None,
                [_, _, _, _] => Some(at + 3),
                [_, _, b':', _, _] => Some(at + 4),
                _ => return None,
            };
            let hours = number(at + 1, 2)?;
            let minutes = minutes_at.map_or(Some(0), |at| number(at, 2))?;
            if hours > 23 || minutes > 59 {
                return None;
            }
            let seconds = hours * 3_600 + minutes * 60;
            if *sign == b'-' {
                -seconds
            } else {
                seconds
            }
        }
        _ => return None,
    };
    let seconds = date
        .and_hms_opt(hour, minute, second)?
        .and_utc()
        .timestamp()
        - offset_seconds;
    seconds.checked_mul(1_000_000_000)?.checked_add(nanos)
}

/// The number that `text` writes, without the white space around it, when it is one as
/// JavaScript's `[+-]?(\d+(\.\d*)?|\.\d+)([eE][+-]?\d+)?` reads numbers, and finite.
pub(crate) fn numeric_text_value(text: &str) -> Option<f64> {
    let text = text.trim();
    let unsigned = text.strip_prefix(['+', '-']).unwrap_or(text);
    let (mantissa, exponent) = match unsigned.split_once(['e', 'E']) {
        Some((mantissa, exponent)) => (mantissa, Some(exponent)),
        None => (unsigned, None),
    };
    let digits = |part: &str| part.bytes().all(|b| b.is_ascii_digit());
    let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let mantissa_ok =
        digits(whole) && digits(fraction) && !(whole.is_empty() && fraction.is_empty());
    let exponent_ok = exponent.is_none_or(|exponent| {
        let exponent = exponent.strip_prefix(['+', '-']).unwrap_or(exponent);
        !exponent.is_empty() && digits(exponent)
    });
    (mantissa_ok && exponent_ok)
        .then(|| text.parse::<f64>().ok())
        .flatten()
        .filter(|value| value.is_finite())
}

/// A field's value as an attribute's: text, a number or a boolean, and nothing for the rest. A
/// whole number keeps all its digits, however it was written (`1.0` is 1, as in JavaScript).
pub(crate) fn scalar_value(value: &Value) -> Option<AnyValue> {
    match value {
        Value::String(text) => Some(AnyValue::String(text.clone())),
        Value::Bool(flag) => Some(AnyValue::Bool(*flag)),
        Value::Number(number) => match (number.as_i64(), number.as_f64()) {
            (Some(whole), _) => Some(AnyValue::Int(whole)),
            (None, _) if number.is_u64() => Some(AnyValue::String(number.to_string())),
            (None, Some(float)) if js::is_safe_integer(float) => Some(AnyValue::Int(float as i64)),
            (None, float) => float.map(AnyValue::Double),
        },
        Value::Null | Value::Array(_) | Value::Object(_) => None,
    }
}

/// How long the names of `fields` are once each has the whole path to it, as [`push_fields`]
/// writes them.
pub(crate) fn names_bytes(fields: &Map<String, Value>) -> usize {
    fn below(path: usize, fields: &Map<String, Value>) -> usize {
        fields
            .iter()
            .map(|(name, value)| match value {
                Value::Object(fields) => below(path + name.len() + 1, fields),
                _ => path + name.len(),
            })
            .fold(0, usize::saturating_add)
    }
    below(0, fields)
}

/// Adds a record's fields to `attributes`, each named after `prefix` and a dot: an object's
/// fields under its own name, a list as its JSON, nothing for a null. An object nested as deep
/// as `max_depth` is kept as its JSON, and the fields `skip` names are left out.
pub(crate) fn push_fields(
    attributes: &mut Vec<KeyValue>,
    fields: &Map<String, Value>,
    prefix: &str,
    skip: &[&str],
    max_depth: usize,
) {
    for (name, value) in fields {
        if skip.contains(&name.as_str()) {
            continue;
        }
        let key = if prefix.is_empty() {
            name.clone()
        } else {
            format!("{prefix}.{name}")
        };
        match value {
            Value::Object(nested) if max_depth > 1 => {
                push_fields(attributes, nested, &key, &[], max_depth - 1);
            }
            Value::Array(_) | Value::Object(_) => attributes.push(KeyValue {
                key,
                value: AnyValue::String(value.to_string()),
            }),
            _ => attributes.extend(scalar_value(value).map(|value| KeyValue { key, value })),
        }
    }
}

/// A trace's or a span's id as OpenTelemetry writes it: `length` hexadecimal digits in small
/// letters, a shorter one with zeros in front. `None` for one that is longer, no hexadecimal
/// number or 0, which stands for no id.
pub(crate) fn normalize_hex_id(id: &str, length: usize) -> Option<String> {
    let digits: String = id.trim().chars().filter(|digit| *digit != '-').collect();
    if digits.is_empty()
        || digits.len() > length
        || !digits.bytes().all(|digit| digit.is_ascii_hexdigit())
    {
        return None;
    }
    let id = format!("{:0>length$}", digits.to_ascii_lowercase());
    id.bytes().any(|digit| digit != b'0').then_some(id)
}

/// The first text that is not empty, "" when all are.
pub(crate) fn first_text<'a>(texts: impl IntoIterator<Item = &'a str>) -> String {
    let mut texts = texts.into_iter();
    texts
        .find(|text| !text.is_empty())
        .unwrap_or("")
        .to_string()
}

/// The attributes with these names and texts, but for the empty ones.
pub(crate) fn text_attributes<'a, T>(texts: T) -> impl Iterator<Item = KeyValue> + use<'a, T>
where
    T: IntoIterator<Item = (&'a str, &'a str)>,
{
    texts
        .into_iter()
        .filter(|(_, text)| !text.is_empty())
        .map(|(name, text)| kv_str(name, text))
}

/// Leaves out every attribute without a name or with one that another before it has.
pub(crate) fn drop_repeated(attributes: &mut Vec<KeyValue>) {
    let mut names = HashSet::new();
    attributes.retain(|attribute| !attribute.key.is_empty() && names.insert(attribute.key.clone()));
}

/// The resource whose attributes are `names` with an origin's `values`, but for the empty ones.
pub(crate) fn origin_resource<const N: usize>(
    names: &[&str; N],
    values: &[String; N],
) -> OtlpResource {
    let values = values.iter().map(String::as_str);
    OtlpResource {
        attributes: text_attributes(names.iter().copied().zip(values)).collect(),
        dropped_attributes_count: 0,
    }
}

pub(crate) fn named_scope(name: &str) -> Option<InstrumentationScope> {
    Some(InstrumentationScope {
        name: name.to_string(),
        ..InstrumentationScope::default()
    })
}

/// Logs by the origin that sent them (its service, its host and so on, "" for what it does not
/// say), with `names` as the resource attributes an origin's values become.
pub(crate) fn logs_by_origin<const N: usize>(
    names: &[&str; N],
    scope: &str,
    logs: BTreeMap<[String; N], Vec<OtlpLogRecord>>,
) -> OtlpLogsRequest {
    let resource_logs = logs
        .into_iter()
        .map(|(origin, log_records)| ResourceLogs {
            resource: Some(origin_resource(names, &origin)),
            scope_logs: vec![ScopeLogs {
                scope: named_scope(scope),
                log_records,
                schema_url: String::new(),
            }],
            schema_url: String::new(),
        })
        .collect();
    OtlpLogsRequest { resource_logs }
}

/// [`logs_by_origin`] of metrics.
pub(crate) fn metrics_by_origin<const N: usize>(
    names: &[&str; N],
    scope: &str,
    metrics: BTreeMap<[String; N], Vec<OtlpMetric>>,
) -> OtlpMetricsRequest {
    let resource_metrics = metrics
        .into_iter()
        .map(|(origin, metrics)| ResourceMetrics {
            resource: Some(origin_resource(names, &origin)),
            scope_metrics: vec![ScopeMetrics {
                scope: named_scope(scope),
                metrics,
                schema_url: String::new(),
            }],
            schema_url: String::new(),
        })
        .collect();
    OtlpMetricsRequest { resource_metrics }
}

/// [`logs_by_origin`] of spans.
pub(crate) fn spans_by_origin<const N: usize>(
    names: &[&str; N],
    scope: &str,
    spans: BTreeMap<[String; N], Vec<OtlpSpan>>,
) -> OtlpTracesRequest {
    let resource_spans = spans
        .into_iter()
        .map(|(origin, spans)| ResourceSpans {
            resource: Some(origin_resource(names, &origin)),
            scope_spans: vec![ScopeSpans {
                scope: named_scope(scope),
                spans,
                schema_url: String::new(),
            }],
            schema_url: String::new(),
        })
        .collect();
    OtlpTracesRequest { resource_spans }
}
