/*
 * A SAVED VARIABLE MOVES THE SCHEDULES THAT NAME IT (#12481), on a real
 * Valkey and real BullMQ.
 *
 * WorkflowVariableService's hooks run for real, and so does everything
 * after them: WorkflowScheduleVariables finds the schedules that name the
 * variable, and the workflow service's update (WorkflowAPI.updateWorkflow,
 * called here in-process where a save calls it over HTTP) resolves the
 * cron again and puts the schedule on the Workflow queue. The test reads
 * the repeatables BullMQ holds. Only the database is faked: in-memory
 * workflow and variable tables behind WorkflowService and
 * WorkflowVariableService's reads.
 *
 * The Workflow queue is renamed so parallel Jest workers sharing one Valkey
 * cannot touch each other's jobs. Locally, a disposable Valkey:
 *
 *   docker run -d --rm -p 16379:6379 valkey/valkey:9.1-alpine
 *   VALKEY_HOST=localhost VALKEY_PORT=16379 \
 *     npx jest Tests/FeatureSet/Workflow/WorkflowScheduleVariablesRedis.test.ts
 */
jest.mock("Common/Server/Infrastructure/Queue", () => {
  const actual: {
    default: unknown;
    QueueName: Record<string, string>;
  } = jest.requireActual("Common/Server/Infrastructure/Queue");
  actual.QueueName["Workflow"] =
    `WorkflowScheduleVariablesTest-${process.pid}-${Date.now()}`;
  return {
    __esModule: true,
    default: actual.default,
    QueueName: actual.QueueName,
  };
});

import ObjectID from "Common/Types/ObjectID";
import ComponentID from "Common/Types/Workflow/ComponentID";
import WorkflowStatus from "Common/Types/Workflow/WorkflowStatus";
import Queue, { QueueName } from "Common/Server/Infrastructure/Queue";
import Redis from "Common/Server/Infrastructure/Redis";
import Components from "Common/Server/Types/Workflow/Components/Index";
import TriggerCode from "Common/Server/Types/Workflow/TriggerCode";

type Row = Record<string, any>;
const workflows: Map<string, Row> = new Map();
const variables: Map<string, Row> = new Map();

// The workflows the variables' hooks asked the workflow service to update.
const notified: Array<string> = [];
const notifyHook: { current: (id: ObjectID) => Promise<void> } = {
  current: async () => {},
};

