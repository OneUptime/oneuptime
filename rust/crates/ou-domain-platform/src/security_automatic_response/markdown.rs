//! What a case's timeline says of an automatic response, and what a policy's record says of why
//! it left an address alone (Node's `Utils/SecurityAutomaticResponse/SecurityAutomaticResponseMarkdown.ts`):
//! English, as the timeline's other lines are, each naming the address as code and the policy by
//! its name.
//!
//! "OneUptime challenged `35.205.11.131` at Cloudflare for 1 hour (Scanners policy), 41 seconds
//! after its first request."

use super::policy::{BlockDuration, ACTION_CHALLENGE};
use super::signed_in::SignedInUser;
use crate::security_data_hooks::security_block_rules::describe_length;
use chrono::{DateTime, Duration, Utc};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};

/// The space that keeps a figure on the line of its unit.
const NO_BREAK_SPACE: &str = "\u{a0}";

fn md(literals: &[&str], values: &[MarkdownArg<'_>]) -> MarkdownText {
    FeedMarkdown::template(literals, values)
}

fn empty() -> MarkdownText {
    md(&[""], &[])
}

/// "a", "a and b", "a, b and c" (`joinNames`).
pub fn join_names(names: &[String]) -> String {
    let kept: Vec<&str> = names
        .iter()
        .map(|name| name.trim())
        .filter(|name| !name.is_empty())
        .collect();
    match kept.split_last() {
        None => String::new(),
        Some((last, [])) => (*last).to_string(),
        Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
    }
}

/// How long a block of a policy lasts: "1 hour", "24 hours", "7 days"
/// (`describeAutomaticBlockLength`).
pub fn describe_block_length(duration: BlockDuration) -> String {
    match duration.in_ms() {
        None => "until someone lifts it".to_string(),
        Some(ms) => {
            let from = DateTime::<Utc>::UNIX_EPOCH;
            describe_length(from, Some(from + Duration::milliseconds(ms))).unwrap_or_default()
        }
    }
}

/// How long after the first request: "41 seconds", "3 minutes", "2 hours"
/// (`formatTimeAfterFirstRequest`).
pub fn format_time_after_first_request(seconds: f64) -> String {
    let whole = if seconds.is_finite() {
        js_round(seconds.max(0.0))
    } else {
        0.0
    };
    if whole < 120.0 {
        return if whole == 1.0 {
            format!("1{NO_BREAK_SPACE}second")
        } else {
            format!("{whole}{NO_BREAK_SPACE}seconds")
        };
    }
    let minutes = js_round(whole / 60.0);
    if minutes < 120.0 {
        return format!("{minutes}{NO_BREAK_SPACE}minutes");
    }
    format!("{}{NO_BREAK_SPACE}hours", js_round(minutes / 60.0))
}

/// `Math.round`: halves up.
fn js_round(value: f64) -> f64 {
    (value + 0.5).floor()
}

/// What the ladder climbed on (`describeBlockedBefore`).
fn describe_blocked_before(prior_block_count: i64) -> String {
    if prior_block_count == 1 {
        "it was blocked once before in the last 30 days".to_string()
    } else {
        format!("it was blocked {prior_block_count} times before in the last 30 days")
    }
}

fn verb_of(action: &str) -> &'static str {
    if action == ACTION_CHALLENGE {
        "challenged"
    } else {
        "blocked"
    }
}

/// "1 automatic block", "50 automatic blocks" (`describeAutomaticBlockCount`).
pub fn describe_block_count(count: i64) -> String {
    format!(
        "{count} automatic {}",
        if count == 1 { "block" } else { "blocks" }
    )
}

/// Who a signed-in check found, in a sentence (`describeSignedInUserNames`).
pub fn describe_signed_in_user_names(users: &[String]) -> String {
    join_names(users)
}

/// The case's line once a policy's block takes hold: where, for how long, by which policy, and
/// how long after the address's first request (`automaticResponseBlockedMarkdown`).
#[derive(Debug, Clone, Copy)]
pub struct BlockedLine<'a> {
    /// `Block` or `Challenge`.
    pub action: &'a str,
    /// The address.
    pub address: &'a str,
    /// Every destination where it took hold.
    pub enforced_at: &'a [String],
    /// Those of them that cannot challenge, and hold a challenge as a block.
    pub held_as_block_at: &'a [String],
    /// How long it lasts.
    pub duration: BlockDuration,
    /// The policy's name.
    pub policy_name: &'a str,
    /// How long after the address's first request.
    pub seconds_after_first_request: Option<f64>,
    /// How often it was blocked before.
    pub prior_block_count: i64,
}

