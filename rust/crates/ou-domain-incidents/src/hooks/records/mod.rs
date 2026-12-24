//! The hooks of incidents', alerts', and episodes' own records and of their state timelines
//! (`IncidentService`, `AlertService`, `IncidentEpisodeService`, `AlertEpisodeService`,
//! `IncidentStateTimelineService`, `AlertStateTimelineService`,
//! `IncidentEpisodeStateTimelineService`, `AlertEpisodeStateTimelineService`,
//! `ScheduledMaintenanceStateTimelineService`): what a new incident, alert, or episode is given
//! before it is written - its project's starting state and its number among it - the first row of
//! its state timeline once it is, the owners and roles its create hands over, its on-call rules
//! and policies' real pages, its status-page scope updates, and the state each row its timeline
//! gains (or loses on delete) moves it to.

mod data_alert;
mod declared_from_alerts;
mod episodes;
mod helpers;
mod record_hooks;
mod state_moves;
mod status_page_scope;
#[cfg(test)]
mod tests;
mod timelines;

use data_alert::write_down_data_alert;
use declared_from_alerts::apply_carried_incident_alerts;
use episodes::*;
use helpers::*;
pub(super) use helpers::{add_owners, status_page_ids, written_by_api_key};
use state_moves::*;
use status_page_scope::*;
use timelines::*;

use super::episode_roles;
use super::feeds::{
    self, actor_root_props, most_severe_severity_of_records, sync_episode_count_and_templates,
    update_record_episode_pointer_via_service, FeedRecordKind,
};
use super::incident_templates::{
    readable_status_pages, status_pages_of_readable_templates, unreadable_status_pages_message,
};
use super::lifecycle::{self, TimelineStateLock};
use super::moved_together::{self, TakenAlongBy};
use super::public_notes::is_told_by_its_note;
use super::state_on_update::{
    StateWrittenByUpdate, ALERT_EPISODE_STATE, ALERT_STATE, INCIDENT_EPISODE_STATE, INCIDENT_STATE,
};
use super::{
    columns, find_rows, id_of, in_the_background, invalidate_maintenance_suppression_projects,
    is_project_member, is_set, is_uuid, millis_text, moment_of, now_text, object, project_of,
    queue_follow_up_with_record, read, refuse, request_network_site_rollups_for_event, table,
    FormFollowUpStateChangeRelay, IncidentAnalyticsMilestone, IncidentsHookDeps,
    MeasuredRecordKind, MeasurementAndAnalyticsSink, PostmortemExternalNoteChangeCallback,
};
use crate::escalation::TriggeredRecordKind;
use crate::grouping::{
    group_record_in_postgres_with_grouping_options, GroupingOutcome, PgGroupingOptions,
    EPISODE_MEMBERS_ADDED_TOGETHER, GROUPING_RULE_ADDITIONS_KEY, GROUPING_RULE_REOPEN_KEY,
};
use crate::incidents_api::MAX_EPISODE_MEMBERS_PER_ADD;
use crate::monitor_pause::apply_monitors_on_incident_create;
use crate::paging_feed::runs::tell_runs_created;
use crate::paging_feed::PagingFeedDeps;
use crate::policy_runs::execute_pending::PendingRecordKind;
use crate::policy_runs::run_starter::RunStarterRelay;
use crate::record_on_call::created_handled::tell_that_no_one_was_paged;
use crate::record_on_call::{
    leave_paging_to_episode, on_record_state_changed, schedule_on_call_policies_for_new_record,
    schedule_on_call_policies_for_record, schedule_on_call_policies_of_reopened_episode,
    tell_on_call_rules, NewAlert, RecordStateChange, ScheduledRecordPolicies,
};
use crate::record_on_call::{on_record_state_taken_back, StateTakenBack};
use crate::record_on_call::{Changed, RecordChange};
use crate::rules::{
    apply_label_rules, apply_owner_rules, apply_privacy_rules, apply_runbook_rules,
    evaluate_alert_incident_rules, load_state_definitions, on_incident_state_changed_sla,
    recalculate_sla_for_incident, refresh_reminder_schedule, start_sla_for_incident,
    start_sla_if_reopened, stop_or_restart_reminders, AlertIncidentRuleResult, ReminderRecordKind,
    RuleRecordKind,
};
use crate::state::{
    is_acknowledged_among, is_resolved_among, EpisodeKind, StateDefinition, StateTimelineRecordKind,
};
use crate::state_timeline::{
    only_state_delete_message, NumberPrefixUtil, StateMoveState, StateMoveUtil,
    StateTransitionSideEffects,
};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_ai::ai_rules::RuleEntity;
use ou_ai::{AiPipelineStore, PgAiPipelinesStore};
use ou_cache::CacheBackend;
use ou_db_pg::creator_owner::is_creator_made_owner;
use ou_db_pg::record_privacy::{PrivateRecordKind, ALERT as PRIV_ALERT, INCIDENT as PRIV_INCIDENT};
use ou_db_pg::relation_id::{
    is_present, read as read_id, read_consistent, read_into_id_column, stamp,
};
use ou_db_pg::workspace_messaging::{WorkspaceEventType, WorkspaceRecord};
use ou_db_pg::{
    find_table, resolve_reference_ids, validate_uuid, CarryForward, CreateBy, DatabaseRequestType,
    DbError, DeleteBy, HookContext, HookRegistryError, InteractionProps, ModelHooks, OnCreate,
    OnDelete, OnUpdate, OwnerTableRegistry, PendingRecord, PgHookRegistry, PgRow,
    PostgresErrorTranslator, UpdateBy, WriteSource,
};
use ou_delivery_ledger::timing as on_call_timing;
use ou_model_hooks::column_value::to_stored_boolean;
use ou_model_hooks::edit_entries::select_to_tell;
use ou_model_hooks::feed::{BLUE_500, GREEN_500, RED_500};
use ou_model_hooks::js;
use ou_model_hooks::openstack_scoped_rules::{self, ScopedRecord, ScopedRulesMatch};
use ou_model_hooks::owner_picks::{check_owners_picked_on_create, OwnerPicks};
use ou_model_hooks::record_entries::RecordFeeds;
use ou_model_hooks::record_follow_up::{self, StepsDone};
use ou_model_hooks::service_references::check_create_for_table;
use ou_model_hooks::state_changes::StateChange;
use ou_runtime::app_metrics::notification::{self, TriggerType};
use ou_workers::executors::monitor_status_follow_up::STATUS_DECIDED_BY_CHECK_OF;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::HashSet;
use std::fmt::Display;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use uuid::Uuid;

