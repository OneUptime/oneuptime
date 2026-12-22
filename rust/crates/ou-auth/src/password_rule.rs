//! OneUptime's rule for a new password, as the Node release checks one
//! (`Common/Types/Password.ts`): 15 to 100 characters, and not
//! predictable. A sign-up asks it of its form once it knows sign-up is
//! open (`Authentication.ts`); the setup asks it of the first admin's
//! configured password.

use ou_config::js;
use regex_automata::meta::Regex;
use serde_json::Value;
use std::sync::OnceLock;

/// The shortest password (`MINIMUM_PASSWORD_LENGTH`).
pub const MINIMUM_PASSWORD_LENGTH: usize = 15;

/// The longest password (`MAXIMUM_PASSWORD_LENGTH`).
pub const MAXIMUM_PASSWORD_LENGTH: usize = 100;

/// Passwords nobody should use, digits after them aside (`COMMON_PASSWORDS`).
const COMMON_PASSWORDS: [&str; 7] = [
    "password",
    "oneuptime",
    "letmein",
    "iloveyou",
    "welcome",
    "admin",
    "changeme",
];

/// Runs of keys a password made of is predictable.
const SEQUENCES: [&str; 3] = [
    "0123456789",
    "abcdefghijklmnopqrstuvwxyz",
    "qwertyuiopasdfghjklzxcvbnm",
];

/// The longest run a password repeats to be predictable
/// (`REPEATED_PASSWORD_PATTERN`, `^(.{1,14})\1+$`).
const LONGEST_REPEATED_RUN: usize = 14;

/// What the rule does not compare: JavaScript's white space, punctuation,
/// and currency, math and modifier symbols (`[\s\p{P}\p{Sc}\p{Sm}\p{Sk}]`).
const SEPARATORS: &str = r"[\t\n\x0B\x0C\r \x{A0}\x{1680}\x{2000}-\x{200A}\x{2028}\x{2029}\x{202F}\x{205F}\x{3000}\x{FEFF}\p{P}\p{Sc}\p{Sm}\p{Sk}]";

/// The type a client's model form wraps a password in (`ObjectType.HashedString`).
const HASHED_STRING: &str = "HashedString";

/// Why a password breaks the rule (`PASSWORD_RULE_MESSAGES`).
pub mod messages {
    /// `required`.
    pub const REQUIRED: &str = "Password is required.";
    /// `notText`.
    pub const NOT_TEXT: &str = "Password must be a string.";
    /// `blank`.
    pub const BLANK: &str = "Password cannot be blank.";
    /// `tooShort`.
    pub const TOO_SHORT: &str = "Password must be at least 15 characters.";
    /// `tooLong`.
    pub const TOO_LONG: &str = "Password cannot be more than 100 characters.";
    /// `predictable`.
    pub const PREDICTABLE: &str = "Choose a less predictable password. Try a few unrelated words.";
}

/// `SEPARATORS`, compiled the first time it is used.
fn separators() -> Option<&'static Regex> {
    static COMPILED: OnceLock<Option<Regex>> = OnceLock::new();
    COMPILED
        .get_or_init(|| Regex::new(SEPARATORS).ok())
        .as_ref()
}

/// `text` without what `pattern` matches (`text.replace(pattern, "")`).
fn remove_matches(text: &str, pattern: &Regex) -> String {
    let mut kept = String::with_capacity(text.len());
    let mut last = 0;
    for found in pattern.find_iter(text) {
        kept.push_str(&text[last..found.start()]);
        last = found.end();
    }
    kept.push_str(&text[last..]);
    kept
}

/// `password` without white space, punctuation and symbols, in lower case:
/// what the rule compares (`isPredictablePassword`). A password of nothing
/// else is compared without its white space alone.
fn comparable(password: &str) -> String {
    let lower = password.to_lowercase();
    // `SEPARATORS` always compiles.
    let stripped = separators()
        .map(|pattern| remove_matches(&lower, pattern))
        .unwrap_or_default();
    if stripped.is_empty() {
        lower.chars().filter(|ch| !js::is_whitespace(*ch)).collect()
    } else {
        stripped
    }
}

/// Whether `text` is a run of at most 14 characters, repeated
/// (`^(.{1,14})\1+$`).
fn is_repeated_run(text: &str) -> bool {
    let chars: Vec<char> = text.chars().collect();
    (1..=LONGEST_REPEATED_RUN.min(chars.len() / 2)).any(|run| {
        chars.len().is_multiple_of(run)
            && chars
                .iter()
                .enumerate()
                .all(|(index, ch)| *ch == chars[index % run])
    })
}

/// Whether `text`, its last digits aside, is a common password.
fn is_common(text: &str) -> bool {
    let without_digits = text.trim_end_matches(|ch: char| ch.is_ascii_digit());
    COMMON_PASSWORDS.contains(&without_digits)
}

/// Whether `text` is part of a run of keys, forward or backward.
fn is_sequence(text: &str) -> bool {
    SEQUENCES.iter().any(|sequence| {
        let backward: String = sequence.chars().rev().collect();
        sequence.repeat(10).contains(text) || backward.repeat(10).contains(text)
    })
}

