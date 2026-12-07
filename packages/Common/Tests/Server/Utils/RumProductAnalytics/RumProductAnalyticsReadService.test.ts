import RumProductAnalyticsReadService, {
  PRODUCT_ANALYTICS_APPLICATION_CACHE_SECONDS,
} from "../../../../Server/Utils/RumProductAnalytics/RumProductAnalyticsReadService";
import RumProductAnalyticsSessionService from "../../../../Server/Services/RumProductAnalyticsSessionService";
import GlobalCache from "../../../../Server/Infrastructure/GlobalCache";
import { Statement } from "../../../../Server/Utils/AnalyticsDatabase/Statement";
import AnalyticsTableName from "../../../../Types/AnalyticsDatabase/AnalyticsTableName";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import {
  PRODUCT_ANALYTICS_BREAKDOWN_LIMIT,
  PRODUCT_ANALYTICS_DIMENSIONS,
  PRODUCT_ANALYTICS_PEOPLE_FILTERS,
  PRODUCT_ANALYTICS_SESSION_LENGTH_BUCKETS,
  ProductAnalyticsBreakdownDto,
  ProductAnalyticsDimension,
  ProductAnalyticsPeopleDto,
  ProductAnalyticsPeopleFilter,
  ProductAnalyticsPersonDetailDto,
  ProductAnalyticsSummaryDto,
  ProductAnalyticsTrendDto,
} from "../../../../Types/Rum/ProductAnalytics";
import { pathSpellingKeySql } from "../../../../Server/Utils/AnalyticsDatabase/PathSpelling";
import { productAnalyticsPageOfUrlSql } from "../../../../Models/AnalyticsModels/RumProductAnalyticsSession";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";

/*
 * The statements behind the product analytics pages (issue #6444), and how
 * their rows become the pages' numbers. What the statements COUNT is proved
 * against a real ClickHouse in App/Tests/Telemetry/
 * RumProductAnalyticsClickhouse.test.ts; this file pins what every
 * statement must be, whatever it counts - one project and one application,
 * bound; every session folded before it is counted; a time limit that
 * fails rather than truncates; and no name read unless the caller may see
 * names - and the arithmetic between the rows and the answer.
 */

const projectId: ObjectID = new ObjectID("6600000000000000000000a1");
const applicationId: ObjectID = new ObjectID("6600000000000000000000b1");
const userKey: string = "ab".repeat(32);
const otherUserKey: string = "cd".repeat(32);
const visitorId: string = "0123456789abcdef0123456789abcdef";

const startTime: Date = new Date("2026-03-01T00:00:00.000Z");
const endTime: Date = new Date("2026-03-07T23:59:59.999Z");
const now: Date = new Date("2026-03-08T12:00:00.000Z");

const range: {
  projectId: ObjectID;
  rumApplicationId: ObjectID;
  startTime: Date;
  endTime: Date;
} = {
  projectId: projectId,
  rumApplicationId: applicationId,
  startTime: startTime,
  endTime: endTime,
};

/* A read's rows, or its rows and the WITH TOTALS row ClickHouse adds. */
interface RowsWithTotals {
  data: Array<JSONObject>;
  totals: JSONObject;
}

type Answer = (statement: Statement) => Array<JSONObject> | RowsWithTotals;

let answer: Answer = (): Array<JSONObject> => {
  return [];
};

let statements: Array<Statement> = [];

function resultSetOf(answered: Array<JSONObject> | RowsWithTotals): unknown {
  return {
    json: async (): Promise<JSONObject> => {
      return (Array.isArray(answered)
        ? { data: answered }
        : answered) as unknown as JSONObject;
    },
  };
}

/* Is this the read of when data started: the first row in the table's order? */
function isDataStartedAt(statement: Statement): boolean {
  return statement.query.includes("ORDER BY startTime ASC LIMIT 1");
}

function params(statement: Statement): Array<unknown> {
  return Object.values(statement.query_params);
}

function everyStatement(check: (statement: Statement) => void): void {
  expect(statements.length).toBeGreaterThan(0);

  for (const statement of statements) {
    check(statement);
  }
}

function expectScopedAndLimited(): void {
  everyStatement((statement: Statement): void => {
    expect(params(statement)).toContain(projectId.toString());
    expect(params(statement)).toContain(applicationId.toString());
    expect(statement.query).toContain("max_execution_time = 45");
    expect(statement.query).toContain("timeout_overflow_mode = 'throw'");
    expect(statement.query).not.toMatch(/\bFINAL\b/);
  });
}

function expectNoName(): void {
  everyStatement((statement: Statement): void => {
    expect(statement.query).not.toContain("identifiedUserLabel");
    expect(params(statement)).not.toContain(AnalyticsTableName.RumSession);
  });
}

/*
 * Each read of the session table folds a session's rows before it counts.
 * The one exception is the read of when data started: whether any row
 * exists and the earliest start are the same before and after a merge.
 */
function expectSessionsFolded(): void {
  everyStatement((statement: Statement): void => {
    if (
      params(statement).includes(
        AnalyticsTableName.RumProductAnalyticsSession,
      ) &&
      !isDataStartedAt(statement)
    ) {
      expect(statement.query).toContain("GROUP BY sessionId, startTime");
    }
  });
}

