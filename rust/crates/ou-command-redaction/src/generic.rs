//! Node's `KubectlOutputRedactor` (packages/Common/Utils/AiRemediation/KubectlOutputRedactor.ts)
//! and `GenericOutputRedactor`, its byte-identical copy in `ResourceOutputRedactor`: what a
//! command printed, with every credential-looking value masked.
//!
//! Deterministic and line-oriented, so truncated output is handled like complete output:
//! 1. `data:` / `stringData:` / `binaryData:` blocks: every value for a Secret or an object of
//!    unknown kind, credential-like keys only for anything else; `kubectl describe configmap`'s
//!    `KEY:` / `----` / value entries.
//! 2. Container env entries (`- name: X` / `value: Y`) whose name looks credential-like.
//! 3. Any `key: value` or `key=value` whose key looks credential-like, wherever it appears; a
//!    masked block scalar drops its whole block.
//! 4. A credential flag whose value is the next argv element, and a tool's short password flag
//!    (`mysql -pX`, `redis-cli -a X`) where the command names that tool ([`crate::tool_flags`]).
//! 5. The `kubectl.kubernetes.io/last-applied-configuration` annotation, wholesale.
//! 6. Inline material regardless of structure: `scheme://user:password@` and a token in place of
//!    the user ([`crate::url_credentials`]), Bearer and Basic tokens, JWTs, PEM private keys,
//!    one-line JSON `"data":{…}` objects and env pairs, base64 runs that are padded or long.
//!
//! A pair is found in an address's query, in a connection string and inside another pair's value
//! too ([`crate::inline_pairs`], #18592), and a list under a credential's name is masked item by
//! item, on one line ([`crate::lists`]) and over several.
//!
//! Over-masking is accepted; under-masking is not.

use crate::inline_pairs::mask_inline_pairs;
use crate::js::{self, group, replace_all, Unreadable};
use crate::lists::{
    goes_on_below, is_credential_list_name, mask_quoted_names, name_of_opened_list,
};
use crate::tool_flags::{flag_of_element, mask_tool_password_flags, PasswordFlag};
use crate::url_credentials::mask_url_credentials;
use fancy_regex::Regex;
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

/// The marker every masked value is replaced with (`KUBECTL_REDACTED_MARKER`).
pub const REDACTED_MARKER: &str = "[redacted]";

/// Every marker this module writes starts with it: `[redacted-jwt]` too.
pub(crate) const REDACTED_PREFIX: &str = "[redacted";

/// What a redactor that could not read its text returns instead of it.
pub const OUTPUT_WITHHELD: &str = "[output withheld: it could not be checked for secrets]";

/// A redactor's answer: the text with its secrets masked, and how many values it masked.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct OutputRedaction {
    pub text: String,
    /// How many values, blocks or tokens were masked.
    pub redaction_count: usize,
}

const DATA_BLOCK_KEYS: [&str; 3] = ["data", "stringData", "binaryData"];

pub(crate) const LAST_APPLIED_CONFIGURATION_ANNOTATION: &str =
    "kubectl.kubernetes.io/last-applied-configuration";

/// A key or env name that names credential material (`CREDENTIAL_NAME_REGEX`). Deliberately
/// broad; a bare `key` is not credential-like, `tls.key`, `KEY_ID` and `api_key` are.
static CREDENTIAL_NAME: LazyLock<Option<Regex>> = LazyLock::new(|| {
    js::regex(
        r"passw(?:or)?d|passwd|pwd|passphrase|passcode|(?:^|[-_./])pass(?:$|[-_.](?!through))|(?:require|db|user|admin|root|smtp|mail|redis|ldap|bind|sasl|ftp)pass(?![a-z])|(?:^|[-_./])(?:pw|creds?)(?:$|[-_.])|secret|token|credential|auth|cert|bearer|cookie|dockerconfig|dockercfg|webhook|(?:api|access|private|priv|encryption|signing|client|ssh|master|license|service|account|session|app|consumer|shared)[-_.]?key|(?:^|[-_./])key[-_.]|[-_./]key$|(?:^|[-_./])(?:dsn|salt|otp)(?:[-_.]|$)|\.(?:crt|cer|pem|p12|pfx|jks)$",
        "i",
    )
});

/// Keys that match the pattern above but only ever refer to a credential, compared lowercase
/// with leading dashes stripped.
const REFERENCE_ONLY_KEYS: [&str; 28] = [
    "secretname",
    "sharedaccesskeyname",
    "secretnamespace",
    "secretproviderclass",
    "secretkeyref",
    "secretref",
    "configmapkeyref",
    "tokenexpirationseconds",
    "expirationseconds",
    "serviceaccounttoken",
    "automountserviceaccounttoken",
    "imagepullsecrets",
    "image pull secrets",
    "mountable secrets",
    "tokens",
    "audience",
    "authorization-mode",
    "anonymous-auth",
    "tls-min-version",
    "tls-cipher-suites",
    "cert-manager.io/cluster-issuer",
    "cert-manager.io/issuer",
    // Lists that clouds and kubeadm print.
    "oauthscopes",
    "authorizationscopes",
    "authorizedipranges",
    "explicitauthflows",
    "certsans",
    "sslcertificates",
];

/// Values that carry no material and read better untouched.
const EXEMPT_VALUES: [&str; 14] = [
    "",
    "\"\"",
    "''",
    "null",
    "~",
    "{}",
    "[]",
    "{",
    "[",
    "<none>",
    "<nil>",
    "<unset>",
    "<invalid>",
    "<empty>",
];

const EXEMPT_VALUE_PREFIX: &str = "<set to the key ";

/// `key: value`, `key:` and `"key": value,` at the start of a line's content.
static KEY_VALUE_LINE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    js::regex(
        r#"^(?:"([^"]*)"|'([^']*)'|([^\s"'#:{}[\],](?:[^:"']*[^:"' \t])?))[ \t]*:(?:[ \t]+|$)"#,
        "",
    )
});

/// Compact JSON `"data":{...}`, the quote possibly escaped.
static INLINE_JSON_DATA_OBJECT: LazyLock<Option<Regex>> = LazyLock::new(|| {
    js::regex(
        r#"("|\\")(?:data|stringData|binaryData)(?:"|\\")\s*:\s*\{"#,
        "",
    )
});

const JSON_STRING_BODY: &str = r#"(?:[^"\\]|\\.)*"#;
const ESCAPED_JSON_STRING_BODY: &str = r#"(?:[^"\\]|\\[^"])*"#;
const JSON_QUOTE: &str = "\"";
const ESCAPED_JSON_QUOTE: &str = r#"\\""#;

struct JsonEnvPairRegexes {
    name_first: Option<Regex>,
    value_first: Option<Regex>,
}

fn build_json_env_pair_regexes(is_escaped: bool) -> JsonEnvPairRegexes {
    let body = if is_escaped {
        ESCAPED_JSON_STRING_BODY
    } else {
        JSON_STRING_BODY
    };
    let q = if is_escaped {
        ESCAPED_JSON_QUOTE
    } else {
        JSON_QUOTE
    };
    JsonEnvPairRegexes {
        name_first: js::regex(
            &format!(r"({q}name{q}\s*:\s*{q}({body}){q}\s*,\s*{q}value{q}\s*:\s*{q})({body})({q})"),
            "",
        ),
        value_first: js::regex(
            &format!(r"({q}value{q}\s*:\s*{q})({body})({q}\s*,\s*{q}name{q}\s*:\s*{q}({body}){q})"),
            "",
        ),
    }
}

static JSON_ENV_PAIRS: LazyLock<[JsonEnvPairRegexes; 2]> = LazyLock::new(|| {
    [
        build_json_env_pair_regexes(false),
        build_json_env_pair_regexes(true),
    ]
});

struct JsonCredentialPairRule {
    quote: &'static str,
    regex: Option<Regex>,
}

