//! The layers of an on-call schedule and the people in them: what may be written, and who is
//! told of a change (#16813).

use super::support::{refusal, TestResult, World};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_cache::CacheBackend;
use ou_db_pg::InteractionProps;
use ou_model_hooks::resource_defaults::{
    oncall_schedule_calendar_cache_key, oncall_user_calendar_cache_key,
};
use ou_model_hooks::{ScheduleRosterRefresher, ScheduleRosterRefresherRelay};
use serde_json::{json, Value};
use sqlx::AssertSqlSafe;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use uuid::Uuid;

const SCHEDULE: &str = "OnCallDutyPolicySchedule";
const LAYER: &str = "OnCallDutyPolicyScheduleLayer";
const PERSON: &str = "OnCallDutyPolicyScheduleLayerUser";

/// A change as the engine is asked to tell it: the project, the schedule, the people named.
type Told = (Uuid, Uuid, Vec<Uuid>);

#[derive(Debug, Default)]
struct RecordedRefreshes(Mutex<Vec<Told>>);

impl RecordedRefreshes {
    fn take(&self) -> Vec<Told> {
        self.0
            .lock()
            .map(|mut told| std::mem::take(&mut *told))
            .unwrap_or_default()
    }
}

#[async_trait]
impl ScheduleRosterRefresher for RecordedRefreshes {
    async fn refresh_schedule(&self, project_id: Uuid, schedule_id: Uuid, users: &[Uuid]) {
        if let Ok(mut told) = self.0.lock() {
            told.push((project_id, schedule_id, users.to_vec()));
        }
    }
}

/// A world whose hooks tell changes through what is recorded.
async fn world_that_tells() -> TestResult<Option<(World, Arc<RecordedRefreshes>)>> {
    let refreshes = Arc::new(RecordedRefreshes::default());
    let relay = ScheduleRosterRefresherRelay::new();
    relay.fill(refreshes.clone());
    let world = World::with(|deps| deps.with_schedule_roster_refresher(relay)).await?;
    Ok(world.map(|world| (world, refreshes)))
}

async fn schedule(world: &World, timezone: Option<&str>) -> TestResult<Uuid> {
    let name = format!("Primary {}", Uuid::new_v4().simple());
    let schedule = json!({
        "name": name,
        "slug": name,
        "timezone": timezone,
        "currentUserIdOnRoster": world.owner,
        "nextUserIdOnRoster": world.owner,
    });
    world.insert(SCHEDULE, schedule).await
}

/// A layer as it is stored, on call when `restriction` says.
async fn stored_layer(world: &World, schedule: Uuid, restriction: Value) -> TestResult<Uuid> {
    let layer = json!({
        "onCallDutyPolicyScheduleId": schedule,
        "name": "Weekdays",
        "order": 1,
        "startsAt": "2026-01-05T00:00:00Z",
        "handOffTime": "2026-01-12T00:00:00Z",
        "rotation": rotation("Week", 1),
        "restrictionTimes": restriction,
    });
    world.insert(LAYER, layer).await
}

async fn stored_person(
    world: &World,
    schedule: Uuid,
    layer: Uuid,
    user: Uuid,
    order: i32,
) -> TestResult<Uuid> {
    let person = json!({
        "onCallDutyPolicyScheduleId": schedule,
        "onCallDutyPolicyScheduleLayerId": layer,
        "userId": user,
        "order": order,
    });
    world.insert(PERSON, person).await
}

fn new_layer(schedule: Uuid, more: Value) -> Value {
    let mut layer = json!({
        "onCallDutyPolicyScheduleId": schedule,
        "name": "Weekdays",
        "startsAt": "2026-01-05T00:00:00Z",
        "handOffTime": "2026-01-12T00:00:00Z",
    });
    if let (Some(layer), Value::Object(more)) = (layer.as_object_mut(), more) {
        layer.extend(more);
    }
    layer
}

fn rotation(interval: &str, count: i64) -> Value {
    json!({
        "_type": "Recurring",
        "value": {
            "intervalType": interval,
            "intervalCount": {"_type": "PositiveNumber", "value": count},
        },
    })
}

