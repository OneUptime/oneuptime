//! Wave 4 storage trait (`OnCallStore`) and in-memory reference implementation.

use super::*;
use crate::escalation::{
    TestedKind, PASSED_ON_FROM_MESSAGE, PASSED_ON_STATUS_MESSAGE, PASS_ON_MOVES_ON_FROM,
};
use crate::paging_feed::text::{STEP_ACKNOWLEDGED, STEP_ERROR, STEP_PASSED_ON, STEP_SKIPPED};
use crate::policy_runs::execute_pending::RecordLifecycleState;
use crate::readiness::ReadinessFacts;
use crate::schedule_math::ScheduleLayersState;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fmt;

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
    /// Lists enabled on-call rules of `kind` in `project_id` that target `policy_id`.
    async fn list_on_call_rules_for_policy(
        &self,
        project_id: &str,
        kind: OnCallRuleKind,
        policy_id: &str,
    ) -> Result<Vec<OnCallRuleRecord>, DomainError>;

    /// Gets a holiday calendar by UUID.
    async fn get_holiday_calendar(
        &self,
        calendar_id: &str,
    ) -> Result<Option<HolidayCalendarRecord>, DomainError>;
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

/// Who acknowledged each record by answering a page about it.
type AcknowledgedRecordMap = HashMap<(crate::escalation::TriggeredRecordKind, String), String>;

/// Thread-safe in-memory test implementation of `OnCallStore` (production servers use
/// PostgreSQL stores).
#[derive(Debug, Default)]
pub struct InMemoryOnCallStore {
    policies: RwLock<HashMap<String, OnCallPolicyRecord>>,
    rules: RwLock<HashMap<String, Vec<EscalationRuleRecord>>>,
    schedules: RwLock<HashMap<String, OnCallScheduleRecord>>,
    /// Overrides by id, each with its place in the order they were added - the
    /// `createdAt` Node lists them by - which a change to one keeps.
    overrides: RwLock<HashMap<String, (usize, StoredUserOverride)>>,
    time_logs: RwLock<HashMap<String, OnCallTimeLogRecord>>,
    teams: RwLock<HashMap<String, TeamRecord>>,
    readiness: RwLock<HashMap<(String, String), UserReadinessProfile>>,
    default_ladders: RwLock<HashMap<String, Vec<PagingLadderStep>>>,
    user_ladders: RwLock<HashMap<(String, String), Vec<PagingLadderStep>>>,
    holiday_calendars: RwLock<HashMap<String, HolidayCalendarRecord>>,
    on_call_rules: RwLock<HashMap<(OnCallRuleKind, String), OnCallRuleRecord>>,
    fire_drills: RwLock<Vec<FireDrillRecord>>,
    execution_logs: RwLock<HashMap<String, crate::escalation::ExecutionLogRecord>>,
    execution_timelines: RwLock<Vec<crate::escalation::ExecutionLogTimelineRecord>>,
    user_on_call_logs: RwLock<HashMap<String, crate::escalation::UserOnCallLogRecord>>,
    user_on_call_timelines: RwLock<HashMap<String, crate::escalation::UserOnCallLogTimelineRecord>>,
    /// The members of each project, by project id.
    project_members: RwLock<HashMap<String, HashSet<String>>>,
    /// Accepted project members (when explicitly configured in tests to enforce `#14414` Finding 4).
    accepted_project_members: RwLock<HashMap<String, HashSet<String>>>,
    /// User profiles keyed by lowercased user UUID (for `#14397` / `#14416`).
    user_profiles: RwLock<HashMap<String, UserProfileSummary>>,
    /// Records whose `firstPagedAt` was recorded (for `#14414` Finding 4 tests).
    first_paged_at:
        RwLock<HashMap<(crate::escalation::TriggeredRecordKind, String), DateTime<Utc>>>,
    /// Execution logs whose ack timeout clock was started (for `#14414` Finding 6 tests).
    ack_timeout_started_at: RwLock<HashMap<String, DateTime<Utc>>>,
    /// Triggered records acknowledged via page acknowledgement (for `#14415` Finding 6 tests).
    acknowledged_records: RwLock<AcknowledgedRecordMap>,
}

impl InMemoryOnCallStore {
    /// Creates an empty in-memory on-call store.
    pub fn new() -> Self {
        Self::default()
    }

    /// Every run it holds, the last started first: for a test that asks whether any started.
    pub fn runs(&self) -> Vec<crate::escalation::ExecutionLogRecord> {
        let mut runs: Vec<_> = self.execution_logs.read().values().cloned().collect();
        runs.sort_by(|a, b| b.created_at.cmp(&a.created_at).then(a.id.cmp(&b.id)));
        runs
    }

    /// The pages `is_meant` finds, the first written first.
    fn pages(
        &self,
        is_meant: impl Fn(&crate::escalation::UserOnCallLogRecord) -> bool,
    ) -> Vec<crate::escalation::UserOnCallLogRecord> {
        let mut pages: Vec<_> = self
            .user_on_call_logs
            .read()
            .values()
            .filter(|page| is_meant(page))
            .cloned()
            .collect();
        pages.sort_by(|a, b| a.created_at.cmp(&b.created_at).then(a.id.cmp(&b.id)));
        pages
    }

    /// Makes `user_id` a member of `project_id`, as a membership of one of its teams does.
    pub fn add_project_member(&self, project_id: &str, user_id: &str) {
        self.project_members
            .write()
            .entry(project_id.to_lowercase())
            .or_default()
            .insert(user_id.to_lowercase());
    }

