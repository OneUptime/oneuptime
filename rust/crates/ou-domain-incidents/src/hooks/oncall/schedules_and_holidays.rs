use super::already_paged::Responder;
use super::*;
use crate::policy_runs::policy_notices::{RowAdded, RowsBeingRemoved, RuleRow};
use crate::policy_runs::policy_rosters::Rosters;
use crate::policy_runs::schedule_handoff::ServerUrl;
use crate::policy_runs::shift_reminders::renew_calendar_feeds;
use ou_model_hooks::schedules_due::{leave_due, BY_ID, OFF_ON_CALENDARS};

// ============================================================================
// ScheduleHooks (`OnCallDutyPolicySchedule`): firstLayerUsers (#14414 F1) &
// timezone wall-clock preservation (#14417 F5)
// ============================================================================

pub(super) const SCHEDULE_FIRST_LAYER_USERS_KEY: &str = "firstLayerUsers";
pub(super) const SCHEDULE_FIRST_LAYER_ROTATION_KEY: &str = "firstLayerRotation";
pub(super) const VALID_ROTATION_INTERVAL_TYPES: [&str; 5] =
    ["Hour", "Day", "Week", "Month", "Year"];

pub(super) fn default_first_layer_rotation() -> Value {
    json!({
        "_type": "Recurring",
        "value": {
            "intervalType": "Week",
            "intervalCount": {
                "_type": "PositiveNumber",
                "value": 1
            }
        }
    })
}

pub(super) fn read_first_layer_rotation(misc: &Map<String, Value>) -> Result<Value, DbError> {
    let Some(raw) = misc.get(SCHEDULE_FIRST_LAYER_ROTATION_KEY) else {
        return Ok(default_first_layer_rotation());
    };
    if raw.is_null() {
        return Ok(default_first_layer_rotation());
    }
    let invalid = || {
        refuse(format!(
            "{SCHEDULE_FIRST_LAYER_ROTATION_KEY} must be a rotation: how many hours, days, weeks, months or years each turn lasts."
        ))
    };
    let Some(obj) = raw.as_object() else {
        return invalid();
    };
    let inner = obj.get("value").and_then(Value::as_object).unwrap_or(obj);
    let interval_type = inner
        .get("intervalType")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if !VALID_ROTATION_INTERVAL_TYPES.contains(&interval_type) {
        return invalid();
    }
    let count_val = inner.get("intervalCount");
    let count = match count_val {
        Some(Value::Number(n)) => n.as_i64(),
        Some(Value::Object(m)) => m.get("value").and_then(Value::as_i64),
        _ => None,
    };
    let Some(count) = count.filter(|&c| c >= 1) else {
        return invalid();
    };
    Ok(json!({
        "_type": "Recurring",
        "value": {
            "intervalType": interval_type,
            "intervalCount": {
                "_type": "PositiveNumber",
                "value": count
            }
        }
    }))
}

/// Who takes turns in a new schedule from the start, and how long each turn lasts
/// (`ScheduleFirstLayer`).
struct FirstLayer {
    users: Vec<String>,
    rotation: Value,
}

/// The first layer the create asks for in its misc data (`readScheduleFirstLayer`); none when
/// it names nobody. The rotation is checked even then: a bad value is a mistake.
fn read_first_layer(misc: &Map<String, Value>) -> Result<Option<FirstLayer>, DbError> {
    let rotation = read_rotation_of_new_layer(&read_first_layer_rotation(misc)?)?;
    let users = read_misc_id_list(misc, SCHEDULE_FIRST_LAYER_USERS_KEY, "user")?;
    Ok((!users.is_empty()).then_some(FirstLayer { users, rotation }))
}

/// "Layer 1" as a new layer starts (`buildNewScheduleLayer`): on call around the clock from
/// this minute, its first hand-off one rotation later at the same time of day in `timezone`, or
/// at the last time OneUptime keeps.
fn first_layer_data(
    project_id: &str,
    schedule_id: &str,
    rotation: &Value,
    timezone: Option<&str>,
    now: DateTime<Utc>,
) -> Map<String, Value> {
    let starts_at = now
        .duration_trunc(ChronoDuration::minutes(1))
        .unwrap_or(now);
    let hand_off = step_rotation(
        starts_at,
        rotation_of(Some(rotation)),
        parse_timezone(timezone),
        1,
    )
    .min(ou_tz::latest());
    let moment = |at: DateTime<Utc>| json!(at.to_rfc3339_opts(SecondsFormat::Millis, true));
    object([
        ("projectId", json!(project_id)),
        ("onCallDutyPolicyScheduleId", json!(schedule_id)),
        ("name", json!("Layer 1")),
        ("startsAt", moment(starts_at)),
        ("handOffTime", moment(hand_off)),
        ("rotation", rotation.clone()),
    ])
}

/// Refuses a first layer that could not be added, before the schedule is saved
/// (`checkFirstLayerCanBeAdded`): the caller adds the layer and its people themselves, and
/// everybody picked is a member of the project.
async fn check_first_layer_can_be_added(
    ctx: HookContext<'_>,
    create_by: &CreateBy,
    first_layer: &FirstLayer,
) -> Result<(), DbError> {
    let props = &create_by.props;
    let Some(project_id) = project_of(&create_by.data, props.tenant_id.as_deref()) else {
        return refuse("A project is required to add people to a new on-call schedule.");
    };
    if !props.is_root && !props.is_master_admin {
        // Any schedule's id checks the same rights; the new one's is not known yet.
        let mut layer = first_layer_data(
            &project_id,
            RULE_RBAC_PLACEHOLDER_ID,
            &first_layer.rotation,
            None,
            Utc::now(),
        );
        layer.insert("order".to_string(), json!(1));
        let person = object([
            ("projectId", json!(project_id)),
            (
                "onCallDutyPolicyScheduleId",
                json!(RULE_RBAC_PLACEHOLDER_ID),
            ),
            (
                "onCallDutyPolicyScheduleLayerId",
                json!(RULE_RBAC_PLACEHOLDER_ID),
            ),
            ("userId", json!(RULE_RBAC_PLACEHOLDER_ID)),
            ("order", json!(1)),
        ]);
        for (name, row) in [
            ("OnCallDutyPolicyScheduleLayer", &layer),
            ("OnCallDutyPolicyScheduleLayerUser", &person),
        ] {
            ctx.service
                .rbac()
                .check_create_permission(table(name)?, row, props, Vec::new())?;
        }
    }
    let members = ("TeamMember", "userId");
    if !are_in_project(ctx, &project_id, members, &first_layer.users).await? {
        return refuse("Some of the people picked to take turns are not members of this project.");
    }
    Ok(())
}

