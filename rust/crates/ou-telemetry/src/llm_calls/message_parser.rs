//! One reader for what an AI call said (`Common/Utils/Telemetry/LlmMessageParser.ts`).
//!
//! The prompt and the answer are in the span's attributes and events, in whichever shape the
//! instrumentation chose: the GenAI conventions' JSON lists, OpenLLMetry's and OpenInference's
//! indexed keys, the Vercel AI SDK's keys, or one event per message; and inside any of them the
//! provider's own messages (OpenAI, Anthropic, Gemini). The conversation page, the checks of an
//! answer and the preview of a question read them all here.
//!
//! What arrives is untrusted: a shape that is not known reads as nothing recorded, and inline
//! media is never copied out.

use std::collections::BTreeMap;
use std::iter;

use ou_config::js::{number, trim, trim_start, truthy, utf16_prefix};
use serde_json::{json, Map, Value};

use super::attributes::{
    is_longer_than, parse_json, scalar_to_string, unprefix, value_to_text, AttributeReader,
    AttributeValue,
};
use super::conventions::{
    IndexedConvention, IndexedStyle, MessagePlaces, ANSWER, ERROR_TYPE_KEYS,
    EVALUATION_RESULT_EVENT_NAME, EVENT_CONTENT_KEY, FINISH_REASON_KEYS,
    GEMINI_CLI_TOOL_CALL_ID_KEY, LLM_INFERENCE_DETAILS_EVENT_NAME, PROMPT, PROMPT_NAME_KEY,
    RESPONSE_TOOL_CALLS_KEYS, SYSTEM_INSTRUCTIONS_KEYS, TOOL_CALL_ARGUMENTS_KEYS,
    TOOL_CALL_ID_KEYS, TOOL_CALL_RESULT_KEYS, TOOL_NAME_KEYS,
};
use super::model_reasoning::ModelReasoning;
use super::{
    LlmCallContent, LlmEvaluationResult, LlmMessage, LlmMessagePart, LlmMessagePartType, LlmToolRun,
};
use crate::otlp_codec::SpanItemV3;

/// The longest JSON text a page that shows a conversation reads.
pub const LLM_MESSAGE_MAX_JSON_LENGTH: usize = 4 * 1024 * 1024;
/// The longest JSON text of an answer read at ingest. A longer one is certainly not empty, and
/// is judged as a text.
const ANSWER_MAX_JSON_LENGTH: usize = 256 * 1024;
/// The longest JSON text of a chat history read at ingest for its newest question.
const PREVIEW_MAX_JSON_LENGTH: usize = 512 * 1024;
/// The length of the preview of a question.
const PREVIEW_LENGTH: usize = 300;
/// How much of an answer the check for a refusal reads.
const REFUSAL_OPENING_LENGTH: usize = 160;
/// How deep lists, and JSON texts of lists, are looked into for finish reasons. A text in a list
/// may be such a text again, so JSON's own limit does not end it.
const MAX_FINISH_REASON_DEPTH: usize = 16;
/// How many different reasons an answer may have: one for each choice a model was asked for.
const MAX_FINISH_REASONS: usize = 128;

/// The fields that hold what a message says.
const CONTENT_FIELDS: [&str; 3] = ["content", "tool_calls", "refusal"];
/// The roles a message names, as the providers write them.
const ROLES: [&str; 7] = [
    "user",
    "model",
    "assistant",
    "system",
    "developer",
    "tool",
    "function",
];

const MEDIA_PART_TYPES: &[&str] = &[
    "blob",
    "file",
    "uri",
    "image",
    "image_url",
    "input_image",
    "output_image",
    "audio",
    "input_audio",
    "output_audio",
    "video",
    "document",
    "input_file",
];

/// What the checks of an answer need to know of its content.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct AnswerSummary {
    /// Whether the instrumentation recorded the answer's content at all.
    pub(super) recorded: bool,
    pub(super) has_text: bool,
    pub(super) has_tool_call: bool,
    pub(super) has_media: bool,
    pub(super) has_refusal: bool,
    /// The first characters of its text.
    pub(super) leading_text: String,
}

/// What a call's span says of its answer.
#[derive(Debug)]
pub(super) struct AnswerReading {
    output: Vec<LlmMessage>,
    /// Those of every choice, in lower case, each once.
    pub(super) finish_reasons: Vec<String>,
    pub(super) evaluations: Vec<LlmEvaluationResult>,
    pub(super) error_type: String,
    pub(super) summary: AnswerSummary,
}

/// Everything an AI call said, from its span's attributes and events as JSON.
pub fn read_call_content(attributes: Option<&Value>, events: &[Value]) -> LlmCallContent {
    let span = SpanReader::new(
        AttributeReader::of_json(attributes),
        events,
        LLM_MESSAGE_MAX_JSON_LENGTH,
    );
    let input = span.input();
    let answer = span.answer();
    let (system_instructions, instructions_cut_off) = span.system_instructions();
    LlmCallContent {
        prompt_name: span.attributes.first_text(&[PROMPT_NAME_KEY]),
        system_instructions,
        instructions_cut_off,
        tool: span.tool_run(&input, &answer.output),
        input,
        output: answer.output,
        finish_reasons: answer.finish_reasons,
        evaluations: answer.evaluations,
        error_type: answer.error_type,
    }
}

/// What the row says of the call's answer. The prompt, which can be long, is not read.
pub(super) fn read_answer(row: &SpanItemV3) -> AnswerReading {
    SpanReader::of_row(row, ANSWER_MAX_JSON_LENGTH).answer()
}

/// The newest question of the person in the call's prompt, as [`newest_question`] cuts it. Read
/// it off the row as it is stored, after scrub rules and pipelines: what they hid in the prompt
/// is hidden here too. When only what their app put before it arrived, it is the start of that:
/// what was said is recorded.
pub(crate) fn newest_question_of_row(row: &SpanItemV3) -> String {
    let input = SpanReader::of_row(row, PREVIEW_MAX_JSON_LENGTH).input();
    let question = newest_question(&input);
    if !question.is_empty() {
        return question;
    }
    let mut parts = input.iter().flat_map(|message| &message.parts);
    parts
        .find(|part| part.part_type == LlmMessagePartType::AppContext)
        .map_or(question, |context| to_preview(&context.text))
}

/// The newest message the person sent, as one line of about 300 characters; empty when no
/// message of theirs holds text.
pub fn newest_question(input: &[LlmMessage]) -> String {
    input
        .iter()
        .rev()
        .filter(|message| message.role == "user")
        .map(|message| to_preview(&joined_texts(&message.parts, " ")))
        .find(|preview| !preview.is_empty())
        .unwrap_or_default()
}

/// `text` with its white space collapsed, cut once it has [`PREVIEW_LENGTH`] characters.
fn to_preview(text: &str) -> String {
    let mut preview = String::new();
    let mut length = 0;
    let mut last_was_space = true;
    for character in text.chars() {
        if length >= PREVIEW_LENGTH {
            break;
        }
        let is_space = matches!(character, ' ' | '\n' | '\t' | '\r');
        if !is_space || !last_was_space {
            preview.push(if is_space { ' ' } else { character });
            length += character.len_utf16();
        }
        last_was_space = is_space;
    }
    trim(&preview).to_string()
}

/// One AI call's span.
struct SpanReader<'a> {
    attributes: AttributeReader<'a>,
    /// The name and the attributes of each of its events.
    events: Vec<(String, AttributeReader<'a>)>,
    max_json_length: usize,
}

/// What one place of a span says of the call's prompt, or of its answer.
#[derive(Default)]
struct Reading<'a> {
    messages: Vec<LlmMessage>,
    /// Whether the content was recorded there, be it an empty one.
    recorded: bool,
    /// Its text, when that is longer than what is read as JSON.
    oversized: Option<&'a str>,
}

impl<'a> Reading<'a> {
    fn recorded(messages: Vec<LlmMessage>) -> Self {
        Self {
            messages,
            recorded: true,
            oversized: None,
        }
    }

    /// Whether there is something to read in it: a message that names only its role has nothing.
    fn has_content(&self) -> bool {
        self.messages
            .iter()
            .any(|message| !message.parts.is_empty())
    }

