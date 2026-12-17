//! What a write GitHub did not take means for writing it again (Node's
//! `GitHubWriteFailure`): whether GitHub refuses the same write every time, what it said,
//! and the earliest it asked to be tried again.

use chrono::{DateTime, Duration, Utc};

use super::app::replies::{GitHubRefusal, ReplyError};

/// The longest a rate limit's reset holds a retry back: GitHub's primary limit resets
/// within the hour, and a header naming a later time is not believed past it.
pub const LONGEST_RATE_LIMIT_WAIT_IN_MINUTES: i64 = 60;

/// What a failed write means for writing it again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WriteFailureVerdict {
    /// GitHub refuses this write for good: trying it again cannot change that.
    pub is_permanent: bool,
    /// What GitHub answered, or what failed on the way, for a log line.
    pub reason: String,
    /// The earliest GitHub asked to be tried again, when it asked (a rate limit).
    pub retry_not_before: Option<DateTime<Utc>>,
}

/// Whether `text` holds `word`, whatever its case.
fn says(text: &str, word: &str) -> bool {
    text.to_lowercase().contains(word)
}

/// A 403 GitHub explains as lasting: the repository archived (read-only), the
/// conversation locked, or the App without the permission the write needs ("Resource not
/// accessible by integration"). Any other 403 - a rate limit above all - passes.
fn is_lasting_forbidden(message: &str) -> bool {
    ["archived", "locked", "not accessible by integration"]
        .iter()
        .any(|word| says(message, word))
}

/// Whether a write that failed so is refused for good (`judge`). Lasting: a 404 (the issue,
/// the pull request or the repository is gone, or out of the App's reach), a 410 (deleted,
/// or the repository's issues turned off), a 403 GitHub explains as lasting, a permission
/// the App was never granted (a 422 at the token: "not granted"), an installation
/// uninstalled from GitHub. Anything else - a 5xx, a rate limit, a network failure, a 422
/// GitHub answers to a spammed endpoint - may pass.
pub fn judge(error: &ReplyError, now: DateTime<Utc>) -> WriteFailureVerdict {
    let refusal = match error {
        ReplyError::InstallationNotFound => {
            return WriteFailureVerdict {
                is_permanent: true,
                reason: "the GitHub App installation was uninstalled from GitHub".to_string(),
                retry_not_before: None,
            }
        }
        ReplyError::Failed(reason) => {
            return WriteFailureVerdict {
                is_permanent: false,
                reason: reason.clone(),
                retry_not_before: None,
            }
        }
        ReplyError::Refused(refusal) => refusal,
    };
    let status = refusal.status;
    let message = refusal.message.as_str();
    let reason = error.to_string();
    let retry_not_before = read_retry_not_before(refusal, now);
    let is_rate_limited = status == 429
        || (status == 403 && (retry_not_before.is_some() || says(message, "rate limit")));
    if is_rate_limited {
        return WriteFailureVerdict {
            is_permanent: false,
            reason,
            retry_not_before,
        };
    }
    let is_permanent = status == 404
        || status == 410
        || (status == 403 && is_lasting_forbidden(message))
        || (status == 422 && says(message, "not granted"));
    WriteFailureVerdict {
        is_permanent,
        reason,
        retry_not_before,
    }
}

/// Whether `text` is whole seconds: digits and nothing else.
fn is_whole_seconds(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit())
}

