import { describe, expect, test } from "@jest/globals";
import {
  CLOUD_BUDGET_DEFAULT_THRESHOLDS,
  CLOUD_COST_DEFAULT_CURRENCY,
  CLOUD_COST_SUMMARY_TOP_SERVICES,
  CLOUD_SAVING_KIND_LABELS,
  CloudAccountCostSummary,
  CloudAccountSavingsSummary,
  CloudCostState,
  CloudCostTotals,
  CloudSavingKind,
  CloudSavingsTotals,
  addUtcDays,
  addUtcMonths,
  daysInUtcMonth,
  fromCloudCostDay,
  getCloudAccountCostSummaryInBasis,
  getCloudAccountCostSummaryInCurrency,
  getCloudCostChangePercent,
  getCloudCostResourceKey,
  getCloudCostTotalsCurrency,
  getCloudCostWindow,
  getMostCommonCloudCurrency,
  getPassedCloudBudgetThresholds,
  isCloudAccountCostSummaryConverted,
  isCloudBudgetThresholdsText,
  isCloudSavingKind,
  projectCloudMonthCost,
  readCloudAccountCostSummary,
  readCloudAccountSavingsSummary,
  readCloudBudgetThresholds,
  roundCost,
  splitCloudBudgetThresholds,
  startOfUtcDay,
  startOfUtcMonth,
  summarizeCloudAccountCosts,
  summarizeCloudAccountSavings,
  toCloudBudgetMonth,
  toCloudCostDay,
  totalCloudCosts,
  totalCloudCostsInBasis,
  totalCloudSavings,
} from "../../../Types/Cloud/CloudCost";
import { CloudCostBasis } from "../../../Types/Cloud/CloudCostBasis";
import { FastestRun, fastestRun } from "../../Helpers/FastestRun";

/*
 * What a cloud account costs and how to spend less, as the server keeps it
 * and the Dashboard reads it: UTC days, the window a read covers, the
 * month's projection at the last week's pace, an account's summaries and
 * several accounts' as one, and a budget's thresholds.
 */

const NOW: Date = new Date("2026-11-20T15:30:00.000Z");

// Each day's total from "2026-11-01" -> amount pairs.
function days(entries: Array<[string, number]>): Map<string, number> {
  return new Map(entries);
}

// Every day from `start` for `count` days, at `amount` each.
function evenDays(
  start: string,
  count: number,
  amount: number,
): Map<string, number> {
  const totals: Map<string, number> = new Map();
  for (let index: number = 0; index < count; index++) {
    totals.set(
      toCloudCostDay(addUtcDays(fromCloudCostDay(start), index)),
      amount,
    );
  }
  return totals;
}

function costSummary(
  overrides: Partial<CloudAccountCostSummary>,
): CloudAccountCostSummary {
  return {
    state: CloudCostState.Reading,
    currency: "USD",
    monthToDate: 0,
    lastMonth: 0,
    monthFullDays: 0,
    lastMonthToDate: 0,
    projectedMonth: 0,
    last30Days: 0,
    topServices: [],
    readAt: NOW.toISOString(),
    ...overrides,
  };
}

function savingsSummary(
  overrides: Partial<CloudAccountSavingsSummary>,
): CloudAccountSavingsSummary {
  return {
    state: CloudCostState.Reading,
    count: 0,
    monthlySavings: 0,
    byKind: {},
    currency: "USD",
    readAt: NOW.toISOString(),
    ...overrides,
  };
}

describe("UTC days", () => {
  test("a day is its UTC date, and back to its start", () => {
    expect(toCloudCostDay(new Date("2026-11-02T23:59:59.000Z"))).toBe(
      "2026-11-02",
    );
    expect(fromCloudCostDay("2026-11-02").toISOString()).toBe(
      "2026-11-02T00:00:00.000Z",
    );
    expect(startOfUtcDay(NOW).toISOString()).toBe("2026-11-20T00:00:00.000Z");
  });

  test("months start on the first, and move across a year's end", () => {
    expect(startOfUtcMonth(NOW).toISOString()).toBe("2026-11-01T00:00:00.000Z");
    expect(addUtcMonths(startOfUtcMonth(NOW), 2).toISOString()).toBe(
      "2027-01-01T00:00:00.000Z",
    );
    expect(
      addUtcMonths(new Date("2026-01-15T00:00:00.000Z"), -1).toISOString(),
    ).toBe("2025-12-01T00:00:00.000Z");
  });

  test("a month's length, February of a leap year included", () => {
    expect(daysInUtcMonth(new Date("2026-11-20T00:00:00.000Z"))).toBe(30);
    expect(daysInUtcMonth(new Date("2028-02-10T00:00:00.000Z"))).toBe(29);
    expect(daysInUtcMonth(new Date("2027-02-10T00:00:00.000Z"))).toBe(28);
  });
});

