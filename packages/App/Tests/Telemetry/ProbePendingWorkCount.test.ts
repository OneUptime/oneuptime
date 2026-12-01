import MonitorProbeService, {
  PENDING_MONITOR_PROBE_COUNT_CAP,
} from "Common/Server/Services/MonitorProbeService";
import NetworkDeviceService, {
  PENDING_NETWORK_DEVICE_POLL_COUNT_CAP,
} from "Common/Server/Services/NetworkDeviceService";
import ObjectID from "Common/Types/ObjectID";
import ProbePendingWorkCount, {
  PENDING_PROBE_WORK_COUNT_CAP,
} from "../../FeatureSet/Telemetry/Utils/ProbePendingWorkCount";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import type { SpyInstance } from "jest-mock";

/*
 * Tests for ProbePendingWorkCount.countDueForProbe (OneUptime issue #11921):
 * combines classic MonitorProbe due checks and NetworkDevice due polls under
 * one bounded cap so Probe KEDA autoscales accurately for both workloads.
 */

afterEach(() => {
  jest.restoreAllMocks();
});

describe("ProbePendingWorkCount.countDueForProbe", () => {
  const PROBE_ID: ObjectID = new ObjectID(
    "22222222-2222-4222-8222-222222222222",
  );
  const DUE_AT: Date = new Date("2026-12-01T12:30:00.000Z");

  test("uses the same cap constant as MonitorProbeService and NetworkDeviceService", () => {
    expect(PENDING_PROBE_WORK_COUNT_CAP).toBe(PENDING_MONITOR_PROBE_COUNT_CAP);
    expect(PENDING_PROBE_WORK_COUNT_CAP).toBe(
      PENDING_NETWORK_DEVICE_POLL_COUNT_CAP,
    );
  });

  test("returns due network devices when no classic monitors are pending", async () => {
    const monitorSpy: SpyInstance<
      typeof MonitorProbeService.countMonitorProbesDueForProbing
    > = jest
      .spyOn(MonitorProbeService, "countMonitorProbesDueForProbing")
      .mockResolvedValue(0);
    const deviceSpy: SpyInstance<
      typeof NetworkDeviceService.countDevicesDueForPolling
    > = jest
      .spyOn(NetworkDeviceService, "countDevicesDueForPolling")
      .mockResolvedValue(4200);

    const total: number = await ProbePendingWorkCount.countDueForProbe({
      probeId: PROBE_ID,
      dueAt: DUE_AT,
    });

    expect(total).toBe(4200);
    expect(monitorSpy).toHaveBeenCalledWith({
      probeId: PROBE_ID,
      dueAt: DUE_AT,
    });
    expect(deviceSpy).toHaveBeenCalledWith({
      probeId: PROBE_ID,
      dueAt: DUE_AT,
      limit: PENDING_PROBE_WORK_COUNT_CAP,
    });
  });

  test("sums classic monitors and due network devices and passes remaining cap as limit", async () => {
    jest
      .spyOn(MonitorProbeService, "countMonitorProbesDueForProbing")
      .mockResolvedValue(3200);
    const deviceSpy: SpyInstance<
      typeof NetworkDeviceService.countDevicesDueForPolling
    > = jest
      .spyOn(NetworkDeviceService, "countDevicesDueForPolling")
      .mockResolvedValue(1500);

    const total: number = await ProbePendingWorkCount.countDueForProbe({
      probeId: PROBE_ID,
      dueAt: DUE_AT,
    });

    expect(total).toBe(4700);
    expect(deviceSpy).toHaveBeenCalledWith({
      probeId: PROBE_ID,
      dueAt: DUE_AT,
      limit: PENDING_PROBE_WORK_COUNT_CAP - 3200,
    });
  });

  test("short-circuits without querying network devices when monitors already fill the cap", async () => {
    jest
      .spyOn(MonitorProbeService, "countMonitorProbesDueForProbing")
      .mockResolvedValue(PENDING_PROBE_WORK_COUNT_CAP);
    const deviceSpy: SpyInstance<
      typeof NetworkDeviceService.countDevicesDueForPolling
    > = jest
      .spyOn(NetworkDeviceService, "countDevicesDueForPolling")
      .mockResolvedValue(500);

    const total: number = await ProbePendingWorkCount.countDueForProbe({
      probeId: PROBE_ID,
      dueAt: DUE_AT,
    });

    expect(total).toBe(PENDING_PROBE_WORK_COUNT_CAP);
    expect(deviceSpy).not.toHaveBeenCalled();
  });

  test("clamps combined total to PENDING_PROBE_WORK_COUNT_CAP", async () => {
    jest
      .spyOn(MonitorProbeService, "countMonitorProbesDueForProbing")
      .mockResolvedValue(7000);
    jest
      .spyOn(NetworkDeviceService, "countDevicesDueForPolling")
      .mockResolvedValue(5000);

    const total: number = await ProbePendingWorkCount.countDueForProbe({
      probeId: PROBE_ID,
      dueAt: DUE_AT,
    });

    expect(total).toBe(PENDING_PROBE_WORK_COUNT_CAP);
  });

  test("propagates database errors from either count query so ProbePendingCount falls back to last cached count", async () => {
    const deviceError: Error = new Error("network device count timeout");

    jest
      .spyOn(MonitorProbeService, "countMonitorProbesDueForProbing")
      .mockResolvedValue(12);
    jest
      .spyOn(NetworkDeviceService, "countDevicesDueForPolling")
      .mockRejectedValue(deviceError);

    await expect(
      ProbePendingWorkCount.countDueForProbe({
        probeId: PROBE_ID,
        dueAt: DUE_AT,
      }),
    ).rejects.toThrow("network device count timeout");
  });
});
