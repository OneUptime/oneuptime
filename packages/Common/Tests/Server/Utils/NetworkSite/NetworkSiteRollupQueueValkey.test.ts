/**
 * @jest-environment-options {"customExportConditions": ["node", "require", "default"]}
 */
import type * as BullMQ from "bullmq";
import Queue from "../../../../Server/Infrastructure/Queue";
import Redis, { ClientType } from "../../../../Server/Infrastructure/Redis";
import NetworkSiteService from "../../../../Server/Services/NetworkSiteService";
import JobDeadline from "../../../../Server/Utils/JobDeadline";
import logger from "../../../../Server/Utils/Logger";
import NetworkSiteRollupQueue, {
  NETWORK_SITE_ROLLUP_JOB,
} from "../../../../Server/Utils/NetworkSite/NetworkSiteRollupQueue";
import ObjectID from "../../../../Types/ObjectID";
import {
  TestRedisClient,
  connectTestRedis,
} from "../../TestingUtils/Redis/TestRedisClient";
import getTestRedisConnectionOptions from "../../TestingUtils/Redis/TestRedisOptions";
import { SeededRandom, seededRandom } from "../../../Helpers/SeededRandom";
import {
  afterAll,
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  it,
} from "@jest/globals";

/*
 * THE NETWORK SITE ROLLUP QUEUE ON A REAL VALKEY AND A REAL BULLMQ (#12355).
 *
 * NetworkSiteRollupQueue.test.ts and NetworkSiteRollupCoalescing.test.ts
 * run the queue on stand-ins: a Valkey of a few set commands
 * (FakeSiteRollupRedis), and BullMQ's deduplication as this code relies on
 * it (DeduplicatedQueueInMemory). This suite holds both to the real thing:
 *
 *   - the due and taken sets, on Valkey: SUNIONSTORE, DEL and EXPIRE in one
 *     MULTI, a set left empty is gone, a site marked while a job runs stays
 *     due for the next job;
 *   - the project's job, through Queue.addJob onto a BullMQ queue of this
 *     suite's own, taken by a worker of four slots: a burst gathers into one
 *     job; a status change made while the job runs is rolled up by the one
 *     job BullMQ keeps after it; one job at a time per project, each site
 *     once per job; a job out of time hands the rest to the next job at
 *     once; a job that fails is run again and rolls up the sites it took.
 *
 * Sites roll up to the worst status of the devices under them, in a model
 * here (the rollup engine itself is NetworkSiteRollupCoalescing.test.ts's):
 * a rollup reads the devices, takes a while, then writes what it read, so
 * a status change can land in between.
 *
 * The jest config maps "bullmq" to a stand-in (Tests/__mocks__/bullmq.js),
 * so this suite loads the real one from its CommonJS build, as
 * AIInvestigationQueueFairShareValkey.test.ts does.
 *
 * It needs Valkey: CI's test-setup.sh starts one on localhost:6310, which
 * TestRedisOptions points at. Locally, a disposable one:
 *
 *   docker run -d --rm -p 16355:6379 valkey/valkey:9.1-alpine
 *   NETWORK_SITE_ROLLUP_TEST_REDIS_URL=redis://localhost:16355 \
 *     npx jest Tests/Server/Utils/NetworkSite/NetworkSiteRollupQueueValkey.test.ts
 */

const redisUrl: string | undefined =
  process.env["NETWORK_SITE_ROLLUP_TEST_REDIS_URL"];

function connection(): BullMQ.ConnectionOptions {
  if (redisUrl) {
    const url: URL = new URL(redisUrl);

    return {
      host: url.hostname,
      port: Number(url.port || 6379),
      maxRetriesPerRequest: null,
    };
  }

  return {
    ...getTestRedisConnectionOptions(),
    lazyConnect: false,
    maxRetriesPerRequest: null,
  };
}

function sleep(ms: number): Promise<void> {
  return new Promise<void>((resolve: () => void) => {
    setTimeout(resolve, ms);
  });
}

function sorted(ids: Array<ObjectID | string>): Array<string> {
  return ids
    .map((id: ObjectID | string): string => {
      return id.toString();
    })
    .sort();
}

