/**
 * @jest-environment-options {"customExportConditions": ["node", "require", "default"]}
 */
import type * as BullMQ from "bullmq";
import Project from "../../../../Models/DatabaseModels/Project";
import Queue from "../../../../Server/Infrastructure/Queue";
import Redis, { ClientType } from "../../../../Server/Infrastructure/Redis";
import Semaphore, {
  SemaphoreMutex,
} from "../../../../Server/Infrastructure/Semaphore";
import BillingService from "../../../../Server/Services/BillingService";
import ProjectService from "../../../../Server/Services/ProjectService";
import TeamMemberService from "../../../../Server/Services/TeamMemberService";
import TeamMemberSeatSyncJob, {
  TEAM_MEMBER_SEAT_SYNC_JOB,
} from "../../../../Server/Utils/Billing/TeamMemberSeatSyncJob";
import logger from "../../../../Server/Utils/Logger";
import SubscriptionPlan from "../../../../Types/Billing/SubscriptionPlan";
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
  it,
} from "@jest/globals";

/*
 * A PROJECT'S SEAT SYNCS ON A REAL VALKEY AND A REAL BULLMQ (#12354).
 *
 * A membership created or deleted queues the project's seat sync
 * (TeamMemberSeatSyncJob) instead of syncing the seats with the payment
 * provider there and then. Here the jobs go through Queue.addJob onto a
 * BullMQ queue of this suite's own, and a worker runs each as the Worker
 * does (ee Billing/Jobs/SyncTeamMemberSeats): the project's real seat sync
 * (TeamMemberService.updateSubscriptionSeatsByUniqueTeamMembersInProject),
 * with the project row, the people count and the payment provider in
 * memory. It shows:
 *
 *   - 500 people provisioned one at a time, as a SCIM push makes them, are
 *     synced with the payment provider once, to the 500: one update of the
 *     subscription's quantity, and one prorated invoice, not 500;
 *   - people added while the sync runs are synced by the one job BullMQ
 *     keeps after it, which counts them: every change is followed by a sync
 *     that starts after it, and the provider ends at the people the project
 *     has;
 *   - one sync at a time per project, and each project's burst is its own.
 *
 * The jest config maps "bullmq" to a stand-in (Tests/__mocks__/bullmq.js),
 * so this suite loads the real one from its CommonJS build, as
 * NetworkSiteRollupQueueValkey.test.ts does.
 *
 * It needs Valkey: CI's test-setup.sh starts one on localhost:6310, which
 * TestRedisOptions points at. Locally, a disposable one:
 *
 *   docker run -d --rm -p 16354:6379 valkey/valkey:9.1-alpine
 *   TEAM_MEMBER_SEAT_SYNC_TEST_REDIS_URL=redis://localhost:16354 \
 *     npx jest Tests/Server/Utils/Billing/TeamMemberSeatSyncValkey.test.ts
 */

jest.mock("../../../../Server/EnvironmentConfig", () => {
  const config: Record<string, unknown> = {
    ...jest.requireActual("../../../../Server/EnvironmentConfig"),
  };

  Object.defineProperty(config, "__esModule", { value: true });
  Object.defineProperty(config, "IsBillingEnabled", {
    configurable: true,
    enumerable: true,
    get: (): boolean => {
      return true;
    },
  });

  return config;
});

const redisUrl: string | undefined =
  process.env["TEAM_MEMBER_SEAT_SYNC_TEST_REDIS_URL"];

const PLAN_ID: string = "price_growth_monthly";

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

// A project as the seat sync sees it, kept in memory.
interface ProjectState {
  projectId: ObjectID;
  subscriptionId: string;
  // The people it has, as the count reads them.
  people: number;
  // The seats the project row says the provider holds.
  acknowledgedSeats: number | null;
  // Each quantity the provider was given, in order: one invoice each.
  quantitiesSent: Array<number>;
  inFlight: number;
  maxInFlight: number;
}

let client: TestRedisClient;
let bullmq: typeof BullMQ;
let queue: BullMQ.Queue;
let worker: BullMQ.Worker | null = null;
let projects: Map<string, ProjectState>;
let jobNames: Array<string>;

