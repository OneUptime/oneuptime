import AzureArm from "../../../../Server/Utils/CloudConnection/Azure/AzureArm";
import {
  AzureCostPacer,
  AzureCostReader,
} from "../../../../Server/Utils/CloudConnection/Azure/AzureCostManagement";
import {
  describeAzureCostFailure,
  getAzureSavingKind,
  hasAzureCostsInUsd,
  isAzureCostUsdRefused,
  mergeAzureCostRecords,
  readAzureAdvisor,
  readAzureAdvisorRecommendation,
  readAzureCosts,
  readAzureUsageDate,
} from "../../../../Server/Utils/CloudConnection/Azure/AzureCosts";
import {
  CloudCostRecord,
  CloudSavingRecord,
} from "../../../../Server/Utils/CloudConnection/CloudConnectorTypes";
import { DataSourceHttpRequest } from "../../../../Server/Utils/DataSource/HttpFetch";
import LlmProviderError from "../../../../Server/Utils/LlmObservability/LlmProviderError";
import {
  CLOUD_SAVINGS_SOURCE_AZURE,
  CloudCostState,
  CloudSavingKind,
} from "../../../../Types/Cloud/CloudCost";
import { CloudConnectionFailureKind } from "../../../../Types/CloudConnection/CloudConnectionTest";
import { JSONObject, JSONValue } from "../../../../Types/JSON";
import {
  FakeProviderApi,
  FakeResponse,
  FakeRoute,
  createFakeProviderApi,
  json,
} from "../LlmObservability/FakeProviderApi";
import { describe, expect, test } from "@jest/globals";

/*
 * What an Azure subscription costs, from Cost Management's query API, and
 * the ways to spend less in it, from Azure Advisor - with Azure stood in:
 * Entra's token endpoint, the query answering in columns and rows (the
 * day a number, 20261119) and a nextLink to its next page, and Advisor
 * listing its recommendations.
 */

const TENANT: string = "00000000-0000-4000-8000-0000000000aa";
const SUBSCRIPTION: string = "11111111-2222-4333-8444-555555555555";
const VM: string = `/subscriptions/${SUBSCRIPTION}/resourceGroups/RG-Web/providers/Microsoft.Compute/virtualMachines/Web-1`;

function tokenRoute(): FakeRoute {
  return {
    host: "login.microsoftonline.com",
    path: `/${TENANT}/oauth2/v2.0/token`,
    method: "POST",
    respond: (): FakeResponse => {
      return json({ access_token: "azure-access-token", expires_in: 3599 });
    },
  };
}

function armOf(api: FakeProviderApi): AzureArm {
  return new AzureArm({
    tenantId: TENANT,
    clientId: "22222222-3333-4444-8555-666666666666",
    clientSecret: "client-secret-value-0000",
    cloud: "public",
    transport: api.transport,
    sleep: async (): Promise<void> => {},
  });
}

// The read's paced queries, with a tenant of its own that has asked nothing.
function readerOf(api: FakeProviderApi): AzureCostReader {
  return new AzureCostReader({
    arm: armOf(api),
    sleep: async (): Promise<void> => {},
    pacer: new AzureCostPacer(),
  });
}

const COLUMNS: Array<JSONObject> = [
  { name: "Cost", type: "Number" },
  { name: "UsageDate", type: "Number" },
  { name: "ResourceId", type: "String" },
  { name: "ServiceName", type: "String" },
  { name: "Currency", type: "String" },
];

function bodyOf(request: DataSourceHttpRequest): JSONObject {
  return JSON.parse(String(request.body)) as JSONObject;
}

