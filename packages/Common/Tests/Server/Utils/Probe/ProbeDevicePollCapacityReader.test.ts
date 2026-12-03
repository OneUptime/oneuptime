import { ProbeConnectionStatus } from "../../../../Models/DatabaseModels/Probe";
import NetworkDeviceService from "../../../../Server/Services/NetworkDeviceService";
import logger from "../../../../Server/Utils/Logger";
import ProbeDevicePollCapacityReader, {
  LIVE_COPY_WITHIN_MS,
  ProbeDevicePollCapacityProbe,
} from "../../../../Server/Utils/Probe/ProbeDevicePollCapacityReader";
import ProbeDevicePollRate from "../../../../Server/Utils/Probe/ProbeDevicePollRate";
import ProbeReplicaDiagnosticsStore from "../../../../Server/Utils/Probe/ProbeReplicaDiagnosticsStore";
import ProbeSchedulingFleetMetrics from "../../../../Server/Utils/Probe/ProbeSchedulingFleetMetrics";
import ObjectID from "../../../../Types/ObjectID";
import {
  ProbeDevicePollCapacity,
  ProbeDevicePollCapacityVerdict,
  UNKNOWN_DEVICE_POLL_CAPACITY,
} from "../../../../Types/Probe/ProbeDevicePollCapacity";
import { ProbeReplicaDiagnostics } from "../../../../Types/Probe/ProbeReplicaDiagnostics";
import ProbeWorkRefusalsUtil from "../../../../Types/Probe/ProbeWorkRefusals";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";

/*
 * WHAT A PROBE BEHIND ON ITS NETWORK DEVICES NEEDS TO KEEP UP (#11880), read
 * for its page and for its owners' notice: how many polls its devices ask
 * for a minute, how many it polled a minute since it fell behind, and how
 * many each copy heard from lately may poll at once. Nothing for a probe
 * that is not connected and behind; Unknown while OneUptime is not handing
 * the probes their work, or when a read fails - never thrown.
 */

const PROBE_ID: ObjectID = new ObjectID("22222222-2222-4222-8222-222222222222");
const NOW: Date = new Date("2026-12-03T12:00:30.000Z");

function minutesAgo(minutes: number): Date {
  return new Date(NOW.getTime() - minutes * 60_000);
}

// Behind on its device polls for 40 minutes, its oldest due 26 minutes late.
function behindProbe(): ProbeDevicePollCapacityProbe {
  return {
    connectionStatus: ProbeConnectionStatus.Connected,
    devicePollsLateSince: minutesAgo(40),
    devicePollsLastLateAt: NOW,
    devicePollsLastLateDueAt: minutesAgo(26),
  };
}

function replica(data: {
  instanceId: string;
  slots: number;
  saturated?: boolean;
  reportedAt?: Date;
}): ProbeReplicaDiagnostics {
  return {
    instanceId: data.instanceId,
    hostname: `probe-${data.instanceId}`,
    reportedVersion: "18.3.0",
    reportedAt: (data.reportedAt || minutesAgo(0.5)).toISOString(),
    uptimeSeconds: 3600,
    monitoringWorkers: 3,
    monitorFetchLimit: 10,
    invertedBatching: false,
    monitorSlotsUsed: 0,
    monitorSlotsTotal: 30,
    syntheticSlotsUsed: 0,
    syntheticSlotsTotal: 2,
    syntheticWaiterCount: 0,
    syntheticRejectedCount: 0,
    devicePollSlotsUsed: data.slots,
    devicePollSlotsTotal: data.slots,
    devicePollSaturated: data.saturated === undefined ? true : data.saturated,
    monitorBatcherQueueSize: 0,
    monitorBatcherDroppedCount: 0,
    deviceBatcherQueueSize: 0,
    deviceBatcherDroppedCount: 0,
    eventLoopMaxDriftMs: 0,
    rssBytes: 200 * 1024 * 1024,
    heapUsedBytes: 100 * 1024 * 1024,
    icmpCapable: true,
    icmpError: null,
    icmpFallbackActive: false,
    playwrightReady: true,
    playwrightError: null,
    devShmFreeBytes: null,
  };
}

const FIVE_COPIES: Array<ProbeReplicaDiagnostics> = [1, 2, 3, 4, 5].map(
  (index: number) => {
    return replica({ instanceId: `copy-${index}`, slots: 25 });
  },
);

let demand: SpyInstance<typeof NetworkDeviceService.getDevicePollDemand>;
let rate: SpyInstance<typeof ProbeDevicePollRate.getPollsPerMinute>;
let replicas: SpyInstance<
  typeof ProbeReplicaDiagnosticsStore.getProbeReplicaDiagnostics
>;

