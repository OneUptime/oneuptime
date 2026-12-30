//! A CrowdSec feed's poll (`CrowdSecDecisionSource.ts`, #11521): reads decisions from LAPI's
//! `/v1/decisions/stream` as a bouncer, writes active IP/range decisions as indicators keyed
//! `crowdsec-decision:<id>`, and revokes ended decisions still active in ClickHouse.

use super::crowdsec_stream::{
    is_oneuptime_decision, CrowdSecDecisionStream, CrowdSecStreamDecision,
};
use super::indicator_range::{read_indicator_range, RangeKind};
use super::indicator_rows::{
    indicator_row, insert_indicator_rows, latest_versions_by_stix_ids, IndicatorRow,
};
use super::indicator_types::{IPV4_ADDRESS, IPV6_ADDRESS};
use crate::security_data_hooks::network_address_block::{self, AddressFamily};
use chrono::{DateTime, Duration, NaiveDate, SecondsFormat, TimeZone, Utc};
use ou_db_ch::{parse_datetime_str, ClickHouseClient};
use ou_security::log_parsers::js::js_date_parse;
use ou_security_connectors::response_http::count_in_words;
use ou_security_connectors::ConnectorTransport;
use serde_json::Value;
use std::collections::HashSet;
use uuid::Uuid;

/// Prefix of a CrowdSec decision indicator id (`THREAT_INTEL_CROWDSEC_INDICATOR_ID_PREFIX`).
pub const CROWDSEC_INDICATOR_ID_PREFIX: &str = "crowdsec-decision:";
/// Hours between full `startup=true` reads (`THREAT_INTEL_CROWDSEC_FULL_READ_INTERVAL_IN_HOURS`).
pub const CROWDSEC_FULL_READ_INTERVAL_HOURS: i64 = 24;
/// Maximum ended decision STIX IDs queried per ClickHouse lookup (`CROWDSEC_ENDED_DECISIONS_PER_READ`).
pub const CROWDSEC_ENDED_DECISIONS_PER_READ: usize = 1000;
/// Cursor prefix (`CURSOR_PREFIX`).
const CURSOR_PREFIX: &str = "crowdsec-stream:full-read@";

fn max_indicator_date() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2100, 1, 1, 0, 0, 0)
        .single()
        .unwrap_or(DateTime::<Utc>::MAX_UTC)
}

/// Indicator STIX ID for one CrowdSec decision (`getCrowdSecDecisionIndicatorId`).
pub fn crowdsec_decision_indicator_id(decision_id: &str) -> String {
    format!("{CROWDSEC_INDICATOR_ID_PREFIX}{decision_id}")
}

/// Decoded cursor of a CrowdSec feed (`CrowdSecFeedCursor`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CrowdSecFeedCursor {
    /// When the feed last completed a full (`startup=true`) read.
    pub last_full_read_at: DateTime<Utc>,
}

/// Reads a CrowdSec feed's cursor (`readCrowdSecFeedCursor`).
pub fn read_crowdsec_feed_cursor(cursor: Option<&str>) -> Option<CrowdSecFeedCursor> {
    let rest = cursor?.strip_prefix(CURSOR_PREFIX)?;
    let last_full_read_at = js_date_parse(rest)?;
    Some(CrowdSecFeedCursor { last_full_read_at })
}

/// Formats a CrowdSec feed's cursor (`writeCrowdSecFeedCursor`).
pub fn write_crowdsec_feed_cursor(cursor: CrowdSecFeedCursor) -> String {
    format!(
        "{CURSOR_PREFIX}{}",
        cursor
            .last_full_read_at
            .to_rfc3339_opts(SecondsFormat::Millis, true)
    )
}

/// Whether this poll should issue `startup=true` (`isCrowdSecFullReadDue`).
pub fn is_crowdsec_full_read_due(cursor: Option<CrowdSecFeedCursor>, now: DateTime<Utc>) -> bool {
    let Some(cursor) = cursor else {
        return true;
    };
    let age = now.signed_duration_since(cursor.last_full_read_at);
    age < Duration::zero() || age >= Duration::hours(CROWDSEC_FULL_READ_INTERVAL_HOURS)
}

