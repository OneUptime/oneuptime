import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { Mock } from "jest-mock";

/*
 * AUDIT LOG ENTRIES ARE STORED BY WORKERS, NOT WAITED FOR (#12230): what
 * the recorder's entries become in the queue, when they are written now
 * instead, and what a worker stores. Real BullMQ on a real Valkey - a
 * server that stops after queuing loses nothing - is
 * AuditLogWriteQueueValkey.test.ts's. That a queued row is stored as the
 * create's INSERT stores it, on a real ClickHouse, is the App's
 * AuditLogWriteQueueClickhouse.test.ts.
 */

const addJobMock: Mock<(...args: Array<unknown>) => Promise<unknown>> =
  jest.fn<(...args: Array<unknown>) => Promise<unknown>>();
const getClientMock: Mock = jest.fn();
const isConnectedMock: Mock = jest.fn();
const insertJsonRowsMock: Mock<(...args: Array<unknown>) => Promise<unknown>> =
  jest.fn<(...args: Array<unknown>) => Promise<unknown>>();
const warnMock: Mock = jest.fn();
const errorMock: Mock = jest.fn();

jest.mock("../../../../Server/Infrastructure/Redis", () => {
  return {
    __esModule: true,
    default: {
      getClient: (...args: Array<unknown>): unknown => {
        return getClientMock(...args);
      },
      isConnected: (...args: Array<unknown>): unknown => {
        return isConnectedMock(...args);
      },
    },
  };
});

jest.mock("../../../../Server/Infrastructure/Queue", () => {
  return {
    __esModule: true,
    QueueName: { AuditLogWrite: "AuditLogWrite" },
    default: {
      addJob: (...args: Array<unknown>): unknown => {
        return addJobMock(...args);
      },
    },
  };
});

jest.mock("../../../../Server/Services/AuditLogService", () => {
  return {
    __esModule: true,
    default: {
      insertJsonRows: (...args: Array<unknown>): unknown => {
        return insertJsonRowsMock(...args);
      },
    },
  };
});

jest.mock("../../../../Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: (...args: Array<unknown>): unknown => {
        return warnMock(...args);
      },
      error: (...args: Array<unknown>): unknown => {
        return errorMock(...args);
      },
    },
  };
});

import AuditLogWriteQueue, {
  AUDIT_LOG_WRITE_JOB,
} from "../../../../Server/Utils/AuditLog/AuditLogWriteQueue";
import { CREATE_ASYNC_INSERT_BUSY_TIMEOUT_MS } from "../../../../Server/Utils/AnalyticsDatabase/StatementGenerator";
import AuditLog from "../../../../Models/AnalyticsModels/AuditLog";
import AnalyticsTableColumn from "../../../../Types/AnalyticsDatabase/TableColumn";
import TableColumnType from "../../../../Types/AnalyticsDatabase/TableColumnType";
import AuditLogAction from "../../../../Types/AuditLog/AuditLogAction";
import OneUptimeDate from "../../../../Types/Date";
import BadDataException from "../../../../Types/Exception/BadDataException";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import UserType from "../../../../Types/UserType";
import { WorkflowRunAs } from "../../../../Types/Workflow/WorkflowRunAs";

const STORED_AT: Date = new Date("2026-12-03T10:15:30.250Z");
const KEPT_UNTIL: Date = new Date("2027-01-02T00:00:00.000Z");

const PROJECT: string = "12230000-0000-4000-8000-000000000001";
const MONITOR: string = "12230000-0000-4000-8000-000000000002";
const PERSON: string = "12230000-0000-4000-8000-000000000003";

const CHANGES: Array<JSONObject> = [
  { field: "name", oldValue: "Old 'name' \\ here", newValue: "New name" },
  { field: "labels", newValue: ["a", "b"] },
];

const originalInQueue: string | undefined =
  process.env["AUDIT_LOG_WRITE_IN_QUEUE"];
const originalAddWait: number = AuditLogWriteQueue.ADD_WAITED_FOR_AT_MOST_MS;

