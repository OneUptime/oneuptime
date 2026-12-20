//! The hooks of incidents', alerts', and episodes' own records and of their state timelines
//! (`IncidentService`, `AlertService`, `IncidentEpisodeService`, `AlertEpisodeService`,
//! `IncidentStateTimelineService`, `AlertStateTimelineService`,
//! `IncidentEpisodeStateTimelineService`, `AlertEpisodeStateTimelineService`,
//! `ScheduledMaintenanceStateTimelineService`): what a new incident, alert, or episode is given
//! before it is written - its project's starting state and its number among it - the first row of
//! its state timeline once it is, the owners and roles its create hands over, its on-call rules
//! and policies' real pages, its status-page scope updates, and the state each row its timeline
//! gains (or loses on delete) moves it to.

use super::episode_roles;
use super::feeds::{self, FeedRecordKind};
use super::incident_templates::{
    readable_status_pages, status_pages_of_readable_templates, unreadable_status_pages_message,
};
use super::lifecycle::{self, TimelineStateLock};
use super::moved_together::{self, TakenAlongBy};
use super::state_on_update::{
    StateWrittenByUpdate, ALERT_EPISODE_STATE, ALERT_STATE, INCIDENT_EPISODE_STATE, INCIDENT_STATE,
};
use super::{
    columns, find_rows, id_of, is_project_member, is_set, is_uuid, millis_text, moment_of,
    now_text, object, project_of, read, refuse, table, IncidentsHookDeps,
};
use crate::escalation::TriggeredRecordKind;
use crate::grouping::{
    group_record_in_postgres_with_options, GroupingOutcome, GROUPING_RULE_ADDITIONS_KEY,
    GROUPING_RULE_REOPEN_KEY,
};
use crate::monitor_pause::apply_monitors_on_incident_create;
use crate::paging_feed::runs::tell_runs_created;
use crate::paging_feed::PagingFeedDeps;
use crate::record_on_call::{
    on_record_state_changed, reevaluate_waiting_runs_on_record_change_with_feed,
    schedule_on_call_policies_for_record,
};
use crate::rules::{
    apply_label_rules, apply_owner_rules, apply_privacy_rules, apply_runbook_rules,
    evaluate_alert_incident_rules, on_incident_state_changed_sla, recalculate_sla_for_incident,
    refresh_reminder_schedule, start_sla_for_incident, AlertIncidentRuleResult, ReminderRecordKind,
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
use ou_cache::CacheBackend;
use ou_db_pg::relation_id::{
    is_present, read as read_id, read_consistent, read_into_id_column, stamp,
};
use ou_db_pg::workspace_messaging::{WorkspaceEventType, WorkspaceRecord};
use ou_db_pg::{
    CarryForward, CreateBy, DbError, DeleteBy, HookContext, HookRegistryError, InteractionProps,
    ModelHooks, OnCreate, OnDelete, OnUpdate, PgHookRegistry, PgRow, PostgresErrorTranslator,
    UpdateBy,
};
use ou_delivery_ledger::timing as on_call_timing;
use ou_model_hooks::column_value::to_stored_boolean;
use ou_model_hooks::edit_entries::select_to_tell;
use ou_model_hooks::feed::{BLUE_500, GREEN_500, RED_500};
use ou_model_hooks::openstack_scoped_rules::{self, ScopedRecord, ScopedRulesMatch};
use ou_model_hooks::owner_picks::{check_owners_picked_on_create, OwnerPicks};
use ou_model_hooks::record_entries::RecordFeeds;
use ou_model_hooks::service_references::check_create_for_table;
use ou_model_hooks::state_changes::StateChange;
use ou_model_hooks::{js, record_follow_up};
use ou_runtime::app_metrics::notification::{self, TriggerType};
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

async fn apply_privacy_rules_on_create_now(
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
                    feed_kind,
                    &project_id,
                    &record_id,
                    "PrivacyRuleExecuted",
                    markdown,
                    None,
                    Some(RED_500.to_string()),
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
            }),
        )?;
    }
    for episode in [EpisodeRecord::Incident, EpisodeRecord::Alert] {
        let hooks = EpisodeHooks {
            episode,
            postgres: deps.postgres.clone(),
            feeds: deps.feeds(),
            cache: deps.cache.clone(),
        };
        registry.register(episode.names().table, Arc::new(hooks))?;
        registry.register(
            episode.names().timeline_table,
            Arc::new(EpisodeTimelineHooks {
                episode,
                postgres: deps.postgres.clone(),
                feeds: deps.feeds(),
                cache: deps.cache.clone(),
            }),
        )?;
    }
    registry.register(
        "ScheduledMaintenanceStateTimeline",
        Arc::new(ScheduledMaintenanceStateTimelineHooks {
            postgres: deps.postgres.clone(),
            feeds: deps.feeds(),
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
const INVALID_INCIDENT_STATE_MESSAGE: &str =
    "Invalid incident state provided. The state does not exist or does not belong to this project.";

/// What an open incident declared by hand with no on-call policy is told in a project that
/// requires one (`INCIDENT_ON_CALL_POLICY_REQUIREMENT_MESSAGES.missingOnCallPolicy`).
pub const MISSING_ON_CALL_POLICY_MESSAGE: &str = "Select at least one on-call policy to declare this incident. This project requires an on-call policy on every open incident declared by hand.";

/// The two kinds of record these hooks keep.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Record {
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
struct Names {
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

const INCIDENT: Names = Names {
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

const ALERT: Names = Names {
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
}

/// An incident's other names of what a template fills in, the ID column first.
const TEMPLATE_KEYS: [&str; 2] = ["createdIncidentTemplateId", "createdIncidentTemplate"];
const SEVERITY_KEYS: [&str; 2] = ["incidentSeverityId", "incidentSeverity"];
const CHANGE_MONITOR_STATUS_KEYS: [&str; 2] = ["changeMonitorStatusToId", "changeMonitorStatusTo"];
const POSTMORTEM_STATUS_KEYS: [&str; 2] = ["postmortemStatusId", "postmortemStatus"];

/// The lists an incident template fills in on an incident that names none of its own.
const TEMPLATE_LISTS: [&str; 9] = [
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
const NOTIFIES_SUBSCRIBERS_ON_CREATE: &str =
    "shouldStatusPageSubscribersBeNotifiedOnIncidentCreated";
/// The incident episode's switch that says whether status page subscribers hear of it.
const NOTIFIES_SUBSCRIBERS_ON_EPISODE_CREATE: &str =
    "shouldStatusPageSubscribersBeNotifiedOnEpisodeCreated";

/// What a status page subscriber notification that is not sent says.
const SUBSCRIBERS_SKIPPED_ON_CREATE_MESSAGE: &str =
    "Notifications skipped as subscribers are not to be notified for this incident.";
const SUBSCRIBERS_SKIPPED_ON_STATE_CHANGE_MESSAGE: &str =
    "Notifications skipped as subscribers are not to be notified for this incident state change.";
const SUBSCRIBERS_SKIPPED_ON_EPISODE_CREATE_MESSAGE: &str =
    "Notifications skipped as subscribers are not to be notified for this incident episode.";
const SUBSCRIBERS_SKIPPED_ON_INCIDENT_EPISODE_STATE_CHANGE_MESSAGE: &str =
    "Notifications skipped as subscribers are not to be notified for this incident episode state change.";
const SUBSCRIBERS_SKIPPED_ON_SCHEDULED_MAINTENANCE_STATE_CHANGE_MESSAGE: &str = "Notifications skipped as subscribers are not to be notified for this scheduled maintenance state change.";

/// What a multi-incident status page scope update is told when matched incidents hold different
/// status pages that the caller cannot read (`IncidentService.getScopedStatusPageIdsHiddenFromCaller`).
const DIFFERENT_HIDDEN_STATUS_PAGES_MESSAGE: &str = "These incidents are limited to different status pages that you do not have access to, so their status pages cannot be changed together. Change them one at a time.";

/// How long the owners' "Created" notification is held at most, as Node's log line says it
/// (`CreatedNotificationHold.HELD_FOR_AT_MOST_MINUTES`).
const HELD_FOR_AT_MOST_MINUTES: u32 = 5;

/// What the shared reference check says of a record of another project, which an owner's
/// create skips as Node's `OwnerAddOutcome.NotProjectRecord` does.
const NOT_IN_PROJECT: &str = " references records that are not in this project: ";

/// Where a new incident or alert starts (Node's `StartingStage`): open, acknowledged or
/// resolved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StartingStage {
    Open,
    Acknowledged,
    Resolved,
}

/// Node's `StartingStageUtil.getStartingState`: where a record created in `state_id` starts,
/// by the rules every reader shares; `None` for a state the project's `states` do not have.
fn starting_stage(states: &[StateDefinition], state_id: &str) -> Option<StartingStage> {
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
fn picked_start(
    states: &[StateDefinition],
    picked: String,
) -> Result<(String, StartingStage), DbError> {
    match starting_stage(states, &picked) {
        Some(stage) => Ok((picked, stage)),
        None => refuse(INVALID_INCIDENT_STATE_MESSAGE),
    }
}

/// A place in a list as Node reads one (`toListOrderNumber`, of a whole-number column).
fn list_order(value: &Value) -> Option<i32> {
    value.as_i64().and_then(|order| i32::try_from(order).ok())
}

/// What Node's `value.toString()` gives of a value a request's JSON was read into: an
/// ObjectID's id, text as it is, nothing for null, anything else as JavaScript writes it.
fn id_text(value: &Value) -> String {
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
fn or_logged<T, E: Display>(result: Result<T, E>, fallback: T, message: &str) -> T {
    result.unwrap_or_else(|error| {
        tracing::error!("{message}: {error}");
        fallback
    })
}

/// Node's `StateChangeLogScreenshots.leaveOut` of `column`: a monitor's state change log keeps
/// no Synthetic monitor screenshots, each run that had some saying so instead
/// (`areScreenshotsOmitted`); other screenshots, a custom script's, stay.
fn leave_out_screenshots(data: &mut PgRow, column: &str) {
    let Some(log) = data.get(column).filter(|log| log.is_object()) else {
        return;
    };
    if has_screenshots(log, 0) {
        let copy = copy_without_screenshots(log, 0);
        data.insert(column.to_string(), copy);
    }
}

/// How deep `leaveOut` looks.
const SCREENSHOTS_MAX_DEPTH: usize = 12;
/// Where a Synthetic monitor's runs are, and their screenshots.
const SYNTHETIC_RUNS: &str = "syntheticMonitorResponse";

fn run_has_screenshots(run: &Value) -> bool {
    run.get("screenshots")
        .and_then(Value::as_object)
        .is_some_and(|screenshots| !screenshots.is_empty())
}

fn has_screenshots(value: &Value, depth: usize) -> bool {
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

fn copy_without_screenshots(value: &Value, depth: usize) -> Value {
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

fn run_without_screenshots(run: &Value, depth: usize) -> Value {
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
fn hold_created_notification(data: &mut PgRow, column: &str) {
    if data.get(column) == Some(&json!(true)) {
        data.remove("createdNotificationHeldAt");
    } else {
        data.insert(column.to_string(), json!(true));
        data.insert("createdNotificationHeldAt".to_string(), json!(now_text()));
    }
}

/// Node's `EpisodeMembershipReference.refuseWriteMadeInProject`: a record joins an episode
/// through the episode's members, never by a write of its own - unless OneUptime writes it
/// (`isRoot`, in no project).
fn refuse_episode_written(names: &Names, create_by: &CreateBy) -> Result<(), DbError> {
    let props = &create_by.props;
    let is_server_write = props.is_root && props.tenant_id.is_none();
    if !is_server_write && is_present(&create_by.data, &names.episode_keys) {
        return refuse(names.episode_refusal);
    }
    Ok(())
}

/// The project a create is made in (`createBy.props.tenantId || createBy.data.projectId`): a
/// request's, or the one OneUptime's own write names; one made in none is refused in Node's
/// words.
fn project_of_create(names: &Names, create_by: &CreateBy) -> Result<String, DbError> {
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
async fn project_states_for_table(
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
async fn project_states(
    ctx: HookContext<'_>,
    names: &Names,
    project_id: &str,
) -> Result<Vec<StateDefinition>, DbError> {
    project_states_for_table(ctx, names.state_table, project_id).await
}

/// The project's created state from `state_table`, refused with `missing_message` when none exists.
async fn created_state_id_for_table(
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
async fn created_state_id(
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
async fn take_next_number_for_columns(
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
async fn take_next_number(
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
fn no_next_number(counter: &str, project_id: &str) -> DbError {
    DbError::BadData(format!(
        "OneUptime could not read the next number ({counter}) of project {project_id}, so none was taken. Try again."
    ))
}

/// The number `names`' record takes: as it was counted, and with the project's prefix
/// (`NumberPrefixUtil.formatNumber`).
fn write_number(data: &mut PgRow, names: &Names, number: i64, prefix: Option<&str>) {
    data.insert(names.number_column.to_string(), json!(number));
    data.insert(
        names.number_with_prefix_column.to_string(),
        json!(NumberPrefixUtil::format_number(prefix, number)),
    );
}

/// Node's `StateChangeSubscriberNotification.getDecision` with no public note: a create whose
/// `switch` says subscribers are not told is skipped, in `skipped`'s words; one that says they
/// are is pending.
fn decide_subscribers(data: &mut PgRow, switch: &str, status_column: &str, skipped: &str) {
    match data.get(switch) {
        Some(Value::Bool(false)) => {
            data.insert(status_column.to_string(), json!("Skipped"));
            data.insert(
                "subscriberNotificationStatusMessage".to_string(),
                json!(skipped),
            );
        }
        Some(Value::Bool(true)) => {
            data.insert(status_column.to_string(), json!("Pending"));
        }
        _ => {}
    }
}

/// An incident's or an alert's own record (`IncidentService`, `AlertService`).
struct RecordHooks {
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
}

/// Counts an incident or an alert just created, which notifies people, for whoever runs OneUptime
/// (`NotificationDeliveryMetrics.recordTrigger` in `IncidentService`'s and `AlertService`'s
/// `onCreateSuccess`): automatic when a monitor or a rule created it, with the type of the
/// monitor that did - an incident's first monitor, an alert's own - and manual when a person did.
async fn count_record_trigger(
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
async fn opening_monitor_type(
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
const MAX_ALERTS_PER_INCIDENT_LINK_ACTION: usize = 50;

/// Validated alert-linking instructions carried from `Incident.on_before_create` to `on_create_success`.
#[derive(Debug, Clone)]
struct CarriedIncidentAlerts {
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
struct RecordUpdateCarry {
    rows: Vec<(String, String)>,
}

/// The incidents or alerts an update writes, as they were before it: what its feed entry compares
/// them with ([`select_to_tell`]), and the project each is in.
#[derive(Debug, Clone)]
struct EditedRecords {
    before: Vec<PgRow>,
}

/// Rows and episode IDs captured before an incident/alert delete so `on_delete_success` can
/// release paused monitors, recount affected episodes, and cancel active on-call runs.
#[derive(Debug, Clone)]
struct RecordDeleteCarry {
    rows: Vec<PgRow>,
    episode_ids: Vec<String>,
}

#[async_trait]
impl ModelHooks for RecordHooks {
    /// `Incident` applies an `IncidentTemplate` in `before_incident` before validating
    /// project-scoped references (`check_create_for_table`), so it takes over the base hook's
    /// `on_before_create` step (#14245).
    fn takes_over_base_on_before_create(&self) -> bool {
        self.record == Record::Incident
    }

    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        match self.record {
            Record::Incident => {
                let carried = self.before_incident(ctx, &mut create_by).await?;
                if let Some(alerts) = carried {
                    return Ok(OnCreate::with_carry_forward(
                        create_by,
                        CarryForward::new(alerts),
                    ));
                }
            }
            Record::Alert => self.before_alert(ctx, &mut create_by).await?,
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        // A state the update writes moves the record: held to its timeline's rule before
        // anything is written.
        self.record
            .state_written_by_update()
            .check_move(ctx, &mut update_by)
            .await?;
        if self.record == Record::Incident {
            self.before_incident_update(ctx, &mut update_by).await?;
        }
        let record_type = self.record.workspace("", "").event_type;
        let told = select_to_tell(record_type, &update_by.data);
        if told.is_some() || is_told_alone(&update_by.data) {
            let mut select = told.unwrap_or_default();
            select.extend(columns(&["_id", "projectId"]));
            if update_by.data.contains_key("postmortemNote") {
                select.insert("postmortemNote".to_string(), json!(true));
            }
            let before = ctx
                .service
                .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
                .await?;
            return Ok(OnUpdate::with_carry_forward(
                update_by,
                CarryForward::new(EditedRecords { before }),
            ));
        }
        Ok(OnUpdate::new(update_by))
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let data = &on_update.update_by.data;
        let props = &on_update.update_by.props;
        let before = on_update
            .carry_forward
            .take::<EditedRecords>()
            .map(|edited| edited.before)
            .unwrap_or_default();
        let project_of = |record_id: &str| {
            before
                .iter()
                .find(|row| id_of(row, "_id").eq_ignore_ascii_case(record_id))
                .map(|row| id_of(row, "projectId"))
                .filter(|project_id| !project_id.is_empty())
                .or_else(|| props.tenant_id.clone())
        };
        for row in &before {
            let id = id_of(row, "_id");
            if !updated_ids
                .iter()
                .any(|updated| updated.to_string().eq_ignore_ascii_case(&id))
            {
                continue;
            }
            let record = self.record.workspace(&id_of(row, "projectId"), &id);
            self.feeds
                .tell_edited(ctx.service, &record, data, row, props)
                .await;
            if let Some(note) = data.get("postmortemNote") {
                let note = note.as_str().unwrap_or_default().trim();
                let was = row.get("postmortemNote").and_then(Value::as_str);
                if self.record == Record::Incident && note != was.unwrap_or_default().trim() {
                    self.feeds
                        .tell_postmortem_note(ctx.service, &record, note, props)
                        .await;
                }
            }
            if changes_topic(data) {
                self.feeds
                    .workspace_messaging
                    .refresh_channel_topic(&record)
                    .await;
            }
        }

        // A state the update wrote is a change of the record's state, recorded on its timeline.
        let moved_state_ids = self
            .record
            .state_written_by_update()
            .record_move(ctx, &on_update.update_by, updated_ids)
            .await?;

        let affects_on_call_or_owner_rules = data.contains_key("incidentSeverityId")
            || data.contains_key("alertSeverityId")
            || data.contains_key("title")
            || data.contains_key("description")
            || data.contains_key("labels")
            || data.contains_key("monitors");
        let affects_reminders =
            affects_on_call_or_owner_rules || data.contains_key("enableReminders");
        if affects_on_call_or_owner_rules || affects_reminders {
            if let Some(ref pool) = self.postgres {
                let kind = match self.record {
                    Record::Incident => TriggeredRecordKind::Incident,
                    Record::Alert => TriggeredRecordKind::Alert,
                };
                let rule_kind = match self.record {
                    Record::Incident => RuleRecordKind::Incident,
                    Record::Alert => RuleRecordKind::Alert,
                };
                let reminder_kind = match self.record {
                    Record::Incident => ReminderRecordKind::Incident,
                    Record::Alert => ReminderRecordKind::Alert,
                };
                let now = Utc::now();
                for &rec_id in updated_ids {
                    if let Some(proj_uuid) = project_of(&rec_id.to_string())
                        .and_then(|s: String| Uuid::parse_str(&s).ok())
                    {
                        if affects_on_call_or_owner_rules {
                            if let Err(err) = reevaluate_waiting_runs_on_record_change_with_feed(
                                pool,
                                Some(run_feed(pool, ctx, &self.feeds, self.cache.as_deref())),
                                kind,
                                proj_uuid,
                                rec_id,
                            )
                            .await
                            {
                                tracing::error!(
                                    record_id = %rec_id,
                                    project_id = %proj_uuid,
                                    error = %err,
                                    "Failed to re-evaluate waiting on-call runs on record update"
                                );
                            }
                            if let Err(err) =
                                apply_owner_rules(pool, ctx.service, rule_kind, proj_uuid, rec_id)
                                    .await
                            {
                                tracing::error!(
                                    record_id = %rec_id,
                                    project_id = %proj_uuid,
                                    error = %err,
                                    "Failed to re-evaluate owner rules on record update"
                                );
                            }
                            if self.record == Record::Incident {
                                if let Err(err) = recalculate_sla_for_incident(
                                    pool,
                                    ctx.service,
                                    proj_uuid,
                                    rec_id,
                                )
                                .await
                                {
                                    tracing::error!(
                                        record_id = %rec_id,
                                        project_id = %proj_uuid,
                                        error = %err,
                                        "Failed to recalculate incident SLA on record update"
                                    );
                                }
                                // Raised in severity or re-labelled/re-titled/linked to a monitor:
                                // start any video call whose workspace notification rule now
                                // matches while the incident is still open (`startVideoCallsIfOngoing`,
                                // #15694). An update whose state was just recorded on the timeline
                                // leaves this to `IncidentStateTimeline` so they never race.
                                if !moved_state_ids.contains(&rec_id)
                                    && !lifecycle::is_incident_resolved(pool, proj_uuid, rec_id)
                                        .await
                                {
                                    let ws_record = self
                                        .record
                                        .workspace(&proj_uuid.to_string(), &rec_id.to_string());
                                    self.feeds
                                        .workspace_messaging
                                        .start_video_calls_for_record(&ws_record)
                                        .await;
                                }
                            }
                        }
                        if affects_reminders {
                            if let Err(err) = refresh_reminder_schedule(
                                pool,
                                reminder_kind,
                                proj_uuid,
                                rec_id,
                                now,
                            )
                            .await
                            {
                                tracing::error!(
                                    record_id = %rec_id,
                                    project_id = %proj_uuid,
                                    error = %err,
                                    "Failed to refresh reminder schedule on record update"
                                );
                            }
                        }
                        // While an AI rule makes OneUptime AI wait before it investigates the
                        // record, the wait follows what the rules read of it.
                        if affects_on_call_or_owner_rules {
                            let project_llm = self.project_llm.get();
                            let starter = ou_ai::InvestigationStarter {
                                pool,
                                project_llm: project_llm.as_deref(),
                                server_products: None,
                            };
                            or_logged(
                                ou_ai::follow_changed_record(
                                    &starter,
                                    proj_uuid,
                                    self.record.rule_entity(),
                                    rec_id,
                                )
                                .await,
                                (),
                                "Failed to follow a record update with its investigation's wait",
                            );
                        }
                    }
                }
            }
        }
        Ok(())
    }

    /// Node's `onCreateSuccess`, in its chain's order: the record's first state, what a monitor
    /// handed over with it, linked alerts (propagating failures), the owners its create named,
    /// its created feed item + deferred follow-up job, its owners' "Created" notification let go,
    /// its on-call rules and policies' real pages, and episode grouping.
    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        mut created: PgRow,
    ) -> Result<PgRow, DbError> {
        let names = self.record.names();
        let create_by = &on_create.create_by;
        let record_id = id_of(&created, "_id");
        let project_id = id_of(&created, "projectId");
        // A record that notifies people, for whoever runs OneUptime (`recordTrigger`).
        count_record_trigger(
            self.postgres.as_ref(),
            self.record,
            &created,
            &create_by.data,
        )
        .await;
        // The project's privacy rules first, before anything is posted or sent about the record,
        // so all that follows sees it private (`IncidentPrivacyRuleEngineService`,
        // `AlertPrivacyRuleEngineService`).
        let feed_kind = match self.record {
            Record::Incident => FeedRecordKind::Incident,
            Record::Alert => FeedRecordKind::Alert,
        };
        let rule_kind = match self.record {
            Record::Incident => RuleRecordKind::Incident,
            Record::Alert => RuleRecordKind::Alert,
        };
        apply_privacy_rules_on_create(
            ctx,
            self.postgres.as_ref(),
            (feed_kind, rule_kind),
            &mut created,
            &create_by.props,
        )
        .await;
        let record = self.record.workspace(&project_id, &record_id);
        // What the create says about the record waits for its Created message in its channels.
        record_follow_up::hold(self.postgres.as_ref(), &record).await;
        let first_state = first_state(ctx, self.record, &created, &create_by.props).await;
        or_logged(
            first_state,
            (),
            &format!(
                "Handle {} state change failed in {}.onCreateSuccess",
                names.noun, names.service
            ),
        );
        // What a monitor adds, in Node's order (`applyToIncident`, `applyToAlert`): what the rules
        // on an OpenStack project or domain it reaches add, then - for an incident - who is to be
        // told of an OpenStack part, then the member roles.
        finish_open_stack_rules(
            ctx,
            self.postgres.as_ref(),
            self.record,
            (&project_id, &record_id),
            create_by,
        )
        .await;
        if self.record == Record::Incident {
            record_open_stack_notices(
                ctx,
                self.postgres.as_ref(),
                &record_id,
                &project_id,
                create_by,
            )
            .await;
            add_member_roles(ctx, &record_id, &project_id, create_by).await;
        }
        let carried_alerts = if self.record == Record::Incident {
            on_create.carry_forward.take::<CarriedIncidentAlerts>()
        } else {
            None
        };
        if let Some(alerts) = carried_alerts {
            apply_carried_incident_alerts(
                ctx,
                &self.feeds,
                &record_id,
                &project_id,
                &created,
                &create_by.props,
                &alerts,
            )
            .await?;
        }
        // Told of it as owners added only when OneUptime's own write asks (`notifyOwners`).
        let misc = &create_by.misc_data_props;
        let notifies = create_by.props.is_root && misc.get("notifyOwners") == Some(&json!(true));
        let (picks, props) = (names.owner_picks(), &create_by.props);
        let owners = add_owners(
            ctx,
            picks,
            &record_id,
            &project_id,
            misc,
            props,
            Some(!notifies),
        );
        let owners = owners.await;
        or_logged(
            owners,
            (),
            &format!("Add owners failed in {}.onCreateSuccess", names.service),
        );

        let parsed_uuids = self.postgres.as_ref().and_then(|pool| {
            let proj = Uuid::parse_str(&project_id).ok()?;
            let rec = Uuid::parse_str(&record_id).ok()?;
            Some((pool, proj, rec))
        });

        // Label rules -> owner rules -> monitor pause & SLA (incidents) -> reminder schedule.
        if let Some((pool, proj_uuid, rec_uuid)) = parsed_uuids {
            let rule_kind = match self.record {
                Record::Incident => RuleRecordKind::Incident,
                Record::Alert => RuleRecordKind::Alert,
            };
            let reminder_kind = match self.record {
                Record::Incident => ReminderRecordKind::Incident,
                Record::Alert => ReminderRecordKind::Alert,
            };
            or_logged(
                apply_label_rules(pool, rule_kind, proj_uuid, rec_uuid).await,
                0,
                &format!("Label rules failed in {}.onCreateSuccess", names.service),
            );
            or_logged(
                apply_owner_rules(pool, ctx.service, rule_kind, proj_uuid, rec_uuid).await,
                0,
                &format!("Owner rules failed in {}.onCreateSuccess", names.service),
            );
            let now = Utc::now();
            if self.record == Record::Incident {
                let starts_at = created.get("declaredAt").and_then(moment_of).unwrap_or(now);
                let declared_at = created.get("declaredAt").and_then(moment_of);
                let applied = apply_monitors_on_incident_create(
                    ctx.service,
                    pool,
                    proj_uuid,
                    rec_uuid,
                    declared_at,
                    &create_by.props,
                );
                or_logged(
                    applied.await,
                    (),
                    "Applying monitor pause/status failed in IncidentService.onCreateSuccess",
                );
                or_logged(
                    start_sla_for_incident(pool, ctx.service, proj_uuid, rec_uuid).await,
                    None,
                    "Starting SLA failed in IncidentService.onCreateSuccess",
                );
                if let Ok(state_uuid) = Uuid::parse_str(&id_of(&created, names.state_keys[0])) {
                    or_logged(
                        on_incident_state_changed_sla(
                            pool, proj_uuid, rec_uuid, state_uuid, starts_at,
                        )
                        .await,
                        (),
                        "Syncing starting SLA state failed in IncidentService.onCreateSuccess",
                    );
                }
            }
            or_logged(
                refresh_reminder_schedule(pool, reminder_kind, proj_uuid, rec_uuid, now).await,
                None,
                &format!(
                    "Refreshing reminder schedule failed in {}.onCreateSuccess",
                    names.service
                ),
            );
        }

        self.feeds
            .write_created(ctx.service, &record, &create_by.props)
            .await;

        let effective_secret = if self.encryption_secret.is_empty() {
            ctx.service.encryption_secret()
        } else {
            self.encryption_secret.as_str()
        };

        let mut is_quiet = false;
        if let Some((pool, proj_uuid, rec_uuid)) = parsed_uuids {
            match self.record {
                Record::Incident => {
                    release_created_notification(self.postgres.as_ref(), names, &created).await;
                    let scheduled = schedule_on_call_policies_for_record(
                        pool,
                        TriggeredRecordKind::Incident,
                        proj_uuid,
                        rec_uuid,
                    )
                    .await;
                    if let Ok(scheduled) = &scheduled {
                        remember_created_record_runs_page_start(
                            self.cache.as_deref(),
                            &created,
                            &scheduled.immediate_execution_log_ids,
                        )
                        .await;
                        tell_runs_created(
                            run_feed(pool, ctx, &self.feeds, self.cache.as_deref()),
                            &scheduled.execution_log_ids,
                        )
                        .await;
                    }
                    or_logged(
                        scheduled.map(|_| ()),
                        (),
                        "On-call policy scheduling failed in IncidentService.onCreateSuccess",
                    );
                    let grouped = group_record_in_postgres_with_options(
                        ctx.service,
                        pool,
                        effective_secret,
                        EpisodeKind::Incident,
                        proj_uuid,
                        rec_uuid,
                    )
                    .await;
                    let outcome = or_logged(
                        grouped.map(|(outcome, _)| Some(outcome)),
                        None,
                        "Episode grouping failed in IncidentService.onCreateSuccess",
                    );
                    if let Some(GroupingOutcome::CreatedEpisode {
                        episode_id,
                        rule_id,
                        ..
                    }) = outcome
                    {
                        episode_roles::give_grouping_rule_roles(
                            ctx,
                            &project_id,
                            &episode_id,
                            &rule_id,
                        )
                        .await;
                    }
                    or_logged(
                        apply_runbook_rules(pool, RuleRecordKind::Incident, proj_uuid, rec_uuid)
                            .await,
                        0,
                        "Runbook rules failed in IncidentService.onCreateSuccess",
                    );
                }
                Record::Alert => {
                    let grouped = group_record_in_postgres_with_options(
                        ctx.service,
                        pool,
                        effective_secret,
                        EpisodeKind::Alert,
                        proj_uuid,
                        rec_uuid,
                    )
                    .await;
                    let suppress_notifications = match grouped {
                        Ok((_, suppress)) => suppress,
                        Err(err) => {
                            tracing::error!(
                                "Episode grouping failed in AlertService.onCreateSuccess: {err}"
                            );
                            false
                        }
                    };
                    is_quiet = suppress_notifications;
                    if suppress_notifications {
                        // Clear hold timestamp while keeping `isOwnerNotifiedOfAlertCreation = TRUE`
                        // so the owner notification worker never releases it after 5 minutes.
                        if let Err(err) = sqlx::query(
                            r#"UPDATE "Alert"
                               SET "createdNotificationHeldAt" = NULL,
                                   "updatedAt" = NOW()
                               WHERE "_id" = $1"#,
                        )
                        .bind(rec_uuid)
                        .execute(pool)
                        .await
                        {
                            tracing::error!(
                                alert_id = %rec_uuid,
                                error = %err,
                                "Failed finalizing suppressed alert created notification hold"
                            );
                        }
                    } else {
                        release_created_notification(self.postgres.as_ref(), names, &created).await;
                        let scheduled = schedule_on_call_policies_for_record(
                            pool,
                            TriggeredRecordKind::Alert,
                            proj_uuid,
                            rec_uuid,
                        )
                        .await;
                        if let Ok(scheduled) = &scheduled {
                            remember_created_record_runs_page_start(
                                self.cache.as_deref(),
                                &created,
                                &scheduled.immediate_execution_log_ids,
                            )
                            .await;
                            tell_runs_created(
                                run_feed(pool, ctx, &self.feeds, self.cache.as_deref()),
                                &scheduled.execution_log_ids,
                            )
                            .await;
                        }
                        or_logged(
                            scheduled.map(|_| ()),
                            (),
                            "On-call policy scheduling failed in AlertService.onCreateSuccess",
                        );
                    }
                    or_logged(
                        evaluate_alert_incident_rules(
                            pool,
                            ctx.service,
                            effective_secret,
                            proj_uuid,
                            rec_uuid,
                            Utc::now(),
                        )
                        .await,
                        AlertIncidentRuleResult::NoRuleMatched,
                        "Alert-to-incident rules failed in AlertService.onCreateSuccess",
                    );
                    or_logged(
                        apply_runbook_rules(pool, RuleRecordKind::Alert, proj_uuid, rec_uuid).await,
                        0,
                        "Runbook rules failed in AlertService.onCreateSuccess",
                    );
                }
            }

            // Fail-safe AI investigation & auto-remediation rule triggers (`#14463` #1/#5).
            let entity = self.record.rule_entity();
            let admission = self.project_llm.get();
            let investigation = ou_ai::trigger_investigation_on_create(
                pool,
                admission.as_deref(),
                proj_uuid,
                entity.name(),
                rec_uuid,
            )
            .await;
            let is_investigation_queued = or_logged(
                investigation.map(|outcome| outcome.is_queued()),
                false,
                &format!(
                    "AI investigation trigger failed in {}.onCreateSuccess",
                    names.service
                ),
            );

            // The rules that fix it wait for its investigation, when one was queued.
            or_logged(
                ou_ai::apply_rules_to_new_record(
                    pool,
                    proj_uuid,
                    entity,
                    rec_uuid,
                    is_investigation_queued,
                )
                .await,
                (),
                &format!(
                    "Auto-remediation rule evaluation failed in {}.onCreateSuccess",
                    names.service
                ),
            );
        } else {
            release_created_notification(self.postgres.as_ref(), names, &created).await;
        }
        record_follow_up::let_go(self.postgres.as_ref(), &record, is_quiet).await;
        Ok(created)
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let mut select = match self.record {
            Record::Incident => {
                columns(&["_id", "projectId", "incidentEpisodeId", "holdsMonitors"])
            }
            Record::Alert => columns(&["_id", "projectId", "alertEpisodeId"]),
        };
        if self.record == Record::Incident {
            select.insert("monitors".to_string(), json!({"_id": true}));
        }
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
            .await?;

        let mut episode_ids_set: HashSet<String> = HashSet::new();
        let (ep_col, member_table, member_rec_col, member_ep_col) = match self.record {
            Record::Incident => (
                "incidentEpisodeId",
                "IncidentEpisodeMember",
                "incidentId",
                "incidentEpisodeId",
            ),
            Record::Alert => (
                "alertEpisodeId",
                "AlertEpisodeMember",
                "alertId",
                "alertEpisodeId",
            ),
        };
        let mut rec_ids: Vec<String> = Vec::new();
        for row in &rows {
            let rid = id_of(row, "_id");
            if !rid.is_empty() {
                rec_ids.push(rid);
            }
            let ep_id = id_of(row, ep_col);
            if !ep_id.is_empty() {
                episode_ids_set.insert(ep_id.to_lowercase());
            }
        }
        if !rec_ids.is_empty() {
            let member_rows = find_rows(
                ctx,
                member_table,
                object([(
                    member_rec_col,
                    json!({"_type": "Includes", "value": rec_ids}),
                )]),
                columns(&[member_ep_col]),
                None,
                super::LIMIT_PER_PROJECT,
            )
            .await?;
            for m in member_rows {
                let eid = id_of(&m, member_ep_col);
                if !eid.is_empty() {
                    episode_ids_set.insert(eid.to_lowercase());
                }
            }
        }

        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(RecordDeleteCarry {
                rows,
                episode_ids: episode_ids_set.into_iter().collect(),
            }),
        ))
    }

    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if deleted_ids.is_empty() {
            return Ok(());
        }
        let carried = on_delete.carry_forward.take::<RecordDeleteCarry>();
        let deleted_set: HashSet<String> = deleted_ids
            .iter()
            .map(|id| id.to_string().to_lowercase())
            .collect();

        // 1. For deleted Incidents: restore monitors paused by manual incidents.
        if self.record == Record::Incident {
            if let Some(ref carry) = carried {
                for row in &carry.rows {
                    let rec_id = id_of(row, "_id");
                    if !deleted_set.contains(&rec_id.to_lowercase()) {
                        continue;
                    }
                    let holds_monitors = row.get("holdsMonitors") != Some(&Value::Bool(false));
                    if !holds_monitors {
                        continue;
                    }
                    let project_id = id_of(row, "projectId");
                    if project_id.is_empty() {
                        continue;
                    }
                    let mut monitor_ids: Vec<String> = row
                        .get("monitors")
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten()
                        .filter_map(|m| m.get("_id").and_then(read_id).or_else(|| read_id(m)))
                        .collect();
                    if monitor_ids.is_empty() {
                        if let (Some(pool), Ok(inc_uuid)) =
                            (self.postgres.as_ref(), Uuid::parse_str(&rec_id))
                        {
                            match sqlx::query_scalar::<_, Uuid>(
                                r#"SELECT "monitorId" FROM "IncidentMonitor" WHERE "incidentId" = $1"#,
                            )
                            .bind(inc_uuid)
                            .fetch_all(pool)
                            .await
                            {
                                Ok(ids) => {
                                    monitor_ids = ids.into_iter().map(|u| u.to_string()).collect();
                                }
                                Err(err) => {
                                    tracing::error!(
                                        incident_id = %rec_id,
                                        error = %err,
                                        "Failed to read IncidentMonitor rows for deleted incident"
                                    );
                                }
                            }
                        }
                    }
                    if !monitor_ids.is_empty() {
                        if let Err(err) = feeds::release_monitors_for_incident(
                            ctx,
                            self.postgres.as_ref(),
                            &project_id,
                            &monitor_ids,
                        )
                        .await
                        {
                            tracing::error!(
                                incident_id = %rec_id,
                                project_id = %project_id,
                                error = %err,
                                "Failed to release monitors for deleted incident"
                            );
                        }
                    }
                }
            }
        }

        // 2. Soft-delete orphaned episode members, recount affected episodes, and cancel active
        //    on-call runs triggered by the deleted incidents/alerts.
        if let Some(ref pool) = self.postgres {
            let (
                member_table,
                member_rec_col,
                member_ep_col,
                episode_table,
                count_col,
                record_table,
                run_col,
                noun,
            ) = match self.record {
                Record::Incident => (
                    "IncidentEpisodeMember",
                    "incidentId",
                    "incidentEpisodeId",
                    "IncidentEpisode",
                    "incidentCount",
                    "Incident",
                    "triggeredByIncidentId",
                    "incident",
                ),
                Record::Alert => (
                    "AlertEpisodeMember",
                    "alertId",
                    "alertEpisodeId",
                    "AlertEpisode",
                    "alertCount",
                    "Alert",
                    "triggeredByAlertId",
                    "alert",
                ),
            };

            if let Err(err) = sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"UPDATE "{member_table}"
                   SET "deletedAt" = NOW(), "updatedAt" = NOW()
                   WHERE "{member_rec_col}" = ANY($1) AND "deletedAt" IS NULL"#
            )))
            .bind(deleted_ids)
            .execute(pool)
            .await
            {
                tracing::error!(
                    table = member_table,
                    error = %err,
                    "Failed to soft-delete episode members for deleted records"
                );
            }

            if let Some(ref carry) = carried {
                for ep_id in &carry.episode_ids {
                    if let Ok(ep_uuid) = Uuid::parse_str(ep_id) {
                        if let Err(err) = sqlx::query(sqlx::AssertSqlSafe(format!(
                            r#"UPDATE "{episode_table}"
                               SET "{count_col}" = (
                                   SELECT COUNT(*)::int
                                   FROM "{member_table}" m
                                   JOIN "{record_table}" r ON r."_id" = m."{member_rec_col}"
                                   WHERE m."{member_ep_col}" = $1
                                     AND m."deletedAt" IS NULL
                                     AND r."deletedAt" IS NULL
                               ),
                               "updatedAt" = NOW()
                               WHERE "_id" = $1 AND "deletedAt" IS NULL"#
                        )))
                        .bind(ep_uuid)
                        .execute(pool)
                        .await
                        {
                            tracing::error!(
                                episode_id = %ep_uuid,
                                error = %err,
                                "Failed to recount episode after member record deletion"
                            );
                        }
                    }
                }
            }

            cancel_active_on_call_runs_for_records(pool, run_col, deleted_ids, noun).await;
        }

        Ok(())
    }
}

impl RecordHooks {
    /// `IncidentService.onBeforeUpdate` (`stripServiceOwnedScopeColumns` +
    /// `applyStatusPageScopeToUpdate`, `#14443` Finding 8).
    async fn before_incident_update(
        &self,
        ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        update_by.data.remove("isScopedToStatusPages");
        if !update_by.props.is_root {
            update_by.data.remove("statusPagesNotifiedOnCreation");
        }
        if update_by.data.contains_key("statusPages") {
            apply_status_page_scope_to_update(ctx, update_by).await?;
        }
        Ok(())
    }
    /// `IncidentService.onBeforeCreate`.
    async fn before_incident(
        &self,
        ctx: HookContext<'_>,
        create_by: &mut CreateBy,
    ) -> Result<Option<CarriedIncidentAlerts>, DbError> {
        let names = &INCIDENT;
        leave_out_screenshots(&mut create_by.data, "createdStateLog");
        refuse_episode_written(names, create_by)?;
        let project_id = project_of_create(names, create_by)?;
        let is_root = create_by.props.is_root;
        let declared_by_hand = declared_by_hand(create_by.misc_data_props.get("declaredByHand"))?;
        let data = &mut create_by.data;

        // A private incident is shown on no status page, and tells no subscriber
        // (`StatusPageVisibility.normalizeWrite`).
        let is_private = data.get("isPrivate").filter(|value| !value.is_null());
        if is_private.is_some_and(|value| to_stored_boolean(Some(value)) != Some(false)) {
            data.insert("isVisibleOnStatusPage".to_string(), json!(false));
            data.insert(NOTIFIES_SUBSCRIBERS_ON_CREATE.to_string(), json!(false));
        }
        hold_created_notification(data, names.owner_notified_column);

        // Declared now, unless the create says when.
        if !is_set(data, "declaredAt") {
            data.insert("declaredAt".to_string(), json!(now_text()));
        }
        // A severity sent blank is none.
        let blank_severity = data
            .get("incidentSeverityId")
            .is_some_and(|severity| !js::is_falsy(Some(severity)) && id_text(severity).is_empty());
        if blank_severity {
            data.remove("incidentSeverityId");
        }

        // The state it starts in: the one picked, else its template's, else - declared by
        // hand - the acknowledged state, else the project's created state.
        let picked = read_consistent(data, &names.state_keys, names.state_title)?;
        // A monitor names the incident of its criteria there, by an id of its own: only an id
        // can name one of the project's templates.
        let template = match read_consistent(data, &TEMPLATE_KEYS, "Incident Template")? {
            Some(id) if Uuid::parse_str(&id).is_ok() => {
                incident_template(ctx, &id, &project_id).await?
            }
            _ => None,
        };
        let template_state = template
            .as_ref()
            .map(|template| id_of(template, "initialIncidentStateId"))
            .filter(|id| !id.is_empty());
        let states = if picked.is_some() || template_state.is_some() || declared_by_hand {
            project_states(ctx, names, &project_id).await?
        } else {
            Vec::new()
        };
        let mut start = None;
        if let Some(picked) = picked {
            start = Some(picked_start(&states, picked)?);
        } else if let Some(state) = template_state {
            start = starting_stage(&states, &state).map(|stage| (state, stage));
        }
        // The status pages the declarer picked, as opposed to those its template fills in.
        let pages_picked = data
            .get("statusPages")
            .is_some_and(|pages| !pages.is_null());
        let scoped_to_nothing = match &template {
            Some(template) => apply_template(data, template)?,
            None => false,
        };
        scope_to_status_pages(data, is_root, scoped_to_nothing);

        let policies = count_on_call_policies(data.get("onCallDutyPolicies"));
        let stage = start
            .as_ref()
            .map_or(StartingStage::Open, |(_, stage)| *stage);
        if declared_by_hand
            && stage == StartingStage::Open
            && policies == 0
            && project_switch(ctx, &project_id, "requireOnCallPolicyWhenDeclaringIncident").await
        {
            return refuse(MISSING_ON_CALL_POLICY_MESSAGE);
        }
        if start.is_none()
            && declared_by_hand
            && policies == 0
            && project_switch(ctx, &project_id, "startIncidentsDeclaredByHandAcknowledged").await
        {
            start = acknowledged_start(&states);
        }
        let (state_id, stage) = match start {
            Some(start) => start,
            None => (
                created_state_id(ctx, names, &project_id).await?,
                StartingStage::Open,
            ),
        };
        // Validate project-scoped references (including lists & relations copied from the
        // template above) before checking status-page readability, owner picks, or burning an
        // incident number (#14245).
        check_create_for_table(ctx, create_by).await?;
        let data = &mut create_by.data;
        // The status pages the declarer picked must be pages they can read, before its number
        // is taken too.
        if pages_picked {
            check_status_pages_picked(ctx, data, &project_id, &create_by.props).await?;
        }
        // The owners the declarer picked, on the incident as it will be saved - with its
        // template's labels - before its number is taken: a pick they may not add refuses it.
        let misc = &create_by.misc_data_props;
        check_owners_picked_on_create(ctx, names.owner_picks(), data, misc, &create_by.props)
            .await?;
        data.insert(
            "holdsMonitors".to_string(),
            json!(stage != StartingStage::Resolved),
        );

        // Validate alert-linking, alert-acknowledgement, and owner carry-over miscDataProps
        // before burning an incident number (#14332).
        let carried_alerts = validate_incident_alert_links_on_create(
            ctx,
            &project_id,
            &create_by.misc_data_props,
            &create_by.props,
        )
        .await?;

        let postmortem_status = starting_postmortem_status(ctx, data, &project_id).await?;
        let (number, prefix) = take_next_number(self.postgres.as_ref(), names, &project_id).await?;
        stamp(data, &names.state_keys, Some(&state_id));
        if let Some(status) = postmortem_status {
            stamp(data, &POSTMORTEM_STATUS_KEYS, Some(&status));
        }
        write_number(data, names, number, prefix.as_deref());
        decide_subscribers(
            data,
            NOTIFIES_SUBSCRIBERS_ON_CREATE,
            "subscriberNotificationStatusOnIncidentCreated",
            SUBSCRIBERS_SKIPPED_ON_CREATE_MESSAGE,
        );
        Ok(carried_alerts)
    }

    /// `AlertService.onBeforeCreate`.
    async fn before_alert(
        &self,
        ctx: HookContext<'_>,
        create_by: &mut CreateBy,
    ) -> Result<(), DbError> {
        let names = &ALERT;
        leave_out_screenshots(&mut create_by.data, "createdStateLog");
        hold_created_notification(&mut create_by.data, names.owner_notified_column);
        // The owners picked in the form are asked about now, before anything is saved.
        let (data, misc) = (&create_by.data, &create_by.misc_data_props);
        check_owners_picked_on_create(ctx, names.owner_picks(), data, misc, &create_by.props)
            .await?;
        refuse_episode_written(names, create_by)?;
        let project_id = project_of_create(names, create_by)?;
        let state_id = match read_consistent(&create_by.data, &names.state_keys, names.state_title)?
        {
            Some(picked) => picked,
            None => created_state_id(ctx, names, &project_id).await?,
        };
        stamp(&mut create_by.data, &names.state_keys, Some(&state_id));
        let (number, prefix) = take_next_number(self.postgres.as_ref(), names, &project_id).await?;
        write_number(&mut create_by.data, names, number, prefix.as_deref());
        Ok(())
    }
}

/// Node's `IncidentDeclaredByHandStartReader.readDeclaredByHand`: whether a person declared the
/// incident (`miscDataProps.declaredByHand`), refusing anything but true or false.
fn declared_by_hand(value: Option<&Value>) -> Result<bool, DbError> {
    match value {
        None | Some(Value::Null) => Ok(false),
        Some(Value::Bool(flag)) => Ok(*flag),
        Some(_) => refuse("declaredByHand must be true or false."),
    }
}

/// Validates `miscDataProps.alertIdsToLink`, `acknowledgeAlertsToLink`, and
/// `carryOverAlertOwners` on `Incident` create (`IncidentAlertService`).
async fn validate_incident_alert_links_on_create(
    ctx: HookContext<'_>,
    project_id: &str,
    misc: &Map<String, Value>,
    props: &InteractionProps,
) -> Result<Option<CarriedIncidentAlerts>, DbError> {
    let raw_ids = misc.get("alertIdsToLink").filter(|v| !v.is_null());
    let alert_ids: Vec<String> = match raw_ids {
        None => Vec::new(),
        Some(Value::Array(items)) => {
            let mut seen = HashSet::new();
            let mut ids = Vec::with_capacity(items.len());
            for item in items {
                let text = id_text(item);
                let trimmed = text.trim();
                if trimmed.is_empty() || !is_uuid(trimmed) {
                    return refuse("alertIdsToLink must only contain alert ids.");
                }
                let lower = trimmed.to_ascii_lowercase();
                if seen.insert(lower.clone()) {
                    ids.push(lower);
                }
            }
            if ids.is_empty() {
                return refuse("Please select at least one alert to link to the incident.");
            }
            if ids.len() > MAX_ALERTS_PER_INCIDENT_LINK_ACTION {
                return refuse(format!(
                    "You can link at most {MAX_ALERTS_PER_INCIDENT_LINK_ACTION} alerts to an incident at a time. {} were selected.",
                    ids.len()
                ));
            }
            ids
        }
        Some(_) => return refuse("alertIdsToLink must be an array of alert ids."),
    };

    let acknowledge_requested = match misc.get("acknowledgeAlertsToLink") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(flag)) => *flag,
        Some(_) => return refuse("acknowledgeAlertsToLink must be true or false."),
    };
    if acknowledge_requested && alert_ids.is_empty() {
        return refuse("acknowledgeAlertsToLink requires alertIdsToLink.");
    }

    let carry_over_alert_owners = match misc.get("carryOverAlertOwners") {
        None | Some(Value::Null) => !alert_ids.is_empty(),
        Some(Value::Bool(flag)) => {
            if *flag && alert_ids.is_empty() {
                return refuse("carryOverAlertOwners requires alertIdsToLink.");
            }
            *flag
        }
        Some(_) => return refuse("carryOverAlertOwners must be true or false."),
    };

    if alert_ids.is_empty() {
        return Ok(None);
    }

    // Verify all referenced alerts belong to `project_id` (and are readable by caller).
    let alert_table = table("Alert")?;
    let mut alert_state_by_id: std::collections::HashMap<String, String> =
        std::collections::HashMap::new();
    for alert_id in &alert_ids {
        let q = object([("_id", json!(alert_id)), ("projectId", json!(project_id))]);
        let sel = columns(&["_id", "currentAlertStateId"]);
        let found = ctx
            .service
            .find_by(alert_table, q, Some(&sel), None, 0, 1, props, false)
            .await?;
        let Some(row) = found.rows.first() else {
            return refuse("One or more selected alerts were not found in this project.");
        };
        alert_state_by_id.insert(alert_id.clone(), id_of(row, "currentAlertStateId"));
    }

    let mut acknowledged_alert_state_id: Option<String> = None;
    let mut alert_ids_to_acknowledge: Vec<String> = Vec::new();

    if acknowledge_requested {
        let alert_states = project_states(ctx, &ALERT, project_id).await?;
        let Some((ack_state_id, _)) = acknowledged_start(&alert_states) else {
            return refuse("Acknowledged alert state not found for this project.");
        };

        // Check Create permission on AlertStateTimeline when caller is neither root nor master admin.
        if !props.is_root && !props.is_master_admin {
            let tl_table = table("AlertStateTimeline")?;
            let held = ou_db_pg::RbacEngine::held_permissions_for(props, Some(project_id));
            let can_create = ctx
                .service
                .rbac()
                .check_table_permission(
                    tl_table,
                    props,
                    ou_db_pg::DatabaseRequestType::Create,
                    &held,
                )
                .is_ok();
            if !can_create {
                return Err(DbError::NotAuthorized(
                    "You do not have permission to acknowledge alerts in this project.".to_string(),
                ));
            }
        }

        for alert_id in &alert_ids {
            let current_state = alert_state_by_id
                .get(alert_id)
                .map(String::as_str)
                .unwrap_or_default();
            let already_ack_or_resolved = !current_state.is_empty()
                && (is_acknowledged_among(&alert_states, current_state)
                    || is_resolved_among(&alert_states, current_state));
            if !already_ack_or_resolved {
                alert_ids_to_acknowledge.push(alert_id.clone());
            }
        }
        acknowledged_alert_state_id = Some(ack_state_id);
    }

    let declared_by_rule_name = misc
        .get(DECLARED_BY_ALERT_INCIDENT_RULE_KEY)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| props.is_root && !name.is_empty())
        .map(str::to_string);

    Ok(Some(CarriedIncidentAlerts {
        alert_ids_to_link: alert_ids,
        acknowledged_alert_state_id,
        alert_ids_to_acknowledge,
        carry_over_alert_owners,
        declared_by_rule_name,
    }))
}

/// Post-create execution for `alertIdsToLink`, `carryOverAlertOwners`, and `acknowledgeAlertsToLink`.
async fn apply_carried_incident_alerts(
    ctx: HookContext<'_>,
    feeds: &RecordFeeds,
    incident_id: &str,
    project_id: &str,
    created: &PgRow,
    caller_props: &InteractionProps,
    alerts: &CarriedIncidentAlerts,
) -> Result<(), DbError> {
    let root = InteractionProps::root();
    let link_table = table("IncidentAlert")?;

    // 0. The alerts are told of once, in one "Declared from N alerts" entry, rather than once for
    //    each link: declaring the incident from them is what made it, so the entry is the first
    //    line of its feed. The declaring person is OneUptime's own engine's creator, or the
    //    caller (`getDeclaringUserId`).
    let declaring_user = if caller_props.is_root {
        id_of(created, "createdByUserId")
    } else {
        caller_props.user_id.clone().unwrap_or_default()
    };
    let rule_id = id_of(created, "alertIncidentRuleId");
    super::lifecycle::write_declared_from_alerts(
        ctx.service,
        feeds,
        &WorkspaceRecord::new(project_id, WorkspaceEventType::Incident, incident_id),
        &alerts.alert_ids_to_link,
        (Some(declaring_user.as_str()), caller_props),
        (
            alerts.declared_by_rule_name.as_deref(),
            Some(rule_id.as_str()).filter(|id| !id.is_empty()),
        ),
        created.get("createdAt").and_then(moment_of),
    )
    .await;

    // 1. Insert IncidentAlert links.
    for alert_id in &alerts.alert_ids_to_link {
        let existing = ctx
            .service
            .count_by(
                link_table,
                object([
                    ("projectId", json!(project_id)),
                    ("incidentId", json!(incident_id)),
                    ("alertId", json!(alert_id)),
                ]),
                None,
                &root,
                false,
            )
            .await?;
        if existing.count == 0 {
            let mut link_row = object([
                ("projectId", json!(project_id)),
                ("incidentId", json!(incident_id)),
                ("alertId", json!(alert_id)),
            ]);
            if !declaring_user.is_empty() {
                link_row.insert("createdByUserId".to_string(), json!(declaring_user));
            }
            let mut link = CreateBy::new(link_row, root.clone());
            link.misc_data_props.insert(
                super::lifecycle::DECLARED_WITH_INCIDENT_KEY.to_string(),
                json!(true),
            );
            ctx.service
                .create_with(link_table, link)
                .await
                .map_err(|err| {
                    tracing::error!(
                        incident_id = %incident_id,
                        alert_id = %alert_id,
                        error = %err,
                        "Creating IncidentAlert link failed in IncidentService.onCreateSuccess"
                    );
                    err
                })?;
        }
    }

    // 2. Carry over alert owners (users & teams) to the new incident when enabled.
    if alerts.carry_over_alert_owners {
        let mut user_ids: HashSet<String> = HashSet::new();
        let mut team_ids: HashSet<String> = HashSet::new();
        for alert_id in &alerts.alert_ids_to_link {
            let alert_users = find_rows(
                ctx,
                "AlertOwnerUser",
                object([
                    ("projectId", json!(project_id)),
                    ("alertId", json!(alert_id)),
                ]),
                columns(&["userId"]),
                None,
                500,
            )
            .await?;
            for row in alert_users {
                let uid = id_of(&row, "userId");
                if !uid.is_empty() {
                    user_ids.insert(uid);
                }
            }
            let alert_teams = find_rows(
                ctx,
                "AlertOwnerTeam",
                object([
                    ("projectId", json!(project_id)),
                    ("alertId", json!(alert_id)),
                ]),
                columns(&["teamId"]),
                None,
                500,
            )
            .await?;
            for row in alert_teams {
                let tid = id_of(&row, "teamId");
                if !tid.is_empty() {
                    team_ids.insert(tid);
                }
            }
        }
        let owner_user_table = table("IncidentOwnerUser")?;
        for uid in user_ids {
            let exists = ctx
                .service
                .count_by(
                    owner_user_table,
                    object([
                        ("projectId", json!(project_id)),
                        ("incidentId", json!(incident_id)),
                        ("userId", json!(uid)),
                    ]),
                    None,
                    &root,
                    false,
                )
                .await?
                .count
                > 0;
            if !exists {
                let row = object([
                    ("projectId", json!(project_id)),
                    ("incidentId", json!(incident_id)),
                    ("userId", json!(uid)),
                    ("isOwnerNotified", json!(true)),
                ]);
                ctx.service
                    .create_with(owner_user_table, CreateBy::new(row, root.clone()))
                    .await
                    .map_err(|err| {
                        tracing::error!(
                            incident_id = %incident_id,
                            user_id = %uid,
                            error = %err,
                            "Carrying over alert user owner failed in IncidentService.onCreateSuccess"
                        );
                        err
                    })?;
            }
        }
        let owner_team_table = table("IncidentOwnerTeam")?;
        for tid in team_ids {
            let exists = ctx
                .service
                .count_by(
                    owner_team_table,
                    object([
                        ("projectId", json!(project_id)),
                        ("incidentId", json!(incident_id)),
                        ("teamId", json!(tid)),
                    ]),
                    None,
                    &root,
                    false,
                )
                .await?
                .count
                > 0;
            if !exists {
                let row = object([
                    ("projectId", json!(project_id)),
                    ("incidentId", json!(incident_id)),
                    ("teamId", json!(tid)),
                    ("isOwnerNotified", json!(true)),
                ]);
                ctx.service
                    .create_with(owner_team_table, CreateBy::new(row, root.clone()))
                    .await
                    .map_err(|err| {
                        tracing::error!(
                            incident_id = %incident_id,
                            team_id = %tid,
                            error = %err,
                            "Carrying over alert team owner failed in IncidentService.onCreateSuccess"
                        );
                        err
                    })?;
            }
        }
    }

    // 3. Acknowledge unacknowledged alerts when requested.
    if let Some(ref ack_state_id) = alerts.acknowledged_alert_state_id {
        if !alerts.alert_ids_to_acknowledge.is_empty() {
            let alert_states = project_states(ctx, &ALERT, project_id).await?;
            let is_private = created.get("isPrivate") == Some(&json!(true));
            let inc_num = created
                .get("incidentNumberWithPrefix")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
                .unwrap_or_else(|| {
                    created
                        .get("incidentNumber")
                        .and_then(Value::as_i64)
                        .map(|n| format!("#{n}"))
                        .unwrap_or_else(|| "#".to_string())
                });
            let cause = if is_private {
                "Acknowledged because a private incident was declared from this alert.".to_string()
            } else {
                format!("Acknowledged because Incident {inc_num} was declared from this alert.")
            };
            let tl_table = table("AlertStateTimeline")?;
            let now = now_text();

            for alert_id in &alerts.alert_ids_to_acknowledge {
                // Re-read current state in case link-time sync already moved it.
                let latest = find_rows(
                    ctx,
                    "Alert",
                    object([("_id", json!(alert_id)), ("projectId", json!(project_id))]),
                    columns(&["currentAlertStateId"]),
                    None,
                    1,
                )
                .await?;
                let current_state = latest
                    .first()
                    .map(|r| id_of(r, "currentAlertStateId"))
                    .unwrap_or_default();
                if !current_state.is_empty()
                    && (is_acknowledged_among(&alert_states, &current_state)
                        || is_resolved_among(&alert_states, &current_state))
                {
                    continue;
                }
                let mut tl_row = object([
                    ("projectId", json!(project_id)),
                    ("alertId", json!(alert_id)),
                    ("alertStateId", json!(ack_state_id)),
                    ("startsAt", json!(now)),
                    ("rootCause", json!(cause)),
                ]);
                if let Some(ref uid) = caller_props.user_id {
                    tl_row.insert("createdByUserId".to_string(), json!(uid));
                }
                ctx.service
                    .create_with(tl_table, CreateBy::new(tl_row, root.clone()))
                    .await
                    .map_err(|err| {
                        tracing::error!(
                            incident_id = %incident_id,
                            alert_id = %alert_id,
                            error = %err,
                            "Acknowledging linked alert failed in IncidentService.onCreateSuccess"
                        );
                        err
                    })?;
            }
        }
    }

    Ok(())
}

/// The incident template a create names, of the project, with what it fills in - read as
/// OneUptime reads it; `None` when the project has none of that id.
async fn incident_template(
    ctx: HookContext<'_>,
    template_id: &str,
    project_id: &str,
) -> Result<Option<PgRow>, DbError> {
    let mut select = columns(&[
        "initialIncidentStateId",
        "incidentSeverityId",
        "changeMonitorStatusToId",
        "title",
        "description",
        "isScopedToStatusPages",
        "customFields",
    ]);
    for list in TEMPLATE_LISTS {
        select.insert(list.to_string(), json!({"_id": true}));
    }
    let query = object([
        ("_id", json!(template_id)),
        ("projectId", json!(project_id)),
    ]);
    let rows = find_rows(ctx, "IncidentTemplate", query, select, None, 1).await?;
    Ok(rows.into_iter().next())
}

/// `IncidentService.assertCallerCanPickStatusPagesOnCreate`: the status pages a signed-in
/// declarer picks for a new incident must be pages they can read, but for the pages of an
/// incident template they can read - declaring from it picks those anyway. Asked once the
/// pages are known to be the project's, so another project's page is refused as such.
async fn check_status_pages_picked(
    ctx: HookContext<'_>,
    data: &PgRow,
    project_id: &str,
    props: &InteractionProps,
) -> Result<(), DbError> {
    let pages = status_page_ids(data.get("statusPages"));
    if props.is_root || pages.is_empty() {
        return Ok(());
    }
    let readable = readable_status_pages(ctx, &pages, props).await?;
    let mut unreadable: Vec<&String> = pages
        .iter()
        .filter(|page| !readable.contains(page))
        .collect();
    if !unreadable.is_empty() {
        let of_templates = status_pages_of_readable_templates(ctx, project_id, props).await?;
        unreadable.retain(|page| !of_templates.contains(page));
    }
    if unreadable.is_empty() {
        return Ok(());
    }
    Err(DbError::NotAuthorized(unreadable_status_pages_message(
        "incident",
    )))
}

/// What an incident template fills in on an incident that does not say it itself: its
/// severity, the monitor status it moves monitors to, its title and description, its lists
/// and custom fields. Whether the template scopes the incident to no status page at all.
fn apply_template(data: &mut PgRow, template: &PgRow) -> Result<bool, DbError> {
    let stamp_from = |data: &mut PgRow, keys: &[&str], column: &str| {
        let id = id_of(template, column);
        if !id.is_empty() {
            stamp(data, keys, Some(&id));
        }
    };
    if read_consistent(data, &SEVERITY_KEYS, "Incident Severity")?.is_none() {
        stamp_from(data, &SEVERITY_KEYS, "incidentSeverityId");
    }
    if !is_present(data, &CHANGE_MONITOR_STATUS_KEYS) {
        stamp_from(data, &CHANGE_MONITOR_STATUS_KEYS, "changeMonitorStatusToId");
    }
    for column in ["title", "description"] {
        if let (false, Some(Value::String(text))) =
            (data.contains_key(column), template.get(column))
        {
            data.insert(column.to_string(), json!(text));
        }
    }
    let mut scoped_to_nothing = false;
    for list in TEMPLATE_LISTS {
        if data.contains_key(list) {
            continue;
        }
        let stubs: Vec<Value> = template
            .get(list)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|row| row.get("_id").filter(|id| !js::is_falsy(Some(id))))
            .map(|id| json!({"_id": js::to_string(id)}))
            .collect();
        if !stubs.is_empty() {
            data.insert(list.to_string(), Value::Array(stubs));
        } else if list == "statusPages" && !js::is_falsy(template.get("isScopedToStatusPages")) {
            scoped_to_nothing = true;
        }
    }
    if let Some(merged) =
        merged_custom_fields(template.get("customFields"), data.get("customFields"))
    {
        data.insert("customFields".to_string(), merged);
    }
    Ok(scoped_to_nothing)
}

/// Node's `mergeTemplateCustomFields`: the template's custom fields under the create's own;
/// `None` when the template has none or the create's are no object.
fn merged_custom_fields(template: Option<&Value>, own: Option<&Value>) -> Option<Value> {
    let template = template
        .and_then(Value::as_object)
        .filter(|fields| !fields.is_empty())?;
    match own {
        None | Some(Value::Null) => Some(Value::Object(template.clone())),
        Some(Value::Object(own)) => {
            let mut merged = template.clone();
            merged.extend(own.clone());
            Some(Value::Object(merged))
        }
        Some(_) => None,
    }
}

/// Node's `IncidentScopeAddedPagesNotification.getStatusPageId`: the status page an entry of a
/// write's list names, as its id is compared - trimmed and in lower case.
fn status_page_id(entry: &Value) -> Option<String> {
    if js::is_falsy(Some(entry)) {
        return None;
    }
    let id = match entry {
        Value::Object(relation) => {
            let named = |key: &str| relation.get(key).filter(|value| !value.is_null());
            let wire = (relation.get("_type").and_then(Value::as_str) == Some("ObjectID"))
                .then(|| relation.get("value"))
                .flatten()
                .filter(|value| !js::is_falsy(Some(value)));
            named("_id")
                .or_else(|| named("id"))
                .or(wire)
                .unwrap_or(entry)
        }
        _ => entry,
    };
    let text = match id {
        Value::String(text) => text.clone(),
        Value::Object(_) | Value::Array(_) => id_text(id),
        _ => return None,
    };
    let text = js::trim(&text).to_lowercase();
    (!text.is_empty() && text != "[object object]").then_some(text)
}

/// Node's `IncidentScopeAddedPagesNotification.normalizeStatusPageIds`: the status pages a
/// write's list names - or the one page a write names alone - each once, as their ids compare.
pub(super) fn status_page_ids(pages: Option<&Value>) -> Vec<String> {
    let entries: Vec<&Value> = match pages {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(entries)) => entries.iter().collect(),
        Some(entry) => vec![entry],
    };
    let mut ids: Vec<String> = Vec::new();
    for id in entries.into_iter().filter_map(status_page_id) {
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    ids
}

/// `IncidentService.applyStatusPageScopeToCreate`: the status pages an incident is scoped to,
/// each once, and whether it is scoped at all; only OneUptime says which pages were told.
fn scope_to_status_pages(data: &mut PgRow, is_root: bool, scoped_to_nothing: bool) {
    if !is_root {
        data.remove("statusPagesNotifiedOnCreation");
    }
    let pages = data.get("statusPages").filter(|pages| !pages.is_null());
    let ids = status_page_ids(pages);
    if pages.is_some() {
        let stubs = ids.iter().map(|id| json!({"_id": id})).collect();
        data.insert("statusPages".to_string(), Value::Array(stubs));
    }
    data.insert(
        "isScopedToStatusPages".to_string(),
        json!(!ids.is_empty() || scoped_to_nothing),
    );
}

/// `IncidentService.applyStatusPageScopeToUpdate` (`#14443` Finding 8): when an update writes
/// `Incident.statusPages`, preserves pages the caller cannot read, refuses pages the caller
/// adds without read access, normalizes stubs, and recomputes `isScopedToStatusPages` from the
/// resulting list.
async fn apply_status_page_scope_to_update(
    ctx: HookContext<'_>,
    update_by: &mut UpdateBy,
) -> Result<(), DbError> {
    let requested = status_page_ids(update_by.data.get("statusPages"));
    let final_ids = if update_by.props.is_root {
        requested
    } else {
        let select = object([("_id", json!(true)), ("statusPages", json!({"_id": true}))]);
        let incidents = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, update_by, &select)
            .await?;

        let held_by_incident: Vec<Vec<String>> = incidents
            .iter()
            .map(|incident| status_page_ids(incident.get("statusPages")))
            .collect();

        let hidden =
            hidden_status_pages_for_update(ctx, &held_by_incident, &update_by.props).await?;

        let mut merged = requested;
        for id in hidden {
            if !merged.contains(&id) {
                merged.push(id);
            }
        }

        let added = added_status_page_ids(&held_by_incident, &merged);
        if !added.is_empty() {
            let readable: HashSet<String> = readable_status_pages(ctx, &added, &update_by.props)
                .await?
                .into_iter()
                .map(|id| id.to_lowercase())
                .collect();
            if added.iter().any(|page| !readable.contains(page)) {
                return Err(DbError::NotAuthorized(unreadable_status_pages_message(
                    "incident",
                )));
            }
        }

        merged
    };

    let stubs: Vec<Value> = final_ids.iter().map(|id| json!({"_id": id})).collect();
    update_by
        .data
        .insert("statusPages".to_string(), Value::Array(stubs));
    update_by.data.insert(
        "isScopedToStatusPages".to_string(),
        json!(!final_ids.is_empty()),
    );
    Ok(())
}

/// `IncidentService.getScopedStatusPageIdsHiddenFromCaller`: status pages already on the matched
/// incidents that the caller cannot read. Refuses multi-incident updates when matched incidents
/// hide different sets of status pages.
async fn hidden_status_pages_for_update(
    ctx: HookContext<'_>,
    held_by_incident: &[Vec<String>],
    props: &InteractionProps,
) -> Result<Vec<String>, DbError> {
    let mut all_held: Vec<String> = Vec::new();
    for held in held_by_incident {
        for id in held {
            if !all_held.contains(id) {
                all_held.push(id.clone());
            }
        }
    }
    if all_held.is_empty() {
        return Ok(Vec::new());
    }
    let readable: HashSet<String> = readable_status_pages(ctx, &all_held, props)
        .await?
        .into_iter()
        .map(|id| id.to_lowercase())
        .collect();
    resolve_hidden_status_pages(held_by_incident, &readable)
}

/// Pure helper computing the shared hidden status page list across matched incidents, refusing
/// when matched incidents hide different sets of unreadable pages.
fn resolve_hidden_status_pages(
    held_by_incident: &[Vec<String>],
    readable: &HashSet<String>,
) -> Result<Vec<String>, DbError> {
    let hidden_by_incident: Vec<Vec<String>> = held_by_incident
        .iter()
        .map(|held| {
            let mut hidden: Vec<String> = held
                .iter()
                .filter(|id| !readable.contains(id.as_str()))
                .cloned()
                .collect();
            hidden.sort();
            hidden
        })
        .collect();
    let Some(first) = hidden_by_incident.first() else {
        return Ok(Vec::new());
    };
    if hidden_by_incident.iter().any(|hidden| hidden != first) {
        return refuse(DIFFERENT_HIDDEN_STATUS_PAGES_MESSAGE);
    }
    Ok(first.clone())
}

/// `IncidentService.getStatusPageIdsAddedToAny`: status page IDs in `after` that are not already
/// present on at least one of the matched incidents.
fn added_status_page_ids(held_by_incident: &[Vec<String>], after: &[String]) -> Vec<String> {
    let mut added: Vec<String> = Vec::new();
    for held in held_by_incident {
        for id in after {
            if !held.contains(id) && !added.contains(id) {
                added.push(id.clone());
            }
        }
    }
    added
}

/// Node's `IncidentDeclaredByHandStart.countOnCallPolicies`: the on-call policies a write
/// lists, each once.
fn count_on_call_policies(policies: Option<&Value>) -> usize {
    let Some(Value::Array(policies)) = policies else {
        return 0;
    };
    let ids: HashSet<String> = policies
        .iter()
        .map(policy_id)
        .filter(|id| !id.is_empty())
        .collect();
    ids.len()
}

/// The id an entry of a write's on-call policies names (`IncidentDeclaredByHandStart.readId`).
fn policy_id(value: &Value) -> String {
    match value {
        Value::String(text) => js::trim(text).to_lowercase(),
        Value::Object(record) => {
            if let (Some(Value::String(text)), false) =
                (record.get("value"), record.contains_key("_id"))
            {
                return js::trim(text).to_lowercase();
            }
            let named = |key: &str| record.get(key).filter(|value| !value.is_null());
            named("_id")
                .or_else(|| named("id"))
                .map_or_else(String::new, policy_id)
        }
        _ => String::new(),
    }
}

/// Whether the project has `column` switched on, read as OneUptime reads it; a project that
/// can't be read has it off, as Node's readers fall back.
async fn project_switch(ctx: HookContext<'_>, project_id: &str, column: &str) -> bool {
    let project = find_rows(
        ctx,
        "Project",
        object([("_id", json!(project_id))]),
        columns(&[column]),
        None,
        1,
    )
    .await
    .map(|rows| rows.first().and_then(|row| row.get(column)) == Some(&json!(true)));
    or_logged(
        project,
        false,
        &format!("Could not read the project's {column}; it is read as off"),
    )
}

/// The first of `rows` from the top of their list that is flagged `flag` (Node's
/// `getStateListBuiltInRows`): by place, a row without one last, then by id.
fn first_flagged<T>(
    rows: &[T],
    is_flagged: impl Fn(&T) -> bool,
    place: impl Fn(&T) -> (Option<i32>, String),
) -> Option<&T> {
    rows.iter().filter(|row| is_flagged(row)).min_by(|a, b| {
        let ((a_order, a_id), (b_order, b_id)) = (place(a), place(b));
        (a_order.is_none(), a_order, a_id).cmp(&(b_order.is_none(), b_order, b_id))
    })
}

/// Node's `IncidentDeclaredByHandStartReader.getStartingState`, once its switch is on: the
/// project's acknowledged state, and where an incident in it starts.
fn acknowledged_start(states: &[StateDefinition]) -> Option<(String, StartingStage)> {
    let state = first_flagged(
        states,
        |state| state.is_acknowledged_state,
        |state| (state.order, state.id.clone()),
    )?;
    starting_stage(states, &state.id).map(|stage| (state.id.clone(), stage))
}

/// `IncidentService.getStartingPostmortemStatusId`: the postmortem status a new incident
/// starts in, unless its create picks one - completed once its postmortem is published, a
/// draft once it has a note, else not started. A project whose statuses can't be read gives
/// none, as Node's logs and goes on.
async fn starting_postmortem_status(
    ctx: HookContext<'_>,
    data: &PgRow,
    project_id: &str,
) -> Result<Option<String>, DbError> {
    if read_consistent(data, &POSTMORTEM_STATUS_KEYS, "Postmortem Status")?.is_some() {
        return Ok(None);
    }
    let statuses = read(
        ctx,
        "IncidentPostmortemStatus",
        object([("projectId", json!(project_id))]),
        &[
            "_id",
            "name",
            "order",
            "isNotStartedStatus",
            "isDraftStatus",
            "isCompletedStatus",
            "isArchived",
        ],
        Some(("order", "ASC")),
    )
    .await;
    let statuses = or_logged(
        statuses,
        Vec::new(),
        "Reading the postmortem statuses failed in IncidentService.onBeforeCreate",
    );
    Ok(postmortem_status_among(&statuses, data))
}

/// `PostmortemStatusUtil.getStartingStatus`: the status among the project's `statuses` a new
/// incident's postmortem starts in, by what its create's `data` writes - completed once it is
/// published, a draft once it has a note, else not started; not started where the project has
/// no completed or draft status.
fn postmortem_status_among(statuses: &[PgRow], data: &PgRow) -> Option<String> {
    let note = match data.get("postmortemNote") {
        Some(Value::String(note)) => {
            js::trim(&note.replace("\r\n", "\n").replace('\r', "\n")).to_string()
        }
        _ => String::new(),
    };
    let is_published =
        to_stored_boolean(data.get("showPostmortemOnStatusPage")) == Some(true) && !note.is_empty();
    let pick = |flag: &str| {
        first_flagged(
            statuses,
            |row| row.get(flag) == Some(&json!(true)),
            |row| (row.get("order").and_then(list_order), id_of(row, "_id")),
        )
    };
    let status = if is_published {
        pick("isCompletedStatus").or_else(|| pick("isNotStartedStatus"))
    } else if !note.is_empty() {
        pick("isDraftStatus").or_else(|| pick("isNotStartedStatus"))
    } else {
        pick("isNotStartedStatus")
    };
    status.map(|row| id_of(row, "_id"))
}

/// Node's `changeIncidentState` / `changeAlertState`, as `onCreateSuccess` runs them: the new
/// record's first state timeline row, in the state it was created in - unless its timeline is
/// in that state already - written by OneUptime, its owners told already.
async fn first_state(
    ctx: HookContext<'_>,
    record: Record,
    created: &PgRow,
    by: &InteractionProps,
) -> Result<(), DbError> {
    let names = record.names();
    let [state_column, _] = names.timeline_state_keys;
    let record_id = id_of(created, "_id");
    let project_id = id_of(created, "projectId");
    let state_id = id_of(created, names.state_keys[0]);
    let last = find_rows(
        ctx,
        names.timeline_table,
        object([
            (names.record_column, json!(record_id)),
            ("projectId", json!(project_id)),
        ]),
        columns(&["_id", state_column]),
        Some(("createdAt", "DESC")),
        1,
    )
    .await?;
    let in_state_already = last
        .first()
        .is_some_and(|row| id_of(row, state_column) == state_id);
    if !in_state_already {
        let row = first_state_row(record, created, last.is_empty());
        let mut props = InteractionProps::root();
        if record == Record::Incident {
            written_by_api_key(&mut props, by);
        }
        ctx.service
            .create(table(names.timeline_table)?, row, &props, Vec::new())
            .await?;
    }
    Ok(())
}

/// The first state timeline row of `created`, the record's first row when `is_first`.
fn first_state_row(record: Record, created: &PgRow, is_first: bool) -> PgRow {
    let names = record.names();
    let [state_column, _] = names.timeline_state_keys;
    let mut row = object([
        (names.record_column, json!(id_of(created, "_id"))),
        (state_column, json!(id_of(created, names.state_keys[0]))),
        ("projectId", json!(id_of(created, "projectId"))),
        ("isOwnerNotified", json!(true)),
    ]);
    if record == Record::Incident {
        // The switch as the created incident holds it: its column's default when the create
        // did not write it, as Node reads the row the database returns.
        let notifies = created
            .get(NOTIFIES_SUBSCRIBERS_ON_CREATE)
            .is_none_or(|switch| !js::is_falsy(Some(switch)));
        row.insert(
            "shouldStatusPageSubscribersBeNotified".to_string(),
            json!(notifies),
        );
        let declared_at = created.get("declaredAt").filter(|_| is_first);
        if let Some(declared_at) = declared_at.filter(|at| !js::is_falsy(Some(at))) {
            row.insert("startsAt".to_string(), declared_at.clone());
        }
        let status = if notifies { "Success" } else { "Pending" };
        row.insert("subscriberNotificationStatus".to_string(), json!(status));
    }
    for (from, to) in [
        ("createdStateLog", "stateChangeLog"),
        ("rootCause", "rootCause"),
    ] {
        if let Some(value) = created.get(from).filter(|value| !js::is_falsy(Some(value))) {
            row.insert(to.to_string(), value.clone());
        }
    }
    row
}

/// Node's `FeedApiKeyActorUtil`: a write made with an API key by no person is OneUptime's, made
/// for the key, which it names - "API key" for one with no name.
pub(super) fn written_by_api_key(props: &mut InteractionProps, by: &InteractionProps) {
    if let (None, Some(api_key_id)) = (&by.user_id, &by.api_key_id) {
        let name = js::trim(by.api_key_name.as_deref().unwrap_or_default());
        let name = if name.is_empty() { "API key" } else { name };
        props.api_key_id = Some(api_key_id.clone());
        props.api_key_name = Some(js::slice(name, 100).to_string());
    }
}

/// Node's `MonitorCreateAdditionsUtil`, for an incident or an alert on an OpenStack part: what
/// the rules on the projects and domains it reaches add (`miscDataProps.monitorCreateAdditions
/// .openStackRules`, from OneUptime's own write only) - their owners, told as each rule says, and
/// the feed's lines of which rules did it (`OpenStackScopedRules.finishIncident`, `finishAlert`).
/// Their labels went on with the create. Never fails the record.
async fn finish_open_stack_rules(
    ctx: HookContext<'_>,
    postgres: Option<&sqlx::PgPool>,
    record: Record,
    (project_id, record_id): (&str, &str),
    create_by: &CreateBy,
) {
    let matched = create_by
        .misc_data_props
        .get("monitorCreateAdditions")
        .filter(|_| create_by.props.is_root)
        .and_then(|additions| additions.get("openStackRules"))
        .and_then(ScopedRulesMatch::from_json);
    let (Some(matched), Some(pool)) = (matched, postgres.or(ctx.service.primary_pool())) else {
        return;
    };
    let (Ok(project_id), Ok(record_id)) = (Uuid::parse_str(project_id), Uuid::parse_str(record_id))
    else {
        return;
    };
    let scoped = match record {
        Record::Incident => ScopedRecord::Incident,
        Record::Alert => ScopedRecord::Alert,
    };
    openstack_scoped_rules::finish(ctx.service, pool, scoped, project_id, record_id, &matched)
        .await;
}

/// Node's `MonitorCreateAdditionsUtil`, for an incident on an OpenStack part: the notices a
/// monitor decided on before the create (`miscDataProps.monitorCreateAdditions.openStackNotices`,
/// from OneUptime's own write only), written down once the incident exists
/// (`OpenStackProjectNotices.recordPreparedForIncident`). Never fails the incident.
async fn record_open_stack_notices(
    ctx: HookContext<'_>,
    postgres: Option<&sqlx::PgPool>,
    incident_id: &str,
    project_id: &str,
    create_by: &CreateBy,
) {
    let notices = create_by
        .misc_data_props
        .get("monitorCreateAdditions")
        .filter(|_| create_by.props.is_root)
        .and_then(|additions| additions.get("openStackNotices"))
        .and_then(Value::as_object);
    let (Some(notices), Some(pool)) = (notices, postgres.or(ctx.service.primary_pool())) else {
        return;
    };
    ou_model_hooks::openstack_notice_deliveries::record_prepared_for_incident(
        ctx.service,
        pool,
        project_id,
        incident_id,
        notices,
    )
    .await;
}

/// Node's `MonitorCreateAdditionsUtil`, for an incident: the roles a monitor's criteria give
/// people on the incident it opens (`miscDataProps.monitorCreateAdditions.memberRoles`, from
/// OneUptime's own write only), each to a member of the project who does not hold it yet.
/// Each role that can't be given is logged, and the next given.
async fn add_member_roles(
    ctx: HookContext<'_>,
    incident_id: &str,
    project_id: &str,
    create_by: &CreateBy,
) {
    let additions = create_by
        .misc_data_props
        .get("monitorCreateAdditions")
        .filter(|_| create_by.props.is_root)
        .and_then(Value::as_object);
    let Some(additions) = additions else {
        return;
    };
    let monitor_name = additions
        .get("monitorName")
        .and_then(Value::as_str)
        .filter(|name| !name.is_empty());
    let roles = additions.get("memberRoles").and_then(Value::as_array);
    for role in roles.into_iter().flatten() {
        let id = |key: &str| {
            role.get(key)
                .and_then(Value::as_str)
                .filter(|id| is_uuid(id))
        };
        let (Some(user_id), Some(role_id)) = (id("userId"), id("roleId")) else {
            continue;
        };
        let given = add_member_role(ctx, incident_id, project_id, user_id, role_id, monitor_name);
        or_logged(given.await, (), "Failed to assign incident member role");
    }
}

/// One role a monitor gives: to a member of the project, once.
async fn add_member_role(
    ctx: HookContext<'_>,
    incident_id: &str,
    project_id: &str,
    user_id: &str,
    role_id: &str,
    monitor_name: Option<&str>,
) -> Result<(), DbError> {
    if !is_project_member(ctx, project_id, user_id).await? {
        return Ok(());
    }
    let members = table("IncidentMember")?;
    let mut member = object([
        ("incidentId", json!(incident_id)),
        ("userId", json!(user_id)),
        ("incidentRoleId", json!(role_id)),
    ]);
    let root = InteractionProps::root();
    let given = ctx
        .service
        .count_by(members, member.clone(), None, &root, false)
        .await?;
    if given.count > 0 {
        return Ok(());
    }
    member.insert("projectId".to_string(), json!(project_id));
    let mut create_by = CreateBy::new(member, root);
    if let Some(monitor_name) = monitor_name {
        let cause = json!({"kind": "monitor", "monitorName": monitor_name});
        create_by.misc_data_props = object([("incidentRoleAssignmentCause", cause)]);
    }
    ctx.service.create_with(members, create_by).await?;
    Ok(())
}

/// Node's `uniqueIds`: the ids a list names, each once.
fn unique_ids(list: Option<&Value>) -> Vec<String> {
    let mut seen = HashSet::new();
    list.and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(id_text)
        .filter(|id| !id.is_empty() && seen.insert(id.clone()))
        .collect()
}

/// Node's `OwnerRuleAssignment.addOwners` of the owners a create picked
/// (`miscDataProps.ownerUsers` / `ownerTeams`) for its record `record_id` of `project_id`,
/// added as `props`: teams first, then people, each not owning the record yet. A person who
/// is not a member of the project, and a team of another project, is skipped; one who owns it
/// already, left. Where its owners' rows say whether an owner was told of it, `told` says.
pub(super) async fn add_owners(
    ctx: HookContext<'_>,
    picks: OwnerPicks<'_>,
    record_id: &str,
    project_id: &str,
    misc: &Map<String, Value>,
    props: &InteractionProps,
    told: Option<bool>,
) -> Result<(), DbError> {
    if js::is_falsy(misc.get("ownerTeams")) && js::is_falsy(misc.get("ownerUsers")) {
        return Ok(());
    }
    let kinds = [
        (picks.owner_team_table, "teamId", "ownerTeams"),
        (picks.owner_user_table, "userId", "ownerUsers"),
    ];
    let mut pending = Vec::new();
    for (owner_table, owner_column, key) in kinds {
        let ids = unique_ids(misc.get(key));
        let owners = if ids.is_empty() {
            HashSet::new()
        } else {
            let query = object([
                (picks.record_column, json!(record_id)),
                (owner_column, json!({"_type": "Includes", "value": ids})),
            ]);
            read(ctx, owner_table, query, &[owner_column], None)
                .await?
                .iter()
                .map(|row| id_of(row, owner_column))
                .collect()
        };
        let new_ids = ids.into_iter().filter(|id| !owners.contains(id));
        pending.extend(new_ids.map(|id| (owner_table, owner_column, id)));
    }
    for (owner_table, owner_column, owner_id) in pending {
        if owner_column == "userId" && !is_project_member(ctx, project_id, &owner_id).await? {
            continue;
        }
        let mut owner = object([
            (picks.record_column, json!(record_id)),
            ("projectId", json!(project_id)),
            (owner_column, json!(owner_id)),
        ]);
        if let Some(told) = told {
            owner.insert("isOwnerNotified".to_string(), json!(told));
        }
        let added = ctx
            .service
            .create(table(owner_table)?, owner, props, Vec::new())
            .await;
        match added {
            Ok(added) => {
                if let Some(told) = told {
                    told_as_asked(ctx, owner_table, &added.record, told).await?;
                }
            }
            Err(DbError::ValueTaken { .. } | DbError::NameTaken { .. }) => {}
            Err(DbError::BadData(message)) if message.contains(NOT_IN_PROJECT) => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

/// Whether an owner is told is OneUptime's to say, also on a row added as the person who
/// picked the owner (Node's `ServerSetColumns`): a column most owner tables let nobody create,
/// which a person's create leaves out, is written once the row is.
async fn told_as_asked(
    ctx: HookContext<'_>,
    owner_table: &str,
    owner: &PgRow,
    is_owner_notified: bool,
) -> Result<(), DbError> {
    if owner.get("isOwnerNotified") != Some(&json!(is_owner_notified)) {
        let row = object([("_id", json!(id_of(owner, "_id")))]);
        let told = object([("isOwnerNotified", json!(is_owner_notified))]);
        let root = InteractionProps::root();
        ctx.service
            .update_one_by(table(owner_table)?, row, told, &root)
            .await?;
    }
    Ok(())
}

/// Node's `releaseCreatedNotificationHeldForOwners`: once the owners are in, the record's
/// "Created" notification is let go - for the notification job to send - unless it was let go
/// or sent meanwhile; a release that fails is logged, and the job sends it once the hold has
/// lasted its longest.
async fn release_created_notification(postgres: Option<&PgPool>, names: &Names, created: &PgRow) {
    let held_at = created.get("createdNotificationHeldAt").and_then(moment_of);
    let (Some(pool), Some(held_at)) = (postgres, held_at) else {
        return;
    };
    let (table, column) = (names.table, names.owner_notified_column);
    let sql = format!(
        r#"WITH "updated" AS (UPDATE "{table}" SET "{column}" = $1, "createdNotificationHeldAt" = $2, "updatedAt" = CURRENT_TIMESTAMP WHERE "_id" = $3::uuid AND "{column}" = $4 AND "createdNotificationHeldAt" = $5 RETURNING "_id") SELECT "_id" FROM "updated""#
    );
    let released = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(false)
        .bind(None::<DateTime<Utc>>)
        .bind(id_of(created, "_id"))
        .bind(true)
        .bind(held_at)
        .execute(pool)
        .await;
    or_logged(
        released.map(|_| ()),
        (),
        &format!(
            "Releasing the {table} Created notification held for the owners failed in {}.onCreateSuccess. The owners are told once the hold has lasted {HELD_FOR_AT_MOST_MINUTES} minutes",
            names.service
        ),
    );
}

/// When a state timeline row starts (`IncidentStateTimelineService.onBeforeCreate`): when its
/// create says, to the millisecond - a moment that can't be read kept as it is, for the write
/// to refuse - and now when it says nothing.
fn timeline_starts_at(at: Option<&Value>) -> Value {
    match at.filter(|at| !js::is_falsy(Some(at))) {
        None => json!(now_text()),
        Some(at) => moment_of(at).map_or_else(|| at.clone(), |at| json!(millis_text(&at))),
    }
}

/// A row of an incident's or an alert's state timeline (`IncidentStateTimelineService`,
/// `AlertStateTimelineService`).
struct TimelineHooks {
    record: Record,
    postgres: Option<PgPool>,
    /// The project's AI service, once the server hands it over: the investigation of a record
    /// a change resolves is graded with it.
    project_llm: ou_ai::ProjectLlmRelay,
    feeds: RecordFeeds,
    cache: Option<Arc<dyn CacheBackend>>,
}

/// What a timeline row's create carries from before its write to after: the rows either side
/// of where it goes, its cross-replica state-change lock (held until the record is in its
/// state), any validated `miscDataProps` side effects, and whether this is a grouping reopen.
#[derive(Debug)]
struct TimelineCreate {
    before: Option<PgRow>,
    after: Option<PgRow>,
    lock: TimelineStateLock,
    side_effects: StateTransitionSideEffects,
    is_grouping_reopen: bool,
}

impl TimelineCreate {
    /// The state the record was in before this one, `state_column` naming it.
    fn state_before(&self, state_column: &str) -> Option<String> {
        let before = self.before.as_ref()?;
        Some(id_of(before, state_column)).filter(|id| !id.is_empty())
    }
}

/// A state a timeline row moves between: `id`, with the name and place `state` gives it.
fn move_state(id: &str, state: Option<&PgRow>) -> StateMoveState {
    let field = |key: &str| state.and_then(|state| state.get(key));
    StateMoveState {
        id: id.to_string(),
        name: field("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        order: field("order").and_then(list_order),
    }
}

/// The state a timeline row moves to (`StateMoveCheck.assertTimelineRowAllowed`): read with
/// its name and place only when places are compared - from another state that has one.
async fn moved_to_state(
    ctx: HookContext<'_>,
    state_table: &str,
    from: Option<&StateMoveState>,
    state_id: &str,
) -> Result<StateMoveState, DbError> {
    let to_id = state_id.trim().to_lowercase();
    let compares_places =
        from.is_some_and(|from| from.id.trim().to_lowercase() != to_id && from.order.is_some());
    let mut state = None;
    if compares_places {
        let query = object([("_id", json!(state_id))]);
        let select = columns(&["order", "name"]);
        let states = find_rows(ctx, state_table, query, select, None, 1).await?;
        state = states.into_iter().next();
    }
    Ok(move_state(state_id, state.as_ref()))
}

#[async_trait]
impl ModelHooks for TimelineHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let names = self.record.names();
        let [state_column, state_relation] = names.timeline_state_keys;
        let data = &mut create_by.data;
        leave_out_screenshots(data, "stateChangeLog");
        let Some(record_id) = data.get(names.record_column).and_then(read_id) else {
            return refuse(format!("{} is null", names.record_column));
        };
        let project_id = project_of(data, create_by.props.tenant_id.as_deref()).unwrap_or_default();
        let side_effects = lifecycle::extract_and_check_state_change_side_effects(
            names.kind,
            &project_id,
            &create_by.misc_data_props,
            &create_by.props,
        )?;
        let lock =
            TimelineStateLock::acquire(self.postgres.as_ref(), names.timeline_table, &record_id)
                .await?;
        let starts_at = timeline_starts_at(data.get("startsAt"));
        data.insert("startsAt".to_string(), starts_at.clone());
        let Some(state_id) = read_consistent(data, &names.timeline_state_keys, names.state_title)?
        else {
            return refuse(format!("{state_column} is null"));
        };

        // The rows either side of where it goes.
        let neighbour = |operator: &str| {
            object([
                (names.record_column, json!(record_id)),
                ("startsAt", json!({"_type": operator, "value": starts_at})),
            ])
        };
        let mut select_before = columns(&["_id", state_column, "startsAt", "endsAt"]);
        select_before.insert(
            state_relation.to_string(),
            json!({"_id": true, "order": true, "name": true}),
        );
        let before = find_rows(
            ctx,
            names.timeline_table,
            neighbour("LessThanOrEqual"),
            select_before,
            Some(("startsAt", "DESC")),
            1,
        )
        .await?
        .into_iter()
        .next();
        let after = find_rows(
            ctx,
            names.timeline_table,
            neighbour("GreaterThan"),
            columns(&["_id", state_column, "startsAt", "endsAt"]),
            Some(("startsAt", "ASC")),
            1,
        )
        .await?
        .into_iter()
        .next();
        if before.is_none() {
            data.insert("isOwnerNotified".to_string(), json!(true));
        }

        // A record moves on to another state, never back up its list.
        let from = before.as_ref().map(|row| {
            let state = row.get(state_relation).and_then(Value::as_object);
            move_state(&id_of(row, state_column), state)
        });
        let to = moved_to_state(ctx, names.state_table, from.as_ref(), &state_id).await?;
        let next = after.as_ref().map(|row| id_of(row, state_column));
        let refusal =
            StateMoveUtil::get_move_refusal(names.kind, from.as_ref(), &to, next.as_deref(), false);
        if let Some(refusal) = refusal {
            return refuse(refusal);
        }
        let ends_at = after
            .as_ref()
            .and_then(|row| row.get("startsAt"))
            .filter(|at| !js::is_falsy(Some(at)));
        if let Some(ends_at) = ends_at {
            data.insert("endsAt".to_string(), ends_at.clone());
        }
        if self.record == Record::Incident {
            decide_subscribers(
                data,
                "shouldStatusPageSubscribersBeNotified",
                "subscriberNotificationStatus",
                SUBSCRIBERS_SKIPPED_ON_STATE_CHANGE_MESSAGE,
            );
        }
        let carried = TimelineCreate {
            before,
            after,
            lock,
            side_effects,
            is_grouping_reopen: false,
        };
        Ok(OnCreate::with_carry_forward(
            create_by,
            CarryForward::new(carried),
        ))
    }

    /// Node's `onCreateSuccess`: the rows either side end where it starts and start where it
    /// ends, and a row that does not end moves its record to its state - for whoever changed
    /// it (`StateChangeFollowOn.getEventWriteProps`) - before the record's lock is let go,
    /// followed by notes/root-cause side effects, on-call updates, linked-alert sync, SLA,
    /// monitor release, reminders, and activity feeds.
    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let names = self.record.names();
        let held = on_create.carry_forward.take::<TimelineCreate>();
        let state_before = held
            .as_ref()
            .and_then(|held| held.state_before(names.timeline_state_keys[0]));
        let has_state_after = held.as_ref().is_some_and(|held| held.after.is_some());
        let mut moved_alerts = Vec::new();
        let timelines = table(names.timeline_table)?;
        let root = InteractionProps::root();
        let value_of = |column: &str| created.get(column).cloned().unwrap_or(Value::Null);
        let by_id = |row: &PgRow| object([("_id", json!(id_of(row, "_id")))]);
        let had_before = matches!(
            &held,
            Some(TimelineCreate {
                before: Some(_),
                ..
            })
        );
        if let Some(TimelineCreate {
            before: Some(before),
            after,
            ..
        }) = &held
        {
            let ends = object([("endsAt", value_of("startsAt"))]);
            ctx.service
                .update_one_by(timelines, by_id(before), ends, &root)
                .await?;
            if let Some(after) = after {
                let starts = object([("startsAt", value_of("endsAt"))]);
                ctx.service
                    .update_one_by(timelines, by_id(after), starts, &root)
                    .await?;
            }
        }
        let [state_column, _] = names.timeline_state_keys;
        let rec_id_str = id_of(&created, names.record_column);
        let state_id_str = id_of(&created, state_column);
        let proj_id_str = id_of(&created, "projectId");
        let is_current = !is_set(&created, "endsAt");
        if is_current {
            let record = object([("_id", json!(&rec_id_str))]);
            let state = object([(names.state_keys[0], json!(&state_id_str))]);
            let props = follow_on_props(&on_create.create_by.props);
            ctx.service
                .update_one_by(table(names.table)?, record, state, &props)
                .await?;
        }

        // Release cross-replica advisory lock BEFORE running cascading follow-ups so
        // nested writes (linked alerts, notes, SLAs, monitors) never contend on the lock
        // or exhaust small connection pools.
        let side_effects = if let Some(carried) = held {
            carried.lock.release().await;
            carried.side_effects
        } else {
            StateTransitionSideEffects::default()
        };

        let is_root_cause_written = lifecycle::apply_state_change_side_effects(
            ctx,
            names.kind,
            &proj_id_str,
            &rec_id_str,
            created.get("startsAt"),
            &on_create.create_by.props,
            &side_effects,
        )
        .await;
        let grading = lifecycle::ResolveGrading {
            project_llm: self.project_llm.get(),
            state_before: state_before.clone(),
            written_root_cause: side_effects
                .written_root_cause
                .clone()
                .filter(|_| is_root_cause_written),
        };

        let mut incident_is_resolved = false;
        if is_current {
            if let (Some(ref pool), Ok(proj_uuid), Ok(rec_uuid), Ok(state_uuid)) = (
                &self.postgres,
                Uuid::parse_str(&proj_id_str),
                Uuid::parse_str(&rec_id_str),
                Uuid::parse_str(&state_id_str),
            ) {
                let starts_at = lifecycle::created_starts_at(&created);
                let kind = match self.record {
                    Record::Incident => TriggeredRecordKind::Incident,
                    Record::Alert => TriggeredRecordKind::Alert,
                };
                if let Err(err) = on_record_state_changed(
                    pool,
                    Some(run_feed(pool, ctx, &self.feeds, self.cache.as_deref())),
                    kind,
                    proj_uuid,
                    rec_uuid,
                    names.state_table,
                    state_uuid,
                    starts_at,
                )
                .await
                {
                    tracing::error!(
                        record_id = %rec_uuid,
                        project_id = %proj_uuid,
                        error = %err,
                        "Failed to update on-call runs on state change"
                    );
                }

                match self.record {
                    Record::Incident => {
                        let (alerts, is_resolved) =
                            lifecycle::run_incident_state_change_follow_ups(
                                ctx,
                                pool,
                                proj_uuid,
                                rec_uuid,
                                state_uuid,
                                starts_at,
                                had_before,
                                on_create.create_by.props.user_id.as_deref(),
                                &grading,
                            )
                            .await;
                        moved_alerts = alerts;
                        incident_is_resolved = is_resolved;
                    }
                    Record::Alert => {
                        lifecycle::run_alert_state_change_follow_ups(
                            ctx, pool, proj_uuid, rec_uuid, state_uuid, starts_at, &grading,
                        )
                        .await;
                    }
                }
            }
        }
        let change = StateChange {
            record: self.record.workspace(&proj_id_str, &rec_id_str),
            state_id: &state_id_str,
            state_before_id: state_before.as_deref(),
            has_state_after,
            is_current,
            root_cause: created.get("rootCause").and_then(Value::as_str),
            user_id: created.get("createdByUserId").and_then(Value::as_str),
            props: &on_create.create_by.props,
            members_moved: 0,
        };
        let posted_as = feeds::tell_state_changed(
            ctx,
            &self.feeds,
            self.postgres.as_ref(),
            &on_create.create_by.misc_data_props,
            &id_of(&created, "_id"),
            &change,
        )
        .await;
        let ws_record_for_calls = change.record.clone();
        let by = TakenAlongBy {
            record: change.record,
            posted_as,
        };
        moved_together::write_linked_alerts_moved(ctx, &self.feeds, &by, &moved_alerts).await;
        moved_together::tell(ctx, &self.feeds, by, moved_alerts).await;
        // A workspace rule conditioned on a later state (for example, Acknowledged) may now match:
        // start its video call while the incident is still open (`startVideoCallsOnStateTransition`,
        // #15694). Runs after `tell_state_changed` so any newly matching rule's channel exists.
        if self.record == Record::Incident && is_current && had_before && !incident_is_resolved {
            self.feeds
                .workspace_messaging
                .start_video_calls_for_record(&ws_record_for_calls)
                .await;
        }
        Ok(created)
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let names = self.record.names();
        timeline_on_before_delete(
            ctx,
            delete_by,
            TimelineDeleteSpec {
                timeline_table: names.timeline_table,
                record_column: names.record_column,
                state_column: names.timeline_state_keys[0],
                parent_table: names.table,
                parent_state_column: names.state_keys[0],
                state_table: Some(names.state_table),
                kind: names.kind,
                updates_resolved_at: false,
            },
        )
        .await
    }

    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let names = self.record.names();
        timeline_on_delete_success(
            ctx,
            on_delete,
            deleted_ids,
            TimelineDeleteSpec {
                timeline_table: names.timeline_table,
                record_column: names.record_column,
                state_column: names.timeline_state_keys[0],
                parent_table: names.table,
                parent_state_column: names.state_keys[0],
                state_table: Some(names.state_table),
                kind: names.kind,
                updates_resolved_at: false,
            },
        )
        .await
    }
}

/// The two episode record kinds (`IncidentEpisode`, `AlertEpisode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EpisodeRecord {
    Incident,
    Alert,
}

impl EpisodeRecord {
    const fn names(self) -> &'static EpisodeNames {
        match self {
            Self::Incident => &INCIDENT_EPISODE,
            Self::Alert => &ALERT_EPISODE,
        }
    }

    /// The episode as its channels know it.
    fn workspace(self, project_id: &str, episode_id: &str) -> WorkspaceRecord {
        let kind = match self {
            Self::Incident => WorkspaceEventType::IncidentEpisode,
            Self::Alert => WorkspaceEventType::AlertEpisode,
        };
        WorkspaceRecord::new(project_id, kind, episode_id)
    }

    /// Its current state, as an update writes it.
    const fn state_written_by_update(self) -> &'static StateWrittenByUpdate {
        match self {
            Self::Incident => &INCIDENT_EPISODE_STATE,
            Self::Alert => &ALERT_EPISODE_STATE,
        }
    }
}

#[derive(Debug)]
struct EpisodeNames {
    table: &'static str,
    /// The kind of record it holds.
    member_type: WorkspaceEventType,
    noun: &'static str,
    service: &'static str,
    state_keys: [&'static str; 2],
    state_title: &'static str,
    state_table: &'static str,
    invalid_state_message: &'static str,
    no_created_state_message: &'static str,
    timeline_table: &'static str,
    record_column: &'static str,
    timeline_state_keys: [&'static str; 2],
    kind: StateTimelineRecordKind,
    triggered_kind: TriggeredRecordKind,
    owner_user_table: &'static str,
    owner_team_table: &'static str,
    counter_column: &'static str,
    starts_at_column: &'static str,
    prefix_column: &'static str,
}

impl EpisodeNames {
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
            updates_resolved_at: true,
        }
    }
}

const INCIDENT_EPISODE: EpisodeNames = EpisodeNames {
    table: "IncidentEpisode",
    member_type: WorkspaceEventType::Incident,
    noun: "incident episode",
    service: "IncidentEpisodeService",
    state_keys: ["currentIncidentStateId", "currentIncidentState"],
    state_title: "Incident State",
    state_table: "IncidentState",
    invalid_state_message: INVALID_INCIDENT_STATE_MESSAGE,
    no_created_state_message: "Created incident state not found for this project. Please add created incident state from settings.",
    timeline_table: "IncidentEpisodeStateTimeline",
    record_column: "incidentEpisodeId",
    timeline_state_keys: ["incidentStateId", "incidentState"],
    kind: StateTimelineRecordKind::IncidentEpisode,
    triggered_kind: TriggeredRecordKind::IncidentEpisode,
    owner_user_table: "IncidentEpisodeOwnerUser",
    owner_team_table: "IncidentEpisodeOwnerTeam",
    counter_column: "incidentEpisodeCounter",
    starts_at_column: "incidentEpisodeNumbersStartAt",
    prefix_column: "incidentEpisodeNumberPrefix",
};

const ALERT_EPISODE: EpisodeNames = EpisodeNames {
    table: "AlertEpisode",
    member_type: WorkspaceEventType::Alert,
    noun: "alert episode",
    service: "AlertEpisodeService",
    state_keys: ["currentAlertStateId", "currentAlertState"],
    state_title: "Alert State",
    state_table: "AlertState",
    invalid_state_message: "Invalid alert state provided. The state does not exist or does not belong to this project.",
    no_created_state_message: "Created alert state not found for this project. Please add created alert state from settings.",
    timeline_table: "AlertEpisodeStateTimeline",
    record_column: "alertEpisodeId",
    timeline_state_keys: ["alertStateId", "alertState"],
    kind: StateTimelineRecordKind::AlertEpisode,
    triggered_kind: TriggeredRecordKind::AlertEpisode,
    owner_user_table: "AlertEpisodeOwnerUser",
    owner_team_table: "AlertEpisodeOwnerTeam",
    counter_column: "alertEpisodeCounter",
    starts_at_column: "alertEpisodeNumbersStartAt",
    prefix_column: "alertEpisodeNumberPrefix",
};

/// An incident episode's or alert episode's own record (`IncidentEpisodeService`,
/// `AlertEpisodeService`): defaults starting state & episode number, records initial state
/// timeline, adds picked owners, and schedules real on-call policy executions (`#14413`).
struct EpisodeHooks {
    episode: EpisodeRecord,
    postgres: Option<PgPool>,
    feeds: RecordFeeds,
    cache: Option<Arc<dyn CacheBackend>>,
}

#[async_trait]
impl ModelHooks for EpisodeHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let names = self.episode.names();
        let props = &create_by.props;
        let project = props
            .tenant_id
            .clone()
            .or_else(|| create_by.data.get("projectId").and_then(read_id));
        let project_id = match project {
            Some(project) if props.is_root || props.tenant_id.is_some() => project,
            _ => return refuse(format!("ProjectId required to create {}.", names.noun)),
        };

        let data = &mut create_by.data;
        if self.episode == EpisodeRecord::Incident {
            let is_private = data.get("isPrivate").filter(|value| !value.is_null());
            if is_private.is_some_and(|value| to_stored_boolean(Some(value)) != Some(false)) {
                data.insert("isVisibleOnStatusPage".to_string(), json!(false));
                data.insert(
                    NOTIFIES_SUBSCRIBERS_ON_EPISODE_CREATE.to_string(),
                    json!(false),
                );
            }
            if !is_set(data, "declaredAt") {
                data.insert("declaredAt".to_string(), json!(now_text()));
            }
            decide_subscribers(
                data,
                NOTIFIES_SUBSCRIBERS_ON_EPISODE_CREATE,
                "subscriberNotificationStatusOnEpisodeCreated",
                SUBSCRIBERS_SKIPPED_ON_EPISODE_CREATE_MESSAGE,
            );
        }

        let picked = read_consistent(data, &names.state_keys, names.state_title)?;
        let state_id = match picked {
            Some(picked) => {
                let states = project_states_for_table(ctx, names.state_table, &project_id).await?;
                if starting_stage(&states, &picked).is_none() {
                    return refuse(names.invalid_state_message);
                }
                picked
            }
            None => {
                created_state_id_for_table(
                    ctx,
                    names.state_table,
                    names.no_created_state_message,
                    &project_id,
                )
                .await?
            }
        };

        check_owners_picked_on_create(
            ctx,
            names.owner_picks(),
            &create_by.data,
            &create_by.misc_data_props,
            &create_by.props,
        )
        .await?;

        stamp(&mut create_by.data, &names.state_keys, Some(&state_id));

        if !is_set(&create_by.data, "episodeNumber") && self.postgres.is_some() {
            let (number, prefix) = take_next_number_for_columns(
                self.postgres.as_ref(),
                names.counter_column,
                names.starts_at_column,
                names.prefix_column,
                &project_id,
            )
            .await?;
            create_by
                .data
                .insert("episodeNumber".to_string(), json!(number));
            create_by.data.insert(
                "episodeNumberWithPrefix".to_string(),
                json!(NumberPrefixUtil::format_number(prefix.as_deref(), number)),
            );
        }

        Ok(OnCreate::new(create_by))
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        mut created: PgRow,
    ) -> Result<PgRow, DbError> {
        let names = self.episode.names();
        let create_by = &on_create.create_by;
        let record_id = id_of(&created, "_id");
        let project_id = id_of(&created, "projectId");
        // An episode notifies people, for whoever runs OneUptime (`recordTrigger`): a grouping
        // rule opens most of them, a person the rest.
        let is_by_hand = to_stored_boolean(
            created
                .get("isManuallyCreated")
                .or_else(|| create_by.data.get("isManuallyCreated")),
        )
        .unwrap_or(false);
        notification::count_trigger(
            match self.episode {
                EpisodeRecord::Incident => TriggerType::IncidentEpisode,
                EpisodeRecord::Alert => TriggerType::AlertEpisode,
            },
            !is_by_hand,
            None,
        );
        let record = self.episode.workspace(&project_id, &record_id);
        // What the create says about the episode waits for its Created message in its channels.
        record_follow_up::hold(self.postgres.as_ref(), &record).await;

        // The project's privacy rules first (`IncidentEpisodePrivacyRuleEngineService`,
        // `AlertEpisodePrivacyRuleEngineService`).
        let kinds = match self.episode {
            EpisodeRecord::Incident => (
                FeedRecordKind::IncidentEpisode,
                RuleRecordKind::IncidentEpisode,
            ),
            EpisodeRecord::Alert => (FeedRecordKind::AlertEpisode, RuleRecordKind::AlertEpisode),
        };
        apply_privacy_rules_on_create(
            ctx,
            self.postgres.as_ref(),
            kinds,
            &mut created,
            &create_by.props,
        )
        .await;

        let first_tl = episode_first_state(ctx, self.episode, &created, &create_by.props).await;
        or_logged(
            first_tl,
            (),
            &format!(
                "Handle {} state change failed in {}.onCreateSuccess",
                names.noun, names.service
            ),
        );

        let misc = &create_by.misc_data_props;
        let notifies = create_by.props.is_root && misc.get("notifyOwners") == Some(&json!(true));
        let owners = add_owners(
            ctx,
            names.owner_picks(),
            &record_id,
            &project_id,
            misc,
            &create_by.props,
            Some(!notifies),
        )
        .await;
        or_logged(
            owners,
            (),
            &format!("Add owners failed in {}.onCreateSuccess", names.service),
        );

        if self.episode == EpisodeRecord::Incident {
            lifecycle::add_incident_episode_roles_on_create(
                ctx,
                self.postgres.as_ref(),
                &project_id,
                &record_id,
                misc,
                &create_by.props,
            )
            .await;
        }

        write_grouping_rule_entry(ctx, self.episode, &project_id, &record_id, create_by).await;

        if let (Some(pool), Ok(proj_uuid), Ok(rec_uuid)) = (
            self.postgres.as_ref(),
            Uuid::parse_str(&project_id),
            Uuid::parse_str(&record_id),
        ) {
            let rule_kind = match self.episode {
                EpisodeRecord::Incident => RuleRecordKind::IncidentEpisode,
                EpisodeRecord::Alert => RuleRecordKind::AlertEpisode,
            };
            or_logged(
                apply_label_rules(pool, rule_kind, proj_uuid, rec_uuid).await,
                0,
                &format!("Label rules failed in {}.onCreateSuccess", names.service),
            );
            or_logged(
                apply_owner_rules(pool, ctx.service, rule_kind, proj_uuid, rec_uuid).await,
                0,
                &format!("Owner rules failed in {}.onCreateSuccess", names.service),
            );
        }

        self.feeds
            .write_created(ctx.service, &record, &create_by.props)
            .await;

        if let (Some(pool), Ok(proj_uuid), Ok(rec_uuid)) = (
            self.postgres.as_ref(),
            Uuid::parse_str(&project_id),
            Uuid::parse_str(&record_id),
        ) {
            let scheduled = schedule_on_call_policies_for_record(
                pool,
                names.triggered_kind,
                proj_uuid,
                rec_uuid,
            )
            .await;
            if let Ok(scheduled) = &scheduled {
                remember_created_record_runs_page_start(
                    self.cache.as_deref(),
                    &created,
                    &scheduled.immediate_execution_log_ids,
                )
                .await;
                tell_runs_created(
                    run_feed(pool, ctx, &self.feeds, self.cache.as_deref()),
                    &scheduled.execution_log_ids,
                )
                .await;
            }
            or_logged(
                scheduled.map(|_| ()),
                (),
                &format!(
                    "On-call policy scheduling failed in {}.onCreateSuccess",
                    names.service
                ),
            );
        }
        record_follow_up::let_go(self.postgres.as_ref(), &record, false).await;

        Ok(created)
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        // A state the update writes moves the episode: held to its timeline's rule before
        // anything is written.
        self.episode
            .state_written_by_update()
            .check_move(ctx, &mut update_by)
            .await?;
        let needs_rows = has_record_feed_update(&update_by.data)
            || update_by.data.contains_key("incidentSeverityId")
            || update_by.data.contains_key("alertSeverityId")
            || update_by.data.contains_key("title")
            || update_by.data.contains_key("description")
            || update_by.data.contains_key("labels")
            || update_by.data.contains_key("monitors")
            || update_by.data.contains_key("enableReminders");
        if needs_rows {
            let select = columns(&["_id", "projectId"]);
            let rows = ctx
                .service
                .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
                .await?;
            let pairs: Vec<(String, String)> = rows
                .iter()
                .filter_map(|r| {
                    let id = id_of(r, "_id");
                    let pid = id_of(r, "projectId");
                    (!id.is_empty() && !pid.is_empty()).then_some((id, pid))
                })
                .collect();
            return Ok(OnUpdate::with_carry_forward(
                update_by,
                CarryForward::new(RecordUpdateCarry { rows: pairs }),
            ));
        }
        Ok(OnUpdate::new(update_by))
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        // A state the update wrote is a change of the episode's state, recorded on its
        // timeline, which moves its members as every change of its state does.
        let _ = self
            .episode
            .state_written_by_update()
            .record_move(ctx, &on_update.update_by, updated_ids)
            .await?;
        let data = &on_update.update_by.data;
        let carried_rows = on_update
            .carry_forward
            .take::<RecordUpdateCarry>()
            .map(|c| c.rows)
            .unwrap_or_default();

        let feed_kind = match self.episode {
            EpisodeRecord::Incident => FeedRecordKind::IncidentEpisode,
            EpisodeRecord::Alert => FeedRecordKind::AlertEpisode,
        };
        if has_record_feed_update(data) {
            let updated_set: HashSet<String> = updated_ids
                .iter()
                .map(|id| id.to_string().to_lowercase())
                .collect();
            let targets: Vec<(String, String)> = if !carried_rows.is_empty() {
                carried_rows
                    .iter()
                    .filter(|(id, _)| updated_set.contains(&id.to_lowercase()))
                    .cloned()
                    .collect()
            } else if let Some(tenant) = on_update.update_by.props.tenant_id.as_deref() {
                updated_ids
                    .iter()
                    .map(|id| (id.to_string(), tenant.to_string()))
                    .collect()
            } else {
                Vec::new()
            };
            for (rec_id, proj_id) in &targets {
                post_episode_update_feeds(
                    ctx,
                    feed_kind,
                    proj_id,
                    rec_id,
                    data,
                    &on_update.update_by.props,
                )
                .await;
            }
        }

        let affects_rules = data.contains_key("incidentSeverityId")
            || data.contains_key("alertSeverityId")
            || data.contains_key("title")
            || data.contains_key("description")
            || data.contains_key("labels");
        if affects_rules {
            if let Some(ref pool) = self.postgres {
                let kind = match self.episode {
                    EpisodeRecord::Incident => TriggeredRecordKind::IncidentEpisode,
                    EpisodeRecord::Alert => TriggeredRecordKind::AlertEpisode,
                };
                for &rec_id in updated_ids {
                    let rec_id_str = rec_id.to_string();
                    let proj_str = carried_rows
                        .iter()
                        .find(|(id, _)| id.eq_ignore_ascii_case(&rec_id_str))
                        .map(|(_, p)| p.as_str())
                        .or(on_update.update_by.props.tenant_id.as_deref());
                    if let Some(proj_uuid) = proj_str.and_then(|s| Uuid::parse_str(s).ok()) {
                        let rule_kind = match self.episode {
                            EpisodeRecord::Incident => RuleRecordKind::IncidentEpisode,
                            EpisodeRecord::Alert => RuleRecordKind::AlertEpisode,
                        };
                        if let Err(err) = reevaluate_waiting_runs_on_record_change_with_feed(
                            pool,
                            Some(run_feed(pool, ctx, &self.feeds, self.cache.as_deref())),
                            kind,
                            proj_uuid,
                            rec_id,
                        )
                        .await
                        {
                            tracing::error!(
                                episode_id = %rec_id,
                                project_id = %proj_uuid,
                                error = %err,
                                "Failed to re-evaluate waiting on-call runs on episode update"
                            );
                        }
                        if let Err(err) =
                            apply_owner_rules(pool, ctx.service, rule_kind, proj_uuid, rec_id).await
                        {
                            tracing::error!(
                                episode_id = %rec_id,
                                project_id = %proj_uuid,
                                error = %err,
                                "Failed to re-evaluate owner rules on episode update"
                            );
                        }
                    }
                }
            }
        }
        Ok(())
    }

    async fn on_delete_success(
        &self,
        _ctx: HookContext<'_>,
        _on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if deleted_ids.is_empty() {
            return Ok(());
        }
        if let Some(ref pool) = self.postgres {
            let (run_col, noun) = match self.episode {
                EpisodeRecord::Incident => ("triggeredByIncidentEpisodeId", "incident episode"),
                EpisodeRecord::Alert => ("triggeredByAlertEpisodeId", "alert episode"),
            };
            cancel_active_on_call_runs_for_records(pool, run_col, deleted_ids, noun).await;
        }
        Ok(())
    }
}

/// Inserts an episode's initial state timeline row unless its timeline already holds that state.
/// The "Episode Created by grouping rule" entry a grouping rule hands over with the episode it
/// opens, written once (`GroupingRuleEpisodeAdditions.applyToIncidentEpisode` and
/// `applyToAlertEpisode`). Only OneUptime's own create hands one over.
async fn write_grouping_rule_entry(
    ctx: HookContext<'_>,
    episode: EpisodeRecord,
    project_id: &str,
    episode_id: &str,
    create_by: &CreateBy,
) {
    if !create_by.props.is_root {
        return;
    }
    let entry = create_by
        .misc_data_props
        .get(GROUPING_RULE_ADDITIONS_KEY)
        .and_then(|additions| additions.get("createdEntry"));
    let text = |key: &str| {
        entry
            .and_then(|entry| entry.get(key))
            .and_then(Value::as_str)
    };
    let (Some(feed_info), Some(more_info)) = (
        text("feedInfoInMarkdown").filter(|text| !text.is_empty()),
        text("moreInformationInMarkdown"),
    ) else {
        return;
    };
    let (feed_table, episode_column, type_column, feed_kind) = match episode {
        EpisodeRecord::Incident => (
            "IncidentEpisodeFeed",
            "incidentEpisodeId",
            "incidentEpisodeFeedEventType",
            FeedRecordKind::IncidentEpisode,
        ),
        EpisodeRecord::Alert => (
            "AlertEpisodeFeed",
            "alertEpisodeId",
            "alertEpisodeFeedEventType",
            FeedRecordKind::AlertEpisode,
        ),
    };
    let written = find_rows(
        ctx,
        feed_table,
        object([
            (episode_column, json!(episode_id)),
            (type_column, json!("EpisodeCreated")),
            ("feedInfoInMarkdown", json!(feed_info)),
        ]),
        columns(&["_id"]),
        None,
        1,
    )
    .await;
    match written {
        Ok(rows) if rows.is_empty() => {
            feeds::write_feed_entry(
                ctx.service,
                feed_kind,
                project_id,
                episode_id,
                "EpisodeCreated",
                feed_info,
                Some(more_info.to_string()),
                Some(GREEN_500.to_string()),
                &create_by.props,
            )
            .await;
        }
        Ok(_) => {}
        Err(error) => tracing::error!(
            episode_id,
            error = %error,
            "Error creating episode feed for episode creation"
        ),
    }
}

async fn episode_first_state(
    ctx: HookContext<'_>,
    episode: EpisodeRecord,
    created: &PgRow,
    by: &InteractionProps,
) -> Result<(), DbError> {
    let names = episode.names();
    let [state_column, _] = names.timeline_state_keys;
    let record_id = id_of(created, "_id");
    let project_id = id_of(created, "projectId");
    let state_id = id_of(created, names.state_keys[0]);
    if record_id.is_empty() || project_id.is_empty() || state_id.is_empty() {
        return Ok(());
    }
    let last = find_rows(
        ctx,
        names.timeline_table,
        object([
            (names.record_column, json!(record_id)),
            ("projectId", json!(project_id)),
        ]),
        columns(&["_id", state_column]),
        Some(("createdAt", "DESC")),
        1,
    )
    .await?;
    let in_state_already = last
        .first()
        .is_some_and(|row| id_of(row, state_column) == state_id);
    if !in_state_already {
        let mut row = object([
            (names.record_column, json!(record_id)),
            (state_column, json!(state_id)),
            ("projectId", json!(project_id)),
            ("isOwnerNotified", json!(true)),
        ]);
        if episode == EpisodeRecord::Incident {
            if let Some(declared_at) = last
                .is_empty()
                .then(|| created.get("declaredAt"))
                .flatten()
                .filter(|at| !js::is_falsy(Some(at)))
            {
                row.insert("startsAt".to_string(), declared_at.clone());
            }
            row.insert(
                "shouldStatusPageSubscribersBeNotified".to_string(),
                json!(false),
            );
            row.insert("subscriberNotificationStatus".to_string(), json!("Skipped"));
            row.insert(
                "subscriberNotificationStatusMessage".to_string(),
                json!(
                    "The episode's first state is part of its created notification, so it is not sent to subscribers on its own."
                ),
            );
        }
        if let Some(root_cause) = created
            .get("rootCause")
            .filter(|value| !js::is_falsy(Some(value)))
        {
            row.insert("rootCause".to_string(), root_cause.clone());
        }
        let mut props = InteractionProps::root();
        if episode == EpisodeRecord::Incident {
            written_by_api_key(&mut props, by);
        }
        ctx.service
            .create(table(names.timeline_table)?, row, &props, Vec::new())
            .await?;
    }
    Ok(())
}

/// A row of an incident episode's or alert episode's state timeline
/// (`IncidentEpisodeStateTimelineService`, `AlertEpisodeStateTimelineService`).
struct EpisodeTimelineHooks {
    episode: EpisodeRecord,
    postgres: Option<PgPool>,
    feeds: RecordFeeds,
    cache: Option<Arc<dyn CacheBackend>>,
}

#[async_trait]
impl ModelHooks for EpisodeTimelineHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let names = self.episode.names();
        let [state_column, state_relation] = names.timeline_state_keys;
        // OneUptime's own reopen for a grouping rule's reopen window, never a request's.
        let is_grouping_reopen = create_by.props.is_root
            && create_by.misc_data_props.get(GROUPING_RULE_REOPEN_KEY) == Some(&json!(true));
        let data = &mut create_by.data;
        let Some(record_id) = data.get(names.record_column).and_then(read_id) else {
            return refuse(format!("{} is null", names.record_column));
        };
        let Some(state_id) =
            read_into_id_column(data, &names.timeline_state_keys, names.state_title)?
        else {
            return refuse(format!("{state_column} is null"));
        };

        let project_id = project_of(data, create_by.props.tenant_id.as_deref()).unwrap_or_default();
        let side_effects = lifecycle::extract_and_check_state_change_side_effects(
            names.kind,
            &project_id,
            &create_by.misc_data_props,
            &create_by.props,
        )?;
        let lock =
            TimelineStateLock::acquire(self.postgres.as_ref(), names.timeline_table, &record_id)
                .await?;

        let starts_at = timeline_starts_at(data.get("startsAt"));
        data.insert("startsAt".to_string(), starts_at.clone());

        let neighbour = |operator: &str| {
            object([
                (names.record_column, json!(record_id)),
                ("startsAt", json!({"_type": operator, "value": starts_at})),
            ])
        };
        let mut select_before = columns(&["_id", state_column, "startsAt", "endsAt"]);
        select_before.insert(
            state_relation.to_string(),
            json!({"_id": true, "order": true, "name": true}),
        );
        let before = find_rows(
            ctx,
            names.timeline_table,
            neighbour("LessThanOrEqual"),
            select_before,
            Some(("startsAt", "DESC")),
            1,
        )
        .await?
        .into_iter()
        .next();
        let after = find_rows(
            ctx,
            names.timeline_table,
            neighbour("GreaterThan"),
            columns(&["_id", state_column, "startsAt", "endsAt"]),
            Some(("startsAt", "ASC")),
            1,
        )
        .await?
        .into_iter()
        .next();

        if before.is_none() {
            data.insert("isOwnerNotified".to_string(), json!(true));
        }

        let from = before.as_ref().map(|row| {
            let state = row.get(state_relation).and_then(Value::as_object);
            move_state(&id_of(row, state_column), state)
        });
        let to = moved_to_state(ctx, names.state_table, from.as_ref(), &state_id).await?;
        let next = after.as_ref().map(|row| id_of(row, state_column));
        let refusal = StateMoveUtil::get_move_refusal(
            names.kind,
            from.as_ref(),
            &to,
            next.as_deref(),
            is_grouping_reopen,
        );
        if let Some(refusal) = refusal {
            return refuse(refusal);
        }

        let ends_at = after
            .as_ref()
            .and_then(|row| row.get("startsAt"))
            .filter(|at| !js::is_falsy(Some(at)));
        if let Some(ends_at) = ends_at {
            data.insert("endsAt".to_string(), ends_at.clone());
        }

        if self.episode == EpisodeRecord::Incident {
            decide_subscribers(
                data,
                "shouldStatusPageSubscribersBeNotified",
                "subscriberNotificationStatus",
                SUBSCRIBERS_SKIPPED_ON_INCIDENT_EPISODE_STATE_CHANGE_MESSAGE,
            );
        }

        let carried = TimelineCreate {
            before,
            after,
            lock,
            side_effects,
            is_grouping_reopen,
        };
        Ok(OnCreate::with_carry_forward(
            create_by,
            CarryForward::new(carried),
        ))
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let names = self.episode.names();
        let held = on_create.carry_forward.take::<TimelineCreate>();
        let state_before = held
            .as_ref()
            .and_then(|held| held.state_before(names.timeline_state_keys[0]));
        let has_state_after = held.as_ref().is_some_and(|held| held.after.is_some());
        let mut moved = Vec::new();
        let timelines = table(names.timeline_table)?;
        let root = InteractionProps::root();
        let value_of = |column: &str| created.get(column).cloned().unwrap_or(Value::Null);
        let by_id = |row: &PgRow| object([("_id", json!(id_of(row, "_id")))]);

        let had_before = matches!(
            &held,
            Some(TimelineCreate {
                before: Some(_),
                ..
            })
        );
        if let Some(TimelineCreate {
            before: Some(before),
            after,
            ..
        }) = &held
        {
            let ends = object([("endsAt", value_of("startsAt"))]);
            ctx.service
                .update_one_by(timelines, by_id(before), ends, &root)
                .await?;
            if let Some(after) = after {
                let starts = object([("startsAt", value_of("endsAt"))]);
                ctx.service
                    .update_one_by(timelines, by_id(after), starts, &root)
                    .await?;
            }
        }

        let [state_column, _] = names.timeline_state_keys;
        let episode_id = id_of(&created, names.record_column);
        let project_id = id_of(&created, "projectId");
        let state_id = id_of(&created, state_column);
        let is_current = !is_set(&created, "endsAt");
        if is_current {
            let mut update = object([(names.state_keys[0], json!(&state_id))]);
            if !project_id.is_empty() && !state_id.is_empty() {
                let states = project_states_for_table(ctx, names.state_table, &project_id).await?;
                if is_resolved_among(&states, &state_id) {
                    let starts = created
                        .get("startsAt")
                        .filter(|v| !v.is_null())
                        .cloned()
                        .unwrap_or_else(|| json!(now_text()));
                    update.insert("resolvedAt".to_string(), starts);
                } else {
                    update.insert("resolvedAt".to_string(), Value::Null);
                }
            }
            let props = follow_on_props(&on_create.create_by.props);
            ctx.service
                .update_one_by(
                    table(names.table)?,
                    object([("_id", json!(&episode_id))]),
                    update,
                    &props,
                )
                .await?;
        }

        let (side_effects, is_grouping_reopen) = if let Some(carried) = held {
            carried.lock.release().await;
            (carried.side_effects, carried.is_grouping_reopen)
        } else {
            (StateTransitionSideEffects::default(), false)
        };

        lifecycle::apply_state_change_side_effects(
            ctx,
            names.kind,
            &project_id,
            &episode_id,
            created.get("startsAt"),
            &on_create.create_by.props,
            &side_effects,
        )
        .await;

        if is_current {
            if let (Some(ref pool), Ok(proj_uuid), Ok(ep_uuid), Ok(state_uuid)) = (
                &self.postgres,
                Uuid::parse_str(&project_id),
                Uuid::parse_str(&episode_id),
                Uuid::parse_str(&state_id),
            ) {
                let starts_at = lifecycle::created_starts_at(&created);
                let kind = match self.episode {
                    EpisodeRecord::Incident => TriggeredRecordKind::IncidentEpisode,
                    EpisodeRecord::Alert => TriggeredRecordKind::AlertEpisode,
                };
                if let Err(err) = on_record_state_changed(
                    pool,
                    Some(run_feed(pool, ctx, &self.feeds, self.cache.as_deref())),
                    kind,
                    proj_uuid,
                    ep_uuid,
                    names.state_table,
                    state_uuid,
                    starts_at,
                )
                .await
                {
                    tracing::error!(
                        episode_id = %ep_uuid,
                        project_id = %proj_uuid,
                        error = %err,
                        "Failed to update on-call runs on episode state change"
                    );
                }
                if had_before && !is_grouping_reopen {
                    moved = lifecycle::cascade_episode_state_to_members(
                        ctx,
                        pool,
                        self.episode == EpisodeRecord::Incident,
                        proj_uuid,
                        ep_uuid,
                        state_uuid,
                        starts_at,
                    )
                    .await;
                }
            }
        }
        let change = StateChange {
            record: self.episode.workspace(&project_id, &episode_id),
            state_id: &state_id,
            state_before_id: state_before.as_deref(),
            has_state_after,
            is_current,
            root_cause: created.get("rootCause").and_then(Value::as_str),
            user_id: created.get("createdByUserId").and_then(Value::as_str),
            props: &on_create.create_by.props,
            members_moved: moved
                .iter()
                .filter(|member| member.record.event_type == names.member_type)
                .count(),
        };
        let posted_as = feeds::tell_state_changed(
            ctx,
            &self.feeds,
            self.postgres.as_ref(),
            &on_create.create_by.misc_data_props,
            &id_of(&created, "_id"),
            &change,
        )
        .await;
        let by = TakenAlongBy {
            record: change.record,
            posted_as,
        };
        moved_together::tell(ctx, &self.feeds, by, moved).await;

        Ok(created)
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        timeline_on_before_delete(ctx, delete_by, self.episode.names().delete_spec()).await
    }

    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        timeline_on_delete_success(
            ctx,
            on_delete,
            deleted_ids,
            self.episode.names().delete_spec(),
        )
        .await
    }
}

