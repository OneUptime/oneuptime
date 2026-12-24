//! Consolidated integration tests for `ou-domain-security` (#15509).
#![recursion_limit = "256"]

mod automatic_response_pg;
mod block_address_pg;
mod playbook_containment_pg;
mod playbook_edges_pg;
mod playbook_response_steps_pg;
mod playbook_runs_pg;
mod security_case_looks_pg_ch;
mod security_case_query_log_pg_ch;
