//! A company AI tool's chat turns as OpenTelemetry GenAI spans (Node's `LlmChatSpanPayload`).
//!
//! Each turn - what a person said since the AI last answered, and its answer - becomes one AI
//! call in OTLP/JSON, exactly as an instrumented app would send it: `chat <model>`,
//! `gen_ai.conversation.id` for the chat, `user.email` and `user.id` for the person, and the
//! messages in `gen_ai.input.messages` / `gen_ai.output.messages` in the GenAI conventions'
//! parts shape. The payload then goes through the same trace ingest as any app's spans (drop
//! filters, scrub rules, pipelines, retention), so the Conversations, Calls and Usage tabs read
//! it like any other AI call.
//!
//! Ids are derived from the connection and the tool's own message ids, so a turn read twice is
//! the same span (the read skips the ones already stored).
//!
//! With "Keep what was written" off, the messages, the chat's title and its link are left out:
//! the calls still say who asked, when, which model and in which app.

use serde::Serialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use super::chats::{ChatMessage, ChatPartKind, ChatRole, ChatTurn};
use super::writer::{LLM_CONNECTION_ID_ATTRIBUTE, LLM_CONNECTION_NAME_ATTRIBUTE};

/// The longest text kept for one part of a message (`LLM_CHAT_MAX_PART_LENGTH`), in UTF-16
/// units as JavaScript counts them.
pub const LLM_CHAT_MAX_PART_LENGTH: usize = 20_000;
/// The longest text kept for one call's messages (`LLM_CHAT_MAX_MESSAGES_LENGTH`).
pub const LLM_CHAT_MAX_MESSAGES_LENGTH: usize = 100_000;
/// How a text cut short ends.
const SHORTENED_MARKER: &str = " \u{2026} (shortened by OneUptime)";
/// The longest title kept.
const MAX_TITLE_LENGTH: usize = 500;

/// The chat's title (`LLM_CONVERSATION_TITLE_ATTRIBUTE`).
pub const LLM_CONVERSATION_TITLE_ATTRIBUTE: &str = "oneuptime.llm.conversation.title";
/// A link to the chat in the tool (`LLM_CONVERSATION_URL_ATTRIBUTE`).
pub const LLM_CONVERSATION_URL_ATTRIBUTE: &str = "oneuptime.llm.conversation.url";
/// Where it was asked (`LLM_CHAT_APP_ATTRIBUTE`).
pub const LLM_CHAT_APP_ATTRIBUTE: &str = "oneuptime.llm.app";
/// The instrumentation scope the imported spans name (`LLM_CHAT_SCOPE_NAME`).
pub const LLM_CHAT_SCOPE_NAME: &str = "oneuptime.llm.connection";

/// `SPAN_KIND_CLIENT`.
const SPAN_KIND_CLIENT: u8 = 3;
/// `STATUS_CODE_UNSET`.
const STATUS_CODE_UNSET: u8 = 0;

/// What the spans of one batch of turns are made of (`LlmChatSpanPayloadInput`).
#[derive(Debug, Clone, Copy)]
pub struct SpanPayloadInput<'a> {
    /// The turns.
    pub turns: &'a [ChatTurn],
    /// The connection they were read through.
    pub connection_id: &'a str,
    /// Its name.
    pub connection_name: &'a str,
    /// Its telemetry service.
    pub service_name: &'a str,
    /// `gen_ai.provider.name` of the tool: `anthropic`, `microsoft.copilot`.
    pub gen_ai_provider_name: &'a str,
    /// Whether what was written is kept ("Keep what was written").
    pub keep_text: bool,
}

/// A stable hex id of `hex_length` digits from parts that name one thing (`deriveId`): never
/// one of zeros only, which OpenTelemetry reads as no id.
pub fn derive_id(parts: &[&str], hex_length: usize) -> String {
    let digest = Sha256::digest(parts.join("\u{0}").as_bytes());
    let hex: String = hex::encode(digest).chars().take(hex_length).collect();
    if !hex.is_empty() && hex.chars().all(|digit| digit == '0') {
        return format!("1{}", &hex[1..]);
    }
    hex
}

/// The span id of a connection's turn (`spanIdOf`).
pub fn span_id_of(connection_id: &str, turn_id: &str) -> String {
    derive_id(&["span", connection_id, turn_id], 16)
}

