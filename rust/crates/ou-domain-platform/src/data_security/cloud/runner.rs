//! Cloud configuration read scheduling & execution (`DataSecurity:ReadDueConnections`
//! and `DataSecurity:ReadConnection`), ported from Node's `DataSecurityRunner.ts`
//! (`dueConnections`, `listDataSecurityConnections`, `lastReadsSince`,
//! `postureChangesByConnection`, `readConnection`, `proposeOwnersAfterFirstRead`) at
//! `9d77202ce4e`.

use super::super::content_scan::findings::{FAILED, PARTLY_SUCCEEDED, SUCCEEDED};
use super::super::discovery::record_cloud_reads;
use super::super::jobs::{is_aws_account_id, queue_propose_project_store_owners};
use super::super::kinds::provider as store_provider;
use super::super::response::service::connected_accounts;
use super::aws_reader::{
    get_aws_read_account_scope, read_aws_data_security, AwsDataSecurityReadOptions,
};
use super::azure_reader::{read_azure_data_security, AzureDataSecurityReadOptions};
use super::gcp_reader::{read_gcp_data_security, GcpDataSecurityReadOptions};
use super::{DEFAULT_MAX_DURATION_SECS, DEFAULT_MAX_REQUESTS};
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_database_agent::js::utf16_prefix;
use ou_db_ch::{
    format_clickhouse_datetime64, ChParamType, ClickHouseClient, ParamOptions, QuerySettings,
    Statement, TimeoutOverflowMode,
};
use ou_db_pg::{find_table, InteractionProps};
use ou_domain_core::cloud_costs::records::ReadBudget;
use ou_domain_core::cloud_savings::cloud::ConnectionSettings;
use ou_domain_core::cloud_savings::clouds::Clouds;
use ou_runtime::job_places::WaitsOutside;
use ou_telemetry::otlp_codec::TABLE_CHANGE_EVENT_V1;
use ou_workers::executors::support::ExecutorDeps;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use std::time::Duration as StdDuration;
use uuid::Uuid;

/// `DataSecurityScanKind.Configuration`.
pub const CONFIGURATION_SCAN_KIND: &str = "Configuration";
/// How often a connection's configuration is read when nothing changed (`CONFIGURATION_READ_INTERVAL_IN_HOURS`).
pub const CONFIGURATION_READ_INTERVAL_IN_HOURS: i64 = 24;
/// Minimum spacing before a posture change triggers another read (`POSTURE_CHANGE_READ_INTERVAL_IN_HOURS`).
pub const POSTURE_CHANGE_READ_INTERVAL_IN_HOURS: i64 = 3;
/// Most changed accounts read from ClickHouse in one pass (`MAX_CHANGED_ACCOUNTS_READ`).
pub const MAX_CHANGED_ACCOUNTS_READ: u64 = 10_000;
/// Connections fetched per page (`DATA_SECURITY_CONNECTIONS_PAGE_SIZE`).
pub const DATA_SECURITY_CONNECTIONS_PAGE_SIZE: i64 = 1_000;

/// Config key storing the opt-in Data Security level on `CloudConnection.config`.
pub const DATA_SECURITY_FIELD_KEY: &str = "dataSecurity";
/// Levels where configuration reading is enabled (every level except `"off"`).
const DATA_SECURITY_ON_LEVELS: &[&str] = &["configuration", "content"];

/// Cloud audit operations that alter store exposure, encryption, or sharing
/// (`POSTURE_CHANGING_OPERATIONS`).
pub const POSTURE_CHANGING_OPERATIONS: &[&str] = &[
    "s3:PutBucketPolicy",
    "s3:DeleteBucketPolicy",
    "s3:PutBucketAcl",
    "s3:PutObjectAcl",
    "s3:PutBucketPublicAccessBlock",
    "s3:DeleteBucketPublicAccessBlock",
    "s3:PutAccountPublicAccessBlock",
    "s3:DeleteAccountPublicAccessBlock",
    "s3:PutBucketEncryption",
    "s3:DeleteBucketEncryption",
    "s3:PutBucketVersioning",
    "s3:PutBucketLogging",
    "s3:PutBucketReplication",
    "s3:CreateBucket",
    "s3:DeleteBucket",
    "rds:ModifyDBInstance",
    "rds:ModifyDBCluster",
    "rds:ModifyDBSnapshotAttribute",
    "rds:ModifyDBClusterSnapshotAttribute",
    "rds:CreateDBInstance",
    "rds:CopyDBSnapshot",
    "rds:StartExportTask",
    "dynamodb:UpdateContinuousBackups",
    "dynamodb:UpdateTable",
    "redshift:ModifyCluster",
    "es:UpdateDomainConfig",
];