/// Whether `password` is predictable (`isPredictablePassword`).
pub fn is_predictable_password(password: &str) -> bool {
    if js::trim(password).is_empty() {
        return true;
    }
    let comparable = comparable(password);
    is_repeated_run(&comparable) || is_common(&comparable) || is_sequence(&comparable)
}

/// Why `password` breaks the rule, or none (`getPasswordValidationError`).
/// Its characters are counted as a person counts them, an emoji once, and
/// it is never trimmed: a password is kept exactly as it was typed.
pub fn password_validation_error(password: &str) -> Option<&'static str> {
    if password.is_empty() {
        return Some(messages::REQUIRED);
    }
    if js::trim(password).is_empty() {
        return Some(messages::BLANK);
    }
    let length = password.chars().count();
    if length < MINIMUM_PASSWORD_LENGTH {
        return Some(messages::TOO_SHORT);
    }
    if length > MAXIMUM_PASSWORD_LENGTH {
        return Some(messages::TOO_LONG);
    }
    is_predictable_password(password).then_some(messages::PREDICTABLE)
}

/// Why the password a form's field holds breaks the rule, or none, read as
/// Node's sign-up reads it: a `HashedString`'s value, else the field
/// itself. No value is "required"; a value that is not text, a number or a
/// list say, is "must be a string".
pub fn supplied_password_error(field: &Value) -> Option<&'static str> {
    let password = match field {
        Value::Object(envelope)
            if envelope.get("_type").and_then(Value::as_str) == Some(HASHED_STRING) =>
        {
            envelope.get("value").unwrap_or(&Value::Null)
        }
        other => other,
    };
    match password {
        Value::Null => Some(messages::REQUIRED),
        Value::String(text) => password_validation_error(text),
        _ => Some(messages::NOT_TEXT),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn passwords_are_checked_as_the_node_release_checks_them() {
        assert_eq!(password_validation_error(""), Some(messages::REQUIRED));
        assert_eq!(
            password_validation_error(" \u{feff} "),
            Some(messages::BLANK)
        );
        assert_eq!(
            password_validation_error("short one"),
            Some(messages::TOO_SHORT)
        );
        assert_eq!(
            password_validation_error(&"long words ".repeat(10)),
            Some(messages::TOO_LONG)
        );
        // Characters, not UTF-16 units, are counted.
        assert_eq!(
            password_validation_error(&"😀".repeat(14)),
            Some(messages::TOO_SHORT)
        );
        assert_eq!(
            password_validation_error("fixture admin pass phrase with words"),
            None
        );
        for predictable in [
            "Password123456789",
            "p.a.s.s.w.o.r.d.2024!",
            "abcabcabcabcabcabc",
            "0123456789012345",
            "zyxwvutsrqponmlkji",
            "qwertyuiopasdfgh",
            "!!!!!!!!!!!!!!!!",
            "Admin 2024 2025 2026",
        ] {
            assert_eq!(
                password_validation_error(predictable),
                Some(messages::PREDICTABLE),
                "{predictable}"
            );
        }
    }

    #[test]
    fn the_rule_compares_letters_and_digits_only() {
        assert_eq!(comparable("Pass-Word 1!"), "password1");
        // Nothing but symbols: the symbols, without white space.
        assert_eq!(comparable("$ + $"), "$+$");
        assert_eq!(password_validation_error("$ + $ + $ + $ + $ + $"), None);
        assert!(is_predictable_password("   "));
        assert!(is_repeated_run("abab"));
        assert!(!is_repeated_run("abcab"));
        assert!(!is_repeated_run("a"));
        assert!(!is_repeated_run(&format!(
            "{}x{}x",
            "y".repeat(14),
            "y".repeat(14)
        )));
    }

    /// What Node's `getPasswordValidationError` gives each field, as its
    /// sign-up hands it over.
    #[test]
    fn a_fields_password_is_read_as_node_s_sign_up_reads_it() {
        let hashed = |value: Value| json!({ "_type": HASHED_STRING, "value": value });
        for (field, refusal) in [
            (Value::Null, Some(messages::REQUIRED)),
            (json!(""), Some(messages::REQUIRED)),
            (json!({ "_type": HASHED_STRING }), Some(messages::REQUIRED)),
            (hashed(Value::Null), Some(messages::REQUIRED)),
            (hashed(json!("sample")), Some(messages::TOO_SHORT)),
            (
                hashed(json!(123_456_789_012_345_u64)),
                Some(messages::NOT_TEXT),
            ),
            (json!(123_456_789_012_345_u64), Some(messages::NOT_TEXT)),
            (json!(true), Some(messages::NOT_TEXT)),
            (json!(["violet river lantern"]), Some(messages::NOT_TEXT)),
            (
                json!({ "_type": "Email", "value": "violet river lantern" }),
                Some(messages::NOT_TEXT),
            ),
            (json!("PasswordPassword"), Some(messages::PREDICTABLE)),
            (json!(" violet river lantern "), None),
            (hashed(json!("violet river lantern")), None),
        ] {
            assert_eq!(supplied_password_error(&field), refusal, "{field}");
        }
    }
}
