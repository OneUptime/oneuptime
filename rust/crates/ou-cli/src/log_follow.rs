//! Log follow cursor advancement, idle backoff, Retry-After parsing, and bounded
//! FIFO deduplication matching `packages/CLI/Utils/LogFollow.ts` and
//! `packages/CLI/Commands/OperatorCommands.ts` (`#12464`).

use chrono::{DateTime, Duration, Utc};
use serde_json::Value;
use std::collections::{HashSet, VecDeque};

/// How far before the server's `Date` header the next poll starts (30 seconds).
pub const FOLLOW_OVERLAP_SECS: i64 = 30;
/// Maximum idle poll interval in seconds when no new lines match.
pub const FOLLOW_MAX_IDLE_INTERVAL_SECONDS: u64 = 30;
/// Maximum `Retry-After` wait honoured on HTTP 429 (5 minutes).
pub const FOLLOW_MAX_RETRY_AFTER_SECONDS: u64 = 5 * 60;
/// Bounded FIFO deduplication window size.
pub const FOLLOW_SEEN_LIMIT: usize = 5_000;

/// Bounded FIFO deduplicator for `oneuptime logs --follow`.
#[derive(Debug, Clone)]
pub struct LogFollowDeduper {
    limit: usize,
    set: HashSet<String>,
    order: VecDeque<String>,
}

impl LogFollowDeduper {
    /// Creates a new deduper retaining at most `limit` recently seen keys.
    pub fn new(limit: usize) -> Self {
        let cap = limit.max(1);
        Self {
            limit: cap,
            set: HashSet::with_capacity(cap.min(1024)),
            order: VecDeque::with_capacity(cap.min(1024)),
        }
    }

    /// Computes the stable dedup key for a log row (`<timeUnixNano|time>|<body>`).
    pub fn key_of(row: &Value) -> String {
        let ts = row
            .get("timeUnixNano")
            .and_then(|v| {
                v.as_str()
                    .map(str::to_string)
                    .or_else(|| v.as_i64().map(|n| n.to_string()))
                    .or_else(|| v.as_u64().map(|n| n.to_string()))
            })
            .filter(|s| !s.is_empty())
            .or_else(|| row.get("time").and_then(Value::as_str).map(str::to_string))
            .unwrap_or_default();
        let body = row.get("body").and_then(Value::as_str).unwrap_or_default();
        format!("{ts}|{body}")
    }

    /// Records `key`. Returns `true` if `key` has not been seen before, `false` if duplicate.
    pub fn insert(&mut self, key: String) -> bool {
        if self.set.contains(&key) {
            return false;
        }
        if self.order.len() >= self.limit {
            if let Some(evicted) = self.order.pop_front() {
                self.set.remove(&evicted);
            }
        }
        self.set.insert(key.clone());
        self.order.push_back(key);
        true
    }

    /// Convenience helper checking and recording a log row directly.
    pub fn insert_row(&mut self, row: &Value) -> bool {
        self.insert(Self::key_of(row))
    }

    /// Number of keys currently tracked.
    pub fn len(&self) -> usize {
        self.set.len()
    }

    /// Whether no keys have been tracked yet.
    pub fn is_empty(&self) -> bool {
        self.set.is_empty()
    }
}

