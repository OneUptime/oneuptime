import Monitor from "Common/Models/DatabaseModels/Monitor";
import OneUptimeDate from "Common/Types/Date";
import { CheckOn } from "Common/Types/Monitor/CriteriaFilter";
import MonitorSteps from "Common/Types/Monitor/MonitorSteps";
import MonitorType from "Common/Types/Monitor/MonitorType";
import ServerMonitorResponse from "Common/Types/Monitor/ServerMonitor/ServerMonitorResponse";
import ObjectID from "Common/Types/ObjectID";
import QueryHelper from "Common/Server/Types/Database/QueryHelper";

/*
 * Regression tests for the ServerMonitor:CheckOnlineStatus cron's read path.
 * The sweep query already selects monitorSteps for every stale Server
 * monitor; the job used to issue a per-monitor freshness re-fetch (WITH
 * monitorSteps — a potentially large jsonb column) for every stale monitor
 * and only THEN run the Is-Online-criteria filter on the re-fetched row. The
 * perf fix runs shouldProcessRequest on the SWEEP row first, so monitors
 * with no CheckOn.IsOnline criteria never pay the re-fetch query at all, and
 * the re-fetch select dropped monitorSteps (it keeps exactly _id, projectId,
 * serverMonitorRequestReceivedAt, createdAt, serverMonitorResponse). These
 * tests pin:
 *   1. no Is-Online filter on the sweep row => NO findOneBy re-fetch and no
 *      monitorResource call (the query the change eliminates),
 *   2. with an Is-Online filter => exactly one findOneBy whose select does
 *      NOT include monitorSteps and whose query re-checks
 *      serverMonitorRequestReceivedAt against the SAME lessThanEqualToOrNull
 *      threshold as the sweep; the ServerMonitorResponse handed to
 *      monitorResource is built from the RE-FETCHED row's fields (including
 *      the requestReceivedAt fallback chain and onlyCheckRequestReceivedAt),
 *   3. the surrounding control flow is unchanged: a null re-fetch (a
 *      response arrived since the sweep) is skipped silently, a re-fetched
 *      row missing projectId is logged and skipped, a monitor with no
 *      monitorSteps is skipped before everything, and one monitor's failure
 *      does not prevent the others.
 *
 * The job registers itself via RunCron at import time and exports nothing,
 * so the Cron util is mocked to CAPTURE the handler (the same recorder the
 * other App/Tests/Workers/Jobs suites use) and each test drives one tick.
 */

type CronHandler = () => Promise<void>;

/*
 * Captured cron handlers, keyed by job name. Must be declared before the job
 * import below so the mock factory closure can see it.
 */
const mockCapturedJobs: Record<string, CronHandler> = {};

jest.mock("../../../../FeatureSet/Workers/Utils/Cron", () => {
  return {
    __esModule: true,
    default: jest.fn(
      (jobName: string, _options: unknown, runFunction: CronHandler): void => {
        mockCapturedJobs[jobName] = runFunction;
      },
    ),
  };
});

jest.mock("Common/Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Infrastructure/Semaphore", () => {
  return {
    __esModule: true,
    SemaphoreLockTimeoutError: class extends Error {},
    default: {
      lock: jest.fn().mockImplementation(async () => {
        return { isAcquired: true };
      }),
      release: jest.fn().mockResolvedValue(undefined),
    },
  };
});