/// Adds the first layer of a schedule just created, with the people who take turns in it, in
/// order (`addFirstLayer`), as the caller: with the same roster and messages as a layer and
/// people added by hand. The schedule is saved already, so nothing here fails it: a person who
/// cannot be added is logged and left out, and the others still take their turns.
async fn add_first_layer(
    ctx: HookContext<'_>,
    schedule: &PgRow,
    first_layer: &FirstLayer,
    props: &InteractionProps,
) {
    let ids = (
        schedule.get("_id").and_then(read_id),
        project_of(schedule, props.tenant_id.as_deref()),
    );
    let (Some(schedule_id), Some(project_id)) = ids else {
        error!("The first layer of a new on-call schedule was not added: the schedule has no id or project");
        return;
    };
    let layer = first_layer_data(
        &project_id,
        &schedule_id,
        &first_layer.rotation,
        schedule.get("timezone").and_then(Value::as_str),
        Utc::now(),
    );
    let layer_id = match create_as(ctx, "OnCallDutyPolicyScheduleLayer", layer, props).await {
        Ok(layer_id) => layer_id,
        Err(err) => {
            error!(%schedule_id, %project_id, error = %err, "Error adding the first layer of a new on-call schedule");
            return;
        }
    };
    // One at a time: with no turn given, each takes the last.
    for user_id in &first_layer.users {
        let person = object([
            ("projectId", json!(project_id)),
            ("onCallDutyPolicyScheduleId", json!(schedule_id)),
            ("onCallDutyPolicyScheduleLayerId", json!(layer_id)),
            ("userId", json!(user_id)),
        ]);
        let added = create_as(ctx, "OnCallDutyPolicyScheduleLayerUser", person, props).await;
        if let Err(err) = added {
            error!(%schedule_id, %project_id, %layer_id, %user_id, error = %err, "Error adding a person to the first layer of a new on-call schedule");
        }
    }
}

/// Makes a row as `props`, and gives its id.
async fn create_as(
    ctx: HookContext<'_>,
    name: &str,
    data: Map<String, Value>,
    props: &InteractionProps,
) -> Result<String, DbError> {
    let created = ctx
        .service
        .create(table(name)?, data, props, Vec::new())
        .await?;
    created
        .record
        .get("_id")
        .and_then(read_id)
        .ok_or_else(|| DbError::Database(format!("The new {name} has no id.")))
}

/// A schedule that is given another time zone.
#[derive(Debug, Clone, Copy)]
struct TimezoneMove {
    schedule: Uuid,
    project: Uuid,
    from: Tz,
    to: Tz,
}

/// The schedules that an update moves to another time zone.
struct TimezoneMoves(Vec<TimezoneMove>);

impl TimezoneMove {
    /// The move of `schedule` to `to`, unless it stands there, or in no zone there is.
    fn of(schedule: &PgRow, to: Tz) -> Option<Self> {
        let id = |column: &str| Uuid::parse_str(&schedule.get(column).and_then(read_id)?).ok();
        let from: Tz = schedule.get("timezone")?.as_str()?.trim().parse().ok()?;
        (from != to).then_some(Self {
            schedule: id("_id")?,
            project: id("projectId")?,
            from,
            to,
        })
    }

    /// What is written to `layer`, a row of the schedule, for each of its times to read on the
    /// clock as before.
    fn of_layer(&self, layer: &PgRow) -> Map<String, Value> {
        let mut moved = Map::new();
        for column in ["startsAt", "handOffTime"] {
            if let Some(at) = layer.get(column).and_then(moment_of) {
                let at = move_moment_to_timezone(at, self.from, self.to);
                let at = at.to_rfc3339_opts(SecondsFormat::Millis, true);
                moved.insert(column.to_string(), json!(at));
            }
        }
        if let Some(hours) = layer.get("restrictionTimes") {
            let hours = move_restriction_times_json_to_timezone(hours, self.from, self.to);
            moved.insert("restrictionTimes".to_string(), hours);
        }
        moved
    }

    /// Moves the schedule's layers. The hooks of a layer are left out: they judge the hours a
    /// person writes, and would tell the people of each layer while the next is still on the old
    /// clock. A layer that cannot be moved keeps no other from it.
    async fn move_layers(&self, ctx: HookContext<'_>) -> Result<(), DbError> {
        let mut props = InteractionProps::root();
        props.ignore_hooks = true;
        let layer_table = table("OnCallDutyPolicyScheduleLayer")?;
        let of_schedule = json!(self.schedule.to_string());
        let layers = ctx
            .service
            .find_by(
                layer_table,
                object([("onCallDutyPolicyScheduleId", of_schedule)]),
                Some(&columns(&[
                    "_id",
                    "startsAt",
                    "handOffTime",
                    "restrictionTimes",
                ])),
                None,
                0,
                LIMIT_PER_PROJECT,
                &props,
                false,
            )
            .await?;
        for layer in layers.rows {
            let id = layer.get("_id").and_then(read_id);
            let Some(id) = id.and_then(|id| Uuid::parse_str(&id).ok()) else {
                continue;
            };
            let moved = self.of_layer(&layer);
            if moved.is_empty() {
                continue;
            }
            if let Err(error) = ctx
                .service
                .update_one_by_id(layer_table, id, moved, None, &props)
                .await
            {
                error!(layer_id = %id, %error, "Could not move a layer of an on-call schedule to the schedule's new time zone");
            }
        }
        Ok(())
    }
}

pub(super) struct ScheduleHooks {
    pub(super) postgres: Option<PgPool>,
    /// What works out again who is on call in a schedule.
    pub(super) schedules: EscalationRuleTargetHooks,
}

/// The on-call user groups that followed the schedules a delete takes away.
#[derive(Debug, Clone)]
pub(super) struct UserGroupsOfDeletedSchedules(Vec<Uuid>);