    /// What the `next` place says, when there is something to read there. Of places that are
    /// there and have nothing, the first that has a message is kept: an answer that is empty.
    fn or(mut self, next: Self) -> Self {
        if next.has_content() {
            return next;
        }
        self.recorded |= next.recorded;
        self.oversized = self.oversized.or(next.oversized);
        if self.messages.is_empty() {
            self.messages = next.messages;
        }
        self
    }
}

impl<'a> SpanReader<'a> {
    fn new(
        attributes: AttributeReader<'a>,
        events: &'a [Value],
        max_json_length: usize,
    ) -> SpanReader<'a> {
        let events = events
            .iter()
            .filter_map(Value::as_object)
            .map(|event| {
                (
                    read_text(event, &["name"]),
                    AttributeReader::of_json(event.get("attributes")),
                )
            })
            .collect();
        SpanReader {
            attributes,
            events,
            max_json_length,
        }
    }

    fn of_row(row: &'a SpanItemV3, max_json_length: usize) -> SpanReader<'a> {
        let attributes = AttributeReader::Row {
            values: &row.attributes,
            sent: &row.sent,
        };
        SpanReader::new(attributes, &row.events, max_json_length)
    }

    /// The attributes of the events with one of `names`, beside the name.
    fn events_named<'s>(
        &'s self,
        names: &'s [&'s str],
    ) -> impl Iterator<Item = (&'s str, &'s AttributeReader<'a>)> {
        self.events
            .iter()
            .filter(move |(name, _)| names.contains(&name.as_str()))
            .map(|(name, attributes)| (name.as_str(), attributes))
    }

    /// The event that carries all a call said, when the instrumentation sends one.
    fn details(&self) -> Option<&AttributeReader<'a>> {
        self.events_named(&[LLM_INFERENCE_DETAILS_EVENT_NAME])
            .next()
            .map(|(_, attributes)| attributes)
    }

    /// What the places that may have the messages of a prompt, or of an answer, say, in their
    /// order. Each is read when it is asked for.
    fn readings(&self, places: &'static MessagePlaces) -> impl Iterator<Item = Reading<'a>> + '_ {
        let role = places.default_role;
        let read = move |key: &str, value| self.reading_of(key, value, role);
        let in_the_event =
            iter::once_with(move || read(places.key, self.details()?.get(places.key)?));
        let in_the_attribute =
            iter::once_with(move || read(places.key, self.attributes.get(places.key)?));
        let in_older_events = iter::once_with(move || Some(self.reading_of_events(places)));
        let indexed = places
            .indexed
            .iter()
            .map(move |convention| self.reading_of_indexed(convention, role));
        let in_others = places
            .other_keys
            .iter()
            .map(move |key| read(key, self.attributes.get(key)?));
        in_the_event
            .chain(in_the_attribute)
            .chain(in_older_events)
            .chain(indexed)
            .chain(in_others)
            .flatten()
    }

    /// The messages in the list a value holds, or whose JSON it is; nothing when it is blank.
    fn reading_of(
        &self,
        key: &str,
        value: AttributeValue<'a>,
        default_role: &str,
    ) -> Option<Reading<'a>> {
        if value.is_blank() {
            return None;
        }
        if let Some(text) = value.text_longer_than(self.max_json_length) {
            return Some(Reading {
                oversized: Some(text),
                ..Reading::recorded(Vec::new())
            });
        }
        let (mut list, is_cut_off) = value.to_structured_or_cut(key, self.max_json_length);
        if is_cut_off {
            complete_last_role(&mut list, default_role);
        }
        let mut messages = if key == ANSWER.key {
            answers_in(&list, default_role, self.max_json_length)
        } else {
            normalize_messages(&list, default_role, self.max_json_length)
        };
        if is_cut_off {
            if messages.is_empty() {
                messages.push(LlmMessage::of(default_role, Vec::new()));
            }
            if let Some(last) = messages.last_mut() {
                // Half the name of a part's type is none that is known: the part is its JSON.
                last.parts.pop_if(|part| {
                    part.part_type == LlmMessagePartType::Other && part.text.starts_with('{')
                });
                last.cut_off = true;
            }
        }
        Some(Reading::recorded(messages))
    }

    /// The messages in the indexed keys of a convention, when the span follows it.
    fn reading_of_indexed(
        &self,
        convention: &IndexedConvention,
        default_role: &str,
    ) -> Option<Reading<'a>> {
        let messages = read_indexed_messages(&self.attributes, convention, self.max_json_length)?;
        let messages = messages.into_iter();
        Some(Reading::recorded(
            messages
                .map(|message| message.or_role(default_role))
                .collect(),
        ))
    }

    /// The messages of the older events, one each.
    fn reading_of_events(&self, places: &MessagePlaces) -> Reading<'a> {
        let mut reading = Reading::default();
        for (name, attributes) in self.events_named(places.event_names) {
            // gen_ai.user.message is a user's, gen_ai.tool.message a tool's.
            let role = name
                .strip_prefix("gen_ai.")
                .and_then(|name| name.strip_suffix(".message"))
                .map_or_else(|| places.default_role.to_string(), normalize_role);
            let message = message_of_event(attributes, &role, self.max_json_length);
            // A choice event with nothing but its finish reason, as Azure's SDK sends when it is
            // told not to record content, does not say the answer was empty.
            reading.recorded |= message
                .as_ref()
                .is_some_and(|message| !message.parts.is_empty())
                || event_carries_content(attributes, self.max_json_length);
            reading.messages.extend(message);
        }
        reading
    }

    /// The system prompt, when it is sent apart from the chat history, and whether its end is
    /// missing.
    fn system_instructions(&self) -> (String, bool) {
        self.details()
            .into_iter()
            .chain([&self.attributes])
            .filter_map(|attributes| attributes.first(SYSTEM_INSTRUCTIONS_KEYS))
            .map(|(key, value)| {
                let (value, cut_off) = value.to_structured_or_cut(key, self.max_json_length);
                let text = match value {
                    Value::String(text) => text_of_its_json(&text).unwrap_or(text),
                    list => {
                        // Gemini has them in a message, or in the parts of one.
                        let parts = list.get("parts").unwrap_or(&list);
                        joined_texts(&parts_of_content(parts, self.max_json_length), "\n\n")
                    }
                };
                (trim(&text).to_string(), cut_off)
            })
            .find(|(text, _)| !text.is_empty())
            .unwrap_or_default()
    }

    /// The chat history sent to the model.
    fn input(&self) -> Vec<LlmMessage> {
        let mut found = Reading::default();
        for place in self.readings(&PROMPT) {
            found = found.or(place);
            if found.has_content() {
                break;
            }
        }
        found.messages
    }

    fn answer(&self) -> AnswerReading {
        let mut finish_reasons = self.finish_reasons();
        let mut found = Reading::default();
        let mut reasons_of_places = Vec::new();
        for place in self.readings(&ANSWER) {
            if reasons_of_places.is_empty() {
                add_reasons_of_messages(&place.messages, &mut reasons_of_places);
            }
            if !found.has_content() {
                found = found.or(place);
            }
            // OpenInference has the text of an answer in indexed keys, and why the model stopped
            // only in the provider's own answer, which comes after them.
            let says_why = !(finish_reasons.is_empty() && reasons_of_places.is_empty());
            if says_why && found.has_content() {
                break;
            }
        }
        let Reading {
            mut messages,
            mut recorded,
            oversized,
        } = found;
        if let Some((key, value)) = self.attributes.first(RESPONSE_TOOL_CALLS_KEYS) {
            recorded = true;
            let calls = tool_calls_of(Some(&value.to_structured(key, self.max_json_length)));
            if !calls.is_empty() {
                if messages.is_empty() {
                    messages.push(LlmMessage::of("assistant", Vec::new()));
                }
                messages[0].parts.extend(calls);
            }
        }
        let output: Vec<LlmMessage> = messages.into_iter().map(with_reasoning_apart).collect();
        add_reasons_of_messages(&output, &mut finish_reasons);
        if finish_reasons.is_empty() {
            finish_reasons = reasons_of_places;
        }
        let error_type = self.attributes.first_text(ERROR_TYPE_KEYS);
        AnswerReading {
            finish_reasons,
            evaluations: self.evaluations(),
            error_type: if error_type.is_empty() {
                self.details()
                    .map(|details| details.first_text(ERROR_TYPE_KEYS))
                    .unwrap_or_default()
            } else {
                error_type
            },
            summary: oversized.map_or_else(|| summarize(&output, recorded), summarize_oversized),
            output,
        }
    }

    /// Why the model stopped, as the span says it beside the answer.
    fn finish_reasons(&self) -> Vec<String> {
        let mut reasons = Vec::new();
        for key in FINISH_REASON_KEYS {
            if let Some(value) = self.attributes.get(key) {
                add_finish_reasons(&value.to_value(), 0, &mut reasons);
            }
        }
        if let Some(value) = self
            .details()
            .and_then(|details| details.get("gen_ai.response.finish_reasons"))
        {
            add_finish_reasons(&value.to_value(), 0, &mut reasons);
        }
        reasons
    }

    fn evaluations(&self) -> Vec<LlmEvaluationResult> {
        self.events_named(&[EVALUATION_RESULT_EVENT_NAME])
            .map(|(_, attributes)| {
                let text = |key: &str| {
                    attributes
                        .get(key)
                        .map(|value| trim(&value.scalar_text()).to_string())
                        .unwrap_or_default()
                };
                let score = text("gen_ai.evaluation.score.value");
                LlmEvaluationResult {
                    name: text("gen_ai.evaluation.name"),
                    label: text("gen_ai.evaluation.score.label"),
                    score: Some(number(&score))
                        .filter(|value| !score.is_empty() && value.is_finite()),
                    explanation: text("gen_ai.evaluation.explanation"),
                }
            })
            .collect()
    }

    /// The tool that ran, with what it was asked and what it returned. A client that has no
    /// attributes for these two, as Gemini CLI, has them in the messages of the span.
    fn tool_run(&self, input: &[LlmMessage], output: &[LlmMessage]) -> Option<LlmToolRun> {
        let name = self.attributes.first_text(TOOL_NAME_KEYS);
        let mut id = self.attributes.first_text(TOOL_CALL_ID_KEYS);
        if id.is_empty() {
            id = own_call_id(
                &self.attributes.first_text(&[GEMINI_CLI_TOOL_CALL_ID_KEY]),
                &name,
            );
        }
        if name.is_empty() && id.is_empty() {
            return None;
        }
        let text = |keys: &[&str]| value_to_text(self.attributes.first_structured(keys).as_ref());
        let mut run = LlmToolRun {
            id,
            name,
            arguments: text(TOOL_CALL_ARGUMENTS_KEYS),
            result: text(TOOL_CALL_RESULT_KEYS),
            cut_off: false,
        };
        if run.arguments.is_empty() {
            let asked = input.iter().flat_map(|message| &message.parts);
            run.arguments = asked
                .filter(|part| part.part_type == LlmMessagePartType::ToolCall)
                .find_map(|part| part.arguments.clone())
                .unwrap_or_default();
        }
        if run.result.is_empty() {
            let returned = output.iter().flat_map(|message| &message.parts);
            run.result = returned
                .filter(|part| part.part_type == LlmMessagePartType::ToolResult)
                .map(|part| part.text.as_str())
                .collect::<Vec<_>>()
                .join("\n\n");
            run.cut_off = output.last().is_some_and(|message| message.cut_off);
        }
        Some(run)
    }
}

