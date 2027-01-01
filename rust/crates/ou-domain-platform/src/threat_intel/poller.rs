//! `ThreatIntel:PollThreatIntelFeeds` (Node's `ThreatIntelFeedPoller`): every enabled feed that is
//! due - one poll interval after its last poll - reads its source: a list at an https address
//! ([`super::list_source`]), Google SecOps IOC matches ([`super::google_secops_source`]), a
//! CrowdSec Local API decision stream ([`super::crowdsec_source`]), or a TAXII collection, below.
//!
//! Every minute the job takes the projects with a feed due, eight at a time, and each project's
//! due feeds in turn, the longest overdue first, while the job has time; a feed left over is still
//! due next minute and goes on from its own cursor. A poll that fails says why on the feed and
//! changes nothing else, but the page token it held, a failing fetch being how an expired one
//! shows.
//!
//! A TAXII feed fetches the STIX objects of its collection added after its cursor, at most
//! [`MAX_PAGES_PER_POLL`] pages of [`TAXII_PAGE_SIZE`] a poll, reads the indicator patterns this
//! server matches into indicator rows, and writes them. The cursor is the
//! `X-TAXII-Date-Added-Last` of the last page - the spec's own resume point - so a large first
//! read goes on over polls; a server that sends no such header keeps the next page's token
//! instead, and a collection read to its end moves the cursor to a minute before the poll.
//! Withdrawals are written, never skipped: a revoked indicator, or one whose validity has passed,
//! is a newer version that makes the older one inactive, and a value an updated pattern no longer
//! holds, or whose updated pattern is none this server reads, gets a revoked version of its own.
//! An indicator that comes to be below the feed's minimum confidence is let go
//! (`let_go`), and taken in again when it is not below it any more.

use super::crowdsec_source::{describe_crowdsec_poll, poll_crowdsec, CrowdSecFeed};
use super::enricher::invalidate_project_cache;
use super::google_secops_source::{
    describe_google_secops_poll, poll_google_secops, GoogleSecOpsFeed,
};
use super::indicator_range::is_indicator_range;
use super::indicator_rows::{
    insert_indicator_rows, latest_versions_by_stix_ids, IndicatorRow, StoredVersion,
};
use super::let_go::{let_go_below_minimum, let_go_of_what_no_feed_keeps};
use super::list_source::{describe_list_poll, poll_list, ListFeed};
use super::stix_pattern::parse_stix_pattern;
use super::taxii::TaxiiClient;
use crate::security_data_hooks::common::{date_text, id_of, now as js_now, select, table, text_of};
use crate::security_event_rows::time_ordered_id;
use crate::security_project_turns::{give_turns_every, Turn};
use chrono::{DateTime, Duration, NaiveDate, NaiveDateTime, TimeZone, Utc};
use ou_config::should_block_private_addresses;
use ou_db_ch::{format_clickhouse_datetime, format_clickhouse_datetime64, ClickHouseClient};
use ou_db_pg::{InteractionProps, PgRow};
use ou_http_kit::outbound_user_agent;
use ou_runtime::job_failures::one_failed;
use ou_security::log_parsers::js::js_date_parse;
use ou_security_connectors::redaction::short_error_text;
use ou_security_connectors::transport::GuardedTransport;
use ou_security_connectors::ConnectorTransport;
use ou_telemetry::kept_names::kept_name;
use ou_workers::ExecutorDeps;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration as StdDuration;
use tokio::time::Instant;
use uuid::Uuid;

/// How many projects' feeds are polled at once (`maxConcurrentProjects`).
pub const MAX_CONCURRENT_PROJECTS: usize = 8;
/// The TAXII page size asked for; servers may serve less (`TAXII_PAGE_SIZE`).
pub const TAXII_PAGE_SIZE: usize = 500;
/// Pages fetched per feed per poll (`MAX_PAGES_PER_POLL`).
pub const MAX_PAGES_PER_POLL: usize = 10;
/// The overlap of a cursor moved to the poll's time (`CURSOR_OVERLAP_IN_MINUTES`).
const CURSOR_OVERLAP_IN_MINUTES: i64 = 1;
/// A feed's poll interval when it names none (`THREAT_INTEL_DEFAULT_POLL_INTERVAL_IN_MINUTES`).
pub const DEFAULT_POLL_INTERVAL_IN_MINUTES: i64 = 60;
/// How long an indicator is valid when it does not say (`THREAT_INTEL_DEFAULT_VALID_DAYS`).
pub const DEFAULT_VALID_DAYS: i64 = 365;
/// How far the stored versions of one version of a STIX object may be from it. They are the
/// milliseconds at which the object was modified, and one more each time the feed lets the
/// object go or takes it in again.
const STEPS_OF_ONE_VERSION: u64 = 1000;

/// The feed types (`ThreatIntelFeedType`).
pub mod feed_types {
    /// A TAXII 2.1 collection; a feed saved before there were sources is one.
    pub const TAXII: &str = "taxii";
    /// A list at an https address.
    pub const LIST: &str = "list";
    /// Google SecOps's IOC matches.
    pub const GOOGLE_SECOPS: &str = "google-secops";
    /// A CrowdSec Local API's decisions.
    pub const CROWDSEC: &str = "crowdsec";
}

/// The latest a STIX date is kept as (`MAX_INDICATOR_DATE_MILLIS`): ClickHouse's dates end, and
/// feeds write 9999-12-31 for "never".
fn max_indicator_date() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2100, 1, 1, 0, 0, 0)
        .single()
        .unwrap_or(DateTime::<Utc>::MAX_UTC)
}

/// The columns a turn reads of a feed (`THREAT_INTEL_POLL_FEED_SELECT`).
const FEED_COLUMNS: [&str; 17] = [
    "_id",
    "projectId",
    "name",
    "feedType",
    "apiRootUrl",
    "collectionId",
    "listUrl",
    "indicatorConfidence",
    "securityEventConnectionId",
    "apiToken",
    "basicAuthUsername",
    "basicAuthPassword",
    "minimumConfidence",
    "pollIntervalInMinutes",
    "lastPolledAt",
    "cursor",
    "nextPageToken",
];

/// The columns that say what a feed reads and what it makes of it: those with which an update
/// sets the feed back to the start of its source
/// (`crate::security_data_hooks::threat_intel_feed`).
const READ_BY_COLUMNS: [&str; 7] = [
    "apiRootUrl",
    "collectionId",
    "listUrl",
    "securityEventConnectionId",
    "apiToken",
    "minimumConfidence",
    "indicatorConfidence",
];

/// A feed, as a poll reads it.
#[derive(Debug, Clone)]
pub struct Feed {
    row: PgRow,
    /// The feed.
    pub id: Uuid,
    /// Its project.
    pub project_id: Uuid,
}

