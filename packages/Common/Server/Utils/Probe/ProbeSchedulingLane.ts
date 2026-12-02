/*
 * The lanes of the probes' scheduling requests (issues #10819 and #11745,
 * Probe/ProbeSchedulingLimiter): each has slots and a queue of its own, so
 * one never waits behind another.
 */
enum ProbeSchedulingLane {
  /*
   * Auxiliary work the probes ask for on their own timers - discovery scans,
   * diagnostics, captures, VMware/XCP-ng/Storage/OpenStack collections, Data
   * Security and Data Observability - and the pending counts their
   * autoscalers read.
   */
  Work = "work",
  /*
   * Core monitor check dispatch (/monitor/list): isolated in its own lane so
   * auxiliary feature polls can never starve monitor checks (#11745).
   */
  MonitorList = "monitor-list",
  /*
   * Network device polling dispatch (/probe/network-device/list): isolated in
   * its own lane so auxiliary feature polls can never starve network device
   * polling (#12027).
   */
  NetworkDevices = "network-devices",
  /*
   * "Test monitor" runs (/monitor-test/list): someone is waiting for the
   * answer on the Dashboard, and a probe asks for them every ten seconds.
   */
  MonitorTests = "monitor-tests",
}

export const PROBE_SCHEDULING_LANES: ReadonlyArray<ProbeSchedulingLane> = [
  ProbeSchedulingLane.Work,
  ProbeSchedulingLane.MonitorList,
  ProbeSchedulingLane.NetworkDevices,
  ProbeSchedulingLane.MonitorTests,
];

export default ProbeSchedulingLane;
