mod merging;
mod paging;

use super::*;
use crate::policy_runs::in_flight::{
    forget_level_in_flight, forget_move_on_in_flight, keep_level_in_flight, keep_move_on_in_flight,
    LevelInFlight, MoveOnInFlight, PageAgainInFlight, PageStart, ScheduledSend,
};

struct PrepareExecutionLogOptions {
    walks_escalation: bool,
    is_observer_page: bool,
    hold_mode: RuleHoldMode,
    first_status: FirstStatus,
    test_page_record_kind: Option<String>,
    test_page_severity_id: Option<String>,
}

/// How a run is moved on from where it is.
#[derive(Clone, Copy, Default)]
struct AdvanceOptions<'a> {
    /// The later level it goes to; the ones before it are skipped.
    to_rule_id: Option<&'a str>,
    /// Now, whatever is left of the wait of the level it is on.
    immediate: bool,
    /// The place it moves on from. One that has moved on or ended meanwhile is left as it is.
    only_from: Option<&'a RunPlace>,
    /// The level it is on, when nobody is left there whom a page of it can reach.
    not_delivered: Option<&'a NotDeliveredLevel>,
    /// The level it is on paged nobody.
    from_empty_level: bool,
    /// It is a page again that starts, and this is what it starts with.
    page_again: Option<&'a PageAgainInFlight>,
    /// Where the markers of what it is doing are kept.
    cache: Option<&'a dyn CacheBackend>,
}

/// How a run that is not held is first written.
#[derive(Debug, Clone, Copy)]
enum FirstStatus {
    /// `Scheduled`: whoever claims it pages its first level.
    Scheduled,
    /// `Started`: whoever writes it pages its first level, and nobody else may claim it.
    Started,
}

impl EscalationEngine {
    /// Creates a new escalation engine wired to `oncall_store`, `dispatcher`, and `clock`.
    pub fn new(
        oncall_store: Arc<dyn OnCallStore>,
        dispatcher: Arc<dyn NotificationDispatcher>,
        clock: Arc<dyn DomainClock>,
    ) -> Self {
        Self {
            oncall_store,
            dispatcher,
            clock,
            cache: None,
        }
    }

    /// Marks in `cache` what is under way, whoever starts it.
    #[must_use]
    pub fn with_cache(mut self, cache: Arc<dyn CacheBackend>) -> Self {
        self.cache = Some(cache);
        self
    }

    /// Builds `LayerInput` descriptors from a stored `OnCallScheduleRecord` + holiday calendars.
    pub async fn build_layer_inputs(
        &self,
        schedule: &OnCallScheduleRecord,
    ) -> Result<Vec<LayerInput>, DomainError> {
        schedule_layer_inputs(self.oncall_store.as_ref(), schedule).await
    }

    /// Whom a level pages at `now`, in the order it pages them, and when the first of its
    /// schedules in its off hours is on call again.
    pub async fn resolve_rule_targets(
        &self,
        policy: &OnCallPolicyRecord,
        rule: &EscalationRuleRecord,
        overrides: &[UserOverrideRecord],
        passed_on_users: &HashSet<String>,
        now: DateTime<Utc>,
    ) -> Result<(Vec<String>, Option<DateTime<Utc>>), DomainError> {
        let named = NamedTargets::of_level(rule, &[]);
        let targets = self
            .resolve_targets(&policy.project_id, Some(&policy.id), named, overrides, now)
            .await?;
        let on_call_hours_begin_at = targets.on_call_hours_begin_at;
        let paged = targets
            .into_steps(passed_on_users)
            .into_iter()
            .filter_map(|step| match step {
                TargetStep::Page(person) => Some(person.user_id),
                TargetStep::Skip(_) => None,
            })
            .collect();
        Ok((paged, on_call_hours_begin_at))
    }

