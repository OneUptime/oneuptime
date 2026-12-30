//! `redactLogString`: Node's rules for credentials in text, applied one after another, each to
//! what the rule before it left.
//!
//! Node's patterns are JavaScript regular expressions without the `u` flag. Where a pattern is
//! a regular language it is matched here by `regex-automata`, whose leftmost-first matches are
//! the ones a backtracking engine finds, written with JavaScript's classes: `\s` is
//! JavaScript's white space ([`WS`]), `\d` is ASCII, `.` stops at its four line terminators,
//! `\b` is an ASCII word boundary, and the `i` flag folds ASCII letters only (`(?i-u:...)`),
//! as JavaScript folds them without `u`. The rules that look behind, look ahead or refer back
//! are read by hand, step for step as JavaScript's engine reads them.

use std::sync::LazyLock;

use regex_automata::meta::Regex;
use regex_automata::util::captures::Captures;
use regex_automata::Input;

use crate::private_key_blocks::{
    replace_private_key_blocks, replace_private_key_blocks_including_truncated,
};
use crate::{looks_like_secret_code_text, REDACTED};

/// JavaScript's white space and line terminators, the characters `\s` matches, for a class.
const WS: &str = r"\t\n\x0B\x0C\r \x{A0}\x{1680}\x{2000}-\x{200A}\x{2028}\x{2029}\x{202F}\x{205F}\x{3000}\x{FEFF}";

/// `OTHER_TEXT_SECRET_WORDS`.
const OTHER_WORDS: &str = "password|passwd|passphrase|secret|token|credential|credentials|authorization|cookie|session[_-]?id|sessionid|api[_-]?key|private[_-]?key|access[_-]?key|assertion|attestation|signature|raw[_-]?id|client[_-]?data[_-]?json|authenticator[_-]?data|user[_-]?handle|two[_-]?factor[_-]?secret|code[_-]?verifier";

/// `INTERNAL_KEY_WORDS`.
const INTERNAL_WORDS: &str =
    "cluster[_-]?key|agent[_-]?key|runner[_-]?key|probe[_-]?key|ingestion[_-]?key|license[_-]?key";

/// `KEY_PREFIX` and `KEY_SUFFIX`.
const KEY_PART: &str = "[A-Za-z0-9_.-]{0,40}";

/// The longest key a key pattern takes: 40 characters each side of the longest word
/// (`authenticator_data`).
const LONGEST_KEY: usize = 40 + 18 + 40;

/// Whether `c` is white space to JavaScript (`\s`).
pub(crate) fn is_js_space(c: char) -> bool {
    ou_config::js::is_whitespace(c)
}

/// A character `\b` reads as a word character, without the `u` flag.
fn is_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// The character before byte `at`, if any.
pub(crate) fn before(text: &str, at: usize) -> Option<char> {
    text[..at].chars().next_back()
}

/// The character at byte `at`, if any.
fn at_char(text: &str, at: usize) -> Option<char> {
    text[at..].chars().next()
}

/// Whether `\b` holds at byte `at`.
fn word_boundary(text: &str, at: usize) -> bool {
    before(text, at).is_some_and(is_word) != at_char(text, at).is_some_and(is_word)
}

/// Where the next character after byte `at` starts.
fn next_char(text: &str, at: usize) -> usize {
    at + at_char(text, at).map_or(1, char::len_utf8)
}

/// A regular expression the rules are written in. Every pattern here is a constant that
/// compiles; one that did not would match nothing.
pub(crate) struct Pattern(Option<Regex>);

impl Pattern {
    pub(crate) fn new(pattern: &str) -> Self {
        Self(Regex::new(pattern).ok())
    }

    pub(crate) fn is_match(&self, text: &str) -> bool {
        self.0.as_ref().is_some_and(|regex| regex.is_match(text))
    }

    /// The leftmost match starting at byte `from` or after, with its groups, `\b` reading the
    /// text before `from` as JavaScript's `lastIndex` does.
    pub(crate) fn captures_from(&self, text: &str, from: usize) -> Option<Captures> {
        let regex = self.0.as_ref()?;
        let mut captures = regex.create_captures();
        regex.search_captures(&Input::new(text).range(from..), &mut captures);
        captures.is_match().then_some(captures)
    }
}

/// A capture group's text.
pub(crate) fn group<'a>(text: &'a str, captures: &Captures, index: usize) -> &'a str {
    captures
        .get_group(index)
        .and_then(|span| text.get(span.range()))
        .unwrap_or_default()
}

