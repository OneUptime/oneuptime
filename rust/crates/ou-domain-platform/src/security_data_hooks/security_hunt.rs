//! `SecurityHunt`'s hooks (Node's `SecurityHuntService`): a project's hunts, each checked as the
//! form checks it, at most [`SECURITY_HUNTS_PER_PROJECT_MAX`] of them, the watchlists its search
//! reads the project's own.
//!
//! The schedule is OneUptime's to keep. When a hunt is given a schedule, or a scheduled hunt is
//! given a new search, it starts from that moment: its runs read the events that arrive from
//! then on (`searchedUpToAt`), the first one interval later (`nextRunAt`), with the read access
//! of the person who made the change (`scheduledByUserId`) - a run reads no more than its author
//! could. Those columns are no caller's to write, so they are written once the change has passed
//! every permission check. A hunt taken off its schedule keeps what its runs found, and runs no
//! more.
//!
//! A person who saves a scheduled hunt's schedule as it is (its Edit form does) takes its runs
//! over: they run as that person from then on, from where they had got to - so a hunt whose
//! author has left, or lost their access, runs again once a teammate saves it, as its error
//! says.

use super::common::{date_text, id_of, now, select, table};
use crate::security_hunts::hunt::{
    are_filters_equal, filters_to_value, get_security_hunt_problems, is_scheduled, is_time_range,
    messages, read_filters, run_errors, search_start, SecurityHuntField, SecurityHuntFilters,
    SecurityHuntSchedule, DEFAULT_SECURITY_HUNT_TIME_RANGE, SECURITY_HUNTS_PER_PROJECT_MAX,
    SECURITY_HUNT_RECIPIENTS_MAX,
};
use crate::security_hunts::library::is_library_id;
use crate::security_hunts::search::{get_filters_problem, get_watchlist_names};
use async_trait::async_trait;
use chrono::Duration;
use ou_db_pg::{
    relation_id, CarryForward, CreateBy, DbError, HookContext, InteractionProps, ModelHooks,
    OnCreate, OnUpdate, PgRow, UpdateBy,
};
use ou_model_hooks::js;
use ou_security::sigma::watchlists::missing_message;
use serde_json::{json, Map, Value};

/// The names a hunt's runner goes by in a write (`["scheduledByUserId", "scheduledByUser"]`).
const SCHEDULER_KEYS: [&str; 2] = ["scheduledByUserId", "scheduledByUser"];

/// The most rows one read takes (`LIMIT_MAX`).
const LIMIT_MAX: u32 = 10_000;

/// What a create or an update starts: the hunt runs on its schedule from now on, as this
/// person - or nobody, when OneUptime itself sets it (`ScheduleStart`).
#[derive(Debug, Clone, PartialEq, Eq)]
struct ScheduleStart {
    schedule: SecurityHuntSchedule,
    scheduled_by: Option<String>,
}

/// What an update does to a hunt's schedule (`ScheduleChange`).
#[derive(Debug, Clone, PartialEq, Eq)]
enum ScheduleChange {
    /// It starts again from now - or stops, with no start.
    Start(Option<ScheduleStart>),
    /// Its runs move to the person saving it, from where they had got to.
    TakeOver {
        scheduled_by: String,
        clears_scheduler_error: bool,
    },
}

/// `SecurityHunt`'s hooks.
#[derive(Debug, Clone, Default)]
pub struct SecurityHuntHooks;

fn bad_data(message: &str) -> DbError {
    DbError::BadData(message.to_string())
}

/// How many people or teams a write names; `None` when it leaves the list as it is
/// (`countListed`).
fn count_listed(data: &PgRow, key: &str) -> Option<usize> {
    data.get(key)
        .map(|value| value.as_array().map_or(0, Vec::len))
}

/// A hunt as it is kept: its name, description and search trimmed, its chips read as kept, and
/// no starter for an empty one (`normalize`).
fn normalize(data: &mut PgRow) {
    for key in ["name", "description", "searchQuery"] {
        if let Some(Value::String(text)) = data.get(key) {
            let trimmed = js::trim(text).to_string();
            data.insert(key.to_string(), Value::String(trimmed));
        }
    }
    if let Some(filters) = data.get("filters") {
        let kept = filters_to_value(&read_filters(Some(filters)));
        data.insert("filters".to_string(), kept);
    }
    if let Some(Value::String(id)) = data.get("libraryHuntId") {
        let trimmed = js::trim(id);
        let kept = if trimmed.is_empty() {
            Value::Null
        } else {
            Value::String(trimmed.to_string())
        };
        data.insert("libraryHuntId".to_string(), kept);
    }
}

