//! `OnCallDutySchedule:RefreshHolidayCalendars` as the server runs it: a holiday calendar
//! with a link, saved the way the product saves one, is read, its holidays are kept, and the
//! schedules whose layers are off on it are told, as Node's `HolidayCalendarRefresher` does.
//! A holiday typed in by hand tells them too (`HolidayService.tellCalendarsChanged`), and the
//! limit of holidays typed in does not count those of the link. Read now reads a link as the job
//! does, and either keeps what a link gave only while the calendar has it.

use axum::body::Body;
use axum::extract::State;
use axum::http::{Method, Request, StatusCode, Uri};
use axum::routing::get;
use axum::Router;
use chrono::{Duration as ChronoDuration, NaiveDate, Utc};
use http_body_util::BodyExt;
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims, HEADER_PROJECT_ID};
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_db_pg::metadata::find_table;
use ou_db_pg::{
    InteractionProps, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor,
    UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission,
};
use ou_domain_incidents::hooks::{register_model_hooks, IncidentsHookDeps};
use ou_domain_incidents::live_notifications::LiveNotificationDispatcher;
use ou_domain_incidents::pg::{PgIncidentsStore, PgOnCallStore};
use ou_domain_incidents::schedule_math::HolidayDates;
use ou_domain_incidents::state::{
    HolidayCalendarRecord, IncidentsDomainState, IncidentsSharedParts, NotificationDispatcher,
    ReferenceAiDraftProvider, ReferenceTranscriptProvider, SystemClock,
};
use ou_domain_incidents::twilio::InMemoryTwilioAccounts;
use ou_http_kit::testing::{is_behind_a_proxy, run_behind_a_proxy, CalledServer, TestError};
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_model_hooks::{register_model_hooks as register_base_model_hooks, ModelHookDeps};
use ou_workers::catalog::{find_job_spec, DomainExecutorRegistry};
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use ou_workers::executors::support::ExecutorDeps;
use ou_workers::external_calendars::{CalendarReadError, CalendarReadFailure};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use std::collections::HashMap;
use std::future::Future;
use std::net::{IpAddr, UdpSocket};
use std::pin::Pin;
use std::sync::Arc;
use tokio::net::TcpListener;
use tower::ServiceExt;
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

