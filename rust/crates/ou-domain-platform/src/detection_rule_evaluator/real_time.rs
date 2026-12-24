//! `DetectionRules:EvaluateRealTime` (`RealTimeDetectionJob.ts`, `DetectionRuleEvaluator`'s
//! real-time runs): the events a write queued for the rules that may match them
//! (`ou_security_rules::real_time`) are judged by those rules a few seconds after they were
//! stored - a rule that fires on each match by the events themselves, one that counts by the
//! windows of its interval they are in, as each stood with them.
//!
//! Events that cannot be read yet are looked for again, a little later each time. A rule just
//! moved to real time is first handed what arrived since its last scheduled run.

use super::{
    arrival_event_time_bounds, bind_definition, count_window, floor_to_second, judge,
    judge_arrivals, read_rule, ArrivalRange, DetectionEvalSummary, DetectionRule, JudgeRequest,
    Judgement, RuleDefinition, RuleRead, RunContext, DETECTION_MAX_WINDOWS_PER_RUN, RULE_COLUMNS,
};
use crate::detection_reads::{
    push_second, read_number, read_rows, ArrivedEvents, DetectionArrival,
};
use crate::detection_rule_exceptions::{load_exceptions_for_project, DetectionRuleException};
use crate::security_arrivals::iso;
use chrono::{DateTime, Duration, Utc};
use ou_ai::ProjectLlm;
use ou_db_ch::{format_clickhouse_datetime64, ChParamType, ParamOptions, Statement};
use ou_security_rules::reader::RuleReader;
use ou_security_rules::real_time::{
    counts_in_windows, enqueue, enqueue_handover, Candidate, JobRule, RealTimeJob, TimeRange,
    MAX_ATTEMPTS,
};
use ou_workers::ExecutorDeps;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration as StdDuration, Instant};
use uuid::Uuid;

/// The end of a job's time in which nothing more is begun.
const TIME_TO_END: StdDuration = StdDuration::from_secs(60);
/// How far around its events' times a read looks.
const TIME_PADDING: Duration = Duration::seconds(1);

/// Events of one window of a rule's interval.
#[derive(Debug, Clone, PartialEq, Eq)]
struct EventWindow {
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    arrival: DetectionArrival,
}

fn times_of(events: &[&Candidate]) -> (DateTime<Utc>, DateTime<Utc>) {
    let times = || events.iter().map(|event| event.time);
    let now = Utc::now();
    (
        times().min().unwrap_or(now) - TIME_PADDING,
        times().max().unwrap_or(now) + TIME_PADDING,
    )
}

/// The windows of a rule's interval its events are in, the earliest first
/// (`getDetectionRuleCountWindows`).
fn windows_of(events: &[&Candidate], interval: Option<i64>) -> Vec<EventWindow> {
    let mut by_window: BTreeMap<(DateTime<Utc>, DateTime<Utc>), Vec<&Candidate>> = BTreeMap::new();
    for event in events {
        by_window
            .entry(count_window(event.time, interval))
            .or_default()
            .push(event);
    }
    by_window
        .into_iter()
        .map(|((start, end), events)| {
            let (candidate_start, candidate_end) = times_of(&events);
            let mut ids: Vec<String> = events.iter().map(|event| event.id.clone()).collect();
            ids.sort();
            EventWindow {
                start,
                end,
                arrival: DetectionArrival {
                    candidate_start,
                    candidate_end,
                    events: ArrivedEvents::Write {
                        first_id: ids.first().cloned().unwrap_or_default(),
                        last_id: ids.last().cloned().unwrap_or_default(),
                        ids,
                    },
                },
            }
        })
        .collect()
}

/// The events by their ids, and by when they were stored, which reads fewer days of the table.
fn events_condition(events: &[&Candidate], arrival: Option<TimeRange>) -> Statement {
    let ids: Vec<String> = events.iter().map(|event| event.id.clone()).collect();
    let mut stmt = Statement::from_sql("_id IN ");
    stmt.push_text_array_param(&ids, ParamOptions::plain());
    if let Some(arrival) = arrival {
        stmt.push_sql(" AND createdAt >= ");
        push_second(&mut stmt, arrival.start_time);
        stmt.push_sql(" AND createdAt <= ");
        push_second(&mut stmt, arrival.end_time);
    }
    stmt
}

