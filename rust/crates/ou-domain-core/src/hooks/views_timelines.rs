//! TableViewHooks and MonitorStatusTimelineHooks.

use super::*;
use ou_model_hooks::network_device_status::follow_monitor_status;

/// `TableView`'s hooks (Node's `TableViewService`).
#[derive(Debug, Clone, Copy, Default)]
pub struct TableViewHooks;

/// The columns a person's read of views had added, to be taken off the
/// views again (Node's `FindVisibilityCarryForward`).
#[derive(Debug, Clone, Copy)]
pub(super) struct AddedToSelect {
    pub(super) created_by_user_id: bool,
    pub(super) facets: bool,
}

/// The person `props` reads views as, unless OneUptime itself, a master
/// admin or a caller who is no person reads them: all of them.
pub(super) fn reading_person(props: &InteractionProps) -> Option<&str> {
    if props.is_root || props.is_master_admin {
        return None;
    }
    props.user_id.as_deref()
}

/// Selects `column` unless `select` selects it already, saying whether it
/// had to (a column selected `false` or `null` is not read).
pub(super) fn add_to_select(select: &mut Map<String, Value>, column: &str) -> bool {
    if select
        .get(column)
        .is_some_and(|value| value != &Value::Bool(false) && !value.is_null())
    {
        return false;
    }
    select.insert(column.to_string(), Value::Bool(true));
    true
}

/// Whether `view` is shared with its project: its facets say so, and say
/// it with `true` (`isTableViewSharedWithProject`).
pub(super) fn is_shared_with_project(view: &PgRow) -> bool {
    view.get("facets")
        .and_then(Value::as_object)
        .and_then(|facets| facets.get(SHARED_WITH_PROJECT))
        == Some(&Value::Bool(true))
}

/// Whether `person` made `view`.
pub(super) fn is_made_by(view: &PgRow, person: &str) -> bool {
    view.get("createdByUserId")
        .and_then(ou_db_pg::relation_id::read)
        .is_some_and(|maker| maker.eq_ignore_ascii_case(person))
}

/// Whether `props` may share views with the project, and change or delete
/// those shared with it: OneUptime itself, a master admin, or whoever holds
/// Project Owner, Project Admin or `action` in the project
/// (`canManageSharedViews`).
pub(super) fn may_manage_shared_views(props: &InteractionProps, action: &str) -> bool {
    if props.is_root || props.is_master_admin {
        return true;
    }
    props.normalized_tenant_id().is_some_and(|project| {
        crate::holds_any_of(props, &project, &["ProjectOwner", "ProjectAdmin", action])
    })
}

/// Whether a caller may change or delete `view`: a view shared with the
/// project if they may manage those, any other if they made it.
pub(super) fn may_write_view(view: &PgRow, person: Option<&str>, may_manage_shared: bool) -> bool {
    if is_shared_with_project(view) {
        return may_manage_shared;
    }
    person.is_some_and(|person| is_made_by(view, person))
}

/// What a check of the views a write would touch reads of them.
pub(super) fn view_owner_select() -> Map<String, Value> {
    ["_id", "createdByUserId", "facets"]
        .into_iter()
        .map(|column| (column.to_string(), Value::Bool(true)))
        .collect()
}

#[async_trait]
impl ModelHooks for TableViewHooks {
    /// A person's read of views also reads who made each and its facets,
    /// which say whether it is shared (`TableViewService.onBeforeFind`).
    async fn on_before_find(
        &self,
        _ctx: HookContext<'_>,
        mut find_by: FindBy,
    ) -> Result<OnFind, DbError> {
        if reading_person(&find_by.props).is_none() {
            return Ok(OnFind::new(find_by));
        }
        let Some(select) = find_by.select.as_mut() else {
            return Ok(OnFind::new(find_by));
        };
        let added = AddedToSelect {
            created_by_user_id: add_to_select(select, "createdByUserId"),
            facets: add_to_select(select, "facets"),
        };
        Ok(OnFind::with_carry_forward(
            find_by,
            CarryForward::new(added),
        ))
    }

    /// A person is handed the views shared with the project and their own,
    /// without the columns their read did not ask for
    /// (`TableViewService.onFindSuccess`).
    async fn on_find_success(
        &self,
        _ctx: HookContext<'_>,
        on_find: &mut OnFind,
        rows: Vec<PgRow>,
    ) -> Result<Vec<PgRow>, DbError> {
        let Some(person) = reading_person(&on_find.find_by.props) else {
            return Ok(rows);
        };
        let added = on_find.carry_forward.get::<AddedToSelect>().copied();
        Ok(rows
            .into_iter()
            .filter(|view| is_shared_with_project(view) || is_made_by(view, person))
            .map(|mut view| {
                if let Some(added) = added {
                    if added.created_by_user_id {
                        view.remove("createdByUserId");
                    }
                    if added.facets {
                        view.remove("facets");
                    }
                }
                view
            })
            .collect())
    }

