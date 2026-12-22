use super::*;

impl EscalationEngine {
    /// Acknowledges an active page/execution by `user_id`, transitioning the execution log
    /// to `ExecutionCompleted` and updating the user's active `UserOnCallLog` rows.
    pub async fn acknowledge_execution(
        &self,
        execution_log_id: &str,
        user_id: &str,
    ) -> Result<ExecutionLogRecord, DomainError> {
        let now = self.clock.now();
        let mut log = self
            .oncall_store
            .get_execution_log(execution_log_id)
            .await?
            .ok_or_else(|| DomainError::NotFound("Execution log not found.".to_string()))?;

        let should_complete_run = !log.status.is_terminal()
            || (log.status == OnCallDutyPolicyStatus::ExecutionCompleted
                && log.acknowledged_at.is_none());
        let uid_lower = user_id.to_lowercase();

        // 1. Write the person's acknowledgement line first so the record's feed tells who
        //    acknowledged the page before saying the policy stopped paging, matching Node — and
        //    before `UserOnCallLogTimeline` is marked Acknowledged so web acknowledgements do not
        //    falsely claim a notification channel (while keypad calls already marked their call
        //    timeline Acknowledged before calling here).
        if should_complete_run {
            self.oncall_store
                .add_execution_log_timeline(ExecutionLogTimelineRecord {
                    id: Uuid::new_v4().to_string(),
                    execution_log_id: log.id.clone(),
                    project_id: log.project_id.clone(),
                    on_call_duty_policy_id: log.on_call_duty_policy_id.clone(),
                    escalation_rule_id: log.last_executed_escalation_rule_id.clone(),
                    escalation_rule_order: Some(log.last_executed_escalation_rule_order),
                    alerted_user_id: Some(uid_lower.clone()),
                    team_id: None,
                    schedule_id: None,
                    overrided_by_user_id: None,
                    status: "Successfully Acknowledged".to_string(),
                    status_message: "Page acknowledged.".to_string(),
                    is_skipped: false,
                    created_at: now,
                })
                .await?;
        }

        // 2. Mark the user's open pages and notification timelines as completed/acknowledged.
        let user_logs = self
            .oncall_store
            .list_user_on_call_logs(&log.project_id)
            .await?;
        for mut ul in user_logs {
            let same_run = ul.execution_log_id.eq_ignore_ascii_case(&log.id);
            let merged_same_record = !log.is_test_page
                && ul.status == UserNotificationExecutionStatus::AlreadyPaged
                && ul.record_kind == log.record_kind
                && ul.record_id.eq_ignore_ascii_case(&log.record_id);
            if (same_run || merged_same_record) && ul.user_id.eq_ignore_ascii_case(user_id) {
                ul.status = UserNotificationExecutionStatus::Completed;
                ul.status_message = None;
                ul.acknowledged_at = Some(now);
                ul.updated_at = now;
                self.oncall_store.upsert_user_on_call_log(ul).await?;
            }
        }

        let timelines = self
            .oncall_store
            .list_user_on_call_log_timelines(&log.project_id)
            .await?;
        for mut tl in timelines {
            if tl.execution_log_id.eq_ignore_ascii_case(&log.id)
                && tl.user_id.eq_ignore_ascii_case(user_id)
                && !tl.is_observer
            {
                tl.status = "Acknowledged".to_string();
                tl.acknowledged_at = Some(now);
                self.oncall_store
                    .upsert_user_on_call_log_timeline(tl)
                    .await?;
            }
        }

        // 3. Complete the execution log AFTER the acknowledgement entry so the feed shows the
        //    person acknowledging first, then "stopped paging because the <record> is
        //    acknowledged or resolved." matching Node (#15932).
        if should_complete_run {
            let record_noun = if log.is_test_page {
                None
            } else {
                match log.record_kind {
                    TriggeredRecordKind::Incident => Some("incident"),
                    TriggeredRecordKind::Alert => Some("alert"),
                    TriggeredRecordKind::IncidentEpisode => Some("incident episode"),
                    TriggeredRecordKind::AlertEpisode => Some("alert episode"),
                    TriggeredRecordKind::TestPage => None,
                }
            };
            let status_message = match record_noun {
                Some(noun) => run_record_handled_message(noun),
                None => {
                    let display_name = self
                        .oncall_store
                        .resolve_user_display_names(
                            &log.project_id,
                            std::slice::from_ref(&uid_lower),
                        )
                        .await
                        .ok()
                        .and_then(|mut map| map.remove(&uid_lower))
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or_else(|| uid_lower.clone());
                    format!("Acknowledged by {display_name}.")
                }
            };
            log.status = OnCallDutyPolicyStatus::ExecutionCompleted;
            log.acknowledged_by_user_id = Some(uid_lower);
            log.acknowledged_at = Some(now);
            log.status_message = status_message;
            self.oncall_store.upsert_execution_log(log.clone()).await?;
        }

        // Acknowledge the underlying Incident/Alert/Episode (`#14415` Finding 6) AND arm the
        // acknowledgement timeout clock (`#14414` Finding 6) for non-test, non-observer runs.
        if !log.is_test_page && !log.is_observer_page {
            let _ = self
                .oncall_store
                .acknowledge_triggered_record(
                    &log.project_id,
                    log.record_kind,
                    &log.record_id,
                    user_id,
                    now,
                )
                .await;
            let _ = self
                .oncall_store
                .start_ack_timeout_on_page_acknowledged(&log.id, now)
                .await;
        }

        Ok(log)
    }

