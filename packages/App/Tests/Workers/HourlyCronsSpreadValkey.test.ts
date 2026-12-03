/*
 * Issue #12150 against a real Valkey and real BullMQ: the jobs that run
 * hourly, after the upgrade that gives each a second of the hour of its own.
 *
 * EVERY_HOUR was "1 * * * *", which the workers kept, so every hourly job
 * started at hh:01:00. It is "0 * * * *" now, which RunCron moves to the
 * job's own minute and second (staggerCronSchedule). Here RunCron, the Queue
 * wrapper, its schedule claims and BullMQ's own Lua run for real, on a queue
 * of this suite's own, and show that:
 *   - an hourly job an earlier release scheduled at a minute past has, once
 *     this release registers it, only its own schedule, and its next run is
 *     at its own minute and second - it does not also run at hh:01:00;
 *   - several pods registering the hourly jobs at once leave each one
 *     schedule and one next run;
 *   - a job that writes its minute ("1 * * * *") keeps it.
 *
 * It needs Valkey: CI's test-setup.sh starts one on localhost:6310 and `npm
 * test` exports its settings from config.env. Locally, a disposable one:
 *
 *   docker run -d --rm -p 16405:6379 valkey/valkey:9.1-alpine
 *   VALKEY_HOST=localhost VALKEY_PORT=16405 \
 *     npx jest Tests/Workers/HourlyCronsSpreadValkey.test.ts
 *
 * Only this suite's queue and its schedule claims are touched, and they are
 * removed afterwards.
 */

