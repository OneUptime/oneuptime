//! The traces of Datadog's Agent and of its tracers, read from each format they are sent in: the
//! Agent's protobuf `AgentPayload`, which can hold a tracer's own protocol v1, and what a tracer
//! sends without an Agent, lists of spans in MessagePack or JSON (v0.3 and v0.4) or spans whose
//! texts are places in a table (v0.5).

use super::*;
use crate::msgpack::{
    decode_msgpack, MsgpackError, MsgpackValue, MSGPACK_DEFAULT_MAX_ELEMENTS, MSGPACK_MAX_DEPTH,
};
use crate::otlp_fields::{numeric_text_value, scalar_value};
use base64::engine::general_purpose::STANDARD as BASE64_STD;
use base64::Engine as _;
use ou_telemetry::otlp_codec::{OtlpSpanEvent, OtlpSpanLink};

/// Tags by their names.
pub(super) type Tags = BTreeMap<String, AnyValue>;

/// The traces of a request, and what the Agent that sent them says of itself.
#[derive(Debug, Default)]
pub(super) struct TracePayload {
    pub(super) host: String,
    pub(super) env: String,
    pub(super) tracers: Vec<TracerPayload>,
}

/// The traces of one tracer, and what it says of its process.
#[derive(Debug, Default)]
pub(super) struct TracerPayload {
    pub(super) container_id: String,
    pub(super) language: String,
    pub(super) language_version: String,
    pub(super) tracer_version: String,
    pub(super) runtime_id: String,
    pub(super) env: String,
    pub(super) host: String,
    pub(super) version: String,
    pub(super) tags: Tags,
    pub(super) chunks: Vec<Chunk>,
}

/// Spans of one trace.
#[derive(Debug, Default)]
pub(super) struct Chunk {
    pub(super) spans: Vec<Span>,
    pub(super) tags: Tags,
    /// The high half of the trace's id, where the format has it.
    pub(super) trace_id_high: Option<u64>,
}

#[derive(Debug, Default)]
pub(super) struct Span {
    pub(super) service: String,
    pub(super) name: String,
    pub(super) resource: String,
    pub(super) span_type: String,
    /// The low half of its trace's id.
    pub(super) trace_id: u64,
    pub(super) span_id: u64,
    pub(super) parent_id: u64,
    pub(super) start: i64,
    pub(super) duration: i64,
    pub(super) is_error: bool,
    pub(super) tags: Tags,
    pub(super) links: Vec<OtlpSpanLink>,
    pub(super) events: Vec<OtlpSpanEvent>,
    /// OpenTelemetry's number of its kind, 0 for none. Only protocol v1 has it, the environment
    /// and the version.
    pub(super) kind: i32,
    pub(super) env: String,
    pub(super) version: String,
}

/// A trace's id in hex, `None` for the id of no trace.
pub(super) fn trace_id_hex(high: u64, low: u64) -> Option<String> {
    ((high, low) != (0, 0)).then(|| format!("{high:016x}{low:016x}"))
}

/// A span's id in hex, `None` for the id of no span.
pub(super) fn span_id_hex(id: u64) -> Option<String> {
    (id != 0).then(|| format!("{id:016x}"))
}

/// An event, which Datadog lets have no name.
pub(super) fn event_named(
    name: &str,
    time_unix_nano: u64,
    attributes: Vec<KeyValue>,
) -> OtlpSpanEvent {
    OtlpSpanEvent {
        time_unix_nano,
        name: if name.is_empty() { "event" } else { name }.to_string(),
        attributes,
        ..OtlpSpanEvent::default()
    }
}

/// The link with these ids, `None` when it leads to no span.
fn link_to(high: u64, low: u64, span_id: u64, link: OtlpSpanLink) -> Option<OtlpSpanLink> {
    Some(OtlpSpanLink {
        trace_id: trace_id_hex(high, low)?,
        span_id: span_id_hex(span_id)?,
        ..link
    })
}

/// The attribute of a value, a list or an object as its JSON. What nests in one is a part of that
/// JSON.
fn attribute_value(value: &Value) -> Option<AnyValue> {
    match value {
        Value::Array(_) | Value::Object(_) => Some(AnyValue::String(value.to_string())),
        value => scalar_value(value),
    }
}

