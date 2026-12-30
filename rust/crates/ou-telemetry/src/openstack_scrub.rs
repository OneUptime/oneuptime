//! The secrets an OpenStack service writes into its logs and its traces, taken out before they
//! are stored (Node's `OpenStackLogScrub.ts`). A Fernet token in a log is a login, so this is no
//! rule a project can turn off. It takes out:
//!
//! - a Fernet, JWS or PKI token, wherever it stands, by its shape;
//! - the value of anything named as a secret: `password=`, `'token': '...'`, `('secret', '...')`,
//!   `X-Auth-Token: ...`, `--password ...`, also in JSON inside JSON, however deep;
//! - the password in a URL, for each host of a message bus;
//! - a private key.
//!
//! What it is unsure of goes: a password can hold a quote, a bracket, a comma or a slash, so one
//! of those only ends a value when nothing of a value comes after it. Anyone can write into a
//! log, so every step goes forward through the text and reads no stretch of it twice.

use crate::pipelines::trim_js;
use crate::special_logs::{strip_ansi_codes, MAX_OPENSTACK_LOG_BODY_LENGTH};
use serde_json::{Map, Value};
use std::ops::Range;

/// What stands where a secret stood.
pub(crate) const OPENSTACK_SCRUBBED_VALUE: &str = "[REDACTED]";

/// What a cut text ends with.
const TRUNCATED_NOTE: &str = "… (truncated by OneUptime)";

/// How long a token's shape has to be before it counts as one.
const MIN_TOKEN_LENGTH: usize = 32;
/// The same of a PKI token: plenty of ordinary base64 starts as one does.
const MIN_PKI_TOKEN_LENGTH: usize = 200;

/// The names a value is secret under. Each is found anywhere in a longer name, so `password` is
/// `admin_password` too. A name that runs on past one is another name (`password_expires_at`), so
/// what runs on and is secret is listed. They stand under what they all hold: a text that holds
/// none of that costs one look for each group.
const SECRET_NAMES: &[(&str, &[&str])] = &[
    (
        "pass",
        &[
            "password",
            "password_hash",
            "passwd",
            "passphrase",
            "adminpass",
            "admin_pass",
            "new_pass",
        ],
    ),
    ("pwd", &["pwd"]),
    ("pswd", &["pswd"]),
    ("secret", &["secret", "secret_key", "secret_uuid"]),
    (
        "key",
        &[
            "access_key",
            "private_key",
            "api_key",
            "api-key",
            "apikey",
            "auth_key",
            "auth-key",
            "encrypted_key",
            "encryption_key",
            "fernetkey",
            "fernet_key",
            "sslkey",
            "ssl_key",
            "temp_url_key",
            "temp-url-key",
        ],
    ),
    ("sig", &["temp_url_sig", "signature"]),
    ("token", &["token", "token_id"]),
    ("authorization", &["authorization"]),
    (
        "credential",
        &["credential", "credentials", "credential_blob"],
    ),
    ("blob", &["blob"]),
    ("configdrive", &["configdrive"]),
    ("cookie", &["cookie"]),
];

/// What a named value says when there is no secret.
const WORDS_FOR_NOTHING: &[&str] = &["none", "null", "true", "false", ""];
const LONGEST_WORD_FOR_NOTHING: usize = 8;

const AUTHORIZATION_SCHEMES: &[&[u8]] = &[b"basic", b"bearer", b"token", b"negotiate", b"digest"];

const LONGEST_PORT: usize = 5;
/// How far ahead a closing character looks for the next name: `password=a,user=b`.
const LONGEST_NAME_AFTER_A_VALUE: usize = 64;

