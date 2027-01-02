//! Hooks for `OnCallDutyPolicyScheduleLayer` and `OnCallDutyPolicyScheduleLayerUser`
//! (`OnCallDutyPolicyScheduleLayerService.ts`, `OnCallDutyPolicyScheduleLayerUserService.ts`).
//!
//! - A layer is never stored in a state that pages nobody without saying so (#11269): its
//!   rotation and its restriction times are read the way a write must say them
//!   (`Recurring.fromWrittenJSON`, `RestrictionTimes.fromWrittenJSON`), and its windows of the
//!   week are held to the days they name in its schedule's time zone (#11455).
//! - A change of a schedule's layers, or of the people in them, is told
//!   (`ScheduleLayerChanges.ts`, #7813): at once when a person or OneUptime itself made it, once
//!   the layers have been quiet for a while when it came through the API.
//!
//! Who is on call after a change is worked out by the on-call engine alone (`ou-domain-incidents`).
//! It compares what it finds with the roster the schedule keeps to know whom to tell, so nothing
//! here writes that roster: the engine would find the change made already, and tell nobody.

use super::*;
use crate::deps::ScheduleRosterRefresherRelay;
use crate::schedules_due::{leave_due, BY_ID};
use crate::weekly_windows::{
    hold_windows_to_their_days, spells_two_types, unread_keys, RestrictionTimes, RestrictionType,
    WrittenWindowsCheck,
};
use ou_db_pg::{MovedRow, UserType};
use std::collections::{BTreeMap, BTreeSet};

/// Generation cache namespace for `OnDutyPoliciesCache` (matches `ou-domain-incidents`).
pub const ON_DUTY_POLICIES_CACHE_NAMESPACE: &str = "on-duty-policies-generation";

/// How long a schedule's layers stay unwritten before a change made through the API is told
/// (`ScheduleLayerChanges.QUIET_PERIOD_IN_SECONDS`).
const QUIET_PERIOD_SECONDS: f64 = 30.0;

/// How often a rotation hands off, with the most of each a turn may last, and how a refusal
/// spells them. The longest turn is ten years: a longer one is a slip of the keyboard, and its
/// hand-off can be further away than a date can say.
const ROTATION_INTERVALS: [(&str, i64); 5] = [
    ("Hour", 87_600),
    ("Day", 3_650),
    ("Week", 520),
    ("Month", 120),
    ("Year", 10),
];
const SPELLED_INTERVALS: &str = "Hour, Day, Week, Month or Year";

/// The most layers a schedule has: as many as the Dashboard saves at once
/// (`SCHEDULE_LAYERS_SAVE_MAX_LAYERS`). Whoever asks who is on call reads them all.
const MAX_LAYERS: u64 = 100;

/// The schedule each of these layers is in, and no person.
const SCHEDULES_OF_LAYERS: &str = r#"SELECT DISTINCT "onCallDutyPolicyScheduleId", NULL::uuid
    FROM "OnCallDutyPolicyScheduleLayer"
    WHERE "_id" = ANY($1) AND "onCallDutyPolicyScheduleId" IS NOT NULL"#;

/// The people in a layer.
const PEOPLE_OF_LAYER: &str = r#"SELECT DISTINCT "userId"
    FROM "OnCallDutyPolicyScheduleLayerUser"
    WHERE "onCallDutyPolicyScheduleLayerId" = $1 AND "userId" IS NOT NULL AND "deletedAt" IS NULL"#;

/// The schedule each of these layer users takes turns in, and the person.
const SCHEDULES_OF_LAYER_USERS: &str = r#"SELECT DISTINCT
        COALESCE(lu."onCallDutyPolicyScheduleId", l."onCallDutyPolicyScheduleId"), lu."userId"
    FROM "OnCallDutyPolicyScheduleLayerUser" lu
    LEFT JOIN "OnCallDutyPolicyScheduleLayer" l ON l."_id" = lu."onCallDutyPolicyScheduleLayerId"
    WHERE lu."_id" = ANY($1)
      AND lu."deletedAt" IS NULL
      AND COALESCE(lu."onCallDutyPolicyScheduleId", l."onCallDutyPolicyScheduleId") IS NOT NULL"#;

/// Calendar feed cache key for a whole project (`on-call-calendar-feed-project-<pid>`).
pub fn oncall_project_calendar_cache_key(project_id: &str) -> String {
    format!(
        "on-call-calendar-feed-project-{}",
        project_id.trim().to_ascii_lowercase()
    )
}

/// Calendar feed cache key for a single schedule (`on-call-calendar-feed-schedule-<id>`).
pub fn oncall_schedule_calendar_cache_key(schedule_id: &str) -> String {
    format!(
        "on-call-calendar-feed-schedule-{}",
        schedule_id.trim().to_ascii_lowercase()
    )
}

