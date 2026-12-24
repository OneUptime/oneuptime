//! OneUptime AI's read-only tools over MCP (#14465): each reads its caller's own project, as far
//! as the caller's permissions reach, on a Postgres and a ClickHouse database of the test's own,
//! through the MCP endpoint and the analytics routes - and what the caller may not read is not in
//! the answer, nor counted in it.
//!
//! Each test makes a Postgres and a ClickHouse database of its own, which takes a while, so each
//! goes through several cases.

mod ai_only;
mod ai_only_security;
mod baseline;
mod change_details;
mod changes;
mod code;
mod feature_flags;
mod gates;
mod harness;
mod insights;
mod investigations;
mod platform_answers;
mod profiles;
mod records;
mod resources;
mod responses;
mod rum;
mod security;
mod shared_operations;
mod shared_reads;
mod shared_telemetry;
mod shown;
mod telemetry;
