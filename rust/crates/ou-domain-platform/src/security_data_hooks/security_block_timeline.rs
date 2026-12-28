//! What a case's timeline says of its blocks, as Node's
//! `Server/Utils/SecurityBlocklist/SecurityBlockTimeline.ts` says it: a block made, lifted,
//! extended, expired, enforced or not applied, as one line naming the value as code and who or
//! what did it, written as OneUptime and never failing what it records. Each line asks for the
//! case's steps to be checked at once (`SecurityCaseStepChecks.requestCheck`).

use super::security_block_rules::{describe_length, is_address_type, Action, Reach, Source};
use super::security_case_feed::{
    create_security_case_feed_item, SecurityCaseFeedItem, EVENT_RESPONSE_ACTION,
};
use super::security_case_step_checks::request_check;
use chrono::{DateTime, Utc};
use ou_db_pg::PgService;
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::js;
use sqlx::PgPool;

/// A block made, or extended (`SecurityBlockTimeline.colors.added`: Red500).
pub const COLOR_ADDED: &str = "#ef4444";

/// A block ended (`colors.ended`: Gray500).
pub const COLOR_ENDED: &str = "#6b7280";

/// A block a destination holds (`colors.enforced`: Green500).
pub const COLOR_ENFORCED: &str = "#22c55e";

/// A block a destination could not take (`colors.notApplied`: Yellow500).
pub const COLOR_NOT_APPLIED: &str = "#ffbf53";

/// Markdown of `literals` with `values` between them (Node's `mdText`).
fn md(literals: &[&str], values: &[MarkdownArg<'_>]) -> MarkdownText {
    FeedMarkdown::template(literals, values)
}

/// Nothing (`FeedMarkdown.empty()`).
fn empty() -> MarkdownText {
    md(&[""], &[])
}

/// Who made a block, as a sentence starts with it when no person did: an automatic response
/// policy by its name when it is known (`madeBy`).
fn made_by(source: Source, policy_name: Option<&str>) -> MarkdownText {
    match source {
        Source::Playbook => md(&["A playbook"], &[]),
        Source::AutomaticResponse => {
            match policy_name.map(js::trim).filter(|name| !name.is_empty()) {
                Some(name) => md(&["The ", " policy"], &[MarkdownArg::Text(name)]),
                None => md(&["An automatic response"], &[]),
            }
        }
        Source::OneUptimeAi => md(&["OneUptime AI"], &[]),
        Source::Api => md(&["An API key"], &[]),
        Source::Person => md(&["Someone"], &[]),
    }
}

/// "for 24 hours", or "until someone lifts it" (`howLong`).
fn how_long(from: DateTime<Utc>, until: Option<DateTime<Utc>>) -> MarkdownText {
    match describe_length(from, until) {
        Some(length) => md(&["for ", ""], &[MarkdownArg::Text(&length)]),
        None => md(&["until someone lifts it"], &[]),
    }
}

/// A block made, as `blockAddedMarkdown` reads it.
#[derive(Debug, Clone, Copy)]
pub struct BlockAdded<'a> {
    /// The value it blocks.
    pub value: &'a str,
    /// What it holds.
    pub indicator_type: &'a str,
    /// What it does.
    pub action: Action,
    /// Where it is enforced.
    pub reach: Reach,
    /// Who or what made it.
    pub source: Source,
    /// When it was made.
    pub created_at: DateTime<Utc>,
    /// When it ends, if it does.
    pub expires_at: Option<DateTime<Utc>>,
    /// Why, if said.
    pub reason: Option<&'a str>,
    /// Whether anything is asked to hold it: a destination of its reach.
    pub has_destinations: bool,
    /// The automatic response policy that made it, by name.
    pub policy_name: Option<&'a str>,
}

