//! A direct page (Node's `OnCallDutyPolicyExecutionLogService.startDirectPage` and
//! `OnCallDutyPolicyEscalationRuleService.startDirectPage`, `Types/OnCallDutyPolicy/OnCallDirectPage`):
//! the people, the accepted members of the teams and whoever is on call now in the schedules it
//! names, paged all at once about one incident or one alert, with no on-call policy behind them.
//!
//! The page is a run like a policy's - a run that names no policy, with a line on its timeline
//! for everybody it paged or could not - so everything that follows a run follows it: each
//! person's own notification rules decide how they are reached (the dispatcher runs them),
//! acknowledging the page acknowledges the record, and the record's feed says who was paged.
//!
//! OneUptime's own write: whoever starts it has decided who may page these people about this
//! record - a workflow's Page step, the automatic security response. It hands back the run and
//! who was paged and who was not, and why. A page that reaches nobody is still a run, ended at
//! once, so the record says a page was tried and why it reached nobody.

use super::targets::{NamedTargets, SkipReason, SkippedTarget, TargetPerson, TargetStep};
use super::{
    EscalationEngine, ExecutionLogRecord, OnCallDutyPolicyStatus, PersonPaged, PersonToPage,
    TriggeredRecordKind, UserNotificationExecutionStatus,
};
use crate::policy_runs::execute_pending::RecordLifecycleState;
use crate::schedule_math::UserOverrideRecord;
use crate::state::DomainError;
use chrono::{DateTime, Duration, Utc};
use ou_delivery_ledger::timing;
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// The most people, teams and on-call schedules a page names (`MAX_ON_CALL_DIRECT_PAGE_TARGETS`).
pub const MAX_DIRECT_PAGE_TARGETS: usize = 100;

/// How long a direct page waits for somebody to acknowledge before its run ends as "nobody
/// acknowledged", as long as a new escalation rule waits before the next level is paged
/// (`ON_CALL_DIRECT_PAGE_ACKNOWLEDGE_WAIT_IN_MINUTES`). A page is over once each person's rules
/// have sent everything they had to send - for somebody whose one rule sends an SMS at once, a
/// minute in - and ending the run then would say nobody acknowledged before anybody could have.
pub const DIRECT_PAGE_ACKNOWLEDGE_WAIT_MINUTES: i64 = 30;

/// For how long somebody who could not be sent a page about a record is taken not to be reached by
/// another one ([`EscalationEngine::can_page_again`]).
const NOT_SENT_COUNTS_FOR_MINUTES: i64 = 5;

/// Whether a direct page whose paging started at `paging_started_at` has waited
/// [`DIRECT_PAGE_ACKNOWLEDGE_WAIT_MINUTES`] for somebody to acknowledge by `at`
/// (`hasOnCallDirectPageWaitedForAcknowledgement`).
pub fn has_direct_page_waited_for_acknowledgement(
    paging_started_at: DateTime<Utc>,
    at: DateTime<Utc>,
) -> bool {
    at - paging_started_at >= Duration::minutes(DIRECT_PAGE_ACKNOWLEDGE_WAIT_MINUTES)
}

/// The statuses of a person's page that keep a direct page open, as they are stored
/// (`ON_CALL_DIRECT_PAGE_STATUSES_STILL_OUT`): its notifications are still going out, or it is
/// merged into the person's open page from another run and waits on it - it takes the page over
/// should that one end without their answer. The statuses of a page still sending
/// ([`super::UserNotificationExecutionStatus::is_sending`]).
pub const DIRECT_PAGE_STATUSES_STILL_OUT: [&str; 4] =
    ["Scheduled", "Started", "Executing", "Already Paged"];

/// A direct page's run as its paging starts (`ON_CALL_RUN_PAGING_STARTED_MESSAGE`).
pub const DIRECT_PAGE_PAGING_STARTED_MESSAGE: &str = "Paging started...";

/// A direct page's run that paged nobody, ended at once (`ON_CALL_DIRECT_PAGE_NOBODY_PAGED_MESSAGE`).
pub const DIRECT_PAGE_NOBODY_PAGED_MESSAGE: &str = "Nobody was paged.";

/// A direct page's run that failed as it paged, where what failed is not the caller's to read:
/// the store's error is in the log (`startDirectPage`'s own words).
pub const DIRECT_PAGE_FAILED_MESSAGE: &str =
    "Error occurred while paging the people this page names.";

/// What a direct page's run says while the pages it sent are out
/// (`getOnCallDirectPagePagingMessage`).
pub fn direct_page_paging_message(paged: usize) -> String {
    if paged == 1 {
        "1 person was paged.".to_string()
    } else {
        format!("{paged} people were paged.")
    }
}