/// The whole match's span.
pub(crate) fn whole(captures: &Captures) -> (usize, usize) {
    captures
        .get_match()
        .map_or((0, 0), |found| (found.start(), found.end()))
}

/// `text.replace(rule, ...)` for a pattern rule: every match from the left, each replaced
/// with what `replace` makes of its groups, or kept when it makes nothing.
pub(crate) fn replace_all(
    text: &str,
    pattern: &Pattern,
    replace: impl Fn(&str, &Captures) -> Option<String>,
) -> String {
    let mut out = String::with_capacity(text.len());
    let mut copied = 0;
    let mut from = 0;
    while from <= text.len() {
        let Some(captures) = pattern.captures_from(text, from) else {
            break;
        };
        let (start, end) = whole(&captures);
        if let Some(replacement) = replace(text, &captures) {
            out.push_str(&text[copied..start]);
            out.push_str(&replacement);
            copied = end;
        }
        // No rule matches nothing; a match that did would be stepped past.
        from = if end > start {
            end
        } else {
            next_char(text, end)
        };
    }
    out.push_str(&text[copied..]);
    out
}

/// A rule's replacement, `$n` naming its groups.
fn template(text: &str, captures: &Captures, parts: &[Part]) -> String {
    let mut out = String::new();
    for part in parts {
        match part {
            Part::Group(index) => out.push_str(group(text, captures, *index)),
            Part::Text(literal) => out.push_str(literal),
        }
    }
    out
}

/// A piece of a replacement.
#[derive(Debug, Clone, Copy)]
enum Part {
    Group(usize),
    Text(&'static str),
}

const REDACTED_PART: Part = Part::Text(REDACTED);

/// A pattern rule: its pattern and its replacement.
struct PatternRule {
    pattern: Pattern,
    parts: &'static [Part],
}

impl PatternRule {
    fn new(pattern: &str, parts: &'static [Part]) -> Self {
        Self {
            pattern: Pattern::new(pattern),
            parts,
        }
    }