fn build_json_credential_pair_rule(is_escaped: bool) -> JsonCredentialPairRule {
    let body = if is_escaped {
        ESCAPED_JSON_STRING_BODY
    } else {
        JSON_STRING_BODY
    };
    let q = if is_escaped {
        ESCAPED_JSON_QUOTE
    } else {
        JSON_QUOTE
    };
    JsonCredentialPairRule {
        quote: if is_escaped { "\\\"" } else { "\"" },
        regex: js::regex(
            &format!(
                r#"({q}([^"\\\n]{{1,256}}){q}\s*:\s*)(?:({q})({body})({q}|$)|(-?[0-9][0-9.eE+-]*))"#
            ),
            "",
        ),
    }
}

static JSON_CREDENTIAL_PAIRS: LazyLock<[JsonCredentialPairRule; 2]> = LazyLock::new(|| {
    [
        build_json_credential_pair_rule(false),
        build_json_credential_pair_rule(true),
    ]
});

/// A command-line flag standing alone as one argv element.
static FLAG_TOKEN: LazyLock<Option<Regex>> =
    LazyLock::new(|| js::regex(r"^-{1,2}[A-Za-z][A-Za-z0-9_.-]*$", ""));

/// The value of a flag inside a line: in quotes, in escaped ones (a command line inside a JSON
/// string), or a bare word, which may be a list (`a,b`).
pub(crate) const INLINE_FLAG_VALUE_SOURCE: &str = r#"(\\"(?:[^"\\]|\\[^"])*\\"|"(?:[^"\\]|\\.)*"|'[^']*'|[^\s"'[\-,;&|`\])}][^\s"',;&|`\])}]*(?:,[^\s"'\-,;&|`\])}][^\s"',;&|`\])}]*)*)"#;
pub(crate) const INLINE_FLAG_BOUNDARY_SOURCE: &str = r#"(^|[\s"'[(,;&|`=])"#;

/// `--requirepass value` / `-password value` in one line.
static INLINE_SPLIT_FLAG: LazyLock<Option<Regex>> = LazyLock::new(|| {
    js::regex(
        &format!(
            r"{INLINE_FLAG_BOUNDARY_SOURCE}(--?[A-Za-z][A-Za-z0-9_.-]*)([ \t]+){INLINE_FLAG_VALUE_SOURCE}"
        ),
        "",
    )
});

fn build_quoted_flag_pair_regex(quote: &str, body: &str) -> Option<Regex> {
    js::regex(
        &format!(r"({quote}(--?[A-Za-z][A-Za-z0-9_.-]*){quote}\s*,\s*{quote})({body})({quote})"),
        "",
    )
}

static QUOTED_FLAG_PAIRS: LazyLock<[Option<Regex>; 3]> = LazyLock::new(|| {
    [
        build_quoted_flag_pair_regex(JSON_QUOTE, JSON_STRING_BODY),
        build_quoted_flag_pair_regex(ESCAPED_JSON_QUOTE, ESCAPED_JSON_STRING_BODY),
        build_quoted_flag_pair_regex("'", "[^']*"),
    ]
});

const DESCRIBE_DATA_ENTRY_RULE: &str = "----";
const DESCRIBE_BINARY_DATA_HEADING: &str = "BinaryData";
const DESCRIBE_SECTION_RULE: &str = "====";

/// PEM private key blocks; one whose END line was truncated away is masked to the end.
static PRIVATE_KEY_BLOCK: LazyLock<Option<Regex>> = LazyLock::new(|| {
    js::regex(
        r"-----BEGIN (?:[A-Z0-9]+ )*PRIVATE KEY-----[\s\S]*?(?:-----END (?:[A-Z0-9]+ )*PRIVATE KEY-----|$)",
        "",
    )
});

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum KeyKind {
    Name,
    FreeText,
    Quoted,
}

#[derive(Debug, Clone)]
struct ParsedLine<'a> {
    raw: &'a str,
    is_blank: bool,
    indent: usize,
    is_list_item: bool,
    content_indent: usize,
    key: Option<String>,
    key_kind: Option<KeyKind>,
    value: Option<&'a str>,
    value_start: Option<usize>,
}

struct RedactedLines {
    lines: Vec<String>,
    next: usize,
    count: usize,
}

struct LineMasks {
    env_value_lines: HashSet<usize>,
    argv_value_lines: HashMap<usize, String>,
    /// An item's text, and the line after the item.
    list_items: HashMap<usize, (String, usize)>,
}

struct ArgvList {
    indent: usize,
    is_list_item: bool,
    /// The password flag of the tool that an element of the list names.
    tool_flag: Option<&'static PasswordFlag>,
    /// The flag whose value the next element is.
    expects: Option<ExpectedBy>,
}

#[derive(Clone, Copy)]
enum ExpectedBy {
    /// A flag whose name is a credential's: `--db-password`.
    CredentialName,
    ToolFlag(&'static PasswordFlag),
}

/// A piece of text and how many values were masked in it.
type Masked = Result<(String, usize), Unreadable>;

fn parse_line(raw: &str) -> Result<ParsedLine<'_>, Unreadable> {
    let indent = raw.len() - raw.trim_start_matches([' ', '\t']).len();
    let mut content = raw.get(indent..).unwrap_or_default();
    let blank = ParsedLine {
        raw,
        is_blank: true,
        indent,
        is_list_item: false,
        content_indent: 0,
        key: None,
        key_kind: None,
        value: None,
        value_start: None,
    };
    if js::trim(content).is_empty() {
        return Ok(blank);
    }
    let mut is_list_item = false;
    let mut content_indent = indent;
    // `^-(?:[ \t]+|$)`
    if let Some(rest) = content.strip_prefix('-') {
        let after = rest.trim_start_matches([' ', '\t']);
        if after.len() < rest.len() || rest.is_empty() {
            is_list_item = true;
            let prefix = content.len() - after.len();
            content_indent = indent + prefix;
            content = after;
        }
    }
    let Some(key_value) = KEY_VALUE_LINE.as_ref() else {
        return Err(Unreadable);
    };
    let captures = key_value.captures(content).map_err(|_| Unreadable)?;
    let Some(captures) = captures else {
        return Ok(ParsedLine {
            is_blank: false,
            is_list_item,
            content_indent,
            ..blank
        });
    };
    let whole = captures.get(0).map_or(0, |m| m.end());
    let key_text = captures
        .get(1)
        .or_else(|| captures.get(2))
        .or_else(|| captures.get(3))
        .map_or("", |m| m.as_str());
    let key = js::trim(key_text).to_string();
    let value_start = content_indent + whole;
    let key_kind = match captures.get(3) {
        None => KeyKind::Quoted,
        Some(unquoted) => {
            if unquoted
                .as_str()
                .chars()
                .any(|c| js::is_space(c) || c == '=')
            {
                KeyKind::FreeText
            } else {
                KeyKind::Name
            }
        }
    };
    Ok(ParsedLine {
        raw,
        is_blank: false,
        indent,
        is_list_item,
        content_indent,
        key: Some(key),
        key_kind: Some(key_kind),
        value: Some(js::trim(raw.get(value_start..).unwrap_or_default())),
        value_start: Some(value_start),
    })
}

/// Strip a JSON trailing comma and surrounding quotes from a scalar.
pub(crate) fn unquote(value: &str) -> &str {
    let mut body = js::trim(value);
    if let Some(stripped) = body.strip_suffix(',') {
        body = js::trim_end(stripped);
    }
    if js::char_len(body) >= 2
        && ((body.starts_with('"') && body.ends_with('"'))
            || (body.starts_with('\'') && body.ends_with('\'')))
    {
        body = body.get(1..body.len() - 1).unwrap_or_default();
    }
    body
}

fn is_document_separator(line: &ParsedLine<'_>) -> bool {
    js::trim(line.raw) == "---"
}

/// YAML block scalar indicators: `|`, `|-`, `|+`, `>`, `>-`, `>2` ... (`^[|>][+-]?[0-9]*$`).
fn is_block_scalar(value: &str) -> bool {
    let Some(rest) = value.strip_prefix(['|', '>']) else {
        return false;
    };
    let rest = rest.strip_prefix(['+', '-']).unwrap_or(rest);
    rest.bytes().all(|b| b.is_ascii_digit())
}

fn is_container_start(value: Option<&str>) -> bool {
    matches!(value, Some("") | Some("{"))
}

