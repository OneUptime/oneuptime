//! The detections-as-code engine's scheduled runs, as Node's
//! `SecurityEvent/DetectionRuleEvaluator.ts` runs them (`DetectionRules:EvaluateDetectionRules`).
//!
//! A scheduled rule judges the security events that ARRIVED since its last run (`createdAt`),
//! whenever they happened (#10337), up to two minutes behind the clock, so every event stamped by
//! then is in the table. While events wait to be stored, on any server, the rules' clock waits
//! with them ([`Storing`]):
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
//! (#10489). So does a run that could not write a case, an alert or anything else of what it
//! matched ([`crate::security_kept_matches`]).
//! A rule whose run failed backs off: it is tried again at its next interval, or within
//! the hour when that is longer, and the run that works judges everything since its last good
//! one, a day at a time (#10490).
//!
//! A Sigma correlation is judged the same way, by the windows its arrivals are in
//! ([`crate::sigma_correlations`]); one that reaches back past the events the project keeps says
//! so on the rule.
//!
//! A rule that runs in real time is judged as its events arrive, by the same judgement
//! ([`real_time`]).

mod findings;
pub mod real_time;
#[cfg(test)]
mod tests;

use crate::detection_reads::{read_date, read_number, read_rows, ArrivedEvents, DetectionArrival};
use crate::detection_rule_exceptions::{
    and_restrictions, events_to_judge, load_exceptions_for_project, DetectionRuleException,
};
use crate::security_arrivals::{iso, read_storing, stored_too_late, stored_too_late_notice};
use crate::security_case_ingest::LONGEST_WAIT_FOR_CASES;
use crate::security_kept_matches::{
    forget, kept_runs, still_said, Failure, Judge, JudgedEvents, Unwritten,
};
use crate::security_project_turns::{give_turns, Turn};
use crate::sigma_clickhouse::{compile, field_expression};
use crate::sigma_correlations::Correlation;
use chrono::{DateTime, Duration, TimeZone, Utc};
use ou_cache::redis_semaphore::{LockRequest, Semaphore};
use ou_db_ch::{format_clickhouse_datetime64, ChParamType, ClickHouseClient, Statement};
use ou_security::sigma::rule_set::describe_timespan;
use ou_security::sigma::{DetectionRuleDefinition, DetectionRuleHeader, SigmaCorrelationType};
use ou_security_rules::reader::{is_unread, RuleReader};
use ou_workers::stored_telemetry::Storing;
use ou_workers::ExecutorDeps;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::collections::BTreeMap;
use std::time::{Duration as StdDuration, Instant};
use uuid::Uuid;

use self::findings::*;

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
pub(super) const DETECTION_FIRST_SECOND_WINDOWS_LIMIT: usize = 10_000;
pub(super) const DETECTIONS_SERVICE_NAME: &str = "OneUptime Detections";
pub(super) const DETECTION_FINDING_CLASS_UID: i32 = 2004;
pub(super) const DETECTION_FINDING_CLASS_NAME: &str = "Detection Finding";
pub(super) const FINDINGS_CATEGORY_UID: i32 = 2;
pub(super) const FINDINGS_CATEGORY_NAME: &str = "Findings";
pub(super) const RULE_RUN_LOCK_NAMESPACE: &str = "DetectionRuleRun";
pub(super) const RULE_RUN_LOCK_TIMEOUT: StdDuration = StdDuration::from_secs(10 * 60);
/// The projects whose due rules run at once (`DETECTION_RULES_PROJECT_WORK`).
const PROJECTS_AT_ONCE: usize = 16;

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

impl DetectionEvalSummary {
    fn add(&mut self, other: &Self) {
        self.rules_checked += other.rules_checked;
        self.rules_evaluated += other.rules_evaluated;
        self.rules_failed += other.rules_failed;
        self.detections_created += other.detections_created;
        self.alerts_created += other.alerts_created;
        self.incidents_created += other.incidents_created;
        self.findings_written += other.findings_written;
        self.cases_opened += other.cases_opened;
    }
}

/// A whole second, as `createdAt` keeps it (`floorToSecond`).
pub(super) fn floor_to_second(at: DateTime<Utc>) -> DateTime<Utc> {
    Utc.timestamp_opt(at.timestamp(), 0).single().unwrap_or(at)
}

