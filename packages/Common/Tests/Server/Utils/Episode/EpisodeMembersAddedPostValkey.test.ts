/**
 * @jest-environment-options {"customExportConditions": ["node", "require", "default"]}
 */
import type * as BullMQ from "bullmq";
import Queue, { QueueJob } from "../../../../Server/Infrastructure/Queue";
import Redis, { ClientType } from "../../../../Server/Infrastructure/Redis";
import AlertEpisodeMemberService from "../../../../Server/Services/AlertEpisodeMemberService";
import IncidentEpisodeMemberService from "../../../../Server/Services/IncidentEpisodeMemberService";
import EpisodeMembersAddedPost from "../../../../Server/Utils/Episode/EpisodeMembersAddedPost";
import { CreatedRecordType } from "../../../../Server/Utils/RecordCreatedFollowUp/RecordCreatedFollowUp";
import RecordCreatedFollowUpRun from "../../../../Server/Utils/RecordCreatedFollowUp/RecordCreatedFollowUpRun";
import ObjectID from "../../../../Types/ObjectID";
import {
  TestRedisClient,
  connectTestRedis,
} from "../../TestingUtils/Redis/TestRedisClient";
import getTestRedisConnectionOptions from "../../TestingUtils/Redis/TestRedisOptions";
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

jest.mock("../../../../Server/Utils/Logger");

/*
 * ONE "ADDED" MESSAGE PER EPISODE PER WINDOW, ON A REAL VALKEY AND BULLMQ
 * (#12325, AC 3).
 *
 * EpisodeMembersAddedPost.test.ts checks the line and its job against
 * stand-ins; only Valkey and BullMQ answer the rest: that the records a
 * rule adds in a window wait in one line, that BullMQ's deduplication keeps
 * one job per episode while it waits - and, while it runs, one more, which
 * it starts a window after it ends - so the episode's channels hear of
 * them at most once a window, and that a run which fails leaves them for
 * BullMQ's retry. The job runs on the follow-up queue's worker
 * (RecordCreatedFollowUpRun, as the Workers feature set runs it), down to
 * the member service's entry, which is a spy here.
 *
 * The window is 10 s; here it is shortened, as are the retries' waits.
 *
 * The jest config maps "bullmq" to a stand-in (Tests/__mocks__/bullmq.js),
 * so this suite loads the real one from its CommonJS build.
 *
 * It needs Valkey: CI's test-setup.sh starts one on localhost:6310, which
 * TestRedisOptions points at. Locally, a disposable one:
 *
 *   docker run -d --rm -p 16325:6379 valkey/valkey:9.1-alpine
 *   RECORD_CREATED_FOLLOW_UP_TEST_REDIS_URL=redis://localhost:16325 \
 *     npx jest Tests/Server/Utils/Episode/EpisodeMembersAddedPostValkey.test.ts
 */

const redisUrl: string | undefined =
  process.env["RECORD_CREATED_FOLLOW_UP_TEST_REDIS_URL"];

const WINDOW_MS: number = 600;

const saved: { windowMs: number; backoffMs: number } = {
  windowMs: EpisodeMembersAddedPost.WINDOW_MS,
  backoffMs: EpisodeMembersAddedPost.JOB_BACKOFF_MS,
};

function connection(): BullMQ.ConnectionOptions {
  if (redisUrl) {
    const url: URL = new URL(redisUrl);

    return {
      host: url.hostname,
      port: Number(url.port || 6379),
      ...(url.username ? { username: decodeURIComponent(url.username) } : {}),
      ...(url.password ? { password: decodeURIComponent(url.password) } : {}),
      maxRetriesPerRequest: null,
    };
  }

  return {
    ...getTestRedisConnectionOptions(),
    lazyConnect: false,
    maxRetriesPerRequest: null,
  };
}

// One entry the episode's job wrote: whose, naming which, filed when, and when it was written.
interface Entry {
  episodeId: string;
  recordIds: Array<string>;
  postedAt: Date | undefined;
  writtenAt: number;
}

let bullmq: typeof BullMQ;
let queue: BullMQ.Queue;
let client: TestRedisClient;
let workers: Array<BullMQ.Worker> = [];
let isReady: boolean = false;
const lineKeys: Array<string> = [];
const projects: Array<ObjectID> = [];

