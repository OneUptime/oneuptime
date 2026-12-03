import AzureArm from "../../../../Server/Utils/CloudConnection/Azure/AzureArm";
import {
  AzureCostPacer,
  AzureCostReader,
} from "../../../../Server/Utils/CloudConnection/Azure/AzureCostManagement";
import { readAzureCosts } from "../../../../Server/Utils/CloudConnection/Azure/AzureCosts";
import CloudBudgetEvaluator, {
  CloudBudgetSpend,
} from "../../../../Server/Utils/CloudConnection/CloudBudgetEvaluator";
import { CloudCostRecord } from "../../../../Server/Utils/CloudConnection/CloudConnectorTypes";
import CloudCostWriter, {
  CloudCostSeriesPoint,
} from "../../../../Server/Utils/CloudConnection/CloudCostWriter";
import { DataSourceHttpRequest } from "../../../../Server/Utils/DataSource/HttpFetch";
import {
  CloudAccountCostSummary,
  CloudCostTotals,
  totalCloudCosts,
  totalCloudCostsInBasis,
} from "../../../../Types/Cloud/CloudCost";
import { CloudCostBasis } from "../../../../Types/Cloud/CloudCostBasis";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import {
  FakeProviderApi,
  FakeResponse,
  createFakeProviderApi,
  json,
} from "../LlmObservability/FakeProviderApi";
import { describe, expect, test } from "@jest/globals";

/*
 * #12585, as the person who reported it sees it: an Azure subscription
 * billed in euros beside an AWS account billed in US dollars. It was read
 * in euros alone, so the Cloud pages' totals, the budgets over both
 * accounts and the reports - which all add up the same way - left the
 * subscription out "billed in another currency", and the two accounts
 * could not be compared.
 *
 * Now each of its costs keeps the US dollars Microsoft converted it to
 * (Cost Management's CostUSD), and figures over both accounts count both
 * in dollars, at Microsoft's own rates - OneUptime converts nothing - while
 * the subscription's own page stays in euros, as its invoice is.
 *
 * Every step is the real code but the cloud: Cost Management is stood in,
 * answering with CostUSD only when a query asks for it, as it does. So
 * this fails without the change (no dollars asked for, none kept, the
 * subscription left out) and passes with it.
 */

const NOW: Date = new Date("2026-11-20T12:00:00.000Z");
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
const TENANT: string = "00000000-0000-4000-8000-0000000000aa";
const SUBSCRIPTION: string = "11111111-2222-4333-8444-555555555555";
const AWS_ACCOUNT: string = "123456789012";
const VM: string = `/subscriptions/${SUBSCRIPTION}/resourceGroups/RG-Web/providers/Microsoft.Compute/virtualMachines/Web-1`;
const WINDOW: { start: Date; end: Date } = {
  start: new Date("2026-10-01T00:00:00.000Z"),
  end: new Date("2026-11-21T00:00:00.000Z"),
};

/*
 * The subscription's costs: in euros, and what Microsoft converted each to
 * in dollars at the day's rate - October's at its own.
 */
const ROWS: Array<{
  euros: number;
  dollars: number;
  day: number;
  resourceId: string;
  service: string;
}> = [
  {
    euros: 460,
    dollars: 530,
    day: 20261015,
    resourceId: VM,
    service: "Virtual Machines",
  },
  {
    euros: 92,
    dollars: 100,
    day: 20261102,
    resourceId: VM,
    service: "Virtual Machines",
  },
  {
    euros: 46,
    dollars: 50,
    day: 20261110,
    resourceId: VM,
    service: "Virtual Machines",
  },
  {
    euros: 9.2,
    dollars: 10,
    day: 20261119,
    resourceId: "",
    service: "Bandwidth",
  },
];

// Cost Management: CostUSD beside each cost when the query asks for it.
function costManagement(): FakeProviderApi {
  return createFakeProviderApi([
    {
      host: "login.microsoftonline.com",
      path: `/${TENANT}/oauth2/v2.0/token`,
      method: "POST",
      respond: (): FakeResponse => {
        return json({ access_token: "azure-access-token", expires_in: 3599 });
      },
    },
    {
      host: "management.azure.com",
      path: `/subscriptions/${SUBSCRIPTION}/providers/Microsoft.CostManagement/query`,
      method: "POST",
      respond: (request: DataSourceHttpRequest): FakeResponse => {
        const body: JSONObject = JSON.parse(String(request.body)) as JSONObject;
        const aggregation: JSONObject = (body["dataset"] as JSONObject)[
          "aggregation"
        ] as JSONObject;
        const inUsd: boolean = Boolean(aggregation["totalCostUSD"]);

        return json({
          properties: {
            columns: [
              { name: "Cost", type: "Number" },
              ...(inUsd ? [{ name: "CostUSD", type: "Number" }] : []),
              { name: "UsageDate", type: "Number" },
              { name: "ResourceId", type: "String" },
              { name: "ServiceName", type: "String" },
              { name: "Currency", type: "String" },
            ],
            rows: ROWS.map((row: (typeof ROWS)[number]) => {
              return [
                row.euros,
                ...(inUsd ? [row.dollars] : []),
                row.day,
                row.resourceId,
                row.service,
                "EUR",
              ];
            }),
          },
        });
      },
    },
  ]);
}