describe("what a read of costs covers", () => {
  test("a first read goes back to the start of the month before last, through today", () => {
    const window: { start: Date; end: Date } = getCloudCostWindow({
      now: NOW,
      isFirstRead: true,
    });

    expect(window.start.toISOString()).toBe("2026-09-01T00:00:00.000Z");
    expect(window.end.toISOString()).toBe("2026-11-21T00:00:00.000Z");
  });

  test("later reads cover the last week, which a cloud still corrects", () => {
    const window: { start: Date; end: Date } = getCloudCostWindow({
      now: NOW,
      isFirstRead: false,
    });

    expect(window.start.toISOString()).toBe("2026-11-13T00:00:00.000Z");
    expect(window.end.toISOString()).toBe("2026-11-21T00:00:00.000Z");
  });

  test("in a month's first days, the whole of last month, still being finalised", () => {
    const window: { start: Date; end: Date } = getCloudCostWindow({
      now: new Date("2026-11-03T08:00:00.000Z"),
      isFirstRead: false,
    });

    expect(window.start.toISOString()).toBe("2026-10-01T00:00:00.000Z");
  });
});

describe("the month at the last week's pace", () => {
  test("the days left cost the average of the seven full days before the newest", () => {
    // Nov 1-19 at $100, and the newest day (the 20th), reported in part, at $30.
    const totals: Map<string, number> = evenDays("2026-11-01", 19, 100);
    totals.set("2026-11-20", 30);

    const projection: {
      monthToDate: number;
      projectedMonth: number;
      latestDay?: string;
    } = projectCloudMonthCost({ dailyTotals: totals, now: NOW });

    expect(projection.monthToDate).toBe(19 * 100 + 30);
    expect(projection.latestDay).toBe("2026-11-20");
    // Ten days left after the 20th, at $100 a day.
    expect(projection.projectedMonth).toBe(1930 + 10 * 100);
  });

  test("a quiet weekend counts once: the pace is the week's average", () => {
    const totals: Map<string, number> = days([
      ["2026-11-12", 100],
      ["2026-11-13", 100],
      ["2026-11-14", 30],
      ["2026-11-15", 30],
      ["2026-11-16", 100],
      ["2026-11-17", 100],
      ["2026-11-18", 100],
      ["2026-11-19", 80],
    ]);

    /*
     * $640 so far, the 19th the newest day; the pace is the 12th to the
     * 18th, $560 over 7 days = $80 a day, for the 11 days after the 19th.
     */
    expect(
      projectCloudMonthCost({ dailyTotals: totals, now: NOW }).projectedMonth,
    ).toBeCloseTo(640 + 11 * 80, 6);
  });

  test("with less than a week read, the days there are set the pace", () => {
    const totals: Map<string, number> = days([
      ["2026-11-18", 50],
      ["2026-11-19", 70],
    ]);

    // The pace is the 18th alone: $50 a day for the 11 days after the 19th.
    expect(
      projectCloudMonthCost({ dailyTotals: totals, now: NOW }).projectedMonth,
    ).toBe(120 + 11 * 50);
  });

  test("nothing read is nothing projected", () => {
    expect(projectCloudMonthCost({ dailyTotals: new Map(), now: NOW })).toEqual(
      { monthToDate: 0, projectedMonth: 0 },
    );
  });

  test("costs of an earlier month never count toward this one", () => {
    const totals: Map<string, number> = days([
      ["2026-10-31", 500],
      ["2026-11-01", 10],
    ]);

    expect(
      projectCloudMonthCost({ dailyTotals: totals, now: NOW }).monthToDate,
    ).toBe(10);
  });
});