describe("a subscription's daily costs from Cost Management", () => {
  test("by resource and service, every page, each resource in the Region OneUptime holds for it", async () => {
    const api: FakeProviderApi = createFakeProviderApi([
      tokenRoute(),
      {
        host: "management.azure.com",
        path: `/subscriptions/${SUBSCRIPTION}/providers/Microsoft.CostManagement/query`,
        method: "POST",
        respond: (_request: DataSourceHttpRequest, url: URL): FakeResponse => {
          if (url.searchParams.get("$skiptoken") === "page-2") {
            return json({
              properties: {
                columns: COLUMNS,
                rows: [[1.5, 20261119, "", "Bandwidth", "EUR"]],
              },
            });
          }

          return json({
            properties: {
              columns: COLUMNS,
              rows: [
                [41.25, 20261118, VM, "Virtual Machines", "EUR"],
                // A day that cost nothing is no record.
                [0, 20261118, VM, "Storage", "EUR"],
                // A row without a day is skipped.
                [3, null, VM, "Storage", "EUR"],
                [40, "20261119", VM.toUpperCase(), "Virtual Machines", "EUR"],
              ],
              nextLink: `https://management.azure.com/subscriptions/${SUBSCRIPTION}/providers/Microsoft.CostManagement/query?api-version=2023-11-01&$skiptoken=page-2`,
            },
          });
        },
      },
    ]);

    const read: { records: Array<CloudCostRecord>; complete: boolean } =
      await readAzureCosts({
        costs: readerOf(api),
        subscriptionId: SUBSCRIPTION,
        start: new Date("2026-11-13T00:00:00.000Z"),
        end: new Date("2026-11-21T00:00:00.000Z"),
        regionsByResource: new Map([[VM.toLowerCase(), "westeurope"]]),
      });

    expect(read.complete).toBe(true);
    expect(read.records).toEqual([
      {
        accountId: SUBSCRIPTION,
        day: "2026-11-18",
        service: "Virtual Machines",
        region: "westeurope",
        // ARM ids are not case sensitive: kept in lower case, as Cost Management writes them.
        resourceId: VM.toLowerCase(),
        currency: "EUR",
        amount: 41.25,
      },
      {
        accountId: SUBSCRIPTION,
        day: "2026-11-19",
        service: "Virtual Machines",
        region: "westeurope",
        resourceId: VM.toLowerCase(),
        currency: "EUR",
        amount: 40,
      },
      {
        accountId: SUBSCRIPTION,
        day: "2026-11-19",
        service: "Bandwidth",
        region: "",
        resourceId: "",
        currency: "EUR",
        amount: 1.5,
      },
    ]);

    const queries: Array<DataSourceHttpRequest> = api.requests.filter(
      (request: DataSourceHttpRequest): boolean => {
        return request.url.includes("Microsoft.CostManagement/query");
      },
    );
    expect(queries).toHaveLength(2);
    expect(bodyOf(queries[0]!)).toEqual({
      type: "ActualCost",
      timeframe: "Custom",
      timePeriod: {
        from: "2026-11-13T00:00:00Z",
        to: "2026-11-20T23:59:59Z",
      },
      dataset: {
        granularity: "Daily",
        // Each cost in the billing currency, and as Microsoft converted it to US dollars.
        aggregation: {
          totalCost: { name: "Cost", function: "Sum" },
          totalCostUSD: { name: "CostUSD", function: "Sum" },
        },
        grouping: [
          { type: "Dimension", name: "ResourceId" },
          { type: "Dimension", name: "ServiceName" },
        ],
      },
    });
    expect(queries[0]!.url).toContain("api-version=2023-11-01");
    expect((queries[0]!.headers || {})["Authorization"]).toBe(
      "Bearer azure-access-token",
    );
    // Its own client type: never the pool every caller that names none shares.
    expect((queries[0]!.headers || {})["ClientType"]).toBe("OneUptime");
    // The answer's headers are read: every status is asked for.
    expect(queries[0]!.acceptAnyStatus).toBe(true);
  });

  test("a next page on another host is not followed with the token", async () => {
    const api: FakeProviderApi = createFakeProviderApi([
      tokenRoute(),
      {
        host: "management.azure.com",
        path: `/subscriptions/${SUBSCRIPTION}/providers/Microsoft.CostManagement/query`,
        method: "POST",
        respond: (): FakeResponse => {
          return json({
            properties: {
              columns: COLUMNS,
              rows: [[2, 20261119, VM, "Virtual Machines", "EUR"]],
              nextLink: `https://evil.example.com/subscriptions/${SUBSCRIPTION}/providers/Microsoft.CostManagement/query?$skiptoken=page-2`,
            },
          });
        },
      },
    ]);

    const read: { records: Array<CloudCostRecord>; complete: boolean } =
      await readAzureCosts({
        costs: readerOf(api),
        subscriptionId: SUBSCRIPTION,
        start: new Date("2026-11-13T00:00:00.000Z"),
        end: new Date("2026-11-21T00:00:00.000Z"),
        regionsByResource: new Map(),
      });

    expect(read.records).toHaveLength(1);
    expect(
      api.requests.filter((request: DataSourceHttpRequest): boolean => {
        return request.url.includes("evil.example.com");
      }),
    ).toHaveLength(0);
    // Not all there is: never written as if it were, which would take back the rest.
    expect(read.complete).toBe(false);
  });

  test("204 No Content is a subscription with no costs, not a failure", async () => {
    const api: FakeProviderApi = createFakeProviderApi([
      tokenRoute(),
      {
        host: "management.azure.com",
        path: `/subscriptions/${SUBSCRIPTION}/providers/Microsoft.CostManagement/query`,
        method: "POST",
        respond: (): FakeResponse => {
          return { status: 204, body: "" };
        },
      },
    ]);

    await expect(
      readAzureCosts({
        costs: readerOf(api),
        subscriptionId: SUBSCRIPTION,
        start: new Date("2026-11-13T00:00:00.000Z"),
        end: new Date("2026-11-21T00:00:00.000Z"),
        regionsByResource: new Map(),
      }),
    ).resolves.toEqual({ records: [], complete: true });
  });

  test("a usage day as Cost Management writes it, a number or text", () => {
    expect(readAzureUsageDate(20261102)).toBe("2026-11-02");
    expect(readAzureUsageDate("20261102")).toBe("2026-11-02");
    expect(readAzureUsageDate("2026-11-02")).toBe("");
    expect(readAzureUsageDate(2026.5)).toBe("");
    expect(readAzureUsageDate(null)).toBe("");
  });
});

