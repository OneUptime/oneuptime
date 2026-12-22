//! A list feed's poll (Node's `ThreatIntelListSource`): the list at the feed's https address -
//! abuse.ch's Feodo Tracker, the Emerging Threats blocklists, the Tor exit nodes, CrowdSec's
//! Console blocklists, a team's own list - read with [`super::indicator_list`], and the feed's
//! indicators kept the same as the list:
//!
//! - every value on the list is written as the latest version of its indicator, valid for
//!   [`LIST_VALID_DAYS`] days;
//! - every value the feed holds that the list no longer has is let go: a newer, revoked version,
//!   so it stops matching at once.
//!
//! A list that has not changed since its last write is not written again until half its validity
//! has passed, so an hourly poll of an unchanged list costs one download. The feed's cursor keeps
//! the list's hash and when it was written (`sha256:<hex>@<ISO date>`).

use super::indicator_list::{parse_indicator_list, IndicatorList};
use super::indicator_rows::{
    active_values_for_feed, indicator_row, insert_indicator_rows, IndicatorRow,
};
use super::stix_pattern::ParsedIndicatorValue;
use crate::security_threat_intel_lookup::{
    IPV4_RANGE_MIN_PREFIX_LENGTH, IPV6_RANGE_MIN_PREFIX_LENGTH,
};
use axum::http::Method;
use base64::Engine as _;
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_db_ch::ClickHouseClient;
use ou_security::log_parsers::js::{is_js_whitespace, js_date_parse, js_lower, js_prefix};
use ou_security_connectors::transport::{HttpRequest, MAX_QUOTED_BODY_LENGTH};
use ou_security_connectors::ConnectorTransport;
use sha2::{Digest, Sha256};
use std::time::Duration as StdDuration;
use uuid::Uuid;

/// The STIX id every value of a list feed is written under (`THREAT_INTEL_LIST_INDICATOR_ID`).
pub const LIST_INDICATOR_ID: &str = "list";
/// The most indicators one list holds (`THREAT_INTEL_LIST_MAX_INDICATORS`).
pub const LIST_MAX_INDICATORS: usize = 50_000;
/// How long a list's indicators stay active after the poll that last saw them
/// (`THREAT_INTEL_LIST_VALID_DAYS`).
pub const LIST_VALID_DAYS: i64 = 2;
/// How long one download may take (`THREAT_INTEL_LIST_REQUEST_TIMEOUT_IN_MS`).
pub const LIST_REQUEST_TIMEOUT: StdDuration = StdDuration::from_secs(60);
/// What a download asks for.
const ACCEPT: &str = "text/plain, text/csv;q=0.9, */*;q=0.5";
/// What the egress guard's refusals call the address (`targetLabel`).
const TARGET_LABEL: &str = "Threat intel list";

/// A list feed, as its poll reads it.
#[derive(Debug, Clone)]
pub struct ListFeed<'a> {
    /// The feed.
    pub id: Uuid,
    /// Its project.
    pub project_id: Uuid,
    /// Its name.
    pub name: &'a str,
    /// The list's address.
    pub list_url: Option<&'a str>,
    /// The user name and password the list is behind, when it is behind one.
    pub basic_auth: (Option<&'a str>, Option<&'a str>),
    /// How sure the feed's indicators are said to be.
    pub indicator_confidence: i64,
    /// The feed's cursor.
    pub cursor: Option<&'a str>,
}

/// What a poll did (`ListFeedPollResult`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ListPoll {
    /// Lines that were not empty or a comment.
    pub lines: usize,
    /// Indicators on the list now.
    pub indicators: usize,
    /// Of them, the address ranges.
    pub ranges: usize,
    /// Repeated values.
    pub duplicates: usize,
    /// Address ranges too broad to match, left out.
    pub broad_ranges: usize,
    /// Lines of no indicator.
    pub unsupported: usize,
    /// Indicators past the most a list keeps.
    pub over_limit: usize,
    /// The list is the one last written, so nothing was written.
    pub unchanged: bool,
    /// Values the feed held that the list no longer has.
    pub let_go: usize,
    /// The feed's new cursor, when the list was written.
    pub cursor: Option<String>,
}

