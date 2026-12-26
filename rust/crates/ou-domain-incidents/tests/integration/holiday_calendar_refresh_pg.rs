//! `OnCallDutySchedule:RefreshHolidayCalendars` as the server runs it: a holiday calendar
//! with a link, saved the way the product saves one, is read, its holidays are kept, and the
//! schedules whose layers are off on it are told, as Node's `HolidayCalendarRefresher` does.
//! A holiday typed in by hand tells them too (`HolidayService.tellCalendarsChanged`), and the
//! limit of holidays typed in does not count those of the link.

use axum::routing::get;
use axum::Router;
use chrono::{Duration as ChronoDuration, NaiveDate, Utc};
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_db_pg::metadata::find_table;
use ou_db_pg::{InteractionProps, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_incidents::hooks::{register_model_hooks, IncidentsHookDeps};
use ou_domain_incidents::live_notifications::LiveNotificationDispatcher;
use ou_domain_incidents::state::{HolidayCalendarRecord, NotificationDispatcher};
use ou_domain_incidents::twilio::InMemoryTwilioAccounts;
use ou_http_kit::testing::{is_behind_a_proxy, run_behind_a_proxy, TestError};
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_model_hooks::{register_model_hooks as register_base_model_hooks, ModelHookDeps};
use ou_workers::catalog::{find_job_spec, DomainExecutorRegistry};
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use ou_workers::executors::support::ExecutorDeps;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use std::net::{IpAddr, UdpSocket};
use std::sync::Arc;
use tokio::net::TcpListener;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const JOB: &str = "OnCallDutySchedule:RefreshHolidayCalendars";
const SECRET: &str = "holiday-calendar-refresh-secret";

/// The service the product writes records through, with its model hooks.
fn service(pool: &PgPool) -> TestResult<PgService> {
    let mut hooks = PgHookRegistry::new();
    let base = ModelHookDeps::default().with_postgres(pool.clone());
    register_base_model_hooks(&mut hooks, &base)?;
    let incidents = IncidentsHookDeps::new(false)
        .with_postgres(pool.clone())
        .with_encryption_secret(SECRET);
    register_model_hooks(&mut hooks, &incidents)?;
    Ok(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            encryption_secret: SECRET.to_string(),
            ..PgServiceConfig::default()
        },
    ))
}

async fn run(deps: &ExecutorDeps) -> TestResult<u64> {
    let mut registry = DomainExecutorRegistry::ported_only();
    ou_workers::register_executors(&mut registry, deps);
    ou_domain_incidents::register_executors(&mut registry, deps);
    let spec = find_job_spec(JOB, false).ok_or("the job is in the catalog")?;
    assert!(registry.runs(spec), "{JOB} runs on the server");
    let ctx = WorkerJobContext::new(JOB, spec.queue, json!({}), JobDeadline::none());
    Ok(registry
        .resolve(spec)
        .execute(spec, &ctx)
        .await?
        .records_processed)
}

async fn exec(pool: &PgPool, sql: &str, ids: &[Uuid]) -> TestResult {
    let mut query = sqlx::query(sqlx::AssertSqlSafe(sql.to_string()));
    for id in ids {
        query = query.bind(*id);
    }
    query.execute(pool).await?;
    Ok(())
}

/// The queue the hooks put their follow-up jobs on.
async fn ensure_ou_jobs_table(pool: &PgPool) -> TestResult {
    sqlx::query(
        r#"CREATE TABLE IF NOT EXISTS "ou_jobs" (
               "id" BIGSERIAL PRIMARY KEY NOT NULL,
               "queue" VARCHAR(100) NOT NULL,
               "payload" JSONB NOT NULL,
               "status" VARCHAR(32) NOT NULL DEFAULT 'queued',
               "priority" INT4 NOT NULL DEFAULT 0,
               "attempts" INT4 NOT NULL DEFAULT 0,
               "max_attempts" INT4 NOT NULL DEFAULT 5,
               "idempotency_key" VARCHAR(200) NULL,
               "available_at" TIMESTAMPTZ NOT NULL DEFAULT NOW(),
               "locked_by" VARCHAR(128) NULL,
               "lease_expires_at" TIMESTAMPTZ NULL,
               "last_error" TEXT NULL,
               "created_at" TIMESTAMPTZ NOT NULL DEFAULT NOW(),
               "updated_at" TIMESTAMPTZ NOT NULL DEFAULT NOW()
           )"#,
    )
    .execute(pool)
    .await?;
    Ok(())
}

