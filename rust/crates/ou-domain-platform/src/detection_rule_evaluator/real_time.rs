//! `DetectionRules:EvaluateRealTime` (`RealTimeDetectionJob.ts`, `DetectionRuleEvaluator`'s
//! real-time runs): the events a write queued for the rules that may match them
//! (`ou_security_rules::real_time`) are judged by those rules a few seconds after they were
//! stored - a rule that fires on each match by the events themselves, one that counts by the
//! windows of its interval they are in, as each stood with them.
//!
//! Events are queued before they are stored, so they may not be there yet: they are looked for
//! again, a little later each time, for as long as one that OneUptime accepted may take to be
//! stored. Those that never were are not found, and nothing comes of them. A job whose events
//! could not be judged, or what they matched not be written, fails, and its queue tries it again:
//! every rule of it judges the same events once more, and a firing that is written is known by its
//! name. A rule just moved to real time is first handed what arrived since its last scheduled run.

use super::{
    arrival_event_time_bounds, bind_definition, count_window, earliest_judgement, firing_name,
    floor_to_second, judge, judge_arrivals, notice_of, read_rule, ArrivalRange,
    DetectionEvalSummary, DetectionRule, Firing, JudgeRequest, Judgement, RuleDefinition, RuleRead,
    RunContext, DETECTION_MAX_WINDOWS_PER_RUN, RULE_COLUMNS,
};
use crate::detection_reads::{
    push_second, read_number, read_rows, ArrivedEvents, DetectionArrival,
};
use crate::detection_rule_exceptions::{load_exceptions_for_project, DetectionRuleException};
use crate::security_arrivals::iso;
use crate::security_kept_matches::{note_given_up, Failure, Judge, Unwritten, MOST_TRIES};
use chrono::{DateTime, Duration, Utc};
use ou_ai::ProjectLlm;
use ou_db_ch::{format_clickhouse_datetime64, ChParamType, ParamOptions, Statement};
use ou_security_rules::reader::RuleReader;
use ou_security_rules::real_time::{
    counts_in_windows, enqueue, enqueue_handover, Candidate, JobRule, RealTimeJob, TimeRange,
    MAX_ATTEMPTS, MAX_LOOKS,
};
use ou_workers::stored_telemetry::Storing;
use ou_workers::ExecutorDeps;
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration as StdDuration, Instant};
use uuid::Uuid;

/// The end of a job's time in which nothing more is begun.
const TIME_TO_END: StdDuration = StdDuration::from_secs(60);
/// How far around its events' times a read looks.
const TIME_PADDING: Duration = Duration::seconds(1);

/// Which of the tries of its job a run is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Try {
    /// Counted from 1.
    pub number: u32,
    /// How many there are.
    pub of: u32,
}

impl Try {
    /// That of a run nothing tries again.
    const ONLY: Self = Self { number: 1, of: 1 };

    /// The try `attempt` of a job that has `max_attempts`.
    pub fn of_job(attempt: i32, max_attempts: i32) -> Self {
        let count = |tries: i32| u32::try_from(tries).unwrap_or(1).max(1);
        Self {
            number: count(attempt),
            of: count(max_attempts),
        }
    }

    const fn is_last(self) -> bool {
        self.number >= self.of
    }

    /// Whether it is the last of a job that is tried again.
    const fn is_last_of_many(self) -> bool {
        self.of > 1 && self.is_last()
    }

    /// What a rule says of events that could not be judged for `error`, and whether that is that
    /// it gave up on them.
    fn says(self, error: &str) -> (String, bool) {
        if self.is_last_of_many() {
            (Judge::Rule.gave_up("its events", self.number, error), true)
        } else {
            (error.to_string(), false)
        }
    }

    /// Whether a rule goes on without what of its matches could not be written.
    fn gives_up(self, unwritten: &Unwritten) -> bool {
        self.is_last() || (self.number >= MOST_TRIES && unwritten.is_refused())
    }
}