/// A list's last write, as the feed's cursor keeps it (`ListCursor`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListCursor {
    /// The hash of its values.
    pub hash: String,
    /// When it was written.
    pub written_at: DateTime<Utc>,
}

/// `readListCursor`.
pub fn read_list_cursor(cursor: Option<&str>) -> Option<ListCursor> {
    let rest = cursor?.strip_prefix("sha256:")?;
    let (hash, written) = rest.split_once('@')?;
    let written_at = js_date_parse(written)?;
    (hash.chars().count() == 64).then(|| ListCursor {
        hash: hash.to_string(),
        written_at,
    })
}

/// `writeListCursor`.
pub fn write_list_cursor(cursor: &ListCursor) -> String {
    format!(
        "sha256:{}@{}",
        cursor.hash,
        cursor
            .written_at
            .to_rfc3339_opts(SecondsFormat::Millis, true)
    )
}

/// `hashListValues`: the values a list holds, sorted, so a list re-sorted or re-commented is the
/// same list.
pub fn hash_list_values(values: &[ParsedIndicatorValue]) -> String {
    let mut keys: Vec<String> = values
        .iter()
        .map(|value| format!("{}|{}", value.indicator_type, value.value))
        .collect();
    keys.sort();
    let mut hash = Sha256::new();
    for key in keys {
        hash.update(key.as_bytes());
        hash.update(b"\n");
    }
    hex::encode(hash.finalize())
}

/// `looksLikeWebPage`: a web page is not a list - an address that answers with a sign-in page or
/// an error page would otherwise read as a list of nothing and let every indicator go.
pub fn looks_like_web_page(text: &str) -> bool {
    let start = js_lower(js_prefix(text, 512).trim_start_matches(is_js_whitespace));
    start.starts_with("<!doctype html") || start.starts_with("<html")
}

/// `toLocaleString("en-US")` of a count: thousands apart with commas.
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

/// `plural`.
fn plural(count: usize, one: &str, many: &str) -> String {
    format!("{} {}", en_us(count), if count == 1 { one } else { many })
}

/// `download`: the list. A list behind a sign-in - CrowdSec's Console serves the blocklists a team
/// subscribes to as a raw IP list behind HTTP Basic Auth - is asked for with the feed's user name
/// and password, which never appear in its address.
///
/// # Errors
///
/// The address did not answer, or answered with an error.
pub async fn download(
    transport: &dyn ConnectorTransport,
    url: &str,
    (username, password): (Option<&str>, Option<&str>),
) -> Result<String, String> {
    let (username, password) = (username.unwrap_or_default(), password.unwrap_or_default());
    let mut request = HttpRequest::new(Method::GET, url, LIST_REQUEST_TIMEOUT)
        .labelled(TARGET_LABEL)
        .header("Accept", ACCEPT);
    if !username.is_empty() || !password.is_empty() {
        let encoded =
            base64::engine::general_purpose::STANDARD.encode(format!("{username}:{password}"));
        request = request.header("Authorization", format!("Basic {encoded}"));
    }
    let response = transport
        .send(request)
        .await
        .map_err(|error| error.message)?;
    if !response.is_success() {
        return Err(format!(
            "Data source responded with HTTP {}: {}",
            response.status,
            js_prefix(&response.body_text, MAX_QUOTED_BODY_LENGTH)
        ));
    }
    Ok(response.body_text)
}

