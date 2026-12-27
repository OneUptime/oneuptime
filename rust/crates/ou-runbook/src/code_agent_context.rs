//! Keeps a long code task inside the model's context window (Node's `CodeAgentContext`, with the
//! rules of `AgentContextCompactor` that every agent loop reads a conversation's results by).
//!
//! Every tool result stays in the conversation the agent sends with each model call, so a task
//! that reads, edits and tests for a hundred rounds would outgrow any model's window and fail.
//! Instead, once the conversation passes its size - what the model's context window holds, when
//! the server says it, else [`DEFAULT_MAX_CONTEXT_CHARS`] - it is cut back to two thirds of it,
//! in one step, so the provider's prompt cache keeps matching for many calls after. The oldest
//! parts go first, each in a way the model is told about:
//!
//! 1. the results of the oldest tool calls are left out, each with a note naming the call, its
//!    size and its first line (an exit code, say), and that running it again brings it back;
//! 2. then the long arguments of the oldest calls (a whole file written with `write_file`, the
//!    text of an edit) - the call itself stays;
//! 3. then the oldest rounds go as a whole, replaced by one note that says what they did, call by
//!    call, what the model wrote then, the files changed so far and the plan as it stands;
//! 4. last, results still too long for what is left - the newest rounds' included - are cut to
//!    their start and end, as short as it takes to fit, never under [`MIN_CUT_RESULT_CHARS`].
//!
//! The system prompt and the first message are never touched, and the newest rounds only by that
//! last cut. A model server that still says the conversation is too long (a smaller window than
//! this one) makes the agent cut to half and try again ([`shrink_context_size`]).
//!
//! Each result is described by the call it answers in its own round: some providers number the
//! calls of each response from the same id (Ollama's `tool_call_0`), so an id alone names a call
//! of every round. The loop detector is told which results the model no longer has in any form,
//! by the key it knows a result by ([`agent_loop_result_key`]), so a call made again to get one
//! back is progress, not a circle. Sizes count characters. Everything here is pure over the
//! messages.

use std::collections::{BTreeMap, HashMap, HashSet};

use serde_json::{Map, Value};

#[cfg(any(test, feature = "testkit"))]
use crate::code_agent::agent_loop_result_key;
use crate::code_agent::{
    canonical_arguments, fingerprint_text, with_thousands, LlmMessage, LlmToolCall,
    DEFAULT_MAX_CONTEXT_CHARS, MIN_CONTEXT_CHARS,
};

/// The rounds whose results and arguments stay whole, newest first (`KEEP_RECENT_ROUNDS`).
pub const KEEP_RECENT_ROUNDS: usize = 3;
/// The shortest a result is cut to when the conversation does not fit (`MIN_CUT_RESULT_CHARS`).
pub const MIN_CUT_RESULT_CHARS: usize = 2_000;
/// How the note for the rounds left out begins (`CONTEXT_DIGEST_PREFIX`).
pub const CONTEXT_DIGEST_PREFIX: &str = "[Context note: ";

/// An argument of an old call longer than this is left out (`MAX_OLD_ARGUMENT_CHARS`).
const MAX_OLD_ARGUMENT_CHARS: usize = 1_000;
/// The note for the rounds left out is at most this long (`MAX_DIGEST_CHARS`).
const MAX_DIGEST_CHARS: usize = 16_000;
/// The most the model's own words of a left-out round are quoted (`MAX_QUOTED_NOTE_CHARS`).
const MAX_QUOTED_NOTE_CHARS: usize = 300;
/// A result shorter than this is never left out: its note would take about as much.
const MIN_ELIDED_RESULT_CHARS: usize = 400;
/// How far a conversation past its size is cut back (`COMPACTED_CONTEXT_SHARE`): to two thirds
/// of it, not just under it, so the next calls add their results with nothing changed before them
/// and read everything earlier from the provider's prompt cache, until the conversation reaches
/// its size again many calls later.
const COMPACTED_CONTEXT_SHARE: f64 = 2.0 / 3.0;

