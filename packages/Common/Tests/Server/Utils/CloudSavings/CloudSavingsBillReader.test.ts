import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

jest.mock("../../../../Server/Utils/Logger");

import CloudResource from "../../../../Models/DatabaseModels/CloudResource";
import CloudSavingsAction from "../../../../Models/DatabaseModels/CloudSavingsAction";
import CloudCostService from "../../../../Server/Services/CloudCostService";
import CloudResourceService from "../../../../Server/Services/CloudResourceService";
import CloudSavingsActionService from "../../../../Server/Services/CloudSavingsActionService";
import UpdateByID from "../../../../Server/Types/Database/UpdateByID";
import FindBy from "../../../../Server/Types/Database/FindBy";
import { Statement } from "../../../../Server/Utils/AnalyticsDatabase/Statement";
import CloudSavingsBillReader, {
  CLOUD_SAVINGS_MEASURED_PER_RUN,
  CloudSavingsAccountDay,
  CloudSavingsCostDay,
  CloudSavingsDayRange,
} from "../../../../Server/Utils/CloudSavings/CloudSavingsBillReader";
import Includes from "../../../../Types/BaseDatabase/Includes";
import AnalyticsTableName from "../../../../Types/AnalyticsDatabase/AnalyticsTableName";
import { addUtcDays } from "../../../../Types/Cloud/CloudCost";
import { CloudProvider } from "../../../../Types/Cloud/CloudPlatform";
import {
  CloudSavingsActionStatus,
  CloudSavingsMeasurement,
  CloudSavingsTargetType,
} from "../../../../Types/Cloud/CloudSavingsAction";
import {
  CloudSavingsCostRead,
  CloudSavingsJudgement,
  CloudSavingsMeasureWindows,
  getCloudSavingsMeasureWindows,
  judgeCloudSavings,
} from "../../../../Types/Cloud/CloudSavingsMeasure";
import OneUptimeDate from "../../../../Types/Date";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import { SeededRandom, seededRandom } from "../../../Helpers/SeededRandom";
import { SpyInstance } from "jest-mock";

/*
 * PROVED BY THE BILL, ONE ACCOUNT AT A TIME (#12272): the changes of one
 * account are read against its bill in two statements, however many there
 * are, and each is judged exactly as the statement it used to send judged
 * it. The old statement is modelled here over the same cost rows
 * (figuresBefore, from buildCostStatement as it was), and so are the two
 * new ones (answer); CloudSavingsBillReaderClickhouseIntegration runs both
 * against ClickHouse.
 */

const PROJECT_ID: ObjectID = ObjectID.generate();
const OTHER_PROJECT_ID: ObjectID = ObjectID.generate();
const ACCOUNT_A: ObjectID = ObjectID.generate();
const ACCOUNT_B: ObjectID = ObjectID.generate();
const NOW: Date = new Date("2026-11-30T09:00:00Z");

// A row of the cloud cost table.
interface CostRow {
  projectId: ObjectID;
  cloudAccountId: ObjectID;
  resourceId: string;
  day: Date;
  cost: number;
}

function utcDay(iso: string, days: number = 0): Date {
  return addUtcDays(new Date(`${iso}T00:00:00Z`), days);
}

function at(date: Date): string {
  return OneUptimeDate.toClickhouseDateTime(date);
}

function isBetween(day: Date, start: Date, end: Date): boolean {
  return day.getTime() >= start.getTime() && day.getTime() < end.getTime();
}

/*
 * What the statement a change sent answered, before #12272: its ids'
 * costs in its windows, the days before it they billed something, and the
 * account's rows on its after-window's last day, all of the account's
 * rows from the start of its before-window.
 */
