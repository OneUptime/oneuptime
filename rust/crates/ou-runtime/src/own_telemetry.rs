//! How a OneUptime process sends and serves its own metrics (Node's `Telemetry.ts`,
//! `Telemetry/OtlpExporterHeaders.ts` and `Telemetry/PrometheusMetricsEndpoint.ts`, at
//! 9d77202ce4e): the metrics of [`crate::app_metrics`] over OTLP to
//! `OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT`, with the headers of
//! `OPENTELEMETRY_EXPORTER_OTLP_HEADERS`, and in Prometheus's text format at `/metrics` on the
//! port `OPENTELEMETRY_PROMETHEUS_PORT` names. `DISABLE_TELEMETRY` turns both off.
//!
//! What a process sends is read here; the process sends it ([`OwnTelemetry`]).

use crate::app_metrics;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::time::{Duration, SystemTime};

/// Where OneUptime's own traces, metrics and logs are sent.
pub const OTLP_ENDPOINT_SETTING: &str = "OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT";
/// The headers they are sent with (`OTLP_EXPORTER_HEADERS_SETTING`).
pub const OTLP_HEADERS_SETTING: &str = "OPENTELEMETRY_EXPORTER_OTLP_HEADERS";
/// Its Helm value (`OTLP_EXPORTER_HEADERS_HELM_VALUE`).
pub const OTLP_HEADERS_HELM_VALUE: &str = "openTelemetryExporter.headers";
/// The OpenTelemetry standard's own headers setting, whose form OneUptime also reads.
pub const OTEL_HEADERS_SETTING: &str = "OTEL_EXPORTER_OTLP_HEADERS";
/// The headers setting that is no header: send without one, to a collector that asks for
/// none (`OTLP_EXPORTER_NO_HEADERS`, #12834).
pub const OTLP_NO_HEADERS: &str = "none";
/// The port OneUptime's own metrics are served on, for Prometheus (`PROMETHEUS_PORT_SETTING`).
pub const PROMETHEUS_PORT_SETTING: &str = "OPENTELEMETRY_PROMETHEUS_PORT";
/// Its Helm value (`PROMETHEUS_PORT_HELM_VALUE`).
pub const PROMETHEUS_PORT_HELM_VALUE: &str = "metrics.prometheus.port";
/// How often the metrics are sent, in ms (`OTEL_METRIC_EXPORT_INTERVAL`).
pub const METRIC_EXPORT_INTERVAL_SETTING: &str = "OTEL_METRIC_EXPORT_INTERVAL";
/// The longest one sending may take, in ms (`OTEL_METRIC_EXPORT_TIMEOUT`).
pub const METRIC_EXPORT_TIMEOUT_SETTING: &str = "OTEL_METRIC_EXPORT_TIMEOUT";

/// The line for a Prometheus port set where OneUptime's own telemetry is turned off
/// (`NOT_SERVED_WITH_TELEMETRY_OFF`).
pub const NOT_SERVED_WITH_TELEMETRY_OFF: &str = "OPENTELEMETRY_PROMETHEUS_PORT is set, but \
OneUptime's own telemetry is turned off in this service (DISABLE_TELEMETRY is true), so it serves \
no Prometheus metrics. In Docker Compose, set DISABLE_TELEMETRY_FOR_APP (or \
DISABLE_TELEMETRY_FOR_PROBE for a probe) to false; in the Helm chart, the workload's \
disableTelemetryCollection.";

/// The line for an endpoint set with no header to send (`NOTHING_EXPORTED_WITHOUT_A_HEADER`).
pub const NOTHING_EXPORTED_WITHOUT_A_HEADER: &str = "OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT is set, \
but OPENTELEMETRY_EXPORTER_OTLP_HEADERS (openTelemetryExporter.headers in the Helm chart) holds no \
header, so OneUptime sends none of its own telemetry. Set it to name=value, such as \
x-oneuptime-token=YOUR_INGESTION_KEY, or to none for a collector that asks for no header.";

