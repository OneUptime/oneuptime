/*
 * Optional per-probe pending-work hints returned in POST /alive responses
 * (#11745). Allows idle probes to skip redundant 10s/1m/5m auxiliary feature
 * polls when no work is queued for them, while remaining 100% backward
 * compatible: when omitted by an older server (or when a feature key is
 * absent), probes poll normally.
 */

export const PROBE_PENDING_WORK_FIELD: string = "pendingWork";

export enum ProbePendingWorkFeature {
  MonitorTests = "monitorTests",
  VMware = "vmware",
  XcpNg = "xcpNg",
  StorageArray = "storageArray",
  OpenStackWork = "openStackWork",
  OpenStackChecks = "openStackChecks",
  NetworkDeviceDiagnostics = "networkDeviceDiagnostics",
  PacketCaptures = "packetCaptures",
  DiscoveryScans = "discoveryScans",
  NetworkDevices = "networkDevices",
  DataSecurity = "dataSecurity",
  DataObservability = "dataObservability",
}

export const ALL_PROBE_PENDING_WORK_FEATURES: ReadonlyArray<ProbePendingWorkFeature> =
  Object.values(ProbePendingWorkFeature);

const VALID_FEATURE_SET: ReadonlySet<string> = new Set<string>(
  ALL_PROBE_PENDING_WORK_FEATURES,
);

export type ProbePendingWorkFlags = Partial<
  Record<ProbePendingWorkFeature, boolean>
>;

export default class ProbePendingWorkUtil {
  public static isFeature(value: unknown): value is ProbePendingWorkFeature {
    return typeof value === "string" && VALID_FEATURE_SET.has(value);
  }

  /*
   * Reads a pendingWork map from a wire payload (e.g. POST /alive response).
   * Returns null when absent or malformed so callers fail open and poll
   * normally against older servers.
   */
  public static parse(raw: unknown): ProbePendingWorkFlags | null {
    if (!raw || typeof raw !== "object" || Array.isArray(raw)) {
      return null;
    }

    const record: Record<string, unknown> = raw as Record<string, unknown>;
    const parsed: ProbePendingWorkFlags = {};
    let count: number = 0;

    for (const [key, value] of Object.entries(record)) {
      if (ProbePendingWorkUtil.isFeature(key) && typeof value === "boolean") {
        parsed[key] = value;
        count++;
      }
    }

    return count > 0 ? parsed : null;
  }

  public static extractFromAliveResponse(
    responseData: unknown,
  ): ProbePendingWorkFlags | null {
    if (
      !responseData ||
      typeof responseData !== "object" ||
      Array.isArray(responseData)
    ) {
      return null;
    }

    return ProbePendingWorkUtil.parse(
      (responseData as Record<string, unknown>)[PROBE_PENDING_WORK_FIELD],
    );
  }
}
