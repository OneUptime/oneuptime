import {
  afterAll,
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { Mock, SpyInstance } from "jest-mock";
import { createServer, Server } from "http";
import { AddressInfo } from "net";
import AdminHealthRouter, {
  DEFAULT_INSTALLATION_HEALTH_READERS,
  getInstallationHealthFacts,
  getPendingMigrationFailure,
  getRedactedConfigWarnings,
  InstallationHealthClickhouseHealthAnswering,
  InstallationHealthReaders,
  readGlobalProbesBehind,
} from "../../API/AdminHealth";
import {
  INSTALLATION_HEALTH_PING_DEADLINE_IN_MS,
  INSTALLATION_HEALTH_READ_DEADLINE_IN_MS,
} from "../../API/AdminHealthReads";
import { ClickhouseAppInstance } from "Common/Server/Infrastructure/ClickhouseDatabase";
import PostgresAppInstance from "Common/Server/Infrastructure/PostgresDatabase";
import Queue from "Common/Server/Infrastructure/Queue";
import Redis from "Common/Server/Infrastructure/Redis";
import ClusterKeyAuthorization, {
  CLUSTER_KEY_IN_URL_MESSAGE,
  CLUSTER_KEY_NOT_FOUND_MESSAGE,
  INVALID_CLUSTER_KEY_MESSAGE,
  SHIPPED_CLUSTER_KEY_MESSAGE,
} from "Common/Server/Middleware/ClusterKeyAuthorization";
import MasterAdminAuthorization from "Common/Server/Middleware/MasterAdminAuthorization";
import ProjectMiddleware from "Common/Server/Middleware/ProjectAuthorization";
import UserMiddleware, {
  RequestSession,
} from "Common/Server/Middleware/UserAuthorization";
import CustomDomainServerReadiness from "Common/Server/Utils/CustomDomain/CustomDomainServerReadiness";
import {
  createExpressApp,
  ExpressApplication,
  ExpressJson,
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "Common/Server/Utils/Express";
import logger from "Common/Server/Utils/Logger";
import Exception from "Common/Types/Exception/Exception";
import InstallationHealthUtil, {
  InstallationHealthAnswer,
  InstallationHealthCheck,
  InstallationHealthFacts,
  InstallationHealthFinding,
  InstallationHealthFindingId,
  InstallationHealthLevel,
  InstallationHealthProbeBehind,
  InstallationHealthUnchecked,
  InstallationHealthUncheckedReason,
} from "Common/Types/InstallationHealth/InstallationHealth";
import ProbeService from "Common/Server/Services/ProbeService";
import ProbeDevicePollCapacityReader from "Common/Server/Utils/Probe/ProbeDevicePollCapacityReader";
import {
  ProbeDevicePollCapacity,
  ProbeDevicePollCapacityVerdict,
} from "Common/Types/Probe/ProbeDevicePollCapacity";
import Probe, {
  ProbeConnectionStatus,
} from "Common/Models/DatabaseModels/Probe";
import { JSONArray, JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import { ProbeBehindWork } from "Common/Types/Probe/ProbeBehind";
import { ProbeWorkRefusals } from "Common/Types/Probe/ProbeWorkRefusals";
import {
  ServerProductsPreset,
  getOffByPreset,
} from "Common/Types/Product/ServerProducts";
import {
  ServerProductsAnswer,
  ServerProductsSource,
} from "Common/Types/Product/ServerProductsAnswer";
import {
  ServerInstallKind,
  ServerSetupChecklistAnswer,
} from "Common/Types/ServerSetup/ServerSetupChecklist";
import {
  INSTALLATION_HEALTH_NO_QUEUE_WORKERS_FIX,
  InstallationHealthOwnChecks,
  InstallationHealthQueueWorkers,
} from "Common/Types/InstallationHealth/QueueWorkersHealth";

/*
 * /api/admin/health/doctor (#6826): what is wrong with this installation,
 * for the Admin Dashboard's OneUptime Health overview, `npm run doctor` and
 * diagnose.sh.
 *
 *   - Every edition: it is a Community route (AdminHealthEditionGates).
 *   - GET is the Admin Dashboard's: a master admin's session, or the master
 *     API key. A cluster key does not stand in for either.
 *   - POST is the doctor's and diagnose.sh's: the cluster key, which a
 *     Docker Compose host's config.env and the app pod hold, through
 *     ClusterKeyAuthorization's one check, as every route that takes the
 *     key (Common's ClusterKeyGuard). A master admin's session or the master
 *     API key does not stand in for it.
 *   - Only the POST's answer carries a proof to ask HOST for.
 *   - Each fact is read on its own: one datastore down neither hides the
 *     others nor fails the answer, and what needs PostgreSQL is not asked
 *     while it does not answer.
 *
 * It was one GET that took all three, until the rule of #5014 caught it: a
 * route that takes the cluster key is a POST, handed the check by its
 * router, and nothing else reads the key.
 */

type RouteLayer = {
  route?: {
    path: string;
    methods: Record<string, boolean>;
    stack: Array<{ handle: unknown }>;
  };
};

const MASTER_API_KEY: string = ObjectID.generate().toString();

const EMPTY_CHECKLIST: ServerSetupChecklistAnswer = {
  checks: [],
  openRequired: [],
  isHiddenForReader: false,
};

const readers: (
  overrides?: Partial<InstallationHealthReaders>,
) => InstallationHealthReaders = (
  overrides: Partial<InstallationHealthReaders> = {},
): InstallationHealthReaders => {
  return {
    isPostgresConnected: async (): Promise<boolean> => {
      return true;
    },
    isClickhouseConnected: async (): Promise<boolean> => {
      return true;
    },
    isValkeyConnected: async (): Promise<boolean> => {
      return true;
    },
    migrations: async (): Promise<JSONObject> => {
      return {
        postgres: { connected: true, totalPending: 0, pendingMigrations: [] },
        dataMigrations: {
          connected: true,
          totalPending: 0,
          pendingMigrations: [],
        },
      };
    },
    clickhouseDisks: async (): Promise<
      InstallationHealthFacts["clickhouseDisks"]
    > => {
      return [{ name: "ch default", freeInBytes: 80, totalInBytes: 100 }];
    },
    queues: async (): Promise<JSONArray> => {
      return [
        { name: "Worker", waiting: 2, failed: 100 },
        { name: "Telemetry", waiting: 0 },
      ];
    },
    latestVersion: async (): Promise<string | null> => {
      return null;
    },
    serverSetup: async (): Promise<ServerSetupChecklistAnswer> => {
      return EMPTY_CHECKLIST;
    },
    serverProducts: async (): Promise<ServerProductsAnswer> => {
      return MONITORING_ONLY;
    },
    globalProbesBehind: async (): Promise<
      Array<InstallationHealthProbeBehind>
    > => {
      return [];
    },
    probeWorkRefusals: async (): Promise<ProbeWorkRefusals | null> => {
      return { replicas: [], replicasReporting: 2 };
    },
    ...overrides,
  };
};

// The ids of what OneUptime Health finds in these facts, worst first.
const findingIdsOf: (facts: InstallationHealthFacts) => Array<string> = (
  facts: InstallationHealthFacts,
): Array<string> => {
  return InstallationHealthUtil.evaluate(facts).map(
    (finding: InstallationHealthFinding): string => {
      return finding.id;
    },
  );
};

// A server an admin set to Monitoring and status pages on Settings > Products (#7481).
const MONITORING_ONLY: ServerProductsAnswer = {
  off: {},
  switchedOff: getOffByPreset(ServerProductsPreset.MonitoringAndStatusPages),
  preset: ServerProductsPreset.MonitoringAndStatusPages,
  source: ServerProductsSource.Saved,
  startingValue: "",
  startingValueUnknownNames: [],
  isTelemetryIngestionStopped: false,
  shouldSuggestStoppingIngestion: false,
  changedAt: "2026-11-10T09:30:00.000Z",
};

describe("the facts", () => {
  beforeEach(() => {
    jest.spyOn(logger, "error").mockImplementation((): void => {
      return undefined;
    });
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("a healthy server: every fact read, and nothing to say", async () => {
    const facts: InstallationHealthFacts =
      await getInstallationHealthFacts(readers());

    expect(facts.isPostgresConnected).toBe(true);
    expect(facts.migrations).toEqual({ pending: 0, failure: null });
    // Whether a server works them, not read here, is unknown: never none (#12927).
    expect(facts.queues).toEqual([
      { name: "Worker", waiting: 2, workers: null, overdue: null },
      { name: "Telemetry", waiting: 0, workers: null, overdue: null },
    ]);
    expect(facts.serverSetup).toEqual(EMPTY_CHECKLIST);
    expect(facts.serverProducts).toEqual(MONITORING_ONLY);
    expect(InstallationHealthUtil.evaluate(facts)).toEqual([]);
  });

  /*
   * #12836: the app reads TELEMETRY_WAIT_FOR_ASYNC_INSERT from its
   * environment, which Docker Compose fills from config.env and Helm from
   * telemetryWaitForAsyncInsert (oneuptime.env.common): one reader for both,
   * reading it as the inserts do.
   */
  const TELEMETRY_ACKS: Array<[string | undefined, boolean]> = [
    ["false", true],
    ["0", true],
    [" FALSE ", true],
    ["true", false],
    ["", false],
    [undefined, false],
  ];

  test.each(TELEMETRY_ACKS)(
    "TELEMETRY_WAIT_FOR_ASYNC_INSERT=%p: OneUptime Health warns that writes are acknowledged before ClickHouse stores them: %p",
    async (value: string | undefined, isWarned: boolean) => {
      const before: string | undefined =
        process.env["TELEMETRY_WAIT_FOR_ASYNC_INSERT"];

      try {
        if (value === undefined) {
          delete process.env["TELEMETRY_WAIT_FOR_ASYNC_INSERT"];
        } else {
          process.env["TELEMETRY_WAIT_FOR_ASYNC_INSERT"] = value;
        }

        // The reader OneUptime Health runs with.
        const runtimeConfig: NonNullable<
          InstallationHealthReaders["runtimeConfig"]
        > = DEFAULT_INSTALLATION_HEALTH_READERS.runtimeConfig!;
        const facts: InstallationHealthFacts = await getInstallationHealthFacts(
          readers({ runtimeConfig }),
        );
        const ids: Array<string> = InstallationHealthUtil.evaluate(facts).map(
          (finding: InstallationHealthFinding): string => {
            return finding.id;
          },
        );

        expect(facts.runtimeConfig?.isTelemetryFireAndForget).toBe(isWarned);
        expect(
          ids.includes(InstallationHealthFindingId.TelemetryFireAndForget),
        ).toBe(isWarned);
      } finally {
        if (before === undefined) {
          delete process.env["TELEMETRY_WAIT_FOR_ASYNC_INSERT"];
        } else {
          process.env["TELEMETRY_WAIT_FOR_ASYNC_INSERT"] = before;
        }
      }
    },
  );

  /*
   * #12927: with no consumer, a scheduled-job queue shows nothing waiting
   * while nothing runs: each queue's workers say it instead, with the fix
   * for how the server was installed, and OneUptime's own checks that have
   * not run for 15 minutes.
   */
  test("a queue no server works, and OneUptime's own checks not run, are things to fix, the fix for the install", async () => {
    const facts: InstallationHealthFacts = await getInstallationHealthFacts(
      readers({
        queues: async (): Promise<JSONArray> => {
          return [
            { name: "WorkerCritical", waiting: 0, workers: 0, overdue: 12 },
            { name: "Telemetry", waiting: 0, workers: 3, overdue: 0 },
          ];
        },
        queueWorkers: (): InstallationHealthQueueWorkers => {
          return {
            installKind: ServerInstallKind.DockerCompose,
            queuesWorkedHere: [],
            workerDeployment: null,
            hasTelemetryWriters: false,
          };
        },
        ownChecks: async (): Promise<InstallationHealthOwnChecks | null> => {
          return {
            alertsLateSince: "2026-11-18T09:40:00.000Z",
            capacityLateSince: null,
          };
        },
      }),
    );

    expect(facts.queues).toEqual([
      { name: "WorkerCritical", waiting: 0, workers: 0, overdue: 12 },
      { name: "Telemetry", waiting: 0, workers: 3, overdue: 0 },
    ]);

    const findings: Array<InstallationHealthFinding> =
      InstallationHealthUtil.evaluate(facts);

    expect(
      findings.map(
        (
          finding: InstallationHealthFinding,
        ): [string, string, string | null] => {
          return [finding.id, finding.level, finding.fix];
        },
      ),
    ).toEqual([
      [
        InstallationHealthFindingId.NoQueueWorkers,
        InstallationHealthLevel.Fix,
        INSTALLATION_HEALTH_NO_QUEUE_WORKERS_FIX.dockerCompose,
      ],
      [
        InstallationHealthFindingId.OwnChecksNotRunning,
        InstallationHealthLevel.Fix,
        expect.any(String) as unknown as string,
      ],
    ]);
  });

  test("who works the queues, unread, leaves the answer as it was; OneUptime's own checks, unread, are named as not checked (#12759)", async () => {
    const facts: InstallationHealthFacts = await getInstallationHealthFacts(
      readers({
        queueWorkers: (): InstallationHealthQueueWorkers => {
          throw new Error("not a Kubernetes pod");
        },
        ownChecks: async (): Promise<InstallationHealthOwnChecks | null> => {
          throw new Error("ETIMEDOUT");
        },
      }),
    );

    expect(facts.queueWorkers).toBe(null);
    expect(facts.ownChecks).toBe(null);
    // Never read as all right (#12759): named, with why.
    expect(facts.unchecked).toContainEqual({
      check: InstallationHealthCheck.OwnChecks,
      reason: InstallationHealthUncheckedReason.Failed,
      error: "ETIMEDOUT",
    });
    expect(findingIdsOf(facts)).toEqual(["unchecked-own-checks"]);

    // With Valkey down, its runs are not asked for.
    const ownChecks: Mock<() => Promise<InstallationHealthOwnChecks | null>> =
      jest.fn(async (): Promise<InstallationHealthOwnChecks | null> => {
        return { alertsLateSince: null, capacityLateSince: null };
      });

    const withoutValkey: InstallationHealthFacts =
      await getInstallationHealthFacts(
        readers({
          isValkeyConnected: async (): Promise<boolean> => {
            return false;
          },
          ownChecks: ownChecks,
        }),
      );

    expect(ownChecks).not.toHaveBeenCalled();
    expect(withoutValkey.ownChecks).toBe(null);
    expect(withoutValkey.unchecked).toContainEqual({
      check: InstallationHealthCheck.OwnChecks,
      reason: InstallationHealthUncheckedReason.DatastoreDown,
      datastore: InstallationHealthCheck.Valkey,
    });
  });

  test("the products switched off on the server are read, and are no finding: a choice is not a fault (#7481)", async () => {
    const facts: InstallationHealthFacts =
      await getInstallationHealthFacts(readers());

    expect(InstallationHealthUtil.evaluate(facts)).toEqual([]);
    expect(
      InstallationHealthUtil.getAnswer({
        facts: facts,
        addressProof: null,
        checkedAt: "2026-11-18T10:00:00.000Z",
      }).products,
    ).toEqual(
      expect.objectContaining({
        onCount: 5,
        preset: ServerProductsPreset.MonitoringAndStatusPages,
        presetTitle: "Monitoring and status pages",
        source: ServerProductsSource.Saved,
      }),
    );
  });

  test("the products a reader could not read are none: the answer still comes, without them", async () => {
    const facts: InstallationHealthFacts = await getInstallationHealthFacts(
      readers({
        serverProducts: async (): Promise<ServerProductsAnswer> => {
          throw new Error("relation does not exist");
        },
      }),
    );

    expect(facts.serverProducts).toBe(null);
    expect(facts.serverSetup).toEqual(EMPTY_CHECKLIST);
    expect(logger.error).toHaveBeenCalled();
  });

  test("a global probe that is behind is a finding to look at, with when it fell behind and where to fix it (#9488)", async () => {
    const facts: InstallationHealthFacts = await getInstallationHealthFacts(
      readers({
        globalProbesBehind: async (): Promise<
          Array<InstallationHealthProbeBehind>
        > => {
          return [
            {
              id: "11111111-1111-4111-8111-111111111111",
              name: "Probe-1",
              since: "2026-11-18T09:12:00.000Z",
            },
          ];
        },
      }),
    );

    expect(facts.globalProbesBehind).toHaveLength(1);

    const findings: Array<{
      id: string;
      level: InstallationHealthLevel;
      sentence: string;
      adminPath: string | null;
    }> = InstallationHealthUtil.evaluate(facts);

    expect(findings).toHaveLength(1);
    expect(findings[0]!.id).toBe(
      `${InstallationHealthFindingId.GlobalProbeBehind}-11111111-1111-4111-8111-111111111111`,
    );
    expect(findings[0]!.level).toBe(InstallationHealthLevel.Warn);
    expect(findings[0]!.sentence).toBe(
      "Probe-1 is behind: since 2026-11-18 09:12 UTC, its monitors have waited more than a minute past their check time, so they are checked less often than set.",
    );
    expect(findings[0]!.adminPath).toBe("/admin/health/probes");
  });

  test("whether the global probes are behind is read only while PostgreSQL answers, and a failed read is named as not checked (#12759)", async () => {
    let asked: boolean = false;
    const down: InstallationHealthFacts = await getInstallationHealthFacts(
      readers({
        isPostgresConnected: async (): Promise<boolean> => {
          return false;
        },
        globalProbesBehind: async (): Promise<
          Array<InstallationHealthProbeBehind>
        > => {
          asked = true;
          return [];
        },
      }),
    );

    expect(asked).toBe(false);
    expect(down.globalProbesBehind).toBe(null);
    expect(down.unchecked).toContainEqual({
      check: InstallationHealthCheck.GlobalProbes,
      reason: InstallationHealthUncheckedReason.DatastoreDown,
      datastore: InstallationHealthCheck.Postgres,
    });

    const failed: InstallationHealthFacts = await getInstallationHealthFacts(
      readers({
        globalProbesBehind: async (): Promise<
          Array<InstallationHealthProbeBehind>
        > => {
          throw new Error("column does not exist");
        },
      }),
    );

    expect(failed.globalProbesBehind).toBe(null);
    expect(findingIdsOf(failed)).toEqual(["unchecked-global-probes"]);
    expect(InstallationHealthUtil.evaluate(failed)[0]!.sentence).toBe(
      "Could not be checked: column does not exist",
    );
    expect(logger.error).toHaveBeenCalled();
  });

  test("the global probes behind are the connected ones whose late checks span a minute, since the first", async () => {
    const behind: Probe = new Probe();
    behind.id = new ObjectID("22222222-2222-4222-8222-222222222222");
    behind.name = "Probe-1";
    behind.checksLateSince = new Date("2026-11-18T09:00:00.000Z");
    behind.checksLastLateAt = new Date("2026-11-18T09:03:00.000Z");

    // One late reading only: a restart, not yet behind.
    const once: Probe = new Probe();
    once.id = ObjectID.generate();
    once.name = "Probe-2";
    once.checksLateSince = new Date("2026-11-18T09:03:00.000Z");
    once.checksLastLateAt = new Date("2026-11-18T09:03:00.000Z");

    // eslint-disable-next-line @typescript-eslint/typedef
    const findBy = jest
      .spyOn(ProbeService, "findBy")
      .mockResolvedValue([behind, once] as never);

    expect(await readGlobalProbesBehind()).toEqual([
      {
        id: "22222222-2222-4222-8222-222222222222",
        name: "Probe-1",
        since: "2026-11-18T09:00:00.000Z",
        work: ProbeBehindWork.MonitorChecks,
      },
    ]);

    const query: Record<string, unknown> = (
      findBy.mock.calls[0]![0] as unknown as { query: Record<string, unknown> }
    ).query;

    expect(query["isGlobalProbe"]).toBe(true);
    expect(query["connectionStatus"]).toBe(ProbeConnectionStatus.Connected);
    expect(Object.keys(query).sort()).toEqual(
      ["connectionStatus", "isGlobalProbe"].sort(),
    );

    // Both kinds of work are read, so a probe behind on either is found.
    const select: Record<string, unknown> = (
      findBy.mock.calls[0]![0] as unknown as {
        select: Record<string, unknown>;
      }
    ).select;
    for (const column of [
      "checksLateSince",
      "checksLastLateAt",
      "devicePollsLateSince",
      "devicePollsLastLateAt",
    ]) {
      expect(select[column]).toBe(true);
    }
  });

  test("a global probe behind on its network devices is found too, and one behind on both is found for each (#9499)", async () => {
    const devices: Probe = new Probe();
    devices.id = new ObjectID("33333333-3333-4333-8333-333333333333");
    devices.name = "Probe-3";
    devices.devicePollsLateSince = new Date("2026-11-18T09:01:00.000Z");
    devices.devicePollsLastLateAt = new Date("2026-11-18T09:04:00.000Z");

    const both: Probe = new Probe();
    both.id = new ObjectID("44444444-4444-4444-8444-444444444444");
    both.name = "Probe-4";
    both.checksLateSince = new Date("2026-11-18T09:02:00.000Z");
    both.checksLastLateAt = new Date("2026-11-18T09:05:00.000Z");
    both.devicePollsLateSince = new Date("2026-11-18T08:59:00.000Z");
    both.devicePollsLastLateAt = new Date("2026-11-18T09:05:00.000Z");

    jest
      .spyOn(ProbeService, "findBy")
      .mockResolvedValue([devices, both] as never);

    const behind: Array<InstallationHealthProbeBehind> =
      await readGlobalProbesBehind();

    expect(behind).toEqual([
      {
        id: "33333333-3333-4333-8333-333333333333",
        name: "Probe-3",
        since: "2026-11-18T09:01:00.000Z",
        work: ProbeBehindWork.DevicePolls,
      },
      {
        id: "44444444-4444-4444-8444-444444444444",
        name: "Probe-4",
        since: "2026-11-18T09:02:00.000Z",
        work: ProbeBehindWork.MonitorChecks,
      },
      {
        id: "44444444-4444-4444-8444-444444444444",
        name: "Probe-4",
        since: "2026-11-18T08:59:00.000Z",
        work: ProbeBehindWork.DevicePolls,
      },
    ]);

    // Each is a finding of its own, with its own fix, the longest first.
    const findings: Array<string> = InstallationHealthUtil.probeFindings({
      globalProbesBehind: behind,
    } as InstallationHealthFacts).map((finding: { id: string }): string => {
      return finding.id;
    });

    expect(findings).toEqual([
      `${InstallationHealthFindingId.GlobalProbeDevicesBehind}-44444444-4444-4444-8444-444444444444`,
      `${InstallationHealthFindingId.GlobalProbeDevicesBehind}-33333333-3333-4333-8333-333333333333`,
      `${InstallationHealthFindingId.GlobalProbeBehind}-44444444-4444-4444-8444-444444444444`,
    ]);
  });

  test("a global probe behind on its network devices comes with what it needs to keep up, so its finding says what to set (#11880)", async () => {
    const devices: Probe = new Probe();
    devices.id = new ObjectID("55555555-5555-4555-8555-555555555555");
    devices.name = "Probe-5";
    devices.connectionStatus = ProbeConnectionStatus.Connected;
    devices.devicePollsLateSince = new Date("2026-11-18T09:01:00.000Z");
    devices.devicePollsLastLateAt = new Date("2026-11-18T09:04:00.000Z");

    jest.spyOn(ProbeService, "findBy").mockResolvedValue([devices] as never);

    const capacity: ProbeDevicePollCapacity = {
      verdict: ProbeDevicePollCapacityVerdict.NeedsMore,
      deviceCount: 6000,
      pollsDuePerMinute: 1200,
      pollsPerMinute: 6000 / 31,
      suggestedCopies: 5,
      suggestedPollsAtOnceEach: 195,
    };
    // eslint-disable-next-line @typescript-eslint/typedef
    const read = jest
      .spyOn(ProbeDevicePollCapacityReader, "read")
      .mockResolvedValue(capacity);

    const behind: Array<InstallationHealthProbeBehind> =
      await readGlobalProbesBehind();

    expect(behind).toEqual([
      {
        id: "55555555-5555-4555-8555-555555555555",
        name: "Probe-5",
        since: "2026-11-18T09:01:00.000Z",
        work: ProbeBehindWork.DevicePolls,
        capacity: capacity,
      },
    ]);
    expect(read).toHaveBeenCalledTimes(1);
    expect(read.mock.calls[0]![0].probe).toBe(devices);

    const finding: InstallationHealthFinding =
      InstallationHealthUtil.probeFindings({
        globalProbesBehind: behind,
      } as InstallationHealthFacts)[0]!;

    expect(finding.fixSentence).toContain(
      "set the probe's replicaCount to 5 and its networkDevicePollConcurrency to 195 in the Helm values",
    );
  });

  test("App replicas that refuse the probes their work are a finding to fix, naming them, and a behind global probe is then not told to be resized (#11322, #11323)", async () => {
    const facts: InstallationHealthFacts = await getInstallationHealthFacts(
      readers({
        globalProbesBehind: async (): Promise<
          Array<InstallationHealthProbeBehind>
        > => {
          return [
            {
              id: "11111111-1111-4111-8111-111111111111",
              name: "Probe-1",
              since: "2026-11-27T04:10:00.000Z",
              work: ProbeBehindWork.MonitorChecks,
              behindByMs: 11 * 60 * 60 * 1000 + 50 * 60 * 1000,
            },
          ];
        },
        probeWorkRefusals: async (): Promise<ProbeWorkRefusals | null> => {
          return {
            replicas: [
              {
                replica: "oneuptime-app-7f9c5d8b4-x2kqp:1",
                since: "2026-11-27T04:09:46.000Z",
                lastRefusingAt: "2026-11-27T16:00:00.000Z",
                isRefusingNow: true,
                asked: 90000,
                refused: 89990,
                probes: 57,
              },
            ],
            replicasReporting: 2,
          };
        },
      }),
    );

    const findings: Array<{
      id: string;
      level: InstallationHealthLevel;
      sentence: string;
      fixSentence: string | null;
    }> = InstallationHealthUtil.evaluate(facts);

    expect(
      findings.map((finding: { id: string; sentence: string }): string => {
        return `${finding.id}: ${finding.sentence}`;
      }),
    ).toEqual([
      "probe-work-refused: Since 2026-11-27 04:09 UTC, most of the probes' requests for work have been answered busy by oneuptime-app-7f9c5d8b4-x2kqp:1, which refused 57 probes their work: their monitors are checked late, or not at all.",
      `${InstallationHealthFindingId.GlobalProbeBehind}-11111111-1111-4111-8111-111111111111: Probe-1 is behind by 11 hours: since 2026-11-27 04:10 UTC, its monitors have waited more than a minute past their check time, so they are checked less often than set.`,
    ]);
    expect(findings[0]!.level).toBe(InstallationHealthLevel.Fix);
    expect(findings[1]!.fixSentence).toBe(
      "Nothing on the probe needs to change: the App replicas are not handing it its work (see Probe scheduling above), and it catches up once they do.",
    );
  });

  test("whether the App replicas hand out the probes' work is read only while Valkey answers, and a failed read is named as not checked (#12759)", async () => {
    let asked: boolean = false;
    const down: InstallationHealthFacts = await getInstallationHealthFacts(
      readers({
        isValkeyConnected: async (): Promise<boolean> => {
          return false;
        },
        probeWorkRefusals: async (): Promise<ProbeWorkRefusals | null> => {
          asked = true;
          return { replicas: [], replicasReporting: 1 };
        },
      }),
    );

    expect(asked).toBe(false);
    expect(down.probeWorkRefusals).toBe(null);
    expect(down.unchecked).toContainEqual({
      check: InstallationHealthCheck.GlobalProbes,
      reason: InstallationHealthUncheckedReason.DatastoreDown,
      datastore: InstallationHealthCheck.Valkey,
    });

    const failed: InstallationHealthFacts = await getInstallationHealthFacts(
      readers({
        probeWorkRefusals: async (): Promise<ProbeWorkRefusals | null> => {
          throw new Error("Valkey is unreachable");
        },
      }),
    );

    expect(failed.probeWorkRefusals).toBe(null);
    expect(logger.error).toHaveBeenCalled();
    expect(findingIdsOf(failed)).toEqual(["unchecked-global-probes"]);
    expect(InstallationHealthUtil.evaluate(failed)[0]!.sentence).toBe(
      "Could not be checked: Valkey is unreachable",
    );

    const healthy: InstallationHealthFacts =
      await getInstallationHealthFacts(readers());

    expect(healthy.probeWorkRefusals).toEqual({
      replicas: [],
      replicasReporting: 2,
    });
  });

  test("PostgreSQL down: what needs it is not asked, and the rest still is", async () => {
    const asked: Array<string> = [];
    const facts: InstallationHealthFacts = await getInstallationHealthFacts(
      readers({
        isPostgresConnected: async (): Promise<boolean> => {
          return false;
        },
        migrations: async (): Promise<JSONObject> => {
          asked.push("migrations");
          return {};
        },
        serverSetup: async (): Promise<ServerSetupChecklistAnswer> => {
          asked.push("serverSetup");
          return EMPTY_CHECKLIST;
        },
        latestVersion: async (): Promise<string | null> => {
          asked.push("latestVersion");
          return null;
        },
        serverProducts: async (): Promise<ServerProductsAnswer> => {
          asked.push("serverProducts");
          return MONITORING_ONLY;
        },
      }),
    );

    expect(asked).toEqual([]);
    expect(facts.migrations).toBe(null);
    expect(facts.serverSetup).toBe(null);
    expect(facts.serverProducts).toBe(null);
    expect(facts.clickhouseDisks).toHaveLength(1);
    expect(
      InstallationHealthUtil.evaluate(facts).map(
        (finding: { id: string }): string => {
          return finding.id;
        },
      ),
    ).toEqual([InstallationHealthFindingId.Postgres]);
  });

  test("a reader that throws answers as down, and the answer still comes", async () => {
    const facts: InstallationHealthFacts = await getInstallationHealthFacts(
      readers({
        isValkeyConnected: async (): Promise<boolean> => {
          throw new Error("ECONNREFUSED");
        },
        serverSetup: async (): Promise<ServerSetupChecklistAnswer> => {
          throw new Error("relation does not exist");
        },
      }),
    );

    expect(facts.isValkeyConnected).toBe(false);
    expect(facts.queues).toEqual([]);
    expect(facts.serverSetup).toBe(null);
    expect(logger.error).toHaveBeenCalled();
  });

  test("pending migrations of both runners are counted, and a failure of one still pending is named", async () => {
    const facts: InstallationHealthFacts = await getInstallationHealthFacts(
      readers({
        migrations: async (): Promise<JSONObject> => {
          return {
            postgres: {
              connected: true,
              totalPending: 1,
              pendingMigrations: ["AddThing1809110968240"],
              recentFailures: [
                {
                  migrationName: "AddThing1809110968240",
                  errorMessage: "column already exists",
                  attemptedAt: "2026-11-10T09:30:00.000Z",
                },
              ],
            },
            dataMigrations: {
              connected: true,
              totalPending: 2,
              pendingMigrations: ["A", "B"],
            },
          };
        },
      }),
    );

    expect(facts.migrations).toEqual({
      pending: 3,
      failure: {
        name: "AddThing1809110968240",
        reason: "column already exists",
        at: "2026-11-10T09:30:00.000Z",
      },
    });
  });

  test("a failure of a migration that has since run is not named", () => {
    expect(
      getPendingMigrationFailure({
        pendingMigrations: ["Later"],
        recentFailures: [
          { migrationName: "Earlier", errorMessage: "x" },
          { migrationName: "Later", errorMessage: "" },
        ],
      }),
    ).toEqual({ name: "Later", reason: "no error was recorded", at: null });
    expect(
      getPendingMigrationFailure({
        pendingMigrations: [],
        recentFailures: [{ migrationName: "Earlier", errorMessage: "x" }],
      }),
    ).toBe(null);
    expect(getPendingMigrationFailure(undefined)).toBe(null);
  });

  test("a newer release is an update; a reader that could not tell is not", async () => {
    const newer: InstallationHealthFacts = await getInstallationHealthFacts(
      readers({
        latestVersion: async (): Promise<string | null> => {
          return "999.0.0";
        },
      }),
    );

    expect(newer.version.latest).toBe("999.0.0");
    expect(newer.version.isUpdateAvailable).toBe(
      newer.version.current !== "unknown",
    );

    const unknown: InstallationHealthFacts =
      await getInstallationHealthFacts(readers());

    expect(unknown.version.isUpdateAvailable).toBe(false);
  });
});

/*
 * #12759: a reader that fails answers its fallback, which says nothing. So
 * its check is named as one that could not run, with the first line of
 * why, and left out of what was looked at: no reader says everything looks
 * right while one is.
 */
describe("the checks that could not run", () => {
  beforeEach(() => {
    jest.spyOn(logger, "error").mockImplementation((): void => {
      return undefined;
    });
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  const answerOf: (
    facts: InstallationHealthFacts,
  ) => InstallationHealthAnswer = (
    facts: InstallationHealthFacts,
  ): InstallationHealthAnswer => {
    return InstallationHealthUtil.getAnswer({
      facts: facts,
      addressProof: null,
      checkedAt: "2026-11-18T10:00:00.000Z",
    });
  };

  const uncheckedOf: (
    answer: InstallationHealthAnswer,
    check: InstallationHealthCheck,
  ) => InstallationHealthUnchecked | undefined = (
    answer: InstallationHealthAnswer,
    check: InstallationHealthCheck,
  ): InstallationHealthUnchecked | undefined => {
    return (answer.unchecked || []).find(
      (entry: InstallationHealthUnchecked): boolean => {
        return entry.check === check;
      },
    );
  };

  test("ClickHouse's disks, unread: named with the first line of why, not looked at, and worth a look", async () => {
    const facts: InstallationHealthFacts = await getInstallationHealthFacts(
      readers({
        clickhouseDisks: async (): Promise<
          InstallationHealthFacts["clickhouseDisks"]
        > => {
          throw new Error(
            "Timeout error.\n    at ClickHouseClient.query (client.js:10:5)",
          );
        },
      }),
    );
    const answer: InstallationHealthAnswer = answerOf(facts);

    expect(facts.clickhouseDisks).toEqual([]);
    expect(answer.checked).not.toContain(
      InstallationHealthCheck.ClickhouseDisk,
    );
    expect(
      uncheckedOf(answer, InstallationHealthCheck.ClickhouseDisk)?.sentence,
    ).toBe("Could not be checked: Timeout error.");
    expect(findingIdsOf(facts)).toEqual(["unchecked-clickhouse-disk"]);
    expect(answer.findings[0]!.title).toBe("ClickHouse disk");
    expect(answer.findings[0]!.adminPath).toBe("/admin/health/clickhouse");
    expect(logger.error).toHaveBeenCalled();
  });

  test("why is said without a secret it held", async () => {
    const facts: InstallationHealthFacts = await getInstallationHealthFacts(
      readers({
        migrations: async (): Promise<JSONObject> => {
          throw new Error(
            "connect ECONNREFUSED postgres://oneuptime:hunter2@postgres:5432/oneuptimedb",
          );
        },
      }),
    );
    const answer: InstallationHealthAnswer = answerOf(facts);
    const sentence: string =
      uncheckedOf(answer, InstallationHealthCheck.Migrations)?.sentence || "";

    expect(sentence).toContain("Could not be checked: connect ECONNREFUSED");
    expect(sentence).not.toContain("hunter2");
    expect(JSON.stringify(answer)).not.toContain("hunter2");
  });

  test("checks that need a datastore that does not answer are named with it, and are no finding of their own", async () => {
    const facts: InstallationHealthFacts = await getInstallationHealthFacts(
      readers({
        isPostgresConnected: async (): Promise<boolean> => {
          return false;
        },
      }),
    );
    const answer: InstallationHealthAnswer = answerOf(facts);

    expect(findingIdsOf(facts)).toEqual([InstallationHealthFindingId.Postgres]);

    for (const check of [
      InstallationHealthCheck.Migrations,
      InstallationHealthCheck.Version,
      InstallationHealthCheck.ServerSetup,
      InstallationHealthCheck.GlobalProbes,
    ]) {
      expect(answer.checked).not.toContain(check);
      expect(uncheckedOf(answer, check)?.sentence).toBe(
        "Could not be checked, as PostgreSQL does not answer.",
      );
    }

    // What needs only ClickHouse is still looked at.
    expect(answer.checked).toContain(InstallationHealthCheck.ClickhouseDisk);
  });

  test("PostgreSQL's and ClickHouse's health, whose queries failed: named with why, while what was read is still judged", async () => {
    const facts: InstallationHealthFacts = await getInstallationHealthFacts(
      readers({
        postgresHealth: async () => {
          return {
            unread: [
              "the transaction ID age: permission denied for table pg_database",
            ],
            totalConnections: 95,
            maxConnections: 100,
          };
        },
        clickhouseHealth: async () => {
          return {
            unread: ["the failed mutations: Timeout error."],
            isInsertBackpressureActive: false,
          };
        },
      }),
    );
    const answer: InstallationHealthAnswer = answerOf(facts);

    expect(findingIdsOf(facts)).toEqual([
      InstallationHealthFindingId.PostgresConnections,
      "unchecked-postgres-health",
      "unchecked-clickhouse-health",
    ]);
    expect(
      uncheckedOf(answer, InstallationHealthCheck.PostgresHealth)?.sentence,
    ).toBe(
      "Could not be checked: the transaction ID age: permission denied for table pg_database",
    );
    expect(
      uncheckedOf(answer, InstallationHealthCheck.ClickhouseHealth)?.sentence,
    ).toBe("Could not be checked: the failed mutations: Timeout error.");
    expect(answer.checked).not.toContain(
      InstallationHealthCheck.PostgresHealth,
    );
  });

  test("ClickHouse replicas that did not answer: their disks named as not checked, while those that answered are judged", async () => {
    const facts: InstallationHealthFacts = await getInstallationHealthFacts(
      readers({
        clickhouseDisks: async () => {
          return {
            disks: [
              {
                name: "clickhouse-1 default",
                freeInBytes: 5,
                totalInBytes: 100,
              },
            ],
            unansweredReplicas: ["clickhouse-2"],
          };
        },
      }),
    );

    expect(facts.clickhouseDisks).toEqual([
      { name: "clickhouse-1 default", freeInBytes: 5, totalInBytes: 100 },
    ]);
    expect(facts.unchecked).toContainEqual({
      check: InstallationHealthCheck.ClickhouseDisk,
      reason: InstallationHealthUncheckedReason.ReplicasUnanswered,
      replicas: ["clickhouse-2"],
    });
    expect(findingIdsOf(facts)).toEqual([
      InstallationHealthFindingId.ClickhouseDisk,
      "unchecked-clickhouse-disk",
    ]);
    expect(InstallationHealthUtil.evaluate(facts)[1]!.sentence).toBe(
      "Could not be checked on clickhouse-2, which did not answer.",
    );
  });

  test("a queue whose counts could not be read is named, never read as nothing waiting, and so is who works the queues", async () => {
    const facts: InstallationHealthFacts = await getInstallationHealthFacts(
      readers({
        queues: async (): Promise<JSONArray> => {
          return [
            { name: "Worker", waiting: 2, workers: 1, overdue: 0 },
            {
              name: "Telemetry",
              workers: 1,
              overdue: 0,
              error: true,
              errorMessage: "Connection is closed.",
            },
          ];
        },
      }),
    );
    const answer: InstallationHealthAnswer = answerOf(facts);

    expect(facts.unchecked).toContainEqual({
      check: InstallationHealthCheck.Queues,
      reason: InstallationHealthUncheckedReason.Failed,
      error: "Connection is closed. (Telemetry)",
    });
    expect(findingIdsOf(facts)).toEqual(["unchecked-queues"]);
    expect(answer.checked).not.toContain(InstallationHealthCheck.Queues);
    expect(uncheckedOf(answer, InstallationHealthCheck.Queues)?.sentence).toBe(
      "Could not be checked: Connection is closed. (Telemetry)",
    );
  });

  test("a migration runner whose status could not be read is named, never read as none pending", async () => {
    const facts: InstallationHealthFacts = await getInstallationHealthFacts(
      readers({
        migrations: async (): Promise<JSONObject> => {
          return {
            postgres: {
              connected: false,
              totalPending: 0,
              pendingMigrations: [],
              error: 'relation "migrations" does not exist',
            },
            dataMigrations: {
              connected: true,
              totalPending: 0,
              pendingMigrations: [],
            },
          };
        },
      }),
    );

    expect(facts.migrations).toEqual({ pending: 0, failure: null });
    expect(facts.unchecked).toContainEqual({
      check: InstallationHealthCheck.Migrations,
      reason: InstallationHealthUncheckedReason.Failed,
      error: 'relation "migrations" does not exist (schema migrations)',
    });
    expect(findingIdsOf(facts)).toEqual(["unchecked-migrations"]);
  });

  test("the setup checklist's facts that could not be read are named", async () => {
    const facts: InstallationHealthFacts = await getInstallationHealthFacts(
      readers({
        serverSetup: async (): Promise<ServerSetupChecklistAnswer> => {
          return {
            ...EMPTY_CHECKLIST,
            unreadable: ["the last backup", "whether sign-ups are closed"],
          };
        },
      }),
    );

    expect(facts.unchecked).toContainEqual({
      check: InstallationHealthCheck.ServerSetup,
      reason: InstallationHealthUncheckedReason.Failed,
      error: "the last backup, whether sign-ups are closed could not be read",
    });
    expect(findingIdsOf(facts)).toEqual(["unchecked-server-setup"]);
  });

  test("the heartbeat last sent, unread, is named and not looked at", async () => {
    const facts: InstallationHealthFacts = await getInstallationHealthFacts(
      readers({
        selfHeartbeat: async () => {
          throw new Error(
            "WRONGTYPE Operation against a key holding the wrong kind of value",
          );
        },
      }),
    );

    expect(facts.selfHeartbeat).toBeUndefined();
    expect(answerOf(facts).checked).not.toContain(
      InstallationHealthCheck.SelfHeartbeat,
    );
    expect(findingIdsOf(facts)).toEqual(["unchecked-self-heartbeat"]);
  });

  test("ClickHouse's health: its ClickHouse half is asked only while ClickHouse answers, and what was not asked is named", async () => {
    const asked: Array<
      InstallationHealthClickhouseHealthAnswering | undefined
    > = [];
    const clickhouseHealth: NonNullable<
      InstallationHealthReaders["clickhouseHealth"]
    > = async (answering?: InstallationHealthClickhouseHealthAnswering) => {
      asked.push(answering);
      return { isInsertBackpressureActive: false };
    };

    const clickhouseDown: InstallationHealthFacts =
      await getInstallationHealthFacts(
        readers({
          isClickhouseConnected: async (): Promise<boolean> => {
            return false;
          },
          clickhouseHealth: clickhouseHealth,
        }),
      );

    // Asked for whether inserts are held back, which is in Valkey.
    expect(asked).toEqual([
      { isClickhouseConnected: false, isValkeyConnected: true },
    ]);
    expect(clickhouseDown.unchecked).toContainEqual({
      check: InstallationHealthCheck.ClickhouseHealth,
      reason: InstallationHealthUncheckedReason.DatastoreDown,
      datastore: InstallationHealthCheck.Clickhouse,
    });

    asked.length = 0;

    const bothDown: InstallationHealthFacts = await getInstallationHealthFacts(
      readers({
        isClickhouseConnected: async (): Promise<boolean> => {
          return false;
        },
        isValkeyConnected: async (): Promise<boolean> => {
          return false;
        },
        clickhouseHealth: clickhouseHealth,
      }),
    );

    expect(asked).toEqual([]);
    expect(bothDown.unchecked).toContainEqual({
      check: InstallationHealthCheck.ClickhouseHealth,
      reason: InstallationHealthUncheckedReason.DatastoreDown,
      datastore: InstallationHealthCheck.Clickhouse,
    });
  });

  test("the ClickHouse health reader leaves ClickHouse alone while it does not answer, and Valkey while it does not", async () => {
    const getDataSource: SpyInstance<
      typeof ClickhouseAppInstance.getDataSource
    > = jest.spyOn(ClickhouseAppInstance, "getDataSource");
    const isConnected: SpyInstance<typeof Redis.isConnected> = jest.spyOn(
      Redis,
      "isConnected",
    );

    const snapshot: Awaited<
      ReturnType<NonNullable<InstallationHealthReaders["clickhouseHealth"]>>
    > = await DEFAULT_INSTALLATION_HEALTH_READERS.clickhouseHealth!({
      isClickhouseConnected: false,
      isValkeyConnected: false,
    });

    expect(getDataSource).not.toHaveBeenCalled();
    expect(isConnected).not.toHaveBeenCalled();
    expect(snapshot).toEqual({
      isInsertBackpressureActive: false,
      failedMutations: null,
      maxPartsPerPartition: null,
    });
  });
});

/*
 * #12760: every read within its deadline. A datastore that takes
 * connections but does not answer held its reads - ClickHouse's for 58
 * seconds a query - and the answer came minutes later, after
 * `npm run doctor` had given up at 10 and said nothing was wrong.
 */
describe("every read within its deadline", () => {
  // Promises go on, timers wait for the clock: setImmediate runs once every promise has.
  const settle: () => Promise<void> = (): Promise<void> => {
    return new Promise<void>((resolve: () => void) => {
      setImmediate(resolve);
    });
  };

  // A read that never answers, as one of a datastore that takes connections and hangs.
  const never: <T>() => Promise<T> = <T>(): Promise<T> => {
    return new Promise<T>(() => {
      // Never settles.
    });
  };

  beforeEach(() => {
    jest.useFakeTimers({
      doNotFake: [
        "performance",
        "hrtime",
        "nextTick",
        "queueMicrotask",
        "setImmediate",
        "clearImmediate",
      ],
    });
    jest.spyOn(logger, "error").mockImplementation((): void => {
      return undefined;
    });
  });

  afterEach(() => {
    jest.useRealTimers();
    jest.restoreAllMocks();
  });

  test("a reader that never answers is named as not checked, no answer within 6 seconds, and the answer comes all the same", async () => {
    const read: { facts?: InstallationHealthFacts } = {};
    const asked: Promise<void> = getInstallationHealthFacts(
      readers({ queues: never }),
    ).then((facts: InstallationHealthFacts): void => {
      read.facts = facts;
    });

    await settle();
    jest.advanceTimersByTime(INSTALLATION_HEALTH_READ_DEADLINE_IN_MS - 1);
    await settle();
    expect(read.facts).toBeUndefined();

    jest.advanceTimersByTime(1);
    await asked;

    expect(read.facts!.unchecked).toEqual([
      {
        check: InstallationHealthCheck.Queues,
        reason: InstallationHealthUncheckedReason.TimedOut,
        seconds: 6,
      },
    ]);
    expect(findingIdsOf(read.facts!)).toEqual(["unchecked-queues"]);

    const answer: InstallationHealthAnswer = InstallationHealthUtil.getAnswer({
      facts: read.facts!,
      addressProof: null,
      checkedAt: "2026-12-04T10:00:00.000Z",
    });

    expect(answer.findings[0]!.sentence).toBe(
      "Could not be checked: no answer within 6 seconds.",
    );
    expect(answer.checked).not.toContain(InstallationHealthCheck.Queues);
    // The rest was read.
    expect(answer.checked).toContain(InstallationHealthCheck.ClickhouseDisk);
  });

  test("the products switched off, a fact and no check, are read within the deadline too: none, and no check is named", async () => {
    const read: { facts?: InstallationHealthFacts } = {};
    const asked: Promise<void> = getInstallationHealthFacts(
      readers({ serverProducts: never }),
    ).then((facts: InstallationHealthFacts): void => {
      read.facts = facts;
    });

    await settle();
    jest.advanceTimersByTime(INSTALLATION_HEALTH_READ_DEADLINE_IN_MS);
    await asked;

    expect(read.facts!.serverProducts).toBe(null);
    expect(read.facts!.unchecked).toEqual([]);
  });

  test("a datastore that does not answer its ping in time does not answer: said as too slow, and what needs it is not asked", async () => {
    const read: { facts?: InstallationHealthFacts; disksAsked?: boolean } = {};
    const asked: Promise<void> = getInstallationHealthFacts(
      readers({
        isClickhouseConnected: never,
        clickhouseDisks: async (): Promise<
          InstallationHealthFacts["clickhouseDisks"]
        > => {
          read.disksAsked = true;
          return [];
        },
      }),
    ).then((facts: InstallationHealthFacts): void => {
      read.facts = facts;
    });

    jest.advanceTimersByTime(INSTALLATION_HEALTH_PING_DEADLINE_IN_MS);
    await asked;

    expect(read.facts!.isClickhouseConnected).toBe(false);
    expect(read.facts!.slowPings).toEqual([
      { check: InstallationHealthCheck.Clickhouse, seconds: 3 },
    ]);
    expect(read.disksAsked).toBeUndefined();
    expect(read.facts!.unchecked).toContainEqual({
      check: InstallationHealthCheck.ClickhouseDisk,
      reason: InstallationHealthUncheckedReason.DatastoreDown,
      datastore: InstallationHealthCheck.Clickhouse,
    });

    const clickhouse: InstallationHealthFinding | undefined =
      InstallationHealthUtil.evaluate(read.facts!).find(
        (finding: InstallationHealthFinding): boolean => {
          return finding.id === InstallationHealthFindingId.Clickhouse;
        },
      );

    expect(clickhouse?.level).toBe(InstallationHealthLevel.Fix);
    expect(clickhouse?.sentence).toBe(
      "ClickHouse took more than 3 seconds to answer a ping.",
    );
  });

  test("ClickHouse's readers are handed a signal that aborts at the read deadline", async () => {
    const seen: {
      disks?: AbortSignal | undefined;
      health?: AbortSignal | undefined;
    } = {};
    const asked: Promise<InstallationHealthFacts> = getInstallationHealthFacts(
      readers({
        clickhouseDisks: (
          signal?: AbortSignal,
        ): Promise<InstallationHealthFacts["clickhouseDisks"]> => {
          seen.disks = signal;
          return never<InstallationHealthFacts["clickhouseDisks"]>();
        },
        clickhouseHealth: (
          _answering?: InstallationHealthClickhouseHealthAnswering,
          signal?: AbortSignal,
        ): Promise<null> => {
          seen.health = signal;
          return never<null>();
        },
      }),
    );

    await settle();
    expect(seen.disks?.aborted).toBe(false);
    expect(seen.health?.aborted).toBe(false);

    jest.advanceTimersByTime(INSTALLATION_HEALTH_READ_DEADLINE_IN_MS);
    const facts: InstallationHealthFacts = await asked;

    expect(seen.disks?.aborted).toBe(true);
    expect(seen.health?.aborted).toBe(true);
    expect(facts.unchecked).toEqual([
      {
        check: InstallationHealthCheck.ClickhouseDisk,
        reason: InstallationHealthUncheckedReason.TimedOut,
        seconds: 6,
      },
      {
        check: InstallationHealthCheck.ClickhouseHealth,
        reason: InstallationHealthUncheckedReason.TimedOut,
        seconds: 6,
      },
    ]);
  });

  test("the default ClickHouse readers hand that signal to their queries, and ask nothing more once it aborts", async () => {
    type Asked = { query: string; abort_signal?: AbortSignal };
    const asked: Array<Asked> = [];
    const controller: AbortController = new AbortController();

    jest.spyOn(ClickhouseAppInstance, "getDataSource").mockReturnValue({
      query: async (args: Asked): Promise<{ json: () => Promise<unknown> }> => {
        asked.push(args);

        return {
          json: async (): Promise<unknown> => {
            return { data: [] };
          },
        };
      },
    } as unknown as ReturnType<typeof ClickhouseAppInstance.getDataSource>);

    await DEFAULT_INSTALLATION_HEALTH_READERS.clickhouseDisks(
      controller.signal,
    );
    await DEFAULT_INSTALLATION_HEALTH_READERS.clickhouseHealth!(
      { isClickhouseConnected: true, isValkeyConnected: false },
      controller.signal,
    );

    // Two of the disks, two of ClickHouse's health.
    expect(asked).toHaveLength(4);
    expect(
      asked.every((args: Asked): boolean => {
        return args.abort_signal === controller.signal;
      }),
    ).toBe(true);

    // Aborted while its first query ran: the second is not sent.
    asked.length = 0;
    jest.spyOn(ClickhouseAppInstance, "getDataSource").mockReturnValue({
      query: async (args: Asked): Promise<never> => {
        asked.push(args);
        controller.abort();
        throw new Error("The user aborted a request.");
      },
    } as unknown as ReturnType<typeof ClickhouseAppInstance.getDataSource>);

    await DEFAULT_INSTALLATION_HEALTH_READERS.clickhouseHealth!(
      { isClickhouseConnected: true, isValkeyConnected: false },
      controller.signal,
    );

    expect(asked).toHaveLength(1);
  });
});

// The router's layers for /doctor, in the order they were registered.
const doctorLayers: () => Array<RouteLayer> = (): Array<RouteLayer> => {
  return (
    AdminHealthRouter as unknown as { stack: Array<RouteLayer> }
  ).stack.filter((layer: RouteLayer): boolean => {
    return layer.route?.path === "/doctor";
  });
};

const doctorLayer: (method: "get" | "post") => RouteLayer | undefined = (
  method: "get" | "post",
): RouteLayer | undefined => {
  return doctorLayers().find((layer: RouteLayer): boolean => {
    return Boolean(layer.route?.methods[method]);
  });
};

describe("who may ask", () => {
  test("a GET and a POST answer it, and no other method", () => {
    expect(
      doctorLayers().map((layer: RouteLayer): Record<string, boolean> => {
        return layer.route?.methods || {};
      }),
    ).toEqual([{ get: true }, { post: true }]);
  });

  test("the GET is the Admin Dashboard's: a master admin's session or the master API key, and nothing else first", () => {
    const layer: RouteLayer | undefined = doctorLayer("get");

    expect(layer?.route?.stack).toHaveLength(2);
    expect(layer?.route?.stack[0]?.handle).toBe(
      MasterAdminAuthorization.isAuthorizedMasterAdminOrMasterApiKeyMiddleware,
    );
  });

  test("the POST is the doctor's and diagnose.sh's: ClusterKeyAuthorization's one check, and nothing else first", () => {
    const layer: RouteLayer | undefined = doctorLayer("post");

    expect(layer?.route?.stack).toHaveLength(2);
    expect(layer?.route?.stack[0]?.handle).toBe(
      ClusterKeyAuthorization.isAuthorizedServiceMiddleware,
    );
  });
});

/*
 * Real HTTP through the real router and the real checks - the router holds
 * them from when it was loaded - with the session a check reads
 * (UserMiddleware.readRequestSession) and the master API key's lookup
 * (ProjectMiddleware.isMasterApiKey) stood in for, every datastore down and
 * the proof stood in for.
 */
describe("over HTTP", () => {
  let httpServer: Server;
  let baseUrl: string = "";

  interface Asked {
    status: number;
    message: string | null;
    answer: InstallationHealthAnswer | null;
  }

  const EVERY_DATASTORE_DOWN: Array<string> = [
    InstallationHealthFindingId.Postgres,
    InstallationHealthFindingId.Clickhouse,
    InstallationHealthFindingId.Valkey,
  ];

  beforeAll(async () => {
    const app: ExpressApplication = createExpressApp();
    app.use(ExpressJson());
    app.use("/api/admin/health", AdminHealthRouter);
    app.use(
      (
        error: Exception,
        _req: ExpressRequest,
        res: ExpressResponse,
        _next: NextFunction,
      ): void => {
        res.status(500).json({ message: error.message });
      },
    );

    httpServer = createServer(app);
    await new Promise<void>((resolve: () => void) => {
      httpServer.listen(0, "127.0.0.1", resolve);
    });
    baseUrl = `http://127.0.0.1:${(httpServer.address() as AddressInfo).port}`;
  });

  afterAll(async () => {
    await new Promise<void>((resolve: () => void) => {
      httpServer.close((): void => {
        resolve();
      });
    });
  });

  let createProof: SpyInstance<typeof CustomDomainServerReadiness.createProof>;

  beforeEach(() => {
    jest.spyOn(logger, "error").mockImplementation((): void => {
      return undefined;
    });
    // No connection held: every datastore is down, and nothing is dialled.
    jest.spyOn(PostgresAppInstance, "getDataSource").mockReturnValue(null);
    jest.spyOn(ClickhouseAppInstance, "getDataSource").mockReturnValue(null);
    jest.spyOn(Redis, "getClient").mockReturnValue(null);
    createProof = jest
      .spyOn(CustomDomainServerReadiness, "createProof")
      .mockReturnValue("nonce.signature");
    // The installation's master API key, and no other.
    jest
      .spyOn(ProjectMiddleware, "isMasterApiKey")
      .mockImplementation(async (apiKey: ObjectID): Promise<boolean> => {
        return apiKey.toString() === MASTER_API_KEY;
      });
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  const signInAs: (requestSession: RequestSession) => void = (
    requestSession: RequestSession,
  ): void => {
    jest
      .spyOn(UserMiddleware, "readRequestSession")
      .mockResolvedValue(requestSession);
  };

  const session: (isMasterAdmin: boolean) => RequestSession = (
    isMasterAdmin: boolean,
  ): RequestSession => {
    return {
      kind: "user",
      session: {
        userId: ObjectID.generate(),
        email: "admin@example.com",
        name: "Admin",
        isMasterAdmin: isMasterAdmin,
      },
    } as unknown as RequestSession;
  };

  const ask: (
    method: "GET" | "POST",
    headers: Record<string, string>,
    query?: string,
  ) => Promise<Asked> = async (
    method: "GET" | "POST",
    headers: Record<string, string>,
    query: string = "",
  ): Promise<Asked> => {
    const response: globalThis.Response = await fetch(
      `${baseUrl}/api/admin/health/doctor${query}`,
      { method, headers },
    );
    const body: JSONObject = (await response.json()) as JSONObject;

    return {
      status: response.status,
      message: typeof body["message"] === "string" ? body["message"] : null,
      answer:
        response.status === 200
          ? InstallationHealthUtil.parseAnswer(body)
          : null,
    };
  };

  const findingIds: (
    answer: InstallationHealthAnswer | null,
  ) => Array<string> = (
    answer: InstallationHealthAnswer | null,
  ): Array<string> => {
    return (answer?.findings || []).map((finding: { id: string }): string => {
      return finding.id;
    });
  };

  test("GET, as a master admin: every datastore that does not answer, worst first, and no proof", async () => {
    signInAs(session(true));

    const result: Asked = await ask("GET", {});

    expect(result.status).toBe(200);
    expect(findingIds(result.answer)).toEqual(EVERY_DATASTORE_DOWN);
    expect(result.answer!.findings[0]!.sentence).toBe(
      "PostgreSQL does not answer, so OneUptime cannot read or save anything.",
    );
    expect(result.answer!.addressProof).toBe(null);
    expect(result.answer!.checkedAt).not.toBe("");
    expect(createProof).not.toHaveBeenCalled();
  });

  /*
   * #12760: a reader that never answers no longer holds the answer: it
   * comes within the 10 seconds `npm run doctor` waits, that check named
   * as not checked.
   */
  test("GET, with a reader that never answers: answered within 10 seconds, that check named as not checked", async () => {
    signInAs(session(true));
    jest
      .spyOn(
        DEFAULT_INSTALLATION_HEALTH_READERS as Required<InstallationHealthReaders>,
        "runtimeConfig",
      )
      .mockImplementation((): Promise<never> => {
        return new Promise<never>(() => {
          // Never settles.
        });
      });

    const startedAt: number = Date.now();
    const result: Asked = await ask("GET", {});

    expect(Date.now() - startedAt).toBeLessThan(10 * 1000);
    expect(result.status).toBe(200);
    expect(findingIds(result.answer)).toEqual([
      ...EVERY_DATASTORE_DOWN,
      "unchecked-runtime-config",
    ]);
    expect(
      result.answer!.unchecked!.find(
        (entry: InstallationHealthUnchecked): boolean => {
          return entry.check === InstallationHealthCheck.RuntimeConfig;
        },
      )?.sentence,
    ).toBe("Could not be checked: no answer within 6 seconds.");
  });

  test("GET, with the master API key: the same findings, and no proof", async () => {
    const result: Asked = await ask("GET", { apikey: MASTER_API_KEY });

    expect(result.status).toBe(200);
    expect(findingIds(result.answer)).toEqual(EVERY_DATASTORE_DOWN);
    expect(result.answer!.addressProof).toBe(null);
    expect(createProof).not.toHaveBeenCalled();
  });

  test("GET with the cluster key alone is refused: it is no master admin's session, and nothing is read", async () => {
    const readSession: SpyInstance<typeof UserMiddleware.readRequestSession> =
      jest.spyOn(UserMiddleware, "readRequestSession");

    const result: Asked = await ask(
      "GET",
      ClusterKeyAuthorization.getClusterKeyHeaders(),
    );

    expect(result).toEqual({
      status: 401,
      message: "Unauthorized: Access token is required.",
      answer: null,
    });
    // Judged as a request with no session: the real reader, which found none.
    expect(readSession).toHaveBeenCalledTimes(1);
    expect(createProof).not.toHaveBeenCalled();
  });

  test("GET with the cluster key beside the session of someone who is not a master admin is refused", async () => {
    signInAs(session(false));

    const result: Asked = await ask(
      "GET",
      ClusterKeyAuthorization.getClusterKeyHeaders(),
    );

    expect(result.status).toBe(422);
    expect(result.message).toBe(
      "Unauthorized: Only master admins can perform this action.",
    );
    expect(createProof).not.toHaveBeenCalled();
  });

  test("POST, with the cluster key: the same findings, and a proof to ask HOST for", async () => {
    const result: Asked = await ask(
      "POST",
      ClusterKeyAuthorization.getClusterKeyHeaders(),
    );

    expect(result.status).toBe(200);
    expect(findingIds(result.answer)).toEqual(EVERY_DATASTORE_DOWN);
    expect(result.answer!.findings[0]!.sentence).toBe(
      "PostgreSQL does not answer, so OneUptime cannot read or save anything.",
    );
    expect(result.answer!.addressProof).toBe("nonce.signature");
    expect(createProof).toHaveBeenCalledTimes(1);
    // What an admin switched off is in PostgreSQL, which does not answer.
    expect(result.answer!.products).toBe(null);
  });

  test("POST without the key is refused, a master admin's session and the master API key too", async () => {
    expect(await ask("POST", {})).toEqual({
      status: 400,
      message: CLUSTER_KEY_NOT_FOUND_MESSAGE,
      answer: null,
    });
    expect(await ask("POST", { apikey: MASTER_API_KEY })).toEqual({
      status: 400,
      message: CLUSTER_KEY_NOT_FOUND_MESSAGE,
      answer: null,
    });

    signInAs(session(true));

    expect(await ask("POST", {})).toEqual({
      status: 400,
      message: CLUSTER_KEY_NOT_FOUND_MESSAGE,
      answer: null,
    });
    expect(createProof).not.toHaveBeenCalled();
  });

  test("POST with a wrong key, a value this repository ships, or the key in its URL, is refused", async () => {
    expect(await ask("POST", { clusterkey: "not-the-key" })).toEqual({
      status: 400,
      message: INVALID_CLUSTER_KEY_MESSAGE,
      answer: null,
    });

    for (const shipped of ["please-change-this-to-random-value", "secret"]) {
      expect(await ask("POST", { clusterkey: shipped })).toEqual({
        status: 400,
        message: SHIPPED_CLUSTER_KEY_MESSAGE,
        answer: null,
      });
    }

    const headers: Record<string, string> =
      ClusterKeyAuthorization.getClusterKeyHeaders();

    expect(
      await ask(
        "POST",
        headers,
        `?clusterkey=${encodeURIComponent(Object.values(headers)[0]!)}`,
      ),
    ).toEqual({
      status: 400,
      message: CLUSTER_KEY_IN_URL_MESSAGE,
      answer: null,
    });
    expect(createProof).not.toHaveBeenCalled();
  });

  test("GET /support-bundle includes all Day 2 diagnostic sections and evaluated doctor findings", async () => {
    signInAs(session(true));
    jest.spyOn(Redis, "isConnected").mockReturnValue(false);
    jest.spyOn(Queue, "getQueueStats").mockResolvedValue({
      waiting: 0,
      active: 0,
      completed: 0,
      failed: 0,
      delayed: 0,
      repeatable: 0,
      total: 0,
    });
    jest.spyOn(Queue, "getFailedJobsWithDetails").mockResolvedValue([]);

    const response: globalThis.Response = await fetch(
      `${baseUrl}/api/admin/health/support-bundle`,
      { method: "GET" },
    );
    const body: JSONObject = (await response.json()) as JSONObject;

    expect(response.status).toBe(200);
    expect(body["doctor"]).toBeTruthy();
    const doctorAnswer: InstallationHealthAnswer | null =
      InstallationHealthUtil.parseAnswer(body["doctor"]);
    expect(doctorAnswer).not.toBeNull();
    expect(
      doctorAnswer!.findings.map((finding: { id: string }): string => {
        return finding.id;
      }),
    ).toEqual(EVERY_DATASTORE_DOWN);

    expect(body).toHaveProperty("visitorAddresses");
    expect(body).toHaveProperty("globalProbesBehind");
    expect(body).toHaveProperty("probeWorkRefusals");
    expect(body).toHaveProperty("probeFleetDiagnostics");
    expect(body).toHaveProperty("postgresSessionDiagnostics");
    expect(body).toHaveProperty("postgresReadReplica");
    expect(body).toHaveProperty("tlsCertificates");
    expect(body).toHaveProperty("configWarnings");
    expect(Array.isArray(body["configWarnings"])).toBe(true);
  });
});

describe("Day 2 readers & secret scrubbing (#12025)", () => {
  test("getInstallationHealthFacts wires every Day 2 reader and gates datastore-dependent readers", async () => {
    let valkeyCalls: number = 0;
    let queueValkeyCalls: number = 0;
    let postgresCalls: number = 0;
    let clickhouseCalls: number = 0;

    const valkeyHealthReader: NonNullable<
      InstallationHealthReaders["valkeyHealth"]
    > = async () => {
      valkeyCalls += 1;
      return { maxMemoryPolicy: "allkeys-lru", evictedKeys: 3 };
    };
    const queueValkeyHealthReader: NonNullable<
      InstallationHealthReaders["queueValkeyHealth"]
    > = async () => {
      queueValkeyCalls += 1;
      return { maxMemoryPolicy: "volatile-lru", evictedKeys: 0 };
    };
    const postgresHealthReader: NonNullable<
      InstallationHealthReaders["postgresHealth"]
    > = async () => {
      postgresCalls += 1;
      return { totalConnections: 92, maxConnections: 100, blockedQueries: 2 };
    };
    const clickhouseHealthReader: NonNullable<
      InstallationHealthReaders["clickhouseHealth"]
    > = async () => {
      clickhouseCalls += 1;
      return { isInsertBackpressureActive: true, failedMutations: 1 };
    };

    const facts: InstallationHealthFacts = await getInstallationHealthFacts(
      readers({
        isQueueValkeySeparate: (): boolean => {
          return true;
        },
        isQueueValkeyConnected: async (): Promise<boolean> => {
          return true;
        },
        valkeyHealth: valkeyHealthReader,
        queueValkeyHealth: queueValkeyHealthReader,
        postgresHealth: postgresHealthReader,
        clickhouseHealth: clickhouseHealthReader,
        sharedVisitorAddresses: async () => {
          return [{ address: "10.0.0.1", people: 5 }];
        },
        runtimeConfig: async () => {
          return {
            isTlsVerifyDisabled: true,
            isEncryptionSecretShipped: false,
            isDevelopment: false,
            invalidEnvVars: ["POSTGRES_PORT"],
          };
        },
        tlsCertificateIssues: async () => {
          return [
            {
              domain: "status.example.com",
              status: "expired",
              daysUntilExpiry: -1,
              recentOrderFailures: 0,
            },
          ];
        },
        enterpriseLicense: async () => {
          return {
            isEnterpriseLoaded: true,
            isBillingEnabled: false,
            status: "valid",
            daysUntilExpiry: 5,
          };
        },
        extendedSendingChannels: async () => {
          return [
            {
              channel: "whatsapp",
              state: "failing",
              lastFailure: "401 Unauthorized",
            },
          ];
        },
      }),
    );

    expect(facts.isQueueValkeySeparate).toBe(true);
    expect(facts.isQueueValkeyConnected).toBe(true);
    expect(facts.valkeyHealth?.maxMemoryPolicy).toBe("allkeys-lru");
    expect(facts.queueValkeyHealth?.maxMemoryPolicy).toBe("volatile-lru");
    expect(facts.postgresHealth?.totalConnections).toBe(92);
    expect(facts.clickhouseHealth?.isInsertBackpressureActive).toBe(true);
    expect(facts.sharedVisitorAddresses).toEqual([
      { address: "10.0.0.1", people: 5 },
    ]);
    expect(facts.runtimeConfig?.isTlsVerifyDisabled).toBe(true);
    expect(facts.tlsCertificateIssues).toHaveLength(1);
    expect(facts.enterpriseLicense?.daysUntilExpiry).toBe(5);
    expect(facts.extendedSendingChannels).toHaveLength(1);

    // When datastores are disconnected, datastore-dependent Day 2 readers are not called.
    valkeyCalls = 0;
    queueValkeyCalls = 0;
    postgresCalls = 0;
    clickhouseCalls = 0;

    const downFacts: InstallationHealthFacts = await getInstallationHealthFacts(
      readers({
        isPostgresConnected: async (): Promise<boolean> => {
          return false;
        },
        isClickhouseConnected: async (): Promise<boolean> => {
          return false;
        },
        isValkeyConnected: async (): Promise<boolean> => {
          return false;
        },
        isQueueValkeySeparate: (): boolean => {
          return true;
        },
        isQueueValkeyConnected: async (): Promise<boolean> => {
          return false;
        },
        valkeyHealth: valkeyHealthReader,
        queueValkeyHealth: queueValkeyHealthReader,
        postgresHealth: postgresHealthReader,
        clickhouseHealth: clickhouseHealthReader,
      }),
    );

    expect(valkeyCalls).toBe(0);
    expect(queueValkeyCalls).toBe(0);
    expect(postgresCalls).toBe(0);
    expect(clickhouseCalls).toBe(0);
    expect(downFacts.isQueueValkeyConnected).toBe(false);
    expect(downFacts.valkeyHealth).toBe(null);
    expect(downFacts.queueValkeyHealth).toBe(null);
    expect(downFacts.postgresHealth).toBe(null);
    expect(downFacts.clickhouseHealth).toBe(null);
  });

  test("a failing Day 2 reader never fails getInstallationHealthFacts or hides other findings", async () => {
    jest.spyOn(logger, "error").mockImplementation((): void => {
      return undefined;
    });

    try {
      const boom: () => Promise<never> = async (): Promise<never> => {
        throw new Error("reader exploded");
      };

      const facts: InstallationHealthFacts = await getInstallationHealthFacts(
        readers({
          valkeyHealth: boom,
          postgresHealth: boom,
          clickhouseHealth: boom,
          probeFleetDiagnostics: boom,
          sharedVisitorAddresses: boom,
          runtimeConfig: boom,
          tlsCertificateIssues: boom,
          enterpriseLicense: boom,
          extendedSendingChannels: boom,
        }),
      );

      expect(facts.isPostgresConnected).toBe(true);
      expect(facts.valkeyHealth).toBe(null);
      expect(facts.postgresHealth).toBe(null);
      expect(facts.clickhouseHealth).toBe(null);
      expect(facts.probeFleetDiagnostics).toBe(null);
      expect(facts.sharedVisitorAddresses).toBe(null);
      expect(facts.runtimeConfig).toBe(null);
      expect(facts.tlsCertificateIssues).toBe(null);
      expect(facts.enterpriseLicense).toBe(null);
      expect(facts.extendedSendingChannels).toBe(null);
    } finally {
      jest.restoreAllMocks();
    }
  });

  test("getRedactedConfigWarnings redacts secret-looking env var values and scrubs inline secrets", () => {
    const redacted: JSONArray = getRedactedConfigWarnings([
      {
        envVar: "DATABASE_PASSWORD",
        rawValue: "super-secret-db-pass",
        fallbackValue: null,
        reason: "invalid",
        message: "DATABASE_PASSWORD='super-secret-db-pass' is invalid",
      },
      {
        envVar: "DATABASE_PORT",
        rawValue: "postgres://user:leaked-pass@db:5432/app",
        fallbackValue: 5432,
        reason: "not_a_number",
        message: "DATABASE_PORT has password=leaked-pass instead of a number",
      },
    ]);

    expect(redacted).toHaveLength(2);
    const first: JSONObject = redacted[0] as JSONObject;
    expect(first["envVar"]).toBe("DATABASE_PASSWORD");
    expect(first["rawValue"]).toBe("***REDACTED***");
    expect(String(first["message"])).not.toContain("super-secret-db-pass");

    const second: JSONObject = redacted[1] as JSONObject;
    expect(second["envVar"]).toBe("DATABASE_PORT");
    expect(String(second["rawValue"])).not.toContain("leaked-pass");
    expect(String(second["message"])).not.toContain("leaked-pass");
  });
});
