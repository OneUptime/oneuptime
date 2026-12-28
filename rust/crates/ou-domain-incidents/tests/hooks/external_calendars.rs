//! `ScheduledMaintenanceExternalCalendarService`: a calendar from outside the project is kept as
//! it is read, gets a colour and an interval of its own, and forgets what an old link held.

use crate::common::{database, member, row, service_with, TestResult, PROJECT, USER_A};
use ou_db_pg::metadata::find_table;
use ou_db_pg::{DbError, PgService};
use ou_domain_incidents::hooks::{IncidentsHookDeps, EXTERNAL_CALENDAR_LIMIT_MESSAGE};
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

/// Adds a calendar as the project's owner does: its id, or the refusal.
async fn add(service: &PgService, data: Value) -> Result<String, DbError> {
    let table = find_table("ScheduledMaintenanceExternalCalendar")
        .ok_or_else(|| DbError::Database("no such table".to_string()))?;
    let mut data = row(data);
    data.insert("projectId".to_string(), json!(PROJECT));
    let created = service
        .create(table, data, &member(USER_A), Vec::new())
        .await?;
    Ok(created.record["_id"]
        .as_str()
        .unwrap_or_default()
        .to_string())
}

/// What is kept of a calendar: its host, colour and interval, whether it is read at once, what
/// its last read found, and how many of its events are kept.
#[derive(Debug, PartialEq, Eq)]
struct Kept {
    host: Option<String>,
    color: String,
    interval: i32,
    is_due: bool,
    last_error: Option<String>,
    event_count: i32,
    events: i64,
}

async fn kept(pool: &PgPool, id: Uuid) -> Result<Kept, sqlx::Error> {
    let kept = sqlx::query(
        r#"SELECT "calendarHost" AS host, "color", "refreshIntervalInMinutes" AS interval,
                  COALESCE("nextReadAt" <= now(), false) AS is_due, "lastReadError" AS last_error,
                  "eventCount" AS event_count,
                  (SELECT COUNT(*) FROM "ScheduledMaintenanceExternalCalendarEvent" e
                   WHERE e."scheduledMaintenanceExternalCalendarId" = c."_id") AS events
           FROM "ScheduledMaintenanceExternalCalendar" c WHERE "_id" = $1"#,
    )
    .bind(id)
    .fetch_one(pool)
    .await?;
    Ok(Kept {
        host: kept.try_get("host")?,
        color: kept.try_get("color")?,
        interval: kept.try_get("interval")?,
        is_due: kept.try_get("is_due")?,
        last_error: kept.try_get("last_error")?,
        event_count: kept.try_get("event_count")?,
        events: kept.try_get("events")?,
    })
}

