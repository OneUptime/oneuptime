//! Sink call parsing, written-value extraction, redaction helpers, and candidate building.

use super::*;
use std::collections::HashSet;

use ou_ai::production_review::sensitive_report::{
    ProductionReviewLeakSuggestionJson, SensitiveDataLeakKind, SensitiveDataSink,
    SECRETS_IN_TELEMETRY_CHECK_ID, SENSITIVE_DATA_IN_TELEMETRY_CHECK_ID, SENSITIVE_DATA_LIMITS,
    SENSITIVE_DATA_TO_AI_CHECK_ID,
};
use ou_data_classifier::data_type_catalog::built_in_data_type;
use ou_data_classifier::js::JsString;
use ou_database_agent::js::{js_trim, utf16_prefix};

use crate::data_security::risk::Sensitivity;
use crate::production_review::sensitive_data::candidate::SensitiveDataCandidate;
use crate::production_review::sensitive_data::code::{
    code_language, last_part_of, receiver_of, tokenize, CodeLanguage, CodeToken, CodeTokenKind,
    TokenizeInput,
};
use crate::production_review::sensitive_data::names::{
    highest_sensitivity, is_any_secret, NamedDataType, SensitiveNameMatcher,
};
use crate::production_review::sensitive_data::patch::{
    extension_of, is_marked_not_sensitive, read_new_lines, PatchLine, PatchLineKind,
};
use crate::production_review::sensitive_data::words::describe_data_type;

/// What [`find_sink_calls`] reads.
#[derive(Debug, Clone, Copy)]
pub struct SinkCallsInput<'a> {
    pub lines: &'a [JsString],
    pub line: usize,
    pub language: CodeLanguage,
    pub is_ruby: bool,
    /// Elixir raises with no parentheses as Ruby does.
    pub is_elixir: bool,
    /// The names the file makes a metric's instrument of.
    pub instruments: Option<&'a HashSet<String>>,
}

/// `findSinkCalls`: the calls to a sink on one line, read from its tokens - a name followed by
/// "(" (or Rust's "!(", or `new Name(`), a chained call's method after the call before it, and
/// in Ruby a log call with no parentheses, and in Ruby and Elixir an exception raised with none.
pub fn find_sink_calls(input: SinkCallsInput<'_>) -> Vec<SinkCall> {
    let mut calls = Vec::new();
    let tokens = tokenize(TokenizeInput {
        lines: input.lines,
        language: input.language,
        line: input.line,
        column: 0,
        last_line: input.line,
        until_closed: false,
    })
    .tokens;
    // The name of the call each open "(" is, to name a chained call's receiver.
    let mut open_calls: Vec<String> = Vec::new();
    let mut last_closed_call = String::new();
    // A "(" that is no call's - a group - and the first name in it.
    let mut open_groups: Vec<String> = Vec::new();
    let mut last_closed_group = String::new();
    for (index, token) in tokens.iter().enumerate() {
        let before = index.checked_sub(1).and_then(|at| tokens.get(at));
        if token.kind == CodeTokenKind::Punct {
            if token.text == "(" {
                open_calls.push(
                    before
                        .filter(|before| before.kind == CodeTokenKind::Name)
                        .map(|before| before.text.clone())
                        .unwrap_or_default(),
                );
                open_groups.push(String::new());
            } else if token.text == ")" {
                last_closed_call = open_calls.pop().unwrap_or_default();
                last_closed_group = open_groups.pop().unwrap_or_default();
            }
            continue;
        }
        if token.kind != CodeTokenKind::Name {
            continue;
        }
        if open_calls.last().is_some_and(String::is_empty)
            && open_groups.last().is_some_and(String::is_empty)
        {
            if let Some(group) = open_groups.last_mut() {
                *group = token.text.clone();
            }
        }
        let next = tokens.get(index + 1);
        let after_next = tokens.get(index + 2);
        let is_chained = is_punct(before, ".")
            && is_punct(index.checked_sub(2).and_then(|at| tokens.get(at)), ")");
        let (is_constructor, is_thrown) = read_words_before(&tokens, index);
        let (open, is_macro) = if is_punct(next, "(") {
            (next, false)
        } else if is_punct(next, "!") && is_punct(after_next, "(") {
            (after_next, true)
        } else {
            (None, false)
        };
        if let Some(open) = open {
            let read = read_sink(SinkQuery {
                name: &token.text,
                receiver: is_chained.then_some(last_closed_call.as_str()),
                is_macro,
                is_constructor,
                is_thrown,
                instruments: input.instruments,
            });
            if let Some(read) = read {
                calls.push(SinkCall {
                    sink: read.sink,
                    name: if is_chained {
                        format!("{last_closed_call}.{}", token.text)
                    } else {
                        token.text.clone()
                    },
                    line: input.line,
                    column: open.column + 1,
                    is_parenless: false,
                    is_error_report: read.is_error_report,
                    is_identity: read.is_identity,
                    is_tags: read.is_tags,
                });
                continue;
            }
            // A session SDK's command, or OneUptime's queue's each.
            if !is_macro && !is_constructor {
                let receiver = if is_chained {
                    if last_closed_call.is_empty() {
                        last_closed_group.as_str()
                    } else {
                        last_closed_call.as_str()
                    }
                } else {
                    receiver_of(&token.text)
                };
                calls.extend(find_session_command(
                    &token.text,
                    receiver,
                    input.lines,
                    input.language,
                    input.line,
                    open.column + 1,
                ));
            }
            continue;
        }
        let Some(next) = next.filter(|next| {
            next.line == token.line
                && matches!(next.kind, CodeTokenKind::String | CodeTokenKind::Name)
        }) else {
            continue;
        };
        // Ruby's and Elixir's `raise ArgumentError, "bad #{email}"`, with no parentheses.
        if (input.is_ruby || input.is_elixir)
            && PARENLESS_RAISE_WORDS.contains(&token.text.as_str())
            && (input.is_ruby || token.text == "raise")
            && !is_punct(before, ".")
        {
            // Named as it is written: `raise ArgumentError`, or `raise` alone before a message.
            calls.push(SinkCall {
                sink: SensitiveDataSink::Exception,
                name: if next.kind == CodeTokenKind::Name {
                    format!("{} {}", token.text, next.text)
                } else {
                    token.text.clone()
                },
                line: input.line,
                column: next.column,
                is_parenless: true,
                is_error_report: false,
                is_identity: None,
                is_tags: false,
            });
            continue;
        }
        // Ruby's `logger.info "signup #{email}"`, with no parentheses.
        if input.is_ruby
            && get_sink(SinkQuery {
                name: &token.text,
                ..SinkQuery::default()
            }) == Some(SensitiveDataSink::Log)
        {
            calls.push(SinkCall {
                sink: SensitiveDataSink::Log,
                name: token.text.clone(),
                line: input.line,
                column: next.column,
                is_parenless: true,
                is_error_report: false,
                is_identity: None,
                is_tags: false,
            });
        }
    }
    calls
}

