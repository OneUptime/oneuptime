//! State-change follow-ups, the lock a state change holds, `miscDataProps`
//! notes/root-cause side effects, linked-alert synchronization (`IncidentAlertHooks`),
//! episode state cascading, recurring maintenance template scheduling
//! (`ScheduledMaintenanceTemplateHooks`), and reminder rule hooks (`#14418`, `#14419`, `#14420`).

use super::incident_roles::INCIDENT_ROLES;
use super::public_notes::{post_note_of_change, refuse_note_on_private_record};
pub(super) use super::records::add_owners;
use super::role_feed_text::RoleCause;
use super::roles::IncidentRole;
pub(super) use super::{
    columns, id_of, moment_of, now_text, object, project_of, refuse, table, IncidentsHookDeps,
};
pub(super) use crate::maintenance_phase::EventPhase;
pub(super) use crate::maintenance_schedule::{
    parse_timezone, MaintenanceTemplateSchedule, RecurringInterval,
};
pub(super) use crate::monitor_pause::{
    is_event_holding, pause_monitors_on_maintenance_start, release_monitors_on_incident_resolve,
    release_monitors_on_maintenance_end,
};
use crate::pg::pg_err;
use crate::postmortem_drafts::want_draft;
pub(super) use crate::record_locks::{LockName, LockTimes, RecordLock};
pub(super) use crate::rules::{
    load_maintenance_states, load_state_definitions, on_incident_state_changed_sla,
    stop_or_restart_reminders, try_stop_or_restart_reminders, ReminderRecordKind,
};
pub(super) use crate::state::{
    is_acknowledged_among, is_resolved_among, DomainError, StateDefinition, StateTimelineRecordKind,
};
pub(super) use crate::state_timeline::{side_effect_models, StateTransitionSideEffects};
pub(super) use async_trait::async_trait;
pub(super) use chrono::{DateTime, Utc};
pub(super) use ou_ai::investigation_grading::{start_grading_on_resolve, GradedSubject};
pub(super) use ou_ai::ProjectLlm;
pub(super) use ou_db_pg::workspace_messaging::{WorkspaceEventType, WorkspaceRecord};
pub(super) use ou_db_pg::PgService;
pub(super) use ou_db_pg::{
    CarryForward, CreateBy, DbError, DeleteBy, HookContext, HookRegistryError, InteractionProps,
    ModelHooks, OnCreate, OnDelete, OnUpdate, PgHookRegistry, PgRow, StepsLeft, UpdateBy,
};
pub(super) use ou_model_hooks::entry_words::{
    alert_link_changed, declared_from_alerts, incident_link_changed, linked_mention, with_number,
    Mention,
};
pub(super) use ou_model_hooks::feed::{GRAY_500, YELLOW_500};
pub(super) use ou_model_hooks::incident_feed::FeedApiKeyActor;
pub(super) use ou_model_hooks::owner_picks::{check_owners_picked_on_create, OwnerPicks};
pub(super) use ou_model_hooks::record_entries::{display_number, RecordEntry, RecordFeeds};
pub(super) use ou_model_hooks::report_schedule::{creator_timezone, to_timezone, DEFAULT_TIMEZONE};
pub(super) use serde_json::{json, Map, Value};
pub(super) use sqlx::PgPool;
pub(super) use std::collections::HashSet;
pub(super) use std::sync::Arc;
use std::time::Duration;
pub(super) use uuid::Uuid;

mod episode_members;
mod following;
mod linked_alerts;
mod model_hooks;
mod reminder_rules;
mod unsaved;

pub(crate) use episode_members::{take_members_along, EpisodeMove, MembersAlong};
pub(crate) use following::{follow_incident, go_on_with_those_along};
use linked_alerts::resolve_incidents_of;
pub(crate) use linked_alerts::{follow_as_linked, takes_alerts_along};
pub(crate) use model_hooks::*;
use reminder_rules::ReminderRuleHooks;
pub(crate) use unsaved::{Part, Unsaved};