// 0 Operational, 1 Degraded, 2 Offline.
type Status = 0 | 1 | 2;

/*
 * A project's estate: a root, two markets, two stores in each, two devices
 * in each store.
 */
interface Estate {
  projectId: ObjectID;
  root: string;
  markets: Array<string>;
  stores: Array<string>;
  devices: Array<{ siteId: string; status: Status }>;
  parentOf: Map<string, string | null>;
  // What each site's rollups wrote, in order; the last is its status.
  writes: Map<string, Array<Status>>;
}

// The jobs of a project.
interface ProjectRuns {
  // The sites each job rolled up, in order.
  runs: Array<Array<string>>;
  startedAt: Array<number>;
  endedAt: Array<number>;
  current: Array<string> | null;
  inFlight: number;
  maxInFlight: number;
}

let client: TestRedisClient;
let bullmq: typeof BullMQ;
let queue: BullMQ.Queue;
let worker: BullMQ.Worker | null = null;

let estateOfSite: Map<string, Estate>;
let runsByProject: Map<string, ProjectRuns>;
let jobNames: Array<string>;

// Status changes made while their project's job ran.
let changesWhileJobRan: number;

// Called between a rollup's read and its write: where a test lands a change.
let betweenReadAndWrite: ((siteId: string) => Promise<void>) | null;

// How long a rollup takes after its read.
let rollupMs: () => number;

// The deadline of a project's job, by how many jobs of it ran before.
let deadlineFor: (run: number) => JobDeadline;

/*
 * Rollups a test holds between their read and their write, let go after
 * each test, so a test that fails while one waits leaves no job running.
 */
let heldRollups: Array<() => void>;

const ORIGINAL_DELAY_MS: number = NetworkSiteRollupQueue.DELAY_MS;
const ORIGINAL_BACKOFF_MS: number = NetworkSiteRollupQueue.JOB_BACKOFF_MS;

function buildEstate(): Estate {
  const estate: Estate = {
    projectId: ObjectID.generate(),
    root: ObjectID.generate().toString(),
    markets: [],
    stores: [],
    devices: [],
    parentOf: new Map<string, string | null>(),
    writes: new Map<string, Array<Status>>(),
  };

  estate.parentOf.set(estate.root, null);

  for (let market: number = 0; market < 2; market++) {
    const marketId: string = ObjectID.generate().toString();
    estate.markets.push(marketId);
    estate.parentOf.set(marketId, estate.root);

    for (let store: number = 0; store < 2; store++) {
      const storeId: string = ObjectID.generate().toString();
      estate.stores.push(storeId);
      estate.parentOf.set(storeId, marketId);
      estate.devices.push(
        { siteId: storeId, status: 0 },
        { siteId: storeId, status: 0 },
      );
    }
  }

  // Everything Operational, and rolled up so.
  for (const siteId of estate.parentOf.keys()) {
    estate.writes.set(siteId, [0]);
    estateOfSite.set(siteId, estate);
  }

  return estate;
}

// Root first, as getAncestorIds answers.
function ancestorsOf(estate: Estate, siteId: string): Array<string> {
  const ancestors: Array<string> = [];
  let parentId: string | null = estate.parentOf.get(siteId) ?? null;

  while (parentId) {
    ancestors.unshift(parentId);
    parentId = estate.parentOf.get(parentId) ?? null;
  }

  return ancestors;
}

// What a rollup of the site would say now: the worst device under it.
function worstUnder(estate: Estate, siteId: string): Status {
  let worst: Status = 0;

  for (const device of estate.devices) {
    if (
      (device.siteId === siteId ||
        ancestorsOf(estate, device.siteId).includes(siteId)) &&
      device.status > worst
    ) {
      worst = device.status;
    }
  }

  return worst;
}

function statusOf(estate: Estate, siteId: string): Status {
  const writes: Array<Status> = estate.writes.get(siteId)!;
  return writes[writes.length - 1]!;
}

function runsOf(projectId: ObjectID | string): ProjectRuns {
  const key: string = projectId.toString();
  let record: ProjectRuns | undefined = runsByProject.get(key);

  if (!record) {
    record = {
      runs: [],
      startedAt: [],
      endedAt: [],
      current: null,
      inFlight: 0,
      maxInFlight: 0,
    };
    runsByProject.set(key, record);
  }

  return record;
}