async function readSubscription(): Promise<Array<CloudCostRecord>> {
  const api: FakeProviderApi = costManagement();
  const read: { records: Array<CloudCostRecord>; complete: boolean } =
    await readAzureCosts({
      costs: new AzureCostReader({
        arm: new AzureArm({
          tenantId: TENANT,
          clientId: "22222222-3333-4444-8555-666666666666",
          clientSecret: "client-secret-value-0000",
          cloud: "public",
          transport: api.transport,
          sleep: async (): Promise<void> => {},
        }),
        sleep: async (): Promise<void> => {},
        pacer: new AzureCostPacer(),
      }),
      subscriptionId: SUBSCRIPTION,
      start: WINDOW.start,
      end: WINDOW.end,
      regionsByResource: new Map([[VM.toLowerCase(), "westeurope"]]),
    });

  expect(read.complete).toBe(true);
  return read.records;
}

// What the AWS account cost: Cost Explorer gives dollars.
const AWS_RECORDS: Array<CloudCostRecord> = [
  { day: "2026-10-20", service: "Amazon EC2", amount: 100 },
  { day: "2026-11-05", service: "Amazon EC2", amount: 40 },
  { day: "2026-11-15", service: "Amazon S3", amount: 2.5 },
].map((entry: { day: string; service: string; amount: number }) => {
  return {
    accountId: AWS_ACCOUNT,
    region: "us-east-1",
    resourceId: "",
    currency: "USD",
    ...entry,
  };
});

/*
 * Both accounts' costs written as the costs lane writes them - the
 * differences from nothing stored - and each account's summary from them.
 */
async function summaries(): Promise<{
  azure: CloudAccountCostSummary;
  aws: CloudAccountCostSummary;
}> {
  const stored: Array<CloudCostSeriesPoint> = [];

  for (const read of [
    {
      target: {
        projectId: PROJECT,
        connectionId: AZURE_CONNECTION,
        provider: "azure",
        accountRows: new Map([[SUBSCRIPTION, AZURE_ROW]]),
      },
      records: await readSubscription(),
    },
    {
      target: {
        projectId: PROJECT,
        connectionId: AWS_CONNECTION,
        provider: "aws",
        accountRows: new Map([[AWS_ACCOUNT, AWS_ROW]]),
      },
      records: AWS_RECORDS,
    },
  ]) {
    const { points } = CloudCostWriter.toSeriesPoints(read);

    stored.push(
      ...CloudCostWriter.computeDeltas({
        desired: points,
        stored: [],
        window: WINDOW,
      }),
    );
  }

  const byRow: Map<string, CloudAccountCostSummary> =
    CloudCostWriter.summarizePoints({
      points: stored,
      cloudAccountIds: [AZURE_ROW.toString(), AWS_ROW.toString()],
      now: NOW,
    });

  return {
    azure: byRow.get(AZURE_ROW.toString())!,
    aws: byRow.get(AWS_ROW.toString())!,
  };
}

describe("an Azure subscription billed in euros beside an AWS account billed in dollars (#12585)", () => {
  test("the totals count both in US dollars, the subscription at Microsoft's own rates", async () => {
    const { azure, aws } = await summaries();
    const totals: CloudCostTotals = totalCloudCosts([aws, azure]);

    expect(totals.currency).toBe("USD");
    expect(totals.accountsRead).toBe(2);
    expect(totals.accountsInOtherCurrencies).toBe(0);
    expect(totals.accountsConverted).toBe(1);
    // November: $160 of Azure, as Microsoft converted it, and $42.50 of AWS.
    expect(totals.monthToDate).toBeCloseTo(160 + 42.5, 6);
    // October: $530 and $100.
    expect(totals.lastMonth).toBeCloseTo(530 + 100, 6);
    // On every basis.
    expect(
      totalCloudCostsInBasis([aws, azure], CloudCostBasis.Amortized)
        .monthToDate,
    ).toBeCloseTo(202.5, 6);
  });

  test("the subscription's own page stays in euros, as its invoice is", async () => {
    const { azure } = await summaries();

    expect(azure.currency).toBe("EUR");
    expect(azure.monthToDate).toBeCloseTo(92 + 46 + 9.2, 6);
    expect(azure.lastMonth).toBeCloseTo(460, 6);
  });

  test("a budget in dollars over both counts both; one in euros counts the subscription alone, never converting the dollars", async () => {
    const { azure, aws } = await summaries();
    const inDollars: CloudBudgetSpend = CloudBudgetEvaluator.computeSpend({
      currency: "USD",
      summaries: [aws, azure],
      now: NOW,
    });

    expect(inDollars.accountsCounted).toBe(2);
    expect(inDollars.accountsInOtherCurrencies).toBe(0);
    expect(inDollars.spent).toBeCloseTo(202.5, 6);

    const inEuros: CloudBudgetSpend = CloudBudgetEvaluator.computeSpend({
      currency: "EUR",
      summaries: [aws, azure],
      now: NOW,
    });

    expect(inEuros.accountsCounted).toBe(1);
    expect(inEuros.accountsInOtherCurrencies).toBe(1);
    expect(inEuros.spent).toBeCloseTo(147.2, 6);
  });
});
