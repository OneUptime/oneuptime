//! State-change follow-ups, cross-replica PostgreSQL advisory locking, `miscDataProps`
//! notes/root-cause side effects, linked-alert synchronization (`IncidentAlertHooks`),
//! episode state cascading, recurring maintenance template scheduling
//! (`ScheduledMaintenanceTemplateHooks`), and reminder rule hooks (`#14418`, `#14419`, `#14420`).

pub(super) use super::moved_together::{self, MovedRecord};
pub(super) use super::records::add_owners;
pub(super) use super::role_feed_text::RoleCause;
pub(super) use super::{
    columns, id_of, is_project_member, is_set, moment_of, now_text, object, project_of, refuse,
    table, IncidentsHookDeps,
};
pub(super) use crate::maintenance_phase::EventPhase;
pub(super) use crate::maintenance_schedule::{
    parse_timezone, MaintenanceTemplateSchedule, RecurringInterval,
};
pub(super) use crate::monitor_pause::{
    is_event_holding, pause_monitors_on_maintenance_start, release_monitors_on_incident_resolve,
    release_monitors_on_maintenance_end,
};
pub(super) use crate::record_locks::{RecordLockGuard, RecordLocks};
pub(super) use crate::rules::{
    advisory_lock_key, load_maintenance_states, load_state_definitions,
    on_incident_state_changed_sla, refresh_open_records_for_reminder_rule,
    refresh_reminder_schedule, ReminderRecordKind,
};
pub(super) use crate::state::{
    is_acknowledged_among, is_resolved_among, StateDefinition, StateTimelineRecordKind,
};
pub(super) use crate::state_timeline::{StateTimelineEngine, StateTransitionSideEffects};
pub(super) use async_trait::async_trait;
pub(super) use chrono::{DateTime, Utc};
pub(super) use ou_ai::investigation_grading::{start_grading_on_resolve, GradedSubject};
pub(super) use ou_ai::ProjectLlm;
pub(super) use ou_db_pg::relation_id::read as read_id;
pub(super) use ou_db_pg::workspace_messaging::{WorkspaceEventType, WorkspaceRecord};
pub(super) use ou_db_pg::PgService;
pub(super) use ou_db_pg::{
    CarryForward, CreateBy, DbError, DeleteBy, HookContext, HookRegistryError, InteractionProps,
    ModelHooks, MovedRow, OnCreate, OnDelete, OnUpdate, PgHookRegistry, PgRow, UpdateBy,
};
pub(super) use ou_model_hooks::entry_words::{
    alert_link_changed, declared_from_alerts, incident_link_changed, linked_mention, with_number,
    Mention,
};
pub(super) use ou_model_hooks::feed::{GRAY_500, YELLOW_500};
pub(super) use ou_model_hooks::incident_feed::FeedApiKeyActor;
pub(super) use ou_model_hooks::owner_picks::{check_owners_picked_on_create, OwnerPicks};
pub(super) use ou_model_hooks::record_entries::{display_number, RecordEntry, RecordFeeds};
pub(super) use serde_json::{json, Map, Value};
pub(super) use sqlx::{PgPool, Postgres, Transaction};
pub(super) use std::collections::HashSet;
pub(super) use std::sync::{Arc, LazyLock};
pub(super) use tokio::sync::{OwnedSemaphorePermit, Semaphore};
pub(super) use uuid::Uuid;

mod model_hooks;

pub(crate) use model_hooks::*;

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
/// Context for [`run_incident_state_change_follow_ups`].
pub(crate) struct IncidentStateFollowUp<'a> {
    pub(crate) project_id: Uuid,
    pub(crate) incident_id: Uuid,
    pub(crate) new_state_id: Uuid,
    pub(crate) starts_at: DateTime<Utc>,
    pub(crate) had_before: bool,
    pub(crate) actor_user_id: Option<&'a str>,
    pub(crate) grading: &'a ResolveGrading,
}

/// Answers with `(moved_alerts, is_resolved)`: the linked alerts that moved along, whose
/// channels are still to be told, and whether the incident's new state is resolved.
pub(crate) async fn run_incident_state_change_follow_ups(
    ctx: HookContext<'_>,
    pool: &PgPool,
    follow_up: IncidentStateFollowUp<'_>,
) -> (Vec<MovedRecord>, bool) {
    let IncidentStateFollowUp {
        project_id,
        incident_id,
        new_state_id,
        starts_at,
        had_before,
        actor_user_id,
        grading,
    } = follow_up;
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
