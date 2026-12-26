//! `ModelHooks` implementation for `Incident` and `Alert` (`RecordHooks`).

use std::collections::HashMap;

use super::*;
use crate::policy_runs::ai_holds::{release_ai_holds_in_an_outage, start_released_runs};
use ou_model_hooks::alert_feed::AlertFeedEventType;
use ou_model_hooks::incident_feed::IncidentFeedEventType;
use ou_model_hooks::record_entries::RecordEntry;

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
        // Episode membership must be changed through IncidentEpisodeMember / AlertEpisodeMember,
        // never by writing episode ID directly on update (`A4-T2-18`).
        refuse_episode_written(self.record.names(), &update_by.data, &update_by.props)?;
        // A state the update writes moves the record: held to its timeline's rule before
        // anything is written.
        self.record
            .state_written_by_update()
            .check_move(ctx, &mut update_by)
            .await?;
        let scope_changes = if self.record == Record::Incident {
            self.before_incident_update(ctx, &mut update_by).await?
        } else {
            HashMap::new()
        };
        let record_type = self.record.workspace("", "").event_type;
        let told = select_to_tell(record_type, &update_by.data);
        let is_postmortem_written =
            self.record == Record::Incident && is_postmortem_written_by(&update_by.data);
        let sev_keys = severity_keys_for(self.record);
        let sev_written = is_present(&update_by.data, &sev_keys);
        let monitor_written =
            self.record == Record::Alert && is_present(&update_by.data, &MONITOR_KEYS);
        let labels_written = update_by.data.contains_key("labels");
        let is_rule_input_written = writes_rule_input(&update_by.data, &sev_keys);
        let reminders_written = update_by.data.contains_key("enableReminders");
        let analytics_written = is_analytics_update_written(self.record, &update_by.data);
        let root_cause_written =
            self.record == Record::Incident && update_by.data.contains_key("rootCause");
        let needs_snapshot = told.is_some()
            || is_told_alone(&update_by.data)
            || is_postmortem_written
            || is_rule_input_written
            || reminders_written
            || analytics_written
            || root_cause_written
            || !scope_changes.is_empty();
        if needs_snapshot {
            let mut select = told.unwrap_or_default();
            select.extend(columns(&["_id", "projectId"]));
            if sev_written {
                select.insert(sev_keys[0].to_string(), json!(true));
            }
            if monitor_written {
                select.extend(columns(&["monitorId", "isCreatedAutomatically"]));
            }
            if labels_written {
                select.insert("labels".to_string(), json!({"_id": true}));
            }
            if reminders_written {
                select.insert("enableReminders".to_string(), json!(true));
            }
            if root_cause_written {
                select.insert("rootCause".to_string(), json!(true));
            }
            if update_by.data.contains_key("postmortemNote") {
                select.insert("postmortemNote".to_string(), json!(true));
            }
            if is_postmortem_written {
                select.insert("postmortemNote".to_string(), json!(true));
                select.insert("showPostmortemOnStatusPage".to_string(), json!(true));
                if !is_postmortem_status_written_by(&update_by.data) {
                    select.insert("postmortemStatusId".to_string(), json!(true));
                }
            }
            let before = ctx
                .service
                .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
                .await?;
            if monitor_written {
                keep_monitor_of_raised_alerts(&update_by.data, &before)?;
            }
            if (is_rule_input_written || reminders_written) && self.postgres.is_some() {
                let kind = self.record.triggered_kind();
                queue_pages_with_update(&mut update_by, kind, &before, |data, row| {
                    detect_record_rule_changes(self.record, data, Some(row))
                        .for_paging(is_rule_input_written)
                });
            }
            let owed = self
                .lines_owed_by(ctx, &update_by, &before, &scope_changes)
                .await?;
            let owed = owed.queue_with(&mut update_by);
            return Ok(OnUpdate::with_carry_forward(
                update_by,
                CarryForward::new(EditedRecords {
                    before,
                    scope_changes,
                    owed,
                }),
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
        if updated_ids.is_empty() {
            return Ok(());
        }
        let data = &on_update.update_by.data;
        let props = &on_update.update_by.props;
        let (before, scope_changes, owed) = on_update
            .carry_forward
            .take::<EditedRecords>()
            .map(|edited| (edited.before, edited.scope_changes, edited.owed))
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
            owed.tell(ctx.service, &self.feeds, &id).await;
            if self.record == Record::Incident && is_postmortem_note_changed(row, data) {
                self.take_postmortem_note_in(&record, data, props).await;
            }
            topic_follows_edit(&self.feeds, &record, data).await;
        }

        // Missed added-pages requeue (`A4-T2-18`).
        for &rec_id in updated_ids {
            if let Some(scope_change) = scope_changes.get(&rec_id.to_string()) {
                requeue_created_notification_if_added_pages_were_missed(ctx, rec_id, scope_change)
                    .await;
            }
        }

        // Advance `postmortemStatusId` automatically when `postmortemNote` or
        // `showPostmortemOnStatusPage` is updated (`IncidentService.movePostmortemStatusAfterUpdate`,
        // #16424): Not Started -> Draft on first note, -> Completed on status-page publish,
        // unless the update explicitly wrote `postmortemStatusId` / `postmortemStatus`.
        if self.record == Record::Incident
            && is_postmortem_written_by(data)
            && !is_postmortem_status_written_by(data)
        {
            let mut statuses_by_project: HashMap<String, Vec<PgRow>> = HashMap::new();
            for &rec_id in updated_ids {
                let rec_id_str = rec_id.to_string();
                let before_row = before
                    .iter()
                    .find(|row| id_of(row, "_id").eq_ignore_ascii_case(&rec_id_str));
                let Some(project_id) = project_of(&rec_id_str) else {
                    continue;
                };
                if let Err(err) = move_postmortem_status_after_update(
                    ctx,
                    rec_id,
                    &project_id,
                    data,
                    before_row,
                    &mut statuses_by_project,
                )
                .await
                {
                    tracing::error!(
                        incident_id = %rec_id,
                        project_id = %project_id,
                        error = %err,
                        "Moving the postmortem's status failed in IncidentService.onUpdateSuccess"
                    );
                }
            }
        }

        // A state the update wrote is a change of the record's state, recorded on its timeline.
        self.record
            .state_written_by_update()
            .record_move(ctx, &on_update.update_by, updated_ids)
            .await?;

        self.apply_post_update_rules_and_reminders(ctx, &on_update.update_by, &before, updated_ids)
            .await;
        self.emit_post_update_analytics(ctx, &on_update.update_by, &before, updated_ids)
            .await;
        // An open record that OneUptime AI found linked to nothing gets its fix once it is linked.
        if let Some(pool) = &self.postgres {
            let entity = self.record.rule_entity();
            ou_ai::decide_again_after_linking(pool, entity, data, updated_ids).await;
        }
        Ok(())
    }

    /// The project's privacy rules say whether the record is private before it is there
    /// (`IncidentPrivacyRuleEngineService`, `AlertPrivacyRuleEngineService`). Its follow-up job
    /// goes with it, in one write, and goes on with the create should this server stop, or a step
    /// of the create fail.
    async fn on_create_permitted(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
    ) -> Result<(), DbError> {
        let (_, rule_kind) = self.record.feed_and_rules();
        ask_privacy_rules(self.postgres.as_ref(), rule_kind, &mut on_create.create_by).await;
        let carried = on_create.carry_forward.get::<CarriedIncidentAlerts>();
        let handed_on = carried.map_or(Value::Null, |alerts| json!(alerts));
        let kind = self.record.workspace("", "").event_type;
        queue_follow_up_with_record(on_create, kind, handed_on);
        Ok(())
    }

    /// Node's `onCreateSuccess`, in its chain's order: what is left of its privacy rules, the
    /// record's first state, what a monitor handed over with it, linked alerts, the owners its
    /// create named, its created feed item, its owners' "Created" notification let go, its on-call
    /// rules and policies' real pages, and episode grouping. A step that fails is left to the
    /// record's follow-up job, and the others are done. In a create that goes on, each step does
    /// what is left of it.
    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        mut created: PgRow,
    ) -> Result<PgRow, DbError> {
        let names = self.record.names();
        let carried_alerts = on_create.take_handed_on::<CarriedIncidentAlerts>();
        let is_resumed = on_create.resumed.is_some();
        let record_id = id_of(&created, "_id");
        let project_id = id_of(&created, "projectId");
        let record = self.record.workspace(&project_id, &record_id);
        let new_alert = Uuid::parse_str(&record_id)
            .ok()
            .filter(|_| self.record == Record::Alert)
            .map(NewAlert::start);
        // A record that notifies people, for whoever runs OneUptime (`recordTrigger`).
        if !is_resumed {
            count_record_trigger(
                self.postgres.as_ref(),
                self.record,
                &created,
                &on_create.create_by.data,
            )
            .await;
        }
        // What the create says about the record waits for its Created message in its channels.
        let kept = record_follow_up::keep(self.postgres.as_ref(), &record);
        settle_privacy(
            ctx,
            self.postgres.as_ref(),
            self.record.feed_and_rules(),
            &record,
            on_create,
            &mut created,
        )
        .await;
        let (create_by, left) = (&on_create.create_by, &on_create.steps_left);
        let first_state = first_state(
            ctx,
            self.record,
            &created,
            &create_by.props,
            is_resumed.then_some(&self.feeds),
        )
        .await;
        left.or_left(
            first_state,
            (),
            &format!(
                "Handle {} state change failed in {}.onCreateSuccess",
                names.noun, names.service
            ),
        );
        // What a monitor adds, in Node's order (`applyToIncident`, `applyToAlert`): what the rules
        // on an OpenStack project or domain it reaches add, then - for an incident - the member
        // roles. Who is to be told of an OpenStack part is owed with the incident
        // (`ou_domain_core::openstack_notice_writer`).
        finish_open_stack_rules(
            ctx,
            self.postgres.as_ref(),
            self.record,
            (&project_id, &record_id),
            on_create,
        )
        .await;
        if self.record == Record::Alert {
            let postgres = self.postgres.as_ref();
            write_down_data_alert(ctx, postgres, &record_id, &project_id, on_create).await;
        }
        if self.record == Record::Incident {
            add_member_roles(ctx, &record_id, &project_id, on_create).await;
        }
        if let Some(alerts) = carried_alerts {
            let pool = self.postgres.as_ref();
            apply_carried_incident_alerts(ctx, pool, &self.feeds, &created, on_create, &alerts)
                .await;
        }
        // Told of it as owners added only when OneUptime's own write asks (`notifyOwners`).
        let misc = with_owners_of_device(self.postgres.as_ref(), &project_id, on_create).await;
        let notifies = create_by.props.is_root && misc.get("notifyOwners") == Some(&json!(true));
        let (picks, props) = (names.owner_picks(), &create_by.props);
        let owners = add_owners(
            ctx,
            picks,
            &record_id,
            &project_id,
            &misc,
            props,
            Some(!notifies),
        );
        if let Err(error) = owners.await {
            tracing::error!(
                "Add owners failed in {}.onCreateSuccess: {error}",
                names.service
            );
            left.leave_unless_refused(&error);
        }

        let parsed_uuids = self.postgres.as_ref().and_then(|pool| {
            let proj = Uuid::parse_str(&project_id).ok()?;
            let rec = Uuid::parse_str(&record_id).ok()?;
            Some((pool, proj, rec))
        });

        let starting_stage = match parsed_uuids {
            Some((pool, proj_uuid, _)) => {
                let state_id = id_of(&created, names.state_keys[0]);
                resolve_created_starting_stage(pool, names, proj_uuid, &state_id, left).await
            }
            None => StartingStage::Open,
        };

        // Label rules -> owner rules -> monitor pause & SLA (incidents) -> reminder schedule.
        if let Some((pool, proj_uuid, rec_uuid)) = parsed_uuids {
            self.apply_post_create_rules_and_sla(
                ctx,
                pool,
                names,
                proj_uuid,
                rec_uuid,
                &created,
                on_create,
                starting_stage,
            )
            .await;
        }

        let has_created_entry = if is_resumed {
            let written = self.feeds.has_created_entry(ctx.service, &record).await;
            left.or_left(written, true, WHAT_FEED_SAYS_UNREAD)
        } else {
            false
        };
        if !has_created_entry {
            self.feeds
                .write_created(ctx.service, &record, &create_by.props)
                .await;
        }

        if let Some(alert) = &new_alert {
            alert.rules_read_owners();
        }
        let (is_quiet, not_opened) = if let Some((pool, proj_uuid, rec_uuid)) = parsed_uuids {
            self.page_and_group_created(
                ctx,
                pool,
                names,
                &project_id,
                proj_uuid,
                rec_uuid,
                &created,
                on_create,
                starting_stage,
            )
            .await
        } else {
            release_created_notification(self.postgres.as_ref(), names, &created).await;
            (false, None)
        };
        if let (true, Some((pool, proj_uuid, rec_uuid))) =
            (new_alert.is_some_and(NewAlert::finish), parsed_uuids)
        {
            let change = RecordChange {
                kind: TriggeredRecordKind::Alert,
                project_id: proj_uuid,
                record_id: rec_uuid,
                changed: Changed::Owners,
            };
            let feed = run_feed(pool, ctx, &self.feeds, self.cache.as_deref());
            let job = change.job(Uuid::new_v4());
            change.page_now(feed, &self.run_starter, &job).await;
        }
        // What was queued and decided before the create ended stands.
        let begun = match parsed_uuids {
            Some((pool, _, rec_uuid))
                if is_resumed && starting_stage != StartingStage::Resolved =>
            {
                let begun = AiBegun::of(pool, self.record, rec_uuid).await;
                let nothing_twice = AiBegun {
                    is_investigation_queued: true,
                    is_decided: true,
                };
                left.or_left(
                    begun,
                    nothing_twice,
                    "What OneUptime AI began for a new record could not be read",
                )
            }
            _ => AiBegun::default(),
        };
        on_create.carry_forward = CarryForward::new(CreatedRecord {
            stage: starting_stage,
            begun,
            done: StepsDone { kept, is_quiet },
            not_opened,
        });
        Ok(created)
    }

    /// The rest of a create, which waits until the creator owns the record as Node's does: an
    /// incident that a rule declares from an alert takes the alert's owners, and the notification
    /// rules its channels are opened by may ask who owns the record.
    async fn after_create_owners(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: &PgRow,
    ) {
        let Some(carried) = on_create.carry_forward.get_mut::<CreatedRecord>() else {
            return;
        };
        let (stage, begun) = (carried.stage, std::mem::take(&mut carried.begun));
        let (project_id, record_id) = (id_of(created, "projectId"), id_of(created, "_id"));
        // One whose privacy rules are still to be read waits for them.
        if stage == StartingStage::Resolved || !is_privacy_open(&on_create.create_by) {
            if let (Some(pool), Ok(project_uuid), Ok(record_uuid)) = (
                self.postgres.as_ref(),
                Uuid::parse_str(&project_id),
                Uuid::parse_str(&record_id),
            ) {
                let record = (project_uuid, record_uuid);
                if stage == StartingStage::Resolved {
                    self.say_why_not_investigated(pool, record, on_create).await;
                } else {
                    self.run_rules_that_follow_up(ctx, pool, record, begun, on_create)
                        .await;
                }
            }
        }
        if self.record == Record::Alert && stage != StartingStage::Resolved {
            self.check_incidents_again(&project_id, &record_id).await;
        }
    }

    async fn on_create_end(&self, ctx: HookContext<'_>, on_create: &mut OnCreate, created: &PgRow) {
        let Some(CreatedRecord {
            done, not_opened, ..
        }) = on_create.carry_forward.take()
        else {
            return;
        };
        let record = self
            .record
            .workspace(&id_of(created, "projectId"), &id_of(created, "_id"));
        if let Some(said) = not_opened {
            self.tell_not_opened(ctx, &record, on_create, said).await;
        }
        on_create.carry_forward = CarryForward::new(done);
        record_follow_up::let_go_when_done(self.postgres.as_ref(), &record, on_create).await;
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let mut select = match self.record {
            Record::Incident => columns(&["_id", "projectId", "holdsMonitors"]),
            Record::Alert => columns(&["_id", "projectId"]),
        };
        if self.record == Record::Incident {
            select.insert("monitors".to_string(), json!({"_id": true}));
        }
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
            .await?;

        let ids = rows.iter().map(|row| Uuid::parse_str(&id_of(row, "_id")));
        let ids: Vec<Uuid> = ids.filter_map(Result::ok).collect();
        let is_incident = self.record == Record::Incident;
        let counted =
            (self.postgres.as_ref()).map(|_| Arc::new(CountedWithout::deleted(is_incident, ids)));
        if let Some(counted) = &counted {
            delete_by.reads.push(counted.clone());
        }

        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(RecordDeleteCarry { rows, counted }),
        ))
    }

    /// The workflows of the episodes that count one less hear of a delete for good, too.
    async fn on_hard_delete_success(
        &self,
        _ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        _deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let carried = on_delete.carry_forward.take::<RecordDeleteCarry>();
        if let Some(counted) = carried.and_then(|carry| carry.counted) {
            counted.tell().await;
        }
        Ok(())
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

        // 2. Soft-delete orphaned episode members, tell of the episodes counted again without them,
        //    and cancel active on-call runs triggered by the deleted incidents/alerts.
        if let Some(ref pool) = self.postgres {
            let (member_table, member_rec_col, run_col, noun) = match self.record {
                Record::Incident => (
                    "IncidentEpisodeMember",
                    "incidentId",
                    "triggeredByIncidentId",
                    "incident",
                ),
                Record::Alert => (
                    "AlertEpisodeMember",
                    "alertId",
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

            // Their episodes, counted again without them (`findEpisodesOfIncidents`).
            let counted = carried.as_ref().and_then(|carry| carry.counted.as_ref());
            if let Some(counted) = counted {
                for episode in counted.tell().await {
                    // Its title may say how many it has.
                    self.feeds
                        .workspace_messaging
                        .refresh_channel_topic(&episode)
                        .await;
                }
            }

            cancel_active_on_call_runs_for_records(pool, run_col, deleted_ids, noun).await;
        }

        // 3. Tombstone ClickHouse analytics & measurement points for deleted records (`A4-T2-04`).
        if let Some(ref carry) = carried {
            let mut by_project: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
            for row in &carry.rows {
                let rec_id_str = id_of(row, "_id");
                if !deleted_set.contains(&rec_id_str.to_lowercase()) {
                    continue;
                }
                if let (Ok(proj_uuid), Ok(rec_uuid)) = (
                    Uuid::parse_str(&id_of(row, "projectId")),
                    Uuid::parse_str(&rec_id_str),
                ) {
                    by_project.entry(proj_uuid).or_default().push(rec_uuid);
                }
            }
            let measured_kind = self.record.measured_kind();
            for (proj_uuid, rec_ids) in by_project {
                self.analytics
                    .tombstone_deleted_records(measured_kind, proj_uuid, &rec_ids)
                    .await;
            }
        }

        Ok(())
    }

    /// When somebody was first paged about the record is a moment a measurement starts or ends
    /// at.
    async fn on_bookkeeping_written(
        &self,
        ctx: HookContext<'_>,
        project_id: Uuid,
        ids: &[Uuid],
        columns: &[&str],
    ) {
        if columns.contains(&"firstPagedAt") {
            let kind = self.record.measured_kind();
            self.analytics
                .refresh_measurements_and_metrics(ctx.service, kind, project_id, ids)
                .await;
        }
    }
}

/// Whether an update writes back what is in the postmortem editor. Its note is told once, when the
/// editing session closes, and the editor holds it already. Only the props say so, which the server
/// sets. What a request sends beside its change (`miscDataProps`) is its caller's to write: a mark
/// there would let anybody who may edit an incident change its postmortem with nothing said.
fn is_written_by_postmortem_editor(props: &InteractionProps) -> bool {
    props.write_source == Some(WriteSource::PostmortemEditor)
}

fn postmortem_note_in(written: &PgRow) -> &str {
    let note = written.get("postmortemNote").and_then(Value::as_str);
    note.unwrap_or_default()
}

impl RecordHooks {
    /// What an update of the records that were `before` owes their feeds and channels: what it
    /// changes of each, and of an incident that its postmortem note reads differently now
    /// (`IncidentService.applyPostmortemUpdate`) and which status pages it is shown on.
    async fn lines_owed_by(
        &self,
        ctx: HookContext<'_>,
        update_by: &UpdateBy,
        before: &[PgRow],
        scope_changes: &HashMap<String, StatusPageScopeCarry>,
    ) -> Result<OwedLines, DbError> {
        let (written, props) = (&update_by.data, &update_by.props);
        let record_type = self.record.workspace("", "").event_type;
        let mut owed = OwedLines::of_edits(record_type, written, before, props);
        if self.record != Record::Incident {
            return Ok(owed);
        }
        for row in before {
            let incident = self
                .record
                .workspace(&id_of(row, "projectId"), &id_of(row, "_id"));
            if is_postmortem_note_changed(row, written) && !is_written_by_postmortem_editor(props) {
                let note = js::trim(postmortem_note_in(written));
                let has_note = !note.trim().is_empty();
                owed.add(&incident, Says::PostmortemNote { has_note }, props);
            }
            if let Some(change) = scope_changes.get(&incident.id.to_lowercase()) {
                let dashboard_url = &self.feeds.dashboard_url;
                let project_id = &incident.project_id;
                if let Some(markdown) =
                    status_page_scope_markdown(ctx, dashboard_url, project_id, change).await?
                {
                    owed.add(&incident, Says::EditedAs { markdown }, props);
                }
            }
        }
        Ok(owed)
    }

    /// Has the postmortem as people are editing it take in a note that was written past the
    /// editor, without holding the update up.
    async fn take_postmortem_note_in(
        &self,
        incident: &WorkspaceRecord,
        written: &PgRow,
        props: &InteractionProps,
    ) {
        if is_written_by_postmortem_editor(props) {
            return;
        }
        let note = postmortem_note_in(written);
        if let Some(merge) = &self.postmortem_external_note_change {
            in_the_background(merge(
                incident.project_id.clone(),
                incident.id.clone(),
                note.to_string(),
            ))
            .await;
        }
    }

    async fn emit_post_update_analytics(
        &self,
        ctx: HookContext<'_>,
        update_by: &UpdateBy,
        before: &[PgRow],
        updated_ids: &[Uuid],
    ) {
        let data = &update_by.data;
        let sev_keys = severity_keys_for(self.record);
        let sev_written = self.record == Record::Incident && is_present(data, &sev_keys);
        let anchor_written = is_analytics_update_written(self.record, data);
        let postmortem_posted_at = if self.record == Record::Incident {
            data.get("postmortemPostedAt").and_then(moment_of)
        } else {
            None
        };
        if !anchor_written && !sev_written && postmortem_posted_at.is_none() {
            return;
        }
        let measured_kind = self.record.measured_kind();
        let mut refresh_by_project: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
        for &rec_id in updated_ids {
            let rec_id_str = rec_id.to_string();
            let before_row = before
                .iter()
                .find(|row| id_of(row, "_id").eq_ignore_ascii_case(&rec_id_str));
            let Some(proj_uuid) = before_row
                .map(|row| id_of(row, "projectId"))
                .filter(|pid| !pid.is_empty())
                .or_else(|| update_by.props.tenant_id.clone())
                .and_then(|s| Uuid::parse_str(&s).ok())
            else {
                continue;
            };
            if anchor_written {
                refresh_by_project
                    .entry(proj_uuid)
                    .or_default()
                    .push(rec_id);
            }
            if sev_written {
                if let Some(after_sev_str) =
                    read_consistent(data, &sev_keys, "Severity").ok().flatten()
                {
                    let changed = before_row.is_none_or(|row| {
                        !id_of(row, sev_keys[0]).eq_ignore_ascii_case(&after_sev_str)
                    });
                    if changed {
                        if let Ok(sev_uuid) = Uuid::parse_str(&after_sev_str) {
                            self.analytics
                                .record_incident_severity_change(proj_uuid, rec_id, sev_uuid)
                                .await;
                        }
                    }
                }
            }
            if let Some(posted_at) = postmortem_posted_at {
                self.analytics
                    .record_incident_milestone_metric(
                        proj_uuid,
                        rec_id,
                        IncidentAnalyticsMilestone::PostmortemPosted { posted_at },
                    )
                    .await;
            }
        }
        for (proj_uuid, rec_ids) in refresh_by_project {
            self.analytics
                .refresh_measurements_and_metrics(ctx.service, measured_kind, proj_uuid, &rec_ids)
                .await;
        }
    }

    async fn apply_post_update_rules_and_reminders(
        &self,
        ctx: HookContext<'_>,
        update_by: &UpdateBy,
        before: &[PgRow],
        updated_ids: &[Uuid],
    ) {
        let affects_on_call_rules =
            writes_rule_input(&update_by.data, &severity_keys_for(self.record));
        if !affects_on_call_rules && !update_by.data.contains_key("enableReminders") {
            return;
        }
        let Some(ref pool) = self.postgres else {
            return;
        };
        for &rec_id in updated_ids {
            let rec_id_str = rec_id.to_string();
            let before_row = before
                .iter()
                .find(|row| id_of(row, "_id").eq_ignore_ascii_case(&rec_id_str));
            let Some(proj_uuid) = before_row
                .map(|row| id_of(row, "projectId"))
                .filter(|pid| !pid.is_empty())
                .or_else(|| update_by.props.tenant_id.clone())
                .and_then(|s| Uuid::parse_str(&s).ok())
            else {
                continue;
            };
            let changes = detect_record_rule_changes(self.record, &update_by.data, before_row);

            if let Some(changed) = changes.for_paging(affects_on_call_rules) {
                let change = RecordChange {
                    kind: self.record.triggered_kind(),
                    project_id: proj_uuid,
                    record_id: rec_id,
                    changed,
                };
                let feed = run_feed(pool, ctx, &self.feeds, self.cache.as_deref());
                page_for_update(feed, &self.run_starter, change, update_by).await;
            }
            if affects_on_call_rules {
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

    #[allow(clippy::too_many_arguments)]
    async fn apply_post_create_rules_and_sla(
        &self,
        ctx: HookContext<'_>,
        pool: &PgPool,
        names: &Names,
        proj_uuid: Uuid,
        rec_uuid: Uuid,
        created: &PgRow,
        on_create: &OnCreate,
        stage: StartingStage,
    ) {
        let is_resumed = on_create.resumed.is_some();
        let left = &on_create.steps_left;
        let (_, rule_kind) = self.record.feed_and_rules();
        let reminder_kind = match self.record {
            Record::Incident => ReminderRecordKind::Incident,
            Record::Alert => ReminderRecordKind::Alert,
        };
        left.or_left(
            apply_owner_rules(
                pool,
                ctx.service,
                rule_kind,
                proj_uuid,
                rec_uuid,
                Some(&on_create.create_by.misc_data_props),
            )
            .await,
            0,
            &format!("Owner rules failed in {}.onCreateSuccess", names.service),
        );
        left.or_left(
            apply_label_rules(pool, ctx.service, rule_kind, proj_uuid, rec_uuid).await,
            0,
            &format!("Label rules failed in {}.onCreateSuccess", names.service),
        );
        let now = Utc::now();
        if self.record == Record::Incident && stage != StartingStage::Resolved {
            let declared_at = created.get("declaredAt").and_then(moment_of);
            let applied = apply_monitors_on_incident_create(
                ctx.service,
                pool,
                proj_uuid,
                rec_uuid,
                declared_at,
                &on_create.create_by.props,
            );
            left.or_left(
                applied.await,
                (),
                "Applying monitor pause/status failed in IncidentService.onCreateSuccess",
            );
        }
        // An incident that moved on before its create did has its SLA all the same: it says when
        // the incident was answered and resolved.
        let declared_in = match self.record {
            Record::Incident if is_resumed => {
                let state_id = left.or_left(
                    first_state_of(ctx, names, &id_of(created, "_id")).await,
                    None,
                    "The first state of a new incident could not be read",
                );
                match state_id {
                    Some(id) => {
                        resolve_created_starting_stage(pool, names, proj_uuid, &id, left).await
                    }
                    None => stage,
                }
            }
            _ => stage,
        };
        if self.record == Record::Incident && declared_in != StartingStage::Resolved {
            left.or_left(
                start_sla_for_incident(pool, ctx.service, proj_uuid, rec_uuid).await,
                None,
                "Starting SLA failed in IncidentService.onCreateSuccess",
            );
            let state_id = Uuid::parse_str(&id_of(created, names.state_keys[0]));
            if let (Ok(state_uuid), false) = (state_id, is_resumed) {
                let starts_at = created.get("declaredAt").and_then(moment_of).unwrap_or(now);
                or_logged(
                    on_incident_state_changed_sla(pool, proj_uuid, rec_uuid, state_uuid, starts_at)
                        .await,
                    (),
                    "Syncing starting SLA state failed in IncidentService.onCreateSuccess",
                );
            }
        }
        left.or_left(
            refresh_reminder_schedule(pool, reminder_kind, proj_uuid, rec_uuid, now).await,
            None,
            &format!(
                "Refreshing reminder schedule failed in {}.onCreateSuccess",
                names.service
            ),
        );
    }

    /// The secret private records' grouping keys are made with.
    fn grouping_secret<'a>(&'a self, ctx: &HookContext<'a>) -> &'a str {
        if self.encryption_secret.is_empty() {
            ctx.service.encryption_secret()
        } else {
            self.encryption_secret.as_str()
        }
    }

    /// Pages the on-call policies of a record just created and groups it into an episode. Whether
    /// it is quiet: an alert whose grouping rule tells of its episode instead. And what its feed
    /// says once nothing tries again, where its rule could not open an episode for it. One whose
    /// privacy rules are still to be read is put in none yet, and pages for itself.
    #[allow(clippy::too_many_arguments)]
    async fn page_and_group_created(
        &self,
        ctx: HookContext<'_>,
        pool: &PgPool,
        names: &Names,
        project_id: &str,
        proj_uuid: Uuid,
        rec_uuid: Uuid,
        created: &PgRow,
        on_create: &OnCreate,
        stage: StartingStage,
    ) -> (bool, Option<String>) {
        let is_resumed = on_create.resumed.is_some();
        let left = &on_create.steps_left;
        let creator = creator_to_own(&on_create.create_by.props);
        let is_grouped = stage != StartingStage::Resolved && !is_privacy_open(&on_create.create_by);
        let effective_secret = self.grouping_secret(&ctx);
        let grouping_options = PgGroupingOptions {
            may_open_episode: stage == StartingStage::Open,
            is_resumed,
        };
        let (mut is_quiet, mut not_opened) = (false, None);
        match self.record {
            Record::Incident => {
                release_created_notification(self.postgres.as_ref(), names, created).await;
                let scheduled = schedule_on_call_policies_for_new_record(
                    pool,
                    &self.first_responder,
                    TriggeredRecordKind::Incident,
                    proj_uuid,
                    rec_uuid,
                    creator,
                )
                .await;
                if let Ok(scheduled) = &scheduled {
                    let feed = run_feed(pool, ctx, &self.feeds, self.cache.as_deref());
                    let incident = (TriggeredRecordKind::Incident, proj_uuid, rec_uuid);
                    start_runs(feed, &self.run_starter, incident, created, scheduled).await;
                }
                or_logged(
                    scheduled.map(|_| ()),
                    (),
                    "On-call policy scheduling failed in IncidentService.onCreateSuccess",
                );
                if is_grouped {
                    let grouped = group_record_in_postgres_with_grouping_options(
                        ctx.service,
                        pool,
                        effective_secret,
                        EpisodeKind::Incident,
                        proj_uuid,
                        rec_uuid,
                        grouping_options,
                    )
                    .await;
                    if let Err(failure) = &grouped {
                        not_opened = failure.in_feed_of(names.noun);
                    }
                    let outcome = left.or_left(
                        grouped.map(|(outcome, _)| Some(outcome)),
                        None,
                        "Episode grouping failed in IncidentService.onCreateSuccess",
                    );
                    if let Some(GroupingOutcome::CreatedEpisode {
                        episode_id,
                        rule_id,
                        ..
                    }) = &outcome
                    {
                        episode_roles::give_grouping_rule_roles(
                            ctx, project_id, episode_id, rule_id, left,
                        )
                        .await;
                    }
                    if outcome.is_some_and(|outcome| may_have_reopened(&outcome, is_resumed)) {
                        self.page_reopened_episode(ctx, pool, (proj_uuid, rec_uuid), created)
                            .await;
                    }
                }
            }
            Record::Alert => {
                let suppress_notifications = if is_grouped {
                    let grouped = group_record_in_postgres_with_grouping_options(
                        ctx.service,
                        pool,
                        effective_secret,
                        EpisodeKind::Alert,
                        proj_uuid,
                        rec_uuid,
                        grouping_options,
                    )
                    .await;
                    match grouped {
                        Ok((outcome, suppress)) => {
                            let alert = (proj_uuid, rec_uuid);
                            let is_paged = !may_have_reopened(&outcome, is_resumed)
                                || self.page_reopened_episode(ctx, pool, alert, created).await;
                            suppress && is_paged
                        }
                        Err(failure) => {
                            tracing::error!(
                                "Episode grouping failed in AlertService.onCreateSuccess: {failure}"
                            );
                            not_opened = failure.in_feed_of(names.noun);
                            left.leave_unless_refused(&failure);
                            false
                        }
                    }
                } else {
                    false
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
                        left.leave();
                    }
                    left.or_left(
                        leave_paging_to_episode(
                            ctx.service,
                            &self.feeds,
                            pool,
                            (proj_uuid, rec_uuid),
                            creator,
                        )
                        .await,
                        (),
                        "Leaving an alert's pages to its episode failed in AlertService.onCreateSuccess",
                    );
                } else {
                    release_created_notification(self.postgres.as_ref(), names, created).await;
                    let scheduled = schedule_on_call_policies_for_new_record(
                        pool,
                        &self.first_responder,
                        TriggeredRecordKind::Alert,
                        proj_uuid,
                        rec_uuid,
                        creator,
                    )
                    .await;
                    if let Ok(scheduled) = &scheduled {
                        let feed = run_feed(pool, ctx, &self.feeds, self.cache.as_deref());
                        let alert = (TriggeredRecordKind::Alert, proj_uuid, rec_uuid);
                        start_runs(feed, &self.run_starter, alert, created, scheduled).await;
                    }
                    or_logged(
                        scheduled.map(|_| ()),
                        (),
                        "On-call policy scheduling failed in AlertService.onCreateSuccess",
                    );
                }
            }
        }
        if stage != StartingStage::Resolved {
            self.let_held_pages_go_in_an_outage(ctx, pool, proj_uuid)
                .await;
        }
        (is_quiet, not_opened)
    }

    /// A new record that is not over: with enough others just before it, that looks like an outage,
    /// and people take every page that OneUptime AI holds in the project.
    async fn let_held_pages_go_in_an_outage(
        &self,
        ctx: HookContext<'_>,
        pool: &PgPool,
        project_id: Uuid,
    ) {
        let released = or_logged(
            release_ai_holds_in_an_outage(pool, project_id, Utc::now()).await,
            Vec::new(),
            &format!(
                "Outage check failed in {}.onCreateSuccess",
                self.record.names().service
            ),
        );
        let feed = run_feed(pool, ctx, &self.feeds, self.cache.as_deref());
        start_released_runs(feed, &self.run_starter, released).await;
    }

    /// Runs the on-call policies again of the episode that a grouping rule opened again for the new
    /// `record`, if it did. Says whether the episode pages all of them: where one could not be
    /// started, an alert does not leave its pages to the episode. The record's follow-up job starts
    /// those that are left.
    async fn page_reopened_episode(
        &self,
        ctx: HookContext<'_>,
        pool: &PgPool,
        record: (Uuid, Uuid),
        created: &PgRow,
    ) -> bool {
        let kind = match self.record {
            Record::Incident => TriggeredRecordKind::Incident,
            Record::Alert => TriggeredRecordKind::Alert,
        };
        let (project_id, record_id) = record;
        match schedule_on_call_policies_of_reopened_episode(pool, kind, record).await {
            Ok(Some(episode)) => {
                let feed = run_feed(pool, ctx, &self.feeds, self.cache.as_deref());
                let reopened = (episode.kind, project_id, episode.id);
                start_runs(
                    feed,
                    &self.run_starter,
                    reopened,
                    created,
                    &episode.scheduled,
                )
                .await;
                episode.scheduled.not_started == 0
            }
            Ok(None) => true,
            Err(error) => {
                tracing::error!(
                    %project_id,
                    %record_id,
                    %error,
                    "the on-call policies of the episode that a grouping rule opened again for a \
                     new record did not start"
                );
                false
            }
        }
    }

    /// The rules that act on a record once its owners are known: those that declare an incident
    /// from an alert, those that run a runbook, and those that investigate it with AI and fix it.
    /// Each is on its own: one that fails is left to the record's follow-up job. What AI has
    /// `begun` is not begun again.
    async fn run_rules_that_follow_up(
        &self,
        ctx: HookContext<'_>,
        pool: &PgPool,
        (project_id, record_id): (Uuid, Uuid),
        begun: AiBegun,
        on_create: &OnCreate,
    ) {
        let left = &on_create.steps_left;
        let service = self.record.names().service;
        let (_, rule_kind) = self.record.feed_and_rules();
        if self.record == Record::Alert {
            left.or_left(
                evaluate_alert_incident_rules(
                    pool,
                    ctx.service,
                    self.grouping_secret(&ctx),
                    &self.feeds.dashboard_url,
                    project_id,
                    record_id,
                    Utc::now(),
                )
                .await,
                AlertIncidentRuleResult::NoRuleMatched,
                "Alert-to-incident rules failed in AlertService.onCreateSuccess",
            );
        }
        left.or_left(
            apply_runbook_rules(pool, ctx.service, rule_kind, project_id, record_id).await,
            0,
            &format!("Runbook rules failed in {service}.onCreateSuccess"),
        );

        let entity = self.record.rule_entity();
        if on_create.resumed.is_some() {
            left.or_left(
                ou_ai::take_back_failed_start(pool, entity, record_id).await,
                (),
                "Trying again to investigate a new record failed",
            );
        }
        let admission = self.project_llm.get();
        let investigation = ou_ai::trigger_investigation_on_create(
            pool,
            admission.as_deref(),
            project_id,
            entity.name(),
            record_id,
        )
        .await;
        let investigation = left.or_left(
            investigation.map(Some),
            None,
            &format!("AI investigation trigger failed in {service}.onCreateSuccess"),
        );
        let is_investigation_queued = investigation.as_ref().is_some_and(|it| it.is_queued());
        let has_failed = investigation.is_none_or(|it| it.could_not_be_queued());
        if has_failed {
            left.leave();
        }
        // The rules that fix it wait for its investigation, when one was queued, and while one that
        // could not be started is tried again.
        if begun.is_decided || (has_failed && !is_last_try(&on_create.create_by)) {
            return;
        }
        left.or_left(
            ou_ai::apply_rules_to_new_record(
                pool,
                project_id,
                entity,
                record_id,
                is_investigation_queued || begun.is_investigation_queued,
            )
            .await,
            (),
            &format!("Auto-remediation rule evaluation failed in {service}.onCreateSuccess"),
        );
    }
}

impl RecordHooks {
    /// A record created resolved was over before it was recorded: nothing is investigated, and
    /// its AI card says that this is why, or what stops OneUptime AI for the whole project.
    async fn say_why_not_investigated(
        &self,
        pool: &PgPool,
        (project_id, record_id): (Uuid, Uuid),
        on_create: &OnCreate,
    ) {
        let kind = self.record.rule_entity().name();
        let admission = self.project_llm.get();
        on_create.steps_left.or_left(
            ou_ai::trigger_investigation_on_create(
                pool,
                admission.as_deref(),
                project_id,
                kind,
                record_id,
            )
            .await
            .map(|_| ()),
            (),
            &format!("Why a resolved {kind} is not investigated could not be recorded"),
        );
    }

    /// Has OneUptime AI investigate the open incidents on the infrastructure of a new alert once
    /// more, with that alert in hand. When that fails it is logged: the alert itself is done.
    async fn check_incidents_again(&self, project_id: &str, alert_id: &str) {
        let (Some(pool), Ok(project_id), Ok(alert_id)) = (
            self.postgres.as_ref(),
            Uuid::parse_str(project_id),
            Uuid::parse_str(alert_id),
        ) else {
            return;
        };
        let admission = self.project_llm.get();
        or_logged(
            ou_ai::check_incidents_again(pool, admission.as_deref(), project_id, alert_id).await,
            Vec::new(),
            "Checking the incidents of a new alert again failed in AlertService.onCreateSuccess",
        );
    }

    /// Writes `said` in the feed of a new record whose grouping rule could not open an episode for
    /// it, unless the create goes on: that groups the record again. No channel hears of it: it is
    /// about the project's setup. A create that goes on finds what one before it wrote.
    async fn tell_not_opened(
        &self,
        ctx: HookContext<'_>,
        record: &WorkspaceRecord,
        on_create: &OnCreate,
        said: String,
    ) {
        let left = &on_create.steps_left;
        if left.are_any() && !is_last_try(&on_create.create_by) {
            return;
        }
        let event_type = match self.record {
            Record::Incident => IncidentFeedEventType::EPISODE_NOT_OPENED.as_str(),
            Record::Alert => AlertFeedEventType::EPISODE_NOT_OPENED.as_str(),
        };
        let is_told = if on_create.resumed.is_some() {
            let told = self
                .feeds
                .has_entry(ctx.service, record, event_type, |_| true)
                .await;
            left.or_left(told, true, WHAT_FEED_SAYS_UNREAD)
        } else {
            false
        };
        let entry = RecordEntry::new(event_type, said).color(RED_500);
        if !is_told && !self.feeds.write(ctx.service, record, entry).await {
            left.leave();
        }
    }
}

/// What a create hands to [`ModelHooks::after_create_owners`] and [`ModelHooks::on_create_end`].
struct CreatedRecord {
    stage: StartingStage,
    begun: AiBegun,
    done: StepsDone,
    /// What its feed says once nothing tries again: its rule could not open an episode for it.
    not_opened: Option<String>,
}

/// What OneUptime AI had begun for a record before its create ended.
#[derive(Default)]
struct AiBegun {
    /// An investigation of it waits or runs.
    is_investigation_queued: bool,
    /// The rules that fix it have decided.
    is_decided: bool,
}

impl AiBegun {
    async fn of(pool: &PgPool, record: Record, id: Uuid) -> Result<Self, DbError> {
        let store = PgAiPipelinesStore::new(pool.clone());
        let kind = record.rule_entity().name().to_ascii_lowercase();
        let id = id.to_string();
        let decision = store
            .find_latest_remediation_decision_for_subject(&kind, &id)
            .await?;
        Ok(Self {
            is_investigation_queued: store.has_active_investigation(&kind, &id).await?,
            is_decided: decision.is_some(),
        })
    }
}

/// Whether a grouping rule may have opened an episode again for the record it grouped: for one whose
/// create goes on, it may have done so before that ended.
fn may_have_reopened(outcome: &GroupingOutcome, is_resumed: bool) -> bool {
    is_resumed || matches!(outcome, GroupingOutcome::ReopenedEpisode { .. })
}

/// The person a create makes an owner of the record once it returns, if any.
fn creator_to_own(props: &InteractionProps) -> Option<Uuid> {
    let creator = props
        .user_id
        .as_deref()
        .filter(|_| is_creator_made_owner(props))?;
    Uuid::parse_str(creator.trim()).ok()
}

/// The state a record was created in, as its timeline has it; none while that has no rows.
async fn first_state_of(
    ctx: HookContext<'_>,
    names: &Names,
    record_id: &str,
) -> Result<Option<String>, DbError> {
    let [state_column, _] = names.timeline_state_keys;
    let first = find_rows(
        ctx,
        names.timeline_table,
        object([(names.record_column, json!(record_id))]),
        columns(&[state_column]),
        Some(("createdAt", "ASC")),
        1,
    )
    .await?;
    Ok(first.first().map(|row| id_of(row, state_column)))
}

/// Resolves the [`StartingStage`] of a newly created `Incident` or `Alert` from the state it was
/// written in (`state_id`) against its project's ordered state definitions (`A4-T2-06`). While
/// those cannot be read it counts as over: what only an open record gets is left to its follow-up
/// job. Its on-call policies ask for themselves.
async fn resolve_created_starting_stage(
    pool: &PgPool,
    names: &Names,
    proj_uuid: Uuid,
    state_id: &str,
    left: &StepsLeft,
) -> StartingStage {
    if state_id.is_empty() {
        return StartingStage::Open;
    }
    left.or_left(
        load_state_definitions(pool, names.state_table, proj_uuid)
            .await
            .map(|states| starting_stage(&states, state_id).unwrap_or(StartingStage::Open)),
        StartingStage::Resolved,
        "The states of a project could not be read to tell which one a new record is in",
    )
}

fn severity_keys_for(record: Record) -> [&'static str; 2] {
    match record {
        Record::Incident => ["incidentSeverityId", "incidentSeverity"],
        Record::Alert => ["alertSeverityId", "alertSeverity"],
    }
}

/// Whether the update writes something that the record's metrics say. Those of a private one say
/// none of its fields.
fn is_analytics_update_written(record: Record, data: &PgRow) -> bool {
    if data.contains_key("isPrivate") {
        return true;
    }
    match record {
        Record::Incident => {
            data.contains_key("impactStartedAt")
                || data.contains_key("declaredAt")
                || data.contains_key("postmortemPostedAt")
        }
        Record::Alert => {
            data.contains_key("createdAt")
                || data.contains_key("impactStartedAt")
                || is_present(data, &MONITOR_KEYS)
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct RecordRuleFieldChanges {
    severity_changed: bool,
    labels_changed: bool,
    enable_reminders_changed: bool,
}

impl RecordRuleFieldChanges {
    /// What of it decides who is paged about the record, or reminded of it, where
    /// `is_rule_input_written` says whether something was written that on-call rules match on.
    const fn for_paging(self, is_rule_input_written: bool) -> Option<Changed> {
        if self.severity_changed || self.labels_changed {
            Some(Changed::SeverityOrLabels {
                severity: self.severity_changed,
                labels: self.labels_changed,
            })
        } else if self.enable_reminders_changed {
            Some(Changed::Reminders {
                details: is_rule_input_written,
            })
        } else if is_rule_input_written {
            Some(Changed::Details)
        } else {
            None
        }
    }
}

fn normalized_sorted_ids(value: Option<&Value>) -> Vec<String> {
    let mut ids = status_page_ids(value);
    ids.sort();
    ids
}

/// What the update changes of a record that was `before_row`. One that was not read counts as
/// changed.
fn detect_record_rule_changes(
    record: Record,
    data: &PgRow,
    before_row: Option<&PgRow>,
) -> RecordRuleFieldChanges {
    let sev_keys = severity_keys_for(record);
    let sev_written = is_present(data, &sev_keys);
    let severity_changed = if sev_written {
        let after_sev = read_consistent(data, &sev_keys, "Severity")
            .ok()
            .flatten()
            .map(|s| s.to_ascii_lowercase());
        match before_row {
            None => true,
            Some(row) => {
                let before_sev = id_of(row, sev_keys[0]);
                let before_opt = (!before_sev.is_empty()).then(|| before_sev.to_ascii_lowercase());
                before_opt != after_sev
            }
        }
    } else {
        false
    };

    let labels_changed = data.contains_key("labels")
        && before_row.is_none_or(|row| {
            normalized_sorted_ids(row.get("labels")) != normalized_sorted_ids(data.get("labels"))
        });

    let enable_reminders_changed = if data.contains_key("enableReminders") {
        let after = to_stored_boolean(data.get("enableReminders")).unwrap_or(true);
        match before_row {
            None => true,
            Some(row) => {
                let before = to_stored_boolean(row.get("enableReminders")).unwrap_or(true);
                before != after
            }
        }
    } else {
        false
    };

    RecordRuleFieldChanges {
        severity_changed,
        labels_changed,
        enable_reminders_changed,
    }
}
