//! Chat AI interface and Slack / Microsoft Teams answer formatting (`#15091`).
//!
//! `ou-notifications` owns the Slack and Microsoft Teams webhook/event handlers without
//! depending on `ou-ai`: [`ChatAiAnswerer`] is the pluggable trait that `ou-ai` implements
//! (`ou_ai::chat_ops::LiveChatAiAnswerer`) and `ou-app` injects into
//! [`crate::router::NotificationRouterState::chat_ai`].
//!
//! Formatting, mention/HTML stripping, conversation history assembly, and Microsoft Teams
//! Store AI-content labeling mirror Node's `SlackAPI`, `MicrosoftTeams`,
//! `MicrosoftTeamsAiAnswer`, `MicrosoftTeamsMentionText`, `WorkspaceAiAnswerSources`, and
//! `HtmlMarkup.removeHtmlMarkup`.

use crate::slack::markdown_to_slack_mrkdwn;
use async_trait::async_trait;
use chrono::DateTime;
use ou_db_pg::InteractionProps;
use ou_markdown::{escape_markdown_inline, FeedMarkdown};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use uuid::Uuid;

/// Immediate ephemeral acknowledgement for `/oneuptime ask <question>` when `response_url` is set.
pub const SLACK_AI_SLASH_ACK_TEXT: &str = "On it… :hourglass_flowing_sand:";

/// Transient thread placeholder posted while OneUptime AI writes a Slack answer.
pub const SLACK_AI_PLACEHOLDER_TEXT: &str = "Looking into it… :hourglass_flowing_sand:";

/// Fallback Slack reply when OneUptime AI fails with an unexpected error.
pub const SLACK_AI_FAILED_TEXT: &str =
    "Sorry, I ran into a problem answering that. Please try again in a minute.";

/// Transient channel placeholder posted while OneUptime AI writes a Microsoft Teams answer.
pub const TEAMS_AI_ACK_TEXT: &str = "Looking into it…";

/// Fallback Microsoft Teams reply when OneUptime AI fails with an unexpected error.
pub const TEAMS_AI_FAILED_TEXT: &str =
    "Sorry, I ran into a problem answering that question. Please try again later.";

/// Help pointer appended to Microsoft Teams AI refusals (`MicrosoftTeams.HELP_POINTER`).
pub const TEAMS_HELP_POINTER: &str = "Type **help** to see the other commands.";

/// Default product name when installation branding is not overridden.
pub const DEFAULT_PRODUCT_NAME: &str = "OneUptime";

/// Maximum prior conversation turns kept from Slack or Microsoft Teams history.
pub const MAX_HISTORY_TURNS: usize = 12;

/// Cache TTL for remembering which project answered a Microsoft Teams AI message (30 days).
pub const TEAMS_ANSWER_PROJECT_TTL_SECS: u64 = 30 * 24 * 60 * 60;

const TEAMS_ANSWER_PROJECT_NAMESPACE: &str = "microsoft-teams-ai-answer-project";
const TEAMS_MESSAGE_ID_MAX_LEN: usize = 200;

/// Which chat surface a question came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChatAiSurface {
    /// Slack (`app_mention`, DM `message`, or `/oneuptime ask`).
    Slack {
        /// Slash command this workspace runs OneUptime with (e.g. `"/oneuptime"`).
        command: Option<String>,
    },
    /// Microsoft Teams (`personal` chat, `groupChat`, or `channel` mention).
    MicrosoftTeams {
        /// Bot display name as Microsoft Teams shows it.
        bot_name: Option<String>,
    },
}

/// Speaker role of a prior conversation turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatAiRole {
    /// Message authored by a human participant.
    User,
    /// Message authored by the OneUptime bot.
    Assistant,
}

/// One prior turn in a Slack thread/DM or Microsoft Teams chat/channel thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatAiTurn {
    /// Who spoke.
    pub role: ChatAiRole,
    /// Plain/cleaned message text.
    pub content: String,
}

/// A question from Slack or Microsoft Teams to be answered by OneUptime AI.
#[derive(Debug, Clone)]
pub struct ChatAiRequest {
    /// Resolved OneUptime project ID.
    pub project_id: Uuid,
    /// Linked OneUptime user ID of the person asking.
    pub user_id: Uuid,
    /// Real member permission props; read-only tools and channel-record lookup run under these.
    pub props: InteractionProps,
    /// Cleaned question text (with `@mention` tags removed).
    pub question: String,
    /// Oldest-first prior turns (excluding current message and transient acks).
    pub history: Vec<ChatAiTurn>,
    /// Chat surface metadata used for prompt action guidance and `LlmLog.feature`.
    pub surface: ChatAiSurface,
    /// Channel ID where the question was asked (`None` for DMs / personal chats).
    pub channel_id: Option<String>,
}