    /// Passes `user_id`'s page in a run on, as `OnCallPagePassOn.passOn` does, and says what
    /// came of it - or why it could not (`PassOnRefusal`).
    ///
    /// Only the person's own open pages in the run are passed on. A level picked to page
    /// (`target_rule_id`) that escalating cannot page is refused before anything changes.
    /// The run then moves on only when nobody else on the person's level is still paged and
    /// the run is still on that level: to the next level (or the one picked), to its first
    /// level again when the policy repeats, or to its end.
    pub async fn pass_on_execution(
        &self,
        execution_log_id: &str,
        user_id: &str,
        target_rule_id: Option<&str>,
    ) -> Result<PassOnOutcome, DomainError> {
        let now = self.clock.now();
        let uid = user_id.to_lowercase();
        let (mut log, open_logs) = match self.read_pass_on_state(execution_log_id, &uid).await? {
            Ok(state) => state,
            Err(refusal) => return Ok(PassOnOutcome::refused(Some(execution_log_id), refusal)),
        };
        let prediction = self.predict_pass_on(&log, &uid, false).await?;

        // The level picked: refused when escalating pages a level now and it is not one of
        // the levels it may page; the next level is no pick at all.
        let mut picked: Option<&str> = None;
        if let (Some(target), PassOnOutcomeKind::NextRulePaged) =
            (target_rule_id, prediction.outcome)
        {
            match prediction
                .level_choices
                .iter()
                .position(|choice| choice.escalation_rule_id.eq_ignore_ascii_case(target))
            {
                None => {
                    return Ok(PassOnOutcome::refused(
                        Some(&log.id),
                        PassOnRefusal::LevelNotAvailable,
                    ))
                }
                Some(0) => {}
                Some(_) => picked = Some(target),
            }
        }

        if !log.passed_on_user_ids.contains(&uid) {
            log.passed_on_user_ids.push(uid.clone());
            self.oncall_store.upsert_execution_log(log.clone()).await?;
        }
        self.oncall_store
            .add_execution_log_timeline(ExecutionLogTimelineRecord {
                id: Uuid::new_v4().to_string(),
                execution_log_id: log.id.clone(),
                project_id: log.project_id.clone(),
                on_call_duty_policy_id: log.on_call_duty_policy_id.clone(),
                escalation_rule_id: log.last_executed_escalation_rule_id.clone(),
                escalation_rule_order: Some(log.last_executed_escalation_rule_order),
                alerted_user_id: Some(uid.clone()),
                team_id: None,
                schedule_id: None,
                overrided_by_user_id: None,
                status: "Passed On".to_string(),
                status_message: PASSED_ON_STATUS_MESSAGE.to_string(),
                is_skipped: false,
                created_at: now,
            })
            .await?;
        for mut ul in open_logs {
            let ul_id = ul.id.clone();
            ul.status = UserNotificationExecutionStatus::PassedOn;
            ul.status_message = Some(PASSED_ON_STATUS_MESSAGE.to_string());
            ul.updated_at = now;
            self.oncall_store
                .upsert_user_on_call_log(ul.clone())
                .await?;
            // Atomically mark pending notification timeline items as "Passed On" (`PASS_ON_MOVES_ON_FROM`
            // in Node's `OnCallNotificationStatus.ts`: never overwrites "Acknowledged" or "Skipped", #13929).
            self.oncall_store
                .transition_user_on_call_log_timelines_status(
                    &ul_id,
                    &["Sending", "Sent", "Error", "Not Answered"],
                    "Passed On",
                    PASSED_ON_STATUS_MESSAGE,
                )
                .await?;
            self.promote_merged_pages_of(&log.project_id, &ul.id)
                .await?;
        }

        // Carried out as `OnCallPagePassOn.carryOut`: the run waits for whoever is still on
        // its level, goes on as it is when it moved past the person's, and otherwise moves.
        let moves = match prediction.outcome {
            PassOnOutcomeKind::OthersStillPaged | PassOnOutcomeKind::AlreadyEscalated => false,
            _ => log.status.is_paging(),
        };
        let mut final_result = PassOnResult {
            is_preview: false,
            level_choices: Vec::new(),
            ..prediction
        };
        let mut advance = None;
        if moves {
            let moved = timing::run_as_scheduled_send(
                ScheduledSendMoment {
                    due_at: now,
                    schedule: SendSchedule::Escalation,
                },
                self.advance_execution(&log.id, picked, true),
            )
            .await?;
            let after_log = self.oncall_store.get_execution_log(&log.id).await?;
            let rules = self
                .oncall_store
                .list_escalation_rules(&log.on_call_duty_policy_id)
                .await?;
            final_result.rule_count = rules.len();
            final_result.outcome = if !moved.status.is_paging() {
                PassOnOutcomeKind::PagingStopped
            } else if !moved.claimed {
                PassOnOutcomeKind::AlreadyEscalated
            } else if after_log
                .as_ref()
                .is_some_and(|after| after.executed_policy_repeats > log.executed_policy_repeats)
            {
                PassOnOutcomeKind::PolicyStartedAgain
            } else {
                PassOnOutcomeKind::NextRulePaged
            };
            let active_rule_id = moved.executed_rule_id.as_deref().or_else(|| {
                after_log
                    .as_ref()
                    .and_then(|a| a.last_executed_escalation_rule_id.as_deref())
            });
            final_result.rule = active_rule_id
                .and_then(|rid| rules.iter().find(|r| r.id.eq_ignore_ascii_case(rid)))
                .map(|r| PassOnRuleInfo {
                    order: r.order,
                    name: r.name.clone(),
                });
            if !moved.paged_user_ids.is_empty() {
                let name_map = self
                    .oncall_store
                    .resolve_user_display_names(&log.project_id, &moved.paged_user_ids)
                    .await
                    .unwrap_or_default();
                let mut paged_names: Vec<String> = moved
                    .paged_user_ids
                    .iter()
                    .filter_map(|u| name_map.get(&u.to_lowercase()).cloned())
                    .collect();
                paged_names.sort();
                paged_names.dedup();
                final_result.paged_names = paged_names;
            }
            advance = Some(moved);
        }
        let sentence = pass_on_result_sentence(&final_result);
        Ok(PassOnOutcome {
            execution_log_id: Some(log.id),
            passed_on: true,
            result: Some(final_result),
            refusal: None,
            sentence: Some(sentence),
            advance,
        })
    }