/// How many of the events can be read (`countReadable`).
async fn count_readable(
    context: &RunContext<'_>,
    project_id: Uuid,
    events: &[&Candidate],
    arrival: Option<TimeRange>,
) -> Result<usize, String> {
    let (start, end) = times_of(events);
    let mut stmt = Statement::from_sql("SELECT count() AS readable FROM ");
    stmt.push_identifier(context.clickhouse.database());
    stmt.push_sql(".SecurityEventItemV1 WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id.to_string());
    stmt.push_sql(" AND time >= ");
    stmt.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(start));
    stmt.push_sql(" AND time < ");
    stmt.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(end));
    stmt.push_sql(" AND ");
    stmt.append(&events_condition(events, arrival));
    let rows = read_rows(context.clickhouse, &stmt, "The events handed to a rule").await?;
    let readable = read_number(rows.first().and_then(|row| row.get("readable")));
    Ok(usize::try_from(readable).unwrap_or(0))
}

/// The enabled real-time rules `ids` name in the project, as they are now.
async fn read_rules(
    context: &RunContext<'_>,
    project_id: Uuid,
    ids: &[Uuid],
) -> Result<BTreeMap<Uuid, DetectionRule>, String> {
    let sql = format!(
        r#"SELECT {RULE_COLUMNS} FROM "DetectionRule"
           WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL
             AND "isEnabled" = true AND "isRealTime" = true"#
    );
    let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(project_id)
        .bind(ids)
        .fetch_all(&context.deps.pool)
        .await
        .map_err(|e| format!("The real-time rules could not be read: {e}"))?;
    Ok(rows
        .iter()
        .filter_map(read_rule)
        .map(|rule| (rule.id, rule))
        .collect())
}

/// What the rule's row says of the run (`recordRealTimeRun`).
async fn record_run(
    context: &RunContext<'_>,
    rule: &DetectionRule,
    judgement: &Judgement,
    covered_until: DateTime<Utc>,
) -> Result<(), String> {
    let mut run = vec![("lastError", json!(judgement.notice()))];
    if judgement.matched_groups > 0 {
        run.push(("lastMatchAt", json!(iso(covered_until))));
    }
    (context.deps.service)
        .write_columns("DetectionRule", rule.id, run)
        .await
        .map_err(|e| format!("What a rule's run did could not be recorded: {e}"))?;
    Ok(())
}

async fn exceptions_of(
    context: &RunContext<'_>,
    rule: &DetectionRule,
    from: DateTime<Utc>,
    until: DateTime<Utc>,
) -> Result<Vec<DetectionRuleException>, String> {
    let mut exceptions = load_exceptions_for_project(
        &context.deps.pool,
        rule.project_id,
        &[rule.id],
        from,
        until,
        Utc::now(),
    )
    .await?;
    Ok(exceptions.remove(&rule.id).unwrap_or_default())
}

/// One rule and what it judges of a job.
struct RuleRun<'a, 'b> {
    context: &'a RunContext<'b>,
    rule: &'a DetectionRule,
    definition: RuleDefinition,
}

impl RuleRun<'_, '_> {
    /// One read, judged and recorded (`evaluateRule`).
    async fn judge(&self, read: &RuleRead) -> Result<Judgement, String> {
        let exceptions = exceptions_of(self.context, self.rule, read.start, read.end).await?;
        let no_stretch = ArrivalRange {
            arrived_after: read.start,
            arrived_until: read.end,
        };
        let judgement = judge(
            self.context,
            &JudgeRequest {
                rule: self.rule,
                definition: &self.definition,
                read,
                exceptions: &exceptions,
                range: &no_stretch,
                judged_until: read.end,
            },
            &mut true,
        )
        .await?;
        record_run(self.context, self.rule, &judgement, read.covered_until).await?;
        Ok(judgement)
    }

    /// The events themselves, for a rule that fires on each match.
    async fn judge_events(
        &self,
        events: &[&Candidate],
        arrival: Option<TimeRange>,
    ) -> Result<Judgement, String> {
        let (start, end) = times_of(events);
        self.judge(&RuleRead {
            start,
            end,
            covered_from: None,
            covered_until: end,
            restrict_to: Some(events_condition(events, arrival)),
            count_arrival: None,
            read_first_seen: false,
            firing: None,
            is_setup_test: false,
        })
        .await
    }