impl Feed {
    fn of(row: PgRow) -> Option<Self> {
        Some(Self {
            id: Uuid::parse_str(&id_of(&row, "_id")?).ok()?,
            project_id: Uuid::parse_str(&id_of(&row, "projectId")?).ok()?,
            row,
        })
    }

    fn text(&self, column: &str) -> Option<&str> {
        text_of(&self.row, column).filter(|text| !text.is_empty())
    }

    fn uuid(&self, column: &str) -> Option<Uuid> {
        id_of(&self.row, column).and_then(|id| Uuid::parse_str(&id).ok())
    }

    fn number(&self, column: &str) -> Option<i64> {
        match self.row.get(column) {
            Some(Value::Number(number)) => number.as_f64().map(|n| n as i64),
            Some(Value::String(text)) => text.trim().parse().ok(),
            _ => None,
        }
    }

    /// `readThreatIntelFeedType`.
    fn feed_type(&self) -> &'static str {
        match self.text("feedType") {
            Some(feed_types::LIST) => feed_types::LIST,
            Some(feed_types::GOOGLE_SECOPS) => feed_types::GOOGLE_SECOPS,
            Some(feed_types::CROWDSEC) => feed_types::CROWDSEC,
            _ => feed_types::TAXII,
        }
    }

    /// `getThreatIntelFeedDueTime`: one poll interval after its last poll; at once for a feed
    /// never polled.
    fn due_at(&self) -> DateTime<Utc> {
        let Some(last) = self
            .row
            .get("lastPolledAt")
            .and_then(crate::security_data_hooks::common::date_of)
        else {
            return DateTime::<Utc>::MIN_UTC;
        };
        let interval = self
            .number("pollIntervalInMinutes")
            .filter(|minutes| *minutes != 0)
            .unwrap_or(DEFAULT_POLL_INTERVAL_IN_MINUTES)
            .max(1);
        last + Duration::minutes(interval)
    }
}

/// What a pass over the due feeds did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PollsPass {
    /// The projects with a feed due.
    pub projects: u64,
    /// The feeds polled, whatever the poll came to.
    pub polled: u64,
    /// The polls that failed.
    pub failed: u64,
    /// The due feeds left for the next minute, the job's time being up.
    pub left: u64,
}

impl PollsPass {
    fn add(&mut self, other: Self) {
        self.polled += other.polled;
        self.failed += other.failed;
        self.left += other.left;
    }
}

/// What a TAXII poll did (`FeedPollResult`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TaxiiPoll {
    /// Pages fetched.
    pub pages: usize,
    /// STIX objects fetched.
    pub objects_fetched: usize,
    /// Indicator values written.
    pub indicator_rows_ingested: usize,
    /// Of the values written as active, the address ranges.
    pub ranges_ingested: usize,
    /// Patterns this server does not read.
    pub unsupported_patterns: usize,
    /// Indicators below the feed's minimum confidence.
    pub filtered_by_confidence: usize,
    /// Revocations and already expired updates, written as withdrawals.
    pub dead_on_arrival: usize,
    /// Withdrawals written for values an updated pattern dropped.
    pub values_retracted: usize,
    /// Values the feed held that are below its minimum confidence now.
    pub let_go: usize,
    /// Whether the collection was read to its end.
    pub drained: bool,
}

/// What one STIX object is to a feed (`StixIndicatorOutcome`).
#[derive(Debug, Clone, PartialEq)]
pub enum StixOutcome {
    /// Rows to write.
    Ingested {
        /// The rows.
        rows: Vec<Value>,
        /// The object's id.
        stix_id: String,
        /// Its version.
        version: u64,
        /// Whether it arrives inactive: revoked, or its validity passed.
        dead_on_arrival: bool,
    },
    /// A pattern this server does not read.
    Unsupported {
        /// The object's id; empty for one without.
        stix_id: String,
        /// Its version.
        version: u64,
    },
    /// Below the feed's minimum confidence.
    Filtered {
        /// The object's id.
        stix_id: String,
        /// Its version.
        version: u64,
        /// Its confidence.
        confidence: i64,
    },
    /// Not an indicator.
    NotIndicator,
}

/// What the parse of a STIX object knows of its feed (`StixParseContext`).
#[derive(Debug, Clone)]
pub struct StixContext<'a> {
    /// The project.
    pub project_id: Uuid,
    /// The feed.
    pub feed_id: Uuid,
    /// Its name.
    pub feed_name: &'a str,
    /// The least confidence an indicator it keeps may have.
    pub minimum_confidence: i64,
}

/// `parseStixDate`: a date as `new Date` reads it, when it is one.
fn stix_date(value: Option<&Value>) -> Option<DateTime<Utc>> {
    value
        .and_then(Value::as_str)
        .filter(|text| !text.trim().is_empty())
        .and_then(js_date_parse)
}

fn clamp_to_clickhouse_range(at: DateTime<Utc>) -> DateTime<Utc> {
    at.min(max_indicator_date())
}

