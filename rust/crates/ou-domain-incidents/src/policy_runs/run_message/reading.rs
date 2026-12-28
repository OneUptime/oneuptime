//! What an on-call run's message is written from (Node's `OnCallPolicyRunMessage.readRun`): the
//! run, its policy's levels, its steps and the notifications of its pages.

use super::run::{
    BesideRun, NotPaged, OnCallRun, OtherRun, PagedBy, PagedPerson, RecordTaken, RunOutcome,
    RunPager, RunWait, SkippedLevel,
};
use crate::escalation::{NOT_A_PROJECT_MEMBER_LINE, RUN_WENT_THROUGH_EVERY_RULE_MESSAGE};
use crate::paging_feed::channels::{channels_of_columns, is_out, CHANNEL_COLUMNS};
use crate::paging_feed::run_text::{
    is_everybody_passed_on, RUN_COMPLETED, RUN_COMPLETED_NO_ONE_NOTIFIED,
    RUN_ENDED_WHILE_WAITING_MESSAGE_START, RUN_ERROR, RUN_EXECUTING,
    RUN_RECORD_HANDLED_MESSAGE_START, RUN_WAITING,
};
use crate::paging_feed::text::{
    is_level_not_delivered, is_level_skipped_by_escalation, is_passed_on_skip_line, level_count,
    level_name, read_away_until, read_empty_level_line, read_merged_line, CoverKind,
    EmptyLevelLine, ALREADY_PAGED_TIMELINE_MESSAGE, STEP_ACKNOWLEDGED, STEP_ALREADY_PAGED,
    STEP_ERROR, STEP_NOTIFICATION_SENT, STEP_PASSED_ON, STEP_SKIPPED,
};
use crate::pg::pg_err;
use crate::policy_runs::acknowledgement_clocks::read_acknowledger;
use crate::policy_runs::execute_pending::{
    read_record_lifecycle_state, PendingRecordKind, RecordLifecycleState,
    POLICY_ARCHIVED_STOPPED_MESSAGE, POLICY_DELETED_STOPPED_MESSAGE,
};
use crate::policy_runs::page_endings::PAGE_ANSWERED_MESSAGE_START;
use crate::state::DomainError;
use chrono::{DateTime, Duration, DurationRound, Utc};
use ou_db_pg::workspace_messaging::{WorkspaceEventType, WorkspaceRecord};
use ou_model_hooks::feed::names_in_lines;
use ou_model_hooks::DashboardUrl;
use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::{Map, Value};
use sqlx::types::Json;
use sqlx::PgPool;
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// Somebody whose name and address OneUptime does not know (any more).
const SOMEONE: &str = "Someone";

/// A schedule or a team without a name.
const UNNAMED: &str = "(unnamed)";

/// What the message of a run says whose policy was archived while it paged: as this server writes
/// it, and as Node did (`ON_CALL_POLICY_ARCHIVED_EXECUTION_STOPPED_MESSAGE`).
const POLICY_ARCHIVED: [&str; 2] = [
    POLICY_ARCHIVED_STOPPED_MESSAGE,
    "Execution stopped because the on-call policy was archived. The remaining escalation rules were not run.",
];

/// How the message of a run that waits for working hours starts
/// (`ON_CALL_POLICY_RUN_WAITING_FOR_WORKING_HOURS_MESSAGE_START`), and the whole one the engine
/// writes.
const WAITS_FOR_WORKING_HOURS: [&str; 2] = [
    "Waiting for working hours. ",
    "Held until working hours start.",
];

/// How the message of a run that waits for its schedules' on-call hours starts.
const WAITS_FOR_ON_CALL_HOURS: &str = "Waiting for on-call hours. ";

/// What somebody's page says when it found them gone from the project
/// (`NOT_A_PROJECT_MEMBER_STATUS_MESSAGE`).
const NOT_A_PROJECT_MEMBER_PAGE: &str =
    "Not sent because this user is not a member of the project.";

/// The run (`OnCallDutyPolicyExecutionLog`), with the names it shows: people's are read after it.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(super) struct RunRow {
    id: Uuid,
    project_id: Uuid,
    on_call_duty_policy_id: Option<Uuid>,
    policy_name: Option<String>,
    /// How often its policy starts again when nobody acknowledges; 0 while that is off.
    repeats_allowed: Option<i64>,
    status: String,
    status_message: String,
    triggered_by_incident_id: Option<Uuid>,
    triggered_by_alert_id: Option<Uuid>,
    triggered_by_incident_episode_id: Option<Uuid>,
    triggered_by_alert_episode_id: Option<Uuid>,
    triggered_by_user_id: Option<Uuid>,
    triggered_by_name: Option<String>,
    triggered_by_workflow_id: Option<Uuid>,
    triggered_by_workflow_name: Option<String>,
    last_executed_escalation_rule_id: Option<Uuid>,
    last_executed_escalation_rule_order: Option<i64>,
    last_escalation_rule_executed_at: Option<DateTime<Utc>>,
    execute_next_escalation_rule_in_minutes: Option<i64>,
    on_call_policy_execution_repeat_count: Option<i64>,
    paging_starts_at: Option<DateTime<Utc>>,
    paging_started_early_reason: Option<String>,
    page_again_number: Option<i64>,
    acknowledged_by_user_id: Option<Uuid>,
    acknowledged_by_name: Option<String>,
    page_message: Option<String>,
    is_observer_page: bool,
}