/// A CrowdSec feed as the poller reads it.
#[derive(Debug, Clone)]
pub struct CrowdSecFeed<'a> {
    /// Feed id.
    pub id: Uuid,
    /// Project id.
    pub project_id: Uuid,
    /// Feed name.
    pub name: &'a str,
    /// Local API URL (`apiRootUrl`).
    pub api_root_url: Option<&'a str>,
    /// Bouncer API key (`apiToken`).
    pub api_token: Option<&'a str>,
    /// Confidence assigned to every indicator (`indicatorConfidence`).
    pub indicator_confidence: i64,
    /// Stored cursor.
    pub cursor: Option<&'a str>,
}

/// Summary of one CrowdSec poll (`CrowdSecFeedPollResult`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CrowdSecPollResult {
    /// Whether this poll read every decision in force (`startup=true`).
    pub full_read: bool,
    /// Active decisions returned by LAPI.
    pub decisions: usize,
    /// Indicators written to ClickHouse.
    pub indicators: usize,
    /// Of those, address ranges.
    pub ranges: usize,
    /// Active indicators revoked because their decision ended.
    pub ended: usize,
    /// OneUptime's own decisions dropped.
    pub own: usize,
    /// Decisions with unsupported scope/value or unreadable entries.
    pub unsupported: usize,
    /// Address ranges wider than a feed may match.
    pub broad_ranges: usize,
    /// Decisions in simulation or with no remaining duration.
    pub inactive: usize,
    /// Updated cursor after a full read; `None` keeps the existing cursor.
    pub cursor: Option<String>,
}

/// Indicator extracted from a CrowdSec decision (`readCrowdSecDecisionIndicator`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecisionIndicator {
    /// Supported IP or range.
    Match {
        /// `ipv4-addr` or `ipv6-addr`.
        indicator_type: &'static str,
        /// Canonical IP or CIDR text.
        value: String,
        /// True when this is a subnet range rather than a single address.
        is_range: bool,
    },
    /// Range wider than allowed for threat-intel matching.
    TooBroad,
    /// Unsupported scope or unparseable value.
    Unsupported,
}

/// Maps a CrowdSec stream decision to an indicator (`readCrowdSecDecisionIndicator`).
pub fn read_crowdsec_decision_indicator(decision: &CrowdSecStreamDecision) -> DecisionIndicator {
    let scope = decision.scope.to_lowercase();
    if scope != "ip" && scope != "range" {
        return DecisionIndicator::Unsupported;
    }
    if decision.value.contains('/') {
        let Some(range) = read_indicator_range(&decision.value) else {
            return DecisionIndicator::Unsupported;
        };
        return match range.kind {
            RangeKind::TooBroad => DecisionIndicator::TooBroad,
            RangeKind::Range => DecisionIndicator::Match {
                indicator_type: range.indicator_type,
                value: range.value,
                is_range: true,
            },
            RangeKind::Address => DecisionIndicator::Match {
                indicator_type: range.indicator_type,
                value: range.value,
                is_range: false,
            },
        };
    }
    let Some(block) = network_address_block::parse(&decision.value) else {
        return DecisionIndicator::Unsupported;
    };
    if !network_address_block::is_single_address(&block) {
        return DecisionIndicator::Unsupported;
    }
    DecisionIndicator::Match {
        indicator_type: match block.family {
            AddressFamily::V4 => IPV4_ADDRESS,
            AddressFamily::V6 => IPV6_ADDRESS,
        },
        value: block.text,
        is_range: false,
    }
}

fn read_stored_date(text: &str) -> Option<DateTime<Utc>> {
    let trimmed = text.trim();
    if trimmed.len() == 10 {
        if let Ok(date) = NaiveDate::parse_from_str(trimmed, "%Y-%m-%d") {
            if let Some(dt) = date.and_hms_opt(0, 0, 0) {
                return Some(Utc.from_utc_datetime(&dt));
            }
        }
    }
    parse_datetime_str(trimmed).ok()
}

fn plural(count: usize, one: &str, many: &str) -> String {
    format!(
        "{} {}",
        count_in_words(count),
        if count == 1 { one } else { many }
    )
}

