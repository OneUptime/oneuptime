//! The model hooks of the network and infrastructure tables (#14523) and of a monitor's
//! status (#14852), each table written through the generic CRUD API, with the server's hooks,
//! on a live PostgreSQL: what Node's services refused is refused in their words, and what they
//! tidied is saved tidied.

mod api;
mod connection_tests;
mod infra;
mod monitor_status;
mod network_devices;
mod network_rules;
mod probe_work;