/// The keys a notification's fields are left out under, whatever they hold.
const REMOVED_FIELDS: &[&str] = &[
    "attachments",
    "credential",
    "credentials",
    "auth_token",
    "token",
    "password",
    "adminpass",
    "admin_pass",
    "admin_password",
    "secret",
    "blob",
    "user_data",
    "requestpayload",
    "responsepayload",
    "reqpayload",
    "respayload",
    "request_payload",
    "response_payload",
    "request_body",
    "response_body",
];
const MAX_CLEANED_DEPTH: usize = 32;
const MAX_FIELD_NAME_LENGTH: usize = 128;

fn is_name_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.')
}

fn is_space(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\n' | b'\r')
}

fn is_blank(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t')
}

fn is_backslash(byte: u8) -> bool {
    byte == b'\\'
}

fn is_quote(byte: u8) -> bool {
    matches!(byte, b'"' | b'\'')
}

/// What can end a value without quotes: see [`closes_value`].
fn is_closer(byte: u8) -> bool {
    is_quote(byte) || matches!(byte, b',' | b';' | b'&' | b')' | b']' | b'}')
}

fn is_quote_at(text: &[u8], position: usize) -> bool {
    text.get(position).is_some_and(|byte| is_quote(*byte))
}

/// The first place from `from` on whose byte `skipped` does not take, or the text's end.
fn skip(text: &[u8], from: usize, skipped: impl Fn(u8) -> bool) -> usize {
    text.get(from..)
        .unwrap_or_default()
        .iter()
        .position(|byte| !skipped(*byte))
        .map_or(text.len(), |offset| from + offset)
}

/// Whether another name starts here, as after the comma of `a=1,b=2`.
fn starts_name(text: &[u8], position: usize) -> bool {
    let end = text.len().min(position + LONGEST_NAME_AFTER_A_VALUE);
    let ahead = text.get(position..end).unwrap_or_default();
    let name = skip(ahead, 0, is_name_byte);
    name > 0 && ahead.get(name) == Some(&b'=')
}

/// Whether a closing character at this place ends a value that has no opening quote: only when
/// nothing of a value comes after it.
fn closes_value(text: &[u8], position: usize, byte: u8, only_quotes: bool) -> bool {
    if !is_quote(byte) && (only_quotes || !is_closer(byte)) {
        return false;
    }
    let Some(next) = text.get(position + 1).copied() else {
        return true;
    };
    is_space(next)
        || is_closer(next)
        || matches!(next, b'\\' | b':')
        || (!is_quote(byte) && starts_name(text, position + 1))
}

/// A value, and where the search for the next one goes on.
struct ReadValue {
    value: Range<usize>,
    closed_at: usize,
}

/// A quoted value, to its closing quote or to the end of the text. A quote escaped as many times
/// as the opening one closes it, or fewer; one escaped more times is in the value.
fn read_quoted(text: &[u8], start: usize, quote: u8, opening_backslashes: usize) -> ReadValue {
    let mut from = start;
    loop {
        let at = skip(text, from, |byte| byte != quote);
        if at >= text.len() {
            return ReadValue {
                value: start..text.len(),
                closed_at: text.len(),
            };
        }
        let before = text[start..at]
            .iter()
            .rev()
            .take_while(|byte| is_backslash(**byte))
            .count();
        let closes = if opening_backslashes == 0 {
            before % 2 == 0
        } else {
            before <= opening_backslashes
        };
        if closes {
            let kept = if opening_backslashes == 0 { 0 } else { before };
            return ReadValue {
                value: start..at - kept,
                closed_at: at + 1,
            };
        }
        from = at + 1;
    }
}

