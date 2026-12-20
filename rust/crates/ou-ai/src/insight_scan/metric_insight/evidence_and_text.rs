//! Metric insight fingerprints, evidence serialization, markdown details, and fix prompts.

use super::super::exception_text::{format_count, join_lines, line, plain};
use super::super::{SEVERITY_HIGH, SEVERITY_LOW, SEVERITY_MEDIUM};
use super::*;
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use serde_json::{json, Map, Value};

/// `getMetricInsightFingerprint`: its kind, its service, and its metric - or the pattern names
/// with ids share; a service's missing metrics, and its missing request metrics, are one each.
pub fn metric_insight_fingerprint(
    kind: MetricInsightKind,
    service_id: &str,
    shape: Option<MetricCardinalityShape>,
    metric_name: Option<&str>,
    name_pattern: Option<&str>,
) -> String {
    let service_id = read_id(service_id);
    let metric = metric_name.unwrap_or_default().trim().to_lowercase();
    match kind {
        MetricInsightKind::HighCardinality => {
            if shape == Some(MetricCardinalityShape::Name) {
                [
                    METRIC_HIGH_CARDINALITY_FINGERPRINT_PREFIX,
                    &service_id,
                    "name",
                    name_pattern.unwrap_or_default(),
                ]
                .join(":")
            } else {
                [
                    METRIC_HIGH_CARDINALITY_FINGERPRINT_PREFIX,
                    &service_id,
                    "attribute",
                    &metric,
                ]
                .join(":")
            }
        }
        MetricInsightKind::HistogramBuckets => [
            METRIC_HISTOGRAM_BUCKETS_FINGERPRINT_PREFIX,
            &service_id,
            &metric,
        ]
        .join(":"),
        MetricInsightKind::MissingRequestMetrics => {
            format!("{METRIC_MISSING_REQUEST_METRICS_FINGERPRINT_PREFIX}:{service_id}")
        }
        MetricInsightKind::MissingMetrics => {
            format!("{METRIC_MISSING_METRICS_FINGERPRINT_PREFIX}:{service_id}")
        }
    }
}

pub(super) fn count(value: f64) -> String {
    format_count(value)
}

/// JavaScript's `Math.round`: halves up.
pub(super) fn js_round(value: f64) -> f64 {
    (value + 0.5).floor()
}

/// `formatMetricPercent`: "98%", "5.4%".
pub fn format_metric_percent(percent: f64) -> String {
    if !percent.is_finite() {
        return "0%".to_string();
    }
    let rounded = if percent.abs() >= 10.0 {
        js_round(percent)
    } else {
        js_round(percent * 10.0) / 10.0
    };
    format!(
        "{}%",
        ou_telemetry::inventory::js::js_number_to_string(rounded)
    )
}

/// `formatMetricNumber`: "10,000", "2.5", "0.005" - three significant digits below one, two
/// decimals at most above it.
pub fn format_metric_number(value: f64) -> String {
    if !value.is_finite() {
        return "0".to_string();
    }
    let magnitude = value.abs();
    if magnitude >= 1000.0 {
        return count(js_round(value));
    }
    let shown = if magnitude >= 1.0 || magnitude == 0.0 {
        js_round(value * 100.0) / 100.0
    } else {
        // `Number(value.toPrecision(3))`.
        let digits = 2 - magnitude.log10().floor() as i32;
        let factor = 10f64.powi(digits);
        (value * factor).round() / factor
    };
    ou_telemetry::inventory::js::js_number_to_string(shown)
}

/// `describeMetricValueShape`: what an attribute's values look like, in a phrase.
pub fn describe_metric_value_shape(shape: Option<MetricValueShape>) -> &'static str {
    match shape {
        Some(MetricValueShape::Number) => "numbers, such as IDs",
        Some(MetricValueShape::Uuid) => "UUIDs",
        Some(MetricValueShape::HexId) => "hex IDs",
        Some(MetricValueShape::UrlWithIds) => "URLs or paths with IDs in them",
        Some(MetricValueShape::Email) => "email addresses",
        Some(MetricValueShape::Timestamp) => "timestamps",
        Some(MetricValueShape::Text) => "free text",
        Some(MetricValueShape::Mixed) | None => "a mix of kinds",
    }
}

pub(super) fn with_service(subject: &str, service_name: &str) -> String {
    if service_name.is_empty() {
        subject.to_string()
    } else {
        format!("{subject} in {service_name}")
    }
}

/// `describeTelemetrySdkLanguage`: the language a service's telemetry SDK reported, as people
/// name it.
pub fn describe_telemetry_sdk_language(language: &str) -> String {
    let sent = language.trim();
    match sent.to_lowercase().as_str() {
        "java" => "Java",
        "dotnet" => ".NET",
        "nodejs" => "Node.js",
        "python" => "Python",
        "go" => "Go",
        "ruby" => "Ruby",
        "php" => "PHP",
        "rust" => "Rust",
        "erlang" => "Erlang / Elixir",
        "swift" => "Swift",
        "cpp" => "C++",
        "webjs" => "Browser JS",
        _ => return sent.to_string(),
    }
    .to_string()
}

/// One of a service's busiest operations (`topOperations`).
#[derive(Debug, Clone, PartialEq)]
pub struct MetricTopOperation {
    pub name: String,
    pub span_count: f64,
}

