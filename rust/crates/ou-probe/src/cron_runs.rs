//! The probe's scheduled jobs, as the Monitor OneUptime page counts them
//! (`oneuptime.cron.run.count` and `oneuptime.cron.run.duration`): Node's probe ran each on a
//! timer of its own (`BasicCron`, `cron.runner` `node_cron`), under these names.
//!
//! Counted as Node counted them: the heartbeat's tick fails when the heartbeat does
//! (`Basic:Alive` rethrows), and the page's `OneUptimeCronFailing` alert reads that; every
//! other job logs its failure and carries on, as the probe does here too, so its tick ends as
//! a success either way, unless an error in the probe's own code ended it.

use std::future::Future;
use std::time::Instant;

use ou_runtime::app_metrics::cron::{record_run, Outcome, Runner};
use ou_runtime::faults::{self, Panicked};

/// The heartbeat (`Jobs/Alive.ts`).
pub const ALIVE: &str = "Basic:Alive";
/// The fetch of the monitors to check (`Jobs/Monitor/FetchList.ts`).
pub const MONITOR_FETCH_LIST: &str = "Probe:MonitorFetchList";
/// The fetch of Test Monitor runs (`Jobs/Monitor/FetchMonitorTest.ts`).
pub const MONITOR_TEST: &str = "Probe:MonitorTest";
/// The refresh of the pending-work hints (`Jobs/PendingWorkRefresh.ts`).
pub const PENDING_WORK_REFRESH: &str = "Probe:PendingWorkRefresh";
/// The fetch of the network devices to poll (`Jobs/NetworkDevice/FetchList.ts`).
pub const NETWORK_DEVICE_FETCH_LIST: &str = "Probe:NetworkDeviceFetchList";
/// The fetch of network device diagnostics (`Jobs/NetworkDevice/FetchDiagnostics.ts`).
pub const NETWORK_DEVICE_DIAGNOSTICS: &str = "Probe:NetworkDeviceDiagnostics";
/// The SNMP trap receiver's report and users (`Jobs/SnmpTrap/SyncSnmpTrapReceiver.ts`).
pub const SYNC_SNMP_TRAP_RECEIVER: &str = "Probe:SyncSnmpTrapReceiver";
/// The fetch of packet captures to run (`Jobs/PacketCapture/FetchPacketCaptures.ts`).
pub const PACKET_CAPTURES: &str = "Probe:PacketCaptures";
/// The report of what packet capture this probe can do (`Jobs/PacketCapture/ReportCapability.ts`).
pub const REPORT_PACKET_CAPTURE_CAPABILITY: &str = "Probe:ReportPacketCaptureCapability";
/// Agentless host collection (`Jobs/Host/FetchHostWork.ts`).
pub const HOST_WORK: &str = "Probe:HostWork";
/// VMware collection (`Jobs/VMware/FetchVMwareWork.ts`).
pub const VMWARE_WORK: &str = "Probe:VMwareWork";
/// XCP-ng collection (`Jobs/XcpNg/FetchXcpNgWork.ts`).
pub const XCP_NG_WORK: &str = "Probe:XcpNgWork";
/// Storage array collection (`Jobs/StorageArray/FetchStorageArrayWork.ts`).
pub const STORAGE_ARRAY_WORK: &str = "Probe:StorageArrayWork";
/// OpenStack collection (`Jobs/OpenStack/FetchOpenStackWork.ts`).
pub const OPENSTACK_WORK: &str = "Probe:OpenStackWork";
/// OpenStack lifecycle checks (`Jobs/OpenStack/FetchOpenStackChecks.ts`).
pub const OPENSTACK_CHECKS: &str = "Probe:OpenStackChecks";
/// The fetch of discovery scans (`Jobs/Discovery/FetchScans.ts`).
pub const DISCOVERY_SCAN_FETCH: &str = "Probe:DiscoveryScanFetch";
/// Data Security database scans (`Jobs/DataSecurity/ScanDatabases.ts`).
pub const DATA_SECURITY_SCAN_DATABASES: &str = "Probe:DataSecurityScanDatabases";
/// Data Observability table health (`Jobs/DataObservability/CollectTableHealth.ts`).
pub const DATA_OBSERVABILITY_COLLECT_TABLE_HEALTH: &str =
    "Probe:DataObservabilityCollectTableHealth";