/// `parseStixIndicator`: one STIX object as the rows of the values its pattern names (one per
/// value, each under the object's id), or why it gives none. A revocation and an update whose
/// validity has passed are written, as newer versions, with a retention that outlives what they
/// mask.
pub fn parse_stix_indicator(
    object: &Map<String, Value>,
    context: &StixContext<'_>,
    now: DateTime<Utc>,
) -> StixOutcome {
    if object.get("type").and_then(Value::as_str) != Some("indicator") {
        return StixOutcome::NotIndicator;
    }
    let stix_id = kept_name(js_text(object.get("id")).trim()).to_string();
    let version = u64::try_from(
        stix_date(object.get("modified"))
            .or_else(|| stix_date(object.get("created")))
            .unwrap_or(now)
            .timestamp_millis(),
    )
    .unwrap_or_default();
    let pattern_type = match object.get("pattern_type") {
        None | Some(Value::Null) => "stix".to_string(),
        value => js_text(value),
    };
    if stix_id.is_empty() || pattern_type != "stix" {
        return StixOutcome::Unsupported { stix_id, version };
    }
    let Some(values) = parse_stix_pattern(&js_text(object.get("pattern"))) else {
        return StixOutcome::Unsupported { stix_id, version };
    };
    let revoked = object.get("revoked") == Some(&Value::Bool(true));
    let confidence = js_number(object.get("confidence"))
        .filter(|confidence| confidence.is_finite())
        .map_or(0, |confidence| (confidence.trunc() as i64).clamp(0, 100));
    // An unscored indicator passes; a revocation is a withdrawal, never filtered.
    if !revoked
        && context.minimum_confidence > 0
        && confidence > 0
        && confidence < context.minimum_confidence
    {
        return StixOutcome::Filtered {
            stix_id,
            version,
            confidence,
        };
    }
    let valid_from = clamp_to_clickhouse_range(
        stix_date(object.get("valid_from"))
            .or_else(|| stix_date(object.get("created")))
            .unwrap_or(now),
    );
    let valid_until = clamp_to_clickhouse_range(
        stix_date(object.get("valid_until"))
            .unwrap_or_else(|| valid_from + Duration::days(DEFAULT_VALID_DAYS)),
    );
    let dead_on_arrival = revoked || valid_until <= now;
    let labels: Vec<String> = object
        .get("labels")
        .and_then(Value::as_array)
        .map(|labels| {
            labels
                .iter()
                .filter_map(Value::as_str)
                .filter(|label| !label.trim().is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let indicator_name = js_text(object.get("name"));
    let retention_date = if dead_on_arrival {
        (valid_until + Duration::days(1)).max(now + Duration::days(DEFAULT_VALID_DAYS + 1))
    } else {
        valid_until + Duration::days(1)
    };
    let rows = values
        .iter()
        .map(|value| {
            super::indicator_rows::indicator_row(&IndicatorRow {
                project_id: context.project_id,
                feed_id: context.feed_id,
                feed_name: context.feed_name,
                stix_id: &stix_id,
                indicator_type: value.indicator_type,
                indicator_value: &value.value,
                indicator_name: &indicator_name,
                confidence,
                labels: &labels,
                valid_from,
                valid_until,
                revoked,
                version,
                retention_date,
                now,
            })
        })
        .collect();
    StixOutcome::Ingested {
        rows,
        stix_id,
        version,
        dead_on_arrival,
    }
}

/// `String(value || "")`: text as JavaScript makes it of a JSON value, none for a falsy one.
fn js_text(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null | Value::Bool(false)) => String::new(),
        Some(Value::String(text)) => text.clone(),
        Some(Value::Number(number)) if number.as_f64() == Some(0.0) => String::new(),
        Some(Value::Number(number)) => number.to_string(),
        Some(Value::Bool(true)) => "true".to_string(),
        Some(other) => other.to_string(),
    }
}

/// `Number(value)` of a JSON value.
fn js_number(value: Option<&Value>) -> Option<f64> {
    match value? {
        Value::Number(number) => number.as_f64(),
        Value::String(text) => {
            let parsed = ou_security::log_parsers::js::js_string_to_number(text);
            (!parsed.is_nan()).then_some(parsed)
        }
        Value::Bool(true) => Some(1.0),
        Value::Bool(false) | Value::Null => Some(0.0),
        _ => None,
    }
}

/// A STIX object of a page, for reconciling it with what is stored (`PageObjectInfo`).
struct PageObject {
    stix_id: String,
    version: u64,
    kept: Kept,
}

/// What a feed keeps of a STIX object.
enum Kept {
    /// These values; none of an object whose pattern is not read.
    Values {
        values: HashSet<String>,
        /// Whether they are active: neither revoked nor over.
        are_active: bool,
    },
    /// Nothing: it has this confidence, below the feed's minimum.
    Nothing { confidence: i64 },
}

impl PageObject {
    /// Whether `stored` is of a newer version of the object than this one.
    fn is_older_than(&self, stored: &StoredVersion) -> bool {
        stored.version >= self.version.saturating_add(STEPS_OF_ONE_VERSION)
    }

    /// The version that comes after both this one and what is stored of it.
    fn next_version(&self, stored: &StoredVersion) -> u64 {
        self.version.max(stored.version.saturating_add(1))
    }
}

/// Whether what is stored is over at `now`, by its own end or because the feed let it go.
fn is_over(stored: &StoredVersion, now: DateTime<Utc>) -> bool {
    clickhouse_date(&stored.valid_until).is_some_and(|until| until <= now)
}

/// What the reconciling of a page added to it.
#[derive(Debug, Default)]
struct Reconciled {
    /// Withdrawals of values that an updated pattern dropped.
    retracted: usize,
    /// Values let go because an update is below the feed's minimum confidence.
    let_go: usize,
}

/// A date as ClickHouse writes one - `2027-01-01 00:00:00`, with a fraction for a `DateTime64`,
/// or a day alone - read as the server's own, UTC, as `new Date` reads it on a server.
fn clickhouse_date(text: &str) -> Option<DateTime<Utc>> {
    let text = text.trim();
    NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M:%S%.f")
        .ok()
        .map(|at| at.and_utc())
        .or_else(|| {
            NaiveDate::parse_from_str(text, "%Y-%m-%d")
                .ok()
                .and_then(|day| day.and_hms_opt(0, 0, 0))
                .map(|at| at.and_utc())
        })
        .or_else(|| js_date_parse(text))
}

/// `reconcileWithStoredVersions`: a page's STIX objects against what is stored of them, before
/// the page is written.
///
/// - Of an object the page has two versions of, the newest is written.
/// - Each object's retention is raised to its stored ceiling, so a newer version never lands in
///   an earlier retention partition than one it masks.
/// - A value that the feed had let go, and that the object it keeps now names, is written as a
///   newer version than that.
/// - A withdrawal is added for each stored value that an object's newest pattern no longer
///   holds, and each stored value of an object below the feed's minimum confidence is let go.
async fn reconcile_with_stored_versions(
    ch: &ClickHouseClient,
    context: &StixContext<'_>,
    page_rows: &mut Vec<Value>,
    page_objects: &[PageObject],
    now: DateTime<Utc>,
) -> Result<Reconciled, String> {
    let mut reconciled = Reconciled::default();
    let mut newest: HashMap<&str, &PageObject> = HashMap::new();
    for object in page_objects {
        match newest.get(object.stix_id.as_str()) {
            Some(existing) if existing.version >= object.version => {}
            _ => {
                newest.insert(object.stix_id.as_str(), object);
            }
        }
    }
    let object_of = |row: &Value| {
        let stix_id = row.get("stixId").and_then(Value::as_str);
        stix_id.and_then(|id| newest.get(id).copied())
    };
    page_rows.retain(|row| {
        let version = row.get("version").and_then(Value::as_u64);
        object_of(row).is_some_and(|object| Some(object.version) == version)
    });
    let stix_ids: Vec<String> = newest.keys().map(|id| (*id).to_string()).collect();
    let stored: Vec<StoredVersion> =
        latest_versions_by_stix_ids(ch, (context.project_id, context.feed_id), &stix_ids).await?;
    if stored.is_empty() {
        return Ok(reconciled);
    }
    let mut ceilings: HashMap<&str, DateTime<Utc>> = HashMap::new();
    for version in &stored {
        let Some(retention) = clickhouse_date(&version.retention_date) else {
            continue;
        };
        let ceiling = ceilings
            .entry(version.stix_id.as_str())
            .or_insert(retention);
        if retention > *ceiling {
            *ceiling = retention;
        }
    }
    let identities: HashMap<(&str, &str), &StoredVersion> = stored
        .iter()
        .map(|version| {
            let identity = (version.stix_id.as_str(), version.indicator_value.as_str());
            (identity, version)
        })
        .collect();
    for row in page_rows.iter_mut() {
        let text = |key: &str| row.get(key).and_then(Value::as_str).unwrap_or_default();
        let own = clickhouse_date(text("retentionDate"));
        let ceiling = ceilings.get(text("stixId")).copied();
        let held = identities.get(&(text("stixId"), text("indicatorValue")));
        let next = match (object_of(row), held) {
            (Some(object), Some(held))
                if matches!(
                    object.kept,
                    Kept::Values {
                        are_active: true,
                        ..
                    }
                ) && !held.revoked
                    && is_over(held, now)
                    && !object.is_older_than(held) =>
            {
                Some(object.next_version(held))
            }
            _ => None,
        };
        if let Some(ceiling) = ceiling.filter(|ceiling| own.is_some_and(|own| *ceiling > own)) {
            row["retentionDate"] = json!(format_clickhouse_datetime(ceiling));
        }
        if let Some(next) = next {
            row["version"] = json!(next);
        }
    }
    let withdrawn = |held: &StoredVersion| {
        json!({
            "_id": time_ordered_id(),
            "createdAt": format_clickhouse_datetime(now),
            "projectId": context.project_id.to_string(),
            "feedId": context.feed_id.to_string(),
            "feedName": context.feed_name,
            "stixId": held.stix_id,
            "indicatorType": held.indicator_type,
            "indicatorValue": held.indicator_value,
            "indicatorName": held.indicator_name,
            "confidence": held.confidence,
            "stixLabels": [],
            // Carried through as ClickHouse wrote them.
            "validFrom": held.valid_from,
            "validUntil": held.valid_until,
            "retentionDate": held.retention_date,
        })
    };
    for held in &stored {
        let Some(object) = newest.get(held.stix_id.as_str()) else {
            continue;
        };
        match &object.kept {
            Kept::Values { values, .. } => {
                if held.version >= object.version || values.contains(&held.indicator_value) {
                    continue;
                }
                let stored_retention = clickhouse_date(&held.retention_date).unwrap_or(now);
                let retention = stored_retention.max(now + Duration::days(DEFAULT_VALID_DAYS + 1));
                let mut row = withdrawn(held);
                row["revoked"] = json!(true);
                row["version"] = json!(object.version);
                row["retentionDate"] = json!(format_clickhouse_datetime(retention));
                page_rows.push(row);
                reconciled.retracted += 1;
            }
            Kept::Nothing { confidence } => {
                if held.revoked || is_over(held, now) || object.is_older_than(held) {
                    continue;
                }
                let mut row = withdrawn(held);
                row["confidence"] = json!(confidence);
                row["validUntil"] = json!(format_clickhouse_datetime64(now));
                row["revoked"] = json!(false);
                row["version"] = json!(object.next_version(held));
                page_rows.push(row);
                reconciled.let_go += 1;
            }
        }
    }
    Ok(reconciled)
}

/// `buildPollSummary`.
fn taxii_summary(result: &TaxiiPoll, has_cursor: bool, has_token: bool) -> String {
    let s = |count: usize| if count == 1 { "" } else { "s" };
    let ranges = if result.ranges_ingested > 0 {
        format!(
            " ({} address range{})",
            result.ranges_ingested,
            s(result.ranges_ingested)
        )
    } else {
        String::new()
    };
    let mut parts = vec![
        format!(
            "Fetched {} STIX object{} across {} page{}",
            result.objects_fetched,
            s(result.objects_fetched),
            result.pages,
            s(result.pages)
        ),
        format!(
            "ingested {} indicator value{}{ranges}",
            result.indicator_rows_ingested,
            s(result.indicator_rows_ingested)
        ),
    ];
    if result.unsupported_patterns > 0 {
        parts.push(format!(
            "skipped {} unsupported patterns",
            result.unsupported_patterns
        ));
    }
    if result.filtered_by_confidence > 0 {
        parts.push(format!(
            "{} below minimum confidence",
            result.filtered_by_confidence
        ));
    }
    if result.let_go > 0 {
        parts.push(format!(
            "let go {} stored value{} below minimum confidence",
            result.let_go,
            s(result.let_go)
        ));
    }
    if result.dead_on_arrival > 0 {
        parts.push(format!(
            "{} already inactive (revoked or expired) ingested as deactivations",
            result.dead_on_arrival
        ));
    }
    if result.values_retracted > 0 {
        parts.push(format!(
            "retracted {} value{} dropped by updated patterns",
            result.values_retracted,
            s(result.values_retracted)
        ));
    }
    if !result.drained {
        parts.push(if has_cursor {
            "more pages remain; the next poll continues from the cursor".to_string()
        } else if has_token {
            "more pages remain; the next poll continues from the saved page token".to_string()
        } else {
            "more pages remain but the server provided no resume point (no next token or X-TAXII-Date-Added-Last header); the next poll retries this window".to_string()
        });
    }
    format!("{}.", parts.join(", "))
}

/// Polling feeds: the server's stores, and the way out to the feeds' sources.
#[derive(Clone)]
pub struct ThreatIntelPolls {
    deps: ExecutorDeps,
    transport: Arc<dyn ConnectorTransport>,
}

impl std::fmt::Debug for ThreatIntelPolls {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ThreatIntelPolls")
            .field("transport", &self.transport)
            .finish_non_exhaustive()
    }
}