// An entry as the recorder builds one: no id and no time.
function entryAbout(resourceId: string = MONITOR): AuditLog {
  const entry: AuditLog = new AuditLog();
  entry.projectId = new ObjectID(PROJECT);
  entry.resourceType = "Monitor";
  entry.resourceId = new ObjectID(resourceId);
  entry.resourceName = "Website";
  entry.action = AuditLogAction.Update;
  entry.userId = new ObjectID(PERSON);
  entry.userName = "Jane Doe";
  entry.userEmail = "jane@example.com";
  entry.userType = UserType.User;
  entry.changes = CHANGES;
  entry.retentionDate = KEPT_UNTIL;
  return entry;
}

function entries(count: number): Array<AuditLog> {
  return Array.from({ length: count }, (): AuditLog => {
    return entryAbout(ObjectID.generate().toString());
  });
}

function rowsOf(queued: Array<AuditLog>): Array<JSONObject> {
  return queued.map((entry: AuditLog): JSONObject => {
    return AuditLogWriteQueue.toRow(entry);
  });
}

function jobRows(call: number): Array<JSONObject> {
  return (addJobMock.mock.calls[call]![3] as { rows: Array<JSONObject> }).rows;
}

// Lets the promise callbacks queued so far run.
async function settle(): Promise<void> {
  await new Promise<void>((resolve: () => void) => {
    setTimeout(resolve, 0);
  });
}

beforeEach(() => {
  jest.restoreAllMocks();
  addJobMock.mockReset();
  getClientMock.mockReset();
  isConnectedMock.mockReset();
  insertJsonRowsMock.mockReset();
  warnMock.mockReset();
  errorMock.mockReset();

  delete process.env["AUDIT_LOG_WRITE_IN_QUEUE"];
  AuditLogWriteQueue.queuePassedOverUntil = 0;
  getClientMock.mockReturnValue({});
  isConnectedMock.mockReturnValue(true);
  addJobMock.mockResolvedValue({ id: "added" });
  insertJsonRowsMock.mockResolvedValue(undefined);
  jest.spyOn(OneUptimeDate, "getCurrentDate").mockReturnValue(STORED_AT);
});

afterEach(() => {
  if (originalInQueue === undefined) {
    delete process.env["AUDIT_LOG_WRITE_IN_QUEUE"];
  } else {
    process.env["AUDIT_LOG_WRITE_IN_QUEUE"] = originalInQueue;
  }

  AuditLogWriteQueue.ADD_WAITED_FOR_AT_MOST_MS = originalAddWait;
  AuditLogWriteQueue.queuePassedOverUntil = 0;
});

