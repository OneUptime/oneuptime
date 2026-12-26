//! Message queues as OneUptime reads them in telemetry (`Common/Types/MessageQueue` of the
//! Node server): which messaging system a span or a broker's metric is of, and what makes two
//! sightings the same queue. Pure: no IO, so the ingest, the jobs and the routes share it.

pub mod discovery;
pub mod discovery_sql;
pub mod identity;
pub mod manual;
pub mod metric_catalog;
pub mod metric_catalog_data;
pub mod resolver;
pub mod service;
pub mod system;
pub mod text;
