//! Consolidated integration tests for `ou-mcp` (#15509).

mod ai_outcomes_tool;
mod always_ask;
mod closed_loop_tools;
mod data_security_tools;
mod data_table_tools;
mod docs_tools;
mod list_tool_sorts;
mod mcp_events_and_webhooks;
mod mcp_server_http;
mod mcp_transport;
mod node_catalogue;
mod oauth_and_catalog;
mod oauth_consent;
mod oauth_http_flows;
mod pg_stores;
mod pull_request_production_tools;
mod rate_limit_counting;
mod record_tool_refusals;
mod record_tool_warnings;
mod record_tools_pg;
mod setup_health_tool;
mod setup_tools;
mod telemetry_tools;
mod tools_do_what_they_say;
mod trigger_runbook_tool;
mod trigger_workflow_tool;
