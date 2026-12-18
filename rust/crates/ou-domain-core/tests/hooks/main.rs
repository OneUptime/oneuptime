//! The model hooks of the network and infrastructure tables (#14523), each table written
//! through the generic CRUD API, with the server's hooks, on a live PostgreSQL: what Node's
//! services refused is refused in their words, and what they tidied is saved tidied.

mod api;
mod connection_tests;
mod hosts;
mod infra;
mod network_devices;
mod network_rules;
mod openstack;
mod probe_work;
mod storage_arrays;
mod vcenters;
mod xcp_ng;