fn read_unquoted(text: &[u8], start: usize, until_line_end: bool) -> ReadValue {
    // A value that opens with a bracket keeps the bracket that closes it.
    let mut own_closer = match text.get(start) {
        Some(b'{') => Some(b'}'),
        Some(b'[') => Some(b']'),
        _ => None,
    };
    let mut position = start;
    while let Some(byte) = text.get(position).copied() {
        let is_over = if until_line_end {
            matches!(byte, b'\n' | b'\r')
        } else {
            is_space(byte)
        };
        if is_over {
            break;
        }
        // Backslashes before a closing quote belong to the quote: JSON inside JSON.
        if is_backslash(byte) {
            let after = skip(text, position, is_backslash);
            let closing = text.get(after).copied().filter(|byte| is_quote(*byte));
            if closing.is_some_and(|quote| closes_value(text, after, quote, until_line_end)) {
                break;
            }
            position = after;
        } else if own_closer == Some(byte) {
            own_closer = None;
            position += 1;
        } else if closes_value(text, position, byte, until_line_end) {
            break;
        } else {
            position += 1;
        }
    }
    ReadValue {
        value: start..position,
        closed_at: position,
    }
}

/// Whether an object or a list opens here, by what follows its bracket: what is secret in one is
/// found by itself. Anything else is a value that starts with a bracket: `{SHA256}abc`.
fn opens_structure(text: &[u8], position: usize) -> bool {
    if !matches!(text.get(position), Some(b'{' | b'[')) {
        return false;
    }
    let next = skip(text, position + 1, is_space);
    match text.get(next).copied() {
        None => true,
        Some(b'b' | b'u') => is_quote_at(text, next + 1),
        Some(byte) => is_quote(byte) || matches!(byte, b'\\' | b'{' | b'[' | b'}' | b']'),
    }
}

/// The value that starts at `start`, or `None` where none does.
fn read_value(text: &[u8], start: usize, until_line_end: bool) -> Option<ReadValue> {
    let ahead = text.get(start..).filter(|ahead| !ahead.is_empty())?;
    // Taken out already.
    if ahead.starts_with(OPENSTACK_SCRUBBED_VALUE.as_bytes()) {
        let end = start + OPENSTACK_SCRUBBED_VALUE.len();
        return Some(ReadValue {
            value: end..end,
            closed_at: end,
        });
    }
    // Python's own b'...', u'...' and r'...'.
    let has_prefix = matches!(ahead[0], b'b' | b'u' | b'r') && is_quote_at(text, start + 1);
    let position = start + usize::from(has_prefix);
    let quote_at = skip(text, position, is_backslash);
    if let Some(quote) = text.get(quote_at).copied().filter(|byte| is_quote(*byte)) {
        return Some(read_quoted(text, quote_at + 1, quote, quote_at - position));
    }
    if opens_structure(text, position) {
        return None;
    }
    Some(read_unquoted(text, position, until_line_end))
}

/// Whether a value says that there is none. Stars are how oslo.utils and oslo.config write a
/// secret they have taken out themselves.
fn is_no_secret(value: &[u8]) -> bool {
    // A character of a word this short takes three bytes at most.
    if value.len() > 3 * LONGEST_WORD_FOR_NOTHING {
        return false;
    }
    let Ok(value) = std::str::from_utf8(value) else {
        return false;
    };
    value.encode_utf16().count() <= LONGEST_WORD_FOR_NOTHING && says_nothing(value)
}

fn says_nothing(value: &str) -> bool {
    value.bytes().all(|byte| byte == b'*')
        || WORDS_FOR_NOTHING.contains(&trim_js(value).to_lowercase().as_str())
}

