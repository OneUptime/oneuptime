/*
 * KEEPING THE WORKFLOW QUEUE'S SCHEDULES IN STEP WITH THE WORKFLOW ROWS
 * (WorkflowScheduleReconciler, #12147).
 *
 * Every process used to register every scheduled workflow as it booted, one
 * at a time, each reading the queue's whole repeat set again: at 1,000
 * scheduled workflows a single pod boot sent Valkey about a million
 * commands and Postgres about 7,000 queries, and every pod of a rollout did
 * it. A pass now reads the repeat set once and the workflows a page at a
 * time, leaves what is already right untouched, and runs in one process at
 * a time, when it is due.
 *
 * Here the pass runs on an in-memory "database" behind the real services'
 * findBy (so the real keyset paging, forEachBatchByKeyset, pages it) and an
 * in-memory BullMQ repeat set behind the real Queue.putSchedule. The real
 * Valkey version, with the lock, the marker and reconnects, is
 * WorkflowScheduleReconcileRedis.test.ts.
 */

import QueueWorkflow from "../../../FeatureSet/Workflow/Services/QueueWorkflow";
import WorkflowScheduleReconciler, {
  WorkflowScheduleReconcileOutcome,
  WorkflowScheduleReconcileResult,
  WorkflowScheduleReconcileRun,
} from "../../../FeatureSet/Workflow/Services/WorkflowScheduleReconciler";
import { buildWorkflowRunJobData } from "../../../FeatureSet/Workflow/Utils/WorkflowRunJob";
import Queue, { QueueName } from "Common/Server/Infrastructure/Queue";
import Semaphore, {
  SemaphoreLockTimeoutError,
  SemaphoreMutex,
} from "Common/Server/Infrastructure/Semaphore";
import ProjectService from "Common/Server/Services/ProjectService";
import WorkflowLogService from "Common/Server/Services/WorkflowLogService";
import WorkflowService from "Common/Server/Services/WorkflowService";
import WorkflowVariableService from "Common/Server/Services/WorkflowVariableService";
import logger from "Common/Server/Utils/Logger";
import { PlanType } from "Common/Types/Billing/SubscriptionPlan";
import LIMIT_MAX from "Common/Types/Database/LimitMax";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import PositiveNumber from "Common/Types/PositiveNumber";
import ComponentID from "Common/Types/Workflow/ComponentID";

type Row = Record<string, unknown>;

// TypeORM's Raw(sqlGenerator, parameters): the generator is its getSql.
interface RawOperator {
  type?: unknown;
  getSql?: unknown;
  objectLiteralParameters?: Record<string, unknown>;
}

const PROJECT_ID: ObjectID = new ObjectID(
  "22222222-2222-4222-8222-222222222222",
);
const OTHER_PROJECT_ID: ObjectID = new ObjectID(
  "33333333-3333-4333-8333-333333333333",
);

const HOURLY: string = "0 * * * *";
const EVERY_FIVE_MINUTES: string = "*/5 * * * *";

// A workflow id that sorts by its number, as uuids sort in Postgres.
const workflowIdOf: (n: number) => string = (n: number): string => {
  return `${n.toString(16).padStart(8, "0")}-aaaa-4aaa-8aaa-aaaaaaaaaaaa`;
};

/*
 * The fake database. A query is read as the real services build it: plain
 * values are equality, and the Raw operators QueryHelper builds (greaterThan,
 * anyOfIds, isNull) are read from their SQL.
 */
const conditionMatches: (value: unknown, condition: unknown) => boolean = (
  value: unknown,
  condition: unknown,
): boolean => {
  const operator: RawOperator | null = condition as RawOperator | null;

  if (
    operator &&
    typeof operator === "object" &&
    operator.type === "raw" &&
    typeof operator.getSql === "function"
  ) {
    const sql: string = (operator.getSql as (alias: string) => string)("c");
    const parameter: unknown = Object.values(
      operator.objectLiteralParameters || {},
    )[0];

    if (sql === "(c IS NULL)") {
      return value === null || value === undefined;
    }

    if (sql.startsWith("(c > :")) {
      return String(value) > String(parameter);
    }

    if (sql.startsWith("(c = ANY(CAST(")) {
      return (parameter as Array<string>).includes(String(value));
    }

    throw new Error(`The fake database cannot read ${sql}`);
  }

  if (typeof condition === "boolean") {
    return value === condition;
  }

  return String(value) === String(condition);
};