/// Static column/table metadata for shared state timeline delete handling across all 5 tables
/// (`IncidentStateTimeline`, `AlertStateTimeline`, `IncidentEpisodeStateTimeline`,
/// `AlertEpisodeStateTimeline`, `ScheduledMaintenanceStateTimeline`).
#[derive(Debug, Clone, Copy)]
struct TimelineDeleteSpec {
    timeline_table: &'static str,
    record_column: &'static str,
    state_column: &'static str,
    parent_table: &'static str,
    parent_state_column: &'static str,
    state_table: Option<&'static str>,
    kind: StateTimelineRecordKind,
    updates_resolved_at: bool,
}

/// What a state timeline row's delete carries from `on_before_delete` to `on_delete_success`:
/// the parent record it belonged to and any preceding row whose `endsAt` must be re-stitched.
#[derive(Debug)]
struct TimelineDeleteCarry {
    record_id: String,
    before_id: Option<Uuid>,
    before_ends_at: Option<Value>,
}

async fn timeline_on_before_delete(
    ctx: HookContext<'_>,
    mut delete_by: DeleteBy,
    spec: TimelineDeleteSpec,
) -> Result<OnDelete, DbError> {
    // OneUptime's own deletes by query (retention purges, cleanups) move no
    // neighbour unless they name one entry by its id (`Service.getOneRowIdNamedBy`).
    if delete_by.props.is_root && delete_by.query.get("_id").and_then(read_id).is_none() {
        return Ok(OnDelete::new(delete_by));
    }

    let select = columns(&["_id", spec.record_column, "startsAt", "endsAt"]);
    let to_be_deleted = ctx
        .service
        .find_one_row_and_hold_delete_to_it(ctx.table, &mut delete_by, &select)
        .await?;

    if to_be_deleted.writes_more {
        return Ok(OnDelete::new(delete_by));
    }

    let Some(row) = to_be_deleted.row else {
        return Ok(OnDelete::new(delete_by));
    };

    let record_id = id_of(&row, spec.record_column);
    if record_id.is_empty() {
        return Ok(OnDelete::new(delete_by));
    }

    let count = ctx
        .service
        .count_by(
            ctx.table,
            object([(spec.record_column, json!(&record_id))]),
            None,
            &InteractionProps::root(),
            false,
        )
        .await?
        .count;

    if count == 1 {
        return refuse(only_state_delete_message(spec.kind));
    }

    let row_id = id_of(&row, "_id");
    let (before_id, before_ends_at) =
        if let Some(starts_at) = row.get("startsAt").filter(|v| !v.is_null()) {
            let before_query = object([
                ("_id", json!({"_type": "NotEqual", "value": &row_id})),
                (spec.record_column, json!(&record_id)),
                (
                    "startsAt",
                    json!({"_type": "LessThanOrEqual", "value": starts_at}),
                ),
            ]);
            let before = find_rows(
                ctx,
                spec.timeline_table,
                before_query,
                columns(&["_id", spec.state_column, "startsAt", "endsAt"]),
                Some(("startsAt", "DESC")),
                1,
            )
            .await?
            .into_iter()
            .next();

            let after_query = object([
                ("_id", json!({"_type": "NotEqual", "value": &row_id})),
                (spec.record_column, json!(&record_id)),
                (
                    "startsAt",
                    json!({"_type": "GreaterThan", "value": starts_at}),
                ),
            ]);
            let after = find_rows(
                ctx,
                spec.timeline_table,
                after_query,
                columns(&["_id", spec.state_column, "startsAt", "endsAt"]),
                Some(("startsAt", "ASC")),
                1,
            )
            .await?
            .into_iter()
            .next();

            if let Some(before_row) = before {
                let bid = Uuid::parse_str(&id_of(&before_row, "_id")).ok();
                let new_ends_at = match &after {
                    None => row.get("endsAt").cloned().unwrap_or(Value::Null),
                    Some(after_row) => after_row.get("startsAt").cloned().unwrap_or(Value::Null),
                };
                (bid, Some(new_ends_at))
            } else {
                (None, None)
            }
        } else {
            (None, None)
        };

    Ok(OnDelete::with_carry_forward(
        delete_by,
        CarryForward::new(TimelineDeleteCarry {
            record_id,
            before_id,
            before_ends_at,
        }),
    ))
}

