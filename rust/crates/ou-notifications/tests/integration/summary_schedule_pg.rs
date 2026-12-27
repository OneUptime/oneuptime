//! When a Slack or Teams summary goes out, as an administrator of the project sets it up and
//! changes it: at the time of day they pick, on their own clock, and never at a time that is past.

use chrono::{DateTime, Datelike, Duration, Timelike, Utc, Weekday};
use ou_db_pg::{
    InteractionProps, PgHookRegistry, PgRow, PgService, PgServiceConfig, SqlxPgExecutor, UpdateBy,
    UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission,
};
use ou_notifications::model_hooks::{register_model_hooks, WORKSPACE_NOTIFICATION_SUMMARY_TABLE};
use ou_schema_ir::{find_pg_table, PgTableDescriptor};
use ou_tz::Tz;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PROJECT: Uuid = Uuid::from_u128(0x11111111_1111_4111_8111_111111111111);
const PERSON: Uuid = Uuid::from_u128(0x22222222_2222_4222_8222_222222222222);
const ANOTHER_PROJECT: Uuid = Uuid::from_u128(0x33333333_3333_4333_8333_333333333333);
const TEAM: Uuid = Uuid::from_u128(0x44444444_4444_4444_8444_444444444444);
const ANOTHER_PROJECTS_TEAM: Uuid = Uuid::from_u128(0x55555555_5555_4555_8555_555555555555);

/// Mondays at 9:00 in New York, one in winter and one in summer: whenever the tests run, the clocks
/// there have changed since one of them.
const MONDAYS_AT_NINE: [&str; 2] = ["2025-01-06T14:00:00.000Z", "2025-07-07T13:00:00.000Z"];

/// A day, a week and a month, and the hour by which the clocks can make one longer.
const DAY: Duration = Duration::hours(25);
const WEEK: Duration = Duration::hours(7 * 24 + 1);
const MONTH: Duration = Duration::hours(31 * 24 + 1);

struct Project {
    pool: PgPool,
    service: PgService,
    /// An administrator whose profile says New York.
    admin: InteractionProps,
}

impl Project {
    async fn seeded(pool: PgPool) -> Result<Self, Box<dyn std::error::Error>> {
        for (project, slug, team) in [
            (PROJECT, "acme", TEAM),
            (ANOTHER_PROJECT, "globex", ANOTHER_PROJECTS_TEAM),
        ] {
            sqlx::query(
                r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, $2, $2)"#,
            )
            .bind(project)
            .bind(slug)
            .execute(&pool)
            .await?;
            sqlx::query(
                r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
                   VALUES ($1, 1, $2, $3, $3)"#,
            )
            .bind(team)
            .bind(project)
            .bind(slug)
            .execute(&pool)
            .await?;
        }
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug", "timezone")
               VALUES ($1, 1, 'Ada', 'ada@example.com', 'ada', 'America/New_York')"#,
        )
        .bind(PERSON)
        .execute(&pool)
        .await?;
        let mut hooks = PgHookRegistry::new();
        register_model_hooks(&mut hooks)?;
        let service = PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig {
                hooks,
                ..PgServiceConfig::default()
            },
        );
        let mut admin = InteractionProps::for_user(PERSON.to_string(), Some(PROJECT.to_string()));
        admin.user_global_access_permission = Some(UserGlobalAccessPermission {
            project_ids: vec![PROJECT.to_string()],
            global_permissions: vec!["CurrentUser".to_owned(), "User".to_owned()],
        });
        admin.user_tenant_access_permission.insert(
            PROJECT.to_string(),
            UserTenantAccessPermission {
                permissions: vec![UserPermission::allow("ProjectAdmin")],
                is_sso_sign_in_awaited: false,
            },
        );
        Ok(Self {
            pool,
            service,
            admin,
        })
    }

    /// Makes a summary of what `set` says and answers its ID, or the words it is refused with.
    async fn create(&self, set: Value) -> Result<Uuid, String> {
        let mut summary = row(json!({
            "name": "Incidents",
            "workspaceType": "Slack",
            "summaryType": "Incident",
            "channelNames": ["#ops"],
            "summaryItems": ["Total Count"],
        }));
        summary.extend(row(set));
        let made = self
            .service
            .create(summaries()?, summary, &self.admin, vec![])
            .await
            .map_err(|error| error.to_string())?;
        let id = made.record.get("_id").and_then(Value::as_str);
        id.and_then(|id| Uuid::parse_str(id).ok())
            .ok_or_else(|| "a create without an ID".to_string())
    }

    async fn update(&self, summary: Uuid, data: Value) -> Result<u64, String> {
        self.service
            .update_one_by_id(summaries()?, summary, row(data), None, &self.admin)
            .await
            .map_err(|error| error.to_string())
    }

    /// Pauses a summary whose next send was due three weeks ago.
    async fn pause(&self, summary: Uuid) -> Result<(), sqlx::Error> {
        sqlx::query(
            r#"UPDATE "WorkspaceNotificationSummary"
                  SET "isEnabled" = false, "nextSendAt" = now() - interval '21 days'
                WHERE "_id" = $1"#,
        )
        .bind(summary)
        .execute(&self.pool)
        .await
        .map(|_| ())
    }

    async fn next_send(&self, summary: Uuid) -> Result<DateTime<Utc>, sqlx::Error> {
        self.stored(summary, "nextSendAt").await
    }

    async fn stored<T>(&self, summary: Uuid, column: &str) -> Result<T, sqlx::Error>
    where
        T: Send + Unpin + for<'r> sqlx::Decode<'r, sqlx::Postgres> + sqlx::Type<sqlx::Postgres>,
    {
        let sql =
            format!(r#"SELECT "{column}" FROM "WorkspaceNotificationSummary" WHERE "_id" = $1"#);
        sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(summary)
            .fetch_one(&self.pool)
            .await
    }
}

