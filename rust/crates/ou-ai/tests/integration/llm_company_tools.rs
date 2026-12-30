//! The company AI tools' connections (Node's `ClaudeEnterpriseConnector`,
//! `ClaudeComplianceClient`, `Microsoft365CopilotConnector`, `GraphCopilotClient` and
//! `LlmConnectionPullRunner`'s chat path) against a fake Compliance API and a fake Entra ID and
//! Microsoft Graph: the credential and what is refused, the chats walked by update time with an
//! overlap, each chat's messages read and paired into turns, Copilot's interactions read person by
//! person in one window and paired by request, deleted chats, the read budget and where it
//! resumes, and a test that never says what anyone wrote. Then a read over PostgreSQL and ClickHouse: the turns kept as
//! GenAI calls of the connection's own service through the trace ingest, with the project's scrub
//! rules applied, only once that service is private to owners and admins on every server, nothing
//! anyone wrote kept when the connection keeps no text, a turn read again never imported twice,
//! and an ingest that fails leaving the cursor for the next read.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, SecondsFormat, Utc};
use ou_ai::llm_connections::chat_import::{ChatSpanImporter, OtlpChatImporter};
use ou_ai::llm_connections::chat_spans::span_id_of;
use ou_ai::llm_connections::chats::{
    parse_time, ChatFetchOptions, ChatPart, ChatPartKind, PullState,
};
use ou_ai::llm_connections::claude_enterprise::{fetch_chats, test_connection};
use ou_ai::llm_connections::copilot;
use ou_ai::llm_connections::error::FailureKind;
use ou_ai::llm_connections::read::{read_connection, ReadStatus, ReadStores};
use ou_ai::llm_connections::test_results::TestStatus;
use ou_ai::llm_connections::{validate_settings, TestedProvider};
use ou_db_pg::ai_tool_services::restricted_ai_services;
use ou_db_pg::{InteractionProps, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_security_connectors::testing::{answer, field_of, path_of, query_of, FakeApi};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const KEY: &str = "sk-ant-api01-compliance-TESTKEY-0042";

fn object(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

fn at(text: &str) -> DateTime<Utc> {
    parse_time(text).unwrap_or_default()
}

fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Secs, true)
}

fn settings() -> Result<ou_ai::llm_connections::Settings, String> {
    validate_settings(
        TestedProvider::ClaudeEnterprise,
        Map::new(),
        object(json!({ "complianceAccessKey": KEY })),
        true,
    )
}

fn chat(id: &str, updated_at: &str, extra: Value) -> Value {
    let mut chat = json!({
        "id": id, "name": format!("Chat {id}"), "created_at": "2026-10-19T08:00:00Z",
        "updated_at": updated_at, "deleted_at": null,
        "href": format!("https://claude.ai/chat/{id}"), "model": "claude-opus-5-5",
        "organization_uuid": "org-uuid", "project_id": null,
        "user": { "id": "user_01", "email_address": "erin@example.com" }
    });
    if let (Some(chat), Some(extra)) = (chat.as_object_mut(), extra.as_object()) {
        chat.extend(extra.clone());
    }
    chat
}

fn message(id: &str, role: &str, created_at: &str, text: &str) -> Value {
    json!({ "id": id, "role": role, "created_at": created_at,
            "content": [{ "type": "text", "text": text }] })
}

/// Node's own fixture: chat A with its messages, and chat B deleted.
fn compliance_api() -> Arc<FakeApi> {
    FakeApi::new(|request, _| {
        Ok(match path_of(request).as_str() {
            "/v1/compliance/apps/chats" => answer(
                200,
                &json!({
                    "data": [
                        chat("claude_chat_A", "2026-10-19T11:55:00Z", json!({})),
                        chat("claude_chat_B", "2026-10-19T11:56:00Z",
                             json!({ "deleted_at": "2026-10-19T11:56:00Z", "name": "" })),
                    ],
                    "has_more": false, "first_id": "c1", "last_id": "c2"
                }),
            ),
            "/v1/compliance/apps/chats/claude_chat_A/messages" => answer(
                200,
                &json!({
                    "chat_messages": [
                        message("m1", "user", "2026-10-19T09:00:00Z", "Summarize our incident policy."),
                        message("m2", "assistant", "2026-10-19T09:00:20Z", "Here is the summary."),
                        message("m3", "user", "2026-10-19T09:05:00Z", "Shorter please."),
                        message("m4", "user", "2026-10-19T09:05:10Z", "Bullet points."),
                        message("m5", "assistant", "2026-10-19T09:05:30Z", "- one\n- two"),
                        message("m6", "user", "2026-10-19T11:55:00Z", "And for vendors?"),
                    ],
                    "has_more": false, "first_id": "x", "last_id": "y"
                }),
            ),
            other => answer(404, &json!({ "error": format!("no {other}") })),
        })
    })
}

fn options<'a>(api: &'a FakeApi, state: PullState, max_requests: usize) -> ChatFetchOptions<'a> {
    ChatFetchOptions {
        transport: api,
        now: at("2026-10-19T12:00:00Z"),
        state,
        backfill_start: at("2026-10-12T12:00:00Z"),
        window_end: at("2026-10-19T11:55:00Z"),
        max_requests,
        max_duration: Duration::from_secs(60),
        timeout: None,
    }
}

#[tokio::test]
async fn the_first_read_starts_at_the_backfill_and_reads_each_chat_deleted_ones_counted(
) -> TestResult {
    let api = compliance_api();
    let fetched = fetch_chats(&settings()?, &options(&api, PullState::default(), 400)).await?;
    let requests = api.requests();
    let list = &requests[0];
    assert!(list
        .url
        .starts_with("https://api.anthropic.com/v1/compliance/apps/chats?"));
    assert_eq!(list.header_value("x-api-key"), Some(KEY));
    assert_eq!(list.header_value("anthropic-version"), Some("2023-06-01"));
    assert_eq!(query_of(list, "order_by").as_deref(), Some("updated_at"));
    assert_eq!(
        query_of(list, "updated_at.gte").as_deref(),
        Some("2026-10-12T12:00:00.000Z")
    );
    assert_eq!(query_of(list, "limit").as_deref(), Some("100"));
    assert_eq!(query_of(list, "after_id"), None);
    assert!(!list.url.contains(KEY));
    let messages = &requests[1];
    assert_eq!(query_of(messages, "order").as_deref(), Some("asc"));

    let ids: Vec<&str> = fetched
        .turns
        .iter()
        .map(|turn| turn.turn_id.as_str())
        .collect();
    // m6 has waited five minutes for its answer: not a turn yet.
    assert_eq!(ids, ["m2", "m5"]);
    assert_eq!(fetched.deleted_conversation_ids, ["claude_chat_B"]);
    // A deleted chat's messages are not asked for.
    assert!(requests
        .iter()
        .all(|request| path_of(request) != "/v1/compliance/apps/chats/claude_chat_B/messages"));
    assert!(fetched.complete);
    assert_eq!(fetched.request_count, 2);
    // The cursor is the newest update read, as the tool wrote it.
    assert_eq!(
        fetched.next_state.cursor.as_deref(),
        Some("2026-10-19T11:56:00Z")
    );
    assert_eq!(
        fetched.next_state.to_value(),
        json!({ "cursor": "2026-10-19T11:56:00Z" })
    );
    Ok(())
}