    /// A window of the rule's interval, as it stood with the events of it.
    async fn judge_window(&self, window: &EventWindow) -> Result<Judgement, String> {
        self.judge(&RuleRead {
            start: window.start,
            end: window.end,
            covered_from: None,
            covered_until: window.end.min(Utc::now()),
            restrict_to: None,
            count_arrival: Some(window.arrival.clone()),
            read_first_seen: false,
            firing: None,
            is_setup_test: false,
        })
        .await
    }

    /// What arrived between the rule's last scheduled run and the moment every process screens
    /// with it (`handOver`); what this job has no time for is left to another.
    async fn hand_over(&self, window: TimeRange) -> Result<Judgement, String> {
        let mut range = ArrivalRange {
            arrived_after: floor_to_second(window.start_time),
            arrived_until: floor_to_second(window.end_time),
        };
        let (from, until) = arrival_event_time_bounds(&range);
        let exceptions = exceptions_of(self.context, self.rule, from, until).await?;
        let mut total = Judgement::default();
        while range.arrived_after < range.arrived_until {
            let (judged_until, judgement) = judge_arrivals(
                self.context,
                self.rule,
                &self.definition,
                &range,
                &exceptions,
                true,
            )
            .await?;
            total.add(judgement);
            range.arrived_after = judged_until;
            if range.arrived_after < range.arrived_until && !self.context.has_time_left() {
                let left = TimeRange {
                    start_time: range.arrived_after,
                    ..window
                };
                let pool = &self.context.deps.pool;
                enqueue_handover(pool, self.rule.project_id, self.rule.id, left)
                    .await
                    .map_err(|e| format!("The rest of the events could not be queued: {e}"))?;
                break;
            }
        }
        record_run(self.context, self.rule, &total, range.arrived_after).await?;
        Ok(total)
    }
}

/// Rules whose run failed say why; their next events are judged all the same.
async fn record_failure(deps: &ExecutorDeps, rule_ids: &[Uuid], error: &str) {
    tracing::error!(
        ?rule_ids,
        error,
        "DetectionRuleEvaluator: the rules' real-time run failed"
    );
    let message: String = error.chars().take(1000).collect();
    let written: Result<Vec<Uuid>, sqlx::Error> = sqlx::query_scalar(
        r#"UPDATE "DetectionRule" SET "lastError" = $2, "updatedAt" = NOW()
           WHERE "_id" = ANY($1) AND "isEnabled" = true AND "isRealTime" = true
             AND "lastError" IS DISTINCT FROM $2
           RETURNING "_id""#,
    )
    .bind(rule_ids)
    .bind(message)
    .fetch_all(&deps.pool)
    .await;
    match written {
        Ok(failed) => {
            (deps.service)
                .announce_update("DetectionRule", &failed, &["lastError"])
                .await;
        }
        Err(error) => {
            tracing::error!(?rule_ids, error = %error, "DetectionRuleEvaluator: the rules' failure could not be recorded");
        }
    }
}

/// The rules a job is for, whatever else of it can be read.
fn rules_named(data: &Value) -> Vec<Uuid> {
    let rules = data.get("rules").and_then(Value::as_array);
    rules
        .into_iter()
        .flatten()
        .chain([data])
        .filter_map(|named| Uuid::parse_str(named.get("ruleId")?.as_str()?).ok())
        .collect()
}

/// What is left of a job once it read as many windows as one job does (`buildContinuation`).
fn continuation(job: &RealTimeJob, left: &[(Uuid, Vec<usize>)]) -> RealTimeJob {
    let places: Vec<usize> = left
        .iter()
        .flat_map(|(_, places)| places.iter().copied())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    RealTimeJob {
        events: places
            .iter()
            .filter_map(|place| job.events.get(*place).cloned())
            .collect(),
        rules: left
            .iter()
            .map(|(rule_id, events)| JobRule {
                rule_id: *rule_id,
                events: events
                    .iter()
                    .filter_map(|place| places.binary_search(place).ok())
                    .collect(),
                counts_in_windows: true,
            })
            .collect(),
        continued: job.continued + 1,
        ..job.clone()
    }
}

/// Judges what a job is for (`RealTimeDetectionJob.evaluate`).
///
/// # Errors
///
/// When ClickHouse or PostgreSQL cannot be reached, or what is left of the job cannot be queued.
pub async fn evaluate_real_time(
    deps: &ExecutorDeps,
    job: &RealTimeJob,
    budget: StdDuration,
) -> Result<DetectionEvalSummary, String> {
    evaluate_real_time_with_ai(deps, None, job, budget).await
}

