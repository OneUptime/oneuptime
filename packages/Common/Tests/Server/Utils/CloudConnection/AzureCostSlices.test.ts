import { beforeEach, describe, expect, test } from "@jest/globals";
import AzureArm from "../../../../Server/Utils/CloudConnection/Azure/AzureArm";
import AzureCloudConnector from "../../../../Server/Utils/CloudConnection/Azure/AzureCloudConnector";
import {
  AzureCostPacer,
  AzureCostReader,
  forgetAzureCostPacers,
} from "../../../../Server/Utils/CloudConnection/Azure/AzureCostManagement";
import {
  AZURE_COST_MAX_QUERY_DAYS,
  AZURE_COST_READ_MEMORY_MS,
  AzureCostSpan,
  AzureSubscriptionCostsRead,
  describeAzureCostWrites,
  getAzureCostReadShare,
  getAzureCostSpanDays,
  getNextAzureCostType,
  growAzureCostQueryDays,
  halveAzureCostQueryDays,
  isAzureCostReadDone,
  planAzureCostSlice,
  readAzureCostMemory,
  readAzureCostProgress,
  readAzureCostQueryDays,
  readAzureSubscriptionCosts,
  startAzureCostRead,
} from "../../../../Server/Utils/CloudConnection/Azure/AzureCostSlices";
import {
  AZURE_COST_MAX_PAGES,
  getAzureCostWindowQpu,
} from "../../../../Server/Utils/CloudConnection/Azure/AzureCosts";
import {
  AzureCostReadProgress,
  CloudConnectionPullState,
  CloudConnectionSettings,
  CloudCostRecord,
  CloudCostsOptions,
  CloudCostsResult,
  CloudReadBudget,
} from "../../../../Server/Utils/CloudConnection/CloudConnectorTypes";
import { DataSourceHttpRequest } from "../../../../Server/Utils/DataSource/HttpFetch";
import { CloudCostState } from "../../../../Types/Cloud/CloudCost";
import { CloudCostBasis } from "../../../../Types/Cloud/CloudCostBasis";
import { CloudProvider } from "../../../../Types/Cloud/CloudPlatform";
import { CloudConnectionAuthMethod } from "../../../../Types/CloudConnection/CloudConnectionCatalog";
import { JSONObject } from "../../../../Types/JSON";
import {
  FakeProviderApi,
  FakeResponse,
  createFakeProviderApi,
  json,
} from "../LlmObservability/FakeProviderApi";
import {
  FAKE_TENANT,
  FakeAzureCostManagement,
  FakeClock,
  FakeCostQuery,
} from "./FakeAzureCostManagement";

/*
 * An Azure subscription's costs read a few days at a time (#12584): where
 * a read got to, kept between reads; the days each query asks for -
 * halved when one is too large, doubled when one is small, never across a
 * month once split; and one subscription's read against a Cost Management
 * that pages and limits as Azure's does.
 */

const START: Date = new Date("2026-11-20T12:00:00.000Z");
const SUB: string = "aaaaaaaa-bbbb-4ccc-8ddd-000000000001";

function day(text: string): Date {
  return new Date(`${text}T00:00:00.000Z`);
}

// A first read's days, from November 20th: September 1st to November 20th.
const FIRST: AzureCostSpan = {
  start: day("2026-09-01"),
  end: day("2026-11-21"),
};
// A later read's: the last week.
const WEEK: AzureCostSpan = {
  start: day("2026-11-13"),
  end: day("2026-11-21"),
};

function progress(
  overrides: Partial<AzureCostReadProgress> = {},
): AzureCostReadProgress {
  return {
    start: FIRST.start.toISOString(),
    end: FIRST.end.toISOString(),
    amortizedFrom: day("2026-11-01").toISOString(),
    actualFrom: FIRST.end.toISOString(),
    ...overrides,
  };
}

