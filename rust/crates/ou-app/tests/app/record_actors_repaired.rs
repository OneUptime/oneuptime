//! What an earlier build wrote of who made a record and who changed it last is corrected once,
//! in PostgreSQL and in the audit log (#16976).

use chrono::{Duration, Utc};
use ou_app::data_migration_domain::AppDomainDataMigrationRunner;
use ou_db_ch::format_clickhouse_datetime;
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_setup::migrations_17x::DomainDataMigrationRunner;
use serde_json::{json, Value};
use sqlx::PgPool;

use crate::support::{rows_once, Services, TestResult};

const REPAIR: &str = "Repair:RecordsSayWhichKeyOrAssistantMadeThem";
const PROJECT: &str = "10000000-0000-4000-8000-000000000001";
const PERSON: &str = "10000000-0000-4000-8000-000000000002";
const COLLEAGUE: &str = "10000000-0000-4000-8000-000000000003";
const KEY: &str = "10000000-0000-4000-8000-000000000004";
const WORKFLOW: &str = "10000000-0000-4000-8000-000000000005";
const ASSISTANT: &str = "10000000-0000-4000-8000-000000000006";
const GONE: &str = "10000000-0000-4000-8000-000000000007";
/// When the Node release wrote that somebody changed a record.
const THEN: &str = "2026-11-19";

/// Labels as an earlier build left them, by name: whether anything wrote them since they were
/// made, the person they name as their creator, the six columns that say who made and who
/// changed them (kind, ID, time, kind, ID, person), and what those should say.
fn labels() -> Vec<(&'static str, bool, Option<&'static str>, Value, Value)> {
    vec![
        (
            "made with a key",
            false,
            None,
            json!(["APIKey", KEY, null, "APIKey", KEY, null]),
            json!(["ApiKey", KEY, null, null, null, null]),
        ),
        (
            "made by a person",
            false,
            Some(PERSON),
            json!(["User", PERSON, null, "User", PERSON, PERSON]),
            json!(["User", null, null, null, null, null]),
        ),
        (
            "made by an assistant, changed with the master key",
            true,
            Some(PERSON),
            json!([
                "MCPOAuth",
                ASSISTANT,
                null,
                "MasterAPIKey",
                ASSISTANT,
                COLLEAGUE
            ]),
            json!(["McpClient", ASSISTANT, null, "MasterAdmin", null, COLLEAGUE]),
        ),
        (
            "made with the master key, changed by an assistant",
            true,
            Some(COLLEAGUE),
            json!(["MasterAPIKey", null, null, "MCPOAuth", ASSISTANT, PERSON]),
            json!(["MasterAdmin", null, null, "McpClient", ASSISTANT, PERSON]),
        ),
        (
            "made through MCP with a key, changed with it after a person",
            true,
            None,
            json!(["Public", null, THEN, "APIKey", KEY, PERSON]),
            json!([null, null, null, "ApiKey", KEY, null]),
        ),
        (
            "changed through MCP with a key after that",
            true,
            None,
            json!(["APIKey", KEY, null, "Public", KEY, PERSON]),
            json!(["ApiKey", KEY, null, "ApiKey", KEY, null]),
        ),
        (
            "changed by a colleague after the Node release",
            true,
            Some(PERSON),
            json!(["User", null, THEN, "User", COLLEAGUE, COLLEAGUE]),
            json!(["User", null, null, "User", null, COLLEAGUE]),
        ),
        (
            "made for a person, as the request named them",
            true,
            Some(PERSON),
            json!(["System", PERSON, null, "System", PERSON, PERSON]),
            json!(["User", null, null, "User", null, PERSON]),
        ),
        (
            "made for a person, as its creator",
            false,
            Some(PERSON),
            json!(["System", null, null, "System", null, null]),
            json!(["User", null, null, null, null, null]),
        ),
        (
            "made by OneUptime",
            true,
            None,
            json!(["System", null, null, "System", null, null]),
            json!(["System", null, null, null, null, null]),
        ),
        // What the Node release wrote, before OneUptime wrote the record again on its own.
        (
            "changed by a person",
            true,
            Some(PERSON),
            json!(["User", null, THEN, "System", null, PERSON]),
            json!(["User", null, THEN, "User", null, PERSON]),
        ),
        (
            "changed with a key",
            true,
            None,
            json!(["ApiKey", KEY, THEN, "System", KEY, null]),
            json!(["ApiKey", KEY, THEN, "ApiKey", KEY, null]),
        ),
        (
            "changed by a workflow",
            true,
            None,
            json!(["Workflow", WORKFLOW, THEN, "System", WORKFLOW, null]),
            json!(["Workflow", WORKFLOW, THEN, "Workflow", WORKFLOW, null]),
        ),
        (
            "changed by an assistant",
            true,
            Some(PERSON),
            json!(["McpClient", ASSISTANT, THEN, "System", ASSISTANT, PERSON]),
            json!(["McpClient", ASSISTANT, THEN, "McpClient", ASSISTANT, PERSON]),
        ),
        (
            "changed with a key that is gone",
            true,
            None,
            json!([null, null, THEN, "System", GONE, null]),
            json!([null, null, THEN, null, null, null]),
        ),
        // Right as they are.
        (
            "changed by an assistant, and by nobody since",
            true,
            None,
            json!(["ApiKey", KEY, THEN, "McpClient", ASSISTANT, PERSON]),
            json!(["ApiKey", KEY, THEN, "McpClient", ASSISTANT, PERSON]),
        ),
        (
            "from before any of it was kept",
            true,
            Some(PERSON),
            json!([null, null, null, null, null, null]),
            json!([null, null, null, null, null, null]),
        ),
    ]
}

