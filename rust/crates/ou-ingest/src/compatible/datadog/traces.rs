//! Datadog's traces as OpenTelemetry spans, as Node's `DatadogTraces` wrote them.

use super::tags::SCOPE_NAME;
use super::trace_payloads::{
    event_named, id_of, span_id_hex, trace_id_hex, Span, Tags, TracePayload, TracerPayload,
};
use super::*;
use crate::msgpack::MsgpackValue;
use crate::otlp_fields::{
    drop_repeated, first_text, names_bytes, push_fields, text_attributes, MAX_FIELD_LEVELS,
};
use ou_telemetry::otlp_codec::{
    OtlpSpan, OtlpSpanEvent, OtlpSpanLink, OtlpTracesRequest, ResourceSpans, ScopeSpans,
};
use std::collections::HashMap;

/// The tags that OneUptime reads by their OpenTelemetry names, which are written under both, and
/// whether they are whole numbers.
const OTEL_NAMES: [(&str, &str, bool); 16] = [
    ("http.method", "http.request.method", false),
    ("http.status_code", "http.response.status_code", true),
    ("http.url", "url.full", false),
    ("http.useragent", "user_agent.original", false),
    ("http.client_ip", "client.address", false),
    ("http.version", "network.protocol.version", false),
    (
        "http.request.content_length",
        "http.request.body.size",
        true,
    ),
    (
        "http.response.content_length",
        "http.response.body.size",
        true,
    ),
    ("db.type", "db.system.name", false),
    ("db.instance", "db.namespace", false),
    ("db.statement", "db.query.text", false),
    ("db.operation", "db.operation.name", false),
    ("db.sql.table", "db.collection.name", false),
    ("out.host", "server.address", false),
    ("out.port", "server.port", true),
    ("process_id", "process.pid", true),
];

/// Tags that name a span's resource or that something else of the span says.
const RESOURCE_TAGS: [&str; 8] = [
    "env",
    "version",
    "language",
    "runtime-id",
    "span.kind",
    "events",
    "_sampling_priority_v1",
    "_top_level",
];

/// What the status and the exception of a failed span say.
const ERROR_TAGS: [&str; 4] = [
    "error.message",
    "error.msg",
    "error.stack",
    "error.stacktrace",
];

/// The tags the Agent finds for a tracer's container, as OpenTelemetry's resource attributes.
const CONTAINER_TAGS: [(&str, &str); 21] = [
    ("container_id", "container.id"),
    ("container_name", "container.name"),
    ("image_name", "container.image.name"),
    ("image_tag", "container.image.tag"),
    ("runtime", "container.runtime"),
    ("cloud_provider", "cloud.provider"),
    ("region", "cloud.region"),
    ("zone", "cloud.availability_zone"),
    ("task_family", "aws.ecs.task.family"),
    ("task_arn", "aws.ecs.task.arn"),
    ("task_version", "aws.ecs.task.revision"),
    ("kube_cluster_name", "k8s.cluster.name"),
    ("kube_namespace", "k8s.namespace.name"),
    ("pod_name", "k8s.pod.name"),
    ("kube_container_name", "k8s.container.name"),
    ("kube_deployment", "k8s.deployment.name"),
    ("kube_replica_set", "k8s.replicaset.name"),
    ("kube_stateful_set", "k8s.statefulset.name"),
    ("kube_daemon_set", "k8s.daemonset.name"),
    ("kube_job", "k8s.job.name"),
    ("kube_cronjob", "k8s.cronjob.name"),
];

/// What a span's resource is made of beside its tracer, "" for what is not said.
type SpanOrigin = [String; 5];

const ORIGIN_ATTRIBUTES: [&str; 5] = [
    "service.name",
    "service.version",
    "deployment.environment.name",
    "service.instance.id",
    "telemetry.sdk.language",
];

