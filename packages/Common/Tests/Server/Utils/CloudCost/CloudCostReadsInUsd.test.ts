import CloudCostGroup from "../../../../Models/DatabaseModels/CloudCostGroup";
import CloudCostView from "../../../../Models/DatabaseModels/CloudCostView";
import CloudAccountService from "../../../../Server/Services/CloudAccountService";
import CloudCostGroupService from "../../../../Server/Services/CloudCostGroupService";
import CloudCostLineItemService from "../../../../Server/Services/CloudCostLineItemService";
import CloudCostService from "../../../../Server/Services/CloudCostService";
import CloudCostSettingService from "../../../../Server/Services/CloudCostSettingService";
import CloudCostViewService from "../../../../Server/Services/CloudCostViewService";
import {
  SQL,
  Statement,
} from "../../../../Server/Utils/AnalyticsDatabase/Statement";
import CloudBudgetSpendReader, {
  CloudBudgetScopeRead,
  getCloudBudgetCurrencyFilter,
} from "../../../../Server/Utils/CloudCost/CloudBudgetSpendReader";
import CloudCostAllocation from "../../../../Server/Utils/CloudCost/CloudCostAllocation";
import CloudCostAllocationFacts from "../../../../Server/Utils/CloudCost/CloudCostAllocationFacts";
import {
  CloudCostAllocationSqlContext,
  emptyCloudCostQueryFacts,
  sourceStatement,
  spendColumnOf,
} from "../../../../Server/Utils/CloudCost/CloudCostAllocationQuery";
import CloudAccount from "../../../../Models/DatabaseModels/CloudAccount";
import { CloudBudgetScope } from "../../../../Types/Cloud/CloudBudget";
import {
  CloudAccountCostSummary,
  CloudCostState,
} from "../../../../Types/Cloud/CloudCost";
import { CloudCostSharedSplit } from "../../../../Types/Cloud/CloudCostAllocation";
import { CloudCostBasis } from "../../../../Types/Cloud/CloudCostBasis";
import {
  CloudCostRuleField,
  makeCloudCostRule,
} from "../../../../Types/Cloud/CloudCostRules";
import ObjectID from "../../../../Types/ObjectID";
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
 * THE SERVER'S READS IN US DOLLARS COUNT EVERY COST'S DOLLARS (#12585).
 *
 * A budget, a cost view and a report read in US dollars sum each cost's
 * dollars on the read's basis - its own figure when billed in them, its
 * cloud's conversion when billed in another currency, nothing where its
 * cloud gave none - so no row is left out by its currency. A read in any
 * other currency keeps to the costs billed in it, summed as billed: a
 * figure is never converted here. The project's currency, when none is
 * asked, is Costs' own: the one most accounts count in.
 *
 * ClickHouse is not here: each statement is captured, and answered with
 * no rows. The same columns are summed on a real ClickHouse in
 * CloudCostUsdClickhouseIntegration.test.ts.
 */

const PROJECT: ObjectID = new ObjectID("0192f1a0-1100-7000-8000-000000012585");
const ACCOUNT: ObjectID = new ObjectID("0192f1a0-1100-7000-8000-0000000a2585");
const VIEW: ObjectID = new ObjectID("0192f1a0-1100-7000-8000-0000000e2585");
const PAYMENTS: string = "0192f1a0-1100-7000-8000-00000000c585";
const NOW: Date = new Date("2026-11-20T12:00:00.000Z");
const START: Date = new Date("2026-11-01T00:00:00.000Z");
const LAST_DAY: Date = new Date("2026-11-19T00:00:00.000Z");

function context(
  data: { basis?: CloudCostBasis; currency?: string } = {},
): CloudCostAllocationSqlContext {
  return {
    databaseName: "oneuptime",
    tableName: "CloudCostV1",
    where: new Statement(),
    groups: [],
    facts: emptyCloudCostQueryFacts(),
    basis: data.basis,
    currency: data.currency,
  };
}

describe("the column a read sums, in its currency", () => {
  test.each([
    [CloudCostBasis.Billed, "costInUsd"],
    [CloudCostBasis.Amortized, "amortizedCostInUsd"],
    [CloudCostBasis.Net, "netCostInUsd"],
  ])(
    "in US dollars, %s sums %s: every cost's dollars",
    (basis: CloudCostBasis, column: string) => {
      expect(spendColumnOf({ basis, currency: "USD" })).toBe(column);
      expect(spendColumnOf({ basis, currency: " usd " })).toBe(column);
      expect(
        sourceStatement(context({ basis, currency: "USD" })).query,
      ).toContain(`SELECT day, ${column} AS spend,`);
    },
  );

  test.each([
    [CloudCostBasis.Billed, "cost"],
    [CloudCostBasis.Amortized, "amortizedCost"],
    [CloudCostBasis.Net, "netCost"],
  ])(
    "in any other currency, %s sums %s: the costs as billed",
    (basis: CloudCostBasis, column: string) => {
      expect(spendColumnOf({ basis, currency: "EUR" })).toBe(column);
      expect(spendColumnOf({ basis, currency: "JPY" })).toBe(column);
      expect(
        sourceStatement(context({ basis, currency: "EUR" })).query,
      ).toContain(`SELECT day, ${column} AS spend,`);
    },
  );

  test("a read that names no currency sums the billed columns, as every read did before", () => {
    expect(spendColumnOf({ basis: CloudCostBasis.Net })).toBe("netCost");
    expect(spendColumnOf({})).toBe("cost");
  });

  test("a basis that is not one reads the billed cost, in dollars too: never the caller's text", () => {
    expect(
      spendColumnOf({
        basis: "amortizedCost; DROP" as never,
        currency: "USD",
      }),
    ).toBe("costInUsd");
    expect(
      spendColumnOf({
        basis: "amortizedCost; DROP" as never,
        currency: "EUR",
      }),
    ).toBe("cost");
  });
});

describe("a read's filter by currency", () => {
  test("in US dollars, none: every cost adds its dollars, or nothing", () => {
    expect(getCloudBudgetCurrencyFilter("USD")).toEqual({});
    expect(getCloudBudgetCurrencyFilter("usd")).toEqual({});
  });

  test("in any other currency, the costs billed in it", () => {
    expect(getCloudBudgetCurrencyFilter("EUR")).toEqual({ currency: "EUR" });
    expect(getCloudBudgetCurrencyFilter("JPY")).toEqual({ currency: "JPY" });
  });
});

describe("a budget's and a cost view's reads", () => {
  let scopedWhere: SpyInstance<typeof CloudCostService.getScopedWhere>;
  let executeQuery: SpyInstance<typeof CloudCostService.executeQuery>;

  beforeEach(() => {
    scopedWhere = jest
      .spyOn(CloudCostService, "getScopedWhere")
      .mockResolvedValue(SQL` AND 1 = 1`);
    jest.spyOn(CloudCostService, "getTableReference").mockReturnValue({
      databaseName: "oneuptime",
      tableName: "CloudCostV1",
    });
    jest
      .spyOn(CloudCostAllocationFacts, "load")
      .mockResolvedValue(emptyCloudCostQueryFacts());
    jest
      .spyOn(CloudCostLineItemService, "findBy")
      .mockResolvedValue([] as never);
    executeQuery = jest
      .spyOn(CloudCostService, "executeQuery")
      .mockImplementation((async () => {
        return {
          json: async () => {
            return { data: [] };
          },
        };
      }) as never);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  // What each read asked of the rows, and the columns its statements summed.
  function asked(): {
    queries: Array<Record<string, unknown>>;
    sums: Array<string>;
  } {
    return {
      queries: scopedWhere.mock.calls.map(
        (call: Parameters<typeof CloudCostService.getScopedWhere>) => {
          return call[0].query as Record<string, unknown>;
        },
      ),
      sums: executeQuery.mock.calls
        .map((call: Parameters<typeof CloudCostService.executeQuery>) => {
          const query: string =
            typeof call[0] === "string" ? call[0] : call[0].query;
          const spend: RegExpMatchArray | null = query.match(
            /SELECT day, (\w+) AS spend,/,
          );

          return spend ? spend[1]! : "";
        })
        .filter(Boolean),
    };
  }

  function budget(
    overrides: Partial<CloudBudgetScopeRead> = {},
  ): CloudBudgetScopeRead {
    return {
      projectId: PROJECT,
      scope: CloudBudgetScope.Account,
      cloudAccountId: ACCOUNT,
      currency: "USD",
      basis: CloudCostBasis.Amortized,
      props: { isRoot: true },
      now: NOW,
      ...overrides,
    };
  }

  test("an account's budget in US dollars: every cost of the account, each its amortized dollars", async () => {
    await CloudBudgetSpendReader.readDays(budget(), START, LAST_DAY);

    const read: ReturnType<typeof asked> = asked();

    expect(read.queries).toHaveLength(1);
    expect(read.queries[0]).not.toHaveProperty("currency");
    expect(read.queries[0]!["cloudAccountId"]).toEqual(ACCOUNT);
    expect(read.sums).toEqual(["amortizedCostInUsd"]);
  });

  test("the same budget in euros: the costs billed in euros, as billed", async () => {
    await CloudBudgetSpendReader.readDays(
      budget({ currency: "EUR" }),
      START,
      LAST_DAY,
    );

    const read: ReturnType<typeof asked> = asked();

    expect(read.queries[0]!["currency"]).toBe("EUR");
    expect(read.sums).toEqual(["amortizedCost"]);
  });

  test("every account's budget, month by month and by service, in US dollars: no currency filter, the dollars summed", async () => {
    await CloudBudgetSpendReader.readMonths(
      budget({ scope: CloudBudgetScope.AllAccounts, cloudAccountId: null }),
      new Date("2026-10-01T00:00:00.000Z"),
      LAST_DAY,
    );
    await CloudBudgetSpendReader.readDaysByService(
      budget({
        scope: CloudBudgetScope.AllAccounts,
        cloudAccountId: null,
        basis: CloudCostBasis.Net,
      }),
      START,
      LAST_DAY,
    );

    const read: ReturnType<typeof asked> = asked();

    for (const query of read.queries) {
      expect(query).not.toHaveProperty("currency");
      expect(query).not.toHaveProperty("cloudAccountId");
    }

    expect(read.sums.length).toBeGreaterThan(0);
    expect(new Set(read.sums)).toEqual(
      new Set(["amortizedCostInUsd", "netCostInUsd"]),
    );
  });

  test("a cost view's read in US dollars, and in euros", async () => {
    const view: CloudCostView = new CloudCostView();
    view.id = VIEW;
    view.name = "By team";

    const group: CloudCostGroup = new CloudCostGroup();
    group.id = new ObjectID(PAYMENTS);
    group.name = "Payments";
    group.order = 1;
    group.rules = [
      makeCloudCostRule({
        field: CloudCostRuleField.Tag,
        key: "team",
        value: "payments",
      }),
    ];
    group.isShared = false;
    group.sharedSplit = CloudCostSharedSplit.Proportional;
    group.sharedPercentages = {};
    group.createdAt = new Date("2026-01-01T00:00:00Z");
    group.cloudCostViewId = VIEW;

    jest
      .spyOn(CloudCostViewService, "findOneBy")
      .mockResolvedValue(view as never);
    jest
      .spyOn(CloudCostGroupService, "findBy")
      .mockResolvedValue([group] as never);
    jest
      .spyOn(CloudCostSettingService, "getCostBasisOfProject")
      .mockResolvedValue(CloudCostBasis.Billed);

    const read: (currency: string) => Promise<ReturnType<typeof asked>> =
      async (currency: string): Promise<ReturnType<typeof asked>> => {
        scopedWhere.mockClear();
        executeQuery.mockClear();

        await CloudCostAllocation.read({
          projectId: PROJECT,
          viewId: VIEW,
          startDate: START,
          endDate: LAST_DAY,
          currency,
          props: { isRoot: true },
          now: NOW,
        });

        return asked();
      };

    const inUsd: ReturnType<typeof asked> = await read("USD");

    expect(inUsd.queries.length).toBeGreaterThan(0);

    for (const query of inUsd.queries) {
      expect(query).not.toHaveProperty("currency");
    }

    expect(inUsd.sums.length).toBeGreaterThan(0);
    expect(new Set(inUsd.sums)).toEqual(new Set(["costInUsd"]));

    const inEuros: ReturnType<typeof asked> = await read("EUR");

    for (const query of inEuros.queries) {
      expect(query["currency"]).toBe("EUR");
    }

    expect(new Set(inEuros.sums)).toEqual(new Set(["cost"]));
  });
});

describe("the project's currency, when none is asked", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  function account(summary: Partial<CloudAccountCostSummary>): CloudAccount {
    const made: CloudAccount = new CloudAccount();
    made.costSummary = {
      state: CloudCostState.Reading,
      currency: "USD",
      monthToDate: 100,
      lastMonth: 300,
      monthFullDays: 19,
      lastMonthToDate: 190,
      projectedMonth: 158,
      last30Days: 300,
      topServices: [],
      readAt: NOW.toISOString(),
      ...summary,
    } as never;
    return made;
  }

  const inUsd: CloudAccountCostSummary["inUsd"] = {
    monthToDate: 110,
    lastMonth: 330,
    monthFullDays: 19,
    lastMonthToDate: 209,
    projectedMonth: 174,
    last30Days: 330,
    topServices: [],
  };

  test("an account in dollars and one billed in euros its cloud converted: US dollars, which count both", async () => {
    jest
      .spyOn(CloudAccountService, "findBy")
      .mockResolvedValue([
        account({}),
        account({ currency: "EUR", inUsd }),
      ] as never);

    expect(await CloudCostAllocation.getProjectCurrency(PROJECT)).toBe("USD");
  });

  test("two billed in euros, one converted: euros, which count both as billed", async () => {
    jest
      .spyOn(CloudAccountService, "findBy")
      .mockResolvedValue([
        account({ currency: "EUR", inUsd }),
        account({ currency: "EUR" }),
        account({}),
      ] as never);

    expect(await CloudCostAllocation.getProjectCurrency(PROJECT)).toBe("EUR");
  });

  test("no account read yet: US dollars", async () => {
    jest.spyOn(CloudAccountService, "findBy").mockResolvedValue([] as never);

    expect(await CloudCostAllocation.getProjectCurrency(PROJECT)).toBe("USD");
  });
});
