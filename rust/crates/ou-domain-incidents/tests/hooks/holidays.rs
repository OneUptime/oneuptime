//! `HolidayService`: the days of a holiday that is typed in, as they are written and as they are
//! kept, and the schedules that are told when they change.

use crate::common::{
    database, member, member_with, row, service_with, TestResult, PROJECT, USER_A, USER_B,
};
use ou_db_pg::metadata::find_table;
use ou_db_pg::{
    DbError, DeleteBy, InteractionProps, PermissionScope, PgService, UpdateBy, UserPermission,
};
use ou_domain_incidents::hooks::IncidentsHookDeps;
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

const WRITTEN_IN_ANOTHER_FORM: &str = "Write a holiday's days as YYYY-MM-DD, such as 2026-12-25.";
const ENDS_BEFORE_IT_STARTS: &str = "A holiday's last day cannot be before its first day.";

/// A holiday calendar with a schedule that is off on it, whose holidays the project's owner types
/// in.
struct Calendar {
    pool: PgPool,
    service: PgService,
    id: Uuid,
    schedule: Uuid,
}

impl Calendar {
    async fn new(pool: &PgPool) -> Result<Self, Box<dyn std::error::Error>> {
        let (id, schedule) = (Uuid::new_v4(), Uuid::new_v4());
        for sql in [
            format!(
                r#"INSERT INTO "HolidayCalendar" ("_id", "projectId", "name", "version")
                   VALUES ('{id}', '{PROJECT}', 'Company holidays', 1)"#
            ),
            format!(
                r#"INSERT INTO "OnCallDutyPolicySchedule"
                       ("_id", "projectId", "name", "slug", "timezone", "version")
                   VALUES ('{schedule}', '{PROJECT}', 'Primary', 'primary', 'UTC', 1)"#
            ),
            format!(
                r#"INSERT INTO "OnCallDutyPolicyScheduleLayer"
                       ("projectId", "onCallDutyPolicyScheduleId", "holidayCalendarId", "name",
                        "order", "startsAt", "handOffTime", "rotation", "version")
                   VALUES ('{PROJECT}', '{schedule}', '{id}', 'Layer', 1, now(), now(),
                       '{{"_type": "Recurring", "value": {{"intervalType": "Day",
                          "intervalCount": {{"_type": "PositiveNumber", "value": 1}}}}}}', 1)"#
            ),
        ] {
            sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
                .execute(pool)
                .await?;
        }
        Ok(Self {
            pool: pool.clone(),
            service: service_with(
                pool,
                &IncidentsHookDeps::default().with_postgres(pool.clone()),
            )?,
            id,
            schedule,
        })
    }

    /// Adds a holiday with these days: its id, or the refusal.
    async fn add(&self, mut days: Value) -> Result<Uuid, DbError> {
        let table =
            find_table("Holiday").ok_or_else(|| DbError::Database("no such table".to_string()))?;
        days["projectId"] = json!(PROJECT);
        days["holidayCalendarId"] = json!(self.id);
        days["name"] = json!("Winter break");
        let added = self
            .service
            .create(table, row(days), &member(USER_A), Vec::new())
            .await?;
        let id = added.record["_id"].as_str().unwrap_or_default();
        Uuid::parse_str(id).map_err(|error| DbError::Database(error.to_string()))
    }

    /// Changes the holidays `query` finds in one update: how many it changed, or the refusal.
    async fn change(&self, query: Value, data: Value) -> Result<u64, DbError> {
        let table =
            find_table("Holiday").ok_or_else(|| DbError::Database("no such table".to_string()))?;
        let update = UpdateBy::new(row(query), row(data), member(USER_A));
        self.service.update_by(table, update).await
    }

    /// The first and the last day of a holiday, as they are kept.
    async fn days(&self, id: Uuid) -> Result<(String, String), sqlx::Error> {
        sqlx::query_as(r#"SELECT "startsOn", "endsOn" FROM "Holiday" WHERE "_id" = $1"#)
            .bind(id)
            .fetch_one(&self.pool)
            .await
    }

    /// Whether the schedule is to be worked out again, asked for the first time since.
    async fn is_told(&self) -> Result<bool, sqlx::Error> {
        let told = sqlx::query(
            r#"UPDATE "OnCallDutyPolicySchedule" SET "rosterRefreshDueAt" = NULL
               WHERE "_id" = $1 AND "rosterRefreshDueAt" IS NOT NULL"#,
        );
        let told = told.bind(self.schedule).execute(&self.pool).await?;
        Ok(told.rows_affected() == 1)
    }
}