jest.mock("Common/Server/Services/MonitorService", () => {
  return {
    __esModule: true,
    default: {
      findBy: jest.fn(),
      findOneBy: jest.fn(),
      getEnabledMonitorQuery: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Services/ProjectService", () => {
  return {
    __esModule: true,
    default: { getActiveProjectStatusQuery: jest.fn() },
  };
});

/*
 * The real MonitorResource util transitively loads the native `isolated-vm`
 * addon (via MonitorCriteriaEvaluator -> VMRunner); the job only needs its
 * monitorResource entry point, so the whole module is replaced.
 */
jest.mock("Common/Server/Utils/Monitor/MonitorResource", () => {
  return {
    __esModule: true,
    default: { monitorResource: jest.fn() },
  };
});

import MonitorService from "Common/Server/Services/MonitorService";
import ProjectService from "Common/Server/Services/ProjectService";
import logger from "Common/Server/Utils/Logger";
import MonitorHeartbeatState from "Common/Server/Utils/Monitor/MonitorHeartbeatState";
import MonitorResourceUtil from "Common/Server/Utils/Monitor/MonitorResource";
import OnCallPageTiming from "Common/Server/Utils/OnCall/OnCallPageTiming";
import ReceivingCoverage from "Common/Server/Utils/Telemetry/ReceivingCoverage";

// Imported for its side effect: RunCron (mocked above) records the handler.
import "../../../../FeatureSet/Workers/Jobs/ServerMonitor/CheckOnlineStatus";

interface MonitorServiceMock {
  findBy: jest.Mock;
  findOneBy: jest.Mock;
  getEnabledMonitorQuery: jest.Mock;
}

const monitorService: MonitorServiceMock =
  MonitorService as unknown as MonitorServiceMock;
const projectService: { getActiveProjectStatusQuery: jest.Mock } =
  ProjectService as unknown as { getActiveProjectStatusQuery: jest.Mock };
const monitorResourceMock: jest.Mock =
  MonitorResourceUtil.monitorResource as unknown as jest.Mock;
const mockedLogger: { error: jest.Mock } = logger as unknown as {
  error: jest.Mock;
};

const NOW: Date = new Date("2026-07-27T10:00:00.000Z");
const THRESHOLD: Date = new Date("2026-07-27T09:57:00.000Z");
const CREATED_AT: Date = new Date("2026-07-01T00:00:00.000Z");

const PROJECT_ID: ObjectID = new ObjectID("project-1");
const MONITOR_A_ID: ObjectID = new ObjectID("monitor-a");
const MONITOR_B_ID: ObjectID = new ObjectID("monitor-b");

// Sentinels for the enabled-monitor / active-project sub-queries the job spreads in.
const ENABLED_MONITOR_QUERY: Record<string, unknown> = {
  disableActiveMonitoring: false,
};
const ACTIVE_PROJECT_QUERY: Record<string, unknown> = {
  markedForDeletion: false,
};

/*
 * The real QueryHelper.lessThanEqualToOrNull returns a TypeORM Raw with a
 * random parameter name, so two calls with the same date never compare
 * equal. The spy replaces it with a deterministic sentinel that carries the
 * threshold, letting the tests prove the re-fetch re-uses the SAME sweep
 * threshold.
 */
interface LessThanEqualToOrNullSentinel {
  lessThanEqualToOrNull: Date;
}

function lteOrNullSentinel(value: Date): LessThanEqualToOrNullSentinel {
  return { lessThanEqualToOrNull: value };
}

/*
 * shouldProcessRequest only walks the plain data shape
 * monitorSteps.data.monitorStepsInstanceArray[].data.monitorCriteria.data
 *   .monitorCriteriaInstanceArray[].data.filters[].checkOn
 * so a cast plain object stands in for a fully-constructed MonitorSteps.
 */
function stepsWithCheckOn(checkOn: CheckOn): MonitorSteps {
  return {
    data: {
      monitorStepsInstanceArray: [
        {
          data: {
            monitorCriteria: {
              data: {
                monitorCriteriaInstanceArray: [
                  { data: { filters: [{ checkOn: checkOn }] } },
                ],
              },
            },
          },
        },
      ],
    },
  } as unknown as MonitorSteps;
}

// A monitor as the SWEEP returns it: carries all fields needed without a per-monitor re-fetch (#11746).
function makeSweepMonitor(data: {
  id: ObjectID;
  projectId?: ObjectID | undefined;
  monitorSteps?: MonitorSteps | undefined;
  serverMonitorRequestReceivedAt?: Date | undefined;
  serverMonitorResponse?: ServerMonitorResponse | undefined;
}): Monitor {
  const monitor: Monitor = new Monitor(data.id);
  monitor.createdAt = CREATED_AT;

  if (data.projectId) {
    monitor.projectId = data.projectId;
  }

  if (data.monitorSteps) {
    monitor.monitorSteps = data.monitorSteps;
  }

  if (data.serverMonitorRequestReceivedAt) {
    monitor.serverMonitorRequestReceivedAt =
      data.serverMonitorRequestReceivedAt;
  }

  if (data.serverMonitorResponse) {
    monitor.serverMonitorResponse = data.serverMonitorResponse;
  }

  return monitor;
}

interface FindArgs {
  query: Record<string, unknown>;
  select: Record<string, unknown>;
}

async function runWorkerTick(): Promise<void> {
  const handler: CronHandler | undefined =
    mockCapturedJobs["ServerMonitor:CheckOnlineStatus"];

  if (!handler) {
    throw new Error(
      "ServerMonitor:CheckOnlineStatus did not register a cron handler - the RunCron mock never saw it.",
    );
  }

  await handler();
}

describe("ServerMonitor:CheckOnlineStatus worker", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  beforeEach(() => {
    jest.clearAllMocks();

    jest.spyOn(OneUptimeDate, "getCurrentDate").mockImplementation(() => {
      return new Date(NOW);
    });
    jest.spyOn(OneUptimeDate, "getSomeMinutesAgo").mockImplementation(() => {
      return new Date(THRESHOLD);
    });
    jest
      .spyOn(QueryHelper, "lessThanEqualToOrNull")
      .mockImplementation((value: number | Date) => {
        return lteOrNullSentinel(value as Date) as never;
      });

    monitorService.findBy.mockResolvedValue([]);
    monitorService.findOneBy.mockResolvedValue(null);
    monitorService.getEnabledMonitorQuery.mockReturnValue(
      ENABLED_MONITOR_QUERY,
    );
    projectService.getActiveProjectStatusQuery.mockReturnValue(
      ACTIVE_PROJECT_QUERY,
    );
    monitorResourceMock.mockResolvedValue(undefined);
    jest
      .spyOn(MonitorHeartbeatState, "getLatestArrivals")
      .mockResolvedValue(new Map());
  });

  test("sweeps stale Server monitors with all required columns on the sweep page (zero triple-fetch)", async () => {
    await runWorkerTick();

    expect(monitorService.findBy).toHaveBeenCalledTimes(1);

    const sweep: FindArgs = monitorService.findBy.mock.calls[0]![0] as FindArgs;

    expect(sweep.query["monitorType"]).toBe(MonitorType.Server);
    expect(sweep.query["disableActiveMonitoring"]).toBe(false);
    expect(sweep.query["project"]).toEqual(ACTIVE_PROJECT_QUERY);
    // 3-minute staleness threshold, tolerant of never-received (NULL).
    expect(sweep.query["serverMonitorRequestReceivedAt"]).toEqual(
      lteOrNullSentinel(THRESHOLD),
    );
    expect(sweep.select).toEqual({
      _id: true,
      projectId: true,
      monitorSteps: true,
      serverMonitorRequestReceivedAt: true,
      createdAt: true,
      serverMonitorResponse: true,
    });
  });

  test("a monitor whose steps have no Is Online filter is dropped on the sweep row: no re-fetch, no evaluation", async () => {
    monitorService.findBy.mockResolvedValue([
      makeSweepMonitor({
        id: MONITOR_A_ID,
        projectId: PROJECT_ID,
        monitorSteps: stepsWithCheckOn(CheckOn.ResponseTime),
      }),
    ]);

    await runWorkerTick();

    expect(monitorService.findOneBy).not.toHaveBeenCalled();
    expect(monitorResourceMock).not.toHaveBeenCalled();
    expect(mockedLogger.error).not.toHaveBeenCalled();
  });

  test("a monitor with no monitorSteps at all is skipped before everything", async () => {
    monitorService.findBy.mockResolvedValue([
      makeSweepMonitor({ id: MONITOR_A_ID, projectId: PROJECT_ID }),
    ]);

    await runWorkerTick();

    expect(monitorService.findOneBy).not.toHaveBeenCalled();
    expect(monitorResourceMock).not.toHaveBeenCalled();
    expect(mockedLogger.error).not.toHaveBeenCalled();
  });

  test("a monitor with an Is Online filter is evaluated directly from the sweep row with ZERO findOneBy re-fetch", async () => {
    const receivedAt: Date = new Date("2026-07-27T09:50:00.000Z");

    monitorService.findBy.mockResolvedValue([
      makeSweepMonitor({
        id: MONITOR_A_ID,
        projectId: PROJECT_ID,
        monitorSteps: stepsWithCheckOn(CheckOn.IsOnline),
        serverMonitorRequestReceivedAt: receivedAt,
        serverMonitorResponse: {
          requestReceivedAt: new Date("2026-07-27T09:40:00.000Z"),
          hostname: "refetched-host",
        } as ServerMonitorResponse,
      }),
    ]);

    await runWorkerTick();

    // Triple-fetch eliminated (#11746): zero per-monitor findOneBy queries.
    expect(monitorService.findOneBy).not.toHaveBeenCalled();

    expect(monitorResourceMock).toHaveBeenCalledTimes(1);

    const payload: ServerMonitorResponse = monitorResourceMock.mock
      .calls[0]![0] as ServerMonitorResponse;

    expect(payload.monitorId.toString()).toBe(MONITOR_A_ID.toString());
    expect(payload.projectId.toString()).toBe(PROJECT_ID.toString());
    // the worker-side check only validates liveness, never re-runs criteria.
    expect(payload.onlyCheckRequestReceivedAt).toBe(true);
    // the column wins over the response blob.
    expect(payload.requestReceivedAt.getTime()).toBe(receivedAt.getTime());
    expect(payload.hostname).toBe("refetched-host");
    expect(payload.timeNow?.getTime()).toBe(NOW.getTime());
  });

  /*
   * A page this check starts is timed from the record's creation, as
   * before: its moment is the last report's, long before what it found -
   * not when OneUptime received that report (dataReceivedAt, issue #6647),
   * which the stored response now carries.
   */
  test("a check that no report came is not timed from when the last report was received", async () => {
    const lastReportReceivedAt: Date = new Date("2026-07-27T09:40:01.000Z");

    monitorService.findBy.mockResolvedValue([
      makeSweepMonitor({
        id: MONITOR_A_ID,
        projectId: PROJECT_ID,
        monitorSteps: stepsWithCheckOn(CheckOn.IsOnline),
        serverMonitorRequestReceivedAt: new Date("2026-07-27T09:40:00.000Z"),
        serverMonitorResponse: {
          requestReceivedAt: new Date("2026-07-27T09:40:00.000Z"),
          dataReceivedAt: lastReportReceivedAt,
          hostname: "web-1",
        } as ServerMonitorResponse,
      }),
    ]);

    await runWorkerTick();

    const payload: ServerMonitorResponse = monitorResourceMock.mock
      .calls[0]![0] as ServerMonitorResponse;

    expect(payload.onlyCheckRequestReceivedAt).toBe(true);
    expect("dataReceivedAt" in payload).toBe(false);
    expect(OnCallPageTiming.getMonitorDataReceivedAt(payload)).toBeUndefined();
  });

  test("requestReceivedAt falls back to the stored response's requestReceivedAt when the column is unset", async () => {
    const responseReceivedAt: Date = new Date("2026-07-27T09:45:00.000Z");

    monitorService.findBy.mockResolvedValue([
      makeSweepMonitor({
        id: MONITOR_A_ID,
        projectId: PROJECT_ID,
        monitorSteps: stepsWithCheckOn(CheckOn.IsOnline),
        serverMonitorResponse: {
          requestReceivedAt: responseReceivedAt,
        } as ServerMonitorResponse,
      }),
    ]);

    await runWorkerTick();

    const payload: ServerMonitorResponse = monitorResourceMock.mock
      .calls[0]![0] as ServerMonitorResponse;

    expect(payload.requestReceivedAt.getTime()).toBe(
      responseReceivedAt.getTime(),
    );
  });

  test("a monitor that never received any response falls back to createdAt and an empty hostname", async () => {
    monitorService.findBy.mockResolvedValue([
      makeSweepMonitor({
        id: MONITOR_A_ID,
        projectId: PROJECT_ID,
        monitorSteps: stepsWithCheckOn(CheckOn.IsOnline),
      }),
    ]);

    await runWorkerTick();

    const payload: ServerMonitorResponse = monitorResourceMock.mock
      .calls[0]![0] as ServerMonitorResponse;

    expect(payload.requestReceivedAt.getTime()).toBe(CREATED_AT.getTime());
    expect(payload.hostname).toBe("");
  });

  test("a monitor with a fresh Redis arrival within 3 minutes is skipped silently via pipelined MGET", async () => {
    monitorService.findBy.mockResolvedValue([
      makeSweepMonitor({
        id: MONITOR_A_ID,
        projectId: PROJECT_ID,
        monitorSteps: stepsWithCheckOn(CheckOn.IsOnline),
      }),
    ]);
    jest
      .spyOn(MonitorHeartbeatState, "getLatestArrivals")
      .mockResolvedValue(
        new Map<string, Date>([
          [
            MONITOR_A_ID.toString().toLowerCase(),
            new Date(NOW.getTime() - 30_000),
          ],
        ]),
      );

    await runWorkerTick();

    expect(monitorService.findOneBy).not.toHaveBeenCalled();
    expect(monitorResourceMock).not.toHaveBeenCalled();
    expect(mockedLogger.error).not.toHaveBeenCalled();
  });

  test("a sweep row missing projectId is logged and skipped", async () => {
    monitorService.findBy.mockResolvedValue([
      makeSweepMonitor({
        id: MONITOR_A_ID,
        monitorSteps: stepsWithCheckOn(CheckOn.IsOnline),
      }),
    ]);

    await runWorkerTick();

    expect(monitorResourceMock).not.toHaveBeenCalled();
    expect(mockedLogger.error).toHaveBeenCalledWith(
      expect.stringContaining("does not have a projectId"),
    );
  });

  test("one monitor's evaluation rejecting does not prevent processing of the others", async () => {
    monitorService.findBy.mockResolvedValue([
      makeSweepMonitor({
        id: MONITOR_A_ID,
        projectId: PROJECT_ID,
        monitorSteps: stepsWithCheckOn(CheckOn.IsOnline),
        serverMonitorRequestReceivedAt: new Date("2026-07-27T09:50:00.000Z"),
      }),
      makeSweepMonitor({
        id: MONITOR_B_ID,
        projectId: PROJECT_ID,
        monitorSteps: stepsWithCheckOn(CheckOn.IsOnline),
        serverMonitorRequestReceivedAt: new Date("2026-07-27T09:50:00.000Z"),
      }),
    ]);

    monitorResourceMock.mockImplementation(
      (response: ServerMonitorResponse) => {
        if (response.monitorId.toString() === MONITOR_A_ID.toString()) {
          return Promise.reject(new Error("evaluation blew up"));
        }
        return Promise.resolve(undefined);
      },
    );

    await runWorkerTick();

    expect(monitorService.findOneBy).not.toHaveBeenCalled();
    expect(monitorResourceMock).toHaveBeenCalledTimes(2);

    const monitorIds: Array<string> = monitorResourceMock.mock.calls.map(
      (args: Array<unknown>) => {
        return (args[0] as ServerMonitorResponse).monitorId.toString();
      },
    );
    expect(monitorIds).toEqual([
      MONITOR_A_ID.toString(),
      MONITOR_B_ID.toString(),
    ]);

    /*
     * ...and the failure was logged per-monitor, not swallowed globally:
     * logMonitorEvaluationError (#8069) logs the line, then the error, each
     * with the log attributes it was handed - none here.
     */
    expect(mockedLogger.error).toHaveBeenCalledWith(
      expect.stringContaining(MONITOR_A_ID.toString()),
      undefined,
    );
  });

  test("uses ReceivingCoverage.getSilenceCutoff outage grace for both the sweep query and Redis freshness check (#12027)", async () => {
    const outageAdjustedCutoff: Date = new Date("2026-07-27T09:42:00.000Z"); // 15-min outage + 3-min silence
    const cutoffSpy: jest.SpyInstance = jest
      .spyOn(ReceivingCoverage, "getSilenceCutoff")
      .mockResolvedValue(outageAdjustedCutoff);

    /*
     * Monitor A reported via Redis after the outage-adjusted cutoff (protected).
     * Monitor B last reported before the outage-adjusted cutoff (genuinely stale).
     */
    monitorService.findBy.mockResolvedValue([
      makeSweepMonitor({
        id: MONITOR_A_ID,
        projectId: PROJECT_ID,
        monitorSteps: stepsWithCheckOn(CheckOn.IsOnline),
        serverMonitorRequestReceivedAt: new Date("2026-07-27T09:40:00.000Z"),
      }),
      makeSweepMonitor({
        id: MONITOR_B_ID,
        projectId: PROJECT_ID,
        monitorSteps: stepsWithCheckOn(CheckOn.IsOnline),
        serverMonitorRequestReceivedAt: new Date("2026-07-27T09:40:00.000Z"),
      }),
    ]);

    jest
      .spyOn(MonitorHeartbeatState, "getLatestArrivals")
      .mockResolvedValue(
        new Map<string, Date>([
          [
            MONITOR_A_ID.toString().toLowerCase(),
            new Date("2026-07-27T09:50:00.000Z"),
          ],
        ]),
      );

    await runWorkerTick();

    expect(cutoffSpy).toHaveBeenCalledWith({
      silenceInMinutes: 3,
      now: NOW,
    });
    const sweep: FindArgs = monitorService.findBy.mock.calls[0]![0] as FindArgs;
    expect(sweep.query["serverMonitorRequestReceivedAt"]).toEqual(
      lteOrNullSentinel(outageAdjustedCutoff),
    );
    expect(monitorResourceMock).toHaveBeenCalledTimes(1);
    const evaluated: ServerMonitorResponse = monitorResourceMock.mock
      .calls[0]![0] as ServerMonitorResponse;
    expect(evaluated.monitorId.toString()).toBe(MONITOR_B_ID.toString());
  });

  /*
   * #12930: the sweep's failure was caught and only logged, so the run
   * ended as a completed queue job and the server monitors it should have
   * flipped offline looked checked. It now fails the run.
   */
  test("a sweep that cannot read its monitors is logged, and fails the run", async () => {
    const failure: Error = new Error("Connection terminated unexpectedly");
    monitorService.findBy.mockRejectedValue(failure);

    await expect(runWorkerTick()).rejects.toBe(failure);

    expect(mockedLogger.error).toHaveBeenCalledWith(
      "Error in ServerMonitor:CheckOnlineStatus",
    );
    expect(monitorResourceMock).not.toHaveBeenCalled();
  });
});