/// [`BlockedLine`] as the timeline says it.
pub fn blocked_markdown(line: &BlockedLine<'_>) -> MarkdownText {
    let enforced_at = join_names(line.enforced_at);
    let held_as_block_at = if line.action == ACTION_CHALLENGE {
        join_names(line.held_as_block_at)
    } else {
        String::new()
    };
    let place = if enforced_at.is_empty() {
        empty()
    } else {
        md(&[" at ", ""], &[MarkdownArg::Text(&enforced_at)])
    };
    let after = match line.seconds_after_first_request {
        Some(seconds) => {
            let time = format_time_after_first_request(seconds);
            md(
                &[", ", " after its first request"],
                &[MarkdownArg::Text(&time)],
            )
        }
        None => empty(),
    };
    let held_as_block = if held_as_block_at.is_empty() {
        empty()
    } else {
        md(
            &[
                " ",
                " cannot challenge, so it blocks the address there for the same time.",
            ],
            &[MarkdownArg::Text(&held_as_block_at)],
        )
    };
    let ladder = ladder_line(" The block is longer because ", line.prior_block_count);
    let address = FeedMarkdown::code(line.address);
    let length = describe_block_length(line.duration);
    md(
        &[
            "🛡️ OneUptime ",
            " ",
            "",
            " for ",
            " (",
            " policy)",
            ".",
            "",
            "",
        ],
        &[
            MarkdownArg::Text(verb_of(line.action)),
            MarkdownArg::Markdown(&address),
            MarkdownArg::Markdown(&place),
            MarkdownArg::Text(&length),
            MarkdownArg::Text(line.policy_name),
            MarkdownArg::Markdown(&after),
            MarkdownArg::Markdown(&held_as_block),
            MarkdownArg::Markdown(&ladder),
        ],
    )
}

fn ladder_line(lead: &str, prior_block_count: i64) -> MarkdownText {
    if prior_block_count > 0 {
        let before = describe_blocked_before(prior_block_count);
        md(&[lead, "."], &[MarkdownArg::Text(&before)])
    } else {
        empty()
    }
}

/// That a password was guessed from an address, which its block does not wait for what OneUptime
/// cannot tell of it.
pub fn guessed_markdown(
    address: &str,
    policy_name: &str,
    guessed: &[SignedInUser],
) -> MarkdownText {
    let names: Vec<String> = guessed.iter().map(|user| user.name.clone()).collect();
    let names = describe_signed_in_user_names(&names);
    let address = FeedMarkdown::code(address);
    md(
        &[
            "⚠️ A sign-in from ",
            " worked after failed ones: ",
            ". The ",
            " policy acts on the address, though OneUptime could not tell whether a signed-in user used it before. Ask the account's owner whether the sign-in was theirs.",
        ],
        &[
            MarkdownArg::Markdown(&address),
            MarkdownArg::Text(&names),
            MarkdownArg::Text(policy_name),
        ],
    )
}

/// What a policy in its trial run would have done: recorded, and nothing done
/// (`automaticResponseTrialMarkdown`).
pub fn trial_markdown(
    action: &str,
    address: &str,
    duration: BlockDuration,
    policy_name: &str,
    prior_block_count: i64,
) -> MarkdownText {
    let ladder = ladder_line(" For that long because ", prior_block_count);
    let code = FeedMarkdown::code(address);
    let length = describe_block_length(duration);
    md(
        &[
            "🧪 Trial run: the ",
            " policy would have ",
            " ",
            " for ",
            ".",
            " It only records what it would do until it is turned on, so nothing was blocked.",
        ],
        &[
            MarkdownArg::Text(policy_name),
            MarkdownArg::Text(verb_of(action)),
            MarkdownArg::Markdown(&code),
            MarkdownArg::Text(&length),
            MarkdownArg::Markdown(&ladder),
        ],
    )
}

