import ObjectID from "Common/Types/ObjectID";
import OneUptimeDate from "Common/Types/Date";
import JobDeadline from "Common/Server/Utils/JobDeadline";
import { EVERY_HOUR } from "Common/Utils/CronTime";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";

/*
 * MeteredPlan:ReportTelemetryMeteredPlan (ee/Server/Billing/Jobs: OneUptime
 * Cloud's billing lives in ee/) reports every metered plan of every project:
 * a pass over every project that the job's hourly runs carry on until it is
 * done (MeteredReportPass, #12340). These tests run the job as registered,
 * with Stripe, Postgres and Valkey faked, and pin how it is wired: its
 * schedule and time limit, its own lock, which projects it reads and which
 * of them it visits, each plan reported on its own, a run made to stop
 * carried on by the next, and the pacing of its writes to Stripe.
 */

type CronRunFunction = (deadline?: JobDeadline) => Promise<void>;

const mockCron: {
  name: string | null;
  options: Record<string, unknown> | null;
  run: CronRunFunction | null;
} = { name: null, options: null, run: null };

jest.mock("App/FeatureSet/Workers/Utils/Cron", () => {
  return {
    __esModule: true,
    default: (
      name: string,
      options: Record<string, unknown>,
      runFunction: CronRunFunction,
    ): void => {
      mockCron.name = name;
      mockCron.options = options;
      mockCron.run = runFunction;
    },
  };
});

jest.mock("Common/Server/EnvironmentConfig", () => {
  return {
    ...(jest.requireActual("Common/Server/EnvironmentConfig") as Record<
      string,
      unknown
    >),
    __esModule: true,
    IsBillingEnabled: true,
    IsDevelopment: false,
  };
});

const mockSleeps: Array<number> = [];

jest.mock("Common/Types/Sleep", () => {
  return {
    __esModule: true,
    default: {
      sleep: async (ms: number): Promise<void> => {
        mockSleeps.push(ms);
      },
    },
  };
});

// Valkey: where the pass is kept between runs.
const mockCache: Map<string, string> = new Map();

jest.mock("Common/Server/Infrastructure/GlobalCache", () => {
  return {
    __esModule: true,
    default: {
      getString: async (
        namespace: string,
        key: string,
      ): Promise<string | null> => {
        return mockCache.get(`${namespace}-${key}`) ?? null;
      },
      setString: async (
        namespace: string,
        key: string,
        value: string,
      ): Promise<void> => {
        mockCache.set(`${namespace}-${key}`, value);
      },
    },
  };
});

// The run's own lock.
const mockLocks: {
  held: Array<{ isAcquired: boolean }>;
  refuse: Error | null;
  lock: jest.Mock;
  release: jest.Mock;
} = {
  held: [],
  refuse: null,
  lock: jest.fn(),
  release: jest.fn(),
};

jest.mock("Common/Server/Infrastructure/Semaphore", () => {
  class MockSemaphoreLockTimeoutError extends Error {}

  return {
    __esModule: true,
    SemaphoreLockTimeoutError: MockSemaphoreLockTimeoutError,
    default: {
      lock: async (...args: Array<unknown>): Promise<unknown> => {
        mockLocks.lock(...args);

        if (mockLocks.refuse) {
          throw mockLocks.refuse;
        }

        const mutex: { isAcquired: boolean } = { isAcquired: true };
        mockLocks.held.push(mutex);
        return mutex;
      },
      release: async (mutex: { isAcquired: boolean }): Promise<void> => {
        mockLocks.release(mutex);
        mutex.isAcquired = false;
      },
    },
  };
});

// Postgres: the projects, in id order.
const mockProjects: { ids: Array<string>; failRead: Error | null } = {
  ids: [],
  failRead: null,
};
const mockFindBy: jest.Mock = jest.fn();
const mockGetCurrentPlan: jest.Mock = jest.fn();