/// Calendar feed cache key for a user within a project (`on-call-calendar-feed-user-<pid>:<uid>`).
pub fn oncall_user_calendar_cache_key(project_id: &str, user_id: &str) -> String {
    format!(
        "on-call-calendar-feed-user-{}:{}",
        project_id.trim().to_ascii_lowercase(),
        user_id.trim().to_ascii_lowercase()
    )
}

// ============================================================================
// Rotation
// ============================================================================

fn rotation_json(interval: &str, count: i64) -> Value {
    json!({
        "_type": "Recurring",
        "value": {
            "intervalType": interval,
            "intervalCount": {"_type": "PositiveNumber", "value": count},
        }
    })
}

/// The rotation a write gives a layer.
#[derive(Debug, PartialEq, Eq)]
struct WrittenRotation {
    interval: &'static str,
    count: i64,
    /// The most of these intervals a turn may last.
    longest: i64,
}

impl WrittenRotation {
    fn to_json(&self) -> Value {
        rotation_json(self.interval, self.count)
    }

    /// Refused when its turn is longer than any may be.
    fn check_length(&self) -> Result<(), DbError> {
        if self.count <= self.longest {
            return Ok(());
        }
        Err(DbError::BadData(format!(
            "rotation.value.intervalCount is {}. With intervalType {}, set it to {} or less: a turn lasts 10 years at most.",
            self.count, self.interval, self.longest
        )))
    }
}

/// The rotation a write gives a layer, however long, or why it is refused
/// (`Recurring.fromWrittenJSON`): an interval such as "Weekly", or a count under another key,
/// says nothing a hand-off can be worked out from.
fn read_written_rotation(written: &Value) -> Result<WrittenRotation, DbError> {
    let refused = |sentence: String| Err(DbError::BadData(sentence));
    let is_rotation = written.get("_type").and_then(Value::as_str) == Some("Recurring");
    let Some(value) = written
        .get("value")
        .and_then(Value::as_object)
        .filter(|_| is_rotation)
    else {
        return refused(format!(
            "rotation must be {{\"_type\": \"Recurring\", \"value\": {{\"intervalType\": \"Week\", \"intervalCount\": {{\"_type\": \"PositiveNumber\", \"value\": 1}}}}}}, with intervalType {SPELLED_INTERVALS}."
        ));
    };
    let unread = unread_keys(
        value,
        &["intervalType", "intervalCount"],
        "a rotation's keys are intervalType and intervalCount.",
    );
    let named = |key: &str| value.get(key).filter(|written| !written.is_null());
    let Some(interval) = named("intervalType") else {
        return refused(format!(
            "rotation.value.intervalType is missing.{unread} Set intervalType to {SPELLED_INTERVALS}."
        ));
    };
    let Some((interval, longest)) = ROTATION_INTERVALS
        .into_iter()
        .find(|(known, _)| interval.as_str() == Some(known))
    else {
        return refused(format!(
            "rotation.value.intervalType is \"{}\", which is not an interval. Set it to {SPELLED_INTERVALS}.",
            js::refused_value(&js::to_string(interval))
        ));
    };
    let count = match named("intervalCount") {
        Some(count) => read_count(count).ok_or_else(|| {
            DbError::BadData(
                "rotation.value.intervalCount must be a whole number of at least 1, as {\"_type\": \"PositiveNumber\", \"value\": 1}."
                    .to_string(),
            )
        })?,
        None if unread.is_empty() => 1,
        None => {
            return refused(format!(
                "rotation.value has no intervalCount.{unread} Send the number of intervals in each turn as intervalCount, such as {{\"_type\": \"PositiveNumber\", \"value\": 2}}."
            ))
        }
    };
    Ok(WrittenRotation {
        interval,
        count,
        longest,
    })
}

/// The rotation a new layer is given, as it is stored, or why it is refused.
pub fn read_rotation_of_new_layer(written: &Value) -> Result<Value, DbError> {
    let rotation = read_written_rotation(written)?;
    rotation.check_length()?;
    Ok(rotation.to_json())
}

/// A whole number of at least 1, by itself or as `{"_type": "PositiveNumber", "value": 1}`
/// (`PositiveNumber.fromJSON`).
fn read_count(written: &Value) -> Option<i64> {
    let number = match written.as_object() {
        Some(wrapped) if wrapped.get("_type")?.as_str()? == "PositiveNumber" => {
            wrapped.get("value")?
        }
        Some(_) => return None,
        None => written,
    };
    let count = match number {
        Value::String(text) => ou_config::js::parse_int_i64(text),
        Value::Number(count) => count.as_i64().or_else(|| {
            count
                .as_f64()
                .filter(|count| count.fract() == 0.0)
                .map(|count| count as i64)
        }),
        _ => None,
    }?;
    (count >= 1).then_some(count)
}

// ============================================================================
// Telling a change of the layers
// ============================================================================