/// Adds the finish reasons a value holds: a text, several joined with commas, a list, or the
/// JSON text of one.
fn add_finish_reasons(value: &Value, depth: usize, reasons: &mut Vec<String>) {
    if depth > MAX_FINISH_REASON_DEPTH {
        return;
    }
    if let Value::Array(items) = value {
        for item in items {
            add_finish_reasons(item, depth + 1, reasons);
        }
        return;
    }
    let text = scalar_to_string(value);
    let text = trim(&text);
    if text.starts_with('[') {
        if let Some(list @ Value::Array(_)) = parse_json(text) {
            add_finish_reasons(&list, depth + 1, reasons);
            return;
        }
    }
    for piece in text.split(',') {
        if reasons.len() == MAX_FINISH_REASONS {
            return;
        }
        let reason = trim(piece).trim_matches('"').to_lowercase();
        if !reason.is_empty() && !reasons.contains(&reason) {
            reasons.push(reason);
        }
    }
}

fn add_reasons_of_messages(messages: &[LlmMessage], reasons: &mut Vec<String>) {
    for message in messages {
        add_finish_reasons(&Value::String(message.finish_reason.clone()), 0, reasons);
    }
}

/// An answer with the thinking its text opens with apart from what it says, as the conventions'
/// own reasoning parts are: a refusal after the thinking is a refusal, and thinking alone is no
/// answer. A prompt is the caller's text, whatever it holds, and is not read so.
fn with_reasoning_apart(message: LlmMessage) -> LlmMessage {
    let mut parts = Vec::with_capacity(message.parts.len());
    for part in message.parts {
        if part.part_type == LlmMessagePartType::Text {
            let reading = ModelReasoning::read(&part.text);
            if reading.had_reasoning {
                parts.push(LlmMessagePart::reasoning(reading.reasoning));
                if !trim(&reading.answer).is_empty() {
                    parts.push(LlmMessagePart::text(reading.answer));
                }
                continue;
            }
        }
        parts.push(part);
    }
    LlmMessage { parts, ..message }
}

fn summarize(output: &[LlmMessage], recorded: bool) -> AnswerSummary {
    let mut summary = AnswerSummary {
        recorded,
        // An answer whose end is missing is not known to say nothing.
        has_text: output.iter().any(|message| message.cut_off),
        ..AnswerSummary::default()
    };
    for part in output.iter().flat_map(|message| &message.parts) {
        match part.part_type {
            LlmMessagePartType::Text if !trim(&part.text).is_empty() => {
                summary.has_text = true;
                if summary.leading_text.is_empty() {
                    summary.leading_text = opening_of(&part.text);
                }
            }
            LlmMessagePartType::ToolCall => summary.has_tool_call = true,
            LlmMessagePartType::Media => summary.has_media = true,
            LlmMessagePartType::Refusal => summary.has_refusal = true,
            _ => {}
        }
    }
    summary
}

/// An answer too long to be read as JSON: it is not empty, and unless it opens a JSON list its
/// opening is the answer's.
fn summarize_oversized(text: &str) -> AnswerSummary {
    let opening = trim_start(text);
    AnswerSummary {
        recorded: true,
        has_text: true,
        leading_text: if opening.starts_with('[') {
            String::new()
        } else if opening.starts_with('{') {
            opening_of(opening)
        } else {
            opening_of(&ModelReasoning::remove_from(opening))
        },
        ..AnswerSummary::default()
    }
}

fn opening_of(text: &str) -> String {
    utf16_prefix(trim_start(text), REFUSAL_OPENING_LENGTH).to_string()
}

/// The texts among the parts, joined.
fn joined_texts(parts: &[LlmMessagePart], separator: &str) -> String {
    parts
        .iter()
        .filter(|part| part.part_type == LlmMessagePartType::Text)
        .map(|part| part.text.as_str())
        .collect::<Vec<_>>()
        .join(separator)
}

/// What a message says in words, a refusal included.
pub fn message_text(message: &LlmMessage) -> String {
    let texts: Vec<&str> = message
        .parts
        .iter()
        .filter(|part| {
            matches!(
                part.part_type,
                LlmMessagePartType::Text | LlmMessagePartType::Refusal
            )
        })
        .map(|part| part.text.as_str())
        .collect();
    trim(&texts.join("\n\n")).to_string()
}

/// The first of `fields` that is there and not null, as JavaScript's `??` picks it.
fn first_set<'v>(object: &'v Map<String, Value>, fields: &[&str]) -> Option<&'v Value> {
    fields
        .iter()
        .filter_map(|field| object.get(*field))
        .find(|value| !value.is_null())
}

/// The first of `fields` that holds a text, a number or a flag, as a text.
fn read_text(object: &Map<String, Value>, fields: &[&str]) -> String {
    fields
        .iter()
        .filter_map(|field| object.get(*field))
        .map(scalar_to_string)
        .find(|text| !text.is_empty())
        .unwrap_or_default()
}

fn normalize_role(role: &str) -> String {
    let role = trim(role).to_lowercase();
    match role.as_str() {
        "model" | "ai" | "bot" | "chatbot" | "assistant" => "assistant".to_string(),
        "human" | "user" => "user".to_string(),
        "developer" | "system" => "system".to_string(),
        "function" | "tool" | "ipython" => "tool".to_string(),
        _ => role,
    }
}