/// A value with no material in it, including a marker an earlier pass wrote.
pub(crate) fn is_exempt_value(value: &str) -> bool {
    let mut body = js::trim(value);
    if let Some(stripped) = body.strip_suffix(',') {
        body = js::trim_end(stripped);
    }
    EXEMPT_VALUES.contains(&body)
        || body.starts_with(EXEMPT_VALUE_PREFIX)
        || unquote(body).starts_with(REDACTED_PREFIX)
}

pub(crate) fn looks_like_credential_name(name: &str) -> bool {
    js::test(&CREDENTIAL_NAME, js::trim(name))
}

/// A key that names credential material, minus the reference-only keys.
pub(crate) fn is_credential_key(key: &str) -> bool {
    let normalized = js::trim(key).trim_start_matches('-').to_lowercase();
    if REFERENCE_ONLY_KEYS.contains(&normalized.as_str()) {
        return false;
    }
    looks_like_credential_name(&normalized)
}

/// An argv element that can be a flag's value.
fn is_argv_value(element: &str) -> bool {
    !element.starts_with('-') && !is_exempt_value(element)
}

/// A scalar replaced by `inner`, keeping its quotes and a JSON trailing comma.
fn replace_scalar(value: &str, inner: &str) -> String {
    let trimmed_end = js::trim_end(value);
    let trailing_comma = if trimmed_end.ends_with(',') { "," } else { "" };
    let body = if trailing_comma.is_empty() {
        js::trim(value)
    } else {
        js::trim_end(trimmed_end.get(..trimmed_end.len() - 1).unwrap_or_default())
    };
    if body.starts_with('"') {
        return format!("\"{inner}\"{trailing_comma}");
    }
    if body.starts_with('\'') {
        return format!("'{inner}'{trailing_comma}");
    }
    format!("{inner}{trailing_comma}")
}

const ESCAPED_QUOTE: &str = r#"\""#;

/// What a value found inside a line says, without its quotes, escaped ones too.
pub(crate) fn inline_value_text(value: &str) -> &str {
    value
        .strip_prefix(ESCAPED_QUOTE)
        .and_then(|inner| inner.strip_suffix(ESCAPED_QUOTE))
        .unwrap_or_else(|| unquote(value))
}

/// A value found inside a line replaced by `inner`, its quotes kept, and so is a backslash that
/// belongs to an escaped closing quote behind a bare one.
pub(crate) fn replace_inline_value(value: &str, inner: &str) -> String {
    if value.starts_with(ESCAPED_QUOTE) {
        return format!("{ESCAPED_QUOTE}{inner}{ESCAPED_QUOTE}");
    }
    if value.starts_with(['"', '\'']) {
        return replace_scalar(value, inner);
    }
    format!("{inner}{}", if value.ends_with('\\') { "\\" } else { "" })
}

/// The part of a `key: value` line before its value.
fn redact_key_prefix(line: &ParsedLine<'_>) -> Masked {
    let prefix = line
        .raw
        .get(..line.value_start.unwrap_or(0))
        .unwrap_or_default();
    match line.key_kind {
        Some(KeyKind::Quoted) => Ok(mask_url_credentials(prefix)),
        Some(KeyKind::FreeText) => {
            let (inline, count) =
                apply_inline_rules(prefix.get(line.content_indent..).unwrap_or_default())?;
            Ok((
                format!(
                    "{}{inline}",
                    prefix.get(..line.content_indent).unwrap_or_default()
                ),
                count,
            ))
        }
        _ => Ok((prefix.to_string(), 0)),
    }
}

fn mask_value_in_place(line: &ParsedLine<'_>) -> Masked {
    let (Some(_), Some(value)) = (line.value_start, line.value) else {
        return Ok((format!("{}{REDACTED_MARKER}", " ".repeat(line.indent)), 1));
    };
    let (prefix, count) = redact_key_prefix(line)?;
    let masked = replace_scalar(value, REDACTED_MARKER);
    Ok((format!("{prefix}{masked}"), count + 1))
}

fn skip_deeper_lines(parsed: &[ParsedLine<'_>], from: usize, indent: usize) -> usize {
    let mut index = from;
    while let Some(line) = parsed.get(index) {
        if !line.is_blank && line.indent <= indent {
            break;
        }
        index += 1;
    }
    index
}

fn has_upper_and_lower(text: &str) -> bool {
    text.bytes().any(|b| b.is_ascii_uppercase()) && text.bytes().any(|b| b.is_ascii_lowercase())
}

fn has_digit(text: &str) -> bool {
    text.bytes().any(|b| b.is_ascii_digit())
}

fn is_lowercase_word(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|b| b.is_ascii_lowercase())
}

/// The character at byte `index` and the byte index after it.
pub(crate) fn char_at(text: &str, index: usize) -> Option<char> {
    text.get(index..).and_then(|rest| rest.chars().next())
}

/// The character before byte `index`.
pub(crate) fn char_before(text: &str, index: usize) -> Option<char> {
    text.get(..index).and_then(|head| head.chars().next_back())
}

/// The end of the run of characters `accept` takes from byte `start`.
pub(crate) fn run_end(text: &str, start: usize, accept: impl Fn(char) -> bool) -> usize {
    let rest = text.get(start..).unwrap_or_default();
    start
        + rest
            .char_indices()
            .find(|(_, c)| !accept(*c))
            .map_or(rest.len(), |(at, _)| at)
}

/// A space or a tab.
pub(crate) fn is_blank(c: char) -> bool {
    c == ' ' || c == '\t'
}

fn is_bearer_token_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '~' | '+' | '/' | '-')
}

fn is_base64_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '+' || c == '/'
}

/// Whether the run of base64 characters from byte `start` to `end` of `text` is a path of
/// readable segments rather than base64, as the middle of an Azure resource id is
/// (`0b1c2d3e-4f5a-4b6c-8d7e-9f0a1b2c3d4e/resourceGroups/shop/providers/Microsoft.Web`): it has
/// a slash, and each segment between its slashes is a word ([`is_path_word`]), except that the
/// first may be the last group of a GUID begun before the run, and the last the first group of
/// one that goes on after it. Random base64 almost never splits so; a secret that holds a `+`
/// never does.
fn is_readable_path(text: &str, start: usize, end: usize) -> bool {
    let run = text.get(start..end).unwrap_or_default();
    if !run.contains('/') {
        return false;
    }
    let last = run.split('/').count() - 1;
    run.split('/').enumerate().all(|(at, segment)| {
        is_path_word(segment)
            || (at == 0
                && is_hex_group(segment, 12)
                && ends_with_guid_head(text.get(..start).unwrap_or_default()))
            || (at == last
                && is_hex_group(segment, 8)
                && starts_with_guid_tail(text.get(end..).unwrap_or_default()))
    })
}

/// A path segment that reads as a word or a number: empty, digits, or letters - lowercase
/// (`providers`), a capital and lowercase (`Microsoft`), or an acronym of at most five capitals
/// (`AKS`) - then any capitalized words of three letters or more (`resourceGroups`,
/// `AKSCluster`), then any digits (`rg01`).
pub(crate) fn is_path_word(segment: &str) -> bool {
    let letters = segment
        .trim_end_matches(|c: char| c.is_ascii_digit())
        .as_bytes();
    if letters.is_empty() {
        return true;
    }
    if !letters.iter().all(u8::is_ascii_alphabetic) {
        return false;
    }
    let capitals = letters
        .iter()
        .take_while(|b| b.is_ascii_uppercase())
        .count();
    let mut at = if capitals == letters.len() {
        return capitals <= 5;
    } else if capitals > 6 {
        return false;
    } else if capitals > 1 {
        // An acronym, the last capital beginning the next word.
        capitals - 1
    } else {
        capitals + count_lowercase(&letters[capitals..])
    };
    while let Some(rest) = letters.get(at + 1..) {
        let lowercase = count_lowercase(rest);
        if lowercase < 2 {
            return false;
        }
        at += 1 + lowercase;
    }
    true
}

fn count_lowercase(bytes: &[u8]) -> usize {
    bytes.iter().take_while(|b| b.is_ascii_lowercase()).count()
}