/*
 * A monitor's status change, as the bridge makes it: the device stamped,
 * then its site marked due.
 */
async function statusChanges(
  estate: Estate,
  device: number,
  status: Status,
): Promise<void> {
  estate.devices[device]!.status = status;

  if (runsOf(estate.projectId).inFlight > 0) {
    changesWhileJobRan++;
  }

  expect(
    await NetworkSiteRollupQueue.markDue({
      projectId: estate.projectId,
      siteIds: [new ObjectID(estate.devices[device]!.siteId)],
    }),
  ).toBe(true);
}

// The project's job, as the Worker runs it (RecomputeDueRollups).
async function processor(job: BullMQ.Job): Promise<void> {
  jobNames.push(job.name);

  const projectId: string = String(
    (job.data as Record<string, unknown>)["projectId"],
  );
  const record: ProjectRuns = runsOf(projectId);
  const run: Array<string> = [];
  const deadline: JobDeadline = deadlineFor(record.runs.length);

  record.inFlight++;
  record.maxInFlight = Math.max(record.maxInFlight, record.inFlight);
  record.current = run;
  record.startedAt.push(Date.now());

  try {
    await NetworkSiteService.recomputeDueRollups({
      projectId: new ObjectID(projectId),
      deadline: deadline,
    });
  } finally {
    record.runs.push(run);
    record.endedAt.push(Date.now());
    record.current = null;
    record.inFlight--;
  }
}

async function startWorker(): Promise<void> {
  worker = new bullmq.Worker(queue.name, processor, {
    connection: connection(),
    concurrency: 4,
  });

  await worker.waitUntilReady();
}

// Until no job waits, waits out a delay or runs.
async function idle(timeoutMs: number = 30_000): Promise<void> {
  const until: number = Date.now() + timeoutMs;

  for (;;) {
    const counts: Record<string, number> = await queue.getJobCounts(
      "waiting",
      "active",
      "delayed",
      "prioritized",
      "waiting-children",
      "paused",
    );

    if (
      Object.values(counts).every((count: number): boolean => {
        return count === 0;
      })
    ) {
      return;
    }

    if (Date.now() > until) {
      throw new Error(
        `The queue still had jobs after ${timeoutMs} ms: ${JSON.stringify(counts)}`,
      );
    }

    await sleep(20);
  }
}

// Every site at the status its devices give it.
function expectSettled(estate: Estate): void {
  for (const siteId of estate.parentOf.keys()) {
    expect({ siteId: siteId, status: statusOf(estate, siteId) }).toEqual({
      siteId: siteId,
      status: worstUnder(estate, siteId),
    });
  }
}

// Nothing due and nothing taken: every mark was rolled up.
async function expectNothingLeft(estate: Estate): Promise<void> {
  expect(
    await client.exists(
      NetworkSiteRollupQueue.getDueKey(estate.projectId),
      NetworkSiteRollupQueue.getTakenKey(estate.projectId),
    ),
  ).toBe(0);
}

// One job at a time, and no site twice in a job.
function expectOneJobAtATime(estate: Estate): void {
  const record: ProjectRuns = runsOf(estate.projectId);

  expect(record.maxInFlight).toBe(1);

  for (const run of record.runs) {
    expect(new Set(run).size).toBe(run.length);
  }
}

beforeAll(async () => {
  client = await connectTestRedis(redisUrl);

  const realBullMq: string = "bullmq/dist/cjs/index.js";
  bullmq = (await import(realBullMq)) as typeof BullMQ;

  queue = new bullmq.Queue(`network-site-rollup-${ObjectID.generate()}`, {
    connection: connection(),
    skipVersionCheck: true,
  });
  await queue.waitUntilReady();
});

