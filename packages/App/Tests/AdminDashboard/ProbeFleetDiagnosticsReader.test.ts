import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";
import { readProbeFleetDiagnostics } from "../../API/AdminHealth";
import PostgresAppInstance from "Common/Server/Infrastructure/PostgresDatabase";
import Redis from "Common/Server/Infrastructure/Redis";
import ProbeService from "Common/Server/Services/ProbeService";
import ProbeReplicaDiagnosticsStore, {
  FleetProbeDescriptor,
} from "Common/Server/Utils/Probe/ProbeReplicaDiagnosticsStore";
import Probe from "Common/Models/DatabaseModels/Probe";
import InstallationHealthUtil, {
  InstallationHealthFacts,
  InstallationHealthFinding,
} from "Common/Types/InstallationHealth/InstallationHealth";
import ObjectID from "Common/Types/ObjectID";
import {
  ProbeFleetDiagnosticsSummary,
  ProbeFleetProbeDiagnostics,
  ProbeReplicaDiagnostics,
  evaluateProbeReplicaDiagnostics,
} from "Common/Types/Probe/ProbeReplicaDiagnostics";

/*
 * THE PROBES ONEUPTIME HEALTH READS THE REPLICAS OF (#12956).
 *
 * Its findings about a probe's replicas, and the support bundle, read what
 * the replicas of at most 200 connected probes report. They read the
 * first 200 PostgreSQL returned, custom probes included and in no order,
 * so on an install with more connected custom probes than that, the
 * global probes - the ones the master admin runs and can fix - could be
 * left out, and their findings with them. Now every connected global probe
 * is read first, then the custom probes that reported last.
 */

function probeId(index: number): string {
  return `aaaaaaaa-0000-4000-8000-${index.toString().padStart(12, "0")}`;
}

function probes(from: number, count: number, prefix: string): Array<Probe> {
  return Array.from(
    { length: count },
    (_value: unknown, offset: number): Probe => {
      const each: Probe = new Probe();

      each.id = new ObjectID(probeId(from + offset));
      each.name = `${prefix} ${from + offset}`;

      return each;
    },
  );
}

const GLOBAL_PROBES: Array<string> = [probeId(1), probeId(2)];

// A replica of a probe that dropped 340 results it could not hand to OneUptime.
function droppingReplica(probe: string): ProbeReplicaDiagnostics {
  return {
    instanceId: `${probe}-0`,
    hostname: `${probe}-0`,
    reportedVersion: "18.4.0",
    reportedAt: new Date(Date.now() - 30 * 1000).toISOString(),
    uptimeSeconds: 3600,
    monitoringWorkers: 4,
    monitorFetchLimit: 10,
    invertedBatching: false,
    monitorSlotsUsed: 20,
    monitorSlotsTotal: 40,
    syntheticSlotsUsed: 0,
    syntheticSlotsTotal: 4,
    syntheticWaiterCount: 0,
    syntheticRejectedCount: 0,
    devicePollSlotsUsed: 0,
    devicePollSlotsTotal: 0,
    devicePollSaturated: false,
    monitorBatcherQueueSize: 0,
    monitorBatcherDroppedCount: 340,
    deviceBatcherQueueSize: 0,
    deviceBatcherDroppedCount: 0,
    eventLoopMaxDriftMs: 0,
    rssBytes: 0,
    heapUsedBytes: 0,
    icmpCapable: true,
    icmpError: null,
    icmpFallbackActive: false,
    playwrightReady: true,
    playwrightError: null,
    devShmFreeBytes: null,
  };
}

const EMPTY_FLEET: ProbeFleetDiagnosticsSummary = {
  probes: [],
  totalReplicaCount: 0,
  unhealthyReplicaCount: 0,
  issueCountsByKind: {},
};

let readReplicas: SpyInstance<
  typeof ProbeReplicaDiagnosticsStore.getFleetReplicaDiagnostics
>;

beforeEach(() => {
  jest.spyOn(PostgresAppInstance, "getDataSource").mockReturnValue({} as never);
  jest.spyOn(Redis, "isConnected").mockReturnValue(true);

  // 2 connected global probes, and 250 connected custom probes.
  jest.spyOn(ProbeService, "findBy").mockImplementation((async (options: {
    query: Record<string, unknown>;
    limit: number;
  }): Promise<Array<Probe>> => {
    const list: Array<Probe> =
      options.query["isGlobalProbe"] === true
        ? probes(1, 2, "Global")
        : probes(100, 250, "Custom");

    return list.slice(0, options.limit);
  }) as never);

  readReplicas = jest
    .spyOn(ProbeReplicaDiagnosticsStore, "getFleetReplicaDiagnostics")
    .mockResolvedValue(EMPTY_FLEET);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("the probes OneUptime Health reads the replicas of", () => {
  test("with 250 connected custom probes and 2 global probes, the global probes are read, first, and 198 custom probes after them", async () => {
    await readProbeFleetDiagnostics();

    expect(readReplicas).toHaveBeenCalledTimes(1);

    const asked: Array<string> = readReplicas.mock.calls[0]![0].map(
      (entry: FleetProbeDescriptor): string => {
        return entry.id.toString();
      },
    );

    expect(asked.length).toBe(200);
    expect(asked.slice(0, 2)).toEqual([probeId(1), probeId(2)]);
    expect(asked.slice(2, 4)).toEqual([probeId(100), probeId(101)]);
    expect(readReplicas.mock.calls[0]![0][0]!.name).toBe("Global 1");
  });

  test("with 250 connected custom probes and 2 global probes, the global probes' findings about their replicas still appear", async () => {
    // The store answers for the probes it is asked about: each global probe's replica dropped results.
    readReplicas.mockImplementation(
      async (
        asked: Array<FleetProbeDescriptor>,
      ): Promise<ProbeFleetDiagnosticsSummary> => {
        const fleet: Array<ProbeFleetProbeDiagnostics> = asked
          .filter((entry: FleetProbeDescriptor): boolean => {
            return GLOBAL_PROBES.includes(entry.id.toString());
          })
          .map((entry: FleetProbeDescriptor): ProbeFleetProbeDiagnostics => {
            const replicas: Array<ProbeReplicaDiagnostics> = [
              droppingReplica(entry.id.toString()),
            ];

            return {
              probeId: entry.id.toString(),
              probeName: entry.name || entry.id.toString(),
              replicas: replicas,
              evaluation: evaluateProbeReplicaDiagnostics(replicas),
            };
          });

        return {
          probes: fleet,
          totalReplicaCount: fleet.length,
          unhealthyReplicaCount: fleet.length,
          issueCountsByKind: {},
        };
      },
    );

    const findings: Array<InstallationHealthFinding> =
      InstallationHealthUtil.probeFleetFindings({
        probeFleetDiagnostics: await readProbeFleetDiagnostics(),
      } as unknown as InstallationHealthFacts);

    for (const [index, name] of [
      [1, "Global 1"],
      [2, "Global 2"],
    ] as Array<[number, string]>) {
      expect(
        findings.some((finding: InstallationHealthFinding): boolean => {
          return (
            finding.id.includes(probeId(index)) &&
            finding.values["probe"] === name
          );
        }),
      ).toBe(true);
    }
  });

  test("without Valkey, none is read", async () => {
    jest.spyOn(Redis, "isConnected").mockReturnValue(false);

    expect(await readProbeFleetDiagnostics()).toBeNull();
    expect(readReplicas).not.toHaveBeenCalled();
  });
});