/// A level of its policy (`OnCallDutyPolicyEscalationRule`).
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct LevelRow {
    id: Uuid,
    order: i64,
    name: Option<String>,
    escalate_after_in_minutes: Option<i64>,
}

/// A step of the run (`OnCallDutyPolicyExecutionLogTimeline`), with the names it shows.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(super) struct StepRow {
    status: String,
    status_message: Option<String>,
    alert_sent_to_user_id: Option<Uuid>,
    alert_sent_to_name: Option<String>,
    overrided_by_user_id: Option<Uuid>,
    overrided_by_name: Option<String>,
    on_call_duty_policy_escalation_rule_id: Option<Uuid>,
    escalation_rule_order: Option<i64>,
    escalation_rule_name: Option<String>,
    on_call_duty_schedule_id: Option<Uuid>,
    schedule_name: Option<String>,
    is_next_in_rotation: bool,
    user_belongs_to_team_id: Option<Uuid>,
    team_name: Option<String>,
    is_acknowledged: Option<bool>,
}

/// A notification of one of its pages (`UserOnCallLogTimeline`).
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct NotificationRow {
    user_id: Uuid,
    status: Option<String>,
    /// The method it went out by: one of [`CHANNEL_COLUMNS`] holds an id.
    #[serde(flatten)]
    methods: Map<String, Value>,
}

/// The record it pages about.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct RecordRow {
    title: Option<String>,
    /// "INC-8", or "#8".
    number: Option<String>,
    state_name: Option<String>,
}

/// The kinds of record a run pages about, with where each is kept and shown.
struct RecordKind {
    kind: PendingRecordKind,
    event_type: WorkspaceEventType,
    /// What it is called before its number.
    title: &'static str,
    table: &'static str,
    number: &'static str,
    state: &'static str,
    state_table: &'static str,
    route: &'static str,
}

impl RunRow {
    /// The record it pages about; none for a test page.
    fn record(&self) -> Option<(RecordKind, Uuid)> {
        let incident = |kind, event_type, title, table, number, route| RecordKind {
            kind,
            event_type,
            title,
            table,
            number,
            state: "currentIncidentStateId",
            state_table: "IncidentState",
            route,
        };
        let alert = |kind, event_type, title, table, number, route| RecordKind {
            state: "currentAlertStateId",
            state_table: "AlertState",
            ..incident(kind, event_type, title, table, number, route)
        };
        if let Some(id) = self.triggered_by_incident_id {
            let kind = incident(
                PendingRecordKind::Incident,
                WorkspaceEventType::Incident,
                "Incident",
                "Incident",
                "incidentNumber",
                "incidents",
            );
            return Some((kind, id));
        }
        if let Some(id) = self.triggered_by_alert_id {
            let kind = alert(
                PendingRecordKind::Alert,
                WorkspaceEventType::Alert,
                "Alert",
                "Alert",
                "alertNumber",
                "alerts",
            );
            return Some((kind, id));
        }
        if let Some(id) = self.triggered_by_incident_episode_id {
            let kind = incident(
                PendingRecordKind::IncidentEpisode,
                WorkspaceEventType::IncidentEpisode,
                "Incident Episode",
                "IncidentEpisode",
                "episodeNumber",
                "incidents/episodes",
            );
            return Some((kind, id));
        }
        let kind = alert(
            PendingRecordKind::AlertEpisode,
            WorkspaceEventType::AlertEpisode,
            "Alert Episode",
            "AlertEpisode",
            "episodeNumber",
            "alerts/episodes",
        );
        Some((kind, self.triggered_by_alert_episode_id?))
    }

    /// Whether no policy pages: people, a team or a schedule were paged by name.
    fn is_direct_page(&self) -> bool {
        self.on_call_duty_policy_id.is_none()
    }

    fn page_again_number(&self) -> i64 {
        self.page_again_number.unwrap_or(0).max(0)
    }

    fn is_over(&self) -> bool {
        matches!(
            self.status.as_str(),
            RUN_COMPLETED | RUN_COMPLETED_NO_ONE_NOTIFIED | RUN_ERROR
        )
    }

    /// The place of the level it is on, also of one that was deleted since. 0 without its level
    /// is a run that has begun none, as an older version of this server wrote it.
    fn level_order(&self) -> Option<i64> {
        self.last_executed_escalation_rule_order
            .filter(|order| *order != 0 || self.last_executed_escalation_rule_id.is_some())
    }

    /// Whether it pages already. A policy's run does once a level is under way, and a direct page
    /// once it went through everybody it names: its message then says at once what came of it.
    fn has_started(&self) -> bool {
        self.last_executed_escalation_rule_id.is_some()
            || self.level_order().is_some()
            || (self.is_direct_page() && self.status == RUN_EXECUTING)
    }