/// What a direct page is about: one incident or one alert. Its people are reached through their
/// rules for that kind of record, and acknowledging the page acknowledges it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DirectPageAbout {
    /// An incident (`triggeredByIncidentId`, `Incident Created`).
    Incident {
        /// The incident.
        id: String,
    },
    /// An alert (`triggeredByAlertId`, `Alert Created`).
    Alert {
        /// The alert.
        id: String,
    },
}

impl DirectPageAbout {
    fn record(&self) -> (TriggeredRecordKind, String) {
        match self {
            Self::Incident { id } => (TriggeredRecordKind::Incident, id.to_lowercase()),
            Self::Alert { id } => (TriggeredRecordKind::Alert, id.to_lowercase()),
        }
    }
}

/// Who a direct page names (`OnCallDirectPageTargets`): at least one of them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DirectPageTargets {
    /// People.
    pub user_ids: Vec<String>,
    /// Teams: each of their accepted members.
    pub team_ids: Vec<String>,
    /// On-call schedules: whoever is on call in each now.
    pub schedule_ids: Vec<String>,
}

impl DirectPageTargets {
    /// How many targets it names, of every kind (`countOnCallDirectPageTargets`).
    pub fn count(&self) -> usize {
        self.user_ids.len() + self.team_ids.len() + self.schedule_ids.len()
    }

    fn named(&self) -> NamedTargets<'_> {
        NamedTargets {
            team_ids: &self.team_ids,
            user_ids: &self.user_ids,
            schedule_ids: &self.schedule_ids,
            ..NamedTargets::default()
        }
    }
}

/// The person a page is asked for by, as the run says it: whoever it pages is told who paged
/// them, and what they wrote.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DirectPageAsk {
    /// The person; none when a workflow, an API key or OneUptime itself pages.
    pub user_id: Option<String>,
    /// What they wrote to the people they page about a record that is there already: one line.
    pub message: Option<String>,
}

/// The workflow whose step pages, as the run names it (`triggeredByWorkflowId`,
/// `triggeredByWorkflowName`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectPageWorkflow {
    /// The workflow.
    pub id: String,
    /// Its name now: what the run's feed entries and chat message say paged.
    pub name: String,
}

/// A direct page to start ([`EscalationEngine::start_direct_page`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectPageRequest {
    /// The project.
    pub project_id: String,
    /// The incident or the alert it pages about.
    pub about: DirectPageAbout,
    /// The record's title: what the people paged are told it is about.
    pub title: String,
    /// Who it pages.
    pub targets: DirectPageTargets,
    /// Who asked for the page, and what they wrote.
    pub asked: DirectPageAsk,
    /// The workflow whose step pages; none when a person or OneUptime itself does.
    pub workflow: Option<DirectPageWorkflow>,
    /// Pages its people as observers (`OnCallObserverPage`): kept informed, and answering
    /// only says they have seen it.
    pub is_observer_page: bool,
}

/// One person a direct page paged (`OnCallPagedTarget`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectPagePaged {
    /// Who was paged.
    pub user_id: String,
    /// Whom they cover, when a user override sent the page to them.
    pub covering_for_user_id: Option<String>,
    /// The team they were paged as a member of, when they were.
    pub team_id: Option<String>,
    /// The schedule they are on call in, when that is why they were paged.
    pub schedule_id: Option<String>,
    /// The run whose open page about the record reaches them for this one, when their page was
    /// merged into it (`OnCallPageMerge`); none when this page reached them itself.
    pub already_paged_by_execution_log_id: Option<String>,
}

/// Why somebody, or some target, was not paged (`OnCallNotPagedReason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DirectPageNotPagedReason {
    /// Away with nobody named to cover: a user override that skips them.
    Away,
    /// Not a member of the project now: they left, or never accepted.
    NotAProjectMember,
    /// A schedule with nobody on call now.
    NobodyOnCall,
    /// A team with no accepted member.
    EmptyTeam,
    /// Handed a page that could not go out: none of their notification rules or methods
    /// reached them. Node counted them as paged; nobody was told, so here they are not.
    PageNotSent,
}

/// One person, team or schedule a direct page did not page, and why (`OnCallNotPagedTarget`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectPageNotPaged {
    /// Why.
    pub reason: DirectPageNotPagedReason,
    /// The person, when it is one.
    pub user_id: Option<String>,
    /// The team, when it names one.
    pub team_id: Option<String>,
    /// The schedule, when it names one.
    pub schedule_id: Option<String>,
    /// Away: until when.
    pub away_until: Option<DateTime<Utc>>,
}

