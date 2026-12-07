/*
 * Real Valkey + real BullMQ (see IncomingRequestCoalescingRedis.test.ts for
 * the local setup). The Workflow queue is renamed so parallel Jest workers
 * sharing one Valkey cannot touch each other's jobs. Only the database is
 * faked: an in-memory "workflow table" behind WorkflowService.
 *
 * The reconciler that keeps the queue in step with the rows when nothing is
 * saved (WorkflowScheduleReconciler, #12147) has tests of its own:
 * WorkflowScheduleReconciler.test.ts and WorkflowScheduleReconcileRedis.test.ts.
 */
jest.mock("Common/Server/Infrastructure/Queue", () => {
  const actual: {
    default: unknown;
    QueueName: Record<string, string>;
  } = jest.requireActual("Common/Server/Infrastructure/Queue");
  actual.QueueName["Workflow"] =
    `WorkflowScheduleLifecycleTest-${process.pid}-${Date.now()}`;
  return {
    __esModule: true,
    default: actual.default,
    QueueName: actual.QueueName,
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

jest.mock("Common/Server/Services/WorkflowService", () => {
  const pick: (row: Row | undefined) => Row | null = (row?: Row) => {
    return row ? { ...row, id: new ObjectID(row["_id"]) } : null;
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
    // Rows by id (QueryHelper.anyOfIds), or every row.
    findBy: async (a: { query: Row }) => {
      const ids: Array<string> | undefined = Object.values(
        a.query["_id"]?.objectLiteralParameters || {},
      )[0] as Array<string> | undefined;

      return [...table.values()]
        .filter((r: Row) => {
          return !ids || ids.includes(r["_id"]);
        })
        .map((r: Row) => {
          return pick(r);
        });
    },
    // The reconciler's pages: the rows its query names, by _id.
    forEachBatchByKeyset: async (a: {
      query: Row;
      onBatch: (batch: Array<Row>) => Promise<boolean | void>;
    }) => {
      const rows: Array<Row> = [...table.values()]
        .filter((r: Row) => {
          return Object.entries(a.query).every(([k, v]: [string, unknown]) => {
            return r[k] === v;
          });
        })
        .sort((x: Row, y: Row) => {
          return x["_id"] < y["_id"] ? -1 : 1;
        })
        .map((r: Row) => {
          return pick(r)!;
        });

      if (rows.length > 0) {
        await a.onBatch(rows);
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

const sent: Array<unknown> = [];
jest.mock("Common/Server/Utils/Response", () => {
  return {
    __esModule: true,
    default: {
      sendJsonObjectResponse: (_q: unknown, _r: unknown, o: unknown) => {
        sent.push(o);
      },
      sendErrorResponse: (_q: unknown, _r: unknown, e: unknown) => {
        sent.push(e);
      },
    },
  };
});

import QueueWorkflow from "../../../FeatureSet/Workflow/Services/QueueWorkflow";
import WorkflowScheduleReconciler, {
  WorkflowScheduleReconcileOutcome,
  WorkflowScheduleReconcileResult,
} from "../../../FeatureSet/Workflow/Services/WorkflowScheduleReconciler";
import WorkflowAPI from "../../../FeatureSet/Workflow/API/Workflow";
import WorkflowService from "Common/Server/Services/WorkflowService";

const EVERY_SECOND: string = "* * * * * *";
const sleep: (ms: number) => Promise<void> = (ms: number) => {
  return new Promise((r: () => void) => {
    setTimeout(r, ms);
  });
};

const repeatableNames: () => Promise<Array<string>> = async () => {
  return (await Queue.getQueue(QueueName.Workflow).getRepeatableJobs()).map(
    (j: { name: string }) => {
      return j.name;
    },
  );
};

const delayedFor: (id: string) => Promise<number> = async (id: string) => {
  const jobs: Array<{ name: string }> = await Queue.getQueue(
    QueueName.Workflow,
  ).getDelayed();
  return jobs.filter((j: { name: string }) => {
    return j.name === id;
  }).length;
};

const addRow: (id: string, over?: Row) => Row = (id: string, over?: Row) => {
  const row: Row = {
    _id: id,
    projectId: new ObjectID("22222222-2222-4222-8222-222222222222"),
    isEnabled: true,
    isArchived: false,
    triggerId: ComponentID.Schedule,
    triggerArguments: { schedule: EVERY_SECOND },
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

const id1: string = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
const id2: string = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";

// Valkey lost its data: the queue's, and the marker the last pass left.
const loseQueueData: () => Promise<void> = async () => {
  await Queue.getQueue(QueueName.Workflow).obliterate({ force: true });
  const client: any = await Queue.getQueue(QueueName.Workflow).client;
  await client.del(WorkflowScheduleReconciler.getMarkerKey());
};

describe("Workflow schedule lifecycle (real Valkey)", () => {
  const runs: Record<string, number> = {};
  let worker: ReturnType<typeof QueueWorker.getWorker> | null = null;

  beforeAll(async () => {
    // The reconciler's lock is taken in the cache's Valkey.
    await Redis.connect();

    const trigger: TriggerCode = Components[
      ComponentID.Schedule
    ] as TriggerCode;
    trigger.scheduleWorkflow = QueueWorkflow.addWorkflowToQueue;
    trigger.removeWorkflow = QueueWorkflow.removeWorkflow;

    // As ComponentCodeAPI.init sets it in every process.
    Queue.setReconnectHandler(QueueName.Workflow, async () => {
      await WorkflowScheduleReconciler.onQueueReconnected();
    });

    // As a started server does: its workers take jobs (QueueWorker).
    QueueWorker.startProcessingJobs();

    worker = QueueWorker.getWorker(
      QueueName.Workflow,
      async (job: { name: string }) => {
        runs[job.name] = (runs[job.name] || 0) + 1;
      },
      { concurrency: 5 },
    );
    await Queue.getQueue(QueueName.Workflow).obliterate({ force: true });
  });

  beforeEach(async () => {
    table.clear();
    sent.length = 0;
    for (const k of Object.keys(runs)) {
      delete runs[k];
    }
    await loseQueueData();
  });

  afterEach(() => {
    WorkflowScheduleReconciler.stop();
  });

  afterAll(async () => {
    // Open connections would keep the Jest worker from exiting.
    await worker?.close();
    await loseQueueData();
    await Queue.getQueue(QueueName.Workflow).close();
    await Redis.disconnect();
  });

  test("A: schedule -> manual removes the repeatable; no run after the next boundary", async () => {
    addRow(id1);
    await notify(id1);
    expect(await repeatableNames()).toContain(id1);

    table.get(id1)!["triggerId"] = ComponentID.Manual;
    table.get(id1)!["triggerArguments"] = {};
    await notify(id1);

    expect(await repeatableNames()).not.toContain(id1);
    expect(await delayedFor(id1)).toBe(0);
    await sleep(500);
    delete runs[id1];
    await sleep(2500);
    expect(runs[id1]).toBeUndefined();
  });

  test("C: deleting a scheduled workflow removes repeatable and next delayed job", async () => {
    addRow(id1);
    await notify(id1);
    expect(await repeatableNames()).toContain(id1);

    table.delete(id1); // the hard delete, then onDeleteSuccess -> notify
    await notify(id1);

    expect(table.has(id1)).toBe(false);
    expect(await repeatableNames()).not.toContain(id1);
    expect(await delayedFor(id1)).toBe(0);
    expect(sent[sent.length - 1]).toEqual({ status: "Workflow not found" });
    /*
     * A second boundary can pass between the schedule and the delete: that
     * run was due while the workflow still existed, so it is let finish.
     * Count only what runs once the delete is done.
     */
    await sleep(500);
    delete runs[id1];
    await sleep(2500);
    expect(runs[id1]).toBeUndefined();
  });

  test("D: a reconcile pass removes orphans, keeps valid and unrelated repeatables", async () => {
    addRow(id1); // valid
    await notify(id1);

    // orphan from an older version: repeatable whose workflow is gone
    await Queue.addJob(
      QueueName.Workflow,
      id2,
      id2,
      { workflowId: id2 },
      { scheduleAt: EVERY_SECOND },
    );
    // unrelated, non-workflow-id repeatable
    await Queue.addJob(
      QueueName.Workflow,
      "unrelated-housekeeping",
      "unrelated-housekeeping",
      {},
      { scheduleAt: EVERY_SECOND },
    );
    // a one-off delayed job for the orphan must survive
    await Queue.getQueue(QueueName.Workflow).add(
      id2,
      { workflowId: id2 },
      { delay: 60000 },
    );

    const before: Array<string> = await repeatableNames();
    expect(before).toEqual(
      expect.arrayContaining([id1, id2, "unrelated-housekeeping"]),
    );

    const result: WorkflowScheduleReconcileResult =
      await WorkflowScheduleReconciler.reconcile();
    expect(result).toMatchObject({
      live: 1,
      kept: 1,
      registered: 0,
      removed: 1,
      failed: 0,
    });

    const after: Array<string> = await repeatableNames();
    expect(after).toContain(id1);
    expect(after).toContain("unrelated-housekeeping");
    expect(after).not.toContain(id2);

    // the orphan's one-off delayed job (Sleep/resume style) is not a schedule
    expect(await delayedFor(id2)).toBeGreaterThanOrEqual(1);
  });

  test("F: a workflow changed to Manual while its schedule is being registered ends with no repeatable and no stored key", async () => {
    addRow(id1);
    const realAddJob: typeof Queue.addJob = Queue.addJob.bind(Queue);
    const spy: jest.SpyInstance = jest
      .spyOn(Queue, "addJob")
      .mockImplementationOnce(
        async (...args: Parameters<typeof Queue.addJob>) => {
          const job: Awaited<ReturnType<typeof Queue.addJob>> =
            await realAddJob(...args);
          // the save lands after the queue add, before the final check
          table.get(id1)!["triggerId"] = ComponentID.Manual;
          table.get(id1)!["triggerArguments"] = {};
          return job;
        },
      );

    await QueueWorkflow.addWorkflowToQueue(
      { workflowId: new ObjectID(id1), returnValues: {}, callChain: [] } as any,
      EVERY_SECOND,
    );
    spy.mockRestore();

    expect(await repeatableNames()).not.toContain(id1);
    expect(table.get(id1)!["repeatableJobKey"] ?? null).toBeNull();
  });

  test("G: a registration of an old cron is not current once the workflow has another", async () => {
    addRow(id1);
    const id: ObjectID = new ObjectID(id1);
    expect(await QueueWorkflow.isScheduleCurrent(id, EVERY_SECOND)).toBe(true);

    table.get(id1)!["triggerArguments"] = { schedule: "*/5 * * * * *" };
    expect(await QueueWorkflow.isScheduleCurrent(id, EVERY_SECOND)).toBe(false);
    expect(await QueueWorkflow.isScheduleCurrent(id, "*/5 * * * * *")).toBe(
      true,
    );
    expect(await QueueWorkflow.isScheduleCurrent(id)).toBe(true);
  });

  /*
   * Kill the connection server-side; ioredis reconnects, and the Workflow
   * queue's reconnect handler has this process check whether a pass is due
   * (no process replays the schedules it registered itself any more: with
   * each doing so, a Valkey restart re-added every schedule once per
   * process). Answers what that check came to.
   */
  const reconnect: () => Promise<WorkflowScheduleReconcileOutcome | null> =
    async () => {
      const realCheck: typeof WorkflowScheduleReconciler.check =
        WorkflowScheduleReconciler.check.bind(WorkflowScheduleReconciler);
      const onReconnect: {
        done: Promise<WorkflowScheduleReconcileOutcome | null> | null;
      } = { done: null };
      const spy: jest.SpyInstance = jest
        .spyOn(WorkflowScheduleReconciler, "check")
        .mockImplementation((reason: string) => {
          const done: Promise<WorkflowScheduleReconcileOutcome | null> =
            realCheck(reason);
          if (reason === "Valkey reconnected") {
            onReconnect.done = done;
          }
          return done;
        });

      try {
        const client: any = await Queue.getQueue(QueueName.Workflow).client;
        const ready: Promise<void> = new Promise((r: () => void) => {
          client.once("ready", r);
        });
        client.disconnect(true);
        await ready;

        for (let waited: number = 0; waited < 50; waited++) {
          if (onReconnect.done) {
            break;
          }
          await sleep(100);
        }
      } finally {
        spy.mockRestore();
      }

      expect(onReconnect.done).not.toBeNull();
      return await onReconnect.done!;
    };

  // A process that works the queue, as it starts: it runs the first pass.
  const startKeepingSchedules: () => Promise<void> = async () => {
    WorkflowScheduleReconciler.start();
    expect(await WorkflowScheduleReconciler.check("test: startup")).toBe(
      WorkflowScheduleReconcileOutcome.Reconciled,
    );
  };

  const patternsOf: (id: string) => Promise<Array<string | null>> = async (
    id: string,
  ) => {
    return (await Queue.getQueue(QueueName.Workflow).getRepeatableJobs())
      .filter((r: { name: string }) => {
        return r.name === id;
      })
      .map((r: { pattern?: string | null }) => {
        return r.pattern || null;
      });
  };

  test("H: a schedule removed by a delete is not resurrected on reconnect", async () => {
    await startKeepingSchedules();
    addRow(id1);
    await notify(id1);
    table.delete(id1);
    await notify(id1);

    // Valkey kept its data: the pass's marker says nothing is due.
    expect(await reconnect()).toBe(
      WorkflowScheduleReconcileOutcome.AlreadyReconciled,
    );
    expect(await repeatableNames()).not.toContain(id1);

    // Valkey lost it: a pass reads the rows, where the workflow is gone.
    await loseQueueData();
    expect(await reconnect()).toBe(WorkflowScheduleReconcileOutcome.Reconciled);
    expect(await repeatableNames()).not.toContain(id1);
  });

  test("I: a schedule another pod removed is not re-added by the pod that registered it", async () => {
    await startKeepingSchedules();
    addRow(id1);
    await notify(id1); // this process registers it
    // another pod: persisted state changes and the repeatable goes
    table.get(id1)!["triggerId"] = ComponentID.Manual;
    const q: any = Queue.getQueue(QueueName.Workflow);
    for (const r of await q.getRepeatableJobs()) {
      await q.removeRepeatableByKey(r.key);
    }

    await reconnect();
    expect(await repeatableNames()).not.toContain(id1);

    await loseQueueData();
    expect(await reconnect()).toBe(WorkflowScheduleReconcileOutcome.Reconciled);
    expect(await repeatableNames()).not.toContain(id1);
  });

  test("J: a stale cron is not restored when the workflow now has another", async () => {
    await startKeepingSchedules();
    addRow(id1);
    await notify(id1); // this process registers EVERY_SECOND
    table.get(id1)!["triggerArguments"] = { schedule: "0 0 1 1 *" };
    const q: any = Queue.getQueue(QueueName.Workflow);
    for (const r of await q.getRepeatableJobs()) {
      await q.removeRepeatableByKey(r.key);
    }
    // another pod registered the new cron
    await q.add(id1, {}, { repeat: { pattern: "0 0 1 1 *", jobId: id1 } });

    await reconnect();
    expect(await patternsOf(id1)).toEqual(["0 0 1 1 *"]);

    // Valkey lost it all: the pass registers the new cron, not the old.
    await loseQueueData();
    expect(await reconnect()).toBe(WorkflowScheduleReconcileOutcome.Reconciled);
    expect(await patternsOf(id1)).toEqual(["0 0 1 1 *"]);
  });

  test("K: a schedule that is still wanted is re-added after Valkey lost it", async () => {
    await startKeepingSchedules();
    addRow(id1);
    await notify(id1);

    await loseQueueData();
    expect(await repeatableNames()).not.toContain(id1);

    expect(await reconnect()).toBe(WorkflowScheduleReconcileOutcome.Reconciled);
    expect(await patternsOf(id1)).toEqual([EVERY_SECOND]);
  });

  test("L: a pass that cannot read the workflows when Valkey comes back runs again at the next check", async () => {
    await startKeepingSchedules();
    addRow(id1);
    await notify(id1);
    await loseQueueData();

    const pages: jest.SpyInstance = jest
      .spyOn(WorkflowService, "forEachBatchByKeyset")
      .mockRejectedValueOnce(new Error("database unreachable"));

    try {
      // The check fails, and leaves no marker.
      expect(await reconnect()).toBeNull();
      expect(await repeatableNames()).not.toContain(id1);

      // The next one, a minute later, puts it back.
      expect(await WorkflowScheduleReconciler.check("periodic check")).toBe(
        WorkflowScheduleReconcileOutcome.Reconciled,
      );
      expect(await patternsOf(id1)).toEqual([EVERY_SECOND]);
    } finally {
      pages.mockRestore();
    }
  });

  test("N: a process that does not work the queue does nothing when Valkey comes back", async () => {
    addRow(id1);
    await notify(id1);
    await loseQueueData();

    // Not started: an api-role process (DISABLE_QUEUE_WORKERS=true).
    const client: any = await Queue.getQueue(QueueName.Workflow).client;
    const ready: Promise<void> = new Promise((r: () => void) => {
      client.once("ready", r);
    });
    client.disconnect(true);
    await ready;
    await sleep(500);

    // Neither replays what it registered nor runs a pass: a worker does.
    expect(await repeatableNames()).not.toContain(id1);
  });

  test("M: a reconcile that fails still answers the save and runs the trigger's update", async () => {
    addRow(id1);
    const spy: jest.SpyInstance = jest
      .spyOn(QueueWorkflow, "reconcileSchedule")
      .mockRejectedValueOnce(new Error("valkey unreachable"));
    await notify(id1);
    spy.mockRestore();
    expect(sent[sent.length - 1]).toEqual({ status: "Updated" });
    expect(await repeatableNames()).toContain(id1);
  });
});