    /// How it stands, and the state its record is in or what went wrong. `is_somebody_on_it` says
    /// whether the record is acknowledged now.
    fn outcome(
        &self,
        state_name: Option<&str>,
        is_somebody_on_it: bool,
    ) -> (RunOutcome, Option<String>) {
        let state = || state_name.map(str::to_string);
        let message = self.status_message.as_str();
        match self.status.as_str() {
            RUN_WAITING => (RunOutcome::Waiting, None),
            RUN_COMPLETED_NO_ONE_NOTIFIED => (RunOutcome::NobodyReached, None),
            RUN_ERROR => (RunOutcome::Failed, said(Some(message))),
            RUN_COMPLETED if message.starts_with(PAGE_ANSWERED_MESSAGE_START) => {
                (RunOutcome::PageAnswered, None)
            }
            RUN_COMPLETED if self.acknowledged_by_user_id.is_some() => {
                (RunOutcome::Acknowledged, None)
            }
            RUN_COMPLETED if message.starts_with(RUN_ENDED_WHILE_WAITING_MESSAGE_START) => {
                (RunOutcome::HandledWhileWaiting, state())
            }
            RUN_COMPLETED if POLICY_ARCHIVED.contains(&message) => {
                (RunOutcome::PolicyArchived, None)
            }
            RUN_COMPLETED if message == POLICY_DELETED_STOPPED_MESSAGE => {
                (RunOutcome::Failed, Some(message.to_string()))
            }
            // Read from what the run was told as it ended, not from the record as it is now:
            // somebody may have acknowledged it since.
            RUN_COMPLETED if message == RUN_WENT_THROUGH_EVERY_RULE_MESSAGE => {
                if self.is_observer_page || (self.is_asked_by_person() && is_somebody_on_it) {
                    (RunOutcome::NobodyAnswered, None)
                } else {
                    (RunOutcome::NobodyAcknowledged, None)
                }
            }
            RUN_COMPLETED if is_everybody_passed_on(message) => {
                (RunOutcome::EverybodyPassedOn, None)
            }
            RUN_COMPLETED
                if message.starts_with(RUN_RECORD_HANDLED_MESSAGE_START) || is_somebody_on_it =>
            {
                (RunOutcome::RecordHandled, state())
            }
            RUN_COMPLETED => (RunOutcome::NobodyAcknowledged, None),
            _ => (RunOutcome::Paging, None),
        }
    }

    /// Whether a person paged, or started its policy by hand: it goes on although somebody else
    /// acknowledges the record.
    fn is_asked_by_person(&self) -> bool {
        self.triggered_by_user_id.is_some()
            && self.triggered_by_workflow_id.is_none()
            && (self.is_direct_page() || self.page_again_number() == 0)
    }

    fn pager(&self, dashboard_url: &DashboardUrl) -> RunPager {
        let project_id = self.project_id;
        if let Some(policy_id) = self.on_call_duty_policy_id {
            return RunPager::Policy {
                name: said(self.policy_name.as_deref())
                    .unwrap_or_else(|| "On-call policy".to_string()),
                url: dashboard_url
                    .add_route(&format!("/{project_id}/on-call-duty/policies/{policy_id}")),
            };
        }
        if let Some(name) = said(self.triggered_by_workflow_name.as_deref()) {
            return RunPager::Workflow {
                name,
                url: self.triggered_by_workflow_id.map(|workflow_id| {
                    dashboard_url
                        .add_route(&format!("/{project_id}/workflows/{workflow_id}/builder"))
                }),
            };
        }
        if self.triggered_by_user_id.is_some() {
            return RunPager::Person {
                name: name_of(self.triggered_by_name.as_deref(), SOMEONE),
            };
        }
        RunPager::Product
    }
}

/// `text` without white space at its ends; none for nothing.
fn said(text: Option<&str>) -> Option<String> {
    text.map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_string)
}

fn name_of(name: Option<&str>, unnamed: &str) -> String {
    said(name).unwrap_or_else(|| unnamed.to_string())
}

/// `text` without `start`, in any case, and the white space after it.
fn without_start<'a>(text: &'a str, start: &str) -> Option<&'a str> {
    let rest = text
        .get(..start.len())
        .filter(|head| head.eq_ignore_ascii_case(start))
        .map(|_| &text[start.len()..])?;
    rest.starts_with(char::is_whitespace)
        .then(|| rest.trim_start())
}

/// A line as a phrase: without its full stop.
fn phrase(line: &str) -> &str {
    line.trim().strip_suffix('.').unwrap_or(line.trim())
}

/// Why somebody was skipped, as a phrase: "Skipped because this user has no rules." is "this user
/// has no rules", and their own log's "You have opted out" is "has opted out".
fn skip_reason(status_message: Option<&str>) -> Option<String> {
    let line = said(status_message)?;
    if line == NOT_A_PROJECT_MEMBER_LINE || line == NOT_A_PROJECT_MEMBER_PAGE {
        return Some("not a member of this project".to_string());
    }
    let reason = without_start(&line, "skipped because").unwrap_or(&line);
    let reason = match without_start(reason, "you have") {
        Some(rest) => format!("has {rest}"),
        None => reason.to_string(),
    };
    said(Some(phrase(&reason)))
}

/// What the steps of one level came to.
#[derive(Debug, Default)]
struct LevelSteps {
    /// Its first step's place among the run's.
    first_step: usize,
    pages: usize,
    reached: usize,
    /// It named nobody to page.
    has_nobody: bool,
    /// Its own line says the run did not wait on it.
    moved_on_at_once: bool,
    /// One of its schedules had nobody on call, and is tried again.
    has_schedule_gap: bool,
    why: Vec<NotPaged>,
}

/// Goes through a run's steps in their order (the first half of Node's `buildRun`).
#[derive(Debug, Default)]
struct Steps {
    paged: Vec<(Uuid, PagedPerson)>,
    not_paged: Vec<NotPaged>,
    /// What `not_paged` says already, by whom or what it is about and why.
    said: HashSet<String>,
    levels: HashMap<Uuid, LevelSteps>,
}

impl Steps {
    fn of(steps: &[StepRow]) -> Self {
        let mut read = Self::default();
        for (index, step) in steps.iter().enumerate() {
            match step.alert_sent_to_user_id {
                Some(user_id) => read.read_person(index, step, user_id),
                None if step.status == STEP_SKIPPED => read.read_nobody(index, step),
                None => {}
            }
        }
        read
    }