/// Registers `IncidentAlertHooks`, `ScheduledMaintenanceTemplateHooks`, and the three
/// `*ReminderRule` hooks into `registry` via `register_additional`.
pub(super) fn register(
    registry: &mut PgHookRegistry,
    deps: &IncidentsHookDeps,
) -> Result<(), HookRegistryError> {
    registry.register_additional(
        "IncidentAlert",
        Arc::new(IncidentAlertHooks {
            postgres: deps.postgres.clone(),
            feeds: deps.feeds(),
        }),
    )?;
    registry.register_additional(
        "ScheduledMaintenanceTemplate",
        Arc::new(ScheduledMaintenanceTemplateHooks {
            postgres: deps.postgres.clone(),
        }),
    )?;
    for (table_name, kind) in [
        ("IncidentReminderRule", ReminderRecordKind::Incident),
        ("AlertReminderRule", ReminderRecordKind::Alert),
        (
            "ScheduledMaintenanceReminderRule",
            ReminderRecordKind::ScheduledMaintenance,
        ),
    ] {
        registry.register_additional(table_name, Arc::new(ReminderRuleHooks(kind)))?;
    }
    Ok(())
}

// ============================================================================
// The lock a change of a record's state holds (Node's `StateChangeLock`)
// ============================================================================

/// How long a state change waits for another server's, and lasts once that server died:
/// `Semaphore.lock`'s own times, which Node's `StateChangeLock` takes.
const STATE_CHANGE_LOCK: LockTimes = LockTimes {
    lasts: Duration::from_secs(5),
    wait: Duration::from_secs(10),
};

/// The lock a change of a record's state holds from before it reads the record's timeline until
/// the record is in its new state, so two changes never close the same row.
#[derive(Debug)]
pub(crate) struct TimelineStateLock(RecordLock);

impl TimelineStateLock {
    /// Waits for the lock of `record_id` in `timeline_table`: `mutex:<table>.create-<id>`, the one
    /// Node's servers take, so the two wait for each other while an installation is upgraded.
    pub(crate) async fn acquire(timeline_table: &str, record_id: &str) -> Self {
        let name = LockName::new(
            format!("{timeline_table}.create"),
            record_id.to_ascii_lowercase(),
        );
        Self(RecordLock::take(name, STATE_CHANGE_LOCK).await)
    }

    /// Lets go of it, before what follows on the change.
    pub(crate) async fn release(self) {
        self.0.release().await;
    }
}

// ============================================================================
// State-Change `miscDataProps` Side Effects (`privateNote`, `publicNote`, `writtenRootCause`)
// ============================================================================

/// Reads and permission-checks `privateNote`, `publicNote`, and `writtenRootCause` from
/// `create_by.misc_data_props` BEFORE acquiring locks or inserting the timeline row.
pub(crate) async fn extract_and_check_state_change_side_effects(
    ctx: HookContext<'_>,
    record_kind: StateTimelineRecordKind,
    project_id: &str,
    record_id: &str,
    misc: &Map<String, Value>,
    props: &InteractionProps,
) -> Result<StateTransitionSideEffects, DbError> {
    let read_non_empty = |key: &str| -> Option<String> {
        misc.get(key)
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(str::to_string)
    };
    let legacy_internal_note = if record_kind == StateTimelineRecordKind::Alert {
        read_non_empty("internalNote")
    } else {
        None
    };
    let effects = StateTransitionSideEffects {
        private_note: read_non_empty("privateNote"),
        legacy_internal_note,
        public_note: read_non_empty("publicNote"),
        written_root_cause: read_non_empty("writtenRootCause"),
    };
    if effects.has_private_note()
        || effects.public_note.is_some()
        || effects.written_root_cause.is_some()
    {
        check_state_change_side_effect_permissions(
            ctx,
            record_kind,
            project_id,
            record_id,
            &effects,
            props,
        )
        .await?;
    }
    refuse_note_on_private_record(ctx, record_kind, record_id, &effects).await?;
    Ok(effects)
}