/// The first problem with a hunt's name, description, search and chips, as a refusal
/// (`assertValid`).
fn assert_valid(
    name: Option<&str>,
    description: Option<&str>,
    search_query: Option<&str>,
    filters: &SecurityHuntFilters,
    filters_value: Option<&Value>,
) -> Result<(), DbError> {
    if let Some(problem) = get_security_hunt_problems(name, description, search_query, filters)
        .into_iter()
        .next()
    {
        return Err(bad_data(problem.message));
    }
    match get_filters_problem(filters_value) {
        Some(problem) => Err(bad_data(problem)),
        None => Ok(()),
    }
}

/// What a hunt searches for: a search or chips, each within its limits (`assertSearch`).
fn assert_search(search_query: &str, filters: &SecurityHuntFilters) -> Result<(), DbError> {
    if let Some(problem) = get_security_hunt_problems(Some(""), None, Some(search_query), filters)
        .into_iter()
        .find(|problem| problem.field == SecurityHuntField::SearchQuery)
    {
        return Err(bad_data(problem.message));
    }
    match get_filters_problem(Some(&filters_to_value(filters))) {
        Some(problem) => Err(bad_data(problem)),
        None => Ok(()),
    }
}

/// A scheduled hunt tells somebody; no hunt tells more than a team's worth
/// (`assertRecipients`).
fn assert_recipients(
    schedule: Option<&str>,
    user_count: usize,
    team_count: usize,
) -> Result<(), DbError> {
    let total = user_count + team_count;
    if total > SECURITY_HUNT_RECIPIENTS_MAX {
        return Err(bad_data(messages::TOO_MANY_RECIPIENTS));
    }
    if is_scheduled(schedule) && total == 0 {
        return Err(bad_data(messages::CHOOSE_RECIPIENTS));
    }
    Ok(())
}

/// A hunt added from the Hunt Library names one of its starters; one of the team's own names
/// none (`assertLibraryHunt`).
fn assert_library_hunt(value: Option<&Value>) -> Result<(), DbError> {
    match value {
        None | Some(Value::Null) => Ok(()),
        Some(Value::String(id)) if is_library_id(id) => Ok(()),
        Some(_) => Err(bad_data(messages::UNKNOWN_LIBRARY_HUNT)),
    }
}

/// Who a schedule set now runs as: the person making the change (`getScheduler`). OneUptime
/// itself may set one with nobody to run as (a run then has no read access to use, and says
/// so); an API key may not, as no person stands behind it.
fn scheduler_of(props: &InteractionProps) -> Result<Option<String>, DbError> {
    if let Some(user_id) = props.user_id.as_deref().filter(|id| !id.is_empty()) {
        return Ok(Some(user_id.to_string()));
    }
    if props.is_root || props.is_master_admin {
        return Ok(None);
    }
    Err(bad_data(messages::SCHEDULE_NEEDS_PERSON))
}

/// The schedule `data` names, when it names one of the schedules.
fn schedule_in(data: &PgRow) -> Option<SecurityHuntSchedule> {
    data.get("schedule")
        .and_then(Value::as_str)
        .and_then(SecurityHuntSchedule::parse)
}

/// A project keeps at most [`SECURITY_HUNTS_PER_PROJECT_MAX`] hunts (`assertProjectHasRoom`).
async fn assert_project_has_room(ctx: &HookContext<'_>, project_id: &str) -> Result<(), DbError> {
    let counted = ctx
        .service
        .count_by(
            ctx.table,
            Map::from_iter([("projectId".to_string(), json!(project_id))]),
            None,
            &InteractionProps::root(),
            false,
        )
        .await?;
    if counted.count >= SECURITY_HUNTS_PER_PROJECT_MAX {
        return Err(bad_data(messages::TOO_MANY_HUNTS));
    }
    Ok(())
}

