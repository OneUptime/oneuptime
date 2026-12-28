//! A Microsoft Dataverse environment in the probe's network, read as the server reads one it
//! reaches itself ([`ou_data_source_reader::dataverse`]).

use super::egress::{
    execute_checks_and_freshness, resolve_and_pin_host, CheckQueryRunner, CollectCtx,
    GuardedHttpClient,
};
use super::*;
use async_trait::async_trait;
use ou_data_source_reader::dataverse::{
    read_dataverse_connection, DataverseReadOptions, DataverseReader, DATAVERSE_SCHEMA,
};
use ou_data_source_reader::http::EngineError;
use ou_data_source_reader::skipped_tables::SkippedTables;
use ou_security_connectors::transport::ConnectorTransport;
use std::net::IpAddr;
use std::sync::Arc;

/// The most unwatched tables one report names.
const MAX_UNWATCHED_TABLES_PER_COLLECTION: usize = 10_000;
/// How long a request may take that does not say so itself.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
const HTTPS_PORT: u16 = 443;

/// Runs the checks over the environment's SQL endpoint.
struct DataverseChecks<'a> {
    reader: DataverseReader,
    policy: &'a SsrfPolicy,
    /// Where the probe may reach the environment, looked up for the first check.
    addresses: Vec<IpAddr>,
}

#[async_trait]
impl CheckQueryRunner for DataverseChecks<'_> {
    async fn run_check_query(
        &mut self,
        sql: &str,
        params: &[String],
        _max_bytes_scanned: Option<u64>,
    ) -> Result<Vec<Row>, EngineError> {
        if self.addresses.is_empty() {
            self.addresses = resolve_and_pin_host(self.reader.host(), HTTPS_PORT, self.policy)
                .await
                .map_err(EngineError::plain)?;
        }
        self.reader.query(sql, params, &self.addresses).await
    }
}

pub(super) async fn collect_dataverse(ctx: &CollectCtx<'_>) -> Result<TableHealthSnapshot, String> {
    let transport = GuardedHttpClient::new(ctx.trusted_cas, ctx.policy, REQUEST_TIMEOUT);
    collect_dataverse_through(Arc::new(transport), ctx).await
}

/// [`collect_dataverse`], asking the environment through `transport`.
pub(super) async fn collect_dataverse_through(
    transport: Arc<dyn ConnectorTransport>,
    ctx: &CollectCtx<'_>,
) -> Result<TableHealthSnapshot, String> {
    let work = ctx.work;
    let connection =
        read_dataverse_connection(ctx.connection_string).map_err(EngineError::into_message)?;
    let mut reader = DataverseReader::new(connection, transport);
    let collected_at = Utc::now();
    let read = reader
        .read(&DataverseReadOptions {
            max_tables: work.max_tables,
            max_columns: work.max_columns,
            exclusions: &work.exclusions,
            watched_tables: &work.watched_tables,
            skipped_tables: work.skipped_tables.as_ref(),
            reads_columns: work.query_history_lookback_in_seconds > 0,
        })
        .await
        .map_err(EngineError::into_message)?;

    let mut checks = DataverseChecks {
        reader,
        policy: ctx.policy,
        addresses: Vec::new(),
    };
    let (extra_warnings, check_results, freshness_ages) =
        execute_checks_and_freshness(work, ctx.secrets, collected_at, &mut checks).await;
    checks.reader.close().await;

    let mut tables = Vec::with_capacity(read.tables.len());
    let mut columns = Vec::new();
    for table in read.tables {
        let columns_not_read = table.columns.is_none().then_some(true);
        for column in table.columns.unwrap_or_default() {
            columns.push(ColumnRow {
                schema: DATAVERSE_SCHEMA.to_string(),
                table: table.name.clone(),
                column,
            });
        }
        tables.push(RawTable {
            schema: DATAVERSE_SCHEMA.to_string(),
            name: table.name,
            kind: asset_kind::TABLE.to_string(),
            estimated_rows: table.estimated_rows,
            size_in_bytes: None,
            write_count: None,
            seconds_since_change: table.seconds_since_change,
            read_count: None,
            seconds_since_read: None,
            columns: None,
            columns_are_inferred: None,
            is_change_time_from_data: Some(true),
            columns_not_read,
            entity_set_name: Some(table.entity_set_name),
        });
    }
    let mut snapshot = finalize_snapshot(SnapshotInputs {
        engine: "dataverse",
        connection_string: ctx.connection_string,
        collected_at,
        catalog: CatalogRead {
            tables,
            columns,
            warnings: read.warnings,
            seconds_since_stats_reset: None,
        },
        lineage: None,
        spend: None,
        columns_unknown: HashSet::new(),
        is_table_list_partial: read.is_partial,
        check_results,
        freshness_ages: &freshness_ages,
        extra_warnings,
        work,
        secrets: ctx.secrets,
    });
    snapshot.is_complete &= !read.is_partial;
    snapshot.skipped_tables = Some(
        read.skipped_tables
            .as_ref()
            .map_or(Value::Null, SkippedTables::to_json),
    );
    snapshot.unwatched_tables = read.unwatched_tables.map(|names| {
        names
            .into_iter()
            .take(MAX_UNWATCHED_TABLES_PER_COLLECTION)
            .map(|name| UnwatchedTable {
                schema: DATAVERSE_SCHEMA.to_string(),
                name,
            })
            .collect()
    });
    Ok(snapshot)
}

#[cfg(test)]
mod tests;
