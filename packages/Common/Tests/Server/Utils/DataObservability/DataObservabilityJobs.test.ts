import {
  DATA_OBSERVABILITY_COLLECT_STORE_JOB,
  DATA_OBSERVABILITY_DISCOVER_TABLE_USAGE_JOB,
  queueTableHealthCollection,
  queueTableHealthCollectionForEach,
  queueTableUsageDiscovery,
  queueTableUsageDiscoveryForEach,
} from "../../../../Server/Utils/DataObservability/DataObservabilityJobs";
import Queue, { QueueName } from "../../../../Server/Infrastructure/Queue";
import logger from "../../../../Server/Utils/Logger";
import ObjectID from "../../../../Types/ObjectID";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";

/*
 * Data Observability's work is split into queue jobs (DataObservabilityJobs):
 * one per store's collection and one per project's table usage discovery,
 * each deduplicated by what it is about. Collect Now queues one at a time;
 * a schedule queues every job it found in one call to the queue, a thousand
 * jobs to a round trip (Queue.addJobs, #12156), where it went one at a time.
 * The queue is stood in for and its calls read back.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const OTHER_PROJECT_ID: ObjectID = new ObjectID(
  "55555555-5555-4555-8555-555555555555",
);
const STORE_ID: ObjectID = new ObjectID("22222222-2222-4222-8222-222222222222");
const OTHER_STORE_ID: ObjectID = new ObjectID(
  "66666666-6666-4666-8666-666666666666",
);

const UUID_SUFFIX: RegExp =
  /-[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/;

interface QueuedJob {
  jobId: string;
  jobName: string;
  data: Record<string, string>;
  options: Record<string, unknown>;
}

let addJobSpy: jest.SpyInstance;
let addJobsSpy: jest.SpyInstance;
let errorSpy: jest.SpyInstance;

beforeEach(() => {
  addJobSpy = jest.spyOn(Queue, "addJob").mockResolvedValue(undefined as never);
  addJobsSpy = jest.spyOn(Queue, "addJobs").mockResolvedValue([] as never);
  errorSpy = jest.spyOn(logger, "error").mockImplementation(() => {
    return undefined as never;
  });
});

afterEach(() => {
  jest.restoreAllMocks();
});

// What a single add queued.
function queuedAlone(): QueuedJob {
  expect(addJobSpy).toHaveBeenCalledTimes(1);

  const call: Array<unknown> = addJobSpy.mock.calls[0]!;

  expect(call[0]).toBe(QueueName.Worker);

  return {
    jobId: call[1] as string,
    jobName: call[2] as string,
    data: call[3] as Record<string, string>,
    options: call[4] as Record<string, unknown>,
  };
}

// What one call to the queue queued together.
function queuedTogether(): Array<QueuedJob> {
  expect(addJobsSpy).toHaveBeenCalledTimes(1);
  expect(addJobsSpy.mock.calls[0]![0]).toBe(QueueName.Worker);

  return addJobsSpy.mock.calls[0]![1] as Array<QueuedJob>;
}

const CASES: Array<{
  what: string;
  jobName: string;
  key: string;
  payload: Record<string, string>;
  otherKey: string;
  queueOne: () => Promise<void>;
  queueEach: () => Promise<number>;
  queueNone: () => Promise<number>;
}> = [
  {
    what: "a store's collection",
    jobName: DATA_OBSERVABILITY_COLLECT_STORE_JOB,
    key: `data-observability-collect-${STORE_ID.toString()}`,
    payload: {
      projectId: PROJECT_ID.toString(),
      dataStoreId: STORE_ID.toString(),
    },
    otherKey: `data-observability-collect-${OTHER_STORE_ID.toString()}`,
    queueOne: () => {
      return queueTableHealthCollection({
        projectId: PROJECT_ID,
        dataStoreId: STORE_ID,
      });
    },
    queueEach: () => {
      return queueTableHealthCollectionForEach([
        { projectId: PROJECT_ID, dataStoreId: STORE_ID },
        { projectId: OTHER_PROJECT_ID, dataStoreId: OTHER_STORE_ID },
      ]);
    },
    queueNone: () => {
      return queueTableHealthCollectionForEach([]);
    },
  },
  {
    what: "a project's table usage discovery",
    jobName: DATA_OBSERVABILITY_DISCOVER_TABLE_USAGE_JOB,
    key: `data-observability-usage-${PROJECT_ID.toString()}`,
    payload: { projectId: PROJECT_ID.toString() },
    otherKey: `data-observability-usage-${OTHER_PROJECT_ID.toString()}`,
    queueOne: () => {
      return queueTableUsageDiscovery(PROJECT_ID);
    },
    queueEach: () => {
      return queueTableUsageDiscoveryForEach([PROJECT_ID, OTHER_PROJECT_ID]);
    },
    queueNone: () => {
      return queueTableUsageDiscoveryForEach([]);
    },
  },
];

type DataObservabilityCase = (typeof CASES)[number];

describe("queueing Data Observability's work", () => {
  test.each(CASES)(
    "$what alone is one Worker job of its own, deduplicated by what it is about",
    async (item: DataObservabilityCase) => {
      await item.queueOne();

      const job: QueuedJob = queuedAlone();

      expect(job.jobName).toBe(item.jobName);
      expect(job.data).toEqual(item.payload);
      expect(job.options).toEqual({
        deduplication: { id: item.key, keepLastIfActive: true },
        removeWhenDone: true,
      });
      expect(job.jobId.startsWith(`${item.key}-`)).toBe(true);
      expect(job.jobId).toMatch(UUID_SUFFIX);
    },
  );

  test.each(CASES)(
    "the schedule's: $what for each it found is one call to the queue, each job the one queued alone",
    async (item: DataObservabilityCase) => {
      expect(await item.queueEach()).toBe(2);

      const [first, second] = queuedTogether();

      expect(addJobSpy).not.toHaveBeenCalled();
      expect(first!.jobName).toBe(item.jobName);
      expect(first!.data).toEqual(item.payload);
      expect(first!.options).toEqual({
        deduplication: { id: item.key, keepLastIfActive: true },
        removeWhenDone: true,
      });
      expect(first!.jobId.startsWith(`${item.key}-`)).toBe(true);
      expect(first!.jobId).toMatch(UUID_SUFFIX);
      expect(second!.jobName).toBe(item.jobName);
      expect(second!.options).toEqual({
        deduplication: { id: item.otherKey, keepLastIfActive: true },
        removeWhenDone: true,
      });
    },
  );

  test.each(CASES)(
    "the schedule's: $what with nothing found makes no call to the queue",
    async (item: DataObservabilityCase) => {
      expect(await item.queueNone()).toBe(0);
      expect(addJobsSpy).not.toHaveBeenCalled();
    },
  );

  test.each(CASES)(
    "the schedule's: $what that the queue cannot take is logged, never thrown",
    async (item: DataObservabilityCase) => {
      addJobsSpy.mockRejectedValue(new Error("Valkey went away"));

      await expect(item.queueEach()).resolves.toBe(0);
      expect(errorSpy).toHaveBeenCalledTimes(2);
      expect(String(errorSpy.mock.calls[0]![0])).toMatch(
        /^DataObservability: could not queue the .+ of 2 (stores|projects):$/,
      );
    },
  );
});