fn attributes_of(tags: Tags) -> Vec<KeyValue> {
    tags.into_iter()
        .filter(|(key, _)| !key.is_empty())
        .map(|(key, value)| KeyValue { key, value })
        .collect()
}

// ----------------------------------------------------------------------------
// The Agent's protobuf payload
// ----------------------------------------------------------------------------

/// Reads a protobuf `AgentPayload` (`trace_payload.proto`).
pub(super) fn read_agent_payload(body: &[u8]) -> Result<TracePayload, WireCodecError> {
    let mut payload = TracePayload::default();
    let mut unpacked = Unpacked::default();
    ProtoReader::new(body).each_field(|message, field, wire_type| {
        match (field, wire_type) {
            (1, 2) => payload.host = message.read_string()?,
            (2, 2) => payload.env = message.read_string()?,
            (5, 2) => payload
                .tracers
                .push(read_tracer(message.read_submessage()?)?),
            (11, 2) => {
                let tracer = StringTable::read_tracer(message.read_submessage()?, &mut unpacked);
                payload.tracers.push(tracer?);
            }
            _ => message.skip_field(wire_type)?,
        }
        Ok(())
    })?;
    Ok(payload)
}

fn read_tracer(message: ProtoReader<'_>) -> Result<TracerPayload, WireCodecError> {
    let mut tracer = TracerPayload::default();
    message.each_field(|message, field, wire_type| {
        match (field, wire_type) {
            (1, 2) => tracer.container_id = message.read_string()?,
            (2, 2) => tracer.language = message.read_string()?,
            (3, 2) => tracer.language_version = message.read_string()?,
            (4, 2) => tracer.tracer_version = message.read_string()?,
            (5, 2) => tracer.runtime_id = message.read_string()?,
            (6, 2) => tracer.chunks.push(read_chunk(message.read_submessage()?)?),
            (7, 2) => tracer.tags.extend([read_text_tag(message)?]),
            (8, 2) => tracer.env = message.read_string()?,
            (9, 2) => tracer.host = message.read_string()?,
            (10, 2) => tracer.version = message.read_string()?,
            _ => message.skip_field(wire_type)?,
        }
        Ok(())
    })?;
    Ok(tracer)
}

fn read_chunk(message: ProtoReader<'_>) -> Result<Chunk, WireCodecError> {
    let mut chunk = Chunk::default();
    message.each_field(|message, field, wire_type| {
        match (field, wire_type) {
            (3, 2) => chunk.spans.push(read_span(message.read_submessage()?)?),
            (4, 2) => chunk.tags.extend([read_text_tag(message)?]),
            _ => message.skip_field(wire_type)?,
        }
        Ok(())
    })?;
    Ok(chunk)
}

fn read_span(message: ProtoReader<'_>) -> Result<Span, WireCodecError> {
    let mut span = Span::default();
    let mut numbers = Vec::new();
    message.each_field(|message, field, wire_type| {
        match (field, wire_type) {
            (1, 2) => span.service = message.read_string()?,
            (2, 2) => span.name = message.read_string()?,
            (3, 2) => span.resource = message.read_string()?,
            (4, 0) => span.trace_id = message.read_varint()?,
            (5, 0) => span.span_id = message.read_varint()?,
            (6, 0) => span.parent_id = message.read_varint()?,
            (7, 0) => span.start = message.read_varint()? as i64,
            (8, 0) => span.duration = message.read_varint()? as i64,
            (9, 0) => span.is_error = message.read_varint()? != 0,
            (10, 2) => span.tags.extend([read_text_tag(message)?]),
            (11, 2) => {
                let entry = message.read_submessage()?;
                numbers.push(read_entry(entry, 1, ProtoReader::read_f64)?);
            }
            (12, 2) => span.span_type = message.read_string()?,
            (14, 2) => span.links.extend(read_link(message.read_submessage()?)?),
            (15, 2) => span.events.push(read_event(message.read_submessage()?)?),
            _ => message.skip_field(wire_type)?,
        }
        Ok(())
    })?;
    // A number wins over a text of its name.
    let numbers = numbers.into_iter();
    span.tags.extend(
        numbers.filter_map(|(name, number)| Some((name, scalar_value(&js::json_number(number))?))),
    );
    Ok(span)
}

