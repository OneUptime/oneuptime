//! A Google SecOps threat-intel feed's poll (Node's `GoogleSecOpsIndicatorSource`): the
//! indicators of compromise Google SecOps's threat intelligence (Mandiant's and the feeds the
//! instance applies) found in the events it holds, read through one of the project's Google
//! SecOps connections, become indicators OneUptime matches the rest of the project's events
//! against.
//!
//! Each poll reads the IOC matches of a window of match time, from the last poll's end (less a
//! quarter hour, so a match Google SecOps records late is not missed) to now, at most
//! [`GOOGLE_SECOPS_MAX_WINDOW_IN_DAYS`] back. A matched artifact stays an active indicator for
//! [`GOOGLE_SECOPS_VALID_DAYS`] after Google SecOps last saw it, or until its feed says it stops
//! being active. One an analyst muted in Google SecOps is let go here too, and so is one the feed
//! holds that Google SecOps now scores below the feed's minimum confidence.

use super::google_secops_ioc::{
    merge_google_secops_iocs, read_google_secops_ioc_match, GoogleSecOpsIoc,
};
use super::indicator_rows::{indicator_row, insert_indicator_rows, IndicatorRow};
use crate::security_connections::connection::Connection;
use crate::security_threat_intel_lookup::active_by_own_values;
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_db_ch::ClickHouseClient;
use ou_db_pg::PgService;
use ou_security::log_parsers::js::js_date_parse;
use ou_security_connectors::google_secops::search_enterprise_ioc_matches;
use ou_security_connectors::{ConnectorTransport, FetchWindow, Provider};
use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;

/// The STIX id every value of a Google SecOps feed is written under
/// (`THREAT_INTEL_GOOGLE_SECOPS_INDICATOR_ID`).
pub const GOOGLE_SECOPS_INDICATOR_ID: &str = "google-secops";
/// How long a Google SecOps indicator stays active after it was last seen
/// (`THREAT_INTEL_GOOGLE_SECOPS_VALID_DAYS`).
pub const GOOGLE_SECOPS_VALID_DAYS: i64 = 30;
/// IOC matches one Google SecOps poll reads, at most (`THREAT_INTEL_GOOGLE_SECOPS_MAX_MATCHES`).
pub const GOOGLE_SECOPS_MAX_MATCHES: usize = 10_000;
/// The widest match-time window one poll reads (`THREAT_INTEL_GOOGLE_SECOPS_MAX_WINDOW_IN_DAYS`).
pub const GOOGLE_SECOPS_MAX_WINDOW_IN_DAYS: i64 = 7;
/// Overlap before the previous poll's cursor (`GOOGLE_SECOPS_IOC_WINDOW_OVERLAP_IN_MINUTES`).
pub const GOOGLE_SECOPS_IOC_WINDOW_OVERLAP_IN_MINUTES: i64 = 15;

/// A Google SecOps feed, as its poll reads it.
#[derive(Debug, Clone)]
pub struct GoogleSecOpsFeed<'a> {
    /// The feed.
    pub id: Uuid,
    /// Its project.
    pub project_id: Uuid,
    /// Its name.
    pub name: &'a str,
    /// The Google SecOps `SecurityEventConnection` it reads through.
    pub security_event_connection_id: Option<Uuid>,
    /// Minimum confidence threshold (0 keeps everything).
    pub minimum_confidence: i64,
    /// The feed's previous cursor (ISO timestamp).
    pub cursor: Option<&'a str>,
}

/// What a Google SecOps feed poll did (`GoogleSecOpsFeedPollResult`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoogleSecOpsPoll {
    /// IOC matches Google SecOps answered with.
    pub matches: usize,
    /// Distinct indicators written as active.
    pub indicators: usize,
    /// Muted in Google SecOps: let go.
    pub muted: usize,
    /// Below the feed's minimum confidence: left out.
    pub filtered: usize,
    /// Indicators the feed held that are below its minimum confidence now: let go.
    pub let_go: usize,
    /// About something OneUptime cannot match (an asset, a URL path).
    pub unsupported: usize,
    /// Google SecOps had more matches in the window than one poll reads.
    pub more_available: bool,
    /// Start of the window read.
    pub window_start: DateTime<Utc>,
    /// End of the window read.
    pub window_end: DateTime<Utc>,
    /// The feed's new cursor: the end of the window read.
    pub cursor: String,
}