#[tokio::test]
async fn a_later_read_starts_ten_minutes_before_the_cursor_and_follows_pages() -> TestResult {
    let api = compliance_api();
    let state = PullState {
        cursor: Some("2026-10-19T11:00:00Z".to_string()),
        ..PullState::default()
    };
    fetch_chats(&settings()?, &options(&api, state, 400)).await?;
    assert_eq!(
        query_of(&api.requests()[0], "updated_at.gte").as_deref(),
        Some("2026-10-19T10:50:00.000Z")
    );

    // Pages of chats are followed with after_id.
    let paged = FakeApi::new(|request, before| {
        Ok(match (path_of(request).as_str(), before) {
            ("/v1/compliance/apps/chats", 0) => answer(
                200,
                &json!({ "data": [chat("claude_chat_A", "2026-10-19T11:00:00Z", json!({}))],
                         "has_more": true, "last_id": "next" }),
            ),
            ("/v1/compliance/apps/chats", _) => answer(
                200,
                &json!({ "data": [], "has_more": false, "last_id": null }),
            ),
            _ => answer(200, &json!({ "chat_messages": [], "has_more": false })),
        })
    });
    fetch_chats(&settings()?, &options(&paged, PullState::default(), 400)).await?;
    let lists: Vec<_> = paged
        .requests()
        .into_iter()
        .filter(|request| path_of(request) == "/v1/compliance/apps/chats")
        .collect();
    assert_eq!(lists.len(), 2);
    assert_eq!(query_of(&lists[1], "after_id").as_deref(), Some("next"));
    Ok(())
}

#[tokio::test]
async fn a_read_that_reaches_its_request_budget_stops_and_resumes_from_the_last_chat_it_finished(
) -> TestResult {
    let api = FakeApi::new(|request, _| {
        Ok(match path_of(request).as_str() {
            "/v1/compliance/apps/chats" => answer(
                200,
                &json!({ "data": [
                    chat("claude_chat_A", "2026-10-19T10:00:00Z", json!({})),
                    chat("claude_chat_C", "2026-10-19T11:00:00Z", json!({})),
                ], "has_more": false }),
            ),
            _ => answer(200, &json!({ "chat_messages": [], "has_more": false })),
        })
    });
    // The chats list is one request, chat A's messages a second.
    let fetched = fetch_chats(&settings()?, &options(&api, PullState::default(), 2)).await?;
    assert!(!fetched.complete);
    assert_eq!(
        fetched.next_state.cursor.as_deref(),
        Some("2026-10-19T10:00:00Z")
    );
    assert!(api
        .requests()
        .iter()
        .all(|request| path_of(request) != "/v1/compliance/apps/chats/claude_chat_C/messages"));

    // A chat longer than one read takes says so, once.
    let long = FakeApi::new(|request, before| {
        Ok(match path_of(request).as_str() {
            "/v1/compliance/apps/chats" => answer(
                200,
                &json!({ "data": [chat("claude_chat_A", "2026-10-19T10:00:00Z", json!({}))],
                         "has_more": false }),
            ),
            _ => answer(
                200,
                &json!({ "chat_messages": [], "has_more": true,
                         "last_id": format!("page-{before}") }),
            ),
        })
    });
    let fetched = fetch_chats(&settings()?, &options(&long, PullState::default(), 400)).await?;
    assert_eq!(
        fetched.warnings,
        ["A chat is longer than one read takes; its newest messages are imported by a later read."]
    );
    // The list and ten pages of messages, the last one followed from the one before.
    let requests = long.requests();
    assert_eq!(requests.len(), 11);
    assert_eq!(
        query_of(&requests[10], "after_id").as_deref(),
        Some("page-8")
    );
    Ok(())
}