describe("an account's cost summary", () => {
  test("says this month, last month in full and by now, the last 30 days and the top services", () => {
    const totals: Map<string, number> = new Map([
      ...evenDays("2026-10-01", 31, 10),
      ...evenDays("2026-11-01", 20, 20),
    ]);
    const services: Map<string, number> = new Map([
      ["Amazon EC2", 250],
      ["Amazon RDS", 100],
      ["AWS Lambda", 0],
      ["Amazon S3", 30],
      ["Amazon CloudFront", 10],
      ["Amazon SQS", 5],
      ["Amazon SNS", 3],
    ]);

    const summary: CloudAccountCostSummary = summarizeCloudAccountCosts({
      dailyTotals: totals,
      monthServices: services,
      currency: "USD",
      now: NOW,
    });

    expect(summary.state).toBe(CloudCostState.Reading);
    expect(summary.monthToDate).toBe(400);
    expect(summary.lastMonth).toBe(310);
    /*
     * Compared over the full days: November 1 to 19 - the 20th, the newest
     * day read, is reported late and in part - against October 1 to 19.
     */
    expect(summary.monthFullDays).toBe(19 * 20);
    expect(summary.lastMonthToDate).toBe(19 * 10);
    // October 22 to November 20.
    expect(summary.last30Days).toBe(10 * 10 + 20 * 20);
    expect(summary.topServices).toHaveLength(CLOUD_COST_SUMMARY_TOP_SERVICES);
    expect(summary.topServices[0]).toEqual({
      service: "Amazon EC2",
      amount: 250,
    });
    // A service that cost nothing is not a top service.
    expect(
      summary.topServices.map((entry: { service: string }): string => {
        return entry.service;
      }),
    ).not.toContain("AWS Lambda");
    expect(summary.latestDay).toBe("2026-11-20");
    expect(summary.readAt).toBe(NOW.toISOString());
  });

  /*
   * A cloud reports its newest day late and in part. Compared with last
   * month's same day in full, every morning would read as a fall - on the
   * month's first day, "70% less than last month by now" - so the month is
   * compared over its full days only.
   */
  test("compares the month with last month over its full days, never the newest, half-reported one", () => {
    const totals: Map<string, number> = new Map([
      ...evenDays("2026-10-01", 31, 100),
      // Two full days, and the newest read in part.
      ["2026-11-01", 100],
      ["2026-11-02", 100],
      ["2026-11-03", 30],
    ]);
    const summary: CloudAccountCostSummary = summarizeCloudAccountCosts({
      dailyTotals: totals,
      monthServices: new Map(),
      currency: "USD",
      now: new Date("2026-11-03T09:00:00.000Z"),
    });

    // The month so far is everything read, the newest day too.
    expect(summary.monthToDate).toBe(230);
    // The same two days of each month: no fall where there is none.
    expect(summary.monthFullDays).toBe(200);
    expect(summary.lastMonthToDate).toBe(200);
  });

  test("on the month's first day there is nothing full to compare yet", () => {
    const summary: CloudAccountCostSummary = summarizeCloudAccountCosts({
      dailyTotals: new Map([
        ...evenDays("2026-10-01", 31, 100),
        ["2026-11-01", 25],
      ]),
      monthServices: new Map(),
      currency: "USD",
      now: new Date("2026-11-01T08:00:00.000Z"),
    });

    expect(summary.monthToDate).toBe(25);
    expect(summary.monthFullDays).toBe(0);
    expect(summary.lastMonthToDate).toBe(0);
  });

  test("a newest day read that is not this month's leaves nothing to compare", () => {
    // Early on the 2nd, the cloud has reported nothing of November yet.
    const summary: CloudAccountCostSummary = summarizeCloudAccountCosts({
      dailyTotals: evenDays("2026-10-01", 31, 100),
      monthServices: new Map(),
      currency: "USD",
      now: new Date("2026-11-02T03:00:00.000Z"),
    });

    expect(summary.monthToDate).toBe(0);
    expect(summary.monthFullDays).toBe(0);
    expect(summary.lastMonthToDate).toBe(0);
    expect(summary.lastMonth).toBe(3100);
  });

  test("never compares more days than last month had", () => {
    // March 31: thirty full days of March, against all of February's 28.
    const summary: CloudAccountCostSummary = summarizeCloudAccountCosts({
      dailyTotals: new Map([
        ...evenDays("2027-02-01", 28, 10),
        ...evenDays("2027-03-01", 31, 20),
      ]),
      monthServices: new Map(),
      currency: "USD",
      now: new Date("2027-03-31T18:00:00.000Z"),
    });

    expect(summary.monthFullDays).toBe(28 * 20);
    expect(summary.lastMonthToDate).toBe(28 * 10);
    expect(summary.lastMonth).toBe(28 * 10);
  });

  test("a cloud naming no currency is in dollars", () => {
    expect(
      summarizeCloudAccountCosts({
        dailyTotals: new Map(),
        monthServices: new Map(),
        currency: "",
        now: NOW,
      }).currency,
    ).toBe(CLOUD_COST_DEFAULT_CURRENCY);
  });

  test("is read back from what was stored, and nothing else", () => {
    expect(readCloudAccountCostSummary(null)).toBeNull();
    expect(readCloudAccountCostSummary("text")).toBeNull();
    expect(readCloudAccountCostSummary([])).toBeNull();
    expect(readCloudAccountCostSummary({ state: "unknown" })).toBeNull();

    const read: CloudAccountCostSummary | null = readCloudAccountCostSummary({
      state: "not-set-up",
      message: "Cost Explorer is not turned on.",
      monthToDate: "12.5",
      lastMonth: "x",
      topServices: [
        { service: "Amazon EC2", amount: "7" },
        { amount: 3 },
        "nonsense",
      ],
    });

    expect(read).toEqual({
      state: CloudCostState.NotSetUp,
      message: "Cost Explorer is not turned on.",
      currency: "USD",
      monthToDate: 12.5,
      lastMonth: 0,
      // Not stored: nothing to compare.
      monthFullDays: 0,
      lastMonthToDate: 0,
      projectedMonth: 0,
      last30Days: 0,
      topServices: [{ service: "Amazon EC2", amount: 7 }],
      latestDay: undefined,
      readAt: "",
    });
  });
});