/// What the server makes of a holiday calendar's link to `host`, this machine by a name of its own.
async fn read_link(
    host: &str,
    link: String,
) -> Result<Result<Vec<HolidayDates>, CalendarReadFailure>, sqlx::Error> {
    let calendar = HolidayCalendarRecord {
        id: Uuid::new_v4().to_string(),
        project_id: Uuid::new_v4().to_string(),
        name: "Holidays".to_string(),
        calendar_url: Some(link),
        calendar_host: Some(host.to_string()),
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
        .with_env(EnvSource::from_pairs([("APP_VERSION", "19.0.0")]))
        .with_calendar_ssrf_policy(SsrfPolicy {
            allowlist: vec![AllowlistEntry::ExactHost(host.to_string())],
            ..SsrfPolicy::default()
        });
    Ok(reader.refresh_holiday_calendar(&calendar).await)
}

/// A firewall in front of a calendar may turn away requests that do not say what sends them.
#[tokio::test]
async fn a_calendars_server_is_told_who_reads_it() -> Result<(), TestError> {
    let day = Utc::now().date_naive() + ChronoDuration::days(10);
    let server = CalledServer::answering(&ics(&[("Founders' Day", day, 1)])).await?;
    let link = format!("{}/holidays.ics", server.url());
    let name = Some("Founders' Day".to_string());
    assert_eq!(
        read_link("127.0.0.1", link).await?,
        Ok(vec![HolidayDates::new(
            name,
            day.to_string(),
            day.to_string()
        )])
    );
    assert_eq!(
        server.callers(),
        ["GET /holidays.ics OneUptime/19.0.0 (+https://oneuptime.com)"]
    );
    Ok(())
}

#[tokio::test]
async fn a_calendar_is_read_through_a_proxy_named_by_its_host_name() -> Result<(), TestError> {
    if is_behind_a_proxy() {
        let link = "http://localhost:8095/holidays.ics".to_string();
        // The proxy's own answer, which is no calendar.
        assert_eq!(
            read_link("localhost", link).await?,
            Err(CalendarReadError::NotACalendar.into())
        );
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

/// What somebody does while a link is read.
type Meanwhile = Pin<Box<dyn Future<Output = ()> + Send>>;

/// The links calendars follow: what each answers, and what happens while the next answer is on its
/// way.
#[derive(Default)]
struct Links {
    answers: Mutex<HashMap<String, (StatusCode, String)>>,
    meanwhile: Mutex<Option<Meanwhile>>,
    asked: Mutex<Vec<String>>,
}

async fn answer(State(links): State<Arc<Links>>, uri: Uri) -> (StatusCode, String) {
    links.asked.lock().push(uri.path().to_string());
    let meanwhile = links.meanwhile.lock().take();
    if let Some(meanwhile) = meanwhile {
        meanwhile.await;
    }
    let answer = links.answers.lock().get(uri.path()).cloned();
    answer.unwrap_or((StatusCode::NOT_FOUND, String::new()))
}

/// A project with a schedule that is off on a calendar of its own: a holiday typed in, and those
/// of a link.
struct Followed {
    pool: PgPool,
    records: Arc<PgService>,
    deps: ExecutorDeps,
    links: Arc<Links>,
    /// Where the links are.
    address: String,
    project: Uuid,
    schedule: Uuid,
    calendar: Uuid,
}

impl Followed {
    /// None where this machine has no address the server may read a link on.
    async fn new(pool: &PgPool) -> TestResult<Option<Self>> {
        let Some(address) = private_address() else {
            eprintln!("skipped: this machine has no private network address to serve a link on");
            return Ok(None);
        };
        ensure_ou_jobs_table(pool).await?;
        let links = Arc::new(Links::default());
        let listener = TcpListener::bind((address, 0)).await?;
        let address = format!("http://{}", listener.local_addr()?);
        let server = Router::new()
            .fallback(answer)
            .with_state(Arc::clone(&links));
        tokio::spawn(async move {
            let _ = axum::serve(listener, server).await;
        });

        let (project, schedule, calendar) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        exec(pool, r#"INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES ($1, 'Acme', 'acme', 1)"#, &[project]).await?;
        exec(pool, r#"INSERT INTO "HolidayCalendar" ("_id", "projectId", "name", "version") VALUES ($1, $2, 'Company holidays', 1)"#, &[calendar, project]).await?;
        exec(pool, r#"INSERT INTO "Holiday" ("projectId", "holidayCalendarId", "name", "startsOn", "endsOn", "isFromCalendarLink", "version") VALUES ($2, $1, 'Office move', '2099-01-02', '2099-01-02', FALSE, 1)"#, &[calendar, project]).await?;
        exec(pool, r#"INSERT INTO "OnCallDutyPolicySchedule" ("_id", "projectId", "name", "slug", "timezone", "version") VALUES ($1, $2, 'Primary', 'primary', 'UTC', 1)"#, &[schedule, project]).await?;
        exec(pool, r#"INSERT INTO "OnCallDutyPolicyScheduleLayer" ("projectId", "onCallDutyPolicyScheduleId", "holidayCalendarId", "name", "order", "startsAt", "handOffTime", "rotation", "version") VALUES ($1, $2, $3, 'Layer', 1, NOW(), NOW(), '{"_type": "Recurring", "value": {"intervalType": "Day", "intervalCount": {"_type": "PositiveNumber", "value": 1}}}', 1)"#, &[project, schedule, calendar]).await?;
        let records = Arc::new(service(pool)?);
        let deps = ExecutorDeps::new(
            pool.clone(),
            Arc::clone(&records),
            Arc::new(LocalCacheBackend::new(100)),
        )
        .with_env(Arc::new(EnvSource::from_pairs([(
            "ENCRYPTION_SECRET",
            SECRET,
        )])));
        Ok(Some(Self {
            pool: pool.clone(),
            records,
            deps,
            links,
            address,
            project,
            schedule,
            calendar,
        }))
    }

    /// Has the link at `path` answer with `holidays`, each of one day.
    fn serve(&self, path: &str, holidays: &[(&str, NaiveDate)]) {
        let events: Vec<_> = holidays
            .iter()
            .map(|(name, day)| (*name, *day, 1))
            .collect();
        let answer = (StatusCode::OK, ics(&events));
        self.links.answers.lock().insert(path.to_string(), answer);
    }

    /// Saves a name and a link, or none, for the calendar, as its page does.
    fn save(
        &self,
        name: &str,
        path: Option<&str>,
    ) -> TestResult<impl Future<Output = TestResult> + Send + 'static> {
        let calendars = find_table("HolidayCalendar").ok_or("the HolidayCalendar table")?;
        let (records, calendar) = (Arc::clone(&self.records), self.calendar);
        let link = path.map(|path| format!("{}{path}", self.address));
        let data = object(json!({ "name": name, "calendarUrl": link }));
        Ok(async move {
            let props = InteractionProps::root();
            records
                .update_one_by_id(calendars, calendar, data, None, &props)
                .await?;
            Ok(())
        })
    }

    /// Has somebody save this while the next answer of a link is on its way.
    fn save_meanwhile(&self, name: &str, path: Option<&str>) -> TestResult {
        let save = self.save(name, path)?;
        *self.links.meanwhile.lock() = Some(Box::pin(async move {
            if let Err(error) = save.await {
                eprintln!("could not save the calendar: {error}");
            }
        }));
        Ok(())
    }

    /// The read of the day: the job, a day after the last one. How many links it read.
    async fn read_daily(&self) -> TestResult<u64> {
        exec(&self.pool, r#"UPDATE "HolidayCalendar" SET "nextReadAt" = NOW() - INTERVAL '1 minute' WHERE "_id" = $1"#, &[self.calendar]).await?;
        run(&self.deps).await
    }

    /// Read now, as a member presses it an hour after the last read: what it answers.
    async fn read_by_hand(&self) -> TestResult<Value> {
        exec(&self.pool, r#"UPDATE "HolidayCalendar" SET "lastReadAttemptAt" = NOW() - INTERVAL '1 hour' WHERE "_id" = $1"#, &[self.calendar]).await?;
        let (project, user) = (self.project.to_string(), Uuid::new_v4().to_string());
        let auth = Arc::new(InMemoryAuthResolver::new(SECRET));
        auth.add_project(ProjectAuthState {
            project_id: project.clone(),
            is_blocked: false,
            current_plan: None,
            is_subscription_unpaid: false,
            requires_sso: false,
        });
        auth.set_user_global_permissions(
            user.clone(),
            UserGlobalAccessPermission {
                project_ids: vec![project.clone()],
                global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
            },
        );
        auth.set_user_tenant_permissions(
            user.clone(),
            project.clone(),
            UserTenantAccessPermission {
                permissions: vec![UserPermission::allow("OnCallMember")],
                is_sso_sign_in_awaited: false,
            },
            Vec::new(),
        );
        let session = auth.sign_user_jwt(&UserSessionClaims {
            user_id: user,
            session_id: None,
            is_master_admin: false,
            exp: None,
        })?;
        let accounts = Arc::new(InMemoryTwilioAccounts::new());
        let links =
            LiveNotificationDispatcher::new(self.pool.clone(), None, accounts, SECRET, None)
                .with_env(EnvSource::new());
        let app = ou_domain_incidents::build_router(IncidentsDomainState::new(
            auth,
            Arc::new(PgIncidentsStore::new(self.pool.clone())),
            Arc::new(PgOnCallStore::new(self.pool.clone(), SECRET, None)),
            Arc::new(ReferenceAiDraftProvider),
            Arc::new(ReferenceTranscriptProvider::default()),
            Arc::new(links),
            SECRET,
            Arc::new(SystemClock),
            IncidentsSharedParts::in_process(),
        ));
        let request = Request::builder()
            .method(Method::POST)
            .uri(format!("/holiday-calendar/{}/read-now", self.calendar))
            .header(HEADER_PROJECT_ID, project)
            .header("authorization", format!("Bearer {session}"))
            .body(Body::empty())?;
        let response = app.oneshot(request).await?;
        let status = response.status();
        let body = response.into_body().collect().await?.to_bytes();
        let body: Value = serde_json::from_slice(&body)?;
        assert_eq!(status, StatusCode::OK, "{body}");
        Ok(body)
    }

    /// The calendar's holidays by name, in the order of their days.
    async fn holidays(&self) -> TestResult<Vec<String>> {
        let names = sqlx::query_scalar(
            r#"SELECT "name" FROM "Holiday" WHERE "holidayCalendarId" = $1 AND "deletedAt" IS NULL
               ORDER BY "startsOn""#,
        );
        Ok(names.bind(self.calendar).fetch_all(&self.pool).await?)
    }

    /// Whether the schedule was told of other holidays since this was last asked.
    async fn is_told(&self) -> TestResult<bool> {
        let told = sqlx::query(
            r#"UPDATE "OnCallDutyPolicySchedule" SET "rosterRefreshDueAt" = NULL
               WHERE "_id" = $1 AND "rosterRefreshDueAt" IS NOT NULL"#,
        );
        let told = told.bind(self.schedule).execute(&self.pool).await?;
        Ok(told.rows_affected() == 1)
    }

    /// The calendar's name, when it was read, why the last read failed, and whether it is due.
    async fn status(&self) -> TestResult<(String, bool, Option<String>, bool)> {
        let status = sqlx::query_as(
            r#"SELECT "name", "lastReadAt" IS NOT NULL, "lastReadError",
                      COALESCE("nextReadAt" <= NOW(), FALSE)
               FROM "HolidayCalendar" WHERE "_id" = $1"#,
        );
        Ok(status.bind(self.calendar).fetch_one(&self.pool).await?)
    }
}

/// A day that is no longer in the calendar a link gives is a working day again after the next daily
/// read, whoever had the link read before it.
#[tokio::test]
async fn a_day_taken_out_of_a_linked_calendar_is_no_holiday() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let Some(followed) = Followed::new(&pool).await? else {
        return Ok(());
    };
    let day = |days| Utc::now().date_naive() + ChronoDuration::days(days);
    let two = [("Founders Day", day(10)), ("Summer Day", day(20))];
    let three = [two[0], two[1], ("Extra Day", day(30))];

    followed.serve("/team.ics", &two);
    followed
        .save("Company holidays", Some("/team.ics"))?
        .await?;
    assert_eq!(followed.read_daily().await?, 1);
    let of_two = ["Founders Day", "Summer Day", "Office move"];
    assert_eq!(followed.holidays().await?, of_two);
    followed.is_told().await?;

    // Somebody adds a day and has the calendar read at once.
    followed.serve("/team.ics", &three);
    let answer = followed.read_by_hand().await?;
    assert_eq!(answer["lastReadError"], Value::Null);
    assert_ne!(answer["lastReadAt"], Value::Null);
    let of_three = ["Founders Day", "Summer Day", "Extra Day", "Office move"];
    assert_eq!(followed.holidays().await?, of_three);
    assert!(followed.is_told().await?);

    // It is taken out again: the next daily read finds that, and the schedule is worked out again.
    followed.serve("/team.ics", &two);
    assert_eq!(followed.read_daily().await?, 1);
    assert_eq!(followed.holidays().await?, of_two);
    assert!(followed.is_told().await?);

    // Nobody is told of a read that found the same holidays, by the job or by hand.
    assert_eq!(followed.read_daily().await?, 1);
    followed.read_by_hand().await?;
    assert_eq!(followed.holidays().await?, of_two);
    assert!(!followed.is_told().await?);
    Ok(())
}

/// A link that takes the place of another while that one is read is read next, and nothing of the
/// old one's read is kept: not its holidays, not that it worked, not that it failed.
#[tokio::test]
async fn a_link_replaced_while_it_is_read_leaves_nothing_behind() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let Some(followed) = Followed::new(&pool).await? else {
        return Ok(());
    };
    let day = |days| Utc::now().date_naive() + ChronoDuration::days(days);
    let old = [("Old Day", day(10))];
    let gone = (StatusCode::GONE, String::new());
    followed.serve("/new.ics", &[("New Day", day(20))]);
    for of_old_link in ["the same", "other holidays", "a failure"] {
        followed.serve("/old.ics", &old);
        followed.save("Holidays", Some("/old.ics"))?.await?;
        assert_eq!(followed.read_daily().await?, 1);
        let answer_with = || match of_old_link {
            "other holidays" => followed.serve("/old.ics", &[("Other Day", day(11))]),
            "a failure" => {
                let mut answers = followed.links.answers.lock();
                answers.insert("/old.ics".to_string(), gone.clone());
            }
            _ => {}
        };

        // By hand: the answer is of the calendar as it is by then, and the job reads the new link
        // without waiting for another day.
        answer_with();
        followed.save_meanwhile("Holidays at home", Some("/new.ics"))?;
        let answer = followed.read_by_hand().await?;
        assert_eq!(answer["name"], "Holidays at home", "{of_old_link}");
        assert_eq!(answer["lastReadAt"], Value::Null, "{of_old_link}");
        assert_eq!(answer["lastReadError"], Value::Null, "{of_old_link}");
        assert_eq!(followed.holidays().await?, ["Office move"], "{of_old_link}");
        assert_eq!(run(&followed.deps).await?, 1, "{of_old_link}");
        let of_new_link = ["New Day", "Office move"];
        assert_eq!(followed.holidays().await?, of_new_link, "{of_old_link}");

        // By the job, which reads the new link right after.
        followed.serve("/old.ics", &old);
        followed.save("Holidays", Some("/old.ics"))?.await?;
        assert_eq!(followed.read_daily().await?, 1);
        assert_eq!(followed.holidays().await?, ["Old Day", "Office move"]);
        answer_with();
        followed.save_meanwhile("Holidays at home", Some("/new.ics"))?;
        assert_eq!(followed.read_daily().await?, 1, "{of_old_link}");
        assert_eq!(
            followed.status().await?,
            ("Holidays at home".to_string(), true, None, false),
            "{of_old_link}"
        );
        assert_eq!(followed.holidays().await?, of_new_link, "{of_old_link}");
    }

    // One that is taken away while it is read leaves the holidays typed in.
    followed.save_meanwhile("No link", None)?;
    assert_eq!(followed.read_daily().await?, 0);
    let without_link = ("No link".to_string(), false, None, false);
    assert_eq!(followed.status().await?, without_link);
    assert_eq!(followed.holidays().await?, ["Office move"]);
    Ok(())
}

/// Two runs of the job that reach a calendar together: one reads it.
#[tokio::test]
async fn one_of_two_runs_reads_a_holiday_calendar() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let Some(followed) = Followed::new(&pool).await? else {
        return Ok(());
    };
    for number in 0..6 {
        let link = format!("{}/{number}.ics", followed.address);
        sqlx::query(
            r#"INSERT INTO "HolidayCalendar" ("projectId", "name", "calendarUrl", "calendarHost", "version")
               VALUES ($1, $2, $3, 'calendar.example.com', 1)"#,
        )
        .bind(followed.project)
        .bind(format!("Calendar {number}"))
        .bind(link)
        .execute(&pool)
        .await?;
    }
    let (one, other) = tokio::join!(run(&followed.deps), run(&followed.deps));
    assert_eq!(one? + other?, 6);
    let mut asked = followed.links.asked.lock().clone();
    asked.sort();
    assert_eq!(
        asked,
        ["/0.ics", "/1.ics", "/2.ics", "/3.ics", "/4.ics", "/5.ics"]
    );
    Ok(())
}

/// The holidays of an old link are forgotten once a new one is saved, but never those the new one
/// gave by then.
#[tokio::test]
async fn a_new_link_that_was_read_at_once_keeps_its_holidays() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    ensure_ou_jobs_table(&pool).await?;
    let (project, calendar) = (Uuid::new_v4(), Uuid::new_v4());
    exec(&pool, r#"INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES ($1, 'Acme', 'acme', 1)"#, &[project]).await?;
    exec(&pool, r#"INSERT INTO "HolidayCalendar" ("_id", "projectId", "name", "version") VALUES ($1, $2, 'Company holidays', 1)"#, &[calendar, project]).await?;
    exec(&pool, r#"INSERT INTO "Holiday" ("projectId", "holidayCalendarId", "name", "startsOn", "endsOn", "isFromCalendarLink", "version") VALUES ($2, $1, 'Old Day', '2030-01-01', '2030-01-01', TRUE, 1), ($2, $1, 'Office move', '2030-01-02', '2030-01-02', FALSE, 1)"#, &[calendar, project]).await?;
    let holidays = async || -> TestResult<Vec<String>> {
        let names = sqlx::query_scalar(r#"SELECT "name" FROM "Holiday" ORDER BY "startsOn""#);
        Ok(names.fetch_all(&pool).await?)
    };
    let records = service(&pool)?;
    let save_link = async |link: &str| -> TestResult<u64> {
        let calendars = find_table("HolidayCalendar").ok_or("the HolidayCalendar table")?;
        let data = object(json!({ "calendarUrl": link }));
        let props = InteractionProps::root();
        let saved = records.update_one_by_id(calendars, calendar, data, None, &props);
        Ok(saved.await?)
    };
    save_link("https://calendar.example.com/a.ics").await?;
    assert_eq!(holidays().await?, ["Office move"]);

    // The next link is read the moment it is saved.
    sqlx::raw_sql(
        r#"CREATE FUNCTION read_at_once() RETURNS trigger LANGUAGE plpgsql AS $fn$
           BEGIN
               INSERT INTO "Holiday" ("projectId", "holidayCalendarId", "name", "startsOn", "endsOn",
                   "isFromCalendarLink", "version")
               VALUES (NEW."projectId", NEW."_id", 'New Day', '2030-01-03', '2030-01-03', TRUE, 1);
               NEW."lastReadAt" := now();
               RETURN NEW;
           END $fn$;
           CREATE TRIGGER read_at_once BEFORE UPDATE OF "calendarUrl" ON "HolidayCalendar"
               FOR EACH ROW EXECUTE FUNCTION read_at_once();"#,
    )
    .execute(&pool)
    .await?;
    save_link("https://calendar.example.com/b.ics").await?;
    assert_eq!(holidays().await?, ["Office move", "New Day"]);
    Ok(())
}
