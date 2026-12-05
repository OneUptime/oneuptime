/*
 * Scheduled workflows on a real Valkey and real BullMQ, with the reconciler
 * that keeps the Workflow queue in step with the Workflow rows
 * (WorkflowScheduleReconciler, #12147): its lock when several pods start at
 * once, the marker that spares a pod of a release that already ran a pass,
 * Valkey losing its data (with and without a reconnect), and every kind of
 * change to a workflow while it runs. Only the database is faked: an
 * in-memory "workflow table" behind WorkflowService.
 *
 * It needs Valkey: CI's test-setup.sh starts one and `npm test` exports its
 * settings from config.env. Locally, a disposable one:
 *
 *   docker run -d --rm -p 16479:6379 valkey/valkey:9.1-alpine
 *   VALKEY_HOST=localhost VALKEY_PORT=16479 VALKEY_PASSWORD= \
 *     npx jest Tests/FeatureSet/Workflow/WorkflowScheduleReconcileRedis.test.ts
 *
 * The Workflow queue is renamed, so parallel Jest workers sharing one Valkey
 * never touch each other's jobs, and Valkey "losing its data" is this
 * queue's data and marker going, never the whole Valkey's.
 */
jest.mock("Common/Server/Infrastructure/Queue", () => {
  const actual: {
    default: unknown;
    QueueName: Record<string, string>;
  } = jest.requireActual("Common/Server/Infrastructure/Queue");
  actual.QueueName["Workflow"] =
    `WorkflowScheduleReconcileTest-${process.pid}-${Date.now()}`;
  return {
    __esModule: true,
    default: actual.default,
    QueueName: actual.QueueName,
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
      trace: jest.fn(),
    },
  };
});

import ObjectID from "Common/Types/ObjectID";
import ComponentID from "Common/Types/Workflow/ComponentID";
import Queue, { QueueName } from "Common/Server/Infrastructure/Queue";
import QueueWorker from "Common/Server/Infrastructure/QueueWorker";
import Redis from "Common/Server/Infrastructure/Redis";
import Components from "Common/Server/Types/Workflow/Components/Index";
import TriggerCode from "Common/Server/Types/Workflow/TriggerCode";

type Row = Record<string, any>;
const table: Map<string, Row> = new Map();
const reads: { pages: number; rechecks: number } = { pages: 0, rechecks: 0 };

// The ids a Raw "= ANY(...)" condition (QueryHelper.anyOfIds) names.
const idsOf: (condition: any) => Array<string> | null = (
  condition: any,
): Array<string> | null => {
  if (!condition || condition.type !== "raw" || !condition.getSql) {
    return null;
  }

  return Object.values(
    condition.objectLiteralParameters || {},
  )[0] as Array<string>;
};

jest.mock("Common/Server/Services/WorkflowService", () => {
  const pick: (row: Row | undefined) => Row | null = (row?: Row) => {
    return row ? { ...row, id: new ObjectID(row["_id"]) } : null;
  };
  const matches: (row: Row, query: Row) => boolean = (
    row: Row,
    query: Row,
  ): boolean => {
    return Object.entries(query).every(([column, value]: [string, any]) => {
      return row[column] === value;
    });
  };
  const service: Record<string, unknown> = {
    findOneById: async (a: { id: ObjectID }) => {
      return pick(table.get(a.id.toString()));
    },
    findOneBy: async (a: { query: Row }) => {
      const row: Row | undefined = table.get(a.query["_id"]);
      return row && row["triggerId"] === a.query["triggerId"]
        ? pick(row)
        : null;
    },
    // The check right before a schedule is taken off: rows by id.
    findBy: async (a: { query: Row }) => {
      reads.rechecks++;
      const ids: Array<string> = idsOf(a.query["_id"]) || [];
      return ids
        .map((id: string) => {
          return pick(table.get(id));
        })
        .filter(Boolean);
    },
    // The pass's pages, ordered by _id as the real one is.
    forEachBatchByKeyset: async (a: {
      query: Row;
      batchSize: number;
      onBatch: (batch: Array<Row>) => Promise<boolean | void>;
    }) => {
      const rows: Array<Row> = [...table.values()]
        .filter((row: Row) => {
          return matches(row, a.query);
        })
        .sort((x: Row, y: Row) => {
          return x["_id"] < y["_id"] ? -1 : 1;
        })
        .map((row: Row) => {
          return pick(row)!;
        });

      for (let start: number = 0; start < rows.length; start += a.batchSize) {
        reads.pages++;
        if (
          (await a.onBatch(rows.slice(start, start + a.batchSize))) === false
        ) {
          break;
        }
      }

      return rows.length;
    },
    updateOneById: async (a: { id: ObjectID; data: Row }) => {
      const row: Row | undefined = table.get(a.id.toString());
      if (row) {
        Object.assign(row, a.data);
      }
    },
    updateColumnsByIdWithoutHooks: async (a: { id: ObjectID; data: Row }) => {
      const row: Row | undefined = table.get(a.id.toString());
      if (row) {
        Object.assign(row, a.data);
      }
    },
  };
  return { __esModule: true, default: service };
});
jest.mock("Common/Server/Services/ProjectService", () => {
  return {
    __esModule: true,
    default: {
      getCurrentPlan: async () => {
        return { plan: null, isSubscriptionUnpaid: false };
      },
      isProjectBlocked: async () => {
        return false;
      },
    },
  };
});
jest.mock("Common/Server/Services/WorkflowLogService", () => {
  return {
    __esModule: true,
    default: {
      create: async () => {
        return { _id: new ObjectID("11111111-1111-4111-8111-111111111111") };
      },
      countBy: async () => {
        return {
          toNumber: () => {
            return 0;
          },
        };
      },
    },
  };
});
jest.mock("Common/Server/Services/WorkflowVariableService", () => {
  return {
    __esModule: true,
    default: {
      findBy: async () => {
        return [];
      },
      forEachBatchByKeyset: async () => {
        return 0;
      },
    },
  };
});
jest.mock("Common/Server/Utils/Response", () => {
  return {
    __esModule: true,
    default: {
      sendJsonObjectResponse: () => {},
      sendErrorResponse: () => {},
    },
  };
});