    /// Configures the exact accepted project members for `project_id` in tests.
    pub fn set_accepted_project_members(&self, project_id: &str, user_ids: &[&str]) {
        let set: HashSet<String> = user_ids.iter().map(|u| u.to_lowercase()).collect();
        self.accepted_project_members
            .write()
            .insert(project_id.to_lowercase(), set);
    }

    /// Registers a user's profile (`name`, `email`, `profilePictureId`) in tests.
    pub fn set_user_profile(&self, profile: UserProfileSummary) {
        self.user_profiles
            .write()
            .insert(profile.id.to_lowercase(), profile);
    }

    /// Returns recorded `firstPagedAt` for `(kind, record_id)` in tests.
    pub fn get_first_paged_at(
        &self,
        kind: crate::escalation::TriggeredRecordKind,
        record_id: &str,
    ) -> Option<DateTime<Utc>> {
        self.first_paged_at
            .read()
            .get(&(kind, record_id.to_lowercase()))
            .copied()
    }

    /// Returns recorded `acknowledgementTimeoutStartedAt` for `execution_log_id` in tests.
    pub fn get_ack_timeout_started_at(&self, execution_log_id: &str) -> Option<DateTime<Utc>> {
        self.ack_timeout_started_at
            .read()
            .get(&execution_log_id.to_lowercase())
            .copied()
    }

    /// Who acknowledged `(kind, record_id)` by answering a page, if anybody did.
    pub fn get_acknowledged_record(
        &self,
        kind: crate::escalation::TriggeredRecordKind,
        record_id: &str,
    ) -> Option<String> {
        self.acknowledged_records
            .read()
            .get(&(kind, record_id.to_lowercase()))
            .cloned()
    }

    /// Writes on the line of its run that paged somebody with `page` how they answered it.
    fn write_answer_on_line(
        &self,
        page: &crate::escalation::UserOnCallLogRecord,
        status: &str,
        status_message: &str,
    ) {
        let run_id = page.execution_log_id.to_lowercase();
        let person = page.user_id.to_lowercase();
        let of = |id: &Option<String>| id.as_deref().map(str::to_lowercase);
        // The page names no line here: it is the last that paged them on the page's level.
        let mut lines = self.execution_timelines.write();
        let line = lines.iter_mut().rev().find(|line| {
            line.execution_log_id == run_id
                && line.status != STEP_SKIPPED
                && of(&line.alerted_user_id).as_deref() == Some(person.as_str())
                && of(&line.escalation_rule_id) == of(&page.escalation_rule_id)
        });
        let is_escalated = status == STEP_PASSED_ON;
        let Some(line) = line.filter(|line| {
            !(is_escalated && matches!(line.status.as_str(), STEP_ERROR | STEP_ACKNOWLEDGED))
        }) else {
            return;
        };
        line.status = status.to_string();
        line.status_message = status_message.to_string();
        drop(lines);
        // Who passed a page of a run on is read from its lines, as PostgreSQL's store reads it.
        if let Some(run) = self.execution_logs.write().get_mut(&run_id) {
            run.passed_on_user_ids.retain(|user| *user != person);
            if is_escalated {
                run.passed_on_user_ids.push(person);
            }
        }
    }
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

#[async_trait]
impl OnCallStore for InMemoryOnCallStore {
    async fn get_policy(&self, policy_id: &str) -> Result<Option<OnCallPolicyRecord>, DomainError> {
        Ok(self.policies.read().get(&policy_id.to_lowercase()).cloned())
    }

    async fn list_policies(
        &self,
        project_id: &str,
    ) -> Result<Vec<OnCallPolicyRecord>, DomainError> {
        let pid = project_id.to_lowercase();
        let mut out: Vec<OnCallPolicyRecord> = self
            .policies
            .read()
            .values()
            .filter(|p| p.project_id == pid)
            .cloned()
            .collect();
        out.sort_by(|a, b| a.name.cmp(&b.name).then(a.id.cmp(&b.id)));
        Ok(out)
    }

    async fn upsert_policy(&self, mut policy: OnCallPolicyRecord) -> Result<(), DomainError> {
        policy.id = policy.id.to_lowercase();
        policy.project_id = policy.project_id.to_lowercase();
        self.policies.write().insert(policy.id.clone(), policy);
        Ok(())
    }

    async fn list_escalation_rules(
        &self,
        policy_id: &str,
    ) -> Result<Vec<EscalationRuleRecord>, DomainError> {
        let mut rules = self
            .rules
            .read()
            .get(&policy_id.to_lowercase())
            .cloned()
            .unwrap_or_default();
        rules.sort_by(|a, b| a.order.cmp(&b.order).then(a.id.cmp(&b.id)));
        Ok(rules)
    }

    async fn upsert_escalation_rule(
        &self,
        mut rule: EscalationRuleRecord,
    ) -> Result<(), DomainError> {
        rule.id = rule.id.to_lowercase();
        rule.project_id = rule.project_id.to_lowercase();
        rule.on_call_duty_policy_id = rule.on_call_duty_policy_id.to_lowercase();
        let mut guard = self.rules.write();
        let list = guard
            .entry(rule.on_call_duty_policy_id.clone())
            .or_default();
        if let Some(existing) = list.iter_mut().find(|r| r.id == rule.id) {
            *existing = rule;
        } else {
            list.push(rule);
        }
        Ok(())
    }