function figuresBefore(data: {
  rows: Array<CostRow>;
  action: CloudSavingsAction;
  keys: Array<string>;
  windows: CloudSavingsMeasureWindows;
}): JSONObject | undefined {
  if (data.keys.length === 0) {
    return undefined;
  }

  const windows: CloudSavingsMeasureWindows = data.windows;
  const lastDay: Date = addUtcDays(windows.afterEnd, -1);
  const scanned: Array<CostRow> = data.rows.filter((row: CostRow): boolean => {
    return (
      row.projectId.toString() === data.action.projectId!.toString() &&
      row.cloudAccountId.toString() ===
        data.action.cloudAccountId!.toString() &&
      row.day.getTime() >= windows.beforeStart.getTime()
    );
  });
  const ofKeys: Array<CostRow> = scanned.filter((row: CostRow): boolean => {
    return data.keys.includes(row.resourceId);
  });
  const before: Array<CostRow> = ofKeys.filter((row: CostRow): boolean => {
    return isBetween(row.day, windows.beforeStart, windows.beforeEnd);
  });
  const after: Array<CostRow> = ofKeys.filter((row: CostRow): boolean => {
    return isBetween(row.day, windows.afterStart, windows.afterEnd);
  });
  const sum: (rows: Array<CostRow>) => number = (
    rows: Array<CostRow>,
  ): number => {
    return rows.reduce((total: number, row: CostRow): number => {
      return total + row.cost;
    }, 0);
  };

  return {
    beforeTotal: sum(before),
    beforeDays: new Set(
      before
        .filter((row: CostRow): boolean => {
          return row.cost !== 0;
        })
        .map((row: CostRow): string => {
          return row.day.toISOString().slice(0, 10);
        }),
    ).size,
    afterTotal: sum(after),
    lastDayRows: scanned.filter((row: CostRow): boolean => {
      return isBetween(row.day, lastDay, windows.afterEnd);
    }).length,
  };
}

// readCostRow as it was.
function readCostRowBefore(
  row: JSONObject | undefined,
  windows: CloudSavingsMeasureWindows,
): CloudSavingsCostRead {
  const number: (value: unknown) => number = (value: unknown): number => {
    const parsed: number = Number(value);
    return Number.isFinite(parsed) ? parsed : 0;
  };

  return {
    beforeTotal: number(row?.["beforeTotal"]),
    beforeDays: Math.round(number(row?.["beforeDays"])),
    afterTotal: number(row?.["afterTotal"]),
    isAccountReadThrough:
      windows.afterDays > 0 && number(row?.["lastDayRows"]) > 0,
  };
}

// What measuring a change wrote back, before #12272.
function updateBefore(data: {
  rows: Array<CostRow>;
  action: CloudSavingsAction;
  providerResourceId?: string | undefined;
}): JSONObject {
  const action: CloudSavingsAction = data.action;
  const appliedAt: Date = new Date(action.appliedAt!);
  const windows: CloudSavingsMeasureWindows = getCloudSavingsMeasureWindows({
    appliedAt,
    now: NOW,
    undoneAt: action.undoneAt,
  });
  const keys: Array<string> = CloudSavingsBillReader.getCostKeys({
    action,
    providerResourceId: data.providerResourceId,
  });
  const judgement: CloudSavingsJudgement = judgeCloudSavings({
    windows,
    costs: readCostRowBefore(
      figuresBefore({ rows: data.rows, action, keys, windows }),
      windows,
    ),
    promisedMonthly: Number(action.monthlySavings) || 0,
    appliedAt,
    now: NOW,
  });

  return {
    measurement: judgement.measurement,
    measuredAt: NOW,
    ...(judgement.costBeforeDaily !== undefined
      ? { costBeforeDaily: judgement.costBeforeDaily }
      : {}),
    ...(judgement.costAfterDaily !== undefined
      ? { costAfterDaily: judgement.costAfterDaily }
      : {}),
    ...(judgement.realisedMonthlySavings !== undefined
      ? { realisedMonthlySavings: judgement.realisedMonthlySavings }
      : {}),
  } as unknown as JSONObject;
}

function action(
  overrides: Partial<Record<keyof CloudSavingsAction, unknown>> = {},
): CloudSavingsAction {
  const change: CloudSavingsAction = new CloudSavingsAction();

  change.id = ObjectID.generate();
  change.projectId = PROJECT_ID;
  change.cloudAccountId = ACCOUNT_A;
  change.provider = CloudProvider.AWS;
  change.resourceId = "arn:aws:ec2:eu-west-1:123456789012:volume/vol-1";
  change.target = {
    provider: CloudProvider.AWS,
    type: CloudSavingsTargetType.Volume,
    id: "vol-1",
    location: "eu-west-1",
    account: "123456789012",
  };
  change.monthlySavings = 300;
  change.status = CloudSavingsActionStatus.Applied;
  change.measurement = CloudSavingsMeasurement.Measuring;
  change.appliedAt = new Date("2026-11-10T15:00:00Z");

  return Object.assign(change, overrides);
}

