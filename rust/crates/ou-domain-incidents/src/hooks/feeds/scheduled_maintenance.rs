//! ScheduledMaintenance lifecycle: rules, reminders, feed, and delete monitor release.

use super::*;

// ============================================================================
// ScheduledMaintenance Lifecycle: Rules, Reminders, Feed & Delete Monitor Release
// ============================================================================

const SCHEDULED_MAINTENANCE_OWNER_PICKS: OwnerPicks<'static> = OwnerPicks {
    owner_user_table: "ScheduledMaintenanceOwnerUser",
    owner_team_table: "ScheduledMaintenanceOwnerTeam",
    record_column: "scheduledMaintenanceId",
};

pub(super) struct ScheduledMaintenanceLifecycleHooks {
    pub(super) postgres: Option<PgPool>,
    pub(super) feeds: RecordFeeds,
    pub(super) cache: Option<Arc<dyn CacheBackend>>,
    pub(super) analytics: Arc<dyn MeasurementAndAnalyticsSink>,
}

/// The event as its channels know it, in the project it names or the caller is in.
fn maintenance_event(event: &PgRow, props: &InteractionProps) -> WorkspaceRecord {
    let project_id = project_of(event, props.tenant_id.as_deref()).unwrap_or_default();
    let kind = WorkspaceEventType::ScheduledMaintenance;
    WorkspaceRecord::new(project_id, kind, id_of(event, "_id"))
}

#[derive(Debug)]
struct DeletedMaintenanceEvents {
    events: Vec<(String, String, Vec<String>, Vec<Uuid>)>,
}

#[derive(Debug)]
struct UpdatedMaintenanceSnapshot {
    rows: Vec<PgRow>,
}

