//! The inventories written from the metrics an agent or an exporter sends (#14502), through
//! the ingest, on a live PostgreSQL: what each platform's series say lands in its tables as
//! Node's ingest wrote it, on a server with Valkey and on one without.

mod asset_details;
mod ceph;
mod cloud_apps;
mod cloud_resources;
mod databases;
mod discovery;
mod harness;
mod host_heartbeat;
mod iot;
mod items;
mod named_devices;
mod openstack;
mod openstack_events;
mod openstack_log_defaults;
mod proxmox;
mod proxmox_notifications;
mod received;
mod storage_arrays;
mod vmware;
mod xcp_ng;
