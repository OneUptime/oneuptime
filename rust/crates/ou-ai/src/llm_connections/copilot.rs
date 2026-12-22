//! Microsoft 365 Copilot: what each person asked Copilot - in Teams, Outlook, Word, Excel,
//! PowerPoint, Loop or Copilot Chat - and what it answered, read from Microsoft Graph's Copilot
//! interaction history one person at a time (Node's `GraphCopilotClient` and
//! `Microsoft365CopilotConnector`). A prompt and the answers to it share a `requestId` and become
//! one AI call; a conversation is Copilot's `sessionId`.
//!
//! The reads, as an app registration with the `AiEnterpriseInteraction.Read.All` and
//! `User.Read.All` application permissions (and `GroupMember.Read.All` when it reads one group's
//! people):
//!
//! - `GET /v1.0/users?$select=id,mail,userPrincipalName,displayName,accountEnabled&$top=999`, or
//!   `GET /v1.0/groups/{id}/transitiveMembers/microsoft.graph.user?...` for one group;
//! - `GET /v1.0/copilot/users/{id}/interactionHistory/getAllEnterpriseInteractions?$filter=
//!   createdDateTime gt {start} and createdDateTime lt {end}&$top=100`, answering `{ value: [{ id,
//!   sessionId, requestId, appClass, interactionType (userPrompt | aiResponse), createdDateTime,
//!   body: { contentType, content }, attachments: [{ contentType, content }], links }],
//!   @odata.nextLink }`.
//!
//! From Microsoft's `getAllEnterpriseInteractions` reference: application permission only, a
//! filter on `createdDateTime` needs both bounds, `$top` of 100 is recommended, and interactions
//! are read one user at a time. Every page is followed by its `@odata.nextLink`, on the Graph host
//! only.
//!
//! A read covers one time window for everyone. A tenant too big for one read is read in parts:
//! the read remembers the window and the next person, and the next read carries on from there
//! before it moves the window on. A prompt with no answer for an hour is imported on its own.
//! Copilot is paid per seat, so these calls carry no tokens and no cost.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use ou_data_classifier::js::{JsStr, JsString};
use ou_data_classifier::markup::replace_html_markup;
use serde_json::{Map, Value};

use super::chats::{
    iso, parse_time, ChatFetch, ChatFetchOptions, ChatMessage, ChatPart, ChatPartKind, ChatRole,
    ChatTurn, PullState,
};
use super::entra::{validate_guid, validate_tenant_id, EntraTokenClient, MicrosoftCloud};
use super::error::{FailureKind, LlmProviderError};
use super::http::{
    build_query_string, encode_uri_component, get_json, read_array, read_object, Step,
};
use super::test_results::{
    from_chats, from_error, TestFailure, TestResult, LLM_CONNECTION_TEST_DAYS,
};
use super::usage::read_text;
use super::{ConnectorTransport, Settings};

/// What a turn of Copilot names as its model (`MICROSOFT_365_COPILOT_MODEL`).
pub const MICROSOFT_365_COPILOT_MODEL: &str = "Microsoft 365 Copilot";
/// The provider's title, in errors.
const PROVIDER_TITLE: &str = "Microsoft 365 Copilot";
/// The most people a page holds.
const USERS_PAGE_SIZE: &str = "999";
/// The most interactions a page holds.
const INTERACTIONS_PAGE_SIZE: &str = "100";
/// The most pages of people one read follows.
const MAX_USER_PAGES: usize = 50;
/// The most pages of one person's interactions one read follows.
const MAX_INTERACTION_PAGES: usize = 20;
/// How far before the cursor each new window starts, for late interactions
/// (`WINDOW_OVERLAP_IN_MS`).
const WINDOW_OVERLAP: chrono::Duration = chrono::Duration::hours(2);
/// A prompt with no answer for this long is imported without one (`UNANSWERED_AFTER_IN_MS`).
const UNANSWERED_AFTER: chrono::Duration = chrono::Duration::hours(1);
/// What an answer held in an adaptive card is (`ADAPTIVE_CARD_TYPE`).
const ADAPTIVE_CARD_TYPE: &str = "application/vnd.microsoft.card.adaptive";
/// The most nodes of a card read.
const MAX_CARD_NODES: usize = 5000;