/// The line of a block made (`blockAddedMarkdown`).
pub fn block_added_markdown(block: &BlockAdded<'_>) -> MarkdownText {
    let value = FeedMarkdown::code(block.value);
    let length = how_long(block.created_at, block.expires_at);
    let is_address = is_address_type(Some(block.indicator_type));
    // An address blocked everywhere says so; a domain, a URL or a file always is.
    let place = if is_address && block.reach == Reach::Everywhere {
        md(&[" on every machine"], &[])
    } else {
        empty()
    };
    let (value, place, length) = (
        MarkdownArg::Markdown(&value),
        MarkdownArg::Markdown(&place),
        MarkdownArg::Markdown(&length),
    );
    let line = if block.source == Source::Person {
        match block.action {
            Action::Challenge => md(&["🚫 Challenged ", " ", "."], &[value, length]),
            Action::BlockAndQuarantine => {
                md(&["🚫 Blocked and quarantined ", " ", "."], &[value, length])
            }
            Action::Block => md(&["🚫 Blocked ", "", " ", "."], &[value, place, length]),
        }
    } else {
        let by = made_by(block.source, block.policy_name);
        let by = MarkdownArg::Markdown(&by);
        match block.action {
            Action::Challenge => md(&["🚫 ", " challenged ", " ", "."], &[by, value, length]),
            Action::BlockAndQuarantine => md(
                &["🚫 ", " blocked and quarantined ", " ", "."],
                &[by, value, length],
            ),
            Action::Block => md(
                &["🚫 ", " blocked ", "", " ", "."],
                &[by, value, place, length],
            ),
        }
    };
    let enforcement = if block.has_destinations {
        empty()
    } else if is_address && block.reach != Reach::Everywhere {
        md(&[" Nothing enforces the blocklist yet, so it is not blocked anywhere: connect Cloudflare, AWS WAF, Azure WAF, Cloud Armor or a firewall that reads a list."], &[])
    } else {
        md(&[" Nothing blocks it on your machines yet: turn on blocking on your Microsoft Defender XDR or CrowdStrike Falcon connection."], &[])
    };
    let reason = match block.reason.filter(|reason| !reason.is_empty()) {
        Some(reason) => md(&[" Reason: ", ""], &[MarkdownArg::Text(reason)]),
        None => empty(),
    };
    // The reason last: it is someone's words, which need not end a sentence.
    md(
        &["", "", "", ""],
        &[
            MarkdownArg::Markdown(&line),
            MarkdownArg::Markdown(&enforcement),
            MarkdownArg::Markdown(&reason),
        ],
    )
}

/// Whether a reason ends its own sentence: a full stop, a question or an exclamation mark, an
/// ellipsis (`SENTENCE_END`).
fn ends_a_sentence(reason: &str) -> bool {
    js::trim(reason).ends_with(['.', '!', '?', '\u{2026}'])
}

/// The line of a block lifted, by a person or not, with the reason given (`blockLiftedMarkdown`).
pub fn block_lifted_markdown(
    value: &str,
    is_by_person: bool,
    reason: Option<&str>,
) -> MarkdownText {
    let value = FeedMarkdown::code(value);
    let reason = reason.filter(|reason| !reason.is_empty());
    let said = match reason {
        Some(reason) => md(&[": ", ""], &[MarkdownArg::Text(reason)]),
        None => empty(),
    };
    // A reason that ends its own sentence takes no second full stop.
    let end = if reason.is_some_and(ends_a_sentence) {
        empty()
    } else {
        md(&["."], &[])
    };
    let values = [
        MarkdownArg::Markdown(&value),
        MarkdownArg::Markdown(&said),
        MarkdownArg::Markdown(&end),
    ];
    if is_by_person {
        md(&["✅ Lifted the block on ", "", "", ""], &values)
    } else {
        md(&["✅ The block on ", " was lifted", "", ""], &values)
    }
}

/// The line of a block whose end moved (`blockExtendedMarkdown`).
pub fn block_extended_markdown(
    value: &str,
    now: DateTime<Utc>,
    expires_at: Option<DateTime<Utc>>,
) -> MarkdownText {
    let value = FeedMarkdown::code(value);
    let Some(at) = expires_at else {
        return md(
            &["🚫 The block on ", " now stays until someone lifts it."],
            &[MarkdownArg::Markdown(&value)],
        );
    };
    // An end that is there always reads, as "a moment" at least: Node's `|| "a moment"` never
    // comes.
    let length = describe_length(now, Some(at)).unwrap_or_default();
    md(
        &["🚫 The block on ", " now ends in ", "."],
        &[MarkdownArg::Markdown(&value), MarkdownArg::Text(&length)],
    )
}

/// The line of a block whose time was up, saying how long it lasted when it is known
/// (`blockExpiredMarkdown`).
pub fn block_expired_markdown(
    value: &str,
    created_at: DateTime<Utc>,
    expires_at: Option<DateTime<Utc>>,
) -> MarkdownText {
    let value = FeedMarkdown::code(value);
    match describe_length(created_at, expires_at) {
        Some(length) => md(
            &["⏱️ The block on ", " expired after ", "."],
            &[MarkdownArg::Markdown(&value), MarkdownArg::Text(&length)],
        ),
        None => md(
            &["⏱️ The block on ", " expired."],
            &[MarkdownArg::Markdown(&value)],
        ),
    }
}

