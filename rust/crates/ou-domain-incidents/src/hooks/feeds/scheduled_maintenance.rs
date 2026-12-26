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

/// The events an update writes, as they were before it.
#[derive(Debug)]
struct UpdatedMaintenanceSnapshot {
    rows: Vec<PgRow>,
    /// What the update owes the events' feeds.
    owed: Arc<OwedLines>,
}

/// The columns an update writes, whole or entry by entry (`addToList`).
fn columns_written(update_by: &UpdateBy) -> PgRow {
    let mut written = update_by.data.clone();
    for list in update_by.list_changes.iter().flat_map(|lists| lists.keys()) {
        written.entry(list.clone()).or_insert(Value::Null);
    }
    written
}

/// What to read of an event, before an update and after it, of what its reminders follow: its
/// labels, which its reminder rule is matched on, its switch and its start.
fn select_for_reminders(written: &PgRow) -> Map<String, Value> {
    ["labels", "enableReminders", "startsAt"]
        .into_iter()
        .filter(|column| written.contains_key(*column))
        .map(|column| {
            let read = if column == "labels" {
                json!({ "_id": true })
            } else {
                json!(true)
            };
            (column.to_string(), read)
        })
        .collect()
}

impl ScheduledMaintenanceLifecycleHooks {
    /// Has an event's next reminder follow what an update changed. A save that changes neither its
    /// labels, nor its switch, nor its start leaves the reminder when it is: every save sends them.
    async fn reminders_follow(
        &self,
        ctx: HookContext<'_>,
        written: &PgRow,
        before: &PgRow,
        (project_id, event_id): (Uuid, Uuid),
    ) -> Result<(), DomainError> {
        let mut select = select_for_reminders(written);
        let Some(pool) = self.postgres.as_ref().filter(|_| !select.is_empty()) else {
            return Ok(());
        };
        select.insert("_id".to_string(), json!(true));
        let root = InteractionProps::root();
        let after = ctx
            .service
            .find_one_by_id(ctx.table, event_id, Some(&select), &root)
            .await?;
        let Some(after) = after else {
            return Ok(());
        };
        let labels = |row: &PgRow| -> BTreeSet<String> {
            extract_relation_ids(row.get("labels"))
                .into_iter()
                .collect()
        };
        let is_on = |row: &PgRow| to_stored_boolean(row.get("enableReminders")) != Some(false);
        let start = |row: &PgRow| row.get("startsAt").and_then(moment_of);
        // Only what was written is read again, while `before` can hold more.
        let is_read = |column: &str| select.contains_key(column);
        let is_scheduled_anew = (is_read("labels") && labels(before) != labels(&after))
            || (is_read("enableReminders") && is_on(before) != is_on(&after));
        let now = Utc::now();
        if is_scheduled_anew {
            let kind = ReminderRecordKind::ScheduledMaintenance;
            refresh_reminder_schedule(pool, kind, project_id, event_id, now).await?;
        } else if is_read("startsAt") && start(before) != start(&after) {
            follow_moved_start(pool, project_id, event_id, start(before), now).await?;
        }
        Ok(())
    }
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
    /// this server stop, or a step of the create fail.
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

    /// A step that fails is left to the event's follow-up job, and the others are done. In a
    /// create that goes on, each step does what is left of it.
    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let record = maintenance_event(&created, &on_create.create_by.props);
        let (project_id, event_id) = (record.project_id.clone(), record.id.clone());
        let is_resumed = on_create.resumed.is_some();
        let left = &on_create.steps_left;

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
                left.or_left(
                    first_state.await,
                    (),
                    "Going on with the first state failed in ScheduledMaintenance.onCreateSuccess",
                );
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
                left.leave_unless_refused(&err);
            }

            if let (Some(pool), Ok(proj_uuid), Ok(ev_uuid)) = (
                self.postgres.as_ref(),
                Uuid::parse_str(&project_id),
                Uuid::parse_str(&event_id),
            ) {
                let kind = RuleRecordKind::ScheduledMaintenance;
                left.or_left(
                    apply_owner_rules(pool, ctx.service, kind, proj_uuid, ev_uuid, Some(misc))
                        .await,
                    0,
                    "Owner rules failed on ScheduledMaintenance create",
                );
                left.or_left(
                    apply_label_rules(pool, ctx.service, kind, proj_uuid, ev_uuid).await,
                    0,
                    "Label rules failed on ScheduledMaintenance create",
                );
                left.or_left(
                    apply_runbook_rules(pool, ctx.service, kind, proj_uuid, ev_uuid).await,
                    0,
                    "Runbook rules failed on ScheduledMaintenance create",
                );
                let reminders = ReminderRecordKind::ScheduledMaintenance;
                left.or_left(
                    refresh_reminder_schedule(pool, reminders, proj_uuid, ev_uuid, Utc::now())
                        .await,
                    None,
                    "Reminder schedule refresh failed on ScheduledMaintenance create",
                );
            }

            let has_created_entry = if is_resumed {
                let written = self.feeds.has_created_entry(ctx.service, &record).await;
                left.or_left(
                    written,
                    true,
                    "What a new maintenance event's feed says could not be read",
                )
            } else {
                false
            };
            if !has_created_entry {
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

    async fn on_create_end(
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

        let written = columns_written(&update_by);
        let mut select = select_for_reminders(&written);
        select.extend(columns(&["_id", "projectId"]));
        select.extend(
            select_to_tell(WorkspaceEventType::ScheduledMaintenance, &written).unwrap_or_default(),
        );
        let rows = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
            .await?;
        let kind = WorkspaceEventType::ScheduledMaintenance;
        let owed =
            OwedLines::of_edits(kind, &written, &rows, &update_by.props).queue_with(&mut update_by);
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(UpdatedMaintenanceSnapshot { rows, owed }),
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
        SCHEDULED_MAINTENANCE_STATE
            .record_move(ctx, &on_update.update_by, updated_ids)
            .await?;
        let Some(snapshot) = on_update.carry_forward.take::<UpdatedMaintenanceSnapshot>() else {
            if let Some(tenant_id) = on_update.update_by.props.tenant_id.as_deref() {
                invalidate_maintenance_suppression_projects(self.cache.as_ref(), &[tenant_id])
                    .await;
            }
            return Ok(());
        };
        let written = columns_written(&on_update.update_by);
        let updated_set: HashSet<String> = updated_ids
            .iter()
            .map(|id| id.to_string().to_ascii_lowercase())
            .collect();
        let anchor_timestamp_changed = on_update.update_by.data.contains_key("startsAt")
            || on_update.update_by.data.contains_key("endsAt");
        let mut anchor_by_project: std::collections::HashMap<Uuid, Vec<Uuid>> =
            std::collections::HashMap::new();
        let mut invalidated_projects: Vec<String> = Vec::new();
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
            let record = WorkspaceRecord::new(
                project_id.as_str(),
                WorkspaceEventType::ScheduledMaintenance,
                id.as_str(),
            );
            snapshot.owed.tell(ctx.service, &self.feeds, &id).await;
            topic_follows_edit(&self.feeds, &record, &written).await;
            if let (Ok(project), Ok(event)) = (Uuid::parse_str(&project_id), Uuid::parse_str(&id)) {
                let event = (project, event);
                if let Err(err) = self.reminders_follow(ctx, &written, &row, event).await {
                    error!(event_id = id, project_id, error = %err, "Reminder schedule refresh failed on ScheduledMaintenance update");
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