/// Checks store-level create/update permissions (including table-wide blocks, labelled blocks,
/// label-scoped grants, owned-scoped grants, private-record visibility, and column update
/// permissions) for every note or root cause sent with a state change BEFORE the timeline row is
/// written, so an unauthorized side effect refuses the whole state change (#21653).
async fn check_state_change_side_effect_permissions(
    ctx: HookContext<'_>,
    record_kind: StateTimelineRecordKind,
    project_id: &str,
    record_id: &str,
    effects: &StateTransitionSideEffects,
    props: &InteractionProps,
) -> Result<(), DbError> {
    if props.is_root || props.is_master_admin {
        return Ok(());
    }
    let mut caller = props.clone();
    if caller.tenant_id.is_none() && !project_id.is_empty() {
        caller.tenant_id = Some(project_id.to_string());
    }
    let models = side_effect_models(record_kind);

    if let Some(note) = effects.private_notes().first().copied() {
        check_note_create_permission(
            ctx,
            models.internal_note_table,
            models.record_column,
            project_id,
            record_id,
            note,
            &caller,
            "You do not have permission to add an internal note with this state change.",
        )
        .await?;
    }

    if let (Some(public_table), Some(note)) = (models.public_note_table, &effects.public_note) {
        check_note_create_permission(
            ctx,
            public_table,
            models.record_column,
            project_id,
            record_id,
            note,
            &caller,
            "You do not have permission to add a public note with this state change.",
        )
        .await?;
    }

    if let (Some(parent_table_name), Some(root_cause)) =
        (models.root_cause_table, &effects.written_root_cause)
    {
        const REFUSAL: &str =
            "You do not have permission to update the root cause with this state change.";
        let parent_tbl = table(parent_table_name)?;
        let query = object([("_id", json!(record_id))]);
        let data = object([("rootCause", json!(root_cause))]);
        match ctx
            .service
            .rbac()
            .check_update_permission(parent_tbl, &query, &data, &caller)
        {
            Ok(_) => {}
            Err(DbError::NotAuthorized(_)) => return Err(DbError::NotAuthorized(REFUSAL.into())),
            Err(DbError::BadData(ref msg)) if msg.contains("rootCause") => {
                return Err(DbError::NotAuthorized(REFUSAL.into()));
            }
            Err(err) => return Err(err),
        }
        if let Ok(record_uuid) = Uuid::parse_str(record_id) {
            let select = object([("_id", json!(true))]);
            let updatable = match ctx
                .service
                .find_one_updatable_by_id(parent_tbl, record_uuid, &select, &caller)
                .await
            {
                Ok(row) => row,
                Err(DbError::NotAuthorized(_)) => {
                    return Err(DbError::NotAuthorized(REFUSAL.into()));
                }
                Err(err) => return Err(err),
            };
            if updatable.is_none()
                && ctx
                    .service
                    .find_one_by_id(
                        parent_tbl,
                        record_uuid,
                        Some(&select),
                        &InteractionProps::root(),
                    )
                    .await?
                    .is_some()
            {
                return Err(DbError::NotAuthorized(REFUSAL.into()));
            }
        }
    }

    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn check_note_create_permission(
    ctx: HookContext<'_>,
    note_table_name: &str,
    record_column: &str,
    project_id: &str,
    record_id: &str,
    note: &str,
    caller: &InteractionProps,
    refusal: &str,
) -> Result<(), DbError> {
    let note_tbl = table(note_table_name)?;
    let row = object([
        ("projectId", json!(project_id)),
        (record_column, json!(record_id)),
        ("note", json!(note)),
        ("postedAt", json!(now_text())),
    ]);
    match ctx
        .service
        .rbac()
        .check_create_permission(note_tbl, &row, caller, Vec::new())
    {
        Ok(_) => {}
        Err(DbError::NotAuthorized(_)) => return Err(DbError::NotAuthorized(refusal.to_string())),
        Err(err) => return Err(err),
    }
    match ctx
        .service
        .check_create_scope_of(note_tbl, &row, caller, None)
        .await
    {
        Ok(()) => Ok(()),
        Err(DbError::NotAuthorized(_)) => Err(DbError::NotAuthorized(refusal.to_string())),
        Err(err) => Err(err),
    }
}

/// A state change that was saved, with what was asked for besides.
#[derive(Clone, Copy)]
pub(crate) struct SavedStateChange<'a> {
    pub(crate) kind: StateTimelineRecordKind,
    pub(crate) project_id: &'a str,
    pub(crate) record_id: &'a str,
    /// The state the record moved to.
    pub(crate) state_id: &'a str,
    /// The change's row, and the create that wrote it.
    pub(crate) row: &'a PgRow,
    pub(crate) create_by: &'a CreateBy,
    pub(crate) effects: &'a StateTransitionSideEffects,
}