#[async_trait]
impl ModelHooks for ScheduleHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        if let Some(first_layer) = read_first_layer(&create_by.misc_data_props)? {
            check_first_layer_can_be_added(ctx, &create_by, &first_layer).await?;
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        if let Some(first_layer) = read_first_layer(&on_create.create_by.misc_data_props)? {
            add_first_layer(ctx, &created, &first_layer, &on_create.create_by.props).await;
        }
        Ok(created)
    }

    /// The schedules that the update moves to another time zone, read while they stand in the old
    /// one.
    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let written = update_by.data.get("timezone").and_then(Value::as_str);
        let Some(Ok(to)) = written.map(|zone| zone.trim().parse::<Tz>()) else {
            return Ok(OnUpdate::new(update_by));
        };
        let select = columns(&["_id", "projectId", "timezone"]);
        let moves: Vec<TimezoneMove> = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
            .await?
            .iter()
            .filter_map(|schedule| TimezoneMove::of(schedule, to))
            .collect();
        if moves.is_empty() {
            return Ok(OnUpdate::new(update_by));
        }
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(TimezoneMoves(moves)),
        ))
    }

    /// A new name is in the calendars that show the schedule from their next fetch on. The layers
    /// of a schedule in another time zone move with it: a 09:00 hand-off stays at 09:00. Once all
    /// of them have, who is on call is worked out, and whoever comes or goes is told; the hand-off
    /// job makes up for a server that stops before it.
    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let is_renamed = on_update.update_by.data.contains_key("name");
        if let Some(pool) = self.postgres.as_ref().filter(|_| is_renamed) {
            renew_calendar_feeds(pool, updated_ids).await;
        }
        let Some(TimezoneMoves(moves)) = on_update.carry_forward.take::<TimezoneMoves>() else {
            return Ok(());
        };
        for moved in moves {
            let sched_uuid = moved.schedule;
            if !updated_ids.contains(&sched_uuid) {
                continue;
            }
            if let Err(error) = moved.move_layers(ctx).await {
                error!(schedule_id = %sched_uuid, %error, "Could not read the layers of an on-call schedule to move them to its new time zone");
            }
            if let Some(ref pool) = self.postgres {
                if let Err(err) = sqlx::query(
                    r#"UPDATE "OnCallDutyPolicySchedule"
                       SET "rosterRefreshDueAt" = NOW(), "updatedAt" = NOW()
                       WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                )
                .bind(sched_uuid)
                .execute(pool)
                .await
                {
                    tracing::error!(
                        schedule_id = %sched_uuid,
                        error = %err,
                        "Failed marking schedule rosterRefreshDueAt after timezone update"
                    );
                    leave_due(pool, None, BY_ID, &[sched_uuid], Utc::now()).await;
                }
                self.schedules
                    .refresh_schedule_on_attachment_change(pool, moved.project, sched_uuid)
                    .await;
            }
        }
        Ok(())
    }

    /// The on-call user groups that follow the schedules being deleted:
    /// their links cascade away with the schedules, so they are found now
    /// (Node's onBeforeDelete `findIdsFollowingSchedules`).
    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let Some(ref pool) = self.postgres else {
            return Ok(OnDelete::new(delete_by));
        };
        let select = object([("_id", json!(true))]);
        let schedules: Vec<Uuid> = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
            .await?
            .iter()
            .filter_map(|row| row.get("_id").and_then(read_id))
            .filter_map(|id| Uuid::parse_str(&id).ok())
            .collect();
        let groups =
            ou_notifications::workspace_user_groups::groups_following_schedules(pool, &schedules)
                .await;
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(UserGroupsOfDeletedSchedules(groups)),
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
        if let Some(ref pool) = self.postgres {
            match sqlx::query_scalar::<_, Uuid>(
                r#"UPDATE "OnCallDutyPolicyTimeLog"
                   SET "endsAt" = NOW(), "updatedAt" = NOW()
                   WHERE "onCallDutyPolicyScheduleId" = ANY($1)
                     AND "endsAt" IS NULL
                     AND "deletedAt" IS NULL
                   RETURNING "_id""#,
            )
            .bind(deleted_ids)
            .fetch_all(pool)
            .await
            {
                Ok(ended) => {
                    ctx.service
                        .announce_update("OnCallDutyPolicyTimeLog", &ended, &["endsAt"])
                        .await;
                }
                Err(err) => error!(
                    error = %err,
                    "Failed to close open OnCallDutyPolicyTimeLog stints for deleted schedules"
                ),
            }
            if let Err(err) = sqlx::query(
                r#"UPDATE "OnCallDutyPolicyScheduleCalendarFeed"
                   SET "deletedAt" = NOW(), "updatedAt" = NOW()
                   WHERE "onCallDutyPolicyScheduleId" = ANY($1)
                     AND "deletedAt" IS NULL"#,
            )
            .bind(deleted_ids)
            .execute(pool)
            .await
            {
                error!(
                    error = %err,
                    "Failed to soft-delete calendar feeds for deleted schedules"
                );
            }
            for cascade_table in [
                "OnCallDutyPolicyScheduleLayerUser",
                "OnCallDutyPolicyScheduleLayer",
                "OnCallDutyPolicyEscalationRuleSchedule",
            ] {
                if let Err(err) = sqlx::query(sqlx::AssertSqlSafe(format!(
                    r#"UPDATE "{cascade_table}"
                       SET "deletedAt" = NOW(), "updatedAt" = NOW()
                       WHERE "onCallDutyPolicyScheduleId" = ANY($1) AND "deletedAt" IS NULL"#
                )))
                .bind(deleted_ids)
                .execute(pool)
                .await
                {
                    error!(
                        table = cascade_table,
                        error = %err,
                        "Failed to cascade soft-delete child rows for deleted schedules"
                    );
                }
            }
            // The on-call user groups that followed them, found before the
            // delete took their links away, are looked at once they are gone:
            // each keeps the people of the schedules it still follows, and one
            // that followed only these stops being kept in step (Node's
            // onDeleteSuccess `requestSync`).
            if let Some(UserGroupsOfDeletedSchedules(groups)) = on_delete
                .carry_forward
                .take::<UserGroupsOfDeletedSchedules>(
            ) {
                ou_notifications::workspace_user_groups::request_sync_for_groups(pool, &groups)
                    .await;
            }
            if let Err(err) = sqlx::query(
                r#"DELETE FROM "WorkspaceUserGroupOnCallDutyPolicySchedule"
                   WHERE "onCallDutyPolicyScheduleId" = ANY($1)"#,
            )
            .bind(deleted_ids)
            .execute(pool)
            .await
            {
                error!(
                    error = %err,
                    "Failed to unlink WorkspaceUserGroup rows for deleted schedules"
                );
            }
        }
        Ok(())
    }
}

// ============================================================================
// HolidayCalendarHooks & HolidayHooks (#14417 Finding 4)
// ============================================================================

pub(super) const MAX_HOLIDAY_CALENDARS_PER_PROJECT: u64 = 50;

#[derive(Debug, Clone)]
pub(super) struct HolidayCalendarLinkChangeCarryForward {
    pub(super) link_changed: bool,
}

/// The schedules off on the holiday calendars a delete removes, read before it: the delete
/// itself takes the calendars off their layers.
#[derive(Debug)]
struct HolidayCalendarDeleteCarryForward {
    schedule_ids: Vec<Uuid>,
}

pub(super) struct HolidayCalendarHooks {
    pub(super) postgres: Option<PgPool>,
}

impl HolidayCalendarHooks {
    /// Has the next roster run work out who is on call on the schedules that were off on the
    /// deleted calendars: their layers are on every day now.
    async fn refresh_deleted_calendar_schedules(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) {
        if deleted_ids.is_empty() {
            return;
        }
        let Some(carried) = on_delete
            .carry_forward
            .take::<HolidayCalendarDeleteCarryForward>()
        else {
            return;
        };
        if let Some(pool) = self
            .postgres
            .as_ref()
            .or_else(|| ctx.service.primary_pool())
        {
            if let Err(err) =
                crate::pg::mark_schedules_for_roster_refresh(pool, &carried.schedule_ids).await
            {
                tracing::error!(
                    error = %err,
                    schedules = carried.schedule_ids.len(),
                    "Could not have the schedules off on a deleted holiday calendar worked out again"
                );
                leave_due(pool, None, BY_ID, &carried.schedule_ids, Utc::now()).await;
            }
        }
    }
}

/// A calendar's name without the white space around it; one that is blank is none.
fn trim_name(data: &mut PgRow) {
    if let Some(Value::String(name)) = data.get_mut("name") {
        *name = js::trim(name).to_string();
    }
}