#[derive(Debug, Clone)]
pub(super) struct Frame {
    pub(super) bracket: &'static str,
    /// What is in it is changed before it is written (hash(...)).
    pub(super) is_transformed: bool,
    /// What is in it is written whole (JSON.stringify(...)).
    pub(super) is_serialized: bool,
    /// The key what comes next is written under, until a ",".
    pub(super) pending_key: Option<String>,
    /// The key this bracket itself is written under: its entries' path.
    pub(super) path: Option<String>,
}

pub(super) fn join_key(path: Option<&str>, key: &str) -> String {
    match path {
        Some(path) if !path.is_empty() && !WRAPPER_KEYS.contains(&to_lower(path).as_str()) => {
            format!("{path}.{key}")
        }
        _ => key.to_string(),
    }
}

/// `isKeyLike`: a key as a person writes one - no spaces, not too long, made of name characters.
pub(super) fn is_key_like(text: &str) -> bool {
    let length = JsString::from(text).as_js().len();
    length > 0
        && length <= 100
        && text
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || "_.-:".contains(character))
}

/// Names that are literals, in the languages services are written in.
pub(super) const LITERAL_NAMES: &[&str] = &[
    "null",
    "undefined",
    "none",
    "nil",
    "true",
    "false",
    "nan",
    "this",
    "self",
];

/// The tokens that, after a value, say it is only asked about.
pub(super) const QUESTION_AFTER: &[&str] = &["?", "==", "!=", "===", "!==", "<", ">", "<=", ">="];

/// `asGetterValue`: a getter's name, as the value it gets - getEmail is email.
pub(super) fn as_getter_value(name: &str) -> Option<String> {
    let last = last_part_of(name);
    let bytes = last.as_bytes();
    if !(last.starts_with("get") || last.starts_with("Get"))
        || bytes.len() <= 3
        || !bytes[3].is_ascii_uppercase()
    {
        return None;
    }
    let value = format!("{}{}", last[3..4].to_lowercase(), &last[4..]);
    let receiver = receiver_of(name);
    Some(if receiver.is_empty() {
        value
    } else {
        format!("{receiver}.{value}")
    })
}

/// What [`read_written_values`] reads.
#[derive(Debug, Clone, Copy)]
pub struct WrittenValuesInput<'a> {
    pub tokens: &'a [CodeToken],
    pub sink_name: &'a str,
    pub extension: &'a str,
    /// A log call's first argument, when it is a string, is its message - never a key.
    pub is_first_string_message: bool,
}