import QueueWorkflow from "../../../FeatureSet/Workflow/Services/QueueWorkflow";
import WorkflowScheduleReconciler, {
  WorkflowScheduleReconcileOutcome,
  WorkflowScheduleReconcileRun,
} from "../../../FeatureSet/Workflow/Services/WorkflowScheduleReconciler";
import WorkflowAPI from "../../../FeatureSet/Workflow/API/Workflow";

const EVERY_SECOND: string = "* * * * * *";
// Fires once a year: its next run stays the same job for the whole test.
const NEW_YEAR: string = "0 0 1 1 *";

const sleep: (ms: number) => Promise<void> = (ms: number) => {
  return new Promise((r: () => void) => {
    setTimeout(r, ms);
  });
};

type BullQueue = ReturnType<typeof Queue.getQueue>;

const workflowQueue: () => BullQueue = (): BullQueue => {
  return Queue.getQueue(QueueName.Workflow);
};

// Each workflow's patterns on the queue.
const schedules: () => Promise<
  Record<string, Array<string>>
> = async (): Promise<Record<string, Array<string>>> => {
  const byName: Record<string, Array<string>> = {};
  for (const repeatable of await workflowQueue().getRepeatableJobs()) {
    (byName[repeatable.name] = byName[repeatable.name] || []).push(
      repeatable.pattern || "",
    );
  }
  for (const name of Object.keys(byName)) {
    byName[name]!.sort();
  }
  return byName;
};

const addRow: (id: string, over?: Row) => Row = (id: string, over?: Row) => {
  const row: Row = {
    _id: id,
    projectId: new ObjectID("22222222-2222-4222-8222-222222222222"),
    isEnabled: true,
    isArchived: false,
    triggerId: ComponentID.Schedule,
    triggerArguments: { schedule: EVERY_SECOND },
    repeatableJobKey: null,
    ...over,
  };
  table.set(id, row);
  return row;
};

// What the database service does after a save or a delete.
const notify: (id: string) => Promise<void> = async (id: string) => {
  await new WorkflowAPI().updateWorkflow(
    { params: { workflowId: id } } as any,
    {} as any,
  );
};

const queueClient: () => Promise<any> = async (): Promise<any> => {
  return await workflowQueue().client;
};

// Valkey lost this queue's data: its schedules, and the marker with them.
const loseQueueData: () => Promise<void> = async (): Promise<void> => {
  await workflowQueue().obliterate({ force: true });
  await (await queueClient()).del(WorkflowScheduleReconciler.getMarkerKey());
};

// The marker lapses, an hour after the last pass.
const forgetLastPass: () => Promise<void> = async (): Promise<void> => {
  await (await queueClient()).del(WorkflowScheduleReconciler.getMarkerKey());
};