    fn apply(&self, text: &str) -> String {
        replace_all(text, &self.pattern, |text, captures| {
            Some(template(text, captures, self.parts))
        })
    }
}

/// `SENSITIVE_TEXT_HINT_REGEX`: a text holding none of these is left as it is.
static HINT: LazyLock<Pattern> = LazyLock::new(|| {
    Pattern::new(&format!(
        r#"(?i-u:{OTHER_WORDS}|{INTERNAL_WORDS}|code=|pin=|otp=|totp=|"code"|"pin"|"otp"|"totp")|(?i-u:bearer)[{WS}]|(?i-u:basic)[{WS}]|(?i-u:eyj|xox|xapp-|gh[opusr]_|github_pat_|akia|asia|agpa|aida|aroa|aipa|anpa|anva|asca|aiza|ouca_)|(?i-u:/bot)[0-9]{{5,}}:|(?i-u:-----begin)|://[^{WS}/]*@"#
    ))
});

/// The pattern rules, by name.
struct Rules {
    cookie_header: PatternRule,
    json_string_member: PatternRule,
    json_number_member: PatternRule,
    internal_key: Pattern,
    escaped_key: Pattern,
    key_value_text: PatternRule,
    code_parameter: PatternRule,
    json_code_member: Pattern,
    slack_token: PatternRule,
    slack_app_token: PatternRule,
    github_token: PatternRule,
    aws_access_key_id: PatternRule,
    google_api_key: PatternRule,
    cloud_ai_agent_key: PatternRule,
    telegram_bot_token_path: PatternRule,
    url_basic_auth: PatternRule,
}

static RULES: LazyLock<Rules> = LazyLock::new(|| {
    let words = format!("{OTHER_WORDS}|{INTERNAL_WORDS}");
    let escaped_char = r"\\[^\n\r\x{2028}\x{2029}]";
    let member_parts: &'static [Part] = &[
        Part::Text("\""),
        Part::Group(1),
        Part::Text("\""),
        Part::Group(2),
        Part::Text("\""),
        REDACTED_PART,
        Part::Text("\""),
    ];
    let key_and_redacted: &'static [Part] = &[Part::Group(1), Part::Group(2), REDACTED_PART];
    Rules {
        cookie_header: PatternRule::new(
            &format!(
                r#"(?-u:\b)((?i-u:set-cookie|cookie))([{WS}]*:[{WS}]*)[^\n\r\x{{2028}}\x{{2029}}"']+"#
            ),
            key_and_redacted,
        ),
        json_string_member: PatternRule::new(
            &format!(
                r#""({KEY_PART}(?i-u:{words}){KEY_PART})"([{WS}]*:[{WS}]*)"(?:[^"\\]|{escaped_char})*""#
            ),
            member_parts,
        ),
        json_number_member: PatternRule::new(
            &format!(
                r#""({KEY_PART}(?i-u:{words}){KEY_PART})"([{WS}]*:[{WS}]*)-?[0-9]+(?:\.[0-9]+)?"#
            ),
            member_parts,
        ),
        internal_key: Pattern::new(&format!(
            r"(?-u:\b)({KEY_PART}(?i-u:{INTERNAL_WORDS}){KEY_PART})([{WS}]*[=:][{WS}]*)"
        )),
        escaped_key: Pattern::new(&format!(r"\A{KEY_PART}(?i-u:{words}){KEY_PART}\z")),
        key_value_text: PatternRule::new(
            &format!(
                r#"(?-u:\b)({KEY_PART}(?i-u:{OTHER_WORDS}){KEY_PART})([{WS}]*[=:][{WS}]*)(?:"[^"]*"|'[^']*'|(?i-u:bearer|basic|token)[{WS}]+[^{WS},;&)\]}}"']+|[^{WS},;&)\]}}"']+)"#
            ),
            key_and_redacted,
        ),
        code_parameter: PatternRule::new(
            &format!(r#"(?-u:\b)((?i-u:code|pin|otp|totp))(=)[^{WS}&#"'<>]+"#),
            key_and_redacted,
        ),
        json_code_member: Pattern::new(&format!(
            r#""((?i-u:code|pin|otp|totp))"([{WS}]*:[{WS}]*)"((?:[^"\\]|{escaped_char})*)""#
        )),
        slack_token: PatternRule::new(
            r"(?-u:\b)(?i-u:xox[abeprs]-)[A-Za-z0-9-]{8,}",
            &[REDACTED_PART],
        ),
        slack_app_token: PatternRule::new(
            r"(?-u:\b)(?i-u:xapp-)[A-Za-z0-9-]{8,}",
            &[REDACTED_PART],
        ),
        github_token: PatternRule::new(
            r"(?-u:\b)(?:ghp|gho|ghu|ghs|ghr)_[A-Za-z0-9]{20,}(?-u:\b)|(?-u:\b)github_pat_[A-Za-z0-9_]{20,}(?-u:\b)",
            &[REDACTED_PART],
        ),
        aws_access_key_id: PatternRule::new(
            r"(?-u:\b)(?:AKIA|ASIA|AGPA|AIDA|AROA|AIPA|ANPA|ANVA|ASCA)[0-9A-Z]{16}(?-u:\b)",
            &[REDACTED_PART],
        ),
        google_api_key: PatternRule::new(
            r"(?-u:\b)AIza[0-9A-Za-z_-]{35}(?-u:\b)",
            &[REDACTED_PART],
        ),
        cloud_ai_agent_key: PatternRule::new(
            r"(?-u:\b)((?i-u:ouca_[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}_))(?i-u:[0-9a-f]{64})(?-u:\b)",
            &[Part::Group(1), REDACTED_PART],
        ),
        telegram_bot_token_path: PatternRule::new(
            r"(/bot)[0-9]{5,}:[A-Za-z0-9_-]{20,}",
            &[Part::Group(1), REDACTED_PART],
        ),
        url_basic_auth: PatternRule::new(
            &format!(r"(?-u:\b)((?i-u:[a-z][a-z0-9+.-]{{0,63}})://)([^{WS}/:@]*):[^{WS}/?#]+@"),
            &[
                Part::Group(1),
                Part::Group(2),
                Part::Text(":"),
                REDACTED_PART,
                Part::Text("@"),
            ],
        ),
    }
});

/// Stands for [`REDACTED`] while the rules read a text that was redacted before.
const REDACTED_BEFORE: &str = "\u{E000}";

/// Node's `redactLogString`: `value` with every credential its rules find replaced. A text that
/// was redacted before stays as it is: Node's rules took `[REDACTED` for a credential and left
/// its last bracket behind.
pub fn redact_log_string(value: &str) -> String {
    if value.is_empty() || !HINT.is_match(value) {
        return value.to_string();
    }
    if value.contains(REDACTED) {
        return by_the_rules(&value.replace(REDACTED, REDACTED_BEFORE))
            .replace(REDACTED_BEFORE, REDACTED);
    }
    by_the_rules(value)
}

fn by_the_rules(value: &str) -> String {
    let rules = &*RULES;
    let mut text = authorization_scheme(value);
    text = rules.json_string_member.apply(&text);
    text = rules.json_number_member.apply(&text);
    text = escaped_json_members(&text, EscapedValue::String);
    text = escaped_json_members(&text, EscapedValue::Number);
    text = internal_key_value(&text);
    text = rules.key_value_text.apply(&text);
    text = rules.cookie_header.apply(&text);
    text = rules.code_parameter.apply(&text);
    text = json_code_member(&text);
    text = jwt(&text);
    text = rules.slack_token.apply(&text);
    text = rules.slack_app_token.apply(&text);
    text = rules.github_token.apply(&text);
    text = rules.aws_access_key_id.apply(&text);
    text = rules.google_api_key.apply(&text);
    text = rules.cloud_ai_agent_key.apply(&text);
    text = rules.telegram_bot_token_path.apply(&text);
    // `private-key-block`.
    text = replace_private_key_blocks(&text, REDACTED).text;
    rules.url_basic_auth.apply(&text)
}

/// Additional key words redacted by [`redact_strict_text`] beyond Node's `LogRedaction.ts`
/// (`account_key`, `signing_key`, `connection_string`, `dsn`).
const STRICT_EXTRA_WORDS: &str = "account[_-]?key|signing[_-]?key|connection[_-]?string|dsn";

/// Fast pre-check for [`STRICT_RULES`]: skips extra scans when none of the extra tokens or keys
/// appear in the text.
static STRICT_HINT: LazyLock<Pattern> = LazyLock::new(|| {
    Pattern::new(&format!(
        r"(?i-u:{STRICT_EXTRA_WORDS}|oumcp_(?:at|rt|ac|cs)_)|sk-"
    ))
});

/// Additional rules applied by [`redact_strict_text`] on top of [`redact_log_string`].
struct StrictRules {
    extra_json_string_member: PatternRule,
    extra_key_value_text: Pattern,
    mcp_oauth_token: PatternRule,
    llm_api_key: PatternRule,
}

static STRICT_RULES: LazyLock<StrictRules> = LazyLock::new(|| {
    let escaped_char = r"\\[^\n\r\x{2028}\x{2029}]";
    let member_parts: &'static [Part] = &[
        Part::Text("\""),
        Part::Group(1),
        Part::Text("\""),
        Part::Group(2),
        Part::Text("\""),
        REDACTED_PART,
        Part::Text("\""),
    ];
    StrictRules {
        extra_json_string_member: PatternRule::new(
            &format!(
                r#""({KEY_PART}(?i-u:{STRICT_EXTRA_WORDS}){KEY_PART})"([{WS}]*:[{WS}]*)"(?:[^"\\]|{escaped_char})*""#
            ),
            member_parts,
        ),
        extra_key_value_text: Pattern::new(&format!(
            r#"(?-u:\b)({KEY_PART}(?i-u:{STRICT_EXTRA_WORDS}){KEY_PART})([{WS}]*[=:][{WS}]*)("[^"]*"|'[^']*'|(?i-u:bearer|basic|token)[{WS}]+(?:\[REDACTED\]|[^{WS},;&)\]}}"'])+|(?:\[REDACTED\]|[^{WS},;&)\]}}"'])+)"#
        )),
        mcp_oauth_token: PatternRule::new(
            r"(?-u:\b)oumcp_(?:at|rt|ac|cs)_[A-Za-z0-9_-]{16,}",
            &[REDACTED_PART],
        ),
        llm_api_key: PatternRule::new(
            r"(?-u:\b)sk-(?:ant-|proj-)?[A-Za-z0-9_-]{20,}",
            &[REDACTED_PART],
        ),
    }
});

