//! Whether each firewall still reads its blocklist feed (`SecurityBlocklist:CheckFeedsAreRead`),
//! as Node's `SecurityBlocklist/SecurityBlocklistFeedHealth.ts` checks it (#10345).
//!
//! Every few minutes, for each feed a firewall has fetched: how often it usually fetches it -
//! the median gap between its latest fetches, kept on the feed for its page and the Blocklist's
//! - and whether it has stopped: no fetch for three times that, and never sooner than a block's
//! confirmation lasts (ten minutes). Until it reads the feed again its blocks are not enforced
//! there.
//!
//! The project's owners are told once each time it stops, by email, in one compare-and-set on
//! the feed (`stoppedReadingToldAt`), so two servers never both tell them. The next fetch clears
//! it, so a firewall that stops again is reported again. A feed whose secret was revoked was
//! stopped on purpose, and is not reported.

use chrono::{DateTime, Utc};
use ou_db_pg::project_people::owners;
use ou_db_pg::PgService;
use ou_markdown::safe_html_escape;
use ou_model_hooks::DashboardUrl;
use ou_notifications::email_log::EmailAbout;
use ou_notifications::email_service::{EmailSendOptions, MailService, OutgoingEmail};
use ou_notifications::email_templates::EmailEnvelope;
use serde_json::{json, Map};
use sqlx::{PgPool, Row};
use uuid::Uuid;

/// The most feeds one pass looks at (`SECURITY_BLOCKLIST_FEED_HEALTH_MAX_FEEDS`).
pub const MAX_FEEDS: i64 = 10_000;

/// A firewall has stopped reading a feed when it has not fetched it for three times its usual
/// interval (`SECURITY_BLOCKLIST_FEED_STOPPED_READING_INTERVALS`) ...
pub const STOPPED_READING_INTERVALS: i64 = 3;
/// ... and never sooner than a block's confirmation lasts: ten minutes
/// (`SECURITY_BLOCKLIST_FEED_STOPPED_READING_FLOOR_IN_MS`).
pub const STOPPED_READING_FLOOR_MS: i64 = 10 * 60 * 1000;
/// The fetches the usual interval is worked out from: the latest ones
/// (`SECURITY_BLOCKLIST_FEED_INTERVAL_SAMPLE_SIZE`).
pub const INTERVAL_SAMPLE_SIZE: usize = 20;
/// Fetches closer together than this are one poll - a firewall that fetches the list and its
/// MD5, or a retry (`SECURITY_BLOCKLIST_FEED_SAME_POLL_IN_MS`).
pub const SAME_POLL_MS: i64 = 15 * 1000;
/// How often a firewall should fetch the feed, in minutes
/// (`SECURITY_BLOCKLIST_FEED_RECOMMENDED_REFRESH_IN_MINUTES`).
pub const RECOMMENDED_REFRESH_IN_MINUTES: i64 = 5;

const NO_BREAK_SPACE: char = '\u{00A0}';

/// The shortest interval a firewall's maker lets it fetch a URL list at, in minutes, for the
/// firewalls that cannot fetch every few minutes (`SECURITY_BLOCKLIST_FEED_SHORTEST_REFRESH_IN_MINUTES`).
fn shortest_refresh_in_minutes(firewall: Option<&str>) -> Option<i64> {
    match firewall? {
        "OPNsense" => Some(60),
        "PfSense" => Some(24 * 60),
        _ => None,
    }
}

/// How often the firewall fetches the feed, from when it fetched it: the median gap between its
/// latest polls - fetches within moments of the one before are one poll - so one slow or extra
/// fetch does not move it. None with fewer than two polls to measure
/// (`getSecurityBlocklistFeedUsualIntervalInMs`).
pub fn usual_interval_ms(fetched_at: &[DateTime<Utc>]) -> Option<i64> {
    let mut times: Vec<i64> = fetched_at.iter().map(DateTime::timestamp_millis).collect();
    times.sort_unstable_by(|a, b| b.cmp(a));
    let mut polls: Vec<i64> = Vec::new();
    for time in times {
        if polls.last().is_none_or(|last| last - time >= SAME_POLL_MS) {
            polls.push(time);
        }
        if polls.len() > INTERVAL_SAMPLE_SIZE {
            break;
        }
    }
    let mut gaps: Vec<i64> = polls.windows(2).map(|pair| pair[0] - pair[1]).collect();
    if gaps.is_empty() {
        return None;
    }
    gaps.sort_unstable();
    let middle = gaps.len() / 2;
    Some(if gaps.len() % 2 == 1 {
        gaps[middle]
    } else {
        // Node's `Math.round` of the mean of the two middle gaps: halves round up.
        (gaps[middle - 1] + gaps[middle] + 1).div_euclid(2)
    })
}

