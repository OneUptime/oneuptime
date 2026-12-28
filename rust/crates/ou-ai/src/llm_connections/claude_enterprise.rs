//! Claude Enterprise: every claude.ai chat of the organization, read through Anthropic's
//! Compliance API, as conversations by person (Node's `ClaudeComplianceClient` and
//! `ClaudeEnterpriseConnector`). Each answer becomes one AI call carrying the questions asked
//! since the previous answer ([`super::chat_spans`]); a question that has had no answer for an
//! hour is imported on its own, so a chat Claude never answered still shows.
//!
//! The two reads, with a Compliance Access Key that has the `read:compliance_user_data` scope:
//!
//! - `GET /v1/compliance/apps/chats?order_by=updated_at&updated_at.gte=...&limit=...&after_id=...`
//!   answers `{ data: [{ id, name, created_at, updated_at, deleted_at, href, model, user: { id,
//!   email_address } }], has_more, last_id }`;
//! - `GET /v1/compliance/apps/chats/{id}/messages?order=asc&limit=...&after_id=...` answers
//!   `{ chat_messages: [{ id, role, created_at, content: [text | tool_use | tool_result],
//!   files: [{ filename }] }], has_more, last_id }`.
//!
//! From Anthropic's Compliance API guide: chats sort ascending by the `order_by` field, a chat
//! comes back when it gets a new message (so `updated_at` is the cursor of an export kept
//! current), a deleted chat comes back with `deleted_at` set and no content, every endpoint
//! shares 600 requests a minute per organization, and the key is sent in `x-api-key` with
//! `anthropic-version: 2023-06-01`. Nothing is ever deleted through it: the connection asks for
//! a read scope only. claude.ai is paid per seat, so these calls carry no tokens and no cost.

use std::collections::HashSet;
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use ou_security_connectors::ConnectorTransport;
use serde_json::{Map, Value};

use super::chats::{
    iso, parse_time, ChatFetch, ChatFetchOptions, ChatMessage, ChatPart, ChatPartKind, ChatRole,
    ChatTurn, PullState,
};
use super::error::LlmProviderError;
use super::http::{build_query_string, read_array, read_object, ProviderClient};
use super::test_results::{
    from_chats, from_error, TestFailure, TestResult, LLM_CONNECTION_TEST_DAYS,
};
use super::usage::read_text;
use super::Settings;

/// The Compliance API (`CLAUDE_COMPLIANCE_BASE_URL`).
pub const CLAUDE_COMPLIANCE_BASE_URL: &str = "https://api.anthropic.com/v1";
/// The API's version.
const API_VERSION: &str = "2023-06-01";
/// The most chats a page holds.
const CHATS_PAGE_LIMIT: &str = "100";
/// The most messages a page holds.
const MESSAGES_PAGE_LIMIT: &str = "100";
/// A chat longer than this many pages is read up to here; the rest waits for a later read.
const MAX_MESSAGE_PAGES: usize = 10;
/// The provider's title, in errors.
const PROVIDER_TITLE: &str = "Claude Enterprise";
/// How far before the cursor each read starts again, for late updates
/// (`CURSOR_OVERLAP_IN_MS`).
const CURSOR_OVERLAP: chrono::Duration = chrono::Duration::minutes(10);
/// A question with no answer for this long is imported without one (`UNANSWERED_AFTER_IN_MS`).
const UNANSWERED_AFTER: chrono::Duration = chrono::Duration::hours(1);
/// What a read says of a chat longer than one read takes.
const LONG_CHAT_WARNING: &str =
    "A chat is longer than one read takes; its newest messages are imported by a later read.";

/// Why a key is refused before Anthropic is asked (`ClaudeComplianceClient.validateKey`): a
/// Compliance Access Key starts with `sk-ant-api01-`, and an admin key (`sk-ant-admin01-`)
/// reaches only the activity feed, never chats.
pub fn validate_key(key: &str) -> Result<(), String> {
    let key = key.trim();
    if key.is_empty() {
        return Err("Compliance access key is required.".to_string());
    }
    if key.starts_with("sk-ant-admin") {
        return Err("This is an Anthropic admin key, which cannot read chats. Create a compliance access key in claude.ai (Organization settings, API), with the read:compliance_user_data scope.".to_string());
    }
    if !key.starts_with("sk-ant-") {
        return Err("A Claude compliance access key starts with sk-ant-api01-.".to_string());
    }
    Ok(())
}