/// Why a header written in the setting cannot be sent (`UnreadableOtlpHeaderReason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnreadableHeader {
    /// No `=` between a name and a value.
    NoEqualsSign,
    /// Nothing before its first `=`.
    NoName,
    /// A name with a character no header name may hold.
    NameNotAllowed,
    /// Nothing after its first `=`.
    NoValue,
    /// Only `=` after its first `=`: a token written without its name.
    OnlyEqualsSigns,
    /// A value with a character no header value may hold.
    ValueNotAllowed,
}

impl UnreadableHeader {
    const fn words(self) -> &'static str {
        match self {
            Self::NoEqualsSign => "has no '=' between a name and a value",
            Self::NoName => "has nothing before its first '='",
            Self::NameNotAllowed => "has a name, before its first '=', with a character no header name may hold, such as a space or ':'",
            Self::NoValue => "has nothing after its first '='",
            Self::OnlyEqualsSigns => "has only '=' after its first '=', as a value ending in '=' does when it is written without a name",
            Self::ValueNotAllowed => "has a value with a character no header value may hold, such as a line break",
        }
    }
}

/// The headers `OPENTELEMETRY_EXPORTER_OTLP_HEADERS` holds (`OtlpExporterHeaders`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OtlpHeaders {
    /// The headers sent, by name.
    pub headers: BTreeMap<String, String>,
    /// How many headers the setting holds: its parts that are not empty.
    pub written: usize,
    /// Those that cannot be sent, by their place (from 1), in the order written.
    pub unreadable: Vec<(usize, UnreadableHeader)>,
    /// The setting is `none`: send without any header.
    pub without_headers: bool,
}

/// An HTTP token (RFC 9110): what a header's name may be.
fn is_header_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
}

/// A tab, visible ASCII, a space, or Latin-1, as Node's http module takes in a value.
fn is_header_value(value: &str) -> bool {
    value
        .chars()
        .all(|c| c == '\t' || (' '..='~').contains(&c) || ('\u{80}'..='\u{ff}').contains(&c))
}

/// A part's name and value, split at its first `=` and trimmed.
fn split_name_and_value(part: &str) -> Option<(&str, &str)> {
    let (name, value) = part.split_once('=')?;
    Some((name.trim(), value.trim()))
}

fn parts_of(setting: &str, separator: char) -> impl Iterator<Item = &str> {
    setting
        .split(separator)
        .filter(|part| !part.trim().is_empty())
}

/// Whether the setting is written the standard's way: no `;`, and every part between its
/// commas a name, an `=` and a value (`isWrittenTheStandardWay`).
fn is_written_the_standard_way(setting: &str) -> bool {
    !setting.contains(';')
        && parts_of(setting, ',').all(|part| {
            split_name_and_value(part)
                .is_some_and(|(name, value)| is_header_name(name) && !value.is_empty())
        })
}

