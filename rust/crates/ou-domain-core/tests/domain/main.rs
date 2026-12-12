//! Behaviour tests for `ou-domain-core`, driven through the router the way a
//! caller reaches it, or through the public store, engine and provider APIs.
//! Where a route ports a Node route, the test pins what Node does.

mod channel_verification;
mod errors_and_guards;
mod files_settings;
mod monitors_probes;
mod network_inventory;
mod projects;
mod reauthentication;
mod store;
mod support;
mod users_accounts;
mod users_methods;