/// The trace id of a connection's turn (`traceIdOf`).
pub fn trace_id_of(connection_id: &str, turn_id: &str) -> String {
    derive_id(&["trace", connection_id, turn_id], 32)
}

/// How long `text` is in UTF-16 units, as JavaScript's `length` counts it.
fn js_length(text: &str) -> usize {
    text.encode_utf16().count()
}

/// The first `units` UTF-16 units of `text`, never cutting a character in two.
fn js_prefix(text: &str, units: usize) -> &str {
    let mut counted = 0;
    for (at, character) in text.char_indices() {
        counted += character.len_utf16();
        if counted > units {
            return &text[..at];
        }
    }
    text
}

/// Text held to `limit` UTF-16 units, marked where it was cut (`shorten`).
pub fn shorten(text: &str, limit: usize) -> String {
    if js_length(text) <= limit {
        return text.to_string();
    }
    let keep = limit.saturating_sub(js_length(SHORTENED_MARKER));
    format!("{}{SHORTENED_MARKER}", js_prefix(text, keep))
}

/// A part in the GenAI conventions' shape, its fields in their order.
#[derive(Serialize)]
#[serde(tag = "type")]
enum ConventionPart {
    #[serde(rename = "tool_call")]
    ToolCall {
        id: String,
        name: String,
        arguments: String,
    },
    #[serde(rename = "tool_call_response")]
    ToolCallResponse { id: String, response: String },
    #[serde(rename = "text")]
    Text { content: String },
}

/// A message in the GenAI conventions' shape.
#[derive(Serialize)]
struct ConventionMessage {
    role: &'static str,
    parts: Vec<ConventionPart>,
}

fn role_name(role: ChatRole) -> &'static str {
    match role {
        ChatRole::Assistant => "assistant",
        ChatRole::User => "user",
    }
}

/// `message` in the conventions' shape, each part's text cut to `part_limit`.
fn convention_message(message: &ChatMessage, part_limit: usize) -> ConventionMessage {
    let parts = message
        .parts
        .iter()
        .map(|part| {
            // Cut to the call's limit, then to the part's: a part is never longer than either.
            let text = shorten(&shorten(&part.text, part_limit), LLM_CHAT_MAX_PART_LENGTH);
            match part.kind {
                ChatPartKind::ToolCall => ConventionPart::ToolCall {
                    id: part.tool_call_id.clone(),
                    name: if part.tool_name.is_empty() {
                        "tool".to_string()
                    } else {
                        part.tool_name.clone()
                    },
                    arguments: text,
                },
                ChatPartKind::ToolResult => ConventionPart::ToolCallResponse {
                    id: part.tool_call_id.clone(),
                    response: text,
                },
                ChatPartKind::File => ConventionPart::Text {
                    content: format!("[file: {text}]"),
                },
                ChatPartKind::Text => ConventionPart::Text { content: text },
            }
        })
        .collect();
    ConventionMessage {
        role: role_name(message.role),
        parts,
    }
}

/// The messages as JSON text, each part cut to `part_limit` units (`messagesJsonWithin`).
fn messages_json_within(messages: &[ChatMessage], part_limit: usize) -> String {
    let messages: Vec<ConventionMessage> = messages
        .iter()
        .map(|message| convention_message(message, part_limit))
        .collect();
    serde_json::to_string(&messages).unwrap_or_else(|_| "[]".to_string())
}

/// A list of messages as the attribute's JSON text, held to [`LLM_CHAT_MAX_MESSAGES_LENGTH`]
/// (`messagesJson`): when it is longer, the longest parts are cut further until it fits, and
/// messages too many to keep at all say so instead.
pub fn messages_json(messages: &[ChatMessage]) -> String {
    let mut part_limit = LLM_CHAT_MAX_PART_LENGTH;
    for _ in 0..8 {
        let json = messages_json_within(messages, part_limit);
        if js_length(&json) <= LLM_CHAT_MAX_MESSAGES_LENGTH {
            return json;
        }
        part_limit = (part_limit / 2).max(200);
    }
    let role = messages
        .first()
        .map_or(ChatRole::User, |message| message.role);
    let fallback = [ConventionMessage {
        role: role_name(role),
        parts: vec![ConventionPart::Text {
            content: format!("{} messages too long to keep.", messages.len()),
        }],
    }];
    serde_json::to_string(&fallback).unwrap_or_else(|_| "[]".to_string())
}