jest.mock("Common/Server/Services/WorkflowService", () => {
  const pick: (row: Row | undefined) => Row | null = (row?: Row) => {
    return row ? { ...row, id: new ObjectID(row["_id"]) } : null;
  };
  const sameValue: (a: unknown, b: unknown) => boolean = (
    a: unknown,
    b: unknown,
  ) => {
    return a instanceof ObjectID || b instanceof ObjectID
      ? String(a) === String(b)
      : a === b;
  };
  const service: Record<string, unknown> = {
    findOneById: async (a: { id: ObjectID }) => {
      return pick(workflows.get(a.id.toString()));
    },
    findOneBy: async (a: { query: Row }) => {
      const row: Row | undefined = workflows.get(a.query["_id"]);
      return row && row["triggerId"] === a.query["triggerId"]
        ? pick(row)
        : null;
    },
    // The project's scheduled workflows that are on: every key, its value.
    findBy: async (a: { query: Row; limit: number }) => {
      return [...workflows.values()]
        .filter((r: Row) => {
          return Object.entries(a.query).every(([k, v]: [string, unknown]) => {
            return sameValue(r[k], v);
          });
        })
        .slice(0, a.limit)
        .map((r: Row) => {
          return pick(r);
        });
    },
    updateOneById: async (a: { id: ObjectID; data: Row }) => {
      const row: Row | undefined = workflows.get(a.id.toString());
      if (row) {
        Object.assign(row, a.data);
      }
    },
    updateColumnsByIdWithoutHooks: async (a: { id: ObjectID; data: Row }) => {
      const row: Row | undefined = workflows.get(a.id.toString());
      if (row) {
        Object.assign(row, a.data);
      }
    },
    // A save's call to the workflow service: here, its handler in-process.
    notifyWorkflowService: async (id: ObjectID) => {
      notified.push(id.toString());
      await notifyHook.current(id);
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

const runLogs: Array<Row> = [];
jest.mock("Common/Server/Services/WorkflowLogService", () => {
  return {
    __esModule: true,
    default: {
      create: async (a: { data: Row }) => {
        runLogs.push(a.data);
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
jest.mock("Common/Server/Utils/Response", () => {
  return {
    __esModule: true,
    default: {
      sendJsonObjectResponse: () => {
        return undefined;
      },
      sendErrorResponse: () => {
        return undefined;
      },
    },
  };
});

import QueueWorkflow from "../../../FeatureSet/Workflow/Services/QueueWorkflow";
import WorkflowAPI from "../../../FeatureSet/Workflow/API/Workflow";
import WorkflowVariableService from "Common/Server/Services/WorkflowVariableService";

const PROJECT: ObjectID = new ObjectID("22222222-2222-4222-8222-222222222222");
const OTHER_PROJECT: ObjectID = new ObjectID(
  "33333333-3333-4333-8333-333333333333",
);

const W1: string = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
const W2: string = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
const W3: string = "cccccccc-cccc-4ccc-8ccc-cccccccccccc";
const W4: string = "dddddddd-dddd-4ddd-8ddd-dddddddddddd";
const W5: string = "eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee";
const W6: string = "ffffffff-ffff-4fff-8fff-ffffffffffff";

const V1: string = "a1a1a1a1-a1a1-4a1a-8a1a-a1a1a1a1a1a1";
const V2: string = "b2b2b2b2-b2b2-4b2b-8b2b-b2b2b2b2b2b2";
const V3: string = "c3c3c3c3-c3c3-4c3c-8c3c-c3c3c3c3c3c3";

interface VariableHooks {
  onCreateSuccess: (
    onCreate: unknown,
    createdItem: unknown,
  ) => Promise<unknown>;
  onUpdateSuccess: (
    onUpdate: unknown,
    ids: Array<ObjectID>,
  ) => Promise<unknown>;
  onDeleteSuccess: (
    onDelete: unknown,
    ids: Array<ObjectID>,
  ) => Promise<unknown>;
}

const hooks: VariableHooks =
  WorkflowVariableService as unknown as VariableHooks;

const addWorkflow: (id: string, over: Row) => Row = (id: string, over: Row) => {
  const row: Row = {
    _id: id,
    projectId: PROJECT,
    isEnabled: true,
    isArchived: false,
    triggerId: ComponentID.Schedule,
    ...over,
  };
  workflows.set(id, row);
  return row;
};

const addVariable: (id: string, over: Row) => Row = (id: string, over: Row) => {
  const row: Row = {
    _id: id,
    projectId: PROJECT,
    isSecret: false,
    ...over,
  };
  variables.set(id, row);
  return row;
};

// The variable table's reads: by id, a workflow's own, or a project's.
const readVariables: (read: { query: Row }) => Array<Row> = (read: {
  query: Row;
}) => {
  const query: Row = read.query;
  const rows: Array<Row> = [...variables.values()];
  let found: Array<Row>;

  if (query["_id"]) {
    const ids: Array<string> = Object.values(
      query["_id"].objectLiteralParameters || {},
    )[0] as Array<string>;
    found = rows.filter((r: Row) => {
      return ids.includes(r["_id"]);
    });
  } else if (query["workflowId"] instanceof ObjectID) {
    found = rows.filter((r: Row) => {
      return r["workflowId"]?.toString() === query["workflowId"].toString();
    });
  } else {
    found = rows.filter((r: Row) => {
      return (
        !r["workflowId"] &&
        r["projectId"].toString() === query["projectId"].toString()
      );
    });
  }

  return found.map((r: Row) => {
    return { ...r, id: new ObjectID(r["_id"]) };
  });
};

// What a save of the workflow does.
const saveWorkflow: (id: string) => Promise<void> = async (id: string) => {
  await new WorkflowAPI().updateWorkflow(
    { params: { workflowId: id } } as any,
    {} as any,
  );
};

const changeVariable: (id: string, data: Row) => Promise<void> = async (
  id: string,
  data: Row,
) => {
  Object.assign(variables.get(id)!, data);
  await hooks.onUpdateSuccess.call(
    WorkflowVariableService,
    {
      updateBy: { query: { _id: id }, data: data, props: { isRoot: true } },
      carryForward: null,
    },
    [new ObjectID(id)],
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

describe("A saved workflow variable moves the schedules that name it (real Valkey, #12481)", () => {
  beforeAll(async () => {
    await Redis.connect();

    const trigger: TriggerCode = Components[
      ComponentID.Schedule
    ] as TriggerCode;
    trigger.scheduleWorkflow = QueueWorkflow.addWorkflowToQueue;
    trigger.removeWorkflow = QueueWorkflow.removeWorkflow;

    notifyHook.current = async (id: ObjectID) => {
      await saveWorkflow(id.toString());
    };

    await Queue.getQueue(QueueName.Workflow).obliterate({ force: true });
  });

  beforeEach(async () => {
    workflows.clear();
    variables.clear();
    notified.length = 0;
    runLogs.length = 0;
    jest
      .spyOn(WorkflowVariableService, "findBy")
      .mockImplementation(async (read: any) => {
        return readVariables(read) as any;
      });
    await Queue.getQueue(QueueName.Workflow).obliterate({ force: true });
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  afterAll(async () => {
    await Queue.getQueue(QueueName.Workflow).obliterate({ force: true });
    await Queue.getQueue(QueueName.Workflow).close();
    await Redis.disconnect();
  });

  test("a workflow's own variable changed: its schedule moves to the new cron, without the workflow being saved", async () => {
    addVariable(V1, {
      name: "cron",
      content: "0 * * * *",
      workflowId: new ObjectID(W1),
    });
    addWorkflow(W1, {
      triggerArguments: { schedule: "{{local.variables.cron}}" },
    });
    await saveWorkflow(W1);
    expect(await patternsOf(W1)).toEqual(["0 * * * *"]);

    await changeVariable(V1, { content: "30 * * * *" });

    expect(notified).toEqual([W1]);
    // The old cron is taken off: one repeatable, on the new cron.
    expect(await patternsOf(W1)).toEqual(["30 * * * *"]);
  });

  test("a global variable changed: every live scheduled workflow of the project that names it moves, and no other", async () => {
    addVariable(V1, { name: "cron", content: "0 * * * *" });
    addVariable(V2, { name: "other", content: "15 * * * *" });
    addVariable(V3, {
      name: "cron",
      content: "45 * * * *",
      projectId: OTHER_PROJECT,
    });

    addWorkflow(W1, {
      triggerArguments: { schedule: "{{global.variables.cron}}" },
    });
    addWorkflow(W2, {
      triggerArguments: { schedule: "{{ global.variables.cron }}" },
    });
    addWorkflow(W3, {
      triggerArguments: { schedule: "{{global.variables.other}}" },
    });
    addWorkflow(W4, {
      triggerArguments: { schedule: "{{global.variables.cron}}" },
      projectId: OTHER_PROJECT,
    });
    addWorkflow(W5, {
      triggerArguments: { schedule: "{{global.variables.cron}}" },
      isEnabled: false,
    });
    addWorkflow(W6, {
      triggerArguments: { schedule: "{{global.variables.cron}}" },
      isArchived: true,
    });

    for (const id of [W1, W2, W3, W4, W5, W6]) {
      await saveWorkflow(id);
    }

    expect(await patternsOf(W1)).toEqual(["0 * * * *"]);
    expect(await patternsOf(W4)).toEqual(["45 * * * *"]);

    await changeVariable(V1, { content: "5 * * * *" });

    expect([...notified].sort()).toEqual([W1, W2].sort());
    expect(await patternsOf(W1)).toEqual(["5 * * * *"]);
    expect(await patternsOf(W2)).toEqual(["5 * * * *"]);
    // Another variable, another project's, a workflow that is off or archived.
    expect(await patternsOf(W3)).toEqual(["15 * * * *"]);
    expect(await patternsOf(W4)).toEqual(["45 * * * *"]);
    expect(await patternsOf(W5)).toEqual([]);
    expect(await patternsOf(W6)).toEqual([]);
  });

  test("a variable created: a schedule that named it before it was there goes on the queue", async () => {
    addWorkflow(W1, {
      triggerArguments: { schedule: "{{global.variables.cron}}" },
    });
    await saveWorkflow(W1);
    expect(await patternsOf(W1)).toEqual([]);

    const created: Row = addVariable(V1, {
      name: "cron",
      content: "0 * * * *",
    });
    await hooks.onCreateSuccess.call(
      WorkflowVariableService,
      {
        createBy: { data: created, props: { isRoot: true } },
        carryForward: null,
      },
      { ...created, id: new ObjectID(V1) },
    );

    expect(notified).toEqual([W1]);
    expect(await patternsOf(W1)).toEqual(["0 * * * *"]);
  });

  test("a variable deleted leaves the schedule as it is, and the next save of the workflow says why in its run log", async () => {
    addVariable(V1, {
      name: "cron",
      content: "0 * * * *",
      workflowId: new ObjectID(W1),
    });
    addWorkflow(W1, {
      triggerArguments: { schedule: "{{local.variables.cron}}" },
    });
    await saveWorkflow(W1);
    expect(await patternsOf(W1)).toEqual(["0 * * * *"]);

    variables.delete(V1);
    await hooks.onDeleteSuccess.call(
      WorkflowVariableService,
      {
        deleteBy: { query: { _id: V1 }, props: { isRoot: true } },
        carryForward: null,
      },
      [new ObjectID(V1)],
    );

    expect(notified).toEqual([]);
    expect(await patternsOf(W1)).toEqual(["0 * * * *"]);
    expect(runLogs).toEqual([]);

    await saveWorkflow(W1);

    expect(await patternsOf(W1)).toEqual(["0 * * * *"]);
    expect(runLogs).toHaveLength(1);
    expect(runLogs[0]!["workflowStatus"]).toBe(WorkflowStatus.NotScheduled);
    expect(runLogs[0]!["logs"]).toContain("could not be scheduled");
  });

  test("a change to anything else moves nothing", async () => {
    addVariable(V1, {
      name: "cron",
      content: "0 * * * *",
      workflowId: new ObjectID(W1),
    });
    addWorkflow(W1, {
      triggerArguments: { schedule: "{{local.variables.cron}}" },
    });
    await saveWorkflow(W1);

    await changeVariable(V1, { description: "Every hour" });

    expect(notified).toEqual([]);
    expect(await patternsOf(W1)).toEqual(["0 * * * *"]);
  });
});
