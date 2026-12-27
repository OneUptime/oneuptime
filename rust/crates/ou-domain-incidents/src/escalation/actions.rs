use super::*;
use crate::paging_feed::run_text::{run_record_handled_message, run_record_resolved_message};
use crate::policy_runs::page_endings::{
    acknowledged_by_message, answered_reason, page_answered_message, page_ended_message,
    record_deleted_message, seen_by_observer_message, test_page_acknowledged_message,
};
use ou_cache::CacheBackend;
use ou_i18n::ServerTranslator;

/// What somebody is told whose page is over, while its record could not be acknowledged.
pub(crate) const RECORD_LEFT_OPEN_MESSAGE: &str = "Your page has ended, but what it is about could not be acknowledged and is still open. Please acknowledge it again.";

/// What came of somebody answering their page.
#[derive(Debug, Clone)]
pub(crate) struct AnsweredPage {
    /// The page's run, as it is now.
    pub run: ExecutionLogRecord,
    /// The page is over, but its record could not be acknowledged: it is still open.
    pub is_record_left_open: bool,
    /// What the record was before. None, when the answer acknowledged it.
    pub taken_before: Option<TakenBefore>,
}

impl AnsweredPage {
    const fn over(run: ExecutionLogRecord) -> Self {
        Self {
            run,
            is_record_left_open: false,
            taken_before: None,
        }
    }
}

/// What had become of the record a page is about before the page was answered: the answer ends the
/// page, and is no acknowledgement of the record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum TakenBefore {
    /// Somebody else acknowledged it: who, where that is known.
    Acknowledged {
        by: Option<String>,
    },
    Resolved,
    Deleted,
}

impl TakenBefore {
    /// Whether `run` is over with it, answered or not.
    fn ends(&self, run: &ExecutionLogRecord) -> bool {
        !matches!(self, Self::Acknowledged { .. }) || !run.ends_only_by_answer()
    }

    /// What `run`, which is over with it, says.
    fn ending_of(&self, run: &ExecutionLogRecord) -> String {
        let noun = run.record_kind.noun();
        match self {
            Self::Deleted => record_deleted_message(noun),
            Self::Resolved if run.ends_only_by_answer() => run_record_resolved_message(noun),
            Self::Acknowledged { .. } | Self::Resolved => run_record_handled_message(noun),
        }
    }

    /// What whoever answered their page about a record of `kind` is told, in the language of
    /// `words`: "Your page is answered. Ana Lopez acknowledged this incident already."
    pub(crate) fn told(&self, words: &ServerTranslator, kind: TriggeredRecordKind) -> String {
        let noun = kind.noun();
        let taken = match self {
            Self::Acknowledged { by: Some(name) } => words.translate_template(
                &format!("{{{{name}}}} acknowledged this {noun} already."),
                &[("name", name)],
            ),
            Self::Acknowledged { by: None } => {
                words.translate_text("Somebody acknowledged it already.")
            }
            Self::Resolved => words.translate_text(&format!("This {noun} is resolved already.")),
            Self::Deleted => words.translate_text("What you were paged about was deleted."),
        };
        let answered = words.translate_text("Your page is answered.");
        format!("{answered} {taken}")
    }
}

/// Somebody's answer to a page of theirs.
struct Answer<'a> {
    user_id: &'a str,
    /// Them, by name and email address.
    who: String,
    at: DateTime<Utc>,
    /// The message they answered it from; none, when they did so in the Dashboard or a chat.
    from: Option<&'a UserOnCallLogTimelineRecord>,
    /// What the page's record was before it.
    taken_before: Option<TakenBefore>,
}

impl Answer<'_> {
    /// Whether it answers `page`: the one its message is of. Where the message is of another run,
    /// or there is none, each page of the run is answered.
    fn is_of(&self, page: &UserOnCallLogRecord) -> bool {
        self.from
            .filter(|message| {
                message
                    .execution_log_id
                    .eq_ignore_ascii_case(&page.execution_log_id)
            })
            .is_none_or(|message| message.user_on_call_log_id.eq_ignore_ascii_case(&page.id))
    }

    /// What `run` says of it, and the page and the line it answers.
    fn message(&self, run: &ExecutionLogRecord) -> String {
        if run.is_test_page {
            let from = self
                .from
                .map(|message| (message.channel.as_str(), self.at - message.created_at));
            return test_page_acknowledged_message(&self.who, from);
        }
        if self.taken_before.is_some() {
            page_answered_message(&self.who)
        } else {
            acknowledged_by_message(run.record_kind, &self.who)
        }
    }

    /// Whether `run` is over with its record, and not with this.
    fn comes_after_end_of(&self, run: &ExecutionLogRecord) -> bool {
        self.taken_before
            .as_ref()
            .is_some_and(|taken| taken.ends(run))
    }
}

