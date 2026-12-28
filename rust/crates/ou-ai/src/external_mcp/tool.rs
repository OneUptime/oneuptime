//! A project's MCP server's tools as OneUptime reads and keeps them: Node's
//! `readMcpToolDescription`, `McpToolFingerprint`, `getExternalMcpToolMarkCaution` and
//! `ExternalMcpServerCheck.toStoredTools` (through `readExternalMcpServerTools`).

use std::cmp::Ordering;

use serde_json::{json, Map, Value};

use super::js_json::{self, field, js_object, js_slice, utf16_len, JsJson};
use super::limits::{
    MAX_EXTERNAL_MCP_SERVER_TOOLS, MAX_EXTERNAL_MCP_TOOL_DESCRIPTION_CHARS,
    MAX_EXTERNAL_MCP_TOOL_NAME_CHARS,
};
use super::settings::js_trim;
use super::sha256_hex;

/// How many argument names of a tool are kept (`MAX_EXTERNAL_MCP_TOOL_ARGUMENT_NAMES`).
pub const MAX_EXTERNAL_MCP_TOOL_ARGUMENT_NAMES: usize = 30;
/// How much of an argument name is kept (`MAX_EXTERNAL_MCP_TOOL_ARGUMENT_NAME_CHARS`).
pub const MAX_EXTERNAL_MCP_TOOL_ARGUMENT_NAME_CHARS: usize = 64;
/// How much of a tool's title is kept.
const MAX_TOOL_TITLE_CHARS: usize = 200;
/// How much of a caution's word is kept.
const MAX_CAUTION_WORD_CHARS: usize = 128;

/// One tool a server offers (`McpToolDescription`).
#[derive(Debug, Clone, PartialEq)]
pub struct McpToolDescription {
    /// Its name, trimmed.
    pub name: String,
    /// Its title, from the tool or its annotations.
    pub title: Option<String>,
    /// What it does, in the server's words.
    pub description: Option<String>,
    /// The arguments it takes: an object schema, or an empty one.
    pub input_schema: JsJson,
    /// Whether the server marks it read-only (`readOnlyHint: true`).
    pub reads_only: bool,
    /// Whether the server marks it as one that may change something (`readOnlyHint: false` or
    /// `destructiveHint: true`).
    pub server_marks_as_change: bool,
}

/// The tools of a server's `tools/list` (`McpToolList`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct McpToolList {
    /// The tools kept.
    pub tools: Vec<McpToolDescription>,
    /// How many more there were than OneUptime keeps.
    pub left_out: usize,
    /// Whether every page was read.
    pub is_complete: bool,
}

/// The text of `value` when it is text with something in it, trimmed (`readText`).
pub(crate) fn read_text(value: Option<&JsJson>) -> Option<String> {
    match value {
        Some(JsJson::String(text)) if !js_trim(text).is_empty() => Some(js_trim(text).to_string()),
        _ => None,
    }
}

/// `readMcpToolDescription`: one entry of a `tools/list` answer, or `None` when it is not a
/// tool OneUptime can offer.
pub fn read_mcp_tool_description(value: &JsJson) -> Option<McpToolDescription> {
    let JsJson::Object(_) = value else {
        return None;
    };
    let Some(JsJson::String(name)) = field(value, "name") else {
        return None;
    };
    let name = js_trim(name);
    if name.is_empty() || utf16_len(name) > MAX_EXTERNAL_MCP_TOOL_NAME_CHARS {
        return None;
    }
    let annotations = match field(value, "annotations") {
        Some(annotations @ JsJson::Object(_)) => Some(annotations),
        _ => None,
    };
    let hint = |name: &str| annotations.and_then(|annotations| field(annotations, name));
    let input_schema = match field(value, "inputSchema") {
        Some(schema @ JsJson::Object(_)) if matches!(field(schema, "type"), Some(JsJson::String(kind)) if kind == "object") => {
            schema.clone()
        }
        _ => JsJson::Object(vec![
            ("type".to_string(), JsJson::String("object".to_string())),
            ("properties".to_string(), JsJson::Object(Vec::new())),
        ]),
    };
    Some(McpToolDescription {
        name: name.to_string(),
        title: read_text(field(value, "title")).or_else(|| read_text(hint("title"))),
        description: read_text(field(value, "description")),
        input_schema,
        reads_only: matches!(hint("readOnlyHint"), Some(JsJson::Bool(true))),
        server_marks_as_change: matches!(hint("readOnlyHint"), Some(JsJson::Bool(false)))
            || matches!(hint("destructiveHint"), Some(JsJson::Bool(true))),
    })
}

