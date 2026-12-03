import { mockRouter } from "Common/Tests/Server/API/Helpers";
import StorageArrayConnectionService from "Common/Server/Services/StorageArrayConnectionService";
import { JSONArray, JSONObject } from "Common/Types/JSON";
import ProductType from "Common/Types/MeteredPlan/ProductType";
import ObjectID from "Common/Types/ObjectID";
import { StorageArrayCollectionReport } from "Common/Types/StorageArray/Collection/StorageArrayProbeCollection";
import POWERMAX_PROBE_COLLECTOR from "Common/Types/StorageArray/Platforms/Dell/PowerMax/PowerMaxProbeCollector";
import { POWERMAX_SYMMETRIX_ID_ATTRIBUTE } from "Common/Types/StorageArray/Platforms/Dell/PowerMax/PowerMaxSeries";
import TelemetryQueueService from "../../FeatureSet/Telemetry/Services/Queue/TelemetryQueueService";
import { expectQueuedAsPlainJson } from "./Helpers/QueuedPlainJson";
import { beforeEach, describe, expect, jest, test } from "@jest/globals";

jest.mock("Common/Server/Utils/Express", () => {
  return {
    __esModule: true,
    default: {
      getRouter: () => {
        return mockRouter;
      },
    },
  };
});

jest.mock("Common/Server/Utils/Response", () => {
  return {
    __esModule: true,
    default: {
      sendErrorResponse: jest.fn(),
      sendJsonObjectResponse: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Services/StorageArrayConnectionService", () => {
  return {
    __esModule: true,
    default: {
      getArrayNamesBySystemId: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Services/StorageArrayConnectionTestService", () => {
  return {
    __esModule: true,
    default: {},
  };
});

jest.mock(
  "../../FeatureSet/Telemetry/Services/Queue/TelemetryQueueService",
  () => {
    return {
      __esModule: true,
      default: {
        addMetricIngestJob: jest.fn(),
      },
    };
  },
);

jest.mock("../../FeatureSet/Telemetry/Middleware/ProbeAuthorization", () => {
  return {
    __esModule: true,
    default: {
      isAuthorizedServiceMiddleware: jest.fn(),
      isAuthorizedFromHeadersMiddleware: jest.fn(),
      isAuthorizedFromReportOpening: jest.fn(),
    },
  };
});

/*
 * A storage array collection's metrics go to the ingest as OTLP JSON the
 * server built from the probe's report (#12283): the job says so, and the
 * queue stores it with a plain JSON.stringify, the bytes the binary
 * replacer stored.
 */
import { queueStorageArrayCollectionMetrics } from "../../FeatureSet/Telemetry/API/ProbeIngest/StorageArrayCollection";

const PROJECT_ID: ObjectID = new ObjectID(
  "5a000000-0000-4000-8000-000000000005",
);

const queue: { addMetricIngestJob: jest.Mock } =
  TelemetryQueueService as unknown as { addMetricIngestJob: jest.Mock };
const connections: { getArrayNamesBySystemId: jest.Mock } =
  StorageArrayConnectionService as unknown as {
    getArrayNamesBySystemId: jest.Mock;
  };

function attribute(key: string, value: string): JSONObject {
  return { key, value: { stringValue: value } };
}

// One array's resource, as a probe reports a PowerMax collection.
function arrayResource(symmetrixId: string): JSONObject {
  return {
    resource: {
      attributes: [
        attribute(POWERMAX_SYMMETRIX_ID_ATTRIBUTE, symmetrixId),
        // Text that reads like a Buffer's JSON stays text.
        attribute("powermax.model", '{"type":"Buffer","data":[1,2]}'),
      ],
    },
    scopeMetrics: [
      {
        scope: { name: "oneuptime-probe/storage-array", version: "1" },
        metrics: [
          {
            name: "powermax_array_info",
            gauge: {
              dataPoints: [
                {
                  asDouble: 1,
                  timeUnixNano: "1795000000000000000",
                  attributes: [attribute("ucode", "10.1.0.2")],
                },
              ],
            },
          },
          {
            name: "powermax_array_used_capacity_bytes",
            unit: "By",
            gauge: {
              dataPoints: [
                {
                  asDouble: 81604378624.5,
                  timeUnixNano: "1795000000000000000",
                  attributes: [],
                },
              ],
            },
          },
        ],
      },
    ],
  };
}

function report(resourceMetrics: JSONArray): StorageArrayCollectionReport {
  return {
    storageArrayConnectionId: "6b000000-0000-4000-8000-000000000006",
    settingsVersion: 2,
    collectedAt: "2026-12-03T12:00:00.000Z",
    status: "Succeeded",
    durationInMs: 1200,
    resourceMetrics: resourceMetrics,
  };
}

beforeEach(() => {
  jest.clearAllMocks();
  connections.getArrayNamesBySystemId.mockResolvedValue(
    new Map([["000220200269", "PowerMax DC1"]]) as never,
  );
  queue.addMetricIngestJob.mockResolvedValue(undefined as never);
});

describe("queueStorageArrayCollectionMetrics", () => {
  test("queues a collection's metrics as OTLP JSON it built, stored without the binary replacer (#12283)", async () => {
    const queued: number = await queueStorageArrayCollectionMetrics({
      projectId: PROJECT_ID,
      storageSystem: POWERMAX_PROBE_COLLECTOR.storageSystem,
      report: report([
        arrayResource("000220200269"),
        arrayResource("000297900330"),
      ]),
    });

    expect(queued).toBe(2);
    expect(queue.addMetricIngestJob).toHaveBeenCalledTimes(1);

    const job: JSONObject = queue.addMetricIngestJob.mock
      .calls[0]![0] as JSONObject;

    expect(job["projectId"]).toBe(PROJECT_ID);
    expect(job["productType"]).toBe(ProductType.Metrics);
    expect(
      ((job["body"] as JSONObject)["resourceMetrics"] as JSONArray).length,
    ).toBe(2);
    expectQueuedAsPlainJson(job);
  });

  test("queues nothing for a platform it has no collector for", async () => {
    const queued: number = await queueStorageArrayCollectionMetrics({
      projectId: PROJECT_ID,
      storageSystem: "not-a-platform",
      report: report([arrayResource("000220200269")]),
    });

    expect(queued).toBe(0);
    expect(queue.addMetricIngestJob).not.toHaveBeenCalled();
  });
});