/// Has who is on call in `schedule_id` worked out again and its people told, `extra_user_ids`
/// (those the change names) among them, and what is kept of its calendar feeds dropped. Never
/// fails: what goes wrong is logged, and left for the next hand-off ([`leave_due`]).
///
/// `refresher` does it at once where the server has one. Without one, the change is left due
/// for the worker that tells the changes held for the API
/// (`OnCallDutySchedule:TellLayerChanges`, every minute).
async fn refresh_schedule_roster_via_refresher_or_fallback(
    pool: &PgPool,
    cache: Option<&dyn HookCache>,
    refresher: Option<&ScheduleRosterRefresherRelay>,
    schedule_id: Uuid,
    extra_user_ids: &[Uuid],
) {
    let refresher = refresher.and_then(ScheduleRosterRefresherRelay::get);
    let found: Result<Option<Uuid>, sqlx::Error> = sqlx::query_scalar(if refresher.is_some() {
        r#"SELECT "projectId" FROM "OnCallDutyPolicySchedule"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#
    } else {
        r#"UPDATE "OnCallDutyPolicySchedule"
           SET "rosterRefreshDueAt" = NOW(),
               "shiftConfigVersion" = COALESCE("shiftConfigVersion", 0) + 1
           WHERE "_id" = $1 AND "deletedAt" IS NULL
           RETURNING "projectId""#
    })
    .bind(schedule_id)
    .fetch_optional(pool)
    .await;
    let project_id = match found {
        Ok(Some(project_id)) => project_id,
        // The schedule is gone, and nobody is on call in it.
        Ok(None) => return,
        Err(err) => {
            tracing::error!(
                schedule_id = %schedule_id,
                error = %err,
                "A change to the layers of an on-call schedule could not be told; the next run of the job that hands schedules over tells it"
            );
            leave_due(pool, None, BY_ID, &[schedule_id], Utc::now()).await;
            return;
        }
    };
    if let Some(refresher) = refresher {
        refresher
            .refresh_schedule(project_id, schedule_id, extra_user_ids)
            .await;
    }
    if let Some(cache) = cache {
        drop_kept_feeds(pool, cache, project_id, schedule_id, extra_user_ids).await;
    }
}

/// Drops what is kept of who is on call in a schedule: in its calendar feed and its project's,
/// in those of its people and of `extra_user_ids`, and in the project's on-duty policies.
async fn drop_kept_feeds(
    pool: &PgPool,
    cache: &dyn HookCache,
    project_id: Uuid,
    schedule_id: Uuid,
    extra_user_ids: &[Uuid],
) {
    let project = project_id.to_string();
    bump_cache_generations(
        cache,
        ON_DUTY_POLICIES_CACHE_NAMESPACE,
        [project.as_str()],
        DEFAULT_GENERATION_TTL,
    )
    .await;
    let mut people: BTreeSet<Uuid> = extra_user_ids.iter().copied().collect();
    let members: Result<Vec<Uuid>, sqlx::Error> = sqlx::query_scalar(
        r#"SELECT DISTINCT "userId" FROM "OnCallDutyPolicyScheduleLayerUser"
           WHERE "onCallDutyPolicyScheduleId" = $1 AND "deletedAt" IS NULL
             AND "userId" IS NOT NULL"#,
    )
    .bind(schedule_id)
    .fetch_all(pool)
    .await;
    match members {
        Ok(members) => people.extend(members),
        Err(err) => tracing::error!(
            schedule_id = %schedule_id,
            error = %err,
            "Could not read the people of an on-call schedule to drop their kept calendar feeds"
        ),
    }
    let mut keys = vec![
        oncall_schedule_calendar_cache_key(&schedule_id.to_string()),
        oncall_project_calendar_cache_key(&project),
    ];
    keys.extend(
        people
            .iter()
            .map(|user_id| oncall_user_calendar_cache_key(&project, &user_id.to_string())),
    );
    for key in keys {
        if let Err(err) = cache.delete(&key).await {
            tracing::warn!(key, error = %err, "Could not drop a kept on-call calendar feed");
        }
    }
}

/// Whether a write is told once its change is quiet (`ScheduleLayerChanges.isToldOnceQuiet`):
/// one made through the API - an API key, an AI client over MCP, a workflow - not by a person
/// in the Dashboard, nor by OneUptime itself.
fn is_told_once_quiet(props: &InteractionProps) -> bool {
    !props.is_root
        && (matches!(props.user_type, UserType::Api | UserType::Workflow)
            || props.api_key_id.is_some()
            || props.mcp_oauth_grant_id.is_some())
}

/// Holds a schedule's change until its layers have been quiet for a while
/// (`ScheduleLayerChanges.hold`): every further write pushes it on.
async fn hold_change(pool: &PgPool, schedule_id: Uuid) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"UPDATE "OnCallDutyPolicySchedule"
           SET "rosterRefreshDueAt" = NOW() + make_interval(secs => $2)
           WHERE "_id" = $1"#,
    )
    .bind(schedule_id)
    .bind(QUIET_PERIOD_SECONDS)
    .execute(pool)
    .await
    .map(drop)
}