/// The link a write gives a calendar, and its host; none for a calendar without one
/// (`isNoLink`, `checkLink`).
fn written_link(value: Option<&Value>) -> Result<Option<(String, String)>, DbError> {
    let link = match value {
        None | Some(Value::Null) => return Ok(None),
        Some(Value::String(link)) if js::trim(link).is_empty() => return Ok(None),
        // What is no text is no link.
        Some(link) => link.as_str().unwrap_or(""),
    };
    match normalize_external_calendar_link(link) {
        Ok(link) => Ok(Some(link)),
        Err(problem) => refuse(problem),
    }
}

#[async_trait]
impl ModelHooks for HolidayCalendarHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        check_holiday_calendar_access(ctx.table, DatabaseRequestType::Create, &create_by.props)?;
        let Some(project_id) = project_of(&create_by.data, create_by.props.tenant_id.as_deref())
        else {
            return refuse("projectId is required");
        };
        let existing = ctx
            .service
            .count_by(
                ctx.table,
                object([("projectId", json!(project_id))]),
                None,
                &InteractionProps::root(),
                false,
            )
            .await?;
        if existing.count >= MAX_HOLIDAY_CALENDARS_PER_PROJECT {
            return refuse(format!(
                "A project can have at most {MAX_HOLIDAY_CALENDARS_PER_PROJECT} holiday calendars."
            ));
        }

        trim_name(&mut create_by.data);
        if let Some((normalized, host)) = written_link(create_by.data.get("calendarUrl"))? {
            create_by
                .data
                .insert("calendarUrl".to_string(), json!(normalized));
            create_by
                .data
                .insert("calendarHost".to_string(), json!(host));
            create_by.data.insert(
                "nextReadAt".to_string(),
                json!(Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)),
            );
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        check_holiday_calendar_access(ctx.table, DatabaseRequestType::Update, &update_by.props)?;
        trim_name(&mut update_by.data);
        if !update_by.data.contains_key("calendarUrl") {
            return Ok(OnUpdate::new(update_by));
        }

        // Derived/computed columns (`update: []`) are staged in `server_set_columns` so RBAC
        // checks only the caller's payload and non-root calendar edits succeed (`A4-T2-01`).
        if let Some((normalized, host)) = written_link(update_by.data.get("calendarUrl"))? {
            update_by
                .data
                .insert("calendarUrl".to_string(), json!(normalized));
            update_by
                .server_set_columns
                .insert("calendarHost".to_string(), json!(host));
            update_by
                .server_set_columns
                .insert("lastReadAt".to_string(), Value::Null);
            update_by
                .server_set_columns
                .insert("lastReadAttemptAt".to_string(), Value::Null);
            update_by
                .server_set_columns
                .insert("lastReadError".to_string(), Value::Null);
            update_by
                .server_set_columns
                .insert("lastReadHttpStatus".to_string(), Value::Null);
            update_by
                .server_set_columns
                .insert("contentDigest".to_string(), Value::Null);
            update_by.server_set_columns.insert(
                "nextReadAt".to_string(),
                json!(Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)),
            );
        } else {
            update_by
                .data
                .insert("calendarUrl".to_string(), Value::Null);
            update_by
                .server_set_columns
                .insert("calendarHost".to_string(), Value::Null);
            update_by
                .server_set_columns
                .insert("lastReadAt".to_string(), Value::Null);
            update_by
                .server_set_columns
                .insert("lastReadAttemptAt".to_string(), Value::Null);
            update_by
                .server_set_columns
                .insert("lastReadError".to_string(), Value::Null);
            update_by
                .server_set_columns
                .insert("lastReadHttpStatus".to_string(), Value::Null);
            update_by
                .server_set_columns
                .insert("contentDigest".to_string(), Value::Null);
            update_by
                .server_set_columns
                .insert("nextReadAt".to_string(), Value::Null);
        }

        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(HolidayCalendarLinkChangeCarryForward { link_changed: true }),
        ))
    }

    async fn on_update_success(
        &self,
        _ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if updated_ids.is_empty() {
            return Ok(());
        }
        let Some(carried) = on_update
            .carry_forward
            .get::<HolidayCalendarLinkChangeCarryForward>()
            .filter(|c| c.link_changed)
        else {
            return Ok(());
        };
        let _ = carried;
        if let Some(ref pool) = self.postgres {
            for &cal_id in updated_ids {
                // What the old link gave goes, and never a holiday typed in. Once the new link was
                // read, the holidays are its own already.
                if let Err(err) = sqlx::query(
                    r#"WITH "unread" AS (
                           SELECT "_id" FROM "HolidayCalendar"
                           WHERE "_id" = $1 AND "lastReadAt" IS NULL
                           FOR NO KEY UPDATE
                       )
                       DELETE FROM "Holiday" USING "unread"
                       WHERE "holidayCalendarId" = "unread"."_id" AND "isFromCalendarLink" = TRUE"#,
                )
                .bind(cal_id)
                .execute(pool)
                .await
                {
                    tracing::error!(
                        calendar_id = %cal_id,
                        error = %err,
                        "Failed deleting calendar-link-imported holidays on calendar link change"
                    );
                }
                if let Err(err) =
                    crate::pg::mark_schedules_off_on_holiday_calendars(pool, &[cal_id]).await
                {
                    tracing::error!(
                        calendar_id = %cal_id,
                        error = %err,
                        "Failed marking schedule rosterRefreshDueAt on holiday calendar change"
                    );
                    leave_due(pool, None, OFF_ON_CALENDARS, &[cal_id], Utc::now()).await;
                }
            }
        }
        Ok(())
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        check_holiday_calendar_access(ctx.table, DatabaseRequestType::Delete, &delete_by.props)?;
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &columns(&["_id"]))
            .await?;
        let calendar_ids: Vec<Uuid> = rows
            .iter()
            .filter_map(|row| row.get("_id").and_then(read_id))
            .filter_map(|id| Uuid::parse_str(&id).ok())
            .collect();
        let mut schedule_ids = Vec::new();
        if !calendar_ids.is_empty() {
            if let Some(pool) = self
                .postgres
                .as_ref()
                .or_else(|| ctx.service.primary_pool())
            {
                // Nothing names them once the calendars are gone, so nothing is deleted without
                // them.
                schedule_ids =
                    crate::pg::get_schedule_ids_off_on_holiday_calendars(pool, &calendar_ids)
                        .await
                        .map_err(|error| DbError::Database(error.to_string()))?;
            }
        }
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(HolidayCalendarDeleteCarryForward { schedule_ids }),
        ))
    }

    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        self.refresh_deleted_calendar_schedules(ctx, on_delete, deleted_ids)
            .await;
        Ok(())
    }

    async fn on_hard_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        self.refresh_deleted_calendar_schedules(ctx, on_delete, deleted_ids)
            .await;
        Ok(())
    }
}

/// What is said of a holiday's day that is written in another form, or is no day.
const HOLIDAY_DAY_FORM: &str = "Write a holiday's days as YYYY-MM-DD, such as 2026-12-25.";