/// SQL returning each connection's last full and per-account configuration read since `$2`
/// (`LAST_CONFIGURATION_READS_STATEMENT`).
pub const LAST_CONFIGURATION_READS_STATEMENT: &str = r#"SELECT "scan"."cloudConnectionId", "account"."accountId", MAX("scan"."startedAt") AS "lastReadAt" FROM "DataSecurityScan" AS "scan" LEFT JOIN LATERAL jsonb_array_elements_text(CASE WHEN jsonb_typeof("scan"."accountScope") = 'array' THEN "scan"."accountScope" END) AS "account"("accountId") ON TRUE WHERE "scan"."kind" = $1 AND "scan"."startedAt" >= $2 AND "scan"."cloudConnectionId" IS NOT NULL AND "scan"."deletedAt" IS NULL GROUP BY "scan"."cloudConnectionId", "account"."accountId""#;

/// One cloud connection whose configuration read is due.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DueConnectionRead {
    /// Owning project.
    pub project_id: Uuid,
    /// Cloud connection id.
    pub cloud_connection_id: Uuid,
    /// Specific AWS accounts whose changes made this read due (`None` = full read).
    pub account_ids: Option<Vec<String>>,
}

/// Summary of one `read_connection` execution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectionReadOutcome {
    /// Connection was missing, disabled, or Data Security was off.
    Skipped,
    /// Configuration read finished (complete or partial) and recorded a scan row.
    Recorded {
        /// Stores recorded by `record_cloud_reads`.
        stores_recorded: usize,
        /// Cloud HTTP requests made.
        requests_made: u32,
        /// Whether every account/region finished cleanly.
        complete: bool,
    },
    /// Configuration read threw a fatal error and recorded a `Failed` scan row.
    Failed {
        /// Error message recorded on the scan.
        error: String,
        /// Cloud HTTP requests made before failure.
        requests_made: u32,
    },
}

/// Returns the Data Security level on `CloudConnection.config` (`"off"` unless recognized).
pub fn connection_data_security_level(config: Option<&Value>) -> &'static str {
    match config
        .and_then(|v| v.get(DATA_SECURITY_FIELD_KEY))
        .and_then(Value::as_str)
    {
        Some("configuration") => "configuration",
        Some("content") => "content",
        _ => "off",
    }
}

#[derive(Debug, Clone)]
struct EnabledConnection {
    id: Uuid,
    project_id: Uuid,
    provider: String,
}

/// Paginates through every enabled `CloudConnection` with Data Security turned on
/// (`listDataSecurityConnections`, `#12626`).
async fn list_data_security_connections(
    pool: &PgPool,
    page_size: i64,
) -> Result<Vec<EnabledConnection>, sqlx::Error> {
    let limit = page_size.max(1);
    let mut connections = Vec::new();
    let mut seen = HashSet::new();
    let mut after_id = Uuid::nil();

    loop {
        let rows = sqlx::query(
            r#"SELECT c."_id" AS "cloudConnectionId", c."projectId" AS "projectId", c."provider" AS "provider"
               FROM "CloudConnection" c
               WHERE c."deletedAt" IS NULL
                 AND c."isEnabled" = true
                 AND c."projectId" IS NOT NULL
                 AND c."config" ->> $3 = ANY($4::text[])
                 AND c."_id" > $1
               ORDER BY c."_id" ASC
               LIMIT $2"#,
        )
        .bind(after_id)
        .bind(limit)
        .bind(DATA_SECURITY_FIELD_KEY)
        .bind(DATA_SECURITY_ON_LEVELS)
        .fetch_all(pool)
        .await?;

        let page_len = rows.len() as i64;
        let mut last: Option<Uuid> = None;

        for row in rows {
            let id: Uuid = row.try_get("cloudConnectionId")?;
            let project_id: Uuid = row.try_get("projectId")?;
            let provider: String = row
                .try_get::<Option<String>, _>("provider")?
                .unwrap_or_default();
            last = Some(id);
            if seen.insert(id) {
                connections.push(EnabledConnection {
                    id,
                    project_id,
                    provider,
                });
            }
        }

        let Some(next_after) = last else {
            return Ok(connections);
        };
        if page_len < limit || next_after <= after_id {
            return Ok(connections);
        }
        after_id = next_after;
    }
}

