/*
 * #12153 against a real Valkey and real BullMQ: the runs of the owner
 * notification jobs, as their dispatcher queues them.
 *
 * Each owner notification job used to have a schedule of its own, every
 * minute; now one dispatcher queues a job in a minute only when it has
 * something to tell (OwnerNotificationDispatch). Here RunCron, the Queue
 * wrapper, runWorkerJob, the job's lock and BullMQ's own Lua run for real,
 * on a queue of this suite's own, and show that:
 *
 *   - a run queued every minute while the last is still waiting is not
 *     queued again, nor while it runs: nothing piles up behind a slow run,
 *     as a scheduled run that found the last one going was skipped;
 *   - once a run is done - or failed - the next minute's run is queued, and
 *     runs;
 *   - a run is queued ahead of the jobs already waiting: the dispatcher's
 *     own run waited its turn, and the job does not wait a second time;
 *   - one job's waiting run keeps no other job's from being queued;
 *   - a run of the schedule an earlier release registered for the job runs,
 *     and the schedule is retired once no running server claims it - while
 *     one does, it stays.
 *
 * It needs Valkey: CI's test-setup.sh starts one and `npm test` exports its
 * settings from config.env. Locally, a disposable one:
 *
 *   docker run -d --rm -p 16405:6379 valkey/valkey:9.1-alpine
 *   VALKEY_HOST=localhost VALKEY_PORT=16405 \
 *     npx jest Tests/Workers/OwnerNotificationRunsValkey.test.ts
 *
 * The queue has a name of its own, and it and the suite's keys are removed
 * afterwards.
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
    `OwnerNotificationRunsTest-${process.pid}-${Date.now()}`;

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
import QueueWorker from "Common/Server/Infrastructure/QueueWorker";
import Redis from "Common/Server/Infrastructure/Redis";
import logger from "Common/Server/Utils/Logger";
import { EVERY_MINUTE } from "Common/Utils/CronTime";
import RunCron from "../../FeatureSet/Workers/Utils/Cron";
import JobDictionary from "../../FeatureSet/Workers/Utils/JobDictionary";
import { CRON_LOCK_NAMESPACE } from "../../FeatureSet/Workers/Utils/CronLock";
import OwnerNotificationDispatch from "../../FeatureSet/Workers/Utils/OwnerNotificationDispatch";
import OwnerNotificationJobs, {
  DispatchedOwnerNotificationJob,
} from "../../FeatureSet/Workers/Utils/OwnerNotificationJobs";
import runWorkerJob from "../../FeatureSet/Workers/Utils/RunWorkerJob";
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

type BullQueue = ReturnType<typeof Queue.getQueue>;
type BullWorker = NonNullable<ReturnType<typeof QueueWorker.getWorker>>;
type RedisClient = Awaited<BullQueue["client"]>;

// Every job name of this suite starts with it.
const JOB_NAME_PREFIX: string = `OwnerNotificationRunsTest${process.pid}`;

const MINUTE: number = 60 * 1000;

// Every second, so a test sees several runs of a schedule left behind.
const EVERY_SECOND: string = "* * * * * *";

let queue: BullQueue;
let client: RedisClient;
let worker: BullWorker | null = null;

// How many times each job of this suite ran.
const runs: Map<string, number> = new Map<string, number>();

interface Gate {
  promise: Promise<void>;
  open: () => void;
}

function gate(): Gate {
  let open!: () => void;
  const promise: Promise<void> = new Promise<void>((resolve: () => void) => {
    open = resolve;
  });
  return { promise, open };
}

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

function runsOf(jobName: string): number {
  return runs.get(jobName) || 0;
}

/*
 * An owner notification job, registered as its module registers it: its
 * dispatcher runs it, with no schedule of its own. Each run counts, then
 * does what `run` says.
 */
function register(
  name: string,
  run: () => Promise<void> = async (): Promise<void> => {},
): DispatchedOwnerNotificationJob {
  const jobName: string = `${JOB_NAME_PREFIX}:${name}`;

  RunCron(
    jobName,
    {
      schedule: EVERY_MINUTE,
      runOnStartup: false,
      dispatchedBy: OwnerNotificationJobs.whenThereIsWork({
        kinds: [],
        rows: () => {
          return [];
        },
      }),
    },
    async (): Promise<void> => {
      runs.set(jobName, runsOf(jobName) + 1);
      await run();
    },
  );

  const job: DispatchedOwnerNotificationJob | undefined =
    OwnerNotificationJobs.getJobs().find(
      (registered: DispatchedOwnerNotificationJob): boolean => {
        return registered.jobName === jobName;
      },
    );

  if (!job) {
    throw new Error(`${jobName} was not handed to its dispatcher`);
  }

  return job;
}