    /// What passing `user_id`'s page in a run on would do, changing nothing
    /// (`OnCallPagePassOn.getPreview`); `None` when there is nothing of theirs to pass on.
    pub async fn pass_on_preview(
        &self,
        execution_log_id: &str,
        user_id: &str,
    ) -> Result<Option<PassOnResult>, DomainError> {
        let uid = user_id.to_lowercase();
        match self.read_pass_on_state(execution_log_id, &uid).await? {
            Ok((log, _)) => Ok(Some(self.predict_pass_on(&log, &uid, true).await?)),
            Err(_) => Ok(None),
        }
    }

    /// Preview of passing on a page that preserves the exact [`PassOnRefusal`] when refused
    /// (used by the HTML `pass-on-page` renderer, `#13876`).
    pub async fn pass_on_preview_outcome(
        &self,
        execution_log_id: &str,
        user_id: &str,
    ) -> Result<PassOnOutcome, DomainError> {
        let uid = user_id.to_lowercase();
        match self.read_pass_on_state(execution_log_id, &uid).await? {
            Ok((log, _)) => {
                let result = self.predict_pass_on(&log, &uid, true).await?;
                let sentence = pass_on_result_sentence(&result);
                Ok(PassOnOutcome {
                    execution_log_id: Some(log.id),
                    passed_on: false,
                    result: Some(result),
                    refusal: None,
                    sentence: Some(sentence),
                    advance: None,
                })
            }
            Err(refusal) => Ok(PassOnOutcome::refused(Some(execution_log_id), refusal)),
        }
    }

