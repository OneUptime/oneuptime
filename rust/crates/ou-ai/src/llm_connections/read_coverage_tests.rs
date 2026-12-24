use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_db_pg::{InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_security_connectors::{ConnectorTransport, HttpRequest, HttpResponse, TransportError};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::*;
use crate::llm_connections::chat_import::ChatSpanImporter;
use crate::llm_connections::TestedProvider;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[derive(Debug)]
struct MockProviderTransport;

#[async_trait]
impl ConnectorTransport for MockProviderTransport {
    async fn send(&self, request: HttpRequest) -> Result<HttpResponse, TransportError> {
        let url = request.url.as_str();
        let body = if url.contains("/v1/organizations/usage_report/messages") {
            json!({
                "data": [{
                    "starting_at": "2026-12-17T00:00:00Z",
                    "ending_at": "2026-12-18T00:00:00Z",
                    "results": [{
                        "model": "claude-sonnet-4",
                        "uncached_input_tokens": 1200,
                        "output_tokens": 300,
                        "cache_read_input_tokens": 50
                    }]
                }],
                "has_more": false
            })
        } else if url.contains("/v1/organizations/cost_report") {
            json!({
                "data": [{
                    "starting_at": "2026-12-17T00:00:00Z",
                    "ending_at": "2026-12-18T00:00:00Z",
                    "results": [{"amount": "125"}]
                }],
                "has_more": false
            })
        } else if url.contains("/teams/members") {
            json!({"teamMembers": [{"email": "alice@acme.com", "isRemoved": false}]})
        } else if url.contains("/teams/daily-usage-data") {
            json!({
                "data": [{"email": "alice@acme.com", "isActive": true}],
                "pagination": {"hasNextPage": false}
            })
        } else if url.contains("/teams/filtered-usage-events") {
            json!({
                "totalUsageEventsCount": 1,
                "pagination": {"numPages": 1, "hasNextPage": false},
                "usageEvents": [{
                    "timestamp": 1_797_566_400_000_i64,
                    "model": "claude-4",
                    "userEmail": "alice@acme.com",
                    "chargedCents": 15,
                    "tokenUsage": {"inputTokens": 400, "outputTokens": 100}
                }]
            })
        } else if url.contains("/v1/compliance/apps/chats") && url.contains("/messages") {
            json!({
                "chat_messages": [
                    {
                        "id": "msg_1",
                        "role": "user",
                        "content": [{"type": "text", "text": "Explain mutex"}],
                        "created_at": "2026-12-17T10:00:00Z"
                    },
                    {
                        "id": "msg_2",
                        "role": "assistant",
                        "content": [{"type": "text", "text": "A mutex guards shared state."}],
                        "created_at": "2026-12-17T10:00:05Z"
                    }
                ],
                "has_more": false
            })
        } else if url.contains("/v1/compliance/apps/chats") {
            json!({
                "data": [{
                    "id": "chat_1",
                    "name": "Rust Help",
                    "model": "claude-sonnet-4",
                    "created_at": "2026-12-17T10:00:00Z",
                    "updated_at": "2026-12-17T10:00:05Z",
                    "user": {"id": "u_1", "email_address": "alice@acme.com"}
                }],
                "has_more": false
            })
        } else if url.contains("/v1/organization/usage/completions")
            || url.contains("/v1/organization/costs")
        {
            json!({"data": [], "has_more": false})
        } else {
            return Ok(HttpResponse::new(
                404,
                json!({"error": "not found", "url": url}).to_string(),
                BTreeMap::new(),
            ));
        };
        Ok(HttpResponse::new(200, body.to_string(), BTreeMap::new()))
    }
}

#[derive(Debug, Default)]
struct CountingImporter {
    imported_batches: AtomicUsize,
    /// The service that the last batch names.
    service_name: Mutex<Value>,
}

#[async_trait]
impl ChatSpanImporter for CountingImporter {
    async fn import_spans(
        &self,
        _project_id: Uuid,
        _connection_id: Uuid,
        payload: &Value,
    ) -> Result<(), String> {
        let service_name = &payload["resourceSpans"][0]["resource"]["attributes"][0];
        *self.service_name.lock() = service_name.clone();
        self.imported_batches.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

#[test]
fn tested_provider_metadata_and_read_status_cover_every_variant() {
    for provider in [
        TestedProvider::OpenAi,
        TestedProvider::Anthropic,
        TestedProvider::AzureOpenAi,
        TestedProvider::GoogleVertexAi,
        TestedProvider::AwsBedrock,
        TestedProvider::Cursor,
        TestedProvider::ClaudeEnterprise,
        TestedProvider::Microsoft365Copilot,
    ] {
        assert!(provider.pull_interval_minutes() >= 15);
        assert!(provider.backfill_days() >= 7);
        assert!(!provider.gen_ai_provider_name().is_empty());
        assert!(!provider.default_service_name().is_empty());
    }
    assert_eq!(TestedProvider::Cursor.pull_interval_minutes(), 60);
    assert_eq!(ReadStatus::Success.as_str(), "success");
    assert_eq!(ReadStatus::Partial.as_str(), "partial");
    assert_eq!(ReadStatus::Failed.as_str(), "failed");
    assert_eq!(ReadStatus::Skipped.as_str(), "skipped");
}

#[tokio::test]
async fn read_connection_and_scheduler_cover_plan_gates_usage_chats_and_due_enqueue() -> TestResult
{
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_guard, clickhouse) =
        ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: "llm-read-test-secret".to_string(),
            ..PgServiceConfig::default()
        },
    );
    let transport = MockProviderTransport;
    let importer = CountingImporter::default();

    let project_id = Uuid::new_v4();
    let reseller_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'LlmReadProj', $2)"#,
    )
    .bind(project_id)
    .bind(format!("llmread-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    let now: DateTime<Utc> =
        DateTime::parse_from_rfc3339("2026-12-18T12:00:00Z")?.with_timezone(&Utc);

    let stores = ReadStores {
        pool: &pool,
        service: &service,
        clickhouse: Some(&clickhouse),
        valkey: None,
        transport: &transport,
        chat_importer: Some(&importer),
        telemetry_ingestion_disabled: false,
    };
    assert!(format!("{stores:?}").contains("ReadStores"));

    // 1. Missing connection -> Skipped("not enabled")
    let missing_out = read_connection(&stores, Uuid::new_v4(), now).await;
    assert_eq!(missing_out.status, ReadStatus::Skipped);

    // Helper to create connection through PgService so secrets are encrypted properly
    let conn_table = find_table("LlmObservabilityConnection").ok_or("table missing")?;
    let create_conn = |name: &str, provider: &str, secrets: Value, enabled: bool| {
        let mut data = Map::new();
        data.insert("projectId".to_string(), json!(project_id.to_string()));
        data.insert("name".to_string(), json!(name));
        data.insert("provider".to_string(), json!(provider));
        data.insert("secrets".to_string(), json!(secrets.to_string()));
        data.insert("config".to_string(), json!("{}"));
        data.insert("isEnabled".to_string(), json!(enabled));
        data
    };

    // 2. Disabled connection -> Skipped("not enabled")
    let disabled_row = service
        .create(
            conn_table,
            create_conn(
                "Off",
                "anthropic",
                json!({"adminKey": "sk-ant-admin-123"}),
                false,
            ),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;
    let disabled_id = uuid_at(&disabled_row.record, "_id").ok_or("missing id")?;
    assert_eq!(
        read_connection(&stores, disabled_id, now).await.status,
        ReadStatus::Skipped
    );

    // 3. Unknown provider -> record_not_read -> Failed
    let unknown_row = service
        .create(
            conn_table,
            create_conn("Mystery", "UnknownLlm", json!({}), true),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;
    let unknown_id = uuid_at(&unknown_row.record, "_id").ok_or("missing id")?;
    let unknown_out = read_connection(&stores, unknown_id, now).await;
    assert_eq!(unknown_out.status, ReadStatus::Failed);
    assert_eq!(
        unknown_out.error.as_deref(),
        Some(LLM_CONNECTION_UNKNOWN_PROVIDER_MESSAGE)
    );

    // 4. Telemetry ingestion disabled -> Skipped("plan")
    let disabled_stores = ReadStores {
        telemetry_ingestion_disabled: true,
        ..stores
    };
    let skipped_plan = read_connection(&disabled_stores, unknown_id, now).await;
    assert_eq!(skipped_plan.status, ReadStatus::Skipped);
    assert_eq!(
        skipped_plan.error.as_deref(),
        Some(LLM_CONNECTION_PLAN_MESSAGE)
    );

    // 5. Reseller with enableTelemetryFeatures = false -> Skipped("plan")
    sqlx::query(
        r#"INSERT INTO "Reseller" ("_id", "version", "resellerId", "name", "description", "username", "password", "enableTelemetryFeatures")
           VALUES ($1, 1, $2, 'NoTel', 'No telemetry', 'notel-user', 'notel-pw', FALSE)"#,
    )
    .bind(reseller_id)
    .bind(format!("res-{}", reseller_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(r#"UPDATE "Project" SET "resellerId" = $1 WHERE "_id" = $2"#)
        .bind(reseller_id)
        .bind(project_id)
        .execute(&pool)
        .await?;
    assert_eq!(
        read_connection(&stores, unknown_id, now).await.status,
        ReadStatus::Skipped
    );
    sqlx::query(r#"UPDATE "Project" SET "resellerId" = NULL WHERE "_id" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await?;

    // 6. Anthropic usage pull with existing same-name Service (tests pick_telemetry_service_name collision!)
    // and another whose telemetry has the next name, whatever it is shown as
    sqlx::query(
        r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug", "telemetryServiceName")
           VALUES ($1, 1, $2, 'Anthropic Prod', 'anthropic-prod', NULL),
                  ($3, 1, $2, 'Assistants', 'assistants', 'Anthropic Prod 2')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(Uuid::new_v4())
    .execute(&pool)
    .await?;
    let anth_row = service
        .create(
            conn_table,
            create_conn(
                "Anthropic Prod",
                "anthropic",
                json!({"adminKey": "sk-ant-admin-01-validkey123456"}),
                true,
            ),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;
    let anth_id = uuid_at(&anth_row.record, "_id").ok_or("missing anth_id")?;
    let anth_out = tokio::time::timeout(
        std::time::Duration::from_secs(15),
        read_connection(&stores, anth_id, now),
    )
    .await
    .map_err(|_| "timeout in step 6 anthropic")?;
    assert_eq!(
        anth_out.status,
        ReadStatus::Success,
        "anth_out={anth_out:?}"
    );

    let anth_service: String = sqlx::query_scalar(
        r#"SELECT s."name" FROM "Service" s
             JOIN "LlmObservabilityConnection" c ON c."serviceId" = s."_id" WHERE c."_id" = $1"#,
    )
    .bind(anth_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(anth_service, "Anthropic Prod 3");

    // Missing ClickHouse fails cleanly and records kept_after_failure
    let no_ch_stores = ReadStores {
        clickhouse: None,
        ..stores
    };
    let no_ch_out = tokio::time::timeout(
        std::time::Duration::from_secs(15),
        read_connection(&no_ch_stores, anth_id, now),
    )
    .await
    .map_err(|_| "timeout in step 6b no_ch")?;
    assert_eq!(no_ch_out.status, ReadStatus::Failed);

    // 7. Cursor hourly pull
    let cur_row = service
        .create(
            conn_table,
            create_conn(
                "Cursor Team",
                "cursor",
                json!({"apiKey": "crsr_team_key"}),
                true,
            ),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;
    let cur_id = uuid_at(&cur_row.record, "_id").ok_or("missing cur_id")?;
    // Seed a recent pullState (including membersDay) so Cursor reads just 1 hour window without 7-day member sleeps
    sqlx::query(r#"UPDATE "LlmObservabilityConnection" SET "pullState" = $1 WHERE "_id" = $2"#)
        .bind(json!({
            "windowEnd": "2026-12-18T11:00:00.000Z",
            "settledDay": "2026-12-17T00:00:00.000Z",
            "membersDay": "2026-12-18"
        }))
        .bind(cur_id)
        .execute(&pool)
        .await?;
    let cur_out = tokio::time::timeout(
        std::time::Duration::from_secs(15),
        read_connection(&stores, cur_id, now),
    )
    .await
    .map_err(|_| "timeout in step 7 cursor")?;
    assert_eq!(cur_out.status, ReadStatus::Success, "cur_out={cur_out:?}");
    assert_eq!(
        cur_out.result.get("bucket").and_then(Value::as_str),
        Some("hour")
    );

    // 8. ClaudeEnterprise company tool: 1st read creates new service -> Partial (privacy delay); 2nd read imports turns -> Success!
    let ce_row = service
        .create(
            conn_table,
            create_conn(
                "Claude Ent",
                "claude-enterprise",
                json!({"complianceAccessKey": "sk-ant-api01-compliance-key-valid-123"}),
                true,
            ),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;
    let ce_id = uuid_at(&ce_row.record, "_id").ok_or("missing ce_id")?;
    let ce_first = tokio::time::timeout(
        std::time::Duration::from_secs(15),
        read_connection(&stores, ce_id, now),
    )
    .await
    .map_err(|_| "timeout in step 8a claude-enterprise first")?;
    assert_eq!(
        ce_first.status,
        ReadStatus::Partial,
        "ce_first={ce_first:?}"
    );
    // A person calls its service otherwise: its conversations still name it as before.
    sqlx::query(
        r#"UPDATE "Service" SET "telemetryServiceName" = "name", "name" = 'Our assistant'
            WHERE "projectId" = $1 AND "name" = 'Claude Ent'"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;
    let ce_second = tokio::time::timeout(
        std::time::Duration::from_secs(15),
        read_connection(&stores, ce_id, now),
    )
    .await
    .map_err(|_| "timeout in step 8b claude-enterprise second")?;
    assert_eq!(
        ce_second.status,
        ReadStatus::Success,
        "ce_second={ce_second:?}"
    );
    assert!(importer.imported_batches.load(Ordering::SeqCst) >= 1);
    assert_eq!(
        *importer.service_name.lock(),
        json!({ "key": "service.name", "value": { "stringValue": "Claude Ent" } })
    );

    // Missing chat_importer fails cleanly
    let no_imp_stores = ReadStores {
        chat_importer: None,
        ..stores
    };
    assert_eq!(
        tokio::time::timeout(
            std::time::Duration::from_secs(15),
            read_connection(&no_imp_stores, ce_id, now),
        )
        .await
        .map_err(|_| "timeout in step 8c no_imp")?
        .status,
        ReadStatus::Failed
    );

    // 9. Scheduler: enqueue_read + enqueue_due_reads (including out_of_time short-circuit & Cursor 60m interval)
    enqueue_read(&pool, anth_id)
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(enqueue_due_reads(&pool, now, &|| true).await?, 0);

    sqlx::query(
        r#"UPDATE "LlmObservabilityConnection" SET "nextPullAt" = NULL WHERE "_id" IN ($1, $2)"#,
    )
    .bind(anth_id)
    .bind(cur_id)
    .execute(&pool)
    .await?;
    let queued = tokio::time::timeout(
        std::time::Duration::from_secs(15),
        enqueue_due_reads(&pool, now, &|| false),
    )
    .await
    .map_err(|_| "timeout in step 9 scheduler")??;
    assert!(queued >= 2);

    Ok(())
}

/// An enabled connection of this name that nobody read yet.
async fn never_read(
    service: &PgService,
    project_id: Uuid,
    name: &str,
) -> Result<Connection, Box<dyn std::error::Error>> {
    let table = find_table("LlmObservabilityConnection").ok_or("LlmObservabilityConnection")?;
    let row = Map::from_iter([
        ("projectId".to_string(), json!(project_id)),
        ("name".to_string(), json!(name)),
        ("provider".to_string(), json!("anthropic")),
        (
            "secrets".to_string(),
            json!(json!({ "adminKey": "sk-ant-admin-01-test" }).to_string()),
        ),
        ("config".to_string(), json!("{}")),
        ("isEnabled".to_string(), json!(true)),
    ]);
    let created = service
        .create(table, row, &InteractionProps::root(), Vec::new())
        .await?;
    let id = uuid_at(&created.record, "_id").ok_or("no id")?;
    Ok(read_enabled_connection(service, id)
        .await?
        .ok_or("not enabled")?)
}

/// The telemetry services of connections with one name are told apart by a number, also when the
/// connections are read for the first time at the same moment (#17151).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn connections_of_one_name_read_at_once_have_a_service_each() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: "llm-read-test-secret".to_string(),
            ..PgServiceConfig::default()
        },
    );
    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'At once', $2)"#,
    )
    .bind(project_id)
    .bind(format!("at-once-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    let stores = ReadStores {
        pool: &pool,
        service: &service,
        clickhouse: None,
        valkey: None,
        transport: &MockProviderTransport,
        chat_importer: None,
        telemetry_ingestion_disabled: false,
    };
    for round in 0..20 {
        let name = format!("Gateway of team {round}");
        let first = never_read(&service, project_id, &name).await?;
        let second = never_read(&service, project_id, &name).await?;
        let (first, second) = tokio::join!(
            ensure_telemetry_service(&stores, &first, "AI"),
            ensure_telemetry_service(&stores, &second, "AI"),
        );
        let ((first_id, first, _), (second_id, second, _)) = (first?, second?);
        assert_ne!(first_id, second_id);
        let mut names = [first, second];
        names.sort();
        assert_eq!(names, [name.clone(), format!("{name} 2")]);
    }

    // A deleted service keeps its name.
    sqlx::query(
        r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug", "deletedAt")
           VALUES ($1, 1, $2, 'Old gateway', 'old-gateway', NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .execute(&pool)
    .await?;
    let connection = never_read(&service, project_id, "Old gateway").await?;
    let (_, name, is_new) = ensure_telemetry_service(&stores, &connection, "AI").await?;
    assert_eq!((name.as_str(), is_new), ("Old gateway 2", true));
    Ok(())
}
