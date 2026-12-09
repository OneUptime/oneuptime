import crypto from "node:crypto";
import {
  HOSTNAME,
  PROBE_CONFIG_ENV_PREFIX,
  PROBE_HELM_DEPLOYMENT,
  PROBE_MONITORING_WORKERS,
  PROBE_MONITOR_FETCH_LIMIT,
  isInvertedMonitorBatching,
} from "../Config";
import {
  getMonitorCheckSlots,
  getSyntheticCheckSlots,
  getSyntheticRejectedCount,
  getSyntheticWaiterCount,
} from "../Jobs/Monitor/FetchList";
import {
  NetworkDevicePollConcurrencyStatus,
  getNetworkDevicePollConcurrencyStatus,
} from "../Jobs/NetworkDevice/FetchList";
import MonitorCheckSlots from "./Monitors/MonitorCheckSlots";
import ProbeResponseBatcher from "./Monitors/ProbeResponseBatcher";
import NetworkDeviceResponseBatcher from "./NetworkDevice/NetworkDeviceResponseBatcher";
import ProbeApiDiagnostics from "./ProbeApiDiagnostics";
import ProbeCapabilityCheck, {
  ProbeCapabilitySnapshot,
} from "./ProbeCapabilityCheck";
import ProbeEgress from "./ProbeEgress";
import { ProbeEgress as ProbeEgressReport } from "Common/Types/Probe/ProbeEgress";
import { AppVersion } from "Common/Server/EnvironmentConfig";
import { ProbeReplicaDiagnostics } from "Common/Types/Probe/ProbeReplicaDiagnostics";

/*
 * Stable per-process identifier generated once when the probe boots so
 * Valkey/Admin Health can distinguish multiple replicas sharing the same
 * Probe ID (#12026).
 */
const PROBE_INSTANCE_ID: string = crypto.randomUUID();

export function getProbeInstanceId(): string {
  return PROBE_INSTANCE_ID;
}

/*
 * Builds a compact, JSON-safe snapshot of this probe replica's config, slot
 * utilization, batcher health, event-loop drift, memory, and capability
 * self-checks for POST /alive. Executes purely in memory with zero blocking
 * I/O.
 */
export function collectProbeReplicaDiagnostics(
  now: Date = new Date(),
): ProbeReplicaDiagnostics {
  const memory: NodeJS.MemoryUsage = process.memoryUsage();
  const monitorSlots: MonitorCheckSlots = getMonitorCheckSlots();
  const syntheticSlots: MonitorCheckSlots = getSyntheticCheckSlots();
  const deviceStatus: NetworkDevicePollConcurrencyStatus =
    getNetworkDevicePollConcurrencyStatus();
  const capability: ProbeCapabilitySnapshot =
    ProbeCapabilityCheck.getSnapshot();
  const egress: ProbeEgressReport | undefined = ProbeEgress.getReport();

  const devicePollSaturated: boolean =
    deviceStatus.saturatedForMs > 0 ||
    (deviceStatus.capacity > 0 &&
      deviceStatus.inUse >= deviceStatus.capacity &&
      deviceStatus.waiting > 0);

  return {
    instanceId: PROBE_INSTANCE_ID,
    hostname: HOSTNAME,
    reportedVersion: AppVersion || null,
    reportedAt: now.toISOString(),
    uptimeSeconds: Math.max(0, Math.round(process.uptime())),
    monitoringWorkers: PROBE_MONITORING_WORKERS,
    monitorFetchLimit: PROBE_MONITOR_FETCH_LIMIT,
    invertedBatching: isInvertedMonitorBatching({
      monitoringWorkers: PROBE_MONITORING_WORKERS,
      monitorFetchLimit: PROBE_MONITOR_FETCH_LIMIT,
    }),
    // Whose settings in config.env it is set by, when Docker Compose runs it.
    ...(PROBE_CONFIG_ENV_PREFIX
      ? { configEnvPrefix: PROBE_CONFIG_ENV_PREFIX }
      : {}),
    // How the Helm chart runs it, when it does (#12962).
    ...(PROBE_HELM_DEPLOYMENT ? { helmDeployment: PROBE_HELM_DEPLOYMENT } : {}),
    monitorSlotsUsed: monitorSlots.getInUse(),
    monitorSlotsTotal: monitorSlots.getCapacity(),
    syntheticSlotsUsed: syntheticSlots.getInUse(),
    syntheticSlotsTotal: syntheticSlots.getCapacity(),
    syntheticWaiterCount: getSyntheticWaiterCount(),
    syntheticRejectedCount: getSyntheticRejectedCount(),
    devicePollSlotsUsed: deviceStatus.inUse,
    devicePollSlotsTotal: deviceStatus.capacity,
    devicePollSaturated,
    monitorBatcherQueueSize: ProbeResponseBatcher.getPendingCount(),
    monitorBatcherDroppedCount: ProbeResponseBatcher.getDroppedCount(),
    deviceBatcherQueueSize: NetworkDeviceResponseBatcher.getPendingCount(),
    deviceBatcherDroppedCount: NetworkDeviceResponseBatcher.getDroppedCount(),
    eventLoopMaxDriftMs: ProbeApiDiagnostics.getMaxEventLoopDriftInMs(),
    rssBytes: memory.rss,
    heapUsedBytes: memory.heapUsed,
    icmpCapable: capability.icmpCapable,
    icmpError: capability.icmpError,
    icmpFallbackActive: capability.icmpFallbackActive,
    playwrightReady: capability.playwrightReady,
    playwrightError: capability.playwrightError,
    devShmFreeBytes: capability.devShmFreeBytes,
    // Whether it reaches the internet, once it has asked (#12957).
    ...(egress ? { egress: egress } : {}),
  };
}