/// The interval a feed's fetches are held to: its usual one, once OneUptime has seen two polls
/// to measure it, and until then as often as its firewall can fetch
/// (`getSecurityBlocklistFeedExpectedIntervalInMs`).
pub fn expected_interval_ms(usual_interval_ms: Option<i64>, firewall: Option<&str>) -> i64 {
    if let Some(usual) = usual_interval_ms.filter(|usual| *usual > 0) {
        return usual;
    }
    shortest_refresh_in_minutes(firewall).unwrap_or(RECOMMENDED_REFRESH_IN_MINUTES) * 60 * 1000
}

/// How long without a fetch means the firewall stopped reading the feed
/// (`getSecurityBlocklistFeedStoppedReadingAfterInMs`).
pub fn stopped_reading_after_ms(interval_ms: i64) -> i64 {
    STOPPED_READING_FLOOR_MS.max(interval_ms.max(0).saturating_mul(STOPPED_READING_INTERVALS))
}

/// Whether the firewall has stopped reading the feed at `now`: it fetched it before, and not
/// for three times its usual interval - or, before that is known, three times the interval its
/// firewall can fetch at (`hasSecurityBlocklistFeedStoppedReading`).
pub fn has_stopped_reading(
    last_fetched_at: Option<DateTime<Utc>>,
    usual_interval_ms: Option<i64>,
    firewall: Option<&str>,
    now: DateTime<Utc>,
) -> bool {
    let Some(last) = last_fetched_at else {
        return false;
    };
    (now - last).num_milliseconds()
        > stopped_reading_after_ms(expected_interval_ms(usual_interval_ms, firewall))
}

/// "3 hours", "45 minutes", "2 days": how long, in the English an email reads, the figure held
/// to its word (`describeSecurityBlocklistFeedDuration`).
pub fn describe_duration(ms: i64) -> String {
    // Node's `Math.round`: to the nearest whole number, halves up.
    let round = |value: f64| (value + 0.5).floor();
    #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
    let minutes = (round(ms as f64 / 60_000.0) as i64).max(1);
    if minutes < 120 {
        let unit = if minutes == 1 { "minute" } else { "minutes" };
        return format!("{minutes}{NO_BREAK_SPACE}{unit}");
    }
    #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
    let hours = round(minutes as f64 / 60.0) as i64;
    if hours < 48 {
        return format!("{hours}{NO_BREAK_SPACE}hours");
    }
    #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
    let days = round(hours as f64 / 24.0) as i64;
    format!("{days}{NO_BREAK_SPACE}days")
}

/// The owners' email's subject (`getSubject`).
pub fn subject(feed_name: &str) -> String {
    let name = feed_name.trim();
    format!(
        "Your firewall stopped reading the blocklist feed {}",
        if name.is_empty() {
            "of your project"
        } else {
            name
        }
    )
}

/// The feed's page (`getFeedLink`).
pub fn feed_link(dashboard: &DashboardUrl, project_id: Uuid, feed_id: Uuid) -> String {
    dashboard.add_route(&format!(
        "/{project_id}/security-events/blocklist/feeds/{feed_id}"
    ))
}

/// The email's body, as HTML the owners' email places in its message: which feed, since when,
/// what that means for the blocks, what to check, and the feed's page (`getHtml`).
pub fn html(
    feed_name: &str,
    last_fetched_at: DateTime<Utc>,
    usual_interval_ms: Option<i64>,
    now: DateTime<Utc>,
    link: Option<&str>,
) -> String {
    let since = describe_duration((now - last_fetched_at).num_milliseconds());
    let usually = usual_interval_ms
        .filter(|usual| *usual != 0)
        .map(|usual| {
            format!(
                ", though it usually reads it every {}",
                describe_duration(usual)
            )
        })
        .unwrap_or_default();
    let mut paragraphs = vec![
        safe_html_escape(&format!(
            "Your firewall stopped reading the blocklist feed {} {since} ago{usually}. Blocks made since then are not enforced there, and OneUptime cannot confirm the ones it holds until it reads the feed again.",
            feed_name.trim()
        )),
        safe_html_escape(
            "Check that the firewall can still reach OneUptime, and that it still has the feed's secret: a secret replaced more than a day ago no longer works.",
        ),
    ];
    if let Some(link) = link {
        let text = safe_html_escape(link);
        paragraphs.push(format!(
            "{} <br/> <a href=\"{text}\">{text}</a>",
            safe_html_escape("The feed's page shows every fetch:")
        ));
    }
    paragraphs.push(safe_html_escape(
        "Project Owners get this email once each time a firewall stops reading a feed.",
    ));
    paragraphs.join(" <br/> <br/> ")
}

