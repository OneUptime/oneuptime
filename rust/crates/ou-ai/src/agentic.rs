//! Reusable `AgenticStepRunner` with bounded 22-tool read-only observability toolbox,
//! external read-only MCP tool dispatch, loop/paging/redaction enforcement, and JSON Schema
//! structured output extraction with 1–2 bounded repair passes.

mod context_size;
mod run_end;
mod runner;
mod schema;

pub(crate) use context_size::citations_left_out;
pub use run_end::RunEnd;
pub use runner::*;
pub use schema::*;

use crate::llm::LLMToolDefinition;
use std::collections::HashMap;

/// Curated 22-tool read-only observability toolbox shared by Runbook AI steps and Workflow AI components.
pub const AGENTIC_OBSERVABILITY_TOOL_NAMES: &[&str] = &[
    "lookup_context",
    "search_logs",
    "log_histogram",
    "query_metrics",
    "baseline_anomaly",
    "query_traces",
    "get_trace",
    "top_exceptions",
    "query_incidents",
    "search_incidents",
    "get_incident_timeline",
    "query_alerts",
    "search_alerts",
    "get_alert_timeline",
    "query_monitors",
    "query_slos",
    "recent_changes",
    "get_change_details",
    "query_telemetry_resources",
    "query_resource_telemetry",
    "query_ai_insights",
    "get_ai_investigation",
];

/// Maximum JSON Schema byte size accepted for structured output (`32 KiB`).
pub const MAX_OUTPUT_SCHEMA_BYTES: usize = 32_768;
/// Maximum JSON Schema nesting depth.
pub const MAX_SCHEMA_DEPTH: usize = 16;
/// Maximum JSON validation nesting depth.
pub const MAX_VALIDATION_DEPTH: usize = 32;
/// Maximum validation errors collected in one pass.
pub const MAX_VALIDATION_ERRORS: usize = 20;
/// Minimum allowed `max_steps`.
pub const MIN_AGENTIC_MAX_STEPS: u32 = 1;
/// Maximum allowed `max_steps`.
pub const MAX_AGENTIC_MAX_STEPS: u32 = 20;
/// Default `max_steps` when omitted.
pub const DEFAULT_AGENTIC_MAX_STEPS: u32 = 8;
/// Default `max_tool_calls` when omitted.
pub const DEFAULT_AGENTIC_MAX_TOOL_CALLS: u32 = 25;
/// Default structured output schema repair passes (`1`).
pub const DEFAULT_SCHEMA_REPAIR_ATTEMPTS: u32 = 1;
/// Hard ceiling on structured output schema repair passes (`2`).
pub const MAX_SCHEMA_REPAIR_ATTEMPTS: u32 = 2;

/// Returns JSON-Schema `LLMToolDefinition` metadata for the 22 default read-only
/// observability tools, with each tool's real schema from the unified 113-tool registry.
pub fn build_observability_toolbox_definitions() -> Vec<LLMToolDefinition> {
    let by_name: HashMap<String, LLMToolDefinition> =
        crate::toolbox::build_full_toolbox_definitions(false, false)
            .into_iter()
            .map(|d| (d.name.clone(), d))
            .collect();
    AGENTIC_OBSERVABILITY_TOOL_NAMES
        .iter()
        .filter_map(|&name| by_name.get(name).cloned())
        .collect()
}