/// Where the value of the name at `name` starts, if it names one. A name with nothing to say
/// after it is prose: "Failed to validate token (HTTP 404)".
fn value_of_name(text: &[u8], name: &Range<usize>) -> Option<usize> {
    // password1=, as a config with several of them names them.
    let mut position = skip(text, name.end, |byte| byte.is_ascii_digit());
    if text.get(position).is_some_and(|byte| is_name_byte(*byte)) {
        return None;
    }
    // The name's own closing quote, escaped however many times.
    let quote_at = skip(text, position, is_backslash);
    let is_quoted = is_quote_at(text, quote_at);
    if is_quoted {
        position = quote_at + 1;
    }
    let separator_at = skip(text, position, is_blank);
    let has_space = separator_at > position;
    let before = name.start.checked_sub(1).and_then(|at| text.get(at));
    match text.get(separator_at) {
        // A path's last word, as uWSGI writes a request: POST /v3/auth/token => generated 207 bytes.
        Some(b'=' | b':') if has_space && before == Some(&b'/') => None,
        Some(b'=' | b':') => {
            // Python's own => and Ruby's.
            let is_arrow = text.get(separator_at + 1) == Some(&b'>');
            Some(skip(
                text,
                separator_at + 1 + usize::from(is_arrow),
                is_blank,
            ))
        }
        // ('password', 'value'): only a quote after the comma makes this a pair.
        Some(b',') if is_quoted => {
            let start = skip(text, separator_at + 1, is_blank);
            is_quote_at(text, skip(text, start, is_backslash)).then_some(start)
        }
        // --password value, on a command a service logged.
        _ => (has_space && before == Some(&b'-')).then_some(separator_at),
    }
}

/// The secret that `word`, found at `name`, names, and where the search goes on.
fn read_named_secret(text: &[u8], name: Range<usize>, word: &str) -> (Option<Range<usize>>, usize) {
    let Some(start) = value_of_name(text, &name) else {
        return (None, name.end);
    };
    let Some(read) = read_value(text, start, word == "cookie") else {
        return (None, start);
    };
    let value = &text[read.value.clone()];
    // PWD=/opt/stack: what a shell calls its folder, as sudo writes it for each command it runs.
    if is_no_secret(value) || (word == "pwd" && value.first() == Some(&b'/')) {
        return (None, read.closed_at);
    }
    // A scheme is no secret, and what comes after it is: Authorization: Bearer abc.
    let is_scheme = word == "authorization"
        && text.get(read.value.end) == Some(&b' ')
        && AUTHORIZATION_SCHEMES
            .iter()
            .any(|scheme| value.eq_ignore_ascii_case(scheme));
    if is_scheme {
        let start = skip(text, read.value.end, is_blank);
        if let Some(rest) = read_value(text, start, false) {
            return (
                (!rest.value.is_empty()).then_some(rest.value),
                rest.closed_at,
            );
        }
    }
    (Some(read.value), read.closed_at)
}

fn find_named_secrets(text: &str, found: &mut Vec<Range<usize>>) {
    let lower = text.to_ascii_lowercase();
    for (held, words) in SECRET_NAMES {
        if !lower.contains(held) {
            continue;
        }
        for word in *words {
            let mut from = 0;
            while let Some(offset) = lower[from..].find(word) {
                let name = from + offset..from + offset + word.len();
                let end = name.end;
                let (secret, next) = read_named_secret(text.as_bytes(), name, word);
                found.extend(secret);
                from = next.max(end);
            }
        }
    }
}

/// Tokens by their shape: how one starts, and at least `least` characters that one can hold.
fn find_tokens(
    text: &str,
    beginning: &str,
    least: usize,
    can_hold: fn(u8) -> bool,
    found: &mut Vec<Range<usize>>,
) {
    let mut from = 0;
    while let Some(offset) = text[from..].find(beginning) {
        let at = from + offset;
        let end = skip(text.as_bytes(), at + beginning.len(), can_hold);
        if end - at >= least {
            found.push(at..end);
        }
        from = end;
    }
}

fn is_base64_url(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'=')
}

fn is_of_jws(byte: u8) -> bool {
    is_base64_url(byte) || byte == b'.'
}

fn is_base64(byte: u8) -> bool {
    is_base64_url(byte) || matches!(byte, b'+' | b'/')
}

/// Whether this can be a port, or nothing.
fn is_port(text: &[u8]) -> bool {
    text.len() <= LONGEST_PORT && text.iter().all(u8::is_ascii_digit)
}

/// One host of a URL as it is read: `user:password@host`.
struct UrlHost {
    start: usize,
    colon: Option<usize>,
    last_at: Option<usize>,
}

