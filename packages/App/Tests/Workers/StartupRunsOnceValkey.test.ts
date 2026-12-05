/*
 * Issue #12151 against a real Valkey and real BullMQ: the run a job makes
 * when a process starts (RunCron's runOnStartup).
 *
 * Every process that works the queues used to queue one such run of each of
 * these jobs when it started. So a rollout of N pods, a scale-out or a crash
 * loop ran each of them N more times, one after another. Among them is
 * Monitor:KeepCurrentStateConsistent, a pass over every monitor. Now the
 * first process of a release to start queues it, and the others that start
 * within the job's window queue nothing (Queue.addJob's onceWithin, a SET NX
 * in the queue's Valkey). Here RunCron, the Queue wrapper and BullMQ run for
 * real, on a queue of this suite's own, and show that:
 *   - ten processes of one release starting at once queue each job's
 *     startup run once;
 *   - a process of the same release that starts later within the window
 *     queues nothing, and one that starts after it queues the run again;
 *   - the first process of a new release queues it at once;
 *   - a job not run at startup queues no such run;
 *   - in development every start still queues it.
 *
 * It needs Valkey: CI's test-setup.sh starts one on localhost:6310 and `npm
 * test` exports its settings from config.env. Locally, a disposable one:
 *
 *   docker run -d --rm -p 16405:6379 valkey/valkey:9.1-alpine
 *   VALKEY_HOST=localhost VALKEY_PORT=16405 \
 *     npx jest Tests/Workers/StartupRunsOnceValkey.test.ts
 *
 * Only this suite's queue and its keys are touched, and they are removed
 * afterwards.
 */

/*
 * The real Queue wrapper, on a queue of this suite's own: the Worker entry of
 * the wrapper's own enum is renamed in place, so RunCron uses this queue. The
 * name is built inside the factory, which runs, hoisted, before anything
 * declared in this file.
 */
jest.mock("Common/Server/Infrastructure/Queue", () => {
  type QueueModule = {
    default: unknown;
    QueueName: Record<string, string>;
  };

  const actual: QueueModule = jest.requireActual(
    "Common/Server/Infrastructure/Queue",
  ) as QueueModule;

  actual.QueueName["Worker"] =
    `StartupRunsOnceTest-${process.pid}-${Date.now()}`;

  return {
    __esModule: true,
    default: actual.default,
    QueueName: actual.QueueName,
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
      trace: jest.fn(),
    },
  };
});

// The processes that start: their release, and whether they run in development.
const mockProcesses: { release: string; isDevelopment: boolean } = {
  release: "18.3.0",
  isDevelopment: false,
};

jest.mock("Common/Server/EnvironmentConfig", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "Common/Server/EnvironmentConfig",
  ) as Record<string, unknown>;

  return {
    ...actual,
    get AppVersion(): string {
      return mockProcesses.release;
    },
    get IsDevelopment(): boolean {
      return mockProcesses.isDevelopment;
    },
  };
});

import Queue, { QueueName } from "Common/Server/Infrastructure/Queue";
import logger from "Common/Server/Utils/Logger";
import { EVERY_DAY, EVERY_HOUR } from "Common/Utils/CronTime";
import RunCron, {
  startupRunOptions,
  startupRunWindowInMs,
} from "../../FeatureSet/Workers/Utils/Cron";
import {
  afterAll,
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  test,
} from "@jest/globals";

type BullQueue = ReturnType<typeof Queue.getQueue>;
type RedisClient = Awaited<BullQueue["client"]>;

const DAILY_JOB: string = "Monitor:KeepCurrentStateConsistent";
const HOURLY_JOB: string = "CoreSSL:EnsurePrimaryHostCertificate";

const SCHEDULES: Record<string, string> = {
  [DAILY_JOB]: EVERY_DAY,
  [HOURLY_JOB]: EVERY_HOUR,
};

let queue: BullQueue;
let client: RedisClient;

// Every Queue.addJob, RunCron's own included: to wait for them all.
let addJobs: jest.SpiedFunction<typeof Queue.addJob>;

// Every job BullMQ was asked to add.
let bullAdds: jest.SpiedFunction<BullQueue["add"]>;

// A process starting: it registers the job, as the job's module does.
function start(jobName: string, runOnStartup: boolean = true): void {
  RunCron(
    jobName,
    { schedule: SCHEDULES[jobName]!, runOnStartup },
    async (): Promise<void> => {},
  );
}

// Every add the processes started has finished, and any add those started.
async function settled(): Promise<void> {
  let seen: number = -1;

  while (seen !== addJobs.mock.results.length) {
    seen = addJobs.mock.results.length;

    await Promise.allSettled(
      addJobs.mock.results.map(
        (result: jest.MockResult<Promise<unknown>>): Promise<unknown> => {
          return result.value;
        },
      ),
    );
  }
}

// The runs at startup queued so far: adds of the job with no schedule.
function startupRunsQueued(jobName: string): number {
  return bullAdds.mock.calls.filter((call: Array<unknown>): boolean => {
    const options: { repeat?: unknown } | undefined = call[2] as
      | { repeat?: unknown }
      | undefined;

    return call[0] === jobName && !options?.repeat;
  }).length;
}

async function schedulesNamed(jobName: string): Promise<number> {
  return (await queue.getRepeatableJobs()).filter(
    (schedule: { name: string }) => {
      return schedule.name === jobName;
    },
  ).length;
}

// Where the window of a job's run at startup is kept, for this release.
function windowKey(jobName: string): string {
  const options: { onceWithin?: { key: string } | undefined } =
    startupRunOptions(jobName, SCHEDULES[jobName]!);

  return `queue:once:${QueueName.Worker}:${options.onceWithin?.key}`;
}