impl ThreatIntelPolls {
    /// Over the server's stores, reaching sources as its settings let it.
    pub fn new(deps: ExecutorDeps) -> Self {
        let mut warnings = Vec::new();
        let block_private =
            should_block_private_addresses(&deps.env, deps.billing_enabled, &mut warnings);
        let user_agent = outbound_user_agent(&deps.env.app_version());
        Self {
            deps,
            transport: Arc::new(GuardedTransport::new(block_private, user_agent)),
        }
    }

    /// The same, reaching sources through `transport`: a test's fakes.
    #[must_use]
    pub fn with_transport(mut self, transport: Arc<dyn ConnectorTransport>) -> Self {
        self.transport = transport;
        self
    }

    fn clickhouse(&self) -> Result<&ClickHouseClient, String> {
        self.deps.clickhouse.as_ref().ok_or_else(|| {
            "ClickHouse is not configured on this server, so no threat intel indicator can be written."
                .to_string()
        })
    }

    /// Projects with at least one enabled threat intel feed due by `now`, the longest overdue
    /// first (never-polled feeds first, then earliest due time).
    async fn projects_with_due_feeds(&self, now: DateTime<Utc>) -> Result<Vec<Uuid>, String> {
        sqlx::query_scalar(
            r#"SELECT "projectId" FROM "ThreatIntelFeed"
               WHERE "isEnabled" = true AND "deletedAt" IS NULL
                 AND ("lastPolledAt" IS NULL
                   OR "lastPolledAt" + GREATEST(1, COALESCE(NULLIF("pollIntervalInMinutes", 0), $2::integer)) * interval '1 minute' <= $1::timestamptz)
               GROUP BY "projectId"
               ORDER BY MIN(
                 CASE
                   WHEN "lastPolledAt" IS NULL THEN '-infinity'::timestamptz
                   ELSE "lastPolledAt" + GREATEST(1, COALESCE(NULLIF("pollIntervalInMinutes", 0), $2::integer)) * interval '1 minute'
                 END
               ) ASC, "projectId" ASC"#,
        )
        .bind(now)
        .bind(i32::try_from(DEFAULT_POLL_INTERVAL_IN_MINUTES).unwrap_or(60))
        .fetch_all(&self.deps.pool)
        .await
        .map_err(|error| format!("The threat intel feeds due a poll could not be read: {error}"))
    }