    /// Evaluates one on-call rule's working-hours hold at `now` (`OnCallRulePagingHoldUtil.getHold`).
    ///
    /// Returns `Ok(Some(paging_starts_at))` when `rule.when_to_page == WorkingHours` and `now` is
    /// outside the rule's working hours (or on a holiday in its `working_hours_holiday_calendar_id`),
    /// and `Ok(None)` when the rule pages right away (inside working hours, `RightAway`, or hours
    /// that never open).
    pub async fn compute_rule_paging_hold(
        &self,
        rule: &OnCallRuleRecord,
        now: DateTime<Utc>,
    ) -> Result<Option<DateTime<Utc>>, DomainError> {
        if rule.when_to_page != OnCallRuleWhenToPage::WorkingHours {
            return Ok(None);
        }
        let Some(ref wh) = rule.working_hours else {
            tracing::warn!(
                rule_id = %rule.id,
                "On-call rule pages only during working hours, but has no working hours set. Paging right away."
            );
            return Ok(None);
        };
        let holidays = match rule.working_hours_holiday_calendar_id.as_deref() {
            Some(cal_id) => self
                .oncall_store
                .get_holiday_calendar(cal_id)
                .await?
                .map(|c| c.holidays)
                .unwrap_or_default(),
            None => Vec::new(),
        };
        let Some(next_start) =
            working_hours_next_start(wh, rule.working_hours_timezone.as_deref(), &holidays, now)
        else {
            tracing::warn!(
                rule_id = %rule.id,
                "On-call rule pages only during working hours, but its working hours never begin. Paging right away."
            );
            return Ok(None);
        };
        if next_start <= now {
            return Ok(None);
        }
        Ok(Some(next_start))
    }

    /// Combines holds across all enabled on-call rules of `record_kind` in `project_id` that
    /// target `policy_id` (`OnCallRulePagingHoldUtil`): `Right Away` wins over any hold, and
    /// among held rules the earliest `paging_starts_at` wins. Returns `Ok(None)` if no enabled
    /// rule targets the policy or if any targeting rule pages right away.
    pub async fn compute_policy_rule_paging_hold(
        &self,
        project_id: &str,
        record_kind: TriggeredRecordKind,
        policy_id: &str,
        now: DateTime<Utc>,
    ) -> Result<Option<DateTime<Utc>>, DomainError> {
        let Some(rule_kind) = OnCallRuleKind::from_record_kind(record_kind) else {
            return Ok(None);
        };
        let rules = self
            .oncall_store
            .list_on_call_rules_for_policy(project_id, rule_kind, policy_id)
            .await?;
        if rules.is_empty() {
            return Ok(None);
        }
        let mut earliest_hold: Option<DateTime<Utc>> = None;
        for rule in &rules {
            match self.compute_rule_paging_hold(rule, now).await? {
                None => return Ok(None),
                Some(hold_until) => {
                    earliest_hold = Some(match earliest_hold {
                        Some(prev) => prev.min(hold_until),
                        None => hold_until,
                    });
                }
            }
        }
        Ok(earliest_hold)
    }

