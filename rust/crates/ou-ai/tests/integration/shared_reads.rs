//! The reads OneUptime AI shares with the MCP server, which the server's app installs when it
//! starts.

use std::sync::Arc;

use async_trait::async_trait;
use chrono::{Duration, Utc};
use ou_ai::shared_tool_reads::install_shared_tool_reader;
use ou_ai::ClickHouseQueryClient;
use ou_db_ch::{ClickHouseClient, ClickHouseError};
use ou_mcp::SharedToolReads;
use serde_json::{json, Value};
use uuid::Uuid;

/// Installs them for this test's process, on a server with every product on.
pub(crate) fn install() {
    install_shared_tool_reader(Arc::new(SharedToolReads::default()));
}

/// What the rows of a shared read's answer say in `field`, in the answer's order.
pub(crate) fn fields<'a>(told: &'a str, field: &str) -> Vec<&'a str> {
    let field = format!("{field}=");
    told.lines()
        .filter_map(|line| line.strip_prefix("- "))
        .filter_map(|row| row.split(" | ").find_map(|cell| cell.strip_prefix(&field)))
        .collect()
}

/// A made-up telemetry, and the store that the shared reads read.
#[derive(Debug)]
pub(crate) struct WithStore<T>(pub(crate) T, pub(crate) ClickHouseClient);

#[async_trait]
impl<T: ClickHouseQueryClient> ClickHouseQueryClient for WithStore<T> {
    async fn query_json_rows(&self, sql: &str) -> Result<Vec<Value>, String> {
        self.0.query_json_rows(sql).await
    }

    fn native_client(&self) -> Option<&ClickHouseClient> {
        Some(&self.1)
    }
}

/// Stores a line that `writer` logged ten minutes ago.
pub(crate) async fn store_log_line(
    store: &ClickHouseClient,
    project: Uuid,
    writer: Uuid,
    severity: &str,
    body: &str,
) -> Result<(), ClickHouseError> {
    let at = Utc::now() - Duration::minutes(10);
    let line = json!({
        "_id": Uuid::new_v4().to_string(),
        "projectId": project.to_string(),
        "primaryEntityId": writer.to_string(),
        "primaryEntityType": "OpenTelemetry",
        "time": at.format("%Y-%m-%d %H:%M:%S%.6f").to_string(),
        "timeUnixNano": at.timestamp_nanos_opt().unwrap_or_default(),
        "severityText": severity,
        "severityNumber": 9,
        "body": body,
        "attributes": {},
        "retentionDate": "2099-01-01 00:00:00",
        "createdAt": at.format("%Y-%m-%d %H:%M:%S").to_string(),
    });
    store
        .insert_json_each_row_bytes("LogItemV3", line.to_string().as_bytes())
        .await
}

/// Stores a sign-in of `user` that `writer` saw ten minutes ago.
pub(crate) async fn store_sign_in(
    store: &ClickHouseClient,
    project: Uuid,
    writer: Uuid,
    user: &str,
) -> Result<(), ClickHouseError> {
    let at = Utc::now() - Duration::minutes(10);
    let sign_in = json!({
        "_id": Uuid::new_v4().to_string(),
        "projectId": project.to_string(),
        "primaryEntityId": writer.to_string(),
        "time": at.format("%Y-%m-%d %H:%M:%S%.6f").to_string(),
        "className": "Authentication",
        "principalUser": user,
        "observables": [user],
        "attributes": {},
        "retentionDate": "2099-01-01 00:00:00",
        "createdAt": at.format("%Y-%m-%d %H:%M:%S").to_string(),
    });
    store
        .insert_json_each_row_bytes("SecurityEventItemV1", sign_in.to_string().as_bytes())
        .await
}
