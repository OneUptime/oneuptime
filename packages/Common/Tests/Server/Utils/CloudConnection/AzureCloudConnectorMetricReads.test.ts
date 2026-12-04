import { describe, expect, test } from "@jest/globals";
import AzureCloudConnector from "../../../../Server/Utils/CloudConnection/Azure/AzureCloudConnector";
import { storedAttributesOf } from "../../../../Server/Utils/CloudConnection/CloudMetricPayload";
import {
  CloudConnectionPullState,
  CloudConnectionSettings,
  CloudKnownResource,
  CloudReadResult,
} from "../../../../Server/Utils/CloudConnection/CloudConnectorTypes";
import {
  CloudMetricNotReadKind,
  CloudResourceMetricStatus,
} from "../../../../Types/Cloud/CloudResourceMetricCollection";
import { CloudProvider } from "../../../../Types/Cloud/CloudPlatform";
import { CloudConnectionAuthMethod } from "../../../../Types/CloudConnection/CloudConnectionCatalog";
import { JSONArray, JSONObject } from "../../../../Types/JSON";
import {
  BAD_REQUEST,
  FAKE_SUBSCRIPTION,
  FAKE_TENANT,
  FakeAzureMonitor,
  FakeAzureMonitorOptions,
  FakeMetricError,
  FakeMonitorCall,
  SERVER_BUSY,
  SERVER_BUSY_CALL,
  armIdOf,
  couldNotResolve,
  createFakeAzureMonitor,
  fakeDefinition,
  samplingTypeNotFound,
} from "./FakeAzureMonitor";

/*
 * THE ISSUE'S TENANT, READ THROUGH THE CONNECTION (#10291).
 *
 * Its App Service plans in South Central US, a Front Door profile and a
 * Cosmos DB account, against an Azure Monitor that answers as Azure does:
 * each metric is served with the aggregations its definition lists and
 * fails on its own when a call names another ("Sampling type is not found",
 * "Bad request"), and a busy Azure answers ServerBusy. Read after read, with
 * the state each read hands the next: what is not served is said once and
 * not asked for a day, what Azure was busy for is asked again, and what was
 * not read of a resource is kept for its pages.
 */

const NOW: Date = new Date("2026-10-21T12:07:00Z");
const DAY_MS: number = 24 * 60 * 60 * 1000;
const PLAN_TYPE: string = "Microsoft.Web/serverFarms";
const FRONT_DOOR_TYPE: string = "Microsoft.Cdn/profiles";
const COSMOS_TYPE: string = "Microsoft.DocumentDB/databaseAccounts";
const NIC_TYPE: string = "Microsoft.Network/networkInterfaces";

const connector: AzureCloudConnector = new AzureCloudConnector();