/// A finding's evidence, kept under `metric` (`MetricInsightEvidence`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MetricInsightEvidence {
    pub service_id: String,
    pub kind: Option<MetricInsightKind>,
    pub shape: Option<MetricCardinalityShape>,
    pub window_start_time: String,
    pub window_end_time: String,
    pub metric_name: Option<String>,
    pub unit: Option<String>,
    pub data_point_count: Option<f64>,
    pub attribute_key: Option<String>,
    pub attribute_value_count: Option<f64>,
    pub value_shape: Option<MetricValueShape>,
    pub other_attributes: Option<Vec<MetricAttributeEvidence>>,
    pub has_overflow: Option<bool>,
    pub name_pattern: Option<String>,
    pub name_count: Option<f64>,
    pub bucket_problem: Option<MetricBucketProblem>,
    pub bucket_share: Option<f64>,
    pub value_count: Option<f64>,
    pub bound_count: Option<f64>,
    pub smallest_bound: Option<f64>,
    pub largest_bound: Option<f64>,
    pub has_default_bounds: Option<bool>,
    pub min_value: Option<f64>,
    pub max_value: Option<f64>,
    pub span_count: Option<f64>,
    pub failed_span_count: Option<f64>,
    pub top_operations: Option<Vec<MetricTopOperation>>,
    pub sdk_language: Option<String>,
    pub served_protocols: Option<Vec<MetricServedProtocol>>,
    pub sent_metric_names: Option<Vec<String>>,
    pub sent_metric_count: Option<f64>,
}

/// A JavaScript number as JSON writes it.
pub(super) fn number(value: f64) -> Value {
    ou_telemetry::inventory::js::js_number_value(value)
}

impl MetricInsightEvidence {
    /// The evidence of a finding of `kind` in `service_id` over `window`, with nothing else read.
    pub fn new(service_id: &str, kind: MetricInsightKind, window: MetricInsightWindow) -> Self {
        Self {
            service_id: service_id.to_string(),
            kind: Some(kind),
            window_start_time: window.start_iso(),
            window_end_time: window.end_iso(),
            ..Self::default()
        }
    }

    pub(super) fn kind(&self) -> MetricInsightKind {
        self.kind.unwrap_or(MetricInsightKind::MissingMetrics)
    }

    /// `getEvidenceServedProtocols`: the protocols it names, in order.
    pub fn served_protocols(&self) -> Vec<MetricServedProtocol> {
        let named = self.served_protocols.clone().unwrap_or_default();
        METRIC_INSIGHT_SERVED_PROTOCOLS
            .into_iter()
            .filter(|protocol| named.contains(protocol))
            .collect()
    }

    /// As the insight keeps it, under `metric`.
    pub fn to_json(&self) -> Value {
        let mut metric = Map::new();
        metric.insert("serviceId".to_string(), json!(self.service_id));
        metric.insert("kind".to_string(), json!(self.kind().as_str()));
        if let Some(shape) = self.shape {
            metric.insert("shape".to_string(), json!(shape.as_str()));
        }
        metric.insert("windowStartTime".to_string(), json!(self.window_start_time));
        metric.insert("windowEndTime".to_string(), json!(self.window_end_time));
        for (key, value) in [
            ("metricName", &self.metric_name),
            ("unit", &self.unit),
            ("attributeKey", &self.attribute_key),
            ("namePattern", &self.name_pattern),
            ("sdkLanguage", &self.sdk_language),
        ]
        .into_iter()
        .filter_map(|(key, value)| Some((key, value.as_ref()?)))
        {
            metric.insert(key.to_string(), json!(value));
        }
        for (key, value) in [
            ("dataPointCount", self.data_point_count),
            ("attributeValueCount", self.attribute_value_count),
            ("nameCount", self.name_count),
            ("bucketShare", self.bucket_share),
            ("valueCount", self.value_count),
            ("boundCount", self.bound_count),
            ("smallestBound", self.smallest_bound),
            ("largestBound", self.largest_bound),
            ("minValue", self.min_value),
            ("maxValue", self.max_value),
            ("spanCount", self.span_count),
            ("failedSpanCount", self.failed_span_count),
            ("sentMetricCount", self.sent_metric_count),
        ]
        .into_iter()
        .filter_map(|(key, value)| Some((key, value?)))
        {
            metric.insert(key.to_string(), number(value));
        }
        if let Some(shape) = self.value_shape {
            metric.insert("valueShape".to_string(), json!(shape.as_str()));
        }
        if let Some(attributes) = &self.other_attributes {
            metric.insert(
                "otherAttributes".to_string(),
                Value::Array(
                    attributes
                        .iter()
                        .map(MetricAttributeEvidence::to_json)
                        .collect(),
                ),
            );
        }
        for (key, value) in [
            ("hasOverflow", self.has_overflow),
            ("hasDefaultBounds", self.has_default_bounds),
        ]
        .into_iter()
        .filter_map(|(key, value)| Some((key, value?)))
        {
            metric.insert(key.to_string(), json!(value));
        }
        if let Some(problem) = self.bucket_problem {
            metric.insert("bucketProblem".to_string(), json!(problem.as_str()));
        }
        if let Some(operations) = &self.top_operations {
            metric.insert(
                "topOperations".to_string(),
                Value::Array(
                    operations
                        .iter()
                        .map(|operation| {
                            json!({ "name": operation.name, "spanCount": number(operation.span_count) })
                        })
                        .collect(),
                ),
            );
        }
        if let Some(protocols) = &self.served_protocols {
            metric.insert(
                "servedProtocols".to_string(),
                json!(protocols
                    .iter()
                    .map(|protocol| protocol.as_str())
                    .collect::<Vec<_>>()),
            );
        }
        if let Some(names) = &self.sent_metric_names {
            metric.insert("sentMetricNames".to_string(), json!(names));
        }
        Value::Object(metric)
    }