/// Runs the project's privacy rules on a record just created (`apply_privacy_rules`): when one
/// matches, the record is private in the database and in `created`, and its feed says which rule
/// made it so. A failure is logged and the create goes on, as Node's did. Its work is a future of
/// its own on the heap: a create that creates more (an alert's rule declaring an incident, which
/// starts an episode) runs it at every level, and none of them keeps it in its own frame.
pub(crate) fn apply_privacy_rules_on_create<'a>(
    ctx: HookContext<'a>,
    pool: Option<&'a PgPool>,
    (feed_kind, rule_kind): (FeedRecordKind, RuleRecordKind),
    created: &'a mut PgRow,
    props: &'a InteractionProps,
) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>> {
    Box::pin(apply_privacy_rules_on_create_now(
        ctx,
        pool,
        (feed_kind, rule_kind),
        created,
        props,
    ))
}

pub(super) async fn apply_privacy_rules_on_create_now(
    ctx: HookContext<'_>,
    pool: Option<&PgPool>,
    (feed_kind, rule_kind): (FeedRecordKind, RuleRecordKind),
    created: &mut PgRow,
    props: &InteractionProps,
) {
    let record_id = id_of(created, "_id");
    let project_id = id_of(created, "projectId");
    let (Some(pool), Ok(project_uuid), Ok(record_uuid)) = (
        pool,
        Uuid::parse_str(&project_id),
        Uuid::parse_str(&record_id),
    ) else {
        return;
    };
    match apply_privacy_rules(pool, rule_kind, project_uuid, record_uuid).await {
        Ok(applied) => {
            if let Some(markdown) = applied.feed_markdown {
                created.insert("isPrivate".to_string(), Value::Bool(true));
                feeds::write_feed_entry(
                    ctx.service,
                    feeds::FeedEntryWrite {
                        kind: feed_kind,
                        project_id: &project_id,
                        record_id: &record_id,
                        event_type: "PrivacyRuleExecuted",
                        markdown,
                        more_info: None,
                        display_color: Some(RED_500.to_string()),
                    },
                    props,
                )
                .await;
            }
        }
        Err(error) => tracing::error!(
            %project_id,
            %record_id,
            error = %error,
            "Applying privacy rules failed in onCreateSuccess"
        ),
    }
}

/// Registers the hooks of incidents', alerts', and episodes' records and of their state timelines.
pub(super) fn register(
    registry: &mut PgHookRegistry,
    deps: &IncidentsHookDeps,
) -> Result<(), HookRegistryError> {
    for record in [Record::Incident, Record::Alert] {
        let hooks = RecordHooks {
            record,
            postgres: deps.postgres.clone(),
            encryption_secret: deps.encryption_secret.clone(),
            project_llm: deps.project_llm.clone(),
            feeds: deps.feeds(),
            cache: deps.cache.clone(),
            run_starter: deps.run_starter.clone(),
            analytics: Arc::clone(&deps.measurement_and_analytics_sink),
            postmortem_external_note_change: deps.postmortem_external_note_change.clone(),
        };
        registry.register(record.names().table, Arc::new(hooks))?;
        registry.register(
            record.names().timeline_table,
            Arc::new(TimelineHooks {
                record,
                postgres: deps.postgres.clone(),
                project_llm: deps.project_llm.clone(),
                feeds: deps.feeds(),
                cache: deps.cache.clone(),
                run_starter: deps.run_starter.clone(),
                analytics: Arc::clone(&deps.measurement_and_analytics_sink),
                form_follow_up_state_changes: deps.form_follow_up_state_changes.clone(),
            }),
        )?;
    }
    for episode in [EpisodeRecord::Incident, EpisodeRecord::Alert] {
        let hooks = EpisodeHooks {
            episode,
            postgres: deps.postgres.clone(),
            feeds: deps.feeds(),
            cache: deps.cache.clone(),
            run_starter: deps.run_starter.clone(),
        };
        registry.register(episode.names().table, Arc::new(hooks))?;
        registry.register(
            episode.names().timeline_table,
            Arc::new(EpisodeTimelineHooks {
                episode,
                postgres: deps.postgres.clone(),
                feeds: deps.feeds(),
                cache: deps.cache.clone(),
                run_starter: deps.run_starter.clone(),
            }),
        )?;
    }
    registry.register(
        "ScheduledMaintenanceStateTimeline",
        Arc::new(ScheduledMaintenanceStateTimelineHooks {
            postgres: deps.postgres.clone(),
            feeds: deps.feeds(),
            cache: deps.cache.clone(),
            analytics: Arc::clone(&deps.measurement_and_analytics_sink),
            form_follow_up_state_changes: deps.form_follow_up_state_changes.clone(),
        }),
    )?;
    Ok(())
}

/// What a hook running without the database's own statements is told: a new incident or alert
/// takes its number from its project in one statement, which needs PostgreSQL.
pub const NO_POSTGRES_MESSAGE: &str = "Incidents and alerts can't be created: OneUptime's incident hooks were set up without a PostgreSQL database to take their numbers from. Report this to OneUptime: it is a fault in how this server was set up, not in your project.";

/// What a create naming a state of another project, or none, is told
/// (`IncidentService.onBeforeCreate`) - should the state go between the shared reference
/// check and the hook.
pub(super) const INVALID_INCIDENT_STATE_MESSAGE: &str =
    "Invalid incident state provided. The state does not exist or does not belong to this project.";

/// What an open incident declared by hand with no on-call policy is told in a project that
/// requires one (`INCIDENT_ON_CALL_POLICY_REQUIREMENT_MESSAGES.missingOnCallPolicy`).
pub const MISSING_ON_CALL_POLICY_MESSAGE: &str = "Select at least one on-call policy to declare this incident. This project requires an on-call policy on every open incident declared by hand.";

/// The two kinds of record these hooks keep.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Record {
    Incident,
    Alert,
}

impl Record {
    /// Which records the project's AI rules see it as.
    const fn rule_entity(self) -> RuleEntity {
        match self {
            Self::Incident => RuleEntity::Incident,
            Self::Alert => RuleEntity::Alert,
        }
    }

    /// The record as an on-call run names what it pages about.
    const fn triggered_kind(self) -> TriggeredRecordKind {
        match self {
            Self::Incident => TriggeredRecordKind::Incident,
            Self::Alert => TriggeredRecordKind::Alert,
        }
    }

    /// The record as its project measures it.
    const fn measured_kind(self) -> MeasuredRecordKind {
        match self {
            Self::Incident => MeasuredRecordKind::Incident,
            Self::Alert => MeasuredRecordKind::Alert,
        }
    }