/// Where an interaction happened, from its `appClass` (`IPM.SkypeTeams.Message.Copilot.<App>`),
/// in the words people know (`APP_NAMES`).
const APP_NAMES: [(&str, &str); 15] = [
    ("teams", "Teams"),
    ("bizchat", "Copilot Chat"),
    ("word", "Word"),
    ("excel", "Excel"),
    ("powerpoint", "PowerPoint"),
    ("outlook", "Outlook"),
    ("loop", "Loop"),
    ("onenote", "OneNote"),
    ("whiteboard", "Whiteboard"),
    ("forms", "Forms"),
    ("planner", "Planner"),
    ("stream", "Stream"),
    ("sharepoint", "SharePoint"),
    ("edge", "Edge"),
    ("webchat", "Copilot Chat"),
];

/// How Copilot's HTML reads as text: these tags end a line wherever they are (a break, a
/// paragraph, a block, a list as a whole)...
const LINE_ENDING_TAGS: [&str; 14] = [
    "br",
    "p",
    "div",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "blockquote",
    "pre",
    "ul",
    "ol",
    "table",
];
/// ...these start one (a list item, a table row)...
const LINE_STARTING_TAGS: [&str; 2] = ["li", "tr"];
/// ...and these are a table's cells, set apart by a space.
const CELL_TAGS: [&str; 2] = ["td", "th"];

/// The connection's own rules (`validateSettings`): a tenant, an app registration's GUID, a
/// cloud, and a group's GUID when it names one.
pub fn validate(settings: &Settings) -> Result<(), String> {
    validate_tenant_id(&settings.config_text("tenantId"))?;
    validate_guid(&settings.config_text("clientId"), "Application (client) ID")?;
    MicrosoftCloud::resolve(&settings.config_text("cloud"))?;
    let group_id = settings.config_text("groupId");
    if !group_id.is_empty() {
        validate_guid(&group_id, "Group object ID")?;
    }
    Ok(())
}

/// One person whose Copilot use is read (`GraphPerson`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GraphPerson {
    /// Their Entra id.
    pub id: String,
    /// Their email, or their sign-in name.
    pub email: String,
    /// Their name.
    pub name: String,
}

/// Microsoft Graph, as the app registration reads it (`GraphCopilotClient`).
pub struct GraphCopilotClient<'a> {
    transport: &'a dyn ConnectorTransport,
    tokens: EntraTokenClient<'a>,
    cloud: MicrosoftCloud,
    client_secret: String,
    timeout: Option<Duration>,
    requests: usize,
}

/// A client holds a secret and tokens: only how much it read is printed.
impl std::fmt::Debug for GraphCopilotClient<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GraphCopilotClient")
            .field("cloud", &self.cloud)
            .field("requests", &self.requests)
            .finish_non_exhaustive()
    }
}

/// A setting refused before anyone is asked, as a read's failure.
fn refused(message: String, secrets: &[String]) -> LlmProviderError {
    LlmProviderError::new(&message, FailureKind::Settings, secrets)
}

impl<'a> GraphCopilotClient<'a> {
    /// A client of the connection's app registration.
    ///
    /// # Errors
    ///
    /// A setting that cannot sign in, said for the form.
    pub fn new(
        transport: &'a dyn ConnectorTransport,
        settings: &Settings,
        timeout: Option<Duration>,
    ) -> Result<Self, String> {
        let cloud = MicrosoftCloud::resolve(&settings.config_text("cloud"))?;
        let client_secret = settings.secret_text("clientSecret");
        let tokens = EntraTokenClient::new(
            transport,
            &settings.config_text("tenantId"),
            &settings.config_text("clientId"),
            &client_secret,
            cloud,
            PROVIDER_TITLE,
            timeout,
        )?;
        Ok(Self {
            transport,
            tokens,
            cloud,
            client_secret,
            timeout,
            requests: 0,
        })
    }

