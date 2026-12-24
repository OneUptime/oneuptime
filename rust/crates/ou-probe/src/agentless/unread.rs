//! The reports of collections and connection tests that the probe's own code failed in. A target
//! that keeps sending what the probe cannot read has to look broken, and whoever tests a
//! connection waits for an answer.

use crate::host::{
    HostCollectionErrorCode, HostCollectionJob, HostCollectionReport, HostConnectionTestJob,
    HostConnectionTestReport,
};
use crate::storage_array::{
    StorageArrayCollectionErrorCode, StorageArrayCollectionJob, StorageArrayCollectionReport,
    StorageArrayConnectionTestJob, StorageArrayConnectionTestReport,
};
use crate::unreadable::not_read;
use crate::vmware::{
    VMwareCollectionJob, VMwareCollectionReport, VMwareConnectionTestJob,
    VMwareConnectionTestReport,
};
use crate::xcp_ng::{
    XcpNgCollectionJob, XcpNgCollectionReport, XcpNgConnectionTestJob, XcpNgConnectionTestReport,
};
use chrono::{SecondsFormat, Utc};

const HOST: &str = "this host";
const VCENTER: &str = "this vCenter";
const XCP_NG_POOL: &str = "this XCP-ng pool";
const STORAGE_ARRAY: &str = "this storage array";

fn now() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

pub(super) fn host_collection(job: &HostCollectionJob) -> HostCollectionReport {
    HostCollectionReport {
        host_id: job.host_id.clone(),
        settings_version: job.settings_version,
        succeeded: false,
        collected_at: now(),
        duration_ms: 0,
        resource_metrics: None,
        summary: None,
        error_code: Some(HostCollectionErrorCode::Unknown),
        error_message: Some(not_read(HOST)),
        presented_identity: None,
    }
}

pub(super) fn host_test(job: &HostConnectionTestJob) -> HostConnectionTestReport {
    HostConnectionTestReport {
        host_connection_test_id: job.host_connection_test_id.clone(),
        succeeded: false,
        duration_ms: 0,
        summary: None,
        error_code: Some(HostCollectionErrorCode::Unknown),
        error_message: Some(not_read(HOST)),
        presented_identity: None,
    }
}

pub(super) fn vmware_collection(job: &VMwareCollectionJob) -> VMwareCollectionReport {
    VMwareCollectionReport {
        vmware_vcenter_id: job.vmware_vcenter_id.clone(),
        settings_version: job.settings_version,
        collected_at: now(),
        status: "Failed".to_string(),
        error_code: None,
        error_message: Some(not_read(VCENTER)),
        presented_certificate: None,
        summary: None,
        duration_in_ms: 0,
        resource_metrics: None,
    }
}

pub(super) fn vmware_test(job: &VMwareConnectionTestJob) -> VMwareConnectionTestReport {
    VMwareConnectionTestReport {
        vmware_vcenter_connection_test_id: job.vmware_vcenter_connection_test_id.clone(),
        status: "Failed".to_string(),
        error_code: None,
        error_message: Some(not_read(VCENTER)),
        presented_certificate: None,
        summary: None,
        duration_in_ms: 0,
    }
}

pub(super) fn xcp_ng_collection(job: &XcpNgCollectionJob) -> XcpNgCollectionReport {
    XcpNgCollectionReport {
        xcp_ng_connection_id: job.xcp_ng_connection_id.clone(),
        settings_version: job.settings_version,
        collected_at: now(),
        status: "Failed".to_string(),
        error_code: None,
        error_message: Some(not_read(XCP_NG_POOL)),
        presented_certificate: None,
        summary: None,
        duration_in_ms: 0,
        resource_metrics: None,
        xapi_pool_id: None,
        xapi_master_address: None,
        xapi_pool_hosts: None,
        messages: None,
        message_watermark: None,
        pool_states: None,
        xapi_cleared_message_ids: None,
        events: None,
    }
}

pub(super) fn xcp_ng_test(job: &XcpNgConnectionTestJob) -> XcpNgConnectionTestReport {
    XcpNgConnectionTestReport {
        xcp_ng_connection_test_id: job.xcp_ng_connection_test_id.clone(),
        status: "Failed".to_string(),
        error_code: None,
        error_message: Some(not_read(XCP_NG_POOL)),
        presented_certificate: None,
        summary: None,
        duration_in_ms: 0,
    }
}

pub(super) fn storage_array_collection(
    job: &StorageArrayCollectionJob,
) -> StorageArrayCollectionReport {
    StorageArrayCollectionReport {
        storage_array_connection_id: job.storage_array_connection_id.clone(),
        settings_version: job.settings_version,
        collected_at: now(),
        status: "Failed".to_string(),
        error_code: Some(StorageArrayCollectionErrorCode::Internal),
        error_message: Some(not_read(STORAGE_ARRAY)),
        presented_certificate: None,
        summary: None,
        resource_metrics: None,
        duration_in_ms: 0,
    }
}

pub(super) fn storage_array_test(
    job: &StorageArrayConnectionTestJob,
) -> StorageArrayConnectionTestReport {
    StorageArrayConnectionTestReport {
        storage_array_connection_test_id: job.storage_array_connection_test_id.clone(),
        status: "Failed".to_string(),
        error_code: Some(StorageArrayCollectionErrorCode::Internal),
        error_message: Some(not_read(STORAGE_ARRAY)),
        presented_certificate: None,
        summary: None,
        duration_in_ms: 0,
    }
}

#[cfg(test)]
mod tests;