    /// Builds and persists the initial `ExecutionLogRecord` (`Waiting` when held until working
    /// hours, otherwise as `options.first_status` says). Shared by
    /// [`Self::start_execution_with_options`] and [`Self::schedule_execution_with_options`].
    async fn prepare_execution_log(
        &self,
        req: StartExecutionRequest,
        options: PrepareExecutionLogOptions,
    ) -> Result<(ExecutionLogRecord, Option<DateTime<Utc>>), DomainError> {
        let PrepareExecutionLogOptions {
            walks_escalation,
            is_observer_page,
            hold_mode,
            first_status,
            test_page_record_kind,
            test_page_severity_id,
        } = options;
        let raw_now = self.clock.now();
        // Truncate to milliseconds so `lastEscalationRuleExecutedAt` stored in Postgres matches
        // Node's millisecond `MoveOnInFlight.claimedAt` JSON representation in Valkey.
        let now = DateTime::from_timestamp_millis(raw_now.timestamp_millis()).unwrap_or(raw_now);
        let policy = self
            .oncall_store
            .get_policy(&req.on_call_duty_policy_id)
            .await?
            .ok_or_else(|| DomainError::NotFound("On-call duty policy not found.".to_string()))?;

        // Check on-call rule working hours restriction (never holds test pages).
        let hold_until = if req.is_test_page {
            None
        } else {
            match hold_mode {
                RuleHoldMode::InspectPolicyRules => {
                    self.compute_policy_rule_paging_hold(
                        &req.project_id,
                        req.record_kind,
                        &policy.id,
                        now,
                    )
                    .await?
                }
                RuleHoldMode::Explicit(until) => until.filter(|at| *at > now),
            }
        };

        let (status, status_message, wait_until) = match (hold_until, first_status) {
            (Some(until), _) => (
                OnCallDutyPolicyStatus::Waiting,
                "Held until working hours start.",
                Some(until),
            ),
            (None, FirstStatus::Scheduled) => (
                OnCallDutyPolicyStatus::Scheduled,
                "Scheduled for execution.",
                Some(now),
            ),
            (None, FirstStatus::Started) => {
                (OnCallDutyPolicyStatus::Started, "Execution started.", None)
            }
        };

        let log = ExecutionLogRecord {
            id: Uuid::new_v4().to_string(),
            project_id: req.project_id.to_lowercase(),
            on_call_duty_policy_id: policy.id,
            record_kind: req.record_kind,
            record_id: req.record_id.to_lowercase(),
            trigger_title: req.trigger_title,
            status,
            status_message: status_message.to_string(),
            last_executed_escalation_rule_order: 0,
            last_executed_escalation_rule_id: None,
            last_escalation_rule_executed_at: None,
            execute_next_escalation_rule_in_minutes: 0,
            executed_policy_repeats: 0,
            user_notification_event_count: 0,
            wait_until,
            acknowledged_by_user_id: None,
            acknowledged_at: None,
            created_at: now,
            passed_on_user_ids: Vec::new(),
            is_test_page: req.is_test_page,
            test_page_record_kind: if req.is_test_page {
                Some(test_page_record_kind.unwrap_or_else(|| "Incident".to_string()))
            } else {
                None
            },
            test_page_severity_id: if req.is_test_page {
                test_page_severity_id
            } else {
                None
            },
            started_by_user_id: None,
            walks_escalation: req.is_test_page && walks_escalation && hold_until.is_none(),
            is_observer_page,
            triggered_by_workflow_id: None,
            triggered_by_workflow_name: None,
            triggered_by_user_id: None,
            page_again_number: 0,
        };
        self.oncall_store.upsert_execution_log(log.clone()).await?;
        Ok((log, hold_until))
    }

    /// Schedules a policy execution without paging anybody: writes `Waiting` (with
    /// `wait_until = hold_until`) when held until working hours, or `Scheduled` for whoever
    /// claims it first - the `RunStarter` its writer hands it to, or the minute job
    /// `OnCallDutyPolicyExecutionLog:ExecutePendingExecutions`.
    pub async fn schedule_execution(
        &self,
        req: StartExecutionRequest,
    ) -> Result<ExecutionLogRecord, DomainError> {
        self.schedule_execution_with_options(req, false).await
    }

    /// Schedules a policy execution with an explicit `is_observer_page` flag, evaluating project
    /// on-call rule working-hours holds for the policy.
    pub async fn schedule_execution_with_options(
        &self,
        req: StartExecutionRequest,
        is_observer_page: bool,
    ) -> Result<ExecutionLogRecord, DomainError> {
        let (log, _) = self
            .prepare_execution_log(
                req,
                PrepareExecutionLogOptions {
                    walks_escalation: false,
                    is_observer_page,
                    hold_mode: RuleHoldMode::InspectPolicyRules,
                    first_status: FirstStatus::Scheduled,
                    test_page_record_kind: None,
                    test_page_severity_id: None,
                },
            )
            .await?;
        Ok(log)
    }

    /// Schedules a policy execution with an explicit `hold_until` already computed from the
    /// specific on-call rules that matched the record (`None` pages immediately, `Some(until)`
    /// holds in `Waiting` until `until`).
    pub async fn schedule_execution_with_hold(
        &self,
        req: StartExecutionRequest,
        is_observer_page: bool,
        hold_until: Option<DateTime<Utc>>,
    ) -> Result<ExecutionLogRecord, DomainError> {
        let (log, _) = self
            .prepare_execution_log(
                req,
                PrepareExecutionLogOptions {
                    walks_escalation: false,
                    is_observer_page,
                    hold_mode: RuleHoldMode::Explicit(hold_until),
                    first_status: FirstStatus::Scheduled,
                    test_page_record_kind: None,
                    test_page_severity_id: None,
                },
            )
            .await?;
        Ok(log)
    }

