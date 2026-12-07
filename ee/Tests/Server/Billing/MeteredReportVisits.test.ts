import ObjectID from "Common/Types/ObjectID";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";

/*
 * WHICH PROJECTS THE DAILY USAGE REPORT VISITS (#12340).
 *
 * The report visited every project with a plan every day, and most had
 * nothing to report. MeteredReportVisits asks of each page of projects
 * which have something: Postgres first (usage staged in the window, active
 * monitors of a project that may be billed for them, a monitor count the
 * payment provider still holds, unreported usage, a billing start not kept
 * yet), then ClickHouse, for the others only (telemetry in the window).
 * These tests answer both here and pin:
 *
 *   - the statement and what it is handed;
 *   - ClickHouse is asked only about the projects Postgres found nothing
 *     for, and not at all when it found them all;
 *   - a read that fails throws, for the pass to visit the whole page;
 *   - the issue's acceptance: a project with no telemetry in 7 days, no
 *     active monitors and no unreported usage is not visited - no payment
 *     check, no plan, no ClickHouse read but the page's own.
 *
 * MeteredReportVisitsPostgres runs the statement on a migrated Postgres.
 */

const mockQuery: jest.Mock = jest.fn();
const mockPostgres: { isConnected: boolean } = { isConnected: true };

jest.mock("Common/Server/Infrastructure/PostgresDatabase", () => {
  return {
    __esModule: true,
    default: {
      isConnected: (): boolean => {
        return mockPostgres.isConnected;
      },
      getDataSource: (): unknown => {
        return mockPostgres.isConnected
          ? {
              manager: {
                query: (...args: Array<unknown>): unknown => {
                  return mockQuery(...args);
                },
              },
            }
          : null;
      },
    },
  };
});

const mockWithTelemetry: jest.Mock = jest.fn();
const mockWaive: jest.Mock = jest.fn();

const mockWindow: { startDate: Date; endDate: Date } = {
  startDate: new Date("2026-11-26T00:00:00.000Z"),
  endDate: new Date("2026-12-02T23:59:59.999Z"),
};

jest.mock("Common/Server/Services/TelemetryUsageBillingService", () => {
  return {
    __esModule: true,
    default: {
      getStagingWindow: (): { startDate: Date; endDate: Date } => {
        return mockWindow;
      },
      getProjectIdsWithTelemetry: (...args: Array<unknown>): unknown => {
        return mockWithTelemetry(...args);
      },
      waiveUnreportedUsageBilling: (...args: Array<unknown>): unknown => {
        return mockWaive(...args);
      },
    },
  };
});

jest.mock("Common/Server/Infrastructure/GlobalCache", () => {
  return {
    __esModule: true,
    default: {
      getString: async (): Promise<null> => {
        return null;
      },
      setString: async (): Promise<void> => {},
    },
  };
});

jest.mock("Common/Server/Services/ProjectService", () => {
  return { __esModule: true, default: {} };
});

const mockLoggerWarn: jest.Mock = jest.fn();

jest.mock("Common/Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: (...args: Array<unknown>): void => {
        mockLoggerWarn(...args);
      },
      error: jest.fn(),
    },
  };
});

import MeteredReportVisits from "../../../Server/Billing/MeteredReportVisits";
import MeteredReportPass, {
  MeteredReportPassRunSummary,
  MeteredReportPassState,
  MeteredReportPassStore,
  reportMeteredPlansOfProject,
} from "../../../Server/Billing/MeteredReportPass";
import PayAsYouGoBillingService from "Common/Server/Services/PayAsYouGoBillingService";
import ServerMeteredPlan from "Common/Server/Types/Billing/MeteredPlan/ServerMeteredPlan";
import type { MeteredReportAuthorization } from "Common/Server/Types/Billing/MeteredReportAuthorization";
import OneUptimeDate from "Common/Types/Date";
import DatabaseNotConnectedException from "Common/Types/Exception/DatabaseNotConnectedException";
import MonitorType from "Common/Types/Monitor/MonitorType";
import { getJestSpyOn } from "Common/Tests/Spy";

// Usage staged in the window.
const PROJECT_STAGED: string = "0a000000-0000-4000-8000-000000000001";
// Monitors.
const PROJECT_MONITORS: string = "0a000000-0000-4000-8000-000000000002";
// Usage it never reported.
const PROJECT_UNREPORTED: string = "0a000000-0000-4000-8000-000000000003";
// Telemetry in the window, none of it staged yet.
const PROJECT_TELEMETRY: string = "0a000000-0000-4000-8000-000000000004";
// Nothing at all.
const PROJECT_EMPTY: string = "0a000000-0000-4000-8000-000000000005";

