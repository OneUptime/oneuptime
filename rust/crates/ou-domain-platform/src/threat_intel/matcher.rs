//! `ThreatIntel:MatchThreatIntelIndicators` (Node's `ThreatIntelMatcher`): every minute each
//! enabled feed's active indicators are joined against the security events that arrived since the
//! feed's last check ([`super::indicator_matches`]). A matched indicator behaves as a detection
//! rule's match does, as the feed asks: a Detection Finding (class 2004, product "OneUptime Threat
//! Intel", the `oneuptime.threat.*` attributes), an alert per (feed, indicator value) fingerprint,
//! an incident when the feed opens them, a case through the case ingest - which screens it as
//! every source's detection is screened - and risk for the addresses it names.
//!
//! Each window is checked once, at its close, against the indicators known then: intel that lands
//! later is not joined against events already checked. A feed's window starts where its last check
//! ended, at most a day back; a feed never checked looks a quarter hour back. The values the most
//! events matched open records; past [`MAX_GROUPS_PER_EVALUATION`] they are recorded and one case
//! about the feed holds them, never dropped without a word.

use super::indicator_matches::{
    find_indicator_matches, IndicatorMatchGroup, DETECTION_FINDING_CLASS_UID,
};
use super::indicator_range::is_indicator_range;
use crate::security_case_ingest::{
    record_detections, SecurityDetectionSignal, SOURCE_THREAT_INTEL,
};
use crate::security_data_arrivals::{Pipeline, SECURITY_EVENTS};
use crate::security_data_hooks::common::{date_text, now as js_now, table};
use crate::security_data_hooks::network_address_block::{self, NetworkAddressBlock};
use crate::security_entity_links::EventConnectionWindow;
use crate::security_entity_risk::recorder::{EntityRisk, RiskFinding};
use crate::security_entity_risk::score::{risk_points_for_severity, Observation};
use crate::security_event_alerting::{
    open_deduped_records_with_links, resolve_severity_id, AlertableMatch, SecurityRecordKind,
};
use crate::security_event_rows::{
    build_security_event_row, insert_security_event_rows, telemetry_service_from_name,
};
use crate::security_project_turns::Turn;
use crate::security_signals::entities::{
    entities_from_observables, merge_security_entities, SecurityEntity,
};
use crate::security_signals::matched_events::{
    matched_events_share, matched_events_statement, matched_outcomes_statement,
    read_matched_events_rows, MatchedEvents, MatchedEventsRead,
};
use crate::security_signals::ocsf_severity_id;
use crate::security_signals::{
    detection_fingerprints_of_source, DetectionFingerprintKind, DetectionFingerprints,
};
use chrono::{DateTime, Duration, Utc};
use ou_db_ch::{QuerySettings, Statement};
use ou_db_pg::InteractionProps;
use ou_markdown::FeedMarkdown;
use ou_security::log_parsers::js::{js_lower, js_trim};
use ou_security::normalized_event::NormalizedEvent;
use ou_security_connectors::redaction::short_error_text;
use ou_workers::ExecutorDeps;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashSet};
use std::time::Duration as StdDuration;
use tokio::time::Instant;
use uuid::Uuid;

/// The job.
pub const MATCH_THREAT_INTEL_INDICATORS_JOB: &str = "ThreatIntel:MatchThreatIntelIndicators";
/// How far back a check reads, at most (`THREAT_INTEL_MATCH_MAX_LOOKBACK_IN_MINUTES`).
pub const MATCH_MAX_LOOKBACK_IN_MINUTES: i64 = 24 * 60;
/// How far back a feed's first check reads (`THREAT_INTEL_FIRST_MATCH_WINDOW_IN_MINUTES`).
pub const FIRST_MATCH_WINDOW_IN_MINUTES: i64 = 15;
/// The indicator values one check opens records for (`THREAT_INTEL_MAX_INDICATORS_PER_EVALUATION`).
pub const MAX_GROUPS_PER_EVALUATION: usize = 100;
/// The indicator values one check records (`THREAT_INTEL_MAX_FINDINGS_PER_EVALUATION`).
pub const MAX_FINDINGS_PER_EVALUATION: usize = 10_000;
/// The service a feed's findings are kept under (`THREAT_INTEL_SERVICE_NAME`).
pub const THREAT_INTEL_SERVICE_NAME: &str = "OneUptime Threat Intel";
/// The product a feed's findings name (`THREAT_INTEL_PRODUCT_NAME`).
pub const THREAT_INTEL_PRODUCT_NAME: &str = "OneUptime Threat Intel";