interface FindArgs {
  query: Row;
  select?: Record<string, boolean>;
  sort?: Row;
  skip?: number;
  limit: number;
}

class FakeTable {
  public rows: Map<string, Row> = new Map<string, Row>();
  public queries: Array<FindArgs> = [];
  // Called before each query: a test can change a row between two of them.
  public beforeQuery: ((args: FindArgs) => void) | null = null;

  public find(args: FindArgs): Array<Row> {
    this.beforeQuery?.(args);
    this.queries.push(args);

    if (args.limit > LIMIT_MAX) {
      throw new Error(`A query asked for ${args.limit} rows`);
    }

    const found: Array<Row> = Array.from(this.rows.values())
      .filter((row: Row): boolean => {
        return Object.entries(args.query).every(
          ([column, condition]: [string, unknown]): boolean => {
            return conditionMatches(row[column], condition);
          },
        );
      })
      .sort((a: Row, b: Row): number => {
        return String(a["_id"]) < String(b["_id"]) ? -1 : 1;
      });

    const skip: number = args.skip || 0;

    return found.slice(skip, skip + args.limit).map((row: Row): Row => {
      // Only what was selected, as Postgres answers.
      const answer: Row = {
        _id: row["_id"],
        id: new ObjectID(row["_id"] as string),
      };

      for (const column of Object.keys(args.select || row)) {
        answer[column] = row[column];
      }

      return answer;
    });
  }
}

/*
 * BullMQ's repeat set, as the Workflow queue's BullMQ Queue answers for it.
 * A schedule's key is fixed by its name and pattern, as BullMQ's md5 of
 * them is.
 */
interface FakeRepeatable {
  key: string;
  name: string;
  pattern: string | null;
}

const keyOf: (name: string, pattern: string) => string = (
  name: string,
  pattern: string,
): string => {
  return `key:${name}:${pattern}`;
};

class FakeWorkflowQueue {
  public repeatables: Map<string, FakeRepeatable> = new Map<
    string,
    FakeRepeatable
  >();
  public markers: Map<string, string> = new Map<string, string>();
  public failAddFor: Set<string> = new Set<string>();

  public getRepeatableJobs: jest.Mock<Promise<Array<FakeRepeatable>>, []> =
    jest.fn(async (): Promise<Array<FakeRepeatable>> => {
      return Array.from(this.repeatables.values()).map(
        (repeatable: FakeRepeatable): FakeRepeatable => {
          return { ...repeatable };
        },
      );
    });

  public removeRepeatableByKey: jest.Mock<Promise<boolean>, [string]> = jest.fn(
    async (key: string): Promise<boolean> => {
      return this.repeatables.delete(key);
    },
  );

  public add: jest.Mock<Promise<JSONObject>, [string, JSONObject, JSONObject]> =
    jest.fn(
      async (
        name: string,
        data: JSONObject,
        opts: JSONObject,
      ): Promise<JSONObject> => {
        if (this.failAddFor.has(name)) {
          throw new Error("Valkey refused the add");
        }

        const pattern: string = (opts["repeat"] as { pattern: string }).pattern;
        const key: string = keyOf(name, pattern);

        this.repeatables.set(key, { key, name, pattern });

        return { name, data, opts, repeatJobKey: key };
      },
    );

  public markerClient: {
    exists: jest.Mock<Promise<number>, [string]>;
    set: jest.Mock<Promise<string>, [string, string, string, number]>;
  } = {
    exists: jest.fn(async (key: string): Promise<number> => {
      return this.markers.has(key) ? 1 : 0;
    }),
    set: jest.fn(
      async (
        key: string,
        value: string,
        _unit: string,
        _ms: number,
      ): Promise<string> => {
        this.markers.set(key, value);
        return "OK";
      },
    ),
  };

  public client: Promise<unknown> = Promise.resolve(this.markerClient);

  public patternsOf(name: string): Array<string | null> {
    return Array.from(this.repeatables.values())
      .filter((repeatable: FakeRepeatable): boolean => {
        return repeatable.name === name;
      })
      .map((repeatable: FakeRepeatable): string | null => {
        return repeatable.pattern;
      });
  }

  public put(name: string, pattern: string): string {
    const key: string = keyOf(name, pattern);
    this.repeatables.set(key, { key, name, pattern });
    return key;
  }
}