describe("a resource's cost key", () => {
  test("an Azure id in lower case, as Cost Management writes it; any other as written", () => {
    expect(
      getCloudCostResourceKey(
        "azure",
        " /subscriptions/ABC/resourceGroups/RG/providers/Microsoft.Compute/virtualMachines/Web-1 ",
      ),
    ).toBe(
      "/subscriptions/abc/resourcegroups/rg/providers/microsoft.compute/virtualmachines/web-1",
    );
    expect(
      getCloudCostResourceKey(
        "gcp",
        "//compute.googleapis.com/projects/P/instances/1",
      ),
    ).toBe("//compute.googleapis.com/projects/P/instances/1");
  });
});

describe("rounding and change", () => {
  test("a cost to the hundredth of a cent; what is not a number is nothing", () => {
    expect(roundCost(1.234567)).toBe(1.2346);
    expect(roundCost(Number.NaN)).toBe(0);
    expect(roundCost(Number.POSITIVE_INFINITY)).toBe(0);
  });

  test("this month against last month by now, or nothing to compare with", () => {
    expect(getCloudCostChangePercent({ current: 120, previous: 100 })).toBe(20);
    expect(getCloudCostChangePercent({ current: 50, previous: 100 })).toBe(-50);
    expect(getCloudCostChangePercent({ current: 50, previous: 0 })).toBeNull();
  });

  test("the currency most figures are in; the first of a tie; dollars with none", () => {
    expect(
      getMostCommonCloudCurrency(
        new Map([
          ["EUR", 2],
          ["USD", 1],
        ]),
      ),
    ).toBe("EUR");
    expect(
      getMostCommonCloudCurrency(
        new Map([
          ["USD", 1],
          ["EUR", 1],
        ]),
      ),
    ).toBe("EUR");
    expect(getMostCommonCloudCurrency(new Map())).toBe("USD");
  });
});

describe("several accounts' costs as one", () => {
  test("in the currency most accounts are billed in, the others counted apart", () => {
    const totals: CloudCostTotals = totalCloudCosts([
      costSummary({ monthToDate: 100, lastMonth: 300, projectedMonth: 150 }),
      costSummary({ monthToDate: 50, lastMonth: 60, projectedMonth: 75 }),
      costSummary({ currency: "EUR", monthToDate: 999 }),
      costSummary({ state: CloudCostState.NotAllowed }),
      costSummary({ state: CloudCostState.NotSetUp }),
      costSummary({ state: CloudCostState.Failed }),
      null,
    ]);

    expect(totals.currency).toBe("USD");
    expect(totals.monthToDate).toBe(150);
    expect(totals.lastMonth).toBe(360);
    expect(totals.projectedMonth).toBe(225);
    expect(totals.accountsRead).toBe(2);
    expect(totals.accountsInOtherCurrencies).toBe(1);
    expect(totals.accountsNotAllowed).toBe(1);
    expect(totals.accountsNotSetUp).toBe(1);
    expect(totals.accountsFailed).toBe(1);
  });

  test("no account read is nothing, in dollars", () => {
    const totals: CloudCostTotals = totalCloudCosts([null]);

    expect(totals.accountsRead).toBe(0);
    expect(totals.monthToDate).toBe(0);
    expect(totals.currency).toBe("USD");
  });
});

/*
 * An account billed in another currency, counted in US dollars as its
 * cloud converted it (#12585): its summary keeps those dollars beside its
 * own figures (inUsd), and figures over several accounts are in the
 * currency that counts the most of them.
 */
