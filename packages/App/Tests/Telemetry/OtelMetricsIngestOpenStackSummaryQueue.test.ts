import OtelMetricsIngestService from "../../FeatureSet/Telemetry/Services/OtelMetricsIngestService";
import MetricsQueueService from "../../FeatureSet/Telemetry/Services/Queue/MetricsQueueService";
import { expectQueuedAsPlainJson } from "./Helpers/QueuedPlainJson";
import { TelemetryRequest } from "Common/Server/Middleware/TelemetryIngest";
import OpenStackResourceService from "Common/Server/Services/OpenStackResourceService";
import OpenStackSummaryMode from "Common/Server/Utils/Telemetry/OpenStackSummaryMode";
import { JSONArray, JSONObject } from "Common/Types/JSON";
import ProductType from "Common/Types/MeteredPlan/ProductType";
import ObjectID from "Common/Types/ObjectID";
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
 * The counts a cloud in summary mode keeps in place of a series per
 * instance go to the ingest as OTLP JSON the server built (#12283): the
 * job says so, and the queue stores it with a plain JSON.stringify, the
 * bytes the binary replacer stored.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "7c000000-0000-4000-8000-000000000007",
);
const CLOUD_ID: ObjectID = new ObjectID("8d000000-0000-4000-8000-000000000008");

type WriteSummarySeries = (data: {
  projectId: ObjectID;
  openStackCloudId: ObjectID;
}) => Promise<void>;

const writeOpenStackSummarySeries: WriteSummarySeries = (data: {
  projectId: ObjectID;
  openStackCloudId: ObjectID;
}): Promise<void> => {
  return (
    OtelMetricsIngestService as unknown as {
      writeOpenStackSummarySeries: WriteSummarySeries;
    }
  ).writeOpenStackSummarySeries(data);
};

let queued: SpyInstance<typeof MetricsQueueService.addMetricIngestJob>;

beforeEach(() => {
  OpenStackSummaryMode.clear();
  jest.spyOn(OpenStackSummaryMode, "readChoice").mockResolvedValue({
    isSummaryMode: true,
    keptProjectIds: new Set<string>(),
    cloudName: "Production",
  });
  jest.spyOn(OpenStackResourceService, "getInstanceCounts").mockResolvedValue({
    byStatus: [
      { regionName: "RegionOne", status: "ACTIVE", count: 1204 },
      { regionName: "RegionOne", status: "ERROR", count: 3 },
      { regionName: null, status: null, count: 1 },
    ],
    byProject: [
      {
        regionName: "RegionOne",
        openStackProjectId: "8a3f1c2e9b7d4e6f8a1b2c3d4e5f6a7b",
        count: 640,
      },
    ],
  });
  queued = jest
    .spyOn(MetricsQueueService, "addMetricIngestJob")
    .mockResolvedValue(undefined);
});

afterEach(() => {
  jest.restoreAllMocks();
  OpenStackSummaryMode.clear();
});

describe("a cloud in summary mode", () => {
  test("has its counts queued as OTLP JSON it built, stored without the binary replacer (#12283)", async () => {
    await writeOpenStackSummarySeries({
      projectId: PROJECT_ID,
      openStackCloudId: CLOUD_ID,
    });

    expect(queued).toHaveBeenCalledTimes(1);

    const job: TelemetryRequest = queued.mock.calls[0]![0];

    expect(job.projectId).toBe(PROJECT_ID);
    expect(job.productType).toBe(ProductType.Metrics);
    expect(
      ((job.body as JSONObject)["resourceMetrics"] as JSONArray).length,
    ).toBeGreaterThan(0);
    expectQueuedAsPlainJson(job);
  });

  test("queues nothing for a cloud not in summary mode", async () => {
    jest.spyOn(OpenStackSummaryMode, "readChoice").mockResolvedValue({
      isSummaryMode: false,
      keptProjectIds: new Set<string>(),
      cloudName: "Production",
    });

    await writeOpenStackSummarySeries({
      projectId: PROJECT_ID,
      openStackCloudId: CLOUD_ID,
    });

    expect(queued).not.toHaveBeenCalled();
  });
});