/// The spans of a request. A span without a trace's or its own id is left out.
pub(super) fn traces_to_otlp(
    payload: TracePayload,
    now: DateTime<Utc>,
) -> Result<OtlpTracesRequest, UnpackedTooLarge> {
    let now_ns = datetime_to_unix_nano(now);
    let high_halves = trace_id_high_halves(&payload);
    let mut unpacked = Unpacked::default();
    let mut resource_spans = Vec::new();
    for mut tracer in payload.tracers {
        let mut spans: BTreeMap<SpanOrigin, Vec<OtlpSpan>> = BTreeMap::new();
        for chunk in std::mem::take(&mut tracer.chunks) {
            // A tracer writes what it says of its process on a trace's first span only.
            let first = |name: &str| {
                let texts = chunk.spans.iter().map(|span| tag_text(&span.tags, name));
                first_text(texts)
            };
            let (env, version) = (first("env"), first("version"));
            let (language, runtime_id) = (first("language"), first("runtime-id"));
            let of_chunk = tags_bytes(&chunk.tags);
            for mut span in chunk.spans {
                let tag = |name: &str| tag_text(&span.tags, name);
                let origin = [
                    first_text([tag("_dd.base_service"), &span.service]),
                    first_text([&span.version, &tracer.version, tag("version"), &version]),
                    first_text([&span.env, tag("env"), &tracer.env, &env, &payload.env]),
                    first_text([&tracer.runtime_id, tag("runtime-id"), &runtime_id]),
                    language_name(&first_text([&tracer.language, tag("language"), &language])),
                ];
                let of_origin = texts_bytes(origin.iter().map(String::as_str));
                unpacked.records(1, of_origin.saturating_add(of_chunk))?;
                let high_half = chunk
                    .trace_id_high
                    .or_else(|| high_halves.get(&span.trace_id).copied())
                    .unwrap_or(0);
                for (name, value) in &chunk.tags {
                    let tag = span.tags.entry(name.clone());
                    tag.or_insert_with(|| value.clone());
                }
                if let Some(span) = otlp_span(span, high_half, now_ns, &mut unpacked)? {
                    spans.entry(origin).or_default().push(span);
                }
            }
        }
        // Each origin's resource has what the tracer and its Agent say of themselves.
        let of_tracer = tags_bytes(&tracer.tags).saturating_add(payload.host.len());
        unpacked.records(spans.len(), of_tracer)?;
        resource_spans.extend(spans.into_iter().map(|(origin, spans)| ResourceSpans {
            resource: Some(resource_of(&tracer, &payload.host, origin)),
            scope_spans: vec![ScopeSpans {
                scope: Some(InstrumentationScope {
                    name: SCOPE_NAME.to_string(),
                    version: tracer.tracer_version.clone(),
                    ..InstrumentationScope::default()
                }),
                spans,
                schema_url: String::new(),
            }],
            schema_url: String::new(),
        }));
    }
    Ok(OtlpTracesRequest { resource_spans })
}

/// What a copy of `tags` takes.
fn tags_bytes(tags: &Tags) -> usize {
    let text = |value: &'_ AnyValue| match value {
        AnyValue::String(text) => text.len(),
        _ => 0,
    };
    texts_bytes(tags.keys().map(String::as_str))
        .saturating_add(tags.values().map(text).fold(0, usize::saturating_add))
}

/// The high half of each trace's id by its low half. A tracer writes it on a trace's first span
/// or its chunk only (`_dd.p.tid`), and the other spans can be in another chunk.
fn trace_id_high_halves(payload: &TracePayload) -> HashMap<u64, u64> {
    let high_half = |tags: &Tags| {
        let id = normalize_hex_id(tag_text(tags, "_dd.p.tid"), 16)?;
        u64::from_str_radix(&id, 16).ok()
    };
    let mut halves = HashMap::new();
    for chunk in payload.tracers.iter().flat_map(|tracer| &tracer.chunks) {
        let of_chunk = high_half(&chunk.tags);
        for span in &chunk.spans {
            let high = high_half(&span.tags).or(of_chunk);
            halves.extend(high.map(|high| (span.trace_id, high)));
        }
    }
    halves
}

fn otlp_span(
    mut span: Span,
    trace_id_high: u64,
    now_ns: u64,
    unpacked: &mut Unpacked,
) -> Result<Option<OtlpSpan>, UnpackedTooLarge> {
    let ids = trace_id_hex(trace_id_high, span.trace_id).zip(span_id_hex(span.span_id));
    let Some((trace_id, span_id)) = ids else {
        return Ok(None);
    };
    let start = u64::try_from(span.start).ok().filter(|start| *start > 0);
    let start = start.unwrap_or(now_ns);
    let end = start.saturating_add(u64::try_from(span.duration).unwrap_or(0));

    let tag = |name: &str| tag_text(&span.tags, name);
    let mut events = std::mem::take(&mut span.events);
    if events.is_empty() {
        events = tagged_events(&span.tags, unpacked)?;
    }
    let mut links = std::mem::take(&mut span.links);
    if links.is_empty() {
        links = tagged_links(&span.tags, unpacked)?;
    }
    let mut status_message = String::new();
    if span.is_error {
        let message = first_text([tag("error.message"), tag("error.msg")]);
        if !events.iter().any(|event| event.name == "exception") {
            events.extend(exception_event(&span.tags, &message, end));
        }
        status_message = first_text([&message, tag("error.type")]);
    }
    let kind = span_kind(&span);
    Ok(Some(OtlpSpan {
        trace_id,
        span_id,
        parent_span_id: span_id_hex(span.parent_id).unwrap_or_default(),
        name: first_text([&span.resource, &span.name, &span.span_type, "span"]),
        kind,
        start_time_unix_nano: start,
        end_time_unix_nano: end,
        events,
        links,
        status_code: if span.is_error { 2 } else { 0 },
        status_message,
        attributes: span_attributes(span, kind),
        ..OtlpSpan::default()
    }))
}