    /// `enqueueProjectsWithDueFeeds` and `pollDueFeedsForProject`: the due feeds of every project,
    /// [`MAX_CONCURRENT_PROJECTS`] projects at a time, the longest overdue first, while `budget`
    /// lasts. Shares turns across projects via [`give_turns_every`], looking for newly due
    /// projects every minute so one slow TAXII/list server never blocks other projects. First
    /// what no feed keeps any more is let go, such as the indicators of a deleted one.
    ///
    /// # Errors
    ///
    /// When the due feeds cannot be read, or the indicators have nowhere to go.
    pub async fn poll_due_feeds(
        &self,
        now: DateTime<Utc>,
        budget: StdDuration,
    ) -> Result<PollsPass, String> {
        self.poll_due_feeds_with_look_interval(now, budget, StdDuration::from_secs(60))
            .await
    }

    /// Same as [`Self::poll_due_feeds`] with an explicit look interval for newly due projects.
    ///
    /// # Errors
    ///
    /// When the due feeds cannot be read, or the indicators have nowhere to go.
    pub async fn poll_due_feeds_with_look_interval(
        &self,
        now: DateTime<Utc>,
        budget: StdDuration,
        look_every: StdDuration,
    ) -> Result<PollsPass, String> {
        let ch = self.clickhouse()?;
        let started = Instant::now();
        let deadline = started + budget;
        let time = || now + Duration::from_std(started.elapsed()).unwrap_or_default();
        if let Err(error) = let_go_of_what_no_feed_keeps(&self.deps, ch, now).await {
            tracing::error!(
                "ThreatIntelFeedPoller: what no feed keeps could not be let go: {error}"
            );
        }
        let turns = give_turns_every(
            "ThreatIntelFeedPoller",
            MAX_CONCURRENT_PROJECTS,
            deadline,
            look_every,
            || self.projects_with_due_feeds(time()),
            |project_id, turn_until| async move {
                match self
                    .poll_project(project_id, time(), turn_until, deadline)
                    .await
                {
                    Ok((pass, has_more)) => Turn {
                        done: (project_id, pass),
                        has_more,
                    },
                    Err(error) => {
                        tracing::error!("ThreatIntelFeedPoller: {error}");
                        one_failed("projects", &error);
                        Turn {
                            done: (project_id, PollsPass::default()),
                            has_more: false,
                        }
                    }
                }
            },
        )
        .await?;
        let mut seen_projects = HashSet::new();
        let mut pass = PollsPass::default();
        for (project_id, turn) in turns {
            seen_projects.insert(project_id);
            pass.add(turn);
        }
        pass.projects = seen_projects.len() as u64;
        Ok(pass)
    }

    /// One project's turn: its due feeds, the longest overdue first, while the turn and job have
    /// time (`pollDueFeedsForProject`).
    async fn poll_project(
        &self,
        project_id: Uuid,
        now: DateTime<Utc>,
        turn_until: Instant,
        deadline: Instant,
    ) -> Result<(PollsPass, bool), String> {
        let by_id = Map::from_iter([("_id".to_string(), json!("ASC"))]);
        let rows = self
            .deps
            .service
            .find_by(
                table("ThreatIntelFeed").map_err(|error| error.to_string())?,
                Map::from_iter([
                    ("projectId".to_string(), json!(project_id.to_string())),
                    ("isEnabled".to_string(), json!(true)),
                ]),
                Some(&select(&FEED_COLUMNS)),
                Some(&by_id),
                0,
                10_000,
                &InteractionProps::root(),
                false,
            )
            .await
            .map_err(|error| {
                format!("The feeds of project {project_id} could not be read: {error}")
            })?
            .rows;
        let mut due: Vec<Feed> = rows
            .into_iter()
            .filter_map(Feed::of)
            .filter(|feed| feed.due_at() <= now)
            .collect();
        due.sort_by_key(Feed::due_at);
        let mut pass = PollsPass::default();
        let count = due.len() as u64;
        let mut has_more = false;
        for (index, feed) in due.iter().enumerate() {
            let current = Instant::now();
            if current >= deadline {
                pass.left = count - index as u64;
                break;
            }
            if index > 0 && current >= turn_until {
                has_more = true;
                break;
            }
            pass.polled += 1;
            if !self.poll_feed_recording_failure(feed).await {
                pass.failed += 1;
            }
        }
        Ok((pass, has_more))
    }

    /// `pollFeedRecordingFailure`: a poll, a failure recorded on the feed rather than thrown.
    /// Whether the poll worked.
    pub async fn poll_feed_recording_failure(&self, feed: &Feed) -> bool {
        let Err(error) = self.poll_feed_from_source(feed).await else {
            return true;
        };
        tracing::error!(feed_id = %feed.id, error = %error, "ThreatIntelFeedPoller: error polling feed");
        let mut data = Map::from_iter([
            ("lastPolledAt".to_string(), json!(date_text(js_now()))),
            ("lastError".to_string(), json!(short_error_text(&error))),
            ("nextPageToken".to_string(), Value::Null),
        ]);
        if feed.feed_type() == feed_types::CROWDSEC {
            data.insert("cursor".to_string(), Value::Null);
        }
        if let Err(error) = self.record_poll(feed, data).await {
            tracing::error!(feed_id = %feed.id, error = %error, "ThreatIntelFeedPoller: could not record the failure on the feed. The original error is logged above; continuing with the next feed.");
        }
        false
    }

    async fn update_feed(&self, feed_id: Uuid, data: Map<String, Value>) -> Result<u64, String> {
        self.deps
            .service
            .update_one_by_id(
                table("ThreatIntelFeed").map_err(|error| error.to_string())?,
                feed_id,
                data,
                None,
                &InteractionProps::root(),
            )
            .await
            .map_err(|error| error.to_string())
    }

