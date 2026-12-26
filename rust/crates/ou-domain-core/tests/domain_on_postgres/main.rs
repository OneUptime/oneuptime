//! The behaviour tests of `tests/domain`, run against Node's tables: each
//! test's store is a database of its own, holding the baseline `oneuptime
//! migrate` leaves, while it runs (`twin.rs` says how they are kept).

#[path = "../domain/account_changes.rs"]
mod account_changes;
#[path = "../domain/channel_verification.rs"]
mod channel_verification;
#[path = "../domain/dns_server.rs"]
mod dns_server;
#[path = "../domain/domain_lookups.rs"]
mod domain_lookups;
#[path = "../domain/errors_and_guards.rs"]
mod errors_and_guards;
#[path = "../domain/files_settings.rs"]
mod files_settings;
#[path = "../domain/monitors_probes.rs"]
mod monitors_probes;
#[path = "../domain/network_inventory.rs"]
mod network_inventory;
#[path = "../domain/projects.rs"]
mod projects;
#[path = "../domain/push_devices.rs"]
mod push_devices;
#[path = "../domain/reauthentication.rs"]
mod reauthentication;
#[path = "../domain/recommendation_coverage.rs"]
mod recommendation_coverage;
#[path = "../domain/recorded_recharges.rs"]
mod recorded_recharges;
#[path = "../domain/store.rs"]
mod store;
#[path = "../domain/support.rs"]
mod support;
#[path = "../domain/twin.rs"]
mod twin;
#[path = "../domain/users_accounts.rs"]
mod users_accounts;
#[path = "../domain/users_methods.rs"]
mod users_methods;
#[path = "../domain/wave1_projects_users_files.rs"]
mod wave1_projects_users_files;
#[path = "../domain/wave2_monitors_probes_network_inventory.rs"]
mod wave2_monitors_probes_network_inventory;

/// This binary runs every test against PostgreSQL.
const ON_POSTGRES: bool = true;