/// A day of a holiday, written `YYYY-MM-DD`. A reader of dates alone takes fewer digits too, and a
/// short year for one of the first century.
fn holiday_day(text: &str) -> Result<NaiveDate, DbError> {
    let is_written_out = text.len() == 10
        && text.bytes().enumerate().all(|(at, byte)| match at {
            4 | 7 => byte == b'-',
            _ => byte.is_ascii_digit(),
        });
    match NaiveDate::parse_from_str(text, "%Y-%m-%d") {
        Ok(day) if is_written_out => Ok(day),
        _ => refuse(HOLIDAY_DAY_FORM),
    }
}

/// Refuses days that make no holiday: the last before the first, or more than a year of them
/// (`HolidayCalendarUtil.getProblem`).
fn check_holiday_days(starts_on: &str, ends_on: &str) -> Result<(), DbError> {
    let (first, last) = (holiday_day(starts_on)?, holiday_day(ends_on)?);
    if last < first {
        return refuse("A holiday's last day cannot be before its first day.");
    }
    if (last - first).num_days() >= HOLIDAY_MAX_LENGTH_IN_DAYS {
        return refuse(format!(
            "A holiday can last at most {HOLIDAY_MAX_LENGTH_IN_DAYS}\u{a0}days."
        ));
    }
    Ok(())
}

/// A day of a holiday as a write gives it, trimmed: `None` where it does not name it, and an empty
/// text where it empties it.
fn written_day(data: &PgRow, column: &str) -> Result<Option<String>, DbError> {
    match data.get(column) {
        None => Ok(None),
        Some(Value::Null) => Ok(Some(String::new())),
        Some(Value::String(day)) => Ok(Some(js::trim(day).to_string())),
        // What is no text is no day.
        Some(_) => refuse(HOLIDAY_DAY_FORM),
    }
}

/// A day of a holiday as it is stored.
fn stored_day<'a>(holiday: &'a PgRow, column: &str) -> &'a str {
    js::trim(holiday.get(column).and_then(Value::as_str).unwrap_or(""))
}

/// The day `holidays` start on: the last one, too, of a holiday whose last day is emptied. One
/// update writes one day, so they have to start on the same.
fn first_day_of(holidays: &[PgRow]) -> Result<&str, DbError> {
    let mut first_days = holidays.iter().map(|row| stored_day(row, "startsOn"));
    let first = first_days.next().unwrap_or_default();
    if first_days.any(|day| day != first) {
        return refuse(
            "Write each holiday's last day on its own: these holidays start on different days.",
        );
    }
    Ok(first)
}

pub(super) struct HolidayHooks {
    pub(super) postgres: Option<PgPool>,
}

impl HolidayHooks {
    pub(super) async fn notify_schedules(&self, calendar_ids: &[Uuid]) {
        let Some(ref pool) = self.postgres else {
            return;
        };
        if calendar_ids.is_empty() {
            return;
        }
        // The schedules whose layers are off on these calendars (a schedule has no calendar
        // of its own), as Node's `HolidayService.tellCalendarsChanged` finds them.
        if let Err(err) =
            crate::pg::mark_schedules_off_on_holiday_calendars(pool, calendar_ids).await
        {
            tracing::error!(
                error = %err,
                "Failed marking schedules rosterRefreshDueAt on holiday change"
            );
            leave_due(pool, None, OFF_ON_CALENDARS, calendar_ids, Utc::now()).await;
        }
    }
}

#[derive(Debug, Clone)]
pub(super) struct HolidayCalendarIdsCarryForward {
    pub(super) entries: Vec<(Uuid, Uuid)>,
}

/// A holiday has a name (`HolidayService.readName`).
fn name_holiday(data: &mut PgRow) -> Result<(), DbError> {
    trim_name(data);
    let name = data.get("name").and_then(Value::as_str).unwrap_or("");
    if name.is_empty() {
        return refuse("Name the holiday.");
    }
    Ok(())
}

#[async_trait]
impl ModelHooks for HolidayHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        check_holiday_calendar_access(ctx.table, DatabaseRequestType::Create, &create_by.props)?;
        name_holiday(&mut create_by.data)?;
        let starts_on = written_day(&create_by.data, "startsOn")?.unwrap_or_default();
        // A holiday of one day can leave its last day out.
        let ends_on = written_day(&create_by.data, "endsOn")?
            .filter(|day| !day.is_empty())
            .unwrap_or_else(|| starts_on.clone());
        check_holiday_days(&starts_on, &ends_on)?;
        create_by
            .data
            .insert("startsOn".to_string(), json!(starts_on));
        create_by.data.insert("endsOn".to_string(), json!(ends_on));

        if let Some(cal_id) = create_by.data.get("holidayCalendarId").and_then(read_id) {
            let typed_in = ctx
                .service
                .count_by(
                    ctx.table,
                    object([
                        ("holidayCalendarId", json!(cal_id)),
                        ("isFromCalendarLink", json!(false)),
                    ]),
                    None,
                    &InteractionProps::root(),
                    false,
                )
                .await?;
            if typed_in.count >= HOLIDAYS_PER_CALENDAR as u64 {
                return refuse(format!(
                    "A holiday calendar can hold up to {HOLIDAYS_PER_CALENDAR} holidays. Delete past ones to add more."
                ));
            }
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_create_success(
        &self,
        _ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        if let Some(cal_uuid) = created
            .get("holidayCalendarId")
            .and_then(read_id)
            .and_then(|s| Uuid::parse_str(&s).ok())
        {
            self.notify_schedules(&[cal_uuid]).await;
        }
        Ok(created)
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        check_holiday_calendar_access(ctx.table, DatabaseRequestType::Update, &update_by.props)?;
        let select = object([
            ("_id", json!(true)),
            ("holidayCalendarId", json!(true)),
            ("startsOn", json!(true)),
            ("endsOn", json!(true)),
            ("isFromCalendarLink", json!(true)),
        ]);
        let rows = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
            .await?;

        if update_by.data.contains_key("name") {
            name_holiday(&mut update_by.data)?;
        }
        let is_from_link = |row: &PgRow| row.get("isFromCalendarLink") == Some(&Value::Bool(true));
        if !update_by.props.is_root && rows.iter().any(is_from_link) {
            return refuse(
                "Holidays synced from a calendar link cannot be edited directly. Update the linked calendar instead.",
            );
        }

        let starts_on = written_day(&update_by.data, "startsOn")?;
        let mut ends_on = written_day(&update_by.data, "endsOn")?;
        if ends_on.as_deref() == Some("") {
            // Without a last day it is a holiday of one day.
            ends_on = match &starts_on {
                Some(starts_on) => Some(starts_on.clone()),
                None => Some(first_day_of(&rows)?.to_string()),
            };
        }
        let mut entries = Vec::new();
        for row in &rows {
            if starts_on.is_some() || ends_on.is_some() {
                // The holiday as the update leaves it.
                let first = starts_on.as_deref();
                let last = ends_on.as_deref();
                check_holiday_days(
                    first.unwrap_or_else(|| stored_day(row, "startsOn")),
                    last.unwrap_or_else(|| stored_day(row, "endsOn")),
                )?;
            }
            if let (Some(row_id), Some(cid)) = (
                row.get("_id")
                    .and_then(read_id)
                    .and_then(|s| Uuid::parse_str(&s).ok()),
                row.get("holidayCalendarId")
                    .and_then(read_id)
                    .and_then(|s| Uuid::parse_str(&s).ok()),
            ) {
                entries.push((row_id, cid));
            }
        }
        for (column, day) in [("startsOn", starts_on), ("endsOn", ends_on)] {
            if let Some(day) = day {
                update_by.data.insert(column.to_string(), json!(day));
            }
        }
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(HolidayCalendarIdsCarryForward { entries }),
        ))
    }

    async fn on_update_success(
        &self,
        _ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if updated_ids.is_empty() {
            return Ok(());
        }
        if let Some(carried) = on_update
            .carry_forward
            .get::<HolidayCalendarIdsCarryForward>()
        {
            let calendar_ids: Vec<Uuid> = carried
                .entries
                .iter()
                .filter(|(row_id, _)| updated_ids.contains(row_id))
                .map(|(_, cid)| *cid)
                .collect();
            self.notify_schedules(&calendar_ids).await;
        }
        Ok(())
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        check_holiday_calendar_access(ctx.table, DatabaseRequestType::Delete, &delete_by.props)?;
        let select = object([
            ("_id", json!(true)),
            ("holidayCalendarId", json!(true)),
            ("isFromCalendarLink", json!(true)),
        ]);
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
            .await?;
        let mut entries = Vec::new();
        for row in &rows {
            if !delete_by.props.is_root && row.get("isFromCalendarLink") == Some(&Value::Bool(true))
            {
                return refuse(
                    "Holidays synced from a calendar link cannot be deleted directly. Remove the calendar link or update the linked calendar instead.",
                );
            }
            if let (Some(row_id), Some(cid)) = (
                row.get("_id")
                    .and_then(read_id)
                    .and_then(|s| Uuid::parse_str(&s).ok()),
                row.get("holidayCalendarId")
                    .and_then(read_id)
                    .and_then(|s| Uuid::parse_str(&s).ok()),
            ) {
                entries.push((row_id, cid));
            }
        }
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(HolidayCalendarIdsCarryForward { entries }),
        ))
    }

    async fn on_delete_success(
        &self,
        _ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if deleted_ids.is_empty() {
            return Ok(());
        }
        if let Some(carried) = on_delete
            .carry_forward
            .get::<HolidayCalendarIdsCarryForward>()
        {
            let calendar_ids: Vec<Uuid> = carried
                .entries
                .iter()
                .filter(|(row_id, _)| deleted_ids.contains(row_id))
                .map(|(_, cid)| *cid)
                .collect();
            self.notify_schedules(&calendar_ids).await;
        }
        Ok(())
    }
}