/// What a pass did (`SecurityBlocklistFeedHealthResult`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FeedHealthSummary {
    /// The feeds looked at.
    pub checked: u64,
    /// The feeds whose owners were told now.
    pub told: u64,
}

/// A feed as the pass reads it.
#[derive(Debug, Clone)]
struct Feed {
    id: Uuid,
    project_id: Uuid,
    name: String,
    firewall: Option<String>,
    has_secret: bool,
    last_fetched_at: Option<DateTime<Utc>>,
    usual_fetch_interval_in_seconds: Option<i64>,
    stopped_reading_told_at: Option<DateTime<Utc>>,
}

/// One pass over every feed a firewall has fetched; one feed's failure is logged, and the next
/// is checked all the same (`checkFeeds`).
pub async fn check_feeds(
    pool: &PgPool,
    service: &PgService,
    mail: &MailService,
    dashboard: &DashboardUrl,
    now: DateTime<Utc>,
) -> Result<FeedHealthSummary, String> {
    let rows = sqlx::query(
        r#"SELECT "_id", "projectId", "name", "firewall", "secretHint", "lastFetchedAt",
                  "usualFetchIntervalInSeconds"::bigint AS "usualFetchIntervalInSeconds",
                  "stoppedReadingToldAt"
           FROM "SecurityBlocklistFeed"
           WHERE "deletedAt" IS NULL AND "lastFetchedAt" IS NOT NULL
           LIMIT $1"#,
    )
    .bind(MAX_FEEDS)
    .fetch_all(pool)
    .await
    .map_err(|e| format!("The blocklist feeds could not be read: {e}"))?;
    let mut summary = FeedHealthSummary::default();
    for row in rows {
        let (Ok(id), Ok(project_id)) = (
            row.try_get::<Uuid, _>("_id"),
            row.try_get::<Uuid, _>("projectId"),
        ) else {
            continue;
        };
        let at = |column: &str| {
            row.try_get::<Option<DateTime<Utc>>, _>(column)
                .ok()
                .flatten()
        };
        let feed = Feed {
            id,
            project_id,
            name: row
                .try_get::<Option<String>, _>("name")
                .ok()
                .flatten()
                .unwrap_or_default(),
            firewall: row.try_get("firewall").ok().flatten(),
            has_secret: row
                .try_get::<Option<String>, _>("secretHint")
                .ok()
                .flatten()
                .is_some_and(|hint| !hint.is_empty()),
            last_fetched_at: at("lastFetchedAt"),
            usual_fetch_interval_in_seconds: row
                .try_get("usualFetchIntervalInSeconds")
                .ok()
                .flatten(),
            stopped_reading_told_at: at("stoppedReadingToldAt"),
        };
        summary.checked += 1;
        match check_feed(pool, service, mail, dashboard, &feed, now).await {
            Ok(true) => summary.told += 1,
            Ok(false) => {}
            Err(error) => tracing::error!(
                feed_id = %feed.id,
                error = %error,
                "SecurityBlocklistFeedHealth: could not check a feed; the next pass checks it again"
            ),
        }
    }
    Ok(summary)
}