/// Whether `segment` is `digits` hex digits: a group of a GUID.
fn is_hex_group(segment: &str, digits: usize) -> bool {
    segment.len() == digits && segment.bytes().all(|b| b.is_ascii_hexdigit())
}

/// The groups of a GUID: `0b1c2d3e-4f5a-4b6c-8d7e-9f0a1b2c3d4e`.
const GUID_GROUPS: [usize; 5] = [8, 4, 4, 4, 12];

/// Whether `before` ends with a GUID's first four groups and their dashes, after no letter or
/// digit (`/subscriptions/0b1c2d3e-4f5a-4b6c-8d7e-`).
fn ends_with_guid_head(before: &str) -> bool {
    let groups = &GUID_GROUPS[..4];
    let length: usize = groups.iter().map(|digits| digits + 1).sum();
    let Some(from) = before.len().checked_sub(length) else {
        return false;
    };
    let Some(head) = before.get(from..) else {
        return false;
    };
    is_dashed_hex_groups(head, groups, true)
        && !char_before(before, from).is_some_and(|c| c.is_ascii_alphanumeric())
}

/// Whether `after` begins with a GUID's last four groups, each after a dash, and no letter or
/// digit after them (`-4f5a-4b6c-8d7e-9f0a1b2c3d4e/...`).
fn starts_with_guid_tail(after: &str) -> bool {
    let groups = &GUID_GROUPS[1..];
    let length: usize = groups.iter().map(|digits| digits + 1).sum();
    let Some(tail) = after.get(..length) else {
        return false;
    };
    is_dashed_hex_groups(tail, groups, false)
        && !char_at(after, length).is_some_and(|c| c.is_ascii_alphanumeric())
}

/// Whether `text` is hex groups of `groups` digits, each followed (`dash_after`) or preceded by
/// a dash.
fn is_dashed_hex_groups(text: &str, groups: &[usize], dash_after: bool) -> bool {
    let mut rest = text;
    for digits in groups {
        let (group, next) = if dash_after {
            let Some(group) = rest.get(..*digits) else {
                return false;
            };
            let Some(next) = rest.get(*digits..).and_then(|next| next.strip_prefix('-')) else {
                return false;
            };
            (group, next)
        } else {
            let Some(after_dash) = rest.strip_prefix('-') else {
                return false;
            };
            let (Some(group), Some(next)) = (after_dash.get(..*digits), after_dash.get(*digits..))
            else {
                return false;
            };
            (group, next)
        };
        if !is_hex_group(group, *digits) {
            return false;
        }
        rest = next;
    }
    rest.is_empty()
}

/// `\b(Bearer)[ \t]+([A-Za-z0-9._~+/-]{8,}=*)` and `\b(Basic)[ \t]+([A-Za-z0-9+/]{8,}={0,2})
/// (?![A-Za-z0-9+/=])`: the token after the scheme, unless it is prose (lowercase letters only).
fn mask_authorization_tokens(text: &str, scheme: &str) -> (String, usize) {
    let mut out = String::with_capacity(text.len());
    let mut count = 0;
    let mut last = 0;
    let mut search = 0;
    while let Some(found) = text.get(search..).and_then(|rest| rest.find(scheme)) {
        let start = search + found;
        search = start + 1;
        if char_before(text, start).is_some_and(js::is_word) {
            continue;
        }
        let after_scheme = start + scheme.len();
        let token_start = run_end(text, after_scheme, |c| c == ' ' || c == '\t');
        if token_start == after_scheme {
            continue;
        }
        let end = if scheme == "Bearer" {
            let run = run_end(text, token_start, is_bearer_token_char);
            if js::char_len(text.get(token_start..run).unwrap_or_default()) < 8 {
                continue;
            }
            run_end(text, run, |c| c == '=')
        } else {
            let run = run_end(text, token_start, is_base64_char);
            if js::char_len(text.get(token_start..run).unwrap_or_default()) < 8 {
                continue;
            }
            let padding = run_end(text, run, |c| c == '=');
            // `={0,2}(?![A-Za-z0-9+/=])`: at most two `=`, and no token character after them
            // (giving one back leaves a `=` or a token character next, so nothing matches).
            if padding - run > 2 || char_at(text, padding).is_some_and(is_base64_char) {
                continue;
            }
            padding
        };
        let token = text.get(token_start..end).unwrap_or_default();
        if is_lowercase_word(token) {
            search = end.max(search);
            continue;
        }
        out.push_str(text.get(last..start).unwrap_or_default());
        out.push_str(&format!("{scheme} {REDACTED_MARKER}"));
        count += 1;
        last = end;
        search = end;
    }
    out.push_str(text.get(last..).unwrap_or_default());
    (out, count)
}

fn is_jwt_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '-'
}

/// The end of `[A-Za-z0-9_-]{min,}` from `start`, when the run is long enough.
fn jwt_segment_end(text: &str, start: usize, min: usize) -> Option<usize> {
    let end = run_end(text, start, is_jwt_char);
    (end - start >= min).then_some(end)
}

/// `(?<![A-Za-z0-9_-])(?=([A-Za-z0-9_-]*?)eyJ)\1eyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}\.
/// [A-Za-z0-9_-]{5,}` (`JWT_REGEX`): a JWT, looked for once per run of the characters it is made
/// of, from the run's first `eyJ`; the run before it is kept.
fn mask_jwts(text: &str) -> (String, usize) {
    let mut out = String::with_capacity(text.len());
    let mut count = 0;
    let mut last = 0;
    let mut index = 0;
    while index < text.len() {
        let Some(c) = char_at(text, index) else {
            break;
        };
        let starts_run = char_before(text, index).is_none_or(|before| !is_jwt_char(before));
        if !starts_run || !is_jwt_char(c) {
            index += c.len_utf8();
            continue;
        }
        let run = run_end(text, index, is_jwt_char);
        let token = text
            .get(index..run)
            .and_then(|segment| segment.find("eyJ"))
            .map(|offset| index + offset);
        let matched = token.and_then(|token| {
            let first = jwt_segment_end(text, token + 3, 10)?;
            if char_at(text, first) != Some('.') {
                return None;
            }
            let second = jwt_segment_end(text, first + 1, 10)?;
            if char_at(text, second) != Some('.') {
                return None;
            }
            let third = jwt_segment_end(text, second + 1, 5)?;
            Some((token, third))
        });
        match matched {
            Some((token, end)) => {
                out.push_str(text.get(last..token).unwrap_or_default());
                out.push_str("[redacted-jwt]");
                count += 1;
                last = end;
                index = end;
            }
            None => index = run,
        }
    }
    out.push_str(text.get(last..).unwrap_or_default());
    (out, count)
}

/// One-line JSON env pairs, `"name":"X","value":"Y"` in either order.
fn mask_json_env_pairs(text: &str, regexes: &JsonEnvPairRegexes) -> Masked {
    let mut count = 0;
    let result = replace_all(&regexes.name_first, text, |c| {
        let name = group(c, 2);
        let value = group(c, 3);
        if !looks_like_credential_name(name) || is_exempt_value(value) {
            return None;
        }
        count += 1;
        Some(format!("{}{REDACTED_MARKER}{}", group(c, 1), group(c, 4)))
    })?;
    let result = replace_all(&regexes.value_first, &result, |c| {
        let value = group(c, 2);
        let name = group(c, 4);
        if !looks_like_credential_name(name) || is_exempt_value(value) {
            return None;
        }
        count += 1;
        Some(format!("{}{REDACTED_MARKER}{}", group(c, 1), group(c, 3)))
    })?;
    Ok((result, count))
}

/// One-line JSON `"key":"value"` pairs whose key looks credential-like.
fn mask_json_credential_pairs(text: &str, rule: &JsonCredentialPairRule) -> Masked {
    let mut count = 0;
    let result = replace_all(&rule.regex, text, |c| {
        let key = group(c, 2);
        if key != LAST_APPLIED_CONFIGURATION_ANNOTATION && !is_credential_key(key) {
            return None;
        }
        if let Some(opening) = c.get(3) {
            if is_exempt_value(group(c, 4)) {
                return None;
            }
            count += 1;
            return Some(format!(
                "{}{}{REDACTED_MARKER}{}",
                group(c, 1),
                opening.as_str(),
                group(c, 5)
            ));
        }
        c.get(6)?;
        count += 1;
        Some(format!(
            "{}{q}{REDACTED_MARKER}{q}",
            group(c, 1),
            q = rule.quote
        ))
    })?;
    Ok((result, count))
}