pub(super) fn interval_minutes(interval: Option<i64>) -> i64 {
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
    let arrived_until = floor_to_second(evaluation_clock(now));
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

/// Which firing a judgement is (#10489), and since when something of it may be there already
/// (`DetectionRuleFiring`).
#[derive(Debug, Clone)]
pub(super) struct Firing {
    /// What the names of its groups' firings begin with ([`firing_name`]).
    pub(super) name: String,
    /// None of its findings was written before this.
    pub(super) events_after: DateTime<Utc>,
    /// For events that are judged again: when they first were.
    pub(super) first_judged_at: Option<DateTime<Utc>>,
}

impl Firing {
    /// That of the arrivals of a stretch, or of a window of the rule's interval they are in.
    fn of_stretch(
        range: &ArrivalRange,
        window_start: Option<DateTime<Utc>>,
        first_judged_at: Option<DateTime<Utc>>,
    ) -> Self {
        Self {
            name: firing_name(range.arrived_after.timestamp_millis(), window_start),
            events_after: range.arrived_after,
            first_judged_at,
        }
    }
}

/// What a firing's name begins with, its group's fingerprint following: a number only its stretch
/// has, or its events in real time, and its window (`security_signals::get_firing_key_places`).
pub(super) fn firing_name(
    number: impl std::fmt::Display,
    window_start: Option<DateTime<Utc>>,
) -> String {
    let window = window_start.map_or("each".to_string(), |at| at.timestamp_millis().to_string());
    format!("run:{number}:{window}:")
}

/// The earliest a run gets to the arrivals of `range`.
pub(super) fn earliest_judgement(range: &ArrivalRange) -> DateTime<Utc> {
    range.arrived_until + Duration::seconds(DETECTION_EVALUATION_DELAY_IN_SECONDS)
}

/// A due rule, as a run reads it.
#[derive(Debug, Clone)]
pub(super) struct DetectionRule {
    pub(super) id: Uuid,
    pub(super) project_id: Uuid,
    pub(super) name: String,
    pub(super) description: String,
    pub(super) sigma_rule_yaml: String,
    pub(super) interval: Option<i64>,
    pub(super) group_by_field: Option<String>,
    pub(super) distinct_count_field: Option<String>,
    pub(super) match_count_threshold: i64,
    pub(super) should_create_alert: Option<bool>,
    pub(super) should_write_detection_finding: Option<bool>,
    pub(super) should_create_incident: Option<bool>,
    pub(super) should_create_case: Option<bool>,
    pub(super) risk_score: Option<i64>,
    pub(super) alert_severity_id: Option<Uuid>,
    pub(super) incident_severity_id: Option<Uuid>,
    pub(super) last_evaluated_at: Option<DateTime<Utc>>,
    pub(super) evaluating_until: Option<DateTime<Utc>>,
    pub(super) last_failed_at: Option<DateTime<Utc>>,
    pub(super) is_enabled: bool,
    pub(super) is_real_time: bool,
}

impl DetectionRule {
    pub(super) fn effective_threshold(&self) -> i64 {
        self.match_count_threshold.max(1)
    }

    pub(super) fn counts_in_windows(&self) -> bool {
        self.match_count_threshold > 1
            || self
                .distinct_count_field
                .as_deref()
                .is_some_and(|f| !f.trim().is_empty())
    }

    pub(super) fn group_field(&self) -> Option<&str> {
        self.group_by_field
            .as_deref()
            .map(str::trim)
            .filter(|f| !f.is_empty())
    }

    pub(super) fn distinct_field(&self) -> Option<&str> {
        self.distinct_count_field
            .as_deref()
            .map(str::trim)
            .filter(|f| !f.is_empty())
    }

    /// When the rule is next due on the clock rules are due by (`getDetectionRuleDueTime`);
    /// [`due_at_sql`] asks the same.
    pub(super) fn due_time(&self) -> DateTime<Utc> {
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

    pub(super) fn is_due(&self, clock: DateTime<Utc>) -> bool {
        self.due_time() <= clock
    }
}

pub(super) const RULE_COLUMNS: &str = r#""_id", "projectId", "name", "description", "sigmaRuleYaml",
    "evaluationIntervalInMinutes", "groupByField", "distinctCountField", "matchCountThreshold",
    "shouldCreateAlert", "shouldWriteDetectionFinding", "shouldCreateIncident", "shouldCreateCase",
    "riskScore", "alertSeverityId", "incidentSeverityId", "lastEvaluatedAt", "evaluatingUntil",
    "lastFailedAt", "isEnabled", "isRealTime""#;

/// When a scheduled rule is next due, as [`DetectionRule::due_time`] has it.
fn due_at_sql() -> String {
    let interval = r#"GREATEST(1, COALESCE(NULLIF("evaluationIntervalInMinutes", 0), 1))"#;
    format!(
        r#"GREATEST(
             CASE WHEN "lastEvaluatedAt" IS NULL THEN '-infinity'::timestamptz
               ELSE "lastEvaluatedAt" + {interval} * interval '1 minute' END,
             CASE WHEN "lastFailedAt" IS NULL THEN '-infinity'::timestamptz
               ELSE "lastFailedAt"
                 + LEAST({interval}, {DETECTION_RETRY_AFTER_FAILURE_IN_MINUTES}) * interval '1 minute'
                 - {DETECTION_EVALUATION_DELAY_IN_SECONDS} * interval '1 second' END)"#
    )
}

/// The scheduled rules due at `$1` (`getDueRuleCondition`), and since when one waits for its
/// run: when it was due, or was made, where it never ran.
fn due_rules_sql() -> (String, String) {
    let due_at = due_at_sql();
    (
        format!(
            r#"FROM "DetectionRule" WHERE "isEnabled" = true AND "isRealTime" = false
               AND "deletedAt" IS NULL AND {due_at} <= $1::timestamptz"#
        ),
        format!(r#"GREATEST("createdAt", {due_at})"#),
    )
}

/// The projects with a rule due at `clock`, the one whose rule waits longest first
/// (`buildDueRuleProjectsStatement`).
async fn projects_with_due_rules(pool: &PgPool, clock: DateTime<Utc>) -> Result<Vec<Uuid>, String> {
    let (due_rules, waits_since) = due_rules_sql();
    let sql = format!(
        r#"SELECT "projectId" {due_rules}
           GROUP BY "projectId" ORDER BY min({waits_since}), "projectId""#
    );
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .bind(clock)
        .fetch_all(pool)
        .await
        .map_err(|e| format!("The projects with due detection rules could not be read: {e}"))
}

/// A due rule, as its project's turn reads it: what says how far back its run looks. The run
/// reads the rest itself.
struct DueRule {
    id: Uuid,
    interval: Option<i64>,
    last_evaluated_at: Option<DateTime<Utc>>,
    evaluating_until: Option<DateTime<Utc>>,
    last_failed_at: Option<DateTime<Utc>>,
}

impl DueRule {
    /// Since when a run at `now` reads what arrived.
    fn reads_arrivals_after(&self, now: DateTime<Utc>) -> DateTime<Utc> {
        let scheduled = scheduled_arrival_range(
            now,
            self.last_evaluated_at,
            self.interval,
            self.last_failed_at,
        );
        stretch_to_judge_again(self.last_evaluated_at, self.evaluating_until)
            .map_or(scheduled.arrived_after, |again| {
                again.arrived_after.min(scheduled.arrived_after)
            })
    }
}

/// The rules of the project due at `clock`, the one that waits longest first
/// (`readDueRulesOfProject`).
async fn due_rules_of_project(
    pool: &PgPool,
    project_id: Uuid,
    clock: DateTime<Utc>,
) -> Result<Vec<DueRule>, String> {
    type Dates = Option<DateTime<Utc>>;
    let (due_rules, waits_since) = due_rules_sql();
    let sql = format!(
        r#"SELECT "_id", "evaluationIntervalInMinutes", "lastEvaluatedAt", "evaluatingUntil",
                  "lastFailedAt" {due_rules} AND "projectId" = $2
           ORDER BY {waits_since}, "_id""#
    );
    let rows: Vec<(Uuid, Option<i32>, Dates, Dates, Dates)> =
        sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(clock)
            .bind(project_id)
            .fetch_all(pool)
            .await
            .map_err(|e| format!("The due detection rules could not be read: {e}"))?;
    Ok(rows
        .into_iter()
        .map(
            |(id, interval, last_evaluated_at, evaluating_until, last_failed_at)| DueRule {
                id,
                interval: interval.map(i64::from),
                last_evaluated_at,
                evaluating_until,
                last_failed_at,
            },
        )
        .collect())
}

pub(super) fn read_rule(row: &sqlx::postgres::PgRow) -> Option<DetectionRule> {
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
pub(super) struct RuleRead {
    pub(super) start: DateTime<Utc>,
    pub(super) end: DateTime<Utc>,
    pub(super) covered_from: Option<DateTime<Utc>>,
    pub(super) covered_until: DateTime<Utc>,
    pub(super) restrict_to: Option<Statement>,
    pub(super) count_arrival: Option<DetectionArrival>,
    pub(super) read_first_seen: bool,
    /// Which firing it is; the setup test's is none.
    pub(super) firing: Option<Firing>,
    /// True during `SecuritySetup.runTest`: skips alerts, incidents, findings, entity risk,
    /// overflow cases, and schedule stamps; marks case signals as `is_setup_test`.
    pub(super) is_setup_test: bool,
}

/// What a judgement did (`DetectionRuleEvaluationResult`).
#[derive(Debug, Clone, Default)]
pub(super) struct Judgement {
    pub(super) matched_groups: u64,
    pub(super) alerts_created: u64,
    pub(super) incidents_created: u64,
    pub(super) findings_written: u64,
    pub(super) cases_opened: u64,
    /// That it matched more groups than it opens.
    pub(super) overflow_notice: Option<String>,
    /// That it did not read all it was asked to.
    pub(super) read_notice: Option<String>,
    /// What of its matches could not be written.
    pub(super) unwritten: Unwritten,
    /// That the rule goes on without it.
    pub(super) given_up: Option<String>,
}

impl Judgement {
    pub(super) fn add(&mut self, other: Judgement) {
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
        self.unwritten.append(other.unwritten);
        if other.given_up.is_some() {
            self.given_up = other.given_up;
        }
    }

    /// What the rule says of the run (`joinDetectionRunNotices`).
    pub(super) fn notice(&self) -> Option<String> {
        let notices: Vec<&str> = [&self.given_up, &self.overflow_notice, &self.read_notice]
            .into_iter()
            .filter_map(Option::as_deref)
            .collect();
        (!notices.is_empty()).then(|| notices.join(" "))
    }
}

/// A rule with what its YAML compiles to, ready to judge.
pub(super) struct RuleDefinition {
    pub(super) header: DetectionRuleHeader,
    pub(super) definition: DetectionRuleDefinition,
    /// Every event it reads.
    pub(super) condition: Statement,
    /// What groups them; `None` for one group of all.
    pub(super) group: Option<Statement>,
}

impl RuleDefinition {
    pub(super) fn correlation(&self) -> Option<Correlation<'_>> {
        match &self.definition {
            DetectionRuleDefinition::Single { .. } => None,
            DetectionRuleDefinition::Correlation {
                correlation, steps, ..
            } => Some(Correlation { correlation, steps }),
        }
    }
}

/// What evaluating one project's rules shares.
pub(super) struct RunContext<'a> {
    pub(super) deps: &'a ExecutorDeps,
    pub(super) clickhouse: &'a ClickHouseClient,
    pub(super) encryption_secret: String,
    pub(super) deadline: Instant,
    /// When its job has to come to an end.
    pub(super) ends_at: Instant,
    /// The moment the run judges at.
    pub(super) now: DateTime<Utc>,
    /// How far what arrived is stored.
    pub(super) storing: Storing,
}

impl RunContext<'_> {
    pub(super) fn has_time_left(&self) -> bool {
        Instant::now() < self.deadline
    }

    /// How long a run waits for its turn to write the project's cases, or its risk.
    pub(super) fn longest_wait(&self) -> StdDuration {
        let left = self.ends_at.saturating_duration_since(Instant::now());
        left.min(LONGEST_WAIT_FOR_CASES)
    }
}