#[derive(Default)]
struct ConnectionReads {
    full_read_at: HashMap<Uuid, DateTime<Utc>>,
    account_read_at: HashMap<String, DateTime<Utc>>,
}

fn connection_account_key(connection_id: Uuid, account_id: &str) -> String {
    format!("{}|{}", connection_id, account_id.trim()).to_lowercase()
}

fn account_key(project_id: &str, provider: &str, account_id: &str) -> String {
    format!("{project_id}|{provider}|{}", account_id.trim()).to_lowercase()
}

async fn last_reads_since(
    pool: &PgPool,
    since: DateTime<Utc>,
) -> Result<ConnectionReads, sqlx::Error> {
    let rows = sqlx::query(LAST_CONFIGURATION_READS_STATEMENT)
        .bind(CONFIGURATION_SCAN_KIND)
        .bind(since)
        .fetch_all(pool)
        .await?;

    let mut reads = ConnectionReads::default();
    for row in rows {
        let Some(conn_id): Option<Uuid> = row.try_get("cloudConnectionId")? else {
            continue;
        };
        let Some(read_at): Option<DateTime<Utc>> = row.try_get("lastReadAt")? else {
            continue;
        };
        let account_id: Option<String> = row.try_get("accountId")?;
        match account_id {
            None => {
                reads
                    .full_read_at
                    .entry(conn_id)
                    .and_modify(|existing| {
                        if read_at > *existing {
                            *existing = read_at;
                        }
                    })
                    .or_insert(read_at);
            }
            Some(acc) => {
                let trimmed = acc.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let key = connection_account_key(conn_id, trimmed);
                reads
                    .account_read_at
                    .entry(key)
                    .and_modify(|existing| {
                        if read_at > *existing {
                            *existing = read_at;
                        }
                    })
                    .or_insert(read_at);
            }
        }
    }
    Ok(reads)
}

#[derive(Debug, Clone)]
struct AccountPostureChange {
    project_id: String,
    provider: String,
    account_id: String,
    changed_at: DateTime<Utc>,
}

/// Builds the ClickHouse query finding accounts with posture-changing audit events since `since`
/// (`buildPostureChangesStatement`).
pub fn build_posture_changes_statement(database: &str, since: DateTime<Utc>) -> Statement {
    let mut stmt = Statement::from_sql("SELECT projectId, attributes[");
    stmt.push_param(ChParamType::String, "cloud.provider");
    stmt.push_sql("] AS cloudProvider, attributes[");
    stmt.push_param(ChParamType::String, "cloud.account.id");
    stmt.push_sql("] AS cloudAccountId, toUnixTimestamp64Milli(max(time)) AS changedAtInMs FROM ");
    stmt.push_identifier(database);
    stmt.push_sql(".");
    stmt.push_identifier(TABLE_CHANGE_EVENT_V1);
    stmt.push_sql(" WHERE time >= ");
    stmt.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(since));
    stmt.push_sql(" AND attributes[");
    stmt.push_param(ChParamType::String, "oneuptime.change.source");
    stmt.push_sql("] = ");
    stmt.push_param(ChParamType::String, "cloud");
    stmt.push_sql(" AND attributes[");
    stmt.push_param(ChParamType::String, "oneuptime.cloud.operation");
    stmt.push_sql("] IN ");
    let ops: Vec<String> = POSTURE_CHANGING_OPERATIONS
        .iter()
        .map(|s| (*s).to_string())
        .collect();
    stmt.push_text_array_param(&ops, ParamOptions::plain());
    stmt.push_sql(" AND attributes[");
    stmt.push_param(ChParamType::String, "oneuptime.change.status");
    stmt.push_sql("] != ");
    stmt.push_param(ChParamType::String, "failed");
    stmt.push_sql(" AND attributes[");
    stmt.push_param(ChParamType::String, "oneuptime.cloud.changes_posture");
    stmt.push_sql("] != ");
    stmt.push_param(ChParamType::String, "false");
    stmt.push_sql(
        " AND retentionDate >= now() GROUP BY projectId, cloudProvider, cloudAccountId LIMIT ",
    );
    stmt.push_param(ChParamType::Int64, MAX_CHANGED_ACCOUNTS_READ.to_string());
    stmt
}

