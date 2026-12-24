//! `IncidentEpisodeStateTimeline`, `AlertEpisodeStateTimeline`, and timeline delete hooks.

use super::*;

/// A row of an incident episode's or alert episode's state timeline
/// (`IncidentEpisodeStateTimelineService`, `AlertEpisodeStateTimelineService`).
pub(in crate::hooks::records) struct EpisodeTimelineHooks {
    pub(in crate::hooks::records) episode: EpisodeRecord,
    pub(in crate::hooks::records) postgres: Option<PgPool>,
    pub(in crate::hooks::records) feeds: RecordFeeds,
    pub(in crate::hooks::records) cache: Option<Arc<dyn CacheBackend>>,
    pub(in crate::hooks::records) run_starter: RunStarterRelay,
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
            ctx,
            names.kind,
            &project_id,
            &record_id,
            &create_by.misc_data_props,
            &create_by.props,
        )
        .await?;
        name_who_changed_state(
            ctx,
            &self.feeds.dashboard_url,
            &mut create_by,
            &project_id,
            "Episode state created by ",
        )
        .await?;
        let data = &mut create_by.data;
        let lock = TimelineStateLock::acquire(names.timeline_table, &record_id).await;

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
            let is_told_by_note =
                is_told_by_its_note(ctx, names.kind, &project_id, &side_effects).await?;
            decide_subscribers(
                data,
                "shouldStatusPageSubscribersBeNotified",
                "subscriberNotificationStatus",
                SUBSCRIBERS_SKIPPED_ON_INCIDENT_EPISODE_STATE_CHANGE_MESSAGE,
                is_told_by_note,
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
        let mut taken = moved_together::Taken::default();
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

        let unsaved = lifecycle::apply_state_change_side_effects(
            ctx,
            lifecycle::SavedStateChange {
                kind: names.kind,
                project_id: &project_id,
                record_id: &episode_id,
                state_id: &state_id,
                row: &created,
                create_by: &on_create.create_by,
                effects: &side_effects,
            },
        )
        .await;
        on_create.shortfall = unsaved.into_answer();

        if is_current {
            if let (Some(ref pool), Ok(proj_uuid), Ok(ep_uuid), Ok(state_uuid)) = (
                &self.postgres,
                Uuid::parse_str(&project_id),
                Uuid::parse_str(&episode_id),
                Uuid::parse_str(&state_id),
            ) {
                let kind = match self.episode {
                    EpisodeRecord::Incident => TriggeredRecordKind::IncidentEpisode,
                    EpisodeRecord::Alert => TriggeredRecordKind::AlertEpisode,
                };
                let change = RecordStateChange {
                    kind,
                    project_id: proj_uuid,
                    record_id: ep_uuid,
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
                        episode_id = %ep_uuid,
                        project_id = %proj_uuid,
                        error = %err,
                        "Failed to update on-call runs on episode state change"
                    ),
                }
                if had_before && !is_grouping_reopen {
                    taken = lifecycle::cascade_episode_state_to_members(
                        ctx,
                        pool,
                        self.episode == EpisodeRecord::Incident,
                        proj_uuid,
                        ep_uuid,
                        state_uuid,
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
            members_moved: taken
                .moved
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
        moved_together::tell(ctx, &self.feeds, by.clone(), taken.moved).await;
        if let Some(pool) = &self.postgres {
            lifecycle::follow_incidents(ctx, pool, &self.feeds, taken.incidents, by);
        }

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
        let removed = timeline_on_delete_success(
            ctx,
            on_delete,
            deleted_ids,
            self.episode.names().delete_spec(),
        )
        .await?;
        if let (Some(removed), Some(pool)) = (removed, &self.postgres) {
            let kind = match self.episode {
                EpisodeRecord::Incident => PendingRecordKind::IncidentEpisode,
                EpisodeRecord::Alert => PendingRecordKind::AlertEpisode,
            };
            let feed = run_feed(pool, ctx, &self.feeds, self.cache.as_deref());
            go_on_with_paging(pool, feed, kind, &removed).await;
        }
        Ok(())
    }
}

/// Static column/table metadata for shared state timeline delete handling across all 5 tables
/// (`IncidentStateTimeline`, `AlertStateTimeline`, `IncidentEpisodeStateTimeline`,
/// `AlertEpisodeStateTimeline`, `ScheduledMaintenanceStateTimeline`).
#[derive(Debug, Clone, Copy)]
pub(in crate::hooks::records) struct TimelineDeleteSpec {
    pub(in crate::hooks::records) timeline_table: &'static str,
    pub(in crate::hooks::records) record_column: &'static str,
    pub(in crate::hooks::records) state_column: &'static str,
    pub(in crate::hooks::records) parent_table: &'static str,
    pub(in crate::hooks::records) parent_state_column: &'static str,
    pub(in crate::hooks::records) state_table: Option<&'static str>,
    pub(in crate::hooks::records) kind: StateTimelineRecordKind,
    pub(in crate::hooks::records) updates_resolved_at: bool,
}

/// What a state timeline row's delete carries from `on_before_delete` to `on_delete_success`:
/// the parent record it belonged to, its project, and any preceding row whose `endsAt` must be
/// re-stitched.
#[derive(Debug)]
pub(in crate::hooks::records) struct TimelineDeleteCarry {
    project_id: String,
    record_id: String,
    state_id: String,
    set_by_user_id: String,
    before_id: Option<Uuid>,
    before_ends_at: Option<Value>,
}

pub(in crate::hooks::records) async fn timeline_on_before_delete(
    ctx: HookContext<'_>,
    mut delete_by: DeleteBy,
    spec: TimelineDeleteSpec,
) -> Result<OnDelete, DbError> {
    // OneUptime's own deletes by query (retention purges, cleanups) move no
    // neighbour unless they name one entry by its id (`Service.getOneRowIdNamedBy`).
    if delete_by.props.is_root && delete_by.query.get("_id").and_then(read_id).is_none() {
        return Ok(OnDelete::new(delete_by));
    }

    let select = columns(&[
        "_id",
        "projectId",
        spec.record_column,
        spec.state_column,
        "startsAt",
        "endsAt",
        "createdByUserId",
    ]);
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

    let project_id = id_of(&row, "projectId");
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
            project_id,
            record_id,
            state_id: id_of(&row, spec.state_column),
            set_by_user_id: id_of(&row, "createdByUserId"),
            before_id,
            before_ends_at,
        }),
    ))
}