/// One server-minted tool citation returned alongside a chat AI answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatAiCitation {
    /// Human-readable citation label (e.g. `"Incidents"`, `"Monitors"`).
    pub label: String,
    /// Number of rows returned by the read query.
    pub row_count: u64,
}

/// Finished read-only answer produced by OneUptime AI for a chat question.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatAiAnswer {
    /// Raw Markdown answer written by the model (before chat-specific sanitization).
    pub content_in_markdown: String,
    /// Server-minted citations for the queries run.
    pub citations: Vec<ChatAiCitation>,
    /// Optional run-limit stop note in Markdown (appended after model-text sanitization so its
    /// Dashboard settings link stays clickable).
    pub stop_note_in_markdown: Option<String>,
}

/// Result of attempting to answer a chat question with OneUptime AI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChatAiOutcome {
    /// The assistant produced an answer.
    Answered(ChatAiAnswer),
    /// Explicit policy refusal (AI disabled, daily AI limit reached, AI credits used up).
    Refused(String),
    /// Unexpected provider or internal failure (callers show a generic retry message).
    Failed,
}

/// Pluggable OneUptime AI responder wired into [`crate::router::NotificationRouterState`].
#[async_trait]
pub trait ChatAiAnswerer: Send + Sync + std::fmt::Debug {
    /// Runs pre-checks before posting any placeholder or typing indicator: project AI kill switch,
    /// project daily AI limits, and project AI credits (`WorkspaceAiRefusal`).
    ///
    /// Returns `Some(refusal_message)` when the question must be refused up front.
    async fn check_before_answering(&self, project_id: Uuid) -> Option<String>;

    /// Answers a chat question with read-only observability tools and external read-only MCP
    /// servers under the caller's real project permissions.
    async fn answer_question(&self, request: ChatAiRequest) -> ChatAiOutcome;
}

/// Appends the Slack slash-command help pointer to a refusal and converts to Slack mrkdwn
/// (`SlackAPI.withHelpPointer`).
pub fn slack_with_help_pointer(refusal: &str, help_command: &str) -> String {
    let code = FeedMarkdown::code(help_command);
    let md = format!(
        "{} Run {} to see the other commands.",
        escape_markdown_inline(refusal),
        code.as_str()
    );
    markdown_to_slack_mrkdwn(&md)
}

/// Appends the Microsoft Teams help pointer to a refusal.
pub fn teams_with_help_pointer(refusal: &str) -> String {
    format!("{} {TEAMS_HELP_POINTER}", escape_markdown_inline(refusal))
}

/// Formats citation source lines (`WorkspaceAiAnswerSources.getLines`):
/// `• <label> (1 row)` / `• <label> (N rows)`.
pub fn format_source_lines(citations: &[ChatAiCitation]) -> Vec<String> {
    citations
        .iter()
        .map(|citation| {
            let label = FeedMarkdown::text_with_code(&citation.label);
            let rows = if citation.row_count == 1 {
                "1 row".to_owned()
            } else {
                format!("{} rows", citation.row_count)
            };
            format!("• {} ({rows})", label.as_str())
        })
        .collect()
}

/// Formats a finished AI answer for Slack (`SlackAPI.getAiOpsAnswerMarkdown`) as Markdown ready
/// for [`markdown_to_slack_mrkdwn`].
///
/// Order matches Node verbatim:
/// 1. `FeedMarkdown::ai_written(content)` (neutralizes mentions, images, deceptive links, HTML)
/// 2. `stop_note_in_markdown` appended unescaped so its Dashboard settings link stays clickable
/// 3. `**Sources**` footer from server-minted citations
pub fn format_slack_answer(answer: &ChatAiAnswer) -> String {
    let safe = FeedMarkdown::ai_written(&answer.content_in_markdown);
    let mut out = safe.as_str().to_owned();

    if let Some(stop_note) = answer
        .stop_note_in_markdown
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if out.trim().is_empty() {
            out = stop_note.to_owned();
        } else {
            out.push_str("\n\n");
            out.push_str(stop_note);
        }
    }

    if !answer.citations.is_empty() {
        let lines = format_source_lines(&answer.citations);
        out.push_str("\n\n**Sources**\n");
        out.push_str(&lines.join("\n"));
    }

    out
}