/// Applies validated `privateNote`, `publicNote`, and `writtenRootCause` side effects
/// through `ctx.service` as whoever made the change, so public note approval policies,
/// feed items, and subscriber notifications all execute cleanly. Answers what of them could not be
/// saved: the investigation of a record the change resolves is graded against its root cause only
/// when that was, and the change's own answer names the rest.
pub(crate) async fn apply_state_change_side_effects(
    ctx: HookContext<'_>,
    change: SavedStateChange<'_>,
) -> Unsaved {
    let SavedStateChange {
        kind: record_kind,
        project_id,
        record_id,
        row,
        create_by,
        effects,
        ..
    } = change;
    let caller_props = &create_by.props;
    let mut unsaved = Unsaved::default();
    if project_id.is_empty() || record_id.is_empty() {
        return unsaved;
    }
    let posted_at = row
        .get("startsAt")
        .filter(|v| !v.is_null())
        .cloned()
        .unwrap_or_else(|| json!(now_text()));

    // 1. Written root cause on parent record (Incident, Alert, IncidentEpisode, AlertEpisode).
    if let Some(root_cause) = &effects.written_root_cause {
        let saved = save_root_cause(ctx, &change, root_cause).await;
        if let Err(error) = &saved {
            tracing::error!(record_id, project_id, %error, "Failed saving writtenRootCause side effect after state change");
        }
        unsaved.note(Part::RootCause, saved);
    }

    // 2. Public note posted as the caller so approval policies and subscriber notifications apply.
    let posted = post_note_of_change(ctx, &change, posted_at.clone()).await;
    unsaved.note(Part::PublicNote, posted);

    // 3. Private / internal notes posted as the caller (for alerts, both legacy `internalNote`
    // and `privateNote` when both are sent, matching Node's `AlertStateTimelineService`).
    let private_notes = effects.private_notes();
    if !private_notes.is_empty() {
        let (notes, record_column) = match record_kind {
            StateTimelineRecordKind::Incident => ("IncidentInternalNote", "incidentId"),
            StateTimelineRecordKind::Alert => ("AlertInternalNote", "alertId"),
            StateTimelineRecordKind::IncidentEpisode => {
                ("IncidentEpisodeInternalNote", "incidentEpisodeId")
            }
            StateTimelineRecordKind::AlertEpisode => ("AlertEpisodeInternalNote", "alertEpisodeId"),
            StateTimelineRecordKind::ScheduledMaintenance => {
                ("ScheduledMaintenanceInternalNote", "scheduledMaintenanceId")
            }
        };
        let mut posted: Result<(), DbError> = Ok(());
        for note in private_notes {
            let row = object([
                ("projectId", json!(project_id)),
                (record_column, json!(record_id)),
                ("note", json!(note)),
                ("postedAt", posted_at.clone()),
            ]);
            let one = match table(notes) {
                Ok(table) => {
                    let posting = ctx.service.create(table, row, caller_props, Vec::new());
                    posting.await.map(|_| ())
                }
                Err(error) => Err(error),
            };
            if let Err(error) = one {
                tracing::error!(table = notes, record_id, project_id, %error, "Failed posting privateNote side effect after state change");
                if posted.is_ok() {
                    posted = Err(error);
                }
            }
        }
        unsaved.note(Part::PrivateNote, posted);
    }
    unsaved
}

/// Writes the root cause a change came with on its record, as whoever made the change. A
/// maintenance event has none.
async fn save_root_cause(
    ctx: HookContext<'_>,
    change: &SavedStateChange<'_>,
    root_cause: &str,
) -> Result<(), DbError> {
    let records = match change.kind {
        StateTimelineRecordKind::Incident => "Incident",
        StateTimelineRecordKind::Alert => "Alert",
        StateTimelineRecordKind::IncidentEpisode => "IncidentEpisode",
        StateTimelineRecordKind::AlertEpisode => "AlertEpisode",
        StateTimelineRecordKind::ScheduledMaintenance => return Ok(()),
    };
    let id = Uuid::parse_str(change.record_id)
        .map_err(|_| DbError::BadData("The record of the change has no valid ID.".to_string()))?;
    let written = object([("rootCause", json!(root_cause))]);
    let by = &change.create_by.props;
    let updating = ctx
        .service
        .update_one_by_id(table(records)?, id, written, None, by);
    match updating.await? {
        // Its writer may edit only records of their own, or of some labels, and not this one.
        0 => refuse("You may not edit its root cause."),
        _ => Ok(()),
    }
}

