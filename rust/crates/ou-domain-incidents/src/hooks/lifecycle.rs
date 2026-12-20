//! State-change follow-ups, cross-replica PostgreSQL advisory locking, `miscDataProps`
//! notes/root-cause side effects, linked-alert synchronization (`IncidentAlertHooks`),
//! episode state cascading, recurring maintenance template scheduling
//! (`ScheduledMaintenanceTemplateHooks`), and reminder rule hooks (`#14418`, `#14419`, `#14420`).

use super::moved_together::{self, MovedRecord};
use super::records::add_owners;
use super::role_feed_text::RoleCause;
use super::{
    columns, find_rows, id_of, is_project_member, is_set, moment_of, now_text, object, project_of,
    refuse, table, IncidentsHookDeps,
};
use crate::maintenance_phase::EventPhase;
use crate::maintenance_schedule::{parse_timezone, MaintenanceTemplateSchedule, RecurringInterval};
use crate::monitor_pause::{
    is_event_holding, pause_monitors_on_maintenance_start, release_monitors_on_incident_resolve,
    release_monitors_on_maintenance_end,
};
use crate::record_locks::{RecordLockGuard, RecordLocks};
use crate::rules::{
    advisory_lock_key, load_maintenance_states, load_state_definitions,
    on_incident_state_changed_sla, refresh_open_records_for_reminder_rule,
    refresh_reminder_schedule, ReminderRecordKind,
};
use crate::state::{
    is_acknowledged_among, is_resolved_among, StateDefinition, StateTimelineRecordKind,
};
use crate::state_timeline::{StateTimelineEngine, StateTransitionSideEffects};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_ai::investigation_grading::{start_grading_on_resolve, GradedSubject};
use ou_ai::ProjectLlm;
use ou_db_pg::relation_id::read as read_id;
use ou_db_pg::workspace_messaging::{WorkspaceEventType, WorkspaceRecord};
use ou_db_pg::PgService;
use ou_db_pg::{
    CarryForward, CreateBy, DbError, DeleteBy, HookContext, HookRegistryError, InteractionProps,
    ModelHooks, OnCreate, OnDelete, OnUpdate, PgHookRegistry, PgRow, UpdateBy,
};
use ou_model_hooks::entry_words::{
    alert_link_changed, declared_from_alerts, incident_link_changed, linked_mention, with_number,
    Mention,
};
use ou_model_hooks::feed::{GRAY_500, YELLOW_500};
use ou_model_hooks::incident_feed::FeedApiKeyActor;
use ou_model_hooks::owner_picks::{check_owners_picked_on_create, OwnerPicks};
use ou_model_hooks::record_entries::{display_number, RecordEntry, RecordFeeds};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Postgres, Transaction};
use std::collections::HashSet;
use std::sync::{Arc, LazyLock};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use uuid::Uuid;

/// Root cause marker set on member timeline rows created by an episode state cascade.
pub const STATE_CHANGED_BY_EPISODE: &str = "State changed because the episode state changed.";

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
        registry.register_additional(
            table_name,
            Arc::new(ReminderRuleHooks {
                kind,
                postgres: deps.postgres.clone(),
            }),
        )?;
    }
    Ok(())
}

// ============================================================================
// Cross-Replica PostgreSQL Advisory Lock for State Timeline Writes (`#14418` F6)
// ============================================================================

/// In-process per-record state-change lock.
static STATE_CHANGES: LazyLock<RecordLocks<String>> = LazyLock::new(RecordLocks::new);

/// Limits concurrent in-process advisory-lock transactions so test pools with
/// `max_connections(2)` always retain at least one free connection for `PgService`
/// queries/writes while cross-replica calls still serialize in PostgreSQL.
static SMALL_POOL_ADVISORY_GATE: LazyLock<Arc<Semaphore>> =
    LazyLock::new(|| Arc::new(Semaphore::new(1)));

/// Held state-change lock combining in-process serialization with a PostgreSQL
/// `pg_advisory_xact_lock` transaction (automatically rolled back on drop).
#[derive(Debug)]
pub(crate) struct TimelineStateLock {
    pg_tx: Option<Transaction<'static, Postgres>>,
    _pool_gate: Option<OwnedSemaphorePermit>,
    _local: RecordLockGuard<'static, String>,
}

impl TimelineStateLock {
    /// Acquires both the local per-record lock and a cross-replica PostgreSQL advisory
    /// transaction lock (`pg_advisory_xact_lock`) on `(timeline_table, record_id)`.
    pub(crate) async fn acquire(
        postgres: Option<&PgPool>,
        timeline_table: &str,
        record_id: &str,
    ) -> Result<Self, DbError> {
        let lower_id = record_id.to_ascii_lowercase();
        let local = STATE_CHANGES
            .lock(format!("{timeline_table}.create {lower_id}"))
            .await;

        let (pool_gate, pg_tx) = if let Some(pool) = postgres {
            let max_conns = pool.options().get_max_connections();
            // On pools with <= 2 connections (like `fresh_pool`), gate to 1 advisory tx
            // in-process so at least 1 connection always stays free for `PgService` SQL.
            let gate = if max_conns <= 2 {
                Some(
                    Arc::clone(&SMALL_POOL_ADVISORY_GATE)
                        .acquire_owned()
                        .await
                        .map_err(|e| DbError::Database(e.to_string()))?,
                )
            } else {
                None
            };
            let mut tx = pool
                .begin()
                .await
                .map_err(|e| DbError::Database(e.to_string()))?;
            sqlx::query("SELECT pg_advisory_xact_lock($1)")
                .bind(advisory_lock_key(timeline_table, &lower_id))
                .execute(&mut *tx)
                .await
                .map_err(|e| DbError::Database(e.to_string()))?;
            (gate, Some(tx))
        } else {
            (None, None)
        };

        Ok(Self {
            pg_tx,
            _pool_gate: pool_gate,
            _local: local,
        })
    }

    /// Explicitly releases the PostgreSQL advisory lock transaction before dropping local guards.
    pub(crate) async fn release(mut self) {
        if let Some(tx) = self.pg_tx.take() {
            if let Err(err) = tx.rollback().await {
                tracing::warn!(error = %err, "Failed rolling back advisory lock transaction");
            }
        }
    }
}

// ============================================================================
// State-Change `miscDataProps` Side Effects (`privateNote`, `publicNote`, `writtenRootCause`)
// ============================================================================