/// Runs a job as the queue holds it, using `project_llm` to gate automatic OneUptime AI triage on
/// newly opened cases: how many events it brought, and what was found. A job that fails says why
/// on each rule it is for, as a rule's own run does.
///
/// # Errors
///
/// When the job cannot be read, ClickHouse or PostgreSQL cannot be reached, what is left of the
/// job cannot be queued, or `time_left` runs out.
pub async fn run_real_time_job(
    deps: &ExecutorDeps,
    project_llm: Option<&dyn ProjectLlm>,
    data: &Value,
    time_left: StdDuration,
) -> Result<(usize, DetectionEvalSummary), String> {
    let run = async {
        let job = RealTimeJob::deserialize(data)
            .map_err(|error| format!("The events to judge could not be read: {error}"))?;
        let budget = time_left.saturating_sub(TIME_TO_END);
        let summary = evaluate_real_time_with_ai(deps, project_llm, &job, budget).await?;
        Ok((job.events.len(), summary))
    };
    let done = tokio::time::timeout(time_left, run)
        .await
        .unwrap_or_else(|_| Err("Not every event was judged: the run took too long.".to_string()));
    if let Err(error) = &done {
        record_failure(deps, &rules_named(data), error).await;
    }
    done
}

async fn evaluate_real_time_with_ai(
    deps: &ExecutorDeps,
    project_llm: Option<&dyn ProjectLlm>,
    job: &RealTimeJob,
    budget: StdDuration,
) -> Result<DetectionEvalSummary, String> {
    let clickhouse = deps
        .clickhouse
        .as_ref()
        .ok_or("ClickHouse is not reachable; the detection rules cannot be evaluated.")?;
    let context = RunContext {
        deps,
        clickhouse,
        project_llm,
        encryption_secret: deps.service.encryption_secret().to_string(),
        deadline: Instant::now() + budget,
        now: Utc::now(),
    };
    let mut summary = DetectionEvalSummary::default();
    let mut reader = RuleReader::new(&deps.pool, job.project_id);
    if let Some(window) = job.window {
        let rules = read_rules(&context, job.project_id, job.rule_id.as_slice()).await?;
        for rule in rules.values() {
            let run = async {
                let definition = bind_definition(rule, &mut reader).await?;
                let run = RuleRun {
                    context: &context,
                    rule,
                    definition,
                };
                run.hand_over(window).await
            };
            summary.count(&context, rule.id, run.await).await;
        }
        return Ok(summary);
    }

    let ids: Vec<Uuid> = job.rules.iter().map(|rule| rule.rule_id).collect();
    let rules = read_rules(&context, job.project_id, &ids).await?;
    let live: Vec<(&DetectionRule, &JobRule)> = job
        .rules
        .iter()
        .filter_map(|job_rule| Some((rules.get(&job_rule.rule_id)?, job_rule)))
        .collect();
    let events_of = |places: &[usize]| -> Vec<&Candidate> {
        places
            .iter()
            .filter_map(|place| job.events.get(*place))
            .collect()
    };
    let places: BTreeSet<usize> = live
        .iter()
        .flat_map(|(_, job_rule)| job_rule.events.iter().copied())
        .collect();
    let judged = events_of(&places.into_iter().collect::<Vec<_>>());
    if judged.is_empty() {
        return Ok(summary);
    }
    let unqueued = |e: ou_jobs::JobError| format!("The events could not be queued again: {e}");
    if job.continued == 0 {
        let readable = count_readable(&context, job.project_id, &judged, job.arrival).await?;
        if readable < judged.len() && job.attempt < MAX_ATTEMPTS {
            let again = RealTimeJob {
                attempt: job.attempt + 1,
                ..job.clone()
            };
            enqueue(&deps.pool, &again).await.map_err(unqueued)?;
            return Ok(summary);
        }
        if readable == 0 {
            tracing::warn!(project_id = %job.project_id, events = judged.len(), attempts = job.attempt, "RealTimeDetectionJob: none of the events handed to the project's rules could be read");
            return Ok(summary);
        }
    }

    // A rule that counts waits for the rest of its windows' events, so one job reads each window
    // once; the windows past what one job reads are left to the next.
    let is_windows_turn = job.continued > 0 || job.attempt > 1 || job.counts_in_windows();
    let mut windows_left = DETECTION_MAX_WINDOWS_PER_RUN;
    let mut left: Vec<(Uuid, Vec<usize>)> = Vec::new();
    for (rule, job_rule) in live {
        let events = events_of(&job_rule.events);
        let definition = match bind_definition(rule, &mut reader).await {
            Ok(definition) => definition,
            Err(error) => {
                summary.count(&context, rule.id, Err(error)).await;
                continue;
            }
        };
        let counts = counts_in_windows(
            &definition.definition,
            Some(rule.match_count_threshold),
            rule.distinct_field(),
        );
        let run = RuleRun {
            context: &context,
            rule,
            definition,
        };
        if !counts {
            let judgement = run.judge_events(&events, job.arrival).await;
            summary.count(&context, rule.id, judgement).await;
            continue;
        }
        if !is_windows_turn || windows_left == 0 {
            left.push((rule.id, job_rule.events.clone()));
            continue;
        }
        let windows = windows_of(&events, rule.interval);
        let (now, later) = windows.split_at(windows.len().min(windows_left));
        windows_left -= now.len();
        let mut total = Ok(Judgement::default());
        for window in now {
            let judgement = run.judge_window(window).await;
            total = total.and_then(|mut total: Judgement| {
                total.add(judgement?);
                Ok(total)
            });
        }
        summary.count(&context, rule.id, total).await;
        if !later.is_empty() {
            let places = job_rule
                .events
                .iter()
                .copied()
                .filter(|place| {
                    job.events.get(*place).is_some_and(|event| {
                        later
                            .iter()
                            .any(|window| (window.start..window.end).contains(&event.time))
                    })
                })
                .collect();
            left.push((rule.id, places));
        }
    }
    if !left.is_empty() {
        enqueue(&deps.pool, &continuation(job, &left))
            .await
            .map_err(unqueued)?;
    }
    Ok(summary)
}