/// Why a policy left an address alone: a guardrail's sentence (`automaticResponseSparedMarkdown`).
pub fn spared_markdown(
    address: &str,
    policy_name: &str,
    detail: &str,
    is_trial_run: bool,
) -> MarkdownText {
    let code = FeedMarkdown::code(address);
    let lead = if is_trial_run {
        md(
            &["🧪 Trial run: the ", " policy would have left ", " alone."],
            &[MarkdownArg::Text(policy_name), MarkdownArg::Markdown(&code)],
        )
    } else {
        md(
            &["🛡️ The ", " policy left ", " alone."],
            &[MarkdownArg::Text(policy_name), MarkdownArg::Markdown(&code)],
        )
    };
    md(
        &["", " ", ""],
        &[MarkdownArg::Markdown(&lead), MarkdownArg::Text(detail)],
    )
}

/// The hourly limit reached: the policy stopped, and the security owners were paged
/// (`automaticResponseLimitMarkdown`).
pub fn limit_markdown(
    action: &str,
    address: &str,
    policy_name: &str,
    limit: i64,
    (was_paged, is_trial_run): (bool, bool),
) -> MarkdownText {
    let code = FeedMarkdown::code(address);
    let count = describe_block_count(limit);
    if is_trial_run {
        return md(
            &[
                "🧪 Trial run: the ",
                " policy would not have ",
                " ",
                ": it would have reached your project's limit of ",
                " an hour, and paged your security owners.",
            ],
            &[
                MarkdownArg::Text(policy_name),
                MarkdownArg::Text(verb_of(action)),
                MarkdownArg::Markdown(&code),
                MarkdownArg::Text(&count),
            ],
        );
    }
    let paged = if was_paged {
        md(
            &[" Your security owners were paged: an attack this large needs a person."],
            &[],
        )
    } else {
        md(
            &[" OneUptime could not page your security owners: make sure the project has a Security Admin or a Project Owner who can be paged."],
            &[],
        )
    };
    let verb = if action == ACTION_CHALLENGE {
        "challenge"
    } else {
        "block"
    };
    md(
        &[
            "⚠️ The ",
            " policy did not ",
            " ",
            ": your automatic response policies reached your project's limit of ",
            " an hour, so they stopped.",
            "",
        ],
        &[
            MarkdownArg::Text(policy_name),
            MarkdownArg::Text(verb),
            MarkdownArg::Markdown(&code),
            MarkdownArg::Text(&count),
            MarkdownArg::Markdown(&paged),
        ],
    )
}

/// What the page at the hourly limit tells the security owners, as its alert's description
/// (`SecurityAutomaticResponse.pageAtLimit`'s `descriptionInMarkdown`): the policies stopped, and
/// which policy left which address alone. A policy's name is a person's to write: placed as
/// text, never as Markdown.
pub fn limit_page_description_markdown(
    policy_name: &str,
    address: &str,
    limit: i64,
) -> MarkdownText {
    let count = describe_block_count(limit);
    let code = FeedMarkdown::code(address);
    let stopped = md(
        &[
            "Your automatic response policies reached your project's limit of ",
            " an hour, so they stopped blocking. An attack this large needs a person.",
        ],
        &[MarkdownArg::Text(&count)],
    );
    let left_alone = md(
        &[
            "The ",
            " policy did not act on ",
            ". Open Security Events -> Playbooks -> Automatic Response to see what the policies did, or to change the limit under More settings, and the case to block addresses by hand.",
        ],
        &[MarkdownArg::Text(policy_name), MarkdownArg::Markdown(&code)],
    );
    FeedMarkdown::join(
        &[
            MarkdownArg::Markdown(&stopped),
            MarkdownArg::Markdown(&left_alone),
        ],
        "\n\n",
    )
}

