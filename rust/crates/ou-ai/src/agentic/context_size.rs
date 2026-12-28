//! Keeps a long conversation within what a model takes in at once (`AgentContextCompactor.ts`).
//!
//! Every call of the model sends the whole conversation again, with every result a tool gave.
//! Once it has outgrown its size, its oldest results are left out, a third of the conversation
//! at a time: many calls follow before the next cut, and in between the provider's prompt cache
//! keeps matching. The question, every call the model made and all it wrote stay, and so do its
//! newest results. A note in a result's place names its citation, which stays valid, and how to
//! get the data back.

use std::collections::{HashMap, HashSet};

use serde_json::Value;

use crate::governance::{agent_loop_result_key, en_us_count, AgentLoopToolCall};
use crate::llm::{LLMMessage, LLMToolCall, MessageRole};
use crate::tool_frame::{cited_result, is_citation_id, without_citation};

/// What the note in place of a result starts with (`ELIDED_TOOL_RESULT_PREFIX`).
const LEFT_OUT_PREFIX: &str = "[Earlier tool result elided";

/// The size a conversation is kept within, in UTF-16 code units as Node counts them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct ContextSize {
    /// A conversation longer than this is cut back.
    max: usize,
    /// How long it is then at most: further down than `max`, so that the next results fit
    /// without another cut.
    target: usize,
    /// How many of the newest results always stay.
    kept_results: usize,
}

impl ContextSize {
    /// A size of `max`, cut back to two thirds of it (`COMPACTED_CONTEXT_SHARE`).
    pub(super) const fn of(max: usize) -> Self {
        Self {
            max,
            target: max * 2 / 3,
            kept_results: 2,
        }
    }

    const fn with_kept_results(mut self, kept_results: usize) -> Self {
        self.kept_results = kept_results;
        self
    }
}

impl Default for ContextSize {
    /// 75,000 to 90,000 tokens (`DEFAULT_MAX_CONTEXT_CHARS`).
    fn default() -> Self {
        Self::of(300_000)
    }
}

/// What a cut took from a conversation (`CompactionResult`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Cut {
    /// How many results were left out.
    pub(super) results: usize,
    /// The conversation's size before.
    pub(super) chars_before: usize,
    /// Its size after.
    pub(super) chars_after: usize,
    /// The results the model no longer has, as the loop detector knows them: reading one again
    /// is progress. One that the same call answers a second time further on is still there.
    pub(super) forgotten_results: Vec<String>,
}

fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// What one message adds to a conversation (`measureMessageChars`).
fn message_chars(message: &LLMMessage) -> usize {
    let calls = message.tool_calls.iter().flatten();
    utf16_len(&message.content)
        + calls
            .map(|call| {
                let arguments = serde_json::to_string(&call.arguments).unwrap_or_default();
                utf16_len(&arguments) + utf16_len(&call.name)
            })
            .sum::<usize>()
}

/// What the loop detector is told of a call that ran and what it `said`, without its citation
/// (`getToolResultLoopCall`). The loop records it and a cut names it by the same.
pub(super) fn loop_call(call: &LLMToolCall, said: &str, is_error: bool) -> AgentLoopToolCall {
    AgentLoopToolCall {
        name: call.name.clone(),
        arguments: Value::Object(call.arguments.clone()),
        output: said.to_string(),
        is_error,
    }
}

/// What the loop detector knows a result by that the model was `shown`.
fn result_key(call: &LLMToolCall, shown: &str) -> String {
    agent_loop_result_key(&loop_call(call, without_citation(shown), false))
}

/// The call each result answers, by where the result stands: the call of its id in its own
/// round, as some providers number the calls of every answer from the same start
/// (`getToolCallsByResultIndex`).
fn calls_by_result(messages: &[LLMMessage]) -> HashMap<usize, &LLMToolCall> {
    let mut answered = HashMap::new();
    let mut round: &[LLMToolCall] = &[];
    for (at, message) in messages.iter().enumerate() {
        match message.role {
            MessageRole::Assistant => round = message.tool_calls.as_deref().unwrap_or_default(),
            MessageRole::Tool => {
                let call = round
                    .iter()
                    .rfind(|call| message.tool_call_id.as_deref() == Some(call.id.as_str()));
                if let Some(call) = call {
                    answered.insert(at, call);
                }
            }
            MessageRole::System | MessageRole::User => {}
        }
    }
    answered
}

/// Whether a result's place holds a note instead (`isElidedToolResult`).
fn is_left_out(content: &str) -> bool {
    content.starts_with(LEFT_OUT_PREFIX)
}