describe("several accounts' costs as one, across currencies (#12585)", () => {
  // An Azure subscription billed in euros, its costs converted by Microsoft.
  function converted(
    overrides: Partial<CloudAccountCostSummary> = {},
  ): CloudAccountCostSummary {
    return costSummary({
      currency: "EUR",
      monthToDate: 92,
      lastMonth: 460,
      monthFullDays: 80,
      lastMonthToDate: 70,
      projectedMonth: 140,
      last30Days: 150,
      topServices: [{ service: "Virtual Machines", amount: 92 }],
      inUsd: {
        monthToDate: 100,
        lastMonth: 530,
        monthFullDays: 87,
        lastMonthToDate: 80,
        projectedMonth: 152,
        last30Days: 163,
        topServices: [{ service: "Virtual Machines", amount: 100 }],
        tagKeys: [{ key: "team", amount: 60 }],
        bases: {
          amortized: {
            monthToDate: 90,
            lastMonth: 500,
            monthFullDays: 78,
            lastMonthToDate: 72,
            projectedMonth: 137,
            last30Days: 147,
            topServices: [{ service: "Virtual Machines", amount: 90 }],
          },
        },
      },
      ...overrides,
    });
  }

  test("an account billed in euros beside one billed in dollars: both counted, in dollars, the euros as their cloud converted them", () => {
    const totals: CloudCostTotals = totalCloudCosts([
      costSummary({
        monthToDate: 40,
        lastMonth: 100,
        monthFullDays: 35,
        lastMonthToDate: 30,
        projectedMonth: 60,
        last30Days: 70,
      }),
      converted(),
    ]);

    expect(totals.currency).toBe("USD");
    expect(totals.accountsRead).toBe(2);
    expect(totals.accountsInOtherCurrencies).toBe(0);
    expect(totals.accountsConverted).toBe(1);
    expect(totals.monthToDate).toBe(140);
    expect(totals.lastMonth).toBe(630);
    expect(totals.monthFullDays).toBe(122);
    expect(totals.lastMonthToDate).toBe(110);
    expect(totals.projectedMonth).toBe(212);
    expect(totals.last30Days).toBe(233);
    // Savings and commitments, which no cloud converts, stay in what most are billed in.
    expect(totals.billedCurrency).toBe("EUR");
  });

  test("an account billed in another currency whose cloud gave no dollars is left out, as before", () => {
    const totals: CloudCostTotals = totalCloudCosts([
      costSummary({ monthToDate: 40 }),
      costSummary({ monthToDate: 2 }),
      converted(),
      converted({ currency: "GBP", monthToDate: 999, inUsd: undefined }),
    ]);

    expect(totals.currency).toBe("USD");
    expect(totals.monthToDate).toBe(142);
    expect(totals.accountsRead).toBe(3);
    expect(totals.accountsConverted).toBe(1);
    expect(totals.accountsInOtherCurrencies).toBe(1);
    expect(totals.billedCurrency).toBe("USD");
  });

  test("accounts all billed in one currency are added up in it, as their invoices are: nothing converted", () => {
    const totals: CloudCostTotals = totalCloudCosts([
      converted(),
      converted({ monthToDate: 8 }),
    ]);

    expect(totals.currency).toBe("EUR");
    expect(totals.monthToDate).toBe(100);
    expect(totals.accountsConverted).toBe(0);
    expect(totals.accountsInOtherCurrencies).toBe(0);
  });

  test("the currency is the one that counts the most accounts read; of two as many, the one more are billed in; then the first", () => {
    // One account, in euros and converted: its own currency.
    expect(getCloudCostTotalsCurrency([converted()])).toBe("EUR");
    // Billed in euros and pounds, both converted: dollars count both.
    expect(
      getCloudCostTotalsCurrency([
        converted(),
        converted({ currency: "GBP" }),
      ]),
    ).toBe("USD");
    // Two in euros not converted outnumber one in dollars, as before.
    expect(
      getCloudCostTotalsCurrency([
        costSummary({}),
        converted({ inUsd: undefined }),
        converted({ inUsd: undefined }),
      ]),
    ).toBe("EUR");
    // As many either way: euros, which more are billed in, so nothing is converted.
    expect(
      getCloudCostTotalsCurrency([
        costSummary({}),
        converted(),
        converted({ inUsd: undefined }),
      ]),
    ).toBe("EUR");
    // Euros and pounds, neither converted: the first.
    expect(
      getCloudCostTotalsCurrency([
        converted({ inUsd: undefined }),
        converted({ currency: "GBP", inUsd: undefined }),
      ]),
    ).toBe("EUR");
    // Only accounts read count; a currency in any case is the same one.
    expect(
      getCloudCostTotalsCurrency([
        costSummary({ currency: "usd" }),
        converted({ state: CloudCostState.Failed }),
        converted({ state: CloudCostState.Queued }),
        null,
      ]),
    ).toBe("USD");
    expect(getCloudCostTotalsCurrency([])).toBe("USD");
  });

  test("on a basis, each account's dollars on that basis", () => {
    const totals: CloudCostTotals = totalCloudCostsInBasis(
      [
        costSummary({
          monthToDate: 40,
          bases: {
            amortized: {
              monthToDate: 35,
              lastMonth: 0,
              monthFullDays: 0,
              lastMonthToDate: 0,
              projectedMonth: 0,
              last30Days: 0,
              topServices: [],
            },
          },
        }),
        converted({
          bases: {
            amortized: {
              monthToDate: 83,
              lastMonth: 0,
              monthFullDays: 0,
              lastMonthToDate: 0,
              projectedMonth: 0,
              last30Days: 0,
              topServices: [],
            },
          },
        }),
      ],
      CloudCostBasis.Amortized,
    );

    expect(totals.currency).toBe("USD");
    expect(totals.monthToDate).toBe(35 + 90);
    expect(totals.accountsConverted).toBe(1);
  });

  test("a basis its cloud gave no dollars for leaves the account out on it", () => {
    const totals: CloudCostTotals = totalCloudCostsInBasis(
      [
        costSummary({ monthToDate: 40 }),
        costSummary({ monthToDate: 2 }),
        converted({
          bases: {
            net: {
              monthToDate: 80,
              lastMonth: 0,
              monthFullDays: 0,
              lastMonthToDate: 0,
              projectedMonth: 0,
              last30Days: 0,
              topServices: [],
            },
          },
        }),
      ],
      CloudCostBasis.Net,
    );

    expect(totals.currency).toBe("USD");
    expect(totals.monthToDate).toBe(42);
    expect(totals.accountsInOtherCurrencies).toBe(1);
  });
});