/// OpenTelemetry's number of a span's kind: its own, that of its `span.kind` tag, or the one its
/// type says.
fn span_kind(span: &Span) -> i32 {
    if span.kind > 0 {
        return span.kind;
    }
    let tagged = tag_text(&span.tags, "span.kind").to_lowercase();
    match (tagged.as_str(), span.span_type.to_lowercase().as_str()) {
        ("internal", _) => 1,
        ("server", _) => 2,
        ("client", _) => 3,
        ("producer", _) => 4,
        ("consumer", _) => 5,
        (_, "web") => 2,
        (
            _,
            "http" | "grpc" | "sql" | "db" | "cache" | "redis" | "memcached" | "cassandra"
            | "mongodb" | "elasticsearch" | "opensearch" | "leveldb" | "aws",
        ) => 3,
        _ => 1,
    }
}

/// A span's tags under their own names, and what OpenTelemetry has another name for under that
/// one too, unless the span has it already.
fn span_attributes(span: Span, kind: i32) -> Vec<KeyValue> {
    let tags = &span.tags;
    // An integration names a service of its own for its spans, such as `checkout-postgres`.
    let base_service = tag_text(tags, "_dd.base_service");
    let is_integration = !base_service.is_empty() && base_service != span.service;
    let mut attributes: Vec<KeyValue> = text_attributes([
        ("datadog.operation_name", span.name.as_str()),
        ("datadog.span_type", &span.span_type),
        ("datadog.trace_id", &span.trace_id.to_string()),
        ("datadog.span_id", &span.span_id.to_string()),
        (
            "datadog.service",
            if is_integration { &span.service } else { "" },
        ),
    ])
    .collect();
    for (name, otel_name, is_whole) in OTEL_NAMES {
        if let Some(value) = tags.get(name).filter(|_| !tags.contains_key(otel_name)) {
            let whole = is_whole.then(|| whole_number(value)).flatten();
            attributes.push(KeyValue {
                key: otel_name.to_string(),
                value: whole.unwrap_or_else(|| value.clone()),
            });
        }
    }
    let calls_out = kind >= 3;
    if calls_out && !tags.contains_key("server.address") && !tags.contains_key("out.host") {
        attributes.extend(text_attributes([(
            "server.address",
            tag_text(tags, "peer.hostname"),
        )]));
    }
    let is_kept = |name: &str| {
        !is_bookkeeping(name)
            && !RESOURCE_TAGS.contains(&name)
            && !(span.is_error && ERROR_TAGS.contains(&name))
    };
    let tags = span.tags.into_iter().filter(|(name, _)| is_kept(name));
    attributes.extend(tags.map(|(key, value)| KeyValue { key, value }));
    drop_repeated(&mut attributes);
    attributes
}

/// The whole number that a text writes.
fn whole_number(value: &AnyValue) -> Option<AnyValue> {
    let AnyValue::String(text) = value else {
        return None;
    };
    let digits = js::trim(text);
    let is_whole = digits.len() <= 15 && digits.bytes().all(|digit| digit.is_ascii_digit());
    is_whole.then(|| digits.parse().ok().map(AnyValue::Int))?
}

/// What Datadog notes for itself.
fn is_bookkeeping(name: &str) -> bool {
    name.starts_with("_dd.") || name.starts_with("_dd1.")
}

/// What a failed span's tags say of its error, as the event of an exception.
fn exception_event(tags: &Tags, message: &str, end: u64) -> Option<OtlpSpanEvent> {
    let kind = first_text([tag_text(tags, "error.type"), tag_text(tags, "error.kind")]);
    // As it was sent: a traceback's last line ends in a newline.
    let stack = ["error.stack", "error.stacktrace"].map(|name| match tags.get(name) {
        Some(AnyValue::String(stack)) if !js::trim(stack).is_empty() => stack.as_str(),
        _ => "",
    });
    let attributes: Vec<KeyValue> = text_attributes([
        ("exception.type", kind.as_str()),
        ("exception.message", message),
        ("exception.stacktrace", &first_text(stack)),
    ])
    .collect();
    (!attributes.is_empty()).then(|| event_named("exception", end, attributes))
}

/// The events of a tracer that was not told it can send them as such.
fn tagged_events(
    tags: &Tags,
    unpacked: &mut Unpacked,
) -> Result<Vec<OtlpSpanEvent>, UnpackedTooLarge> {
    let events = tagged_list(tags, "events", unpacked)?;
    events
        .into_iter()
        .map(|event| {
            Ok(event_named(
                event["name"].as_str().unwrap_or(""),
                id_of(&MsgpackValue::from(event["time_unix_nano"].clone())),
                tagged_attributes(&event, unpacked)?,
            ))
        })
        .collect()
}