impl UrlHost {
    fn starting_at(start: usize) -> Self {
        Self {
            start,
            colon: None,
            last_at: None,
        }
    }

    /// Its password. `follows_password` says that the host before it had one: what is left of a
    /// password that holds both an @ and a comma goes too.
    fn password(&self, follows_password: bool) -> Option<Range<usize>> {
        match (self.colon, self.last_at) {
            (Some(colon), Some(at)) if at > colon + 1 => Some(colon + 1..at),
            (_, Some(at)) if at > self.start && follows_password => Some(self.start..at),
            _ => None,
        }
    }
}

/// The password of a URL, and of each of a bus's hosts: `rabbit://user:password@one,user:...`. A
/// password can hold a comma, an @ and a slash: a comma only ends a host that has its @, the last
/// @ before the host ends a password, and a slash only ends an address when what comes after its
/// colon could be a port. A text that `was_cut` can end inside a password.
fn find_url_passwords(text: &str, was_cut: bool, found: &mut Vec<Range<usize>>) {
    let bytes = text.as_bytes();
    let mut from = 0;
    while let Some(offset) = text[from..].find("://") {
        let start = from + offset + 3;
        let mut position = start;
        let mut host = UrlHost::starting_at(start);
        let mut is_in_brackets = false;
        let mut held_password = false;
        while let Some(byte) = bytes.get(position).copied() {
            if is_space(byte) || closes_value(bytes, position, byte, true) {
                break;
            }
            match byte {
                b'/' | b'?' | b'#'
                    if host.last_at.is_some()
                        || host
                            .colon
                            .is_none_or(|colon| is_port(&bytes[colon + 1..position])) =>
                {
                    break;
                }
                b',' if host.last_at.is_some() => {
                    let password = host.password(held_password);
                    held_password |= password.is_some();
                    found.extend(password);
                    host = UrlHost::starting_at(position + 1);
                }
                // An IPv6 host: http://[::1]:5000/.
                b'[' if host.colon.is_none() => is_in_brackets = true,
                b']' => is_in_brackets = false,
                b':' if host.colon.is_none() && !is_in_brackets => host.colon = Some(position),
                b'@' => host.last_at = Some(position),
                _ => {}
            }
            position += 1;
        }
        let cut_password = host.colon.filter(|colon| {
            was_cut
                && position >= bytes.len()
                && host.last_at.is_none()
                && !is_port(&bytes[colon + 1..position])
        });
        match cut_password {
            Some(colon) => found.push(colon + 1..bytes.len()),
            None => found.extend(host.password(held_password)),
        }
        // The colon that the slash came after can be another ://'s.
        let is_at_colon = position > start && bytes.get(position - 1) == Some(&b':');
        from = position - usize::from(is_at_colon);
    }
}

fn find_private_keys(text: &str, found: &mut Vec<Range<usize>>) {
    const BEGIN: &[u8] = b"-----BEGIN";
    const MARKER: &str = "PRIVATE KEY-----";
    const END: &str = "-----END";
    /// How far before its marker a key's beginning is looked for.
    const BEGIN_WINDOW: usize = 64;
    let mut from = 0;
    while let Some(offset) = text[from..].find(MARKER) {
        let at = from + offset;
        let window = from.max(at.saturating_sub(BEGIN_WINDOW));
        let start = text.as_bytes()[window..at]
            .windows(BEGIN.len())
            .rposition(|part| part == BEGIN)
            .map_or(at, |offset| window + offset);
        let after = at + MARKER.len();
        // A key that does not end takes everything after it.
        let Some(end) = text[after..].find(END).map(|offset| after + offset) else {
            found.push(start..text.len());
            return;
        };
        let stop = text[end..]
            .find(MARKER)
            .map_or(end + END.len(), |offset| end + offset + MARKER.len());
        found.push(start..stop);
        from = stop;
    }
}