// A volume's bill: `before` a day before the 10th, `after` a day after; the account's other costs every day.
function bill(data: {
  accountId?: ObjectID;
  key?: string;
  before: number;
  after: number;
  lastDay?: string;
}): Array<CostRow> {
  const rows: Array<CostRow> = [];

  for (
    let day: Date = utcDay("2026-11-01");
    day.getTime() <= utcDay(data.lastDay || "2026-11-28").getTime();
    day = addUtcDays(day, 1)
  ) {
    const isBefore: boolean = day.getTime() < utcDay("2026-11-10").getTime();

    rows.push({
      projectId: PROJECT_ID,
      cloudAccountId: data.accountId || ACCOUNT_A,
      resourceId: data.key || "arn:aws:ec2:eu-west-1:123456789012:volume/vol-1",
      day,
      cost: isBefore ? data.before : data.after,
    });
    rows.push({
      projectId: PROJECT_ID,
      cloudAccountId: data.accountId || ACCOUNT_A,
      resourceId: "i-0other",
      day,
      cost: 5,
    });
  }

  return rows;
}

/*
 * The cost lane's stores, stubbed: the changes measured, the resources
 * they were made to, what is written back, and ClickHouse answering the
 * reader's statements over `rows` as ClickHouse would.
 */
interface World {
  rows: Array<CostRow>;
  actions: Array<CloudSavingsAction>;
  resources: Array<CloudResource>;
  updates: Map<string, JSONObject>;
  statements: Array<Statement>;
  resourceReads: Array<FindBy<CloudResource>>;
  failAccount?: ObjectID | undefined;
}

let world: World;

function answer(statement: Statement): Array<JSONObject> {
  const costDays: SpyInstance<
    typeof CloudSavingsBillReader.buildCostDaysStatement
  > = CloudSavingsBillReader.buildCostDaysStatement as unknown as SpyInstance<
    typeof CloudSavingsBillReader.buildCostDaysStatement
  >;
  const accountDays: SpyInstance<
    typeof CloudSavingsBillReader.buildAccountDaysStatement
  > =
    CloudSavingsBillReader.buildAccountDaysStatement as unknown as SpyInstance<
      typeof CloudSavingsBillReader.buildAccountDaysStatement
    >;
  const costDaysIndex: number = costDays.mock.results.findIndex(
    (result: { value: unknown }): boolean => {
      return result.value === statement;
    },
  );

  if (costDaysIndex >= 0) {
    const data: Parameters<
      typeof CloudSavingsBillReader.buildCostDaysStatement
    >[0] = costDays.mock.calls[costDaysIndex]![0];

    if (
      world.failAccount &&
      data.cloudAccountId.toString() === world.failAccount.toString()
    ) {
      throw new Error("ClickHouse could not be reached.");
    }

    const groups: Map<string, JSONObject> = new Map();

    for (const row of world.rows) {
      if (
        row.projectId.toString() !== data.projectId.toString() ||
        row.cloudAccountId.toString() !== data.cloudAccountId.toString() ||
        !isBetween(row.day, data.start, data.end) ||
        !data.keys.includes(row.resourceId)
      ) {
        continue;
      }

      const key: string = `${row.resourceId}\u0000${at(row.day)}`;
      const group: JSONObject = groups.get(key) || {
        resourceId: row.resourceId,
        day: at(row.day),
        utcDate: row.day.toISOString().slice(0, 10),
        dayCost: 0,
        billedRows: "0",
      };

      group["dayCost"] = (group["dayCost"] as number) + row.cost;
      group["billedRows"] = String(
        Number(group["billedRows"]) + (row.cost !== 0 ? 1 : 0),
      );
      groups.set(key, group);
    }

    return Array.from(groups.values());
  }

  const accountDaysIndex: number = accountDays.mock.results.findIndex(
    (result: { value: unknown }): boolean => {
      return result.value === statement;
    },
  );

  expect(accountDaysIndex).toBeGreaterThanOrEqual(0);

  const data: Parameters<
    typeof CloudSavingsBillReader.buildAccountDaysStatement
  >[0] = accountDays.mock.calls[accountDaysIndex]![0];
  const counts: Map<string, number> = new Map();

  for (const row of world.rows) {
    if (
      row.projectId.toString() !== data.projectId.toString() ||
      row.cloudAccountId.toString() !== data.cloudAccountId.toString() ||
      !data.days.some((range: CloudSavingsDayRange): boolean => {
        return isBetween(row.day, range.start, range.end);
      })
    ) {
      continue;
    }

    counts.set(at(row.day), (counts.get(at(row.day)) || 0) + 1);
  }

  return Array.from(counts.entries()).map(
    ([day, rowCount]: [string, number]): JSONObject => {
      return { day, rowCount: String(rowCount) };
    },
  );
}

