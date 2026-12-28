//! The lengths that the address ranges of a project's and of a feed's indicators have
//! (`ThreatIntelIndicatorService.findRangePrefixLengths`): an address is looked up by the text of
//! each range of these lengths that holds it.
//!
//! They are read over every row that a feed was given, so what was read is remembered, under the
//! generation that the project's ranges were in before the read. Every range that is written
//! starts a new one: at once on the server that wrote it, and on the others through the cache
//! they share. So a range of a length that was never there before is matched from the next batch
//! of events and the next check on.

use super::indicator_rows::INDICATOR_TABLE;
use super::indicator_types::{IPV4_ADDRESS, IPV6_ADDRESS};
use super::range_sql::stored_range_length_sql;
use crate::security_data_hooks::network_address_block;
use crate::security_threat_intel_lookup::{
    IPV4_RANGE_MIN_PREFIX_LENGTH, IPV6_RANGE_MIN_PREFIX_LENGTH,
};
use moka::future::Cache;
use ou_cache::{CacheBackend, LocalCacheBackend, PubSubBackend};
use ou_db_ch::{ChParamType, ClickHouseClient, QuerySettings, Statement};
use ou_telemetry::cache_generations::CacheGenerations;
use ou_telemetry::ttl_cache::SystemClock;
use parking_lot::RwLock;
use serde_json::Value;
use std::collections::BTreeSet;
use std::sync::{Arc, LazyLock};
use std::time::Duration;
use uuid::Uuid;

/// How long what was read is remembered (`RANGE_PREFIX_LENGTHS_CACHE_TTL_IN_MS`): the longest
/// that a server goes without a range another one wrote while the cache could not be reached.
const REMEMBERED_FOR: Duration = Duration::from_secs(10 * 60);
/// Of how many projects and feeds a server remembers them.
const MOST_REMEMBERED: u64 = 10_000;
/// Where the generations are kept, and for how long.
const GENERATIONS_NAMESPACE: &str = "threat-intel-range-lengths-generation";
const GENERATIONS_KEPT_FOR: Duration = Duration::from_secs(24 * 60 * 60);
/// How long reading the lengths may take.
const READ_SECONDS: u32 = 30;
/// The most lengths read: more than the two families have.
const LENGTHS_LIMIT: u32 = 300;

/// Each family's range lengths, the longest first (`IndicatorRangePrefixLengths`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RangePrefixLengths {
    /// IPv4's.
    pub v4: Vec<u32>,
    /// IPv6's.
    pub v6: Vec<u32>,
}

impl RangePrefixLengths {
    /// Whether there is any (`hasIndicatorRangePrefixLengths`).
    pub fn is_empty(&self) -> bool {
        self.v4.is_empty() && self.v6.is_empty()
    }

    /// The texts of the ranges of these lengths that hold `address`, each as a range is kept
    /// (`getIndicatorRangeCandidates`): only lengths a feed's range may have.
    pub fn candidates(&self, address: &str) -> Vec<String> {
        let v4: Vec<u32> = self
            .v4
            .iter()
            .copied()
            .filter(|length| (IPV4_RANGE_MIN_PREFIX_LENGTH..32).contains(length))
            .collect();
        let v6: Vec<u32> = self
            .v6
            .iter()
            .copied()
            .filter(|length| (IPV6_RANGE_MIN_PREFIX_LENGTH..128).contains(length))
            .collect();
        network_address_block::subnets_holding(address, &v4, &v6)
            .into_iter()
            .map(|block| block.text)
            .collect()
    }

    /// Takes in the length of a stored range, if it is one a feed's range may have.
    fn add(&mut self, indicator_type: &str, length: u32) {
        let (known, allowed) = match indicator_type {
            IPV4_ADDRESS => (&mut self.v4, IPV4_RANGE_MIN_PREFIX_LENGTH..32),
            IPV6_ADDRESS => (&mut self.v6, IPV6_RANGE_MIN_PREFIX_LENGTH..128),
            _ => return,
        };
        if allowed.contains(&length) && !known.contains(&length) {
            known.push(length);
        }
    }
}