beforeEach(() => {
  estateOfSite = new Map<string, Estate>();
  runsByProject = new Map<string, ProjectRuns>();
  jobNames = [];
  changesWhileJobRan = 0;
  betweenReadAndWrite = null;
  rollupMs = (): number => {
    return 0;
  };
  deadlineFor = (): JobDeadline => {
    return JobDeadline.none();
  };
  heldRollups = [];

  jest.spyOn(Redis, "getClient").mockReturnValue(client as ClientType);
  jest.spyOn(Redis, "isConnected").mockReturnValue(true);

  // The jobs go onto this suite's own queue, through Queue.addJob.
  jest.spyOn(Queue, "getQueue").mockReturnValue(queue as never);

  for (const level of ["debug", "info", "warn", "error"] as const) {
    jest.spyOn(logger, level).mockImplementation((): void => {
      return undefined;
    });
  }

  jest.spyOn(NetworkSiteService, "getAncestorIds").mockImplementation((async (
    siteId: ObjectID,
  ): Promise<Array<ObjectID>> => {
    const estate: Estate = estateOfSite.get(siteId.toString())!;

    return ancestorsOf(estate, siteId.toString()).map(
      (id: string): ObjectID => {
        return new ObjectID(id);
      },
    );
  }) as never);

  // A rollup reads the devices under the site, takes a while, then writes.
  jest
    .spyOn(NetworkSiteService, "recomputeRollupForSite")
    .mockImplementation((async (siteId: ObjectID): Promise<void> => {
      const id: string = siteId.toString();
      const estate: Estate = estateOfSite.get(id)!;
      const run: Array<string> | null = runsOf(estate.projectId).current;

      if (!run) {
        throw new Error(`Site ${id} was rolled up outside its project's job.`);
      }

      run.push(id);

      const read: Status = worstUnder(estate, id);

      if (betweenReadAndWrite) {
        await betweenReadAndWrite(id);
      }

      const ms: number = rollupMs();

      if (ms > 0) {
        await sleep(ms);
      }

      estate.writes.get(id)!.push(read);
    }) as never);
});

afterEach(async () => {
  jest.restoreAllMocks();

  NetworkSiteRollupQueue.DELAY_MS = ORIGINAL_DELAY_MS;
  NetworkSiteRollupQueue.JOB_BACKOFF_MS = ORIGINAL_BACKOFF_MS;

  for (const letGo of heldRollups) {
    letGo();
  }

  if (worker) {
    await worker.close();
    worker = null;
  }

  await queue.obliterate({ force: true });

  const projectIds: Set<string> = new Set<string>(
    [...estateOfSite.values()].map((estate: Estate): string => {
      return estate.projectId.toString();
    }),
  );

  for (const projectId of projectIds) {
    await client.del(
      NetworkSiteRollupQueue.getDueKey(projectId),
      NetworkSiteRollupQueue.getTakenKey(projectId),
    );
  }
});

afterAll(async () => {
  await queue.close();
  await client.quit();
});

