//! What Data Observability reads a data source with that answers over HTTP, for the server and for
//! a custom probe in the data source's own network. Each brings its own transport, which decides
//! what may be reached.
//!
//! - [`http`]: one request and its answer, asked again where the answer may pass.
//! - [`dataverse`]: a Microsoft Dataverse environment.
//! - [`skipped_tables`]: the tables a data source keeps refusing, left alone until their next try.
//! - [`sql_server`]: the rows of a SQL Server, and of what speaks its protocol.

pub mod dataverse;
pub mod http;
pub mod skipped_tables;
pub mod sql_server;