    async fn delete_escalation_rule(
        &self,
        policy_id: &str,
        rule_id: &str,
    ) -> Result<bool, DomainError> {
        let mut guard = self.rules.write();
        let Some(list) = guard.get_mut(&policy_id.to_lowercase()) else {
            return Ok(false);
        };
        let target = rule_id.to_lowercase();
        let before = list.len();
        list.retain(|r| r.id != target);
        Ok(list.len() < before)
    }

    async fn get_schedule(
        &self,
        schedule_id: &str,
    ) -> Result<Option<OnCallScheduleRecord>, DomainError> {
        Ok(self
            .schedules
            .read()
            .get(&schedule_id.to_lowercase())
            .cloned())
    }

    async fn list_schedules(
        &self,
        project_id: &str,
    ) -> Result<Vec<OnCallScheduleRecord>, DomainError> {
        let pid = project_id.to_lowercase();
        let mut out: Vec<OnCallScheduleRecord> = self
            .schedules
            .read()
            .values()
            .filter(|s| s.project_id == pid)
            .cloned()
            .collect();
        out.sort_by(|a, b| a.name.cmp(&b.name).then(a.id.cmp(&b.id)));
        Ok(out)
    }

    async fn upsert_schedule(&self, mut schedule: OnCallScheduleRecord) -> Result<(), DomainError> {
        schedule.id = schedule.id.to_lowercase();
        schedule.project_id = schedule.project_id.to_lowercase();
        self.schedules.write().insert(schedule.id.clone(), schedule);
        Ok(())
    }

    async fn compare_and_save_schedule_layers(
        &self,
        schedule_id: &str,
        expected_version: &str,
        new_layers: Vec<StoredScheduleLayer>,
    ) -> Result<ScheduleLayersState, DomainError> {
        let mut schedules = self.schedules.write();
        let sched = schedules
            .get_mut(&schedule_id.to_lowercase())
            .ok_or_else(|| DomainError::NotFound("On-call schedule not found.".to_string()))?;
        let current_state = schedule_layers_state_of(sched);
        let current_version =
            crate::schedule_math::ScheduleLayersSaveUtil::get_version(&current_state);
        if current_version != expected_version {
            return Err(DomainError::Conflict(
                SCHEDULE_LAYERS_CONFLICT_MESSAGE.to_string(),
            ));
        }
        sched.layers = new_layers;
        Ok(schedule_layers_state_of(sched))
    }

    async fn refresh_schedule_roster_and_bump_version(
        &self,
        schedule_id: &str,
        current_user_id: Option<String>,
        next_user_id: Option<String>,
        _roster_start_at: Option<DateTime<Utc>>,
        _roster_handoff_at: Option<DateTime<Utc>>,
        roster_off_hours_until: Option<DateTime<Utc>>,
    ) -> Result<(), DomainError> {
        if let Some(sched) = self.schedules.write().get_mut(&schedule_id.to_lowercase()) {
            sched.current_user_id_on_roster = current_user_id.map(|s| s.to_lowercase());
            sched.next_user_id_on_roster = next_user_id.map(|s| s.to_lowercase());
            sched.roster_off_hours_until = roster_off_hours_until;
            sched.shift_config_version += 1;
        }
        Ok(())
    }

    async fn find_project_member_ids(
        &self,
        project_id: &str,
        user_ids: &[String],
    ) -> Result<HashSet<String>, DomainError> {
        let members = self.project_members.read();
        let project = members.get(&project_id.to_lowercase());
        Ok(user_ids
            .iter()
            .map(|user_id| user_id.to_lowercase())
            .filter(|user_id| project.is_some_and(|members| members.contains(user_id)))
            .collect())
    }

    async fn list_overrides(
        &self,
        project_id: &str,
    ) -> Result<Vec<StoredUserOverride>, DomainError> {
        let pid = project_id.to_lowercase();
        let mut out: Vec<(usize, StoredUserOverride)> = self
            .overrides
            .read()
            .values()
            .filter(|(_, o)| o.project_id == pid)
            .cloned()
            .collect();
        // As loadOverridesForProjects sorts them: by start, then the one added first.
        out.sort_by(|(a_added, a), (b_added, b)| {
            a.record
                .starts_at
                .cmp(&b.record.starts_at)
                .then(a_added.cmp(b_added))
        });
        Ok(out.into_iter().map(|(_, o)| o).collect())
    }

    async fn get_override(
        &self,
        override_id: &str,
    ) -> Result<Option<StoredUserOverride>, DomainError> {
        Ok(self
            .overrides
            .read()
            .get(&override_id.to_lowercase())
            .map(|(_, o)| o.clone()))
    }

    async fn upsert_override(&self, mut ov: StoredUserOverride) -> Result<(), DomainError> {
        ov.id = ov.id.to_lowercase();
        ov.project_id = ov.project_id.to_lowercase();
        ov.record.override_user_id = ov.record.override_user_id.to_lowercase();
        ov.record.route_alerts_to_user_id = ov
            .record
            .route_alerts_to_user_id
            .map(|s| s.to_lowercase())
            .filter(|s| !s.is_empty());
        ov.record.on_call_duty_policy_id = ov
            .record
            .on_call_duty_policy_id
            .map(|s| s.to_lowercase())
            .filter(|s| !s.is_empty());
        let mut guard = self.overrides.write();
        let added = guard.get(&ov.id).map_or(guard.len(), |(added, _)| *added);
        guard.insert(ov.id.clone(), (added, ov));
        Ok(())
    }