/// The lengths of the ranges of a project's feeds, or of one of them, as kept in any of their
/// rows, active or not: one too many costs an address a look-up, never a match.
async fn read_lengths(
    ch: &ClickHouseClient,
    project_id: &str,
    feed_id: Option<Uuid>,
) -> Result<RangePrefixLengths, String> {
    let mut statement = Statement::from_sql(format!(
        "SELECT DISTINCT indicatorType AS rangeType, {} AS rangeLength FROM ",
        stored_range_length_sql("indicatorValue")
    ));
    statement.push_identifier(ch.database());
    statement.push_sql(&format!(".{INDICATOR_TABLE} WHERE projectId = "));
    statement.push_param(ChParamType::String, project_id);
    if let Some(feed_id) = feed_id {
        statement.push_sql(" AND feedId = ");
        statement.push_param(ChParamType::String, feed_id.to_string());
    }
    statement.push_sql(&format!(
        " AND indicatorType IN ('{IPV4_ADDRESS}', '{IPV6_ADDRESS}') AND position(indicatorValue, '/') > 0 LIMIT {LENGTHS_LIMIT}"
    ));
    let settings = QuerySettings {
        max_execution_time_secs: Some(READ_SECONDS),
        ..QuerySettings::default()
    };
    // Where the range was written: what is read now is remembered.
    let rows = ch
        .reading_from_primary()
        .query_statement_json_values(&statement, &settings)
        .await
        .map_err(|error| {
            format!("The ranges of the threat intel feeds could not be read: {error}")
        })?;
    let mut lengths = RangePrefixLengths::default();
    for row in &rows {
        let indicator_type = row.get("rangeType").and_then(Value::as_str);
        let length = row.get("rangeLength").and_then(Value::as_u64);
        if let (Some(indicator_type), Some(Ok(length))) =
            (indicator_type, length.map(u32::try_from))
        {
            lengths.add(indicator_type, length);
        }
    }
    lengths.v4.sort_unstable_by(|a, b| b.cmp(a));
    lengths.v6.sort_unstable_by(|a, b| b.cmp(a));
    Ok(lengths)
}

/// The key a project's generation is kept under, however its id is written.
fn key_of(project_id: &str) -> String {
    project_id.trim().to_ascii_lowercase()
}

/// The projects that some of these indicator rows write a range for, each once
/// (`getProjectsWritingRanges`).
fn projects_given_ranges(rows: &[Value]) -> Vec<String> {
    let mut projects = BTreeSet::new();
    for row in rows {
        let text = |key: &str| row.get(key).and_then(Value::as_str).unwrap_or_default();
        let is_of_addresses = matches!(text("indicatorType"), IPV4_ADDRESS | IPV6_ADDRESS);
        if is_of_addresses && text("indicatorValue").contains('/') {
            projects.insert(key_of(text("projectId")));
        }
    }
    projects.into_iter().collect()
}

/// The lengths that a server remembers.
#[derive(Debug)]
pub struct RangeLengths {
    generations: CacheGenerations,
    /// By the project or the feed, and the project's generation.
    remembered: Cache<(String, String), RangePrefixLengths>,
}

impl RangeLengths {
    /// A server's, which learns through `cache` and `pubsub` what the others write.
    pub fn new(cache: Arc<dyn CacheBackend>, pubsub: Option<Arc<dyn PubSubBackend>>) -> Self {
        Self {
            generations: CacheGenerations::new(
                GENERATIONS_NAMESPACE,
                "the lengths of the address ranges threat intel feeds hold",
                GENERATIONS_KEPT_FOR,
                Some(cache),
                pubsub,
                Arc::new(SystemClock),
            ),
            remembered: Cache::builder()
                .max_capacity(MOST_REMEMBERED)
                .time_to_live(REMEMBERED_FOR)
                .build(),
        }
    }