/// Which firing the events of a write are: named by the first of them, so another try of their job
/// has the same name.
fn firing_of(
    events: &[&Candidate],
    window_start: Option<DateTime<Utc>>,
    events_after: DateTime<Utc>,
    is_judged_again: bool,
) -> Firing {
    let first = events.iter().map(|event| event.id.as_str()).min();
    let digest = Sha256::digest(first.unwrap_or_default().as_bytes());
    let number =
        (digest.iter().take(8)).fold(0_u64, |number, byte| (number << 8) | u64::from(*byte));
    Firing {
        name: firing_name(number, window_start),
        events_after,
        first_judged_at: is_judged_again.then_some(events_after),
    }
}

/// Events of one window of a rule's interval.
#[derive(Debug, Clone)]
struct EventWindow {
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    arrival: DetectionArrival,
    firing: Firing,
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
fn windows_of(
    events: &[&Candidate],
    interval: Option<i64>,
    (events_after, is_judged_again): (DateTime<Utc>, bool),
) -> Vec<EventWindow> {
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
                firing: firing_of(&events, Some(start), events_after, is_judged_again),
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

/// Which look for the events of a write comes after look `attempt`, which found `readable` of
/// the `events` it is for: none when they are judged now, or were never stored.
fn next_look(attempt: u32, readable: usize, events: usize) -> Option<u32> {
    match readable {
        found if found >= events => None,
        0 => (attempt < MAX_LOOKS).then_some(attempt + 1),
        // They are being stored only now: the others are looked for as after any write.
        _ if attempt > MAX_ATTEMPTS => Some(1),
        _ => (attempt < MAX_ATTEMPTS).then_some(attempt + 1),
    }
}

/// How many of the events can be read (`countReadable`).
async fn count_readable(
    context: &RunContext<'_>,
    project_id: Uuid,
    events: &[&Candidate],
    arrival: Option<TimeRange>,
) -> Result<usize, String> {
    let (start, end) = times_of(events);
    let mut stmt = Statement::from_sql("SELECT uniqExact(_id) AS readable FROM ");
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

/// What the rule's row says of a run that wrote all it matched (`recordRealTimeRun`).
async fn record_run(
    context: &RunContext<'_>,
    rule: &DetectionRule,
    judgement: &Judgement,
    covered_until: DateTime<Utc>,
) -> Result<(), String> {
    if !judgement.unwritten.is_empty() {
        return Ok(());
    }
    let notice = notice_of(context, rule, judgement).await;
    let mut run = vec![("lastError", json!(notice))];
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
    this_try: Try,
}

impl RuleRun<'_, '_> {
    /// One read, judged and recorded (`evaluateRule`).
    async fn judge(&self, read: &RuleRead) -> Result<Judgement, Failure> {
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
        firing: Firing,
    ) -> Result<Judgement, Failure> {
        let (start, end) = times_of(events);
        self.judge(&RuleRead {
            start,
            end,
            covered_from: None,
            covered_until: end,
            restrict_to: Some(events_condition(events, arrival)),
            count_arrival: None,
            read_first_seen: false,
            firing: Some(firing),
            is_setup_test: false,
        })
        .await
    }

    /// A window of the rule's interval, as it stood with the events of it.
    async fn judge_window(&self, window: &EventWindow) -> Result<Judgement, Failure> {
        self.judge(&RuleRead {
            start: window.start,
            end: window.end,
            covered_from: None,
            covered_until: window.end.min(Utc::now()),
            restrict_to: None,
            count_arrival: Some(window.arrival.clone()),
            read_first_seen: false,
            firing: Some(window.firing.clone()),
            is_setup_test: false,
        })
        .await
    }

    /// Several of them, each whatever became of the others.
    async fn judge_windows(&self, windows: &[EventWindow]) -> Result<Judgement, Failure> {
        let mut total = Judgement::default();
        let mut failed: Option<Failure> = None;
        for window in windows {
            match self.judge_window(window).await {
                Ok(judgement) => total.add(judgement),
                Err(failure) if failed.as_ref().is_none_or(Failure::is_refusal) => {
                    failed = Some(failure);
                }
                Err(_) => {}
            }
        }
        // What is not written is tried again; a read that is refused would be again.
        match failed {
            Some(failure) if !failure.is_refusal() || total.unwritten.is_empty() => Err(failure),
            _ => Ok(total),
        }
    }

    /// What arrived between the rule's last scheduled run and the moment every process screens
    /// with it (`handOver`); what this job has no time for is left to another.
    async fn hand_over(&self, window: TimeRange) -> Result<Judgement, Failure> {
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
                Some(earliest_judgement(&range)),
            )
            .await?;
            total.add(judgement);
            range.arrived_after = judged_until;
            if range.arrived_after < range.arrived_until && !self.context.has_time_left() {
                // The next try of this job judges what it judged once more, and gets here again.
                if !total.unwritten.is_empty() && !self.this_try.gives_up(&total.unwritten) {
                    break;
                }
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
fn continuation(
    job: &RealTimeJob,
    left: &[(Uuid, Vec<usize>)],
    judged_before: bool,
) -> RealTimeJob {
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
        judged_before,
        ..job.clone()
    }
}

/// Says on the rules that they went on without some of their events, or of what these matched: for
/// a day, whatever their next events come to.
async fn record_given_up(deps: &ExecutorDeps, project_id: Uuid, rule_ids: &[Uuid], said: &str) {
    for rule_id in rule_ids {
        note_given_up(&deps.pool, *rule_id, project_id, said).await;
    }
    record_failure(deps, rule_ids, said).await;
}

/// What became of a job.
#[derive(Debug, Default)]
struct Judged {
    summary: DetectionEvalSummary,
    /// Why it is tried again: what one of its rules says.
    again: Option<String>,
}

impl Judged {
    /// Counts a rule's run. When its events could not be judged, or what they matched not be
    /// written, the rule says so, and the job is tried again unless the rule gives up. A rule that
    /// is wrong, or asks for more than a read takes, would only be so again.
    async fn count(
        &mut self,
        (context, this_try): (&RunContext<'_>, Try),
        rule: &DetectionRule,
        run: Result<Judgement, Failure>,
    ) {
        let summary = &mut self.summary;
        summary.rules_checked += 1;
        let mut is_tried_again = false;
        let (said, is_given_up) = match run {
            Ok(judgement) => {
                summary.detections_created += judgement.matched_groups;
                summary.alerts_created += judgement.alerts_created;
                summary.incidents_created += judgement.incidents_created;
                summary.findings_written += judgement.findings_written;
                summary.cases_opened += judgement.cases_opened;
                let unwritten = &judgement.unwritten;
                if unwritten.is_empty() {
                    summary.rules_evaluated += 1;
                    return;
                }
                if this_try.gives_up(unwritten) {
                    (unwritten.as_given_up(Judge::Rule, this_try.number), true)
                } else {
                    is_tried_again = true;
                    (unwritten.as_failure(), false)
                }
            }
            Err(failure) if failure.is_refusal() => (failure.to_string(), false),
            Err(failure) => {
                let (said, is_given_up) = this_try.says(&failure.to_string());
                is_tried_again = !is_given_up;
                (said, is_given_up)
            }
        };
        summary.rules_failed += 1;
        if is_given_up {
            record_given_up(context.deps, rule.project_id, &[rule.id], &said).await;
        } else {
            record_failure(context.deps, &[rule.id], &said).await;
        }
        if is_tried_again {
            self.again.get_or_insert(said);
        }
    }
}

/// Judges what a job is for (`RealTimeDetectionJob.evaluate`), once.
///
/// # Errors
///
/// When ClickHouse or PostgreSQL cannot be reached, or what is left of the job cannot be queued.
pub async fn evaluate_real_time(
    deps: &ExecutorDeps,
    job: &RealTimeJob,
    budget: StdDuration,
) -> Result<DetectionEvalSummary, String> {
    let judged = judge_job(deps, None, job, budget, Try::ONLY).await?;
    Ok(judged.summary)
}

/// Runs a job as the queue holds it, using `project_llm` to gate automatic OneUptime AI triage on
/// newly opened cases: how many events it brought, and what was found. A job that fails says why
/// on each rule it is for, as a rule's own run does, and is tried again.
///
/// # Errors
///
/// When the job cannot be read, ClickHouse or PostgreSQL cannot be reached, what its events
/// matched could not be written, what is left of the job cannot be queued, or `time_left` runs
/// out.
pub async fn run_real_time_job(
    deps: &ExecutorDeps,
    project_llm: Option<&dyn ProjectLlm>,
    data: &Value,
    time_left: StdDuration,
    this_try: Try,
) -> Result<(usize, DetectionEvalSummary), String> {
    let run = async {
        let job = RealTimeJob::deserialize(data)
            .map_err(|error| format!("The events to judge could not be read: {error}"))?;
        let budget = time_left.saturating_sub(TIME_TO_END);
        let judged = judge_job(deps, project_llm, &job, budget, this_try).await?;
        Ok((job.events.len(), judged))
    };
    let (error, tries) = match tokio::time::timeout(time_left, run).await {
        Ok(Ok((events, judged))) => {
            return match judged.again {
                Some(why) => Err(why),
                None => Ok((events, judged.summary)),
            };
        }
        Ok(Err(error)) => (error, this_try.of),
        // As long as this one took, others wait for their turn.
        Err(_) => (
            "Not every event was judged: the run took too long.".to_string(),
            this_try.of.min(MOST_TRIES),
        ),
    };
    let rule_ids = rules_named(data);
    let last_try = Try {
        of: tries,
        ..this_try
    };
    let (said, is_given_up) = last_try.says(&error);
    let project_id = data["projectId"].as_str().map(Uuid::parse_str);
    match project_id {
        Some(Ok(project_id)) if is_given_up => {
            record_given_up(deps, project_id, &rule_ids, &said).await;
        }
        _ => record_failure(deps, &rule_ids, &said).await,
    }
    if is_given_up && !this_try.is_last() {
        let rules = u64::try_from(rule_ids.len()).unwrap_or(u64::MAX);
        let summary = DetectionEvalSummary {
            rules_checked: rules,
            rules_failed: rules,
            ..DetectionEvalSummary::default()
        };
        return Ok((0, summary));
    }
    Err(error)
}

/// One try of a job.
async fn judge_job(
    deps: &ExecutorDeps,
    project_llm: Option<&dyn ProjectLlm>,
    job: &RealTimeJob,
    budget: StdDuration,
    this_try: Try,
) -> Result<Judged, String> {
    let clickhouse = deps
        .clickhouse
        .as_ref()
        .ok_or("ClickHouse is not reachable; the detection rules cannot be evaluated.")?;
    let deadline = Instant::now() + budget;
    let context = RunContext {
        deps,
        clickhouse,
        project_llm,
        encryption_secret: deps.service.encryption_secret().to_string(),
        deadline,
        ends_at: deadline,
        now: Utc::now(),
        storing: Storing::default(),
    };
    let of_try = (&context, this_try);
    let mut judged = Judged::default();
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
                    this_try,
                };
                run.hand_over(window).await
            };
            judged.count(of_try, rule, run.await).await;
        }
        return Ok(judged);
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
    let to_judge = events_of(&places.into_iter().collect::<Vec<_>>());
    if to_judge.is_empty() {
        return Ok(judged);
    }
    let is_judged_again = job.judged_before || this_try.number > 1;
    let events_after =
        (job.arrival).map_or_else(|| times_of(&to_judge).0, |arrival| arrival.start_time);
    let unqueued = |e: ou_jobs::JobError| format!("The events could not be queued again: {e}");
    if job.continued == 0 {
        let looked = count_readable(&context, job.project_id, &to_judge, job.arrival).await;
        let readable = match looked {
            Ok(readable) => readable,
            // What was accepted while ClickHouse does not answer is stored once it does.
            Err(error) if this_try.is_last_of_many() && job.attempt < MAX_LOOKS => {
                record_failure(deps, &ids, &error).await;
                0
            }
            Err(error) => return Err(error),
        };
        if let Some(attempt) = next_look(job.attempt, readable, to_judge.len()) {
            let again = RealTimeJob {
                attempt,
                judged_before: is_judged_again,
                ..job.clone()
            };
            enqueue(&deps.pool, &again).await.map_err(unqueued)?;
            return Ok(judged);
        }
        if readable == 0 {
            tracing::warn!(project_id = %job.project_id, events = to_judge.len(), attempts = job.attempt, "RealTimeDetectionJob: none of the events handed to the project's rules could be read");
            return Ok(judged);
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
            Err(failure) => {
                judged.count(of_try, rule, Err(failure)).await;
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
            this_try,
        };
        if !counts {
            let firing = firing_of(&events, None, events_after, is_judged_again);
            let judgement = run.judge_events(&events, job.arrival, firing).await;
            judged.count(of_try, rule, judgement).await;
            continue;
        }
        if !is_windows_turn || windows_left == 0 {
            left.push((rule.id, job_rule.events.clone()));
            continue;
        }
        let windows = windows_of(&events, rule.interval, (events_after, is_judged_again));
        let (now, later) = windows.split_at(windows.len().min(windows_left));
        windows_left -= now.len();
        judged
            .count(of_try, rule, run.judge_windows(now).await)
            .await;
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
    // The next try of a job judges what it judged once more, and gets here again.
    if !left.is_empty() && (judged.again.is_none() || this_try.is_last()) {
        enqueue(&deps.pool, &continuation(job, &left, is_judged_again))
            .await
            .map_err(unqueued)?;
    }
    Ok(judged)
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
        let now = Utc::now();
        let windows = windows_of(&events.iter().collect::<Vec<_>>(), Some(5), (now, false));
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

    /// #18824
    #[test]
    fn events_are_looked_for_until_all_can_be_read_or_nobody_will_store_them() {
        // Stored in time: judged at once, and without those that were taken out again.
        assert_eq!(next_look(1, 3, 3), None);
        assert_eq!(next_look(1, 2, 3), Some(2));
        assert_eq!(next_look(MAX_ATTEMPTS, 2, 3), None);
        // Not stored yet, or never.
        assert_eq!(next_look(MAX_ATTEMPTS, 0, 3), Some(MAX_ATTEMPTS + 1));
        assert_eq!(next_look(MAX_LOOKS, 0, 3), None);
        // Stored late: the first of them say that the others come.
        assert_eq!(next_look(MAX_ATTEMPTS + 1, 1, 3), Some(1));
        assert_eq!(next_look(MAX_LOOKS, 1, 3), Some(1));
        assert_eq!(next_look(MAX_LOOKS, 3, 3), None);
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
            judged_before: false,
            rule_id: None,
            window: None,
        };
        let next = continuation(&job, &[(first, vec![1, 4]), (second, vec![3, 4])], true);
        let ids: Vec<&str> = next.events.iter().map(|event| event.id.as_str()).collect();
        assert_eq!(ids, ["1", "3", "4"]);
        assert_eq!(next.rules[0].events, [0, 2]);
        assert_eq!(next.rules[1].events, [1, 2]);
        assert_eq!((next.continued, next.attempt), (1, 2));
        assert!(next.counts_in_windows() && next.judged_before);
    }

    /// An erasure finds a person's fingerprint in it by its places.
    #[test]
    fn a_firing_in_real_time_has_the_same_name_with_every_try() -> TestResult {
        let (first, second) = (event("a", 0), event("b", 1));
        let now = Utc::now();
        let name = |events: &[&Candidate], window| firing_of(events, window, now, false).name;
        let each = name(&[&second, &first], None);
        assert_eq!(each, name(&[&first], None));
        assert_ne!(each, name(&[&second], None));
        let window = name(&[&first], Some(now));
        assert_ne!(each, window);
        for name in [each, window] {
            let key = format!("{name}0123456789abcdef");
            let places = crate::security_signals::get_firing_key_places(Some(&key));
            assert_eq!(places.ok_or(key)?.fingerprint, "0123456789abcdef");
        }
        Ok(())
    }
}
