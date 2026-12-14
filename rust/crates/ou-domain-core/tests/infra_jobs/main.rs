//! The infrastructure, network, cloud and packet capture jobs (`ou_domain_core::infra_jobs`),
//! one module per source file. Each job is run as the worker runs it, through the executor its
//! registry resolves for the job's catalog entry, against a database copied from Node's
//! baseline; what it writes is what Node's job writes, as Node's tests pin it.

mod branding;
mod connection_tests;
mod discovered_device_age_out;
mod packet_capture;
mod support;