    /// The evidence an insight keeps under `metric`, as its fix reads it back: none when it names
    /// no kind of finding or no service.
    pub fn from_json(value: &Value) -> Option<Self> {
        let metric = value.as_object()?;
        let kind = MetricInsightKind::parse(metric.get("kind")?.as_str()?)?;
        let text = |key: &str| metric.get(key).and_then(Value::as_str).map(str::to_string);
        let figure = |key: &str| metric.get(key).and_then(Value::as_f64);
        let flag = |key: &str| metric.get(key).and_then(Value::as_bool);
        let service_id = text("serviceId").filter(|id| !id.is_empty())?;
        Some(Self {
            service_id,
            kind: Some(kind),
            shape: metric
                .get("shape")
                .and_then(Value::as_str)
                .and_then(MetricCardinalityShape::parse),
            window_start_time: text("windowStartTime").unwrap_or_default(),
            window_end_time: text("windowEndTime").unwrap_or_default(),
            metric_name: text("metricName"),
            unit: text("unit"),
            data_point_count: figure("dataPointCount"),
            attribute_key: text("attributeKey"),
            attribute_value_count: figure("attributeValueCount"),
            value_shape: metric
                .get("valueShape")
                .and_then(Value::as_str)
                .and_then(MetricValueShape::parse),
            other_attributes: metric.get("otherAttributes").and_then(Value::as_array).map(
                |items| {
                    items
                        .iter()
                        .filter_map(MetricAttributeEvidence::from_json)
                        .collect()
                },
            ),
            has_overflow: flag("hasOverflow"),
            name_pattern: text("namePattern"),
            name_count: figure("nameCount"),
            bucket_problem: metric
                .get("bucketProblem")
                .and_then(Value::as_str)
                .and_then(MetricBucketProblem::parse),
            bucket_share: figure("bucketShare"),
            value_count: figure("valueCount"),
            bound_count: figure("boundCount"),
            smallest_bound: figure("smallestBound"),
            largest_bound: figure("largestBound"),
            has_default_bounds: flag("hasDefaultBounds"),
            min_value: figure("minValue"),
            max_value: figure("maxValue"),
            span_count: figure("spanCount"),
            failed_span_count: figure("failedSpanCount"),
            top_operations: metric
                .get("topOperations")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(|item| {
                            Some(MetricTopOperation {
                                name: item.get("name")?.as_str()?.to_string(),
                                span_count: item
                                    .get("spanCount")
                                    .and_then(Value::as_f64)
                                    .unwrap_or(0.0),
                            })
                        })
                        .collect()
                }),
            sdk_language: text("sdkLanguage"),
            served_protocols: metric.get("servedProtocols").and_then(Value::as_array).map(
                |items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .filter_map(MetricServedProtocol::parse)
                        .collect()
                },
            ),
            sent_metric_names: metric.get("sentMetricNames").and_then(Value::as_array).map(
                |items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                },
            ),
            sent_metric_count: figure("sentMetricCount"),
        })
    }
}

pub(super) fn finite(value: Option<f64>) -> Option<f64> {
    value.filter(|value| value.is_finite())
}

pub(super) fn text_or<'a>(value: Option<&'a str>, fallback: &'a str) -> &'a str {
    value.filter(|value| !value.is_empty()).unwrap_or(fallback)
}

/// `getMetricInsightTitle`: what was found, in a sentence.
pub fn metric_insight_title(evidence: &MetricInsightEvidence, service_name: &str) -> String {
    let metric = text_or(evidence.metric_name.as_deref(), "A metric");
    let service = text_or(Some(service_name), "A service");
    let in_service = with_service(metric, service_name);
    match evidence.kind() {
        MetricInsightKind::HighCardinality => {
            if evidence.shape == Some(MetricCardinalityShape::Name) {
                format!(
                    "{service} sends {} metrics named like {}",
                    count(evidence.name_count.unwrap_or(0.0)),
                    text_or(evidence.name_pattern.as_deref(), "this")
                )
            } else {
                format!(
                    "{in_service} records {} different {} values an hour",
                    count(evidence.attribute_value_count.unwrap_or(0.0)),
                    text_or(evidence.attribute_key.as_deref(), "attribute")
                )
            }
        }
        MetricInsightKind::HistogramBuckets => {
            let share = format_metric_percent(evidence.bucket_share.unwrap_or(0.0));
            match evidence.bucket_problem {
                Some(MetricBucketProblem::NoBuckets) => {
                    format!("{in_service} is a histogram with no buckets")
                }
                Some(MetricBucketProblem::AboveLargestBucket) => {
                    format!("{in_service} puts {share} of its values above its largest bucket")
                }
                _ => format!("{in_service} puts {share} of its values in its smallest bucket"),
            }
        }
        MetricInsightKind::MissingRequestMetrics => format!(
            "{service} sends no metrics for the {} it handles",
            describe_served_protocols(&evidence.served_protocols())
        ),
        MetricInsightKind::MissingMetrics => format!("{service} sends traces but no metrics"),
    }
}

