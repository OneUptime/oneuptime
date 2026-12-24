import Monitor from "Common/Models/DatabaseModels/Monitor";
import MonitorProbe from "Common/Models/DatabaseModels/MonitorProbe";
import MonitorStatusTimeline from "Common/Models/DatabaseModels/MonitorStatusTimeline";
import Select from "Common/Types/BaseDatabase/Select";

/*
 * What the monitor overview reads, in one place. Only Common models and
 * types are imported here, so the permission guard test can load these
 * constants without a renderer.
 *
 * Every column of the Monitor select must stay readable by Viewer,
 * MonitorViewer and ReadProjectMonitor: one unreadable column in a select
 * fails the WHOLE getItem, so a read-only user would get an error screen
 * instead of a monitor (MonitorOverviewSelectReadable.test.ts guards this).
 */
export const MONITOR_OVERVIEW_BASE_SELECT: Select<Monitor> = {
  _id: true,
  monitorType: true,
  createdAt: true,
  /*
   * Whether anything has measured it yet: what the Monitors list and status
   * pages go by, so the hero says what they say (issue #8899).
   */
  firstMeasuredAt: true,
  currentMonitorStatusId: true,
  currentMonitorStatus: {
    _id: true,
    name: true,
    color: true,
    isOperationalState: true,
    isOfflineState: true,
    priority: true,
  },
  monitoringInterval: true,
  monitorSteps: true,
  minimumProbeAgreement: true,
  isArchived: true,
  disableActiveMonitoring: true,
  disableActiveMonitoringBecauseOfManualIncident: true,
  disableActiveMonitoringBecauseOfScheduledMaintenanceEvent: true,
  isNoProbeEnabledOnThisMonitor: true,
  isAllProbesDisconnectedFromThisMonitor: true,
  noProbeCanCheckReason: true,
  telemetryMonitorLastMonitorAt: true,
  telemetryMonitorNextMonitorAt: true,
  serverMonitorRequestReceivedAt: true,
  serverMonitorResponse: true,
  incomingMonitorRequest: true,
  incomingRequestMonitorHeartbeatCheckedAt: true,
  incomingEmailMonitorRequest: true,
  incomingEmailMonitorLastEmailReceivedAt: true,
  incomingEmailMonitorHeartbeatCheckedAt: true,
  /*
   * Whether an import made it for a network device: such a monitor is that
   * device's already, so its details card offers no tie (issue #9545).
   */
  autoProvisionedNetworkDeviceId: true,
};

/*
 * NEVER spread getReadableMonitorSecretKeySelect() into the constant above.
 * It reads the permission snapshot at CALL time, and a module constant would
 * freeze whatever snapshot was loaded first (an admin's, say) into a
 * Viewer's select, and the whole getItem would then fail. The data hook
 * spreads it at the call site instead.
 */

/*
 * The probe rows without their results. Polls use this: a synthetic
 * monitor's lastMonitoringLog carries base64 screenshots, so it must not be
 * downloaded every minute.
 *
 * The sort column (createdAt) has to be selected. This query also pulls the
 * probe relation, which sends it down TypeORM's paginated join path, and that
 * path orders the outer query by a column the inner query only emits if it
 * was selected. Leaving createdAt out fails the whole request.
 */
export const MONITOR_OVERVIEW_PROBE_LIGHT_SELECT: Select<MonitorProbe> = {
  createdAt: true,
  probeId: true,
  isEnabled: true,
  lastPingAt: true,
  nextPingAt: true,
  probe: {
    name: true,
    iconFileId: true,
    connectionStatus: true,
  },
};

// The same rows with each probe's latest result per step.
export const MONITOR_OVERVIEW_PROBE_FULL_SELECT: Select<MonitorProbe> = {
  ...MONITOR_OVERVIEW_PROBE_LIGHT_SELECT,
  lastMonitoringLog: true,
};

/*
 * The newest timeline rows: enough for "Recent status changes" (the card draws
 * the latest 5), for how long the current status has held, for drift detection,
 * and for live flapping detection over the last 30 minutes (issue #13248). The
 * 90-day history comes from the uptime-summary aggregate, never from these rows.
 * 20 rows hold 19 changes at most: when they all fall inside the 30 minutes, the
 * flapping notice says "19 or more" (detectMonitorFlapping's rowLimit, #13529).
 */
export const MONITOR_OVERVIEW_STATUS_ROW_LIMIT: number = 20;

export const MONITOR_OVERVIEW_STATUS_ROW_SELECT: Select<MonitorStatusTimeline> =
  {
    _id: true,
    startsAt: true,
    endsAt: true,
    monitorStatusId: true,
    // "Recent status changes" marks a status held with monitoring off.
    isMonitoringOff: true,
    // Or paused, and by what (#11433).
    pausedBy: true,
    monitorStatus: {
      _id: true,
      name: true,
      color: true,
      isOperationalState: true,
      isOfflineState: true,
    },
  };
