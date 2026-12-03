import RumProductAnalyticsEventReadService, {
  ProductAnalyticsEventRead,
} from "../../../../Server/Utils/RumProductAnalytics/RumProductAnalyticsEventReadService";
import { PRODUCT_ANALYTICS_APPLICATION_CACHE_SECONDS } from "../../../../Server/Utils/RumProductAnalytics/RumProductAnalyticsReadService";
import RumProductAnalyticsEventService from "../../../../Server/Services/RumProductAnalyticsEventService";
import GlobalCache from "../../../../Server/Infrastructure/GlobalCache";
import { Statement } from "../../../../Server/Utils/AnalyticsDatabase/Statement";
import AnalyticsTableName from "../../../../Types/AnalyticsDatabase/AnalyticsTableName";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import { ProductAnalyticsEventKind } from "../../../../Types/Rum/ProductAnalyticsEvents";
import {
  PRODUCT_ANALYTICS_EVENT_FIELDS,
  ProductAnalyticsEventBreakdownDto,
  ProductAnalyticsEventField,
  ProductAnalyticsEventTrendDto,
  ProductAnalyticsFieldRef,
  isProductAnalyticsKeyedField,
} from "../../../../Types/Rum/ProductAnalyticsEventReads";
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
 * #12251: the event reads that answer rows and their totals - the event
 * trend and the event breakdown - fold the range's sessions once, the
 * totals the WITH TOTALS row of the same pass, where each folded them twice
 * (rows, then totals). When the application's data started is the first
 * session start in the table's order, kept for the application.
 *
 * What the statements COUNT is proved against a real ClickHouse in
 * App/Tests/Telemetry/RumProductAnalyticsEventsClickhouse.test.ts, under
 * both query analyzers; this file pins the statements' shape and how their
 * rows and totals become the answer.
 */

const projectId: ObjectID = new ObjectID("6600000000000000000000a1");
const applicationId: ObjectID = new ObjectID("6600000000000000000000b1");

const SIGNED_UP: { kind: ProductAnalyticsEventKind; name: string } = {
  kind: ProductAnalyticsEventKind.Custom,
  name: "Signed up",
};

const read: ProductAnalyticsEventRead = {
  projectId: projectId,
  rumApplicationId: applicationId,
  startTime: new Date("2026-03-01T00:00:00.000Z"),
  endTime: new Date("2026-03-03T23:59:59.999Z"),
  event: SIGNED_UP,
  filters: [],
};

interface RowsWithTotals {
  data: Array<JSONObject>;
  totals?: JSONObject | undefined;
}

type Answer = (statement: Statement) => RowsWithTotals;

let answer: Answer = (): RowsWithTotals => {
  return { data: [] };
};

let statements: Array<Statement> = [];

function params(statement: Statement): Array<unknown> {
  return Object.values(statement.query_params);
}

/* The statements that read the events table: getPeriods reads none. */
function tableReads(): Array<Statement> {
  return statements.filter((statement: Statement): boolean => {
    return params(statement).includes(
      AnalyticsTableName.RumProductAnalyticsEvent,
    );
  });
}

function expectScopedAndLimited(statement: Statement): void {
  expect(params(statement)).toContain(projectId.toString());
  expect(params(statement)).toContain(applicationId.toString());
  expect(statement.query).toContain("max_execution_time = 45");
  expect(statement.query).toContain("timeout_overflow_mode = 'throw'");
}