    fn names(self) -> &'static Names {
        match self {
            Self::Incident => &INCIDENT,
            Self::Alert => &ALERT,
        }
    }

    /// The record as its channels know it.
    fn workspace(self, project_id: &str, record_id: &str) -> WorkspaceRecord {
        let kind = match self {
            Self::Incident => WorkspaceEventType::Incident,
            Self::Alert => WorkspaceEventType::Alert,
        };
        WorkspaceRecord::new(project_id, kind, record_id)
    }

    /// Its current state, as an update writes it.
    const fn state_written_by_update(self) -> &'static StateWrittenByUpdate {
        match self {
            Self::Incident => &INCIDENT_STATE,
            Self::Alert => &ALERT_STATE,
        }
    }
}

/// What tells an incident's hooks from an alert's.
#[derive(Debug)]
pub(super) struct Names {
    /// The record's table, what Node's words call one, and Node's service, as its log lines
    /// name it.
    table: &'static str,
    noun: &'static str,
    service: &'static str,
    /// The record's two names of its current state, the ID column first; the state's title
    /// and table; and what a project without a created state is told.
    state_keys: [&'static str; 2],
    state_title: &'static str,
    state_table: &'static str,
    no_created_state_message: &'static str,
    /// Its state timeline: the table, the timeline's column naming the record, its two names
    /// of the state, and how a state move names the record.
    timeline_table: &'static str,
    record_column: &'static str,
    timeline_state_keys: [&'static str; 2],
    kind: StateTimelineRecordKind,
    /// The switch that holds its "Created" notification for its owners, and its owners'
    /// tables.
    owner_notified_column: &'static str,
    owner_user_table: &'static str,
    owner_team_table: &'static str,
    /// Its episode's two names, and what a write of them is told.
    episode_keys: [&'static str; 2],
    episode_refusal: &'static str,
    /// Its number's columns, and the project's it is taken from.
    number_column: &'static str,
    number_with_prefix_column: &'static str,
    counter_column: &'static str,
    starts_at_column: &'static str,
    prefix_column: &'static str,
}

pub(super) const INCIDENT: Names = Names {
    table: "Incident",
    noun: "incident",
    service: "IncidentService",
    state_keys: ["currentIncidentStateId", "currentIncidentState"],
    state_title: "Incident State",
    state_table: "IncidentState",
    no_created_state_message: "Created incident state not found for this project. Please add created incident state from settings.",
    timeline_table: "IncidentStateTimeline",
    record_column: "incidentId",
    timeline_state_keys: ["incidentStateId", "incidentState"],
    kind: StateTimelineRecordKind::Incident,
    owner_notified_column: "isOwnerNotifiedOfResourceCreation",
    owner_user_table: "IncidentOwnerUser",
    owner_team_table: "IncidentOwnerTeam",
    episode_keys: ["incidentEpisodeId", "incidentEpisode"],
    episode_refusal: "incidentEpisodeId cannot be set directly. Add the incident to an episode, or remove it from one, through the episode's members (Incident Episode Member, /incident-episode-member): OneUptime sets the incident's episode from them.",
    number_column: "incidentNumber",
    number_with_prefix_column: "incidentNumberWithPrefix",
    counter_column: "incidentCounter",
    starts_at_column: "incidentNumbersStartAt",
    prefix_column: "incidentNumberPrefix",
};

pub(super) const ALERT: Names = Names {
    table: "Alert",
    noun: "alert",
    service: "AlertService",
    state_keys: ["currentAlertStateId", "currentAlertState"],
    state_title: "Alert State",
    state_table: "AlertState",
    no_created_state_message: "Created alert state not found for this project. Please add created alert state from settings.",
    timeline_table: "AlertStateTimeline",
    record_column: "alertId",
    timeline_state_keys: ["alertStateId", "alertState"],
    kind: StateTimelineRecordKind::Alert,
    owner_notified_column: "isOwnerNotifiedOfAlertCreation",
    owner_user_table: "AlertOwnerUser",
    owner_team_table: "AlertOwnerTeam",
    episode_keys: ["alertEpisodeId", "alertEpisode"],
    episode_refusal: "alertEpisodeId cannot be set directly. Add the alert to an episode, or remove it from one, through the episode's members (Alert Episode Member, /alert-episode-member): OneUptime sets the alert's episode from them.",
    number_column: "alertNumber",
    number_with_prefix_column: "alertNumberWithPrefix",
    counter_column: "alertCounter",
    starts_at_column: "alertNumbersStartAt",
    prefix_column: "alertNumberPrefix",
};

impl Names {
    /// Its owners' tables, of which the owners its create picks are asked
    /// (`OwnerRuleAssignment.checkOwnersPickedOnCreate`).
    const fn owner_picks(&self) -> OwnerPicks<'static> {
        OwnerPicks {
            owner_user_table: self.owner_user_table,
            owner_team_table: self.owner_team_table,
            record_column: self.record_column,
        }
    }

    const fn delete_spec(&self) -> TimelineDeleteSpec {
        TimelineDeleteSpec {
            timeline_table: self.timeline_table,
            record_column: self.record_column,
            state_column: self.timeline_state_keys[0],
            parent_table: self.table,
            parent_state_column: self.state_keys[0],
            state_table: Some(self.state_table),
            kind: self.kind,
            updates_resolved_at: false,
        }
    }
}

/// An incident's other names of what a template fills in, the ID column first.
pub(super) const TEMPLATE_KEYS: [&str; 2] =
    ["createdIncidentTemplateId", "createdIncidentTemplate"];
pub(super) const SEVERITY_KEYS: [&str; 2] = ["incidentSeverityId", "incidentSeverity"];
pub(super) const CHANGE_MONITOR_STATUS_KEYS: [&str; 2] =
    ["changeMonitorStatusToId", "changeMonitorStatusTo"];
pub(super) const POSTMORTEM_STATUS_KEYS: [&str; 2] = ["postmortemStatusId", "postmortemStatus"];

/// The lists an incident template fills in on an incident that names none of its own.
pub(super) const TEMPLATE_LISTS: [&str; 9] = [
    "monitors",
    "hosts",
    "kubernetesClusters",
    "dockerHosts",
    "podmanHosts",
    "services",
    "onCallDutyPolicies",
    "labels",
    "statusPages",
];

/// The incident's switch that says whether status page subscribers hear of it.
pub(super) const NOTIFIES_SUBSCRIBERS_ON_CREATE: &str =
    "shouldStatusPageSubscribersBeNotifiedOnIncidentCreated";
/// The incident episode's switch that says whether status page subscribers hear of it.
pub(super) const NOTIFIES_SUBSCRIBERS_ON_EPISODE_CREATE: &str =
    "shouldStatusPageSubscribersBeNotifiedOnEpisodeCreated";

/// What a status page subscriber notification that is not sent says.
pub(super) const SUBSCRIBERS_SKIPPED_ON_CREATE_MESSAGE: &str =
    "Notifications skipped as subscribers are not to be notified for this incident.";
pub(super) const SUBSCRIBERS_SKIPPED_ON_STATE_CHANGE_MESSAGE: &str =
    "Notifications skipped as subscribers are not to be notified for this incident state change.";
pub(super) const SUBSCRIBERS_SKIPPED_ON_EPISODE_CREATE_MESSAGE: &str =
    "Notifications skipped as subscribers are not to be notified for this incident episode.";
pub(super) const SUBSCRIBERS_SKIPPED_ON_INCIDENT_EPISODE_STATE_CHANGE_MESSAGE: &str =
    "Notifications skipped as subscribers are not to be notified for this incident episode state change.";
pub(super) const SUBSCRIBERS_SKIPPED_ON_SCHEDULED_MAINTENANCE_STATE_CHANGE_MESSAGE: &str = "Notifications skipped as subscribers are not to be notified for this scheduled maintenance state change.";
/// What a state change says whose public note is the message subscribers get about it
/// (`StateChangeSubscriberNotification.sentByPublicNoteMessage`).
pub(super) const SUBSCRIBERS_TOLD_BY_NOTE_MESSAGE: &str = "Subscribers are notified by the public note posted with this state change, so they get one message instead of two.";

/// What a multi-incident status page scope update is told when matched incidents hold different
/// status pages that the caller cannot read (`IncidentService.getScopedStatusPageIdsHiddenFromCaller`).
pub(super) const DIFFERENT_HIDDEN_STATUS_PAGES_MESSAGE: &str = "These incidents are limited to different status pages that you do not have access to, so their status pages cannot be changed together. Change them one at a time.";

/// How long the owners' "Created" notification is held at most, as Node's log line says it
/// (`CreatedNotificationHold.HELD_FOR_AT_MOST_MINUTES`).
pub(super) const HELD_FOR_AT_MOST_MINUTES: u32 = 5;

/// What the shared reference check says of a record of another project, which an owner's
/// create skips as Node's `OwnerAddOutcome.NotProjectRecord` does.
pub(super) const NOT_IN_PROJECT: &str = " references records that are not in this project: ";

/// Where a new incident or alert starts (Node's `StartingStage`): open, acknowledged or
/// resolved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum StartingStage {
    Open,
    Acknowledged,
    Resolved,
}

/// Node's `StartingStageUtil.getStartingState`: where a record created in `state_id` starts,
/// by the rules every reader shares; `None` for a state the project's `states` do not have.
pub(super) fn starting_stage(states: &[StateDefinition], state_id: &str) -> Option<StartingStage> {
    let id = state_id.trim().to_lowercase();
    let known = !id.is_empty() && states.iter().any(|state| state.id.to_lowercase() == id);
    known.then(|| {
        if is_resolved_among(states, &id) {
            StartingStage::Resolved
        } else if is_acknowledged_among(states, &id) {
            StartingStage::Acknowledged
        } else {
            StartingStage::Open
        }
    })
}

/// Where an incident starts in the state its create picks: there, at the stage that state is at
/// among the project's `states` - refused, as Node refuses it, when the project has no such
/// state.
pub(super) fn picked_start(
    states: &[StateDefinition],
    picked: String,
) -> Result<(String, StartingStage), DbError> {
    match starting_stage(states, &picked) {
        Some(stage) => Ok((picked, stage)),
        None => refuse(INVALID_INCIDENT_STATE_MESSAGE),
    }
}

/// A place in a list as Node reads one (`toListOrderNumber`, of a whole-number column).
pub(super) fn list_order(value: &Value) -> Option<i32> {
    value.as_i64().and_then(|order| i32::try_from(order).ok())
}

/// What Node's `value.toString()` gives of a value a request's JSON was read into: an
/// ObjectID's id, text as it is, nothing for null, anything else as JavaScript writes it.
pub(super) fn id_text(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::Object(wire) if wire.get("_type").and_then(Value::as_str) == Some("ObjectID") => {
            wire.get("value").map(id_text).unwrap_or_default()
        }
        other => js::to_string(other),
    }
}