fn row(data: Value) -> PgRow {
    data.as_object().cloned().unwrap_or_default()
}

fn summaries() -> Result<&'static PgTableDescriptor, String> {
    find_pg_table(WORKSPACE_NOTIFICATION_SUMMARY_TABLE)
        .ok_or_else(|| "no table of summaries".to_string())
}

/// As the Dashboard sends an interval.
fn every(interval: &str) -> Value {
    json!({ "_type": "Recurring", "value": { "intervalType": interval, "intervalCount": 1 } })
}

/// Checks that `next` is to come, no later than `within`, and answers when that is on the clocks
/// of New York.
fn to_come(next: DateTime<Utc>, within: Duration) -> Result<DateTime<Tz>, String> {
    let now = Utc::now();
    if next <= now || next > now + within {
        return Err(format!("{next} is not within {within} of {now}"));
    }
    let new_york: Tz = "America/New_York"
        .parse()
        .map_err(|_| "no New York".to_string())?;
    Ok(next.with_timezone(&new_york))
}

fn time_of(at: DateTime<Tz>) -> (u32, u32) {
    (at.hour(), at.minute())
}

#[tokio::test]
async fn a_new_summary_goes_out_at_its_time_on_the_clock_of_who_made_it() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = Project::seeded(pool).await?;
    for first in MONDAYS_AT_NINE {
        // The first one is long past: what is due since is not made up for.
        let daily = project
            .create(json!({ "sendFirstReportAt": first, "recurringInterval": every("Day") }))
            .await?;
        let next = to_come(project.next_send(daily).await?, DAY)?;
        assert_eq!(time_of(next), (9, 0), "every day since {first}");

        let weekly = project
            .create(json!({ "sendFirstReportAt": first, "recurringInterval": every("Week") }))
            .await?;
        let next = to_come(project.next_send(weekly).await?, WEEK)?;
        assert_eq!(time_of(next), (9, 0), "every week since {first}");
        assert_eq!(next.weekday(), Weekday::Mon, "every week since {first}");
        let zone: String = project.stored(weekly, "timezone").await?;
        assert_eq!(zone, "America/New_York");

        // On the clock it names itself, where it names one.
        let of_utc = project
            .create(json!({
                "sendFirstReportAt": first,
                "recurringInterval": every("Day"),
                "timezone": "UTC",
            }))
            .await?;
        let next = project.next_send(of_utc).await?;
        assert_eq!(
            Some(next.time()),
            first.parse::<DateTime<Utc>>().ok().map(|at| at.time())
        );
        let zone: String = project.stored(of_utc, "timezone").await?;
        assert_eq!(zone, "UTC");
    }

    // One that says nothing of a schedule, and one that is made paused.
    for set in [json!({}), json!({ "isEnabled": false })] {
        let summary = project.create(set.clone()).await?;
        let next = to_come(project.next_send(summary).await?, WEEK)?;
        assert_eq!(
            (next.weekday(), time_of(next)),
            (Weekday::Mon, (9, 0)),
            "{set}"
        );
        let days: i32 = project.stored(summary, "numberOfDaysOfData").await?;
        assert_eq!(days, 7);
    }
    Ok(())
}