fn around_the_clock() -> Value {
    json!({
        "_type": "RestrictionTimes",
        "value": {
            "restrictionType": "None",
            "dayRestrictionTimes": null,
            "weeklyRestrictionTimes": [],
        },
    })
}

fn weekly(windows: &[Value]) -> Value {
    json!({
        "_type": "RestrictionTimes",
        "value": {
            "restrictionType": "Weekly",
            "dayRestrictionTimes": null,
            "weeklyRestrictionTimes": windows,
        },
    })
}

fn window(start_day: Value, start: &str, end_day: Value, end: &str) -> Value {
    let at = |time: &str| json!({"_type": "DateTime", "value": time});
    json!({"startDay": start_day, "startTime": at(start), "endDay": end_day, "endTime": at(end)})
}

/// What is left on a schedule for the worker that tells changes, and its calendars' version.
async fn due(world: &World, schedule: Uuid) -> TestResult<(Option<DateTime<Utc>>, i32)> {
    let due = sqlx::query_as(
        r#"SELECT "rosterRefreshDueAt", COALESCE("shiftConfigVersion", 0)
           FROM "OnCallDutyPolicySchedule" WHERE "_id" = $1"#,
    )
    .bind(schedule)
    .fetch_one(&world.pool)
    .await?;
    Ok(due)
}

/// The people the schedule says are on call, now and next: `stored_schedule` names the owner,
/// which only the engine that tells a change may write over.
async fn roster(world: &World, schedule: Uuid) -> TestResult<[Value; 2]> {
    let row = world.row(SCHEDULE, schedule).await?;
    Ok(["currentUserIdOnRoster", "nextUserIdOnRoster"].map(|column| row[column].clone()))
}

#[tokio::test]
async fn a_new_layer_is_on_call_on_the_days_its_windows_name_in_its_schedules_zone() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let new_york = schedule(&world, Some("America/New_York")).await?;
    let create = async |restriction: Value| {
        let layer = new_layer(new_york, json!({"restrictionTimes": restriction}));
        world.create(LAYER, layer, &world.as_owner()).await
    };
    // Friday 20:00 to Monday 08:00, over the end of the week, and Sunday 23:30, which is a
    // Monday in UTC.
    let over_the_weekend = window(
        json!("Friday"),
        "2026-01-10T01:00:00.000Z",
        json!("Monday"),
        "2026-01-12T13:00:00.000Z",
    );
    let from_sunday_night = window(
        json!("Sunday"),
        "2026-01-05T04:30:00.000Z",
        json!("Monday"),
        "2026-01-05T13:00:00.000Z",
    );
    let windows = weekly(&[over_the_weekend, from_sunday_night.clone()]);
    let layer = create(windows.clone()).await?;
    assert_eq!(world.row(LAYER, layer).await?["restrictionTimes"], windows);

    // A day left out is the day of its time there.
    let without_days = weekly(&[window(
        Value::Null,
        "2026-01-05T04:30:00.000Z",
        Value::Null,
        "2026-01-05T13:00:00.000Z",
    )]);
    let layer = create(without_days).await?;
    assert_eq!(
        world.row(LAYER, layer).await?["restrictionTimes"],
        weekly(&[from_sunday_night])
    );

    // The Monday it would be in UTC is refused, and nothing is stored.
    let from_monday = weekly(&[window(
        json!("Monday"),
        "2026-01-05T04:30:00.000Z",
        json!("Monday"),
        "2026-01-05T13:00:00.000Z",
    )]);
    assert_eq!(
        refusal(create(from_monday).await),
        "restrictionTimes.value.weeklyRestrictionTimes[0].startTime is 2026-01-05T04:30:00.000Z, a Sunday in America/New_York, the schedule's time zone, but its startDay is Monday. A window is on call on the days it names: date its startTime on a Monday, such as 2026-01-06T04:30:00.000Z, or set its startDay to Sunday."
    );
    let layers: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "OnCallDutyPolicyScheduleLayer""#)
        .fetch_one(&world.pool)
        .await?;
    assert_eq!(layers, 2);
    Ok(())
}