describe("the row a job carries for an entry", () => {
  test("every column but createdAt, as the create's INSERT writes it: ids as text, changes as their JSON, times as ClickHouse reads them", () => {
    const entry: AuditLog = entryAbout();
    entry.id = new ObjectID("12230000-0000-4000-8000-0000000000e1");
    entry.rootResourceType = "Monitor";
    entry.rootResourceId = new ObjectID(MONITOR);
    entry.apiKeyId = new ObjectID("12230000-0000-4000-8000-0000000000a1");
    entry.apiKeyName = "terraform";
    entry.mcpOAuthGrantId = new ObjectID(
      "12230000-0000-4000-8000-0000000000a2",
    );
    entry.mcpClientName = "Claude";
    entry.workflowId = new ObjectID("12230000-0000-4000-8000-0000000000a3");
    entry.workflowName = "Nightly";
    entry.workflowRunAs = WorkflowRunAs.ProjectOwner;
    entry.workflowRunAsCustomRoleName = "Releasers";
    entry.workflowRunAsGiverUserId = new ObjectID(PERSON);
    entry.workflowRunAsGiverApiKeyId = new ObjectID(
      "12230000-0000-4000-8000-0000000000a4",
    );
    entry.workflowRunAsGiverName = "Jane Doe";

    expect(AuditLogWriteQueue.toRow(entry)).toEqual({
      _id: "12230000-0000-4000-8000-0000000000e1",
      projectId: PROJECT,
      resourceType: "Monitor",
      resourceId: MONITOR,
      resourceName: "Website",
      rootResourceType: "Monitor",
      rootResourceId: MONITOR,
      action: AuditLogAction.Update,
      userId: PERSON,
      userName: "Jane Doe",
      userEmail: "jane@example.com",
      userType: UserType.User,
      apiKeyId: "12230000-0000-4000-8000-0000000000a1",
      apiKeyName: "terraform",
      mcpOAuthGrantId: "12230000-0000-4000-8000-0000000000a2",
      mcpClientName: "Claude",
      workflowId: "12230000-0000-4000-8000-0000000000a3",
      workflowName: "Nightly",
      workflowRunAs: WorkflowRunAs.ProjectOwner,
      workflowRunAsCustomRoleName: "Releasers",
      workflowRunAsGiverUserId: PERSON,
      workflowRunAsGiverApiKeyId: "12230000-0000-4000-8000-0000000000a4",
      workflowRunAsGiverName: "Jane Doe",
      changes: JSON.stringify(CHANGES),
      retentionDate: "2027-01-02 00:00:00",
    });
  });

  test("an entry is given its id when it is queued, and keeps it: every try of its job stores the same entry", () => {
    const entry: AuditLog = entryAbout();

    const first: JSONObject = AuditLogWriteQueue.toRow(entry);

    expect(entry.id).toBeInstanceOf(ObjectID);
    expect(first["_id"]).toBe(entry.id!.toString());
    expect(AuditLogWriteQueue.toRow(entry)).toEqual(first);
  });

  test("createdAt is never queued: the worker times an entry as it stores it", () => {
    const entry: AuditLog = entryAbout();
    entry.createdAt = new Date("2020-01-01T00:00:00.000Z");

    expect(AuditLogWriteQueue.toRow(entry)).not.toHaveProperty("createdAt");
  });

  test("a column with no value, or an empty one, is left out, as the INSERT writes NULL for it; changes nobody set are []", () => {
    const entry: AuditLog = new AuditLog();
    entry.projectId = new ObjectID(PROJECT);
    entry.resourceType = "Monitor";
    entry.resourceId = new ObjectID(MONITOR);
    entry.resourceName = "";
    entry.action = AuditLogAction.Delete;
    entry.retentionDate = KEPT_UNTIL;

    const row: JSONObject = AuditLogWriteQueue.toRow(entry);

    expect(Object.keys(row).sort()).toEqual(
      [
        "_id",
        "action",
        "changes",
        "projectId",
        "resourceId",
        "resourceType",
        "retentionDate",
      ].sort(),
    );
    expect(row["changes"]).toBe("[]");
  });

  test("an entry missing a column it must have is refused, as the create refuses it", () => {
    const entry: AuditLog = entryAbout();
    entry.projectId = undefined;

    expect(() => {
      return AuditLogWriteQueue.toRow(entry);
    }).toThrow(new BadDataException("projectId is required."));
  });

  test("a value the INSERT would refuse is refused with its words; one it would write as text is text", () => {
    const listed: AuditLog = entryAbout();
    listed.setColumnValue("resourceName", ["Website"] as never);

    expect(() => {
      return AuditLogWriteQueue.toRow(listed);
    }).toThrow(
      new BadDataException("Invalid value for resourceName. It must be text."),
    );

    const untimed: AuditLog = entryAbout();
    untimed.setColumnValue("retentionDate", { at: "tomorrow" } as never);

    expect(() => {
      return AuditLogWriteQueue.toRow(untimed);
    }).toThrow(
      new BadDataException(
        "Invalid value for retentionDate. It must be a date and time.",
      ),
    );

    const numbered: AuditLog = entryAbout();
    numbered.setColumnValue("resourceName", 42 as never);
    numbered.setColumnValue("retentionDate", "2027-01-02T00:00:00.000Z");

    expect(AuditLogWriteQueue.toRow(numbered)).toEqual(
      expect.objectContaining({
        resourceName: "42",
        retentionDate: "2027-01-02 00:00:00",
      }),
    );
  });

  test("every column of the audit log is of a type a row is written for", () => {
    const written: Array<TableColumnType> = [
      TableColumnType.ObjectID,
      TableColumnType.Text,
      TableColumnType.JSON,
      TableColumnType.JSONArray,
      TableColumnType.Date,
    ];

    const unwritten: Array<string> = new AuditLog()
      .getTableColumns()
      .filter((column: AnalyticsTableColumn): boolean => {
        return !written.includes(column.type);
      })
      .map((column: AnalyticsTableColumn): string => {
        return `${column.key}: ${column.type}`;
      });

    expect(unwritten).toEqual([]);
  });
});