beforeAll(async () => {
  queue = Queue.getQueue(QueueName.Worker);
  await queue.waitUntilReady();
  client = await queue.client;
});

beforeEach(() => {
  mockProcesses.release = "18.3.0";
  mockProcesses.isDevelopment = false;
  (logger.error as jest.Mock).mockClear();
  addJobs = jest.spyOn(Queue, "addJob");
  bullAdds = jest.spyOn(queue, "add");
});

afterEach(async () => {
  addJobs.mockRestore();
  bullAdds.mockRestore();

  for (const jobName of Object.keys(SCHEDULES)) {
    await Queue.removeRepeatableByName(QueueName.Worker, jobName);
  }

  await queue.obliterate({ force: true });

  const keys: Array<string> = await client.keys(
    `queue:*:${QueueName.Worker}:*`,
  );

  if (keys.length > 0) {
    await client.del(...keys);
  }

  // The claims refresh starts with the first cron registered.
  const refresh: { scheduleClaimRefreshTimer: NodeJS.Timeout | null } =
    Queue as unknown as { scheduleClaimRefreshTimer: NodeJS.Timeout | null };

  if (refresh.scheduleClaimRefreshTimer) {
    clearInterval(refresh.scheduleClaimRefreshTimer);
    refresh.scheduleClaimRefreshTimer = null;
  }
});

afterAll(async () => {
  if (queue) {
    await queue.obliterate({ force: true });
    await queue.close();
  }
});

describe("a job's run at startup, on a real Valkey", () => {
  test("ten processes of one release starting at once queue it once", async () => {
    for (let pod: number = 0; pod < 10; pod++) {
      start(DAILY_JOB);
      start(HOURLY_JOB);
    }

    await settled();

    expect(startupRunsQueued(DAILY_JOB)).toBe(1);
    expect(startupRunsQueued(HOURLY_JOB)).toBe(1);

    // Queued, to be run: one job each.
    expect(
      (await queue.getJobs(["waiting"], 0, -1))
        .map((job: { name: string }) => {
          return job.name;
        })
        .sort(),
    ).toEqual([HOURLY_JOB, DAILY_JOB].sort());

    // Each keeps its schedule, as before.
    expect(await schedulesNamed(DAILY_JOB)).toBe(1);
    expect(await schedulesNamed(HOURLY_JOB)).toBe(1);

    // The window is kept in the queue's Valkey, for the job's period.
    const dailyTtl: number = await client.pttl(windowKey(DAILY_JOB));
    const hourlyTtl: number = await client.pttl(windowKey(HOURLY_JOB));

    expect(startupRunWindowInMs(EVERY_DAY)).toBe(24 * 60 * 60 * 1000);
    expect(dailyTtl).toBeGreaterThan(24 * 60 * 60 * 1000 - 60 * 1000);
    expect(dailyTtl).toBeLessThanOrEqual(24 * 60 * 60 * 1000);
    expect(hourlyTtl).toBeGreaterThan(60 * 60 * 1000 - 60 * 1000);
    expect(hourlyTtl).toBeLessThanOrEqual(60 * 60 * 1000);

    // Set by the release that queued the run.
    expect(await client.get(windowKey(DAILY_JOB))).toBe("18.3.0");
    expect(logger.error).not.toHaveBeenCalled();
  });

  test("a process that starts later within the window queues nothing; one after it queues the run again", async () => {
    start(DAILY_JOB);
    await settled();
    expect(startupRunsQueued(DAILY_JOB)).toBe(1);

    // A restart a moment later, after the run was done.
    await queue.obliterate({ force: true });
    start(DAILY_JOB);
    await settled();
    expect(startupRunsQueued(DAILY_JOB)).toBe(1);
    expect(await queue.getJobs(["waiting"], 0, -1)).toEqual([]);

    // The window has passed.
    await client.pexpire(windowKey(DAILY_JOB), 1);
    await new Promise((resolve: (value: unknown) => void) => {
      setTimeout(resolve, 20);
    });

    start(DAILY_JOB);
    await settled();
    expect(startupRunsQueued(DAILY_JOB)).toBe(2);
    expect(logger.error).not.toHaveBeenCalled();
  });

  test("the first process of a new release queues it at once, and the rest of its rollout does not", async () => {
    start(DAILY_JOB);
    await settled();
    expect(startupRunsQueued(DAILY_JOB)).toBe(1);

    // The upgrade rolls out: five processes of the new release.
    mockProcesses.release = "18.3.1";

    for (let pod: number = 0; pod < 5; pod++) {
      start(DAILY_JOB);
    }

    await settled();
    expect(startupRunsQueued(DAILY_JOB)).toBe(2);
    expect(await client.get(windowKey(DAILY_JOB))).toBe("18.3.1");
  });

  test("a job not run at startup queues no such run", async () => {
    start(DAILY_JOB, false);
    await settled();

    expect(startupRunsQueued(DAILY_JOB)).toBe(0);
    expect(await schedulesNamed(DAILY_JOB)).toBe(1);
    expect(await client.exists(windowKey(DAILY_JOB))).toBe(0);
  });

  test("in development every start still queues it", async () => {
    mockProcesses.isDevelopment = true;

    for (let restart: number = 0; restart < 3; restart++) {
      start(DAILY_JOB);
      await settled();
    }

    expect(startupRunsQueued(DAILY_JOB)).toBe(3);
    expect(await client.keys(`queue:once:${QueueName.Worker}:*`)).toEqual([]);
  });
});