    /// The level a step is of; none for a direct page's, or a deleted level's.
    fn level(&mut self, index: usize, step: &StepRow) -> Option<&mut LevelSteps> {
        let level_id = step.on_call_duty_policy_escalation_rule_id?;
        Some(self.levels.entry(level_id).or_insert_with(|| LevelSteps {
            first_step: index,
            ..LevelSteps::default()
        }))
    }

    /// `not_paged` once in the list by its `key`, and as why its level paged fewer people.
    fn not_paged(&mut self, index: usize, step: &StepRow, key: String, not_paged: NotPaged) {
        if let Some(level) = self.level(index, step) {
            level.why.push(not_paged.clone());
        }
        if self.said.insert(key) {
            self.not_paged.push(not_paged);
        }
    }

    fn read_person(&mut self, index: usize, step: &StepRow, user_id: Uuid) {
        let name = name_of(step.alert_sent_to_name.as_deref(), SOMEONE);
        let message = step.status_message.as_deref();
        if step.status == STEP_SKIPPED {
            // Paged by this level already, or they escalated this page before: both are said
            // where they were first paged.
            if message == Some(ALREADY_PAGED_TIMELINE_MESSAGE) || is_passed_on_skip_line(message) {
                return;
            }
            if let Some(level) = self.level(index, step) {
                level.pages += 1;
            }
            let (key, not_paged) = match read_away_until(message) {
                Some(until) => ("away".to_string(), NotPaged::Away { name, until }),
                None => {
                    let reason = skip_reason(message);
                    (
                        reason.clone().unwrap_or_default(),
                        NotPaged::Skipped { name, reason },
                    )
                }
            };
            self.not_paged(index, step, format!("person:{user_id}:{key}"), not_paged);
            return;
        }
        if step.status == STEP_ERROR {
            if let Some(level) = self.level(index, step) {
                level.pages += 1;
            }
            let reason = said(message.map(phrase));
            let key = format!("failed:{user_id}:{}", reason.as_deref().unwrap_or_default());
            self.not_paged(index, step, key, NotPaged::Failed { name, reason });
            return;
        }
        if let Some(level) = self.level(index, step) {
            level.pages += 1;
            level.reached += 1;
        }
        let place = match self.paged.iter().position(|(known, _)| *known == user_id) {
            Some(place) => place,
            None => {
                let person = PagedPerson {
                    name,
                    ..PagedPerson::default()
                };
                self.paged.push((user_id, person));
                self.paged.len() - 1
            }
        };
        read_page(&mut self.paged[place].1, step);
    }

    /// A step about no person: a schedule or a team that has nobody, or the level itself.
    fn read_nobody(&mut self, index: usize, step: &StepRow) {
        let message = step.status_message.as_deref();
        // A level that somebody who escalated skipped paged nobody on purpose; and the people of a
        // level whose pages were not delivered have steps of their own.
        if is_level_skipped_by_escalation(message) || is_level_not_delivered(message) {
            return;
        }
        if let Some(schedule_id) = step.on_call_duty_schedule_id {
            let schedule = name_of(step.schedule_name.as_deref(), UNNAMED);
            if step.is_next_in_rotation {
                let key = format!("schedule-next:{schedule_id}");
                self.not_paged(index, step, key, NotPaged::NobodyNext { schedule });
                return;
            }
            if let Some(level) = self.level(index, step) {
                level.has_schedule_gap = true;
            }
            let key = format!("schedule:{schedule_id}");
            self.not_paged(index, step, key, NotPaged::NobodyOnCall { schedule });
            return;
        }
        if let Some(team_id) = step.user_belongs_to_team_id {
            let team = name_of(step.team_name.as_deref(), UNNAMED);
            let key = format!("team:{team_id}");
            self.not_paged(index, step, key, NotPaged::EmptyTeam { team });
            return;
        }
        if let Some(level) = self.level(index, step) {
            level.has_nobody = true;
            level.moved_on_at_once |= matches!(
                read_empty_level_line(message),
                Some(EmptyLevelLine::NoResponders | EmptyLevelLine::PagedNobody)
            );
        }
    }
}

/// Adds a page to what `person` was sent.
fn read_page(person: &mut PagedPerson, step: &StepRow) {
    let add = |names: &mut Vec<String>, name: String| {
        if !names.contains(&name) {
            names.push(name);
        }
    };
    match step.status.as_str() {
        STEP_NOTIFICATION_SENT | STEP_ACKNOWLEDGED | STEP_PASSED_ON => person.times_paged += 1,
        STEP_ALREADY_PAGED => {
            let by = match read_merged_line(step.status_message.as_deref()) {
                None => PagedBy::Unknown,
                Some((_, None)) => PagedBy::UnnamedPolicy,
                Some((CoverKind::WorkflowPage, Some(name))) => PagedBy::Workflow(name),
                Some((_, Some(name))) => PagedBy::Named(name),
            };
            if !person.already_paged_by.contains(&by) {
                person.already_paged_by.push(by);
            }
        }
        _ => person.is_being_paged = true,
    }
    person.passed_on |= step.status == STEP_PASSED_ON;
    person.acknowledged |= step.status == STEP_ACKNOWLEDGED || step.is_acknowledged == Some(true);
    if step.overrided_by_user_id.is_some() {
        let name = name_of(step.overrided_by_name.as_deref(), SOMEONE);
        add(&mut person.covering_for, name);
    }
    if step.user_belongs_to_team_id.is_some() {
        let name = name_of(step.team_name.as_deref(), UNNAMED);
        add(&mut person.teams, name);
    }
    if step.is_next_in_rotation && step.on_call_duty_schedule_id.is_some() {
        let name = name_of(step.schedule_name.as_deref(), UNNAMED);
        add(&mut person.next_in_rotation_of, name);
    }
}