pub(super) struct Walk {
    pub(super) values: Vec<WrittenValue>,
    pub(super) is_ruby: bool,
    pub(super) is_first_string_message: bool,
}

impl Walk {
    pub(super) fn walk(&mut self, tokens: &[CodeToken], root: Frame, is_in_string: bool) {
        let mut frames: Vec<Frame> = vec![root];
        let mut index = 0;
        while index < tokens.len() {
            let token = &tokens[index];
            let top = frames.len() - 1;
            let next = tokens.get(index + 1);
            let before = index.checked_sub(1).and_then(|at| tokens.get(at));
            if token.kind == CodeTokenKind::Punct {
                match token.text.as_str() {
                    opening @ ("(" | "[" | "{") => {
                        let call_name = if opening == "(" {
                            before
                                .filter(|before| before.kind == CodeTokenKind::Name)
                                .map_or("", |before| before.text.as_str())
                        } else {
                            ""
                        };
                        let frame = &frames[top];
                        let path = if opening == "(" {
                            frame.path.clone()
                        } else {
                            match &frame.pending_key {
                                Some(key) => Some(join_key(frame.path.as_deref(), key)),
                                None => frame.path.clone(),
                            }
                        };
                        frames.push(Frame {
                            bracket: match opening {
                                "(" => "(",
                                "[" => "[",
                                _ => "{",
                            },
                            is_transformed: frame.is_transformed
                                || (!call_name.is_empty() && is_transform_call(call_name)),
                            is_serialized: !call_name.is_empty() && is_serializer_call(call_name),
                            pending_key: None,
                            path,
                        });
                    }
                    ")" | "]" | "}" if frames.len() > 1 => {
                        frames.pop();
                    }
                    "," => frames[top].pending_key = None,
                    _ => {}
                }
                index += 1;
                continue;
            }
            if token.kind == CodeTokenKind::String {
                // A key: "email": value, 'email' => $email, "email" = value.
                if is_punct(next, ":")
                    || is_punct(next, "=>")
                    || (is_punct(next, "=") && frames[top].bracket != "(")
                {
                    frames[top].pending_key = Some(token.text.clone());
                    index += 2;
                    continue;
                }
                // A key and its value as a call's two arguments: setAttribute("user.email", email).
                let is_message = self.is_first_string_message
                    && frames.len() == 1
                    && !is_in_string
                    && index == 0;
                if is_punct(next, ",")
                    && frames[top].bracket == "("
                    && !is_message
                    && is_key_like(&token.text)
                {
                    frames[top].pending_key = Some(token.text.clone());
                    index += 2;
                    continue;
                }
                if !frames[top].is_transformed {
                    for part in &token.parts {
                        let root = Frame {
                            bracket: "(",
                            is_transformed: false,
                            is_serialized: false,
                            pending_key: frames[top].pending_key.clone(),
                            path: frames[top].path.clone(),
                        };
                        self.walk(part, root, true);
                    }
                }
                index += 1;
                continue;
            }
            if token.kind != CodeTokenKind::Name {
                index += 1;
                continue;
            }
            // A key: email: value, email=value (Python, Rust's tracing), :email => value.
            if (is_punct(next, ":") && (frames[top].bracket == "{" || self.is_ruby))
                || is_punct(next, "=>")
                || (is_punct(next, "=") && frames[top].bracket == "(")
            {
                frames[top].pending_key = Some(token.text.clone());
                index += 2;
                continue;
            }
            // A literal is no value of the data: { email: null } names a field.
            if frames[top].is_transformed || LITERAL_NAMES.contains(&to_lower(&token.text).as_str())
            {
                index += 1;
                continue;
            }
            // A call: its arguments are read as the walk goes on; a getter is its value.
            let mut chain = token.text.clone();
            if is_punct(next, "(") {
                let getter = as_getter_value(&token.text);
                let is_empty_call = is_punct(tokens.get(index + 2), ")");
                let method = to_lower(last_part_of(&token.text));
                if is_empty_call && SERIALIZER_METHODS.contains(&method.as_str()) {
                    // user.toJSON(): the receiver, written whole - when it is a person's record.
                    let receiver = receiver_of(&token.text);
                    let whole = if receiver.is_empty() {
                        None
                    } else {
                        whole_kind_of(receiver, true, self.is_ruby)
                    };
                    if let Some(whole) = whole {
                        let frame = &frames[top];
                        self.values.push(WrittenValue {
                            key: frame
                                .pending_key
                                .as_deref()
                                .map(|key| join_key(frame.path.as_deref(), key)),
                            chain: Some(receiver.to_string()),
                            line: token.line,
                            is_in_string,
                            whole: Some(whole),
                        });
                    }
                    index += 3;
                    continue;
                }
                match getter.filter(|_| is_empty_call) {
                    Some(getter) => {
                        chain = getter;
                        index += 2;
                    }
                    None => {
                        index += 1;
                        continue;
                    }
                }
            }
            // Only asked about: !!email, email === undefined, email ? a : b.
            let after = tokens.get(index + 1);
            if is_punct(before, "!")
                || after.is_some_and(|after| {
                    after.kind == CodeTokenKind::Punct
                        && QUESTION_AFTER.contains(&after.text.as_str())
                })
                || before.is_some_and(|before| {
                    before.kind == CodeTokenKind::Name
                        && (before.text == "typeof" || before.text == "not")
                })
            {
                index += 1;
                continue;
            }
            let is_spread = is_punct(before, "...") || is_punct(before, "**");
            let frame = &frames[top];
            // A shorthand property: { email } is { email: email }.
            let is_shorthand = frame.bracket == "{"
                && frame.pending_key.is_none()
                && (is_punct(before, "{") || is_punct(before, ","))
                && (is_punct(after, ",") || is_punct(after, "}"));
            let key = if is_shorthand {
                Some(join_key(frame.path.as_deref(), &token.text))
            } else {
                frame
                    .pending_key
                    .as_deref()
                    .map(|key| join_key(frame.path.as_deref(), key))
            };
            let whole = whole_kind_of(&chain, is_spread || frame.is_serialized, self.is_ruby);
            self.values.push(WrittenValue {
                key,
                chain: Some(chain),
                line: token.line,
                is_in_string,
                whole,
            });
            index += 1;
        }
    }
}

