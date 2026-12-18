//! One pull request, reviewed because someone asked in Code (Node's `ProductionReviewAsk`): the
//! words its route answers with, and the pull request's number as a person gives it
//! (`ProductionReviewUtil.readPullRequestNumber`).
//!
//! Asking for the review itself is not ported yet: the routes say so
//! ([`PRODUCTION_REVIEWS_NOT_SERVED_MESSAGE`], #14464).

use ou_code_host::kind::CodeRepositoryType;
use serde_json::Value;

/// What a request for a production review is answered with while this server does not review
/// pull requests (#14464).
pub const PRODUCTION_REVIEWS_NOT_SERVED_MESSAGE: &str =
    "Production reviews of pull requests are not served by this OneUptime server yet.";

/// A Git server has no pull requests for a review to read
/// (`PRODUCTION_REVIEW_NO_PULL_REQUESTS_MESSAGE`).
pub const PRODUCTION_REVIEW_NO_PULL_REQUESTS_MESSAGE: &str = "A Git server has no pull requests for OneUptime to review. Production reviews work in GitHub, GitLab, Forgejo and Gitea repositories.";

/// The most digits of a pull request's number a person may give: 1 to 999,999,999
/// (`maxPullRequestNumberDigits`).
pub const MAX_PULL_REQUEST_NUMBER_DIGITS: usize = 9;

/// The marks a pull request's number may be written after: `#12`, GitLab's `!12`, and the
/// full-width `＃` and `！` a Japanese or Chinese input method may type
/// (`PULL_REQUEST_NUMBER_MARKS`).
pub const PULL_REQUEST_NUMBER_MARKS: [char; 4] = ['#', '!', '\u{FF03}', '\u{FF01}'];

/// The largest whole number JavaScript holds exactly (`Number.MAX_SAFE_INTEGER`).
const MAX_SAFE_INTEGER: u64 = (1 << 53) - 1;

/// A pull request as its host writes it: GitLab's `!12`, everyone else's `#12`
/// (`getPullRequestLabel`).
pub fn pull_request_label(provider: CodeRepositoryType, number: u64) -> String {
    let mark = if provider == CodeRepositoryType::GitLab {
        '!'
    } else {
        '#'
    };
    format!("{mark}{number}")
}

/// What a number that is none says, in the host's words (`getPullRequestNumberRefusedMessage`).
pub fn pull_request_number_refused_message(provider: CodeRepositoryType) -> String {
    format!(
        "Enter the number of a {}, such as {}.",
        provider.pull_request_term(),
        pull_request_label(provider, 12)
    )
}

/// One character's digit, 0 to 9: a Latin one, a Persian one (U+06F0 to U+06F9), an
/// Arabic-Indic one (U+0660 to U+0669) or a full-width one (U+FF10 to U+FF19) (`readDigit`).
fn read_digit(character: char) -> Option<u32> {
    [0x30, 0x06F0, 0x0660, 0xFF10].into_iter().find_map(|zero| {
        u32::from(character)
            .checked_sub(zero)
            .filter(|digit| *digit <= 9)
    })
}

/// A pull request's number as a person gives it - `12`, `"12"`, `"#12"`, or GitLab's `"!12"` -
/// or none for anything else: a whole number from 1 up, of at most
/// [`MAX_PULL_REQUEST_NUMBER_DIGITS`] digits, which may be Persian, Arabic-Indic or full-width
/// ones (`readPullRequestNumber`). Read character by character, never with a pattern.
pub fn read_pull_request_number(raw: Option<&Value>) -> Option<u64> {
    let text = match raw? {
        Value::Number(number) => {
            return number
                .as_u64()
                .filter(|number| (1..=MAX_SAFE_INTEGER).contains(number))
                .or_else(|| {
                    // A whole number written as one with a fraction of zero (`12.0`).
                    number
                        .as_f64()
                        .filter(|value| value.fract() == 0.0 && *value >= 1.0)
                        .filter(|value| *value <= MAX_SAFE_INTEGER as f64)
                        .map(|value| value as u64)
                });
        }
        Value::String(text) => text.trim(),
        _ => return None,
    };
    let text = match text.strip_prefix(PULL_REQUEST_NUMBER_MARKS) {
        Some(rest) => rest.trim(),
        None => text,
    };
    // JavaScript's length: UTF-16 units.
    let length = text.encode_utf16().count();
    if length == 0 || length > MAX_PULL_REQUEST_NUMBER_DIGITS {
        return None;
    }
    let mut number: u64 = 0;
    for character in text.chars() {
        number = number * 10 + u64::from(read_digit(character)?);
    }
    (number > 0).then_some(number)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_pull_requests_number_is_read_as_a_person_gives_it() {
        for (raw, number) in [
            (json!(12), Some(12)),
            (json!(12.0), Some(12)),
            (json!("12"), Some(12)),
            (json!(" #12 "), Some(12)),
            (json!("!12"), Some(12)),
            (json!("# 12"), Some(12)),
            (json!("۱۲"), Some(12)),
            (json!("٤٢"), Some(42)),
            (json!("＃１２"), Some(12)),
            (json!("！７"), Some(7)),
            (json!("999999999"), Some(999_999_999)),
            (json!("1000000000"), None),
            (json!("0"), None),
            (json!(0), None),
            (json!(-3), None),
            (json!(1.5), None),
            (json!("12a"), None),
            (json!("1 2"), None),
            (json!("##12"), None),
            (json!(""), None),
            (json!("#"), None),
            (json!(true), None),
            (json!(null), None),
            (json!(9_007_199_254_740_992_u64), None),
        ] {
            assert_eq!(read_pull_request_number(Some(&raw)), number, "{raw}");
        }
        assert_eq!(read_pull_request_number(None), None);
    }

    #[test]
    fn a_number_that_is_none_is_refused_in_the_hosts_words() {
        assert_eq!(
            pull_request_number_refused_message(CodeRepositoryType::GitHub),
            "Enter the number of a pull request, such as #12."
        );
        assert_eq!(
            pull_request_number_refused_message(CodeRepositoryType::GitLab),
            "Enter the number of a merge request, such as !12."
        );
        assert_eq!(pull_request_label(CodeRepositoryType::Forgejo, 7), "#7");
    }
}