/// Node's English long date: "Nov 5, 2025, 5:14 AM UTC" (`getDateAsFormattedString`).
pub(super) fn formatted_date(at: DateTime<Utc>) -> String {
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
pub(super) fn describe_overflow(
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
/// When the rule cannot be read, ClickHouse is unreachable, the rule YAML fails to compile, or
/// the case could not be written.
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
    let deadline = Instant::now() + StdDuration::from_secs(60);
    let context = RunContext {
        deps,
        clickhouse,
        encryption_secret: deps.service.encryption_secret().to_string(),
        deadline,
        ends_at: deadline,
        now,
        storing: Storing::default(),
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
        &JudgeRequest {
            rule: &rule,
            definition: &definition,
            read: &read,
            exceptions: &[],
            range: &range,
            judged_until: end_time,
        },
        &mut marked,
    )
    .await?;
    if !judgement.unwritten.is_empty() {
        return Err(judgement.unwritten.in_words());
    }
    Ok(judgement.cases_opened)
}

/// Evaluates the due scheduled rules of every project until `budget` runs out: the project whose
/// rule waits longest has its turn first, [`PROJECTS_AT_ONCE`] at a time (`DetectionRuleEvaluator`'s
/// cron and project turns, taken in one run). A rule left over is still due next minute and
/// resumes from its own last run.
///
/// # Errors
///
/// When the projects with due rules cannot be read, or how far what arrived is stored, or
/// ClickHouse is not reachable.
pub async fn evaluate_due_detection_rules(
    deps: &ExecutorDeps,
    now: DateTime<Utc>,
    budget: StdDuration,
) -> Result<DetectionEvalSummary, String> {
    let clickhouse = deps
        .clickhouse
        .as_ref()
        .ok_or("ClickHouse is not reachable; the detection rules cannot be evaluated.")?;
    let started = tokio::time::Instant::now();
    let time = || now + Duration::from_std(started.elapsed()).unwrap_or_default();
    // How far what arrived is stored, and the rules' clock, which waits while something waits.
    let look = || async {
        let storing = read_storing(&deps.pool).await?;
        let delay = Duration::seconds(DETECTION_EVALUATION_DELAY_IN_SECONDS);
        Ok::<_, String>((storing, storing.clock(time(), delay)))
    };
    let turns = give_turns(
        "DetectionRuleEvaluator",
        PROJECTS_AT_ONCE,
        started + budget,
        || async {
            let (_, now) = look().await?;
            projects_with_due_rules(&deps.pool, evaluation_clock(now)).await
        },
        |project_id, until| {
            let look = look();
            async move {
                let (storing, now) = match look.await {
                    Ok(looked) => looked,
                    Err(error) => {
                        tracing::error!(%project_id, error, "DetectionRuleEvaluator: the project's rules wait for the next turn");
                        return Turn::default();
                    }
                };
                let context = RunContext {
                    deps,
                    clickhouse,
                    encryption_secret: deps.service.encryption_secret().to_string(),
                    deadline: until.into_std(),
                    ends_at: (started + budget).into_std(),
                    now,
                    storing,
                };
                evaluate_project_rules(&context, project_id).await
            }
        },
    )
    .await?;
    let mut summary = DetectionEvalSummary::default();
    for turn in &turns {
        summary.add(turn);
    }
    Ok(summary)
}

/// The clock rules are due by, and up to which a run at `now` judges.
fn evaluation_clock(now: DateTime<Utc>) -> DateTime<Utc> {
    now - Duration::seconds(DETECTION_EVALUATION_DELAY_IN_SECONDS)
}

/// One project's turn: its due rules, the one that waits longest first, while the turn has time,
/// and at least one (`evaluateDueRulesForProject`).
async fn evaluate_project_rules(
    context: &RunContext<'_>,
    project_id: Uuid,
) -> Turn<DetectionEvalSummary> {
    let mut summary = DetectionEvalSummary::default();
    let read = async {
        let clock = evaluation_clock(context.now);
        let rules = due_rules_of_project(&context.deps.pool, project_id, clock).await?;
        let exceptions = exceptions_of_due_rules(context, project_id, &rules).await?;
        Ok::<_, String>((rules, exceptions))
    };
    let (rules, exceptions) = match read.await {
        Ok(read) => read,
        Err(error) => {
            tracing::error!(%project_id, error = %error, "DetectionRuleEvaluator: the project's rules wait for the next turn");
            return Turn {
                done: summary,
                has_more: false,
            };
        }
    };
    // Each watchlist and other rule they name is read once for the turn.
    let mut reader = RuleReader::new(&context.deps.pool, project_id);
    for rule in &rules {
        if summary.rules_checked > 0 && !context.has_time_left() {
            break;
        }
        summary.rules_checked += 1;
        let rule_exceptions = exceptions.get(&rule.id).cloned().unwrap_or_default();
        evaluate_scheduled_rule(
            context,
            rule.id,
            &rule_exceptions,
            &mut reader,
            &mut summary,
        )
        .await;
    }
    // Without time left, a rule waits, or the last one stopped part way.
    Turn {
        done: summary,
        has_more: !context.has_time_left(),
    }
}

/// The exceptions of the turn's `rules`, in one read: those that take part in any window a rule
/// may read now. A read that fails fails the turn before any rule runs.
async fn exceptions_of_due_rules(
    context: &RunContext<'_>,
    project_id: Uuid,
    rules: &[DueRule],
) -> Result<BTreeMap<Uuid, Vec<DetectionRuleException>>, String> {
    let clock = evaluation_clock(context.now);
    let a_day_back = clock - Duration::minutes(DETECTION_MAX_LOOKBACK_IN_MINUTES);
    let oldest = rules
        .iter()
        .map(|rule| rule.reads_arrivals_after(context.now))
        .fold(a_day_back, DateTime::min);
    let rule_ids: Vec<Uuid> = rules.iter().map(|rule| rule.id).collect();
    let kept = kept_runs(&context.deps.pool, &rule_ids).await?;
    let oldest = kept
        .values()
        .map(|run| run.judged_from)
        .fold(oldest, DateTime::min);
    let (readable_from, readable_until) = arrival_event_time_bounds(&ArrivalRange {
        arrived_after: oldest,
        arrived_until: clock,
    });
    load_exceptions_for_project(
        &context.deps.pool,
        project_id,
        &rule_ids,
        readable_from,
        readable_until,
        Utc::now(),
    )
    .await
}

/// One due rule's run, under the rule's own lock, the rule read again under it: a run that
/// finished since is gone on from, a rule turned off, moved to real time or no longer due is
/// left alone, and a rule another run holds is left for the next turn (`evaluateScheduledRule`).
pub(super) async fn evaluate_scheduled_rule(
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
    let clock = evaluation_clock(context.now);
    match current {
        Ok(Some(row)) => {
            if let Some(rule) = read_rule(&row) {
                if rule.is_enabled && !rule.is_real_time && rule.is_due(clock) {
                    match run_scheduled(context, &rule, exceptions, reader).await {
                        Ok(ScheduledRun {
                            judgement,
                            kept_failure,
                        }) => {
                            summary.detections_created += judgement.matched_groups;
                            summary.alerts_created += judgement.alerts_created;
                            summary.incidents_created += judgement.incidents_created;
                            summary.findings_written += judgement.findings_written;
                            summary.cases_opened += judgement.cases_opened;
                            if let Some(error) = kept_failure {
                                summary.rules_failed += 1;
                                record_failure(context, rule.id, &error).await;
                            } else {
                                summary.rules_evaluated += 1;
                            }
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

pub(super) async fn record_failure(context: &RunContext<'_>, rule_id: Uuid, error: &str) {
    tracing::error!(%rule_id, error, "DetectionRuleEvaluator: error evaluating rule");
    let message: String = error.chars().take(1000).collect();
    let failed = [
        ("lastError", json!(message)),
        ("lastFailedAt", json!(iso(context.now))),
    ];
    let written = (context.deps.service)
        .write_columns("DetectionRule", rule_id, failed)
        .await;
    if let Err(error) = written {
        tracing::error!(%rule_id, error = %error, "DetectionRuleEvaluator: the rule's failure could not be recorded");
    }
}

/// What the rule's YAML asks, its watchlists read (`bindDefinition`).
pub(super) async fn bind_definition(
    rule: &DetectionRule,
    reader: &mut RuleReader<'_>,
) -> Result<RuleDefinition, Failure> {
    let failure = |error: String| {
        if is_unread(&error) {
            Failure::from(error)
        } else {
            Failure::of_what_is_wrong(error)
        }
    };
    let definition = reader.parse(Some(rule.id), &rule.sigma_rule_yaml).await;
    let definition = reader.bind(definition.map_err(failure)?).await;
    let definition = definition.map_err(failure)?;
    let compiled = match &definition {
        DetectionRuleDefinition::Single { rule: sigma, .. } => {
            compile(sigma).map(|condition| (condition, rule.group_field().map(field_expression)))
        }
        DetectionRuleDefinition::Correlation {
            correlation, steps, ..
        } => Correlation { correlation, steps }.events_read(),
    };
    let (condition, group) = compiled.map_err(Failure::of_what_is_wrong)?;
    Ok(RuleDefinition {
        header: definition.header(),
        definition,
        condition,
        group,
    })
}

/// What [`run_scheduled`] did: its totals and, when a stretch still has unwritten matches waiting
/// for another try, what the rule says of it while later arrivals are judged all the same.
pub(super) struct ScheduledRun {
    pub(super) judgement: Judgement,
    pub(super) kept_failure: Option<String>,
}

/// Moves the rule's cursor past a stretch while an earlier stretch waits for another try, leaving
/// `lastFailedAt` and `lastError` for [`record_failure`].
async fn advance_past_stretch(
    context: &RunContext<'_>,
    rule_id: Uuid,
    judged_until: DateTime<Utc>,
    had_matches: bool,
) -> Result<(), String> {
    let judged_until = json!(iso(judged_until));
    let mut run = vec![
        ("evaluatingUntil", Value::Null),
        ("lastEvaluatedAt", judged_until.clone()),
    ];
    if had_matches {
        run.push(("lastMatchAt", judged_until));
    }
    (context.deps.service)
        .write_columns("DetectionRule", rule_id, run)
        .await
        .map_err(|e| format!("Where the rule's run got to could not be recorded: {e}"))?;
    Ok(())
}

/// The run: a stretch kept for another try first, then what arrived since, a day at a time
/// (`runScheduled`). A kept stretch that still cannot write a match never holds up later arrivals.
pub(super) async fn run_scheduled(
    context: &RunContext<'_>,
    rule: &DetectionRule,
    exceptions: &[DetectionRuleException],
    reader: &mut RuleReader<'_>,
) -> Result<ScheduledRun, String> {
    let definition = bind_definition(rule, reader).await?;
    let scheduled = scheduled_arrival_range(
        context.now,
        rule.last_evaluated_at,
        rule.interval,
        rule.last_failed_at,
    );
    let pool = &context.deps.pool;
    let kept = kept_runs(pool, &[rule.id]).await?.remove(&rule.id);
    let mut crashed = stretch_to_judge_again(rule.last_evaluated_at, rule.evaluating_until);
    let mut arrived_after = crashed.map_or(scheduled.arrived_after, |r| r.arrived_after);
    let mut total = Judgement::default();
    let mut kept_failure: Option<String> = None;

    if let Some(kept_run) = kept {
        let kept_range = ArrivalRange {
            arrived_after: kept_run.judged_from,
            arrived_until: kept_run.judged_until,
        };
        if crashed == Some(kept_range) {
            crashed = None;
        }
        let began_at = Utc::now();
        let (judged_until, mut judgement) = judge_arrivals(
            context,
            rule,
            &definition,
            &kept_range,
            exceptions,
            Some(kept_run.first_tried_at),
        )
        .await?;
        let events = JudgedEvents {
            source_id: rule.id,
            project_id: rule.project_id,
            from: kept_range.arrived_after,
            until: judged_until,
            began_at,
        };
        let next_cursor = rule
            .last_evaluated_at
            .map_or(judged_until, |at| floor_to_second(at).max(judged_until));
        match judgement
            .unwritten
            .give_up_or_keep(pool, &events, Judge::Rule)
            .await
        {
            Ok(given_up) => {
                judgement.given_up = given_up;
                if judgement.given_up.is_none() {
                    forget(pool, rule.id).await;
                }
                record_scheduled_run(context, rule, next_cursor, &judgement).await?;
            }
            Err(error) => {
                kept_failure = Some(error);
                if rule
                    .last_evaluated_at
                    .is_none_or(|at| floor_to_second(at) < judged_until)
                    || (crashed.is_none() && rule.evaluating_until.is_some())
                {
                    advance_past_stretch(
                        context,
                        rule.id,
                        next_cursor,
                        judgement.matched_groups > 0,
                    )
                    .await?;
                }
            }
        }
        arrived_after = arrived_after.max(next_cursor);
        total.add(judgement);
        if !context.has_time_left() {
            return Ok(ScheduledRun {
                judgement: total,
                kept_failure,
            });
        }
    }

    while crashed.is_some() || arrived_after < scheduled.arrived_until {
        let range = crashed.unwrap_or_else(|| next_stretch(arrived_after, scheduled.arrived_until));
        let first_judged_at = crashed.map(|again| earliest_judgement(&again));
        let began_at = Utc::now();
        let (judged_until, mut judgement) = judge_arrivals(
            context,
            rule,
            &definition,
            &range,
            exceptions,
            first_judged_at,
        )
        .await?;
        if kept_failure.is_none() {
            let events = JudgedEvents {
                source_id: rule.id,
                project_id: rule.project_id,
                from: range.arrived_after,
                until: judged_until,
                began_at,
            };
            match judgement
                .unwritten
                .give_up_or_keep(pool, &events, Judge::Rule)
                .await
            {
                Ok(given_up) => {
                    judgement.given_up = given_up;
                    record_scheduled_run(context, rule, judged_until, &judgement).await?;
                    arrived_after = judged_until;
                    total.add(judgement);
                    crashed = None;
                }
                Err(error) => {
                    kept_failure = Some(error);
                    advance_past_stretch(
                        context,
                        rule.id,
                        judged_until,
                        judgement.matched_groups > 0,
                    )
                    .await?;
                    total.add(judgement);
                    break;
                }
            }
        } else if judgement.unwritten.is_empty() {
            advance_past_stretch(context, rule.id, judged_until, judgement.matched_groups > 0)
                .await?;
            arrived_after = judged_until;
            total.add(judgement);
            crashed = None;
        } else if judgement.unwritten.is_refused() {
            let said = judgement.unwritten.as_given_up(Judge::Rule, 1);
            tracing::warn!(rule_id = %rule.id, "DetectionRuleEvaluator: {said}");
            advance_past_stretch(context, rule.id, judged_until, judgement.matched_groups > 0)
                .await?;
            arrived_after = judged_until;
            total.add(judgement);
            crashed = None;
        } else {
            total.add(judgement);
            break;
        }
        if !context.has_time_left() {
            break;
        }
    }
    Ok(ScheduledRun {
        judgement: total,
        kept_failure,
    })
}

/// Records how far the run got, and what the rule says of it.
pub(super) async fn record_scheduled_run(
    context: &RunContext<'_>,
    rule: &DetectionRule,
    judged_until: DateTime<Utc>,
    judgement: &Judgement,
) -> Result<(), String> {
    let notice = notice_of(context, rule, judgement).await;
    let passed = context.storing.passed(judged_until);
    let too_late = stored_too_late(&context.deps.pool, rule.id, passed, context.now).await?;
    let too_late = too_late.map(|when| stored_too_late_notice("This run did not judge", when));
    let notices = [notice, too_late].into_iter().flatten();
    let notice = notices.reduce(|notice, too_late| format!("{notice} {too_late}"));
    let judged_until = json!(iso(judged_until));
    let mut run = vec![
        ("evaluatingUntil", Value::Null),
        ("lastFailedAt", Value::Null),
        ("lastError", json!(notice)),
    ];
    if judgement.matched_groups > 0 {
        run.push(("lastMatchAt", judged_until.clone()));
    }
    run.push(("lastEvaluatedAt", judged_until));
    (context.deps.service)
        .write_columns("DetectionRule", rule.id, run)
        .await
        .map_err(|e| format!("Where the rule's run got to could not be recorded: {e}"))?;
    Ok(())
}

/// What the rule says of a run that worked: what the run has to say, or what one of the last day
/// gave up on.
pub(super) async fn notice_of(
    context: &RunContext<'_>,
    rule: &DetectionRule,
    judgement: &Judgement,
) -> Option<String> {
    let notice = judgement.notice();
    if let Some(notice) = &notice {
        tracing::warn!(rule_id = %rule.id, "DetectionRuleEvaluator: {notice}");
        return Some(notice.clone());
    }
    still_said(&context.deps.pool, rule.id, Utc::now()).await
}

/// Marks the stretch on the rule before any of its firings does anything (`markScheduledRun`).
pub(super) async fn mark_scheduled_run(
    context: &RunContext<'_>,
    rule: &DetectionRule,
    arrived_after: DateTime<Utc>,
    judged_until: DateTime<Utc>,
) -> Result<(), String> {
    let stretch = [
        ("lastEvaluatedAt", json!(iso(arrived_after))),
        ("evaluatingUntil", json!(iso(judged_until))),
    ];
    (context.deps.service)
        .write_columns("DetectionRule", rule.id, stretch)
        .await
        .map_err(|e| format!("The stretch being judged could not be marked on the rule: {e}"))?;
    Ok(())
}

/// The events of a scheduled run that arrived in `range` and happened from `start` to `end`.
pub(super) fn run_arrival(
    range: &ArrivalRange,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> DetectionArrival {
    DetectionArrival {
        events: ArrivedEvents::Run {
            after: range.arrived_after,
            until: range.arrived_until,
        },
        candidate_start: start,
        candidate_end: end,
    }
}

/// A stretch of arrivals, judged as the rule fires (`judgeArrivals`); one that is judged again
/// first was at `first_judged_at`.
pub(super) async fn judge_arrivals(
    context: &RunContext<'_>,
    rule: &DetectionRule,
    definition: &RuleDefinition,
    range: &ArrivalRange,
    exceptions: &[DetectionRuleException],
    first_judged_at: Option<DateTime<Utc>>,
) -> Result<(DateTime<Utc>, Judgement), Failure> {
    let (happened_after, happened_before) = arrival_event_time_bounds(range);
    let mut marked = first_judged_at.is_some();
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
            firing: Some(Firing::of_stretch(range, None, first_judged_at)),
            is_setup_test: false,
        };
        let judgement = judge(
            context,
            &JudgeRequest {
                rule,
                definition,
                read: &read,
                exceptions,
                range,
                judged_until: range.arrived_until,
            },
            &mut marked,
        )
        .await?;
        return Ok((range.arrived_until, judgement));
    }
    let judged = events_to_judge(exceptions);
    let condition = and_restrictions(Some(&definition.condition), Some(&judged))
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
            firing: Some(Firing::of_stretch(
                range,
                Some(window_start),
                first_judged_at,
            )),
            is_setup_test: false,
        };
        let judgement = judge(
            context,
            &JudgeRequest {
                rule,
                definition,
                read: &read,
                exceptions,
                range,
                judged_until,
            },
            &mut marked,
        )
        .await?;
        total.add(judgement);
    }
    Ok((judged_until, total))
}

/// The windows of the rule's interval that hold an event the run judges, earliest first arrival
/// first (`findDetectionArrivalWindows`).
pub(super) async fn read_arrival_windows(
    context: &RunContext<'_>,
    rule: &DetectionRule,
    condition: &Statement,
    range: &ArrivalRange,
    limit: usize,
) -> Result<Vec<ArrivalWindow>, Failure> {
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
pub(super) fn describe_retention(
    correlation: &Correlation<'_>,
    retention_in_days: i64,
) -> Option<String> {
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