let workflows: FakeTable;
let variables: FakeTable;
let queue: FakeWorkflowQueue;
let keyWrites: Array<{ id: string; repeatableJobKey: unknown }>;
interface CurrentPlan {
  plan: PlanType | null;
  isSubscriptionUnpaid: boolean;
}

let createLog: jest.Mock<Promise<unknown>, []>;
let getCurrentPlan: jest.Mock<Promise<CurrentPlan>, [ObjectID]>;

const addWorkflow: (n: number, values?: Row) => string = (
  n: number,
  values?: Row,
): string => {
  const id: string = workflowIdOf(n);

  workflows.rows.set(id, {
    _id: id,
    projectId: PROJECT_ID,
    isEnabled: true,
    isArchived: false,
    triggerId: ComponentID.Schedule,
    triggerArguments: { schedule: HOURLY },
    repeatableJobKey: null,
    ...values,
  });

  return id;
};

// A workflow whose schedule is on the queue, as a save left it.
const addRegisteredWorkflow: (n: number, values?: Row) => string = (
  n: number,
  values?: Row,
): string => {
  const id: string = addWorkflow(n, values);
  const row: Row = workflows.rows.get(id)!;
  const schedule: string = (row["triggerArguments"] as { schedule: string })
    .schedule;

  row["repeatableJobKey"] = queue.put(id, schedule);
  return id;
};

let variableCount: number = 0;

const addVariable: (values: Row) => void = (values: Row): void => {
  variableCount++;
  const id: string = `${variableCount.toString(16).padStart(8, "0")}-bbbb-4bbb-8bbb-bbbbbbbbbbbb`;

  variables.rows.set(id, {
    _id: id,
    workflowId: null,
    projectId: PROJECT_ID,
    isSecret: false,
    ...values,
  });
};

const workflowPageQueries: () => Array<FindArgs> = (): Array<FindArgs> => {
  return workflows.queries.filter((args: FindArgs): boolean => {
    return args.query["triggerId"] === ComponentID.Schedule;
  });
};

const reconcile: (
  options?: Parameters<typeof WorkflowScheduleReconciler.reconcile>[0],
) => Promise<WorkflowScheduleReconcileResult> = (
  options?: Parameters<typeof WorkflowScheduleReconciler.reconcile>[0],
): Promise<WorkflowScheduleReconcileResult> => {
  return WorkflowScheduleReconciler.reconcile(options);
};

beforeEach(() => {
  workflows = new FakeTable();
  variables = new FakeTable();
  queue = new FakeWorkflowQueue();
  keyWrites = [];
  variableCount = 0;

  jest.spyOn(Queue, "getQueue").mockReturnValue(queue as never);

  jest.spyOn(WorkflowService, "findBy").mockImplementation((async (
    args: FindArgs,
  ): Promise<Array<Row>> => {
    return workflows.find(args);
  }) as never);

  jest
    .spyOn(WorkflowService, "updateColumnsByIdWithoutHooks")
    .mockImplementation((async (args: {
      id: ObjectID;
      data: Row;
      skipUpdateDateColumn?: boolean;
    }): Promise<void> => {
      expect(args.skipUpdateDateColumn).toBe(true);
      keyWrites.push({
        id: args.id.toString(),
        repeatableJobKey: args.data["repeatableJobKey"],
      });
      const row: Row | undefined = workflows.rows.get(args.id.toString());
      if (row) {
        Object.assign(row, args.data);
      }
    }) as never);

  jest.spyOn(WorkflowVariableService, "findBy").mockImplementation((async (
    args: FindArgs,
  ): Promise<Array<Row>> => {
    return variables.find(args);
  }) as never);

  createLog = jest.fn(async (): Promise<unknown> => {
    return {};
  });
  jest
    .spyOn(WorkflowLogService, "create")
    .mockImplementation(createLog as never);

  getCurrentPlan = jest.fn(
    async (_projectId: ObjectID): Promise<CurrentPlan> => {
      return { plan: null, isSubscriptionUnpaid: false };
    },
  );
  jest
    .spyOn(ProjectService, "getCurrentPlan")
    .mockImplementation(getCurrentPlan as never);

  jest.spyOn(logger, "info").mockImplementation((): void => {});
  jest.spyOn(logger, "warn").mockImplementation((): void => {});
  jest.spyOn(logger, "error").mockImplementation((): void => {});
  jest.spyOn(logger, "debug").mockImplementation((): void => {});
});