/// This machine's address on a private network, which a self-hosted server may read a
/// calendar link on (loopback it never may). None when it has none.
fn private_address() -> Option<IpAddr> {
    let socket = UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect("10.255.255.255:9").ok()?;
    match socket.local_addr().ok()?.ip() {
        IpAddr::V4(v4) if v4.is_private() => Some(IpAddr::V4(v4)),
        _ => None,
    }
}

/// A calendar of all-day events, one per `(name, first day, days)`.
fn ics(events: &[(&str, NaiveDate, i64)]) -> String {
    let mut body = String::from("BEGIN:VCALENDAR\r\nVERSION:2.0\r\n");
    for (name, first, days) in events {
        body.push_str(&format!(
            "BEGIN:VEVENT\r\nSUMMARY:{name}\r\nDTSTART;VALUE=DATE:{}\r\nDTEND;VALUE=DATE:{}\r\nEND:VEVENT\r\n",
            first.format("%Y%m%d"),
            (*first + ChronoDuration::days(*days)).format("%Y%m%d"),
        ));
    }
    body.push_str("END:VCALENDAR\r\n");
    body
}

/// Node's `HolidayCalendarRefresher.getContentDigest` of holidays given in order.
fn node_digest(holidays: &[(&str, NaiveDate, NaiveDate)]) -> String {
    let mut hash = Sha256::new();
    for (name, starts_on, ends_on) in holidays {
        hash.update(format!("{starts_on}|{ends_on}|{name}\n").as_bytes());
    }
    hex::encode(hash.finalize())
}