describe("an account's figures in a currency (#12585)", () => {
  const eur: CloudAccountCostSummary = costSummary({
    currency: "EUR",
    monthToDate: 92,
    lastMonth: 460,
    topServices: [{ service: "Virtual Machines", amount: 92 }],
    tagKeys: [{ key: "team", amount: 55 }],
    latestDay: "2026-11-19",
    inUsd: {
      monthToDate: 100,
      lastMonth: 530,
      monthFullDays: 87,
      lastMonthToDate: 80,
      projectedMonth: 152,
      last30Days: 163,
      topServices: [{ service: "Virtual Machines", amount: 100 }],
      tagKeys: [{ key: "team", amount: 60 }],
    },
  });

  test("its own in the currency it is billed in, whatever the case", () => {
    expect(getCloudAccountCostSummaryInCurrency(eur, "eur")).toBe(eur);
    expect(isCloudAccountCostSummaryConverted(eur, "EUR")).toBe(false);
  });

  test("in US dollars, the dollars its cloud converted them to, said to be dollars", () => {
    const inUsd: CloudAccountCostSummary | null =
      getCloudAccountCostSummaryInCurrency(eur, "USD");

    expect(inUsd).toMatchObject({
      state: CloudCostState.Reading,
      currency: "USD",
      monthToDate: 100,
      lastMonth: 530,
      projectedMonth: 152,
      topServices: [{ service: "Virtual Machines", amount: 100 }],
      tagKeys: [{ key: "team", amount: 60 }],
      latestDay: "2026-11-19",
      readAt: NOW.toISOString(),
    });
    expect(inUsd!.inUsd).toBeUndefined();
    expect(isCloudAccountCostSummaryConverted(eur, "usd")).toBe(true);
  });

  test("in any other currency, or in dollars without its cloud's: none - never converted by OneUptime", () => {
    expect(getCloudAccountCostSummaryInCurrency(eur, "GBP")).toBeNull();
    expect(
      getCloudAccountCostSummaryInCurrency(
        { ...eur, inUsd: undefined },
        "USD",
      ),
    ).toBeNull();
    // An account billed in dollars has no euros.
    expect(
      getCloudAccountCostSummaryInCurrency(costSummary({}), "EUR"),
    ).toBeNull();
    expect(isCloudAccountCostSummaryConverted(eur, "GBP")).toBe(false);
  });

  test("on a basis, its dollars on that basis - none where they were not kept on it", () => {
    const withBases: CloudAccountCostSummary = {
      ...eur,
      bases: {
        amortized: {
          monthToDate: 83,
          lastMonth: 0,
          monthFullDays: 0,
          lastMonthToDate: 0,
          projectedMonth: 0,
          last30Days: 0,
          topServices: [],
        },
      },
      inUsd: {
        ...eur.inUsd!,
        bases: {
          amortized: {
            monthToDate: 90,
            lastMonth: 0,
            monthFullDays: 0,
            lastMonthToDate: 0,
            projectedMonth: 0,
            last30Days: 0,
            topServices: [],
          },
        },
      },
    };
    const amortized: CloudAccountCostSummary = getCloudAccountCostSummaryInBasis(
      withBases,
      CloudCostBasis.Amortized,
    );

    expect(amortized.monthToDate).toBe(83);
    expect(
      getCloudAccountCostSummaryInCurrency(amortized, "USD")!.monthToDate,
    ).toBe(90);
    // Its dollars' tags stay the billed ones, as its own do.
    expect(
      getCloudAccountCostSummaryInCurrency(amortized, "USD")!.tagKeys,
    ).toEqual([{ key: "team", amount: 60 }]);
    // Net has a figure of its own here, and no dollars for it.
    expect(
      getCloudAccountCostSummaryInCurrency(
        getCloudAccountCostSummaryInBasis(
          {
            ...withBases,
            bases: { ...withBases.bases, net: withBases.bases!.amortized },
          },
          CloudCostBasis.Net,
        ),
        "USD",
      ),
    ).toBeNull();
  });

  test("its dollars are read back from what was stored, and nothing else", () => {
    const read: CloudAccountCostSummary | null = readCloudAccountCostSummary(
      JSON.parse(JSON.stringify(eur)),
    );

    expect(read!.inUsd).toEqual(eur.inUsd);
    expect(
      readCloudAccountCostSummary({ ...eur, inUsd: "100" })!.inUsd,
    ).toBeUndefined();
    expect(
      readCloudAccountCostSummary({ ...eur, inUsd: [100] })!.inUsd,
    ).toBeUndefined();
    expect(
      readCloudAccountCostSummary({ ...eur, inUsd: undefined })!.inUsd,
    ).toBeUndefined();
  });
});

