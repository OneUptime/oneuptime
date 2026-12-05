import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import CloudAccount from "../../../../Models/DatabaseModels/CloudAccount";
import CloudAccountService from "../../../../Server/Services/CloudAccountService";
import AzureCloudConnector from "../../../../Server/Utils/CloudConnection/Azure/AzureCloudConnector";
import { forgetAzureCostPacers } from "../../../../Server/Utils/CloudConnection/Azure/AzureCostManagement";
import CloudBudgetEvaluator from "../../../../Server/Utils/CloudConnection/CloudBudgetEvaluator";
import CloudConnectionLanes, {
  CLOUD_COSTS_RETRY_MS,
  CloudCostsLaneOutcome,
} from "../../../../Server/Utils/CloudConnection/CloudConnectionLanes";
import CloudConnectionResourceSync from "../../../../Server/Utils/CloudConnection/CloudConnectionResourceSync";
import {
  CloudConnectionPullState,
  CloudConnectionSettings,
  CloudCostRecord,
} from "../../../../Server/Utils/CloudConnection/CloudConnectorTypes";
import CloudCostWriter from "../../../../Server/Utils/CloudConnection/CloudCostWriter";
import CloudSavingsBillReader from "../../../../Server/Utils/CloudSavings/CloudSavingsBillReader";
import {
  CloudAccountCostSummary,
  CloudCostState,
  readCloudAccountCostSummary,
} from "../../../../Types/Cloud/CloudCost";
import {
  CLOUD_COST_BASES,
  CloudCostBasis,
} from "../../../../Types/Cloud/CloudCostBasis";
import { CloudProvider } from "../../../../Types/Cloud/CloudPlatform";
import { CloudConnectionAuthMethod } from "../../../../Types/CloudConnection/CloudConnectionCatalog";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import {
  FAKE_TENANT,
  FakeAzureCostManagement,
  FakeClock,
  FakeCostQuery,
} from "./FakeAzureCostManagement";

/*
 * AN AZURE SUBSCRIPTION TOO LARGE FOR ONE READ (#12584).
 *
 * A subscription of 1,200 resources is 1,200 rows of cost a day, and Cost
 * Management answers one subscription four requests or so a minute - its
 * "entity" limit, which Microsoft does not publish - so a first read's
 * days, twenty pages of each cost type, are more than one read of the
 * connection (two minutes) can ask. The read stopped part way, and the
 * next began again from the first page: the subscription said Queued for
 * ever. Now each read carries on where the last one stopped, a few days at
 * a time, until every day is read: each day written once on each basis,
 * with every resource's cost, within the tenant's quotas and never turned
 * away. The connection is read every five minutes, through the costs lane
 * as a read runs it; the tenant's Cost Management is a fake that pages and
 * limits as Azure's does.
 */

const PROJECT: ObjectID = new ObjectID("11111111-1111-4111-8111-111111111111");
const CONNECTION: ObjectID = new ObjectID(
  "33333333-3333-4333-8333-333333333333",
);
const START: Date = new Date("2026-11-20T12:00:00.000Z");
const READ_INTERVAL_MS: number = 5 * 60 * 1000;
const LARGE: string = "aaaaaaaa-bbbb-4ccc-8ddd-000000000001";
const SMALL: string = "aaaaaaaa-bbbb-4ccc-8ddd-000000000002";
// A first read's days, from November 20th.
const FIRST_WINDOW: { start: string; end: string } = {
  start: "2026-09-01T00:00:00.000Z",
  end: "2026-11-21T00:00:00.000Z",
};
const DAY_MS: number = 24 * 60 * 60 * 1000;
// How much of a subscription read in parts the read's warning says is read.
const SHARE_READ: RegExp = /(\d+)% read so far/;

const SETTINGS: CloudConnectionSettings = {
  provider: CloudProvider.Azure,
  projectId: PROJECT.toString(),
  config: {
    authMethod: CloudConnectionAuthMethod.AzureClientSecret,
    tenantId: FAKE_TENANT,
    clientId: "00001111-aaaa-2222-bbbb-3333cccc4444",
    cloud: "public",
  },
  secrets: { clientSecret: "client-secret~value" },
};

// What the writer was given, each time it was: the days, bases and accounts it brought in line.
interface Written {
  window: { start: Date; end: Date };
  bases: ReadonlyArray<CloudCostBasis> | undefined;
  accounts: Array<string>;
  records: Array<CloudCostRecord>;
}

