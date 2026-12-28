//! Which of its tools an answer's model calls are sent (Node's `ToolSubsetter`). The definitions
//! of all of them are some 34,000 tokens, sent again with every call, so a question gets at most
//! 25: the ones any question may need, and those of the areas it is about, by its own words and
//! by the page it is asked on. A question about the whole project, or about four areas or more,
//! gets every tool.
//!
//! Words do not always tell: people say "the weekend upgrade" and mean scheduled maintenance, and
//! they ask in their own language. So [`GET_MORE_TOOLS`] names every tool that was left out and
//! gives the model those it asks for, and nothing is out of an answer's reach.
//!
//! A tool the person may not use says which permission is missing when it is called. It is sent
//! with a question an owner gets it with, and takes no place from those they may use.

use std::collections::HashSet;
use std::sync::OnceLock;

use regex_automata::meta::Regex;
use serde_json::{json, Value};

use self::areas::{Area, AREAS};
use super::page_context::PageContext;
use crate::agentic::ToolChooser;
use crate::llm::{LLMMessage, LLMToolCall, LLMToolDefinition, MessageRole};

mod areas;

/// How many tools a question is sent.
const MAX_TOOLS: usize = 25;

/// How many areas a question names when it is sent every tool.
const MANY_AREAS: usize = 4;

/// How many of the person's messages before the question say what it is about, when it does not.
const MESSAGES_BEFORE: usize = 2;

/// The tool that names the tools a question was not sent, and gives those the model asks for.
const GET_MORE_TOOLS: &str = "get_more_tools";

/// Sent with every question (`CORE_TOOL_NAMES`).
const CORE: [&str; 6] = [
    "lookup_context",
    "search_docs",
    "read_docs",
    "find_dashboard_page",
    "get_setup_health",
    "who_is_told",
];

/// For a question that names no area, such as "What needs attention?"
/// (`GENERAL_TRIAGE_TOOL_NAMES`).
const TRIAGE: [&str; 11] = [
    "query_incidents",
    "query_alerts",
    "query_monitors",
    "query_ai_insights",
    "search_logs",
    "query_metrics",
    "top_exceptions",
    "recent_changes",
    "query_slos",
    "query_on_call_policies",
    "get_on_call_status",
];

/// For a question that names no area and asks how something is done in OneUptime
/// (`DOCS_ORIENTATION_TOOL_NAMES`).
const HOW_TO: [&str; 4] = [
    "query_incidents",
    "query_alerts",
    "query_monitors",
    "query_ai_insights",
];

/// What a question about the whole project says (`BROAD_AUDIT_PATTERN`).
const WHOLE_PROJECT: &str = r"across everything|all products|full (project )?audit|everything in (this|my|the) project|complete overview|entire (project|platform|stack)";

/// How a question starts that asks how something is done (`PURE_DOCS_QUESTION_PATTERN`).
const ASKS_HOW: &str = r"how do i|how can i|how to|where do i|where is|where can i find|what is|what are|explain how|docs? for|documentation for";

/// The patterns of this module, compiled once.
struct Patterns {
    /// Each area with what names it.
    areas: Vec<(&'static Area, Regex)>,
    whole_project: Option<Regex>,
    asks_how: Option<Regex>,
}

/// A pattern for text in lower case, whose classes and word ends know ASCII letters alone, as
/// JavaScript's do; none when it is no pattern, which a test keeps from happening.
fn compile(pattern: &str) -> Option<Regex> {
    let pattern = pattern
        .replace(r"\b", r"(?-u:\b)")
        .replace(r"\w", "[0-9a-z_]")
        .replace(r"\d", "[0-9]");
    Regex::new(&pattern).ok()
}

fn patterns() -> &'static Patterns {
    static PATTERNS: OnceLock<Patterns> = OnceLock::new();
    PATTERNS.get_or_init(|| Patterns {
        areas: AREAS
            .iter()
            .filter_map(|area| {
                let words = compile(&format!(r"\b(?:{})\b", area.words.join("|")))?;
                Some((area, words))
            })
            .collect(),
        whole_project: compile(&format!(r"\b(?:{WHOLE_PROJECT})\b")),
        asks_how: compile(&format!(r"^\s*(?:{ASKS_HOW})\b")),
    })
}

fn says(pattern: &Option<Regex>, text: &str) -> bool {
    pattern
        .as_ref()
        .is_some_and(|pattern| pattern.is_match(text))
}