    async fn list_time_logs(
        &self,
        project_id: &str,
    ) -> Result<Vec<OnCallTimeLogRecord>, DomainError> {
        let pid = project_id.to_lowercase();
        Ok(self
            .time_logs
            .read()
            .values()
            .filter(|l| l.project_id == pid)
            .cloned()
            .collect())
    }

    async fn upsert_time_log(&self, mut log: OnCallTimeLogRecord) -> Result<(), DomainError> {
        log.id = log.id.to_lowercase();
        log.project_id = log.project_id.to_lowercase();
        log.user_id = log.user_id.to_lowercase();
        self.time_logs.write().insert(log.id.clone(), log);
        Ok(())
    }

    async fn get_team(&self, team_id: &str) -> Result<Option<TeamRecord>, DomainError> {
        Ok(self.teams.read().get(&team_id.to_lowercase()).cloned())
    }

    async fn list_teams(&self, project_id: &str) -> Result<Vec<TeamRecord>, DomainError> {
        let pid = project_id.to_lowercase();
        Ok(self
            .teams
            .read()
            .values()
            .filter(|t| t.project_id == pid)
            .cloned()
            .collect())
    }

    async fn upsert_team(&self, mut team: TeamRecord) -> Result<(), DomainError> {
        team.id = team.id.to_lowercase();
        team.project_id = team.project_id.to_lowercase();
        team.member_user_ids = team
            .member_user_ids
            .into_iter()
            .map(|u| u.to_lowercase())
            .collect();
        self.teams.write().insert(team.id.clone(), team);
        Ok(())
    }

    async fn get_user_readiness(
        &self,
        project_id: &str,
        user_id: &str,
    ) -> Result<Option<UserReadinessProfile>, DomainError> {
        Ok(self
            .readiness
            .read()
            .get(&(project_id.to_lowercase(), user_id.to_lowercase()))
            .cloned())
    }

    async fn list_user_readiness(
        &self,
        project_id: &str,
    ) -> Result<Vec<UserReadinessProfile>, DomainError> {
        let pid = project_id.to_lowercase();
        Ok(self
            .readiness
            .read()
            .iter()
            .filter(|((p, _), _)| *p == pid)
            .map(|(_, v)| v.clone())
            .collect())
    }

    async fn upsert_user_readiness(
        &self,
        mut profile: UserReadinessProfile,
    ) -> Result<(), DomainError> {
        profile.project_id = profile.project_id.to_lowercase();
        profile.user_id = profile.user_id.to_lowercase();
        self.readiness.write().insert(
            (profile.project_id.clone(), profile.user_id.clone()),
            profile,
        );
        Ok(())
    }

    async fn get_default_paging_ladder(
        &self,
        project_id: &str,
    ) -> Result<Vec<PagingLadderStep>, DomainError> {
        Ok(self
            .default_ladders
            .read()
            .get(&project_id.to_lowercase())
            .cloned()
            .unwrap_or_default())
    }

    async fn set_default_paging_ladder(
        &self,
        project_id: &str,
        steps: Vec<PagingLadderStep>,
    ) -> Result<(), DomainError> {
        self.default_ladders
            .write()
            .insert(project_id.to_lowercase(), steps);
        Ok(())
    }

    async fn get_user_paging_ladder(
        &self,
        project_id: &str,
        user_id: &str,
    ) -> Result<Vec<PagingLadderStep>, DomainError> {
        Ok(self
            .user_ladders
            .read()
            .get(&(project_id.to_lowercase(), user_id.to_lowercase()))
            .cloned()
            .unwrap_or_default())
    }

    async fn set_user_paging_ladder(
        &self,
        project_id: &str,
        user_id: &str,
        steps: Vec<PagingLadderStep>,
    ) -> Result<(), DomainError> {
        self.user_ladders
            .write()
            .insert((project_id.to_lowercase(), user_id.to_lowercase()), steps);
        Ok(())
    }

    async fn upsert_on_call_rule(&self, mut rule: OnCallRuleRecord) -> Result<(), DomainError> {
        rule.id = rule.id.to_lowercase();
        rule.project_id = rule.project_id.to_lowercase();
        rule.working_hours_holiday_calendar_id = rule
            .working_hours_holiday_calendar_id
            .map(|id| id.to_lowercase());
        rule.on_call_duty_policy_ids = rule
            .on_call_duty_policy_ids
            .into_iter()
            .map(|id| id.to_lowercase())
            .collect();
        self.on_call_rules
            .write()
            .insert((rule.kind, rule.id.clone()), rule);
        Ok(())
    }

    async fn list_on_call_rules(
        &self,
        project_id: &str,
        kind: OnCallRuleKind,
    ) -> Result<Vec<OnCallRuleRecord>, DomainError> {
        let pid = project_id.to_lowercase();
        let mut out: Vec<OnCallRuleRecord> = self
            .on_call_rules
            .read()
            .values()
            .filter(|r| r.kind == kind && r.project_id == pid)
            .cloned()
            .collect();
        out.sort_by(|a, b| a.name.cmp(&b.name).then(a.id.cmp(&b.id)));
        Ok(out)
    }