#[tokio::test]
async fn a_test_counts_chats_and_people_and_reads_no_message() -> TestResult {
    let api = compliance_api();
    let now = at("2026-10-19T12:00:00Z");
    let result = test_connection(&settings()?, api.as_ref(), now, None).await;
    assert_eq!(result.status, TestStatus::Pass, "{result:?}");
    assert_eq!(
        serde_json::to_value(&result)?["counts"],
        json!({ "days": 7, "conversations": 2, "people": 1 })
    );
    let requests = api.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(
        query_of(&requests[0], "updated_at.gte").as_deref(),
        Some("2026-10-12T12:00:00.000Z")
    );

    // A key without the user data scope fails as a permission problem, and never says the key.
    let refused = FakeApi::new(|_, _| {
        Ok(answer(
            403,
            &json!({ "error": { "type": "permission_error",
                                "message": format!("Missing required scopes for {KEY}. Got: ['read:compliance_activities']") } }),
        ))
    });
    let result = test_connection(&settings()?, refused.as_ref(), now, None).await;
    assert_eq!(result.status, TestStatus::Fail);
    assert_eq!(result.failure_kind, Some(FailureKind::Permission));
    assert!(!serde_json::to_string(&result)?.contains(KEY), "{result:?}");
    assert!(result
        .message
        .starts_with("Claude Enterprise chats request failed with HTTP 403"));

    // An admin key cannot read chats: refused as a setting, before Anthropic is asked.
    let admin = validate_settings(
        TestedProvider::ClaudeEnterprise,
        Map::new(),
        object(json!({ "complianceAccessKey": "sk-ant-admin01-abcdefghijklmnopqrstuvwxyz" })),
        true,
    );
    assert!(admin
        .err()
        .is_some_and(|message| message.contains("admin key")));
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// A read over PostgreSQL and ClickHouse: the chats kept through the trace ingest.
// ---------------------------------------------------------------------------------------------

/// A Claude Enterprise organization with one chat whose messages a test sets, and one deleted.
fn organization(messages: Arc<Mutex<Vec<Value>>>, updated_at: String) -> Arc<FakeApi> {
    FakeApi::new(move |request, _| {
        Ok(match path_of(request).as_str() {
            "/v1/compliance/apps/chats" => answer(
                200,
                &json!({
                    "data": [
                        chat("claude_chat_A", &updated_at, json!({ "name": "Merger plans" })),
                        chat("claude_chat_B", &updated_at, json!({ "deleted_at": updated_at })),
                    ],
                    "has_more": false
                }),
            ),
            "/v1/compliance/apps/chats/claude_chat_A/messages" => answer(
                200,
                &json!({ "chat_messages": *messages.lock(), "has_more": false }),
            ),
            other => answer(404, &json!({ "error": format!("no {other}") })),
        })
    })
}

/// An importer that refuses every batch, as an ingest that cannot write.
struct RefusingImporter;

#[async_trait]
impl ChatSpanImporter for RefusingImporter {
    async fn import_spans(&self, _: Uuid, _: Uuid, _: &Value) -> Result<(), String> {
        Err("the ingest is full".to_string())
    }
}

/// The server's importer, which waits until ClickHouse holds what it was given.
pub(super) struct WrittenAtOnce {
    importer: OtlpChatImporter,
    wal: Arc<ou_telemetry::wal_writer::WalBatchWriter>,
    clickhouse: ou_db_ch::ClickHouseClient,
}

#[async_trait]
impl ChatSpanImporter for WrittenAtOnce {
    async fn import_spans(
        &self,
        project_id: Uuid,
        connection_id: Uuid,
        payload: &Value,
    ) -> Result<(), String> {
        self.importer
            .import_spans(project_id, connection_id, payload)
            .await?;
        let written = self.wal.flush_and_drain(&self.clickhouse).await;
        written.map(|_| ()).map_err(|error| error.to_string())
    }
}

/// The server's importer into its trace ingest over the test's datastores, its WAL in `dir`.
pub(super) fn chat_importer(
    pool: &PgPool,
    clickhouse: &ou_db_ch::ClickHouseClient,
    dir: &std::path::Path,
) -> Result<WrittenAtOnce, Box<dyn std::error::Error>> {
    use ou_telemetry::auth::{
        InMemoryBudgetGate, InMemoryKeyStore, InMemoryQueueShedder, InMemoryRpmLimiter,
        TelemetryIngestionSwitch,
    };
    let clock = Arc::new(ou_telemetry::ttl_cache::SystemClock);
    let versions = Arc::new(
        ou_telemetry::telemetry_config::TelemetryConfigVersions::new(
            Some(Arc::new(ou_cache::LocalCacheBackend::new(1000))),
            None,
            clock.clone(),
        ),
    );
    let wal = Arc::new(ou_telemetry::wal_writer::WalBatchWriter::open(
        ou_telemetry::wal_writer::WalBatcherConfig::new(ou_db_ch::WalConfig::new(dir.join("wal"))),
    )?);
    let ingest = ou_telemetry::OtlpIngestService {
        switch: Arc::new(TelemetryIngestionSwitch::new(false)),
        key_lookup: Arc::new(InMemoryKeyStore::new()),
        rpm_limiter: Arc::new(InMemoryRpmLimiter::new()),
        shedder: Arc::new(InMemoryQueueShedder::new()),
        budget_gate: Arc::new(InMemoryBudgetGate::new()),
        scrub_store: Arc::new(ou_telemetry::scrub_rules::PgScrubRuleStore::new(
            pool.clone(),
            versions.clone(),
            clock.clone(),
        )),
        pipeline_config: Arc::new(
            ou_telemetry::pipeline_config::PgPipelineConfigProvider::new(
                pool.clone(),
                versions,
                clock,
            ),
        ),
        wal_writer: Arc::clone(&wal),
        encryption_secret: "llm-company-tools-secret".to_string(),
        max_wire_bytes: 8 * 1024 * 1024,
        max_decompressed_bytes: 16 * 1024 * 1024,
        service_resolver: Arc::new(
            ou_telemetry::service_resolution::TelemetryServiceResolver::new(
                Arc::new(
                    ou_telemetry::service_resolution::PgTelemetryServiceStore::new(pool.clone()),
                ),
                Arc::new(ou_cache::LocalCacheBackend::new(100)),
            ),
        ),
    };
    Ok(WrittenAtOnce {
        importer: OtlpChatImporter::new(Arc::new(ingest)),
        wal,
        clickhouse: clickhouse.clone(),
    })
}

/// The spans the project's span table holds, oldest first, with what a read of them sees.
async fn stored_spans(
    clickhouse: &ou_db_ch::ClickHouseClient,
    project_id: Uuid,
) -> Result<Vec<Value>, Box<dyn std::error::Error>> {
    let mut statement = ou_db_ch::Statement::new();
    statement.push_sql(
        "SELECT spanId, traceId, primaryEntityId, name, kind, isLlmSpan, llmConversationId, llmUserEmail, llmRequestModel, attributes FROM SpanItemV3 WHERE projectId = ",
    );
    statement.push_param(ou_db_ch::ChParamType::String, project_id.to_string());
    statement.push_sql(" ORDER BY startTime, spanId");
    Ok(clickhouse
        .query_statement_json_values(&statement, &ou_db_ch::QuerySettings::default())
        .await?)
}

async fn connection_row(pool: &PgPool, id: Uuid) -> Result<Value, Box<dyn std::error::Error>> {
    Ok(sqlx::query_scalar(
        r#"SELECT jsonb_build_object(
                  'lastPulledAt', "lastPulledAt", 'lastSuccessfulPullAt', "lastSuccessfulPullAt",
                  'lastError', "lastError", 'lastPullResult', "lastPullResult",
                  'pullState', "pullState", 'nextPullAt', "nextPullAt", 'serviceId', "serviceId")
             FROM "LlmObservabilityConnection" WHERE "_id" = $1"#,
    )
    .bind(id)
    .fetch_one(pool)
    .await?)
}

/// A project with a connection to its company's Claude Enterprise organization, and the service
/// that both are written with.
async fn claude_at_acme(
    pool: &PgPool,
) -> Result<(Uuid, PgService, Uuid), Box<dyn std::error::Error>> {
    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Acme', $2)"#,
    )
    .bind(project_id)
    .bind(format!("acme-{project_id}"))
    .execute(pool)
    .await?;
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: "llm-company-tools-encryption".to_string(),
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
                "name": "Claude at Acme",
                "provider": "claude-enterprise",
                "config": {},
                "secrets": json!({ "complianceAccessKey": KEY }).to_string(),
            })),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;
    let connection = Uuid::parse_str(created.record["_id"].as_str().ok_or("no id")?)?;
    Ok((project_id, service, connection))
}

