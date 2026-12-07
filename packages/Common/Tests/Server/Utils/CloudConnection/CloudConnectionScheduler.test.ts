import CloudConnectionScheduler, {
  CLOUD_CONNECTION_PULL_JOB,
  CLOUD_CONNECTION_PULL_JOB_TIMEOUT_MS,
} from "../../../../Server/Utils/CloudConnection/CloudConnectionScheduler";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import CloudConnection from "../../../../Models/DatabaseModels/CloudConnection";
import Queue, {
  QueueBulkJobInput,
  QueueName,
} from "../../../../Server/Infrastructure/Queue";
import CloudConnectionService from "../../../../Server/Services/CloudConnectionService";
import QueryHelper from "../../../../Server/Types/Database/QueryHelper";
import JobDeadline from "../../../../Server/Utils/JobDeadline";
import logger from "../../../../Server/Utils/Logger";
import { CloudProvider } from "../../../../Types/Cloud/CloudPlatform";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";

/*
 * When each cloud connection is read: every minute the due connections
 * (never read, or next read in the past) are claimed - their next read
 * moved one interval on, the interval the connection was saved with - and
 * queued as one job each, deduplicated per connection, with the
 * connection's id as the job's only data. As many as are due, not 100 a
 * minute (#12343): DueConnectionReads claims them a batch to a statement.
 * `jest` is the global one.
 */

const NOW: Date = new Date("2026-10-21T15:30:10Z");
const AWS: ObjectID = new ObjectID("33333333-3333-4333-8333-333333333333");
const AZURE: ObjectID = new ObjectID("44444444-4444-4444-8444-444444444444");
const GCP: ObjectID = new ObjectID("55555555-5555-4555-8555-555555555555");

function connection(
  id: ObjectID,
  provider: string,
  config?: JSONObject,
): CloudConnection {
  const value: CloudConnection = new CloudConnection();
  value.id = id;
  // A provider the catalog has no definition for is a case this file reads.
  value.provider = provider as CloudProvider;

  if (config) {
    value.config = config;
  }

  return value;
}

let findBy: jest.SpiedFunction<typeof CloudConnectionService.findBy>;
let query: jest.Mock;
let addJobs: jest.SpiedFunction<typeof Queue.addJobs>;

beforeEach(() => {
  findBy = jest
    .spyOn(CloudConnectionService, "findBy")
    .mockResolvedValue([
      connection(AWS, CloudProvider.AWS),
      connection(AZURE, CloudProvider.Azure, { readIntervalInMinutes: "30" }),
      connection(GCP, CloudProvider.GCP, { readIntervalInMinutes: "7" }),
    ]);
  // The claim statement: every connection it was handed is still due.
  query = jest.fn(async (_sql: string, parameters: Array<unknown>) => {
    return (parameters[0] as Array<string>).map((id: string) => {
      return { _id: id };
    });
  });
  jest.spyOn(CloudConnectionService, "getRepository").mockReturnValue({
    metadata: { tableName: "CloudConnection" },
    manager: { query },
  } as never);
  addJobs = jest.spyOn(Queue, "addJobs").mockResolvedValue([] as never);
  jest.spyOn(Queue, "getQueueBacklogSize").mockResolvedValue(0);
  jest.spyOn(logger, "error").mockImplementation((): void => {});
});

afterEach(() => {
  jest.restoreAllMocks();
});

function claimedFor(id: ObjectID): Date {
  const [ids, until] = query.mock.calls[0]![1] as [
    Array<string>,
    Array<string>,
  ];
  const index: number = ids.indexOf(id.toString());
  expect(index).toBeGreaterThan(-1);
  return new Date(until[index]!);
}