/// `readWrittenValues`: what one call is handed, read from its argument tokens - each value with
/// the key it goes in under, what its strings interpolate, and what is written whole.
pub fn read_written_values(input: WrittenValuesInput<'_>) -> Vec<WrittenValue> {
    let mut walk = Walk {
        values: Vec::new(),
        is_ruby: input.extension == "rb",
        is_first_string_message: input.is_first_string_message,
    };
    let root = Frame {
        bracket: "(",
        is_transformed: false,
        is_serialized: false,
        pending_key: None,
        path: None,
    };
    walk.walk(input.tokens, root, false);
    let _ = input.sink_name;
    walk.values
}

/// `wholeKindOf`: what a value is when it is written whole - a request's body, headers or
/// cookies, or a record of a person.
pub fn whole_kind_of(
    chain: &str,
    is_written_whole: bool,
    is_ruby: bool,
) -> Option<WholeObjectKind> {
    let lower = to_lower(chain);
    let lower = lower.as_str();
    if REQUEST_HEADERS.contains(&lower) {
        return Some(WholeObjectKind::Headers);
    }
    if REQUEST_COOKIES.contains(&lower) {
        return Some(WholeObjectKind::Cookies);
    }
    if REQUEST_BODIES.contains(&lower) || (is_ruby && lower == "params") {
        return Some(WholeObjectKind::Body);
    }
    if PERSON_RECORDS.contains(&lower)
        || (is_written_whole && PERSON_RECORDS_WHEN_WRITTEN_WHOLE.contains(&lower))
    {
        return Some(WholeObjectKind::Record);
    }
    None
}

/// `typesOfWhole`: the kinds of data a whole object is known to carry.
fn types_of_whole(kind: WholeObjectKind) -> Vec<NamedDataType> {
    let id = match kind {
        WholeObjectKind::Headers => "authorization-header",
        WholeObjectKind::Cookies => "generic-secret",
        WholeObjectKind::Body | WholeObjectKind::Record => return Vec::new(),
    };
    built_in_data_type(id)
        .map(|info| NamedDataType {
            id: info.id.to_string(),
            name: info.name.to_string(),
            sensitivity: Sensitivity::parse(info.sensitivity).unwrap_or_default(),
            category: Some(info.category.to_string()),
        })
        .into_iter()
        .collect()
}

fn whole_sensitivity(kind: WholeObjectKind) -> Sensitivity {
    match kind {
        WholeObjectKind::Headers | WholeObjectKind::Cookies => Sensitivity::Restricted,
        WholeObjectKind::Body | WholeObjectKind::Record => Sensitivity::Confidential,
    }
}

fn check_id_of(sink: SensitiveDataSink, types: &[NamedDataType]) -> &'static str {
    if sink == SensitiveDataSink::AiPrompt {
        return SENSITIVE_DATA_TO_AI_CHECK_ID;
    }
    if is_any_secret(types) {
        SECRETS_IN_TELEMETRY_CHECK_ID
    } else {
        SENSITIVE_DATA_IN_TELEMETRY_CHECK_ID
    }
}

