//! `IncidentEpisode`, `AlertEpisode`, and episode state timeline hooks.

use super::*;

/// The two episode record kinds (`IncidentEpisode`, `AlertEpisode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum EpisodeRecord {
    Incident,
    Alert,
}

impl EpisodeRecord {
    pub(super) const fn names(self) -> &'static EpisodeNames {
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
pub(super) struct EpisodeNames {
    pub(super) table: &'static str,
    /// The kind of record it holds.
    member_type: WorkspaceEventType,
    noun: &'static str,
    service: &'static str,
    state_keys: [&'static str; 2],
    state_title: &'static str,
    state_table: &'static str,
    invalid_state_message: &'static str,
    no_created_state_message: &'static str,
    pub(super) timeline_table: &'static str,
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

pub(super) const INCIDENT_EPISODE: EpisodeNames = EpisodeNames {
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

pub(super) const ALERT_EPISODE: EpisodeNames = EpisodeNames {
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
pub(super) struct EpisodeHooks {
    pub(super) episode: EpisodeRecord,
    pub(super) postgres: Option<PgPool>,
    pub(super) feeds: RecordFeeds,
    pub(super) cache: Option<Arc<dyn CacheBackend>>,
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
pub(super) async fn write_grouping_rule_entry(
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

pub(super) async fn episode_first_state(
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
pub(super) struct EpisodeTimelineHooks {
    pub(super) episode: EpisodeRecord,
    pub(super) postgres: Option<PgPool>,
    pub(super) feeds: RecordFeeds,
    pub(super) cache: Option<Arc<dyn CacheBackend>>,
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
pub(super) struct TimelineDeleteSpec {
    pub(super) timeline_table: &'static str,
    pub(super) record_column: &'static str,
    pub(super) state_column: &'static str,
    pub(super) parent_table: &'static str,
    pub(super) parent_state_column: &'static str,
    pub(super) state_table: Option<&'static str>,
    pub(super) kind: StateTimelineRecordKind,
    pub(super) updates_resolved_at: bool,
}

/// What a state timeline row's delete carries from `on_before_delete` to `on_delete_success`:
/// the parent record it belonged to and any preceding row whose `endsAt` must be re-stitched.
#[derive(Debug)]
pub(super) struct TimelineDeleteCarry {
    record_id: String,
    before_id: Option<Uuid>,
    before_ends_at: Option<Value>,
}

pub(super) async fn timeline_on_before_delete(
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

pub(super) async fn timeline_on_delete_success(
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

pub(super) const SCHEDULED_MAINTENANCE_DELETE_SPEC: TimelineDeleteSpec = TimelineDeleteSpec {
    timeline_table: "ScheduledMaintenanceStateTimeline",
    record_column: "scheduledMaintenanceId",
    state_column: "scheduledMaintenanceStateId",
    parent_table: "ScheduledMaintenance",
    parent_state_column: "currentScheduledMaintenanceStateId",
    state_table: None,
    kind: StateTimelineRecordKind::ScheduledMaintenance,
    updates_resolved_at: false,
};