async fn timeline_on_delete_success(
    ctx: HookContext<'_>,
    on_delete: &mut OnDelete,
    deleted_ids: &[Uuid],
    spec: TimelineDeleteSpec,
) -> Result<(), DbError> {
    if deleted_ids.is_empty() {
        return Ok(());
    }
    let Some(carry) = on_delete.carry_forward.take::<TimelineDeleteCarry>() else {
        return Ok(());
    };

    if let (Some(before_id), Some(new_ends_at)) = (carry.before_id, carry.before_ends_at) {
        let mut root_no_hooks = InteractionProps::root();
        root_no_hooks.ignore_hooks = true;
        ctx.service
            .update_one_by_id(
                ctx.table,
                before_id,
                object([("endsAt", new_ends_at)]),
                None,
                &root_no_hooks,
            )
            .await?;
    }

    let latest = find_rows(
        ctx,
        spec.timeline_table,
        object([(spec.record_column, json!(&carry.record_id))]),
        columns(&["_id", "projectId", spec.state_column, "startsAt"]),
        Some(("startsAt", "DESC")),
        1,
    )
    .await?
    .into_iter()
    .next();

    if let Some(latest_row) = latest {
        let latest_state_id = id_of(&latest_row, spec.state_column);
        if !latest_state_id.is_empty() {
            let mut update = object([(spec.parent_state_column, json!(&latest_state_id))]);
            if spec.updates_resolved_at {
                let project_id = id_of(&latest_row, "projectId");
                if let (Some(state_table), false) = (spec.state_table, project_id.is_empty()) {
                    let states = project_states_for_table(ctx, state_table, &project_id).await?;
                    if !is_resolved_among(&states, &latest_state_id) {
                        update.insert("resolvedAt".to_string(), Value::Null);
                    } else {
                        let parent = find_rows(
                            ctx,
                            spec.parent_table,
                            object([("_id", json!(&carry.record_id))]),
                            columns(&["_id", "resolvedAt"]),
                            None,
                            1,
                        )
                        .await?
                        .into_iter()
                        .next();
                        let has_resolved_at =
                            parent.as_ref().is_some_and(|row| is_set(row, "resolvedAt"));
                        if !has_resolved_at {
                            let resolved_at = latest_row
                                .get("startsAt")
                                .filter(|v| !v.is_null())
                                .cloned()
                                .unwrap_or_else(|| json!(now_text()));
                            update.insert("resolvedAt".to_string(), resolved_at);
                        }
                    }
                }
            }
            ctx.service
                .update_one_by(
                    table(spec.parent_table)?,
                    object([("_id", json!(&carry.record_id))]),
                    update,
                    &InteractionProps::root(),
                )
                .await?;
        }
    }

    Ok(())
}

