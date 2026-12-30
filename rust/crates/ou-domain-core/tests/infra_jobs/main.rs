//! The infrastructure, network, cloud and packet capture jobs (`ou_domain_core::infra_jobs`),
//! one module per source file. Each job is run as the worker runs it, through the executor its
//! registry resolves for the job's catalog entry, against a database copied from Node's
//! baseline; what it writes is what Node's job writes, as Node's tests pin it.

mod alert_policies;
mod auto_import;
mod branding;
mod connection_tests;
mod controller_device_add;
mod controller_read;
mod device_management_read;
mod discovered_device_age_out;
mod discovered_inventory;
mod discovery_imports;
mod discovery_scans;
mod due_connection_reads;
mod gone_connections;
mod inventory_items;
#[path = "../logged/mod.rs"]
mod logged;
mod naming_rules;
mod packet_capture;
mod resolve_reasons;
mod scans_of_other_sites;
mod site_rollups;
mod support;