/// The note in place of a result (`buildElidedToolResult`).
fn note_of(content: &str) -> String {
    let (name, stays_valid) = match cited_result(content) {
        Some(result) => {
            let id = result.citation_id;
            (
                format!(" ({id})"),
                format!("Citations to {id} you already wrote stay valid. "),
            )
        }
        None => (String::new(), String::new()),
    };
    format!(
        "{LEFT_OUT_PREFIX}{name} to keep this investigation within the model's context window — it was {} characters. {stays_valid}If you need this data again, run the call again (or read_tool_output for a long command output).]",
        en_us_count(utf16_len(content))
    )
}

/// The citation the note in place of a result names (`readElidedToolResultCitation`).
fn citation_left_out(content: &str) -> Option<&str> {
    let named = content.strip_prefix(LEFT_OUT_PREFIX)?.strip_prefix(" (")?;
    let (citation_id, _) = named.split_once(')')?;
    is_citation_id(citation_id).then_some(citation_id)
}

/// The citations whose results a conversation no longer holds, whichever cut left them out
/// (`getElidedToolResultCitations`).
pub(crate) fn citations_left_out(messages: &[LLMMessage]) -> HashSet<String> {
    messages
        .iter()
        .filter(|message| message.role == MessageRole::Tool)
        .filter_map(|message| citation_left_out(&message.content))
        .map(str::to_string)
        .collect()
}

/// Of the results a cut left out, those the conversation holds nowhere else, each once
/// (`getForgottenResultKeys`).
fn no_longer_held(messages: &[LLMMessage], left_out: Vec<String>) -> Vec<String> {
    if left_out.is_empty() {
        return left_out;
    }
    let mut named: HashSet<String> = calls_by_result(messages)
        .into_iter()
        .filter_map(|(at, call)| Some((call, messages.get(at)?.content.as_str())))
        .filter(|(_, content)| !is_left_out(content))
        .map(|(call, content)| result_key(call, content))
        .collect();
    left_out
        .into_iter()
        .filter(|key| named.insert(key.clone()))
        .collect()
}

/// Total UTF-16 character size of a conversation.
pub(super) fn conversation_chars(messages: &[LLMMessage]) -> usize {
    messages.iter().map(message_chars).sum()
}

/// Lowers `current` to roughly three quarters of the conversation that just overflowed a
/// model's context window, eliding earlier tool results (stepping `kept_results` down toward 0
/// if the newest 1 or 2 results alone are what overflowed). Returns `None` when nothing is left
/// to elide.
pub(super) fn cut_after_overflow(
    messages: &mut [LLMMessage],
    current: ContextSize,
) -> Option<(ContextSize, Cut)> {
    let sent = conversation_chars(messages);
    let lowered_max = (sent.saturating_mul(3) / 4).max(1);
    let next_size = ContextSize::of(lowered_max.min(current.max));
    for kept in (0..=current.kept_results).rev() {
        let candidate = next_size.with_kept_results(kept);
        let cut = cut_to_size(messages, candidate);
        if cut.results > 0 {
            return Some((next_size, cut));
        }
    }
    None
}

/// Leaves the oldest results out of a conversation that has outgrown `size`, and says which
/// (`compactAgentContext`). A shorter conversation is left as it is.
pub(super) fn cut_to_size(messages: &mut [LLMMessage], size: ContextSize) -> Cut {
    let chars_before = conversation_chars(messages);
    let mut cut = Cut {
        chars_before,
        chars_after: chars_before,
        ..Cut::default()
    };
    if chars_before <= size.max {
        return cut;
    }
    let mut notes: Vec<(usize, String)> = Vec::new();
    let mut left_out: Vec<String> = Vec::new();
    let calls = calls_by_result(messages);
    let results: Vec<(usize, &str)> = messages
        .iter()
        .enumerate()
        .filter(|(_, message)| message.role == MessageRole::Tool)
        .map(|(at, message)| (at, message.content.as_str()))
        .collect();
    let oldest = results.len().saturating_sub(size.kept_results);
    for (at, content) in results.into_iter().take(oldest) {
        if cut.chars_after <= size.target {
            break;
        }
        if is_left_out(content) {
            continue;
        }
        let note = note_of(content);
        let saved = utf16_len(content).saturating_sub(utf16_len(&note));
        if saved == 0 {
            continue;
        }
        if let Some(call) = calls.get(&at) {
            left_out.push(result_key(call, content));
        }
        cut.chars_after -= saved;
        notes.push((at, note));
    }
    cut.results = notes.len();
    for (at, note) in notes {
        if let Some(message) = messages.get_mut(at) {
            message.content = note;
        }
    }
    cut.forgotten_results = no_longer_held(messages, left_out);
    cut
}

#[cfg(test)]
#[path = "context_size_tests.rs"]
mod tests;
