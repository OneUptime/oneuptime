//! Escalation advancement, level paging, person page dispatch, and run settlement.

use super::super::*;
use super::*;
use crate::paging_feed::run_text::PAGE_AGAIN_MESSAGE_START;
use crate::record_locks::{LockName, LockTimes, RecordLock};
use crate::state::DispatchPageOutcome;
use futures::future::BoxFuture;
use std::collections::HashMap;

/// The lock a person's page about a record is written under: two policies that start together,
/// or two servers at one level, each see what the other wrote. No provider is asked under it.
const PERSON_PAGE_LOCK: &str = "OnCallPage.person";
const PERSON_PAGE_LOCK_TIMES: LockTimes = LockTimes {
    lasts: std::time::Duration::from_secs(5),
    wait: std::time::Duration::from_secs(10),
};

/// How often a level that is paging says that it is: well within the two minutes after which
/// another server takes it over.
const HEARTBEAT_EVERY: Duration = Duration::seconds(10);

/// What came of writing a person's page.
enum PageWritten {
    /// There is nothing to send.
    Settled(PersonPaged),
    /// The page and the run's line for it are written, and are to be sent.
    ToSend { page_id: String, line_id: String },
}

struct ClaimedAdvanceContext<'a> {
    policy: &'a OnCallPolicyRecord,
    rules: &'a [EscalationRuleRecord],
    options: AdvanceOptions<'a>,
    claim_at: DateTime<Utc>,
    default_due_at: DateTime<Utc>,
    now: DateTime<Utc>,
}

/// The levels a run moves on through.
struct LevelsAhead {
    /// In order, up to the end of the pass it is in.
    levels: Vec<EscalationRuleRecord>,
    /// Whether that pass has reached anybody (`hasPassReachedAnybody`). A run past the policy's
    /// first level, as a page again may start, has not been through the ones before it in this
    /// pass: it may repeat, to reach them.
    pass_reached: bool,
}

impl LevelsAhead {
    fn of(
        log: &ExecutionLogRecord,
        rules: &[EscalationRuleRecord],
        options: AdvanceOptions<'_>,
    ) -> Self {
        let place_of = |id: &str| rules.iter().position(|r| r.id.eq_ignore_ascii_case(id));
        if let Some(again) = options.page_again {
            let start = again.start_at_rule_id.as_deref().and_then(place_of);
            let start = start.unwrap_or_default();
            return Self {
                levels: rules[start..].to_vec(),
                pass_reached: start > 0,
            };
        }
        let on_rule_id = log.last_executed_escalation_rule_id.as_deref();
        let is_past_first_level = match on_rule_id.and_then(place_of) {
            Some(place) => place > 0,
            None => rules
                .first()
                .is_some_and(|first| log.last_executed_escalation_rule_order > first.order),
        };
        let last_order = log.last_executed_escalation_rule_order;
        let mut levels = next_rules_after(rules, last_order, on_rule_id);
        if log.tests_first_level_only() {
            let is_on_no_level_yet = on_rule_id.is_none() && last_order == 0;
            levels.truncate(usize::from(is_on_no_level_yet));
        }
        Self {
            levels,
            pass_reached: on_rule_id.is_some()
                && (!options.from_empty_level || is_past_first_level),
        }
    }
}

struct TimedLevelPage<'a> {
    now: DateTime<Utc>,
    default_due_at: DateTime<Utc>,
    is_policy_repeat: bool,
    cache: Option<&'a dyn CacheBackend>,
    in_flight: Option<&'a mut LevelInFlight>,
}

pub(in crate::escalation) struct LevelPageRun<'a> {
    pub(in crate::escalation) level_started_at: DateTime<Utc>,
    /// Its paging stopped part way, and goes on from there.
    pub(in crate::escalation) is_resumed: bool,
    pub(in crate::escalation) now: DateTime<Utc>,
    pub(in crate::escalation) cache: Option<&'a dyn CacheBackend>,
    pub(in crate::escalation) in_flight: Option<&'a mut LevelInFlight>,
}

/// What paging a level came to (`OnCallPagingOutcome`).
#[derive(Debug, Default)]
pub(in crate::escalation) struct LevelPaging {
    /// Who was paged.
    pub(in crate::escalation) paged_user_ids: Vec<String>,
    /// Whose page was merged into the one another run has open for them.
    pub(in crate::escalation) merged_user_ids: Vec<String>,
    /// Everybody it names escalated the run's page before.
    is_escalated_by_all: bool,
}

impl LevelPaging {
    pub(in crate::escalation) fn reached_nobody(&self) -> bool {
        self.paged_user_ids.is_empty() && self.merged_user_ids.is_empty()
    }

    /// What the level says of itself when it reached nobody (`finishRulePaging`). Nothing when
    /// everybody it names escalated the page: each has a line of their own that says so.
    pub(in crate::escalation) fn empty_level_line(
        &self,
        named: NamedTargets<'_>,
    ) -> Option<&'static str> {
        if self.is_escalated_by_all {
            None
        } else if named.is_empty() {
            Some(LEVEL_HAS_NO_RESPONDERS_MESSAGE)
        } else {
            Some(LEVEL_PAGED_NOBODY_MESSAGE)
        }
    }
}

/// What a level wrote before its paging stopped part way (`readLevelPagedSoFar`).
#[derive(Debug, Default)]
struct LinesSoFar {
    /// Its lines about targets it did not page: what they say, and about whom.
    skipped: HashSet<(String, Option<String>, PagedThrough)>,
    /// Its lines about people it was paging, by person.
    sending: HashMap<String, String>,
    /// Whom it paged, in that order.
    paged: Vec<String>,
}

impl LinesSoFar {
    /// Whether the level wrote its line about this target already.
    fn has(&self, target: &SkippedTarget) -> bool {
        !self.skipped.is_empty()
            && self.skipped.contains(&(
                target.reason.line(),
                target.user_id.clone(),
                target.through.clone(),
            ))
    }
}