/// The links of a tracer that was not told it can send them as such, their ids in decimal or, as
/// the Agent writes them, in hex.
fn tagged_links(
    tags: &Tags,
    unpacked: &mut Unpacked,
) -> Result<Vec<OtlpSpanLink>, UnpackedTooLarge> {
    let mut links = Vec::new();
    for link in tagged_list(tags, "_dd.span_links", unpacked)? {
        let number = |name: &str| id_of(&MsgpackValue::from(link[name].clone()));
        // An id of 64 bits has at most 20 digits in decimal.
        let hex_id = |name: &str, length: usize| {
            let id = link[name].as_str().filter(|id| id.len() == length)?;
            let is_decimal = length <= 20 && id.bytes().all(|digit| digit.is_ascii_digit());
            normalize_hex_id(id, length).filter(|_| !is_decimal)
        };
        let trace_id = hex_id("trace_id", 32)
            .or_else(|| trace_id_hex(number("trace_id_high"), number("trace_id")));
        let span_id = hex_id("span_id", 16).or_else(|| span_id_hex(number("span_id")));
        let (Some(trace_id), Some(span_id)) = (trace_id, span_id) else {
            continue;
        };
        links.push(OtlpSpanLink {
            trace_id,
            span_id,
            trace_state: link["tracestate"].as_str().unwrap_or("").to_string(),
            flags: u32::try_from(number("flags")).unwrap_or(0),
            attributes: tagged_attributes(&link, unpacked)?,
            ..OtlpSpanLink::default()
        });
    }
    Ok(links)
}

/// The entries of a tag that is a list in JSON, none for any other.
fn tagged_list(
    tags: &Tags,
    name: &str,
    unpacked: &mut Unpacked,
) -> Result<Vec<Value>, UnpackedTooLarge> {
    let list = tag_text(tags, name);
    if !list.starts_with('[') {
        return Ok(Vec::new());
    }
    Ok(match read_json(list.as_bytes(), unpacked)? {
        Some(Value::Array(entries)) => entries,
        _ => Vec::new(),
    })
}

fn tagged_attributes(
    entry: &Value,
    unpacked: &mut Unpacked,
) -> Result<Vec<KeyValue>, UnpackedTooLarge> {
    let mut attributes = Vec::new();
    if let Some(fields) = entry["attributes"].as_object() {
        unpacked.add(names_bytes(fields))?;
        push_fields(&mut attributes, fields, "", &[], MAX_FIELD_LEVELS);
    }
    Ok(attributes)
}

/// A tracer's resource, and that of the Agent on `agent_host` when the tracer has no host.
fn resource_of(tracer: &TracerPayload, agent_host: &str, origin: SpanOrigin) -> OtlpResource {
    let origin = ORIGIN_ATTRIBUTES.into_iter().zip(&origin);
    let mut attributes: Vec<KeyValue> =
        text_attributes(origin.map(|(name, value)| (name, value.as_str()))).collect();
    attributes.extend(text_attributes([
        ("host.name", first_text([&tracer.host, agent_host]).as_str()),
        ("container.id", &tracer.container_id),
        ("telemetry.sdk.name", "datadog"),
        ("telemetry.sdk.version", &tracer.tracer_version),
        ("process.runtime.version", &tracer.language_version),
    ]));
    let container_tags = tag_text(&tracer.tags, "_dd.tags.container").split(',');
    attributes.extend(text_attributes(container_tags.filter_map(|tag| {
        let (name, value) = tag.split_once(':')?;
        let mut names = CONTAINER_TAGS.into_iter();
        let (_, otel_name) = names.find(|(datadog_name, _)| *datadog_name == js::trim(name))?;
        Some((otel_name, js::trim(value)))
    })));
    let own_tags = tracer.tags.iter().filter(|(name, _)| !is_bookkeeping(name));
    attributes.extend(own_tags.map(|(name, value)| KeyValue {
        key: name.clone(),
        value: value.clone(),
    }));
    drop_repeated(&mut attributes);
    OtlpResource {
        attributes,
        dropped_attributes_count: 0,
    }
}

/// A tracer's language as OpenTelemetry names it, by which stack traces are read.
fn language_name(language: &str) -> String {
    let language = js::trim(language).to_lowercase();
    match language.as_str() {
        "node" | "javascript" => "nodejs",
        "jvm" => "java",
        "golang" => "go",
        ".net" => "dotnet",
        "c++" => "cpp",
        "elixir" => "erlang",
        other => other,
    }
    .to_string()
}

/// A tag's text without the white space around it, "" for a number and for none.
fn tag_text<'a>(tags: &'a Tags, name: &str) -> &'a str {
    match tags.get(name) {
        Some(AnyValue::String(text)) => js::trim(text),
        _ => "",
    }
}
