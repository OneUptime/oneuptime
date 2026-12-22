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

use super::{
    open_page_about_run_record, EscalationEngine, ExecutionLogRecord, ExecutionLogTimelineRecord,
    OnCallDutyPolicyStatus, PersonPaged, PersonToPage, TriggeredRecordKind, UserOnCallLogRecord,
};
use crate::paging_feed::text::ALREADY_PAGED_TIMELINE_MESSAGE;
use crate::schedule_math::{ScheduleResolution, UserOverrideRecord};
use crate::state::DomainError;
use chrono::{DateTime, Duration, Utc};
use ou_delivery_ledger::timing;
use std::collections::HashSet;
use uuid::Uuid;

/// The most people, teams and on-call schedules a page names (`MAX_ON_CALL_DIRECT_PAGE_TARGETS`).
pub const MAX_DIRECT_PAGE_TARGETS: usize = 100;

/// How long a direct page waits for somebody to acknowledge before its run ends as "nobody
/// acknowledged", as long as a new escalation rule waits before the next level is paged
/// (`ON_CALL_DIRECT_PAGE_ACKNOWLEDGE_WAIT_IN_MINUTES`). A page is over once each person's rules
/// have sent everything they had to send - for somebody whose one rule sends an SMS at once, a
/// minute in - and ending the run then would say nobody acknowledged before anybody could have.
pub const DIRECT_PAGE_ACKNOWLEDGE_WAIT_MINUTES: i64 = 30;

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

/// The line of a team a page names that nobody has joined
/// (`ON_CALL_DIRECT_PAGE_EMPTY_TEAM_TIMELINE_MESSAGE`).
pub const DIRECT_PAGE_EMPTY_TEAM_LINE: &str = "Skipped because this team has no members.";

/// The line of a page that found nobody to page at all
/// (`ON_CALL_DIRECT_PAGE_NOBODY_TO_PAGE_TIMELINE_MESSAGE`).
pub const DIRECT_PAGE_NOBODY_TO_PAGE_LINE: &str = "Skipped because there was nobody to page.";

/// The line of a schedule with nobody on call now (`NOBODY_ON_CALL_IN_SCHEDULE_TIMELINE_MESSAGE`).
pub const NOBODY_ON_CALL_IN_SCHEDULE_LINE: &str =
    "Skipped because no active users are found in this schedule.";

/// The line of somebody who is not a member of the project now
/// (`NOT_A_PROJECT_MEMBER_TIMELINE_MESSAGE`).
pub const NOT_A_PROJECT_MEMBER_LINE: &str =
    "Skipped because this user is not a member of the project.";

/// What a direct page's run says while the pages it sent are out
/// (`getOnCallDirectPagePagingMessage`).
pub fn direct_page_paging_message(paged: usize) -> String {
    if paged == 1 {
        "1 person was paged.".to_string()
    } else {
        format!("{paged} people were paged.")
    }
}

/// The line of somebody away until `until` with nobody named to cover for them
/// (`getAwayTimelineMessage`), the moment in UTC to the minute, as the feed reads it back.
pub fn away_line(until: DateTime<Utc>) -> String {
    format!(
        "Skipped because this user is away until {}, and nobody is named to cover for them.",
        until.format("%Y-%m-%d %H:%M UTC")
    )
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
    /// The workflow whose step pages; none when OneUptime itself does.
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

/// One of a page's targets, resolved: a person to page, or a team or schedule with nobody.
#[derive(Debug, Clone)]
enum Target {
    Person {
        /// Whom the target names.
        original_user_id: String,
        /// Who is paged for them: they, or whoever covers for them.
        recipient_user_id: String,
        team_id: Option<String>,
        schedule_id: Option<String>,
        /// Away with nobody to cover, until then.
        away_until: Option<DateTime<Utc>>,
    },
    ScheduleGap {
        schedule_id: String,
    },
    EmptyTeam {
        team_id: String,
    },
}

/// A line a page writes for a target it did not page (`writeSkipLine`).
#[derive(Debug, Default)]
struct SkipLine {
    message: String,
    user_id: Option<String>,
    team_id: Option<String>,
    schedule_id: Option<String>,
    overrided_by_user_id: Option<String>,
}

struct DirectPageDispatchContext<'a> {
    members: &'a Option<HashSet<String>>,
    open_pages: &'a [UserOnCallLogRecord],
    now: DateTime<Utc>,
}