/// What a fingerprint is made under (`FINGERPRINT_VERSION`).
const FINGERPRINT_VERSION: &str = "oneuptime-external-mcp-tool-v1";
/// Keys whose arrays are sets, sorted before a fingerprint is made (`SET_VALUED_KEYS`).
const SET_VALUED_KEYS: [&str; 3] = ["enum", "required", "type"];
/// How deep a schema is read for a fingerprint (`MAX_DEPTH`).
const MAX_FINGERPRINT_DEPTH: usize = 64;

/// Two texts in JavaScript's order: by UTF-16 code unit.
fn utf16_order(left: &str, right: &str) -> Ordering {
    left.encode_utf16().cmp(right.encode_utf16())
}

/// Node's `canonicalize`: object keys sorted, set-valued arrays sorted, nothing deeper than a
/// fingerprint reads.
fn canonicalize(value: &JsJson, key: &str, depth: usize) -> JsJson {
    if depth > MAX_FINGERPRINT_DEPTH {
        return JsJson::Null;
    }
    match value {
        JsJson::Array(items) => {
            let items: Vec<JsJson> = items
                .iter()
                .map(|item| canonicalize(item, "", depth + 1))
                .collect();
            if !SET_VALUED_KEYS.contains(&key) {
                return JsJson::Array(items);
            }
            let mut texts: Vec<(String, JsJson)> = items
                .into_iter()
                .map(|item| (js_json::json_stringify(&item), item))
                .collect();
            texts.sort_by(|(left, _), (right, _)| utf16_order(left, right));
            JsJson::Array(texts.into_iter().map(|(_, item)| item).collect())
        }
        JsJson::Object(entries) => {
            let mut names: Vec<&(String, JsJson)> = entries.iter().collect();
            names.sort_by(|(left, _), (right, _)| utf16_order(left, right));
            js_object(
                names
                    .into_iter()
                    // `sorted.__proto__ = …` sets no key of its own.
                    .filter(|(name, _)| name != "__proto__")
                    .map(|(name, item)| (name.clone(), canonicalize(item, name, depth + 1)))
                    .collect(),
            )
        }
        JsJson::Deep => JsJson::Null,
        other => other.clone(),
    }
}

/// `getMcpToolFingerprint`: what a read-only mark of the tool holds to, so a tool whose
/// name, description or arguments change is not taken for the one marked.
pub fn mcp_tool_fingerprint(tool: &McpToolDescription) -> String {
    let text = js_json::json_stringify(&JsJson::Array(vec![
        JsJson::String(FINGERPRINT_VERSION.to_string()),
        JsJson::String(tool.name.clone()),
        JsJson::String(tool.description.clone().unwrap_or_default()),
        canonicalize(&tool.input_schema, "", 0),
    ]));
    sha256_hex(&text)
}

/// Why a tool's name or arguments say it may change something
/// (`ExternalMcpToolMarkCautionKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MarkCautionKind {
    /// Its name has a verb that changes something.
    NameSaysItChanges,
    /// It takes a command, a script or SQL.
    RunsWhatItIsGiven,
    /// One of its arguments can make it change something.
    ArgumentCanChange,
}

impl MarkCautionKind {
    /// The kind's name, as the Dashboard reads it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NameSaysItChanges => "NameSaysItChanges",
            Self::RunsWhatItIsGiven => "RunsWhatItIsGiven",
            Self::ArgumentCanChange => "ArgumentCanChange",
        }
    }
}

/// Why a person marking the tool read-only is asked to look twice
/// (`ExternalMcpToolMarkCaution`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MarkCaution {
    /// Why.
    pub kind: MarkCautionKind,
    /// The word that says so.
    pub word: String,
    /// The argument whose choice says so.
    pub argument: Option<String>,
}

