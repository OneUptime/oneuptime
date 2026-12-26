//! Behaviour tests for `ou-domain-core`, driven through the router the way a
//! caller reaches it, or through the public store, engine and provider APIs.
//! Where a route ports a Node route, the test pins what Node does.

mod account_changes;
mod channel_verification;
mod dns_server;
mod domain_lookups;
mod errors_and_guards;
mod files_settings;
mod monitors_probes;
mod network_inventory;
mod projects;
mod push_devices;
mod reauthentication;
mod recommendation_coverage;
mod recorded_recharges;
mod server_config;
mod store;
mod support;
mod twin;
mod users_accounts;
mod users_methods;
mod wave1_projects_users_files;
mod wave2_monitors_probes_network_inventory;

/// This binary runs every test in memory.
const ON_POSTGRES: bool = false;