/// What grading OneUptime AI's investigation of a record that a change resolves needs
/// (`InvestigationGrader.gradeInvestigationOnResolve`, which Node's state timelines start).
#[derive(Debug, Default)]
pub(crate) struct ResolveGrading {
    /// The project's AI service, once the server handed it over.
    pub(crate) project_llm: Option<Arc<dyn ProjectLlm>>,
    /// The state the record was in before this change.
    pub(crate) state_before: Option<String>,
    /// The root cause written with the change, when it was saved.
    pub(crate) written_root_cause: Option<String>,
}

impl ResolveGrading {
    /// Whether the change resolves the record: from a state that is not resolved, or from none,
    /// into one that is. Moving on from one resolved state to another is no new resolve.
    fn is_resolving(&self, states: &[StateDefinition], is_resolved: bool) -> bool {
        let was_resolved = self
            .state_before
            .as_deref()
            .is_some_and(|before| is_resolved_among(states, before));
        is_resolved && !was_resolved
    }

    /// Starts the grade, off the change, when it resolves the record.
    fn start_if_resolving(
        &self,
        pool: &PgPool,
        states: &[StateDefinition],
        project_id: Uuid,
        subject: GradedSubject,
        is_resolved: bool,
    ) {
        if !self.is_resolving(states, is_resolved) {
            return;
        }
        if let Some(llm) = self.project_llm.clone() {
            start_grading_on_resolve(
                pool.clone(),
                llm,
                project_id,
                subject,
                self.written_root_cause.clone(),
            );
        }
    }
}

// ============================================================================
// Incident, Alert, Episode, and Maintenance State Change Follow-Ups (`#14418` F1-F3)
// ============================================================================

/// Context for [`run_incident_state_change_follow_ups`].
pub(crate) struct IncidentStateFollowUp<'a> {
    pub(crate) project_id: Uuid,
    pub(crate) incident_id: Uuid,
    pub(crate) new_state_id: Uuid,
    pub(crate) starts_at: DateTime<Utc>,
    pub(crate) had_before: bool,
    /// Who changed the state, when a member did.
    pub(crate) changed_by_user_id: Option<Uuid>,
    /// The monitor whose own check changed the state, when that check decides its status.
    pub(crate) checked_monitor: Option<Uuid>,
    pub(crate) grading: &'a ResolveGrading,
    /// Where a step that fails is noted.
    pub(crate) left: &'a StepsLeft,
}

/// How far along the state is that an incident moved into.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct IncidentStage {
    /// Resolved counts too.
    pub(crate) is_acknowledged: bool,
    pub(crate) is_resolved: bool,
}

/// Runs all post-lock follow-ups when an `Incident`'s current state changes:
/// 1. Auto-assigns Incident Commander (primary `IncidentRole`) to the acting user if none set.
/// 2. Marks open `IncidentSla` records responded and/or resolved.
/// 3. Releases held monitors (`holdsMonitors`, pause flag, operational status) on resolve.
/// 4. Stops its reminders, or starts them again.
///
/// Its linked alerts follow it once its own move is told of ([`follow_incident`]). A step that
/// fails keeps no other from being done.
pub(crate) async fn run_incident_state_change_follow_ups(
    ctx: HookContext<'_>,
    pool: &PgPool,
    follow_up: IncidentStateFollowUp<'_>,
) -> IncidentStage {
    let IncidentStateFollowUp {
        project_id,
        incident_id,
        new_state_id,
        starts_at,
        had_before,
        changed_by_user_id,
        checked_monitor,
        grading,
        left,
    } = follow_up;
    let failed = |what: &str, error: &DomainError| {
        left.leave_unless_refused(error);
        tracing::error!(%project_id, %incident_id, %error, "Failed {what} of an incident whose state changed");
    };
    let states = match load_state_definitions(pool, "IncidentState", project_id).await {
        Ok(states) => states,
        Err(error) => {
            failed("to read the states", &error);
            return IncidentStage::default();
        }
    };
    let state_str = new_state_id.to_string();
    let is_resolved = is_resolved_among(&states, &state_str);

    // 1. Auto-assign Incident Commander (primary IncidentRole) when a person moves the state.
    let state_name = states
        .iter()
        .find(|state| state.id.eq_ignore_ascii_case(&state_str))
        .map(|state| state.name.as_str())
        .unwrap_or_default();
    if had_before {
        if let Some(user_id) = changed_by_user_id {
            let assigned = auto_assign_incident_commander(
                ctx,
                pool,
                project_id,
                incident_id,
                user_id,
                state_name,
            );
            if let Err(error) = assigned.await {
                failed("to assign the commander", &error.into());
            }
        }
    }

    // 2. Mark open IncidentSla records responded / resolved.
    let sla = on_incident_state_changed_sla(pool, project_id, incident_id, new_state_id, starts_at);
    if let Err(error) = sla.await {
        failed("to bring forward the SLA", &error);
    }

    // 3. Release monitors held by this incident when transitioning to a resolved state.
    if is_resolved {
        let released = release_monitors_on_incident_resolve(
            ctx.service,
            pool,
            project_id,
            incident_id,
            starts_at,
            checked_monitor,
        );
        if let Err(error) = released.await {
            failed("to release the monitors", &error);
        }
        // Its postmortem is drafted by itself, when the project wants one.
        let wanted = want_draft(pool, project_id, incident_id).await;
        if let Err(error) = wanted.map_err(pg_err("postmortem drafts")) {
            failed("to ask for the postmortem draft", &error);
        }
    }
    // OneUptime AI's investigation of it is graded against the root cause people wrote.
    grading.start_if_resolving(
        pool,
        &states,
        project_id,
        GradedSubject::Incident(incident_id),
        is_resolved,
    );

    // 4. Its reminders stop, or start again.
    let record = (project_id, incident_id);
    let reminders = try_stop_or_restart_reminders(pool, ReminderRecordKind::Incident, record);
    if let Err(error) = reminders.await {
        failed("to stop or restart the reminders", &error);
    }
    IncidentStage {
        is_acknowledged: is_acknowledged_among(&states, &state_str),
        is_resolved,
    }
}