describe("queuing an audited change's entries", () => {
  test("with Valkey connected, they go in one job for a worker, and none is left to write now", async () => {
    const queued: Array<AuditLog> = entries(2);

    await expect(AuditLogWriteQueue.add(queued)).resolves.toEqual([]);

    expect(addJobMock).toHaveBeenCalledTimes(1);
    expect(addJobMock).toHaveBeenCalledWith(
      "AuditLogWrite",
      `audit-log-write-${queued[0]!.id!.toString()}`,
      AUDIT_LOG_WRITE_JOB,
      { rows: rowsOf(queued) },
      {
        skipExistenceCheck: true,
        attempts: AuditLogWriteQueue.JOB_ATTEMPTS,
        backoffDelayInMs: AuditLogWriteQueue.JOB_BACKOFF_MS,
      },
    );
    expect(insertJsonRowsMock).not.toHaveBeenCalled();
  });

  test("more entries than a job carries go in several jobs, in order", async () => {
    const queued: Array<AuditLog> = entries(
      AuditLogWriteQueue.MAX_ENTRIES_PER_JOB * 2 + 7,
    );

    await expect(AuditLogWriteQueue.add(queued)).resolves.toEqual([]);

    expect(addJobMock).toHaveBeenCalledTimes(3);
    expect(
      [0, 1, 2].map((call: number): number => {
        return jobRows(call).length;
      }),
    ).toEqual([
      AuditLogWriteQueue.MAX_ENTRIES_PER_JOB,
      AuditLogWriteQueue.MAX_ENTRIES_PER_JOB,
      7,
    ]);
    expect(
      [0, 1, 2].flatMap((call: number): Array<unknown> => {
        return jobRows(call).map((row: JSONObject): unknown => {
          return row["_id"];
        });
      }),
    ).toEqual(
      queued.map((entry: AuditLog): string => {
        return entry.id!.toString();
      }),
    );
  });

  test("AUDIT_LOG_WRITE_IN_QUEUE=false: nothing is queued, every entry is written now", async () => {
    process.env["AUDIT_LOG_WRITE_IN_QUEUE"] = " FALSE ";
    const queued: Array<AuditLog> = entries(3);

    await expect(AuditLogWriteQueue.add(queued)).resolves.toBe(queued);
    expect(addJobMock).not.toHaveBeenCalled();
    expect(AuditLogWriteQueue.isEnabled()).toBe(false);

    process.env["AUDIT_LOG_WRITE_IN_QUEUE"] = "true";
    expect(AuditLogWriteQueue.isEnabled()).toBe(true);
  });

  test("with Valkey not connected, or not set up, every entry is written now", async () => {
    const queued: Array<AuditLog> = entries(2);

    isConnectedMock.mockReturnValue(false);
    await expect(AuditLogWriteQueue.add(queued)).resolves.toBe(queued);

    isConnectedMock.mockReturnValue(true);
    getClientMock.mockReturnValue(null);
    await expect(AuditLogWriteQueue.add(queued)).resolves.toBe(queued);

    expect(addJobMock).not.toHaveBeenCalled();
  });

  test("a job that cannot be added: its entries and the ones after it are written now, the ones before stay queued", async () => {
    const queued: Array<AuditLog> = entries(
      AuditLogWriteQueue.MAX_ENTRIES_PER_JOB * 2 + 7,
    );
    addJobMock
      .mockResolvedValueOnce({ id: "added" })
      .mockRejectedValueOnce(
        new Error("READONLY You can't write against a read only replica."),
      );

    await expect(AuditLogWriteQueue.add(queued)).resolves.toEqual(
      queued.slice(AuditLogWriteQueue.MAX_ENTRIES_PER_JOB),
    );
    expect(addJobMock).toHaveBeenCalledTimes(2);
    expect(warnMock).toHaveBeenCalledWith(
      expect.stringContaining(
        `could not queue ${AuditLogWriteQueue.MAX_ENTRIES_PER_JOB + 7} entries`,
      ),
    );
  });

  test("after an add that failed, entries are written directly for a while, so a Valkey that hangs costs one wait, not one per entry", async () => {
    addJobMock.mockRejectedValueOnce(new Error("Connection is closed."));

    const first: Array<AuditLog> = entries(1);
    await expect(AuditLogWriteQueue.add(first)).resolves.toEqual(first);
    expect(addJobMock).toHaveBeenCalledTimes(1);

    const during: Array<AuditLog> = entries(2);
    await expect(AuditLogWriteQueue.add(during)).resolves.toBe(during);
    expect(addJobMock).toHaveBeenCalledTimes(1);
    expect(AuditLogWriteQueue.queuePassedOverUntil).toBeGreaterThan(
      Date.now() + AuditLogWriteQueue.QUEUE_PASSED_OVER_AFTER_FAILURE_MS - 5000,
    );

    // Once the while is over, the queue is tried again.
    AuditLogWriteQueue.queuePassedOverUntil = Date.now() - 1;
    const after: Array<AuditLog> = entries(1);
    await expect(AuditLogWriteQueue.add(after)).resolves.toEqual([]);
    expect(addJobMock).toHaveBeenCalledTimes(2);
  });

  test("a job that takes too long to add is given up on and its entries written now; if it lands after all, it is taken back", async () => {
    AuditLogWriteQueue.ADD_WAITED_FOR_AT_MOST_MS = 25;
    const removeMock: Mock<() => Promise<unknown>> =
      jest.fn<() => Promise<unknown>>();
    removeMock.mockResolvedValue(undefined);
    let land: (job: unknown) => void = (): void => {};
    addJobMock.mockReturnValue(
      new Promise<unknown>((resolve: (job: unknown) => void) => {
        land = resolve;
      }),
    );
    const queued: Array<AuditLog> = entries(2);

    await expect(AuditLogWriteQueue.add(queued)).resolves.toEqual(queued);
    expect(warnMock).toHaveBeenCalledWith(
      expect.stringContaining("was not added within 25 ms"),
    );

    land({ id: "late", remove: removeMock });
    await settle();

    expect(removeMock).toHaveBeenCalledTimes(1);
  });

  test("a late job that cannot be taken back is logged: a worker may store its entries twice", async () => {
    AuditLogWriteQueue.ADD_WAITED_FOR_AT_MOST_MS = 25;
    const removeMock: Mock<() => Promise<unknown>> =
      jest.fn<() => Promise<unknown>>();
    removeMock.mockRejectedValue(new Error("Job late is locked"));
    let land: (job: unknown) => void = (): void => {};
    addJobMock.mockReturnValue(
      new Promise<unknown>((resolve: (job: unknown) => void) => {
        land = resolve;
      }),
    );

    await AuditLogWriteQueue.add(entries(1));
    land({ id: "late", remove: removeMock });
    await settle();

    expect(warnMock).toHaveBeenCalledWith(
      expect.stringContaining(
        "job late was added too late and could not be taken back",
      ),
    );
  });

  test("an entry that cannot be stored throws, and nothing is queued", async () => {
    const queued: Array<AuditLog> = entries(2);
    queued[1]!.action = undefined;

    await expect(AuditLogWriteQueue.add(queued)).rejects.toThrow(
      "action is required.",
    );
    expect(addJobMock).not.toHaveBeenCalled();
  });

  test("no entries, nothing to do", async () => {
    await expect(AuditLogWriteQueue.add([])).resolves.toEqual([]);
    expect(addJobMock).not.toHaveBeenCalled();
  });
});