    /// The run and the person's open pages in it, or why there is nothing to pass on
    /// (`OnCallPagePassOn.readState`).
    pub(super) async fn read_pass_on_state(
        &self,
        execution_log_id: &str,
        uid: &str,
    ) -> Result<Result<(ExecutionLogRecord, Vec<UserOnCallLogRecord>), PassOnRefusal>, DomainError>
    {
        let Some(log) = self
            .oncall_store
            .get_execution_log(execution_log_id)
            .await?
        else {
            return Ok(Err(PassOnRefusal::NotPaged));
        };
        // A test page is acknowledged, never escalated.
        if log.is_test_page {
            return Ok(Err(PassOnRefusal::PageOver));
        }
        let logs: Vec<UserOnCallLogRecord> = self
            .oncall_store
            .list_user_on_call_logs(&log.project_id)
            .await?
            .into_iter()
            .filter(|ul| {
                ul.execution_log_id.eq_ignore_ascii_case(&log.id)
                    && ul.user_id.eq_ignore_ascii_case(uid)
            })
            .collect();
        if logs.is_empty() {
            return Ok(Err(PassOnRefusal::NotPaged));
        }
        // Somebody took it. Node reads the record's own state too, which the engine does not
        // hold; the run is taken once anybody acknowledges it.
        if log.acknowledged_at.is_some() || logs.iter().any(|ul| ul.acknowledged_at.is_some()) {
            return Ok(Err(PassOnRefusal::RecordAcknowledged));
        }
        let (open_logs, closed_logs): (Vec<_>, Vec<_>) = logs.into_iter().partition(|ul| {
            !matches!(
                ul.status,
                UserNotificationExecutionStatus::PassedOn | UserNotificationExecutionStatus::Error
            )
        });
        if open_logs.is_empty() {
            let passed_on = closed_logs
                .iter()
                .any(|ul| ul.status == UserNotificationExecutionStatus::PassedOn);
            return Ok(Err(if passed_on {
                PassOnRefusal::AlreadyPassedOn
            } else {
                PassOnRefusal::PageOver
            }));
        }
        // A run that stopped paging, with none of their notifications still going out.
        if !log.status.is_paging() && !open_logs.iter().any(|ul| ul.status.is_sending()) {
            return Ok(Err(PassOnRefusal::PageOver));
        }
        Ok(Ok((log, open_logs)))
    }