/// The watchlists a search reads are the project's (`SecurityWatchlists.assertProjectHas`):
/// those it does not have are named, each once, as first written.
async fn assert_project_has_watchlists(
    ctx: &HookContext<'_>,
    project_id: &str,
    names: &[String],
) -> Result<(), DbError> {
    if names.is_empty() {
        return Ok(());
    }
    let key = |name: &str| js::trim(name).to_lowercase();
    let watchlists = table("SecurityWatchlist")?;
    let found = ctx
        .service
        .find_by(
            watchlists,
            Map::from_iter([("projectId".to_string(), json!(project_id))]),
            Some(&select(&["_id", "name"])),
            None,
            0,
            LIMIT_MAX,
            &InteractionProps::root(),
            false,
        )
        .await?;
    let kept: Vec<String> = found
        .rows
        .iter()
        .filter_map(|row| row.get("name").and_then(Value::as_str).map(key))
        .collect();
    let mut missing: Vec<String> = Vec::new();
    let mut named: Vec<String> = Vec::new();
    for name in names {
        let name_key = key(name);
        if !kept.contains(&name_key) && !named.contains(&name_key) {
            named.push(name_key);
            missing.push(name.clone());
        }
    }
    if missing.is_empty() {
        Ok(())
    } else {
        Err(bad_data(&missing_message(&missing)))
    }
}

/// The columns a schedule's start writes: from now on, its first run one interval away, as the
/// person who set it, with no error left from before; taken off its schedule, a hunt runs no
/// more and runs as nobody, and what its runs found stays (`writeScheduleStart`).
fn write_schedule_start(data: &mut PgRow, start: Option<&ScheduleStart>) {
    let interval = start.and_then(|start| start.schedule.interval_in_minutes());
    let (Some(start), Some(interval)) = (start, interval) else {
        data.insert("nextRunAt".to_string(), Value::Null);
        data.insert("searchedUpToAt".to_string(), Value::Null);
        data.insert("lastRunError".to_string(), Value::Null);
        relation_id::stamp(data, &SCHEDULER_KEYS, None);
        return;
    };
    let now = now();
    data.insert(
        "searchedUpToAt".to_string(),
        json!(date_text(search_start(now))),
    );
    data.insert(
        "nextRunAt".to_string(),
        json!(date_text(now + Duration::minutes(interval))),
    );
    data.insert("lastRunError".to_string(), Value::Null);
    relation_id::stamp(data, &SCHEDULER_KEYS, start.scheduled_by.as_deref());
}

/// The columns a take-over writes: who the runs run as; the window stays
/// (`writeScheduleTakeOver`).
fn write_schedule_take_over(data: &mut PgRow, scheduled_by: &str, clears_scheduler_error: bool) {
    relation_id::stamp(data, &SCHEDULER_KEYS, Some(scheduled_by));
    if clears_scheduler_error {
        data.insert("lastRunError".to_string(), Value::Null);
    }
}

/// The columns an update's checks read of each hunt it writes.
fn update_select() -> Map<String, Value> {
    let mut columns = select(&[
        "_id",
        "projectId",
        "schedule",
        "searchQuery",
        "filters",
        "scheduledByUserId",
        "lastRunError",
    ]);
    columns.insert("notifyUsers".to_string(), json!({ "_id": true }));
    columns.insert("notifyTeams".to_string(), json!({ "_id": true }));
    columns
}

/// How many entries a hunt's list holds.
fn listed_in(row: &PgRow, key: &str) -> usize {
    row.get(key).and_then(Value::as_array).map_or(0, Vec::len)
}

