//! A moment in a workspace message, shown to each reader in their own zone (Node's
//! `Utils/Workspace/WorkspaceMessageTime.ts`).
//!
//! The text holds the moment as Adaptive Cards write one - `{{DATE(2026-12-18T17:50:00Z,
//! SHORT)}} at {{TIME(2026-12-18T17:50:00Z)}}` - which Microsoft Teams draws itself.
//! [`to_slack`] turns it into the date Slack draws, and [`to_plain_text`] into UTC, for a text
//! nothing draws: a notification, a log, Mattermost.

use chrono::{DateTime, Datelike, SecondsFormat, Utc};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_tz::Tz;

const TIME_OPENING: &str = "{{TIME(";
const TIME_CLOSING: &str = ")}}";
const DATE_OPENING: &str = "{{DATE(";
const DATE_CLOSING: &str = ", SHORT)}}";

/// The length of a token's moment: `2026-12-18T17:50:00Z`.
const MOMENT_LENGTH: usize = 20;

/// `date.toISOString()`, without its milliseconds.
fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Secs, true)
}

/// A time of day, in each reader's zone.
pub fn time(at: DateTime<Utc>) -> MarkdownText {
    let token = format!("{TIME_OPENING}{}{TIME_CLOSING}", iso(at));
    FeedMarkdown::template(&[token.as_str()], &[])
}

/// A day and a time of day, in each reader's zone.
pub fn date_and_time(at: DateTime<Utc>) -> MarkdownText {
    let moment = iso(at);
    let tokens =
        format!("{DATE_OPENING}{moment}{DATE_CLOSING} at {TIME_OPENING}{moment}{TIME_CLOSING}");
    FeedMarkdown::template(&[tokens.as_str()], &[])
}

/// A moment in words, for a workspace that can show none in each reader's zone: in `zone` -
/// UTC for none, or one the time zone database does not know - with the zone's name, and the
/// year when it is not this one: "Fri, Dec 18 at 5:50 PM CET".
pub fn date_and_time_in_zone(
    at: DateTime<Utc>,
    zone: Option<&str>,
    now: DateTime<Utc>,
) -> MarkdownText {
    let zone: Tz = zone
        .and_then(|zone| zone.trim().parse().ok())
        .unwrap_or(ou_tz::UTC);
    let local = at.with_timezone(&zone);
    let format = if local.year() == now.with_timezone(&zone).year() {
        "%a, %b %-d at %-I:%M %p"
    } else {
        "%a, %b %-d, %Y at %-I:%M %p"
    };
    let abbreviation = local.format("%Z").to_string();
    let abbreviation = if abbreviation.starts_with(['+', '-']) {
        format!("GMT{abbreviation}")
    } else {
        abbreviation
    };
    FeedMarkdown::template(
        &["", " ", ""],
        &[
            MarkdownArg::Text(&local.format(format).to_string()),
            MarkdownArg::Text(&abbreviation),
        ],
    )
}

/// `text` with each token between `opening` and `closing` written as `write` writes its moment.
/// A token whose moment is no date stays as it is.
fn replace_tokens(
    text: &str,
    opening: &str,
    closing: &str,
    write: impl Fn(DateTime<Utc>) -> String,
) -> String {
    let mut written = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(opening) {
        let (before, token) = rest.split_at(at);
        written.push_str(before);
        let inside = &token[opening.len()..];
        let moment = inside
            .get(..MOMENT_LENGTH)
            .filter(|_| {
                inside
                    .get(MOMENT_LENGTH..)
                    .is_some_and(|after| after.starts_with(closing))
            })
            .and_then(|moment| DateTime::parse_from_rfc3339(moment).ok());
        match moment {
            Some(moment) => {
                written.push_str(&write(moment.with_timezone(&Utc)));
                rest = &inside[MOMENT_LENGTH + closing.len()..];
            }
            None => {
                written.push_str(opening);
                rest = inside;
            }
        }
    }
    written.push_str(rest);
    written
}

fn utc_day(at: DateTime<Utc>) -> String {
    at.format("%Y-%m-%d").to_string()
}

fn utc_clock(at: DateTime<Utc>) -> String {
    at.format("%H:%M UTC").to_string()
}

/// `text` with each moment as the date Slack draws in the reader's zone, and in UTC where it
/// cannot (`WorkspaceMessageTime.toSlack`). For text already written as Slack's `mrkdwn`, which
/// would escape the date's angle brackets.
pub fn to_slack(text: &str) -> String {
    let with_days = replace_tokens(text, DATE_OPENING, DATE_CLOSING, |at| {
        format!(
            "<!date^{}^{{date_short_pretty}}|{}>",
            at.timestamp(),
            utc_day(at)
        )
    });
    replace_tokens(&with_days, TIME_OPENING, TIME_CLOSING, |at| {
        format!("<!date^{}^{{time}}|{}>", at.timestamp(), utc_clock(at))
    })
}

/// `text` with each moment in UTC (`WorkspaceMessageTime.toPlainText`).
pub fn to_plain_text(text: &str) -> String {
    let with_days = replace_tokens(text, DATE_OPENING, DATE_CLOSING, utc_day);
    replace_tokens(&with_days, TIME_OPENING, TIME_CLOSING, utc_clock)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn at() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 18, 16, 50, 7)
            .single()
            .unwrap_or_default()
    }

    #[test]
    fn a_moment_is_drawn_by_each_workspace_its_own_way() {
        let line = format!("until {}.", date_and_time(at()));
        assert_eq!(
            line,
            "until {{DATE(2026-12-18T16:50:07Z, SHORT)}} at {{TIME(2026-12-18T16:50:07Z)}}."
        );
        assert_eq!(
            to_slack(&line),
            "until <!date^1797612607^{date_short_pretty}|2026-12-18> at <!date^1797612607^{time}|16:50 UTC>."
        );
        assert_eq!(to_plain_text(&line), "until 2026-12-18 at 16:50 UTC.");
        assert_eq!(to_plain_text(time(at()).as_str()), "16:50 UTC");
    }

    #[test]
    fn what_is_no_moment_stays_as_it_is() {
        for text in [
            "no moment",
            "{{TIME(soon)}}",
            "{{TIME(2026-99-18T16:50:07Z)}}",
            "{{TIME(2026-12-18T16:50:07Z)",
            "{{DATE(2026-12-18T16:50:07Z, LONG)}}",
            "é{{TIME(é",
        ] {
            assert_eq!(to_slack(text), text);
            assert_eq!(to_plain_text(text), text);
        }
    }

    #[test]
    fn a_moment_in_words_names_its_zone_and_another_year() {
        let in_zone = |zone: Option<&str>, now: DateTime<Utc>| {
            date_and_time_in_zone(at(), zone, now).into_string()
        };
        assert_eq!(
            in_zone(Some("Europe/Berlin"), at()),
            "Fri, Dec 18 at 5:50 PM CET"
        );
        assert_eq!(in_zone(None, at()), "Fri, Dec 18 at 4:50 PM UTC");
        assert_eq!(
            in_zone(Some("Not/AZone"), at()),
            "Fri, Dec 18 at 4:50 PM UTC"
        );
        let next_year = at() + chrono::Duration::days(30);
        assert_eq!(
            in_zone(Some("Europe/Berlin"), next_year),
            "Fri, Dec 18, 2026 at 5:50 PM CET"
        );
    }
}
