//! A Cursor team's connection (Node's `CursorAdminClient` and `CursorConnector`) against a fake
//! Admin API on a test's own clock: the key in Basic authentication and never in an error, the
//! requests paced under Cursor's limits and a rate limit waited out once, the hours a read plans
//! from where the last one got to, the usage events added up by hour, person, model and service
//! account, a range read newest first in pieces that each count only once read in full, the
//! team's people counted once a day, and a test that adds up a week or counts a busy one. Then a
//! read over PostgreSQL and ClickHouse: the hours kept as metrics by the hour, what the account
//! used over its past week said on the connection, a read the request bound stops partial and
//! continued, and nothing written twice.

use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, SecondsFormat, Utc};
use ou_ai::llm_connections::chats::{parse_time, PendingWindow, PullState};
use ou_ai::llm_connections::cursor::{
    self, plan, subtract_window, to_records, CursorAdminClient, Pacing, CURSOR_EVENTS_PAGE_SIZE,
};
use ou_ai::llm_connections::error::FailureKind;
use ou_ai::llm_connections::read::{read_connection, ReadStatus, ReadStores};
use ou_ai::llm_connections::test_results::TestStatus;
use ou_ai::llm_connections::usage::UsageWindow;
use ou_ai::llm_connections::{validate_settings, TestedProvider};
use ou_db_pg::{InteractionProps, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_security_connectors::testing::{answer, json_of, path_of, FakeApi};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const KEY: &str = "crsr_0123456789abcdefghij0123456789abcdefghij";
const HOUR_MS: i64 = 60 * 60 * 1000;

fn at(text: &str) -> DateTime<Utc> {
    parse_time(text).unwrap_or_default()
}

fn ms(text: &str) -> i64 {
    at(text).timestamp_millis()
}

fn object(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

fn settings() -> Result<ou_ai::llm_connections::Settings, String> {
    validate_settings(
        TestedProvider::Cursor,
        Map::new(),
        object(json!({ "apiKey": KEY })),
        true,
    )
}

/// The test's clock: the client's pacing and a read's time bound go by it, and a wait moves it
/// on instead of waiting.
#[derive(Debug)]
struct TestClock {
    now: AtomicI64,
    sleeps: Mutex<Vec<i64>>,
}

impl TestClock {
    fn at(text: &str) -> Self {
        Self {
            now: AtomicI64::new(ms(text)),
            sleeps: Mutex::new(Vec::new()),
        }
    }
}

#[async_trait]
impl Pacing for TestClock {
    fn now_ms(&self) -> i64 {
        self.now.load(Ordering::SeqCst)
    }

    async fn sleep(&self, ms: i64) {
        self.sleeps.lock().push(ms);
        self.now.fetch_add(ms.max(0), Ordering::SeqCst);
    }
}

fn event(at_ms: i64, email: &str, model: &str, input: f64, output: f64, cents: f64) -> Value {
    json!({
        "timestamp": at_ms.to_string(),
        "userEmail": email,
        "model": model,
        "kind": "Usage-based",
        "tokenUsage": { "inputTokens": input, "outputTokens": output,
                        "cacheReadTokens": 0, "cacheWriteTokens": 0, "totalCents": cents },
    })
}

/// Cursor's Admin API over a list of events: newest first, both bounds inclusive, a page of
/// `CURSOR_EVENTS_PAGE_SIZE`; the members and their active days.
fn team(events: Arc<Mutex<Vec<Value>>>) -> Arc<FakeApi> {
    FakeApi::new(move |request, _| {
        let expected = format!(
            "Basic {}",
            base64::Engine::encode(
                &base64::engine::general_purpose::STANDARD,
                format!("{KEY}:")
            )
        );
        if request.header_value("Authorization") != Some(expected.as_str()) {
            return Ok(answer(
                401,
                &json!({ "error": "Unauthorized", "message": "Invalid API key" }),
            ));
        }
        let body = json_of(request);
        Ok(match path_of(request).as_str() {
            "/teams/members" => answer(
                200,
                &json!({ "teamMembers": [
                { "id": "u1", "email": "ana@sysnetix.com", "isRemoved": false },
                { "id": "u2", "email": "Bob@sysnetix.com", "isRemoved": false },
                { "id": "u3", "email": "gone@sysnetix.com", "isRemoved": true }
            ] }),
            ),
            "/teams/daily-usage-data" => answer(
                200,
                &json!({
                    "data": [
                        { "email": "ana@sysnetix.com", "isActive": true },
                        { "email": "bob@sysnetix.com", "isActive": false }
                    ],
                    "pagination": { "page": 1, "totalPages": 1, "hasNextPage": false }
                }),
            ),
            "/teams/filtered-usage-events" => {
                let start = body["startDate"].as_i64().unwrap_or(0);
                let end = body["endDate"].as_i64().unwrap_or(0);
                let page = body["page"].as_u64().unwrap_or(1).max(1);
                let size = body["pageSize"]
                    .as_u64()
                    .unwrap_or(CURSOR_EVENTS_PAGE_SIZE)
                    .max(1);
                let mut matching: Vec<Value> = events
                    .lock()
                    .iter()
                    .filter(|event| {
                        let time = event["timestamp"]
                            .as_str()
                            .and_then(|t| t.parse::<i64>().ok())
                            .unwrap_or(0);
                        time >= start && time <= end
                    })
                    .cloned()
                    .collect();
                matching.sort_by_key(|event| {
                    std::cmp::Reverse(
                        event["timestamp"]
                            .as_str()
                            .and_then(|t| t.parse::<i64>().ok())
                            .unwrap_or(0),
                    )
                });
                let total = matching.len() as u64;
                let pages = total.div_ceil(size).max(1);
                let slice: Vec<Value> = matching
                    .into_iter()
                    .skip(usize::try_from((page - 1) * size).unwrap_or(usize::MAX))
                    .take(usize::try_from(size).unwrap_or(usize::MAX))
                    .collect();
                answer(
                    200,
                    &json!({
                        "totalUsageEventsCount": total,
                        "pagination": { "numPages": pages, "currentPage": page, "pageSize": size,
                                        "hasNextPage": page < pages, "hasPreviousPage": page > 1 },
                        "usageEvents": slice,
                    }),
                )
            }
            other => answer(
                404,
                &json!({ "error": "Not Found", "message": format!("no {other}") }),
            ),
        })
    })
}

fn window(start: &str, end: &str) -> UsageWindow {
    UsageWindow {
        start_day: at(start),
        end_day: at(end),
    }
}

#[test]
fn a_first_read_queues_its_backfill_and_a_later_one_the_hours_since_with_three_before() {
    let now = at("2026-10-19T15:30:00Z");
    let first = plan(now, &PullState::default(), 30);
    assert_eq!(
        first.window,
        window("2026-09-20T00:00:00Z", "2026-10-19T15:00:00Z")
    );
    assert_eq!(first.queued_through, at("2026-10-19T15:00:00Z"));
    assert!(first.count_members);
    assert_eq!(first.today, "2026-10-19");
    // Yesterday is settled once 06:00 has passed; it lies inside the backfill already.
    assert_eq!(
        first.settled_day.as_deref(),
        Some("2026-10-18T00:00:00.000Z")
    );

    let state = PullState {
        window_end: Some("2026-10-19T12:00:00.000Z".to_string()),
        pending_windows: vec![PendingWindow {
            start: "2026-09-20T00:00:00.000Z".to_string(),
            end: "2026-10-01T00:00:00.000Z".to_string(),
        }],
        settled_day: Some("2026-10-18T00:00:00.000Z".to_string()),
        members_day: Some("2026-10-19".to_string()),
        ..PullState::default()
    };
    let later = plan(now, &state, 30);
    // The newest range first: the hours since the last read, three before them read again.
    assert_eq!(
        later.pending,
        vec![
            window("2026-10-19T09:00:00Z", "2026-10-19T15:00:00Z"),
            window("2026-09-20T00:00:00Z", "2026-10-01T00:00:00Z"),
        ]
    );
    assert_eq!(later.window, later.pending[0]);
    assert!(!later.count_members);

    // Everything read: "Read now" reads the last few hours again.
    let read = PullState {
        window_end: Some("2026-10-19T15:00:00.000Z".to_string()),
        settled_day: Some("2026-10-18T00:00:00.000Z".to_string()),
        ..PullState::default()
    };
    assert_eq!(
        plan(now, &read, 30).window,
        window("2026-10-19T12:00:00Z", "2026-10-19T15:00:00Z")
    );
    // A day is read again in full once 06:00 of the next has passed.
    let morning = plan(at("2026-10-20T07:00:00Z"), &read, 30);
    assert!(morning
        .pending
        .contains(&window("2026-10-19T00:00:00Z", "2026-10-20T07:00:00Z")));
    assert_eq!(
        morning.settled_day.as_deref(),
        Some("2026-10-19T00:00:00.000Z")
    );
    // What is left after a read: the part it read taken out.
    assert_eq!(
        subtract_window(
            &later.pending,
            window("2026-10-19T12:00:00Z", "2026-10-19T15:00:00Z")
        ),
        vec![
            window("2026-10-19T09:00:00Z", "2026-10-19T12:00:00Z"),
            window("2026-09-20T00:00:00Z", "2026-10-01T00:00:00Z"),
        ]
    );
}

#[test]
fn events_add_up_by_hour_person_model_and_service_account() {
    let hour = ms("2026-10-19T14:00:00Z");
    let events: Vec<Map<String, Value>> = [
        json!({ "timestamp": (hour + 60_000).to_string(), "userEmail": "ana@sysnetix.com",
                "model": "claude-4.5-sonnet", "chargedCents": 1.5,
                "tokenUsage": { "inputTokens": 100, "outputTokens": 20, "cacheReadTokens": 40,
                                "cacheWriteTokens": 10, "totalCents": 9 } }),
        json!({ "timestamp": hour + 120_000, "userEmail": "ana@sysnetix.com",
                "model": "claude-4.5-sonnet",
                "tokenUsage": { "inputTokens": 50, "outputTokens": 5, "totalCents": 0.5 } }),
        json!({ "timestamp": (hour + HOUR_MS).to_string(), "userEmail": "", "model": "gpt-5",
                "serviceAccountName": "ci-bot", "chargedCents": null,
                "tokenUsage": { "inputTokens": 10, "totalCents": 2 } }),
        json!({ "userEmail": "nobody@sysnetix.com", "model": "gpt-5" }),
    ]
    .into_iter()
    .map(object)
    .collect();
    let (records, skipped) = to_records(&events, None);
    assert_eq!(skipped, 1);
    assert_eq!(records.len(), 2);
    let ana = records
        .iter()
        .find(|record| record.person == "ana@sysnetix.com")
        .cloned()
        .unwrap_or_else(|| records[0].clone());
    assert_eq!(ana.day, at("2026-10-19T14:00:00Z"));
    // An event's input counts its cache reads and writes; its cost is what Cursor charged.
    assert_eq!(ana.input_tokens, 200.0);
    assert_eq!(
        (ana.cache_read_tokens, ana.cache_write_tokens),
        (40.0, 10.0)
    );
    assert_eq!(ana.output_tokens, 25.0);
    assert_eq!(ana.requests, Some(2.0));
    assert_eq!(ana.cost_usd, Some(0.02));
    let bot = records
        .iter()
        .find(|record| record.api_key == "ci-bot")
        .cloned()
        .unwrap_or_else(|| records[1].clone());
    assert_eq!(bot.day, at("2026-10-19T15:00:00Z"));
    // No charge said: the model's cost.
    assert_eq!(bot.cost_usd, Some(0.02));
}

#[tokio::test]
async fn the_key_goes_in_basic_authentication_and_a_refusal_says_what_to_do_without_it(
) -> TestResult {
    let clock = TestClock::at("2026-10-19T15:30:00Z");
    let api = team(Arc::new(Mutex::new(Vec::new())));
    let mut client = CursorAdminClient::new(api.as_ref(), KEY, None, &clock, None)?;
    client.list_members().await?;
    client.list_members().await?;
    let requests = api.requests();
    assert_eq!(requests[0].url, "https://api.cursor.com/teams/members");
    assert!(requests[0]
        .header_value("Authorization")
        .is_some_and(|value| value.starts_with("Basic ")));
    // The second request to an endpoint waits for its turn.
    assert_eq!(*clock.sleeps.lock(), vec![3500]);

    let refused = FakeApi::new(|_, _| {
        Ok(answer(
            401,
            &json!({ "error": "Unauthorized", "message": format!("Invalid API key {KEY}") }),
        ))
    });
    let result =
        cursor::test_connection(&settings()?, refused.as_ref(), Utc::now(), None, &clock).await;
    assert_eq!(result.status, TestStatus::Fail);
    assert_eq!(result.failure_kind, Some(FailureKind::Authentication));
    assert!(
        result
            .message
            .starts_with("Cursor did not accept the key for the team members request (HTTP 401"),
        "{}",
        result.message
    );
    assert!(!serde_json::to_string(&result)?.contains(KEY));

    // A rate limit is waited out once, when the read's deadline leaves room for it.
    let limited = FakeApi::new(|_, before| {
        Ok(if before == 0 {
            answer(
                429,
                &json!({ "code": "error", "message": "Rate limit exceeded" }),
            )
        } else {
            answer(200, &json!({ "teamMembers": [] }))
        })
    });
    let clock = TestClock::at("2026-10-19T15:30:00Z");
    let deadline = clock.now_ms() + 4 * 60 * 1000;
    let mut client = CursorAdminClient::new(limited.as_ref(), KEY, None, &clock, Some(deadline))?;
    assert!(client.list_members().await?.is_empty());
    assert!(client.was_rate_limited());
    assert!(clock.sleeps.lock().contains(&60_000));
    // A key with a space in it is refused before Cursor is asked.
    assert!(validate_settings(
        TestedProvider::Cursor,
        Map::new(),
        object(json!({ "apiKey": "crsr_abc def" })),
        true
    )
    .is_err_and(|message| message.contains("space")));
    Ok(())
}

#[tokio::test]
async fn a_read_adds_up_its_hours_newest_first_and_counts_the_team_once_a_day() -> TestResult {
    let events = Arc::new(Mutex::new(vec![
        event(
            ms("2026-10-19T14:10:00Z"),
            "ana@sysnetix.com",
            "claude-4.5-sonnet",
            100.0,
            20.0,
            3.0,
        ),
        event(
            ms("2026-10-19T14:20:00Z"),
            "ana@sysnetix.com",
            "claude-4.5-sonnet",
            60.0,
            0.0,
            1.0,
        ),
        event(
            ms("2026-10-19T13:05:00Z"),
            "bob@sysnetix.com",
            "gpt-5",
            10.0,
            5.0,
            0.5,
        ),
        // The hour in progress waits for the next read.
        event(
            ms("2026-10-19T15:10:00Z"),
            "ana@sysnetix.com",
            "gpt-5",
            999.0,
            0.0,
            9.0,
        ),
    ]));
    let api = team(Arc::clone(&events));
    let clock = TestClock::at("2026-10-19T15:30:00Z");
    let state = PullState {
        window_end: Some("2026-10-19T12:00:00.000Z".to_string()),
        settled_day: Some("2026-10-18T00:00:00.000Z".to_string()),
        ..PullState::default()
    };
    let fetched = cursor::fetch_usage(
        api.as_ref(),
        &settings()?,
        &state,
        at("2026-10-19T15:30:00Z"),
        &clock,
        None,
    )
    .await?;
    assert!(fetched.complete);
    assert_eq!(
        fetched.covered_window,
        window("2026-10-19T09:00:00Z", "2026-10-19T15:00:00Z")
    );
    assert_eq!(fetched.records.len(), 2);
    let input: f64 = fetched
        .records
        .iter()
        .map(|record| record.input_tokens)
        .sum();
    assert_eq!(input, 170.0);
    // The members who are not removed, and those active in the past week.
    assert_eq!(
        (fetched.members, fetched.active_members),
        (Some(2), Some(1))
    );
    assert_eq!(
        fetched.next_state.to_value(),
        json!({ "windowEnd": "2026-10-19T15:00:00.000Z",
                "settledDay": "2026-10-18T00:00:00.000Z", "membersDay": "2026-10-19" })
    );
    // The range asked for, both bounds inclusive, in one piece.
    let asked: Vec<Value> = api
        .requests()
        .iter()
        .filter(|request| path_of(request) == "/teams/filtered-usage-events")
        .map(json_of)
        .collect();
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0]["startDate"], json!(ms("2026-10-19T09:00:00Z")));
    assert_eq!(asked[0]["endDate"], json!(ms("2026-10-19T15:00:00Z") - 1));

    // Counted today: the next read does not count them again.
    let again = cursor::fetch_usage(
        api.as_ref(),
        &settings()?,
        &fetched.next_state,
        at("2026-10-19T15:45:00Z"),
        &clock,
        None,
    )
    .await?;
    assert_eq!(again.members, None);
    assert_eq!(again.next_state.members_day.as_deref(), Some("2026-10-19"));
    Ok(())
}