// ============================================================================
// EscalationRuleTargetHooks: TimeLog lifecycle + PolicyFeed (#14416 F4, #14397 F4)
// ============================================================================

/// The rows a delete of an escalation rule's people, teams or schedules removes, read before it
/// with what their policy is told of them.
#[derive(Debug, Clone)]
pub(super) struct DeletedTargetsCarryForward {
    pub(super) rows: Vec<PgRow>,
}

/// The hooks of an escalation rule's people, teams or schedules: their on-call time logs,
/// schedule roster & `shiftConfigVersion` refresh, `OnDutyPoliciesCache` invalidation,
/// what their policy's feed and channels are told of them ([`rule_entries`]), and what the people
/// they page are to be told ([`RowAdded`], [`RowsBeingRemoved`]).
pub(super) struct EscalationRuleTargetHooks {
    pub(super) kind: RuleTargetKind,
    pub(super) postgres: Option<PgPool>,
    /// What the policy's feed is written, and its channels told, with.
    pub(super) feeds: RecordFeeds,
    pub(super) cache: Option<Arc<dyn CacheBackend>>,
    pub(super) teller: ScheduleChangeTellerRelay,
    pub(super) dashboard_url: DashboardUrl,
    pub(super) encryption_secret: String,
    pub(super) previous_encryption_secret: Option<String>,
}

impl EscalationRuleTargetHooks {
    /// What reads who is on call in a schedule.
    fn on_call_store(&self, pool: &PgPool) -> PgOnCallStore {
        let milestones = ou_db_pg::server_service()
            .and_then(|service| service.milestones())
            .unwrap_or_else(|| {
                Arc::new(ou_db_pg::milestones::ProjectMilestones::new(
                    pool.clone(),
                    ou_db_pg::AccessChangeRelay::new(),
                    None,
                ))
            });
        PgOnCallStore::for_server(
            pool.clone(),
            self.encryption_secret.clone(),
            self.previous_encryption_secret.clone(),
            milestones,
        )
    }

    /// A row that is about to be taken out of its rule, read before.
    fn removed(&self, row: &PgRow) -> Option<RuleRow> {
        let id = Uuid::parse_str(row.get("_id").and_then(read_id)?.trim()).ok()?;
        let (.., rule) = rule_of_row(row)?;
        Some(RuleTarget::of(self.kind, row)?.row(id, rule))
    }

    /// Refreshes who is on call in the attached/detached schedule, for itself and for each policy
    /// that pages it, and bumps `shiftConfigVersion` (`A4-T2-08`).
    pub(super) async fn refresh_schedule_on_attachment_change(
        &self,
        pool: &PgPool,
        project_id: Uuid,
        schedule_id: Uuid,
    ) {
        let store = self.on_call_store(pool);
        let now = Utc::now();
        if let Some(teller) = self.teller.get() {
            teller
                .tell(
                    &store,
                    &ServerUrl::from(&self.dashboard_url),
                    project_id,
                    schedule_id,
                    &[],
                    now,
                )
                .await;
        } else if let Err(err) =
            refresh_schedule_roster_and_bump_shift_config(pool, &store, schedule_id, now).await
        {
            error!(
                schedule_id = %schedule_id,
                project_id = %project_id,
                error = %err,
                "Failed refreshing schedule roster and shiftConfigVersion after escalation rule attachment change"
            );
        }
    }

    /// Works out again who is on call in `schedule_ids`, whose shifts are the same as before.
    pub(super) async fn refresh_rosters(&self, pool: &PgPool, schedule_ids: &[Uuid]) {
        let store = self.on_call_store(pool);
        let now = Utc::now();
        if let Some(teller) = self.teller.get() {
            teller
                .refresh_rosters(
                    &store,
                    &ServerUrl::from(&self.dashboard_url),
                    schedule_ids,
                    now,
                )
                .await;
            return;
        }
        for schedule_id in schedule_ids {
            if let Err(error) =
                refresh_schedule_roster_and_bump_shift_config(pool, &store, *schedule_id, now).await
            {
                error!(%schedule_id, %error, "Could not work out again who is on call in a schedule");
            }
        }
    }

