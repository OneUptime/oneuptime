//! The detections-as-code engine's scheduled runs, as Node's
//! `SecurityEvent/DetectionRuleEvaluator.ts` runs them (`DetectionRules:EvaluateDetectionRules`).
//!
//! A scheduled rule judges the security events that ARRIVED since its last run (`createdAt`),
//! whenever they happened (#10337), up to two minutes behind the clock, so every event stamped by
//! then is in the table:
//!
//! - A rule that fires on each match judges those events: each group of them fires.
//! - A rule that counts (a threshold above one, or a distinct count) reads the windows of its
//!   interval on the clock that hold those events, each as it stood when the run's last event
//!   arrived, and a group fires when the run's events are what brought its window to the count:
//!   at most once a window, whether its events arrived on time, late or across runs.
//!
//! What a run's matches do follows the rule's switches: an alert for each group the run opens
//! (unless Create Alert is off), an incident (only when Create Incident is on), a Detection
//! Finding written back into the events for every group (unless Write Detection Finding is off),
//! and a case detection (unless Create Case is off) through the case ingest, which opens or joins
//! cases with their hooks. Each group it opens adds to the risk of what it is about. The events
//! the rule's exceptions skip are never read.
//!
//! A run records where it got to only once it has done what its matches ask: a run that fails,
//! or a worker that stops part way, leaves the rule where it was (`evaluatingUntil` marks the
//! stretch being judged), and the next run judges the same stretch again, each firing done once
//! (#10489). A rule whose run failed backs off: it is tried again at its next interval, or within
//! the hour when that is longer, and the run that works judges everything since its last good
//! one, a day at a time (#10490).
//!
//! A Sigma correlation is judged the same way, by the windows its arrivals are in
//! ([`crate::sigma_correlations`]); one that reaches back past the events the project keeps says
//! so on the rule.
//!
//! A rule that runs in real time is judged as its events arrive, by the same judgement
//! ([`real_time`]).

pub mod real_time;

use crate::detection_reads::{
    detection_read_settings, read_date, read_number, read_rows, read_text, read_texts,
    ArrivedEvents, DetectionArrival, DetectionMatchGroup as MatchGroup,
};
use crate::detection_rule_exceptions::{
    and_restrictions, exceptions_filter, load_exceptions_for_project, DetectionRuleException,
};
use crate::security_case_ingest::{
    record_detections_with_ai, SecurityDetectionSignal, SOURCE_DETECTION_RULE,
};
use crate::security_entity_links::EventConnectionWindow;
use crate::security_entity_risk::recorder::{EntityRisk, RiskFinding};
use crate::security_entity_risk::score::{
    risk_points_for_severity, Observation as RiskObservation,
};
use crate::security_event_alerting::{
    open_deduped_records_with_links, resolve_severity_id, AlertableMatch, SecurityRecordKind,
};
use crate::security_event_rows::{
    insert_security_event_rows, project_retention_days, retention_date,
    telemetry_service_from_name, time_ordered_id,
};
use crate::security_signals::entities::{
    entities_from_observables, infer_security_entity_type, merge_security_entities,
    security_entity_type_for_field, SecurityEntity,
};
use crate::security_signals::matched_events::{
    matched_events_share, matched_events_statement, matched_outcomes_statement,
    read_matched_events_rows, MatchedEvents, MatchedEventsRead,
};
use crate::security_signals::{
    detection_fingerprints_of_source, is_severe_sigma_level, ocsf_severity_id,
    sigma_level_severity, DetectionFingerprintKind, DetectionFingerprints,
};
use crate::sigma_clickhouse::{
    compile, distinct_count_expression, field_expression, field_has_value,
};
use crate::sigma_correlations::{Correlation, CorrelationRead, TEMPORAL_CANDIDATE_LIMIT};
use chrono::{DateTime, Duration, TimeZone, Utc};
use ou_ai::ProjectLlm;
use ou_cache::redis_semaphore::{LockRequest, Semaphore};
use ou_db_ch::{format_clickhouse_datetime64, ChParamType, ClickHouseClient, Statement};
use ou_security::sigma::rule_set::describe_timespan;
use ou_security::sigma::{DetectionRuleDefinition, DetectionRuleHeader, SigmaCorrelationType};
use ou_security_rules::reader::RuleReader;
use ou_workers::ExecutorDeps;
use serde_json::{json, Map, Value};
use sqlx::Row;
use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration as StdDuration, Instant};
use uuid::Uuid;

/// How far behind the clock a run judges, so every event stamped by then is in the table
/// (`DETECTION_EVALUATION_DELAY_IN_SECONDS`).
pub const DETECTION_EVALUATION_DELAY_IN_SECONDS: i64 = 120;
/// The most of arrivals one read judges, and how far back a rule turned on again reads
/// (`DETECTION_MAX_LOOKBACK_IN_MINUTES`).
pub const DETECTION_MAX_LOOKBACK_IN_MINUTES: i64 = 24 * 60;
/// How soon a failing rule is tried again, at most (`DETECTION_RETRY_AFTER_FAILURE_IN_MINUTES`).
pub const DETECTION_RETRY_AFTER_FAILURE_IN_MINUTES: i64 = 60;
/// The groups a run opens alerts, incidents and cases for (`DETECTION_MAX_GROUPS_PER_EVALUATION`).
pub const DETECTION_MAX_GROUPS_PER_EVALUATION: usize = 100;
/// The groups a run records as Detection Findings (`DETECTION_MAX_FINDINGS_PER_EVALUATION`).
pub const DETECTION_MAX_FINDINGS_PER_EVALUATION: usize = 10_000;
/// How long before it arrived an event a run judges may have happened
/// (`DETECTION_LATE_EVENT_WINDOW_IN_MINUTES`).
pub const DETECTION_LATE_EVENT_WINDOW_IN_MINUTES: i64 = 24 * 60;
/// The windows one run of a rule that counts reads (`DETECTION_MAX_WINDOWS_PER_RUN`).
pub const DETECTION_MAX_WINDOWS_PER_RUN: usize = 12;
/// How far ahead of its arrival an event's own time may be
/// (`SECURITY_EVENT_MAX_FUTURE_SKEW_IN_MINUTES`).
pub const SECURITY_EVENT_MAX_FUTURE_SKEW_IN_MINUTES: i64 = 60;
const DETECTION_FIRST_SECOND_WINDOWS_LIMIT: usize = 10_000;
const DETECTIONS_SERVICE_NAME: &str = "OneUptime Detections";
const DETECTION_FINDING_CLASS_UID: i32 = 2004;
const DETECTION_FINDING_CLASS_NAME: &str = "Detection Finding";
const FINDINGS_CATEGORY_UID: i32 = 2;
const FINDINGS_CATEGORY_NAME: &str = "Findings";
const RULE_RUN_LOCK_NAMESPACE: &str = "DetectionRuleRun";
const RULE_RUN_LOCK_TIMEOUT: StdDuration = StdDuration::from_secs(10 * 60);
const DUE_RULES_PER_RUN: i64 = 500;

/// What a sweep did.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct DetectionEvalSummary {
    /// Rules due this sweep.
    pub rules_checked: u64,
    /// Rules whose run worked.
    pub rules_evaluated: u64,
    /// Rules whose run failed, recorded on the rule.
    pub rules_failed: u64,
    /// Groups the runs recorded.
    pub detections_created: u64,
    /// Alerts the runs opened.
    pub alerts_created: u64,
    /// Incidents the runs declared.
    pub incidents_created: u64,
    /// Detection Findings the runs wrote.
    pub findings_written: u64,
    /// Cases the runs opened.
    pub cases_opened: u64,
}

/// A whole second, as `createdAt` keeps it (`floorToSecond`).
fn floor_to_second(at: DateTime<Utc>) -> DateTime<Utc> {
    Utc.timestamp_opt(at.timestamp(), 0).single().unwrap_or(at)
}

fn interval_minutes(interval: Option<i64>) -> i64 {
    interval.filter(|m| *m > 0).unwrap_or(1).max(1)
}

/// A rule's arrivals: after `arrived_after`, up to and including `arrived_until`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ArrivalRange {
    /// Exclusive.
    pub arrived_after: DateTime<Utc>,
    /// Inclusive.
    pub arrived_until: DateTime<Utc>,
}

/// Whether a rule is catching up after its runs failed: its last run failed within the last day
/// (`isCatchingUpAfterFailures`).
pub fn is_catching_up_after_failures(
    now: DateTime<Utc>,
    last_failed_at: Option<DateTime<Utc>>,
) -> bool {
    last_failed_at.is_some_and(|failed| {
        failed <= now && now - failed <= Duration::minutes(DETECTION_MAX_LOOKBACK_IN_MINUTES)
    })
}

/// What a scheduled run at `now` judges (`getScheduledArrivalRange`): what arrived since the
/// rule's last run, or in the interval before for a rule that never ran; at most a day back unless
/// it is catching up after failures; up to two minutes ago.
pub fn scheduled_arrival_range(
    now: DateTime<Utc>,
    last_evaluated_at: Option<DateTime<Utc>>,
    interval: Option<i64>,
    last_failed_at: Option<DateTime<Utc>>,
) -> ArrivalRange {
    let arrived_until =
        floor_to_second(now - Duration::seconds(DETECTION_EVALUATION_DELAY_IN_SECONDS));
    let earliest = arrived_until - Duration::minutes(DETECTION_MAX_LOOKBACK_IN_MINUTES);
    let mut arrived_after = match last_evaluated_at {
        Some(last) => floor_to_second(last),
        None => arrived_until - Duration::minutes(interval_minutes(interval)),
    };
    if arrived_after < earliest
        && !(last_evaluated_at.is_some() && is_catching_up_after_failures(now, last_failed_at))
    {
        arrived_after = earliest;
    }
    ArrivalRange {
        arrived_after,
        arrived_until,
    }
}

/// The stretch a run judges next from `arrived_after`: at most a day of arrivals
/// (`getNextStretch`).
pub fn next_stretch(arrived_after: DateTime<Utc>, arrived_until: DateTime<Utc>) -> ArrivalRange {
    let longest = arrived_after + Duration::minutes(DETECTION_MAX_LOOKBACK_IN_MINUTES);
    ArrivalRange {
        arrived_after,
        arrived_until: longest.min(arrived_until),
    }
}

/// The stretch a run before this one stopped recording, judged again exactly
/// (`getStretchToJudgeAgain`).
pub fn stretch_to_judge_again(
    last_evaluated_at: Option<DateTime<Utc>>,
    evaluating_until: Option<DateTime<Utc>>,
) -> Option<ArrivalRange> {
    let arrived_after = floor_to_second(last_evaluated_at?);
    let arrived_until = floor_to_second(evaluating_until?);
    (arrived_until > arrived_after).then_some(ArrivalRange {
        arrived_after,
        arrived_until,
    })
}