/// `SINK_WORDS`.
fn sink_words(sink: SensitiveDataSink) -> &'static str {
    match sink {
        SensitiveDataSink::Log => "Writes {{what}} to a log",
        SensitiveDataSink::Span => "Writes {{what}} to a span",
        SensitiveDataSink::Metric => "Puts {{what}} in a metric label",
        SensitiveDataSink::AiPrompt => "Sends {{what}} to an AI provider",
        SensitiveDataSink::Exception => "Writes {{what}} to an exception",
        SensitiveDataSink::Session => "Identifies a recorded session by {{what}}",
    }
}

/// `isSessionLabel`: a value a session's call is handed is who its user is - handed on its own,
/// or under the key an identity is - or one of the user's traits, under its key. A tag is never
/// who the user is, whatever its key.
fn is_session_label(call: &SinkCall, value: &WrittenValue) -> bool {
    if call.is_tags {
        return false;
    }
    value.key.as_deref().is_none_or(|key| {
        key.is_empty() || SESSION_IDENTITY_KEYS.contains(&to_lower(last_part_of(key)).as_str())
    })
}

/// Why a session's tag is a point of its own (`SESSION_TAGS_WHY`): who reads it.
pub const SESSION_TAGS_WHY: &str =
    "A session's tags are stored as sent, and everyone who can list sessions reads them.";

/// `sinkWordsOf`: how a point's sentence says where its value goes.
fn sink_words_of(call: &SinkCall, value: &WrittenValue) -> &'static str {
    let has_key = value.key.as_deref().is_some_and(|key| !key.is_empty());
    match call.sink {
        SensitiveDataSink::Session if call.is_tags => {
            "Writes {{what}} to a recorded session's tags"
        }
        SensitiveDataSink::Session if is_session_label(call, value) => {
            sink_words(SensitiveDataSink::Session)
        }
        SensitiveDataSink::Session => "Writes {{what}} to a recorded session's user",
        SensitiveDataSink::Exception if call.is_error_report => {
            "Writes {{what}} to an error report"
        }
        SensitiveDataSink::Exception if value.is_in_string || !has_key => {
            "Writes {{what}} to an exception's message"
        }
        sink => sink_words(sink),
    }
}

/// `locationOf`: where production would keep what a call writes, as a telemetry finding names
/// it.
fn location_of(call: &SinkCall, value: &WrittenValue) -> String {
    let key = value.key.as_deref().filter(|key| !key.is_empty());
    match call.sink {
        // A tag under its key; one whose key is not spelled out, the tags whole.
        SensitiveDataSink::Session if call.is_tags => key.map_or_else(
            || SESSION_TAGS_LOCATION.to_string(),
            |key| format!("{SESSION_TAGS_LOCATION_PREFIX}{key}"),
        ),
        SensitiveDataSink::Session if is_session_label(call, value) => {
            SESSION_LABEL_LOCATION.to_string()
        }
        SensitiveDataSink::Session => format!(
            "{SESSION_TRAITS_LOCATION_PREFIX}{}",
            value.key.as_deref().unwrap_or_default()
        ),
        SensitiveDataSink::Exception => match key.filter(|_| call.is_error_report) {
            Some(key) => format!("attributes.{key}"),
            None => "message".to_string(),
        },
        _ => key.map_or_else(|| "body".to_string(), |key| format!("attributes.{key}")),
    }
}

/// `WHOLE_WORDS`.
fn whole_words(kind: WholeObjectKind) -> &'static str {
    match kind {
        WholeObjectKind::Body => "a whole request body",
        WholeObjectKind::Headers => "a request's headers",
        WholeObjectKind::Cookies => "a request's cookies",
        WholeObjectKind::Record => "a whole record of a person",
    }
}

/// `WHOLE_WHY`.
fn whole_why(kind: WholeObjectKind) -> &'static str {
    match kind {
        WholeObjectKind::Body => "A body can carry passwords, tokens and personal data.",
        WholeObjectKind::Headers => "They carry its authorization header and cookies.",
        WholeObjectKind::Cookies => "They carry its session.",
        WholeObjectKind::Record => "Every field of it is written, personal data too.",
    }
}

fn sentence_of(words: &str, what: &str, subject: &str, where_: &str) -> String {
    format!(
        "{}: `{subject}`, in `{where_}`.",
        words.replacen("{{what}}", what, 1)
    )
}

/// `withSessionTagsWhy`: a point's sentence, with who reads a session's tags after it.
fn with_session_tags_why(call: &SinkCall, text: String) -> String {
    if call.sink == SensitiveDataSink::Session && call.is_tags {
        format!("{text} {SESSION_TAGS_WHY}")
    } else {
        text
    }
}

struct FixInput<'a> {
    sink: SensitiveDataSink,
    subject: &'a str,
    is_secret: bool,
    whole: Option<WholeObjectKind>,
    helper: Option<&'a str>,
    is_error_report: bool,
    is_session_label: bool,
    is_session_tag: bool,
}