describe("an account's ways to spend less", () => {
  test("how many, what they save a month, and by what they ask", () => {
    const summary: CloudAccountSavingsSummary = summarizeCloudAccountSavings({
      savings: [
        {
          monthlySavings: 120.5,
          currency: "USD",
          kind: CloudSavingKind.Rightsize,
        },
        {
          monthlySavings: 30,
          currency: "usd",
          kind: CloudSavingKind.Rightsize,
        },
        { monthlySavings: 45, currency: "USD", kind: CloudSavingKind.Idle },
        // A kind no one knows is Other; a negative saving saves nothing.
        {
          monthlySavings: -5,
          currency: "USD",
          kind: "nonsense" as CloudSavingKind,
        },
        // Another currency is counted, but not added to the dollars.
        {
          monthlySavings: 999,
          currency: "EUR",
          kind: CloudSavingKind.Commitment,
        },
      ],
      now: NOW,
    });

    expect(summary.state).toBe(CloudCostState.Reading);
    expect(summary.count).toBe(5);
    expect(summary.currency).toBe("USD");
    expect(summary.monthlySavings).toBe(195.5);
    expect(summary.byKind[CloudSavingKind.Rightsize]).toEqual({
      count: 2,
      monthlySavings: 150.5,
    });
    expect(summary.byKind[CloudSavingKind.Idle]).toEqual({
      count: 1,
      monthlySavings: 45,
    });
    expect(summary.byKind[CloudSavingKind.Other]).toEqual({
      count: 1,
      monthlySavings: 0,
    });
    expect(summary.byKind[CloudSavingKind.Commitment]).toEqual({
      count: 1,
      monthlySavings: 0,
    });
  });

  test("none is nothing to save, in dollars", () => {
    expect(summarizeCloudAccountSavings({ savings: [], now: NOW })).toEqual({
      state: CloudCostState.Reading,
      count: 0,
      monthlySavings: 0,
      byKind: {},
      currency: "USD",
      readAt: NOW.toISOString(),
    });
  });

  test("is read back from what was stored, and nothing else", () => {
    expect(readCloudAccountSavingsSummary(undefined)).toBeNull();
    expect(readCloudAccountSavingsSummary({ state: "nope" })).toBeNull();

    expect(
      readCloudAccountSavingsSummary({
        state: "not-set-up",
        message: "Opt in to Cost Optimization Hub.",
        count: "3.6",
        monthlySavings: -10,
        byKind: {
          rightsize: { count: 2, monthlySavings: "40" },
          unknown: { count: 1, monthlySavings: 5 },
          idle: "nonsense",
        },
      }),
    ).toEqual({
      state: CloudCostState.NotSetUp,
      message: "Opt in to Cost Optimization Hub.",
      count: 4,
      monthlySavings: 0,
      byKind: { rightsize: { count: 2, monthlySavings: 40 } },
      currency: "USD",
      readAt: "",
    });
  });

  test("every kind has a label, and only those kinds are kinds", () => {
    for (const kind of Object.values(CloudSavingKind)) {
      expect(CLOUD_SAVING_KIND_LABELS[kind]).toBeTruthy();
      expect(isCloudSavingKind(kind)).toBe(true);
    }
    expect(isCloudSavingKind("downsize")).toBe(false);
  });
});

describe("several accounts' savings as one", () => {
  test("in the costs' currency, by kind, with why some were not read", () => {
    const totals: CloudSavingsTotals = totalCloudSavings({
      summaries: [
        savingsSummary({
          count: 2,
          monthlySavings: 100,
          byKind: { rightsize: { count: 2, monthlySavings: 100 } },
        }),
        savingsSummary({
          count: 1,
          monthlySavings: 40,
          byKind: { rightsize: { count: 1, monthlySavings: 40 } },
        }),
        // A failed read keeps what the account had.
        savingsSummary({
          state: CloudCostState.Failed,
          count: 1,
          monthlySavings: 10,
          byKind: { idle: { count: 1, monthlySavings: 10 } },
        }),
        savingsSummary({ currency: "EUR", count: 1, monthlySavings: 999 }),
        // Nothing to save is in every currency.
        savingsSummary({ currency: "GBP" }),
        savingsSummary({ state: CloudCostState.NotSetUp }),
        savingsSummary({ state: CloudCostState.NotAllowed }),
        null,
      ],
      currency: "usd",
    });

    expect(totals.currency).toBe("USD");
    expect(totals.monthlySavings).toBe(150);
    expect(totals.count).toBe(4);
    expect(totals.accountsRead).toBe(3);
    expect(totals.accountsInOtherCurrencies).toBe(1);
    expect(totals.accountsFailed).toBe(1);
    expect(totals.accountsNotSetUp).toBe(1);
    expect(totals.accountsNotAllowed).toBe(1);
    expect(totals.byKind).toEqual({
      rightsize: { count: 3, monthlySavings: 140 },
      idle: { count: 1, monthlySavings: 10 },
    });
  });

  test("with no costs read, the currency most savings are in", () => {
    expect(
      totalCloudSavings({
        summaries: [
          savingsSummary({ currency: "EUR", count: 1, monthlySavings: 5 }),
        ],
      }).currency,
    ).toBe("EUR");
  });
});