/// One feed: its usual interval, kept when it moved, and whether its owners are to be told it
/// stopped. Answers whether they were told now (`checkFeed`).
async fn check_feed(
    pool: &PgPool,
    service: &PgService,
    mail: &MailService,
    dashboard: &DashboardUrl,
    feed: &Feed,
    now: DateTime<Utc>,
) -> Result<bool, String> {
    let Some(last_fetched_at) = feed.last_fetched_at else {
        return Ok(false);
    };
    // Twice the polls the interval reads: a poll can be two fetches (the list and its MD5)
    // (`findLatestFetchTimes`).
    let limit = i64::try_from((INTERVAL_SAMPLE_SIZE + 1) * 2).unwrap_or(42);
    let fetched_at: Vec<DateTime<Utc>> = sqlx::query_scalar(
        r#"SELECT "fetchedAt" FROM "SecurityBlocklistFeedFetch"
           WHERE "securityBlocklistFeedId" = $1 AND "deletedAt" IS NULL AND "fetchedAt" IS NOT NULL
           ORDER BY "fetchedAt" DESC
           LIMIT $2"#,
    )
    .bind(feed.id)
    .bind(limit)
    .fetch_all(pool)
    .await
    .map_err(|e| format!("The feed's fetches could not be read: {e}"))?;
    let usual_ms = usual_interval_ms(&fetched_at);
    // Node's `Math.round(ms / 1000)`.
    let usual_seconds = usual_ms.map(|ms| (ms + 500).div_euclid(1000));
    if feed.usual_fetch_interval_in_seconds != usual_seconds {
        sqlx::query(
            r#"UPDATE "SecurityBlocklistFeed"
               SET "usualFetchIntervalInSeconds" = $2, "updatedAt" = NOW()
               WHERE "_id" = $1"#,
        )
        .bind(feed.id)
        .bind(usual_seconds.and_then(|s| i32::try_from(s).ok()))
        .execute(pool)
        .await
        .map_err(|e| format!("The feed's usual interval could not be kept: {e}"))?;
    }
    // Revoked on purpose: nothing stopped working.
    if !feed.has_secret || feed.stopped_reading_told_at.is_some() {
        return Ok(false);
    }
    if !has_stopped_reading(
        Some(last_fetched_at),
        usual_ms,
        feed.firewall.as_deref(),
        now,
    ) {
        return Ok(false);
    }
    // One server tells them: the one whose claim lands.
    let claimed = sqlx::query(
        r#"UPDATE "SecurityBlocklistFeed"
           SET "stoppedReadingToldAt" = $2, "updatedAt" = NOW()
           WHERE "_id" = $1 AND "stoppedReadingToldAt" IS NULL
             AND "lastFetchedAt" IS NOT DISTINCT FROM $3"#,
    )
    .bind(feed.id)
    .bind(now)
    .bind(last_fetched_at)
    .execute(pool)
    .await
    .map_err(|e| format!("The feed could not be claimed: {e}"))?;
    if claimed.rows_affected() == 0 {
        return Ok(false);
    }
    let link = feed_link(dashboard, feed.project_id, feed.id);
    send_email_to_project_owners(
        service,
        mail,
        feed.project_id,
        &subject(&feed.name),
        &html(&feed.name, last_fetched_at, usual_ms, now, Some(&link)),
    )
    .await;
    Ok(true)
}

