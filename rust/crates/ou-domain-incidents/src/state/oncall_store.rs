//! Wave 4 storage trait (`OnCallStore`) and in-memory reference implementation.

#[cfg(any(test, feature = "testing"))]
#[path = "in_memory_oncall_store.rs"]
mod in_memory_oncall_store;

#[cfg(any(test, feature = "testing"))]
pub use in_memory_oncall_store::InMemoryOnCallStore;

use super::*;
use crate::escalation::TestedKind;
use crate::policy_runs::execute_pending::RecordLifecycleState;
use crate::readiness::ReadinessFacts;
use crate::schedule_math::ScheduleLayersState;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

// ============================================================================
// Wave 4 Storage Trait & In-Memory Reference Implementation
// ============================================================================

/// Storage trait backing all Wave 4 on-call engines and HTTP routes.
#[async_trait]
pub trait OnCallStore: Send + Sync + fmt::Debug {
    /// Loads a policy by UUID.
    async fn get_policy(&self, policy_id: &str) -> Result<Option<OnCallPolicyRecord>, DomainError>;
    /// Lists policies in `project_id`.
    async fn list_policies(&self, project_id: &str)
        -> Result<Vec<OnCallPolicyRecord>, DomainError>;
    /// Lists the policies of `project_id` that page anybody: an archived one pages nobody. A store
    /// that keeps no archived policies has no others.
    async fn list_policies_in_service(
        &self,
        project_id: &str,
    ) -> Result<Vec<OnCallPolicyRecord>, DomainError> {
        self.list_policies(project_id).await
    }
    /// Upserts a policy.
    async fn upsert_policy(&self, policy: OnCallPolicyRecord) -> Result<(), DomainError>;

