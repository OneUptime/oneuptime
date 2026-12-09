import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";

const mockAddJob: jest.Mock = jest.fn(async () => {});
const mockRemoveRepeatableByName: jest.Mock = jest.fn(async () => {
  return 0;
});
const mockEnv: { DisableQueueWorkers: boolean } = {
  DisableQueueWorkers: false,
};

jest.mock("Common/Server/Infrastructure/Queue", () => {
  return {
    __esModule: true,
    QueueName: {
      Worker: "Worker",
      WorkerCritical: "WorkerCritical",
      WorkerNotifications: "WorkerNotifications",
    },
    default: {
      addJob: mockAddJob,
      removeRepeatableByName: mockRemoveRepeatableByName,
    },
  };
});

jest.mock("Common/Server/EnvironmentConfig", () => {
  return {
    __esModule: true,
    get DisableQueueWorkers(): boolean {
      return mockEnv.DisableQueueWorkers;
    },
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

import RunCron, {
  resolveCronQueueName,
  staggerCronSchedule,
} from "../../../FeatureSet/Workers/Utils/Cron";
import JobDictionary from "../../../FeatureSet/Workers/Utils/JobDictionary";
import { QueueName } from "Common/Server/Infrastructure/Queue";
import WorkerQueues from "Common/Server/Infrastructure/WorkerQueues";

describe("Cron queue isolation, deterministic staggering, and DisableQueueWorkers guard", () => {
  const originalStaggerEnv: string | undefined =
    process.env["WORKER_CRON_STAGGER_ENABLED"];

  beforeEach(() => {
    mockAddJob.mockClear();
    mockRemoveRepeatableByName.mockClear();
    mockEnv.DisableQueueWorkers = false;
    delete process.env["WORKER_CRON_STAGGER_ENABLED"];
  });

  afterEach(() => {
    if (originalStaggerEnv === undefined) {
      delete process.env["WORKER_CRON_STAGGER_ENABLED"];
    } else {
      process.env["WORKER_CRON_STAGGER_ENABLED"] = originalStaggerEnv;
    }
  });

  test("routes life-critical crons to WorkerCritical and fan-out crons to WorkerNotifications", () => {
    expect(resolveCronQueueName("UserOnCallLog:ExecutePendingExecutions")).toBe(
      QueueName.WorkerCritical,
    );
    expect(resolveCronQueueName("IncomingRequestMonitor:CheckHeartbeat")).toBe(
      QueueName.WorkerCritical,
    );
    expect(
      resolveCronQueueName("Announcement:SendNotificationToSubscribers"),
    ).toBe(QueueName.WorkerNotifications);
    expect(resolveCronQueueName("StatusPage:SendReportToSubscribers")).toBe(
      QueueName.WorkerNotifications,
    );
    expect(resolveCronQueueName("Kubernetes:CleanupStaleResources")).toBe(
      QueueName.Worker,
    );
  });

  test("runs OneUptime Health's capacity check on WorkerCritical, so its warning never waits in the backlog it is about (#12931)", () => {
    expect(
      resolveCronQueueName("InstanceHealth:EvaluateInstanceCapacity"),
    ).toBe(QueueName.WorkerCritical);
  });

  test("staggerCronSchedule deterministically spreads :00 5-field schedules across seconds and minutes", () => {
    const everyMinuteA: string = staggerCronSchedule("Job:Alpha", "* * * * *");
    const everyMinuteA2: string = staggerCronSchedule("Job:Alpha", "* * * * *");
    const everyMinuteB: string = staggerCronSchedule("Job:Beta", "* * * * *");

    // Deterministic across pods.
    expect(everyMinuteA).toBe(everyMinuteA2);
    // 6-field with non-zero second (1..59).
    expect(everyMinuteA).toMatch(/^[1-9]\d? \* \* \* \* \*$/);
    expect(everyMinuteB).toMatch(/^[1-9]\d? \* \* \* \* \*$/);
    expect(everyMinuteA).not.toBe(everyMinuteB);

    // Every 5 minutes gets both a second offset and a 5-minute phase list.
    const everyFive: string = staggerCronSchedule(
      "Kubernetes:CleanupStaleResources",
      "*/5 * * * *",
    );
    expect(everyFive).toMatch(/^[1-9]\d? \d+(,\d+){11} \* \* \* \*$/);

    // Hourly gets a deterministic second and minute offset.
    const hourly: string = staggerCronSchedule("Slo:EvaluateSlos", "0 * * * *");
    expect(hourly).toMatch(/^[1-9]\d? \d{1,2} \* \* \* \*$/);

    // Daily stays in hour 0, spread across minutes 0..59.
    const daily: string = staggerCronSchedule(
      "Billing:CheckSubscriptionStatus",
      "0 0 * * *",
    );
    expect(daily).toMatch(/^[1-9]\d? \d{1,2} 0 \* \* \*$/);

    // Already 6-field schedules are left untouched.
    expect(staggerCronSchedule("Fast:Job", "*/10 * * * * *")).toBe(
      "*/10 * * * * *",
    );
  });

  test("RunCron staggers non-critical schedules when WORKER_CRON_STAGGER_ENABLED=true but keeps critical crons unstaggered", () => {
    process.env["WORKER_CRON_STAGGER_ENABLED"] = "true";

    RunCron(
      "Batch:NonCriticalJob",
      { schedule: "*/5 * * * *", runOnStartup: false },
      async () => {},
    );
    RunCron(
      "UserOnCallLog:ExecutePendingExecutions",
      { schedule: "* * * * *", runOnStartup: false },
      async () => {},
    );

    expect(mockAddJob).toHaveBeenCalledWith(
      QueueName.Worker,
      "Batch:NonCriticalJob",
      "Batch:NonCriticalJob",
      {},
      {
        scheduleAt: staggerCronSchedule("Batch:NonCriticalJob", "*/5 * * * *"),
      },
    );
    expect(mockAddJob).toHaveBeenCalledWith(
      QueueName.WorkerCritical,
      "UserOnCallLog:ExecutePendingExecutions",
      "UserOnCallLog:ExecutePendingExecutions",
      {},
      { scheduleAt: "* * * * *" },
    );
    // Retires any legacy repeatable on QueueName.Worker when moved to WorkerCritical.
    expect(mockRemoveRepeatableByName).toHaveBeenCalledWith(
      QueueName.Worker,
      "UserOnCallLog:ExecutePendingExecutions",
    );
  });

  test("RunCron populates JobDictionary but skips Queue.addJob when DISABLE_QUEUE_WORKERS is true", () => {
    mockEnv.DisableQueueWorkers = true;

    RunCron(
      "ApiPod:ShouldNotSchedule",
      { schedule: "* * * * *", runOnStartup: true },
      async () => {},
    );

    expect(JobDictionary.has("ApiPod:ShouldNotSchedule")).toBe(true);
    expect(mockAddJob).not.toHaveBeenCalled();
  });
});

describe("RunCron and WORKER_QUEUES (#12914)", () => {
  const originalEnv: Record<string, string | undefined> = {
    WORKER_QUEUES: process.env["WORKER_QUEUES"],
    APP_ROLE: process.env["APP_ROLE"],
  };

  function startedWith(env: {
    WORKER_QUEUES?: string;
    APP_ROLE?: string;
  }): void {
    for (const key of Object.keys(originalEnv)) {
      const value: string | undefined = (env as Record<string, string>)[key];

      if (value === undefined) {
        delete process.env[key];
      } else {
        process.env[key] = value;
      }
    }

    WorkerQueues.reset();
  }

  function registerBoth(): void {
    RunCron(
      "Batch:GeneralJob",
      { schedule: "*/5 * * * *", runOnStartup: true },
      async () => {},
    );
    RunCron(
      "UserOnCallLog:ExecutePendingExecutions",
      { schedule: "* * * * *", runOnStartup: true },
      async () => {},
    );
  }

  function queuesAddedTo(): Array<unknown> {
    return mockAddJob.mock.calls.map((call: Array<unknown>): unknown => {
      return call[0];
    });
  }

  beforeEach(() => {
    mockAddJob.mockClear();
    mockRemoveRepeatableByName.mockClear();
    mockEnv.DisableQueueWorkers = false;
  });

  afterEach(() => {
    for (const key of Object.keys(originalEnv)) {
      if (originalEnv[key] === undefined) {
        delete process.env[key];
      } else {
        process.env[key] = originalEnv[key];
      }
    }

    WorkerQueues.reset();
  });

  test("with no setting, a process registers every cron's schedule, as before", () => {
    startedWith({});

    registerBoth();

    // Each its schedule and its run at startup.
    expect(queuesAddedTo()).toEqual([
      QueueName.Worker,
      QueueName.Worker,
      QueueName.WorkerCritical,
      QueueName.WorkerCritical,
    ]);
  });

  test('the workers beside critical workers ("-critical") leave the paging crons\' schedules to them, and still know every job', () => {
    startedWith({ WORKER_QUEUES: "-critical", APP_ROLE: "worker" });

    registerBoth();

    expect(queuesAddedTo()).toEqual([QueueName.Worker, QueueName.Worker]);
    expect(mockRemoveRepeatableByName).not.toHaveBeenCalled();
    expect(JobDictionary.has("UserOnCallLog:ExecutePendingExecutions")).toBe(
      true,
    );
  });

  test("a critical worker registers the paging crons' schedules alone", () => {
    startedWith({ APP_ROLE: "critical-worker" });

    registerBoth();

    expect(queuesAddedTo()).toEqual([
      QueueName.WorkerCritical,
      QueueName.WorkerCritical,
    ]);
    // It retires the job's schedule an earlier release left on the Worker queue.
    expect(mockRemoveRepeatableByName).toHaveBeenCalledWith(
      QueueName.Worker,
      "UserOnCallLog:ExecutePendingExecutions",
    );
    expect(JobDictionary.has("Batch:GeneralJob")).toBe(true);
  });
});