    /// Starts a new policy execution run:
    /// - Evaluates working-hours holds from the record kind's on-call rules
    ///   (`IncidentOnCallRule`, `AlertOnCallRule`, `IncidentEpisodeOnCallRule`,
    ///   `AlertEpisodeOnCallRule`) including each rule's `workingHoursHolidayCalendarId`:
    ///   outside working hours (or on a holiday), holds in `Waiting` until working hours begin.
    ///   Hours that never begin hold nothing — the run pages right away, as
    ///   `OnCallRulePagingHold.getHold` does: a page held for hours that never come is lost.
    /// - Otherwise transitions `Started -> Executing` and executes the first reachable level
    ///   immediately.
    pub async fn start_execution(
        &self,
        req: StartExecutionRequest,
    ) -> Result<(ExecutionLogRecord, AdvanceOutcome), DomainError> {
        self.start_execution_with_options(req, false, false).await
    }

    /// Starts a policy execution with explicit `walks_escalation` (for test pages / fire drills,
    /// `#13876`) and `is_observer_page` flags.
    pub async fn start_execution_with_options(
        &self,
        req: StartExecutionRequest,
        walks_escalation: bool,
        is_observer_page: bool,
    ) -> Result<(ExecutionLogRecord, AdvanceOutcome), DomainError> {
        self.start_execution_internal(req, walks_escalation, is_observer_page, None, None)
            .await
    }

    /// Starts a policy test execution carrying explicit `test_page_record_kind` (`"Incident"` or
    /// `"Alert"`) and optional `test_page_severity_id` (`OnCallDutyPolicyExecutionLogService.startPolicyTest`).
    pub async fn start_test_execution_with_options(
        &self,
        req: StartExecutionRequest,
        walks_escalation: bool,
        test_page_record_kind: Option<String>,
        test_page_severity_id: Option<String>,
    ) -> Result<(ExecutionLogRecord, AdvanceOutcome), DomainError> {
        self.start_execution_internal(
            req,
            walks_escalation,
            false,
            test_page_record_kind,
            test_page_severity_id,
        )
        .await
    }

    async fn start_execution_internal(
        &self,
        req: StartExecutionRequest,
        walks_escalation: bool,
        is_observer_page: bool,
        test_page_record_kind: Option<String>,
        test_page_severity_id: Option<String>,
    ) -> Result<(ExecutionLogRecord, AdvanceOutcome), DomainError> {
        let (mut log, hold_until) = self
            .prepare_execution_log(
                req,
                PrepareExecutionLogOptions {
                    walks_escalation,
                    is_observer_page,
                    hold_mode: RuleHoldMode::InspectPolicyRules,
                    first_status: FirstStatus::Started,
                    test_page_record_kind,
                    test_page_severity_id,
                },
            )
            .await?;

        if let Some(until) = hold_until {
            let outcome = AdvanceOutcome {
                execution_log_id: log.id.clone(),
                claimed: true,
                status: log.status,
                executed_rule_id: None,
                paged_user_ids: Vec::new(),
                merged_user_ids: Vec::new(),
                skipped_rule_ids: Vec::new(),
                wait_until: Some(until),
            };
            return Ok((log, outcome));
        }

        log.status = OnCallDutyPolicyStatus::Executing;
        log.status_message = "Executing escalation rules.".to_string();
        self.oncall_store.upsert_execution_log(log.clone()).await?;

        let page_start = timing::current_page_start()
            .unwrap_or_else(|| timing::start_page(None, self.clock.now()));
        let taken_at = log.place();
        let outcome =
            timing::run_in_page_start(page_start, self.start_first_level(&log.id, &taken_at, None))
                .await?;
        let updated = self
            .oncall_store
            .get_execution_log(&log.id)
            .await?
            .unwrap_or(log);
        Ok((updated, outcome))
    }

