//! `ModelHooks` implementation for `Incident` and `Alert` (`RecordHooks`).

use std::collections::HashMap;

use super::*;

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
        let labels_written = update_by.data.contains_key("labels")
            || update_by
                .list_changes
                .as_ref()
                .is_some_and(|lists| lists.contains_key("labels"));
        let reminders_written = update_by.data.contains_key("enableReminders");
        let analytics_written = is_analytics_update_written(self.record, &update_by.data);
        let root_cause_written =
            self.record == Record::Incident && update_by.data.contains_key("rootCause");
        let needs_snapshot = told.is_some()
            || is_told_alone(&update_by.data)
            || is_postmortem_written
            || sev_written
            || labels_written
            || reminders_written
            || analytics_written
            || root_cause_written
            || !scope_changes.is_empty()
            || update_by.data.contains_key("title")
            || update_by.data.contains_key("description")
            || update_by.data.contains_key("monitors");
        if needs_snapshot {
            let mut select = told.unwrap_or_default();
            select.extend(columns(&["_id", "projectId"]));
            if sev_written {
                select.insert(sev_keys[0].to_string(), json!(true));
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
            return Ok(OnUpdate::with_carry_forward(
                update_by,
                CarryForward::new(EditedRecords {
                    before,
                    scope_changes,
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
        let (before, scope_changes) = on_update
            .carry_forward
            .take::<EditedRecords>()
            .map(|edited| (edited.before, edited.scope_changes))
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
            if self.record == Record::Incident && is_postmortem_note_changed(row, data) {
                self.tell_postmortem_note_changed(ctx, &record, data, props)
                    .await;
            }
            if changes_topic(data) {
                self.feeds
                    .workspace_messaging
                    .refresh_channel_topic(&record)
                    .await;
            }
        }

        // Status-page scope-change feed entries & missed added-pages requeue (`A4-T2-18`).
        if self.record == Record::Incident && !scope_changes.is_empty() {
            for &rec_id in updated_ids {
                let rec_key = rec_id.to_string().to_lowercase();
                if let (Some(scope_change), Some(project_id)) =
                    (scope_changes.get(&rec_key), project_of(&rec_key))
                {
                    finish_status_page_scope_update(
                        ctx,
                        &self.feeds.dashboard_url,
                        &project_id,
                        rec_id,
                        scope_change,
                        props,
                    )
                    .await;
                }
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
        let moved_state_ids = self
            .record
            .state_written_by_update()
            .record_move(ctx, &on_update.update_by, updated_ids)
            .await?;

        self.apply_post_update_rules_and_reminders(
            ctx,
            &on_update.update_by,
            &before,
            updated_ids,
            &moved_state_ids,
        )
        .await;
        self.emit_post_update_analytics(ctx, &on_update.update_by, &before, updated_ids)
            .await;
        Ok(())
    }

    /// The record's follow-up job goes with it, in one write, and goes on with the create should
    /// this server stop.
    async fn on_create_permitted(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
    ) -> Result<(), DbError> {
        let carried = on_create.carry_forward.get::<CarriedIncidentAlerts>();
        let handed_on = carried.map_or(Value::Null, |alerts| json!(alerts));
        let kind = self.record.workspace("", "").event_type;
        queue_follow_up_with_record(on_create, kind, handed_on);
        Ok(())
    }

    /// Node's `onCreateSuccess`, in its chain's order: the record's first state, what a monitor
    /// handed over with it, linked alerts (propagating failures), the owners its create named,
    /// its created feed item, its owners' "Created" notification let go, its on-call rules and
    /// policies' real pages, and episode grouping. In a create that goes on after its server
    /// stopped, each step does what is left of it.
    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        mut created: PgRow,
    ) -> Result<PgRow, DbError> {
        let names = self.record.names();
        let carried_alerts = on_create.take_handed_on::<CarriedIncidentAlerts>();
        let is_resumed = on_create.resumed.is_some();
        let create_by = &on_create.create_by;
        let record_id = id_of(&created, "_id");
        let project_id = id_of(&created, "projectId");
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
                &create_by.data,
            )
            .await;
        }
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
        let kept = record_follow_up::keep(self.postgres.as_ref(), &record);
        let first_state = first_state(
            ctx,
            self.record,
            &created,
            &create_by.props,
            is_resumed.then_some(&self.feeds),
        )
        .await;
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
        if self.record == Record::Alert {
            let postgres = self.postgres.as_ref();
            write_down_data_alert(ctx, postgres, &record_id, &project_id, create_by).await;
        }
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
        if let Some(alerts) = carried_alerts {
            apply_carried_incident_alerts(
                ctx,
                &self.feeds,
                &created,
                create_by,
                &alerts,
                is_resumed,
            )
            .await;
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

        let starting_stage = match parsed_uuids {
            Some((pool, proj_uuid, _)) => {
                let state_id = id_of(&created, names.state_keys[0]);
                resolve_created_starting_stage(pool, names, proj_uuid, &state_id).await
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
                &create_by.props,
                starting_stage,
                is_resumed,
            )
            .await?;
        }

        if !is_resumed || !self.feeds.has_created_entry(ctx.service, &record).await? {
            self.feeds
                .write_created(ctx.service, &record, &create_by.props)
                .await;
        }

        if let Some(alert) = &new_alert {
            alert.rules_read_owners();
        }
        let is_quiet = if let Some((pool, proj_uuid, rec_uuid)) = parsed_uuids {
            self.page_and_group_created(
                ctx,
                pool,
                names,
                &project_id,
                proj_uuid,
                rec_uuid,
                creator_to_own(&create_by.props),
                &created,
                starting_stage,
                is_resumed,
            )
            .await
        } else {
            release_created_notification(self.postgres.as_ref(), names, &created).await;
            false
        };
        if let (true, Some((pool, proj_uuid, rec_uuid))) =
            (new_alert.is_some_and(NewAlert::finish), parsed_uuids)
        {
            let feed = run_feed(pool, ctx, &self.feeds, self.cache.as_deref());
            let runs = alert_owners_changed(feed, proj_uuid, rec_uuid).await;
            self.run_starter.start_in_background(runs);
        }
        // What was queued and decided before the server stopped stands.
        let begun = match parsed_uuids {
            Some((pool, _, rec_uuid))
                if is_resumed && starting_stage != StartingStage::Resolved =>
            {
                AiBegun::of(pool, self.record, rec_uuid).await?
            }
            _ => AiBegun::default(),
        };
        on_create.carry_forward = CarryForward::new(CreatedRecord {
            stage: starting_stage,
            begun,
            done: StepsDone { kept, is_quiet },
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
        let Some(CreatedRecord { stage, begun, done }) = on_create.carry_forward.take() else {
            return;
        };
        let (project_id, record_id) = (id_of(created, "projectId"), id_of(created, "_id"));
        // One created resolved is over.
        if stage != StartingStage::Resolved {
            if let (Some(pool), Ok(project_uuid), Ok(record_uuid)) = (
                self.postgres.as_ref(),
                Uuid::parse_str(&project_id),
                Uuid::parse_str(&record_id),
            ) {
                self.run_rules_that_follow_up(ctx, pool, (project_uuid, record_uuid), begun)
                    .await;
            }
        }
        if self.record == Record::Alert && stage != StartingStage::Resolved {
            self.check_incidents_again(&project_id, &record_id).await;
        }
        let record = self.record.workspace(&project_id, &record_id);
        on_create.carry_forward = CarryForward::new(done);
        record_follow_up::let_go_when_done(self.postgres.as_ref(), &record, on_create).await;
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

        let mut episodes: HashSet<(Uuid, Uuid)> = HashSet::new();
        let episode_of = |row: &PgRow, column: &str| {
            let project_id = Uuid::parse_str(&id_of(row, "projectId")).ok()?;
            Some((project_id, Uuid::parse_str(&id_of(row, column)).ok()?))
        };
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
            episodes.extend(episode_of(row, ep_col));
        }
        if !rec_ids.is_empty() {
            let member_rows = find_rows(
                ctx,
                member_table,
                object([(
                    member_rec_col,
                    json!({"_type": "Includes", "value": rec_ids}),
                )]),
                columns(&["projectId", member_ep_col]),
                None,
                super::super::LIMIT_PER_PROJECT,
            )
            .await?;
            episodes.extend((member_rows.iter()).filter_map(|m| episode_of(m, member_ep_col)));
        }

        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(RecordDeleteCarry { rows, episodes }),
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
            let is_incident = self.record == Record::Incident;
            for &(project_id, episode_id) in carried.iter().flat_map(|carry| &carry.episodes) {
                let counted = sync_episode_count_and_templates(
                    pool,
                    is_incident,
                    project_id,
                    episode_id,
                    false,
                );
                if let Err(err) = counted.await {
                    tracing::error!(
                        episode_id = %episode_id,
                        error = %err,
                        "Failed to recount episode after member record deletion"
                    );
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
            let measured_kind = match self.record {
                Record::Incident => MeasuredRecordKind::Incident,
                Record::Alert => MeasuredRecordKind::Alert,
            };
            for (proj_uuid, rec_ids) in by_project {
                self.analytics
                    .tombstone_deleted_records(measured_kind, proj_uuid, &rec_ids)
                    .await;
            }
        }

        Ok(())
    }
}

impl RecordHooks {
    /// What follows from a postmortem note that reads differently now
    /// (`IncidentService.applyPostmortemUpdate`): the incident's feed and channels say it was
    /// updated or cleared, and the postmortem as people are editing it takes the note in, without
    /// holding the update up.
    ///
    /// Neither follows from what the postmortem editor writes back: the note comes from there,
    /// and its entry is written once, when the editing session closes. Only the props say so,
    /// which the server sets. What a request sends beside its change (`miscDataProps`) is its
    /// caller's to write: a mark there would let anybody who may edit an incident change its
    /// postmortem with nothing said.
    async fn tell_postmortem_note_changed(
        &self,
        ctx: HookContext<'_>,
        incident: &WorkspaceRecord,
        written: &PgRow,
        props: &InteractionProps,
    ) {
        let is_collab_writeback = props.write_source == Some(WriteSource::PostmortemEditor);
        if is_collab_writeback {
            return;
        }
        let note = written
            .get("postmortemNote")
            .and_then(Value::as_str)
            .unwrap_or_default();
        self.feeds
            .tell_postmortem_note(ctx.service, incident, js::trim(note), props)
            .await;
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
        let root_cause_written = self.record == Record::Incident && data.contains_key("rootCause");
        let postmortem_posted_at = if self.record == Record::Incident {
            data.get("postmortemPostedAt").and_then(moment_of)
        } else {
            None
        };
        if !anchor_written && !sev_written && !root_cause_written && postmortem_posted_at.is_none()
        {
            return;
        }
        let measured_kind = match self.record {
            Record::Incident => MeasuredRecordKind::Incident,
            Record::Alert => MeasuredRecordKind::Alert,
        };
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
            if root_cause_written {
                let after_rc = data
                    .get("rootCause")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or("");
                let before_rc = before_row
                    .and_then(|row| row.get("rootCause"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or("");
                if !after_rc.is_empty() && before_rc.is_empty() {
                    self.analytics
                        .record_incident_milestone_metric(
                            proj_uuid,
                            rec_id,
                            IncidentAnalyticsMilestone::RootCausePosted,
                        )
                        .await;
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
        moved_state_ids: &[Uuid],
    ) {
        let data = &update_by.data;
        let sev_keys = severity_keys_for(self.record);
        let sev_written = is_present(data, &sev_keys);
        let labels_list_changed = update_by
            .list_changes
            .as_ref()
            .is_some_and(|lists| lists.contains_key("labels"));
        let labels_written = data.contains_key("labels") || labels_list_changed;
        let reminders_written = data.contains_key("enableReminders");
        let affects_on_call_rules = sev_written
            || data.contains_key("title")
            || data.contains_key("description")
            || labels_written
            || data.contains_key("monitors");
        if !affects_on_call_rules && !reminders_written {
            return;
        }
        let Some(ref pool) = self.postgres else {
            return;
        };
        let kind = match self.record {
            Record::Incident => TriggeredRecordKind::Incident,
            Record::Alert => TriggeredRecordKind::Alert,
        };
        let reminder_kind = match self.record {
            Record::Incident => ReminderRecordKind::Incident,
            Record::Alert => ReminderRecordKind::Alert,
        };
        let now = Utc::now();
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
            let changes = detect_record_rule_changes(
                pool,
                self.record,
                rec_id,
                data,
                labels_list_changed,
                before_row,
            )
            .await;

            if affects_on_call_rules {
                match reevaluate_waiting_runs_on_record_change_with_feed(
                    pool,
                    Some(run_feed(pool, ctx, &self.feeds, self.cache.as_deref())),
                    kind,
                    proj_uuid,
                    rec_id,
                )
                .await
                {
                    Ok(started) => self.run_starter.start_in_background(started),
                    Err(err) => tracing::error!(
                        record_id = %rec_id,
                        project_id = %proj_uuid,
                        error = %err,
                        "Failed to re-evaluate waiting on-call runs on record update"
                    ),
                }
                if changes.severity_changed || changes.labels_changed {
                    match release_ai_holds_on_record_change(
                        pool,
                        Some(run_feed(pool, ctx, &self.feeds, self.cache.as_deref())),
                        kind,
                        proj_uuid,
                        rec_id,
                        now,
                    )
                    .await
                    {
                        Ok(released) => self.run_starter.start_in_background(released),
                        Err(err) => tracing::error!(
                            record_id = %rec_id,
                            project_id = %proj_uuid,
                            error = %err,
                            "Failed releasing AI first-responder holds on record update"
                        ),
                    }
                }
                // A resolved incident runs nothing.
                if self.record == Record::Incident
                    && !lifecycle::is_incident_resolved(pool, proj_uuid, rec_id).await
                {
                    if let Some(what_changed) =
                        changed_in_words(changes.severity_changed, changes.labels_changed)
                    {
                        let feed = run_feed(pool, ctx, &self.feeds, self.cache.as_deref());
                        let incident = (proj_uuid, rec_id);
                        let runs = run_incident_rules_again(feed, incident, what_changed).await;
                        self.run_starter.start_in_background(runs);
                    }
                    if let Err(err) =
                        recalculate_sla_for_incident(pool, ctx.service, proj_uuid, rec_id).await
                    {
                        tracing::error!(
                            record_id = %rec_id,
                            project_id = %proj_uuid,
                            error = %err,
                            "Failed to recalculate incident SLA on record update"
                        );
                    }
                    if !moved_state_ids.contains(&rec_id) {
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
            // Gate reminder schedule resets strictly on actual changes to severity, labels,
            // or `enableReminders` (`IncidentService.ts:7777`, `AlertService.ts:4128`, `A4-T2-05`).
            if changes.severity_changed
                || changes.labels_changed
                || changes.enable_reminders_changed
            {
                if let Err(err) =
                    refresh_reminder_schedule(pool, reminder_kind, proj_uuid, rec_id, now).await
                {
                    tracing::error!(
                        record_id = %rec_id,
                        project_id = %proj_uuid,
                        error = %err,
                        "Failed to refresh reminder schedule on record update"
                    );
                }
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
        props: &InteractionProps,
        stage: StartingStage,
        is_resumed: bool,
    ) -> Result<(), DbError> {
        let rule_kind = match self.record {
            Record::Incident => RuleRecordKind::Incident,
            Record::Alert => RuleRecordKind::Alert,
        };
        let reminder_kind = match self.record {
            Record::Incident => ReminderRecordKind::Incident,
            Record::Alert => ReminderRecordKind::Alert,
        };
        or_logged(
            apply_owner_rules(pool, ctx.service, rule_kind, proj_uuid, rec_uuid).await,
            0,
            &format!("Owner rules failed in {}.onCreateSuccess", names.service),
        );
        or_logged(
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
                props,
            );
            or_logged(
                applied.await,
                (),
                "Applying monitor pause/status failed in IncidentService.onCreateSuccess",
            );
        }
        // An incident that moved on before its create did has its SLA all the same: it says when
        // the incident was answered and resolved.
        let declared_in = match self.record {
            Record::Incident if is_resumed => {
                let state_id = first_state_of(ctx, names, &id_of(created, "_id")).await?;
                match state_id {
                    Some(id) => resolve_created_starting_stage(pool, names, proj_uuid, &id).await,
                    None => stage,
                }
            }
            _ => stage,
        };
        if self.record == Record::Incident && declared_in != StartingStage::Resolved {
            or_logged(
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
        or_logged(
            refresh_reminder_schedule(pool, reminder_kind, proj_uuid, rec_uuid, now).await,
            None,
            &format!(
                "Refreshing reminder schedule failed in {}.onCreateSuccess",
                names.service
            ),
        );
        Ok(())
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
    /// it is quiet: an alert whose grouping rule tells of its episode instead.
    #[allow(clippy::too_many_arguments)]
    async fn page_and_group_created(
        &self,
        ctx: HookContext<'_>,
        pool: &PgPool,
        names: &Names,
        project_id: &str,
        proj_uuid: Uuid,
        rec_uuid: Uuid,
        creator: Option<Uuid>,
        created: &PgRow,
        stage: StartingStage,
        is_resumed: bool,
    ) -> bool {
        let is_ongoing = stage != StartingStage::Resolved;
        let effective_secret = self.grouping_secret(&ctx);
        let grouping_options = PgGroupingOptions {
            may_open_episode: stage == StartingStage::Open,
            is_resumed,
        };
        let mut is_quiet = false;
        match self.record {
            Record::Incident => {
                release_created_notification(self.postgres.as_ref(), names, created).await;
                let scheduled = schedule_on_call_policies_for_record(
                    pool,
                    TriggeredRecordKind::Incident,
                    proj_uuid,
                    rec_uuid,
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
                if is_ongoing {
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
                    let outcome = or_logged(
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
                            ctx, project_id, episode_id, rule_id,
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
                let suppress_notifications = if is_ongoing {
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
                        Err(err) => {
                            tracing::error!(
                                "Episode grouping failed in AlertService.onCreateSuccess: {err}"
                            );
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
                    }
                    or_logged(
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
        is_quiet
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
    /// Each is on its own: one that fails is logged. What AI has `begun` is not begun again.
    async fn run_rules_that_follow_up(
        &self,
        ctx: HookContext<'_>,
        pool: &PgPool,
        (project_id, record_id): (Uuid, Uuid),
        begun: AiBegun,
    ) {
        let service = self.record.names().service;
        let rule_kind = match self.record {
            Record::Incident => RuleRecordKind::Incident,
            Record::Alert => RuleRecordKind::Alert,
        };
        if self.record == Record::Alert {
            or_logged(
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
        or_logged(
            apply_runbook_rules(pool, rule_kind, project_id, record_id).await,
            0,
            &format!("Runbook rules failed in {service}.onCreateSuccess"),
        );

        let entity = self.record.rule_entity();
        let admission = self.project_llm.get();
        let investigation = ou_ai::trigger_investigation_on_create(
            pool,
            admission.as_deref(),
            project_id,
            entity.name(),
            record_id,
        )
        .await;
        let is_investigation_queued = or_logged(
            investigation.map(|outcome| outcome.is_queued()),
            false,
            &format!("AI investigation trigger failed in {service}.onCreateSuccess"),
        );
        if begun.is_decided {
            return;
        }
        // The rules that fix it wait for its investigation, when one was queued.
        or_logged(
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
}

/// What a create hands to [`ModelHooks::after_create_owners`].
struct CreatedRecord {
    stage: StartingStage,
    begun: AiBegun,
    done: StepsDone,
}

/// What OneUptime AI had begun for a record before the server that created it stopped.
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
/// create goes on after its server stopped, that server may have.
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
/// written in (`state_id`) against its project's ordered state definitions (`A4-T2-06`).
async fn resolve_created_starting_stage(
    pool: &PgPool,
    names: &Names,
    proj_uuid: Uuid,
    state_id: &str,
) -> StartingStage {
    if state_id.is_empty() {
        return StartingStage::Open;
    }
    match load_state_definitions(pool, names.state_table, proj_uuid).await {
        Ok(states) => starting_stage(&states, state_id).unwrap_or(StartingStage::Open),
        Err(err) => {
            tracing::error!(
                project_id = %proj_uuid,
                state_table = names.state_table,
                error = %err,
                "Failed loading state definitions to resolve StartingStage on create"
            );
            StartingStage::Open
        }
    }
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
                || data.contains_key("monitorId")
                || data.contains_key("monitor")
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct RecordRuleFieldChanges {
    severity_changed: bool,
    labels_changed: bool,
    enable_reminders_changed: bool,
}

fn normalized_sorted_ids(value: Option<&Value>) -> Vec<String> {
    let mut ids = status_page_ids(value);
    ids.sort();
    ids
}

async fn detect_record_rule_changes(
    pool: &PgPool,
    record: Record,
    rec_id: Uuid,
    data: &PgRow,
    labels_list_changed: bool,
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

    let labels_written = data.contains_key("labels") || labels_list_changed;
    let labels_changed = if labels_written {
        match before_row {
            None => true,
            Some(row) => {
                let before_labels = normalized_sorted_ids(row.get("labels"));
                let after_labels = if data.contains_key("labels") {
                    normalized_sorted_ids(data.get("labels"))
                } else {
                    let (join_tbl, rec_col) = match record {
                        Record::Incident => ("IncidentLabel", "incidentId"),
                        Record::Alert => ("AlertLabel", "alertId"),
                    };
                    let mut ids: Vec<String> = sqlx::query_scalar::<_, Uuid>(sqlx::AssertSqlSafe(
                        format!(r#"SELECT "labelId" FROM "{join_tbl}" WHERE "{rec_col}" = $1"#),
                    ))
                    .bind(rec_id)
                    .fetch_all(pool)
                    .await
                    .unwrap_or_default()
                    .into_iter()
                    .map(|u| u.to_string().to_ascii_lowercase())
                    .collect();
                    ids.sort();
                    ids.dedup();
                    ids
                };
                before_labels != after_labels
            }
        }
    } else {
        false
    };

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