/// Runs one tick of the probe's scheduled job `job`, and counts it with how long it took: an
/// error when it failed. Only the heartbeat's tick fails ([`ALIVE`]).
pub async fn counted<T, E>(job: &str, tick: impl Future<Output = Result<T, E>>) -> Result<T, E> {
    let started = Instant::now();
    let result = tick.await;
    let outcome = if result.is_ok() {
        Outcome::Success
    } else {
        Outcome::Error
    };
    record_run(job, Runner::Timer, outcome, started.elapsed());
    result
}

/// Runs one tick of the probe's scheduled job `job`, which logs its failure and carries on, and
/// counts it as a success with how long it took, as Node counted it. One that an error in the
/// probe's own code ended is a failure, and ends nothing but itself. Counted only where Node's
/// probe scheduled the job (`scheduled`): packet captures where they are on, the collections
/// that take customers' credentials where a probe may hold them. The tick runs either way.
pub async fn counted_carrying_on<T, E: From<Panicked>>(
    scheduled: bool,
    job: &str,
    tick: impl Future<Output = Result<T, E>>,
) -> Result<T, E> {
    let started = Instant::now();
    let ran = faults::caught(tick).await;
    if scheduled {
        let outcome = if ran.is_ok() {
            Outcome::Success
        } else {
            Outcome::Error
        };
        record_run(job, Runner::Timer, outcome, started.elapsed());
    }
    ran.unwrap_or_else(|panicked| {
        let why = panicked.with_place();
        tracing::error!("{job} was ended by {why}. It runs again when it is due.");
        Err(panicked.into())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::ProbeClientError;
    use ou_runtime::app_metrics::cron;

    fn of(job: &'static str, outcome: &'static str) -> [(&'static str, &'static str); 3] {
        [
            ("cron.job", job),
            ("cron.runner", "node_cron"),
            ("outcome", outcome),
        ]
    }

    #[tokio::test]
    async fn the_heartbeat_s_tick_is_an_error_when_the_heartbeat_fails() {
        let job = "Probe:TestFailingTick";
        let ok: Result<usize, String> = counted(job, async { Ok(3) }).await;
        assert_eq!(ok, Ok(3));
        let failed: Result<usize, String> =
            counted(job, async { Err("refused".to_string()) }).await;
        assert_eq!(failed, Err("refused".to_string()));
        assert_eq!(cron::RUN_COUNT.sum_of(&of(job, "success")), 1.0);
        assert_eq!(cron::RUN_COUNT.sum_of(&of(job, "error")), 1.0);
        assert_eq!(cron::RUN_DURATION.count_of(&of(job, "success")), 1);
        assert_eq!(cron::RUN_DURATION.count_of(&of(job, "error")), 1);
    }

    #[tokio::test]
    async fn a_tick_that_carries_on_from_its_failure_is_a_success_where_node_scheduled_it() {
        let job = "Probe:TestCarryingOnTick";
        let refused = || ProbeClientError::Transport("refused".to_string());
        let failed: Result<usize, ProbeClientError> =
            counted_carrying_on(true, job, async { Err(refused()) }).await;
        // What the tick says is what it said: only the count is Node's.
        assert!(
            matches!(&failed, Err(ProbeClientError::Transport(said)) if said == "refused"),
            "{failed:?}"
        );
        assert_eq!(cron::RUN_COUNT.sum_of(&of(job, "success")), 1.0);
        assert_eq!(cron::RUN_COUNT.sum_of(&of(job, "error")), 0.0);
        assert_eq!(cron::RUN_DURATION.count_of(&of(job, "success")), 1);

        // Where Node did not schedule the job, the tick runs uncounted.
        let unscheduled = "Probe:TestUnscheduledTick";
        let ran: Result<usize, ProbeClientError> =
            counted_carrying_on(false, unscheduled, async { Ok(1) }).await;
        assert!(matches!(ran, Ok(1)), "{ran:?}");
        assert_eq!(cron::RUN_COUNT.sum_of(&of(unscheduled, "success")), 0.0);
    }

    #[tokio::test]
    async fn a_tick_that_an_error_in_the_probe_s_code_ended_is_a_failure_of_its_own() {
        let job = "Probe:TestPanickingTick";
        let ended: Result<usize, ProbeClientError> = counted_carrying_on(true, job, async {
            std::panic::resume_unwind(Box::new("index out of bounds"))
        })
        .await;
        assert_eq!(
            ended.map_err(|error| error.to_string()),
            Err("an error in OneUptime's code: index out of bounds".to_string())
        );
        assert_eq!(cron::RUN_COUNT.sum_of(&of(job, "success")), 0.0);
        assert_eq!(cron::RUN_COUNT.sum_of(&of(job, "error")), 1.0);
    }
}