    /// Records a poll on its feed. The place it came to in the source is left out when the feed
    /// was changed meanwhile: the change has set it back to the start.
    async fn record_poll(&self, feed: &Feed, mut data: Map<String, Value>) -> Result<(), String> {
        let stored = self
            .deps
            .service
            .find_one_by_id(
                table("ThreatIntelFeed").map_err(|error| error.to_string())?,
                feed.id,
                Some(&select(&READ_BY_COLUMNS)),
                &InteractionProps::root(),
            )
            .await
            .map_err(|error| format!("The feed could not be read: {error}"))?;
        let is_as_polled = |stored: &PgRow| {
            READ_BY_COLUMNS
                .iter()
                .all(|column| stored.get(*column) == feed.row.get(*column))
        };
        if !stored.as_ref().is_none_or(is_as_polled) {
            for column in ["cursor", "nextPageToken", "lastPolledAt"] {
                data.remove(column);
            }
        }
        self.update_feed(feed.id, data).await.map(|_| ())
    }

    /// `pollFeedFromSource`: one feed's poll, from its source. A list's poll is recorded on the
    /// feed here; a TAXII poll records itself.
    ///
    /// # Errors
    ///
    /// Why the poll could not be made, in the words the feed shows.
    pub async fn poll_feed_from_source(&self, feed: &Feed) -> Result<(), String> {
        match feed.feed_type() {
            feed_types::TAXII => self.poll_taxii_feed(feed).await.map(|_| ()),
            feed_types::LIST => {
                let ch = self.clickhouse()?;
                let result = poll_list(
                    self.transport.as_ref(),
                    ch,
                    &ListFeed {
                        id: feed.id,
                        project_id: feed.project_id,
                        name: feed.text("name").unwrap_or_default(),
                        list_url: feed.text("listUrl"),
                        basic_auth: (
                            feed.text("basicAuthUsername"),
                            feed.text("basicAuthPassword"),
                        ),
                        indicator_confidence: feed.number("indicatorConfidence").unwrap_or(0),
                        cursor: feed.text("cursor"),
                    },
                    js_now(),
                )
                .await?;
                let mut data = Map::from_iter([
                    ("lastPolledAt".to_string(), json!(date_text(js_now()))),
                    ("lastError".to_string(), Value::Null),
                    (
                        "lastPollSummary".to_string(),
                        json!(describe_list_poll(&result)),
                    ),
                ]);
                if let Some(cursor) = &result.cursor {
                    data.insert("cursor".to_string(), json!(cursor));
                }
                self.record_poll(feed, data).await?;
                if result.indicators > 0 || result.let_go > 0 {
                    // What the stamps at ingest match changed; the next batch sees it.
                    invalidate_project_cache(feed.project_id);
                }
                Ok(())
            }
            feed_types::GOOGLE_SECOPS => {
                let ch = self.clickhouse()?;
                let now = js_now();
                let minimum_confidence = feed.number("minimumConfidence").unwrap_or(0);
                let mut let_go = 0;
                if feed.text("cursor").is_none() {
                    let ids = (feed.project_id, feed.id);
                    let_go = let_go_below_minimum(ch, ids, minimum_confidence, now).await?;
                }
                let mut result = poll_google_secops(
                    &self.deps.service,
                    &self.transport,
                    ch,
                    &GoogleSecOpsFeed {
                        id: feed.id,
                        project_id: feed.project_id,
                        name: feed.text("name").unwrap_or_default(),
                        security_event_connection_id: feed.uuid("securityEventConnectionId"),
                        minimum_confidence,
                        cursor: feed.text("cursor"),
                    },
                    now,
                )
                .await?;
                result.let_go += let_go;
                let data = Map::from_iter([
                    ("lastPolledAt".to_string(), json!(date_text(js_now()))),
                    ("cursor".to_string(), json!(result.cursor)),
                    ("lastError".to_string(), Value::Null),
                    (
                        "lastPollSummary".to_string(),
                        json!(describe_google_secops_poll(&result)),
                    ),
                ]);
                self.record_poll(feed, data).await?;
                if result.indicators > 0 || result.muted > 0 || result.let_go > 0 {
                    invalidate_project_cache(feed.project_id);
                }
                Ok(())
            }
            feed_types::CROWDSEC => {
                let ch = self.clickhouse()?;
                let now = js_now();
                let result = poll_crowdsec(
                    self.transport.as_ref(),
                    ch,
                    &CrowdSecFeed {
                        id: feed.id,
                        project_id: feed.project_id,
                        name: feed.text("name").unwrap_or_default(),
                        api_root_url: feed.text("apiRootUrl"),
                        api_token: feed.text("apiToken"),
                        indicator_confidence: feed.number("indicatorConfidence").unwrap_or(0),
                        cursor: feed.text("cursor"),
                    },
                    now,
                )
                .await?;
                let mut data = Map::from_iter([
                    ("lastPolledAt".to_string(), json!(date_text(js_now()))),
                    ("lastError".to_string(), Value::Null),
                    (
                        "lastPollSummary".to_string(),
                        json!(describe_crowdsec_poll(&result)),
                    ),
                ]);
                if let Some(cursor) = &result.cursor {
                    data.insert("cursor".to_string(), json!(cursor));
                }
                self.record_poll(feed, data).await?;
                if result.indicators > 0 || result.ended > 0 {
                    invalidate_project_cache(feed.project_id);
                }
                Ok(())
            }
            _ => self.poll_taxii_feed(feed).await.map(|_| ()),
        }
    }

