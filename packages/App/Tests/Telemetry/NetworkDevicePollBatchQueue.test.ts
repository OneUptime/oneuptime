import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { Mock, SpyInstance } from "jest-mock";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import Queue, {
  QueueBulkJobInput,
  QueueName,
} from "Common/Server/Infrastructure/Queue";
import Redis from "Common/Server/Infrastructure/Redis";
import NetworkDevicePollLatestStore from "../../FeatureSet/Telemetry/Utils/NetworkDevicePollLatestStore";
import TelemetryQueueService, {
  ProbeIngestJobData,
  TelemetryIngestJobData,
} from "../../FeatureSet/Telemetry/Services/Queue/TelemetryQueueService";

jest.mock("Common/Server/Infrastructure/Queue", () => {
  return {
    __esModule: true,
    default: {
      addJob: jest.fn(),
      addJobs: jest.fn(),
    },
    QueueName: {
      Telemetry: "Telemetry",
      MonitorIngest: "MonitorIngest",
      TelemetryMonitorEvaluation: "TelemetryMonitorEvaluation",
      SessionReplay: "SessionReplay",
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

const addJobsMock: jest.Mock = Queue.addJobs as unknown as jest.Mock;

describe("NetworkDevicePollLatestStore.storeMany (#11922)", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("returns immediately for an empty array without touching Redis", async () => {
    const getClientSpy: SpyInstance<typeof Redis.getClient> = jest.spyOn(
      Redis,
      "getClient",
    );

    await NetworkDevicePollLatestStore.storeMany([]);

    expect(getClientSpy).not.toHaveBeenCalled();
  });

  test("writes all device polls in one Redis pipeline with exact keys, pollIds, payloads, and TTL", async () => {
    const evalCalls: Array<Array<unknown>> = [];
    const execMock: Mock<() => Promise<Array<[Error | null, unknown]>>> = jest
      .fn<() => Promise<Array<[Error | null, unknown]>>>()
      .mockResolvedValue([
        [null, 1],
        [null, 1],
      ]);
    const fakePipeline: {
      eval: (...args: Array<unknown>) => void;
      exec: Mock<() => Promise<Array<[Error | null, unknown]>>>;
    } = {
      eval: (...args: Array<unknown>): void => {
        evalCalls.push(args);
      },
      exec: execMock,
    };

    jest.spyOn(Redis, "isConnected").mockReturnValue(true);
    jest.spyOn(Redis, "getClient").mockReturnValue({
      pipeline: jest.fn().mockReturnValue(fakePipeline),
    } as unknown as ReturnType<typeof Redis.getClient>);

    const probeId: string = ObjectID.generate().toString();
    const deviceA: string = ObjectID.generate().toString();
    const deviceB: string = ObjectID.generate().toString();
    const receivedAt: Date = new Date("2026-12-01T10:00:00.000Z");

    const payloadA: ProbeIngestJobData = {
      jobType: "network-device-walk",
      networkDeviceWalk: { networkDeviceId: deviceA, isOnline: true },
      ingestionTimestamp: receivedAt,
    };
    const payloadB: ProbeIngestJobData = {
      jobType: "network-device-walk",
      networkDeviceWalk: { networkDeviceId: deviceB, isOnline: false },
      ingestionTimestamp: receivedAt,
    };

    await NetworkDevicePollLatestStore.storeMany([
      {
        probeId,
        networkDeviceId: deviceA,
        pollId: "poll-a",
        payload: payloadA,
      },
      {
        probeId,
        networkDeviceId: deviceB,
        pollId: "poll-b",
        payload: payloadB,
      },
    ]);

    expect(execMock).toHaveBeenCalledTimes(1);
    expect(evalCalls).toHaveLength(2);
    expect(evalCalls[0]![1]).toBe(1);
    expect(evalCalls[0]![2]).toBe(
      NetworkDevicePollLatestStore.getKey(probeId, deviceA),
    );
    expect(evalCalls[0]![3]).toBe("poll-a");
    expect(evalCalls[0]![4]).toBe(JSON.stringify(payloadA));
    expect(evalCalls[0]![5]).toBe(
      String(NetworkDevicePollLatestStore.TTL_SECONDS),
    );
    expect(evalCalls[1]![2]).toBe(
      NetworkDevicePollLatestStore.getKey(probeId, deviceB),
    );
    expect(evalCalls[1]![3]).toBe("poll-b");
  });

  test("throws when Redis is disconnected, pipeline returns null, or any pipeline command errors", async () => {
    const item: {
      probeId: string;
      networkDeviceId: string;
      pollId: string;
      payload: ProbeIngestJobData;
    } = {
      probeId: ObjectID.generate().toString(),
      networkDeviceId: ObjectID.generate().toString(),
      pollId: "poll-1",
      payload: {
        jobType: "network-device-walk",
        networkDeviceWalk: { isOnline: true },
        ingestionTimestamp: new Date(),
      },
    };

    jest.spyOn(Redis, "isConnected").mockReturnValue(false);
    jest.spyOn(Redis, "getClient").mockReturnValue(null);
    await expect(
      NetworkDevicePollLatestStore.storeMany([item]),
    ).rejects.toThrow("Redis is not connected");

    jest.spyOn(Redis, "isConnected").mockReturnValue(true);
    jest.spyOn(Redis, "getClient").mockReturnValue({
      pipeline: jest.fn().mockReturnValue({
        eval: jest.fn(),
        exec: jest.fn().mockResolvedValue(null as never),
      }),
    } as unknown as ReturnType<typeof Redis.getClient>);
    await expect(
      NetworkDevicePollLatestStore.storeMany([item]),
    ).rejects.toThrow("did not return results");

    jest.spyOn(Redis, "getClient").mockReturnValue({
      pipeline: jest.fn().mockReturnValue({
        eval: jest.fn(),
        exec: jest.fn().mockResolvedValue([
          [null, 1],
          [new Error("OOM command not allowed"), null],
        ] as never),
      }),
    } as unknown as ReturnType<typeof Redis.getClient>);
    await expect(
      NetworkDevicePollLatestStore.storeMany([item, item]),
    ).rejects.toThrow("OOM command not allowed");
  });
});

describe("TelemetryQueueService.addNetworkDeviceWalkJobBatch (#11922)", () => {
  beforeEach(() => {
    jest.clearAllMocks();
    addJobsMock.mockResolvedValue([] as never);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("returns without calling storeMany or Queue.addJobs on an empty batch", async () => {
    const storeManySpy: SpyInstance<
      typeof NetworkDevicePollLatestStore.storeMany
    > = jest
      .spyOn(NetworkDevicePollLatestStore, "storeMany")
      .mockResolvedValue(undefined);

    await TelemetryQueueService.addNetworkDeviceWalkJobBatch({
      probeId: ObjectID.generate(),
      walkRequestBodies: [],
    });

    expect(storeManySpy).not.toHaveBeenCalled();
    expect(addJobsMock).not.toHaveBeenCalled();
  });

  test("stores latest polls in one pipeline BEFORE adding deduplicated BullMQ jobs in one bulk call, stamps authenticated probeId, and coalesces duplicates within the batch (last write wins)", async () => {
    const callOrder: Array<string> = [];
    const storeManySpy: SpyInstance<
      typeof NetworkDevicePollLatestStore.storeMany
    > = jest
      .spyOn(NetworkDevicePollLatestStore, "storeMany")
      .mockImplementation(async () => {
        callOrder.push("storeMany");
      });
    addJobsMock.mockImplementation(async () => {
      callOrder.push("addJobs");
      return [];
    });

    const probeA: ObjectID = ObjectID.generate();
    const spoofedProbe: ObjectID = ObjectID.generate();
    const device1: string = ObjectID.generate().toString();
    const device2: string = ObjectID.generate().toString();
    const receivedAt: Date = new Date("2026-12-01T10:30:00.000Z");

    await TelemetryQueueService.addNetworkDeviceWalkJobBatch({
      probeId: probeA,
      walkRequestBodies: [
        {
          probeId: probeA.toString(),
          networkDeviceId: device1,
          isOnline: false,
          sequence: 1,
        },
        {
          // Spoofed probeId in walkRequestBody is overwritten with authenticated probeA.
          probeId: spoofedProbe.toString(),
          networkDeviceId: device2,
          isOnline: true,
          sequence: 2,
        },
        {
          // Newer poll for (probeA, device1) within the same batch -> must replace sequence 1.
          probeId: probeA.toString(),
          networkDeviceId: device1,
          isOnline: true,
          sequence: 3,
        },
      ],
      receivedAt,
    });

    expect(callOrder).toEqual(["storeMany", "addJobs"]);
    expect(storeManySpy).toHaveBeenCalledTimes(1);
    expect(addJobsMock).toHaveBeenCalledTimes(1);

    interface StoredPoll {
      probeId: string;
      networkDeviceId: string;
      pollId: string;
      payload: ProbeIngestJobData;
    }

    const storedItems: Array<StoredPoll> = storeManySpy.mock
      .calls[0]![0] as Array<StoredPoll>;

    // 3 inputs collapsed to 2 unique (probeA, networkDeviceId) keys.
    expect(storedItems).toHaveLength(2);
    const storedForA1: StoredPoll | undefined = storedItems.find(
      (item: StoredPoll) => {
        return (
          item.probeId === probeA.toString() && item.networkDeviceId === device1
        );
      },
    );
    expect(storedForA1?.payload.networkDeviceWalk?.["sequence"]).toBe(3);
    expect(storedForA1?.payload.ingestionTimestamp).toEqual(receivedAt);

    const storedForA2: StoredPoll | undefined = storedItems.find(
      (item: StoredPoll) => {
        return (
          item.probeId === probeA.toString() && item.networkDeviceId === device2
        );
      },
    );
    expect(storedForA2?.payload.networkDeviceWalk?.["probeId"]).toBe(
      probeA.toString(),
    );

    expect(addJobsMock.mock.calls[0]![0]).toBe(QueueName.MonitorIngest);
    const bulkJobs: Array<QueueBulkJobInput> = addJobsMock.mock
      .calls[0]![1] as Array<QueueBulkJobInput>;
    expect(bulkJobs).toHaveLength(2);

    for (const [index, job] of bulkJobs.entries()) {
      const stored: StoredPoll = storedItems[index]!;
      const jobData: TelemetryIngestJobData =
        job.data as unknown as TelemetryIngestJobData;

      expect(job.jobName).toBe("ProcessTelemetry");
      expect(jobData.probeIngest?.jobType).toBe("network-device-poll");
      expect(jobData.probeIngest?.ingestionTimestamp).toEqual(receivedAt);
      expect(jobData.probeIngest?.networkDevicePoll).toEqual({
        probeId: stored.probeId,
        networkDeviceId: stored.networkDeviceId,
        pollId: stored.pollId,
      });
      expect(job.options?.deduplication).toEqual({
        id: TelemetryQueueService.getNetworkDevicePollDeduplicationId({
          probeId: stored.probeId,
          networkDeviceId: stored.networkDeviceId,
        }),
        keepLastIfActive: true,
      });
    }
  });

  test("queues non-UUID device reports directly without coalescing alongside coalesced UUID reports", async () => {
    const storeManySpy: SpyInstance<
      typeof NetworkDevicePollLatestStore.storeMany
    > = jest
      .spyOn(NetworkDevicePollLatestStore, "storeMany")
      .mockResolvedValue(undefined);

    const probeId: ObjectID = ObjectID.generate();
    const validDeviceId: string = ObjectID.generate().toString();
    const receivedAt: Date = new Date("2026-12-01T11:00:00.000Z");

    await TelemetryQueueService.addNetworkDeviceWalkJobBatch({
      probeId,
      walkRequestBodies: [
        {
          probeId: probeId.toString(),
          networkDeviceId: validDeviceId,
          isOnline: true,
        },
        {
          probeId: probeId.toString(),
          networkDeviceId: "not-a-uuid",
          isOnline: true,
        },
      ],
      receivedAt,
    });

    expect(storeManySpy).toHaveBeenCalledTimes(1);
    expect((storeManySpy.mock.calls[0]![0] as Array<unknown>).length).toBe(1);

    const bulkJobs: Array<QueueBulkJobInput> = addJobsMock.mock
      .calls[0]![1] as Array<QueueBulkJobInput>;
    expect(bulkJobs).toHaveLength(2);

    const nonCoalesced: QueueBulkJobInput = bulkJobs[1]!;
    const jobData: TelemetryIngestJobData =
      nonCoalesced.data as unknown as TelemetryIngestJobData;
    expect(jobData.probeIngest?.jobType).toBe("network-device-walk");
    expect(
      (jobData.probeIngest?.networkDeviceWalk as JSONObject)["networkDeviceId"],
    ).toBe("not-a-uuid");
    expect(nonCoalesced.options).toBeUndefined();
  });

  test("never calls Queue.addJobs if NetworkDevicePollLatestStore.storeMany fails", async () => {
    jest
      .spyOn(NetworkDevicePollLatestStore, "storeMany")
      .mockRejectedValue(new Error("Redis unavailable"));

    const probeId: ObjectID = ObjectID.generate();

    await expect(
      TelemetryQueueService.addNetworkDeviceWalkJobBatch({
        probeId,
        walkRequestBodies: [
          {
            probeId: probeId.toString(),
            networkDeviceId: ObjectID.generate().toString(),
            isOnline: true,
          },
        ],
      }),
    ).rejects.toThrow("Redis unavailable");

    expect(addJobsMock).not.toHaveBeenCalled();
  });
});