fn object(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

#[tokio::test]
async fn a_calendars_new_holidays_are_kept_and_its_schedules_are_told() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let pool = &pool;
    ensure_ou_jobs_table(pool).await?;
    let Some(address) = private_address() else {
        eprintln!("skipped: this machine has no private network address to serve a calendar on");
        return Ok(());
    };

    // A link serving two holidays, then three.
    let today = Utc::now().date_naive();
    let (founders, summer, autumn) = (
        today + ChronoDuration::days(10),
        today + ChronoDuration::days(45),
        today + ChronoDuration::days(90),
    );
    let served = Arc::new(Mutex::new(ics(&[
        ("Summer Break", summer, 3),
        ("Founders Day", founders, 1),
    ])));
    let body = Arc::clone(&served);
    let app = Router::new().route(
        "/holidays.ics",
        get(move || {
            let body = Arc::clone(&body);
            async move { body.lock().clone() }
        }),
    );
    let listener = TcpListener::bind((address, 0)).await?;
    let link = format!("http://{}/holidays.ics", listener.local_addr()?);
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    // A project with two schedules; a layer of the first is off on the calendar's holidays.
    let (project, on_calendar, other) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    exec(pool, r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version") VALUES ($1, 'Acme', 'acme-' || $1::text, NOW(), NOW(), 1)"#, &[project]).await?;
    for schedule in [on_calendar, other] {
        exec(pool, r#"INSERT INTO "OnCallDutyPolicySchedule" ("_id", "projectId", "name", "slug", "timezone", "version", "createdByActorType", "createdAt", "updatedAt") VALUES ($1, $2, 'Primary ' || $1::text, 'primary-' || $1::text, 'UTC', 1, 'User', NOW(), NOW())"#, &[schedule, project]).await?;
    }
    let records = service(pool)?;
    let calendar = records
        .create(
            find_table("HolidayCalendar").ok_or("the HolidayCalendar table")?,
            object(json!({"projectId": project, "name": "Company holidays", "calendarUrl": link})),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?
        .record;
    let calendar = Uuid::parse_str(
        calendar
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("the calendar's id")?,
    )?;
    for (schedule, holiday_calendar) in [(on_calendar, Some(calendar)), (other, None)] {
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicyScheduleLayer" ("_id", "projectId", "onCallDutyPolicyScheduleId",
                   "name", "order", "startsAt", "handOffTime", "rotation", "holidayCalendarId", "version",
                   "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, 'Layer', 1, NOW(), NOW(), $4, $5, 1, 'User', NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(project)
        .bind(schedule)
        .bind(json!({"_type": "Recurring", "value": {"intervalType": "Day", "intervalCount": {"_type": "PositiveNumber", "value": 1}}}))
        .bind(holiday_calendar)
        .execute(pool)
        .await?;
    }
    let told = |schedule: Uuid| async move {
        sqlx::query_as::<_, (bool, i32)>(
            r#"SELECT "rosterRefreshDueAt" IS NOT NULL, COALESCE("shiftConfigVersion", 0)
               FROM "OnCallDutyPolicySchedule" WHERE "_id" = $1"#,
        )
        .bind(schedule)
        .fetch_one(pool)
        .await
    };
    let holidays = || async {
        sqlx::query_as::<_, (String, String, String, bool)>(
            r#"SELECT "name", "startsOn"::text, "endsOn"::text, "isFromCalendarLink"
               FROM "Holiday" WHERE "holidayCalendarId" = $1 AND "deletedAt" IS NULL
               ORDER BY "startsOn", "name""#,
        )
        .bind(calendar)
        .fetch_all(pool)
        .await
    };
    let read_state = || async {
        sqlx::query_as::<_, (bool, Option<String>, Option<i32>, Option<String>)>(
            r#"SELECT "lastReadAt" IS NOT NULL, "lastReadError", "lastReadHttpStatus", "contentDigest"
               FROM "HolidayCalendar" WHERE "_id" = $1"#,
        )
        .bind(calendar)
        .fetch_one(pool)
        .await
    };
    let make_due = || async {
        exec(pool, r#"UPDATE "HolidayCalendar" SET "nextReadAt" = NOW() - INTERVAL '1 minute' WHERE "_id" = $1"#, &[calendar]).await?;
        exec(pool, r#"UPDATE "OnCallDutyPolicySchedule" SET "rosterRefreshDueAt" = NULL WHERE "projectId" = $1"#, &[project]).await
    };
    make_due().await?;
    let (_, before) = told(on_calendar).await?;
    let deps = ExecutorDeps::new(
        pool.clone(),
        Arc::new(service(pool)?),
        Arc::new(LocalCacheBackend::new(100)),
    )
    .with_env(Arc::new(EnvSource::from_pairs([(
        "ENCRYPTION_SECRET",
        SECRET,
    )])));

    // 1. The link is read: its holidays are the calendar's, and the schedule off on them is told.
    assert_eq!(run(&deps).await?, 1);
    let day = |d: NaiveDate| d.format("%Y-%m-%d").to_string();
    assert_eq!(
        holidays().await?,
        vec![
            (
                "Founders Day".to_owned(),
                day(founders),
                day(founders),
                true
            ),
            (
                "Summer Break".to_owned(),
                day(summer),
                day(summer + ChronoDuration::days(2)),
                true
            ),
        ]
    );
    assert_eq!(
        read_state().await?,
        (
            true,
            None,
            None,
            Some(node_digest(&[
                ("Founders Day", founders, founders),
                ("Summer Break", summer, summer + ChronoDuration::days(2)),
            ]))
        )
    );
    assert_eq!(told(on_calendar).await?, (true, before + 1));
    assert!(
        !told(other).await?.0,
        "a schedule not off on the calendar is not told"
    );

    // 2. The same holidays again: nothing changes, and nobody is told.
    make_due().await?;
    run(&deps).await?;
    assert_eq!(holidays().await?.len(), 2);
    assert_eq!(told(on_calendar).await?, (false, before + 1));

    // 3. A holiday more: the calendar's holidays are replaced, and the schedule is told again.
    *served.lock() = ics(&[
        ("Summer Break", summer, 3),
        ("Founders Day", founders, 1),
        ("Autumn Day", autumn, 1),
    ]);
    make_due().await?;
    run(&deps).await?;
    assert_eq!(holidays().await?.len(), 3);
    assert_eq!(told(on_calendar).await?, (true, before + 2));

    // 4. A holiday typed in by hand tells the schedule too.
    exec(pool, r#"UPDATE "OnCallDutyPolicySchedule" SET "rosterRefreshDueAt" = NULL WHERE "projectId" = $1"#, &[project]).await?;
    records
        .create(
            find_table("Holiday").ok_or("the Holiday table")?,
            object(json!({
                "projectId": project,
                "holidayCalendarId": calendar,
                "name": "Office move",
                "startsOn": day(today + ChronoDuration::days(20)),
                "endsOn": day(today + ChronoDuration::days(20)),
            })),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;
    assert_eq!(told(on_calendar).await?, (true, before + 3));
    assert!(!told(other).await?.0);

    server.abort();
    Ok(())
}

#[tokio::test]
async fn a_calendar_is_read_through_a_proxy_named_by_its_host_name() -> Result<(), TestError> {
    if is_behind_a_proxy() {
        let calendar = HolidayCalendarRecord {
            id: Uuid::new_v4().to_string(),
            project_id: Uuid::new_v4().to_string(),
            name: "Holidays".to_string(),
            calendar_url: Some("http://localhost:8095/holidays.ics".to_string()),
            calendar_host: Some("localhost".to_string()),
            holidays: Vec::new(),
            last_read_at: None,
            last_read_attempt_at: None,
            last_read_error: None,
            last_read_http_status: None,
            next_read_at: None,
        };
        let pool = PgPool::connect_lazy("postgres://nobody@127.0.0.1:1/none")?;
        let accounts = Arc::new(InMemoryTwilioAccounts::new());
        let reader = LiveNotificationDispatcher::new(pool, None, accounts, SECRET, None)
            .with_calendar_ssrf_policy(SsrfPolicy {
                allowlist: vec![AllowlistEntry::ExactHost("localhost".to_string())],
                ..SsrfPolicy::default()
            });
        // The proxy's own answer, which is no calendar.
        assert!(reader.refresh_holiday_calendar(&calendar).await.is_err());
        return Ok(());
    }
    let asked = run_behind_a_proxy(
        "holiday_calendar_refresh_pg::a_calendar_is_read_through_a_proxy_named_by_its_host_name",
        "",
    )
    .await?;
    assert_eq!(asked, ["GET http://localhost:8095/holidays.ics"]);
    Ok(())
}

/// A calendar has room for 1,000 holidays typed in, however many its link has.
#[tokio::test]
async fn a_calendars_link_leaves_room_for_holidays_of_ones_own() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    ensure_ou_jobs_table(&pool).await?;
    let (project, calendar) = (Uuid::new_v4(), Uuid::new_v4());
    exec(&pool, r#"INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES ($1, 'Acme', 'acme', 1)"#, &[project]).await?;
    exec(&pool, r#"INSERT INTO "HolidayCalendar" ("_id", "projectId", "name", "version") VALUES ($1, $2, 'Company holidays', 1)"#, &[calendar, project]).await?;
    let add = async |count: i32, is_from_link: bool| {
        sqlx::query(
            r#"INSERT INTO "Holiday" ("_id", "projectId", "holidayCalendarId", "name", "startsOn", "endsOn", "isFromCalendarLink", "version")
               SELECT gen_random_uuid(), $1, $2, 'Day ' || n, DATE '2026-01-01' + n, DATE '2026-01-01' + n, $3, 1
               FROM generate_series(1, $4) n"#,
        )
        .bind(project)
        .bind(calendar)
        .bind(is_from_link)
        .bind(count)
        .execute(&pool)
        .await
    };
    add(1_000, true).await?;
    add(999, false).await?;
    let records = service(&pool)?;
    let holidays = find_table("Holiday").ok_or("the Holiday table")?;
    let type_in = async || {
        let holiday = object(json!({
            "projectId": project,
            "holidayCalendarId": calendar,
            "name": "Office move",
            "startsOn": "2026-12-24",
            "endsOn": "2026-12-24",
        }));
        records
            .create(holidays, holiday, &InteractionProps::root(), Vec::new())
            .await
    };
    type_in().await?;
    let refused = type_in().await.err().ok_or("the calendar is full")?;
    let refused = refused.to_string();
    assert!(
        refused.contains(
            "A holiday calendar can hold up to 1000 holidays. Delete past ones to add more."
        ),
        "{refused}"
    );
    Ok(())
}