/// The projects with an enabled feed. A check reads the events since the last one.
const PIPELINE: Pipeline = Pipeline {
    name: "ThreatIntelMatcher",
    turned_on: r#"SELECT "projectId", '',
            to_char("lastEvaluatedAt" AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"'),
            "lastEvaluatedAt"
        FROM "ThreatIntelFeed"
        WHERE "isEnabled" = true AND "deletedAt" IS NULL
        ORDER BY "lastEvaluatedAt" ASC NULLS FIRST, "_id" ASC"#,
    table_of: |_| Some(SECURITY_EVENTS),
};

/// What a check reads of a feed (`THREAT_INTEL_MATCH_FEED_SELECT`).
#[derive(Debug, Clone)]
pub struct MatchFeed {
    /// The feed.
    pub id: Uuid,
    /// Its project.
    pub project_id: Uuid,
    /// Its name.
    pub name: String,
    /// Whether a match opens an alert (`!== false`).
    pub should_create_alert: Option<bool>,
    /// Whether a match opens an incident (`=== true`).
    pub should_create_incident: Option<bool>,
    /// Whether a match is recorded as a Detection Finding (`!== false`).
    pub should_write_detection_finding: Option<bool>,
    /// Whether a match opens or joins a case (`!== false`).
    pub should_create_case: Option<bool>,
    /// The alert severity the feed's alerts open at.
    pub alert_severity_id: Option<Uuid>,
    /// The incident severity its incidents open at.
    pub incident_severity_id: Option<Uuid>,
    /// Where its last check ended.
    pub last_evaluated_at: Option<DateTime<Utc>>,
}

impl MatchFeed {
    /// The feed's name as a case and an alert name it.
    fn display_name(&self) -> &str {
        if self.name.is_empty() {
            "Threat intel"
        } else {
            &self.name
        }
    }
}

/// What one check did (`ThreatIntelMatchResult`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MatchResult {
    /// Indicator values recorded.
    pub matched_indicators: u64,
    /// Of them, the ones past [`MAX_GROUPS_PER_EVALUATION`].
    pub overflow_indicators: u64,
    /// The events they matched.
    pub total_matches: u64,
    /// Alerts opened.
    pub alerts_created: u64,
    /// Incidents opened.
    pub incidents_created: u64,
    /// Detection Findings written.
    pub findings_written: u64,
    /// Cases the matches opened.
    pub cases_opened: u64,
}

impl MatchResult {
    /// Another check's counts added to these.
    fn add(&mut self, other: &Self) {
        self.matched_indicators += other.matched_indicators;
        self.overflow_indicators += other.overflow_indicators;
        self.total_matches += other.total_matches;
        self.alerts_created += other.alerts_created;
        self.incidents_created += other.incidents_created;
        self.findings_written += other.findings_written;
        self.cases_opened += other.cases_opened;
    }
}

/// `ocsfSeverityForConfidence`: the severity an indicator's confidence earns.
pub fn severity_for_confidence(confidence: f64) -> &'static str {
    if !confidence.is_finite() || confidence <= 0.0 {
        "Medium"
    } else if confidence >= 90.0 {
        "Critical"
    } else if confidence >= 70.0 {
        "High"
    } else if confidence >= 40.0 {
        "Medium"
    } else {
        "Low"
    }
}

/// Whether a severity opens a record at the project's most severe level (`isSevereSeverity`).
fn is_severe(severity: &str) -> bool {
    matches!(severity, "Critical" | "High")
}