#[tokio::test]
async fn a_changed_schedule_changes_when_a_summary_goes_out_next() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = Project::seeded(pool).await?;
    let summary = project
        .create(json!({
            "sendFirstReportAt": MONDAYS_AT_NINE[0],
            "recurringInterval": every("Day"),
        }))
        .await?;
    let at_nine = project.next_send(summary).await?;

    // What leaves the schedule as it is leaves the next one too.
    for kept in [
        json!({ "name": "Incidents of the day" }),
        json!({ "recurringInterval": every("Day"), "isEnabled": true }),
    ] {
        project.update(summary, kept.clone()).await?;
        assert_eq!(project.next_send(summary).await?, at_nine, "{kept}");
    }

    // 9:00 becomes 17:30.
    project
        .update(
            summary,
            json!({ "sendFirstReportAt": "2025-01-06T22:30:00.000Z" }),
        )
        .await?;
    let next = to_come(project.next_send(summary).await?, DAY)?;
    assert_eq!(time_of(next), (17, 30));

    // Every day becomes every month: on the 6th, as the first one.
    project
        .update(summary, json!({ "recurringInterval": every("Month") }))
        .await?;
    let next = to_come(project.next_send(summary).await?, MONTH)?;
    assert_eq!((next.day(), time_of(next)), (6, (17, 30)));

    // The same time of day in another place.
    project
        .update(
            summary,
            json!({ "recurringInterval": every("Day"), "timezone": "UTC" }),
        )
        .await?;
    let next = project.next_send(summary).await?;
    to_come(next, DAY)?;
    assert_eq!((next.hour(), next.minute()), (22, 30));

    // The one who writes when it goes out next is the job that has just sent it.
    let written = "2031-02-03T04:05:06.000Z";
    project
        .service
        .update_one_by_id(
            summaries()?,
            summary,
            row(json!({ "nextSendAt": written, "recurringInterval": every("Week") })),
            None,
            &InteractionProps::root(),
        )
        .await?;
    let next = project.next_send(summary).await?;
    assert_eq!(Some(next), written.parse::<DateTime<Utc>>().ok());
    Ok(())
}

#[tokio::test]
async fn a_summary_switched_on_again_goes_out_at_its_next_time() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = Project::seeded(pool).await?;
    let first = MONDAYS_AT_NINE[0];
    let at_nine = project
        .create(json!({ "sendFirstReportAt": first, "recurringInterval": every("Day") }))
        .await?;
    let on_mondays = project
        .create(json!({ "sendFirstReportAt": first, "recurringInterval": every("Week") }))
        .await?;
    let in_the_evening = project
        .create(json!({
            "sendFirstReportAt": "2025-01-06T22:30:00.000Z",
            "recurringInterval": every("Day"),
        }))
        .await?;

    project.pause(at_nine).await?;
    project
        .update(at_nine, json!({ "isEnabled": true }))
        .await?;
    let next = to_come(project.next_send(at_nine).await?, DAY)?;
    assert_eq!(time_of(next), (9, 0));

    // Several at once: each at its own time, and one that was on stays as it was.
    let stays = project.next_send(at_nine).await?;
    project.pause(on_mondays).await?;
    project.pause(in_the_evening).await?;
    let switched_on = UpdateBy::new(
        row(json!({ "projectId": PROJECT })),
        row(json!({ "isEnabled": true })),
        project.admin.clone(),
    );
    project.service.update_by(summaries()?, switched_on).await?;
    let next = to_come(project.next_send(on_mondays).await?, WEEK)?;
    assert_eq!((next.weekday(), time_of(next)), (Weekday::Mon, (9, 0)));
    let next = to_come(project.next_send(in_the_evening).await?, DAY)?;
    assert_eq!(time_of(next), (17, 30));
    assert_eq!(project.next_send(at_nine).await?, stays);
    Ok(())
}

