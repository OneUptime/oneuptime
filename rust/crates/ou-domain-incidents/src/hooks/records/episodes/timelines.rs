//! `IncidentEpisodeStateTimeline` and `AlertEpisodeStateTimeline`.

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

/// Whether OneUptime opens an episode again for a grouping rule's reopen window, which no request
/// does.
fn is_grouping_reopen(create_by: &CreateBy) -> bool {
    create_by.props.is_root
        && create_by.misc_data_props.get(GROUPING_RULE_REOPEN_KEY) == Some(&json!(true))
}

#[async_trait]
impl ModelHooks for EpisodeTimelineHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let names = self.episode.names();
        let is_reopened = is_grouping_reopen(&create_by);
        let data = &mut create_by.data;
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
        name_who_changed_state(
            ctx,
            &self.feeds.dashboard_url,
            &mut create_by,
            &project_id,
            "Episode state created by ",
        )
        .await?;
        let data = &mut create_by.data;
        let placed = place_line(ctx, names.timeline(), data, side_effects, is_reopened).await?;

        // An episode's first state says itself why it is not sent to subscribers.
        let says_why =
            create_by.props.is_root && is_set(data, "subscriberNotificationStatusMessage");
        if self.episode == EpisodeRecord::Incident && !says_why {
            let is_told_by_note =
                is_told_by_its_note(ctx, names.kind, &project_id, &placed.side_effects).await?;
            decide_subscribers(
                data,
                "shouldStatusPageSubscribersBeNotified",
                "subscriberNotificationStatus",
                SUBSCRIBERS_SKIPPED_ON_INCIDENT_EPISODE_STATE_CHANGE_MESSAGE,
                is_told_by_note,
            );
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
        let names = self.episode.names();
        move_with_line(ctx, names.timeline(), on_create).await?;
        queue_steps_with_line(self.postgres.as_ref(), names.timeline_table, on_create);
        Ok(())
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        mut created: PgRow,
    ) -> Result<PgRow, DbError> {
        let names = self.episode.names();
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
        let has_state_after = held.after.is_some();
        let had_before = held.before.is_some();
        let mut members = lifecycle::MembersAlong::default();
        let mut is_count_awaited = false;
        let episode_id = id_of(&created, names.record_column);
        let project_id = id_of(&created, "projectId");
        let state_id = id_of(&created, state_column);
        let is_current = !is_set(&created, "endsAt");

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

        if is_current || steps.are_by_its_job() {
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
                steps
                    .page(feed, &self.run_starter, change, is_current)
                    .await;
                if is_current && had_before && !is_grouping_reopen(&on_create.create_by) {
                    let episode = lifecycle::EpisodeMove {
                        is_incident: self.episode == EpisodeRecord::Incident,
                        project_id: proj_uuid,
                        episode_id: ep_uuid,
                        state_id: state_uuid,
                        members_up_to: steps.only_up_to(),
                    };
                    members = lifecycle::take_members_along(pool, episode, &mut steps).await;
                    is_count_awaited = steps.members_moved().is_none() && steps.will_go_on();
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
            members_moved: steps.members_moved().unwrap_or_default(),
        };
        let posted_as = if is_count_awaited {
            // Its entry says how many members moved: the job writes it, once it can read them.
            None
        } else {
            feeds::tell_state_changed(
                ctx,
                &self.feeds,
                self.postgres.as_ref(),
                on_create,
                &id_of(&created, "_id"),
                &change,
                &steps,
            )
            .await
        };
        if self.episode == EpisodeRecord::Alert && !is_count_awaited {
            let episode = &change.record;
            feeds::tell_end_of_flapping(ctx, &self.feeds, on_create, episode, &created, &steps)
                .await;
        }
        let by = TakenAlongBy {
            record: change.record,
            posted_as,
        };
        match &self.postgres {
            Some(pool) => {
                let feeds = &self.feeds;
                lifecycle::go_on_with_those_along(ctx, pool, feeds, by, steps, members).await;
            }
            None => {
                steps.end().await;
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
        begin_update_of_lines(ctx, self.episode.names().timeline(), update_by).await
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        end_update_of_lines(ctx, on_update, updated_ids).await;
        Ok(())
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        begin_delete_of_lines(ctx, self.episode.names().timeline(), delete_by).await
    }

    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let removed = end_delete_of_lines(on_delete, deleted_ids).await;
        let Some(pool) = &self.postgres else {
            return Ok(());
        };
        let kind = match self.episode {
            EpisodeRecord::Incident => PendingRecordKind::IncidentEpisode,
            EpisodeRecord::Alert => PendingRecordKind::AlertEpisode,
        };
        for removed in removed {
            let feed = run_feed(pool, ctx, &self.feeds, self.cache.as_deref());
            go_on_with_paging(pool, feed, kind, &removed).await;
        }
        Ok(())
    }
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