/// `"--db-password","value"` in a one-line array.
fn mask_quoted_flag_pairs(text: &str, regex: &Option<Regex>) -> Masked {
    let mut count = 0;
    let result = replace_all(regex, text, |c| {
        if !is_credential_key(group(c, 2)) || !is_argv_value(group(c, 3)) {
            return None;
        }
        count += 1;
        Some(format!("{}{REDACTED_MARKER}{}", group(c, 1), group(c, 4)))
    })?;
    Ok((result, count))
}

/// `--requirepass value` inside one line.
fn mask_inline_split_flags(text: &str) -> Masked {
    let mut count = 0;
    let result = replace_all(&INLINE_SPLIT_FLAG, text, |c| {
        let flag = group(c, 2);
        let value = group(c, 4);
        if !is_credential_key(flag) || !is_argv_value(inline_value_text(value)) {
            return None;
        }
        count += 1;
        Some(format!(
            "{}{flag}{}{}",
            group(c, 1),
            group(c, 3),
            replace_inline_value(value, REDACTED_MARKER)
        ))
    })?;
    Ok((result, count))
}

/// The body of every one-line `"data":{…}` object; braces matched by depth.
fn mask_inline_json_data_objects(text: &str) -> Masked {
    let Some(regex) = INLINE_JSON_DATA_OBJECT.as_ref() else {
        return Err(Unreadable);
    };
    let mut result = text.to_string();
    let mut count = 0;
    let mut search_from = 0;
    while search_from < result.len() {
        let Some(captures) = regex
            .captures_from_pos(&result, search_from)
            .map_err(|_| Unreadable)?
        else {
            break;
        };
        let (Some(whole), Some(quote)) = (captures.get(0), captures.get(1)) else {
            break;
        };
        let quote = quote.as_str().to_string();
        let body_start = whole.end();
        let mut depth = 1usize;
        let mut position = body_start;
        let bytes = result.as_bytes();
        while position < bytes.len() && depth > 0 {
            match bytes.get(position) {
                Some(b'{') => depth += 1,
                Some(b'}') => depth -= 1,
                _ => {}
            }
            position += 1;
        }
        let body_end = if depth == 0 {
            position - 1
        } else {
            result.len()
        };
        if js::trim(result.get(body_start..body_end).unwrap_or_default()).is_empty() {
            search_from = position;
            continue;
        }
        let replacement =
            format!("{quote}{REDACTED_MARKER}{quote}:{quote}{REDACTED_MARKER}{quote}");
        result = format!(
            "{}{replacement}{}",
            result.get(..body_start).unwrap_or_default(),
            result.get(body_end..).unwrap_or_default()
        );
        count += 1;
        search_from = body_start + replacement.len();
    }
    Ok((result, count))
}

/// `(?<![A-Za-z0-9+/])([A-Za-z0-9+/]{min,})` followed by padding (`={1,2}` when `padded`, none
/// otherwise) and `(?![A-Za-z0-9+/=])`: base64 runs, masked unless they read as words, or as a
/// path of words ([`is_readable_path`]), which Node masked too (#15701), or are the name of a
/// pair whose value is masked (`Password=[redacted]`).
fn mask_base64(text: &str, padded: bool) -> (String, usize) {
    let mut out = String::with_capacity(text.len());
    let mut count = 0;
    let mut last = 0;
    let mut index = 0;
    while index < text.len() {
        let Some(c) = char_at(text, index) else {
            break;
        };
        let starts_run = is_base64_char(c)
            && char_before(text, index).is_none_or(|before| !is_base64_char(before));
        if !starts_run {
            index += c.len_utf8();
            continue;
        }
        let run_stop = run_end(text, index, is_base64_char);
        let run = text.get(index..run_stop).unwrap_or_default();
        let padding_end = run_end(text, run_stop, |c| c == '=');
        let padding = padding_end - run_stop;
        let (matches, end) = if padded {
            (
                run.len() >= 4
                    && (1..=2).contains(&padding)
                    && !char_at(text, padding_end).is_some_and(is_base64_char),
                padding_end,
            )
        } else {
            (run.len() >= 32 && padding == 0, run_stop)
        };
        let readable = if padded {
            let rest = text.get(padding_end..).unwrap_or_default();
            let is_name = padding == 1 && rest.starts_with(REDACTED_PREFIX);
            is_name || (!has_upper_and_lower(run) && !has_digit(run))
        } else {
            !has_upper_and_lower(run) || !has_digit(run) || is_readable_path(text, index, run_stop)
        };
        if matches && !readable {
            out.push_str(text.get(last..index).unwrap_or_default());
            out.push_str("[redacted-base64]");
            count += 1;
            last = end;
            index = end;
        } else {
            index = if matches { end } else { run_stop };
        }
    }
    out.push_str(text.get(last..).unwrap_or_default());
    (out, count)
}

/// The rules that apply to any line regardless of its YAML/JSON structure (`applyInlineRules`).
pub(crate) fn apply_inline_rules(text: &str) -> Masked {
    let mut count = 0;
    let (mut result, masked) = mask_url_credentials(text);
    count += masked;
    for scheme in ["Bearer", "Basic"] {
        let (next, masked) = mask_authorization_tokens(&result, scheme);
        result = next;
        count += masked;
    }
    let (next, masked) = mask_jwts(&result);
    result = next;
    count += masked;
    let (next, masked) = mask_inline_json_data_objects(&result)?;
    result = next;
    count += masked;
    for pair in JSON_ENV_PAIRS.iter() {
        let (next, masked) = mask_json_env_pairs(&result, pair)?;
        result = next;
        count += masked;
    }
    for rule in JSON_CREDENTIAL_PAIRS.iter() {
        let (next, masked) = mask_json_credential_pairs(&result, rule)?;
        result = next;
        count += masked;
    }
    let (next, masked) = mask_quoted_names(&result);
    result = next;
    count += masked;
    for regex in QUOTED_FLAG_PAIRS.iter() {
        let (next, masked) = mask_quoted_flag_pairs(&result, regex)?;
        result = next;
        count += masked;
    }
    let (next, masked) = mask_inline_pairs(&result);
    result = next;
    count += masked;
    let (next, masked) = mask_inline_split_flags(&result)?;
    result = next;
    count += masked;
    let (next, masked) = mask_tool_password_flags(&result)?;
    result = next;
    count += masked;
    let (next, masked) = mask_base64(&result, true);
    result = next;
    count += masked;
    let (next, masked) = mask_base64(&result, false);
    result = next;
    count += masked;
    Ok((result, count))
}

/// The inline rules over one line; a `key: value` line has its value examined, and its key only
/// when the key may be free text.
fn apply_inline_rules_to_line(line: &ParsedLine<'_>) -> Masked {
    let (Some(value_start), Some(_)) = (line.value_start, line.value) else {
        return apply_inline_rules(line.raw);
    };
    let (prefix, prefix_count) = redact_key_prefix(line)?;
    let (inline, inline_count) =
        apply_inline_rules(line.raw.get(value_start..).unwrap_or_default())?;
    Ok((format!("{prefix}{inline}"), prefix_count + inline_count))
}

/// Node's `KubectlOutputRedactor.redact`: never fails; text it could not read is withheld.
pub fn redact_kubectl_output(output: &str) -> OutputRedaction {
    if output.is_empty() {
        return OutputRedaction::default();
    }
    match redact(output) {
        Ok((text, redaction_count)) => OutputRedaction {
            text,
            redaction_count,
        },
        Err(Unreadable) => OutputRedaction {
            text: OUTPUT_WITHHELD.to_string(),
            redaction_count: 1,
        },
    }
}