/// What the delete of a row of a state timeline leaves behind it.
pub(in crate::hooks::records) struct StateRemoved {
    pub(in crate::hooks::records) project_id: String,
    pub(in crate::hooks::records) record_id: String,
    /// The state of the row that is gone.
    pub(in crate::hooks::records) state_id: String,
    /// Who had moved the record there; empty when no person did.
    set_by_user_id: String,
    /// The state the record is in now, that of its latest row.
    pub(in crate::hooks::records) state_now: String,
}

pub(in crate::hooks::records) async fn timeline_on_delete_success(
    ctx: HookContext<'_>,
    on_delete: &mut OnDelete,
    deleted_ids: &[Uuid],
    spec: TimelineDeleteSpec,
) -> Result<Option<StateRemoved>, DbError> {
    if deleted_ids.is_empty() {
        return Ok(None);
    }
    let Some(carry) = on_delete.carry_forward.take::<TimelineDeleteCarry>() else {
        return Ok(None);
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

    let state_now = latest
        .as_ref()
        .map(|row| id_of(row, spec.state_column))
        .unwrap_or_default();
    if let Some(latest_row) = latest {
        let latest_state_id = state_now.clone();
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

    Ok(Some(StateRemoved {
        project_id: carry.project_id,
        record_id: carry.record_id,
        state_id: carry.state_id,
        set_by_user_id: carry.set_by_user_id,
        state_now,
    }))
}

/// Goes on with the paging that the state of a deleted row had ended (#17698). What goes wrong is
/// logged: the row is gone, and the record is in its state before it.
pub(in crate::hooks::records) async fn go_on_with_paging(
    pool: &PgPool,
    feed: PagingFeedDeps<'_>,
    kind: PendingRecordKind,
    removed: &StateRemoved,
) {
    let id = |id: &str| Uuid::parse_str(id).ok();
    let (Some(project_id), Some(record_id), Some(state_id), Some(state_now)) = (
        id(&removed.project_id),
        id(&removed.record_id),
        id(&removed.state_id),
        id(&removed.state_now),
    ) else {
        return;
    };
    let taken_back = StateTakenBack {
        kind,
        project_id,
        record_id,
        state_id,
        set_by_user_id: id(&removed.set_by_user_id),
        state_now,
    };
    if let Err(error) = on_record_state_taken_back(pool, feed, taken_back, Utc::now()).await {
        tracing::error!(
            %project_id,
            %record_id,
            %error,
            "Could not go on with the paging that a deleted state of an {} had ended",
            kind.noun()
        );
    }
}

pub(in crate::hooks::records) const SCHEDULED_MAINTENANCE_DELETE_SPEC: TimelineDeleteSpec =
    TimelineDeleteSpec {
        timeline_table: "ScheduledMaintenanceStateTimeline",
        record_column: "scheduledMaintenanceId",
        state_column: "scheduledMaintenanceStateId",
        parent_table: "ScheduledMaintenance",
        parent_state_column: "currentScheduledMaintenanceStateId",
        state_table: None,
        kind: StateTimelineRecordKind::ScheduledMaintenance,
        updates_resolved_at: false,
    };
