import Monitor from "Common/Models/DatabaseModels/Monitor";
import OneUptimeDate from "Common/Types/Date";
import CronJobRunState, {
  CronJobRunResult,
} from "Common/Types/Monitor/CronJobMonitor/CronJobRunState";
import IncomingMonitorRequest from "Common/Types/Monitor/IncomingMonitor/IncomingMonitorRequest";
import MonitorStepCronJobMonitor from "Common/Types/Monitor/MonitorStepCronJobMonitor";
import MonitorSteps from "Common/Types/Monitor/MonitorSteps";
import MonitorType from "Common/Types/Monitor/MonitorType";
import ObjectID from "Common/Types/ObjectID";
import Timezone from "Common/Types/Timezone";

/*
 * The CronJobMonitor:CheckCronJobs sweep. A Cron Job monitor hears from its
 * job only when the job pings, so a run that never comes, or one that never
 * ends, is noticed here: every minute each enabled Cron Job monitor is read
 * and, only when a run was missed or went over its max duration, evaluated
 * with its stored run state. These tests pin:
 *   1. one query, by type, over enabled monitors of active projects, reading
 *      the run state and the schedule;
 *   2. a healthy monitor is not evaluated - a healthy fleet costs a read;
 *   3. a missed or overrunning one is evaluated as a check, not a ping
 *      (onlyCheckForIncomingRequestReceivedAt), with the state as stored;
 *   4. a monitor with no schedule is skipped, and one failing evaluation
 *      does not stop the sweep.
 *
 * The job registers itself via RunCron at import time and exports nothing,
 * so the Cron util is mocked to capture the handler, as the other
 * App/Tests/Workers/Jobs suites do, and each test drives one tick.
 */

type CronHandler = () => Promise<void>;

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
 * addon; the job only needs its monitorResource entry point.
 */
jest.mock("Common/Server/Utils/Monitor/MonitorResource", () => {
  return {
    __esModule: true,
    default: { monitorResource: jest.fn() },
  };
});

import MonitorService from "Common/Server/Services/MonitorService";
import ProjectService from "Common/Server/Services/ProjectService";
import MonitorResourceUtil from "Common/Server/Utils/Monitor/MonitorResource";

// Imported for its side effect: RunCron (mocked above) records the handler.
import "../../../../FeatureSet/Workers/Jobs/CronJobMonitor/CheckCronJobs";

const monitorService: { findBy: jest.Mock; getEnabledMonitorQuery: jest.Mock } =
  MonitorService as unknown as {
    findBy: jest.Mock;
    getEnabledMonitorQuery: jest.Mock;
  };
const projectService: { getActiveProjectStatusQuery: jest.Mock } =
  ProjectService as unknown as { getActiveProjectStatusQuery: jest.Mock };
const monitorResourceMock: jest.Mock =
  MonitorResourceUtil.monitorResource as unknown as jest.Mock;

const NOW: Date = new Date("2026-07-27T10:00:00.000Z");
const CREATED_AT: Date = new Date("2026-07-01T00:00:00.000Z");
const PROJECT_ID: ObjectID = new ObjectID("project-1");

const ENABLED_MONITOR_QUERY: Record<string, unknown> = {
  disableActiveMonitoring: false,
};
const ACTIVE_PROJECT_QUERY: Record<string, unknown> = {
  markedForDeletion: false,
};

// Hourly at :00, five minutes of grace, ten minutes at most.
const HOURLY: MonitorStepCronJobMonitor = {
  schedule: "0 * * * *",
  timezone: Timezone.UTC,
  gracePeriodInMinutes: 5,
  maxDurationInMinutes: 10,
};

// The 09:00 run came and went; the 10:00 one is still within its grace.
const HEALTHY: CronJobRunState = {
  lastStartedAt: "2026-07-27T09:00:05.000Z",
  lastFinishedAt: "2026-07-27T09:00:35.000Z",
  lastResult: CronJobRunResult.Success,
  lastDurationInSeconds: 30,
  isRunning: false,
};

// Last heard at 08:00: the 09:00 run never came.
const MISSED: CronJobRunState = {
  lastStartedAt: "2026-07-27T08:00:05.000Z",
  lastFinishedAt: "2026-07-27T08:00:35.000Z",
  lastResult: CronJobRunResult.Success,
  isRunning: false,
};

// Started at 09:30 and still going: past its ten minutes.
const OVERRUNNING: CronJobRunState = {
  lastStartedAt: "2026-07-27T09:30:00.000Z",
  isRunning: true,
};

/*
 * The job reads only monitorSteps.data.monitorStepsInstanceArray[]
 * .data.cronJobMonitor, so a cast plain object stands in for MonitorSteps.
 */
function stepsWith(
  cronJobMonitor: MonitorStepCronJobMonitor | undefined,
): MonitorSteps {
  return {
    data: {
      monitorStepsInstanceArray: [{ data: { cronJobMonitor: cronJobMonitor } }],
    },
  } as unknown as MonitorSteps;
}

function makeMonitor(data: {
  id: string;
  state?: CronJobRunState | undefined;
  config?: MonitorStepCronJobMonitor | undefined;
}): Monitor {
  const monitor: Monitor = new Monitor(new ObjectID(data.id));
  monitor.projectId = PROJECT_ID;
  monitor.createdAt = CREATED_AT;
  monitor.monitorSteps = stepsWith(data.config);

  if (data.state) {
    monitor.cronJobRunState = data.state;
  }

  return monitor;
}

