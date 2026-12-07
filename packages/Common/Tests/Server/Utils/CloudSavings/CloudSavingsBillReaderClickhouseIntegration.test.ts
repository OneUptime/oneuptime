import {
  afterAll,
  afterEach,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import AnalyticsBaseModel from "../../../../Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import CloudCost from "../../../../Models/AnalyticsModels/CloudCost";
import CloudResource from "../../../../Models/DatabaseModels/CloudResource";
import CloudSavingsAction from "../../../../Models/DatabaseModels/CloudSavingsAction";
import { ClickHouseClientConfigOptions } from "../../../../Server/Infrastructure/ClickhouseConfig";
import ClickhouseDatabase, {
  ClickhouseClient,
} from "../../../../Server/Infrastructure/ClickhouseDatabase";
import CloudCostService from "../../../../Server/Services/CloudCostService";
import CloudResourceService from "../../../../Server/Services/CloudResourceService";
import CloudSavingsActionService from "../../../../Server/Services/CloudSavingsActionService";
import { getQuerySettings } from "../../../../Server/Utils/AnalyticsDatabase/QuerySettingsHelper";
import {
  SQL,
  Statement,
} from "../../../../Server/Utils/AnalyticsDatabase/Statement";
import StatementGenerator from "../../../../Server/Utils/AnalyticsDatabase/StatementGenerator";
import UpdateByID from "../../../../Server/Types/Database/UpdateByID";
import CloudSavingsBillReader, {
  CLOUD_SAVINGS_MEASURED_PER_RUN,
} from "../../../../Server/Utils/CloudSavings/CloudSavingsBillReader";
import {
  ClickhouseExecuteOptions,
  Results,
} from "../../../../Server/Services/AnalyticsDatabaseService";
import Includes from "../../../../Types/BaseDatabase/Includes";
import AnalyticsTableName from "../../../../Types/AnalyticsDatabase/AnalyticsTableName";
import TableColumnType from "../../../../Types/AnalyticsDatabase/TableColumnType";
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
import timers from "timers";

/*
 * PROVED BY THE BILL, AGAINST CLICKHOUSE (#11010): the bill reader's
 * statements, as ClickHouse runs them over the cloud cost table the cost
 * lane writes - what a resource was billed the week before its change and
 * on the settled days after, under every id its cloud's bill may name it
 * by, and whether the account's costs were read through to the end.
 *
 * One account's changes are read together, in two statements (#12272).
 * The statement each change sent before is kept here (costStatementBefore)
 * and run beside them: every change is judged as it judged it, and a
 * hundred changes in one busy account read a fraction of the rows.
 *
 * Opt in with TEST_CLICKHOUSE_URL, a local, disposable server, e.g.
 *
 *   TEST_CLICKHOUSE_URL=http://default:password@127.0.0.1:8123 \
 *   npx jest Tests/Server/Utils/CloudSavings/CloudSavingsBillReaderClickhouseIntegration.test.ts
 *
 * It creates a database of its own, and drops it afterwards. Common's
 * jest environment is jsdom, whose timers the ClickHouse client cannot
 * unref: the suite runs on Node's own.
 */

const endpoint: string | undefined = process.env["TEST_CLICKHOUSE_URL"];

const integration: typeof describe.skip = endpoint ? describe : describe.skip;

jest.setTimeout(120000);

const database: string = `cloud_savings_bill_test_${process.pid}_${Date.now()}`;

const PROJECT_ID: ObjectID = ObjectID.generate();
const ACCOUNT_ID: ObjectID = ObjectID.generate();
const OTHER_PROJECT_ID: ObjectID = ObjectID.generate();
const CONNECTION_ID: ObjectID = ObjectID.generate();
const VOLUME: string = "vol-0123456789abcdef0";
const VOLUME_ARN: string = `arn:aws:ec2:eu-west-1:123456789012:volume/${VOLUME}`;
const SUBSCRIPTION: string = "6f0b7c1a-1d2e-4f3a-9b8c-7d6e5f4a3b2c";
const DISK_ARM_ID: string = `/subscriptions/${SUBSCRIPTION}/resourceGroups/RG-Dev/providers/Microsoft.Compute/disks/Orders-Data`;

// The change: a volume deleted on 10 November 2026, mid-afternoon UTC.
const APPLIED_AT: Date = new Date("2026-11-10T15:00:00Z");

function utcDay(iso: string, days: number = 0): Date {
  return OneUptimeDate.addRemoveDays(new Date(`${iso}T00:00:00Z`), days);
}

interface CostRow {
  projectId?: ObjectID;
  resourceId: string;
  day: Date;
  cost: number;
  provider?: CloudProvider;
}

function row(data: CostRow): JSONObject {
  return {
    projectId: (data.projectId || PROJECT_ID).toString(),
    cloudAccountId: ACCOUNT_ID.toString(),
    cloudConnectionId: CONNECTION_ID.toString(),
    provider: data.provider || CloudProvider.AWS,
    accountId: "123456789012",
    day: OneUptimeDate.toClickhouseDateTime(data.day),
    service: "Amazon Elastic Compute Cloud",
    region: "eu-west-1",
    resourceId: data.resourceId,
    cost: data.cost,
    currency: "USD",
    readAt: OneUptimeDate.toClickhouseDateTime(data.day),
    tags: {},
  };
}

// A day's rows from the 3rd to `lastDay`: the volume's, and another resource's.
function bill(data: {
  volumeKey: string;
  provider?: CloudProvider;
  volumeAfter: number;
  lastDay: string;
}): Array<JSONObject> {
  const rows: Array<JSONObject> = [];

  for (
    let day: Date = utcDay("2026-11-03");
    day.getTime() <= utcDay(data.lastDay).getTime();
    day = OneUptimeDate.addRemoveDays(day, 1)
  ) {
    const isBefore: boolean = day.getTime() < utcDay("2026-11-10").getTime();
    const isChangeDay: boolean =
      day.getTime() === utcDay("2026-11-10").getTime();

    rows.push(
      row({
        resourceId: data.volumeKey,
        day,
        // 10 a day before; the change's own day is in neither window.
        cost: isBefore ? 10 : isChangeDay ? 6 : data.volumeAfter,
        ...(data.provider ? { provider: data.provider } : {}),
      }),
    );
    // The account's other costs, every day: its costs were read.
    rows.push(row({ resourceId: "i-0other00000000000", day, cost: 5 }));
    // Another project's volume of the same id is never counted.
    rows.push(
      row({
        projectId: OTHER_PROJECT_ID,
        resourceId: data.volumeKey,
        day,
        cost: 1000,
      }),
    );
  }

  return rows;
}

/*
 * The statement each change sent before #12272, as it was: all of its
 * account's rows from the start of its before-window, its ids looked for
 * in each sum.
 */
function costStatementBefore(data: {
  projectId: ObjectID;
  cloudAccountId: ObjectID;
  keys: Array<string>;
  windows: CloudSavingsMeasureWindows;
}): Statement {
  const lastDay: Date = addUtcDays(data.windows.afterEnd, -1);
  const statement: Statement = SQL`SELECT sumIf(cost, resourceId IN ${{
    type: TableColumnType.Text,
    value: new Includes(data.keys),
  }} AND day >= ${{
    type: TableColumnType.Date,
    value: data.windows.beforeStart,
  }} AND day < ${{
    type: TableColumnType.Date,
    value: data.windows.beforeEnd,
  }}) AS beforeTotal, uniqExactIf(toDate(day, 'UTC'), resourceId IN ${{
    type: TableColumnType.Text,
    value: new Includes(data.keys),
  }} AND day >= ${{
    type: TableColumnType.Date,
    value: data.windows.beforeStart,
  }} AND day < ${{
    type: TableColumnType.Date,
    value: data.windows.beforeEnd,
  }} AND cost != 0) AS beforeDays, sumIf(cost, resourceId IN ${{
    type: TableColumnType.Text,
    value: new Includes(data.keys),
  }} AND day >= ${{
    type: TableColumnType.Date,
    value: data.windows.afterStart,
  }} AND day < ${{
    type: TableColumnType.Date,
    value: data.windows.afterEnd,
  }}) AS afterTotal, countIf(day >= ${{
    type: TableColumnType.Date,
    value: lastDay,
  }} AND day < ${{
    type: TableColumnType.Date,
    value: data.windows.afterEnd,
  }}) AS lastDayRows FROM ${AnalyticsTableName.CloudCost} WHERE projectId = ${{
    type: TableColumnType.ObjectID,
    value: data.projectId,
  }} AND cloudAccountId = ${{
    type: TableColumnType.ObjectID,
    value: data.cloudAccountId,
  }} AND day >= ${{
    type: TableColumnType.Date,
    value: data.windows.beforeStart,
  }}`;

  statement.append(
    getQuerySettings({
      maxExecutionTimeInSeconds: 60,
      timeoutOverflowMode: "throw",
    }),
  );

  return statement;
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

function action(
  overrides: Partial<Record<keyof CloudSavingsAction, unknown>> = {},
): CloudSavingsAction {
  const change: CloudSavingsAction = new CloudSavingsAction();

  change.id = ObjectID.generate();
  change.projectId = PROJECT_ID;
  change.cloudAccountId = ACCOUNT_ID;
  change.provider = CloudProvider.AWS;
  change.resourceId = VOLUME_ARN;
  change.target = {
    provider: CloudProvider.AWS,
    type: CloudSavingsTargetType.Volume,
    id: VOLUME,
    location: "eu-west-1",
    account: "123456789012",
  };
  change.monthlySavings = 300;
  change.status = CloudSavingsActionStatus.Applied;
  change.appliedAt = APPLIED_AT;

  return Object.assign(change, overrides);
}

integration("the bill reader, against ClickHouse", () => {
  let clickhouse: ClickhouseDatabase;
  let client: ClickhouseClient;
  let original:
    | { database: ClickhouseDatabase; databaseClient: ClickhouseClient | null }
    | undefined;
  const written: Array<JSONObject> = [];
  // The same, by the change written to.
  const writtenById: Map<string, JSONObject> = new Map();
  const jsdomTimers: {
    setTimeout: typeof globalThis.setTimeout;
    clearTimeout: typeof globalThis.clearTimeout;
  } = {
    setTimeout: globalThis.setTimeout,
    clearTimeout: globalThis.clearTimeout,
  };

  async function load(rows: Array<JSONObject>): Promise<void> {
    await client.command({
      query: `TRUNCATE TABLE ${database}.${new CloudCost().tableName}`,
    });
    await client.insert({
      table: `${database}.${new CloudCost().tableName}`,
      values: rows,
      format: "JSONEachRow",
    });
  }

  // What each statement the reader sends cost, by the query id it is sent under.
  interface Sent {
    queryIds: Array<string>;
  }

  function recordStatements(prefix: string): Sent {
    const sent: Sent = { queryIds: [] };
    const executeQuery: typeof CloudCostService.executeQuery =
      CloudCostService.executeQuery.bind(CloudCostService);

    jest
      .spyOn(CloudCostService, "executeQuery")
      .mockImplementation(
        async (
          statement: Statement | string,
          options?: ClickhouseExecuteOptions,
        ): Promise<Results> => {
          const queryId: string = `${prefix}_${sent.queryIds.length}`;

          sent.queryIds.push(queryId);
          return await executeQuery(statement, {
            ...(options || {}),
            queryId,
          });
        },
      );

    return sent;
  }

  interface Cost {
    statements: number;
    readRows: number;
    readBytes: number;
    durationMs: number;
  }

  async function costOf(sent: Sent): Promise<Cost> {
    await client.command({ query: "SYSTEM FLUSH LOGS" });

    const result: { json: () => Promise<unknown> } = await client.query({
      query: `SELECT count() AS statements, sum(read_rows) AS readRows, sum(read_bytes) AS readBytes, sum(query_duration_ms) AS durationMs FROM system.query_log WHERE type = 'QueryFinish' AND query_id IN {ids:Array(String)}`,
      query_params: { ids: sent.queryIds },
      format: "JSON",
    });
    const row: JSONObject =
      ((await result.json()) as { data: Array<JSONObject> }).data[0] || {};

    return {
      statements: Number(row["statements"]),
      readRows: Number(row["readRows"]),
      readBytes: Number(row["readBytes"]),
      durationMs: Number(row["durationMs"]),
    };
  }

  // What measuring each change writes back, as its own statement judged it before #12272.
  async function updatesBefore(
    changes: Array<CloudSavingsAction>,
    now: Date,
  ): Promise<Map<string, JSONObject>> {
    const updates: Map<string, JSONObject> = new Map();

    for (const change of changes) {
      const appliedAt: Date = new Date(change.appliedAt!);
      const windows: CloudSavingsMeasureWindows = getCloudSavingsMeasureWindows(
        {
          appliedAt,
          now,
          undoneAt: change.undoneAt,
        },
      );
      const keys: Array<string> = CloudSavingsBillReader.getCostKeys({
        action: change,
      });
      let row: JSONObject | undefined = undefined;

      if (keys.length > 0) {
        const result: Results = await CloudCostService.executeQuery(
          costStatementBefore({
            projectId: change.projectId!,
            cloudAccountId: change.cloudAccountId!,
            keys,
            windows,
          }),
        );

        row = ((await result.json()) as unknown as { data: Array<JSONObject> })
          .data[0];
      }

      const judgement: CloudSavingsJudgement = judgeCloudSavings({
        windows,
        costs: readCostRowBefore(row, windows),
        promisedMonthly: Number(change.monthlySavings) || 0,
        appliedAt,
        now,
      });

      updates.set(change.id!.toString(), {
        measurement: judgement.measurement,
        measuredAt: now,
        ...(judgement.costBeforeDaily !== undefined
          ? { costBeforeDaily: judgement.costBeforeDaily }
          : {}),
        ...(judgement.costAfterDaily !== undefined
          ? { costAfterDaily: judgement.costAfterDaily }
          : {}),
        ...(judgement.realisedMonthlySavings !== undefined
          ? { realisedMonthlySavings: judgement.realisedMonthlySavings }
          : {}),
      } as unknown as JSONObject);
    }

    return updates;
  }

  // What measuring the changes as a project's run writes back, by change.
  async function updatesAfter(
    changes: Array<CloudSavingsAction>,
    now: Date,
  ): Promise<Map<string, JSONObject>> {
    writtenById.clear();

    const findBy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(CloudSavingsActionService, "findBy")
      .mockResolvedValue(changes as never);

    try {
      await CloudSavingsBillReader.measureProject({
        projectId: PROJECT_ID,
        now,
      });
    } finally {
      findBy.mockRestore();
    }

    return new Map(writtenById);
  }

  async function measure(
    change: CloudSavingsAction,
    now: string,
  ): Promise<{ done: boolean; update: JSONObject }> {
    written.length = 0;
    const done: boolean = await CloudSavingsBillReader.measure({
      action: change,
      now: new Date(now),
    });

    return { done, update: written[0] || {} };
  }

  beforeAll(async (): Promise<void> => {
    globalThis.setTimeout = timers.setTimeout as typeof globalThis.setTimeout;
    globalThis.clearTimeout =
      timers.clearTimeout as typeof globalThis.clearTimeout;

    const url: URL = new URL(endpoint!);

    if (!["localhost", "127.0.0.1", "[::1]"].includes(url.hostname)) {
      throw new Error(
        "TEST_CLICKHOUSE_URL must point at a local, disposable ClickHouse server.",
      );
    }

    const options: ClickHouseClientConfigOptions = {
      url: `${url.protocol}//${url.host}`,
      username: decodeURIComponent(url.username) || "default",
      password: decodeURIComponent(url.password),
      database,
      request_timeout: 60000,
    };

    // Connecting creates the database.
    clickhouse = new ClickhouseDatabase(options);
    client = await clickhouse.connect(options);

    const model: AnalyticsBaseModel = new CloudCost();
    const generator: StatementGenerator<AnalyticsBaseModel> =
      new StatementGenerator<AnalyticsBaseModel>({
        modelType: CloudCost as unknown as { new (): AnalyticsBaseModel },
        database: clickhouse,
      });
    const columns: Statement = generator.toColumnsCreateStatement(
      model.tableColumns,
    );

    await client.command({
      query: `CREATE TABLE ${database}.${model.tableName} (${columns.query}) ENGINE = ${model.tableEngine} PARTITION BY (${model.partitionKey}) PRIMARY KEY (${model.primaryKeys.join(", ")}) ORDER BY (${model.sortKeys.join(", ")})`,
      query_params: columns.query_params,
    });

    original = {
      database: CloudCostService.database,
      databaseClient: CloudCostService.databaseClient,
    };
    CloudCostService.database = clickhouse;
    CloudCostService.databaseClient = client;

    // What the reader writes back to the change.
    jest
      .spyOn(CloudSavingsActionService, "updateOneById")
      .mockImplementation(
        async (data: UpdateByID<CloudSavingsAction>): Promise<number> => {
          written.push(data.data as unknown as JSONObject);
          writtenById.set(
            data.id.toString(),
            data.data as unknown as JSONObject,
          );
          return 1;
        },
      );
    // No change here is made to a resource OneUptime holds.
    jest
      .spyOn(CloudResourceService, "findBy")
      .mockResolvedValue([] as Array<CloudResource>);
  });

  afterEach(() => {
    written.length = 0;
  });

  afterAll(async (): Promise<void> => {
    jest.restoreAllMocks();

    if (original) {
      CloudCostService.database = original.database;
      CloudCostService.databaseClient = original.databaseClient;
    }

    if (client) {
      await client.command({ query: `DROP DATABASE IF EXISTS ${database}` });
      await client.close();
    }

    globalThis.setTimeout = jsdomTimers.setTimeout;
    globalThis.clearTimeout = jsdomTimers.clearTimeout;
  });

  test("a deleted volume's bill fell to nothing: realised, the fall made a month", async () => {
    await load(
      bill({ volumeKey: VOLUME_ARN, volumeAfter: 0, lastDay: "2026-11-15" }),
    );

    // On the 16th the 11th to the 14th have settled.
    const { done, update } = await measure(action(), "2026-11-16T09:00:00Z");

    expect(done).toBe(true);
    expect(update).toMatchObject({
      measurement: CloudSavingsMeasurement.Realised,
      costBeforeDaily: 10,
      costAfterDaily: 0,
      realisedMonthlySavings: 304.38,
    });
  });

  test("a resource billed by its bare id is found by the id its change was made to", async () => {
    await load(
      bill({ volumeKey: VOLUME, volumeAfter: 0, lastDay: "2026-11-15" }),
    );

    expect(
      (await measure(action(), "2026-11-16T09:00:00Z")).update,
    ).toMatchObject({ measurement: CloudSavingsMeasurement.Realised });
  });

  test("an Azure disk is found whatever case its bill writes its ARM id in", async () => {
    await load(
      bill({
        volumeKey: DISK_ARM_ID.toLowerCase(),
        provider: CloudProvider.Azure,
        volumeAfter: 0,
        lastDay: "2026-11-15",
      }),
    );

    const { update } = await measure(
      action({
        provider: CloudProvider.Azure,
        resourceId: DISK_ARM_ID,
        target: {
          provider: CloudProvider.Azure,
          type: CloudSavingsTargetType.Volume,
          resourceGroup: "RG-Dev",
          id: "Orders-Data",
          armId: DISK_ARM_ID,
          location: "westeurope",
          account: SUBSCRIPTION,
        },
      }),
      "2026-11-16T09:00:00Z",
    );

    expect(update).toMatchObject({
      measurement: CloudSavingsMeasurement.Realised,
      costBeforeDaily: 10,
    });
  });

  test("a bill that hardly fell is not seen", async () => {
    await load(
      bill({ volumeKey: VOLUME_ARN, volumeAfter: 9.5, lastDay: "2026-11-15" }),
    );

    expect(
      (await measure(action(), "2026-11-16T09:00:00Z")).update,
    ).toMatchObject({
      measurement: CloudSavingsMeasurement.NotSeen,
      costAfterDaily: 9.5,
      realisedMonthlySavings: 15.22,
    });
  });

  test("while the account's costs are not read through the settled days, it keeps measuring", async () => {
    // The account's last costs read are the 12th's: the 13th and 14th are not in yet.
    await load(
      bill({ volumeKey: VOLUME_ARN, volumeAfter: 0, lastDay: "2026-11-12" }),
    );

    const { done, update } = await measure(action(), "2026-11-16T09:00:00Z");

    expect(done).toBe(false);
    expect(update).toMatchObject({
      measurement: CloudSavingsMeasurement.Measuring,
      costBeforeDaily: 10,
    });
  });

  test("a resource its cloud never billed by name cannot be measured", async () => {
    await load(
      bill({
        volumeKey: "vol-0ffffffffffffffff",
        volumeAfter: 0,
        lastDay: "2026-11-15",
      }),
    );

    expect(
      (await measure(action(), "2026-11-16T09:00:00Z")).update,
    ).toMatchObject({ measurement: CloudSavingsMeasurement.CannotMeasure });
  });

  test("a change undone the day after it is too short to prove, and says so", async () => {
    await load(
      bill({ volumeKey: VOLUME_ARN, volumeAfter: 0, lastDay: "2026-11-15" }),
    );

    expect(
      (
        await measure(
          action({
            status: CloudSavingsActionStatus.Undone,
            undoneAt: new Date("2026-11-12T09:00:00Z"),
          }),
          "2026-11-16T09:00:00Z",
        )
      ).update,
    ).toMatchObject({ measurement: CloudSavingsMeasurement.CannotMeasure });
  });

  test.each([1, 2, 3])(
    "an account's changes, read together, are each judged as its own statement judged it (seed %i)",
    async (seed: number) => {
      // Seeded (Tests/Helpers/SeededRandom), so a failure is the same failure again.
      const random: SeededRandom = seededRandom(seed);
      const pick: <T>(values: Array<T>) => T = <T>(values: Array<T>): T => {
        return values[Math.floor(random() * values.length)]!;
      };
      const now: Date = new Date("2026-11-30T09:00:00Z");
      const accounts: Array<ObjectID> = [ACCOUNT_ID, ObjectID.generate()];
      const ids: Array<string> = ["vol-1", "vol-2", "vol-3", "i-0web", "disk"];
      const keyOf: (id: string, form: number) => string = (
        id: string,
        form: number,
      ): string => {
        return form === 0
          ? `arn:aws:ec2:eu-west-1:123456789012:volume/${id}`
          : id;
      };
      const rows: Array<JSONObject> = [];

      // 45 days of costs; an account's last days may not be read yet; some credits cancel a day out.
      for (const accountId of accounts) {
        const lastDay: Date = utcDay("2026-11-29", -Math.floor(random() * 4));

        for (
          let day: Date = utcDay("2026-10-15");
          day.getTime() <= lastDay.getTime();
          day = OneUptimeDate.addRemoveDays(day, 1)
        ) {
          rows.push({
            ...row({ resourceId: "", day, cost: 1 }),
            cloudAccountId: accountId.toString(),
          });

          for (const id of ids) {
            for (let form: number = 0; form < 2; form++) {
              if (random() < 0.35) {
                continue;
              }

              const cost: number = pick([0, 0, 0.25, 0.5, 1, 2.5, 10, -0.5]);

              rows.push({
                ...row({
                  resourceId: keyOf(id, form),
                  day,
                  cost,
                  ...(random() < 0.2 ? { projectId: OTHER_PROJECT_ID } : {}),
                }),
                cloudAccountId: accountId.toString(),
              });

              if (random() < 0.1) {
                rows.push({
                  ...row({ resourceId: keyOf(id, form), day, cost: -cost }),
                  cloudAccountId: accountId.toString(),
                  service: "Credits",
                });
              }
            }
          }
        }
      }

      await load(rows);

      const changes: Array<CloudSavingsAction> = [];
      const count: number = 10 + Math.floor(random() * 30);

      for (let index: number = 0; index < count; index++) {
        const id: string = pick(ids);
        const appliedAt: Date = new Date(
          utcDay("2026-11-01").getTime() + random() * 29 * 86400000,
        );

        changes.push(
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
            appliedAt,
            ...(random() < 0.25
              ? {
                  status: CloudSavingsActionStatus.Undone,
                  undoneAt: new Date(
                    appliedAt.getTime() +
                      random() * (now.getTime() - appliedAt.getTime()),
                  ),
                }
              : {}),
            monthlySavings: pick([0, 3, 30, 300, 3000]),
          }),
        );
      }

      const before: Map<string, JSONObject> = await updatesBefore(changes, now);
      const sent: Sent = recordStatements(`savings_${seed}_${Date.now()}`);
      let after: Map<string, JSONObject>;

      try {
        after = await updatesAfter(changes, now);
      } finally {
        jest.mocked(CloudCostService.executeQuery).mockRestore();
      }

      expect(after).toEqual(before);
      expect(after.size).toBe(count);
      expect(sent.queryIds.length).toBeLessThanOrEqual(2 * accounts.length);
    },
  );

  test("a hundred changes in a busy account: two statements, a fraction of the rows", async () => {
    const now: Date = new Date("2026-11-30T09:00:00Z");
    const resources: number = 4000;
    const rows: Array<JSONObject> = [];

    // 30 days of a busy account's bill, a row a resource a day.
    for (
      let day: Date = utcDay("2026-10-31");
      day.getTime() <= utcDay("2026-11-29").getTime();
      day = OneUptimeDate.addRemoveDays(day, 1)
    ) {
      for (let index: number = 0; index < resources; index++) {
        rows.push(
          row({
            resourceId: `vol-${String(index).padStart(17, "0")}`,
            day,
            cost: index % 2 === 0 ? 1 : 0.5,
          }),
        );
      }
    }

    await load(rows);

    // A change a day from the 1st to the 25th, each to a resource of its own.
    const changes: Array<CloudSavingsAction> = [];

    for (
      let index: number = 0;
      index < CLOUD_SAVINGS_MEASURED_PER_RUN;
      index++
    ) {
      const id: string = `vol-${String(index * 37).padStart(17, "0")}`;

      changes.push(
        action({
          resourceId: `arn:aws:ec2:eu-west-1:123456789012:volume/${id}`,
          target: {
            provider: CloudProvider.AWS,
            type: CloudSavingsTargetType.Volume,
            id,
            location: "eu-west-1",
            account: "123456789012",
          },
          appliedAt: new Date(
            utcDay("2026-11-01", index % 25).getTime() + 10 * 3600000,
          ),
        }),
      );
    }

    const stamp: number = Date.now();
    const sentBefore: Sent = recordStatements(`savings_busy_before_${stamp}`);
    let before: Map<string, JSONObject>;

    try {
      before = await updatesBefore(changes, now);
    } finally {
      jest.mocked(CloudCostService.executeQuery).mockRestore();
    }

    const sentAfter: Sent = recordStatements(`savings_busy_after_${stamp}`);
    let after: Map<string, JSONObject>;

    try {
      after = await updatesAfter(changes, now);
    } finally {
      jest.mocked(CloudCostService.executeQuery).mockRestore();
    }

    expect(after).toEqual(before);

    const costBefore: Cost = await costOf(sentBefore);
    const costAfter: Cost = await costOf(sentAfter);

    // eslint-disable-next-line no-console
    console.log(
      `${CLOUD_SAVINGS_MEASURED_PER_RUN} changes in an account of ${rows.length} rows: a statement each ${JSON.stringify(costBefore)}, together ${JSON.stringify(costAfter)}`,
    );

    expect(costBefore.statements).toBe(CLOUD_SAVINGS_MEASURED_PER_RUN);
    expect(costAfter.statements).toBe(2);
    expect(costAfter.readRows * 20).toBeLessThan(costBefore.readRows);
  });
});