beforeEach(() => {
  statements = [];
  answer = (): Array<JSONObject> => {
    return [];
  };

  jest
    .spyOn(RumProductAnalyticsSessionService, "executeQuery")
    .mockImplementation((async (statement: Statement): Promise<unknown> => {
      statements.push(statement);
      return resultSetOf(answer(statement));
    }) as never);

  /*
   * A cache that keeps nothing, so every test reads ClickHouse: the reads
   * kept per application are tested on their own, with a cache that keeps.
   */
  jest.spyOn(GlobalCache, "getJSONObject").mockResolvedValue(null);
  jest.spyOn(GlobalCache, "setJSON").mockResolvedValue(undefined);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("getSummary", () => {
  test("reads the range, the range before it and the history, every read scoped, folded and time-limited, none naming anyone", async () => {
    await RumProductAnalyticsReadService.getSummary({
      ...range,
      dormantAfterDays: 30,
      now: now,
    });

    /* Users and sessions for each of two ranges, the history, the first session. */
    expect(statements).toHaveLength(6);
    expectScopedAndLimited();
    expectSessionsFolded();
    expectNoName();
  });

  test("the range before is as long as the range and ends just before it", async () => {
    const summary: ProductAnalyticsSummaryDto =
      await RumProductAnalyticsReadService.getSummary({
        ...range,
        dormantAfterDays: 30,
        now: now,
      });

    expect(summary.previousEndTime).toBe(startTime.getTime() - 1);
    expect(summary.previousEndTime - summary.previousStartTime).toBe(
      endTime.getTime() - startTime.getTime(),
    );
    expect(summary.dormantAfterDays).toBe(30);
  });

  test("turns the rows into the page's numbers", async () => {
    answer = (statement: Statement): Array<JSONObject> => {
      const query: string = statement.query;

      if (query.includes("AS paActiveUsers")) {
        return [{ paActiveUsers: "10", paSignedInUsers: 4, paNewUsers: 3 }];
      }

      if (query.includes("AS paSessions,")) {
        return [
          {
            paSessions: 12,
            paSignedInSessions: 5,
            paFinishedSessions: 11,
            paMedianSessionMs: 61234.6,
            paAveragePages: 2.5,
            paErrorSessions: 2,
            paFrustratedSessions: 1,
            paLength0: 1,
            paLength1: 2,
            paLength6: 8,
          },
        ];
      }

      if (query.includes("AS paTotalUsers")) {
        return [{ paTotalUsers: 40, paDormantUsers: 25 }];
      }

      if (isDataStartedAt(statement)) {
        return [{ paFirst: 1700000000000 }];
      }

      return [];
    };

    const summary: ProductAnalyticsSummaryDto =
      await RumProductAnalyticsReadService.getSummary({
        ...range,
        dormantAfterDays: 30,
        now: now,
      });

    expect(summary.current).toEqual({
      activeUsers: 10,
      signedInUsers: 4,
      anonymousUsers: 6,
      newUsers: 3,
      returningUsers: 7,
      sessions: 12,
      signedInSessions: 5,
      finishedSessions: 11,
      medianSessionMs: 61235,
      averagePagesPerSession: 2.5,
      errorSessions: 2,
      frustratedSessions: 1,
      sessionLengths: [1, 2, 0, 0, 0, 0, 8],
    });
    expect(summary.current.sessionLengths).toHaveLength(
      PRODUCT_ANALYTICS_SESSION_LENGTH_BUCKETS.length,
    );
    expect(summary.totalUsers).toBe(40);
    expect(summary.dormantUsers).toBe(25);
    expect(summary.dataStartedAt).toBe(1700000000000);
  });

  test("an application with nothing yet answers zeros and no start", async () => {
    /* No first row: no start. */
    answer = (): Array<JSONObject> => {
      return [];
    };

    const summary: ProductAnalyticsSummaryDto =
      await RumProductAnalyticsReadService.getSummary({
        ...range,
        dormantAfterDays: 7,
        now: now,
      });

    expect(summary.current.activeUsers).toBe(0);
    expect(summary.current.sessionLengths).toEqual(
      PRODUCT_ANALYTICS_SESSION_LENGTH_BUCKETS.map((): number => {
        return 0;
      }),
    );
    expect(summary.totalUsers).toBe(0);
    expect(summary.dataStartedAt).toBeNull();
  });

  test("a count that is not a number reads as zero, never NaN", async () => {
    answer = (statement: Statement): Array<JSONObject> => {
      return statement.query.includes("AS paActiveUsers")
        ? [{ paActiveUsers: "nan", paSignedInUsers: null, paNewUsers: "inf" }]
        : [];
    };

    const summary: ProductAnalyticsSummaryDto =
      await RumProductAnalyticsReadService.getSummary({
        ...range,
        dormantAfterDays: 30,
        now: now,
      });

    expect(summary.current.activeUsers).toBe(0);
    expect(summary.current.signedInUsers).toBe(0);
    expect(summary.current.newUsers).toBe(0);
  });

  /*
   * #12251: counting the rows read every row the application kept, 13
   * months of them, only to print a date. The first row in the table's
   * order - project, application, start - is read in order, a granule of
   * each part.
   */
  test("the read of when data started needs no fold: it reads the application's first row in the table's order", async () => {
    answer = (): Array<JSONObject> => {
      return [{ paFirst: 1700000000000 }];
    };

    const startedAt: number | null =
      await RumProductAnalyticsReadService.getDataStartedAt({
        projectId: projectId,
        rumApplicationId: applicationId,
      });

    expect(startedAt).toBe(1700000000000);
    expect(statements).toHaveLength(1);

    const query: string = statements[0]!.query;

    expect(query).toMatch(
      /^SELECT toFloat64\(toUnixTimestamp64Milli\(startTime\)\) AS paFirst FROM \{p\d+:Identifier\} WHERE projectId = \{p\d+:String\} AND rumApplicationId = \{p\d+:String\} ORDER BY startTime ASC LIMIT 1 SETTINGS /,
    );
    expect(query).not.toContain("count(");
    expect(query).not.toContain("min(");
    expect(query).not.toContain("GROUP BY");
    expect(params(statements[0]!)).toContain(
      AnalyticsTableName.RumProductAnalyticsSession,
    );
    expectScopedAndLimited();
  });

  test("an application with no row yet started at no time", async () => {
    const startedAt: number | null =
      await RumProductAnalyticsReadService.getDataStartedAt({
        projectId: projectId,
        rumApplicationId: applicationId,
      });

    expect(startedAt).toBeNull();
    expect(statements).toHaveLength(1);
  });

  test("dormant counts back from now by the window asked for", async () => {
    await RumProductAnalyticsReadService.getHistory({
      projectId: projectId,
      rumApplicationId: applicationId,
      dormantAfterDays: 14,
      now: now,
    });

    const dormantBefore: number = now.getTime() - 14 * 86400000;

    expect(
      params(statements[0]!).some((value: unknown): boolean => {
        return (
          typeof value === "string" &&
          new Date(`${value.replace(" ", "T")}Z`).getTime() === dormantBefore
        );
      }),
    ).toBe(true);
  });
});

/*
 * #12251: every summary load read the history (every person the
 * application has, and every session of the dormant window) and when its
 * data started, whatever range it asked for. Both are kept per application
 * for a few minutes.
 */
describe("the reads kept per application", () => {
  let store: Map<string, JSONObject>;
  let setSpy: SpyInstance<typeof GlobalCache.setJSON>;

  beforeEach(() => {
    store = new Map<string, JSONObject>();

    jest
      .spyOn(GlobalCache, "getJSONObject")
      .mockImplementation(
        async (namespace: string, key: string): Promise<JSONObject | null> => {
          return store.get(`${namespace}|${key}`) || null;
        },
      );
    setSpy = jest
      .spyOn(GlobalCache, "setJSON")
      .mockImplementation(
        async (
          namespace: string,
          key: string,
          value: JSONObject,
        ): Promise<void> => {
          store.set(`${namespace}|${key}`, value);
        },
      );

    answer = (statement: Statement): Array<JSONObject> => {
      if (statement.query.includes("AS paTotalUsers")) {
        return [{ paTotalUsers: 40, paDormantUsers: 25 }];
      }

      if (isDataStartedAt(statement)) {
        return [{ paFirst: 1700000000000 }];
      }

      return [];
    };
  });

  const otherApplication: { projectId: ObjectID; rumApplicationId: ObjectID } =
    {
      projectId: projectId,
      rumApplicationId: new ObjectID("6600000000000000000000b2"),
    };

  test("when data started is read once, then kept for the application for a few minutes", async () => {
    const first: number | null =
      await RumProductAnalyticsReadService.getDataStartedAt(range);
    const second: number | null =
      await RumProductAnalyticsReadService.getDataStartedAt(range);

    expect(first).toBe(1700000000000);
    expect(second).toBe(1700000000000);
    expect(statements).toHaveLength(1);

    expect(setSpy).toHaveBeenCalledTimes(1);
    const [namespace, key, value, options] = setSpy.mock.calls[0]!;
    expect(namespace).toBe("rum-product-analytics-data-started-at");
    expect(key).toBe(`${projectId.toString()}:${applicationId.toString()}`);
    expect(value).toEqual({ dataStartedAt: 1700000000000 });
    expect(options).toEqual({
      expiresInSeconds: PRODUCT_ANALYTICS_APPLICATION_CACHE_SECONDS,
    });
    expect(PRODUCT_ANALYTICS_APPLICATION_CACHE_SECONDS).toBe(300);

    /* Another application's start is its own. */
    await RumProductAnalyticsReadService.getDataStartedAt(otherApplication);
    expect(statements).toHaveLength(2);
  });

  test("no data yet is never kept: the first session shows as soon as it lands", async () => {
    answer = (): Array<JSONObject> => {
      return [];
    };

    expect(
      await RumProductAnalyticsReadService.getDataStartedAt(range),
    ).toBeNull();
    expect(
      await RumProductAnalyticsReadService.getDataStartedAt(range),
    ).toBeNull();

    expect(statements).toHaveLength(2);
    expect(setSpy).not.toHaveBeenCalled();
  });

  test("the history is kept per application and dormant window", async () => {
    const history: () => Promise<{
      totalUsers: number;
      dormantUsers: number;
    }> = async (): Promise<{ totalUsers: number; dormantUsers: number }> => {
      return await RumProductAnalyticsReadService.getHistory({
        ...range,
        dormantAfterDays: 30,
        now: now,
      });
    };

    expect(await history()).toEqual({ totalUsers: 40, dormantUsers: 25 });
    expect(await history()).toEqual({ totalUsers: 40, dormantUsers: 25 });
    expect(statements).toHaveLength(1);
    expect(setSpy.mock.calls[0]![0]).toBe("rum-product-analytics-history");
    expect(setSpy.mock.calls[0]![1]).toBe(
      `${projectId.toString()}:${applicationId.toString()}:30`,
    );

    /* Another window, or another application, is a read of its own. */
    await RumProductAnalyticsReadService.getHistory({
      ...range,
      dormantAfterDays: 7,
      now: now,
    });
    await RumProductAnalyticsReadService.getHistory({
      ...otherApplication,
      dormantAfterDays: 30,
      now: now,
    });
    expect(statements).toHaveLength(3);
  });

  test("a second summary of another range reads only its two periods", async () => {
    await RumProductAnalyticsReadService.getSummary({
      ...range,
      dormantAfterDays: 30,
      now: now,
    });
    expect(statements).toHaveLength(6);

    statements = [];

    const summary: ProductAnalyticsSummaryDto =
      await RumProductAnalyticsReadService.getSummary({
        ...range,
        startTime: new Date(startTime.getTime() - 7 * 86400000),
        dormantAfterDays: 30,
        now: now,
      });

    /* Users and sessions for each of the two ranges; nothing else. */
    expect(statements).toHaveLength(4);
    expect(statements.some(isDataStartedAt)).toBe(false);
    expect(
      statements.some((statement: Statement): boolean => {
        return statement.query.includes("AS paTotalUsers");
      }),
    ).toBe(false);
    expect(summary.totalUsers).toBe(40);
    expect(summary.dormantUsers).toBe(25);
    expect(summary.dataStartedAt).toBe(1700000000000);
  });

  test("with Redis away every read is run, and answers the same", async () => {
    jest
      .spyOn(GlobalCache, "getJSONObject")
      .mockRejectedValue(new Error("Cache is not connected"));
    jest
      .spyOn(GlobalCache, "setJSON")
      .mockRejectedValue(new Error("Cache is not connected"));

    for (let attempt: number = 0; attempt < 2; attempt++) {
      expect(await RumProductAnalyticsReadService.getDataStartedAt(range)).toBe(
        1700000000000,
      );
      expect(
        await RumProductAnalyticsReadService.getHistory({
          ...range,
          dormantAfterDays: 30,
          now: now,
        }),
      ).toEqual({ totalUsers: 40, dormantUsers: 25 });
    }

    expect(statements).toHaveLength(4);
  });
});

describe("getTrend", () => {
  test("reads days in the zone asked for, bound as a value, over 7 and 30 day windows", async () => {
    await RumProductAnalyticsReadService.getTrend({
      ...range,
      timeZone: "Europe/Berlin",
    });

    expect(statements).toHaveLength(3);
    expectScopedAndLimited();
    expectSessionsFolded();
    expectNoName();

    everyStatement((statement: Statement): void => {
      expect(statement.query).not.toContain("Europe/Berlin");
      expect(params(statement)).toContain("Europe/Berlin");
    });

    const active: Statement = statements[0]!;

    expect(active.query).toContain("RANGE BETWEEN 6 PRECEDING AND CURRENT ROW");
    expect(active.query).toContain(
      "RANGE BETWEEN 29 PRECEDING AND CURRENT ROW",
    );
    /* Every day is there: the empty ones are filled in. */
    expect(active.query).toContain("uniqStateIf('', 0)");
    expect(active.query).toContain("FROM numbers(");
  });

  test("puts each day's new, returning and per-device sessions on the day", async () => {
    answer = (statement: Statement): Array<JSONObject> => {
      const query: string = statement.query;

      if (query.includes("AS paWeekly")) {
        return [
          { paDayText: "2026-03-01", paDaily: 3, paWeekly: 3, paMonthly: 5 },
          { paDayText: "2026-03-02", paDaily: 0, paWeekly: 3, paMonthly: 5 },
        ];
      }

      if (query.includes("AS paNew")) {
        return [
          { paDayText: "2026-03-01", paActive: 3, paNew: 1 },
          /* A day outside the range is dropped. */
          { paDayText: "2026-02-28", paActive: 9, paNew: 9 },
        ];
      }

      if (query.includes("AS paDevice")) {
        return [
          { paDayText: "2026-03-01", paDevice: "desktop", paSessions: 2 },
          { paDayText: "2026-03-01", paDevice: "mobile", paSessions: 1 },
          { paDayText: "2026-03-01", paDevice: "tablet", paSessions: 4 },
          { paDayText: "2026-03-01", paDevice: "", paSessions: 1 },
          { paDayText: "2026-03-09", paDevice: "desktop", paSessions: 6 },
        ];
      }

      return [];
    };

    const trend: ProductAnalyticsTrendDto =
      await RumProductAnalyticsReadService.getTrend({
        ...range,
        timeZone: "UTC",
      });

    expect(trend.timeZone).toBe("UTC");
    expect(trend.days).toEqual([
      {
        day: "2026-03-01",
        activeUsers: 3,
        weeklyActiveUsers: 3,
        monthlyActiveUsers: 5,
        newUsers: 1,
        returningUsers: 2,
        sessions: 8,
        desktopSessions: 2,
        mobileSessions: 1,
        tabletSessions: 4,
        otherSessions: 1,
      },
      {
        day: "2026-03-02",
        activeUsers: 0,
        weeklyActiveUsers: 3,
        monthlyActiveUsers: 5,
        newUsers: 0,
        returningUsers: 0,
        sessions: 0,
        desktopSessions: 0,
        mobileSessions: 0,
        tabletSessions: 0,
        otherSessions: 0,
      },
    ]);
  });
});

describe("getBreakdown", () => {
  test.each(PRODUCT_ANALYTICS_DIMENSIONS)(
    "%s: scoped, folded, time-limited, nameless, and capped one past the page",
    async (dimension: ProductAnalyticsDimension) => {
      await RumProductAnalyticsReadService.getBreakdown({
        ...range,
        dimension: dimension,
      });

      /* #12251: the rows and their totals in one pass over the range. */
      expect(statements).toHaveLength(1);
      expect(statements[0]!.query).toContain(" WITH TOTALS ORDER BY ");
      expectScopedAndLimited();
      expectSessionsFolded();
      expectNoName();
      expect(params(statements[0]!)).toContain(
        PRODUCT_ANALYTICS_BREAKDOWN_LIMIT + 1,
      );

      /* Only the pages are joined out: a session counts once on each page it saw. */
      if (dimension === ProductAnalyticsDimension.Page) {
        expect(statements[0]!.query).toContain(
          `ARRAY JOIN arrayMap(paUrl -> ${productAnalyticsPageOfUrlSql("paUrl")}, if(empty(paPages), [''], paPages)) AS paPage`,
        );
      } else {
        expect(statements[0]!.query).not.toContain("ARRAY JOIN");
      }
    },
  );

  /*
   * #8194: a page is one row in every spelling it was stored in. A session
   * recorded before the scrubber wrote one spelling holds "/caf%c3%a9" or
   * "/cafe%CC%81" where a later one holds "/caf%C3%A9"; grouped as stored,
   * each was a row of its own and its people were split between them.
   */
  test("groups an entry page and a page by its one spelling, and a session's pages once each", async () => {
    await RumProductAnalyticsReadService.getBreakdown({
      ...range,
      dimension: ProductAnalyticsDimension.EntryPage,
    });

    expect(statements[0]!.query).toContain("SELECT min(paValue) AS paLabel");
    expect(statements[0]!.query).toContain(
      `GROUP BY ${pathSpellingKeySql("paValue")} WITH TOTALS ORDER BY paUsers DESC, paSessions DESC, paLabel ASC`,
    );

    statements = [];

    await RumProductAnalyticsReadService.getBreakdown({
      ...range,
      dimension: ProductAnalyticsDimension.Page,
    });

    const page: string = statements[0]!.query;

    expect(page).toContain("SELECT min(paPageName) AS paLabel");
    // One row per session and page first, then per page.
    expect(page).toContain(
      `${pathSpellingKeySql("paPage")} AS paKey, min(paPage) AS paPageName`,
    );
    expect(page).toContain(
      "GROUP BY paSessionId, paStartTime, paPersonKey, paKey) GROUP BY paKey WITH TOTALS ORDER BY paUsers DESC, paSessions DESC, paLabel ASC",
    );

    // Any other dimension groups its values as they are.
    statements = [];

    await RumProductAnalyticsReadService.getBreakdown({
      ...range,
      dimension: ProductAnalyticsDimension.Browser,
    });

    expect(statements[0]!.query).toContain(
      "GROUP BY paValue WITH TOTALS ORDER BY paUsers DESC, paSessions DESC, paValue ASC",
    );
    expect(statements[0]!.query).not.toContain("normalizeUTF8NFC");
  });

  test("names an entry page and a page in the scrubber's one spelling, scrubbed", async () => {
    answer = (statement: Statement): Array<JSONObject> => {
      if (statement.query.includes("AS paLabel")) {
        return [
          { paLabel: "/caf%c3%a9", paUsers: 3, paSessions: 4 },
          { paLabel: "/cafe%CC%81/men%c3%bc", paUsers: 2, paSessions: 2 },
          {
            paLabel: "/auth/eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxIn0.c2lnbmF0dXJl",
            paUsers: 1,
            paSessions: 1,
          },
          { paLabel: "", paUsers: 1, paSessions: 1 },
        ];
      }

      return [{ paUsers: 7, paSessions: 8 }];
    };

    for (const dimension of [
      ProductAnalyticsDimension.EntryPage,
      ProductAnalyticsDimension.Page,
    ]) {
      const breakdown: ProductAnalyticsBreakdownDto =
        await RumProductAnalyticsReadService.getBreakdown({
          ...range,
          dimension: dimension,
        });

      expect(
        breakdown.rows.map((row: { value: string }): string => {
          return row.value;
        }),
      ).toEqual(["/caf%C3%A9", "/caf%C3%A9/men%C3%BC", "/auth/[redacted]", ""]);
    }
  });

  test("a device type is not named as a page", async () => {
    answer = (statement: Statement): Array<JSONObject> => {
      if (statement.query.includes("GROUP BY paValue")) {
        return [{ paValue: "caf%c3%a9", paUsers: 1, paSessions: 1 }];
      }

      return [{ paUsers: 1, paSessions: 1 }];
    };

    const breakdown: ProductAnalyticsBreakdownDto =
      await RumProductAnalyticsReadService.getBreakdown({
        ...range,
        dimension: ProductAnalyticsDimension.AppVersion,
      });

    expect(breakdown.rows[0]!.value).toBe("caf%c3%a9");
  });

  test("reads the column each dimension names", async () => {
    const columns: Record<string, string> = {
      [ProductAnalyticsDimension.DeviceType]: "max(deviceType) AS paValue",
      [ProductAnalyticsDimension.Browser]: "max(browserName) AS paValue",
      [ProductAnalyticsDimension.OperatingSystem]: "max(osName) AS paValue",
      [ProductAnalyticsDimension.Country]: "max(countryCode) AS paValue",
      [ProductAnalyticsDimension.AppVersion]: "max(appVersion) AS paValue",
      [ProductAnalyticsDimension.EntryPage]: "max(entryPage) AS paValue",
      [ProductAnalyticsDimension.Page]: "groupUniqArrayArray(pages) AS paPages",
    };

    for (const dimension of PRODUCT_ANALYTICS_DIMENSIONS) {
      statements = [];

      await RumProductAnalyticsReadService.getBreakdown({
        ...range,
        dimension: dimension,
      });

      expect(statements[0]!.query).toContain(columns[dimension]);
    }
  });

  test("a full page says there is more, and the totals come with it", async () => {
    answer = (statement: Statement): RowsWithTotals => {
      expect(statement.query).toContain("GROUP BY paKey WITH TOTALS");

      return {
        data: Array.from(
          { length: PRODUCT_ANALYTICS_BREAKDOWN_LIMIT + 1 },
          (_unused: unknown, index: number): JSONObject => {
            return { paLabel: `/page-${index}`, paUsers: 2, paSessions: 3 };
          },
        ),
        /*
         * paSessions totals a session once per page it saw; paAllSessions
         * once. The total is the second.
         */
        totals: {
          paLabel: "",
          paUsers: 20,
          paSessions: 150,
          paAllSessions: 90,
        },
      };
    };

    const breakdown: ProductAnalyticsBreakdownDto =
      await RumProductAnalyticsReadService.getBreakdown({
        ...range,
        dimension: ProductAnalyticsDimension.Page,
      });

    expect(statements).toHaveLength(1);
    expect(breakdown.dimension).toBe(ProductAnalyticsDimension.Page);
    expect(breakdown.rows).toHaveLength(PRODUCT_ANALYTICS_BREAKDOWN_LIMIT);
    expect(breakdown.rows[0]).toEqual({
      value: "/page-0",
      users: 2,
      sessions: 3,
    });
    expect(breakdown.hasMore).toBe(true);
    expect(breakdown.totalUsers).toBe(20);
    expect(breakdown.totalSessions).toBe(90);
  });

  test.each(
    PRODUCT_ANALYTICS_DIMENSIONS.filter(
      (dimension: ProductAnalyticsDimension): boolean => {
        return dimension !== ProductAnalyticsDimension.Page;
      },
    ),
  )(
    "%s: the totals are the totals row's users and sessions, not a sum of the rows",
    async (dimension: ProductAnalyticsDimension) => {
      answer = (): RowsWithTotals => {
        return {
          data: [
            { paValue: "a", paLabel: "/a", paUsers: 3, paSessions: 4 },
            { paValue: "b", paLabel: "/b", paUsers: 1, paSessions: 1 },
          ],
          totals: { paValue: "", paLabel: "", paUsers: 9, paSessions: 12 },
        };
      };

      const breakdown: ProductAnalyticsBreakdownDto =
        await RumProductAnalyticsReadService.getBreakdown({
          ...range,
          dimension: dimension,
        });

      expect(breakdown.rows).toHaveLength(2);
      expect(breakdown.hasMore).toBe(false);
      expect(breakdown.totalUsers).toBe(9);
      expect(breakdown.totalSessions).toBe(12);
    },
  );

  /*
   * A session that saw three pages is a row on each, so paSessions over
   * every row is three for it. Its first page - position 1 of the joined
   * array, [''] for a session that named none - marks one row per session.
   */
  test("the page breakdown totals each session once: by the row that holds its first page", async () => {
    await RumProductAnalyticsReadService.getBreakdown({
      ...range,
      dimension: ProductAnalyticsDimension.Page,
    });

    const page: string = statements[0]!.query;

    expect(page).toContain(
      `ARRAY JOIN arrayMap(paUrl -> ${productAnalyticsPageOfUrlSql("paUrl")}, if(empty(paPages), [''], paPages)) AS paPage, arrayEnumerate(if(empty(paPages), [''], paPages)) AS paPagePosition`,
    );
    expect(page).toContain("min(paPagePosition) = 1 AS paFirstPage");
    expect(page).toContain("toFloat64(countIf(paFirstPage)) AS paAllSessions");
  });

  test("a range nobody came in answers no rows and zero totals", async () => {
    for (const dimension of PRODUCT_ANALYTICS_DIMENSIONS) {
      answer = (): RowsWithTotals => {
        return {
          data: [],
          totals: {
            paValue: "",
            paLabel: "",
            paUsers: 0,
            paSessions: 0,
            paAllSessions: 0,
          },
        };
      };

      const breakdown: ProductAnalyticsBreakdownDto =
        await RumProductAnalyticsReadService.getBreakdown({
          ...range,
          dimension: dimension,
        });

      expect(breakdown).toEqual({
        dimension: dimension,
        rows: [],
        hasMore: false,
        totalUsers: 0,
        totalSessions: 0,
      });
    }
  });

  test("an answer without a totals row reads as zero totals, never NaN", async () => {
    answer = (): Array<JSONObject> => {
      return [{ paValue: "desktop", paUsers: 1, paSessions: 2 }];
    };

    const breakdown: ProductAnalyticsBreakdownDto =
      await RumProductAnalyticsReadService.getBreakdown({
        ...range,
        dimension: ProductAnalyticsDimension.DeviceType,
      });

    expect(breakdown.rows).toEqual([
      { value: "desktop", users: 1, sessions: 2 },
    ]);
    expect(breakdown.totalUsers).toBe(0);
    expect(breakdown.totalSessions).toBe(0);
  });
});

describe("listPeople", () => {
  async function list(
    filter: ProductAnalyticsPeopleFilter,
    extra?: {
      includeLabel?: boolean;
      search?: string;
      limit?: number;
      offset?: number;
    },
  ): Promise<ProductAnalyticsPeopleDto> {
    return await RumProductAnalyticsReadService.listPeople({
      ...range,
      filter: filter,
      dormantAfterDays: 30,
      now: now,
      limit: extra?.limit ?? 50,
      offset: extra?.offset ?? 0,
      includeLabel: extra?.includeLabel ?? false,
      search: extra?.search,
    });
  }

  function personRow(personKey: string, lastSeen: number): JSONObject {
    return {
      paPersonKey: personKey,
      paActive: 1,
      paFirstSeenAt: 1700000000000,
      paLastSeenAt: lastSeen,
      paSessionsInRange: "2",
      paTotalSessions: 5,
      paDeviceType: "mobile",
      paCountryCode: "DE",
      paIsNew: 1,
    };
  }

  test.each(PRODUCT_ANALYTICS_PEOPLE_FILTERS)(
    "%s: one statement, scoped, folded, time-limited and nameless",
    async (filter: ProductAnalyticsPeopleFilter) => {
      await list(filter);

      expect(statements).toHaveLength(1);
      expectScopedAndLimited();
      expectSessionsFolded();
      expectNoName();
      expect(statements[0]!.query).toContain(
        "ORDER BY paLastSeenAt DESC, paPersonKey DESC LIMIT ",
      );
    },
  );

  test("a range filter reads only its own people's history, across the cluster", async () => {
    await list(ProductAnalyticsPeopleFilter.Active);

    expect(statements[0]!.query).toContain(
      "AND personKey GLOBAL IN (SELECT paPersonKey FROM (",
    );
  });

  test.each([
    ProductAnalyticsPeopleFilter.Dormant,
    ProductAnalyticsPeopleFilter.All,
  ])(
    "%s reads the whole history and the dormant window's sessions",
    async (filter: ProductAnalyticsPeopleFilter) => {
      await list(filter);

      expect(statements[0]!.query).not.toContain("personKey GLOBAL IN");
      /* The range, the dormant window and the history. */
      expect(statements[0]!.query.split(" UNION ALL ").length).toBe(3);
    },
  );

  test.each([
    [ProductAnalyticsPeopleFilter.Active, "HAVING paActive = 1 ORDER BY"],
    [
      ProductAnalyticsPeopleFilter.New,
      "HAVING paActive = 1 AND min(paFirst) >= ",
    ],
    [
      ProductAnalyticsPeopleFilter.Returning,
      "HAVING paActive = 1 AND min(paFirst) < ",
    ],
    [
      ProductAnalyticsPeopleFilter.SignedIn,
      "HAVING paActive = 1 AND startsWith(paPersonKey, ",
    ],
    [
      ProductAnalyticsPeopleFilter.Anonymous,
      "HAVING paActive = 1 AND startsWith(paPersonKey, ",
    ],
    [ProductAnalyticsPeopleFilter.Dormant, "HAVING max(paLast) < "],
    [ProductAnalyticsPeopleFilter.All, "HAVING 1 = 1 ORDER BY"],
  ])(
    "%s keeps the people it names",
    async (filter: ProductAnalyticsPeopleFilter, having: string) => {
      await list(filter);

      expect(statements[0]!.query).toContain(having);

      if (filter === ProductAnalyticsPeopleFilter.SignedIn) {
        expect(params(statements[0]!)).toContain("u:");
      }

      if (filter === ProductAnalyticsPeopleFilter.Anonymous) {
        expect(params(statements[0]!)).toContain("v:");
      }
    },
  );

  test("pages one past the page, from the offset, and says when there is more", async () => {
    answer = (): Array<JSONObject> => {
      return [
        personRow(`v:${visitorId}`, 3),
        personRow(`u:${userKey}`, 2),
        personRow(`u:${otherUserKey}`, 1),
      ];
    };

    const people: ProductAnalyticsPeopleDto = await list(
      ProductAnalyticsPeopleFilter.All,
      { limit: 2, offset: 40 },
    );

    expect(params(statements[0]!)).toContain(3);
    expect(params(statements[0]!)).toContain(40);
    expect(people.hasMore).toBe(true);
    expect(people.includesLabels).toBe(false);
    expect(people.people).toEqual([
      {
        personKey: `v:${visitorId}`,
        kind: "visitor",
        identifiedUserKey: "",
        visitorId: visitorId,
        firstSeenAt: 1700000000000,
        lastSeenAt: 3,
        sessionsInRange: 2,
        totalSessions: 5,
        deviceType: "mobile",
        countryCode: "DE",
        isNew: true,
      },
      {
        personKey: `u:${userKey}`,
        kind: "identified",
        identifiedUserKey: userKey,
        visitorId: "",
        firstSeenAt: 1700000000000,
        lastSeenAt: 2,
        sessionsInRange: 2,
        totalSessions: 5,
        deviceType: "mobile",
        countryCode: "DE",
        isNew: true,
      },
    ]);
  });

  test("names the signed-in users of the page from their newest kept recording, for a reader who may see it", async () => {
    answer = (statement: Statement): Array<JSONObject> => {
      if (statement.query.includes("AS paLabelText")) {
        return [{ paUserKey: userKey, paLabelText: "Alice" }];
      }

      return [
        personRow(`u:${userKey}`, 3),
        personRow(`u:${otherUserKey}`, 2),
        personRow(`v:${visitorId}`, 1),
      ];
    };

    const people: ProductAnalyticsPeopleDto = await list(
      ProductAnalyticsPeopleFilter.All,
      { includeLabel: true },
    );

    expect(statements).toHaveLength(2);
    expectScopedAndLimited();

    const labels: Statement = statements[1]!;

    expect(params(labels)).toContain(AnalyticsTableName.RumSession);
    expect(labels.query).toContain(
      "AND identifiedUserKey != '' AND identifiedUserLabel != '' AND retentionDate >= now()",
    );
    expect(labels.query).toContain("argMax(identifiedUserLabel, startTime)");
    /* Only the page's signed-in users are looked up; a visitor has no name. */
    expect(params(labels)).toContainEqual([userKey, otherUserKey]);

    expect(people.includesLabels).toBe(true);
    expect(
      people.people.map(
        (person: { identifiedUserLabel?: string | undefined }) => {
          return person.identifiedUserLabel;
        },
      ),
    ).toEqual(["Alice", "", undefined]);
  });

  test("a page with no signed-in user looks no name up", async () => {
    answer = (): Array<JSONObject> => {
      return [personRow(`v:${visitorId}`, 1)];
    };

    await list(ProductAnalyticsPeopleFilter.All, { includeLabel: true });

    expect(statements).toHaveLength(1);
  });

  test("a search reads names from the kept recordings, bound as a value", async () => {
    await list(ProductAnalyticsPeopleFilter.All, {
      includeLabel: true,
      search: "  alice@example.com ",
    });

    const query: string = statements[0]!.query;

    expect(query).toContain(" WHERE paPersonKey GLOBAL IN (SELECT concat(");
    expect(query).toContain(
      "positionCaseInsensitiveUTF8(argMax(identifiedUserLabel, startTime), ",
    );
    expect(query).toContain("retentionDate >= now()");
    expect(query).not.toContain("alice@example.com");
    expect(params(statements[0]!)).toContain("alice@example.com");
    expect(params(statements[0]!)).toContain(AnalyticsTableName.RumSession);
  });

  test("a search without leave to read names reads none (the route refuses it first)", async () => {
    await list(ProductAnalyticsPeopleFilter.All, { search: "alice" });

    expectNoName();
    expect(params(statements[0]!)).not.toContain("alice");
  });
});

describe("getPerson", () => {
  async function person(
    personKey: string,
    includeLabel: boolean = false,
  ): Promise<ProductAnalyticsPersonDetailDto> {
    return await RumProductAnalyticsReadService.getPerson({
      projectId: projectId,
      rumApplicationId: applicationId,
      personKey: personKey,
      now: now,
      limit: 2,
      offset: 0,
      includeLabel: includeLabel,
    });
  }

  test("a signed-in user's sessions are the ones that named them", async () => {
    await person(`u:${userKey}`);

    expect(statements).toHaveLength(2);
    expectScopedAndLimited();
    expectSessionsFolded();
    expectNoName();

    for (const statement of statements) {
      expect(statement.query).toContain("AND identifiedUserKey = ");
      expect(statement.query).not.toContain("HAVING paUserKey = ''");
      expect(statement.query).not.toContain(userKey);
      expect(params(statement)).toContain(userKey);
    }

    expect(params(statements[0]!)).toContain(`u:${userKey}`);
  });

  test("a visitor's sessions are their browser's in which nobody signed in", async () => {
    await person(`v:${visitorId}`);

    for (const statement of statements) {
      expect(statement.query).toContain("AND visitorId = ");
      expect(statement.query).toContain("HAVING paUserKey = ''");
      expect(params(statement)).toContain(visitorId);
    }
  });

  test("somebody nobody knows is null, and no name is looked up for them", async () => {
    answer = (statement: Statement): Array<JSONObject> => {
      return statement.query.includes("AS paParts")
        ? [{ paParts: 0, paFirstSeenAt: 0 }]
        : [];
    };

    const detail: ProductAnalyticsPersonDetailDto = await person(
      `u:${userKey}`,
      true,
    );

    expect(detail.person).toBeNull();
    expect(detail.sessions).toEqual([]);
    expect(detail.hasMore).toBe(false);
    expect(statements).toHaveLength(2);
  });

  test("reads the person and their sessions, newest first, and names them only when allowed", async () => {
    answer = (statement: Statement): Array<JSONObject> => {
      const query: string = statement.query;

      if (query.includes("AS paParts")) {
        return [
          {
            paParts: 2,
            paFirstSeenAt: 1600000000000,
            paLastSeenAt: 1700000000000,
            paTotalSessions: 9,
            paDeviceType: "desktop",
            paCountryCode: "FR",
          },
        ];
      }

      if (query.includes("AS paLabelText")) {
        return [{ paUserKey: userKey, paLabelText: "Alice A." }];
      }

      return [
        {
          paSessionId: "s3",
          paStartedAt: 1700000000000,
          paDuration: 61000,
          paPages: 3,
          paEntryPage: "/",
          paPageList: ["/settings", "/", "/billing"],
          paDevice: "desktop",
          paBrowser: "Firefox",
          paOs: "Linux",
          paCountry: "FR",
          paAppVersion: "",
          paErrors: 1,
          paFrustration: 0,
          paFinished: 1,
          paReplayKept: 0,
        },
        { paSessionId: "s2", paStartedAt: 1690000000000, paFinished: 0 },
        { paSessionId: "s1", paStartedAt: 1680000000000, paFinished: 1 },
      ];
    };

    const named: ProductAnalyticsPersonDetailDto = await person(
      `u:${userKey}`,
      true,
    );

    expect(named.includesLabels).toBe(true);
    expect(named.person).toMatchObject({
      personKey: `u:${userKey}`,
      kind: "identified",
      identifiedUserKey: userKey,
      firstSeenAt: 1600000000000,
      lastSeenAt: 1700000000000,
      totalSessions: 9,
      deviceType: "desktop",
      countryCode: "FR",
      identifiedUserLabel: "Alice A.",
    });
    expect(named.hasMore).toBe(true);
    expect(named.sessions).toHaveLength(2);
    expect(named.sessions[0]).toEqual({
      sessionId: "s3",
      startedAt: 1700000000000,
      durationMs: 61000,
      pageCount: 3,
      entryPage: "/",
      pages: ["/", "/billing", "/settings"],
      deviceType: "desktop",
      browserName: "Firefox",
      osName: "Linux",
      countryCode: "FR",
      appVersion: "",
      errorCount: 1,
      frustrationCount: 0,
      isFinished: true,
      isReplayKept: false,
    });
    expect(named.sessions[1]!.isFinished).toBe(false);
    expect(params(statements[1]!)).toContain(3);

    statements = [];

    const nameless: ProductAnalyticsPersonDetailDto = await person(
      `u:${userKey}`,
      false,
    );

    expect(nameless.includesLabels).toBe(false);
    expect(nameless.person?.identifiedUserLabel).toBeUndefined();
    expectNoName();
  });

  /*
   * #8194: a session's pages are its routes, whole addresses; each is read
   * as the page it is, its hash route included, as the breakdown names it,
   * once in one spelling, and scrubbed as the ingest scrubs a page now.
   */
  test("names a session's entry page and its pages as the breakdown does", async () => {
    answer = (statement: Statement): Array<JSONObject> => {
      if (statement.query.includes("AS paPageList")) {
        return [
          {
            paSessionId: "s1",
            paStartedAt: 1700000000000,
            paEntryPage: "/caf%c3%a9",
            paPageList: [
              "/caf%c3%a9",
              "/caf%C3%A9",
              "/orders/42",
              "/t/eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxIn0.c2lnbmF0dXJl",
            ],
          },
        ];
      }

      return [];
    };

    const detail: ProductAnalyticsPersonDetailDto = await person(
      `u:${userKey}`,
      false,
    );

    expect(detail.sessions[0]!.entryPage).toBe("/caf%C3%A9");
    expect(detail.sessions[0]!.pages).toEqual([
      "/caf%C3%A9",
      "/orders/42",
      "/t/[redacted]",
    ]);

    const sessions: Statement | undefined = statements.find(
      (statement: Statement): boolean => {
        return statement.query.includes("AS paPageList");
      },
    );

    expect(sessions!.query).toContain(
      `arrayDistinct(arrayMap(paUrl -> ${productAnalyticsPageOfUrlSql("paUrl")}, groupUniqArrayArray(pages))) AS paPageList`,
    );
  });
});
