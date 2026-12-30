//! `ScheduledMaintenance:RefreshExternalCalendars` and Read now, on a database with the schema a
//! new installation has, reading calendars a server of the test's own serves: what each calendar
//! holds and says of its read afterwards, as Node's `ExternalCalendarRefresher` left it.

use crate::fixtures::{deps, run_job, TestResult};
use axum::extract::State;
use axum::http::{header, HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::Router;
use chrono::{DateTime, Duration as Span, SubsecRound, Utc};
use flate2::write::GzEncoder;
use flate2::Compression;
use ou_config::EnvSource;
use ou_crypto::encrypt;
use ou_http_kit::ssrf::{AllowlistEntry, SsrfPolicy};
use ou_workers::execution::JobDeadline;
use ou_workers::external_calendars::{
    fetch_calendar, CalendarReadError, CalendarReadFailure, ExternalCalendarReader, LinkAccess,
    LinkSecrets, ReadNowError,
};
use parking_lot::Mutex;
use sqlx::{PgPool, Row as _};
use std::collections::HashMap;
use std::io::Write;
use std::sync::Arc;
use tokio::net::TcpListener;
use uuid::Uuid;

const JOB: &str = "ScheduledMaintenance:RefreshExternalCalendars";

/// A server of calendars: what each path answers, and what it was asked.
#[derive(Debug, Default)]
struct Calendars {
    answers: Mutex<HashMap<String, Answer>>,
    asked: Mutex<Vec<(String, HeaderMap)>>,
}

#[derive(Debug, Clone)]
enum Answer {
    Text(String),
    Gzip(Vec<u8>),
    Status(u16),
    Redirect(String),
    Never,
    /// This statement first, which somebody saves while the link is read, then an answer.
    After(PgPool, String, Box<Answer>),
}

async fn answer(State(calendars): State<Arc<Calendars>>, uri: Uri, headers: HeaderMap) -> Response {
    let path = uri.path().to_string();
    calendars.asked.lock().push((path.clone(), headers));
    let mut answer = calendars.answers.lock().get(&path).cloned();
    if let Some(Answer::After(pool, statement, then)) = answer {
        let saved = sqlx::raw_sql(sqlx::AssertSqlSafe(statement));
        if let Err(error) = saved.execute(&pool).await {
            return (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()).into_response();
        }
        answer = Some(*then);
    }
    match answer {
        Some(Answer::Text(text)) => {
            ([(header::CONTENT_TYPE, "text/calendar")], text).into_response()
        }
        Some(Answer::Gzip(bytes)) => ([(header::CONTENT_ENCODING, "gzip")], bytes).into_response(),
        Some(Answer::Status(status)) => StatusCode::from_u16(status)
            .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR)
            .into_response(),
        Some(Answer::Redirect(to)) => (StatusCode::FOUND, [(header::LOCATION, to)]).into_response(),
        Some(Answer::Never | Answer::After(..)) => std::future::pending().await,
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

impl Calendars {
    /// The server, and its address.
    async fn serve() -> Result<(Arc<Self>, String), std::io::Error> {
        let calendars = Arc::new(Self::default());
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let address = format!("http://{}", listener.local_addr()?);
        let router = Router::new()
            .fallback(answer)
            .with_state(Arc::clone(&calendars));
        tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        Ok((calendars, address))
    }

    fn answer(&self, path: &str, answer: Answer) {
        self.answers.lock().insert(path.to_string(), answer);
    }

    fn times_asked(&self, path: &str) -> usize {
        self.asked
            .lock()
            .iter()
            .filter(|(asked, _)| asked == path)
            .count()
    }
}

/// Access to a server on this machine, which no server gives a project's links.
fn local_access() -> LinkAccess {
    LinkAccess {
        policy: SsrfPolicy {
            allowlist: AllowlistEntry::parse("127.0.0.1").into_iter().collect(),
            ..SsrfPolicy::default()
        },
        ..LinkAccess::from_env(&EnvSource::new(), false)
    }
}

fn reader(pool: &PgPool) -> ExternalCalendarReader {
    ExternalCalendarReader::new(pool.clone(), secrets(), local_access())
}

fn secrets() -> LinkSecrets {
    LinkSecrets {
        current: "a secret of the test's own".to_string(),
        previous: None,
    }
}

async fn create_project(pool: &PgPool) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        r#"INSERT INTO "Project" (version, name, slug) VALUES (1, 'Calendars', $1) RETURNING _id"#,
    )
    .bind(format!("calendars-{}", Uuid::new_v4().simple()))
    .fetch_one(pool)
    .await
}