jest.mock("Common/Server/Services/ProjectService", () => {
  const afterId: (query: Record<string, unknown>) => string | null = (
    query: Record<string, unknown>,
  ): string | null => {
    const operator: { objectLiteralParameters?: Record<string, string> } =
      query["_id"] as { objectLiteralParameters?: Record<string, string> };

    return operator
      ? Object.values(operator.objectLiteralParameters || {})[0] || null
      : null;
  };

  const after: (query: Record<string, unknown>) => Array<string> = (
    query: Record<string, unknown>,
  ): Array<string> => {
    const cursor: string | null = afterId(query);

    return [...mockProjects.ids].sort().filter((id: string): boolean => {
      return cursor === null || id > cursor;
    });
  };

  return {
    __esModule: true,
    default: {
      findBy: async (data: {
        query: Record<string, unknown>;
        limit: number;
      }): Promise<Array<{ id: unknown }>> => {
        mockFindBy(data);

        if (mockProjects.failRead) {
          throw mockProjects.failRead;
        }

        const { default: MockObjectID } = jest.requireActual(
          "Common/Types/ObjectID",
        ) as { default: new (id: string) => unknown };

        return after(data.query)
          .slice(0, data.limit)
          .map((id: string): { id: unknown } => {
            return { id: new MockObjectID(id) };
          });
      },
      countBy: async (data: {
        query: Record<string, unknown>;
      }): Promise<{ toNumber: () => number }> => {
        const left: number = after(data.query).length;

        return {
          toNumber: (): number => {
            return left;
          },
        };
      },
      getCurrentPlan: (...args: Array<unknown>): unknown => {
        return mockGetCurrentPlan(...args);
      },
    },
  };
});

const mockReported: Array<string> = [];

interface MockPlan {
  productType: string;
  failsFor: Set<string>;
  // Usage writes to Stripe each report makes.
  writesPerReport: number;
  // Called after each report: a test's hook into the run.
  afterReport: ((projectId: string) => void) | null;
  getProductType: () => string;
  reportQuantityToBillingProvider: jest.Mock;
}

function mockPlan(productType: string): MockPlan {
  const plan: MockPlan = {
    productType: productType,
    failsFor: new Set<string>(),
    writesPerReport: 0,
    afterReport: null,
    getProductType: (): string => {
      return productType;
    },
    reportQuantityToBillingProvider: jest.fn(
      async (
        projectId: ObjectID,
        options?: { beforeUsageWrite?: () => Promise<void> },
      ): Promise<void> => {
        if (plan.failsFor.has(projectId.toString())) {
          throw new Error(`${productType} report failed`);
        }

        for (let write: number = 0; write < plan.writesPerReport; write++) {
          await options?.beforeUsageWrite?.();
        }

        mockReported.push(`${projectId.toString()}:${productType}`);
        plan.afterReport?.(projectId.toString());
      },
    ),
  };

  return plan;
}

const mockPlans: Record<string, MockPlan> = {
  ActiveMonitoringMeteredPlan: mockPlan("Active Monitoring"),
  LogDataIngestMeteredPlan: mockPlan("Logs"),
  MetricsDataIngestMeteredPlan: mockPlan("Metrics"),
  TracesDataIngestMetredPlan: mockPlan("Traces"),
  ProfilesDataIngestMeteredPlan: mockPlan("Profiles"),
  SessionReplayDataIngestMeteredPlan: mockPlan("Session Replay"),
  SecurityEventsDataIngestMeteredPlan: mockPlan("Security Events"),
};

jest.mock("Common/Server/Types/Billing/MeteredPlan/AllMeteredPlans", () => {
  return { __esModule: true, ...mockPlans };
});

/*
 * What the report reads besides the plans, faked so that the services
 * behind them are never loaded: the telemetry plan class it tells the
 * telemetry plans by, and the waiver of a refused project's usage.
 */
jest.mock(
  "Common/Server/Types/Billing/MeteredPlan/TelemetryMeteredPlan",
  () => {
    return { __esModule: true, default: class TelemetryMeteredPlan {} };
  },
);

jest.mock("Common/Server/Services/TelemetryUsageBillingService", () => {
  return {
    __esModule: true,
    default: { waiveUnreportedUsageBilling: jest.fn() },
  };
});

/*
 * Which projects of a page have something to report (MeteredReportVisits,
 * tested on its own): every one, unless a test says otherwise.
 */
const mockVisits: {
  toVisit: Set<string> | null;
  fail: Error | null;
  pages: Array<Array<string>>;
} = { toVisit: null, fail: null, pages: [] };

jest.mock("../../../../Server/Billing/MeteredReportVisits", () => {
  return {
    __esModule: true,
    default: {
      readProjectsToVisit: async (
        page: Array<{ toString: () => string }>,
      ): Promise<Set<string>> => {
        const ids: Array<string> = page.map(
          (projectId: { toString: () => string }): string => {
            return projectId.toString();
          },
        );
        mockVisits.pages.push(ids);

        if (mockVisits.fail) {
          throw mockVisits.fail;
        }

        return new Set(
          ids.filter((id: string): boolean => {
            return mockVisits.toVisit === null || mockVisits.toVisit.has(id);
          }),
        );
      },
    },
  };
});

