import NetworkControllerScheduler, {
  NETWORK_CONTROLLER_READ_JOB,
  NETWORK_CONTROLLER_READ_JOB_TIMEOUT_MS,
} from "../../../../Server/Utils/NetworkController/NetworkControllerScheduler";
import { NETWORK_CONTROLLER_READ_MAX_DURATION_MS } from "../../../../Server/Utils/NetworkController/NetworkControllerReadRunner";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import NetworkControllerConnection from "../../../../Models/DatabaseModels/NetworkControllerConnection";
import Queue, { QueueName } from "../../../../Server/Infrastructure/Queue";
import NetworkControllerConnectionService from "../../../../Server/Services/NetworkControllerConnectionService";
import QueryHelper from "../../../../Server/Types/Database/QueryHelper";
import logger from "../../../../Server/Utils/Logger";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";

/*
 * When each Meraki connection is read: every minute the due connections
 * (never read, or next read in the past) are claimed - their next read
 * moved one interval on - and queued as one job each, deduplicated per
 * connection, so an organization is never read twice at once (which would
 * spend its API budget twice). The job carries the connection's id and
 * nothing else: never the key. As many as are due, not 100 a minute
 * (#12343).
 */

const NOW: Date = new Date("2026-10-24T12:00:10Z");
const FIRST: ObjectID = new ObjectID("33333333-3333-4333-8333-333333333333");
const SECOND: ObjectID = new ObjectID("44444444-4444-4444-8444-444444444444");

function connection(
  id: ObjectID,
  readIntervalInMinutes: unknown = 5,
): NetworkControllerConnection {
  const value: NetworkControllerConnection = new NetworkControllerConnection();
  value.id = id;
  value.config = { organizationId: "549236", readIntervalInMinutes } as never;
  return value;
}

let findBy: jest.SpiedFunction<
  typeof NetworkControllerConnectionService.findBy
>;
let query: jest.Mock;
let addJobs: jest.SpiedFunction<typeof Queue.addJobs>;

function claimedUntil(): Array<string> {
  return query.mock.calls[0]![1]![1] as Array<string>;
}

beforeEach(() => {
  findBy = jest
    .spyOn(NetworkControllerConnectionService, "findBy")
    .mockResolvedValue([connection(FIRST), connection(SECOND, 30)]);
  query = jest.fn(async (_sql: string, parameters: Array<unknown>) => {
    return (parameters[0] as Array<string>).map((id: string) => {
      return { _id: id };
    });
  });
  jest
    .spyOn(NetworkControllerConnectionService, "getRepository")
    .mockReturnValue({
      metadata: { tableName: "NetworkControllerConnection" },
      manager: { query },
    } as never);
  addJobs = jest.spyOn(Queue, "addJobs").mockResolvedValue([] as never);
  jest.spyOn(Queue, "getQueueBacklogSize").mockResolvedValue(0);
  jest.spyOn(logger, "error").mockImplementation((): void => {});
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("NetworkControllerScheduler", () => {
  test("asks for enabled connections whose next read is due or was never set, those never set first, then oldest first", async () => {
    await NetworkControllerScheduler.enqueueDueConnections(NOW);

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
    expect(request.sort).toEqual({
      nextPullAt: { direction: "ASC", nulls: "FIRST" },
      _id: "ASC",
    });
    expect(request.limit).toBe(500);
    expect(request.props).toEqual({ isRoot: true });
    // Never the secrets: the job reads those itself.
    expect(Object.keys(request.select).sort()).toEqual([
      "_id",
      "config",
      "nextPullAt",
    ]);
  });

  test("claims each one its own interval ahead, then queues it with its id only", async () => {
    expect(await NetworkControllerScheduler.enqueueDueConnections(NOW)).toBe(2);

    expect(query.mock.calls[0]![0]).toContain(
      `UPDATE "NetworkControllerConnection"`,
    );
    expect(query.mock.calls[0]![1]![0]).toEqual([
      FIRST.toString(),
      SECOND.toString(),
    ]);
    expect(claimedUntil()).toEqual([
      new Date(NOW.getTime() + 5 * 60 * 1000).toISOString(),
      new Date(NOW.getTime() + 30 * 60 * 1000).toISOString(),
    ]);

    expect(addJobs.mock.calls[0]![0]).toBe(QueueName.Worker);
    expect(addJobs.mock.calls[0]![1][0]).toEqual({
      jobId: `network-controller-read-${FIRST.toString()}-${Math.floor(NOW.getTime() / 60000)}`,
      jobName: NETWORK_CONTROLLER_READ_JOB,
      data: { connectionId: FIRST.toString() },
      options: {
        attempts: 1,
        deduplication: { id: `network-controller-read-${FIRST.toString()}` },
      },
    });

    // Claimed before queued, so a tick running meanwhile cannot queue it again.
    expect(query.mock.invocationCallOrder[0]!).toBeLessThan(
      addJobs.mock.invocationCallOrder[0]!,
    );
  });

  test("an interval that is not one of the choices reads as the default", async () => {
    findBy.mockResolvedValue([connection(FIRST, 2)]);

    await NetworkControllerScheduler.enqueueDueConnections(NOW);

    expect(claimedUntil()).toEqual([
      new Date(NOW.getTime() + 5 * 60 * 1000).toISOString(),
    ]);
  });

  test("reads that cannot be queued are handed back, to be claimed again next minute", async () => {
    addJobs.mockRejectedValueOnce(new Error("redis unavailable"));

    expect(await NetworkControllerScheduler.enqueueDueConnections(NOW)).toBe(0);
    expect(query.mock.calls[1]![0]).toContain(`"released" AS (`);
  });

  test("a connection without an id is passed over", async () => {
    findBy.mockResolvedValue([new NetworkControllerConnection()]);

    expect(await NetworkControllerScheduler.enqueueDueConnections(NOW)).toBe(0);
    expect(query).not.toHaveBeenCalled();
    expect(addJobs).not.toHaveBeenCalled();
  });

  test("Read now queues the same job the sweep does, and replaces this minute's read if it is stored still", async () => {
    const addJob: jest.SpiedFunction<typeof Queue.addJob> = jest
      .spyOn(Queue, "addJob")
      .mockResolvedValue(undefined as never);

    await NetworkControllerScheduler.enqueue(FIRST, NOW);

    expect(addJob.mock.calls[0]).toEqual([
      QueueName.Worker,
      `network-controller-read-${FIRST.toString()}-${Math.floor(NOW.getTime() / 60000)}`,
      NETWORK_CONTROLLER_READ_JOB,
      { connectionId: FIRST.toString() },
      {
        attempts: 1,
        deduplication: { id: `network-controller-read-${FIRST.toString()}` },
        replaceExisting: true,
      },
    ]);
  });

  test("the same minute gives the same job id; the next minute a new one", () => {
    expect(NetworkControllerScheduler.jobIdOf(FIRST, NOW)).toBe(
      NetworkControllerScheduler.jobIdOf(
        FIRST,
        new Date(NOW.getTime() + 20 * 1000),
      ),
    );
    expect(NetworkControllerScheduler.jobIdOf(FIRST, NOW)).not.toBe(
      NetworkControllerScheduler.jobIdOf(
        FIRST,
        new Date(NOW.getTime() + 60 * 1000),
      ),
    );
  });

  test("a job may run as long as a read, and then some", () => {
    expect(NETWORK_CONTROLLER_READ_JOB_TIMEOUT_MS).toBeGreaterThan(
      NETWORK_CONTROLLER_READ_MAX_DURATION_MS + 60 * 1000,
    );
  });
});