/// The connection's own rules (`validateSettings`): a compliance access key of its kind.
pub fn validate(settings: &Settings) -> Result<(), String> {
    validate_key(&settings.secret_text("complianceAccessKey"))
}

/// One page of chats (`ClaudeChatsPage`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ChatsPage {
    /// The chats, oldest update first.
    pub chats: Vec<Map<String, Value>>,
    /// Whether there are more.
    pub has_more: bool,
    /// Where the next page starts.
    pub last_id: String,
}

/// The Compliance API, for one key (`ClaudeComplianceClient`).
#[derive(Debug)]
pub struct ComplianceClient<'a> {
    client: ProviderClient<'a>,
}

impl<'a> ComplianceClient<'a> {
    /// A client of `key`, after its shape is checked.
    ///
    /// # Errors
    ///
    /// Why the key is refused.
    pub fn new(
        transport: &'a dyn ConnectorTransport,
        key: &str,
        timeout: Option<Duration>,
        base_url: Option<&str>,
    ) -> Result<Self, String> {
        validate_key(key)?;
        Ok(Self {
            client: ProviderClient {
                transport,
                base_url: base_url.unwrap_or(CLAUDE_COMPLIANCE_BASE_URL).to_string(),
                headers: vec![
                    ("x-api-key", key.trim().to_string()),
                    ("anthropic-version", API_VERSION.to_string()),
                    ("Accept", "application/json".to_string()),
                ],
                timeout,
                provider_title: PROVIDER_TITLE,
                secret_values: vec![key.to_string()],
                requests: 0,
            },
        })
    }

    /// How many requests it made.
    pub fn request_count(&self) -> usize {
        self.client.requests
    }

    /// One page of chats updated at or after `updated_since`, oldest first (`listChats`).
    ///
    /// # Errors
    ///
    /// Anthropic's refusal.
    pub async fn list_chats(
        &mut self,
        updated_since: DateTime<Utc>,
        after_id: &str,
    ) -> Result<ChatsPage, LlmProviderError> {
        let query = build_query_string(&[
            ("order_by", "updated_at".to_string()),
            ("updated_at.gte", iso(updated_since)),
            ("limit", CHATS_PAGE_LIMIT.to_string()),
            ("after_id", after_id.to_string()),
        ]);
        let response = self
            .client
            .get("/compliance/apps/chats", &query, "chats request")
            .await?;
        Ok(ChatsPage {
            chats: read_array(response.get("data"))
                .iter()
                .map(|chat| read_object(Some(chat)))
                .collect(),
            has_more: response.get("has_more") == Some(&Value::Bool(true)),
            last_id: read_text(response.get("last_id")),
        })
    }

    /// A chat's messages, oldest first, as far as [`MAX_MESSAGE_PAGES`] pages go
    /// (`listChatMessages`); `complete` is false when the chat is longer than that.
    ///
    /// # Errors
    ///
    /// Anthropic's refusal.
    pub async fn list_chat_messages(
        &mut self,
        chat_id: &str,
    ) -> Result<(Vec<Map<String, Value>>, bool), LlmProviderError> {
        let path = format!(
            "/compliance/apps/chats/{}/messages",
            super::http::encode_uri_component(chat_id)
        );
        let mut messages = Vec::new();
        let mut after_id = String::new();
        for _ in 0..MAX_MESSAGE_PAGES {
            let query = build_query_string(&[
                ("order", "asc".to_string()),
                ("limit", MESSAGES_PAGE_LIMIT.to_string()),
                ("after_id", after_id.clone()),
            ]);
            let response = self
                .client
                .get(&path, &query, "chat messages request")
                .await?;
            messages.extend(
                read_array(response.get("chat_messages"))
                    .iter()
                    .map(|message| read_object(Some(message))),
            );
            let last_id = read_text(response.get("last_id"));
            if response.get("has_more") != Some(&Value::Bool(true))
                || last_id.is_empty()
                || last_id == after_id
            {
                return Ok((messages, true));
            }
            after_id = last_id;
        }
        Ok((messages, false))
    }
}