/// The policy's levels, in their order.
struct Levels<'a>(&'a [LevelRow]);

impl Levels<'_> {
    /// "Second shift (Level 2 of 3)", or "Level 2 of 3" for a level without a name of its own.
    fn label(&self, index: usize) -> Option<String> {
        let level = self.0.get(index)?;
        let count = i64::try_from(self.0.len()).ok();
        let place = format!(
            "Level {} of {}",
            level.order,
            level_count(level.order, count)
        );
        Some(match level_name(level.name.as_ref(), level.order) {
            Some(name) => format!("{name} ({place})"),
            None => place,
        })
    }

    fn place_of(&self, level_id: Uuid) -> Option<usize> {
        self.0.iter().position(|level| level.id == level_id)
    }
}

/// What was read of the record of a run beside it.
#[derive(Debug, Default)]
pub(super) struct BesideRows {
    pub(super) taken: Option<RecordTaken>,
    /// Its other runs that are not over, each with its steps.
    pub(super) runs: Vec<(RunRow, Vec<StepRow>)>,
    /// Another run paged somebody, over or not.
    pub(super) has_paged_somebody: bool,
}

impl BesideRows {
    /// Who else is on the record. Observers are told of it, and take nothing on.
    fn read(&self, dashboard_url: &DashboardUrl) -> BesideRun {
        let (waiting, paging): (Vec<_>, Vec<_>) = self
            .runs
            .iter()
            .filter(|(run, _)| !run.is_observer_page)
            .partition(|(run, _)| run.status == RUN_WAITING);
        let paging = paging.into_iter().map(|(run, steps)| {
            let paged = Steps::of(steps).paged.into_iter().map(|(_, person)| person);
            let has_the_page = |person: &PagedPerson| {
                !person.passed_on && (person.times_paged > 0 || person.is_being_paged)
            };
            OtherRun {
                pager: run.pager(dashboard_url),
                people: paged
                    .filter(has_the_page)
                    .map(|person| person.name)
                    .collect(),
            }
        });
        BesideRun {
            taken: self.taken.clone(),
            paging: paging.collect(),
            is_one_waiting: !waiting.is_empty(),
            has_paged_somebody: self.has_paged_somebody,
        }
    }
}

/// What was read of a run.
pub(super) struct RunRows {
    pub(super) run: RunRow,
    pub(super) levels: Vec<LevelRow>,
    pub(super) steps: Vec<StepRow>,
    pub(super) notifications: Vec<NotificationRow>,
    pub(super) record: RecordRow,
    /// Whether the record is acknowledged now.
    pub(super) is_somebody_on_it: bool,
    /// Nothing, unless the run [leaves nobody](RunOutcome::leaves_nobody) on the record.
    pub(super) beside: BesideRows,
}

impl RunRows {
    /// The run as its message tells it (`buildRun`); none when it pages about no record.
    pub(super) fn to_run(&self, run_id: Uuid, dashboard_url: &DashboardUrl) -> Option<OnCallRun> {
        let run = &self.run;
        let (kind, record_id) = run.record()?;
        let mut steps = Steps::of(&self.steps);
        let levels = Levels(&self.levels);
        let reached_nobody = self.levels_without_reach(&steps, &levels);
        // A level that reached nobody, with nothing else that says why, has nobody to page.
        for (_, skipped, why) in &reached_nobody {
            if why.is_empty() {
                steps.not_paged.push(NotPaged::EmptyLevel(skipped.clone()));
            }
        }
        let place = self.place(&steps, &levels);
        let (outcome, outcome_detail) =
            run.outcome(self.record.state_name.as_deref(), self.is_somebody_on_it);
        let number = self.record.number.as_deref().unwrap_or("#");
        Some(OnCallRun {
            has_started: run.has_started() || outcome != RunOutcome::Paging,
            outcome,
            outcome_detail,
            pager: run.pager(dashboard_url),
            url: dashboard_url.add_route(&format!(
                "/{}/on-call-duty/execution-logs/{run_id}",
                run.project_id
            )),
            page_message: said(run.page_message.as_deref()),
            record_label: format!("{} {number}", kind.title),
            record_url: dashboard_url
                .add_route(&format!("/{}/{}/{record_id}", run.project_id, kind.route)),
            record_title: self.record.title.clone().unwrap_or_default(),
            record_noun: kind.kind.noun(),
            wait: run.wait(),
            paging_starts_at: run.paging_starts_at.filter(|_| run.status == RUN_WAITING),
            started_early_reason: said(run.paging_started_early_reason.as_deref())
                .filter(|_| run.status != RUN_WAITING),
            page_again_number: run.page_again_number(),
            is_observer_page: run.is_observer_page,
            acknowledged_by: run
                .acknowledged_by_user_id
                .map(|_| name_of(run.acknowledged_by_name.as_deref(), SOMEONE)),
            level: place.level,
            next_level: place.next_level,
            escalates_after_minutes: place.wait_minutes,
            next_step_at: place.next_step_at,
            repeat_number: (run.on_call_policy_execution_repeat_count.unwrap_or(1) - 1).max(0),
            repeats_allowed: run.repeats_allowed.unwrap_or(0).max(0),
            paged: self.people(steps.paged),
            not_paged: steps.not_paged,
            level_without_reach: reached_nobody
                .into_iter()
                .next()
                .map(|(_, skipped, why)| (skipped, why)),
            beside: self.beside.read(dashboard_url),
        })
    }