const SCHEDULED_MAINTENANCE_DELETE_SPEC: TimelineDeleteSpec = TimelineDeleteSpec {
    timeline_table: "ScheduledMaintenanceStateTimeline",
    record_column: "scheduledMaintenanceId",
    state_column: "scheduledMaintenanceStateId",
    parent_table: "ScheduledMaintenance",
    parent_state_column: "currentScheduledMaintenanceStateId",
    state_table: None,
    kind: StateTimelineRecordKind::ScheduledMaintenance,
    updates_resolved_at: false,
};

/// A row of a scheduled maintenance event's state timeline
/// (`ScheduledMaintenanceStateTimelineService`): enforces forward-only state transitions,
/// stitches neighbor `endsAt`/`startsAt`, keeps `ScheduledMaintenance.currentScheduledMaintenanceStateId`
/// synchronized on create and delete, pauses/resumes monitors, clears before-event reminders,
/// refreshes unresolved reminders, and refuses deleting the sole remaining state row.
#[derive(Debug, Default)]
struct ScheduledMaintenanceStateTimelineHooks {
    postgres: Option<PgPool>,
    feeds: RecordFeeds,
}

#[async_trait]
impl ModelHooks for ScheduledMaintenanceStateTimelineHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let data = &mut create_by.data;
        let Some(scheduled_maintenance_id) = data.get("scheduledMaintenanceId").and_then(read_id)
        else {
            return refuse("scheduledMaintenanceId is null");
        };
        let Some(state_id) = read_into_id_column(
            data,
            &["scheduledMaintenanceStateId", "scheduledMaintenanceState"],
            "Scheduled Maintenance State",
        )?
        else {
            return refuse("scheduledMaintenanceStateId is null");
        };

        let project_id = project_of(data, create_by.props.tenant_id.as_deref()).unwrap_or_default();
        let side_effects = lifecycle::extract_and_check_state_change_side_effects(
            StateTimelineRecordKind::ScheduledMaintenance,
            &project_id,
            &create_by.misc_data_props,
            &create_by.props,
        )?;
        let lock = TimelineStateLock::acquire(
            self.postgres.as_ref(),
            "ScheduledMaintenanceStateTimeline",
            &scheduled_maintenance_id,
        )
        .await?;

        let starts_at = timeline_starts_at(data.get("startsAt"));
        data.insert("startsAt".to_string(), starts_at.clone());

        let neighbour = |operator: &str| {
            object([
                ("scheduledMaintenanceId", json!(scheduled_maintenance_id)),
                ("startsAt", json!({"_type": operator, "value": starts_at})),
            ])
        };
        let mut select_before =
            columns(&["_id", "scheduledMaintenanceStateId", "startsAt", "endsAt"]);
        select_before.insert(
            "scheduledMaintenanceState".to_string(),
            json!({"_id": true, "order": true, "name": true}),
        );
        let before = find_rows(
            ctx,
            "ScheduledMaintenanceStateTimeline",
            neighbour("LessThanOrEqual"),
            select_before,
            Some(("startsAt", "DESC")),
            1,
        )
        .await?
        .into_iter()
        .next();
        let after = find_rows(
            ctx,
            "ScheduledMaintenanceStateTimeline",
            neighbour("GreaterThan"),
            columns(&["_id", "scheduledMaintenanceStateId", "startsAt", "endsAt"]),
            Some(("startsAt", "ASC")),
            1,
        )
        .await?
        .into_iter()
        .next();

        if before.is_none() {
            data.insert("isOwnerNotified".to_string(), json!(true));
        }

        let from = before.as_ref().map(|row| {
            let state = row
                .get("scheduledMaintenanceState")
                .and_then(Value::as_object);
            move_state(&id_of(row, "scheduledMaintenanceStateId"), state)
        });
        let to = moved_to_state(ctx, "ScheduledMaintenanceState", from.as_ref(), &state_id).await?;
        let next = after
            .as_ref()
            .map(|row| id_of(row, "scheduledMaintenanceStateId"));
        let refusal = StateMoveUtil::get_move_refusal(
            StateTimelineRecordKind::ScheduledMaintenance,
            from.as_ref(),
            &to,
            next.as_deref(),
            false,
        );
        if let Some(refusal) = refusal {
            return refuse(refusal);
        }

        let ends_at = after
            .as_ref()
            .and_then(|row| row.get("startsAt"))
            .filter(|at| !js::is_falsy(Some(at)));
        if let Some(ends_at) = ends_at {
            data.insert("endsAt".to_string(), ends_at.clone());
        }

        decide_subscribers(
            data,
            "shouldStatusPageSubscribersBeNotified",
            "subscriberNotificationStatus",
            SUBSCRIBERS_SKIPPED_ON_SCHEDULED_MAINTENANCE_STATE_CHANGE_MESSAGE,
        );

        let carried = TimelineCreate {
            before,
            after,
            lock,
            side_effects,
            is_grouping_reopen: false,
        };
        Ok(OnCreate::with_carry_forward(
            create_by,
            CarryForward::new(carried),
        ))
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let held = on_create.carry_forward.take::<TimelineCreate>();
        let state_before = held
            .as_ref()
            .and_then(|held| held.state_before("scheduledMaintenanceStateId"));
        let has_state_after = held.as_ref().is_some_and(|held| held.after.is_some());
        let timelines = table("ScheduledMaintenanceStateTimeline")?;
        let root = InteractionProps::root();
        let value_of = |column: &str| created.get(column).cloned().unwrap_or(Value::Null);
        let by_id = |row: &PgRow| object([("_id", json!(id_of(row, "_id")))]);

        if let Some(TimelineCreate {
            before: Some(before),
            after,
            ..
        }) = &held
        {
            let ends = object([("endsAt", value_of("startsAt"))]);
            ctx.service
                .update_one_by(timelines, by_id(before), ends, &root)
                .await?;
            if let Some(after) = after {
                let starts = object([("startsAt", value_of("endsAt"))]);
                ctx.service
                    .update_one_by(timelines, by_id(after), starts, &root)
                    .await?;
            }
        }

        let maint_id = id_of(&created, "scheduledMaintenanceId");
        let state_id = id_of(&created, "scheduledMaintenanceStateId");
        let project_id = id_of(&created, "projectId");
        let is_current = !is_set(&created, "endsAt");
        if is_current {
            let record = object([("_id", json!(&maint_id))]);
            let state = object([("currentScheduledMaintenanceStateId", json!(&state_id))]);
            let props = follow_on_props(&on_create.create_by.props);
            ctx.service
                .update_one_by(table("ScheduledMaintenance")?, record, state, &props)
                .await?;
        }

        let side_effects = if let Some(carried) = held {
            carried.lock.release().await;
            carried.side_effects
        } else {
            StateTransitionSideEffects::default()
        };

        lifecycle::apply_state_change_side_effects(
            ctx,
            StateTimelineRecordKind::ScheduledMaintenance,
            &project_id,
            &maint_id,
            created.get("startsAt"),
            &on_create.create_by.props,
            &side_effects,
        )
        .await;

        if is_current {
            if let (Some(ref pool), Ok(proj_uuid), Ok(event_id), Ok(state_id), Ok(timeline_id)) = (
                &self.postgres,
                Uuid::parse_str(&project_id),
                Uuid::parse_str(&maint_id),
                Uuid::parse_str(&state_id),
                Uuid::parse_str(&id_of(&created, "_id")),
            ) {
                let moved = lifecycle::MaintenanceMove {
                    event_id,
                    state_id,
                    state_before: state_before
                        .as_deref()
                        .and_then(|before| Uuid::parse_str(before).ok()),
                    timeline_id,
                };
                lifecycle::run_maintenance_state_change_follow_ups(ctx, pool, proj_uuid, moved)
                    .await;
            }
        }
        let change = StateChange {
            record: WorkspaceRecord::new(
                project_id.as_str(),
                WorkspaceEventType::ScheduledMaintenance,
                maint_id.as_str(),
            ),
            state_id: &state_id,
            state_before_id: state_before.as_deref(),
            has_state_after,
            is_current,
            // Its entry says none: the event's timeline shows it.
            root_cause: None,
            user_id: created.get("createdByUserId").and_then(Value::as_str),
            props: &on_create.create_by.props,
            members_moved: 0,
        };
        self.feeds.tell_state_changed(ctx.service, change).await;

        Ok(created)
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        timeline_on_before_delete(ctx, delete_by, SCHEDULED_MAINTENANCE_DELETE_SPEC).await
    }

    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        timeline_on_delete_success(
            ctx,
            on_delete,
            deleted_ids,
            SCHEDULED_MAINTENANCE_DELETE_SPEC,
        )
        .await
    }
}

