//! Threat intel's stamps at ingest (Node's `ThreatIntelEnricher`): the `threat.*` attributes put
//! on each security event an observable of which is an active indicator of the project's feeds,
//! before its row is built - so a stamped key is filterable everywhere a stored attribute is.
//!
//! On the path every stored event takes, so its cost is kept low: a project with no indicator at
//! all is known from a probe kept for a minute in this process (and forgotten when a poll writes
//! indicators); a batch is looked up in one read a 5,000 values (and one more for the ranges its
//! addresses are in), never one an event; and a lookup that fails logs and leaves the batch as it
//! was - a stamp never costs a customer their events. An event stored before an indicator arrives
//! is never stamped after: the matcher covers what lands while its window is open.

use crate::security_data_hooks::network_address_block::canonical_address;
use crate::security_threat_intel_lookup::{
    best_indicator_by_matched_value, find_active_indicators_by_values, ActiveIndicator,
};
use chrono::Utc;
use ou_db_ch::{ChParamType, ClickHouseClient, QuerySettings, Statement};
use ou_security::log_parsers::js::{js_lower, js_number_to_string, js_trim};
use ou_security::normalized_event::NormalizedEvent;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};
use uuid::Uuid;

/// Always `"true"` on a stamped event (`ENRICHMENT_MATCHED_ATTRIBUTE`, `ENRICHMENT_MATCHED_VALUE`).
pub const MATCHED_ATTRIBUTE: &str = "threat.matched";
/// The stamp's indicator's STIX id (`ENRICHMENT_INDICATOR_ID_ATTRIBUTE`).
pub const INDICATOR_ID_ATTRIBUTE: &str = "threat.indicator_id";
/// Its type (`ENRICHMENT_INDICATOR_TYPE_ATTRIBUTE`).
pub const INDICATOR_TYPE_ATTRIBUTE: &str = "threat.indicator_type";
/// Its value (`ENRICHMENT_INDICATOR_VALUE_ATTRIBUTE`).
pub const INDICATOR_VALUE_ATTRIBUTE: &str = "threat.indicator_value";
/// Its feed's name (`ENRICHMENT_FEED_ATTRIBUTE`).
pub const FEED_ATTRIBUTE: &str = "threat.feed";
/// Its feed (`ENRICHMENT_FEED_ID_ATTRIBUTE`).
pub const FEED_ID_ATTRIBUTE: &str = "threat.feed_id";
/// Its confidence (`ENRICHMENT_CONFIDENCE_ATTRIBUTE`).
pub const CONFIDENCE_ATTRIBUTE: &str = "threat.confidence";
/// How many of the event's observables an indicator holds (`ENRICHMENT_MATCH_COUNT_ATTRIBUTE`).
pub const MATCH_COUNT_ATTRIBUTE: &str = "threat.match_count";

/// How long a project's probe is kept (`HAS_INDICATORS_CACHE_TTL_IN_MS`).
const HAS_INDICATORS_TTL: Duration = Duration::from_secs(60);
/// The values one read looks up (`MAX_VALUES_PER_LOOKUP_QUERY`).
const VALUES_PER_LOOKUP: usize = 5000;
/// The distinct values a batch looks up, at most; the rest go unstamped
/// (`MAX_DISTINCT_VALUES_PER_BATCH`).
const DISTINCT_VALUES_PER_BATCH: usize = 50_000;
/// How long the probe may take (`maxExecutionTimeInSeconds: 10`).
const PROBE_SECONDS: u32 = 10;

/// Whether each project holds any indicator, and since when that is known.
static HAS_INDICATORS: LazyLock<Mutex<HashMap<Uuid, (bool, Instant)>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// What a batch's stamping did (`EnrichmentResult`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct EnrichmentResult {
    /// Events stamped.
    pub events_matched: usize,
    /// Distinct values looked up.
    pub values_looked_up: usize,
}

/// `invalidateProjectCache`: forgets what the probe knew of a project, as a poll that wrote
/// indicators asks, so the next batch sees them.
pub fn invalidate_project_cache(project_id: Uuid) {
    if let Ok(mut known) = HAS_INDICATORS.lock() {
        known.remove(&project_id);
    }
}

/// `hasIndicatorsForProject`, kept for a minute (`projectHasIndicators`).
async fn project_has_indicators(ch: &ClickHouseClient, project_id: Uuid) -> Result<bool, String> {
    if let Ok(known) = HAS_INDICATORS.lock() {
        if let Some((has, at)) = known.get(&project_id) {
            if at.elapsed() < HAS_INDICATORS_TTL {
                return Ok(*has);
            }
        }
    }
    let has = has_indicators_for_project(ch, project_id).await?;
    if let Ok(mut known) = HAS_INDICATORS.lock() {
        known.insert(project_id, (has, Instant::now()));
    }
    Ok(has)
}