/// Polls a CrowdSec Local API decision stream and writes active/revoked indicator rows to
/// ClickHouse (`CrowdSecDecisionSource.poll`).
///
/// # Errors
///
/// When the feed is missing its Local API URL/key, LAPI cannot be read, or ClickHouse fails.
pub async fn poll_crowdsec(
    transport: &dyn ConnectorTransport,
    ch: &ClickHouseClient,
    feed: &CrowdSecFeed<'_>,
    now: DateTime<Utc>,
) -> Result<CrowdSecPollResult, String> {
    let Some(api_root_url) = feed.api_root_url.filter(|url| !url.trim().is_empty()) else {
        return Err("This CrowdSec feed has no Local API URL. Edit the feed and give the address its bouncers read, such as http://127.0.0.1:8080.".to_owned());
    };
    let full_read = is_crowdsec_full_read_due(read_crowdsec_feed_cursor(feed.cursor), now);
    let stream =
        CrowdSecDecisionStream::new(transport, api_root_url, feed.api_token.unwrap_or_default())?;
    let page = stream.read(full_read).await?;

    let version = u64::try_from(now.timestamp_millis().max(0)).unwrap_or(0);
    let confidence = feed.indicator_confidence;

    let mut result = CrowdSecPollResult {
        full_read,
        decisions: page.added.len(),
        unsupported: page.unreadable,
        cursor: full_read.then(|| {
            write_crowdsec_feed_cursor(CrowdSecFeedCursor {
                last_full_read_at: now,
            })
        }),
        ..CrowdSecPollResult::default()
    };

    let mut rows: Vec<Value> = Vec::new();
    let mut written: HashSet<String> = HashSet::new();
    let cap = max_indicator_date();

    for decision in &page.added {
        if is_oneuptime_decision(&decision.scenario) {
            result.own += 1;
            continue;
        }
        let (indicator_type, value, is_range) = match read_crowdsec_decision_indicator(decision) {
            DecisionIndicator::Match {
                indicator_type,
                value,
                is_range,
            } => (indicator_type, value, is_range),
            DecisionIndicator::TooBroad => {
                result.broad_ranges += 1;
                continue;
            }
            DecisionIndicator::Unsupported => {
                result.unsupported += 1;
                continue;
            }
        };
        let Some(duration_ms) = decision
            .duration_in_ms
            .filter(|ms| ms.is_finite() && *ms > 0.0)
        else {
            result.inactive += 1;
            continue;
        };
        if decision.simulated {
            result.inactive += 1;
            continue;
        }

        let stix_id = crowdsec_decision_indicator_id(&decision.id);
        let identity = format!("{stix_id}|{value}");
        if !written.insert(identity) {
            continue;
        }

        let valid_until = (now + Duration::milliseconds(duration_ms.min(4.0e15) as i64)).min(cap);
        let retention_date = valid_until + Duration::days(1);
        let labels: Vec<String> = [decision.origin.clone(), decision.decision_type.clone()]
            .into_iter()
            .filter(|label| !label.is_empty())
            .collect();

        rows.push(indicator_row(&IndicatorRow {
            project_id: feed.project_id,
            feed_id: feed.id,
            feed_name: feed.name,
            stix_id: &stix_id,
            indicator_type,
            indicator_value: &value,
            indicator_name: &decision.scenario,
            confidence,
            labels: &labels,
            valid_from: now,
            valid_until,
            revoked: false,
            version,
            retention_date,
            now,
        }));

        result.indicators += 1;
        if is_range {
            result.ranges += 1;
        }
    }

    let mut ended_set: HashSet<String> = HashSet::new();
    let mut ended_ids: Vec<String> = Vec::new();
    for decision in &page.deleted {
        if !is_oneuptime_decision(&decision.scenario) {
            let stix_id = crowdsec_decision_indicator_id(&decision.id);
            if ended_set.insert(stix_id.clone()) {
                ended_ids.push(stix_id);
            }
        }
    }

    for chunk in ended_ids.chunks(CROWDSEC_ENDED_DECISIONS_PER_READ) {
        let held = latest_versions_by_stix_ids(ch, (feed.project_id, feed.id), chunk).await?;
        for stored in held {
            let valid_until = parse_datetime_str(&stored.valid_until).ok();
            let identity = format!("{}|{}", stored.stix_id, stored.indicator_value);
            if stored.revoked
                || valid_until.is_some_and(|until| until <= now)
                || written.contains(&identity)
            {
                continue;
            }
            let stored_retention = read_stored_date(&stored.retention_date).unwrap_or(now);
            let retention_date = stored_retention.max(now + Duration::days(1));
            rows.push(indicator_row(&IndicatorRow {
                project_id: feed.project_id,
                feed_id: feed.id,
                feed_name: feed.name,
                stix_id: &stored.stix_id,
                indicator_type: &stored.indicator_type,
                indicator_value: &stored.indicator_value,
                indicator_name: &stored.indicator_name,
                confidence: stored.confidence,
                labels: &[],
                valid_from: now,
                valid_until: now,
                revoked: true,
                version,
                retention_date,
                now,
            }));
            result.ended += 1;
        }
    }

    if !rows.is_empty() {
        insert_indicator_rows(ch, &rows).await?;
    }

    Ok(result)
}