/// Verbs of a tool name that change something (`CHANGE_VERBS`).
const CHANGE_VERBS: &[&str] = &[
    "add",
    "annotate",
    "apply",
    "approve",
    "archive",
    "assign",
    "attach",
    "ban",
    "call",
    "cancel",
    "close",
    "commit",
    "connect",
    "cordon",
    "create",
    "deactivate",
    "delete",
    "deploy",
    "destroy",
    "detach",
    "disable",
    "disconnect",
    "dismiss",
    "downgrade",
    "drain",
    "drop",
    "edit",
    "enable",
    "erase",
    "evict",
    "exec",
    "execute",
    "flush",
    "fork",
    "grant",
    "import",
    "insert",
    "install",
    "invite",
    "invoke",
    "kill",
    "lock",
    "manage",
    "mark",
    "merge",
    "migrate",
    "modify",
    "mount",
    "move",
    "mute",
    "overwrite",
    "patch",
    "pause",
    "post",
    "promote",
    "publish",
    "purge",
    "push",
    "put",
    "reboot",
    "reject",
    "remove",
    "rename",
    "reopen",
    "replace",
    "rerun",
    "reset",
    "restart",
    "restore",
    "resume",
    "retry",
    "revert",
    "revoke",
    "rollback",
    "run",
    "scale",
    "send",
    "set",
    "shell",
    "shutdown",
    "start",
    "stop",
    "submit",
    "subscribe",
    "suspend",
    "taint",
    "terminate",
    "toggle",
    "transfer",
    "trigger",
    "truncate",
    "unarchive",
    "unassign",
    "unban",
    "uncordon",
    "uninstall",
    "unlock",
    "unmount",
    "unmute",
    "unset",
    "unsubscribe",
    "unsuspend",
    "update",
    "upgrade",
    "upload",
    "upsert",
    "wipe",
    "write",
];

/// Verbs of a tool name that only read (`READ_VERBS`).
const READ_VERBS: &[&str] = &[
    "analyse",
    "analyze",
    "browse",
    "check",
    "compare",
    "count",
    "describe",
    "diff",
    "display",
    "echo",
    "estimate",
    "explain",
    "fetch",
    "find",
    "get",
    "health",
    "inspect",
    "list",
    "lookup",
    "peek",
    "ping",
    "preview",
    "query",
    "read",
    "retrieve",
    "search",
    "show",
    "stat",
    "status",
    "summarize",
    "tail",
    "validate",
    "verify",
    "version",
    "view",
    "wait",
    "watch",
];

/// Words that join two verbs (`JOINING_WORDS`).
const JOINING_WORDS: &[&str] = &["or", "and"];
/// Words of an argument that runs what it is given (`RUNS_WHAT_IT_IS_GIVEN_WORDS`).
const RUNS_WHAT_IT_IS_GIVEN_WORDS: &[&str] =
    &["cmd", "command", "commands", "script", "shell", "sql"];
/// Words of an argument that changes something (`ARGUMENT_CHANGE_WORDS`).
const ARGUMENT_CHANGE_WORDS: &[&str] = &[
    "apply",
    "delete",
    "destroy",
    "drop",
    "install",
    "kill",
    "overwrite",
    "purge",
    "reboot",
    "remove",
    "restart",
    "terminate",
    "uninstall",
    "wipe",
];
/// Arguments that turn a dry run off (`DRY_RUN_NAMES`).
const DRY_RUN_NAMES: &[&str] = &["dry_run", "dryrun", "dry-run"];
/// Arguments that choose what the tool does (`SELECTOR_ARGUMENT_NAMES`).
const SELECTOR_ARGUMENT_NAMES: &[&str] =
    &["action", "method", "op", "operation", "subcommand", "verb"];
/// HTTP methods that write (`WRITING_HTTP_METHODS`).
const WRITING_HTTP_METHODS: &[&str] = &["delete", "patch", "post", "put"];
/// How many arguments are read (`MAX_ARGUMENTS_READ`).
const MAX_ARGUMENTS_READ: usize = 200;
/// How many choices of an argument are read (`MAX_CHOICES_READ`).
const MAX_CHOICES_READ: usize = 200;

/// `splitExternalMcpToolWords`: the words of a name, `camelCase` and `HTTPServer` split,
/// lower-cased.
pub fn split_external_mcp_tool_words(name: &str) -> Vec<String> {
    let chars: Vec<char> = js_slice(name, 256).chars().collect();
    let lower_or_digit = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit();
    let mut spaced = String::with_capacity(name.len() + 8);
    let mut at = 0;
    // `/([a-z0-9])([A-Z])|([A-Z])([A-Z][a-z])/g`, each match replaced by its two parts with a
    // space between, the search going on after it.
    while at < chars.len() {
        let next = chars.get(at + 1).copied();
        let after = chars.get(at + 2).copied();
        let current = chars[at];
        if lower_or_digit(current) && next.is_some_and(|c| c.is_ascii_uppercase()) {
            spaced.push(current);
            spaced.push(' ');
            spaced.extend(next);
            at += 2;
        } else if current.is_ascii_uppercase()
            && next.is_some_and(|c| c.is_ascii_uppercase())
            && after.is_some_and(|c| c.is_ascii_lowercase())
        {
            spaced.push(current);
            spaced.push(' ');
            spaced.extend(next);
            spaced.extend(after);
            at += 3;
        } else {
            spaced.push(current);
            at += 1;
        }
    }
    spaced
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_ascii_lowercase)
        .collect()
}