fn refused<T>(message: &str) -> Result<T, DbError> {
    Err(DbError::BadData(message.to_string()))
}

fn from_to(first: &str, last: &str) -> (String, String) {
    (first.to_string(), last.to_string())
}

/// "Empty: it is one day", says the form under Final day, for a new holiday and for one that was
/// longer.
#[tokio::test]
async fn a_holiday_whose_last_day_is_emptied_is_one_day() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(database().await?);
    let calendar = Calendar::new(&pool).await?;
    for emptied in [json!(""), json!("  "), json!(null)] {
        let id = calendar
            .add(json!({ "startsOn": "2026-12-24", "endsOn": emptied }))
            .await?;
        let one_day = from_to("2026-12-24", "2026-12-24");
        assert_eq!(calendar.days(id).await?, one_day, "{emptied}");

        // The day it starts on, as it is stored.
        let of = json!({ "_id": id });
        let longer = json!({ "endsOn": "2026-12-26" });
        assert_eq!(calendar.change(of.clone(), longer.clone()).await?, 1);
        let three_days = from_to("2026-12-24", "2026-12-26");
        assert_eq!(calendar.days(id).await?, three_days);
        calendar.is_told().await?;
        let shorter = json!({ "endsOn": emptied });
        assert_eq!(calendar.change(of.clone(), shorter).await?, 1, "{emptied}");
        assert_eq!(calendar.days(id).await?, one_day, "{emptied}");
        assert!(calendar.is_told().await?, "{emptied}");

        // And as the same update writes it.
        assert_eq!(calendar.change(of.clone(), longer).await?, 1);
        calendar.is_told().await?;
        let moved = json!({ "name": "Closed", "startsOn": " 2026-12-31 ", "endsOn": emptied });
        assert_eq!(calendar.change(of, moved).await?, 1, "{emptied}");
        let another_day = from_to("2026-12-31", "2026-12-31");
        assert_eq!(calendar.days(id).await?, another_day, "{emptied}");
        assert!(calendar.is_told().await?, "{emptied}");
    }
    let id = calendar.add(json!({ "startsOn": "2027-01-01" })).await?;
    let one_day = from_to("2027-01-01", "2027-01-01");
    assert_eq!(calendar.days(id).await?, one_day);
    Ok(())
}

/// One update writes one day: it empties the last day of several holidays only where they start on
/// the same.
#[tokio::test]
async fn one_update_makes_holidays_one_day_only_where_they_start_together() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(database().await?);
    let calendar = Calendar::new(&pool).await?;
    let mut holidays = Vec::new();
    for _ in 0..2 {
        let one_day = json!({ "startsOn": "2026-12-24" });
        holidays.push(calendar.add(one_day).await?);
    }
    let all = json!({ "holidayCalendarId": calendar.id });
    for emptied in [json!(""), json!(null)] {
        for (id, last) in holidays.iter().zip(["2026-12-25", "2026-12-28"]) {
            let longer = json!({ "endsOn": last });
            calendar.change(json!({ "_id": id }), longer).await?;
        }
        let changed = calendar
            .change(all.clone(), json!({ "endsOn": emptied }))
            .await?;
        assert_eq!(changed, 2, "{emptied}");
        for id in &holidays {
            let days = calendar.days(*id).await?;
            assert_eq!(days, from_to("2026-12-24", "2026-12-24"), "{emptied}");
        }
    }

    let days = json!({ "startsOn": "2027-01-01", "endsOn": "2027-01-03" });
    let later = calendar.add(days).await?;
    calendar.is_told().await?;
    for emptied in [json!(""), json!(null)] {
        assert_eq!(
            calendar
                .change(all.clone(), json!({ "endsOn": emptied }))
                .await,
            refused(
                "Write each holiday's last day on its own: these holidays start on different days."
            ),
            "{emptied}"
        );
    }
    let unchanged = from_to("2027-01-01", "2027-01-03");
    assert_eq!(calendar.days(later).await?, unchanged);
    assert!(!calendar.is_told().await?);

    // A first day in the same update is that of each.
    let together = json!({ "startsOn": "2027-02-01", "endsOn": null });
    assert_eq!(calendar.change(all, together).await?, 3);
    let moved = from_to("2027-02-01", "2027-02-01");
    assert_eq!(calendar.days(later).await?, moved);
    Ok(())
}

