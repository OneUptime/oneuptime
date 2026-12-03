import CloudConnectionPullRunner, {
  CLOUD_READ_MAX_DURATION_MS,
  CLOUD_READ_MAX_REQUESTS,
  COLLECTOR_QUEUES_UNKNOWN_WARNING,
  CloudConnectionPullOutcome,
  CloudMetricsImporter,
} from "../../../../Server/Utils/CloudConnection/CloudConnectionPullRunner";
import {
  CollectorMessagingQueues,
  NO_COLLECTOR_QUEUES,
  getMessagingNamespaceSeriesKey,
  getMessagingQueueSeriesKey,
} from "../../../../Server/Utils/CloudConnection/CloudCollectorQueues";
import MetricService from "../../../../Server/Services/MetricService";
import AggregationInterval from "../../../../Types/BaseDatabase/AggregationInterval";
import AggregationType from "../../../../Types/BaseDatabase/AggregationType";
import InBetween from "../../../../Types/BaseDatabase/InBetween";
import Includes from "../../../../Types/BaseDatabase/Includes";
import IsNull from "../../../../Types/BaseDatabase/IsNull";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import CloudConnection from "../../../../Models/DatabaseModels/CloudConnection";
import CloudConnectionService from "../../../../Server/Services/CloudConnectionService";
import CloudResourceService from "../../../../Server/Services/CloudResourceService";
import CloudConnectionResourceSync, {
  CloudConnectionSyncResult,
  getResourceBudgetWarning,
} from "../../../../Server/Utils/CloudConnection/CloudConnectionResourceSync";
import CloudConnectionLanes from "../../../../Server/Utils/CloudConnection/CloudConnectionLanes";
import CloudConnectorRegistry from "../../../../Server/Utils/CloudConnection/CloudConnectorRegistry";
import CloudResourceReadingsWriter, {
  CollectedCloudReadings,
} from "../../../../Server/Utils/CloudConnection/CloudResourceReadings";
import CloudStreamReadings from "../../../../Server/Utils/CloudConnection/CloudStreamReadings";
import {
  CloudConnectionSettings,
  CloudConnector,
  CloudInventoryResult,
  CloudReadOptions,
  CloudReadResult,
} from "../../../../Server/Utils/CloudConnection/CloudConnectorTypes";
import LlmConnectionPullRunner from "../../../../Server/Utils/LlmObservability/LlmConnectionPullRunner";
import LlmProviderError from "../../../../Server/Utils/LlmObservability/LlmProviderError";
import { CloudProvider } from "../../../../Types/Cloud/CloudPlatform";
import {
  CloudAddedMetric,
  CloudAddedMetricScope,
} from "../../../../Types/Cloud/CloudAddedMetrics";
import CloudRetiredMetricReads from "../../../../Server/Utils/CloudConnection/CloudRetiredMetricReads";
import logger from "../../../../Server/Utils/Logger";
import { CloudMonitoredResource } from "../../../../Types/Cloud/CloudMonitoredResource";
import { CloudConnectionFailureKind } from "../../../../Types/CloudConnection/CloudConnectionTest";
import { AwsStreamCoverage } from "../../../../Types/CloudConnection/CloudStreamStack";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";

/*
 * One read of one cloud connection: the plan gate, what it hands the
 * connector (its state, its service, the resources it holds, the read's
 * bounds), that the resources are kept before their metrics are imported,
 * and what it records - when it read, what it found, the error without the
 * secret, where the next read resumes and when it comes.
 */

const PROJECT: ObjectID = new ObjectID("11111111-1111-4111-8111-111111111111");
const SERVICE: ObjectID = new ObjectID("22222222-2222-4222-8222-222222222222");
const CONNECTION: ObjectID = new ObjectID(
  "33333333-3333-4333-8333-333333333333",
);
const NOW: Date = new Date("2026-10-21T12:07:00Z");
const SECRET: string = "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY";
const MINUTE: number = 60 * 1000;

const EC2: CloudMonitoredResource = {
  provider: CloudProvider.AWS,
  source: "aws_cloudwatch" as CloudMonitoredResource["source"],
  resourceType: "AWS::EC2::Instance",
  name: "i-0aaa",
  providerResourceId: "arn:aws:ec2:us-east-1:123456789012:instance/i-0aaa",
  accountId: "123456789012",
  region: "us-east-1",
  resourceGroup: "",
  identityKey:
    "aws|123456789012|us-east-1|aws::ec2::instance|instanceid=i-0aaa",
  telemetryAttributes: {},
};

let connection: CloudConnection;
let recorded: Array<JSONObject>;
let order: Array<string>;
let imported: Array<{ projectId: ObjectID; payload: JSONObject }>;
let readCalls: Array<CloudReadOptions>;
let readResult: () => Promise<CloudReadResult>;
let syncCalls: Array<JSONObject>;

const importMetrics: CloudMetricsImporter = async (data: {
  projectId: ObjectID;
  payload: JSONObject;
}): Promise<void> => {
  order.push("import");
  imported.push(data);
};

function result(overrides: Partial<CloudReadResult> = {}): CloudReadResult {
  return {
    accounts: ["123456789012"],
    resources: [{ resource: EC2, displayName: "web-1" }],
    completelyListedAccounts: [],
    payloads: [{ resourceMetrics: [] }, { resourceMetrics: [] }],
    pointsWritten: 24,
    requestCount: 9,
    warnings: [],
    complete: true,
    nextState: { cursors: { "300": "2026-10-21T11:55:00.000Z" } },
    ...overrides,
  };
}

const SYNCED: CloudConnectionSyncResult = {
  resourceCount: 12,
  resourceTypes: [{ type: "AWS::EC2::Instance", count: 12 }],
  regions: [{ region: "us-east-1", count: 12 }],
  newResources: 1,
  archivedResources: 0,
  hasMore: false,
};

function lastRecord(): JSONObject {
  expect(recorded.length).toBeGreaterThan(0);
  return recorded[recorded.length - 1]!;
}

async function run(): Promise<CloudConnectionPullOutcome> {
  return await CloudConnectionPullRunner.run(CONNECTION, {
    importMetrics,
    now: () => {
      return NOW;
    },
  });
}