/// What an update that writes `data` to `rows` does to their schedules, checked as the hunts it
/// leaves behind (`onBeforeUpdate`): one that changes what a scheduled hunt searches for, or its
/// schedule, starts the schedule again from now - for one hunt at a time; one that saves a
/// scheduled hunt's schedule as it was, by somebody else than the person its runs run as, moves
/// its runs to them. `None` when it does neither.
fn decide_update(
    data: &PgRow,
    rows: &[PgRow],
    props: &InteractionProps,
) -> Result<Option<ScheduleChange>, DbError> {
    let user_count = count_listed(data, "notifyUsers");
    let team_count = count_listed(data, "notifyTeams");
    let sends_schedule = data.contains_key("schedule");
    let mut change = None;
    for row in rows {
        let row_schedule = row
            .get("schedule")
            .and_then(Value::as_str)
            .filter(|schedule| !schedule.is_empty())
            .unwrap_or(SecurityHuntSchedule::NotScheduled.as_str());
        let schedule = data
            .get("schedule")
            .and_then(Value::as_str)
            .filter(|schedule| !schedule.is_empty())
            .unwrap_or(row_schedule);
        let row_search = row
            .get("searchQuery")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let search_query = match data.get("searchQuery") {
            Some(sent) => sent.as_str().unwrap_or_default(),
            None => row_search,
        };
        let row_filters = read_filters(row.get("filters"));
        let filters = match data.get("filters") {
            Some(sent) => read_filters(Some(sent)),
            None => row_filters.clone(),
        };
        assert_search(search_query, &filters)?;
        assert_recipients(
            Some(schedule),
            user_count.unwrap_or_else(|| listed_in(row, "notifyUsers")),
            team_count.unwrap_or_else(|| listed_in(row, "notifyTeams")),
        )?;
        let schedule_changed = sends_schedule && schedule != row_schedule;
        let search_changed = (data.contains_key("searchQuery") && search_query != row_search)
            || (data.contains_key("filters") && !are_filters_equal(&filters, &row_filters));
        let restarts = schedule_changed || (search_changed && is_scheduled(Some(schedule)));
        if !restarts {
            let user_id = props.user_id.as_deref().filter(|id| !id.is_empty());
            let is_take_over = sends_schedule
                && rows.len() == 1
                && is_scheduled(Some(schedule))
                && user_id.is_some_and(|user_id| {
                    !id_of(row, "scheduledByUserId")
                        .is_some_and(|runner| runner.eq_ignore_ascii_case(user_id))
                });
            if let (true, Some(user_id)) = (is_take_over, user_id) {
                change = Some(ScheduleChange::TakeOver {
                    scheduled_by: user_id.to_string(),
                    clears_scheduler_error: row.get("lastRunError").and_then(Value::as_str)
                        == Some(run_errors::SCHEDULER_CANNOT_READ),
                });
            }
            continue;
        }
        if rows.len() > 1 {
            return Err(bad_data(messages::ONE_HUNT_AT_A_TIME));
        }
        let start = match SecurityHuntSchedule::parse(schedule) {
            Some(schedule) if schedule.interval_in_minutes().is_some() => Some(ScheduleStart {
                schedule,
                scheduled_by: scheduler_of(props)?,
            }),
            _ => None,
        };
        change = Some(ScheduleChange::Start(start));
    }
    Ok(change)
}

/// The checks an update makes before it is written, on the data as it is kept: the name and
/// the description as sent, the schedule and the time range when sent. `true` when it touches
/// the search or the schedule, whose checks read the hunts it writes.
fn check_sent_fields(data: &PgRow) -> Result<bool, DbError> {
    let sent: Vec<SecurityHuntField> = [
        ("name", SecurityHuntField::Name),
        ("description", SecurityHuntField::Description),
    ]
    .into_iter()
    .filter(|(key, _)| data.contains_key(*key))
    .map(|(_, field)| field)
    .collect();
    let text = |key: &str| data.get(key).and_then(Value::as_str).unwrap_or_default();
    if let Some(problem) = get_security_hunt_problems(
        Some(text("name")),
        Some(text("description")),
        None,
        &Vec::new(),
    )
    .into_iter()
    .find(|problem| sent.contains(&problem.field))
    {
        return Err(bad_data(problem.message));
    }
    if data.contains_key("schedule") && schedule_in(data).is_none() {
        return Err(bad_data(messages::UNKNOWN_SCHEDULE));
    }
    if data
        .get("timeRange")
        .is_some_and(|range| !is_time_range(range))
    {
        return Err(bad_data(messages::UNKNOWN_TIME_RANGE));
    }
    let touches_search = data.contains_key("searchQuery") || data.contains_key("filters");
    let touches_schedule = data.contains_key("schedule")
        || data.contains_key("notifyUsers")
        || data.contains_key("notifyTeams");
    Ok(touches_search || touches_schedule)
}