let accountIds: Array<string> = [];
let summaries: Map<string, JSONObject> = new Map();
let written: Array<Written> = [];
let isWriterAway: boolean = false;
const ROW_IDS: Map<string, ObjectID> = new Map([
  [LARGE, new ObjectID("55555555-5555-4555-8555-555555555551")],
  [SMALL, new ObjectID("55555555-5555-4555-8555-555555555552")],
]);

beforeEach(() => {
  forgetAzureCostPacers();
  accountIds = [LARGE];
  summaries = new Map();
  written = [];
  isWriterAway = false;
  jest.spyOn(Math, "random").mockReturnValue(0.1);
  jest
    .spyOn(CloudConnectionResourceSync, "loadLinked")
    .mockImplementation(async (): Promise<never> => {
      return [] as never;
    });
  jest
    .spyOn(CloudAccountService, "findBy")
    .mockImplementation(async (): Promise<Array<CloudAccount>> => {
      return accountIds.map((accountId: string): CloudAccount => {
        const row: CloudAccount = new CloudAccount();
        row.id = ROW_IDS.get(accountId)!;
        row.accountId = accountId;
        row.costSummary = summaries.get(accountId) as never;
        return row;
      });
    });
  jest
    .spyOn(CloudAccountService, "updateOneById")
    .mockImplementation(
      async (input: { id: ObjectID; data: unknown }): Promise<number> => {
        for (const [accountId, rowId] of ROW_IDS) {
          if (rowId.toString() === input.id.toString()) {
            summaries.set(
              accountId,
              (input.data as JSONObject)["costSummary"] as JSONObject,
            );
          }
        }
        return 1;
      },
    );
  jest
    .spyOn(CloudCostWriter, "write")
    .mockImplementation(
      async (
        input: Parameters<typeof CloudCostWriter.write>[0],
      ): ReturnType<typeof CloudCostWriter.write> => {
        if (isWriterAway) {
          throw new Error("the costs database is away");
        }

        written.push({
          window: input.window,
          bases: input.bases,
          accounts: Array.from(input.accountsRead),
          records: input.records,
        });

        return {
          seriesCount: input.records.length,
          rowsWritten: input.records.length,
          recordsWithoutAccount: 0,
        };
      },
    );
  jest
    .spyOn(CloudCostWriter, "summarize")
    .mockImplementation(
      async (input: {
        cloudAccountIds: Array<string>;
        now: Date;
      }): Promise<Map<string, CloudAccountCostSummary>> => {
        return new Map(
          input.cloudAccountIds.map(
            (id: string): [string, CloudAccountCostSummary] => {
              return [
                id,
                {
                  state: CloudCostState.Reading,
                  currency: "USD",
                  monthToDate: 50,
                  lastMonth: 75,
                  monthFullDays: 45,
                  lastMonthToDate: 50,
                  projectedMonth: 75,
                  last30Days: 75,
                  topServices: [],
                  readAt: input.now.toISOString(),
                },
              ];
            },
          ),
        );
      },
    );
  jest
    .spyOn(CloudBudgetEvaluator, "evaluateProject")
    .mockImplementation(async (): Promise<number> => {
      return 0;
    });
  jest
    .spyOn(CloudSavingsBillReader, "measureProject")
    .mockImplementation(async (): Promise<number> => {
      return 0;
    });
});

afterEach(() => {
  jest.restoreAllMocks();
});

// One read of the connection's costs, as a read runs the lane; what it asked Cost Management.
async function readCosts(data: {
  tenant: FakeAzureCostManagement;
  state: CloudConnectionPullState;
}): Promise<{ outcome: CloudCostsLaneOutcome; asked: Array<FakeCostQuery> }> {
  const before: number = data.tenant.queries.length;
  const outcome: CloudCostsLaneOutcome = await CloudConnectionLanes.runCosts({
    projectId: PROJECT,
    provider: CloudProvider.Azure,
    connectionId: CONNECTION,
    connector: new AzureCloudConnector(),
    settings: SETTINGS,
    state: data.state,
    transport: data.tenant.api.transport,
    now: data.tenant.clock.now(),
    clock: (): Date => {
      return data.tenant.clock.now();
    },
    sleep: async (milliseconds: number): Promise<void> => {
      await data.tenant.clock.sleep(milliseconds);
    },
    deadlineMs: Date.now() + 8 * 60 * 1000,
    readIntervalMs: READ_INTERVAL_MS,
  });

  return { outcome, asked: data.tenant.queries.slice(before) };
}

function summaryOf(accountId: string): CloudAccountCostSummary | null {
  return readCloudAccountCostSummary(summaries.get(accountId));
}