/// `getMetricInsightSeverity`.
pub fn metric_insight_severity(evidence: &MetricInsightEvidence) -> &'static str {
    match evidence.kind() {
        MetricInsightKind::HighCardinality => {
            let high = if evidence.shape == Some(MetricCardinalityShape::Name) {
                evidence.name_count.unwrap_or(0.0) >= METRIC_INSIGHT_HIGH_NAME_VARIANTS
            } else {
                // Past the SDK's own limit its numbers are wrong, not only costly.
                evidence.has_overflow == Some(true)
                    || evidence.attribute_value_count.unwrap_or(0.0)
                        >= METRIC_INSIGHT_HIGH_ATTRIBUTE_VALUES
            };
            if high {
                SEVERITY_HIGH
            } else {
                SEVERITY_MEDIUM
            }
        }
        // Every chart and monitor on it reads the same number.
        MetricInsightKind::HistogramBuckets => SEVERITY_MEDIUM,
        // Nothing is wrong yet; what it costs is visibility.
        MetricInsightKind::MissingRequestMetrics | MetricInsightKind::MissingMetrics => {
            SEVERITY_LOW
        }
    }
}

/// `describeBounds`: "15 bounds, from 5 to 10,000".
pub(super) fn describe_bounds(evidence: &MetricInsightEvidence) -> String {
    let bound_count = evidence.bound_count.unwrap_or(0.0);
    if bound_count == 0.0 || bound_count.is_nan() {
        return String::new();
    }
    let bounds = if bound_count == 1.0 {
        "1 bound".to_string()
    } else {
        format!("{} bounds", count(bound_count))
    };
    let smallest = format_metric_number(evidence.smallest_bound.unwrap_or(0.0));
    let largest = format_metric_number(evidence.largest_bound.unwrap_or(0.0));
    if smallest == largest {
        format!("{bounds}, up to {largest}")
    } else {
        format!("{bounds}, from {smallest} to {largest}")
    }
}

pub(super) fn describe_value_range(evidence: &MetricInsightEvidence) -> String {
    match (finite(evidence.min_value), finite(evidence.max_value)) {
        (Some(min), Some(max)) => format!(
            "from {} to {}",
            format_metric_number(min),
            format_metric_number(max)
        ),
        _ => String::new(),
    }
}

pub(super) fn describe_bucket_problem(evidence: &MetricInsightEvidence) -> String {
    let share = format_metric_percent(evidence.bucket_share.unwrap_or(0.0));
    match evidence.bucket_problem {
        Some(MetricBucketProblem::NoBuckets) => {
            "It records every value into one bucket: it has no bucket bounds at all".to_string()
        }
        Some(MetricBucketProblem::AboveLargestBucket) => format!(
            "{share} of its values were above {}, its largest bucket's bound",
            format_metric_number(evidence.largest_bound.unwrap_or(0.0))
        ),
        _ => format!(
            "{share} of its values were at or below {}, its smallest bucket's bound",
            format_metric_number(evidence.smallest_bound.unwrap_or(0.0))
        ),
    }
}