/// Returns the Microsoft Teams AI disclosure notice appended under every AI answer
/// (`MicrosoftTeamsAiAnswer.getNotice`).
pub fn teams_ai_notice(product_name: &str) -> String {
    let name = product_name.trim();
    let name = if name.is_empty() {
        DEFAULT_PRODUCT_NAME
    } else {
        name
    };
    format!(
        "_Written by {} AI, which can make mistakes: check important details before you act on them. Use 👎 to report an answer that is wrong or inappropriate._",
        escape_markdown_inline(name)
    )
}

/// Formats a finished AI answer for Microsoft Teams (`MicrosoftTeams.answerObservabilityQuestion`).
///
/// Order matches Node verbatim:
/// 1. `FeedMarkdown::ai_written_for_teams(content)` (neutralizes HTML/mentions even inside fences)
/// 2. `stop_note_in_markdown` appended unescaped so its Dashboard settings link stays clickable
/// 3. `**Sources**` footer from server-minted citations
/// 4. Optional chosen-project note (`MicrosoftTeamsProjectChoice.getAnsweredInNote`)
/// 5. Mandatory Teams Store AI disclosure notice (`MicrosoftTeamsAiAnswer.getNotice`)
pub fn format_teams_answer(
    answer: &ChatAiAnswer,
    product_name: &str,
    chosen_project_name: Option<&str>,
    is_personal: bool,
) -> String {
    let safe = FeedMarkdown::ai_written_for_teams(&answer.content_in_markdown);
    let mut out = safe.as_str().to_owned();

    if let Some(stop_note) = answer
        .stop_note_in_markdown
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if out.trim().is_empty() {
            out = stop_note.to_owned();
        } else {
            out.push_str("\n\n");
            out.push_str(stop_note);
        }
    }

    if !answer.citations.is_empty() {
        let lines = format_source_lines(&answer.citations);
        out.push_str("\n\n**Sources**\n");
        out.push_str(&lines.join("\n"));
    }

    if let Some(project_name) = chosen_project_name.map(str::trim).filter(|s| !s.is_empty()) {
        let escaped = escape_markdown_inline(project_name);
        out.push_str("\n\n");
        if is_personal {
            out.push_str(&format!(
                "_Answered in **{escaped}**, the project you chose for this conversation._"
            ));
        } else {
            out.push_str(&format!(
                "_Answered in **{escaped}**, the project you chose for this conversation. @mention me with **Ask in another project** to ask it elsewhere._"
            ));
        }
    }

    out.push_str("\n\n");
    out.push_str(&teams_ai_notice(product_name));
    out
}

/// Builds the Bot Framework activity payload for an AI-generated Microsoft Teams answer
/// (`MicrosoftTeamsAiAnswer.toActivity`): carries Teams' native "AI generated" label and
/// 👍/👎 feedback loop.
pub fn teams_ai_answer_activity(text: &str) -> Value {
    json!({
        "type": "message",
        "text": text,
        "textFormat": "markdown",
        "entities": [
            {
                "type": "https://schema.org/Message",
                "@type": "Message",
                "@context": "https://schema.org",
                "additionalType": ["AIGeneratedContent"]
            }
        ],
        "channelData": {
            "feedbackLoop": {
                "type": "default"
            }
        }
    })
}