beforeEach(() => {
  world = {
    rows: [],
    actions: [],
    resources: [],
    updates: new Map(),
    statements: [],
    resourceReads: [],
  };

  jest.spyOn(CloudSavingsBillReader, "buildCostDaysStatement");
  jest.spyOn(CloudSavingsBillReader, "buildAccountDaysStatement");

  jest
    .spyOn(CloudSavingsActionService, "findBy")
    .mockImplementation((async (): Promise<Array<CloudSavingsAction>> => {
      return world.actions;
    }) as never);

  jest
    .spyOn(CloudSavingsActionService, "updateOneById")
    .mockImplementation((async (
      data: UpdateByID<CloudSavingsAction>,
    ): Promise<number> => {
      world.updates.set(data.id.toString(), data.data as unknown as JSONObject);
      return 1;
    }) as never);

  jest.spyOn(CloudResourceService, "findBy").mockImplementation((async (
    data: FindBy<CloudResource>,
  ): Promise<Array<CloudResource>> => {
    world.resourceReads.push(data);

    const ids: Array<string> = (
      (data.query as { _id: Includes })._id.values as Array<string>
    ).map((id: unknown): string => {
      return String(id);
    });

    return world.resources.filter((resource: CloudResource): boolean => {
      return ids.includes(resource.id!.toString());
    });
  }) as never);

  jest.spyOn(CloudCostService, "executeQuery").mockImplementation((async (
    statement: Statement,
  ): Promise<unknown> => {
    world.statements.push(statement);

    const data: Array<JSONObject> = answer(statement);

    return {
      json: async (): Promise<unknown> => {
        return { data };
      },
    };
  }) as never);
});

afterEach(() => {
  jest.restoreAllMocks();
});

async function measureProject(): Promise<number> {
  return await CloudSavingsBillReader.measureProject({
    projectId: PROJECT_ID,
    now: NOW,
  });
}

// What each change was written, as the reader wrote it before #12272.
function updatesBefore(): Map<string, JSONObject> {
  const updates: Map<string, JSONObject> = new Map();

  for (const change of world.actions) {
    if (
      !change.id ||
      !change.projectId ||
      !change.appliedAt ||
      !change.cloudAccountId
    ) {
      continue;
    }

    const resource: CloudResource | undefined = world.resources.find(
      (candidate: CloudResource): boolean => {
        return (
          Boolean(change.cloudResourceId) &&
          candidate.id!.toString() === change.cloudResourceId!.toString()
        );
      },
    );

    updates.set(
      change.id.toString(),
      updateBefore({
        rows: world.rows,
        action: change,
        providerResourceId: resource?.providerResourceId,
      }),
    );
  }

  return updates;
}

function settledBefore(): number {
  return Array.from(updatesBefore().values()).filter(
    (update: JSONObject): boolean => {
      return update["measurement"] !== CloudSavingsMeasurement.Measuring;
    },
  ).length;
}