fn en_us(count: usize) -> String {
    let digits = count.to_string();
    let mut out = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

fn plural(count: usize, one: &str, many: &str) -> String {
    format!("{} {}", en_us(count), if count == 1 { one } else { many })
}

/// The window of match time one poll reads (`GoogleSecOpsIndicatorSource.windowFor`): from the
/// cursor (less the 15-minute overlap) to `now`, at most a week back.
pub fn window_for(cursor: Option<&str>, now: DateTime<Utc>) -> FetchWindow {
    let earliest = now - Duration::days(GOOGLE_SECOPS_MAX_WINDOW_IN_DAYS);
    let previous_end = cursor.and_then(js_date_parse);
    let mut start = previous_end.map_or(earliest, |end| {
        end - Duration::minutes(GOOGLE_SECOPS_IOC_WINDOW_OVERLAP_IN_MINUTES)
    });
    if start < earliest {
        start = earliest;
    }
    if start >= now {
        start = now - Duration::minutes(GOOGLE_SECOPS_IOC_WINDOW_OVERLAP_IN_MINUTES);
    }
    FetchWindow { start, end: now }
}

/// Reads and checks the Google SecOps connection a feed reads through (`loadConnection`).
///
/// # Errors
///
/// In the words the feed's `lastError` shows when the connection is missing, deleted, belongs to
/// another project, or is for another product.
pub async fn load_connection(
    service: &PgService,
    feed: &GoogleSecOpsFeed<'_>,
) -> Result<Connection, String> {
    let Some(connection_id) = feed.security_event_connection_id else {
        return Err("This Google SecOps feed has no connection. Edit the feed and choose the Google SecOps connection it reads through.".to_string());
    };
    let Some(connection) = Connection::read(service, connection_id).await? else {
        return Err("The Google SecOps connection this feed read through was deleted. Edit the feed and choose another connection.".to_string());
    };
    if connection.project_id != feed.project_id {
        return Err("The Google SecOps connection this feed read through was deleted. Edit the feed and choose another connection.".to_string());
    }
    if connection.provider != Some(Provider::GoogleSecOps) {
        return Err("The connection this feed reads through is not a Google SecOps connection. Edit the feed and choose a Google SecOps connection.".to_string());
    }
    Ok(connection)
}

/// Polls one Google SecOps threat-intel feed (`GoogleSecOpsIndicatorSource.poll`).
///
/// # Errors
///
/// Why the poll could not be made, in the words the feed shows.
pub async fn poll_google_secops(
    service: &PgService,
    transport: &Arc<dyn ConnectorTransport>,
    ch: &ClickHouseClient,
    feed: &GoogleSecOpsFeed<'_>,
    now: DateTime<Utc>,
) -> Result<GoogleSecOpsPoll, String> {
    let connection = load_connection(service, feed).await?;
    let settings = connection.settings()?;
    let window = window_for(feed.cursor, now);
    let answer =
        search_enterprise_ioc_matches(&settings, window, GOOGLE_SECOPS_MAX_MATCHES, transport)
            .await
            .map_err(|error| error.message().to_string())?;

    let mut result = GoogleSecOpsPoll {
        matches: answer.matches.len(),
        indicators: 0,
        muted: 0,
        filtered: 0,
        let_go: 0,
        unsupported: 0,
        more_available: answer.more_data_available,
        window_start: window.start,
        window_end: window.end,
        cursor: window.end.to_rfc3339_opts(SecondsFormat::Millis, true),
    };

    let mut read = Vec::new();
    for match_obj in &answer.matches {
        match read_google_secops_ioc_match(match_obj) {
            Some(ioc) => read.push(ioc),
            None => result.unsupported += 1,
        }
    }

    let version = u64::try_from(now.timestamp_millis()).unwrap_or_default();
    let minimum_confidence = feed.minimum_confidence.max(0);
    let retention_date = now + Duration::days(GOOGLE_SECOPS_VALID_DAYS + 1);
    let mut rows = Vec::new();
    let mut below: BTreeMap<String, GoogleSecOpsIoc> = BTreeMap::new();

    for ioc in merge_google_secops_iocs(read) {
        if !ioc.muted
            && minimum_confidence > 0
            && ioc.confidence > 0
            && ioc.confidence < minimum_confidence
        {
            result.filtered += 1;
            below.insert(ioc.value.clone(), ioc);
            continue;
        }
        let last_seen = ioc.last_seen.filter(|at| *at <= now).unwrap_or(now);
        let mut valid_until = last_seen + Duration::days(GOOGLE_SECOPS_VALID_DAYS);
        if let Some(active_until) = ioc.active_until {
            if active_until < valid_until {
                valid_until = active_until;
            }
        }
        let valid_from = ioc.first_seen.filter(|at| *at <= now).unwrap_or(now);
        if ioc.muted {
            result.muted += 1;
        } else {
            result.indicators += 1;
        }
        rows.push(indicator_row(&IndicatorRow {
            project_id: feed.project_id,
            feed_id: feed.id,
            feed_name: feed.name,
            stix_id: GOOGLE_SECOPS_INDICATOR_ID,
            indicator_type: ioc.indicator_type,
            indicator_value: &ioc.value,
            indicator_name: &ioc.name,
            confidence: ioc.confidence,
            labels: &ioc.labels,
            valid_from,
            valid_until: if ioc.muted { now } else { valid_until },
            revoked: ioc.muted,
            version,
            retention_date,
            now,
        }));
    }

    if !below.is_empty() {
        let values: Vec<String> = below.keys().cloned().collect();
        let project = feed.project_id.to_string();
        let held: HashSet<String> = active_by_own_values(ch, &project, Some(feed.id), &values, now)
            .await?
            .into_iter()
            .map(|indicator| indicator.indicator_value)
            .collect();
        for ioc in below.values().filter(|ioc| held.contains(&ioc.value)) {
            result.let_go += 1;
            rows.push(indicator_row(&IndicatorRow {
                project_id: feed.project_id,
                feed_id: feed.id,
                feed_name: feed.name,
                stix_id: GOOGLE_SECOPS_INDICATOR_ID,
                indicator_type: ioc.indicator_type,
                indicator_value: &ioc.value,
                indicator_name: &ioc.name,
                confidence: ioc.confidence,
                labels: &ioc.labels,
                valid_from: ioc.first_seen.filter(|at| *at <= now).unwrap_or(now),
                valid_until: now,
                revoked: false,
                version,
                retention_date,
                now,
            }));
        }
    }

    if !rows.is_empty() {
        insert_indicator_rows(ch, &rows).await?;
    }
    Ok(result)
}

/// What a poll did, in the words the feed's Last poll shows
/// (`GoogleSecOpsIndicatorSource.describeResult`).
pub fn describe_google_secops_poll(result: &GoogleSecOpsPoll) -> String {
    let mut parts = vec![format!(
        "Read {} Google SecOps found in your events ({})",
        plural(result.indicators, "indicator", "indicators"),
        plural(result.matches, "match", "matches"),
    )];
    if result.muted > 0 {
        parts.push(format!(
            "revoked {} muted in Google SecOps",
            plural(result.muted, "indicator", "indicators")
        ));
    }
    if result.filtered > 0 {
        parts.push(format!("{} below the minimum confidence", result.filtered));
    }
    if result.let_go > 0 {
        parts.push(format!(
            "let go {} below the minimum confidence",
            plural(result.let_go, "stored indicator", "stored indicators")
        ));
    }
    if result.unsupported > 0 {
        parts.push(format!(
            "skipped {} OneUptime cannot read",
            plural(result.unsupported, "match", "matches")
        ));
    }
    if result.more_available {
        parts.push(format!(
            "Google SecOps had more than {} matches, so the most recent were read",
            en_us(GOOGLE_SECOPS_MAX_MATCHES)
        ));
    }
    format!("{}.", parts.join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn at(y: i32, m: u32, d: u32, h: u32, min: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(y, m, d, h, min, 0)
            .single()
            .unwrap_or_default()
    }

    #[test]
    fn computes_window_with_overlap_and_seven_day_cap() {
        let now = at(2026, 10, 21, 12, 0);
        assert_eq!(
            window_for(None, now),
            FetchWindow {
                start: at(2026, 10, 14, 12, 0),
                end: now,
            }
        );
        assert_eq!(
            window_for(Some("2026-10-21T11:00:00.000Z"), now),
            FetchWindow {
                start: at(2026, 10, 21, 10, 45),
                end: now,
            }
        );
        // Stale cursor caps at 7 days.
        assert_eq!(
            window_for(Some("2026-09-01T00:00:00.000Z"), now).start,
            at(2026, 10, 14, 12, 0)
        );
        // Future cursor falls back to 15-minute overlap from now.
        assert_eq!(
            window_for(Some("2026-10-25T00:00:00.000Z"), now),
            FetchWindow {
                start: at(2026, 10, 21, 11, 45),
                end: now,
            }
        );
        // Unparseable cursor starts 7 days back.
        assert_eq!(
            window_for(Some("garbage"), now).start,
            at(2026, 10, 14, 12, 0)
        );
    }

    #[test]
    fn describes_poll_results_in_nodes_exact_words() {
        let now = at(2026, 10, 21, 12, 0);
        let base = GoogleSecOpsPoll {
            matches: 12,
            indicators: 9,
            muted: 0,
            filtered: 0,
            let_go: 0,
            unsupported: 0,
            more_available: false,
            window_start: now,
            window_end: now,
            cursor: now.to_rfc3339_opts(SecondsFormat::Millis, true),
        };
        assert_eq!(
            describe_google_secops_poll(&base),
            "Read 9 indicators Google SecOps found in your events (12 matches)."
        );
        assert_eq!(
            describe_google_secops_poll(&GoogleSecOpsPoll {
                matches: 1,
                indicators: 1,
                ..base.clone()
            }),
            "Read 1 indicator Google SecOps found in your events (1 match)."
        );
        assert_eq!(
            describe_google_secops_poll(&GoogleSecOpsPoll {
                muted: 2,
                filtered: 3,
                let_go: 1,
                unsupported: 1,
                more_available: true,
                ..base
            }),
            "Read 9 indicators Google SecOps found in your events (12 matches), revoked 2 indicators muted in Google SecOps, 3 below the minimum confidence, let go 1 stored indicator below the minimum confidence, skipped 1 match OneUptime cannot read, Google SecOps had more than 10,000 matches, so the most recent were read."
        );
    }
}