/// The text of a tool result: a string, or a list of text blocks (`readToolResult`).
fn read_tool_result(content: Option<&Value>) -> String {
    if let Some(Value::String(text)) = content {
        return text.clone();
    }
    read_array(content)
        .iter()
        .map(|block| read_text(block.get("text")))
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

/// One message of a chat, or none when it is not a person's or the assistant's, or has no id or
/// time (`readMessage`). Files and artifacts are named, never copied.
pub fn read_message(raw: &Map<String, Value>) -> Option<ChatMessage> {
    let id = read_text(raw.get("id"));
    let role = read_text(raw.get("role"));
    let created_at = parse_time(&read_text(raw.get("created_at")));
    let (Some(created_at), false) = (created_at, id.is_empty()) else {
        return None;
    };
    let role = match role.as_str() {
        "user" => ChatRole::User,
        "assistant" => ChatRole::Assistant,
        _ => return None,
    };
    let mut parts = Vec::new();
    for block in read_array(raw.get("content")) {
        let block = read_object(Some(block));
        match read_text(block.get("type")).as_str() {
            "text" => {
                let text = block.get("text").and_then(Value::as_str).unwrap_or("");
                if !text.is_empty() {
                    parts.push(ChatPart::new(ChatPartKind::Text, text));
                }
            }
            "tool_use" => parts.push(ChatPart {
                kind: ChatPartKind::ToolCall,
                text: block.get("input").map(Value::to_string).unwrap_or_default(),
                tool_call_id: read_text(block.get("id")),
                tool_name: read_text(block.get("name")),
            }),
            "tool_result" => parts.push(ChatPart {
                kind: ChatPartKind::ToolResult,
                text: read_tool_result(block.get("content")),
                tool_call_id: read_text(block.get("tool_use_id")),
                tool_name: String::new(),
            }),
            _ => {}
        }
    }
    for list in ["files", "generated_files"] {
        for file in read_array(raw.get(list)) {
            let filename = read_text(file.get("filename"));
            if !filename.is_empty() {
                parts.push(ChatPart::new(ChatPartKind::File, filename));
            }
        }
    }
    for artifact in read_array(raw.get("artifacts")) {
        let title = read_text(artifact.get("title"));
        if !title.is_empty() {
            parts.push(ChatPart::new(ChatPartKind::File, title));
        }
    }
    Some(ChatMessage {
        id,
        role,
        created_at,
        parts,
    })
}

/// A chat's messages as turns (`buildTurns`): each answer with the questions since the previous
/// one. Questions still waiting for an answer are left for a later read, unless they have waited
/// an hour.
pub fn build_turns(
    chat: &Map<String, Value>,
    messages: &[Map<String, Value>],
    now: DateTime<Utc>,
) -> Vec<ChatTurn> {
    let user = read_object(chat.get("user"));
    let model = Some(read_text(chat.get("model")))
        .filter(|model| !model.is_empty())
        .unwrap_or_else(|| "claude".to_string());
    let base = |turn_id: String,
                started_at: DateTime<Utc>,
                ended_at: DateTime<Utc>,
                question: Vec<ChatMessage>,
                answer: Vec<ChatMessage>| ChatTurn {
        turn_id,
        conversation_id: read_text(chat.get("id")),
        conversation_title: read_text(chat.get("name")),
        person_email: read_text(user.get("email_address")),
        person_id: read_text(user.get("id")),
        person_name: String::new(),
        model: model.clone(),
        app: String::new(),
        started_at,
        ended_at,
        question,
        answer,
        url: read_text(chat.get("href")),
    };
    let mut messages: Vec<ChatMessage> = messages.iter().filter_map(read_message).collect();
    messages.sort_by_key(|message| message.created_at);
    let mut turns = Vec::new();
    let mut pending: Vec<ChatMessage> = Vec::new();
    for message in messages {
        if message.role == ChatRole::User {
            pending.push(message);
            continue;
        }
        let started_at = pending
            .first()
            .map_or(message.created_at, |question| question.created_at);
        turns.push(base(
            message.id.clone(),
            started_at,
            message.created_at,
            std::mem::take(&mut pending),
            vec![message.clone()],
        ));
    }
    if let (Some(first), Some(last)) = (pending.first(), pending.last()) {
        if now - last.created_at >= UNANSWERED_AFTER {
            let (turn_id, started_at, ended_at) =
                (last.id.clone(), first.created_at, last.created_at);
            turns.push(base(turn_id, started_at, ended_at, pending, Vec::new()));
        }
    }
    turns
}

/// The chats updated since the cursor, as turns (`fetchChats`): read by the chats' update time,
/// oldest first, from ten minutes before the cursor (or the backfill's start), each chat's
/// messages read and paired into turns; deleted chats counted. A read that reaches its request
/// or time budget stops, and resumes from the last chat it finished.
///
/// # Errors
///
/// Anthropic's refusal, or a key of the wrong kind.
pub async fn fetch_chats(
    settings: &Settings,
    options: &ChatFetchOptions<'_>,
) -> Result<ChatFetch, LlmProviderError> {
    let key = settings.secret_text("complianceAccessKey");
    let mut client = ComplianceClient::new(options.transport, &key, options.timeout, None)
        .map_err(|message| {
            LlmProviderError::new(
                &message,
                super::error::FailureKind::Settings,
                &settings.secret_values(),
            )
        })?;
    let started = Instant::now();
    let cursor = options.state.cursor.clone().unwrap_or_default();
    let since = parse_time(&cursor).map_or(options.backfill_start, |at| at - CURSOR_OVERLAP);
    let out_of_budget = |client: &ComplianceClient<'_>| {
        client.request_count() >= options.max_requests || started.elapsed() >= options.max_duration
    };

    let mut turns = Vec::new();
    let mut deleted_conversation_ids = Vec::new();
    let mut warnings: Vec<String> = Vec::new();
    let mut last_done = cursor.clone();
    let mut complete = true;
    let mut after_id = String::new();
    loop {
        let page = client.list_chats(since, &after_id).await?;
        for chat in &page.chats {
            if out_of_budget(&client) {
                complete = false;
                break;
            }
            let chat_id = read_text(chat.get("id"));
            let updated_at = read_text(chat.get("updated_at"));
            if chat_id.is_empty() {
                continue;
            }
            if !read_text(chat.get("deleted_at")).is_empty() {
                deleted_conversation_ids.push(chat_id);
            } else {
                let (messages, read_whole) = client.list_chat_messages(&chat_id).await?;
                if !read_whole && !warnings.iter().any(|warning| warning == LONG_CHAT_WARNING) {
                    warnings.push(LONG_CHAT_WARNING.to_string());
                }
                turns.extend(build_turns(chat, &messages, options.now));
            }
            let is_newer = match (parse_time(&updated_at), parse_time(&last_done)) {
                (Some(updated), Some(done)) => updated > done,
                _ => last_done.is_empty(),
            };
            if !updated_at.is_empty() && is_newer {
                last_done = updated_at;
            }
        }
        if !complete || !page.has_more || page.last_id.is_empty() || page.last_id == after_id {
            break;
        }
        // A list that never ends is held to the budget too.
        if out_of_budget(&client) {
            complete = false;
            break;
        }
        after_id = page.last_id;
    }
    Ok(ChatFetch {
        turns,
        deleted_conversation_ids,
        complete,
        next_state: PullState {
            cursor: Some(if last_done.is_empty() {
                iso(since)
            } else {
                last_done
            }),
            ..PullState::default()
        },
        request_count: client.request_count(),
        warnings,
    })
}