fn read_link(message: ProtoReader<'_>) -> Result<Option<OtlpSpanLink>, WireCodecError> {
    let (mut high, mut low, mut span_id) = (0, 0, 0);
    let mut tags = Tags::new();
    let mut link = OtlpSpanLink::default();
    message.each_field(|message, field, wire_type| {
        match (field, wire_type) {
            (1, 0) => low = message.read_varint()?,
            (2, 0) => high = message.read_varint()?,
            (3, 0) => span_id = message.read_varint()?,
            (4, 2) => tags.extend([read_text_tag(message)?]),
            (5, 2) => link.trace_state = message.read_string()?,
            (6, 0) => link.flags = message.read_varint()? as u32,
            _ => message.skip_field(wire_type)?,
        }
        Ok(())
    })?;
    link.attributes = attributes_of(tags);
    Ok(link_to(high, low, span_id, link))
}

fn read_event(message: ProtoReader<'_>) -> Result<OtlpSpanEvent, WireCodecError> {
    let (mut time, mut name, mut tags) = (0, String::new(), Tags::new());
    message.each_field(|message, field, wire_type| {
        match (field, wire_type) {
            (1, 1) => time = message.read_fixed64()?,
            (2, 2) => name = message.read_string()?,
            (3, 2) => {
                let (name, value) = read_entry(message.read_submessage()?, 2, |message| {
                    read_typed_value(message.read_submessage()?)
                })?;
                tags.extend(attribute_value(&value).map(|value| (name, value)));
            }
            _ => message.skip_field(wire_type)?,
        }
        Ok(())
    })?;
    Ok(event_named(&name, time, attributes_of(tags)))
}

/// Reads an entry of a protobuf map from text to text.
fn read_text_tag(message: &mut ProtoReader<'_>) -> Result<(String, AnyValue), WireCodecError> {
    let entry = message.read_submessage()?;
    let (name, text) = read_entry(entry, 2, ProtoReader::read_string)?;
    Ok((name, AnyValue::String(text)))
}

/// Reads an entry of a protobuf map: its name, and with `read` its value, which has the wire type
/// `value_type`.
fn read_entry<'a, T: Default>(
    entry: ProtoReader<'a>,
    value_type: u8,
    read: impl Fn(&mut ProtoReader<'a>) -> Result<T, WireCodecError>,
) -> Result<(String, T), WireCodecError> {
    let (mut name, mut value) = (String::new(), T::default());
    entry.each_field(|message, field, wire_type| {
        match (field, wire_type) {
            (1, 2) => name = message.read_string()?,
            (2, wire_type) if wire_type == value_type => value = read(message)?,
            _ => message.skip_field(wire_type)?,
        }
        Ok(())
    })?;
    Ok((name, value))
}

/// An event's attribute as Datadog types one (`AttributeAnyValue`): the number of its type, and
/// a value of each.
#[derive(Debug, Default)]
struct TypedValue {
    value_type: u64,
    text: String,
    flag: bool,
    whole: i64,
    number: f64,
    list: Vec<Value>,
}

impl TypedValue {
    /// The value of its type.
    fn into_value(self) -> Value {
        match self.value_type {
            0 => Value::from(self.text),
            1 => Value::from(self.flag),
            2 => Value::from(self.whole),
            3 => js::json_number(self.number),
            4 => Value::from(self.list),
            _ => Value::Null,
        }
    }
}