const mockLoggerError: jest.Mock = jest.fn();

jest.mock("Common/Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: (...args: Array<unknown>): void => {
        mockLoggerError(...args);
      },
    },
  };
});

// The job import comes last: registering the cron is its side effect.
import "../../../../Server/Billing/Jobs/ReportTelemetryMeteredPlan";
import { SemaphoreLockTimeoutError } from "Common/Server/Infrastructure/Semaphore";
import PayAsYouGoBillingService from "Common/Server/Services/PayAsYouGoBillingService";
import type { MeteredReportAuthorization } from "Common/Server/Types/Billing/MeteredReportAuthorization";

const PROJECT_A: string = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
const PROJECT_B: string = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";

const REPORT_ORDER: Array<string> = [
  "Logs",
  "Metrics",
  "Traces",
  "Active Monitoring",
  "Profiles",
  "Session Replay",
  "Security Events",
];

const reportsOf: (
  projectId: string,
  productTypes?: Array<string>,
) => Array<string> = (
  projectId: string,
  productTypes: Array<string> = REPORT_ORDER,
): Array<string> => {
  return productTypes.map((productType: string): string => {
    return `${projectId}:${productType}`;
  });
};

let currentTime: Date = new Date("2026-12-03T09:01:00.000Z");

async function runJob(deadline?: JobDeadline): Promise<void> {
  expect(mockCron.run).not.toBeNull();
  await mockCron.run!(deadline || JobDeadline.none());
}

