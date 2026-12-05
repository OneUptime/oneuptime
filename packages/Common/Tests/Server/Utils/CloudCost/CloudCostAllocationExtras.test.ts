import CloudCostGroup from "../../../../Models/DatabaseModels/CloudCostGroup";
import CloudCostView from "../../../../Models/DatabaseModels/CloudCostView";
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
} from "../../../../Server/Utils/CloudCost/CloudBudgetSpendReader";
import CloudCostAllocation, {
  CLOUD_COST_ALLOCATION_ALL_EXTRAS,
  CLOUD_COST_ALLOCATION_NO_EXTRAS,
  CloudCostAllocationExtras,
} from "../../../../Server/Utils/CloudCost/CloudCostAllocation";
import CloudCostAllocationFacts from "../../../../Server/Utils/CloudCost/CloudCostAllocationFacts";
import { emptyCloudCostQueryFacts } from "../../../../Server/Utils/CloudCost/CloudCostAllocationQuery";
import { getCloudCostServerReader } from "../../../../Server/Utils/CloudCost/CloudCostServerReader";
import { CloudBudgetScope } from "../../../../Types/Cloud/CloudBudget";
import {
  CloudCostAllocationGroupResult,
  CloudCostAllocationInterval,
  CloudCostAllocationResult,
  CloudCostSharedSplit,
} from "../../../../Types/Cloud/CloudCostAllocation";
import { CloudCostBasis } from "../../../../Types/Cloud/CloudCostBasis";
import {
  CloudCostRule,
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
 * WHAT A COST VIEW'S READ WORKS OUT, AND WHO ASKS FOR WHAT (#12255).
 *
 * A view's allocation always reads every group's figures and the
 * unallocated spend's: its window, the window before, and the months'
 * spend a proportional split weighs. Besides those it can work out the
 * unallocated spend's tops (services, accounts, tag values - an ARRAY JOIN
 * over every tag - and owner teams), what each group's rules would match,
 * and the asked group's services, resources and accounts: one more
 * statement each, for every part of the read. A read not told otherwise
 * works out all of it, as every read did before; a budget, a report's
 * group section and a breakdown by group ask only for what they show.
 *
 * ClickHouse is not here: each statement the read sends is answered with
 * no rows and told apart by its SQL. The same reads run on a real
 * ClickHouse, old and new side by side, in
 * App/Tests/BaseAPI/CloudCostAllocationClickhouse.test.ts.
 */

const PROJECT: ObjectID = new ObjectID("0192f1a0-1100-7000-8000-000000012255");
const VIEW: ObjectID = new ObjectID("0192f1a0-1100-7000-8000-0000000e2255");
const PAYMENTS: string = "0192f1a0-1100-7000-8000-00000000c255";
const SEARCH: string = "0192f1a0-1100-7000-8000-00000000c256";
const SUPPORT: string = "0192f1a0-1100-7000-8000-00000000c257";

const NOW: Date = new Date("2026-12-02T12:00:00.000Z");
const NOVEMBER: { startDate: Date; endDate: Date } = {
  startDate: new Date("2026-11-01T00:00:00.000Z"),
  endDate: new Date("2026-11-30T00:00:00.000Z"),
};

type StatementKind =
  | "amounts"
  | "wouldMatch"
  | "top"
  | "tagValues"
  | "platform"
  | "other";

interface SentStatement {
  kind: StatementKind;
  // A top's group: 0 is the unallocated spend.
  groupNumber?: number | undefined;
  // A top's dimension, as the statement names its key.
  key?: string | undefined;
}