    /// A row of the table, read as OneUptime with what its policy is told of it.
    pub(super) async fn read_target(&self, ctx: HookContext<'_>, id: &str) -> Option<RuleTarget> {
        let found = ctx
            .service
            .find_by(
                ctx.table,
                Map::from_iter([("_id".to_string(), json!(id))]),
                Some(&rule_entries::select(self.kind, ctx.table)),
                None,
                0,
                1,
                &InteractionProps::root(),
                false,
            )
            .await;
        match found {
            Ok(found) => found
                .rows
                .first()
                .and_then(|row| RuleTarget::of(self.kind, row)),
            Err(err) => {
                error!(error = %err, "An escalation rule's new row could not be read for its policy's feed");
                None
            }
        }
    }

    /// Opens the on-call time logs of whoever the new row pages; for a schedule, whether nobody
    /// is on call in it now.
    pub(super) async fn open_time_logs(
        &self,
        pool: &PgPool,
        created: &PgRow,
        (proj_id, policy_id, rule_id): (Uuid, Uuid, Uuid),
    ) -> bool {
        let (column, _) = self.kind.columns();
        let Some(target_id) = created
            .get(column)
            .and_then(read_id)
            .and_then(|s| Uuid::parse_str(&s).ok())
        else {
            return false;
        };
        match self.kind {
            RuleTargetKind::User => {
                open_policy_time_log_if_needed(
                    pool,
                    proj_id,
                    policy_id,
                    Some(rule_id),
                    None,
                    None,
                    target_id,
                )
                .await;
                false
            }
            RuleTargetKind::Team => {
                let members: Vec<Uuid> = sqlx::query_scalar(
                    r#"SELECT "userId" FROM "TeamMember"
                       WHERE "projectId" = $1 AND "teamId" = $2
                         AND "hasAcceptedInvitation" = TRUE AND "deletedAt" IS NULL"#,
                )
                .bind(proj_id)
                .bind(target_id)
                .fetch_all(pool)
                .await
                .unwrap_or_default();
                for uid in members {
                    open_policy_time_log_if_needed(
                        pool,
                        proj_id,
                        policy_id,
                        Some(rule_id),
                        Some(target_id),
                        None,
                        uid,
                    )
                    .await;
                }
                false
            }
            RuleTargetKind::Schedule => {
                let rosters = Rosters::read(pool, target_id).await.ok().flatten();
                let active_user = rosters.and_then(|rosters| rosters.of(policy_id).current_user_id);
                let Some(uid) = active_user else {
                    return true;
                };
                // A schedule row with `pageNextInRotation = true` pages the backup person, not
                // whoever is currently on call: never open an on-call time log for them
                // (`OnCallDutyPolicyEscalationRuleScheduleService.ts:323`, `A4-T2-08`).
                if created.get("pageNextInRotation") == Some(&Value::Bool(true)) {
                    return false;
                }
                open_policy_time_log_if_needed(
                    pool,
                    proj_id,
                    policy_id,
                    Some(rule_id),
                    None,
                    Some(target_id),
                    uid,
                )
                .await;
                false
            }
        }
    }

    /// Closes the on-call time logs a removed row opened.
    pub(super) async fn close_time_logs(
        pool: &PgPool,
        kind: RuleTargetKind,
        row: &PgRow,
        (proj_id, policy_id, rule_id): (Uuid, Uuid, Uuid),
    ) {
        if kind == RuleTargetKind::Schedule
            && row.get("pageNextInRotation") == Some(&Value::Bool(true))
        {
            return;
        }
        let (column, _) = kind.columns();
        let Some(target_id) = row
            .get(column)
            .and_then(read_id)
            .and_then(|s| Uuid::parse_str(&s).ok())
        else {
            return;
        };
        let (sql, what) = match kind {
            RuleTargetKind::User => (
                r#"UPDATE "OnCallDutyPolicyTimeLog"
                   SET "endsAt" = NOW(), "updatedAt" = NOW()
                   WHERE "projectId" = $1
                     AND "onCallDutyPolicyId" = $2
                     AND "onCallDutyPolicyEscalationRuleId" = $3
                     AND "teamId" IS NULL
                     AND "onCallDutyPolicyScheduleId" IS NULL
                     AND "userId" = $4
                     AND "endsAt" IS NULL
                     AND "deletedAt" IS NULL
                   RETURNING "_id""#,
                "user",
            ),
            RuleTargetKind::Team => (
                r#"UPDATE "OnCallDutyPolicyTimeLog"
                   SET "endsAt" = NOW(), "updatedAt" = NOW()
                   WHERE "projectId" = $1
                     AND "onCallDutyPolicyId" = $2
                     AND "onCallDutyPolicyEscalationRuleId" = $3
                     AND "teamId" = $4
                     AND "onCallDutyPolicyScheduleId" IS NULL
                     AND "endsAt" IS NULL
                     AND "deletedAt" IS NULL
                   RETURNING "_id""#,
                "team",
            ),
            RuleTargetKind::Schedule => (
                r#"UPDATE "OnCallDutyPolicyTimeLog"
                   SET "endsAt" = NOW(), "updatedAt" = NOW()
                   WHERE "projectId" = $1
                     AND "onCallDutyPolicyId" = $2
                     AND "onCallDutyPolicyEscalationRuleId" = $3
                     AND "onCallDutyPolicyScheduleId" = $4
                     AND "teamId" IS NULL
                     AND "endsAt" IS NULL
                     AND "deletedAt" IS NULL
                   RETURNING "_id""#,
                "schedule",
            ),
        };
        match sqlx::query_scalar::<_, Uuid>(sql)
            .bind(proj_id)
            .bind(policy_id)
            .bind(rule_id)
            .bind(target_id)
            .fetch_all(pool)
            .await
        {
            Ok(ended) => announce_update("OnCallDutyPolicyTimeLog", &ended, &["endsAt"]).await,
            Err(err) => {
                error!(error = %err, "Failed to close time log for removed escalation {what}");
            }
        }
    }
}

/// The project, policy and rule a row of an escalation rule's people, teams or schedules names.
pub(super) fn rule_of_row(row: &PgRow) -> Option<(Uuid, Uuid, Uuid)> {
    let id = |column: &str| {
        row.get(column)
            .and_then(read_id)
            .and_then(|s| Uuid::parse_str(&s).ok())
    };
    Some((
        id("projectId")?,
        id("onCallDutyPolicyId")?,
        id("onCallDutyPolicyEscalationRuleId")?,
    ))
}

#[async_trait]
impl ModelHooks for EscalationRuleTargetHooks {
    async fn on_before_create_unique_check(
        &self,
        ctx: HookContext<'_>,
        create_by: &mut CreateBy,
    ) -> Result<(), DbError> {
        let Some(responder) = Responder::of(self.kind, &create_by.data) else {
            return Ok(());
        };
        if responder.is_on_rule(ctx).await? {
            return Err(responder.refusal(ctx, self.postgres.as_ref()).await);
        }
        Ok(())
    }