/// Who reads the conversations is kept from before the first is stored: in the service the
/// connection has now, and in one it had before that was deleted (#18638).
#[tokio::test]
async fn each_service_a_tool_is_read_into_is_private_and_stays_so() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let (project_id, service, connection) = claude_at_acme(&pool).await?;
    let nowhere = ou_db_ch::ClickHouseConfig::new("http://127.0.0.1:1");
    let clickhouse = ou_db_ch::ClickHouseClient::new(nowhere)?;
    let api = organization(Arc::default(), iso(Utc::now()));
    let stores = ReadStores {
        pool: &pool,
        service: &service,
        clickhouse: Some(&clickhouse),
        valkey: None,
        transport: api.as_ref(),
        chat_importer: Some(&RefusingImporter),
        telemetry_ingestion_disabled: false,
    };
    let mut services = Vec::new();
    for _ in 0..2 {
        let outcome = read_connection(&stores, connection, Utc::now()).await;
        assert_eq!(outcome.status, ReadStatus::Partial, "{outcome:?}");
        let row = connection_row(&pool, connection).await?;
        let made = Uuid::parse_str(row["serviceId"].as_str().ok_or("no service")?)?;
        assert!(!services.contains(&made), "{row}");
        services.push(made);
        services.sort();
        assert_eq!(restricted_ai_services(&pool, project_id).await?, services);
        sqlx::query(r#"UPDATE "Service" SET "deletedAt" = now() WHERE "_id" = $1"#)
            .bind(made)
            .execute(&pool)
            .await?;
    }
    // The daily clean-up takes the rows of the deleted services.
    sqlx::query(r#"DELETE FROM "Service" WHERE "projectId" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await?;
    assert_eq!(restricted_ai_services(&pool, project_id).await?, services);
    Ok(())
}

#[tokio::test]
async fn a_claude_enterprise_organization_is_read_into_ai_calls_scrubbed_and_never_twice(
) -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let Some((_ch_db, clickhouse)) = ou_db_ch::testing::fresh_clickhouse_tables(&[
        "SpanItemV3",
        "ExceptionItemV3",
        "ScrubRuleValueCountV1",
    ])
    .await?
    else {
        return Ok(());
    };
    let (project_id, service, connection) = claude_at_acme(&pool).await?;
    // The project scrubs US social security numbers out of its traces.
    sqlx::query(
        r#"INSERT INTO "TraceScrubRule" ("_id", "version", "projectId", "name", "patternType", "isEnabled", "sortOrder")
           VALUES ($1, 1, $2, 'SSN', 'ssn', TRUE, 0)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .execute(&pool)
    .await?;
    let now = Utc::now();
    let ago = |minutes: i64| iso(now - chrono::Duration::minutes(minutes));
    let messages = Arc::new(Mutex::new(vec![
        message(
            "m1",
            "user",
            &ago(180),
            "My SSN is 123-45-6789. What should the merger memo say?",
        ),
        message("m2", "assistant", &ago(179), "Lead with the timeline."),
        // Asked two hours ago and never answered: imported on its own.
        message("m3", "user", &ago(120), "And the press release?"),
    ]));
    let api = organization(Arc::clone(&messages), ago(60));
    let dir = tempfile::tempdir()?;
    let importer = chat_importer(&pool, &clickhouse, dir.path())?;
    let stores = ReadStores {
        pool: &pool,
        service: &service,
        clickhouse: Some(&clickhouse),
        valkey: None,
        transport: api.as_ref(),
        chat_importer: Some(&importer),
        telemetry_ingestion_disabled: false,
    };

    // The first read makes the connection's own telemetry service, and leaves its first
    // conversations to the next read, a minute later, once every server keeps the service
    // private to owners and admins.
    let outcome = read_connection(&stores, connection, now).await;
    assert_eq!(outcome.status, ReadStatus::Partial, "{outcome:?}");
    assert_eq!(outcome.result["turnsImported"], json!(0));
    assert!(api.requests().is_empty(), "nobody is asked yet");
    let row = connection_row(&pool, connection).await?;
    assert!(row["serviceId"].is_string(), "{row}");
    assert_eq!(row["pullState"], json!({}), "{row}");
    let next: DateTime<Utc> = sqlx::query_scalar(
        r#"SELECT "nextPullAt" FROM "LlmObservabilityConnection" WHERE "_id" = $1"#,
    )
    .bind(connection)
    .fetch_one(&pool)
    .await?;
    assert!(
        (next - (now + chrono::Duration::minutes(1)))
            .num_seconds()
            .abs()
            < 2
    );
    assert!(stored_spans(&clickhouse, project_id).await?.is_empty());

    let outcome = read_connection(&stores, connection, now).await;
    assert_eq!(outcome.status, ReadStatus::Success, "{outcome:?}");
    let row = connection_row(&pool, connection).await?;
    assert_eq!(row["lastError"], Value::Null, "{row}");
    let result = &row["lastPullResult"];
    for (key, value) in [
        ("kind", json!("conversations")),
        ("status", json!("success")),
        ("turnsRead", json!(2)),
        ("turnsImported", json!(2)),
        ("conversationsImported", json!(1)),
        ("deletedConversations", json!(1)),
        ("complete", json!(true)),
        ("requestCount", json!(2)),
        ("warnings", json!([])),
    ] {
        assert_eq!(result[key], value, "{key}: {row}");
    }
    assert_eq!(row["pullState"], json!({ "cursor": ago(60) }), "{row}");
    // The first read looked back the connection's seven days.
    assert_eq!(
        query_of(&api.requests()[0], "updated_at.gte").as_deref(),
        Some(
            (now - chrono::Duration::days(7))
                .to_rfc3339_opts(SecondsFormat::Millis, true)
                .as_str()
        )
    );
    let next: DateTime<Utc> = sqlx::query_scalar(
        r#"SELECT "nextPullAt" FROM "LlmObservabilityConnection" WHERE "_id" = $1"#,
    )
    .bind(connection)
    .fetch_one(&pool)
    .await?;
    assert!(
        (next - (now + chrono::Duration::minutes(15)))
            .num_seconds()
            .abs()
            < 2
    );
    // Its own telemetry service, named after it.
    let service_id = row["serviceId"].as_str().ok_or("no service")?.to_string();
    let service_name: Option<String> =
        sqlx::query_scalar(r#"SELECT "name" FROM "Service" WHERE "_id" = $1::uuid"#)
            .bind(&service_id)
            .fetch_optional(&pool)
            .await?;
    assert_eq!(service_name.as_deref(), Some("Claude at Acme"));

    // The two turns are AI calls of that service, of the person, in the chat.
    let spans = stored_spans(&clickhouse, project_id).await?;
    assert_eq!(spans.len(), 2, "{spans:?}");
    let connection_text = connection.to_string();
    assert_eq!(
        spans[0]["spanId"],
        json!(span_id_of(&connection_text, "m2"))
    );
    assert_eq!(
        spans[1]["spanId"],
        json!(span_id_of(&connection_text, "m3"))
    );
    for span in &spans {
        assert_eq!(span["primaryEntityId"], json!(service_id), "{span}");
        assert_eq!(span["name"], json!("chat claude-opus-5-5"));
        assert_eq!(span["isLlmSpan"], json!(true), "{span}");
        assert_eq!(span["llmConversationId"], json!("claude_chat_A"));
        assert_eq!(span["llmUserEmail"], json!("erin@example.com"));
        assert_eq!(span["llmRequestModel"], json!("claude-opus-5-5"));
        let attributes = &span["attributes"];
        assert_eq!(attributes["gen_ai.provider.name"], json!("anthropic"));
        assert_eq!(
            attributes["oneuptime.llm.connection.id"],
            json!(connection_text)
        );
        assert_eq!(
            attributes["oneuptime.llm.conversation.title"],
            json!("Merger plans")
        );
    }
    // The project's scrub rule ran over what was written.
    let question = spans[0]["attributes"]["gen_ai.input.messages"]
        .as_str()
        .unwrap_or_default();
    assert!(
        question.contains("What should the merger memo say?"),
        "{question}"
    );
    assert!(!question.contains("123-45-6789"), "{question}");
    assert!(question.contains("[REDACTED]"), "{question}");
    // Scrubbing also records per-rule value counts in ScrubRuleValueCountV1.
    let mut scrub_stmt = ou_db_ch::Statement::new();
    scrub_stmt
        .push_sql("SELECT sum(valueCount) AS total FROM ScrubRuleValueCountV1 WHERE projectId = ");
    scrub_stmt.push_param(ou_db_ch::ChParamType::String, project_id.to_string());
    let scrub_counts = clickhouse
        .query_statement_json_values(&scrub_stmt, &ou_db_ch::QuerySettings::default())
        .await?;
    let total_scrubbed = scrub_counts
        .first()
        .and_then(|row| row.get("total"))
        .and_then(|v| {
            v.as_u64()
                .or_else(|| v.as_str().and_then(|s| s.parse::<u64>().ok()))
        })
        .unwrap_or(0);
    assert!(
        total_scrubbed >= 1,
        "expected SSN scrub count in ScrubRuleValueCountV1, got {scrub_counts:?}"
    );
    assert!(spans[0]["attributes"]["gen_ai.output.messages"]
        .as_str()
        .is_some_and(|answer| answer.contains("Lead with the timeline.")));
    // The question never answered has no answer.
    assert!(spans[1]["attributes"]
        .get("gen_ai.output.messages")
        .is_none());

    // Read again: the same turns are recognized and nothing is imported twice.
    let outcome = read_connection(&stores, connection, Utc::now()).await;
    assert_eq!(outcome.status, ReadStatus::Success, "{outcome:?}");
    assert_eq!(outcome.result["turnsRead"], json!(2));
    assert_eq!(outcome.result["turnsImported"], json!(0));
    assert_eq!(stored_spans(&clickhouse, project_id).await?.len(), 2);
    // A later read starts ten minutes before the cursor.
    let cursor = parse_time(&ago(60)).ok_or("no cursor")?;
    assert_eq!(
        query_of(&api.requests()[2], "updated_at.gte").as_deref(),
        Some(
            (cursor - chrono::Duration::minutes(10))
                .to_rfc3339_opts(SecondsFormat::Millis, true)
                .as_str()
        )
    );

    // With "Keep what was written" off, a new answer says who, when and which model, and
    // nothing anyone wrote.
    sqlx::query(
        r#"UPDATE "LlmObservabilityConnection" SET "storeConversationText" = FALSE WHERE "_id" = $1"#,
    )
    .bind(connection)
    .execute(&pool)
    .await?;
    messages.lock().push(message(
        "m4",
        "assistant",
        &ago(119),
        "Announce it on Monday.",
    ));
    let outcome = read_connection(&stores, connection, Utc::now()).await;
    assert_eq!(outcome.status, ReadStatus::Success, "{outcome:?}");
    assert_eq!(outcome.result["turnsImported"], json!(1), "{outcome:?}");
    let spans = stored_spans(&clickhouse, project_id).await?;
    let answered = spans
        .iter()
        .find(|span| span["spanId"] == json!(span_id_of(&connection_text, "m4")))
        .ok_or("the new answer was not imported")?;
    let everything = answered.to_string();
    for words in ["Monday", "press release", "Merger plans", "claude.ai/chat"] {
        assert!(!everything.contains(words), "{words}: {everything}");
    }
    assert_eq!(answered["llmUserEmail"], json!("erin@example.com"));

    // An ingest that refuses the turns fails the read, in the tool's words; the cursor stays
    // where it was for the next read, and what the reads covered is kept.
    messages
        .lock()
        .push(message("m5", "user", &ago(30), "One more thing."));
    messages
        .lock()
        .push(message("m6", "assistant", &ago(29), "Sure."));
    let cursor_before = connection_row(&pool, connection).await?["pullState"].clone();
    let refusing = RefusingImporter;
    let failing = ReadStores {
        chat_importer: Some(&refusing),
        ..stores
    };
    let outcome = read_connection(&failing, connection, Utc::now()).await;
    assert_eq!(outcome.status, ReadStatus::Failed);
    assert_eq!(
        outcome.error.as_deref(),
        Some("Claude Enterprise read did not complete: the ingest is full")
    );
    let row = connection_row(&pool, connection).await?;
    assert_eq!(row["pullState"], cursor_before);
    assert_eq!(row["lastPullResult"]["failureKind"], json!("unavailable"));

    // A server that keeps no telemetry imports nothing, and says so.
    let nowhere = ReadStores {
        chat_importer: None,
        ..stores
    };
    let outcome = read_connection(&nowhere, connection, Utc::now()).await;
    assert_eq!(outcome.status, ReadStatus::Failed);
    assert_eq!(
        outcome.error.as_deref(),
        Some("Claude Enterprise read did not complete: this server keeps no telemetry to import the conversations into")
    );
    assert_eq!(stored_spans(&clickhouse, project_id).await?.len(), 3);
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Microsoft 365 Copilot: Graph's Copilot interaction history, one person at a time.
// ---------------------------------------------------------------------------------------------

const TENANT: &str = "b3c1b5fc-828c-45fa-a1e1-10d74f6d6e9c";
const CLIENT: &str = "00001111-aaaa-2222-bbbb-3333cccc4444";
const GROUP: &str = "f0e1d2c3-b4a5-4697-8899-aabbccddeeff";
const COPILOT_SECRET: &str = "copilot~secret~value~for~tests~5678";
const GRAPH_TOKEN: &str = "eyJ0eXAiOiJKV1QifQ.eyJhdWQiOiJncmFwaCJ9.c2lnbmF0dXJl";
const ANA_PATH: &str = "/v1.0/copilot/users/u-1/interactionHistory/getAllEnterpriseInteractions";
const BOB_PATH: &str = "/v1.0/copilot/users/u-2/interactionHistory/getAllEnterpriseInteractions";

fn copilot_settings(config: Value) -> Result<ou_ai::llm_connections::Settings, String> {
    let mut merged = object(json!({ "tenantId": TENANT, "clientId": CLIENT, "cloud": "public" }));
    merged.extend(object(config));
    validate_settings(
        TestedProvider::Microsoft365Copilot,
        merged,
        object(json!({ "clientSecret": COPILOT_SECRET })),
        true,
    )
}

fn users() -> Value {
    json!([
        { "id": "u-2", "mail": "bob@contoso.com", "displayName": "Bob", "accountEnabled": true },
        { "id": "u-1", "mail": null, "userPrincipalName": "ana@contoso.onmicrosoft.com",
          "displayName": "Ana", "accountEnabled": true },
        { "id": "u-3", "mail": "gone@contoso.com", "displayName": "Gone", "accountEnabled": false }
    ])
}

/// One interaction of Graph's history: its id, its request's and its session's.
fn interaction(
    [id, request_id, session_id]: [&str; 3],
    app: &str,
    prompt: bool,
    at: &str,
    body: Value,
    extra: Value,
) -> Value {
    let mut interaction = json!({
        "id": id, "sessionId": session_id, "requestId": request_id,
        "appClass": format!("IPM.SkypeTeams.Message.Copilot.{app}"),
        "interactionType": if prompt { "userPrompt" } else { "aiResponse" },
        "createdDateTime": at, "locale": "en-us", "body": body,
        "attachments": [], "links": [], "mentions": []
    });
    if let (Some(interaction), Some(extra)) = (interaction.as_object_mut(), extra.as_object()) {
        interaction.extend(extra.clone());
    }
    interaction
}

/// The card of Node's fixture: the answer in its message field, beside other blocks.
fn card() -> Value {
    json!({ "type": "AdaptiveCard", "body": [
        { "type": "TextBlock", "text": "Copilot" },
        { "type": "Container", "items": [
            { "type": "TextBlock", "id": "MessageTextField", "text": "You have 3 meetings today." },
            { "type": "TextBlock", "text": "AI-generated content may be incorrect" }
        ] }
    ] })
}

fn ana_interactions() -> Vec<Value> {
    vec![
        interaction(
            ["i1", "r1", "s1"],
            "Word",
            true,
            "2026-10-19T09:00:00Z",
            json!({ "contentType": "text", "content": "Is latency < 200ms in the report?" }),
            json!({}),
        ),
        interaction(
            ["i2", "r1", "s1"],
            "Word",
            false,
            "2026-10-19T09:00:05Z",
            json!({ "contentType": "html",
                    "content": "<p>Yes &amp; it is <b>180ms</b>.</p>\n<p>See the table.</p><script>x()</script>" }),
            json!({ "links": [{ "displayName": "Q3 report.docx",
                                "linkUrl": "https://contoso.sharepoint.com/q3.docx" }] }),
        ),
        interaction(
            ["i3", "r2", "s2"],
            "BizChat",
            true,
            "2026-10-19T09:10:00Z",
            json!({ "contentType": "text", "content": "What is on my calendar?" }),
            json!({}),
        ),
        interaction(
            ["i4", "r2", "s2"],
            "BizChat",
            false,
            "2026-10-19T09:10:07Z",
            json!({ "contentType": "html", "content": "<attachment id=\"card-1\"></attachment>" }),
            json!({ "attachments": [{ "attachmentId": "card-1",
                                      "contentType": "application/vnd.microsoft.card.adaptive",
                                      "content": card().to_string() }] }),
        ),
        // A prompt still waiting for its answer, asked 10 minutes ago.
        interaction(
            ["i5", "r3", "s2"],
            "BizChat",
            true,
            "2026-10-19T11:50:00Z",
            json!({ "contentType": "text", "content": "And tomorrow?" }),
            json!({}),
        ),
    ]
}

fn bob_interactions() -> Vec<Value> {
    vec![
        interaction(
            ["b1", "rb", "sb"],
            "Teams",
            true,
            "2026-10-18T15:00:00Z",
            json!({ "contentType": "text", "content": "Summarize this meeting" }),
            json!({}),
        ),
        interaction(
            ["b2", "rb", "sb"],
            "Teams",
            false,
            "2026-10-18T15:00:09Z",
            json!({ "contentType": "html", "content": "<div>The team agreed to ship Friday.</div>" }),
            json!({}),
        ),
    ]
}

/// Entra ID and Graph, answering as Node's fixture answers.
fn tenant() -> Arc<FakeApi> {
    FakeApi::new(|request, _| {
        let path = path_of(request);
        Ok(if path == format!("/{TENANT}/oauth2/v2.0/token") {
            answer(
                200,
                &json!({ "token_type": "Bearer", "expires_in": 3599,
                                 "access_token": GRAPH_TOKEN }),
            )
        } else if path == "/v1.0/users" {
            answer(200, &json!({ "value": users() }))
        } else if path == format!("/v1.0/groups/{GROUP}/transitiveMembers/microsoft.graph.user") {
            answer(200, &json!({ "value": [users()[0]] }))
        } else if path == ANA_PATH {
            answer(200, &json!({ "value": ana_interactions() }))
        } else if path == BOB_PATH {
            answer(200, &json!({ "value": bob_interactions() }))
        } else {
            answer(404, &json!({ "error": format!("no {path}") }))
        })
    })
}

fn copilot_options<'a>(
    api: &'a FakeApi,
    state: PullState,
    max_requests: usize,
) -> ChatFetchOptions<'a> {
    ChatFetchOptions {
        transport: api,
        now: at("2026-10-19T12:00:00Z"),
        state,
        backfill_start: at("2026-10-12T12:00:00Z"),
        window_end: at("2026-10-19T11:55:00Z"),
        max_requests,
        max_duration: Duration::from_secs(60),
        timeout: None,
    }
}

fn paths(api: &FakeApi, path: &str) -> Vec<ou_security_connectors::HttpRequest> {
    api.requests()
        .into_iter()
        .filter(|request| path_of(request) == path)
        .collect()
}

#[tokio::test]
async fn copilot_signs_in_once_for_graph_and_reads_every_enabled_person_in_one_window() -> TestResult
{
    let api = tenant();
    let fetched = copilot::fetch_chats(
        &copilot_settings(json!({}))?,
        &copilot_options(&api, PullState::default(), 400),
    )
    .await?;
    assert!(fetched.complete);
    let ids: Vec<&str> = fetched
        .turns
        .iter()
        .map(|turn| turn.turn_id.as_str())
        .collect();
    // r3's prompt has waited ten minutes: not a turn yet.
    assert_eq!(ids, ["r1", "r2", "rb"]);
    assert_eq!(fetched.turns[2].person_email, "bob@contoso.com");
    assert_eq!(fetched.turns[2].app, "Teams");
    assert!(fetched.deleted_conversation_ids.is_empty());
    assert_eq!(
        fetched.next_state.to_value(),
        json!({ "cursor": "2026-10-19T11:55:00.000Z" })
    );
    let requests = api.requests();
    // One sign-in, the people, Ana's and Bob's interactions; never the disabled account.
    assert_eq!(requests.len(), 4);
    let sign_in = &requests[0];
    assert_eq!(
        sign_in.url,
        format!("https://login.microsoftonline.com/{TENANT}/oauth2/v2.0/token")
    );
    assert_eq!(
        field_of(sign_in, "grant_type").as_deref(),
        Some("client_credentials")
    );
    assert_eq!(field_of(sign_in, "client_id").as_deref(), Some(CLIENT));
    assert_eq!(
        field_of(sign_in, "scope").as_deref(),
        Some("https://graph.microsoft.com/.default")
    );
    for request in &requests[1..] {
        assert!(
            request.url.starts_with("https://graph.microsoft.com/v1.0/"),
            "{}",
            request.url
        );
        assert_eq!(
            request.header_value("Authorization"),
            Some(format!("Bearer {GRAPH_TOKEN}").as_str())
        );
        assert!(!format!("{request:?}").contains(COPILOT_SECRET));
        assert!(!request.url.contains("/users/u-3/"));
    }
    let people = &paths(&api, "/v1.0/users")[0];
    assert_eq!(
        query_of(people, "$select").as_deref(),
        Some("id,mail,userPrincipalName,displayName,accountEnabled")
    );
    assert_eq!(query_of(people, "$top").as_deref(), Some("999"));
    for path in [ANA_PATH, BOB_PATH] {
        let read = &paths(&api, path)[0];
        assert_eq!(
            query_of(read, "$filter").as_deref(),
            Some("createdDateTime gt 2026-10-12T12:00:00.000Z and createdDateTime lt 2026-10-19T11:55:00.000Z")
        );
        assert_eq!(query_of(read, "$top").as_deref(), Some("100"));
    }

    // Each prompt and its answers share a requestId: one turn, its text read as text.
    let first = &fetched.turns[0];
    assert_eq!(first.conversation_id, "s1");
    assert_eq!(first.conversation_title, "");
    assert_eq!(first.person_email, "ana@contoso.onmicrosoft.com");
    assert_eq!(first.person_id, "u-1");
    assert_eq!(first.person_name, "Ana");
    assert_eq!(first.model, "Microsoft 365 Copilot");
    assert_eq!(first.app, "Word");
    assert_eq!(first.started_at, at("2026-10-19T09:00:00Z"));
    assert_eq!(first.ended_at, at("2026-10-19T09:00:05Z"));
    assert_eq!(
        first.question[0].parts[0].text,
        "Is latency < 200ms in the report?"
    );
    // The file the answer pointed to is named, never read.
    assert_eq!(
        first.answer[0].parts,
        vec![
            ChatPart::new(ChatPartKind::Text, "Yes & it is 180ms.\n\nSee the table."),
            ChatPart::new(ChatPartKind::File, "Q3 report.docx"),
        ]
    );
    // An answer held in an adaptive card is read from its message field.
    assert_eq!(fetched.turns[1].app, "Copilot Chat");
    assert_eq!(
        fetched.turns[1].answer[0].parts[0].text,
        "You have 3 meetings today."
    );
    Ok(())
}

#[tokio::test]
async fn copilot_reads_resume_person_by_person_and_a_later_window_overlaps_two_hours() -> TestResult
{
    // Sign-in, people and Ana's interactions: three requests.
    let first = tenant();
    let stopped = copilot::fetch_chats(
        &copilot_settings(json!({}))?,
        &copilot_options(&first, PullState::default(), 3),
    )
    .await?;
    assert!(!stopped.complete);
    let ids: Vec<&str> = stopped
        .turns
        .iter()
        .map(|turn| turn.turn_id.as_str())
        .collect();
    assert_eq!(ids, ["r1", "r2"]);
    assert_eq!(
        stopped.next_state.to_value(),
        json!({ "windowStart": "2026-10-12T12:00:00.000Z",
                "windowEnd": "2026-10-19T11:55:00.000Z", "nextIndex": 1 })
    );
    assert!(paths(&first, BOB_PATH).is_empty());

    // The next read finishes the same window from Bob on.
    let second = tenant();
    let mut later = copilot_options(&second, stopped.next_state.clone(), 400);
    later.window_end = at("2026-10-19T12:30:00Z");
    let resumed = copilot::fetch_chats(&copilot_settings(json!({}))?, &later).await?;
    assert!(resumed.complete);
    let ids: Vec<&str> = resumed
        .turns
        .iter()
        .map(|turn| turn.turn_id.as_str())
        .collect();
    assert_eq!(ids, ["rb"]);
    assert!(paths(&second, ANA_PATH).is_empty());
    assert_eq!(
        query_of(&paths(&second, BOB_PATH)[0], "$filter").as_deref(),
        Some("createdDateTime gt 2026-10-12T12:00:00.000Z and createdDateTime lt 2026-10-19T11:55:00.000Z")
    );
    assert_eq!(
        resumed.next_state.to_value(),
        json!({ "cursor": "2026-10-19T11:55:00.000Z" })
    );

    // A later window starts two hours before the cursor; one with nothing in it yet sends
    // nothing.
    let third = tenant();
    let state = PullState {
        cursor: Some("2026-10-19T10:00:00.000Z".to_string()),
        ..PullState::default()
    };
    copilot::fetch_chats(
        &copilot_settings(json!({}))?,
        &copilot_options(&third, state, 400),
    )
    .await?;
    assert_eq!(
        query_of(&paths(&third, ANA_PATH)[0], "$filter").as_deref(),
        Some("createdDateTime gt 2026-10-19T08:00:00.000Z and createdDateTime lt 2026-10-19T11:55:00.000Z")
    );
    let empty = tenant();
    let state = PullState {
        cursor: Some("2026-10-19T14:00:00.000Z".to_string()),
        ..PullState::default()
    };
    let fetched = copilot::fetch_chats(
        &copilot_settings(json!({}))?,
        &copilot_options(&empty, state, 400),
    )
    .await?;
    assert!(fetched.complete && fetched.turns.is_empty());
    assert_eq!(fetched.request_count, 0);
    assert_eq!(
        fetched.next_state.to_value(),
        json!({ "cursor": "2026-10-19T14:00:00.000Z" })
    );
    assert!(empty.requests().is_empty());

    // A group setting reads that group's people only, nested groups included.
    let group = tenant();
    let fetched = copilot::fetch_chats(
        &copilot_settings(json!({ "groupId": GROUP }))?,
        &copilot_options(&group, PullState::default(), 400),
    )
    .await?;
    let ids: Vec<&str> = fetched
        .turns
        .iter()
        .map(|turn| turn.turn_id.as_str())
        .collect();
    assert_eq!(ids, ["rb"]);
    assert!(paths(&group, ANA_PATH).is_empty());
    assert!(paths(&group, "/v1.0/users").is_empty());
    Ok(())
}

#[tokio::test]
async fn copilot_pages_stay_on_the_graph_host_and_azure_government_reads_its_own() -> TestResult {
    let api = FakeApi::new(|request, before| {
        let path = path_of(request);
        Ok(if path.ends_with("/oauth2/v2.0/token") {
            answer(
                200,
                &json!({ "access_token": GRAPH_TOKEN, "expires_in": 3599 }),
            )
        } else if path == "/v1.0/users" && before == 0 {
            answer(
                200,
                &json!({ "value": [users()[0]],
                                 "@odata.nextLink": "https://graph.microsoft.com/v1.0/users?$skiptoken=page2" }),
            )
        } else if path == "/v1.0/users" {
            answer(
                200,
                &json!({ "value": [users()[1]],
                                 "@odata.nextLink": "https://attacker.example.com/v1.0/users?$skiptoken=page3" }),
            )
        } else {
            answer(200, &json!({ "value": [] }))
        })
    });
    let fetched = copilot::fetch_chats(
        &copilot_settings(json!({}))?,
        &copilot_options(&api, PullState::default(), 400),
    )
    .await?;
    assert!(fetched.complete);
    let people = paths(&api, "/v1.0/users");
    assert_eq!(people.len(), 2);
    assert_eq!(query_of(&people[1], "$skiptoken").as_deref(), Some("page2"));
    assert!(api
        .requests()
        .iter()
        .all(|request| !request.url.contains("attacker.example.com")));
    // Both people were read.
    assert_eq!(paths(&api, ANA_PATH).len() + paths(&api, BOB_PATH).len(), 2);

    let gov = tenant();
    copilot::test_connection(
        &copilot_settings(json!({ "cloud": "usgov" }))?,
        gov.as_ref(),
        at("2026-10-19T12:00:00Z"),
        None,
    )
    .await;
    let requests = gov.requests();
    assert!(requests[0]
        .url
        .starts_with("https://login.microsoftonline.us/"));
    assert_eq!(
        field_of(&requests[0], "scope").as_deref(),
        Some("https://graph.microsoft.us/.default")
    );
    assert!(requests[1]
        .url
        .starts_with("https://graph.microsoft.us/v1.0/"));
    Ok(())
}

#[tokio::test]
async fn a_copilot_test_counts_people_and_one_persons_conversations_and_says_nothing_written(
) -> TestResult {
    let api = tenant();
    let now = at("2026-10-19T12:00:00Z");
    let result =
        copilot::test_connection(&copilot_settings(json!({}))?, api.as_ref(), now, None).await;
    assert_eq!(result.status, TestStatus::Pass, "{result:?}");
    assert_eq!(
        serde_json::to_value(&result)?["counts"],
        json!({ "days": 7, "conversations": 2, "people": 2 })
    );
    // Sign-in, people, and the first person's interactions only.
    assert_eq!(api.requests().len(), 3);
    assert!(paths(&api, BOB_PATH).is_empty());
    assert_eq!(
        query_of(&paths(&api, ANA_PATH)[0], "$filter").as_deref(),
        Some("createdDateTime gt 2026-10-12T12:00:00.000Z and createdDateTime lt 2026-10-19T12:00:00.000Z")
    );
    let said = serde_json::to_string(&result)?;
    for words in ["latency", "180ms", "meetings", "Q3 report"] {
        assert!(!said.contains(words), "{words}");
    }

    // A tenant with nobody in it is a warning.
    let nobody = FakeApi::new(|request, _| {
        Ok(if path_of(request).ends_with("/token") {
            answer(
                200,
                &json!({ "access_token": GRAPH_TOKEN, "expires_in": 3599 }),
            )
        } else {
            answer(200, &json!({ "value": [] }))
        })
    });
    let result =
        copilot::test_connection(&copilot_settings(json!({}))?, nobody.as_ref(), now, None).await;
    assert_eq!(result.status, TestStatus::Warn);
    assert_eq!(serde_json::to_value(&result)?["counts"]["people"], json!(0));

    // A wrong secret is an authentication failure, without the secret.
    let refused = FakeApi::new(|_, _| {
        Ok(answer(
            401,
            &json!({ "error": "invalid_client",
            "error_description": format!("AADSTS7000215: Invalid client secret provided: {COPILOT_SECRET}") }),
        ))
    });
    let result =
        copilot::test_connection(&copilot_settings(json!({}))?, refused.as_ref(), now, None).await;
    assert_eq!(result.status, TestStatus::Fail);
    assert_eq!(result.failure_kind, Some(FailureKind::Authentication));
    assert!(!serde_json::to_string(&result)?.contains(COPILOT_SECRET));

    // An app without the Copilot permission is a permission failure.
    let forbidden = FakeApi::new(|request, _| {
        let path = path_of(request);
        Ok(if path.ends_with("/token") {
            answer(
                200,
                &json!({ "access_token": GRAPH_TOKEN, "expires_in": 3599 }),
            )
        } else if path == "/v1.0/users" {
            answer(200, &json!({ "value": users() }))
        } else {
            answer(
                403,
                &json!({ "error": { "code": "Forbidden",
                                            "message": "Missing role AiEnterpriseInteraction.Read.All" } }),
            )
        })
    });
    let result =
        copilot::test_connection(&copilot_settings(json!({}))?, forbidden.as_ref(), now, None)
            .await;
    assert_eq!(result.failure_kind, Some(FailureKind::Permission));
    assert!(
        result.message.contains("interactions request"),
        "{}",
        result.message
    );

    // Settings that cannot be right are refused before anything is sent.
    for (config, words) in [
        (json!({ "clientId": "my-app" }), "Application (client) ID"),
        (json!({ "groupId": "all-staff" }), "Group object ID"),
        (json!({ "cloud": "china" }), "Cloud"),
        (json!({ "tenantId": "not a tenant" }), "tenant"),
    ] {
        let refused = copilot_settings(config.clone()).err().unwrap_or_default();
        assert!(refused.contains(words), "{config}: {refused}");
    }
    Ok(())
}

#[tokio::test]
async fn a_copilot_tenant_is_read_into_ai_calls_of_each_person_in_the_app_they_asked_in(
) -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let Some((_ch_db, clickhouse)) = ou_db_ch::testing::fresh_clickhouse_tables(&[
        "SpanItemV3",
        "ExceptionItemV3",
        "ScrubRuleValueCountV1",
    ])
    .await?
    else {
        return Ok(());
    };
    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Contoso', $2)"#,
    )
    .bind(project_id)
    .bind(format!("contoso-{project_id}"))
    .execute(&pool)
    .await?;
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: "llm-company-tools-encryption".to_string(),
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
                "name": "Copilot at Contoso",
                "provider": "microsoft-365-copilot",
                "config": { "tenantId": TENANT, "clientId": CLIENT, "cloud": "public" },
                "secrets": json!({ "clientSecret": COPILOT_SECRET }).to_string(),
            })),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;
    let connection = Uuid::parse_str(created.record["_id"].as_str().ok_or("no id")?)?;
    // Ana asked Copilot in Word an hour and a half ago, and was answered.
    let now = Utc::now();
    let asked = iso(now - chrono::Duration::minutes(90));
    let answered = iso(now - chrono::Duration::minutes(89));
    let api = FakeApi::new(move |request, _| {
        let path = path_of(request);
        Ok(if path.ends_with("/oauth2/v2.0/token") {
            answer(
                200,
                &json!({ "access_token": GRAPH_TOKEN, "expires_in": 3599 }),
            )
        } else if path == "/v1.0/users" {
            answer(200, &json!({ "value": [users()[1]] }))
        } else if path == ANA_PATH {
            answer(
                200,
                &json!({ "value": [
                interaction(["i1", "r1", "s1"], "Word", true, &asked,
                    json!({ "contentType": "text", "content": "Shorten the Q3 summary." }), json!({})),
                interaction(["i2", "r1", "s1"], "Word", false, &answered,
                    json!({ "contentType": "html", "content": "<p>Revenue grew 12%.</p>" }), json!({})),
            ] }),
            )
        } else {
            answer(404, &json!({ "error": format!("no {path}") }))
        })
    });
    let dir = tempfile::tempdir()?;
    let importer = chat_importer(&pool, &clickhouse, dir.path())?;
    let stores = ReadStores {
        pool: &pool,
        service: &service,
        clickhouse: Some(&clickhouse),
        valkey: None,
        transport: api.as_ref(),
        chat_importer: Some(&importer),
        telemetry_ingestion_disabled: false,
    };
    // The first read makes the private service; the next one imports.
    assert_eq!(
        read_connection(&stores, connection, now).await.status,
        ReadStatus::Partial
    );
    let outcome = read_connection(&stores, connection, now).await;
    assert_eq!(outcome.status, ReadStatus::Success, "{outcome:?}");
    assert_eq!(outcome.result["turnsImported"], json!(1), "{outcome:?}");
    assert_eq!(outcome.result["conversationsImported"], json!(1));
    // Everyone's interactions were read up to five minutes ago, from the seven days before.
    let read = paths(&api, ANA_PATH);
    let window = format!(
        "createdDateTime gt {} and createdDateTime lt {}",
        (now - chrono::Duration::days(7)).to_rfc3339_opts(SecondsFormat::Millis, true),
        (now - chrono::Duration::minutes(5)).to_rfc3339_opts(SecondsFormat::Millis, true)
    );
    assert_eq!(
        query_of(&read[0], "$filter").as_deref(),
        Some(window.as_str())
    );
    let row = connection_row(&pool, connection).await?;
    assert_eq!(
        row["pullState"],
        json!({ "cursor": (now - chrono::Duration::minutes(5)).to_rfc3339_opts(SecondsFormat::Millis, true) }),
        "{row}"
    );
    let spans = stored_spans(&clickhouse, project_id).await?;
    assert_eq!(spans.len(), 1, "{spans:?}");
    let span = &spans[0];
    assert_eq!(
        span["spanId"],
        json!(span_id_of(&connection.to_string(), "r1"))
    );
    assert_eq!(span["name"], json!("chat Microsoft 365 Copilot"));
    assert_eq!(span["llmConversationId"], json!("s1"));
    assert_eq!(span["llmUserEmail"], json!("ana@contoso.onmicrosoft.com"));
    let attributes = &span["attributes"];
    assert_eq!(
        attributes["gen_ai.provider.name"],
        json!("microsoft.copilot")
    );
    assert_eq!(attributes["oneuptime.llm.app"], json!("Word"));
    assert_eq!(attributes["user.id"], json!("u-1"));
    assert!(attributes["gen_ai.output.messages"]
        .as_str()
        .is_some_and(|answer| answer.contains("Revenue grew 12%.")));
    assert!(!span.to_string().contains(COPILOT_SECRET));
    Ok(())
}
