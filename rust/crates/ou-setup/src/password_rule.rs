//! OneUptime's password rule, as the Node release checks a password before
//! it makes an account with it (`Types/Password.ts`): 15 to 100
//! characters, and not predictable.

use crate::{regex, Pattern, JS_SPACE};
use ou_config::js;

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

static SEPARATORS: Pattern = Pattern::new();

/// Why a password breaks the rule (`PASSWORD_RULE_MESSAGES`).
pub mod messages {
    /// `required`.
    pub const REQUIRED: &str = "Password is required.";
    /// `blank`.
    pub const BLANK: &str = "Password cannot be blank.";
    /// `tooShort`.
    pub const TOO_SHORT: &str = "Password must be at least 15 characters.";
    /// `tooLong`.
    pub const TOO_LONG: &str = "Password cannot be more than 100 characters.";
    /// `predictable`.
    pub const PREDICTABLE: &str = "Choose a less predictable password. Try a few unrelated words.";
}

/// `text` without white space, punctuation and symbols, in lower case:
/// what the rule compares (`isPredictablePassword`).
fn comparable(password: &str) -> String {
    let lower = password.to_lowercase();
    let stripped = regex(
        &SEPARATORS,
        &format!(r"[{JS_SPACE}\p{{P}}\p{{Sc}}\p{{Sm}}\p{{Sk}}]"),
    )
    .map_or(lower.clone(), |pattern| {
        crate::remove_matches(&lower, pattern)
    });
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

#[cfg(test)]
mod tests {
    use super::*;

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
}
