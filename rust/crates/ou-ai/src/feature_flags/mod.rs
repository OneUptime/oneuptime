//! OpenTelemetry `feature_flag.*` cohorts (#13214): which variant of each flag a span, a span
//! event, an exception or a RUM session carries ([`attributes`]), and each flag's variants of
//! each service compared from a window of a project's telemetry ([`cohorts`]).
//!
//! The MCP tool `query_feature_flag_impact` asks it for the services its caller may read; AI
//! Insights' feature flag regression ([`crate::insight_scan::feature_flags`]) for the project's
//! last hour.

pub mod attributes;
pub mod cohorts;