impl EscalationEngine {
    /// Gives back the claim of a move that failed while the run is still on the level it was
    /// on `before` (`giveBackMoveOnClaim`). Whether that is settled: it was given back, or the
    /// run is past it. It is not when the database fails.
    pub(in crate::escalation) async fn give_back_move_from(
        &self,
        before: &ExecutionLogRecord,
    ) -> bool {
        let was_at = before.last_escalation_rule_executed_at;
        let given_back = match self.oncall_store.get_execution_log(&before.id).await {
            Ok(Some(now)) => match now.last_escalation_rule_executed_at {
                Some(claimed_at)
                    if was_at != Some(claimed_at)
                        && now.last_executed_escalation_rule_id
                            == before.last_executed_escalation_rule_id =>
                {
                    self.oncall_store
                        .give_back_escalation_advance(&before.id, claimed_at, was_at)
                        .await
                        .map(|_| ())
                }
                _ => Ok(()),
            },
            Ok(None) => Ok(()),
            Err(err) => Err(err),
        };
        if let Err(err) = &given_back {
            tracing::error!(run_id = %before.id, error = %err, "Could not give back the claim to move an on-call run on");
        }
        given_back.is_ok()
    }

    /// Moves a run on, or starts a page again, as `options` say: what
    /// [`Self::advance_execution`], [`Self::advance_from_undelivered`] and
    /// [`Self::start_page_again`] do. Its work is a future of its own on the heap: the job that
    /// moves the runs on is several calls away, and none of them keeps it in its own frame.
    pub(super) fn advance<'a>(
        &'a self,
        execution_log_id: &'a str,
        options: AdvanceOptions<'a>,
    ) -> BoxFuture<'a, Result<AdvanceOutcome, DomainError>> {
        Box::pin(self.advance_now(execution_log_id, options))
    }

    async fn advance_now(
        &self,
        execution_log_id: &str,
        options: AdvanceOptions<'_>,
    ) -> Result<AdvanceOutcome, DomainError> {
        let options = AdvanceOptions {
            cache: options.cache.or(self.cache.as_deref()),
            ..options
        };
        let AdvanceOptions {
            immediate,
            not_delivered,
            cache,
            ..
        } = options;
        let raw_now = self.clock.now();
        // Truncate to milliseconds so `lastEscalationRuleExecutedAt` stored in Postgres matches
        // Node's millisecond `MoveOnInFlight.claimedAt` JSON representation in Valkey.
        let now = DateTime::from_timestamp_millis(raw_now.timestamp_millis()).unwrap_or(raw_now);
        let log = self
            .oncall_store
            .get_execution_log(execution_log_id)
            .await?
            .ok_or_else(|| DomainError::NotFound("Execution log not found.".to_string()))?;

        let is_started_already =
            options.page_again.is_some() && log.last_executed_escalation_rule_id.is_some();
        let has_moved_on = options.only_from.is_some_and(|from| *from != log.place());
        if log.status != OnCallDutyPolicyStatus::Executing || is_started_already || has_moved_on {
            return Ok(unclaimed(log));
        }
        let wait_from =
            |started_at| LevelWait::new(started_at, log.execute_next_escalation_rule_in_minutes);
        let is_waited_for = log.is_paging_a_level()
            || log
                .last_escalation_rule_executed_at
                .is_some_and(|started_at| !wait_from(started_at).is_over_at(now));
        if !immediate && is_waited_for {
            return Ok(unclaimed(log));
        }

        let policy = self
            .oncall_store
            .get_policy(&log.on_call_duty_policy_id)
            .await?
            .ok_or_else(|| DomainError::NotFound("On-call duty policy not found.".to_string()))?;
        let rules = self.oncall_store.list_escalation_rules(&policy.id).await?;
        if let Some(level) = not_delivered {
            let is_on_it = log
                .last_executed_escalation_rule_id
                .as_deref()
                .is_some_and(|on| on.eq_ignore_ascii_case(&level.rule_id));
            let is_last = next_rules_after(
                &rules,
                log.last_executed_escalation_rule_order,
                log.last_executed_escalation_rule_id.as_deref(),
            )
            .is_empty();
            if !is_on_it || is_last || log.is_test_page {
                return Ok(unclaimed(log));
            }
        }

        // Atomic CAS claim on `last_escalation_rule_executed_at`.
        let prev_at = log.last_escalation_rule_executed_at;
        let default_due_at = timing::get_due_moment(
            Some(wait_from(prev_at.unwrap_or(log.created_at)).ends_at()),
            now,
        );
        // Guarantee a strictly fresh claim timestamp if the clock didn't move yet.
        let claim_at = match prev_at {
            Some(prev) if now <= prev => prev + Duration::milliseconds(1),
            _ => now,
        };
        let claimed = self
            .oncall_store
            .claim_escalation_advance(&log.id, prev_at, claim_at)
            .await;
        if matches!(claimed, Ok(false)) {
            let latest = self.oncall_store.get_execution_log(&log.id).await?;
            return Ok(unclaimed(latest.unwrap_or(log)));
        }
        // Kept by whoever won the claim alone: the marker is the run's, not the claim's. Or by
        // one whom the database did not answer: the claim may stand, and the job gives it back.
        if let Some(c) = cache {
            let move_on_marker = MoveOnInFlight {
                claimed_at: claim_at,
                previous_last_escalation_rule_executed_at: prev_at,
                last_executed_escalation_rule_id: log.last_executed_escalation_rule_id.clone(),
                on_call_policy_execution_repeat_count: Some(
                    i64::from(log.executed_policy_repeats).saturating_add(1),
                ),
                passes_empty_level: false,
            };
            keep_move_on_in_flight(c, &log.id, &move_on_marker).await;
        }
        claimed?;
        let before_claim = log.clone();
        let res = self
            .advance_claimed(
                log,
                ClaimedAdvanceContext {
                    policy: &policy,
                    rules: &rules,
                    options,
                    claim_at,
                    default_due_at,
                    now,
                },
            )
            .await;
        // A move that failed before its next level started gives its claim back, so that the run
        // waits out what was left of its level's wait, and not all of it again. One the database
        // did not take back stays marked, and the job that moves runs on gives it back.
        let is_settled = match &res {
            Ok(_) => true,
            Err(_) => self.give_back_move_from(&before_claim).await,
        };
        if let Some(c) = cache.filter(|_| is_settled) {
            forget_move_on_in_flight(c, &before_claim.id).await;
            if res.is_ok() {
                forget_level_in_flight(c, &before_claim.id).await;
            }
        }
        res
    }

    async fn advance_claimed(
        &self,
        mut cur_log: ExecutionLogRecord,
        ctx: ClaimedAdvanceContext<'_>,
    ) -> Result<AdvanceOutcome, DomainError> {
        let ClaimedAdvanceContext {
            policy,
            rules,
            options,
            claim_at,
            default_due_at,
            now,
        } = ctx;
        let AdvanceOptions {
            not_delivered,
            cache,
            ..
        } = options;
        cur_log.last_escalation_rule_executed_at = Some(claim_at);
        // Where the run stands, as this advance left it: whatever it writes next is written
        // only while the run is still there. Each level it starts has a moment of its own.
        let mut place = cur_log.place();
        let mut level_at = claim_at;
        // The level none of whose pages was delivered says so, before the next: best-effort,
        // the next is paged regardless.
        let undelivered = not_delivered.and_then(|level| {
            rules
                .iter()
                .find(|rule| rule.id.eq_ignore_ascii_case(&level.rule_id))
        });
        if let Some(rule) = undelivered {
            if let Err(err) = self
                .add_level_line(
                    &cur_log,
                    rule,
                    LEVEL_NOT_DELIVERED_MESSAGE,
                    self.clock.now(),
                )
                .await
            {
                tracing::error!(run_id = %cur_log.id, error = %err, "Could not write that no page of an on-call level was delivered");
            }
        }

        let overrides: Vec<UserOverrideRecord> = self
            .oncall_store
            .list_overrides(&cur_log.project_id)
            .await?
            .into_iter()
            .map(|o| o.record)
            .collect();
        let passed_on_set: HashSet<String> = cur_log
            .passed_on_user_ids
            .iter()
            .map(|u| u.to_lowercase())
            .collect();

        let mut skipped_rule_ids: Vec<String> = Vec::new();
        // When the first schedule nobody is on call in is on call again.
        let mut on_call_hours_begin_at: Option<DateTime<Utc>> = None;
        let LevelsAhead {
            levels: mut candidates,
            mut pass_reached,
        } = LevelsAhead::of(&cur_log, rules, options);
        // Whom the level a page again starts on pages first.
        let mut first_user_ids: Vec<String> = options
            .page_again
            .and_then(|again| again.acknowledged_by_user_id.clone())
            .into_iter()
            .collect();
        // On every level, a page again goes on saying why it pages.
        let page_again_message = Some(cur_log.status_message.clone())
            .filter(|message| message.starts_with(PAGE_AGAIN_MESSAGE_START));

        // A level picked by the person passing on: the later levels before it are skipped,
        // each with its line. One that is not a later level any more is no pick, and the run
        // moves on to its next level (`OnCallEscalationAdvance.findLaterLevel`).
        if let Some(pos) = options.to_rule_id.and_then(|target| {
            candidates
                .iter()
                .position(|r| r.id.eq_ignore_ascii_case(target))
        }) {
            for skipped in candidates.drain(..pos) {
                self.add_level_line(
                    &cur_log,
                    &skipped,
                    LEVEL_SKIPPED_BY_ESCALATION_MESSAGE,
                    self.clock.now(),
                )
                .await?;
                skipped_rule_ids.push(skipped.id);
            }
        }

        let mut is_policy_repeat = false;
        loop {
            for rule in candidates {
                let first = std::mem::take(&mut first_user_ids);
                let named = NamedTargets::of_level(&rule, &first);
                let targets = self
                    .resolve_targets(&policy.project_id, Some(&policy.id), named, &overrides, now)
                    .await?;
                on_call_hours_begin_at = on_call_hours_begin_at
                    .into_iter()
                    .chain(targets.on_call_hours_begin_at)
                    .min();
                // Recorded before it pages: a server that stops part way is taken over from
                // here (#14414 F2), and nobody else starts the level.
                cur_log.last_executed_escalation_rule_order = rule.order;
                cur_log.last_executed_escalation_rule_id = Some(rule.id.clone());
                cur_log.last_escalation_rule_executed_at = Some(level_at);
                cur_log.execute_next_escalation_rule_in_minutes = level_wait(&cur_log, &rule);
                cur_log.status_message = format!("{PAGING_LEVEL_MESSAGE_START}'{}'.", rule.name);
                if !self
                    .oncall_store
                    .write_run_progress(&cur_log, &place)
                    .await?
                {
                    return self.superseded(cur_log, skipped_rule_ids).await;
                }
                place = cur_log.place();

                let mut active_level = LevelInFlight {
                    first_user_ids: first.clone(),
                    ..build_level_in_flight(&rule.id, level_at, default_due_at, is_policy_repeat)
                };
                if let Some(c) = cache {
                    tokio::join!(
                        forget_move_on_in_flight(c, &cur_log.id),
                        keep_level_in_flight(c, &cur_log.id, &active_level),
                    );
                }

                let page_res = self
                    .page_level_timed(
                        &mut cur_log,
                        &rule,
                        targets.into_steps(&passed_on_set),
                        TimedLevelPage {
                            now: now.max(level_at),
                            default_due_at,
                            is_policy_repeat,
                            cache,
                            in_flight: Some(&mut active_level),
                        },
                    )
                    .await;
                let paging = match page_res {
                    Ok(paging) => paging,
                    Err(err) => {
                        if let Some(c) = cache {
                            active_level.stopped = true;
                            active_level.heartbeat_at = self.clock.now();
                            keep_level_in_flight(c, &cur_log.id, &active_level).await;
                        }
                        return Err(err);
                    }
                };
                if paging.reached_nobody() {
                    let line = paging.empty_level_line(named);
                    if !self
                        .pass_empty_level(&mut cur_log, &rule, line, self.clock.now())
                        .await?
                    {
                        return self.superseded(cur_log, skipped_rule_ids).await;
                    }
                    skipped_rule_ids.push(rule.id);
                    level_at = now.max(level_at + Duration::milliseconds(1));
                    continue;
                }

                // An answer, or a move to another level, that came while it paged stands.
                cur_log.status_message =
                    page_again_message.unwrap_or_else(|| level_paged_message(&cur_log, &rule));
                let status = if self
                    .oncall_store
                    .write_run_progress(&cur_log, &place)
                    .await?
                {
                    cur_log.status
                } else {
                    self.oncall_store
                        .get_execution_log(&cur_log.id)
                        .await?
                        .map_or(cur_log.status, |latest| latest.status)
                };
                return Ok(AdvanceOutcome {
                    execution_log_id: cur_log.id,
                    claimed: true,
                    status,
                    executed_rule_id: Some(rule.id),
                    paged_user_ids: paging.paged_user_ids,
                    merged_user_ids: paging.merged_user_ids,
                    skipped_rule_ids,
                    wait_until: None,
                });
            }
            // From a level none of whose pages was delivered, past levels that paged nobody, to
            // the end of the pass: the run goes on from here when that level's own wait would
            // have run out, as it would have.
            if let Some(level) = not_delivered {
                cur_log.execute_next_escalation_rule_in_minutes =
                    whole_minutes_until(claim_at, level.wait_ends_at);
                cur_log.status_message = NOBODY_LATER_PAGED_MESSAGE.to_string();
                if !self
                    .oncall_store
                    .write_run_progress(&cur_log, &place)
                    .await?
                {
                    return self.superseded(cur_log, skipped_rule_ids).await;
                }
                return Ok(AdvanceOutcome {
                    execution_log_id: cur_log.id,
                    claimed: true,
                    status: cur_log.status,
                    executed_rule_id: None,
                    paged_user_ids: Vec::new(),
                    merged_user_ids: Vec::new(),
                    skipped_rule_ids,
                    wait_until: None,
                });
            }
            // The end of the pass: one that reached somebody starts again, while the policy
            // repeats; one that reached nobody is not repeated. Test pages never repeat.
            if !pass_reached
                || rules.is_empty()
                || cur_log.is_test_page
                || !may_repeat(policy, &cur_log)
            {
                break;
            }
            cur_log.executed_policy_repeats += 1;
            is_policy_repeat = true;
            pass_reached = false;
            candidates = rules.to_vec();
        }

        // A pass that reached nobody waits for the on-call hours of its schedules to begin.
        if let Some(hold_until) =
            on_call_hours_begin_at.filter(|_| !pass_reached && !cur_log.is_test_page)
        {
            cur_log.status = OnCallDutyPolicyStatus::Waiting;
            cur_log.wait_until = Some(hold_until);
            cur_log.last_executed_escalation_rule_order = 0;
            cur_log.last_executed_escalation_rule_id = None;
            cur_log.status_message =
                "Targeted schedule is in off-hours; holding until active hours.".to_string();
        } else {
            let (status, message) = self.ending_of(&cur_log).await?;
            cur_log.status = status;
            cur_log.status_message = message.to_string();
        }
        if !self
            .oncall_store
            .write_run_progress(&cur_log, &place)
            .await?
        {
            return self.superseded(cur_log, skipped_rule_ids).await;
        }

        Ok(AdvanceOutcome {
            wait_until: cur_log.waits_until(),
            execution_log_id: cur_log.id,
            claimed: true,
            status: cur_log.status,
            executed_rule_id: None,
            paged_user_ids: Vec::new(),
            merged_user_ids: Vec::new(),
            skipped_rule_ids,
        })
    }

    /// Records that the run passes the level it is on, which paged nobody: its line says why,
    /// when it has one ([`LevelPaging::empty_level_line`]). The run waits for nothing more here,
    /// so whoever finds it there moves it on at once. Not recorded, and `false`, once the run
    /// ended or moved on.
    pub(in crate::escalation) async fn pass_empty_level(
        &self,
        log: &mut ExecutionLogRecord,
        rule: &EscalationRuleRecord,
        line: Option<&str>,
        now: DateTime<Utc>,
    ) -> Result<bool, DomainError> {
        log.execute_next_escalation_rule_in_minutes = 0;
        log.status_message = line.unwrap_or(LEVEL_PAGED_NOBODY_MESSAGE).to_string();
        let is_passed = self
            .oncall_store
            .write_run_progress(log, &log.place())
            .await?;
        if let Some(line) = line.filter(|_| is_passed) {
            self.add_level_line(log, rule, line, now).await?;
        }
        Ok(is_passed)
    }

    /// The run ended, or somebody else moved it on, while it was being advanced: where it
    /// stands now.
    async fn superseded(
        &self,
        log: ExecutionLogRecord,
        skipped_rule_ids: Vec<String>,
    ) -> Result<AdvanceOutcome, DomainError> {
        let latest = self.oncall_store.get_execution_log(&log.id).await?;
        Ok(AdvanceOutcome {
            skipped_rule_ids,
            ..unclaimed(latest.unwrap_or(log))
        })
    }

    async fn page_level_timed(
        &self,
        cur_log: &mut ExecutionLogRecord,
        rule: &EscalationRuleRecord,
        steps: Vec<TargetStep>,
        timed: TimedLevelPage<'_>,
    ) -> Result<LevelPaging, DomainError> {
        let TimedLevelPage {
            now,
            default_due_at,
            is_policy_repeat,
            cache,
            in_flight,
        } = timed;
        let level_started_at = cur_log.last_escalation_rule_executed_at.unwrap_or(now);
        let run = LevelPageRun {
            level_started_at,
            is_resumed: false,
            now,
            cache,
            in_flight,
        };
        if timing::current_page_start().is_some() {
            self.page_level_since(cur_log, rule, steps, run).await
        } else if is_policy_repeat {
            let due_at =
                timing::current_scheduled_send().map_or(default_due_at, |send| send.due_at);
            timing::run_as_scheduled_send(
                ScheduledSendMoment {
                    due_at,
                    schedule: SendSchedule::PolicyRepeat,
                },
                self.page_level_since(cur_log, rule, steps, run),
            )
            .await
        } else if timing::current_scheduled_send().is_some() {
            self.page_level_since(cur_log, rule, steps, run).await
        } else {
            timing::run_as_scheduled_send(
                ScheduledSendMoment {
                    due_at: default_due_at,
                    schedule: SendSchedule::Escalation,
                },
                self.page_level_since(cur_log, rule, steps, run),
            )
            .await
        }
    }

    /// Takes each of a level's `steps` in order (`startRuleExecution`): pages somebody, or
    /// writes why nobody is paged for a target. Somebody the level paged already - it is taken
    /// over from a server that stopped part way - is not paged again and no line is written
    /// twice, and nobody is paged once the run ended: their answer reaches people the level has
    /// not come to yet. On the heap, as [`Self::advance`] is.
    pub(in crate::escalation) fn page_level_since<'a>(
        &'a self,
        log: &'a mut ExecutionLogRecord,
        rule: &'a EscalationRuleRecord,
        steps: Vec<TargetStep>,
        run: LevelPageRun<'a>,
    ) -> BoxFuture<'a, Result<LevelPaging, DomainError>> {
        Box::pin(self.page_steps(log, rule, steps, run))
    }

    async fn page_steps(
        &self,
        log: &mut ExecutionLogRecord,
        rule: &EscalationRuleRecord,
        steps: Vec<TargetStep>,
        run: LevelPageRun<'_>,
    ) -> Result<LevelPaging, DomainError> {
        let LevelPageRun {
            level_started_at,
            is_resumed,
            now,
            cache,
            mut in_flight,
        } = run;
        let mut so_far = if is_resumed {
            self.lines_so_far(log, rule, level_started_at).await?
        } else {
            LinesSoFar::default()
        };
        let mut paging = LevelPaging {
            is_escalated_by_all: !steps.is_empty()
                && steps.iter().all(|step| {
                    matches!(step, TargetStep::Skip(skipped) if skipped.reason == SkipReason::PassedOn)
                }),
            ..LevelPaging::default()
        };
        let mut people = std::mem::take(&mut so_far.paged);
        for step in steps {
            // In the order it takes them, each with the moment it does.
            let at = self.clock.now().max(level_started_at);
            let target = match step {
                TargetStep::Page(target) => target,
                TargetStep::Skip(skipped) => {
                    if !so_far.has(&skipped) {
                        self.add_skip_line(log, Some(rule), &skipped, at).await?;
                    }
                    continue;
                }
            };
            let uid = target.user_id.clone();
            let person = PersonToPage {
                line_id: so_far.sending.remove(&uid),
                target,
                rule: Some(rule),
                level_started_at: Some(level_started_at),
                may_merge: !log.is_test_page,
            };
            match self.page_person(log, person, at).await? {
                PersonPaged::Reached => paging.paged_user_ids.push(uid.clone()),
                PersonPaged::Merged { .. } => paging.merged_user_ids.push(uid.clone()),
                PersonPaged::NotSent => {}
                PersonPaged::RunOver => break,
            }
            people.push(uid);
            if let (Some(c), Some(level)) = (cache, in_flight.as_deref_mut()) {
                let now = self.clock.now();
                if now - level.heartbeat_at >= HEARTBEAT_EVERY {
                    level.heartbeat_at = now;
                    keep_level_in_flight(c, &log.id, level).await;
                }
            }
        }
        self.oncall_store.give_role_of_policy(log, &people);
        // Record `firstPagedAt` on the Incident/Alert/Episode once the first real page goes out
        // (`#14414` Finding 4h).
        if !log.is_test_page && !log.is_observer_page && !paging.reached_nobody() {
            let _ = self
                .oncall_store
                .record_first_paged_at(log.record_kind, &log.record_id, now)
                .await;
        }
        Ok(paging)
    }

    /// The lines of the level `rule` the run has written since it started.
    async fn lines_so_far(
        &self,
        log: &ExecutionLogRecord,
        rule: &EscalationRuleRecord,
        level_started_at: DateTime<Utc>,
    ) -> Result<LinesSoFar, DomainError> {
        let mut so_far = LinesSoFar::default();
        let lines = self
            .oncall_store
            .list_execution_log_timelines(&log.id)
            .await?;
        for line in lines {
            let is_of_level = line.created_at >= level_started_at
                && line
                    .escalation_rule_id
                    .as_deref()
                    .is_some_and(|of| of.eq_ignore_ascii_case(&rule.id));
            if !is_of_level {
                continue;
            }
            let user_id = line.alerted_user_id.map(|user_id| user_id.to_lowercase());
            if line.is_skipped {
                let through = PagedThrough {
                    team_id: line.team_id.map(|id| id.to_lowercase()),
                    schedule_id: line.schedule_id.map(|id| id.to_lowercase()),
                    is_next_in_rotation: line.is_next_in_rotation,
                };
                so_far
                    .skipped
                    .insert((line.status_message, user_id, through));
            } else if let Some(user_id) = user_id {
                if line.status == "Executing" {
                    so_far.sending.insert(user_id, line.id);
                } else {
                    so_far.paged.push(user_id);
                }
            }
        }
        Ok(so_far)
    }

    /// Pages one person for `log` as Node's `startUserNotificationRuleExecution` does, for a
    /// level (`person.rule`) or a direct page (none).
    ///
    /// The run's line that pages them is written first, then their page (`UserOnCallLog`,
    /// naming that line), and only then is the page handed to the dispatcher, which finds it
    /// and runs the person's notification rules that are due: each rule claims its run on the
    /// page and writes its own notification. Their open page about the same record from another
    /// run stands for it when it may (`person.may_merge`): both say which run is paging them
    /// already, and nothing is sent. A page that reaches nobody ends in error with its line,
    /// saying so (`isOnCallPageLineReached`); one whose start failed stays open and is started
    /// again, so the level is paging the person.
    pub(crate) async fn page_person(
        &self,
        log: &mut ExecutionLogRecord,
        person: PersonToPage<'_>,
        now: DateTime<Utc>,
    ) -> Result<PersonPaged, DomainError> {
        let about = if log.is_test_page {
            format!("{}-{}", TriggeredRecordKind::TestPage.as_slug(), log.id)
        } else {
            format!("{}-{}", log.record_kind.as_slug(), log.record_id)
        };
        let key = format!("{about}-{}", person.target.user_id).to_lowercase();
        let held =
            RecordLock::take(LockName::new(PERSON_PAGE_LOCK, key), PERSON_PAGE_LOCK_TIMES).await;
        let written = self.write_page_of(log, &person, now).await;
        held.release().await;
        match written? {
            PageWritten::Settled(paged) => Ok(paged),
            PageWritten::ToSend { page_id, line_id } => {
                self.send_page_of(log, &person, &page_id, &line_id, now)
                    .await
            }
        }
    }

    /// Writes the run's line and the page of one person, unless the run ended, or their level
    /// paged them already.
    async fn write_page_of(
        &self,
        log: &ExecutionLogRecord,
        person: &PersonToPage<'_>,
        now: DateTime<Utc>,
    ) -> Result<PageWritten, DomainError> {
        let uid = person.target.user_id.as_str();
        let is_paging = self
            .oncall_store
            .get_execution_log(&log.id)
            .await?
            .is_some_and(|run| run.status.is_paging());
        if !is_paging {
            return Ok(PageWritten::Settled(PersonPaged::RunOver));
        }
        let pages = self.oncall_store.list_pages_of_person(log, uid).await?;
        let is_paged_by_level =
            person
                .rule
                .zip(person.level_started_at)
                .is_some_and(|(rule, level_started_at)| {
                    pages.iter().any(|page| {
                        page.execution_log_id.eq_ignore_ascii_case(&log.id)
                            && page
                                .escalation_rule_id
                                .as_deref()
                                .is_some_and(|of| of.eq_ignore_ascii_case(&rule.id))
                            && page.created_at >= level_started_at
                            && page.status != UserNotificationExecutionStatus::Error
                    })
                });
        if is_paged_by_level {
            return Ok(PageWritten::Settled(PersonPaged::Reached));
        }
        let cover = if person.may_merge {
            self.page_standing_for(log, uid, &pages).await?
        } else {
            None
        };
        // What the line and the page say: a merged page says, on both, which policy is
        // paging the person already (`recordMergedPage`); any other is sending, and
        // scheduled (`startUserNotificationRulesExecution`).
        let (status, page_message, line_status, line_message) = match &cover {
            Some((_, of_run)) => {
                let merged = self.merged_line_of(of_run.as_ref()).await?;
                (
                    UserNotificationExecutionStatus::AlreadyPaged,
                    merged.clone(),
                    "Already Paged",
                    merged,
                )
            }
            None => (
                UserNotificationExecutionStatus::Scheduled,
                PAGE_SCHEDULED_MESSAGE.to_string(),
                "Executing",
                SENDING_NOTIFICATION_TO_USER_MESSAGE.to_string(),
            ),
        };
        // The run's line comes first: a page names the line that paged the person
        // (`UserOnCallLog.onCallDutyPolicyExecutionLogTimelineId`).
        let line_id = match &person.line_id {
            Some(line_id) => {
                if cover.is_some() {
                    self.oncall_store
                        .set_execution_log_timeline_status(line_id, line_status, &line_message)
                        .await?;
                }
                line_id.clone()
            }
            None => {
                let line_id = Uuid::new_v4().to_string();
                let through = &person.target.through;
                self.oncall_store
                    .add_execution_log_timeline(ExecutionLogTimelineRecord {
                        id: line_id.clone(),
                        execution_log_id: log.id.clone(),
                        project_id: log.project_id.clone(),
                        on_call_duty_policy_id: log.on_call_duty_policy_id.clone(),
                        escalation_rule_id: person.rule.map(|rule| rule.id.clone()),
                        escalation_rule_order: person.rule.map(|rule| rule.order),
                        alerted_user_id: Some(uid.to_string()),
                        team_id: through.team_id.clone(),
                        schedule_id: through.schedule_id.clone(),
                        is_next_in_rotation: through.is_next_in_rotation,
                        overrided_by_user_id: person.target.covering_for_user_id.clone(),
                        status: line_status.to_string(),
                        status_message: line_message,
                        is_skipped: false,
                        created_at: now,
                    })
                    .await?;
                line_id
            }
        };
        let page_id = Uuid::new_v4().to_string();
        self.oncall_store
            .upsert_user_on_call_log(UserOnCallLogRecord {
                id: page_id.clone(),
                project_id: log.project_id.clone(),
                user_id: uid.to_string(),
                execution_log_id: log.id.clone(),
                escalation_rule_id: person.rule.map(|rule| rule.id.clone()),
                record_kind: log.record_kind,
                record_id: log.record_id.clone(),
                status,
                merged_into_user_on_call_log_id: cover
                    .as_ref()
                    .map(|(primary, _)| primary.id.clone()),
                status_message: Some(page_message),
                seen_at: None,
                acknowledged_at: None,
                created_at: now,
                updated_at: now,
            })
            .await?;
        Ok(match cover {
            Some((primary, _)) => PageWritten::Settled(PersonPaged::Merged {
                cover_execution_log_id: primary.execution_log_id.clone(),
            }),
            None => PageWritten::ToSend { page_id, line_id },
        })
    }

    /// Sends the page of one person that [`Self::write_page_of`] wrote.
    async fn send_page_of(
        &self,
        log: &mut ExecutionLogRecord,
        person: &PersonToPage<'_>,
        page_id: &str,
        line_id: &str,
        now: DateTime<Utc>,
    ) -> Result<PersonPaged, DomainError> {
        let uid = person.target.user_id.as_str();
        // Where the page went, in what its line says when it could not go out.
        let on_level = person
            .rule
            .map(|rule| format!(" on level '{}'", rule.name))
            .unwrap_or_default();
        // Per-person failure isolation (`#14414` Finding 2) + delayed-rule reachability
        // (`#14414` Finding 5): one unreachable/erroring responder NEVER aborts paging
        // the remaining responders, and a responder whose first rule is delayed
        // (`WaitingForDelayedRules`) counts as reached!
        let outcome = self
            .dispatcher
            .dispatch_page_outcome(&log.project_id, &log.id, uid, &log.trigger_title)
            .await;
        let is_reached = match outcome {
            Ok(DispatchPageOutcome::Sent | DispatchPageOutcome::WaitingForDelayedRules) => {
                // The page went out: a line that cannot say so does not page anybody again.
                if let Err(error) = self.mark_line_sent(&log.id, line_id).await {
                    tracing::error!(execution_log_id = %log.id, user_id = %uid, %error, "Could not write that a page went out");
                }
                true
            }
            Ok(DispatchPageOutcome::StartsLater) => true,
            Ok(DispatchPageOutcome::NotSent) => false,
            Err(error) => {
                tracing::error!(execution_log_id = %log.id, user_id = %uid, %error, "Could not start a person's page; it is started again");
                true
            }
        };
        if is_reached {
            log.user_notification_event_count += 1;
            return Ok(PersonPaged::Reached);
        }
        let not_sent = format!("The page to this person{on_level} could not go out.");
        if let Err(err) = self
            .end_page_not_sent(page_id, line_id, &not_sent, now)
            .await
        {
            tracing::error!(
                execution_log_id = %log.id,
                user_id = %uid,
                error = %err,
                "Could not write that a page did not go out"
            );
        }
        Ok(PersonPaged::NotSent)
    }

    /// Marks the run's line that pages somebody as sent, once their page went out, unless the
    /// dispatcher wrote already what became of it (`UserOnCallLogService.onCreateSuccess`).
    pub(crate) async fn mark_line_sent(
        &self,
        execution_log_id: &str,
        line_id: &str,
    ) -> Result<(), DomainError> {
        let is_written = self
            .oncall_store
            .list_execution_log_timelines(execution_log_id)
            .await?
            .into_iter()
            .find(|line| line.id.eq_ignore_ascii_case(line_id))
            .is_some_and(|line| line.status != "Executing");
        if !is_written {
            self.oncall_store
                .set_execution_log_timeline_status(
                    line_id,
                    "Notification Sent",
                    ON_CALL_PAGE_SENT_STATUS_MESSAGE,
                )
                .await?;
        }
        Ok(())
    }

    /// The person's open page about the run's record from another run that stands for a page of
    /// theirs in `log`, the first written, and the run it is of. Never an observer's or a
    /// test's: whoever they reach is not asked to answer.
    async fn page_standing_for<'a>(
        &self,
        log: &ExecutionLogRecord,
        user_id: &str,
        pages: &'a [UserOnCallLogRecord],
    ) -> Result<Option<(&'a UserOnCallLogRecord, Option<ExecutionLogRecord>)>, DomainError> {
        for page in open_pages_about_run_record(log, user_id, pages) {
            let run = self
                .oncall_store
                .get_execution_log(&page.execution_log_id)
                .await?;
            if run
                .as_ref()
                .is_none_or(|run| !run.is_observer_page && !run.is_test_page)
            {
                return Ok(Some((page, run)));
            }
        }
        Ok(None)
    }

    /// The line of a page merged into one of `run`, naming who is paging the person already
    /// (`getOnCallPageMergedLine`): the policy whose run it is, or the workflow whose step paged
    /// them directly.
    async fn merged_line_of(
        &self,
        run: Option<&ExecutionLogRecord>,
    ) -> Result<String, DomainError> {
        let workflow_name = run
            .filter(|run| run.on_call_duty_policy_id.trim().is_empty())
            .and_then(|run| run.triggered_by_workflow_name.as_deref())
            .map(str::trim)
            .filter(|name| !name.is_empty());
        if let Some(name) = workflow_name {
            return Ok(get_on_call_page_merged_line(&OnCallPageCoverName {
                kind: OnCallPageCoverKind::WorkflowPage,
                name: Some(name.to_string()),
            }));
        }
        let policy_id = run
            .map(|run| run.on_call_duty_policy_id.as_str())
            .unwrap_or_default();
        let policy = self.oncall_store.get_policy(policy_id).await?;
        Ok(merged_page_message(
            policy.as_ref().map(|policy| policy.name.as_str()),
        ))
    }

    /// Ends a page the dispatcher could not send, when the dispatcher wrote nothing about it -
    /// the page is still as it was written: the page and the run's line that paged the person
    /// are errors, saying `message`, so the page is over and its line reached nobody
    /// (`isOnCallPageLineReached`). A dispatcher that wrote what became of the page is left
    /// to have said so.
    pub(crate) async fn end_page_not_sent(
        &self,
        user_log_id: &str,
        line_id: &str,
        message: &str,
        now: DateTime<Utc>,
    ) -> Result<(), DomainError> {
        let untouched = self
            .oncall_store
            .get_user_on_call_log(user_log_id)
            .await?
            .filter(|page| page.status == UserNotificationExecutionStatus::Scheduled);
        if let Some(mut page) = untouched {
            page.status = UserNotificationExecutionStatus::Error;
            page.status_message = Some(message.to_string());
            page.updated_at = now;
            self.oncall_store.upsert_user_on_call_log(page).await?;
            self.oncall_store
                .set_execution_log_timeline_status(line_id, "Error", message)
                .await?;
        }
        Ok(())
    }

    /// Writes the line of a level the run passed without paging it.
    pub(in crate::escalation) async fn add_level_line(
        &self,
        log: &ExecutionLogRecord,
        rule: &EscalationRuleRecord,
        message: &str,
        now: DateTime<Utc>,
    ) -> Result<(), DomainError> {
        self.oncall_store
            .add_execution_log_timeline(ExecutionLogTimelineRecord {
                id: Uuid::new_v4().to_string(),
                execution_log_id: log.id.clone(),
                project_id: log.project_id.clone(),
                on_call_duty_policy_id: log.on_call_duty_policy_id.clone(),
                escalation_rule_id: Some(rule.id.clone()),
                escalation_rule_order: Some(rule.order),
                alerted_user_id: None,
                team_id: None,
                schedule_id: None,
                is_next_in_rotation: false,
                overrided_by_user_id: None,
                status: "Skipped".to_string(),
                status_message: message.to_string(),
                is_skipped: true,
                created_at: now,
            })
            .await
    }

    /// How a run that went through every level it had to page ends
    /// (`OnCallEscalationAdvance.endAfterEveryRule`): as one that reached nobody when no line of
    /// it reached anybody, else completed - in a test's words for a test page, and saying so
    /// when everybody it reached passed it on.
    pub(in crate::escalation) async fn ending_of(
        &self,
        log: &ExecutionLogRecord,
    ) -> Result<(OnCallDutyPolicyStatus, &'static str), DomainError> {
        let lines = self
            .oncall_store
            .list_execution_log_timelines(&log.id)
            .await?;
        let reached: Vec<(String, &str)> = lines
            .iter()
            .filter(|line| line.status != "Skipped" && line.status != "Error")
            .filter_map(|line| {
                Some((
                    line.alerted_user_id.as_deref()?.to_lowercase(),
                    line.status.as_str(),
                ))
            })
            .collect();
        if reached.is_empty() {
            let was_on_level = log.last_executed_escalation_rule_id.is_some();
            let message = if log.tests_first_level_only() && was_on_level {
                TEST_PAGE_FIRST_LEVEL_REACHED_NOBODY_MESSAGE
            } else {
                RUN_NOBODY_NOTIFIED_MESSAGE
            };
            return Ok((
                OnCallDutyPolicyStatus::ExecutionCompletedNoOneNotified,
                message,
            ));
        }
        let passed_on: HashSet<&str> = reached
            .iter()
            .filter(|(_, status)| *status == "Passed On")
            .map(|(user, _)| user.as_str())
            .collect();
        let message = if reached
            .iter()
            .all(|(user, _)| passed_on.contains(user.as_str()))
        {
            "Execution completed: everybody it paged escalated it."
        } else if log.is_test_page && log.walks_escalation {
            "Test ended: it went through every escalation level and nobody acknowledged it."
        } else {
            RUN_WENT_THROUGH_EVERY_RULE_MESSAGE
        };
        Ok((OnCallDutyPolicyStatus::ExecutionCompleted, message))
    }
}