    /// Wakes a `Waiting` execution whose `wait_until <= now` and advances it atomically.
    pub async fn wake_waiting_execution(
        &self,
        execution_log_id: &str,
    ) -> Result<AdvanceOutcome, DomainError> {
        self.wake_waiting_execution_with_cache(execution_log_id, None)
            .await
    }

    /// [`Self::wake_waiting_execution`], keeping the markers of the level it pages in `cache`.
    pub(crate) async fn wake_waiting_execution_with_cache(
        &self,
        execution_log_id: &str,
        cache: Option<&dyn CacheBackend>,
    ) -> Result<AdvanceOutcome, DomainError> {
        let raw_now = self.clock.now();
        // Truncate to milliseconds so `lastEscalationRuleExecutedAt` stored in Postgres matches
        // Node's millisecond `MoveOnInFlight.claimedAt` JSON representation in Valkey.
        let now = DateTime::from_timestamp_millis(raw_now.timestamp_millis()).unwrap_or(raw_now);
        let log = self
            .oncall_store
            .get_execution_log(execution_log_id)
            .await?
            .ok_or_else(|| DomainError::NotFound("Execution log not found.".to_string()))?;
        if log.status != OnCallDutyPolicyStatus::Waiting
            || log.wait_until.is_some_and(|until| now < until)
        {
            return Ok(unclaimed(log));
        }
        let wait_until = log.wait_until;
        let claimed = self
            .oncall_store
            .claim_waiting_execution(execution_log_id, now, "Resumed from off-hours hold.")
            .await?;
        if !claimed {
            let latest = self
                .oncall_store
                .get_execution_log(execution_log_id)
                .await?
                .unwrap_or(log);
            return Ok(unclaimed(latest));
        }
        let page_start = timing::current_page_start().unwrap_or_else(|| PageStartMoment {
            started_at: timing::get_due_moment(wait_until, now),
            start: PageStartKind::PageStarted,
        });
        let taken_at = RunPlace {
            status: OnCallDutyPolicyStatus::Executing,
            ..log.place()
        };
        timing::run_in_page_start(
            page_start,
            self.start_first_level(execution_log_id, &taken_at, cache),
        )
        .await
    }

    /// Pages the first level of a run that its starter has just taken, which left it at
    /// `taken_at`. The job that moves runs on may have found it there meanwhile, on no level
    /// yet, and paged that level: then the run is the job's, and is left as it is.
    pub(crate) async fn start_first_level(
        &self,
        execution_log_id: &str,
        taken_at: &RunPlace,
        cache: Option<&dyn CacheBackend>,
    ) -> Result<AdvanceOutcome, DomainError> {
        self.advance(
            execution_log_id,
            AdvanceOptions {
                immediate: true,
                only_from: Some(taken_at),
                cache,
                ..AdvanceOptions::default()
            },
        )
        .await
    }

    /// Atomically moves an `Executing` run on from the level it is on, as
    /// `OnCallEscalationAdvance.advance` does: to its next level - or the later level
    /// `target_rule_id` picks, the levels before it skipped - past every level that pages
    /// nobody, to its first level again when its pass reached somebody and its policy repeats,
    /// and otherwise to its end.
    ///
    /// - Claimed with `claim_escalation_advance`, so concurrent callers move it at most once.
    /// - Unless `immediate`, the wait of the level it is on - copied onto the run as the level
    ///   started - must have run out.
    /// - A level pages nobody when nobody is on call, everybody is away or passed the page
    ///   on, or no page of it could go out; it gets its line and is passed at once.
    /// - A pass that reached nobody is not repeated: the run waits for the first of its
    ///   schedules to begin its on-call hours (never a test page, which says what a page does
    ///   now), or ends - `ExecutionCompletedNoOneNotified` when it reached nobody at all.
    pub async fn advance_execution(
        &self,
        execution_log_id: &str,
        target_rule_id: Option<&str>,
        immediate: bool,
    ) -> Result<AdvanceOutcome, DomainError> {
        self.advance_execution_with_cache(execution_log_id, target_rule_id, immediate, None)
            .await
    }