/// `text` without the secrets in it; `None` when it holds none. `was_cut` says that the text ends
/// where something else cut it, which may be in the middle of a secret.
pub(crate) fn without_openstack_secrets(text: &str, was_cut: bool) -> Option<String> {
    let mut found = Vec::new();
    find_named_secrets(text, &mut found);
    find_url_passwords(text, was_cut, &mut found);
    find_private_keys(text, &mut found);
    find_tokens(text, "gAAAA", MIN_TOKEN_LENGTH, is_base64_url, &mut found);
    find_tokens(text, "eyJ", MIN_TOKEN_LENGTH, is_of_jws, &mut found);
    find_tokens(text, "MII", MIN_PKI_TOKEN_LENGTH, is_base64, &mut found);
    find_tokens(text, "PKIZ_", MIN_TOKEN_LENGTH, is_base64, &mut found);
    if found.is_empty() {
        return None;
    }
    found.sort_by_key(|secret| secret.start);
    let mut clean = String::with_capacity(text.len());
    let mut position = 0;
    for secret in found {
        if secret.end <= position {
            continue;
        }
        if secret.start > position {
            clean.push_str(&text[position..secret.start]);
            clean.push_str(OPENSTACK_SCRUBBED_VALUE);
        } else if clean.is_empty() {
            clean.push_str(OPENSTACK_SCRUBBED_VALUE);
        }
        position = secret.end;
    }
    clean.push_str(&text[position..]);
    Some(clean)
}

/// `input` without the secrets in it and without a terminal's colours, cut to what is kept of a
/// record.
pub fn scrub_openstack_secrets(input: &str) -> String {
    scrub_openstack_secrets_cut(input, false)
}

/// [`scrub_openstack_secrets`] of a text that something else cut, if it `was_cut`.
pub(crate) fn scrub_openstack_secrets_cut(input: &str, was_cut: bool) -> String {
    let mut text = strip_ansi_codes(input);
    let is_long = text.len() > MAX_OPENSTACK_LOG_BODY_LENGTH;
    if is_long {
        let mut end = MAX_OPENSTACK_LOG_BODY_LENGTH;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
    }
    let mut clean = without_openstack_secrets(&text, was_cut || is_long).unwrap_or(text);
    if is_long {
        clean.push_str(TRUNCATED_NOTE);
    }
    clean
}

/// Whether a field's value is secret by its name: the name ends with one of the words, digits
/// aside, as `admin_password` does and `password_expires_at` does not.
fn is_secret_field(lower_name: &str) -> bool {
    lower_name.encode_utf16().count() <= MAX_FIELD_NAME_LENGTH
        && SECRET_NAMES
            .iter()
            .flat_map(|(_, words)| words.iter())
            .any(|word| {
                lower_name.rfind(word).is_some_and(|at| {
                    lower_name[at + word.len()..]
                        .bytes()
                        .all(|byte| byte.is_ascii_digit())
                })
            })
}

