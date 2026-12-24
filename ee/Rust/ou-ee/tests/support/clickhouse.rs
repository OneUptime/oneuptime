//! Live ClickHouse helper for `ou-ee` integration tests.
//!
//! Uses `ou_db_ch::testing::fresh_clickhouse()` when the server runs the full
//! `oneuptime` cluster (as in CI and Docker Compose), and falls back to a
//! fresh per-test database with the `AuditLogV2` `MergeTree` table when
//! `OU_TEST_CLICKHOUSE_URL` points to a single-node local ClickHouse instance
//! without the `oneuptime` cluster configured.

use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
use ou_testkit::TestClickHouseDatabase;

const AUDIT_LOG_V2_SINGLE_NODE_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS AuditLogV2
(
    `projectId` String,
    `resourceType` String,
    `resourceId` String,
    `resourceName` Nullable(String),
    `rootResourceType` Nullable(String),
    `rootResourceId` Nullable(String),
    `action` String,
    `userId` Nullable(String),
    `userName` Nullable(String),
    `userEmail` Nullable(String),
    `userType` Nullable(String),
    `apiKeyId` Nullable(String),
    `apiKeyName` Nullable(String),
    `mcpOAuthGrantId` Nullable(String),
    `mcpClientName` Nullable(String),
    `workflowId` Nullable(String),
    `workflowName` Nullable(String),
    `workflowRunAs` Nullable(String),
    `workflowRunAsCustomRoleName` Nullable(String),
    `workflowRunAsGiverUserId` Nullable(String),
    `workflowRunAsGiverApiKeyId` Nullable(String),
    `workflowRunAsGiverName` Nullable(String),
    `changes` String,
    `retentionDate` DateTime,
    `_id` String,
    `createdAt` DateTime
)
ENGINE = MergeTree()
PARTITION BY (toYYYYMM(createdAt))
PRIMARY KEY (projectId, createdAt)
ORDER BY (projectId, createdAt, resourceType, resourceId)
SETTINGS non_replicated_deduplication_window = 10000
"#;

pub async fn fresh_audit_clickhouse(
) -> Result<Option<(TestClickHouseDatabase, ClickHouseClient)>, Box<dyn std::error::Error>> {
    match ou_db_ch::testing::fresh_clickhouse().await {
        Ok(opt) => Ok(opt),
        Err(err) => {
            let msg = err.to_string();
            if !msg.contains("no cluster named 'oneuptime'")
                && !msg.contains("cluster 'oneuptime'")
                && !msg.contains("Requested cluster")
            {
                return Err(Box::new(err));
            }
            let Some(db) = TestClickHouseDatabase::reserve()? else {
                return Ok(None);
            };
            let mut admin_cfg = ClickHouseConfig::new(db.server().base_url.clone());
            admin_cfg.database = "default".to_string();
            admin_cfg.username = db.server().username.clone();
            admin_cfg.password = db.server().password.clone();
            let admin_client = ClickHouseClient::new(admin_cfg)?;
            admin_client
                .execute(&format!("CREATE DATABASE IF NOT EXISTS {}", db.database()))
                .await?;
            let client = ou_db_ch::testing::client_for(&db)?;
            client.execute(AUDIT_LOG_V2_SINGLE_NODE_DDL).await?;
            Ok(Some((db, client)))
        }
    }
}
