import {
  setTimeout as nodeSetTimeout,
  clearTimeout as nodeClearTimeout,
} from "timers";
import { createClient, ClickHouseClient } from "@clickhouse/client";
import CloudCost from "../../../../Models/AnalyticsModels/CloudCost";
import ClickhouseDatabase from "../../../../Server/Infrastructure/ClickhouseDatabase";
import {
  ClickhousePassword,
  ClickhouseUsername,
} from "../../../../Server/EnvironmentConfig";
import CloudCostService, {
  CloudCostService as CloudCostServiceClass,
} from "../../../../Server/Services/CloudCostService";
import AggregateBy from "../../../../Server/Types/AnalyticsDatabase/AggregateBy";
import StatementGenerator from "../../../../Server/Utils/AnalyticsDatabase/StatementGenerator";
import { Statement } from "../../../../Server/Utils/AnalyticsDatabase/Statement";
import CloudCostWriter, {
  CloudCostWriteResult,
  CloudCostWriteTarget,
} from "../../../../Server/Utils/CloudConnection/CloudCostWriter";
import { CloudCostRecord } from "../../../../Server/Utils/CloudConnection/CloudConnectorTypes";
import AnalyticsTableColumn from "../../../../Types/AnalyticsDatabase/TableColumn";
import AggregationInterval from "../../../../Types/BaseDatabase/AggregationInterval";
import {
  CloudAccountCostSummary,
  CloudCostTotals,
  totalCloudCosts,
} from "../../../../Types/Cloud/CloudCost";
import { CloudCostBasis } from "../../../../Types/Cloud/CloudCostBasis";
import { buildCloudCostAggregateBy } from "../../../../Types/Cloud/CloudCostBreakdowns";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import {
  afterAll,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * Each cost in US dollars too (#12585) against a real ClickHouse server: a
 * table made before the dollars were kept, its rows read through the three
 * columns' DEFAULT once they are added - a cost billed in dollars as its
 * own figure, any other as nothing - then an Azure subscription billed in
 * euros read again with Microsoft's dollars beside each cost: only the
 * dollars are written, read after read at rates that move, its summary
 * keeps them beside its euros, and the Costs page's reads in dollars count
 * it with an AWS account billed in them while its reads in euros do not
 * count the dollars.
 *
 * Opt in against a local ClickHouse server, for example
 *   docker run --rm -p 127.0.0.1:8193:8123 -e CLICKHOUSE_PASSWORD=test clickhouse/clickhouse-server:26.7
 * then TEST_CLICKHOUSE_URL=http://localhost:8193 CLICKHOUSE_PASSWORD=test npx jest <this file>.
 * The suite creates and removes only its own uniquely named database.
 */
const endpoint: string | undefined = process.env["TEST_CLICKHOUSE_URL"];
jest.setTimeout(180000);

const integration: typeof describe.skip = endpoint ? describe : describe.skip;
const database: string = `cloud_cost_usd_${process.pid}_${Date.now()}`;
let client: ClickHouseClient;

const PROJECT: ObjectID = new ObjectID("10000000-0000-4000-8000-0000000000a1");
const AZURE_CONNECTION: ObjectID = new ObjectID(
  "10000000-0000-4000-8000-0000000000c1",
);
const AWS_CONNECTION: ObjectID = new ObjectID(
  "10000000-0000-4000-8000-0000000000c2",
);
const AZURE_ROW: ObjectID = new ObjectID(
  "10000000-0000-4000-8000-0000000000b1",
);
const AWS_ROW: ObjectID = new ObjectID("10000000-0000-4000-8000-0000000000b2");
const SUBSCRIPTION: string = "11111111-2222-4333-8444-555555555555";
const AWS_ACCOUNT: string = "123456789012";
const NOW: Date = new Date("2026-11-20T12:00:00.000Z");
const WINDOW: { start: Date; end: Date } = {
  start: new Date("2026-11-13T00:00:00.000Z"),
  end: new Date("2026-11-21T00:00:00.000Z"),
};

const AZURE: CloudCostWriteTarget = {
  projectId: PROJECT,
  connectionId: AZURE_CONNECTION,
  provider: "azure",
  accountRows: new Map([[SUBSCRIPTION, AZURE_ROW]]),
};
const AWS: CloudCostWriteTarget = {
  projectId: PROJECT,
  connectionId: AWS_CONNECTION,
  provider: "aws",
  accountRows: new Map([[AWS_ACCOUNT, AWS_ROW]]),
};

const USD_KEYS: Array<string> = [
  "costInUsd",
  "amortizedCostInUsd",
  "netCostInUsd",
];

// What the stand-in database tells the generators: this suite's own.
const testDatabase: ClickhouseDatabase = {
  getDatasourceOptions: (): { database: string } => {
    return { database };
  },
} as unknown as ClickhouseDatabase;

function generator(): StatementGenerator<CloudCost> {
  return new StatementGenerator<CloudCost>({
    modelType: CloudCost,
    database: testDatabase,
  });
}

// One of the subscription's costs, billed in euros.
function euros(overrides: Partial<CloudCostRecord>): CloudCostRecord {
  return {
    accountId: SUBSCRIPTION,
    day: "2026-11-18",
    service: "Virtual Machines",
    region: "westeurope",
    resourceId: "",
    currency: "EUR",
    amount: 92,
    ...overrides,
  };
}

// One of the AWS account's, billed in dollars.
function dollars(overrides: Partial<CloudCostRecord>): CloudCostRecord {
  return {
    accountId: AWS_ACCOUNT,
    day: "2026-11-18",
    service: "Amazon EC2",
    region: "us-east-1",
    resourceId: "",
    currency: "USD",
    amount: 40,
    ...overrides,
  };
}

async function run(statement: Statement): Promise<Array<JSONObject>> {
  const result: { data?: Array<JSONObject> } = (await (
    await client.query({
      query: statement.query,
      query_params: statement.query_params,
      format: "JSON",
    })
  ).json()) as { data?: Array<JSONObject> };

  return result.data || [];
}

async function select(query: string): Promise<Array<JSONObject>> {
  return (
    (await (await client.query({ query, format: "JSON" })).json()) as {
      data: Array<JSONObject>;
    }
  ).data;
}

function round(value: unknown): number {
  return Math.round(Number(value) * 10000) / 10000;
}

// What is stored for each account and currency, billed and in dollars on every basis.
async function storedByCurrency(): Promise<
  Record<string, [number, number, number, number, number, number]>
> {
  const rows: Array<JSONObject> = await select(
    `SELECT currency, sum(cost) AS c, sum(amortizedCost) AS a, sum(netCost) AS n, sum(costInUsd) AS cu, sum(amortizedCostInUsd) AS au, sum(netCostInUsd) AS nu FROM ${database}.CloudCostV1 GROUP BY currency ORDER BY currency`,
  );
  const sums: Record<string, [number, number, number, number, number, number]> =
    {};

  for (const row of rows) {
    sums[String(row["currency"])] = [
      round(row["c"]),
      round(row["a"]),
      round(row["n"]),
      round(row["cu"]),
      round(row["au"]),
      round(row["nu"]),
    ];
  }

  return sums;
}

async function rowCount(): Promise<number> {
  return Number(
    (await select(`SELECT count() AS rows FROM ${database}.CloudCostV1`))[0]![
      "rows"
    ],
  );
}

async function write(
  target: CloudCostWriteTarget,
  records: Array<CloudCostRecord>,
  bases?: Array<CloudCostBasis>,
): Promise<CloudCostWriteResult> {
  return CloudCostWriter.write({
    target,
    window: WINDOW,
    records,
    accountsRead: new Set(Array.from(target.accountRows.keys())),
    ...(bases ? { bases } : {}),
    now: NOW,
  });
}

integration("each cost in US dollars too, against ClickHouse", () => {
  beforeAll(async (): Promise<void> => {
    // The real ClickHouse HTTP client needs Node timers with unref().
    jest.spyOn(globalThis, "setTimeout").mockImplementation(nodeSetTimeout);
    jest.spyOn(globalThis, "clearTimeout").mockImplementation(nodeClearTimeout);

    const url: URL = new URL(endpoint!);

    if (!["localhost", "127.0.0.1", "[::1]"].includes(url.hostname)) {
      throw new Error(
        "This integration suite requires a local ClickHouse server.",
      );
    }

    const admin: ClickHouseClient = createClient({
      url: endpoint!,
      username: ClickhouseUsername,
      password: ClickhousePassword,
      request_timeout: 120000,
    });
    await admin.command({ query: `CREATE DATABASE ${database}` });
    await admin.close();

    client = createClient({
      url: endpoint!,
      username: ClickhouseUsername,
      password: ClickhousePassword,
      database,
      request_timeout: 120000,
    });

    /*
     * The table as it was before the dollars were kept: the model's
     * columns without the three, one plain MergeTree under the name the
     * app reads and writes through.
     */
    const model: CloudCost = new CloudCost();
    const columns: Statement = generator().toColumnsCreateStatement(
      model.tableColumns.filter((column: AnalyticsTableColumn): boolean => {
        return !USD_KEYS.includes(column.key);
      }),
    );
    await client.command({
      query: `CREATE TABLE ${database}.${model.tableName} (${columns.query}) ENGINE = MergeTree PARTITION BY (${model.partitionKey}) ORDER BY (${model.sortKeys.join(", ")})`,
      query_params: columns.query_params,
    });

    // The writer's reads and inserts go to this suite's database.
    jest
      .spyOn(CloudCostService, "executeQuery")
      .mockImplementation(async (query: string | Statement): Promise<never> => {
        const data: Array<JSONObject> = await run(query as Statement);
        return {
          json: async (): Promise<{ data: Array<JSONObject> }> => {
            return { data };
          },
        } as never;
      });
    jest
      .spyOn(CloudCostService, "insertJsonRows")
      .mockImplementation(async (rows: Array<JSONObject>): Promise<void> => {
        await client.insert({
          table: "CloudCostV1",
          values: rows,
          format: "JSONEachRow",
          clickhouse_settings: { async_insert: 0 },
        });
      });
  });

  afterAll(async (): Promise<void> => {
    if (client) {
      try {
        await client.command({
          query: `DROP DATABASE IF EXISTS ${database} SYNC`,
        });
      } finally {
        await client.close();
        jest.restoreAllMocks();
      }
    }
  });

  test("rows written before the dollars were kept: a cost billed in them reads its own figure, any other nothing, once the columns are added", async () => {
    // A day of each account, written by a release before the dollars: no such columns.
    const rows: Array<JSONObject> = [
      ...CloudCostWriter.buildRows({
        target: AZURE,
        deltas: CloudCostWriter.toSeriesPoints({
          target: AZURE,
          records: [
            euros({ amount: 92, amortizedAmount: 80, netAmount: 75 }),
          ],
        }).points,
        now: NOW,
      }),
      ...CloudCostWriter.buildRows({
        target: AWS,
        deltas: CloudCostWriter.toSeriesPoints({
          target: AWS,
          records: [
            dollars({ amount: 40, amortizedAmount: 30, netAmount: 25 }),
          ],
        }).points,
        now: NOW,
      }),
    ].map((row: JSONObject): JSONObject => {
      const old: JSONObject = { ...row };

      for (const key of USD_KEYS) {
        delete old[key];
      }

      return old;
    });

    await client.insert({
      table: "CloudCostV1",
      values: rows,
      format: "JSONEachRow",
      clickhouse_settings: { async_insert: 0 },
    });

    // The three columns, added as boot schema-sync adds them: the model's own definitions.
    for (const key of USD_KEYS) {
      const definition: Statement = generator().toColumnsCreateStatement([
        new CloudCost().tableColumns.find(
          (item: AnalyticsTableColumn): boolean => {
            return item.key === key;
          },
        )!,
      ]);

      expect(definition.query).toContain("DEFAULT if(upper(currency) = 'USD'");
      await client.command({
        query: `ALTER TABLE ${database}.CloudCostV1 ADD COLUMN IF NOT EXISTS ${definition.query}`,
        query_params: definition.query_params,
      });
    }

    // Nothing rewritten: worked out as they are read.
    expect(await storedByCurrency()).toEqual({
      EUR: [92, 80, 75, 0, 0, 0],
      USD: [40, 30, 25, 40, 30, 25],
    });
  });

  test("the subscription read again with Microsoft's dollars: only the dollars are written, its euros as they were", async () => {
    const before: number = await rowCount();
    const result: CloudCostWriteResult = await write(AZURE, [
      euros({
        amount: 92,
        amortizedAmount: 80,
        netAmount: 75,
        amountInUsd: 100,
        amortizedAmountInUsd: 86.96,
        netAmountInUsd: 81.52,
      }),
    ]);

    expect(result.rowsWritten).toBe(1);
    expect(await rowCount()).toBe(before + 1);
    expect(await storedByCurrency()).toEqual({
      EUR: [92, 80, 75, 100, 86.96, 81.52],
      USD: [40, 30, 25, 40, 30, 25],
    });

    // And a read once more with nothing new writes nothing.
    expect(
      (
        await write(AZURE, [
          euros({
            amount: 92,
            amortizedAmount: 80,
            netAmount: 75,
            amountInUsd: 100,
            amortizedAmountInUsd: 86.96,
            netAmountInUsd: 81.52,
          }),
        ])
      ).rowsWritten,
    ).toBe(0);
  });

  test("ten reads at rates that move: the dollars stored are always the cloud's latest", async () => {
    for (let read: number = 1; read <= 10; read++) {
      const rate: number = read % 2 === 0 ? 1.0875 : 1.0861;
      const amount: number = 92 + read;

      await write(AZURE, [
        euros({
          amount,
          amortizedAmount: amount - 12,
          netAmount: amount - 17,
          amountInUsd: amount * rate,
          amortizedAmountInUsd: (amount - 12) * rate,
          netAmountInUsd: (amount - 17) * rate,
        }),
      ]);

      expect((await storedByCurrency())["EUR"]).toEqual([
        round(amount),
        round(amount - 12),
        round(amount - 17),
        round(amount * rate),
        round((amount - 12) * rate),
        round((amount - 17) * rate),
      ]);
    }
  });

  test("a read whose cloud gave no dollars takes them back: never euros said to be dollars", async () => {
    await write(AZURE, [
      euros({ amount: 102, amortizedAmount: 90, netAmount: 85 }),
    ]);

    expect((await storedByCurrency())["EUR"]).toEqual([102, 90, 85, 0, 0, 0]);

    const summary: CloudAccountCostSummary = (
      await CloudCostWriter.summarize({
        projectId: PROJECT,
        cloudAccountIds: [AZURE_ROW.toString()],
        now: NOW,
      })
    ).get(AZURE_ROW.toString())!;

    expect(summary.currency).toBe("EUR");
    expect(summary.inUsd).toBeUndefined();
  });

  test("its summary keeps the dollars beside its euros, and the totals count it with the account billed in dollars", async () => {
    await write(AZURE, [
      euros({
        amount: 92,
        amortizedAmount: 80,
        netAmount: 75,
        amountInUsd: 100,
        amortizedAmountInUsd: 86.96,
        netAmountInUsd: 81.52,
      }),
      euros({
        day: "2026-11-19",
        service: "Bandwidth",
        amount: 9.2,
        amountInUsd: 10,
      }),
    ]);

    const summaries: Map<string, CloudAccountCostSummary> =
      await CloudCostWriter.summarize({
        projectId: PROJECT,
        cloudAccountIds: [AZURE_ROW.toString(), AWS_ROW.toString()],
        now: NOW,
      });
    const azure: CloudAccountCostSummary = summaries.get(AZURE_ROW.toString())!;
    const aws: CloudAccountCostSummary = summaries.get(AWS_ROW.toString())!;

    expect(azure.currency).toBe("EUR");
    expect(azure.monthToDate).toBe(101.2);
    expect(azure.inUsd!.monthToDate).toBe(110);
    expect(azure.inUsd!.bases!.amortized!.monthToDate).toBe(96.96);
    expect(aws.inUsd).toBeUndefined();

    const totals: CloudCostTotals = totalCloudCosts([aws, azure]);

    expect(totals.currency).toBe("USD");
    expect(totals.accountsRead).toBe(2);
    expect(totals.accountsConverted).toBe(1);
    expect(totals.monthToDate).toBe(150);
  });

  test("the Costs page's reads in dollars count every cost's dollars; in euros, the euros alone", async () => {
    // The AWS account read again, with a new service: written in dollars, as billed.
    await write(AWS, [
      dollars({ amount: 40, amortizedAmount: 30, netAmount: 25 }),
      dollars({
        day: "2026-11-19",
        service: "Amazon S3",
        amount: 5,
        amortizedAmount: 5,
        netAmount: 4,
      }),
    ]);

    const service: CloudCostServiceClass = new CloudCostServiceClass();
    service.database = testDatabase;

    const byService: (
      currency: string,
      basis: CloudCostBasis,
    ) => Promise<Record<string, number>> = async (
      currency: string,
      basis: CloudCostBasis,
    ): Promise<Record<string, number>> => {
      const aggregateBy: AggregateBy<CloudCost> = {
        ...buildCloudCostAggregateBy({
          scope: {
            projectId: PROJECT,
            currency,
            basis,
            startDate: WINDOW.start,
            endDate: NOW,
          },
          interval: AggregationInterval.Total,
          groupBy: { service: true },
        }),
        props: { isRoot: true },
      } as AggregateBy<CloudCost>;
      const rows: Array<JSONObject> = await run(
        service.toAggregateStatement(aggregateBy).statement,
      );
      const sums: Record<string, number> = {};

      for (const row of rows) {
        sums[String(row["service"])] = round(
          row[aggregateBy.aggregateColumnName as string],
        );
      }

      return sums;
    };

    expect(await byService("USD", CloudCostBasis.Billed)).toEqual({
      "Amazon EC2": 40,
      "Amazon S3": 5,
      Bandwidth: 10,
      "Virtual Machines": 100,
    });
    expect(await byService("usd", CloudCostBasis.Net)).toEqual({
      "Amazon EC2": 25,
      "Amazon S3": 4,
      Bandwidth: 10,
      "Virtual Machines": 81.52,
    });
    // In euros: the costs billed in them, as billed - the dollars never converted.
    expect(await byService("EUR", CloudCostBasis.Billed)).toEqual({
      Bandwidth: 9.2,
      "Virtual Machines": 92,
    });
  });
});