describe("CloudConnectionScheduler", () => {
  test("asks for enabled connections whose next read is due or was never set, those never set first", async () => {
    await CloudConnectionScheduler.enqueueDueConnections(NOW);

    const request: {
      query: JSONObject;
      limit: number;
      props: JSONObject;
      select: JSONObject;
      sort: JSONObject;
    } = findBy.mock.calls[0]![0] as never;

    expect(request.query["isEnabled"]).toBe(true);
    const operator: {
      _objectLiteralParameters: JSONObject;
      _getSql: (alias: string) => string;
    } = request.query["nextPullAt"] as never;
    const expected: { _getSql: (alias: string) => string } =
      QueryHelper.lessThanEqualToOrNull(NOW) as never;
    expect(Object.values(operator._objectLiteralParameters)).toEqual([NOW]);
    expect(operator._getSql("nextPullAt").replace(/:\w+/g, ":p")).toBe(
      expected._getSql("nextPullAt").replace(/:\w+/g, ":p"),
    );
    expect(operator._getSql("nextPullAt")).toContain("IS NULL");
    expect(request.sort).toEqual({
      nextPullAt: { direction: "ASC", nulls: "FIRST" },
      _id: "ASC",
    });
    // A batch of 500, and more batches while more are due: not 100 a minute.
    expect(request.limit).toBe(500);
    expect(request.props).toEqual({ isRoot: true });
    /*
     * The settings, for the interval - never the credentials or the pull
     * state: the job reads those itself.
     */
    expect(Object.keys(request.select).sort()).toEqual([
      "_id",
      "config",
      "nextPullAt",
      "provider",
    ]);
  });

  test("claims each one its own interval ahead, in one statement, then queues them with their ids only", async () => {
    expect(await CloudConnectionScheduler.enqueueDueConnections(NOW)).toBe(3);

    expect(query).toHaveBeenCalledTimes(1);
    expect(query.mock.calls[0]![0]).toContain(`UPDATE "CloudConnection"`);
    expect(query.mock.calls[0]![1]).toEqual([
      [AWS.toString(), AZURE.toString(), GCP.toString()],
      expect.any(Array),
      NOW.toISOString(),
    ]);

    // AWS reads every 10 minutes unless saved otherwise.
    expect(claimedFor(AWS)).toEqual(new Date(NOW.getTime() + 10 * 60 * 1000));
    // A saved interval is kept.
    expect(claimedFor(AZURE)).toEqual(new Date(NOW.getTime() + 30 * 60 * 1000));
    // An interval the form never offers is the cloud's default.
    expect(claimedFor(GCP)).toEqual(new Date(NOW.getTime() + 5 * 60 * 1000));

    expect(addJobs).toHaveBeenCalledTimes(1);
    const jobs: Array<QueueBulkJobInput> = addJobs.mock.calls[0]![1];
    expect(addJobs.mock.calls[0]![0]).toBe(QueueName.Worker);
    expect(jobs).toHaveLength(3);
    expect(jobs[0]).toEqual({
      jobId: `cloud-connection-read-${AWS.toString()}-${Math.floor(NOW.getTime() / 60000)}`,
      jobName: CLOUD_CONNECTION_PULL_JOB,
      data: { connectionId: AWS.toString() },
      options: {
        attempts: 1,
        deduplication: { id: `cloud-connection-read-${AWS.toString()}` },
      },
    });

    // Claimed before queued, so a tick running meanwhile cannot queue it again.
    expect(query.mock.invocationCallOrder[0]!).toBeLessThan(
      addJobs.mock.invocationCallOrder[0]!,
    );
  });

  test("past the 100 a minute it used to stop at, every due connection is queued", async () => {
    const many: Array<CloudConnection> = Array.from(
      { length: 250 },
      (_value: unknown, index: number): CloudConnection => {
        return connection(
          new ObjectID(
            `00000000-0000-4000-8000-${index.toString().padStart(12, "0")}`,
          ),
          CloudProvider.Azure,
        );
      },
    );
    // As the database answers: no more than the limit asked for.
    findBy.mockImplementation((async (data: { limit: number }) => {
      return many.slice(0, data.limit);
    }) as never);

    expect(await CloudConnectionScheduler.enqueueDueConnections(NOW)).toBe(250);
    expect(addJobs.mock.calls[0]![1]).toHaveLength(250);
  });

  test("a connection another tick claimed first is not queued", async () => {
    query.mockResolvedValueOnce([{ _id: AZURE.toString() }]);

    expect(await CloudConnectionScheduler.enqueueDueConnections(NOW)).toBe(1);
    expect(
      addJobs.mock.calls[0]![1].map((job: QueueBulkJobInput) => {
        return job.data["connectionId"];
      }),
    ).toEqual([AZURE.toString()]);
  });

  test("reads that cannot be queued are handed back, to be claimed again next minute", async () => {
    addJobs.mockRejectedValueOnce(new Error("redis unavailable"));

    expect(await CloudConnectionScheduler.enqueueDueConnections(NOW)).toBe(0);
    expect(query).toHaveBeenCalledTimes(2);
    expect(query.mock.calls[1]![0]).toContain(`"released" AS (`);
    expect(query.mock.calls[1]![1]![0]).toEqual([
      AWS.toString(),
      AZURE.toString(),
      GCP.toString(),
    ]);
  });

  test("a connection that cannot be claimed is not queued", async () => {
    query.mockRejectedValueOnce(new Error("database unavailable"));

    expect(await CloudConnectionScheduler.enqueueDueConnections(NOW)).toBe(0);
    expect(addJobs).not.toHaveBeenCalled();
  });

  test("a failed read of the due connections fails the sweep", async () => {
    findBy.mockRejectedValueOnce(new Error("database down"));

    await expect(
      CloudConnectionScheduler.enqueueDueConnections(NOW),
    ).rejects.toThrow("database down");
  });

  test("nothing due is nothing queued", async () => {
    findBy.mockResolvedValue([]);

    expect(await CloudConnectionScheduler.enqueueDueConnections(NOW)).toBe(0);
    expect(query).not.toHaveBeenCalled();
    expect(addJobs).not.toHaveBeenCalled();
  });

  test("a sweep whose deadline passed claims nothing", async () => {
    const deadline: JobDeadline = new JobDeadline();
    deadline.end();

    expect(
      await CloudConnectionScheduler.enqueueDueConnections(NOW, deadline),
    ).toBe(0);
    expect(findBy).not.toHaveBeenCalled();
  });

  test("Read now queues the same job the sweep does, and replaces this minute's read if it is stored still", async () => {
    const addJob: jest.SpiedFunction<typeof Queue.addJob> = jest
      .spyOn(Queue, "addJob")
      .mockResolvedValue(undefined as never);

    await CloudConnectionScheduler.enqueue(AWS, NOW);

    expect(addJob.mock.calls[0]).toEqual([
      QueueName.Worker,
      `cloud-connection-read-${AWS.toString()}-${Math.floor(NOW.getTime() / 60000)}`,
      CLOUD_CONNECTION_PULL_JOB,
      { connectionId: AWS.toString() },
      {
        attempts: 1,
        deduplication: { id: `cloud-connection-read-${AWS.toString()}` },
        replaceExisting: true,
      },
    ]);
  });

  test("the same minute gives the same job id; the next minute a new one", () => {
    expect(CloudConnectionScheduler.jobIdOf(AWS, NOW)).toBe(
      CloudConnectionScheduler.jobIdOf(
        AWS,
        new Date(NOW.getTime() + 20 * 1000),
      ),
    );
    expect(CloudConnectionScheduler.jobIdOf(AWS, NOW)).not.toBe(
      CloudConnectionScheduler.jobIdOf(
        AWS,
        new Date(NOW.getTime() + 60 * 1000),
      ),
    );
  });

  test("an unknown cloud waits 15 minutes; a read that runs long is stopped", () => {
    expect(CloudConnectionScheduler.intervalOf(connection(AWS, "oracle"))).toBe(
      15,
    );
    /*
     * Within AWS's default interval. A shorter interval waits on the
     * deduplication instead: one job per connection, waiting or running.
     */
    expect(CLOUD_CONNECTION_PULL_JOB_TIMEOUT_MS).toBeLessThan(10 * 60 * 1000);
  });
});
