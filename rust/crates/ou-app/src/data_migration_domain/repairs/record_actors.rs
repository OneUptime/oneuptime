//! Who made a record and who changed it last, in the words the dashboard reads
//! (`Repair:RecordsSayWhichKeyOrAssistantMadeThem`, #16976).
//!
//! An earlier build of this server wrote `APIKey`, `MCPOAuth`, `MasterAPIKey` and `Public`, which
//! no page reads. It gave a person their own ID as the ID of what acted, told every write it made
//! on its own as a change by `System`, and never wrote when somebody changed a record.

use ou_schema_ir::PgTableDescriptor;
use ou_workers::ExecutorDeps;
use sqlx::PgPool;
use uuid::Uuid;

/// The most rows one statement writes, so that no server that still runs waits long for one.
const ROWS_PER_STATEMENT: usize = 5_000;

/// The columns that say who made a record, and who changed it last and when.
const ACTOR_COLUMNS: &str = r#""createdByActorType", "createdByActorId", "lastModifiedAt", "lastModifiedByActorType", "lastModifiedByActorId", "lastModifiedByUserId""#;

/// What kind of caller made the row `r` of this table, and what kind changed it last.
///
/// What OneUptime made for a person it names is that person's. A record nobody wrote since it was
/// made has no last change. `System` and `Public` are nobody's change: whose the one before was is
/// still told by the IDs beside them.
fn kinds(table: &PgTableDescriptor) -> String {
    let creator = match table.find_column("createdByUserId") {
        Some(_) => r#"r."createdByUserId""#,
        None => "NULL::uuid",
    };
    format!(
        r#"SELECT
  CASE r."createdByActorType"
    WHEN 'APIKey' THEN 'ApiKey'
    WHEN 'MCPOAuth' THEN 'McpClient'
    WHEN 'MasterAPIKey' THEN 'MasterAdmin'
    WHEN 'Public' THEN NULL
    WHEN 'System' THEN CASE WHEN COALESCE(r."createdByActorId", {creator}) IS NULL THEN 'System' ELSE 'User' END
    ELSE r."createdByActorType"
  END AS "made",
  CASE
    WHEN r."updatedAt" = r."createdAt" THEN NULL
    WHEN r."lastModifiedByActorType" = 'APIKey' THEN 'ApiKey'
    WHEN r."lastModifiedByActorType" = 'MCPOAuth' THEN 'McpClient'
    WHEN r."lastModifiedByActorType" = 'MasterAPIKey' THEN 'MasterAdmin'
    WHEN r."lastModifiedByActorType" NOT IN ('System', 'Public') THEN r."lastModifiedByActorType"
    WHEN COALESCE(r."lastModifiedByActorId", r."lastModifiedByUserId") = r."lastModifiedByUserId" THEN 'User'
    WHEN EXISTS (SELECT FROM public."ApiKey" k WHERE k."_id" = r."lastModifiedByActorId") THEN 'ApiKey'
    WHEN EXISTS (SELECT FROM public."Workflow" w WHERE w."_id" = r."lastModifiedByActorId") THEN 'Workflow'
    WHEN EXISTS (SELECT FROM public."McpOAuthGrant" g WHERE g."_id" = r."lastModifiedByActorId") THEN 'McpClient'
  END AS "changed""#
    )
}

/// What [`ACTOR_COLUMNS`] of the row `r` should hold, by its [`kinds`].
///
/// The time stays only beside the change it was written with. This server wrote none, so beside a
/// change of its own it is the time of an earlier one, by somebody else.
const CORRECTED: &str = r#"kinds."made",
  CASE WHEN kinds."made" IN ('ApiKey', 'McpClient', 'Workflow') THEN r."createdByActorId" END,
  CASE WHEN r."lastModifiedByActorType" IN ('APIKey', 'MCPOAuth', 'MasterAPIKey')
         OR r."lastModifiedByActorId" = r."lastModifiedByUserId"
         OR (kinds."changed" IN ('ApiKey', 'Workflow') AND r."lastModifiedByUserId" IS NOT NULL)
       THEN NULL ELSE r."lastModifiedAt" END,
  kinds."changed",
  CASE WHEN kinds."changed" IN ('ApiKey', 'McpClient', 'Workflow') THEN r."lastModifiedByActorId" END,
  CASE WHEN kinds."changed" IN ('User', 'McpClient', 'MasterAdmin') THEN r."lastModifiedByUserId" END"#;

/// Corrects every record, and what the audit log says of who made each change.
pub(super) async fn say_who_made_records(deps: &ExecutorDeps) -> Result<(), String> {
    let clickhouse = deps
        .clickhouse
        .as_ref()
        .ok_or("this repair requires a ClickHouse connection, which was not provided")?;
    let mut records = 0;
    for table in ou_schema_ir::pg_tables() {
        records += correct_table(&deps.pool, table)
            .await
            .map_err(|error| format!("{}: {error}", table.table_name))?;
    }
    clickhouse
        .execute_on_server_with_settings(
            &audit_log_statement(clickhouse.database(), &super::cluster(deps)),
            &[("mutations_sync", "0")],
        )
        .await
        .map_err(|error| error.to_string())?;
    tracing::info!(
        records,
        "Records say which API key, assistant or person made and changed them."
    );
    Ok(())
}

/// Corrects one table: looks for its wrong rows once, and writes some of them at a time.
async fn correct_table(pool: &PgPool, table: &PgTableDescriptor) -> Result<usize, sqlx::Error> {
    let (name, kinds) = (table.table_name, kinds(table));
    let find = format!(
        r#"SELECT r."_id" FROM public."{name}" r CROSS JOIN LATERAL ({kinds}) kinds
           WHERE ({ACTOR_COLUMNS}) IS DISTINCT FROM ({CORRECTED})"#
    );
    let wrong: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(find))
        .fetch_all(pool)
        .await?;
    let correct = format!(
        r#"UPDATE public."{name}" r SET ({ACTOR_COLUMNS}) = (SELECT {CORRECTED} FROM ({kinds}) kinds)
           WHERE r."_id" = ANY($1)"#
    );
    for ids in wrong.chunks(ROWS_PER_STATEMENT) {
        sqlx::query(sqlx::AssertSqlSafe(correct.as_str()))
            .bind(ids)
            .execute(pool)
            .await?;
    }
    Ok(wrong.len())
}

/// The audit log says an API key as `API`, and an assistant as the person it acted for. A call
/// through MCP with a key was told as `Public`, with the key's name.
fn audit_log_statement(database: &str, cluster: &str) -> String {
    format!(
        "ALTER TABLE {database}.AuditLogV2Local ON CLUSTER '{cluster}' \
         UPDATE userType = multiIf(userType = 'MCPOAuth', 'User', userType = 'MasterAPIKey', 'MasterAdmin', 'API') \
         WHERE userType IN ('APIKey', 'MCPOAuth', 'MasterAPIKey') OR (userType = 'Public' AND notEmpty(ifNull(apiKeyName, '')))"
    )
}