fn string_attribute(key: &str, value: &str) -> Value {
    json!({ "key": key, "value": { "stringValue": value } })
}

/// Unix nanoseconds of `at`, to the millisecond a JavaScript `Date` keeps (`toUnixNano`).
fn unix_nano(at: chrono::DateTime<chrono::Utc>) -> String {
    (i128::from(at.timestamp_millis()) * 1_000_000).to_string()
}

/// One turn as one GenAI chat call of the person, in its conversation (`buildSpan`).
pub fn build_span(turn: &ChatTurn, input: &SpanPayloadInput<'_>) -> Value {
    let model = if turn.model.is_empty() {
        input.connection_name
    } else {
        turn.model.as_str()
    };
    let mut attributes = vec![
        string_attribute("gen_ai.operation.name", "chat"),
        string_attribute("gen_ai.provider.name", input.gen_ai_provider_name),
        string_attribute("gen_ai.request.model", model),
        string_attribute("gen_ai.response.model", model),
        string_attribute("gen_ai.conversation.id", &turn.conversation_id),
        string_attribute(LLM_CONNECTION_ID_ATTRIBUTE, input.connection_id),
        string_attribute(LLM_CONNECTION_NAME_ATTRIBUTE, input.connection_name),
    ];
    if !turn.person_email.is_empty() {
        attributes.push(string_attribute("user.email", &turn.person_email));
    }
    if !turn.person_id.is_empty() {
        attributes.push(string_attribute("user.id", &turn.person_id));
    }
    if !turn.app.is_empty() {
        attributes.push(string_attribute(LLM_CHAT_APP_ATTRIBUTE, &turn.app));
    }
    if input.keep_text {
        if !turn.question.is_empty() {
            attributes.push(string_attribute(
                "gen_ai.input.messages",
                &messages_json(&turn.question),
            ));
        }
        if !turn.answer.is_empty() {
            attributes.push(string_attribute(
                "gen_ai.output.messages",
                &messages_json(&turn.answer),
            ));
        }
        if !turn.conversation_title.is_empty() {
            attributes.push(string_attribute(
                LLM_CONVERSATION_TITLE_ATTRIBUTE,
                &shorten(&turn.conversation_title, MAX_TITLE_LENGTH),
            ));
        }
        if !turn.url.is_empty() {
            attributes.push(string_attribute(LLM_CONVERSATION_URL_ATTRIBUTE, &turn.url));
        }
    }
    let start = turn.started_at;
    let end = if turn.ended_at >= start {
        turn.ended_at
    } else {
        start
    };
    json!({
        "traceId": trace_id_of(input.connection_id, &turn.turn_id),
        "spanId": span_id_of(input.connection_id, &turn.turn_id),
        "name": format!("chat {model}"),
        "kind": SPAN_KIND_CLIENT,
        "startTimeUnixNano": unix_nano(start),
        "endTimeUnixNano": unix_nano(end),
        "attributes": attributes,
        "status": { "code": STATUS_CODE_UNSET },
    })
}