/// `ThreatIntelIndicatorService.hasIndicatorsForProject`: whether the project holds any indicator
/// row at all, read now.
///
/// # Errors
///
/// When ClickHouse cannot be read.
pub async fn has_indicators_for_project(
    ch: &ClickHouseClient,
    project_id: Uuid,
) -> Result<bool, String> {
    let mut statement = Statement::from_sql("SELECT 1 FROM ");
    statement.push_identifier(ch.database());
    statement.push_sql(".ThreatIntelIndicatorItemV1 WHERE projectId = ");
    statement.push_param(ChParamType::String, project_id.to_string());
    statement.push_sql(" LIMIT 1");
    let rows = ch
        .query_statement_json_values(
            &statement,
            &QuerySettings {
                max_execution_time_secs: Some(PROBE_SECONDS),
                ..QuerySettings::default()
            },
        )
        .await
        .map_err(|error| error.to_string())?;
    Ok(!rows.is_empty())
}

/// An observable as indicators are kept: an address the one way, anything else trimmed and in
/// lower case; empty for one of nothing.
fn canonical_observable(observable: &str) -> String {
    let raw = js_trim(observable);
    if raw.is_empty() {
        return String::new();
    }
    canonical_address(raw).unwrap_or_else(|| js_lower(raw))
}

/// `enrichNormalizedEvents`: stamps each of `events` an active indicator of the project names,
/// with the best of them - the most confident, the narrower of two as confident. Never fails: a
/// lookup that cannot be made is logged and the events stay as they were.
pub async fn enrich_normalized_events(
    ch: &ClickHouseClient,
    project_id: Uuid,
    events: &mut [NormalizedEvent],
) -> EnrichmentResult {
    let mut result = EnrichmentResult::default();
    if let Err(error) = enrich(ch, project_id, events, &mut result).await {
        tracing::error!(%project_id, error = %error, "ThreatIntelEnricher: enrichment failed for the project; events continue unenriched.");
    }
    result
}

async fn enrich(
    ch: &ClickHouseClient,
    project_id: Uuid,
    events: &mut [NormalizedEvent],
    result: &mut EnrichmentResult,
) -> Result<(), String> {
    if events.is_empty() || !project_has_indicators(ch, project_id).await? {
        return Ok(());
    }
    // The batch's distinct values, and each event's own.
    let mut distinct: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let per_event: Vec<Vec<String>> = events
        .iter()
        .map(|event| {
            let mut values: Vec<String> = Vec::new();
            for observable in &event.observables {
                let canonical = canonical_observable(observable);
                if canonical.is_empty() {
                    continue;
                }
                if !seen.contains(&canonical) && seen.len() < DISTINCT_VALUES_PER_BATCH {
                    seen.insert(canonical.clone());
                    distinct.push(canonical.clone());
                }
                values.push(canonical);
            }
            values
        })
        .collect();
    if distinct.is_empty() {
        return Ok(());
    }
    result.values_looked_up = distinct.len();
    let now = Utc::now();
    let project = project_id.to_string();
    let mut found: Vec<ActiveIndicator> = Vec::new();
    for chunk in distinct.chunks(VALUES_PER_LOOKUP) {
        found.extend(find_active_indicators_by_values(ch, &project, chunk, now).await?);
    }
    let best: HashMap<String, ActiveIndicator> = best_indicator_by_matched_value(&found)
        .into_iter()
        .map(|indicator| (indicator.matched_value().to_string(), indicator))
        .collect();
    if best.is_empty() {
        return Ok(());
    }
    for (event, values) in events.iter_mut().zip(&per_event) {
        let mut stamp: Option<&ActiveIndicator> = None;
        let mut matched = 0;
        for value in values {
            let Some(indicator) = best.get(value) else {
                continue;
            };
            matched += 1;
            if stamp.is_none_or(|current| indicator.is_better_than(current)) {
                stamp = Some(indicator);
            }
        }
        let Some(indicator) = stamp else {
            continue;
        };
        for (key, value) in [
            (MATCHED_ATTRIBUTE, "true".to_string()),
            (INDICATOR_ID_ATTRIBUTE, indicator.stix_id.clone()),
            (INDICATOR_TYPE_ATTRIBUTE, indicator.indicator_type.clone()),
            (INDICATOR_VALUE_ATTRIBUTE, indicator.indicator_value.clone()),
            (FEED_ATTRIBUTE, indicator.feed_name.clone()),
            (FEED_ID_ATTRIBUTE, indicator.feed_id.clone()),
            (
                CONFIDENCE_ATTRIBUTE,
                js_number_to_string(indicator.confidence),
            ),
            (MATCH_COUNT_ATTRIBUTE, matched.to_string()),
        ] {
            event
                .attributes
                .insert(key.to_string(), Value::String(value));
        }
        result.events_matched += 1;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_observable_is_looked_up_as_indicators_are_kept() {
        assert_eq!(canonical_observable("  EVIL.Example "), "evil.example");
        assert_eq!(canonical_observable("::ffff:198.51.100.7"), "198.51.100.7");
        assert_eq!(canonical_observable("2001:DB8:0:0:0:0:0:1"), "2001:db8::1");
        assert_eq!(canonical_observable("   "), "");
    }

    #[test]
    fn a_poll_that_wrote_indicators_is_seen_by_the_next_batch() {
        let project = Uuid::new_v4();
        if let Ok(mut known) = HAS_INDICATORS.lock() {
            known.insert(project, (false, Instant::now()));
        }
        invalidate_project_cache(project);
        let remembered = HAS_INDICATORS
            .lock()
            .map(|known| known.contains_key(&project))
            .unwrap_or(true);
        assert!(!remembered);
    }
}