/// Human-readable summary shown in `ThreatIntelFeed.lastPollSummary`
/// (`CrowdSecDecisionSource.describeResult`).
pub fn describe_crowdsec_poll(result: &CrowdSecPollResult) -> String {
    let ranges = if result.ranges > 0 {
        format!(
            " ({})",
            plural(result.ranges, "address range", "address ranges")
        )
    } else {
        String::new()
    };
    let mut parts = vec![if result.full_read {
        format!(
            "Read every decision in force from CrowdSec: {}{ranges}",
            plural(result.indicators, "indicator", "indicators")
        )
    } else {
        format!(
            "Read {}{ranges} from CrowdSec",
            plural(result.indicators, "new decision", "new decisions")
        )
    }];
    if result.ended > 0 {
        parts.push(format!(
            "let go {} whose decision ended",
            plural(result.ended, "indicator", "indicators")
        ));
    }
    if result.own > 0 {
        parts.push(format!(
            "left out {} OneUptime made",
            plural(result.own, "decision", "decisions")
        ));
    }
    if result.broad_ranges > 0 {
        parts.push(format!(
            "skipped {} too broad to match",
            plural(result.broad_ranges, "address range", "address ranges")
        ));
    }
    if result.unsupported > 0 {
        parts.push(format!(
            "skipped {} OneUptime cannot match (not an address or a range)",
            plural(result.unsupported, "decision", "decisions")
        ));
    }
    if result.inactive > 0 {
        parts.push(format!(
            "skipped {} in simulation or with no time left",
            plural(result.inactive, "decision", "decisions")
        ));
    }
    format!("{}.", parts.join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_round_trips_and_enforces_24h_full_read_cadence() {
        let t0 = Utc.with_ymd_and_hms(2026, 10, 20, 12, 0, 0).single();
        assert!(t0.is_some());
        if let Some(t0) = t0 {
            let encoded = write_crowdsec_feed_cursor(CrowdSecFeedCursor {
                last_full_read_at: t0,
            });
            assert_eq!(
                encoded,
                "crowdsec-stream:full-read@2026-10-20T12:00:00.000Z"
            );
            let parsed = read_crowdsec_feed_cursor(Some(&encoded));
            assert_eq!(
                parsed,
                Some(CrowdSecFeedCursor {
                    last_full_read_at: t0
                })
            );
            assert!(is_crowdsec_full_read_due(None, t0));
            assert!(!is_crowdsec_full_read_due(parsed, t0 + Duration::hours(23)));
            assert!(is_crowdsec_full_read_due(parsed, t0 + Duration::hours(24)));
            assert!(is_crowdsec_full_read_due(parsed, t0 - Duration::seconds(1)));
        }
    }

    #[test]
    fn describes_full_and_incremental_polls_in_nodes_words() {
        assert_eq!(
            describe_crowdsec_poll(&CrowdSecPollResult {
                full_read: true,
                decisions: 5,
                indicators: 2,
                ranges: 1,
                ended: 1,
                own: 1,
                unsupported: 1,
                broad_ranges: 1,
                inactive: 1,
                cursor: None,
            }),
            "Read every decision in force from CrowdSec: 2 indicators (1 address range), let go 1 indicator whose decision ended, left out 1 decision OneUptime made, skipped 1 address range too broad to match, skipped 1 decision OneUptime cannot match (not an address or a range), skipped 1 decision in simulation or with no time left."
        );
        assert_eq!(
            describe_crowdsec_poll(&CrowdSecPollResult {
                full_read: false,
                decisions: 1,
                indicators: 1,
                ..CrowdSecPollResult::default()
            }),
            "Read 1 new decision from CrowdSec."
        );
    }
}
