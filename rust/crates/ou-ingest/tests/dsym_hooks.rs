//! A build's symbols written through `PgService` with the hooks the app registers
//! (`OU_TEST_PG_URL`; skipped without it): what is refused, and how what is kept is written
//! (Node's `TelemetryDsymService`).

use ou_db_pg::{
    DbError, InteractionProps, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor,
};
use ou_ingest::dsym::encode_apple_symbols;
use ou_ingest::host_collector::register_model_hooks;
use serde_json::{json, Value};
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

#[tokio::test]
async fn a_builds_symbols_are_checked_and_kept_one_way() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" (_id, version, name, slug) VALUES ($1, 1, 'Acme', 'acme')"#,
    )
    .bind(project)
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
    let table = ou_db_pg::find_table("TelemetryDsym").ok_or("the table")?;
    let symbols = encode_apple_symbols(0x100, [(0x10, "main"), (0x40, "crash")]);
    let whole = json!({
        "projectId": project,
        "debugId": "8f1c2d3e4a5b6c7d8e9f0a1b2c3d4e5f",
        "binaryName": " Shop ",
        "architecture": "arm64",
        "symbols": symbols,
        // Never the writer's to say.
        "sizeInBytes": 1,
        "symbolCount": 99,
    });
    let root = InteractionProps::root();
    let create = |change: Value| {
        let mut data = whole.as_object().cloned().unwrap_or_default();
        data.extend(change.as_object().cloned().unwrap_or_default());
        service.create(table, data, &root, Vec::new())
    };
    for (change, refusal) in [
        (
            json!({ "debugId": "main" }),
            "The binary's UUID is required: 32 hexadecimal digits, with or without dashes.",
        ),
        (json!({ "symbols": "" }), "The dSYM's symbols are required."),
        (
            json!({ "symbols": "main 0x10" }),
            "The dSYM's symbols are not in the form OneUptime keeps them. Upload the dSYM itself, or what the OneUptime CLI reads from it.",
        ),
        (json!({ "binaryName": " " }), "The binary's name is required."),
        (
            json!({ "architecture": null }),
            "The binary's architecture is required.",
        ),
    ] {
        let refused = create(change).await.map(|_| ());
        assert_eq!(refused, Err(DbError::BadData(refusal.to_string())));
    }

    create(json!({})).await?;
    let kept: (String, String, i32, i32) = sqlx::query_as(
        r#"SELECT "debugId", "binaryName", "sizeInBytes", "symbolCount" FROM "TelemetryDsym""#,
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        kept,
        (
            "8F1C2D3E-4A5B-6C7D-8E9F-0A1B2C3D4E5F".to_string(),
            "Shop".to_string(),
            i32::try_from(symbols.len())?,
            2,
        )
    );
    Ok(())
}
