//! The credentials in an address: the password of `scheme://user:password@host`, and its user
//! where that is the credential itself (`https://TOKEN@host/...`). A plain user name stays.

use crate::generic::{char_at, is_path_word, run_end, REDACTED_MARKER};
use crate::js;

/// What the tokens of code hosts, chat, registries and payment services begin with.
const TOKEN_PREFIXES: [&str; 28] = [
    "ghp_",
    "gho_",
    "ghu_",
    "ghs_",
    "ghr_",
    "github_pat_",
    "glpat-",
    "gldt-",
    "glrt-",
    "glcbt-",
    "glptt-",
    "gloas-",
    "xoxb-",
    "xoxp-",
    "xoxa-",
    "xoxr-",
    "xoxs-",
    "npm_",
    "pypi-",
    "dckr_pat_",
    "sk_live_",
    "sk_test_",
    "rk_live_",
    "rk_test_",
    "dop_v1_",
    "ATBB",
    "ATATT",
    "ATCTT",
];

/// How much follows such a prefix, at least, in a token.
const TOKEN_BODY_MIN: usize = 8;

/// From how many characters that are no words on a user reads like a token.
const TOKEN_MIN: usize = 16;

/// The user name Google's registries ask for, beside the token as the password.
const REGISTRY_USER: &str = "oauth2accesstoken";

fn is_user_char(c: char) -> bool {
    !(js::is_space(c) || matches!(c, '/' | ':' | '@' | '"' | '\''))
}

fn is_password_char(c: char) -> bool {
    !(js::is_space(c) || matches!(c, '/' | '@' | '"' | '\''))
}

/// Whether the text before byte `at` ends with `\b[a-z][a-z0-9+.-]*` (case-insensitive): a URL
/// scheme.
fn ends_with_scheme(text: &str, at: usize) -> bool {
    let head = text.get(..at).unwrap_or_default();
    let mut chars = head.char_indices().rev().peekable();
    while let Some((position, c)) = chars.next() {
        if !(c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-')) {
            return false;
        }
        if c.is_ascii_alphabetic() {
            let before = head.get(..position).and_then(|h| h.chars().next_back());
            if before.is_none_or(|b| !js::is_word(b)) {
                return true;
            }
        }
        if chars.peek().is_none() {
            return false;
        }
    }
    false
}

/// `scheme://user:password@host` with the password masked, and the user of any address where it
/// reads like a token.
pub(crate) fn mask_url_credentials(text: &str) -> (String, usize) {
    let mut out = String::with_capacity(text.len());
    let mut count = 0;
    let mut last = 0;
    let mut search = 0;
    while let Some(found) = text.get(search..).and_then(|rest| rest.find("://")) {
        let start = search + found;
        search = start + 1;
        if !ends_with_scheme(text, start) {
            continue;
        }
        let user_start = start + 3;
        let user_end = run_end(text, user_start, is_user_char);
        let password_end = (char_at(text, user_end) == Some(':'))
            .then(|| run_end(text, user_end + 1, is_password_char));
        let end = password_end.unwrap_or(user_end);
        if char_at(text, end) != Some('@') {
            continue;
        }
        let user = text.get(user_start..user_end).unwrap_or_default();
        let password = password_end
            .and_then(|end| text.get(user_end + 1..end))
            .unwrap_or_default();
        // A host ends at `?`, `#` and `\`: an `@` behind them names no user.
        let hides_user = !user.contains(['?', '#', '\\']) && reads_like_a_token(user);
        let hides_password = !password.is_empty();
        if !hides_user && !hides_password {
            continue;
        }
        out.push_str(text.get(last..user_start).unwrap_or_default());
        out.push_str(if hides_user { REDACTED_MARKER } else { user });
        if password_end.is_some() {
            out.push(':');
        }
        if hides_password {
            out.push_str(REDACTED_MARKER);
        }
        count += usize::from(hides_user) + usize::from(hides_password);
        last = end;
        search = end;
    }
    out.push_str(text.get(last..).unwrap_or_default());
    (out, count)
}