/// The OTLP/JSON trace export request of these turns: one resource, the connection's service,
/// and one scope (`build`).
pub fn build(input: &SpanPayloadInput<'_>) -> Value {
    let spans: Vec<Value> = input
        .turns
        .iter()
        .map(|turn| build_span(turn, input))
        .collect();
    json!({
        "resourceSpans": [{
            "resource": { "attributes": [string_attribute("service.name", input.service_name)] },
            "scopeSpans": [{ "scope": { "name": LLM_CHAT_SCOPE_NAME }, "spans": spans }],
        }],
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm_connections::chats::{parse_time, ChatPart};
    use std::collections::BTreeMap;

    /// A message in the GenAI conventions' parts shape (`toConventionMessage`): `{ role, parts:
    /// [{ type: "text", content } | { type: "tool_call", id, name, arguments } | { type:
    /// "tool_call_response", id, response }] }`. A file is a text part naming it: its content is
    /// never copied.
    fn to_convention_message(message: &ChatMessage) -> Value {
        serde_json::to_value(convention_message(message, LLM_CHAT_MAX_PART_LENGTH))
            .unwrap_or(Value::Null)
    }

    const CONNECTION_ID: &str = "33333333-3333-4333-8333-333333333333";

    fn at(text: &str) -> chrono::DateTime<chrono::Utc> {
        parse_time(text).unwrap_or_default()
    }

    fn message(role: ChatRole, text: &str, id: &str) -> ChatMessage {
        ChatMessage {
            id: id.to_string(),
            role,
            created_at: at("2026-10-19T09:00:00Z"),
            parts: vec![ChatPart::new(ChatPartKind::Text, text)],
        }
    }

    fn turn() -> ChatTurn {
        ChatTurn {
            turn_id: "msg_answer_1".to_string(),
            conversation_id: "chat_1".to_string(),
            conversation_title: "Incident policy".to_string(),
            person_email: "erin@example.com".to_string(),
            person_id: "user_01".to_string(),
            person_name: "Erin".to_string(),
            model: "claude-opus-5-5".to_string(),
            app: String::new(),
            started_at: at("2026-10-19T09:00:00.250Z"),
            ended_at: at("2026-10-19T09:00:20.750Z"),
            question: vec![message(
                ChatRole::User,
                "Summarize our incident policy.",
                "q1",
            )],
            answer: vec![ChatMessage {
                id: "a1".to_string(),
                role: ChatRole::Assistant,
                created_at: at("2026-10-19T09:00:20.750Z"),
                parts: vec![
                    ChatPart {
                        kind: ChatPartKind::ToolCall,
                        text: r#"{"query":"policy"}"#.to_string(),
                        tool_call_id: "tu_1".to_string(),
                        tool_name: "web_search".to_string(),
                    },
                    ChatPart {
                        kind: ChatPartKind::ToolResult,
                        text: "3 results".to_string(),
                        tool_call_id: "tu_1".to_string(),
                        tool_name: String::new(),
                    },
                    ChatPart::new(ChatPartKind::Text, "Here is the summary."),
                    ChatPart::new(ChatPartKind::File, "policy.pdf"),
                ],
            }],
            url: "https://claude.ai/chat/chat_1".to_string(),
        }
    }

    fn input<'a>(turns: &'a [ChatTurn], keep_text: bool) -> SpanPayloadInput<'a> {
        SpanPayloadInput {
            turns,
            connection_id: CONNECTION_ID,
            connection_name: "Claude at Acme",
            service_name: "Claude Enterprise",
            gen_ai_provider_name: "anthropic",
            keep_text,
        }
    }

    fn attributes_of(span: &Value) -> BTreeMap<String, String> {
        span["attributes"]
            .as_array()
            .map(|attributes| {
                attributes
                    .iter()
                    .map(|attribute| {
                        (
                            attribute["key"].as_str().unwrap_or_default().to_string(),
                            attribute["value"]["stringValue"]
                                .as_str()
                                .unwrap_or_default()
                                .to_string(),
                        )
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    #[test]
    fn a_turns_ids_are_the_same_on_every_read_and_opentelemetry_shaped() {
        let span_id = span_id_of(CONNECTION_ID, "msg_1");
        let trace_id = trace_id_of(CONNECTION_ID, "msg_1");
        assert_eq!(span_id.len(), 16);
        assert_eq!(trace_id.len(), 32);
        assert!(span_id
            .chars()
            .all(|digit| digit.is_ascii_hexdigit() && !digit.is_ascii_uppercase()));
        assert_eq!(span_id_of(CONNECTION_ID, "msg_1"), span_id);
        assert_eq!(trace_id_of(CONNECTION_ID, "msg_1"), trace_id);
        // Node's own ids for these parts (sha256 of the parts joined by NUL).
        assert_eq!(
            derive_id(&["span", CONNECTION_ID, "msg_1"], 16),
            hex::encode(Sha256::digest(
                format!("span\u{0}{CONNECTION_ID}\u{0}msg_1").as_bytes()
            ))[..16]
        );
        // Another connection, or another message, is another span.
        assert_ne!(
            span_id_of(CONNECTION_ID, "msg_1"),
            span_id_of("44444444-4444-4444-8444-444444444444", "msg_1")
        );
        assert_ne!(
            span_id_of(CONNECTION_ID, "msg_1"),
            span_id_of(CONNECTION_ID, "msg_2")
        );
        // Parts are kept apart, so moving a separator never collides.
        assert_ne!(derive_id(&["a", "bc"], 16), derive_id(&["ab", "c"], 16));
    }

    #[test]
    fn text_is_held_to_a_length_and_marked_where_it_was_cut() {
        assert_eq!(shorten("short", 10), "short");
        let cut = shorten(&"x".repeat(100), 50);
        assert_eq!(js_length(&cut), 50);
        assert!(cut.ends_with("(shortened by OneUptime)"));
        // Counted as JavaScript counts: an emoji is two units, and never cut in two.
        let emoji = "\u{1F600}".repeat(40);
        let cut = shorten(&emoji, 50);
        assert!(js_length(&cut) <= 50);
        assert!(cut.starts_with('\u{1F600}'));
    }

    #[test]
    fn messages_are_in_the_conventions_parts_shape_and_a_file_is_named_never_copied() {
        let turn = turn();
        assert_eq!(
            to_convention_message(&turn.answer[0]),
            json!({
                "role": "assistant",
                "parts": [
                    { "type": "tool_call", "id": "tu_1", "name": "web_search",
                      "arguments": "{\"query\":\"policy\"}" },
                    { "type": "tool_call_response", "id": "tu_1", "response": "3 results" },
                    { "type": "text", "content": "Here is the summary." },
                    { "type": "text", "content": "[file: policy.pdf]" }
                ]
            })
        );
        // Written as Node writes it: the role first, the type first.
        assert_eq!(
            messages_json(&turn.question),
            r#"[{"role":"user","parts":[{"type":"text","content":"Summarize our incident policy."}]}]"#
        );
        // A tool with no name is called "tool".
        let mut unnamed = turn.answer[0].clone();
        unnamed.parts[0].tool_name.clear();
        assert_eq!(
            to_convention_message(&unnamed)["parts"][0]["name"],
            json!("tool")
        );
    }

    #[test]
    fn a_calls_messages_are_held_to_their_limit_cutting_the_longest_parts() {
        let long: Vec<ChatMessage> = (1..=8)
            .map(|index| {
                message(
                    ChatRole::User,
                    &index.to_string().repeat(LLM_CHAT_MAX_PART_LENGTH + 5000),
                    "m",
                )
            })
            .collect();
        let json = messages_json(&long);
        assert!(js_length(&json) <= LLM_CHAT_MAX_MESSAGES_LENGTH);
        let parsed: Vec<Value> = serde_json::from_str(&json).unwrap_or_default();
        assert_eq!(parsed.len(), 8);
        assert!(parsed[7].to_string().contains("shortened by OneUptime"));

        let many: Vec<ChatMessage> = (0..2000)
            .map(|index| {
                message(
                    ChatRole::User,
                    &format!("question {index} ").repeat(30),
                    "m",
                )
            })
            .collect();
        let parsed: Value = serde_json::from_str(&messages_json(&many)).unwrap_or_default();
        assert_eq!(
            parsed,
            json!([{ "role": "user",
                     "parts": [{ "type": "text", "content": "2000 messages too long to keep." }] }])
        );
    }

    #[test]
    fn a_turn_is_one_genai_chat_call_of_the_person_in_its_conversation() {
        let turns = [turn()];
        let span = build_span(&turns[0], &input(&turns, true));
        assert_eq!(
            span["traceId"],
            json!(trace_id_of(CONNECTION_ID, "msg_answer_1"))
        );
        assert_eq!(
            span["spanId"],
            json!(span_id_of(CONNECTION_ID, "msg_answer_1"))
        );
        assert_eq!(span["name"], json!("chat claude-opus-5-5"));
        assert_eq!(span["kind"], json!(3));
        assert_eq!(span["startTimeUnixNano"], json!("1792400400250000000"));
        assert_eq!(span["endTimeUnixNano"], json!("1792400420750000000"));
        assert_eq!(span["status"], json!({ "code": 0 }));
        let attributes = attributes_of(&span);
        for (key, value) in [
            ("gen_ai.operation.name", "chat"),
            ("gen_ai.provider.name", "anthropic"),
            ("gen_ai.request.model", "claude-opus-5-5"),
            ("gen_ai.response.model", "claude-opus-5-5"),
            ("gen_ai.conversation.id", "chat_1"),
            ("user.email", "erin@example.com"),
            ("user.id", "user_01"),
            (LLM_CONNECTION_ID_ATTRIBUTE, CONNECTION_ID),
            (LLM_CONNECTION_NAME_ATTRIBUTE, "Claude at Acme"),
            (LLM_CONVERSATION_TITLE_ATTRIBUTE, "Incident policy"),
            (
                LLM_CONVERSATION_URL_ATTRIBUTE,
                "https://claude.ai/chat/chat_1",
            ),
        ] {
            assert_eq!(
                attributes.get(key).map(String::as_str),
                Some(value),
                "{key}"
            );
        }
        let input_messages: Value =
            serde_json::from_str(&attributes["gen_ai.input.messages"]).unwrap_or_default();
        assert_eq!(
            input_messages,
            json!([{ "role": "user",
                     "parts": [{ "type": "text", "content": "Summarize our incident policy." }] }])
        );
        let output_messages: Vec<Value> =
            serde_json::from_str(&attributes["gen_ai.output.messages"]).unwrap_or_default();
        assert_eq!(output_messages.len(), 1);
        // Claude Enterprise names no app.
        assert!(!attributes.contains_key(LLM_CHAT_APP_ATTRIBUTE));
    }

    #[test]
    fn with_text_off_the_call_says_who_when_which_model_and_app_and_nothing_anyone_wrote() {
        let mut turn = turn();
        turn.app = "Word".to_string();
        let turns = [turn];
        let span = build_span(&turns[0], &input(&turns, false));
        let attributes = attributes_of(&span);
        for key in [
            "gen_ai.input.messages",
            "gen_ai.output.messages",
            LLM_CONVERSATION_TITLE_ATTRIBUTE,
            LLM_CONVERSATION_URL_ATTRIBUTE,
        ] {
            assert!(!attributes.contains_key(key), "{key}");
        }
        assert_eq!(attributes["user.email"], "erin@example.com");
        assert_eq!(attributes[LLM_CHAT_APP_ATTRIBUTE], "Word");
        let everything = span.to_string().to_lowercase();
        for words in ["incident policy", "summary", "policy.pdf", "3 results"] {
            assert!(!everything.contains(words), "{words}");
        }
    }

    #[test]
    fn an_unanswered_question_has_input_messages_only_and_no_model_names_the_connection() {
        let mut unanswered = turn();
        unanswered.answer.clear();
        unanswered.ended_at = at("2026-10-19T08:00:00Z");
        let turns = [unanswered];
        let span = build_span(&turns[0], &input(&turns, true));
        assert!(!attributes_of(&span).contains_key("gen_ai.output.messages"));
        // An end before the start is held at the start.
        assert_eq!(span["endTimeUnixNano"], span["startTimeUnixNano"]);

        let mut unnamed = turn();
        unnamed.model.clear();
        let turns = [unnamed];
        let span = build_span(&turns[0], &input(&turns, true));
        assert_eq!(span["name"], json!("chat Claude at Acme"));
    }

    #[test]
    fn the_export_is_one_resource_of_the_connections_service_and_one_scope() {
        let mut second = turn();
        second.turn_id = "msg_answer_2".to_string();
        let turns = [turn(), second];
        let payload = build(&input(&turns, true));
        let resource_spans = payload["resourceSpans"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        assert_eq!(resource_spans.len(), 1);
        assert_eq!(
            resource_spans[0]["resource"],
            json!({ "attributes": [
                { "key": "service.name", "value": { "stringValue": "Claude Enterprise" } }
            ] })
        );
        let scope_spans = &resource_spans[0]["scopeSpans"][0];
        assert_eq!(scope_spans["scope"], json!({ "name": LLM_CHAT_SCOPE_NAME }));
        assert_eq!(scope_spans["spans"].as_array().map(Vec::len), Some(2));
        // The trace ingest reads it as two spans of the service.
        let decoded = ou_telemetry::otlp_codec::decode_traces_json(payload.to_string().as_bytes());
        let spans = decoded
            .map(|request| request.resource_spans[0].scope_spans[0].spans.len())
            .unwrap_or_default();
        assert_eq!(spans, 2);
    }
}
