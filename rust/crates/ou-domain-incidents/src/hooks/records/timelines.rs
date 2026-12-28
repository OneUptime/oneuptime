//! `TimelineHooks` and `ScheduledMaintenanceStateTimelineHooks`.

use super::*;
use crate::episode_causes::STATE_CHANGED_BY_EPISODE;
use ou_workers::consumers::record_created_follow_up::queue_video_calls;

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

/// What a timeline row's create carries from before its write to after: the row before where it
/// goes, its cross-replica state-change lock (held until the record is in its state), and any
/// validated `miscDataProps` side effects.
#[derive(Debug)]
pub(super) struct TimelineCreate {
    pub(super) before: Option<PgRow>,
    pub(super) lock: TimelineStateLock,
    pub(super) side_effects: StateTransitionSideEffects,
}

impl TimelineCreate {
    /// The state the record was in before this one, `state_column` naming it.
    pub(super) fn state_before(&self, state_column: &str) -> Option<String> {
        let before = self.before.as_ref()?;
        Some(id_of(before, state_column)).filter(|id| !id.is_empty())
    }
}

/// The monitor whose own check changes an incident's state and decides that monitor's status
/// ([`STATUS_DECIDED_BY_CHECK_OF`]): said by OneUptime alone.
fn checked_monitor(create_by: &CreateBy) -> Option<Uuid> {
    let monitor = create_by.misc_data_props.get(STATUS_DECIDED_BY_CHECK_OF)?;
    let monitor = Uuid::parse_str(monitor.as_str()?).ok()?;
    create_by.props.is_root.then_some(monitor)
}