/// What the two hooks tell a change with.
#[derive(Clone, Default)]
struct LayerChanges {
    cache: Option<Arc<dyn HookCache>>,
    refresher: ScheduleRosterRefresherRelay,
}

impl std::fmt::Debug for LayerChanges {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LayerChanges")
            .field("has_cache", &self.cache.is_some())
            .field("refresher", &self.refresher)
            .finish()
    }
}

impl LayerChanges {
    /// After rows of these schedules' layers are written
    /// (`ScheduleLayerChanges.afterLayersWritten`): each schedule's change is told once, however
    /// many of its rows were, now or once it is quiet, with the people its rows name.
    async fn tell(
        &self,
        ctx: HookContext<'_>,
        props: &InteractionProps,
        changed: impl IntoIterator<Item = (Uuid, Option<Uuid>)>,
    ) {
        let Some(pool) = ctx.service.primary_pool() else {
            return;
        };
        let mut people_by_schedule: BTreeMap<Uuid, BTreeSet<Uuid>> = BTreeMap::new();
        for (schedule_id, user_id) in changed {
            people_by_schedule
                .entry(schedule_id)
                .or_default()
                .extend(user_id);
        }
        for (schedule_id, people) in people_by_schedule {
            if is_told_once_quiet(props) {
                let Err(err) = hold_change(pool, schedule_id).await else {
                    continue;
                };
                tracing::error!(
                    schedule_id = %schedule_id,
                    error = %err,
                    "The change to the layers of an on-call schedule could not be held until it is quiet; it is told now"
                );
            }
            let people: Vec<Uuid> = people.into_iter().collect();
            refresh_schedule_roster_via_refresher_or_fallback(
                pool,
                self.cache.as_deref(),
                Some(&self.refresher),
                schedule_id,
                &people,
            )
            .await;
        }
    }

    /// The same for the rows of `ids`, whose schedules `schedules_of` reads as they are now.
    async fn tell_rows(
        &self,
        ctx: HookContext<'_>,
        props: &InteractionProps,
        schedules_of: &'static str,
        ids: &[Uuid],
    ) {
        let Some(pool) = ctx.service.primary_pool().filter(|_| !ids.is_empty()) else {
            return;
        };
        let changed: Result<Vec<(Uuid, Option<Uuid>)>, sqlx::Error> =
            sqlx::query_as(schedules_of).bind(ids).fetch_all(pool).await;
        match changed {
            Ok(changed) => self.tell(ctx, props, changed).await,
            Err(err) => {
                tracing::error!(
                    table = ctx.table.table_name,
                    error = %err,
                    "Could not read the on-call schedules a change to their layers is in; the next run of the job that hands schedules over tells it"
                );
                leave_due(pool, None, schedules_of, ids, Utc::now()).await;
            }
        }
    }
}

fn uuid_of(row: &PgRow, column: &str) -> Option<Uuid> {
    let id = row.get(column).and_then(relation_id::read)?;
    Uuid::parse_str(id.trim()).ok()
}

fn moved_ids(changed_rows: &[MovedRow]) -> Vec<Uuid> {
    changed_rows
        .iter()
        .filter_map(|row| Uuid::parse_str(row.id.trim()).ok())
        .collect()
}

fn columns(names: &[&str]) -> Map<String, Value> {
    names
        .iter()
        .map(|name| ((*name).to_string(), Value::Bool(true)))
        .collect()
}

/// The one row a person's delete removes, carried to tell its schedule once it is gone.
#[derive(Debug)]
struct RemovedRow {
    id: Uuid,
    schedule_id: Uuid,
    /// Who is on call through it no more: the database takes a layer's people with the layer.
    people: Vec<Uuid>,
}

/// Before a layer, or a person in one, is deleted: a person's delete names the row it removes,
/// and is held to it. OneUptime's own delete may take any, and whoever makes it tells the
/// change of the schedules it is in.
async fn hold_delete_to_one_row(
    ctx: HookContext<'_>,
    mut delete_by: DeleteBy,
    select: &Map<String, Value>,
    [names_no_row, names_more_rows]: [&str; 2],
) -> Result<(DeleteBy, Option<RemovedRow>), DbError> {
    if delete_by.props.is_root {
        return Ok((delete_by, None));
    }
    if js::is_falsy(delete_by.query.get("_id")) {
        return Err(DbError::BadData(names_no_row.to_string()));
    }
    let found = ctx
        .service
        .find_one_row_and_hold_delete_to_it(ctx.table, &mut delete_by, select)
        .await?;
    if found.writes_more {
        return Err(DbError::BadData(names_more_rows.to_string()));
    }
    let removed = found.row.and_then(|row| {
        Some(RemovedRow {
            id: uuid_of(&row, "_id")?,
            schedule_id: uuid_of(&row, "onCallDutyPolicyScheduleId")?,
            people: uuid_of(&row, "userId").into_iter().collect(),
        })
    });
    Ok((delete_by, removed))
}