fn read_typed_value(message: ProtoReader<'_>) -> Result<Value, WireCodecError> {
    let mut typed = TypedValue::default();
    message.each_field(|message, field, wire_type| {
        match (field, wire_type) {
            (1, 0) => typed.value_type = message.read_varint()?,
            (2, 2) => typed.text = message.read_string()?,
            (3, 0) => typed.flag = message.read_varint()? != 0,
            (4, 0) => typed.whole = message.read_varint()? as i64,
            (5, 1) => typed.number = message.read_f64()?,
            (6, 2) => {
                let list = message.read_submessage()?;
                list.each_field(|message, field, wire_type| {
                    match (field, wire_type) {
                        (1, 2) => typed
                            .list
                            .push(read_typed_value(message.read_submessage()?)?),
                        _ => message.skip_field(wire_type)?,
                    }
                    Ok(())
                })?;
            }
            _ => message.skip_field(wire_type)?,
        }
        Ok(())
    })?;
    Ok(typed.into_value())
}

// ----------------------------------------------------------------------------
// A tracer's protocol v1, inside the Agent's payload
// ----------------------------------------------------------------------------

/// The texts of a protocol v1 payload, which writes each as its place in this table.
#[derive(Debug)]
struct StringTable<'a> {
    texts: Vec<String>,
    /// What the texts read from the table come to, with those of the request's other payloads.
    unpacked: &'a mut Unpacked,
}