describe("the days a query asks for", () => {
  test("all the days left, while the subscription's queries take them all", () => {
    expect(
      planAzureCostSlice({
        start: FIRST.start,
        from: FIRST.end,
        queryDays: undefined,
      }),
    ).toEqual(FIRST);
  });

  test("once split: at most that many days, never across the newest day's month, never before the read's first day", () => {
    // A week back from November 21st.
    expect(
      planAzureCostSlice({
        start: FIRST.start,
        from: day("2026-11-21"),
        queryDays: 7,
      }),
    ).toEqual({ start: day("2026-11-14"), end: day("2026-11-21") });
    // November 3rd: back to the 1st, not into October.
    expect(
      planAzureCostSlice({
        start: FIRST.start,
        from: day("2026-11-03"),
        queryDays: 7,
      }),
    ).toEqual({ start: day("2026-11-01"), end: day("2026-11-03") });
    // From the 1st of November, the newest day left is October's: October.
    expect(
      planAzureCostSlice({
        start: FIRST.start,
        from: day("2026-11-01"),
        queryDays: 31,
      }),
    ).toEqual({ start: day("2026-10-01"), end: day("2026-11-01") });
    // Never before the read's own first day.
    expect(
      planAzureCostSlice({
        start: day("2026-09-15"),
        from: day("2026-09-20"),
        queryDays: 31,
      }),
    ).toEqual({ start: day("2026-09-15"), end: day("2026-09-20") });
  });

  test("a first read split a month at a time: three queries of one query unit a page, where one of all its days cost three", () => {
    const slices: Array<AzureCostSpan> = [];
    let from: Date = FIRST.end;

    while (from > FIRST.start) {
      const slice: AzureCostSpan = planAzureCostSlice({
        start: FIRST.start,
        from,
        queryDays: AZURE_COST_MAX_QUERY_DAYS,
      });

      slices.push(slice);
      from = slice.start;
    }

    expect(slices).toEqual([
      { start: day("2026-11-01"), end: day("2026-11-21") },
      { start: day("2026-10-01"), end: day("2026-11-01") },
      { start: day("2026-09-01"), end: day("2026-10-01") },
    ]);
    expect(slices.map(getAzureCostWindowQpu)).toEqual([1, 1, 1]);
    expect(getAzureCostWindowQpu(FIRST)).toBe(3);
    expect(slices.map(getAzureCostSpanDays)).toEqual([20, 31, 30]);
  });

  test("halved when one is too large, a day at least and a month at most", () => {
    expect(halveAzureCostQueryDays(81)).toBe(31);
    expect(halveAzureCostQueryDays(31)).toBe(15);
    expect(halveAzureCostQueryDays(7)).toBe(3);
    expect(halveAzureCostQueryDays(2)).toBe(1);
    expect(halveAzureCostQueryDays(1)).toBe(1);
  });

  test("doubled when one comes back in a single page, and all the days left again past a month", () => {
    expect(growAzureCostQueryDays(1)).toBe(2);
    expect(growAzureCostQueryDays(15)).toBe(30);
    expect(growAzureCostQueryDays(16)).toBeUndefined();
    expect(growAzureCostQueryDays(31)).toBeUndefined();
    expect(growAzureCostQueryDays(undefined)).toBeUndefined();
  });

  test("as the connection kept them: a whole number of days up to a month, else all the days left", () => {
    expect(readAzureCostQueryDays(7)).toBe(7);
    expect(readAzureCostQueryDays(1)).toBe(1);
    expect(readAzureCostQueryDays(31)).toBe(31);

    for (const value of [0, -3, 1.5, 32, "7", null, undefined, {}]) {
      expect(readAzureCostQueryDays(value)).toBeUndefined();
    }
  });
});