const PAGE: Array<string> = [
  PROJECT_STAGED,
  PROJECT_MONITORS,
  PROJECT_UNREPORTED,
  PROJECT_TELEMETRY,
  PROJECT_EMPTY,
];

const ids: (values: Array<string>) => Array<ObjectID> = (
  values: Array<string>,
): Array<ObjectID> => {
  return values.map((value: string): ObjectID => {
    return new ObjectID(value);
  });
};

/*
 * Postgres answers the projects in `found` that it is asked about, and
 * ClickHouse those in `withTelemetry`.
 */
const answer: (data: {
  found: Array<string>;
  withTelemetry: Array<string>;
}) => void = (data: {
  found: Array<string>;
  withTelemetry: Array<string>;
}): void => {
  mockQuery.mockImplementation(
    async (
      _statement: string,
      parameters: Array<unknown>,
    ): Promise<Array<{ projectId: string }>> => {
      const asked: Array<string> = parameters[0] as Array<string>;

      return data.found
        .filter((projectId: string): boolean => {
          return asked.includes(projectId);
        })
        .map((projectId: string): { projectId: string } => {
          return { projectId: projectId };
        });
    },
  );

  mockWithTelemetry.mockImplementation(
    async (read: { projectIds: Array<ObjectID> }): Promise<Set<string>> => {
      const asked: Array<string> = read.projectIds.map(
        (projectId: ObjectID): string => {
          return projectId.toString();
        },
      );

      return new Set(
        data.withTelemetry.filter((projectId: string): boolean => {
          return asked.includes(projectId);
        }),
      );
    },
  );
};

const PLAN_ENV: Record<string, string> = {
  SUBSCRIPTION_PLAN_1: "Free,price_free_month,price_free_year,0,0,1,0",
  SUBSCRIPTION_PLAN_2:
    "Growth,price_growth_month,price_growth_year,22,240,2,14",
  SUBSCRIPTION_PLAN_3: "Scale,price_scale_month,price_scale_year,99,990,3,14",
};