/// The project, its people, and what else can make and change records.
async fn seed(pool: &PgPool) -> TestResult {
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES ('{PROJECT}', 'Shop', 'shop', 1);
           INSERT INTO "User" ("_id", "email", "slug", "version")
           VALUES ('{PERSON}', 'ada@example.com', 'ada', 1), ('{COLLEAGUE}', 'grace@example.com', 'grace', 1);
           INSERT INTO "ApiKey" ("_id", "projectId", "name", "slug", "expiresAt", "apiKey", "version")
           VALUES ('{KEY}', '{PROJECT}', 'Terraform', 'terraform', now() + interval '1 year', 'hashed', 1);
           INSERT INTO "Workflow" ("_id", "projectId", "name", "slug", "version")
           VALUES ('{WORKFLOW}', '{PROJECT}', 'Tidy up', 'tidy-up', 1);
           INSERT INTO "McpOAuthGrant" ("_id", "projectId", "userId", "name", "clientId", "scope", "resource", "expiresAt", "version")
           VALUES ('{ASSISTANT}', '{PROJECT}', '{PERSON}', 'Assistant', 'client', 'write', 'https://oneuptime.example.com/mcp', now() + interval '1 year', 1);
           -- More of one table than one statement writes.
           INSERT INTO "Label" ("projectId", "name", "slug", "color", "version", "createdByActorType", "createdByActorId")
           SELECT '{PROJECT}', 'many ' || n, 'many-' || n, '#000000', 1, 'APIKey', '{KEY}' FROM generate_series(1, 5001) n"#
    )))
    .execute(pool)
    .await?;
    for (name, is_written_since, creator, written, _) in labels() {
        sqlx::query(
            r#"INSERT INTO "Label" ("projectId", "name", "slug", "color", "version", "createdAt", "updatedAt",
                 "createdByUserId", "createdByActorType", "createdByActorId",
                 "lastModifiedAt", "lastModifiedByActorType", "lastModifiedByActorId", "lastModifiedByUserId")
               VALUES ($1::uuid, $2, $2, '#000000', 7, '2026-11-01', CASE WHEN $3 THEN '2026-12-20'::timestamptz ELSE '2026-11-01' END,
                 $4::uuid, $5->>0, ($5->>1)::uuid,
                 ($5->>2)::timestamptz, $5->>3, ($5->>4)::uuid, ($5->>5)::uuid)"#,
        )
        .bind(PROJECT)
        .bind(name)
        .bind(is_written_since)
        .bind(creator)
        .bind(written)
        .execute(pool)
        .await?;
    }
    Ok(())
}