    /// Lists escalation rules for `policy_id` (ordered dynamically by `(order, id)`).
    async fn list_escalation_rules(
        &self,
        policy_id: &str,
    ) -> Result<Vec<EscalationRuleRecord>, DomainError>;
    /// Lists all escalation rules of active (non-archived) policies in `project_id` in one read,
    /// ordered by `(order, id)`. Default implementation falls back to per-policy reads for
    /// in-memory and test stores.
    async fn list_project_escalation_rules(
        &self,
        project_id: &str,
    ) -> Result<Vec<EscalationRuleRecord>, DomainError> {
        let mut all = Vec::new();
        for policy in self.list_policies_in_service(project_id).await? {
            all.extend(self.list_escalation_rules(&policy.id).await?);
        }
        Ok(all)
    }
    /// Monotonic counter incremented when this store handle writes on-call configuration directly,
    /// so in-process caches drop stale entries even when mutations bypass `PgService` hooks.
    fn mutation_epoch(&self) -> u64 {
        0
    }
    /// Of each of `schedule_ids` that policies of `project_id` page, those policies by name, by the
    /// schedule's id in lower case. A level that pages the next in the rotation does not count: it
    /// pages nobody because they are on call.
    async fn policies_paging_schedules(
        &self,
        project_id: &str,
        schedule_ids: &[String],
    ) -> Result<HashMap<String, Vec<PagingPolicy>>, DomainError> {
        let mut paging: HashMap<String, Vec<PagingPolicy>> = HashMap::new();
        for policy in self.list_policies(project_id).await? {
            let policy = PagingPolicy {
                id: policy.id,
                name: policy.name,
            };
            for rule in self.list_escalation_rules(&policy.id).await? {
                for schedule in rule.schedule_ids {
                    if schedule_ids
                        .iter()
                        .any(|asked| asked.eq_ignore_ascii_case(&schedule))
                    {
                        let policies = paging.entry(schedule.to_lowercase()).or_default();
                        if !policies.contains(&policy) {
                            policies.push(policy.clone());
                        }
                    }
                }
            }
        }
        for policies in paging.values_mut() {
            policies.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.id.cmp(&b.id)));
        }
        Ok(paging)
    }
    /// Upserts an escalation rule.
    async fn upsert_escalation_rule(&self, rule: EscalationRuleRecord) -> Result<(), DomainError>;
    /// Deletes an escalation rule (for testing mid-run edits/deletes).
    async fn delete_escalation_rule(
        &self,
        policy_id: &str,
        rule_id: &str,
    ) -> Result<bool, DomainError>;

    /// Loads a schedule by UUID.
    async fn get_schedule(
        &self,
        schedule_id: &str,
    ) -> Result<Option<OnCallScheduleRecord>, DomainError>;
    /// Lists schedules in `project_id` ordered by name.
    async fn list_schedules(
        &self,
        project_id: &str,
    ) -> Result<Vec<OnCallScheduleRecord>, DomainError>;
    /// Upserts a schedule.
    async fn upsert_schedule(&self, schedule: OnCallScheduleRecord) -> Result<(), DomainError>;
    /// Atomically verifies `expected_version` and persists updated layers/users for `schedule_id`.
    /// Returns `DomainError::Conflict` (409) when the stored version differs.
    async fn compare_and_save_schedule_layers(
        &self,
        schedule_id: &str,
        expected_version: &str,
        new_layers: Vec<StoredScheduleLayer>,
    ) -> Result<ScheduleLayersState, DomainError>;
    /// Updates cached roster fields (`currentUserIdOnRoster`, `nextUserIdOnRoster`, handoff times)
    /// and bumps `shiftConfigVersion` after a schedule layer save (`#13928`).
    async fn refresh_schedule_roster_and_bump_version(
        &self,
        schedule_id: &str,
        current_user_id: Option<String>,
        next_user_id: Option<String>,
        roster_start_at: Option<DateTime<Utc>>,
        roster_handoff_at: Option<DateTime<Utc>>,
        roster_off_hours_until: Option<DateTime<Utc>>,
    ) -> Result<(), DomainError> {
        let _ = (
            schedule_id,
            current_user_id,
            next_user_id,
            roster_start_at,
            roster_handoff_at,
            roster_off_hours_until,
        );
        Ok(())
    }

    /// The users among `user_ids` who are members of `project_id`, lower-cased
    /// (`ProjectScopedReferenceValidator.findProjectMemberIds`): a membership in any of its
    /// teams makes one, an invitation still pending included - the people the dashboard's
    /// pickers offer.
    async fn find_project_member_ids(
        &self,
        project_id: &str,
        user_ids: &[String],
    ) -> Result<HashSet<String>, DomainError>;

    /// Lists overrides in `project_id`.
    async fn list_overrides(
        &self,
        project_id: &str,
    ) -> Result<Vec<StoredUserOverride>, DomainError>;
    /// Gets an override by UUID.
    async fn get_override(
        &self,
        override_id: &str,
    ) -> Result<Option<StoredUserOverride>, DomainError>;
    /// Upserts an override.
    async fn upsert_override(&self, ov: StoredUserOverride) -> Result<(), DomainError>;

    /// Lists time logs in `project_id`.
    async fn list_time_logs(
        &self,
        project_id: &str,
    ) -> Result<Vec<OnCallTimeLogRecord>, DomainError>;
    /// Upserts a time log.
    async fn upsert_time_log(&self, log: OnCallTimeLogRecord) -> Result<(), DomainError>;

    /// Gets a team by UUID.
    async fn get_team(&self, team_id: &str) -> Result<Option<TeamRecord>, DomainError>;
    /// Lists teams in `project_id`.
    async fn list_teams(&self, project_id: &str) -> Result<Vec<TeamRecord>, DomainError>;
    /// Upserts a team.
    async fn upsert_team(&self, team: TeamRecord) -> Result<(), DomainError>;

    /// Gets a user readiness profile in `project_id`.
    async fn get_user_readiness(
        &self,
        project_id: &str,
        user_id: &str,
    ) -> Result<Option<UserReadinessProfile>, DomainError>;
    /// Lists all user readiness profiles in `project_id`.
    async fn list_user_readiness(
        &self,
        project_id: &str,
    ) -> Result<Vec<UserReadinessProfile>, DomainError>;
    /// Upserts a user readiness profile.
    async fn upsert_user_readiness(&self, profile: UserReadinessProfile)
        -> Result<(), DomainError>;
    /// What the readiness of `user_ids` is worked out from, in the project or not: one that is
    /// no account is left out.
    async fn readiness_facts(
        &self,
        project_id: &str,
        user_ids: &[String],
    ) -> Result<Vec<ReadinessFacts>, DomainError> {
        let mut facts = Vec::with_capacity(user_ids.len());
        for user_id in user_ids {
            if let Some(profile) = self.get_user_readiness(project_id, user_id).await? {
                let undelivered = profile
                    .methods
                    .iter()
                    .filter(|method| method.is_undelivered)
                    .map(|method| (method.method_id.clone(), Vec::new()))
                    .collect();
                facts.push(ReadinessFacts {
                    profile,
                    undelivered,
                    ..ReadinessFacts::default()
                });
            }
        }
        Ok(facts)
    }
    /// What of the project and the server readiness turns on.
    async fn get_project_readiness_settings(
        &self,
        _project_id: &str,
    ) -> Result<ProjectReadinessSettings, DomainError> {
        Ok(ProjectReadinessSettings::default())
    }

    /// How a page of `kind` and `severity_id` reaches a person, read for a test page's preview (`OnCallTestPageService.getPersonPreview`): what their rules name, or with none
    /// what the fallback picks.
    async fn list_user_paging_rules_for_severity(
        &self,
        project_id: &str,
        user_id: &str,
        kind: TestedKind,
        severity_id: Option<&str>,
    ) -> Result<TestPageUserPagingRules, DomainError> {
        let profile = self.get_user_readiness(project_id, user_id).await?;
        Ok(profile
            .map(|profile| TestPageUserPagingRules::of_readiness(&profile, kind, severity_id))
            .unwrap_or_default())
    }

    /// Gets a project's default paging ladder.
    async fn get_default_paging_ladder(
        &self,
        project_id: &str,
    ) -> Result<Vec<PagingLadderStep>, DomainError>;
    /// [`Self::get_default_paging_ladder`] with how each push of it sounds and repeats.
    async fn get_default_paging_ladder_steps(
        &self,
        project_id: &str,
    ) -> Result<Vec<PagingLadderSaveStep>, DomainError> {
        let steps = self.get_default_paging_ladder(project_id).await?;
        Ok(steps.into_iter().map(Into::into).collect())
    }
    /// Sets a project's default paging ladder.
    async fn set_default_paging_ladder(
        &self,
        project_id: &str,
        steps: Vec<PagingLadderStep>,
    ) -> Result<(), DomainError>;
    /// Gets a user's saved paging ladder in `project_id`.
    async fn get_user_paging_ladder(
        &self,
        project_id: &str,
        user_id: &str,
    ) -> Result<Vec<PagingLadderStep>, DomainError>;
    /// [`Self::get_user_paging_ladder`] with how each push of it sounds and repeats.
    async fn get_user_paging_ladder_steps(
        &self,
        project_id: &str,
        user_id: &str,
    ) -> Result<Vec<PagingLadderSaveStep>, DomainError> {
        let steps = self.get_user_paging_ladder(project_id, user_id).await?;
        Ok(steps.into_iter().map(Into::into).collect())
    }
    /// Saves a user's paging ladder in `project_id`.
    async fn set_user_paging_ladder(
        &self,
        project_id: &str,
        user_id: &str,
        steps: Vec<PagingLadderStep>,
    ) -> Result<(), DomainError>;
    /// Saves a user's paging ladder honoring `keep_cards`, push level/repeat settings, and
    /// archived severities, returning Dashboard's [`PagingLadderSaveResult`] counts.
    async fn apply_user_paging_ladder(
        &self,
        project_id: &str,
        user_id: &str,
        steps: &[PagingLadderSaveStep],
        _keep_cards: &[PagingLadderKeepCard],
    ) -> Result<PagingLadderSaveResult, DomainError> {
        let existing = self.get_user_paging_ladder(project_id, user_id).await?;
        let plain: Vec<PagingLadderStep> =
            steps.iter().map(PagingLadderSaveStep::to_plain).collect();
        if existing == plain {
            return Ok(PagingLadderSaveResult {
                unchanged_count: plain.len(),
                ..PagingLadderSaveResult::default()
            });
        }
        self.set_user_paging_ladder(project_id, user_id, plain.clone())
            .await?;
        Ok(PagingLadderSaveResult {
            created_count: plain.len(),
            deleted_count: existing.len(),
            ..PagingLadderSaveResult::default()
        })
    }

    /// Upserts an on-call rule (`IncidentOnCallRule`, `AlertOnCallRule`,
    /// `IncidentEpisodeOnCallRule`, or `AlertEpisodeOnCallRule`).
    async fn upsert_on_call_rule(&self, rule: OnCallRuleRecord) -> Result<(), DomainError>;
    /// Lists all on-call rules of `kind` for `project_id`.
    async fn list_on_call_rules(
        &self,
        project_id: &str,
        kind: OnCallRuleKind,
    ) -> Result<Vec<OnCallRuleRecord>, DomainError>;

    /// Gets a holiday calendar by UUID.
    async fn get_holiday_calendar(
        &self,
        calendar_id: &str,
    ) -> Result<Option<HolidayCalendarRecord>, DomainError>;
    /// Gets all holiday calendars matching `calendar_ids` in one read.
    async fn list_holiday_calendars_by_ids(
        &self,
        calendar_ids: &[String],
    ) -> Result<Vec<HolidayCalendarRecord>, DomainError> {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for id in calendar_ids {
            let key = id.to_lowercase();
            if seen.insert(key) {
                if let Some(cal) = self.get_holiday_calendar(id).await? {
                    out.push(cal);
                }
            }
        }
        Ok(out)
    }
    /// Upserts a holiday calendar.
    async fn upsert_holiday_calendar(
        &self,
        calendar: HolidayCalendarRecord,
    ) -> Result<(), DomainError>;
    /// Claims a holiday calendar for a read of its link that begins `at`, so that the job that
    /// reads the ones that are due leaves it alone. `None` where a read of it began less than half
    /// a minute before.
    async fn claim_holiday_calendar(
        &self,
        calendar_id: &str,
        at: DateTime<Utc>,
    ) -> Result<Option<HolidayCalendarRecord>, DomainError>;
    /// Keeps what a read of `calendar`, as it was claimed, came to: when, the holidays of its link
    /// or why there are none, and never its link, its name or a holiday typed in. `false`, and
    /// nothing is kept, where it has another link by now, or another read claimed it since.
    async fn keep_holiday_calendar_read(
        &self,
        calendar: &HolidayCalendarRecord,
        read: HolidayCalendarRead,
    ) -> Result<bool, DomainError>;

    /// Gets the latest fire drill for `(project_id, monitor_id)`.
    async fn get_last_fire_drill(
        &self,
        project_id: &str,
        monitor_id: &str,
    ) -> Result<Option<FireDrillRecord>, DomainError>;
    /// Saves a fire drill record.
    async fn add_fire_drill(&self, drill: FireDrillRecord) -> Result<(), DomainError>;

    // ---- Escalation execution logs & user pages ----

    /// Gets an execution log by UUID.
    async fn get_execution_log(
        &self,
        execution_log_id: &str,
    ) -> Result<Option<crate::escalation::ExecutionLogRecord>, DomainError>;
    /// Upserts an execution log. A store that keeps the record's feed tells it of a run that
    /// waited starting to page, and of how a run ended ([`crate::paging_feed::runs`]).
    async fn upsert_execution_log(
        &self,
        log: crate::escalation::ExecutionLogRecord,
    ) -> Result<(), DomainError>;
    /// Writes a direct page's run as it starts, with the message for the people it pages. A store
    /// that does not keep the message writes the run alone.
    async fn start_direct_page_run(
        &self,
        run: crate::escalation::ExecutionLogRecord,
        _message: Option<&str>,
    ) -> Result<(), DomainError> {
        self.upsert_execution_log(run).await
    }
    /// Tells the feed of the record the run `run_id` pages about what became of it, as Node's
    /// `OnCallDutyPolicyExecutionLogService` did ([`crate::paging_feed::runs`]): for whoever
    /// wrote the run without this store. A store that keeps no feed tells nothing.
    async fn tell_run_feed(&self, _run_id: &str, _news: crate::paging_feed::RunFeedNews) {}
    /// Retries a pending initial `"started"` or `"waiting"` feed entry from
    /// `OnCallRunStartedFeedPending` (`recoverPendingInitialFeedEntry`, `#13627`).
    async fn recover_pending_initial_feed_entry(
        &self,
        _run_id: &str,
        _pending: &crate::policy_runs::in_flight::StartedFeedPending,
    ) {
    }
    /// Ensures a run handed over to its escalation has its `"started"` entry in its record's
    /// feed before Level 1 pages (`recoverStartedFeedEntryForEscalation`, `#13627`).
    async fn recover_started_feed_entry_for_escalation(&self, _run_id: &str) {}
    /// Atomic CAS claim transitioning a due `Waiting` execution log to `Executing` and clearing
    /// `wait_until` (`pagingStartsAt`). Returns `true` iff this caller claimed the transition.
    async fn claim_waiting_execution(
        &self,
        execution_log_id: &str,
        now: DateTime<Utc>,
        status_message: &str,
    ) -> Result<bool, DomainError>;
    /// Atomic CAS claim for advancing an execution log (`claimEscalationAdvance`).
    async fn claim_escalation_advance(
        &self,
        execution_log_id: &str,
        expected_last_executed_at: Option<DateTime<Utc>>,
        new_last_executed_at: DateTime<Utc>,
    ) -> Result<bool, DomainError>;
    /// Restores a previously claimed advance if pre-page execution failed.
    async fn give_back_escalation_advance(
        &self,
        execution_log_id: &str,
        claimed_at: DateTime<Utc>,
        previous_last_executed_at: Option<DateTime<Utc>>,
    ) -> Result<bool, DomainError>;
    /// Writes how far a run came - its status, its level, when that level started and how long
    /// it waits, its pass - only while it still stands at `from`: an answer that ended it
    /// meanwhile, or another server that moved it on, stands. Whether it was written.
    async fn write_run_progress(
        &self,
        log: &crate::escalation::ExecutionLogRecord,
        from: &crate::escalation::RunPlace,
    ) -> Result<bool, DomainError>;

    /// Says of a run that `user_id` answered what `log` says of it: who answered it, when, and in
    /// which words. A colleague took its record while the answer was written, which happens only
    /// in a store that several servers write to.
    async fn correct_answered_run(
        &self,
        _log: &crate::escalation::ExecutionLogRecord,
        _user_id: &str,
    ) -> Result<(), DomainError> {
        Ok(())
    }

    /// Appends an execution log timeline row.
    async fn add_execution_log_timeline(
        &self,
        row: crate::escalation::ExecutionLogTimelineRecord,
    ) -> Result<(), DomainError>;
    /// Lists timeline rows for an execution log.
    async fn list_execution_log_timelines(
        &self,
        execution_log_id: &str,
    ) -> Result<Vec<crate::escalation::ExecutionLogTimelineRecord>, DomainError>;
    /// Says on the execution log timeline row `id`, which pages somebody, what became of sending
    /// their page: `status`, in Node's words, and `status_message`. Only a row that still says that
    /// the page goes out: what is known of the page by then, their answer above all, stands.
    async fn set_execution_log_timeline_status(
        &self,
        id: &str,
        status: &str,
        status_message: &str,
    ) -> Result<(), DomainError>;
    /// Says on the row that paged somebody, the one their page `user_on_call_log_id` names, that
    /// they answered the page at `answered_at`, in the words of `status_message`.
    async fn answer_line_of_page(
        &self,
        user_on_call_log_id: &str,
        status_message: &str,
        answered_at: DateTime<Utc>,
    ) -> Result<(), DomainError>;

    /// Gets a `UserOnCallLog` by UUID.
    async fn get_user_on_call_log(
        &self,
        id: &str,
    ) -> Result<Option<crate::escalation::UserOnCallLogRecord>, DomainError>;
    /// The pages of a run, the first written first. A project keeps every run, page and
    /// notification it ever had, so nothing here reads those of a whole project.
    async fn list_pages_of_run(
        &self,
        execution_log_id: &str,
    ) -> Result<Vec<crate::escalation::UserOnCallLogRecord>, DomainError>;
    /// The pages `user_id` has in `run`, and about the record `run` pages about from any other
    /// run, the first written first.
    async fn list_pages_of_person(
        &self,
        run: &crate::escalation::ExecutionLogRecord,
        user_id: &str,
    ) -> Result<Vec<crate::escalation::UserOnCallLogRecord>, DomainError>;
    /// The pages `user_id` has about a record, the first written first.
    async fn list_pages_of_person_about(
        &self,
        project_id: &str,
        record_kind: crate::escalation::TriggeredRecordKind,
        record_id: &str,
        user_id: &str,
    ) -> Result<Vec<crate::escalation::UserOnCallLogRecord>, DomainError>;
    /// Upserts a `UserOnCallLog`.
    async fn upsert_user_on_call_log(
        &self,
        log: crate::escalation::UserOnCallLogRecord,
    ) -> Result<(), DomainError>;

    /// Gets a `UserOnCallLogTimeline` row by UUID.
    async fn get_user_on_call_log_timeline(
        &self,
        id: &str,
    ) -> Result<Option<crate::escalation::UserOnCallLogTimelineRecord>, DomainError>;
    /// The notifications of a run's pages.
    async fn list_notifications_of_run(
        &self,
        execution_log_id: &str,
    ) -> Result<Vec<crate::escalation::UserOnCallLogTimelineRecord>, DomainError>;
    /// The messages that the pages of `run` sent, the first written first, each with the line of
    /// the run it was sent for.
    async fn list_page_messages(
        &self,
        run: &crate::escalation::ExecutionLogRecord,
    ) -> Result<Vec<PageMessage>, DomainError> {
        let lines = self.list_execution_log_timelines(&run.id).await?;
        let pages = self.list_pages_of_run(&run.id).await?;
        let messages = self.list_notifications_of_run(&run.id).await?;
        Ok(PageMessage::of_run(&lines, &pages, messages))
    }
    /// Upserts a `UserOnCallLogTimeline` row.
    async fn upsert_user_on_call_log_timeline(
        &self,
        row: crate::escalation::UserOnCallLogTimelineRecord,
    ) -> Result<(), DomainError>;
    /// Atomically transitions a `UserOnCallLogTimeline` row from one of `from_statuses` to
    /// `"Acknowledged"` (`#13929`). Returns `Ok(true)` iff THIS call won the compare-and-set.
    async fn claim_user_on_call_log_timeline_acknowledge(
        &self,
        id: &str,
        from_statuses: &[&str],
        acknowledged_at: DateTime<Utc>,
        status_message: &str,
    ) -> Result<bool, DomainError>;
    /// Writes that a person passes `pages` of theirs on: the rows that paged them with those, the
    /// pages, and the notification `from` that they did it from, when it was from one
    /// (`recordPassOn`). A row or a notification that says that they answered the page, or that it
    /// did not go out to them, stays as it is. In PostgreSQL all of it is written or nothing.
    async fn pass_pages_on(
        &self,
        pages: Vec<crate::escalation::UserOnCallLogRecord>,
        from: Option<&str>,
        at: DateTime<Utc>,
    ) -> Result<(), DomainError>;
    /// Resolves human-readable display names (`name`, else `email`) for `user_ids` in `project_id`
    /// (used for spoken pass-on answers & link pages, `#13929` / `#13876`).
    async fn resolve_user_display_names(
        &self,
        _project_id: &str,
        _user_ids: &[String],
    ) -> Result<HashMap<String, String>, DomainError> {
        Ok(HashMap::new())
    }

    /// What others are told of people, by their ids in lower case. It is for people the project
    /// paged itself, so it names those who have left the project since too
    /// (`OnCallPagePassOn.getPersonName`).
    async fn read_people(
        &self,
        _user_ids: &[String],
    ) -> Result<HashMap<String, PersonInWords>, DomainError> {
        Ok(HashMap::new())
    }

    /// `user_id`, who reads a time in the zone and on the clock they chose.
    async fn reader_of(&self, user_id: &str) -> Result<PersonInWords, DomainError> {
        let user_id = user_id.to_lowercase();
        let mut people = self.read_people(std::slice::from_ref(&user_id)).await?;
        Ok(people.remove(&user_id).unwrap_or_default())
    }

    /// Resolves user profiles (`_id`, `name`, `email`, `profilePictureId`) for `user_ids`
    /// (`#14397` Finding 4, `#14416` Finding 2).
    async fn resolve_user_profiles(
        &self,
        project_id: &str,
        user_ids: &[String],
    ) -> Result<HashMap<String, UserProfileSummary>, DomainError> {
        let names = self
            .resolve_user_display_names(project_id, user_ids)
            .await?;
        Ok(names
            .into_iter()
            .map(|(id, name)| {
                (
                    id.clone(),
                    UserProfileSummary {
                        id,
                        name: Some(name),
                        email: None,
                        profile_picture_id: None,
                    },
                )
            })
            .collect())
    }

    /// Returns the subset of `user_ids` who have ACCEPTED membership (`hasAcceptedInvitation = TRUE`)
    /// in `project_id`. Returns `Ok(None)` when the store does not enforce accepted-member filtering
    /// (e.g. unconfigured in-memory test stores); PostgreSQL always returns `Ok(Some(...))` (`#14414` Finding 4).
    async fn find_accepted_project_member_ids(
        &self,
        _project_id: &str,
        _user_ids: &[String],
    ) -> Result<Option<HashSet<String>>, DomainError> {
        Ok(None)
    }

    /// Whether the project's texts, and its calls, go out through an account of its own, with
    /// any provider: they cost it nothing here (`OnCallTestPageService.getCosts`, `#16604`).
    async fn has_own_telephony(&self, _project_id: &str) -> Result<(bool, bool), DomainError> {
        Ok((false, false))
    }

    /// Whether custom notification channels are active on this server (`#16605`, `#16606`).
    fn custom_channels_are_active(&self) -> bool {
        false
    }

    /// Persists a complete [`crate::schedule_math::ScheduleRosterSnapshot`] onto
    /// `OnCallDutyPolicySchedule`, clearing `rosterRefreshDueAt` and optionally bumping
    /// `shiftConfigVersion` (`#14417` Finding 1).
    async fn refresh_schedule_roster_snapshot(
        &self,
        schedule_id: &str,
        snapshot: &crate::schedule_math::ScheduleRosterSnapshot,
        bump_version: bool,
    ) -> Result<(), DomainError> {
        if bump_version {
            self.refresh_schedule_roster_and_bump_version(
                schedule_id,
                snapshot.current_user_id.clone(),
                snapshot.next_user_id.clone(),
                snapshot.roster_start_at,
                snapshot.roster_handoff_at,
                snapshot.roster_off_hours_until,
            )
            .await
        } else {
            Ok(())
        }
    }

    /// Acknowledges the incident, alert or episode a page is about once `user_id` answered the
    /// page, as the Dashboard's Acknowledge does and credited to them. `false` when it was
    /// acknowledged, moved on or resolved already.
    async fn acknowledge_triggered_record(
        &self,
        _project_id: &str,
        _record_kind: crate::escalation::TriggeredRecordKind,
        _record_id: &str,
        _user_id: &str,
    ) -> Result<bool, DomainError> {
        Ok(false)
    }

    /// What has become of the record a run pages about. A store that keeps no states knows of
    /// none that is taken, and neither is a test page's.
    async fn read_triggered_record_state(
        &self,
        _project_id: &str,
        _record_kind: crate::escalation::TriggeredRecordKind,
        _record_id: &str,
    ) -> Result<RecordLifecycleState, DomainError> {
        Ok(RecordLifecycleState::Open)
    }

    /// Whether the record a run pages about was acknowledged or beyond at `since` or at any time
    /// after it, whatever became of it later. A store that keeps no states cannot tell, and says
    /// so of every record.
    async fn was_triggered_record_taken_since(
        &self,
        _project_id: &str,
        _record_kind: crate::escalation::TriggeredRecordKind,
        _record_id: &str,
        _since: DateTime<Utc>,
    ) -> Result<bool, DomainError> {
        Ok(true)
    }

    /// Who acknowledged a record last, by its state timeline
    /// (`OnCallAcknowledgementTimeout.readRecordStanding`). `None` when nobody did by name.
    async fn read_acknowledger(
        &self,
        _project_id: &str,
        _record_kind: crate::escalation::TriggeredRecordKind,
        _record_id: &str,
    ) -> Result<Option<String>, DomainError> {
        Ok(None)
    }

    /// Starts or restarts `OnCallDutyPolicyExecutionLog.acknowledgementTimeoutStartedAt`
    /// when a page is acknowledged and the policy has `acknowledgementTimeoutInMinutes > 0`
    /// (`OnCallAcknowledgementTimeout.onPageAcknowledged`, `#14414` Finding 6).
    async fn start_ack_timeout_on_page_acknowledged(
        &self,
        _execution_log_id: &str,
        _acknowledged_at: DateTime<Utc>,
    ) -> Result<(), DomainError> {
        Ok(())
    }

    /// Gives `people`, whom a level of `run` paged in this order, the incident role the run's
    /// policy gives, behind their pages (`OnCallPolicyIncidentRole`).
    fn give_role_of_policy(
        &self,
        _run: &crate::escalation::ExecutionLogRecord,
        _people: &[String],
    ) {
    }

    /// Records `firstPagedAt` on the triggered Incident/Alert/IncidentEpisode/AlertEpisode if
    /// it is still NULL (`FirstPagedAt.ts`, `#14414` Finding 4). Nobody edited the record: its
    /// `updatedAt` stays, and only its measurements follow, behind the page.
    async fn record_first_paged_at(
        &self,
        _record_kind: crate::escalation::TriggeredRecordKind,
        _record_id: &str,
        _at: DateTime<Utc>,
    ) -> Result<(), DomainError> {
        Ok(())
    }

    /// Lists project IDs where `user_id` is an accepted project member (`#14416` Finding 2,
    /// multi-tenant `current-on-duty-escalation-policies`).
    async fn list_user_projects_with_on_call_policies(
        &self,
        _user_id: &str,
    ) -> Result<Vec<String>, DomainError> {
        Ok(Vec::new())
    }
}