// Cost Management's columns with each cost's US dollars beside it (CostUSD).
const COLUMNS_IN_USD: Array<JSONObject> = [
  { name: "Cost", type: "Number" },
  { name: "CostUSD", type: "Number" },
  { name: "UsageDate", type: "Number" },
  { name: "ResourceId", type: "String" },
  { name: "ServiceName", type: "String" },
  { name: "Currency", type: "String" },
];

// Cost Management answering each query as respond says, from what it asks.
function costManagementOf(
  respond: (body: JSONObject, url: URL) => FakeResponse,
): FakeProviderApi {
  return createFakeProviderApi([
    tokenRoute(),
    {
      host: "management.azure.com",
      path: `/subscriptions/${SUBSCRIPTION}/providers/Microsoft.CostManagement/query`,
      method: "POST",
      respond: (request: DataSourceHttpRequest, url: URL): FakeResponse => {
        return respond(bodyOf(request), url);
      },
    },
  ]);
}

function readWeekOf(
  api: FakeProviderApi,
): Promise<{ records: Array<CloudCostRecord>; complete: boolean }> {
  return readAzureCosts({
    costs: readerOf(api),
    subscriptionId: SUBSCRIPTION,
    start: new Date("2026-11-13T00:00:00.000Z"),
    end: new Date("2026-11-21T00:00:00.000Z"),
    regionsByResource: new Map([[VM.toLowerCase(), "westeurope"]]),
  });
}