function settings(): CloudConnectionSettings {
  return {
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
}

const AVERAGE_LEVEL: Array<string> = ["Average", "Minimum", "Maximum"];
const BYTES: Array<string> = ["Total", "Average", "Minimum", "Maximum"];

// Each type's metrics as its definitions list them.
const DEFINITIONS: Record<string, Array<JSONObject>> = {
  [PLAN_TYPE]: [
    fakeDefinition({
      name: "CpuPercentage",
      primary: "Average",
      served: AVERAGE_LEVEL,
    }),
    fakeDefinition({
      name: "MemoryPercentage",
      primary: "Average",
      served: AVERAGE_LEVEL,
    }),
    fakeDefinition({
      name: "HttpQueueLength",
      primary: "Average",
      served: AVERAGE_LEVEL,
    }),
    fakeDefinition({
      name: "DiskQueueLength",
      primary: "Average",
      served: AVERAGE_LEVEL,
    }),
    fakeDefinition({ name: "BytesReceived", primary: "Total", served: BYTES }),
    fakeDefinition({ name: "BytesSent", primary: "Total", served: BYTES }),
    fakeDefinition({
      name: "TcpEstablished",
      primary: "Average",
      served: AVERAGE_LEVEL,
    }),
  ],
  [FRONT_DOOR_TYPE]: [
    fakeDefinition({
      name: "RequestCount",
      primary: "Total",
      served: ["Total"],
    }),
    fakeDefinition({
      name: "Percentage5XX",
      primary: "Average",
      served: ["Average"],
    }),
    fakeDefinition({
      name: "TotalLatency",
      primary: "Average",
      served: AVERAGE_LEVEL,
    }),
    fakeDefinition({
      name: "Percentage4XX",
      primary: "Average",
      served: ["Average"],
    }),
    fakeDefinition({
      name: "OriginLatency",
      primary: "Average",
      served: AVERAGE_LEVEL,
    }),
    fakeDefinition({
      name: "OriginHealthPercentage",
      primary: "Average",
      served: ["Average"],
    }),
    fakeDefinition({
      name: "ByteHitRatio",
      primary: "Average",
      served: ["Average"],
    }),
    fakeDefinition({
      name: "OriginRequestCount",
      primary: "Total",
      served: ["Total"],
    }),
    fakeDefinition({
      name: "ResponseSize",
      primary: "Total",
      served: ["Total"],
    }),
  ],
  [NIC_TYPE]: [
    "BytesReceivedRate",
    "BytesSentRate",
    "PacketsReceivedRate",
    "PacketsSentRate",
  ].map((name: string): JSONObject => {
    return fakeDefinition({ name, primary: "Total", served: BYTES });
  }),
  [COSMOS_TYPE]: [
    fakeDefinition({
      name: "TotalRequests",
      primary: "Count",
      served: ["Count"],
    }),
    fakeDefinition({
      name: "TotalRequestUnits",
      primary: "Total",
      served: ["Total"],
    }),
    fakeDefinition({
      name: "NormalizedRUConsumption",
      primary: "Maximum",
      served: ["Maximum", "Average"],
    }),
    fakeDefinition({
      name: "ServerSideLatencyDirect",
      primary: "Average",
      served: AVERAGE_LEVEL,
    }),
    fakeDefinition({
      name: "ServerSideLatencyGateway",
      primary: "Average",
      served: AVERAGE_LEVEL,
    }),
    fakeDefinition({
      name: "ThrottledRequestPercentage",
      primary: "Average",
      served: ["Average"],
    }),
  ],
};

// Each metric's served aggregations, lower case, by its name.
const SERVED: Map<string, Array<string>> = new Map();

for (const definitions of Object.values(DEFINITIONS)) {
  for (const definition of definitions) {
    SERVED.set(
      String((definition["name"] as JSONObject)["value"]),
      (definition["supportedAggregationTypes"] as Array<string>).map(
        (aggregation: string): string => {
          return aggregation.toLowerCase();
        },
      ),
    );
  }
}

/*
 * What Azure Monitor answers a metric asked with an aggregation it is not
 * served with: Cosmos DB's ThrottledRequestPercentage, "Bad request";
 * any other, "Sampling type is not found", naming the first such
 * aggregation as Azure names it (a Total is its "Sum").
 */
function unservedError(data: {
  metric: string;
  aggregations: Array<string>;
}): FakeMetricError | null {
  const served: Array<string> = SERVED.get(data.metric) || [];
  const unserved: string | undefined = data.aggregations.find(
    (aggregation: string): boolean => {
      return !served.includes(aggregation.toLowerCase());
    },
  );

  if (!unserved) {
    return null;
  }

  return data.metric === "ThrottledRequestPercentage"
    ? BAD_REQUEST
    : samplingTypeNotFound(
        data.metric,
        unserved.toLowerCase() === "total" ? "Sum" : unserved,
      );
}

const PLANS: Array<string> = ["plan-web", "plan-api", "plan-jobs"].map(
  (name: string): string => {
    return armIdOf({ type: PLAN_TYPE, name });
  },
);
const FRONT_DOOR: string = armIdOf({ type: FRONT_DOOR_TYPE, name: "fd-prod" });
const COSMOS: string = armIdOf({ type: COSMOS_TYPE, name: "cosmos-orders" });

function known(armId: string, region: string): CloudKnownResource {
  const parts: Array<string> = armId.split("/");

  return {
    providerResourceId: armId,
    resourceType: `${parts[6]}/${parts[7]}`,
    name: parts[8]!,
    region,
    accountId: FAKE_SUBSCRIPTION,
    resourceGroup: parts[4]!,
  };
}

const KNOWN: Array<CloudKnownResource> = [
  ...PLANS.map((armId: string): CloudKnownResource => {
    return known(armId, "southcentralus");
  }),
  known(FRONT_DOOR, "global"),
  known(COSMOS, "southcentralus"),
];

function fakeAzure(options: FakeAzureMonitorOptions = {}): FakeAzureMonitor {
  return createFakeAzureMonitor({
    definitions: (resourceId: string): Array<JSONObject> => {
      const type: string = resourceId.split("/").slice(6, 8).join("/");

      return DEFINITIONS[type] || [];
    },
    ...options,
    metricError: (data: {
      resourceId: string;
      metric: string;
      aggregations: Array<string>;
      attempt: number;
      call: FakeMonitorCall;
    }): FakeMetricError | null => {
      return options.metricError?.(data) || unservedError(data);
    },
  });
}

interface ReadOutcome {
  result: CloudReadResult;
  waits: Array<number>;
}

async function read(
  fake: FakeAzureMonitor,
  state: CloudConnectionPullState = {},
  at: Date = NOW,
  knownResources: Array<CloudKnownResource> = KNOWN,
): Promise<ReadOutcome> {
  const waits: Array<number> = [];
  const result: CloudReadResult = await connector.read(settings(), {
    transport: fake.transport,
    now: (): Date => {
      return at;
    },
    sleep: async (milliseconds: number): Promise<void> => {
      waits.push(milliseconds);
    },
    random: (): number => {
      return 0;
    },
    // Listed just now: this read reads the resources it holds.
    state: { ...state, inventoryAt: at.toISOString() },
    knownResources,
    serviceName: "Microsoft Azure",
    connectionId: "33333333-3333-4333-8333-333333333333",
    maxRequests: 3000,
    maxDurationMs: 6 * 60 * 1000,
  });

  return { result, waits };
}

// The metrics a read wrote, "<resource name> <stored name>".
function written(result: CloudReadResult): Array<string> {
  const found: Set<string> = new Set<string>();

  for (const payload of result.payloads) {
    for (const rm of payload["resourceMetrics"] as JSONArray) {
      const resourceAttributes: JSONArray = (
        (rm as JSONObject)["resource"] as JSONObject
      )["attributes"] as JSONArray;

      for (const sm of (rm as JSONObject)["scopeMetrics"] as JSONArray) {
        for (const metric of (sm as JSONObject)["metrics"] as JSONArray) {
          for (const point of ((metric as JSONObject)["gauge"] as JSONObject)[
            "dataPoints"
          ] as JSONArray) {
            const stored: JSONObject = storedAttributesOf(
              resourceAttributes as never,
              (point as JSONObject)["attributes"] as never,
            ) as JSONObject;

            found.add(`${stored["name"]} ${(metric as JSONObject)["name"]}`);
          }
        }
      }
    }
  }

  return Array.from(found).sort();
}

function statusOf(
  result: CloudReadResult,
  armId: string,
): CloudResourceMetricStatus | undefined {
  return (
    result.nextState.azureMetricStatus as
      | Record<string, CloudResourceMetricStatus>
      | undefined
  )?.[armId.toLowerCase()];
}

function asked(fake: FakeAzureMonitor, metric: string): Array<FakeMonitorCall> {
  return fake.calls.filter((call: FakeMonitorCall): boolean => {
    return call.metrics.includes(metric);
  });
}

describe("the issue's tenant, read through the connection", () => {
  test("every metric of every resource is read, none asked with an aggregation it is not served with, the plans in batches", async () => {
    const fake: FakeAzureMonitor = fakeAzure();
    const { result } = await read(fake);

    // Not one metric answered with an error of its own: nothing to say.
    expect(result.warnings).toEqual([]);
    expect(result.nextState.azureMetricStatus).toEqual({});

    for (const call of fake.calls) {
      for (const metric of call.metrics) {
        expect(
          call.aggregations.every((aggregation: string): boolean => {
            return (SERVED.get(metric) || []).includes(
              aggregation.toLowerCase(),
            );
          }),
        ).toBe(true);
      }
    }

    const minute: Array<string> = written(result);

    for (const name of ["plan-web", "plan-api", "plan-jobs"]) {
      expect(minute).toEqual(
        expect.arrayContaining([
          `${name} azure_cpupercentage_average`,
          `${name} azure_memorypercentage_average`,
          `${name} azure_bytesreceived_total`,
        ]),
      );
    }

    expect(minute).toEqual(
      expect.arrayContaining([
        "fd-prod azure_bytehitratio_average",
        "fd-prod azure_requestcount_total",
        "cosmos-orders azure_throttledrequestpercentage_average",
        "cosmos-orders azure_totalrequests_count",
      ]),
    );

    // The three plans in batches of their own Region's data plane.
    const planCalls: Array<FakeMonitorCall> = asked(fake, "CpuPercentage");

    expect(planCalls).toHaveLength(1);
    expect(planCalls[0]!.isBatch).toBe(true);
    expect(planCalls[0]!.host).toBe("southcentralus.metrics.monitor.azure.com");
    expect(planCalls[0]!.resourceIds).toEqual(PLANS);
    // Front Door is global: a call of its own on Resource Manager.
    expect(asked(fake, "ByteHitRatio")[0]!.host).toBe("management.azure.com");
    expect(asked(fake, "ByteHitRatio")[0]!.aggregations).toEqual(["Average"]);
  });

  test("ServerBusy for CpuPercentage and a 529 for a call are asked again, after a wait, and everything is written", async () => {
    let busyCalls: number = 0;
    const fake: FakeAzureMonitor = fakeAzure({
      metricError: (data: { metric: string; attempt: number }) => {
        return data.metric === "CpuPercentage" && data.attempt === 0
          ? SERVER_BUSY
          : null;
      },
      callAnswer: (data: { call: FakeMonitorCall }) => {
        if (data.call.metrics.includes("BytesReceived") && busyCalls < 1) {
          busyCalls++;
          return SERVER_BUSY_CALL;
        }

        return null;
      },
    });
    const { result, waits } = await read(fake);

    expect(result.warnings).toEqual([]);
    expect(waits.length).toBeGreaterThanOrEqual(2);
    expect(written(result)).toEqual(
      expect.arrayContaining(
        ["plan-web", "plan-api", "plan-jobs"].flatMap((name: string) => {
          return [
            `${name} azure_cpupercentage_average`,
            `${name} azure_bytesreceived_total`,
          ];
        }),
      ),
    );
  });

  test("busy in every round, it is said as busy, kept on each resource since then, and asked again - and cleared - at the next read", async () => {
    let isBusy: boolean = true;
    const fake: FakeAzureMonitor = fakeAzure({
      metricError: (data: { metric: string }) => {
        return isBusy && data.metric === "CpuPercentage" ? SERVER_BUSY : null;
      },
    });
    const first: ReadOutcome = await read(fake);

    expect(first.result.warnings).toEqual([
      `Azure Monitor could not read CpuPercentage of 3 resources: it was busy (${SERVER_BUSY.errorMessage}). The next read asks again.`,
    ]);
    expect(statusOf(first.result, PLANS[0]!)).toEqual({
      metrics: {
        cpupercentage: {
          name: "CpuPercentage",
          kind: CloudMetricNotReadKind.Throttled,
          error: SERVER_BUSY.errorMessage,
          since: NOW.toISOString(),
          at: NOW.toISOString(),
        },
      },
    });
    // The rest of each plan was written.
    expect(written(first.result)).toContain(
      "plan-web azure_memorypercentage_average",
    );
    expect(written(first.result)).not.toContain(
      "plan-web azure_cpupercentage_average",
    );

    isBusy = false;

    const later: Date = new Date(NOW.getTime() + 5 * 60 * 1000);
    const second: ReadOutcome = await read(fake, first.result.nextState, later);

    expect(written(second.result)).toContain(
      "plan-web azure_cpupercentage_average",
    );
    expect(statusOf(second.result, PLANS[0]!)).toBeUndefined();
    expect(second.result.warnings).toEqual([]);
  });

  test("a metric Azure does not serve, even asked alone, is said once, kept, and not asked again until a day has passed", async () => {
    const fake: FakeAzureMonitor = fakeAzure({
      metricError: (data: { metric: string }) => {
        return data.metric === "ThrottledRequestPercentage"
          ? BAD_REQUEST
          : null;
      },
    });
    const first: ReadOutcome = await read(fake);

    expect(first.result.warnings).toEqual([
      "Azure Monitor could not read ThrottledRequestPercentage of 1 resource: it does not serve it for it (Bad request). It is not asked for again until 2026-10-22.",
    ]);
    expect(statusOf(first.result, COSMOS)?.metrics).toEqual({
      throttledrequestpercentage: {
        name: "ThrottledRequestPercentage",
        kind: CloudMetricNotReadKind.Unsupported,
        error: "Bad request",
        since: NOW.toISOString(),
        at: NOW.toISOString(),
        until: new Date(NOW.getTime() + DAY_MS).toISOString(),
      },
    });
    expect(asked(fake, "ThrottledRequestPercentage")).toHaveLength(1);

    // Five minutes on: not asked, nothing said, still kept.
    const soon: Date = new Date(NOW.getTime() + 5 * 60 * 1000);
    const second: ReadOutcome = await read(fake, first.result.nextState, soon);

    expect(asked(fake, "ThrottledRequestPercentage")).toHaveLength(1);
    expect(second.result.warnings).toEqual([]);
    expect(
      statusOf(second.result, COSMOS)?.metrics?.["throttledrequestpercentage"]
        ?.kind,
    ).toBe(CloudMetricNotReadKind.Unsupported);
    // The account's other metrics read as ever.
    expect(written(second.result)).toContain(
      "cosmos-orders azure_totalrequests_count",
    );

    // A day on: asked again.
    const tomorrow: Date = new Date(NOW.getTime() + DAY_MS + 5 * 60 * 1000);

    await read(fake, second.result.nextState, tomorrow);

    expect(asked(fake, "ThrottledRequestPercentage")).toHaveLength(2);
  });

  test("a resource no call of which is answered is kept as not read, since then, with Azure's words; the others are written", async () => {
    const fake: FakeAzureMonitor = fakeAzure({
      callAnswer: (data: { call: FakeMonitorCall }) => {
        return data.call.resourceIds.includes(COSMOS) ? SERVER_BUSY_CALL : null;
      },
    });
    const { result } = await read(fake);
    const status: CloudResourceMetricStatus | undefined = statusOf(
      result,
      COSMOS,
    );

    expect(status?.failed?.since).toBe(NOW.toISOString());
    expect(status?.failed?.error).toContain("Too many queries are in flight");
    expect(result.warnings).toEqual([
      expect.stringMatching(
        /^Could not read the metrics of 1 resource this time: Azure Monitor was busy \(Azure metrics request failed with HTTP 529: .*Too many queries are in flight.*\)\. The next read asks again\.$/,
      ),
    ]);
    expect(written(result)).toContain("plan-web azure_cpupercentage_average");
  });

  test("a batch Azure refuses for the subscription is read a resource at a time, said once, and not asked for a day", async () => {
    const fake: FakeAzureMonitor = fakeAzure({
      callAnswer: (data: { call: FakeMonitorCall }) => {
        return data.call.isBatch
          ? {
              status: 403,
              body: '{"error":{"code":"AuthorizationFailed","message":"The client does not have authorization to perform action Microsoft.Insights/Metrics/Read."}}',
            }
          : null;
      },
    });
    const first: ReadOutcome = await read(fake);

    expect(first.result.warnings).toEqual([
      expect.stringMatching(
        /^Azure Monitor refused to read the metrics of subscription d0cfe6b2-9ac0-4464-9919-dccaee2e48c0 in batches: .*They are read a resource at a time until 2026-10-22\.$/,
      ),
    ]);
    expect(first.result.nextState.azureMetricBatchesOff).toEqual({
      [FAKE_SUBSCRIPTION]: new Date(NOW.getTime() + DAY_MS).toISOString(),
    });
    // Each plan read on its own.
    expect(written(first.result)).toContain(
      "plan-jobs azure_cpupercentage_average",
    );

    const batchesBefore: number = fake.calls.filter(
      (call: FakeMonitorCall): boolean => {
        return call.isBatch;
      },
    ).length;
    const soon: Date = new Date(NOW.getTime() + 5 * 60 * 1000);
    const second: ReadOutcome = await read(fake, first.result.nextState, soon);

    expect(
      fake.calls.filter((call: FakeMonitorCall): boolean => {
        return call.isBatch;
      }).length,
    ).toBe(batchesBefore);
    expect(second.result.warnings).toEqual([]);
    expect(second.result.nextState.azureMetricBatchesOff).toEqual(
      first.result.nextState.azureMetricBatchesOff,
    );

    const tomorrow: Date = new Date(NOW.getTime() + DAY_MS + 60 * 1000);
    const third: ReadOutcome = await read(
      fake,
      second.result.nextState,
      tomorrow,
    );

    // Asked again a day on - and refused again, said again.
    expect(
      fake.calls.filter((call: FakeMonitorCall): boolean => {
        return call.isBatch;
      }).length,
    ).toBeGreaterThan(batchesBefore);
    expect(third.result.warnings).toHaveLength(1);
  });
});

/*
 * ---- NETWORK INTERFACES AZURE MONITOR CANNOT RESOLVE (#12990) ----------
 *
 * A subscription's network interfaces in North Central US: three VMs', and
 * the network interface of a private endpoint, which Azure Monitor answers
 * every metric asked of that it could not resolve the resource - in the
 * worst case, every resource of its batch too. Read after read, with the
 * state each read hands the next. Synthetic ids and names throughout.
 */

const VM_NICS: Array<string> = ["vm-web-nic", "vm-api-nic", "vm-jobs-nic"].map(
  (name: string): string => {
    return armIdOf({ type: NIC_TYPE, name });
  },
);
const ENDPOINT_NIC_NAME: string =
  "pe-orders-db.nic.0f3c5d2e-7a41-4b8e-9c6d-2e1f0a9b8c7d";
const ENDPOINT_NIC: string = armIdOf({
  type: NIC_TYPE,
  name: ENDPOINT_NIC_NAME,
});
const NIC_KNOWN: Array<CloudKnownResource> = [
  VM_NICS[0]!,
  ENDPOINT_NIC,
  VM_NICS[1]!,
  VM_NICS[2]!,
].map((armId: string): CloudKnownResource => {
  return known(armId, "northcentralus");
});
const NIC_WRITTEN: Array<string> = [
  "bytesreceivedrate",
  "bytessentrate",
  "packetsreceivedrate",
  "packetssentrate",
].map((metric: string): string => {
  return `azure_${metric}_total`;
});

function isAbout(resourceIds: Array<string>, armId: string): boolean {
  return resourceIds.some((resourceId: string): boolean => {
    return resourceId.toLowerCase() === armId.toLowerCase();
  });
}

// What each VM's network interface had written of it.
function writtenOfVms(result: CloudReadResult): Array<string> {
  return written(result).filter((line: string): boolean => {
    return line.startsWith("vm-");
  });
}

const EVERY_VM_METRIC: Array<string> = [
  "vm-api-nic",
  "vm-jobs-nic",
  "vm-web-nic",
].flatMap((name: string): Array<string> => {
  return NIC_WRITTEN.map((metric: string): string => {
    return `${name} ${metric}`;
  });
});

function nicCallsSince(
  fake: FakeAzureMonitor,
  from: number,
): Array<FakeMonitorCall> {
  return fake.calls.slice(from).filter((call: FakeMonitorCall): boolean => {
    return call.metrics.includes("BytesReceivedRate");
  });
}

describe("a network interface Azure Monitor cannot resolve, read through the connection (#12990)", () => {
  test("Azure answering its whole batch so: every other interface is written, it is said once - by name, in Azure's words - and it is not asked about for a day", async () => {
    // As the issue's tenant saw it, at its worst: the batch's every resource answered with the one.
    const fake: FakeAzureMonitor = fakeAzure({
      metricError: (data: { call: FakeMonitorCall }) => {
        return isAbout(data.call.resourceIds, ENDPOINT_NIC)
          ? couldNotResolve(ENDPOINT_NIC)
          : null;
      },
    });
    const first: ReadOutcome = await read(fake, {}, NOW, NIC_KNOWN);

    expect(first.result.warnings).toEqual([
      `Azure Monitor could not resolve 1 resource, so it has no metrics of it: ${ENDPOINT_NIC_NAME}. ${couldNotResolve(ENDPOINT_NIC).errorMessage} Its metrics are not asked for again until 2026-10-22.`,
    ]);
    // Nothing lost of the others: each asked again on its own, at once.
    expect(writtenOfVms(first.result)).toEqual(EVERY_VM_METRIC);
    expect(written(first.result).join("\n")).not.toContain("pe-orders-db");

    for (const vm of VM_NICS) {
      expect(statusOf(first.result, vm)).toBeUndefined();
    }

    const status: CloudResourceMetricStatus | undefined = statusOf(
      first.result,
      ENDPOINT_NIC,
    );

    expect(status?.failed).toBeUndefined();
    expect(
      Object.values(status?.metrics || {}).map(
        (metric: {
          name: string;
          kind: string;
          until?: string | undefined;
        }) => {
          return `${metric.name} ${metric.kind} ${metric.until}`;
        },
      ),
    ).toEqual(
      [
        "BytesReceivedRate",
        "BytesSentRate",
        "PacketsReceivedRate",
        "PacketsSentRate",
      ].map((name: string): string => {
        return `${name} ${CloudMetricNotReadKind.Unsupported} ${new Date(NOW.getTime() + DAY_MS).toISOString()}`;
      }),
    );
    // No refusal of the type's batches: the next read batches the rest.
    expect(first.result.nextState.azureMetricBatchesOff).toEqual({});

    // Five minutes on: not asked, nothing said - the others in one batch again.
    const before: number = fake.calls.length;
    const soon: Date = new Date(NOW.getTime() + 5 * 60 * 1000);
    const second: ReadOutcome = await read(
      fake,
      first.result.nextState,
      soon,
      NIC_KNOWN,
    );
    const asked: Array<FakeMonitorCall> = nicCallsSince(fake, before);

    expect(second.result.warnings).toEqual([]);
    expect(
      asked.map((call: FakeMonitorCall): string => {
        return `${call.isBatch ? "batch" : "one"}:${call.resourceIds.length}`;
      }),
    ).toEqual(["batch:3"]);
    expect(
      asked.some((call: FakeMonitorCall): boolean => {
        return isAbout(call.resourceIds, ENDPOINT_NIC);
      }),
    ).toBe(false);
    expect(writtenOfVms(second.result)).toEqual(EVERY_VM_METRIC);
    expect(statusOf(second.result, ENDPOINT_NIC)?.metrics).toEqual(
      status?.metrics,
    );
  });

  test("a day on it is asked again, and said again once; once Azure answers for it, it is read as any other and nothing is kept of it", async () => {
    let isResolved: boolean = false;
    const fake: FakeAzureMonitor = fakeAzure({
      metricError: (data: { resourceId: string }) => {
        return !isResolved && isAbout([data.resourceId], ENDPOINT_NIC)
          ? couldNotResolve(ENDPOINT_NIC)
          : null;
      },
    });
    const first: ReadOutcome = await read(fake, {}, NOW, NIC_KNOWN);

    expect(first.result.warnings).toHaveLength(1);

    const tomorrow: Date = new Date(NOW.getTime() + DAY_MS + 5 * 60 * 1000);
    const before: number = fake.calls.length;
    const second: ReadOutcome = await read(
      fake,
      first.result.nextState,
      tomorrow,
      NIC_KNOWN,
    );

    // Asked again with the others, in their batch: answered alone so, the others read.
    expect(
      nicCallsSince(fake, before).map((call: FakeMonitorCall): string => {
        return `${call.isBatch ? "batch" : "one"}:${call.resourceIds.length}`;
      }),
    ).toEqual(["batch:4"]);
    expect(second.result.warnings).toEqual([
      expect.stringMatching(
        /^Azure Monitor could not resolve 1 resource, so it has no metrics of it: pe-orders-db\.nic\.0f3c5d2e-7a41-4b8e-9c6d-2e1f0a9b8c7d\. .* Its metrics are not asked for again until 2026-10-23\.$/,
      ),
    ]);
    expect(writtenOfVms(second.result)).toEqual(EVERY_VM_METRIC);
    expect(
      statusOf(second.result, ENDPOINT_NIC)?.metrics?.["bytesreceivedrate"]
        ?.since,
    ).toBe(NOW.toISOString());

    // Azure resolves it now: a day on, it is read, and nothing is kept or said of it.
    isResolved = true;

    const later: Date = new Date(tomorrow.getTime() + DAY_MS + 5 * 60 * 1000);
    const third: ReadOutcome = await read(
      fake,
      second.result.nextState,
      later,
      NIC_KNOWN,
    );

    expect(third.result.warnings).toEqual([]);
    expect(written(third.result)).toEqual(
      expect.arrayContaining(
        NIC_WRITTEN.map((metric: string): string => {
          return `${ENDPOINT_NIC_NAME} ${metric}`;
        }),
      ),
    );
    expect(statusOf(third.result, ENDPOINT_NIC)).toBeUndefined();
  });

  test("however many it cannot resolve, and however many metrics each was asked for, the read says so in one warning that names them", async () => {
    const other: string = armIdOf({
      type: NIC_TYPE,
      name: "pe-cache.nic.7d1e2f3a-4b5c-4d6e-8f70-819a2b3c4d5e",
    });
    const fake: FakeAzureMonitor = fakeAzure({
      metricError: (data: { resourceId: string }) => {
        const named: string | undefined = [ENDPOINT_NIC, other].find(
          (armId: string): boolean => {
            return isAbout([data.resourceId], armId);
          },
        );

        return named ? couldNotResolve(named) : null;
      },
    });
    const { result } = await read(fake, {}, NOW, [
      ...NIC_KNOWN,
      known(other, "northcentralus"),
    ]);

    expect(result.warnings).toEqual([
      `Azure Monitor could not resolve 2 resources, so it has no metrics of them: ${ENDPOINT_NIC_NAME} and pe-cache.nic.7d1e2f3a-4b5c-4d6e-8f70-819a2b3c4d5e. ${couldNotResolve(ENDPOINT_NIC).errorMessage} Their metrics are not asked for again until 2026-10-22.`,
    ]);
    // Each of the two kept as not served, every metric of it.
    expect(Object.keys(statusOf(result, other)?.metrics || {})).toHaveLength(4);
    expect(writtenOfVms(result)).toEqual(EVERY_VM_METRIC);
  });

  test("a network interface the inventory found is a private endpoint's is never asked about, and nothing is said of it; what earlier reads kept of it is dropped", async () => {
    const fake: FakeAzureMonitor = fakeAzure({
      metricError: (data: { call: FakeMonitorCall }) => {
        return isAbout(data.call.resourceIds, ENDPOINT_NIC)
          ? couldNotResolve(ENDPOINT_NIC)
          : null;
      },
    });
    const { result } = await read(
      fake,
      {
        azureResourcesWithoutMetrics: [ENDPOINT_NIC.toLowerCase()],
        azureMetricStatus: {
          [ENDPOINT_NIC.toLowerCase()]: {
            metrics: {
              bytesreceivedrate: {
                name: "BytesReceivedRate",
                kind: CloudMetricNotReadKind.Unsupported,
                error: couldNotResolve(ENDPOINT_NIC).errorMessage.slice(0, 120),
                since: NOW.toISOString(),
                at: NOW.toISOString(),
                until: new Date(NOW.getTime() - 60 * 1000).toISOString(),
              },
            },
          },
        },
      },
      NOW,
      NIC_KNOWN,
    );

    expect(
      fake.calls.some((call: FakeMonitorCall): boolean => {
        return isAbout(call.resourceIds, ENDPOINT_NIC);
      }),
    ).toBe(false);
    expect(
      nicCallsSince(fake, 0).map((call: FakeMonitorCall): string => {
        return `${call.isBatch ? "batch" : "one"}:${call.resourceIds.length}`;
      }),
    ).toEqual(["batch:3"]);
    expect(result.warnings).toEqual([]);
    expect(writtenOfVms(result)).toEqual(EVERY_VM_METRIC);
    expect(statusOf(result, ENDPOINT_NIC)).toBeUndefined();
    // Still known to have none: the inventory says otherwise, not a read.
    expect(result.nextState.azureResourcesWithoutMetrics).toEqual([
      ENDPOINT_NIC.toLowerCase(),
    ]);
    // Still listed among the subscription's resources.
    expect(
      result.resources.some(
        (resource: {
          resource: { providerResourceId?: string | undefined };
        }) => {
          return (
            String(resource.resource.providerResourceId || "").toLowerCase() ===
            ENDPOINT_NIC.toLowerCase()
          );
        },
      ),
    ).toBe(true);
  });
});