const ELIDED_RESULT_PREFIX: &str = "[Earlier result of ";
const ELIDED_ARGUMENT_PREFIX: &str = "[left out: ";
/// The line a result cut to its start and end says how much was left out in.
const CUT_NOTE_START: &str = "\n... [";
const CUT_NOTE_END: &str = " characters of this result left out to keep this task within the model's context window; run the tool again, or read part of it, if you need them] ...\n";
/// The arguments a call is named by, in this order (`describeCall`).
const DESCRIBED_ARGUMENTS: [&str; 10] = [
    "path",
    "from",
    "to",
    "command",
    "pattern",
    "action",
    "revision",
    "output_id",
    "start_line",
    "end_line",
];

/// The size a conversation is kept under, and cut back to once it is past it
/// (`AgentContextSize`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContextSize {
    /// Past this many characters, the conversation is cut.
    pub max_chars: usize,
    /// What it is cut back to: two thirds of [`Self::max_chars`].
    pub target_chars: usize,
}

impl ContextSize {
    /// A size of `max_chars`, cut back to two thirds of it (`getAgentContextSize`).
    pub fn new(max_chars: usize) -> Self {
        Self {
            max_chars,
            target_chars: (max_chars as f64 * COMPACTED_CONTEXT_SHARE).floor() as usize,
        }
    }
}

impl Default for ContextSize {
    /// The size of a conversation whose model's window the server cannot tell
    /// (`DEFAULT_CODE_AGENT_CONTEXT_SIZE`).
    fn default() -> Self {
        Self::new(DEFAULT_MAX_CONTEXT_CHARS)
    }
}

/// The size to keep a conversation under after the model server said it was too long at
/// `current_chars`: half of it, never less than [`MIN_CONTEXT_CHARS`] - or none when it is at that
/// floor already and cannot be cut further (`shrinkContextSize`).
pub fn shrink_context_size(size: ContextSize, current_chars: usize) -> Option<ContextSize> {
    (size.max_chars > MIN_CONTEXT_CHARS)
        .then(|| ContextSize::new((size.max_chars.min(current_chars) / 2).max(MIN_CONTEXT_CHARS)))
}

/// What the note for the rounds left out says of the task as it stands
/// (`CodeAgentContextState`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ContextState {
    /// The plan as it stands, when there is one.
    pub plan: Option<String>,
    /// The files the agent has changed so far.
    pub changed_files: Vec<String>,
}

/// What a compaction left (`CodeAgentCompaction`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Compaction {
    /// The conversation as it was left: as it was given, when nothing was cut.
    pub messages: Vec<LlmMessage>,
    /// Whether anything was left out or cut.
    pub changed: bool,
    /// The results left out, each for a note naming its call.
    pub elided_results: usize,
    /// The long arguments of old calls left out.
    pub elided_arguments: usize,
    /// The oldest rounds summed up in the note for the rounds left out.
    pub collapsed_rounds: usize,
    /// The results cut to their start and end.
    pub cut_results: usize,
    /// The conversation's size before, in characters.
    pub chars_before: usize,
    /// And after.
    pub chars_after: usize,
    /// The results the model no longer has in any form - left out, or gone with their round,
    /// whole or cut before - as the loop detector knows them (of the whole result), less any the
    /// conversation still holds, whole or cut: a call made again to get one of these back is
    /// progress, not a circle. A result cut to its start and end is not among them: the model
    /// still has those, and reads the rest in part.
    pub forgotten_result_keys: Vec<String>,
    /// The results the conversation holds cut to their start and end: the key of what is left of
    /// each, to the key of the whole result. The next compaction is given it back, so that
    /// leaving one of them out forgets the whole result.
    pub cut_result_origins: HashMap<String, String>,
}

/// A round of the conversation: the index of its assistant message, and one past its last.
#[derive(Debug, Clone, Copy)]
struct Round {
    start: usize,
    end: usize,
}

/// The call a result answers, as the conversation held it before a cut: where it is, and what
/// the loop detector knows it by (its name, and its arguments however the model wrote them).
#[derive(Debug, Clone)]
struct ResultCall {
    assistant: usize,
    position: usize,
    name: String,
    arguments_fingerprint: String,
}