/// Superset of [`redact_log_string`] for outbound event payloads (SSE, webhooks, closed-loop
/// notifications): redacts truncated PEM private key blocks without a closing `END` marker,
/// applies all [`redact_log_string`] rules, and also redacts OneUptime MCP OAuth tokens
/// (`oumcp_*`), OpenAI/Anthropic API keys (`sk-*`), and additional credential key words
/// (`account_key`, `signing_key`, `connection_string`, `dsn`).
pub fn redact_strict_text(value: &str) -> String {
    if value.is_empty() {
        return String::new();
    }
    let mut text = replace_private_key_blocks_including_truncated(value, REDACTED).text;
    let strict = &*STRICT_RULES;
    if STRICT_HINT.is_match(&text) {
        text = strict.extra_json_string_member.apply(&text);
        text = replace_all(&text, &strict.extra_key_value_text, |t, captures| {
            if group(t, captures, 3) == REDACTED {
                return None;
            }
            Some(format!(
                "{}{}{REDACTED}",
                group(t, captures, 1),
                group(t, captures, 2)
            ))
        });
    }
    text = redact_log_string(&text);
    if !STRICT_HINT.is_match(&text) {
        return text;
    }
    text = strict.mcp_oauth_token.apply(&text);
    strict.llm_api_key.apply(&text)
}