    /// What passing the person's page on comes to as things stand, with their page counted
    /// as passed on (`OnCallPagePassOn.predict`).
    pub(super) async fn predict_pass_on(
        &self,
        log: &ExecutionLogRecord,
        uid: &str,
        is_preview: bool,
    ) -> Result<PassOnResult, DomainError> {
        let mut result = PassOnResult {
            outcome: PassOnOutcomeKind::PagingStopped,
            is_preview,
            ..PassOnResult::default()
        };
        if !log.status.is_paging() {
            return Ok(result);
        }
        let rules = self
            .oncall_store
            .list_escalation_rules(&log.on_call_duty_policy_id)
            .await?;
        let policy = if log.on_call_duty_policy_id.trim().is_empty() {
            None
        } else {
            self.oncall_store
                .get_policy(&log.on_call_duty_policy_id)
                .await?
        };
        result.policy_name = policy.as_ref().map(|p| p.name.clone()).unwrap_or_default();
        result.rule_count = rules.len();
        result.is_direct_page = log.on_call_duty_policy_id.trim().is_empty() || rules.is_empty();
        let lines = self
            .oncall_store
            .list_execution_log_timelines(&log.id)
            .await?;
        let mut passed_on: HashSet<String> = lines
            .iter()
            .filter(|line| line.status == "Passed On")
            .filter_map(|line| line.alerted_user_id.as_deref())
            .map(str::to_lowercase)
            .collect();
        passed_on.insert(uid.to_string());
        let current = log
            .last_executed_escalation_rule_id
            .as_deref()
            .unwrap_or_default();
        // The lines of the level the run is on that say who is still on the page.
        let on_level: Vec<(&str, &str)> = lines
            .iter()
            .filter(|line| {
                line.escalation_rule_id
                    .as_deref()
                    .is_some_and(|rule| rule.eq_ignore_ascii_case(current))
            })
            .filter_map(|line| Some((line.alerted_user_id.as_deref()?, line.status.as_str())))
            .collect();
        // Not paged by the level the run is on: the run has moved past the person's level.
        if !on_level.iter().any(|(user, status)| {
            user.eq_ignore_ascii_case(uid) && (is_still_on_page(status) || *status == "Passed On")
        }) {
            result.outcome = PassOnOutcomeKind::AlreadyEscalated;
            result.rule = rules
                .iter()
                .find(|r| r.id.eq_ignore_ascii_case(current))
                .map(|r| PassOnRuleInfo {
                    order: r.order,
                    name: r.name.clone(),
                });
            return Ok(result);
        }
        let still_ids: Vec<String> = on_level
            .iter()
            .filter(|(user, status)| {
                is_still_on_page(status) && !passed_on.contains(&user.to_lowercase())
            })
            .map(|(user, _)| (*user).to_lowercase())
            .collect();
        if !still_ids.is_empty() {
            result.outcome = PassOnOutcomeKind::OthersStillPaged;
            let name_map = self
                .oncall_store
                .resolve_user_display_names(&log.project_id, &still_ids)
                .await
                .unwrap_or_default();
            let mut names: Vec<String> = still_ids
                .iter()
                .filter_map(|u| name_map.get(u).cloned())
                .collect();
            names.sort();
            names.dedup();
            result.still_paged_names = names;
            let later = next_rules_after(
                &rules,
                log.last_executed_escalation_rule_order,
                log.last_executed_escalation_rule_id.as_deref(),
            );
            result.next_rule = later.first().map(|r| PassOnRuleInfo {
                order: r.order,
                name: r.name.clone(),
            });
            if log.execute_next_escalation_rule_in_minutes > 0 {
                if let Some(last_at) = log.last_escalation_rule_executed_at {
                    result.next_step_at = Some(
                        last_at + Duration::minutes(log.execute_next_escalation_rule_in_minutes),
                    );
                }
            }
            return Ok(result);
        }
        let later = next_rules_after(
            &rules,
            log.last_executed_escalation_rule_order,
            log.last_executed_escalation_rule_id.as_deref(),
        );
        if !later.is_empty() {
            result.outcome = PassOnOutcomeKind::NextRulePaged;
            result.rule = later.first().map(|r| PassOnRuleInfo {
                order: r.order,
                name: r.name.clone(),
            });
            result.level_choices = later
                .into_iter()
                .map(|rule| PassOnLevelChoice {
                    escalation_rule_id: rule.id,
                    order: rule.order,
                    name: rule.name,
                })
                .collect();
            return Ok(result);
        }
        let policy = self
            .oncall_store
            .get_policy(&log.on_call_duty_policy_id)
            .await?;
        if policy.is_some_and(|policy| may_repeat(&policy, log)) {
            result.outcome = PassOnOutcomeKind::PolicyStartedAgain;
            result.rule = rules.first().map(|r| PassOnRuleInfo {
                order: r.order,
                name: r.name.clone(),
            });
        }
        Ok(result)
    }