impl ResultCall {
    /// What the loop detector knows the call's result `content` by (`getToolResultLoopKey`).
    fn result_key(&self, content: &str) -> String {
        format!(
            "{}\u{0}{}\u{0}{}",
            self.name,
            self.arguments_fingerprint,
            fingerprint_text(content)
        )
    }
}

/// How many characters `text` holds.
fn chars(text: &str) -> usize {
    text.chars().count()
}

/// The first `count` characters of `text`.
fn head(text: &str, count: usize) -> &str {
    text.char_indices()
        .nth(count)
        .map_or(text, |(at, _)| &text[..at])
}

/// The last `count` characters of `text`.
fn tail(text: &str, count: usize) -> &str {
    let total = chars(text);
    if count >= total {
        return text;
    }
    text.char_indices()
        .nth(total - count)
        .map_or("", |(at, _)| &text[at..])
}

/// A tool call's arguments as the model is sent them, in characters: `{}` for none.
fn arguments_chars(arguments: &Value) -> usize {
    match arguments {
        Value::Null => 2,
        other => serde_json::to_string(other).map_or(0, |json| chars(&json)),
    }
}

/// What one message takes of a request, in characters: its text, and each tool call's name and
/// arguments (`measureMessageChars`).
pub fn measure_message_chars(message: &LlmMessage) -> usize {
    chars(&message.content)
        + message
            .tool_calls
            .iter()
            .map(|call| arguments_chars(&call.arguments) + chars(&call.name))
            .sum::<usize>()
}

/// What a conversation takes of a request, in characters (`measureContextChars`).
pub fn measure_context_chars(messages: &[LlmMessage]) -> usize {
    messages.iter().map(measure_message_chars).sum()
}

/// The call each tool result answers, by the result's index: the call of its id in the assistant
/// message of its own round, never one of another round that the provider gave the same id
/// (`getToolCallsByResultIndex`). Of two calls of one round with the same id, the later.
fn result_calls(messages: &[LlmMessage]) -> BTreeMap<usize, ResultCall> {
    let mut pairs = BTreeMap::new();
    let mut round: Option<(usize, HashMap<&str, usize>)> = None;
    for (index, message) in messages.iter().enumerate() {
        if message.role == "assistant" {
            let positions = message
                .tool_calls
                .iter()
                .enumerate()
                .map(|(position, call)| (call.id.as_str(), position))
                .collect();
            round = Some((index, positions));
            continue;
        }
        if message.role != "tool" {
            continue;
        }
        let Some((assistant, positions)) = &round else {
            continue;
        };
        let found = message
            .tool_call_id
            .as_deref()
            .and_then(|id| positions.get(id))
            .and_then(|position| {
                let call = messages.get(*assistant)?.tool_calls.get(*position)?;
                Some(ResultCall {
                    assistant: *assistant,
                    position: *position,
                    name: call.name.clone(),
                    arguments_fingerprint: fingerprint_text(&canonical_arguments(&call.arguments)),
                })
            });
        if let Some(call) = found {
            pairs.insert(index, call);
        }
    }
    pairs
}

/// The call `found` points at, as `messages` hold it now.
fn call_in<'a>(messages: &'a [LlmMessage], found: &ResultCall) -> Option<&'a LlmToolCall> {
    messages
        .get(found.assistant)?
        .tool_calls
        .get(found.position)
}

/// Whether a tool message is this agent's note in place of a result.
fn is_left_out(content: &str) -> bool {
    content.starts_with(ELIDED_RESULT_PREFIX)
}

/// The rounds: an assistant message and what follows it, from the third message on.
fn rounds(messages: &[LlmMessage]) -> Vec<Round> {
    let mut rounds: Vec<Round> = Vec::new();
    for (index, message) in messages.iter().enumerate().skip(2) {
        if message.role != "assistant" {
            continue;
        }
        if let Some(last) = rounds.last_mut() {
            last.end = index;
        }
        rounds.push(Round {
            start: index,
            end: messages.len(),
        });
    }
    rounds
}