/// What `result` holds, or `fallback` once its failure is logged as `message` says: a step
/// Node's chains log and go on from (`logger.error(...)`).
pub(super) fn or_logged<T, E: Display>(result: Result<T, E>, fallback: T, message: &str) -> T {
    result.unwrap_or_else(|error| {
        tracing::error!("{message}: {error}");
        fallback
    })
}

/// Node's `StateChangeLogScreenshots.leaveOut` of `column`: a monitor's state change log keeps
/// no Synthetic monitor screenshots, each run that had some saying so instead
/// (`areScreenshotsOmitted`); other screenshots, a custom script's, stay.
pub(super) fn leave_out_screenshots(data: &mut PgRow, column: &str) {
    let Some(log) = data.get(column).filter(|log| log.is_object()) else {
        return;
    };
    if has_screenshots(log, 0) {
        let copy = copy_without_screenshots(log, 0);
        data.insert(column.to_string(), copy);
    }
}

/// How deep `leaveOut` looks.
pub(super) const SCREENSHOTS_MAX_DEPTH: usize = 12;
/// Where a Synthetic monitor's runs are, and their screenshots.
pub(super) const SYNTHETIC_RUNS: &str = "syntheticMonitorResponse";

pub(super) fn run_has_screenshots(run: &Value) -> bool {
    run.get("screenshots")
        .and_then(Value::as_object)
        .is_some_and(|screenshots| !screenshots.is_empty())
}

pub(super) fn has_screenshots(value: &Value, depth: usize) -> bool {
    if depth > SCREENSHOTS_MAX_DEPTH {
        return false;
    }
    match value {
        Value::Array(items) => items.iter().any(|item| has_screenshots(item, depth + 1)),
        Value::Object(object) => object.iter().any(|(key, child)| {
            let runs = child.as_array().filter(|_| key == SYNTHETIC_RUNS);
            runs.is_some_and(|runs| runs.iter().any(run_has_screenshots))
                || has_screenshots(child, depth + 1)
        }),
        _ => false,
    }
}