    /// How many requests it made, its sign-ins included (`getRequestCount`).
    pub fn request_count(&self) -> usize {
        self.requests + self.tokens.requests
    }

    fn graph_base_url(&self) -> &'static str {
        self.cloud.endpoints().graph_base_url
    }

    /// `GET url` as the app registration.
    async fn get(&mut self, url: &str, step: &str) -> Result<Map<String, Value>, LlmProviderError> {
        let token = self.tokens.access_token(self.graph_base_url()).await?;
        self.requests += 1;
        let secrets = [self.client_secret.clone(), token.clone()];
        get_json(
            self.transport,
            url,
            &[
                ("Authorization", format!("Bearer {token}")),
                ("Accept", "application/json".to_string()),
            ],
            self.timeout,
            Step {
                step,
                provider_title: PROVIDER_TITLE,
                secret_values: &secrets,
            },
        )
        .await
    }

    /// The next page's link, followed only when it stays on the Graph host (`nextLinkOf`).
    fn next_link_of(&self, response: &Map<String, Value>, current: &str) -> String {
        let next = read_text(response.get("@odata.nextLink"));
        if next.is_empty() || next == current {
            return String::new();
        }
        let host = |url: &str| {
            url::Url::parse(url)
                .ok()
                .map(|url| url.host_str().map(str::to_string))
        };
        match (host(&next), host(self.graph_base_url())) {
            (Some(Some(next_host)), Some(Some(graph_host))) if next_host == graph_host => next,
            _ => String::new(),
        }
    }

    /// One enabled person of a page (`readPerson`).
    fn read_person(raw: &Value) -> Option<GraphPerson> {
        let id = read_text(raw.get("id"));
        if id.is_empty() || raw.get("accountEnabled") == Some(&Value::Bool(false)) {
            return None;
        }
        let mail = read_text(raw.get("mail"));
        Some(GraphPerson {
            id,
            email: if mail.is_empty() {
                read_text(raw.get("userPrincipalName"))
            } else {
                mail
            },
            name: read_text(raw.get("displayName")),
        })
    }

    /// The people whose Copilot use is read: everyone in the tenant, or the members of one group
    /// (nested groups included), enabled accounts only, by id (`listPeople`).
    ///
    /// # Errors
    ///
    /// A group that is no GUID, or Graph's refusal.
    pub async fn list_people(
        &mut self,
        group_id: &str,
    ) -> Result<Vec<GraphPerson>, LlmProviderError> {
        if !group_id.is_empty() {
            validate_guid(group_id, "Group object ID")
                .map_err(|message| refused(message, std::slice::from_ref(&self.client_secret)))?;
        }
        let query = build_query_string(&[
            (
                "$select",
                "id,mail,userPrincipalName,displayName,accountEnabled".to_string(),
            ),
            ("$top", USERS_PAGE_SIZE.to_string()),
        ]);
        let mut url = if group_id.is_empty() {
            format!("{}/v1.0/users?{query}", self.graph_base_url())
        } else {
            format!(
                "{}/v1.0/groups/{}/transitiveMembers/microsoft.graph.user?{query}",
                self.graph_base_url(),
                encode_uri_component(group_id)
            )
        };
        let mut people = Vec::new();
        for _ in 0..MAX_USER_PAGES {
            if url.is_empty() {
                break;
            }
            let response = self.get(&url, "people request").await?;
            people.extend(
                read_array(response.get("value"))
                    .iter()
                    .filter_map(Self::read_person),
            );
            url = self.next_link_of(&response, &url);
        }
        people.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(people)
    }

    /// One person's Copilot interactions created in `(start, end)` (`listInteractions`).
    ///
    /// # Errors
    ///
    /// A user id that would change the path, or Graph's refusal.
    pub async fn list_interactions(
        &mut self,
        user_id: &str,
        start: DateTime<Utc>,
        end: DateTime<Utc>,
    ) -> Result<Vec<Map<String, Value>>, LlmProviderError> {
        if user_id.is_empty() || user_id.contains('/') || user_id.contains('?') {
            return Err(refused(
                "Not a Microsoft Entra user id.".to_string(),
                std::slice::from_ref(&self.client_secret),
            ));
        }
        let query = build_query_string(&[
            (
                "$filter",
                format!(
                    "createdDateTime gt {} and createdDateTime lt {}",
                    iso(start),
                    iso(end)
                ),
            ),
            ("$top", INTERACTIONS_PAGE_SIZE.to_string()),
        ]);
        let mut url = format!(
            "{}/v1.0/copilot/users/{}/interactionHistory/getAllEnterpriseInteractions?{query}",
            self.graph_base_url(),
            encode_uri_component(user_id)
        );
        let mut interactions = Vec::new();
        for _ in 0..MAX_INTERACTION_PAGES {
            if url.is_empty() {
                break;
            }
            let response = self.get(&url, "interactions request").await?;
            interactions.extend(
                read_array(response.get("value"))
                    .iter()
                    .map(|interaction| read_object(Some(interaction))),
            );
            url = self.next_link_of(&response, &url);
        }
        Ok(interactions)
    }
}