/// `describeBusiestOperations`: " Its busiest operations: GET /orders (2,000), POST /checkout
/// (900)." - nothing when the evidence names none.
pub(super) fn describe_busiest_operations(evidence: &MetricInsightEvidence, lead: &str) -> String {
    match evidence.top_operations.as_deref() {
        Some(operations) if !operations.is_empty() => format!(
            " {lead}: {}.",
            operations
                .iter()
                .map(|operation| format!("{} ({})", operation.name, count(operation.span_count)))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        _ => String::new(),
    }
}

/// `describeMetricProblem`: what the problem is, in sentences - the opening of the request.
pub fn describe_metric_problem(evidence: &MetricInsightEvidence) -> String {
    match evidence.kind() {
        MetricInsightKind::HighCardinality => {
            if evidence.shape == Some(MetricCardinalityShape::Name) {
                return format!(
                    "Over the last hour it sent {} metrics whose names differ only by an ID, all named like {} ({} data points together). Each ID makes a metric of its own.",
                    count(evidence.name_count.unwrap_or(0.0)),
                    text_or(evidence.name_pattern.as_deref(), "this"),
                    count(evidence.data_point_count.unwrap_or(0.0))
                );
            }
            let overflow = if evidence.has_overflow == Some(true) {
                format!(" The SDK already folds its new series into one overflow series ({OTEL_METRIC_OVERFLOW_ATTRIBUTE}), so its numbers are wrong as well as costly.")
            } else {
                String::new()
            };
            format!(
                "Over the last hour its attribute {} took {} different values, which look like {}. Every value makes a series of its own, so the metric costs more to store and its charts and monitors slow down.{overflow}",
                evidence.attribute_key.as_deref().unwrap_or_default(),
                count(evidence.attribute_value_count.unwrap_or(0.0)),
                describe_metric_value_shape(evidence.value_shape)
            )
        }
        MetricInsightKind::HistogramBuckets => {
            let range = describe_value_range(evidence);
            let unreadable = "its percentiles cannot be told apart: every chart and monitor reads the same number whatever the values were.";
            let opening = if evidence.bucket_problem == Some(MetricBucketProblem::NoBuckets) {
                format!("It has no bucket bounds, so every value it recorded over the last hour went into one bucket and {unreadable}")
            } else {
                format!(
                    "Over the last hour {}, so {unreadable}",
                    describe_bucket_problem(evidence)
                )
            };
            let ranged = if range.is_empty() {
                String::new()
            } else {
                format!("The values it recorded ranged {range}.")
            };
            let default_bounds = if evidence.has_default_bounds == Some(true) {
                "Its buckets are the OpenTelemetry SDKs' default ones, made for milliseconds."
            } else {
                ""
            };
            [opening.as_str(), ranged.as_str(), default_bounds]
                .into_iter()
                .filter(|part| !part.trim().is_empty())
                .collect::<Vec<_>>()
                .join(" ")
        }
        MetricInsightKind::MissingRequestMetrics => {
            let protocols = evidence.served_protocols();
            let sent = match finite(evidence.sent_metric_count) {
                Some(sent) => format!(
                    "{} {}",
                    count(sent),
                    if sent == 1.0 { "metric" } else { "metrics" }
                ),
                None => "metrics".to_string(),
            };
            let missing = missing_request_metric_names(&protocols);
            let named = if missing.is_empty() {
                String::new()
            } else {
                format!(" ({})", missing.join(", "))
            };
            format!(
                "It sent {} spans over the last hour, and {sent} of its own, but has never sent a request metric for the {} it handles: none of the ones OpenTelemetry's semantic conventions name{named}, nor span metrics recorded from its traces. So nothing charts or alerts on its request rate, errors or latency over time without reading every span.{}",
                count(evidence.span_count.unwrap_or(0.0)),
                describe_served_protocols(&protocols),
                describe_busiest_operations(evidence, "Its busiest requests")
            )
        }
        MetricInsightKind::MissingMetrics => format!(
            "It sent {} spans over the last hour and has never sent a metric, so nothing charts or alerts on its request rate, errors or latency over time without reading every span.{}",
            count(evidence.span_count.unwrap_or(0.0)),
            describe_busiest_operations(evidence, "Its busiest operations")
        ),
    }
}

/// A list of names as code spans, joined: "`a` (1), `b` (2)".
pub(super) fn code_list<'a>(items: impl Iterator<Item = (&'a str, Option<f64>)>) -> MarkdownText {
    let spans: Vec<MarkdownText> = items
        .map(|(name, figure)| match figure {
            Some(figure) => line(&["`", "` (", ")"], &[name, &count(figure)]),
            None => line(&["`", "`"], &[name]),
        })
        .collect();
    let args: Vec<MarkdownArg<'_>> = spans.iter().map(MarkdownArg::Markdown).collect();
    FeedMarkdown::join(&args, ", ")
}

pub(super) fn lead_with(lead: &str, list: &MarkdownText) -> MarkdownText {
    FeedMarkdown::template(&[lead, ""], &[MarkdownArg::Markdown(list)])
}