/*
 * The real Queue wrapper, on a queue of this suite's own: the Worker entry of
 * the wrapper's own enum is renamed in place, so RunCron and the schedule
 * claims (which are the Worker queue's) use this queue. The name is built
 * inside the factory, which runs, hoisted, before anything declared in this
 * file.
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
    `HourlyCronsSpreadTest-${process.pid}-${Date.now()}`;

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

import Queue, { QueueJob, QueueName } from "Common/Server/Infrastructure/Queue";
import { EVERY_HOUR } from "Common/Utils/CronTime";
import logger from "Common/Server/Utils/Logger";
import RunCron, {
  staggerCronSchedule,
} from "../../FeatureSet/Workers/Utils/Cron";
import {
  afterAll,
  afterEach,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

type BullQueue = ReturnType<typeof Queue.getQueue>;
type RedisClient = Awaited<BullQueue["client"]>;

// What an earlier release registered for every hourly job.
const A_MINUTE_PAST: string = "1 * * * *";

const HOURLY_JOBS: Array<string> = [
  "Incident:DeleteResolvedIncidents",
  "Alert:DeleteResolvedAlerts",
  "Rum:SweepNeverFinalizedSessions",
  "Cloud:EvaluateCloudBudgets",
];

let queue: BullQueue;
let client: RedisClient;

function sleep(ms: number): Promise<void> {
  return new Promise((resolve: () => void) => {
    setTimeout(resolve, ms);
  });
}

async function waitFor(
  what: string,
  condition: () => boolean | Promise<boolean>,
  timeoutInMs: number = 15000,
): Promise<void> {
  const deadline: number = Date.now() + timeoutInMs;

  while (!(await condition())) {
    if (Date.now() > deadline) {
      throw new Error(`Timed out waiting for ${what}`);
    }

    await sleep(25);
  }
}

async function schedulesNamed(name: string): Promise<Array<string>> {
  return (await queue.getRepeatableJobs())
    .filter((schedule: { name: string }) => {
      return schedule.name === name;
    })
    .map((schedule: { pattern?: string | null }) => {
      return schedule.pattern || "";
    });
}

// When each of the job's next runs waiting on the queue is due.
async function nextRunsOf(name: string): Promise<Array<Date>> {
  return (await queue.getJobs(["delayed"], 0, -1))
    .filter((job: QueueJob) => {
      return job.name === name;
    })
    .map((job: QueueJob) => {
      return new Date(job.timestamp + (job.opts.delay || 0));
    });
}

// The minute and second of the hour a staggered "S M * * * *" names.
function minuteAndSecondOf(schedule: string): {
  minute: number;
  second: number;
} {
  const [second, minute] = schedule.split(" ");

  return { minute: parseInt(minute!, 10), second: parseInt(second!, 10) };
}

beforeAll(async () => {
  process.env["WORKER_CRON_STAGGER_ENABLED"] = "true";
  queue = Queue.getQueue(QueueName.Worker);
  await queue.waitUntilReady();
  client = await queue.client;
});

afterEach(async () => {
  for (const name of [...HOURLY_JOBS, "Marketplace:ReportUsage"]) {
    await Queue.removeRepeatableByName(QueueName.Worker, name);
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
  delete process.env["WORKER_CRON_STAGGER_ENABLED"];

  if (queue) {
    const claims: Array<string> = await client.keys(
      `queue:schedule-*:${QueueName.Worker}:*`,
    );

    if (claims.length > 0) {
      await client.del(...claims);
    }

    await queue.obliterate({ force: true });
    await queue.close();
  }
});

describe("hourly jobs after the upgrade, on a real Valkey", () => {
  test("an hourly job an earlier release scheduled a minute past the hour runs only at its own minute and second", async () => {
    const name: string = "Incident:DeleteResolvedIncidents";

    // As the earlier release left it.
    await Queue.addJob(
      QueueName.Worker,
      name,
      name,
      {},
      {
        scheduleAt: A_MINUTE_PAST,
      },
    );
    expect(await schedulesNamed(name)).toEqual([A_MINUTE_PAST]);
    expect(await nextRunsOf(name)).toHaveLength(1);

    // This release boots and registers it.
    RunCron(
      name,
      { schedule: EVERY_HOUR, runOnStartup: false },
      async (): Promise<void> => {},
    );

    const own: string = staggerCronSchedule(name, EVERY_HOUR);

    await waitFor("the job's own schedule", async () => {
      const schedules: Array<string> = await schedulesNamed(name);
      return schedules.length === 1 && schedules[0] === own;
    });

    // Its next run is at its own minute and second, and there is no other.
    const nextRuns: Array<Date> = await nextRunsOf(name);
    const { minute, second } = minuteAndSecondOf(own);

    expect(nextRuns).toHaveLength(1);
    expect(nextRuns[0]!.getMinutes()).toBe(minute);
    expect(nextRuns[0]!.getSeconds()).toBe(second);
    expect(nextRuns[0]!.getTime()).toBeGreaterThan(Date.now());
    expect(nextRuns[0]!.getTime()).toBeLessThanOrEqual(
      Date.now() + 60 * 60 * 1000,
    );
    expect(logger.error).not.toHaveBeenCalled();
  });

  test("several pods registering the hourly jobs at once leave each one schedule and one next run", async () => {
    // Six pods, each registering every hourly job, all at once.
    const registrations: Array<Promise<unknown>> = [];

    for (let pod: number = 0; pod < 6; pod++) {
      for (const name of HOURLY_JOBS) {
        registrations.push(
          Queue.addJob(
            QueueName.Worker,
            name,
            name,
            {},
            { scheduleAt: staggerCronSchedule(name, EVERY_HOUR) },
          ),
        );
      }
    }

    await Promise.all(registrations);

    const startsAt: Set<string> = new Set();

    for (const name of HOURLY_JOBS) {
      const own: string = staggerCronSchedule(name, EVERY_HOUR);

      expect([name, await schedulesNamed(name)]).toEqual([name, [own]]);
      expect([name, (await nextRunsOf(name)).length]).toEqual([name, 1]);

      const { minute, second } = minuteAndSecondOf(own);
      startsAt.add(`${minute}:${second}`);
    }

    // Each at a second of the hour of its own.
    expect(startsAt.size).toBe(HOURLY_JOBS.length);
  });

  test("a job that writes its minute keeps it", async () => {
    const name: string = "Marketplace:ReportUsage";

    RunCron(
      name,
      { schedule: A_MINUTE_PAST, runOnStartup: false },
      async (): Promise<void> => {},
    );

    await waitFor("the job's schedule", async () => {
      return (await schedulesNamed(name)).length === 1;
    });

    expect(await schedulesNamed(name)).toEqual([A_MINUTE_PAST]);

    const nextRuns: Array<Date> = await nextRunsOf(name);

    expect(nextRuns).toHaveLength(1);
    expect(nextRuns[0]!.getMinutes()).toBe(1);
    expect(nextRuns[0]!.getSeconds()).toBe(0);
  });
});