    /// A view is created shared with the project only by whoever may manage
    /// the project's shared views (`TableViewService.onBeforeCreate`).
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        if is_shared_with_project(&create_by.data)
            && !may_manage_shared_views(&create_by.props, "CreateTableView")
        {
            return Err(DbError::NotAuthorized(
                VIEW_SHARE_REFUSED_MESSAGE.to_string(),
            ));
        }
        Ok(OnCreate::new(create_by))
    }

    /// A person shares a view, or changes one shared with the project, only
    /// if they may manage those; any other view only if they made it. The
    /// update is held to the views checked (`TableViewService.onBeforeUpdate`).
    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if update_by.props.is_root || update_by.props.is_master_admin {
            return Ok(OnUpdate::new(update_by));
        }
        let may_manage_shared = may_manage_shared_views(&update_by.props, "EditTableView");
        if is_shared_with_project(&update_by.data) && !may_manage_shared {
            return Err(DbError::NotAuthorized(
                VIEW_SHARE_REFUSED_MESSAGE.to_string(),
            ));
        }
        let views = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &view_owner_select())
            .await?;
        let person = update_by.props.user_id.as_deref();
        if !views
            .iter()
            .all(|view| may_write_view(view, person, may_manage_shared))
        {
            return Err(DbError::NotAuthorized(
                VIEW_EDIT_REFUSED_MESSAGE.to_string(),
            ));
        }
        Ok(OnUpdate::new(update_by))
    }

    /// A person deletes a view shared with the project only if they may
    /// manage those, any other only if they made it. The delete is held to
    /// the views checked (`TableViewService.onBeforeDelete`).
    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        if delete_by.props.is_root || delete_by.props.is_master_admin {
            return Ok(OnDelete::new(delete_by));
        }
        let may_manage_shared = may_manage_shared_views(&delete_by.props, "DeleteTableView");
        let views = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &view_owner_select())
            .await?;
        let person = delete_by.props.user_id.as_deref();
        if !views
            .iter()
            .all(|view| may_write_view(view, person, may_manage_shared))
        {
            return Err(DbError::NotAuthorized(
                VIEW_DELETE_REFUSED_MESSAGE.to_string(),
            ));
        }
        Ok(OnDelete::new(delete_by))
    }
}

/// Carried from `MonitorStatusTimelineHooks::on_before_delete` to `on_delete_success`
/// when a single timeline row is deleted by `_id` (#14073).
#[derive(Debug, Clone)]
pub(super) struct SingleTimelineDeleteCarry {
    pub(super) event_id: Uuid,
    pub(super) monitor_id: String,
    pub(super) previous_id: Option<String>,
    /// Next `endsAt` written to `previous_id` (`None` writes SQL `NULL`, reopening predecessor).
    pub(super) next_ends_at: Option<Value>,
}

pub(super) fn single_row_id_in_query(query: &Map<String, Value>) -> Option<Uuid> {
    match query.get("_id") {
        Some(Value::String(s)) => Uuid::parse_str(s.trim()).ok(),
        Some(Value::Object(obj)) => obj
            .get("value")
            .and_then(Value::as_str)
            .and_then(|s| Uuid::parse_str(s.trim()).ok()),
        _ => None,
    }
}

pub(super) fn row_uuid_str(row: &PgRow, key: &str) -> Option<String> {
    match row.get(key) {
        Some(Value::String(s)) if !s.trim().is_empty() => Some(s.trim().to_string()),
        Some(Value::Object(obj)) => obj
            .get("_id")
            .or_else(|| obj.get("value"))
            .and_then(Value::as_str)
            .map(|s| s.trim().to_string()),
        _ => None,
    }
}

pub(super) fn row_timestamp_ms(row: &PgRow, key: &str) -> Option<i64> {
    match row.get(key) {
        Some(Value::String(s)) => DateTime::parse_from_rfc3339(s.trim())
            .ok()
            .map(|dt| dt.timestamp_millis()),
        Some(Value::Object(obj)) => obj
            .get("value")
            .and_then(Value::as_str)
            .and_then(|s| DateTime::parse_from_rfc3339(s.trim()).ok())
            .map(|dt| dt.timestamp_millis()),
        _ => None,
    }
}

