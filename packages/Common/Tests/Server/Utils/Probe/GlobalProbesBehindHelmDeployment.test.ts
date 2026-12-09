import GlobalProbesBehind from "../../../../Server/Utils/Probe/GlobalProbesBehind";
import { LIVE_COPY_WITHIN_MS } from "../../../../Server/Utils/Probe/ProbeDevicePollCapacityReader";
import ProbeReplicaDiagnosticsStore from "../../../../Server/Utils/Probe/ProbeReplicaDiagnosticsStore";
import ProbeService from "../../../../Server/Services/ProbeService";
import { InstallationHealthProbeBehind } from "../../../../Types/InstallationHealth/InstallationHealth";
import OneUptimeDate from "../../../../Types/Date";
import { ProbeBehindWork } from "../../../../Types/Probe/ProbeBehind";
import {
  ProbeAutoscaler,
  ProbeHelmDeployment,
} from "../../../../Types/Probe/ProbeDeployment";
import {
  ProbeReplicaDiagnostics,
  parseProbeReplicaDiagnostics,
} from "../../../../Types/Probe/ProbeReplicaDiagnostics";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { Mock, SpyInstance } from "jest-mock";

/*
 * HOW THE HELM CHART RUNS A GLOBAL PROBE THAT IS BEHIND, FOR ONEUPTIME
 * HEALTH (#12962).
 *
 * The chart's probes say on /alive where their values are and which
 * autoscaler runs their replicas. When OneUptime Health asks,
 * GlobalProbesBehind reads it from the copies of each probe that is behind,
 * with how many copies were heard from, so the advice names that probe's
 * own values - its autoscaler's maximum rather than replicaCount, and
 * whether it already runs that many. Copies that do not all say the same
 * count as a probe not run by the chart; none heard from, as before.
 */

// GlobalProbesBehind reads the probes through it; these tests never do.
jest.mock("../../../../Server/Services/ProbeService", () => {
  return { __esModule: true, default: { findBy: jest.fn() } };
});

const NOW: Date = new Date("2026-12-03T12:00:00.000Z");

const PROBE_1: string = "11111111-1111-4111-8111-111111111111";

const KEDA: ProbeHelmDeployment = {
  valuesPath: "probes.one",
  autoscaler: ProbeAutoscaler.Keda,
  maxReplicas: 4,
};

function copy(data: {
  instanceId: string;
  helmDeployment?: ProbeHelmDeployment | undefined;
  agoMs?: number | undefined;
}): ProbeReplicaDiagnostics {
  return parseProbeReplicaDiagnostics({
    instanceId: data.instanceId,
    hostname: data.instanceId,
    reportedAt: new Date(
      NOW.getTime() - (data.agoMs ?? 30 * 1000),
    ).toISOString(),
    devicePollSlotsTotal: 25,
    ...(data.helmDeployment ? { helmDeployment: data.helmDeployment } : {}),
  })!;
}

function entry(work: ProbeBehindWork): InstallationHealthProbeBehind {
  return {
    id: PROBE_1,
    name: "Probe-1",
    since: "2026-12-03T11:20:00.000Z",
    work: work,
  };
}

let readCopies: SpyInstance<
  typeof ProbeReplicaDiagnosticsStore.getProbeReplicaDiagnostics
>;

async function behindWith(
  copies: Array<ProbeReplicaDiagnostics>,
): Promise<Array<InstallationHealthProbeBehind>> {
  readCopies.mockResolvedValue(copies);

  return GlobalProbesBehind.withConfigEnvPrefixes({
    behind: [
      entry(ProbeBehindWork.DevicePolls),
      entry(ProbeBehindWork.MonitorChecks),
    ],
    now: NOW,
  });
}

beforeEach(() => {
  jest.spyOn(OneUptimeDate, "getCurrentDate").mockReturnValue(NOW);
  readCopies = jest
    .spyOn(ProbeReplicaDiagnosticsStore, "getProbeReplicaDiagnostics")
    .mockResolvedValue([]);
});

afterEach(() => {
  jest.restoreAllMocks();
  (ProbeService.findBy as unknown as Mock).mockReset();
});

describe("how the chart runs a probe that is behind, from its copies", () => {
  test("every copy heard from lately says the same: that, with how many run, on each kind of work it is behind on, from one read", async () => {
    const entries: Array<InstallationHealthProbeBehind> = await behindWith([
      copy({ instanceId: "a", helmDeployment: KEDA }),
      copy({ instanceId: "b", helmDeployment: KEDA }),
      copy({
        instanceId: "gone",
        helmDeployment: KEDA,
        agoMs: LIVE_COPY_WITHIN_MS + 1000,
      }),
    ]);

    expect(entries).toHaveLength(2);
    for (const behind of entries) {
      expect(behind.helm).toEqual({ ...KEDA, running: 2 });
      expect(behind).not.toHaveProperty("configEnvPrefix");
    }
    expect(readCopies).toHaveBeenCalledTimes(1);
  });

  test("a copy that says none, or another: not the chart's to name", async () => {
    for (const other of [
      undefined,
      { ...KEDA, autoscaler: ProbeAutoscaler.Hpa },
    ]) {
      const entries: Array<InstallationHealthProbeBehind> = await behindWith([
        copy({ instanceId: "a", helmDeployment: KEDA }),
        copy({ instanceId: "b", helmDeployment: other }),
      ]);

      expect(entries[0]!.helm).toBeNull();
    }
  });

  test("a probe Docker Compose runs, set by its own settings: not the chart's, and its prefix", async () => {
    const compose: ProbeReplicaDiagnostics = {
      ...copy({ instanceId: "a" }),
      configEnvPrefix: "GLOBAL_PROBE_1",
    };

    const entries: Array<InstallationHealthProbeBehind> = await behindWith([
      compose,
    ]);

    expect(entries[0]!.helm).toBeNull();
    expect(entries[0]!.configEnvPrefix).toBe("GLOBAL_PROBE_1");
  });

  test("no copy heard from lately: left as it was", async () => {
    const entries: Array<InstallationHealthProbeBehind> = await behindWith([
      copy({
        instanceId: "a",
        helmDeployment: KEDA,
        agoMs: LIVE_COPY_WITHIN_MS + 1000,
      }),
    ]);

    expect(entries).toEqual([
      entry(ProbeBehindWork.DevicePolls),
      entry(ProbeBehindWork.MonitorChecks),
    ]);
  });
});