describe("a read in progress, as the connection keeps it", () => {
  test("a new one has nothing read: actual cost read too only when it is due", () => {
    expect(startAzureCostRead({ window: FIRST, actual: true })).toEqual({
      start: "2026-09-01T00:00:00.000Z",
      end: "2026-11-21T00:00:00.000Z",
      amortizedFrom: "2026-11-21T00:00:00.000Z",
      actualFrom: "2026-11-21T00:00:00.000Z",
    });
    expect(startAzureCostRead({ window: WEEK, actual: false })).toEqual({
      start: "2026-11-13T00:00:00.000Z",
      end: "2026-11-21T00:00:00.000Z",
      amortizedFrom: "2026-11-21T00:00:00.000Z",
    });
  });

  test("read back as kept, and nothing that is not one", () => {
    const kept: AzureCostReadProgress = progress();

    expect(readAzureCostProgress(kept, START)).toEqual(kept);
    // Its actual cost not read this time: null and absent are the same.
    expect(readAzureCostProgress({ ...kept, actualFrom: null }, START)).toEqual(
      {
        start: kept.start,
        end: kept.end,
        amortizedFrom: kept.amortizedFrom,
      },
    );

    for (const value of [
      null,
      "2026-11-01",
      [kept],
      { ...kept, start: undefined },
      // Not a day's start.
      { ...kept, amortizedFrom: "2026-11-01T06:00:00.000Z" },
      { ...kept, end: "soon" },
      // No days, or days the wrong way round.
      { ...kept, start: kept.end },
      // A cost type read past its days.
      { ...kept, amortizedFrom: "2026-08-01T00:00:00.000Z" },
      { ...kept, actualFrom: "2026-12-01T00:00:00.000Z" },
      { ...kept, actualFrom: 20261101 },
    ]) {
      expect(readAzureCostProgress(value, START)).toBeNull();
    }
  });

  test("one with nothing left to read, or whose days ended too long ago, is begun afresh", () => {
    expect(
      readAzureCostProgress(
        progress({
          amortizedFrom: FIRST.start.toISOString(),
          actualFrom: FIRST.start.toISOString(),
        }),
        START,
      ),
    ).toBeNull();

    const later: Date = new Date(
      FIRST.end.getTime() + AZURE_COST_READ_MEMORY_MS + 1,
    );

    expect(readAzureCostProgress(progress(), later)).toBeNull();
    expect(
      readAzureCostProgress(
        progress(),
        new Date(FIRST.end.getTime() + AZURE_COST_READ_MEMORY_MS),
      ),
    ).toEqual(progress());
  });

  test("done once every cost type it reads has all its days, and how much of it is read", () => {
    expect(isAzureCostReadDone(progress())).toBe(false);
    expect(
      isAzureCostReadDone(
        progress({
          amortizedFrom: FIRST.start.toISOString(),
          actualFrom: FIRST.start.toISOString(),
        }),
      ),
    ).toBe(true);
    expect(
      isAzureCostReadDone(
        progress({
          amortizedFrom: FIRST.start.toISOString(),
          actualFrom: undefined,
        }),
      ),
    ).toBe(true);

    expect(
      getAzureCostReadShare(
        startAzureCostRead({ window: FIRST, actual: true }),
      ),
    ).toBe(0);
    // Twenty of 81 days of amortized cost, none of actual.
    expect(getAzureCostReadShare(progress())).toBeCloseTo(20 / 162, 6);
    expect(
      getAzureCostReadShare(progress({ actualFrom: undefined })),
    ).toBeCloseTo(20 / 81, 6);
    expect(
      getAzureCostReadShare(
        progress({
          amortizedFrom: FIRST.start.toISOString(),
          actualFrom: FIRST.start.toISOString(),
        }),
      ),
    ).toBe(1);
  });

  test("the two cost types read in step: the one further behind next, amortized cost first when level", () => {
    expect(
      getNextAzureCostType(startAzureCostRead({ window: FIRST, actual: true })),
    ).toBe("AmortizedCost");
    expect(getNextAzureCostType(progress())).toBe("ActualCost");
    expect(
      getNextAzureCostType(
        progress({ actualFrom: day("2026-10-01").toISOString() }),
      ),
    ).toBe("AmortizedCost");
    expect(
      getNextAzureCostType(progress({ actualFrom: FIRST.start.toISOString() })),
    ).toBe("AmortizedCost");
    expect(getNextAzureCostType(progress({ actualFrom: undefined }))).toBe(
      "AmortizedCost",
    );
    expect(
      getNextAzureCostType(
        progress({
          amortizedFrom: FIRST.start.toISOString(),
          actualFrom: FIRST.start.toISOString(),
        }),
      ),
    ).toBeNull();
  });

  test("the connection's memory: each subscription it still reads, by its lower-case id, and nothing else", () => {
    const other: string = "aaaaaaaa-bbbb-4ccc-8ddd-000000000002";
    const gone: string = "aaaaaaaa-bbbb-4ccc-8ddd-000000000003";

    expect(
      readAzureCostMemory({
        state: {
          azureCostReads: {
            [SUB.toUpperCase()]: progress(),
            [gone]: progress(),
            [other]: { start: "yesterday" } as never,
          },
          azureCostQueryDays: { [SUB]: 7, [other]: 99, [gone]: 3 },
        },
        subscriptionIds: [SUB.toUpperCase(), other],
        now: START,
      }),
    ).toEqual({
      reads: { [SUB]: progress() },
      queryDays: { [SUB]: 7 },
    });

    // Kept as something else entirely: nothing.
    expect(
      readAzureCostMemory({
        state: {
          azureCostReads: "lost" as never,
          azureCostQueryDays: [7] as never,
        },
        subscriptionIds: [SUB],
        now: START,
      }),
    ).toEqual({ reads: {}, queryDays: {} });
  });
});

describe("what a subscription's read writes, once all its days are read", () => {
  const read: AzureCostReadProgress = startAzureCostRead({
    window: FIRST,
    actual: true,
  });

  test("one write over all its days is said as a read was before: its window when not the read's, its bases when not all three", () => {
    expect(
      describeAzureCostWrites({
        writes: [{ window: FIRST }],
        read,
        asked: FIRST,
      }),
    ).toEqual({});
    expect(
      describeAzureCostWrites({
        writes: [{ window: FIRST }],
        read,
        asked: WEEK,
      }),
    ).toEqual({ window: FIRST });
    expect(
      describeAzureCostWrites({
        writes: [
          {
            window: FIRST,
            bases: [CloudCostBasis.Amortized, CloudCostBasis.Net],
          },
        ],
        read,
        asked: WEEK,
      }),
    ).toEqual({
      window: FIRST,
      bases: [CloudCostBasis.Amortized, CloudCostBasis.Net],
    });
  });

  test("read over more than one read: each part as it was read", () => {
    const parts: Array<{
      window: AzureCostSpan;
      bases?: Array<CloudCostBasis>;
    }> = [
      {
        window: { start: FIRST.start, end: day("2026-10-01") },
        bases: [CloudCostBasis.Amortized, CloudCostBasis.Net],
      },
      { window: FIRST, bases: [CloudCostBasis.Billed] },
    ];

    expect(
      describeAzureCostWrites({ writes: parts, read, asked: WEEK }),
    ).toEqual({ writes: parts });
    // A part short of its days: never said as the whole window.
    expect(
      describeAzureCostWrites({
        writes: [{ window: { start: day("2026-10-01"), end: FIRST.end } }],
        read,
        asked: FIRST,
      }),
    ).toEqual({
      writes: [{ window: { start: day("2026-10-01"), end: FIRST.end } }],
    });
    // Nothing written: said so, never as all of the read's days.
    expect(describeAzureCostWrites({ writes: [], read, asked: FIRST })).toEqual(
      { writes: [] },
    );
  });
});