/// Removes Slack `<@USER>` / `<@USER|name>` mention tokens in linear time and collapses whitespace
/// runs (`SlackAPI.cleanSlackMessageText`).
pub fn clean_slack_message_text(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut stripped = String::with_capacity(text.len());
    let mut i = 0;

    while i < bytes.len() {
        if bytes[i] == b'<' && bytes.get(i + 1) == Some(&b'@') {
            if let Some(rel_end) = text[i + 2..].find('>') {
                stripped.push(' ');
                i = i + 2 + rel_end + 1;
                continue;
            }
        }
        if let Some(ch) = text[i..].chars().next() {
            stripped.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }

    collapse_whitespace(&stripped)
}

/// Returns `true` for the bot's transient acknowledgements (`"Looking into it…"`, `"On it…"`),
/// which must be excluded from conversation history (`SlackAPI.isTransientAckMessage`).
pub fn is_transient_ack_message(text: &str) -> bool {
    let normalized = text.trim().to_ascii_lowercase();
    normalized.starts_with("looking into it") || normalized.starts_with("on it")
}

/// Builds oldest-first prior turns from raw Slack `conversations.replies` or
/// `conversations.history` message JSON objects (`SlackAPI.buildHistoryFromSlackMessages`):
/// `messages`, the oldest first, up to the one that is answered now.
pub fn build_slack_history(
    messages: &[Value],
    bot_user_id: Option<&str>,
    current_message_ts: Option<&str>,
) -> Vec<ChatAiTurn> {
    let mut history = Vec::new();

    for message in messages {
        let ts = message.get("ts").and_then(Value::as_str);
        if let (Some(current), Some(msg_ts)) = (current_message_ts, ts) {
            if !current.is_empty() && msg_ts == current {
                break;
            }
        }

        let raw_text = message.get("text").and_then(Value::as_str).unwrap_or("");
        let content = clean_slack_message_text(raw_text);
        if content.is_empty() {
            continue;
        }

        let has_bot_id = message
            .get("bot_id")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty());
        let user = message.get("user").and_then(Value::as_str);
        let is_assistant =
            has_bot_id || bot_user_id.is_some_and(|bot| !bot.is_empty() && user == Some(bot));

        if is_assistant && is_transient_ack_message(&content) {
            continue;
        }

        history.push(ChatAiTurn {
            role: if is_assistant {
                ChatAiRole::Assistant
            } else {
                ChatAiRole::User
            },
            content,
        });
    }

    if history.len() > MAX_HISTORY_TURNS {
        history.drain(0..history.len() - MAX_HISTORY_TURNS);
    }

    history
}

/// Removes Microsoft Teams `<at>...</at>` and `<at id="...">...</at>` mention tags in linear time
/// (`MicrosoftTeamsMentionText.removeMentions`).
pub fn remove_teams_mentions(text: &str) -> String {
    const OPEN: &str = "<at";
    const CLOSE: &str = "</at>";

    if !text.contains(OPEN) {
        return text.to_owned();
    }

    let mut out = String::with_capacity(text.len());
    let mut kept_up_to = 0usize;
    let mut from = 0usize;

    while from < text.len() {
        let Some(rel_open) = text[from..].find(OPEN) else {
            break;
        };
        let open = from + rel_open;
        let after_open = open + OPEN.len();
        let Some(next) = text.as_bytes().get(after_open).copied() else {
            break;
        };

        // `<attachment>`, `<atom>`: another tag, not a mention.
        if next != b'>' && !matches!(next, b' ' | b'\t' | b'\n' | b'\r') {
            from = after_open;
            continue;
        }

        // End of opening tag: first `>` or `<` after `<at`.
        let mut open_end = None;
        for (offset, byte) in text.as_bytes()[after_open..].iter().enumerate() {
            if *byte == b'>' || *byte == b'<' {
                open_end = Some(after_open + offset);
                break;
            }
        }
        let Some(open_end) = open_end else {
            break;
        };
        if text.as_bytes().get(open_end) == Some(&b'<') {
            from = open_end;
            continue;
        }

        let Some(rel_name_end) = text[open_end + 1..].find('<') else {
            break;
        };
        let name_end = open_end + 1 + rel_name_end;
        if !text[name_end..].starts_with(CLOSE) {
            from = name_end;
            continue;
        }

        out.push_str(&text[kept_up_to..open]);
        kept_up_to = name_end + CLOSE.len();
        from = kept_up_to;
    }

    out.push_str(&text[kept_up_to..]);
    out
}

