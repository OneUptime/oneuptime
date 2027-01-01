use std::sync::Arc;

use ou_db_pg::testing::RecordedChannels;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use uuid::Uuid;

use super::*;
use crate::external_mcp::check::ExternalMcpSettings;
use crate::external_mcp::egress::McpEgress;
use crate::external_mcp::limits::McpTimeouts;
use crate::external_mcp::store::PgExternalMcpServerStore;
use crate::external_mcp::toolkit::ExternalMcpAccess;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[tokio::test]
async fn mcp_changes_covers_capped_truncation_missing_access_and_error_paths() -> TestResult {
    assert_eq!(capped("short", 10), "short");
    let truncated = capped(&"a".repeat(100), 10);
    assert!(truncated.contains("[truncated]"));

    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let db = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let no_mcp = RemediationServices::new(
        pool.clone(),
        Arc::clone(&db),
        Arc::new(RecordedChannels::default()),
    );

    // No external_mcp -> returns early
    let sug_id = Uuid::new_v4();
    make_approved_changes(&no_mcp, sug_id).await;

    // With external_mcp: missing row -> returns cleanly
    let store = Arc::new(PgExternalMcpServerStore::new(
        pool.clone(),
        Arc::clone(&db),
        "test-secret",
        None,
    ));
    let access = ExternalMcpAccess {
        store,
        settings: ExternalMcpSettings {
            timeouts: McpTimeouts::default(),
            egress: McpEgress::default(),
            app_version: None,
            ai_run_id: None,
        },
    };
    let with_mcp = RemediationServices::new(
        pool.clone(),
        Arc::clone(&db),
        Arc::new(RecordedChannels::default()),
    )
    .with_external_mcp(Some(access));
    make_approved_changes(&with_mcp, sug_id).await;

    // Another maker holds the fix's changes: it is left to that one.
    let lock = SharedLock::try_hold(&pool, &format!("{LOCK_NAMESPACE}:{sug_id}"))
        .await?
        .ok_or("the lock was not given back")?;
    make_approved_changes(&with_mcp, sug_id).await;
    lock.release().await;

    // Dropped AutoRemediationSuggestion -> make() returns Err -> error logged cleanly
    sqlx::query(r#"DROP TABLE "AutoRemediationSuggestion" CASCADE"#)
        .execute(&pool)
        .await?;
    make_approved_changes(&with_mcp, sug_id).await;

    Ok(())
}