/// How long to wait before each further try of what follows an answered page: a database that
/// restarts, or two changes of a record that lock each other, are over soon.
const AGAIN_AFTER: [std::time::Duration; 2] = [
    std::time::Duration::from_millis(250),
    std::time::Duration::from_secs(1),
];

/// Runs `work` until it succeeds, as often as [`AGAIN_AFTER`] says.
async fn try_again<T, F>(work: impl Fn() -> F) -> Result<T, DomainError>
where
    F: std::future::Future<Output = Result<T, DomainError>>,
{
    for wait in AGAIN_AFTER {
        match work().await {
            Err(error) if !matches!(error, DomainError::BadData(_)) => {
                tracing::warn!(%error, "What follows an answered page failed, and is tried again.");
                tokio::time::sleep(wait).await;
            }
            done => return done,
        }
    }
    work().await
}

impl EscalationEngine {
    /// [`Self::answer_page`], for whoever is only told that it went through, or why it did not.
    pub async fn acknowledge_execution(
        &self,
        execution_log_id: &str,
        user_id: &str,
    ) -> Result<ExecutionLogRecord, DomainError> {
        let answered = self.answer_page(execution_log_id, user_id, None).await?;
        if answered.is_record_left_open {
            return Err(DomainError::ServiceUnavailable(
                RECORD_LEFT_OPEN_MESSAGE.to_string(),
            ));
        }
        Ok(answered.run)
    }

    /// Answers `user_id`'s page in a run, whichever way they answered it: from `message`, by its
    /// link, a call's key, a push or a custom channel, or else in a chat or the Dashboard, which
    /// answers each page of theirs in the run (`acknowledgePage`). Their pages about the
    /// record that were merged into this one are answered with it, so each of those runs says who
    /// acknowledged it too. Then the record is acknowledged, credited to them. Where somebody was
    /// quicker, or the record is resolved, their page is answered, and nothing says that they
    /// acknowledged the record. An observer's answer only says that they have seen it, and nothing
    /// else moves. Answered again after a failure, it does what is left.
    pub(crate) async fn answer_page(
        &self,
        execution_log_id: &str,
        user_id: &str,
        message: Option<&UserOnCallLogTimelineRecord>,
    ) -> Result<AnsweredPage, DomainError> {
        let not_found = || DomainError::NotFound("Execution log not found.".to_string());
        let run = self
            .oncall_store
            .get_execution_log(execution_log_id)
            .await?
            .ok_or_else(not_found)?;
        let user_id = user_id.to_lowercase();
        if run.is_observer_page {
            self.mark_observer_seen(&run.project_id, run.record_kind, &run.record_id, &user_id)
                .await?;
            return self
                .oncall_store
                .get_execution_log(&run.id)
                .await?
                .map(AnsweredPage::over)
                .ok_or_else(not_found);
        }
        let now = self.clock.now();
        let pages = self
            .oncall_store
            .list_pages_of_person(&run, &user_id)
            .await?;
        let merged = self.runs_answered_with(&run, &pages).await?;
        let mut answer = Answer {
            user_id: &user_id,
            who: self.name_with_email(&user_id).await?,
            at: now,
            from: message,
            taken_before: self.taken_before(&run, &user_id).await?,
        };
        let run = self.answer_run(run, &pages, &answer).await?;
        let mut answered = vec![run.clone()];
        for other in merged {
            answered.push(self.answer_run(other, &pages, &answer).await?);
        }
        if run.is_test_page {
            return Ok(AnsweredPage::over(run));
        }
        // The runs above are over, and say who acknowledged them, before the record is: what
        // follows its acknowledgement ends every other run about it.
        let store = &self.oncall_store;
        let is_acknowledged_by_them = if answer.taken_before.is_some() {
            Ok(false)
        } else {
            try_again(|| {
                store.acknowledge_triggered_record(
                    &run.project_id,
                    run.record_kind,
                    &run.record_id,
                    &user_id,
                )
            })
            .await
        };
        match &is_acknowledged_by_them {
            Err(error) => {
                tracing::error!(run_id = %run.id, record_id = %run.record_id, %error, "A page was answered, but its record could not be acknowledged and is still open");
            }
            // Somebody was quicker while it was written.
            Ok(false) if answer.taken_before.is_none() => {
                answer.taken_before = self.taken_before(&run, &user_id).await?;
                self.correct_answer(&answered, &pages, &answer).await?;
            }
            Ok(_) => {}
        }
        for run_id in answered.iter().map(|run| &run.id) {
            let started =
                try_again(|| store.start_ack_timeout_on_page_acknowledged(run_id, now)).await;
            if let Err(error) = started {
                tracing::error!(%run_id, %error, "Could not start the acknowledgement timeout of an answered run");
            }
        }
        Ok(AnsweredPage {
            is_record_left_open: is_acknowledged_by_them.is_err(),
            taken_before: answer.taken_before,
            run,
        })
    }