/// `fixOf`: the change that fixes a candidate, in English.
fn fix_of(input: FixInput<'_>) -> String {
    let subject = input.subject;
    if let Some(whole) = input.whole {
        return if whole == WholeObjectKind::Record {
            "Write only the fields you need, by name, and none that holds personal data."
        } else {
            "Write only the fields you need, by name, and none of its secrets."
        }
        .to_string();
    }
    if input.sink == SensitiveDataSink::AiPrompt {
        return format!("Leave `{subject}` out of the prompt, or put a placeholder in its place that the answer does not need.");
    }
    if input.is_secret {
        return format!(
            "Leave `{subject}` out: everyone who reads the telemetry could read the secret."
        );
    }
    // Masked, every user would be one: an id tells them apart.
    if input.sink == SensitiveDataSink::Session && input.is_session_label {
        return format!(
            "Identify the session by an opaque id, such as the user's id, never by `{subject}`."
        );
    }
    if let Some(helper) = input.helper {
        return format!(
            "Pass `{subject}` through `{helper}` first, as this change does elsewhere, or leave it out."
        );
    }
    if input.sink == SensitiveDataSink::Exception {
        return if input.is_error_report {
            format!("Leave `{subject}` out of the error report, or send a hash of it when you need to tell values apart.")
        } else {
            format!("Leave `{subject}` out of the exception: name the field it is about, never what it holds.")
        };
    }
    if input.sink == SensitiveDataSink::Session && input.is_session_tag {
        return format!("Leave `{subject}` out of the session's tags, or tag the session with an opaque value instead, such as an id.");
    }
    if input.sink == SensitiveDataSink::Session {
        return format!("Leave `{subject}` out of the session's user details, or send a hash of it when you need to tell users apart.");
    }
    format!("Leave `{subject}` out, or write a hash of it when you need to tell values apart.")
}

/// `findRedactionHelper`: the first function the file's changed code calls that redacts or
/// masks a value.
pub fn find_redaction_helper(lines: &[JsString], language: CodeLanguage) -> Option<String> {
    let tokens = tokenize(TokenizeInput {
        lines,
        language,
        line: 0,
        column: 0,
        last_line: lines.len().saturating_sub(1).min(MAX_LINES_READ),
        until_closed: false,
    })
    .tokens;
    tokens
        .iter()
        .enumerate()
        .find(|(index, token)| {
            token.kind == CodeTokenKind::Name
                && is_punct(tokens.get(index + 1), "(")
                && words_of_name(&token.text).iter().any(|word| {
                    [
                        "redact",
                        "mask",
                        "scrub",
                        "anonymize",
                        "anonymise",
                        "pseudonymize",
                        "pseudonymise",
                        "obfuscate",
                    ]
                    .contains(&word.as_str())
                })
                && JsString::from(token.text.as_str()).as_js().len()
                    <= SENSITIVE_DATA_LIMITS.max_subject_length
        })
        .map(|(_, token)| token.text.clone())
}

/// `withoutEntry`: a line without one entry of the object literal it holds, as the line would
/// read with that value left out - none when the entry is not one this can take out safely.
pub fn without_entry(line_text: &str, key: &str) -> Option<String> {
    let open = line_text.find('{')?;
    let close = line_text.rfind('}').filter(|close| *close > open)?;
    let inside = &line_text[open + 1..close];
    // No nested brackets or strings with commas: the entries split cleanly.
    if ["{", "}", "(", ")", "[", "]", "`"]
        .iter()
        .any(|character| inside.contains(character))
    {
        return None;
    }
    let entries: Vec<&str> = inside.split(',').collect();
    let kept: Vec<&str> = entries
        .iter()
        .copied()
        .filter(|entry| {
            let trimmed = js_trim(entry);
            let entry_key = trimmed.find(':').map_or(trimmed, |colon| &trimmed[..colon]);
            let entry_key: String = js_trim(entry_key)
                .chars()
                .filter(|character| *character != '"' && *character != '\'')
                .collect();
            entry_key != key
        })
        .collect();
    if kept.len() == entries.len() || kept.is_empty() {
        // Not there, or the object would be empty: a person decides what stays.
        return if kept.is_empty() {
            without_empty_object(line_text, open, close)
        } else {
            None
        };
    }
    let rebuilt = kept
        .iter()
        .map(|entry| js_trim(entry))
        .filter(|entry| !entry.is_empty())
        .collect::<Vec<_>>()
        .join(", ");
    Some(format!(
        "{}{{ {rebuilt} }}{}",
        &line_text[..open],
        &line_text[close + 1..]
    ))
}

