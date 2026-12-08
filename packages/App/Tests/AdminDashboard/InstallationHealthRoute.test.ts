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
  readGlobalProbeReleases,
  readGlobalProbesBehind,
  readPrimaryHostTlsCertificateIssues,
  readProbeFleetDiagnostics,
} from "../../API/AdminHealth";
import {
  INSTALLATION_HEALTH_PING_DEADLINE_IN_MS,
  INSTALLATION_HEALTH_READ_DEADLINE_IN_MS,
} from "../../API/AdminHealthReads";
import {
  MESSAGE_WITH_A_SECRET,
  MESSAGE_WITH_A_SECRET_SCRUBBED,
} from "./MessageWithASecret";
import { MaxPostgresConnections } from "Common/Server/EnvironmentConfig";
import {
  PostgresDoctorConnection,
  PostgresPoolReading,
} from "Common/Server/Utils/InstanceHealth/DatastoreErrorReadings";
import { PostgresQuery } from "Common/Server/Utils/InstanceHealth/PostgresReadings";
import { ClickhouseAppInstance } from "Common/Server/Infrastructure/ClickhouseDatabase";
import PostgresAppInstance from "Common/Server/Infrastructure/PostgresDatabase";
import Queue from "Common/Server/Infrastructure/Queue";
import Redis from "Common/Server/Infrastructure/Redis";
import GlobalCache from "Common/Server/Infrastructure/GlobalCache";
import InstanceHealthCheckRunService from "Common/Server/Services/InstanceHealthCheckRunService";
import InstanceHealthFindingPeriodService from "Common/Server/Services/InstanceHealthFindingPeriodService";
import InstanceChangeEventService, {
  InstanceChangeEventRead,
} from "Common/Server/Services/InstanceChangeEventService";
import UserService from "Common/Server/Services/UserService";
import User from "Common/Models/DatabaseModels/User";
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
  InstallationHealthGlobalProbeReleases,
  InstallationHealthLevel,
  InstallationHealthPostgresSnapshot,
  InstallationHealthProbeBehind,
  InstallationHealthUnchecked,
  InstallationHealthUncheckedFact,
  InstallationHealthUncheckedReason,
} from "Common/Types/InstallationHealth/InstallationHealth";
import { InstallationHealthDatastoreErrorKind } from "Common/Types/InstallationHealth/DatastoreErrors";
import ProbeService from "Common/Server/Services/ProbeService";
import GreenlockUtil from "Common/Server/Utils/Greenlock/Greenlock";
import { CertificateOrderFailureCause } from "Common/Types/CustomDomain/CertificateOrderFailureCause";
import ProbeDevicePollCapacityReader from "Common/Server/Utils/Probe/ProbeDevicePollCapacityReader";
import ProbeReplicaDiagnosticsStore from "Common/Server/Utils/Probe/ProbeReplicaDiagnosticsStore";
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
import { GlobalRunnerHeartbeats } from "Common/Types/Runner/GlobalRunnerHeartbeats";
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
  ServerSetupCheckId,
  ServerSetupCheckTier,
  ServerSetupStatus,
} from "Common/Types/ServerSetup/ServerSetupChecklist";
import {
  InstallationHealthHistoryAnswer,
  InstallationHealthHistoryPeriod,
  parseInstallationHealthHistoryAnswer,
} from "Common/Types/InstallationHealth/InstallationHealthHistory";
import {
  InstanceChange,
  InstanceChangeKind,
} from "Common/Types/InstallationHealth/InstanceChanges";
import {
  INSTALLATION_HEALTH_NO_QUEUE_WORKERS_FIX,
  InstallationHealthOwnChecks,
  InstallationHealthQueueWorkers,
} from "Common/Types/InstallationHealth/QueueWorkersHealth";
import {
  ProcessEnd,
  ProcessEndedBoot,
  ProcessFleet,
} from "Common/Types/InstallationHealth/ProcessHealth";
import { InstallationHealthScheduledJobs } from "Common/Types/InstallationHealth/ScheduledJobsHealth";
import { QueueWaitReading } from "Common/Types/InstallationHealth/QueueBacklog";
import { RealtimeConnectionErrorCounts } from "Common/Types/Realtime/RealtimeConnectionErrors";
import ServerSetupChecklist from "Common/Server/Utils/ServerSetup/ServerSetupChecklist";
import {
  ServerExtendedSendingChannel,
  ServerSendingChannel,
  ServerSendingState,
} from "Common/Types/ServerSending/ServerSendingStatus";
import ServerSendingStatus from "Common/Server/Utils/ServerSending/ServerSendingStatus";
import TwilioCallbackHealth from "Common/Server/Utils/TwilioCallbackHealth";
import SmsLogService from "Common/Server/Services/SmsLogService";
import CallLogService from "Common/Server/Services/CallLogService";
import PositiveNumber from "Common/Types/PositiveNumber";
import {
  InstallationHealthTwilioCallbacks,
  TwilioCallbackKey,
} from "Common/Types/InstallationHealth/TwilioCallbacks";
import {
  CustomChannelFailure,
  CustomChannelHealthFact,
  CustomChannelHealthState,
} from "Common/Types/CustomNotificationChannel/CustomChannelHealth";
import {
  NotificationDeliveryFacts,
  NotificationDeliveryLedgerChannel,
} from "Common/Types/NotificationDelivery/NotificationDeliveryLedger";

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
    /*
     * The failed jobs a queue keeps are read as they are (#12933): the
     * Worker queue's 100 say nothing below, as only the audit log's hold
     * entries ClickHouse never stored.
     */
    expect(facts.queues).toEqual([
      { name: "Worker", waiting: 2, workers: null, overdue: null, failed: 100 },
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

  /*
   * #12929: each scheduled job's runs, read from the record each leaves in
   * Valkey: one that keeps failing is named with its last error; records
   * that could not be read leave the answer as it was, and are not asked
   * for while Valkey does not answer.
   */
  test("a scheduled job that keeps failing is named with its last error, and records unread name the check as one that could not run", async () => {
    const failing: InstallationHealthScheduledJobs = {
      notRunning: [],
      failing: [
        {
          name: "DataRetention:DeleteOldLogs",
          queue: "Worker",
          isCritical: false,
          runs: 3,
          error: "connect ECONNREFUSED 10.0.0.4:5432",
        },
      ],
      skipped: [],
    };

    const facts: InstallationHealthFacts = await getInstallationHealthFacts(
      readers({
        scheduledJobs: async (): Promise<InstallationHealthScheduledJobs> => {
          return failing;
        },
      }),
    );

    expect(facts.scheduledJobs).toEqual(failing);
    expect(
      InstallationHealthUtil.evaluate(facts).map(
        (finding: InstallationHealthFinding): [string, string, string] => {
          return [finding.id, finding.level, finding.sentence];
        },
      ),
    ).toEqual([
      [
        InstallationHealthFindingId.ScheduledJobFailing,
        InstallationHealthLevel.Warn,
        "The scheduled job DataRetention:DeleteOldLogs failed its last 3 runs. The last error: connect ECONNREFUSED 10.0.0.4:5432",
      ],
    ]);

    const unread: InstallationHealthFacts = await getInstallationHealthFacts(
      readers({
        scheduledJobs: async (): Promise<InstallationHealthScheduledJobs> => {
          throw new Error("ETIMEDOUT");
        },
      }),
    );

    expect(unread.scheduledJobs).toBe(null);
    // Nothing is said of the jobs: the check is named, with why (#12759).
    expect(
      InstallationHealthUtil.evaluate(unread).map(
        (
          finding: InstallationHealthFinding,
        ): [string, string, string, string | undefined] => {
          return [finding.id, finding.level, finding.sentence, finding.title];
        },
      ),
    ).toEqual([
      [
        `${InstallationHealthFindingId.Unchecked}-${InstallationHealthCheck.ScheduledJobs}`,
        InstallationHealthLevel.Warn,
        "Could not be checked: ETIMEDOUT",
        "Scheduled jobs",
      ],
    ]);

    const scheduledJobs: Mock<
      () => Promise<InstallationHealthScheduledJobs | null>
    > = jest.fn(async (): Promise<InstallationHealthScheduledJobs | null> => {
      return failing;
    });

    const withoutValkey: InstallationHealthFacts =
      await getInstallationHealthFacts(
        readers({
          isValkeyConnected: async (): Promise<boolean> => {
            return false;
          },
          scheduledJobs: scheduledJobs,
        }),
      );

    expect(scheduledJobs).not.toHaveBeenCalled();
    expect(withoutValkey.scheduledJobs).toBe(null);
  });

  /*
   * #12763: every server process writes its version, memory and restarts to
   * Valkey. Read, a process that keeps restarting is a finding. Unread, they
   * are no process in trouble: a reader that fails, or gives nothing, is a
   * check that could not run, named with why, and with Valkey down they are
   * not asked for (#12759, as every other check since).
   */
  test("the server's processes are read from Valkey: one that keeps restarting is a finding, and unread they are named as not checked", async () => {
    const nowMs: number = Date.now();
    const at: (minutesAgo: number) => string = (minutesAgo: number): string => {
      return new Date(nowMs - minutesAgo * 60 * 1000).toISOString();
    };
    const fleet: ProcessFleet = {
      checkedAt: at(0),
      installKind: ServerInstallKind.DockerCompose,
      running: [
        {
          bootId: "boot-4",
          hostname: "oneuptime-app-1",
          role: "all",
          version: "10.0.5",
          startedAt: at(2),
          reportedAt: at(0),
          heapUsedBytes: 100 * 1024 * 1024,
          heapLimitBytes: 2048 * 1024 * 1024,
          rssBytes: 300 * 1024 * 1024,
          memoryLimitBytes: null,
          longestGcPauseMs: null,
          samples: [],
          uncleanRestartsLastHour: 3,
        },
      ],
      ended: [1, 2, 3].map((index: number): ProcessEndedBoot => {
        return {
          bootId: `boot-${index}`,
          hostname: "oneuptime-app-1",
          role: "all",
          version: "10.0.5",
          startedAt: at(40 - index * 10),
          endedAt: at(38 - index * 10),
          end: ProcessEnd.Unclean,
          error: null,
          memoryPercent: 40,
          isRestarted: true,
        };
      }),
      missingRoles: [],
    };

    const facts: InstallationHealthFacts = await getInstallationHealthFacts(
      readers({
        processes: async (): Promise<ProcessFleet | null> => {
          return fleet;
        },
      }),
    );

    expect(facts.processes).toEqual(fleet);
    expect(
      InstallationHealthUtil.evaluate(facts).map(
        (finding: InstallationHealthFinding): [string, string] => {
          return [finding.id, finding.level];
        },
      ),
    ).toEqual([
      ["process-restarting-all-oneuptime-app-1", InstallationHealthLevel.Warn],
    ]);

    // A reader that fails: no processes, and named as not checked, with why.
    const failed: InstallationHealthFacts = await getInstallationHealthFacts(
      readers({
        processes: async (): Promise<ProcessFleet | null> => {
          throw new Error("ETIMEDOUT");
        },
      }),
    );

    expect(failed.processes).toBeUndefined();
    expect(failed.unchecked).toContainEqual({
      check: InstallationHealthCheck.Processes,
      reason: InstallationHealthUncheckedReason.Failed,
      error: "ETIMEDOUT",
    });
    expect(findingIdsOf(failed)).toEqual(["unchecked-processes"]);

    // One that gives nothing could not read their records: the same.
    const unread: InstallationHealthFacts = await getInstallationHealthFacts(
      readers({
        processes: async (): Promise<ProcessFleet | null> => {
          return null;
        },
      }),
    );

    expect(unread.processes).toBeUndefined();
    expect(unread.unchecked).toContainEqual({
      check: InstallationHealthCheck.Processes,
      reason: InstallationHealthUncheckedReason.Failed,
      error: "their records in Valkey could not be read",
    });
    expect(findingIdsOf(unread)).toEqual(["unchecked-processes"]);

    // With Valkey down, they are not asked for.
    const processes: Mock<() => Promise<ProcessFleet | null>> = jest.fn(
      async (): Promise<ProcessFleet | null> => {
        return fleet;
      },
    );

    const withoutValkey: InstallationHealthFacts =
      await getInstallationHealthFacts(
        readers({
          isValkeyConnected: async (): Promise<boolean> => {
            return false;
          },
          processes: processes,
        }),
      );

    expect(processes).not.toHaveBeenCalled();
    expect(withoutValkey.processes).toBeUndefined();
    expect(withoutValkey.unchecked).toContainEqual({
      check: InstallationHealthCheck.Processes,
      reason: InstallationHealthUncheckedReason.DatastoreDown,
      datastore: InstallationHealthCheck.Valkey,
    });
  });

  test("the connected global probes' releases are read from PostgreSQL: one a minor release behind is a finding, and unread the global probes are named as not checked (#12772, #12759)", async () => {
    const releases: InstallationHealthGlobalProbeReleases = {
      checkedAt: new Date().toISOString(),
      installKind: ServerInstallKind.DockerCompose,
      probes: [{ probeId: "probe-1", name: "Probe-1", version: "18.3.2" }],
    };
    const facts: InstallationHealthFacts = await getInstallationHealthFacts(
      readers({
        globalProbeReleases:
          async (): Promise<InstallationHealthGlobalProbeReleases | null> => {
            return releases;
          },
      }),
    );

    expect(facts.globalProbeReleases).toEqual(releases);

    // Against a server on 18.4.0, whatever this test's own version is.
    const findings: Array<InstallationHealthFinding> =
      InstallationHealthUtil.evaluate({
        ...facts,
        version: { ...facts.version, current: "18.4.0" },
      });

    expect(
      findings.map((finding: InstallationHealthFinding): [string, string] => {
        return [finding.id, finding.sentence];
      }),
    ).toEqual([
      [
        "global-probe-release-probe-1",
        "Global probe Probe-1 runs 18.3.2; this OneUptime runs 18.4.0.",
      ],
    ]);
    expect(findings[0]!.fixSentence).toBe(
      "Run npm run update to update the probes Docker Compose runs. A probe you started yourself: pull oneuptime/probe:18.4.0 and start it again.",
    );

    /*
     * A reader that fails, or PostgreSQL away: nothing read, and the global
     * probes' check named as one that could not run (#12759).
     */
    const failed: InstallationHealthFacts = await getInstallationHealthFacts(
      readers({
        globalProbeReleases:
          async (): Promise<InstallationHealthGlobalProbeReleases | null> => {
            throw new Error("ECONNRESET");
          },
      }),
    );

    expect(failed.globalProbeReleases).toBeUndefined();
    expect(failed.unchecked).toContainEqual({
      check: InstallationHealthCheck.GlobalProbes,
      reason: InstallationHealthUncheckedReason.Failed,
      error: "ECONNRESET",
    });
    expect(findingIdsOf(failed)).toEqual(["unchecked-global-probes"]);

    const globalProbeReleases: Mock<
      () => Promise<InstallationHealthGlobalProbeReleases | null>
    > = jest.fn(
      async (): Promise<InstallationHealthGlobalProbeReleases | null> => {
        return releases;
      },
    );
    const withoutPostgres: InstallationHealthFacts =
      await getInstallationHealthFacts(
        readers({
          isPostgresConnected: async (): Promise<boolean> => {
            return false;
          },
          globalProbeReleases: globalProbeReleases,
        }),
      );

    expect(globalProbeReleases).not.toHaveBeenCalled();
    expect(withoutPostgres.globalProbeReleases).toBeUndefined();
    expect(withoutPostgres.unchecked).toContainEqual({
      check: InstallationHealthCheck.GlobalProbes,
      reason: InstallationHealthUncheckedReason.DatastoreDown,
      datastore: InstallationHealthCheck.Postgres,
    });
  });

  test("the global probes' releases are the connected global probes', each with the release it reported", async () => {
    const reported: Probe = new Probe();
    reported.id = new ObjectID("66666666-6666-4666-8666-666666666666");
    reported.name = "Probe-EU";
    reported.reportedVersion = "18.3.2";

    jest
      .spyOn(PostgresAppInstance, "getDataSource")
      .mockReturnValue({} as never);
    // eslint-disable-next-line @typescript-eslint/typedef
    const findBy = jest
      .spyOn(ProbeService, "findBy")
      .mockResolvedValue([reported] as never);

    const releases: InstallationHealthGlobalProbeReleases | null =
      await readGlobalProbeReleases();

    expect(releases!.probes).toEqual([
      {
        probeId: "66666666-6666-4666-8666-666666666666",
        name: "Probe-EU",
        version: "18.3.2",
      },
    ]);

    const query: Record<string, unknown> = (
      findBy.mock.calls[0]![0] as unknown as { query: Record<string, unknown> }
    ).query;

    expect(query).toEqual({
      isGlobalProbe: true,
      connectionStatus: ProbeConnectionStatus.Connected,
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

  /*
   * #12897: whether the Enterprise Edition's scheduled backups are on, for
   * npm start, which then schedules no npm run backup beside them. A fact
   * the doctor's answer carries, never a finding.
   */
  test("whether scheduled backups are on is read while PostgreSQL answers, carried in the answer, and is no finding", async () => {
    for (const isOn of [true, false]) {
      const facts: InstallationHealthFacts = await getInstallationHealthFacts(
        readers({
          areScheduledBackupsOn: async (): Promise<boolean> => {
            return isOn;
          },
        }),
      );

      expect(facts.areScheduledBackupsOn).toBe(isOn);
      expect(InstallationHealthUtil.evaluate(facts)).toEqual([]);
      expect(
        InstallationHealthUtil.getAnswer({
          facts: facts,
          addressProof: null,
          checkedAt: "2026-11-18T10:00:00.000Z",
        }).areScheduledBackupsOn,
      ).toBe(isOn);
    }
  });

  test("whether scheduled backups are on is not asked while PostgreSQL is down, and a failed read is none", async () => {
    const asked: Array<string> = [];
    const down: InstallationHealthFacts = await getInstallationHealthFacts(
      readers({
        isPostgresConnected: async (): Promise<boolean> => {
          return false;
        },
        areScheduledBackupsOn: async (): Promise<boolean> => {
          asked.push("areScheduledBackupsOn");
          return true;
        },
      }),
    );

    expect(asked).toEqual([]);
    expect(down.areScheduledBackupsOn).toBe(null);

    const failed: InstallationHealthFacts = await getInstallationHealthFacts(
      readers({
        areScheduledBackupsOn: async (): Promise<boolean> => {
          throw new Error("relation does not exist");
        },
      }),
    );

    expect(failed.areScheduledBackupsOn).toBe(null);
    expect(InstallationHealthUtil.evaluate(failed)).toEqual([]);
    expect(logger.error).toHaveBeenCalled();
  });

  test("each queue is judged by how long its oldest job has waited, not by how many wait (#12931)", async () => {
    const facts: InstallationHealthFacts = await getInstallationHealthFacts(
      readers({
        queues: async (): Promise<JSONArray> => {
          return [
            { name: "Runbook", waiting: 50 },
            { name: "Telemetry", waiting: 1500 },
          ];
        },
        queueWaits: async (): Promise<Array<QueueWaitReading>> => {
          return [
            { queue: "Runbook", oldestWaitingMs: 15 * 60 * 1000 },
            { queue: "Telemetry", oldestWaitingMs: 40 * 1000 },
          ];
        },
      }),
    );

    expect(
      InstallationHealthUtil.evaluate(facts).map(
        (finding: InstallationHealthFinding): Array<string> => {
          return [finding.id, finding.sentence];
        },
      ),
    ).toEqual([
      [
        `${InstallationHealthFindingId.QueueBacklog}-Runbook`,
        "The oldest job in the Runbook queue has waited 15 minutes (50 waiting), so the workers are behind.",
      ],
    ]);
  });

  test("waits that could not be read leave the count to judge the queues, as before (#12931)", async () => {
    const facts: InstallationHealthFacts = await getInstallationHealthFacts(
      readers({
        queues: async (): Promise<JSONArray> => {
          return [{ name: "Telemetry", waiting: 1500 }];
        },
        queueWaits: async (): Promise<Array<QueueWaitReading>> => {
          throw new Error("NOSCRIPT");
        },
      }),
    );

    expect(facts.queueWaits).toBe(null);
    expect(
      InstallationHealthUtil.evaluate(facts).map(
        (finding: InstallationHealthFinding): string => {
          return finding.id;
        },
      ),
    ).toEqual([InstallationHealthFindingId.QueueBacklog]);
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

  /*
   * #12963: a global Runner that stopped heartbeating is a finding, read
   * while PostgreSQL answers. A failed read is no finding of its own, and
   * the check is then not said to have been made: it is one that could not
   * run, with why, as every other read says it (#13094).
   */
  test("a global Runner that stopped heartbeating is a finding; it is read only while PostgreSQL answers, and a failed read is said as a check that could not run", async () => {
    const silent: GlobalRunnerHeartbeats = {
      runners: [
        {
          id: "00000000-0000-0000-0000-000000000002",
          name: "Global Runner",
          lastAlive: "2026-11-18T09:00:00.000Z",
          markedOfflineAt: "2026-11-18T09:05:00.000Z",
        },
      ],
      silentBefore: "2026-11-18T09:55:00.000Z",
    };

    const facts: InstallationHealthFacts = await getInstallationHealthFacts(
      readers({
        globalRunners: async (): Promise<GlobalRunnerHeartbeats | null> => {
          return silent;
        },
      }),
    );

    expect(facts.globalRunners).toEqual(silent);
    expect(
      InstallationHealthUtil.evaluate(facts).map(
        (finding: InstallationHealthFinding): string => {
          return `${finding.level} ${finding.id}`;
        },
      ),
    ).toEqual([
      "fix global-runner-silent-00000000-0000-0000-0000-000000000002",
    ]);

    let asked: boolean = false;
    const down: InstallationHealthFacts = await getInstallationHealthFacts(
      readers({
        isPostgresConnected: async (): Promise<boolean> => {
          return false;
        },
        globalRunners: async (): Promise<GlobalRunnerHeartbeats | null> => {
          asked = true;
          return silent;
        },
      }),
    );

    expect(asked).toBe(false);
    expect(down.globalRunners).toBe(null);
    expect(down.unchecked).toContainEqual({
      check: InstallationHealthCheck.GlobalRunners,
      reason: InstallationHealthUncheckedReason.DatastoreDown,
      datastore: InstallationHealthCheck.Postgres,
    });

    const failed: InstallationHealthFacts = await getInstallationHealthFacts(
      readers({
        globalRunners: async (): Promise<GlobalRunnerHeartbeats | null> => {
          throw new Error("relation runner does not exist");
        },
      }),
    );

    expect(failed.globalRunners).toBe(null);
    expect(failed.unchecked).toEqual([
      {
        check: InstallationHealthCheck.GlobalRunners,
        reason: InstallationHealthUncheckedReason.Failed,
        error: "relation runner does not exist",
      },
    ]);
    expect(findingIdsOf(failed)).toEqual(["unchecked-global-runners"]);
    expect(InstallationHealthUtil.evaluate(failed)[0]!.sentence).toBe(
      "Could not be checked: relation runner does not exist",
    );
    expect(
      InstallationHealthUtil.getAnswer({
        facts: failed,
        addressProof: null,
        checkedAt: "2026-11-18T10:00:00.000Z",
      }).checked,
    ).not.toContain(InstallationHealthCheck.GlobalRunners);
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

  /*
   * The live updates connections every App server refused (#12776) are read
   * from Valkey as every other check is: a read that fails is a check that
   * could not run, named, and never a finding about the connections; while
   * Valkey does not answer, they are not asked, and named with Valkey.
   */
  test("the live updates connections refused: a read that fails could not be checked, and while Valkey does not answer they are not asked", async () => {
    const failed: InstallationHealthFacts = await getInstallationHealthFacts(
      readers({
        realtimeConnectionErrors:
          async (): Promise<RealtimeConnectionErrorCounts | null> => {
            throw new Error("Connection is closed.");
          },
      }),
    );
    const answer: InstallationHealthAnswer = answerOf(failed);

    expect(failed.realtimeConnectionErrors).toBeNull();
    expect(answer.checked).not.toContain(
      InstallationHealthCheck.RealtimeConnections,
    );
    expect(
      uncheckedOf(answer, InstallationHealthCheck.RealtimeConnections)
        ?.sentence,
    ).toBe("Could not be checked: Connection is closed.");
    expect(findingIdsOf(failed)).toEqual(["unchecked-realtime-connections"]);
    expect(answer.findings[0]!.title).toBe("Live updates");

    const asked: Array<string> = [];
    const down: InstallationHealthFacts = await getInstallationHealthFacts(
      readers({
        isValkeyConnected: async (): Promise<boolean> => {
          return false;
        },
        realtimeConnectionErrors:
          async (): Promise<RealtimeConnectionErrorCounts | null> => {
            asked.push("realtimeConnectionErrors");
            return null;
          },
      }),
    );

    expect(asked).toEqual([]);
    expect(down.unchecked).toContainEqual({
      check: InstallationHealthCheck.RealtimeConnections,
      reason: InstallationHealthUncheckedReason.DatastoreDown,
      datastore: InstallationHealthCheck.Valkey,
    });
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
    // Replication, refused inserts and retention (#12765, #12779): unread too.
    expect(snapshot).toEqual({
      isInsertBackpressureActive: false,
      failedMutations: null,
      maxPartsPerPartition: null,
      replicas: null,
      distributionQueue: null,
      keeper: null,
      insertRefusals: null,
      retention: null,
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

  /*
   * What the datastores run (#12893) and what lies between this version and
   * the latest (#12885): facts for their findings, and no checks of their own.
   */
  test("the datastores' versions and the releases since this version are read within the deadline too: none, and no check is named", async () => {
    const read: { facts?: InstallationHealthFacts } = {};
    const asked: Promise<void> = getInstallationHealthFacts(
      readers({ datastoreVersions: never, update: never }),
    ).then((facts: InstallationHealthFacts): void => {
      read.facts = facts;
    });

    await settle();
    jest.advanceTimersByTime(INSTALLATION_HEALTH_READ_DEADLINE_IN_MS);
    await asked;

    expect(read.facts!.datastoreVersions).toBe(null);
    expect(read.facts!.update).toBe(null);
    expect(read.facts!.unchecked).toEqual([]);
  });

  /*
   * When OneUptime was not receiving (#12761), the telemetry it refuses
   * (#12764) and the datastores' clocks (#12781) each say themselves when
   * their read fails, with a finding of their own: read within the read
   * deadline, one that hangs is one that could not be read, said by that
   * finding, and named nowhere else.
   */
  test("when OneUptime was not receiving, the telemetry it refuses and the clocks are read within the deadline too: each that hangs says it could not be read", async () => {
    const read: { facts?: InstallationHealthFacts } = {};
    const asked: Promise<void> = getInstallationHealthFacts(
      readers({
        receivingHistory: never,
        telemetryIngestRefusals: never,
        clockReadings: never,
      }),
    ).then((facts: InstallationHealthFacts): void => {
      read.facts = facts;
    });

    await settle();
    jest.advanceTimersByTime(INSTALLATION_HEALTH_READ_DEADLINE_IN_MS);
    await asked;

    expect(read.facts!.receivingHistory).toBeNull();
    expect(read.facts!.telemetryIngestRefusals).toBeNull();
    expect(read.facts!.clockReadings).toBeNull();
    expect(read.facts!.unchecked).toEqual([]);
    expect(findingIdsOf(read.facts!)).toEqual(
      expect.arrayContaining([
        InstallationHealthFindingId.ReceivingUnchecked,
        InstallationHealthFindingId.TelemetryRefusedUnchecked,
        InstallationHealthFindingId.ClockSkewUnchecked,
      ]),
    );
  });

  /*
   * #13094: whether the global Runners heartbeat, read by several PostgreSQL
   * queries in turn, within the read deadline like the rest: one that a lock
   * or a full pool holds is a check that could not run, said so, and the
   * answer comes all the same.
   */
  test("the global Runners are read within the deadline too: a read that hangs is a check that could not run", async () => {
    const read: { facts?: InstallationHealthFacts } = {};
    const asked: Promise<void> = getInstallationHealthFacts(
      readers({ globalRunners: never }),
    ).then((facts: InstallationHealthFacts): void => {
      read.facts = facts;
    });

    await settle();
    jest.advanceTimersByTime(INSTALLATION_HEALTH_READ_DEADLINE_IN_MS - 1);
    await settle();
    expect(read.facts).toBeUndefined();

    jest.advanceTimersByTime(1);
    await asked;

    expect(read.facts!.globalRunners).toBeNull();
    expect(read.facts!.unchecked).toEqual([
      {
        check: InstallationHealthCheck.GlobalRunners,
        reason: InstallationHealthUncheckedReason.TimedOut,
        seconds: 6,
      },
    ]);
    expect(findingIdsOf(read.facts!)).toEqual(["unchecked-global-runners"]);
  });

  /*
   * Every read of the answer's (#13094): with each datastore answering its
   * ping and every other reader hanging, the answer comes at the read
   * deadline - inside the 10 seconds npm run doctor waits for it - and each
   * check that hung says it could not run. A read added without the
   * deadline holds the answer, and this fails.
   */
  test("with every reader past the pings hanging, the answer comes at the read deadline, and each check that hung says so", async () => {
    const answers: () => Promise<boolean> = async (): Promise<boolean> => {
      return true;
    };
    // The readers of this process's own state answer at once, or are left out.
    const leftOut: Array<string> = [
      "queueWorkers",
      "isEnterpriseEdition",
      "postgresPool",
      "valkeyConnectionError",
    ];
    const hanging: InstallationHealthReaders = Object.fromEntries(
      Object.keys(DEFAULT_INSTALLATION_HEALTH_READERS)
        .filter((name: string): boolean => {
          return !leftOut.includes(name);
        })
        .map((name: string): [string, () => Promise<never>] => {
          return [name, never];
        }),
    ) as unknown as InstallationHealthReaders;
    const read: { facts?: InstallationHealthFacts } = {};
    const asked: Promise<void> = getInstallationHealthFacts({
      ...hanging,
      // The pings answer at once, the queues' own Valkey's among them.
      isPostgresConnected: answers,
      isClickhouseConnected: answers,
      isValkeyConnected: answers,
      isQueueValkeyConnected: answers,
      isQueueValkeySeparate: (): boolean => {
        return true;
      },
    }).then((facts: InstallationHealthFacts): void => {
      read.facts = facts;
    });

    await settle();
    jest.advanceTimersByTime(INSTALLATION_HEALTH_READ_DEADLINE_IN_MS - 1);
    await settle();
    expect(read.facts).toBeUndefined();

    jest.advanceTimersByTime(1);
    await settle();
    expect(read.facts).toBeDefined();
    await asked;

    expect(read.facts!.isPostgresConnected).toBe(true);
    expect(read.facts!.unchecked).toEqual(
      expect.arrayContaining([
        {
          check: InstallationHealthCheck.GlobalRunners,
          reason: InstallationHealthUncheckedReason.TimedOut,
          seconds: 6,
        },
        {
          check: InstallationHealthCheck.Queues,
          reason: InstallationHealthUncheckedReason.TimedOut,
          seconds: 6,
        },
      ]),
    );
    expect(
      read.facts!.unchecked!.filter(
        (unchecked: InstallationHealthUncheckedFact): boolean => {
          return (
            unchecked.reason !== InstallationHealthUncheckedReason.TimedOut
          );
        },
      ),
    ).toEqual([]);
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

    /*
     * Two of the disks, and of ClickHouse's health two, three of its
     * replication (#12765) and one of the telemetry past its retention
     * (#12779).
     */
    expect(asked).toHaveLength(8);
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

/*
 * #12767: each datastore that did not answer is kept with why - its error,
 * sorted; OneUptime's own pool full while PostgreSQL answers a connection
 * of the doctor's own; the error Valkey's client last met while a PING
 * waits in its queue - and its finding says so, without a secret.
 */
describe("why a datastore does not answer (#12767)", () => {
  // A read that never answers, as a datastore that takes connections and hangs.
  const never: <T>() => Promise<T> = <T>(): Promise<T> => {
    return new Promise<T>(() => {
      // Never settles.
    });
  };

  const withCode: (message: string, code: string) => Error = (
    message: string,
    code: string,
  ): Error => {
    return Object.assign(new Error(message), { code: code });
  };

  // What OneUptime Health finds, on a Docker Compose server.
  const findingOnCompose: (
    facts: InstallationHealthFacts,
    id: InstallationHealthFindingId,
  ) => InstallationHealthFinding | undefined = (
    facts: InstallationHealthFacts,
    id: InstallationHealthFindingId,
  ): InstallationHealthFinding | undefined => {
    return InstallationHealthUtil.evaluate({
      ...facts,
      installKind: ServerInstallKind.DockerCompose,
    }).find((finding: InstallationHealthFinding): boolean => {
      return finding.id === id;
    });
  };

  // The doctor's own connection to PostgreSQL, answering.
  const outsidePool: (seen: {
    queried: Array<string>;
    closed: number;
  }) => () => Promise<PostgresDoctorConnection> = (seen: {
    queried: Array<string>;
    closed: number;
  }): (() => Promise<PostgresDoctorConnection>) => {
    return async (): Promise<PostgresDoctorConnection> => {
      return {
        query: async (sql: string): Promise<Array<Record<string, unknown>>> => {
          seen.queried.push(sql);
          return [];
        },
        close: async (): Promise<void> => {
          seen.closed++;
        },
      };
    };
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

  test("a wrong password: PostgreSQL's finding says authentication failed and names the setting, not that it may not run", async () => {
    const facts: InstallationHealthFacts = await getInstallationHealthFacts(
      readers({
        isPostgresConnected: async (): Promise<boolean> => {
          throw withCode(
            'password authentication failed for user "postgres"',
            "28P01",
          );
        },
      }),
    );

    expect(facts.isPostgresConnected).toBe(false);
    expect(facts.datastoreErrors).toEqual([
      {
        check: InstallationHealthCheck.Postgres,
        kind: InstallationHealthDatastoreErrorKind.Authentication,
        code: "28P01",
        error: 'password authentication failed for user "postgres"',
      },
    ]);

    const postgres: InstallationHealthFinding | undefined = findingOnCompose(
      facts,
      InstallationHealthFindingId.Postgres,
    );

    expect(postgres?.level).toBe(InstallationHealthLevel.Fix);
    expect(postgres?.sentence).toBe(
      'PostgreSQL authentication failed: it turned down the user name or password OneUptime connects with (password authentication failed for user "postgres").',
    );
    expect(postgres?.fixSentence).toBe(
      "Set DATABASE_USERNAME, DATABASE_PASSWORD in config.env to the user name and password PostgreSQL holds, then run npm start.",
    );
  });

  test("PostgreSQL stopped: the connection was refused", async () => {
    const facts: InstallationHealthFacts = await getInstallationHealthFacts(
      readers({
        isPostgresConnected: async (): Promise<boolean> => {
          throw withCode(
            "connect ECONNREFUSED 172.18.0.3:5432",
            "ECONNREFUSED",
          );
        },
      }),
    );

    const postgres: InstallationHealthFinding | undefined = findingOnCompose(
      facts,
      InstallationHealthFindingId.Postgres,
    );

    expect(postgres?.level).toBe(InstallationHealthLevel.Fix);
    expect(postgres?.sentence).toBe(
      "PostgreSQL refused the connection: nothing listens at the address OneUptime connects to (connect ECONNREFUSED 172.18.0.3:5432).",
    );
    expect(postgres?.fixSentence).toBe(
      "Start PostgreSQL with npm start, which starts every OneUptime container that has stopped. If it runs elsewhere, set DATABASE_HOST, DATABASE_PORT in config.env to its address, then run npm start.",
    );
  });

  test("every connection of OneUptime's pool held: the pool is full while PostgreSQL answers the doctor's own connection, through which PostgreSQL's health is read", async () => {
    const seen: { queried: Array<string>; closed: number } = {
      queried: [],
      closed: 0,
    };
    const healthAskedWith: Array<PostgresQuery | undefined> = [];
    const read: { facts?: InstallationHealthFacts } = {};
    const asked: Promise<void> = getInstallationHealthFacts(
      readers({
        // Waits for a connection of the full pool.
        isPostgresConnected: never,
        postgresPool: (): PostgresPoolReading => {
          return { max: 50, total: 50, idle: 0, waiting: 0 };
        },
        postgresOutsidePool: outsidePool(seen),
        postgresHealth: async (
          query?: PostgresQuery,
        ): Promise<InstallationHealthPostgresSnapshot | null> => {
          healthAskedWith.push(query);
          await query?.("SELECT 1 AS through_the_doctors_own");
          return null;
        },
      }),
    ).then((facts: InstallationHealthFacts): void => {
      read.facts = facts;
    });

    jest.advanceTimersByTime(INSTALLATION_HEALTH_PING_DEADLINE_IN_MS);
    await asked;

    const facts: InstallationHealthFacts = read.facts!;

    expect(facts.isPostgresConnected).toBe(false);
    expect(facts.datastoreErrors).toEqual([
      {
        check: InstallationHealthCheck.Postgres,
        kind: InstallationHealthDatastoreErrorKind.PoolExhausted,
        code: null,
        error: expect.any(String) as unknown as string,
      },
    ]);
    // Read through the doctor's own connection, which is then closed.
    expect(healthAskedWith).toHaveLength(1);
    expect(seen.queried).toEqual(["SELECT 1 AS through_the_doctors_own"]);
    expect(seen.closed).toBe(1);
    expect(facts.postgresPool).toEqual({
      max: 50,
      total: 50,
      idle: 0,
      waitingAtStart: 0,
      waiting: 0,
    });

    const postgres: InstallationHealthFinding | undefined = findingOnCompose(
      facts,
      InstallationHealthFindingId.Postgres,
    );

    expect(postgres?.level).toBe(InstallationHealthLevel.Fix);
    expect(postgres?.sentence).toBe(
      "OneUptime's pool is full while PostgreSQL answers: all 50 connections this process may open are in use, so its queries wait for one and fail.",
    );
    expect(postgres?.fixSentence).toContain(
      "OneUptime Health's PostgreSQL lock waits and long transactions",
    );
    expect(postgres?.fixSentence).not.toMatch(/pgbouncer/i);
  });

  test("PostgreSQL turns the doctor's own connection away too: that is why, not the full pool", async () => {
    const read: { facts?: InstallationHealthFacts } = {};
    const asked: Promise<void> = getInstallationHealthFacts(
      readers({
        isPostgresConnected: never,
        postgresPool: (): PostgresPoolReading => {
          return { max: 50, total: 50, idle: 0, waiting: 2 };
        },
        postgresOutsidePool: async (): Promise<PostgresDoctorConnection> => {
          throw withCode("sorry, too many clients already", "53300");
        },
      }),
    ).then((facts: InstallationHealthFacts): void => {
      read.facts = facts;
    });

    jest.advanceTimersByTime(INSTALLATION_HEALTH_PING_DEADLINE_IN_MS);
    await asked;

    expect(read.facts!.datastoreErrors).toEqual([
      {
        check: InstallationHealthCheck.Postgres,
        kind: InstallationHealthDatastoreErrorKind.TooManyConnections,
        code: "53300",
        error: "sorry, too many clients already",
      },
    ]);
    expect(
      findingOnCompose(read.facts!, InstallationHealthFindingId.Postgres)
        ?.sentence,
    ).toBe(
      "PostgreSQL turned OneUptime away because it has all the clients it allows (sorry, too many clients already).",
    );
  });

  test("a pool full as the check began and as it ended, while PostgreSQL answers: worth a look, and the doctor's own connection, not needed, is closed", async () => {
    const seen: { queried: Array<string>; closed: number } = {
      queried: [],
      closed: 0,
    };
    const healthAskedWith: Array<PostgresQuery | undefined> = [];
    const facts: InstallationHealthFacts = await getInstallationHealthFacts(
      readers({
        postgresPool: (): PostgresPoolReading => {
          return { max: 50, total: 50, idle: 0, waiting: 4 };
        },
        postgresOutsidePool: outsidePool(seen),
        postgresHealth: async (
          query?: PostgresQuery,
        ): Promise<InstallationHealthPostgresSnapshot | null> => {
          healthAskedWith.push(query);
          return null;
        },
      }),
    );

    expect(facts.isPostgresConnected).toBe(true);
    expect(facts.datastoreErrors).toBeUndefined();
    expect(seen.closed).toBe(1);
    // Read through OneUptime's pool, which answered.
    expect(healthAskedWith).toEqual([undefined]);

    const pool: InstallationHealthFinding | undefined = findingOnCompose(
      facts,
      InstallationHealthFindingId.PostgresPoolExhausted,
    );

    expect(pool?.level).toBe(InstallationHealthLevel.Warn);
    expect(pool?.sentence).toBe(
      "OneUptime's PostgreSQL pool was full as this check began and as it ended: all 50 connections this process may open were in use, and 4 queries waited for one.",
    );
  });

  test("Valkey's ping waits in its client's queue while it reconnects: the error it last met says why", async () => {
    const read: { facts?: InstallationHealthFacts } = {};
    const asked: Promise<void> = getInstallationHealthFacts(
      readers({
        isValkeyConnected: never,
        valkeyConnectionError: (): unknown => {
          return withCode("connect ECONNREFUSED 10.0.0.3:6379", "ECONNREFUSED");
        },
      }),
    ).then((facts: InstallationHealthFacts): void => {
      read.facts = facts;
    });

    jest.advanceTimersByTime(INSTALLATION_HEALTH_PING_DEADLINE_IN_MS);
    await asked;

    expect(read.facts!.datastoreErrors).toEqual([
      {
        check: InstallationHealthCheck.Valkey,
        kind: InstallationHealthDatastoreErrorKind.Refused,
        code: "ECONNREFUSED",
        error: "connect ECONNREFUSED 10.0.0.3:6379",
      },
    ]);
    expect(
      findingOnCompose(read.facts!, InstallationHealthFindingId.Valkey)
        ?.sentence,
    ).toBe(
      "Valkey refused the connection: nothing listens at the address OneUptime connects to (connect ECONNREFUSED 10.0.0.3:6379).",
    );
  });

  test("a ping past its deadline with nothing more known is said as slow, as before", async () => {
    const read: { facts?: InstallationHealthFacts } = {};
    const asked: Promise<void> = getInstallationHealthFacts(
      readers({ isClickhouseConnected: never }),
    ).then((facts: InstallationHealthFacts): void => {
      read.facts = facts;
    });

    jest.advanceTimersByTime(INSTALLATION_HEALTH_PING_DEADLINE_IN_MS);
    await asked;

    expect(read.facts!.datastoreErrors).toBeUndefined();
    expect(
      findingOnCompose(read.facts!, InstallationHealthFindingId.Clickhouse)
        ?.sentence,
    ).toBe("ClickHouse took more than 3 seconds to answer a ping.");
  });

  test("no finding holds a password or a connection string an error carried", async () => {
    const facts: InstallationHealthFacts = await getInstallationHealthFacts(
      readers({
        isPostgresConnected: async (): Promise<boolean> => {
          throw new Error(
            "could not connect to postgres://oneuptime:hunter2@db:5432/oneuptimedb (password=hunter2)",
          );
        },
        isClickhouseConnected: async (): Promise<boolean> => {
          throw new Error(
            "request to https://default:hunter2@clickhouse:8443/?query=SELECT%201 failed",
          );
        },
        isValkeyConnected: async (): Promise<boolean> => {
          throw new Error(
            "WRONGPASS invalid username-password pair or user is disabled. (redis://:hunter2@valkey:6379)",
          );
        },
      }),
    );

    const datastores: Array<string> = [
      InstallationHealthFindingId.Postgres,
      InstallationHealthFindingId.Clickhouse,
      InstallationHealthFindingId.Valkey,
    ];
    const findings: Array<InstallationHealthFinding> =
      InstallationHealthUtil.evaluate({
        ...facts,
        installKind: ServerInstallKind.DockerCompose,
      }).filter((finding: InstallationHealthFinding): boolean => {
        return datastores.includes(finding.id);
      });
    const said: string = JSON.stringify([facts.datastoreErrors, findings]);

    expect(facts.datastoreErrors).toHaveLength(3);
    expect(findings).toHaveLength(3);
    expect(said).not.toContain("hunter2");
    expect(said).not.toMatch(/postgres:\/\/|redis:\/\/|default:/);
  });

  test("the default readers: ClickHouse's ping is a query, handed the deadline's signal, whose error is thrown", async () => {
    type Asked = { query: string; format?: string; abort_signal?: AbortSignal };
    const asked: Array<Asked> = [];
    const controller: AbortController = new AbortController();

    jest.spyOn(ClickhouseAppInstance, "getDataSource").mockReturnValue({
      query: async (args: Asked): Promise<{ json: () => Promise<unknown> }> => {
        asked.push(args);

        return {
          json: async (): Promise<unknown> => {
            return { data: [{ "1": 1 }] };
          },
        };
      },
    } as unknown as ReturnType<typeof ClickhouseAppInstance.getDataSource>);

    await expect(
      DEFAULT_INSTALLATION_HEALTH_READERS.isClickhouseConnected(
        controller.signal,
      ),
    ).resolves.toBe(true);
    expect(asked).toEqual([
      { query: "SELECT 1", format: "JSON", abort_signal: controller.signal },
    ]);

    // A wrong password: thrown, for the doctor to say why.
    jest.spyOn(ClickhouseAppInstance, "getDataSource").mockReturnValue({
      query: async (): Promise<never> => {
        throw Object.assign(
          new Error(
            "default: Authentication failed: password is incorrect, or there is no user with such name.",
          ),
          { code: "516", type: "AUTHENTICATION_FAILED" },
        );
      },
    } as unknown as ReturnType<typeof ClickhouseAppInstance.getDataSource>);

    await expect(
      DEFAULT_INSTALLATION_HEALTH_READERS.isClickhouseConnected(),
    ).rejects.toThrow("Authentication failed");
  });

  test("the default readers: OneUptime's pool is the primary's, with how many connections it may open", () => {
    jest.spyOn(PostgresAppInstance, "readPoolSnapshots").mockReturnValue([
      { role: "replica", total: 3, idle: 3, waiting: 0 },
      { role: "primary", total: 50, idle: 0, waiting: 2 },
    ]);

    expect(DEFAULT_INSTALLATION_HEALTH_READERS.postgresPool!()).toEqual({
      max: MaxPostgresConnections,
      total: 50,
      idle: 0,
      waiting: 2,
    });

    jest.spyOn(PostgresAppInstance, "readPoolSnapshots").mockReturnValue([]);

    expect(DEFAULT_INSTALLATION_HEALTH_READERS.postgresPool!()).toBeNull();
  });

  /*
   * Valkey's counters count from its start (#12769): the default reader
   * keeps a reading of them in Valkey, and says what they grew by since
   * the last, with Valkey's uptime and run, so the findings speak of what
   * it evicted and refused lately.
   */
  test("the default readers: Valkey's evictions and refused connections, with what they grew by since its last reading", async () => {
    const stored: Map<string, string> = new Map<string, string>();
    let info: string = "";
    const valkey: Record<string, unknown> = {
      status: "ready",
      info: async (): Promise<string> => {
        return info;
      },
      call: async (): Promise<Array<string>> => {
        return ["maxclients", "10000"];
      },
      get: async (key: string): Promise<string | null> => {
        return stored.get(key) ?? null;
      },
      set: async (key: string, value: string): Promise<string> => {
        stored.set(key, value);
        return "OK";
      },
      expire: async (): Promise<number> => {
        return 1;
      },
    };
    const infoAt: (uptime: number, evicted: number) => string = (
      uptime: number,
      evicted: number,
    ): string => {
      return [
        "run_id:run-1",
        `uptime_in_seconds:${uptime}`,
        "maxmemory_policy:noeviction",
        `evicted_keys:${evicted}`,
        "rejected_connections:4",
      ].join("\r\n");
    };

    jest
      .spyOn(Redis, "getClient")
      .mockReturnValue(valkey as unknown as ReturnType<typeof Redis.getClient>);
    jest.spyOn(Redis, "isConnected").mockReturnValue(true);

    info = infoAt(86400, 8000);

    expect(
      await DEFAULT_INSTALLATION_HEALTH_READERS.valkeyHealth!(),
    ).toMatchObject({
      evictedKeys: 8000,
      rejectedConnections: 4,
      uptimeInSeconds: 86400,
      runId: "run-1",
      // The first reading: nothing to measure from.
      counterWindow: null,
    });

    info = infoAt(86400 + 300, 8120);

    expect(
      await DEFAULT_INSTALLATION_HEALTH_READERS.valkeyHealth!(),
    ).toMatchObject({
      evictedKeys: 8120,
      counterWindow: {
        seconds: 300,
        evictedKeys: 120,
        rejectedConnections: 0,
      },
    });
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

  /*
   * The support bundle (#12797): the Admin Dashboard's download, and the
   * same bundle for `npm run doctor -- --bundle` and `diagnose.sh --bundle`,
   * with the cluster key, as the doctor's POST takes it.
   */
  test("the support bundle answers the Admin Dashboard's GET and the command-line bundles' POST, each behind its one check", () => {
    const layers: Array<RouteLayer> = (
      AdminHealthRouter as unknown as { stack: Array<RouteLayer> }
    ).stack.filter((layer: RouteLayer): boolean => {
      return layer.route?.path === "/support-bundle";
    });

    expect(
      layers.map((layer: RouteLayer): Record<string, boolean> => {
        return layer.route?.methods || {};
      }),
    ).toEqual([{ get: true }, { post: true }]);
    expect(
      layers.map((layer: RouteLayer): Array<unknown> => {
        return (layer.route?.stack || []).map(
          (handler: { handle: unknown }): unknown => {
            return handler.handle;
          },
        );
      }),
    ).toEqual([
      [
        MasterAdminAuthorization.isAuthorizedMasterAdminOrMasterApiKeyMiddleware,
        expect.any(Function),
      ],
      [
        ClusterKeyAuthorization.isAuthorizedServiceMiddleware,
        expect.any(Function),
      ],
    ]);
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
      scheduled: 0,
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

    // Each limit, its last 30 days and when it runs out (#12799).
    expect(body).toHaveProperty("capacity");
    expect(body).toHaveProperty("visitorAddresses");
    // The outbound proxy and what goes directly (#12973).
    expect(body).toHaveProperty("outboundProxy.isSet");
    expect(body).toHaveProperty("outboundProxy.directWhateverNoProxySays");
    // The certificate authorities of your own it trusts (#12974).
    expect(body).toHaveProperty("trustedCaCertificates.isSet");
    expect(body).toHaveProperty("trustedCaCertificates.certificates");
    expect(body).toHaveProperty("globalProbesBehind");
    expect(body).toHaveProperty("probeWorkRefusals");
    expect(body).toHaveProperty("probeFleetDiagnostics");
    expect(body).toHaveProperty("postgresSessionDiagnostics");
    expect(body).toHaveProperty("postgresReadReplica");
    expect(body).toHaveProperty("tlsCertificates");
    // Every server process (#12763): none read while Valkey is away.
    expect(body["processes"]).toBe(null);
    expect(body).toHaveProperty("configWarnings");
    expect(Array.isArray(body["configWarnings"])).toBe(true);
    // PostgreSQL does not answer: the record cannot be read, and says so.
    expect(body).toHaveProperty("doctorHistory", null);
  });

  test("GET /support-bundle: the messages it holds keep their words, the word after a keyword too, with the secret out (#13393)", async () => {
    signInAs(session(true));
    jest.spyOn(Redis, "isConnected").mockReturnValue(false);
    jest.spyOn(Queue, "getQueueStats").mockResolvedValue({
      waiting: 0,
      active: 0,
      completed: 0,
      failed: 0,
      delayed: 0,
      scheduled: 0,
      repeatable: 0,
      total: 0,
    });
    jest.spyOn(Queue, "getFailedJobsWithDetails").mockResolvedValue([]);
    // The certificates are read only while PostgreSQL is connected: one that refuses every query.
    jest.spyOn(PostgresAppInstance, "getDataSource").mockReturnValue({
      query: async (): Promise<never> => {
        throw new Error("connect ECONNREFUSED 127.0.0.1:5432");
      },
    } as unknown as ReturnType<typeof PostgresAppInstance.getDataSource>);
    jest.spyOn(PostgresAppInstance, "getSessionDiagnostics").mockReturnValue({
      checkedAt: "2026-12-04T12:00:00.000Z",
      lockTimeout: null,
      lockTimeoutMs: null,
      expectedLockTimeoutMs: null,
      lockTimeoutStripped: false,
      jit: null,
      expectedJitOff: false,
      jitStripped: false,
      statementTimeout: null,
      statementTimeoutMs: null,
      expectedStatementTimeoutMs: null,
      statementTimeoutStripped: false,
      startupParametersStripped: false,
      warnings: [MESSAGE_WITH_A_SECRET],
      error: MESSAGE_WITH_A_SECRET,
    });
    jest
      .spyOn(PostgresAppInstance, "checkReadReplicaStatus")
      .mockResolvedValue({
        configured: true,
        connected: false,
        error: MESSAGE_WITH_A_SECRET,
        checkedAt: "2026-12-04T12:00:00.000Z",
      });
    jest
      .spyOn(PostgresAppInstance, "getReadReplicaFallbackStats")
      .mockReturnValue({
        fallbackCount: 1,
        lastError: MESSAGE_WITH_A_SECRET,
        lastFallbackAt: "2026-12-04T12:00:00.000Z",
      });
    const host: Awaited<
      ReturnType<typeof GreenlockUtil.getPrimaryHostTlsCertificateDiagnostic>
    > = {
      domain: "oneuptime.example.com",
      isPrimaryHost: true,
      expiresAt: new Date("2026-12-01T00:00:00.000Z"),
      daysUntilExpiry: -3,
      status: "expired",
      recentOrderFailures: 4,
      lastOrderError: MESSAGE_WITH_A_SECRET,
    };
    jest
      .spyOn(GreenlockUtil, "getTlsCertificateExpirySummary")
      .mockResolvedValue({
        checkedAt: new Date("2026-12-04T12:00:00.000Z"),
        warningThresholdDays: 14,
        repeatedFailureThreshold: 3,
        totalCertificates: 1,
        healthyCount: 0,
        expiringSoonCount: 0,
        expiredCount: 1,
        repeatedFailureCount: 1,
        primaryHostDomain: "oneuptime.example.com",
        primaryHostCertificate: host!,
        primaryHostNotIssued: {
          domain: "oneuptime.example.com",
          recentOrderFailures: 2,
          lastOrderError: MESSAGE_WITH_A_SECRET,
        },
        expired: [host!],
        expiringSoon: [],
        repeatedFailures: [host!],
      });

    const response: globalThis.Response = await fetch(
      `${baseUrl}/api/admin/health/support-bundle`,
      { method: "GET" },
    );
    const body: JSONObject = (await response.json()) as JSONObject;

    expect(response.status).toBe(200);
    expect(body["postgresSessionDiagnostics"]).toMatchObject({
      warnings: [MESSAGE_WITH_A_SECRET_SCRUBBED],
      error: MESSAGE_WITH_A_SECRET_SCRUBBED,
    });
    expect(body["postgresReadReplica"]).toMatchObject({
      error: MESSAGE_WITH_A_SECRET_SCRUBBED,
      fallbacks: { lastError: MESSAGE_WITH_A_SECRET_SCRUBBED },
    });
    expect(body["tlsCertificates"]).toMatchObject({
      primaryHostCertificate: {
        lastOrderError: MESSAGE_WITH_A_SECRET_SCRUBBED,
      },
      primaryHostNotIssued: { lastOrderError: MESSAGE_WITH_A_SECRET_SCRUBBED },
      expired: [{ lastOrderError: MESSAGE_WITH_A_SECRET_SCRUBBED }],
    });
    expect(JSON.stringify(body)).not.toContain("hunter2");
  });

  /*
   * THE ANSWER THE WORKERS KEPT, AND THE RECORD OF WHAT NEEDED ATTENTION
   * (#12786). A GET is served the answer the Workers checked in the last 5
   * minutes, so loading OneUptime Health asks no datastore; Re-check
   * (?live=true) and an older answer check again. A POST - `npm run doctor`,
   * diagnose.sh - always checks live.
   */
  describe("the answer the Workers kept", () => {
    const kept: (secondsAgo: number) => string = (
      secondsAgo: number,
    ): string => {
      const answer: InstallationHealthAnswer = InstallationHealthUtil.getAnswer(
        {
          facts: {
            isPostgresConnected: true,
            isClickhouseConnected: true,
            isValkeyConnected: true,
            migrations: { pending: 0, failure: null },
            clickhouseDisks: [],
            queues: [],
            globalProbesBehind: [],
            version: {
              current: "18.1.0",
              latest: "18.2.0",
              isUpdateAvailable: true,
              isUpdateCheckDisabled: false,
            },
            serverSetup: null,
          },
          addressProof: null,
          checkedAt: new Date(Date.now() - secondsAgo * 1000).toISOString(),
        },
      );

      return JSON.stringify(answer);
    };

    let setString: SpyInstance<typeof GlobalCache.setString>;

    beforeEach(() => {
      setString = jest
        .spyOn(GlobalCache, "setString")
        .mockResolvedValue(undefined);
    });

    test("GET is served the answer kept in the last 5 minutes, and asks no datastore again", async () => {
      signInAs(session(true));
      jest.spyOn(GlobalCache, "getString").mockResolvedValue(kept(60));

      const result: Asked = await ask("GET", {});

      expect(result.status).toBe(200);
      expect(findingIds(result.answer)).toEqual([
        InstallationHealthFindingId.UpdateAvailable,
      ]);
      expect(setString).not.toHaveBeenCalled();
    });

    test("an answer kept more than 5 minutes ago is not served: the Workers stopped, and it checks live", async () => {
      signInAs(session(true));
      jest.spyOn(GlobalCache, "getString").mockResolvedValue(kept(6 * 60));

      const result: Asked = await ask("GET", {});

      expect(findingIds(result.answer)).toEqual(EVERY_DATASTORE_DOWN);
      // Kept for the next reader, without a proof.
      expect(setString).toHaveBeenCalledTimes(1);
      expect(
        JSON.parse(setString.mock.calls[0]![2] as string)["addressProof"],
      ).toBe(null);
    });

    test("Re-check (?live=true) checks again, unless the answer is seconds old", async () => {
      signInAs(session(true));
      jest.spyOn(GlobalCache, "getString").mockResolvedValue(kept(60));

      expect(findingIds((await ask("GET", {}, "?live=true")).answer)).toEqual(
        EVERY_DATASTORE_DOWN,
      );

      jest.spyOn(GlobalCache, "getString").mockResolvedValue(kept(5));

      expect(findingIds((await ask("GET", {}, "?live=true")).answer)).toEqual([
        InstallationHealthFindingId.UpdateAvailable,
      ]);
    });

    test("where the Admin Dashboard was opened (#12777) is said on the answer kept too, and never kept with it", async () => {
      signInAs(session(true));
      jest.spyOn(GlobalCache, "getString").mockResolvedValue(kept(60));
      const openedAt: string = `?openedAt=${encodeURIComponent(
        "https://elsewhere.example.com:8443",
      )}`;

      expect(findingIds((await ask("GET", {}, openedAt)).answer)).toEqual([
        InstallationHealthFindingId.UpdateAvailable,
        InstallationHealthFindingId.AddressMismatch,
      ]);
      expect(setString).not.toHaveBeenCalled();

      // Checked live, it is kept for the next reader, who may have opened it elsewhere, without it.
      expect(
        findingIds((await ask("GET", {}, `${openedAt}&live=true`)).answer),
      ).toEqual([
        ...EVERY_DATASTORE_DOWN,
        InstallationHealthFindingId.AddressMismatch,
      ]);
      expect(setString).toHaveBeenCalledTimes(1);
      expect(
        findingIds(
          InstallationHealthUtil.parseAnswer(
            JSON.parse(setString.mock.calls[0]![2] as string) as JSONObject,
          ),
        ),
      ).toEqual(EVERY_DATASTORE_DOWN);
    });

    test("POST always checks live, with its proof, whatever was kept", async () => {
      jest.spyOn(GlobalCache, "getString").mockResolvedValue(kept(5));

      const result: Asked = await ask(
        "POST",
        ClusterKeyAuthorization.getClusterKeyHeaders(),
      );

      expect(findingIds(result.answer)).toEqual(EVERY_DATASTORE_DOWN);
      expect(result.answer!.addressProof).toBe("nonce.signature");
    });
  });

  describe("GET /findings-history", () => {
    const PERIOD: InstallationHealthHistoryPeriod = {
      findingKey: "queue-backlog",
      kind: "queue-backlog",
      level: InstallationHealthLevel.Fix,
      lastLevel: InstallationHealthLevel.Fix,
      openedAt: new Date(Date.now() - 7 * 60 * 60 * 1000).toISOString(),
      lastSeenAt: new Date(Date.now() - 6.8 * 60 * 60 * 1000).toISOString(),
      clearedAt: new Date(Date.now() - 6.7 * 60 * 60 * 1000).toISOString(),
      closedAt: new Date(Date.now() - 6.7 * 60 * 60 * 1000).toISOString(),
      checkCount: 4,
      finding: {
        id: "queue-backlog",
        level: InstallationHealthLevel.Fix,
        title: "Background jobs",
        words: "Jobs are waiting.",
        fix: null,
        values: {},
        adminPath: null,
        guidePath: null,
        sentence: "Jobs are waiting.",
        fixSentence: null,
      },
      worstFinding: {
        id: "queue-backlog",
        level: InstallationHealthLevel.Fix,
        title: "Background jobs",
        words: "Jobs are waiting.",
        fix: null,
        values: {},
        adminPath: null,
        guidePath: null,
        sentence: "Jobs are waiting.",
        fixSentence: null,
      },
    };

    // What changed on the server (#12800): a settings save, and an upgrade.
    const ADMIN_ID: string = ObjectID.generate().toString();
    const CHANGES: Array<InstanceChangeEventRead> = [
      {
        id: "change-2",
        kind: InstanceChangeKind.SettingsChanged,
        occurredAt: new Date(Date.now() - 7.5 * 60 * 60 * 1000),
        appVersion: "18.2.0",
        actorUserId: ADMIN_ID,
        summary: "Server settings saved: smtpHost.",
        metadata: { fields: [{ name: "smtpHost", title: "SMTP Host" }] },
      },
      {
        id: "change-1",
        kind: InstanceChangeKind.VersionChanged,
        occurredAt: new Date(Date.now() - 8 * 60 * 60 * 1000),
        appVersion: "18.2.0",
        actorUserId: null,
        summary: "The version changed from 18.1.0 to 18.2.0.",
        metadata: { fromVersion: "18.1.0" },
      },
    ];

    let readEvents: SpyInstance<typeof InstanceChangeEventService.readEvents>;
    let findUsers: SpyInstance<typeof UserService.findBy>;

    const askHistory: (
      headers: Record<string, string>,
      query?: string,
    ) => Promise<{ status: number; body: JSONObject }> = async (
      headers: Record<string, string>,
      query: string = "",
    ): Promise<{ status: number; body: JSONObject }> => {
      const response: globalThis.Response = await fetch(
        `${baseUrl}/api/admin/health/findings-history${query}`,
        { method: "GET", headers },
      );

      return {
        status: response.status,
        body: (await response.json()) as JSONObject,
      };
    };

    beforeEach(() => {
      jest
        .spyOn(InstanceHealthFindingPeriodService, "readPeriods")
        .mockResolvedValue([PERIOD]);
      jest.spyOn(InstanceHealthCheckRunService, "readRuns").mockResolvedValue({
        samples: [
          {
            checkedAt: new Date(Date.now() - 2 * 60 * 1000),
            fixCount: 0,
            warnCount: 0,
            isComplete: true,
          },
        ],
        firstCheckAt: new Date(Date.now() - 40 * 24 * 60 * 60 * 1000),
        lastCheckAt: new Date(Date.now() - 2 * 60 * 1000),
      });
      readEvents = jest
        .spyOn(InstanceChangeEventService, "readEvents")
        .mockResolvedValue(CHANGES);
      findUsers = jest
        .spyOn(UserService, "findBy")
        .mockResolvedValue([
          Object.assign(new User(), { _id: ADMIN_ID, name: "Ada Admin" }),
        ]);
    });

    test("as a master admin: the record of the days asked, counted in the reader's zone", async () => {
      signInAs(session(true));

      const result: { status: number; body: JSONObject } = await askHistory(
        {},
        "?days=7&timezone=Asia%2FKolkata",
      );

      expect(result.status).toBe(200);

      const history: InstallationHealthHistoryAnswer | null =
        parseInstallationHealthHistoryAnswer(result.body);

      expect(history).not.toBeNull();
      expect(history!.timezone).toBe("Asia/Kolkata");
      expect(history!.days).toHaveLength(7);
      expect(history!.isRecording).toBe(true);
      expect(history!.periods).toEqual([PERIOD]);
    });

    test("with what changed on the server, and the 2 hours before, whoever saved settings named (#12800)", async () => {
      signInAs(session(true));

      const result: { status: number; body: JSONObject } = await askHistory(
        {},
        "?days=7",
      );
      const history: InstallationHealthHistoryAnswer | null =
        parseInstallationHealthHistoryAnswer(result.body);

      expect(
        history!.changes.map((change: InstanceChange): Array<unknown> => {
          return [change.id, change.kind, change.actorName];
        }),
      ).toEqual([
        ["change-2", InstanceChangeKind.SettingsChanged, "Ada Admin"],
        ["change-1", InstanceChangeKind.VersionChanged, null],
      ]);
      expect(history!.changes[0]!.actorUserId).toBe(ADMIN_ID);
      expect(history!.changes[0]!.fields).toEqual([
        { name: "smtpHost", title: "SMTP Host" },
      ]);
      expect(history!.changes[1]!.fromVersion).toBe("18.1.0");

      // Read from 2 hours before the first day asked.
      const asked: { from: Date; to: Date } = readEvents.mock.calls[0]![0];

      expect(new Date(history!.from).getTime() - asked.from.getTime()).toBe(
        2 * 60 * 60 * 1000,
      );
    });

    test("what changed that cannot be read leaves the rest of the record", async () => {
      signInAs(session(true));
      readEvents.mockRejectedValue(new Error("relation does not exist"));
      jest.spyOn(logger, "warn").mockImplementation(() => {
        return undefined as never;
      });

      const result: { status: number; body: JSONObject } = await askHistory({});
      const history: InstallationHealthHistoryAnswer | null =
        parseInstallationHealthHistoryAnswer(result.body);

      expect(result.status).toBe(200);
      expect(history!.periods).toEqual([PERIOD]);
      expect(history!.changes).toEqual([]);
    });

    test("with the master API key too; 30 days and UTC unless asked", async () => {
      const result: { status: number; body: JSONObject } = await askHistory({
        apikey: MASTER_API_KEY,
      });

      expect(result.status).toBe(200);
      expect(result.body["timezone"]).toBe("UTC");
      expect((result.body["days"] as JSONArray).length).toBe(30);
    });

    test("is refused to anyone who is not a master admin", async () => {
      signInAs(session(false));

      expect((await askHistory({})).status).toBe(422);
      expect(
        (await askHistory(ClusterKeyAuthorization.getClusterKeyHeaders()))
          .status,
      ).toBe(422);
    });

    test("the support bundle carries the last 30 days of it, in UTC (#12796)", async () => {
      signInAs(session(true));
      jest.spyOn(Redis, "isConnected").mockReturnValue(false);
      jest.spyOn(Queue, "getQueueStats").mockResolvedValue({
        waiting: 0,
        active: 0,
        completed: 0,
        failed: 0,
        delayed: 0,
        scheduled: 0,
        repeatable: 0,
        total: 0,
      });
      jest.spyOn(Queue, "getFailedJobsWithDetails").mockResolvedValue([]);

      const response: globalThis.Response = await fetch(
        `${baseUrl}/api/admin/health/support-bundle`,
        { method: "GET" },
      );
      const body: JSONObject = (await response.json()) as JSONObject;
      const history: InstallationHealthHistoryAnswer | null =
        parseInstallationHealthHistoryAnswer(body["doctorHistory"]);

      expect(history).not.toBeNull();
      expect(history!.timezone).toBe("UTC");
      expect(history!.days).toHaveLength(30);
      expect(history!.periods).toEqual([PERIOD]);

      // What changed too, whoever saved settings by their id alone: the bundle leaves the server (#12800).
      expect(
        history!.changes.map((change: InstanceChange): Array<unknown> => {
          return [change.id, change.actorUserId, change.actorName];
        }),
      ).toEqual([
        ["change-2", ADMIN_ID, null],
        ["change-1", null, null],
      ]);
      expect(findUsers).not.toHaveBeenCalled();
    });
  });

  // `npm run doctor -- --bundle` and `diagnose.sh --bundle` (#12797).
  test("POST /support-bundle, with the cluster key: the same bundle, with the doctor's findings", async () => {
    jest.spyOn(Redis, "isConnected").mockReturnValue(false);
    jest.spyOn(Queue, "getQueueStats").mockResolvedValue({
      waiting: 0,
      active: 0,
      completed: 0,
      failed: 0,
      delayed: 0,
      scheduled: 0,
      repeatable: 0,
      total: 0,
    });
    jest.spyOn(Queue, "getFailedJobsWithDetails").mockResolvedValue([]);

    const response: globalThis.Response = await fetch(
      `${baseUrl}/api/admin/health/support-bundle`,
      {
        method: "POST",
        headers: ClusterKeyAuthorization.getClusterKeyHeaders(),
      },
    );
    const body: JSONObject = (await response.json()) as JSONObject;

    expect(response.status).toBe(200);
    expect(
      InstallationHealthUtil.parseAnswer(body["doctor"])!.findings.map(
        (finding: { id: string }): string => {
          return finding.id;
        },
      ),
    ).toEqual(EVERY_DATASTORE_DOWN);
    expect(body).toHaveProperty("configWarnings");
    expect(body).toHaveProperty("postgresSessionDiagnostics");
  });

  test("POST /support-bundle without the key, or with a wrong one, is refused, a master admin's session and the master API key too", async () => {
    signInAs(session(true));

    const refusals: Array<{ status: number; message: unknown }> = [];

    for (const headers of [
      {},
      { apikey: MASTER_API_KEY },
      { clusterkey: "not-the-key" },
      { clusterkey: "please-change-this-to-random-value" },
    ] as Array<Record<string, string>>) {
      const response: globalThis.Response = await fetch(
        `${baseUrl}/api/admin/health/support-bundle`,
        { method: "POST", headers },
      );

      refusals.push({
        status: response.status,
        message: ((await response.json()) as JSONObject)["message"],
      });
    }

    expect(refusals).toEqual([
      { status: 400, message: CLUSTER_KEY_NOT_FOUND_MESSAGE },
      { status: 400, message: CLUSTER_KEY_NOT_FOUND_MESSAGE },
      { status: 400, message: INVALID_CLUSTER_KEY_MESSAGE },
      { status: 400, message: SHIPPED_CLUSTER_KEY_MESSAGE },
    ]);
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
      return { totalConnections: 92, maxConnections: 100 };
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

  test("the custom channels that are on are read while PostgreSQL answers; null when it does not, or the read fails (#12943)", async () => {
    jest.spyOn(logger, "error").mockImplementation((): void => {
      return undefined;
    });

    try {
      let calls: number = 0;
      const failing: CustomChannelHealthFact = {
        id: "c4a10000-0000-4000-8000-000000000001",
        name: "CorpoApp",
        pagesEveryone: true,
        state: CustomChannelHealthState.Failing,
        lastDeliveredAt: null,
        failingSince: "2026-12-04T08:12:00.000Z",
        failure: CustomChannelFailure.HttpStatus,
        statusCode: 503,
        reason: "HTTP 503",
      };
      const customChannels: NonNullable<
        InstallationHealthReaders["customChannels"]
      > = async () => {
        calls += 1;
        return [failing];
      };

      const facts: InstallationHealthFacts = await getInstallationHealthFacts(
        readers({ customChannels: customChannels }),
      );

      expect(facts.customChannels).toEqual([failing]);
      expect(
        InstallationHealthUtil.evaluate(facts).some(
          (finding: { id: string }): boolean => {
            return finding.id === `custom-channel-failing-${failing.id}`;
          },
        ),
      ).toBe(true);

      calls = 0;

      const down: InstallationHealthFacts = await getInstallationHealthFacts(
        readers({
          isPostgresConnected: async (): Promise<boolean> => {
            return false;
          },
          customChannels: customChannels,
        }),
      );

      expect(calls).toBe(0);
      expect(down.customChannels).toBeNull();

      const broken: InstallationHealthFacts = await getInstallationHealthFacts(
        readers({
          customChannels: async (): Promise<never> => {
            throw new Error("reader exploded");
          },
        }),
      );

      expect(broken.customChannels).toBeNull();
      expect(broken.isPostgresConnected).toBe(true);

      // A reader that does not ask says nothing of them.
      expect(
        (await getInstallationHealthFacts(readers())).customChannels,
      ).toBeNull();
    } finally {
      jest.restoreAllMocks();
    }
  });

  test("how every project's on-call pages went is read while Valkey answers; not asked when it does not, and named as not checked when the read fails (#12948)", async () => {
    jest.spyOn(logger, "error").mockImplementation((): void => {
      return undefined;
    });

    try {
      let calls: number = 0;
      const failing: NotificationDeliveryFacts = {
        onCallPagesLastHour: {
          sent: 2,
          failed: 10,
          notSent: 0,
          delivered: 0,
          undelivered: 0,
          answered: 0,
          notAnswered: 0,
        },
        onCallFailuresLastHour: [
          {
            channel: NotificationDeliveryLedgerChannel.SMS,
            reason: "twilio:20003",
            count: 10,
          },
        ],
        policyRunsNotStartedLastHour: 0,
      };
      const notificationDelivery: NonNullable<
        InstallationHealthReaders["notificationDelivery"]
      > = async () => {
        calls += 1;
        return failing;
      };

      const facts: InstallationHealthFacts = await getInstallationHealthFacts(
        readers({ notificationDelivery: notificationDelivery }),
      );

      expect(facts.notificationDelivery).toEqual(failing);
      expect(findingIdsOf(facts)).toContain(
        InstallationHealthFindingId.OnCallPagesFailing,
      );

      calls = 0;

      const down: InstallationHealthFacts = await getInstallationHealthFacts(
        readers({
          isValkeyConnected: async (): Promise<boolean> => {
            return false;
          },
          notificationDelivery: notificationDelivery,
        }),
      );

      expect(calls).toBe(0);
      expect(down.notificationDelivery).toBeNull();
      expect(down.unchecked).toContainEqual({
        check: InstallationHealthCheck.NotificationDelivery,
        reason: InstallationHealthUncheckedReason.DatastoreDown,
        datastore: InstallationHealthCheck.Valkey,
      });

      const broken: InstallationHealthFacts = await getInstallationHealthFacts(
        readers({
          notificationDelivery: async (): Promise<never> => {
            throw new Error(
              "Valkey did not answer with the notification counts.",
            );
          },
        }),
      );

      // Never read as all right (#12759): named, with why.
      expect(broken.notificationDelivery).toBeNull();
      expect(broken.unchecked).toContainEqual({
        check: InstallationHealthCheck.NotificationDelivery,
        reason: InstallationHealthUncheckedReason.Failed,
        error: "Valkey did not answer with the notification counts.",
      });
      expect(findingIdsOf(broken)).toEqual(["unchecked-notification-delivery"]);
      expect(InstallationHealthUtil.evaluate(broken)[0]!.adminPath).toBe(
        "/admin/health/delivery",
      );
      expect(InstallationHealthUtil.getChecked(broken)).not.toContain(
        InstallationHealthCheck.NotificationDelivery,
      );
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

  test("readPrimaryHostTlsCertificateIssues only checks the primary host certificate, ignoring custom domains and healthy certs (#13012)", async () => {
    const fakeDataSource: unknown = {};
    jest
      .spyOn(PostgresAppInstance, "getDataSource")
      .mockReturnValue(fakeDataSource as never);

    const summarySpy: SpyInstance<
      typeof GreenlockUtil.getTlsCertificateExpirySummary
    > = jest.spyOn(GreenlockUtil, "getTlsCertificateExpirySummary");

    // 1. Primary host has no ACME certificate (e.g. external TLS): empty list.
    const primarySpy: SpyInstance<
      typeof GreenlockUtil.getPrimaryHostTlsCertificateDiagnostic
    > = jest
      .spyOn(GreenlockUtil, "getPrimaryHostTlsCertificateDiagnostic")
      .mockResolvedValueOnce(null);

    expect(await readPrimaryHostTlsCertificateIssues()).toEqual([]);
    expect(summarySpy).not.toHaveBeenCalled();

    // 2. Primary host certificate is healthy with fewer than 3 failures: empty list.
    primarySpy.mockResolvedValueOnce({
      domain: "oneuptime.example.com",
      isPrimaryHost: true,
      expiresAt: new Date("2027-03-01T00:00:00.000Z"),
      daysUntilExpiry: 60,
      status: "healthy",
      recentOrderFailures: 2,
    });

    expect(await readPrimaryHostTlsCertificateIssues()).toEqual([]);

    // 3. Primary host certificate expired: reported with isPrimaryHost: true and scrubbed error.
    primarySpy.mockResolvedValueOnce({
      domain: "oneuptime.example.com",
      isPrimaryHost: true,
      expiresAt: new Date("2026-12-01T00:00:00.000Z"),
      daysUntilExpiry: -3,
      status: "expired",
      recentOrderFailures: 4,
      lastOrderError:
        "ACME challenge failed against postgres://user:topsecret@db:5432/app",
    });

    const issues: Awaited<
      ReturnType<typeof readPrimaryHostTlsCertificateIssues>
    > = await DEFAULT_INSTALLATION_HEALTH_READERS.tlsCertificateIssues!();

    expect(issues).toHaveLength(1);
    expect(issues![0]).toMatchObject({
      domain: "oneuptime.example.com",
      isPrimaryHost: true,
      status: "expired",
      daysUntilExpiry: -3,
      recentOrderFailures: 4,
    });
    expect(issues![0]!.lastOrderError).not.toContain("topsecret");
    expect(summarySpy).not.toHaveBeenCalled();

    // 4. Primary host healthy but >= 3 repeated renewal failures: reported.
    primarySpy.mockResolvedValueOnce({
      domain: "oneuptime.example.com",
      isPrimaryHost: true,
      expiresAt: new Date("2027-02-01T00:00:00.000Z"),
      daysUntilExpiry: 40,
      status: "healthy",
      recentOrderFailures: 3,
      lastOrderError: "CAA record forbids Let's Encrypt",
    });

    const failingIssues: Awaited<
      ReturnType<typeof readPrimaryHostTlsCertificateIssues>
    > = await readPrimaryHostTlsCertificateIssues();

    expect(failingIssues).toHaveLength(1);
    expect(failingIssues![0]!.recentOrderFailures).toBe(3);

    // 5. Postgres disconnected: returns null without calling Greenlock.
    jest.spyOn(PostgresAppInstance, "getDataSource").mockReturnValue(null);
    expect(await readPrimaryHostTlsCertificateIssues()).toBeNull();
  });

  test("readPrimaryHostTlsCertificateIssues says HOST's first certificate was never issued (#12970), and gives each issue the cause of its last failed order (#12969)", async () => {
    jest
      .spyOn(PostgresAppInstance, "getDataSource")
      .mockReturnValue({} as never);
    const primarySpy: SpyInstance<
      typeof GreenlockUtil.getPrimaryHostTlsCertificateDiagnostic
    > = jest
      .spyOn(GreenlockUtil, "getPrimaryHostTlsCertificateDiagnostic")
      .mockResolvedValueOnce(null);
    const notIssuedSpy: SpyInstance<
      typeof GreenlockUtil.getPrimaryHostTlsCertificateNotIssued
    > = jest
      .spyOn(GreenlockUtil, "getPrimaryHostTlsCertificateNotIssued")
      .mockResolvedValueOnce({
        domain: "oneuptime.example.com",
        recentOrderFailures: 2,
        lastOrderError:
          "CAA record forbids Let's Encrypt, from postgres://user:topsecret@db:5432/app",
        lastOrderCause: CertificateOrderFailureCause.Caa,
      });

    const notIssued: Awaited<
      ReturnType<typeof readPrimaryHostTlsCertificateIssues>
    > = await readPrimaryHostTlsCertificateIssues();

    expect(notIssued).toHaveLength(1);
    expect(notIssued![0]).toMatchObject({
      domain: "oneuptime.example.com",
      isPrimaryHost: true,
      status: "not_issued",
      daysUntilExpiry: 0,
      recentOrderFailures: 2,
      lastOrderCause: CertificateOrderFailureCause.Caa,
    });
    expect(notIssued![0]!.lastOrderError).not.toContain("topsecret");

    // A certificate HOST has: the not-issued check is not asked.
    primarySpy.mockResolvedValueOnce({
      domain: "oneuptime.example.com",
      isPrimaryHost: true,
      expiresAt: new Date("2026-12-01T00:00:00.000Z"),
      daysUntilExpiry: -3,
      status: "expired",
      recentOrderFailures: 4,
      lastOrderError: "Timeout during connect (likely firewall problem)",
      lastOrderCause: CertificateOrderFailureCause.Connection,
    });

    const expired: Awaited<
      ReturnType<typeof readPrimaryHostTlsCertificateIssues>
    > = await readPrimaryHostTlsCertificateIssues();

    expect(expired![0]).toMatchObject({
      status: "expired",
      lastOrderCause: CertificateOrderFailureCause.Connection,
    });
    expect(notIssuedSpy).toHaveBeenCalledTimes(1);
  });

  test("a setting's warning and HOST's certificate's last failed order keep their words, the word after a keyword too, with the secret out (#13393)", async () => {
    expect(
      getRedactedConfigWarnings([
        {
          envVar: "DATABASE_PORT",
          rawValue: "5432x",
          fallbackValue: 5432,
          reason: "not_a_number",
          message: MESSAGE_WITH_A_SECRET,
        },
      ]),
    ).toEqual([
      expect.objectContaining({ message: MESSAGE_WITH_A_SECRET_SCRUBBED }),
    ]);

    try {
      jest
        .spyOn(PostgresAppInstance, "getDataSource")
        .mockReturnValue({} as never);
      const primarySpy: SpyInstance<
        typeof GreenlockUtil.getPrimaryHostTlsCertificateDiagnostic
      > = jest
        .spyOn(GreenlockUtil, "getPrimaryHostTlsCertificateDiagnostic")
        .mockResolvedValueOnce(null);
      jest
        .spyOn(GreenlockUtil, "getPrimaryHostTlsCertificateNotIssued")
        .mockResolvedValueOnce({
          domain: "oneuptime.example.com",
          recentOrderFailures: 2,
          lastOrderError: MESSAGE_WITH_A_SECRET,
        });

      expect((await readPrimaryHostTlsCertificateIssues())![0]).toMatchObject({
        status: "not_issued",
        lastOrderError: MESSAGE_WITH_A_SECRET_SCRUBBED,
      });

      primarySpy.mockResolvedValueOnce({
        domain: "oneuptime.example.com",
        isPrimaryHost: true,
        expiresAt: new Date("2026-12-01T00:00:00.000Z"),
        daysUntilExpiry: -3,
        status: "expired",
        recentOrderFailures: 4,
        lastOrderError: MESSAGE_WITH_A_SECRET,
      });

      expect((await readPrimaryHostTlsCertificateIssues())![0]).toMatchObject({
        status: "expired",
        lastOrderError: MESSAGE_WITH_A_SECRET_SCRUBBED,
      });
    } finally {
      jest.restoreAllMocks();
    }
  });

  test("why PostgreSQL's reads failed, and its read replica's error, keep their words, the word after a keyword too, with the secret out (#13393)", async () => {
    try {
      jest.spyOn(logger, "debug").mockImplementation((): void => {
        return undefined;
      });
      jest
        .spyOn(PostgresAppInstance, "getSessionDiagnostics")
        .mockReturnValue(null);
      jest
        .spyOn(PostgresAppInstance, "getReadReplicaFallbackStats")
        .mockReturnValue({
          fallbackCount: 0,
          lastError: null,
          lastFallbackAt: null,
        });
      jest
        .spyOn(PostgresAppInstance, "checkReadReplicaStatus")
        .mockResolvedValue({
          configured: true,
          connected: false,
          error: MESSAGE_WITH_A_SECRET,
        });

      // The doctor's own connection, whose every query fails.
      const postgres: InstallationHealthPostgresSnapshot | null =
        await DEFAULT_INSTALLATION_HEALTH_READERS.postgresHealth!(
          async (): Promise<never> => {
            throw new Error(MESSAGE_WITH_A_SECRET);
          },
        );

      expect(postgres?.readReplica?.error).toBe(MESSAGE_WITH_A_SECRET_SCRUBBED);
      expect(postgres?.unread).toContain(
        `the connections: ${MESSAGE_WITH_A_SECRET_SCRUBBED}`,
      );

      for (const unread of postgres?.unread || []) {
        expect(unread.endsWith(`: ${MESSAGE_WITH_A_SECRET_SCRUBBED}`)).toBe(
          true,
        );
      }
    } finally {
      jest.restoreAllMocks();
    }
  });

  test("readProbeFleetDiagnostics queries only connected global probes so project custom probes never leak into master admin health (#13012)", async () => {
    const fakeDataSource: unknown = {};
    jest
      .spyOn(PostgresAppInstance, "getDataSource")
      .mockReturnValue(fakeDataSource as never);
    jest.spyOn(Redis, "isConnected").mockReturnValue(true);

    const globalProbe: Probe = new Probe();
    globalProbe.id = new ObjectID("77777777-7777-4777-8777-777777777777");
    globalProbe.name = "Global-US-East";

    const findBySpy: SpyInstance<typeof ProbeService.findBy> = jest
      .spyOn(ProbeService, "findBy")
      .mockResolvedValue([globalProbe] as never);
    const fleetSpy: SpyInstance<
      typeof ProbeReplicaDiagnosticsStore.getFleetReplicaDiagnostics
    > = jest
      .spyOn(ProbeReplicaDiagnosticsStore, "getFleetReplicaDiagnostics")
      .mockResolvedValue({
        probes: [],
        totalReplicaCount: 1,
        unhealthyReplicaCount: 0,
        issueCountsByKind: {},
      });

    await readProbeFleetDiagnostics();

    expect(findBySpy).toHaveBeenCalledTimes(1);
    const query: Record<string, unknown> = (
      findBySpy.mock.calls[0]![0] as unknown as {
        query: Record<string, unknown>;
      }
    ).query;

    expect(query["isGlobalProbe"]).toBe(true);
    expect(query["connectionStatus"]).toBe(ProbeConnectionStatus.Connected);
    expect(Object.keys(query).sort()).toEqual(
      ["connectionStatus", "isGlobalProbe"].sort(),
    );
    expect(fleetSpy).toHaveBeenCalledWith([
      { id: globalProbe.id, name: "Global-US-East" },
    ]);
  });
});

/*
 * What each provider said, as Admin Health, `npm run doctor` and the
 * support bundle read it (#12942): scrubbed of what looks like a secret
 * where the server reads it.
 */
describe("what each provider said, where the doctor reads it (#12942)", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("the setup checklist's reasons come scrubbed: a check's and its channels'", async () => {
    const leaked: string =
      "Connection refused by smtps://ops:hunter2@smtp.example.com:465";

    jest.spyOn(ServerSetupChecklist, "getAnswer").mockResolvedValue({
      checks: [
        {
          id: ServerSetupCheckId.Email,
          tier: ServerSetupCheckTier.Required,
          status: ServerSetupStatus.Failing,
          isFinished: false,
          time: "2026-11-10T09:30:00.000Z",
          sentThrough: "smtp.example.com",
          reason: leaked,
          channels: [
            {
              channel: ServerSendingChannel.Email,
              state: ServerSendingState.Failing,
              hasWorked: true,
              lastWorkedAt: null,
              failingSince: "2026-11-10T09:30:00.000Z",
              lastFailure: leaked,
              setUpProblem: null,
              sentThrough: "smtp.example.com",
            },
          ],
          choice: null,
          canChoose: null,
          tests: [ServerSendingChannel.Email],
        },
      ],
      openRequired: [ServerSetupCheckId.Email],
      isHiddenForReader: false,
    });

    const answer: ServerSetupChecklistAnswer =
      await DEFAULT_INSTALLATION_HEALTH_READERS.serverSetup();

    expect(JSON.stringify(answer)).not.toContain("hunter2");
    expect(answer.checks[0]!.reason).toContain("Connection refused by");
    expect(answer.checks[0]!.channels[0]!.lastFailure).toContain(
      "Connection refused by",
    );
    // Nothing else changes.
    expect(answer.checks[0]!.status).toBe(ServerSetupStatus.Failing);
    expect(answer.openRequired).toEqual([ServerSetupCheckId.Email]);
  });

  test("the setup checklist's reasons keep their words, the word after a keyword too, with the secret out (#13393)", async () => {
    jest.spyOn(ServerSetupChecklist, "getAnswer").mockResolvedValue({
      checks: [
        {
          id: ServerSetupCheckId.Email,
          tier: ServerSetupCheckTier.Required,
          status: ServerSetupStatus.Failing,
          isFinished: false,
          time: "2026-11-10T09:30:00.000Z",
          sentThrough: "smtp.example.com",
          reason: MESSAGE_WITH_A_SECRET,
          channels: [
            {
              channel: ServerSendingChannel.Email,
              state: ServerSendingState.Failing,
              hasWorked: true,
              lastWorkedAt: null,
              failingSince: "2026-11-10T09:30:00.000Z",
              lastFailure: MESSAGE_WITH_A_SECRET,
              setUpProblem: null,
              sentThrough: "smtp.example.com",
            },
          ],
          choice: null,
          canChoose: null,
          tests: [ServerSendingChannel.Email],
        },
      ],
      openRequired: [ServerSetupCheckId.Email],
      isHiddenForReader: false,
    });

    const answer: ServerSetupChecklistAnswer =
      await DEFAULT_INSTALLATION_HEALTH_READERS.serverSetup();

    expect(answer.checks[0]!.reason).toBe(MESSAGE_WITH_A_SECRET_SCRUBBED);
    expect(answer.checks[0]!.channels[0]!.lastFailure).toBe(
      MESSAGE_WITH_A_SECRET_SCRUBBED,
    );
  });
});

// Since when a messaging channel fails, as the doctor reads it (#12951).
describe("a messaging channel's since when, where the doctor reads it (#12951)", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("why it failed keeps its words, the word after a keyword too, with the secret out (#13393)", async () => {
    jest
      .spyOn(ServerSendingStatus, "getExtendedChannelStatuses")
      .mockResolvedValue([
        {
          channel: ServerExtendedSendingChannel.Telegram,
          state: ServerSendingState.Failing,
          hasWorked: true,
          lastWorkedAt: "2026-11-09T09:30:00.000Z",
          failingSince: "2026-11-10T09:30:00.000Z",
          lastFailure: MESSAGE_WITH_A_SECRET,
          setUpProblem: null,
        },
      ]);

    expect(
      (
        await DEFAULT_INSTALLATION_HEALTH_READERS.extendedSendingChannels!()
      )?.[0]?.lastFailure,
    ).toBe(MESSAGE_WITH_A_SECRET_SCRUBBED);
  });

  test("is read beside what it answered", async () => {
    jest
      .spyOn(ServerSendingStatus, "getExtendedChannelStatuses")
      .mockResolvedValue([
        {
          channel: ServerExtendedSendingChannel.Telegram,
          state: ServerSendingState.Failing,
          hasWorked: true,
          lastWorkedAt: "2026-11-09T09:30:00.000Z",
          failingSince: "2026-11-10T09:30:00.000Z",
          lastFailure: "Unauthorized",
          setUpProblem: null,
        },
        {
          channel: ServerExtendedSendingChannel.WhatsApp,
          state: ServerSendingState.NotSetUp,
          hasWorked: false,
          lastWorkedAt: null,
          failingSince: null,
          lastFailure: null,
          setUpProblem: "Meta WhatsApp access token is not configured.",
        },
      ]);

    // Neither's credentials checked yet (#12949): not refused, and no time.
    expect(
      await DEFAULT_INSTALLATION_HEALTH_READERS.extendedSendingChannels!(),
    ).toEqual([
      {
        channel: ServerExtendedSendingChannel.Telegram,
        state: ServerSendingState.Failing,
        lastFailure: "Unauthorized",
        failingSince: "2026-11-10T09:30:00.000Z",
        isCredentialsRefused: false,
        credentialsCheckedAt: null,
      },
      {
        channel: ServerExtendedSendingChannel.WhatsApp,
        state: ServerSendingState.NotSetUp,
        lastFailure: null,
        failingSince: null,
        isCredentialsRefused: false,
        credentialsCheckedAt: null,
      },
    ]);
  });

  // A bot token Telegram refused when it was checked, without sending (#12949).
  test("a refusal when its credentials were checked: refused, and when", async () => {
    jest
      .spyOn(ServerSendingStatus, "getExtendedChannelStatuses")
      .mockResolvedValue([
        {
          channel: ServerExtendedSendingChannel.Telegram,
          state: ServerSendingState.Failing,
          hasWorked: false,
          lastWorkedAt: null,
          failingSince: "2026-12-04T08:00:00.000Z",
          lastFailure:
            "Telegram did not accept the bot token: HTTP 401 (Unauthorized).",
          setUpProblem: null,
          credentialsCheckedAt: "2026-12-04T08:00:00.000Z",
          credentialsUnchecked: null,
          isCredentialsRefused: true,
        },
      ]);

    expect(
      await DEFAULT_INSTALLATION_HEALTH_READERS.extendedSendingChannels!(),
    ).toEqual([
      {
        channel: ServerExtendedSendingChannel.Telegram,
        state: ServerSendingState.Failing,
        lastFailure:
          "Telegram did not accept the bot token: HTTP 401 (Unauthorized).",
        failingSince: "2026-12-04T08:00:00.000Z",
        isCredentialsRefused: true,
        credentialsCheckedAt: "2026-12-04T08:00:00.000Z",
      },
    ]);
  });
});

// Twilio's callbacks, refused or never arriving, where the doctor reads them (#12940).
describe("Twilio's callbacks, where the doctor reads them (#12940)", () => {
  const CALLBACKS: InstallationHealthTwilioCallbacks = {
    kinds: [
      {
        kind: TwilioCallbackKey.Keypad,
        refused: 1,
        lastRefusedAt: "2026-12-04T11:00:00.000Z",
        lastRefusalReason: "It carries no X-Twilio-Signature header.",
        lastAcceptedAt: null,
      },
    ],
    unanswered: {
      sms: 0,
      calls: 0,
      newestUnansweredAt: null,
      newestAnsweredAt: null,
    },
    isOnCallCallsInUse: true,
    readAt: "2026-12-04T12:00:00.000Z",
  };

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("are read beside the rest, and a keypad press refused is something to fix", async () => {
    const facts: InstallationHealthFacts = await getInstallationHealthFacts(
      readers({
        twilioCallbacks:
          async (): Promise<InstallationHealthTwilioCallbacks> => {
            return CALLBACKS;
          },
      }),
    );

    expect(facts.twilioCallbacks).toEqual(CALLBACKS);

    const refused: InstallationHealthFinding | undefined =
      InstallationHealthUtil.evaluate(facts).find(
        (finding: InstallationHealthFinding): boolean => {
          return finding.id === "twilio-callbacks-refused-keypad";
        },
      );

    expect(refused?.level).toBe(InstallationHealthLevel.Fix);
    expect(refused?.title).toBe("Twilio callbacks refused");
  });

  test("a reader that fails is null, and hides nothing else", async () => {
    jest.spyOn(logger, "error").mockImplementation((): void => {
      return undefined;
    });

    const facts: InstallationHealthFacts = await getInstallationHealthFacts(
      readers({
        twilioCallbacks: async (): Promise<never> => {
          throw new Error("reader exploded");
        },
      }),
    );

    expect(facts.twilioCallbacks).toBe(null);
    expect(facts.isPostgresConnected).toBe(true);
  });

  test("while PostgreSQL does not answer, they are not read", async () => {
    let calls: number = 0;

    const facts: InstallationHealthFacts = await getInstallationHealthFacts(
      readers({
        isPostgresConnected: async (): Promise<boolean> => {
          return false;
        },
        twilioCallbacks:
          async (): Promise<InstallationHealthTwilioCallbacks> => {
            calls++;
            return CALLBACKS;
          },
      }),
    );

    expect(calls).toBe(0);
    expect(facts.twilioCallbacks).toBe(null);
  });

  test("the server's reader scrubs why each kind was refused, as everything in the support bundle is", async () => {
    jest.spyOn(TwilioCallbackHealth, "read").mockResolvedValue([
      {
        kind: TwilioCallbackKey.SmsStatus,
        refused: 3,
        lastRefusedAt: "2026-12-04T11:00:00.000Z",
        lastRefusalReason:
          "A proxy answered for it with Authorization: Bearer abc.def.ghi",
        lastAcceptedAt: null,
      },
    ]);
    jest
      .spyOn(SmsLogService, "countBy")
      .mockResolvedValue(new PositiveNumber(0));
    jest
      .spyOn(CallLogService, "countBy")
      .mockResolvedValue(new PositiveNumber(0));
    jest.spyOn(SmsLogService, "findOneBy").mockResolvedValue(null);
    jest.spyOn(CallLogService, "findOneBy").mockResolvedValue(null);

    const callbacks: InstallationHealthTwilioCallbacks | null =
      await DEFAULT_INSTALLATION_HEALTH_READERS.twilioCallbacks!();

    expect(callbacks?.kinds?.[0]?.refused).toBe(3);
    expect(callbacks?.kinds?.[0]?.lastRefusalReason).toContain(
      "***REDACTED***",
    );
    expect(JSON.stringify(callbacks)).not.toContain("abc.def.ghi");
    expect(callbacks?.unanswered).toEqual({
      sms: 0,
      calls: 0,
      newestUnansweredAt: null,
      newestAnsweredAt: null,
    });
  });

  test("the server's reader keeps the words of why each kind was refused, the word after a keyword too, with the secret out (#13393)", async () => {
    jest.spyOn(TwilioCallbackHealth, "read").mockResolvedValue([
      {
        kind: TwilioCallbackKey.SmsStatus,
        refused: 1,
        lastRefusedAt: "2026-12-04T11:00:00.000Z",
        lastRefusalReason: MESSAGE_WITH_A_SECRET,
        lastAcceptedAt: null,
      },
    ]);
    jest
      .spyOn(SmsLogService, "countBy")
      .mockResolvedValue(new PositiveNumber(0));
    jest
      .spyOn(CallLogService, "countBy")
      .mockResolvedValue(new PositiveNumber(0));
    jest.spyOn(SmsLogService, "findOneBy").mockResolvedValue(null);
    jest.spyOn(CallLogService, "findOneBy").mockResolvedValue(null);

    const callbacks: InstallationHealthTwilioCallbacks | null =
      await DEFAULT_INSTALLATION_HEALTH_READERS.twilioCallbacks!();

    expect(callbacks?.kinds?.[0]?.lastRefusalReason).toBe(
      MESSAGE_WITH_A_SECRET_SCRUBBED,
    );
  });
});