fn carrying((delete_by, removed): (DeleteBy, Option<RemovedRow>)) -> OnDelete {
    match removed {
        Some(removed) => OnDelete::with_carry_forward(delete_by, CarryForward::new(removed)),
        None => OnDelete::new(delete_by),
    }
}

/// Once it is deleted, and only if it was: its schedule's change is told.
async fn tell_removed_row(
    changes: &LayerChanges,
    ctx: HookContext<'_>,
    on_delete: &mut OnDelete,
    deleted_ids: &[Uuid],
) {
    let removed = on_delete.carry_forward.take::<RemovedRow>();
    if let Some(removed) = removed.filter(|row| deleted_ids.contains(&row.id)) {
        let mut changed = vec![(removed.schedule_id, None)];
        let people = removed.people.into_iter();
        changed.extend(people.map(|user_id| (removed.schedule_id, Some(user_id))));
        changes.tell(ctx, &on_delete.delete_by.props, changed).await;
    }
}

// ============================================================================
// OnCallDutyPolicyScheduleLayerHooks
// ============================================================================

/// `OnCallDutyPolicyScheduleLayer` hooks (`OnCallDutyPolicyScheduleLayerService.ts`).
#[derive(Debug, Clone, Default)]
pub struct OnCallDutyPolicyScheduleLayerHooks {
    changes: LayerChanges,
}

impl OnCallDutyPolicyScheduleLayerHooks {
    /// Hooks that drop what is kept of a changed schedule from `cache`.
    pub fn new(cache: Option<Arc<dyn HookCache>>) -> Self {
        Self {
            changes: LayerChanges {
                cache,
                ..LayerChanges::default()
            },
        }
    }

    /// The same, having each change told at once through `refresher`.
    pub fn with_schedule_roster_refresher(
        mut self,
        refresher: ScheduleRosterRefresherRelay,
    ) -> Self {
        self.changes.refresher = refresher;
        self
    }
}

/// The time zones of these schedules, by id: the zone each one's times are read in. One without
/// a zone is not in it, and is read in the server's.
async fn schedule_timezones(
    ctx: HookContext<'_>,
    schedule_ids: BTreeSet<String>,
) -> Result<HashMap<String, String>, DbError> {
    let Some(table) = find_table("OnCallDutyPolicySchedule").filter(|_| !schedule_ids.is_empty())
    else {
        return Ok(HashMap::new());
    };
    let query = Map::from_iter([(
        "_id".to_string(),
        json!({"_type": "Includes", "value": schedule_ids}),
    )]);
    let found = ctx
        .service
        .find_by(
            table,
            query,
            Some(&columns(&["_id", "timezone"])),
            None,
            0,
            LIMIT_PER_PROJECT,
            &root_props(),
            false,
        )
        .await?;
    Ok(found
        .rows
        .iter()
        .filter_map(|row| {
            let zone = row.get("timezone").and_then(Value::as_str)?;
            Some((schedule_id_of(row, "_id")?, zone.to_string()))
        })
        .collect())
}

fn schedule_id_of(row: &PgRow, column: &str) -> Option<String> {
    let id = row.get(column).and_then(relation_id::read)?;
    Some(id.trim().to_ascii_lowercase())
}

/// The type the layers an update writes have now (`readCurrentRestrictionType`), and the update
/// held to them: which of two spellings that disagree changed is read from it. More than one
/// type among them, and neither is.
async fn current_restriction_type(
    ctx: HookContext<'_>,
    update_by: &mut UpdateBy,
) -> Result<Option<RestrictionType>, DbError> {
    let layers = ctx
        .service
        .find_rows_and_hold_update_to_them(ctx.table, update_by, &columns(&["restrictionTimes"]))
        .await?;
    let mut types = layers.iter().map(|layer| {
        RestrictionTimes::read(layer.get("restrictionTimes"))
            .map_or(RestrictionType::None, |stored| stored.restriction_type)
    });
    let first = types.next();
    Ok(first.filter(|first| types.all(|other| other == *first)))
}

/// Whether every layer an update writes has this rotation already, and the update held to them:
/// the Layers page sends a layer's rotation with every change of its other settings.
async fn is_rotation_of_layers(
    ctx: HookContext<'_>,
    update_by: &mut UpdateBy,
    rotation: &WrittenRotation,
) -> Result<bool, DbError> {
    let layers = ctx
        .service
        .find_rows_and_hold_update_to_them(ctx.table, update_by, &columns(&["rotation"]))
        .await?;
    Ok(layers.iter().all(|layer| {
        let stored = layer.get("rotation").map(read_written_rotation);
        matches!(stored, Some(Ok(stored)) if stored == *rotation)
    }))
}