describe("CloudSavingsBillReader, one account's changes at a time", () => {
  test("a hundred changes in one account are read in two statements, each judged as before", async () => {
    // Billed every day, so each change has a week before it to compare with.
    world.rows = bill({ before: 10, after: 4 });

    for (
      let index: number = 0;
      index < CLOUD_SAVINGS_MEASURED_PER_RUN;
      index++
    ) {
      world.actions.push(
        action({
          // Four changes a day from the 3rd to the 27th, each on the volume.
          appliedAt: new Date(
            utcDay("2026-11-03", index % 25).getTime() + 15 * 3600000,
          ),
          monthlySavings: [0, 30, 300, 3000][index % 4],
        }),
      );
    }

    const settled: number = await measureProject();

    expect(world.statements).toHaveLength(2);
    expect(world.updates).toEqual(updatesBefore());
    expect(settled).toBe(settledBefore());
    /*
     * The 25th's have the three settled days after them a judgement needs;
     * the 26th's and the 27th's not yet.
     */
    expect(settled).toBe(CLOUD_SAVINGS_MEASURED_PER_RUN - 8);
  });

  test("each account is read on its own: its own ids, its own days", async () => {
    world.rows = [
      ...bill({ before: 10, after: 0 }),
      ...bill({
        accountId: ACCOUNT_B,
        key: "arn:aws:ec2:eu-west-1:123456789012:volume/vol-2",
        before: 8,
        after: 7.5,
      }),
    ];
    world.actions = [
      action(),
      action({
        cloudAccountId: ACCOUNT_B,
        resourceId: "arn:aws:ec2:eu-west-1:123456789012:volume/vol-2",
        target: {
          provider: CloudProvider.AWS,
          type: CloudSavingsTargetType.Volume,
          id: "vol-2",
          location: "eu-west-1",
          account: "123456789012",
        },
        appliedAt: new Date("2026-11-12T08:00:00Z"),
      }),
      action({ appliedAt: new Date("2026-11-20T23:59:59Z") }),
    ];

    await measureProject();

    expect(world.statements).toHaveLength(4);

    const costDays: SpyInstance<
      typeof CloudSavingsBillReader.buildCostDaysStatement
    > = CloudSavingsBillReader.buildCostDaysStatement as unknown as SpyInstance<
      typeof CloudSavingsBillReader.buildCostDaysStatement
    >;

    expect(
      costDays.mock.calls.map(
        (
          call: Parameters<
            typeof CloudSavingsBillReader.buildCostDaysStatement
          >,
        ): JSONObject => {
          return {
            account: call[0].cloudAccountId.toString(),
            keys: call[0].keys,
            start: call[0].start.toISOString(),
            end: call[0].end.toISOString(),
          };
        },
      ),
    ).toEqual([
      {
        account: ACCOUNT_A.toString(),
        keys: ["arn:aws:ec2:eu-west-1:123456789012:volume/vol-1", "vol-1"],
        // The 10th's week before it, to the settled days after the 20th's.
        start: "2026-11-03T00:00:00.000Z",
        end: "2026-11-29T00:00:00.000Z",
      },
      {
        account: ACCOUNT_B.toString(),
        keys: ["arn:aws:ec2:eu-west-1:123456789012:volume/vol-2", "vol-2"],
        start: "2026-11-05T00:00:00.000Z",
        end: "2026-11-29T00:00:00.000Z",
      },
    ]);
    expect(world.updates).toEqual(updatesBefore());
    expect(world.updates.get(world.actions[0]!.id!.toString())).toMatchObject({
      measurement: CloudSavingsMeasurement.Realised,
      costBeforeDaily: 10,
      costAfterDaily: 0,
    });
    // The week before the 12th: five days at 8, and the 10th and 11th at 7.5.
    expect(world.updates.get(world.actions[1]!.id!.toString())).toMatchObject({
      measurement: CloudSavingsMeasurement.NotSeen,
      costBeforeDaily: 7.86,
      costAfterDaily: 7.5,
    });
  });

  test("a change its cloud cannot name sends nothing, and cannot be measured, as before", async () => {
    world.rows = bill({ before: 10, after: 0 });
    world.actions = [action({ resourceId: "", target: undefined })];

    await measureProject();

    expect(world.statements).toHaveLength(0);
    expect(world.updates).toEqual(updatesBefore());
    expect(Array.from(world.updates.values())[0]).toMatchObject({
      measurement: CloudSavingsMeasurement.CannotMeasure,
    });
  });

  test("changes too new to have a day after them read no last day", async () => {
    world.rows = bill({ before: 10, after: 10 });
    world.actions = [
      action({ appliedAt: new Date("2026-11-28T10:00:00Z") }),
      action({ appliedAt: new Date("2026-11-29T10:00:00Z") }),
    ];

    await measureProject();

    expect(world.statements).toHaveLength(1);
    expect(world.statements[0]!.query).toContain("billedRows");
    expect(world.updates).toEqual(updatesBefore());
    expect(
      Array.from(world.updates.values()).map((update: JSONObject): unknown => {
        return update["measurement"];
      }),
    ).toEqual([
      CloudSavingsMeasurement.Measuring,
      CloudSavingsMeasurement.Measuring,
    ]);
  });

  test("the resources' ids are read in one query, and the bill is looked for under them too", async () => {
    const resourceA: CloudResource = new CloudResource();
    const resourceB: CloudResource = new CloudResource();

    resourceA.id = ObjectID.generate();
    resourceA.providerResourceId = "billed-as-a";
    resourceB.id = ObjectID.generate();
    resourceB.providerResourceId = "billed-as-b";
    world.resources = [resourceA, resourceB];
    world.rows = [
      ...bill({ key: "billed-as-a", before: 4, after: 0 }),
      ...bill({ key: "billed-as-b", before: 6, after: 6 }),
    ];
    world.actions = [
      action({
        cloudResourceId: resourceA.id,
        resourceId: "",
        target: undefined,
      }),
      action({
        cloudResourceId: resourceB.id,
        resourceId: "",
        target: undefined,
      }),
      action({ cloudResourceId: resourceA.id }),
    ];

    await measureProject();

    expect(world.resourceReads).toHaveLength(1);
    expect(world.resourceReads[0]!.limit).toBe(2);
    expect(world.statements).toHaveLength(2);
    expect(world.updates).toEqual(updatesBefore());
    expect(
      Array.from(world.updates.values()).map((update: JSONObject): unknown => {
        return update["measurement"];
      }),
    ).toEqual([
      CloudSavingsMeasurement.Realised,
      CloudSavingsMeasurement.NotSeen,
      CloudSavingsMeasurement.Realised,
    ]);
  });

  test("no resource to look up, no query for one", async () => {
    world.rows = bill({ before: 10, after: 0 });
    world.actions = [action()];

    await measureProject();

    expect(world.resourceReads).toHaveLength(0);
  });

  test("a change that cannot be read is left alone, as before", async () => {
    world.rows = bill({ before: 10, after: 0 });
    world.actions = [
      action({ appliedAt: undefined }),
      action({ cloudAccountId: undefined }),
      action(),
    ];

    expect(await measureProject()).toBe(1);
    expect(Array.from(world.updates.keys())).toEqual([
      world.actions[2]!.id!.toString(),
    ]);
  });

  test("an account whose read fails leaves the others measured, and the run never throws", async () => {
    world.rows = [
      ...bill({ before: 10, after: 0 }),
      ...bill({ accountId: ACCOUNT_B, before: 10, after: 0 }),
    ];
    world.actions = [action({ cloudAccountId: ACCOUNT_B }), action()];
    world.failAccount = ACCOUNT_B;

    expect(await measureProject()).toBe(1);
    expect(Array.from(world.updates.keys())).toEqual([
      world.actions[1]!.id!.toString(),
    ]);
  });

  test("measuring one change reads its account's bill, and says whether it settled", async () => {
    world.rows = bill({ before: 10, after: 0 });

    expect(
      await CloudSavingsBillReader.measure({ action: action(), now: NOW }),
    ).toBe(true);
    expect(world.statements).toHaveLength(2);

    // Too new to judge: still measuring.
    world.rows = bill({ before: 10, after: 10 });

    expect(
      await CloudSavingsBillReader.measure({
        action: action({ appliedAt: new Date("2026-11-28T10:00:00Z") }),
        now: NOW,
      }),
    ).toBe(false);
  });

  // Seeded (Tests/Helpers/SeededRandom), so a failure is the same failure again.
  test.each([1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12])(
    "any mix of changes is judged as each one's own statement judged it (seed %i)",
    async (seed: number) => {
      const random: SeededRandom = seededRandom(seed);
      const pick: <T>(values: Array<T>) => T = <T>(values: Array<T>): T => {
        return values[Math.floor(random() * values.length)]!;
      };
      const accounts: Array<ObjectID> = [ACCOUNT_A, ACCOUNT_B];
      const ids: Array<string> = [
        "vol-1",
        "vol-2",
        "vol-3",
        "i-0web",
        "disk-x",
      ];
      const keyOf: (id: string, form: number) => string = (
        id: string,
        form: number,
      ): string => {
        return form === 0
          ? `arn:aws:ec2:eu-west-1:123456789012:volume/${id}`
          : form === 1
            ? id
            : `billed-${id}`;
      };

      // 45 days of costs: each id under its forms, some days missing, some cancelling out.
      for (const accountId of accounts) {
        const lastDay: Date = utcDay("2026-11-29", -Math.floor(random() * 4));

        for (
          let day: Date = utcDay("2026-10-15");
          day.getTime() <= lastDay.getTime();
          day = addUtcDays(day, 1)
        ) {
          world.rows.push({
            projectId: PROJECT_ID,
            cloudAccountId: accountId,
            resourceId: "",
            day,
            cost: 1,
          });

          for (const id of ids) {
            for (let form: number = 0; form < 3; form++) {
              if (random() < 0.35) {
                continue;
              }

              const cost: number = pick([0, 0, 0.25, 0.5, 1, 2.5, 10, -0.5]);

              world.rows.push({
                projectId: pick([
                  PROJECT_ID,
                  PROJECT_ID,
                  PROJECT_ID,
                  OTHER_PROJECT_ID,
                ]),
                cloudAccountId: accountId,
                resourceId: keyOf(id, form),
                day,
                cost,
              });

              // A credit the same day: billed rows that add up to nothing.
              if (random() < 0.1) {
                world.rows.push({
                  projectId: PROJECT_ID,
                  cloudAccountId: accountId,
                  resourceId: keyOf(id, form),
                  day,
                  cost: -cost,
                });
              }
            }
          }
        }
      }

      for (const id of ids) {
        if (random() < 0.5) {
          const resource: CloudResource = new CloudResource();

          resource.id = ObjectID.generate();
          resource.providerResourceId = keyOf(id, 2);
          world.resources.push(resource);
        }
      }

      const count: number = 1 + Math.floor(random() * 40);

      for (let index: number = 0; index < count; index++) {
        const id: string = pick(ids);
        const appliedAt: Date = new Date(
          utcDay("2026-11-01").getTime() + random() * 29 * 86400000,
        );
        const isUndone: boolean = random() < 0.25;
        const resource: CloudResource | undefined =
          random() < 0.5
            ? pick(world.resources.concat([new CloudResource()]))
            : undefined;

        world.actions.push(
          action({
            cloudAccountId: pick(accounts),
            resourceId: random() < 0.8 ? keyOf(id, 0) : "",
            target:
              random() < 0.7
                ? {
                    provider: CloudProvider.AWS,
                    type: CloudSavingsTargetType.Volume,
                    id,
                    location: "eu-west-1",
                    account: "123456789012",
                  }
                : undefined,
            cloudResourceId: resource?.id,
            appliedAt,
            ...(isUndone
              ? {
                  status: CloudSavingsActionStatus.Undone,
                  undoneAt: new Date(
                    appliedAt.getTime() +
                      random() * (NOW.getTime() - appliedAt.getTime()),
                  ),
                }
              : {}),
            monthlySavings: pick([0, 3, 30, 300, 3000]),
          }),
        );
      }

      const settled: number = await measureProject();

      expect(world.updates).toEqual(updatesBefore());
      expect(settled).toBe(settledBefore());
      // Two statements an account at most.
      expect(world.statements.length).toBeLessThanOrEqual(2 * accounts.length);
    },
  );
});