#[tokio::test]
async fn a_summary_that_could_never_go_out_is_refused() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = Project::seeded(pool).await?;
    // Channels typed into one text are kept as the list they name.
    let summary = project
        .create(json!({ "channelNames": "#ops, #alerts", "numberOfDaysOfData": "30" }))
        .await?;
    let kept = async || -> Result<(Value, i32), sqlx::Error> {
        Ok((
            project.stored(summary, "channelNames").await?,
            project.stored(summary, "numberOfDaysOfData").await?,
        ))
    };
    assert_eq!(kept().await?, (json!(["#ops", "#alerts"]), 30));

    let no_channel = "The summary has no channel to post in.";
    let no_days = "Lookback Period (Days) must be a whole number of days from 1 to 365 (a year).";
    for (set, refusal) in [
        (json!({ "channelNames": [] }), no_channel),
        (json!({ "channelNames": " , " }), no_channel),
        (
            json!({ "summaryItems": [] }),
            "The summary has no items picked under What to Include.",
        ),
        (json!({ "numberOfDaysOfData": 0 }), no_days),
        (json!({ "numberOfDaysOfData": 366 }), no_days),
        (
            json!({ "timezone": "Mars/Olympus" }),
            "timezone is not a time zone. Send an IANA time zone name, such as \"Europe/Berlin\", \"America/New_York\" or \"UTC\". The summary goes out at the same time of day there all year.",
        ),
        (
            json!({ "sendFirstReportAt": "soon" }),
            "sendFirstReportAt is not a date and time. Send it as an ISO 8601 string, such as 2026-10-12T09:00:00.000Z.",
        ),
        (
            json!({ "recurringInterval": every("Fortnight") }),
            "recurringInterval is not a recurring interval. Send it as {\"_type\": \"Recurring\", \"value\": {\"intervalType\": \"Week\", \"intervalCount\": 1}}, with an interval type of Hour, Day, Week, Month or Year and a count of 1 or more.",
        ),
    ] {
        let refused = Err(refusal.to_string());
        assert_eq!(project.create(set.clone()).await, refused, "{set}");
        let refused = Err(refusal.to_string());
        assert_eq!(project.update(summary, set.clone()).await, refused, "{set}");
    }
    assert_eq!(kept().await?, (json!(["#ops", "#alerts"]), 30));
    Ok(())
}

#[tokio::test]
async fn the_teams_a_summarys_condition_names_are_the_projects_own() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = Project::seeded(pool).await?;
    let owned_by = |teams: &[Uuid]| {
        json!({ "filters": [{
            "checkOn": "Incident Owner", "conditionType": "Contains Any", "value": teams
        }] })
    };
    let refused = format!(
        "The \"Incident Owner\" condition names a person or team that is not in this project: {ANOTHER_PROJECTS_TEAM}. Pick people and teams of the project."
    );
    assert_eq!(
        project.create(owned_by(&[ANOTHER_PROJECTS_TEAM])).await,
        Err(refused.clone())
    );
    let summary = project.create(owned_by(&[TEAM])).await?;
    assert_eq!(
        project
            .update(summary, owned_by(&[TEAM, ANOTHER_PROJECTS_TEAM]))
            .await,
        Err(refused)
    );

    // One that a summary named before stays, whatever became of it since.
    sqlx::query(r#"UPDATE "Team" SET "projectId" = $2 WHERE "_id" = $1"#)
        .bind(TEAM)
        .bind(ANOTHER_PROJECT)
        .execute(&project.pool)
        .await?;
    assert_eq!(project.update(summary, owned_by(&[TEAM])).await, Ok(1));
    Ok(())
}