describe("a bulk change's entries, queued together (#12652)", () => {
  // Records each entry on its own, as the recorder does for each row of a change.
  async function recordOneByOne(recorded: Array<AuditLog>): Promise<void> {
    for (const entry of recorded) {
      await expect(AuditLogWriteQueue.add([entry])).resolves.toEqual([]);
    }
  }

  function idsOf(rows: Array<JSONObject>): Array<unknown> {
    return rows.map((row: JSONObject): unknown => {
      return row["_id"];
    });
  }

  function jobIds(): Array<unknown> {
    return addJobMock.mock.calls.flatMap((call: Array<unknown>) => {
      return idsOf((call[3] as { rows: Array<JSONObject> }).rows);
    });
  }

  function idsOfEntries(recorded: Array<AuditLog>): Array<string> {
    return recorded.map((entry: AuditLog): string => {
      return entry.id!.toString();
    });
  }

  test("250 entries recorded one by one go in 3 jobs, not 250: a job as each 100 are held, and the last 50 when the change is done", async () => {
    const recorded: Array<AuditLog> = entries(250);
    const jobsWhenHeld: Array<number> = [];

    const result: string = await AuditLogWriteQueue.addTogether(
      async (): Promise<string> => {
        await recordOneByOne(recorded.slice(0, 99));
        jobsWhenHeld.push(addJobMock.mock.calls.length);

        await recordOneByOne(recorded.slice(99, 100));
        jobsWhenHeld.push(addJobMock.mock.calls.length);

        await recordOneByOne(recorded.slice(100));
        jobsWhenHeld.push(addJobMock.mock.calls.length);

        return "changed";
      },
    );

    expect(result).toBe("changed");
    expect(jobsWhenHeld).toEqual([0, 1, 2]);
    expect(addJobMock).toHaveBeenCalledTimes(3);
    expect(
      [0, 1, 2].map((call: number): number => {
        return jobRows(call).length;
      }),
    ).toEqual([100, 100, 50]);
    expect(jobIds()).toEqual(idsOfEntries(recorded));
    expect(insertJsonRowsMock).not.toHaveBeenCalled();
  });

  test("each job is the one add makes: the same rows, id, attempts and backoff", async () => {
    const recorded: Array<AuditLog> = entries(3);

    await AuditLogWriteQueue.addTogether(async (): Promise<void> => {
      await recordOneByOne(recorded);
    });

    expect(addJobMock).toHaveBeenCalledTimes(1);
    expect(addJobMock).toHaveBeenCalledWith(
      "AuditLogWrite",
      `audit-log-write-${recorded[0]!.id!.toString()}`,
      AUDIT_LOG_WRITE_JOB,
      { rows: rowsOf(recorded) },
      {
        skipExistenceCheck: true,
        attempts: AuditLogWriteQueue.JOB_ATTEMPTS,
        backoffDelayInMs: AuditLogWriteQueue.JOB_BACKOFF_MS,
      },
    );
  });

  test("a change that fails partway still queues what it recorded, then throws its own error", async () => {
    const recorded: Array<AuditLog> = entries(3);

    await expect(
      AuditLogWriteQueue.addTogether(async (): Promise<void> => {
        await recordOneByOne(recorded);
        throw new Error("The fourth row's workflow could not be started.");
      }),
    ).rejects.toThrow("The fourth row's workflow could not be started.");

    expect(addJobMock).toHaveBeenCalledTimes(1);
    expect(jobIds()).toEqual(idsOfEntries(recorded));
  });

  test("a change that records nothing adds no job", async () => {
    await expect(
      AuditLogWriteQueue.addTogether(async (): Promise<number> => {
        return 7;
      }),
    ).resolves.toBe(7);

    expect(addJobMock).not.toHaveBeenCalled();
    expect(insertJsonRowsMock).not.toHaveBeenCalled();
  });

  test("a change inside another adds its entries to the outer one's: one job, when the outer change is done", async () => {
    const outer: Array<AuditLog> = entries(2);
    const inner: Array<AuditLog> = entries(3);
    let jobsAfterInner: number = -1;

    await AuditLogWriteQueue.addTogether(async (): Promise<void> => {
      await recordOneByOne(outer.slice(0, 1));

      await AuditLogWriteQueue.addTogether(async (): Promise<void> => {
        await recordOneByOne(inner);
      });
      jobsAfterInner = addJobMock.mock.calls.length;

      await recordOneByOne(outer.slice(1));
    });

    expect(jobsAfterInner).toBe(0);
    expect(addJobMock).toHaveBeenCalledTimes(1);
    expect(jobIds()).toEqual(idsOfEntries([outer[0]!, ...inner, outer[1]!]));
  });

  test("two changes at once each queue only their own entries", async () => {
    const first: Array<AuditLog> = entries(3);
    const second: Array<AuditLog> = entries(2);

    // Turn and turn about, so the two changes' records interleave.
    async function recordTakingTurns(recorded: Array<AuditLog>): Promise<void> {
      for (const entry of recorded) {
        await AuditLogWriteQueue.add([entry]);
        await settle();
      }
    }

    await Promise.all([
      AuditLogWriteQueue.addTogether(async (): Promise<void> => {
        await recordTakingTurns(first);
      }),
      AuditLogWriteQueue.addTogether(async (): Promise<void> => {
        await recordTakingTurns(second);
      }),
    ]);

    expect(addJobMock).toHaveBeenCalledTimes(2);

    const jobs: Array<Array<unknown>> = [0, 1].map(
      (call: number): Array<unknown> => {
        return idsOf(jobRows(call));
      },
    );

    expect(jobs).toEqual(
      expect.arrayContaining([idsOfEntries(first), idsOfEntries(second)]),
    );
  });

  test("an entry recorded after the change is done - by work it started and did not wait for - is queued on its own", async () => {
    const late: AuditLog = entryAbout();
    let recordLate: Promise<Array<AuditLog>> | null = null;
    let release: () => void = (): void => {};
    const released: Promise<void> = new Promise<void>((resolve: () => void) => {
      release = resolve;
    });

    await AuditLogWriteQueue.addTogether(async (): Promise<void> => {
      recordLate = released.then(async (): Promise<Array<AuditLog>> => {
        return await AuditLogWriteQueue.add([late]);
      });
    });

    expect(addJobMock).not.toHaveBeenCalled();

    release();
    await expect(recordLate!).resolves.toEqual([]);

    expect(addJobMock).toHaveBeenCalledTimes(1);
    expect(jobIds()).toEqual([late.id!.toString()]);
  });

  test("entries recorded while the queue cannot take them are not held: the recorder writes them, as it does outside", async () => {
    isConnectedMock.mockReturnValue(false);
    const recorded: Array<AuditLog> = entries(2);

    await AuditLogWriteQueue.addTogether(async (): Promise<void> => {
      await expect(AuditLogWriteQueue.add(recorded)).resolves.toBe(recorded);
    });

    expect(addJobMock).not.toHaveBeenCalled();
    expect(insertJsonRowsMock).not.toHaveBeenCalled();
  });

  test("an entry that cannot be stored throws to its recorder, and the change's other entries are queued", async () => {
    const recorded: Array<AuditLog> = entries(3);
    recorded[1]!.action = undefined;

    await AuditLogWriteQueue.addTogether(async (): Promise<void> => {
      await AuditLogWriteQueue.add([recorded[0]!]);
      await expect(AuditLogWriteQueue.add([recorded[1]!])).rejects.toThrow(
        "action is required.",
      );
      await AuditLogWriteQueue.add([recorded[2]!]);
    });

    expect(addJobMock).toHaveBeenCalledTimes(1);
    expect(jobIds()).toEqual(idsOfEntries([recorded[0]!, recorded[2]!]));
  });

  test("held entries the queue cannot take when they go are written there and then, timed as a worker times them", async () => {
    addJobMock.mockRejectedValue(new Error("Connection is closed."));
    const recorded: Array<AuditLog> = entries(2);

    await AuditLogWriteQueue.addTogether(async (): Promise<void> => {
      await recordOneByOne(recorded);
    });

    expect(addJobMock).toHaveBeenCalledTimes(1);
    expect(insertJsonRowsMock).toHaveBeenCalledTimes(1);
    expect(insertJsonRowsMock).toHaveBeenCalledWith(
      rowsOf(recorded).map((row: JSONObject): JSONObject => {
        return { ...row, createdAt: "2026-12-03 10:15:30" };
      }),
      {
        clickhouseSettings: {
          async_insert_busy_timeout_ms: CREATE_ASYNC_INSERT_BUSY_TIMEOUT_MS,
        },
      },
    );
    expect(warnMock).toHaveBeenCalledWith(
      expect.stringContaining("could not queue 2 entries"),
    );
    expect(AuditLogWriteQueue.queuePassedOverUntil).toBeGreaterThan(Date.now());
  });

  test("a job that cannot be added partway: the job before it stays queued, its entries are written there and then, and the entries after it go back to their recorders while the queue is passed over", async () => {
    addJobMock
      .mockResolvedValueOnce({ id: "added" })
      .mockRejectedValueOnce(
        new Error("READONLY You can't write against a read only replica."),
      );
    const recorded: Array<AuditLog> = entries(250);
    const handedBack: Array<AuditLog> = [];

    await AuditLogWriteQueue.addTogether(async (): Promise<void> => {
      for (const entry of recorded) {
        handedBack.push(...(await AuditLogWriteQueue.add([entry])));
      }
    });

    expect(addJobMock).toHaveBeenCalledTimes(2);
    expect(idsOf(jobRows(0))).toEqual(idsOfEntries(recorded.slice(0, 100)));
    expect(insertJsonRowsMock).toHaveBeenCalledTimes(1);
    expect(
      idsOf(insertJsonRowsMock.mock.calls[0]![0] as Array<JSONObject>),
    ).toEqual(idsOfEntries(recorded.slice(100, 200)));
    expect(handedBack).toEqual(recorded.slice(200));
  });

  test("held entries that can be neither queued nor written are logged as lost, and the change goes on", async () => {
    addJobMock.mockRejectedValue(new Error("Connection is closed."));
    insertJsonRowsMock.mockRejectedValue(new Error("TOO_MANY_PARTS"));

    await expect(
      AuditLogWriteQueue.addTogether(async (): Promise<string> => {
        await recordOneByOne(entries(2));
        return "changed";
      }),
    ).resolves.toBe("changed");

    expect(errorMock).toHaveBeenCalledWith(
      expect.stringContaining(
        "2 entries of a change could be neither queued nor written, and are lost: Error: TOO_MANY_PARTS",
      ),
    );
  });

  test("outside a change, entries are queued as they are added, as before", async () => {
    const recorded: Array<AuditLog> = entries(2);

    await recordOneByOne(recorded);

    expect(addJobMock).toHaveBeenCalledTimes(2);
  });
});