pub(crate) fn redact(output: &str) -> Result<(String, usize), Unreadable> {
    let normalized = output.replace("\r\n", "\n").replace('\r', "\n");
    let parsed: Vec<ParsedLine<'_>> = normalized
        .split('\n')
        .map(parse_line)
        .collect::<Result<_, _>>()?;
    let masks = LineMasks {
        env_value_lines: find_credential_env_value_lines(&parsed),
        argv_value_lines: find_argv_value_lines(&parsed)?,
        list_items: find_credential_list_items(&parsed),
    };
    let mut out: Vec<String> = Vec::with_capacity(parsed.len());
    let mut count = 0;
    let mut index = 0;
    while let Some(line) = parsed.get(index) {
        let step = if is_describe_data_entry(&parsed, index)
            && is_credential_key(line.key.as_deref().unwrap_or_default())
        {
            redact_describe_data_entry(&parsed, index)
        } else if !line.is_blank
            && line
                .key
                .as_deref()
                .is_some_and(|key| DATA_BLOCK_KEYS.contains(&key))
            && is_container_start(line.value)
        {
            redact_data_block(&parsed, index, &masks)?
        } else {
            redact_standalone_line(&parsed, index, &masks)?
        };
        out.extend(step.lines);
        count += step.count;
        index = step.next;
    }
    let text = out.join("\n");
    let text = replace_all(&PRIVATE_KEY_BLOCK, &text, |_| {
        count += 1;
        Some("[redacted-private-key]".to_string())
    })?;
    Ok((text, count))
}