afterEach(() => {
  WorkflowScheduleReconciler.stop();
  jest.restoreAllMocks();
});

describe("a pass", () => {
  test("registers every live schedule that is missing, reading the repeat set once", async () => {
    const ids: Array<string> = [1, 2, 3].map((n: number): string => {
      return addWorkflow(n);
    });

    const result: WorkflowScheduleReconcileResult = await reconcile();

    expect(result).toMatchObject({
      live: 3,
      kept: 0,
      registered: 3,
      removed: 0,
      failed: 0,
      stopped: false,
    });
    expect(queue.getRepeatableJobs).toHaveBeenCalledTimes(1);

    for (const id of ids) {
      expect(queue.patternsOf(id)).toEqual([HOURLY]);
      // The key a save removes it by later.
      expect(workflows.rows.get(id)!["repeatableJobKey"]).toBe(
        keyOf(id, HOURLY),
      );
    }
  });

  test("leaves schedules already on the queue untouched: nothing removed, added or written", async () => {
    for (let n: number = 1; n <= 20; n++) {
      addRegisteredWorkflow(n);
    }

    const result: WorkflowScheduleReconcileResult = await reconcile();

    expect(result).toMatchObject({ live: 20, kept: 20, registered: 0 });
    expect(queue.getRepeatableJobs).toHaveBeenCalledTimes(1);
    expect(queue.removeRepeatableByKey).not.toHaveBeenCalled();
    expect(queue.add).not.toHaveBeenCalled();
    expect(keyWrites).toEqual([]);
    // An unchanged schedule is not even checked against the plan.
    expect(getCurrentPlan).not.toHaveBeenCalled();
    // Plain crons need no variables.
    expect(variables.queries).toEqual([]);
    expect(createLog).not.toHaveBeenCalled();
  });

  test("of N schedules reads the repeat set once and the workflows a page at a time", async () => {
    const n: number = 1234;

    for (let i: number = 1; i <= n; i++) {
      addRegisteredWorkflow(i);
    }

    const result: WorkflowScheduleReconcileResult = await reconcile();

    expect(result.kept).toBe(n);
    expect(queue.getRepeatableJobs).toHaveBeenCalledTimes(1);
    // 500 + 500 + 234: the short page is the last.
    expect(workflowPageQueries()).toHaveLength(
      Math.ceil(n / WorkflowScheduleReconciler.PAGE_SIZE),
    );
    // Nothing left to check again, so no other query.
    expect(workflows.queries).toHaveLength(workflowPageQueries().length);
  });

  test("registers schedules past the first 10,000 workflows (keyset paging, no LIMIT_MAX cap)", async () => {
    const n: number = LIMIT_MAX + 50;

    for (let i: number = 1; i <= n; i++) {
      addWorkflow(i);
    }

    const result: WorkflowScheduleReconcileResult = await reconcile();

    expect(result.live).toBe(n);
    expect(result.registered).toBe(n);
    expect(queue.patternsOf(workflowIdOf(n))).toEqual([HOURLY]);
    expect(queue.repeatables.size).toBe(n);

    for (const args of workflowPageQueries()) {
      expect(args.limit).toBeLessThanOrEqual(LIMIT_MAX);
    }
  });

  test("moves a schedule whose cron changed: the old one off, the new one on, its key saved", async () => {
    const id: string = addRegisteredWorkflow(1);
    const oldKey: string = keyOf(id, HOURLY);

    workflows.rows.get(id)!["triggerArguments"] = {
      schedule: EVERY_FIVE_MINUTES,
    };

    const result: WorkflowScheduleReconcileResult = await reconcile();

    expect(result).toMatchObject({ kept: 0, registered: 1 });
    expect(queue.removeRepeatableByKey).toHaveBeenCalledWith(oldKey);
    expect(queue.patternsOf(id)).toEqual([EVERY_FIVE_MINUTES]);
    expect(workflows.rows.get(id)!["repeatableJobKey"]).toBe(
      keyOf(id, EVERY_FIVE_MINUTES),
    );
  });

  test("follows a workflow's own variable: a changed value moves its schedule", async () => {
    const id: string = addWorkflow(1, {
      triggerArguments: { schedule: "{{local.variables.cron}}" },
    });
    addVariable({
      workflowId: new ObjectID(id),
      name: "cron",
      content: HOURLY,
    });

    await reconcile();
    expect(queue.patternsOf(id)).toEqual([HOURLY]);

    // The variable changes; nothing saves the workflow.
    for (const row of variables.rows.values()) {
      row["content"] = EVERY_FIVE_MINUTES;
    }

    const result: WorkflowScheduleReconcileResult = await reconcile();

    expect(result).toMatchObject({ registered: 1, kept: 0 });
    expect(queue.patternsOf(id)).toEqual([EVERY_FIVE_MINUTES]);
  });

  test("follows a global variable: every workflow that names it moves, in one query for the page", async () => {
    const ids: Array<string> = [1, 2, 3].map((n: number): string => {
      return addWorkflow(n, {
        triggerArguments: { schedule: "{{global.variables.cron}}" },
      });
    });
    const plain: string = addRegisteredWorkflow(4);
    addVariable({ name: "cron", content: HOURLY });
    // Another project's variable of the same name is not this one.
    addVariable({
      name: "cron",
      content: "0 0 * * *",
      projectId: OTHER_PROJECT_ID,
    });

    await reconcile();

    for (const id of ids) {
      expect(queue.patternsOf(id)).toEqual([HOURLY]);
    }
    expect(queue.patternsOf(plain)).toEqual([HOURLY]);
    // One query for the page's own variables, one for its projects' global ones.
    expect(variables.queries).toHaveLength(2);
  });

  test("takes off the schedules of workflows turned off, archived, deleted, moved to another trigger, or with no cron left", async () => {
    const live: string = addRegisteredWorkflow(1);
    const off: string = addRegisteredWorkflow(2);
    const archived: string = addRegisteredWorkflow(3);
    const deleted: string = addRegisteredWorkflow(4);
    const manual: string = addRegisteredWorkflow(5);
    const cleared: string = addRegisteredWorkflow(6);

    workflows.rows.get(off)!["isEnabled"] = false;
    workflows.rows.get(archived)!["isArchived"] = true;
    workflows.rows.delete(deleted);
    workflows.rows.get(manual)!["triggerId"] = ComponentID.Manual;
    workflows.rows.get(cleared)!["triggerArguments"] = {};

    const result: WorkflowScheduleReconcileResult = await reconcile();

    expect(result).toMatchObject({ live: 1, kept: 1, removed: 5, failed: 0 });
    expect(queue.patternsOf(live)).toEqual([HOURLY]);

    for (const id of [off, archived, deleted, manual, cleared]) {
      expect(queue.patternsOf(id)).toEqual([]);
    }

    // Their stored keys are cleared; a deleted row has none to clear.
    for (const id of [off, archived, manual, cleared]) {
      expect(workflows.rows.get(id)!["repeatableJobKey"]).toBeNull();
    }
    expect(
      keyWrites.some((write: { id: string }): boolean => {
        return write.id === deleted;
      }),
    ).toBe(false);
  });

  test("keeps the schedule of a workflow turned on after its page was read", async () => {
    const id: string = addRegisteredWorkflow(1, { isEnabled: false });

    // Turned on between the page and the check made right before removing.
    workflows.beforeQuery = (args: FindArgs): void => {
      if (args.query["_id"]) {
        workflows.rows.get(id)!["isEnabled"] = true;
      }
    };

    const result: WorkflowScheduleReconcileResult = await reconcile();

    expect(result.removed).toBe(0);
    expect(queue.patternsOf(id)).toEqual([HOURLY]);
  });

  test("leaves the queue's other repeatables alone", async () => {
    queue.put("unrelated-housekeeping", "* * * * *");
    const id: string = addRegisteredWorkflow(1);

    await reconcile();

    expect(queue.patternsOf("unrelated-housekeeping")).toEqual(["* * * * *"]);
    expect(queue.patternsOf(id)).toEqual([HOURLY]);
  });

  test("a schedule on the queue twice is put back once", async () => {
    const id: string = addRegisteredWorkflow(1);
    // A second registration, on a cron the workflow had before.
    queue.put(id, EVERY_FIVE_MINUTES);

    const result: WorkflowScheduleReconcileResult = await reconcile();

    expect(result.registered).toBe(1);
    expect(queue.patternsOf(id)).toEqual([HOURLY]);
  });

  test("a schedule whose cron does not resolve is left as it is, and nothing is written to the run log", async () => {
    // Registered on the hour while its variable resolved.
    const id: string = addWorkflow(1, {
      triggerArguments: { schedule: "{{local.variables.cron}}" },
    });
    workflows.rows.get(id)!["repeatableJobKey"] = queue.put(id, HOURLY);
    const missing: string = addWorkflow(2, {
      triggerArguments: { schedule: "not a cron" },
    });

    const result: WorkflowScheduleReconcileResult = await reconcile();

    expect(result).toMatchObject({ unresolved: 2, registered: 0, removed: 0 });
    // Its last good schedule goes on, as it always has.
    expect(queue.patternsOf(id)).toEqual([HOURLY]);
    expect(queue.patternsOf(missing)).toEqual([]);
    expect(createLog).not.toHaveBeenCalled();
  });

  test("a missing schedule of a project whose plan refuses runs is not registered, and nothing is written to the run log", async () => {
    const id: string = addWorkflow(1);
    getCurrentPlan.mockResolvedValue({
      plan: null,
      isSubscriptionUnpaid: true,
    });

    const result: WorkflowScheduleReconcileResult = await reconcile();

    expect(result).toMatchObject({ refused: 1, registered: 0 });
    expect(queue.patternsOf(id)).toEqual([]);
    expect(createLog).not.toHaveBeenCalled();
  });

  test("a project on the Free plan has none registered; one with runs left has its own", async () => {
    const free: string = addWorkflow(1);
    const paid: string = addWorkflow(2, { projectId: OTHER_PROJECT_ID });

    getCurrentPlan.mockImplementation(
      async (projectId: ObjectID): Promise<CurrentPlan> => {
        return {
          plan:
            projectId.toString() === PROJECT_ID.toString()
              ? PlanType.Free
              : PlanType.Growth,
          isSubscriptionUnpaid: false,
        };
      },
    );
    jest
      .spyOn(QueueWorkflow, "getMonthlyWorkflowRunCount")
      .mockResolvedValue(new PositiveNumber(3));

    const result: WorkflowScheduleReconcileResult = await reconcile();

    expect(result).toMatchObject({ refused: 1, registered: 1 });
    expect(queue.patternsOf(free)).toEqual([]);
    expect(queue.patternsOf(paid)).toEqual([HOURLY]);
  });

  test("checks each project's plan once in a pass", async () => {
    for (let n: number = 1; n <= 5; n++) {
      addWorkflow(n);
    }

    await reconcile();

    expect(getCurrentPlan).toHaveBeenCalledTimes(1);
  });

  test("registers what a save registers: the same run data, naming no person, one schedule per workflow id", async () => {
    const id: string = addWorkflow(1);

    await reconcile();

    expect(queue.add).toHaveBeenCalledTimes(1);
    const [name, data, opts] = queue.add.mock.calls[0]!;

    expect(name).toBe(id);
    expect(data).toEqual(
      buildWorkflowRunJobData({
        workflowId: id,
        workflowLogId: null,
        returnValues: {},
      }),
    );
    expect(Object.keys(data)).not.toContain("isTestRun");
    expect(Object.keys(data)).not.toContain("startedByUserId");
    expect(opts).toMatchObject({
      jobId: id,
      repeat: { pattern: HOURLY, jobId: id },
    });
  });

  test("one workflow that cannot be registered does not stop the others", async () => {
    const failing: string = addWorkflow(1);
    const fine: string = addWorkflow(2);
    queue.failAddFor.add(failing);

    const result: WorkflowScheduleReconcileResult = await reconcile();

    expect(result).toMatchObject({ registered: 1, failed: 1 });
    expect(queue.patternsOf(fine)).toEqual([HOURLY]);
  });

  test("stops at the next page when its lock is lost, and takes nothing off", async () => {
    for (let n: number = 1; n <= 3; n++) {
      addWorkflow(n);
    }
    const orphan: string = workflowIdOf(99);
    queue.put(orphan, HOURLY);

    let pages: number = 0;
    const result: WorkflowScheduleReconcileResult = await reconcile({
      pageSize: 1,
      keepLock: async (): Promise<boolean> => {
        pages++;
        return pages === 1;
      },
    });

    expect(result.stopped).toBe(true);
    expect(result.registered).toBe(1);
    // Another process may be running a pass now: what is left is its.
    expect(queue.patternsOf(orphan)).toEqual([HOURLY]);
  });
});