function startWorker(concurrency: number): BullMQ.Worker {
  const worker: BullMQ.Worker = new bullmq.Worker(
    queue.name,
    async (job: BullMQ.Job): Promise<void> => {
      await RecordCreatedFollowUpRun.run(job as unknown as QueueJob);
    },
    { connection: connection(), concurrency: concurrency },
  );
  workers.push(worker);
  return worker;
}

async function waitUntil(
  isDone: () => boolean,
  timeoutMs: number,
): Promise<void> {
  const until: number = Date.now() + timeoutMs;

  while (!isDone() && Date.now() < until) {
    await new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, 25);
    });
  }
}

function pause(ms: number): Promise<void> {
  return new Promise<void>((resolve: () => void) => {
    setTimeout(resolve, ms);
  });
}

function project(): ObjectID {
  const projectId: ObjectID = ObjectID.generate();
  projects.push(projectId);
  return projectId;
}

function episode(memberType: CreatedRecordType): ObjectID {
  const episodeId: ObjectID = ObjectID.generate();
  lineKeys.push(EpisodeMembersAddedPost.getLineKey(memberType, episodeId));
  return episodeId;
}

function records(count: number): Array<ObjectID> {
  const ids: Array<ObjectID> = [];

  for (let i: number = 0; i < count; i++) {
    ids.push(ObjectID.generate());
  }

  return ids;
}

function idsOf(ids: Array<ObjectID>): Array<string> {
  return ids.map((id: ObjectID): string => {
    return id.toString();
  });
}

// The entries the alert episodes' jobs write, through the member service.
function recordAlertEntries(
  write: (entry: Entry) => Promise<void> = async (): Promise<void> => {},
): Array<Entry> {
  const entries: Array<Entry> = [];

  jest
    .spyOn(AlertEpisodeMemberService, "createAlertsAddedFeedItem")
    .mockImplementation(
      async (data: {
        alertEpisodeId: ObjectID;
        alertIds: Array<ObjectID>;
        postedAt?: Date | undefined;
      }): Promise<void> => {
        const entry: Entry = {
          episodeId: data.alertEpisodeId.toString(),
          recordIds: idsOf(data.alertIds),
          postedAt: data.postedAt,
          writtenAt: Date.now(),
        };

        await write(entry);
        entries.push(entry);
      },
    );

  return entries;
}

// A grouping rule's add, as the engine queues it.
function added(data: {
  memberType?: CreatedRecordType;
  projectId: ObjectID;
  episodeId: ObjectID;
  recordIds: Array<ObjectID>;
}): Promise<boolean> {
  return EpisodeMembersAddedPost.queue({
    memberType: data.memberType || CreatedRecordType.Alert,
    projectId: data.projectId,
    episodeId: data.episodeId,
    recordIds: data.recordIds,
  });
}

async function jobsNotRunYet(): Promise<number> {
  return (
    (await queue.getWaitingCount()) +
    (await queue.getPrioritizedCount()) +
    (await queue.getDelayedCount())
  );
}

beforeAll(async () => {
  // First, as it gives up at once: without a Valkey the suite fails now.
  client = await connectTestRedis(redisUrl);

  const realBullMq: string = "bullmq/dist/cjs/index.js";
  bullmq = (await import(realBullMq)) as typeof BullMQ;

  queue = new bullmq.Queue(
    `episode-members-added-post-${ObjectID.generate().toString()}`,
    { connection: connection(), skipVersionCheck: true },
  );
  await queue.waitUntilReady();
  isReady = true;
});

beforeEach(() => {
  EpisodeMembersAddedPost.WINDOW_MS = WINDOW_MS;
  EpisodeMembersAddedPost.JOB_BACKOFF_MS = 100;

  // The jobs go onto this suite's own queue, through Queue.addJob.
  jest.spyOn(Queue, "getQueue").mockReturnValue(queue as never);
  jest.spyOn(Redis, "getClient").mockReturnValue(client as ClientType);
  jest.spyOn(Redis, "isConnected").mockReturnValue(true);
});