/// What a direct page came to (`OnCallPagingOutcome`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DirectPageOutcome {
    /// Everybody paged, once each, in the order they were paged.
    pub paged: Vec<DirectPagePaged>,
    /// Who and what was not paged.
    pub not_paged: Vec<DirectPageNotPaged>,
    /// A schedule among the targets had nobody on call.
    pub had_schedule_gap: bool,
}

/// A direct page's run and what came of it (`OnCallDirectPageRun`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectPageRun {
    /// The run (`OnCallDutyPolicyExecutionLog`).
    pub execution_log_id: String,
    /// Who was paged and who was not.
    pub outcome: DirectPageOutcome,
}

/// What a direct page tells whoever asked for it about a target it did not page. Somebody it
/// reached through another target is no such target, and nobody has escalated a page that is
/// only starting.
fn not_paged(skipped: SkippedTarget) -> Option<DirectPageNotPaged> {
    let (reason, away_until) = match skipped.reason {
        SkipReason::Away(until) => (DirectPageNotPagedReason::Away, Some(until)),
        SkipReason::NotAProjectMember => (DirectPageNotPagedReason::NotAProjectMember, None),
        SkipReason::NobodyOnCall | SkipReason::NobodyNextInRotation => {
            (DirectPageNotPagedReason::NobodyOnCall, None)
        }
        SkipReason::EmptyTeam => (DirectPageNotPagedReason::EmptyTeam, None),
        SkipReason::PassedOn | SkipReason::NamedAlready => return None,
    };
    Some(DirectPageNotPaged {
        reason,
        user_id: skipped.user_id,
        team_id: skipped.through.team_id,
        schedule_id: skipped.through.schedule_id,
        away_until,
    })
}

impl EscalationEngine {
    /// Starts a direct page (`OnCallDutyPolicyExecutionLogService.startDirectPage`): writes its
    /// run - no policy, paging as it starts, the workflow that started it - pages its targets,
    /// and ends the run as `Executing` while the pages it sent are out, or at once as one that
    /// reached nobody.
    ///
    /// # Errors
    ///
    /// [`DomainError::BadData`] for a page that names nobody or more than
    /// [`MAX_DIRECT_PAGE_TARGETS`] targets, before anything is written; the store's error for a
    /// write that failed. A page that failed once its run was written leaves the run in error,
    /// saying why, rather than paging as it never will.
    pub async fn start_direct_page(
        &self,
        request: DirectPageRequest,
    ) -> Result<DirectPageRun, DomainError> {
        let target_count = request.targets.count();
        if target_count == 0 {
            return Err(DomainError::BadData(
                "A page needs somebody to page: a person, a team or an on-call schedule."
                    .to_string(),
            ));
        }
        if target_count > MAX_DIRECT_PAGE_TARGETS {
            return Err(DomainError::BadData(format!(
                "A page names at most {MAX_DIRECT_PAGE_TARGETS} people, teams and on-call schedules. This one names {target_count}."
            )));
        }

        let now = self.clock.now();
        let (record_kind, record_id) = request.about.record();
        let (workflow_id, workflow_name) = match request.workflow {
            Some(workflow) => (Some(workflow.id), Some(workflow.name)),
            None => (None, None),
        };
        // Paging as it is written, from now: how long it has waited for somebody to acknowledge
        // is counted from here.
        let mut run = ExecutionLogRecord {
            id: Uuid::now_v7().to_string(),
            project_id: request.project_id.to_lowercase(),
            on_call_duty_policy_id: String::new(),
            record_kind,
            record_id,
            trigger_title: request.title,
            status: OnCallDutyPolicyStatus::Started,
            status_message: DIRECT_PAGE_PAGING_STARTED_MESSAGE.to_string(),
            last_executed_escalation_rule_order: 0,
            last_executed_escalation_rule_id: None,
            last_escalation_rule_executed_at: Some(now),
            execute_next_escalation_rule_in_minutes: 0,
            executed_policy_repeats: 0,
            user_notification_event_count: 0,
            wait_until: None,
            acknowledged_by_user_id: None,
            acknowledged_at: None,
            created_at: now,
            passed_on_user_ids: Vec::new(),
            is_test_page: false,
            test_page_record_kind: None,
            test_page_severity_id: None,
            started_by_user_id: request.asked.user_id.clone(),
            walks_escalation: false,
            is_observer_page: request.is_observer_page,
            triggered_by_workflow_id: workflow_id,
            triggered_by_workflow_name: workflow_name,
            triggered_by_user_id: None,
            page_again_number: 0,
        };
        self.oncall_store
            .start_direct_page_run(run.clone(), request.asked.message.as_deref())
            .await?;

        let page_start =
            timing::current_page_start().unwrap_or_else(|| timing::start_page(None, now));
        let outcome = match timing::run_in_page_start(
            page_start,
            self.page_direct_targets(&mut run, &request.targets, now),
        )
        .await
        {
            Ok(outcome) => outcome,
            Err(err) => {
                // The run says what went wrong rather than paging until it is timed out; whoever
                // asked for the page is told as well.
                run.status = OnCallDutyPolicyStatus::Error;
                run.status_message = match &err {
                    DomainError::BadData(message) => message.clone(),
                    _ => DIRECT_PAGE_FAILED_MESSAGE.to_string(),
                };
                if let Err(write_err) = self.oncall_store.upsert_execution_log(run.clone()).await {
                    tracing::error!(
                        execution_log_id = %run.id,
                        error = %write_err,
                        "Could not write that a direct page failed"
                    );
                }
                return Err(err);
            }
        };

        // Somebody was paged: the run stays open until the record is acknowledged, or until
        // their pages are over and it has waited for an answer (the worker's
        // `end_direct_page_if_its_pages_are_over`). Nobody was: it is over, and says so. An
        // answer given while it still paged ended it already.
        let paging = run.place();
        if outcome.paged.is_empty() {
            run.status = OnCallDutyPolicyStatus::ExecutionCompletedNoOneNotified;
            run.status_message = DIRECT_PAGE_NOBODY_PAGED_MESSAGE.to_string();
        } else {
            run.status = OnCallDutyPolicyStatus::Executing;
            run.status_message = direct_page_paging_message(outcome.paged.len());
        }
        self.oncall_store.write_run_progress(&run, &paging).await?;

        Ok(DirectPageRun {
            execution_log_id: run.id,
            outcome,
        })
    }

