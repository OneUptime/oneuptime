import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";
import AdminHealthRouter, {
  readInstallationFleet,
} from "../../API/AdminHealth";
import MasterAdminAuthorization from "Common/Server/Middleware/MasterAdminAuthorization";
import PostgresAppInstance from "Common/Server/Infrastructure/PostgresDatabase";
import Redis from "Common/Server/Infrastructure/Redis";
import ProbeService from "Common/Server/Services/ProbeService";
import RunnerService from "Common/Server/Services/RunnerService";
import logger from "Common/Server/Utils/Logger";
import ProbeReplicaDiagnosticsStore, {
  FleetProbeDescriptor,
} from "Common/Server/Utils/Probe/ProbeReplicaDiagnosticsStore";
import GlobalRunnerHeartbeatsReader from "Common/Server/Utils/Runner/GlobalRunnerHeartbeatsReader";
import Probe, {
  ProbeConnectionStatus,
} from "Common/Models/DatabaseModels/Probe";
import Runner, {
  RunnerConnectionStatus,
} from "Common/Models/DatabaseModels/Runner";
import { InstallationFleet } from "Common/Types/InstallationHealth/InstallationFleet";
import ObjectID from "Common/Types/ObjectID";
import Version from "Common/Types/Version";
import { ProbeAutoscaler } from "Common/Types/Probe/ProbeDeployment";
import {
  ProbeFleetDiagnosticsSummary,
  ProbeReplicaDiagnostics,
  ProbeReplicaIssueKind,
  evaluateProbeReplicaDiagnostics,
} from "Common/Types/Probe/ProbeReplicaDiagnostics";

/*
 * WHAT ONEUPTIME HEALTH > FLEET IS SENT (#12966): every global probe,
 * connected or not, with what its status is read from, its release and its
 * replicas that report; every global Runner OneUptime Health hears from
 * (GlobalRunnerHeartbeatsReader), with the release Health > Versions reads.
 * Each list is read on its own: one that cannot be read is null, never
 * empty, and leaves the other listed.
 */

const FRANKFURT: string = "aaaaaaaa-0000-4000-8000-0000000000aa";
const TOKYO: string = "cccccccc-0000-4000-8000-0000000000cc";
const RUNNER: string = "bbbbbbbb-0000-4000-8000-0000000000bb";
const NOT_HEARD_FROM: string = "dddddddd-0000-4000-8000-0000000000dd";

function probe(data: {
  id: string;
  name: string;
  isConnected: boolean;
  lastAlive: Date;
  reportedVersion?: string;
  checksLateSince?: Date;
}): Probe {
  const row: Probe = new Probe();

  row.id = new ObjectID(data.id);
  row.name = data.name;
  row.connectionStatus = data.isConnected
    ? ProbeConnectionStatus.Connected
    : ProbeConnectionStatus.Disconnected;
  row.lastAlive = data.lastAlive;

  if (data.reportedVersion) {
    row.reportedVersion = data.reportedVersion;
  }

  if (data.checksLateSince) {
    row.checksLateSince = data.checksLateSince;
  }

  return row;
}

function replica(
  data: Partial<ProbeReplicaDiagnostics> & { instanceId: string },
): ProbeReplicaDiagnostics {
  return {
    hostname: `frankfurt-${data.instanceId}`,
    reportedVersion: "18.4.0",
    reportedAt: new Date(Date.now() - 30 * 1000).toISOString(),
    uptimeSeconds: 3600,
    monitoringWorkers: 4,
    monitorFetchLimit: 10,
    invertedBatching: false,
    helmDeployment: {
      valuesPath: "probes.frankfurt",
      autoscaler: ProbeAutoscaler.Keda,
      maxReplicas: 10,
    },
    monitorSlotsUsed: 20,
    monitorSlotsTotal: 40,
    syntheticSlotsUsed: 0,
    syntheticSlotsTotal: 4,
    syntheticWaiterCount: 0,
    syntheticRejectedCount: 0,
    devicePollSlotsUsed: 0,
    devicePollSlotsTotal: 0,
    devicePollSaturated: false,
    monitorBatcherQueueSize: 1,
    monitorBatcherDroppedCount: 0,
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
    ...data,
  };
}

function diagnosticsOf(
  probeId: string,
  replicas: Array<ProbeReplicaDiagnostics>,
): ProbeFleetDiagnosticsSummary {
  return {
    probes: [
      {
        probeId: probeId,
        probeName: "Frankfurt",
        replicas: replicas,
        evaluation: evaluateProbeReplicaDiagnostics(replicas),
      },
    ],
    totalReplicaCount: replicas.length,
    unhealthyReplicaCount: 0,
    issueCountsByKind: {},
  };
}

function runner(data: {
  id: string;
  name: string;
  agentVersion: string | null;
}): Runner {
  const row: Runner = new Runner();

  row.id = new ObjectID(data.id);
  row.name = data.name;

  if (data.agentVersion) {
    row.agentVersion = new Version(data.agentVersion);
  }

  row.connectionStatus = RunnerConnectionStatus.Connected;

  return row;
}