function kindOf(statement: Statement | string): SentStatement {
  const query: string =
    typeof statement === "string" ? statement : statement.query;
  const params: Record<string, unknown> =
    typeof statement === "string" ? {} : statement.query_params;
  const groupNumber: () => number | undefined = (): number | undefined => {
    const placeholder: RegExpMatchArray | null = query.match(
      /WHERE groupNumber = \{(p\d+):[^}]+\}/,
    );

    return placeholder ? Number(params[placeholder[1]!]) : undefined;
  };

  if (query.includes("ARRAY JOIN mapKeys(tags)")) {
    return { kind: "tagValues", groupNumber: groupNumber() };
  }

  if (query.includes("AS wouldMatch1")) {
    return { kind: "wouldMatch" };
  }

  if (query.startsWith("SELECT groupNumber, bucket, sum(spend * weight)")) {
    return { kind: "amounts" };
  }

  if (query.startsWith("SELECT accountId, region, service, resourceId")) {
    return { kind: "platform" };
  }

  if (query.startsWith("SELECT key, sum(spend * weight) AS amount")) {
    const key: RegExpMatchArray | null = query.match(
      / AS groupNumber, (.+?) AS key, /,
    );

    return { kind: "top", groupNumber: groupNumber(), key: key?.[1] };
  }

  return { kind: "other" };
}

function count(
  statements: Array<SentStatement>,
  kind: StatementKind,
  groupNumber?: number,
): number {
  return statements.filter((statement: SentStatement): boolean => {
    return (
      statement.kind === kind &&
      (groupNumber === undefined || statement.groupNumber === groupNumber)
    );
  }).length;
}

function group(data: {
  id: string;
  name: string;
  order: number;
  rules: Array<CloudCostRule>;
  isShared?: boolean;
}): CloudCostGroup {
  const made: CloudCostGroup = new CloudCostGroup();
  made.id = new ObjectID(data.id);
  made.name = data.name;
  made.order = data.order;
  made.rules = data.rules;
  made.isShared = Boolean(data.isShared);
  made.sharedSplit = CloudCostSharedSplit.Proportional;
  made.sharedPercentages = {};
  made.createdAt = new Date(`2026-01-0${data.order}T00:00:00Z`);
  made.cloudCostViewId = VIEW;
  return made;
}

// Payments by tag, Search by owner team, and a support plan shared by spend.
const GROUPS: Array<CloudCostGroup> = [
  group({
    id: PAYMENTS,
    name: "Payments",
    order: 1,
    rules: [
      makeCloudCostRule({
        field: CloudCostRuleField.Tag,
        key: "team",
        value: "payments",
      }),
    ],
  }),
  group({
    id: SEARCH,
    name: "Search",
    order: 2,
    rules: [
      makeCloudCostRule({
        field: CloudCostRuleField.OwnerTeam,
        value: "0192f1a0-1100-7000-8000-0000000a2255",
      }),
    ],
  }),
  group({
    id: SUPPORT,
    name: "Support",
    order: 3,
    isShared: true,
    rules: [
      makeCloudCostRule({
        field: CloudCostRuleField.Service,
        value: "AWS Support (Business)",
      }),
    ],
  }),
];