    /// `pollFeed`: a TAXII feed's poll (see the module).
    ///
    /// # Errors
    ///
    /// Why it could not be made.
    pub async fn poll_taxii_feed(&self, feed: &Feed) -> Result<TaxiiPoll, String> {
        let ch = self.clickhouse()?;
        let (Some(api_root_url), Some(collection_id)) =
            (feed.text("apiRootUrl"), feed.text("collectionId"))
        else {
            return Err(
                "Threat intel feed is missing id, projectId, API root URL, or collection ID."
                    .to_string(),
            );
        };
        let client = TaxiiClient::new(
            self.transport.as_ref(),
            api_root_url,
            collection_id,
            feed.text("apiToken"),
            (
                feed.text("basicAuthUsername"),
                feed.text("basicAuthPassword"),
            ),
        )?;
        let feed_name = feed.text("name").unwrap_or_default();
        let context = StixContext {
            project_id: feed.project_id,
            feed_id: feed.id,
            feed_name,
            minimum_confidence: feed.number("minimumConfidence").unwrap_or(0).max(0),
        };
        let end_time = js_now();
        let mut result = TaxiiPoll::default();
        let mut date_added_last: Option<String> = None;
        let mut next_token: Option<String> = feed.text("nextPageToken").map(str::to_string);
        let mut resume_token: Option<String> = None;
        let cursor = feed.text("cursor");
        if cursor.is_none() && next_token.is_none() {
            // Read from the start, as after a change of the minimum: what the feed holds below it
            // need not be in the collection any more.
            let ids = (context.project_id, context.feed_id);
            result.let_go =
                let_go_below_minimum(ch, ids, context.minimum_confidence, end_time).await?;
        }
        while result.pages < MAX_PAGES_PER_POLL {
            let page = client
                .fetch_indicator_objects(TAXII_PAGE_SIZE, cursor, next_token.as_deref())
                .await?;
            result.pages += 1;
            result.objects_fetched += page.objects.len();
            let mut page_rows: Vec<Value> = Vec::new();
            let mut page_objects: Vec<PageObject> = Vec::new();
            for object in &page.objects {
                match parse_stix_indicator(object, &context, end_time) {
                    StixOutcome::Ingested {
                        rows,
                        stix_id,
                        version,
                        dead_on_arrival,
                    } => {
                        let values: HashSet<String> = rows
                            .iter()
                            .filter_map(|row| row.get("indicatorValue").and_then(Value::as_str))
                            .map(str::to_string)
                            .collect();
                        if dead_on_arrival {
                            result.dead_on_arrival += 1;
                        } else {
                            result.ranges_ingested += rows
                                .iter()
                                .filter(|row| {
                                    is_indicator_range(
                                        row.get("indicatorType")
                                            .and_then(Value::as_str)
                                            .unwrap_or_default(),
                                        row.get("indicatorValue")
                                            .and_then(Value::as_str)
                                            .unwrap_or_default(),
                                    )
                                })
                                .count();
                        }
                        page_rows.extend(rows);
                        page_objects.push(PageObject {
                            stix_id,
                            version,
                            kept: Kept::Values {
                                values,
                                are_active: !dead_on_arrival,
                            },
                        });
                    }
                    StixOutcome::Unsupported { stix_id, version } => {
                        result.unsupported_patterns += 1;
                        if !stix_id.is_empty() {
                            page_objects.push(PageObject {
                                stix_id,
                                version,
                                kept: Kept::Values {
                                    values: HashSet::new(),
                                    are_active: false,
                                },
                            });
                        }
                    }
                    StixOutcome::Filtered {
                        stix_id,
                        version,
                        confidence,
                    } => {
                        result.filtered_by_confidence += 1;
                        page_objects.push(PageObject {
                            stix_id,
                            version,
                            kept: Kept::Nothing { confidence },
                        });
                    }
                    StixOutcome::NotIndicator => {}
                }
            }
            if !page_objects.is_empty() {
                let Reconciled { retracted, let_go } = reconcile_with_stored_versions(
                    ch,
                    &context,
                    &mut page_rows,
                    &page_objects,
                    end_time,
                )
                .await?;
                insert_indicator_rows(ch, &page_rows).await?;
                result.indicator_rows_ingested += page_rows.len() - retracted - let_go;
                result.values_retracted += retracted;
                result.let_go += let_go;
            }
            if let Some(added) = page.date_added_last {
                date_added_last = Some(added);
            }
            if !page.more {
                result.drained = true;
                resume_token = None;
                break;
            }
            let Some(next) = page.next else {
                // More pages, but no token: only the header cursor can go on.
                resume_token = None;
                break;
            };
            next_token = Some(next.clone());
            resume_token = Some(next);
        }
        let new_cursor = match &date_added_last {
            Some(added) => Some(added.clone()),
            None if result.drained => Some(
                (end_time - Duration::minutes(CURSOR_OVERLAP_IN_MINUTES))
                    .to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
            ),
            None => None,
        };
        let persisted_token = if !result.drained && date_added_last.is_none() {
            resume_token
        } else {
            None
        };
        let summary = taxii_summary(&result, new_cursor.is_some(), persisted_token.is_some());
        let mut data = Map::from_iter([
            ("lastPolledAt".to_string(), json!(date_text(end_time))),
            (
                "nextPageToken".to_string(),
                persisted_token.map_or(Value::Null, Value::String),
            ),
            ("lastError".to_string(), Value::Null),
            ("lastPollSummary".to_string(), json!(summary)),
        ]);
        if let Some(cursor) = new_cursor {
            data.insert("cursor".to_string(), json!(cursor));
        }
        self.record_poll(feed, data).await?;
        if result.indicator_rows_ingested > 0 || result.values_retracted > 0 || result.let_go > 0 {
            // New or withdrawn indicators change what the stamps at ingest match.
            invalidate_project_cache(feed.project_id);
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_cache::LocalCacheBackend;
    use ou_config::EnvSource;
    use ou_db_pg::{InMemoryPgExecutor, PgService, PgServiceConfig};
    use sqlx::postgres::PgPoolOptions;

    fn context() -> StixContext<'static> {
        StixContext {
            project_id: Uuid::nil(),
            feed_id: Uuid::nil(),
            feed_name: "Feed",
            minimum_confidence: 50,
        }
    }

    fn object(entries: Value) -> Map<String, Value> {
        entries.as_object().cloned().unwrap_or_default()
    }

    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 1, 0, 0, 0)
            .single()
            .unwrap_or_default()
    }

    #[test]
    fn an_indicator_is_one_row_per_value_its_pattern_names() -> Result<(), String> {
        let StixOutcome::Ingested {
            rows,
            stix_id,
            version,
            dead_on_arrival,
        } = parse_stix_indicator(
            &object(json!({
                "type": "indicator",
                "id": "indicator--1",
                "pattern": "[ipv4-addr:value = '198.51.100.7' OR domain-name:value = 'X.Example']",
                "modified": "2026-11-02T00:00:00.000Z",
                "valid_until": "9999-12-31T00:00:00Z",
                "confidence": 75.9,
                "labels": ["c2", "", 3],
                "name": "C2",
            })),
            &context(),
            now(),
        )
        else {
            return Err("not ingested".to_string());
        };
        assert_eq!(stix_id, "indicator--1");
        assert!(!dead_on_arrival);
        assert_eq!(
            version,
            u64::try_from(
                Utc.with_ymd_and_hms(2026, 11, 2, 0, 0, 0)
                    .single()
                    .unwrap_or_default()
                    .timestamp_millis()
            )
            .unwrap_or_default()
        );
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[1]["indicatorValue"], "x.example");
        assert_eq!(rows[1]["indicatorType"], "domain-name");
        assert_eq!(rows[0]["confidence"], 75);
        assert_eq!(rows[0]["stixLabels"], json!(["c2"]));
        // "Never" is the latest date ClickHouse keeps; valid from when it was created, or now.
        assert_eq!(rows[0]["validUntil"], "2100-01-01 00:00:00.000000000");
        assert_eq!(rows[0]["validFrom"], "2026-12-01 00:00:00.000000000");
        assert_eq!(rows[0]["retentionDate"], "2100-01-02 00:00:00");
        Ok(())
    }

    /// A feed's server says what its ids are. ClickHouse holds them in memory, as it does every
    /// text that its table is ordered by.
    #[test]
    fn an_indicators_id_is_kept_up_to_512_characters_long() -> Result<(), String> {
        for length in [512, 513, 1 << 20] {
            let outcome = parse_stix_indicator(
                &object(json!({
                    "type": "indicator",
                    "id": "i".repeat(length),
                    "pattern": "[ipv4-addr:value = '198.51.100.7']",
                })),
                &context(),
                now(),
            );
            let StixOutcome::Ingested { rows, stix_id, .. } = outcome else {
                return Err(format!("{length}: not ingested"));
            };
            assert_eq!(stix_id.len(), 512, "{length}");
            assert_eq!(rows[0]["stixId"], json!(stix_id), "{length}");
        }
        Ok(())
    }

    #[test]
    fn what_is_no_indicator_of_the_feeds_is_counted_apart() -> Result<(), String> {
        let parse = |entries: Value| parse_stix_indicator(&object(entries), &context(), now());
        assert_eq!(
            parse(json!({ "type": "malware", "id": "malware--1" })),
            StixOutcome::NotIndicator
        );
        assert_eq!(
            parse(
                json!({ "type": "indicator", "id": "indicator--1", "pattern_type": "sigma", "pattern": "x", "modified": "1970-01-01T00:00:07Z" })
            ),
            StixOutcome::Unsupported {
                stix_id: "indicator--1".to_string(),
                version: 7000
            }
        );
        assert_eq!(
            parse(
                json!({ "type": "indicator", "id": "", "pattern": "[ipv4-addr:value = '198.51.100.7']", "created": "1970-01-01T00:00:07Z" })
            ),
            StixOutcome::Unsupported {
                stix_id: String::new(),
                version: 7000
            }
        );
        assert_eq!(
            parse(
                json!({ "type": "indicator", "id": "indicator--1", "pattern": "[ipv4-addr:value = '198.51.100.7']", "confidence": 10, "modified": "1970-01-01T00:00:07Z" })
            ),
            StixOutcome::Filtered {
                stix_id: "indicator--1".to_string(),
                version: 7000,
                confidence: 10
            }
        );
        // Unscored, and a revocation, pass the minimum.
        assert!(matches!(
            parse(
                json!({ "type": "indicator", "id": "indicator--1", "pattern": "[ipv4-addr:value = '198.51.100.7']" })
            ),
            StixOutcome::Ingested {
                dead_on_arrival: false,
                ..
            }
        ));
        let revoked = parse(
            json!({ "type": "indicator", "id": "indicator--1", "pattern": "[ipv4-addr:value = '198.51.100.7']", "confidence": 10, "revoked": true }),
        );
        let StixOutcome::Ingested {
            rows,
            dead_on_arrival,
            ..
        } = revoked
        else {
            return Err("not ingested".to_string());
        };
        assert!(dead_on_arrival);
        assert_eq!(rows[0]["revoked"], true);
        // A withdrawal outlives the year a version it masks may be kept.
        assert_eq!(rows[0]["retentionDate"], "2027-12-02 00:00:00");
        let expired = parse(
            json!({ "type": "indicator", "id": "indicator--1", "pattern": "[ipv4-addr:value = '198.51.100.7']", "valid_until": "2026-11-30T00:00:00Z" }),
        );
        assert!(matches!(
            expired,
            StixOutcome::Ingested {
                dead_on_arrival: true,
                ..
            }
        ));
        Ok(())
    }

    #[test]
    fn a_taxii_poll_is_described_in_nodes_words() {
        let poll = TaxiiPoll {
            pages: 1,
            objects_fetched: 1,
            indicator_rows_ingested: 1,
            drained: true,
            ..TaxiiPoll::default()
        };
        assert_eq!(
            taxii_summary(&poll, true, false),
            "Fetched 1 STIX object across 1 page, ingested 1 indicator value."
        );
        let poll = TaxiiPoll {
            pages: 10,
            objects_fetched: 5000,
            indicator_rows_ingested: 4000,
            ranges_ingested: 2,
            unsupported_patterns: 3,
            filtered_by_confidence: 4,
            dead_on_arrival: 5,
            values_retracted: 1,
            let_go: 2,
            drained: false,
        };
        assert_eq!(
            taxii_summary(&poll, false, true),
            "Fetched 5000 STIX objects across 10 pages, ingested 4000 indicator values (2 address ranges), skipped 3 unsupported patterns, 4 below minimum confidence, let go 2 stored values below minimum confidence, 5 already inactive (revoked or expired) ingested as deactivations, retracted 1 value dropped by updated patterns, more pages remain; the next poll continues from the saved page token."
        );
        assert!(taxii_summary(&poll, false, false).ends_with("the next poll retries this window."));
        assert!(
            taxii_summary(&poll, true, true).ends_with("the next poll continues from the cursor.")
        );
    }

    #[test]
    fn clickhouse_dates_are_read_as_utc() {
        assert_eq!(
            clickhouse_date("2027-01-01 00:00:00"),
            Utc.with_ymd_and_hms(2027, 1, 1, 0, 0, 0).single()
        );
        assert_eq!(
            clickhouse_date("2027-01-01 00:00:00.250"),
            Utc.with_ymd_and_hms(2027, 1, 1, 0, 0, 0)
                .single()
                .map(|at| at + Duration::milliseconds(250))
        );
        assert_eq!(
            clickhouse_date("2027-01-01"),
            Utc.with_ymd_and_hms(2027, 1, 1, 0, 0, 0).single()
        );
    }

    #[tokio::test]
    async fn threat_intel_polls_blocks_private_addresses_when_billing_enabled_even_if_env_false(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let pool = PgPoolOptions::new().connect_lazy("postgres://127.0.0.1:1/unused")?;
        let service = Arc::new(PgService::new(
            Arc::new(InMemoryPgExecutor::new()),
            PgServiceConfig::default(),
        ));
        let cloud_env = Arc::new(EnvSource::from_pairs([
            ("BILLING_ENABLED", "true"),
            ("DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES", "false"),
        ]));
        let cloud = ThreatIntelPolls::new(
            ExecutorDeps::new(
                pool.clone(),
                Arc::clone(&service),
                Arc::new(LocalCacheBackend::new(64)),
            )
            .with_env(cloud_env)
            .with_billing_enabled(true),
        );
        for url in ["http://10.0.0.1/", "http://192.168.1.10/"] {
            assert!(
                cloud.transport.assert_url_allowed(url).await.is_err(),
                "cloud ThreatIntelPolls must block {url}"
            );
        }

        let self_hosted_env = Arc::new(EnvSource::from_pairs([
            ("BILLING_ENABLED", "false"),
            ("DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES", "false"),
        ]));
        let self_hosted = ThreatIntelPolls::new(
            ExecutorDeps::new(pool, service, Arc::new(LocalCacheBackend::new(64)))
                .with_env(self_hosted_env)
                .with_billing_enabled(false),
        );
        for url in ["http://10.0.0.1/", "http://192.168.1.10/"] {
            assert!(
                self_hosted.transport.assert_url_allowed(url).await.is_ok(),
                "self-hosted ThreatIntelPolls must allow {url}"
            );
        }
        Ok(())
    }
}