/// `buildMetricInsightDetail`: the evidence as a person reads it on the insight - real numbers
/// only, every name escaped (a metric's name or an attribute's key is the service's, not ours).
pub fn build_metric_insight_detail(service_name: &str, evidence: &MetricInsightEvidence) -> String {
    let kind = evidence.kind();
    let is_name = evidence.shape == Some(MetricCardinalityShape::Name);
    let mut lines: Vec<MarkdownText> = vec![match kind {
        MetricInsightKind::HighCardinality if is_name => {
            line(&["**Metric names with IDs in ", "**"], &[service_name])
        }
        MetricInsightKind::HighCardinality => {
            line(&["**High-cardinality metric in ", "**"], &[service_name])
        }
        MetricInsightKind::HistogramBuckets => line(
            &["**Histogram buckets that do not fit in ", "**"],
            &[service_name],
        ),
        MetricInsightKind::MissingRequestMetrics => {
            line(&["**Missing request metrics in ", "**"], &[service_name])
        }
        MetricInsightKind::MissingMetrics => {
            line(&["**Missing metrics in ", "**"], &[service_name])
        }
    }];
    lines.push(plain(""));

    if let Some(metric) = evidence
        .metric_name
        .as_deref()
        .filter(|name| !name.is_empty())
    {
        lines.push(line(&["- Metric: `", "`"], &[metric]));
    }
    if let Some(unit) = evidence.unit.as_deref().filter(|unit| !unit.is_empty()) {
        lines.push(line(&["- Unit: `", "`"], &[unit]));
    }
    let data_points = count(evidence.data_point_count.unwrap_or(0.0));

    if kind == MetricInsightKind::HighCardinality {
        if is_name {
            lines.push(line(
                &["- Names like: `", "`"],
                &[evidence.name_pattern.as_deref().unwrap_or_default()],
            ));
            lines.push(line(
                &["- In the last hour: ", " such names, ", " data points"],
                &[&count(evidence.name_count.unwrap_or(0.0)), &data_points],
            ));
            lines.push(plain(
                "- An ID in a metric's name makes a new metric for each value",
            ));
        } else {
            lines.push(line(
                &["- In the last hour: ", " data points"],
                &[&data_points],
            ));
            lines.push(line(
                &["- Attribute: `", "`, ", " different values"],
                &[
                    evidence.attribute_key.as_deref().unwrap_or_default(),
                    &count(evidence.attribute_value_count.unwrap_or(0.0)),
                ],
            ));
            lines.push(line(
                &["- Its values look like: ", ""],
                &[describe_metric_value_shape(evidence.value_shape)],
            ));
            if let Some(others) = evidence
                .other_attributes
                .as_deref()
                .filter(|others| !others.is_empty())
            {
                let list = code_list(
                    others
                        .iter()
                        .map(|attribute| (attribute.key.as_str(), Some(attribute.value_count))),
                );
                lines.push(lead_with("- Also with many values: ", &list));
            }
            if evidence.has_overflow == Some(true) {
                lines.push(line(
                    &[
                        "- The SDK already folds new series into one overflow series (`",
                        "`): its numbers are wrong",
                    ],
                    &[OTEL_METRIC_OVERFLOW_ATTRIBUTE],
                ));
            }
            lines.push(plain("- Every value makes a series of its own: it costs more to store, and its charts and monitors slow down"));
        }
    }

    if kind == MetricInsightKind::HistogramBuckets {
        lines.push(line(
            &["- In the last hour: ", " data points"],
            &[&data_points],
        ));
        lines.push(line(&["- ", ""], &[&describe_bucket_problem(evidence)]));
        let range = describe_value_range(evidence);
        if !range.is_empty() {
            lines.push(line(&["- Values recorded: ", ""], &[&range]));
        }
        let bounds = describe_bounds(evidence);
        if !bounds.is_empty() {
            lines.push(if evidence.has_default_bounds == Some(true) {
                line(
                    &[
                        "- Buckets: ",
                        " - the OpenTelemetry SDKs' default ones, made for milliseconds",
                    ],
                    &[&bounds],
                )
            } else {
                line(&["- Buckets: ", ""], &[&bounds])
            });
        }
        lines.push(plain(
            "- Its percentiles cannot be told apart: every chart and monitor reads the same number",
        ));
    }

    if matches!(
        kind,
        MetricInsightKind::MissingMetrics | MetricInsightKind::MissingRequestMetrics
    ) {
        let failed = finite(evidence.failed_span_count)
            .map(|failed| format!(", {} failed", count(failed)))
            .unwrap_or_default();
        lines.push(line(
            &["- In the last hour: ", " spans", ""],
            &[&count(evidence.span_count.unwrap_or(0.0)), &failed],
        ));
        let protocols = evidence.served_protocols();
        if kind == MetricInsightKind::MissingMetrics {
            lines.push(plain("- No metric has ever arrived from this service"));
        } else {
            lines.push(line(
                &["- It handles: ", ""],
                &[&describe_served_protocols(&protocols)],
            ));
            let sent_names = evidence.sent_metric_names.as_deref().unwrap_or_default();
            if !sent_names.is_empty() {
                let named = code_list(sent_names.iter().map(|name| (name.as_str(), None)));
                lines.push(match finite(evidence.sent_metric_count) {
                    None => lead_with("- Metrics it sent in the last hour include ", &named),
                    Some(sent) if sent > sent_names.len() as f64 => FeedMarkdown::template(
                        &["- Metrics it sent in the last hour: ", ", such as ", ""],
                        &[
                            MarkdownArg::Text(&count(sent)),
                            MarkdownArg::Markdown(&named),
                        ],
                    ),
                    Some(_) => lead_with("- Metrics it sent in the last hour: ", &named),
                });
            }
            let missing = missing_request_metric_names(&protocols);
            if !missing.is_empty() {
                let list = code_list(missing.iter().map(|name| (*name, None)));
                lines.push(if missing.len() == 1 {
                    lead_with("- Request metric it has never sent: ", &list)
                } else {
                    lead_with("- Request metrics it has never sent: ", &list)
                });
            }
        }
        if let Some(operations) = evidence
            .top_operations
            .as_deref()
            .filter(|operations| !operations.is_empty())
        {
            let list = code_list(
                operations
                    .iter()
                    .map(|operation| (operation.name.as_str(), Some(operation.span_count))),
            );
            lines.push(lead_with(
                if kind == MetricInsightKind::MissingMetrics {
                    "- Busiest operations: "
                } else {
                    "- Busiest requests: "
                },
                &list,
            ));
        }
        if let Some(language) = evidence
            .sdk_language
            .as_deref()
            .filter(|language| !language.is_empty())
        {
            lines.push(line(
                &["- Telemetry SDK: ", ""],
                &[&describe_telemetry_sdk_language(language)],
            ));
        }
        lines.push(plain(if kind == MetricInsightKind::MissingMetrics {
            "- Without metrics, nothing charts or alerts on its request rate, errors or latency over time"
        } else {
            "- Without request metrics, nothing charts or alerts on its request rate, errors or latency over time"
        }));
    }

    join_lines(&lines)
}

/// `getMetricFixRequestTitle`: what to do, and where - the task's title in Code.
pub fn metric_fix_request_title(evidence: &MetricInsightEvidence, service_name: &str) -> String {
    let service = text_or(Some(service_name), "this service");
    let metric = with_service(
        text_or(evidence.metric_name.as_deref(), "this metric"),
        service_name,
    );
    match evidence.kind() {
        MetricInsightKind::HighCardinality => {
            if evidence.shape == Some(MetricCardinalityShape::Name) {
                format!(
                    "Take the IDs out of {service}'s metric names like {}",
                    text_or(evidence.name_pattern.as_deref(), "these")
                )
            } else {
                format!(
                    "Stop recording {} on {metric}",
                    text_or(evidence.attribute_key.as_deref(), "this attribute")
                )
            }
        }
        MetricInsightKind::HistogramBuckets => format!("Fix the buckets of {metric}"),
        MetricInsightKind::MissingRequestMetrics => format!("Add request metrics to {service}"),
        MetricInsightKind::MissingMetrics => format!("Add metrics to {service}"),
    }
}