describe("what a cost view's read works out besides its figures", () => {
  let executeQuery: SpyInstance<typeof CloudCostService.executeQuery>;

  beforeEach(() => {
    jest
      .spyOn(CloudCostViewService, "findOneBy")
      .mockImplementation((async () => {
        const view: CloudCostView = new CloudCostView();
        view.id = VIEW;
        view.name = "By team";
        return view;
      }) as never);
    jest
      .spyOn(CloudCostGroupService, "findBy")
      .mockImplementation((async () => {
        return GROUPS;
      }) as never);
    jest
      .spyOn(CloudCostGroupService, "findOneBy")
      .mockImplementation((async (data: { query: Record<string, unknown> }) => {
        const asked: string = String(data.query["_id"]).toLowerCase();

        return (
          GROUPS.find((entry: CloudCostGroup): boolean => {
            return entry.id!.toString() === asked;
          }) || null
        );
      }) as never);
    jest
      .spyOn(CloudCostSettingService, "getCostBasisOfProject")
      .mockResolvedValue(CloudCostBasis.Billed);
    jest
      .spyOn(CloudCostService, "getScopedWhere")
      .mockResolvedValue(SQL` AND 1 = 1`);
    jest.spyOn(CloudCostService, "getTableReference").mockReturnValue({
      databaseName: "oneuptime",
      tableName: "CloudCostV1",
    });
    // Search's rule reads owner teams: the read splits by owner.
    jest.spyOn(CloudCostAllocationFacts, "load").mockResolvedValue({
      ...emptyCloudCostQueryFacts(),
      splitsByOwner: true,
    });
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

  function sent(): Array<SentStatement> {
    return executeQuery.mock.calls.map(
      (call: Parameters<typeof CloudCostService.executeQuery>) => {
        return kindOf(call[0]);
      },
    );
  }

  function read(
    overrides: Partial<Parameters<typeof CloudCostAllocation.read>[0]> = {},
  ): Promise<CloudCostAllocationResult> {
    return CloudCostAllocation.read({
      projectId: PROJECT,
      viewId: VIEW,
      ...NOVEMBER,
      currency: "USD",
      props: { isRoot: true },
      now: NOW,
      ...overrides,
    });
  }

  function payments(
    result: CloudCostAllocationResult,
  ): CloudCostAllocationGroupResult {
    return result.groups.find((entry: CloudCostAllocationGroupResult) => {
      return entry.name === "Payments";
    })!;
  }

  test("told nothing, a read works out all of it, as every read did before", async () => {
    const result: CloudCostAllocationResult = await read({
      groupId: new ObjectID(PAYMENTS),
    });
    const statements: Array<SentStatement> = sent();

    // The window, the month before, the months' spend the support plan's split weighs.
    expect(count(statements, "amounts")).toBe(3);
    expect(count(statements, "wouldMatch")).toBe(1);
    // The unallocated services, accounts and owner teams; its tag values.
    expect(count(statements, "top", 0)).toBe(3);
    expect(count(statements, "tagValues", 0)).toBe(1);
    // Payments' services, resources and accounts.
    expect(
      statements
        .filter((statement: SentStatement): boolean => {
          return statement.kind === "top" && statement.groupNumber === 1;
        })
        .map((statement: SentStatement): string | undefined => {
          return statement.key;
        }),
    ).toEqual(["service", "resourceId", "lowerUTF8(toString(cloudAccountId))"]);
    expect(statements).toHaveLength(11);
    expect(payments(result).wouldMatch).toBe(0);
    expect(payments(result).topServices).toEqual([]);
    expect(payments(result).topResources).toEqual([]);
    expect(payments(result).topAccounts).toEqual([]);
  });

  test("told to work out all of it, a read sends the same statements as one told nothing", async () => {
    await read({ groupId: new ObjectID(PAYMENTS) });
    const untold: Array<SentStatement> = sent();
    executeQuery.mockClear();

    await read({
      groupId: new ObjectID(PAYMENTS),
      extras: CLOUD_COST_ALLOCATION_ALL_EXTRAS,
    });

    expect(sent()).toEqual(untold);
  });

  test("told to work out none of it, a read sends its sums alone - no tops, no tags, no overlap", async () => {
    const result: CloudCostAllocationResult = await read({
      groupId: new ObjectID(PAYMENTS),
      extras: CLOUD_COST_ALLOCATION_NO_EXTRAS,
    });

    expect(sent()).toEqual([
      { kind: "amounts" },
      { kind: "amounts" },
      { kind: "amounts" },
    ]);
    // What it left out is not in the result either: nothing to mistake for a zero.
    expect(payments(result).wouldMatch).toBeUndefined();
    expect(payments(result)).not.toHaveProperty("topServices");
    expect(payments(result)).not.toHaveProperty("topResources");
    expect(payments(result)).not.toHaveProperty("topAccounts");
    expect(result.unallocated.topServices).toEqual([]);
    expect(result.unallocated.topAccounts).toEqual([]);
    expect(result.unallocated.topTagValues).toEqual([]);
    expect(result.unallocated.topOwnerTeams).toEqual([]);
  });

  test("a read without the window before sends one sum less", async () => {
    await read({
      groupId: new ObjectID(PAYMENTS),
      compareWithPrevious: false,
      extras: CLOUD_COST_ALLOCATION_NO_EXTRAS,
    });

    // The window, and the months' spend.
    expect(sent()).toEqual([{ kind: "amounts" }, { kind: "amounts" }]);
  });

  test("asked for its group's services alone, a read sends that one top", async () => {
    const result: CloudCostAllocationResult = await read({
      groupId: new ObjectID(PAYMENTS),
      extras: { ...CLOUD_COST_ALLOCATION_NO_EXTRAS, groupTops: ["service"] },
    });

    expect(sent()).toEqual([
      { kind: "amounts" },
      { kind: "amounts" },
      { kind: "amounts" },
      { kind: "top", groupNumber: 1, key: "service" },
    ]);
    expect(payments(result).topServices).toEqual([]);
    expect(payments(result)).not.toHaveProperty("topResources");
    expect(payments(result)).not.toHaveProperty("topAccounts");
  });

  test("the group's tops are read for the asked group alone: none when no group is asked", async () => {
    await read({
      extras: { ...CLOUD_COST_ALLOCATION_NO_EXTRAS, groupTops: ["service"] },
    });

    expect(count(sent(), "top")).toBe(0);
  });

  test("the unallocated tops alone: services, accounts, tag values and owner teams", async () => {
    await read({
      extras: { ...CLOUD_COST_ALLOCATION_NO_EXTRAS, unallocatedTops: true },
    });

    const statements: Array<SentStatement> = sent();

    expect(count(statements, "amounts")).toBe(3);
    expect(count(statements, "top", 0)).toBe(3);
    expect(count(statements, "tagValues", 0)).toBe(1);
    expect(count(statements, "wouldMatch")).toBe(0);
    expect(statements).toHaveLength(7);
  });

  test("the owner teams' top is read only for a view whose rules split by owner", async () => {
    jest
      .spyOn(CloudCostAllocationFacts, "load")
      .mockResolvedValue(emptyCloudCostQueryFacts());

    await read({ extras: CLOUD_COST_ALLOCATION_ALL_EXTRAS });

    expect(
      sent()
        .filter((statement: SentStatement): boolean => {
          return statement.kind === "top";
        })
        .map((statement: SentStatement): string | undefined => {
          return statement.key;
        }),
    ).toEqual(["service", "lowerUTF8(toString(cloudAccountId))"]);
  });

  test("the overlap alone", async () => {
    const result: CloudCostAllocationResult = await read({
      extras: { ...CLOUD_COST_ALLOCATION_NO_EXTRAS, wouldMatch: true },
    });

    expect(count(sent(), "wouldMatch")).toBe(1);
    expect(sent()).toHaveLength(4);
    expect(payments(result).wouldMatch).toBe(0);
  });

  test("the profiles: all of it, and none of it", () => {
    expect(CLOUD_COST_ALLOCATION_ALL_EXTRAS).toEqual({
      unallocatedTops: true,
      wouldMatch: true,
      groupTops: ["service", "resourceId", "cloudAccountId"],
    });
    expect(CLOUD_COST_ALLOCATION_NO_EXTRAS).toEqual({
      unallocatedTops: false,
      wouldMatch: false,
      groupTops: [],
    });
  });
});

describe("what each caller asks a cost view's read for", () => {
  const BUDGET: CloudBudgetScopeRead = {
    projectId: PROJECT,
    scope: CloudBudgetScope.CostGroup,
    cloudCostGroupId: new ObjectID(PAYMENTS),
    currency: "USD",
    props: { isRoot: true },
    now: NOW,
  };

  // A group's read as readGroup hands it back: two days, or a month.
  function groupRead(data: {
    buckets: Array<string>;
    series: Array<number>;
    topServices?: Array<{ key: string; amount: number }>;
  }): {
    allocation: CloudCostAllocationResult;
    group: CloudCostAllocationGroupResult;
  } {
    const own: CloudCostAllocationGroupResult = {
      id: PAYMENTS,
      name: "Payments",
      order: 1,
      isShared: false,
      cloud: 0,
      lineItems: 0,
      sharedIn: 0,
      sharedOut: 0,
      total: 0,
      series: data.series,
      ...(data.topServices ? { topServices: data.topServices } : {}),
    } as CloudCostAllocationGroupResult;

    return {
      allocation: {
        buckets: data.buckets,
        groups: [own],
      } as unknown as CloudCostAllocationResult,
      group: own,
    };
  }

  type ReadGroup = typeof CloudCostAllocation.readGroup;

  // What each call asked for besides the figures.
  function extrasOf(
    calls: ReadonlyArray<ReadonlyArray<unknown>>,
  ): Array<Readonly<CloudCostAllocationExtras> | undefined> {
    return calls.map((call: ReadonlyArray<unknown>) => {
      return (call[0] as { extras?: Readonly<CloudCostAllocationExtras> })
        .extras;
    });
  }

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("a cost-group budget's days: the group's figures alone", async () => {
    const readGroup: SpyInstance<ReadGroup> = jest
      .spyOn(CloudCostAllocation, "readGroup")
      .mockResolvedValue(
        groupRead({
          buckets: ["2026-11-01", "2026-11-02"],
          series: [12.5, 0],
        }),
      );

    const days: Map<string, number> = await CloudBudgetSpendReader.readDays(
      BUDGET,
      new Date("2026-11-01T00:00:00.000Z"),
      new Date("2026-11-02T00:00:00.000Z"),
    );

    expect(days).toEqual(new Map([["2026-11-01", 12.5]]));
    expect(readGroup).toHaveBeenCalledTimes(1);
    expect(readGroup.mock.calls[0]![0]).toMatchObject({
      groupId: new ObjectID(PAYMENTS),
      interval: CloudCostAllocationInterval.Day,
      compareWithPrevious: false,
    });
    expect(extrasOf(readGroup.mock.calls)).toEqual([
      CLOUD_COST_ALLOCATION_NO_EXTRAS,
    ]);
  });

  test("a cost-group budget's months: the group's figures alone", async () => {
    const readGroup: SpyInstance<ReadGroup> = jest
      .spyOn(CloudCostAllocation, "readGroup")
      .mockResolvedValue(
        groupRead({
          buckets: ["2026-10-01", "2026-11-01"],
          series: [100, 210],
        }),
      );

    const months: Map<string, number> = await CloudBudgetSpendReader.readMonths(
      BUDGET,
      new Date("2026-10-01T00:00:00.000Z"),
      new Date("2026-11-30T00:00:00.000Z"),
    );

    expect(months).toEqual(
      new Map([
        ["2026-10", 100],
        ["2026-11", 210],
      ]),
    );
    expect(readGroup.mock.calls[0]![0]).toMatchObject({
      interval: CloudCostAllocationInterval.Month,
      compareWithPrevious: false,
    });
    expect(extrasOf(readGroup.mock.calls)).toEqual([
      CLOUD_COST_ALLOCATION_NO_EXTRAS,
    ]);
  });

  test("a cost-group budget's alert names its top services: those, and nothing else", async () => {
    const readGroup: SpyInstance<ReadGroup> = jest
      .spyOn(CloudCostAllocation, "readGroup")
      .mockResolvedValue(
        groupRead({
          buckets: ["2026-11-01"],
          series: [420],
          topServices: [
            { key: "Amazon EC2", amount: 400 },
            { key: "Amazon S3", amount: 20 },
          ],
        }),
      );

    const services: Array<{ service: string; amount: number }> =
      await CloudBudgetSpendReader.readTopServices(
        BUDGET,
        NOVEMBER.startDate,
        NOVEMBER.endDate,
        1,
      );

    expect(services).toEqual([{ service: "Amazon EC2", amount: 400 }]);
    expect(extrasOf(readGroup.mock.calls)).toEqual([
      { unallocatedTops: false, wouldMatch: false, groupTops: ["service"] },
    ]);
  });

  test("a breakdown by group, the API's or a report's: each group's figures alone", async () => {
    const read: SpyInstance<typeof CloudCostAllocation.read> = jest
      .spyOn(CloudCostAllocation, "read")
      .mockResolvedValue({
        groups: [],
      } as unknown as CloudCostAllocationResult);

    await getCloudCostServerReader({
      projectId: PROJECT,
      props: { isRoot: true },
      now: NOW,
    }).readAllocation({
      viewId: VIEW,
      ...NOVEMBER,
      currency: "USD",
    });

    expect(read).toHaveBeenCalledTimes(1);
    expect(read.mock.calls[0]![0]).toMatchObject({
      projectId: PROJECT,
      viewId: VIEW,
      currency: "USD",
    });
    expect(extrasOf(read.mock.calls)).toEqual([
      CLOUD_COST_ALLOCATION_NO_EXTRAS,
    ]);
  });
});