/// The restriction an update gives its layers. A Weekly one is judged for each layer in its own
/// schedule's zone, against the windows it holds now, and the update held to those layers
/// (`holdWindowsToTheirDaysOnUpdate`).
async fn read_updated_restriction(
    ctx: HookContext<'_>,
    update_by: &mut UpdateBy,
    written: &Value,
) -> Result<RestrictionTimes, DbError> {
    let current = if spells_two_types(written) {
        current_restriction_type(ctx, update_by).await?
    } else {
        None
    };
    let restriction = RestrictionTimes::read_written(written, current)?;
    if restriction.restriction_type != RestrictionType::Weekly {
        return Ok(restriction);
    }
    let select = columns(&["onCallDutyPolicyScheduleId", "restrictionTimes"]);
    let layers = ctx
        .service
        .find_rows_and_hold_update_to_them(ctx.table, update_by, &select)
        .await?;
    let schedule_of = |layer: &PgRow| schedule_id_of(layer, "onCallDutyPolicyScheduleId");
    let zones = schedule_timezones(ctx, layers.iter().filter_map(schedule_of).collect()).await?;
    let mut held: Option<RestrictionTimes> = None;
    for layer in &layers {
        let stored = RestrictionTimes::read(layer.get("restrictionTimes"))
            .map(|stored| stored.weekly)
            .unwrap_or_default();
        let zone = schedule_of(layer).and_then(|id| zones.get(&id));
        let for_layer = hold_windows_to_their_days(
            &restriction,
            &WrittenWindowsCheck::of_a_layer(zone.map(String::as_str), &stored),
        )?;
        // One value is written to every layer: a day left out that reads otherwise in another
        // of their zones is named, not guessed.
        if held.as_ref().is_some_and(|held| *held != for_layer) {
            return Err(DbError::BadData(
                "This update writes layers of schedules in different time zones, where a day a window leaves out reads otherwise. Name each window's startDay and endDay."
                    .to_string(),
            ));
        }
        held = Some(for_layer);
    }
    Ok(held.unwrap_or(restriction))
}

#[async_trait]
impl ModelHooks for OnCallDutyPolicyScheduleLayerHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let schedule_id = ["onCallDutyPolicyScheduleId", "onCallDutyPolicySchedule"]
            .into_iter()
            .find_map(|column| create_by.data.get(column).and_then(relation_id::read));
        let Some(schedule_id) = schedule_id else {
            return Err(DbError::BadData(
                "onCallDutyPolicyScheduleId is required".to_string(),
            ));
        };
        create_by
            .data
            .insert("onCallDutyPolicyScheduleId".to_string(), json!(schedule_id));
        let layers = list_of(
            &create_by,
            "onCallDutyPolicyScheduleId",
            schedule_id.clone(),
        );
        assert_schedule_has_room(ctx, layers.clone()).await?;

        // Left out, they are what every new layer starts with: a weekly hand-off, on call around
        // the clock.
        let written = |column: &str| {
            let written = create_by.data.get(column);
            written.filter(|_| !js::is_falsy(written))
        };
        let rotation = match written("rotation") {
            Some(written) => read_rotation_of_new_layer(written)?,
            None => rotation_json("Week", 1),
        };
        let mut restriction = match written("restrictionTimes") {
            Some(written) => RestrictionTimes::read_written(written, None)?,
            None => RestrictionTimes::around_the_clock(),
        };
        if restriction.restriction_type == RestrictionType::Weekly {
            let schedule = schedule_id.trim().to_ascii_lowercase();
            let zones = schedule_timezones(ctx, BTreeSet::from([schedule.clone()])).await?;
            restriction = hold_windows_to_their_days(
                &restriction,
                &WrittenWindowsCheck::of_a_layer(zones.get(&schedule).map(String::as_str), &[]),
            )?;
        }
        create_by.data.insert("rotation".to_string(), rotation);
        create_by
            .data
            .insert("restrictionTimes".to_string(), restriction.to_json());

        if order_is_unset(&create_by.data) {
            let order = next_append_order(ctx, layers).await?;
            create_by.data.insert("order".to_string(), json!(order));
        }

        Ok(OnCreate::new(create_by))
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let ids: Vec<Uuid> = uuid_of(&created, "_id").into_iter().collect();
        let props = &on_create.create_by.props;
        self.changes
            .tell_rows(ctx, props, SCHEDULES_OF_LAYERS, &ids)
            .await;
        Ok(created)
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let written = |update_by: &UpdateBy, column: &str| {
            let written = update_by.data.get(column);
            written.filter(|written| !written.is_null()).cloned()
        };
        if let Some(rotation) = written(&update_by, "rotation") {
            let rotation = read_written_rotation(&rotation)?;
            if let Err(refusal) = rotation.check_length() {
                if !is_rotation_of_layers(ctx, &mut update_by, &rotation).await? {
                    return Err(refusal);
                }
            }
            update_by
                .data
                .insert("rotation".to_string(), rotation.to_json());
        }
        if let Some(restriction) = written(&update_by, "restrictionTimes") {
            let restriction = read_updated_restriction(ctx, &mut update_by, &restriction).await?;
            update_by
                .data
                .insert("restrictionTimes".to_string(), restriction.to_json());
        }
        Ok(OnUpdate::new(update_by))
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let props = &on_update.update_by.props;
        self.changes
            .tell_rows(ctx, props, SCHEDULES_OF_LAYERS, updated_ids)
            .await;
        Ok(())
    }

    async fn on_move_in_list_success(
        &self,
        ctx: HookContext<'_>,
        _row: &PgRow,
        changed_rows: &[MovedRow],
        props: &InteractionProps,
    ) -> Result<(), DbError> {
        self.changes
            .tell_rows(ctx, props, SCHEDULES_OF_LAYERS, &moved_ids(changed_rows))
            .await;
        Ok(())
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let (delete_by, mut removed) = hold_delete_to_one_row(
            ctx,
            delete_by,
            &columns(&["onCallDutyPolicyScheduleId"]),
            [
                "_id should be present when deleting a schedule layer. Please try the delete with objectId",
                "Delete one schedule layer at a time.",
            ],
        )
        .await?;
        if let (Some(layer), Some(pool)) = (&mut removed, ctx.service.primary_pool()) {
            layer.people = sqlx::query_scalar(PEOPLE_OF_LAYER)
                .bind(layer.id)
                .fetch_all(pool)
                .await
                .map_err(|err| DbError::Database(err.to_string()))?;
        }
        Ok(carrying((delete_by, removed)))
    }

    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        tell_removed_row(&self.changes, ctx, on_delete, deleted_ids).await;
        Ok(())
    }
}