impl StringTable<'_> {
    /// Reads an `IdxTracerPayload`.
    fn read_tracer(
        message: ProtoReader<'_>,
        unpacked: &mut Unpacked,
    ) -> Result<TracerPayload, WireCodecError> {
        let mut table = StringTable {
            texts: Vec::new(),
            unpacked,
        };
        message.clone().each_field(|message, field, wire_type| {
            match (field, wire_type) {
                (1, 2) => table.texts.push(message.read_string()?),
                _ => message.skip_field(wire_type)?,
            }
            Ok(())
        })?;
        let mut tracer = TracerPayload::default();
        message.each_field(|message, field, wire_type| {
            match (field, wire_type) {
                (2, 0) => tracer.container_id = table.read_text(message)?,
                (3, 0) => tracer.language = table.read_text(message)?,
                (4, 0) => tracer.language_version = table.read_text(message)?,
                (5, 0) => tracer.tracer_version = table.read_text(message)?,
                (6, 0) => tracer.runtime_id = table.read_text(message)?,
                (7, 0) => tracer.env = table.read_text(message)?,
                (8, 0) => tracer.host = table.read_text(message)?,
                (9, 0) => tracer.version = table.read_text(message)?,
                (10, 2) => tracer.tags.extend(table.read_tag(message)?),
                (11, 2) => {
                    let chunk = message.read_submessage()?;
                    tracer.chunks.push(table.read_chunk(chunk)?);
                }
                _ => message.skip_field(wire_type)?,
            }
            Ok(())
        })?;
        Ok(tracer)
    }

    fn read_chunk(&mut self, message: ProtoReader<'_>) -> Result<Chunk, WireCodecError> {
        let mut chunk = Chunk::default();
        let mut trace_id = (0, 0);
        message.each_field(|message, field, wire_type| {
            match (field, wire_type) {
                (3, 2) => chunk.tags.extend(self.read_tag(message)?),
                (4, 2) => {
                    let span = message.read_submessage()?;
                    chunk.spans.push(self.read_span(span)?);
                }
                (6, 2) => trace_id = trace_id_halves(message.read_bytes()?),
                _ => message.skip_field(wire_type)?,
            }
            Ok(())
        })?;
        let (high, low) = trace_id;
        chunk.trace_id_high = Some(high);
        for span in &mut chunk.spans {
            span.trace_id = low;
        }
        Ok(chunk)
    }

    fn read_span(&mut self, message: ProtoReader<'_>) -> Result<Span, WireCodecError> {
        let mut span = Span::default();
        let mut component = String::new();
        message.each_field(|message, field, wire_type| {
            match (field, wire_type) {
                (1, 0) => span.service = self.read_text(message)?,
                (2, 0) => span.name = self.read_text(message)?,
                (3, 0) => span.resource = self.read_text(message)?,
                (4, 1) => span.span_id = message.read_fixed64()?,
                (5, 0) => span.parent_id = message.read_varint()?,
                (6, 1) => span.start = message.read_fixed64()? as i64,
                (7, 0) => span.duration = message.read_varint()? as i64,
                (8, 0) => span.is_error = message.read_varint()? != 0,
                (9, 2) => span.tags.extend(self.read_tag(message)?),
                (10, 0) => span.span_type = self.read_text(message)?,
                (11, 2) => span
                    .links
                    .extend(self.read_link(message.read_submessage()?)?),
                (12, 2) => span
                    .events
                    .push(self.read_event(message.read_submessage()?)?),
                (13, 0) => span.env = self.read_text(message)?,
                (14, 0) => span.version = self.read_text(message)?,
                (15, 0) => component = self.read_text(message)?,
                (16, 0) => {
                    let kind = i32::try_from(message.read_varint()?).unwrap_or(0);
                    span.kind = if (1..=5).contains(&kind) { kind } else { 0 };
                }
                _ => message.skip_field(wire_type)?,
            }
            Ok(())
        })?;
        if !component.is_empty() {
            let tag = span.tags.entry("component".to_string());
            tag.or_insert(AnyValue::String(component));
        }
        Ok(span)
    }

    fn read_link(
        &mut self,
        message: ProtoReader<'_>,
    ) -> Result<Option<OtlpSpanLink>, WireCodecError> {
        let ((mut high, mut low), mut span_id) = ((0, 0), 0);
        let mut tags = Tags::new();
        let mut link = OtlpSpanLink::default();
        message.each_field(|message, field, wire_type| {
            match (field, wire_type) {
                (1, 2) => (high, low) = trace_id_halves(message.read_bytes()?),
                (2, 1) => span_id = message.read_fixed64()?,
                (3, 2) => tags.extend(self.read_tag(message)?),
                (4, 0) => link.trace_state = self.read_text(message)?,
                (5, 0) => link.flags = message.read_varint()? as u32,
                _ => message.skip_field(wire_type)?,
            }
            Ok(())
        })?;
        link.attributes = attributes_of(tags);
        Ok(link_to(high, low, span_id, link))
    }

    fn read_event(&mut self, message: ProtoReader<'_>) -> Result<OtlpSpanEvent, WireCodecError> {
        let (mut time, mut name, mut tags) = (0, String::new(), Tags::new());
        message.each_field(|message, field, wire_type| {
            match (field, wire_type) {
                (1, 1) => time = message.read_fixed64()?,
                (2, 0) => name = self.read_text(message)?,
                (3, 2) => tags.extend(self.read_tag(message)?),
                _ => message.skip_field(wire_type)?,
            }
            Ok(())
        })?;
        Ok(event_named(&name, time, attributes_of(tags)))
    }

    /// The text of the place that comes next, "" for one the table does not have.
    fn read_text(&mut self, message: &mut ProtoReader<'_>) -> Result<String, WireCodecError> {
        let place = usize::try_from(message.read_varint()?).ok();
        let text = place.and_then(|place| self.texts.get(place));
        Ok(self.unpacked.copy(text.map_or("", String::as_str))?)
    }

    /// An entry of a map of attributes.
    fn read_tag(
        &mut self,
        message: &mut ProtoReader<'_>,
    ) -> Result<Option<(String, AnyValue)>, WireCodecError> {
        let (name, value) = self.read_field(message.read_submessage()?)?;
        Ok(attribute_value(&value).map(|value| (name, value)))
    }

    /// The name and the value of an attribute, or of an object's field.
    fn read_field(&mut self, message: ProtoReader<'_>) -> Result<(String, Value), WireCodecError> {
        let (mut name, mut value) = (String::new(), Value::Null);
        message.each_field(|message, field, wire_type| {
            match (field, wire_type) {
                (1, 0) => name = self.read_text(message)?,
                (2, 2) => value = self.read_value(message.read_submessage()?)?,
                _ => message.skip_field(wire_type)?,
            }
            Ok(())
        })?;
        Ok((name, value))
    }

    fn read_value(&mut self, message: ProtoReader<'_>) -> Result<Value, WireCodecError> {
        let mut value = Value::Null;
        message.each_field(|message, field, wire_type| {
            value = match (field, wire_type) {
                (1, 0) => Value::from(self.read_text(message)?),
                (2, 0) => Value::from(message.read_varint()? != 0),
                (3, 1) => js::json_number(message.read_f64()?),
                (4, 0) => Value::from(message.read_varint()? as i64),
                (5, 2) => Value::from(BASE64_STD.encode(message.read_bytes()?)),
                (6, 2) => {
                    let mut list = Vec::new();
                    let values = message.read_submessage()?;
                    values.each_field(|message, field, wire_type| {
                        match (field, wire_type) {
                            (1, 2) => list.push(self.read_value(message.read_submessage()?)?),
                            _ => message.skip_field(wire_type)?,
                        }
                        Ok(())
                    })?;
                    Value::from(list)
                }
                (7, 2) => {
                    let mut object = Map::new();
                    let fields = message.read_submessage()?;
                    fields.each_field(|message, field, wire_type| {
                        match (field, wire_type) {
                            (1, 2) => object.extend([self.read_field(message.read_submessage()?)?]),
                            _ => message.skip_field(wire_type)?,
                        }
                        Ok(())
                    })?;
                    Value::from(object)
                }
                _ => return message.skip_field(wire_type),
            };
            Ok(())
        })?;
        Ok(value)
    }
}