/// Parses an HTTP `Date` header (RFC 2822) or ISO-8601 timestamp into UTC.
pub fn parse_server_date(value: Option<&str>) -> Option<DateTime<Utc>> {
    let raw = value?.trim();
    if raw.is_empty() {
        return None;
    }
    if let Ok(dt) = DateTime::parse_from_rfc2822(raw) {
        return Some(dt.with_timezone(&Utc));
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(raw) {
        return Some(dt.with_timezone(&Utc));
    }
    None
}

/// Parses a log row's `time` field into UTC.
pub fn parse_row_time(row: &Value) -> Option<DateTime<Utc>> {
    let raw = row.get("time").and_then(Value::as_str)?;
    DateTime::parse_from_rfc3339(raw)
        .ok()
        .map(|dt| dt.with_timezone(&Utc))
}

/// Advances the follow cursor monotonically (`LogFollow.ts::nextFollowCursor`).
/// Prefers `answered_at - 30s` (server clock minus overlap), falling back to
/// `newest_line_time`, and never moves backward before `cursor`.
pub fn next_follow_cursor(
    cursor: DateTime<Utc>,
    newest_line_time: Option<DateTime<Utc>>,
    answered_at: Option<DateTime<Utc>>,
) -> DateTime<Utc> {
    let candidate = if let Some(answered) = answered_at {
        Some(answered - Duration::seconds(FOLLOW_OVERLAP_SECS))
    } else {
        newest_line_time
    };
    match candidate {
        Some(next) if next > cursor => next,
        _ => cursor,
    }
}

/// Computes the next wait in seconds (`LogFollow.ts::nextFollowIntervalSeconds`):
/// resets to `base_interval` when lines were printed; otherwise doubles up to
/// `max(base_interval, 30)`.
pub fn next_follow_interval_seconds(
    last_interval: f64,
    base_interval: f64,
    printed_lines: usize,
) -> f64 {
    if printed_lines > 0 {
        return base_interval;
    }
    base_interval.max((last_interval * 2.0).min(FOLLOW_MAX_IDLE_INTERVAL_SECONDS as f64))
}

/// Parses `Retry-After` header (non-negative integer seconds or HTTP-date),
/// clamped to `0..=FOLLOW_MAX_RETRY_AFTER_SECONDS`. Returns `None` for invalid
/// values (negative, decimals, gibberish) so caller uses its own backoff.
pub fn parse_retry_after_seconds(value: Option<&str>, now: DateTime<Utc>) -> Option<u64> {
    let trimmed = value?.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.bytes().all(|b| b.is_ascii_digit()) {
        let secs: u64 = trimmed.parse().ok()?;
        return Some(secs.min(FOLLOW_MAX_RETRY_AFTER_SECONDS));
    }
    let until = parse_server_date(Some(trimmed))?;
    let diff = (until - now).num_seconds().max(0) as u64;
    Some(diff.min(FOLLOW_MAX_RETRY_AFTER_SECONDS))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use serde_json::json;

    #[test]
    fn deduper_evicts_oldest_at_limit() {
        let mut dedup = LogFollowDeduper::new(2);
        assert!(dedup.is_empty());
        assert!(dedup.insert_row(&json!({"timeUnixNano": "1", "body": "a"})));
        assert!(!dedup.insert_row(&json!({"timeUnixNano": "1", "body": "a"})));
        assert!(dedup.insert_row(&json!({"timeUnixNano": "2", "body": "b"})));
        assert_eq!(dedup.len(), 2);
        assert!(dedup.insert_row(&json!({"timeUnixNano": "3", "body": "c"})));
        assert_eq!(dedup.len(), 2);
        // Key 1 was evicted, so inserting it again returns true
        assert!(dedup.insert_row(&json!({"timeUnixNano": "1", "body": "a"})));
    }

    #[test]
    fn cursor_advances_monotonically_with_overlap() {
        let t0 = Utc
            .with_ymd_and_hms(2026, 12, 12, 12, 0, 0)
            .single()
            .unwrap_or_default();
        let t_server = t0 + Duration::seconds(90);
        assert_eq!(
            next_follow_cursor(t0, None, Some(t_server)),
            t0 + Duration::seconds(60)
        );
        // Server time earlier than cursor + 30s does not move backward
        assert_eq!(
            next_follow_cursor(t0, None, Some(t0 + Duration::seconds(10))),
            t0
        );
        // Without server Date, falls back to newest line time
        let t_line = t0 + Duration::seconds(45);
        assert_eq!(next_follow_cursor(t0, Some(t_line), None), t_line);
    }

    #[test]
    fn interval_backs_off_and_resets() {
        assert_eq!(next_follow_interval_seconds(2.0, 2.0, 0), 4.0);
        assert_eq!(next_follow_interval_seconds(16.0, 2.0, 0), 30.0);
        assert_eq!(next_follow_interval_seconds(30.0, 2.0, 1), 2.0);
        assert_eq!(next_follow_interval_seconds(45.0, 45.0, 0), 45.0);
        // `--interval 0.5`: half a second after a poll that printed, doubling when idle.
        assert_eq!(next_follow_interval_seconds(0.5, 0.5, 0), 1.0);
        assert_eq!(next_follow_interval_seconds(1.0, 0.5, 3), 0.5);
    }

    #[test]
    fn parses_dates_and_retry_after() {
        let now = Utc
            .with_ymd_and_hms(2026, 12, 12, 12, 0, 0)
            .single()
            .unwrap_or_default();
        assert_eq!(parse_retry_after_seconds(Some("12"), now), Some(12));
        assert_eq!(parse_retry_after_seconds(Some("999"), now), Some(300));
        assert_eq!(parse_retry_after_seconds(Some("-5"), now), None);
        assert_eq!(parse_retry_after_seconds(Some("1.5"), now), None);
        assert_eq!(parse_retry_after_seconds(Some("soon"), now), None);
        assert_eq!(
            parse_retry_after_seconds(Some("Sat, 12 Dec 2026 12:00:45 GMT"), now),
            Some(45)
        );
        assert!(parse_server_date(Some("Sat, 12 Dec 2026 12:00:45 GMT")).is_some());
        assert!(parse_server_date(Some("2026-12-12T12:00:45Z")).is_some());
        assert_eq!(parse_server_date(Some("   ")), None);
        assert_eq!(parse_retry_after_seconds(Some("   "), now), None);

        // Numeric timeUnixNano & fallback to time + FIFO eviction at limit
        assert_eq!(
            LogFollowDeduper::key_of(
                &serde_json::json!({ "timeUnixNano": 123456_u64, "body": "a" })
            ),
            "123456|a"
        );
        assert_eq!(
            LogFollowDeduper::key_of(&serde_json::json!({ "timeUnixNano": -5_i64, "body": "b" })),
            "-5|b"
        );
        assert_eq!(
            LogFollowDeduper::key_of(
                &serde_json::json!({ "timeUnixNano": "", "time": "2026-01-01T00:00:00Z", "body": "c" })
            ),
            "2026-01-01T00:00:00Z|c"
        );
        let mut dedup = LogFollowDeduper::new(2);
        assert!(dedup.insert("k1".to_string()));
        assert!(!dedup.insert("k1".to_string()));
        assert!(dedup.insert("k2".to_string()));
        assert!(dedup.insert("k3".to_string())); // evicts k1
        assert!(dedup.insert("k1".to_string())); // k1 accepted again after eviction

        // One that may keep none still keeps the last.
        let mut last = LogFollowDeduper::new(0);
        assert!(last.insert("a".to_string()));
        assert!(!last.insert("a".to_string()));
        assert!(last.insert("b".to_string()));
        assert!(last.insert("a".to_string()));
    }
}