/// Rewrites every match a hand-read rule finds: `find(text, at)` says whether one starts at
/// byte `at`, and where it ends and what replaces it.
fn rewrite(text: &str, find: impl Fn(&str, usize) -> Option<(usize, String)>) -> String {
    let mut out = String::with_capacity(text.len());
    let mut copied = 0;
    let mut at = 0;
    while at < text.len() {
        match find(text, at) {
            Some((end, replacement)) => {
                out.push_str(&text[copied..at]);
                out.push_str(&replacement);
                copied = end;
                at = end;
            }
            None => at = next_char(text, at),
        }
    }
    out.push_str(&text[copied..]);
    out
}

/// `authorization-scheme`:
/// `\b(Bearer|Basic|Token)\s+(?=[A-Za-z0-9._~+/=-]*[0-9._~+/=-])[A-Za-z0-9._~+/=-]{8,}`, with
/// `$1 [REDACTED]`. The run after the white space is a token when it is eight characters or
/// more and holds a digit or a separator, so the scheme words keep reading as English.
fn authorization_scheme(text: &str) -> String {
    fn token_char(c: char) -> bool {
        c.is_ascii_alphanumeric() || "._~+/=-".contains(c)
    }
    rewrite(text, |text, at| {
        if !word_boundary(text, at) {
            return None;
        }
        let rest = &text[at..];
        let scheme = ["bearer", "basic", "token"].into_iter().find(|word| {
            rest.get(..word.len())
                .is_some_and(|start| start.eq_ignore_ascii_case(word))
        })?;
        let scheme_end = at + scheme.len();
        let spaces = text[scheme_end..]
            .find(|c: char| !is_js_space(c))
            .unwrap_or(text.len() - scheme_end);
        if spaces == 0 {
            return None;
        }
        let token_start = scheme_end + spaces;
        let token_len = text[token_start..]
            .find(|c: char| !token_char(c))
            .unwrap_or(text.len() - token_start);
        let token = &text[token_start..token_start + token_len];
        let marked = token.contains(|c: char| c.is_ascii_digit() || "._~+/=-".contains(c));
        (token_len >= 8 && marked).then(|| {
            (
                token_start + token_len,
                format!("{} {REDACTED}", &text[at..scheme_end]),
            )
        })
    })
}

/// What follows the key of an escaped JSON member.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EscapedValue {
    /// `escaped-json-string-member`: a string, to the quote escaped as the key's were.
    String,
    /// `escaped-json-number-member`: a number.
    Number,
}