// What each query asked for, in order.
function aggregationsOf(api: FakeProviderApi): Array<JSONObject> {
  return api.requests
    .filter((request: DataSourceHttpRequest): boolean => {
      return request.url.includes("Microsoft.CostManagement/query");
    })
    .map((request: DataSourceHttpRequest): JSONObject => {
      return (bodyOf(request)["dataset"] as JSONObject)[
        "aggregation"
      ] as JSONObject;
    });
}

// One of the subscription's costs, billed in euros unless said.
function euros(overrides: Partial<CloudCostRecord>): CloudCostRecord {
  return {
    accountId: SUBSCRIPTION,
    day: "2026-11-19",
    service: "Virtual Machines",
    region: "westeurope",
    resourceId: VM.toLowerCase(),
    currency: "EUR",
    amount: 10,
    ...overrides,
  };
}

const ASKED_IN_USD: JSONObject = {
  totalCost: { name: "Cost", function: "Sum" },
  totalCostUSD: { name: "CostUSD", function: "Sum" },
};

describe("a subscription billed in another currency, in US dollars as Microsoft converted it (#12585)", () => {
  test("each cost keeps the dollars Cost Management gives beside it; a cost billed in dollars is its own", async () => {
    const api: FakeProviderApi = costManagementOf((): FakeResponse => {
      return json({
        properties: {
          columns: COLUMNS_IN_USD,
          rows: [
            [41.25, 44.8, 20261118, VM, "Virtual Machines", "EUR"],
            // A refund: dollars back too.
            [-2, -2.17, 20261119, VM, "Virtual Machines", "EUR"],
            [1.5, 1.63, 20261119, "", "Bandwidth", "EUR"],
            // Billed in dollars: its own figure in them, said once.
            [3, 3, 20261119, "", "Support", "USD"],
          ],
        },
      });
    });

    const read: { records: Array<CloudCostRecord>; complete: boolean } =
      await readWeekOf(api);

    expect(read.complete).toBe(true);
    expect(read.records).toEqual([
      euros({ day: "2026-11-18", amount: 41.25, amountInUsd: 44.8 }),
      euros({ amount: -2, amountInUsd: -2.17 }),
      euros({
        service: "Bandwidth",
        region: "",
        resourceId: "",
        amount: 1.5,
        amountInUsd: 1.63,
      }),
      euros({
        service: "Support",
        region: "",
        resourceId: "",
        currency: "USD",
        amount: 3,
      }),
    ]);
    // Both in one query: no query more than before.
    expect(aggregationsOf(api)).toEqual([ASKED_IN_USD]);
  });

  test("an answer that names them PreTaxCost and PreTaxCostUSD is read the same", async () => {
    const api: FakeProviderApi = costManagementOf((): FakeResponse => {
      return json({
        properties: {
          columns: [
            { name: "PreTaxCost", type: "Number" },
            { name: "UsageDate", type: "Number" },
            { name: "ResourceId", type: "String" },
            { name: "ServiceName", type: "String" },
            { name: "PreTaxCostUSD", type: "Number" },
            { name: "Currency", type: "String" },
          ],
          rows: [[41.25, 20261118, VM, "Virtual Machines", 44.8, "EUR"]],
        },
      });
    });

    expect((await readWeekOf(api)).records).toEqual([
      euros({ day: "2026-11-18", amount: 41.25, amountInUsd: 44.8 }),
    ]);
  });

  test("dollars that are not a conversion - the billed figures over again, nothing, one missing - are not kept, the costs are", async () => {
    const answers: Array<Array<JSONValue>> = [
      // What an agreement that keeps no dollars may answer: its own figures again.
      [
        [41.25, 41.25, 20261118, VM, "Virtual Machines", "EUR"],
        [1.5, 1.5, 20261119, "", "Bandwidth", "EUR"],
      ],
      // Or nothing for each.
      [
        [41.25, 0, 20261118, VM, "Virtual Machines", "EUR"],
        [1.5, 0, 20261119, "", "Bandwidth", "EUR"],
      ],
      // One cost without them: the read's dollars are not whole.
      [
        [41.25, 44.8, 20261118, VM, "Virtual Machines", "EUR"],
        [1.5, null, 20261119, "", "Bandwidth", "EUR"],
      ],
      // One of the other sign.
      [
        [41.25, 44.8, 20261118, VM, "Virtual Machines", "EUR"],
        [1.5, -1.63, 20261119, "", "Bandwidth", "EUR"],
      ],
    ];

    for (const rows of answers) {
      const api: FakeProviderApi = costManagementOf((): FakeResponse => {
        return json({
          properties: { columns: COLUMNS_IN_USD, rows },
        });
      });

      const read: { records: Array<CloudCostRecord>; complete: boolean } =
        await readWeekOf(api);

      expect(read.records).toEqual([
        euros({ day: "2026-11-18", amount: 41.25 }),
        euros({
          service: "Bandwidth",
          region: "",
          resourceId: "",
          amount: 1.5,
        }),
      ]);
    }
  });

  test("a page that answers without the dollars' column: the read keeps none, on any page", async () => {
    const api: FakeProviderApi = costManagementOf(
      (_body: JSONObject, url: URL): FakeResponse => {
        if (url.searchParams.get("$skiptoken") === "page-2") {
          return json({
            properties: {
              columns: COLUMNS,
              rows: [[1.5, 20261119, "", "Bandwidth", "EUR"]],
            },
          });
        }

        return json({
          properties: {
            columns: COLUMNS_IN_USD,
            rows: [[41.25, 44.8, 20261118, VM, "Virtual Machines", "EUR"]],
            nextLink: `https://management.azure.com/subscriptions/${SUBSCRIPTION}/providers/Microsoft.CostManagement/query?api-version=2023-11-01&$skiptoken=page-2`,
          },
        });
      },
    );

    const read: { records: Array<CloudCostRecord>; complete: boolean } =
      await readWeekOf(api);

    expect(read.complete).toBe(true);
    expect(read.records).toEqual([
      euros({ day: "2026-11-18", amount: 41.25 }),
      euros({ service: "Bandwidth", region: "", resourceId: "", amount: 1.5 }),
    ]);
  });

  test("a query refused for asking for CostUSD is asked again from its first page without it, its costs read in their own currency", async () => {
    const api: FakeProviderApi = costManagementOf(
      (body: JSONObject): FakeResponse => {
        const aggregation: JSONObject = (body["dataset"] as JSONObject)[
          "aggregation"
        ] as JSONObject;

        if (aggregation["totalCostUSD"]) {
          return json(
            {
              error: {
                code: "BadRequest",
                message:
                  "Invalid query definition: The aggregation column 'CostUSD' is not valid for this scope.",
              },
            },
            400,
          );
        }

        return json({
          properties: {
            columns: COLUMNS,
            rows: [[41.25, 20261118, VM, "Virtual Machines", "EUR"]],
          },
        });
      },
    );

    const read: { records: Array<CloudCostRecord>; complete: boolean } =
      await readWeekOf(api);

    expect(read).toEqual({
      records: [euros({ day: "2026-11-18", amount: 41.25 })],
      complete: true,
    });
    expect(aggregationsOf(api)).toEqual([
      ASKED_IN_USD,
      { totalCost: { name: "Cost", function: "Sum" } },
    ]);
  });

  test("any other refusal is the read's failure, not asked again", async () => {
    const api: FakeProviderApi = costManagementOf((): FakeResponse => {
      return json(
        {
          error: {
            code: "BadRequest",
            message: "Invalid query definition: the time period is invalid.",
          },
        },
        400,
      );
    });

    await expect(readWeekOf(api)).rejects.toBeInstanceOf(LlmProviderError);
    expect(aggregationsOf(api)).toEqual([ASKED_IN_USD]);
  });

  test("a refusal for CostUSD is a 400 that names it", () => {
    const refusal: (statusCode: number, body: string) => LlmProviderError = (
      statusCode: number,
      body: string,
    ): LlmProviderError => {
      return new LlmProviderError({
        message: `Azure Cost Management query failed with HTTP ${statusCode}: ${body}`,
        kind: LlmProviderError.kindFromStatus(statusCode),
        statusCode,
        responseBody: body,
      });
    };

    expect(
      isAzureCostUsdRefused(
        refusal(400, '{"error":{"message":"Invalid column CostUSD"}}'),
      ),
    ).toBe(true);
    expect(
      isAzureCostUsdRefused(
        refusal(400, '{"error":{"message":"Invalid time period"}}'),
      ),
    ).toBe(false);
    // Throttled or not allowed: never a reason to ask without it.
    expect(isAzureCostUsdRefused(refusal(429, "CostUSD"))).toBe(false);
    expect(isAzureCostUsdRefused(refusal(403, "CostUSD"))).toBe(false);
    expect(isAzureCostUsdRefused(new Error("CostUSD"))).toBe(false);
  });

  test("a read's dollars are a conversion: every cost's, of its sign, not its billed figures over again", () => {
    expect(
      hasAzureCostsInUsd([
        euros({ amount: 10, amountInUsd: 10.86 }),
        euros({ amount: -1, amountInUsd: -1.09 }),
      ]),
    ).toBe(true);
    // A fraction of a cent may convert to nothing; a figure of nothing has nothing to convert.
    expect(
      hasAzureCostsInUsd([
        euros({ amount: 10, amountInUsd: 10.86 }),
        euros({ amount: 0.004, amountInUsd: 0 }),
        euros({ amount: 0 }),
      ]),
    ).toBe(true);
    // Some the same in both is a rate's rounding, when others are converted.
    expect(
      hasAzureCostsInUsd([
        euros({ amount: 10, amountInUsd: 10.86 }),
        euros({ amount: 0.01, amountInUsd: 0.01 }),
      ]),
    ).toBe(true);
    expect(
      hasAzureCostsInUsd([
        euros({ amount: 10, amountInUsd: 10 }),
        euros({ amount: 2, amountInUsd: 2 }),
      ]),
    ).toBe(false);
    expect(
      hasAzureCostsInUsd([
        euros({ amount: 10, amountInUsd: 10.86 }),
        euros({ amount: 2 }),
      ]),
    ).toBe(false);
    expect(
      hasAzureCostsInUsd([
        euros({ amount: 10, amountInUsd: 10.86 }),
        euros({ amount: 2, amountInUsd: 0 }),
      ]),
    ).toBe(false);
    expect(
      hasAzureCostsInUsd([
        euros({ amount: 10, amountInUsd: 10.86 }),
        euros({ amount: 2, amountInUsd: -2.17 }),
      ]),
    ).toBe(false);
    // Billed in dollars, or nothing read: nothing to convert.
    expect(hasAzureCostsInUsd([euros({ currency: "USD", amount: 3 })])).toBe(
      true,
    );
    expect(hasAzureCostsInUsd([])).toBe(true);
  });

  test("a subscription's records on each basis keep each query's dollars: actual billed, amortized amortized and net", () => {
    expect(
      mergeAzureCostRecords({
        amortized: [
          euros({ amount: 7.5, amountInUsd: 8.15 }),
          euros({ resourceId: "vm-2", amount: 3, amountInUsd: 3.26 }),
        ],
        actual: [
          euros({ amount: 12, amountInUsd: 13.03 }),
          euros({
            resourceId: "reservation",
            amount: 2920,
            amountInUsd: 3171.12,
          }),
        ],
      }),
    ).toEqual([
      {
        ...euros({ amount: 12 }),
        amortizedAmount: 7.5,
        netAmount: 7.5,
        amountInUsd: 13.03,
        amortizedAmountInUsd: 8.15,
        netAmountInUsd: 8.15,
      },
      {
        ...euros({ resourceId: "reservation", amount: 2920 }),
        amortizedAmount: 0,
        netAmount: 0,
        amountInUsd: 3171.12,
        amortizedAmountInUsd: 0,
        netAmountInUsd: 0,
      },
      {
        ...euros({ resourceId: "vm-2", amount: 0 }),
        amortizedAmount: 3,
        netAmount: 3,
        amountInUsd: 0,
        amortizedAmountInUsd: 3.26,
        netAmountInUsd: 3.26,
      },
    ]);
  });

  test("a query read without dollars leaves its bases without them; a cost billed in dollars carries none", () => {
    // Actual cost read without them: billed has no dollars, amortized and net keep theirs.
    expect(
      mergeAzureCostRecords({
        amortized: [euros({ amount: 7.5, amountInUsd: 8.15 })],
        actual: [euros({ amount: 12 })],
      }),
    ).toEqual([
      {
        ...euros({ amount: 12 }),
        amortizedAmount: 7.5,
        netAmount: 7.5,
        amortizedAmountInUsd: 8.15,
        netAmountInUsd: 8.15,
      },
    ]);
    // Between its daily reads of actual cost, billed is not read: nor its dollars.
    expect(
      mergeAzureCostRecords({
        amortized: [euros({ amount: 7.5, amountInUsd: 8.15 })],
      }),
    ).toEqual([
      {
        ...euros({ amount: 0 }),
        amortizedAmount: 7.5,
        netAmount: 7.5,
        amortizedAmountInUsd: 8.15,
        netAmountInUsd: 8.15,
      },
    ]);
    expect(
      mergeAzureCostRecords({
        amortized: [euros({ currency: "USD", amount: 7.5 })],
        actual: [euros({ currency: "USD", amount: 12 })],
      }),
    ).toEqual([
      {
        ...euros({ currency: "USD", amount: 12 }),
        amortizedAmount: 7.5,
        netAmount: 7.5,
      },
    ]);
  });
});

