//! A Dataverse environment the server reads itself, through the reader it shares with custom probes
//! ([`ou_data_source_reader::dataverse`]).

use crate::data_observability::asset_facts::{asset_kind, data_table_key};
use crate::data_observability::check_planner::CheckLimits;
use crate::data_observability::collection::ApprovedHosts;
use crate::data_observability::engines::http::EngineError;
use crate::data_observability::engines::{
    read_lookback, CatalogRead, CatalogSession, RawColumn, RawTable, UnwatchedTable,
};
use crate::data_observability::table_health::TableHealthCollectOptions;
use async_trait::async_trait;
use ou_data_source_reader::dataverse::{
    read_dataverse_connection, DataverseReadOptions, DataverseReader, DATAVERSE_SCHEMA,
};
use ou_database_agent::rows::Row;
use ou_security_connectors::transport::ConnectorTransport;
use std::net::IpAddr;
use std::sync::Arc;

/// Microsoft Dataverse catalog session (`DataverseCatalog`).
#[derive(Debug)]
pub struct DataverseCatalog {
    reader: DataverseReader,
    /// Where its host may be dialed.
    addresses: Vec<IpAddr>,
}

impl DataverseCatalog {
    pub fn open(
        connection_string: &str,
        approved: &ApprovedHosts<'_>,
        transport: Arc<dyn ConnectorTransport>,
    ) -> Result<Self, EngineError> {
        let connection = read_dataverse_connection(connection_string)?;
        let reader = DataverseReader::new(connection, transport);
        let addresses = approved.addresses_of(reader.host()).unwrap_or_default();
        Ok(Self {
            addresses: addresses.to_vec(),
            reader,
        })
    }
}

#[async_trait]
impl CatalogSession for DataverseCatalog {
    async fn read(
        &mut self,
        options: &TableHealthCollectOptions,
    ) -> Result<CatalogRead, EngineError> {
        let read = self
            .reader
            .read(&DataverseReadOptions {
                max_tables: options.max_tables,
                max_columns: options.max_columns,
                exclusions: &options.exclusions,
                watched_tables: &options.watched_tables,
                skipped_tables: options.skipped_tables.as_ref(),
                reads_columns: read_lookback(options) > 0,
            })
            .await?;
        let mut catalog = CatalogRead {
            warnings: read.warnings,
            is_table_list_partial: read.is_partial,
            skipped_tables: Some(read.skipped_tables),
            unwatched_tables: read.unwatched_tables.map(|names| {
                names
                    .into_iter()
                    .map(|name| UnwatchedTable {
                        schema: DATAVERSE_SCHEMA.to_string(),
                        name,
                    })
                    .collect()
            }),
            ..CatalogRead::default()
        };
        for table in read.tables {
            let columns_not_read = table.columns.is_none();
            if columns_not_read {
                catalog
                    .columns_unknown
                    .insert(data_table_key(DATAVERSE_SCHEMA, &table.name));
            }
            for column in table.columns.unwrap_or_default() {
                catalog.columns.push(RawColumn {
                    schema: DATAVERSE_SCHEMA.to_string(),
                    table: table.name.clone(),
                    column,
                });
            }
            catalog.tables.push(RawTable {
                schema: DATAVERSE_SCHEMA.to_string(),
                name: table.name,
                kind: asset_kind::TABLE.to_string(),
                estimated_rows: table.estimated_rows,
                size_in_bytes: None,
                write_count: None,
                seconds_since_change: table.seconds_since_change,
                read_count: None,
                seconds_since_read: None,
                columns_are_inferred: false,
                is_change_time_from_data: true,
                columns_not_read,
                entity_set_name: Some(table.entity_set_name),
            });
        }
        Ok(catalog)
    }

    async fn read_aggregate(
        &mut self,
        sql: &str,
        params: &[String],
        _limits: Option<&CheckLimits>,
    ) -> Result<Vec<Row>, EngineError> {
        self.reader.query(sql, params, &self.addresses).await
    }

    async fn close(self: Box<Self>) {
        self.reader.close().await;
    }
}