/// A block lifted on doubt: a signed-in user was seen from the address
/// (`automaticResponseLiftedOnDoubtMarkdown`).
pub fn lifted_on_doubt_markdown(
    address: &str,
    policy_name: &str,
    users: &[String],
    is_anybody_emailed: bool,
) -> MarkdownText {
    let emailed = if is_anybody_emailed {
        md(&[" Your security owners are being emailed."], &[])
    } else {
        empty()
    };
    let names = join_names(users);
    let names = if names.is_empty() {
        "a signed-in user".to_string()
    } else {
        names
    };
    let code = FeedMarkdown::code(address);
    md(
        &[
            "↩️ The ",
            " policy lifted its block of ",
            ": a signed-in user was seen from it since (",
            ").",
            "",
        ],
        &[
            MarkdownArg::Text(policy_name),
            MarkdownArg::Markdown(&code),
            MarkdownArg::Text(&names),
            MarkdownArg::Markdown(&emailed),
        ],
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_page_at_the_limit_says_what_stopped_and_names_the_policy_as_text() {
        assert_eq!(
            limit_page_description_markdown("Password *Guessing*", "35.205.11.131", 1).as_str(),
            "Your automatic response policies reached your project's limit of 1 automatic block an hour, so they stopped blocking. An attack this large needs a person.\n\nThe Password \\*Guessing\\* policy did not act on `35.205.11.131`. Open Security Events -> Playbooks -> Automatic Response to see what the policies did, or to change the limit under More settings, and the case to block addresses by hand."
        );
    }

    #[test]
    fn a_time_after_the_first_request_is_said_in_seconds_minutes_then_hours() {
        assert_eq!(format_time_after_first_request(0.4), "0\u{a0}seconds");
        assert_eq!(format_time_after_first_request(1.0), "1\u{a0}second");
        assert_eq!(format_time_after_first_request(41.0), "41\u{a0}seconds");
        assert_eq!(format_time_after_first_request(150.0), "3\u{a0}minutes");
        assert_eq!(format_time_after_first_request(7200.0), "2\u{a0}hours");
        assert_eq!(format_time_after_first_request(f64::NAN), "0\u{a0}seconds");
    }

    #[test]
    fn the_timeline_says_what_a_policy_did_or_would_have_done() {
        let line = blocked_markdown(&BlockedLine {
            action: "Challenge",
            address: "35.205.11.131",
            enforced_at: &["Cloudflare".to_string(), "AWS WAF (prod)".to_string()],
            held_as_block_at: &["AWS WAF (prod)".to_string()],
            duration: BlockDuration::OneHour,
            policy_name: "Scanners",
            seconds_after_first_request: Some(41.0),
            prior_block_count: 0,
        });
        assert_eq!(
            line.as_str(),
            "🛡️ OneUptime challenged `35.205.11.131` at Cloudflare and AWS WAF (prod) for 1 hour (Scanners policy), 41\u{a0}seconds after its first request. AWS WAF (prod) cannot challenge, so it blocks the address there for the same time."
        );
        assert_eq!(
            trial_markdown("Block", "35.205.11.131", BlockDuration::OneDay, "Password Guessing", 1).as_str(),
            "🧪 Trial run: the Password Guessing policy would have blocked `35.205.11.131` for 24 hours. For that long because it was blocked once before in the last 30 days. It only records what it would do until it is turned on, so nothing was blocked."
        );
        assert_eq!(
            spared_markdown("35.205.11.131", "Scanners", "Why.", false).as_str(),
            "🛡️ The Scanners policy left `35.205.11.131` alone. Why."
        );
        assert_eq!(
            limit_markdown("Block", "35.205.11.131", "Scanners", 50, (true, false)).as_str(),
            "⚠️ The Scanners policy did not block `35.205.11.131`: your automatic response policies reached your project's limit of 50 automatic blocks an hour, so they stopped. Your security owners were paged: an attack this large needs a person."
        );
        assert_eq!(
            limit_markdown("Challenge", "35.205.11.131", "Scanners", 1, (false, false)).as_str(),
            "⚠️ The Scanners policy did not challenge `35.205.11.131`: your automatic response policies reached your project's limit of 1 automatic block an hour, so they stopped. OneUptime could not page your security owners: make sure the project has a Security Admin or a Project Owner who can be paged."
        );
        assert_eq!(
            limit_markdown("Challenge", "35.205.11.131", "Scanners", 50, (false, true)).as_str(),
            "🧪 Trial run: the Scanners policy would not have challenged `35.205.11.131`: it would have reached your project's limit of 50 automatic blocks an hour, and paged your security owners."
        );
        assert_eq!(
            limit_markdown("Block", "35.205.11.131", "Scanners", 50, (true, true)).as_str(),
            "🧪 Trial run: the Scanners policy would not have blocked `35.205.11.131`: it would have reached your project's limit of 50 automatic blocks an hour, and paged your security owners."
        );
        assert_eq!(
            join_names(&[
                "a".to_string(),
                " ".to_string(),
                "b".to_string(),
                "c".to_string()
            ]),
            "a, b and c"
        );
    }
}