/// The days of a holiday are kept trimmed, and only as they are written everywhere: four digits of
/// the year, two of the month and two of the day.
#[tokio::test]
async fn a_holiday_s_days_are_written_with_all_their_digits() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(database().await?);
    let calendar = Calendar::new(&pool).await?;
    let id = calendar
        .add(json!({ "startsOn": " 2026-12-24\n", "endsOn": "\t2026-12-26 " }))
        .await?;
    let of = json!({ "_id": id });
    assert_eq!(
        calendar.days(id).await?,
        from_to("2026-12-24", "2026-12-26")
    );
    let trimmed = json!({ "startsOn": " 2026-12-23", "endsOn": "2026-12-27 " });
    assert_eq!(calendar.change(of.clone(), trimmed).await?, 1);
    let kept = from_to("2026-12-23", "2026-12-27");
    assert_eq!(calendar.days(id).await?, kept);

    for other in [
        json!("26-12-24"),
        json!("2026-12-5"),
        json!("2026-1-05"),
        json!("+2026-1-05"),
        json!("02026-12-25"),
        json!("25.12.2026"),
        json!("2026/12/25"),
        json!("2026-12-25T00:00:00Z"),
        json!("2026-02-30"),
        json!("tomorrow"),
        json!(20261225),
        json!(true),
    ] {
        for data in [
            json!({ "startsOn": other, "endsOn": "2026-12-27" }),
            json!({ "startsOn": "2026-12-23", "endsOn": other }),
        ] {
            assert_eq!(
                calendar.change(of.clone(), data.clone()).await,
                refused(WRITTEN_IN_ANOTHER_FORM),
                "{data}"
            );
            let added = calendar.add(data.clone()).await;
            assert_eq!(added, refused(WRITTEN_IN_ANOTHER_FORM), "{data}");
        }
    }
    // A holiday has a first day.
    for emptied in [json!(""), json!(null)] {
        let without = json!({ "startsOn": emptied });
        assert_eq!(
            calendar.change(of.clone(), without).await,
            refused(WRITTEN_IN_ANOTHER_FORM),
            "{emptied}"
        );
    }

    // Each update leaves a holiday whose days are in order, and at most a year of them.
    let too_long = "A holiday can last at most 366\u{a0}days.";
    for (data, problem) in [
        (json!({ "endsOn": "2026-12-22" }), ENDS_BEFORE_IT_STARTS),
        (json!({ "startsOn": "2026-12-28" }), ENDS_BEFORE_IT_STARTS),
        (json!({ "endsOn": "2027-12-24" }), too_long),
        (json!({ "startsOn": "2025-12-26" }), too_long),
    ] {
        assert_eq!(
            calendar.change(of.clone(), data.clone()).await,
            refused(problem),
            "{data}"
        );
    }
    assert_eq!(calendar.days(id).await?, kept);
    let a_year = json!({ "endsOn": "2027-12-23" });
    assert_eq!(calendar.change(of, a_year).await?, 1);
    Ok(())
}