/// `withoutEmptyObject`: the line with an object literal that held only the value taken out, as
/// a call's last argument - `logger.info("signup", { email });` is `logger.info("signup");`.
fn without_empty_object(line_text: &str, open: usize, close: usize) -> Option<String> {
    let before = &line_text[..open];
    let comma = before.rfind(',')?;
    if !js_trim(&before[comma + 1..]).is_empty() {
        return None;
    }
    let after = &line_text[close + 1..];
    if !after
        .trim_start_matches(ou_database_agent::js::is_js_white_space)
        .starts_with(')')
    {
        return None;
    }
    Some(format!("{}{after}", &before[..comma]))
}

/// `untilStatementModifier`: a call written with no parentheses, as far as it goes - to its
/// line's end, or to a statement modifier outside any bracket.
pub fn until_statement_modifier(tokens: Vec<CodeToken>) -> Vec<CodeToken> {
    let mut depth: usize = 0;
    let mut end = tokens.len();
    for (index, token) in tokens.iter().enumerate() {
        if token.kind == CodeTokenKind::Punct {
            match token.text.as_str() {
                "(" | "[" | "{" => depth += 1,
                ")" | "]" | "}" => depth = depth.saturating_sub(1),
                _ => {}
            }
            continue;
        }
        if depth == 0
            && token.kind == CodeTokenKind::Name
            && PARENLESS_CALL_ENDS.contains(&token.text.as_str())
        {
            end = index;
            break;
        }
    }
    let mut tokens = tokens;
    tokens.truncate(end);
    tokens
}

/// What [`find_telemetry_writes`] reads.
#[derive(Debug, Clone, Copy)]
pub struct TelemetryWritesInput<'a> {
    pub path: &'a str,
    pub lines: &'a [PatchLine],
    pub matcher: &'a SensitiveNameMatcher,
}

/// `findTelemetryWrites`: the candidates of one file of code - what its added lines write to
/// telemetry that a data type's hints point at.
pub fn find_telemetry_writes(input: TelemetryWritesInput<'_>) -> Vec<SensitiveDataCandidate> {
    let extension = extension_of(input.path);
    let language = code_language(&extension);
    let mut new_lines = read_new_lines(input.lines);
    new_lines.truncate(MAX_LINES_READ);
    let mut candidates = Vec::new();
    if !new_lines
        .iter()
        .any(|line| line.kind == PatchLineKind::Added)
    {
        return candidates;
    }
    let texts: Vec<JsString> = new_lines
        .iter()
        .map(|line| JsString::from(line.text.as_str()))
        .collect();
    let mut seen: HashSet<String> = HashSet::new();
    let helper = find_redaction_helper(&texts, language);
    let instruments = find_metric_instruments(&texts, language);
    for index in 0..new_lines.len() {
        // A call that starts on a line a hunk shows, added or not.
        let calls = find_sink_calls(SinkCallsInput {
            lines: &texts,
            line: index,
            language,
            is_ruby: extension == "rb",
            is_elixir: extension == "ex" || extension == "exs",
            instruments: Some(&instruments),
        });
        for call in &calls {
            let max_lines = if call.sink == SensitiveDataSink::AiPrompt {
                MAX_PROMPT_CALL_LINES
            } else {
                MAX_CALL_LINES
            };
            let read = tokenize(TokenizeInput {
                lines: &texts,
                language,
                line: call.line,
                column: call.column,
                last_line: if call.is_parenless {
                    call.line
                } else {
                    call.line + max_lines
                },
                until_closed: !call.is_parenless,
            })
            .tokens;
            let tokens = if call.is_parenless {
                until_statement_modifier(read)
            } else {
                read
            };
            let values = read_written_values(WrittenValuesInput {
                tokens: &tokens,
                sink_name: &call.name,
                extension: &extension,
                // A log's first string is its message, and so is an exception's: a tracker's is
                // its key. A session's identity is its user; a user's detail its key.
                is_first_string_message: call.sink == SensitiveDataSink::Log
                    || (call.sink == SensitiveDataSink::Exception && !call.is_error_report)
                    || (call.sink == SensitiveDataSink::Session && call.is_identity == Some(true)),
            });
            for value in values {
                let Some(line_of_value) = new_lines.get(value.line) else {
                    continue;
                };
                if line_of_value.kind != PatchLineKind::Added
                    || is_marked_not_sensitive(&new_lines, value.line)
                {
                    continue;
                }
                let Some(candidate) = to_candidate(
                    input.path,
                    call,
                    &value,
                    line_of_value,
                    input.matcher,
                    helper.as_deref(),
                ) else {
                    continue;
                };
                if seen.insert(format!(
                    "{}\u{0}{}",
                    candidate.line,
                    candidate.subject.to_lowercase()
                )) {
                    candidates.push(candidate);
                }
            }
        }
    }
    candidates
}