/// `text` as the patterns read it: in lower case, and "status page" one word, whose "page" is
/// not the one that wakes somebody.
fn as_read(text: &str) -> String {
    text.to_lowercase()
        .replace("status page", "statuspage")
        .replace("status-page", "statuspage")
}

/// The areas `text` names, [`as_read`].
fn areas_named(text: &str) -> impl Iterator<Item = &'static Area> + '_ {
    patterns()
        .areas
        .iter()
        .filter(move |(_, words)| words.is_match(text))
        .map(|(area, _)| *area)
}

/// The areas `page` is about.
fn areas_of_page(page: &PageContext) -> impl Iterator<Item = &'static Area> + '_ {
    let address = page.page.as_deref().unwrap_or_default();
    AREAS.iter().filter(move |area| {
        area.pages.contains(&page.kind.as_str())
            || area.addresses.iter().any(|part| address.contains(part))
    })
}

/// Whether the choice knows what `name` is for. A tool it does not know is always sent: the
/// commands on the page's cluster or host, the project's own MCP servers.
fn is_known(name: &str) -> bool {
    CORE.contains(&name) || AREAS.iter().any(|area| area.tools.contains(&name))
}

/// What the messages of an answer say of it.
struct Said<'a> {
    /// The question the answer is for.
    question: &'a str,
    /// What was written before it, the latest first.
    before: Vec<&'a str>,
    /// The tools called for the answer so far, and those the model asked for.
    called: Vec<&'a str>,
}

/// A question without the line that says who asked it, which a shared thread puts before each.
fn without_author(text: &str) -> &str {
    text.strip_prefix('[')
        .and_then(|rest| rest.split_once(" asks]\n"))
        .map_or(text, |(_, question)| question)
}

fn said(messages: &[LLMMessage]) -> Said<'_> {
    // Earlier answers are told in words alone, so the first call belongs to this answer: what
    // comes after it in a user's name is the loop's own.
    let first_call = messages
        .iter()
        .position(|message| message.tool_calls.is_some())
        .unwrap_or(messages.len());
    let (asked, answered) = messages.split_at(first_call);
    let mut written = asked
        .iter()
        .rev()
        .filter(|message| message.role == MessageRole::User)
        .map(|message| without_author(&message.content));
    Said {
        question: written.next().unwrap_or_default(),
        before: written.take(MESSAGES_BEFORE).collect(),
        called: answered
            .iter()
            .flat_map(|message| message.tool_calls.iter().flatten())
            .flat_map(|call| match call.name.as_str() {
                GET_MORE_TOOLS => asked_for(call),
                name => vec![name],
            })
            .collect(),
    }
}

/// The tools a call of [`GET_MORE_TOOLS`] asks for.
fn asked_for(call: &LLMToolCall) -> Vec<&str> {
    match call.arguments.get("names") {
        Some(Value::Array(names)) => names.iter().filter_map(Value::as_str).collect(),
        Some(Value::String(name)) => vec![name],
        _ => Vec::new(),
    }
}

/// [`GET_MORE_TOOLS`], naming the tools in `left_out`.
fn get_more_tools(left_out: &[&str]) -> LLMToolDefinition {
    LLMToolDefinition {
        name: GET_MORE_TOOLS.to_string(),
        description: "Gives you more of OneUptime's tools. You were sent only those that seem to fit the question; \"names\" lists all the others. Ask for every one that may help: you have it from your next step on. Do this before you say that something cannot be read, found or done, and before you answer from tools that do not cover the question.".to_string(),
        input_schema: json!({
            "type": "object",
            "properties": {
                "names": {
                    "type": "array",
                    "description": "The tools you need, by name.",
                    "items": {"type": "string", "enum": left_out},
                },
            },
            "required": ["names"],
        }),
    }
}

/// What the model is told of its tools, beside the instructions that name them; none when every
/// question is sent all of the `offered`.
pub(super) fn instructions<'a>(offered: impl Iterator<Item = &'a str>) -> Option<String> {
    (offered.filter(|name| is_known(name)).count() > MAX_TOOLS).then(|| {
        format!("# More tools\n\nYou may be sent only the tools that seem to fit the question, not every one named above. Then `{GET_MORE_TOOLS}` names the others and gives you those you ask for. Never say that something cannot be read, found or done here before you have looked through its names.")
    })
}

/// Chooses the tools each model call of one answer is sent.
#[derive(Debug, Clone, Default)]
pub(super) struct QuestionTools {
    /// The page the question was asked on.
    page: Option<PageContext>,
    /// The tools the person asking may not use.
    kept: HashSet<&'static str>,
}