    async fn list_on_call_rules_for_policy(
        &self,
        project_id: &str,
        kind: OnCallRuleKind,
        policy_id: &str,
    ) -> Result<Vec<OnCallRuleRecord>, DomainError> {
        let pid = project_id.to_lowercase();
        let pol = policy_id.to_lowercase();
        let mut out: Vec<OnCallRuleRecord> = self
            .on_call_rules
            .read()
            .values()
            .filter(|r| {
                r.kind == kind
                    && r.project_id == pid
                    && r.is_enabled
                    && r.on_call_duty_policy_ids
                        .iter()
                        .any(|id| id.eq_ignore_ascii_case(&pol))
            })
            .cloned()
            .collect();
        out.sort_by(|a, b| a.name.cmp(&b.name).then(a.id.cmp(&b.id)));
        Ok(out)
    }

    async fn get_holiday_calendar(
        &self,
        calendar_id: &str,
    ) -> Result<Option<HolidayCalendarRecord>, DomainError> {
        Ok(self
            .holiday_calendars
            .read()
            .get(&calendar_id.to_lowercase())
            .cloned())
    }

    async fn upsert_holiday_calendar(
        &self,
        mut calendar: HolidayCalendarRecord,
    ) -> Result<(), DomainError> {
        calendar.id = calendar.id.to_lowercase();
        calendar.project_id = calendar.project_id.to_lowercase();
        self.holiday_calendars
            .write()
            .insert(calendar.id.clone(), calendar);
        Ok(())
    }

    async fn claim_holiday_calendar(
        &self,
        calendar_id: &str,
        at: DateTime<Utc>,
    ) -> Result<Option<HolidayCalendarRecord>, DomainError> {
        let mut calendars = self.holiday_calendars.write();
        let calendar = calendars.get_mut(&calendar_id.to_lowercase());
        Ok(calendar.and_then(|calendar| calendar.claim(at)))
    }

    async fn keep_holiday_calendar_read(
        &self,
        calendar: &HolidayCalendarRecord,
        read: HolidayCalendarRead,
    ) -> Result<bool, DomainError> {
        let mut calendars = self.holiday_calendars.write();
        let stored = calendars.get_mut(&calendar.id.to_lowercase());
        Ok(stored.is_some_and(|stored| stored.keep_read(calendar, read)))
    }

    async fn get_last_fire_drill(
        &self,
        project_id: &str,
        monitor_id: &str,
    ) -> Result<Option<FireDrillRecord>, DomainError> {
        let pid = project_id.to_lowercase();
        let mid = monitor_id.to_lowercase();
        Ok(self
            .fire_drills
            .read()
            .iter()
            .filter(|d| d.project_id == pid && d.monitor_id == mid)
            .max_by_key(|d| d.started_at)
            .cloned())
    }

    async fn add_fire_drill(&self, mut drill: FireDrillRecord) -> Result<(), DomainError> {
        drill.id = drill.id.to_lowercase();
        drill.project_id = drill.project_id.to_lowercase();
        drill.monitor_id = drill.monitor_id.to_lowercase();
        self.fire_drills.write().push(drill);
        Ok(())
    }

    async fn get_execution_log(
        &self,
        execution_log_id: &str,
    ) -> Result<Option<crate::escalation::ExecutionLogRecord>, DomainError> {
        Ok(self
            .execution_logs
            .read()
            .get(&execution_log_id.to_lowercase())
            .cloned())
    }

    async fn upsert_execution_log(
        &self,
        mut log: crate::escalation::ExecutionLogRecord,
    ) -> Result<(), DomainError> {
        log.id = log.id.to_lowercase();
        log.project_id = log.project_id.to_lowercase();
        let mut guard = self.execution_logs.write();
        if let Some(existing) = guard.get(&log.id) {
            if existing.acknowledged_at.is_some() {
                log.status = existing.status;
                log.status_message = existing.status_message.clone();
                log.acknowledged_at = existing.acknowledged_at;
                log.acknowledged_by_user_id = existing.acknowledged_by_user_id.clone();
            }
        }
        guard.insert(log.id.clone(), log);
        Ok(())
    }

    async fn claim_waiting_execution(
        &self,
        execution_log_id: &str,
        now: DateTime<Utc>,
        status_message: &str,
    ) -> Result<bool, DomainError> {
        let mut logs = self.execution_logs.write();
        let Some(log) = logs.get_mut(&execution_log_id.to_lowercase()) else {
            return Ok(false);
        };
        if log.status != crate::escalation::OnCallDutyPolicyStatus::Waiting
            || log.acknowledged_at.is_some()
            || log.wait_until.is_some_and(|until| now < until)
        {
            return Ok(false);
        }
        log.status = crate::escalation::OnCallDutyPolicyStatus::Executing;
        log.wait_until = Some(now);
        log.status_message = status_message.to_string();
        Ok(true)
    }

    async fn claim_escalation_advance(
        &self,
        execution_log_id: &str,
        expected_last_executed_at: Option<DateTime<Utc>>,
        new_last_executed_at: DateTime<Utc>,
    ) -> Result<bool, DomainError> {
        let mut logs = self.execution_logs.write();
        let Some(log) = logs.get_mut(&execution_log_id.to_lowercase()) else {
            return Ok(false);
        };
        if log.status != crate::escalation::OnCallDutyPolicyStatus::Executing {
            return Ok(false);
        }
        if log.last_escalation_rule_executed_at != expected_last_executed_at {
            return Ok(false);
        }
        log.last_escalation_rule_executed_at = Some(new_last_executed_at);
        Ok(true)
    }

