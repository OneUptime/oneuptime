/**
 * @jest-environment-options {"customExportConditions": ["node", "require", "default"]}
 */
import type * as BullMQ from "bullmq";
import Project from "../../../../Models/DatabaseModels/Project";
import Queue from "../../../../Server/Infrastructure/Queue";
import Redis, { ClientType } from "../../../../Server/Infrastructure/Redis";
import BillingService from "../../../../Server/Services/BillingService";
import MonitorService from "../../../../Server/Services/MonitorService";
import PayAsYouGoBillingService from "../../../../Server/Services/PayAsYouGoBillingService";
import ProjectService from "../../../../Server/Services/ProjectService";
import type { LiveUsageAuthorization } from "../../../../Server/Types/Billing/LiveUsageAuthorization";
import { ActiveMonitoringMeteredPlan } from "../../../../Server/Types/Billing/MeteredPlan/AllMeteredPlans";
import ActiveMonitorLimit from "../../../../Server/Utils/Billing/ActiveMonitorLimit";
import ActiveMonitorUsageReportJob, {
  ACTIVE_MONITOR_USAGE_REPORT_JOB,
} from "../../../../Server/Utils/Billing/ActiveMonitorUsageReportJob";
import logger from "../../../../Server/Utils/Logger";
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
 * A PROJECT'S ACTIVE MONITOR USAGE REPORTS ON A REAL VALKEY AND A REAL
 * BULLMQ (#12372).
 *
 * A monitor created or deleted queues the project's usage report
 * (MonitorService.reportActiveMonitorsOf, ActiveMonitorUsageReportJob)
 * instead of counting the monitors under the limit's lock and writing a
 * usage record there and then. Here the jobs go through Queue.addJob onto
 * a BullMQ queue of this suite's own, and a worker runs each as the Worker
 * does (ee Billing/Jobs/ReportActiveMonitorUsage): the real report
 * (ActiveMonitoringMeteredPlan.reportQuantityToBillingProvider), with the
 * locked count, the payment check, the project row and the payment
 * provider in memory. It shows:
 *
 *   - 1,000 monitors created one at a time, as a Terraform apply makes
 *     them, are counted once, under the lock, and reported once, with the
 *     1,000: one payment check and one usage record, not 1,000 of each;
 *   - monitors created while the report runs are reported by the one job
 *     BullMQ keeps after it, which counts them: every change is followed by
 *     a report that starts after it;
 *   - a burst that outlasts the window is reported a few times, one at a
 *     time, and the provider's count and Project.currentActiveMonitorsCount
 *     reach the monitors the project has within the window after its last
 *     change;
 *   - each project's burst is its own.
 *
 * The jest config maps "bullmq" to a stand-in (Tests/__mocks__/bullmq.js),
 * so this suite loads the real one from its CommonJS build, as
 * NetworkSiteRollupQueueValkey.test.ts does.
 *
 * It needs Valkey: CI's test-setup.sh starts one on localhost:6310, which
 * TestRedisOptions points at. Locally, a disposable one:
 *
 *   docker run -d --rm -p 16372:6379 valkey/valkey:9.1-alpine
 *   ACTIVE_MONITOR_USAGE_TEST_REDIS_URL=redis://localhost:16372 \
 *     npx jest Tests/Server/Utils/Billing/ActiveMonitorUsageReportValkey.test.ts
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
  process.env["ACTIVE_MONITOR_USAGE_TEST_REDIS_URL"];

// The burst window here: short, so the suite runs in seconds.
const DELAY_MS: number = 300;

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

// A project as the usage report sees it, kept in memory.
interface ProjectState {
  projectId: ObjectID;
  meteredSubscriptionId: string;
  // The project's active monitors, as the locked count reads them.
  monitors: number;
  // Project.currentActiveMonitorsCount, as the locked count writes it.
  currentActiveMonitorsCount: number | null;
  // Each locked count, in order.
  counts: number;
  // Each live payment check, in order.
  paymentChecks: number;
  // Each quantity a usage record was written with, in order.
  usageRecords: Array<number>;
  // When the last change, and the last usage record, were made.
  lastChangeAt: number;
  lastUsageRecordAt: number;
  inFlight: number;
  maxInFlight: number;
}

let client: TestRedisClient;
let bullmq: typeof BullMQ;
let queue: BullMQ.Queue;
let worker: BullMQ.Worker | null = null;
let projects: Map<string, ProjectState>;
let jobNames: Array<string>;

// Called while a usage record is being written: where a test adds monitors.
let whileWithProvider: ((state: ProjectState) => Promise<void>) | null;

const ORIGINAL_DELAY_MS: number = ActiveMonitorUsageReportJob.DELAY_MS;
const ORIGINAL_BACKOFF_MS: number = ActiveMonitorUsageReportJob.JOB_BACKOFF_MS;

function addProject(monitors: number): ProjectState {
  const state: ProjectState = {
    projectId: ObjectID.generate(),
    meteredSubscriptionId: `sub_${ObjectID.generate().toString()}`,
    monitors: monitors,
    currentActiveMonitorsCount: monitors,
    counts: 0,
    paymentChecks: 0,
    usageRecords: [],
    lastChangeAt: 0,
    lastUsageRecordAt: 0,
    inFlight: 0,
    maxInFlight: 0,
  };

  projects.set(state.projectId.toString(), state);

  return state;
}

function stateOf(projectId: ObjectID | string): ProjectState {
  return projects.get(projectId.toString())!;
}

// A monitor created, or deleted, as MonitorService follows it.
async function monitorsChange(
  state: ProjectState,
  change: number,
): Promise<void> {
  state.monitors += change;
  state.lastChangeAt = Date.now();

  await MonitorService.reportActiveMonitorsOf(state.projectId);
}

// The project's usage report, as the Worker runs it (ReportActiveMonitorUsage).
async function processor(job: BullMQ.Job): Promise<void> {
  jobNames.push(job.name);

  await ActiveMonitoringMeteredPlan.reportQuantityToBillingProvider(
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

  queue = new bullmq.Queue(`active-monitor-usage-${ObjectID.generate()}`, {
    connection: connection(),
    skipVersionCheck: true,
  });
  await queue.waitUntilReady();
});

beforeEach(() => {
  projects = new Map<string, ProjectState>();
  jobNames = [];
  whileWithProvider = null;

  ActiveMonitorUsageReportJob.DELAY_MS = DELAY_MS;
  ActiveMonitorUsageReportJob.JOB_BACKOFF_MS = 50;

  jest.spyOn(Redis, "getClient").mockReturnValue(client as ClientType);
  jest.spyOn(Redis, "isConnected").mockReturnValue(true);

  // The jobs go onto this suite's own queue, through Queue.addJob.
  jest.spyOn(Queue, "getQueue").mockReturnValue(queue as never);

  for (const level of ["debug", "info", "warn", "error"] as const) {
    jest.spyOn(logger, level).mockImplementation((): void => {
      return undefined;
    });
  }

  // The count under the active monitor limit's lock, and its write.
  jest
    .spyOn(ActiveMonitorLimit, "refreshCount")
    .mockImplementation(async (projectId: ObjectID): Promise<number> => {
      const state: ProjectState = stateOf(projectId);

      state.counts++;
      state.currentActiveMonitorsCount = state.monitors;

      return state.monitors;
    });

  // A project with a payment method, checked live.
  jest
    .spyOn(PayAsYouGoBillingService, "authorizeUsageForReport")
    .mockImplementation((async (
      projectId: ObjectID,
    ): Promise<LiveUsageAuthorization> => {
      stateOf(projectId).paymentChecks++;

      return {
        projectId: projectId.toString(),
        decidedAt: Date.now(),
      } as unknown as LiveUsageAuthorization;
    }) as never);

  jest.spyOn(ProjectService, "findOneById").mockImplementation((async (data: {
    id: ObjectID;
  }): Promise<Project> => {
    const state: ProjectState = stateOf(data.id);
    const project: Project = new Project(state.projectId);

    project.paymentProviderMeteredSubscriptionId = state.meteredSubscriptionId;
    project.paymentProviderPlanId = "price_growth_monthly";

    return project;
  }) as never);

  jest
    .spyOn(ActiveMonitorLimit, "keepReportedCount")
    .mockResolvedValue(undefined);

  // The payment provider: a subscription read and a usage record, a while.
  jest
    .spyOn(BillingService, "addOrUpdateMeteredPricingOnSubscription")
    .mockImplementation(
      async (subscriptionId: string, _plan: unknown, quantity: number) => {
        const state: ProjectState = [...projects.values()].find(
          (candidate: ProjectState): boolean => {
            return candidate.meteredSubscriptionId === subscriptionId;
          },
        )!;

        state.inFlight++;
        state.maxInFlight = Math.max(state.maxInFlight, state.inFlight);

        try {
          if (whileWithProvider) {
            await whileWithProvider(state);
          }

          await sleep(25);
          state.usageRecords.push(quantity);
          state.lastUsageRecordAt = Date.now();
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

  ActiveMonitorUsageReportJob.DELAY_MS = ORIGINAL_DELAY_MS;
  ActiveMonitorUsageReportJob.JOB_BACKOFF_MS = ORIGINAL_BACKOFF_MS;

  jest.restoreAllMocks();
});

afterAll(async () => {
  await queue.close();
  await client.quit();
});

describe("a project's active monitor usage reports on BullMQ", () => {
  it("1,000 monitors created one at a time are counted once and reported once, with the 1,000: one payment check, one usage record", async () => {
    const state: ProjectState = addProject(0);

    for (let monitor: number = 0; monitor < 1000; monitor++) {
      await monitorsChange(state, 1);
    }

    // Nothing was counted or reported while they were created.
    expect(state.counts).toBe(0);
    expect(state.usageRecords).toEqual([]);

    await startWorker();
    await idle();

    expect(state.counts).toBe(1);
    expect(state.paymentChecks).toBe(1);
    expect(state.usageRecords).toEqual([1000]);
    expect(state.currentActiveMonitorsCount).toBe(1000);
    expect(jobNames).toEqual([ACTIVE_MONITOR_USAGE_REPORT_JOB]);
  });

  it("monitors created while the report is with the provider are reported by the one job kept after it, which counts them", async () => {
    const state: ProjectState = addProject(2);
    let createdWhileReporting: number = 0;

    whileWithProvider = async (reporting: ProjectState): Promise<void> => {
      if (reporting.usageRecords.length > 0) {
        return;
      }

      // Forty more monitors while the first report is with the provider.
      for (let monitor: number = 0; monitor < 40; monitor++) {
        await monitorsChange(reporting, 1);
        createdWhileReporting++;
      }
    };

    await startWorker();

    for (let monitor: number = 0; monitor < 10; monitor++) {
      await monitorsChange(state, 1);
    }

    await idle();

    expect(createdWhileReporting).toBe(40);
    expect(state.usageRecords).toEqual([12, 52]);
    expect(state.counts).toBe(2);
    expect(state.currentActiveMonitorsCount).toBe(52);
    expect(state.maxInFlight).toBe(1);
  });

  it("a burst that outlasts the window is reported a few times, one at a time, and the count reaches the monitors within the window after the last change", async () => {
    const state: ProjectState = addProject(0);

    await startWorker();

    // Two seconds of a Terraform apply: a monitor every 4 ms.
    for (let monitor: number = 0; monitor < 500; monitor++) {
      await monitorsChange(state, 1);
      await sleep(4);
    }

    // And a few deleted at the end.
    await monitorsChange(state, -20);

    await idle();

    expect(state.usageRecords.length).toBeGreaterThanOrEqual(1);
    expect(state.usageRecords.length).toBeLessThanOrEqual(12);
    expect(state.usageRecords[state.usageRecords.length - 1]).toBe(480);
    expect(state.currentActiveMonitorsCount).toBe(480);
    expect(state.counts).toBe(state.usageRecords.length);
    expect(state.maxInFlight).toBe(1);

    /*
     * The last change waits out at most the report running when it came
     * and its own window: well within a second of DELAY_MS here.
     */
    expect(state.lastUsageRecordAt - state.lastChangeAt).toBeLessThan(
      DELAY_MS + 1000,
    );
  });

  it("each project's burst is its own: monitors deleted in two projects are reported once each", async () => {
    const first: ProjectState = addProject(100);
    const second: ProjectState = addProject(60);

    for (let monitor: number = 0; monitor < 50; monitor++) {
      await monitorsChange(first, -1);
      await monitorsChange(second, -1);
    }

    await startWorker();
    await idle();

    expect(first.usageRecords).toEqual([50]);
    expect(second.usageRecords).toEqual([10]);
    expect(first.counts + second.counts).toBe(2);
  });
});