const id1: string = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
const id2: string = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
const id3: string = "cccccccc-cccc-4ccc-8ccc-cccccccccccc";

jest.setTimeout(60_000);

describe("Workflow schedules kept in step with the workflows (real Valkey)", () => {
  const runs: Record<string, number> = {};
  let worker: ReturnType<typeof QueueWorker.getWorker> | null = null;

  beforeAll(async () => {
    // The lock is taken in the cache's Valkey, the marker in the queue's.
    await Redis.connect();

    const trigger: TriggerCode = Components[
      ComponentID.Schedule
    ] as TriggerCode;
    trigger.scheduleWorkflow = QueueWorkflow.addWorkflowToQueue;
    trigger.removeWorkflow = QueueWorkflow.removeWorkflow;

    // As ComponentCodeAPI.init wires it in every process.
    Queue.setReconnectHandler(QueueName.Workflow, async () => {
      await WorkflowScheduleReconciler.onQueueReconnected();
    });

    QueueWorker.startProcessingJobs();

    worker = QueueWorker.getWorker(
      QueueName.Workflow,
      async (job: { name: string }) => {
        runs[job.name] = (runs[job.name] || 0) + 1;
      },
      { concurrency: 5 },
    );

    await workflowQueue().waitUntilReady();
  });

  beforeEach(async () => {
    table.clear();
    reads.pages = 0;
    reads.rechecks = 0;
    for (const k of Object.keys(runs)) {
      delete runs[k];
    }
    await loseQueueData();
  });

  afterEach(() => {
    WorkflowScheduleReconciler.stop();
    jest.restoreAllMocks();
  });

  afterAll(async () => {
    await worker?.close();
    await loseQueueData();
    await workflowQueue().close();
    await Redis.disconnect();
  });

  test("a pod that starts when its release already ran a pass reads one key, not the queue or the database", async () => {
    addRow(id1);
    addRow(id2);

    const first: WorkflowScheduleReconcileRun =
      await WorkflowScheduleReconciler.reconcileIfDue();
    expect(first.outcome).toBe(WorkflowScheduleReconcileOutcome.Reconciled);
    expect(first.result?.registered).toBe(2);
    expect(await schedules()).toEqual({
      [id1]: [EVERY_SECOND],
      [id2]: [EVERY_SECOND],
    });

    const readSet: jest.SpyInstance = jest.spyOn(
      workflowQueue(),
      "getRepeatableJobs",
    );
    reads.pages = 0;
    reads.rechecks = 0;

    // The next pod of the release, and the one after.
    for (let pod: number = 0; pod < 2; pod++) {
      const again: WorkflowScheduleReconcileRun =
        await WorkflowScheduleReconciler.reconcileIfDue();
      expect(again.outcome).toBe(
        WorkflowScheduleReconcileOutcome.AlreadyReconciled,
      );
    }

    expect(readSet).not.toHaveBeenCalled();
    expect(reads).toEqual({ pages: 0, rechecks: 0 });
  });

  test("several pods starting at once run one pass between them", async () => {
    addRow(id1);
    addRow(id2);
    addRow(id3, { isEnabled: false });

    const readSet: jest.SpyInstance = jest.spyOn(
      workflowQueue(),
      "getRepeatableJobs",
    );

    const outcomes: Array<WorkflowScheduleReconcileOutcome> = (
      await Promise.all(
        Array.from({ length: 6 }, () => {
          return WorkflowScheduleReconciler.reconcileIfDue();
        }),
      )
    ).map((run: WorkflowScheduleReconcileRun) => {
      return run.outcome;
    });

    expect(
      outcomes.filter((outcome: WorkflowScheduleReconcileOutcome) => {
        return outcome === WorkflowScheduleReconcileOutcome.Reconciled;
      }),
    ).toHaveLength(1);
    for (const outcome of outcomes) {
      expect([
        WorkflowScheduleReconcileOutcome.Reconciled,
        WorkflowScheduleReconcileOutcome.Busy,
        WorkflowScheduleReconcileOutcome.AlreadyReconciled,
      ]).toContain(outcome);
    }
    expect(readSet).toHaveBeenCalledTimes(1);

    readSet.mockRestore();
    // Each live workflow once, the one turned off not at all.
    expect(await schedules()).toEqual({
      [id1]: [EVERY_SECOND],
      [id2]: [EVERY_SECOND],
    });
  });

  test("a new release runs a pass as it starts, whatever an earlier release left", async () => {
    addRow(id1);
    const client: any = await queueClient();
    const earlierRelease: string = WorkflowScheduleReconciler.getMarkerKey()
      .split(":")
      .slice(0, -1)
      .concat("earlier-release")
      .join(":");
    await client.set(earlierRelease, "done", "PX", 60_000);

    try {
      const run: WorkflowScheduleReconcileRun =
        await WorkflowScheduleReconciler.reconcileIfDue();

      expect(run.outcome).toBe(WorkflowScheduleReconcileOutcome.Reconciled);
      expect(await schedules()).toEqual({ [id1]: [EVERY_SECOND] });
      expect(
        await client.pttl(WorkflowScheduleReconciler.getMarkerKey()),
      ).toBeGreaterThan(WorkflowScheduleReconciler.RECONCILE_EVERY_MS - 60_000);
    } finally {
      await client.del(earlierRelease);
    }
  });

  test("a schedule a pass keeps is not taken off and put back: its next run stays the same job", async () => {
    addRow(id1, { triggerArguments: { schedule: NEW_YEAR } });
    await WorkflowScheduleReconciler.reconcileIfDue();

    const nextRun: () => Promise<{
      id: string;
      timestamp: number;
    }> = async () => {
      const delayed: Array<any> = (await workflowQueue().getDelayed()).filter(
        (job: any) => {
          return job.name === id1;
        },
      );
      expect(delayed).toHaveLength(1);
      return { id: delayed[0].id, timestamp: delayed[0].timestamp };
    };

    const before: { id: string; timestamp: number } = await nextRun();
    await sleep(20);

    await forgetLastPass();
    const run: WorkflowScheduleReconcileRun =
      await WorkflowScheduleReconciler.reconcileIfDue();

    expect(run.result).toMatchObject({ kept: 1, registered: 0, removed: 0 });
    expect(await nextRun()).toEqual(before);
  });

  test("Valkey losing its data: every live schedule is put back when it reconnects, and fires again", async () => {
    addRow(id1);
    addRow(id2, { isEnabled: false });

    const checks: Array<{
      reason: string;
      done: Promise<WorkflowScheduleReconcileOutcome | null>;
    }> = [];
    const realCheck: typeof WorkflowScheduleReconciler.check =
      WorkflowScheduleReconciler.check.bind(WorkflowScheduleReconciler);
    jest
      .spyOn(WorkflowScheduleReconciler, "check")
      .mockImplementation((reason: string) => {
        const done: Promise<WorkflowScheduleReconcileOutcome | null> =
          realCheck(reason);
        checks.push({ reason, done });
        return done;
      });

    // A worker pod starts: its first check registers the schedule.
    WorkflowScheduleReconciler.start();
    expect(await checks[0]!.done).toBe(
      WorkflowScheduleReconcileOutcome.Reconciled,
    );
    expect(await schedules()).toEqual({ [id1]: [EVERY_SECOND] });

    // Valkey restarts without its data.
    await loseQueueData();
    expect(await schedules()).toEqual({});

    const client: any = await queueClient();
    const ready: Promise<void> = new Promise((r: () => void) => {
      client.once("ready", r);
    });
    client.disconnect(true);
    await ready;

    // The reconnect starts a check of its own.
    for (let waited: number = 0; waited < 50; waited++) {
      if (
        checks.some((check: { reason: string }) => {
          return check.reason === "Valkey reconnected";
        })
      ) {
        break;
      }
      await sleep(100);
    }
    const onReconnect: {
      done: Promise<WorkflowScheduleReconcileOutcome | null>;
    } = checks.find((check: { reason: string }) => {
      return check.reason === "Valkey reconnected";
    })!;
    expect(onReconnect).toBeDefined();
    expect(await onReconnect.done).toBe(
      WorkflowScheduleReconcileOutcome.Reconciled,
    );

    expect(await schedules()).toEqual({ [id1]: [EVERY_SECOND] });

    // And it fires again; the workflow that is off never does.
    await sleep(500);
    delete runs[id1];
    await sleep(2500);
    expect(runs[id1]).toBeGreaterThanOrEqual(1);
    expect(runs[id2]).toBeUndefined();
  });

  test("a reconnect that lost nothing reads one key, not the queue or the database", async () => {
    addRow(id1);
    WorkflowScheduleReconciler.start();
    await WorkflowScheduleReconciler.check("test: the startup check");
    expect(await schedules()).toEqual({ [id1]: [EVERY_SECOND] });

    reads.pages = 0;
    const readSet: jest.SpyInstance = jest.spyOn(
      workflowQueue(),
      "getRepeatableJobs",
    );

    const client: any = await queueClient();
    const ready: Promise<void> = new Promise((r: () => void) => {
      client.once("ready", r);
    });
    client.disconnect(true);
    await ready;
    await sleep(300);
    // Joins the reconnect's check if it still runs.
    expect(await WorkflowScheduleReconciler.check("test: after")).toBe(
      WorkflowScheduleReconcileOutcome.AlreadyReconciled,
    );

    expect(readSet).not.toHaveBeenCalled();
    expect(reads.pages).toBe(0);
    readSet.mockRestore();
    expect(await schedules()).toEqual({ [id1]: [EVERY_SECOND] });
  });

  test("Valkey losing its data with no reconnect: the next periodic check puts the schedules back", async () => {
    addRow(id1);
    addRow(id2);
    await WorkflowScheduleReconciler.reconcileIfDue();

    await loseQueueData();

    expect(await WorkflowScheduleReconciler.check("periodic check")).toBe(
      WorkflowScheduleReconcileOutcome.Reconciled,
    );
    expect(await schedules()).toEqual({
      [id1]: [EVERY_SECOND],
      [id2]: [EVERY_SECOND],
    });
  });

  test("every kind of change keeps the schedule right, and a pass after each agrees, changing nothing", async () => {
    // A pass after each change: it must find the queue already right.
    const passFindsNothingToDo: () => Promise<void> = async () => {
      await forgetLastPass();
      const run: WorkflowScheduleReconcileRun =
        await WorkflowScheduleReconciler.reconcileIfDue();
      expect(run.outcome).toBe(WorkflowScheduleReconcileOutcome.Reconciled);
      expect(run.result).toMatchObject({
        registered: 0,
        removed: 0,
        failed: 0,
      });
    };

    // Created.
    addRow(id1);
    await notify(id1);
    expect(await schedules()).toEqual({ [id1]: [EVERY_SECOND] });
    await passFindsNothingToDo();

    // Its cron edited.
    table.get(id1)!["triggerArguments"] = { schedule: NEW_YEAR };
    await notify(id1);
    expect(await schedules()).toEqual({ [id1]: [NEW_YEAR] });
    await passFindsNothingToDo();

    // Turned off, then on.
    table.get(id1)!["isEnabled"] = false;
    await notify(id1);
    expect(await schedules()).toEqual({});
    await passFindsNothingToDo();

    table.get(id1)!["isEnabled"] = true;
    await notify(id1);
    expect(await schedules()).toEqual({ [id1]: [NEW_YEAR] });
    await passFindsNothingToDo();

    // Archived, then unarchived.
    table.get(id1)!["isArchived"] = true;
    await notify(id1);
    expect(await schedules()).toEqual({});
    await passFindsNothingToDo();

    table.get(id1)!["isArchived"] = false;
    await notify(id1);
    expect(await schedules()).toEqual({ [id1]: [NEW_YEAR] });
    await passFindsNothingToDo();

    // Moved to another trigger, then back.
    table.get(id1)!["triggerId"] = ComponentID.Manual;
    await notify(id1);
    expect(await schedules()).toEqual({});
    await passFindsNothingToDo();

    table.get(id1)!["triggerId"] = ComponentID.Schedule;
    await notify(id1);
    expect(await schedules()).toEqual({ [id1]: [NEW_YEAR] });
    await passFindsNothingToDo();

    // Deleted.
    table.delete(id1);
    await notify(id1);
    expect(await schedules()).toEqual({});
    await passFindsNothingToDo();
  });

  test("a change the workflow service never heard of is put right by the next pass", async () => {
    addRow(id1);
    addRow(id2);
    await notify(id1);
    await notify(id2);

    // Saved while the workflow service could not be reached.
    table.get(id1)!["triggerArguments"] = { schedule: NEW_YEAR };
    table.delete(id2);
    addRow(id3);

    await forgetLastPass();
    const run: WorkflowScheduleReconcileRun =
      await WorkflowScheduleReconciler.reconcileIfDue();

    expect(run.result).toMatchObject({ registered: 2, removed: 1 });
    expect(await schedules()).toEqual({
      [id1]: [NEW_YEAR],
      [id3]: [EVERY_SECOND],
    });
    // The key a later save removes it by is the one now on the queue.
    const onQueue: Array<{ name: string; key: string }> =
      await workflowQueue().getRepeatableJobs();
    expect(table.get(id1)!["repeatableJobKey"]).toBe(
      onQueue.find((repeatable: { name: string }) => {
        return repeatable.name === id1;
      })!.key,
    );
  });
});