fn media_part(part_type: &str, object: &Map<String, Value>) -> LlmMessagePart {
    let mut uri = read_text(object, &["uri", "url", "file_id", "fileUri", "file_uri"]);
    if uri.is_empty() {
        uri = match object.get("image_url") {
            Some(Value::Object(image)) => read_text(image, &["url"]),
            Some(Value::String(url)) => url.clone(),
            _ => uri,
        };
    }
    // Inline data is the bytes themselves: only that there was some is kept.
    if uri.starts_with("data:") {
        uri.clear();
    }
    let mime_type = read_text(object, &["mime_type", "mimeType", "media_type"]);
    let mut modality = read_text(object, &["modality"]);
    if modality.is_empty() {
        modality = if mime_type.starts_with("image/") || part_type.contains("image") {
            "image"
        } else if mime_type.starts_with("audio/") || part_type.contains("audio") {
            "audio"
        } else if mime_type.starts_with("video/") {
            "video"
        } else {
            "file"
        }
        .to_string();
    }
    LlmMessagePart {
        modality: Some(modality),
        mime_type: (!mime_type.is_empty()).then_some(mime_type),
        uri: (!uri.is_empty()).then_some(uri),
        ..LlmMessagePart::of_type(LlmMessagePartType::Media, "")
    }
}

/// The part one element of a content or parts list is, in any provider's shape.
fn part_of(element: &Value) -> Option<LlmMessagePart> {
    let object = match element {
        Value::String(text) => return (!text.is_empty()).then(|| LlmMessagePart::text(text)),
        Value::Object(object) => object,
        _ => return None,
    };
    let part_type = read_text(object, &["type"]).to_lowercase();
    if part_type.is_empty() {
        part_without_type(object)
    } else {
        Some(part_of_type(&part_type, object))
    }
}

/// A Gemini part, which has no type, only the field that says what it is.
fn part_without_type(object: &Map<String, Value>) -> Option<LlmMessagePart> {
    let map_in = |fields: [&str; 2]| {
        fields
            .iter()
            .filter_map(|field| object.get(*field))
            .find(|value| truthy(value))
            .and_then(Value::as_object)
    };
    if let Some(Value::String(text)) = object.get("text") {
        let is_thought = object.get("thought") == Some(&Value::Bool(true));
        return Some(if is_thought {
            LlmMessagePart::reasoning(text)
        } else {
            LlmMessagePart::text(text)
        });
    }
    if let Some(call) = map_in(["functionCall", "function_call"]) {
        let name = read_text(call, &["name"]);
        return Some(LlmMessagePart::tool_call(
            own_call_id(&read_text(call, &["id"]), &name),
            name,
            value_to_text(first_set(call, &["args", "arguments"])),
        ));
    }
    if let Some(response) = map_in(["functionResponse", "function_response"]) {
        let name = read_text(response, &["name"]);
        return Some(LlmMessagePart::tool_result(
            value_to_text(response.get("response")),
            own_call_id(&read_text(response, &["id"]), &name),
            name,
        ));
    }
    let data = ["inlineData", "inline_data", "fileData"].map(|field| object.get(field));
    if data.iter().flatten().any(|value| truthy(value)) {
        let data = data.iter().flatten().find_map(|value| value.as_object());
        return Some(data.map_or_else(
            || media_part("blob", &Map::new()),
            |data| media_part("blob", data),
        ));
    }
    match object.get("content") {
        Some(Value::String(text)) => Some(LlmMessagePart::text(text)),
        _ => None,
    }
}

/// The id of a call of the tool `name`. Gemini CLI has the tool's name in front of it where the
/// model asks for the call and where the tool runs (`read_file__call-1`), and not where a later
/// call repeats either of them.
fn own_call_id(id: &str, name: &str) -> String {
    id.strip_prefix(name)
        .and_then(|rest| rest.strip_prefix("__"))
        .filter(|rest| !rest.is_empty())
        .unwrap_or(id)
        .to_string()
}

/// The part an object of a type is. One of a type that is not known keeps its JSON, so nothing a
/// customer sent silently disappears.
fn part_of_type(part_type: &str, object: &Map<String, Value>) -> LlmMessagePart {
    match part_type {
        "text" | "input_text" | "output_text" => {
            LlmMessagePart::text(read_text(object, &["content", "text"]))
        }
        "reasoning" | "thinking" => {
            LlmMessagePart::reasoning(read_text(object, &["content", "thinking", "text"]))
        }
        "redacted_thinking" => LlmMessagePart::reasoning(""),
        "refusal" => LlmMessagePart::of_type(
            LlmMessagePartType::Refusal,
            read_text(object, &["refusal", "content", "text"]),
        ),
        "tool_call" | "tool_use" | "function_call" | "server_tool_call" | "tool-call" => {
            let function = object.get("function").and_then(Value::as_object);
            let name = read_text(object, &["name", "toolName"]);
            LlmMessagePart::tool_call(
                read_text(object, &["id", "call_id", "toolCallId"]),
                match function {
                    Some(function) if name.is_empty() => read_text(function, &["name"]),
                    _ => name,
                },
                value_to_text(
                    first_set(object, &["arguments", "input", "args", "server_tool_call"])
                        .or_else(|| function?.get("arguments")),
                ),
            )
        }
        "tool_call_response"
        | "tool_result"
        | "function_call_output"
        | "server_tool_call_response"
        | "tool-result" => {
            let response = first_set(
                object,
                &[
                    "response",
                    "content",
                    "output",
                    "result",
                    "server_tool_call_response",
                ],
            );
            LlmMessagePart::tool_result(
                match response {
                    Some(Value::Array(items)) => text_of_items(items),
                    other => value_to_text(other),
                },
                read_text(object, &["id", "tool_use_id", "call_id", "toolCallId"]),
                read_text(object, &["name", "toolName"]),
            )
        }
        "compaction" => {
            LlmMessagePart::of_type(LlmMessagePartType::Other, read_text(object, &["content"]))
        }
        media if MEDIA_PART_TYPES.contains(&media) => media_part(media, object),
        _ => LlmMessagePart::of_type(
            LlmMessagePartType::Other,
            serde_json::to_string_pretty(object).unwrap_or_default(),
        ),
    }
}

/// The texts in a list of parts, one a line.
fn text_of_items(items: &[Value]) -> String {
    let parts: Vec<LlmMessagePart> = items.iter().filter_map(part_of).collect();
    joined_texts(&parts, "\n")
}

/// The parts of a message's content: a text, a list of parts, the JSON text of one, as
/// OpenLLMetry writes a prompt with pictures, or a single part.
fn parts_of_content(content: &Value, max_json_length: usize) -> Vec<LlmMessagePart> {
    match content {
        Value::Null => Vec::new(),
        Value::String(text) => {
            let trimmed = trim(text);
            if trimmed.starts_with('[') && !is_longer_than(trimmed, max_json_length) {
                if let Some(Value::Array(items)) = parse_json(trimmed) {
                    let is_a_part = |item: &Value| item.get("type").is_some_and(Value::is_string);
                    if !items.is_empty() && items.iter().all(is_a_part) {
                        return items.iter().filter_map(part_of).collect();
                    }
                }
            }
            (!text.is_empty())
                .then(|| LlmMessagePart::text(text))
                .into_iter()
                .collect()
        }
        Value::Array(items) => items.iter().filter_map(part_of).collect(),
        Value::Object(_) => {
            vec![part_of(content)
                .unwrap_or_else(|| LlmMessagePart::text(value_to_text(Some(content))))]
        }
        scalar => vec![LlmMessagePart::text(scalar_to_string(scalar))],
    }
}

/// The calls in a list of tool calls, as OpenAI and the Vercel AI SDK write one.
fn tool_calls_of(list: Option<&Value>) -> Vec<LlmMessagePart> {
    let Some(Value::Array(calls)) = list else {
        return Vec::new();
    };
    calls
        .iter()
        .filter_map(Value::as_object)
        .map(|call| {
            let function = call.get("function").and_then(Value::as_object);
            let name = function
                .map(|function| read_text(function, &["name"]))
                .unwrap_or_default();
            LlmMessagePart::tool_call(
                read_text(call, &["id", "toolCallId", "tool_call_id"]),
                if name.is_empty() {
                    read_text(call, &["name", "toolName"])
                } else {
                    name
                },
                value_to_text(
                    function
                        .and_then(|function| first_set(function, &["arguments"]))
                        .or_else(|| first_set(call, &["arguments", "args", "input"])),
                ),
            )
        })
        .collect()
}