async fn posture_changes_by_account(
    clickhouse: Option<&ClickHouseClient>,
    since: DateTime<Utc>,
) -> Vec<AccountPostureChange> {
    let Some(ch) = clickhouse else {
        return Vec::new();
    };
    let stmt = build_posture_changes_statement(ch.database(), since);
    let settings = QuerySettings {
        max_execution_time_secs: Some(60),
        timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
        ..QuerySettings::default()
    };
    let rows = match ch.query_statement_json_values(&stmt, &settings).await {
        Ok(rows) => rows,
        Err(err) => {
            tracing::error!("DataSecurity: could not read cloud changes: {err}");
            return Vec::new();
        }
    };

    let mut changes = Vec::new();
    for row in rows {
        let project_id = row
            .get("projectId")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let ms = match row.get("changedAtInMs") {
            Some(Value::Number(n)) => n.as_i64(),
            Some(Value::String(s)) => s.trim().parse::<i64>().ok(),
            _ => None,
        };
        let Some(ms) = ms else {
            continue;
        };
        let Some(changed_at) = DateTime::from_timestamp_millis(ms) else {
            continue;
        };
        if project_id.is_empty() {
            continue;
        }
        changes.push(AccountPostureChange {
            project_id,
            provider: row
                .get("cloudProvider")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            account_id: row
                .get("cloudAccountId")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            changed_at,
        });
    }
    changes
}

async fn account_readers(
    pool: &PgPool,
    changes: &[AccountPostureChange],
) -> Result<HashMap<String, Uuid>, sqlx::Error> {
    let mut readers = HashMap::new();
    let account_ids: Vec<String> = changes
        .iter()
        .map(|c| c.account_id.trim().to_string())
        .filter(|a| !a.is_empty())
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    if account_ids.is_empty() {
        return Ok(readers);
    }
    let project_ids: Vec<Uuid> = changes
        .iter()
        .filter_map(|c| Uuid::parse_str(&c.project_id).ok())
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    if project_ids.is_empty() {
        return Ok(readers);
    }

    let rows = sqlx::query(
        r#"SELECT "projectId", "provider", "accountId", "cloudConnectionId"
           FROM "CloudAccount"
           WHERE "projectId" = ANY($1)
             AND "accountId" = ANY($2)
             AND "cloudConnectionId" IS NOT NULL
             AND "deletedAt" IS NULL
           LIMIT 10000"#,
    )
    .bind(&project_ids)
    .bind(&account_ids)
    .fetch_all(pool)
    .await?;

    for row in rows {
        let project_id: Uuid = row.try_get("projectId")?;
        let provider: String = row
            .try_get::<Option<String>, _>("provider")?
            .unwrap_or_default();
        let account_id: String = row
            .try_get::<Option<String>, _>("accountId")?
            .unwrap_or_default();
        let Some(conn_id): Option<Uuid> = row.try_get("cloudConnectionId")? else {
            continue;
        };
        if !account_id.is_empty() {
            readers.insert(
                account_key(&project_id.to_string(), &provider, &account_id),
                conn_id,
            );
        }
    }
    Ok(readers)
}