/// The conversation cut back under `size.target_chars` when it is over `size.max_chars` (or
/// always, with `force`: after the model server said it was too long) - see the module's header.
/// `cut_result_origins` is the last compaction's: the results it left cut.
pub fn compact(
    messages: Vec<LlmMessage>,
    size: ContextSize,
    state: &ContextState,
    force: bool,
    cut_result_origins: &HashMap<String, String>,
) -> Compaction {
    let chars_before = measure_context_chars(&messages);
    if !force && chars_before <= size.max_chars {
        return Compaction {
            messages,
            chars_before,
            chars_after: chars_before,
            cut_result_origins: cut_result_origins.clone(),
            ..Compaction::default()
        };
    }
    let mut messages = messages;
    let mut outcome = Compaction {
        chars_before,
        ..Compaction::default()
    };
    let target = size.target_chars;
    let mut total = chars_before;

    // The call each result answers, as the calls were before this cut.
    let call_for_result = result_calls(&messages);
    // The results cut here: the key of what is left, to the whole's.
    let mut cuts_now: HashMap<String, String> = HashMap::new();
    // The key of the whole result a result cut here or before was cut from, or the key itself.
    let whole_key_of = |key: String, cuts_now: &HashMap<String, String>| -> String {
        cuts_now
            .get(&key)
            .or_else(|| cut_result_origins.get(&key))
            .cloned()
            .unwrap_or(key)
    };
    // The results the model had, and loses here.
    let mut lost_result_keys: Vec<String> = Vec::new();
    let remember_lost = |index: usize,
                         messages: &[LlmMessage],
                         cuts_now: &HashMap<String, String>,
                         lost: &mut Vec<String>| {
        let (Some(message), Some(call)) = (messages.get(index), call_for_result.get(&index)) else {
            return;
        };
        if message.role == "tool" && !is_left_out(&message.content) {
            lost.push(whole_key_of(call.result_key(&message.content), cuts_now));
        }
    };

    let rounds = rounds(&messages);
    let protected_from = if rounds.len() > KEEP_RECENT_ROUNDS {
        rounds[rounds.len() - KEEP_RECENT_ROUNDS].start
    } else {
        rounds.first().map_or(messages.len(), |round| round.start)
    };

    // 1. The oldest results, outside the newest rounds.
    let mut index = 0;
    while index < protected_from && total > target {
        let leave_out = messages.get(index).is_some_and(|message| {
            message.role == "tool"
                && !is_left_out(&message.content)
                && chars(&message.content) >= MIN_ELIDED_RESULT_CHARS
        });
        if leave_out {
            remember_lost(index, &messages, &cuts_now, &mut lost_result_keys);
            let call = describe_call(
                call_for_result
                    .get(&index)
                    .and_then(|found| call_in(&messages, found)),
            );
            if let Some(message) = messages.get_mut(index) {
                let before = measure_message_chars(message);
                message.content = elided_result(&message.content, &call);
                total = (total + measure_message_chars(message)).saturating_sub(before);
                outcome.elided_results += 1;
            }
        }
        index += 1;
    }

    // 2. The long arguments of the oldest calls.
    let mut index = 0;
    while index < protected_from && total > target {
        if let Some(message) = messages
            .get_mut(index)
            .filter(|message| message.role == "assistant" && !message.tool_calls.is_empty())
        {
            let before = measure_message_chars(message);
            let mut elided = 0;
            for call in &mut message.tool_calls {
                let (shortened, count) = shorten_arguments(&call.arguments);
                if count > 0 {
                    call.arguments = shortened;
                    elided += count;
                }
            }
            if elided > 0 {
                total = (total + measure_message_chars(message)).saturating_sub(before);
                outcome.elided_arguments += elided;
            }
        }
        index += 1;
    }

    // 3. The oldest rounds as a whole, into one note.
    if total > target && rounds.len() > KEEP_RECENT_ROUNDS {
        let collapsible = &rounds[..rounds.len() - KEEP_RECENT_ROUNDS];
        let mut cut_index = None;
        let mut removed = 0usize;
        let mut collapsed_rounds = 0usize;
        for round in collapsible {
            if total.saturating_sub(removed) <= target {
                break;
            }
            removed += messages
                .get(round.start..round.end)
                .map_or(0, measure_context_chars);
            cut_index = Some(round.end);
            collapsed_rounds += 1;
        }
        if let (Some(cut_index), Some(first)) = (cut_index, collapsible.first()) {
            let first_round = first.start;
            let earlier_digest = find_digest(&messages, first_round).map(ToOwned::to_owned);
            for index in first_round..cut_index {
                remember_lost(index, &messages, &cuts_now, &mut lost_result_keys);
            }
            let digest = LlmMessage {
                role: "user".to_string(),
                content: build_digest(
                    messages.get(first_round..cut_index).unwrap_or_default(),
                    earlier_digest.as_deref(),
                    state,
                ),
                tool_calls: Vec::new(),
                tool_call_id: None,
            };
            let newer = messages.split_off(cut_index.min(messages.len()));
            messages.truncate(first_round);
            messages.retain(|message| !is_digest(message));
            messages.push(digest);
            messages.extend(newer);
            total = measure_context_chars(&messages);
            outcome.collapsed_rounds = collapsed_rounds;
        }
    }

    // 4. Results still too long for what is left: each cut to its start and its end - a quarter
    //    of the target, or shorter while that would still not fit (the newest rounds can hold many
    //    long results at once), never under MIN_CUT_RESULT_CHARS.
    if total > target {
        let mut max_result_chars = MIN_CUT_RESULT_CHARS.max(target / 4);
        while max_result_chars > MIN_CUT_RESULT_CHARS
            && total_after_cuts(&messages, total, max_result_chars) > target
        {
            max_result_chars = MIN_CUT_RESULT_CHARS.max(max_result_chars / 2);
        }
        // The call each result answers, as the rounds are now.
        let call_now = result_calls(&messages);
        for index in 0..messages.len() {
            if total <= target {
                break;
            }
            let Some(message) = messages.get(index) else {
                break;
            };
            let length = chars(&message.content);
            if message.role != "tool" || length <= max_result_chars {
                continue;
            }
            let cut = cut_result(&message.content, max_result_chars);
            let cut_length = chars(&cut);
            // Cut before to this size or about it: as short as a cut makes it.
            if cut_length >= length {
                continue;
            }
            let call = call_now.get(&index);
            let whole_key = call
                .filter(|_| !is_left_out(&message.content))
                .map(|call| whole_key_of(call.result_key(&message.content), &cuts_now));
            total = total.saturating_sub(length - cut_length);
            if let (Some(call), Some(whole_key)) = (call, whole_key) {
                cuts_now.insert(call.result_key(&cut), whole_key);
            }
            if let Some(message) = messages.get_mut(index) {
                message.content = cut;
            }
            outcome.cut_results += 1;
        }
    }

    // What the conversation still holds, whole or cut, is still the model's; the results it
    // holds cut are passed on to the next compaction.
    let held = result_calls(&messages);
    let mut kept_result_keys: HashSet<String> = HashSet::new();
    for (index, call) in &held {
        let Some(message) = messages.get(*index) else {
            continue;
        };
        if is_left_out(&message.content) {
            continue;
        }
        let key = call.result_key(&message.content);
        let whole_key = whole_key_of(key.clone(), &cuts_now);
        if key != whole_key {
            outcome
                .cut_result_origins
                .insert(key.clone(), whole_key.clone());
        }
        kept_result_keys.insert(whole_key);
    }
    // Of the results left out, those the model no longer has in any form, each once
    // (`getForgottenResultKeys`).
    let mut forgotten: HashSet<&str> = HashSet::new();
    outcome.forgotten_result_keys = lost_result_keys
        .iter()
        .filter(|key| !kept_result_keys.contains(*key) && forgotten.insert(key.as_str()))
        .cloned()
        .collect();
    outcome.chars_after = measure_context_chars(&messages);
    outcome.changed = outcome.elided_results
        + outcome.elided_arguments
        + outcome.collapsed_rounds
        + outcome.cut_results
        > 0;
    outcome.messages = messages;
    outcome
}