/// `ThreatIntelListSource.poll`: see the module.
///
/// # Errors
///
/// Why the list was not read, in the words the feed shows.
pub async fn poll_list(
    transport: &dyn ConnectorTransport,
    ch: &ClickHouseClient,
    feed: &ListFeed<'_>,
    now: DateTime<Utc>,
) -> Result<ListPoll, String> {
    let Some(url) = feed.list_url.filter(|url| !url.is_empty()) else {
        return Err(
            "This list feed has no list URL. Edit the feed and add the address of the list."
                .to_string(),
        );
    };
    let text = download(transport, url, feed.basic_auth).await?;
    if looks_like_web_page(&text) {
        return Err("The list URL answered with a web page, not a list of indicators. Check the address: it should download a text file with one IP address, domain, URL or file hash a line.".to_string());
    }
    let parsed: IndicatorList = parse_indicator_list(&text, LIST_MAX_INDICATORS);
    if parsed.values.is_empty() && parsed.unsupported + parsed.broad_ranges > 0 {
        let broad = if parsed.broad_ranges > 0 {
            format!(
                " ({} too broad to match)",
                plural(
                    parsed.broad_ranges,
                    "address range is",
                    "address ranges are"
                )
            )
        } else {
            String::new()
        };
        return Err(format!(
            "The list has {} but no IP address, address range, domain, URL or file hash OneUptime can match{broad}. Check that the address downloads a list with one indicator a line.",
            plural(parsed.unsupported + parsed.broad_ranges, "line", "lines")
        ));
    }
    let mut result = ListPoll {
        lines: parsed.lines,
        indicators: parsed.values.len(),
        ranges: parsed.ranges,
        duplicates: parsed.duplicates,
        broad_ranges: parsed.broad_ranges,
        unsupported: parsed.unsupported,
        over_limit: parsed.over_limit,
        ..ListPoll::default()
    };
    let hash = hash_list_values(&parsed.values);
    let refresh_after = Duration::milliseconds(LIST_VALID_DAYS * 24 * 60 * 60 * 1000 / 2);
    if let Some(previous) = read_list_cursor(feed.cursor) {
        if previous.hash == hash
            && now - previous.written_at < refresh_after
            && previous.written_at <= now
        {
            result.unchanged = true;
            return Ok(result);
        }
    }
    let version = u64::try_from(now.timestamp_millis()).unwrap_or_default();
    let valid_until = now + Duration::days(LIST_VALID_DAYS);
    // Later than any version this feed wrote before (each kept a day past its validity).
    let retention_date = valid_until + Duration::days(1);
    let held = active_values_for_feed(
        ch,
        (feed.project_id, feed.id),
        LIST_INDICATOR_ID,
        now,
        LIST_MAX_INDICATORS * 2,
    )
    .await?;
    let on_list: std::collections::HashSet<&str> = parsed
        .values
        .iter()
        .map(|value| value.value.as_str())
        .collect();
    let row = |indicator_type: &str, indicator_value: &str, revoked: bool| {
        indicator_row(&IndicatorRow {
            project_id: feed.project_id,
            feed_id: feed.id,
            feed_name: feed.name,
            stix_id: LIST_INDICATOR_ID,
            indicator_type,
            indicator_value,
            indicator_name: "",
            confidence: feed.indicator_confidence,
            labels: &[],
            valid_from: now,
            valid_until: if revoked { now } else { valid_until },
            revoked,
            version,
            retention_date,
            now,
        })
    };
    let mut rows: Vec<serde_json::Value> = parsed
        .values
        .iter()
        .map(|value| row(value.indicator_type, &value.value, false))
        .collect();
    for value in &held {
        if on_list.contains(value.indicator_value.as_str()) {
            continue;
        }
        rows.push(row(&value.indicator_type, &value.indicator_value, true));
        result.let_go += 1;
    }
    insert_indicator_rows(ch, &rows).await?;
    result.cursor = Some(write_list_cursor(&ListCursor {
        hash,
        written_at: now,
    }));
    Ok(result)
}