describe("the ways to spend less, from Azure Advisor", () => {
  function recommendation(
    id: string,
    overrides: JSONObject = {},
    extended: JSONObject = {},
  ): JSONObject {
    return {
      id: `${VM}/providers/Microsoft.Advisor/recommendations/${id}`,
      properties: {
        category: "Cost",
        impact: "High",
        impactedField: "Microsoft.Compute/virtualMachines",
        impactedValue: "Web-1",
        shortDescription: {
          problem: "Right-size or shutdown underutilized virtual machines",
          solution: "Right-size or shutdown underutilized virtual machines",
        },
        resourceMetadata: { resourceId: VM },
        extendedProperties: {
          recommendationType: "SkuChange",
          currentSku: "Standard_D4s_v5",
          targetSku: "Standard_D2s_v5",
          savingsAmount: "73.5",
          savingsCurrency: "EUR",
          regionId: "westeurope",
          ...extended,
        },
        ...overrides,
      },
    };
  }

  test("each cost recommendation with what it saves a month", async () => {
    const api: FakeProviderApi = createFakeProviderApi([
      tokenRoute(),
      {
        host: "management.azure.com",
        path: `/subscriptions/${SUBSCRIPTION}/providers/Microsoft.Advisor/recommendations`,
        respond: (): FakeResponse => {
          return json({
            value: [
              recommendation("rec-1"),
              // Only the annual figure: a twelfth of it a month.
              recommendation(
                "rec-2",
                {
                  shortDescription: {
                    solution:
                      "Buy reserved instances to save money over pay-as-you-go costs",
                  },
                },
                {
                  recommendationType: "",
                  savingsAmount: "",
                  annualSavingsAmount: 1200,
                },
              ),
              // Saves nothing: no recommendation.
              recommendation("rec-3", {}, { savingsAmount: "0" }),
              // Not a cost recommendation.
              recommendation("rec-4", { category: "Security" }),
            ],
          });
        },
      },
    ]);

    const read: {
      recommendations: Array<CloudSavingRecord>;
      complete: boolean;
    } = await readAzureAdvisor({
      arm: armOf(api),
      subscriptionId: SUBSCRIPTION,
    });

    expect(read.complete).toBe(true);
    expect(read.recommendations).toEqual([
      {
        recommendationId: `${VM}/providers/Microsoft.Advisor/recommendations/rec-1`,
        accountId: SUBSCRIPTION,
        region: "westeurope",
        resourceId: VM,
        resourceType: "Microsoft.Compute/virtualMachines",
        resourceName: "Web-1",
        kind: CloudSavingKind.Rightsize,
        action: "Right-size or shutdown underutilized virtual machines",
        currentConfiguration: "Standard_D4s_v5",
        recommendedConfiguration: "Standard_D2s_v5",
        monthlySavings: 73.5,
        monthlyCost: null,
        currency: "EUR",
        effort: "High",
        source: CLOUD_SAVINGS_SOURCE_AZURE,
      },
      expect.objectContaining({
        kind: CloudSavingKind.Commitment,
        monthlySavings: 100,
      }),
    ]);

    const listed: DataSourceHttpRequest = api.requests.find(
      (request: DataSourceHttpRequest): boolean => {
        return request.url.includes("Microsoft.Advisor");
      },
    )!;
    expect(new URL(listed.url).searchParams.get("$filter")).toBe(
      "Category eq 'Cost'",
    );
  });

  test("what each recommendation asks, by its type or its words", () => {
    expect(
      getAzureSavingKind({ recommendationType: "Shutdown", solution: "" }),
    ).toBe(CloudSavingKind.Idle);
    expect(
      getAzureSavingKind({
        recommendationType: "",
        solution: "Delete unattached disks",
      }),
    ).toBe(CloudSavingKind.Idle);
    expect(
      getAzureSavingKind({
        recommendationType: "",
        solution: "Consider Azure savings plan for compute",
      }),
    ).toBe(CloudSavingKind.Commitment);
    expect(
      getAzureSavingKind({
        recommendationType: "",
        solution: "Upgrade to a newer generation",
      }),
    ).toBe(CloudSavingKind.Upgrade);
    expect(
      getAzureSavingKind({ recommendationType: "", solution: "Something" }),
    ).toBe(CloudSavingKind.Other);
    expect(
      readAzureAdvisorRecommendation({
        item: { id: "", properties: {} },
        subscriptionId: SUBSCRIPTION,
      }),
    ).toBeNull();
  });
});