#[tokio::test]
async fn a_new_layer_that_says_nothing_hands_off_weekly_around_the_clock() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let schedule = schedule(&world, None).await?;
    for said in [
        json!({}),
        json!({"rotation": null, "restrictionTimes": null}),
        json!({"rotation": "", "restrictionTimes": ""}),
    ] {
        let layer = new_layer(schedule, said);
        let layer = world.create(LAYER, layer, &world.as_owner()).await?;
        let layer = world.row(LAYER, layer).await?;
        assert_eq!(layer["rotation"], rotation("Week", 1));
        assert_eq!(layer["restrictionTimes"], around_the_clock());
    }
    Ok(())
}

/// A turn lasts ten years at most. A layer that holds a longer one from before can still be
/// changed, and sends its rotation with every change.
#[tokio::test]
async fn a_turn_longer_than_ten_years_is_refused_and_a_layer_that_has_one_stays_editable(
) -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let owner = world.as_owner();
    let schedule = schedule(&world, None).await?;
    let too_long = |count: i64| {
        format!("rotation.value.intervalCount is {count}. With intervalType Hour, set it to 87600 or less: a turn lasts 10 years at most.")
    };
    for count in [87_601, 2_147_483_647, i64::MAX] {
        let layer = new_layer(schedule, json!({"rotation": rotation("Hour", count)}));
        let made = world.create(LAYER, layer, &owner).await;
        assert_eq!(refusal(made), too_long(count));
    }

    let ten_years = json!({"rotation": rotation("Hour", 87_600)});
    let layer = new_layer(schedule, ten_years);
    let from_now_on = world.create(LAYER, layer, &owner).await?;
    let from_before = stored_layer(&world, schedule, around_the_clock()).await?;
    let longer = sqlx::types::Json(rotation("Hour", 100_000));
    sqlx::query(r#"UPDATE "OnCallDutyPolicyScheduleLayer" SET "rotation" = $2 WHERE "_id" = $1"#)
        .bind(from_before)
        .bind(longer)
        .execute(&world.pool)
        .await?;

    let save = async |layers: &[Uuid], count: i64| {
        let data = json!({"name": "Renamed", "rotation": rotation("Hour", count)});
        world.update(LAYER, layers, data, &owner).await
    };
    assert_eq!(save(&[from_before], 100_000).await?, 1);
    for (layers, count) in [
        (&[from_before][..], 100_001),
        (&[from_now_on], 100_000),
        (&[from_before, from_now_on], 100_000),
    ] {
        assert_eq!(refusal(save(layers, count).await), too_long(count));
    }
    let layers = [from_before, from_now_on];
    assert_eq!(
        world.stored(LAYER, "rotation", &layers).await?,
        [rotation("Hour", 100_000), rotation("Hour", 87_600)]
    );
    assert_eq!(
        world.stored(LAYER, "name", &layers).await?,
        ["Renamed", "Weekdays"]
    );
    Ok(())
}

/// A layer has at most 200 windows of the week, and a schedule at most 100 layers: whoever asks who
/// is on call reads them all. A layer that holds more from before can still be changed.
#[tokio::test]
async fn a_layer_has_at_most_200_windows_and_a_schedule_at_most_100_layers() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let owner = world.as_owner();
    let on_call = schedule(&world, None).await?;
    let windows = |count: usize| {
        let (monday, nine, five) = (
            json!("Monday"),
            "2026-01-05T09:00:00.000Z",
            "2026-01-05T17:00:00.000Z",
        );
        weekly(&vec![window(monday.clone(), nine, monday, five); count])
    };
    let too_many = |count: usize| {
        format!("restrictionTimes.value.weeklyRestrictionTimes can have at most 200 windows, and this one has {count}. Join windows that follow each other, or take some out.")
    };
    let create = async |schedule: Uuid, restriction: Value| {
        let layer = new_layer(schedule, json!({"restrictionTimes": restriction}));
        world.create(LAYER, layer, &owner).await
    };
    assert_eq!(refusal(create(on_call, windows(201)).await), too_many(201));
    let from_now_on = create(on_call, windows(200)).await?;
    let from_before = stored_layer(&world, on_call, windows(300)).await?;
    let save = async |layer: Uuid, count: usize| {
        let data = json!({"name": "Renamed", "restrictionTimes": windows(count)});
        world.update(LAYER, &[layer], data, &owner).await
    };
    assert_eq!(save(from_before, 300).await?, 1);
    assert_eq!(refusal(save(from_before, 301).await), too_many(301));
    assert_eq!(refusal(save(from_now_on, 201).await), too_many(201));

    for _ in 2..99 {
        stored_layer(&world, on_call, around_the_clock()).await?;
    }
    let last = create(on_call, around_the_clock()).await?;
    assert_eq!(
        refusal(create(on_call, around_the_clock()).await),
        "A schedule can have at most 100 layers. Delete one it no longer needs, or make another schedule."
    );
    let another = schedule(&world, None).await?;
    create(another, around_the_clock()).await?;
    world.delete(LAYER, &[last], &owner).await?;
    create(on_call, around_the_clock()).await?;
    Ok(())
}