/// `escaped-json-string-member` and `escaped-json-number-member`: a member of JSON text
/// stringified again, its quotes escaped by a run of 1 to 15 backslashes (`$1`):
///
/// - `(?<!\\)(\\{1,15})"(KEY)\1"(\s*:\s*)\1"[\s\S]*?(?:(?<!\\)\1"|$)`;
/// - `(?<!\\)(\\{1,15})"(KEY)\1"(\s*:\s*)-?\d+(?:\.\d+)?`;
///
/// both with `$1"$2$1"$3$1"[REDACTED]$1"`. A string runs to the next quote escaped by exactly
/// as many backslashes, or to the end of the text.
fn escaped_json_members(text: &str, kind: EscapedValue) -> String {
    rewrite(text, |text, at| {
        if before(text, at) == Some('\\') {
            return None;
        }
        let bytes = text.as_bytes();
        let run = bytes[at..].iter().take_while(|b| **b == b'\\').count();
        if !(1..=15).contains(&run) || bytes.get(at + run) != Some(&b'"') {
            return None;
        }
        let backslashes = &text[at..at + run];
        let key_start = at + run + 1;
        let key_len = bytes[key_start..]
            .iter()
            .take(LONGEST_KEY + 1)
            .take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
            .count();
        let key = &text[key_start..key_start + key_len];
        let key_end = key_start + key_len;
        let quote_after = |from: usize| -> Option<usize> {
            let rest = text.get(from..)?;
            let after = rest.strip_prefix(backslashes)?.strip_prefix('"')?;
            Some(text.len() - after.len())
        };
        let separator_start = quote_after(key_end)?;
        if !RULES.escaped_key.is_match(key) {
            return None;
        }
        let separator_end = separator_end(text, separator_start, &[':'])?;
        let separator = &text[separator_start..separator_end];
        let end = match kind {
            EscapedValue::String => {
                let value_start = quote_after(separator_end)?;
                let mut end = value_start;
                loop {
                    if before(text, end) != Some('\\') {
                        if let Some(closed) = quote_after(end) {
                            break closed;
                        }
                    }
                    if end >= text.len() {
                        break text.len();
                    }
                    end = next_char(text, end);
                }
            }
            EscapedValue::Number => number_end(text, separator_end)?,
        };
        Some((
            end,
            format!(
                "{backslashes}\"{key}{backslashes}\"{separator}{backslashes}\"{REDACTED}{backslashes}\""
            ),
        ))
    })
}

/// The end of `\s*[chars]\s*` from byte `from`, or `None` when no separator is there.
fn separator_end(text: &str, from: usize, chars: &[char]) -> Option<usize> {
    let leading = text[from..]
        .find(|c: char| !is_js_space(c))
        .unwrap_or(text.len() - from);
    let mark = from + leading;
    let c = at_char(text, mark).filter(|c| chars.contains(c))?;
    let after = mark + c.len_utf8();
    let trailing = text[after..]
        .find(|c: char| !is_js_space(c))
        .unwrap_or(text.len() - after);
    Some(after + trailing)
}

/// The end of `-?\d+(?:\.\d+)?` from byte `from`.
fn number_end(text: &str, from: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let digits = |from: usize| {
        bytes[from..]
            .iter()
            .take_while(|b| b.is_ascii_digit())
            .count()
    };
    let mut at = from + usize::from(bytes.get(from) == Some(&b'-'));
    let whole = digits(at);
    if whole == 0 {
        return None;
    }
    at += whole;
    if bytes.get(at) == Some(&b'.') {
        let fraction = digits(at + 1);
        if fraction > 0 {
            at += 1 + fraction;
        }
    }
    Some(at)
}

/// `internal-key-value`: the keys OneUptime's own components present, read whole:
/// `\b(KEY)(\s*[=:]\s*)(?:"(?:[^"\\]|\\.)*"|'(?:[^'\\\r\n]|\\.)*'(?=[\s,;&)\]}]|$)|[^\s,;&\]}"\\]+)`,
/// with `$1$2[REDACTED]`.
fn internal_key_value(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut copied = 0;
    let mut from = 0;
    while from < text.len() {
        let Some(captures) = RULES.internal_key.captures_from(text, from) else {
            break;
        };
        let (start, value_start) = whole(&captures);
        match internal_value_end(text, value_start) {
            Some(end) => {
                out.push_str(&text[copied..start]);
                out.push_str(group(text, &captures, 1));
                out.push_str(group(text, &captures, 2));
                out.push_str(REDACTED);
                copied = end;
                from = end;
            }
            None => from = next_char(text, start),
        }
    }
    out.push_str(&text[copied..]);
    out
}

/// Where an internal key's value starting at byte `from` ends, by the first of its three
/// forms that reads.
fn internal_value_end(text: &str, from: usize) -> Option<usize> {
    let line_end = |c: char| matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}');
    match at_char(text, from) {
        Some('"') => quoted_end(text, from, '"', line_end, |_| true),
        Some('\'') => quoted_end(text, from, '\'', line_end, |after: Option<char>| {
            after.is_none_or(|c| is_js_space(c) || ",;&)]}".contains(c))
        })
        .or_else(|| unquoted_end(text, from)),
        _ => unquoted_end(text, from),
    }
}