/// The user override of `user_id` in force at `now` that decides for a page with no policy: the
/// project's global overrides only, another policy's own never (`getAwayOverrides`).
fn global_override_of<'a>(
    user_id: &str,
    overrides: &'a [UserOverrideRecord],
    now: DateTime<Utc>,
) -> Option<&'a UserOverrideRecord> {
    overrides
        .iter()
        .filter(|ov| {
            ov.ends_at > ov.starts_at
                && ov.applies_to_policy(None)
                && ov.override_user_id.eq_ignore_ascii_case(user_id)
                && ov.starts_at <= now
                && now < ov.ends_at
        })
        .min_by_key(|ov| (ov.precedence(), ov.starts_at))
}

/// A person a team or the page names, as paged (`resolveAlertRecipient`): whoever covers for
/// them, or - away with nobody named to cover - nobody, until the override ends. Applied once:
/// a cover's own override is not followed.
fn named_person(
    user_id: &str,
    team_id: Option<&str>,
    overrides: &[UserOverrideRecord],
    now: DateTime<Utc>,
) -> Target {
    let user_id = user_id.to_lowercase();
    let (recipient_user_id, away_until) = match global_override_of(&user_id, overrides, now) {
        Some(ov) if !ov.is_skip() => (
            ov.route_alerts_to_user_id
                .as_deref()
                .unwrap_or(&user_id)
                .to_lowercase(),
            None,
        ),
        Some(ov) => (user_id.clone(), Some(ov.ends_at)),
        None => (user_id.clone(), None),
    };
    Target::Person {
        original_user_id: user_id,
        recipient_user_id,
        team_id: team_id.map(str::to_lowercase),
        schedule_id: None,
        away_until,
    }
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
            id: Uuid::new_v4().to_string(),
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
            started_by_user_id: None,
            walks_escalation: false,
            is_observer_page: request.is_observer_page,
            triggered_by_workflow_id: workflow_id,
            triggered_by_workflow_name: workflow_name,
        };
        self.oncall_store.upsert_execution_log(run.clone()).await?;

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
        // `end_direct_page_if_its_pages_are_over`). Nobody was: it is over, and says so.
        if outcome.paged.is_empty() {
            run.status = OnCallDutyPolicyStatus::ExecutionCompletedNoOneNotified;
            run.status_message = DIRECT_PAGE_NOBODY_PAGED_MESSAGE.to_string();
        } else {
            run.status = OnCallDutyPolicyStatus::Executing;
            run.status_message = direct_page_paging_message(outcome.paged.len());
        }
        self.oncall_store.upsert_execution_log(run.clone()).await?;

        Ok(DirectPageRun {
            execution_log_id: run.id,
            outcome,
        })
    }

    /// Pages a direct page's targets (`OnCallDutyPolicyEscalationRuleService.startDirectPage`,
    /// `pageTargets`) in Node's order: the accepted members of each team, then the people named,
    /// then whoever is on call in each schedule. Resolved first and paged after, so whether each
    /// of them is a member of the project is read once for the whole page. Nobody who is not a
    /// member now is paged, nobody is paged twice, and every target gets a line on the run's
    /// timeline, paged or not.
    async fn resolve_direct_page_targets(
        &self,
        project_id: &str,
        targets: &DirectPageTargets,
        now: DateTime<Utc>,
    ) -> Result<Vec<Target>, DomainError> {
        // A page with no policy: the global overrides decide for its people.
        let overrides: Vec<UserOverrideRecord> = self
            .oncall_store
            .list_overrides(project_id)
            .await?
            .into_iter()
            .map(|stored| stored.record)
            .collect();

        let mut resolved: Vec<Target> = Vec::new();
        for team_id in &targets.team_ids {
            let members = self
                .oncall_store
                .get_team(team_id)
                .await?
                .filter(|team| team.project_id.eq_ignore_ascii_case(project_id))
                .map(|team| team.member_user_ids)
                .unwrap_or_default();
            if members.is_empty() {
                resolved.push(Target::EmptyTeam {
                    team_id: team_id.to_lowercase(),
                });
            }
            for member in &members {
                resolved.push(named_person(member, Some(team_id), &overrides, now));
            }
        }
        for user_id in &targets.user_ids {
            resolved.push(named_person(user_id, None, &overrides, now));
        }
        for schedule_id in &targets.schedule_ids {
            let schedule = self
                .oncall_store
                .get_schedule(schedule_id)
                .await?
                .filter(|schedule| schedule.project_id.eq_ignore_ascii_case(project_id));
            let on_call = match schedule {
                Some(schedule) => {
                    let layers = self.build_layer_inputs(&schedule).await?;
                    // The schedule applies its overrides itself: no second hop.
                    ScheduleResolution::current_on_call(&layers, &overrides, None, now)
                }
                None => None,
            };
            let schedule_id = schedule_id.to_lowercase();
            match on_call {
                Some(slice) => {
                    let recipient_user_id = slice.user_id.to_lowercase();
                    let covered = slice
                        .override_meta
                        .filter(|meta| !meta.is_skip)
                        .map(|meta| meta.original_user_id.to_lowercase());
                    resolved.push(Target::Person {
                        original_user_id: covered.unwrap_or_else(|| recipient_user_id.clone()),
                        recipient_user_id,
                        team_id: None,
                        schedule_id: Some(schedule_id),
                        away_until: None,
                    });
                }
                None => resolved.push(Target::ScheduleGap { schedule_id }),
            }
        }
        Ok(resolved)
    }

    async fn load_direct_page_members(
        &self,
        project_id: &str,
        resolved: &[Target],
    ) -> Option<HashSet<String>> {
        // Who is a member of the project now: one read for every recipient and everybody their
        // overrides cover. A read that failed pages as before rather than paging nobody.
        let mut people: Vec<String> = Vec::new();
        for target in resolved {
            if let Target::Person {
                original_user_id,
                recipient_user_id,
                ..
            } = target
            {
                people.push(recipient_user_id.clone());
                people.push(original_user_id.clone());
            }
        }
        people.sort();
        people.dedup();
        match self
            .oncall_store
            .find_accepted_project_member_ids(project_id, &people)
            .await
        {
            Ok(members) => members,
            Err(err) => {
                tracing::error!(
                    project_id = %project_id,
                    error = %err,
                    "Could not read project membership for a direct page; paging its recipients without the membership check."
                );
                None
            }
        }
    }

    async fn dispatch_resolved_direct_target(
        &self,
        run: &mut ExecutionLogRecord,
        target: Target,
        ctx: &DirectPageDispatchContext<'_>,
        handed_a_page: &mut HashSet<String>,
        outcome: &mut DirectPageOutcome,
    ) -> Result<(), DomainError> {
        let now = ctx.now;
        let is_member = |user_id: &str| {
            ctx.members
                .as_ref()
                .is_none_or(|members| members.contains(&user_id.to_lowercase()))
        };
        let (original_user_id, recipient_user_id, team_id, schedule_id) = match target {
            Target::ScheduleGap { schedule_id } => {
                outcome.had_schedule_gap = true;
                self.add_skip_line(
                    run,
                    SkipLine {
                        message: NOBODY_ON_CALL_IN_SCHEDULE_LINE.to_string(),
                        schedule_id: Some(schedule_id.clone()),
                        ..SkipLine::default()
                    },
                    now,
                )
                .await?;
                outcome.not_paged.push(DirectPageNotPaged {
                    reason: DirectPageNotPagedReason::NobodyOnCall,
                    user_id: None,
                    team_id: None,
                    schedule_id: Some(schedule_id),
                    away_until: None,
                });
                return Ok(());
            }
            Target::EmptyTeam { team_id } => {
                self.add_skip_line(
                    run,
                    SkipLine {
                        message: DIRECT_PAGE_EMPTY_TEAM_LINE.to_string(),
                        team_id: Some(team_id.clone()),
                        ..SkipLine::default()
                    },
                    now,
                )
                .await?;
                outcome.not_paged.push(DirectPageNotPaged {
                    reason: DirectPageNotPagedReason::EmptyTeam,
                    user_id: None,
                    team_id: Some(team_id),
                    schedule_id: None,
                    away_until: None,
                });
                return Ok(());
            }
            Target::Person {
                original_user_id,
                team_id,
                away_until: Some(until),
                ..
            } => {
                self.add_skip_line(
                    run,
                    SkipLine {
                        message: away_line(until),
                        user_id: Some(original_user_id.clone()),
                        team_id: team_id.clone(),
                        ..SkipLine::default()
                    },
                    now,
                )
                .await?;
                outcome.not_paged.push(DirectPageNotPaged {
                    reason: DirectPageNotPagedReason::Away,
                    user_id: Some(original_user_id),
                    team_id,
                    schedule_id: None,
                    away_until: Some(until),
                });
                return Ok(());
            }
            Target::Person {
                original_user_id,
                recipient_user_id,
                team_id,
                schedule_id,
                away_until: None,
            } => (original_user_id, recipient_user_id, team_id, schedule_id),
        };

        // Who is paged for this target, and on whose behalf.
        let mut paged_user_id = recipient_user_id.clone();
        let mut on_behalf_of = original_user_id.clone();
        if !is_member(&recipient_user_id) {
            let was_overridden = recipient_user_id != original_user_id;
            self.add_skip_line(
                run,
                SkipLine {
                    message: NOT_A_PROJECT_MEMBER_LINE.to_string(),
                    user_id: Some(recipient_user_id.clone()),
                    team_id: team_id.clone(),
                    schedule_id: schedule_id.clone(),
                    overrided_by_user_id: was_overridden.then(|| original_user_id.clone()),
                },
                now,
            )
            .await?;
            outcome.not_paged.push(DirectPageNotPaged {
                reason: DirectPageNotPagedReason::NotAProjectMember,
                user_id: Some(recipient_user_id.clone()),
                team_id: team_id.clone(),
                schedule_id: schedule_id.clone(),
                away_until: None,
            });
            // An override sent the page to somebody who left, but the person it covers is
            // still a member: they are paged themselves, rather than nobody.
            if !was_overridden || !is_member(&original_user_id) {
                return Ok(());
            }
            paged_user_id = original_user_id.clone();
            on_behalf_of = original_user_id;
        }

        // Somebody this page reached once already is not paged twice.
        if !handed_a_page.insert(paged_user_id.clone()) {
            self.add_skip_line(
                run,
                SkipLine {
                    message: ALREADY_PAGED_TIMELINE_MESSAGE.to_string(),
                    user_id: Some(paged_user_id),
                    team_id,
                    schedule_id,
                    overrided_by_user_id: None,
                },
                now,
            )
            .await?;
            return Ok(());
        }

        let covering_for_user_id = (paged_user_id != on_behalf_of).then_some(on_behalf_of);
        let cover = if run.is_observer_page {
            None
        } else {
            open_page_about_run_record(run, &paged_user_id, ctx.open_pages)
        };
        let person = PersonToPage {
            user_id: paged_user_id.clone(),
            rule: None,
            team_id: team_id.clone(),
            schedule_id: schedule_id.clone(),
            covering_for_user_id: covering_for_user_id.clone(),
        };
        let already_paged_by_execution_log_id =
            match self.page_person(run, person, cover, now).await? {
                PersonPaged::Reached => None,
                PersonPaged::Merged {
                    cover_execution_log_id,
                } => Some(cover_execution_log_id),
                PersonPaged::NotSent => {
                    outcome.not_paged.push(DirectPageNotPaged {
                        reason: DirectPageNotPagedReason::PageNotSent,
                        user_id: Some(paged_user_id),
                        team_id,
                        schedule_id,
                        away_until: None,
                    });
                    return Ok(());
                }
            };
        outcome.paged.push(DirectPagePaged {
            user_id: paged_user_id,
            covering_for_user_id,
            team_id,
            schedule_id,
            already_paged_by_execution_log_id,
        });
        Ok(())
    }

    async fn page_direct_targets(
        &self,
        run: &mut ExecutionLogRecord,
        targets: &DirectPageTargets,
        now: DateTime<Utc>,
    ) -> Result<DirectPageOutcome, DomainError> {
        let project_id = run.project_id.clone();
        let resolved = self
            .resolve_direct_page_targets(&project_id, targets, now)
            .await?;
        let members = self.load_direct_page_members(&project_id, &resolved).await;

        // The open pages these people have from another run about the record, which a page of
        // theirs here is merged into: never for an observer's page.
        let open_pages = if run.is_observer_page {
            Vec::new()
        } else {
            self.oncall_store
                .list_user_on_call_logs(&project_id)
                .await?
        };
        let ctx = DirectPageDispatchContext {
            members: &members,
            open_pages: &open_pages,
            now,
        };

        let mut outcome = DirectPageOutcome::default();
        let mut handed_a_page: HashSet<String> = HashSet::new();
        for target in resolved {
            self.dispatch_resolved_direct_target(
                run,
                target,
                &ctx,
                &mut handed_a_page,
                &mut outcome,
            )
            .await?;
        }

        // Nobody at all, and no line that says why: the timeline still says the page reached
        // nobody.
        if outcome.paged.is_empty() && outcome.not_paged.is_empty() {
            self.add_skip_line(
                run,
                SkipLine {
                    message: DIRECT_PAGE_NOBODY_TO_PAGE_LINE.to_string(),
                    ..SkipLine::default()
                },
                now,
            )
            .await?;
        }

        // When somebody was first told about the record: a page that went out, never one
        // merged into another run's (`FirstPagedAt`).
        let reached_anybody = outcome
            .paged
            .iter()
            .any(|paged| paged.already_paged_by_execution_log_id.is_none());
        if reached_anybody && !run.is_observer_page {
            if let Err(err) = self
                .oncall_store
                .record_first_paged_at(run.record_kind, &run.record_id, now)
                .await
            {
                tracing::error!(
                    execution_log_id = %run.id,
                    error = %err,
                    "Could not record when the record was first paged"
                );
            }
        }
        Ok(outcome)
    }

    /// Writes a line of the run for a target it did not page (`writeSkipLine`).
    async fn add_skip_line(
        &self,
        run: &ExecutionLogRecord,
        line: SkipLine,
        now: DateTime<Utc>,
    ) -> Result<(), DomainError> {
        self.oncall_store
            .add_execution_log_timeline(ExecutionLogTimelineRecord {
                id: Uuid::new_v4().to_string(),
                execution_log_id: run.id.clone(),
                project_id: run.project_id.clone(),
                on_call_duty_policy_id: String::new(),
                escalation_rule_id: None,
                escalation_rule_order: None,
                alerted_user_id: line.user_id,
                team_id: line.team_id,
                schedule_id: line.schedule_id,
                overrided_by_user_id: line.overrided_by_user_id,
                status: "Skipped".to_string(),
                status_message: line.message,
                is_skipped: true,
                created_at: now,
            })
            .await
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

    #[test]
    fn the_away_line_says_until_when_to_the_minute_in_utc() -> Result<(), Box<dyn std::error::Error>>
    {
        let until = Utc
            .with_ymd_and_hms(2026, 10, 17, 9, 0, 59)
            .single()
            .ok_or("no such moment")?;
        assert_eq!(
            away_line(until),
            "Skipped because this user is away until 2026-10-17 09:00 UTC, and nobody is named to cover for them."
        );
        Ok(())
    }

    fn override_of(user: &str, cover: Option<&str>, policy: Option<&str>) -> UserOverrideRecord {
        let starts_at = Utc::now() - chrono::Duration::hours(1);
        UserOverrideRecord {
            override_user_id: user.to_string(),
            route_alerts_to_user_id: cover.map(str::to_string),
            on_call_duty_policy_id: policy.map(str::to_string),
            starts_at,
            ends_at: starts_at + chrono::Duration::hours(4),
        }
    }

    #[test]
    fn a_person_is_covered_or_away_by_the_global_overrides_only() {
        let now = Utc::now();
        let covered = [override_of("ada", Some("grace"), None)];
        assert!(matches!(
            named_person("ADA", None, &covered, now),
            Target::Person { ref original_user_id, ref recipient_user_id, away_until: None, .. }
                if original_user_id == "ada" && recipient_user_id == "grace"
        ));
        let away = [override_of("ada", None, None)];
        assert!(matches!(
            named_person("ada", Some("TEAM"), &away, now),
            Target::Person { ref recipient_user_id, away_until: Some(_), team_id: Some(ref team), .. }
                if recipient_user_id == "ada" && team == "team"
        ));
        // Another policy's own override never decides for a page with no policy.
        let policy_only = [override_of("ada", Some("grace"), Some("policy"))];
        assert!(matches!(
            named_person("ada", None, &policy_only, now),
            Target::Person { ref recipient_user_id, away_until: None, .. } if recipient_user_id == "ada"
        ));
    }
}