/// Whether `incident_id` is currently in a resolved state (`IncidentService.isIncidentResolved`).
async fn is_incident_resolved(pool: &PgPool, project_id: Uuid, incident_id: Uuid) -> bool {
    let current_state: Option<Option<Uuid>> = match sqlx::query_scalar(
        r#"SELECT "currentIncidentStateId" FROM "Incident"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(incident_id)
    .fetch_optional(pool)
    .await
    {
        Ok(state) => state,
        Err(err) => {
            tracing::error!(
                project_id = %project_id,
                incident_id = %incident_id,
                error = %err,
                "Failed reading currentIncidentStateId for resolved check"
            );
            return false;
        }
    };
    let Some(state_id) = current_state.flatten() else {
        return false;
    };
    match load_state_definitions(pool, "IncidentState", project_id).await {
        Ok(states) => is_resolved_among(&states, &state_id.to_string()),
        Err(err) => {
            tracing::error!(
                project_id = %project_id,
                incident_id = %incident_id,
                error = %err,
                "Failed reading IncidentState definitions for resolved check"
            );
            false
        }
    }
}

/// Runs all post-lock follow-ups when an `Alert`'s current state changes:
/// 1. When it is resolved now and was not before, resolves the incidents it was the last
///    unresolved alert of, where the project wants that.
/// 2. Stops its reminders, or starts them again.
///
/// A step that fails is `left`, and keeps no other from being done.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn run_alert_state_change_follow_ups(
    ctx: HookContext<'_>,
    pool: &PgPool,
    project_id: Uuid,
    alert_id: Uuid,
    new_state_id: Uuid,
    grading: &ResolveGrading,
    defer_state_change_feed: bool,
    left: &StepsLeft,
) {
    let failed = |what: &str, error: &DomainError| {
        left.leave_unless_refused(error);
        tracing::error!(%project_id, %alert_id, %error, "Failed {what} of an alert whose state changed");
    };
    let alert_states = match load_state_definitions(pool, "AlertState", project_id).await {
        Ok(states) => states,
        Err(error) => return failed("to read the states", &error),
    };

    let is_resolved = is_resolved_among(&alert_states, &new_state_id.to_string());
    if grading.is_resolving(&alert_states, is_resolved) {
        let alert = (project_id, alert_id);
        let resolved = resolve_incidents_of(
            ctx,
            pool,
            &alert_states,
            alert,
            defer_state_change_feed,
            left,
        );
        if let Err(error) = resolved.await {
            failed("to resolve the incidents", &error.into());
        }
    }
    // OneUptime AI's investigation of it is graded against the root cause people wrote, as an
    // incident's is.
    grading.start_if_resolving(
        pool,
        &alert_states,
        project_id,
        GradedSubject::Alert(alert_id),
        is_resolved,
    );

    let record = (project_id, alert_id);
    let reminders = try_stop_or_restart_reminders(pool, ReminderRecordKind::Alert, record);
    if let Err(error) = reminders.await {
        failed("to stop or restart the reminders", &error);
    }
}