/// One value is written to every layer, and each is on call by its own schedule's clock.
#[tokio::test]
async fn an_update_of_several_layers_is_read_on_each_schedules_clock() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let mut layers = Vec::new();
    for zone in ["America/New_York", "Europe/London"] {
        let schedule = schedule(&world, Some(zone)).await?;
        layers.push(stored_layer(&world, schedule, around_the_clock()).await?);
    }
    let update = async |windows: &[Value]| {
        let data = json!({"restrictionTimes": weekly(windows)});
        world.update(LAYER, &layers, data, &world.as_owner()).await
    };
    let without_days = |start: &str, end: &str| window(Value::Null, start, Value::Null, end);

    // 14:00 to 22:00 in UTC is on one Monday in both.
    update(&[without_days(
        "2026-01-05T14:00:00.000Z",
        "2026-01-05T22:00:00.000Z",
    )])
    .await?;
    let on_monday = weekly(&[window(
        json!("Monday"),
        "2026-01-05T14:00:00.000Z",
        json!("Monday"),
        "2026-01-05T22:00:00.000Z",
    )]);
    let stored = async || world.stored(LAYER, "restrictionTimes", &layers).await;
    assert_eq!(stored().await?, [on_monday.clone(), on_monday.clone()]);

    // 02:00 in UTC is a Sunday in one and a Monday in the other: left out, the day is not
    // guessed, and named, it is right for one of them.
    assert_eq!(
        refusal(update(&[without_days("2026-01-05T02:00:00.000Z", "2026-01-05T14:00:00.000Z")]).await),
        "This update writes layers of schedules in different time zones, where a day a window leaves out reads otherwise. Name each window's startDay and endDay."
    );
    let from_sunday = window(
        json!("Sunday"),
        "2026-01-05T02:00:00.000Z",
        json!("Monday"),
        "2026-01-05T14:00:00.000Z",
    );
    let refused = refusal(update(&[from_sunday]).await);
    assert!(
        refused.contains(
            "a Monday in Europe/London, the schedule's time zone, but its startDay is Sunday"
        ),
        "{refused}"
    );
    assert_eq!(stored().await?, [on_monday.clone(), on_monday]);
    Ok(())
}

/// The Dashboard's Save Layer sends every window, changed or not. One a layer holds already is
/// kept, though its days and its times read apart: another layer does not hold it.
#[tokio::test]
async fn a_window_is_kept_only_by_the_layer_that_holds_it() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let schedule = schedule(&world, Some("UTC")).await?;
    let read_apart = weekly(&[window(
        json!("Monday"),
        "2026-01-07T09:00:00.000Z",
        json!("Monday"),
        "2026-01-07T17:00:00.000Z",
    )]);
    let holds_it = stored_layer(&world, schedule, read_apart.clone()).await?;
    let does_not = stored_layer(&world, schedule, around_the_clock()).await?;
    let data = json!({"name": "Renamed", "restrictionTimes": read_apart});
    let owner = world.as_owner();
    world
        .update(LAYER, &[holds_it], data.clone(), &owner)
        .await?;

    let refused = refusal(
        world
            .update(LAYER, &[holds_it, does_not], data, &owner)
            .await,
    );
    assert!(
        refused.contains("startTime is 2026-01-07T09:00:00.000Z, a Wednesday in UTC"),
        "{refused}"
    );
    assert_eq!(
        world.stored(LAYER, "name", &[holds_it, does_not]).await?,
        ["Renamed", "Weekdays"]
    );
    Ok(())
}