afterEach(async () => {
  for (const worker of workers) {
    await worker.close();
  }
  workers = [];

  EpisodeMembersAddedPost.WINDOW_MS = saved.windowMs;
  EpisodeMembersAddedPost.JOB_BACKOFF_MS = saved.backoffMs;
  jest.restoreAllMocks();

  if (!isReady) {
    return;
  }

  await queue.obliterate({ force: true });

  for (const key of lineKeys.splice(0)) {
    await client.del(key);
  }

  for (const projectId of projects.splice(0)) {
    await client.del(
      `record-created-follow-up:project-count:${projectId.toString()}`,
    );
  }
});

afterAll(async () => {
  if (isReady) {
    await queue.close();
  }

  if (client) {
    await client.quit();
  }
});

describe('an episode\'s "added" line on Valkey and BullMQ', () => {
  test("REGRESSION (AC 3): 200 alerts a rule adds in one window are one entry, naming them all in the order added, filed when the first was added - one job, a window after the first", async () => {
    const entries: Array<Entry> = recordAlertEntries();
    const projectId: ObjectID = project();
    const episodeId: ObjectID = episode(CreatedRecordType.Alert);
    const alertIds: Array<ObjectID> = records(200);
    const firstAddedAt: number = Date.now();

    for (const alertId of alertIds) {
      expect(
        await added({
          projectId: projectId,
          episodeId: episodeId,
          recordIds: [alertId],
        }),
      ).toBe(true);
    }

    // 200 adds, one job: BullMQ kept the first and dropped the rest.
    expect(await jobsNotRunYet()).toBe(1);
    expect(await queue.getDelayedCount()).toBe(1);

    startWorker(4);
    await waitUntil(() => {
      return entries.length > 0;
    }, 10_000);
    // Any second entry would come a window later: wait it out.
    await pause(WINDOW_MS * 2);

    expect(entries).toHaveLength(1);
    expect(entries[0]!.episodeId).toBe(episodeId.toString());
    expect(entries[0]!.recordIds).toEqual(idsOf(alertIds));
    expect(entries[0]!.postedAt!.getTime()).toBeGreaterThanOrEqual(
      firstAddedAt,
    );
    expect(entries[0]!.postedAt!.getTime()).toBeLessThan(firstAddedAt + 1000);
    expect(entries[0]!.writtenAt - firstAddedAt).toBeGreaterThanOrEqual(
      WINDOW_MS,
    );
    expect(
      await client.exists(
        EpisodeMembersAddedPost.getLineKey(CreatedRecordType.Alert, episodeId),
      ),
    ).toBe(0);
    expect(await jobsNotRunYet()).toBe(0);
  }, 30_000);

  test("REGRESSION (AC 3): added while the episode's entry is being written, they are named by exactly one job after it - a window after it ends, not at once", async () => {
    let letFirstFinish: () => void = () => {};
    const firstMayFinish: Promise<void> = new Promise<void>(
      (resolve: () => void) => {
        letFirstFinish = resolve;
      },
    );
    let writing: number = 0;
    let mostAtOnce: number = 0;
    let firstEndedAt: number = 0;

    const entries: Array<Entry> = recordAlertEntries(
      async (entry: Entry): Promise<void> => {
        writing++;
        mostAtOnce = Math.max(mostAtOnce, writing);

        if (entry.recordIds.length === 3) {
          // Slack is slow on the first: the episode's job stays active.
          await firstMayFinish;
          firstEndedAt = Date.now();
        }

        writing--;
      },
    );

    const projectId: ObjectID = project();
    const episodeId: ObjectID = episode(CreatedRecordType.Alert);
    const first: Array<ObjectID> = records(3);
    const second: Array<ObjectID> = records(5);

    await added({
      projectId: projectId,
      episodeId: episodeId,
      recordIds: first,
    });

    startWorker(4);
    await waitUntil(() => {
      return writing === 1;
    }, 10_000);
    expect(writing).toBe(1);

    // Added one by one while the episode's job is active: each asks for a job.
    for (const alertId of second) {
      await added({
        projectId: projectId,
        episodeId: episodeId,
        recordIds: [alertId],
      });
    }

    // BullMQ keeps one to run after the active one, not five - and has not queued it yet.
    expect(await jobsNotRunYet()).toBe(0);

    letFirstFinish();
    await waitUntil(() => {
      return entries.length === 2;
    }, 10_000);
    await pause(WINDOW_MS * 2);

    expect(
      entries.map((entry: Entry): Array<string> => {
        return entry.recordIds;
      }),
    ).toEqual([idsOf(first), idsOf(second)]);
    expect(mostAtOnce).toBe(1);

    // The second message a window after the first: at most one a window.
    expect(entries[1]!.writtenAt - firstEndedAt).toBeGreaterThanOrEqual(
      WINDOW_MS - 50,
    );
    expect(
      await client.exists(
        EpisodeMembersAddedPost.getLineKey(CreatedRecordType.Alert, episodeId),
      ),
    ).toBe(0);
  }, 30_000);

  test("each episode has its own job: two episodes' adds in one window are two entries, and an incident episode's goes through its own member service", async () => {
    const entries: Array<Entry> = recordAlertEntries();
    const incidentEntries: Array<Entry> = [];

    jest
      .spyOn(IncidentEpisodeMemberService, "createIncidentsAddedFeedItem")
      .mockImplementation(
        async (data: {
          incidentEpisodeId: ObjectID;
          incidentIds: Array<ObjectID>;
          postedAt?: Date | undefined;
        }): Promise<void> => {
          incidentEntries.push({
            episodeId: data.incidentEpisodeId.toString(),
            recordIds: idsOf(data.incidentIds),
            postedAt: data.postedAt,
            writtenAt: Date.now(),
          });
        },
      );

    const projectId: ObjectID = project();
    const checkout: ObjectID = episode(CreatedRecordType.Alert);
    const payments: ObjectID = episode(CreatedRecordType.Alert);
    const incidentEpisode: ObjectID = episode(CreatedRecordType.Incident);
    const checkoutAlerts: Array<ObjectID> = records(2);
    const paymentsAlerts: Array<ObjectID> = records(2);
    const incidents: Array<ObjectID> = records(2);

    for (let i: number = 0; i < 2; i++) {
      await added({
        projectId: projectId,
        episodeId: checkout,
        recordIds: [checkoutAlerts[i]!],
      });
      await added({
        projectId: projectId,
        episodeId: payments,
        recordIds: [paymentsAlerts[i]!],
      });
      await added({
        memberType: CreatedRecordType.Incident,
        projectId: projectId,
        episodeId: incidentEpisode,
        recordIds: [incidents[i]!],
      });
    }

    expect(await jobsNotRunYet()).toBe(3);

    startWorker(4);
    await waitUntil(() => {
      return entries.length === 2 && incidentEntries.length === 1;
    }, 10_000);
    await pause(WINDOW_MS * 2);

    expect(
      new Map(
        entries.map((entry: Entry): [string, Array<string>] => {
          return [entry.episodeId, entry.recordIds];
        }),
      ),
    ).toEqual(
      new Map([
        [checkout.toString(), idsOf(checkoutAlerts)],
        [payments.toString(), idsOf(paymentsAlerts)],
      ]),
    );
    expect(incidentEntries).toHaveLength(1);
    expect(incidentEntries[0]!.episodeId).toBe(incidentEpisode.toString());
    expect(incidentEntries[0]!.recordIds).toEqual(idsOf(incidents));
  }, 30_000);

  test("REGRESSION: a run that fails leaves them in the line, and BullMQ's retry names them all - once", async () => {
    let attempts: number = 0;
    const entries: Array<Entry> = recordAlertEntries(
      async (): Promise<void> => {
        attempts++;

        if (attempts === 1) {
          throw new Error("the worker stopped part-way");
        }
      },
    );

    const projectId: ObjectID = project();
    const episodeId: ObjectID = episode(CreatedRecordType.Alert);
    const alertIds: Array<ObjectID> = records(3);

    for (const alertId of alertIds) {
      await added({
        projectId: projectId,
        episodeId: episodeId,
        recordIds: [alertId],
      });
    }

    startWorker(4);
    await waitUntil(() => {
      return entries.length === 1;
    }, 10_000);
    await pause(WINDOW_MS * 2);

    expect(attempts).toBe(2);
    expect(entries).toHaveLength(1);
    expect(entries[0]!.recordIds).toEqual(idsOf(alertIds));
    expect(
      await client.exists(
        EpisodeMembersAddedPost.getLineKey(CreatedRecordType.Alert, episodeId),
      ),
    ).toBe(0);
  }, 30_000);
});