    /// The run as its message tells it once its record is deleted: that ends it.
    pub(super) fn into_run_of_deleted(
        mut self,
        run_id: Uuid,
        dashboard_url: &DashboardUrl,
    ) -> Option<OnCallRun> {
        self.run.status = RUN_COMPLETED.to_string();
        let mut run = self.to_run(run_id, dashboard_url)?;
        run.outcome = RunOutcome::RecordDeleted;
        run.outcome_detail = None;
        for person in &mut run.paged {
            person.is_being_paged = false;
        }
        Some(run)
    }

    /// The people the run paged, with how the notifications that went out reached them.
    fn people(&self, paged: Vec<(Uuid, PagedPerson)>) -> Vec<PagedPerson> {
        paged
            .into_iter()
            .map(|(user_id, mut person)| {
                let went_out: Vec<&NotificationRow> = self
                    .notifications
                    .iter()
                    .filter(|one| one.user_id == user_id && is_out(one.status.as_deref()))
                    .collect();
                person.methods = channels_of_columns(|column| {
                    went_out
                        .iter()
                        .any(|one| one.methods.get(column).is_some_and(|id| !id.is_null()))
                })
                .into_iter()
                .map(|channel| channel.short_name())
                .collect();
                person
            })
            .collect()
    }

    /// The levels none of whose pages reached anybody, the first one the run came to first, each
    /// with the level it moved on to at once and why it paged nobody. Only levels that are over: a
    /// level's pages are written one by one, and one is found to be skipped only a while later.
    fn levels_without_reach(
        &self,
        steps: &Steps,
        levels: &Levels<'_>,
    ) -> Vec<(usize, SkippedLevel, Vec<NotPaged>)> {
        let newest = self
            .steps
            .last()
            .and_then(|step| step.on_call_duty_policy_escalation_rule_id);
        let mut found: Vec<(usize, SkippedLevel, Vec<NotPaged>)> = steps
            .levels
            .iter()
            .filter_map(|(level_id, of_level)| {
                let index = levels.place_of(*level_id)?;
                let reached_nobody =
                    of_level.reached == 0 && (of_level.has_nobody || of_level.pages > 0);
                let is_current = self.run.last_executed_escalation_rule_id == Some(*level_id)
                    || newest == Some(*level_id);
                let is_over = self.run.is_over()
                    || !is_current
                    || of_level.moved_on_at_once
                    || (of_level.has_nobody && !of_level.has_schedule_gap);
                if !reached_nobody || !is_over {
                    return None;
                }
                let skipped = SkippedLevel {
                    level: levels.label(index)?,
                    moved_on_to: if of_level.moved_on_at_once {
                        levels.label(index + 1)
                    } else {
                        None
                    },
                };
                Some((of_level.first_step, skipped, of_level.why.clone()))
            })
            .collect();
        found.sort_by_key(|(first_step, ..)| *first_step);
        found
    }

    /// The level the run is on, and what comes after it.
    fn place(&self, steps: &Steps, levels: &Levels<'_>) -> RunPlace {
        let run = &self.run;
        let current = run
            .last_executed_escalation_rule_id
            .and_then(|level_id| levels.place_of(level_id));
        let next = match (current, run.level_order()) {
            (Some(current), _) => Some(current + 1),
            // Its level was deleted while it paged: the first one at its place or after it.
            (None, Some(order)) => self.levels.iter().position(|level| level.order >= order),
            (None, None) => None,
        }
        .filter(|next| *next < self.levels.len());

        // Its level reached nobody and the run is on its way to the next one that same moment: the
        // message says where it is going, with that level's own wait.
        let is_moving_on = !run.is_over()
            && current.is_some_and(|current| {
                steps
                    .levels
                    .get(&self.levels[current].id)
                    .is_some_and(|of_level| of_level.moved_on_at_once)
            });
        if let Some(next) = next.filter(|_| is_moving_on) {
            return RunPlace {
                level: levels.label(next),
                next_level: levels.label(next + 1),
                wait_minutes: self.levels[next].escalate_after_in_minutes.unwrap_or(0),
                next_step_at: None,
            };
        }

        let wait_minutes = run
            .execute_next_escalation_rule_in_minutes
            .or_else(|| self.levels.get(current?)?.escalate_after_in_minutes)
            .unwrap_or(0);
        let level = match (current, run.level_order()) {
            (Some(current), _) => levels.label(current),
            (None, Some(order)) => Some(self.deleted_level(order)),
            (None, None) => None,
        };
        RunPlace {
            next_level: next
                .filter(|_| level.is_some())
                .and_then(|next| levels.label(next)),
            level,
            wait_minutes,
            next_step_at: run
                .last_escalation_rule_executed_at
                .filter(|_| wait_minutes > 0)
                .and_then(|started| end_of_wait(started, wait_minutes)),
        }
    }

    /// A level that was deleted while the run was on it, by the name its steps recorded.
    fn deleted_level(&self, order: i64) -> String {
        let name = self.steps.iter().rev().find_map(|step| {
            let is_of_it = step.on_call_duty_policy_escalation_rule_id.is_none()
                && step.escalation_rule_order == Some(order);
            said(step.escalation_rule_name.as_deref()).filter(|_| is_of_it)
        });
        match name {
            Some(name) => format!("Level {order}: {name} (deleted)"),
            None => format!("Level {order} (deleted)"),
        }
    }
}