/// Removes HTML tags and comments in linear time (`HtmlMarkup.removeHtmlMarkup`), dropping any
/// unclosed `<` on its own so the returned text contains no `<` at all.
pub fn strip_html_markup(html: &str) -> String {
    let Some(first_open) = html.find('<') else {
        return html.to_owned();
    };
    let last_gt = html.rfind('>');
    let Some(last_gt) = last_gt else {
        return html.replace('<', "");
    };
    if last_gt < first_open {
        return html.replace('<', "");
    }

    let bytes = html.as_bytes();
    let mut out = String::with_capacity(html.len());
    let mut index = 0usize;
    // Cached tag-end lookup computed once from the back if any tag fails to close.
    let mut tag_ends: Option<(usize, Vec<Option<usize>>)> = None;
    let mut comment_close_cache: Option<Option<usize>> = None;

    while index < bytes.len() {
        let Some(rel_open) = html[index..].find('<') else {
            out.push_str(&html[index..]);
            break;
        };
        let open = index + rel_open;
        out.push_str(&html[index..open]);

        let end: Option<usize> = if open > last_gt {
            None
        } else if html[open..].starts_with("<!--") {
            let search_from = open + 2;
            let close_pos = match comment_close_cache {
                Some(Some(pos)) if pos >= search_from => Some(pos),
                Some(None) => None,
                _ => {
                    let found = html[search_from..].find("-->").map(|rel| search_from + rel);
                    comment_close_cache = Some(found);
                    found
                }
            };
            close_pos.map(|pos| pos + 3)
        } else if let Some((base, ref table)) = tag_ends {
            table.get(open + 1 - base).copied().flatten()
        } else {
            let scanned = scan_html_tag_end(bytes, open + 1);
            if scanned.is_none() {
                let computed = compute_html_tag_ends(bytes, open + 1);
                tag_ends = Some((open + 1, computed));
            }
            scanned
        };

        match end {
            Some(next) => index = next,
            None => index = open + 1,
        }
    }

    out
}

fn scan_html_tag_end(bytes: &[u8], body: usize) -> Option<usize> {
    let mut quote: Option<u8> = None;
    let mut value_next = false;

    for (offset, &b) in bytes[body..].iter().enumerate() {
        if let Some(q) = quote {
            if b == q {
                quote = None;
            }
            continue;
        }
        if b == b'>' {
            return Some(body + offset + 1);
        }
        if value_next && (b == b'"' || b == b'\'') {
            quote = Some(b);
            value_next = false;
            continue;
        }
        if b == b'=' {
            value_next = true;
        } else if !b.is_ascii_whitespace() {
            value_next = false;
        }
    }

    None
}

fn compute_html_tag_ends(bytes: &[u8], from: usize) -> Vec<Option<usize>> {
    let size = bytes.len().saturating_sub(from);
    let mut tag_ends: Vec<Option<usize>> = vec![None; size + 1];
    let mut value_ends: Vec<Option<usize>> = vec![None; size + 1];
    let mut next_dq: Option<usize> = None;
    let mut next_sq: Option<usize> = None;

    for entry in (0..size).rev() {
        let pos = from + entry;
        let b = bytes[pos];
        let next = entry + 1;
        match b {
            b'>' => {
                tag_ends[entry] = Some(pos + 1);
                value_ends[entry] = Some(pos + 1);
            }
            b'=' => {
                tag_ends[entry] = value_ends[next];
                value_ends[entry] = value_ends[next];
            }
            b'"' => {
                tag_ends[entry] = tag_ends[next];
                value_ends[entry] = next_dq.and_then(|close| tag_ends[close - from + 1]);
                next_dq = Some(pos);
            }
            b'\'' => {
                tag_ends[entry] = tag_ends[next];
                value_ends[entry] = next_sq.and_then(|close| tag_ends[close - from + 1]);
                next_sq = Some(pos);
            }
            b if b.is_ascii_whitespace() => {
                tag_ends[entry] = tag_ends[next];
                value_ends[entry] = value_ends[next];
            }
            _ => {
                tag_ends[entry] = tag_ends[next];
                value_ends[entry] = tag_ends[next];
            }
        }
    }

    tag_ends
}

/// Converts a Microsoft Teams HTML message body to plain text for AI history
/// (`MicrosoftTeams.toPlainTextFromTeamsMessageBody`).
pub fn to_plain_text_from_teams_message_body(raw_content: &str) -> String {
    let without_mentions = remove_teams_mentions(raw_content);
    let stripped = strip_html_markup(&without_mentions).replace("&nbsp;", " ");
    collapse_whitespace(&stripped)
}

/// Parses `messageid=<digits>` out of a Microsoft Teams channel thread conversation ID
/// (`<channelId>;messageid=<rootId>`).
pub fn parse_teams_thread_root_message_id(conversation_id: &str) -> Option<&str> {
    let marker = "messageid=";
    let start = conversation_id.find(marker)? + marker.len();
    let rest = &conversation_id[start..];
    let len = rest.bytes().take_while(u8::is_ascii_digit).count();
    (len > 0).then(|| &rest[..len])
}