/// When the events of `range` may have happened (`getArrivalEventTimeBounds`).
pub fn arrival_event_time_bounds(range: &ArrivalRange) -> (DateTime<Utc>, DateTime<Utc>) {
    (
        range.arrived_after - Duration::minutes(DETECTION_LATE_EVENT_WINDOW_IN_MINUTES),
        range.arrived_until + Duration::minutes(SECURITY_EVENT_MAX_FUTURE_SKEW_IN_MINUTES + 1),
    )
}

/// The window of a rule's interval that `time` falls in, cut on the clock from the Unix epoch
/// (`getRealTimeCountWindow`).
pub fn count_window(time: DateTime<Utc>, interval: Option<i64>) -> (DateTime<Utc>, DateTime<Utc>) {
    let length_ms = interval_minutes(interval) * 60 * 1000;
    let start_ms = time.timestamp_millis().div_euclid(length_ms) * length_ms;
    let start = Utc.timestamp_millis_opt(start_ms).single().unwrap_or(time);
    (start, start + Duration::milliseconds(length_ms))
}

/// A window of a rule's interval that holds an event a run judges (`DetectionArrivalWindow`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ArrivalWindow {
    /// Where the window starts.
    pub window_start: DateTime<Utc>,
    /// When the earliest of its events the run judges arrived.
    pub first_arrived_at: DateTime<Utc>,
}

/// The windows one run reads and how far through the arrivals it gets (`pickArrivalWindows`).
pub fn pick_arrival_windows(
    windows: &[ArrivalWindow],
    range: &ArrivalRange,
    max_windows: usize,
) -> (DateTime<Utc>, Vec<ArrivalWindow>, bool) {
    let by_start = |list: Vec<ArrivalWindow>| {
        let mut list = list;
        list.sort_by_key(|w| w.window_start);
        list
    };
    if windows.len() <= max_windows {
        return (range.arrived_until, by_start(windows.to_vec()), false);
    }
    let first_left_out = windows[max_windows];
    let judged_until = floor_to_second(first_left_out.first_arrived_at) - Duration::seconds(1);
    if judged_until <= range.arrived_after {
        return (range.arrived_after + Duration::seconds(1), Vec::new(), true);
    }
    (
        judged_until,
        by_start(
            windows
                .iter()
                .copied()
                .filter(|w| w.first_arrived_at <= judged_until)
                .collect(),
        ),
        false,
    )
}

/// Which firing a judgement is (#10489): where its stretch starts, its window, and whether it may
/// have been recorded already (`DetectionRuleFiring`).
#[derive(Debug, Clone, Copy)]
struct Firing {
    stretch_start: DateTime<Utc>,
    window_start: Option<DateTime<Utc>>,
    may_repeat: bool,
}

fn firing_key_prefix(firing: &Firing) -> String {
    format!(
        "run:{}:{}:",
        firing.stretch_start.timestamp_millis(),
        firing
            .window_start
            .map_or("each".to_string(), |w| w.timestamp_millis().to_string())
    )
}

/// A due rule, as a run reads it.
#[derive(Debug, Clone)]
struct DetectionRule {
    id: Uuid,
    project_id: Uuid,
    name: String,
    description: String,
    sigma_rule_yaml: String,
    interval: Option<i64>,
    group_by_field: Option<String>,
    distinct_count_field: Option<String>,
    match_count_threshold: i64,
    should_create_alert: Option<bool>,
    should_write_detection_finding: Option<bool>,
    should_create_incident: Option<bool>,
    should_create_case: Option<bool>,
    risk_score: Option<i64>,
    alert_severity_id: Option<Uuid>,
    incident_severity_id: Option<Uuid>,
    last_evaluated_at: Option<DateTime<Utc>>,
    evaluating_until: Option<DateTime<Utc>>,
    last_failed_at: Option<DateTime<Utc>>,
    is_enabled: bool,
    is_real_time: bool,
}

impl DetectionRule {
    fn effective_threshold(&self) -> i64 {
        self.match_count_threshold.max(1)
    }

    fn counts_in_windows(&self) -> bool {
        self.match_count_threshold > 1
            || self
                .distinct_count_field
                .as_deref()
                .is_some_and(|f| !f.trim().is_empty())
    }

    fn group_field(&self) -> Option<&str> {
        self.group_by_field
            .as_deref()
            .map(str::trim)
            .filter(|f| !f.is_empty())
    }

    fn distinct_field(&self) -> Option<&str> {
        self.distinct_count_field
            .as_deref()
            .map(str::trim)
            .filter(|f| !f.is_empty())
    }

    /// When the rule is next due on the clock rules are due by (`getDetectionRuleDueTime`).
    fn due_time(&self) -> DateTime<Utc> {
        let regular = self
            .last_evaluated_at
            .map_or(DateTime::<Utc>::MIN_UTC, |last| {
                last + Duration::minutes(interval_minutes(self.interval))
            });
        match self.last_failed_at {
            Some(failed) => {
                let retry = failed
                    + Duration::minutes(
                        interval_minutes(self.interval)
                            .min(DETECTION_RETRY_AFTER_FAILURE_IN_MINUTES),
                    );
                regular.max(retry - Duration::seconds(DETECTION_EVALUATION_DELAY_IN_SECONDS))
            }
            None => regular,
        }
    }

    fn is_due(&self, clock: DateTime<Utc>) -> bool {
        self.due_time() <= clock
    }
}

const RULE_COLUMNS: &str = r#""_id", "projectId", "name", "description", "sigmaRuleYaml",
    "evaluationIntervalInMinutes", "groupByField", "distinctCountField", "matchCountThreshold",
    "shouldCreateAlert", "shouldWriteDetectionFinding", "shouldCreateIncident", "shouldCreateCase",
    "riskScore", "alertSeverityId", "incidentSeverityId", "lastEvaluatedAt", "evaluatingUntil",
    "lastFailedAt", "isEnabled", "isRealTime""#;

/// The due-rule condition the cron and a turn ask alike (`getDueRuleCondition`).
const DUE_RULE_CONDITION: &str = r#""isEnabled" = true AND "isRealTime" = false AND "deletedAt" IS NULL
  AND GREATEST(
    CASE WHEN "lastEvaluatedAt" IS NULL THEN '-infinity'::timestamptz
      ELSE "lastEvaluatedAt" + GREATEST(1, COALESCE(NULLIF("evaluationIntervalInMinutes", 0), 1)) * interval '1 minute' END,
    CASE WHEN "lastFailedAt" IS NULL THEN '-infinity'::timestamptz
      ELSE "lastFailedAt" + LEAST(GREATEST(1, COALESCE(NULLIF("evaluationIntervalInMinutes", 0), 1)), $2::integer) * interval '1 minute' - $3::integer * interval '1 second' END
  ) <= $1::timestamptz"#;

fn read_rule(row: &sqlx::postgres::PgRow) -> Option<DetectionRule> {
    let int = |column: &str| {
        row.try_get::<Option<i32>, _>(column)
            .ok()
            .flatten()
            .map(i64::from)
    };
    let text = |column: &str| row.try_get::<Option<String>, _>(column).ok().flatten();
    let flag = |column: &str| row.try_get::<Option<bool>, _>(column).ok().flatten();
    let date = |column: &str| {
        row.try_get::<Option<DateTime<Utc>>, _>(column)
            .ok()
            .flatten()
    };
    let id = |column: &str| row.try_get::<Option<Uuid>, _>(column).ok().flatten();
    Some(DetectionRule {
        id: row.try_get("_id").ok()?,
        project_id: row.try_get("projectId").ok()?,
        name: text("name").unwrap_or_default(),
        description: text("description").unwrap_or_default(),
        sigma_rule_yaml: text("sigmaRuleYaml").unwrap_or_default(),
        interval: int("evaluationIntervalInMinutes"),
        group_by_field: text("groupByField"),
        distinct_count_field: text("distinctCountField"),
        match_count_threshold: int("matchCountThreshold").unwrap_or(1),
        should_create_alert: flag("shouldCreateAlert"),
        should_write_detection_finding: flag("shouldWriteDetectionFinding"),
        should_create_incident: flag("shouldCreateIncident"),
        should_create_case: flag("shouldCreateCase"),
        risk_score: int("riskScore"),
        alert_severity_id: id("alertSeverityId"),
        incident_severity_id: id("incidentSeverityId"),
        last_evaluated_at: date("lastEvaluatedAt"),
        evaluating_until: date("evaluatingUntil"),
        last_failed_at: date("lastFailedAt"),
        is_enabled: flag("isEnabled").unwrap_or(false),
        is_real_time: flag("isRealTime").unwrap_or(false),
    })
}

/// What one judgement reads, and what its matches say they cover (`DetectionRuleRead`).
#[derive(Debug, Clone)]
struct RuleRead {
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    covered_from: Option<DateTime<Utc>>,
    covered_until: DateTime<Utc>,
    restrict_to: Option<Statement>,
    count_arrival: Option<DetectionArrival>,
    read_first_seen: bool,
    /// Which firing it is, for a scheduled run's; a real-time one has no other to tell it from.
    firing: Option<Firing>,
    /// True during `SecuritySetup.runTest`: skips alerts, incidents, findings, entity risk,
    /// overflow cases, and schedule stamps; marks case signals as `is_setup_test`.
    is_setup_test: bool,
}

/// What a judgement did (`DetectionRuleEvaluationResult`).
#[derive(Debug, Clone, Default)]
struct Judgement {
    matched_groups: u64,
    alerts_created: u64,
    incidents_created: u64,
    findings_written: u64,
    cases_opened: u64,
    /// That it matched more groups than it opens.
    overflow_notice: Option<String>,
    /// That it did not read all it was asked to.
    read_notice: Option<String>,
}

impl Judgement {
    fn add(&mut self, other: Judgement) {
        self.matched_groups += other.matched_groups;
        self.alerts_created += other.alerts_created;
        self.incidents_created += other.incidents_created;
        self.findings_written += other.findings_written;
        self.cases_opened += other.cases_opened;
        if other.overflow_notice.is_some() {
            self.overflow_notice = other.overflow_notice;
        }
        if other.read_notice.is_some() {
            self.read_notice = other.read_notice;
        }
    }

    /// What the rule says of the run (`joinDetectionRunNotices`).
    fn notice(&self) -> Option<String> {
        let notices: Vec<&str> = [&self.overflow_notice, &self.read_notice]
            .into_iter()
            .filter_map(Option::as_deref)
            .collect();
        (!notices.is_empty()).then(|| notices.join(" "))
    }
}

/// A rule with what its YAML compiles to, ready to judge.
struct RuleDefinition {
    header: DetectionRuleHeader,
    definition: DetectionRuleDefinition,
    /// Every event it reads.
    condition: Statement,
    /// What groups them; `None` for one group of all.
    group: Option<Statement>,
}

impl RuleDefinition {
    fn correlation(&self) -> Option<Correlation<'_>> {
        match &self.definition {
            DetectionRuleDefinition::Single { .. } => None,
            DetectionRuleDefinition::Correlation {
                correlation, steps, ..
            } => Some(Correlation { correlation, steps }),
        }
    }
}