/// A notification's or an audit event's fields without what must never be stored, by their keys,
/// and with every text left scrubbed by itself. Anyone can write how deep it goes, so it is read
/// to a depth.
pub(crate) fn remove_openstack_secret_fields(value: &Value, depth: usize) -> Value {
    match value {
        Value::Array(_) if depth >= MAX_CLEANED_DEPTH => Value::Array(Vec::new()),
        Value::Object(_) if depth >= MAX_CLEANED_DEPTH => Value::Object(Map::new()),
        Value::Array(items) => items
            .iter()
            .map(|item| remove_openstack_secret_fields(item, depth + 1))
            .collect(),
        Value::Object(fields) => {
            let mut cleaned = Map::new();
            for (key, field) in fields {
                let lower = key.to_lowercase();
                if REMOVED_FIELDS.contains(&lower.as_str())
                    || lower.starts_with("_context_")
                    || lower == "__proto__"
                {
                    continue;
                }
                let is_secret = field
                    .as_str()
                    .is_some_and(|text| is_secret_field(&lower) && !says_nothing(text));
                let kept = if is_secret {
                    Value::String(OPENSTACK_SCRUBBED_VALUE.to_string())
                } else {
                    remove_openstack_secret_fields(field, depth + 1)
                };
                cleaned.insert(key.clone(), kept);
            }
            Value::Object(cleaned)
        }
        Value::String(text) => Value::String(scrub_openstack_secrets(text)),
        other => other.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// What Node's own code (`9d77202ce4e`) made of its tests' texts and of generated ones.
    const NODE: &[u8] = include_bytes!("../tests/fixtures/node_openstack_secrets.json.gz");

    fn node() -> Result<Value, serde_json::Error> {
        serde_json::from_reader(flate2::read::GzDecoder::new(NODE))
    }

    fn scrubbed(text: &str, was_cut: bool) -> String {
        without_openstack_secrets(text, was_cut).unwrap_or_else(|| text.to_string())
    }

    #[test]
    fn a_text_loses_the_secrets_node_took_out_of_it() -> TestResult {
        let node = node()?;
        let mut read = 0;
        for texts in ["texts", "generated"] {
            for case in node[texts].as_array().ok_or("texts")? {
                let [text, whole, cut] = [0, 1, 2].map(|at| case[at].as_str().unwrap_or_default());
                assert_eq!(scrubbed(text, false), whole, "{text:?}");
                assert_eq!(scrubbed(text, true), cut, "cut short: {text:?}");
                read += 1;
            }
        }
        assert!(read > 2_000, "{read}");
        Ok(())
    }

    #[test]
    fn a_notification_loses_the_fields_node_took_out_of_it() -> TestResult {
        let node = node()?;
        for case in node["fields"].as_array().ok_or("fields")? {
            assert_eq!(remove_openstack_secret_fields(&case[0], 0), case[1]);
        }
        Ok(())
    }

    /// Node read the space after a scheme's own as an empty value, and left what came next.
    #[test]
    fn a_token_goes_however_far_it_stands_from_its_scheme() {
        for text in [
            "Authorization: Bearer  s3cr3t-Value",
            "Authorization: Bearer \t s3cr3t-Value",
            "authorization = Basic   's3cr3t-Value'",
        ] {
            let clean = scrub_openstack_secrets(text);
            assert!(!clean.contains("s3cr3t"), "{clean}");
            assert!(clean.contains(OPENSTACK_SCRUBBED_VALUE), "{clean}");
        }
    }

    /// A text that is cut here can end inside a password as well.
    #[test]
    fn a_long_text_is_cut_and_ends_with_no_part_of_a_password() {
        let url = " rabbit://nova:s3cr3t";
        let start = "x".repeat(MAX_OPENSTACK_LOG_BODY_LENGTH - url.len());
        let clean = scrub_openstack_secrets(&format!("{start}{url}-Value@host:5672/"));
        assert!(clean.ends_with(&format!(
            " rabbit://nova:{OPENSTACK_SCRUBBED_VALUE}{TRUNCATED_NOTE}"
        )));
    }

    /// Texts that a reader which goes back over them takes hours for.
    #[test]
    fn a_text_of_nothing_but_beginnings_is_read_once() {
        for piece in [
            "password=\"",
            "password='\\",
            "'password', ",
            "authorization: bearer ",
            "cookie=a;",
            "token ",
            "secret={[",
            "a://b:",
            "://@,",
            "-----BEGIN PRIVATE KEY-----",
            "PRIVATE KEY-----",
            "gAAAA",
            "eyJ.",
            "MII/",
            "\\",
            ",",
        ] {
            let text = piece.repeat(1024 * 1024 / piece.len());
            assert!(scrubbed(&text, true).len() <= 2 * text.len(), "{piece:?}");
        }
    }
}