/// Where a run is.
struct RunPlace {
    level: Option<String>,
    next_level: Option<String>,
    wait_minutes: i64,
    next_step_at: Option<DateTime<Utc>>,
}

/// When a wait of `minutes` from `started` is over: the first whole minute at or after it, as the
/// worker goes through the runs once a minute.
fn end_of_wait(started: DateTime<Utc>, minutes: i64) -> Option<DateTime<Utc>> {
    let end = started + Duration::try_minutes(minutes)?;
    end.duration_round_up(Duration::minutes(1)).ok()
}

impl RunRow {
    fn wait(&self) -> Option<RunWait> {
        if self.status != RUN_WAITING {
            return None;
        }
        let message = self.status_message.as_str();
        if message.starts_with(WAITS_FOR_ON_CALL_HOURS) {
            return Some(RunWait::OnCallHours);
        }
        WAITS_FOR_WORKING_HOURS
            .iter()
            .any(|start| message.starts_with(start))
            .then_some(RunWait::WorkingHours)
    }
}

/// Reads the run `run_id`, and the record its message is about; none when it is gone, or pages
/// about no record.
pub(super) async fn read_run(
    pool: &PgPool,
    run_id: Uuid,
) -> Result<Option<(RunRows, WorkspaceRecord)>, DomainError> {
    let of_run = runs_select(r#"e."_id" = $1"#);
    let Some(mut run) = read_rows::<RunRow>(pool, &of_run, run_id).await?.pop() else {
        return Ok(None);
    };
    let Some((kind, record_id)) = run.record() else {
        return Ok(None);
    };
    let Some(record) = read_rows::<RecordRow>(pool, &kind.select(), record_id)
        .await?
        .pop()
    else {
        return Ok(None);
    };
    let levels = match run.on_call_duty_policy_id {
        Some(policy_id) => read_rows(pool, LEVELS, policy_id).await?,
        None => Vec::new(),
    };
    let steps = read_steps(pool, &mut run).await?;
    let notifications = read_rows(pool, &notifications_select(), run_id).await?;
    let state = if run.is_over() {
        read_record_lifecycle_state(pool, run.project_id, kind.kind, record_id).await?
    } else {
        RecordLifecycleState::Open
    };
    let is_somebody_on_it = matches!(
        state,
        RecordLifecycleState::Acknowledged | RecordLifecycleState::Resolved
    );
    let beside = if run.outcome(None, is_somebody_on_it).0.leaves_nobody() {
        read_beside(pool, &run, kind.kind, record_id, state).await?
    } else {
        BesideRows::default()
    };
    let about = WorkspaceRecord::new(
        run.project_id.to_string(),
        kind.event_type,
        record_id.to_string(),
    );
    let rows = RunRows {
        run,
        levels,
        steps,
        notifications,
        record,
        is_somebody_on_it,
        beside,
    };
    Ok(Some((rows, about)))
}

/// Reads who else is on the record `record_id` of `run`, which is over; the record is in `state`.
async fn read_beside(
    pool: &PgPool,
    run: &RunRow,
    kind: PendingRecordKind,
    record_id: Uuid,
    state: RecordLifecycleState,
) -> Result<BesideRows, DomainError> {
    let taken = match state {
        // A policy pages again about what somebody acknowledged and did not resolve: having it is
        // not enough then.
        RecordLifecycleState::Acknowledged if run.page_again_number() == 0 => {
            let who = read_acknowledger(pool, run.project_id, kind, record_id).await?;
            let names = read_names(pool, run.project_id, who.as_slice()).await?;
            let by = names.into_values().next();
            Some(RecordTaken::Acknowledged { by })
        }
        RecordLifecycleState::Resolved => Some(RecordTaken::Resolved),
        RecordLifecycleState::Acknowledged
        | RecordLifecycleState::Open
        | RecordLifecycleState::Deleted => None,
    };

    let column = kind.run_column();
    let not_over = format!(
        r#"e."{column}" = $1 AND e."status" IN ('Waiting', 'Scheduled', 'Started', 'Executing')"#
    );
    let mut runs = Vec::new();
    for mut other in read_rows::<RunRow>(pool, &runs_select(&not_over), record_id).await? {
        let steps = read_steps(pool, &mut other).await?;
        runs.push((other, steps));
    }

    let has_paged_somebody: bool = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT EXISTS (
             SELECT 1 FROM "OnCallDutyPolicyExecutionLogTimeline" s
               JOIN "OnCallDutyPolicyExecutionLog" e
                 ON e."_id" = s."onCallDutyPolicyExecutionLogId" AND e."deletedAt" IS NULL
              WHERE e."{column}" = $1 AND e."_id" <> $2 AND s."deletedAt" IS NULL
                AND s."alertSentToUserId" IS NOT NULL AND s."status" NOT IN ($3, $4))"#
    )))
    .bind(record_id)
    .bind(run.id)
    .bind(STEP_SKIPPED)
    .bind(STEP_ERROR)
    .fetch_one(pool)
    .await
    .map_err(pg_err("on_call_run_message"))?;
    Ok(BesideRows {
        taken,
        runs,
        has_paged_somebody,
    })
}