/// Node's `StateChangeFollowOn.getEventWriteProps`: OneUptime's own write, made for whoever
/// changed the state and named as they are.
pub(crate) fn follow_on_props(by: &InteractionProps) -> InteractionProps {
    let mut props = InteractionProps::root();
    props.user_id.clone_from(&by.user_id);
    props.user_type = by.user_type;
    props.api_key_id.clone_from(&by.api_key_id);
    props.api_key_name.clone_from(&by.api_key_name);
    props.mcp_oauth_grant_id.clone_from(&by.mcp_oauth_grant_id);
    props.mcp_client_name.clone_from(&by.mcp_client_name);
    props.workflow_id.clone_from(&by.workflow_id);
    props.workflow_name.clone_from(&by.workflow_name);
    props
}

fn has_record_feed_update(data: &PgRow) -> bool {
    data.contains_key("rootCause")
        || data.contains_key("remediationNotes")
        || data.contains_key("postmortemNote")
        || data.contains_key("title")
        || data.contains_key("description")
        || data.contains_key("incidentSeverityId")
        || data.contains_key("alertSeverityId")
        || data.contains_key("labels")
}

/// Whether an edit writes something its own entry does not tell of, and whose records are read.
fn is_told_alone(written: &PgRow) -> bool {
    written.contains_key("postmortemNote") || written.contains_key("enableReminders")
}