/// The line of a block a destination holds (`blockEnforcedMarkdown`).
pub fn block_enforced_markdown(value: &str, destination_name: &str) -> MarkdownText {
    let value = FeedMarkdown::code(value);
    md(
        &["🛡️ The block on ", " is enforced at ", "."],
        &[
            MarkdownArg::Markdown(&value),
            MarkdownArg::Text(destination_name),
        ],
    )
}

/// The line of a block a destination could not take, and why (`blockNotAppliedMarkdown`).
pub fn block_not_applied_markdown(
    value: &str,
    destination_name: &str,
    error: &str,
) -> MarkdownText {
    let value = FeedMarkdown::code(value);
    md(
        &["⚠️ The block on ", " is not enforced at ", ". ", ""],
        &[
            MarkdownArg::Markdown(&value),
            MarkdownArg::Text(destination_name),
            MarkdownArg::Text(error),
        ],
    )
}

/// One line of a block on its case's timeline.
#[derive(Debug, Clone, Copy)]
pub struct TimelineLine<'a> {
    /// The block's project.
    pub project_id: &'a str,
    /// The block's case; a block with none has no timeline.
    pub security_case_id: Option<&'a str>,
    /// What the line says.
    pub markdown: &'a MarkdownText,
    /// Its color.
    pub color: &'a str,
    /// The person who did it, if a person did.
    pub user_id: Option<&'a str>,
    /// When it happened, now unless said.
    pub posted_at: Option<DateTime<Utc>>,
}