/// What others are told of a person, and how that person reads a time.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PersonInWords {
    /// Their name, or else their email address.
    pub name: Option<String>,
    /// Their email address.
    pub email: Option<String>,
    /// The time zone they chose.
    pub timezone: Option<String>,
    /// The clock they chose ("24-hour").
    pub clock_format: Option<String>,
}

impl PersonInWords {
    /// "Ana Lopez (ana@example.com)", or whichever of the two is known.
    pub(crate) fn with_email(self) -> Option<String> {
        match (self.name, self.email) {
            (Some(name), Some(email)) if name != email => Some(format!("{name} ({email})")),
            (name, email) => name.or(email),
        }
    }
}

/// Summary of a `User` row returned by [`OnCallStore::resolve_user_profiles`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserProfileSummary {
    /// User UUID.
    #[serde(rename = "_id")]
    pub id: String,
    /// Display name (if set).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Email address (if set).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    /// Profile picture `File` UUID (if set).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub profile_picture_id: Option<String>,
}

/// Converts stored schedule layers into the canonical `ScheduleLayersState` used by versioning.
pub fn schedule_layers_state_of(schedule: &OnCallScheduleRecord) -> ScheduleLayersState {
    let mut layers = Vec::with_capacity(schedule.layers.len());
    let mut layer_users = Vec::new();
    for layer in &schedule.layers {
        layers.push(crate::schedule_math::ScheduleLayersStateLayer {
            id: layer.id.to_lowercase(),
            order: layer.order,
        });
        for lu in &layer.layer_users {
            layer_users.push(crate::schedule_math::ScheduleLayersStateLayerUser {
                id: lu.id.to_lowercase(),
                layer_id: layer.id.to_lowercase(),
                user_id: lu.user_id.to_lowercase(),
                order: lu.order,
            });
        }
    }
    ScheduleLayersState {
        layers,
        layer_users,
    }
}

#[cfg(test)]
#[path = "oncall_store_tests.rs"]
mod tests;