/// What a run says once `rule`, its level, was paged.
pub(super) fn level_paged_message(log: &ExecutionLogRecord, rule: &EscalationRuleRecord) -> String {
    if log.tests_first_level_only() {
        TEST_PAGE_SENT_TO_FIRST_LEVEL_MESSAGE.to_string()
    } else {
        format!("Executed level '{}'.", rule.name)
    }
}

/// How long a run waits on a level for an answer before it moves on. A test page never waits
/// longer than two minutes (`TEST_PAGE_MAX_ESCALATE_AFTER_MINUTES`, #14414 F4i) - but a test of
/// the first level alone, which has no level to move on to, waits as long as a test does.
pub(in crate::escalation) fn level_wait(
    log: &ExecutionLogRecord,
    rule: &EscalationRuleRecord,
) -> i64 {
    if log.tests_first_level_only() {
        TEST_PAGE_ANSWER_MINUTES
    } else if log.is_test_page {
        rule.escalate_after_in_minutes.min(2)
    } else {
        rule.escalate_after_in_minutes
    }
}

fn build_level_in_flight(
    rule_id: &str,
    started_at: DateTime<Utc>,
    default_due_at: DateTime<Utc>,
    is_policy_repeat: bool,
) -> LevelInFlight {
    let page_start = timing::current_page_start().map(|ps| PageStart {
        started_at: ps.started_at,
        start: ps.start.as_str().to_string(),
    });
    let scheduled_send = if page_start.is_some() {
        None
    } else if is_policy_repeat {
        let due_at = timing::current_scheduled_send().map_or(default_due_at, |s| s.due_at);
        Some(ScheduledSend {
            due_at,
            schedule: SendSchedule::PolicyRepeat.as_str().to_string(),
        })
    } else if let Some(send) = timing::current_scheduled_send() {
        Some(ScheduledSend {
            due_at: send.due_at,
            schedule: send.schedule.as_str().to_string(),
        })
    } else {
        Some(ScheduledSend {
            due_at: default_due_at,
            schedule: SendSchedule::Escalation.as_str().to_string(),
        })
    };
    LevelInFlight {
        rule_id: rule_id.to_string(),
        started_at,
        heartbeat_at: started_at,
        stopped: false,
        first_user_ids: Vec::new(),
        scheduled_send,
        page_start,
        page_again: None,
    }
}