async fn posture_changes_by_connection(
    pool: &PgPool,
    clickhouse: Option<&ClickHouseClient>,
    connections: &[EnabledConnection],
    since: DateTime<Utc>,
) -> Result<HashMap<Uuid, HashMap<String, DateTime<Utc>>>, sqlx::Error> {
    let mut changed_at: HashMap<Uuid, HashMap<String, DateTime<Utc>>> = HashMap::new();
    let changes = posture_changes_by_account(clickhouse, since).await;
    if changes.is_empty() {
        return Ok(changed_at);
    }

    let readers = account_readers(pool, &changes).await?;
    let by_id: HashMap<Uuid, &EnabledConnection> = connections.iter().map(|c| (c.id, c)).collect();

    for change in &changes {
        let reader = readers
            .get(&account_key(
                &change.project_id,
                &change.provider,
                &change.account_id,
            ))
            .and_then(|id| by_id.get(id).copied());

        let targets: Vec<&EnabledConnection> = match reader {
            Some(conn) => vec![conn],
            None => connections
                .iter()
                .filter(|c| {
                    c.project_id
                        .to_string()
                        .eq_ignore_ascii_case(&change.project_id)
                        && c.provider.eq_ignore_ascii_case(&change.provider)
                })
                .collect(),
        };

        let acc_lower = change.account_id.trim().to_lowercase();
        for target in targets {
            let entry = changed_at.entry(target.id).or_default();
            entry
                .entry(acc_lower.clone())
                .and_modify(|known| {
                    if change.changed_at > *known {
                        *known = change.changed_at;
                    }
                })
                .or_insert(change.changed_at);
        }
    }
    Ok(changed_at)
}

/// Computes all cloud connections whose Data Security configuration read is due
/// (`DataSecurityRunner.dueConnections`).
pub async fn due_connections(
    pool: &PgPool,
    clickhouse: Option<&ClickHouseClient>,
    now: DateTime<Utc>,
) -> Result<Vec<DueConnectionRead>, sqlx::Error> {
    let connections =
        list_data_security_connections(pool, DATA_SECURITY_CONNECTIONS_PAGE_SIZE).await?;
    if connections.is_empty() {
        return Ok(Vec::new());
    }

    let since = now - Duration::hours(CONFIGURATION_READ_INTERVAL_IN_HOURS);
    let reads = last_reads_since(pool, since).await?;
    let changed_at = posture_changes_by_connection(pool, clickhouse, &connections, since).await?;
    let settled_at = now - Duration::hours(POSTURE_CHANGE_READ_INTERVAL_IN_HOURS);
    let mut due = Vec::new();

    for conn in &connections {
        let Some(&full_read_at) = reads.full_read_at.get(&conn.id) else {
            due.push(DueConnectionRead {
                project_id: conn.project_id,
                cloud_connection_id: conn.id,
                account_ids: None,
            });
            continue;
        };

        let is_aws = conn.provider.eq_ignore_ascii_case("aws");
        let Some(changes) = changed_at.get(&conn.id) else {
            continue;
        };

        let mut account_ids = Vec::new();
        let mut is_every_account_due = false;
        for (account_id, &changed) in changes {
            let account_read_at = reads
                .account_read_at
                .get(&connection_account_key(conn.id, account_id))
                .copied();
            let read_at = match account_read_at {
                Some(ts) if ts > full_read_at => ts,
                _ => full_read_at,
            };
            if changed <= read_at || read_at > settled_at {
                continue;
            }
            if is_aws && is_aws_account_id(account_id) {
                account_ids.push(account_id.clone());
            } else {
                is_every_account_due = true;
            }
        }

        if is_every_account_due {
            due.push(DueConnectionRead {
                project_id: conn.project_id,
                cloud_connection_id: conn.id,
                account_ids: None,
            });
        } else if !account_ids.is_empty() {
            account_ids.sort();
            due.push(DueConnectionRead {
                project_id: conn.project_id,
                cloud_connection_id: conn.id,
                account_ids: Some(account_ids),
            });
        }
    }

    Ok(due)
}

fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn bounded(text: &str, max: usize) -> String {
    utf16_prefix(text, max).to_string()
}

async fn write_configuration_scan(deps: &ExecutorDeps, row: Map<String, Value>) {
    let Some(table) = find_table("DataSecurityScan") else {
        tracing::error!("DataSecurity: DataSecurityScan table is unknown");
        return;
    };
    if let Err(err) = deps
        .service
        .create(table, row, &InteractionProps::root(), Vec::new())
        .await
    {
        tracing::error!("DataSecurity: could not record configuration scan: {err}");
    }
}