/// The halves of a trace's id of up to 16 bytes, those it leaves out being zero.
fn trace_id_halves(id: &[u8]) -> (u64, u64) {
    if id.len() > 16 {
        return (0, 0);
    }
    let id = id
        .iter()
        .fold(0_u128, |id, byte| id << 8 | u128::from(*byte));
    ((id >> 64) as u64, id as u64)
}

// ----------------------------------------------------------------------------
// What a tracer sends without an Agent
// ----------------------------------------------------------------------------

/// Reads a v0.3 or v0.4 body: a list of traces, each a list of spans.
pub(super) fn read_tracer_traces(body: &[u8], is_json: bool) -> Result<Vec<Chunk>, Response> {
    let traces = if is_json {
        MsgpackValue::from(json_body(body)?)
    } else {
        msgpack_body(body)?
    };
    let MsgpackValue::Array(traces) = traces else {
        return Err(datadog_error(
            StatusCode::BAD_REQUEST,
            "The body is not an array of traces, each an array of spans.",
        ));
    };
    let traces = traces.into_iter();
    Ok(traces
        .map(|trace| Chunk {
            spans: items(trace)
                .into_iter()
                .filter(|span| span.as_map().is_some())
                .map(span_of)
                .collect(),
            ..Chunk::default()
        })
        .collect())
}

/// Reads a v0.5 body: a table of texts and a list of traces, each a list of spans, each a list of
/// its twelve fields with the places of its texts in the table.
pub(super) fn read_v05_traces(body: &[u8]) -> Result<Vec<Chunk>, Response> {
    v05_chunks(msgpack_body(body)?)
        .map_err(|refusal| datadog_error(refusal.status(), &refusal.to_string()))
}

fn v05_chunks(payload: MsgpackValue) -> Result<Vec<Chunk>, BodyRefusal> {
    let not_v05 = || {
        let problem =
            "The body is not a v0.5 payload: [strings, traces], each span an array of 12 fields.";
        BodyRefusal::Unreadable(problem.to_string())
    };
    let Some([MsgpackValue::Array(table), traces]) = fields_of(payload) else {
        return Err(not_v05());
    };
    let table: Vec<String> = table.into_iter().map(into_text).collect();
    let mut unpacked = Unpacked::default();
    let mut text = |place: &MsgpackValue| {
        let place = whole_number(place).and_then(|place| usize::try_from(place).ok());
        let text = place.and_then(|place| table.get(place));
        Ok::<_, BodyRefusal>(unpacked.copy(text.ok_or_else(not_v05)?)?)
    };
    let mut span_of = |span: MsgpackValue| {
        let [service, name, resource, trace_id, span_id, parent_id, start, duration, error, texts, numbers, span_type] =
            fields_of(span).ok_or_else(not_v05)?;
        let mut tags = Tags::new();
        for (name, value) in entries(texts) {
            tags.insert(text(&name)?, AnyValue::String(text(&value)?));
        }
        for (name, value) in entries(numbers) {
            if let Some(number) = number_of(&value) {
                tags.insert(text(&name)?, number);
            }
        }
        Ok::<_, BodyRefusal>(Span {
            service: text(&service)?,
            name: text(&name)?,
            resource: text(&resource)?,
            span_type: text(&span_type)?,
            trace_id: id_of(&trace_id),
            span_id: id_of(&span_id),
            parent_id: id_of(&parent_id),
            start: nanos_of(&start),
            duration: nanos_of(&duration),
            is_error: is_error(&error),
            tags,
            ..Span::default()
        })
    };
    let traces = items(traces).into_iter();
    traces
        .map(|trace| {
            let spans = items(trace).into_iter().map(&mut span_of);
            Ok(Chunk {
                spans: spans.collect::<Result<_, BodyRefusal>>()?,
                ..Chunk::default()
            })
        })
        .collect()
}