beforeEach(() => {
  recorded = [];
  order = [];
  imported = [];
  readCalls = [];
  syncCalls = [];
  readResult = async () => {
    return result();
  };

  connection = new CloudConnection();
  connection.id = CONNECTION;
  connection.projectId = PROJECT;
  connection.name = "Production AWS";
  connection.provider = CloudProvider.AWS;
  connection.isEnabled = true;
  connection.config = { readIntervalInMinutes: "10" };
  connection.pullState = { activePairs: ["us-east-1|AWS/EC2"] };

  jest
    .spyOn(CloudConnectionService, "findOneById")
    .mockImplementation((async () => {
      return connection;
    }) as never);
  jest
    .spyOn(CloudConnectionService, "updateOneById")
    .mockImplementation((async (data: { data: JSONObject }) => {
      recorded.push(data.data);
    }) as never);
  jest
    .spyOn(CloudConnectionService, "ensureTelemetryService")
    .mockResolvedValue({ serviceId: SERVICE, serviceName: "Production AWS" });
  jest
    .spyOn(CloudConnectionService, "getConnectorSettings")
    .mockImplementation((async (): Promise<CloudConnectionSettings> => {
      return {
        provider: CloudProvider.AWS,
        projectId: PROJECT.toString(),
        config: {},
        secrets: { secretAccessKey: SECRET },
      };
    }) as never);
  jest
    .spyOn(LlmConnectionPullRunner, "isTelemetryAllowed")
    .mockResolvedValue(true);
  jest.spyOn(CloudConnectionResourceSync, "loadLinked").mockResolvedValue([
    {
      id: new ObjectID("44444444-4444-4444-8444-444444444444"),
      resourceIdentifier: "aws:abc",
      providerResourceId: EC2.providerResourceId,
      cloudResourceType: EC2.resourceType,
      name: "web-1",
      cloudRegion: "us-east-1",
      cloudAccountId: "123456789012",
      cloudResourceGroup: "",
      isArchived: false,
      cloudTags: {},
      cloudInventoryFingerprint: "",
    },
  ]);
  jest.spyOn(CloudConnectionResourceSync, "sync").mockImplementation((async (
    data: JSONObject,
  ) => {
    order.push("sync");
    syncCalls.push(data);
    return SYNCED;
  }) as never);

  const connector: CloudConnector = {
    provider: CloudProvider.AWS,
    validateSettings: () => {},
    testConnection: async () => {
      throw new Error("not used");
    },
    read: async (
      _settings: CloudConnectionSettings,
      options: CloudReadOptions,
    ): Promise<CloudReadResult> => {
      readCalls.push(options);
      return await readResult();
    },
  };

  jest.spyOn(CloudConnectorRegistry, "getConnector").mockReturnValue(connector);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("a read that works", () => {
  test("hands the connector its state, its service, what it holds and the read's bounds", async () => {
    await run();

    const options: CloudReadOptions = readCalls[0]!;

    expect(options.state).toEqual({ activePairs: ["us-east-1|AWS/EC2"] });
    expect(options.serviceName).toBe("Production AWS");
    expect(options.connectionId).toBe(CONNECTION.toString());
    expect(options.maxRequests).toBe(CLOUD_READ_MAX_REQUESTS);
    expect(options.maxDurationMs).toBe(CLOUD_READ_MAX_DURATION_MS);
    expect(options.now!()).toEqual(NOW);
    expect(options.knownResources).toEqual([
      {
        providerResourceId: EC2.providerResourceId,
        resourceType: EC2.resourceType,
        name: "web-1",
        region: "us-east-1",
        accountId: "123456789012",
        resourceGroup: "",
      },
    ]);
  });

  test("keeps the resources before it imports their metrics, every payload", async () => {
    await run();

    expect(order).toEqual(["sync", "import", "import"]);
    expect(
      imported.map((entry: { projectId: ObjectID }) => {
        return entry.projectId.toString();
      }),
    ).toEqual([PROJECT.toString(), PROJECT.toString()]);
    expect(syncCalls[0]).toEqual(
      expect.objectContaining({
        projectId: PROJECT,
        connectionId: CONNECTION,
        discovered: [{ resource: EC2, displayName: "web-1" }],
        completelyListedAccounts: [],
      }),
    );
  });

  test("records what it found, where it got to, and reads again after the connection's interval", async () => {
    const outcome: CloudConnectionPullOutcome = await run();

    expect(outcome.status).toBe("success");
    expect(lastRecord()).toEqual(
      expect.objectContaining({
        lastPulledAt: NOW,
        lastSuccessfulPullAt: NOW,
        lastError: null,
        pullState: { cursors: { "300": "2026-10-21T11:55:00.000Z" } },
        nextPullAt: new Date(NOW.getTime() + 10 * MINUTE),
      }),
    );
    expect(lastRecord()["lastPullResult"]).toEqual(
      expect.objectContaining({
        status: "success",
        accounts: ["123456789012"],
        resourceCount: 12,
        resourceTypes: [{ type: "AWS::EC2::Instance", count: 12 }],
        regions: [{ region: "us-east-1", count: 12 }],
        newResources: 1,
        archivedResources: 0,
        pointsWritten: 24,
        requestCount: 9,
        warnings: [],
      }),
    );
  });

  test("a read a bound stopped is partial, and carries on within a minute", async () => {
    readResult = async () => {
      return result({ complete: false, warnings: ["stopped at its limit"] });
    };

    const outcome: CloudConnectionPullOutcome = await run();

    expect(outcome.status).toBe("partial");
    expect(lastRecord()["nextPullAt"]).toEqual(
      new Date(NOW.getTime() + MINUTE),
    );
  });

  test("more new resources than one read adds is partial, and said", async () => {
    jest
      .spyOn(CloudConnectionResourceSync, "sync")
      .mockResolvedValue({ ...SYNCED, hasMore: true });

    const outcome: CloudConnectionPullOutcome = await run();

    expect(outcome.status).toBe("partial");
    expect(
      (lastRecord()["lastPullResult"] as JSONObject)["warnings"],
    ).toContain(
      "More resources were found than one read adds: the next read adds the rest.",
    );
  });

  test("a read whose new resources the project's budget refused is a success, says so, and reads again after the connection's interval (#12341)", async () => {
    jest
      .spyOn(CloudConnectionResourceSync, "sync")
      .mockResolvedValue({ ...SYNCED, hasMore: false, budgetReached: true });

    const outcome: CloudConnectionPullOutcome = await run();

    expect(outcome.status).toBe("success");
    expect(lastRecord()["nextPullAt"]).toEqual(
      new Date(NOW.getTime() + 10 * MINUTE),
    );
    expect((lastRecord()["lastPullResult"] as JSONObject)["warnings"]).toEqual([
      getResourceBudgetWarning(),
    ]);
  });

  test("the budget's warning names the budget, or says discovery is off", () => {
    const previous: string | undefined =
      process.env["CLOUD_RESOURCE_AUTO_CREATE_BUDGET"];

    try {
      process.env["CLOUD_RESOURCE_AUTO_CREATE_BUDGET"] = "1200";
      expect(getResourceBudgetWarning()).toBe(
        "New cloud resources are not added: the project holds its budget of 1200 live resources (CLOUD_RESOURCE_AUTO_CREATE_BUDGET). They are added once some are archived.",
      );

      process.env["CLOUD_RESOURCE_AUTO_CREATE_BUDGET"] = "0";
      expect(getResourceBudgetWarning()).toBe(
        "New cloud resources are not added: resource discovery is turned off (CLOUD_RESOURCE_AUTO_CREATE_BUDGET is 0).",
      );
    } finally {
      if (previous === undefined) {
        delete process.env["CLOUD_RESOURCE_AUTO_CREATE_BUDGET"];
      } else {
        process.env["CLOUD_RESOURCE_AUTO_CREATE_BUDGET"] = previous;
      }
    }
  });
});

/*
 * #9739's gap: a deprecated metric a monitor or a chart of the project
 * still reads is read of the resources it reads, until it is moved
 * (CloudRetiredMetricReads): the connector gets it as one more addition.
 */
describe("a deprecated metric what still reads it", () => {
  const RETIRED: CloudAddedMetric = {
    key: "resource|microsoft.documentdb/databaseaccounts|azure:abc||serversidelatency",
    provider: CloudProvider.Azure,
    scope: CloudAddedMetricScope.Resource,
    resourceType: "Microsoft.DocumentDB/databaseAccounts",
    cloudResourceId: "azure:abc",
    azureResourceId:
      "/subscriptions/sub/resourceGroups/rg/providers/Microsoft.DocumentDB/databaseAccounts/orders",
    name: "ServerSideLatency",
    aggregation: "Average",
    grain: "PT1M",
    unit: "MilliSeconds",
    addedAt: "2026-11-19T00:00:00.000Z",
  };
  const OWN: JSONObject = {
    key: "type|microsoft.documentdb/databaseaccounts|||totalrequestunits",
    provider: CloudProvider.Azure,
    scope: CloudAddedMetricScope.Type,
    resourceType: "Microsoft.DocumentDB/databaseAccounts",
    name: "TotalRequestUnits",
    aggregation: "Total",
    grain: "PT1M",
    unit: "Count",
    addedAt: "2026-11-01T00:00:00.000Z",
  };

  async function runWith(
    find: (data: {
      projectId: ObjectID;
      provider: unknown;
      now: Date;
    }) => Promise<Array<CloudAddedMetric>>,
  ): Promise<CloudConnectionPullOutcome> {
    return await CloudConnectionPullRunner.run(CONNECTION, {
      importMetrics,
      now: () => {
        return NOW;
      },
      findRetiredMetricReads: find as never,
    });
  }

  test("are handed to the connector after the connection's own additions, for the project, the provider and the read's time", async () => {
    connection.provider = CloudProvider.Azure;
    connection.addedMetrics = { metrics: [OWN] };
    const asked: Array<JSONObject> = [];

    await runWith(
      async (data: { projectId: ObjectID; provider: unknown; now: Date }) => {
        asked.push({
          projectId: data.projectId.toString(),
          provider: String(data.provider),
          now: data.now.toISOString(),
        });
        return [RETIRED];
      },
    );

    expect(asked).toEqual([
      {
        projectId: PROJECT.toString(),
        provider: CloudProvider.Azure,
        now: NOW.toISOString(),
      },
    ]);
    expect(
      (readCalls[0]!.addedMetrics || []).map((metric: CloudAddedMetric) => {
        return metric.name;
      }),
    ).toEqual(["TotalRequestUnits", "ServerSideLatency"]);
    expect(readCalls[0]!.addedMetrics![1]).toEqual(RETIRED);
    // Never stored on the connection: a person's additions stay theirs.
    expect(
      recorded.some((data: JSONObject): boolean => {
        return "addedMetrics" in data;
      }),
    ).toBe(false);
  });

  test("a lookup that fails reads none this time: the read goes on, and says why in the log", async () => {
    connection.provider = CloudProvider.GCP;
    const logged: jest.SpyInstance = jest
      .spyOn(logger, "error")
      .mockImplementation((() => {}) as never);

    const outcome: CloudConnectionPullOutcome = await runWith(async () => {
      throw new Error("Postgres is away");
    });

    expect(outcome.status).toBe("success");
    expect(readCalls).toHaveLength(1);
    expect(readCalls[0]!.addedMetrics).toEqual([]);
    expect(logged).toHaveBeenCalled();
  });

  test("without a finder of its own, an AWS connection asks for none and reads as it always has", async () => {
    const find: jest.SpyInstance = jest.spyOn(
      CloudRetiredMetricReads,
      "findQueries",
    );

    await run();

    expect(find).not.toHaveBeenCalled();
    expect(readCalls[0]!.addedMetrics).toEqual([]);
  });
});

describe("the read's clock", () => {
  test("every request is signed with the time it is sent: the connector and the lanes get the clock, the read keeps its start", async () => {
    let minutes: number = 0;
    const clock: () => Date = (): Date => {
      return new Date(NOW.getTime() + minutes * MINUTE);
    };
    const inventory: jest.SpyInstance = jest
      .spyOn(CloudConnectionLanes, "runInventory")
      .mockResolvedValue({
        ran: false,
        warnings: [],
        accounts: [],
        listedInFull: [],
      });
    const changes: jest.SpyInstance = jest
      .spyOn(CloudConnectionLanes, "runChanges")
      .mockResolvedValue({ ran: false, warnings: [], recorded: 0 });

    await CloudConnectionPullRunner.run(CONNECTION, {
      importMetrics,
      now: clock,
    });

    // The connector's clock moves: a request seven minutes on is signed seven minutes on.
    minutes = 7;
    expect(readCalls[0]!.now!()).toEqual(new Date(NOW.getTime() + 7 * MINUTE));

    for (const lane of [inventory, changes]) {
      const given: { now: Date; clock: () => Date } = lane.mock
        .calls[0]![0] as { now: Date; clock: () => Date };

      // Its windows and cursors keep the read's start...
      expect(given.now).toEqual(NOW);
      // ...and its requests the time they are sent.
      expect(given.clock()).toEqual(new Date(NOW.getTime() + 7 * MINUTE));
    }

    // What the read records is its start.
    expect(lastRecord()["lastPulledAt"]).toEqual(NOW);
  });
});

/*
 * #12341: a read and a listing whose new resources the project's budget
 * refuses, end to end - a connector that finds 2,000 resources the
 * connection does not hold, the read's and the listing's own syncs, and a
 * budget that refuses every create.
 */
describe("a connection at the project's resource budget", () => {
  test("finds 2,000 new resources, read and listed: a success, the budget said once, the next read and listing on their intervals", async () => {
    const found: Array<CloudMonitoredResource> = Array.from(
      { length: 2000 },
      (_value: unknown, index: number): CloudMonitoredResource => {
        return {
          ...EC2,
          name: `i-${index}`,
          providerResourceId: `arn:aws:ec2:us-east-1:123456789012:instance/i-${index}`,
          identityKey: `aws|123456789012|us-east-1|aws::ec2::instance|instanceid=i-${index}`,
        };
      },
    );

    jest.spyOn(CloudConnectionResourceSync, "sync").mockRestore();
    readResult = async () => {
      return result({
        resources: found.map((resource: CloudMonitoredResource) => {
          return { resource };
        }),
      });
    };

    const connector: CloudConnector = {
      provider: CloudProvider.AWS,
      validateSettings: () => {},
      testConnection: async () => {
        throw new Error("not used");
      },
      read: async (): Promise<CloudReadResult> => {
        return await readResult();
      },
      readInventory: async (): Promise<CloudInventoryResult> => {
        return {
          items: found.map((resource: CloudMonitoredResource) => {
            return {
              resource,
              tags: {},
              properties: {},
              relationships: [],
              endpoints: [],
            };
          }),
          accounts: [],
          completelyListed: [],
          warnings: [],
          complete: true,
        };
      },
    };
    jest
      .spyOn(CloudConnectorRegistry, "getConnector")
      .mockReturnValue(connector);

    // None of them is a row yet, and the budget refuses every create.
    jest.spyOn(CloudResourceService, "findBy").mockResolvedValue([]);
    const findOrCreate: jest.SpyInstance = jest
      .spyOn(CloudResourceService, "findOrCreateMonitoredResource")
      .mockResolvedValue({
        cloudResource: null,
        created: false,
        isOverBudget: true,
      });
    jest.spyOn(CloudResourceService, "getRepository").mockReturnValue({
      manager: {
        query: async (): Promise<unknown> => {
          return [[], 0];
        },
      },
    } as never);
    jest
      .spyOn(CloudConnectionLanes, "runChanges")
      .mockResolvedValue({ ran: false, warnings: [], recorded: 0 });
    jest.spyOn(CloudConnectionLanes, "keepAccounts").mockResolvedValue();

    const outcome: CloudConnectionPullOutcome = await run();

    // One refusal for the read, one for the listing: not 500 each.
    expect(findOrCreate).toHaveBeenCalledTimes(2);
    expect(outcome.status).toBe("success");
    expect((lastRecord()["lastPullResult"] as JSONObject)["warnings"]).toEqual([
      getResourceBudgetWarning(),
    ]);
    // The next read after the connection's interval, not a minute...
    expect(lastRecord()["nextPullAt"]).toEqual(
      new Date(NOW.getTime() + 10 * MINUTE),
    );
    // ...and the next listing after the inventory's, not on that read.
    expect((lastRecord()["pullState"] as JSONObject)["inventoryListedAt"]).toBe(
      NOW.toISOString(),
    );
  });
});

describe("the inventory's part of a read", () => {
  test("a listing with resources left to add makes the read partial: the next read, a minute later, adds the rest", async () => {
    jest.spyOn(CloudConnectionLanes, "runInventory").mockResolvedValue({
      ran: true,
      warnings: [
        "The accounts have more resources than one read adds: the next read adds the rest.",
      ],
      accounts: [],
      listedInFull: [],
      synced: { ...SYNCED, hasMore: true },
    });
    jest
      .spyOn(CloudConnectionLanes, "runChanges")
      .mockResolvedValue({ ran: false, warnings: [], recorded: 0 });

    const outcome: CloudConnectionPullOutcome = await run();

    expect(outcome.status).toBe("partial");
    expect(lastRecord()["nextPullAt"]).toEqual(
      new Date(NOW.getTime() + MINUTE),
    );
  });

  test("a listing the project's budget stopped is not partial: the next read is on the connection's interval, and the budget is said once (#12341)", async () => {
    jest
      .spyOn(CloudConnectionResourceSync, "sync")
      .mockResolvedValue({ ...SYNCED, budgetReached: true });
    jest.spyOn(CloudConnectionLanes, "runInventory").mockResolvedValue({
      ran: true,
      warnings: [],
      accounts: [],
      listedInFull: [],
      synced: { ...SYNCED, hasMore: false, budgetReached: true },
    });
    jest
      .spyOn(CloudConnectionLanes, "runChanges")
      .mockResolvedValue({ ran: false, warnings: [], recorded: 0 });

    const outcome: CloudConnectionPullOutcome = await run();

    expect(outcome.status).toBe("success");
    expect(lastRecord()["nextPullAt"]).toEqual(
      new Date(NOW.getTime() + 10 * MINUTE),
    );
    expect((lastRecord()["lastPullResult"] as JSONObject)["warnings"]).toEqual([
      getResourceBudgetWarning(),
    ]);
  });

  test("the accounts are marked listed in full as the inventory says, at the read's time", async () => {
    jest.spyOn(CloudConnectionLanes, "runInventory").mockResolvedValue({
      ran: true,
      warnings: [],
      accounts: [{ accountId: "123456789012", name: "production" }],
      listedInFull: ["123456789012"],
      synced: SYNCED,
    });
    jest
      .spyOn(CloudConnectionLanes, "runChanges")
      .mockResolvedValue({ ran: true, warnings: [], recorded: 4 });
    const keep: jest.SpyInstance = jest
      .spyOn(CloudConnectionLanes, "keepAccounts")
      .mockResolvedValue(undefined);

    await run();

    expect(keep).toHaveBeenCalledWith(
      expect.objectContaining({
        accountIds: ["123456789012"],
        named: [{ accountId: "123456789012", name: "production" }],
        listedInFull: ["123456789012"],
        listedAt: NOW,
        recount: true,
      }),
    );
    expect(
      (lastRecord()["lastPullResult"] as JSONObject)["changesRecorded"],
    ).toBe(4);
  });
});

describe("a read that cannot happen", () => {
  test("a connection that is off, or gone, is skipped untouched", async () => {
    connection.isEnabled = false;
    expect((await run()).status).toBe("skipped");

    jest
      .spyOn(CloudConnectionService, "findOneById")
      .mockResolvedValue(null as never);
    expect((await run()).status).toBe("skipped");
    expect(recorded).toEqual([]);
    expect(readCalls).toEqual([]);
  });

  test("a plan without telemetry reads nothing and asks again a day later", async () => {
    jest
      .spyOn(LlmConnectionPullRunner, "isTelemetryAllowed")
      .mockResolvedValue(false);

    const outcome: CloudConnectionPullOutcome = await run();

    expect(outcome.status).toBe("skipped");
    expect(readCalls).toEqual([]);
    expect(lastRecord()).toEqual({
      lastPulledAt: NOW,
      lastError:
        "Cloud connections are not part of this project's plan, or telemetry ingestion is turned off.",
      nextPullAt: new Date(NOW.getTime() + 24 * 60 * MINUTE),
    });
  });
});

describe("a read that fails", () => {
  test("a refused credential waits an hour, records why without the secret, and keeps what the connection held", async () => {
    connection.lastPullResult = {
      status: "success",
      accounts: ["123456789012"],
      resourceCount: 40,
      resourceTypes: [{ type: "AWS::EC2::Instance", count: 40 }],
      regions: [{ region: "us-east-1", count: 40 }],
    };
    readResult = async () => {
      throw new LlmProviderError({
        message: `AWS sign-in check failed with HTTP 403: InvalidClientTokenId ${SECRET}`,
        kind: CloudConnectionFailureKind.Authentication,
        statusCode: 403,
      });
    };

    const outcome: CloudConnectionPullOutcome = await run();

    expect(outcome.status).toBe("failed");
    expect(outcome.error).not.toContain(SECRET);
    expect(lastRecord()["lastError"]).not.toContain(SECRET);
    expect(lastRecord()["nextPullAt"]).toEqual(
      new Date(NOW.getTime() + 60 * MINUTE),
    );
    expect(lastRecord()["lastPullResult"]).toEqual(
      expect.objectContaining({
        status: "failed",
        failureKind: CloudConnectionFailureKind.Authentication,
        resourceCount: 40,
        accounts: ["123456789012"],
      }),
    );
    // Where it got to is not moved on by a read that failed.
    expect(lastRecord()["pullState"]).toBeUndefined();
    expect(imported).toEqual([]);
  });

  test("any other failure waits the longer of the interval and fifteen minutes", async () => {
    readResult = async () => {
      throw new Error("socket hang up");
    };

    await run();

    expect(lastRecord()["nextPullAt"]).toEqual(
      new Date(NOW.getTime() + 15 * MINUTE),
    );

    connection.config = { readIntervalInMinutes: "60" };
    await run();

    expect(lastRecord()["nextPullAt"]).toEqual(
      new Date(NOW.getTime() + 60 * MINUTE),
    );
  });

  test("an import that fails keeps where the read got to, so it is read again", async () => {
    await CloudConnectionPullRunner.run(CONNECTION, {
      importMetrics: async () => {
        throw new Error("ClickHouse is down");
      },
      now: () => {
        return NOW;
      },
    });

    expect(lastRecord()["lastError"]).toContain("ClickHouse is down");
    expect(lastRecord()["pullState"]).toBeUndefined();
  });

  test("a failure to record is logged, never thrown", async () => {
    jest
      .spyOn(CloudConnectionService, "updateOneById")
      .mockRejectedValue(new Error("Postgres said no") as never);

    await expect(run()).resolves.toEqual(
      expect.objectContaining({ status: "success" }),
    );
  });
});

describe("when the next read comes", () => {
  test("by outcome and failure", () => {
    expect(
      CloudConnectionPullRunner.nextPullAt({
        now: NOW,
        intervalInMinutes: 5,
        outcome: "success",
      }),
    ).toEqual(new Date(NOW.getTime() + 5 * MINUTE));
    expect(
      CloudConnectionPullRunner.nextPullAt({
        now: NOW,
        intervalInMinutes: 5,
        outcome: "failed",
        failureKind: CloudConnectionFailureKind.Permission,
      }),
    ).toEqual(new Date(NOW.getTime() + 60 * MINUTE));
    expect(
      CloudConnectionPullRunner.nextPullAt({
        now: NOW,
        intervalInMinutes: 5,
        outcome: "failed",
        failureKind: CloudConnectionFailureKind.RateLimited,
      }),
    ).toEqual(new Date(NOW.getTime() + 15 * MINUTE));
  });

  test("a stored state that is not an object is an empty one", () => {
    expect(CloudConnectionPullRunner.readPullState(null)).toEqual({});
    expect(CloudConnectionPullRunner.readPullState([1])).toEqual({});
    expect(
      CloudConnectionPullRunner.readPullState({ accounts: ["a"] }),
    ).toEqual({
      accounts: ["a"],
    });
  });
});

describe("each resource's readings", () => {
  test("are written from the read's own payloads, after its metrics are imported", async () => {
    const written: Array<JSONObject> = [];
    jest
      .spyOn(CloudResourceReadingsWriter, "writeFromPayloads")
      .mockImplementation((async (data: JSONObject) => {
        order.push("readings");
        written.push(data);
        return {
          written: 1,
          unchanged: 0,
          needingAttention: 0,
          cleared: 0,
        };
      }) as never);

    const payloads: Array<JSONObject> = [
      { resourceMetrics: [{ resource: { attributes: [] } }] },
    ];
    readResult = async () => {
      return result({ payloads });
    };

    const outcome: CloudConnectionPullOutcome = await run();

    expect(outcome.status).toBe("success");
    expect(order).toEqual(["sync", "import", "readings"]);
    expect(written).toEqual([
      {
        projectId: PROJECT,
        connectionId: CONNECTION,
        payloads,
        writtenAt: NOW,
      },
    ]);
  });

  test("a read that fails writes none", async () => {
    const writeFromPayloads: jest.SpiedFunction<
      typeof CloudResourceReadingsWriter.writeFromPayloads
    > = jest.spyOn(CloudResourceReadingsWriter, "writeFromPayloads");
    readResult = async () => {
      throw new Error("throttled");
    };

    const outcome: CloudConnectionPullOutcome = await run();

    expect(outcome.status).toBe("failed");
    expect(writeFromPayloads).not.toHaveBeenCalled();
  });
});

describe("what the accounts cost, and how to spend less", () => {
  test("are read after the accounts are kept, with the read's state and bounds, their warnings the read's", async () => {
    const lanes: Array<{ lane: string; data: JSONObject }> = [];
    jest
      .spyOn(CloudConnectionLanes, "keepAccounts")
      .mockImplementation((async () => {
        order.push("accounts");
      }) as never);
    jest.spyOn(CloudConnectionLanes, "runCosts").mockImplementation((async (
      data: JSONObject,
    ) => {
      order.push("costs");
      lanes.push({ lane: "costs", data });
      return {
        ran: true,
        warnings: ["Cost Explorer is not turned on for 123456789012."],
        rowsWritten: 0,
        accountsRead: 0,
      };
    }) as never);
    jest.spyOn(CloudConnectionLanes, "runSavings").mockImplementation((async (
      data: JSONObject,
    ) => {
      order.push("savings");
      lanes.push({ lane: "savings", data });
      return { ran: true, warnings: [], recommendations: 3 };
    }) as never);
    jest
      .spyOn(CloudResourceReadingsWriter, "writeFromPayloads")
      .mockImplementation((async () => {
        order.push("readings");
        return {
          written: 0,
          unchanged: 0,
          needingAttention: 0,
          cleared: 0,
        };
      }) as never);

    const outcome: CloudConnectionPullOutcome = await run();

    expect(outcome.status).toBe("success");
    // Every payload imported first, then the accounts, then the two lanes.
    expect(order.lastIndexOf("import")).toBeLessThan(order.indexOf("accounts"));
    expect(
      order.filter((step: string): boolean => {
        return step !== "import";
      }),
    ).toEqual(["sync", "accounts", "costs", "savings", "readings"]);
    expect(
      lanes.map((entry: { lane: string }) => {
        return entry.lane;
      }),
    ).toEqual(["costs", "savings"]);
    expect(lanes[0]!.data).toMatchObject({
      projectId: PROJECT,
      connectionId: CONNECTION,
      provider: CloudProvider.AWS,
      now: NOW,
    });
    // The lane's warning is the read's: shown on the connection.
    expect(JSON.stringify(lastRecord())).toContain(
      "Cost Explorer is not turned on for 123456789012.",
    );
  });
});

describe("the namespaces the connection's streams deliver", () => {
  // A read's export: EC2 and RDS of one account and Region, and S3's daily size.
  function point(namespace: string): JSONObject {
    return {
      timeUnixNano: "1792584000000000000",
      asDouble: 1,
      attributes: [{ key: "Namespace", value: { stringValue: namespace } }],
    } as unknown as JSONObject;
  }

  const PAYLOAD: JSONObject = {
    resourceMetrics: [
      {
        resource: {
          attributes: [
            {
              key: "cloud.account.id",
              value: { stringValue: "123456789012" },
            },
            { key: "cloud.region", value: { stringValue: "us-east-1" } },
          ],
        },
        scopeMetrics: [
          {
            metrics: [
              {
                name: "amazonaws.com/AWS/EC2/CPUUtilization",
                gauge: { dataPoints: [point("AWS/EC2"), point("AWS/EC2")] },
              },
              {
                name: "amazonaws.com/AWS/RDS/CPUUtilization",
                gauge: { dataPoints: [point("AWS/RDS")] },
              },
              {
                name: "amazonaws.com/AWS/S3/BucketSizeBytes",
                gauge: { dataPoints: [point("AWS/S3")] },
              },
            ],
          },
        ],
      },
    ],
  } as unknown as JSONObject;

  function metricNames(payload: JSONObject): Array<string> {
    return (
      (
        (payload["resourceMetrics"] as Array<JSONObject>)[0]![
          "scopeMetrics"
        ] as Array<JSONObject>
      )[0]!["metrics"] as Array<JSONObject>
    ).map((metric: JSONObject): string => {
      return metric["name"] as string;
    });
  }

  test("are left out of what a read writes, while every datapoint still judges the resources' health", async () => {
    const written: Array<JSONObject> = [];
    jest
      .spyOn(CloudResourceReadingsWriter, "writeFromPayloads")
      .mockImplementation((async (data: JSONObject) => {
        written.push(data);
        return {
          written: 1,
          unchanged: 0,
          needingAttention: 0,
          cleared: 0,
        };
      }) as never);

    connection.streamKeyCreatedAt = new Date(NOW.getTime() - 60 * MINUTE);
    connection.streamSummary = {
      lastDeliveryAt: new Date(NOW.getTime() - 2 * MINUTE).toISOString(),
      metricSources: [
        {
          accountId: "123456789012",
          region: "us-east-1",
          namespaces: ["AWS/EC2", "AWS/S3"],
          lastAt: new Date(NOW.getTime() - 2 * MINUTE).toISOString(),
        },
      ],
      logSources: [],
    };
    readResult = async () => {
      return result({ payloads: [PAYLOAD], pointsWritten: 4 });
    };

    const outcome: CloudConnectionPullOutcome = await run();

    expect(outcome.status).toBe("success");
    expect(imported).toHaveLength(1);
    // EC2's two datapoints are the stream's; RDS is read; S3's daily size never streams.
    expect(metricNames(imported[0]!.payload)).toEqual([
      "amazonaws.com/AWS/RDS/CPUUtilization",
      "amazonaws.com/AWS/S3/BucketSizeBytes",
    ]);
    expect(
      (lastRecord()["lastPullResult"] as JSONObject)["pointsWritten"],
    ).toBe(2);
    // The readings come from all of it.
    expect((written[0]!["payloads"] as Array<JSONObject>)[0]).toBe(PAYLOAD);
  });

  test("once streaming is stopped, the read writes everything again at once, whatever the streams delivered a minute ago", async () => {
    // Stop streaming cleared the key; the stacks still deliver, and are refused.
    expect(connection.streamKeyCreatedAt).toBeUndefined();
    connection.streamSummary = {
      lastDeliveryAt: new Date(NOW.getTime() - MINUTE).toISOString(),
      metricSources: [
        {
          accountId: "123456789012",
          region: "us-east-1",
          namespaces: ["AWS/EC2", "AWS/RDS"],
          lastAt: new Date(NOW.getTime() - MINUTE).toISOString(),
        },
      ],
      logSources: [],
    };
    readResult = async () => {
      return result({ payloads: [PAYLOAD], pointsWritten: 4 });
    };

    await run();

    expect(imported).toHaveLength(1);
    expect(imported[0]!.payload).toBe(PAYLOAD);
    expect(
      (lastRecord()["lastPullResult"] as JSONObject)["pointsWritten"],
    ).toBe(4);
  });

  test("a stream quiet for fifteen minutes leaves the read to write everything again", async () => {
    connection.streamKeyCreatedAt = new Date(NOW.getTime() - 60 * MINUTE);
    connection.streamSummary = {
      metricSources: [
        {
          accountId: "123456789012",
          region: "us-east-1",
          namespaces: ["AWS/EC2", "AWS/RDS"],
          lastAt: new Date(NOW.getTime() - 16 * MINUTE).toISOString(),
        },
      ],
      logSources: [],
    };
    readResult = async () => {
      return result({ payloads: [PAYLOAD] });
    };

    await run();

    expect(imported).toHaveLength(1);
    expect(imported[0]!.payload).toBe(PAYLOAD);
  });

  /*
   * #9564: what each stack carries decides what the read reads and writes.
   * The connector is handed it, and a key metric added since streams began
   * is the stream's only from a stack of template 2.
   */
  test("hands the connector what each stack carries, and leaves to a stack of template 2 the key metrics added since streams began", async () => {
    const credits: JSONObject = {
      resourceMetrics: [
        {
          resource: (
            (PAYLOAD["resourceMetrics"] as Array<JSONObject>)[0] as JSONObject
          )["resource"],
          scopeMetrics: [
            {
              metrics: [
                {
                  name: "amazonaws.com/AWS/EC2/CPUCreditBalance",
                  gauge: { dataPoints: [point("AWS/EC2")] },
                },
              ],
            },
          ],
        },
      ],
    } as unknown as JSONObject;

    for (const [stack, written] of [
      [{}, 1],
      [{ templateVersion: 1 }, 1],
      [{ templateVersion: 2, everyMetric: false }, 0],
      [{ templateVersion: 1, everyMetric: true }, 0],
    ] as Array<[JSONObject, number]>) {
      imported.length = 0;
      readCalls.length = 0;
      connection.streamKeyCreatedAt = new Date(NOW.getTime() - 60 * MINUTE);
      connection.streamSummary = {
        metricSources: [
          {
            accountId: "123456789012",
            region: "us-east-1",
            namespaces: ["AWS/EC2"],
            lastAt: new Date(NOW.getTime() - MINUTE).toISOString(),
            ...stack,
          },
        ],
        logSources: [],
      };
      readResult = async () => {
        return result({ payloads: [credits], pointsWritten: 1 });
      };

      await run();

      const coverage: AwsStreamCoverage = readCalls[0]!.awsStreamCoverage!;

      expect(Array.from(coverage.keys())).toEqual(["123456789012|us-east-1"]);
      expect(coverage.get("123456789012|us-east-1")!.stack).toEqual({
        templateVersion: (stack["templateVersion"] as number) || 1,
        everyMetric: stack["everyMetric"] === true,
      });
      expect(imported).toHaveLength(written);
    }
  });

  test("hands the connector nothing streamed while the connection has no stream key", async () => {
    connection.streamSummary = {
      metricSources: [
        {
          accountId: "123456789012",
          region: "us-east-1",
          namespaces: ["AWS/EC2"],
          lastAt: new Date(NOW.getTime() - MINUTE).toISOString(),
          templateVersion: 2,
          everyMetric: false,
        },
      ],
      logSources: [],
    };
    readResult = async () => {
      return result({ payloads: [PAYLOAD] });
    };

    await run();

    expect(readCalls[0]!.awsStreamCoverage!.size).toBe(0);
  });

  test("another account's or Region's stream leaves this one's metrics to the read", async () => {
    connection.streamKeyCreatedAt = new Date(NOW.getTime() - 60 * MINUTE);
    connection.streamSummary = {
      metricSources: [
        {
          accountId: "999999999999",
          region: "us-east-1",
          namespaces: ["AWS/EC2"],
          lastAt: new Date(NOW.getTime() - MINUTE).toISOString(),
        },
        {
          accountId: "123456789012",
          region: "eu-west-1",
          namespaces: ["AWS/EC2"],
          lastAt: new Date(NOW.getTime() - MINUTE).toISOString(),
        },
      ],
      logSources: [],
    };
    readResult = async () => {
      return result({ payloads: [PAYLOAD] });
    };

    await run();

    expect(metricNames(imported[0]!.payload)).toEqual([
      "amazonaws.com/AWS/EC2/CPUUtilization",
      "amazonaws.com/AWS/RDS/CPUUtilization",
      "amazonaws.com/AWS/S3/BucketSizeBytes",
    ]);
  });
});

describe("the queues and topics a collector reads", () => {
  const SERVICE_BUS: string =
    "/subscriptions/d0cfe6b2-9ac0-4464-9919-dccaee2e48c0/resourceGroups/rg/providers/Microsoft.ServiceBus/namespaces/sb-orders";

  // A queue's datapoint of an Azure read split by EntityName.
  function queuePoint(entity: string): JSONObject {
    return {
      timeUnixNano: "1792584000000000000",
      asDouble: 3,
      attributes: [
        {
          key: "azuremonitor.resource_id",
          value: { stringValue: SERVICE_BUS },
        },
        { key: "name", value: { stringValue: "sb-orders" } },
        {
          key: "type",
          value: { stringValue: "Microsoft.ServiceBus/namespaces" },
        },
        { key: "metadata_entityname", value: { stringValue: entity } },
      ],
    } as unknown as JSONObject;
  }

  const PAYLOAD: JSONObject = {
    resourceMetrics: [
      {
        resource: {
          attributes: [
            {
              key: "azuremonitor.subscription_id",
              value: { stringValue: "d0cfe6b2-9ac0-4464-9919-dccaee2e48c0" },
            },
          ],
        },
        scopeMetrics: [
          {
            metrics: [
              {
                name: "azure_incomingmessages_total",
                gauge: {
                  dataPoints: [queuePoint("orders"), queuePoint("invoices")],
                },
              },
              {
                name: "azure_activemessages_average",
                gauge: {
                  dataPoints: [queuePoint("orders"), queuePoint("invoices")],
                },
              },
            ],
          },
        ],
      },
    ],
  } as unknown as JSONObject;

  const ORDERS_INCOMING: string = getMessagingQueueSeriesKey({
    metricName: "azure_incomingmessages_total",
    type: "Microsoft.ServiceBus/namespaces",
    namespace: "sb-orders",
    entity: "orders",
  });

  // Each imported datapoint as metric|queue.
  function importedSeries(): Array<string> {
    const found: Array<string> = [];

    for (const entry of imported) {
      for (const rm of entry.payload["resourceMetrics"] as Array<JSONObject>) {
        for (const sm of rm["scopeMetrics"] as Array<JSONObject>) {
          for (const metric of sm["metrics"] as Array<JSONObject>) {
            for (const point of (metric["gauge"] as JSONObject)[
              "dataPoints"
            ] as Array<JSONObject>) {
              const entity: JSONObject | undefined = (
                point["attributes"] as Array<JSONObject>
              ).find((attribute: JSONObject): boolean => {
                return attribute["key"] === "metadata_entityname";
              });

              found.push(
                `${metric["name"] as string}|${
                  (entity?.["value"] as JSONObject)["stringValue"] as string
                }`,
              );
            }
          }
        }
      }
    }

    return found;
  }

  let readingsWritten: Array<JSONObject>;

  beforeEach(() => {
    readingsWritten = [];
    jest
      .spyOn(CloudResourceReadingsWriter, "writeFromPayloads")
      .mockImplementation((async (data: JSONObject) => {
        readingsWritten.push(data);
        return {
          written: 1,
          unchanged: 0,
          needingAttention: 0,
          cleared: 0,
        };
      }) as never);
    readResult = async () => {
      return result({ payloads: [PAYLOAD], pointsWritten: 4 });
    };
  });

  test("are left out of what a read writes, per queue and per metric, while every datapoint still judges the namespace", async () => {
    const lookups: Array<JSONObject> = [];

    const outcome: CloudConnectionPullOutcome =
      await CloudConnectionPullRunner.run(CONNECTION, {
        importMetrics,
        now: () => {
          return NOW;
        },
        findCollectorQueues: async (
          data: JSONObject,
        ): Promise<CollectorMessagingQueues> => {
          lookups.push(data);
          return {
            series: new Set<string>([ORDERS_INCOMING]),
            wholeNamespaces: new Set<string>(),
            namespaceTotals: new Set<string>(),
          };
        },
      } as never);

    expect(outcome.status).toBe("success");
    // The collector's orders incoming messages are its own; the rest is the read's.
    expect(importedSeries()).toEqual([
      "azure_incomingmessages_total|invoices",
      "azure_activemessages_average|orders",
      "azure_activemessages_average|invoices",
    ]);
    expect(
      (lastRecord()["lastPullResult"] as JSONObject)["pointsWritten"],
    ).toBe(3);
    expect((lastRecord()["lastPullResult"] as JSONObject)["warnings"]).toEqual(
      [],
    );
    expect(lookups).toEqual([
      {
        projectId: PROJECT,
        metricNames: [
          "azure_activemessages_average",
          "azure_incomingmessages_total",
        ],
        since: new Date(NOW.getTime() - 30 * MINUTE),
        until: NOW,
      },
    ]);
    // The readings come from all of it.
    expect((readingsWritten[0]!["payloads"] as Array<JSONObject>)[0]).toBe(
      PAYLOAD,
    );
  });

  test("with no collector, the read writes every queue", async () => {
    await CloudConnectionPullRunner.run(CONNECTION, {
      importMetrics,
      now: () => {
        return NOW;
      },
      findCollectorQueues: async (): Promise<CollectorMessagingQueues> => {
        return NO_COLLECTOR_QUEUES;
      },
    });

    expect(imported).toHaveLength(1);
    expect(imported[0]!.payload).toBe(PAYLOAD);
    expect(
      (lastRecord()["lastPullResult"] as JSONObject)["pointsWritten"],
    ).toBe(4);
  });

  test("a payload the collector reads all of is not imported at all", async () => {
    await CloudConnectionPullRunner.run(CONNECTION, {
      importMetrics,
      now: () => {
        return NOW;
      },
      findCollectorQueues: async (): Promise<CollectorMessagingQueues> => {
        return {
          series: new Set<string>(),
          wholeNamespaces: new Set<string>([
            getMessagingNamespaceSeriesKey({
              metricName: "azure_incomingmessages_total",
              type: "Microsoft.ServiceBus/namespaces",
              namespace: "sb-orders",
            }),
            getMessagingNamespaceSeriesKey({
              metricName: "azure_activemessages_average",
              type: "Microsoft.ServiceBus/namespaces",
              namespace: "sb-orders",
            }),
          ]),
          namespaceTotals: new Set<string>(),
        };
      },
    });

    expect(imported).toEqual([]);
    expect(
      (lastRecord()["lastPullResult"] as JSONObject)["pointsWritten"],
    ).toBe(0);
    expect(readingsWritten).toHaveLength(1);
  });

  test("a lookup that fails writes every queue, and the read says why", async () => {
    const outcome: CloudConnectionPullOutcome =
      await CloudConnectionPullRunner.run(CONNECTION, {
        importMetrics,
        now: () => {
          return NOW;
        },
        findCollectorQueues: async (): Promise<CollectorMessagingQueues> => {
          throw new Error("Timeout exceeded");
        },
      });

    expect(outcome.status).toBe("success");
    expect(imported[0]!.payload).toBe(PAYLOAD);
    expect((lastRecord()["lastPullResult"] as JSONObject)["warnings"]).toEqual([
      COLLECTOR_QUEUES_UNKNOWN_WARNING,
    ]);
    expect(JSON.stringify(lastRecord())).not.toContain("Timeout exceeded");
  });

  test("a read that split nothing looks nothing up", async () => {
    let lookedUp: boolean = false;
    readResult = async () => {
      return result();
    };

    await CloudConnectionPullRunner.run(CONNECTION, {
      importMetrics,
      now: () => {
        return NOW;
      },
      findCollectorQueues: async (): Promise<CollectorMessagingQueues> => {
        lookedUp = true;
        return NO_COLLECTOR_QUEUES;
      },
    });

    expect(lookedUp).toBe(false);
  });

  test("without a finder of its own, the read asks the stored metrics: what no connection delivered, by metric, namespace and queue", async () => {
    const aggregate: jest.SpiedFunction<typeof MetricService.aggregateBy> = jest
      .spyOn(MetricService, "aggregateBy")
      .mockResolvedValue({
        data: [
          {
            timestamp: NOW,
            value: 12,
            name: "azure_incomingmessages_total",
            attributes: {
              type: "Microsoft.ServiceBus/Namespaces",
              name: "sb-orders",
              metadata_entityname: "orders",
              metadata_EntityName: "",
            },
          },
        ],
      });

    await run();

    expect(aggregate).toHaveBeenCalledTimes(1);
    const asked: JSONObject = aggregate.mock.calls[0]![0] as never;
    const query: JSONObject = asked["query"] as JSONObject;

    expect(query["projectId"]).toEqual(PROJECT);
    expect(query["name"]).toBeInstanceOf(Includes);
    expect((query["name"] as unknown as Includes).values).toEqual([
      "azure_activemessages_average",
      "azure_incomingmessages_total",
    ]);
    expect(query["time"]).toEqual(
      new InBetween<Date>(new Date(NOW.getTime() - 30 * MINUTE), NOW),
    );
    expect(
      (query["attributes"] as JSONObject)[
        "resource.oneuptime.cloud.connection.id"
      ],
    ).toBeInstanceOf(IsNull);
    expect(asked).toEqual(
      expect.objectContaining({
        aggregationType: AggregationType.Count,
        aggregationInterval: AggregationInterval.Total,
        groupBy: { name: true },
        groupByAttributeKeys: [
          "type",
          "name",
          "metadata_entityname",
          "metadata_EntityName",
        ],
        props: { isRoot: true },
      }),
    );
    expect(importedSeries()).toEqual([
      "azure_incomingmessages_total|invoices",
      "azure_activemessages_average|orders",
      "azure_activemessages_average|invoices",
    ]);
  });

  // Each imported datapoint as metric|queue|the resource it adds to, or none.
  function importedOn(): Array<string> {
    const found: Array<string> = [];

    for (const entry of imported) {
      for (const rm of entry.payload["resourceMetrics"] as Array<JSONObject>) {
        for (const sm of rm["scopeMetrics"] as Array<JSONObject>) {
          for (const metric of sm["metrics"] as Array<JSONObject>) {
            for (const point of (metric["gauge"] as JSONObject)[
              "dataPoints"
            ] as Array<JSONObject>) {
              const valueOf: (key: string) => string = (
                key: string,
              ): string => {
                const attribute: JSONObject | undefined = (
                  point["attributes"] as Array<JSONObject>
                ).find((candidate: JSONObject): boolean => {
                  return candidate["key"] === key;
                });

                return attribute
                  ? ((attribute["value"] as JSONObject)[
                      "stringValue"
                    ] as string)
                  : "none";
              };

              found.push(
                `${metric["name"] as string}|${valueOf(
                  "metadata_entityname",
                )}|${valueOf("azuremonitor.resource_id") === SERVICE_BUS ? "sb-orders" : valueOf("azuremonitor.resource_id")}`,
              );
            }
          }
        }
      }
    }

    return found;
  }

  test("a namespace's own total a collector sent keeps the read's queues of that metric off the namespace, each still on its queue", async () => {
    await CloudConnectionPullRunner.run(CONNECTION, {
      importMetrics,
      now: () => {
        return NOW;
      },
      findCollectorQueues: async (): Promise<CollectorMessagingQueues> => {
        return {
          series: new Set<string>(),
          wholeNamespaces: new Set<string>(),
          namespaceTotals: new Set<string>([
            getMessagingNamespaceSeriesKey({
              metricName: "azure_incomingmessages_total",
              type: "Microsoft.ServiceBus/namespaces",
              namespace: "sb-orders",
            }),
          ]),
        };
      },
    });

    expect(importedOn()).toEqual([
      "azure_incomingmessages_total|orders|none",
      "azure_incomingmessages_total|invoices|none",
      "azure_activemessages_average|orders|sb-orders",
      "azure_activemessages_average|invoices|sb-orders",
    ]);
    // Nothing is left out: every queue is written, on its queue.
    expect(
      (lastRecord()["lastPullResult"] as JSONObject)["pointsWritten"],
    ).toBe(4);
    // The readings come from all of it, as read.
    expect((readingsWritten[0]!["payloads"] as Array<JSONObject>)[0]).toBe(
      PAYLOAD,
    );
  });

  test("the stored metrics' total of a namespace, split by no queue, is a collector's total of it", async () => {
    jest.spyOn(MetricService, "aggregateBy").mockResolvedValue({
      data: [
        {
          timestamp: NOW,
          value: 30,
          name: "azure_activemessages_average",
          attributes: {
            type: "Microsoft.ServiceBus/namespaces",
            name: "sb-orders",
            metadata_entityname: "",
            metadata_EntityName: "",
          },
        },
      ],
    });

    await run();

    expect(importedOn()).toEqual([
      "azure_incomingmessages_total|orders|sb-orders",
      "azure_incomingmessages_total|invoices|sb-orders",
      "azure_activemessages_average|orders|none",
      "azure_activemessages_average|invoices|none",
    ]);
  });
});

describe("an Azure read while its event hubs deliver", () => {
  const SUBSCRIPTION: string = "d0cfe6b2-9ac0-4464-9919-dccaee2e48c0";
  const VM: string = `/subscriptions/${SUBSCRIPTION}/resourceGroups/rg/providers/Microsoft.Compute/virtualMachines/web-01`;
  const SERVICE_BUS: string = `/subscriptions/${SUBSCRIPTION}/resourceGroups/rg/providers/Microsoft.ServiceBus/namespaces/sb-orders`;

  function azurePoint(data: {
    resourceId: string;
    name: string;
    type: string;
    entity?: string;
  }): JSONObject {
    return {
      timeUnixNano: "1792584000000000000",
      asDouble: 3,
      attributes: [
        {
          key: "azuremonitor.resource_id",
          value: { stringValue: data.resourceId },
        },
        { key: "name", value: { stringValue: data.name } },
        { key: "type", value: { stringValue: data.type } },
        { key: "location", value: { stringValue: "westeurope" } },
        { key: "timegrain", value: { stringValue: "PT1M" } },
        ...(data.entity
          ? [
              {
                key: "metadata_entityname",
                value: { stringValue: data.entity },
              },
            ]
          : []),
      ],
    } as unknown as JSONObject;
  }

  function vmPoint(): JSONObject {
    return azurePoint({
      resourceId: VM,
      name: "web-01",
      type: "Microsoft.Compute/virtualMachines",
    });
  }

  function queuePoint(entity: string): JSONObject {
    return azurePoint({
      resourceId: SERVICE_BUS,
      name: "sb-orders",
      type: "Microsoft.ServiceBus/namespaces",
      entity,
    });
  }

  const PAYLOAD: JSONObject = {
    resourceMetrics: [
      {
        resource: {
          attributes: [
            {
              key: "azuremonitor.subscription_id",
              value: { stringValue: SUBSCRIPTION },
            },
          ],
        },
        scopeMetrics: [
          {
            metrics: [
              {
                name: "azure_percentage_cpu_average",
                gauge: { dataPoints: [vmPoint()] },
              },
              {
                name: "azure_network_in_total_total",
                gauge: { dataPoints: [vmPoint()] },
              },
              {
                name: "azure_incomingmessages_total",
                gauge: {
                  dataPoints: [queuePoint("orders"), queuePoint("invoices")],
                },
              },
              {
                name: "azure_activemessages_average",
                gauge: { dataPoints: [queuePoint("orders")] },
              },
            ],
          },
        ],
      },
    ],
  } as unknown as JSONObject;

  // Each imported datapoint as metric|resource|queue.
  function importedPoints(): Array<string> {
    const found: Array<string> = [];

    for (const entry of imported) {
      for (const rm of entry.payload["resourceMetrics"] as Array<JSONObject>) {
        for (const sm of rm["scopeMetrics"] as Array<JSONObject>) {
          for (const metric of sm["metrics"] as Array<JSONObject>) {
            for (const point of (metric["gauge"] as JSONObject)[
              "dataPoints"
            ] as Array<JSONObject>) {
              const valueOf: (key: string) => string = (
                key: string,
              ): string => {
                const attribute: JSONObject | undefined = (
                  point["attributes"] as Array<JSONObject>
                ).find((candidate: JSONObject): boolean => {
                  return candidate["key"] === key;
                });

                return attribute
                  ? ((attribute["value"] as JSONObject)[
                      "stringValue"
                    ] as string)
                  : "";
              };

              found.push(
                `${metric["name"] as string}|${valueOf(
                  "azuremonitor.resource_id",
                )
                  .split("/")
                  .slice(-1)[0]!}|${valueOf("metadata_entityname")}`,
              );
            }
          }
        }
      }
    }

    return found;
  }

  beforeEach(() => {
    jest
      .spyOn(CloudResourceReadingsWriter, "writeFromPayloads")
      .mockResolvedValue({
        written: 1,
        unchanged: 0,
        needingAttention: 0,
        cleared: 0,
      });
    connection.streamKeyCreatedAt = new Date(NOW.getTime() - 60 * MINUTE);
    connection.streamSummary = {
      lastDeliveryAt: new Date(NOW.getTime() - 2 * MINUTE).toISOString(),
      metricSources: [
        {
          accountId: SUBSCRIPTION,
          region: "westeurope",
          namespaces: [
            "Microsoft.Compute/virtualMachines",
            "Microsoft.ServiceBus/namespaces",
          ],
          lastAt: new Date(NOW.getTime() - 2 * MINUTE).toISOString(),
        },
      ],
      logSources: [],
    };
    readResult = async () => {
      return result({ payloads: [PAYLOAD], pointsWritten: 5 });
    };
  });

  test("leaves the stream only what a diagnostic setting exports, and every queue's series to itself, on its namespace", async () => {
    await CloudConnectionPullRunner.run(CONNECTION, {
      importMetrics,
      now: () => {
        return NOW;
      },
      findCollectorQueues: async (): Promise<CollectorMessagingQueues> => {
        return NO_COLLECTOR_QUEUES;
      },
    });

    expect(importedPoints()).toEqual([
      // A diagnostic setting cannot export it: still the read's.
      "azure_network_in_total_total|web-01|",
      // A namespace the read splits by queue: never the stream's.
      "azure_incomingmessages_total|sb-orders|orders",
      "azure_incomingmessages_total|sb-orders|invoices",
      "azure_activemessages_average|sb-orders|orders",
    ]);
    // Only the virtual machine's CPU is the stream's.
    expect(
      (lastRecord()["lastPullResult"] as JSONObject)["pointsWritten"],
    ).toBe(4);
  });

  test("a queue a collector reads is still the collector's on a streamed namespace", async () => {
    await CloudConnectionPullRunner.run(CONNECTION, {
      importMetrics,
      now: () => {
        return NOW;
      },
      findCollectorQueues: async (): Promise<CollectorMessagingQueues> => {
        return {
          series: new Set<string>([
            getMessagingQueueSeriesKey({
              metricName: "azure_incomingmessages_total",
              type: "Microsoft.ServiceBus/namespaces",
              namespace: "sb-orders",
              entity: "orders",
            }),
          ]),
          wholeNamespaces: new Set<string>(),
          namespaceTotals: new Set<string>(),
        };
      },
    });

    expect(importedPoints()).toEqual([
      "azure_network_in_total_total|web-01|",
      "azure_incomingmessages_total|sb-orders|invoices",
      "azure_activemessages_average|sb-orders|orders",
    ]);
    expect(
      (lastRecord()["lastPullResult"] as JSONObject)["pointsWritten"],
    ).toBe(3);
  });
});

/*
 * #9690: a streaming AWS account's resources are judged from its streams.
 * Before it reads, a read asks what the streams said of the resources'
 * readings (CloudStreamReadings): the accounts and Regions whose readings
 * are fresh are handed to the connector, which then reads nothing their
 * stack carries, and the readings are written beside the read's own.
 */
describe("a streaming account's readings, from its streams", () => {
  const STREAMED: Map<string, CollectedCloudReadings> = new Map([
    [
      "aws:streamed",
      {
        provider: "aws",
        resourceType: "AWS::EC2::Instance",
        readings: {
          "aws/ec2/statuscheckfailed": {
            value: 1,
            time: "2026-10-21T11:55:00.000Z",
          },
        },
      },
    ],
  ]);

  function streams(): void {
    connection.streamKeyCreatedAt = new Date(NOW.getTime() - 60 * MINUTE);
    connection.streamSummary = {
      metricSources: [
        {
          accountId: "123456789012",
          region: "us-east-1",
          namespaces: ["AWS/EC2"],
          lastAt: new Date(NOW.getTime() - MINUTE).toISOString(),
          templateVersion: 2,
          everyMetric: false,
        },
      ],
      logSources: [],
    };
  }

  test("are asked of a connection that streams: its fresh sources handed to the connector, its readings written with the read's", async () => {
    streams();
    const loads: Array<{ connectionId: string; now: Date }> = [];
    jest
      .spyOn(CloudStreamReadings, "load")
      .mockImplementation(async (data: { connectionId: string; now: Date }) => {
        loads.push(data);
        return {
          readings: STREAMED,
          freshSources: new Set<string>(["123456789012|us-east-1"]),
        };
      });
    const written: Array<JSONObject> = [];
    jest
      .spyOn(CloudResourceReadingsWriter, "writeFromPayloads")
      .mockImplementation((async (data: JSONObject) => {
        written.push(data);
        return {
          written: 1,
          unchanged: 0,
          needingAttention: 0,
          cleared: 0,
        };
      }) as never);

    await run();

    expect(loads).toEqual([{ connectionId: CONNECTION.toString(), now: NOW }]);
    expect(Array.from(readCalls[0]!.awsStreamedReadingSources || [])).toEqual([
      "123456789012|us-east-1",
    ]);
    expect(written).toHaveLength(1);
    expect(written[0]!["streamedReadings"]).toBe(STREAMED);
  });

  test("are not asked of a connection that does not stream: it reads as it always has", async () => {
    const load: jest.SpiedFunction<typeof CloudStreamReadings.load> =
      jest.spyOn(CloudStreamReadings, "load");
    const written: Array<JSONObject> = [];
    jest
      .spyOn(CloudResourceReadingsWriter, "writeFromPayloads")
      .mockImplementation((async (data: JSONObject) => {
        written.push(data);
        return {
          written: 1,
          unchanged: 0,
          needingAttention: 0,
          cleared: 0,
        };
      }) as never);

    await run();

    expect(load).not.toHaveBeenCalled();
    expect(readCalls[0]!.awsStreamedReadingSources).toBeUndefined();
    expect(written[0]!["streamedReadings"]).toBeUndefined();
  });

  test("are not asked of another cloud's connection, whatever its streams deliver", async () => {
    streams();
    connection.provider = CloudProvider.Azure;
    const load: jest.SpiedFunction<typeof CloudStreamReadings.load> =
      jest.spyOn(CloudStreamReadings, "load");
    jest
      .spyOn(CloudResourceReadingsWriter, "writeFromPayloads")
      .mockResolvedValue({
        written: 1,
        unchanged: 0,
        needingAttention: 0,
        cleared: 0,
      });

    await run();

    expect(load).not.toHaveBeenCalled();
    expect(readCalls[0]!.awsStreamedReadingSources).toBeUndefined();
  });

  test("a stream whose readings could not be had leaves every reading to the read", async () => {
    streams();
    jest.spyOn(CloudStreamReadings, "load").mockResolvedValue({
      readings: new Map(),
      freshSources: new Set<string>(),
    });
    const written: Array<JSONObject> = [];
    jest
      .spyOn(CloudResourceReadingsWriter, "writeFromPayloads")
      .mockImplementation((async (data: JSONObject) => {
        written.push(data);
        return {
          written: 1,
          unchanged: 0,
          needingAttention: 0,
          cleared: 0,
        };
      }) as never);

    await run();

    // Told none is fresh: the connector reads health from CloudWatch, and says so.
    expect(readCalls[0]!.awsStreamedReadingSources?.size).toBe(0);
    expect(written[0]!["streamedReadings"]).toBeUndefined();
  });
});

/*
 * #10407: an App Service app keeps the site it is tied to. An Azure read
 * lists, creates and archives sites - a site deleted from its subscription,
 * or moved, which gives it a new id - so once it has kept them, the
 * project's App Service apps are tied to their sites again. Since #6794 a
 * Google Cloud read does the same for Cloud Run and App Engine services and
 * an AWS read for App Runner and ECS services: every cloud's read links.
 * Never at the cost of the read.
 */
describe("a read ties the project's apps to the cloud resources they run as", () => {
  async function runLinking(
    link: (data: { projectId: ObjectID }) => Promise<unknown>,
  ): Promise<CloudConnectionPullOutcome> {
    jest
      .spyOn(CloudResourceReadingsWriter, "writeFromPayloads")
      .mockImplementation((async () => {
        order.push("readings");
        return {
          written: 0,
          unchanged: 0,
          needingAttention: 0,
          cleared: 0,
        };
      }) as never);

    return await CloudConnectionPullRunner.run(CONNECTION, {
      importMetrics,
      now: () => {
        return NOW;
      },
      linkAppPlatformResources: link,
    });
  }

  test("once, for the connection's project, after the sites are kept and read", async () => {
    connection.provider = CloudProvider.Azure;
    const asked: Array<string> = [];

    const outcome: CloudConnectionPullOutcome = await runLinking(
      async (data: { projectId: ObjectID }) => {
        order.push("link");
        asked.push(data.projectId.toString());
        return 1;
      },
    );

    expect(outcome.status).toBe("success");
    expect(asked).toEqual([PROJECT.toString()]);
    // After the sync that keeps the sites, and the readings of them.
    expect(order.indexOf("link")).toBeGreaterThan(order.indexOf("sync"));
    expect(order.indexOf("link")).toBeGreaterThan(order.indexOf("readings"));
  });

  test("on every other cloud's read too: an AWS read lists App Runner and ECS services, a Google Cloud one Cloud Run and App Engine services (#6794)", async () => {
    for (const provider of [CloudProvider.AWS, CloudProvider.GCP]) {
      connection.provider = provider;
      const asked: Array<string> = [];

      await runLinking(async (data: { projectId: ObjectID }) => {
        asked.push(data.projectId.toString());
        return 0;
      });

      expect({ provider, asked }).toEqual({
        provider,
        asked: [PROJECT.toString()],
      });
    }
  });

  test("a link that fails is logged, and the read still succeeds and is recorded", async () => {
    connection.provider = CloudProvider.Azure;
    const logged: jest.SpyInstance = jest
      .spyOn(logger, "error")
      .mockImplementation((() => {}) as never);

    const outcome: CloudConnectionPullOutcome = await runLinking(async () => {
      throw new Error("Postgres is away");
    });

    expect(outcome.status).toBe("success");
    expect(lastRecord()).toEqual(
      expect.objectContaining({ lastSuccessfulPullAt: NOW, lastError: null }),
    );
    expect(
      logged.mock.calls.some((call: Array<unknown>): boolean => {
        return String(call[0]).includes("Postgres is away");
      }),
    ).toBe(true);
  });
});