#[async_trait]
impl ModelHooks for TimelineHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let names = self.record.names();
        let data = &mut create_by.data;
        leave_out_screenshots(data, "stateChangeLog");
        let Some(record_id) = data.get(names.record_column).and_then(read_id) else {
            return refuse(format!("{} is null", names.record_column));
        };
        if read_into_id_column(data, &names.timeline_state_keys, names.state_title)?.is_none() {
            return refuse(format!("{} is null", names.timeline_state_keys[0]));
        }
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
        let placed = place_line(ctx, names.timeline(), data, side_effects, false).await?;
        // An incident's first state is told by the message about the new incident itself
        // (`first_state_row`), so keep its root-written `Success` instead of queueing a second
        // state-change notification.
        let is_told_with_record = create_by.props.is_root
            && data.get("subscriberNotificationStatus") == Some(&json!("Success"));
        if self.record == Record::Incident && !is_told_with_record {
            let is_told_by_note =
                is_told_by_its_note(ctx, names.kind, &project_id, &placed.side_effects).await?;
            let skipped = SUBSCRIBERS_SKIPPED_ON_STATE_CHANGE_MESSAGE;
            decide_subscribers_of_line(data, skipped, is_told_by_note);
        }
        Ok(OnCreate::with_carry_forward(
            create_by,
            CarryForward::new(placed),
        ))
    }

    /// The row before it ends where it starts, and a row that does not end moves its record to its
    /// state, for whoever changed it (`StateChangeFollowOn.getEventWriteProps`). The job that goes
    /// on with what that sets off goes with it.
    async fn on_create_permitted(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
    ) -> Result<(), DbError> {
        let names = self.record.names();
        move_with_line(ctx, names.timeline(), on_create).await?;
        queue_steps_with_line(self.postgres.as_ref(), names.timeline_table, on_create);
        Ok(())
    }

    /// Node's `onCreateSuccess`: the record's lock is let go, followed by notes/root-cause side
    /// effects, on-call updates, linked-alert sync, SLA, monitor release, reminders, and activity
    /// feeds. A step that fails is left to the row's job, and the others are done ([`StateSteps`]).
    /// A row that is not the record's current one any more, as that job goes on with it, does what
    /// still stands of it.
    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        mut created: PgRow,
    ) -> Result<PgRow, DbError> {
        let names = self.record.names();
        let held = match on_create.carry_forward.take::<TimelineCreate>() {
            Some(held) => Some(held),
            None => {
                let by = &on_create.create_by.props;
                go_on_with_line(ctx, names.timeline(), &mut created, by).await?
            }
        };
        let Some(held) = held else {
            return Ok(created);
        };
        let [state_column, _] = names.timeline_state_keys;
        let state_before = held.state_before(state_column);
        let had_before = held.before.is_some();
        let rec_id_str = id_of(&created, names.record_column);
        let state_id_str = id_of(&created, state_column);
        let proj_id_str = id_of(&created, "projectId");
        let is_current = !is_set(&created, "endsAt");

        // Let go of before the follow-ups, so that what they write (linked alerts, notes, SLAs,
        // monitors) never waits for it.
        held.lock.release().await;
        let (mut steps, told) = StateSteps::begin(
            self.postgres.as_ref(),
            names.timeline_table,
            on_create,
            &created,
            had_before && is_current,
        );
        let side_effects = held.side_effects;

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
        if is_current || steps.are_by_its_job() {
            if let (Some(ref pool), Ok(proj_uuid), Ok(rec_uuid), Ok(state_uuid)) = (
                &self.postgres,
                Uuid::parse_str(&proj_id_str),
                Uuid::parse_str(&rec_id_str),
                Uuid::parse_str(&state_id_str),
            ) {
                let starts_at = lifecycle::created_starts_at(&created);
                let change = RecordStateChange {
                    kind: self.record.triggered_kind(),
                    project_id: proj_uuid,
                    record_id: rec_uuid,
                    state_id: state_uuid,
                    previous_state_id: state_before
                        .as_deref()
                        .and_then(|id| Uuid::parse_str(id).ok()),
                    changed_by_user_id: changed_by(&created, &on_create.create_by.props),
                };
                let feed = run_feed(pool, ctx, &self.feeds, self.cache.as_deref());
                steps
                    .page(feed, &self.run_starter, change, is_current)
                    .await;
                // The episode that took it along moved first.
                if created.get("rootCause") != Some(&json!(STATE_CHANGED_BY_EPISODE)) {
                    self.run_starter.acknowledge_episodes_in_background(change);
                }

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
                                left: steps.left(),
                            },
                        )
                        .await;
                    }
                    Record::Alert => {
                        lifecycle::run_alert_state_change_follow_ups(
                            ctx,
                            pool,
                            proj_uuid,
                            rec_uuid,
                            state_uuid,
                            &grading,
                            feeds::defers_state_change_feed(on_create),
                            steps.left(),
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
            was_over: over_as_written(on_create, &created),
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
            on_create,
            &id_of(&created, "_id"),
            &change,
            &steps,
        )
        .await;
        let by = TakenAlongBy {
            record: change.record,
            posted_as,
        };
        // A rule that asks for a call in this state may match now, and its channel is there.
        let is_ongoing = is_current && had_before && !incident_stage.is_resolved;
        if let Some(pool) = &self.postgres {
            if self.record == Record::Incident && is_ongoing {
                let queued = queue_video_calls(pool, &by.record).await;
                steps.left().or_left(
                    queued.map_err(|error| error.to_string()),
                    (),
                    &format!("The video calls of incident {rec_id_str} could not be queued"),
                );
            }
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
            steps.tell_last(FollowersNotice {
                relay: self.form_follow_up_state_changes.clone(),
                project_id: proj_id_str.clone(),
                table: names.table,
                record_id: rec_id_str.clone(),
                state_id: state_id_str.clone(),
            });
        }
        match &self.postgres {
            Some(pool) if incident_stage.is_acknowledged => {
                lifecycle::follow_incident(ctx, pool, &self.feeds, by, steps).await;
            }
            _ => {
                steps.end().await;
            }
        }
        // When `!had_before` no neighbour row was updated, so emit the initial measurement &
        // analytics refresh here; when `had_before` is true, the neighbour update triggers
        // `on_update_success` which emits the refresh once (matching Node `if (!movedANeighbour)`).
        // A create that is gone on with may have found nothing to update.
        if !had_before || on_create.resumed.is_some() {
            if let (Ok(proj_uuid), Ok(rec_uuid)) =
                (Uuid::parse_str(&proj_id_str), Uuid::parse_str(&rec_id_str))
            {
                self.analytics
                    .refresh_measurements_and_metrics(
                        ctx.service,
                        self.record.measured_kind(),
                        proj_uuid,
                        &[rec_uuid],
                    )
                    .await;
            }
        }
        if is_a_step_left(told).await {
            on_create.steps_left.leave();
        }
        Ok(created)
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        begin_update_of_lines(ctx, self.record.names().timeline(), update_by).await
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let records = end_update_of_lines(ctx, on_update, updated_ids).await;
        let kind = self.record.measured_kind();
        measure_again(ctx, self.analytics.as_ref(), kind, &records).await;
        Ok(())
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        begin_delete_of_lines(ctx, self.record.names().timeline(), delete_by).await
    }

    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        for deleted in end_delete_of_lines(on_delete, deleted_ids).await {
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
                self.analytics
                    .refresh_measurements_and_metrics(
                        ctx.service,
                        self.record.measured_kind(),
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
        let spec = SCHEDULED_MAINTENANCE_TIMELINE;
        if read_into_id_column(data, &spec.state_keys, spec.state_title)?.is_none() {
            return refuse("scheduledMaintenanceStateId is null");
        }

        let project_id = project_of(data, create_by.props.tenant_id.as_deref()).unwrap_or_default();
        let side_effects = lifecycle::extract_and_check_state_change_side_effects(
            ctx,
            spec.kind,
            &project_id,
            &scheduled_maintenance_id,
            &create_by.misc_data_props,
            &create_by.props,
        )
        .await?;
        let placed = place_line(ctx, spec, data, side_effects, false).await?;
        // A maintenance event's first state is told by the message about the event itself, so keep
        // its root-written `Success` instead of queueing a second state-change notification.
        let is_told_with_record = create_by.props.is_root
            && data.get("subscriberNotificationStatus") == Some(&json!("Success"));
        if !is_told_with_record {
            let is_told_by_note =
                is_told_by_its_note(ctx, spec.kind, &project_id, &placed.side_effects).await?;
            let skipped = SUBSCRIBERS_SKIPPED_ON_SCHEDULED_MAINTENANCE_STATE_CHANGE_MESSAGE;
            decide_subscribers_of_line(data, skipped, is_told_by_note);
        }
        Ok(OnCreate::with_carry_forward(
            create_by,
            CarryForward::new(placed),
        ))
    }

    async fn on_create_permitted(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
    ) -> Result<(), DbError> {
        move_with_line(ctx, SCHEDULED_MAINTENANCE_TIMELINE, on_create).await
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        mut created: PgRow,
    ) -> Result<PgRow, DbError> {
        let held = match on_create.carry_forward.take::<TimelineCreate>() {
            Some(held) => Some(held),
            None => {
                let (spec, by) = (SCHEDULED_MAINTENANCE_TIMELINE, &on_create.create_by.props);
                go_on_with_line(ctx, spec, &mut created, by).await?
            }
        };
        let Some(held) = held else {
            return Ok(created);
        };
        let state_before = held.state_before("scheduledMaintenanceStateId");
        let had_before = held.before.is_some();
        let maint_id = id_of(&created, "scheduledMaintenanceId");
        let state_id = id_of(&created, "scheduledMaintenanceStateId");
        let project_id = id_of(&created, "projectId");
        let is_current = !is_set(&created, "endsAt");
        if !project_id.is_empty() {
            invalidate_maintenance_suppression_projects(
                self.cache.as_ref(),
                &[project_id.as_str()],
            )
            .await;
        }

        held.lock.release().await;
        let side_effects = held.side_effects;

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
            was_over: over_as_written(on_create, &created),
            is_current,
            // Its entry says none: the event's timeline shows it.
            root_cause: None,
            user_id: created.get("createdByUserId").and_then(Value::as_str),
            props: &on_create.create_by.props,
            members_moved: 0,
        };
        if !is_told_already(ctx, &self.feeds, on_create, &created, &change).await? {
            self.feeds.tell_state_changed(ctx.service, change).await;
        }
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
        if !had_before || on_create.resumed.is_some() {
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
        update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        begin_update_of_lines(ctx, SCHEDULED_MAINTENANCE_TIMELINE, update_by).await
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let events = end_update_of_lines(ctx, on_update, updated_ids).await;
        let kind = MeasuredRecordKind::ScheduledMaintenance;
        measure_again(ctx, self.analytics.as_ref(), kind, &events).await;
        let projects: Vec<String> = events.keys().map(Uuid::to_string).collect();
        invalidate_maintenance_suppression_projects(self.cache.as_ref(), &projects).await;
        Ok(())
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        begin_delete_of_lines(ctx, SCHEDULED_MAINTENANCE_TIMELINE, delete_by).await
    }

    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        for StateRemoved {
            project_id,
            record_id: event_id,
            ..
        } in end_delete_of_lines(on_delete, deleted_ids).await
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