beforeEach(() => {
  statements = [];
  answer = (): RowsWithTotals => {
    return { data: [] };
  };

  jest
    .spyOn(RumProductAnalyticsEventService, "executeQuery")
    .mockImplementation((async (statement: Statement): Promise<unknown> => {
      statements.push(statement);
      const answered: RowsWithTotals = answer(statement);

      return {
        json: async (): Promise<JSONObject> => {
          return answered as unknown as JSONObject;
        },
      };
    }) as never);

  /* A cache that keeps nothing, unless a test keeps. */
  jest.spyOn(GlobalCache, "getJSONObject").mockResolvedValue(null);
  jest.spyOn(GlobalCache, "setJSON").mockResolvedValue(undefined);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("getEventTrend", () => {
  test("folds the range's sessions once: the days and the totals are one statement", async () => {
    await RumProductAnalyticsEventReadService.getEventTrend({
      ...read,
      timeZone: "Europe/Berlin",
    });

    /* The calendar's days (no table), and one fold. */
    expect(statements).toHaveLength(2);
    expect(tableReads()).toHaveLength(1);

    const fold: Statement = tableReads()[0]!;

    expectScopedAndLimited(fold);
    expect(fold.query.match(/GROUP BY sessionId/g)).toHaveLength(1);
    expect(fold.query).toContain(
      "ARRAY JOIN paS0 AS paTime, arrayEnumerate(paS0) AS paEventPosition GROUP BY paDayText WITH TOTALS",
    );
    /* A session's first event marks it once: the sessions' total. */
    expect(fold.query).toContain(
      "toFloat64(countIf(paEventPosition = 1)) AS paSessions",
    );
    expect(fold.query).not.toContain("sum(length(paS0))");
    expect(params(fold)).toContain("Europe/Berlin");
    expect(fold.query).not.toContain("Europe/Berlin");
  });

  test("every day of the range is there, and the totals are the totals row's, not a sum of the days", async () => {
    answer = (statement: Statement): RowsWithTotals => {
      if (statement.query.includes("paPeriods")) {
        return {
          data: [{ paPeriods: ["2026-03-01", "2026-03-02", "2026-03-03"] }],
        };
      }

      return {
        data: [
          { paDayText: "2026-03-01", paEvents: 4, paUsers: 2, paSessions: 2 },
          { paDayText: "2026-03-03", paEvents: 1, paUsers: 1, paSessions: 0 },
          /* A day outside the range is not one of its days. */
          { paDayText: "2026-02-28", paEvents: 9, paUsers: 9, paSessions: 9 },
        ],
        /* Two people did it on two days: three people over the range, not 3 + 9. */
        totals: { paDayText: "", paEvents: 5, paUsers: 3, paSessions: 2 },
      };
    };

    const trend: ProductAnalyticsEventTrendDto =
      await RumProductAnalyticsEventReadService.getEventTrend({
        ...read,
        timeZone: "UTC",
      });

    expect(trend).toEqual({
      timeZone: "UTC",
      days: [
        { day: "2026-03-01", events: 4, users: 2 },
        { day: "2026-03-02", events: 0, users: 0 },
        { day: "2026-03-03", events: 1, users: 1 },
      ],
      totalEvents: 5,
      totalUsers: 3,
      totalSessions: 2,
    });
  });

  test("a range nobody did the event in answers zeros, and an answer without totals reads as zeros", async () => {
    for (const totals of [
      { paDayText: "", paEvents: 0, paUsers: 0, paSessions: 0 },
      undefined,
    ]) {
      answer = (statement: Statement): RowsWithTotals => {
        return statement.query.includes("paPeriods")
          ? { data: [{ paPeriods: ["2026-03-01"] }] }
          : { data: [], totals: totals };
      };

      const trend: ProductAnalyticsEventTrendDto =
        await RumProductAnalyticsEventReadService.getEventTrend({
          ...read,
          timeZone: "UTC",
        });

      expect(trend.days).toEqual([{ day: "2026-03-01", events: 0, users: 0 }]);
      expect(trend.totalEvents).toBe(0);
      expect(trend.totalUsers).toBe(0);
      expect(trend.totalSessions).toBe(0);
    }
  });
});

describe("getEventBreakdown", () => {
  const BREAKDOWNS: Array<ProductAnalyticsFieldRef> =
    PRODUCT_ANALYTICS_EVENT_FIELDS.map(
      (field: ProductAnalyticsEventField): ProductAnalyticsFieldRef => {
        return {
          field: field,
          key: isProductAnalyticsKeyedField(field) ? "plan" : "",
        };
      },
    );

  test.each(BREAKDOWNS)(
    "%p: the rows and their totals are one statement",
    async (breakdown: ProductAnalyticsFieldRef) => {
      await RumProductAnalyticsEventReadService.getEventBreakdown({
        ...read,
        breakdown: breakdown,
        limit: 20,
      });

      expect(statements).toHaveLength(1);

      const statement: Statement = statements[0]!;

      expectScopedAndLimited(statement);
      expect(statement.query.match(/GROUP BY sessionId/g)).toHaveLength(1);
      expect(statement.query).toContain(
        " WITH TOTALS ORDER BY paEvents DESC, paUsers DESC, paValue ASC LIMIT ",
      );
      expect(statement.query).not.toContain("sum(length(paS0))");
      expect(params(statement)).toContain(21);
    },
  );

  test("the totals are the totals row's events and people, not a sum of the rows", async () => {
    answer = (): RowsWithTotals => {
      return {
        data: [
          { paValue: "pro", paEvents: 3, paUsers: 2 },
          { paValue: "free", paEvents: 2, paUsers: 2 },
          { paValue: "team", paEvents: 1, paUsers: 1 },
        ],
        /* A person who did it on two plans is one person in the total. */
        totals: { paValue: "", paEvents: 6, paUsers: 4 },
      };
    };

    const breakdown: ProductAnalyticsEventBreakdownDto =
      await RumProductAnalyticsEventReadService.getEventBreakdown({
        ...read,
        breakdown: { field: ProductAnalyticsEventField.Property, key: "plan" },
        limit: 2,
      });

    expect(breakdown).toEqual({
      field: ProductAnalyticsEventField.Property,
      key: "plan",
      rows: [
        { value: "pro", events: 3, users: 2 },
        { value: "free", events: 2, users: 2 },
      ],
      hasMore: true,
      totalEvents: 6,
      totalUsers: 4,
    });
  });

  test("a page is named in its one spelling, and its totals come with it", async () => {
    answer = (): RowsWithTotals => {
      return {
        data: [{ paValue: "/caf%c3%a9", paEvents: 2, paUsers: 1 }],
        totals: { paValue: "/caf%c3%a9", paEvents: 2, paUsers: 1 },
      };
    };

    const breakdown: ProductAnalyticsEventBreakdownDto =
      await RumProductAnalyticsEventReadService.getEventBreakdown({
        ...read,
        breakdown: { field: ProductAnalyticsEventField.Page, key: "" },
        limit: 20,
      });

    expect(statements[0]!.query).toContain(
      "ARRAY JOIN paS0 AS paItem GROUP BY tupleElement(paItem, 1) WITH TOTALS",
    );
    expect(breakdown.rows).toEqual([
      { value: "/caf%C3%A9", events: 2, users: 1 },
    ]);
    expect(breakdown.totalEvents).toBe(2);
    expect(breakdown.totalUsers).toBe(1);
  });
});

describe("getDataStartedAt", () => {
  /*
   * Counting the session starts read every one the application kept. A
   * start's name is always '' (the ingest names none), so kind and name fix
   * the key - project, application, kind, name, time - down to the time,
   * and the first row in its order is a granule of each part away.
   *
   * Ordered by the whole key: the new query analyzer rewrites name = '' as
   * empty(name), which fixes no name for reading in order, and ORDER BY
   * time alone read all 600,000 starts of the ClickHouse suite's test.
   */
  test("reads the application's first session start in the table's order", async () => {
    answer = (): RowsWithTotals => {
      return { data: [{ paFirst: 1700000000000 }] };
    };

    expect(
      await RumProductAnalyticsEventReadService.getDataStartedAt(read),
    ).toBe(1700000000000);
    expect(statements).toHaveLength(1);

    const statement: Statement = statements[0]!;

    expect(statement.query).toMatch(
      /^SELECT toFloat64\(toUnixTimestamp64Milli\(time\)\) AS paFirst FROM \{p\d+:Identifier\} WHERE projectId = \{p\d+:String\} AND rumApplicationId = \{p\d+:String\} AND kind = \{p\d+:String\} AND name = '' ORDER BY projectId, rumApplicationId, kind, name, time LIMIT 1 SETTINGS /,
    );
    expect(statement.query).not.toContain("count(");
    expect(statement.query).not.toContain("min(");
    expect(statement.query).not.toContain("ORDER BY time");
    expect(params(statement)).toContain(ProductAnalyticsEventKind.Session);
    expectScopedAndLimited(statement);
  });

  test("an application with no session start yet started at no time", async () => {
    expect(
      await RumProductAnalyticsEventReadService.getDataStartedAt(read),
    ).toBeNull();
  });

  describe("kept per application", () => {
    let store: Map<string, JSONObject>;
    let setSpy: SpyInstance<typeof GlobalCache.setJSON>;

    beforeEach(() => {
      store = new Map<string, JSONObject>();

      jest
        .spyOn(GlobalCache, "getJSONObject")
        .mockImplementation(
          async (
            namespace: string,
            key: string,
          ): Promise<JSONObject | null> => {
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
    });

    test("read once, then kept for a few minutes, apart from the session table's", async () => {
      answer = (): RowsWithTotals => {
        return { data: [{ paFirst: 1700000000000 }] };
      };

      for (let attempt: number = 0; attempt < 3; attempt++) {
        expect(
          await RumProductAnalyticsEventReadService.getDataStartedAt(read),
        ).toBe(1700000000000);
      }

      expect(statements).toHaveLength(1);
      expect(setSpy).toHaveBeenCalledTimes(1);
      expect(setSpy.mock.calls[0]).toEqual([
        "rum-product-analytics-event-data-started-at",
        `${projectId.toString()}:${applicationId.toString()}`,
        { dataStartedAt: 1700000000000 },
        { expiresInSeconds: PRODUCT_ANALYTICS_APPLICATION_CACHE_SECONDS },
      ]);
    });

    test("no session start yet is never kept", async () => {
      expect(
        await RumProductAnalyticsEventReadService.getDataStartedAt(read),
      ).toBeNull();
      expect(
        await RumProductAnalyticsEventReadService.getDataStartedAt(read),
      ).toBeNull();

      expect(statements).toHaveLength(2);
      expect(setSpy).not.toHaveBeenCalled();
    });

    test("the events list reads its names every time, and when data started once", async () => {
      answer = (statement: Statement): RowsWithTotals => {
        return statement.query.includes(
          "ORDER BY projectId, rumApplicationId, kind, name, time LIMIT 1",
        )
          ? { data: [{ paFirst: 1700000000000 }] }
          : { data: [] };
      };

      for (let attempt: number = 0; attempt < 2; attempt++) {
        expect(
          (await RumProductAnalyticsEventReadService.listEventNames(read))
            .dataStartedAt,
        ).toBe(1700000000000);
      }

      expect(
        statements.filter((statement: Statement): boolean => {
          return statement.query.includes(
            "ORDER BY projectId, rumApplicationId, kind, name, time LIMIT 1",
          );
        }),
      ).toHaveLength(1);
      expect(statements).toHaveLength(3);
    });
  });
});
