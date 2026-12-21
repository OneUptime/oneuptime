use super::*;
use crate::policy_runs::in_flight::{
    forget_level_in_flight, forget_move_on_in_flight, keep_level_in_flight, keep_move_on_in_flight,
    LevelInFlight, MoveOnInFlight, PageStart, ScheduledSend,
};
use ou_cache::CacheBackend;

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
        }
    }

    /// Builds `LayerInput` descriptors from a stored `OnCallScheduleRecord` + holiday calendars.
    pub async fn build_layer_inputs(
        &self,
        schedule: &OnCallScheduleRecord,
    ) -> Result<Vec<LayerInput>, DomainError> {
        schedule_layer_inputs(self.oncall_store.as_ref(), schedule).await
    }

    /// Resolves the target users for a single escalation rule at `now`, along with the earliest
    /// off-hours resumption time (if any targeted schedule is currently in off-hours).
    pub async fn resolve_rule_targets(
        &self,
        policy: &OnCallPolicyRecord,
        rule: &EscalationRuleRecord,
        overrides: &[UserOverrideRecord],
        passed_on_users: &HashSet<String>,
        now: DateTime<Utc>,
    ) -> Result<(Vec<String>, Option<DateTime<Utc>>), DomainError> {
        let mut targets: Vec<String> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        let mut earliest_off_hours_end: Option<DateTime<Utc>> = None;

        // Helper to push non-passed-on, cover-aware user (direct/team targets also honor covers/skips).
        let push_target = |uid: String, targets: &mut Vec<String>, seen: &mut HashSet<String>| {
            let norm = uid.to_lowercase();
            if !passed_on_users.contains(&norm) && seen.insert(norm.clone()) {
                targets.push(norm);
            }
        };

        // 1. Direct users (apply named cover / skip override if active).
        for uid in &rule.user_ids {
            let resolved = resolve_direct_user_override(uid, overrides, &policy.id, now);
            if let Some(u) = resolved {
                push_target(u, &mut targets, &mut seen);
            }
        }

        // 2. Teams.
        for tid in &rule.team_ids {
            if let Some(team) = self.oncall_store.get_team(tid).await? {
                for uid in &team.member_user_ids {
                    let resolved = resolve_direct_user_override(uid, overrides, &policy.id, now);
                    if let Some(u) = resolved {
                        push_target(u, &mut targets, &mut seen);
                    }
                }
            }
        }

        // 3. On-call schedules (current on-call person).
        for sid in &rule.schedule_ids {
            if let Some(sched) = self.oncall_store.get_schedule(sid).await? {
                let layer_inputs = self.build_layer_inputs(&sched).await?;
                if let Some(uid) = ScheduleResolution::current_on_call_user(
                    &layer_inputs,
                    overrides,
                    Some(&policy.id),
                    now,
                ) {
                    push_target(uid, &mut targets, &mut seen);
                } else if sched.covers_only_active_hours {
                    let next_active = sched.roster_off_hours_until.or_else(|| {
                        ScheduleResolution::next_active_start_after(
                            &layer_inputs,
                            overrides,
                            Some(&policy.id),
                            now,
                            Duration::days(14),
                        )
                    });
                    if let Some(na) = next_active.filter(|t| *t > now) {
                        earliest_off_hours_end = Some(match earliest_off_hours_end {
                            Some(cur) => cur.min(na),
                            None => na,
                        });
                    }
                }
            }
        }

        // 4. Next-in-rotation schedules.
        for sid in &rule.next_in_rotation_schedule_ids {
            if let Some(sched) = self.oncall_store.get_schedule(sid).await? {
                let layer_inputs = self.build_layer_inputs(&sched).await?;
                if let Some(uid) = ScheduleResolution::next_in_rotation_user(
                    &layer_inputs,
                    overrides,
                    Some(&policy.id),
                    now,
                ) {
                    push_target(uid, &mut targets, &mut seen);
                }
            }
        }

        // Filter targets to accepted project members (`TeamMember.hasAcceptedInvitation = TRUE`,
        // `#14414` Finding 4c) so removed/uninvited users are never paged.
        if !targets.is_empty() {
            if let Some(accepted) = self
                .oncall_store
                .find_accepted_project_member_ids(&policy.project_id, &targets)
                .await?
            {
                targets.retain(|uid| accepted.contains(&uid.to_lowercase()));
            }
        }

        Ok((targets, earliest_off_hours_end))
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
    /// hours, otherwise `Scheduled`). Shared by [`Self::start_execution_with_options`] and
    /// [`Self::schedule_execution_with_options`].
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn prepare_execution_log(
        &self,
        req: StartExecutionRequest,
        walks_escalation: bool,
        is_observer_page: bool,
        hold_mode: RuleHoldMode,
        scheduled_wait_until: Option<DateTime<Utc>>,
        test_page_record_kind: Option<String>,
        test_page_severity_id: Option<String>,
    ) -> Result<(ExecutionLogRecord, Option<DateTime<Utc>>), DomainError> {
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

        let (status, status_message, wait_until) = match hold_until {
            Some(until) => (
                OnCallDutyPolicyStatus::Waiting,
                "Held until working hours start.".to_string(),
                Some(until),
            ),
            None => (
                OnCallDutyPolicyStatus::Scheduled,
                "Scheduled for execution.".to_string(),
                scheduled_wait_until,
            ),
        };

        let log = ExecutionLogRecord {
            id: Uuid::new_v4().to_string(),
            project_id: req.project_id.to_lowercase(),
            on_call_duty_policy_id: policy.id,
            record_kind: req.record_kind,
            record_id: req.record_id.to_lowercase(),
            trigger_title: req.trigger_title,
            status,
            status_message,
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
        };
        self.oncall_store.upsert_execution_log(log.clone()).await?;
        Ok((log, hold_until))
    }

    /// Schedules a policy execution for `OnCallDutyPolicyExecutionLog:ExecutePendingExecutions`
    /// without dispatching notifications inline: writes `Waiting` (with `wait_until = hold_until`)
    /// when held until working hours, or `Scheduled` (with `wait_until = Some(now)` so the worker
    /// promotes it to `Executing` and pages Level 1 immediately with the live notification
    /// dispatcher).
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
        let raw_now = self.clock.now();
        // Truncate to milliseconds so `lastEscalationRuleExecutedAt` stored in Postgres matches
        // Node's millisecond `MoveOnInFlight.claimedAt` JSON representation in Valkey.
        let now = DateTime::from_timestamp_millis(raw_now.timestamp_millis()).unwrap_or(raw_now);
        let (log, _) = self
            .prepare_execution_log(
                req,
                false,
                is_observer_page,
                RuleHoldMode::InspectPolicyRules,
                Some(now),
                None,
                None,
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
        let raw_now = self.clock.now();
        // Truncate to milliseconds so `lastEscalationRuleExecutedAt` stored in Postgres matches
        // Node's millisecond `MoveOnInFlight.claimedAt` JSON representation in Valkey.
        let now = DateTime::from_timestamp_millis(raw_now.timestamp_millis()).unwrap_or(raw_now);
        let (log, _) = self
            .prepare_execution_log(
                req,
                false,
                is_observer_page,
                RuleHoldMode::Explicit(hold_until),
                Some(now),
                None,
                None,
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
    /// - Otherwise transitions `Scheduled -> Started -> Executing` and executes the first
    ///   reachable level immediately.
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
                walks_escalation,
                is_observer_page,
                RuleHoldMode::InspectPolicyRules,
                None,
                test_page_record_kind,
                test_page_severity_id,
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

        // Scheduled -> Started -> Executing.
        log.status = OnCallDutyPolicyStatus::Started;
        log.status_message = "Execution started.".to_string();
        self.oncall_store.upsert_execution_log(log.clone()).await?;

        log.status = OnCallDutyPolicyStatus::Executing;
        log.status_message = "Executing escalation rules.".to_string();
        self.oncall_store.upsert_execution_log(log.clone()).await?;

        let page_start = timing::current_page_start()
            .unwrap_or_else(|| timing::start_page(None, self.clock.now()));
        let outcome =
            timing::run_in_page_start(page_start, self.advance_execution(&log.id, None, true))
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
        timing::run_in_page_start(
            page_start,
            self.advance_execution(execution_log_id, None, true),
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
        self.advance(execution_log_id, target_rule_id, immediate, None, None)
            .await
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
        self.advance(execution_log_id, target_rule_id, immediate, None, cache)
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
            self.oncall_store
                .upsert_execution_log(cur_log.clone())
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
        let (mut targets, _) = self
            .resolve_rule_targets(&policy, &rule, &overrides, &passed_on_set, now)
            .await?;

        // Prepend `first_user_ids` (e.g. a page-again run's acknowledger), respecting pass-ons and
        // project membership (`OnCallEscalationAdvance.resumeLevel`, issue #8471).
        if !level.first_user_ids.is_empty() {
            let mut prefix: Vec<String> = level
                .first_user_ids
                .iter()
                .map(|u| u.to_lowercase())
                .filter(|u| !passed_on_set.contains(u))
                .collect();
            if !prefix.is_empty() {
                if let Some(accepted) = self
                    .oncall_store
                    .find_accepted_project_member_ids(&policy.project_id, &prefix)
                    .await?
                {
                    prefix.retain(|u| accepted.contains(u));
                }
            }
            let mut combined = Vec::with_capacity(prefix.len() + targets.len());
            let mut seen = HashSet::new();
            for uid in prefix.into_iter().chain(targets) {
                if seen.insert(uid.to_lowercase()) {
                    combined.push(uid);
                }
            }
            targets = combined;
        }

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
                targets,
                level.started_at,
                now,
                cache,
                Some(&mut active_level),
            )
            .await;
        let (paged_user_ids, merged_user_ids) = match page_res {
            Ok(pair) => pair,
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

        if paged_user_ids.is_empty() && merged_user_ids.is_empty() {
            let message = if names_anybody(&rule) {
                LEVEL_PAGED_NOBODY_MESSAGE
            } else {
                LEVEL_HAS_NO_RESPONDERS_MESSAGE
            };
            self.add_level_line(&cur_log, &rule, message, now).await?;
            cur_log.execute_next_escalation_rule_in_minutes = 0;
            self.oncall_store
                .upsert_execution_log(cur_log.clone())
                .await?;
            return self.advance(&cur_log.id, None, true, None, cache).await;
        }

        if cur_log.execute_next_escalation_rule_in_minutes <= 0 {
            cur_log.execute_next_escalation_rule_in_minutes = if cur_log.is_test_page {
                rule.escalate_after_in_minutes.min(2)
            } else {
                rule.escalate_after_in_minutes
            };
        }
        cur_log.status_message = format!("Executed level '{}'.", rule.name);
        self.oncall_store
            .upsert_execution_log(cur_log.clone())
            .await?;
        Ok(AdvanceOutcome {
            execution_log_id: cur_log.id,
            claimed: true,
            status: cur_log.status,
            executed_rule_id: Some(rule.id),
            paged_user_ids,
            merged_user_ids,
            skipped_rule_ids: Vec::new(),
            wait_until: None,
        })
    }

    /// Starts a page-again run whose initial start failed or stopped before its first rule was
    /// recorded (`OnCallDutyPolicyExecutionLogService.startHandedOverPageAgain`, issue #8514).
    pub(crate) async fn start_handed_over_page_again(
        &self,
        execution_log_id: &str,
        level: &LevelInFlight,
        cache: Option<&dyn CacheBackend>,
    ) -> Result<AdvanceOutcome, DomainError> {
        let target_rule = level
            .page_again
            .as_ref()
            .and_then(|again| again.start_at_rule_id.as_deref());
        let ack_user_id = level
            .page_again
            .as_ref()
            .and_then(|again| again.acknowledged_by_user_id.as_deref());
        let outcome = self
            .advance(execution_log_id, target_rule, true, None, cache)
            .await?;
        if let Some(ack_uid) = ack_user_id {
            let already_paged = outcome
                .paged_user_ids
                .iter()
                .chain(outcome.merged_user_ids.iter())
                .any(|u| u.eq_ignore_ascii_case(ack_uid));
            if !already_paged {
                if let Some(mut cur_log) = self
                    .oncall_store
                    .get_execution_log(execution_log_id)
                    .await?
                {
                    let accepted = self
                        .oncall_store
                        .find_accepted_project_member_ids(
                            &cur_log.project_id,
                            &[ack_uid.to_string()],
                        )
                        .await?;
                    if accepted
                        .as_ref()
                        .is_none_or(|set| set.contains(&ack_uid.to_lowercase()))
                    {
                        let raw_now = self.clock.now();
                        // Truncate to milliseconds so `lastEscalationRuleExecutedAt` stored in Postgres matches
                        // Node's millisecond `MoveOnInFlight.claimedAt` JSON representation in Valkey.
                        let now = DateTime::from_timestamp_millis(raw_now.timestamp_millis())
                            .unwrap_or(raw_now);
                        let person = PersonToPage {
                            user_id: ack_uid.to_string(),
                            rule: None,
                            team_id: None,
                            schedule_id: None,
                            covering_for_user_id: None,
                        };
                        let _ = self.page_person(&mut cur_log, person, None, now).await;
                    }
                }
            }
        }
        Ok(outcome)
    }

    /// Moves a run on at once from `level`, none of whose pages was delivered
    /// (`OnCallEscalationAdvance.advance` with its `notDeliveredLevel`): only from the level
    /// the run is on - never a test page's - and only when a later level is left in this pass,
    /// so the policy never starts again, or ends, sooner than it would have. The level says so
    /// in its line. Past later levels that page nobody, the run waits until the level's own
    /// wait would have run out.
    ///
    /// A move that fails before its next level started gives its claim back, so the run waits
    /// out what was left of the level's wait, and not all of it again.
    pub async fn advance_from_undelivered(
        &self,
        execution_log_id: &str,
        level: &NotDeliveredLevel,
    ) -> Result<AdvanceOutcome, DomainError> {
        let before = self
            .oncall_store
            .get_execution_log(execution_log_id)
            .await?
            .ok_or_else(|| DomainError::NotFound("Execution log not found.".to_string()))?;
        let moved = timing::run_as_scheduled_send(
            ScheduledSendMoment {
                due_at: self.clock.now(),
                schedule: SendSchedule::Escalation,
            },
            self.advance(execution_log_id, None, true, Some(level), None),
        )
        .await;
        if moved.is_err() {
            self.give_back_move_from(&before).await;
        }
        moved
    }

    /// Gives back the claim of a move that failed while the run is still on the level it was
    /// on `before` (`giveBackMoveOnClaim`).
    pub(super) async fn give_back_move_from(&self, before: &ExecutionLogRecord) {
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
        if let Err(err) = given_back {
            tracing::error!(run_id = %before.id, error = %err, "Could not give back the claim to move an on-call run on; it waits out its level again");
        }
    }

    /// [`Self::advance_execution`], or [`Self::advance_from_undelivered`] with the level none
    /// of whose pages was delivered.
    pub(super) async fn advance(
        &self,
        execution_log_id: &str,
        target_rule_id: Option<&str>,
        immediate: bool,
        not_delivered: Option<&NotDeliveredLevel>,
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

        if log.status != OnCallDutyPolicyStatus::Executing {
            return Ok(unclaimed(log));
        }
        let wait = Duration::minutes(log.execute_next_escalation_rule_in_minutes.max(0));
        if !immediate
            && log
                .last_escalation_rule_executed_at
                .is_some_and(|last_at| now < last_at + wait)
        {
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
        let default_due_at =
            timing::get_due_moment(Some(prev_at.unwrap_or(log.created_at) + wait), now);
        // Guarantee a strictly fresh claim timestamp if the clock didn't move yet.
        let claim_at = match prev_at {
            Some(prev) if now <= prev => prev + Duration::milliseconds(1),
            _ => now,
        };
        let move_on_marker = MoveOnInFlight {
            claimed_at: claim_at,
            previous_last_escalation_rule_executed_at: prev_at,
            last_executed_escalation_rule_id: log.last_executed_escalation_rule_id.clone(),
            on_call_policy_execution_repeat_count: Some(
                i64::from(log.executed_policy_repeats).saturating_add(1),
            ),
            passes_empty_level: false,
        };
        if let Some(c) = cache {
            keep_move_on_in_flight(c, &log.id, &move_on_marker).await;
        }
        let claimed = match self
            .oncall_store
            .claim_escalation_advance(&log.id, prev_at, claim_at)
            .await
        {
            Ok(ok) => ok,
            Err(err) => {
                if let Some(c) = cache {
                    forget_move_on_in_flight(c, &log.id).await;
                }
                return Err(err);
            }
        };
        if !claimed {
            if let Some(c) = cache {
                forget_move_on_in_flight(c, &log.id).await;
            }
            let latest = self.oncall_store.get_execution_log(&log.id).await?;
            return Ok(unclaimed(latest.unwrap_or(log)));
        }
        let before_claim = log.clone();
        let res = self
            .advance_claimed(
                log,
                &policy,
                &rules,
                target_rule_id,
                not_delivered,
                claim_at,
                default_due_at,
                now,
                cache,
            )
            .await;
        if let Some(c) = cache {
            match &res {
                Ok(_) => {
                    forget_move_on_in_flight(c, &before_claim.id).await;
                    forget_level_in_flight(c, &before_claim.id).await;
                }
                Err(_) => {
                    self.give_back_move_from(&before_claim).await;
                    let still_on_claim = self
                        .oncall_store
                        .get_execution_log(&before_claim.id)
                        .await
                        .ok()
                        .flatten()
                        .is_some_and(|cur| {
                            cur.last_escalation_rule_executed_at == Some(claim_at)
                                && cur.last_executed_escalation_rule_id
                                    == before_claim.last_executed_escalation_rule_id
                        });
                    if !still_on_claim {
                        forget_move_on_in_flight(c, &before_claim.id).await;
                    }
                }
            }
        }
        res
    }

    #[allow(clippy::too_many_arguments)]
    async fn advance_claimed(
        &self,
        mut cur_log: ExecutionLogRecord,
        policy: &OnCallPolicyRecord,
        rules: &[EscalationRuleRecord],
        target_rule_id: Option<&str>,
        not_delivered: Option<&NotDeliveredLevel>,
        claim_at: DateTime<Utc>,
        default_due_at: DateTime<Utc>,
        now: DateTime<Utc>,
        cache: Option<&dyn CacheBackend>,
    ) -> Result<AdvanceOutcome, DomainError> {
        cur_log.last_escalation_rule_executed_at = Some(claim_at);
        // The level none of whose pages was delivered says so, before the next: best-effort,
        // the next is paged regardless.
        let undelivered = not_delivered.and_then(|level| {
            rules
                .iter()
                .find(|rule| rule.id.eq_ignore_ascii_case(&level.rule_id))
        });
        if let Some(rule) = undelivered {
            if let Err(err) = self
                .add_level_line(&cur_log, rule, LEVEL_NOT_DELIVERED_MESSAGE, now)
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
        let mut earliest_off_hours: Option<DateTime<Utc>> = None;
        // Whether the pass the run is in has reached anybody (`hasPassReachedAnybody`): the
        // level it is on did, when it is on one, and every level passed here reached nobody.
        let mut pass_reached = cur_log.last_executed_escalation_rule_id.is_some();

        // The levels after the run's place (`OnCallRunLevel`), surviving mid-run edits.
        // A test page with `walks_escalation == false` (#13876) only pages its first reachable
        // level; once that level's wait expires it settles cleanly to ExecutionCompleted without
        // escalating to later levels.
        let mut candidates: Vec<EscalationRuleRecord> = if cur_log.is_test_page
            && !cur_log.walks_escalation
            && cur_log.last_executed_escalation_rule_id.is_some()
        {
            Vec::new()
        } else {
            next_rules_after(
                rules,
                cur_log.last_executed_escalation_rule_order,
                cur_log.last_executed_escalation_rule_id.as_deref(),
            )
        };

        // A level picked by the person passing on: the later levels before it are skipped,
        // each with its line. One that is not a later level any more is no pick, and the run
        // moves on to its next level (`OnCallEscalationAdvance.findLaterLevel`).
        if let Some(pos) = target_rule_id.and_then(|target| {
            candidates
                .iter()
                .position(|r| r.id.eq_ignore_ascii_case(target))
        }) {
            for skipped in candidates.drain(..pos) {
                self.add_level_line(&cur_log, &skipped, LEVEL_SKIPPED_BY_ESCALATION_MESSAGE, now)
                    .await?;
                skipped_rule_ids.push(skipped.id);
            }
        }

        let mut is_policy_repeat = false;
        loop {
            for rule in candidates {
                let (targets, off_hours_end) = self
                    .resolve_rule_targets(policy, &rule, &overrides, &passed_on_set, now)
                    .await?;
                if let Some(oh) = off_hours_end {
                    earliest_off_hours = Some(earliest_off_hours.map_or(oh, |cur| cur.min(oh)));
                }
                // Checkpoint current level before paging so a crash mid-level resumes cleanly (#14414 F2).
                cur_log.last_executed_escalation_rule_order = rule.order;
                cur_log.last_executed_escalation_rule_id = Some(rule.id.clone());
                cur_log.status_message = format!("{PAGING_LEVEL_MESSAGE_START}'{}'.", rule.name);
                self.oncall_store
                    .upsert_execution_log(cur_log.clone())
                    .await?;

                let mut active_level =
                    build_level_in_flight(&rule.id, now, default_due_at, is_policy_repeat);
                if let Some(c) = cache {
                    forget_move_on_in_flight(c, &cur_log.id).await;
                    keep_level_in_flight(c, &cur_log.id, &active_level).await;
                }

                let page_res = self
                    .page_level_timed(
                        &mut cur_log,
                        &rule,
                        targets,
                        now,
                        default_due_at,
                        is_policy_repeat,
                        cache,
                        Some(&mut active_level),
                    )
                    .await;
                let (paged_user_ids, merged_user_ids) = match page_res {
                    Ok(pair) => pair,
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

                if paged_user_ids.is_empty() && merged_user_ids.is_empty() {
                    // Nobody at this level could be paged: passed at once, with its line.
                    let message = if names_anybody(&rule) {
                        LEVEL_PAGED_NOBODY_MESSAGE
                    } else {
                        LEVEL_HAS_NO_RESPONDERS_MESSAGE
                    };
                    self.add_level_line(&cur_log, &rule, message, now).await?;
                    skipped_rule_ids.push(rule.id);
                    continue;
                }

                // Cap test-page escalation waits at 2 minutes (`TEST_PAGE_MAX_ESCALATE_AFTER_MINUTES`, #14414 F4i).
                cur_log.execute_next_escalation_rule_in_minutes = if cur_log.is_test_page {
                    rule.escalate_after_in_minutes.min(2)
                } else {
                    rule.escalate_after_in_minutes
                };
                cur_log.status_message = format!("Executed level '{}'.", rule.name);
                self.oncall_store
                    .upsert_execution_log(cur_log.clone())
                    .await?;
                return Ok(AdvanceOutcome {
                    execution_log_id: cur_log.id,
                    claimed: true,
                    status: cur_log.status,
                    executed_rule_id: Some(rule.id),
                    paged_user_ids,
                    merged_user_ids,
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
                self.oncall_store
                    .upsert_execution_log(cur_log.clone())
                    .await?;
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
            earliest_off_hours.filter(|_| !pass_reached && !cur_log.is_test_page)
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
        self.oncall_store
            .upsert_execution_log(cur_log.clone())
            .await?;

        Ok(AdvanceOutcome {
            execution_log_id: cur_log.id,
            claimed: true,
            status: cur_log.status,
            executed_rule_id: None,
            paged_user_ids: Vec::new(),
            merged_user_ids: Vec::new(),
            skipped_rule_ids,
            wait_until: cur_log.wait_until,
        })
    }

    #[allow(clippy::too_many_arguments)]
    async fn page_level_timed(
        &self,
        cur_log: &mut ExecutionLogRecord,
        rule: &EscalationRuleRecord,
        targets: Vec<String>,
        now: DateTime<Utc>,
        default_due_at: DateTime<Utc>,
        is_policy_repeat: bool,
        cache: Option<&dyn CacheBackend>,
        in_flight: Option<&mut LevelInFlight>,
    ) -> Result<(Vec<String>, Vec<String>), DomainError> {
        let level_started_at = cur_log.last_escalation_rule_executed_at.unwrap_or(now);
        if timing::current_page_start().is_some() {
            self.page_level_since(
                cur_log,
                rule,
                targets,
                level_started_at,
                now,
                cache,
                in_flight,
            )
            .await
        } else if is_policy_repeat {
            let due_at =
                timing::current_scheduled_send().map_or(default_due_at, |send| send.due_at);
            timing::run_as_scheduled_send(
                ScheduledSendMoment {
                    due_at,
                    schedule: SendSchedule::PolicyRepeat,
                },
                self.page_level_since(
                    cur_log,
                    rule,
                    targets,
                    level_started_at,
                    now,
                    cache,
                    in_flight,
                ),
            )
            .await
        } else if timing::current_scheduled_send().is_some() {
            self.page_level_since(
                cur_log,
                rule,
                targets,
                level_started_at,
                now,
                cache,
                in_flight,
            )
            .await
        } else {
            timing::run_as_scheduled_send(
                ScheduledSendMoment {
                    due_at: default_due_at,
                    schedule: SendSchedule::Escalation,
                },
                self.page_level_since(
                    cur_log,
                    rule,
                    targets,
                    level_started_at,
                    now,
                    cache,
                    in_flight,
                ),
            )
            .await
        }
    }

    /// Pages each of a level's `targets` in Node's order (`startRuleExecution`), and answers who
    /// was paged and whose page was merged.
    ///
    /// For each person the run's line that pages them is written first, then their page
    /// (`UserOnCallLog`), each as Node writes it, and only then is the page handed to the
    /// dispatcher, which finds it and runs the person's rules that are due: each rule claims
    /// its run on the page and writes its own notification. A person's open page about the
    /// same record from another run stands for this one: the page here is merged into it
    /// (`OnCallPageMerge.findCovers`), never into one of this run's own pages, never for a
    /// test page, and sends nothing. A page the dispatcher could not send did not go out
    /// (`isOnCallPageLineReached`): the person is not counted as paged.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn page_level_since(
        &self,
        log: &mut ExecutionLogRecord,
        rule: &EscalationRuleRecord,
        targets: Vec<String>,
        level_started_at: DateTime<Utc>,
        now: DateTime<Utc>,
        cache: Option<&dyn CacheBackend>,
        mut in_flight: Option<&mut LevelInFlight>,
    ) -> Result<(Vec<String>, Vec<String>), DomainError> {
        let mut paged_user_ids = Vec::new();
        let mut merged_user_ids = Vec::new();
        let existing_user_logs = self
            .oncall_store
            .list_user_on_call_logs(&log.project_id)
            .await?;
        // Skip users who already have a non-error page created during THIS invocation of this
        // level (`created_at >= level_started_at`) so resuming after a mid-level crash never
        // double-pages, while a later policy repeat pass still re-pages cleanly (#14414 Finding 2).
        let already_paged_this_level: HashSet<String> = existing_user_logs
            .iter()
            .filter(|ul| {
                ul.execution_log_id.eq_ignore_ascii_case(&log.id)
                    && ul
                        .escalation_rule_id
                        .as_deref()
                        .is_some_and(|r| r.eq_ignore_ascii_case(&rule.id))
                    && ul.created_at >= level_started_at
                    && ul.status != UserNotificationExecutionStatus::Error
            })
            .map(|ul| ul.user_id.to_lowercase())
            .collect();

        for uid in targets {
            if already_paged_this_level.contains(&uid.to_lowercase()) {
                paged_user_ids.push(uid);
                continue;
            }
            let cover = if log.is_test_page {
                None
            } else {
                open_page_about_run_record(log, &uid, &existing_user_logs)
            };
            let person = PersonToPage {
                user_id: uid.clone(),
                rule: Some(rule),
                team_id: None,
                schedule_id: None,
                covering_for_user_id: None,
            };
            match self.page_person(log, person, cover, now).await? {
                PersonPaged::Reached => paged_user_ids.push(uid),
                PersonPaged::Merged { .. } => merged_user_ids.push(uid),
                PersonPaged::NotSent => {}
            }
            if let (Some(c), Some(level)) = (cache, in_flight.as_deref_mut()) {
                level.heartbeat_at = self.clock.now();
                keep_level_in_flight(c, &log.id, level).await;
            }
        }
        // Record `firstPagedAt` on the Incident/Alert/Episode once the first real page goes out
        // (`#14414` Finding 4h).
        if !log.is_test_page
            && !log.is_observer_page
            && (!paged_user_ids.is_empty() || !merged_user_ids.is_empty())
        {
            let _ = self
                .oncall_store
                .record_first_paged_at(log.record_kind, &log.record_id, now)
                .await;
        }
        Ok((paged_user_ids, merged_user_ids))
    }

    /// Pages one person for `log` as Node's `startUserNotificationRuleExecution` does, for a
    /// level (`person.rule`) or a direct page (none).
    ///
    /// The run's line that pages them is written first, then their page (`UserOnCallLog`,
    /// naming that line), and only then is the page handed to the dispatcher, which finds it
    /// and runs the person's notification rules that are due: each rule claims its run on the
    /// page and writes its own notification. With `cover` - their open page about the same
    /// record from another run - the page is merged into it: both say which run is paging
    /// them already, and nothing is sent. A page the dispatcher could not send did not go out
    /// (`isOnCallPageLineReached`): its line and page end in error, saying so.
    pub(crate) async fn page_person(
        &self,
        log: &mut ExecutionLogRecord,
        person: PersonToPage<'_>,
        cover: Option<&UserOnCallLogRecord>,
        now: DateTime<Utc>,
    ) -> Result<PersonPaged, DomainError> {
        let uid = person.user_id;
        // What the line and the page say: a merged page says, on both, which policy is
        // paging the person already (`recordMergedPage`); any other is sending, and
        // scheduled (`startUserNotificationRulesExecution`).
        let (status, page_message, line_status, line_message) = match cover {
            Some(primary) => {
                let merged = self.merged_line_of(primary).await?;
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
        let line_id = Uuid::new_v4().to_string();
        self.oncall_store
            .add_execution_log_timeline(ExecutionLogTimelineRecord {
                id: line_id.clone(),
                execution_log_id: log.id.clone(),
                project_id: log.project_id.clone(),
                on_call_duty_policy_id: log.on_call_duty_policy_id.clone(),
                escalation_rule_id: person.rule.map(|rule| rule.id.clone()),
                escalation_rule_order: person.rule.map(|rule| rule.order),
                alerted_user_id: Some(uid.clone()),
                team_id: person.team_id,
                schedule_id: person.schedule_id,
                overrided_by_user_id: person.covering_for_user_id,
                status: line_status.to_string(),
                status_message: line_message,
                is_skipped: false,
                created_at: now,
            })
            .await?;
        let user_log_id = Uuid::new_v4().to_string();
        self.oncall_store
            .upsert_user_on_call_log(UserOnCallLogRecord {
                id: user_log_id.clone(),
                project_id: log.project_id.clone(),
                user_id: uid.clone(),
                execution_log_id: log.id.clone(),
                escalation_rule_id: person.rule.map(|rule| rule.id.clone()),
                record_kind: log.record_kind,
                record_id: log.record_id.clone(),
                status,
                merged_into_user_on_call_log_id: cover.map(|primary| primary.id.clone()),
                status_message: Some(page_message),
                seen_at: None,
                acknowledged_at: None,
                created_at: now,
                updated_at: now,
            })
            .await?;
        if let Some(primary) = cover {
            return Ok(PersonPaged::Merged {
                cover_execution_log_id: primary.execution_log_id.clone(),
            });
        }
        // Where the page went, in what its line says when it could not go out.
        let on_level = person
            .rule
            .map(|rule| format!(" on level '{}'", rule.name))
            .unwrap_or_default();
        // Per-person failure isolation (`#14414` Finding 2) + delayed-rule reachability
        // (`#14414` Finding 5): one unreachable/erroring responder NEVER aborts paging
        // the remaining responders, and a responder whose first rule is delayed
        // (`WaitingForDelayedRules`) counts as reached!
        let not_sent = match self
            .dispatcher
            .dispatch_page_outcome(&log.project_id, &log.id, &uid, &log.trigger_title)
            .await
        {
            Ok(outcome) if outcome.is_reached() => {
                // Transition the run's timeline row from `"Executing"` -> `"Notification Sent"`
                // matching Node's `UserOnCallLogService.onCreateSuccess` unless the dispatcher
                // already wrote a more specific status/message.
                let already_updated = self
                    .oncall_store
                    .list_execution_log_timelines(&log.id)
                    .await?
                    .into_iter()
                    .find(|row| row.id.eq_ignore_ascii_case(&line_id))
                    .is_some_and(|row| row.status != "Executing");
                if !already_updated {
                    self.oncall_store
                        .set_execution_log_timeline_status(
                            &line_id,
                            "Notification Sent",
                            ON_CALL_PAGE_SENT_STATUS_MESSAGE,
                        )
                        .await?;
                }
                log.user_notification_event_count += 1;
                return Ok(PersonPaged::Reached);
            }
            Ok(_) => format!("The page to this person{on_level} could not go out."),
            Err(err) => {
                tracing::error!(
                    execution_log_id = %log.id,
                    user_id = %uid,
                    error = %err,
                    "Per-person page dispatch failed; recording error and paging the others"
                );
                format!("The page to this person{on_level} failed: {err}")
            }
        };
        if let Err(err) = self
            .end_page_not_sent(&user_log_id, &line_id, &not_sent, now)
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

    /// The line of a page merged into `primary`, naming who is paging the person already
    /// (`getOnCallPageMergedLine`): the policy whose run it is, or the workflow whose step paged
    /// them directly.
    pub(super) async fn merged_line_of(
        &self,
        primary: &UserOnCallLogRecord,
    ) -> Result<String, DomainError> {
        let run = self
            .oncall_store
            .get_execution_log(&primary.execution_log_id)
            .await?;
        let workflow_name = run
            .as_ref()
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
            .map(|run| run.on_call_duty_policy_id)
            .unwrap_or_default();
        let policy = self.oncall_store.get_policy(&policy_id).await?;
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
    pub(super) async fn add_level_line(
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
                overrided_by_user_id: None,
                status: "Skipped".to_string(),
                status_message: message.to_string(),
                is_skipped: true,
                created_at: now,
            })
            .await
    }

    /// How a run that went through every level ends (`OnCallEscalationAdvance.endAfterEveryRule`):
    /// as one that reached nobody when no line of it reached anybody, else completed - in a
    /// test's words for a test page, and saying so when everybody it reached passed it on.
    pub(super) async fn ending_of(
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
            return Ok((
                OnCallDutyPolicyStatus::ExecutionCompletedNoOneNotified,
                RUN_NOBODY_NOTIFIED_MESSAGE,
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
        } else if log.is_test_page {
            "Test ended: it went through every escalation level and nobody acknowledged it."
        } else {
            RUN_WENT_THROUGH_EVERY_RULE_MESSAGE
        };
        Ok((OnCallDutyPolicyStatus::ExecutionCompleted, message))
    }
}

fn build_level_in_flight(
    rule_id: &str,
    now: DateTime<Utc>,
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
        started_at: now,
        heartbeat_at: now,
        stopped: false,
        first_user_ids: Vec::new(),
        scheduled_send,
        page_start,
        page_again: None,
    }
}