/// Every team's schedules can follow a holiday calendar, so changing one, or a holiday in it, takes
/// a role over the whole project, as a global user override does. Somebody whose role reaches only
/// some schedules still reads them all.
#[tokio::test]
async fn a_holiday_calendar_is_changed_only_with_a_role_over_the_whole_project() -> TestResult {
    const LABEL: &str = "77777777-7777-4777-8777-777777777777";
    let (_db, pool) = ou_testkit::or_skip!(database().await?);
    let calendar = Calendar::new(&pool).await?;
    let holiday = calendar.add(json!({ "startsOn": "2026-12-24" })).await?;
    let (calendars, holidays) = (find_table("HolidayCalendar"), find_table("Holiday"));
    let (calendars, holidays) = (calendars.ok_or("no table")?, holidays.ok_or("no table")?);
    let (new_calendar, renamed) = (json!({ "name": "Sales" }), json!({ "name": "Ours" }));
    let new_holiday = json!({
        "holidayCalendarId": calendar.id,
        "name": "Nobody works",
        "startsOn": "2027-01-01",
        "endsOn": "2027-06-30",
    });
    let longer = json!({ "endsOn": "2027-06-30" });
    let changes = [
        (calendars, calendar.id, new_calendar, renamed),
        (holidays, holiday, new_holiday, longer),
    ];
    let refusal = DbError::NotAuthorized(
        "Holiday calendars are shared by the whole project, and your permission covers only some of its on-call schedules. Someone whose permission covers every on-call schedule can add or change holiday calendars."
            .to_string(),
    );
    let service = &calendar.service;
    let by_id = |id: Uuid| row(json!({ "_id": id }));
    let allow = |permission: &str| UserPermission::allow(permission);
    let block = |permission: &str| UserPermission::block(permission);

    for rows in [
        vec![
            allow("OnCallMember").with_scope(PermissionScope::Owned),
            allow("Viewer"),
        ],
        vec![allow("OnCallMember").with_labels([LABEL]), allow("Viewer")],
        // Some schedules are kept from them by a team's block.
        vec![
            allow("OnCallMember"),
            block("CreateProjectOnCallDutyPolicySchedule").with_labels([LABEL]),
            block("EditProjectOnCallDutyPolicySchedule").with_labels([LABEL]),
            block("DeleteProjectOnCallDutyPolicySchedule").with_labels([LABEL]),
        ],
    ] {
        let props = member_with(USER_B, rows.clone());
        for (table, id, added, changed) in &changes {
            let create = service.create(table, row(added.clone()), &props, Vec::new());
            assert_eq!(
                create.await.err(),
                Some(refusal.clone()),
                "{rows:?} {added}"
            );
            let update = UpdateBy::new(by_id(*id), row(changed.clone()), props.clone());
            assert_eq!(
                service.update_by(table, update).await,
                Err(refusal.clone()),
                "{rows:?} {changed}"
            );
            let delete = DeleteBy::new(by_id(*id), props.clone());
            assert_eq!(
                service.delete_by(table, delete).await,
                Err(refusal.clone()),
                "{rows:?} {}",
                table.table_name
            );
            let read = service.count_by(table, by_id(*id), None, &props, false);
            assert_eq!(read.await?.count, 1, "{rows:?} {}", table.table_name);
        }
    }
    let one_day = from_to("2026-12-24", "2026-12-24");
    assert_eq!(calendar.days(holiday).await?, one_day);
    assert!(calendar.is_told().await?, "the holiday typed in first");
    assert!(!calendar.is_told().await?);

    // Who may change no schedule is told which permission they lack, as before.
    let viewer = member_with(USER_B, vec![allow("Viewer")]);
    let update = UpdateBy::new(by_id(holiday), row(json!({ "name": "Closed" })), viewer);
    let refused = service.update_by(holidays, update).await;
    assert!(
        matches!(&refused, Err(error) if *error != refusal),
        "{refused:?}"
    );

    // A role over the whole project changes them, also beside a narrower one; so do a server admin
    // and OneUptime itself.
    let mut admin = member_with(USER_A, Vec::new());
    admin.is_master_admin = true;
    for props in [
        member_with(
            USER_B,
            vec![
                allow("OnCallMember").with_scope(PermissionScope::Owned),
                allow("OnCallMember"),
            ],
        ),
        admin,
        InteractionProps::root(),
    ] {
        for (table, _, added, changed) in &changes {
            let mut added = added.clone();
            added["projectId"] = json!(PROJECT);
            let create = service.create(table, row(added), &props, Vec::new());
            let created = create.await?.record;
            let id = Uuid::parse_str(created["_id"].as_str().ok_or("no _id")?)?;
            let update = UpdateBy::new(by_id(id), row(changed.clone()), props.clone());
            assert_eq!(service.update_by(table, update).await?, 1);
            let delete = DeleteBy::new(by_id(id), props.clone());
            assert_eq!(service.delete_by(table, delete).await?, 1);
        }
    }
    Ok(())
}