    /// Ends a primary `UserOnCallLog` as `Completed` (unacknowledged) and promotes any
    /// `AlreadyPaged` merged pages waiting on it to active paging!
    pub async fn complete_primary_page_unacknowledged(
        &self,
        project_id: &str,
        primary_user_on_call_log_id: &str,
    ) -> Result<Vec<String>, DomainError> {
        let now = self.clock.now();
        let mut primary = self
            .oncall_store
            .get_user_on_call_log(primary_user_on_call_log_id)
            .await?
            .ok_or_else(|| DomainError::NotFound("User on-call log not found.".to_string()))?;
        primary.status = UserNotificationExecutionStatus::Completed;
        primary.status_message = None;
        primary.updated_at = now;
        self.oncall_store
            .upsert_user_on_call_log(primary.clone())
            .await?;
        self.promote_merged_pages_of(project_id, &primary.id).await
    }

    /// Promotes any `AlreadyPaged` logs merged into `primary_log_id` into active paging.
    pub(super) async fn promote_merged_pages_of(
        &self,
        project_id: &str,
        primary_log_id: &str,
    ) -> Result<Vec<String>, DomainError> {
        let now = self.clock.now();
        let all = self.oncall_store.list_user_on_call_logs(project_id).await?;
        let mut promoted = Vec::new();
        for mut ul in all {
            if ul.status == UserNotificationExecutionStatus::AlreadyPaged
                && ul
                    .merged_into_user_on_call_log_id
                    .as_deref()
                    .is_some_and(|p| p.eq_ignore_ascii_case(primary_log_id))
            {
                ul.status = UserNotificationExecutionStatus::Executing;
                ul.status_message = None;
                ul.merged_into_user_on_call_log_id = None;
                ul.updated_at = now;
                self.oncall_store
                    .upsert_user_on_call_log(ul.clone())
                    .await?;

                let _ = self
                    .dispatcher
                    .dispatch_page(
                        project_id,
                        &ul.execution_log_id,
                        &ul.user_id,
                        &format!(
                            "Promoted On-Call Page for {} {}",
                            ul.record_kind.as_slug(),
                            ul.record_id
                        ),
                    )
                    .await?;
                promoted.push(ul.id);
            }
        }
        Ok(promoted)
    }