/// What the run's log says about a compaction (`describe`).
pub fn describe(outcome: &Compaction) -> String {
    let mut parts = Vec::new();
    if outcome.elided_results > 0 {
        parts.push(format!(
            "{} earlier tool result(s) left out",
            outcome.elided_results
        ));
    }
    if outcome.elided_arguments > 0 {
        parts.push(format!(
            "{} long argument(s) of earlier calls left out",
            outcome.elided_arguments
        ));
    }
    if outcome.collapsed_rounds > 0 {
        parts.push(format!(
            "{} earlier round(s) summarized",
            outcome.collapsed_rounds
        ));
    }
    if outcome.cut_results > 0 {
        parts.push(format!(
            "{} long result(s) cut to their start and end",
            outcome.cut_results
        ));
    }
    format!(
        "Kept the conversation inside the model's context window ({} to {} characters): {}.",
        with_thousands(outcome.chars_before as u64),
        with_thousands(outcome.chars_after as u64),
        parts.join(", ")
    )
}

/// A call in a few words: `read_file src/a.ts`, `run_command npm test` (`describeCall`).
pub fn describe_call(call: Option<&LlmToolCall>) -> String {
    let Some(call) = call else {
        return "a tool call".to_string();
    };
    let mut parts = vec![call.name.clone()];
    if let Value::Object(arguments) = &call.arguments {
        for key in DESCRIBED_ARGUMENTS {
            let text = match arguments.get(key) {
                Some(Value::String(text)) => text.clone(),
                Some(Value::Number(number)) => number.to_string(),
                _ => continue,
            };
            parts.push(
                if matches!(key, "path" | "command" | "pattern" | "action") {
                    head(&text, 160).to_string()
                } else {
                    format!("{key} {}", head(&text, 80))
                },
            );
        }
    }
    parts.join(" ")
}