/// Builds oldest-first prior turns from Microsoft Graph `/chats/.../messages` or
/// `/teams/.../channels/.../messages/.../replies` objects
/// (`MicrosoftTeams.getConversationHistoryTurns`).
pub fn build_teams_history(
    raw_messages: &[Value],
    bot_id: &str,
    current_message_id: &str,
) -> Vec<ChatAiTurn> {
    let mut mapped: Vec<(i64, ChatAiTurn)> = Vec::new();

    for message in raw_messages {
        let message_id = message.get("id").and_then(Value::as_str).unwrap_or("");
        if !message_id.is_empty()
            && !current_message_id.is_empty()
            && message_id == current_message_id
        {
            continue;
        }

        let raw_content = message
            .pointer("/body/content")
            .and_then(Value::as_str)
            .unwrap_or("");
        let content = to_plain_text_from_teams_message_body(raw_content);
        if content.is_empty() || content == TEAMS_AI_ACK_TEXT {
            continue;
        }

        let from_app_id = message
            .pointer("/from/application/id")
            .and_then(Value::as_str)
            .unwrap_or("");
        let from_user_id = message
            .pointer("/from/user/id")
            .and_then(Value::as_str)
            .unwrap_or("");
        let is_from_bot = !from_app_id.is_empty()
            || (!bot_id.is_empty() && (from_app_id == bot_id || from_user_id == bot_id));

        let created_at_ms = message
            .get("createdDateTime")
            .and_then(Value::as_str)
            .and_then(|ts| DateTime::parse_from_rfc3339(ts).ok())
            .map_or(0, |dt| dt.timestamp_millis());

        mapped.push((
            created_at_ms,
            ChatAiTurn {
                role: if is_from_bot {
                    ChatAiRole::Assistant
                } else {
                    ChatAiRole::User
                },
                content,
            },
        ));
    }

    mapped.sort_by_key(|(created_at_ms, _)| *created_at_ms);

    let turns: Vec<ChatAiTurn> = mapped.into_iter().map(|(_, turn)| turn).collect();
    if turns.len() > MAX_HISTORY_TURNS {
        turns[turns.len() - MAX_HISTORY_TURNS..].to_vec()
    } else {
        turns
    }
}

/// Computes the hashed cache key storing which project answered a Microsoft Teams AI message
/// (`MicrosoftTeamsAiAnswer.getAnswerKeyParts` + `WorkspaceProjectChoiceStore`).
pub fn teams_answer_project_cache_key(
    tenant_id: &str,
    conversation_id: &str,
    message_id: &str,
) -> Option<String> {
    let tenant = tenant_id.trim();
    let conv_base = conversation_id.split(';').next().unwrap_or("").trim();
    let msg: String = message_id.chars().take(TEAMS_MESSAGE_ID_MAX_LEN).collect();
    let msg = msg.trim();
    if tenant.is_empty() || conv_base.is_empty() || msg.is_empty() {
        return None;
    }
    let mut hasher = Sha256::new();
    hasher.update(tenant.as_bytes());
    hasher.update(b"\x1f");
    hasher.update(conv_base.as_bytes());
    hasher.update(b"\x1f");
    hasher.update(msg.as_bytes());
    let digest = hex::encode(hasher.finalize());
    Some(format!("{TEAMS_ANSWER_PROJECT_NAMESPACE}:{digest}"))
}

