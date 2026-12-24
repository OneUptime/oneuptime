//! `TimelineHooks` and `ScheduledMaintenanceStateTimelineHooks`.

use super::*;

/// A row of an incident's or an alert's state timeline (`IncidentStateTimelineService`,
/// `AlertStateTimelineService`).
pub(super) struct TimelineHooks {
    pub(super) record: Record,
    pub(super) postgres: Option<PgPool>,
    /// The project's AI service, once the server hands it over: the investigation of a record
    /// a change resolves is graded with it.
    pub(super) project_llm: ou_ai::ProjectLlmRelay,
    pub(super) feeds: RecordFeeds,
    pub(super) cache: Option<Arc<dyn CacheBackend>>,
    pub(super) run_starter: RunStarterRelay,
    pub(super) analytics: Arc<dyn MeasurementAndAnalyticsSink>,
    pub(super) form_follow_up_state_changes: FormFollowUpStateChangeRelay,
}

/// Carried from `on_before_update` to `on_update_success` on state timeline tables so
/// measurement recomputation & cache invalidation run strictly for updated rows (`A4-T2-04`).
#[derive(Debug)]
struct TimelineUpdatedRows {
    /// `(timeline_row_id, project_id, parent_record_id)`
    rows: Vec<(Uuid, String, String)>,
}

/// What a timeline row's create carries from before its write to after: the rows either side
/// of where it goes, its cross-replica state-change lock (held until the record is in its
/// state), any validated `miscDataProps` side effects, and whether this is a grouping reopen.
#[derive(Debug)]
pub(super) struct TimelineCreate {
    pub(super) before: Option<PgRow>,
    pub(super) after: Option<PgRow>,
    pub(super) lock: TimelineStateLock,
    pub(super) side_effects: StateTransitionSideEffects,
    pub(super) is_grouping_reopen: bool,
}

impl TimelineCreate {
    /// The state the record was in before this one, `state_column` naming it.
    pub(super) fn state_before(&self, state_column: &str) -> Option<String> {
        let before = self.before.as_ref()?;
        Some(id_of(before, state_column)).filter(|id| !id.is_empty())
    }
}