describe("a pass when it is due", () => {
  let lock: jest.Mock<Promise<SemaphoreMutex>, [Record<string, unknown>]>;
  let keepLock: jest.Mock<Promise<boolean>, [SemaphoreMutex]>;
  let release: jest.Mock<Promise<void>, [SemaphoreMutex]>;

  beforeEach(() => {
    lock = jest.fn(
      async (_options: Record<string, unknown>): Promise<SemaphoreMutex> => {
        return {} as SemaphoreMutex;
      },
    );
    keepLock = jest.fn(async (_mutex: SemaphoreMutex): Promise<boolean> => {
      return true;
    });
    release = jest.fn(async (_mutex: SemaphoreMutex): Promise<void> => {});

    jest.spyOn(Semaphore, "lock").mockImplementation(lock as never);
    jest.spyOn(Semaphore, "keepLock").mockImplementation(keepLock as never);
    jest.spyOn(Semaphore, "release").mockImplementation(release as never);
  });

  test("a release that already ran one reads its marker and nothing else", async () => {
    addRegisteredWorkflow(1);
    queue.markers.set(WorkflowScheduleReconciler.getMarkerKey(), "done");

    const run: WorkflowScheduleReconcileRun =
      await WorkflowScheduleReconciler.reconcileIfDue();

    expect(run.outcome).toBe(
      WorkflowScheduleReconcileOutcome.AlreadyReconciled,
    );
    expect(queue.markerClient.exists).toHaveBeenCalledTimes(1);
    expect(queue.getRepeatableJobs).not.toHaveBeenCalled();
    expect(workflows.queries).toEqual([]);
    expect(lock).not.toHaveBeenCalled();
  });

  test("runs one under the lock and leaves its marker, per release, for an hour", async () => {
    const id: string = addWorkflow(1);

    const run: WorkflowScheduleReconcileRun =
      await WorkflowScheduleReconciler.reconcileIfDue();

    expect(run.outcome).toBe(WorkflowScheduleReconcileOutcome.Reconciled);
    expect(run.result?.registered).toBe(1);
    expect(queue.patternsOf(id)).toEqual([HOURLY]);
    expect(lock).toHaveBeenCalledTimes(1);
    expect(lock.mock.calls[0]![0]).toMatchObject({
      acquireAttemptsLimit: 1,
      refreshInterval: 0,
      lockTimeout: WorkflowScheduleReconciler.LOCK_LEASE_MS,
    });
    expect(keepLock).toHaveBeenCalled();
    expect(release).toHaveBeenCalledTimes(1);

    expect(queue.markerClient.set).toHaveBeenCalledWith(
      WorkflowScheduleReconciler.getMarkerKey(),
      expect.any(String),
      "PX",
      WorkflowScheduleReconciler.RECONCILE_EVERY_MS,
    );
    expect(WorkflowScheduleReconciler.getMarkerKey()).toContain(
      QueueName.Workflow,
    );
  });

  test("another process holding the lock: nothing is read", async () => {
    addWorkflow(1);
    lock.mockRejectedValue(new SemaphoreLockTimeoutError("held"));

    const run: WorkflowScheduleReconcileRun =
      await WorkflowScheduleReconciler.reconcileIfDue();

    expect(run.outcome).toBe(WorkflowScheduleReconcileOutcome.Busy);
    expect(queue.getRepeatableJobs).not.toHaveBeenCalled();
    expect(workflows.queries).toEqual([]);
    expect(queue.markerClient.set).not.toHaveBeenCalled();
  });

  test("one finished while this process took the lock: not run again", async () => {
    addWorkflow(1);
    lock.mockImplementation(async (): Promise<SemaphoreMutex> => {
      queue.markers.set(WorkflowScheduleReconciler.getMarkerKey(), "done");
      return {} as SemaphoreMutex;
    });

    const run: WorkflowScheduleReconcileRun =
      await WorkflowScheduleReconciler.reconcileIfDue();

    expect(run.outcome).toBe(
      WorkflowScheduleReconcileOutcome.AlreadyReconciled,
    );
    expect(queue.getRepeatableJobs).not.toHaveBeenCalled();
    expect(release).toHaveBeenCalledTimes(1);
  });

  test("one that lost its lock leaves no marker, so the next check runs it again", async () => {
    addWorkflow(1);
    keepLock.mockResolvedValue(false);

    const run: WorkflowScheduleReconcileRun =
      await WorkflowScheduleReconciler.reconcileIfDue();

    expect(run.outcome).toBe(WorkflowScheduleReconcileOutcome.Stopped);
    expect(queue.markerClient.set).not.toHaveBeenCalled();
    expect(release).toHaveBeenCalledTimes(1);
  });

  test("a lock Valkey cannot give is an error for the check to log", async () => {
    lock.mockRejectedValue(new Error("Redis client is not connected"));

    await expect(WorkflowScheduleReconciler.reconcileIfDue()).rejects.toThrow(
      "Redis client is not connected",
    );
    expect(queue.getRepeatableJobs).not.toHaveBeenCalled();
  });
});