describe("CloudSavingsBillReader.readCosts", () => {
  const windows: CloudSavingsMeasureWindows = getCloudSavingsMeasureWindows({
    appliedAt: new Date("2026-11-10T15:00:00Z"),
    now: new Date("2026-11-16T09:00:00Z"),
  });

  function costDay(
    day: string,
    cost: number,
    billedRows: number = 1,
    resourceId: string = "vol-1",
  ): CloudSavingsCostDay {
    return {
      resourceId,
      day: `${day} 00:00:00`,
      utcDate: day,
      cost,
      billedRows,
    };
  }

  const lastDay: Array<CloudSavingsAccountDay> = [
    { day: "2026-11-14 00:00:00", rowCount: 3 },
  ];

  test("adds up each window's days of the change's ids, and the days before that billed something", () => {
    expect(windows).toMatchObject({
      beforeStart: utcDay("2026-11-03"),
      beforeEnd: utcDay("2026-11-10"),
      afterStart: utcDay("2026-11-11"),
      afterEnd: utcDay("2026-11-15"),
      afterDays: 4,
    });
    expect(
      CloudSavingsBillReader.readCosts({
        keys: ["vol-1", "arn-1"],
        windows,
        costDays: [
          // Before the before-window, and the change's own day: in neither.
          costDay("2026-11-02", 100),
          costDay("2026-11-10", 100),
          costDay("2026-11-03", 10),
          costDay("2026-11-03", 2, 1, "arn-1"),
          // Billed rows that cancel out: a day billed, at nothing.
          costDay("2026-11-04", 0, 2),
          // Nothing billed at all: not a day billed.
          costDay("2026-11-05", 0, 0),
          costDay("2026-11-09", 8),
          costDay("2026-11-11", 1),
          costDay("2026-11-14", 3),
          // The settled days end before the 15th.
          costDay("2026-11-15", 100),
          // Another resource's.
          costDay("2026-11-12", 100, 1, "vol-9"),
        ],
        accountDays: lastDay,
      }),
    ).toEqual({
      beforeTotal: 20,
      beforeDays: 3,
      afterTotal: 4,
      isAccountReadThrough: true,
    });
  });

  test("read through only when the account has rows on the after-window's last day", () => {
    const read: (accountDays: Array<CloudSavingsAccountDay>) => boolean = (
      accountDays: Array<CloudSavingsAccountDay>,
    ): boolean => {
      return CloudSavingsBillReader.readCosts({
        keys: ["vol-1"],
        windows,
        costDays: [],
        accountDays,
      }).isAccountReadThrough;
    };

    expect(read(lastDay)).toBe(true);
    expect(read([])).toBe(false);
    expect(read([{ day: "2026-11-13 00:00:00", rowCount: 9 }])).toBe(false);
    expect(read([{ day: "2026-11-15 00:00:00", rowCount: 9 }])).toBe(false);
    // A row late in the day is still the day's.
    expect(read([{ day: "2026-11-14 23:59:59", rowCount: 1 }])).toBe(true);
  });

  test("with no after-window yet, never read through", () => {
    const fresh: CloudSavingsMeasureWindows = getCloudSavingsMeasureWindows({
      appliedAt: new Date("2026-11-15T10:00:00Z"),
      now: new Date("2026-11-16T09:00:00Z"),
    });

    expect(fresh.afterDays).toBe(0);
    expect(
      CloudSavingsBillReader.readCosts({
        keys: ["vol-1"],
        windows: fresh,
        costDays: [],
        accountDays: [{ day: "2026-11-15 00:00:00", rowCount: 9 }],
      }).isAccountReadThrough,
    ).toBe(false);
  });

  test("a change with no ids reads nothing, whatever its account's days say", () => {
    expect(
      CloudSavingsBillReader.readCosts({
        keys: [],
        windows,
        costDays: [costDay("2026-11-03", 10)],
        accountDays: lastDay,
      }),
    ).toEqual({
      beforeTotal: 0,
      beforeDays: 0,
      afterTotal: 0,
      isAccountReadThrough: false,
    });
  });

  test("a sum that was not a number reads as nothing, as ClickHouse's did", () => {
    expect(
      CloudSavingsBillReader.readCosts({
        keys: ["vol-1"],
        windows,
        costDays: [costDay("2026-11-03", 10), costDay("2026-11-04", NaN)],
        accountDays: lastDay,
      }),
    ).toMatchObject({ beforeTotal: 0, beforeDays: 2 });
    expect(
      CloudSavingsBillReader.readCostDays([
        {
          resourceId: "vol-1",
          day: "x",
          utcDate: "y",
          dayCost: null,
          billedRows: "2",
        },
        {
          resourceId: "vol-1",
          day: "x",
          utcDate: "y",
          dayCost: 1.5,
          billedRows: "1",
        },
      ]).map((day: CloudSavingsCostDay): number => {
        return day.cost;
      }),
    ).toEqual([NaN, 1.5]);
  });
});

