//! TableViewHooks and MonitorStatusTimelineHooks.

use super::*;
use ou_db_pg::query::extract_uuid;
use ou_model_hooks::network_device_status::follow_monitor_status;

/// `TableView`'s hooks (Node's `TableViewService`).
#[derive(Debug, Clone, Copy, Default)]
pub struct TableViewHooks;

/// The person `props` reads views as, unless OneUptime itself, a master
/// admin or a caller who is no person reads them: all of them.
pub(super) fn reading_person(props: &InteractionProps) -> Option<&str> {
    if props.is_root || props.is_master_admin {
        return None;
    }
    props.user_id.as_deref()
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
    /// A person reads, and counts, the views shared with the project and
    /// their own (`TableViewService.findBy`, `countBy`).
    async fn on_before_find(
        &self,
        _ctx: HookContext<'_>,
        mut find_by: FindBy,
    ) -> Result<OnFind, DbError> {
        if let Some(person) = reading_person(&find_by.props) {
            let predicate = ScopePredicate::MadeByOrShared {
                // An id that is none made no view.
                person: Uuid::parse_str(person).unwrap_or_default(),
                said_in: "facets".to_string(),
                shared: SHARED_WITH_PROJECT.to_string(),
            };
            if !find_by.narrowed_by.contains(&predicate) {
                find_by.narrowed_by.push(predicate);
            }
        }
        Ok(OnFind::new(find_by))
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
    extract_uuid(query.get("_id")?).ok()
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

/// Maximum candidate rows fetched to tie-break timeline events sharing an identical `startsAt`.
const TIMELINE_TIE_BREAK_LIMIT: u32 = 50;

pub(super) fn value_timestamp_ms(value: &Value) -> Option<i64> {
    match value {
        Value::String(s) => DateTime::parse_from_rfc3339(s.trim())
            .ok()
            .map(|dt| dt.timestamp_millis()),
        Value::Object(obj) => obj
            .get("value")
            .and_then(Value::as_str)
            .and_then(|s| DateTime::parse_from_rfc3339(s.trim()).ok())
            .map(|dt| dt.timestamp_millis()),
        _ => None,
    }
}

pub(super) fn row_timestamp_ms(row: &PgRow, key: &str) -> Option<i64> {
    value_timestamp_ms(row.get(key)?)
}

pub(super) fn timeline_event_select() -> Map<String, Value> {
    let mut sel = Map::new();
    sel.insert("_id".to_string(), Value::Bool(true));
    sel.insert("monitorId".to_string(), Value::Bool(true));
    sel.insert("monitorStatusId".to_string(), Value::Bool(true));
    sel.insert("projectId".to_string(), Value::Bool(true));
    sel.insert("startsAt".to_string(), Value::Bool(true));
    sel.insert("endsAt".to_string(), Value::Bool(true));
    sel.insert("createdAt".to_string(), Value::Bool(true));
    sel
}

/// Deterministic ordering key for two timeline events sharing the same `startsAt`:
/// open rows (`endsAt IS NULL`) follow closed rows, then later `createdAt`, then higher `_id`.
fn same_start_rank(row: &PgRow) -> (bool, i64, String) {
    let is_open = row.get("endsAt").is_none_or(Value::is_null);
    let created_ms = row_timestamp_ms(row, "createdAt").unwrap_or(i64::MIN);
    let id = row_uuid_str(row, "_id").unwrap_or_default();
    (is_open, created_ms, id)
}

/// Picks the deterministic first row from `rows` (ordered by `startsAt` in `order`),
/// tie-breaking rows that share the leading `startsAt`.
fn pick_tie_broken_event(rows: Vec<PgRow>, order: &str) -> Option<PgRow> {
    let mut iter = rows.into_iter();
    let first = iter.next()?;
    let leading_start = row_timestamp_ms(&first, "startsAt");
    let mut best = first;
    for row in iter {
        if row_timestamp_ms(&row, "startsAt") != leading_start {
            break;
        }
        let better = if order.eq_ignore_ascii_case("DESC") {
            same_start_rank(&row) > same_start_rank(&best)
        } else {
            same_start_rank(&row) < same_start_rank(&best)
        };
        if better {
            best = row;
        }
    }
    Some(best)
}

/// `MonitorStatusTimeline` hooks implementing Node's `MonitorStatusTimelineService`
/// single-row neighbour re-chaining (#14073).
#[derive(Debug, Default, Clone, Copy)]
pub struct MonitorStatusTimelineHooks;

impl MonitorStatusTimelineHooks {
    /// The first event of the monitor but `event`, by when they start: the earliest (`"ASC"`) or
    /// the latest (`"DESC"`) of those whose start is as `starts` asks, an operator of the query
    /// and a time, or of all, with deterministic tie-breaking on identical `startsAt`.
    async fn other_event(
        ctx: HookContext<'_>,
        monitor_id: &str,
        event: Uuid,
        starts: Option<(&str, &Value)>,
        order: &str,
    ) -> Result<Option<PgRow>, DbError> {
        let mut query = Map::from_iter([
            ("monitorId".to_string(), json!(monitor_id)),
            (
                "_id".to_string(),
                json!({ "_type": "NotEqual", "value": event }),
            ),
        ]);
        if let Some((operator, at)) = starts {
            query.insert(
                "startsAt".to_string(),
                json!({ "_type": operator, "value": at }),
            );
        }
        let sort = Map::from_iter([("startsAt".to_string(), json!(order))]);
        let found = ctx
            .service
            .find_by(
                ctx.table,
                query,
                Some(&timeline_event_select()),
                Some(&sort),
                0,
                TIMELINE_TIE_BREAK_LIMIT,
                &InteractionProps::root_no_hooks(),
                false,
            )
            .await?;
        Ok(pick_tie_broken_event(found.rows, order))
    }
}

#[async_trait]
impl ModelHooks for MonitorStatusTimelineHooks {
    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        // A delete by a query is a clean-up, not a correction: it moves no event, and the service
        // has narrowed it to the events that are over (`ou_db_pg::rows_kept`).
        let Some(target_id) = single_row_id_in_query(&delete_by.query) else {
            return Ok(OnDelete::new(delete_by));
        };
        // The one event named by its id: the event before it closes the gap it leaves
        // (`MonitorStatusEventDelete.decide`).
        let found = ctx
            .service
            .find_one_row_and_hold_delete_to_it(ctx.table, &mut delete_by, &timeline_event_select())
            .await?;
        let Some(target) = &found.row else {
            return Ok(OnDelete::new(delete_by));
        };
        let Some(monitor_id) = row_uuid_str(target, "monitorId") else {
            return Ok(OnDelete::new(delete_by));
        };
        let starts_at = target.get("startsAt").filter(|at| !at.is_null());
        let (before, after) = match starts_at {
            Some(at) => (
                Self::other_event(
                    ctx,
                    &monitor_id,
                    target_id,
                    Some(("LessThanOrEqual", at)),
                    "DESC",
                )
                .await?,
                Self::other_event(
                    ctx,
                    &monitor_id,
                    target_id,
                    Some(("GreaterThan", at)),
                    "ASC",
                )
                .await?,
            ),
            None => (None, None),
        };
        if before.is_none()
            && after.is_none()
            && Self::other_event(ctx, &monitor_id, target_id, None, "ASC")
                .await?
                .is_none()
        {
            return Err(DbError::BadData(
                MONITOR_STATUS_ONLY_EVENT_DELETE_MESSAGE.to_string(),
            ));
        }

        let (previous_id, next_ends_at) = if let Some(before) = before {
            let candidate = match &after {
                Some(after) => after.get("startsAt").filter(|at| !at.is_null()).cloned(),
                None => target.get("endsAt").filter(|at| !at.is_null()).cloned(),
            };
            // Never shorten a surviving predecessor: an already-open predecessor (`endsAt IS NULL`)
            // stays open, and a finite `endsAt` later than `candidate` is preserved.
            let next_ends_at = match (before.get("endsAt").filter(|at| !at.is_null()), candidate) {
                (None, _) | (Some(_), None) => None,
                (Some(existing), Some(cand)) => {
                    let existing_ms = value_timestamp_ms(existing);
                    let cand_ms = value_timestamp_ms(&cand);
                    if existing_ms.zip(cand_ms).is_some_and(|(e, c)| e > c) {
                        Some(existing.clone())
                    } else {
                        Some(cand)
                    }
                }
            };
            (row_uuid_str(&before, "_id"), next_ends_at)
        } else {
            let after_starts = after
                .as_ref()
                .and_then(|after| row_timestamp_ms(after, "startsAt"));
            let in_effect_until = row_timestamp_ms(target, "endsAt").or(after_starts);
            let kept_from = Utc::now().timestamp_millis() - KEPT_STATUS_HISTORY_DAYS * 86_400_000;
            if in_effect_until.is_none_or(|until| until > kept_from) {
                return Err(DbError::BadData(
                    MONITOR_STATUS_OLDEST_WITHIN_90_DAYS_DELETE_MESSAGE.to_string(),
                ));
            }
            (None, None)
        };
        let carry = SingleTimelineDeleteCarry {
            event_id: target_id,
            monitor_id,
            previous_id,
            next_ends_at,
        };
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(carry),
        ))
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

        // 2. Refresh Monitor.currentMonitorStatusId from the surviving latest timeline row
        // (with deterministic tie-breaking when rows share `startsAt`).
        let mut m_query = Map::new();
        m_query.insert(
            "monitorId".to_string(),
            Value::String(carry.monitor_id.clone()),
        );
        let mut sort = Map::new();
        sort.insert("startsAt".to_string(), Value::String("DESC".to_string()));
        let latest_rows = ctx
            .service
            .find_by(
                ctx.table,
                m_query,
                Some(&timeline_event_select()),
                Some(&sort),
                0,
                TIMELINE_TIE_BREAK_LIMIT,
                &InteractionProps::root_no_hooks(),
                false,
            )
            .await?
            .rows;
        let latest = pick_tie_broken_event(latest_rows, "DESC");

        if let Some(surviving_status_id) = latest
            .as_ref()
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