/// An old client writes the type under the misspelled key it always had, beside the one it read:
/// what is meant is the one that is not what the layers hold.
#[tokio::test]
async fn of_two_spellings_the_one_the_layers_do_not_hold_is_meant() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let schedule = schedule(&world, Some("UTC")).await?;
    let windows = [window(
        json!("Monday"),
        "2026-01-05T09:00:00.000Z",
        json!("Monday"),
        "2026-01-05T17:00:00.000Z",
    )];
    let layer = stored_layer(&world, schedule, weekly(&windows)).await?;
    let mut said = weekly(&windows);
    said["value"]["restictionType"] = json!("None");
    let data = json!({"restrictionTimes": said});
    world
        .update(LAYER, &[layer], data, &world.as_owner())
        .await?;
    // The windows stay with it, for the day they are wanted again.
    let mut meant = weekly(&windows);
    meant["value"]["restrictionType"] = json!("None");
    assert_eq!(world.row(LAYER, layer).await?["restrictionTimes"], meant);
    Ok(())
}

#[tokio::test]
async fn a_change_made_in_the_dashboard_is_told_at_once_and_the_roster_left_to_who_tells_it(
) -> TestResult {
    let (world, refreshes) = ou_testkit::or_skip!(world_that_tells().await?);
    let bo = world.add_member("bo").await?;
    let primary = schedule(&world, Some("UTC")).await?;
    let project = world.project;
    let feed = oncall_schedule_calendar_cache_key(&primary.to_string());
    let bos_feed = oncall_user_calendar_cache_key(&project.to_string(), &bo.to_string());
    for key in [&feed, &bos_feed] {
        world
            .cache
            .set(key, "BEGIN:VCALENDAR".to_string(), Duration::from_secs(300))
            .await?;
    }

    // OneUptime's own writes are told as a person's are.
    for props in [world.as_owner(), InteractionProps::root()] {
        let layer = new_layer(primary, json!({"projectId": project}));
        let layer = world.create(LAYER, layer, &props).await?;
        assert_eq!(refreshes.take(), [(project, primary, vec![])]);
        let person = json!({
            "projectId": project,
            "onCallDutyPolicyScheduleId": primary,
            "onCallDutyPolicyScheduleLayerId": layer,
            "userId": bo,
        });
        world.create(PERSON, person, &props).await?;
        assert_eq!(refreshes.take(), [(project, primary, vec![bo])]);
        let data = json!({"rotation": rotation("Day", 2)});
        world.update(LAYER, &[layer], data, &props).await?;
        assert_eq!(refreshes.take(), [(project, primary, vec![])]);
    }
    assert_eq!(world.cache.get(&feed).await?, None);
    assert_eq!(world.cache.get(&bos_feed).await?, None);
    // Written here, the roster would hide the change from the engine, and nobody would be told.
    assert_eq!(
        roster(&world, primary).await?,
        [json!(world.owner), json!(world.owner)]
    );
    assert_eq!(due(&world, primary).await?.0, None);
    Ok(())
}

/// A script fixes a schedule in several writes: its people are told once it is done.
#[tokio::test]
async fn a_change_made_through_the_api_is_held_until_the_layers_are_quiet() -> TestResult {
    let (world, refreshes) = ou_testkit::or_skip!(world_that_tells().await?);
    let primary = schedule(&world, Some("UTC")).await?;
    let before = Utc::now();
    let api_key = world.as_api_key();
    let layer = world
        .create(LAYER, new_layer(primary, json!({})), &api_key)
        .await?;
    let (held_until, version) = due(&world, primary).await?;
    let held_for = (held_until.ok_or("the change is not held")? - before).num_seconds();
    assert!((29..=60).contains(&held_for), "held for {held_for} s");
    assert_eq!((version, refreshes.take()), (0, vec![]));

    // Each further write pushes it on.
    let data = json!({"name": "Nights"});
    world.update(LAYER, &[layer], data, &api_key).await?;
    assert!(due(&world, primary).await?.0 > held_until);
    world.delete(LAYER, &[layer], &api_key).await?;
    assert_eq!(refreshes.take(), []);
    Ok(())
}