/// Refuses one more layer for a schedule that has as many as it may. `layers` are those it has.
async fn assert_schedule_has_room(
    ctx: HookContext<'_>,
    layers: Map<String, Value>,
) -> Result<(), DbError> {
    let held = ctx
        .service
        .count_by(ctx.table, layers, None, &root_props(), false)
        .await?;
    if held.count >= MAX_LAYERS {
        return Err(DbError::BadData(format!(
            "A schedule can have at most {MAX_LAYERS} layers. Delete one it no longer needs, or make another schedule."
        )));
    }
    Ok(())
}

/// The list a new row is numbered in: its schedule's layers, or its layer's people, in its
/// project.
fn list_of(create_by: &CreateBy, column: &str, id: String) -> Map<String, Value> {
    let mut scope = Map::from_iter([(column.to_string(), Value::String(id))]);
    if let Some(project_id) = project_id_of(&create_by.data, &create_by.props) {
        scope.insert("projectId".to_string(), Value::String(project_id));
    }
    scope
}

// ============================================================================
// OnCallDutyPolicyScheduleLayerUserHooks
// ============================================================================

/// `OnCallDutyPolicyScheduleLayerUser` hooks (`OnCallDutyPolicyScheduleLayerUserService.ts`).
#[derive(Debug, Clone, Default)]
pub struct OnCallDutyPolicyScheduleLayerUserHooks {
    changes: LayerChanges,
}

impl OnCallDutyPolicyScheduleLayerUserHooks {
    /// Hooks that drop what is kept of a changed schedule from `cache`.
    pub fn new(cache: Option<Arc<dyn HookCache>>) -> Self {
        Self {
            changes: LayerChanges {
                cache,
                ..LayerChanges::default()
            },
        }
    }

    /// The same, having each change told at once through `refresher`.
    pub fn with_schedule_roster_refresher(
        mut self,
        refresher: ScheduleRosterRefresherRelay,
    ) -> Self {
        self.changes.refresher = refresher;
        self
    }
}