let findProbes: SpyInstance<typeof ProbeService.findBy>;
let readReplicas: SpyInstance<
  typeof ProbeReplicaDiagnosticsStore.getFleetReplicaDiagnostics
>;
let readHeartbeats: SpyInstance<typeof GlobalRunnerHeartbeatsReader.read>;
let findRunners: SpyInstance<typeof RunnerService.findBy>;

beforeEach(() => {
  jest.spyOn(logger, "error").mockImplementation((): void => {
    return undefined;
  });
  jest.spyOn(PostgresAppInstance, "getDataSource").mockReturnValue({} as never);
  jest.spyOn(Redis, "isConnected").mockReturnValue(true);

  findProbes = jest.spyOn(ProbeService, "findBy").mockResolvedValue([
    probe({
      id: TOKYO,
      name: "Tokyo",
      isConnected: false,
      lastAlive: new Date("2026-12-05T11:00:00.000Z"),
      reportedVersion: "18.4.0",
    }),
    probe({
      id: FRANKFURT,
      name: "Frankfurt",
      isConnected: true,
      lastAlive: new Date("2026-12-05T11:59:30.000Z"),
      reportedVersion: "18.3.0",
      checksLateSince: new Date("2026-12-05T11:40:00.000Z"),
    }),
  ] as never);
  readReplicas = jest
    .spyOn(ProbeReplicaDiagnosticsStore, "getFleetReplicaDiagnostics")
    .mockResolvedValue(
      diagnosticsOf(FRANKFURT, [
        replica({ instanceId: "a" }),
        replica({ instanceId: "b", monitorBatcherDroppedCount: 12 }),
        /*
         * Stopped four minutes ago: no longer one of the replicas that
         * report, though the server keeps its report for 5 minutes.
         */
        replica({
          instanceId: "c",
          reportedAt: new Date(Date.now() - 4 * 60 * 1000).toISOString(),
        }),
      ]),
    );
  readHeartbeats = jest
    .spyOn(GlobalRunnerHeartbeatsReader, "read")
    .mockResolvedValue({
      runners: [
        {
          id: RUNNER,
          name: "Runner",
          lastAlive: "2026-12-05T11:59:00.000Z",
          markedOfflineAt: null,
        },
      ],
      silentBefore: "2026-12-05T11:55:00.000Z",
    });
  findRunners = jest
    .spyOn(RunnerService, "findBy")
    .mockResolvedValue([
      runner({ id: RUNNER, name: "Runner", agentVersion: "18.4.0" }),
    ] as never);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("the fleet", () => {
  test("every global probe, connected or not, with what its status is read from, its release and its replicas that report", async () => {
    const fleet: InstallationFleet = await readInstallationFleet();

    expect(fleet.globalProbes).toEqual([
      {
        id: FRANKFURT,
        name: "Frankfurt",
        lastAlive: "2026-12-05T11:59:30.000Z",
        checksLateSince: "2026-12-05T11:40:00.000Z",
        checksLastLateAt: null,
        checksLastLateDueAt: null,
        devicePollsLateSince: null,
        devicePollsLastLateAt: null,
        devicePollsLastLateDueAt: null,
        version: "18.3.0",
        replicaCount: 2,
        unhealthyReplicaCount: 1,
        load: {
          monitorSlotsUsed: 40,
          monitorSlotsTotal: 80,
          syntheticSlotsUsed: 0,
          syntheticSlotsTotal: 8,
          devicePollSlotsUsed: 0,
          devicePollSlotsTotal: 0,
          resultsQueued: 2,
          resultsDropped: 12,
        },
        autoscaler: ProbeAutoscaler.Keda,
        maxReplicas: 10,
        // Each replica kept, with what it reported, as Health > Global Probes lists it (#12956).
        replicas: [
          expect.objectContaining({
            instanceId: "a",
            hostname: "frankfurt-a",
            version: "18.4.0",
            monitorSlotsUsed: 20,
            monitorSlotsTotal: 40,
            resultsDropped: 0,
            issues: [],
          }),
          expect.objectContaining({
            instanceId: "b",
            hostname: "frankfurt-b",
            resultsDropped: 12,
            issues: [ProbeReplicaIssueKind.BatcherDrops],
          }),
          expect.objectContaining({ instanceId: "c", issues: [] }),
        ],
      },
      {
        id: TOKYO,
        name: "Tokyo",
        lastAlive: "2026-12-05T11:00:00.000Z",
        checksLateSince: null,
        checksLastLateAt: null,
        checksLastLateDueAt: null,
        devicePollsLateSince: null,
        devicePollsLastLateAt: null,
        devicePollsLastLateDueAt: null,
        version: "18.4.0",
        replicaCount: 0,
        unhealthyReplicaCount: 0,
        load: null,
        autoscaler: null,
        maxReplicas: null,
        replicas: [],
      },
    ]);

    // Every global probe, and the replicas of the connected ones only.
    expect(
      (findProbes.mock.calls[0]![0] as { query: Record<string, unknown> })
        .query,
    ).toEqual({ isGlobalProbe: true });
    expect(
      readReplicas.mock.calls[0]![0].map(
        (entry: FleetProbeDescriptor): string => {
          return entry.id.toString();
        },
      ),
    ).toEqual([FRANKFURT]);
  });

  test("every global Runner OneUptime Health hears from, with the release Health > Versions reads", async () => {
    findRunners.mockResolvedValue([
      runner({ id: RUNNER, name: "Runner", agentVersion: "18.4.0" }),
      runner({ id: NOT_HEARD_FROM, name: "Other", agentVersion: "18.1.0" }),
    ] as never);

    const fleet: InstallationFleet = await readInstallationFleet();

    expect(fleet.globalRunners).toEqual([
      {
        id: RUNNER,
        name: "Runner",
        lastAlive: "2026-12-05T11:59:00.000Z",
        version: "18.4.0",
      },
    ]);
  });

  test("with Runbooks and Code switched off, lists no global Runner, as OneUptime Health says none is missed", async () => {
    readHeartbeats.mockResolvedValue({
      runners: [],
      silentBefore: "2026-12-05T11:55:00.000Z",
    });

    expect((await readInstallationFleet()).globalRunners).toEqual([]);
  });

  test("says how the server was installed and the release it runs, for how to update a part", async () => {
    const fleet: InstallationFleet = await readInstallationFleet();

    expect(typeof fleet.installKind).toBe("string");
    expect(typeof fleet.serverVersion).toBe("string");
    expect(Number.isNaN(Date.parse(fleet.checkedAt))).toBe(false);
  });
});

describe("what cannot be read", () => {
  test("without PostgreSQL, neither list is read, and both are null rather than empty", async () => {
    jest.spyOn(PostgresAppInstance, "getDataSource").mockReturnValue(null);

    const fleet: InstallationFleet = await readInstallationFleet();

    expect(fleet.globalProbes).toBeNull();
    expect(fleet.globalRunners).toBeNull();
    expect(findProbes).not.toHaveBeenCalled();
    expect(readHeartbeats).not.toHaveBeenCalled();
  });

  test("without Valkey, the global probes are listed without their replicas", async () => {
    jest.spyOn(Redis, "isConnected").mockReturnValue(false);

    const fleet: InstallationFleet = await readInstallationFleet();

    expect(readReplicas).not.toHaveBeenCalled();
    expect(fleet.globalProbes![0]).toMatchObject({
      id: FRANKFURT,
      replicaCount: 0,
      load: null,
    });
  });

  test("replicas that cannot be read leave the global probes listed", async () => {
    readReplicas.mockRejectedValue(new Error("Valkey timed out"));

    const fleet: InstallationFleet = await readInstallationFleet();

    expect(fleet.globalProbes).toHaveLength(2);
    expect(fleet.globalProbes![0]).toMatchObject({ replicaCount: 0 });
  });

  test("global probes that cannot be read leave the global Runners listed, and the other way round", async () => {
    findProbes.mockRejectedValue(new Error("PostgreSQL timed out"));

    let fleet: InstallationFleet = await readInstallationFleet();

    expect(fleet.globalProbes).toBeNull();
    expect(fleet.globalRunners).toHaveLength(1);

    findProbes.mockResolvedValue([] as never);
    readHeartbeats.mockRejectedValue(new Error("PostgreSQL timed out"));

    fleet = await readInstallationFleet();

    expect(fleet.globalProbes).toEqual([]);
    expect(fleet.globalRunners).toBeNull();
  });

  test("a Runner's release that cannot be read leaves it listed, with no release", async () => {
    findRunners.mockRejectedValue(new Error("PostgreSQL timed out"));

    expect((await readInstallationFleet()).globalRunners).toEqual([
      {
        id: RUNNER,
        name: "Runner",
        lastAlive: "2026-12-05T11:59:00.000Z",
        version: null,
      },
    ]);
  });
});

describe("the route", () => {
  interface RouteLayer {
    route?: {
      path: string;
      methods: Record<string, boolean>;
      stack: Array<{ handle: unknown }>;
    };
  }

  const handlersOf: (path: string) => Array<unknown> = (
    path: string,
  ): Array<unknown> => {
    const layer: RouteLayer | undefined = (
      AdminHealthRouter as unknown as { stack: Array<RouteLayer> }
    ).stack.find((candidate: RouteLayer): boolean => {
      return (
        candidate.route?.path === path &&
        Boolean(candidate.route?.methods["get"])
      );
    });

    return (layer?.route?.stack || []).map(
      (entry: { handle: unknown }): unknown => {
        return entry.handle;
      },
    );
  };

  test("GET /fleet takes a master admin's session, as /versions does, then answers", () => {
    expect(handlersOf("/fleet")).toHaveLength(2);
    expect(handlersOf("/fleet")[0]).toBe(
      MasterAdminAuthorization.isAuthorizedMasterAdminMiddleware,
    );
    expect(handlersOf("/fleet")[0]).toBe(handlersOf("/versions")[0]);
  });
});