// The dispatcher found work for `jobs` in minute `minute`, and queues them.
async function queueRunsIn(
  minute: number,
  jobs: Array<DispatchedOwnerNotificationJob>,
): Promise<void> {
  await OwnerNotificationDispatch.queueRuns({
    jobs: jobs,
    now: new Date(minute * MINUTE),
  });
}

async function jobsOf(
  job: DispatchedOwnerNotificationJob,
  states: Array<"completed" | "failed" | "delayed" | "wait" | "active">,
): Promise<Array<QueueJob>> {
  return (await queue.getJobs(states, 0, -1)).filter(
    (queued: QueueJob): boolean => {
      return queued.name === job.jobName;
    },
  );
}

const EVERY_STATE: Array<
  "completed" | "failed" | "delayed" | "wait" | "active"
> = ["completed", "failed", "delayed", "wait", "active"];

// The Worker queue's consumer, as Workers/Index.ts builds it.
async function startWorker(concurrency: number = 4): Promise<void> {
  QueueWorker.startProcessingJobs();

  worker = QueueWorker.getWorker(
    QueueName.Worker,
    async (job: QueueJob, token?: string) => {
      await runWorkerJob(job, token);
    },
    { concurrency: concurrency },
  )!;

  await worker.waitUntilReady();
}

async function schedulesNamed(jobName: string): Promise<number> {
  return (await queue.getRepeatableJobs()).filter(
    (schedule: { name: string }) => {
      return schedule.name === jobName;
    },
  ).length;
}

// A schedule as an earlier release left it in Valkey: every second here.
async function leaveScheduleBehind(jobName: string): Promise<void> {
  const jobId: string = jobName.replace(/:/g, "-");

  await queue.add(
    jobName,
    {},
    {
      jobId,
      repeat: { pattern: EVERY_SECOND, jobId },
    },
  );
}

function claimKey(jobName: string): string {
  return `queue:schedule-claim:${QueueName.Worker}:${jobName}`;
}

jest.setTimeout(60_000);

beforeAll(async () => {
  // The job's lock is taken in the shared client (Redis.getClient()).
  await Redis.connect();
  queue = Queue.getQueue(QueueName.Worker);
  await queue.waitUntilReady();
  client = await queue.client;
});

afterAll(async () => {
  if (worker) {
    await worker.close();
  }

  if (queue) {
    const keys: Array<string> = [
      ...(await client.keys(`queue:*:${QueueName.Worker}:*`)),
      ...(await client.keys(`*${CRON_LOCK_NAMESPACE}*${JOB_NAME_PREFIX}*`)),
    ];

    if (keys.length > 0) {
      await client.del(...keys);
    }

    await queue.obliterate({ force: true });
    await queue.close();
  }

  await Redis.disconnect();
});

beforeEach(() => {
  runs.clear();
  jest.mocked(logger.info).mockClear();
  jest.mocked(logger.error).mockClear();
});

afterEach(async () => {
  if (worker) {
    await worker.close();
    worker = null;
  }
});