// Called while a sync is with the provider: where a test adds people.
let whileWithProvider: ((state: ProjectState) => Promise<void>) | null;

const ORIGINAL_DELAY_MS: number = TeamMemberSeatSyncJob.DELAY_MS;
const ORIGINAL_BACKOFF_MS: number = TeamMemberSeatSyncJob.JOB_BACKOFF_MS;

function addProject(people: number): ProjectState {
  const state: ProjectState = {
    projectId: ObjectID.generate(),
    subscriptionId: `sub_${ObjectID.generate().toString()}`,
    people: people,
    acknowledgedSeats: people,
    quantitiesSent: [],
    inFlight: 0,
    maxInFlight: 0,
  };

  projects.set(state.projectId.toString(), state);

  return state;
}

function stateOf(projectId: ObjectID | string): ProjectState {
  return projects.get(projectId.toString())!;
}

// A membership created, as TeamMemberService.onCreateSuccess follows it.
async function personJoins(state: ProjectState): Promise<void> {
  state.people++;

  await (
    TeamMemberService as unknown as {
      syncSubscriptionSeatsAfterMembershipChange: (
        projectId: ObjectID,
      ) => Promise<void>;
    }
  ).syncSubscriptionSeatsAfterMembershipChange(state.projectId);
}

// The project's seat sync, as the Worker runs it (SyncTeamMemberSeats).
async function processor(job: BullMQ.Job): Promise<void> {
  jobNames.push(job.name);

  await TeamMemberService.updateSubscriptionSeatsByUniqueTeamMembersInProject(
    new ObjectID(String((job.data as Record<string, unknown>)["projectId"])),
  );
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

beforeAll(async () => {
  client = await connectTestRedis(redisUrl);

  const realBullMq: string = "bullmq/dist/cjs/index.js";
  bullmq = (await import(realBullMq)) as typeof BullMQ;

  queue = new bullmq.Queue(`team-member-seat-sync-${ObjectID.generate()}`, {
    connection: connection(),
    skipVersionCheck: true,
  });
  await queue.waitUntilReady();
});

beforeEach(() => {
  projects = new Map<string, ProjectState>();
  jobNames = [];
  whileWithProvider = null;

  // A short burst window, so the suite runs in seconds.
  TeamMemberSeatSyncJob.DELAY_MS = 300;
  TeamMemberSeatSyncJob.JOB_BACKOFF_MS = 50;

  jest.spyOn(Redis, "getClient").mockReturnValue(client as ClientType);
  jest.spyOn(Redis, "isConnected").mockReturnValue(true);

  // The jobs go onto this suite's own queue, through Queue.addJob.
  jest.spyOn(Queue, "getQueue").mockReturnValue(queue as never);

  for (const level of ["debug", "info", "warn", "error"] as const) {
    jest.spyOn(logger, level).mockImplementation((): void => {
      return undefined;
    });
  }

  // BullMQ keeps one job of a project at a time; the lock is not shown here.
  jest.spyOn(Semaphore, "lock").mockResolvedValue({} as SemaphoreMutex);
  jest.spyOn(Semaphore, "release").mockResolvedValue(undefined);

  jest
    .spyOn(SubscriptionPlan, "getSubscriptionPlanById")
    .mockReturnValue(
      new SubscriptionPlan(
        PLAN_ID,
        "price_growth_yearly",
        "Growth",
        20,
        200,
        1,
        14,
      ),
    );

  jest.spyOn(ProjectService, "findOneById").mockImplementation((async (data: {
    id: ObjectID;
  }): Promise<Project> => {
    const state: ProjectState = stateOf(data.id);
    const project: Project = new Project(state.projectId);

    project.paymentProviderSubscriptionId = state.subscriptionId;
    project.paymentProviderPlanId = PLAN_ID;
    project.setColumnValue(
      "paymentProviderSubscriptionSeats",
      state.acknowledgedSeats,
    );

    return project;
  }) as never);

  jest
    .spyOn(ProjectService, "updateSubscriptionSeats")
    .mockImplementation((async (update: {
      projectId: ObjectID;
      seats: number | null;
    }): Promise<number> => {
      stateOf(update.projectId).acknowledgedSeats = update.seats;
      return 1;
    }) as never);

  jest
    .spyOn(TeamMemberService, "getUniqueTeamMemberCountInProject")
    .mockImplementation(async (projectId: ObjectID): Promise<number> => {
      return stateOf(projectId).people;
    });

  // The payment provider: a subscription read and an update, a while each.
  jest
    .spyOn(BillingService, "changeQuantity")
    .mockImplementation(
      async (subscriptionId: string, quantity: number): Promise<void> => {
        const state: ProjectState = [...projects.values()].find(
          (candidate: ProjectState): boolean => {
            return candidate.subscriptionId === subscriptionId;
          },
        )!;

        state.inFlight++;
        state.maxInFlight = Math.max(state.maxInFlight, state.inFlight);

        try {
          if (whileWithProvider) {
            await whileWithProvider(state);
          }

          await sleep(25);
          state.quantitiesSent.push(quantity);
        } finally {
          state.inFlight--;
        }
      },
    );
});

afterEach(async () => {
  if (worker) {
    await worker.close();
    worker = null;
  }

  await queue.obliterate({ force: true });

  TeamMemberSeatSyncJob.DELAY_MS = ORIGINAL_DELAY_MS;
  TeamMemberSeatSyncJob.JOB_BACKOFF_MS = ORIGINAL_BACKOFF_MS;

  jest.restoreAllMocks();
});

afterAll(async () => {
  await queue.close();
  await client.quit();
});

describe("a project's seat syncs on BullMQ", () => {
  it("500 people provisioned one at a time are synced once, to the 500: one update and one invoice", async () => {
    const state: ProjectState = addProject(12);

    for (let person: number = 0; person < 500; person++) {
      await personJoins(state);
    }

    await startWorker();
    await idle();

    expect(state.quantitiesSent).toEqual([512]);
    expect(state.acknowledgedSeats).toBe(512);
    expect(jobNames).toEqual([TEAM_MEMBER_SEAT_SYNC_JOB]);
  });

  it("people added while the sync is with the provider are synced by the one job kept after it, which counts them", async () => {
    const state: ProjectState = addProject(3);
    let addedWhileSyncing: number = 0;

    whileWithProvider = async (syncing: ProjectState): Promise<void> => {
      if (syncing.quantitiesSent.length > 0) {
        return;
      }

      // Forty more people while the first sync is with the provider.
      for (let person: number = 0; person < 40; person++) {
        await personJoins(syncing);
        addedWhileSyncing++;
      }
    };

    await startWorker();

    for (let person: number = 0; person < 10; person++) {
      await personJoins(state);
    }

    await idle();

    expect(addedWhileSyncing).toBe(40);
    expect(state.quantitiesSent).toEqual([13, 53]);
    expect(state.acknowledgedSeats).toBe(53);
    expect(state.maxInFlight).toBe(1);
  });

  it("a burst that outlasts the window is synced a few times, one at a time, and ends at the people the project has", async () => {
    const state: ProjectState = addProject(0);

    await startWorker();

    // Two seconds of SCIM provisioning: a person every 4 ms.
    for (let person: number = 0; person < 500; person++) {
      await personJoins(state);
      await sleep(4);
    }

    await idle();

    expect(state.quantitiesSent.length).toBeGreaterThanOrEqual(1);
    expect(state.quantitiesSent.length).toBeLessThanOrEqual(12);
    expect(state.quantitiesSent[state.quantitiesSent.length - 1]).toBe(500);
    expect(state.acknowledgedSeats).toBe(500);
    expect(state.maxInFlight).toBe(1);
  });

  it("each project's burst is its own: two projects are synced once each", async () => {
    const first: ProjectState = addProject(1);
    const second: ProjectState = addProject(5);

    for (let person: number = 0; person < 50; person++) {
      await personJoins(first);
      await personJoins(second);
    }

    await startWorker();
    await idle();

    expect(first.quantitiesSent).toEqual([51]);
    expect(second.quantitiesSent).toEqual([55]);
  });
});