describe("why an Azure subscription's costs or savings could not be read", () => {
  test("an app without the role is told the role, and to run the command again", () => {
    const refused: LlmProviderError = new LlmProviderError({
      message: "Azure cost query failed: AuthorizationFailed",
      kind: CloudConnectionFailureKind.Permission,
      statusCode: 403,
      responseBody: '{"error":{"code":"AuthorizationFailed"}}',
    });

    expect(describeAzureCostFailure({ error: refused, what: "costs" })).toEqual(
      {
        state: CloudCostState.NotAllowed,
        message: expect.stringContaining("Cost Management Reader"),
      },
    );
    expect(
      describeAzureCostFailure({ error: refused, what: "savings" }).state,
    ).toBe(CloudCostState.NotAllowed);
  });

  test("an offer Cost Management does not answer for is said so", () => {
    expect(
      describeAzureCostFailure({
        error: new LlmProviderError({
          message: "Azure cost query failed",
          kind: CloudConnectionFailureKind.Other,
          statusCode: 400,
          responseBody:
            '{"error":{"code":"BadRequest","message":"Offer MS-AZR-0044P is not supported."}}',
        }),
        what: "costs",
      }).state,
    ).toBe(CloudCostState.NotSetUp);
    expect(
      describeAzureCostFailure({
        error: new Error("socket hang up"),
        what: "costs",
      }),
    ).toEqual({ state: CloudCostState.Failed, message: "socket hang up" });
  });
});