describe("the owner notification jobs' runs, on a real Valkey", () => {
  test("a run queued every minute while the last is still waiting is not queued again", async () => {
    const job: DispatchedOwnerNotificationJob = register("Waiting");

    await queueRunsIn(1, [job]);
    await queueRunsIn(2, [job]);
    await queueRunsIn(3, [job]);

    expect(await jobsOf(job, EVERY_STATE)).toHaveLength(1);
    expect(await jobsOf(job, ["wait"])).toHaveLength(1);
  });

  test("nor while it runs; once it is done, the next minute's run is queued and runs", async () => {
    const firstRun: Gate = gate();
    const job: DispatchedOwnerNotificationJob = register(
      "Slow",
      async (): Promise<void> => {
        if (runsOf(`${JOB_NAME_PREFIX}:Slow`) === 1) {
          await firstRun.promise;
        }
      },
    );

    await startWorker();

    await queueRunsIn(1, [job]);
    await waitFor("the first run to start", () => {
      return runsOf(job.jobName) === 1;
    });

    // Minutes 2 and 3 find it still going: nothing is queued behind it.
    await queueRunsIn(2, [job]);
    await queueRunsIn(3, [job]);
    expect(await jobsOf(job, EVERY_STATE)).toHaveLength(1);
    expect(await jobsOf(job, ["active"])).toHaveLength(1);

    firstRun.open();
    await waitFor("the first run to complete", async () => {
      return (await jobsOf(job, ["completed"])).length === 1;
    });

    // Minute 4: it has work still, and runs again.
    await queueRunsIn(4, [job]);
    await waitFor("the second run", async () => {
      return (await jobsOf(job, ["completed"])).length === 2;
    });

    expect(runsOf(job.jobName)).toBe(2);
    expect(await jobsOf(job, ["failed"])).toHaveLength(0);
  });

  test("after a run that failed, the next minute's run is queued and runs", async () => {
    const job: DispatchedOwnerNotificationJob = register(
      "FailsOnce",
      async (): Promise<void> => {
        if (runsOf(`${JOB_NAME_PREFIX}:FailsOnce`) === 1) {
          throw new Error("Postgres is not reachable");
        }
      },
    );

    await startWorker();

    await queueRunsIn(1, [job]);
    await waitFor("the run to fail", async () => {
      return (await jobsOf(job, ["failed"])).length === 1;
    });

    await queueRunsIn(2, [job]);
    await waitFor("the next run to complete", async () => {
      return (await jobsOf(job, ["completed"])).length === 1;
    });

    expect(runsOf(job.jobName)).toBe(2);
  });

  test("a run goes ahead of the jobs already waiting: the dispatcher's own run waited its turn", async () => {
    const ranInOrder: Array<string> = [];
    const job: DispatchedOwnerNotificationJob = register(
      "AheadOfTheQueue",
      async (): Promise<void> => {
        ranInOrder.push("owner notification job");
      },
    );

    // Nothing left waiting by the tests before; then three jobs of another kind, waiting before it.
    await queue.drain();
    const otherJobName: string = `${JOB_NAME_PREFIX}:AlreadyWaiting`;
    JobDictionary.setJobFunction(otherJobName, async (): Promise<void> => {
      ranInOrder.push("waiting job");
    });

    for (let index: number = 0; index < 3; index++) {
      await queue.add(otherJobName, {}, { jobId: `already-waiting-${index}` });
    }

    await queueRunsIn(1, [job]);

    // One job at a time, in the queue's order.
    await startWorker(1);

    await waitFor("every job to run", () => {
      return ranInOrder.length === 4;
    });

    expect(ranInOrder).toEqual([
      "owner notification job",
      "waiting job",
      "waiting job",
      "waiting job",
    ]);
  });

  test("one job's waiting run keeps no other job's from being queued", async () => {
    const first: DispatchedOwnerNotificationJob = register("First");
    const second: DispatchedOwnerNotificationJob = register("Second");

    await queueRunsIn(1, [first]);
    await queueRunsIn(2, [first, second]);
    await queueRunsIn(3, [first, second]);

    expect(await jobsOf(first, ["wait"])).toHaveLength(1);
    expect(await jobsOf(second, ["wait"])).toHaveLength(1);
  });

  test("a run of the schedule an earlier release left runs, and the schedule is retired once no running server claims it", async () => {
    const job: DispatchedOwnerNotificationJob = register("LeftBehind");

    await leaveScheduleBehind(job.jobName);
    expect(await schedulesNamed(job.jobName)).toBe(1);

    await startWorker();

    await waitFor("the schedule to be retired", async () => {
      return (await schedulesNamed(job.jobName)) === 0;
    });

    // The run it made ran, as a scheduled run did.
    await waitFor("its run", () => {
      return runsOf(job.jobName) >= 1;
    });
    expect(await jobsOf(job, ["failed"])).toHaveLength(0);
    expect(logger.info).toHaveBeenCalledWith(
      expect.stringContaining(`Removed the schedule of "${job.jobName}"`),
      expect.anything(),
    );
  });

  test("while a server of an earlier release claims the schedule, it runs and stays", async () => {
    const job: DispatchedOwnerNotificationJob = register("StillClaimed");

    await client.set(claimKey(job.jobName), "14.0.96", "PX", MINUTE);
    await leaveScheduleBehind(job.jobName);

    await startWorker();

    await waitFor("two of its runs", () => {
      return runsOf(job.jobName) >= 2;
    });
    expect(await schedulesNamed(job.jobName)).toBe(1);

    // That server stops, and its claim with it.
    await client.del(claimKey(job.jobName));

    await waitFor("the schedule to be retired", async () => {
      return (await schedulesNamed(job.jobName)) === 0;
    });
  });
});