/// `toLocaleString("en-US")` of a count.
fn format_count(count: usize) -> String {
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

/// `describeDetectionOverflow` of a feed's check.
pub fn describe_feed_overflow(
    matched: usize,
    more_than_read: bool,
    opened: usize,
    findings_written: bool,
) -> String {
    let matched_text = if more_than_read {
        format!("more than {}", format_count(matched))
    } else {
        format_count(matched)
    };
    let recorded = if !findings_written {
        "the rest were not recorded, because Write Detection Finding on Match is off for this feed"
            .to_string()
    } else if more_than_read {
        format!(
            "the {} with the most matches are Detection Findings, and the rest were not recorded",
            format_count(matched)
        )
    } else {
        "every one of them is a Detection Finding".to_string()
    };
    format!(
        "This check matched {matched_text} indicator values. Alerts, incidents and cases opened for the {} with the most matches; {recorded}. Check the feed for indicators that match everyday values, or raise its Minimum Confidence.",
        format_count(opened)
    )
}

/// `getDateAsFormattedString`, as the case lines write a window's ends.
fn formatted_date(at: DateTime<Utc>) -> String {
    at.format("%b %-d, %Y, %-I:%M %p UTC").to_string()
}

/// `getRangeAddressesText`: for a range's match, the addresses inside it the events named, a few.
fn range_addresses_text(group: &IndicatorMatchGroup) -> Option<String> {
    if !is_indicator_range(&group.indicator_type, &group.indicator_value) {
        return None;
    }
    let addresses = group.range_addresses.as_deref().unwrap_or_default();
    (!addresses.is_empty()).then(|| {
        addresses
            .iter()
            .take(20)
            .cloned()
            .collect::<Vec<_>>()
            .join(", ")
    })
}

/// An observable written as indicators are kept: an address the one way, else in lower case.
fn canonical_observable(observable: &str) -> String {
    network_address_block::canonical_address(observable)
        .unwrap_or_else(|| js_lower(js_trim(observable)))
}

/// `getMatchGroupEntities`: what a matched indicator is about - its value and the events' sample
/// observables; a range's, the addresses inside it the events named, never the range's text.
pub fn match_group_entities(group: &IndicatorMatchGroup) -> Vec<SecurityEntity> {
    if is_indicator_range(&group.indicator_type, &group.indicator_value) {
        let others: Vec<String> = group
            .sample_observables
            .iter()
            .filter(|observable| canonical_observable(observable) != group.indicator_value)
            .cloned()
            .collect();
        return merge_security_entities(&[
            &entities_from_observables(group.range_addresses.as_deref().unwrap_or_default()),
            &entities_from_observables(&others),
        ]);
    }
    merge_security_entities(&[
        &entities_from_observables(std::slice::from_ref(&group.indicator_value)),
        &entities_from_observables(&group.sample_observables),
    ])
}

/// `threatIntelMatchMarkdown`: what a case about a matched indicator says. The indicator's name and
/// value come from the feed, a third party, and the sample event from the events: each is code or
/// escaped text.
fn match_markdown(
    feed: &MatchFeed,
    group: &IndicatorMatchGroup,
    (start, end): (DateTime<Utc>, DateTime<Utc>),
) -> String {
    let kind = if group.indicator_type.is_empty() {
        "indicator"
    } else {
        group.indicator_type.as_str()
    };
    let confidence = if group.confidence > 0.0 {
        format!(", confidence {}", js_number_text(group.confidence))
    } else {
        String::new()
    };
    let events = if group.match_count == 1 { "" } else { "s" };
    let value = FeedMarkdown::code(&group.indicator_value);
    let mut parts = vec![FeedMarkdown::builder()
        .lit("Indicator ")
        .markdown(&value)
        .lit(" (")
        .text(kind)
        .text(&confidence)
        .lit(") from the threat intel feed **")
        .text(feed.display_name())
        .lit(&format!(
            "** matched {} security event{events} between ",
            group.match_count
        ))
        .text(&formatted_date(start))
        .lit(" and ")
        .text(&formatted_date(end))
        .lit(".")
        .build()
        .into_string()];
    let addresses = group.range_addresses.as_deref().unwrap_or_default();
    if !addresses.is_empty() {
        let listed: Vec<String> = addresses
            .iter()
            .take(20)
            .map(|address| FeedMarkdown::code(address).into_string())
            .collect();
        parts.push(format!("Addresses inside the range: {}", listed.join(", ")));
    }
    if !group.indicator_name.is_empty() {
        parts.push(
            FeedMarkdown::builder()
                .lit("Indicator: ")
                .text(&group.indicator_name)
                .build()
                .into_string(),
        );
    }
    // A list's or Google SecOps's indicators have no STIX id to show.
    if group.stix_id.starts_with("indicator--") {
        parts.push(format!(
            "STIX indicator: {}",
            FeedMarkdown::code(&group.stix_id).into_string()
        ));
    }
    if !group.sample_message.is_empty() {
        parts.push(format!(
            "Sample event: {}",
            FeedMarkdown::code(&group.sample_message).into_string()
        ));
    }
    parts.join("\n\n")
}

/// A number as JavaScript writes it: no `.0` for a whole one.
fn js_number_text(value: f64) -> String {
    ou_security::log_parsers::js::js_number_to_string(value)
}

/// `buildMatchDescription`: an alert's or an incident's description of a matched indicator.
fn alert_description(
    group: &IndicatorMatchGroup,
    (start, end): (DateTime<Utc>, DateTime<Utc>),
) -> String {
    let mut parts: Vec<String> = Vec::new();
    if !group.indicator_name.is_empty() {
        parts.push(group.indicator_name.clone());
    }
    let confidence = if group.confidence > 0.0 {
        format!(", confidence {}", js_number_text(group.confidence))
    } else {
        String::new()
    };
    parts.push(format!(
        "Indicator {} ({}{confidence}) matched {} security event{} between {} and {}.",
        group.indicator_value,
        group.indicator_type,
        group.match_count,
        if group.match_count == 1 { "" } else { "s" },
        formatted_date(start),
        formatted_date(end)
    ));
    if let Some(addresses) = range_addresses_text(group) {
        parts.push(format!("Addresses inside the range: {addresses}"));
    }
    if group.stix_id.starts_with("indicator--") {
        parts.push(format!("STIX indicator: {}", group.stix_id));
    }
    if !group.sample_message.is_empty() {
        parts.push(format!("Sample event: {}", group.sample_message));
    }
    if !group.sample_observables.is_empty() {
        parts.push(format!(
            "Observables: {}",
            group
                .sample_observables
                .iter()
                .take(20)
                .cloned()
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    parts.join("\n\n")
}

/// `buildFingerprints`: `threat-intel:<feed>:<fingerprint>` of the indicator's value keyed in the
/// feed's project, and the unkeyed one the same match had before.
fn fingerprints_of(secret: &str, feed: &MatchFeed, value: &str) -> DetectionFingerprints {
    detection_fingerprints_of_source(
        secret,
        &feed.project_id.to_string(),
        DetectionFingerprintKind::ThreatIntel,
        &feed.id.to_string(),
        value,
    )
}

/// A check's split of its groups (`splitDetectionGroups`): those opened, those recorded, the
/// recorded ones past the opened, and whether there were more than it reads.
struct Split {
    opened: Vec<IndicatorMatchGroup>,
    recorded: Vec<IndicatorMatchGroup>,
    overflow: Vec<IndicatorMatchGroup>,
    more_than_read: bool,
}

fn split_groups(groups: Vec<IndicatorMatchGroup>) -> Split {
    let more_than_read = groups.len() > MAX_FINDINGS_PER_EVALUATION;
    let recorded: Vec<IndicatorMatchGroup> = groups
        .into_iter()
        .take(MAX_FINDINGS_PER_EVALUATION)
        .collect();
    Split {
        opened: recorded
            .iter()
            .take(MAX_GROUPS_PER_EVALUATION)
            .cloned()
            .collect(),
        overflow: recorded
            .iter()
            .skip(MAX_GROUPS_PER_EVALUATION)
            .cloned()
            .collect(),
        recorded,
        more_than_read,
    }
}

/// Checking feeds: the server's stores.
#[derive(Clone)]
pub struct ThreatIntelMatches {
    deps: ExecutorDeps,
}

impl std::fmt::Debug for ThreatIntelMatches {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ThreatIntelMatches").finish_non_exhaustive()
    }
}

impl ThreatIntelMatches {
    /// Over the server's stores.
    pub fn new(deps: ExecutorDeps) -> Self {
        Self { deps }
    }

    /// `enqueueProjectsWithEnabledFeeds` and `evaluateFeedsForProject`: the enabled feeds of each
    /// project that got security events since they were last checked, while `budget` lasts.
    /// Returns how many projects had a turn, how many feeds were checked, and what they found.
    ///
    /// # Errors
    ///
    /// When the projects cannot be read, or the events have nowhere to be read from.
    pub async fn match_due_feeds(
        &self,
        budget: StdDuration,
    ) -> Result<(u64, u64, MatchResult), String> {
        if self.deps.clickhouse.is_none() {
            return Err(
                "ClickHouse is not configured on this server, so no threat intel feed can be checked."
                    .to_string(),
            );
        }
        let turns = PIPELINE
            .run_round(&self.deps, budget, |project_id, until| async move {
                let turn = self.match_project(project_id, until).await;
                let (checked, found, has_more) = turn.unwrap_or_else(|error| {
                    tracing::error!("ThreatIntelMatcher: {error}");
                    (0, MatchResult::default(), false)
                });
                Turn {
                    done: (project_id, checked, found),
                    has_more,
                }
            })
            .await?;
        let mut projects = HashSet::new();
        let mut checked = 0;
        let mut total = MatchResult::default();
        for (project_id, feeds, found) in turns {
            projects.insert(project_id);
            checked += feeds;
            total.add(&found);
        }
        Ok((projects.len() as u64, checked, total))
    }

    /// One project's turn (`evaluateFeedsForProject`), until `until`: how many feeds it checked,
    /// what they found, and whether some wait.
    async fn match_project(
        &self,
        project_id: Uuid,
        until: Instant,
    ) -> Result<(u64, MatchResult, bool), String> {
        let rows = sqlx::query(
            r#"SELECT "_id", "projectId", "name", "shouldCreateAlert", "shouldCreateIncident",
                      "shouldWriteDetectionFinding", "shouldCreateCase", "alertSeverityId",
                      "incidentSeverityId", "lastEvaluatedAt"
               FROM "ThreatIntelFeed"
               WHERE "projectId" = $1 AND "isEnabled" = true AND "deletedAt" IS NULL
               ORDER BY "_id" ASC"#,
        )
        .bind(project_id)
        .fetch_all(&self.deps.pool)
        .await
        .map_err(|error| format!("The feeds of project {project_id} could not be read: {error}"))?;
        use sqlx::Row;
        let mut feeds: Vec<MatchFeed> = rows
            .iter()
            .filter_map(|row| {
                Some(MatchFeed {
                    id: row.try_get("_id").ok()?,
                    project_id: row.try_get("projectId").ok()?,
                    name: row
                        .try_get::<Option<String>, _>("name")
                        .ok()
                        .flatten()
                        .unwrap_or_default(),
                    should_create_alert: row.try_get("shouldCreateAlert").ok().flatten(),
                    should_create_incident: row.try_get("shouldCreateIncident").ok().flatten(),
                    should_write_detection_finding: row
                        .try_get("shouldWriteDetectionFinding")
                        .ok()
                        .flatten(),
                    should_create_case: row.try_get("shouldCreateCase").ok().flatten(),
                    alert_severity_id: row.try_get("alertSeverityId").ok().flatten(),
                    incident_severity_id: row.try_get("incidentSeverityId").ok().flatten(),
                    last_evaluated_at: row.try_get("lastEvaluatedAt").ok().flatten(),
                })
            })
            .collect();
        // The longest unchecked first; a feed never checked before any.
        feeds.sort_by_key(|feed| feed.last_evaluated_at.map_or(0, |at| at.timestamp_millis()));
        let mut checked = 0;
        let mut total = MatchResult::default();
        for feed in &feeds {
            if checked > 0 && Instant::now() >= until {
                return Ok((checked, total, true));
            }
            checked += 1;
            if let Some(result) = self.evaluate_feed_recording_failure(feed).await {
                total.add(&result);
            }
        }
        Ok((checked, total, false))
    }

    /// `evaluateFeedRecordingFailure`: a check, a failure recorded on the feed rather than thrown.
    pub async fn evaluate_feed_recording_failure(&self, feed: &MatchFeed) -> Option<MatchResult> {
        match self.evaluate_feed(feed).await {
            Ok(result) => Some(result),
            Err(error) => {
                tracing::error!(feed_id = %feed.id, error = %error, "ThreatIntelMatcher: error evaluating feed");
                let data = Map::from_iter([
                    ("lastEvaluatedAt".to_string(), json!(date_text(js_now()))),
                    (
                        "lastMatchError".to_string(),
                        json!(short_error_text(&error)),
                    ),
                ]);
                let written = match table("ThreatIntelFeed") {
                    Ok(feeds) => self
                        .deps
                        .service
                        .update_one_by_id(feeds, feed.id, data, None, &InteractionProps::root())
                        .await
                        .map(|_| ())
                        .map_err(|error| error.to_string()),
                    Err(error) => Err(error.to_string()),
                };
                if let Err(error) = written {
                    tracing::error!(feed_id = %feed.id, error = %error, "ThreatIntelMatcher: could not record the failure on the feed. The original error is logged above; continuing with the next item.");
                }
                None
            }
        }
    }
}

impl ThreatIntelMatches {
    /// `evaluateFeed`: one check of one feed (see the module).
    ///
    /// # Errors
    ///
    /// When the events or the indicators cannot be read.
    pub async fn evaluate_feed(&self, feed: &MatchFeed) -> Result<MatchResult, String> {
        let ch = self
            .deps
            .clickhouse
            .as_ref()
            .ok_or("ClickHouse is not configured on this server.")?;
        let end = js_now();
        let earliest = end - Duration::minutes(MATCH_MAX_LOOKBACK_IN_MINUTES);
        let start = feed
            .last_evaluated_at
            .unwrap_or_else(|| end - Duration::minutes(FIRST_MATCH_WINDOW_IN_MINUTES))
            .max(earliest);
        let window = (start, end);
        let matches = find_indicator_matches(
            ch,
            (feed.project_id, feed.id),
            window,
            MAX_FINDINGS_PER_EVALUATION + 1,
        )
        .await?;
        let split = split_groups(matches);
        let writes_findings = feed.should_write_detection_finding != Some(false);
        let overflow_notice = (!split.overflow.is_empty() || split.more_than_read).then(|| {
            describe_feed_overflow(
                split.recorded.len(),
                split.more_than_read,
                split.opened.len(),
                writes_findings,
            )
        });
        let mut result = MatchResult {
            matched_indicators: split.recorded.len() as u64,
            overflow_indicators: split.overflow.len() as u64,
            total_matches: split.recorded.iter().map(|group| group.match_count).sum(),
            ..MatchResult::default()
        };
        if !split.recorded.is_empty() {
            let secret = self.deps.service.encryption_secret().to_string();
            if feed.should_create_alert != Some(false) {
                result.alerts_created = self
                    .open_records(
                        SecurityRecordKind::Alert,
                        feed,
                        &split.opened,
                        window,
                        &secret,
                    )
                    .await;
            }
            // === true, as a detection rule's incident gate is.
            if feed.should_create_incident == Some(true) {
                result.incidents_created = self
                    .open_records(
                        SecurityRecordKind::Incident,
                        feed,
                        &split.opened,
                        window,
                        &secret,
                    )
                    .await;
            }
            let mut finding_uids: BTreeMap<String, String> = BTreeMap::new();
            if writes_findings {
                finding_uids = self.write_findings(feed, &split.recorded, &secret).await?;
                result.findings_written = finding_uids.len() as u64;
            }
            if feed.should_create_case != Some(false) {
                let matched_events = self
                    .read_matched_events(feed.project_id, &split.opened, window)
                    .await;
                let mut signals: Vec<SecurityDetectionSignal> = split
                    .opened
                    .iter()
                    .map(|group| {
                        let fingerprints = fingerprints_of(&secret, feed, &group.indicator_value);
                        SecurityDetectionSignal {
                            project_id: feed.project_id,
                            source: SOURCE_THREAT_INTEL.to_string(),
                            fingerprint: fingerprints.fingerprint,
                            former_fingerprints: fingerprints.former_fingerprints,
                            title: format!("{} — {}", feed.display_name(), group.indicator_value),
                            description: Some(match_markdown(feed, group, window)),
                            severity: severity_for_confidence(group.confidence).to_string(),
                            event_count: group.match_count,
                            group_value: Some(group.indicator_value.clone()),
                            entities: match_group_entities(group),
                            rule_name: (!feed.name.is_empty()).then(|| feed.name.clone()),
                            threat_intel_feed_id: Some(feed.id),
                            sample_message: (!group.sample_message.is_empty())
                                .then(|| group.sample_message.clone()),
                            event_uid: finding_uids.get(&group.indicator_value).cloned(),
                            matched_events: matched_events.get(&group.indicator_value).cloned(),
                            seen_at: end,
                            ..SecurityDetectionSignal::default()
                        }
                    })
                    .collect();
                if let Some(notice) = &overflow_notice {
                    signals.push(overflow_signal(feed, &split.overflow, notice, window));
                }
                let ingested = record_detections(&self.deps, signals).await;
                result.cases_opened = ingested.cases_opened;
            }
            self.record_risk(feed, &split.opened, end).await;
        }
        if let Some(notice) = &overflow_notice {
            tracing::warn!(feed_id = %feed.id, "ThreatIntelMatcher: {notice}");
        }
        let mut data = Map::from_iter([
            ("lastEvaluatedAt".to_string(), json!(date_text(end))),
            (
                "lastMatchError".to_string(),
                overflow_notice.map_or(Value::Null, Value::String),
            ),
        ]);
        if !split.recorded.is_empty() {
            data.insert("lastMatchAt".to_string(), json!(date_text(end)));
        }
        self.deps
            .service
            .update_one_by_id(
                table("ThreatIntelFeed").map_err(|error| error.to_string())?,
                feed.id,
                data,
                None,
                &InteractionProps::root(),
            )
            .await
            .map_err(|error| error.to_string())?;
        Ok(result)
    }
}

/// `buildOverflowSignal`: the one case signal about a check's overflow - it names no entity, at the
/// severity of the strongest indicator among them, under the feed's own fingerprint, so every check
/// that overflows joins the same open case.
fn overflow_signal(
    feed: &MatchFeed,
    overflow: &[IndicatorMatchGroup],
    summary: &str,
    (start, end): (DateTime<Utc>, DateTime<Utc>),
) -> SecurityDetectionSignal {
    let event_count: u64 = overflow.iter().map(|group| group.match_count).sum();
    let highest = overflow
        .iter()
        .map(|group| group.confidence)
        .fold(0.0_f64, f64::max);
    let mut parts = vec![
        FeedMarkdown::builder()
            .lit("**")
            .text(feed.display_name())
            .lit("** matched more than one check opens cases for, between ")
            .text(&formatted_date(start))
            .lit(" and ")
            .text(&formatted_date(end))
            .lit(".")
            .build()
            .into_string(),
        FeedMarkdown::builder().text(summary).build().into_string(),
    ];
    let examples: Vec<String> = overflow
        .iter()
        .map(|group| group.indicator_value.clone())
        .filter(|value| !value.is_empty())
        .take(20)
        .map(|value| FeedMarkdown::code(&value).into_string())
        .collect();
    if !examples.is_empty() {
        parts.push(format!("Among the rest: {}", examples.join(", ")));
    }
    SecurityDetectionSignal {
        project_id: feed.project_id,
        source: SOURCE_THREAT_INTEL.to_string(),
        fingerprint: format!("threat-intel:{}:overflow", feed.id),
        title: format!(
            "{} — more matches than one check opens cases for",
            feed.display_name()
        ),
        description: Some(parts.join("\n\n")),
        severity: severity_for_confidence(highest).to_string(),
        event_count,
        rule_name: (!feed.name.is_empty()).then(|| feed.name.clone()),
        threat_intel_feed_id: Some(feed.id),
        seen_at: end,
        ..SecurityDetectionSignal::default()
    }
}

impl ThreatIntelMatches {
    /// `openAlertsForMatches` / `openIncidentsForMatches`: matches partitioned by the severity their
    /// confidence earns, each partition at its own project severity.
    async fn open_records(
        &self,
        kind: SecurityRecordKind,
        feed: &MatchFeed,
        groups: &[IndicatorMatchGroup],
        window: (DateTime<Utc>, DateTime<Utc>),
        secret: &str,
    ) -> u64 {
        let mut partitions: Vec<(&'static str, Vec<&IndicatorMatchGroup>)> = Vec::new();
        for group in groups {
            let severity = severity_for_confidence(group.confidence);
            match partitions.iter_mut().find(|(known, _)| *known == severity) {
                Some((_, members)) => members.push(group),
                None => partitions.push((severity, vec![group])),
            }
        }
        let explicit = match kind {
            SecurityRecordKind::Alert => feed.alert_severity_id,
            SecurityRecordKind::Incident => feed.incident_severity_id,
        };
        let label = format!("ThreatIntelMatcher: feed {}", feed.id);
        let mut created = 0;
        for (severity, members) in partitions {
            let severity_id = match resolve_severity_id(
                &self.deps.pool,
                kind,
                feed.project_id,
                explicit,
                severity,
                is_severe(severity),
            )
            .await
            {
                Ok(Some(id)) => id,
                Ok(None) => {
                    tracing::warn!(project_id = %feed.project_id, feed_id = %feed.id, ?kind, "ThreatIntelMatcher: the project has no severities of this kind; none is opened");
                    return created;
                }
                Err(error) => {
                    tracing::error!(feed_id = %feed.id, error = %error, "ThreatIntelMatcher: the project's severities could not be read");
                    return created;
                }
            };
            let matches: Vec<AlertableMatch> = members
                .iter()
                .map(|group| {
                    let fingerprints = fingerprints_of(secret, feed, &group.indicator_value);
                    AlertableMatch {
                        fingerprint: fingerprints.fingerprint,
                        former_fingerprints: fingerprints.former_fingerprints,
                        title: format!("[Threat Intel] {} — {}", feed.name, group.indicator_value),
                        description: alert_description(group, window),
                        root_cause: FeedMarkdown::builder()
                            .lit("Threat intel feed \"")
                            .text(&feed.name)
                            .lit("\" indicator matched security events.")
                            .build()
                            .into_string(),
                        entities: match_group_entities(group),
                        ..AlertableMatch::default()
                    }
                })
                .collect();
            created += open_deduped_records_with_links(
                &self.deps.service,
                &self.deps.pool,
                self.deps.clickhouse.as_ref(),
                kind,
                feed.project_id,
                severity_id,
                &matches,
                Some(EventConnectionWindow {
                    start: window.0,
                    end: window.1,
                }),
                &label,
            )
            .await;
        }
        created
    }

    /// `riskFindingsForIndicatorMatches` and the recorder: each indicator the check opens adds to
    /// the risk of the address it names - a range's, the addresses inside it the events named. A
    /// domain or a file hash is threat intel's to judge, not somebody to look into.
    async fn record_risk(
        &self,
        feed: &MatchFeed,
        opened: &[IndicatorMatchGroup],
        seen_at: DateTime<Utc>,
    ) {
        let findings: Vec<RiskFinding> = opened
            .iter()
            .filter_map(|group| {
                let observables: Vec<String> =
                    if is_indicator_range(&group.indicator_type, &group.indicator_value) {
                        group.range_addresses.clone().unwrap_or_default()
                    } else {
                        vec![group.indicator_value.clone()]
                    };
                let entities: Vec<(String, String)> = entities_from_observables(&observables)
                    .into_iter()
                    .map(|entity| (entity.entity_type, entity.value))
                    .collect();
                let severity = severity_for_confidence(group.confidence);
                let points = risk_points_for_severity(severity);
                (!entities.is_empty() && points > 0).then(|| RiskFinding {
                    project_id: feed.project_id,
                    entities,
                    observation: Observation {
                        source_key: format!("intel:{}", feed.id),
                        source: SOURCE_THREAT_INTEL.to_string(),
                        source_name: feed.display_name().to_string(),
                        severity: severity.to_string(),
                        points,
                        seen_at,
                        threat_intel_feed_id: Some(feed.id.to_string()),
                        ..Observation::default()
                    },
                })
            })
            .collect();
        if !findings.is_empty() {
            EntityRisk::new(self.deps.clone()).record(findings).await;
        }
    }

    /// `readMatchedEvents`: the events behind each indicator a check opens, read as the check read
    /// them - every event of the window carrying the indicator among its observables but the
    /// Detection Findings, and for a range every event with an address inside it. A read that
    /// fails keeps nothing.
    async fn read_matched_events(
        &self,
        project_id: Uuid,
        opened: &[IndicatorMatchGroup],
        (start, end): (DateTime<Utc>, DateTime<Utc>),
    ) -> BTreeMap<String, MatchedEvents> {
        let Some(ch) = self.deps.clickhouse.as_ref() else {
            return BTreeMap::new();
        };
        if opened.is_empty() {
            return BTreeMap::new();
        }
        let mut ranges: Vec<NetworkAddressBlock> = Vec::new();
        let mut range_addresses: Vec<String> = Vec::new();
        for group in opened {
            if !is_indicator_range(&group.indicator_type, &group.indicator_value) {
                continue;
            }
            let Some(range) = network_address_block::parse(&group.indicator_value) else {
                continue;
            };
            ranges.push(range);
            for address in group.range_addresses.as_deref().unwrap_or_default() {
                let canonical = canonical_observable(address);
                if !range_addresses.contains(&canonical) {
                    range_addresses.push(canonical);
                }
            }
        }
        let values: Vec<String> = opened
            .iter()
            .map(|group| group.indicator_value.clone())
            .collect();
        let project = project_id.to_string();
        let condition = Statement::from_sql("1");
        let read = MatchedEventsRead {
            database: ch.database(),
            project_id: &project,
            start,
            end,
            condition: &condition,
            group_expression: None,
            group_values: &values,
            group_by_observable: true,
            group_ranges: &ranges,
            group_range_addresses: &range_addresses,
            exclude_class_uids: &[DETECTION_FINDING_CLASS_UID],
        };
        let share = matched_events_share(read.group_count());
        let settings = QuerySettings {
            max_execution_time_secs: Some(30),
            ..QuerySettings::default()
        };
        let events = ch
            .query_statement_json_values(
                &matched_events_statement(&read, share.max_events),
                &settings,
            )
            .await;
        let outcomes = ch
            .query_statement_json_values(&matched_outcomes_statement(&read), &settings)
            .await;
        match (events, outcomes) {
            (Ok(events), Ok(outcomes)) => read_matched_events_rows(&events, &outcomes, share),
            (Err(error), _) | (_, Err(error)) => {
                tracing::warn!(%project_id, error = %error, "SecurityDetectionMatchedEventsReader: the events of the project's firing could not be read to keep; its detections keep none");
                BTreeMap::new()
            }
        }
    }
}

impl ThreatIntelMatches {
    /// `writeThreatIntelFindings`: a Detection Finding for each indicator value the check records,
    /// under the threat intel service, its provenance the indicator's STIX identity. The finding's
    /// event id, by value.
    async fn write_findings(
        &self,
        feed: &MatchFeed,
        groups: &[IndicatorMatchGroup],
        secret: &str,
    ) -> Result<BTreeMap<String, String>, String> {
        let ch = self
            .deps
            .clickhouse
            .as_ref()
            .ok_or("ClickHouse is not configured on this server.")?;
        let service = telemetry_service_from_name(
            &self.deps.pool,
            feed.project_id,
            THREAT_INTEL_SERVICE_NAME,
        )
        .await?;
        let (category_uid, category_name) =
            ou_security::log_parsers::ocsf::ocsf_category_for_class_uid(2004);
        let mut uids: BTreeMap<String, String> = BTreeMap::new();
        let mut rows: Vec<Value> = Vec::new();
        for group in groups {
            let now = js_now();
            let nanos = Utc::now()
                .timestamp_nanos_opt()
                .unwrap_or_else(|| now.timestamp_millis() * 1_000_000);
            let fingerprint = fingerprints_of(secret, feed, &group.indicator_value).fingerprint;
            let event_uid = format!("threat-intel:{}:{fingerprint}:{nanos}", feed.id);
            uids.insert(group.indicator_value.clone(), event_uid.clone());
            let severity = severity_for_confidence(group.confidence);
            let from = range_addresses_text(group)
                .map(|addresses| format!(" from {addresses}"))
                .unwrap_or_default();
            let mut observables = vec![group.indicator_value.clone()];
            observables.extend(
                group
                    .sample_observables
                    .iter()
                    .filter(|observable| canonical_observable(observable) != group.indicator_value)
                    .cloned(),
            );
            let attributes = Map::from_iter([
                (
                    "oneuptime.threat.feed_id".to_string(),
                    json!(feed.id.to_string()),
                ),
                ("oneuptime.threat.feed_name".to_string(), json!(feed.name)),
                (
                    "oneuptime.threat.indicator_id".to_string(),
                    json!(group.stix_id),
                ),
                (
                    "oneuptime.threat.indicator_type".to_string(),
                    json!(group.indicator_type),
                ),
                (
                    "oneuptime.threat.indicator_value".to_string(),
                    json!(group.indicator_value),
                ),
                (
                    "oneuptime.threat.confidence".to_string(),
                    json!(js_number_text(group.confidence)),
                ),
                (
                    "oneuptime.threat.match_count".to_string(),
                    json!(group.match_count.to_string()),
                ),
            ]);
            let event = NormalizedEvent {
                time: now,
                event_uid,
                category_uid,
                category_name: category_name.to_string(),
                class_uid: 2004,
                class_name: "Detection Finding".to_string(),
                activity_name: "Create".to_string(),
                severity_id: ocsf_severity_id(severity).unwrap_or(0),
                severity_name: severity.to_string(),
                status_name: "New".to_string(),
                message: format!(
                    "Threat intel: {} — {} ({} event{}{from})",
                    feed.name,
                    group.indicator_value,
                    group.match_count,
                    if group.match_count == 1 { "" } else { "s" }
                ),
                vendor_name: "OneUptime".to_string(),
                product_name: THREAT_INTEL_PRODUCT_NAME.to_string(),
                rule_id: group.stix_id.clone(),
                rule_name: if group.indicator_name.is_empty() {
                    feed.name.clone()
                } else {
                    group.indicator_name.clone()
                },
                observables,
                attributes,
                ..NormalizedEvent::default()
            };
            rows.push(build_security_event_row(
                &event,
                feed.project_id,
                &service,
                now,
            ));
        }
        insert_security_event_rows(ch, &rows).await?;
        Ok(uids)
    }
}