/// The note in place of a result left out: the call (as [`describe_call`] names it), its size
/// and its first line.
fn elided_result(content: &str, call: &str) -> String {
    let first_line = content.split('\n').next().unwrap_or_default().trim();
    let beginning = if first_line.is_empty() {
        String::new()
    } else {
        format!(
            ", beginning {}",
            Value::String(head(first_line, 160).to_string())
        )
    };
    format!(
        "{ELIDED_RESULT_PREFIX}{call} left out to keep this task within the model's context window: it was {} characters{beginning}. Run the tool again if you need it.]",
        with_thousands(chars(content) as u64)
    )
}

/// A call's arguments with every text longer than [`MAX_OLD_ARGUMENT_CHARS`] left out, those of
/// a list of objects (the edits of `edit_file`) too, and how many were (`shortenArguments`).
fn shorten_arguments(arguments: &Value) -> (Value, usize) {
    let Value::Object(fields) = arguments else {
        return (arguments.clone(), 0);
    };
    let mut shortened = Map::new();
    let mut count = 0;
    for (key, value) in fields {
        let kept = match value {
            Value::String(text)
                if chars(text) > MAX_OLD_ARGUMENT_CHARS
                    && !text.starts_with(ELIDED_ARGUMENT_PREFIX) =>
            {
                count += 1;
                Value::String(format!(
                    "{ELIDED_ARGUMENT_PREFIX}{} characters, to keep this task within the model's context window]",
                    with_thousands(chars(text) as u64)
                ))
            }
            Value::Array(entries) => Value::Array(
                entries
                    .iter()
                    .map(|entry| {
                        if entry.is_object() {
                            let (inner, inner_count) = shorten_arguments(entry);
                            count += inner_count;
                            inner
                        } else {
                            entry.clone()
                        }
                    })
                    .collect(),
            ),
            other => other.clone(),
        };
        shortened.insert(key.clone(), kept);
    }
    (Value::Object(shortened), count)
}