/// Until the server hands these hooks the engine, a change is due at once for the worker that
/// tells the changes made through the API.
#[tokio::test]
async fn a_change_no_engine_is_there_to_tell_is_due_for_the_worker_at_once() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let primary = schedule(&world, Some("UTC")).await?;
    let feed = oncall_schedule_calendar_cache_key(&primary.to_string());
    let kept = "BEGIN:VCALENDAR".to_string();
    world
        .cache
        .set(&feed, kept, Duration::from_secs(300))
        .await?;
    let owner = world.as_owner();
    world
        .create(LAYER, new_layer(primary, json!({})), &owner)
        .await?;
    let (told_from, version) = due(&world, primary).await?;
    assert!(told_from.is_some_and(|told_from| told_from <= Utc::now()));
    assert_eq!(version, 1);
    assert_eq!(world.cache.get(&feed).await?, None);
    assert_eq!(
        roster(&world, primary).await?,
        [json!(world.owner), json!(world.owner)]
    );
    Ok(())
}

/// An update of several schedules' layers tells each of them once, and only them.
#[tokio::test]
async fn an_update_of_several_schedules_tells_each_of_them_once() -> TestResult {
    let (world, refreshes) = ou_testkit::or_skip!(world_that_tells().await?);
    let bo = world.add_member("bo").await?;
    let mut schedules = Vec::new();
    let mut people = Vec::new();
    for _ in 0..3 {
        let schedule = schedule(&world, None).await?;
        let layer = stored_layer(&world, schedule, around_the_clock()).await?;
        people.push(stored_person(&world, schedule, layer, bo, 1).await?);
        people.push(stored_person(&world, schedule, layer, world.owner, 2).await?);
        schedules.push(schedule);
    }
    let mut both = vec![bo, world.owner];
    both.sort_unstable();
    let data = json!({"createdByUserId": world.owner});
    world
        .update(PERSON, &people[..4], data, &InteractionProps::root())
        .await?;
    let mut told = refreshes.take();
    told.sort_unstable();
    let mut expected: Vec<Told> = schedules[..2]
        .iter()
        .map(|schedule| (world.project, *schedule, both.clone()))
        .collect();
    expected.sort_unstable();
    assert_eq!(told, expected);
    Ok(())
}

/// The job that hands schedules over finds the schedule due as soon as the database answers again,
/// and tells the change; its calendars are drawn again.
#[tokio::test]
async fn a_change_whose_schedule_cannot_be_read_is_left_to_the_job_that_hands_over() -> TestResult {
    let (world, refreshes) = ou_testkit::or_skip!(world_that_tells().await?);
    let [changed, other] = [schedule(&world, None).await?, schedule(&world, None).await?];
    let layer = stored_layer(&world, changed, around_the_clock()).await?;
    let person = stored_person(&world, changed, layer, world.owner, 1).await?;
    let rename = async |from: &str, to: &str| {
        let sql = format!(r#"ALTER TABLE "{from}" RENAME TO "{to}""#);
        sqlx::query(AssertSqlSafe(sql)).execute(&world.pool).await
    };
    rename(LAYER, "Away").await?;
    let data = json!({"createdByUserId": world.owner});
    world
        .update(PERSON, &[person], data, &InteractionProps::root())
        .await?;
    rename("Away", LAYER).await?;
    assert_eq!(refreshes.take(), []);

    let hands_over_at = async |schedule: Uuid| -> TestResult<Option<DateTime<Utc>>> {
        let at = sqlx::query_scalar(
            r#"SELECT "rosterHandoffAt" FROM "OnCallDutyPolicySchedule" WHERE "_id" = $1"#,
        );
        Ok(at.bind(schedule).fetch_one(&world.pool).await?)
    };
    let left_due = tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            if let Some(at) = hands_over_at(changed).await? {
                return TestResult::Ok(at);
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    });
    assert!(left_due.await?? <= Utc::now());
    assert_eq!(due(&world, changed).await?, (None, 1));
    assert_eq!(hands_over_at(other).await?, None);
    Ok(())
}