fn msgpack_body(body: &[u8]) -> Result<MsgpackValue, Response> {
    decode_msgpack(body, MSGPACK_DEFAULT_MAX_ELEMENTS, MSGPACK_MAX_DEPTH).map_err(
        |error| match error {
            MsgpackError::ElementLimitExceeded(limit) => datadog_error(
                StatusCode::PAYLOAD_TOO_LARGE,
                &format!("The request holds more than {limit} values (objects, arrays, strings and numbers). Send smaller payloads."),
            ),
            MsgpackError::Malformed(_) | MsgpackError::DepthExceeded(_) => {
                datadog_error(StatusCode::BAD_REQUEST, "The body is not MessagePack.")
            }
        },
    )
}

/// A v0.3 or v0.4 span, a map of its fields.
fn span_of(span: MsgpackValue) -> Span {
    let (mut span, fields) = (Span::default(), entries(span));
    let mut numbers = Vec::new();
    for (name, value) in fields {
        match name.as_str().unwrap_or("") {
            "service" => span.service = into_text(value),
            "name" => span.name = into_text(value),
            "resource" => span.resource = into_text(value),
            "type" => span.span_type = into_text(value),
            "trace_id" => span.trace_id = id_of(&value),
            "span_id" => span.span_id = id_of(&value),
            "parent_id" => span.parent_id = id_of(&value),
            "start" => span.start = nanos_of(&value),
            "duration" => span.duration = nanos_of(&value),
            "error" => span.is_error = is_error(&value),
            "meta" => span.tags = text_tags(value),
            "metrics" => numbers = entries(value),
            "span_links" => span.links = items(value).iter().filter_map(link_of).collect(),
            "span_events" => span.events = items(value).iter().map(event_of).collect(),
            _ => {}
        }
    }
    // A number wins over a text of its name.
    for (name, value) in numbers {
        if let (MsgpackValue::Str(name), Some(number)) = (name, number_of(&value)) {
            span.tags.insert(name, number);
        }
    }
    span
}

fn link_of(link: &MsgpackValue) -> Option<OtlpSpanLink> {
    let number = |name: &str| id_of(field(link, name));
    let (high, low) = (number("trace_id_high"), number("trace_id"));
    let attributes = text_tags(field(link, "attributes").clone());
    let link = OtlpSpanLink {
        trace_state: into_text(field(link, "tracestate").clone()),
        flags: u32::try_from(number("flags")).unwrap_or(0),
        attributes: attributes_of(attributes),
        ..OtlpSpanLink::default()
    };
    link_to(high, low, number("span_id"), link)
}

fn event_of(event: &MsgpackValue) -> OtlpSpanEvent {
    let attributes = field(event, "attributes").as_map().unwrap_or_default();
    let tags = attributes.iter().filter_map(|(name, value)| {
        let name = name.as_str()?.to_string();
        Some((name, attribute_value(&typed_value(value))?))
    });
    event_named(
        field(event, "name").as_str().unwrap_or(""),
        id_of(field(event, "time_unix_nano")),
        attributes_of(tags.collect()),
    )
}