/// `findChangeVerbOfName`: the first verb of `name` that changes something, unless a verb that
/// only reads comes first (and is not joined to one that changes).
fn find_change_verb_of_name(name: &str) -> Option<String> {
    let words = split_external_mcp_tool_words(name);
    let is_change = |word: &str| CHANGE_VERBS.contains(&word);
    let is_read = |word: &str| READ_VERBS.contains(&word);
    for (index, word) in words.iter().enumerate() {
        if is_change(word) {
            return Some(word.clone());
        }
        if !is_read(word) {
            continue;
        }
        let mut next = index + 1;
        while next + 1 < words.len()
            && JOINING_WORDS.contains(&words[next].as_str())
            && (is_change(&words[next + 1]) || is_read(&words[next + 1]))
        {
            if is_change(&words[next + 1]) {
                return Some(words[next + 1].clone());
            }
            next += 2;
        }
        return None;
    }
    None
}

/// `readChoices`: the text choices an argument's schema lists, or `None` when it lists none.
fn read_choices(schema: &JsJson) -> Option<Vec<String>> {
    let mut choices: Vec<String> = Vec::new();
    let mut is_listed = false;
    let take = |value: &JsJson, choices: &mut Vec<String>| {
        if let JsJson::String(text) = value {
            if choices.len() < MAX_CHOICES_READ {
                choices.push(text.clone());
            }
        }
    };
    if let Some(JsJson::Array(items)) = field(schema, "enum") {
        is_listed = true;
        items.iter().for_each(|item| take(item, &mut choices));
    }
    if let Some(constant) = field(schema, "const") {
        is_listed = true;
        take(constant, &mut choices);
    }
    for key in ["oneOf", "anyOf"] {
        let Some(JsJson::Array(options)) = field(schema, key) else {
            continue;
        };
        for option in options.iter().filter(|o| matches!(o, JsJson::Object(_))) {
            if let Some(constant) = field(option, "const") {
                is_listed = true;
                take(constant, &mut choices);
            } else if let Some(JsJson::Array(items)) = field(option, "enum") {
                is_listed = true;
                items.iter().for_each(|item| take(item, &mut choices));
            }
        }
    }
    is_listed.then_some(choices)
}

/// `findArgumentCaution`.
fn find_argument_caution(argument: &str, schema: &JsJson) -> Option<MarkCaution> {
    let words = split_external_mcp_tool_words(argument);
    let caution = |kind, word: &str, argument: Option<&str>| MarkCaution {
        kind,
        word: word.to_string(),
        argument: argument.map(str::to_string),
    };
    if words
        .iter()
        .any(|word| RUNS_WHAT_IT_IS_GIVEN_WORDS.contains(&word.as_str()))
    {
        return Some(caution(MarkCautionKind::RunsWhatItIsGiven, argument, None));
    }
    let lower = argument.to_lowercase();
    if DRY_RUN_NAMES.contains(&lower.as_str())
        || words
            .iter()
            .any(|word| ARGUMENT_CHANGE_WORDS.contains(&word.as_str()))
    {
        return Some(caution(MarkCautionKind::ArgumentCanChange, argument, None));
    }
    if !SELECTOR_ARGUMENT_NAMES.contains(&lower.as_str()) {
        return None;
    }
    let choices = match schema {
        JsJson::Object(_) => read_choices(schema),
        _ => None,
    };
    let Some(choices) = choices else {
        return Some(caution(MarkCautionKind::ArgumentCanChange, argument, None));
    };
    choices.iter().find_map(|choice| {
        let value = js_trim(choice).to_lowercase();
        let changes = CHANGE_VERBS.contains(&value.as_str())
            || WRITING_HTTP_METHODS.contains(&value.as_str())
            || find_change_verb_of_name(choice).is_some();
        changes.then(|| caution(MarkCautionKind::ArgumentCanChange, choice, Some(argument)))
    })
}

