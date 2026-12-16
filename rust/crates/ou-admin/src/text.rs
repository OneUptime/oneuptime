//! Text as the Node release reads it.

/// Whether JavaScript's `String.prototype.trim` takes `c` off the ends of a
/// string: its white space and line terminators. Rust's own white space has
/// U+0085 too, and not U+FEFF, which JavaScript's has.
fn is_js_space(c: char) -> bool {
    (c.is_whitespace() && c != '\u{85}') || c == '\u{feff}'
}

/// `value.trim()`, as JavaScript trims it.
pub fn js_trim(value: &str) -> &str {
    value.trim_matches(is_js_space)
}

/// A domain as Node keeps one it reads: trimmed and in lower case
/// (`value.toString().trim().toLocaleLowerCase()`), or `""` for none.
pub fn domain_of(value: Option<&str>) -> String {
    value
        .map(|text| js_trim(text).to_lowercase())
        .unwrap_or_default()
}

/// The words a credential follows in a message (`MESSAGE_CREDENTIAL_PATTERN`'s
/// keywords), in lower case.
const CREDENTIAL_KEYWORDS: &[&str] = &[
    "password",
    "passwd",
    "pwd",
    "secret",
    "token",
    "apikey",
    "api_key",
    "api-key",
    "access_key",
    "access-key",
    "secret_key",
    "secret-key",
];

/// The value [`scrub_message`] writes in place of a credential.
const REDACTED: &str = "***REDACTED***";

/// A message a person reads - why a fix failed, as OneUptime Health's log
/// records it - with the credentials it may carry hidden
/// (`scrubSecretsFromMessage`, in part): a URL's password, and the value
/// after a credential's name and `=` or `:` (`password=abc`, `token: abc`).
/// The words of its sentences read as they were written: "the token is
/// invalid" is no credential.
pub fn scrub_message(text: &str) -> String {
    let mut words: Vec<String> = Vec::new();
    let mut redact_next = false;
    for word in text.split(' ') {
        if redact_next && !word.is_empty() {
            words.push(REDACTED.to_string());
            redact_next = false;
            continue;
        }
        let word = crate::admin_configuration::redact_url_credentials(word);
        let (scrubbed, is_followed) = scrub_credential_word(&word);
        redact_next = is_followed;
        words.push(scrubbed);
    }
    words.join(" ")
}

/// A word with the value after a credential's name and `=` or `:` hidden,
/// and whether the credential's value is the next word (`token: abc`).
fn scrub_credential_word(word: &str) -> (String, bool) {
    let Some(at) = word.find(['=', ':']) else {
        return (word.to_string(), false);
    };
    let name = word[..at].trim_matches(|c: char| c == '"' || c == '\'');
    let name_lower = name.to_ascii_lowercase();
    let is_credential = CREDENTIAL_KEYWORDS
        .iter()
        .any(|keyword| name_lower == *keyword || name_lower.ends_with(&format!("_{keyword}")));
    if !is_credential {
        return (word.to_string(), false);
    }
    let value = &word[at + 1..];
    if value.is_empty() {
        return (word.to_string(), true);
    }
    (format!("{}{REDACTED}", &word[..=at]), false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_message_keeps_its_words_and_hides_its_credentials() {
        assert_eq!(
            scrub_message("the token is invalid"),
            "the token is invalid"
        );
        assert_eq!(
            scrub_message("connect to postgres://u:hunter2@db:5432/x failed"),
            "connect to postgres://u:***@db:5432/x failed"
        );
        assert_eq!(
            scrub_message("refused: password=hunter2 user=admin"),
            "refused: password=***REDACTED*** user=admin"
        );
        assert_eq!(
            scrub_message("bad DATABASE_PASSWORD=hunter2"),
            "bad DATABASE_PASSWORD=***REDACTED***"
        );
        assert_eq!(
            scrub_message("token: abc123 expired"),
            "token: ***REDACTED*** expired"
        );
        assert_eq!(scrub_message("time: 10s"), "time: 10s");
        assert_eq!(scrub_message(""), "");
    }

    #[test]
    fn trims_what_javascript_trims_and_nothing_else() {
        assert_eq!(js_trim("\u{feff} \t a b \u{3000}\n"), "a b");
        assert_eq!(js_trim("\u{85}a\u{85}"), "\u{85}a\u{85}");
        assert_eq!(domain_of(Some(" Shared.Acme.com ")), "shared.acme.com");
        assert_eq!(domain_of(None), "");
    }
}