/// An `AttributeAnyValue` in MessagePack or JSON.
fn typed_value(value: &MsgpackValue) -> Value {
    let list = field(field(value, "array_value"), "values");
    TypedValue {
        value_type: id_of(field(value, "type")),
        text: into_text(field(value, "string_value").clone()),
        flag: *field(value, "bool_value") == MsgpackValue::Bool(true),
        whole: nanos_of(field(value, "int_value")),
        number: field(value, "double_value").as_f64().unwrap_or(f64::NAN),
        list: list
            .as_array()
            .unwrap_or_default()
            .iter()
            .map(typed_value)
            .collect(),
    }
    .into_value()
}

/// A map's field, nil for none.
fn field<'a>(map: &'a MsgpackValue, name: &str) -> &'a MsgpackValue {
    map.get_str_key(name).unwrap_or(&MsgpackValue::Nil)
}

fn items(list: MsgpackValue) -> Vec<MsgpackValue> {
    match list {
        MsgpackValue::Array(items) => items,
        _ => Vec::new(),
    }
}

/// The items of a list of `N`, `None` for any other value.
fn fields_of<const N: usize>(list: MsgpackValue) -> Option<[MsgpackValue; N]> {
    items(list).try_into().ok()
}

fn entries(map: MsgpackValue) -> Vec<(MsgpackValue, MsgpackValue)> {
    match map {
        MsgpackValue::Map(entries) => entries,
        _ => Vec::new(),
    }
}

/// A text, which some tracers send as bytes, "" for anything else.
fn into_text(value: MsgpackValue) -> String {
    match value {
        MsgpackValue::Str(text) => text,
        MsgpackValue::Bin(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        _ => String::new(),
    }
}

/// The tags of a map to texts, in which a JSON body can have numbers and booleans as they are.
fn text_tags(map: MsgpackValue) -> Tags {
    let tags = entries(map).into_iter().filter_map(|(name, value)| {
        let MsgpackValue::Str(name) = name else {
            return None;
        };
        let text = match value {
            MsgpackValue::Bool(flag) => flag.to_string(),
            MsgpackValue::Uint(number) => number.to_string(),
            MsgpackValue::Int(number) => number.to_string(),
            MsgpackValue::Float(number) => js::number_to_string(number),
            MsgpackValue::Nil | MsgpackValue::Array(_) | MsgpackValue::Map(_) => return None,
            text => into_text(text),
        };
        Some((name, AnyValue::String(text)))
    });
    tags.collect()
}

/// A tag that is a number, or in JSON a text that is one.
fn number_of(value: &MsgpackValue) -> Option<AnyValue> {
    let number = match value {
        MsgpackValue::Str(text) => numeric_text_value(text)?,
        number => number.as_f64()?,
    };
    scalar_value(&js::json_number(number))
}

/// A whole number, which a JSON body can have as text.
fn whole_number(value: &MsgpackValue) -> Option<i128> {
    match value {
        MsgpackValue::Uint(number) => Some(i128::from(*number)),
        MsgpackValue::Int(number) => Some(i128::from(*number)),
        MsgpackValue::Float(number) => {
            js::is_safe_integer(*number).then(|| i128::from(*number as i64))
        }
        MsgpackValue::Str(digits) => js::trim(digits).parse().ok(),
        _ => None,
    }
}

/// An id, 0 for none. A language without unsigned numbers has one past 2^63 as a negative number.
pub(super) fn id_of(value: &MsgpackValue) -> u64 {
    let number = whole_number(value).unwrap_or(0);
    u64::try_from(number)
        .or_else(|_| i64::try_from(number).map(|negative| negative as u64))
        .unwrap_or(0)
}

/// A time or a duration in nanoseconds, 0 for none.
fn nanos_of(value: &MsgpackValue) -> i64 {
    let number = whole_number(value).unwrap_or(0);
    i64::try_from(number).unwrap_or(0)
}

fn is_error(value: &MsgpackValue) -> bool {
    match value {
        MsgpackValue::Bool(flag) => *flag,
        MsgpackValue::Str(text) => !matches!(js::trim(text), "" | "0"),
        number => whole_number(number).is_some_and(|number| number != 0),
    }
}