/// Whether an edit writes what a record's channels' topic says
/// (`WorkspaceChannelTopic.refreshAfterUpdate`).
fn changes_topic(written: &PgRow) -> bool {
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

async fn post_episode_update_feeds(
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
            feed_kind,
            project_id,
            record_id,
            "RootCause",
            "Episode root cause was updated.",
            more,
            Some(BLUE_500.to_string()),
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
                feed_kind,
                project_id,
                record_id,
                "RemediationNotes",
                "Episode remediation notes were updated.",
                more,
                Some(BLUE_500.to_string()),
                props,
            )
            .await;
        }
        if let Some(pm) = data.get("postmortemNote").and_then(Value::as_str) {
            let trimmed = pm.trim();
            let more = (!trimmed.is_empty()).then(|| trimmed.to_string());
            feeds::write_feed_entry(
                ctx.service,
                feed_kind,
                project_id,
                record_id,
                "PostmortemNote",
                "Episode postmortem note was updated.",
                more,
                Some(BLUE_500.to_string()),
                props,
            )
            .await;
        }
    }
    if data.contains_key("incidentSeverityId") || data.contains_key("alertSeverityId") {
        feeds::write_feed_entry(
            ctx.service,
            feed_kind,
            project_id,
            record_id,
            "SeverityChanged",
            "Episode severity was updated.",
            None,
            Some(BLUE_500.to_string()),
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
            feed_kind,
            project_id,
            record_id,
            "EpisodeUpdated",
            format!("Episode updated ({label})."),
            None,
            Some(BLUE_500.to_string()),
            props,
        )
        .await;
    }
}

