//! The AI stores, over memory, PostgreSQL and Valkey, and the routes and hooks they serve; and
//! what a model is given of a record's text.

mod api;
mod billing;
mod code_fix_types;
mod common;
mod daily_usage;
mod external_mcp_client;
mod external_mcp_runner;
mod external_mcp_server;
mod external_mcp_toolkit;
mod failed_steps;
mod hooks;
mod learned_of_endpoints;
mod llm_connections;
mod logged;
mod mcp_fixes;
mod mcp_tool_marks;
mod prompt_text;
mod service;
mod stores;
mod units;
mod usage;