describe("checks", () => {
  test("every check asked for while one runs shares it", async () => {
    let finish: (run: WorkflowScheduleReconcileRun) => void = (): void => {};
    const due: jest.SpiedFunction<
      typeof WorkflowScheduleReconciler.reconcileIfDue
    > = jest
      .spyOn(WorkflowScheduleReconciler, "reconcileIfDue")
      .mockReturnValue(
        new Promise<WorkflowScheduleReconcileRun>(
          (resolve: (run: WorkflowScheduleReconcileRun) => void) => {
            finish = resolve;
          },
        ),
      );

    const first: Promise<WorkflowScheduleReconcileOutcome | null> =
      WorkflowScheduleReconciler.check("startup");
    const second: Promise<WorkflowScheduleReconcileOutcome | null> =
      WorkflowScheduleReconciler.check("Valkey reconnected");

    finish({ outcome: WorkflowScheduleReconcileOutcome.AlreadyReconciled });

    expect(await first).toBe(
      WorkflowScheduleReconcileOutcome.AlreadyReconciled,
    );
    expect(await second).toBe(
      WorkflowScheduleReconcileOutcome.AlreadyReconciled,
    );
    expect(due).toHaveBeenCalledTimes(1);

    // Once it is done, the next check runs one of its own.
    due.mockResolvedValue({
      outcome: WorkflowScheduleReconcileOutcome.AlreadyReconciled,
    });
    await WorkflowScheduleReconciler.check("periodic check");
    expect(due).toHaveBeenCalledTimes(2);
  });

  test("a check that fails is logged, and answers nothing", async () => {
    jest
      .spyOn(WorkflowScheduleReconciler, "reconcileIfDue")
      .mockRejectedValue(new Error("Valkey unreachable"));

    expect(await WorkflowScheduleReconciler.check("startup")).toBeNull();
    expect(logger.error).toHaveBeenCalled();
  });

  test("a process that does not keep the schedules does nothing when Valkey reconnects", async () => {
    const due: jest.SpiedFunction<
      typeof WorkflowScheduleReconciler.reconcileIfDue
    > = jest.spyOn(WorkflowScheduleReconciler, "reconcileIfDue");

    expect(WorkflowScheduleReconciler.isStarted()).toBe(false);
    await WorkflowScheduleReconciler.onQueueReconnected();

    expect(due).not.toHaveBeenCalled();
  });

  test("a process that keeps them checks at once when started and when Valkey reconnects, without waiting for the pass", async () => {
    let finish: (run: WorkflowScheduleReconcileRun) => void = (): void => {};
    const due: jest.SpiedFunction<
      typeof WorkflowScheduleReconciler.reconcileIfDue
    > = jest
      .spyOn(WorkflowScheduleReconciler, "reconcileIfDue")
      .mockReturnValue(
        new Promise<WorkflowScheduleReconcileRun>(
          (resolve: (run: WorkflowScheduleReconcileRun) => void) => {
            finish = resolve;
          },
        ),
      );

    WorkflowScheduleReconciler.start();
    expect(WorkflowScheduleReconciler.isStarted()).toBe(true);
    expect(due).toHaveBeenCalledTimes(1);

    // Starting twice starts nothing more.
    WorkflowScheduleReconciler.start();
    expect(due).toHaveBeenCalledTimes(1);

    finish({ outcome: WorkflowScheduleReconcileOutcome.Reconciled });
    await WorkflowScheduleReconciler.check("drain");

    // Returns while its pass is still running: other queues' crons are put back after it.
    due.mockReturnValue(
      new Promise<WorkflowScheduleReconcileRun>(() => {
        // Never finishes.
      }),
    );
    await WorkflowScheduleReconciler.onQueueReconnected();
    expect(due).toHaveBeenCalledTimes(2);
  });
});