describe("MeteredReportVisits", () => {
  const keptEnv: Record<string, string | undefined> = {};

  beforeEach(() => {
    mockQuery.mockReset();
    mockWithTelemetry.mockReset();
    mockWaive.mockReset();
    mockLoggerWarn.mockClear();
    mockPostgres.isConnected = true;

    for (const key of Object.keys(process.env)) {
      if (key.startsWith("SUBSCRIPTION_PLAN_")) {
        keptEnv[key] = process.env[key];
        delete process.env[key];
      }
    }

    Object.assign(process.env, PLAN_ENV);
  });

  afterEach(() => {
    for (const key of Object.keys(PLAN_ENV)) {
      delete process.env[key];
    }

    for (const [key, value] of Object.entries(keptEnv)) {
      if (value !== undefined) {
        process.env[key] = value;
      }

      delete keptEnv[key];
    }

    jest.restoreAllMocks();
  });

  describe("the statement", () => {
    const statement: string = MeteredReportVisits.SOMETHING_TO_REPORT_STATEMENT;

    test("reads the page's projects by their ids, their own columns before their rows", () => {
      expect(statement).toMatch(
        /^SELECT p\."_id"::text AS "projectId" FROM "Project" p WHERE p\."_id" = ANY\(\$1::uuid\[\]\) AND \(/,
      );

      const columnsAt: number = statement.indexOf(
        'p."currentActiveMonitorsCount" > 0',
      );
      const firstRead: number = statement.indexOf("EXISTS");

      expect(columnsAt).toBeGreaterThan(-1);
      expect(firstRead).toBeGreaterThan(columnsAt);
      expect(
        statement.indexOf('p."paymentProviderActiveMonitorsCount" > 0'),
      ).toBeLessThan(firstRead);
      expect(
        statement.indexOf('p."meteredBillingStartsAt" IS NULL'),
      ).toBeLessThan(firstRead);
    });

    test("finds usage staged in the window by the day it was staged for", () => {
      expect(statement).toContain(
        'EXISTS (SELECT 1 FROM "TelemetryUsageBilling" u WHERE u."projectId" = p."_id" AND u."createdAt" >= $2 AND u."createdAt" <= $3 AND u."deletedAt" IS NULL)',
      );
    });

    test("finds a monitor that is not Manual, as the active monitor count counts them", () => {
      expect(statement).toContain(
        'EXISTS (SELECT 1 FROM "Monitor" m WHERE m."projectId" = p."_id" AND m."monitorType" <> $4 AND m."deletedAt" IS NULL)',
      );
    });

    test("counts the monitors only of a project that may be billed for them: a paid plan, a marketplace, a reseller agreement, or a payment method on file, not read yet, or last read as none over a week ago (#12607)", () => {
      expect(statement).toContain(
        'OR ((p."paymentProviderPlanId" = ANY($5::text[]) OR p."billingMarketplace" IS NOT NULL OR (p."resellerId" IS NOT NULL AND p."resellerPlanId" IS NOT NULL) OR (p."paymentProviderCustomerId" IS NOT NULL AND (p."paymentProviderHasPaymentMethod" IS DISTINCT FROM false OR p."paymentProviderPaymentMethodReadAt" IS NULL OR p."paymentProviderPaymentMethodReadAt" < $6))) AND (p."currentActiveMonitorsCount" > 0 OR EXISTS (SELECT 1 FROM "Monitor" m WHERE m."projectId" = p."_id" AND m."monitorType" <> $4 AND m."deletedAt" IS NULL))) ',
      );
      // Nowhere else: no monitor leads to a visit without that.
      expect(statement.split('"currentActiveMonitorsCount"')).toHaveLength(2);
      expect(statement.split('FROM "Monitor"')).toHaveLength(2);
    });

    test("finds a project whose payment provider still holds a monitor count, whatever its plan", () => {
      expect(statement).toContain(
        'AND (p."paymentProviderActiveMonitorsCount" > 0 OR ',
      );
    });

    test("finds usage never reported that costs something, as the index of those rows holds them", () => {
      expect(statement).toContain(
        'EXISTS (SELECT 1 FROM "TelemetryUsageBilling" u WHERE u."projectId" = p."_id" AND u."isReportedToBillingProvider" = false AND u."totalCostInUSD" > 0 AND u."deletedAt" IS NULL)',
      );
    });

    test("finds a project with no billing start kept that may pay as it goes: a paid plan, or a payment method on file or not read yet", () => {
      expect(statement).toContain(
        '(p."meteredBillingStartsAt" IS NULL AND p."paymentProviderCustomerId" IS NOT NULL AND (p."paymentProviderPlanId" = ANY($5::text[]) OR p."paymentProviderHasPaymentMethod" IS DISTINCT FROM false))',
      );
    });

    test("is handed the page's ids once each in lower case, the window, Manual's type, the paid plans' prices and a week ago", async () => {
      answer({ found: [], withTelemetry: [] });
      getJestSpyOn(OneUptimeDate, "getCurrentDate").mockReturnValue(
        new Date("2026-12-03T06:00:00.000Z"),
      );

      await MeteredReportVisits.readProjectsWithSomethingToReport({
        projectIds: [
          new ObjectID(PROJECT_STAGED),
          new ObjectID(PROJECT_STAGED.toUpperCase()),
          new ObjectID(PROJECT_EMPTY),
        ],
        window: mockWindow,
      });

      expect(mockQuery).toHaveBeenCalledTimes(1);
      expect(mockQuery.mock.calls[0]![0]).toBe(statement);
      expect(mockQuery.mock.calls[0]![1]).toEqual([
        [PROJECT_STAGED, PROJECT_EMPTY],
        mockWindow.startDate,
        mockWindow.endDate,
        MonitorType.Manual,
        [
          "price_growth_month",
          "price_growth_year",
          "price_scale_month",
          "price_scale_year",
        ],
        new Date("2026-11-26T06:00:00.000Z"),
      ]);
    });

    test("answers the projects it names, in lower case", async () => {
      mockQuery.mockResolvedValue([
        { projectId: PROJECT_MONITORS.toUpperCase() },
        { projectId: null },
      ]);

      expect(
        await MeteredReportVisits.readProjectsWithSomethingToReport({
          projectIds: ids([PROJECT_MONITORS, PROJECT_EMPTY]),
          window: mockWindow,
        }),
      ).toEqual(new Set([PROJECT_MONITORS]));
    });

    test("reads nothing for no projects", async () => {
      expect(
        await MeteredReportVisits.readProjectsWithSomethingToReport({
          projectIds: [],
          window: mockWindow,
        }),
      ).toEqual(new Set());
      expect(mockQuery).not.toHaveBeenCalled();
    });

    test("without a database to read, throws", async () => {
      mockPostgres.isConnected = false;

      await expect(
        MeteredReportVisits.readProjectsWithSomethingToReport({
          projectIds: ids([PROJECT_EMPTY]),
          window: mockWindow,
        }),
      ).rejects.toThrow(DatabaseNotConnectedException);
    });
  });

  describe("the paid plans' prices", () => {
    test("are every plan's but Free's, monthly and yearly", () => {
      expect(MeteredReportVisits.getPaidPlanIds()).toEqual([
        "price_growth_month",
        "price_growth_year",
        "price_scale_month",
        "price_scale_year",
      ]);
    });

    test("are none where no plan is set up", () => {
      for (const key of Object.keys(PLAN_ENV)) {
        delete process.env[key];
      }

      expect(MeteredReportVisits.getPaidPlanIds()).toEqual([]);
    });
  });

  describe("the projects of a page to visit", () => {
    test("are those Postgres finds, and of the others those ClickHouse finds telemetry for", async () => {
      answer({
        found: [PROJECT_STAGED, PROJECT_MONITORS, PROJECT_UNREPORTED],
        withTelemetry: [PROJECT_TELEMETRY],
      });

      expect(await MeteredReportVisits.readProjectsToVisit(ids(PAGE))).toEqual(
        new Set([
          PROJECT_STAGED,
          PROJECT_MONITORS,
          PROJECT_UNREPORTED,
          PROJECT_TELEMETRY,
        ]),
      );

      // ClickHouse is asked about the two Postgres found nothing for, once.
      expect(mockWithTelemetry).toHaveBeenCalledTimes(1);
      expect(mockWithTelemetry.mock.calls[0]![0]).toEqual({
        projectIds: ids([PROJECT_TELEMETRY, PROJECT_EMPTY]),
        startDate: mockWindow.startDate,
        endDate: mockWindow.endDate,
      });
    });

    test("ClickHouse is not asked at all when Postgres found every one", async () => {
      answer({
        found: [PROJECT_STAGED, PROJECT_MONITORS],
        withTelemetry: [],
      });

      expect(
        await MeteredReportVisits.readProjectsToVisit(
          ids([PROJECT_STAGED, PROJECT_MONITORS]),
        ),
      ).toEqual(new Set([PROJECT_STAGED, PROJECT_MONITORS]));
      expect(mockWithTelemetry).not.toHaveBeenCalled();
    });

    test("a Postgres read that fails throws, and ClickHouse is not asked", async () => {
      mockQuery.mockRejectedValue(new Error("Connection terminated"));

      await expect(
        MeteredReportVisits.readProjectsToVisit(ids(PAGE)),
      ).rejects.toThrow("Connection terminated");
      expect(mockWithTelemetry).not.toHaveBeenCalled();
    });

    test("a ClickHouse read that fails throws: it is never taken for no telemetry", async () => {
      answer({ found: [PROJECT_STAGED], withTelemetry: [] });
      mockWithTelemetry.mockRejectedValue(new Error("Timeout exceeded"));

      await expect(
        MeteredReportVisits.readProjectsToVisit(ids(PAGE)),
      ).rejects.toThrow("Timeout exceeded");
    });
  });

  describe("a pass over a page, with the reads answered here", () => {
    // The pass, kept in memory.
    class MemoryStore implements MeteredReportPassStore {
      public state: MeteredReportPassState | null = null;

      public read = async (): Promise<MeteredReportPassState | null> => {
        return this.state ? { ...this.state } : null;
      };

      public write = async (state: MeteredReportPassState): Promise<void> => {
        this.state = { ...state };
      };
    }

    let checked: Array<string>;
    let reported: Array<string>;

    const plan: (productType: string) => ServerMeteredPlan = (
      productType: string,
    ): ServerMeteredPlan => {
      return {
        getProductType: (): string => {
          return productType;
        },
        reportQuantityToBillingProvider: async (
          projectId: ObjectID,
        ): Promise<void> => {
          reported.push(`${projectId.toString()}:${productType}`);
        },
      } as unknown as ServerMeteredPlan;
    };

    const runPass: (
      selectProjectsToVisit?: (
        page: Array<ObjectID>,
      ) => Promise<ReadonlySet<string>>,
    ) => Promise<MeteredReportPassRunSummary> = async (
      selectProjectsToVisit?: (
        page: Array<ObjectID>,
      ) => Promise<ReadonlySet<string>>,
    ): Promise<MeteredReportPassRunSummary> => {
      return MeteredReportPass.run({
        store: new MemoryStore(),
        readProjectPage: async (data: {
          afterProjectId: string | null;
        }): Promise<Array<ObjectID>> => {
          return data.afterProjectId ? [] : ids(PAGE);
        },
        reportProject: (data: {
          projectId: ObjectID;
          shouldStop: () => boolean;
        }): Promise<boolean> => {
          return reportMeteredPlansOfProject({
            projectId: data.projectId,
            plans: [plan("Logs"), plan("Active Monitoring")],
            shouldStop: data.shouldStop,
          });
        },
        selectProjectsToVisit: selectProjectsToVisit,
        mustStop: (): boolean => {
          return false;
        },
        concurrency: 2,
      });
    };

    beforeEach(() => {
      checked = [];
      reported = [];

      /*
       * The live check of a project's payment setup (Stripe, on Free), made
       * once and handed on to the project's next plan.
       */
      getJestSpyOn(
        PayAsYouGoBillingService,
        "authorizeMeteredReport",
      ).mockImplementation((async (
        projectId: ObjectID,
        handed?: MeteredReportAuthorization,
      ): Promise<MeteredReportAuthorization> => {
        if (handed && handed.projectId === projectId.toString()) {
          return handed;
        }

        checked.push(projectId.toString());

        return {
          projectId: projectId.toString(),
          decidedAt: Date.now(),
          liveAuthorization: {
            projectId: projectId.toString(),
            decidedAt: Date.now(),
          },
          telemetryBillingStartsAt: undefined,
        } as unknown as MeteredReportAuthorization;
      }) as never);
    });

    test("a project with no telemetry in 7 days, no active monitors and no unreported usage is not visited: no payment check, no plan, no ClickHouse read of its own", async () => {
      answer({
        found: [PROJECT_STAGED, PROJECT_MONITORS, PROJECT_UNREPORTED],
        withTelemetry: [PROJECT_TELEMETRY],
      });

      const summary: MeteredReportPassRunSummary = await runPass(
        (page: Array<ObjectID>): Promise<ReadonlySet<string>> => {
          return MeteredReportVisits.readProjectsToVisit(page);
        },
      );

      expect(summary).toEqual(
        expect.objectContaining({
          outcome: "pass-finished",
          projectsReported: 4,
          projectsPassedOver: 1,
        }),
      );

      // Each of the others is checked and reported, the empty one never.
      expect([...checked].sort()).toEqual(
        [
          PROJECT_STAGED,
          PROJECT_MONITORS,
          PROJECT_UNREPORTED,
          PROJECT_TELEMETRY,
        ].sort(),
      );
      expect(
        reported.filter((report: string): boolean => {
          return report.startsWith(PROJECT_EMPTY);
        }),
      ).toEqual([]);
      expect(reported).toHaveLength(8);

      /*
       * Its only reads: one Postgres statement for the whole page, and one
       * ClickHouse question for the two projects Postgres found nothing
       * for - none of its own.
       */
      expect(mockQuery).toHaveBeenCalledTimes(1);
      expect(mockWithTelemetry).toHaveBeenCalledTimes(1);
      expect(mockWaive).not.toHaveBeenCalled();
    });

    test("without the selection, as before, every project of the page is visited", async () => {
      const summary: MeteredReportPassRunSummary = await runPass();

      expect(summary).toEqual(
        expect.objectContaining({
          outcome: "pass-finished",
          projectsReported: 5,
          projectsPassedOver: 0,
        }),
      );
      expect([...checked].sort()).toEqual([...PAGE].sort());
      expect(mockQuery).not.toHaveBeenCalled();
    });

    test("when the selection fails, every project of the page is visited, and the failure warned of", async () => {
      mockQuery.mockRejectedValue(new Error("Connection terminated"));

      const summary: MeteredReportPassRunSummary = await runPass(
        (page: Array<ObjectID>): Promise<ReadonlySet<string>> => {
          return MeteredReportVisits.readProjectsToVisit(page);
        },
      );

      expect(summary).toEqual(
        expect.objectContaining({
          outcome: "pass-finished",
          projectsReported: 5,
          projectsPassedOver: 0,
        }),
      );
      expect([...checked].sort()).toEqual([...PAGE].sort());
      expect(mockLoggerWarn).toHaveBeenCalledWith(
        "MeteredPlan:ReportTelemetryMeteredPlan: could not read which projects of the page have something to report, so every one of them is visited.",
      );
    });
  });
});