/// Each run of percent-encoded octets read as UTF-8; anything else as written.
fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let hex = bytes
            .get(at + 1..at + 3)
            .filter(|hex| hex.iter().all(u8::is_ascii_hexdigit))
            .and_then(|hex| std::str::from_utf8(hex).ok())
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        match (bytes.get(at), hex) {
            (Some(b'%'), Some(octet)) => {
                out.push(octet);
                at += 3;
            }
            (Some(byte), _) => {
                out.push(*byte);
                at += 1;
            }
            (None, _) => break,
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn read_header(part: &str, percent_encoded: bool) -> Result<(String, String), UnreadableHeader> {
    let (name, value) = split_name_and_value(part).ok_or(UnreadableHeader::NoEqualsSign)?;
    if name.is_empty() {
        return Err(UnreadableHeader::NoName);
    }
    if !is_header_name(name) {
        return Err(UnreadableHeader::NameNotAllowed);
    }
    if value.is_empty() {
        return Err(UnreadableHeader::NoValue);
    }
    if value.chars().all(|c| c == '=') {
        return Err(UnreadableHeader::OnlyEqualsSigns);
    }
    let value = if percent_encoded {
        percent_decode(value)
    } else {
        value.to_string()
    };
    if !is_header_value(&value) {
        return Err(UnreadableHeader::ValueNotAllowed);
    }
    Ok((name.to_string(), value))
}

/// The headers `setting` holds (`readOtlpExporterHeaders`): `name=value` pairs separated by
/// `;`, each split at its first `=` so a value may hold `=`; or, without a `;`, by `,` with
/// percent-encoded values as `OTEL_EXPORTER_OTLP_HEADERS` writes them, when every part is a
/// header. `none` is no header at all.
pub fn read_otlp_headers(setting: Option<&str>) -> OtlpHeaders {
    let mut read = OtlpHeaders::default();
    let Some(setting) = setting.filter(|setting| !setting.is_empty()) else {
        return read;
    };
    if setting.trim().eq_ignore_ascii_case(OTLP_NO_HEADERS) {
        read.without_headers = true;
        return read;
    }
    let standard = is_written_the_standard_way(setting);
    for part in parts_of(setting, if standard { ',' } else { ';' }) {
        read.written += 1;
        match read_header(part, standard) {
            Ok((name, value)) => {
                // A name written twice keeps its last value.
                read.headers.insert(name, value);
            }
            Err(reason) => read.unreadable.push((read.written, reason)),
        }
    }
    read
}

/// One line naming each header OneUptime leaves out, by its place, and why; never a name or
/// a value (`describeUnreadableOtlpHeaders`).
pub fn describe_unreadable_otlp_headers(read: &OtlpHeaders) -> Option<String> {
    if read.unreadable.is_empty() {
        return None;
    }
    let one = read.unreadable.len() == 1;
    let positions: Vec<String> = read
        .unreadable
        .iter()
        .map(|(position, _)| position.to_string())
        .collect();
    let positions = match positions.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
        _ => positions.join(""),
    };
    let reasons: Vec<String> = read
        .unreadable
        .iter()
        .map(|(position, reason)| format!("Header {position} {}.", reason.words()))
        .collect();
    Some(format!(
        "{OTLP_HEADERS_SETTING} ({OTLP_HEADERS_HELM_VALUE} in the Helm chart): OneUptime cannot \
         read {} {positions} of {}, so it does not send {}. {} Write each header as name=value, \
         and separate headers with ';' (or ',' as in {OTEL_HEADERS_SETTING}).",
        if one { "header" } else { "headers" },
        read.written,
        if one { "it" } else { "them" },
        reasons.join(" "),
    ))
}

/// The headers the standard's own variable holds, as OpenTelemetry's exporters read them
/// (`parseKeyPairsIntoRecord`): `,` between headers, each split at its first `=`, its name and
/// value trimmed and percent-decoded, what follows a `;` left out.
pub fn read_standard_otlp_headers(setting: Option<&str>) -> BTreeMap<String, String> {
    let mut headers = BTreeMap::new();
    for part in setting.unwrap_or_default().split(',') {
        let part = part.split(';').next().unwrap_or_default();
        let Some((name, value)) = split_name_and_value(part) else {
            continue;
        };
        let (name, value) = (percent_decode(name), percent_decode(value));
        let (name, value) = (name.trim(), value.trim());
        if !name.is_empty()
            && !value.is_empty()
            && !name.contains('\u{fffd}')
            && !value.contains('\u{fffd}')
        {
            headers.insert(name.to_string(), value.to_string());
        }
    }
    headers
}