/// Such a summary went out empty every time, with nothing to say why (#20598).
#[tokio::test]
async fn a_summary_with_conditions_that_nothing_can_match_is_refused() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = Project::seeded(pool).await?;
    let severity = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Critical', 'critical', '#ff0000', 1)"#,
    )
    .bind(severity)
    .bind(PROJECT)
    .execute(&project.pool)
    .await?;
    let on = |field: &str, how: &str, value: Value| json!({ "filters": [{ "checkOn": field, "conditionType": how, "value": value }] });
    let titled = || on("Incident Title", "Contains", json!("db"));
    let of_severity = |ids: &[Uuid]| on("Incident Severity", "Contains Any", json!(ids));

    let deleted = Uuid::new_v4();
    let no_severity = format!(
        "The \"Incident Severity\" condition names an incident severity that is not in this project, or is archived: {deleted}. Pick one of the project's incident severities."
    );
    let mut in_small_letters = titled();
    in_small_letters["filterCondition"] = json!("any");
    let every_incident = project.create(json!({})).await?;
    for (set, refusal) in [
        (
            json!({ "filters": titled() }),
            "filters is a list of conditions, each with checkOn, conditionType and value. Leave it out to match every record.",
        ),
        (
            on("Alert Title", "Contains", json!("db")),
            "\"Alert Title\" is not a field of Incident conditions. Set checkOn to one of: Incident Title, Incident Description, Incident Severity, Incident State, Incident Labels, Incident Owner, Monitor Labels, Monitors.",
        ),
        (
            on("Incident Severity", "Equals", json!([severity])),
            "The \"Incident Severity\" condition cannot compare by \"Equals\". Set conditionType to one of: Contains Any, Not Contains.",
        ),
        (
            on("Incident Title", "Contains", json!("")),
            "The \"Incident Title\" condition needs a value: the text to compare with.",
        ),
        (
            on("Incident Severity", "Contains Any", json!(["Critical"])),
            "Invalid ID in the \"Incident Severity\" condition: \"Critical\". An ID is a UUID, such as \"550e8400-e29b-41d4-a716-446655440000\".",
        ),
        (of_severity(&[severity, deleted]), no_severity.as_str()),
        (
            in_small_letters,
            "\"any\" is not a value of filterCondition. Use one of: All, Any.",
        ),
    ] {
        let refused = Err(refusal.to_string());
        assert_eq!(project.create(set.clone()).await, refused, "{set}");
        let refused = Err(refusal.to_string());
        assert_eq!(
            project.update(every_incident, set.clone()).await,
            refused,
            "{set}"
        );
    }
    let filters: Option<Value> = project.stored(every_incident, "filters").await?;
    assert_eq!(filters, None);

    // One that says neither All nor Any takes any. What it is a summary of is held to its
    // conditions too.
    let by_title = project.create(titled()).await?;
    let how: Option<String> = project.stored(by_title, "filterCondition").await?;
    assert_eq!(how, None);
    assert_eq!(
        project.update(by_title, json!({ "summaryType": "Alert" })).await,
        Err("\"Incident Title\" is not a field of Alert conditions. Set checkOn to one of: Alert Title, Alert Description, Alert Severity, Alert State, Alert Labels, Alert Owner, Monitor Labels, Monitors.".to_string())
    );

    // A severity deleted since stays in the summary that names it.
    let critical = project.create(of_severity(&[severity])).await?;
    sqlx::query(r#"DELETE FROM "IncidentSeverity" WHERE "_id" = $1"#)
        .bind(severity)
        .execute(&project.pool)
        .await?;
    let mut any = of_severity(&[severity]);
    any["filterCondition"] = json!("Any");
    any["name"] = json!("Critical ones");
    for set in [any, json!({ "filterCondition": "All" })] {
        assert_eq!(project.update(critical, set.clone()).await, Ok(1), "{set}");
    }
    Ok(())
}