/// Whether the user part of an address, or of `user:password`, reads like a token and not like
/// a name: by its beginning, or because so much of it is no word.
pub(crate) fn reads_like_a_token(user: &str) -> bool {
    let begins_like_one = TOKEN_PREFIXES.iter().any(|prefix| {
        user.strip_prefix(prefix)
            .is_some_and(|body| body.len() >= TOKEN_BODY_MIN)
    });
    begins_like_one || (user != REGISTRY_USER && characters_of_no_word(user) >= TOKEN_MIN)
}

/// How many characters of `user` stand in parts that are no word: neither letters and then
/// digits (`deploy`, `AppUser2`) nor capitals (`DB_USER`). An escape (`%40`) parts two words, as
/// a dash does.
fn characters_of_no_word(user: &str) -> usize {
    user.split('%')
        .enumerate()
        .flat_map(|(index, piece)| {
            let is_escape = index > 0
                && piece
                    .get(..2)
                    .is_some_and(|hex| hex.bytes().all(|b| b.is_ascii_hexdigit()));
            let piece = if is_escape {
                piece.get(2..).unwrap_or_default()
            } else {
                piece
            };
            piece.split(|c: char| !c.is_ascii_alphanumeric())
        })
        .filter(|part| !is_path_word(part) && !is_in_capitals(part))
        .map(str::len)
        .sum()
}

fn is_in_capitals(part: &str) -> bool {
    part.trim_end_matches(|c: char| c.is_ascii_digit())
        .bytes()
        .all(|b| b.is_ascii_uppercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A token as a code host writes one, put together here so that no file holds one.
    fn token(prefix: &str) -> String {
        format!("{prefix}{}", "a1B2c3D4e5F6".repeat(3))
    }

    #[test]
    fn a_user_that_reads_like_a_token_is_masked_and_a_name_is_not() {
        let hex = "9f86d081884c7d65".repeat(2);
        for user in [
            token("ghp_"),
            token("glpat-"),
            token("dckr_pat_"),
            token(""),
            hex,
            "0b1c2d3e-4f5a-4b6c-8d7e-9f0a1b2c3d4e".to_string(),
        ] {
            assert!(reads_like_a_token(&user), "{user}");
            assert_eq!(
                mask_url_credentials(&format!("cloning https://{user}@git.example.com/shop.git")),
                (
                    "cloning https://[redacted]@git.example.com/shop.git".to_string(),
                    1
                )
            );
        }
        for user in [
            "",
            "git",
            "deploy-user-01",
            "svc.backup.production.2",
            "john.doe%40subsidiary.example.com",
            "DATABASE_BACKUP_USERNAME",
            "MyServiceAccount01",
            "alice-at-123456789012",
            "x-access-token",
            "oauth2accesstoken",
            "[redacted]",
        ] {
            assert!(!reads_like_a_token(user), "{user}");
            let address = format!("ssh://{user}@git.example.com/shop.git");
            assert_eq!(mask_url_credentials(&address), (address.clone(), 0));
        }
    }

    #[test]
    fn a_password_is_masked_beside_its_user() {
        let user = token("ghp_");
        for (address, masked, count) in [
            (
                "postgres://app:hunter2@db/shop".to_string(),
                "postgres://app:[redacted]@db/shop",
                1,
            ),
            (
                format!("https://{user}:x-oauth-basic@git.example.com/shop"),
                "https://[redacted]:[redacted]@git.example.com/shop",
                2,
            ),
            (
                format!("https://{user}:@git.example.com/shop"),
                "https://[redacted]:@git.example.com/shop",
                1,
            ),
            (
                "redis://:hunter2@cache/0".to_string(),
                "redis://:[redacted]@cache/0",
                1,
            ),
        ] {
            assert_eq!(
                mask_url_credentials(&address),
                (masked.to_string(), count),
                "{masked}"
            );
        }
        // No user: an address that is a value of another's query.
        let mail = format!("https://shop.example.com?to={user}@example.com");
        assert_eq!(mask_url_credentials(&mail), (mail.clone(), 0));
        assert_eq!(
            mask_url_credentials("http://db:5432/shop"),
            ("http://db:5432/shop".to_string(), 0)
        );
    }
}