/// `OPENTELEMETRY_PROMETHEUS_PORT` as read (`readPrometheusPort`): empty serves nothing and
/// says nothing; a port from 1 to 65535 serves the metrics on it; anything else serves
/// nothing, and says why.
pub fn read_prometheus_port(setting: Option<&str>) -> Result<Option<u16>, String> {
    let written = setting.unwrap_or_default().trim();
    if written.is_empty() {
        return Ok(None);
    }
    match written.parse::<u16>() {
        Ok(port)
            if port >= 1 && written.len() <= 5 && written.bytes().all(|b| b.is_ascii_digit()) =>
        {
            Ok(Some(port))
        }
        _ => Err(format!(
            "{PROMETHEUS_PORT_SETTING} ({PROMETHEUS_PORT_HELM_VALUE} in the Helm chart) is not a \
             port from 1 to 65535, so OneUptime serves no Prometheus metrics. Set a free port, \
             such as 9464, or leave it empty."
        )),
    }
}

/// The line for a port the metrics cannot be served on (`describeServeFailure`).
pub fn describe_serve_failure(port: u16, error: &std::io::Error) -> String {
    let reason = match error.kind() {
        std::io::ErrorKind::AddrInUse => "another process already listens on it".to_string(),
        std::io::ErrorKind::PermissionDenied => "it is not allowed to listen on it".to_string(),
        _ => "it cannot listen on it".to_string(),
    };
    format!(
        "{PROMETHEUS_PORT_SETTING} ({PROMETHEUS_PORT_HELM_VALUE} in the Helm chart): OneUptime \
         serves no Prometheus metrics on port {port}: {reason}. Set a free port."
    )
}

/// A setting in ms, bounded, as `Telemetry.readBoundedEnvMs` reads one: empty, not a number,
/// or not above 0 is the default.
pub fn read_bounded_ms(
    setting: Option<&str>,
    default_ms: u64,
    min_ms: u64,
    max_ms: u64,
) -> Duration {
    let ms = setting
        .map(str::trim)
        .and_then(|written| written.parse::<f64>().ok())
        .filter(|ms| ms.is_finite() && *ms > 0.0)
        .map_or(default_ms, |ms| (ms.floor() as u64).clamp(min_ms, max_ms));
    Duration::from_millis(ms)
}

/// An OTLP/JSON metrics request holding every metric [`app_metrics`] recorded so far, for
/// the service `resource` describes.
pub fn otlp_metrics_request(resource: &[(&str, &str)], scope: &str, now: SystemTime) -> Value {
    let attributes: Vec<Value> = resource
        .iter()
        .map(|(key, value)| json!({ "key": key, "value": { "stringValue": value } }))
        .collect();
    json!({
        "resourceMetrics": [{
            "resource": { "attributes": attributes },
            "scopeMetrics": [{
                "scope": { "name": scope },
                "metrics": app_metrics::otlp_metrics(now),
            }]
        }]
    })
}

/// What a series last sent held: a sum, or a histogram's count, sum and buckets.
#[derive(Debug, Clone, PartialEq)]
enum LastSent {
    Sum(f64),
    Histogram {
        count: u64,
        sum: f64,
        buckets: Vec<u64>,
    },
}

/// OneUptime's own counters and histograms as what happened since they were last sent, for
/// `OTEL_EXPORTER_OTLP_METRICS_TEMPORALITY_PREFERENCE=delta` (a OneUptime project adds up the
/// points of each step, so it reads a time range exactly only from deltas). A series with
/// nothing new is left out, as OpenTelemetry's delta reader leaves it out; a histogram's
/// minimum and maximum, which running totals cannot say for a step, are left out too. An
/// up-down counter, a sum that is not monotonic, stays a running total, as OpenTelemetry's
/// delta preference keeps it.
#[derive(Debug, Default)]
pub struct DeltaTemporality {
    last: BTreeMap<String, LastSent>,
    last_sent_nanos: Option<String>,
}

fn u64_of(value: &Value) -> u64 {
    value
        .as_str()
        .and_then(|text| text.parse().ok())
        .or_else(|| value.as_u64())
        .unwrap_or(0)
}