#[tokio::test]
async fn a_calendar_is_kept_as_it_is_read_and_a_new_link_forgets_the_old_one() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(database().await?);
    // As the server runs them: when a calendar is read next is written to its table.
    let service = service_with(
        &pool,
        &IncidentsHookDeps::default().with_postgres(pool.clone()),
    )?;
    let table = find_table("ScheduledMaintenanceExternalCalendar").ok_or("the table")?;
    let refused = add(
        &service,
        json!({ "name": "Holidays", "calendarUrl": "holidays.ics" }),
    )
    .await;
    assert_eq!(
        refused,
        Err(DbError::BadData("This is not a link. Copy the calendar's iCalendar (.ics) address, starting with https:// or webcal://.".to_string()))
    );

    let id = add(
        &service,
        json!({
            "name": " Holidays ",
            "calendarUrl": "webcal://Cal.example.com/holidays.ics#now",
            "refreshIntervalInMinutes": 45,
        }),
    )
    .await?;
    let id = Uuid::parse_str(&id)?;
    let first = kept(&pool, id).await?;
    assert_eq!(
        first,
        Kept {
            host: Some("cal.example.com".to_string()),
            color: "#6366f1".to_string(),
            interval: 60,
            is_due: true,
            last_error: None,
            event_count: 0,
            events: 0,
        }
    );
    // The next one gets another colour.
    let second = add(
        &service,
        json!({ "name": "Freeze", "calendarUrl": "https://cal.example.com/freeze.ics" }),
    )
    .await?;
    let second = kept(&pool, Uuid::parse_str(&second)?).await?;
    assert_eq!(second.color, "#d97706");

    // Read since, with an event and a failure.
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"UPDATE "ScheduledMaintenanceExternalCalendar"
           SET "nextReadAt" = now() + interval '1 hour', "lastReadError" = 'Timeout', "eventCount" = 1
           WHERE "_id" = '{id}';
           INSERT INTO "ScheduledMaintenanceExternalCalendarEvent"
               ("projectId", "scheduledMaintenanceExternalCalendarId", "title", "startsAt", "endsAt", "version")
           VALUES ('{PROJECT}', '{id}', 'New Year', now(), now() + interval '1 day', 1);"#
    )))
    .execute(&pool)
    .await?;
    let owner = member(USER_A);
    let edit = |data: Value| service.update_one_by_id(table, id, row(data), None, &owner);
    // A new name changes nothing of when it is read; a new interval has it read at once.
    let renamed = edit(json!({ "name": "Public holidays" })).await?;
    assert_eq!(renamed, 1);
    let same = kept(&pool, id).await?;
    assert!(!same.is_due && same.events == 1, "{same:?}");
    edit(json!({ "refreshIntervalInMinutes": 15 })).await?;
    let sooner = kept(&pool, id).await?;
    assert!(
        sooner.is_due && sooner.interval == 15 && sooner.events == 1,
        "{sooner:?}"
    );
    // A new link forgets the old one's events and its failure.
    edit(json!({ "calendarUrl": "https://other.example.com:8443/h.ics" })).await?;
    assert_eq!(
        kept(&pool, id).await?,
        Kept {
            host: Some("other.example.com:8443".to_string()),
            interval: 15,
            ..first
        }
    );

    // At most twenty.
    for number in 2..20 {
        add(
            &service,
            json!({ "name": format!("Calendar {number}"), "calendarUrl": format!("https://example.com/{number}.ics") }),
        )
        .await?;
    }
    let refused = add(
        &service,
        json!({ "name": "One too many", "calendarUrl": "https://example.com/x.ics" }),
    )
    .await;
    assert_eq!(
        refused,
        Err(DbError::BadData(
            EXTERNAL_CALENDAR_LIMIT_MESSAGE.to_string()
        ))
    );
    Ok(())
}

/// The events of an old link are forgotten once a new one is saved, but never those the new one
/// gave by then.
#[tokio::test]
async fn a_new_link_that_is_read_at_once_keeps_its_events() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(database().await?);
    let service = service_with(
        &pool,
        &IncidentsHookDeps::default().with_postgres(pool.clone()),
    )?;
    let table = find_table("ScheduledMaintenanceExternalCalendar").ok_or("the table")?;
    let id = add(
        &service,
        json!({ "name": "Holidays", "calendarUrl": "https://cal.example.com/old.ics" }),
    )
    .await?;
    let id = Uuid::parse_str(&id)?;
    // The calendar is read from the moment it is due again, before anything else happens.
    sqlx::raw_sql(
        r#"CREATE FUNCTION read_at_once() RETURNS trigger LANGUAGE plpgsql AS $fn$
           BEGIN
               INSERT INTO "ScheduledMaintenanceExternalCalendarEvent" ("projectId",
                   "scheduledMaintenanceExternalCalendarId", "title", "startsAt", "endsAt", "version")
               VALUES (NEW."projectId", NEW."_id", 'New Year', now(), now() + interval '1 day', 1);
               RETURN NEW;
           END $fn$;
           CREATE TRIGGER read_at_once AFTER UPDATE OF "nextReadAt"
               ON "ScheduledMaintenanceExternalCalendar"
               FOR EACH ROW EXECUTE FUNCTION read_at_once();"#,
    )
    .execute(&pool)
    .await?;
    let link = row(json!({ "calendarUrl": "https://cal.example.com/new.ics" }));
    service
        .update_one_by_id(table, id, link, None, &member(USER_A))
        .await?;
    assert_eq!(kept(&pool, id).await?.events, 1);
    Ok(())
}