/// A maintenance event's move into the state it is in now.
#[derive(Debug, Clone, Copy)]
pub(crate) struct MaintenanceMove {
    /// The event.
    pub event_id: Uuid,
    /// The state it moved into.
    pub state_id: Uuid,
    /// The state it moved from; none for its first.
    pub state_before: Option<Uuid>,
    /// The timeline entry of the move.
    pub timeline_id: Uuid,
}

/// Runs all post-lock follow-ups when a `ScheduledMaintenance` event changes its current state:
/// - Clears `nextSubscriberNotificationBeforeTheEventAt` once started (Ongoing or later). A
///   reminder that was due and is not sent stays for the job that sends them: it says so in the
///   event's feed.
/// - On its start, pauses its monitors and puts them in its `changeMonitorStatusToId`: the move
///   into Ongoing, or - from a state it was not in progress in - into one of the project's own
///   between Ongoing and Ended.
/// - On its end, gives its monitors back: the move into Ended or Completed, or - while it holds
///   them - into a state of the project's own after Ended. One moved on from Ended let go of
///   them already, and giving them back again would show one that went down since as up.
/// - Stops its reminders, or starts them again.
pub(crate) async fn run_maintenance_state_change_follow_ups(
    ctx: HookContext<'_>,
    pool: &PgPool,
    project_id: Uuid,
    moved: MaintenanceMove,
) {
    let event_id = moved.event_id;
    let states = match load_maintenance_states(pool, project_id).await {
        Ok(s) => s,
        Err(err) => {
            tracing::error!(project_id = %project_id, error = %err, "Failed loading ScheduledMaintenanceState list");
            return;
        }
    };
    let state_of = |id: Uuid| states.iter().find(|state| state.id == id);
    let Some(target) = state_of(moved.state_id) else {
        return;
    };
    let phase = EventPhase::of(&states, target);
    let is_built_in = EventPhase::by_flags(target).is_some();

    if phase != EventPhase::NotStarted {
        let cleared = sqlx::query(
            r#"UPDATE "ScheduledMaintenance"
               SET "nextSubscriberNotificationBeforeTheEventAt" = NULL,
                   "updatedAt" = NOW()
               WHERE "_id" = $1
                 AND "projectId" = $2
                 AND "nextSubscriberNotificationBeforeTheEventAt" > NOW()
                 AND "deletedAt" IS NULL"#,
        )
        .bind(event_id)
        .bind(project_id)
        .execute(pool)
        .await;
        match cleared {
            Ok(cleared) if cleared.rows_affected() == 0 => {}
            Ok(_) => {
                let columns = ["nextSubscriberNotificationBeforeTheEventAt"];
                (ctx.service)
                    .announce_update("ScheduledMaintenance", &[event_id], &columns)
                    .await;
            }
            Err(err) => tracing::error!(
                event_id = %event_id,
                error = %err,
                "Failed clearing nextSubscriberNotificationBeforeTheEventAt on maintenance start"
            ),
        }
    }

    match phase {
        EventPhase::NotStarted => {}
        EventPhase::InProgress => {
            let was_in_progress = moved
                .state_before
                .and_then(state_of)
                .is_some_and(|before| EventPhase::of(&states, before) == EventPhase::InProgress);
            if is_built_in || !was_in_progress {
                if let Err(err) =
                    pause_monitors_on_maintenance_start(ctx.service, pool, project_id, event_id)
                        .await
                {
                    tracing::error!(
                        event_id = %event_id,
                        project_id = %project_id,
                        error = %err,
                        "Failed pausing monitors on maintenance start"
                    );
                }
            }
            super::request_network_site_rollups_for_event(pool, project_id, event_id).await;
        }
        EventPhase::Over => {
            let held_until_now = if is_built_in {
                Ok(true)
            } else {
                let but = Some(moved.timeline_id);
                is_event_holding(pool, project_id, event_id, but, &states).await
            };
            let released = match held_until_now {
                Ok(true) => {
                    release_monitors_on_maintenance_end(ctx.service, pool, project_id, event_id)
                        .await
                }
                Ok(false) => Ok(()),
                Err(err) => Err(err),
            };
            if let Err(err) = released {
                tracing::error!(
                    event_id = %event_id,
                    project_id = %project_id,
                    error = %err,
                    "Failed releasing monitors on maintenance end"
                );
            }
            super::request_network_site_rollups_for_event(pool, project_id, event_id).await;
        }
    }

    let kind = ReminderRecordKind::ScheduledMaintenance;
    stop_or_restart_reminders(pool, kind, (project_id, event_id)).await;
}