/// `describeRequestMetricsToRecord`: "http.server.request.duration for its HTTP requests (with
/// http.request.method, http.route and http.response.status_code)" - an HTTP server's when the
/// evidence names none.
pub(super) fn describe_request_metrics_to_record(protocols: &[MetricServedProtocol]) -> String {
    let named: Vec<MetricServedProtocol> = if protocols.is_empty() {
        vec![MetricServedProtocol::Http]
    } else {
        protocols.to_vec()
    };
    let parts: Vec<String> = METRIC_INSIGHT_SERVED_PROTOCOLS
        .into_iter()
        .filter(|protocol| named.contains(protocol))
        .map(|protocol| {
            let attributes: Vec<String> = protocol
                .request_metric_attributes()
                .iter()
                .map(|attribute| (*attribute).to_string())
                .collect();
            format!(
                "{} for its {} (with {})",
                protocol.request_metric(),
                protocol.phrase(),
                list_in_words(&attributes)
            )
        })
        .collect();
    list_in_words(&parts)
}

/// `getAttributeReplacement`: what a high-cardinality attribute's values could be replaced with.
pub(super) fn attribute_replacement(shape: Option<MetricValueShape>) -> &'static str {
    match shape {
        Some(MetricValueShape::UrlWithIds) => {
            "record the route template (http.route) instead of the URL"
        }
        Some(MetricValueShape::Timestamp) => "drop it, since every data point already has its time",
        Some(
            MetricValueShape::Number
            | MetricValueShape::Uuid
            | MetricValueShape::HexId
            | MetricValueShape::Email,
        ) => "drop it, or record a value with a few possible values in its place (a tier, a type or a region rather than an ID)",
        _ => "drop it, or bucket it into a few possible values",
    }
}

/// `getMetricFixAsk`: what the AI is asked to do, by kind - and what it must not.
pub(super) fn metric_fix_ask(evidence: &MetricInsightEvidence) -> String {
    match evidence.kind() {
        MetricInsightKind::HighCardinality => {
            if evidence.shape == Some(MetricCardinalityShape::Name) {
                return "Find where the code builds these metric names and use one fixed name in their place. If the part of the name that changes says something worth grouping by, record it as an attribute with a few possible values (a job's type, not its ID) - never the ID itself. Update the dashboards, alerts and tests in this repository that read the old names.".to_string();
            }
            format!(
                "Find where the code records this metric and stop putting {} on it: {}. If the value helps when debugging, put it on the span or the log line instead, where one value per request costs nothing. Keep the metric's name and its other attributes as they are, and update the tests that check its attributes.",
                text_or(evidence.attribute_key.as_deref(), "this attribute"),
                attribute_replacement(evidence.value_shape)
            )
        }
        MetricInsightKind::HistogramBuckets => {
            if evidence.bucket_problem == Some(MetricBucketProblem::NoBuckets) {
                "Find where the code creates this histogram, or the view that sets its aggregation, and give it explicit bucket boundaries that spread the values it records over its buckets. Keep the metric's name, unit and attributes as they are.".to_string()
            } else {
                format!(
                    "Find where the code creates this histogram, or the view that sets its aggregation, and give it bucket boundaries that fit the values it records - for a duration in seconds, the OpenTelemetry semantic conventions' boundaries ({}). If the values are recorded in another unit than the buckets were made for, fix that instead, so the metric's unit, its values and its buckets agree. Keep the metric's name and attributes as they are.",
                    OTEL_SECONDS_HISTOGRAM_BOUNDS.join(", ")
                )
            }
        }
        MetricInsightKind::MissingRequestMetrics => format!(
            "This service already exports metrics to OneUptime, but none for its requests. Record the request metrics OpenTelemetry's semantic conventions name for what it handles, each a histogram in seconds, recorded for every request: {}. Prefer the OpenTelemetry instrumentation package for the framework that handles them, which records these, or turn on the metrics of the instrumentation it already uses. Export them the way its other metrics are exported now. Give attributes only values with a few possible values (a route template, a method, a status code), never IDs or full URLs. Do not change what the code does.",
            describe_request_metrics_to_record(&evidence.served_protocols())
        ),
        MetricInsightKind::MissingMetrics => "Set up the OpenTelemetry metrics SDK in this service and export its metrics to OneUptime the way its traces are exported now (the same endpoint, headers and service.name). Record the request count, the error count and the request duration (a histogram, in seconds) of its busiest operations, following the OpenTelemetry semantic conventions - prefer the instrumentation packages for the frameworks it uses. Give attributes only values with a few possible values (a route template, a method, a status code), never IDs or full URLs. Do not change what the code does.".to_string(),
    }
}

/// `getMetricFixLeave`: the leave OneUptime gives the AI on a task nobody waits on.
pub(super) fn metric_fix_leave(evidence: &MetricInsightEvidence) -> &'static str {
    match evidence.kind() {
        MetricInsightKind::MissingMetrics => "If this service's metrics are recorded somewhere other than this repository, or reach OneUptime another way, say where and change nothing.",
        MetricInsightKind::MissingRequestMetrics => "If this service's request metrics are recorded somewhere other than this repository - a collector's span metrics, an agent, a proxy in front of it - or reach OneUptime under another service, say where and change nothing.",
        _ => "If this metric is recorded by a library, an agent or a collector configured outside this repository, say where and change nothing.",
    }
}