describe("a worker storing a job", () => {
  test("inserts the job's rows as they were queued, timed as they are stored, within the create's busy timeout", async () => {
    const rows: Array<JSONObject> = rowsOf(entries(2));

    await AuditLogWriteQueue.run({ id: "1", data: { rows } } as never);

    expect(insertJsonRowsMock).toHaveBeenCalledTimes(1);
    expect(insertJsonRowsMock).toHaveBeenCalledWith(
      rows.map((row: JSONObject): JSONObject => {
        return { ...row, createdAt: "2026-12-03 10:15:30" };
      }),
      {
        clickhouseSettings: {
          async_insert_busy_timeout_ms: CREATE_ASYNC_INSERT_BUSY_TIMEOUT_MS,
        },
      },
    );
  });

  test("a job tried again is timed again: the time it is stored, which no export or scan has read past", async () => {
    const rows: Array<JSONObject> = rowsOf(entries(1));

    insertJsonRowsMock.mockRejectedValueOnce(new Error("TOO_MANY_PARTS"));

    await expect(
      AuditLogWriteQueue.run({ id: "1", data: { rows } } as never),
    ).rejects.toThrow("TOO_MANY_PARTS");

    jest
      .spyOn(OneUptimeDate, "getCurrentDate")
      .mockReturnValue(new Date("2026-12-03T11:00:05.000Z"));

    await AuditLogWriteQueue.run({ id: "1", data: { rows } } as never);

    const timed: Array<unknown> = insertJsonRowsMock.mock.calls.map(
      (call: Array<unknown>): unknown => {
        return (call[0] as Array<JSONObject>)[0]!["createdAt"];
      },
    );

    expect(timed).toEqual(["2026-12-03 10:15:30", "2026-12-03 11:00:05"]);
    expect(
      (insertJsonRowsMock.mock.calls[1]![0] as Array<JSONObject>)[0]!["_id"],
    ).toBe(rows[0]!["_id"]);
  });

  test("a job with nothing to store is logged, and stores nothing", async () => {
    await AuditLogWriteQueue.run({ id: "7", data: {} } as never);
    await AuditLogWriteQueue.run({
      id: "8",
      data: { rows: ["not a row", null, [1]] },
    } as never);

    expect(insertJsonRowsMock).not.toHaveBeenCalled();
    expect(errorMock).toHaveBeenCalledWith(
      "AuditLog: job 7 has no entries to store; nothing was written.",
    );
    expect(errorMock).toHaveBeenCalledWith(
      "AuditLog: job 8 has no entries to store; nothing was written.",
    );
  });

  test("a job ClickHouse keeps refusing is tried for about a day before it fails", () => {
    let waitedMs: number = 0;

    for (
      let attempt: number = 1;
      attempt < AuditLogWriteQueue.JOB_ATTEMPTS;
      attempt++
    ) {
      waitedMs += AuditLogWriteQueue.JOB_BACKOFF_MS * 2 ** (attempt - 1);
    }

    expect(waitedMs / (60 * 60 * 1000)).toBeGreaterThan(20);
    expect(waitedMs / (60 * 60 * 1000)).toBeLessThan(26);
  });
});