async fn auto_assign_incident_commander(
    ctx: HookContext<'_>,
    pool: &PgPool,
    project_id: Uuid,
    incident_id: Uuid,
    user_id: Uuid,
    state_name: &str,
) -> Result<(), DbError> {
    let primary_role_id: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id"
           FROM "IncidentRole"
           WHERE "projectId" = $1
             AND "isPrimaryRole" = TRUE
             AND "deletedAt" IS NULL
             AND COALESCE("isArchived", FALSE) = FALSE
           LIMIT 1"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| DbError::Database(e.to_string()))?;
    let Some(primary_role_id) = primary_role_id else {
        return Ok(());
    };

    let has_commander: bool = sqlx::query_scalar(
        r#"SELECT EXISTS(
               SELECT 1 FROM "IncidentMember"
               WHERE "projectId" = $1
                 AND "incidentId" = $2
                 AND "incidentRoleId" = $3
                 AND "deletedAt" IS NULL
           )"#,
    )
    .bind(project_id)
    .bind(incident_id)
    .bind(primary_role_id)
    .fetch_one(pool)
    .await
    .map_err(|e| DbError::Database(e.to_string()))?;
    if has_commander {
        return Ok(());
    }

    // Somebody who holds a role on the incident keeps it, and is not made its commander too: a
    // Scribe who resolves it stays its Scribe. A role a policy gave them as it paged them about
    // the incident, or about an episode it is in, does not count: being paged is not taking a
    // part, so whoever acknowledges first takes command
    // (`OnCallPolicyIncidentRole.getRoleIdsGivenByPages`).
    let holds_role_of_their_own: bool = sqlx::query_scalar(
        r#"SELECT EXISTS(
               SELECT 1 FROM "IncidentMember" held
               WHERE held."projectId" = $1
                 AND held."incidentId" = $2
                 AND held."userId" = $3
                 AND held."deletedAt" IS NULL
                 AND NOT EXISTS(
                     SELECT 1 FROM "UserOnCallLog" page
                     JOIN "OnCallDutyPolicy" policy
                       ON policy."_id" = page."onCallDutyPolicyId"
                      AND policy."projectId" = $1
                      AND policy."deletedAt" IS NULL
                     WHERE page."projectId" = $1
                       AND page."userId" = $3
                       AND page."deletedAt" IS NULL
                       AND policy."incidentRoleId" = held."incidentRoleId"
                       AND (page."triggeredByIncidentId" = $2
                            OR page."triggeredByIncidentEpisodeId" IN (
                                SELECT "incidentEpisodeId" FROM "IncidentEpisodeMember"
                                WHERE "projectId" = $1
                                  AND "incidentId" = $2
                                  AND "deletedAt" IS NULL))
                 )
           )"#,
    )
    .bind(project_id)
    .bind(incident_id)
    .bind(user_id)
    .fetch_one(pool)
    .await
    .map_err(|e| DbError::Database(e.to_string()))?;
    if holds_role_of_their_own {
        return Ok(());
    }

    let (project_id, incident_id) = (project_id.to_string(), incident_id.to_string());
    let (role_id, person) = (primary_role_id.to_string(), user_id.to_string());
    let Some(role) = IncidentRole::read(ctx, &project_id, &role_id).await? else {
        return Ok(());
    };
    // OneUptime gives the role, not the person: the incident's feed says why.
    let cause = RoleCause::StateChange {
        state_name: state_name.to_string(),
    };
    let incident = (project_id.as_str(), incident_id.as_str());
    let root = InteractionProps::root();
    role.give(ctx, &INCIDENT_ROLES, incident, &person, root, Some(&cause))
        .await?;
    Ok(())
}