    async fn word_lost_create(
        &self,
        ctx: HookContext<'_>,
        create_by: &CreateBy,
        refusal: DbError,
    ) -> DbError {
        match Responder::of(self.kind, &create_by.data) {
            Some(responder) if responder.is_refused_by(&refusal) => {
                responder.refusal(ctx, self.postgres.as_ref()).await
            }
            _ => refusal,
        }
    }

    async fn on_create_permitted(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
    ) -> Result<(), DbError> {
        let id = on_create.create_by.data.get("_id").and_then(read_id);
        if let Some(row_id) = id.and_then(|id| Uuid::parse_str(id.trim()).ok()) {
            let added = RowAdded {
                kind: self.kind,
                row_id,
            };
            let writes = &mut on_create.create_by.writes;
            writes.push(Arc::new(added.owed_once()));
        }
        Ok(())
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let Some(rule) = rule_of_row(&created) else {
            return Ok(created);
        };
        if let Some(pool) = &self.postgres {
            if self.kind == RuleTargetKind::Schedule {
                if let Some(sched_id) = created
                    .get("onCallDutyPolicyScheduleId")
                    .and_then(read_id)
                    .and_then(|s| Uuid::parse_str(&s).ok())
                {
                    self.refresh_schedule_on_attachment_change(pool, rule.0, sched_id)
                        .await;
                }
            }
        }
        invalidate_on_duty_policies_projects(self.cache.as_ref(), &[rule.0.to_string()]).await;
        let is_nobody_on_call = match &self.postgres {
            Some(pool) => self.open_time_logs(pool, &created, rule).await,
            None => false,
        };
        // "Added Ana to the On-Call Policy Payments escalation rule Level 1 with order 1." in
        // its feed, and "Added @ana to on-call policy Payments." in its channels, by whoever
        // added it.
        let Some(id) = created.get("_id").and_then(read_id) else {
            return Ok(created);
        };
        if let Some(target) = self.read_target(ctx, &id).await {
            let author = target
                .created_by_user_id
                .clone()
                .or_else(|| on_create.create_by.props.user_id.clone());
            rule_entries::tell(
                &self.feeds,
                ctx.service,
                &target,
                RuleChange::Added { is_nobody_on_call },
                author,
            )
            .await;
        }
        Ok(created)
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let select = rule_entries::select(self.kind, ctx.table);
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
            .await?;
        let removed: Vec<RuleRow> = rows.iter().filter_map(|row| self.removed(row)).collect();
        if !removed.is_empty() {
            let removed = RowsBeingRemoved::of(self.kind, removed);
            delete_by.reads.push(Arc::new(removed));
        }
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(DeletedTargetsCarryForward { rows }),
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
        let Some(carried) = on_delete
            .carry_forward
            .get::<DeletedTargetsCarryForward>()
            .cloned()
        else {
            return Ok(());
        };
        let author = on_delete.delete_by.props.user_id.clone();
        let mut invalidated_projects: Vec<String> = Vec::new();
        for row in &carried.rows {
            let Some(row_id) = row
                .get("_id")
                .and_then(read_id)
                .and_then(|s| Uuid::parse_str(&s).ok())
            else {
                continue;
            };
            if !deleted_ids.contains(&row_id) {
                continue;
            }
            let Some(rule) = rule_of_row(row) else {
                continue;
            };
            invalidated_projects.push(rule.0.to_string());
            if let Some(pool) = &self.postgres {
                Self::close_time_logs(pool, self.kind, row, rule).await;
                if self.kind == RuleTargetKind::Schedule {
                    if let Some(sched_id) = row
                        .get("onCallDutyPolicyScheduleId")
                        .and_then(read_id)
                        .and_then(|s| Uuid::parse_str(&s).ok())
                    {
                        self.refresh_schedule_on_attachment_change(pool, rule.0, sched_id)
                            .await;
                    }
                }
            }
            if let Some(target) = RuleTarget::of(self.kind, row) {
                rule_entries::tell(
                    &self.feeds,
                    ctx.service,
                    &target,
                    RuleChange::Removed,
                    author.clone(),
                )
                .await;
            }
        }
        invalidate_on_duty_policies_projects(self.cache.as_ref(), &invalidated_projects).await;
        Ok(())
    }
}

pub(crate) async fn open_policy_time_log_if_needed(
    pool: &PgPool,
    project_id: Uuid,
    policy_id: Uuid,
    rule_id: Option<Uuid>,
    team_id: Option<Uuid>,
    schedule_id: Option<Uuid>,
    user_id: Uuid,
) {
    // Scope explicitly on `(onCallDutyPolicyEscalationRuleId, teamId, onCallDutyPolicyScheduleId)`
    // using `IS NOT DISTINCT FROM` so direct-user, team, and schedule logs never dedup across
    // distinct contexts (Node `OnCallDutyPolicyTimeLogService.ts:51-75`, `A4-T2-08`). Nothing
    // pages somebody who is no member of the project: they are logged once they join. Nor does an
    // archived policy page anybody: its people are logged once it is back in service.
    let needs_none: bool = sqlx::query_scalar(
        r#"SELECT EXISTS(
               SELECT 1 FROM "OnCallDutyPolicyTimeLog"
               WHERE "projectId" = $1
                 AND "onCallDutyPolicyId" = $2
                 AND "onCallDutyPolicyEscalationRuleId" IS NOT DISTINCT FROM $3
                 AND "teamId" IS NOT DISTINCT FROM $4
                 AND "onCallDutyPolicyScheduleId" IS NOT DISTINCT FROM $5
                 AND "userId" = $6
                 AND "endsAt" IS NULL
                 AND "deletedAt" IS NULL
           ) OR NOT EXISTS(
               SELECT 1 FROM "TeamMember"
               WHERE "projectId" = $1 AND "userId" = $6
                 AND "hasAcceptedInvitation" = TRUE AND "deletedAt" IS NULL
           ) OR EXISTS(
               SELECT 1 FROM "OnCallDutyPolicy" WHERE "_id" = $2 AND "isArchived"
           )"#,
    )
    .bind(project_id)
    .bind(policy_id)
    .bind(rule_id)
    .bind(team_id)
    .bind(schedule_id)
    .bind(user_id)
    .fetch_one(pool)
    .await
    .unwrap_or(false);
    if needs_none {
        return;
    }
    let id = Uuid::now_v7();
    match sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyTimeLog" (
               "_id", "version", "projectId", "onCallDutyPolicyId",
               "onCallDutyPolicyEscalationRuleId", "teamId", "onCallDutyPolicyScheduleId",
               "userId", "startsAt", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, $3, $4, $5, $6, $7, NOW(), 'System', NOW(), NOW())"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(policy_id)
    .bind(rule_id)
    .bind(team_id)
    .bind(schedule_id)
    .bind(user_id)
    .execute(pool)
    .await
    {
        Ok(_) => announce_insert("OnCallDutyPolicyTimeLog", &[id]).await,
        Err(err) => tracing::error!(
            project_id = %project_id,
            user_id = %user_id,
            error = %err,
            "Failed inserting OnCallDutyPolicyTimeLog entry"
        ),
    }
}