/// Where an interaction happened, from its `appClass` (`appNameOf`): the app people know, or the
/// class's last word.
pub fn app_name_of(app_class: &str) -> String {
    let last = app_class.rsplit('.').next().unwrap_or_default();
    let lower = last.to_lowercase();
    APP_NAMES
        .iter()
        .find(|(class, _)| *class == lower)
        .map_or_else(|| last.to_string(), |(_, name)| (*name).to_string())
}

/// A tag's name as written (`<br/>` is `br`, `</P>` is `p`); `""` for a comment (`tagNameOf`).
pub fn tag_name_of(markup: &str) -> String {
    let rest = markup.get(1..).unwrap_or_default();
    let rest = rest.strip_prefix('/').unwrap_or(rest);
    rest.chars()
        .take_while(char::is_ascii_alphanumeric)
        .collect::<String>()
        .to_lowercase()
}

/// Copilot's HTML as lines of text (`readHtmlText`): paragraphs and line breaks end a line, list
/// items and table rows start one, cells are set apart, every other tag goes, script and style
/// go whole, and blank lines are kept one at a time.
pub fn read_html_text(html: &str) -> String {
    let html = JsString::from(html);
    let replace = |markup: JsStr<'_>| -> JsString {
        let markup = markup.to_string();
        let name = tag_name_of(&markup);
        let is_end_tag = markup.get(1..2) == Some("/");
        let replacement = if LINE_ENDING_TAGS.contains(&name.as_str())
            || (!is_end_tag && LINE_STARTING_TAGS.contains(&name.as_str()))
        {
            "\n"
        } else if !is_end_tag && CELL_TAGS.contains(&name.as_str()) {
            " "
        } else {
            ""
        };
        JsString::from(replacement)
    };
    let text = replace_html_markup(html.as_js(), &replace, true).to_string();
    let mut lines: Vec<String> = Vec::new();
    for raw in text.split('\n') {
        let line = raw.trim();
        if !line.is_empty() || lines.last().is_some_and(|last| !last.is_empty()) {
            lines.push(line.to_string());
        }
    }
    while lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }
    lines.join("\n")
}

/// The few entities Copilot's HTML uses, read back as the characters they are
/// (`decodeEntities`).
pub fn decode_entities(text: &str) -> String {
    text.replace("&nbsp;", " ")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&amp;", "&")
}

/// The text blocks of an adaptive card, in order (`readAdaptiveCardText`): Copilot often answers
/// with a card whose body holds the answer, the message body holding only an `<attachment>`
/// placeholder. The block Copilot names `MessageTextField` is the answer itself, when there is
/// one.
pub fn read_adaptive_card_text(content: &Value) -> String {
    let parsed;
    let card = match content {
        Value::String(text) => match serde_json::from_str::<Value>(text) {
            Ok(card) => {
                parsed = card;
                &parsed
            }
            Err(_) => return String::new(),
        },
        other => other,
    };
    let mut texts = Vec::new();
    let mut message_field = String::new();
    let mut stack: Vec<&Value> = vec![card];
    let mut visited = 0;
    while let Some(node) = stack.pop() {
        if visited >= MAX_CARD_NODES {
            break;
        }
        visited += 1;
        if let Value::Array(items) = node {
            stack.extend(items.iter().rev());
            continue;
        }
        if read_text(node.get("type")) == "TextBlock" {
            let text = read_text(node.get("text"));
            if !text.is_empty() {
                if read_text(node.get("id")) == "MessageTextField" {
                    message_field.clone_from(&text);
                }
                texts.push(text);
            }
        }
        for key in ["body", "items", "columns", "rows", "cells"] {
            if let Some(child) = node.get(key) {
                stack.push(child);
            }
        }
    }
    if message_field.is_empty() {
        texts.join("\n\n")
    } else {
        message_field
    }
}