/// Dragged to another place in the list, a layer or a person changes who is on call.
#[tokio::test]
async fn moving_a_layer_or_a_person_in_its_list_is_told() -> TestResult {
    let (world, refreshes) = ou_testkit::or_skip!(world_that_tells().await?);
    let owner = world.as_owner();
    let bo = world.add_member("bo").await?;
    let primary = schedule(&world, None).await?;
    let mut layers = Vec::new();
    for _ in 0..2 {
        let layer = new_layer(primary, json!({}));
        layers.push(world.create(LAYER, layer, &owner).await?);
    }
    let first = stored_person(&world, primary, layers[0], world.owner, 1).await?;
    let second = stored_person(&world, primary, layers[0], bo, 2).await?;
    refreshes.take();

    world
        .move_in_list(LAYER, layers[1], layers[0], &owner)
        .await?;
    assert_eq!(world.stored(LAYER, "order", &layers).await?, [2, 1]);
    assert_eq!(refreshes.take(), [(world.project, primary, vec![])]);

    world.move_in_list(PERSON, second, first, &owner).await?;
    assert_eq!(
        world.stored(PERSON, "order", &[first, second]).await?,
        [2, 1]
    );
    let mut both = vec![bo, world.owner];
    both.sort_unstable();
    assert_eq!(refreshes.take(), [(world.project, primary, both)]);

    // Through the API it is held, as any other change is.
    let api_key = world.as_api_key();
    world.move_in_list(PERSON, first, second, &api_key).await?;
    assert_eq!(refreshes.take(), []);
    assert!(due(&world, primary).await?.0.is_some());
    Ok(())
}

#[tokio::test]
async fn a_layer_or_a_person_removed_is_told_once_it_is_gone() -> TestResult {
    let (world, refreshes) = ou_testkit::or_skip!(world_that_tells().await?);
    let owner = world.as_owner();
    let bo = world.add_member("bo").await?;
    let primary = schedule(&world, None).await?;
    let mut layers = Vec::new();
    let mut people = Vec::new();
    for _ in 0..3 {
        let layer = stored_layer(&world, primary, around_the_clock()).await?;
        people.push(stored_person(&world, primary, layer, bo, 1).await?);
        layers.push(layer);
    }
    assert_eq!(
        refusal(world.delete(LAYER, &layers[..2], &owner).await),
        "Delete one schedule layer at a time."
    );
    assert_eq!(
        refusal(world.delete(PERSON, &people[..2], &owner).await),
        "Remove one person from a schedule layer at a time."
    );
    assert_eq!(refreshes.take(), []);

    // Who is taken off is told, though the schedule names them no more: a layer takes its
    // people with it.
    world.delete(PERSON, &people[..1], &owner).await?;
    assert_eq!(refreshes.take(), [(world.project, primary, vec![bo])]);
    world.delete(LAYER, &layers[..1], &owner).await?;
    assert_eq!(refreshes.take(), [(world.project, primary, vec![])]);
    world.delete(LAYER, &layers[1..2], &owner).await?;
    assert_eq!(refreshes.take(), [(world.project, primary, vec![bo])]);
    // There is nothing to tell of a layer that was gone already.
    world.delete(LAYER, &layers[..1], &owner).await?;
    assert_eq!(refreshes.take(), []);

    // OneUptime's own deletes - a schedule deleted, a person who left - tell what they do
    // themselves.
    let root = InteractionProps::root();
    world.delete(PERSON, &people[2..], &root).await?;
    world.delete(LAYER, &layers[2..], &root).await?;
    assert_eq!(refreshes.take(), []);
    Ok(())
}