impl QuestionTools {
    /// For a question asked on `page` by someone who may not use the tools in `kept`.
    pub(super) fn new(page: Option<PageContext>, kept: HashSet<&'static str>) -> Self {
        Self { page, kept }
    }

    /// The tools of `offered` that `messages` need; `None` for all of them.
    fn chosen<'a>(
        &self,
        messages: &'a [LLMMessage],
        offered: &HashSet<&'a str>,
    ) -> Option<Vec<&'a str>> {
        let known: Vec<&str> = offered
            .iter()
            .copied()
            .filter(|name| is_known(name))
            .collect();
        if known.len() <= MAX_TOOLS {
            return None;
        }
        let said = said(messages);
        let question = as_read(said.question);
        let mut areas: Vec<&Area> = areas_named(&question).collect();
        if areas.len() >= MANY_AREAS || says(&patterns().whole_project, &question) {
            return None;
        }
        // "And the one before it?": what the question is about was said earlier.
        let earlier = if areas.is_empty() {
            said.before.as_slice()
        } else {
            &[]
        };
        areas.extend(self.page.iter().flat_map(areas_of_page));
        for text in earlier {
            areas.extend(areas_named(&as_read(text)));
        }

        let general: &[&str] = if !areas.is_empty() {
            &[]
        } else if says(&patterns().asks_how, &question) {
            &HOW_TO
        } else {
            &TRIAGE
        };
        // Each area in turn gives its next tool, so that every one has its first ones in.
        let longest = areas.iter().map(|area| area.tools.len()).max().unwrap_or(0);
        let in_turn = (0..longest)
            .flat_map(|place| areas.iter().filter_map(move |area| area.tools.get(place)));
        let mut fitting: Vec<&str> = Vec::new();
        for name in CORE.iter().chain(general).chain(in_turn).copied() {
            if offered.contains(name) && !fitting.contains(&name) {
                fitting.push(name);
            }
        }
        // Someone who may use no more tools than a question is sent has them all with each.
        let is_theirs = |name: &&str| !self.kept.contains(*name);
        let mut chosen: Vec<&str> = known.into_iter().filter(is_theirs).collect();
        if chosen.len() > MAX_TOOLS {
            let theirs = fitting.iter().copied().filter(is_theirs);
            chosen = theirs.take(MAX_TOOLS).collect();
        }
        let sent_to_an_owner = fitting.into_iter().take(MAX_TOOLS);
        chosen.extend(sent_to_an_owner.filter(|name| self.kept.contains(*name)));
        // On top of them, what the answer called already and what the model asked for.
        chosen.extend(said.called);
        Some(chosen)
    }
}

impl ToolChooser for QuestionTools {
    /// The chosen tools in the order they are offered in, which the calls of an answer share, so
    /// that a provider's cache of what it was sent before stays good.
    fn choose(
        &self,
        messages: &[LLMMessage],
        offered: &[LLMToolDefinition],
    ) -> Vec<LLMToolDefinition> {
        let names: HashSet<&str> = offered.iter().map(|tool| tool.name.as_str()).collect();
        let Some(chosen) = self.chosen(messages, &names) else {
            return offered.to_vec();
        };
        let (sent, left_out): (Vec<&LLMToolDefinition>, Vec<&LLMToolDefinition>) = offered
            .iter()
            .partition(|tool| chosen.contains(&tool.name.as_str()) || !is_known(&tool.name));
        let left_out: Vec<&str> = left_out.iter().map(|tool| tool.name.as_str()).collect();
        let more = (!left_out.is_empty()).then(|| get_more_tools(&left_out));
        sent.into_iter().cloned().chain(more).collect()
    }

    fn answer(&self, call: &LLMToolCall, offered: &[LLMToolDefinition]) -> Option<String> {
        if call.name != GET_MORE_TOOLS {
            return None;
        }
        let (given, unknown): (Vec<&str>, Vec<&str>) = asked_for(call)
            .into_iter()
            .partition(|name| offered.iter().any(|tool| tool.name == *name));
        let mut told: Vec<String> = Vec::new();
        if !given.is_empty() {
            told.push(format!("You have {} from now on.", given.join(", ")));
        }
        if !unknown.is_empty() {
            told.push(format!(
                "There is no tool here called {}.",
                unknown.join(", ")
            ));
        }
        if told.is_empty() {
            told.push("Say in \"names\" which tools you need.".to_string());
        }
        Some(told.join(" "))
    }
}

#[cfg(test)]
mod tests;