function evaluatedRequests(): Array<IncomingMonitorRequest> {
  return monitorResourceMock.mock.calls.map((args: Array<unknown>) => {
    return args[0] as IncomingMonitorRequest;
  });
}

async function runWorkerTick(): Promise<void> {
  const handler: CronHandler | undefined =
    mockCapturedJobs["CronJobMonitor:CheckCronJobs"];

  if (!handler) {
    throw new Error(
      "CronJobMonitor:CheckCronJobs did not register a cron handler - the RunCron mock never saw it.",
    );
  }

  await handler();
}

describe("CronJobMonitor:CheckCronJobs worker", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  beforeEach(() => {
    jest.clearAllMocks();
    monitorService.findBy.mockReset();
    monitorService.findBy.mockResolvedValue([]);
    monitorService.getEnabledMonitorQuery.mockReturnValue(
      ENABLED_MONITOR_QUERY,
    );
    projectService.getActiveProjectStatusQuery.mockReturnValue(
      ACTIVE_PROJECT_QUERY,
    );
    monitorResourceMock.mockResolvedValue(undefined);

    jest.spyOn(OneUptimeDate, "getCurrentDate").mockImplementation(() => {
      return new Date(NOW);
    });
  });

  test("reads enabled Cron Job monitors of active projects, with their run state and schedule", async () => {
    await runWorkerTick();

    expect(monitorService.findBy).toHaveBeenCalledTimes(1);

    const args: {
      query: Record<string, unknown>;
      select: Record<string, unknown>;
    } = monitorService.findBy.mock.calls[0]![0];

    expect(args.query).toEqual(
      expect.objectContaining({
        ...ENABLED_MONITOR_QUERY,
        monitorType: MonitorType.CronJob,
        project: ACTIVE_PROJECT_QUERY,
      }),
    );
    expect(args.select).toEqual(
      expect.objectContaining({
        monitorSteps: true,
        cronJobRunState: true,
        createdAt: true,
        projectId: true,
      }),
    );
  });

  test("a monitor keeping its schedule is not evaluated", async () => {
    monitorService.findBy.mockResolvedValueOnce([
      makeMonitor({ id: "monitor-a", state: HEALTHY, config: HOURLY }),
    ]);

    await runWorkerTick();

    expect(monitorResourceMock).not.toHaveBeenCalled();
  });

  test("a missed run is evaluated as a check, with the state as stored", async () => {
    const monitor: Monitor = makeMonitor({
      id: "monitor-a",
      state: MISSED,
      config: HOURLY,
    });

    monitorService.findBy.mockResolvedValueOnce([monitor]);

    await runWorkerTick();

    expect(evaluatedRequests()).toEqual([
      {
        incomingRequestReceivedAt: new Date("2026-07-27T08:00:35.000Z"),
        onlyCheckForIncomingRequestReceivedAt: true,
        cronJobRunState: MISSED,
        monitorId: monitor.id,
        projectId: PROJECT_ID,
        checkedAt: NOW,
      },
    ]);
  });

  test("a run going over its max duration is evaluated", async () => {
    monitorService.findBy.mockResolvedValueOnce([
      makeMonitor({ id: "monitor-a", state: OVERRUNNING, config: HOURLY }),
    ]);

    await runWorkerTick();

    expect(evaluatedRequests()).toHaveLength(1);
    expect(evaluatedRequests()[0]!.cronJobRunState).toEqual(OVERRUNNING);
    expect(evaluatedRequests()[0]!.onlyCheckForIncomingRequestReceivedAt).toBe(
      true,
    );
  });

  test("a monitor never heard from is judged from when it was created", async () => {
    const monitor: Monitor = makeMonitor({ id: "monitor-a", config: HOURLY });

    monitorService.findBy.mockResolvedValueOnce([monitor]);

    await runWorkerTick();

    expect(evaluatedRequests()).toHaveLength(1);
    expect(evaluatedRequests()[0]!.incomingRequestReceivedAt).toEqual(
      CREATED_AT,
    );
  });

  test("a monitor with no schedule is skipped", async () => {
    monitorService.findBy.mockResolvedValueOnce([
      makeMonitor({ id: "monitor-a", state: MISSED, config: undefined }),
    ]);

    await runWorkerTick();

    expect(monitorResourceMock).not.toHaveBeenCalled();
  });

  test("one failing evaluation does not stop the others", async () => {
    const failing: Monitor = makeMonitor({
      id: "monitor-a",
      state: MISSED,
      config: HOURLY,
    });
    const next: Monitor = makeMonitor({
      id: "monitor-b",
      state: MISSED,
      config: HOURLY,
    });

    monitorService.findBy.mockResolvedValueOnce([failing, next]);
    monitorResourceMock.mockRejectedValueOnce(new Error("boom"));

    await runWorkerTick();

    expect(
      evaluatedRequests().map((request: IncomingMonitorRequest) => {
        return request.monitorId.toString();
      }),
    ).toEqual([failing.id!.toString(), next.id!.toString()]);
  });
});
