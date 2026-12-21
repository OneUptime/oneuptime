//! Consolidated integration tests for `ou-security` (#15509).

mod event_normalizer_and_sigma;
mod guard_edges;
mod log_parsers;
mod malware_scan;
mod node_parity;
mod r2_nothing_secret_is_printed;
mod rate_limit_refusals_counted;
mod security_suite;
mod valkey_counters;
mod wrong_component_keys;