describe("CloudSavingsBillReader's statements", () => {
  test("the cost days are read by the change's ids, so the skip index on resourceId can prune", () => {
    const statement: Statement = CloudSavingsBillReader.buildCostDaysStatement({
      projectId: PROJECT_ID,
      cloudAccountId: ACCOUNT_A,
      keys: ["vol-1", "arn-1"],
      start: utcDay("2026-11-03"),
      end: utcDay("2026-11-15"),
    });

    expect(statement.query).toMatch(
      /^SELECT resourceId, day, toDate\(day, 'UTC'\) AS utcDate, sum\(cost\) AS dayCost, countIf\(cost != 0\) AS billedRows FROM \{p0:Identifier\} WHERE projectId = \{p1:String\} AND cloudAccountId = \{p2:String\} AND day >= \{p3:DateTime\} AND day < \{p4:DateTime\} AND resourceId IN \{p5:Array\(String\)\} GROUP BY resourceId, day SETTINGS /,
    );
    expect(statement.query_params).toMatchObject({
      p0: AnalyticsTableName.CloudCost,
      p1: PROJECT_ID.toString(),
      p2: ACCOUNT_A.toString(),
      p3: "2026-11-03 00:00:00",
      p4: "2026-11-15 00:00:00",
      p5: ["vol-1", "arn-1"],
    });
  });

  test("the account's days are counted day by day", () => {
    const statement: Statement =
      CloudSavingsBillReader.buildAccountDaysStatement({
        projectId: PROJECT_ID,
        cloudAccountId: ACCOUNT_A,
        days: [
          { start: utcDay("2026-11-14"), end: utcDay("2026-11-15") },
          { start: utcDay("2026-11-11"), end: utcDay("2026-11-12") },
        ],
      });

    expect(statement.query).toMatch(
      /^SELECT day, count\(\) AS rowCount FROM \{p0:Identifier\} WHERE projectId = \{p1:String\} AND cloudAccountId = \{p2:String\} AND \(\(day >= \{p3:DateTime\} AND day < \{p4:DateTime\}\) OR \(day >= \{p5:DateTime\} AND day < \{p6:DateTime\}\)\) GROUP BY day SETTINGS /,
    );
    expect(statement.query_params).toMatchObject({
      p0: AnalyticsTableName.CloudCost,
      p3: "2026-11-14 00:00:00",
      p4: "2026-11-15 00:00:00",
      p5: "2026-11-11 00:00:00",
      p6: "2026-11-12 00:00:00",
    });
  });

  test("no day to count counts nothing, and is still a statement", () => {
    expect(
      CloudSavingsBillReader.buildAccountDaysStatement({
        projectId: PROJECT_ID,
        cloudAccountId: ACCOUNT_A,
        days: [],
      }).query,
    ).toContain("AND (0) GROUP BY day");
  });
});