    /// What somebody else had made of the record of `run` by now, of whose pages `user_id` answers
    /// theirs. None while it is open, and once they acknowledged it themselves. An observer's
    /// answer and that of a test page take nothing.
    pub(crate) async fn taken_before(
        &self,
        run: &ExecutionLogRecord,
        user_id: &str,
    ) -> Result<Option<TakenBefore>, DomainError> {
        if run.is_test_page || run.is_observer_page {
            return Ok(None);
        }
        Ok(match self.record_state_of(run).await? {
            RecordLifecycleState::Open => None,
            RecordLifecycleState::Resolved => Some(TakenBefore::Resolved),
            RecordLifecycleState::Deleted => Some(TakenBefore::Deleted),
            RecordLifecycleState::Acknowledged => {
                let who = self
                    .oncall_store
                    .read_acknowledger(&run.project_id, run.record_kind, &run.record_id)
                    .await?;
                match who {
                    Some(who) if who.eq_ignore_ascii_case(user_id) => None,
                    Some(who) => Some(TakenBefore::Acknowledged {
                        by: self.name_of(&who).await?,
                    }),
                    None => Some(TakenBefore::Acknowledged { by: None }),
                }
            }
        })
    }

    /// What has become of the record of `run`.
    async fn record_state_of(
        &self,
        run: &ExecutionLogRecord,
    ) -> Result<RecordLifecycleState, DomainError> {
        self.oncall_store
            .read_triggered_record_state(&run.project_id, run.record_kind, &run.record_id)
            .await
    }

    /// Writes `answer` once more on the pages, the lines and the runs it was written on before
    /// it was known that a colleague had taken the record.
    async fn correct_answer(
        &self,
        runs: &[ExecutionLogRecord],
        pages: &[UserOnCallLogRecord],
        answer: &Answer<'_>,
    ) -> Result<(), DomainError> {
        let Some(taken) = &answer.taken_before else {
            return Ok(());
        };
        for run in runs {
            let mut run = self.answer_run(run.clone(), pages, answer).await?;
            if taken.ends(&run) {
                run.acknowledged_by_user_id = None;
                run.acknowledged_at = None;
                run.status_message = taken.ending_of(&run);
            } else {
                run.status_message = answer.message(&run);
            }
            self.oncall_store
                .correct_answered_run(&run, answer.user_id)
                .await?;
        }
        Ok(())
    }

    /// The other runs about `run`'s record that an answer to it answers too: those whose page of
    /// the person was merged into an open one (`findMergedPagesToAnswer`). `pages` are the
    /// person's.
    async fn runs_answered_with(
        &self,
        run: &ExecutionLogRecord,
        pages: &[UserOnCallLogRecord],
    ) -> Result<Vec<ExecutionLogRecord>, DomainError> {
        let mut runs: Vec<ExecutionLogRecord> = Vec::new();
        for page in pages {
            let is_merged = !run.is_test_page
                && page.status == UserNotificationExecutionStatus::AlreadyPaged
                && page.record_kind == run.record_kind
                && page.record_id.eq_ignore_ascii_case(&run.record_id);
            let is_known = std::iter::once(run)
                .chain(&runs)
                .any(|known| known.id.eq_ignore_ascii_case(&page.execution_log_id));
            if is_merged && !is_known {
                let other = self
                    .oncall_store
                    .get_execution_log(&page.execution_log_id)
                    .await?;
                runs.extend(other.filter(|other| !other.is_observer_page));
            }
        }
        Ok(runs)
    }