beforeEach(() => {
  jest
    .spyOn(ProbeSchedulingFleetMetrics, "readWorkRefusals")
    .mockResolvedValue(null);
  demand = jest
    .spyOn(NetworkDeviceService, "getDevicePollDemand")
    .mockResolvedValue({ deviceCount: 6000, pollsDuePerMinute: 1200 });
  rate = jest
    .spyOn(ProbeDevicePollRate, "getPollsPerMinute")
    .mockResolvedValue(6000 / 31);
  replicas = jest
    .spyOn(ProbeReplicaDiagnosticsStore, "getProbeReplicaDiagnostics")
    .mockResolvedValue(FIVE_COPIES);
  jest.spyOn(logger, "error").mockImplementation(() => {
    return undefined;
  });
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("a probe behind on its network devices", () => {
  test("is sized by its devices' demand, what it polled since it fell behind, and its copies", async () => {
    const capacity: ProbeDevicePollCapacity | null =
      await ProbeDevicePollCapacityReader.read({
        probeId: PROBE_ID,
        probe: behindProbe(),
        now: NOW,
      });

    expect(capacity).toEqual({
      verdict: ProbeDevicePollCapacityVerdict.NeedsMore,
      deviceCount: 6000,
      pollsDuePerMinute: 1200,
      pollsPerMinute: 6000 / 31,
      suggestedCopies: 5,
      suggestedPollsAtOnceEach: 195,
    });

    expect(demand).toHaveBeenCalledWith({ probeId: PROBE_ID });
    expect(rate).toHaveBeenCalledWith({
      probeId: PROBE_ID,
      since: minutesAgo(40),
      now: NOW,
    });
    expect(replicas).toHaveBeenCalledWith(PROBE_ID, NOW);
  });

  test(`a copy not heard from in ${LIVE_COPY_WITHIN_MS / 60_000} minutes - a pod a rolling restart replaced - is not counted`, async () => {
    replicas.mockResolvedValue([
      ...FIVE_COPIES,
      ...[6, 7, 8, 9, 10].map((index: number) => {
        return replica({
          instanceId: `gone-${index}`,
          slots: 25,
          reportedAt: minutesAgo(4),
        });
      }),
    ]);

    const capacity: ProbeDevicePollCapacity | null =
      await ProbeDevicePollCapacityReader.read({
        probeId: PROBE_ID,
        probe: behindProbe(),
        now: NOW,
      });

    expect(capacity?.suggestedCopies).toBe(5);
    expect(capacity?.suggestedPollsAtOnceEach).toBe(195);
  });

  test("copies that said nothing of their slots, or none, leave it told how far it falls short only", async () => {
    replicas.mockResolvedValue([
      replica({ instanceId: "old", slots: 0, saturated: false }),
    ]);

    const capacity: ProbeDevicePollCapacity | null =
      await ProbeDevicePollCapacityReader.read({
        probeId: PROBE_ID,
        probe: behindProbe(),
        now: NOW,
      });

    expect(capacity?.verdict).toBe(ProbeDevicePollCapacityVerdict.NeedsMore);
    expect(capacity?.suggestedPollsAtOnceEach).toBeNull();
  });

  test("Unknown while OneUptime answers most probes' requests for work busy: what it polled says nothing of what it could", async () => {
    jest.spyOn(ProbeWorkRefusalsUtil, "getWorkStatus").mockReturnValue({
      isKnown: true,
      refusedSince: minutesAgo(30).toISOString(),
    });

    expect(
      await ProbeDevicePollCapacityReader.read({
        probeId: PROBE_ID,
        probe: behindProbe(),
        now: NOW,
      }),
    ).toEqual(UNKNOWN_DEVICE_POLL_CAPACITY);
    expect(demand).not.toHaveBeenCalled();
  });

  test("Unknown when a read fails: logged, never thrown", async () => {
    demand.mockRejectedValue(
      new Error("canceling statement due to statement timeout"),
    );

    expect(
      await ProbeDevicePollCapacityReader.read({
        probeId: PROBE_ID,
        probe: behindProbe(),
        now: NOW,
      }),
    ).toEqual(UNKNOWN_DEVICE_POLL_CAPACITY);
    expect(logger.error).toHaveBeenCalled();
  });
});

describe("a probe with nothing to size", () => {
  test.each([
    [
      "on time",
      {
        connectionStatus: ProbeConnectionStatus.Connected,
      } as ProbeDevicePollCapacityProbe,
    ],
    [
      "late once, not behind yet",
      {
        connectionStatus: ProbeConnectionStatus.Connected,
        devicePollsLateSince: NOW,
        devicePollsLastLateAt: NOW,
        devicePollsLastLateDueAt: minutesAgo(2),
      } as ProbeDevicePollCapacityProbe,
    ],
    [
      "disconnected",
      {
        ...behindProbe(),
        connectionStatus: ProbeConnectionStatus.Disconnected,
      } as ProbeDevicePollCapacityProbe,
    ],
  ])(
    "%s: nothing, and nothing is read",
    async (_what: string, probe: ProbeDevicePollCapacityProbe) => {
      expect(
        await ProbeDevicePollCapacityReader.read({
          probeId: PROBE_ID,
          probe: probe,
          now: NOW,
        }),
      ).toBeNull();

      expect(demand).not.toHaveBeenCalled();
      expect(rate).not.toHaveBeenCalled();
      expect(replicas).not.toHaveBeenCalled();
    },
  );
});

describe("its copies", () => {
  test("are the ones heard from lately that said how many they may poll at once, with whether each polls all it may", () => {
    expect(
      ProbeDevicePollCapacityReader.getLiveCopies(
        [
          replica({ instanceId: "a", slots: 25 }),
          replica({ instanceId: "b", slots: 40, saturated: false }),
          replica({ instanceId: "c", slots: 0 }),
          replica({ instanceId: "d", slots: 25, reportedAt: minutesAgo(3.5) }),
          {
            ...replica({ instanceId: "e", slots: 25 }),
            reportedAt: "not a time",
          },
        ],
        NOW,
      ),
    ).toEqual([
      { pollsAtOnce: 25, isSaturated: true },
      { pollsAtOnce: 40, isSaturated: false },
    ]);
  });
});