pub(super) fn copy_without_screenshots(value: &Value, depth: usize) -> Value {
    if depth > SCREENSHOTS_MAX_DEPTH {
        return value.clone();
    }
    match value {
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| copy_without_screenshots(item, depth + 1))
                .collect(),
        ),
        Value::Object(object) => Value::Object(
            object
                .iter()
                .map(|(key, child)| {
                    let copy = match child {
                        Value::Array(runs) if key == SYNTHETIC_RUNS => Value::Array(
                            runs.iter()
                                .map(|run| run_without_screenshots(run, depth + 2))
                                .collect(),
                        ),
                        _ => copy_without_screenshots(child, depth + 1),
                    };
                    (key.clone(), copy)
                })
                .collect(),
        ),
        _ => value.clone(),
    }
}

pub(super) fn run_without_screenshots(run: &Value, depth: usize) -> Value {
    let mut copy = copy_without_screenshots(run, depth);
    if let (true, Value::Object(fields)) = (run_has_screenshots(run), &mut copy) {
        fields.remove("screenshots");
        fields.insert("areScreenshotsOmitted".to_string(), json!(true));
    }
    copy
}

/// Node's `CreatedNotificationHold.hold`: a new record's "Created" notification waits for its
/// owners - written as told, with the moment it was held - unless the create says it is told
/// already.
pub(super) fn hold_created_notification(data: &mut PgRow, column: &str) {
    if data.get(column) == Some(&json!(true)) {
        data.remove("createdNotificationHeldAt");
    } else {
        data.insert(column.to_string(), json!(true));
        data.insert("createdNotificationHeldAt".to_string(), json!(now_text()));
    }
}

/// Node's `EpisodeMembershipReference.refuseWriteMadeInProject`: a record joins an episode
/// through the episode's members, never by a write of its own - unless OneUptime writes it
/// (`isRoot`, in no project). Applies to both creates and updates (`A4-T2-18`).
pub(super) fn refuse_episode_written(
    names: &Names,
    data: &PgRow,
    props: &InteractionProps,
) -> Result<(), DbError> {
    let is_server_write = props.is_root && props.tenant_id.is_none();
    if !is_server_write && is_present(data, &names.episode_keys) {
        return refuse(names.episode_refusal);
    }
    Ok(())
}

/// The project a create is made in (`createBy.props.tenantId || createBy.data.projectId`): a
/// request's, or the one OneUptime's own write names; one made in none is refused in Node's
/// words.
pub(super) fn project_of_create(names: &Names, create_by: &CreateBy) -> Result<String, DbError> {
    let props = &create_by.props;
    let project = props
        .tenant_id
        .clone()
        .or_else(|| create_by.data.get("projectId").and_then(read_id));
    match project {
        Some(project) if props.is_root || props.tenant_id.is_some() => Ok(project),
        _ => refuse(format!("ProjectId required to create {}.", names.noun)),
    }
}

/// The project's states of `state_table`, read as OneUptime reads them, top of the list first.
pub(super) async fn project_states_for_table(
    ctx: HookContext<'_>,
    state_table: &str,
    project_id: &str,
) -> Result<Vec<StateDefinition>, DbError> {
    let rows = read(
        ctx,
        state_table,
        object([("projectId", json!(project_id))]),
        &[
            "_id",
            "name",
            "order",
            "isCreatedState",
            "isAcknowledgedState",
            "isResolvedState",
        ],
        Some(("order", "ASC")),
    )
    .await?;
    let flag = |row: &PgRow, column: &str| row.get(column) == Some(&json!(true));
    Ok(rows
        .iter()
        .map(|row| StateDefinition {
            id: id_of(row, "_id"),
            project_id: project_id.to_string(),
            name: row
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            order: row.get("order").and_then(list_order),
            is_created_state: flag(row, "isCreatedState"),
            is_acknowledged_state: flag(row, "isAcknowledgedState"),
            is_resolved_state: flag(row, "isResolvedState"),
        })
        .collect())
}

/// The project's states of `names`' kind, read as OneUptime reads them, top of the list first.
pub(super) async fn project_states(
    ctx: HookContext<'_>,
    names: &Names,
    project_id: &str,
) -> Result<Vec<StateDefinition>, DbError> {
    project_states_for_table(ctx, names.state_table, project_id).await
}

/// The project's created state from `state_table`, refused with `missing_message` when none exists.
pub(super) async fn created_state_id_for_table(
    ctx: HookContext<'_>,
    state_table: &str,
    missing_message: &str,
    project_id: &str,
) -> Result<String, DbError> {
    let query = object([
        ("projectId", json!(project_id)),
        ("isCreatedState", json!(true)),
    ]);
    let rows = find_rows(
        ctx,
        state_table,
        query,
        columns(&["_id"]),
        Some(("_id", "ASC")),
        1,
    )
    .await?;
    match rows.first().map(|row| id_of(row, "_id")) {
        Some(id) if !id.is_empty() => Ok(id),
        _ => refuse(missing_message),
    }
}

/// Node's `getCreatedIncidentStateId` / `getCreatedAlertStateId`: the project's created
/// state, refused in Node's words when it has none.
pub(super) async fn created_state_id(
    ctx: HookContext<'_>,
    names: &Names,
    project_id: &str,
) -> Result<String, DbError> {
    created_state_id_for_table(
        ctx,
        names.state_table,
        names.no_created_state_message,
        project_id,
    )
    .await
}

/// Node's `ProjectService.takeNextNumber` for arbitrary project counter/start/prefix columns.
pub(super) async fn take_next_number_for_columns(
    postgres: Option<&PgPool>,
    counter: &str,
    starts_at: &str,
    prefix: &str,
    project_id: &str,
) -> Result<(i64, Option<String>), DbError> {
    let pool = postgres.ok_or_else(|| DbError::Database(NO_POSTGRES_MESSAGE.to_string()))?;
    let sql = format!(
        r#"UPDATE "Project" SET "{counter}" = GREATEST("{counter}" + 1, COALESCE("{starts_at}", 0)) WHERE "_id" = $1::uuid RETURNING "{counter}" AS "counter", "{prefix}" AS "prefix""#
    );
    let translate = |error| PostgresErrorTranslator::translate_sqlx(&error, Some("Project"));
    let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(project_id)
        .fetch_optional(pool)
        .await
        .map_err(translate)?;
    let row = row.ok_or_else(|| no_next_number(counter, project_id))?;
    let number: i32 = row.try_get("counter").map_err(translate)?;
    let prefix: Option<String> = row.try_get("prefix").map_err(translate)?;
    Ok((
        i64::from(number),
        prefix.filter(|prefix| !prefix.is_empty()),
    ))
}