/// The end of a value quoted with `quote` from byte `from`: `quote(?:[^quote\\]|\\.)*quote`,
/// where `.` is no line terminator; a single-quoted body takes no `\r` or `\n` either. `follows`
/// says whether what comes after the closing quote lets it close.
fn quoted_end(
    text: &str,
    from: usize,
    quote: char,
    line_end: impl Fn(char) -> bool,
    follows: impl Fn(Option<char>) -> bool,
) -> Option<usize> {
    let mut chars = text[from + 1..].char_indices();
    while let Some((offset, c)) = chars.next() {
        let at = from + 1 + offset;
        if c == quote {
            let end = at + c.len_utf8();
            return follows(at_char(text, end)).then_some(end);
        }
        if c == '\\' {
            chars.next().filter(|(_, escaped)| !line_end(*escaped))?;
        } else if quote == '\'' && (c == '\r' || c == '\n') {
            return None;
        }
    }
    None
}

/// The end of an unquoted internal key value from byte `from`: `[^\s,;&\]}"\\]+`.
fn unquoted_end(text: &str, from: usize) -> Option<usize> {
    let len = text[from..]
        .find(|c: char| is_js_space(c) || ",;&]}\"\\".contains(c))
        .unwrap_or(text.len() - from);
    (len > 0).then_some(from + len)
}

/// `json-code-member`: `"(code|pin|otp|totp)"(\s*:\s*)"((?:[^"\\]|\\.)*)"`, the value
/// replaced, except a `code` that reads as an identifier (`ECONNREFUSED`,
/// `AuthorizationFailed`).
fn json_code_member(text: &str) -> String {
    replace_all(text, &RULES.json_code_member, |text, captures| {
        let key = group(text, captures, 1);
        let separator = group(text, captures, 2);
        let value = group(text, captures, 3);
        if key.eq_ignore_ascii_case("code") && !looks_like_secret_code_text(value) {
            return None;
        }
        Some(format!("\"{key}\"{separator}\"{REDACTED}\""))
    })
}

