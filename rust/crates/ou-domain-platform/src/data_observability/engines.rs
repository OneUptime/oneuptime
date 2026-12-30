//! Shared Data Observability catalog engines, owned once in [`ou_data_source_reader::engines`]
//! and used by both the server and custom probes (`#21820`).

pub use ou_data_source_reader::engines::{
    athena, bigquery, clickhouse, databricks, dataverse, http, mongodb, open_engine_catalog,
    oracle, redshift, snowflake, sql_server, CatalogRead, CatalogSession, CheckLimits,
    CollectedLineageEdge as EngineLineageEdge, EngineCollectOptions, EngineSecurityMode,
    LineageRead, RawColumn, RawTable, SpendRead, UnwatchedTable, APPLICATION_NAME, CONNECT_TIMEOUT,
    LOCK_TIMEOUT_IN_MS, MAX_COLUMN_NAME_LENGTH, MAX_COLUMN_TYPE_LENGTH, MAX_IDENTIFIER_LENGTH,
    MAX_SEEN_BY_LENGTH, MAX_UNWATCHED_TABLES_PER_COLLECTION, STATEMENT_TIMEOUT,
};