describe("a budget's thresholds", () => {
  test("a budget's month is its year and month", () => {
    expect(toCloudBudgetMonth(NOW)).toBe("2026-11");
  });

  test("the thresholds the month's spend has passed, the highest last", () => {
    expect(
      getPassedCloudBudgetThresholds({
        spent: 850,
        amount: 1000,
        thresholds: [100, 50, 80, 80, -5, Number.NaN],
      }),
    ).toEqual([50, 80]);
    expect(
      getPassedCloudBudgetThresholds({
        spent: 1200,
        amount: 1000,
        thresholds: [80, 100],
      }),
    ).toEqual([80, 100]);
    // No amount, no threshold.
    expect(
      getPassedCloudBudgetThresholds({ spent: 1, amount: 0, thresholds: [80] }),
    ).toEqual([]);
  });

  test("read back as whole percents from 1 to 1000, the defaults when none is", () => {
    expect(readCloudBudgetThresholds("100, 80,80, 50.4")).toEqual([
      50, 80, 100,
    ]);
    expect(readCloudBudgetThresholds([120, "90"])).toEqual([90, 120]);
    expect(readCloudBudgetThresholds("0,2000,abc")).toEqual(
      CLOUD_BUDGET_DEFAULT_THRESHOLDS,
    );
    expect(readCloudBudgetThresholds(undefined)).toEqual(
      CLOUD_BUDGET_DEFAULT_THRESHOLDS,
    );
    // The defaults are a copy: changing one read leaves the next alone.
    readCloudBudgetThresholds(null).push(5);
    expect(readCloudBudgetThresholds(null)).toEqual([80, 100]);
  });

  /*
   * A budget's Alert At as people type it. "50%, 90%" used to read as no
   * percent at all - Number("50%") is not a number - and the budget alerted
   * at 80% and 100% instead, with nothing said.
   */
  test("read as people write them: percent signs, spaces and semicolons, and Persian, Arabic and full-width digits and commas", () => {
    expect(readCloudBudgetThresholds("50%, 90%")).toEqual([50, 90]);
    expect(readCloudBudgetThresholds("50 % ,90 %")).toEqual([50, 90]);
    expect(readCloudBudgetThresholds("75; 100")).toEqual([75, 100]);
    expect(readCloudBudgetThresholds("60 120")).toEqual([60, 120]);
    // Persian: its digits, its comma and its percent sign.
    expect(
      readCloudBudgetThresholds("\u06F5\u06F0\u066A\u060C \u06F9\u06F0\u066A"),
    ).toEqual([50, 90]);
    // Arabic-Indic digits and semicolon.
    expect(
      readCloudBudgetThresholds("\u0668\u0660\u061B\u0661\u0660\u0660"),
    ).toEqual([80, 100]);
    // Full-width digits, comma and percent sign, and the Japanese comma.
    expect(
      readCloudBudgetThresholds(
        "\uFF18\uFF10\uFF05\uFF0C\uFF11\uFF10\uFF10\u3001120",
      ),
    ).toEqual([80, 100, 120]);

    expect(splitCloudBudgetThresholds("50%, 90 ,,100")).toEqual([
      "50",
      "90",
      "100",
    ]);
    expect(splitCloudBudgetThresholds(" , ")).toEqual([]);
  });

  test("Alert At reads when every share in it is a percent from 1 to 1000, and there is one", () => {
    for (const written of ["80,100", "50%, 90%", "1", "1000", "75;100"]) {
      expect(isCloudBudgetThresholdsText(written)).toBe(true);
    }

    for (const written of ["", " , ", "abc", "80, ninety", "0", "1001", "-5"]) {
      expect(isCloudBudgetThresholdsText(written)).toBe(false);
    }
  });

  test("a long Alert At is read in one pass", () => {
    // Read a character at a time, with no pattern: as fast as its length.
    const long: string = "80%, ".repeat(80000);
    const read: FastestRun<boolean> = fastestRun({
      run: (): boolean => {
        return (
          readCloudBudgetThresholds(long).length === 1 &&
          isCloudBudgetThresholdsText(long)
        );
      },
      limitInMs: 2000,
    });

    expect(read.result).toBe(true);
    expect(read.inMs).toBeLessThan(2000);
  });
});