fn to_candidate(
    path: &str,
    call: &SinkCall,
    value: &WrittenValue,
    line: &PatchLine,
    matcher: &SensitiveNameMatcher,
    helper: Option<&str>,
) -> Option<SensitiveDataCandidate> {
    let limit = SENSITIVE_DATA_LIMITS.max_subject_length;
    let where_ = utf16_prefix(&call.name, limit).to_string();
    let base = SensitiveDataCandidate {
        sink: Some(call.sink),
        line: line.new_line,
        line_text: line.text.clone(),
        where_: Some(where_.clone()),
        ..SensitiveDataCandidate::new(SensitiveDataLeakKind::Telemetry, "", path)
    };
    if let (Some(whole), Some(chain)) = (value.whole, value.chain.as_deref()) {
        let types = types_of_whole(whole);
        let sensitivity = whole_sensitivity(whole);
        let is_secret = is_any_secret(&types);
        let subject = utf16_prefix(chain, limit).to_string();
        let text = format!(
            "{} {}",
            sentence_of(
                sink_words_of(call, value),
                whole_words(whole),
                &subject,
                &where_
            ),
            whole_why(whole)
        );
        return Some(SensitiveDataCandidate {
            check_id: check_id_of(call.sink, &types).to_string(),
            is_whole_object: true,
            sensitivity,
            is_blocking: is_secret || sensitivity == Sensitivity::Restricted,
            text: with_session_tags_why(call, text),
            fix: fix_of(FixInput {
                sink: call.sink,
                subject: &subject,
                is_secret,
                whole: Some(whole),
                helper,
                is_error_report: call.is_error_report,
                is_session_label: is_session_label(call, value),
                is_session_tag: call.is_tags,
            }),
            location: Some(location_of(call, value)),
            data_types: types,
            subject,
            ..base
        });
    }
    let key = value.key.as_deref().filter(|key| !key.is_empty());
    let key_types = key.map_or_else(Vec::new, |key| matcher.match_name(key));
    let value_name = value
        .chain
        .as_deref()
        .filter(|chain| !chain.is_empty())
        .map(last_part_of);
    let value_types = value_name.map_or_else(Vec::new, |name| matcher.match_name(name));
    if key_types.is_empty() && value_types.is_empty() {
        return None;
    }
    // A key that only names a field: its value is plainly another thing.
    if let Some(value_name) = value_name.filter(|_| value_types.is_empty()) {
        let words = SensitiveNameMatcher::words_of(value_name);
        if words
            .last()
            .is_some_and(|head| OTHER_THING_VALUE_WORDS.contains(&head.as_str()))
        {
            return None;
        }
    }
    let mut types = value_types;
    for named in key_types.iter() {
        if !types.iter().any(|known| known.id == named.id) {
            types.push(named.clone());
        }
    }
    let sensitivity = highest_sensitivity(&types);
    let is_secret = is_any_secret(&types);
    let subject = match key.filter(|_| !key_types.is_empty()) {
        Some(key) => key,
        None => value
            .chain
            .as_deref()
            .filter(|chain| !chain.is_empty())
            .or(key)
            .unwrap_or_default(),
    };
    let subject = utf16_prefix(subject, limit).to_string();
    if subject.is_empty() {
        return None;
    }
    let check_id = check_id_of(call.sink, &types);
    let shorthand_key = key.filter(|key| value.chain.as_deref() == Some(*key));
    let object_key = key.map(last_part_of).or(shorthand_key);
    let replacement = object_key
        .filter(|_| !value.is_in_string)
        .and_then(|object_key| without_entry(&line.text, object_key));
    let first = types.first()?;
    let text = sentence_of(
        sink_words_of(call, value),
        &describe_data_type(first),
        &subject,
        &where_,
    );
    Some(SensitiveDataCandidate {
        check_id: check_id.to_string(),
        sensitivity,
        is_blocking: is_secret || sensitivity == Sensitivity::Restricted,
        text: with_session_tags_why(call, text),
        fix: fix_of(FixInput {
            sink: call.sink,
            subject: &subject,
            is_secret,
            whole: None,
            helper,
            is_error_report: call.is_error_report,
            is_session_label: is_session_label(call, value),
            is_session_tag: call.is_tags,
        }),
        suggestion: replacement.map(|replacement| ProductionReviewLeakSuggestionJson {
            start_line: line.new_line,
            end_line: line.new_line,
            original: vec![line.text.clone()],
            replacement: vec![replacement],
            is_by_ai: false,
        }),
        // Under its key, an attribute; in the message itself, the log's body - or the
        // exception's message.
        location: Some(location_of(call, value)),
        data_types: types,
        subject,
        ..base
    })
}