#[tokio::test]
async fn a_busy_range_is_read_in_shorter_pieces_and_the_request_bound_stops_between_them(
) -> TestResult {
    // 40 pages over three hours: more than a piece takes, so the hours are read one at a time.
    let mut many = Vec::new();
    for hour in 0..3 {
        for index in 0..(CURSOR_EVENTS_PAGE_SIZE as i64 * 40 / 3) {
            many.push(event(
                ms("2026-10-19T12:00:00Z") + hour * HOUR_MS + index,
                "ana@sysnetix.com",
                "gpt-5",
                1.0,
                0.0,
                0.0,
            ));
        }
    }
    let api = team(Arc::new(Mutex::new(many)));
    let clock = TestClock::at("2026-10-19T15:30:00Z");
    let mut client = CursorAdminClient::new(api.as_ref(), KEY, None, &clock, None)?;
    let read = cursor::read_events(
        &mut client,
        window("2026-10-19T12:00:00Z", "2026-10-19T15:00:00Z"),
        20,
        clock.now_ms() + 4 * 60 * 1000,
        &clock,
    )
    .await?;
    // The newest hour read in full; the bound stopped the read before the next one.
    assert!(!read.complete);
    assert_eq!(read.covered_start, at("2026-10-19T14:00:00Z"));
    let requests: f64 = read
        .records
        .iter()
        .filter_map(|record| record.requests)
        .sum();
    assert_eq!(requests, (CURSOR_EVENTS_PAGE_SIZE as i64 * 40 / 3) as f64);
    Ok(())
}