/// `text` without its tags, comments, declarations and processing instructions, read narrowly
/// (Node's `removeMarkupFromText`): one starts at a `<` before a letter, `/` and a letter, `!` or
/// `?`, holds no `<`, and ends at the first `>`. Any other `<` is the writer's own, and stays:
/// `latency < 200ms`. Taking one out can join the text either side into another, which goes too.
fn remove_markup_from_text(text: &str) -> String {
    let mut kept = String::with_capacity(text.len());
    // Where each `<` still waiting for a `>` was kept, the innermost last.
    let mut open: Vec<usize> = Vec::new();
    for character in text.chars() {
        match (character, open.last().copied()) {
            ('<', _) => open.push(kept.len()),
            ('>', Some(at)) if starts_markup(&kept[at + 1..]) => {
                kept.truncate(at);
                open.pop();
                continue;
            }
            // The innermost `<` starts nothing, so none before it ever can.
            ('>', _) => open.clear(),
            _ => {}
        }
        kept.push(character);
    }
    kept
}

/// Whether what follows a `<` starts markup.
fn starts_markup(after: &str) -> bool {
    let mut bytes = after.bytes();
    match bytes.next() {
        Some(b'!' | b'?') => true,
        Some(b'/') => bytes.next().is_some_and(|byte| byte.is_ascii_alphabetic()),
        Some(byte) => byte.is_ascii_alphabetic(),
        None => false,
    }
}

/// What an interaction said, as plain text (`readInteractionText`): HTML read as lines, plain
/// text with only its real tags taken out, so a `<` a person typed stays; an empty body answered
/// by its adaptive card.
pub fn read_interaction_text(interaction: &Map<String, Value>) -> String {
    let body = read_object(interaction.get("body"));
    let content = read_text(body.get("content"));
    let is_html = read_text(body.get("contentType")).to_lowercase() == "html";
    let text = decode_entities(&if is_html {
        read_html_text(&content)
    } else {
        remove_markup_from_text(&content)
    })
    .trim()
    .to_string();
    if !text.is_empty() {
        return text;
    }
    for attachment in read_array(interaction.get("attachments")) {
        if read_text(attachment.get("contentType")) == ADAPTIVE_CARD_TYPE {
            let card_text =
                read_adaptive_card_text(attachment.get("content").unwrap_or(&Value::Null));
            if !card_text.is_empty() {
                return card_text;
            }
        }
    }
    String::new()
}

/// One interaction as a message, or none when it has no id or time (`toMessage`). Files and
/// pages it referenced are named, never read.
fn to_message(interaction: &Map<String, Value>, role: ChatRole) -> Option<ChatMessage> {
    let id = read_text(interaction.get("id"));
    let created_at = parse_time(&read_text(interaction.get("createdDateTime")))?;
    if id.is_empty() {
        return None;
    }
    let mut parts = Vec::new();
    let text = read_interaction_text(interaction);
    if !text.is_empty() {
        parts.push(ChatPart::new(ChatPartKind::Text, text));
    }
    for link in read_array(interaction.get("links")) {
        let name = read_text(link.get("displayName"));
        if !name.is_empty() {
            parts.push(ChatPart::new(ChatPartKind::File, name));
        }
    }
    Some(ChatMessage {
        id,
        role,
        created_at,
        parts,
    })
}