    /// Whether `request`, about a record that was paged about before, would reach anybody now.
    /// It would not once somebody acknowledged or resolved the record, nor while each of the
    /// people it names is away or, a moment ago, could not be sent a page about it: starting it
    /// then leaves only one more run on the record that reached nobody.
    ///
    /// # Errors
    ///
    /// The store's error for a read that failed.
    pub async fn can_page_again(&self, request: &DirectPageRequest) -> Result<bool, DomainError> {
        let project_id = request.project_id.as_str();
        let (record_kind, record_id) = request.about.record();
        let state = self
            .oncall_store
            .read_triggered_record_state(project_id, record_kind, &record_id)
            .await?;
        if state != RecordLifecycleState::Open {
            return Ok(false);
        }
        let now = self.clock.now();
        let lately = now - Duration::minutes(NOT_SENT_COUNTS_FOR_MINUTES);
        let steps = self
            .direct_steps(project_id, request.targets.named(), now)
            .await?;
        for step in steps {
            let TargetStep::Page(person) = step else {
                continue;
            };
            let pages = self
                .oncall_store
                .list_pages_of_person_about(project_id, record_kind, &record_id, &person.user_id)
                .await?;
            let was_not_sent_lately = pages.iter().any(|page| {
                page.status == UserNotificationExecutionStatus::Error && page.created_at > lately
            });
            if !was_not_sent_lately {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// What a page to `named` with no policy behind it does about each of them at `now`: the
    /// project's global overrides decide who covers for whom, and a schedule's own for its turns.
    async fn direct_steps(
        &self,
        project_id: &str,
        named: NamedTargets<'_>,
        now: DateTime<Utc>,
    ) -> Result<Vec<TargetStep>, DomainError> {
        let overrides: Vec<UserOverrideRecord> = self
            .oncall_store
            .list_overrides(project_id)
            .await?
            .into_iter()
            .map(|stored| stored.record)
            .collect();
        let resolved = self
            .resolve_targets(project_id, None, named, &overrides, now)
            .await?;
        Ok(resolved.into_steps(&HashSet::new()))
    }

    /// Pages a direct page's targets (`OnCallDutyPolicyEscalationRuleService.startDirectPage`),
    /// as a level pages its own: every one of them gets a line on the run's timeline, paged or
    /// not.
    async fn page_direct_targets(
        &self,
        run: &mut ExecutionLogRecord,
        targets: &DirectPageTargets,
        now: DateTime<Utc>,
    ) -> Result<DirectPageOutcome, DomainError> {
        let steps = self
            .direct_steps(&run.project_id, targets.named(), now)
            .await?;

        let mut outcome = DirectPageOutcome::default();
        for step in steps {
            match step {
                TargetStep::Page(person) => {
                    self.page_direct_target(run, person, &mut outcome).await?;
                }
                TargetStep::Skip(skipped) => {
                    self.add_skip_line(run, None, &skipped, self.clock.now())
                        .await?;
                    outcome.had_schedule_gap |= skipped.reason == SkipReason::NobodyOnCall;
                    outcome.not_paged.extend(not_paged(skipped));
                }
            }
        }

        // When somebody was first told about the record: a page that went out, never one
        // merged into another run's (`FirstPagedAt`).
        let reached_anybody = outcome
            .paged
            .iter()
            .any(|paged| paged.already_paged_by_execution_log_id.is_none());
        if reached_anybody && !run.is_observer_page {
            self.keep_first_page(run, now).await;
        }
        Ok(outcome)
    }

    /// Whom a direct page to each of these schedules of the project goes to now, by schedule. A
    /// schedule nobody is on call in is left out.
    pub(crate) async fn on_call_in_schedules(
        &self,
        project_id: &str,
        schedule_ids: &[String],
    ) -> Result<HashMap<String, String>, DomainError> {
        let named = NamedTargets {
            schedule_ids,
            ..NamedTargets::default()
        };
        let steps = self
            .direct_steps(project_id, named, self.clock.now())
            .await?;
        let on_call = steps.into_iter().filter_map(|step| {
            let (user_id, through) = match step {
                TargetStep::Page(person) => (person.user_id, person.through),
                // On call in another of the schedules too.
                TargetStep::Skip(skipped) if skipped.reason == SkipReason::NamedAlready => {
                    (skipped.user_id?, skipped.through)
                }
                TargetStep::Skip(_) => return None,
            };
            Some((through.schedule_id?, user_id))
        });
        Ok(on_call.collect())
    }

    /// Pages one person of a direct page, and says in `outcome` whether it reached them.
    async fn page_direct_target(
        &self,
        run: &mut ExecutionLogRecord,
        target: TargetPerson,
        outcome: &mut DirectPageOutcome,
    ) -> Result<(), DomainError> {
        let person = PersonToPage {
            target: target.clone(),
            rule: None,
            level_started_at: None,
            line_id: None,
        };
        let paged = self.page_person(run, person, self.clock.now()).await?;
        let already_paged_by_execution_log_id = match paged {
            PersonPaged::Reached => None,
            PersonPaged::Merged {
                cover_execution_log_id,
            } => Some(cover_execution_log_id),
            PersonPaged::NotSent | PersonPaged::RunOver => {
                outcome.not_paged.push(DirectPageNotPaged {
                    reason: DirectPageNotPagedReason::PageNotSent,
                    user_id: Some(target.user_id),
                    team_id: target.through.team_id,
                    schedule_id: target.through.schedule_id,
                    away_until: None,
                });
                return Ok(());
            }
        };
        outcome.paged.push(DirectPagePaged {
            user_id: target.user_id,
            covering_for_user_id: target.covering_for_user_id,
            team_id: target.through.team_id,
            schedule_id: target.through.schedule_id,
            already_paged_by_execution_log_id,
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::escalation::UserNotificationExecutionStatus as Status;
    use chrono::TimeZone;

    #[test]
    fn the_run_says_how_many_people_were_paged() {
        assert_eq!(direct_page_paging_message(1), "1 person was paged.");
        assert_eq!(direct_page_paging_message(3), "3 people were paged.");
    }

    #[test]
    fn a_direct_page_waits_half_an_hour_for_an_answer() -> Result<(), Box<dyn std::error::Error>> {
        let started = Utc
            .with_ymd_and_hms(2026, 12, 19, 9, 0, 0)
            .single()
            .ok_or("no such moment")?;
        assert!(!has_direct_page_waited_for_acknowledgement(
            started,
            started + Duration::minutes(30) - Duration::milliseconds(1)
        ));
        assert!(has_direct_page_waited_for_acknowledgement(
            started,
            started + Duration::minutes(30)
        ));
        assert!(has_direct_page_waited_for_acknowledgement(
            started,
            started + Duration::hours(2)
        ));
        Ok(())
    }

    #[test]
    fn the_pages_that_keep_a_direct_page_open_are_the_ones_still_sending(
    ) -> Result<(), serde_json::Error> {
        for status in [
            Status::Scheduled,
            Status::Started,
            Status::Executing,
            Status::Completed,
            Status::Error,
            Status::PassedOn,
            Status::AlreadyPaged,
        ] {
            let stored = serde_json::to_value(status)?;
            let keeps_it_open = stored
                .as_str()
                .is_some_and(|stored| DIRECT_PAGE_STATUSES_STILL_OUT.contains(&stored));
            assert_eq!(keeps_it_open, status.is_sending(), "{stored}");
        }
        Ok(())
    }
}