describe("the sites due, on Valkey", () => {
  const DAY_SECONDS: number = 24 * 60 * 60;

  let projectId: ObjectID;
  let dueKey: string;
  let takenKey: string;
  let sites: Array<ObjectID>;

  beforeEach(() => {
    projectId = ObjectID.generate();
    dueKey = NetworkSiteRollupQueue.getDueKey(projectId);
    takenKey = NetworkSiteRollupQueue.getTakenKey(projectId);
    sites = [ObjectID.generate(), ObjectID.generate(), ObjectID.generate()];
  });

  afterEach(async () => {
    await client.del(
      dueKey,
      takenKey,
      NetworkSiteRollupQueue.getDueAloneKey(projectId),
      NetworkSiteRollupQueue.getTakenAloneKey(projectId),
    );
  });

  function markDue(siteIds: Array<ObjectID>): Promise<boolean> {
    return NetworkSiteRollupQueue.markDue({
      projectId: projectId,
      siteIds: siteIds,
    });
  }

  it("marks sites due in one set per project, kept for a day, and queues one job for every mark made while it waits", async () => {
    expect(await markDue([sites[0]!, sites[1]!])).toBe(true);
    expect(await markDue([sites[1]!, sites[2]!])).toBe(true);

    expect(sorted(await client.smembers(dueKey))).toEqual(sorted(sites));

    const ttl: number = await client.ttl(dueKey);
    expect(ttl).toBeGreaterThan(DAY_SECONDS - 60);
    expect(ttl).toBeLessThanOrEqual(DAY_SECONDS);

    // BullMQ dropped the second job: one waits out the burst's delay.
    const delayed: Array<BullMQ.Job> = await queue.getDelayed();
    expect(delayed.length).toBe(1);
    expect(delayed[0]!.name).toBe(NETWORK_SITE_ROLLUP_JOB);
    expect(delayed[0]!.data["projectId"]).toBe(projectId.toString());
    expect(delayed[0]!.opts.delay).toBe(NetworkSiteRollupQueue.DELAY_MS);
    expect(delayed[0]!.opts.attempts).toBe(NetworkSiteRollupQueue.JOB_ATTEMPTS);

    // Another project's mark queues that project's own job.
    const otherProjectId: ObjectID = ObjectID.generate();

    expect(
      await NetworkSiteRollupQueue.markDue({
        projectId: otherProjectId,
        siteIds: [ObjectID.generate()],
      }),
    ).toBe(true);
    expect(await queue.getDelayedCount()).toBe(2);

    await client.del(NetworkSiteRollupQueue.getDueKey(otherProjectId));
  });

  it("takes every site due at once, and leaves a site marked meanwhile due for the next job", async () => {
    await markDue([sites[0]!, sites[1]!]);

    expect(
      sorted(await NetworkSiteRollupQueue.takeDueSites(projectId)),
    ).toEqual(sorted([sites[0]!, sites[1]!]));
    expect(await client.exists(dueKey)).toBe(0);
    expect(sorted(await client.smembers(takenKey))).toEqual(
      sorted([sites[0]!, sites[1]!]),
    );
    expect(await client.ttl(takenKey)).toBeGreaterThan(DAY_SECONDS - 60);

    // A status change while the job rolls them up.
    await markDue([sites[2]!]);

    await NetworkSiteRollupQueue.finish({
      projectId: projectId,
      notReached: [],
    });

    expect(await client.exists(takenKey)).toBe(0);
    expect(await client.smembers(dueKey)).toEqual([sites[2]!.toString()]);
  });

  it("takes the sites a job that did not finish took, with those due since", async () => {
    await markDue([sites[0]!]);
    await NetworkSiteRollupQueue.takeDueSites(projectId);

    // That job stopped part way; a status change since.
    await markDue([sites[1]!]);

    expect(
      sorted(await NetworkSiteRollupQueue.takeDueSites(projectId)),
    ).toEqual(sorted([sites[0]!, sites[1]!]));
  });

  it("leaves no set behind when nothing is due", async () => {
    expect(await NetworkSiteRollupQueue.takeDueSites(projectId)).toEqual([]);
    expect(await client.exists(dueKey, takenKey)).toBe(0);

    await NetworkSiteRollupQueue.finish({
      projectId: projectId,
      notReached: [],
    });
    expect(await client.exists(dueKey, takenKey)).toBe(0);
  });

  /*
   * The stale-rollup sweep's sites (#12374), each to roll up by itself:
   * sets of their own under the project's hash tag, taken and put back
   * apart, and finish() done with both in one MULTI.
   */
  it("keeps the sites to roll up by themselves apart, and puts each not reached back as it was marked", async () => {
    const dueAloneKey: string =
      NetworkSiteRollupQueue.getDueAloneKey(projectId);
    const takenAloneKey: string =
      NetworkSiteRollupQueue.getTakenAloneKey(projectId);

    await markDue([sites[0]!]);
    expect(
      await NetworkSiteRollupQueue.markDue({
        projectId: projectId,
        siteIds: [sites[1]!, sites[2]!],
        alone: true,
      }),
    ).toBe(true);

    expect(await client.smembers(dueKey)).toEqual([sites[0]!.toString()]);
    expect(sorted(await client.smembers(dueAloneKey))).toEqual(
      sorted([sites[1]!, sites[2]!]),
    );
    expect(await client.ttl(dueAloneKey)).toBeGreaterThan(DAY_SECONDS - 60);

    expect(
      sorted(await NetworkSiteRollupQueue.takeDueSites(projectId)),
    ).toEqual([sites[0]!.toString()]);
    expect(
      sorted(await NetworkSiteRollupQueue.takeDueSitesAlone(projectId)),
    ).toEqual(sorted([sites[1]!, sites[2]!]));
    expect(await client.exists(dueAloneKey)).toBe(0);
    expect(await client.ttl(takenAloneKey)).toBeGreaterThan(DAY_SECONDS - 60);

    await NetworkSiteRollupQueue.finish({
      projectId: projectId,
      notReached: [sites[0]!],
      notReachedAlone: [sites[2]!],
    });

    expect(await client.exists(takenKey, takenAloneKey)).toBe(0);
    expect(await client.smembers(dueKey)).toEqual([sites[0]!.toString()]);
    expect(await client.smembers(dueAloneKey)).toEqual([sites[2]!.toString()]);
    expect(await client.ttl(dueAloneKey)).toBeGreaterThan(DAY_SECONDS - 60);
  });

  it("puts the sites a job did not reach back, kept for a day", async () => {
    await markDue(sites);
    await NetworkSiteRollupQueue.takeDueSites(projectId);

    await NetworkSiteRollupQueue.finish({
      projectId: projectId,
      notReached: [sites[1]!, sites[2]!],
    });

    expect(sorted(await client.smembers(dueKey))).toEqual(
      sorted([sites[1]!, sites[2]!]),
    );
    expect(await client.ttl(dueKey)).toBeGreaterThan(DAY_SECONDS - 60);
    expect(await client.exists(takenKey)).toBe(0);
  });
});