describe("MeteredPlan:ReportTelemetryMeteredPlan", () => {
  beforeEach(() => {
    mockReported.length = 0;
    mockSleeps.length = 0;
    mockCache.clear();
    mockLoggerError.mockClear();
    mockFindBy.mockClear();
    mockGetCurrentPlan.mockClear();
    mockLocks.held = [];
    mockLocks.refuse = null;
    mockLocks.lock.mockClear();
    mockLocks.release.mockClear();
    mockProjects.ids = [PROJECT_B, PROJECT_A];
    mockProjects.failRead = null;
    mockVisits.toVisit = null;
    mockVisits.fail = null;
    mockVisits.pages = [];
    delete process.env["BILLING_STRIPE_MIN_INTERVAL_MS"];

    for (const plan of Object.values(mockPlans)) {
      plan.failsFor.clear();
      plan.writesPerReport = 0;
      plan.afterReport = null;
      plan.reportQuantityToBillingProvider.mockClear();
    }

    currentTime = new Date("2026-12-03T09:01:00.000Z");
    jest.spyOn(OneUptimeDate, "getCurrentDate").mockImplementation(() => {
      return new Date(currentTime.getTime());
    });

    // Every project may pay as it goes, and its telemetry takes no cutoff.
    jest
      .spyOn(PayAsYouGoBillingService, "canUsePayAsYouGo")
      .mockResolvedValue(true);
    jest
      .spyOn(PayAsYouGoBillingService, "getTelemetryBillingStartDate")
      .mockResolvedValue(undefined);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("runs every hour, with 55 minutes to run, and never on startup", () => {
    expect(mockCron.name).toBe("MeteredPlan:ReportTelemetryMeteredPlan");
    expect(mockCron.options).toEqual({
      schedule: EVERY_HOUR,
      runOnStartup: false,
      timeoutInMS: 55 * 60 * 1000,
    });
  });

  test("reports every plan of every project, in id order", async () => {
    await runJob();

    expect(mockReported).toEqual([
      ...reportsOf(PROJECT_A),
      ...reportsOf(PROJECT_B),
    ]);
  });

  test("hands each plan its project's one payment check and the run's write pacing", async () => {
    const canUse: jest.SpyInstance = jest.spyOn(
      PayAsYouGoBillingService,
      "canUsePayAsYouGo",
    );

    await runJob();

    const options: Record<string, unknown> = mockPlans[
      "LogDataIngestMeteredPlan"
    ]!.reportQuantityToBillingProvider.mock.calls[0]![1] as Record<
      string,
      unknown
    >;

    expect(Object.keys(options).sort()).toEqual([
      "authorization",
      "beforeUsageWrite",
    ]);
    expect(typeof options["beforeUsageWrite"]).toBe("function");

    // One check a project, not one a plan: two projects, two checks.
    expect(canUse).toHaveBeenCalledTimes(2);

    for (const plan of Object.values(mockPlans)) {
      for (const call of plan.reportQuantityToBillingProvider.mock.calls) {
        const authorization: MeteredReportAuthorization = (
          call[1] as { authorization: MeteredReportAuthorization }
        ).authorization;
        expect(authorization.projectId).toBe((call[0] as ObjectID).toString());
        expect(authorization.liveAuthorization).not.toBeNull();
      }
    }
  });

  test("reads only the projects with a plan and active subscriptions, with no plan read per project", async () => {
    await runJob();

    const query: Record<string, unknown> = (
      mockFindBy.mock.calls[0]![0] as { query: Record<string, unknown> }
    ).query;

    expect(Object.keys(query).sort()).toEqual([
      "paymentProviderMeteredSubscriptionStatus",
      "paymentProviderPlanId",
      "paymentProviderSubscriptionStatus",
    ]);
    expect(mockGetCurrentPlan).not.toHaveBeenCalled();
  });

  describe("the projects it visits (#12340)", () => {
    test("asks which projects of each page have something to report, with the page's projects in id order", async () => {
      await runJob();

      expect(mockVisits.pages).toEqual([[PROJECT_A, PROJECT_B]]);
    });

    test("visits only those: a project with nothing to report has no plan reported, and the pass still finishes", async () => {
      mockVisits.toVisit = new Set([PROJECT_B]);

      await runJob();

      expect(mockReported).toEqual(reportsOf(PROJECT_B));

      // Done, past both: the next run the same pass day reads nothing.
      mockVisits.pages = [];
      await runJob();

      expect(mockReported).toEqual(reportsOf(PROJECT_B));
      expect(mockVisits.pages).toEqual([]);
    });

    test("no payment check for a project passed over", async () => {
      const canUse: jest.SpyInstance = jest.spyOn(
        PayAsYouGoBillingService,
        "canUsePayAsYouGo",
      );
      mockVisits.toVisit = new Set([PROJECT_A]);

      await runJob();

      expect(canUse).toHaveBeenCalledTimes(1);
      expect((canUse.mock.calls[0]![0] as ObjectID).toString()).toBe(PROJECT_A);
    });

    test("when it cannot tell, every project of the page is visited", async () => {
      mockVisits.fail = new Error("Connection terminated");

      await runJob();

      expect(mockReported).toEqual([
        ...reportsOf(PROJECT_A),
        ...reportsOf(PROJECT_B),
      ]);
    });
  });

  test("a plan that fails does not stop the project's later plans", async () => {
    mockPlans["LogDataIngestMeteredPlan"]!.failsFor.add(PROJECT_A);

    await runJob();

    expect(mockReported).toEqual([
      ...reportsOf(
        PROJECT_A,
        REPORT_ORDER.filter((productType: string): boolean => {
          return productType !== "Logs";
        }),
      ),
      ...reportsOf(PROJECT_B),
    ]);
  });

  test("names the plan and the project that failed", async () => {
    mockPlans["TracesDataIngestMetredPlan"]!.failsFor.add(PROJECT_B);

    await runJob();

    expect(mockLoggerError).toHaveBeenCalledTimes(1);
    const message: string = String(mockLoggerError.mock.calls[0]![0]);
    expect(message).toContain("Traces");
    expect(message).toContain(PROJECT_B);
    expect(message).toContain("Traces report failed");
  });

  describe("across runs", () => {
    test("a pass done is not reported again until the next pass day", async () => {
      await runJob();
      expect(mockReported).toHaveLength(14);

      currentTime = new Date("2026-12-03T10:01:00.000Z");
      await runJob();
      currentTime = new Date("2026-12-04T07:01:00.000Z");
      await runJob();
      expect(mockReported).toHaveLength(14);

      currentTime = new Date("2026-12-04T08:01:00.000Z");
      await runJob();
      expect(mockReported).toEqual([
        ...reportsOf(PROJECT_A),
        ...reportsOf(PROJECT_B),
        ...reportsOf(PROJECT_A),
        ...reportsOf(PROJECT_B),
      ]);
    });

    test("a run whose deadline passes stops before its next plan, and the next run carries on from that project", async () => {
      const deadline: JobDeadline = new JobDeadline();

      // The time limit runs out as B's metrics are reported.
      mockPlans["MetricsDataIngestMeteredPlan"]!.afterReport = (
        projectId: string,
      ): void => {
        if (projectId === PROJECT_B) {
          deadline.end();
        }
      };

      await runJob(deadline);

      expect(mockReported).toEqual([
        ...reportsOf(PROJECT_A),
        ...reportsOf(PROJECT_B, ["Logs", "Metrics"]),
      ]);

      mockPlans["MetricsDataIngestMeteredPlan"]!.afterReport = null;
      currentTime = new Date("2026-12-03T10:01:00.000Z");

      await runJob();

      // A is done; B again from its first plan, and the pass is finished.
      expect(mockReported).toEqual([
        ...reportsOf(PROJECT_A),
        ...reportsOf(PROJECT_B, ["Logs", "Metrics"]),
        ...reportsOf(PROJECT_B),
      ]);
    });

    test("a run that loses its lock stops before its next plan, and the next run carries on", async () => {
      mockPlans["TracesDataIngestMetredPlan"]!.afterReport = (
        projectId: string,
      ): void => {
        if (projectId === PROJECT_A) {
          // Valkey restarted: the lock is gone.
          mockLocks.held[0]!.isAcquired = false;
        }
      };

      await runJob();

      expect(mockReported).toEqual(
        reportsOf(PROJECT_A, ["Logs", "Metrics", "Traces"]),
      );

      mockPlans["TracesDataIngestMetredPlan"]!.afterReport = null;
      currentTime = new Date("2026-12-03T10:01:00.000Z");

      await runJob();

      expect(mockReported).toEqual([
        ...reportsOf(PROJECT_A, ["Logs", "Metrics", "Traces"]),
        ...reportsOf(PROJECT_A),
        ...reportsOf(PROJECT_B),
      ]);
    });
  });

  describe("its own lock", () => {
    test("is taken for the whole run, kept on a timer, and given back", async () => {
      await runJob();

      expect(mockLocks.lock).toHaveBeenCalledTimes(1);
      expect(mockLocks.lock).toHaveBeenCalledWith(
        expect.objectContaining({
          key: "MeteredPlan:ReportTelemetryMeteredPlan",
          acquireAttemptsLimit: 1,
          lockTimeout: 5 * 60 * 1000,
          refreshInterval: 30 * 1000,
          onLockLost: expect.any(Function),
        }),
      );
      expect(mockLocks.release).toHaveBeenCalledWith(mockLocks.held[0]);
    });

    test("held by another run: this run reads and reports nothing", async () => {
      mockLocks.refuse = new SemaphoreLockTimeoutError("held");

      await runJob();

      expect(mockFindBy).not.toHaveBeenCalled();
      expect(mockReported).toEqual([]);
      expect(mockLocks.release).not.toHaveBeenCalled();
    });

    /*
     * Valkey not answering is no other run: this run reported nothing, and
     * ends as failed rather than as one that went fine (#13050).
     */
    test("that cannot be taken at all: the run reports nothing, and fails, saying why", async () => {
      mockLocks.refuse = new Error("Redis client is not connected");

      await expect(runJob()).rejects.toThrow(
        "MeteredPlan:ReportTelemetryMeteredPlan: could not take the run's lock in Valkey, so this run did none of its work: Redis client is not connected",
      );

      expect(mockFindBy).not.toHaveBeenCalled();
      expect(mockReported).toEqual([]);
      expect(mockLocks.release).not.toHaveBeenCalled();
    });

    test("is given back when the run fails, and the run fails its job", async () => {
      mockProjects.failRead = new Error("The database could not be reached");

      await expect(runJob()).rejects.toThrow(
        "The database could not be reached",
      );

      expect(mockLocks.release).toHaveBeenCalledTimes(1);
      expect(mockLoggerError).toHaveBeenCalled();
    });
  });

  describe("its pacing of writes to Stripe", () => {
    beforeEach(() => {
      process.env["BILLING_STRIPE_MIN_INTERVAL_MS"] = "100";
    });

    test("never sleeps for plans that write nothing", async () => {
      mockProjects.ids = Array.from(
        { length: 50 },
        (_value: unknown, index: number): string => {
          return `${index.toString(16).padStart(8, "0")}-0000-4000-8000-000000000000`;
        },
      );

      await runJob();

      // 350 plans reported, and not one sleep.
      expect(mockReported).toHaveLength(350);
      expect(mockSleeps).toEqual([]);
    });

    test("spaces the writes, and only the writes", async () => {
      // One write for each project's logs and active monitors: four in all.
      mockPlans["LogDataIngestMeteredPlan"]!.writesPerReport = 1;
      mockPlans["ActiveMonitoringMeteredPlan"]!.writesPerReport = 1;

      await runJob();

      expect(mockReported).toHaveLength(14);
      // The first write never waits; each later one waits its turn.
      expect(mockSleeps).toHaveLength(3);
    });
  });
});