/// `describeResult`: what a poll did, in the words the feed's Last poll shows.
pub fn describe_list_poll(result: &ListPoll) -> String {
    let ranges = if result.ranges > 0 {
        format!(
            " ({})",
            plural(result.ranges, "address range", "address ranges")
        )
    } else {
        String::new()
    };
    let mut parts = vec![if result.unchanged {
        format!(
            "The list has not changed: {}{ranges}",
            plural(result.indicators, "indicator", "indicators")
        )
    } else {
        format!(
            "Read {}{ranges} from the list",
            plural(result.indicators, "indicator", "indicators")
        )
    }];
    if result.let_go > 0 {
        parts.push(format!(
            "revoked {} no longer on it",
            plural(result.let_go, "indicator", "indicators")
        ));
    }
    if result.broad_ranges > 0 {
        parts.push(format!(
            "skipped {} too broad to match (wider than /{IPV4_RANGE_MIN_PREFIX_LENGTH}, or /{IPV6_RANGE_MIN_PREFIX_LENGTH} for IPv6)",
            plural(result.broad_ranges, "address range", "address ranges")
        ));
    }
    if result.unsupported > 0 {
        parts.push(format!(
            "skipped {} OneUptime cannot match (a word, or a line too long)",
            plural(result.unsupported, "line", "lines")
        ));
    }
    if result.over_limit > 0 {
        parts.push(format!(
            "left out {} past the first {}",
            plural(result.over_limit, "indicator", "indicators"),
            en_us(LIST_MAX_INDICATORS)
        ));
    }
    format!("{}.", parts.join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::threat_intel::indicator_types::{DOMAIN_NAME, IPV4_ADDRESS};
    use chrono::TimeZone;

    #[test]
    fn a_cursor_keeps_the_lists_hash_and_when_it_was_written() {
        let at = Utc
            .with_ymd_and_hms(2026, 12, 1, 8, 30, 0)
            .single()
            .unwrap_or_default();
        let cursor = ListCursor {
            hash: "f".repeat(64),
            written_at: at,
        };
        let written = write_list_cursor(&cursor);
        assert_eq!(
            written,
            format!("sha256:{}@2026-12-01T08:30:00.000Z", "f".repeat(64))
        );
        assert_eq!(read_list_cursor(Some(&written)), Some(cursor));
        assert_eq!(
            read_list_cursor(Some("sha256:abc@2026-12-01T08:30:00.000Z")),
            None
        );
        assert_eq!(read_list_cursor(Some("2026-12-01T08:30:00.000Z")), None);
        assert_eq!(read_list_cursor(None), None);
    }

    #[test]
    fn a_list_re_sorted_is_the_same_list() {
        let value = |indicator_type, value: &str| ParsedIndicatorValue {
            indicator_type,
            value: value.to_string(),
        };
        let one = hash_list_values(&[
            value(IPV4_ADDRESS, "198.51.100.7"),
            value(DOMAIN_NAME, "x.example"),
        ]);
        let other = hash_list_values(&[
            value(DOMAIN_NAME, "x.example"),
            value(IPV4_ADDRESS, "198.51.100.7"),
        ]);
        assert_eq!(one, other);
        assert_eq!(one.len(), 64);
        assert_ne!(
            one,
            hash_list_values(&[value(IPV4_ADDRESS, "198.51.100.7")])
        );
    }

    #[test]
    fn a_poll_is_described_in_nodes_words() {
        assert_eq!(
            describe_list_poll(&ListPoll {
                indicators: 12_345,
                ranges: 1,
                let_go: 2,
                broad_ranges: 1,
                unsupported: 3,
                over_limit: 4,
                ..ListPoll::default()
            }),
            "Read 12,345 indicators (1 address range) from the list, revoked 2 indicators no longer on it, skipped 1 address range too broad to match (wider than /8, or /16 for IPv6), skipped 3 lines OneUptime cannot match (a word, or a line too long), left out 4 indicators past the first 50,000."
        );
        assert_eq!(
            describe_list_poll(&ListPoll {
                indicators: 1,
                unchanged: true,
                ..ListPoll::default()
            }),
            "The list has not changed: 1 indicator."
        );
        assert!(looks_like_web_page(" <!doctype html>"));
        assert!(!looks_like_web_page("198.51.100.7\n"));
    }
}