// ------------------------------------------- against Cost Management ----

function readerOf(data: {
  api: FakeProviderApi;
  clock: FakeClock;
  budgetMs?: number | undefined;
  maxRequests?: number | undefined;
  pacer?: AzureCostPacer | undefined;
}): AzureCostReader {
  const budget: CloudReadBudget = new CloudReadBudget({
    maxRequests: data.maxRequests ?? 1000,
    maxDurationMs: data.budgetMs ?? 120_000,
  });

  return new AzureCostReader({
    arm: new AzureArm({
      tenantId: FAKE_TENANT,
      clientId: "22222222-3333-4444-8555-666666666666",
      clientSecret: "client-secret-value-0000",
      cloud: "public",
      transport: data.api.transport,
      budget,
    }),
    now: (): Date => {
      return data.clock.now();
    },
    sleep: async (milliseconds: number): Promise<void> => {
      await data.clock.sleep(milliseconds);
    },
    pacer: data.pacer || new AzureCostPacer(),
    random: (): number => {
      return 0;
    },
    budget,
  });
}

async function readSubscription(data: {
  costs: AzureCostReader;
  read: AzureCostReadProgress;
  isNew?: boolean | undefined;
  queryDays?: number | undefined;
}): Promise<AzureSubscriptionCostsRead> {
  return readAzureSubscriptionCosts({
    costs: data.costs,
    subscriptionId: SUB,
    read: data.read,
    isNew: data.isNew ?? true,
    queryDays: data.queryDays,
    regionsByResource: new Map(),
  });
}

// Each query Cost Management was asked, by its first page: its cost type and days.
function queriesAsked(tenant: FakeAzureCostManagement): Array<string> {
  return tenant.queries
    .filter((query: FakeCostQuery): boolean => {
      return query.offset === 0;
    })
    .map((query: FakeCostQuery): string => {
      return `${query.type === "AmortizedCost" ? "amortized" : "actual"} ${query.from.slice(
        0,
        10,
      )}..${query.to.slice(0, 10)}`;
    });
}

// The records of the days of a span, as many as the span has days and resources.
function recordsWithin(
  records: Array<CloudCostRecord>,
  span: AzureCostSpan,
): Array<CloudCostRecord> {
  return records.filter((record: CloudCostRecord): boolean => {
    const at: number = Date.parse(`${record.day}T00:00:00.000Z`);
    return at >= span.start.getTime() && at < span.end.getTime();
  });
}