impl DeltaTemporality {
    /// `metrics`, as [`app_metrics::otlp_metrics`] writes them, sent at `now_nanos`, as
    /// deltas since the last call.
    pub fn deltas(&mut self, metrics: Vec<Value>, now_nanos: &str) -> Vec<Value> {
        let since = self.last_sent_nanos.replace(now_nanos.to_string());
        metrics
            .into_iter()
            .filter_map(|mut metric| {
                let name = metric["name"].as_str().unwrap_or_default().to_string();
                for kind in ["sum", "histogram"] {
                    let Some(data) = metric.get_mut(kind) else {
                        continue;
                    };
                    if data["isMonotonic"] == json!(false) {
                        continue;
                    }
                    data["aggregationTemporality"] = json!(1);
                    let points = data["dataPoints"].as_array().cloned().unwrap_or_default();
                    let kept: Vec<Value> = points
                        .into_iter()
                        .filter_map(|point| self.delta_of(&name, point, since.as_deref()))
                        .collect();
                    if kept.is_empty() {
                        return None;
                    }
                    data["dataPoints"] = Value::Array(kept);
                }
                Some(metric)
            })
            .collect()
    }

    fn delta_of(&mut self, name: &str, mut point: Value, since: Option<&str>) -> Option<Value> {
        let key = format!("{name}\u{0}{}", point["attributes"]);
        let now = if point.get("bucketCounts").is_some() {
            LastSent::Histogram {
                count: u64_of(&point["count"]),
                sum: point["sum"].as_f64().unwrap_or(0.0),
                buckets: point["bucketCounts"]
                    .as_array()
                    .map(|buckets| buckets.iter().map(u64_of).collect())
                    .unwrap_or_default(),
            }
        } else {
            LastSent::Sum(point["asDouble"].as_f64().unwrap_or(0.0))
        };
        let before = self.last.insert(key, now.clone());
        if let Some(since) = since {
            point["startTimeUnixNano"] = json!(since);
        }
        match (now, before) {
            (LastSent::Sum(total), Some(LastSent::Sum(sent))) => {
                let delta = total - sent;
                (delta > 0.0).then(|| {
                    point["asDouble"] = json!(delta);
                    point
                })
            }
            (
                LastSent::Histogram {
                    count,
                    sum,
                    buckets,
                },
                Some(LastSent::Histogram {
                    count: sent_count,
                    sum: sent_sum,
                    buckets: sent_buckets,
                }),
            ) => {
                let delta_count = count.saturating_sub(sent_count);
                (delta_count > 0).then(|| {
                    if let Some(object) = point.as_object_mut() {
                        object.remove("min");
                        object.remove("max");
                    }
                    point["count"] = json!(delta_count.to_string());
                    point["sum"] = json!(sum - sent_sum);
                    point["bucketCounts"] = json!(buckets
                        .iter()
                        .zip(sent_buckets.iter().chain(std::iter::repeat(&0)))
                        .map(|(now, sent)| now.saturating_sub(*sent).to_string())
                        .collect::<Vec<_>>());
                    point
                })
            }
            // First sent: everything since the process began to record.
            (LastSent::Sum(total), _) => (total > 0.0).then_some(point),
            (LastSent::Histogram { count, .. }, _) => (count > 0).then_some(point),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app_metrics::{Metric, MetricKind};

    fn headers(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(name, value)| ((*name).to_string(), (*value).to_string()))
            .collect()
    }

    #[test]
    fn headers_are_read_as_oneuptime_and_the_standard_write_them() {
        // OneUptime's: ';' between headers, each split at its first '=', values as written.
        let read = read_otlp_headers(Some(
            "x-oneuptime-token=abc==; Authorization=Basic dXNlcjpwYXNz=;",
        ));
        assert_eq!(
            read.headers,
            headers(&[
                ("x-oneuptime-token", "abc=="),
                ("Authorization", "Basic dXNlcjpwYXNz="),
            ])
        );
        assert_eq!((read.written, read.unreadable.len()), (2, 0));
        // The standard's: ',' between headers, values percent-decoded.
        let read = read_otlp_headers(Some("x-a=1,x-b=hello%20world"));
        assert_eq!(
            read.headers,
            headers(&[("x-a", "1"), ("x-b", "hello world")])
        );
        // One header whose value holds a ',' that is not a header stays one header.
        let read = read_otlp_headers(Some("x-list=a,b"));
        assert_eq!(read.headers, headers(&[("x-list", "a,b")]));
        // none: send without a header.
        let read = read_otlp_headers(Some(" None "));
        assert!(read.without_headers && read.headers.is_empty());
        assert_eq!(read_otlp_headers(None), OtlpHeaders::default());
    }

    #[test]
    fn a_header_that_cannot_be_sent_is_named_by_its_place_never_by_what_it_holds() {
        let read = read_otlp_headers(Some("x-ok=1;secret-token;bad name=v;x-empty=;x-pad===;=v"));
        assert_eq!(read.headers, headers(&[("x-ok", "1")]));
        assert_eq!(
            read.unreadable,
            vec![
                (2, UnreadableHeader::NoEqualsSign),
                (3, UnreadableHeader::NameNotAllowed),
                (4, UnreadableHeader::NoValue),
                (5, UnreadableHeader::OnlyEqualsSigns),
                (6, UnreadableHeader::NoName),
            ]
        );
        let said = describe_unreadable_otlp_headers(&read).unwrap_or_default();
        assert!(
            said.contains("cannot read headers 2, 3, 4, 5 and 6 of 6"),
            "{said}"
        );
        assert!(
            !said.contains("secret-token") && !said.contains("bad name"),
            "{said}"
        );
        let one = read_otlp_headers(Some("x-ok=1;token"));
        let said = describe_unreadable_otlp_headers(&one).unwrap_or_default();
        assert!(
            said.contains("cannot read header 2 of 2, so it does not send it."),
            "{said}"
        );
        assert!(describe_unreadable_otlp_headers(&read_otlp_headers(Some("x=1"))).is_none());
    }

    #[test]
    fn the_standard_s_own_variable_is_read_as_opentelemetry_reads_it() {
        assert_eq!(
            read_standard_otlp_headers(Some("api-key=a%2Cb ; metadata, x-b = 2 ,broken")),
            headers(&[("api-key", "a,b"), ("x-b", "2")])
        );
        assert!(read_standard_otlp_headers(None).is_empty());
    }

    #[test]
    fn the_prometheus_port_is_a_port_or_nothing_and_says_why() {
        assert_eq!(read_prometheus_port(None), Ok(None));
        assert_eq!(read_prometheus_port(Some("  ")), Ok(None));
        assert_eq!(read_prometheus_port(Some("9464")), Ok(Some(9464)));
        for wrong in ["0", "65536", "94a", "-1", "9464.0"] {
            let said = read_prometheus_port(Some(wrong)).err().unwrap_or_default();
            assert!(
                said.contains("is not a port from 1 to 65535"),
                "{wrong}: {said}"
            );
        }
        let taken = std::io::Error::from(std::io::ErrorKind::AddrInUse);
        assert!(describe_serve_failure(9464, &taken).contains("another process already listens"));
    }

    #[test]
    fn intervals_are_bounded_as_node_bounds_them() {
        let read = |raw: Option<&str>| read_bounded_ms(raw, 60_000, 1_000, 600_000);
        assert_eq!(read(None), Duration::from_secs(60));
        assert_eq!(read(Some("15000")), Duration::from_secs(15));
        assert_eq!(read(Some("10")), Duration::from_secs(1));
        assert_eq!(read(Some("9999999")), Duration::from_secs(600));
        assert_eq!(read(Some("soon")), Duration::from_secs(60));
        assert_eq!(read(Some("-5")), Duration::from_secs(60));
    }

    static SENT_COUNT: Metric = Metric {
        name: "test.own_telemetry.count",
        kind: MetricKind::Counter,
        unit: "1",
        description: "A test counter.",
        attributes: &["outcome"],
        bounds: &[],
    };
    static SENT_DURATION: Metric = Metric {
        name: "test.own_telemetry.duration",
        kind: MetricKind::Histogram,
        unit: "ms",
        description: "A test histogram.",
        attributes: &[],
        bounds: &[10.0, 100.0],
    };

    fn sent(metrics: &[Value], name: &str) -> Option<Value> {
        metrics
            .iter()
            .find(|metric| metric["name"] == name)
            .cloned()
    }

    #[test]
    fn deltas_say_what_happened_since_the_last_send() {
        let mut delta = DeltaTemporality::default();
        SENT_COUNT.add(3.0, &[("outcome", "ok")]);
        SENT_DURATION.record(5.0, &[]);
        let first = delta.deltas(app_metrics::otlp_metrics(SystemTime::now()), "1000");
        let count = sent(&first, "test.own_telemetry.count").unwrap_or_default();
        assert_eq!(count["sum"]["aggregationTemporality"], 1);
        assert_eq!(count["sum"]["dataPoints"][0]["asDouble"], 3.0);

        SENT_COUNT.add(2.0, &[("outcome", "ok")]);
        SENT_DURATION.record(50.0, &[]);
        let second = delta.deltas(app_metrics::otlp_metrics(SystemTime::now()), "2000");
        let count = sent(&second, "test.own_telemetry.count").unwrap_or_default();
        assert_eq!(count["sum"]["dataPoints"][0]["asDouble"], 2.0);
        assert_eq!(count["sum"]["dataPoints"][0]["startTimeUnixNano"], "1000");
        let duration = sent(&second, "test.own_telemetry.duration").unwrap_or_default();
        let point = &duration["histogram"]["dataPoints"][0];
        assert_eq!(duration["histogram"]["aggregationTemporality"], 1);
        assert_eq!(point["count"], "1");
        assert_eq!(point["sum"], 50.0);
        assert_eq!(point["bucketCounts"], json!(["0", "1", "0"]));
        assert!(point.get("min").is_none() && point.get("max").is_none());

        // Nothing new: nothing sent of them.
        let third = delta.deltas(app_metrics::otlp_metrics(SystemTime::now()), "3000");
        assert!(sent(&third, "test.own_telemetry.count").is_none());
        assert!(sent(&third, "test.own_telemetry.duration").is_none());
    }

    #[test]
    fn an_up_down_counter_stays_a_running_total() {
        static ACTIVE: Metric = Metric {
            name: "test.own_telemetry.active",
            kind: MetricKind::UpDownCounter,
            unit: "1",
            description: "A test up-down counter.",
            attributes: &[],
            bounds: &[],
        };
        let mut delta = DeltaTemporality::default();
        ACTIVE.add(3.0, &[]);
        delta.deltas(app_metrics::otlp_metrics(SystemTime::now()), "1000");
        ACTIVE.add(-1.0, &[]);
        let second = delta.deltas(app_metrics::otlp_metrics(SystemTime::now()), "2000");
        let active = sent(&second, "test.own_telemetry.active").unwrap_or_default();
        assert_eq!(active["sum"]["aggregationTemporality"], 2);
        assert_eq!(active["sum"]["isMonotonic"], false);
        assert_eq!(active["sum"]["dataPoints"][0]["asDouble"], 2.0);
    }

    #[test]
    fn a_request_holds_the_resource_and_every_metric_recorded() {
        SENT_COUNT.add(1.0, &[("outcome", "request")]);
        let request = otlp_metrics_request(
            &[("service.name", "api"), ("service.version", "18.8.0")],
            "oneuptime",
            SystemTime::now(),
        );
        let resource = &request["resourceMetrics"][0];
        assert_eq!(
            resource["resource"]["attributes"][0],
            json!({ "key": "service.name", "value": { "stringValue": "api" } })
        );
        assert_eq!(resource["scopeMetrics"][0]["scope"]["name"], "oneuptime");
        let metrics = resource["scopeMetrics"][0]["metrics"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        assert!(sent(&metrics, "test.own_telemetry.count").is_some());
    }
}