#[async_trait]
impl ModelHooks for SecurityHuntHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let data = &mut create_by.data;
        normalize(data);
        if data.get("schedule").is_none_or(Value::is_null) {
            data.insert(
                "schedule".to_string(),
                json!(SecurityHuntSchedule::NotScheduled.as_str()),
            );
        }
        if data.get("timeRange").is_none_or(Value::is_null) {
            data.insert(
                "timeRange".to_string(),
                json!(DEFAULT_SECURITY_HUNT_TIME_RANGE),
            );
        }
        let Some(schedule) = schedule_in(data) else {
            return Err(bad_data(messages::UNKNOWN_SCHEDULE));
        };
        if !data.get("timeRange").is_some_and(is_time_range) {
            return Err(bad_data(messages::UNKNOWN_TIME_RANGE));
        }
        let text = |key: &str| data.get(key).and_then(Value::as_str);
        assert_valid(
            text("name"),
            text("description"),
            text("searchQuery"),
            &read_filters(data.get("filters")),
            data.get("filters"),
        )?;
        assert_recipients(
            Some(schedule.as_str()),
            count_listed(data, "notifyUsers").unwrap_or(0),
            count_listed(data, "notifyTeams").unwrap_or(0),
        )?;
        assert_library_hunt(data.get("libraryHuntId"))?;
        let start = match schedule.interval_in_minutes() {
            Some(_) => Some(ScheduleStart {
                schedule,
                scheduled_by: scheduler_of(&create_by.props)?,
            }),
            None => None,
        };
        let project_id = id_of(&create_by.data, "projectId").or_else(|| {
            create_by
                .props
                .tenant_id
                .clone()
                .filter(|tenant| !tenant.is_empty())
        });
        if let Some(project_id) = project_id {
            assert_project_has_room(&ctx, &project_id).await?;
            let names =
                get_watchlist_names(create_by.data.get("searchQuery").and_then(Value::as_str));
            assert_project_has_watchlists(&ctx, &project_id, &names).await?;
        }
        Ok(OnCreate::with_carry_forward(
            create_by,
            CarryForward::new(start),
        ))
    }

    /// The hunt's schedule, once the create has passed every check: from now on, as the person
    /// who saved it (`onCreatePermitted`).
    async fn on_create_permitted(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
    ) -> Result<(), DbError> {
        let start = on_create
            .carry_forward
            .take::<Option<ScheduleStart>>()
            .flatten();
        write_schedule_start(&mut on_create.create_by.data, start.as_ref());
        Ok(())
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        normalize(&mut update_by.data);
        if !check_sent_fields(&update_by.data)? {
            return Ok(OnUpdate::new(update_by));
        }
        let rows = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &update_select())
            .await?;
        // A search changed to read a watchlist reads one the project has.
        if let Some(search_query) = update_by.data.get("searchQuery") {
            let names = get_watchlist_names(search_query.as_str());
            for row in &rows {
                if let Some(project_id) = id_of(row, "projectId") {
                    let search = search_query.as_str().unwrap_or_default();
                    let filters = match update_by.data.get("filters") {
                        Some(sent) => read_filters(Some(sent)),
                        None => read_filters(row.get("filters")),
                    };
                    assert_search(search, &filters)?;
                    assert_project_has_watchlists(&ctx, &project_id, &names).await?;
                }
            }
        }
        decide_update(&update_by.data, &rows, &update_by.props)?;
        Ok(OnUpdate::new(update_by))
    }

    /// The schedule an update starts, stops or takes over, once it has passed every check
    /// (`onUpdatePermitted`): decided again on the hunts it writes, as before it was checked.
    async fn on_update_permitted(
        &self,
        ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        if !check_sent_fields(&update_by.data)? {
            return Ok(());
        }
        let rows = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, update_by, &update_select())
            .await?;
        match decide_update(&update_by.data, &rows, &update_by.props)? {
            None => {}
            Some(ScheduleChange::TakeOver {
                scheduled_by,
                clears_scheduler_error,
            }) => {
                write_schedule_take_over(
                    &mut update_by.data,
                    &scheduled_by,
                    clears_scheduler_error,
                );
            }
            Some(ScheduleChange::Start(start)) => {
                write_schedule_start(&mut update_by.data, start.as_ref());
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(value: Value) -> PgRow {
        value.as_object().cloned().unwrap_or_default()
    }

    fn person(id: &str) -> InteractionProps {
        InteractionProps::for_user(id, Some("10000000-0000-4000-8000-000000000001"))
    }

    const MAYA: &str = "80000000-0000-4000-8000-000000000001";
    const NOOR: &str = "80000000-0000-4000-8000-000000000002";

    fn scheduled_hunt() -> PgRow {
        row(json!({
            "_id": "3b000000-0000-4000-8000-000000000001",
            "projectId": "10000000-0000-4000-8000-000000000001",
            "schedule": "Every Hour",
            "searchQuery": "user:root",
            "filters": { "severityName": ["High"] },
            "scheduledByUserId": MAYA,
            "lastRunError": run_errors::SCHEDULER_CANNOT_READ,
            "notifyUsers": [{ "_id": MAYA }],
            "notifyTeams": [],
        }))
    }

    #[test]
    fn a_hunt_is_kept_trimmed_with_its_chips_as_kept_and_no_empty_starter() {
        let mut data = row(json!({
            "name": "  Encoded PowerShell ",
            "searchQuery": " commandline:-enc ",
            "filters": { "severityName": ["High", "High", ""], "x": [] },
            "libraryHuntId": "  ",
        }));
        normalize(&mut data);
        assert_eq!(
            Value::Object(data),
            json!({
                "name": "Encoded PowerShell",
                "searchQuery": "commandline:-enc",
                "filters": { "severityName": ["High"] },
                "libraryHuntId": null,
            })
        );
    }

    #[test]
    fn a_scheduled_hunt_tells_somebody_and_no_hunt_more_than_fifty() {
        assert!(assert_recipients(Some("Not Scheduled"), 0, 0).is_ok());
        assert!(matches!(
            assert_recipients(Some("Every Day"), 0, 0),
            Err(DbError::BadData(message)) if message == messages::CHOOSE_RECIPIENTS
        ));
        assert!(assert_recipients(Some("Every Day"), 0, 1).is_ok());
        assert!(matches!(
            assert_recipients(None, 30, 21),
            Err(DbError::BadData(message)) if message == messages::TOO_MANY_RECIPIENTS
        ));
    }

    #[test]
    fn only_a_person_sets_a_schedule_or_oneuptime_with_nobody_to_run_as() {
        assert_eq!(
            scheduler_of(&person(MAYA)).ok(),
            Some(Some(MAYA.to_string()))
        );
        assert_eq!(scheduler_of(&InteractionProps::root()).ok(), Some(None));
        let api_key = InteractionProps::for_api_key(
            "10000000-0000-4000-8000-000000000001",
            "6a000000-0000-4000-8000-000000000001",
            Some("Deploys"),
        );
        assert!(matches!(
            scheduler_of(&api_key),
            Err(DbError::BadData(message)) if message == messages::SCHEDULE_NEEDS_PERSON
        ));
    }

    #[test]
    fn a_new_search_or_schedule_restarts_the_schedule_as_the_person_making_it() {
        let rows = [scheduled_hunt()];
        let change = decide_update(
            &row(json!({ "searchQuery": "user:admin" })),
            &rows,
            &person(NOOR),
        );
        assert_eq!(
            change.ok().flatten(),
            Some(ScheduleChange::Start(Some(ScheduleStart {
                schedule: SecurityHuntSchedule::EveryHour,
                scheduled_by: Some(NOOR.to_string()),
            })))
        );
        // Chips clicked in another order are the same chips: nothing restarts.
        let same = decide_update(
            &row(json!({ "filters": { "severityName": ["High"] } })),
            &rows,
            &person(NOOR),
        );
        assert_eq!(same.ok().flatten(), None);
        // Taken off its schedule: it stops, as nobody.
        let stopped = decide_update(
            &row(json!({ "schedule": "Not Scheduled" })),
            &rows,
            &person(NOOR),
        );
        assert_eq!(stopped.ok().flatten(), Some(ScheduleChange::Start(None)));
    }

    #[test]
    fn saving_a_schedule_as_it_is_takes_its_runs_over_and_clears_the_runner_s_error() {
        let rows = [scheduled_hunt()];
        let saved = decide_update(
            &row(json!({ "schedule": "Every Hour" })),
            &rows,
            &person(NOOR),
        );
        assert_eq!(
            saved.ok().flatten(),
            Some(ScheduleChange::TakeOver {
                scheduled_by: NOOR.to_string(),
                clears_scheduler_error: true,
            })
        );
        // By the person it runs as already, or without its schedule: nothing.
        assert_eq!(
            decide_update(
                &row(json!({ "schedule": "Every Hour" })),
                &rows,
                &person(MAYA)
            )
            .ok()
            .flatten(),
            None
        );
        assert_eq!(
            decide_update(&row(json!({ "name": "Renamed" })), &rows, &person(NOOR))
                .ok()
                .flatten(),
            None
        );
    }

    #[test]
    fn an_update_restarts_one_hunt_at_a_time_and_holds_the_hunt_it_leaves_to_its_rules() {
        let rows = [scheduled_hunt(), scheduled_hunt()];
        assert!(matches!(
            decide_update(&row(json!({ "searchQuery": "user:admin" })), &rows, &person(NOOR)),
            Err(DbError::BadData(message)) if message == messages::ONE_HUNT_AT_A_TIME
        ));
        let one = [scheduled_hunt()];
        assert!(matches!(
            decide_update(&row(json!({ "searchQuery": "", "filters": {} })), &one, &person(NOOR)),
            Err(DbError::BadData(message)) if message == messages::ENTER_SEARCH
        ));
        assert!(matches!(
            decide_update(&row(json!({ "notifyUsers": [] })), &one, &person(NOOR)),
            Err(DbError::BadData(message)) if message == messages::CHOOSE_RECIPIENTS
        ));
    }

    #[test]
    fn a_start_writes_the_window_from_now_and_a_stop_clears_it() -> Result<(), String> {
        let mut data = PgRow::new();
        write_schedule_start(
            &mut data,
            Some(&ScheduleStart {
                schedule: SecurityHuntSchedule::EveryDay,
                scheduled_by: Some(MAYA.to_string()),
            }),
        );
        assert_eq!(data.get("scheduledByUserId"), Some(&json!(MAYA)));
        assert_eq!(data.get("lastRunError"), Some(&Value::Null));
        let at = |key: &str| {
            data.get(key)
                .and_then(Value::as_str)
                .and_then(|text| chrono::DateTime::parse_from_rfc3339(text).ok())
        };
        let from =
            at("searchedUpToAt").ok_or_else(|| format!("the start wrote no window: {data:?}"))?;
        let next =
            at("nextRunAt").ok_or_else(|| format!("the start wrote no next run: {data:?}"))?;
        assert_eq!((next - from).num_seconds(), 24 * 3600 + 120);
        let mut stopped = row(json!({ "scheduledByUser": { "_id": MAYA } }));
        write_schedule_start(&mut stopped, None);
        assert_eq!(
            Value::Object(stopped),
            json!({ "nextRunAt": null, "searchedUpToAt": null, "lastRunError": null, "scheduledByUserId": null })
        );
        Ok(())
    }

    #[test]
    fn an_update_names_what_is_wrong_with_what_it_sends() {
        assert!(matches!(
            check_sent_fields(&row(json!({ "name": "" }))),
            Err(DbError::BadData(message)) if message == messages::ENTER_NAME
        ));
        assert!(matches!(
            check_sent_fields(&row(json!({ "schedule": "Daily" }))),
            Err(DbError::BadData(message)) if message == messages::UNKNOWN_SCHEDULE
        ));
        assert!(matches!(
            check_sent_fields(&row(json!({ "schedule": null }))),
            Err(DbError::BadData(message)) if message == messages::UNKNOWN_SCHEDULE
        ));
        assert!(matches!(
            check_sent_fields(&row(json!({ "timeRange": "Custom" }))),
            Err(DbError::BadData(message)) if message == messages::UNKNOWN_TIME_RANGE
        ));
        assert_eq!(
            check_sent_fields(&row(json!({ "description": "Why" }))).ok(),
            Some(false)
        );
        assert_eq!(
            check_sent_fields(&row(json!({ "notifyTeams": [] }))).ok(),
            Some(true)
        );
    }
}