/// The steps of `run`. Its people and theirs are given the names a channel says for them.
async fn read_steps(pool: &PgPool, run: &mut RunRow) -> Result<Vec<StepRow>, DomainError> {
    let mut steps: Vec<StepRow> = read_rows(pool, STEPS, run.id).await?;
    let of_steps = steps
        .iter()
        .flat_map(|step| [step.alert_sent_to_user_id, step.overrided_by_user_id]);
    let people: Vec<Uuid> = [run.triggered_by_user_id, run.acknowledged_by_user_id]
        .into_iter()
        .chain(of_steps)
        .flatten()
        .collect();
    let names = read_names(pool, run.project_id, &people).await?;
    let name_of = |user_id: Option<Uuid>| names.get(&user_id?).cloned();
    run.triggered_by_name = name_of(run.triggered_by_user_id);
    run.acknowledged_by_name = name_of(run.acknowledged_by_user_id);
    for step in &mut steps {
        step.alert_sent_to_name = name_of(step.alert_sent_to_user_id);
        step.overrided_by_name = name_of(step.overrided_by_user_id);
    }
    Ok(steps)
}

async fn read_names(
    pool: &PgPool,
    project_id: Uuid,
    people: &[Uuid],
) -> Result<HashMap<Uuid, String>, DomainError> {
    names_in_lines(pool, project_id, people)
        .await
        .map_err(pg_err("on_call_run_message"))
}

/// The rows of `select`, whose one parameter is `id`.
async fn read_rows<T>(pool: &PgPool, select: &str, id: Uuid) -> Result<Vec<T>, DomainError>
where
    T: DeserializeOwned + Send + Unpin + 'static,
{
    let rows: Vec<Json<T>> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT to_jsonb(r) FROM ({select}) r"
    )))
    .bind(id)
    .fetch_all(pool)
    .await
    .map_err(pg_err("on_call_run_message"))?;
    Ok(rows.into_iter().map(|Json(row)| row).collect())
}

/// The runs that `which` names, the first started first.
fn runs_select(which: &str) -> String {
    format!(r#"{RUNS} WHERE {which} AND e."deletedAt" IS NULL ORDER BY e."createdAt", e."_id""#)
}

const RUNS: &str = r#"SELECT e."_id" AS "id", e."projectId", e."onCallDutyPolicyId",
           p."name" AS "policyName",
           CASE WHEN p."repeatPolicyIfNoOneAcknowledges"
                THEN p."repeatPolicyIfNoOneAcknowledgesNoOfTimes" END AS "repeatsAllowed",
           e."status", e."statusMessage", e."triggeredByIncidentId", e."triggeredByAlertId",
           e."triggeredByIncidentEpisodeId", e."triggeredByAlertEpisodeId", e."triggeredByUserId",
           e."triggeredByWorkflowId", e."triggeredByWorkflowName",
           e."lastExecutedEscalationRuleId", e."lastExecutedEscalationRuleOrder",
           e."lastEscalationRuleExecutedAt", e."executeNextEscalationRuleInMinutes",
           e."onCallPolicyExecutionRepeatCount", e."pagingStartsAt", e."pagingStartedEarlyReason",
           e."pageAgainNumber", e."acknowledgedByUserId", e."pageMessage", e."isObserverPage"
      FROM "OnCallDutyPolicyExecutionLog" e
      LEFT JOIN "OnCallDutyPolicy" p ON p."_id" = e."onCallDutyPolicyId" AND p."deletedAt" IS NULL"#;

const LEVELS: &str = r#"SELECT l."_id" AS "id", l."order", l."name", l."escalateAfterInMinutes"
      FROM "OnCallDutyPolicyEscalationRule" l
     WHERE l."onCallDutyPolicyId" = $1 AND l."deletedAt" IS NULL
     ORDER BY l."order", l."_id""#;

const STEPS: &str = r#"SELECT s."status", s."statusMessage", s."alertSentToUserId",
           s."overridedByUserId", s."onCallDutyPolicyEscalationRuleId",
           s."escalationRuleOrder", s."escalationRuleName",
           s."onCallDutyScheduleId", c."name" AS "scheduleName", s."isNextInRotation",
           s."userBelongsToTeamId", m."name" AS "teamName", s."isAcknowledged"
      FROM "OnCallDutyPolicyExecutionLogTimeline" s
      LEFT JOIN "OnCallDutyPolicySchedule" c
        ON c."_id" = s."onCallDutyScheduleId" AND c."deletedAt" IS NULL
      LEFT JOIN "Team" m ON m."_id" = s."userBelongsToTeamId" AND m."deletedAt" IS NULL
     WHERE s."onCallDutyPolicyExecutionLogId" = $1 AND s."deletedAt" IS NULL
     ORDER BY s."createdAt", s."_id""#;

fn notifications_select() -> String {
    let methods: Vec<String> = CHANNEL_COLUMNS
        .iter()
        .map(|column| format!(r#"n."{column}""#))
        .collect();
    format!(
        r#"SELECT n."userId", n."status", {} FROM "UserOnCallLogTimeline" n
            WHERE n."onCallDutyPolicyExecutionLogId" = $1 AND n."deletedAt" IS NULL"#,
        methods.join(", ")
    )
}

impl RecordKind {
    fn select(&self) -> String {
        let Self {
            table,
            number,
            state,
            state_table,
            ..
        } = self;
        format!(
            r#"SELECT r."title", s."name" AS "stateName",
                      COALESCE(NULLIF(r."{number}WithPrefix", ''), '#' || r."{number}") AS "number"
                 FROM "{table}" r
                 LEFT JOIN "{state_table}" s ON s."_id" = r."{state}" AND s."deletedAt" IS NULL
                WHERE r."_id" = $1 AND r."deletedAt" IS NULL"#
        )
    }
}