/// One person's interactions as turns (`buildTurns`): everything that shares a `requestId` is one
/// turn, its prompts the question and its answers the answer. A prompt whose answer is not
/// recorded yet waits an hour.
pub fn build_turns(
    person: &GraphPerson,
    interactions: &[Map<String, Value>],
    now: DateTime<Utc>,
) -> Vec<ChatTurn> {
    // In the order each request first appears, as a JavaScript Map keeps it.
    let mut order: Vec<String> = Vec::new();
    let mut groups: HashMap<String, Vec<&Map<String, Value>>> = HashMap::new();
    for interaction in interactions {
        let request_id = read_text(interaction.get("requestId"));
        let key = if request_id.is_empty() {
            read_text(interaction.get("id"))
        } else {
            request_id
        };
        if key.is_empty() {
            continue;
        }
        let group = groups.entry(key.clone()).or_default();
        if group.is_empty() {
            order.push(key);
        }
        group.push(interaction);
    }
    let mut turns = Vec::new();
    for request_id in order {
        let Some(group) = groups.get(&request_id) else {
            continue;
        };
        let mut question = Vec::new();
        let mut answer = Vec::new();
        for interaction in group {
            let is_prompt = read_text(interaction.get("interactionType")) == "userPrompt";
            let role = if is_prompt {
                ChatRole::User
            } else {
                ChatRole::Assistant
            };
            if let Some(message) = to_message(interaction, role) {
                if is_prompt {
                    question.push(message);
                } else {
                    answer.push(message);
                }
            }
        }
        question.sort_by_key(|message: &ChatMessage| message.created_at);
        answer.sort_by_key(|message: &ChatMessage| message.created_at);
        let (Some(first), Some(last)) = (
            question.first().or(answer.first()).map(|m| m.created_at),
            answer.last().or(question.last()).map(|m| m.created_at),
        ) else {
            continue;
        };
        if answer.is_empty() && now - last < UNANSWERED_AFTER {
            continue;
        }
        let sample = group[0];
        let session_id = read_text(sample.get("sessionId"));
        turns.push(ChatTurn {
            conversation_id: if session_id.is_empty() {
                request_id.clone()
            } else {
                session_id
            },
            turn_id: request_id,
            conversation_title: String::new(),
            person_email: person.email.clone(),
            person_id: person.id.clone(),
            person_name: person.name.clone(),
            model: MICROSOFT_365_COPILOT_MODEL.to_string(),
            app: app_name_of(&read_text(sample.get("appClass"))),
            started_at: first,
            ended_at: last,
            question,
            answer,
            url: String::new(),
        });
    }
    turns.sort_by_key(|turn| turn.started_at);
    turns
}

/// The interactions of one time window for everyone, as turns (`fetchChats`): a window a previous
/// read stopped in is resumed at its next person, else the next window opens two hours before
/// the cursor (or at the backfill's start) and ends at the read's window end. A read that
/// reaches its request or time budget stops between people.
///
/// # Errors
///
/// Graph's refusal, or a setting that cannot sign in.
pub async fn fetch_chats(
    settings: &Settings,
    options: &ChatFetchOptions<'_>,
) -> Result<ChatFetch, LlmProviderError> {
    let secrets = settings.secret_values();
    let mut client = GraphCopilotClient::new(options.transport, settings, options.timeout)
        .map_err(|message| refused(message, &secrets))?;
    let started = Instant::now();
    let state = &options.state;
    let resumed = match (&state.window_start, &state.window_end) {
        (Some(start), Some(end)) => parse_time(start).zip(parse_time(end)),
        _ => None,
    };
    let (window_start, window_end) = match resumed {
        Some(window) => window,
        None => (
            state
                .cursor
                .as_deref()
                .and_then(parse_time)
                .map_or(options.backfill_start, |cursor| cursor - WINDOW_OVERLAP),
            options.window_end,
        ),
    };
    if window_end <= window_start {
        return Ok(ChatFetch {
            turns: Vec::new(),
            deleted_conversation_ids: Vec::new(),
            complete: true,
            next_state: PullState {
                cursor: state.cursor.clone(),
                ..PullState::default()
            },
            request_count: 0,
            warnings: Vec::new(),
        });
    }
    let people = client.list_people(&settings.config_text("groupId")).await?;
    let mut turns = Vec::new();
    let first = if resumed.is_some() {
        usize::try_from(state.next_index.unwrap_or(0)).unwrap_or(usize::MAX)
    } else {
        0
    };
    for (index, person) in people.iter().enumerate().skip(first) {
        if client.request_count() >= options.max_requests
            || started.elapsed() >= options.max_duration
        {
            return Ok(ChatFetch {
                turns,
                deleted_conversation_ids: Vec::new(),
                complete: false,
                next_state: PullState {
                    cursor: state.cursor.clone(),
                    window_start: Some(iso(window_start)),
                    window_end: Some(iso(window_end)),
                    next_index: u64::try_from(index).ok(),
                    ..PullState::default()
                },
                request_count: client.request_count(),
                warnings: Vec::new(),
            });
        }
        let interactions = client
            .list_interactions(&person.id, window_start, window_end)
            .await?;
        turns.extend(build_turns(person, &interactions, options.now));
    }
    Ok(ChatFetch {
        turns,
        deleted_conversation_ids: Vec::new(),
        complete: true,
        next_state: PullState {
            cursor: Some(iso(window_end)),
            ..PullState::default()
        },
        request_count: client.request_count(),
        warnings: Vec::new(),
    })
}