/// `getExternalMcpToolMarkCaution`: why a tool's name or arguments say it may change
/// something, if they do.
pub fn external_mcp_tool_mark_caution(name: &str, input_schema: &JsJson) -> Option<MarkCaution> {
    if let Some(verb) = find_change_verb_of_name(name) {
        return Some(MarkCaution {
            kind: MarkCautionKind::NameSaysItChanges,
            word: verb,
            argument: None,
        });
    }
    let Some(JsJson::Object(properties)) = field(input_schema, "properties") else {
        return None;
    };
    properties
        .iter()
        .take(MAX_ARGUMENTS_READ)
        .find_map(|(argument, schema)| find_argument_caution(argument, schema))
}

/// `readText` of the stored tool: trimmed, at most `max` characters, the last an ellipsis.
fn stored_text(text: Option<&String>, max: usize) -> Option<String> {
    let text = js_trim(text?);
    if text.is_empty() {
        return None;
    }
    Some(match utf16_len(text) > max {
        true => format!("{}…", js_slice(text, max - 1)),
        false => text.to_string(),
    })
}

/// `ExternalMcpServerCheck.toStoredTools`: the tools as the server's row keeps them, and the
/// Dashboard shows them.
pub fn to_stored_tools(tools: &[McpToolDescription]) -> Vec<Value> {
    let mut stored: Vec<Value> = Vec::new();
    let mut names: Vec<&str> = Vec::new();
    for tool in tools {
        if stored.len() >= MAX_EXTERNAL_MCP_SERVER_TOOLS {
            break;
        }
        if utf16_len(&tool.name) > MAX_EXTERNAL_MCP_TOOL_NAME_CHARS
            || js_trim(&tool.name).is_empty()
            || names.contains(&js_trim(&tool.name))
        {
            continue;
        }
        names.push(js_trim(&tool.name));
        let mut entry = Map::new();
        entry.insert("name".into(), json!(js_trim(&tool.name)));
        entry.insert("readsOnly".into(), json!(tool.reads_only));
        if let Some(title) = stored_text(tool.title.as_ref(), MAX_TOOL_TITLE_CHARS) {
            entry.insert("title".into(), json!(title));
        }
        if let Some(description) = stored_text(
            tool.description.as_ref(),
            MAX_EXTERNAL_MCP_TOOL_DESCRIPTION_CHARS,
        ) {
            entry.insert("description".into(), json!(description));
        }
        if tool.server_marks_as_change {
            entry.insert("serverMarksAsChange".into(), json!(true));
        }
        entry.insert("fingerprint".into(), json!(mcp_tool_fingerprint(tool)));
        if let Some(caution) = external_mcp_tool_mark_caution(&tool.name, &tool.input_schema) {
            let word = js_trim(&caution.word);
            if !word.is_empty() {
                let mut kept = Map::new();
                kept.insert("kind".into(), json!(caution.kind.as_str()));
                kept.insert("word".into(), json!(js_slice(word, MAX_CAUTION_WORD_CHARS)));
                if let Some(argument) = caution
                    .argument
                    .as_deref()
                    .map(js_trim)
                    .filter(|argument| !argument.is_empty())
                {
                    kept.insert(
                        "argument".into(),
                        json!(js_slice(argument, MAX_CAUTION_WORD_CHARS)),
                    );
                }
                entry.insert("markCaution".into(), Value::Object(kept));
            }
        }
        let argument_names: Vec<String> = match field(&tool.input_schema, "properties") {
            Some(JsJson::Object(properties)) => properties
                .iter()
                .map(|(name, _)| js_trim(name))
                .filter(|name| !name.is_empty())
                .take(MAX_EXTERNAL_MCP_TOOL_ARGUMENT_NAMES)
                .map(|name| js_slice(name, MAX_EXTERNAL_MCP_TOOL_ARGUMENT_NAME_CHARS).to_string())
                .collect(),
            _ => Vec::new(),
        };
        entry.insert("argumentNames".into(), json!(argument_names));
        stored.push(Value::Object(entry));
    }
    stored
}

/// `countExternalMcpServerReadOnlyTools` of stored tools.
pub fn count_read_only_tools(tools: &[Value]) -> usize {
    tools
        .iter()
        .filter(|tool| tool.get("readsOnly") == Some(&Value::Bool(true)))
        .count()
}

#[cfg(test)]
#[path = "tool_coverage_tests.rs"]
mod coverage_tests;
