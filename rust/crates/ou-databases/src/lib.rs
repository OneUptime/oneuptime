//! Databases as OneUptime reads them in telemetry (`Common/Types/DatabaseServer` of the
//! Node server): which engine one is, where it is reached, and which database a collector's
//! resource is of. Pure: no IO, so the ingest, the jobs and the routes share it.

pub mod catalog;
pub mod container_classifier;
pub mod container_command;
pub mod discovery;
pub mod endpoint;
pub mod engine_readings;
pub mod evidence;
pub mod health;
pub mod manual;
pub mod resolver;
pub mod system;
pub mod text;
