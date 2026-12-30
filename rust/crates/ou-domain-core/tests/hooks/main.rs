//! The model hooks of the network and infrastructure tables (#14523) and of a monitor's
//! status (#14852), each table written through the generic CRUD API, with the server's hooks,
//! on a live PostgreSQL: what Node's services refused is refused in their words, and what they
//! tidied is saved tidied.

mod alert_policies;
mod api;
mod audit_log_exports;
mod baseline_alerts;
mod call_sms_settings;
mod cloud_connections;
mod connection_tests;
mod device_management;
mod domains;
mod hosts;
mod infra;
mod monitor_status;
mod network_controllers;
mod network_devices;
mod network_rules;
mod openstack;
mod probe_choice;
mod probe_work;
mod security_case_ai;
mod storage_arrays;
mod telemetry_retention;
mod vcenters;
mod video_calls;
mod xcp_ng;