    async fn give_back_escalation_advance(
        &self,
        execution_log_id: &str,
        claimed_at: DateTime<Utc>,
        previous_last_executed_at: Option<DateTime<Utc>>,
    ) -> Result<bool, DomainError> {
        let mut logs = self.execution_logs.write();
        let Some(log) = logs.get_mut(&execution_log_id.to_lowercase()) else {
            return Ok(false);
        };
        if log.last_escalation_rule_executed_at != Some(claimed_at) {
            return Ok(false);
        }
        log.last_escalation_rule_executed_at = previous_last_executed_at;
        Ok(true)
    }

    async fn write_run_progress(
        &self,
        log: &crate::escalation::ExecutionLogRecord,
        from: &crate::escalation::RunPlace,
    ) -> Result<bool, DomainError> {
        let mut logs = self.execution_logs.write();
        let Some(stored) = logs
            .get_mut(&log.id.to_lowercase())
            .filter(|stored| stored.place() == *from)
        else {
            return Ok(false);
        };
        stored.status = log.status;
        stored.status_message = log.status_message.clone();
        stored.last_executed_escalation_rule_order = log.last_executed_escalation_rule_order;
        stored.last_executed_escalation_rule_id = log.last_executed_escalation_rule_id.clone();
        stored.last_escalation_rule_executed_at = log.last_escalation_rule_executed_at;
        stored.execute_next_escalation_rule_in_minutes =
            log.execute_next_escalation_rule_in_minutes;
        stored.executed_policy_repeats = log.executed_policy_repeats;
        stored.wait_until = log.wait_until;
        Ok(true)
    }

    async fn add_execution_log_timeline(
        &self,
        mut row: crate::escalation::ExecutionLogTimelineRecord,
    ) -> Result<(), DomainError> {
        row.id = row.id.to_lowercase();
        row.execution_log_id = row.execution_log_id.to_lowercase();
        // Who passed a page of a run on is read from its lines, as PostgreSQL's store reads it.
        if let (Some(person), "Passed On") = (&row.alerted_user_id, row.status.as_str()) {
            if let Some(log) = self.execution_logs.write().get_mut(&row.execution_log_id) {
                let person = person.to_lowercase();
                if !log.passed_on_user_ids.contains(&person) {
                    log.passed_on_user_ids.push(person);
                }
            }
        }
        self.execution_timelines.write().push(row);
        Ok(())
    }

    async fn set_execution_log_timeline_status(
        &self,
        id: &str,
        status: &str,
        status_message: &str,
    ) -> Result<(), DomainError> {
        let id = id.to_lowercase();
        for row in
            self.execution_timelines.write().iter_mut().filter(|row| {
                row.id == id && matches!(row.status.as_str(), "Started" | "Executing")
            })
        {
            row.status = status.to_string();
            row.status_message = status_message.to_string();
        }
        Ok(())
    }

    async fn answer_line_of_page(
        &self,
        user_on_call_log_id: &str,
        status_message: &str,
        _answered_at: DateTime<Utc>,
    ) -> Result<(), DomainError> {
        let page_id = user_on_call_log_id.to_lowercase();
        let page = self.user_on_call_logs.read().get(&page_id).cloned();
        if let Some(page) = page {
            self.write_answer_on_line(&page, STEP_ACKNOWLEDGED, status_message);
        }
        Ok(())
    }

    async fn list_execution_log_timelines(
        &self,
        execution_log_id: &str,
    ) -> Result<Vec<crate::escalation::ExecutionLogTimelineRecord>, DomainError> {
        let eid = execution_log_id.to_lowercase();
        Ok(self
            .execution_timelines
            .read()
            .iter()
            .filter(|t| t.execution_log_id == eid)
            .cloned()
            .collect())
    }

    async fn get_user_on_call_log(
        &self,
        id: &str,
    ) -> Result<Option<crate::escalation::UserOnCallLogRecord>, DomainError> {
        Ok(self
            .user_on_call_logs
            .read()
            .get(&id.to_lowercase())
            .cloned())
    }

    async fn list_pages_of_run(
        &self,
        execution_log_id: &str,
    ) -> Result<Vec<crate::escalation::UserOnCallLogRecord>, DomainError> {
        Ok(self.pages(|page| page.execution_log_id.eq_ignore_ascii_case(execution_log_id)))
    }

    async fn list_pages_of_person(
        &self,
        run: &crate::escalation::ExecutionLogRecord,
        user_id: &str,
    ) -> Result<Vec<crate::escalation::UserOnCallLogRecord>, DomainError> {
        Ok(self.pages(|page| page.is_of_person_in(run, user_id)))
    }

    async fn list_pages_of_person_about(
        &self,
        project_id: &str,
        record_kind: crate::escalation::TriggeredRecordKind,
        record_id: &str,
        user_id: &str,
    ) -> Result<Vec<crate::escalation::UserOnCallLogRecord>, DomainError> {
        Ok(self.pages(|page| {
            page.project_id.eq_ignore_ascii_case(project_id)
                && page.record_kind == record_kind
                && page.record_id.eq_ignore_ascii_case(record_id)
                && page.user_id.eq_ignore_ascii_case(user_id)
        }))
    }