/// What evaluating one project's rules shares.
struct RunContext<'a> {
    deps: &'a ExecutorDeps,
    clickhouse: &'a ClickHouseClient,
    project_llm: Option<&'a dyn ProjectLlm>,
    encryption_secret: String,
    deadline: Instant,
    /// The moment the run judges at.
    now: DateTime<Utc>,
}

impl RunContext<'_> {
    fn has_time_left(&self) -> bool {
        Instant::now() < self.deadline
    }
}

/// Node's English long date: "Nov 5, 2025, 5:14 AM UTC" (`getDateAsFormattedString`).
fn formatted_date(at: DateTime<Utc>) -> String {
    at.format("%b %-d, %Y, %-I:%M %p UTC").to_string()
}

/// A count as Node writes it: 1,234.
pub(crate) fn format_count(count: usize) -> String {
    let digits = count.to_string();
    let mut out = String::new();
    for (index, ch) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// What a run says when it matched more groups than it opens (`describeDetectionOverflow`).
fn describe_overflow(
    matched: usize,
    more_than_read: bool,
    opened: usize,
    findings: bool,
) -> String {
    let matched_text = if more_than_read {
        format!("more than {}", format_count(matched))
    } else {
        format_count(matched)
    };
    let opened_text = format!(
        "Alerts, incidents and cases opened for the {} with the most matches",
        format_count(opened)
    );
    let recorded = if !findings {
        "the rest were not recorded, because Write Detection Finding on Match is off".to_string()
    } else if more_than_read {
        format!(
            "the {} with the most matches are Detection Findings, and the rest were not recorded",
            format_count(matched)
        )
    } else {
        "every one of them is a Detection Finding".to_string()
    };
    format!(
        "This run matched {matched_text} groups. {opened_text}; {recorded}. Raise the Match Count Threshold, or group by a coarser field."
    )
}

/// Evaluates one detection rule for the setup test (`DetectionRuleEvaluator.evaluateRule` with
/// `setupTest`): restricted to `restrict_to` between `start_time` and `end_time`, with no
/// exceptions, no alerts/incidents/findings/entity-risk, no schedule updates on the rule, and
/// `is_setup_test = true` on opened/joined case signals.
///
/// # Errors
///
/// When the rule cannot be read, ClickHouse is unreachable, or the rule YAML fails to compile.
pub async fn evaluate_rule_for_setup_test(
    deps: &ExecutorDeps,
    project_id: Uuid,
    rule_id: Uuid,
    restrict_to: Statement,
    start_time: DateTime<Utc>,
    end_time: DateTime<Utc>,
    now: DateTime<Utc>,
) -> Result<u64, String> {
    let clickhouse = deps
        .clickhouse
        .as_ref()
        .ok_or("ClickHouse is not reachable; the setup test's rule cannot be evaluated.")?;
    let sql = format!(
        r#"SELECT {RULE_COLUMNS} FROM "DetectionRule"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL LIMIT 1"#
    );
    let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(rule_id)
        .bind(project_id)
        .fetch_optional(&deps.pool)
        .await
        .map_err(|e| format!("The setup test's detection rule could not be read: {e}"))?
        .ok_or("The setup test's detection rule does not exist.")?;
    let rule =
        read_rule(&row).ok_or("The setup test's detection rule is missing required fields.")?;
    let mut reader = RuleReader::new(&deps.pool, project_id);
    let definition = bind_definition(&rule, &mut reader).await?;
    let context = RunContext {
        deps,
        clickhouse,
        project_llm: None,
        encryption_secret: deps.service.encryption_secret().to_string(),
        deadline: Instant::now() + StdDuration::from_secs(60),
        now,
    };
    let read = RuleRead {
        start: start_time,
        end: end_time,
        covered_from: None,
        covered_until: end_time,
        restrict_to: Some(restrict_to),
        count_arrival: None,
        read_first_seen: false,
        firing: None,
        is_setup_test: true,
    };
    let range = ArrivalRange {
        arrived_after: start_time,
        arrived_until: end_time,
    };
    let mut marked = true;
    let judgement = judge(
        &context,
        &rule,
        &definition,
        &read,
        &[],
        &range,
        end_time,
        &mut marked,
    )
    .await?;
    Ok(judgement.cases_opened)
}

/// Evaluates the due scheduled rules of every project, the longest overdue first, until
/// `budget` runs out (`DetectionRuleEvaluator`'s cron and project turns, taken in one run). A
/// rule left over is due next minute and resumes from its own last run.
///
/// # Errors
///
/// When the due rules cannot be read, or ClickHouse is not reachable.
pub async fn evaluate_due_detection_rules(
    deps: &ExecutorDeps,
    now: DateTime<Utc>,
    budget: StdDuration,
) -> Result<DetectionEvalSummary, String> {
    evaluate_due_detection_rules_with_ai(deps, None, now, budget).await
}

/// Evaluates the due scheduled rules of every project, using `project_llm` to gate automatic
/// OneUptime AI triage on newly opened cases.
///
/// # Errors
///
/// When the due rules cannot be read, or ClickHouse is not reachable.
pub async fn evaluate_due_detection_rules_with_ai(
    deps: &ExecutorDeps,
    project_llm: Option<&dyn ProjectLlm>,
    now: DateTime<Utc>,
    budget: StdDuration,
) -> Result<DetectionEvalSummary, String> {
    let clickhouse = deps
        .clickhouse
        .as_ref()
        .ok_or("ClickHouse is not reachable; the detection rules cannot be evaluated.")?;
    let clock = now - Duration::seconds(DETECTION_EVALUATION_DELAY_IN_SECONDS);
    let sql = format!(
        r#"SELECT {RULE_COLUMNS} FROM "DetectionRule" WHERE {DUE_RULE_CONDITION}
           ORDER BY "projectId", "_id" LIMIT {DUE_RULES_PER_RUN}"#
    );
    let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(clock)
        .bind(i32::try_from(DETECTION_RETRY_AFTER_FAILURE_IN_MINUTES).unwrap_or(60))
        .bind(i32::try_from(DETECTION_EVALUATION_DELAY_IN_SECONDS).unwrap_or(120))
        .fetch_all(&deps.pool)
        .await
        .map_err(|e| format!("The due detection rules could not be read: {e}"))?;
    let mut by_project: BTreeMap<Uuid, Vec<DetectionRule>> = BTreeMap::new();
    for row in &rows {
        if let Some(rule) = read_rule(row) {
            if rule.is_due(clock) {
                by_project.entry(rule.project_id).or_default().push(rule);
            }
        }
    }
    let context = RunContext {
        deps,
        clickhouse,
        project_llm,
        encryption_secret: deps.service.encryption_secret().to_string(),
        deadline: Instant::now() + budget,
        now,
    };
    let mut summary = DetectionEvalSummary::default();
    for (project_id, mut rules) in by_project {
        if !context.has_time_left() {
            break;
        }
        rules.sort_by_key(DetectionRule::due_time);
        evaluate_project_rules(&context, project_id, &rules, now, &mut summary).await;
    }
    Ok(summary)
}

async fn evaluate_project_rules(
    context: &RunContext<'_>,
    project_id: Uuid,
    rules: &[DetectionRule],
    now: DateTime<Utc>,
    summary: &mut DetectionEvalSummary,
) {
    // The due rules' exceptions, one read for the turn: those that take part in any window a
    // rule may read now. A read that fails fails the turn before any rule runs.
    let clock = now - Duration::seconds(DETECTION_EVALUATION_DELAY_IN_SECONDS);
    let mut oldest = clock - Duration::minutes(DETECTION_MAX_LOOKBACK_IN_MINUTES);
    for rule in rules {
        let again = stretch_to_judge_again(rule.last_evaluated_at, rule.evaluating_until)
            .map(|r| r.arrived_after);
        let scheduled = scheduled_arrival_range(
            now,
            rule.last_evaluated_at,
            rule.interval,
            rule.last_failed_at,
        )
        .arrived_after;
        for start in [again, Some(scheduled)].into_iter().flatten() {
            oldest = oldest.min(start);
        }
    }
    let (readable_from, readable_until) = arrival_event_time_bounds(&ArrivalRange {
        arrived_after: oldest,
        arrived_until: clock,
    });
    let rule_ids: Vec<Uuid> = rules.iter().map(|r| r.id).collect();
    let exceptions = match load_exceptions_for_project(
        &context.deps.pool,
        project_id,
        &rule_ids,
        readable_from,
        readable_until,
        Utc::now(),
    )
    .await
    {
        Ok(exceptions) => exceptions,
        Err(error) => {
            tracing::error!(%project_id, error = %error, "DetectionRuleEvaluator: the project's rules wait for the next turn");
            return;
        }
    };
    // Each watchlist and other rule they name is read once for the turn.
    let mut reader = RuleReader::new(&context.deps.pool, project_id);
    for rule in rules {
        if !context.has_time_left() {
            return;
        }
        summary.rules_checked += 1;
        let rule_exceptions = exceptions.get(&rule.id).cloned().unwrap_or_default();
        evaluate_scheduled_rule(context, rule.id, &rule_exceptions, &mut reader, summary).await;
    }
}

/// One due rule's run, under the rule's own lock, the rule read again under it: a run that
/// finished since is gone on from, a rule turned off, moved to real time or no longer due is
/// left alone, and a rule another run holds is left for the next turn (`evaluateScheduledRule`).
async fn evaluate_scheduled_rule(
    context: &RunContext<'_>,
    rule_id: Uuid,
    exceptions: &[DetectionRuleException],
    reader: &mut RuleReader<'_>,
    summary: &mut DetectionEvalSummary,
) {
    let semaphore = Semaphore::from_backend(context.deps.valkey.as_deref());
    let mut request = LockRequest::new(RULE_RUN_LOCK_NAMESPACE, rule_id.to_string());
    request.lock_timeout = Some(RULE_RUN_LOCK_TIMEOUT);
    request.acquire_attempts_limit = Some(1);
    let Ok(held) = semaphore.lock(request).await else {
        tracing::debug!(%rule_id, "DetectionRuleEvaluator: the rule is being run elsewhere; left to the next turn");
        return;
    };
    let sql = format!(
        r#"SELECT {RULE_COLUMNS} FROM "DetectionRule" WHERE "_id" = $1 AND "deletedAt" IS NULL"#
    );
    let current = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(rule_id)
        .fetch_optional(&context.deps.pool)
        .await;
    let clock = context.now - Duration::seconds(DETECTION_EVALUATION_DELAY_IN_SECONDS);
    match current {
        Ok(Some(row)) => {
            if let Some(rule) = read_rule(&row) {
                if rule.is_enabled && !rule.is_real_time && rule.is_due(clock) {
                    match run_scheduled(context, &rule, exceptions, reader).await {
                        Ok(judgement) => {
                            summary.rules_evaluated += 1;
                            summary.detections_created += judgement.matched_groups;
                            summary.alerts_created += judgement.alerts_created;
                            summary.incidents_created += judgement.incidents_created;
                            summary.findings_written += judgement.findings_written;
                            summary.cases_opened += judgement.cases_opened;
                        }
                        Err(error) => {
                            summary.rules_failed += 1;
                            record_failure(context, rule.id, &error).await;
                        }
                    }
                }
            }
        }
        Ok(None) => {}
        Err(error) => {
            tracing::error!(%rule_id, error = %error, "DetectionRuleEvaluator: the rule could not be read again under its run lock; left to the next turn");
        }
    }
    if let Err(error) = semaphore.release(&held).await {
        tracing::debug!(%rule_id, error = %error, "DetectionRuleEvaluator: the rule's run lock runs out on its own");
    }
}

async fn record_failure(context: &RunContext<'_>, rule_id: Uuid, error: &str) {
    tracing::error!(%rule_id, error, "DetectionRuleEvaluator: error evaluating rule");
    let message: String = error.chars().take(1000).collect();
    let written = sqlx::query(
        r#"UPDATE "DetectionRule" SET "lastError" = $2, "lastFailedAt" = $3, "updatedAt" = $3
           WHERE "_id" = $1"#,
    )
    .bind(rule_id)
    .bind(message)
    .bind(context.now)
    .execute(&context.deps.pool)
    .await;
    if let Err(error) = written {
        tracing::error!(%rule_id, error = %error, "DetectionRuleEvaluator: the rule's failure could not be recorded");
    }
}

/// What the rule's YAML asks, its watchlists read (`bindDefinition`).
async fn bind_definition(
    rule: &DetectionRule,
    reader: &mut RuleReader<'_>,
) -> Result<RuleDefinition, String> {
    let definition = reader.parse(Some(rule.id), &rule.sigma_rule_yaml).await?;
    let definition = reader.bind(definition).await?;
    let (condition, group) = match &definition {
        DetectionRuleDefinition::Single { rule: sigma, .. } => {
            (compile(sigma)?, rule.group_field().map(field_expression))
        }
        DetectionRuleDefinition::Correlation {
            correlation, steps, ..
        } => Correlation { correlation, steps }.events_read()?,
    };
    Ok(RuleDefinition {
        header: definition.header(),
        definition,
        condition,
        group,
    })
}

/// The run: a stretch judged again first, then what arrived since, a day at a time
/// (`runScheduled`).
async fn run_scheduled(
    context: &RunContext<'_>,
    rule: &DetectionRule,
    exceptions: &[DetectionRuleException],
    reader: &mut RuleReader<'_>,
) -> Result<Judgement, String> {
    let definition = bind_definition(rule, reader).await?;
    let scheduled = scheduled_arrival_range(
        context.now,
        rule.last_evaluated_at,
        rule.interval,
        rule.last_failed_at,
    );
    let mut judge_again = stretch_to_judge_again(rule.last_evaluated_at, rule.evaluating_until);
    let mut arrived_after = judge_again.map_or(scheduled.arrived_after, |r| r.arrived_after);
    let mut total = Judgement::default();
    while judge_again.is_some() || arrived_after < scheduled.arrived_until {
        let range =
            judge_again.unwrap_or_else(|| next_stretch(arrived_after, scheduled.arrived_until));
        let may_repeat = judge_again.is_some();
        let (judged_until, judgement) =
            judge_arrivals(context, rule, &definition, &range, exceptions, may_repeat).await?;
        record_scheduled_run(context, rule, judged_until, &judgement).await?;
        arrived_after = judged_until;
        total.add(judgement);
        judge_again = None;
        if !context.has_time_left() {
            break;
        }
    }
    Ok(total)
}

async fn record_scheduled_run(
    context: &RunContext<'_>,
    rule: &DetectionRule,
    judged_until: DateTime<Utc>,
    judgement: &Judgement,
) -> Result<(), String> {
    let notice = judgement.notice();
    if let Some(notice) = &notice {
        tracing::warn!(rule_id = %rule.id, "DetectionRuleEvaluator: {notice}");
    }
    sqlx::query(
        r#"UPDATE "DetectionRule"
           SET "lastEvaluatedAt" = $2, "evaluatingUntil" = NULL, "lastFailedAt" = NULL,
               "lastError" = $3,
               "lastMatchAt" = CASE WHEN $4 THEN $2 ELSE "lastMatchAt" END,
               "updatedAt" = NOW()
           WHERE "_id" = $1"#,
    )
    .bind(rule.id)
    .bind(judged_until)
    .bind(notice)
    .bind(judgement.matched_groups > 0)
    .execute(&context.deps.pool)
    .await
    .map_err(|e| format!("Where the rule's run got to could not be recorded: {e}"))?;
    Ok(())
}

/// Marks the stretch on the rule before any of its firings does anything (`markScheduledRun`).
async fn mark_scheduled_run(
    context: &RunContext<'_>,
    rule: &DetectionRule,
    arrived_after: DateTime<Utc>,
    judged_until: DateTime<Utc>,
) -> Result<(), String> {
    sqlx::query(
        r#"UPDATE "DetectionRule" SET "lastEvaluatedAt" = $2, "evaluatingUntil" = $3 WHERE "_id" = $1"#,
    )
    .bind(rule.id)
    .bind(arrived_after)
    .bind(judged_until)
    .execute(&context.deps.pool)
    .await
    .map_err(|e| format!("The stretch being judged could not be marked on the rule: {e}"))?;
    Ok(())
}

/// The events of a scheduled run that arrived in `range` and happened from `start` to `end`.
fn run_arrival(range: &ArrivalRange, start: DateTime<Utc>, end: DateTime<Utc>) -> DetectionArrival {
    DetectionArrival {
        events: ArrivedEvents::Run {
            after: range.arrived_after,
            until: range.arrived_until,
        },
        candidate_start: start,
        candidate_end: end,
    }
}

/// A stretch of arrivals, judged as the rule fires (`judgeArrivals`).
async fn judge_arrivals(
    context: &RunContext<'_>,
    rule: &DetectionRule,
    definition: &RuleDefinition,
    range: &ArrivalRange,
    exceptions: &[DetectionRuleException],
    may_repeat: bool,
) -> Result<(DateTime<Utc>, Judgement), String> {
    let (happened_after, happened_before) = arrival_event_time_bounds(range);
    let mut marked = may_repeat;
    if !rule.counts_in_windows() && definition.correlation().is_none() {
        let arrival = run_arrival(range, happened_after, happened_before);
        let read = RuleRead {
            start: happened_after,
            end: happened_before,
            covered_from: Some(range.arrived_after),
            covered_until: range.arrived_until,
            restrict_to: Some(arrival.is_candidate()),
            count_arrival: None,
            read_first_seen: true,
            firing: Some(Firing {
                stretch_start: range.arrived_after,
                window_start: None,
                may_repeat,
            }),
            is_setup_test: false,
        };
        let judgement = judge(
            context,
            rule,
            definition,
            &read,
            exceptions,
            range,
            range.arrived_until,
            &mut marked,
        )
        .await?;
        return Ok((range.arrived_until, judgement));
    }
    let filter = exceptions_filter(exceptions);
    let condition = and_restrictions(Some(&definition.condition), filter.as_ref())
        .unwrap_or_else(|| definition.condition.clone());
    let windows = read_arrival_windows(
        context,
        rule,
        &condition,
        range,
        DETECTION_MAX_WINDOWS_PER_RUN + 1,
    )
    .await?;
    let (mut judged_until, mut picked, read_first_second) =
        pick_arrival_windows(&windows, range, DETECTION_MAX_WINDOWS_PER_RUN);
    if read_first_second {
        let first_second = ArrivalRange {
            arrived_after: range.arrived_after,
            arrived_until: judged_until,
        };
        let windows = read_arrival_windows(
            context,
            rule,
            &condition,
            &first_second,
            DETECTION_FIRST_SECOND_WINDOWS_LIMIT,
        )
        .await?;
        let repicked = pick_arrival_windows(
            &windows,
            &first_second,
            DETECTION_FIRST_SECOND_WINDOWS_LIMIT,
        );
        judged_until = repicked.0;
        picked = repicked.1;
    }
    let mut total = Judgement::default();
    for window in picked {
        let (window_start, window_end) = count_window(window.window_start, rule.interval);
        let judged = ArrivalRange {
            arrived_after: range.arrived_after,
            arrived_until: judged_until,
        };
        let arrival = run_arrival(&judged, window_start, window_end);
        let read = RuleRead {
            start: window_start,
            end: window_end,
            covered_from: None,
            covered_until: window_end.min(judged_until),
            restrict_to: None,
            count_arrival: Some(arrival),
            read_first_seen: false,
            firing: Some(Firing {
                stretch_start: range.arrived_after,
                window_start: Some(window_start),
                may_repeat,
            }),
            is_setup_test: false,
        };
        let judgement = judge(
            context,
            rule,
            definition,
            &read,
            exceptions,
            range,
            judged_until,
            &mut marked,
        )
        .await?;
        total.add(judgement);
    }
    Ok((judged_until, total))
}

/// The windows of the rule's interval that hold an event the run judges, earliest first arrival
/// first (`findDetectionArrivalWindows`).
async fn read_arrival_windows(
    context: &RunContext<'_>,
    rule: &DetectionRule,
    condition: &Statement,
    range: &ArrivalRange,
    limit: usize,
) -> Result<Vec<ArrivalWindow>, String> {
    let (happened_after, happened_before) = arrival_event_time_bounds(range);
    let window_seconds = interval_minutes(rule.interval) * 60;
    let mut stmt = Statement::from_sql("SELECT intDiv(toUnixTimestamp(time), ");
    stmt.push_param(ChParamType::Int64, window_seconds.to_string());
    stmt.push_sql(") AS windowIndex, min(createdAt) AS firstArrivedAt FROM ");
    stmt.push_identifier(context.clickhouse.database());
    stmt.push_sql(".SecurityEventItemV1 WHERE projectId = ");
    stmt.push_param(ChParamType::String, rule.project_id.to_string());
    stmt.push_sql(" AND time >= ");
    stmt.push_param(
        ChParamType::DateTime64,
        format_clickhouse_datetime64(happened_after),
    );
    stmt.push_sql(" AND time < ");
    stmt.push_param(
        ChParamType::DateTime64,
        format_clickhouse_datetime64(happened_before),
    );
    stmt.push_sql(" AND ");
    stmt.append(&run_arrival(range, happened_after, happened_before).is_candidate());
    stmt.push_sql(" AND (");
    stmt.append(condition);
    stmt.push_sql(") GROUP BY windowIndex ORDER BY firstArrivedAt ASC, windowIndex ASC LIMIT ");
    stmt.push_param(ChParamType::Int64, limit.max(1).to_string());
    let rows = read_rows(context.clickhouse, &stmt, "The rule's windows").await?;
    Ok(rows
        .iter()
        .filter_map(|row| {
            let index = read_number(row.get("windowIndex"));
            let first = read_date(row.get("firstArrivedAt"))?;
            let start = Utc.timestamp_opt(index * window_seconds, 0).single()?;
            Some(ArrivalWindow {
                window_start: start,
                first_arrived_at: first,
            })
        })
        .collect())
}

/// What a run says when its rule reaches back past the events the project keeps
/// (`describeDetectionRetentionNotice`).
fn describe_retention(correlation: &Correlation<'_>, retention_in_days: i64) -> Option<String> {
    const DAY: i64 = 24 * 60 * 60;
    let lookback = correlation.lookback_in_seconds();
    if lookback <= retention_in_days * DAY {
        return None;
    }
    let kept = describe_timespan(retention_in_days * DAY);
    let needed = describe_timespan((lookback + DAY - 1) / DAY * DAY);
    let lookback = describe_timespan(lookback);
    let place = "Project Settings > Telemetry & APM > Data Retention";
    Some(
        if correlation.correlation.correlation_type == SigmaCorrelationType::NewValue {
            format!("This run looked back {kept}, not the {lookback} this rule asks for: security events are kept for {kept}, so a value last seen before then reads as new. Keep them for at least {needed} under {place}, or shorten the rule's timespan to {kept}.")
        } else {
            format!("This run read {kept} of events, not the {lookback} this rule's window needs: security events are kept for {kept}, so it counts only those. Keep them for at least {needed} under {place}, or shorten the rule's timespan.")
        },
    )
}

/// The groups a correlation matched in one read, and what the run says of it.
async fn find_correlation_matches(
    context: &RunContext<'_>,
    rule: &DetectionRule,
    correlation: &Correlation<'_>,
    read: &RuleRead,
    filter: Option<&Statement>,
) -> Result<(Vec<MatchGroup>, Option<String>), String> {
    let retention_in_days = project_retention_days(&context.deps.pool, rule.project_id).await?;
    let restrict_to = and_restrictions(read.restrict_to.as_ref(), filter);
    let matches = CorrelationRead {
        project_id: rule.project_id,
        start: read.start,
        end: read.end,
        restrict_to: restrict_to.as_ref(),
        arrival: read.count_arrival.as_ref(),
        kept_at: Utc::now(),
        retention_in_days,
        max_groups: DETECTION_MAX_FINDINGS_PER_EVALUATION + 1,
    }
    .find_matches(correlation, context.clickhouse)
    .await?;
    let capped = matches.is_capped.then(|| {
        format!("This run checked the {TEMPORAL_CANDIDATE_LIMIT} most recently active groups; the next runs check the rest.")
    });
    let notices: Vec<String> = [capped, describe_retention(correlation, retention_in_days)]
        .into_iter()
        .flatten()
        .collect();
    Ok((
        matches.groups,
        (!notices.is_empty()).then(|| notices.join(" ")),
    ))
}

/// The groups of one read (`findSingleRuleMatches` through `SecurityEventService.findDetectionMatches`).
async fn find_matches(
    context: &RunContext<'_>,
    rule: &DetectionRule,
    definition: &RuleDefinition,
    read: &RuleRead,
    filter: Option<&Statement>,
) -> Result<Vec<MatchGroup>, String> {
    let restricted = and_restrictions(Some(&definition.condition), read.restrict_to.as_ref());
    let condition = and_restrictions(restricted.as_ref(), filter)
        .unwrap_or_else(|| definition.condition.clone());
    let group = rule.group_field().map(field_expression);
    let distinct = rule.distinct_field().map(distinct_count_expression);
    let has_value = rule.group_field().map(field_has_value);
    let threshold = rule.effective_threshold();
    let mut stmt = Statement::from_sql("SELECT ");
    match &group {
        Some(group) => {
            stmt.append(group);
        }
        None => {
            stmt.push_sql("''");
        }
    }
    stmt.push_sql(" AS groupValue, count() AS matchCount, ");
    match &distinct {
        Some(distinct) => {
            stmt.push_sql("uniqExact(nullIf(");
            stmt.append(distinct);
            stmt.push_sql(", ''))");
        }
        None => {
            stmt.push_sql("0");
        }
    }
    stmt.push_sql(" AS distinctCount");
    if let Some(arrival) = &read.count_arrival {
        stmt.push_sql(", countIf(");
        stmt.append(&arrival.arrived_before());
        stmt.push_sql(") AS matchCountBefore, ");
        match &distinct {
            Some(distinct) => {
                stmt.push_sql("uniqExactIf(nullIf(");
                stmt.append(distinct);
                stmt.push_sql(", ''), ");
                stmt.append(&arrival.arrived_before());
                stmt.push_sql(")");
            }
            None => {
                stmt.push_sql("0");
            }
        }
        stmt.push_sql(" AS distinctCountBefore, countIf(");
        stmt.append(&arrival.is_candidate());
        stmt.push_sql(") AS candidateMatches");
    }
    if read.read_first_seen {
        stmt.push_sql(", min(time) AS firstSeenAt");
    }
    stmt.push_sql(", any(message) AS sampleMessage, arrayDistinct(arrayFlatten(groupArray(20)(observables))) AS sampleObservables FROM ");
    stmt.push_identifier(context.clickhouse.database());
    stmt.push_sql(".SecurityEventItemV1 WHERE projectId = ");
    stmt.push_param(ChParamType::String, rule.project_id.to_string());
    stmt.push_sql(" AND time >= ");
    stmt.push_param(
        ChParamType::DateTime64,
        format_clickhouse_datetime64(read.start),
    );
    stmt.push_sql(" AND time < ");
    stmt.push_param(
        ChParamType::DateTime64,
        format_clickhouse_datetime64(read.end),
    );
    stmt.push_sql(" AND (");
    stmt.append(&condition);
    stmt.push_sql(")");
    let leaves_out_no_value = group.is_some() && (distinct.is_some() || threshold > 1);
    if leaves_out_no_value {
        if let Some(has_value) = &has_value {
            stmt.push_sql(" AND (");
            stmt.append(has_value);
            stmt.push_sql(")");
        }
    }
    if let Some(arrival) = &read.count_arrival {
        stmt.push_sql(" AND ");
        stmt.append(&arrival.arrived_by());
        if let Some(group) = &group {
            stmt.push_sql(" AND ");
            stmt.append(group);
            stmt.push_sql(" IN (SELECT ");
            stmt.append(group);
            stmt.push_sql(" FROM ");
            stmt.push_identifier(context.clickhouse.database());
            stmt.push_sql(".SecurityEventItemV1 WHERE projectId = ");
            stmt.push_param(ChParamType::String, rule.project_id.to_string());
            stmt.push_sql(" AND time >= ");
            stmt.push_param(
                ChParamType::DateTime64,
                format_clickhouse_datetime64(arrival.candidate_start),
            );
            stmt.push_sql(" AND time < ");
            stmt.push_param(
                ChParamType::DateTime64,
                format_clickhouse_datetime64(arrival.candidate_end),
            );
            stmt.push_sql(" AND ");
            stmt.append(&arrival.is_candidate());
            if leaves_out_no_value {
                if let Some(has_value) = &has_value {
                    stmt.push_sql(" AND (");
                    stmt.append(has_value);
                    stmt.push_sql(")");
                }
            }
            stmt.push_sql(")");
        }
    }
    stmt.push_sql(" GROUP BY groupValue");
    let counted = if distinct.is_some() {
        "distinctCount"
    } else {
        "matchCount"
    };
    if read.count_arrival.is_some() {
        stmt.push_sql(&format!(" HAVING candidateMatches > 0 AND {counted} >= "));
        stmt.push_param(ChParamType::Int64, threshold.to_string());
        stmt.push_sql(&format!(" AND {counted}Before < "));
        stmt.push_param(ChParamType::Int64, threshold.to_string());
    } else if distinct.is_some() || threshold > 1 {
        stmt.push_sql(&format!(" HAVING {counted} >= "));
        stmt.push_param(ChParamType::Int64, threshold.to_string());
    }
    stmt.push_sql(&format!(" ORDER BY {counted} DESC LIMIT "));
    stmt.push_param(
        ChParamType::Int64,
        (DETECTION_MAX_FINDINGS_PER_EVALUATION + 1).to_string(),
    );
    let rows = read_rows(context.clickhouse, &stmt, "The rule's matches").await?;
    let uses_distinct = distinct.is_some();
    Ok(rows
        .iter()
        .map(|row| MatchGroup {
            group_value: read_text(row.get("groupValue")),
            match_count: read_number(row.get("matchCount")),
            distinct_count: read_number(row.get("distinctCount")),
            sample_message: read_text(row.get("sampleMessage")),
            sample_observables: read_texts(row.get("sampleObservables")),
            first_seen_at: read
                .read_first_seen
                .then(|| read_date(row.get("firstSeenAt")))
                .flatten(),
            ..MatchGroup::default()
        })
        // The query's HAVING already enforces the threshold; it is applied again here so the
        // firing does not depend on which side built the rows (`doesGroupMeetDetectionThreshold`).
        .filter(|group| {
            group.match_count > 0
                && (if uses_distinct {
                    group.distinct_count
                } else {
                    group.match_count
                }) >= threshold
        })
        .collect())
}

fn fingerprints_of(
    context: &RunContext<'_>,
    rule: &DetectionRule,
    group_value: &str,
) -> DetectionFingerprints {
    detection_fingerprints_of_source(
        &context.encryption_secret,
        &rule.project_id.to_string(),
        DetectionFingerprintKind::DetectionRule,
        &rule.id.to_string(),
        group_value,
    )
}

/// The name of one group's firing, and the names it had before #11130
/// (`getDetectionFiringKey`, `getDetectionFormerFiringKeys`).
fn firing_keys_of(
    context: &RunContext<'_>,
    rule: &DetectionRule,
    firing: Option<&Firing>,
    group_value: &str,
) -> (Option<String>, Vec<String>) {
    let Some(prefix) = firing.map(firing_key_prefix) else {
        return (None, Vec::new());
    };
    let project = rule.project_id.to_string();
    let current = format!(
        "{prefix}{}",
        crate::security_signals::detection_fingerprint(
            &context.encryption_secret,
            &project,
            DetectionFingerprintKind::DetectionRule,
            group_value,
        )
    );
    let legacy = format!(
        "{prefix}{}",
        crate::security_signals::legacy_detection_fingerprint(
            DetectionFingerprintKind::DetectionRule,
            group_value
        )
    );
    let former = if legacy == current {
        Vec::new()
    } else {
        vec![legacy]
    };
    (Some(current), former)
}

/// What a group is about: its value - or each a correlation grouped by - typed by its field, and
/// its sample observables (`getMatchGroupEntities`).
fn group_entities(rule: &DetectionRule, group: &MatchGroup) -> Vec<SecurityEntity> {
    let entity = |field: Option<&str>, value: &str| {
        let entity_type = security_entity_type_for_field(field)
            .unwrap_or_else(|| infer_security_entity_type(value));
        SecurityEntity::new(entity_type, value)
    };
    let group_entities: Vec<SecurityEntity> = match &group.group_fields {
        Some(fields) => fields
            .iter()
            .map(|(field, value)| entity(Some(field), value))
            .collect(),
        None if group.group_value.is_empty() => Vec::new(),
        None => vec![entity(rule.group_field(), &group.group_value)],
    };
    let observed = entities_from_observables(&group.sample_observables);
    merge_security_entities(&[&group_entities, &observed])
}

fn match_title(rule: &DetectionRule, group: &MatchGroup) -> String {
    if group.group_value.is_empty() {
        format!("[Detection] {}", rule.name)
    } else {
        format!("[Detection] {} — {}", rule.name, group.group_value)
    }
}

fn match_description(
    rule: &DetectionRule,
    header: &DetectionRuleHeader,
    group: &MatchGroup,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> String {
    let mut parts: Vec<String> = Vec::new();
    let description = if rule.description.is_empty() {
        &header.description
    } else {
        &rule.description
    };
    if !description.is_empty() {
        parts.push(description.clone());
    }
    parts.push(format!(
        "Detection rule matched {} security event{} between {} and {}.",
        group.match_count,
        if group.match_count == 1 { "" } else { "s" },
        formatted_date(start),
        formatted_date(end)
    ));
    if let Some(summary) = &group.summary {
        parts.push(format!("What happened: {summary}."));
    } else if let Some(field) = rule.distinct_field() {
        parts.push(format!(
            "{} distinct {field} value{} across these events (rule threshold: {}).",
            group.distinct_count,
            if group.distinct_count == 1 { "" } else { "s" },
            rule.effective_threshold()
        ));
    }
    if !group.sample_message.is_empty() {
        parts.push(format!("Sample event: {}", group.sample_message));
    }
    if !group.sample_observables.is_empty() {
        let shown: Vec<&str> = group
            .sample_observables
            .iter()
            .take(20)
            .map(String::as_str)
            .collect();
        parts.push(format!("Observables: {}", shown.join(", ")));
    }
    parts.join("\n\n")
}

/// A case detection's description (`detectionRuleMatchMarkdown`).
fn match_markdown(
    rule_name: &str,
    rule_description: &str,
    group: &MatchGroup,
    distinct: Option<(&str, i64)>,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> String {
    use ou_markdown::FeedMarkdown;
    let mut parts: Vec<String> = Vec::new();
    if !rule_description.trim().is_empty() {
        parts.push(rule_description.trim().to_string());
    }
    let count = group.match_count.to_string();
    let plural = if group.match_count == 1 { "" } else { "s" };
    let window_start = formatted_date(start);
    let window_end = formatted_date(end);
    parts.push(
        FeedMarkdown::builder()
            .lit("Detection rule **")
            .text(rule_name)
            .lit("** matched ")
            .text(&count)
            .lit(" security event")
            .lit(plural)
            .lit(" between ")
            .text(&window_start)
            .lit(" and ")
            .text(&window_end)
            .lit(".")
            .build()
            .into_string(),
    );
    if let Some(summary) = &group.summary {
        parts.push(
            FeedMarkdown::builder()
                .lit("What happened: ")
                .text(summary)
                .lit(".")
                .build()
                .into_string(),
        );
    }
    if let Some((field, threshold)) = distinct.filter(|_| group.summary.is_none()) {
        let distinct_count = group.distinct_count.to_string();
        let code = FeedMarkdown::code(field);
        let threshold = threshold.to_string();
        parts.push(
            FeedMarkdown::builder()
                .text(&distinct_count)
                .lit(" distinct ")
                .markdown(&code)
                .lit(if group.distinct_count == 1 {
                    " value"
                } else {
                    " values"
                })
                .lit(" across these events (rule threshold: ")
                .text(&threshold)
                .lit(").")
                .build()
                .into_string(),
        );
    }
    if !group.sample_message.is_empty() {
        let code = FeedMarkdown::code(&group.sample_message);
        parts.push(
            FeedMarkdown::builder()
                .lit("Sample event: ")
                .markdown(&code)
                .build()
                .into_string(),
        );
    }
    if !group.sample_observables.is_empty() {
        let codes: Vec<String> = group
            .sample_observables
            .iter()
            .take(20)
            .map(|value| FeedMarkdown::code(value).into_string())
            .collect();
        parts.push(format!("Observables: {}", codes.join(", ")));
    }
    parts.join("\n\n")
}

fn root_cause(rule_name: &str) -> String {
    ou_markdown::FeedMarkdown::builder()
        .lit("Sigma detection rule \"")
        .text(rule_name)
        .lit("\" matched security events.")
        .build()
        .into_string()
}

/// One judgement of a rule's read: its groups recorded, alerted, declared, written and handed to
/// the cases as the rule's switches say (`judge`).
#[allow(clippy::too_many_arguments)]
async fn judge(
    context: &RunContext<'_>,
    rule: &DetectionRule,
    definition: &RuleDefinition,
    read: &RuleRead,
    exceptions: &[DetectionRuleException],
    range: &ArrivalRange,
    judged_until: DateTime<Utc>,
    marked: &mut bool,
) -> Result<Judgement, String> {
    let filter = exceptions_filter(exceptions);
    let (matched, read_notice) = match definition.correlation() {
        Some(correlation) => {
            find_correlation_matches(context, rule, &correlation, read, filter.as_ref()).await?
        }
        None => (
            find_matches(context, rule, definition, read, filter.as_ref()).await?,
            None,
        ),
    };
    let recorded: Vec<MatchGroup> = matched
        .iter()
        .take(DETECTION_MAX_FINDINGS_PER_EVALUATION)
        .cloned()
        .collect();
    let more_than_read = matched.len() > DETECTION_MAX_FINDINGS_PER_EVALUATION;
    let opened: Vec<MatchGroup> = recorded
        .iter()
        .take(DETECTION_MAX_GROUPS_PER_EVALUATION)
        .cloned()
        .collect();
    let overflow: Vec<MatchGroup> = recorded
        .iter()
        .skip(DETECTION_MAX_GROUPS_PER_EVALUATION)
        .cloned()
        .collect();
    let mut covered_from = read.covered_from.unwrap_or(read.start);
    for group in &recorded {
        if let Some(first) = group.first_seen_at {
            covered_from = covered_from.min(first);
        }
    }
    let setup_test = read.is_setup_test;
    let covered_until = read.covered_until;
    let writes_findings = !setup_test && rule.should_write_detection_finding != Some(false);
    let overflow_notice = (!overflow.is_empty() || more_than_read).then(|| {
        describe_overflow(
            recorded.len(),
            more_than_read,
            opened.len(),
            writes_findings,
        )
    });
    let mut judgement = Judgement {
        matched_groups: u64::try_from(recorded.len()).unwrap_or(u64::MAX),
        overflow_notice: overflow_notice.clone(),
        read_notice,
        ..Judgement::default()
    };
    if recorded.is_empty() {
        return Ok(judgement);
    }
    // The stretch is marked on the rule before any of its firings does anything.
    if !setup_test && !*marked {
        mark_scheduled_run(context, rule, range.arrived_after, judged_until).await?;
        *marked = true;
    }
    let rule_name = if rule.name.is_empty() {
        definition.header.title.clone()
    } else {
        rule.name.clone()
    };
    let level = definition.header.level.as_str();
    let severity = sigma_level_severity(level);

    if !setup_test
        && (rule.should_create_alert != Some(false) || rule.should_create_incident == Some(true))
    {
        let matches: Vec<AlertableMatch> = opened
            .iter()
            .map(|group| {
                let fingerprints = fingerprints_of(context, rule, &group.group_value);
                AlertableMatch {
                    fingerprint: fingerprints.fingerprint,
                    former_fingerprints: fingerprints.former_fingerprints,
                    title: match_title(rule, group),
                    description: match_description(
                        rule,
                        &definition.header,
                        group,
                        covered_from,
                        covered_until,
                    ),
                    root_cause: root_cause(&rule.name),
                    entities: group_entities(rule, group),
                    ..AlertableMatch::default()
                }
            })
            .collect();
        let label = format!("DetectionRuleEvaluator: rule {}", rule.id);
        for (kind, wanted, explicit) in [
            (
                SecurityRecordKind::Alert,
                rule.should_create_alert != Some(false),
                rule.alert_severity_id,
            ),
            (
                SecurityRecordKind::Incident,
                rule.should_create_incident == Some(true),
                rule.incident_severity_id,
            ),
        ] {
            if !wanted {
                continue;
            }
            let severity_id = resolve_severity_id(
                &context.deps.pool,
                kind,
                rule.project_id,
                explicit,
                level,
                is_severe_sigma_level(level),
            )
            .await?;
            let Some(severity_id) = severity_id else {
                tracing::warn!(project_id = %rule.project_id, rule_id = %rule.id, ?kind, "DetectionRuleEvaluator: the project has no severities of this kind; none is opened");
                continue;
            };
            let created = open_deduped_records_with_links(
                &context.deps.service,
                &context.deps.pool,
                Some(context.clickhouse),
                kind,
                rule.project_id,
                severity_id,
                &matches,
                Some(EventConnectionWindow {
                    start: covered_from,
                    end: covered_until,
                }),
                &label,
            )
            .await;
            match kind {
                SecurityRecordKind::Alert => judgement.alerts_created = created,
                SecurityRecordKind::Incident => judgement.incidents_created = created,
            }
        }
    }

    let mut finding_uids: BTreeMap<String, String> = BTreeMap::new();
    if writes_findings {
        let (uids, written) = write_findings(
            context,
            rule,
            definition,
            &rule_name,
            severity,
            &recorded,
            read.firing.as_ref(),
        )
        .await?;
        finding_uids = uids;
        judgement.findings_written = written;
    }

    if setup_test || rule.should_create_case != Some(false) {
        let matched_events =
            read_matched_events_of(context, rule, definition, read, filter.as_ref(), &opened).await;
        let description = if rule.description.is_empty() {
            definition.header.description.clone()
        } else {
            rule.description.clone()
        };
        let mut signals: Vec<SecurityDetectionSignal> = opened
            .iter()
            .map(|group| {
                let fingerprints = fingerprints_of(context, rule, &group.group_value);
                let (firing_key, former_firing_keys) = if setup_test {
                    (None, Vec::new())
                } else {
                    firing_keys_of(context, rule, read.firing.as_ref(), &group.group_value)
                };
                SecurityDetectionSignal {
                    project_id: rule.project_id,
                    source: SOURCE_DETECTION_RULE.to_string(),
                    fingerprint: fingerprints.fingerprint,
                    former_fingerprints: fingerprints.former_fingerprints,
                    title: if group.group_value.is_empty() {
                        rule_name.clone()
                    } else {
                        format!("{} — {}", rule.name, group.group_value)
                    },
                    description: Some(match_markdown(
                        &rule_name,
                        &description,
                        group,
                        rule.distinct_field()
                            .map(|f| (f, rule.effective_threshold())),
                        covered_from,
                        covered_until,
                    )),
                    severity: severity.to_string(),
                    event_count: u64::try_from(group.match_count).unwrap_or(0),
                    group_value: (!group.group_value.is_empty()).then(|| group.group_value.clone()),
                    entities: group_entities(rule, group),
                    mitre_tactics: definition.header.mitre_tactics.clone(),
                    mitre_techniques: definition.header.mitre_techniques.clone(),
                    rule_name: Some(rule_name.clone()),
                    detection_rule_id: Some(rule.id),
                    sample_message: (!group.sample_message.is_empty())
                        .then(|| group.sample_message.clone()),
                    event_uid: finding_uids.get(&group.group_value).cloned(),
                    matched_events: matched_events.get(&group.group_value).cloned(),
                    seen_at: covered_until,
                    firing_key,
                    former_firing_keys,
                    is_setup_test: setup_test,
                    ..SecurityDetectionSignal::default()
                }
            })
            .collect();
        if let Some(notice) = &overflow_notice {
            if !setup_test {
                signals.push(overflow_signal(
                    rule,
                    definition,
                    &rule_name,
                    &overflow,
                    notice,
                    covered_from,
                    covered_until,
                    read.firing.as_ref(),
                ));
            }
        }
        let ingested = record_detections_with_ai(context.deps, context.project_llm, signals).await;
        judgement.cases_opened = ingested.cases_opened;
    }

    if !setup_test {
        record_risk(
            context,
            rule,
            &rule_name,
            severity,
            definition,
            &opened,
            read,
            covered_until,
        )
        .await;
    }
    Ok(judgement)
}

#[allow(clippy::too_many_arguments)]
fn overflow_signal(
    rule: &DetectionRule,
    definition: &RuleDefinition,
    rule_name: &str,
    overflow: &[MatchGroup],
    summary: &str,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    firing: Option<&Firing>,
) -> SecurityDetectionSignal {
    use ou_markdown::FeedMarkdown;
    let event_count: i64 = overflow.iter().map(|g| g.match_count).sum();
    let window_start = formatted_date(start);
    let window_end = formatted_date(end);
    let mut parts = vec![
        FeedMarkdown::builder()
            .lit("**")
            .text(rule_name)
            .lit("** matched more than one run opens cases for, between ")
            .text(&window_start)
            .lit(" and ")
            .text(&window_end)
            .lit(".")
            .build()
            .into_string(),
        FeedMarkdown::builder().text(summary).build().into_string(),
    ];
    let examples: Vec<String> = overflow
        .iter()
        .map(|g| g.group_value.clone())
        .filter(|v| !v.is_empty())
        .take(20)
        .map(|v| FeedMarkdown::code(&v).into_string())
        .collect();
    if !examples.is_empty() {
        parts.push(format!("Among the rest: {}", examples.join(", ")));
    }
    SecurityDetectionSignal {
        project_id: rule.project_id,
        source: SOURCE_DETECTION_RULE.to_string(),
        fingerprint: format!("detection-rule:{}:overflow", rule.id),
        title: format!("{rule_name} — more matches than one run opens cases for"),
        description: Some(parts.join("\n\n")),
        severity: sigma_level_severity(definition.header.level.as_str()).to_string(),
        event_count: u64::try_from(event_count).unwrap_or(0),
        mitre_tactics: definition.header.mitre_tactics.clone(),
        mitre_techniques: definition.header.mitre_techniques.clone(),
        rule_name: Some(rule_name.to_string()),
        detection_rule_id: Some(rule.id),
        seen_at: end,
        firing_key: firing.map(|firing| format!("{}overflow", firing_key_prefix(firing))),
        ..SecurityDetectionSignal::default()
    }
}

/// The events behind each group the run opens, as the run read them, every group in one read
/// (`readMatchedEvents`). A read that fails keeps nothing.
async fn read_matched_events_of(
    context: &RunContext<'_>,
    rule: &DetectionRule,
    definition: &RuleDefinition,
    read: &RuleRead,
    filter: Option<&Statement>,
    opened: &[MatchGroup],
) -> BTreeMap<String, MatchedEvents> {
    if opened.is_empty() {
        return BTreeMap::new();
    }
    let restricted = and_restrictions(Some(&definition.condition), read.restrict_to.as_ref());
    let mut condition = and_restrictions(restricted.as_ref(), filter)
        .unwrap_or_else(|| definition.condition.clone());
    if let Some(arrival) = &read.count_arrival {
        condition =
            and_restrictions(Some(&condition), Some(&arrival.arrived_by())).unwrap_or(condition);
    }
    let values: Vec<String> = opened.iter().map(|g| g.group_value.clone()).collect();
    let project = rule.project_id.to_string();
    let matched_read = MatchedEventsRead {
        database: context.clickhouse.database(),
        project_id: &project,
        // A correlation's events reach back past the window that completed it.
        start: definition
            .correlation()
            .map_or(read.start, |correlation| correlation.reads_from(read.start)),
        end: read.end,
        condition: &condition,
        group_expression: definition.group.as_ref(),
        group_values: &values,
        group_by_observable: false,
        group_ranges: &[],
        group_range_addresses: &[],
        exclude_class_uids: &[],
    };
    let share = matched_events_share(values.len());
    let settings = detection_read_settings();
    let events = context
        .clickhouse
        .query_statement_json_values(
            &matched_events_statement(&matched_read, share.max_events),
            &settings,
        )
        .await;
    let outcomes = context
        .clickhouse
        .query_statement_json_values(&matched_outcomes_statement(&matched_read), &settings)
        .await;
    match (events, outcomes) {
        (Ok(events), Ok(outcomes)) => read_matched_events_rows(&events, &outcomes, share),
        (Err(error), _) | (_, Err(error)) => {
            tracing::warn!(rule_id = %rule.id, error = %error, "DetectionRuleEvaluator: the rule's matched events could not be read; its detections keep none");
            BTreeMap::new()
        }
    }
}

/// A Detection Finding for each group, written back into the events; a firing that may have been
/// recorded already looks for its findings first and writes only those it does not find
/// (`writeDetectionFindings`).
async fn write_findings(
    context: &RunContext<'_>,
    rule: &DetectionRule,
    definition: &RuleDefinition,
    rule_name: &str,
    severity: &str,
    groups: &[MatchGroup],
    firing: Option<&Firing>,
) -> Result<(BTreeMap<String, String>, u64), String> {
    let mut uids: BTreeMap<String, String> = BTreeMap::new();
    let mut former_uids: BTreeMap<String, String> = BTreeMap::new();
    for group in groups {
        let fingerprints = fingerprints_of(context, rule, &group.group_value);
        let (firing_key, former_keys) = firing_keys_of(context, rule, firing, &group.group_value);
        // A firing with no other to tell it from is told by when it is.
        let firing_key = firing_key.unwrap_or_else(|| {
            let now = Utc::now();
            now.timestamp_nanos_opt()
                .unwrap_or_else(|| now.timestamp_millis())
                .to_string()
        });
        uids.insert(
            group.group_value.clone(),
            format!(
                "detection:{}:{}:{firing_key}",
                rule.id, fingerprints.fingerprint
            ),
        );
        if let (Some(former_fingerprint), Some(former_key)) = (
            fingerprints.former_fingerprints.first(),
            former_keys.first(),
        ) {
            former_uids.insert(
                group.group_value.clone(),
                format!("detection:{}:{former_fingerprint}:{former_key}", rule.id),
            );
        }
    }
    let repeated = firing.filter(|firing| firing.may_repeat);
    let written: BTreeSet<String> = if let Some(firing) = repeated {
        let all: Vec<String> = uids.values().chain(former_uids.values()).cloned().collect();
        read_written_findings(context, rule.project_id, &all, firing.stretch_start).await?
    } else {
        BTreeSet::new()
    };
    for (group_value, former) in &former_uids {
        let current_written = uids
            .get(group_value)
            .is_some_and(|uid| written.contains(uid));
        if written.contains(former) && !current_written {
            uids.insert(group_value.clone(), former.clone());
        }
    }
    let to_write: Vec<&MatchGroup> = groups
        .iter()
        .filter(|g| {
            !uids
                .get(&g.group_value)
                .is_some_and(|uid| written.contains(uid))
        })
        .collect();
    if to_write.is_empty() {
        return Ok((uids, 0));
    }
    let service =
        telemetry_service_from_name(&context.deps.pool, rule.project_id, DETECTIONS_SERVICE_NAME)
            .await?;
    let now = Utc::now();
    let rows: Vec<Value> = to_write
        .iter()
        .map(|group| {
            let distinct_suffix = match (&group.summary, rule.distinct_field()) {
                (Some(summary), _) => format!("; {summary}"),
                (None, Some(field)) => format!(", {} distinct {field}", group.distinct_count),
                (None, None) => String::new(),
            };
            let message = if group.group_value.is_empty() {
                format!(
                    "Detection: {} ({} events{distinct_suffix})",
                    rule.name, group.match_count
                )
            } else {
                format!(
                    "Detection: {} — {} ({} events{distinct_suffix})",
                    rule.name, group.group_value, group.match_count
                )
            };
            let mut observables = group.group_observables();
            for observable in &group.sample_observables {
                if !observables.contains(observable) {
                    observables.push(observable.clone());
                }
            }
            let mut attributes = Map::new();
            attributes.insert(
                "oneuptime.detection.rule_id".into(),
                json!(rule.id.to_string()),
            );
            attributes.insert("oneuptime.detection.rule_name".into(), json!(rule_name));
            attributes.insert(
                "oneuptime.detection.match_count".into(),
                json!(group.match_count.to_string()),
            );
            match definition.definition.correlation_type() {
                Some(correlation_type) => {
                    attributes.insert(
                        "oneuptime.detection.correlation_type".into(),
                        json!(correlation_type.as_str()),
                    );
                    if let Some(summary) = &group.summary {
                        attributes.insert("oneuptime.detection.summary".into(), json!(summary));
                    }
                }
                None if rule.distinct_field().is_some() => {
                    attributes.insert(
                        "oneuptime.detection.distinct_count".into(),
                        json!(group.distinct_count.to_string()),
                    );
                }
                None => {}
            }
            if !group.group_value.is_empty() {
                attributes.insert(
                    "oneuptime.detection.group_value".into(),
                    json!(group.group_value),
                );
            }
            if !definition.header.id.is_empty() {
                attributes.insert(
                    "oneuptime.detection.sigma_id".into(),
                    json!(definition.header.id),
                );
            }
            let attribute_keys: Vec<String> = attributes.keys().cloned().collect();
            let mut row = Map::new();
            let empty_text = [
                "principalUser",
                "principalHost",
                "principalIp",
                "principalProcess",
                "processName",
                "processPath",
                "processCommandLine",
                "parentProcessName",
                "parentProcessPath",
                "parentProcessCommandLine",
                "targetUser",
                "targetHost",
                "targetIp",
                "targetResource",
                "traceId",
                "spanId",
                "sessionId",
                "requestOutcome",
            ];
            for column in empty_text {
                row.insert(column.into(), json!(""));
            }
            row.insert("_id".into(), json!(time_ordered_id()));
            row.insert(
                "createdAt".into(),
                json!(ou_db_ch::format_clickhouse_datetime(now)),
            );
            row.insert("projectId".into(), json!(rule.project_id.to_string()));
            row.insert(
                "primaryEntityId".into(),
                json!(service.service_id.to_string()),
            );
            row.insert("primaryEntityType".into(), json!(service.entity_type));
            row.insert("time".into(), json!(format_clickhouse_datetime64(now)));
            row.insert(
                "eventUid".into(),
                json!(uids.get(&group.group_value).cloned().unwrap_or_default()),
            );
            row.insert("categoryUid".into(), json!(FINDINGS_CATEGORY_UID));
            row.insert("categoryName".into(), json!(FINDINGS_CATEGORY_NAME));
            row.insert("classUid".into(), json!(DETECTION_FINDING_CLASS_UID));
            row.insert("className".into(), json!(DETECTION_FINDING_CLASS_NAME));
            row.insert("activityName".into(), json!("Create"));
            row.insert(
                "severityId".into(),
                json!(ocsf_severity_id(severity).unwrap_or(3)),
            );
            row.insert("severityName".into(), json!(severity));
            row.insert("statusName".into(), json!("New"));
            row.insert("message".into(), json!(message));
            row.insert("vendorName".into(), json!("OneUptime"));
            row.insert("productName".into(), json!("OneUptime Detections"));
            row.insert("ruleId".into(), json!(rule.id.to_string()));
            row.insert("ruleName".into(), json!(rule_name));
            row.insert(
                "mitreTactics".into(),
                json!(definition.header.mitre_tactics),
            );
            row.insert(
                "mitreTechniques".into(),
                json!(definition.header.mitre_techniques),
            );
            row.insert("targetPort".into(), json!(0));
            row.insert("observables".into(), json!(observables));
            row.insert("attributes".into(), Value::Object(attributes));
            row.insert("attributeKeys".into(), json!(attribute_keys));
            row.insert(
                "retentionDate".into(),
                json!(retention_date(now, service.retention_days)),
            );
            Value::Object(row)
        })
        .collect();
    insert_security_event_rows(context.clickhouse, &rows).await?;
    Ok((uids, u64::try_from(rows.len()).unwrap_or(u64::MAX)))
}

async fn read_written_findings(
    context: &RunContext<'_>,
    project_id: Uuid,
    uids: &[String],
    written_after: DateTime<Utc>,
) -> Result<BTreeSet<String>, String> {
    if uids.is_empty() {
        return Ok(BTreeSet::new());
    }
    let mut stmt = Statement::from_sql("SELECT eventUid FROM ");
    stmt.push_identifier(context.clickhouse.database());
    stmt.push_sql(".SecurityEventItemV1 WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id.to_string());
    stmt.push_sql(" AND has(");
    stmt.push_param(ChParamType::ArrayString, ou_db_ch::to_array_text(uids));
    stmt.push_sql(", eventUid) AND time >= ");
    stmt.push_param(
        ChParamType::DateTime64,
        format_clickhouse_datetime64(written_after),
    );
    stmt.push_sql(" LIMIT ");
    stmt.push_param(ChParamType::Int64, uids.len().to_string());
    let rows = read_rows(context.clickhouse, &stmt, "The findings already written").await?;
    Ok(rows
        .iter()
        .filter_map(|row| {
            row.get("eventUid")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .filter(|uid| !uid.is_empty())
        .collect())
}

/// Each group the run opens adds to the risk of what it is about, after its case
/// (`SecurityEntityRiskRecorder.record` of `riskFindingsForRuleMatches`).
#[allow(clippy::too_many_arguments)]
async fn record_risk(
    context: &RunContext<'_>,
    rule: &DetectionRule,
    rule_name: &str,
    severity: &str,
    definition: &RuleDefinition,
    opened: &[MatchGroup],
    read: &RuleRead,
    seen_at: DateTime<Utc>,
) {
    let points = rule
        .risk_score
        .unwrap_or_else(|| risk_points_for_severity(severity));
    if points <= 0 {
        return;
    }
    let findings: Vec<RiskFinding> = opened
        .iter()
        .map(|group| {
            let (firing_key, former_firing_keys) =
                firing_keys_of(context, rule, read.firing.as_ref(), &group.group_value);
            RiskFinding {
                project_id: rule.project_id,
                entities: group_entities(rule, group)
                    .iter()
                    .map(|entity| (entity.entity_type.clone(), entity.value.clone()))
                    .collect(),
                observation: RiskObservation {
                    source_key: format!("rule:{}", rule.id),
                    source: SOURCE_DETECTION_RULE.to_string(),
                    source_name: rule_name.to_string(),
                    severity: severity.to_string(),
                    points,
                    seen_at,
                    mitre_tactics: definition.header.mitre_tactics.clone(),
                    mitre_techniques: definition.header.mitre_techniques.clone(),
                    detection_rule_id: Some(rule.id.to_string()),
                    threat_intel_feed_id: None,
                    security_event_connection_id: None,
                    firing_key,
                    former_firing_keys,
                },
            }
        })
        .collect();
    EntityRisk::new(context.deps.clone()).record(findings).await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_security::sigma::parse_definition;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn at(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text)
            .map(|at| at.with_timezone(&Utc))
            .unwrap_or_default()
    }

    #[test]
    fn a_scheduled_run_judges_what_arrived_since_its_last_run_two_minutes_behind() {
        let now = at("2026-01-01T12:00:30.500Z");
        let range =
            scheduled_arrival_range(now, Some(at("2026-01-01T11:50:00.900Z")), Some(5), None);
        assert_eq!(range.arrived_after, at("2026-01-01T11:50:00Z"));
        assert_eq!(range.arrived_until, at("2026-01-01T11:58:30Z"));
        let first = scheduled_arrival_range(now, None, Some(5), None);
        assert_eq!(first.arrived_after, at("2026-01-01T11:53:30Z"));
    }

    #[test]
    fn a_rule_off_for_long_reads_a_day_unless_it_is_catching_up_after_failures() {
        let now = at("2026-01-10T00:02:00Z");
        let last = Some(at("2026-01-01T00:00:00Z"));
        let off = scheduled_arrival_range(now, last, Some(5), None);
        assert_eq!(off.arrived_after, at("2026-01-09T00:00:00Z"));
        let failing = scheduled_arrival_range(now, last, Some(5), Some(at("2026-01-09T23:00:00Z")));
        assert_eq!(failing.arrived_after, at("2026-01-01T00:00:00Z"));
        let stretch = next_stretch(failing.arrived_after, failing.arrived_until);
        assert_eq!(stretch.arrived_until, at("2026-01-02T00:00:00Z"));
    }

    #[test]
    fn a_failing_rule_backs_off_to_its_interval_or_an_hour() {
        let failed = at("2026-01-01T10:00:00Z");
        let rule = DetectionRule {
            id: Uuid::nil(),
            project_id: Uuid::nil(),
            name: String::new(),
            description: String::new(),
            sigma_rule_yaml: String::new(),
            interval: Some(240),
            group_by_field: None,
            distinct_count_field: None,
            match_count_threshold: 1,
            should_create_alert: None,
            should_write_detection_finding: None,
            should_create_incident: None,
            should_create_case: None,
            risk_score: None,
            alert_severity_id: None,
            incident_severity_id: None,
            last_evaluated_at: Some(at("2026-01-01T06:00:00Z")),
            evaluating_until: None,
            last_failed_at: Some(failed),
            is_enabled: true,
            is_real_time: false,
        };
        assert_eq!(rule.due_time(), at("2026-01-01T10:58:00Z"));
        assert!(!rule.counts_in_windows());
    }

    #[test]
    fn a_stopped_run_is_judged_again_exactly() {
        assert_eq!(
            stretch_to_judge_again(
                Some(at("2026-01-01T00:00:00.400Z")),
                Some(at("2026-01-01T00:05:00Z"))
            ),
            Some(ArrivalRange {
                arrived_after: at("2026-01-01T00:00:00Z"),
                arrived_until: at("2026-01-01T00:05:00Z"),
            })
        );
        assert_eq!(
            stretch_to_judge_again(
                Some(at("2026-01-01T00:05:00Z")),
                Some(at("2026-01-01T00:05:00Z"))
            ),
            None
        );
    }

    #[test]
    fn windows_are_cut_on_the_clock_and_a_run_reads_twelve_at_most() {
        let (start, end) = count_window(at("2026-01-01T00:07:30Z"), Some(5));
        assert_eq!(start, at("2026-01-01T00:05:00Z"));
        assert_eq!(end, at("2026-01-01T00:10:00Z"));
        let range = ArrivalRange {
            arrived_after: at("2026-01-01T00:00:00Z"),
            arrived_until: at("2026-01-01T02:00:00Z"),
        };
        let windows: Vec<ArrivalWindow> = (0..14)
            .map(|i| ArrivalWindow {
                window_start: at("2026-01-01T00:00:00Z") + Duration::minutes(5 * i),
                first_arrived_at: at("2026-01-01T00:00:10Z") + Duration::minutes(5 * i),
            })
            .collect();
        let (until, picked, first_second) = pick_arrival_windows(&windows, &range, 12);
        assert!(!first_second);
        assert_eq!(picked.len(), 12);
        assert_eq!(until, at("2026-01-01T01:00:09Z"));
    }

    #[test]
    fn a_correlation_that_reaches_past_the_events_kept_says_so() -> TestResult {
        let definition = |timespan: &str| {
            parse_definition(
                &format!("title: New address\ncorrelation:\n  type: new_value\n  rules: [s]\n  group-by: user\n  timespan: {timespan}\n  condition: {{field: src_ip}}\n---\nname: s\ndetection:\n  a: [x]\n  condition: a"),
                None,
            )
        };
        let notice = |timespan: &str, days: i64| match definition(timespan) {
            Ok(DetectionRuleDefinition::Correlation {
                correlation, steps, ..
            }) => describe_retention(
                &Correlation {
                    correlation: &correlation,
                    steps: &steps,
                },
                days,
            ),
            _ => Some("no correlation".to_string()),
        };
        assert_eq!(notice("15d", 15), None);
        assert_eq!(
            notice("30d", 15).as_deref(),
            Some("This run looked back 15 days, not the 30 days this rule asks for: security events are kept for 15 days, so a value last seen before then reads as new. Keep them for at least 30 days under Project Settings > Telemetry & APM > Data Retention, or shorten the rule's timespan to 15 days.")
        );
        Ok(())
    }

    #[test]
    fn an_overflow_says_what_was_opened_and_recorded() {
        assert_eq!(
            describe_overflow(1234, false, 100, true),
            "This run matched 1,234 groups. Alerts, incidents and cases opened for the 100 with the most matches; every one of them is a Detection Finding. Raise the Match Count Threshold, or group by a coarser field."
        );
    }
}