    /// The lengths of the ranges of a project's feeds, or of its feed `feed_id` alone.
    ///
    /// # Errors
    ///
    /// When they are not remembered and ClickHouse cannot be read.
    pub async fn of(
        &self,
        ch: &ClickHouseClient,
        project_id: &str,
        feed_id: Option<Uuid>,
    ) -> Result<RangePrefixLengths, String> {
        let project = key_of(project_id);
        // Before the lengths are: a range written meanwhile starts the next one.
        let generation = self.generations.get(&project).await;
        let holder = feed_id.map_or(project, |feed_id| feed_id.to_string());
        self.remembered
            .try_get_with((holder, generation), read_lengths(ch, project_id, feed_id))
            .await
            .map_err(|error| error.to_string())
    }

    /// Hears that `rows` are stored: the lengths of each project they write a range for are read
    /// again by whoever asks next.
    pub async fn stored(&self, rows: &[Value]) {
        let projects = projects_given_ranges(rows);
        if !projects.is_empty() {
            self.generations.bump(&projects).await;
        }
    }
}

/// This process's: its own alone until the server says what cache it shares with the others.
static INSTALLED: LazyLock<RwLock<Arc<RangeLengths>>> = LazyLock::new(|| {
    let own = Arc::new(LocalCacheBackend::new(MOST_REMEMBERED));
    RwLock::new(Arc::new(RangeLengths::new(own, None)))
});

/// Has this process learn from now on through `cache` and `pubsub` what other servers write.
pub fn install(cache: Arc<dyn CacheBackend>, pubsub: Arc<dyn PubSubBackend>) {
    *INSTALLED.write() = Arc::new(RangeLengths::new(cache, Some(pubsub)));
}

/// The lengths that this process remembers.
pub(crate) fn installed() -> Arc<RangeLengths> {
    Arc::clone(&INSTALLED.read())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn an_address_is_looked_up_in_the_ranges_of_the_lengths_the_feeds_have() {
        let lengths = RangePrefixLengths {
            v4: vec![24, 16, 32, 4],
            v6: vec![48],
        };
        assert_eq!(
            lengths.candidates("198.51.100.77"),
            ["198.51.100.0/24", "198.51.0.0/16"]
        );
        assert_eq!(lengths.candidates("2001:db8:1:2::9"), ["2001:db8:1::/48"]);
        assert!(lengths.candidates("db-1.acme.example").is_empty());
        assert!(RangePrefixLengths::default().is_empty());
    }

    #[test]
    fn only_a_length_that_a_feeds_range_may_have_is_taken_in() {
        let mut lengths = RangePrefixLengths::default();
        for (indicator_type, length) in [
            (IPV4_ADDRESS, 24),
            (IPV4_ADDRESS, 24),
            (IPV4_ADDRESS, 7),
            (IPV4_ADDRESS, 32),
            (IPV6_ADDRESS, 48),
            (IPV6_ADDRESS, 15),
            (IPV6_ADDRESS, 128),
            ("url", 20),
        ] {
            lengths.add(indicator_type, length);
        }
        assert_eq!((lengths.v4, lengths.v6), (vec![24], vec![48]));
    }

    #[test]
    fn the_projects_that_rows_write_a_range_for() {
        let row = |project: &str, indicator_type: &str, value: &str| json!({ "projectId": project, "indicatorType": indicator_type, "indicatorValue": value });
        let rows = [
            row("B", IPV4_ADDRESS, "198.51.100.0/24"),
            row("b", IPV6_ADDRESS, "2001:db8::/32"),
            row("a", IPV4_ADDRESS, "203.0.113.0/28"),
            row("c", IPV4_ADDRESS, "203.0.113.7"),
            row("d", "url", "http://evil.example/x"),
        ];
        assert_eq!(projects_given_ranges(&rows), ["a", "b"]);
        assert!(projects_given_ranges(&[]).is_empty());
    }
}