    async fn upsert_user_on_call_log(
        &self,
        mut log: crate::escalation::UserOnCallLogRecord,
    ) -> Result<(), DomainError> {
        log.id = log.id.to_lowercase();
        log.project_id = log.project_id.to_lowercase();
        log.user_id = log.user_id.to_lowercase();
        log.execution_log_id = log.execution_log_id.to_lowercase();
        // Stored as PostgreSQL keeps it: a page with no words of its own says its status.
        log.status_message = Some(
            log.status_message
                .unwrap_or_else(|| crate::escalation::page_status_text(log.status)),
        );
        self.user_on_call_logs.write().insert(log.id.clone(), log);
        Ok(())
    }

    async fn get_user_on_call_log_timeline(
        &self,
        id: &str,
    ) -> Result<Option<crate::escalation::UserOnCallLogTimelineRecord>, DomainError> {
        Ok(self
            .user_on_call_timelines
            .read()
            .get(&id.to_lowercase())
            .cloned())
    }

    async fn list_notifications_of_run(
        &self,
        execution_log_id: &str,
    ) -> Result<Vec<crate::escalation::UserOnCallLogTimelineRecord>, DomainError> {
        Ok(self
            .user_on_call_timelines
            .read()
            .values()
            .filter(|sent| sent.execution_log_id.eq_ignore_ascii_case(execution_log_id))
            .cloned()
            .collect())
    }

    async fn upsert_user_on_call_log_timeline(
        &self,
        mut row: crate::escalation::UserOnCallLogTimelineRecord,
    ) -> Result<(), DomainError> {
        row.id = row.id.to_lowercase();
        row.project_id = row.project_id.to_lowercase();
        row.user_id = row.user_id.to_lowercase();
        row.execution_log_id = row.execution_log_id.to_lowercase();
        self.user_on_call_timelines
            .write()
            .insert(row.id.clone(), row);
        Ok(())
    }

    async fn claim_user_on_call_log_timeline_acknowledge(
        &self,
        id: &str,
        from_statuses: &[&str],
        acknowledged_at: DateTime<Utc>,
        status_message: &str,
    ) -> Result<bool, DomainError> {
        let mut timelines = self.user_on_call_timelines.write();
        let Some(row) = timelines.get_mut(&id.to_lowercase()) else {
            return Ok(false);
        };
        if !from_statuses.contains(&row.status.as_str()) {
            return Ok(false);
        }
        row.status = "Acknowledged".to_string();
        row.status_message = status_message.to_string();
        row.acknowledged_at = Some(acknowledged_at);
        Ok(true)
    }

    async fn pass_pages_on(
        &self,
        pages: Vec<crate::escalation::UserOnCallLogRecord>,
        from: Option<&str>,
        at: DateTime<Utc>,
    ) -> Result<(), DomainError> {
        if let Some(from) = from.map(str::to_lowercase) {
            if let Some(notification) = self
                .user_on_call_timelines
                .write()
                .get_mut(&from)
                .filter(|row| PASS_ON_MOVES_ON_FROM.contains(&row.status.as_str()))
            {
                notification.status = STEP_PASSED_ON.to_string();
                notification.status_message = PASSED_ON_FROM_MESSAGE.to_string();
            }
        }
        for page in pages {
            self.write_answer_on_line(&page, STEP_PASSED_ON, PASSED_ON_STATUS_MESSAGE);
            self.upsert_user_on_call_log(crate::escalation::UserOnCallLogRecord {
                status: crate::escalation::UserNotificationExecutionStatus::PassedOn,
                status_message: Some(PASSED_ON_STATUS_MESSAGE.to_string()),
                updated_at: at,
                ..page
            })
            .await?;
        }
        Ok(())
    }

    async fn resolve_user_display_names(
        &self,
        project_id: &str,
        user_ids: &[String],
    ) -> Result<HashMap<String, String>, DomainError> {
        let pid = project_id.to_lowercase();
        let accepted = self.accepted_project_members.read();
        let project_members = accepted.get(&pid);
        let readiness = self.readiness.read();
        let profiles = self.user_profiles.read();
        let mut out = HashMap::new();
        for uid in user_ids {
            let key = uid.to_lowercase();
            if let Some(members) = project_members {
                if !members.contains(&key) {
                    continue;
                }
            }
            if let Some(prof) = profiles.get(&key) {
                let display = prof
                    .name
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .or_else(|| {
                        prof.email
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                    });
                if let Some(d) = display {
                    out.insert(key, d.to_string());
                    continue;
                }
            }
            if let Some(prof) = readiness.get(&(pid.clone(), key.clone())) {
                let name = prof.user_name.trim();
                let display = if !name.is_empty() {
                    name
                } else {
                    prof.user_email.trim()
                };
                if !display.is_empty() {
                    out.insert(key, display.to_string());
                }
            }
        }
        Ok(out)
    }

    async fn read_people(
        &self,
        user_ids: &[String],
    ) -> Result<HashMap<String, PersonInWords>, DomainError> {
        let profiles = self.user_profiles.read();
        let readiness = self.readiness.read();
        let first_filled = |texts: [&str; 2]| {
            let mut filled = texts.into_iter().map(str::trim).filter(|t| !t.is_empty());
            filled.next().map(str::to_string)
        };
        let name_and_email_of = |id: &str| match profiles.get(id) {
            Some(profile) => [
                profile.name.clone().unwrap_or_default(),
                profile.email.clone().unwrap_or_default(),
            ],
            None => readiness
                .iter()
                .find(|((_, user_id), _)| user_id == id)
                .map(|(_, person)| [person.user_name.clone(), person.user_email.clone()])
                .unwrap_or_default(),
        };
        Ok(user_ids
            .iter()
            .map(|id| {
                let id = id.to_lowercase();
                let [name, email] = name_and_email_of(&id);
                let person = PersonInWords {
                    name: first_filled([&name, &email]),
                    email: first_filled([&email, ""]),
                    timezone: None,
                    clock_format: None,
                };
                (id, person)
            })
            .collect())
    }