/// The fields of a message and the name of its type. LangChain writes a message with its class,
/// and the fields a level deeper: `{"lc": 1, "id": [.., "HumanMessage"], "kwargs": {..}}`.
fn fields_and_type(object: &Map<String, Value>) -> (&Map<String, Value>, &str) {
    if let (true, Some(Value::Object(fields))) = (object.contains_key("lc"), object.get("kwargs")) {
        let class = object.get("id").and_then(Value::as_array);
        let class = class.and_then(|path| path.last()?.as_str());
        return (fields, class.unwrap_or_default());
    }
    let type_name = object.get("type").and_then(Value::as_str);
    (object, type_name.unwrap_or_default())
}

/// Whose message one of LangChain's is: it has a type (`human`) or a class (`AIMessageChunk`)
/// in place of a role.
fn role_of_type(name: &str) -> &'static str {
    match name.split("Message").next().unwrap_or_default() {
        "human" | "Human" => "user",
        "ai" | "AI" => "assistant",
        "system" | "System" => "system",
        "tool" | "Tool" | "function" | "Function" => "tool",
        _ => "",
    }
}

/// Why the model stopped, as an answer says it, or what LangChain keeps with one of the
/// provider's own.
fn finish_reason_of(answer: &Map<String, Value>) -> String {
    let kept = ["generation_info", "response_metadata"].map(|field| answer.get(field));
    iter::once(answer)
        .chain(kept.into_iter().filter_map(|info| info?.as_object()))
        .map(|fields| read_text(fields, &["finish_reason", "finishReason", "stop_reason"]))
        .find(|reason| !reason.is_empty())
        .unwrap_or_default()
        .to_lowercase()
}

/// A call of a tool as Gemini CLI writes down what it asks of the tool (`{callId, name, args}`),
/// and with it what the tool returned once it has run (`{request, response: {responseParts}}`).
fn message_of_tool_call(object: &Map<String, Value>) -> Option<LlmMessage> {
    let is_request = |object: &Map<String, Value>| {
        ["callId", "name", "args"]
            .iter()
            .all(|field| object.contains_key(*field))
    };
    if is_request(object) {
        let name = read_text(object, &["name"]);
        let asked = LlmMessagePart::tool_call(
            own_call_id(&read_text(object, &["callId"]), &name),
            name,
            value_to_text(object.get("args")),
        );
        return Some(LlmMessage::of("assistant", vec![asked]));
    }
    object
        .get("request")?
        .as_object()
        .filter(|request| is_request(request))?;
    let returned = object
        .get("response")
        .and_then(|response| response.get("responseParts")?.as_array());
    let parts = returned.into_iter().flatten().filter_map(part_of).collect();
    Some(LlmMessage::of("tool", parts))
}

/// One message in any provider's shape; nothing when it carries nothing to show.
fn normalize_message(raw: &Value, max_json_length: usize) -> Option<LlmMessage> {
    match raw {
        Value::String(text) => {
            (!text.is_empty()).then(|| LlmMessage::of("", vec![LlmMessagePart::text(text)]))
        }
        Value::Object(object) => read_message(object, max_json_length).without_blank_texts(),
        _ => None,
    }
}

/// The message an object is, a blank text in it included.
fn read_message(object: &Map<String, Value>, max_json_length: usize) -> LlmMessage {
    if let Some(message) = message_of_tool_call(object) {
        return message;
    }
    let (object, type_name) = fields_and_type(object);
    let mut role = normalize_role(&read_text(object, &["role", "author", "speaker"]));
    if role.is_empty() && object.contains_key("content") {
        role = role_of_type(type_name).to_string();
    }
    let mut parts: Vec<LlmMessagePart> = match object.get("parts") {
        Some(Value::Array(items)) => items.iter().filter_map(part_of).collect(),
        _ => Vec::new(),
    };
    if let Some(content) = first_set(object, &["content"]) {
        parts.extend(parts_of_content(content, max_json_length));
    } else if let (true, Some(Value::String(text))) = (parts.is_empty(), object.get("text")) {
        parts.push(LlmMessagePart::text(text));
    }

    parts.extend(tool_calls_of(object.get("tool_calls")));
    parts.extend(tool_calls_of(object.get("toolCalls")));
    if let Some(call @ Value::Object(_)) = object.get("function_call") {
        parts.extend(tool_calls_of(Some(&json!([{ "function": call }]))));
    }
    if let Some(Value::String(refusal)) = object.get("refusal") {
        if !refusal.is_empty() {
            parts.push(LlmMessagePart::of_type(
                LlmMessagePartType::Refusal,
                refusal,
            ));
        }
    }

    let mut name = read_text(object, &["name"]);
    if role == "tool" {
        // It answers a call: its text is the tool's result, and its name the tool's.
        let id = read_text(object, &["tool_call_id", "toolCallId", "id"]);
        for part in &mut parts {
            if part.part_type == LlmMessagePartType::Text {
                let result = std::mem::take(&mut part.text);
                *part = LlmMessagePart::tool_result(result, id.clone(), name.clone());
            }
        }
        name.clear();
    }
    LlmMessage {
        role,
        name,
        parts,
        finish_reason: finish_reason_of(object),
        cut_off: false,
    }
}

/// The items of a list. LangChain has the messages of a prompt, and the answers to it, in a list
/// of their own in the list.
fn items_of(list: &[Value]) -> impl Iterator<Item = &Value> {
    list.iter().flat_map(|item| match item {
        Value::Array(items) if items.iter().all(Value::is_object) => items.as_slice(),
        single => std::slice::from_ref(single),
    })
}

/// The answers in the list of `gen_ai.output.messages`. An answer there says why it ended. What
/// does not is a piece of one, as Gemini CLI lists the stream of an answer, and the model's next
/// message goes on with it.
fn answers_in(list: &Value, default_role: &str, max_json_length: usize) -> Vec<LlmMessage> {
    let Value::Array(items) = list else {
        return normalize_messages(list, default_role, max_json_length);
    };
    let is_of_the_model = |message: &LlmMessage| {
        let role = if message.role.is_empty() {
            default_role
        } else {
            &message.role
        };
        role == "assistant"
    };
    let mut answers: Vec<LlmMessage> = Vec::new();
    for item in items_of(items) {
        // A blank text is part of an answer that goes on after it.
        let message = match item {
            Value::Object(object) => Some(read_message(object, max_json_length)),
            other => normalize_message(other, max_json_length),
        };
        let Some(message) = message else {
            continue;
        };
        match answers.last_mut() {
            Some(answer)
                if answer.finish_reason.is_empty()
                    && is_of_the_model(answer)
                    && is_of_the_model(&message) =>
            {
                answer.go_on_with(message);
            }
            _ => answers.push(message),
        }
    }
    answers
        .into_iter()
        .filter_map(LlmMessage::without_blank_texts)
        .map(|answer| answer.or_role(default_role))
        .collect()
}

/// Gives the last message of a list that was cut off the role the cut may have taken from it: the
/// one it has the beginning of or, in a chat, the one whose turn it is after the message before.
fn complete_last_role(list: &mut Value, default_role: &str) {
    let Some((last, before)) = list.as_array_mut().and_then(|items| items.split_last_mut()) else {
        return;
    };
    // The type of an item can say whose it is.
    let Some(last) = last
        .as_object_mut()
        .filter(|last| !last.contains_key("type"))
    else {
        return;
    };
    let begun = read_text(last, &["role"]);
    let role = if !begun.is_empty() {
        ROLES.iter().copied().find(|role| role.starts_with(&begun))
    } else if default_role == "user" {
        let role_before = before
            .last()
            .and_then(Value::as_object)
            .map(|message| normalize_role(&read_text(message, &["role"])));
        match role_before.as_deref() {
            Some("user" | "tool") => Some("assistant"),
            Some("assistant") => Some("user"),
            _ => None,
        }
    } else {
        None
    };
    if let Some(role) = role {
        last.insert("role".into(), role.into());
    }
}

/// The text that a text is the JSON of, quotes and all.
fn text_of_its_json(text: &str) -> Option<String> {
    let text = trim(text);
    match text.starts_with('"').then(|| parse_json(text)).flatten()? {
        Value::String(text) => Some(text),
        _ => None,
    }
}

