import Queue from "../../../Server/Infrastructure/Queue";
import Redis from "../../../Server/Infrastructure/Redis";
import AuditLogService from "../../../Server/Services/AuditLogService";
import DatabaseService from "../../../Server/Services/DatabaseService";
import FileService from "../../../Server/Services/FileService";
import AuditLogWriteQueue from "../../../Server/Utils/AuditLog/AuditLogWriteQueue";
import { FileOwners } from "../../../Server/Utils/File/FileOwnership";
import PublishedImages from "../../../Server/Utils/File/PublishedImages";
import AuditLog from "../../../Models/AnalyticsModels/AuditLog";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import MessageQueue from "../../../Models/DatabaseModels/MessageQueue";
import AuditLogAction from "../../../Types/AuditLog/AuditLogAction";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import PositiveNumber from "../../../Types/PositiveNumber";
import { getJestSpyOn } from "../../Spy";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { Mock, SpyInstance } from "jest-mock";

jest.mock("../../../Server/Utils/Logger");

/*
 * A BULK CHANGE QUEUES ITS AUDIT LOG ENTRIES TOGETHER (#12652).
 *
 * Since #12230 an audited change hands its entries to the AuditLogWrite
 * queue, and a job carries up to 100. But updateBy and deleteBy record their
 * rows one by one, and each record added its own job: a change of 250 rows
 * was 250 Valkey writes, then 250 jobs and 250 inserts for the workers.
 * DatabaseService now runs those records inside AuditLogWriteQueue's
 * addTogether, so the same change is 3 jobs: 100, 100 and 50.
 *
 * Pinned here through the real updateBy and deleteBy, with the repository
 * stubbed and the recorder standing in as the Enterprise Edition's does: it
 * builds each row's entry and adds it to the queue, and writes itself what
 * the queue hands back. The queue's own rules - what it holds, and what
 * happens when Valkey cannot take a job - are AuditLogWriteQueue.test.ts's.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "12652000-0000-4000-8000-000000000001",
);
const USER_ID: ObjectID = new ObjectID("12652000-0000-4000-8000-000000000002");

interface FakeRepository {
  find: Mock<(options: Record<string, unknown>) => Promise<Array<BaseModel>>>;
  save: Mock<(entity: unknown) => Promise<unknown>>;
  update: Mock<() => Promise<{ affected: number }>>;
  delete: Mock<() => Promise<{ affected: number }>>;
  manager: { query: Mock<() => Promise<unknown>> };
}

function useRepository(
  service: DatabaseService<BaseModel>,
  rows: Array<BaseModel>,
): FakeRepository {
  const repository: FakeRepository = {
    find: jest.fn(async (): Promise<Array<BaseModel>> => {
      return rows;
    }),
    save: jest.fn(async (entity: unknown): Promise<unknown> => {
      return entity;
    }),
    update: jest.fn(async (): Promise<{ affected: number }> => {
      return { affected: 1 };
    }),
    delete: jest.fn(async (): Promise<{ affected: number }> => {
      return { affected: rows.length };
    }),
    manager: {
      query: jest.fn(async (): Promise<unknown> => {
        return [];
      }),
    },
  };

  getJestSpyOn(service, "getRepository").mockReturnValue(repository as never);
  getJestSpyOn(service, "countBy").mockResolvedValue(
    new PositiveNumber(0) as never,
  );
  getJestSpyOn(service, "checkRequiredFields").mockImplementation(((
    data: unknown,
  ) => {
    return data;
  }) as never);
  getJestSpyOn(service, "onTriggerWorkflow").mockResolvedValue(
    undefined as never,
  );
  getJestSpyOn(service, "onTriggerRealtime").mockResolvedValue(
    undefined as never,
  );

  return repository;
}

function personProps(): DatabaseCommonInteractionProps {
  return { isRoot: true, tenantId: PROJECT_ID, userId: USER_ID };
}

function storedQueues(count: number): Array<MessageQueue> {
  return Array.from({ length: count }, (_: unknown, index: number) => {
    const queue: MessageQueue = new MessageQueue();
    queue._id = ObjectID.generate().toString();
    queue.projectId = PROJECT_ID;
    queue.name = `orders-${index}`;
    queue.description = "Checkout's order events";
    return queue;
  });
}

// The entry the recorder builds for a row.
function entryFor(itemId: ObjectID, action: AuditLogAction): AuditLog {
  const entry: AuditLog = new AuditLog();
  entry.projectId = PROJECT_ID;
  entry.resourceType = "MessageQueue";
  entry.resourceId = itemId;
  entry.action = action;
  entry.userId = USER_ID;
  entry.changes = [];
  entry.retentionDate = new Date("2027-01-02T00:00:00.000Z");
  return entry;
}

let addJob: SpyInstance;
let recordUpdate: SpyInstance;
let recordDelete: SpyInstance;
// Entries the queue handed back, which the recorder writes itself.
let writtenByRecorder: Array<AuditLog>;
// The rows each record was for, in the order recorded.
let recordedIds: Array<string>;

// Stands in for the Enterprise Edition's recorder: one entry per row, added to the queue.
async function record(itemId: ObjectID, action: AuditLogAction): Promise<void> {
  recordedIds.push(itemId.toString());

  writtenByRecorder.push(
    ...(await AuditLogWriteQueue.add([entryFor(itemId, action)])),
  );
}

function jobSizes(): Array<number> {
  return addJob.mock.calls.map((call: Array<unknown>): number => {
    return (call[3] as { rows: Array<JSONObject> }).rows.length;
  });
}

function queuedIds(): Array<unknown> {
  return addJob.mock.calls.flatMap((call: Array<unknown>) => {
    return (call[3] as { rows: Array<JSONObject> }).rows.map(
      (row: JSONObject): unknown => {
        return row["resourceId"];
      },
    );
  });
}

beforeEach(() => {
  writtenByRecorder = [];
  recordedIds = [];
  AuditLogWriteQueue.queuePassedOverUntil = 0;

  jest
    .spyOn(PublishedImages, "setImagesVisibility")
    .mockResolvedValue(undefined as never);
  jest
    .spyOn(FileService, "getFileOwners")
    .mockResolvedValue(new Map<string, FileOwners>() as never);

  // Valkey connected, and every job added.
  jest.spyOn(Redis, "getClient").mockReturnValue({} as never);
  jest.spyOn(Redis, "isConnected").mockReturnValue(true);
  addJob = jest
    .spyOn(Queue, "addJob")
    .mockResolvedValue({ id: "added" } as never) as unknown as SpyInstance;

  recordUpdate = jest
    .spyOn(AuditLogService, "recordUpdate")
    .mockImplementation((async (data: { itemId: ObjectID }) => {
      await record(data.itemId, AuditLogAction.Update);
    }) as never) as unknown as SpyInstance;
  recordDelete = jest
    .spyOn(AuditLogService, "recordDelete")
    .mockImplementation((async (data: { itemId: ObjectID }) => {
      await record(data.itemId, AuditLogAction.Delete);
    }) as never) as unknown as SpyInstance;
});

afterEach(() => {
  jest.restoreAllMocks();
  AuditLogWriteQueue.queuePassedOverUntil = 0;
});

describe("an update of 250 audited records", () => {
  test("queues their entries in 3 jobs of up to 100, in the order the rows were written", async () => {
    const service: DatabaseService<MessageQueue> =
      new DatabaseService<MessageQueue>(MessageQueue);
    const rows: Array<MessageQueue> = storedQueues(250);
    useRepository(service as never, rows);

    await service.updateBy({
      query: { projectId: PROJECT_ID },
      data: { description: "Every order Checkout places" } as never,
      limit: new PositiveNumber(250),
      skip: new PositiveNumber(0),
      props: personProps(),
    });

    expect(recordUpdate).toHaveBeenCalledTimes(250);
    expect(addJob).toHaveBeenCalledTimes(3);
    expect(jobSizes()).toEqual([100, 100, 50]);
    expect(queuedIds()).toEqual(recordedIds);
    expect(new Set(recordedIds).size).toBe(250);
    expect(writtenByRecorder).toEqual([]);
  });

  test("one record is one job, as before", async () => {
    const service: DatabaseService<MessageQueue> =
      new DatabaseService<MessageQueue>(MessageQueue);
    const rows: Array<MessageQueue> = storedQueues(1);
    useRepository(service as never, rows);

    await service.updateOneById({
      id: new ObjectID(rows[0]!._id!),
      data: { description: "Every order Checkout places" } as never,
      props: personProps(),
    });

    expect(addJob).toHaveBeenCalledTimes(1);
    expect(jobSizes()).toEqual([1]);
  });

  test("with Valkey not connected nothing is held: the recorder writes each entry, as before", async () => {
    jest.spyOn(Redis, "isConnected").mockReturnValue(false);
    const service: DatabaseService<MessageQueue> =
      new DatabaseService<MessageQueue>(MessageQueue);
    useRepository(service as never, storedQueues(3));

    await service.updateBy({
      query: { projectId: PROJECT_ID },
      data: { description: "Every order Checkout places" } as never,
      limit: new PositiveNumber(3),
      skip: new PositiveNumber(0),
      props: personProps(),
    });

    expect(addJob).not.toHaveBeenCalled();
    expect(writtenByRecorder).toHaveLength(3);
  });
});

describe("a delete of 250 audited records", () => {
  test("queues their entries in 3 jobs of up to 100", async () => {
    const service: DatabaseService<MessageQueue> =
      new DatabaseService<MessageQueue>(MessageQueue);
    const rows: Array<MessageQueue> = storedQueues(250);
    useRepository(service as never, rows);

    await service.deleteBy({
      query: { projectId: PROJECT_ID },
      limit: new PositiveNumber(250),
      skip: new PositiveNumber(0),
      props: personProps(),
    });

    expect(recordDelete).toHaveBeenCalledTimes(250);
    expect(addJob).toHaveBeenCalledTimes(3);
    expect(jobSizes()).toEqual([100, 100, 50]);
    expect(queuedIds()).toEqual(recordedIds);
    expect(writtenByRecorder).toEqual([]);
  });

  test("a delete whose records fail partway still queues the entries of the rows recorded before, and fails", async () => {
    const service: DatabaseService<MessageQueue> =
      new DatabaseService<MessageQueue>(MessageQueue);
    useRepository(service as never, storedQueues(250));

    recordDelete.mockImplementation((async (data: { itemId: ObjectID }) => {
      if (recordedIds.length === 150) {
        throw new Error("The 151st row could not be recorded.");
      }

      await record(data.itemId, AuditLogAction.Delete);
    }) as never);

    await expect(
      service.deleteBy({
        query: { projectId: PROJECT_ID },
        limit: new PositiveNumber(250),
        skip: new PositiveNumber(0),
        props: personProps(),
      }),
    ).rejects.toThrow("The 151st row could not be recorded.");

    expect(jobSizes()).toEqual([100, 50]);
    expect(queuedIds()).toEqual(recordedIds);
  });
});

describe("records outside a bulk change", () => {
  test("an entry recorded on its own is queued at once, in its own job", async () => {
    await record(ObjectID.generate(), AuditLogAction.Update);
    await record(ObjectID.generate(), AuditLogAction.Update);

    expect(jobSizes()).toEqual([1, 1]);
  });
});