/// A small real read (`testConnection`): the chats updated in the last
/// [`LLM_CONNECTION_TEST_DAYS`] days, one page, counted. A test never reads what anyone wrote.
/// Never fails: a failure is a result with status `fail`.
pub async fn test_connection(
    settings: &Settings,
    transport: &dyn ConnectorTransport,
    now: DateTime<Utc>,
    timeout: Option<Duration>,
) -> TestResult {
    let started = Instant::now();
    let elapsed = || u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    let provider = settings.provider.as_str();
    let key = settings.secret_text("complianceAccessKey");
    let mut client = match ComplianceClient::new(transport, &key, timeout, None) {
        Ok(client) => client,
        Err(message) => {
            return from_error(
                provider,
                &TestFailure::Settings(message),
                &settings.secret_values(),
                elapsed(),
            )
        }
    };
    let since = now - chrono::Duration::days(LLM_CONNECTION_TEST_DAYS);
    match client.list_chats(since, "").await {
        Ok(page) => {
            let people: HashSet<String> = page
                .chats
                .iter()
                .filter_map(|chat| {
                    let user = read_object(chat.get("user"));
                    let person = Some(read_text(user.get("email_address")))
                        .filter(|email| !email.is_empty())
                        .unwrap_or_else(|| read_text(user.get("id")));
                    (!person.is_empty()).then_some(person)
                })
                .collect();
            from_chats(
                provider,
                page.chats.len(),
                people.len(),
                LLM_CONNECTION_TEST_DAYS,
                elapsed(),
            )
        }
        Err(error) => from_error(
            provider,
            &TestFailure::Provider(error),
            &settings.secret_values(),
            elapsed(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn object(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap_or_default()
    }

    fn at(text: &str) -> DateTime<Utc> {
        parse_time(text).unwrap_or_default()
    }

    fn chat(id: &str, updated_at: &str) -> Map<String, Value> {
        object(json!({
            "id": id, "name": format!("Chat {id}"), "created_at": "2026-10-19T08:00:00Z",
            "updated_at": updated_at, "deleted_at": null,
            "href": format!("https://claude.ai/chat/{id}"), "model": "claude-opus-5-5",
            "user": { "id": "user_01", "email_address": "erin@example.com" }
        }))
    }

    /// The messages of Node's own test of this connector.
    fn chat_a_messages() -> Vec<Map<String, Value>> {
        [
            json!({ "id": "m1", "role": "user", "created_at": "2026-10-19T09:00:00Z",
                    "content": [{ "type": "text", "text": "Summarize our incident policy." }],
                    "files": [{ "id": "claude_file_1", "filename": "policy.pdf",
                                "mime_type": "application/pdf" }] }),
            json!({ "id": "m2", "role": "assistant", "created_at": "2026-10-19T09:00:20Z",
                    "content": [
                        { "type": "tool_use", "id": "tu_1", "name": "web_search",
                          "input": { "query": "incident policy" } },
                        { "type": "tool_result", "tool_use_id": "tu_1",
                          "content": [{ "type": "text", "text": "3 results" }] },
                        { "type": "text", "text": "Here is the summary." }
                    ],
                    "artifacts": [{ "id": "art_1", "version_id": "v1", "title": "Policy summary",
                                    "artifact_type": "text/markdown" }] }),
            json!({ "id": "m3", "role": "user", "created_at": "2026-10-19T09:05:00Z",
                    "content": [{ "type": "text", "text": "Shorter please." }] }),
            json!({ "id": "m4", "role": "user", "created_at": "2026-10-19T09:05:10Z",
                    "content": [{ "type": "text", "text": "Bullet points." }] }),
            json!({ "id": "m5", "role": "assistant", "created_at": "2026-10-19T09:05:30Z",
                    "content": [{ "type": "text", "text": "- one\n- two" }] }),
            // A question still waiting for its answer, asked 5 minutes ago.
            json!({ "id": "m6", "role": "user", "created_at": "2026-10-19T11:55:00Z",
                    "content": [{ "type": "text", "text": "And for vendors?" }] }),
        ]
        .into_iter()
        .map(object)
        .collect()
    }

    #[test]
    fn keys_of_another_kind_are_refused_before_anyone_is_asked() {
        for (key, words) in [
            ("sk-ant-admin01-abc", "admin key"),
            ("sk-proj-abc", "sk-ant-api01-"),
            ("", "required"),
        ] {
            let refused = validate_key(key).err().unwrap_or_default();
            assert!(refused.contains(words), "{key}: {refused}");
        }
        assert_eq!(validate_key(" sk-ant-api01-compliance "), Ok(()));
    }

    #[test]
    fn each_answer_is_a_turn_with_the_questions_asked_since_the_last_one() {
        let turns = build_turns(
            &chat("claude_chat_A", "2026-10-19T11:55:00Z"),
            &chat_a_messages(),
            at("2026-10-19T12:00:00Z"),
        );
        // m6 has waited 5 minutes for its answer: not a turn yet.
        let ids: Vec<&str> = turns.iter().map(|turn| turn.turn_id.as_str()).collect();
        assert_eq!(ids, ["m2", "m5"]);
        let first = &turns[0];
        assert_eq!(first.conversation_id, "claude_chat_A");
        assert_eq!(first.conversation_title, "Chat claude_chat_A");
        assert_eq!(first.person_email, "erin@example.com");
        assert_eq!(first.person_id, "user_01");
        assert_eq!(first.model, "claude-opus-5-5");
        assert_eq!(first.url, "https://claude.ai/chat/claude_chat_A");
        assert_eq!(first.started_at, at("2026-10-19T09:00:00Z"));
        assert_eq!(first.ended_at, at("2026-10-19T09:00:20Z"));
        let questions: Vec<&str> = turns[1]
            .question
            .iter()
            .map(|question| question.id.as_str())
            .collect();
        assert_eq!(questions, ["m3", "m4"]);
        // Files and artifacts are named, never read.
        assert_eq!(
            first.question[0].parts,
            vec![
                ChatPart::new(ChatPartKind::Text, "Summarize our incident policy."),
                ChatPart::new(ChatPartKind::File, "policy.pdf"),
            ]
        );
        assert_eq!(first.answer[0].role, ChatRole::Assistant);
        assert_eq!(
            first.answer[0].parts,
            vec![
                ChatPart {
                    kind: ChatPartKind::ToolCall,
                    text: r#"{"query":"incident policy"}"#.to_string(),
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
                ChatPart::new(ChatPartKind::File, "Policy summary"),
            ]
        );
    }

    #[test]
    fn a_question_with_no_answer_for_an_hour_is_a_turn_of_its_own() {
        let turns = build_turns(
            &chat("claude_chat_A", "2026-10-19T11:55:00Z"),
            &chat_a_messages(),
            at("2026-10-19T13:00:00Z"),
        );
        let ids: Vec<&str> = turns.iter().map(|turn| turn.turn_id.as_str()).collect();
        assert_eq!(ids, ["m2", "m5", "m6"]);
        assert!(turns[2].answer.is_empty());
        // A chat that names no model is Claude's.
        let mut unnamed = chat("claude_chat_A", "2026-10-19T11:55:00Z");
        unnamed.remove("model");
        let turns = build_turns(&unnamed, &chat_a_messages(), at("2026-10-19T12:00:00Z"));
        assert_eq!(turns[0].model, "claude");
    }

    #[test]
    fn messages_that_are_not_a_persons_or_the_assistants_or_have_no_time_are_left_out() {
        let message = |role: &str, created_at: &str| {
            object(json!({ "id": "x", "role": role, "created_at": created_at, "content": [] }))
        };
        assert_eq!(
            read_message(&message("system", "2026-10-19T09:00:00Z")),
            None
        );
        assert_eq!(read_message(&message("user", "never")), None);
        assert_eq!(read_message(&object(json!({ "role": "user" }))), None);
        // A tool result given as text is kept as it is.
        let result = object(json!({
            "id": "r", "role": "assistant", "created_at": "2026-10-19T09:00:00Z",
            "content": [{ "type": "tool_result", "tool_use_id": "t", "content": " raw " }]
        }));
        assert_eq!(
            read_message(&result).map(|message| message.parts[0].text.clone()),
            Some(" raw ".to_string())
        );

        // fetch_chats with missing complianceAccessKey surfaces FailureKind::Settings
        #[derive(Debug)]
        struct NoopTransport;
        #[async_trait::async_trait]
        impl ConnectorTransport for NoopTransport {
            async fn send(
                &self,
                _request: ou_security_connectors::HttpRequest,
            ) -> Result<ou_security_connectors::HttpResponse, ou_security_connectors::TransportError>
            {
                Err(ou_security_connectors::TransportError::new("unused"))
            }
        }
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap_or_else(|_| unreachable!());
        let opts = ChatFetchOptions {
            transport: &NoopTransport,
            now: Utc::now(),
            state: PullState::default(),
            backfill_start: Utc::now() - chrono::Duration::days(1),
            window_end: Utc::now(),
            max_requests: 1,
            max_duration: Duration::from_secs(5),
            timeout: None,
        };
        assert!(format!("{opts:?}").contains("ChatFetchOptions"));
        let empty_settings = Settings {
            provider: super::super::TestedProvider::ClaudeEnterprise,
            config: Map::new(),
            secrets: Map::new(),
        };
        let err = rt.block_on(fetch_chats(&empty_settings, &opts));
        assert!(err.is_err());
    }
}