    /// Marks open observer pages as `seen` for `(project_id, record_kind, record_id, user_id)`
    /// (`OnCallObserverPageSeen`).
    ///
    /// Strictly filters to runs with `is_observer_page == true` so responder pages are never
    /// affected, stops the observer's notifications, and explicitly NEVER acknowledges the
    /// underlying record!
    pub async fn mark_observer_seen(
        &self,
        project_id: &str,
        record_kind: TriggeredRecordKind,
        record_id: &str,
        user_id: &str,
    ) -> Result<SeenOutcome, DomainError> {
        let now = self.clock.now();
        let uid = user_id.to_lowercase();
        let rid = record_id.to_lowercase();
        let profiles = self
            .oncall_store
            .resolve_user_profiles(project_id, std::slice::from_ref(&uid))
            .await
            .unwrap_or_default();
        let who = profiles
            .get(&uid)
            .map(|p| {
                let n = p.name.as_deref().unwrap_or("").trim();
                let e = p.email.as_deref().unwrap_or("").trim();
                if !n.is_empty() && !e.is_empty() {
                    format!("{n} ({e})")
                } else if !n.is_empty() {
                    n.to_string()
                } else if !e.is_empty() {
                    e.to_string()
                } else {
                    "somebody".to_string()
                }
            })
            .unwrap_or_else(|| "somebody".to_string());
        let kind_noun = match record_kind {
            TriggeredRecordKind::Incident => "incident",
            TriggeredRecordKind::Alert => "alert",
            TriggeredRecordKind::IncidentEpisode => "incident episode",
            TriggeredRecordKind::AlertEpisode => "alert episode",
            TriggeredRecordKind::TestPage => "test page",
        };
        let seen_msg = format!(
            "Seen by {who}, paged as an observer. The {kind_noun} is not acknowledged by this."
        );

        let logs = self.oncall_store.list_user_on_call_logs(project_id).await?;
        let mut seen_run_ids: HashSet<String> = HashSet::new();
        for mut ul in logs {
            if ul.record_kind != record_kind
                || !ul.record_id.eq_ignore_ascii_case(&rid)
                || !ul.user_id.eq_ignore_ascii_case(&uid)
                || ul.seen_at.is_some()
            {
                continue;
            }
            let Some(mut run) = self
                .oncall_store
                .get_execution_log(&ul.execution_log_id)
                .await?
            else {
                continue;
            };
            if !run.is_observer_page || !run.status.is_paging() {
                continue;
            }
            ul.seen_at = Some(now);
            ul.status = UserNotificationExecutionStatus::Completed;
            ul.status_message = Some(seen_msg.clone());
            ul.updated_at = now;
            self.oncall_store.upsert_user_on_call_log(ul).await?;

            if seen_run_ids.insert(run.id.to_lowercase()) {
                run.status = OnCallDutyPolicyStatus::ExecutionCompleted;
                run.status_message = seen_msg.clone();
                // Observer "Mark as seen" NEVER sets acknowledged_at / acknowledged_by_user_id.
                self.oncall_store.upsert_execution_log(run).await?;
            }
        }
        Ok(SeenOutcome {
            seen: seen_run_ids.len(),
            record_kind,
            record_id: rid,
            user_id: uid,
            seen_at: now,
            acknowledged_record: false,
        })
    }
}

/// The person's open page about the run's record from another run, the first written
/// (`OnCallPageMerge.findCovers`): the page a page of theirs in `run` is merged into. Never one
/// of the run's own pages.
pub(crate) fn open_page_about_run_record<'a>(
    run: &ExecutionLogRecord,
    user_id: &str,
    pages: &'a [UserOnCallLogRecord],
) -> Option<&'a UserOnCallLogRecord> {
    pages
        .iter()
        .filter(|page| {
            !page.execution_log_id.eq_ignore_ascii_case(&run.id)
                && page.user_id.eq_ignore_ascii_case(user_id)
                && page.record_kind == run.record_kind
                && page.record_id.eq_ignore_ascii_case(&run.record_id)
                && matches!(
                    page.status,
                    UserNotificationExecutionStatus::Scheduled
                        | UserNotificationExecutionStatus::Started
                        | UserNotificationExecutionStatus::Executing
                )
        })
        .min_by_key(|page| page.created_at)
}