/// Node's `ProjectService.takeNextNumber`: the project's next number of `names`' kind, and its
/// prefix, taken in one statement - safe across servers - from the project's counter, never
/// below where its numbers start.
pub(super) async fn take_next_number(
    postgres: Option<&PgPool>,
    names: &Names,
    project_id: &str,
) -> Result<(i64, Option<String>), DbError> {
    take_next_number_for_columns(
        postgres,
        names.counter_column,
        names.starts_at_column,
        names.prefix_column,
        project_id,
    )
    .await
}

/// What a create is told when its project's next number could not be taken: the project went
/// before its number was.
pub(super) fn no_next_number(counter: &str, project_id: &str) -> DbError {
    DbError::BadData(format!(
        "OneUptime could not read the next number ({counter}) of project {project_id}, so none was taken. Try again."
    ))
}

/// The number `names`' record takes: as it was counted, and with the project's prefix
/// (`NumberPrefixUtil.formatNumber`).
pub(super) fn write_number(data: &mut PgRow, names: &Names, number: i64, prefix: Option<&str>) {
    data.insert(names.number_column.to_string(), json!(number));
    data.insert(
        names.number_with_prefix_column.to_string(),
        json!(NumberPrefixUtil::format_number(prefix, number)),
    );
}

/// Node's `StateChangeSubscriberNotification.getDecision`: a create whose `switch` says
/// subscribers are not told is skipped, in `skipped`'s words; one that says they are is pending,
/// or told already by the public note posted with it.
pub(super) fn decide_subscribers(
    data: &mut PgRow,
    switch: &str,
    status_column: &str,
    skipped: &str,
    is_told_by_note: bool,
) {
    let (status, message) = match data.get(switch) {
        Some(Value::Bool(false)) => ("Skipped", Some(skipped)),
        Some(Value::Bool(true)) if is_told_by_note => {
            ("Success", Some(SUBSCRIBERS_TOLD_BY_NOTE_MESSAGE))
        }
        Some(Value::Bool(true)) => ("Pending", None),
        _ => return,
    };
    data.insert(status_column.to_string(), json!(status));
    if let Some(message) = message {
        data.insert(
            "subscriberNotificationStatusMessage".to_string(),
            json!(message),
        );
    }
}

/// An incident's or an alert's own record (`IncidentService`, `AlertService`).
pub(super) struct RecordHooks {
    record: Record,
    /// The database the services' own statements run in.
    postgres: Option<PgPool>,
    /// Encryption secret used for private-record episode grouping HMAC keys.
    encryption_secret: String,
    /// The project's AI service, asked before an automatic investigation is queued.
    project_llm: ou_ai::ProjectLlmRelay,
    /// What its feed is written, and its channels told, with.
    feeds: RecordFeeds,
    /// Shared cache for remembering failed initial on-call run feed entries.
    cache: Option<Arc<dyn CacheBackend>>,
    /// What pages the first level of the on-call runs a record starts.
    run_starter: RunStarterRelay,
    /// Live measurement recomputation & ClickHouse analytics sink (`A4-T2-04`).
    analytics: Arc<dyn MeasurementAndAnalyticsSink>,
    /// What merges a postmortem note written outside its editor into the postmortem as people are
    /// editing it, when the server has one.
    postmortem_external_note_change: Option<PostmortemExternalNoteChangeCallback>,
}

/// Counts an incident or an alert just created, which notifies people, for whoever runs OneUptime
/// (`NotificationDeliveryMetrics.recordTrigger` in `IncidentService`'s and `AlertService`'s
/// `onCreateSuccess`): automatic when a monitor or a rule created it, with the type of the
/// monitor that did - an incident's first monitor, an alert's own - and manual when a person did.
pub(super) async fn count_record_trigger(
    pool: Option<&PgPool>,
    record: Record,
    created: &PgRow,
    data: &PgRow,
) {
    let is_automatic = to_stored_boolean(
        created
            .get("isCreatedAutomatically")
            .or_else(|| data.get("isCreatedAutomatically")),
    )
    .unwrap_or(false);
    let monitor_type = match pool {
        Some(pool) if is_automatic => opening_monitor_type(pool, record, created, data).await,
        _ => None,
    };
    notification::count_trigger(
        match record {
            Record::Incident => TriggerType::Incident,
            Record::Alert => TriggerType::Alert,
        },
        is_automatic,
        monitor_type.as_deref(),
    );
}

/// The type of the monitor that opened a record: an alert's monitor, or an incident's first, as
/// its create names them, else as its monitors were written. `None` when it names none, or the
/// monitor cannot be read.
pub(super) async fn opening_monitor_type(
    pool: &PgPool,
    record: Record,
    created: &PgRow,
    data: &PgRow,
) -> Option<String> {
    let first_monitor = |row: &PgRow| {
        row.get("monitors")
            .and_then(Value::as_array)
            .and_then(|monitors| monitors.first())
            .and_then(read_id)
    };
    let named = match record {
        Record::Alert => Some(id_of(created, "monitorId")).filter(|id| !id.is_empty()),
        Record::Incident => first_monitor(created).or_else(|| first_monitor(data)),
    };
    let monitor_id = match named {
        Some(id) => Uuid::parse_str(&id).ok()?,
        None if record == Record::Incident => {
            let incident_id = Uuid::parse_str(&id_of(created, "_id")).ok()?;
            sqlx::query_scalar::<_, Uuid>(
                r#"SELECT "monitorId" FROM "IncidentMonitor" WHERE "incidentId" = $1
                   ORDER BY "monitorId" ASC LIMIT 1"#,
            )
            .bind(incident_id)
            .fetch_optional(pool)
            .await
            .ok()
            .flatten()?
        }
        None => return None,
    };
    sqlx::query_scalar::<_, Option<String>>(
        r#"SELECT "monitorType" FROM "Monitor" WHERE "_id" = $1"#,
    )
    .bind(monitor_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten()
    .flatten()
}

/// Maximum alerts that can be linked when declaring an incident (`MAX_ALERTS_PER_INCIDENT_LINK_ACTION`).
pub(super) const MAX_ALERTS_PER_INCIDENT_LINK_ACTION: usize = 50;

/// How many alerts are asked about at once: each question reads the database a few times.
const ALERTS_CHECKED_AT_ONCE: usize = 5;

/// Validated alert-linking instructions carried from `Incident.on_before_create` to `on_create_success`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct CarriedIncidentAlerts {
    alert_ids_to_link: Vec<String>,
    acknowledged_alert_state_id: Option<String>,
    alert_ids_to_acknowledge: Vec<String>,
    carry_over_alert_owners: bool,
    /// The name of the alert incident rule declaring the incident, which OneUptime's own engine
    /// names (`INCIDENT_DECLARED_BY_ALERT_INCIDENT_RULE_KEY`).
    declared_by_rule_name: Option<String>,
}

