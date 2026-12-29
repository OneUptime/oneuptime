//! What Data Observability reads a data source with that answers over HTTP, for the server and for
//! a custom probe in the data source's own network. Each brings its own transport, which decides
//! what may be reached.
//!
//! - [`http`]: one request and its answer, asked again where the answer may pass.
//! - [`secrets`]: what a connection string holds that no message may say.
//! - [`clickhouse`]: ClickHouse HTTP parameter escaping and lineage query helpers.
//! - [`dataverse`]: a Microsoft Dataverse environment.
//! - [`engines`]: the ten shared Data Observability catalog engines (`athena`, `bigquery`,
//!   `clickhouse`, `databricks`, `dataverse`, `mongodb`, `oracle`, `redshift`, `snowflake`,
//!   `sql_server`), used by both the server and custom probes.
//! - [`entra`]: the access tokens of Microsoft Entra ID.
//! - [`search_cluster`]: an Elasticsearch or OpenSearch cluster, read with GET requests alone.
//! - [`skipped_tables`]: the tables a data source keeps refusing, left alone until their next try.
//! - [`snowflake`]: the connection to a Snowflake account, catalog types, lineage, and spend SQL.
//! - [`spend`]: shared warehouse job spend types and row parsers.
//! - [`sql_server`]: the connection to a SQL Server, and the rows of what speaks its protocol.
//! - [`sql_tables`]: dialect-aware SQL table extraction for views and BI queries.
//! - [`warehouse`]: shared BigQuery, Databricks, Athena, and MongoDB catalog/lineage/guard helpers.

pub mod clickhouse;
pub mod dataverse;
pub mod engines;
pub mod entra;
pub mod http;
pub mod search_cluster;
pub mod secrets;
mod settings;
pub mod skipped_tables;
pub mod snowflake;
pub mod spend;
pub mod sql_server;
pub mod sql_tables;
pub mod warehouse;