/// Reads and permission-checks `privateNote`, `publicNote`, and `writtenRootCause` from
/// `create_by.misc_data_props` BEFORE acquiring locks or inserting the timeline row.
pub(crate) fn extract_and_check_state_change_side_effects(
    record_kind: StateTimelineRecordKind,
    project_id: &str,
    misc: &Map<String, Value>,
    props: &InteractionProps,
) -> Result<StateTransitionSideEffects, DbError> {
    let read_non_empty = |key: &str| -> Option<String> {
        misc.get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    let effects = StateTransitionSideEffects {
        private_note: read_non_empty("privateNote"),
        public_note: read_non_empty("publicNote"),
        written_root_cause: read_non_empty("writtenRootCause"),
    };
    if effects.private_note.is_some()
        || effects.public_note.is_some()
        || effects.written_root_cause.is_some()
    {
        StateTimelineEngine::assert_side_effect_permissions(
            record_kind,
            project_id,
            props,
            &effects,
        )
        .map_err(|err| match err {
            crate::state::DomainError::NotAuthorized(msg) => DbError::NotAuthorized(msg),
            other => DbError::BadData(other.to_string()),
        })?;
    }
    Ok(effects)
}

/// Applies validated `privateNote`, `publicNote`, and `writtenRootCause` side effects
/// through `ctx.service` as the caller (`caller_props`) so public note approval policies,
/// feed items, and subscriber notifications all execute cleanly. Answers whether the written
/// root cause was saved (`StateChangeRootCause.save`): the investigation of a record the change
/// resolves is graded against it then.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn apply_state_change_side_effects(
    ctx: HookContext<'_>,
    record_kind: StateTimelineRecordKind,
    project_id: &str,
    record_id: &str,
    starts_at_val: Option<&Value>,
    caller_props: &InteractionProps,
    effects: &StateTransitionSideEffects,
) -> bool {
    if project_id.is_empty() || record_id.is_empty() {
        return false;
    }
    let mut is_root_cause_written = false;
    let posted_at = starts_at_val
        .filter(|v| !v.is_null())
        .cloned()
        .unwrap_or_else(|| json!(now_text()));

    // 1. Written root cause on parent record (Incident, Alert, IncidentEpisode, AlertEpisode).
    if let Some(ref rc) = effects.written_root_cause {
        let parent_table_name = match record_kind {
            StateTimelineRecordKind::Incident => Some("Incident"),
            StateTimelineRecordKind::Alert => Some("Alert"),
            StateTimelineRecordKind::IncidentEpisode => Some("IncidentEpisode"),
            StateTimelineRecordKind::AlertEpisode => Some("AlertEpisode"),
            StateTimelineRecordKind::ScheduledMaintenance => None,
        };
        if let (Some(tbl_name), Ok(rec_uuid)) = (parent_table_name, Uuid::parse_str(record_id)) {
            if let Ok(tbl) = table(tbl_name) {
                let patch = object([("rootCause", json!(rc))]);
                match ctx
                    .service
                    .update_one_by_id(tbl, rec_uuid, patch, None, caller_props)
                    .await
                {
                    Ok(_) => is_root_cause_written = true,
                    Err(err) => tracing::error!(
                        table = tbl_name,
                        record_id,
                        project_id,
                        error = %err,
                        "Failed saving writtenRootCause side effect after state change"
                    ),
                }
            }
        }
    }

    // 2. Public note posted as the caller so approval policies and subscriber notifications apply.
    if let Some(ref note) = effects.public_note {
        let public_note_target = match record_kind {
            StateTimelineRecordKind::Incident => Some(("IncidentPublicNote", "incidentId")),
            StateTimelineRecordKind::IncidentEpisode => {
                Some(("IncidentEpisodePublicNote", "incidentEpisodeId"))
            }
            StateTimelineRecordKind::ScheduledMaintenance => {
                Some(("ScheduledMaintenancePublicNote", "scheduledMaintenanceId"))
            }
            StateTimelineRecordKind::Alert | StateTimelineRecordKind::AlertEpisode => None,
        };
        if let Some((note_tbl_name, fk_col)) = public_note_target {
            if let Ok(note_tbl) = table(note_tbl_name) {
                let row = object([
                    ("projectId", json!(project_id)),
                    (fk_col, json!(record_id)),
                    ("note", json!(note)),
                    ("postedAt", posted_at.clone()),
                ]);
                if let Err(err) = ctx
                    .service
                    .create(note_tbl, row, caller_props, Vec::new())
                    .await
                {
                    tracing::error!(
                        table = note_tbl_name,
                        record_id,
                        project_id,
                        error = %err,
                        "Failed posting publicNote side effect after state change"
                    );
                }
            }
        }
    }

    // 3. Private / internal note posted as the caller.
    if let Some(ref note) = effects.private_note {
        let (note_tbl_name, fk_col) = match record_kind {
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
        if let Ok(note_tbl) = table(note_tbl_name) {
            let row = object([
                ("projectId", json!(project_id)),
                (fk_col, json!(record_id)),
                ("note", json!(note)),
                ("postedAt", posted_at),
            ]);
            if let Err(err) = ctx
                .service
                .create(note_tbl, row, caller_props, Vec::new())
                .await
            {
                tracing::error!(
                    table = note_tbl_name,
                    record_id,
                    project_id,
                    error = %err,
                    "Failed posting privateNote side effect after state change"
                );
            }
        }
    }
    is_root_cause_written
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
    /// Starts the grade, off the change, when it resolves the record: from a state that is not
    /// resolved, or from none, into one that is. Moving on from one resolved state to another
    /// is no new resolve.
    fn start_if_resolving(
        &self,
        pool: &PgPool,
        states: &[StateDefinition],
        project_id: Uuid,
        subject: GradedSubject,
        is_resolved: bool,
    ) {
        let was_resolved = self
            .state_before
            .as_deref()
            .is_some_and(|before| is_resolved_among(states, before));
        if !is_resolved || was_resolved {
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

/// Runs all post-lock follow-ups when an `Incident`'s current state changes:
/// 1. Cascades acknowledge/resolve to linked alerts when project settings enable it.
/// 2. Auto-assigns Incident Commander (primary `IncidentRole`) to the acting user if none set.
/// 3. Marks open `IncidentSla` records responded and/or resolved.
/// 4. Releases held monitors (`holdsMonitors`, pause flag, operational status) on resolve.
/// 5. Refreshes `nextReminderNotificationAt`.
///
/// Answers with `(moved_alerts, is_resolved)`: the linked alerts that moved along, whose
/// channels are still to be told, and whether the incident's new state is resolved.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn run_incident_state_change_follow_ups(
    ctx: HookContext<'_>,
    pool: &PgPool,
    project_id: Uuid,
    incident_id: Uuid,
    new_state_id: Uuid,
    starts_at: DateTime<Utc>,
    had_before: bool,
    actor_user_id: Option<&str>,
    grading: &ResolveGrading,
) -> (Vec<MovedRecord>, bool) {
    let states = match load_state_definitions(pool, "IncidentState", project_id).await {
        Ok(s) => s,
        Err(err) => {
            tracing::error!(project_id = %project_id, error = %err, "Failed loading IncidentState list in state follow-up");
            return (Vec::new(), false);
        }
    };
    let mut moved = Vec::new();
    let state_str = new_state_id.to_string();
    let is_resolved = is_resolved_among(&states, &state_str);
    let is_acknowledged = is_acknowledged_among(&states, &state_str);

    // 1. Cascade to linked alerts when incident moves to acknowledged or resolved.
    if is_resolved || is_acknowledged {
        let cascade = cascade_incident_state_to_linked_alerts(
            ctx,
            pool,
            project_id,
            incident_id,
            is_acknowledged,
            is_resolved,
            starts_at,
        );
        let (cascaded, alerts) = moved_together::take_along(moved_together::ALERTS, cascade).await;
        moved = alerts;
        if let Err(err) = cascaded {
            tracing::error!(
                project_id = %project_id,
                incident_id = %incident_id,
                error = %err,
                "Failed cascading incident state to linked alerts"
            );
        }
    }

    // 2. Auto-assign Incident Commander (primary IncidentRole) when a person moves the state.
    let state_name = states
        .iter()
        .find(|state| state.id.eq_ignore_ascii_case(&state_str))
        .map(|state| state.name.as_str())
        .unwrap_or_default();
    if had_before {
        if let Some(uid) = actor_user_id.filter(|s| !s.is_empty()) {
            if let Err(err) =
                auto_assign_incident_commander(ctx, pool, project_id, incident_id, uid, state_name)
                    .await
            {
                tracing::error!(
                    project_id = %project_id,
                    incident_id = %incident_id,
                    user_id = uid,
                    error = %err,
                    "Failed auto-assigning Incident Commander"
                );
            }
        }
    }

    // 3. Mark open IncidentSla records responded / resolved.
    if let Err(err) =
        on_incident_state_changed_sla(pool, project_id, incident_id, new_state_id, starts_at).await
    {
        tracing::error!(
            project_id = %project_id,
            incident_id = %incident_id,
            error = %err,
            "Failed updating IncidentSla on state change"
        );
    }

    // 4. Release monitors held by this incident when transitioning to a resolved state.
    if is_resolved {
        if let Err(err) = release_monitors_on_incident_resolve(
            ctx.service,
            pool,
            project_id,
            incident_id,
            starts_at,
        )
        .await
        {
            tracing::error!(
                project_id = %project_id,
                incident_id = %incident_id,
                error = %err,
                "Failed releasing monitors on incident resolve"
            );
        }
        // Its postmortem is drafted by itself, when the project wants one.
        if let Err(err) = crate::postmortem_drafts::want_draft(pool, project_id, incident_id).await
        {
            tracing::error!(
                project_id = %project_id,
                incident_id = %incident_id,
                error = %err,
                "Failed to ask for the postmortem draft of a resolved incident"
            );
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

    // 5. Refresh unresolved reminder schedule.
    if let Err(err) = refresh_reminder_schedule(
        pool,
        ReminderRecordKind::Incident,
        project_id,
        incident_id,
        Utc::now(),
    )
    .await
    {
        tracing::error!(
            project_id = %project_id,
            incident_id = %incident_id,
            error = %err,
            "Failed refreshing incident reminder schedule on state change"
        );
    }
    (moved, is_resolved)
}

/// Whether `incident_id` is currently in a resolved state (`IncidentService.isIncidentResolved`).
pub(crate) async fn is_incident_resolved(
    pool: &PgPool,
    project_id: Uuid,
    incident_id: Uuid,
) -> bool {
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
/// 1. Auto-resolves linked incidents when `resolveIncidentWhenAllLinkedAlertsResolved` is on
///    and every linked alert of the incident is now resolved (by state order).
/// 2. Refreshes `nextReminderNotificationAt`.
pub(crate) async fn run_alert_state_change_follow_ups(
    ctx: HookContext<'_>,
    pool: &PgPool,
    project_id: Uuid,
    alert_id: Uuid,
    new_state_id: Uuid,
    starts_at: DateTime<Utc>,
    grading: &ResolveGrading,
) {
    let alert_states = match load_state_definitions(pool, "AlertState", project_id).await {
        Ok(s) => s,
        Err(err) => {
            tracing::error!(project_id = %project_id, error = %err, "Failed loading AlertState list in alert follow-up");
            return;
        }
    };

    let is_resolved = is_resolved_among(&alert_states, &new_state_id.to_string());
    if is_resolved {
        if let Err(err) =
            maybe_resolve_linked_incidents_for_alert(ctx, pool, project_id, alert_id, starts_at)
                .await
        {
            tracing::error!(
                project_id = %project_id,
                alert_id = %alert_id,
                error = %err,
                "Failed checking auto-resolve of linked incidents for resolved alert"
            );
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

    if let Err(err) = refresh_reminder_schedule(
        pool,
        ReminderRecordKind::Alert,
        project_id,
        alert_id,
        Utc::now(),
    )
    .await
    {
        tracing::error!(
            project_id = %project_id,
            alert_id = %alert_id,
            error = %err,
            "Failed refreshing alert reminder schedule on state change"
        );
    }
}

/// Cascades an `IncidentEpisode` or `AlertEpisode` state change down to all member
/// incidents/alerts whose current state order is strictly earlier than the episode's target state:
/// the records that moved, whose channels are still to be told.
pub(crate) async fn cascade_episode_state_to_members(
    ctx: HookContext<'_>,
    pool: &PgPool,
    is_incident: bool,
    project_id: Uuid,
    episode_id: Uuid,
    target_state_id: Uuid,
    starts_at: DateTime<Utc>,
) -> Vec<MovedRecord> {
    let (
        state_table,
        member_table,
        ep_col,
        rec_col,
        rec_table,
        rec_state_col,
        tl_table,
        tl_state_col,
    ) = if is_incident {
        (
            "IncidentState",
            "IncidentEpisodeMember",
            "incidentEpisodeId",
            "incidentId",
            "Incident",
            "currentIncidentStateId",
            "IncidentStateTimeline",
            "incidentStateId",
        )
    } else {
        (
            "AlertState",
            "AlertEpisodeMember",
            "alertEpisodeId",
            "alertId",
            "Alert",
            "currentAlertStateId",
            "AlertStateTimeline",
            "alertStateId",
        )
    };

    let states = match load_state_definitions(pool, state_table, project_id).await {
        Ok(s) => s,
        Err(err) => {
            tracing::error!(project_id = %project_id, error = %err, "Failed loading states for episode cascade");
            return Vec::new();
        }
    };
    let target_str = target_state_id.to_string();
    let Some(target_order) = states
        .iter()
        .find(|s| s.id.eq_ignore_ascii_case(&target_str))
        .and_then(|s| s.order)
    else {
        return Vec::new();
    };

    let members: Vec<(Uuid, Uuid)> = match sqlx::query_as(sqlx::AssertSqlSafe(format!(
        r#"SELECT r."_id", r."{rec_state_col}"
           FROM "{member_table}" m
           JOIN "{rec_table}" r
             ON r."_id" = m."{rec_col}" AND r."deletedAt" IS NULL
           WHERE m."{ep_col}" = $1
             AND m."projectId" = $2
             AND m."deletedAt" IS NULL"#
    )))
    .bind(episode_id)
    .bind(project_id)
    .fetch_all(pool)
    .await
    {
        Ok(rows) => rows,
        Err(err) => {
            tracing::error!(
                episode_id = %episode_id,
                error = %err,
                "Failed loading episode members for state cascade"
            );
            return Vec::new();
        }
    };

    let Ok(tl_tbl) = table(tl_table) else {
        return Vec::new();
    };
    let root = InteractionProps::root();
    let starts_iso = starts_at.to_rfc3339();

    let kinds = if is_incident {
        moved_together::OF_INCIDENT_EPISODE
    } else {
        moved_together::ALERTS
    };
    let move_all = async {
        for (rec_id, current_state_id) in members {
            if current_state_id == target_state_id {
                continue;
            }
            let cur_str = current_state_id.to_string();
            let cur_order = states
                .iter()
                .find(|s| s.id.eq_ignore_ascii_case(&cur_str))
                .and_then(|s| s.order);
            if cur_order.is_some_and(|ord| ord >= target_order) {
                continue;
            }
            let mut row = object([
                ("projectId", json!(project_id.to_string())),
                (rec_col, json!(rec_id.to_string())),
                (tl_state_col, json!(target_state_id.to_string())),
                ("startsAt", json!(&starts_iso)),
                ("rootCause", json!(STATE_CHANGED_BY_EPISODE)),
                ("isOwnerNotified", json!(false)),
            ]);
            if is_incident {
                row.insert(
                    "shouldStatusPageSubscribersBeNotified".to_string(),
                    json!(false),
                );
                row.insert("subscriberNotificationStatus".to_string(), json!("Skipped"));
            }
            if let Err(err) = ctx.service.create(tl_tbl, row, &root, Vec::new()).await {
                tracing::error!(
                    episode_id = %episode_id,
                    record_id = %rec_id,
                    error = %err,
                    "Failed cascading episode state to member record"
                );
            }
        }
    };
    let ((), moved) = moved_together::take_along(kinds, move_all).await;
    moved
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
/// - Clears `nextSubscriberNotificationBeforeTheEventAt` once started (Ongoing or later).
/// - On its start, pauses its monitors and puts them in its `changeMonitorStatusToId`: the move
///   into Ongoing, or - from a state it was not in progress in - into one of the project's own
///   between Ongoing and Ended.
/// - On its end, gives its monitors back: the move into Ended or Completed, or - while it holds
///   them - into a state of the project's own after Ended. One moved on from Ended let go of
///   them already, and giving them back again would show one that went down since as up.
/// - Refreshes unresolved reminder schedule (`nextReminderNotificationAt`).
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
        if let Err(err) = sqlx::query(
            r#"UPDATE "ScheduledMaintenance"
               SET "nextSubscriberNotificationBeforeTheEventAt" = NULL,
                   "updatedAt" = NOW()
               WHERE "_id" = $1
                 AND "projectId" = $2
                 AND "nextSubscriberNotificationBeforeTheEventAt" IS NOT NULL
                 AND "deletedAt" IS NULL"#,
        )
        .bind(event_id)
        .bind(project_id)
        .execute(pool)
        .await
        {
            tracing::error!(
                event_id = %event_id,
                error = %err,
                "Failed clearing nextSubscriberNotificationBeforeTheEventAt on maintenance start"
            );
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
        }
    }

    if let Err(err) = refresh_reminder_schedule(
        pool,
        ReminderRecordKind::ScheduledMaintenance,
        project_id,
        event_id,
        Utc::now(),
    )
    .await
    {
        tracing::error!(
            event_id = %event_id,
            project_id = %project_id,
            error = %err,
            "Failed refreshing scheduled maintenance reminder schedule"
        );
    }
}

async fn cascade_incident_state_to_linked_alerts(
    ctx: HookContext<'_>,
    pool: &PgPool,
    project_id: Uuid,
    incident_id: Uuid,
    is_acknowledged: bool,
    is_resolved: bool,
    starts_at: DateTime<Utc>,
) -> Result<(), DbError> {
    let settings: Option<(bool, bool)> = sqlx::query_as(
        r#"SELECT COALESCE("acknowledgeLinkedAlertsWhenIncidentAcknowledged", TRUE),
                  COALESCE("resolveLinkedAlertsWhenIncidentResolved", TRUE)
           FROM "Project"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| DbError::Database(e.to_string()))?;
    let (ack_enabled, resolve_enabled) = settings.unwrap_or((true, true));

    let want_resolve = is_resolved && resolve_enabled;
    let want_ack = !want_resolve && is_acknowledged && ack_enabled;
    if !want_resolve && !want_ack {
        return Ok(());
    }

    let alert_states = load_state_definitions(pool, "AlertState", project_id)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
    let target_alert_state = if want_resolve {
        alert_states.iter().find(|s| s.is_resolved_state)
    } else {
        alert_states.iter().find(|s| s.is_acknowledged_state)
    };
    let Some(target_state) = target_alert_state else {
        return Ok(());
    };

    let linked_alerts: Vec<(Uuid, Uuid)> = sqlx::query_as(
        r#"SELECT a."_id", a."currentAlertStateId"
           FROM "IncidentAlert" ia
           JOIN "Alert" a ON a."_id" = ia."alertId" AND a."deletedAt" IS NULL
           WHERE ia."projectId" = $1
             AND ia."incidentId" = $2
             AND ia."deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(incident_id)
    .fetch_all(pool)
    .await
    .map_err(|e| DbError::Database(e.to_string()))?;
    if linked_alerts.is_empty() {
        return Ok(());
    }

    let tl_table = table("AlertStateTimeline")?;
    let root = InteractionProps::root();
    let starts_iso = starts_at.to_rfc3339();
    let cause = if want_resolve {
        "Alert resolved because its linked incident was resolved."
    } else {
        "Alert acknowledged because its linked incident was acknowledged."
    };

    for (alert_id, cur_state_id) in linked_alerts {
        let cur_str = cur_state_id.to_string();
        if want_resolve {
            if is_resolved_among(&alert_states, &cur_str) {
                continue;
            }
        } else if is_acknowledged_among(&alert_states, &cur_str)
            || is_resolved_among(&alert_states, &cur_str)
        {
            continue;
        }
        let row = object([
            ("projectId", json!(project_id.to_string())),
            ("alertId", json!(alert_id.to_string())),
            ("alertStateId", json!(&target_state.id)),
            ("startsAt", json!(&starts_iso)),
            ("rootCause", json!(cause)),
        ]);
        if let Err(err) = ctx.service.create(tl_table, row, &root, Vec::new()).await {
            tracing::error!(
                incident_id = %incident_id,
                alert_id = %alert_id,
                error = %err,
                "Failed transitioning linked alert along with incident"
            );
        }
    }
    Ok(())
}

async fn maybe_resolve_linked_incidents_for_alert(
    ctx: HookContext<'_>,
    pool: &PgPool,
    project_id: Uuid,
    alert_id: Uuid,
    starts_at: DateTime<Utc>,
) -> Result<(), DbError> {
    let auto_resolve: bool = sqlx::query_scalar(
        r#"SELECT COALESCE("resolveIncidentWhenAllLinkedAlertsResolved", FALSE)
           FROM "Project"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| DbError::Database(e.to_string()))?
    .unwrap_or(false);
    if !auto_resolve {
        return Ok(());
    }

    let linked_incident_ids: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT DISTINCT "incidentId"
           FROM "IncidentAlert"
           WHERE "projectId" = $1
             AND "alertId" = $2
             AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(alert_id)
    .fetch_all(pool)
    .await
    .map_err(|e| DbError::Database(e.to_string()))?;

    for incident_id in linked_incident_ids {
        maybe_resolve_incident_if_all_linked_alerts_resolved(
            ctx,
            pool,
            project_id,
            incident_id,
            starts_at,
        )
        .await?;
    }
    Ok(())
}

async fn maybe_resolve_incident_if_all_linked_alerts_resolved(
    ctx: HookContext<'_>,
    pool: &PgPool,
    project_id: Uuid,
    incident_id: Uuid,
    starts_at: DateTime<Utc>,
) -> Result<(), DbError> {
    let inc_state: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "currentIncidentStateId"
           FROM "Incident"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(incident_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| DbError::Database(e.to_string()))?;
    let Some(cur_inc_state) = inc_state else {
        return Ok(());
    };

    let inc_states = load_state_definitions(pool, "IncidentState", project_id)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
    if is_resolved_among(&inc_states, &cur_inc_state.to_string()) {
        return Ok(());
    }
    let Some(resolved_inc_state) = inc_states.iter().find(|s| s.is_resolved_state) else {
        return Ok(());
    };

    let alert_states = load_state_definitions(pool, "AlertState", project_id)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;

    let member_alert_states: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT a."currentAlertStateId"
           FROM "IncidentAlert" ia
           JOIN "Alert" a ON a."_id" = ia."alertId" AND a."deletedAt" IS NULL
           WHERE ia."projectId" = $1
             AND ia."incidentId" = $2
             AND ia."deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(incident_id)
    .fetch_all(pool)
    .await
    .map_err(|e| DbError::Database(e.to_string()))?;

    if member_alert_states.is_empty() {
        return Ok(());
    }
    let all_resolved = member_alert_states
        .iter()
        .all(|st| is_resolved_among(&alert_states, &st.to_string()));
    if !all_resolved {
        return Ok(());
    }

    let tl_table = table("IncidentStateTimeline")?;
    let row = object([
        ("projectId", json!(project_id.to_string())),
        ("incidentId", json!(incident_id.to_string())),
        ("incidentStateId", json!(&resolved_inc_state.id)),
        ("startsAt", json!(starts_at.to_rfc3339())),
        (
            "rootCause",
            json!("Incident resolved automatically because all linked alerts were resolved."),
        ),
    ]);
    ctx.service
        .create(tl_table, row, &InteractionProps::root(), Vec::new())
        .await?;
    Ok(())
}

async fn auto_assign_incident_commander(
    ctx: HookContext<'_>,
    pool: &PgPool,
    project_id: Uuid,
    incident_id: Uuid,
    user_id: &str,
    state_name: &str,
) -> Result<(), DbError> {
    let Ok(user_uuid) = Uuid::parse_str(user_id) else {
        return Ok(());
    };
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

    // Do not reassign someone who already holds a role on this incident.
    let user_has_role: bool = sqlx::query_scalar(
        r#"SELECT EXISTS(
               SELECT 1 FROM "IncidentMember"
               WHERE "projectId" = $1
                 AND "incidentId" = $2
                 AND "userId" = $3
                 AND "deletedAt" IS NULL
           )"#,
    )
    .bind(project_id)
    .bind(incident_id)
    .bind(user_uuid)
    .fetch_one(pool)
    .await
    .map_err(|e| DbError::Database(e.to_string()))?;
    if user_has_role {
        return Ok(());
    }

    if !is_project_member(ctx, &project_id.to_string(), user_id).await? {
        return Ok(());
    }

    let member_table = table("IncidentMember")?;
    let row = object([
        ("projectId", json!(project_id.to_string())),
        ("incidentId", json!(incident_id.to_string())),
        ("userId", json!(user_id)),
        ("incidentRoleId", json!(primary_role_id.to_string())),
    ]);
    // OneUptime gives the role, not the person: the incident's feed says why.
    let mut create_by = CreateBy::new(row, InteractionProps::root());
    create_by.misc_data_props = RoleCause::StateChange {
        state_name: state_name.to_string(),
    }
    .to_misc();
    ctx.service.create_with(member_table, create_by).await?;
    Ok(())
}

// ============================================================================
// IncidentAlert Hooks (`linkedAlertCount`, feeds, bring alert along on link)
// ============================================================================

struct IncidentAlertHooks {
    postgres: Option<PgPool>,
    /// What the links' entries are written, and the incident's channels told, with.
    feeds: RecordFeeds,
}

/// `miscDataProps` key on an `IncidentAlert` create: the link is one of those written while an
/// incident is declared from alerts, so the incident gets one "Declared from N alerts" entry
/// ([`write_declared_from_alerts`]) instead of an "Alert Linked" entry - and a post in its
/// channels - for each (`INCIDENT_ALERT_DECLARED_WITH_INCIDENT_KEY`). Honoured for OneUptime's own
/// writes only: an API client must not be able to link an alert without the incident's entry.
pub(crate) const DECLARED_WITH_INCIDENT_KEY: &str = "declaredWithIncident";

/// A record of a link as its entries name it: its kind and number, its page, its title, and
/// whether it is private.
struct LinkedRecord {
    label: String,
    link: String,
    title: Option<String>,
    is_private: bool,
}

impl LinkedRecord {
    /// The record `id` of `event_type` (an incident or an alert), read as OneUptime; by its kind
    /// alone when it cannot be read.
    async fn read(service: &PgService, feeds: &RecordFeeds, record: &WorkspaceRecord) -> Self {
        let (label, number_column, table_name) = match record.event_type {
            WorkspaceEventType::Incident => ("Incident", "incidentNumber", "Incident"),
            _ => ("Alert", "alertNumber", "Alert"),
        };
        let prefixed = format!("{number_column}WithPrefix");
        let row = match (table(table_name), Uuid::parse_str(&record.id)) {
            (Ok(record_table), Ok(id)) => service
                .find_one_by_id(
                    record_table,
                    id,
                    Some(&columns(&[number_column, &prefixed, "title", "isPrivate"])),
                    &InteractionProps::root(),
                )
                .await
                .ok()
                .flatten(),
            _ => None,
        };
        let row = row.unwrap_or_default();
        Self {
            label: with_number(label, &display_number(&row, number_column)),
            link: feeds.link(record),
            title: row.get("title").and_then(Value::as_str).map(str::to_string),
            is_private: row.get("isPrivate") == Some(&json!(true)),
        }
    }

    /// As the other record's entries name it (`describeLinkedRecord`).
    fn mention(&self, private_noun: &str) -> Mention {
        linked_mention(
            &self.label,
            &self.link,
            self.title.as_deref(),
            self.is_private.then_some(private_noun),
        )
    }
}

/// The entries of an alert linked to an incident, or unlinked from it, in Node's words
/// (`IncidentAlertService.createLinkFeedItems`): the incident's, posted in its channels opening
/// with who made the change, unless the link was written as the incident was declared from its
/// alerts (`write_incident_entry` false); and the alert's.
#[allow(clippy::too_many_arguments)]
async fn write_link_entries(
    service: &PgService,
    feeds: &RecordFeeds,
    project_id: &str,
    incident_id: &str,
    alert_id: &str,
    is_linked: bool,
    (user_id, props): (Option<&str>, &InteractionProps),
    write_incident_entry: bool,
) {
    let incident = WorkspaceRecord::new(project_id, WorkspaceEventType::Incident, incident_id);
    let alert = WorkspaceRecord::new(project_id, WorkspaceEventType::Alert, alert_id);
    let incident_named = LinkedRecord::read(service, feeds, &incident).await;
    let alert_named = LinkedRecord::read(service, feeds, &alert).await;
    let color = if is_linked { YELLOW_500 } else { GRAY_500 };
    let user_id = user_id
        .filter(|id| !id.is_empty())
        .or(props.user_id.as_deref())
        .filter(|id| !id.is_empty())
        .map(str::to_string);
    if write_incident_entry {
        let incident_subject =
            linked_mention(&incident_named.label, &incident_named.link, None, None);
        let said = alert_link_changed(
            is_linked,
            &alert_named.mention("alert"),
            &incident_subject.subject,
        );
        let event_type = if is_linked {
            "AlertLinked"
        } else {
            "AlertUnlinked"
        };
        let entry = RecordEntry::new(event_type, said)
            .color(color)
            .made_by_actor(user_id.clone(), FeedApiKeyActor::from_props(props))
            .posted_with_author();
        feeds.write(service, &incident, entry).await;
    }
    let said = incident_link_changed(is_linked, &incident_named.mention("incident"));
    let event_type = if is_linked {
        "LinkedToIncident"
    } else {
        "UnlinkedFromIncident"
    };
    let entry = RecordEntry::new(event_type, said)
        .color(color)
        .made_by_actor(user_id, FeedApiKeyActor::default());
    feeds.write(service, &alert, entry).await;
}

/// The one entry of an incident declared from alerts, in its feed and its channels
/// (`IncidentAlertService.createDeclaredFromAlertsFeedItem`): the alerts among `alert_ids` that
/// can be found, in that order, headed with the alert incident rule that declared it when one
/// did (`declared_by`: its name, and its id when the incident names it). Written before the
/// incident's "Incident Created" entry, so it is the first line of its feed; its post waits for
/// the Created card and says nothing new where the card shows its alerts and rule. Nothing is
/// written when none of the alerts can be found.
pub(crate) async fn write_declared_from_alerts(
    service: &PgService,
    feeds: &RecordFeeds,
    incident: &WorkspaceRecord,
    alert_ids: &[String],
    (user_id, props): (Option<&str>, &InteractionProps),
    declared_by: (Option<&str>, Option<&str>),
    feed_starts_at: Option<DateTime<Utc>>,
) {
    let mut mentions = Vec::new();
    let mut found = Vec::new();
    for alert_id in alert_ids {
        let alert = WorkspaceRecord::new(&incident.project_id, WorkspaceEventType::Alert, alert_id);
        let exists = match (table("Alert"), Uuid::parse_str(alert_id)) {
            (Ok(alert_table), Ok(id)) => service
                .find_one_by_id(
                    alert_table,
                    id,
                    Some(&columns(&["projectId"])),
                    &InteractionProps::root(),
                )
                .await
                .ok()
                .flatten()
                .is_some_and(|row| {
                    id_of(&row, "projectId").eq_ignore_ascii_case(&incident.project_id)
                }),
            _ => false,
        };
        if exists {
            mentions.push(
                LinkedRecord::read(service, feeds, &alert)
                    .await
                    .mention("alert"),
            );
            found.push(alert_id.clone());
        }
    }
    if mentions.is_empty() {
        return;
    }
    let (rule_name, rule_id) = declared_by;
    let rule_name = rule_name.map(str::trim).filter(|name| !name.is_empty());
    let said = declared_from_alerts(&mentions, rule_name);
    let mut entry = RecordEntry::new("AlertLinked", said)
        .color(YELLOW_500)
        .made_by_actor(
            user_id.filter(|id| !id.is_empty()).map(str::to_string),
            FeedApiKeyActor::from_props(props),
        )
        .posted_with_author();
    // A millisecond before "Incident Created", which is filed when the incident was created: the
    // first line of its feed (`getDeclaredFromAlertsAt`).
    if let Some(starts_at) = feed_starts_at {
        entry = entry.at(starts_at - chrono::Duration::milliseconds(1));
    }
    // A rule named without its id is posted wherever its rules send it, card or not.
    if rule_name.is_none() || rule_id.is_some() {
        let mut facts: Vec<String> = found
            .iter()
            .map(|alert_id| ou_model_hooks::card_facts::linked_alert(alert_id))
            .collect();
        if let (Some(_), Some(rule_id)) = (rule_name, rule_id) {
            facts.push(ou_model_hooks::card_facts::alert_incident_rule(rule_id));
        }
        entry = entry.shown_on_card_as(facts);
    }
    feeds.write(service, incident, entry).await;
}

#[derive(Debug)]
struct DeletedIncidentAlerts {
    rows: Vec<PgRow>,
}

async fn recount_linked_alerts(pool: &PgPool, incident_id: Uuid) -> Result<(), DbError> {
    sqlx::query(
        r#"UPDATE "Incident"
           SET "linkedAlertCount" = (
               SELECT COUNT(*)::int
               FROM "IncidentAlert" ia
               JOIN "Alert" a ON a."_id" = ia."alertId" AND a."deletedAt" IS NULL
               WHERE ia."incidentId" = $1 AND ia."deletedAt" IS NULL
           ),
           "updatedAt" = NOW()
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(incident_id)
    .execute(pool)
    .await
    .map_err(|e| DbError::Database(e.to_string()))?;
    Ok(())
}

#[async_trait]
impl ModelHooks for IncidentAlertHooks {
    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let project_id = id_of(&created, "projectId");
        let incident_id = id_of(&created, "incidentId");
        let alert_id = id_of(&created, "alertId");
        if project_id.is_empty() || incident_id.is_empty() || alert_id.is_empty() {
            return Ok(created);
        }

        if let (Some(pool), Ok(proj_uuid), Ok(inc_uuid), Ok(alert_uuid)) = (
            self.postgres.as_ref(),
            Uuid::parse_str(&project_id),
            Uuid::parse_str(&incident_id),
            Uuid::parse_str(&alert_id),
        ) {
            if let Err(err) = recount_linked_alerts(pool, inc_uuid).await {
                tracing::error!(incident_id = %inc_uuid, error = %err, "Failed updating Incident.linkedAlertCount on link");
            }
            if let Err(err) = sqlx::query(
                r#"UPDATE "Incident" SET "lastAlertLinkedAt" = NOW() WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(inc_uuid)
            .execute(pool)
            .await
            {
                tracing::error!(incident_id = %inc_uuid, error = %err, "Failed updating Incident.lastAlertLinkedAt");
            }

            // Bring newly linked alert along if the incident is already acknowledged or resolved.
            if let Ok(Some(cur_inc_state)) = sqlx::query_scalar::<_, Uuid>(
                r#"SELECT "currentIncidentStateId"
                   FROM "Incident"
                   WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
            )
            .bind(inc_uuid)
            .bind(proj_uuid)
            .fetch_optional(pool)
            .await
            {
                if let Ok(inc_states) =
                    load_state_definitions(pool, "IncidentState", proj_uuid).await
                {
                    let inc_str = cur_inc_state.to_string();
                    let is_res = is_resolved_among(&inc_states, &inc_str);
                    let is_ack = is_acknowledged_among(&inc_states, &inc_str);
                    if is_res || is_ack {
                        let settings: Option<(bool, bool)> = sqlx::query_as(
                            r#"SELECT COALESCE("acknowledgeLinkedAlertsWhenIncidentAcknowledged", TRUE),
                                      COALESCE("resolveLinkedAlertsWhenIncidentResolved", TRUE)
                               FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                        )
                        .bind(proj_uuid)
                        .fetch_optional(pool)
                        .await
                        .ok()
                        .flatten();
                        let (ack_on, res_on) = settings.unwrap_or((true, true));
                        let want_res = is_res && res_on;
                        let want_ack = !want_res && is_ack && ack_on;
                        if want_res || want_ack {
                            if let Ok(alert_states) =
                                load_state_definitions(pool, "AlertState", proj_uuid).await
                            {
                                let target = if want_res {
                                    alert_states.iter().find(|s| s.is_resolved_state)
                                } else {
                                    alert_states.iter().find(|s| s.is_acknowledged_state)
                                };
                                let cur_alert: Option<Uuid> = sqlx::query_scalar(
                                    r#"SELECT "currentAlertStateId" FROM "Alert" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                                )
                                .bind(alert_uuid)
                                .fetch_optional(pool)
                                .await
                                .ok()
                                .flatten();
                                if let (Some(target_st), Some(cur_a)) = (target, cur_alert) {
                                    let cur_a_str = cur_a.to_string();
                                    let needs_move = if want_res {
                                        !is_resolved_among(&alert_states, &cur_a_str)
                                    } else {
                                        !is_acknowledged_among(&alert_states, &cur_a_str)
                                            && !is_resolved_among(&alert_states, &cur_a_str)
                                    };
                                    if needs_move {
                                        if let Ok(tl_tbl) = table("AlertStateTimeline") {
                                            let row = object([
                                                ("projectId", json!(project_id)),
                                                ("alertId", json!(alert_id)),
                                                ("alertStateId", json!(&target_st.id)),
                                                ("startsAt", json!(now_text())),
                                                (
                                                    "rootCause",
                                                    json!(if want_res {
                                                        "Alert resolved because it was linked to a resolved incident."
                                                    } else {
                                                        "Alert acknowledged because it was linked to an acknowledged incident."
                                                    }),
                                                ),
                                            ]);
                                            if let Err(err) = ctx
                                                .service
                                                .create(
                                                    tl_tbl,
                                                    row,
                                                    &InteractionProps::root(),
                                                    Vec::new(),
                                                )
                                                .await
                                            {
                                                tracing::error!(
                                                    incident_id = %inc_uuid,
                                                    alert_id = %alert_uuid,
                                                    error = %err,
                                                    "Failed bringing newly linked alert along with incident state"
                                                );
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        // A link written as its incident is declared from alerts leaves the incident's side to
        // that incident's one "Declared from N alerts" entry. OneUptime's own writes only.
        let create_by = &on_create.create_by;
        let is_declared_with_incident = create_by.props.is_root
            && create_by.misc_data_props.get(DECLARED_WITH_INCIDENT_KEY) == Some(&json!(true));
        let created_by = id_of(&created, "createdByUserId");
        write_link_entries(
            ctx.service,
            &self.feeds,
            &project_id,
            &incident_id,
            &alert_id,
            true,
            (Some(created_by.as_str()), &create_by.props),
            !is_declared_with_incident,
        )
        .await;

        Ok(created)
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(
                ctx.table,
                &mut delete_by,
                &columns(&["_id", "projectId", "incidentId", "alertId"]),
            )
            .await?;
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(DeletedIncidentAlerts { rows }),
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
        let Some(carried) = on_delete.carry_forward.take::<DeletedIncidentAlerts>() else {
            return Ok(());
        };
        let deleted_set: HashSet<String> = deleted_ids
            .iter()
            .map(|id| id.to_string().to_ascii_lowercase())
            .collect();
        let mut touched_incidents: HashSet<(Uuid, Uuid)> = HashSet::new();

        for row in carried.rows {
            if !deleted_set.contains(&id_of(&row, "_id").to_ascii_lowercase()) {
                continue;
            }
            let project_id = id_of(&row, "projectId");
            let incident_id = id_of(&row, "incidentId");
            let alert_id = id_of(&row, "alertId");
            if project_id.is_empty() || incident_id.is_empty() || alert_id.is_empty() {
                continue;
            }
            if let (Ok(p), Ok(i)) = (Uuid::parse_str(&project_id), Uuid::parse_str(&incident_id)) {
                touched_incidents.insert((p, i));
            }
            write_link_entries(
                ctx.service,
                &self.feeds,
                &project_id,
                &incident_id,
                &alert_id,
                false,
                (None, &on_delete.delete_by.props),
                true,
            )
            .await;
        }

        if let Some(pool) = self.postgres.as_ref() {
            for (proj_uuid, inc_uuid) in touched_incidents {
                if let Err(err) = recount_linked_alerts(pool, inc_uuid).await {
                    tracing::error!(incident_id = %inc_uuid, error = %err, "Failed updating Incident.linkedAlertCount on unlink");
                }
                let auto_resolve: bool = sqlx::query_scalar(
                    r#"SELECT COALESCE("resolveIncidentWhenAllLinkedAlertsResolved", FALSE)
                       FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                )
                .bind(proj_uuid)
                .fetch_optional(pool)
                .await
                .ok()
                .flatten()
                .unwrap_or(false);
                if auto_resolve {
                    if let Err(err) = maybe_resolve_incident_if_all_linked_alerts_resolved(
                        ctx,
                        pool,
                        proj_uuid,
                        inc_uuid,
                        Utc::now(),
                    )
                    .await
                    {
                        tracing::error!(incident_id = %inc_uuid, error = %err, "Failed checking incident auto-resolve after alert unlink");
                    }
                }
            }
        }
        Ok(())
    }
}

// ============================================================================
// ScheduledMaintenanceTemplate Hooks (`scheduleNextEventAt`, owners, `#14420` F1)
// ============================================================================

const TEMPLATE_OWNER_PICKS: OwnerPicks<'static> = OwnerPicks {
    owner_user_table: "ScheduledMaintenanceTemplateOwnerUser",
    owner_team_table: "ScheduledMaintenanceTemplateOwnerTeam",
    record_column: "scheduledMaintenanceTemplateId",
};

struct ScheduledMaintenanceTemplateHooks {
    postgres: Option<PgPool>,
}

fn compute_template_next_event_at(
    data: &PgRow,
    now: DateTime<Utc>,
) -> Result<Option<DateTime<Utc>>, DbError> {
    let is_recurring = data.get("isRecurringEvent") == Some(&Value::Bool(true));
    if !is_recurring {
        return Ok(None);
    }
    let Some(first_starts) = data.get("firstEventStartsAt").and_then(moment_of) else {
        return refuse("Start date is required for recurring events.");
    };
    let Some(first_ends) = data.get("firstEventEndsAt").and_then(moment_of) else {
        return refuse("End date is required for recurring events.");
    };
    let Some(first_scheduled) = data.get("firstEventScheduledAt").and_then(moment_of) else {
        return refuse("Scheduled time is required for recurring events.");
    };
    if first_scheduled >= first_starts {
        return refuse("Scheduled time should be less than start date.");
    }
    if first_scheduled >= first_ends {
        return refuse("Scheduled time should be less than end date.");
    }
    if first_starts >= first_ends {
        return refuse("Start date should be less than end date.");
    }
    let Some(interval) = data
        .get("recurringInterval")
        .and_then(RecurringInterval::from_json)
    else {
        return refuse("Recurring interval is required for recurring events.");
    };
    let tz = parse_timezone(data.get("timezone").and_then(Value::as_str));
    let schedule = MaintenanceTemplateSchedule {
        first_event_scheduled_at: first_scheduled,
        first_event_starts_at: first_starts,
        first_event_ends_at: first_ends,
        recurring_interval: interval,
        timezone: tz,
    };
    Ok(Some(schedule.next_event_at(now)))
}

#[async_trait]
impl ModelHooks for ScheduledMaintenanceTemplateHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        check_owners_picked_on_create(
            ctx,
            TEMPLATE_OWNER_PICKS,
            &create_by.data,
            &create_by.misc_data_props,
            &create_by.props,
        )
        .await?;

        // Default timezone from creator's user profile when omitted.
        let has_tz = create_by
            .data
            .get("timezone")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.trim().is_empty());
        if !has_tz {
            let mut resolved_tz = "UTC".to_string();
            if let (Some(pool), Some(uid_str)) =
                (self.postgres.as_ref(), create_by.props.user_id.as_deref())
            {
                if let Ok(uid) = Uuid::parse_str(uid_str) {
                    if let Ok(Some(Some(user_tz))) = sqlx::query_scalar::<_, Option<String>>(
                        r#"SELECT "timezone" FROM "User" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                    )
                    .bind(uid)
                    .fetch_optional(pool)
                    .await
                    {
                        if !user_tz.trim().is_empty() {
                            resolved_tz = user_tz;
                        }
                    }
                }
            }
            create_by
                .data
                .insert("timezone".to_string(), json!(resolved_tz));
        }

        if create_by.data.get("isRecurringEvent") == Some(&Value::Bool(true)) {
            let next_at = compute_template_next_event_at(&create_by.data, Utc::now())?;
            create_by.data.insert(
                "scheduleNextEventAt".to_string(),
                next_at
                    .map(|dt| json!(dt.to_rfc3339()))
                    .unwrap_or(Value::Null),
            );
        } else {
            create_by
                .data
                .insert("scheduleNextEventAt".to_string(), Value::Null);
        }

        Ok(OnCreate::new(create_by))
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let template_id = id_of(&created, "_id");
        let project_id = project_of(&created, on_create.create_by.props.tenant_id.as_deref())
            .unwrap_or_default();
        if !template_id.is_empty() && !project_id.is_empty() {
            if let Err(err) = add_owners(
                ctx,
                TEMPLATE_OWNER_PICKS,
                &template_id,
                &project_id,
                &on_create.create_by.misc_data_props,
                &on_create.create_by.props,
                None,
            )
            .await
            {
                tracing::error!(
                    template_id,
                    project_id,
                    error = %err,
                    "Add owners failed in ScheduledMaintenanceTemplateHooks.on_create_success"
                );
            }
        }
        Ok(created)
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        const SCHEDULE_COLS: [&str; 6] = [
            "isRecurringEvent",
            "firstEventScheduledAt",
            "firstEventStartsAt",
            "firstEventEndsAt",
            "recurringInterval",
            "timezone",
        ];
        if !SCHEDULE_COLS
            .iter()
            .any(|col| update_by.data.contains_key(*col))
        {
            return Ok(OnUpdate::new(update_by));
        }

        let select = columns(&[
            "_id",
            "isRecurringEvent",
            "firstEventScheduledAt",
            "firstEventStartsAt",
            "firstEventEndsAt",
            "recurringInterval",
            "timezone",
        ]);
        let rows = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
            .await?;

        if let Some(existing) = rows.first() {
            let mut merged = existing.clone();
            for (k, v) in &update_by.data {
                merged.insert(k.clone(), v.clone());
            }
            let next_at = compute_template_next_event_at(&merged, Utc::now())?;
            update_by.data.insert(
                "scheduleNextEventAt".to_string(),
                next_at
                    .map(|dt| json!(dt.to_rfc3339()))
                    .unwrap_or(Value::Null),
            );
        }

        Ok(OnUpdate::new(update_by))
    }
}

// ============================================================================
// ReminderRule Hooks (`#14419` Finding 6)
// ============================================================================

struct ReminderRuleHooks {
    kind: ReminderRecordKind,
    postgres: Option<PgPool>,
}

#[derive(Debug)]
struct ReminderRuleProjects {
    project_ids: Vec<Uuid>,
}

#[async_trait]
impl ModelHooks for ReminderRuleHooks {
    async fn on_create_success(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        if let Some(pool) = self.postgres.as_ref() {
            if let Some(pid) = project_of(&created, on_create.create_by.props.tenant_id.as_deref())
                .and_then(|s| Uuid::parse_str(&s).ok())
            {
                if let Err(err) =
                    refresh_open_records_for_reminder_rule(pool, self.kind, pid, Utc::now()).await
                {
                    tracing::error!(project_id = %pid, error = %err, "Failed refreshing open records after reminder rule create");
                }
            }
        }
        Ok(created)
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let rows = ctx
            .service
            .find_rows_and_hold_update_to_them(
                ctx.table,
                &mut update_by,
                &columns(&["_id", "projectId"]),
            )
            .await?;
        let mut project_ids = Vec::new();
        for row in rows {
            if let Ok(pid) = Uuid::parse_str(&id_of(&row, "projectId")) {
                if !project_ids.contains(&pid) {
                    project_ids.push(pid);
                }
            }
        }
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(ReminderRuleProjects { project_ids }),
        ))
    }

    async fn on_update_success(
        &self,
        _ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if updated_ids.is_empty() {
            return Ok(());
        }
        if let (Some(pool), Some(carried)) = (
            self.postgres.as_ref(),
            on_update.carry_forward.take::<ReminderRuleProjects>(),
        ) {
            let now = Utc::now();
            for pid in carried.project_ids {
                if let Err(err) =
                    refresh_open_records_for_reminder_rule(pool, self.kind, pid, now).await
                {
                    tracing::error!(project_id = %pid, error = %err, "Failed refreshing open records after reminder rule update");
                }
            }
        }
        Ok(())
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(
                ctx.table,
                &mut delete_by,
                &columns(&["_id", "projectId"]),
            )
            .await?;
        let mut project_ids = Vec::new();
        for row in rows {
            if let Ok(pid) = Uuid::parse_str(&id_of(&row, "projectId")) {
                if !project_ids.contains(&pid) {
                    project_ids.push(pid);
                }
            }
        }
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(ReminderRuleProjects { project_ids }),
        ))
    }

    async fn on_delete_success(
        &self,
        _ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if deleted_ids.is_empty() {
            return Ok(());
        }
        if let (Some(pool), Some(carried)) = (
            self.postgres.as_ref(),
            on_delete.carry_forward.take::<ReminderRuleProjects>(),
        ) {
            let now = Utc::now();
            for pid in carried.project_ids {
                if let Err(err) =
                    refresh_open_records_for_reminder_rule(pool, self.kind, pid, now).await
                {
                    tracing::error!(project_id = %pid, error = %err, "Failed refreshing open records after reminder rule delete");
                }
            }
        }
        Ok(())
    }
}

// ============================================================================
// Episode Create Role Assignments (`miscDataProps.episodeRoles`, `#14418` F4)
// ============================================================================

/// Creates `IncidentEpisodeRoleMember` rows from `miscDataProps.episodeRoles` (or defaults
/// primary roles to the creator when none were picked) on `IncidentEpisode` create.
pub(crate) async fn add_incident_episode_roles_on_create(
    ctx: HookContext<'_>,
    pool: Option<&PgPool>,
    project_id: &str,
    episode_id: &str,
    misc: &Map<String, Value>,
    props: &InteractionProps,
) {
    let Ok(role_member_table) = table("IncidentEpisodeRoleMember") else {
        return;
    };
    let root = InteractionProps::root();
    let mut assigned_role_ids: HashSet<String> = HashSet::new();

    if let Some(Value::Array(items)) = misc.get("episodeRoles") {
        for item in items {
            let Some(obj) = item.as_object() else {
                continue;
            };
            let role_id = obj
                .get("roleId")
                .or_else(|| obj.get("incidentRoleId"))
                .and_then(read_id);
            let Some(role_id) = role_id else {
                continue;
            };
            let mut user_ids: Vec<String> = Vec::new();
            if let Some(uid) = obj.get("userId").and_then(read_id) {
                user_ids.push(uid);
            }
            if let Some(Value::Array(uids)) = obj.get("userIds") {
                for u in uids {
                    if let Some(uid) = read_id(u) {
                        if !user_ids.contains(&uid) {
                            user_ids.push(uid);
                        }
                    }
                }
            }
            for uid in user_ids {
                if !is_project_member(ctx, project_id, &uid)
                    .await
                    .unwrap_or(false)
                {
                    continue;
                }
                let row = object([
                    ("projectId", json!(project_id)),
                    ("incidentEpisodeId", json!(episode_id)),
                    ("incidentRoleId", json!(&role_id)),
                    ("userId", json!(&uid)),
                ]);
                match ctx
                    .service
                    .create(role_member_table, row, &root, Vec::new())
                    .await
                {
                    Ok(_) => {
                        assigned_role_ids.insert(role_id.to_ascii_lowercase());
                    }
                    Err(err) => {
                        tracing::warn!(
                            episode_id,
                            role_id,
                            user_id = uid,
                            error = %err,
                            "Failed creating IncidentEpisodeRoleMember from miscDataProps.episodeRoles"
                        );
                    }
                }
            }
        }
    }

    // Default any unassigned primary roles to the person creating the episode.
    if let (Some(pool), Some(creator_uid), Ok(proj_uuid)) = (
        pool,
        props.user_id.as_deref().filter(|s| !s.is_empty()),
        Uuid::parse_str(project_id),
    ) {
        if is_project_member(ctx, project_id, creator_uid)
            .await
            .unwrap_or(false)
        {
            if let Ok(primary_roles) = sqlx::query_scalar::<_, Uuid>(
                r#"SELECT "_id"
                   FROM "IncidentRole"
                   WHERE "projectId" = $1
                     AND "isPrimaryRole" = TRUE
                     AND "deletedAt" IS NULL
                     AND COALESCE("isArchived", FALSE) = FALSE"#,
            )
            .bind(proj_uuid)
            .fetch_all(pool)
            .await
            {
                for role_uuid in primary_roles {
                    let role_str = role_uuid.to_string();
                    if assigned_role_ids.contains(&role_str.to_ascii_lowercase()) {
                        continue;
                    }
                    let row = object([
                        ("projectId", json!(project_id)),
                        ("incidentEpisodeId", json!(episode_id)),
                        ("incidentRoleId", json!(&role_str)),
                        ("userId", json!(creator_uid)),
                    ]);
                    if let Err(err) = ctx
                        .service
                        .create(role_member_table, row, &root, Vec::new())
                        .await
                    {
                        tracing::warn!(
                            episode_id,
                            role_id = %role_uuid,
                            user_id = creator_uid,
                            error = %err,
                            "Failed defaulting primary episode role to creator"
                        );
                    }
                }
            }
        }
    }
}

/// Helper reading `startsAt` from a created timeline row or falling back to `Utc::now()`.
pub(crate) fn created_starts_at(created: &PgRow) -> DateTime<Utc> {
    created
        .get("startsAt")
        .and_then(moment_of)
        .unwrap_or_else(Utc::now)
}

/// Checks whether a newly created `ScheduledMaintenance` event's `startsAt` &
/// `sendSubscriberNotificationsOnBeforeTheEvent` should populate
/// `nextSubscriberNotificationBeforeTheEventAt` (helper used by `feeds.rs`).
pub(crate) fn compute_next_subscriber_reminder_for_maintenance(
    data: &PgRow,
    now: DateTime<Utc>,
) -> Option<DateTime<Utc>> {
    let starts_at = data.get("startsAt").and_then(moment_of)?;
    crate::maintenance_schedule::next_subscriber_notification_before_event(
        starts_at,
        data.get("sendSubscriberNotificationsOnBeforeTheEvent"),
        now,
    )
}

/// Checks if a create payload passed an explicit `sendSubscriberNotificationsOnBeforeTheEvent`
/// or `startsAt` column that needs `nextSubscriberNotificationBeforeTheEventAt` updated.
pub(crate) async fn resolve_maintenance_subscriber_reminder_on_update(
    ctx: HookContext<'_>,
    update_by: &mut UpdateBy,
) -> Result<(), DbError> {
    if !update_by.data.contains_key("startsAt")
        && !update_by
            .data
            .contains_key("sendSubscriberNotificationsOnBeforeTheEvent")
    {
        return Ok(());
    }
    let rows = find_rows(
        ctx,
        "ScheduledMaintenance",
        update_by.query.clone(),
        columns(&[
            "_id",
            "startsAt",
            "sendSubscriberNotificationsOnBeforeTheEvent",
        ]),
        None,
        1,
    )
    .await?;
    let Some(existing) = rows.first() else {
        return Ok(());
    };
    let mut merged = existing.clone();
    for (k, v) in &update_by.data {
        merged.insert(k.clone(), v.clone());
    }
    let next = compute_next_subscriber_reminder_for_maintenance(&merged, Utc::now());
    update_by.data.insert(
        "nextSubscriberNotificationBeforeTheEventAt".to_string(),
        next.map(|dt| json!(dt.to_rfc3339())).unwrap_or(Value::Null),
    );
    // Keep unused helper import cleanly utilized.
    let _ = is_set(&merged, "startsAt");
    Ok(())
}