/// Writes `line` on its block's case's timeline through `service`, when the block has a case,
/// and asks for the case's steps to be checked at once on `postgres`, the database the case
/// and the worker queue are in; never failing (`SecurityBlockTimeline.write`).
pub async fn write(service: &PgService, postgres: Option<&PgPool>, line: &TimelineLine<'_>) {
    let Some(security_case_id) = line.security_case_id else {
        return;
    };
    let item = SecurityCaseFeedItem {
        project_id: line.project_id,
        security_case_id,
        feed_info_in_markdown: line.markdown.as_str(),
        event_type: EVENT_RESPONSE_ACTION,
        more_information_in_markdown: None,
        display_color: Some(line.color),
        user_id: line.user_id,
        posted_at: line.posted_at,
    };
    create_security_case_feed_item(service, &item).await;
    request_check(postgres, line.project_id, security_case_id).await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{Duration as Length, TimeZone};

    fn at() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 11, 20, 10, 0, 0)
            .single()
            .unwrap_or_default()
    }

    fn added(source: Source, action: Action) -> BlockAdded<'static> {
        BlockAdded {
            value: "35.205.11.131",
            indicator_type: "IpAddress",
            action,
            reach: Reach::Edge,
            source,
            created_at: at(),
            expires_at: Some(at() + Length::hours(24)),
            reason: None,
            has_destinations: true,
            policy_name: None,
        }
    }

    fn line(block: &BlockAdded<'_>) -> String {
        block_added_markdown(block).into_string()
    }

    #[test]
    fn a_block_made_by_a_person_says_what_and_for_how_long() {
        assert_eq!(
            line(&added(Source::Person, Action::Block)),
            "🚫 Blocked `35.205.11.131` for 24 hours."
        );
        assert_eq!(
            line(&added(Source::Person, Action::Challenge)),
            "🚫 Challenged `35.205.11.131` for 24 hours."
        );
        let file = BlockAdded {
            value: "44d88612fea8a8f36de82e1278abb02f",
            indicator_type: "FileMd5",
            reach: Reach::Everywhere,
            expires_at: None,
            ..added(Source::Person, Action::BlockAndQuarantine)
        };
        assert_eq!(
            line(&file),
            "🚫 Blocked and quarantined `44d88612fea8a8f36de82e1278abb02f` until someone lifts it."
        );
        let everywhere = BlockAdded {
            reach: Reach::Everywhere,
            reason: Some("C2 server [case]"),
            ..added(Source::Person, Action::Block)
        };
        assert_eq!(
            line(&everywhere),
            "🚫 Blocked `35.205.11.131` on every machine for 24 hours. Reason: C2 server \\[case\\]"
        );
    }

    #[test]
    fn a_block_made_by_oneuptime_says_what_made_it() {
        assert_eq!(
            line(&added(Source::Playbook, Action::Block)),
            "🚫 A playbook blocked `35.205.11.131` for 24 hours."
        );
        assert_eq!(
            line(&added(Source::Api, Action::Challenge)),
            "🚫 An API key challenged `35.205.11.131` for 24 hours."
        );
        assert_eq!(
            line(&added(Source::OneUptimeAi, Action::BlockAndQuarantine)),
            "🚫 OneUptime AI blocked and quarantined `35.205.11.131` for 24 hours."
        );
        assert_eq!(
            line(&added(Source::AutomaticResponse, Action::Block)),
            "🚫 An automatic response blocked `35.205.11.131` for 24 hours."
        );
        let policy = BlockAdded {
            policy_name: Some(" Scanners "),
            reach: Reach::Everywhere,
            ..added(Source::AutomaticResponse, Action::Block)
        };
        assert_eq!(
            line(&policy),
            "🚫 The Scanners policy blocked `35.205.11.131` on every machine for 24 hours."
        );
    }

    #[test]
    fn a_block_nothing_holds_says_so() {
        let edge = BlockAdded {
            has_destinations: false,
            ..added(Source::Person, Action::Block)
        };
        assert_eq!(
            line(&edge),
            "🚫 Blocked `35.205.11.131` for 24 hours. Nothing enforces the blocklist yet, so it is not blocked anywhere: connect Cloudflare, AWS WAF, Azure WAF, Cloud Armor or a firewall that reads a list."
        );
        let domain = BlockAdded {
            value: "evil.example",
            indicator_type: "Domain",
            reach: Reach::Everywhere,
            reason: Some("phishing"),
            ..edge
        };
        assert_eq!(
            line(&domain),
            "🚫 Blocked `evil.example` for 24 hours. Nothing blocks it on your machines yet: turn on blocking on your Microsoft Defender XDR or CrowdStrike Falcon connection. Reason: phishing"
        );
    }

    #[test]
    fn a_lift_says_who_and_why() {
        assert_eq!(
            block_lifted_markdown("35.205.11.131", true, None).into_string(),
            "✅ Lifted the block on `35.205.11.131`."
        );
        assert_eq!(
            block_lifted_markdown("35.205.11.131", true, Some("false positive")).into_string(),
            "✅ Lifted the block on `35.205.11.131`: false positive."
        );
        assert_eq!(
            block_lifted_markdown("35.205.11.131", false, Some("Done!")).into_string(),
            "✅ The block on `35.205.11.131` was lifted: Done!"
        );
        assert_eq!(
            block_lifted_markdown("35.205.11.131", false, Some("")).into_string(),
            "✅ The block on `35.205.11.131` was lifted."
        );
    }

    #[test]
    fn an_end_and_a_destination_say_what_happened_to_the_block() {
        let created = at();
        assert_eq!(
            block_expired_markdown("35.205.11.131", created, Some(created + Length::hours(24)))
                .into_string(),
            "⏱️ The block on `35.205.11.131` expired after 24 hours."
        );
        assert_eq!(
            block_expired_markdown("35.205.11.131", created, None).into_string(),
            "⏱️ The block on `35.205.11.131` expired."
        );
        assert_eq!(
            block_enforced_markdown("evil.example", "Cloudflare (Acme)").into_string(),
            "🛡️ The block on `evil.example` is enforced at Cloudflare (Acme)."
        );
        assert_eq!(
            block_not_applied_markdown("evil.example", "AWS WAF", "The list is full [9,999].")
                .into_string(),
            "⚠️ The block on `evil.example` is not enforced at AWS WAF. The list is full \\[9,999\\]."
        );
    }

    #[test]
    fn a_moved_end_says_when_it_now_ends() {
        let now = at();
        assert_eq!(
            block_extended_markdown("35.205.11.131", now, None).into_string(),
            "🚫 The block on `35.205.11.131` now stays until someone lifts it."
        );
        assert_eq!(
            block_extended_markdown("35.205.11.131", now, Some(now + Length::days(7)))
                .into_string(),
            "🚫 The block on `35.205.11.131` now ends in 7 days."
        );
        assert_eq!(
            block_extended_markdown("35.205.11.131", now, Some(now)).into_string(),
            "🚫 The block on `35.205.11.131` now ends in a moment."
        );
    }

    #[test]
    fn a_maker_no_source_names_is_someone() {
        assert_eq!(made_by(Source::Person, None).into_string(), "Someone");
    }
}