pub(super) fn timeline_event_select() -> Map<String, Value> {
    let mut sel = Map::new();
    sel.insert("_id".to_string(), Value::Bool(true));
    sel.insert("monitorId".to_string(), Value::Bool(true));
    sel.insert("monitorStatusId".to_string(), Value::Bool(true));
    sel.insert("projectId".to_string(), Value::Bool(true));
    sel.insert("startsAt".to_string(), Value::Bool(true));
    sel.insert("endsAt".to_string(), Value::Bool(true));
    sel
}

/// `MonitorStatusTimeline` hooks implementing Node's `MonitorStatusTimelineService`
/// single-row neighbour re-chaining & delete-by-query history protection (#14073).
#[derive(Debug, Default, Clone, Copy)]
pub struct MonitorStatusTimelineHooks;

#[async_trait]
impl ModelHooks for MonitorStatusTimelineHooks {
    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &timeline_event_select())
            .await?;
        if rows.is_empty() {
            return Ok(OnDelete::new(delete_by));
        }

        // Mode 1: Single-row delete by `_id` (`MonitorStatusEventDelete.decide`).
        if let Some(target_id) = single_row_id_in_query(&delete_by.query) {
            if rows.len() == 1 {
                let target = &rows[0];
                let Some(monitor_id) = row_uuid_str(target, "monitorId") else {
                    return Ok(OnDelete::new(delete_by));
                };
                let mut m_query = Map::new();
                m_query.insert("monitorId".to_string(), Value::String(monitor_id.clone()));
                let mut sort = Map::new();
                sort.insert("startsAt".to_string(), Value::String("ASC".to_string()));
                let mut all_events = ctx
                    .service
                    .find_by(
                        ctx.table,
                        m_query,
                        Some(&timeline_event_select()),
                        Some(&sort),
                        0,
                        10_000,
                        &InteractionProps::root_no_hooks(),
                        false,
                    )
                    .await?
                    .rows;
                all_events.sort_by(|a, b| {
                    row_timestamp_ms(a, "startsAt")
                        .unwrap_or_default()
                        .cmp(&row_timestamp_ms(b, "startsAt").unwrap_or_default())
                        .then_with(|| {
                            row_uuid_str(a, "_id")
                                .unwrap_or_default()
                                .cmp(&row_uuid_str(b, "_id").unwrap_or_default())
                        })
                });

                if all_events.len() <= 1 {
                    return Err(DbError::BadData(
                        MONITOR_STATUS_ONLY_EVENT_DELETE_MESSAGE.to_string(),
                    ));
                }

                let target_id_str = target_id.to_string();
                let Some(pos) = all_events.iter().position(|r| {
                    row_uuid_str(r, "_id").is_some_and(|id| id.eq_ignore_ascii_case(&target_id_str))
                }) else {
                    return Ok(OnDelete::new(delete_by));
                };

                let now_ms = Utc::now().timestamp_millis();
                let kept_from = now_ms - KEPT_STATUS_HISTORY_DAYS * 86_400_000;
                let (previous_id, next_ends_at) = if pos == 0 {
                    let after_starts = all_events
                        .get(1)
                        .and_then(|r| row_timestamp_ms(r, "startsAt"));
                    let in_effect_until = row_timestamp_ms(target, "endsAt").or(after_starts);
                    if in_effect_until.is_none_or(|until| until > kept_from) {
                        return Err(DbError::BadData(
                            MONITOR_STATUS_OLDEST_WITHIN_90_DAYS_DELETE_MESSAGE.to_string(),
                        ));
                    }
                    (None, None)
                } else {
                    let prev_id = row_uuid_str(&all_events[pos - 1], "_id");
                    let next_ends = if let Some(after) = all_events.get(pos + 1) {
                        after.get("startsAt").cloned()
                    } else {
                        target.get("endsAt").cloned().filter(|v| !v.is_null())
                    };
                    (prev_id, next_ends)
                };

                let carry = SingleTimelineDeleteCarry {
                    event_id: target_id,
                    monitor_id,
                    previous_id,
                    next_ends_at,
                };
                return Ok(OnDelete::with_carry_forward(
                    delete_by,
                    CarryForward::new(carry),
                ));
            }
        }

        // Mode 2: Delete-by-query (`StateTimelineRowsKept`: keep newest row per monitor
        // AND every row covering any part of the last 90 days).
        let now_ms = Utc::now().timestamp_millis();
        let kept_from = now_ms - KEPT_STATUS_HISTORY_DAYS * 86_400_000;
        let mut monitors: HashSet<String> = HashSet::new();
        for row in &rows {
            if let Some(mid) = row_uuid_str(row, "monitorId") {
                monitors.insert(mid);
            }
        }

        let mut protected_ids: HashSet<String> = HashSet::new();
        for monitor_id in monitors {
            let mut m_query = Map::new();
            m_query.insert("monitorId".to_string(), Value::String(monitor_id));
            let mut all_events = ctx
                .service
                .find_by(
                    ctx.table,
                    m_query,
                    Some(&timeline_event_select()),
                    None,
                    0,
                    10_000,
                    &InteractionProps::root_no_hooks(),
                    false,
                )
                .await?
                .rows;
            all_events.sort_by(|a, b| {
                row_timestamp_ms(a, "startsAt")
                    .unwrap_or_default()
                    .cmp(&row_timestamp_ms(b, "startsAt").unwrap_or_default())
                    .then_with(|| {
                        row_timestamp_ms(a, "endsAt")
                            .unwrap_or(i64::MAX)
                            .cmp(&row_timestamp_ms(b, "endsAt").unwrap_or(i64::MAX))
                    })
                    .then_with(|| {
                        row_uuid_str(a, "_id")
                            .unwrap_or_default()
                            .cmp(&row_uuid_str(b, "_id").unwrap_or_default())
                    })
            });
            // Keep newest row.
            if let Some(last_id) = all_events.last().and_then(|r| row_uuid_str(r, "_id")) {
                protected_ids.insert(last_id.to_ascii_lowercase());
            }
            // Keep any row whose endsAt > kept_from or open orphan whose next row starts > kept_from.
            for (idx, ev) in all_events.iter().enumerate() {
                let ends_ms = row_timestamp_ms(ev, "endsAt").or_else(|| {
                    all_events
                        .get(idx + 1)
                        .and_then(|next| row_timestamp_ms(next, "startsAt"))
                });
                if ends_ms.is_none_or(|until| until > kept_from) {
                    if let Some(eid) = row_uuid_str(ev, "_id") {
                        protected_ids.insert(eid.to_ascii_lowercase());
                    }
                }
            }
        }

        let deletable_ids: Vec<Value> = rows
            .iter()
            .filter_map(|r| row_uuid_str(r, "_id"))
            .filter(|id| !protected_ids.contains(&id.to_ascii_lowercase()))
            .map(Value::String)
            .collect();

        let mut narrowed: HashMap<String, Value> = HashMap::new();
        narrowed.insert(
            "_id".to_string(),
            json!({ "_type": "Includes", "value": deletable_ids }),
        );
        delete_by.query = narrowed.into_iter().collect();
        Ok(OnDelete::new(delete_by))
    }

    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(carry) = on_delete.carry_forward.take::<SingleTimelineDeleteCarry>() else {
            return Ok(());
        };
        if !deleted_ids.contains(&carry.event_id) {
            return Ok(());
        }

        // 1. Re-chain predecessor's `endsAt` (explicit NULL if deleted row was current).
        if let Some(prev_id) = &carry.previous_id {
            let mut q = Map::new();
            q.insert("_id".to_string(), Value::String(prev_id.clone()));
            let mut data = Map::new();
            data.insert(
                "endsAt".to_string(),
                carry.next_ends_at.clone().unwrap_or(Value::Null),
            );
            let mut upd = UpdateBy::new(q, data, InteractionProps::root_no_hooks());
            upd.limit = 1;
            ctx.service.update_by(ctx.table, upd).await?;
        }

        // 2. Refresh Monitor.currentMonitorStatusId from the surviving latest timeline row.
        let mut m_query = Map::new();
        m_query.insert(
            "monitorId".to_string(),
            Value::String(carry.monitor_id.clone()),
        );
        let mut sort = Map::new();
        sort.insert("startsAt".to_string(), Value::String("DESC".to_string()));
        let latest = ctx
            .service
            .find_by(
                ctx.table,
                m_query,
                Some(&timeline_event_select()),
                Some(&sort),
                0,
                1,
                &InteractionProps::root_no_hooks(),
                false,
            )
            .await?
            .rows;

        if let Some(surviving_status_id) = latest
            .first()
            .and_then(|r| row_uuid_str(r, "monitorStatusId"))
        {
            if let Some(monitor_table) = find_table("Monitor") {
                let monitor_id = Uuid::parse_str(&carry.monitor_id).ok();
                let mut mq = Map::new();
                mq.insert("_id".to_string(), Value::String(carry.monitor_id));
                let mut mdata = Map::new();
                mdata.insert(
                    "currentMonitorStatusId".to_string(),
                    Value::String(surviving_status_id),
                );
                let mut upd = UpdateBy::new(mq, mdata, InteractionProps::root_no_hooks());
                upd.limit = 1;
                ctx.service.update_by(monitor_table, upd).await?;
                if let (Some(pool), Some(monitor)) = (ctx.service.primary_pool(), monitor_id) {
                    follow_monitor_status(pool, &[monitor]).await;
                }
            }
        }
        Ok(())
    }
}