// Each query asked, by its first page: its cost type and days.
function queriesOf(asked: Array<FakeCostQuery>): Array<string> {
  return asked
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

/*
 * The days written for an account on a basis, joined: each day once - a
 * day written twice fails the test.
 */
function writtenDays(
  accountId: string,
  basis: CloudCostBasis,
): Array<{ start: string; end: string }> {
  const spans: Array<{ start: Date; end: Date }> = written
    .filter((write: Written): boolean => {
      return (
        write.accounts.includes(accountId.toLowerCase()) &&
        (!write.bases || write.bases.includes(basis))
      );
    })
    .map((write: Written): { start: Date; end: Date } => {
      return { start: write.window.start, end: write.window.end };
    })
    .sort((a: { start: Date }, b: { start: Date }): number => {
      return a.start.getTime() - b.start.getTime();
    });
  const joined: Array<{ start: Date; end: Date }> = [];

  for (const span of spans) {
    const last: { start: Date; end: Date } | undefined =
      joined[joined.length - 1];

    if (last && span.start.getTime() < last.end.getTime()) {
      throw new Error(
        `${basis} written twice for the days from ${span.start.toISOString()}`,
      );
    }

    if (last && span.start.getTime() === last.end.getTime()) {
      last.end = span.end;
    } else {
      joined.push({ ...span });
    }
  }

  return joined.map(
    (span: { start: Date; end: Date }): { start: string; end: string } => {
      return { start: span.start.toISOString(), end: span.end.toISOString() };
    },
  );
}

const AMOUNT_OF: Readonly<
  Record<CloudCostBasis, (record: CloudCostRecord) => number | undefined>
> = {
  [CloudCostBasis.Billed]: (record: CloudCostRecord): number => {
    return record.amount;
  },
  [CloudCostBasis.Amortized]: (record: CloudCostRecord): number | undefined => {
    return record.amortizedAmount;
  },
  [CloudCostBasis.Net]: (record: CloudCostRecord): number | undefined => {
    return record.netAmount;
  },
};

/*
 * Every write of the account brought each of its days whole: a cost for
 * every resource on each day, on each basis it wrote ($1.25 each, as the
 * fake bills them).
 */
function expectWholeDays(accountId: string, resources: number): void {
  const writes: Array<Written> = written.filter((write: Written): boolean => {
    return write.accounts.includes(accountId.toLowerCase());
  });

  expect(writes.length).toBeGreaterThan(0);

  for (const write of writes) {
    const days: number = Math.round(
      (write.window.end.getTime() - write.window.start.getTime()) / DAY_MS,
    );
    const records: Array<CloudCostRecord> = write.records.filter(
      (record: CloudCostRecord): boolean => {
        const at: number = Date.parse(`${record.day}T00:00:00.000Z`);

        return (
          record.accountId.toLowerCase() === accountId.toLowerCase() &&
          at >= write.window.start.getTime() &&
          at < write.window.end.getTime()
        );
      },
    );

    expect(records).toHaveLength(days * resources);

    for (const basis of write.bases || CLOUD_COST_BASES) {
      expect(
        records.every((record: CloudCostRecord): boolean => {
          return AMOUNT_OF[basis](record) === 1.25;
        }),
      ).toBe(true);
    }
  }
}

// The tenant held within OneUptime's two thirds of every documented quota, and never turned away.
function expectWithinQuotas(tenant: FakeAzureCostManagement): void {
  expect(tenant.refused()).toEqual([]);
  expect(tenant.mostQpuInWindow.get(10_000)).toBeLessThanOrEqual(8);
  expect(tenant.mostQpuInWindow.get(60_000)).toBeLessThanOrEqual(40);
  expect(tenant.mostQpuInWindow.get(3_600_000)).toBeLessThanOrEqual(400);
}

/*
 * The connection's reads, five minutes apart, until the account says
 * Reading or `most` reads are done; the share each queued read said was
 * read so far.
 */
async function readUntilRead(data: {
  tenant: FakeAzureCostManagement;
  state: CloudConnectionPullState;
  accountId: string;
  most: number;
}): Promise<{ reads: number; shares: Array<number> }> {
  const shares: Array<number> = [];
  let reads: number = 0;

  while (
    summaryOf(data.accountId)?.state !== CloudCostState.Reading &&
    reads < data.most
  ) {
    const readAt: number = data.tenant.clock.nowMs;
    const { outcome } = await readCosts(data);
    const summary: CloudAccountCostSummary | null = summaryOf(data.accountId);

    reads++;
    expect(outcome.ran).toBe(true);

    if (summary?.state === CloudCostState.Queued) {
      // When it is read next, as its page says: at a read to come, not long from now.
      const nextReadAt: number = Date.parse(summary.nextReadAt || "");

      expect(nextReadAt).toBeGreaterThan(readAt);
      expect(nextReadAt).toBeLessThanOrEqual(
        data.tenant.clock.nowMs + 2 * READ_INTERVAL_MS,
      );

      const share: RegExpExecArray | null = SHARE_READ.exec(
        outcome.warnings.join(" "),
      );

      shares.push(share ? Number(share[1]) : 0);
    }

    data.tenant.clock.advance(READ_INTERVAL_MS);
  }

  return { reads, shares };
}

describe("an Azure subscription too large for one read", () => {
  test("a subscription of 1,200 resources is read a few days at a time, each read carrying on where the last stopped, until every day is read", async () => {
    const clock: FakeClock = new FakeClock(START);
    const tenant: FakeAzureCostManagement = new FakeAzureCostManagement({
      clock,
      resourcesPerSubscription: 1200,
      entityRequestsPerMinute: 4,
      answerMs: 3000,
    });
    const state: CloudConnectionPullState = { accounts: [LARGE] };

    const { reads, shares } = await readUntilRead({
      tenant,
      state,
      accountId: LARGE,
      most: 24,
    });

    // Before #12584 it never was: each read asked the same first pages again.
    expect(summaryOf(LARGE)?.state).toBe(CloudCostState.Reading);
    expect(reads).toBeLessThanOrEqual(8);

    // Each queued read further on than the one before.
    expect(shares.length).toBe(reads - 1);
    for (let index: number = 1; index < shares.length; index++) {
      expect(shares[index]!).toBeGreaterThan(shares[index - 1]!);
    }

    // Every day of a first read's written once on each basis, each with every resource's cost.
    for (const basis of CLOUD_COST_BASES) {
      expect(writtenDays(LARGE, basis)).toEqual([FIRST_WINDOW]);
    }
    expectWholeDays(LARGE, 1200);
    expectWithinQuotas(tenant);

    // Read to its end: nothing pending, nothing in progress, and read as of now.
    expect(state.costsPending).toBeUndefined();
    expect(state.azureCostReads).toBeUndefined();
    expect(state.costAccountsReadAt?.[LARGE]).toBeDefined();
    expect(state.azureActualCostsReadAt?.[LARGE]).toBeDefined();
    // The days a query of it asks for, learnt: a month at most.
    expect(state.azureCostQueryDays).toEqual({ [LARGE]: 31 });
  });

  test("twelve hours on, its whole read is the last week's amortized cost: one read, in the days its queries now ask for", async () => {
    const clock: FakeClock = new FakeClock(START);
    const tenant: FakeAzureCostManagement = new FakeAzureCostManagement({
      clock,
      resourcesPerSubscription: 1200,
      entityRequestsPerMinute: 4,
      answerMs: 3000,
    });
    const state: CloudConnectionPullState = { accounts: [LARGE] };

    await readUntilRead({ tenant, state, accountId: LARGE, most: 24 });
    expect(summaryOf(LARGE)?.state).toBe(CloudCostState.Reading);

    written = [];
    clock.advance(12 * 60 * 60 * 1000);

    const { outcome, asked } = await readCosts({ tenant, state });

    expect(outcome.ran).toBe(true);
    expect(outcome.warnings).toEqual([]);
    expect(queriesOf(asked)).toEqual(["amortized 2026-11-14..2026-11-21"]);
    expect(asked).toHaveLength(2);
    expect(written).toHaveLength(1);
    expect(written[0]).toMatchObject({
      window: {
        start: new Date("2026-11-14T00:00:00.000Z"),
        end: new Date("2026-11-22T00:00:00.000Z"),
      },
      bases: [CloudCostBasis.Amortized, CloudCostBasis.Net],
      accounts: [LARGE],
    });
    expectWholeDays(LARGE, 1200);
    expect(summaryOf(LARGE)?.state).toBe(CloudCostState.Reading);
    expect(state.azureCostReads).toBeUndefined();
    expectWithinQuotas(tenant);
  });

  test("a read whose costs cannot be written is read again from where the last written read stopped: no day missed", async () => {
    const clock: FakeClock = new FakeClock(START);
    const tenant: FakeAzureCostManagement = new FakeAzureCostManagement({
      clock,
      resourcesPerSubscription: 1200,
      entityRequestsPerMinute: 4,
      answerMs: 3000,
    });
    const state: CloudConnectionPullState = { accounts: [LARGE] };

    // Two reads written: the first, and one that read November's amortized cost.
    for (let read: number = 0; read < 2; read++) {
      await readCosts({ tenant, state });
      clock.advance(READ_INTERVAL_MS);
    }

    const kept: CloudConnectionPullState["azureCostReads"] = JSON.parse(
      JSON.stringify(state.azureCostReads),
    );

    expect(kept?.[LARGE]).toBeDefined();

    // The third reads on, and its costs cannot be written.
    isWriterAway = true;

    const lost: {
      outcome: CloudCostsLaneOutcome;
      asked: Array<FakeCostQuery>;
    } = await readCosts({ tenant, state });

    expect(lost.outcome.warnings).toContain(
      "Could not keep the accounts' costs: the costs database is away",
    );
    expect(state.azureCostReads).toEqual(kept);

    // Tried again within the hour: it asks for the same days again.
    isWriterAway = false;
    clock.advance(CLOUD_COSTS_RETRY_MS);

    const again: {
      outcome: CloudCostsLaneOutcome;
      asked: Array<FakeCostQuery>;
    } = await readCosts({ tenant, state });

    expect(queriesOf(again.asked)[0]).toBe(queriesOf(lost.asked)[0]);

    clock.advance(READ_INTERVAL_MS);
    await readUntilRead({ tenant, state, accountId: LARGE, most: 24 });

    expect(summaryOf(LARGE)?.state).toBe(CloudCostState.Reading);
    for (const basis of CLOUD_COST_BASES) {
      expect(writtenDays(LARGE, basis)).toEqual([FIRST_WINDOW]);
    }
    expectWholeDays(LARGE, 1200);
  });

  test("pages of a thousand rows, as some tenants are answered: more reads, every day still read once", async () => {
    const clock: FakeClock = new FakeClock(START);
    const tenant: FakeAzureCostManagement = new FakeAzureCostManagement({
      clock,
      resourcesPerSubscription: 1200,
      pageSize: 1000,
      entityRequestsPerMinute: 4,
      answerMs: 3000,
    });
    const state: CloudConnectionPullState = { accounts: [LARGE] };

    const { reads } = await readUntilRead({
      tenant,
      state,
      accountId: LARGE,
      most: 60,
    });

    expect(summaryOf(LARGE)?.state).toBe(CloudCostState.Reading);
    expect(reads).toBeLessThanOrEqual(45);
    for (const basis of CLOUD_COST_BASES) {
      expect(writtenDays(LARGE, basis)).toEqual([FIRST_WINDOW]);
    }
    expectWholeDays(LARGE, 1200);
    expectWithinQuotas(tenant);
  });

  test("a small subscription beside it is read whole as soon as the large one is under way, not after it", async () => {
    const clock: FakeClock = new FakeClock(START);
    const tenant: FakeAzureCostManagement = new FakeAzureCostManagement({
      clock,
      resourcesOf: (subscriptionId: string): number => {
        return subscriptionId === LARGE ? 1200 : 2;
      },
      entityRequestsPerMinute: 4,
      answerMs: 3000,
    });
    // The large one listed first.
    const state: CloudConnectionPullState = { accounts: [LARGE, SMALL] };

    accountIds = [LARGE, SMALL];

    const small: { reads: number } = await readUntilRead({
      tenant,
      state,
      accountId: SMALL,
      most: 24,
    });

    expect(summaryOf(SMALL)?.state).toBe(CloudCostState.Reading);
    expect(small.reads).toBeLessThanOrEqual(3);
    expect(summaryOf(LARGE)?.state).toBe(CloudCostState.Queued);

    // Never half read: its two queries over a first read's days, once each.
    expect(
      queriesOf(
        tenant.queries.filter((query: FakeCostQuery): boolean => {
          return query.subscriptionId === SMALL;
        }),
      ),
    ).toEqual([
      "amortized 2026-09-01..2026-11-20",
      "actual 2026-09-01..2026-11-20",
    ]);

    await readUntilRead({ tenant, state, accountId: LARGE, most: 24 });

    expect(summaryOf(LARGE)?.state).toBe(CloudCostState.Reading);
    for (const basis of CLOUD_COST_BASES) {
      expect(writtenDays(LARGE, basis)).toEqual([FIRST_WINDOW]);
      expect(writtenDays(SMALL, basis)).toEqual([FIRST_WINDOW]);
    }
    expectWholeDays(LARGE, 1200);
    expectWholeDays(SMALL, 2);
    expectWithinQuotas(tenant);
    expect(state.costsPending).toBeUndefined();
  });
});