/// `jwt`: `(?<![A-Za-z0-9_-])(?=((?:[A-Za-z0-9_-]*?-)??)eyJ)\1eyJ[A-Za-z0-9_-]{5,}\.[A-Za-z0-9_-]{5,}\.[A-Za-z0-9_-]{5,}`,
/// with `$1[REDACTED]`. Looked for once at the start of each run of the characters a JWT is
/// made of: where the run begins with `eyJ`, or else after its first `-` that `eyJ` follows.
fn jwt(text: &str) -> String {
    fn jwt_char(c: char) -> bool {
        c.is_ascii_alphanumeric() || c == '_' || c == '-'
    }
    rewrite(text, |text, at| {
        if before(text, at).is_some_and(jwt_char) || !at_char(text, at).is_some_and(jwt_char) {
            return None;
        }
        let bytes = text.as_bytes();
        let run_len = bytes[at..]
            .iter()
            .take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
            .count();
        let run = &text[at..at + run_len];
        let token_start = if run.starts_with("eyJ") {
            at
        } else {
            at + run.find("-eyJ")? + 1
        };
        let segment = |from: usize| -> Option<usize> {
            let len = bytes[from..]
                .iter()
                .take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
                .count();
            (len >= 5).then_some(from + len)
        };
        let after_dot = |end: usize| (bytes.get(end) == Some(&b'.')).then_some(end + 1);
        let first = segment(token_start + 3)?;
        let second = segment(after_dot(first)?)?;
        let third = segment(after_dot(second)?)?;
        Some((third, format!("{}{REDACTED}", &text[at..token_start])))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_pattern_compiles() {
        let rules = &*RULES;
        let strict = &*STRICT_RULES;
        for pattern in [
            &*HINT,
            &*STRICT_HINT,
            &rules.json_string_member.pattern,
            &rules.json_number_member.pattern,
            &rules.internal_key,
            &rules.escaped_key,
            &rules.key_value_text.pattern,
            &rules.code_parameter.pattern,
            &rules.json_code_member,
            &rules.slack_token.pattern,
            &rules.slack_app_token.pattern,
            &rules.github_token.pattern,
            &rules.aws_access_key_id.pattern,
            &rules.google_api_key.pattern,
            &rules.cloud_ai_agent_key.pattern,
            &rules.telegram_bot_token_path.pattern,
            &rules.url_basic_auth.pattern,
            &strict.extra_json_string_member.pattern,
            &strict.extra_key_value_text,
            &strict.mcp_oauth_token.pattern,
            &strict.llm_api_key.pattern,
        ] {
            assert!(pattern.0.is_some());
        }
    }

    #[test]
    fn a_pattern_that_does_not_compile_matches_nothing() {
        let broken = Pattern::new("(");
        assert!(!broken.is_match("("));
        assert!(broken.captures_from("(", 0).is_none());
    }

    #[test]
    fn javascript_white_space_is_its_own() {
        assert!(is_js_space('\u{feff}'));
        assert!(is_js_space('\u{2028}'));
        assert!(!is_js_space('\u{85}'));
        assert!(!is_js_space('x'));
    }

    #[test]
    fn zero_length_match_advances_past_character_without_looping() {
        let zero_len = Pattern::new("^");
        let out = replace_all("aba", &zero_len, |_, _| Some("X".to_string()));
        assert_eq!(out, "Xaba");
    }

    #[test]
    fn fractional_json_number_members_are_redacted_whole() {
        let out = redact_log_string(r#"{\"secret\": 12.34, \"password\": -0.5, \"token\": 7.}"#);
        assert_eq!(
            out,
            r#"{\"secret\": \"[REDACTED]\", \"password\": \"[REDACTED]\", \"token\": \"[REDACTED]\".}"#
        );
    }

    #[test]
    fn a_text_redacted_before_stays_as_it_is() {
        for text in [
            "a job waits, password=[REDACTED] queue=Worker",
            "https://user:[REDACTED]@db.example.com/x?token=[REDACTED]",
            "Authorization: [REDACTED]",
            r#"{"clientSecret":"[REDACTED]"}"#,
        ] {
            assert_eq!(redact_log_string(text), text);
        }
        assert_eq!(
            redact_log_string("password=[REDACTED] token=abc123"),
            "password=[REDACTED] token=[REDACTED]"
        );
    }

    #[test]
    fn strict_text_redacts_extra_tokens_keys_truncated_pems_and_is_idempotent() {
        assert_eq!(redact_strict_text(""), "");
        assert_eq!(
            redact_strict_text("oumcp_at_abcdefghijklmnopqrstuvwxyz"),
            REDACTED
        );
        assert_eq!(
            redact_strict_text("sk-proj-abcdefghijklmnopqrstuvwxyz1234"),
            REDACTED
        );
        assert_eq!(
            redact_strict_text("sk-ant-abcdefghijklmnopqrstuvwxyz1234"),
            REDACTED
        );
        assert_eq!(
            redact_strict_text(
                r#"{"connectionString":"Server=x;Pwd=123"} account_key=abc123 dsn=https://u:p@h/1"#
            ),
            r#"{"connectionString":"[REDACTED]"} account_key=[REDACTED] dsn=[REDACTED]"#
        );
        // Already-redacted extra keys must stay `[REDACTED]` without double-bracketing,
        // and embedded `[REDACTED]` inside a value (e.g. a partially-redacted URL) must not
        // split the value at `]`.
        assert_eq!(redact_strict_text("dsn=[REDACTED]"), "dsn=[REDACTED]");
        assert_eq!(
            redact_strict_text("dsn=https://u:[REDACTED]@h/1"),
            "dsn=[REDACTED]"
        );
        assert_eq!(redact_strict_text("[dsn=secret]"), "[dsn=[REDACTED]]");
        let once = redact_strict_text("signing_key=mysecret12345");
        assert_eq!(once, "signing_key=[REDACTED]");
        assert_eq!(redact_strict_text(&once), once);
    }

    #[test]
    fn redacts_empty_user_urls_at_in_password_cookies_and_session_ids() {
        assert_eq!(
            redact_log_string("redis://:s3cr3tpass@valkey.internal:6379/0"),
            "redis://:[REDACTED]@valkey.internal:6379/0"
        );
        assert_eq!(
            redact_log_string("postgres://alice:p@ssw0rd!@db.internal:5432/app"),
            "postgres://alice:[REDACTED]@db.internal:5432/app"
        );
        assert_eq!(
            redact_log_string("Cookie: session=abc123; csrf=def456; prefs=dark"),
            "Cookie: [REDACTED]"
        );
        assert_eq!(
            redact_log_string("Set-Cookie: sid=xyz789; HttpOnly; Secure; Path=/"),
            "Set-Cookie: [REDACTED]"
        );
        assert_eq!(
            redact_log_string("session_id=deadbeef12345 sessionid=cafebabe98765"),
            "session_id=[REDACTED] sessionid=[REDACTED]"
        );
    }
}