/// `miscDataProps` key naming the alert incident rule that declares an incident from its alert
/// (`INCIDENT_DECLARED_BY_ALERT_INCIDENT_RULE_KEY`): read off OneUptime's own creates only, so no
/// API request can put a rule's name on an incident it declared itself.
pub(crate) const DECLARED_BY_ALERT_INCIDENT_RULE_KEY: &str = "declaredByAlertIncidentRule";

/// Rows captured before an incident/alert/episode update so `on_update_success` knows each
/// record's `projectId` for feed items and on-call rule re-evaluation.
#[derive(Debug, Clone)]
pub(super) struct RecordUpdateCarry {
    rows: Vec<(String, String)>,
}

/// The incidents or alerts an update writes, as they were before it: what its feed entry compares
/// them with ([`select_to_tell`]), the project each is in, pre-update severity/labels/reminders
/// values, and any status-page scope changes (`A4-T2-05`, `A4-T2-18`).
#[derive(Debug, Clone)]
struct EditedRecords {
    before: Vec<PgRow>,
    scope_changes: std::collections::HashMap<String, StatusPageScopeCarry>,
}

/// Rows and episodes captured before an incident/alert delete so `on_delete_success` can
/// release paused monitors, recount affected episodes, and cancel active on-call runs.
#[derive(Debug, Clone)]
pub(super) struct RecordDeleteCarry {
    rows: Vec<PgRow>,
    /// The project of each episode, and the episode.
    episodes: HashSet<(Uuid, Uuid)>,
}

pub(super) fn has_record_feed_update(data: &PgRow) -> bool {
    data.contains_key("rootCause")
        || data.contains_key("remediationNotes")
        || data.contains_key("postmortemNote")
        || data.contains_key("title")
        || data.contains_key("description")
        || data.contains_key("incidentSeverityId")
        || data.contains_key("alertSeverityId")
        || data.contains_key("labels")
}

/// Whether an update writes something that on-call and owner rules match on: a severity (under
/// either of `severity_keys`), title, description, labels or monitors.
fn writes_rule_input(data: &PgRow, severity_keys: &[&str]) -> bool {
    let columns = ["title", "description", "labels", "monitors"];
    is_present(data, severity_keys) || columns.iter().any(|column| data.contains_key(*column))
}

/// Queues with an update of `rows` the job that pages for the change of each, should this server
/// not get to it. `changed` says what of a row the data written changes for who is paged.
fn queue_pages_with_update(
    update_by: &mut UpdateBy,
    kind: TriggeredRecordKind,
    rows: &[PgRow],
    changed: impl Fn(&PgRow, &PgRow) -> Changed,
) {
    for row in rows {
        let project_id = Uuid::parse_str(&id_of(row, "projectId"));
        let record_id = Uuid::parse_str(&id_of(row, "_id"));
        let (Ok(project_id), Ok(record_id)) = (project_id, record_id) else {
            continue;
        };
        let change = RecordChange {
            kind,
            project_id,
            record_id,
            changed: changed(&update_by.data, row),
        };
        let job = change.job(Uuid::new_v4());
        update_by.jobs.insert(record_id, job);
    }
}

/// Starts the pages of `change`, which `update_by` wrote, behind it.
async fn page_for_update(
    feed: PagingFeedDeps<'_>,
    run_starter: &RunStarterRelay,
    change: RecordChange,
    update_by: &UpdateBy,
) {
    let queued = update_by.jobs.get(&change.record_id).cloned();
    let job = queued.unwrap_or_else(|| change.job(Uuid::new_v4()));
    change.page_now(feed, run_starter, &job).await;
}

/// Whether an edit writes something its own entry does not tell of, and whose records are read.
pub(super) fn is_told_alone(written: &PgRow) -> bool {
    written.contains_key("postmortemNote") || written.contains_key("enableReminders")
}

/// Whether an edit writes what a record's channels' topic says
/// (`WorkspaceChannelTopic.refreshAfterUpdate`).
pub(super) fn changes_topic(written: &PgRow) -> bool {
    [
        "title",
        "incidentSeverityId",
        "incidentSeverity",
        "alertSeverityId",
        "alertSeverity",
    ]
    .iter()
    .any(|column| written.contains_key(*column))
}

pub(super) async fn post_episode_update_feeds(
    ctx: HookContext<'_>,
    feed_kind: FeedRecordKind,
    project_id: &str,
    record_id: &str,
    data: &PgRow,
    props: &InteractionProps,
) {
    if let Some(rc) = data.get("rootCause").and_then(Value::as_str) {
        let trimmed = rc.trim();
        let more = (!trimmed.is_empty()).then(|| trimmed.to_string());
        feeds::write_feed_entry(
            ctx.service,
            feeds::FeedEntryWrite {
                kind: feed_kind,
                project_id,
                record_id,
                event_type: "RootCause",
                markdown: "Episode root cause was updated.".to_string(),
                more_info: more,
                display_color: Some(BLUE_500.to_string()),
            },
            props,
        )
        .await;
    }
    if feed_kind == FeedRecordKind::IncidentEpisode {
        if let Some(notes) = data.get("remediationNotes").and_then(Value::as_str) {
            let trimmed = notes.trim();
            let more = (!trimmed.is_empty()).then(|| trimmed.to_string());
            feeds::write_feed_entry(
                ctx.service,
                feeds::FeedEntryWrite {
                    kind: feed_kind,
                    project_id,
                    record_id,
                    event_type: "RemediationNotes",
                    markdown: "Episode remediation notes were updated.".to_string(),
                    more_info: more,
                    display_color: Some(BLUE_500.to_string()),
                },
                props,
            )
            .await;
        }
        if let Some(pm) = data.get("postmortemNote").and_then(Value::as_str) {
            let trimmed = pm.trim();
            let more = (!trimmed.is_empty()).then(|| trimmed.to_string());
            feeds::write_feed_entry(
                ctx.service,
                feeds::FeedEntryWrite {
                    kind: feed_kind,
                    project_id,
                    record_id,
                    event_type: "PostmortemNote",
                    markdown: "Episode postmortem note was updated.".to_string(),
                    more_info: more,
                    display_color: Some(BLUE_500.to_string()),
                },
                props,
            )
            .await;
        }
    }
    if data.contains_key("incidentSeverityId") || data.contains_key("alertSeverityId") {
        feeds::write_feed_entry(
            ctx.service,
            feeds::FeedEntryWrite {
                kind: feed_kind,
                project_id,
                record_id,
                event_type: "SeverityChanged",
                markdown: "Episode severity was updated.".to_string(),
                more_info: None,
                display_color: Some(BLUE_500.to_string()),
            },
            props,
        )
        .await;
    }
    let mut changed_fields: Vec<&str> = Vec::new();
    if data.contains_key("title") {
        changed_fields.push("title");
    }
    if data.contains_key("description") {
        changed_fields.push("description");
    }
    if data.contains_key("labels") {
        changed_fields.push("labels");
    }
    if !changed_fields.is_empty() {
        let label = changed_fields.join(", ");
        feeds::write_feed_entry(
            ctx.service,
            feeds::FeedEntryWrite {
                kind: feed_kind,
                project_id,
                record_id,
                event_type: "EpisodeUpdated",
                markdown: format!("Episode updated ({label})."),
                more_info: None,
                display_color: Some(BLUE_500.to_string()),
            },
            props,
        )
        .await;
    }
}