/// What a label says, and which transaction wrote it last.
async fn label(pool: &PgPool, name: &str) -> TestResult<(Value, String)> {
    Ok(sqlx::query_as(
        r#"SELECT jsonb_build_array("createdByActorType", "createdByActorId", "lastModifiedAt"::date,
                    "lastModifiedByActorType", "lastModifiedByActorId", "lastModifiedByUserId"),
                  xmin::text
           FROM "Label" WHERE "name" = $1 AND "version" = 7 AND "updatedAt" < '2026-12-21'"#,
    )
    .bind(name)
    .fetch_one(pool)
    .await?)
}

#[tokio::test]
async fn what_an_earlier_build_wrote_of_who_made_a_record_is_corrected_once() -> TestResult {
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let Some((_database, clickhouse)) = fresh_clickhouse_tables(&["AuditLogV2"]).await? else {
        return Ok(());
    };
    let pool = services.db.connect().await?;
    seed(&pool).await?;
    let entries = [
        ("APIKey", Some("Terraform"), "API"),
        ("MCPOAuth", None, "User"),
        ("MasterAPIKey", Some("Master API Key"), "MasterAdmin"),
        ("Public", Some("Terraform"), "API"),
        ("Public", None, "Public"),
        ("User", None, "User"),
    ];
    let now = Utc::now();
    let mut rows = String::new();
    for (place, (written, key_name, _)) in entries.iter().enumerate() {
        let entry = json!({
            "projectId": PROJECT, "resourceType": "Label", "resourceId": place.to_string(),
            "action": "Create", "userType": written, "apiKeyName": key_name, "changes": "[]",
            "_id": place.to_string(), "createdAt": format_clickhouse_datetime(now),
            "retentionDate": format_clickhouse_datetime(now + Duration::days(30)),
        });
        rows.push_str(&format!("{entry}\n"));
    }
    clickhouse
        .insert_json_each_row_bytes("AuditLogV2Local", rows.as_bytes())
        .await?;

    let runner = |clickhouse| {
        AppDomainDataMigrationRunner::new(
            pool.clone(),
            clickhouse,
            None,
            &services.env(&[]),
            "record-actors-encryption-0123456789".to_string(),
            None,
        )
    };
    let without_clickhouse = runner(None).run_domain_migration(REPAIR).await;
    assert!(without_clickhouse.is_err_and(|error| error.contains("ClickHouse connection")));

    let mut before = Vec::new();
    for (name, ..) in labels() {
        before.push(label(&pool, name).await?.1);
    }
    let runner = runner(Some(clickhouse.clone()));
    runner.run_domain_migration(REPAIR).await?;
    let mut corrected = Vec::new();
    for ((name, _, _, written, right), written_by) in labels().into_iter().zip(before) {
        let (says, last_written_by) = label(&pool, name).await?;
        assert_eq!(says, right, "{name}");
        // What was right was not written again.
        assert_eq!(last_written_by == written_by, written == right, "{name}");
        corrected.push(last_written_by);
    }
    let kinds: Vec<(Option<String>, i64)> = sqlx::query_as(
        r#"SELECT "createdByActorType", count(*) FROM "Label" WHERE "name" LIKE 'many %' GROUP BY 1"#,
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(kinds, [(Some("ApiKey".to_string()), 5001)]);

    let done =
        "SELECT mutation_id FROM system.mutations WHERE database = currentDatabase() AND is_done";
    rows_once(&clickhouse, done, 1).await?;
    let told = rows_once(
        &clickhouse,
        "SELECT userType FROM AuditLogV2Local ORDER BY resourceId",
        entries.len(),
    )
    .await?;
    assert_eq!(
        told,
        entries.map(|(_, _, right)| json!({ "userType": right }))
    );

    // Run again, as after a server that stopped half-way, it changes no record.
    runner.run_domain_migration(REPAIR).await?;
    for ((name, ..), written_by) in labels().into_iter().zip(corrected) {
        assert_eq!(label(&pool, name).await?.1, written_by, "{name}");
    }
    pool.close().await;
    Ok(())
}
