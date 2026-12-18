//! Message queues as OneUptime reads them in telemetry (`Common/Types/MessageQueue` of the
//! Node server): which messaging system a span or a broker's metric is of, and what makes two
//! sightings the same queue. Pure: no IO, so the ingest, the jobs and the routes share it.

pub mod identity;
pub mod resolver;
pub mod system;
pub mod text;