#[async_trait]
impl ModelHooks for OnCallDutyPolicyScheduleLayerUserHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let layer_id = relation_id::read_consistent(
            &create_by.data,
            &[
                "onCallDutyPolicyScheduleLayerId",
                "onCallDutyPolicyScheduleLayer",
            ],
            "On-Call Duty Policy Schedule Layer",
        )?;
        let Some(layer_id) = layer_id else {
            return Err(DbError::BadData(
                "onCallDutyPolicyScheduleLayerId is required".to_string(),
            ));
        };
        if relation_id::read_consistent(&create_by.data, &["userId", "user"], "User")?.is_none() {
            return Err(DbError::BadData("userId is required".to_string()));
        }
        if order_is_unset(&create_by.data) {
            let scope = list_of(&create_by, "onCallDutyPolicyScheduleLayerId", layer_id);
            let order = next_append_order(ctx, scope).await?;
            create_by.data.insert("order".to_string(), json!(order));
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let ids: Vec<Uuid> = uuid_of(&created, "_id").into_iter().collect();
        let props = &on_create.create_by.props;
        self.changes
            .tell_rows(ctx, props, SCHEDULES_OF_LAYER_USERS, &ids)
            .await;
        Ok(created)
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let props = &on_update.update_by.props;
        self.changes
            .tell_rows(ctx, props, SCHEDULES_OF_LAYER_USERS, updated_ids)
            .await;
        Ok(())
    }

    async fn on_move_in_list_success(
        &self,
        ctx: HookContext<'_>,
        _row: &PgRow,
        changed_rows: &[MovedRow],
        props: &InteractionProps,
    ) -> Result<(), DbError> {
        let ids = moved_ids(changed_rows);
        self.changes
            .tell_rows(ctx, props, SCHEDULES_OF_LAYER_USERS, &ids)
            .await;
        Ok(())
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let held = hold_delete_to_one_row(
            ctx,
            delete_by,
            &columns(&["onCallDutyPolicyScheduleId", "userId"]),
            [
                "_id should be present when deleting status page resource. Please try the delete with objectId",
                "Remove one person from a schedule layer at a time.",
            ],
        )
        .await?;
        Ok(carrying(held))
    }

    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        tell_removed_row(&self.changes, ctx, on_delete, deleted_ids).await;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sentence(err: DbError) -> String {
        match err {
            DbError::BadData(sentence) => sentence,
            other => format!("{other:?}"),
        }
    }

    fn read(value: Value) -> Result<Value, String> {
        read_written_rotation(&value)
            .map(|rotation| rotation.to_json())
            .map_err(sentence)
    }

    /// A turn of ten years is the longest, in every interval.
    #[test]
    fn a_rotation_has_a_longest_turn() -> Result<(), DbError> {
        for (interval, longest) in ROTATION_INTERVALS {
            let of = |count: i64| read_written_rotation(&rotation_json(interval, count));
            assert!(of(longest)?.check_length().is_ok());
            for count in [longest + 1, i64::from(i32::MAX), i64::MAX] {
                assert_eq!(
                    of(count)?.check_length().map_err(sentence),
                    Err(format!(
                        "rotation.value.intervalCount is {count}. With intervalType {interval}, set it to {longest} or less: a turn lasts 10 years at most."
                    ))
                );
            }
        }
        Ok(())
    }

    /// What Node's own `Recurring.fromWrittenJSON` answered for these values.
    #[test]
    fn a_rotation_is_read_the_way_a_write_must_say_it() {
        let recurring = |value: Value| json!({"_type": "Recurring", "value": value});
        for (count, turns) in [
            (Value::Null, 1),
            (json!(2), 2),
            (json!(1000), 1000),
            (json!(" 2 "), 2),
            (json!("2.0"), 2),
            (json!({"_type": "PositiveNumber", "value": 3}), 3),
            (json!({"_type": "PositiveNumber", "value": "4"}), 4),
        ] {
            let said = json!({"intervalType": "Day", "intervalCount": count});
            assert_eq!(read(recurring(said)), Ok(rotation_json("Day", turns)));
        }
        for count in [
            json!(0),
            json!(-1),
            json!(1.5),
            json!("x"),
            json!(""),
            json!("0x10"),
            json!(true),
            json!([2]),
            json!({"value": 3}),
            json!({"_type": "Number", "value": 3}),
            json!({"_type": "PositiveNumber", "value": 0}),
            json!({"_type": "PositiveNumber"}),
        ] {
            let said = json!({"intervalType": "Day", "intervalCount": count});
            assert_eq!(
                read(recurring(said)),
                Err("rotation.value.intervalCount must be a whole number of at least 1, as {\"_type\": \"PositiveNumber\", \"value\": 1}.".to_string()),
                "{count}"
            );
        }
        let known = "Hour, Day, Week, Month or Year";
        let shape = format!("rotation must be {{\"_type\": \"Recurring\", \"value\": {{\"intervalType\": \"Week\", \"intervalCount\": {{\"_type\": \"PositiveNumber\", \"value\": 1}}}}}}, with intervalType {known}.");
        for (said, sentence) in [
            (json!("Week"), shape.clone()),
            (json!([]), shape.clone()),
            (json!({"value": {"intervalType": "Week"}}), shape.clone()),
            (recurring(Value::Null), shape),
            (
                recurring(json!({})),
                format!("rotation.value.intervalType is missing. Set intervalType to {known}."),
            ),
            (
                recurring(json!({"type": "Week"})),
                format!("rotation.value.intervalType is missing. \"type\" is not a key OneUptime reads: a rotation's keys are intervalType and intervalCount. Set intervalType to {known}."),
            ),
            (
                recurring(json!({"intervalType": "Weekly"})),
                format!("rotation.value.intervalType is \"Weekly\", which is not an interval. Set it to {known}."),
            ),
            (
                recurring(json!({"intervalType": {"a": 1}})),
                format!("rotation.value.intervalType is \"[object Object]\", which is not an interval. Set it to {known}."),
            ),
            (
                recurring(json!({"intervalType": "Week", "count": 2})),
                "rotation.value has no intervalCount. \"count\" is not a key OneUptime reads: a rotation's keys are intervalType and intervalCount. Send the number of intervals in each turn as intervalCount, such as {\"_type\": \"PositiveNumber\", \"value\": 2}.".to_string(),
            ),
        ] {
            assert_eq!(read(said.clone()), Err(sentence), "{said}");
        }
    }
}