/// A state a timeline row moves between: `id`, with the name and place `state` gives it.
pub(super) fn move_state(id: &str, state: Option<&PgRow>) -> StateMoveState {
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

/// The monitor whose own check changes an incident's state and decides that monitor's status
/// ([`STATUS_DECIDED_BY_CHECK_OF`]): said by OneUptime alone.
fn checked_monitor(create_by: &CreateBy) -> Option<Uuid> {
    let monitor = create_by.misc_data_props.get(STATUS_DECIDED_BY_CHECK_OF)?;
    let monitor = Uuid::parse_str(monitor.as_str()?).ok()?;
    create_by.props.is_root.then_some(monitor)
}

/// The state a timeline row moves to (`StateMoveCheck.assertTimelineRowAllowed`): read with
/// its name and place only when places are compared - from another state that has one.
pub(super) async fn moved_to_state(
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
            ctx,
            names.kind,
            &project_id,
            &record_id,
            &create_by.misc_data_props,
            &create_by.props,
        )
        .await?;
        let said = match self.record {
            Record::Incident => "Incident state created by ",
            Record::Alert => "Alert state created by ",
        };
        let dashboard = &self.feeds.dashboard_url;
        name_who_changed_state(ctx, dashboard, &mut create_by, &project_id, said).await?;
        let data = &mut create_by.data;
        let lock = TimelineStateLock::acquire(names.timeline_table, &record_id).await;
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
            let is_told_by_note =
                is_told_by_its_note(ctx, names.kind, &project_id, &side_effects).await?;
            decide_subscribers(
                data,
                "shouldStatusPageSubscribersBeNotified",
                "subscriberNotificationStatus",
                SUBSCRIBERS_SKIPPED_ON_STATE_CHANGE_MESSAGE,
                is_told_by_note,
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

        // Let go of before the follow-ups, so that what they write (linked alerts, notes, SLAs,
        // monitors) never waits for it.
        let side_effects = if let Some(carried) = held {
            carried.lock.release().await;
            carried.side_effects
        } else {
            StateTransitionSideEffects::default()
        };

        let unsaved = lifecycle::apply_state_change_side_effects(
            ctx,
            lifecycle::SavedStateChange {
                kind: names.kind,
                project_id: &proj_id_str,
                record_id: &rec_id_str,
                state_id: &state_id_str,
                row: &created,
                create_by: &on_create.create_by,
                effects: &side_effects,
            },
        )
        .await;
        let grading = lifecycle::ResolveGrading {
            project_llm: self.project_llm.get(),
            state_before: state_before.clone(),
            written_root_cause: side_effects
                .written_root_cause
                .clone()
                .filter(|_| !unsaved.has(lifecycle::Part::RootCause)),
        };
        on_create.shortfall = unsaved.into_answer();

        let mut incident_stage = lifecycle::IncidentStage::default();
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
                let change = RecordStateChange {
                    kind,
                    project_id: proj_uuid,
                    record_id: rec_uuid,
                    state_id: state_uuid,
                    previous_state_id: state_before
                        .as_deref()
                        .and_then(|id| Uuid::parse_str(id).ok()),
                    changed_by_user_id: changed_by(&created, &on_create.create_by.props),
                };
                let feed = run_feed(pool, ctx, &self.feeds, self.cache.as_deref());
                match on_record_state_changed(pool, Some(feed), change, Utc::now()).await {
                    Ok(true) => self.run_starter.answer_pages(change).await,
                    Ok(false) => {}
                    Err(err) => tracing::error!(
                        record_id = %rec_uuid,
                        project_id = %proj_uuid,
                        error = %err,
                        "Failed to update on-call runs on state change"
                    ),
                }
                self.run_starter.acknowledge_episodes_in_background(change);

                match self.record {
                    Record::Incident => {
                        incident_stage = lifecycle::run_incident_state_change_follow_ups(
                            ctx,
                            pool,
                            lifecycle::IncidentStateFollowUp {
                                project_id: proj_uuid,
                                incident_id: rec_uuid,
                                new_state_id: state_uuid,
                                starts_at,
                                had_before,
                                changed_by_user_id: change.changed_by_user_id,
                                checked_monitor: checked_monitor(&on_create.create_by),
                                grading: &grading,
                            },
                        )
                        .await;
                    }
                    Record::Alert => {
                        lifecycle::run_alert_state_change_follow_ups(
                            ctx, pool, proj_uuid, rec_uuid, state_uuid, &grading,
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
        if let (Some(pool), true) = (&self.postgres, incident_stage.is_acknowledged) {
            lifecycle::follow_incident(ctx, pool, &self.feeds, by);
        }
        // A workspace rule conditioned on a later state (for example, Acknowledged) may now match:
        // start its video call while the incident is still open (`startVideoCallsOnStateTransition`,
        // #15694). Runs after `tell_state_changed` so any newly matching rule's channel exists.
        if self.record == Record::Incident
            && is_current
            && had_before
            && !incident_stage.is_resolved
        {
            self.feeds
                .workspace_messaging
                .start_video_calls_for_record(&ws_record_for_calls)
                .await;
        }
        // Notify followers of any public form request tied to this record when its current state
        // moves — never on its initial state (`FormFollowUp.tellOfStateChangeInBackground`,
        // `A4-T3-02`).
        if is_current
            && had_before
            && !proj_id_str.is_empty()
            && !rec_id_str.is_empty()
            && !state_id_str.is_empty()
        {
            self.form_follow_up_state_changes
                .notify_state_change(
                    &proj_id_str,
                    self.record.names().table,
                    &rec_id_str,
                    &state_id_str,
                )
                .await;
        }
        // When `!had_before` no neighbour row was updated, so emit the initial measurement &
        // analytics refresh here; when `had_before` is true, the neighbour update triggers
        // `on_update_success` which emits the refresh once (matching Node `if (!movedANeighbour)`).
        if !had_before {
            if let (Ok(proj_uuid), Ok(rec_uuid)) =
                (Uuid::parse_str(&proj_id_str), Uuid::parse_str(&rec_id_str))
            {
                let measured_kind = match self.record {
                    Record::Incident => MeasuredRecordKind::Incident,
                    Record::Alert => MeasuredRecordKind::Alert,
                };
                self.analytics
                    .refresh_measurements_and_metrics(
                        ctx.service,
                        measured_kind,
                        proj_uuid,
                        &[rec_uuid],
                    )
                    .await;
            }
        }
        Ok(created)
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let names = self.record.names();
        let select = columns(&["_id", "projectId", names.record_column]);
        let matched = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
            .await?;
        let rows = matched
            .iter()
            .filter_map(|row| {
                let row_id = Uuid::parse_str(&id_of(row, "_id")).ok()?;
                Some((
                    row_id,
                    id_of(row, "projectId"),
                    id_of(row, names.record_column),
                ))
            })
            .collect();
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(TimelineUpdatedRows { rows }),
        ))
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if updated_ids.is_empty() {
            return Ok(());
        }
        let Some(carried) = on_update.carry_forward.take::<TimelineUpdatedRows>() else {
            return Ok(());
        };
        let measured_kind = match self.record {
            Record::Incident => MeasuredRecordKind::Incident,
            Record::Alert => MeasuredRecordKind::Alert,
        };
        let mut by_project: std::collections::HashMap<Uuid, Vec<Uuid>> =
            std::collections::HashMap::new();
        for (row_id, project_id, record_id) in carried.rows {
            if !updated_ids.contains(&row_id) {
                continue;
            }
            if let (Ok(proj_uuid), Ok(rec_uuid)) =
                (Uuid::parse_str(&project_id), Uuid::parse_str(&record_id))
            {
                let entry = by_project.entry(proj_uuid).or_default();
                if !entry.contains(&rec_uuid) {
                    entry.push(rec_uuid);
                }
            }
        }
        for (proj_uuid, rec_ids) in by_project {
            self.analytics
                .refresh_measurements_and_metrics(ctx.service, measured_kind, proj_uuid, &rec_ids)
                .await;
        }
        Ok(())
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
        let deleted = timeline_on_delete_success(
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
        .await?;
        if let Some(deleted) = deleted {
            if let Some(pool) = &self.postgres {
                let kind = match self.record {
                    Record::Incident => PendingRecordKind::Incident,
                    Record::Alert => PendingRecordKind::Alert,
                };
                let feed = run_feed(pool, ctx, &self.feeds, self.cache.as_deref());
                go_on_with_paging(pool, feed, kind, &deleted).await;
            }
            if let (Ok(proj_uuid), Ok(rec_uuid)) = (
                Uuid::parse_str(&deleted.project_id),
                Uuid::parse_str(&deleted.record_id),
            ) {
                if let (Record::Incident, Some(pool)) = (self.record, &self.postgres) {
                    let (ids, now) = ((proj_uuid, rec_uuid), Utc::now());
                    let moved = (deleted.state_id.as_str(), deleted.state_now.as_str());
                    if let Err(err) =
                        start_sla_if_reopened(pool, ctx.service, ids, moved, now).await
                    {
                        tracing::error!(
                            project_id = %proj_uuid,
                            incident_id = %rec_uuid,
                            error = %err,
                            "Failed to start the SLA of an incident that is open again"
                        );
                    }
                }
                if let Some(pool) = &self.postgres {
                    let kind = match self.record {
                        Record::Incident => ReminderRecordKind::Incident,
                        Record::Alert => ReminderRecordKind::Alert,
                    };
                    stop_or_restart_reminders(pool, kind, (proj_uuid, rec_uuid)).await;
                }
                let measured_kind = match self.record {
                    Record::Incident => MeasuredRecordKind::Incident,
                    Record::Alert => MeasuredRecordKind::Alert,
                };
                self.analytics
                    .refresh_measurements_and_metrics(
                        ctx.service,
                        measured_kind,
                        proj_uuid,
                        &[rec_uuid],
                    )
                    .await;
            }
        }
        Ok(())
    }
}

/// A row of a scheduled maintenance event's state timeline
/// (`ScheduledMaintenanceStateTimelineService`): enforces forward-only state transitions,
/// stitches neighbor `endsAt`/`startsAt`, keeps `ScheduledMaintenance.currentScheduledMaintenanceStateId`
/// synchronized on create and delete, pauses/resumes monitors, clears before-event reminders,
/// refreshes unresolved reminders, and refuses deleting the sole remaining state row.
pub(super) struct ScheduledMaintenanceStateTimelineHooks {
    pub(super) postgres: Option<PgPool>,
    pub(super) feeds: RecordFeeds,
    pub(super) cache: Option<Arc<dyn CacheBackend>>,
    pub(super) analytics: Arc<dyn MeasurementAndAnalyticsSink>,
    pub(super) form_follow_up_state_changes: FormFollowUpStateChangeRelay,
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
            ctx,
            StateTimelineRecordKind::ScheduledMaintenance,
            &project_id,
            &scheduled_maintenance_id,
            &create_by.misc_data_props,
            &create_by.props,
        )
        .await?;
        let lock = TimelineStateLock::acquire(
            "ScheduledMaintenanceStateTimeline",
            &scheduled_maintenance_id,
        )
        .await;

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

        let kind = StateTimelineRecordKind::ScheduledMaintenance;
        let is_told_by_note = is_told_by_its_note(ctx, kind, &project_id, &side_effects).await?;
        decide_subscribers(
            data,
            "shouldStatusPageSubscribersBeNotified",
            "subscriberNotificationStatus",
            SUBSCRIBERS_SKIPPED_ON_SCHEDULED_MAINTENANCE_STATE_CHANGE_MESSAGE,
            is_told_by_note,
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
        if !project_id.is_empty() {
            invalidate_maintenance_suppression_projects(
                self.cache.as_ref(),
                &[project_id.as_str()],
            )
            .await;
        }

        let side_effects = if let Some(carried) = held {
            carried.lock.release().await;
            carried.side_effects
        } else {
            StateTransitionSideEffects::default()
        };

        let unsaved = lifecycle::apply_state_change_side_effects(
            ctx,
            lifecycle::SavedStateChange {
                kind: StateTimelineRecordKind::ScheduledMaintenance,
                project_id: &project_id,
                record_id: &maint_id,
                state_id: &state_id,
                row: &created,
                create_by: &on_create.create_by,
                effects: &side_effects,
            },
        )
        .await;
        on_create.shortfall = unsaved.into_answer();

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
        // Notify followers of any public form request tied to this scheduled maintenance when its
        // current state moves — never on its initial state (`A4-T3-02`).
        if is_current
            && had_before
            && !project_id.is_empty()
            && !maint_id.is_empty()
            && !state_id.is_empty()
        {
            self.form_follow_up_state_changes
                .notify_state_change(&project_id, "ScheduledMaintenance", &maint_id, &state_id)
                .await;
        }
        if !had_before {
            if let (Ok(proj_uuid), Ok(ev_uuid)) =
                (Uuid::parse_str(&project_id), Uuid::parse_str(&maint_id))
            {
                self.analytics
                    .refresh_measurements_and_metrics(
                        ctx.service,
                        MeasuredRecordKind::ScheduledMaintenance,
                        proj_uuid,
                        &[ev_uuid],
                    )
                    .await;
            }
        }

        Ok(created)
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let select = columns(&["_id", "projectId", "scheduledMaintenanceId"]);
        let matched = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
            .await?;
        let rows = matched
            .iter()
            .filter_map(|row| {
                let row_id = Uuid::parse_str(&id_of(row, "_id")).ok()?;
                Some((
                    row_id,
                    id_of(row, "projectId"),
                    id_of(row, "scheduledMaintenanceId"),
                ))
            })
            .collect();
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(TimelineUpdatedRows { rows }),
        ))
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if updated_ids.is_empty() {
            return Ok(());
        }
        let Some(carried) = on_update.carry_forward.take::<TimelineUpdatedRows>() else {
            return Ok(());
        };
        let mut by_project: std::collections::HashMap<Uuid, Vec<Uuid>> =
            std::collections::HashMap::new();
        let mut invalidated_projects: Vec<String> = Vec::new();
        for (row_id, project_id, event_id) in carried.rows {
            if !updated_ids.contains(&row_id) {
                continue;
            }
            if !project_id.is_empty() {
                invalidated_projects.push(project_id.clone());
            }
            if let (Ok(proj_uuid), Ok(ev_uuid)) =
                (Uuid::parse_str(&project_id), Uuid::parse_str(&event_id))
            {
                let entry = by_project.entry(proj_uuid).or_default();
                if !entry.contains(&ev_uuid) {
                    entry.push(ev_uuid);
                }
            }
        }
        invalidate_maintenance_suppression_projects(self.cache.as_ref(), &invalidated_projects)
            .await;
        for (proj_uuid, ev_ids) in by_project {
            self.analytics
                .refresh_measurements_and_metrics(
                    ctx.service,
                    MeasuredRecordKind::ScheduledMaintenance,
                    proj_uuid,
                    &ev_ids,
                )
                .await;
        }
        Ok(())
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
        let deleted = timeline_on_delete_success(
            ctx,
            on_delete,
            deleted_ids,
            SCHEDULED_MAINTENANCE_DELETE_SPEC,
        )
        .await?;
        if let Some(StateRemoved {
            project_id,
            record_id: event_id,
            ..
        }) = deleted
        {
            if !project_id.is_empty() {
                invalidate_maintenance_suppression_projects(
                    self.cache.as_ref(),
                    &[project_id.as_str()],
                )
                .await;
            }
            if let (Ok(proj_uuid), Ok(ev_uuid)) =
                (Uuid::parse_str(&project_id), Uuid::parse_str(&event_id))
            {
                if let Some(pool) = self.postgres.as_ref() {
                    let kind = ReminderRecordKind::ScheduledMaintenance;
                    stop_or_restart_reminders(pool, kind, (proj_uuid, ev_uuid)).await;
                    request_network_site_rollups_for_event(pool, proj_uuid, ev_uuid).await;
                }
                self.analytics
                    .refresh_measurements_and_metrics(
                        ctx.service,
                        MeasuredRecordKind::ScheduledMaintenance,
                        proj_uuid,
                        &[ev_uuid],
                    )
                    .await;
            }
        }
        Ok(())
    }
}