async fn record_failed_configuration_scan(
    deps: &ExecutorDeps,
    project_id: Uuid,
    cloud_connection_id: Uuid,
    started_at: DateTime<Utc>,
    error_message: &str,
    requests_made: u32,
    account_scope: Option<&[String]>,
) {
    let finished_at = Utc::now();
    let duration_ms = (finished_at - started_at).num_milliseconds().max(0);
    let mut row = Map::new();
    row.insert("projectId".to_string(), json!(project_id.to_string()));
    row.insert(
        "cloudConnectionId".to_string(),
        json!(cloud_connection_id.to_string()),
    );
    row.insert("kind".to_string(), json!(CONFIGURATION_SCAN_KIND));
    row.insert("status".to_string(), json!(FAILED));
    row.insert("startedAt".to_string(), json!(iso(started_at)));
    row.insert("finishedAt".to_string(), json!(iso(finished_at)));
    row.insert("durationInMs".to_string(), json!(duration_ms));
    row.insert("storesRead".to_string(), json!(0));
    row.insert("findingsFound".to_string(), json!(0));
    row.insert("requestsMade".to_string(), json!(requests_made));
    row.insert(
        "errorMessage".to_string(),
        json!(bounded(error_message, 1000)),
    );
    if let Some(scope) = account_scope {
        row.insert("accountScope".to_string(), json!(scope));
    }
    write_configuration_scan(deps, row).await;
}

async fn propose_owners_after_first_read(
    pool: &PgPool,
    project_id: Uuid,
    cloud_connection_id: Uuid,
) {
    let count: Result<i64, sqlx::Error> = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "DataSecurityScan"
           WHERE "projectId" = $1
             AND "cloudConnectionId" = $2
             AND "kind" = $3
             AND "status" = ANY($4::text[])
             AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(cloud_connection_id)
    .bind(CONFIGURATION_SCAN_KIND)
    .bind([SUCCEEDED, PARTLY_SUCCEEDED])
    .fetch_one(pool)
    .await;

    match count {
        Ok(1) => {
            queue_propose_project_store_owners(pool, project_id, Some(cloud_connection_id)).await;
        }
        Ok(_) => {}
        Err(err) => {
            tracing::error!(
                "DataSecurity: could not count first reads for connection {cloud_connection_id}: {err}"
            );
        }
    }
}