#[async_trait]
impl ModelHooks for ScheduledMaintenanceLifecycleHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        check_owners_picked_on_create(
            ctx,
            SCHEDULED_MAINTENANCE_OWNER_PICKS,
            &create_by.data,
            &create_by.misc_data_props,
            &create_by.props,
        )
        .await?;

        if !create_by
            .data
            .contains_key("nextSubscriberNotificationBeforeTheEventAt")
        {
            if let Some(next_at) = lifecycle::compute_next_subscriber_reminder_for_maintenance(
                &create_by.data,
                Utc::now(),
            ) {
                create_by.data.insert(
                    "nextSubscriberNotificationBeforeTheEventAt".to_string(),
                    json!(next_at.to_rfc3339()),
                );
            }
        }
        Ok(OnCreate::new(create_by))
    }

    /// The event's follow-up job goes with it, in one write, and goes on with the create should
    /// this server stop.
    async fn on_create_permitted(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
    ) -> Result<(), DbError> {
        queue_follow_up_with_record(
            on_create,
            WorkspaceEventType::ScheduledMaintenance,
            Value::Null,
        );
        Ok(())
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let record = maintenance_event(&created, &on_create.create_by.props);
        let (project_id, event_id) = (record.project_id.clone(), record.id.clone());
        let is_resumed = on_create.resumed.is_some();

        if !project_id.is_empty() {
            invalidate_maintenance_suppression_projects(
                self.cache.as_ref(),
                &[project_id.as_str()],
            )
            .await;
        }

        if !project_id.is_empty() && !event_id.is_empty() {
            // What the create says about the event waits for its Created message in its channels.
            let kept = record_follow_up::keep(self.postgres.as_ref(), &record);
            if is_resumed {
                let by = InteractionProps::root();
                let first_state = self.feeds.go_on_with_first_state(ctx.service, &record, by);
                if let Err(err) = first_state.await {
                    error!(
                        event_id,
                        project_id,
                        error = %err,
                        "Going on with the first state failed in ScheduledMaintenance.onCreateSuccess"
                    );
                }
            }
            let misc = &on_create.create_by.misc_data_props;
            let notifies =
                on_create.create_by.props.is_root && misc.get("notifyOwners") == Some(&json!(true));
            if let Err(err) = add_owners(
                ctx,
                SCHEDULED_MAINTENANCE_OWNER_PICKS,
                &event_id,
                &project_id,
                misc,
                &on_create.create_by.props,
                Some(!notifies),
            )
            .await
            {
                error!(
                    event_id,
                    project_id,
                    error = %err,
                    "Add owners failed in ScheduledMaintenance.onCreateSuccess"
                );
            }

            if let (Some(pool), Ok(proj_uuid), Ok(ev_uuid)) = (
                self.postgres.as_ref(),
                Uuid::parse_str(&project_id),
                Uuid::parse_str(&event_id),
            ) {
                if let Err(err) = apply_owner_rules(
                    pool,
                    ctx.service,
                    RuleRecordKind::ScheduledMaintenance,
                    proj_uuid,
                    ev_uuid,
                )
                .await
                {
                    error!(event_id, project_id, error = %err, "Owner rules failed on ScheduledMaintenance create");
                }
                if let Err(err) = apply_label_rules(
                    pool,
                    ctx.service,
                    RuleRecordKind::ScheduledMaintenance,
                    proj_uuid,
                    ev_uuid,
                )
                .await
                {
                    error!(event_id, project_id, error = %err, "Label rules failed on ScheduledMaintenance create");
                }
                if let Err(err) = apply_runbook_rules(
                    pool,
                    RuleRecordKind::ScheduledMaintenance,
                    proj_uuid,
                    ev_uuid,
                )
                .await
                {
                    error!(event_id, project_id, error = %err, "Runbook rules failed on ScheduledMaintenance create");
                }
                if let Err(err) = refresh_reminder_schedule(
                    pool,
                    ReminderRecordKind::ScheduledMaintenance,
                    proj_uuid,
                    ev_uuid,
                    Utc::now(),
                )
                .await
                {
                    error!(event_id, project_id, error = %err, "Reminder schedule refresh failed on ScheduledMaintenance create");
                }
            }

            if !is_resumed || !self.feeds.has_created_entry(ctx.service, &record).await? {
                self.feeds
                    .write_created(ctx.service, &record, &on_create.create_by.props)
                    .await;
            }
            on_create.carry_forward = CarryForward::new(StepsDone {
                kept,
                is_quiet: false,
            });
        }
        Ok(created)
    }

    async fn after_create_owners(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: &PgRow,
    ) {
        let record = maintenance_event(created, &on_create.create_by.props);
        record_follow_up::let_go_when_done(self.postgres.as_ref(), &record, on_create).await;
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        // A state the update writes moves the event: held to its timeline's rule before
        // anything is written.
        SCHEDULED_MAINTENANCE_STATE
            .check_move(ctx, &mut update_by)
            .await?;
        lifecycle::resolve_maintenance_subscriber_reminder_on_update(ctx, &mut update_by).await?;

        let select = columns(&["_id", "projectId", "title"]);
        let rows = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
            .await?;
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(UpdatedMaintenanceSnapshot { rows }),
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
        // A state the update wrote is a change of the event's state, recorded on its timeline.
        let _ = SCHEDULED_MAINTENANCE_STATE
            .record_move(ctx, &on_update.update_by, updated_ids)
            .await?;
        let Some(snapshot) = on_update.carry_forward.take::<UpdatedMaintenanceSnapshot>() else {
            if let Some(tenant_id) = on_update.update_by.props.tenant_id.as_deref() {
                invalidate_maintenance_suppression_projects(self.cache.as_ref(), &[tenant_id])
                    .await;
            }
            return Ok(());
        };
        let mut changed_fields: Vec<&str> = Vec::new();
        for (col, label) in [
            ("title", "title"),
            ("description", "description"),
            ("startsAt", "start time"),
            ("endsAt", "end time"),
        ] {
            if on_update.update_by.data.contains_key(col) {
                changed_fields.push(label);
            }
        }
        let affects_rules = on_update.update_by.data.contains_key("title")
            || on_update.update_by.data.contains_key("description")
            || on_update.update_by.data.contains_key("labels")
            || on_update.update_by.data.contains_key("monitors");
        let affects_reminders =
            affects_rules || on_update.update_by.data.contains_key("enableReminders");

        let updated_set: HashSet<String> = updated_ids
            .iter()
            .map(|id| id.to_string().to_ascii_lowercase())
            .collect();
        let anchor_timestamp_changed = on_update.update_by.data.contains_key("startsAt")
            || on_update.update_by.data.contains_key("endsAt");
        let mut anchor_by_project: std::collections::HashMap<Uuid, Vec<Uuid>> =
            std::collections::HashMap::new();
        let mut invalidated_projects: Vec<String> = Vec::new();
        let now = Utc::now();
        for row in snapshot.rows {
            let id = id_of(&row, "_id");
            if !updated_set.contains(&id.to_ascii_lowercase()) {
                continue;
            }
            let project_id = id_of(&row, "projectId");
            if project_id.is_empty() || id.is_empty() {
                continue;
            }
            invalidated_projects.push(project_id.clone());
            if anchor_timestamp_changed {
                if let (Ok(proj_uuid), Ok(ev_uuid)) =
                    (Uuid::parse_str(&project_id), Uuid::parse_str(&id))
                {
                    anchor_by_project
                        .entry(proj_uuid)
                        .or_default()
                        .push(ev_uuid);
                }
            }
            if !changed_fields.is_empty() {
                let summary = format!(
                    "Scheduled maintenance {} updated.",
                    changed_fields.join(", ")
                );
                write_feed_entry(
                    ctx.service,
                    FeedEntryWrite {
                        kind: FeedRecordKind::ScheduledMaintenance,
                        project_id: &project_id,
                        record_id: &id,
                        event_type: "ScheduledMaintenanceUpdated",
                        markdown: summary,
                        more_info: None,
                        display_color: Some(BLUE_500.to_string()),
                    },
                    &on_update.update_by.props,
                )
                .await;
            }
            if let (Some(pool), Ok(proj_uuid), Ok(ev_uuid)) = (
                self.postgres.as_ref(),
                Uuid::parse_str(&project_id),
                Uuid::parse_str(&id),
            ) {
                if affects_rules {
                    if let Err(err) = apply_owner_rules_again(
                        pool,
                        ctx.service,
                        RuleRecordKind::ScheduledMaintenance,
                        (proj_uuid, ev_uuid),
                        None,
                    )
                    .await
                    {
                        error!(event_id = %ev_uuid, project_id = %proj_uuid, error = %err, "Owner rules failed on ScheduledMaintenance update");
                    }
                }
                if affects_reminders {
                    if let Err(err) = refresh_reminder_schedule(
                        pool,
                        ReminderRecordKind::ScheduledMaintenance,
                        proj_uuid,
                        ev_uuid,
                        now,
                    )
                    .await
                    {
                        error!(event_id = %ev_uuid, project_id = %proj_uuid, error = %err, "Reminder schedule refresh failed on ScheduledMaintenance update");
                    }
                }
            }
        }
        invalidate_maintenance_suppression_projects(self.cache.as_ref(), &invalidated_projects)
            .await;
        for (proj_uuid, ev_ids) in anchor_by_project {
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
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let mut select = columns(&["_id", "projectId"]);
        select.insert("monitors".to_string(), json!({ "_id": true }));
        select.insert("networkSites".to_string(), json!({ "_id": true }));
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
            .await?;
        let mut events = Vec::with_capacity(rows.len());
        for row in rows {
            let id = id_of(&row, "_id");
            let project_id = id_of(&row, "projectId");
            let monitor_ids = extract_relation_ids(row.get("monitors"));
            let site_ids: Vec<Uuid> = extract_relation_ids(row.get("networkSites"))
                .into_iter()
                .filter_map(|s| Uuid::parse_str(&s).ok())
                .collect();
            if !id.is_empty() && !project_id.is_empty() {
                events.push((id, project_id, monitor_ids, site_ids));
            }
        }
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(DeletedMaintenanceEvents { events }),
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
        let Some(carried) = on_delete.carry_forward.take::<DeletedMaintenanceEvents>() else {
            return Ok(());
        };
        let deleted_set: HashSet<String> = deleted_ids
            .iter()
            .map(|id| id.to_string().to_ascii_lowercase())
            .collect();
        let mut invalidated_projects: Vec<String> = Vec::new();
        let mut tombstones_by_project: std::collections::HashMap<Uuid, Vec<Uuid>> =
            std::collections::HashMap::new();
        for (event_id, project_id, monitor_ids, site_ids) in carried.events {
            if !deleted_set.contains(&event_id.to_ascii_lowercase()) {
                continue;
            }
            invalidated_projects.push(project_id.clone());
            if let (Ok(proj_uuid), Ok(ev_uuid)) =
                (Uuid::parse_str(&project_id), Uuid::parse_str(&event_id))
            {
                tombstones_by_project
                    .entry(proj_uuid)
                    .or_default()
                    .push(ev_uuid);
            }
            if !monitor_ids.is_empty() {
                if let Err(err) = release_monitors_for_deleted_maintenance(
                    ctx,
                    self.postgres.as_ref(),
                    &project_id,
                    &monitor_ids,
                )
                .await
                {
                    error!(
                        event_id,
                        project_id,
                        error = %err,
                        "Failed releasing monitors after ScheduledMaintenance delete"
                    );
                }
            }
            if let (Some(pool), Ok(proj_uuid)) =
                (self.postgres.as_ref(), Uuid::parse_str(&project_id))
            {
                if !site_ids.is_empty() {
                    request_network_site_rollups(pool, proj_uuid, &site_ids).await;
                }
            }
        }
        invalidate_maintenance_suppression_projects(self.cache.as_ref(), &invalidated_projects)
            .await;
        for (proj_uuid, ev_ids) in tombstones_by_project {
            self.analytics
                .tombstone_deleted_records(
                    MeasuredRecordKind::ScheduledMaintenance,
                    proj_uuid,
                    &ev_ids,
                )
                .await;
        }
        Ok(())
    }
}