/// Cancels all active `OnCallDutyPolicyExecutionLog` runs and their active `UserOnCallLog` rows
/// triggered by any of `deleted_ids` on `run_column`.
async fn cancel_active_on_call_runs_for_records(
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

/// What the on-call runs a record's change writes tell its feed with
/// ([`crate::paging_feed::runs`]): the records' service the hook runs through.
fn run_feed<'a>(
    pool: &'a PgPool,
    ctx: HookContext<'a>,
    feeds: &'a RecordFeeds,
    cache: Option<&'a dyn CacheBackend>,
) -> PagingFeedDeps<'a> {
    PagingFeedDeps {
        pool,
        service: ctx.service,
        dashboard_url: &feeds.dashboard_url,
        run_messages: None,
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

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn row(value: Value) -> PgRow {
        value.as_object().cloned().unwrap_or_default()
    }

    fn state(id: &str, order: Option<i32>, flags: [bool; 3]) -> StateDefinition {
        let [is_created_state, is_acknowledged_state, is_resolved_state] = flags;
        StateDefinition {
            id: id.to_string(),
            project_id: "p".to_string(),
            name: id.to_string(),
            order,
            is_created_state,
            is_acknowledged_state,
            is_resolved_state,
        }
    }

    /// A refusal with `message`, as a result's error is compared.
    fn refused(message: &str) -> Option<DbError> {
        Some(DbError::BadData(message.to_string()))
    }

    #[test]
    fn a_record_starts_where_its_state_stands_in_the_projects_list() {
        let states = [
            state("c", Some(1), [true, false, false]),
            state("i", Some(2), [false, false, false]),
            state("a", Some(3), [false, true, false]),
            state("r", Some(4), [false, false, true]),
        ];
        assert_eq!(starting_stage(&states, "c"), Some(StartingStage::Open));
        assert_eq!(starting_stage(&states, "i"), Some(StartingStage::Open));
        assert_eq!(
            starting_stage(&states, "a"),
            Some(StartingStage::Acknowledged)
        );
        assert_eq!(
            starting_stage(&states, " R "),
            Some(StartingStage::Resolved)
        );
        assert_eq!(starting_stage(&states, "x"), None);
        assert_eq!(starting_stage(&states, " "), None);
        assert_eq!(
            acknowledged_start(&states),
            Some(("a".to_string(), StartingStage::Acknowledged))
        );
        assert_eq!(acknowledged_start(&states[..2]), None);
        // Of two states flagged acknowledged, the one higher up the list.
        let flagged_twice = [
            state("c", Some(1), [true, false, false]),
            state("later", Some(3), [false, true, false]),
            state("sooner", Some(2), [false, true, false]),
        ];
        assert_eq!(
            acknowledged_start(&flagged_twice),
            Some(("sooner".to_string(), StartingStage::Acknowledged))
        );
    }

    #[test]
    fn a_picked_state_is_one_of_the_projects() {
        let states = [
            state("c", Some(1), [true, false, false]),
            state("a", Some(2), [false, true, false]),
        ];
        assert_eq!(
            picked_start(&states, "a".to_string()).ok(),
            Some(("a".to_string(), StartingStage::Acknowledged))
        );
        assert_eq!(
            picked_start(&states, "elsewhere".to_string()).err(),
            refused(INVALID_INCIDENT_STATE_MESSAGE)
        );
    }

    #[test]
    fn a_postmortem_starts_completed_once_published_a_draft_once_written_else_not_started() {
        let status = |id: &str, order: i64, flag: &str| {
            let mut status = row(json!({"_id": id, "order": order}));
            status.insert(flag.to_string(), json!(true));
            status
        };
        let statuses = [
            status("later", 2, "isNotStartedStatus"),
            status("not-started", 1, "isNotStartedStatus"),
            status("draft", 3, "isDraftStatus"),
            status("completed", 4, "isCompletedStatus"),
        ];
        let written = |note: &str, published: bool| {
            row(json!({"postmortemNote": note, "showPostmortemOnStatusPage": published}))
        };
        let start = |statuses: &[PgRow], data: &PgRow| postmortem_status_among(statuses, data);
        let nothing = row(json!({}));
        assert_eq!(start(&statuses, &nothing).as_deref(), Some("not-started"));
        let blank = written(" \r\n ", true);
        assert_eq!(start(&statuses, &blank).as_deref(), Some("not-started"));
        let note = written("The disk filled up", false);
        assert_eq!(start(&statuses, &note).as_deref(), Some("draft"));
        let published = written("The disk filled up", true);
        assert_eq!(start(&statuses, &published).as_deref(), Some("completed"));
        // A project with no draft or completed status starts it not started.
        let unflagged = &statuses[..2];
        assert_eq!(start(unflagged, &note).as_deref(), Some("not-started"));
        assert_eq!(start(unflagged, &published).as_deref(), Some("not-started"));
        assert_eq!(start(&[], &nothing), None);
    }

    #[test]
    fn a_timeline_row_starts_when_its_create_says_or_now() {
        assert_eq!(
            timeline_starts_at(Some(&json!("2026-03-01T10:00:00+02:00"))),
            json!("2026-03-01T08:00:00.000Z")
        );
        // A moment that can't be read is kept, for the write to refuse.
        assert_eq!(timeline_starts_at(Some(&json!("soon"))), json!("soon"));
        for unsaid in [None, Some(&json!("")), Some(&Value::Null)] {
            let now = timeline_starts_at(unsaid);
            let now = now.as_str().map(DateTime::parse_from_rfc3339);
            assert!(matches!(now, Some(Ok(_))));
        }
    }

    #[test]
    fn the_first_flagged_row_is_the_highest_up_the_list() {
        let rows = [
            (Some(2), "b", true),
            (None, "a", true),
            (Some(1), "z", true),
            (Some(1), "y", true),
            (Some(0), "w", false),
        ];
        let place = |row: &(Option<i32>, &str, bool)| (row.0, row.1.to_string());
        let first = first_flagged(&rows, |row| row.2, place);
        assert_eq!(first.map(|row| row.1), Some("y"));
        let unplaced = first_flagged(&rows[1..2], |row| row.2, place);
        assert_eq!(unplaced.map(|row| row.1), Some("a"));
        assert_eq!(first_flagged(&rows[4..], |row| row.2, place), None);
    }

    #[test]
    fn ids_and_places_are_read_as_node_reads_them() {
        assert_eq!(id_text(&Value::Null), "");
        assert_eq!(
            id_text(&json!({"_type": "ObjectID", "value": "abc"})),
            "abc"
        );
        assert_eq!(id_text(&json!({"_type": "ObjectID"})), "");
        assert_eq!(id_text(&json!("abc")), "abc");
        assert_eq!(id_text(&json!(5)), "5");
        assert_eq!(id_text(&json!({"_id": "abc"})), "[object Object]");
        assert_eq!(list_order(&json!(3)), Some(3));
        assert_eq!(list_order(&json!("3")), None);
        assert_eq!(list_order(&json!(1_i64 << 40)), None);
        let named = row(json!({"name": "Acknowledged", "order": 3}));
        let to = move_state("a", Some(&named));
        assert_eq!(
            (to.id.as_str(), to.name.as_str(), to.order),
            ("a", "Acknowledged", Some(3))
        );
        let unread = move_state("b", None);
        assert_eq!((unread.name.as_str(), unread.order), ("", None));
    }

    #[test]
    fn a_synthetic_monitors_screenshots_are_left_out_of_a_state_change_log() {
        let mut deep = json!({"syntheticMonitorResponse": [{"screenshots": {"a": "png"}}]});
        for _ in 0..SCREENSHOTS_MAX_DEPTH {
            deep = json!([deep]);
        }
        let mut data = row(json!({"log": {
            "responses": [{"syntheticMonitorResponse": [
                {"screenshots": {"a": "png"}, "logs": "ok"},
                {"screenshots": {}},
                "not a run",
            ]}],
            "customCodeMonitorResponse": {"screenshots": {"b": "png"}},
            "deep": deep.clone(),
        }}));
        leave_out_screenshots(&mut data, "log");
        assert_eq!(
            data["log"],
            json!({
                "responses": [{"syntheticMonitorResponse": [
                    {"logs": "ok", "areScreenshotsOmitted": true},
                    {"screenshots": {}},
                    "not a run",
                ]}],
                "customCodeMonitorResponse": {"screenshots": {"b": "png"}},
                "deep": deep,
            })
        );
        // A log with none, deeper than Node looks, or no object, is kept as it is.
        for log in [json!({"deep": deep}), json!({"runs": []}), json!("text")] {
            let mut data = row(json!({ "log": log.clone() }));
            leave_out_screenshots(&mut data, "log");
            assert_eq!(data["log"], log);
        }
        let mut data = row(json!({}));
        leave_out_screenshots(&mut data, "log");
        assert!(data.is_empty());
    }

    #[test]
    fn a_created_notification_waits_for_the_owners_unless_they_are_told() {
        let column = INCIDENT.owner_notified_column;
        for told in [json!(false), Value::Null] {
            let mut data = row(json!({ column: told }));
            hold_created_notification(&mut data, column);
            assert_eq!(data[column], json!(true));
            assert!(data["createdNotificationHeldAt"].is_string());
        }
        let mut data = row(json!({ column: true, "createdNotificationHeldAt": "then" }));
        hold_created_notification(&mut data, column);
        assert_eq!(data, row(json!({ column: true })));
    }

    #[test]
    fn a_record_joins_an_episode_through_its_members_only() {
        let member = InteractionProps::for_user("u", Some("p"));
        let mut root_in_project = InteractionProps::root();
        root_in_project.tenant_id = Some("p".to_string());
        let episode = row(json!({"incidentEpisodeId": "e"}));
        for props in [member.clone(), root_in_project] {
            let create = CreateBy::new(episode.clone(), props);
            assert_eq!(
                refuse_episode_written(&INCIDENT, &create).err(),
                refused(INCIDENT.episode_refusal)
            );
        }
        let create = CreateBy::new(row(json!({"alertEpisode": {"_id": "e"}})), member.clone());
        assert_eq!(
            refuse_episode_written(&ALERT, &create).err(),
            refused(ALERT.episode_refusal)
        );
        for (data, props) in [
            (episode, InteractionProps::root()),
            (row(json!({})), member),
        ] {
            let create = CreateBy::new(data, props);
            assert!(refuse_episode_written(&INCIDENT, &create).is_ok());
        }
    }

    #[test]
    fn a_create_is_made_in_a_project() -> TestResult {
        let named = row(json!({"projectId": "named"}));
        let create = CreateBy::new(named.clone(), InteractionProps::for_user("u", Some("p")));
        assert_eq!(project_of_create(&INCIDENT, &create)?, "p");
        let create = CreateBy::new(named.clone(), InteractionProps::root());
        assert_eq!(project_of_create(&INCIDENT, &create)?, "named");
        let create = CreateBy::new(row(json!({})), InteractionProps::root());
        assert_eq!(
            project_of_create(&INCIDENT, &create).err(),
            refused("ProjectId required to create incident.")
        );
        let create = CreateBy::new(named, InteractionProps::for_user("u", None::<String>));
        assert_eq!(
            project_of_create(&ALERT, &create).err(),
            refused("ProjectId required to create alert.")
        );
        Ok(())
    }

    #[test]
    fn an_incident_is_declared_by_hand_or_not() -> TestResult {
        assert!(!declared_by_hand(None)?);
        assert!(!declared_by_hand(Some(&Value::Null))?);
        assert!(declared_by_hand(Some(&json!(true)))?);
        assert!(!declared_by_hand(Some(&json!(false)))?);
        assert_eq!(
            declared_by_hand(Some(&json!("yes"))).err(),
            refused("declaredByHand must be true or false.")
        );
        Ok(())
    }

    #[test]
    fn a_template_fills_in_what_the_create_leaves_out() -> TestResult {
        let template = row(json!({
            "_id": "t",
            "incidentSeverityId": "sev",
            "changeMonitorStatusToId": "down",
            "title": "Database down",
            "description": 7,
            "isScopedToStatusPages": true,
            "customFields": {"region": "eu"},
            "labels": [{"_id": "l1"}, {"_id": ""}, {"name": "no id"}],
            "monitors": [{"_id": "m1"}],
            "statusPages": [],
        }));
        let mut data = row(json!({"monitors": [], "customFields": {"tier": "2"}}));
        let scoped_to_nothing = apply_template(&mut data, &template)?;
        assert!(scoped_to_nothing);
        assert_eq!(
            data,
            row(json!({
                "incidentSeverityId": "sev",
                "changeMonitorStatusToId": "down",
                "title": "Database down",
                "labels": [{"_id": "l1"}],
                "monitors": [],
                "customFields": {"region": "eu", "tier": "2"},
            }))
        );
        // What the create says itself stays; a template with nothing to give gives nothing.
        let mut data = row(json!({
            "incidentSeverity": {"_id": "own"},
            "changeMonitorStatusTo": {"_id": "up"},
            "title": "Own",
        }));
        let kept = data.clone();
        assert!(!apply_template(
            &mut data,
            &row(json!({"isScopedToStatusPages": false}))
        )?);
        assert_eq!(data, kept);
        let pages = row(json!({"statusPages": [{"_id": "sp"}], "isScopedToStatusPages": true}));
        let mut data = row(json!({}));
        assert!(!apply_template(&mut data, &pages)?);
        assert_eq!(data["statusPages"], json!([{"_id": "sp"}]));
        // A severity named twice over, differently, is refused as Node refuses it.
        let mut data = row(json!({"incidentSeverityId": "a", "incidentSeverity": {"_id": "b"}}));
        assert!(apply_template(&mut data, &template).is_err());
        Ok(())
    }

    #[test]
    fn a_templates_custom_fields_go_under_the_creates_own() {
        let template = json!({"region": "eu", "tier": "1"});
        assert_eq!(merged_custom_fields(None, None), None);
        assert_eq!(merged_custom_fields(Some(&json!({})), None), None);
        assert_eq!(merged_custom_fields(Some(&json!("eu")), None), None);
        assert_eq!(
            merged_custom_fields(Some(&template), None),
            Some(template.clone())
        );
        assert_eq!(
            merged_custom_fields(Some(&template), Some(&Value::Null)),
            Some(template.clone())
        );
        assert_eq!(
            merged_custom_fields(Some(&template), Some(&json!({"tier": "2"}))),
            Some(json!({"region": "eu", "tier": "2"}))
        );
        assert_eq!(
            merged_custom_fields(Some(&template), Some(&json!([1]))),
            None
        );
    }

    #[test]
    fn an_incident_is_scoped_to_each_status_page_it_names_once() {
        let mut data = row(json!({
            "statusPages": [
                "SP1",
                {"_id": " sp1 "},
                {"id": "sp2"},
                {"_type": "ObjectID", "value": "SP3"},
                {"_id": null, "id": "sp4"},
                {"_type": "ObjectID", "value": ""},
                {"_id": {"_type": "ObjectID", "value": "sp5"}},
                {"_id": 6},
                "",
                " ",
                null,
                0,
                ["sp7"],
            ],
            "statusPagesNotifiedOnCreation": ["sp1"],
        }));
        scope_to_status_pages(&mut data, false, false);
        assert_eq!(
            data,
            row(json!({
                "statusPages": [
                    {"_id": "sp1"}, {"_id": "sp2"}, {"_id": "sp3"}, {"_id": "sp4"},
                    {"_id": "sp5"}, {"_id": "sp7"},
                ],
                "isScopedToStatusPages": true,
            }))
        );
        let mut data =
            row(json!({"statusPages": {"_id": "SP"}, "statusPagesNotifiedOnCreation": []}));
        scope_to_status_pages(&mut data, true, false);
        assert_eq!(data["statusPages"], json!([{"_id": "sp"}]));
        assert_eq!(data["statusPagesNotifiedOnCreation"], json!([]));
        for (pages, scoped_to_nothing, scoped) in [
            (json!(null), false, false),
            (json!([]), true, true),
            (json!(["[object Object]"]), false, false),
        ] {
            let mut data = row(json!({ "statusPages": pages }));
            scope_to_status_pages(&mut data, true, scoped_to_nothing);
            assert_eq!(data["isScopedToStatusPages"], json!(scoped));
        }
        let mut data = row(json!({}));
        scope_to_status_pages(&mut data, true, false);
        assert_eq!(data, row(json!({"isScopedToStatusPages": false})));
    }

    #[test]
    fn on_call_policies_are_counted_once_each() {
        assert_eq!(count_on_call_policies(None), 0);
        assert_eq!(count_on_call_policies(Some(&json!({"_id": "p"}))), 0);
        let policies = json!([
            "P1",
            " p1 ",
            {"_id": "p2"},
            {"id": "P2"},
            {"value": "p3", "_type": "ObjectID"},
            {"_id": null, "id": "p4"},
            {"_id": {"_type": "ObjectID", "value": "p5"}},
            {"value": "ignored", "_id": "p6"},
            {"_id": 7},
            {},
            "",
            8,
        ]);
        assert_eq!(count_on_call_policies(Some(&policies)), 6);
    }

    #[test]
    fn status_page_subscribers_are_told_as_the_switch_says() {
        let skipped = "Skipped for this test.";
        let decide = |data: Value| {
            let mut data = row(data);
            decide_subscribers(&mut data, "notify", "status", skipped);
            data
        };
        assert_eq!(
            decide(json!({"notify": false})),
            row(
                json!({"notify": false, "status": "Skipped", "subscriberNotificationStatusMessage": skipped})
            )
        );
        assert_eq!(
            decide(json!({"notify": true})),
            row(json!({"notify": true, "status": "Pending"}))
        );
        assert_eq!(
            decide(json!({"notify": "yes"})),
            row(json!({"notify": "yes"}))
        );
    }

    #[test]
    fn a_write_with_an_api_key_by_no_person_is_made_for_the_key() {
        let mut by = InteractionProps::for_user("u", Some("p"));
        by.api_key_id = Some("k".to_string());
        let mut props = InteractionProps::root();
        written_by_api_key(&mut props, &by);
        assert_eq!(props, InteractionProps::root());
        by.user_id = None;
        for (name, named) in [
            (None, "API key"),
            (Some(" \t"), "API key"),
            (Some(" CI "), "CI"),
        ] {
            by.api_key_name = name.map(str::to_string);
            let mut props = InteractionProps::root();
            written_by_api_key(&mut props, &by);
            assert_eq!(props.api_key_id.as_deref(), Some("k"));
            assert_eq!(props.api_key_name.as_deref(), Some(named));
        }
        by.api_key_name = Some("k".repeat(150));
        let mut props = InteractionProps::root();
        written_by_api_key(&mut props, &by);
        assert_eq!(props.api_key_name.map(|name| name.len()), Some(100));
    }

    #[test]
    fn a_state_change_follows_on_for_whoever_made_it() {
        let mut by = InteractionProps::for_user("u", Some("p"));
        by.api_key_id = Some("k".to_string());
        by.api_key_name = Some("CI".to_string());
        by.mcp_oauth_grant_id = Some("g".to_string());
        by.mcp_client_name = Some("Agent".to_string());
        by.workflow_id = Some("w".to_string());
        by.workflow_name = Some("Flow".to_string());
        let props = follow_on_props(&by);
        assert!(props.is_root);
        assert_eq!(props.tenant_id, None);
        assert_eq!(props.user_id.as_deref(), Some("u"));
        assert_eq!(props.user_type, by.user_type);
        assert_eq!(props.api_key_id.as_deref(), Some("k"));
        assert_eq!(props.api_key_name.as_deref(), Some("CI"));
        assert_eq!(props.mcp_oauth_grant_id.as_deref(), Some("g"));
        assert_eq!(props.mcp_client_name.as_deref(), Some("Agent"));
        assert_eq!(props.workflow_id.as_deref(), Some("w"));
        assert_eq!(props.workflow_name.as_deref(), Some("Flow"));
    }

    #[test]
    fn owners_are_named_once_each() {
        let ids = json!(["a", {"_type": "ObjectID", "value": "b"}, "a", "", null, "A"]);
        assert_eq!(unique_ids(Some(&ids)), ["a", "b", "A"]);
        assert!(unique_ids(Some(&json!("a"))).is_empty());
        assert!(unique_ids(None).is_empty());
    }

    #[test]
    fn the_first_state_row_carries_what_the_record_was_created_with() {
        let incident = row(json!({
            "_id": "i",
            "projectId": "p",
            "currentIncidentStateId": "s",
            "declaredAt": "2026-12-01T10:00:00.000Z",
            "createdStateLog": {"reason": "down"},
            "rootCause": "",
        }));
        assert_eq!(
            first_state_row(Record::Incident, &incident, true),
            row(json!({
                "incidentId": "i",
                "incidentStateId": "s",
                "projectId": "p",
                "isOwnerNotified": true,
                "shouldStatusPageSubscribersBeNotified": true,
                "subscriberNotificationStatus": "Success",
                "startsAt": "2026-12-01T10:00:00.000Z",
                "stateChangeLog": {"reason": "down"},
            }))
        );
        let mut quiet = incident.clone();
        quiet.insert(NOTIFIES_SUBSCRIBERS_ON_CREATE.to_string(), json!(false));
        quiet.insert("rootCause".to_string(), json!("Disk full"));
        let later = first_state_row(Record::Incident, &quiet, false);
        assert_eq!(later["shouldStatusPageSubscribersBeNotified"], json!(false));
        assert_eq!(later["subscriberNotificationStatus"], json!("Pending"));
        assert_eq!(later["rootCause"], json!("Disk full"));
        assert!(!later.contains_key("startsAt"));
        let alert = row(json!({"_id": "a", "projectId": "p", "currentAlertStateId": "s"}));
        assert_eq!(
            first_state_row(Record::Alert, &alert, true),
            row(json!({
                "alertId": "a",
                "alertStateId": "s",
                "projectId": "p",
                "isOwnerNotified": true,
            }))
        );
    }

    #[test]
    fn a_number_is_written_as_counted_and_with_its_prefix() {
        let mut data = row(json!({}));
        write_number(&mut data, &INCIDENT, 41, Some("INC-"));
        write_number(&mut data, &ALERT, 7, None);
        assert_eq!(
            data,
            row(json!({
                "incidentNumber": 41,
                "incidentNumberWithPrefix": "INC-41",
                "alertNumber": 7,
                "alertNumberWithPrefix": "#7",
            }))
        );
        assert_eq!(
            Some(no_next_number("alertCounter", "p")),
            refused("OneUptime could not read the next number (alertCounter) of project p, so none was taken. Try again.")
        );
    }

    #[tokio::test]
    async fn a_number_is_taken_only_from_a_project_postgresql_finds() -> TestResult {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let gone = "c0c0c0c0-9999-4999-8999-999999999999";
        assert_eq!(
            take_next_number(Some(&pool), &ALERT, gone).await.err(),
            Some(no_next_number("alertCounter", gone))
        );
        // An id PostgreSQL can't read is refused as its refusals are told.
        let unreadable = take_next_number(Some(&pool), &INCIDENT, "not-a-project").await;
        assert!(matches!(unreadable, Err(DbError::BadData(_))));
        Ok(())
    }

    #[test]
    fn a_step_that_fails_is_logged_and_gone_on_from() {
        assert_eq!(or_logged(Err::<i32, _>("it broke"), 7, "A step failed"), 7);
        assert_eq!(or_logged(Ok::<_, String>(3), 7, "A step failed"), 3);
    }

    #[test]
    fn incident_status_page_scope_update_helpers_preserve_hidden_and_detect_added() -> TestResult {
        let readable: HashSet<String> = ["sp1".to_string()].into_iter().collect();
        let same_hidden = vec![
            vec!["sp1".to_string(), "sp2".to_string()],
            vec!["sp2".to_string()],
        ];
        assert_eq!(
            resolve_hidden_status_pages(&same_hidden, &readable)?,
            vec!["sp2".to_string()]
        );

        let diff_hidden = vec![
            vec!["sp1".to_string(), "sp2".to_string()],
            vec!["sp1".to_string(), "sp3".to_string()],
        ];
        assert_eq!(
            resolve_hidden_status_pages(&diff_hidden, &readable).err(),
            refused(DIFFERENT_HIDDEN_STATUS_PAGES_MESSAGE)
        );

        assert_eq!(
            added_status_page_ids(
                &[vec!["sp1".to_string(), "sp2".to_string()]],
                &["sp2".to_string(), "sp3".to_string()]
            ),
            vec!["sp3".to_string()]
        );
        assert!(added_status_page_ids(
            &[vec!["sp1".to_string(), "sp2".to_string()]],
            &["sp2".to_string()]
        )
        .is_empty());
        Ok(())
    }
}