    /// Moves a run on at once from where `log` says it is, to the level `to_rule_id` when one is
    /// given. One that has moved on or ended since `log` was read is left as it is, so whoever
    /// comes second does not hurry the level after it.
    pub(in crate::escalation) async fn advance_from(
        &self,
        log: &ExecutionLogRecord,
        to_rule_id: Option<&str>,
        cache: Option<&dyn CacheBackend>,
    ) -> Result<AdvanceOutcome, DomainError> {
        let place = log.place();
        let options = AdvanceOptions {
            to_rule_id,
            immediate: true,
            only_from: Some(&place),
            cache,
            ..AdvanceOptions::default()
        };
        self.advance(&log.id, options).await
    }

    /// Moves an `Executing` run on while keeping `MoveOnInFlight` and `LevelInFlight` markers in
    /// `cache` so mid-claim or mid-level crashes recover cleanly (`ExecutePendingExecutions`).
    pub(crate) async fn advance_execution_with_cache(
        &self,
        execution_log_id: &str,
        target_rule_id: Option<&str>,
        immediate: bool,
        cache: Option<&dyn CacheBackend>,
    ) -> Result<AdvanceOutcome, DomainError> {
        self.advance(
            execution_log_id,
            AdvanceOptions {
                to_rule_id: target_rule_id,
                immediate,
                cache,
                ..AdvanceOptions::default()
            },
        )
        .await
    }