describe("the project's job, on BullMQ", () => {
  beforeEach(async () => {
    await startWorker();
  });

  it("rolls a burst up in one job, once its delay is out, each affected site once, the lowest first", async () => {
    NetworkSiteRollupQueue.DELAY_MS = 1000;
    const estate: Estate = buildEstate();

    // Twelve status changes, every device of the estate.
    for (let device: number = 0; device < 8; device++) {
      await statusChanges(estate, device, 2);
    }

    for (let device: number = 0; device < 8; device += 2) {
      await statusChanges(estate, device, 1);
    }

    // One job waits out the burst's delay; nothing is rolled up yet.
    expect(await queue.getDelayedCount()).toBe(1);
    expect(runsOf(estate.projectId).runs).toEqual([]);

    await idle();

    const runs: Array<Array<string>> = runsOf(estate.projectId).runs;

    expect(runs.length).toBe(1);
    expect(sorted(runs[0]!.slice(0, 4))).toEqual(sorted(estate.stores));
    expect(sorted(runs[0]!.slice(4, 6))).toEqual(sorted(estate.markets));
    expect(runs[0]![6]).toBe(estate.root);
    expect(runs[0]!.length).toBe(7);
    expect(jobNames).toEqual([NETWORK_SITE_ROLLUP_JOB]);

    expectSettled(estate);
    await expectNothingLeft(estate);
  });

  it("rolls a site up again in the job BullMQ keeps after the running one, when its devices changed after that job read them", async () => {
    NetworkSiteRollupQueue.DELAY_MS = 100;
    const estate: Estate = buildEstate();
    const [store0, store1] = estate.stores as [string, string];
    const market0: string = estate.markets[0]!;

    // The first job's rollup of store 0 has read its devices and waits.
    let hasRead!: () => void;
    const read: Promise<void> = new Promise<void>((resolve: () => void) => {
      hasRead = resolve;
    });
    let release!: () => void;
    const released: Promise<void> = new Promise<void>((resolve: () => void) => {
      release = resolve;
    });
    heldRollups.push(release);

    betweenReadAndWrite = async (siteId: string): Promise<void> => {
      if (siteId === store0) {
        betweenReadAndWrite = null;
        hasRead();
        await released;
      }
    };

    await statusChanges(estate, 0, 2);
    await read;

    // Meanwhile: store 0's devices change again, and one of store 1's.
    await statusChanges(estate, 0, 0);
    await statusChanges(estate, 1, 1);
    await statusChanges(estate, 2, 2);

    // BullMQ keeps them one job, to run once this one is done: none waits yet.
    const counts: Record<string, number> = await queue.getJobCounts(
      "active",
      "waiting",
      "delayed",
      "prioritized",
    );

    expect({
      active: counts["active"],
      waiting: counts["waiting"],
      delayed: counts["delayed"],
      prioritized: counts["prioritized"],
    }).toEqual({ active: 1, waiting: 0, delayed: 0, prioritized: 0 });

    release();
    await idle();

    const runs: Array<Array<string>> = runsOf(estate.projectId).runs;

    expect(runs.length).toBe(2);
    expect(runs[0]).toEqual([store0, market0, estate.root]);
    expect(sorted(runs[1]!)).toEqual(
      sorted([store0, store1, market0, estate.root]),
    );

    // The first job wrote store 0 as it read it; the next, as it is now.
    expect(estate.writes.get(store0)).toEqual([0, 2, 1]);

    expectSettled(estate);
    expectOneJobAtATime(estate);
    await expectNothingLeft(estate);
  });

  it("leaves every site of two projects at the status its devices give it, after a stream of status changes some of which land mid-rollup", async () => {
    NetworkSiteRollupQueue.DELAY_MS = 40;

    // The same stream of status changes every run (Tests/Helpers/SeededRandom).
    const changes: SeededRandom = seededRandom(12355);
    const durations: SeededRandom = seededRandom(8103);
    rollupMs = (): number => {
      return 2 + durations(10);
    };

    const estates: Array<Estate> = [buildEstate(), buildEstate()];

    for (let change: number = 0; change < 160; change++) {
      const estate: Estate = estates[changes(2)]!;

      await statusChanges(estate, changes(8), changes(3) as Status);

      if (changes() < 0.3) {
        await sleep(changes(25));
      }
    }

    await idle();

    // Some changes did land while their project's job ran.
    expect(changesWhileJobRan).toBeGreaterThan(0);

    for (const estate of estates) {
      expectSettled(estate);
      expectOneJobAtATime(estate);
      await expectNothingLeft(estate);
    }
  });

  it("hands the sites a job had no time for to the project's next job, which runs at once", async () => {
    NetworkSiteRollupQueue.DELAY_MS = 1500;
    const estate: Estate = buildEstate();

    // The first job runs out of time during its second rollup.
    const firstDeadline: JobDeadline = new JobDeadline();
    let rollups: number = 0;

    deadlineFor = (run: number): JobDeadline => {
      return run === 0 ? firstDeadline : JobDeadline.none();
    };
    betweenReadAndWrite = async (): Promise<void> => {
      rollups++;

      if (rollups === 2) {
        firstDeadline.end();
      }
    };

    for (let device: number = 0; device < 8; device++) {
      await statusChanges(estate, device, 2);
    }

    await idle();

    const record: ProjectRuns = runsOf(estate.projectId);

    expect(
      record.runs.map((run: Array<string>): number => {
        return run.length;
      }),
    ).toEqual([2, 5]);
    expect(new Set(record.runs.flat()).size).toBe(7);

    // Not a burst's delay later.
    expect(record.startedAt[1]! - record.endedAt[0]!).toBeLessThan(1000);

    expectSettled(estate);
    expectOneJobAtATime(estate);
    await expectNothingLeft(estate);
  });

  it("runs a job that failed again after its backoff, and the retry rolls up the sites it took", async () => {
    NetworkSiteRollupQueue.DELAY_MS = 50;
    NetworkSiteRollupQueue.JOB_BACKOFF_MS = 50;
    const estate: Estate = buildEstate();

    // The rollups are done; telling Valkey so fails, once.
    const finish: jest.SpyInstance = jest
      .spyOn(NetworkSiteRollupQueue, "finish")
      .mockRejectedValueOnce(new Error("Valkey went away") as never);

    await statusChanges(estate, 0, 2);
    await idle();

    const chain: Array<string> = [
      estate.stores[0]!,
      estate.markets[0]!,
      estate.root,
    ];

    expect(runsOf(estate.projectId).runs).toEqual([chain, chain]);
    expect(finish).toHaveBeenCalledTimes(2);

    expectSettled(estate);
    expectOneJobAtATime(estate);
    await expectNothingLeft(estate);
  });
});