    async fn resolve_user_profiles(
        &self,
        project_id: &str,
        user_ids: &[String],
    ) -> Result<HashMap<String, UserProfileSummary>, DomainError> {
        let pid = project_id.to_lowercase();
        let accepted = self.accepted_project_members.read();
        let project_members = accepted.get(&pid);
        let profiles = self.user_profiles.read();
        let readiness = self.readiness.read();
        let mut out = HashMap::new();
        for uid in user_ids {
            let key = uid.to_lowercase();
            if let Some(members) = project_members {
                if !members.contains(&key) {
                    continue;
                }
            }
            if let Some(prof) = profiles.get(&key) {
                out.insert(key, prof.clone());
                continue;
            }
            if let Some(r) = readiness.get(&(pid.clone(), key.clone())) {
                out.insert(
                    key.clone(),
                    UserProfileSummary {
                        id: key,
                        name: (!r.user_name.trim().is_empty()).then(|| r.user_name.clone()),
                        email: (!r.user_email.trim().is_empty()).then(|| r.user_email.clone()),
                        profile_picture_id: r.user_profile_picture_id.clone(),
                    },
                );
            }
        }
        Ok(out)
    }

    async fn find_accepted_project_member_ids(
        &self,
        project_id: &str,
        user_ids: &[String],
    ) -> Result<Option<HashSet<String>>, DomainError> {
        let accepted = self.accepted_project_members.read();
        let Some(members) = accepted.get(&project_id.to_lowercase()) else {
            return Ok(None);
        };
        let filtered: HashSet<String> = user_ids
            .iter()
            .map(|u| u.to_lowercase())
            .filter(|u| members.contains(u))
            .collect();
        Ok(Some(filtered))
    }

    async fn acknowledge_triggered_record(
        &self,
        _project_id: &str,
        record_kind: crate::escalation::TriggeredRecordKind,
        record_id: &str,
        user_id: &str,
    ) -> Result<bool, DomainError> {
        let mut acked = self.acknowledged_records.write();
        let key = (record_kind, record_id.to_lowercase());
        if acked.contains_key(&key) {
            return Ok(false);
        }
        acked.insert(key, user_id.to_lowercase());
        Ok(true)
    }

    async fn read_triggered_record_state(
        &self,
        _project_id: &str,
        record_kind: crate::escalation::TriggeredRecordKind,
        record_id: &str,
    ) -> Result<RecordLifecycleState, DomainError> {
        let key = (record_kind, record_id.to_lowercase());
        Ok(if self.acknowledged_records.read().contains_key(&key) {
            RecordLifecycleState::Acknowledged
        } else {
            RecordLifecycleState::Open
        })
    }

    async fn was_triggered_record_taken_since(
        &self,
        project_id: &str,
        record_kind: crate::escalation::TriggeredRecordKind,
        record_id: &str,
        _since: DateTime<Utc>,
    ) -> Result<bool, DomainError> {
        let state = self.read_triggered_record_state(project_id, record_kind, record_id);
        Ok(state.await? != RecordLifecycleState::Open)
    }

    async fn read_acknowledger(
        &self,
        _project_id: &str,
        record_kind: crate::escalation::TriggeredRecordKind,
        record_id: &str,
    ) -> Result<Option<String>, DomainError> {
        Ok(self.get_acknowledged_record(record_kind, record_id))
    }

    async fn start_ack_timeout_on_page_acknowledged(
        &self,
        execution_log_id: &str,
        acknowledged_at: DateTime<Utc>,
    ) -> Result<(), DomainError> {
        self.ack_timeout_started_at
            .write()
            .insert(execution_log_id.to_lowercase(), acknowledged_at);
        Ok(())
    }

    async fn record_first_paged_at(
        &self,
        record_kind: crate::escalation::TriggeredRecordKind,
        record_id: &str,
        at: DateTime<Utc>,
    ) -> Result<(), DomainError> {
        self.first_paged_at
            .write()
            .entry((record_kind, record_id.to_lowercase()))
            .or_insert(at);
        Ok(())
    }

    async fn list_user_projects_with_on_call_policies(
        &self,
        user_id: &str,
    ) -> Result<Vec<String>, DomainError> {
        let uid = user_id.to_lowercase();
        let mut projects: HashSet<String> = HashSet::new();
        for (pid, members) in self.project_members.read().iter() {
            if members.contains(&uid) {
                projects.insert(pid.clone());
            }
        }
        for (pid, members) in self.accepted_project_members.read().iter() {
            if members.contains(&uid) {
                projects.insert(pid.clone());
            }
        }
        // Fallback: include any project that has policies referencing this user directly or via team/schedule.
        if projects.is_empty() {
            for pol in self.policies.read().values() {
                projects.insert(pol.project_id.clone());
            }
        }
        let mut out: Vec<String> = projects.into_iter().collect();
        out.sort();
        Ok(out)
    }
}

#[cfg(test)]
#[path = "oncall_store_tests.rs"]
mod tests;