fn collapse_whitespace(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut in_space = false;
    for ch in input.chars() {
        if ch.is_whitespace() {
            if !out.is_empty() && !in_space {
                out.push(' ');
                in_space = true;
            }
        } else {
            out.push(ch);
            in_space = false;
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slack_answer_neutralizes_model_text_keeps_stop_note_link_and_formats_sources() {
        let answer = ChatAiAnswer {
            content_in_markdown: "Checkout is down <!channel> <script>alert(1)</script> [click](https://evil.test)"
                .to_owned(),
            citations: vec![
                ChatAiCitation {
                    label: "Incidents".to_owned(),
                    row_count: 1,
                },
                ChatAiCitation {
                    label: "Monitors".to_owned(),
                    row_count: 3,
                },
            ],
            stop_note_in_markdown: Some(
                "_Stopped at the project's limit. [Change it](https://app.test/dashboard/p1/settings/ai-features#LimitsPerRun)._"
                    .to_owned(),
            ),
        };

        let md = format_slack_answer(&answer);
        assert!(!md.contains("<!channel>"), "{md}");
        assert!(!md.contains("<script>"), "{md}");
        assert!(
            md.contains(
                "[Change it](https://app.test/dashboard/p1/settings/ai-features#LimitsPerRun)"
            ),
            "{md}"
        );
        assert!(
            md.contains("**Sources**\n• Incidents (1 row)\n• Monitors (3 rows)"),
            "{md}"
        );
        let slack = markdown_to_slack_mrkdwn(&md);
        assert!(slack.contains("\n*Sources*\n• Incidents"), "{slack}");
    }

    #[test]
    fn teams_answer_neutralizes_fenced_html_appends_sources_and_store_notice() {
        let answer = ChatAiAnswer {
            content_in_markdown: "Found an issue:\n```html\n<script>alert(1)</script>\n```"
                .to_owned(),
            citations: vec![ChatAiCitation {
                label: "Logs".to_owned(),
                row_count: 0,
            }],
            stop_note_in_markdown: None,
        };

        let md = format_teams_answer(&answer, "OneUptime", Some("Checkout"), false);
        assert!(!md.contains("<script>"), "{md}");
        assert!(md.contains("**Sources**\n• Logs (0 rows)"), "{md}");
        assert!(
            md.contains("_Answered in **Checkout**, the project you chose for this conversation. @mention me with **Ask in another project** to ask it elsewhere._"),
            "{md}"
        );
        assert!(
            md.ends_with("_Written by OneUptime AI, which can make mistakes: check important details before you act on them. Use 👎 to report an answer that is wrong or inappropriate._"),
            "{md}"
        );

        let activity = teams_ai_answer_activity(&md);
        assert_eq!(activity["type"], "message");
        assert_eq!(
            activity["entities"][0]["type"],
            "https://schema.org/Message"
        );
        assert_eq!(activity["entities"][0]["@type"], "Message");
        assert_eq!(activity["entities"][0]["@context"], "https://schema.org");
        assert_eq!(
            activity["entities"][0]["additionalType"],
            json!(["AIGeneratedContent"])
        );
        assert_eq!(activity["channelData"]["feedbackLoop"]["type"], "default");
    }

    #[test]
    fn slack_history_strips_mentions_drops_current_and_transient_acks_and_caps_at_12() {
        let mut msgs = Vec::new();
        for i in 1..=15 {
            msgs.push(json!({
                "user": "U_HUMAN",
                "text": format!("<@U_BOT> question {i}"),
                "ts": format!("{i}.000"),
            }));
        }
        msgs.push(json!({
            "bot_id": "B_BOT",
            "text": "Looking into it… :hourglass_flowing_sand:",
            "ts": "16.000",
        }));
        msgs.push(json!({
            "user": "U_BOT",
            "text": "real answer",
            "ts": "17.000",
        }));
        msgs.push(json!({
            "user": "U_HUMAN",
            "text": "<@U_BOT> current question",
            "ts": "18.000",
        }));

        // Written while the question waits for its answer.
        msgs.push(json!({ "user": "U_HUMAN", "text": "one more thing", "ts": "19.000" }));

        let turns = build_slack_history(&msgs, Some("U_BOT"), Some("18.000"));
        assert_eq!(turns.len(), 12);
        assert_eq!(turns[0].content, "question 5");
        assert_eq!(turns[0].role, ChatAiRole::User);
        assert_eq!(turns[11].content, "real answer");
        assert_eq!(turns[11].role, ChatAiRole::Assistant);
    }

    #[test]
    fn teams_mention_and_html_removal_match_node_edge_cases() {
        assert_eq!(
            remove_teams_mentions(r#"<at id="0">OneUptime</at> why is checkout slow?"#).trim(),
            "why is checkout slow?"
        );
        // Non-mention tags stay intact when only removing mentions.
        assert_eq!(
            remove_teams_mentions("<attachment>x</attachment> <at>Bot</at> hi"),
            "<attachment>x</attachment>  hi"
        );
        // Unclosed `<script` drops `<` cleanly; quoted `>` inside attribute stays inside tag.
        assert_eq!(
            to_plain_text_from_teams_message_body(
                r#"<p><at>OneUptime</at> hello&nbsp;<span title="a > b">world</span><!-- note --><script"#
            ),
            "hello worldscript"
        );
    }

    #[test]
    fn teams_history_sorts_oldest_first_drops_ack_and_current_and_parses_thread_root() {
        assert_eq!(
            parse_teams_thread_root_message_id("19:abc@thread.tacv2;messageid=1700000123"),
            Some("1700000123")
        );
        assert_eq!(
            parse_teams_thread_root_message_id("19:abc@unq.gbl.spaces"),
            None
        );

        let raw = vec![
            json!({
                "id": "m3",
                "createdDateTime": "2026-01-01T00:03:00Z",
                "from": { "user": { "id": "u1" } },
                "body": { "content": "<at>OneUptime</at> live question" }
            }),
            json!({
                "id": "m2",
                "createdDateTime": "2026-01-01T00:02:00Z",
                "from": { "application": { "id": "bot-app" } },
                "body": { "content": "<p>Two monitors are down.</p>" }
            }),
            json!({
                "id": "m_ack",
                "createdDateTime": "2026-01-01T00:01:30Z",
                "from": { "application": { "id": "bot-app" } },
                "body": { "content": "Looking into it…" }
            }),
            json!({
                "id": "m1",
                "createdDateTime": "2026-01-01T00:01:00Z",
                "from": { "user": { "id": "u1" } },
                "body": { "content": "<p>Which monitors are down?</p>" }
            }),
        ];

        let turns = build_teams_history(&raw, "bot-app", "m3");
        assert_eq!(turns.len(), 2);
        assert_eq!(turns[0].role, ChatAiRole::User);
        assert_eq!(turns[0].content, "Which monitors are down?");
        assert_eq!(turns[1].role, ChatAiRole::Assistant);
        assert_eq!(turns[1].content, "Two monitors are down.");
    }

    #[test]
    fn help_pointer_empty_answer_stop_note_html_tag_ends_and_history_caps() {
        let ptr = slack_with_help_pointer("Access denied *here*", "/oneuptime help");
        assert!(ptr.contains("/oneuptime help"));

        // format_slack_answer with empty content + stop_note
        let only_stop = ChatAiAnswer {
            content_in_markdown: "   ".to_owned(),
            citations: Vec::new(),
            stop_note_in_markdown: Some("_Limit reached._".to_owned()),
        };
        assert_eq!(format_slack_answer(&only_stop), "_Limit reached._");

        // format_teams_answer with empty content + stop_note, non-empty + stop_note + chosen_project + blank product_name
        let t1 = format_teams_answer(&only_stop, "   ", Some("Payments"), true);
        assert!(t1.contains("_Limit reached._"));
        assert!(t1.contains("Payments"));
        let t2 = format_teams_answer(
            &ChatAiAnswer {
                content_in_markdown: "All good.".to_owned(),
                citations: Vec::new(),
                stop_note_in_markdown: Some("_Stopped early._".to_owned()),
            },
            "Acme",
            None,
            false,
        );
        assert!(t2.contains("All good."));
        assert!(t2.contains("_Stopped early._"));
        assert!(teams_ai_notice("   ").contains(DEFAULT_PRODUCT_NAME));

        // strip_html_markup edge cases: no `>`, unclosed `<`, quoted attributes with `>` inside double & single quotes
        // (triggers compute_html_tag_ends with `"`, `'`, whitespace, `>`), unclosed comment, trailing space!
        assert_eq!(strip_html_markup("a < b < c"), "a  b  c");
        assert_eq!(strip_html_markup("a > b < c"), "a > b  c");
        let complex = r#"<div title="a > b" data='c > d' class=foo>Hello</div><!-- unclosed <a href="x>y">tail "#;
        let stripped = strip_html_markup(complex);
        assert!(stripped.contains("Hello"), "{stripped}");
        let unclosed_with_gt = r#"keep <span title="unclosed <b attr='v' z = 'ok'>ok</b> >"#;
        let s2 = strip_html_markup(unclosed_with_gt);
        assert!(s2.contains("keep"), "{s2}");
        let unclosed_sq_with_gt = r#"hi <a x='unclosed <b y="dq"  z=1>end</b>"#;
        let s3 = strip_html_markup(unclosed_sq_with_gt);
        assert!(s3.contains("hi"), "{s3}");

        // build_teams_history caps at MAX_HISTORY_TURNS + strips <at> with malformed/unclosed tags
        let mut many = Vec::new();
        for i in 0..(MAX_HISTORY_TURNS + 4) {
            many.push(json!({
                "id": format!("m-{i}"),
                "createdDateTime": format!("2026-01-01T00:{:02}:00Z", i),
                "from": { "user": { "id": "u1" } },
                "body": { "content": format!("<at>Bot</at> <at>unclosed msg {i}   ") }
            }));
        }
        let capped = build_teams_history(&many, "bot-app", "none");
        assert_eq!(capped.len(), MAX_HISTORY_TURNS);
    }
}