#[tokio::test]
async fn a_test_adds_up_the_week_with_the_teams_members_or_counts_a_busy_one() -> TestResult {
    let now = at("2026-10-19T15:30:00Z");
    let events = Arc::new(Mutex::new(vec![event(
        ms("2026-10-18T10:00:00Z"),
        "ana@sysnetix.com",
        "claude-4.5-sonnet",
        1000.0,
        100.0,
        25.0,
    )]));
    let api = team(Arc::clone(&events));
    let clock = TestClock::at("2026-10-19T15:30:00Z");
    let result = cursor::test_connection(&settings()?, api.as_ref(), now, None, &clock).await;
    assert_eq!(result.status, TestStatus::Pass, "{result:?}");
    let counts = serde_json::to_value(&result)?["counts"].clone();
    assert_eq!(counts["members"], json!(2));
    assert_eq!(counts["inputTokens"], json!(1000.0));
    assert_eq!(counts["costUsd"], json!(0.25));
    assert_eq!(counts["people"], json!(1));

    // More than five pages: the week's requests counted, not added up.
    let mut busy = Vec::new();
    for index in 0..(CURSOR_EVENTS_PAGE_SIZE as i64 * 6) {
        busy.push(event(
            ms("2026-10-18T10:00:00Z") + index,
            "ana@sysnetix.com",
            "gpt-5",
            1.0,
            0.0,
            0.0,
        ));
    }
    let api = team(Arc::new(Mutex::new(busy)));
    let result = cursor::test_connection(&settings()?, api.as_ref(), now, None, &clock).await;
    assert_eq!(result.status, TestStatus::Pass);
    assert_eq!(
        serde_json::to_value(&result)?["counts"],
        json!({ "days": 7, "members": 2, "requests": (CURSOR_EVENTS_PAGE_SIZE * 6) as f64 })
    );
    assert_eq!(
        result.message,
        format!(
            "Connected. Found {} requests in the last 7 days.",
            CURSOR_EVENTS_PAGE_SIZE * 6
        )
    );
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// A read over PostgreSQL and ClickHouse: the team's hours kept as metrics.
// ---------------------------------------------------------------------------------------------

async fn hourly_sums(
    clickhouse: &ou_db_ch::ClickHouseClient,
    connection_id: Uuid,
) -> Result<Vec<(String, String, String, f64)>, Box<dyn std::error::Error>> {
    let mut statement = ou_db_ch::Statement::new();
    statement.push_sql(
        "SELECT name, toString(toStartOfHour(time)) AS hour, attributes['gen_ai.token.type'] AS tokenType, sum(value) AS total FROM MetricItemV3 WHERE attributes['oneuptime.llm.connection.id'] = ",
    );
    statement.push_param(ou_db_ch::ChParamType::String, connection_id.to_string());
    statement.push_sql(" GROUP BY name, hour, tokenType ORDER BY name, hour, tokenType");
    let rows = clickhouse
        .query_statement_json_values(&statement, &ou_db_ch::QuerySettings::default())
        .await?;
    Ok(rows
        .iter()
        .map(|row| {
            let text = |key: &str| row[key].as_str().unwrap_or_default().to_string();
            let total = match &row["total"] {
                Value::Number(number) => number.as_f64().unwrap_or(f64::NAN),
                Value::String(text) => text.parse().unwrap_or(f64::NAN),
                _ => f64::NAN,
            };
            (text("name"), text("hour"), text("tokenType"), total)
        })
        .collect())
}

#[tokio::test]
async fn a_cursor_team_is_read_by_the_hour_and_says_what_its_past_week_used() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let Some((_ch_db, clickhouse)) =
        ou_db_ch::testing::fresh_clickhouse_tables(&["MetricItemV3"]).await?
    else {
        return Ok(());
    };
    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Sysnetix', $2)"#,
    )
    .bind(project_id)
    .bind(format!("sysnetix-{project_id}"))
    .execute(&pool)
    .await?;
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: "llm-cursor-encryption".to_string(),
            hooks: PgHookRegistry::new(),
            ..PgServiceConfig::default()
        },
    );
    let table = ou_db_pg::metadata::find_table("LlmObservabilityConnection")
        .ok_or("no LlmObservabilityConnection table")?;
    let created = service
        .create(
            table,
            object(json!({
                "projectId": project_id.to_string(),
                "name": "Cursor",
                "provider": "cursor",
                "config": {},
                "secrets": json!({ "apiKey": KEY }).to_string(),
            })),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;
    let connection = Uuid::parse_str(created.record["_id"].as_str().ok_or("no id")?)?;
    let now = Utc::now();
    let iso = |at: DateTime<Utc>| at.to_rfc3339_opts(SecondsFormat::Millis, true);
    let end = cursor::start_of_hour(now);
    let yesterday =
        ou_ai::llm_connections::usage::start_of_utc_day(now) - chrono::Duration::days(1);
    // The last read queued the hours up to two hours ago; yesterday is settled already.
    sqlx::query(r#"UPDATE "LlmObservabilityConnection" SET "pullState" = $2 WHERE "_id" = $1"#)
        .bind(connection)
        .bind(json!({ "windowEnd": iso(end - chrono::Duration::hours(2)),
                      "settledDay": iso(yesterday) }))
        .execute(&pool)
        .await?;
    let hour = end - chrono::Duration::hours(2);
    let events = Arc::new(Mutex::new(vec![
        event(
            hour.timestamp_millis() + 60_000,
            "ana@sysnetix.com",
            "claude-4.5-sonnet",
            100.0,
            20.0,
            3.0,
        ),
        event(
            hour.timestamp_millis() + 120_000,
            "bob@sysnetix.com",
            "gpt-5",
            10.0,
            5.0,
            0.5,
        ),
        // The hour in progress waits for the next read.
        event(
            end.timestamp_millis() + 1,
            "ana@sysnetix.com",
            "gpt-5",
            999.0,
            0.0,
            9.0,
        ),
    ]));
    let api = team(Arc::clone(&events));
    let stores = ReadStores {
        pool: &pool,
        service: &service,
        clickhouse: Some(&clickhouse),
        valkey: None,
        transport: api.as_ref(),
        chat_importer: None,
        telemetry_ingestion_disabled: false,
    };

    let outcome = read_connection(&stores, connection, now).await;
    assert_eq!(outcome.status, ReadStatus::Success, "{outcome:?}");
    let result = &outcome.result;
    for (key, value) in [
        ("kind", json!("usage")),
        ("bucket", json!("hour")),
        // The hours since the last read, three before them read again.
        ("hoursRead", json!(5)),
        ("complete", json!(true)),
        // What it used is its past week, as stored.
        ("days", json!(7)),
        ("daysWithUsage", json!(1)),
        ("inputTokens", json!(110.0)),
        ("outputTokens", json!(25.0)),
        ("requests", json!(2.0)),
        ("costUsd", json!(0.035)),
        ("members", json!(2)),
        ("activeMembers", json!(1)),
        ("requestCount", json!(3)),
    ] {
        assert_eq!(result[key], value, "{key}: {result:?}");
    }
    let sums = hourly_sums(&clickhouse, connection).await?;
    let hour_text = hour.format("%Y-%m-%d %H:%M:%S").to_string();
    assert!(
        sums.iter().all(|(_, at, _, _)| *at == hour_text),
        "{sums:?}"
    );
    let input: f64 = sums
        .iter()
        .filter(|(name, _, token_type, _)| {
            name == "oneuptime.llm.provider.tokens" && token_type == "input"
        })
        .map(|(_, _, _, total)| total)
        .sum();
    assert_eq!(input, 110.0);
    let state: Value = sqlx::query_scalar(
        r#"SELECT "pullState" FROM "LlmObservabilityConnection" WHERE "_id" = $1"#,
    )
    .bind(connection)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        state,
        json!({ "windowEnd": iso(end), "settledDay": iso(yesterday),
                "membersDay": cursor::to_iso_date(now) })
    );
    // Cursor is read once an hour.
    let next: DateTime<Utc> = sqlx::query_scalar(
        r#"SELECT "nextPullAt" FROM "LlmObservabilityConnection" WHERE "_id" = $1"#,
    )
    .bind(connection)
    .fetch_one(&pool)
    .await?;
    assert!(
        (next - (now + chrono::Duration::minutes(60)))
            .num_seconds()
            .abs()
            < 2
    );

    // Read again: the last hours read once more, nothing written twice, and the people
    // counted today kept.
    let outcome = read_connection(&stores, connection, now).await;
    assert_eq!(outcome.status, ReadStatus::Success, "{outcome:?}");
    assert_eq!(outcome.result["pointsWritten"], json!(0));
    assert_eq!(outcome.result["inputTokens"], json!(110.0));
    assert_eq!(outcome.result["members"], json!(2));
    let members_reads = api
        .requests()
        .iter()
        .filter(|request| path_of(request) == "/teams/members")
        .count();
    assert_eq!(members_reads, 1);
    Ok(())
}