/// Emails each of the project's owners `message`, as HTML in the `SimpleMessage` email; one
/// owner's failure is logged and nobody else's (`ProjectService.sendEmailToProjectOwners`).
pub async fn send_email_to_project_owners(
    service: &PgService,
    mail: &MailService,
    project_id: Uuid,
    subject: &str,
    message: &str,
) {
    let people = match owners(service, project_id).await {
        Ok(people) => people,
        Err(error) => {
            tracing::error!(%project_id, error = %error, "The project's owners could not be read");
            return;
        }
    };
    for owner in people {
        let Some(address) = owner
            .email
            .as_deref()
            .map(str::trim)
            .filter(|e| !e.is_empty())
        else {
            continue;
        };
        let mut vars = Map::new();
        vars.insert("subject".into(), json!(subject));
        vars.insert("message".into(), json!(message));
        let email = OutgoingEmail {
            to_email: address.to_string(),
            envelope: EmailEnvelope {
                subject: subject.to_string(),
                is_subject_literal: true,
                template_type: Some("SimpleMessage.hbs".to_string()),
                vars,
                body: None,
                language: None,
            },
            ..OutgoingEmail::default()
        };
        let options = EmailSendOptions {
            project_id: Some(project_id.to_string()),
            about: EmailAbout {
                user_id: Some(owner.id.to_string()),
                ..EmailAbout::default()
            },
            ..EmailSendOptions::default()
        };
        if let Err(error) = mail.send(&email, &options).await {
            tracing::error!(%project_id, user_id = %owner.id, error = %error, "An owner email could not be sent");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;

    fn at(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text)
            .map(|at| at.with_timezone(&Utc))
            .unwrap_or_default()
    }

    #[test]
    fn the_usual_interval_is_the_median_gap_between_polls() {
        let last = at("2026-12-16T10:00:00Z");
        // Every five minutes, each poll the list and its MD5 a second apart, and one slow poll.
        let mut fetched = Vec::new();
        for (index, minutes) in [0, 5, 10, 15, 32].iter().enumerate() {
            let poll = last - Duration::minutes(*minutes);
            fetched.push(poll);
            if index % 2 == 0 {
                fetched.push(poll - Duration::seconds(1));
            }
        }
        assert_eq!(usual_interval_ms(&fetched), Some(5 * 60 * 1000));
        assert_eq!(usual_interval_ms(&fetched[..2]), None);
        assert_eq!(usual_interval_ms(&[]), None);
        // An even count of gaps: their middle two's mean, halves up.
        assert_eq!(
            usual_interval_ms(&[
                last,
                last - Duration::seconds(60),
                last - Duration::seconds(181)
            ]),
            Some(90_500)
        );
    }

    #[test]
    fn a_firewall_stopped_after_three_of_its_intervals_and_never_before_ten_minutes() {
        let now = at("2026-12-16T10:00:00Z");
        let five = Some(5 * 60 * 1000);
        assert!(!has_stopped_reading(
            Some(now - Duration::minutes(15)),
            five,
            None,
            now
        ));
        assert!(has_stopped_reading(
            Some(now - Duration::minutes(16)),
            five,
            None,
            now
        ));
        // A firewall that fetches every minute is still held to ten minutes.
        let one = Some(60 * 1000);
        assert!(!has_stopped_reading(
            Some(now - Duration::minutes(10)),
            one,
            None,
            now
        ));
        assert!(has_stopped_reading(
            Some(now - Duration::minutes(11)),
            one,
            None,
            now
        ));
        // Before the interval is known: as often as its firewall can fetch.
        assert!(!has_stopped_reading(
            Some(now - Duration::hours(2)),
            None,
            Some("OPNsense"),
            now
        ));
        assert!(has_stopped_reading(
            Some(now - Duration::hours(4)),
            None,
            Some("OPNsense"),
            now
        ));
        assert!(!has_stopped_reading(
            Some(now - Duration::hours(70)),
            None,
            Some("PfSense"),
            now
        ));
        assert!(has_stopped_reading(
            Some(now - Duration::minutes(16)),
            None,
            Some("PaloAlto"),
            now
        ));
        assert!(!has_stopped_reading(None, five, None, now));
    }

    #[test]
    fn the_owners_are_told_which_feed_since_when_and_what_to_check() {
        assert_eq!(describe_duration(30_000), "1\u{a0}minute");
        assert_eq!(describe_duration(45 * 60 * 1000), "45\u{a0}minutes");
        assert_eq!(describe_duration(3 * 60 * 60 * 1000), "3\u{a0}hours");
        assert_eq!(describe_duration(3 * 24 * 60 * 60 * 1000), "3\u{a0}days");
        assert_eq!(
            subject(" Edge PAN "),
            "Your firewall stopped reading the blocklist feed Edge PAN"
        );
        assert_eq!(
            subject(""),
            "Your firewall stopped reading the blocklist feed of your project"
        );
        let now = at("2026-12-16T10:00:00Z");
        let body = html(
            "Edge <PAN>",
            now - Duration::minutes(45),
            Some(5 * 60 * 1000),
            now,
            Some("https://oneuptime.example.com/dashboard/p/security-events/blocklist/feeds/f"),
        );
        assert_eq!(
            body,
            "Your firewall stopped reading the blocklist feed Edge &lt;PAN&gt; 45\u{a0}minutes ago, though it usually reads it every 5\u{a0}minutes. Blocks made since then are not enforced there, and OneUptime cannot confirm the ones it holds until it reads the feed again. <br/> <br/> Check that the firewall can still reach OneUptime, and that it still has the feed&#39;s secret: a secret replaced more than a day ago no longer works. <br/> <br/> The feed&#39;s page shows every fetch: <br/> <a href=\"https://oneuptime.example.com/dashboard/p/security-events/blocklist/feeds/f\">https://oneuptime.example.com/dashboard/p/security-events/blocklist/feeds/f</a> <br/> <br/> Project Owners get this email once each time a firewall stops reading a feed."
        );
    }
}