/// Cancels all active `OnCallDutyPolicyExecutionLog` runs and their active `UserOnCallLog` rows
/// triggered by any of `deleted_ids` on `run_column`.
pub(super) async fn cancel_active_on_call_runs_for_records(
    pool: &PgPool,
    run_column: &str,
    deleted_ids: &[Uuid],
    noun: &str,
) {
    let run_msg = format!("Execution stopped because the {noun} was deleted.");
    let page_msg = format!("Stopped because the {noun} was deleted.");
    let stopped_runs: Result<Vec<Uuid>, sqlx::Error> =
        sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"UPDATE "OnCallDutyPolicyExecutionLog"
               SET "status" = 'Execution Completed',
                   "statusMessage" = $2,
                   "acknowledgementTimeoutStartedAt" = NULL,
                   "updatedAt" = NOW()
               WHERE "{run_column}" = ANY($1)
                 AND "status" IN ('Scheduled', 'Started', 'Executing', 'Waiting')
                 AND "deletedAt" IS NULL
               RETURNING "_id""#
        )))
        .bind(deleted_ids)
        .bind(&run_msg)
        .fetch_all(pool)
        .await;

    match stopped_runs {
        Ok(run_ids) if !run_ids.is_empty() => {
            if let Err(err) = sqlx::query(
                r#"UPDATE "UserOnCallLog"
                   SET "status" = 'Completed',
                       "statusMessage" = $2,
                       "updatedAt" = NOW()
                   WHERE "onCallDutyPolicyExecutionLogId" = ANY($1)
                     AND "status" IN ('Scheduled', 'Started', 'Executing', 'Already Paged')
                     AND "deletedAt" IS NULL"#,
            )
            .bind(&run_ids)
            .bind(&page_msg)
            .execute(pool)
            .await
            {
                tracing::error!(
                    error = %err,
                    "Failed to cancel active UserOnCallLog rows for deleted record"
                );
            }
        }
        Ok(_) => {}
        Err(err) => {
            tracing::error!(
                column = run_column,
                error = %err,
                "Failed to cancel active OnCallDutyPolicyExecutionLog rows for deleted record"
            );
        }
    }
}

/// Who moved a record to the state `created` names: the member the state row credits, else
/// whoever asked for it. None for an API key, a workflow and OneUptime itself.
pub(super) fn changed_by(created: &PgRow, props: &InteractionProps) -> Option<Uuid> {
    let credited = id_of(created, "createdByUserId");
    let user_id = if credited.is_empty() {
        props.user_id.as_deref()
    } else {
        Some(credited.as_str())
    };
    user_id.and_then(|id| Uuid::parse_str(id).ok())
}

/// What the on-call runs a record's change writes tell its feed with
/// ([`crate::paging_feed::runs`]): the records' service the hook runs through.
pub(super) fn run_feed<'a>(
    pool: &'a PgPool,
    ctx: HookContext<'a>,
    feeds: &'a RecordFeeds,
    cache: Option<&'a dyn CacheBackend>,
) -> PagingFeedDeps<'a> {
    PagingFeedDeps {
        pool,
        service: ctx.service,
        dashboard_url: &feeds.dashboard_url,
        workspace_messaging: Some(&feeds.workspace_messaging),
        cache,
    }
}

/// Keeps the record-creation page start (`monitor_data_received` when inside a monitor trigger
/// with an arrival timestamp `<= createdAt`, else `record_created`) for each immediately-scheduled
/// policy run so the escalation worker that promotes `Scheduled` -> `Executing` times its first
/// notifications from the true trigger (`OnCallPageTiming.runAsRecordIsCreated`).
async fn remember_created_record_runs_page_start(
    cache: Option<&dyn CacheBackend>,
    created: &PgRow,
    immediate_run_ids: &[Uuid],
) {
    let Some(cache) = cache else {
        return;
    };
    if immediate_run_ids.is_empty() {
        return;
    }
    let record_created_at = created
        .get("createdAt")
        .and_then(moment_of)
        .unwrap_or_else(Utc::now);
    let moment = on_call_timing::record_creation_page_start(record_created_at);
    for run_id in immediate_run_ids {
        on_call_timing::remember_run_page_start(cache, &run_id.to_string(), moment).await;
    }
}

/// What follows once the runs of a record's on-call policies are written: its feed tells of them,
/// or that nobody is paged about one that was created already handled, and those that are due page
/// at once. `created` is the new row that had them start.
pub(super) async fn start_runs(
    feed: PagingFeedDeps<'_>,
    run_starter: &RunStarterRelay,
    (kind, project_id, record_id): (TriggeredRecordKind, Uuid, Uuid),
    created: &PgRow,
    scheduled: &ScheduledRecordPolicies,
) {
    let due_now = &scheduled.immediate_execution_log_ids;
    remember_created_record_runs_page_start(feed.cache, created, due_now).await;
    let (record, did) = ((project_id, record_id), &scheduled.rules_did);
    tell_on_call_rules(feed.pool, feed.service, kind, record, did).await;
    // Left to the record's follow-up job when it fails.
    or_logged(
        tell_that_no_one_was_paged(feed.pool, feed.service, kind, record, scheduled).await,
        (),
        "The feed of a record created already handled could not be told that nobody was paged",
    );
    tell_runs_created(feed, &scheduled.execution_log_ids).await;
    run_starter.start_in_background(due_now.clone());
}