/// `buildMetricFixRequestMessage`: the title, what was found, and what to do - said as
/// OneUptime's own, with leave to change nothing, when OneUptime starts the task itself.
pub fn build_metric_fix_request_message(
    evidence: &MetricInsightEvidence,
    service_name: &str,
    is_started_by_oneuptime: bool,
) -> String {
    let problem = describe_metric_problem(evidence);
    let ask = metric_fix_ask(evidence);
    [
        metric_fix_request_title(evidence, service_name),
        String::new(),
        if is_started_by_oneuptime {
            format!("OneUptime found this in the service's metrics on its own. {problem}")
        } else {
            problem
        },
        String::new(),
        if is_started_by_oneuptime {
            format!("{ask} {}", metric_fix_leave(evidence))
        } else {
            ask
        },
    ]
    .join("\n")
}

/// `buildMetricFixEvidenceNote`: the deterministic evidence, in plain text (the metric's data
/// points may be gone by the time the task runs).
pub fn build_metric_fix_evidence_note(evidence: &MetricInsightEvidence) -> String {
    let mut lines: Vec<String> = Vec::new();
    if let Some(metric) = evidence
        .metric_name
        .as_deref()
        .filter(|name| !name.is_empty())
    {
        lines.push(format!("Metric: {metric}"));
    }
    if let Some(unit) = evidence.unit.as_deref().filter(|unit| !unit.is_empty()) {
        lines.push(format!("Unit: {unit}"));
    }
    lines.push(format!(
        "Window: {} to {}",
        evidence.window_start_time, evidence.window_end_time
    ));
    if let Some(points) = finite(evidence.data_point_count) {
        lines.push(format!("Data points in the window: {}", count(points)));
    }
    if let Some(key) = evidence
        .attribute_key
        .as_deref()
        .filter(|key| !key.is_empty())
    {
        lines.push(format!(
            "Attribute: {key}, {} different values, which look like {}",
            count(evidence.attribute_value_count.unwrap_or(0.0)),
            describe_metric_value_shape(evidence.value_shape)
        ));
    }
    for attribute in evidence.other_attributes.as_deref().unwrap_or_default() {
        lines.push(format!(
            "Also many values: {} ({})",
            attribute.key,
            count(attribute.value_count)
        ));
    }
    if evidence.has_overflow == Some(true) {
        lines.push(format!(
            "The SDK folds new series into its overflow series ({OTEL_METRIC_OVERFLOW_ATTRIBUTE})."
        ));
    }
    if let Some(pattern) = evidence
        .name_pattern
        .as_deref()
        .filter(|pattern| !pattern.is_empty())
    {
        lines.push(format!(
            "Names like: {pattern} ({} names; {{id}} stands for the part that changes)",
            count(evidence.name_count.unwrap_or(0.0))
        ));
    }
    let kind = evidence.kind();
    if kind == MetricInsightKind::HistogramBuckets {
        lines.push(describe_bucket_problem(evidence));
        let range = describe_value_range(evidence);
        if !range.is_empty() {
            lines.push(format!("Values recorded: {range}"));
        }
        let bounds = describe_bounds(evidence);
        if !bounds.is_empty() {
            lines.push(format!(
                "Buckets: {bounds}{}",
                if evidence.has_default_bounds == Some(true) {
                    " (the OpenTelemetry SDKs' default buckets)"
                } else {
                    ""
                }
            ));
        }
    }
    if matches!(
        kind,
        MetricInsightKind::MissingMetrics | MetricInsightKind::MissingRequestMetrics
    ) {
        let protocols = evidence.served_protocols();
        lines.push(format!(
            "Spans in the window: {}",
            count(evidence.span_count.unwrap_or(0.0))
        ));
        if let Some(failed) = finite(evidence.failed_span_count) {
            lines.push(format!("Failed spans: {}", count(failed)));
        }
        let what = if kind == MetricInsightKind::MissingMetrics {
            "Busy operation"
        } else {
            lines.push(format!(
                "It handles: {}",
                describe_served_protocols(&protocols)
            ));
            let sent_names = evidence.sent_metric_names.as_deref().unwrap_or_default();
            if !sent_names.is_empty() {
                lines.push(match finite(evidence.sent_metric_count) {
                    Some(sent) => format!(
                        "Metrics it sent in the window: {} ({})",
                        count(sent),
                        sent_names.join(", ")
                    ),
                    None => format!(
                        "Metrics it sent in the window include: {}",
                        sent_names.join(", ")
                    ),
                });
            }
            let missing = missing_request_metric_names(&protocols);
            if !missing.is_empty() {
                lines.push(format!(
                    "Request metrics it never sent: {}",
                    missing.join(", ")
                ));
            }
            "Busy request"
        };
        for operation in evidence.top_operations.as_deref().unwrap_or_default() {
            lines.push(format!(
                "{what}: {} ({} spans)",
                operation.name,
                count(operation.span_count)
            ));
        }
        if let Some(language) = evidence
            .sdk_language
            .as_deref()
            .filter(|language| !language.is_empty())
        {
            lines.push(format!("Telemetry SDK language: {language}"));
        }
    }
    lines.join("\n")
}