/// The messages in a text that is the JSON of some, whole or cut off; none in any other text.
pub fn messages_in_json(text: &str) -> Vec<LlmMessage> {
    let (list, _) =
        AttributeValue::Text(text).to_structured_or_cut(PROMPT.key, LLM_MESSAGE_MAX_JSON_LENGTH);
    match list {
        Value::String(_) => Vec::new(),
        list => normalize_messages(&list, "user", LLM_MESSAGE_MAX_JSON_LENGTH),
    }
}

/// The messages in any container: a list of them, a provider's response, an object with a list
/// (OpenInference's `input.value`), one message, or plain text. A message that names no role has
/// `default_role`.
fn normalize_messages(raw: &Value, default_role: &str, max_json_length: usize) -> Vec<LlmMessage> {
    let text_message = |text: &str| {
        vec![LlmMessage::of(
            default_role,
            vec![LlmMessagePart::text(text)],
        )]
    };
    let message_of = |raw: &Value| {
        normalize_message(raw, max_json_length).map(|message| message.or_role(default_role))
    };
    let object = match raw {
        Value::String(text) if !trim(text).is_empty() => return text_message(text),
        Value::Array(items) => return items_of(items).filter_map(message_of).collect(),
        Value::Object(object) => object,
        _ => return Vec::new(),
    };
    for field in ["messages", "prompts"] {
        if let Some(Value::Array(items)) = object.get(field) {
            return items_of(items).filter_map(message_of).collect();
        }
    }
    // An OpenAI chat response.
    if let Some(Value::Array(choices)) = object.get("choices") {
        return choices
            .iter()
            .filter_map(Value::as_object)
            .filter_map(|choice| {
                let message = match first_set(choice, &["message", "delta"]) {
                    Some(message) => message_of(message),
                    None => match choice.get("text") {
                        Some(Value::String(text)) => {
                            message_of(&json!({ "role": "assistant", "content": text }))
                        }
                        _ => None,
                    },
                }?;
                Some(message.or_finish_reason(&read_text(choice, &["finish_reason"])))
            })
            .collect();
    }
    // What LangChain has of a model's answers.
    if let Some(Value::Array(generations)) = object.get("generations") {
        return items_of(generations)
            .filter_map(Value::as_object)
            .filter_map(|generation| {
                let message = generation.get("message").and_then(message_of);
                let message = message.or_else(|| {
                    let text = generation.get("text")?;
                    message_of(&json!({ "role": "assistant", "content": text }))
                })?;
                Some(message.or_finish_reason(&finish_reason_of(generation)))
            })
            .collect();
    }
    // A Gemini response.
    if let Some(Value::Array(candidates)) = object.get("candidates") {
        return candidates
            .iter()
            .filter_map(Value::as_object)
            .filter_map(|candidate| {
                let message = message_of(candidate.get("content")?)?;
                Some(message.or_finish_reason(&read_text(candidate, &["finishReason"])))
            })
            .collect();
    }
    // An answer of OpenAI's Responses API: its items are the parts of one message.
    if let Some(Value::Array(items)) = object.get("output") {
        let parts: Vec<LlmMessagePart> = items
            .iter()
            .flat_map(|item| parts_of_response_item(item, max_json_length))
            .collect();
        return if parts.is_empty() {
            Vec::new()
        } else {
            vec![LlmMessage::of(default_role, parts)]
        };
    }
    // An Anthropic response, or any single message.
    if ["role", "content", "parts", "tool_calls"]
        .iter()
        .any(|field| object.contains_key(*field))
        || message_of_tool_call(object).is_some()
    {
        return message_of(raw).into_iter().collect();
    }
    // What a chain was given or returned: the first field that holds text, else its JSON.
    let text = [
        "output", "answer", "response", "result", "text", "input", "question", "query", "prompt",
    ]
    .iter()
    .filter_map(|field| object.get(*field).and_then(Value::as_str))
    .find(|text| !trim(text).is_empty());
    match text {
        Some(text) => text_message(text),
        None if object.is_empty() => Vec::new(),
        None => text_message(&value_to_text(Some(raw))),
    }
}

/// The parts one item of a Responses API answer holds.
fn parts_of_response_item(item: &Value, max_json_length: usize) -> Vec<LlmMessagePart> {
    if item.get("role").is_some_and(Value::is_string) {
        return normalize_message(item, max_json_length)
            .map(|message| message.parts)
            .unwrap_or_default();
    }
    if item.get("type").and_then(Value::as_str) == Some("reasoning") {
        return vec![LlmMessagePart::reasoning(match item.get("summary") {
            Some(Value::Array(items)) => text_of_items(items),
            other => value_to_text(other),
        })];
    }
    part_of(item).into_iter().collect()
}

/// The fields of one indexed message, or of one tool call or part in it.
type Fields<'m> = BTreeMap<&'m str, AttributeValue<'m>>;

fn text_field(fields: &Fields<'_>, field: &str) -> String {
    fields
        .get(field)
        .map(|value| value.scalar_text())
        .unwrap_or_default()
}

/// The messages under one convention's indexed keys, in the order of their index; nothing when
/// the span has none there.
fn read_indexed_messages(
    attributes: &AttributeReader<'_>,
    convention: &IndexedConvention,
    max_json_length: usize,
) -> Option<Vec<LlmMessage>> {
    let mut messages: BTreeMap<u64, Fields<'_>> = BTreeMap::new();
    for (rest, value) in attributes.below(convention.prefix) {
        let Some((index, field)) = rest.split_once('.') else {
            continue;
        };
        // Only as JavaScript writes a number: `01` is no index.
        let Some(number) = index
            .parse::<u64>()
            .ok()
            .filter(|number| number.to_string() == index)
        else {
            continue;
        };
        messages.entry(number).or_default().insert(field, value);
    }
    if messages.is_empty() {
        return None;
    }
    Some(
        messages
            .values()
            .filter_map(|fields| {
                let message = match convention.style {
                    IndexedStyle::OpenLlmetry => open_llmetry_message(fields),
                    IndexedStyle::OpenInference => open_inference_message(fields),
                };
                normalize_message(&Value::Object(message), max_json_length)
            })
            .collect(),
    )
}

/// The fields below `{prefix}{index}.`, by their index.
fn indexed_below<'m>(fields: &Fields<'m>, prefix: &str) -> BTreeMap<u64, Fields<'m>> {
    let mut indexed: BTreeMap<u64, Fields<'m>> = BTreeMap::new();
    for (key, value) in fields {
        let Some((index, field)) = key
            .strip_prefix(prefix)
            .and_then(|rest| rest.split_once('.'))
        else {
            continue;
        };
        let number = number(index);
        if !index.is_empty() && number >= 0.0 && number.fract() == 0.0 {
            indexed
                .entry(number as u64)
                .or_default()
                .insert(field, *value);
        }
    }
    indexed
}

fn tool_call_object(call: &Fields<'_>, id: &str, name: &str, arguments: &str) -> Value {
    let mut object = Map::new();
    object.insert("id".into(), text_field(call, id).into());
    object.insert("name".into(), text_field(call, name).into());
    if let Some(value) = call.get(arguments) {
        object.insert("arguments".into(), value.to_value());
    }
    Value::Object(object)
}

fn open_llmetry_message(fields: &Fields<'_>) -> Map<String, Value> {
    let tool_calls = indexed_below(fields, "tool_calls.")
        .values()
        .map(|call| tool_call_object(call, "id", "name", "arguments"))
        .collect();
    let mut message = Map::new();
    message.insert("tool_calls".into(), Value::Array(tool_calls));
    for field in ["role", "tool_call_id", "finish_reason"] {
        message.insert(field.into(), text_field(fields, field).into());
    }
    for field in ["content", "refusal"] {
        if let Some(value) = fields.get(field) {
            message.insert(field.into(), value.to_value());
        }
    }
    message
}

