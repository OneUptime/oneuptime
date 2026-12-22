//! OpenTelemetry `feature_flag.*` cohorts (#13214): which variant of each flag a span, a span
//! event, an exception or a RUM session carries ([`attributes`]), and each flag's variants of
//! each service compared from a window of a project's telemetry ([`cohorts`]).
//!
//! The MCP tool and OneUptime AI's `query_feature_flag_impact` ask it for the services their
//! caller may read; AI Insights' feature flag regression ([`crate::insight_scan::feature_flags`])
//! asks it for the project's last hour.

pub mod attributes;
pub mod cohorts;
pub mod format;