/// Runs one `DataSecurity:ReadConnection` job (`DataSecurityRunner.readConnection`).
pub async fn read_connection(
    deps: &ExecutorDeps,
    clouds: &Clouds,
    project_id: Uuid,
    cloud_connection_id: Uuid,
    account_ids: Option<&[String]>,
    now: DateTime<Utc>,
) -> Result<ConnectionReadOutcome, String> {
    let pool = &deps.pool;
    let started_at = now;
    let row = sqlx::query(
        r#"SELECT "_id", "projectId", "provider", "config", "secrets", "isEnabled"
           FROM "CloudConnection"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(cloud_connection_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|err| err.to_string())?;

    let Some(row) = row else {
        return Ok(ConnectionReadOutcome::Skipped);
    };
    let is_enabled: bool = row
        .try_get::<Option<bool>, _>("isEnabled")
        .map_err(|err| err.to_string())?
        .unwrap_or(false);
    let config: Option<Value> = row.try_get("config").map_err(|err| err.to_string())?;
    if !is_enabled || connection_data_security_level(config.as_ref()) == "off" {
        return Ok(ConnectionReadOutcome::Skipped);
    }

    let provider: String = row
        .try_get::<Option<String>, _>("provider")
        .map_err(|err| err.to_string())?
        .unwrap_or_default();
    let secrets_raw: Option<String> = row.try_get("secrets").map_err(|err| err.to_string())?;

    let budget = ReadBudget::new(
        DEFAULT_MAX_REQUESTS,
        StdDuration::from_secs(DEFAULT_MAX_DURATION_SECS),
    );
    let mut account_scope: Option<Vec<String>> = None;

    let work: Result<(usize, bool, Vec<String>, Vec<String>), String> = async {
        let previous = deps.env.previous_encryption_secret();
        let settings = ConnectionSettings::from_row(
            project_id,
            cloud_connection_id,
            &provider,
            config.as_ref(),
            secrets_raw.as_deref().unwrap_or_default(),
            deps.service.encryption_secret(),
            previous.as_deref(),
        )
        .map_err(|err| err.message)?;

        let accounts = connected_accounts(pool, project_id, &provider)
            .await
            .map_err(|err| err.to_string())?;

        let (result, provider_code) = if provider.eq_ignore_ascii_case("aws") {
            account_scope = get_aws_read_account_scope(&settings, account_ids);
            let res = read_aws_data_security(
                clouds,
                &settings,
                AwsDataSecurityReadOptions {
                    connected_account_ids: accounts,
                    account_ids: account_scope.clone(),
                    regions: None,
                    now,
                    budget: Some(&budget),
                    credential_report_wait_ms: None,
                },
            )
            .outside()
            .await
            .map_err(|err| err.message)?;
            (res, store_provider::AWS)
        } else if provider.eq_ignore_ascii_case("azure") {
            let res = read_azure_data_security(
                clouds,
                &settings,
                AzureDataSecurityReadOptions {
                    connected_subscription_ids: accounts,
                    now,
                    budget: Some(&budget),
                },
            )
            .outside()
            .await
            .map_err(|err| err.message)?;
            (res, store_provider::AZURE)
        } else {
            let res = read_gcp_data_security(
                clouds,
                &settings,
                GcpDataSecurityReadOptions {
                    connected_project_ids: accounts,
                    now,
                    budget: Some(&budget),
                },
            )
            .outside()
            .await
            .map_err(|err| err.message)?;
            (res, store_provider::GCP)
        };

        let recorded = record_cloud_reads(
            deps,
            project_id,
            cloud_connection_id,
            provider_code,
            &result.stores,
            now,
        )
        .await?;

        let read_log: Vec<String> = result
            .stores
            .iter()
            .take(200)
            .map(|s| bounded(&s.name, 300))
            .collect();
        let warnings: Vec<String> = result
            .warnings
            .iter()
            .take(50)
            .map(|w| bounded(w, 500))
            .collect();
        Ok((recorded, result.complete, read_log, warnings))
    }
    .await;

    let requests_made = budget.used();
    match work {
        Ok((stores_recorded, complete, read_log, warnings)) => {
            let finished_at = Utc::now();
            let duration_ms = (finished_at - started_at).num_milliseconds().max(0);
            let mut scan = Map::new();
            scan.insert("projectId".to_string(), json!(project_id.to_string()));
            scan.insert(
                "cloudConnectionId".to_string(),
                json!(cloud_connection_id.to_string()),
            );
            scan.insert("kind".to_string(), json!(CONFIGURATION_SCAN_KIND));
            scan.insert(
                "status".to_string(),
                json!(if complete {
                    SUCCEEDED
                } else {
                    PARTLY_SUCCEEDED
                }),
            );
            scan.insert("startedAt".to_string(), json!(iso(started_at)));
            scan.insert("finishedAt".to_string(), json!(iso(finished_at)));
            scan.insert("durationInMs".to_string(), json!(duration_ms));
            scan.insert("storesRead".to_string(), json!(stores_recorded as i64));
            scan.insert("requestsMade".to_string(), json!(requests_made));
            if let Some(ref scope) = account_scope {
                scan.insert("accountScope".to_string(), json!(scope));
            }
            scan.insert("findingsFound".to_string(), json!(0));
            scan.insert("readLog".to_string(), json!(read_log));
            scan.insert("warnings".to_string(), json!(warnings));

            write_configuration_scan(deps, scan).await;
            propose_owners_after_first_read(pool, project_id, cloud_connection_id).await;

            Ok(ConnectionReadOutcome::Recorded {
                stores_recorded,
                requests_made,
                complete,
            })
        }
        Err(error) => {
            record_failed_configuration_scan(
                deps,
                project_id,
                cloud_connection_id,
                started_at,
                &error,
                requests_made,
                account_scope.as_deref(),
            )
            .await;
            Ok(ConnectionReadOutcome::Failed {
                error,
                requests_made,
            })
        }
    }
}