fn open_inference_message(fields: &Fields<'_>) -> Map<String, Value> {
    let mut content: Vec<Value> = fields
        .get("message.content")
        .map(|value| value.to_value())
        .into_iter()
        .collect();
    for part in indexed_below(fields, "message.contents.").values() {
        let is_image = text_field(part, "message_content.type").to_lowercase() == "image";
        content.push(if is_image {
            json!({ "type": "image", "url": text_field(part, "message_content.image.image.url") })
        } else {
            json!({ "type": "text", "text": text_field(part, "message_content.text") })
        });
    }
    let tool_calls = indexed_below(fields, "message.tool_calls.")
        .values()
        .map(|call| {
            tool_call_object(
                call,
                "tool_call.id",
                "tool_call.function.name",
                "tool_call.function.arguments",
            )
        })
        .collect();
    let mut message = Map::new();
    message.insert("tool_calls".into(), Value::Array(tool_calls));
    for field in ["role", "name", "tool_call_id"] {
        let text = text_field(fields, &format!("message.{field}"));
        message.insert(field.into(), text.into());
    }
    if let [text @ Value::String(_)] = content.as_slice() {
        message.insert("content".into(), text.clone());
    } else if !content.is_empty() {
        message.insert("content".into(), Value::Array(content));
    }
    message
}

/// Whether a message event carries its message: a content, a tool call or a refusal, among its
/// attributes or in its JSON. An empty content is still a recorded one.
fn event_carries_content(attributes: &AttributeReader<'_>, max_json_length: usize) -> bool {
    let has = |key: &str| {
        attributes.get(key).is_some() || !attributes.below(&format!("{key}.")).is_empty()
    };
    if CONTENT_FIELDS
        .iter()
        .any(|field| has(field) || has(&format!("message.{field}")))
    {
        return true;
    }
    let Some(event) = event_content(attributes, max_json_length) else {
        return false;
    };
    let message = event.get("message").and_then(Value::as_object);
    first_set(message.unwrap_or(&event), &CONTENT_FIELDS).is_some()
}

/// The JSON an event keeps its whole message in.
fn event_content(
    attributes: &AttributeReader<'_>,
    max_json_length: usize,
) -> Option<Map<String, Value>> {
    let value = attributes.get(EVENT_CONTENT_KEY)?;
    match value.to_structured(EVENT_CONTENT_KEY, max_json_length) {
        Value::Object(event) => Some(event),
        _ => None,
    }
}