/// A calendar of `project` at `link`, due since an hour ago.
async fn calendar(pool: &PgPool, project: Uuid, link: &str) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        r##"INSERT INTO "ScheduledMaintenanceExternalCalendar"
             (version, "projectId", name, "calendarUrl", color, "refreshIntervalInMinutes", "nextReadAt")
           VALUES (1, $1, 'Holidays', $2, '#2ecc71', 15, NOW() - INTERVAL '1 hour') RETURNING _id"##,
    )
    .bind(project)
    .bind(link)
    .fetch_one(pool)
    .await
}

async fn set(pool: &PgPool, id: Uuid, columns: &str) -> Result<(), sqlx::Error> {
    let sql =
        format!(r#"UPDATE "ScheduledMaintenanceExternalCalendar" SET {columns} WHERE _id = $1"#);
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

/// What a calendar says of its reads.
#[derive(Debug, Clone, PartialEq)]
struct Status {
    last_read_at: Option<DateTime<Utc>>,
    last_read_attempt_at: Option<DateTime<Utc>>,
    last_read_error: Option<String>,
    last_read_http_status: Option<i32>,
    next_read_at: Option<DateTime<Utc>>,
    event_count: i32,
    has_more_events: bool,
    content_digest: Option<String>,
}

async fn status(pool: &PgPool, id: Uuid) -> Result<Status, sqlx::Error> {
    let row = sqlx::query(r#"SELECT * FROM "ScheduledMaintenanceExternalCalendar" WHERE _id = $1"#)
        .bind(id)
        .fetch_one(pool)
        .await?;
    Ok(Status {
        last_read_at: row.try_get("lastReadAt")?,
        last_read_attempt_at: row.try_get("lastReadAttemptAt")?,
        last_read_error: row.try_get("lastReadError")?,
        last_read_http_status: row.try_get("lastReadHttpStatus")?,
        next_read_at: row.try_get("nextReadAt")?,
        event_count: row.try_get("eventCount")?,
        has_more_events: row.try_get("hasMoreEvents")?,
        content_digest: row.try_get("contentDigest")?,
    })
}

type EventRow = (Uuid, Option<String>, DateTime<Utc>, DateTime<Utc>, bool);

async fn events(pool: &PgPool, id: Uuid) -> Result<Vec<EventRow>, sqlx::Error> {
    sqlx::query_as(
        r#"SELECT _id, title, "startsAt", "endsAt", "isAllDay"
           FROM "ScheduledMaintenanceExternalCalendarEvent"
           WHERE "scheduledMaintenanceExternalCalendarId" = $1
           ORDER BY "startsAt", title"#,
    )
    .bind(id)
    .fetch_all(pool)
    .await
}

/// The titles and starts of a calendar's events.
async fn drawn(pool: &PgPool, id: Uuid) -> Result<Vec<(String, DateTime<Utc>)>, sqlx::Error> {
    let events = events(pool, id).await?;
    Ok(events
        .into_iter()
        .map(|(_, title, starts_at, ..)| (title.unwrap_or_default(), starts_at))
        .collect())
}

fn ics(at: DateTime<Utc>) -> String {
    at.format("%Y%m%dT%H%M%SZ").to_string()
}

/// A calendar whose weekly event started five weeks ago and goes on, the next time called off and
/// the one after it moved by a day, and a holiday in a month.
fn weekly(now: DateTime<Utc>) -> String {
    let first = now - Span::weeks(5);
    let at = |weeks| first + Span::weeks(weeks);
    let holiday = (now + Span::days(30)).date_naive();
    [
        "BEGIN:VCALENDAR".to_string(),
        "VERSION:2.0".to_string(),
        "BEGIN:VEVENT".to_string(),
        "UID:freeze".to_string(),
        "SUMMARY:Change freeze".to_string(),
        format!("DTSTART:{}", ics(first)),
        "DURATION:PT2H".to_string(),
        "RRULE:FREQ=WEEKLY;COUNT=10".to_string(),
        format!("EXDATE:{}", ics(at(6))),
        "END:VEVENT".to_string(),
        "BEGIN:VEVENT".to_string(),
        "UID:freeze".to_string(),
        "SUMMARY:Change freeze (moved)".to_string(),
        format!("RECURRENCE-ID:{}", ics(at(7))),
        format!("DTSTART:{}", ics(at(7) + Span::days(1))),
        "DURATION:PT1H".to_string(),
        "END:VEVENT".to_string(),
        "BEGIN:VEVENT".to_string(),
        "UID:holiday".to_string(),
        "SUMMARY:Public holiday".to_string(),
        format!("DTSTART;VALUE=DATE:{}", holiday.format("%Y%m%d")),
        "END:VEVENT".to_string(),
        "END:VCALENDAR".to_string(),
    ]
    .join("\r\n")
}

fn close(a: Option<DateTime<Utc>>, b: DateTime<Utc>) -> bool {
    a.is_some_and(|a| (a - b).num_seconds().abs() < 60)
}

/// The job reads the calendars that are on and due: each repeating event once for each time it
/// happens, its exceptions aside, and what the read found on the calendar.
#[tokio::test]
async fn due_calendars_are_read_with_every_time_their_events_happen() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (calendars, address) = Calendars::serve().await?;
    let project = create_project(&pool).await?;
    let now = Utc::now().trunc_subsecs(0);
    calendars.answer("/weekly.ics", Answer::Text(weekly(now)));
    let link = format!("{address}/weekly.ics");
    // A link is stored encrypted.
    let due = calendar(&pool, project, &encrypt(&link, &secrets().current)).await?;
    let never_read = calendar(&pool, project, &link).await?;
    set(&pool, never_read, r#""nextReadAt" = NULL"#).await?;
    let off = calendar(&pool, project, &link).await?;
    set(&pool, off, r#""isEnabled" = FALSE"#).await?;
    let not_due = calendar(&pool, project, &link).await?;
    set(
        &pool,
        not_due,
        r#""nextReadAt" = NOW() + INTERVAL '5 minutes'"#,
    )
    .await?;

    let reader = reader(&pool);
    assert_eq!(reader.read_due_calendars(&JobDeadline::none()).await?, 2);
    assert_eq!(calendars.times_asked("/weekly.ics"), 2);

    let first = now - Span::weeks(5);
    let mut expected: Vec<(String, DateTime<Utc>)> = (0..10)
        .filter(|week| ![6, 7].contains(week))
        .map(|week| ("Change freeze".to_string(), first + Span::weeks(week)))
        .collect();
    expected.push((
        "Change freeze (moved)".to_string(),
        first + Span::weeks(7) + Span::days(1),
    ));
    let holiday = (now + Span::days(30))
        .date_naive()
        .and_time(chrono::NaiveTime::MIN);
    expected.push(("Public holiday".to_string(), holiday.and_utc()));
    expected.sort_by_key(|(_, starts_at)| *starts_at);
    for id in [due, never_read] {
        assert_eq!(drawn(&pool, id).await?, expected);
        let status = status(&pool, id).await?;
        assert!(close(status.last_read_at, now), "{status:?}");
        assert_eq!(status.last_read_attempt_at, status.last_read_at);
        assert_eq!(status.last_read_error, None);
        assert_eq!(status.last_read_http_status, None);
        assert_eq!(
            status.next_read_at,
            status.last_read_at.map(|at| at + Span::minutes(15))
        );
        assert_eq!(status.event_count, 10);
        assert!(!status.has_more_events);
        assert!(status.content_digest.is_some());
    }
    let rows = events(&pool, due).await?;
    for (_, title, starts_at, ends_at, is_all_day) in &rows {
        let (lasts, all_day) = match title.as_deref() {
            Some("Change freeze") => (Span::hours(2), false),
            Some("Change freeze (moved)") => (Span::hours(1), false),
            _ => (Span::days(1), true),
        };
        assert_eq!(
            (*ends_at - *starts_at, *is_all_day),
            (lasts, all_day),
            "{title:?}"
        );
    }
    for id in [off, not_due] {
        assert_eq!(drawn(&pool, id).await?, []);
        assert_eq!(status(&pool, id).await?.last_read_attempt_at, None);
    }

    // It says who it is, and what it can read.
    let asked = calendars.asked.lock().first().cloned().ok_or("asked")?.1;
    let sent = |name: header::HeaderName| asked.get(name).and_then(|value| value.to_str().ok());
    assert!(sent(header::USER_AGENT).is_some_and(|agent| agent.starts_with("OneUptime/")));
    assert!(sent(header::ACCEPT).is_some_and(|accept| accept.starts_with("text/calendar")));

    // The same text is not worked out and written again.
    set(
        &pool,
        due,
        r#""nextReadAt" = NOW(), "lastReadError" = 'Timeout'"#,
    )
    .await?;
    assert_eq!(reader.read_due_calendars(&JobDeadline::none()).await?, 1);
    assert_eq!(events(&pool, due).await?, rows);
    let again = status(&pool, due).await?;
    assert_eq!((again.last_read_error, again.event_count), (None, 10));

    // Another text's events take the place of the old ones.
    let fewer = weekly(now).replace("COUNT=10", "COUNT=6");
    calendars.answer("/weekly.ics", Answer::Text(fewer));
    set(&pool, due, r#""nextReadAt" = NOW()"#).await?;
    reader.read_due_calendars(&JobDeadline::none()).await?;
    assert_eq!(events(&pool, due).await?.len(), 7);
    assert_eq!(status(&pool, due).await?.event_count, 7);
    Ok(())
}

/// A read that fails keeps the events of the last good one, says why as the Dashboard reads it,
/// and is tried again an hour on at the earliest.
#[tokio::test]
async fn a_failed_read_keeps_the_last_good_events() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (calendars, address) = Calendars::serve().await?;
    let project = create_project(&pool).await?;
    let now = Utc::now().trunc_subsecs(0);
    let reader = reader(&pool);
    let never = "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:never\r\nDTSTART:00010101T090000Z\r\nRRULE:FREQ=HOURLY;BYMONTH=2;BYMONTHDAY=30\r\nEND:VEVENT\r\nEND:VCALENDAR";
    for (answer, error, http_status) in [
        (Answer::Status(404), "NotFound", Some(404)),
        (Answer::Status(403), "AccessDenied", Some(403)),
        (Answer::Status(503), "ServerError", Some(503)),
        (
            Answer::Text("<html>Sign in</html>".to_string()),
            "NotACalendar",
            None,
        ),
        (Answer::Text(never.to_string()), "TooComplex", None),
    ] {
        calendars.answer("/a.ics", Answer::Text(weekly(now)));
        let id = calendar(&pool, project, &format!("{address}/a.ics")).await?;
        reader.read_due_calendars(&JobDeadline::none()).await?;
        let (held, good) = (events(&pool, id).await?, status(&pool, id).await?);
        assert_eq!(held.len(), 10);

        calendars.answer("/a.ics", answer);
        set(&pool, id, r#""nextReadAt" = NOW()"#).await?;
        reader.read_due_calendars(&JobDeadline::none()).await?;
        assert_eq!(events(&pool, id).await?, held, "{error}");
        let failed = status(&pool, id).await?;
        assert_eq!(failed.last_read_error.as_deref(), Some(error));
        assert_eq!(failed.last_read_http_status, http_status, "{error}");
        assert_eq!(failed.last_read_at, good.last_read_at, "{error}");
        assert_eq!(
            failed.next_read_at,
            failed.last_read_attempt_at.map(|at| at + Span::hours(1)),
            "{error}"
        );
        assert_eq!(failed.event_count, 10, "{error}");
        set(&pool, id, r#""isEnabled" = FALSE"#).await?;
    }
    Ok(())
}

/// The job as the worker runs it: a link to the server's own machine is none it may read.
#[tokio::test]
async fn the_job_reads_no_address_of_its_own_machine() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (calendars, address) = Calendars::serve().await?;
    let project = create_project(&pool).await?;
    let id = calendar(&pool, project, &format!("{address}/a.ics")).await?;
    let (deps, _cache) = deps(&pool, Vec::new());
    let result = run_job(&deps, JOB, JobDeadline::none()).await?;
    assert!(result.summary.contains('1'), "{}", result.summary);
    assert_eq!(calendars.times_asked("/a.ics"), 0);
    let status = status(&pool, id).await?;
    assert_eq!(status.last_read_error.as_deref(), Some("NotAllowed"));
    assert_eq!(status.last_read_http_status, None);
    Ok(())
}

/// Read now reads a calendar that is on, whenever its next read is due, but not twice within half
/// a minute, and not one another reader has.
#[tokio::test]
async fn read_now_reads_a_calendar_at_once() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (calendars, address) = Calendars::serve().await?;
    let project = create_project(&pool).await?;
    let now = Utc::now().trunc_subsecs(0);
    calendars.answer("/a.ics", Answer::Text(weekly(now)));
    let id = calendar(&pool, project, &format!("{address}/a.ics")).await?;
    set(&pool, id, r#""nextReadAt" = NOW() + INTERVAL '10 minutes'"#).await?;
    let reader = reader(&pool);
    reader.read_now(id).await?;
    assert_eq!(events(&pool, id).await?.len(), 10);
    assert!(close(status(&pool, id).await?.last_read_at, now));

    assert!(matches!(
        reader.read_now(id).await,
        Err(ReadNowError::TooSoon)
    ));
    set(
        &pool,
        id,
        r#""lastReadAttemptAt" = NOW() - INTERVAL '31 seconds'"#,
    )
    .await?;
    reader.read_now(id).await?;
    assert_eq!(calendars.times_asked("/a.ics"), 2);

    // A read that fails is written on the calendar, and is no failure of Read now.
    calendars.answer("/a.ics", Answer::Status(410));
    set(&pool, id, r#""lastReadAttemptAt" = NULL"#).await?;
    reader.read_now(id).await?;
    let failed = status(&pool, id).await?;
    assert_eq!(failed.last_read_error.as_deref(), Some("NotFound"));
    assert_eq!(failed.last_read_http_status, Some(410));

    set(
        &pool,
        id,
        r#""lastReadAttemptAt" = NULL, "isEnabled" = FALSE"#,
    )
    .await?;
    assert!(matches!(
        reader.read_now(id).await,
        Err(ReadNowError::TurnedOff)
    ));
    set(&pool, id, r#""isEnabled" = TRUE, "deletedAt" = NOW()"#).await?;
    assert!(matches!(
        reader.read_now(id).await,
        Err(ReadNowError::NotFound)
    ));
    assert!(matches!(
        reader.read_now(Uuid::new_v4()).await,
        Err(ReadNowError::NotFound)
    ));
    assert_eq!(calendars.times_asked("/a.ics"), 3);
    Ok(())
}

/// A link that takes the place of another while that one is read is read next, whatever the old one
/// answered: nothing of that read is written on the calendar.
#[tokio::test]
async fn a_link_replaced_while_it_is_read_is_read_next() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (calendars, address) = Calendars::serve().await?;
    let project = create_project(&pool).await?;
    let now = Utc::now().trunc_subsecs(0);
    let reader = reader(&pool);
    calendars.answer("/new.ics", Answer::Text(weekly(now)));
    for (what, answer) in [
        ("the same events", Answer::Text(weekly(now))),
        ("others", Answer::Text(weekly(now + Span::hours(1)))),
        ("a failure", Answer::Status(404)),
    ] {
        calendars.answer("/old.ics", Answer::Text(weekly(now)));
        let id = calendar(&pool, project, &format!("{address}/old.ics")).await?;
        reader.read_now(id).await?;
        set(&pool, id, r#""lastReadAttemptAt" = NULL"#).await?;

        // What saving a new link leaves of the old one.
        let replaced = format!(
            r#"DELETE FROM "ScheduledMaintenanceExternalCalendarEvent"
               WHERE "scheduledMaintenanceExternalCalendarId" = '{id}';
               UPDATE "ScheduledMaintenanceExternalCalendar"
               SET "calendarUrl" = '{address}/new.ics', "nextReadAt" = NOW(), "lastReadAt" = NULL,
                   "contentDigest" = NULL, "eventCount" = 0
               WHERE _id = '{id}';"#
        );
        let answer = Answer::After(pool.clone(), replaced, Box::new(answer));
        calendars.answer("/old.ics", answer);
        reader.read_now(id).await?;
        assert_eq!(events(&pool, id).await?.len(), 0, "{what}");
        let left = status(&pool, id).await?;
        assert_eq!(
            (left.last_read_at, left.last_read_error, left.content_digest),
            (None, None, None),
            "{what}"
        );

        let read = reader.read_due_calendars(&JobDeadline::none()).await?;
        assert_eq!(read, 1, "{what}");
        assert_eq!(events(&pool, id).await?.len(), 10, "{what}");
        set(&pool, id, r#""isEnabled" = FALSE"#).await?;
    }
    assert_eq!(calendars.times_asked("/new.ics"), 3);
    Ok(())
}

/// Two readers that reach a calendar together: one reads it.
#[tokio::test]
async fn one_of_two_readers_reads_a_calendar() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (calendars, address) = Calendars::serve().await?;
    let project = create_project(&pool).await?;
    calendars.answer("/a.ics", Answer::Text(weekly(Utc::now())));
    for _ in 0..8 {
        calendar(&pool, project, &format!("{address}/a.ics")).await?;
    }
    let reader = reader(&pool);
    let deadline = JobDeadline::none();
    let (one, other) = tokio::join!(
        reader.read_due_calendars(&deadline),
        reader.read_due_calendars(&deadline)
    );
    assert_eq!(one? + other?, 8);
    assert_eq!(calendars.times_asked("/a.ics"), 8);
    Ok(())
}

fn failure(
    error: CalendarReadError,
    http_status: Option<u16>,
) -> Result<String, CalendarReadFailure> {
    Err(CalendarReadFailure { error, http_status })
}

/// A link's redirects are followed, three at most, each checked as the first address was; a
/// compressed calendar is read, and one larger than 5 MiB once decompressed is not.
#[tokio::test]
async fn a_link_is_followed_to_its_calendar() -> TestResult {
    let (calendars, address) = Calendars::serve().await?;
    let access = local_access();
    let text = weekly(Utc::now());
    let get = |path: &'static str| {
        let (link, access) = (format!("{address}{path}"), access.clone());
        async move { fetch_calendar(&link, &access).await }
    };
    calendars.answer("/a.ics", Answer::Text(text.clone()));
    for (from, to) in [("/1", "/a.ics"), ("/2", "/1"), ("/3", "/2"), ("/4", "/3")] {
        calendars.answer(from, Answer::Redirect(to.to_string()));
    }
    assert_eq!(get("/3").await, Ok(text.clone()));
    assert_eq!(
        get("/4").await,
        failure(CalendarReadError::TooManyRedirects, None)
    );
    calendars.answer("/file", Answer::Redirect("file:///etc/passwd".to_string()));
    assert_eq!(
        get("/file").await,
        failure(CalendarReadError::ServerError, Some(302))
    );
    // A redirect to an address no link may read.
    let metadata = "http://169.254.169.254/latest/meta-data/".to_string();
    calendars.answer("/metadata", Answer::Redirect(metadata));
    assert_eq!(
        get("/metadata").await,
        failure(CalendarReadError::NotAllowed, None)
    );

    let gzip = |bytes: &[u8]| -> Result<Vec<u8>, std::io::Error> {
        let mut encoder = GzEncoder::new(Vec::new(), Compression::best());
        encoder.write_all(bytes)?;
        encoder.finish()
    };
    calendars.answer("/a.ics.gz", Answer::Gzip(gzip(text.as_bytes())?));
    assert_eq!(get("/a.ics.gz").await, Ok(text));
    let bomb = vec![b' '; 5 * 1024 * 1024 + 1];
    calendars.answer("/bomb", Answer::Gzip(gzip(&bomb)?));
    assert_eq!(
        get("/bomb").await,
        failure(CalendarReadError::TooLarge, None)
    );

    assert_eq!(
        get("/gone").await,
        failure(CalendarReadError::NotFound, Some(404))
    );
    Ok(())
}

/// A link to nowhere, and one to an address no link may read, as any server reads them.
#[tokio::test]
async fn a_link_that_cannot_be_read_says_why() -> TestResult {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let closed = listener.local_addr()?;
    drop(listener);
    assert_eq!(
        fetch_calendar(&format!("http://{closed}/a.ics"), &local_access()).await,
        failure(CalendarReadError::Unreachable, None)
    );
    let name = "http://calendar.invalid/a.ics";
    assert_eq!(
        fetch_calendar(name, &local_access()).await,
        failure(CalendarReadError::Unreachable, None)
    );
    let access = LinkAccess::from_env(&EnvSource::new(), false);
    for link in ["http://127.0.0.1/a.ics", "http://[::1]/a.ics", "not a link"] {
        assert_eq!(
            fetch_calendar(link, &access).await,
            failure(CalendarReadError::NotAllowed, None),
            "{link}"
        );
    }
    // A server's own network: its own to read, but not OneUptime Cloud's.
    let cloud = LinkAccess::from_env(&EnvSource::new(), true);
    assert_eq!(
        fetch_calendar("http://10.255.255.1/a.ics", &cloud).await,
        failure(CalendarReadError::NotAllowed, None)
    );
    assert!(access.policy.allow_private_networks);
    Ok(())
}

/// A server that never answers is given up on.
#[tokio::test]
async fn a_server_that_never_answers_is_given_up_on() -> TestResult {
    let (calendars, address) = Calendars::serve().await?;
    calendars.answer("/a.ics", Answer::Never);
    let link = format!("{address}/a.ics");
    let reading = tokio::spawn(async move { fetch_calendar(&link, &local_access()).await });
    while calendars.times_asked("/a.ics") == 0 {
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    tokio::time::pause();
    assert_eq!(reading.await?, failure(CalendarReadError::Timeout, None));
    Ok(())
}