    /// A person by name.
    async fn name_of(&self, user_id: &str) -> Result<Option<String>, DomainError> {
        let user_id = user_id.to_lowercase();
        let people = std::slice::from_ref(&user_id);
        let mut people = self.oncall_store.read_people(people).await?;
        Ok(people.remove(&user_id).and_then(|person| person.name))
    }

    /// A person by name and email address, as others read of them.
    async fn name_with_email(&self, user_id: &str) -> Result<String, DomainError> {
        let user_id = user_id.to_lowercase();
        let mut people = self
            .oncall_store
            .read_people(std::slice::from_ref(&user_id))
            .await?;
        let person = people.remove(&user_id).unwrap_or_default();
        Ok(person
            .with_email()
            .unwrap_or_else(|| "a member".to_string()))
    }

    /// Writes an answer to a page of the run on the run's line that paged the person, at the level
    /// that did, and on the page. Their other pages in the run are over with it, and so is the run,
    /// unless a colleague answered it before, or it is over with its record: what ends that ends the
    /// run, and says why.
    async fn answer_run(
        &self,
        mut log: ExecutionLogRecord,
        pages: &[UserOnCallLogRecord],
        answer: &Answer<'_>,
    ) -> Result<ExecutionLogRecord, DomainError> {
        let store = &self.oncall_store;
        let message = answer.message(&log);
        let of_run = |page: &&UserOnCallLogRecord| {
            page.execution_log_id.eq_ignore_ascii_case(&log.id) && page.acknowledged_at.is_none()
        };
        for page in pages.iter().filter(of_run) {
            let ended = if answer.is_of(page) {
                // The line comes first: the record's feed then tells who acknowledged the page
                // before it tells that the policy stopped paging (#15932).
                store
                    .answer_line_of_page(&page.id, &message, answer.at)
                    .await?;
                UserOnCallLogRecord {
                    status_message: Some(message.clone()),
                    acknowledged_at: Some(answer.at),
                    ..page.clone()
                }
            } else if page.status.is_sending() {
                UserOnCallLogRecord {
                    status_message: Some(over_with_answer_message(&log)),
                    ..page.clone()
                }
            } else {
                continue;
            };
            store
                .upsert_user_on_call_log(UserOnCallLogRecord {
                    status: UserNotificationExecutionStatus::Completed,
                    updated_at: answer.at,
                    ..ended
                })
                .await?;
        }

        let is_unanswered = !log.status.is_terminal()
            || (log.status == OnCallDutyPolicyStatus::ExecutionCompleted
                && log.acknowledged_at.is_none());
        if is_unanswered && !answer.comes_after_end_of(&log) {
            log.status = OnCallDutyPolicyStatus::ExecutionCompleted;
            log.acknowledged_by_user_id = Some(answer.user_id.to_string());
            log.acknowledged_at = Some(answer.at);
            log.status_message = message;
            store.upsert_execution_log(log.clone()).await?;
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
        self.pass_on_page(execution_log_id, user_id, target_rule_id, None)
            .await
    }

    /// [`Self::pass_on_execution`], from the message `message_id` of the page, when it was from one.
    pub(crate) async fn pass_on_page(
        &self,
        execution_log_id: &str,
        user_id: &str,
        target_rule_id: Option<&str>,
        message_id: Option<&str>,
    ) -> Result<PassOnOutcome, DomainError> {
        let now = self.clock.now();
        let uid = user_id.to_lowercase();
        let (log, open_logs) = match self.read_pass_on_state(execution_log_id, &uid).await? {
            Ok(state) => state,
            Err(refusal) => return self.refuse_pass_on(execution_log_id, refusal).await,
        };
        let foretold = self.predict_pass_on(&log, &uid, false).await?;
        if let (Some(picked), PassOnOutcomeKind::NextRulePaged) = (target_rule_id, foretold.outcome)
        {
            if place_of_pick(&foretold, picked).is_none() {
                return Ok(PassOnOutcome::refused(
                    Some(&log.id),
                    PassOnRefusal::LevelNotAvailable,
                ));
            }
        }

        // The lines that paged them say who passed the page on: the run is not written, which may
        // have ended or moved on since it was read.
        self.oncall_store
            .pass_pages_on(open_logs, message_id, now)
            .await?;
        // The page is passed on from here. What follows is done by the jobs of every minute when
        // it fails now, as are the pages that waited for this one: pressing again would be
        // refused (#17760).
        let run_id = log.id.clone();
        let carried_out = self.carry_out_pass_on(log, &uid, target_rule_id, now).await;
        let (result, advance) = carried_out.unwrap_or_else(|error| {
            tracing::error!(%run_id, %error, "Could not go on with an on-call run whose page was escalated; its next level is paged within a minute");
            let foretold = PassOnResult {
                level_choices: Vec::new(),
                ..foretold
            };
            (foretold, None)
        });
        Ok(PassOnOutcome {
            execution_log_id: Some(run_id),
            passed_on: true,
            result: Some(result),
            refusal: None,
            acknowledged_by_name: None,
            sentence: None,
            advance,
        })
    }

    /// Carries out what a page calls for that `uid` has passed on (`OnCallPagePassOn.carryOut`):
    /// the run waits for whoever is still on its level, goes on as it is when it moved past the
    /// person's, and otherwise moves, to the level `target_rule_id` when that is picked.
    async fn carry_out_pass_on(
        &self,
        log: ExecutionLogRecord,
        uid: &str,
        target_rule_id: Option<&str>,
        now: DateTime<Utc>,
    ) -> Result<(PassOnResult, Option<AdvanceOutcome>), DomainError> {
        // Whoever else is left on the level may have escalated in the same moment, or the run may
        // have moved on. Now that this answer is written, whoever comes last finds nobody left.
        let latest = self.oncall_store.get_execution_log(&log.id).await?;
        let log = latest
            .filter(|latest| latest.status.is_paging())
            .unwrap_or(log);
        let mut result = self.predict_pass_on(&log, uid, false).await?;
        // The next level is no pick at all.
        let picked =
            target_rule_id.filter(|picked| place_of_pick(&result, picked).is_some_and(|at| at > 0));
        result.level_choices = Vec::new();

        let mut advance = None;
        match result.outcome {
            PassOnOutcomeKind::OthersStillPaged | PassOnOutcomeKind::AlreadyEscalated => {}
            _ if !log.status.is_paging() => {}
            _ if result.is_direct_page => self.end_direct_page(&log).await?,
            _ => {
                advance = Some(
                    self.move_on_escalated(&log, picked, now, &mut result)
                        .await?,
                )
            }
        }
        Ok((result, advance))
    }

    /// Moves the run on from a level nobody is left on, as its wait running out would have, to
    /// the level `picked`, when one was, and puts in `result` what that came to
    /// (`OnCallPagePassOn.moveOn`).
    async fn move_on_escalated(
        &self,
        log: &ExecutionLogRecord,
        picked: Option<&str>,
        now: DateTime<Utc>,
        result: &mut PassOnResult,
    ) -> Result<AdvanceOutcome, DomainError> {
        let moved = timing::run_as_scheduled_send(
            ScheduledSendMoment {
                due_at: now,
                schedule: SendSchedule::Escalation,
            },
            self.advance_from(log, picked, None),
        )
        .await?;
        let after = self.oncall_store.get_execution_log(&log.id).await?;
        let rules = self
            .oncall_store
            .list_escalation_rules(&log.on_call_duty_policy_id)
            .await?;
        result.rule_count = rules.len();
        result.outcome = if !moved.status.is_paging() {
            PassOnOutcomeKind::PagingStopped
        } else if !moved.claimed {
            PassOnOutcomeKind::AlreadyEscalated
        } else if after
            .as_ref()
            .is_some_and(|after| after.executed_policy_repeats > log.executed_policy_repeats)
        {
            PassOnOutcomeKind::PolicyStartedAgain
        } else {
            PassOnOutcomeKind::NextRulePaged
        };
        // Whoever else moves it on may have claimed that and not written its new level yet.
        let is_on_new_level = |after: &&ExecutionLogRecord| {
            after.executed_policy_repeats != log.executed_policy_repeats
                || after.last_executed_escalation_rule_id != log.last_executed_escalation_rule_id
        };
        let level = match &moved.executed_rule_id {
            Some(paged) if moved.claimed => Some(paged),
            _ => after
                .as_ref()
                .filter(is_on_new_level)
                .and_then(|after| after.last_executed_escalation_rule_id.as_ref()),
        };
        result.rule = level.and_then(|level| rule_info(&rules, level));
        result.paged_names = self.names_of(&moved.paged_user_ids).await?;
        Ok(moved)
    }

    /// Ends a direct page that has nobody left on it, once, however many of its people escalate
    /// it at the same moment (`OnCallPagePassOn.endDirectPage`). One still paging whom it names
    /// goes on.
    async fn end_direct_page(&self, log: &ExecutionLogRecord) -> Result<(), DomainError> {
        if log.status != OnCallDutyPolicyStatus::Executing {
            return Ok(());
        }
        let (status, message) = self.ending_of(log).await?;
        let ended = ExecutionLogRecord {
            status,
            status_message: message.to_string(),
            ..log.clone()
        };
        self.oncall_store
            .write_run_progress(&ended, &log.place())
            .await?;
        Ok(())
    }

    /// People by name, in the alphabet: by their email address without one, and "Someone" who
    /// has neither (`OnCallPagePassOn.getPersonName`).
    async fn names_of(&self, user_ids: &[String]) -> Result<Vec<String>, DomainError> {
        if user_ids.is_empty() {
            return Ok(Vec::new());
        }
        let people = self.oncall_store.read_people(user_ids).await?;
        let ids: HashSet<String> = user_ids.iter().map(|id| id.to_lowercase()).collect();
        let mut names: Vec<String> = ids
            .iter()
            .map(|id| {
                people
                    .get(id)
                    .and_then(|person| person.name.clone())
                    .unwrap_or_else(|| "Someone".to_string())
            })
            .collect();
        names.sort();
        Ok(names)
    }

    /// Why a page was not escalated, and by whom its record is acknowledged when that is why:
    /// whoever answered a page of the run, or else moved the record to acknowledged, in the
    /// Dashboard or a chat (`readRecordAcknowledgerName`).
    async fn refuse_pass_on(
        &self,
        execution_log_id: &str,
        refusal: PassOnRefusal,
    ) -> Result<PassOnOutcome, DomainError> {
        let mut outcome = PassOnOutcome::refused(Some(execution_log_id), refusal);
        if refusal != PassOnRefusal::RecordAcknowledged {
            return Ok(outcome);
        }
        let store = &self.oncall_store;
        let Some(run) = store.get_execution_log(execution_log_id).await? else {
            return Ok(outcome);
        };
        let who = match &run.acknowledged_by_user_id {
            Some(who) => Some(who.clone()),
            None if run.ends_only_by_answer() => None,
            None => {
                store
                    .read_acknowledger(&run.project_id, run.record_kind, &run.record_id)
                    .await?
            }
        };
        if let Some(who) = who {
            outcome.acknowledged_by_name = self.name_of(&who).await?;
        }
        Ok(outcome)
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
            Ok((log, _)) => Ok(PassOnOutcome {
                result: Some(self.predict_pass_on(&log, &uid, true).await?),
                execution_log_id: Some(log.id),
                passed_on: false,
                refusal: None,
                acknowledged_by_name: None,
                sentence: None,
                advance: None,
            }),
            Err(refusal) => self.refuse_pass_on(execution_log_id, refusal).await,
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
        let mut logs = self.oncall_store.list_pages_of_person(&log, uid).await?;
        logs.retain(|page| page.execution_log_id.eq_ignore_ascii_case(&log.id));
        if logs.is_empty() {
            return Ok(Err(PassOnRefusal::NotPaged));
        }
        // Observers are told, not asked to take it.
        if log.is_observer_page {
            return Ok(Err(PassOnRefusal::ObserverPage));
        }
        // Somebody took it: answered the page, or took its record.
        let is_answered =
            log.acknowledged_at.is_some() || logs.iter().any(|ul| ul.acknowledged_at.is_some());
        let is_taken = is_answered || log.is_over_with(self.record_state_of(&log).await?);
        if is_taken {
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
        // A page sent to people directly has no policy behind it, and no level after it.
        let is_direct_page = log.on_call_duty_policy_id.trim().is_empty();
        let (policy, rules) = if is_direct_page {
            (None, Vec::new())
        } else {
            let policy_id = &log.on_call_duty_policy_id;
            (
                self.oncall_store.get_policy(policy_id).await?,
                self.oncall_store.list_escalation_rules(policy_id).await?,
            )
        };
        let mut result = PassOnResult {
            outcome: PassOnOutcomeKind::PagingStopped,
            is_preview,
            is_direct_page,
            policy_name: policy
                .as_ref()
                .map(|policy| policy.name.trim().to_string())
                .unwrap_or_default(),
            rule_count: rules.len(),
            ..PassOnResult::default()
        };
        if !log.status.is_paging() {
            return Ok(result);
        }
        let lines = self
            .oncall_store
            .list_execution_log_timelines(&log.id)
            .await?;
        let mut passed_on = passed_on_in(&lines);
        passed_on.insert(uid.to_string());
        let level = log.last_executed_escalation_rule_id.as_deref();
        let on_level = people_of_level(log, &lines);
        // Not paged by the level the run is on: the run has moved past the person's level. The line
        // that paged them says by now that they escalated.
        let is_paged_by_level = on_level.iter().any(|(user, status)| {
            user.eq_ignore_ascii_case(uid) && (is_still_on_page(status) || *status == "Passed On")
        });
        if !is_direct_page && !is_paged_by_level {
            result.outcome = PassOnOutcomeKind::AlreadyEscalated;
            result.rule = level.and_then(|level| rule_info(&rules, level));
            return Ok(result);
        }
        let mut still_paged = still_on_level(&on_level, &passed_on);
        let to_come = Box::pin(self.still_to_page(log, &rules, &lines, &passed_on));
        still_paged.extend(to_come.await?);
        let later = if is_direct_page {
            Vec::new()
        } else {
            next_rules_after(&rules, log.last_executed_escalation_rule_order, level)
        };
        if !still_paged.is_empty() {
            result.outcome = PassOnOutcomeKind::OthersStillPaged;
            result.still_paged_names = self.names_of(&still_paged).await?;
            result.next_rule = later.first().and_then(|next| rule_info(&rules, &next.id));
            let wait_in_minutes = log.execute_next_escalation_rule_in_minutes;
            if wait_in_minutes > 0 {
                result.next_step_at = log
                    .last_escalation_rule_executed_at
                    .map(|started_at| LevelWait::new(started_at, wait_in_minutes).ends_at());
            }
            return Ok(result);
        }
        if let Some(next) = later.first() {
            result.outcome = PassOnOutcomeKind::NextRulePaged;
            result.rule = rule_info(&rules, &next.id);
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
        if policy.is_some_and(|policy| may_repeat(&policy, log)) {
            result.outcome = PassOnOutcomeKind::PolicyStartedAgain;
            result.rule = rules.first().and_then(|first| rule_info(&rules, &first.id));
        }
        Ok(result)
    }

    /// Whom the level the run is on has still to page, while it is being paged or was cut short:
    /// nobody once it has been paged to its end. `lines` are the run's.
    async fn still_to_page(
        &self,
        log: &ExecutionLogRecord,
        rules: &[EscalationRuleRecord],
        lines: &[ExecutionLogTimelineRecord],
        passed_on: &HashSet<String>,
    ) -> Result<Vec<String>, DomainError> {
        let is_current = |rule_id: &str| {
            log.last_executed_escalation_rule_id
                .as_deref()
                .is_some_and(|current| current.eq_ignore_ascii_case(rule_id))
        };
        let current = rules.iter().find(|rule| is_current(&rule.id));
        let Some(level) = current.filter(|_| log.is_paging_a_level()) else {
            return Ok(Vec::new());
        };
        let has_line = |user_id: &str| {
            lines.iter().any(|line| {
                line.escalation_rule_id.as_deref().is_some_and(is_current)
                    && log
                        .last_escalation_rule_executed_at
                        .is_none_or(|started_at| line.created_at >= started_at)
                    && line
                        .alerted_user_id
                        .as_deref()
                        .is_some_and(|user| user.eq_ignore_ascii_case(user_id))
            })
        };
        let overrides: Vec<UserOverrideRecord> = self
            .oncall_store
            .list_overrides(&log.project_id)
            .await?
            .into_iter()
            .map(|stored| stored.record)
            .collect();
        let steps = self
            .resolve_targets(
                &log.project_id,
                Some(&log.on_call_duty_policy_id),
                NamedTargets::of_level(level, &[]),
                &overrides,
                self.clock.now(),
            )
            .await?
            .into_steps(passed_on);
        Ok(steps
            .into_iter()
            .filter_map(|step| match step {
                TargetStep::Page(person) => Some(person.user_id),
                TargetStep::Skip(_) => None,
            })
            .filter(|user_id| !has_line(user_id))
            .collect())
    }

    /// Moves a run on at once whose level everybody it reached has escalated. Whoever escalates
    /// last does that themselves, unless the database failed just then, or their level was still
    /// being paged and the others on it could not be reached.
    pub(crate) async fn leave_escalated_level(
        &self,
        execution_log_id: &str,
        cache: Option<&dyn CacheBackend>,
    ) -> Result<AdvanceOutcome, DomainError> {
        let log = self
            .oncall_store
            .get_execution_log(execution_log_id)
            .await?
            .ok_or_else(|| DomainError::NotFound("Execution log not found.".to_string()))?;
        let lines = self
            .oncall_store
            .list_execution_log_timelines(&log.id)
            .await?;
        let on_level = people_of_level(&log, &lines);
        let is_escalated = on_level.iter().any(|(_, status)| *status == "Passed On")
            && still_on_level(&on_level, &passed_on_in(&lines)).is_empty();
        if !is_escalated || log.is_paging_a_level() {
            return Ok(unclaimed(log));
        }
        self.advance_from(&log, None, cache).await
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
        let who = self.name_with_email(&uid).await?;
        let seen_msg = seen_by_observer_message(record_kind.noun(), &who);

        let logs = self
            .oncall_store
            .list_pages_of_person_about(project_id, record_kind, &rid, &uid)
            .await?;
        let mut seen_run_ids: HashSet<String> = HashSet::new();
        for mut ul in logs {
            if ul.seen_at.is_some() {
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
            self.oncall_store
                .answer_line_of_page(&ul.id, &seen_msg, now)
                .await?;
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

/// What a page that is over with an answer to another page of its run says.
fn over_with_answer_message(run: &ExecutionLogRecord) -> String {
    if run.is_test_page || run.ends_only_by_answer() {
        page_ended_message(answered_reason(run.page_again_number))
    } else {
        page_ended_message(&format!("{} is acknowledged", run.record_kind.noun()))
    }
}

/// The level `rule_id` of a policy's `rules`, as an answer about escalating names it.
fn rule_info(rules: &[EscalationRuleRecord], rule_id: &str) -> Option<PassOnRuleInfo> {
    let rule = rules
        .iter()
        .find(|rule| rule.id.eq_ignore_ascii_case(rule_id))?;
    Some(PassOnRuleInfo {
        order: rule.order,
        name: rule.name.clone(),
    })
}

/// Where the level `picked` stands among those that escalating may page now, if it does.
fn place_of_pick(foretold: &PassOnResult, picked: &str) -> Option<usize> {
    foretold
        .level_choices
        .iter()
        .position(|choice| choice.escalation_rule_id.eq_ignore_ascii_case(picked))
}

/// Who the lines of a run say has escalated its page.
fn passed_on_in(lines: &[ExecutionLogTimelineRecord]) -> HashSet<String> {
    lines
        .iter()
        .filter(|line| line.status == "Passed On")
        .filter_map(|line| line.alerted_user_id.as_deref())
        .map(str::to_lowercase)
        .collect()
}

/// The people of the level the run is on, each with what a line of the level says of them. A
/// direct page has no level, and a level deleted while it paged is gone from the run and from its
/// lines alike.
fn people_of_level<'a>(
    log: &ExecutionLogRecord,
    lines: &'a [ExecutionLogTimelineRecord],
) -> Vec<(&'a str, &'a str)> {
    let level = log.last_executed_escalation_rule_id.as_deref();
    lines
        .iter()
        .filter(|line| match (level, line.escalation_rule_id.as_deref()) {
            (Some(level), Some(rule)) => rule.eq_ignore_ascii_case(level),
            (None, None) => true,
            _ => false,
        })
        .filter_map(|line| Some((line.alerted_user_id.as_deref()?, line.status.as_str())))
        .collect()
}

/// Who of a level has a page they may still take: they have not escalated it.
fn still_on_level(on_level: &[(&str, &str)], passed_on: &HashSet<String>) -> Vec<String> {
    on_level
        .iter()
        .filter(|(user, status)| {
            is_still_on_page(status) && !passed_on.contains(&user.to_lowercase())
        })
        .map(|(user, _)| (*user).to_lowercase())
        .collect()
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

/// An advance that did not move the run: where it stands.
pub(super) fn unclaimed(log: ExecutionLogRecord) -> AdvanceOutcome {
    AdvanceOutcome {
        wait_until: log.waits_until(),
        execution_log_id: log.id,
        claimed: false,
        status: log.status,
        executed_rule_id: log.last_executed_escalation_rule_id,
        paged_user_ids: Vec::new(),
        merged_user_ids: Vec::new(),
        skipped_rule_ids: Vec::new(),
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