/// The time GitHub asked to be tried again after (`readRetryNotBefore`): `Retry-After`
/// (seconds, or an HTTP date), or, with no request left in the window, the window's reset
/// (`X-RateLimit-Reset`, seconds since the epoch). Never more than
/// [`LONGEST_RATE_LIMIT_WAIT_IN_MINUTES`] ahead, and nothing for a time already past.
pub fn read_retry_not_before(refusal: &GitHubRefusal, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
    let latest = now + Duration::minutes(LONGEST_RATE_LIMIT_WAIT_IN_MINUTES);
    // A wait past the longest believed reads as the longest; so many seconds are cut to
    // one more than it before they are added, which no clock overflows.
    let longest_seconds = LONGEST_RATE_LIMIT_WAIT_IN_MINUTES * 60 + 1;
    let retry_after = refusal
        .retry_after
        .as_deref()
        .filter(|value| !value.is_empty());
    let asked_date = retry_after.and_then(|date| {
        DateTime::parse_from_rfc2822(date)
            .or_else(|_| DateTime::parse_from_rfc3339(date))
            .ok()
            .map(|date| date.with_timezone(&Utc))
    });
    let asked: Option<DateTime<Utc>> =
        if let Some(seconds) = retry_after.filter(|value| is_whole_seconds(value)) {
            let seconds = seconds.parse::<i64>().unwrap_or(longest_seconds);
            Some(now + Duration::seconds(seconds.min(longest_seconds)))
        } else if asked_date.is_some() {
            asked_date
        } else if refusal.rate_limit_remaining.as_deref() == Some("0") {
            refusal
                .rate_limit_reset
                .as_deref()
                .filter(|reset| is_whole_seconds(reset))
                .and_then(|reset| reset.parse::<i64>().ok())
                .and_then(|reset| DateTime::from_timestamp(reset, 0))
        } else {
            None
        };
    let asked = asked.filter(|asked| *asked > now)?;
    Some(asked.min(latest))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now() -> DateTime<Utc> {
        DateTime::from_timestamp(1_800_000_000, 0).unwrap_or_default()
    }

    fn refused(status: u16, message: &str) -> GitHubRefusal {
        GitHubRefusal {
            status,
            message: message.to_string(),
            ..GitHubRefusal::default()
        }
    }

    fn verdict(refusal: GitHubRefusal) -> WriteFailureVerdict {
        judge(&ReplyError::Refused(refusal), now())
    }

    #[test]
    fn a_thread_gone_archived_locked_or_out_of_reach_is_refused_for_good() {
        for (status, message) in [
            (404, "Not Found"),
            (410, "Issues are disabled for this repo"),
            (403, "Repository was archived so is read-only."),
            (403, "Unable to create comment because issue is locked."),
            (403, "Resource not accessible by integration"),
            (
                422,
                "The permissions requested are not granted to this installation.",
            ),
        ] {
            let judged = verdict(refused(status, message));
            assert!(judged.is_permanent, "{status} {message}");
            assert_eq!(
                judged.reason,
                format!("GitHub answered {status}: {message}")
            );
        }
        let uninstalled = judge(&ReplyError::InstallationNotFound, now());
        assert!(uninstalled.is_permanent);
        assert_eq!(
            uninstalled.reason,
            "the GitHub App installation was uninstalled from GitHub"
        );
    }

    #[test]
    fn an_outage_a_rate_limit_or_a_spammed_endpoint_passes() {
        for (status, message) in [
            (500, ""),
            (502, "Bad Gateway"),
            (403, "You have exceeded a secondary rate limit."),
            (403, "This installation has been suspended"),
            (422, "Validation Failed"),
            (401, "Bad credentials"),
        ] {
            assert!(!verdict(refused(status, message)).is_permanent, "{status}");
        }
        assert_eq!(verdict(refused(500, "")).reason, "GitHub answered 500");
        let unreached = judge(&ReplyError::Failed("connection reset".to_string()), now());
        assert!(!unreached.is_permanent);
        assert_eq!(unreached.reason, "connection reset");
    }

    #[test]
    fn a_rate_limit_says_when_to_ask_again_within_the_hour() {
        // A 403 with a time to wait is a rate limit, whatever it says.
        let limited = verdict(GitHubRefusal {
            retry_after: Some("120".to_string()),
            ..refused(403, "archived")
        });
        assert!(!limited.is_permanent);
        assert_eq!(
            limited.retry_not_before,
            Some(now() + Duration::seconds(120))
        );

        let reset = verdict(GitHubRefusal {
            rate_limit_remaining: Some("0".to_string()),
            rate_limit_reset: Some((now().timestamp() + 600).to_string()),
            ..refused(429, "")
        });
        assert_eq!(reset.retry_not_before, Some(now() + Duration::seconds(600)));

        let far = verdict(GitHubRefusal {
            retry_after: Some("99999999999999999999999".to_string()),
            ..refused(429, "")
        });
        assert_eq!(far.retry_not_before, Some(now() + Duration::minutes(60)));

        let dated = verdict(GitHubRefusal {
            retry_after: Some(
                (now() + Duration::seconds(90))
                    .format("%a, %d %b %Y %H:%M:%S GMT")
                    .to_string(),
            ),
            ..refused(429, "")
        });
        assert_eq!(dated.retry_not_before, Some(now() + Duration::seconds(90)));

        // Words that are no time leave the reset to say it, as they do in Node.
        let worded = verdict(GitHubRefusal {
            retry_after: Some("soon".to_string()),
            rate_limit_remaining: Some("0".to_string()),
            rate_limit_reset: Some((now().timestamp() + 300).to_string()),
            ..refused(403, "")
        });
        assert!(!worded.is_permanent);
        assert_eq!(
            worded.retry_not_before,
            Some(now() + Duration::seconds(300))
        );

        // A time already past, a reset with requests left, or words that are no time: none.
        for refusal in [
            GitHubRefusal {
                retry_after: Some("0".to_string()),
                ..refused(429, "")
            },
            GitHubRefusal {
                rate_limit_remaining: Some("12".to_string()),
                rate_limit_reset: Some((now().timestamp() + 600).to_string()),
                ..refused(429, "")
            },
            GitHubRefusal {
                retry_after: Some("soon".to_string()),
                ..refused(429, "")
            },
        ] {
            assert_eq!(verdict(refusal).retry_not_before, None);
        }
    }
}