/// Whether a message is the note an earlier compaction left for the rounds it left out.
fn is_digest(message: &LlmMessage) -> bool {
    message.role == "user" && message.content.starts_with(CONTEXT_DIGEST_PREFIX)
}

/// The note an earlier compaction left before `before`, when there is one (`findDigest`).
fn find_digest(messages: &[LlmMessage], before: usize) -> Option<&str> {
    messages
        .iter()
        .take(before)
        .find(|message| is_digest(message))
        .map(|message| message.content.as_str())
}

/// The note for the rounds `removed` (`buildDigest`): what an earlier note listed first, as it
/// said it, then call by call what these did and what the model wrote then, the newest lines when
/// they are too many, the files changed so far and the plan.
fn build_digest(
    removed: &[LlmMessage],
    earlier_digest: Option<&str>,
    state: &ContextState,
) -> String {
    let mut lines: Vec<String> = earlier_digest
        .map(|earlier| {
            earlier
                .split('\n')
                .filter(|line| line.starts_with("- ") || line.starts_with("  note: "))
                .map(ToOwned::to_owned)
                .collect()
        })
        .unwrap_or_default();

    // The first line of each call's result, by the call it answers.
    let results: HashMap<(usize, usize), String> = result_calls(removed)
        .into_iter()
        .filter_map(|(index, call)| {
            let content = &removed.get(index)?.content;
            let first_line = if is_left_out(content) {
                String::new()
            } else {
                content
                    .split('\n')
                    .next()
                    .unwrap_or_default()
                    .trim()
                    .to_string()
            };
            Some(((call.assistant, call.position), first_line))
        })
        .collect();

    for (index, message) in removed.iter().enumerate() {
        if message.role != "assistant" {
            continue;
        }
        let note = message
            .content
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        if !note.is_empty() {
            lines.push(if chars(&note) > MAX_QUOTED_NOTE_CHARS {
                format!("  note: {}...", head(&note, MAX_QUOTED_NOTE_CHARS))
            } else {
                format!("  note: {note}")
            });
        }
        for (position, call) in message.tool_calls.iter().enumerate() {
            let result = results
                .get(&(index, position))
                .map(String::as_str)
                .unwrap_or_default();
            let answered = if result.is_empty() {
                String::new()
            } else {
                format!(" -> {}", head(result, 120))
            };
            lines.push(format!("- {}{answered}", describe_call(Some(call))));
        }
    }

    // The newest lines when they are too many.
    let mut size =
        lines.iter().map(|line| chars(line)).sum::<usize>() + lines.len().saturating_sub(1);
    let mut left = 0;
    while size > MAX_DIGEST_CHARS && lines.len() - left > 1 {
        size = size.saturating_sub(chars(&lines[left]) + 1);
        left += 1;
    }
    let mut parts = vec![format!(
        "{CONTEXT_DIGEST_PREFIX}the earliest rounds of this task were left out to keep it within the model's context window. What they did, oldest first:"
    )];
    if left > 0 {
        parts.push(format!("({left} earlier lines not listed)"));
    }
    parts.extend(lines.into_iter().skip(left));
    if !state.changed_files.is_empty() {
        let more = if state.changed_files.len() > 100 {
            ", ..."
        } else {
            ""
        };
        parts.push(String::new());
        parts.push(format!(
            "Files you have changed so far: {}{more}",
            state
                .changed_files
                .iter()
                .take(100)
                .map(String::as_str)
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    if let Some(plan) = &state.plan {
        parts.push(String::new());
        parts.push("Your plan as it stands:".to_string());
        parts.push(plan.clone());
    }
    parts.push(String::new());
    parts.push(
        "Go on from where you are. Files may have changed since you read them: read again what you need.]"
            .to_string(),
    );
    parts.join("\n")
}

/// The conversation's size once every result longer than `max_chars` is cut to it
/// (`totalAfterCuts`).
fn total_after_cuts(messages: &[LlmMessage], total: usize, max_chars: usize) -> usize {
    messages
        .iter()
        .filter(|message| message.role == "tool")
        .fold(total, |after, message| {
            let length = chars(&message.content);
            if length <= max_chars {
                return after;
            }
            let cut = chars(&cut_result(&message.content, max_chars));
            after.saturating_sub(length.saturating_sub(cut))
        })
}

/// The line a result was cut at before, if it was: where it starts and ends, and how many
/// characters it says were left out (`CUT_NOTE_PATTERN`).
fn find_cut_note(content: &str) -> Option<(usize, usize, u64)> {
    let mut from = 0;
    while let Some(found) = content.get(from..)?.find(CUT_NOTE_START) {
        let start = from + found;
        let digits_at = start + CUT_NOTE_START.len();
        let rest = content.get(digits_at..)?;
        let digits_len = rest
            .find(|character: char| !(character.is_ascii_digit() || character == ','))
            .unwrap_or(rest.len());
        if digits_len > 0 && rest[digits_len..].starts_with(CUT_NOTE_END) {
            let left_out =
                rest[..digits_len]
                    .bytes()
                    .filter(u8::is_ascii_digit)
                    .fold(0u64, |count, digit| {
                        count
                            .saturating_mul(10)
                            .saturating_add(u64::from(digit - b'0'))
                    });
            return Some((start, digits_at + digits_len + CUT_NOTE_END.len(), left_out));
        }
        from = start + 1;
        while !content.is_char_boundary(from) {
            from += 1;
        }
    }
    None
}

/// A result's start and its end, `max_chars` of them, around a line that says how much was left
/// out between (`cutResult`). A result cut before is cut further from the start and the end it
/// kept, and the line counts all that is left out of it - not only what this cut takes.
fn cut_result(content: &str, max_chars: usize) -> String {
    let head_chars = max_chars / 4;
    let tail_chars = max_chars - head_chars;
    let (kept_head, kept_tail, left_out) = match find_cut_note(content) {
        Some((note_start, note_end, earlier)) => {
            let start = &content[..note_start];
            let end = &content[note_end..];
            let kept_head = head(start, head_chars);
            let kept_tail = tail(end, tail_chars);
            let left_out = earlier
                .saturating_add((chars(start) - chars(kept_head)) as u64)
                .saturating_add((chars(end) - chars(kept_tail)) as u64);
            (kept_head, kept_tail, left_out)
        }
        None => {
            let length = chars(content);
            let left_out = length.saturating_sub(head_chars + tail_chars) as u64;
            (
                head(content, head_chars),
                tail(content, tail_chars),
                left_out,
            )
        }
    };
    format!(
        "{kept_head}{CUT_NOTE_START}{}{CUT_NOTE_END}{kept_tail}",
        with_thousands(left_out)
    )
}

/// What the loop detector knows a call's result by (`getToolResultLoopKey`).
#[cfg(any(test, feature = "testkit"))]
pub fn tool_result_loop_key(call: &LlmToolCall, content: &str) -> String {
    agent_loop_result_key(&call.name, &call.arguments, content)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cut_note_is_found_only_whole() {
        let content = format!("start{CUT_NOTE_START}1,234{CUT_NOTE_END}end");
        assert_eq!(find_cut_note(&content), Some((5, content.len() - 3, 1_234)));
        assert_eq!(find_cut_note("start\n... [12 characters of this"), None);
        assert_eq!(
            find_cut_note(&format!("a{CUT_NOTE_START}x{CUT_NOTE_END}")),
            None
        );
        // The leftmost whole note, after one that is not.
        let both = format!("a{CUT_NOTE_START}b{CUT_NOTE_START}7{CUT_NOTE_END}c");
        assert_eq!(find_cut_note(&both).map(|(_, _, n)| n), Some(7));
    }

    #[test]
    fn heads_and_tails_count_characters_not_bytes() {
        assert_eq!(head("héllo", 2), "hé");
        assert_eq!(tail("héllo", 4), "éllo");
        assert_eq!(tail("abc", 10), "abc");
        assert_eq!(head("abc", 10), "abc");
    }
}
