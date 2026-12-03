import { beforeEach, describe, expect, jest, test } from "@jest/globals";
import ObjectID from "Common/Types/ObjectID";
import { JSONObject } from "Common/Types/JSON";
import Queue from "Common/Server/Infrastructure/Queue";

/*
 * The Queue module pulls in BullMQ / bull-board at import time, and the
 * contract under test is only "what job data is enqueued" — replace it
 * wholesale, mirroring TelemetryQueueService.test.ts.
 */
jest.mock("Common/Server/Infrastructure/Queue", () => {
  return {
    __esModule: true,
    default: {
      addJob: jest.fn(),
    },
    QueueName: {
      Telemetry: "Telemetry",
    },
  };
});

jest.mock("../../FeatureSet/Telemetry/Utils/TelemetryBodyStore", () => {
  let keyCounter: number = 0;

  return {
    __esModule: true,
    default: {
      storeBody: jest.fn(async (): Promise<string> => {
        keyCounter++;
        return `telemetry:body:cost-${keyCounter}`;
      }),
      readBody: jest.fn(),
      deleteBody: jest.fn(),
    },
  };
});

import TelemetryQueueService, {
  TelemetryIngestJobData,
  TelemetryType,
} from "../../FeatureSet/Telemetry/Services/Queue/TelemetryQueueService";
import TelemetryBodyStore from "../../FeatureSet/Telemetry/Utils/TelemetryBodyStore";
import OtelPayloadDecoder from "../../FeatureSet/Telemetry/Utils/OtelPayloadDecoder";

type MockedFn = jest.Mock;

const addJobMock: MockedFn = Queue.addJob as unknown as MockedFn;

describe("TelemetryQueueService.addKubernetesCostIngestJob", () => {
  beforeEach(() => {
    jest.clearAllMocks();
    addJobMock.mockResolvedValue(undefined as never);
  });

  test("enqueues on the Telemetry queue with the kubernetes-cost type, its report staged out of the job", async () => {
    const projectId: ObjectID = ObjectID.generate();
    const costPayload: JSONObject = {
      clusterName: "prod-cluster",
      allocations: [{ windowStart: "2026-07-24T10:00:00Z" }],
    };

    await TelemetryQueueService.addKubernetesCostIngestJob({
      projectId,
      costPayload,
    });

    expect(addJobMock).toHaveBeenCalledTimes(1);

    const [queueName, jobId, jobName, jobData, options] = addJobMock.mock
      .calls[0] as [string, string, string, TelemetryIngestJobData, JSONObject];

    expect(queueName).toBe("Telemetry");
    expect(jobName).toBe("ProcessTelemetry");
    expect(jobId).toMatch(
      new RegExp(`^kubernetes-cost-${projectId.toString()}-`),
    );
    // Random job ids skip the duplicate-id existence check.
    expect(options["skipExistenceCheck"]).toBe(true);

    // Its report staged out of the job (#12279): the job carries its key.
    expect(jobData.type).toBe(TelemetryType.KubernetesCostIngestStaged);
    expect(jobData.projectId).toBe(projectId.toString());
    expect(jobData.kubernetesCostIngest).toBeDefined();
    expect(jobData.kubernetesCostIngest!.projectId).toBe(projectId.toString());
    expect(jobData.kubernetesCostIngest!.costPayload).toBeUndefined();
    expect(jobData.kubernetesCostIngest!.ingestionTimestamp).toBeInstanceOf(
      Date,
    );
    expect(jobData.bodyKey).toBe(
      await ((TelemetryBodyStore.storeBody as unknown as MockedFn).mock
        .results[0]!.value as Promise<string>),
    );
    expect(jobData.bodyFormat).toBe("json");
    expect(jobData.bodyEncoding).toBe("zstd");
    expect(jobData.stagedBodyBytes).toBe(
      Buffer.byteLength(JSON.stringify(costPayload)),
    );

    const storeBodyMock: MockedFn =
      TelemetryBodyStore.storeBody as unknown as MockedFn;
    expect(storeBodyMock).toHaveBeenCalledTimes(1);
    const stored: Buffer = storeBodyMock.mock.calls[0]![0] as Buffer;
    expect(
      JSON.parse(
        (await OtelPayloadDecoder.decompress(stored, "zstd")).toString("utf-8"),
      ),
    ).toEqual(costPayload);
  });

  test("generates unique job ids across calls", async () => {
    const projectId: ObjectID = ObjectID.generate();
    const costPayload: JSONObject = { clusterName: "c", allocations: [] };

    await TelemetryQueueService.addKubernetesCostIngestJob({
      projectId,
      costPayload,
    });
    await TelemetryQueueService.addKubernetesCostIngestJob({
      projectId,
      costPayload,
    });

    const firstId: string = addJobMock.mock.calls[0]![1] as string;
    const secondId: string = addJobMock.mock.calls[1]![1] as string;
    expect(firstId).not.toBe(secondId);
  });

  test("propagates enqueue failures, and takes back the report it staged", async () => {
    addJobMock.mockRejectedValue(new Error("redis down") as never);

    await expect(
      TelemetryQueueService.addKubernetesCostIngestJob({
        projectId: ObjectID.generate(),
        costPayload: { clusterName: "c", allocations: [] },
      }),
    ).rejects.toThrow("redis down");

    const storedKey: string = await ((
      TelemetryBodyStore.storeBody as unknown as MockedFn
    ).mock.results[0]!.value as Promise<string>);

    expect(TelemetryBodyStore.deleteBody).toHaveBeenCalledWith(storedKey);
  });

  test("a report a Valkey cannot store is refused, as one it could not queue was", async () => {
    (TelemetryBodyStore.storeBody as unknown as MockedFn).mockRejectedValueOnce(
      new Error("Redis not connected; cannot store telemetry body") as never,
    );

    await expect(
      TelemetryQueueService.addKubernetesCostIngestJob({
        projectId: ObjectID.generate(),
        costPayload: { clusterName: "c", allocations: [] },
      }),
    ).rejects.toThrow("Redis not connected");

    expect(addJobMock).not.toHaveBeenCalled();
  });
});
