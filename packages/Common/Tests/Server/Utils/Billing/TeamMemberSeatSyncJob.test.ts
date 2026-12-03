import Queue, { QueueName } from "../../../../Server/Infrastructure/Queue";
import Redis, { ClientType } from "../../../../Server/Infrastructure/Redis";
import TeamMemberSeatSyncJob, {
  TEAM_MEMBER_SEAT_SYNC_JOB,
} from "../../../../Server/Utils/Billing/TeamMemberSeatSyncJob";
import logger from "../../../../Server/Utils/Logger";
import ObjectID from "../../../../Types/ObjectID";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";

/*
 * A PROJECT'S SEAT SYNC, QUEUED (#12354).
 *
 * A membership change queues the project's seat sync on the Worker queue,
 * a little later, one job per project at a time, so a burst of changes is
 * synced with the payment provider once. Here: what the job is queued with,
 * and when it is not queued, so the seats are synced where the membership
 * changed. That BullMQ coalesces the jobs so is shown on a real Valkey
 * (TeamMemberSeatSyncValkey).
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "12354000-0000-4000-8000-000000000001",
);
const OTHER_PROJECT_ID: ObjectID = new ObjectID(
  "12354000-0000-4000-8000-000000000002",
);

let addJob: jest.SpyInstance;
let warn: jest.SpyInstance;

beforeEach(() => {
  jest.spyOn(Redis, "getClient").mockReturnValue({} as ClientType);
  jest.spyOn(Redis, "isConnected").mockReturnValue(true);
  addJob = jest.spyOn(Queue, "addJob").mockResolvedValue({} as never);
  warn = jest.spyOn(logger, "warn").mockImplementation((): void => {
    return undefined;
  });
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("TeamMemberSeatSyncJob.queue", () => {
  test("queues the project's seat sync on the Worker queue, 30 s later, one at a time per project, and one kept to run after it", async () => {
    await expect(
      TeamMemberSeatSyncJob.queue({ projectId: PROJECT_ID }),
    ).resolves.toBe(true);

    expect(addJob).toHaveBeenCalledTimes(1);

    const [queueName, jobId, jobName, data, options] = addJob.mock
      .calls[0] as Array<unknown>;

    expect(queueName).toBe(QueueName.Worker);
    expect(jobId).toEqual(
      expect.stringMatching(
        new RegExp(
          `^team-member-seat-sync-${PROJECT_ID.toString()}-[0-9a-f-]{36}$`,
        ),
      ),
    );
    expect(jobName).toBe(TEAM_MEMBER_SEAT_SYNC_JOB);
    expect(jobName).toBe("TeamMember:SyncSubscriptionSeats");
    expect(data).toEqual({ projectId: PROJECT_ID.toString() });
    expect(options).toEqual({
      skipExistenceCheck: true,
      attempts: 3,
      backoffDelayInMs: 10_000,
      removeWhenDone: true,
      deduplication: {
        id: `team-member-seat-sync-${PROJECT_ID.toString()}`,
        keepLastIfActive: true,
      },
      delayInMs: 30_000,
    });
  });

  test("each add is a job of its own, under the project's deduplication id; another project's is its own", async () => {
    await TeamMemberSeatSyncJob.queue({ projectId: PROJECT_ID });
    await TeamMemberSeatSyncJob.queue({ projectId: PROJECT_ID });
    await TeamMemberSeatSyncJob.queue({ projectId: OTHER_PROJECT_ID });

    const jobIds: Array<string> = addJob.mock.calls.map(
      (call: Array<unknown>): string => {
        return call[1] as string;
      },
    );
    const deduplicationIds: Array<string | undefined> = addJob.mock.calls.map(
      (call: Array<unknown>): string | undefined => {
        return (call[4] as { deduplication?: { id: string } } | undefined)
          ?.deduplication?.id;
      },
    );

    expect(new Set(jobIds).size).toBe(3);
    expect(deduplicationIds).toEqual([
      TeamMemberSeatSyncJob.getDeduplicationId(PROJECT_ID),
      TeamMemberSeatSyncJob.getDeduplicationId(PROJECT_ID),
      TeamMemberSeatSyncJob.getDeduplicationId(OTHER_PROJECT_ID),
    ]);
    expect(TeamMemberSeatSyncJob.getDeduplicationId(PROJECT_ID)).not.toBe(
      TeamMemberSeatSyncJob.getDeduplicationId(OTHER_PROJECT_ID),
    );
  });

  test("with Valkey not connected, queues nothing: the seats are synced now", async () => {
    jest.spyOn(Redis, "isConnected").mockReturnValue(false);

    await expect(
      TeamMemberSeatSyncJob.queue({ projectId: PROJECT_ID }),
    ).resolves.toBe(false);
    expect(addJob).not.toHaveBeenCalled();
  });

  test("with no Valkey client at all, queues nothing either", async () => {
    jest.spyOn(Redis, "getClient").mockReturnValue(null);

    await expect(
      TeamMemberSeatSyncJob.queue({ projectId: PROJECT_ID }),
    ).resolves.toBe(false);
    expect(addJob).not.toHaveBeenCalled();
  });

  /*
   * With the queues on a Valkey of their own (VALKEY_QUEUE_*), that one
   * decides: a job added while it is down would wait for it, and the
   * membership change with it.
   */
  test("with the queue Valkey separate and down, queues nothing though the cache Valkey is up: the seats are synced now", async () => {
    jest.spyOn(Redis, "isQueueValkeySeparate").mockReturnValue(true);
    jest.spyOn(Redis, "getJobDataClient").mockReturnValue({} as ClientType);
    jest.spyOn(Redis, "isJobDataConnected").mockReturnValue(false);

    await expect(
      TeamMemberSeatSyncJob.queue({ projectId: PROJECT_ID }),
    ).resolves.toBe(false);
    expect(addJob).not.toHaveBeenCalled();
  });

  test("with the queue Valkey separate and up, queues the sync though the cache Valkey is down", async () => {
    jest.spyOn(Redis, "getClient").mockReturnValue(null);
    jest.spyOn(Redis, "isConnected").mockReturnValue(false);
    jest.spyOn(Redis, "isQueueValkeySeparate").mockReturnValue(true);
    jest.spyOn(Redis, "getJobDataClient").mockReturnValue({} as ClientType);
    jest.spyOn(Redis, "isJobDataConnected").mockReturnValue(true);

    await expect(
      TeamMemberSeatSyncJob.queue({ projectId: PROJECT_ID }),
    ).resolves.toBe(true);
    expect(addJob).toHaveBeenCalledTimes(1);
  });

  test("a job that cannot be queued is warned of, never thrown: the seats are synced now", async () => {
    addJob.mockRejectedValue(new Error("Connection is closed."));

    await expect(
      TeamMemberSeatSyncJob.queue({ projectId: PROJECT_ID }),
    ).resolves.toBe(false);
    expect(warn).toHaveBeenCalledWith(
      `Could not queue the seat sync of project ${PROJECT_ID.toString()}; its seats are synced now instead.`,
      { projectId: PROJECT_ID.toString() },
    );
  });
});