/// The message an event carries: in its attributes, below `message.` in them, or in its JSON.
fn message_of_event(
    attributes: &AttributeReader<'_>,
    default_role: &str,
    max_json_length: usize,
) -> Option<LlmMessage> {
    let nested: Map<String, Value> = attributes
        .below("message.")
        .into_iter()
        .map(|(field, value)| (field.to_string(), value.to_value()))
        .collect();
    let mut message = match unprefix(Value::Object(nested), "message", 0) {
        Value::Object(message) => message,
        _ => Map::new(),
    };
    for field in [
        "content",
        "role",
        "tool_calls",
        "id",
        "tool_call_id",
        "name",
        "refusal",
    ] {
        if let Some(value) = attributes.get(field) {
            message
                .entry(field)
                .or_insert_with(|| value.to_structured(field, max_json_length));
        }
    }
    // What the JSON says fills only what the attributes leave out.
    if let Some(mut event) = event_content(attributes, max_json_length) {
        if let Some(Value::Object(inner)) = event.remove("message") {
            let finish_reason = event.remove("finish_reason");
            event = inner;
            if let Some(reason) = finish_reason {
                event.entry("finish_reason").or_insert(reason);
            }
        }
        for (field, value) in event {
            message.entry(field).or_insert(value);
        }
    }
    if let Some(content) = message.get_mut("content") {
        if let Value::String(text) = content {
            *content = AttributeValue::Text(text).to_structured("content", max_json_length);
        }
    }
    if read_text(&message, &["role"]).is_empty() {
        message.insert("role".into(), default_role.into());
    }
    let message = normalize_message(&Value::Object(message), max_json_length)?;
    let finish_reason = attributes
        .get("finish_reason")
        .map(|value| value.scalar_text())
        .unwrap_or_default();
    let message = message.or_role(default_role);
    Some(message.or_finish_reason(&finish_reason))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kind_and_text(element: Value) -> Option<(LlmMessagePartType, String)> {
        part_of(&element).map(|part| (part.part_type, part.text))
    }

    #[test]
    fn roles_have_one_name_whichever_provider_writes_them() {
        for (written, role) in [
            ("MODEL", "assistant"),
            ("human", "user"),
            ("developer", "system"),
            ("ipython", "tool"),
            ("custom", "custom"),
        ] {
            assert_eq!(normalize_role(written), role);
        }
    }

    #[test]
    fn a_part_is_read_in_every_providers_shape() {
        use LlmMessagePartType::{Media, Other, Reasoning, Refusal, Text, ToolCall, ToolResult};

        // Gemini's parts, which have no type.
        for nothing in [json!(""), json!(123), json!({})] {
            assert_eq!(part_of(&nothing), None);
        }
        for (element, part_type, text) in [
            (json!({ "text": "hmm", "thought": true }), Reasoning, "hmm"),
            (json!({ "text": "hello" }), Text, "hello"),
            (json!({ "content": "plain" }), Text, "plain"),
            // Parts of a type.
            (json!({ "type": "output_text", "text": "hi" }), Text, "hi"),
            (
                json!({ "type": "thinking", "thinking": "plan" }),
                Reasoning,
                "plan",
            ),
            (json!({ "type": "redacted_thinking" }), Reasoning, ""),
            (
                json!({ "type": "refusal", "refusal": "cannot comply" }),
                Refusal,
                "cannot comply",
            ),
            (
                json!({ "type": "compaction", "content": "summary" }),
                Other,
                "summary",
            ),
            (
                json!({
                    "type": "tool_result",
                    "tool_use_id": "c1",
                    "content": [
                        { "type": "text", "text": "line1" },
                        { "type": "text", "text": "line2" }
                    ]
                }),
                ToolResult,
                "line1\nline2",
            ),
            (
                json!({ "type": "mystery_block", "x": 1 }),
                Other,
                "{\n  \"type\": \"mystery_block\",\n  \"x\": 1\n}",
            ),
        ] {
            assert_eq!(
                kind_and_text(element),
                Some((part_type, text.to_string())),
                "{part_type:?} {text}"
            );
        }

        for (element, tool) in [
            (
                json!({ "functionCall": { "id": "fc1", "name": "weather", "args": { "city": "NYC" } } }),
                "weather",
            ),
            (
                json!({
                    "type": "tool_call",
                    "call_id": "c1",
                    "function": { "name": "search", "arguments": "{\"q\":\"rust\"}" }
                }),
                "search",
            ),
        ] {
            let part = part_of(&element);
            assert_eq!(
                part.map(|part| (part.part_type, part.tool_name)),
                Some((ToolCall, Some(tool.to_string())))
            );
        }
        let response = json!({
            "functionResponse": { "id": "fc1", "name": "weather", "response": { "temp": 20 } }
        });
        assert_eq!(
            part_of(&response).map(|part| part.part_type),
            Some(ToolResult)
        );

        for (element, modality, uri) in [
            (
                json!({ "inlineData": { "mimeType": "audio/wav", "uri": "https://cdn.example/a.wav" } }),
                "audio",
                Some("https://cdn.example/a.wav"),
            ),
            (
                json!({ "type": "image_url", "image_url": { "url": "https://img.example/1.png" } }),
                "image",
                Some("https://img.example/1.png"),
            ),
            // The bytes themselves are not copied out.
            (
                json!({ "type": "image", "image_url": "data:image/png;base64,AAA" }),
                "image",
                None,
            ),
            (
                json!({ "type": "video", "mime_type": "video/mp4", "uri": "https://cdn/v.mp4" }),
                "video",
                Some("https://cdn/v.mp4"),
            ),
            (
                json!({ "type": "document", "file_id": "f1" }),
                "file",
                Some("f1"),
            ),
        ] {
            assert_eq!(
                part_of(&element).map(|part| (part.part_type, part.modality, part.uri)),
                Some((
                    Media,
                    Some(modality.to_string()),
                    uri.map(ToString::to_string)
                ))
            );
        }
    }

    #[test]
    fn a_content_is_a_text_a_list_of_parts_or_the_json_of_one() {
        let typed_parts =
            json!(r#"[{"type":"text","text":"a"},{"type":"refusal","refusal":"no"}]"#);
        assert_eq!(parts_of_content(&typed_parts, 4096).len(), 2);
        assert!(parts_of_content(&Value::Null, 4096).is_empty());
        assert!(parts_of_content(&json!(""), 4096).is_empty());
        assert_eq!(parts_of_content(&json!({"foo": "bar"}), 4096).len(), 1);
        assert_eq!(parts_of_content(&json!(123), 4096)[0].text, "123");
        // Longer than what is read as JSON: a text.
        assert_eq!(parts_of_content(&typed_parts, 16).len(), 1);
    }

    #[test]
    fn a_message_holds_its_tool_calls_its_refusal_and_the_result_of_a_tool() {
        let calls = json!(["skip", { "id": "t1", "toolName": "calc", "args": { "x": 1 } }]);
        assert_eq!(tool_calls_of(Some(&calls)).len(), 1);
        assert!(normalize_message(&json!("hello"), 4096).is_some());
        assert!(normalize_message(&json!(""), 4096).is_none());
        assert!(normalize_message(&json!({}), 4096).is_none());
        let message = normalize_message(
            &json!({
                "role": "tool",
                "name": "calc",
                "tool_call_id": "t1",
                "content": "42",
                "function_call": { "name": "f", "arguments": "{}" },
                "refusal": "nope"
            }),
            4096,
        );
        assert_eq!(
            message.map(|message| {
                let parts: Vec<LlmMessagePartType> =
                    message.parts.iter().map(|part| part.part_type).collect();
                (message.role, parts)
            }),
            Some((
                "tool".to_string(),
                vec![
                    LlmMessagePartType::ToolResult,
                    LlmMessagePartType::ToolCall,
                    LlmMessagePartType::Refusal,
                ]
            ))
        );
    }

    #[test]
    fn messages_are_read_out_of_every_container() {
        let count = |raw: Value, role: &str| normalize_messages(&raw, role, 4096).len();
        assert_eq!(count(Value::Null, "user"), 0);
        assert_eq!(count(json!("   "), "user"), 0);
        assert_eq!(count(json!("hi"), "user"), 1);
        assert_eq!(
            count(json!({ "messages": [{ "content": "q" }] }), "user"),
            1
        );
        let choices = json!({
            "choices": [
                "skip",
                { "message": { "content": "a1" }, "finish_reason": "STOP" },
                { "delta": { "content": "a2" } },
                { "text": "a3", "finish_reason": "length" }
            ]
        });
        assert_eq!(count(choices, "assistant"), 3);
        let candidates = normalize_messages(
            &json!({
                "candidates": [
                    "skip",
                    { "content": { "parts": [{ "text": "gemini" }] }, "finishReason": "STOP" }
                ]
            }),
            "assistant",
            4096,
        );
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].finish_reason, "stop");
        let responses_api = normalize_messages(
            &json!({
                "output": [
                    { "type": "reasoning", "summary": [{ "type": "text", "text": "thought" }] },
                    { "role": "assistant", "content": "done" },
                    { "type": "text", "text": "extra" }
                ]
            }),
            "assistant",
            4096,
        );
        assert_eq!(responses_api.len(), 1);
        assert_eq!(responses_api[0].parts.len(), 3);
        assert_eq!(
            count(json!({ "role": "user", "content": "single" }), "user"),
            1
        );
        assert_eq!(
            normalize_messages(&json!({ "answer": "direct" }), "assistant", 4096)[0].parts[0].text,
            "direct"
        );
        assert_eq!(count(json!({ "custom_k": 99 }), "assistant"), 1);
        assert_eq!(count(json!({}), "assistant"), 0);
    }

    #[test]
    fn a_call_is_read_from_indexed_keys_and_from_its_events() {
        // OpenLLMetry: indexed prompts and answers with tool calls and a refusal.
        let attributes = json!({
            "gen_ai.system_instructions": [{ "type": "text", "text": "Be concise." }],
            "gen_ai.prompt.0.role": "user",
            "gen_ai.prompt.0.content": "What is 2+2?",
            "gen_ai.prompt.bad.content": "ignored",
            "gen_ai.prompt.01.content": "leading-zero-ignored",
            "gen_ai.completion.0.role": "assistant",
            "gen_ai.completion.0.content": "<think>add</think> 4",
            "gen_ai.completion.0.tool_calls.0.id": "tc-1",
            "gen_ai.completion.0.tool_calls.0.name": "add",
            "gen_ai.completion.0.tool_calls.0.arguments": "{\"a\":2,\"b\":2}",
            "gen_ai.completion.0.refusal": "none",
            "gen_ai.completion.0.finish_reason": "tool_calls",
            "ai.response.toolCalls": r#"[{"id":"tc-2","name":"verify","args":{"x":4}}]"#,
            "gen_ai.response.finish_reasons": r#"["stop","tool_calls"]"#,
            "gen_ai.tool.name": "add",
            "gen_ai.tool.call.id": "tc-1",
            "gen_ai.tool.call.arguments": "{\"a\":2,\"b\":2}",
            "gen_ai.tool.call.result": "4"
        });
        let evaluation = json!({
            "name": EVALUATION_RESULT_EVENT_NAME,
            "attributes": {
                "gen_ai.evaluation.name": "accuracy",
                "gen_ai.evaluation.score.value": "0.95",
                "gen_ai.evaluation.score.label": "pass",
                "gen_ai.evaluation.explanation": "correct"
            }
        });
        let call = read_call_content(Some(&attributes), &[evaluation]);
        assert_eq!(call.system_instructions, "Be concise.");
        assert_eq!(call.input.len(), 1);
        assert_eq!(call.output.len(), 1);
        let answer = &call.output[0].parts;
        assert!(answer
            .iter()
            .any(|part| part.part_type == LlmMessagePartType::Reasoning));
        assert!(answer
            .iter()
            .any(|part| part.tool_call_id.as_deref() == Some("tc-2")));
        assert_eq!(call.finish_reasons, vec!["stop", "tool_calls"]);
        assert_eq!(
            call.tool,
            Some(LlmToolRun {
                id: "tc-1".to_string(),
                name: "add".to_string(),
                arguments: r#"{"a":2,"b":2}"#.to_string(),
                result: "4".to_string(),
                cut_off: false,
            })
        );
        assert_eq!(call.evaluations.len(), 1);
        assert_eq!(call.evaluations[0].score, Some(0.95));
        assert!(!message_text(&call.output[0]).is_empty());

        // OpenInference: indexed messages with several contents and a tool call.
        let attributes = json!({
            "llm.input_messages.0.message.role": "user",
            "llm.input_messages.0.message.name": "alice",
            "llm.input_messages.0.message.content": "Look at this",
            "llm.input_messages.0.message.contents.0.message_content.type": "image",
            "llm.input_messages.0.message.contents.0.message_content.image.image.url": "https://img/a.png",
            "llm.input_messages.0.message.contents.1.message_content.type": "text",
            "llm.input_messages.0.message.contents.1.message_content.text": "caption",
            "llm.output_messages.0.message.role": "assistant",
            "llm.output_messages.0.message.tool_calls.0.tool_call.id": "oi-1",
            "llm.output_messages.0.message.tool_calls.0.tool_call.function.name": "describe",
            "llm.output_messages.0.message.tool_calls.0.tool_call.function.arguments": "{}"
        });
        let call = read_call_content(Some(&attributes), &[]);
        assert_eq!(call.input.len(), 1);
        assert_eq!(call.output.len(), 1);

        // One event that carries the whole call.
        let details = json!({
            "name": LLM_INFERENCE_DETAILS_EVENT_NAME,
            "attributes": {
                "gen_ai.system_instructions": "System from details",
                "gen_ai.input.messages": [{ "role": "user", "content": "Details Q" }],
                "gen_ai.output.messages": [{ "role": "assistant", "content": "Details A" }],
                "gen_ai.response.finish_reasons": ["stop"],
                "error.type": "RateLimitError"
            }
        });
        let call = read_call_content(None, &[details]);
        assert_eq!(call.system_instructions, "System from details");
        assert_eq!(call.error_type, "RateLimitError");
        assert_eq!(call.input.len(), 1);
        assert_eq!(call.output.len(), 1);

        // One event a message.
        let prompt = json!({
            "name": "gen_ai.user.message",
            "attributes": { "message.content": "Event user Q" }
        });
        let choice = json!({
            "name": "gen_ai.choice",
            "attributes": {
                "gen_ai.event.content": r#"{"message":{"role":"assistant","content":"Event A"},"finish_reason":"stop"}"#
            }
        });
        let call = read_call_content(None, &[prompt, choice]);
        assert_eq!(call.input.len(), 1);
        assert_eq!(call.output.len(), 1);
        assert_eq!(call.finish_reasons, vec!["stop"]);
    }
}