impl DetectionEvalSummary {
    /// Counts a rule's run, and records why on the rule when it failed.
    async fn count(
        &mut self,
        context: &RunContext<'_>,
        rule_id: Uuid,
        judgement: Result<Judgement, String>,
    ) {
        self.rules_checked += 1;
        match judgement {
            Ok(judgement) => {
                self.rules_evaluated += 1;
                self.detections_created += judgement.matched_groups;
                self.alerts_created += judgement.alerts_created;
                self.incidents_created += judgement.incidents_created;
                self.findings_written += judgement.findings_written;
                self.cases_opened += judgement.cases_opened;
            }
            Err(error) => {
                self.rules_failed += 1;
                record_failure(context.deps, &[rule_id], &error).await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn event(id: &str, seconds: i64) -> Candidate {
        Candidate {
            id: id.to_string(),
            time: DateTime::from_timestamp(1_800_000_000 + seconds, 0).unwrap_or_default(),
        }
    }

    #[test]
    fn events_are_judged_with_the_window_of_the_interval_they_are_in() -> TestResult {
        let events = [event("c", 299), event("a", 0), event("b", 300)];
        let windows = windows_of(&events.iter().collect::<Vec<_>>(), Some(5));
        assert_eq!(windows.len(), 2);
        assert_eq!((windows[0].end - windows[0].start).num_minutes(), 5);
        assert_eq!(windows[0].start, events[1].time);
        let ArrivedEvents::Write {
            ids,
            first_id,
            last_id,
        } = &windows[0].arrival.events
        else {
            return Err("a write".into());
        };
        assert_eq!(
            (ids.len(), first_id.as_str(), last_id.as_str()),
            (2, "a", "c")
        );
        assert_eq!(
            windows[0].arrival.candidate_end,
            events[0].time + TIME_PADDING
        );
        Ok(())
    }

    #[test]
    fn what_is_left_of_a_job_keeps_each_rules_own_events() {
        let (first, second) = (Uuid::new_v4(), Uuid::new_v4());
        let job = RealTimeJob {
            project_id: Uuid::nil(),
            events: (0..5).map(|n| event(&n.to_string(), n)).collect(),
            attempt: 2,
            rules: Vec::new(),
            arrival: None,
            continued: 0,
            rule_id: None,
            window: None,
        };
        let next = continuation(&job, &[(first, vec![1, 4]), (second, vec![3, 4])]);
        let ids: Vec<&str> = next.events.iter().map(|event| event.id.as_str()).collect();
        assert_eq!(ids, ["1", "3", "4"]);
        assert_eq!(next.rules[0].events, [0, 2]);
        assert_eq!(next.rules[1].events, [1, 2]);
        assert_eq!((next.continued, next.attempt), (1, 2));
        assert!(next.counts_in_windows());
    }
}