/// A small real read (`testConnection`): the people, and one person's conversations of the last
/// [`LLM_CONNECTION_TEST_DAYS`] days, which proves the Copilot permission without reading
/// everyone's. Counts only: nothing anyone wrote is returned. Never fails: a failure is a result
/// with status `fail`.
pub async fn test_connection(
    settings: &Settings,
    transport: &dyn ConnectorTransport,
    now: DateTime<Utc>,
    timeout: Option<Duration>,
) -> TestResult {
    let started = Instant::now();
    let elapsed = || u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    let provider = settings.provider.as_str();
    let secrets = settings.secret_values();
    let mut client = match GraphCopilotClient::new(transport, settings, timeout) {
        Ok(client) => client,
        Err(message) => {
            return from_error(
                provider,
                &TestFailure::Settings(message),
                &secrets,
                elapsed(),
            )
        }
    };
    let read = async {
        let people = client.list_people(&settings.config_text("groupId")).await?;
        let mut conversations = 0;
        if let Some(first) = people.first() {
            let interactions = client
                .list_interactions(
                    &first.id,
                    now - chrono::Duration::days(LLM_CONNECTION_TEST_DAYS),
                    now,
                )
                .await?;
            conversations = interactions
                .iter()
                .map(|interaction| read_text(interaction.get("sessionId")))
                .collect::<HashSet<String>>()
                .len();
        }
        Ok::<_, LlmProviderError>((conversations, people.len()))
    };
    match read.await {
        Ok((conversations, people)) => from_chats(
            provider,
            conversations,
            people,
            LLM_CONNECTION_TEST_DAYS,
            elapsed(),
        ),
        Err(error) if error.kind == FailureKind::Settings && error.status_code.is_none() => {
            from_error(
                provider,
                &TestFailure::Settings(error.message),
                &secrets,
                elapsed(),
            )
        }
        Err(error) => from_error(provider, &TestFailure::Provider(error), &secrets, elapsed()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn copilots_html_reads_as_lines_of_text() {
        assert_eq!(
            read_html_text("<p>one<br/>two</p><ul><li>a</li><li>b</li></ul>"),
            "one\ntwo\n\na\nb"
        );
        assert_eq!(
            read_html_text(
                "<table><tr><th>Day</th><th>Calls</th></tr><tr><td>Mon</td><td>12</td></tr></table>"
            ),
            "Day Calls\nMon 12"
        );
        // Scripts and styles go whole.
        assert_eq!(
            read_html_text("<style>p { x: 1 }</style><p>kept</p><script>x()</script>"),
            "kept"
        );
        assert_eq!(
            decode_entities("a &lt;b&gt; &amp;amp; &quot;c&quot; &#39;d&#39;&nbsp;e"),
            "a <b> &amp; \"c\" 'd' e"
        );
    }

    #[test]
    fn plain_text_keeps_a_less_than_sign_a_person_typed() {
        assert_eq!(
            remove_markup_from_text("Is latency < 200ms <b>in</b> the <!-- x --> report?"),
            "Is latency < 200ms in the  report?"
        );
        // Taking a tag out can make another one, which goes too.
        assert_eq!(
            remove_markup_from_text("<scr<script>ipt>alert(1)"),
            "alert(1)"
        );
        assert_eq!(remove_markup_from_text("a <3 b"), "a <3 b");
    }

    #[test]
    fn tag_and_app_names_are_read_as_they_are_written() {
        assert_eq!(tag_name_of("<br/>"), "br");
        assert_eq!(tag_name_of("</P>"), "p");
        assert_eq!(tag_name_of("<li class=\"x\">"), "li");
        assert_eq!(tag_name_of("<!-- c -->"), "");
        for (class, name) in [
            ("IPM.SkypeTeams.Message.Copilot.Word", "Word"),
            ("IPM.SkypeTeams.Message.Copilot.BizChat", "Copilot Chat"),
            ("IPM.SkypeTeams.Message.Copilot.Teams", "Teams"),
            ("IPM.SkypeTeams.Message.Copilot.Designer", "Designer"),
        ] {
            assert_eq!(app_name_of(class), name);
        }
    }

    #[test]
    fn a_card_without_a_message_field_reads_as_its_text_blocks_and_a_broken_one_as_nothing() {
        let card = json!({ "type": "AdaptiveCard", "body": [
            { "type": "TextBlock", "text": "First" },
            { "type": "ColumnSet", "columns": [
                { "type": "Column", "items": [{ "type": "TextBlock", "text": "Second" }] }
            ] }
        ] });
        assert_eq!(read_adaptive_card_text(&card), "First\n\nSecond");
        assert_eq!(read_adaptive_card_text(&json!("{not json")), "");
        // A card given as its JSON text is read the same way.
        assert_eq!(
            read_adaptive_card_text(&Value::String(card.to_string())),
            "First\n\nSecond"
        );
    }

    #[test]
    fn a_prompt_with_no_answer_for_an_hour_is_a_turn_of_its_own() {
        let person = GraphPerson {
            id: "u-1".to_string(),
            email: "ana@contoso.com".to_string(),
            name: "Ana".to_string(),
        };
        let prompt = |id: &str, request: &str, at: &str| {
            json!({ "id": id, "requestId": request, "sessionId": "s", "interactionType": "userPrompt",
                    "appClass": "IPM.SkypeTeams.Message.Copilot.Teams", "createdDateTime": at,
                    "body": { "contentType": "text", "content": "And tomorrow?" } })
            .as_object()
            .cloned()
            .unwrap_or_default()
        };
        let interactions = [prompt("i5", "r3", "2026-10-19T11:50:00Z")];
        let now = |at: &str| parse_time(at).unwrap_or_default();
        assert!(build_turns(&person, &interactions, now("2026-10-19T12:00:00Z")).is_empty());
        let turns = build_turns(&person, &interactions, now("2026-10-19T12:50:00Z"));
        assert_eq!(turns.len(), 1);
        assert_eq!(turns[0].turn_id, "r3");
        assert!(turns[0].answer.is_empty());
        assert_eq!(turns[0].app, "Teams");
        // An answer whose prompt fell before the window is still a turn.
        let answer = json!({ "id": "i2", "requestId": "r1", "sessionId": "s1",
                             "interactionType": "aiResponse", "createdDateTime": "2026-10-19T09:00:05Z",
                             "body": { "contentType": "html", "content": "<p>Yes.</p>" } })
        .as_object()
        .cloned()
        .unwrap_or_default();
        let turns = build_turns(&person, &[answer], now("2026-10-19T12:00:00Z"));
        assert_eq!(turns.len(), 1);
        assert!(turns[0].question.is_empty());
        assert_eq!(turns[0].conversation_id, "s1");
    }
}