    /// Resumes an escalation level whose paging stopped part way (`OnCallEscalationAdvance.resumeLevel`,
    /// issue #8406): pages responders not yet paged since `level.started_at`, preserves the level's
    /// original wait clock (`lastEscalationRuleExecutedAt`), and moves on at once if nobody was reached.
    pub(crate) async fn resume_level(
        &self,
        execution_log_id: &str,
        level: &LevelInFlight,
        cache: Option<&dyn CacheBackend>,
    ) -> Result<AdvanceOutcome, DomainError> {
        let raw_now = self.clock.now();
        // Truncate to milliseconds so `lastEscalationRuleExecutedAt` stored in Postgres matches
        // Node's millisecond `MoveOnInFlight.claimedAt` JSON representation in Valkey.
        let now = DateTime::from_timestamp_millis(raw_now.timestamp_millis()).unwrap_or(raw_now);
        let Some(mut cur_log) = self
            .oncall_store
            .get_execution_log(execution_log_id)
            .await?
        else {
            if let Some(c) = cache {
                forget_level_in_flight(c, execution_log_id).await;
            }
            return Err(DomainError::NotFound(
                "Execution log not found.".to_string(),
            ));
        };
        if cur_log.status != OnCallDutyPolicyStatus::Executing
            || !cur_log
                .last_executed_escalation_rule_id
                .as_deref()
                .is_some_and(|id| id.eq_ignore_ascii_case(&level.rule_id))
        {
            if let Some(c) = cache {
                forget_level_in_flight(c, &cur_log.id).await;
            }
            return Ok(unclaimed(cur_log));
        }

        let policy = self
            .oncall_store
            .get_policy(&cur_log.on_call_duty_policy_id)
            .await?
            .ok_or_else(|| DomainError::NotFound("On-call duty policy not found.".to_string()))?;
        let rules = self.oncall_store.list_escalation_rules(&policy.id).await?;
        let Some(rule) = rules
            .iter()
            .find(|r| r.id.eq_ignore_ascii_case(&level.rule_id))
            .cloned()
        else {
            cur_log.execute_next_escalation_rule_in_minutes = 0;
            cur_log.status_message =
                "This level was deleted while it was paged, so the policy moves on at once."
                    .to_string();
            self.oncall_store
                .write_run_progress(&cur_log, &cur_log.place())
                .await?;
            if let Some(c) = cache {
                forget_level_in_flight(c, &cur_log.id).await;
            }
            return Ok(AdvanceOutcome {
                execution_log_id: cur_log.id,
                claimed: true,
                status: cur_log.status,
                executed_rule_id: None,
                paged_user_ids: Vec::new(),
                merged_user_ids: Vec::new(),
                skipped_rule_ids: Vec::new(),
                wait_until: None,
            });
        };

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
        // Whoever it was to page first - a page again's acknowledger - it still does (#8471).
        let named = NamedTargets::of_level(&rule, &level.first_user_ids);
        let steps = self
            .resolve_targets(&policy.project_id, Some(&policy.id), named, &overrides, now)
            .await?
            .into_steps(&passed_on_set);

        let mut active_level = level.clone();
        active_level.stopped = false;
        active_level.heartbeat_at = now;
        if let Some(c) = cache {
            keep_level_in_flight(c, &cur_log.id, &active_level).await;
        }

        let page_res = self
            .page_level_since(
                &mut cur_log,
                &rule,
                steps,
                paging::LevelPageRun {
                    level_started_at: level.started_at,
                    is_resumed: true,
                    now,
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

        if let Some(c) = cache {
            forget_level_in_flight(c, &cur_log.id).await;
        }

        if paging.reached_nobody() {
            let is_passed = self
                .pass_empty_level(
                    &mut cur_log,
                    &rule,
                    paging.empty_level_line(named),
                    self.clock.now(),
                )
                .await?;
            return if is_passed {
                let passed_at = cur_log.place();
                let options = AdvanceOptions {
                    immediate: true,
                    only_from: Some(&passed_at),
                    from_empty_level: true,
                    cache,
                    ..AdvanceOptions::default()
                };
                self.advance(&cur_log.id, options).await
            } else {
                let latest = self.oncall_store.get_execution_log(&cur_log.id).await?;
                Ok(unclaimed(latest.unwrap_or(cur_log)))
            };
        }

        if cur_log.execute_next_escalation_rule_in_minutes <= 0 {
            cur_log.execute_next_escalation_rule_in_minutes = paging::level_wait(&cur_log, &rule);
        }
        cur_log.status_message = paging::level_paged_message(&cur_log, &rule);
        self.oncall_store
            .write_run_progress(&cur_log, &cur_log.place())
            .await?;
        Ok(AdvanceOutcome {
            execution_log_id: cur_log.id,
            claimed: true,
            status: cur_log.status,
            executed_rule_id: Some(rule.id),
            paged_user_ids: paging.paged_user_ids,
            merged_user_ids: paging.merged_user_ids,
            skipped_rule_ids: Vec::new(),
            wait_until: None,
        })
    }

    /// Starts a page again, or one whose start stopped before its first level was recorded
    /// (`startPageAgainLevel`, issue #8514): on the level that was paging as the record was
    /// acknowledged - the policy's first when that one is gone - which pages whoever
    /// acknowledged the record first.
    pub(crate) async fn start_page_again(
        &self,
        execution_log_id: &str,
        page_again: &PageAgainInFlight,
        cache: Option<&dyn CacheBackend>,
    ) -> Result<AdvanceOutcome, DomainError> {
        self.advance(
            execution_log_id,
            AdvanceOptions {
                immediate: true,
                page_again: Some(page_again),
                cache,
                ..AdvanceOptions::default()
            },
        )
        .await
    }

    /// Moves a run on at once from `level`, none of whose pages was delivered
    /// (`OnCallEscalationAdvance.advance` with its `notDeliveredLevel`): only from the level
    /// the run is on - never a test page's - and only when a later level is left in this pass,
    /// so the policy never starts again, or ends, sooner than it would have. The level says so
    /// in its line. Past later levels that page nobody, the run waits until the level's own
    /// wait would have run out. `cache` keeps the markers of what it is doing; none, and the
    /// engine's own does.
    pub async fn advance_from_undelivered(
        &self,
        execution_log_id: &str,
        level: &NotDeliveredLevel,
        cache: Option<&dyn CacheBackend>,
    ) -> Result<AdvanceOutcome, DomainError> {
        timing::run_as_scheduled_send(
            ScheduledSendMoment {
                due_at: self.clock.now(),
                schedule: SendSchedule::Escalation,
            },
            self.advance(
                execution_log_id,
                AdvanceOptions {
                    immediate: true,
                    only_from: Some(&level.place),
                    not_delivered: Some(level),
                    cache,
                    ..AdvanceOptions::default()
                },
            ),
        )
        .await
    }
}