describe("one subscription's read, against a Cost Management that pages and limits as Azure's does", () => {
  test("a small subscription: its two queries over all its days, every basis written at once, as before", async () => {
    const clock: FakeClock = new FakeClock(START);
    const tenant: FakeAzureCostManagement = new FakeAzureCostManagement({
      clock,
    });

    const answer: AzureSubscriptionCostsRead = await readSubscription({
      costs: readerOf({ api: tenant.api, clock }),
      read: startAzureCostRead({ window: FIRST, actual: true }),
    });

    expect(queriesAsked(tenant)).toEqual([
      "amortized 2026-09-01..2026-11-20",
      "actual 2026-09-01..2026-11-20",
    ]);
    expect(answer.isDone).toBe(true);
    expect(answer.stop).toBeUndefined();
    expect(answer.writes).toEqual([{ window: FIRST }]);
    expect(answer.queryDays).toBeUndefined();
    // Two resources on each of 81 days, every basis.
    expect(answer.records).toHaveLength(162);
    expect(
      answer.records.every((record: CloudCostRecord): boolean => {
        return (
          record.amount === 1.25 &&
          record.amortizedAmount === 1.25 &&
          record.netAmount === 1.25
        );
      }),
    ).toBe(true);
    expect(answer.progress).toEqual({
      start: FIRST.start.toISOString(),
      end: FIRST.end.toISOString(),
      amortizedFrom: FIRST.start.toISOString(),
      actualFrom: FIRST.start.toISOString(),
    });
  });

  test("more pages than one query takes: asked again a month at a time, each page one query unit, the two cost types in step, every day read once", async () => {
    const clock: FakeClock = new FakeClock(START);
    const tenant: FakeAzureCostManagement = new FakeAzureCostManagement({
      clock,
      resourcesPerSubscription: 1200,
    });

    const answer: AzureSubscriptionCostsRead = await readSubscription({
      costs: readerOf({ api: tenant.api, clock, budgetMs: 15 * 60 * 1000 }),
      read: startAzureCostRead({ window: FIRST, actual: true }),
    });

    expect(queriesAsked(tenant)).toEqual([
      // 97,200 rows: twenty pages, more than one query takes.
      "amortized 2026-09-01..2026-11-20",
      "amortized 2026-11-01..2026-11-20",
      "actual 2026-11-01..2026-11-20",
      "amortized 2026-10-01..2026-10-31",
      "actual 2026-10-01..2026-10-31",
      "amortized 2026-09-01..2026-09-30",
      "actual 2026-09-01..2026-09-30",
    ]);
    // The first query stopped at its page limit, three query units a page.
    expect(
      tenant.queries.filter((query: FakeCostQuery): boolean => {
        return query.qpu === 3;
      }),
    ).toHaveLength(AZURE_COST_MAX_PAGES);
    expect(
      tenant.queries.filter((query: FakeCostQuery): boolean => {
        return query.qpu > 3;
      }),
    ).toEqual([]);
    expect(answer.isDone).toBe(true);
    expect(answer.writes).toEqual([{ window: FIRST }]);
    expect(answer.queryDays).toBe(31);
    // Every resource on every day, once.
    expect(answer.records).toHaveLength(81 * 1200);
    expect(tenant.refused()).toEqual([]);
  });

  test("cut short with pages answered as its first query: nothing written, and its next read asks half the days", async () => {
    const clock: FakeClock = new FakeClock(START);
    const tenant: FakeAzureCostManagement = new FakeAzureCostManagement({
      clock,
      resourcesPerSubscription: 1200,
      entityRequestsPerMinute: 4,
      answerMs: 3000,
    });
    const read: AzureCostReadProgress = startAzureCostRead({
      window: FIRST,
      actual: true,
    });

    const answer: AzureSubscriptionCostsRead = await readSubscription({
      costs: readerOf({ api: tenant.api, clock }),
      read,
    });

    // Four pages, a minute's wait, four more: then the read's two minutes are up.
    expect(
      tenant.queries.map((query: FakeCostQuery): number => {
        return query.offset;
      }),
    ).toEqual([0, 5000, 10000, 15000, 20000, 25000, 30000, 35000]);
    expect(tenant.refused()).toEqual([]);
    expect(answer.stop).toEqual({ kind: "putOff", until: expect.any(Date) });
    expect(answer.isDone).toBe(false);
    expect(answer.writes).toEqual([]);
    expect(answer.records).toEqual([]);
    expect(answer.progress).toEqual(read);
    expect(answer.queryDays).toBe(31);
  });

  test("cut short later in the read: what was read in full is kept, and the days a query asks for stay", async () => {
    const clock: FakeClock = new FakeClock(START);
    const tenant: FakeAzureCostManagement = new FakeAzureCostManagement({
      clock,
      resourcesPerSubscription: 1200,
    });

    // Five requests: the amortized fortnight's four pages, then one of the actual's.
    const answer: AzureSubscriptionCostsRead = await readSubscription({
      costs: readerOf({ api: tenant.api, clock, maxRequests: 5 }),
      read: startAzureCostRead({ window: FIRST, actual: true }),
      isNew: false,
      queryDays: 14,
    });

    expect(queriesAsked(tenant)).toEqual([
      "amortized 2026-11-07..2026-11-20",
      "actual 2026-11-07..2026-11-20",
    ]);
    expect(answer.stop).toEqual({
      kind: "putOff",
      until: new Date(clock.nowMs),
    });
    expect(answer.writes).toEqual([
      {
        window: { start: day("2026-11-07"), end: FIRST.end },
        bases: [CloudCostBasis.Amortized, CloudCostBasis.Net],
      },
    ]);
    expect(answer.records).toHaveLength(14 * 1200);
    expect(
      answer.records.every((record: CloudCostRecord): boolean => {
        return record.amortizedAmount === 1.25 && record.amount === 0;
      }),
    ).toBe(true);
    expect(answer.progress).toEqual({
      start: FIRST.start.toISOString(),
      end: FIRST.end.toISOString(),
      amortizedFrom: day("2026-11-07").toISOString(),
      actualFrom: FIRST.end.toISOString(),
    });
    expect(answer.queryDays).toBe(14);
  });

  test("the read's own limit cutting its first query short halves the days too", async () => {
    const clock: FakeClock = new FakeClock(START);
    const tenant: FakeAzureCostManagement = new FakeAzureCostManagement({
      clock,
      resourcesPerSubscription: 1200,
    });

    const answer: AzureSubscriptionCostsRead = await readSubscription({
      costs: readerOf({ api: tenant.api, clock, maxRequests: 3 }),
      read: startAzureCostRead({ window: FIRST, actual: false }),
    });

    expect(tenant.queries).toHaveLength(3);
    expect(answer.stop?.kind).toBe("putOff");
    expect(answer.writes).toEqual([]);
    expect(answer.queryDays).toBe(31);
  });

  test("a single day of more pages than one query takes cannot be read so: it says so, and keeps the costs it had", async () => {
    const clock: FakeClock = new FakeClock(START);
    // 1,200 rows a day, a hundred a page: twelve pages for one day.
    const tenant: FakeAzureCostManagement = new FakeAzureCostManagement({
      clock,
      resourcesPerSubscription: 1200,
      pageSize: 100,
    });

    const answer: AzureSubscriptionCostsRead = await readSubscription({
      costs: readerOf({ api: tenant.api, clock }),
      read: startAzureCostRead({
        window: { start: day("2026-11-20"), end: day("2026-11-21") },
        actual: false,
      }),
    });

    expect(tenant.queries).toHaveLength(AZURE_COST_MAX_PAGES);
    expect(answer.stop).toEqual({
      kind: "unreadable",
      message:
        "One day of the subscription's costs is more than 10 pages, more than one query of Cost Management reads: it keeps the costs it had.",
    });
    expect(answer.writes).toEqual([]);
    expect(answer.records).toEqual([]);
  });

  test("a query that asked every day it may and came back in a single page lets the next ask twice as many", async () => {
    const clock: FakeClock = new FakeClock(START);
    const tenant: FakeAzureCostManagement = new FakeAzureCostManagement({
      clock,
      resourcesPerSubscription: 100,
    });

    const answer: AzureSubscriptionCostsRead = await readSubscription({
      costs: readerOf({ api: tenant.api, clock }),
      read: startAzureCostRead({ window: WEEK, actual: false }),
      queryDays: 2,
    });

    expect(queriesAsked(tenant)).toEqual([
      "amortized 2026-11-19..2026-11-20",
      "amortized 2026-11-15..2026-11-18",
      // Two days left, fewer than it may ask: nothing learnt from it.
      "amortized 2026-11-13..2026-11-14",
    ]);
    expect(answer.queryDays).toBe(8);
    expect(answer.writes).toEqual([
      {
        window: WEEK,
        bases: [CloudCostBasis.Amortized, CloudCostBasis.Net],
      },
    ]);
    expect(answer.records).toHaveLength(8 * 100);
  });

  test("a small subscription split before reads in step, newest days first, and asks for all its days again once a month comes back in a page", async () => {
    const clock: FakeClock = new FakeClock(START);
    const tenant: FakeAzureCostManagement = new FakeAzureCostManagement({
      clock,
    });

    const answer: AzureSubscriptionCostsRead = await readSubscription({
      costs: readerOf({ api: tenant.api, clock }),
      read: startAzureCostRead({ window: FIRST, actual: true }),
      queryDays: 7,
    });

    expect(queriesAsked(tenant)).toEqual([
      "amortized 2026-11-14..2026-11-20",
      "actual 2026-11-07..2026-11-20",
      "amortized 2026-11-01..2026-11-13",
      "actual 2026-11-01..2026-11-06",
      "amortized 2026-10-04..2026-10-31",
      "actual 2026-09-01..2026-10-31",
      "amortized 2026-09-01..2026-10-03",
    ]);
    expect(answer.queryDays).toBeUndefined();
    expect(answer.writes).toEqual([{ window: FIRST }]);
    expect(answer.records).toHaveLength(162);
  });

  test("Cost Management refusing after a query was read: why, with what was read in full still written", async () => {
    const clock: FakeClock = new FakeClock(START);
    let asked: number = 0;
    const api: FakeProviderApi = createFakeProviderApi([
      {
        host: "login.microsoftonline.com",
        path: `/${FAKE_TENANT}/oauth2/v2.0/token`,
        method: "POST",
        respond: (): FakeResponse => {
          return json({ access_token: "azure-token", expires_in: 3599 });
        },
      },
      {
        host: "management.azure.com",
        path: /^\/subscriptions\/[^/]+\/providers\/Microsoft\.CostManagement\/query$/,
        respond: (request: DataSourceHttpRequest): FakeResponse => {
          const body: JSONObject = JSON.parse(
            String(request.body),
          ) as JSONObject;

          asked++;

          if (body["type"] === "ActualCost") {
            return {
              status: 403,
              body: {
                error: {
                  code: "AuthorizationFailed",
                  message:
                    "The client does not have authorization to perform action.",
                },
              },
            };
          }

          return json({
            properties: {
              columns: [
                { name: "Cost" },
                { name: "UsageDate" },
                { name: "ResourceId" },
                { name: "ServiceName" },
                { name: "Currency" },
              ],
              rows: [
                [
                  7.5,
                  20261119,
                  `/subscriptions/${SUB}/resourceGroups/rg/providers/Microsoft.Compute/virtualMachines/vm-1`,
                  "Virtual Machines",
                  "USD",
                ],
              ],
            },
          });
        },
      },
    ]);

    const answer: AzureSubscriptionCostsRead = await readSubscription({
      costs: readerOf({ api, clock }),
      read: startAzureCostRead({ window: FIRST, actual: true }),
    });

    expect(asked).toBe(2);
    expect(answer.stop?.kind).toBe("failed");
    expect(answer.writes).toEqual([
      {
        window: FIRST,
        bases: [CloudCostBasis.Amortized, CloudCostBasis.Net],
      },
    ]);
    expect(recordsWithin(answer.records, FIRST)).toEqual([
      expect.objectContaining({ amount: 0, amortizedAmount: 7.5 }),
    ]);
    expect(answer.progress.amortizedFrom).toBe(FIRST.start.toISOString());
    expect(answer.progress.actualFrom).toBe(FIRST.end.toISOString());
  });

  test("both cost types due on a read not begun: put off whole when its two queries would not fit the read's time, nothing asked", async () => {
    const clock: FakeClock = new FakeClock(START);
    const tenant: FakeAzureCostManagement = new FakeAzureCostManagement({
      clock,
    });
    // OneUptime's share of the tenant's minute, spent a second ago.
    const pacer: AzureCostPacer = new AzureCostPacer();

    pacer.charge(clock.nowMs - 1000, 40);

    const answer: AzureSubscriptionCostsRead = await readSubscription({
      costs: readerOf({ api: tenant.api, clock, budgetMs: 30_000, pacer }),
      read: startAzureCostRead({ window: FIRST, actual: true }),
    });

    expect(tenant.queries).toEqual([]);
    expect(answer.stop).toEqual({ kind: "putOff", until: expect.any(Date) });
    expect((answer.stop as { until: Date }).until.getTime()).toBeGreaterThan(
      clock.nowMs + 30_000,
    );
    expect(answer.writes).toEqual([]);
  });
});