/// Resolves direct user / team member override at `now`.
pub(super) fn resolve_direct_user_override(
    user_id: &str,
    overrides: &[UserOverrideRecord],
    policy_id: &str,
    now: DateTime<Utc>,
) -> Option<String> {
    let best = overrides
        .iter()
        .filter(|ov| {
            ov.ends_at > ov.starts_at
                && ov.applies_to_policy(Some(policy_id))
                && ov.override_user_id.eq_ignore_ascii_case(user_id)
                && ov.starts_at <= now
                && now < ov.ends_at
        })
        .min_by_key(|ov| (ov.precedence(), ov.starts_at));

    match best {
        None => Some(user_id.to_lowercase()),
        Some(ov) if ov.is_skip() => None,
        Some(ov) => ov
            .route_alerts_to_user_id
            .as_ref()
            .map(|u| u.to_lowercase()),
    }
}

/// Whether a run line says its person was reached and may still take the page
/// (`STILL_ON_THE_PAGE_LINE_STATUSES`, `OnCallPagePassOn.ts`).
pub(super) fn is_still_on_page(status: &str) -> bool {
    matches!(
        status,
        "Started" | "Executing" | "Notification Sent" | "Already Paged"
    )
}

/// Whether a run's policy starts again once the run has gone through every level: what its
/// Repeat Policy says - and never for a test page, which walks the levels once
/// (`OnCallEscalationAdvance.getRepeatsAllowed`).
pub(super) fn may_repeat(policy: &OnCallPolicyRecord, log: &ExecutionLogRecord) -> bool {
    !log.is_test_page
        && policy.repeat_policy_if_no_one_acknowledges
        && log.executed_policy_repeats < policy.repeat_policy_if_no_one_acknowledges_no_of_times
}

/// Whether a level names anybody to page: a person, a team or a schedule
/// (`getOnCallEmptyLevelTimelineMessage`'s `namesAnybody`).
pub(super) fn names_anybody(rule: &EscalationRuleRecord) -> bool {
    !(rule.user_ids.is_empty()
        && rule.team_ids.is_empty()
        && rule.schedule_ids.is_empty()
        && rule.next_in_rotation_schedule_ids.is_empty())
}

/// An advance that did not move the run: where it stands.
pub(super) fn unclaimed(log: ExecutionLogRecord) -> AdvanceOutcome {
    AdvanceOutcome {
        execution_log_id: log.id,
        claimed: false,
        status: log.status,
        executed_rule_id: log.last_executed_escalation_rule_id,
        paged_user_ids: Vec::new(),
        merged_user_ids: Vec::new(),
        skipped_rule_ids: Vec::new(),
        wait_until: log.wait_until,
    }
}

/// The wait, in whole minutes from `started_at`, that runs out at `until` or at the first whole
/// minute after it (`getOnCallEscalationWaitInMinutesUntil`); none for a moment past.
pub(super) fn whole_minutes_until(started_at: DateTime<Utc>, until: DateTime<Utc>) -> i64 {
    let millis = (until - started_at).num_milliseconds().max(0);
    millis / 60_000 + i64::from(millis % 60_000 > 0)
}

/// The levels after a run's place, first to last (`getOnCallRunLaterLevels`): the ones that
/// come after its level in the policy's order now - wherever that level was moved to - or,
/// its level deleted, the ones at its recorded place and later; all of them before it
/// started any. `sorted_rules` are in order, by place then id.
pub(super) fn next_rules_after(
    sorted_rules: &[EscalationRuleRecord],
    last_order: i32,
    last_rule_id: Option<&str>,
) -> Vec<EscalationRuleRecord> {
    match last_rule_id.and_then(|id| {
        sorted_rules
            .iter()
            .position(|r| r.id.eq_ignore_ascii_case(id))
    }) {
        Some(pos) => sorted_rules[pos + 1..].to_vec(),
        None => sorted_rules
            .iter()
            .filter(|r| r.order >= last_order)
            .cloned()
            .collect(),
    }
}