/// Which `value:` lines belong to an env entry whose `name:` looks credential-like.
fn find_credential_env_value_lines(parsed: &[ParsedLine<'_>]) -> HashSet<usize> {
    let mut value_lines = HashSet::new();
    for (index, line) in parsed.iter().enumerate() {
        if line.is_blank || line.key.as_deref() != Some("name") {
            continue;
        }
        let Some(value) = line.value else {
            continue;
        };
        let name = unquote(value);
        if name.is_empty() || !looks_like_credential_name(name) {
            continue;
        }
        if let Some(value_line) = find_sibling_value_line(parsed, index) {
            value_lines.insert(value_line);
        }
    }
    value_lines
}

/// The lines that begin an item of a list under a credential's name, written over several lines
/// as YAML and JSON are. An item that is an object is judged by its own names.
fn find_credential_list_items(parsed: &[ParsedLine<'_>]) -> HashMap<usize, (String, usize)> {
    let mut masked = HashMap::new();
    for (index, line) in parsed.iter().enumerate() {
        let is_yaml = line.value == Some("");
        let name = if is_yaml {
            line.key.as_deref()
        } else {
            name_of_opened_list(line.raw)
        };
        if !name.is_some_and(is_credential_list_name) {
            continue;
        }
        let mut next = index + 1;
        while let Some(item) = parsed.get(next) {
            if item.is_blank {
                next += 1;
                continue;
            }
            if let Some(comment) = js::trim(item.raw).strip_prefix('#').filter(|_| is_yaml) {
                // An item that is switched off.
                if comment
                    .trim_start_matches(['#', ' ', '\t'])
                    .starts_with("- ")
                {
                    let indent = item.raw.get(..item.indent).unwrap_or_default();
                    masked.insert(next, (format!("{indent}# {REDACTED_MARKER}"), next + 1));
                }
                next += 1;
                continue;
            }
            let is_in_list = if is_yaml {
                item.is_list_item && item.indent >= line.content_indent
            } else {
                item.indent > line.indent
            };
            if !is_in_list {
                break;
            }
            let content = js::trim(item.raw.get(item.content_indent..).unwrap_or_default());
            if !is_yaml
                && content
                    .chars()
                    .all(|c| matches!(c, '[' | ']' | '}' | ')' | ','))
            {
                // A list in the list begins or ends.
                next += 1;
                continue;
            }
            let after = skip_deeper_lines(parsed, next + 1, item.indent);
            if item.key.is_none() && !content.starts_with('{') && !is_exempt_value(content) {
                let prefix = item.raw.get(..item.content_indent).unwrap_or_default();
                let marker = replace_scalar(content, REDACTED_MARKER);
                masked.insert(next, (format!("{prefix}{marker}"), after));
            }
            next = after;
        }
    }
    masked
}

/// Argv printed one element per line, and the elements that are the value of a credential flag
/// before them, each with its masked text.
fn find_argv_value_lines(parsed: &[ParsedLine<'_>]) -> Result<HashMap<usize, String>, Unreadable> {
    let mut masked = HashMap::new();
    let mut list: Option<ArgvList> = None;
    for (index, line) in parsed.iter().enumerate() {
        if line.is_blank {
            continue;
        }
        if line.is_list_item && line.key.is_some() {
            list = None;
            continue;
        }
        let current = match list.take() {
            Some(current)
                if current.indent == line.indent && current.is_list_item == line.is_list_item =>
            {
                current
            }
            _ => ArgvList {
                indent: line.indent,
                is_list_item: line.is_list_item,
                tool_flag: None,
                expects: None,
            },
        };
        let mut current = current;
        let indent_text = line.raw.get(..line.content_indent).unwrap_or_default();
        let content = line.raw.get(line.content_indent..).unwrap_or_default();
        let element = unquote(content);
        if let Some(expected_by) = current.expects.take() {
            let value = match expected_by {
                ExpectedBy::CredentialName if is_argv_value(element) => {
                    Some(REDACTED_MARKER.to_string())
                }
                ExpectedBy::ToolFlag(flag) if !element.starts_with('-') => flag.mask(element),
                _ => None,
            };
            if let Some(value) = value {
                let value = replace_scalar(content, &value);
                masked.insert(index, format!("{indent_text}{value}"));
                list = Some(current);
                continue;
            }
        }
        if line.key.is_some() {
            list = None;
            continue;
        }
        if let Some(flag) = current.tool_flag {
            if let Some((flag_text, attached)) = flag.split(element)? {
                if attached.is_empty() {
                    current.expects = Some(ExpectedBy::ToolFlag(flag));
                } else if !attached.starts_with('-') {
                    if let Some(value) = flag.mask(attached) {
                        let value = replace_scalar(content, &format!("{flag_text}{value}"));
                        masked.insert(index, format!("{indent_text}{value}"));
                    }
                }
                list = Some(current);
                continue;
            }
        }
        if js::test(&FLAG_TOKEN, element) && is_credential_key(element) {
            current.expects = Some(ExpectedBy::CredentialName);
            list = Some(current);
            continue;
        }
        if let Some(flag) = flag_of_element(element) {
            current.tool_flag = Some(flag);
        }
        list = Some(current);
    }
    Ok(masked)
}

/// The `value:` sibling of a `name:` line inside the same list entry or object.
fn find_sibling_value_line(parsed: &[ParsedLine<'_>], name_index: usize) -> Option<usize> {
    let name_line = parsed.get(name_index)?;
    let indent = name_line.content_indent;
    for (index, line) in parsed.iter().enumerate().skip(name_index + 1) {
        if line.is_blank {
            continue;
        }
        if line.indent < indent {
            break;
        }
        if line.indent > indent || line.is_list_item {
            continue;
        }
        if line.key.as_deref() == Some("value") {
            return Some(index);
        }
    }
    if name_line.is_list_item {
        return None;
    }
    for index in (0..name_index).rev() {
        let line = parsed.get(index)?;
        if line.is_blank {
            continue;
        }
        if line.is_list_item && line.content_indent == indent {
            return (line.key.as_deref() == Some("value")).then_some(index);
        }
        if line.indent < indent {
            break;
        }
        if line.indent > indent || line.is_list_item {
            continue;
        }
        if line.key.as_deref() == Some("value") {
            return Some(index);
        }
    }
    None
}

/// The `kind:` sibling of a data block, on either side of it.
fn find_sibling_kind(parsed: &[ParsedLine<'_>], block_index: usize) -> Option<String> {
    let indent = parsed.get(block_index)?.content_indent;
    for index in (0..block_index).rev() {
        let line = parsed.get(index)?;
        if line.is_blank {
            continue;
        }
        if is_document_separator(line) {
            break;
        }
        if line.indent > indent {
            continue;
        }
        if line.is_list_item && line.content_indent == indent {
            if line.key.as_deref() == Some("kind") {
                if let Some(value) = line.value {
                    return Some(unquote(value).to_string());
                }
            }
            break;
        }
        if line.indent < indent {
            break;
        }
        if line.is_list_item {
            continue;
        }
        if line.key.as_deref() == Some("kind") {
            if let Some(value) = line.value {
                return Some(unquote(value).to_string());
            }
        }
    }
    for line in parsed.iter().skip(block_index + 1) {
        if line.is_blank {
            continue;
        }
        if is_document_separator(line) {
            break;
        }
        if line.indent > indent {
            continue;
        }
        if line.indent < indent {
            break;
        }
        if line.is_list_item {
            continue;
        }
        if line.key.as_deref() == Some("kind") {
            if let Some(value) = line.value {
                return Some(unquote(value).to_string());
            }
        }
    }
    None
}

/// A `kubectl describe configmap` data entry: `KEY:` alone, then the `----` rule.
fn is_describe_data_entry(parsed: &[ParsedLine<'_>], index: usize) -> bool {
    let (Some(line), Some(rule)) = (parsed.get(index), parsed.get(index + 1)) else {
        return false;
    };
    !line.is_blank
        && !line.is_list_item
        && line.key.is_some()
        && line.value == Some("")
        && !rule.is_blank
        && rule.indent == line.indent
        && js::trim(rule.raw) == DESCRIBE_DATA_ENTRY_RULE
}

fn is_describe_data_value_end(parsed: &[ParsedLine<'_>], index: usize, indent: usize) -> bool {
    let Some(line) = parsed.get(index) else {
        return false;
    };
    let previous_blank = index
        .checked_sub(1)
        .and_then(|previous| parsed.get(previous))
        .is_some_and(|previous| previous.is_blank);
    if line.is_blank || line.indent != indent || !previous_blank {
        return false;
    }
    if is_describe_data_entry(parsed, index) {
        return true;
    }
    js::trim(line.raw) == DESCRIBE_BINARY_DATA_HEADING
        && parsed
            .get(index + 1)
            .is_some_and(|next| js::trim(next.raw) == DESCRIBE_SECTION_RULE)
}

/// A credential-like describe data entry: the key and the rule stay, the whole value becomes
/// one marker.
fn redact_describe_data_entry(parsed: &[ParsedLine<'_>], header_index: usize) -> RedactedLines {
    let Some(header) = parsed.get(header_index) else {
        return RedactedLines {
            lines: Vec::new(),
            next: header_index + 1,
            count: 0,
        };
    };
    let value_start = header_index + 2;
    let mut end = value_start;
    while end < parsed.len() && !is_describe_data_value_end(parsed, end, header.indent) {
        end += 1;
    }
    let mut last_value_line = value_start - 1;
    for index in value_start..end {
        if parsed.get(index).is_some_and(|line| !line.is_blank) {
            last_value_line = index;
        }
    }
    let mut lines = vec![
        header.raw.to_string(),
        parsed
            .get(header_index + 1)
            .map_or(String::new(), |rule| rule.raw.to_string()),
    ];
    let mut count = 0;
    if last_value_line >= value_start {
        let value_lines = parsed
            .get(value_start..=last_value_line)
            .unwrap_or_default();
        let already_masked = value_lines
            .iter()
            .all(|line| line.is_blank || js::trim(line.raw) == REDACTED_MARKER);
        if already_masked {
            lines.extend(value_lines.iter().map(|line| line.raw.to_string()));
        } else {
            lines.push(format!("{}{REDACTED_MARKER}", " ".repeat(header.indent)));
            count += 1;
        }
    }
    for index in last_value_line + 1..end {
        if let Some(line) = parsed.get(index) {
            lines.push(line.raw.to_string());
        }
    }
    RedactedLines {
        lines,
        next: end,
        count,
    }
}

/// A `data:` / `stringData:` / `binaryData:` block.
fn redact_data_block(
    parsed: &[ParsedLine<'_>],
    block_index: usize,
    masks: &LineMasks,
) -> Result<RedactedLines, Unreadable> {
    let Some(block) = parsed.get(block_index) else {
        return Ok(RedactedLines {
            lines: Vec::new(),
            next: block_index + 1,
            count: 0,
        });
    };
    let kind = find_sibling_kind(parsed, block_index);
    let mask_every_value = kind.is_none_or(|kind| kind.to_lowercase() == "secret");
    let mut lines = vec![block.raw.to_string()];
    let mut count = 0;
    let mut index = block_index + 1;
    let mut entry_indent: Option<usize> = None;
    let mut entry_masked = false;
    while let Some(line) = parsed.get(index) {
        if line.is_blank {
            if !entry_masked {
                lines.push(line.raw.to_string());
            }
            index += 1;
            continue;
        }
        if line.indent <= block.content_indent {
            break;
        }
        let entry = *entry_indent.get_or_insert(line.indent);
        let is_nested = line.indent > entry;
        if is_nested && (mask_every_value || entry_masked) {
            index += 1;
            continue;
        }
        if is_nested || (line.key.is_none() && !mask_every_value) {
            let step = redact_standalone_line(parsed, index, masks)?;
            lines.extend(step.lines);
            count += step.count;
            entry_masked = false;
            index = step.next;
            continue;
        }
        let Some(key) = line.key.as_deref() else {
            lines.push(format!("{}{REDACTED_MARKER}", " ".repeat(line.indent)));
            count += 1;
            entry_masked = true;
            index += 1;
            continue;
        };
        if mask_every_value || is_credential_key(key) {
            match line.value {
                Some(value) if !is_exempt_value(value) => {
                    let (masked, masked_count) = mask_value_in_place(line)?;
                    lines.push(masked);
                    count += masked_count;
                }
                _ => lines.push(line.raw.to_string()),
            }
            entry_masked = true;
            index += 1;
            continue;
        }
        let (inline, inline_count) = apply_inline_rules_to_line(line)?;
        lines.push(inline);
        count += inline_count;
        entry_masked = false;
        index += 1;
    }
    Ok(RedactedLines {
        lines,
        next: index,
        count,
    })
}

/// One line outside a data block: env value, argv value, credential-like key, inline rules.
fn redact_standalone_line(
    parsed: &[ParsedLine<'_>],
    index: usize,
    masks: &LineMasks,
) -> Result<RedactedLines, Unreadable> {
    let Some(line) = parsed.get(index) else {
        return Ok(RedactedLines {
            lines: Vec::new(),
            next: index + 1,
            count: 0,
        });
    };
    let single = |text: String, count: usize| RedactedLines {
        lines: vec![text],
        next: index + 1,
        count,
    };
    if line.is_blank {
        return Ok(single(line.raw.to_string(), 0));
    }
    if masks.env_value_lines.contains(&index) {
        if let Some(value) = line.value {
            if is_block_scalar(value) {
                let (masked, masked_count) = mask_value_in_place(line)?;
                return Ok(RedactedLines {
                    lines: vec![masked],
                    next: skip_deeper_lines(parsed, index + 1, line.content_indent),
                    count: masked_count,
                });
            }
            if !is_exempt_value(value) {
                let (masked, masked_count) = mask_value_in_place(line)?;
                return Ok(single(masked, masked_count));
            }
        }
    }
    if let Some((item, next)) = masks.list_items.get(&index) {
        return Ok(RedactedLines {
            lines: vec![item.clone()],
            next: *next,
            count: 1,
        });
    }
    if let Some(argv_value) = masks.argv_value_lines.get(&index) {
        return Ok(single(argv_value.clone(), 1));
    }
    if let (Some(key), Some(value)) = (line.key.as_deref(), line.value) {
        let is_credential = key == LAST_APPLIED_CONFIGURATION_ANNOTATION
            || is_credential_key(key)
            || (value.starts_with('[') && is_credential_list_name(key));
        if is_credential {
            if is_block_scalar(value) {
                let (masked, masked_count) = mask_value_in_place(line)?;
                return Ok(RedactedLines {
                    lines: vec![masked],
                    next: skip_deeper_lines(parsed, index + 1, line.content_indent),
                    count: masked_count,
                });
            }
            if !is_exempt_value(value) {
                let (masked, masked_count) = mask_value_in_place(line)?;
                let next = if goes_on_below(value) {
                    skip_deeper_lines(parsed, index + 1, line.indent)
                } else {
                    index + 1
                };
                return Ok(RedactedLines {
                    lines: vec![masked],
                    next,
                    count: masked_count,
                });
            }
            let (prefix, prefix_count) = redact_key_prefix(line)?;
            return Ok(single(
                format!(
                    "{prefix}{}",
                    line.raw
                        .get(line.value_start.unwrap_or(0)..)
                        .unwrap_or_default()
                ),
                prefix_count,
            ));
        }
    }
    let (inline, inline_count) = apply_inline_rules_to_line(line)?;
    Ok(single(inline, inline_count))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_rule_compiles() {
        for (name, regex) in [
            ("credential name", &*CREDENTIAL_NAME),
            ("key value line", &*KEY_VALUE_LINE),
            ("inline json data", &*INLINE_JSON_DATA_OBJECT),
            ("flag token", &*FLAG_TOKEN),
            ("inline split flag", &*INLINE_SPLIT_FLAG),
            ("private key", &*PRIVATE_KEY_BLOCK),
        ] {
            assert!(regex.is_some(), "{name}");
        }
        for pair in JSON_ENV_PAIRS.iter() {
            assert!(pair.name_first.is_some() && pair.value_first.is_some());
        }
        for rule in JSON_CREDENTIAL_PAIRS.iter() {
            assert!(rule.regex.is_some());
        }
        for regex in QUOTED_FLAG_PAIRS.iter() {
            assert!(regex.is_some());
        }
    }

    /// An Azure resource id is read whole: a path of words is not base64 (#15701).
    #[test]
    fn a_path_of_words_is_not_read_as_base64() {
        for id in [
            "/subscriptions/0b1c2d3e-4f5a-4b6c-8d7e-9f0a1b2c3d4e/resourceGroups/shop/providers/Microsoft.Web/sites/shop-api",
            "/subscriptions/0B1C2D3E-4F5A-4B6C-8D7E-9F0A1B2C3D4E/resourceGroups/MyResourceGroup01/providers/Microsoft.Compute/virtualMachines/vm-1",
            "/subscriptions/0b1c2d3e-4f5a-4b6c-8d7e-9f0a1b2c3d4e/resourceGroups/rg/providers/Microsoft.ContainerService/managedClusters/AKSCluster1/agentPools/nodepool1",
            "/subscriptions/0b1c2d3e-4f5a-4b6c-8d7e-9f0a1b2c3d4e/providers/Microsoft.Authorization/roleAssignments/0b1c2d3e-4f5a-4b6c-8d7e-9f0a1b2c3d4e",
        ] {
            assert_eq!(mask_base64(id, false), (id.to_string(), 0), "{id}");
            assert_eq!(apply_inline_rules(id).ok(), Some((id.to_string(), 0)), "{id}");
        }
    }

    /// Base64 is masked as before, with or without slashes, and next to a GUID too.
    #[test]
    fn base64_with_slashes_is_still_masked() {
        for secret in [
            // AWS's documented example secret access key.
            "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY",
            // A key's base64, with a `+`.
            "MIIEvQIBADANBgkqhkiG9w0BAQEFAASCBKcwggSjAgEAAoIBAQC7VJTUt9Us8cKj/MrWy+Z2",
            // Random bytes' base64, whose first segment reads as a word.
            "q8/3vK0pZt9Lm/2XwRj4sT7nYb1cE6dF",
            // A GUID's last group, then base64.
            "0b1c2d3e-4f5a-4b6c-8d7e-9f0a1b2c3d4e/kXr9Zq2Lm8Tv4Bn6Wc1Yd3Hf",
            // Words, then base64.
            "resourceGroups/shop/providers/Microsoft/x9KqL2mZ",
            // Twelve hex digits that end no GUID.
            "9f0a1b2c3d4e/resourceGroups/shop/providers/Microsoft",
            "0b1c2d3e-4f5a-4b6c-8d7e9f0a1b2c3d4e/resourceGroups/shop/providers/Microsoft",
        ] {
            let (masked, count) = mask_base64(secret, false);
            assert_eq!(count, 1, "{secret}: {masked}");
            assert!(masked.contains("[redacted-base64]"), "{masked}");
        }
    }

    #[test]
    fn a_word_is_letters_in_camel_case_then_digits() {
        for word in [
            "",
            "12",
            "providers",
            "Microsoft",
            "resourceGroups",
            "AKS",
            "MC",
            "AKSCluster",
            "rg01",
            "Sql",
            "X",
        ] {
            assert!(is_path_word(word), "{word}");
        }
        for not_word in [
            "VMs",
            "myVM",
            "wJalrXUtnFEMI",
            "K7MDENG",
            "q8x",
            "ABCDEFG",
            "abc+d",
            "cImFkiekVs8",
            "publicIPAddresses",
        ] {
            assert!(!is_path_word(not_word), "{not_word}");
        }
    }

    #[test]
    fn a_list_over_several_lines_loses_every_item() {
        for (text, masked, count) in [
            (
                "passwords:\n- a1\n- \"b2\"\nuser: bob",
                "passwords:\n- [redacted]\n- \"[redacted]\"\nuser: bob",
                2,
            ),
            // An item over several lines, one that is switched off, and one that is a list.
            (
                "- apiKeys:\n  - |\n    a1\n    b2\n\n  # the old one\n  # - c3\n  - [d4, e5]\n  name: x",
                "- apiKeys:\n  - [redacted]\n  # the old one\n  # [redacted]\n  - [redacted]\n  name: x",
                3,
            ),
            (
                "passwords: [a1,\n  b2]\nuser: bob",
                "passwords: [redacted],\nuser: bob",
                1,
            ),
            (
                "{\n  \"tokens\": [\n    \"a1\",\n    [\n      \"b2\"\n    ]\n  ],\n  \"user\": \"bob\"\n}",
                "{\n  \"tokens\": [\n    \"[redacted]\",\n    [\n      \"[redacted]\"\n    ]\n  ],\n  \"user\": \"bob\"\n}",
                2,
            ),
            (
                "api_keys = [\n  \"a1\",\n]\nport = 80",
                "api_keys = [\n  \"[redacted]\",\n]\nport = 80",
                1,
            ),
            (
                "kind: ConfigMap\ndata:\n  passwords:\n  - a1\n  user: bob",
                "kind: ConfigMap\ndata:\n  passwords:\n  - [redacted]\n  user: bob",
                1,
            ),
        ] {
            let redacted = redact_kubectl_output(text);
            assert_eq!(redacted.text, masked);
            assert_eq!(redacted.redaction_count, count, "{masked}");
            assert_eq!(redact_kubectl_output(masked).text, masked);
        }
    }

    /// An object in such a list stays readable, and so does a list whose name only sounds like it.
    #[test]
    fn a_list_that_holds_no_credential_stays_as_it_is() {
        for text in [
            "secrets:\n- name: default-token-x\nimagePullSecrets:\n- name: regcred",
            "{\n  \"credentials\": [\n    {\n      \"name\": \"db\",\n      \"scopes\": [\n        \"read\"\n      ]\n    }\n  ]\n}",
            "{\n  \"oauthScopes\": [\n    \"https://www.googleapis.com/auth/logging.write\"\n  ]\n}",
            "passwords: []\nTokens: default-token-x\nresources: [secrets, pods]",
        ] {
            let redacted = redact_kubectl_output(text);
            assert_eq!(redacted.text, text);
            assert_eq!(redacted.redaction_count, 0, "{text}");
        }
    }

    #[test]
    fn a_secret_loses_its_values_and_keeps_its_keys() {
        let secret =
            "apiVersion: v1\nkind: Secret\ndata:\n  password: aHVudGVyMg==\n  user: YWRtaW4=\n";
        let redacted = redact_kubectl_output(secret);
        assert_eq!(
            redacted.text,
            "apiVersion: v1\nkind: Secret\ndata:\n  password: [redacted]\n  user: [redacted]"
        );
        assert_eq!(redacted.redaction_count, 2);
    }
}