// ------------------------------------------------- through the connector ----

describe("the connector's read of a subscription in parts", () => {
  const connector: AzureCloudConnector = new AzureCloudConnector();
  const SETTINGS: CloudConnectionSettings = {
    provider: CloudProvider.Azure,
    projectId: "11111111-1111-4111-8111-111111111111",
    config: {
      authMethod: CloudConnectionAuthMethod.AzureClientSecret,
      tenantId: FAKE_TENANT,
      clientId: "00001111-aaaa-2222-bbbb-3333cccc4444",
      cloud: "public",
    },
    secrets: { clientSecret: "client-secret~value" },
  };

  beforeEach(() => {
    forgetAzureCostPacers();
  });

  function optionsOf(data: {
    api: FakeProviderApi;
    clock: FakeClock;
    state: CloudConnectionPullState;
    budgetMs?: number | undefined;
  }): CloudCostsOptions {
    data.state.accounts = data.state.accounts || [SUB];

    return {
      transport: data.api.transport,
      now: (): Date => {
        return data.clock.now();
      },
      sleep: async (milliseconds: number): Promise<void> => {
        await data.clock.sleep(milliseconds);
      },
      state: data.state,
      connectionId: "conn-1",
      budget: new CloudReadBudget({
        maxRequests: 1000,
        maxDurationMs: data.budgetMs ?? 120_000,
      }),
      start: WEEK.start,
      end: WEEK.end,
      firstReadWindow: FIRST,
    };
  }

  test("read in part: queued with how much is read and when the rest is, what it read in full written, where it got to handed back and not kept yet", async () => {
    const clock: FakeClock = new FakeClock(START);
    const tenant: FakeAzureCostManagement = new FakeAzureCostManagement({
      clock,
      resourcesPerSubscription: 1200,
      entityRequestsPerMinute: 4,
      answerMs: 3000,
    });
    const state: CloudConnectionPullState = {
      azureCostQueryDays: { [SUB]: 31 },
    };

    const read: CloudCostsResult = await connector.readCosts(
      SETTINGS,
      optionsOf({ api: tenant.api, clock, state }),
    );

    expect(queriesAsked(tenant)).toEqual([
      "amortized 2026-11-01..2026-11-20",
      "actual 2026-11-01..2026-11-20",
    ]);

    const retryAt: string = read.accounts[0]!.retryAt!;

    expect(read.accounts).toEqual([
      {
        accountId: SUB,
        state: CloudCostState.Queued,
        // Twenty of 81 days, of one of its two cost types.
        message: `Azure Cost Management limits how fast the tenant's costs are read: 12% of these are read, and the rest are read from ${retryAt}.`,
        retryAt,
        writes: [
          {
            window: { start: day("2026-11-01"), end: FIRST.end },
            bases: [CloudCostBasis.Amortized, CloudCostBasis.Net],
          },
        ],
      },
    ]);
    expect(read.complete).toBe(false);
    expect(read.records).toHaveLength(20 * 1200);
    expect(read.warnings).toEqual([
      `Azure Cost Management limits how fast a tenant's costs are read: 1 subscription's costs are read from ${retryAt}, at the first read after it. Its costs are read a few days at a time, each read carrying on where the last stopped: 12% read so far.`,
    ]);
    expect(read.progress).toEqual({
      azureCostReads: {
        [SUB]: {
          start: FIRST.start.toISOString(),
          end: FIRST.end.toISOString(),
          amortizedFrom: day("2026-11-01").toISOString(),
          actualFrom: FIRST.end.toISOString(),
        },
      },
      azureCostQueryDays: { [SUB]: 31 },
      azureActualCostsReadAt: {},
    });
    // The lane keeps it once the costs are written.
    expect(state.azureCostReads).toBeUndefined();
  });

  test("carried on from where the last read stopped, and read to the end: the days this read brought, part by part, and its actual cost read now", async () => {
    const clock: FakeClock = new FakeClock(START);
    const tenant: FakeAzureCostManagement = new FakeAzureCostManagement({
      clock,
      resourcesPerSubscription: 1200,
    });
    const state: CloudConnectionPullState = {
      azureCostReads: {
        [SUB]: progress({
          amortizedFrom: day("2026-10-01").toISOString(),
          actualFrom: day("2026-10-01").toISOString(),
        }),
      },
      azureCostQueryDays: { [SUB]: 31 },
    };

    const read: CloudCostsResult = await connector.readCosts(
      SETTINGS,
      optionsOf({ api: tenant.api, clock, state, budgetMs: 600_000 }),
    );

    expect(queriesAsked(tenant)).toEqual([
      "amortized 2026-09-01..2026-09-30",
      "actual 2026-09-01..2026-09-30",
    ]);
    expect(read.accounts).toEqual([
      {
        accountId: SUB,
        state: CloudCostState.Reading,
        writes: [{ window: { start: FIRST.start, end: day("2026-10-01") } }],
      },
    ]);
    expect(read.complete).toBe(true);
    expect(read.warnings).toEqual([]);
    expect(read.progress).toEqual({
      azureCostReads: {},
      azureCostQueryDays: { [SUB]: 31 },
      azureActualCostsReadAt: { [SUB]: START.toISOString() },
    });
  });

  test("a read in progress whose days ended too long ago is begun afresh, over a first read's days", async () => {
    const clock: FakeClock = new FakeClock(START);
    const tenant: FakeAzureCostManagement = new FakeAzureCostManagement({
      clock,
    });
    const state: CloudConnectionPullState = {
      azureCostReads: {
        [SUB]: {
          start: day("2026-08-01").toISOString(),
          end: day("2026-10-21").toISOString(),
          amortizedFrom: day("2026-09-01").toISOString(),
        },
      },
    };

    const read: CloudCostsResult = await connector.readCosts(
      SETTINGS,
      optionsOf({ api: tenant.api, clock, state }),
    );

    expect(queriesAsked(tenant)).toEqual([
      "amortized 2026-09-01..2026-11-20",
      "actual 2026-09-01..2026-11-20",
    ]);
    expect(read.accounts).toEqual([
      { accountId: SUB, state: CloudCostState.Reading, window: FIRST },
    ]);
    expect(read.progress?.azureCostReads).toEqual({});
  });

  test("refused part way: why, with what it read in full written and kept to carry on from", async () => {
    const clock: FakeClock = new FakeClock(START);
    const api: FakeProviderApi = createFakeProviderApi([
      {
        host: "login.microsoftonline.com",
        path: `/${FAKE_TENANT}/oauth2/v2.0/token`,
        method: "POST",
        respond: (): FakeResponse => {
          return json({ access_token: "azure-token", expires_in: 3599 });
        },
      },
      {
        host: "management.azure.com",
        path: /^\/subscriptions\/[^/]+\/providers\/Microsoft\.CostManagement\/query$/,
        respond: (request: DataSourceHttpRequest): FakeResponse => {
          const body: JSONObject = JSON.parse(
            String(request.body),
          ) as JSONObject;

          if (body["type"] === "ActualCost") {
            return {
              status: 403,
              body: {
                error: {
                  code: "AuthorizationFailed",
                  message:
                    "The client does not have authorization to perform action.",
                },
              },
            };
          }

          return json({
            properties: {
              columns: [
                { name: "Cost" },
                { name: "UsageDate" },
                { name: "ResourceId" },
                { name: "ServiceName" },
                { name: "Currency" },
              ],
              rows: [],
            },
          });
        },
      },
    ]);
    const state: CloudConnectionPullState = {};

    const read: CloudCostsResult = await connector.readCosts(
      SETTINGS,
      optionsOf({ api, clock, state }),
    );

    expect(read.accounts).toEqual([
      {
        accountId: SUB,
        state: CloudCostState.NotAllowed,
        message: expect.stringContaining("Cost Management Reader"),
        writes: [
          {
            window: FIRST,
            bases: [CloudCostBasis.Amortized, CloudCostBasis.Net],
          },
        ],
      },
    ]);
    expect(read.complete).toBe(false);
    expect(read.progress?.azureCostReads).toEqual({
      [SUB]: {
        start: FIRST.start.toISOString(),
        end: FIRST.end.toISOString(),
        amortizedFrom: FIRST.start.toISOString(),
        actualFrom: FIRST.end.toISOString(),
      },
    });
  });

  test("of the subscriptions as little read, one read in parts goes after those a read takes whole", async () => {
    const other: string = "aaaaaaaa-bbbb-4ccc-8ddd-000000000002";
    const clock: FakeClock = new FakeClock(START);
    const tenant: FakeAzureCostManagement = new FakeAzureCostManagement({
      clock,
    });
    const state: CloudConnectionPullState = {
      accounts: [SUB, other],
      azureCostReads: { [SUB]: progress() },
    };

    await connector.readCosts(
      SETTINGS,
      optionsOf({ api: tenant.api, clock, state }),
    );

    expect(
      tenant.queries
        .filter((query: FakeCostQuery): boolean => {
          return query.offset === 0;
        })
        .map((query: FakeCostQuery): string => {
          return query.subscriptionId;
        }),
    ).toEqual([other, other, SUB, SUB]);
  });
});
