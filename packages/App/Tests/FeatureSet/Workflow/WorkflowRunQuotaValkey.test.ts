/*
 * THE RUNS A PLAN COUNTS: THE COUNT KEPT IN VALKEY AGREES WITH THE RUN LOG
 * (#12482).
 *
 * Counting a project's runs in Postgres for every run asked for would be a
 * COUNT over its run log each time, so QueueWorkflow keeps the count in
 * Valkey (`oneuptime:workflow:quota:30d:<project>`): read from the run log
 * when it is missing, kept for WORKFLOW_QUOTA_CACHE_TTL_SECONDS (300 s),
 * and one more for each run while it is kept. The two used to disagree:
 *
 *   - a run refused for the plan, and a schedule that could not be set,
 *     each wrote a row the run log counted, but Valkey did not;
 *   - a schedule's firing wrote a row the run log counted (the runner
 *     writes it), but Valkey did not.
 *
 * So the runs a project was said to have had depended on whether its count
 * had just been read from the run log or not. Here, on a real Valkey, with
 * the run log kept in memory and counted as the query QueueWorkflow writes
 * asks: runs queued, a schedule's firings run by the real runner, refusals
 * and a schedule that could not be set - and then the count kept in Valkey
 * is the count read again from the run log.
 *
 * Billing is on, as on OneUptime's cloud: where it is off there is no plan,
 * and nothing is counted (QueueWorkflowPlanLimit).
 *
 * A schedule's firings ask the plan too (#12521). A schedule used to be
 * asked only when it was registered, so a project at its limit kept running
 * every schedule it had. Here a firing at the limit is refused in a refused
 * webhook run's words and left out of the count; the schedule keeps firing,
 * and runs again once the project's runs in the last 30 days are under the
 * limit. On a real BullMQ queue, the schedule is still registered, on its
 * cron, after its firings were refused. That queue is renamed, so parallel
 * Jest workers sharing one Valkey cannot touch each other's jobs.
 */

jest.mock("Common/Server/Infrastructure/Queue", () => {
  const actual: {
    default: unknown;
    QueueName: Record<string, string>;
  } = jest.requireActual("Common/Server/Infrastructure/Queue");
  actual.QueueName["Workflow"] =
    `WorkflowRunQuotaValkeyTest-${process.pid}-${Date.now()}`;
  return {
    __esModule: true,
    default: actual.default,
    QueueName: actual.QueueName,
  };
});

jest.mock("Common/Server/EnvironmentConfig", () => {
  return {
    ...(jest.requireActual("Common/Server/EnvironmentConfig") as Record<
      string,
      unknown
    >),
    IsBillingEnabled: true,
  };
});

jest.mock("Common/Server/Utils/Logger", () => {
  const silent: () => undefined = (): undefined => {
    return undefined;
  };

  return {
    __esModule: true,
    default: {
      debug: jest.fn(silent),
      info: jest.fn(silent),
      warn: jest.fn(silent),
      error: jest.fn(silent),
    },
  };
});

import QueueWorkflow from "../../../FeatureSet/Workflow/Services/QueueWorkflow";
import RunWorkflow from "../../../FeatureSet/Workflow/Services/RunWorkflow";
import RunWorkflowJob from "../../../FeatureSet/Workflow/Services/RunWorkflowJob";
import { getRunPropsFromJobData } from "../../../FeatureSet/Workflow/Utils/WorkflowRunJob";
import Workflow from "Common/Models/DatabaseModels/Workflow";
import WorkflowLog from "Common/Models/DatabaseModels/WorkflowLog";
import Queue, { QueueName } from "Common/Server/Infrastructure/Queue";
import Redis, { ClientType } from "Common/Server/Infrastructure/Redis";
import ProjectService from "Common/Server/Services/ProjectService";
import WorkflowLogService from "Common/Server/Services/WorkflowLogService";
import WorkflowService from "Common/Server/Services/WorkflowService";
import WorkflowVariableService from "Common/Server/Services/WorkflowVariableService";
import Components from "Common/Server/Types/Workflow/Components/Index";
import ComponentCode, {
  RunReturnType,
} from "Common/Server/Types/Workflow/ComponentCode";
import { PlanType } from "Common/Types/Billing/SubscriptionPlan";
import IconProp from "Common/Types/Icon/IconProp";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import PositiveNumber from "Common/Types/PositiveNumber";
import ComponentMetadata, {
  ComponentType,
  NodeDataProp,
  NodeType,
} from "Common/Types/Workflow/Component";
import ComponentID from "Common/Types/Workflow/ComponentID";
import WorkflowPlan from "Common/Types/Workflow/WorkflowPlan";
import WorkflowStatus from "Common/Types/Workflow/WorkflowStatus";
import {
  afterAll,
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  test,
} from "@jest/globals";

const GROWTH_LIMIT: number = WorkflowPlan.Growth;

// A trigger that does nothing: the firing of a schedule, as the runner runs it.
const TRIGGER_ID: string = "WorkflowRunQuotaValkeyTrigger";

const TRIGGER_METADATA: ComponentMetadata = {
  id: TRIGGER_ID,
  title: "Run quota trigger",
  category: "Test",
  description: "A schedule's firing",
  iconProp: IconProp.Workflow,
  componentType: ComponentType.Trigger,
  arguments: [],
  returnValues: [],
  inPorts: [],
  outPorts: [],
};

const TRIGGER_NODE: NodeDataProp = {
  error: "",
  id: "quota-trigger-1",
  internalId: "quota-trigger-1-internal",
  nodeType: NodeType.Node,
  metadata: TRIGGER_METADATA,
  metadataId: TRIGGER_ID,
  arguments: {},
  returnValues: {},
  componentType: ComponentType.Trigger,
};

const registry: Record<string, ComponentCode | undefined> =
  Components as unknown as Record<string, ComponentCode | undefined>;

// A row of the run log, as much of it as the count reads, and its log.
interface RunLogRow {
  _id: string;
  projectId: string;
  workflowStatus: WorkflowStatus;
  logs?: string | undefined;
}

/*
 * A condition QueryHelper writes for TypeORM (a Raw FindOperator): its SQL
 * for a column, and the values it binds.
 */
interface RawCondition {
  getSql?: ((alias: string) => string) | undefined;
  objectLiteralParameters?: Record<string, unknown> | undefined;
}

const NOT_IN: RegExp = /^\(status NOT IN \(:\.\.\.\w+\)\)$/;

// "2026-12-03 10:00:01: <line>", as every run log line is stamped.
const STAMPED_LINE: RegExp = /^.+?: (.*)$/;

const EVERY_FIVE_MINUTES: string = "*/5 * * * *";

let client: ClientType;

// The project's run log, every row of it in the last 30 days.
let runLog: Array<RunLogRow> = [];
let projectId: ObjectID = ObjectID.generate();
let workflowId: ObjectID = ObjectID.generate();
let queued: number = 0;

// How often the workflow's trigger ran: its runs, not its refusals.
let fired: number = 0;

/*
 * The run log counted as the query QueueWorkflow writes asks: the project's
 * rows, in the last 30 days (all of them here), but for any status the
 * query leaves out - and none left out when it names no status.
 */
function countAsAsked(query: Record<string, unknown>): number {
  expect(query["createdAt"]).toBeDefined();

  const status: RawCondition | undefined = query["workflowStatus"] as
    | RawCondition
    | undefined;

  let leftOut: Array<string> = [];

  if (status) {
    expect(status.getSql!("status")).toMatch(NOT_IN);
    leftOut = Object.values(
      status.objectLiteralParameters || {},
    )[0] as Array<string>;
  }

  return runLog.filter((row: RunLogRow): boolean => {
    return (
      row.projectId === String(query["projectId"]) &&
      !leftOut.includes(row.workflowStatus)
    );
  }).length;
}

function runsInRunLog(): number {
  return runLog.filter((row: RunLogRow): boolean => {
    return ![
      WorkflowStatus.WorkflowCountExceeded,
      WorkflowStatus.NotScheduled,
    ].includes(row.workflowStatus);
  }).length;
}

function rowsOf(status: WorkflowStatus): number {
  return runLog.filter((row: RunLogRow): boolean => {
    return row.workflowStatus === status;
  }).length;
}

// The refusals' logs, a line each, without the time each is stamped with.
function refusalLines(): Array<string> {
  return runLog
    .filter((row: RunLogRow): boolean => {
      return row.workflowStatus === WorkflowStatus.WorkflowCountExceeded;
    })
    .map((row: RunLogRow): string => {
      return String(row.logs).match(STAMPED_LINE)?.[1] ?? String(row.logs);
    });
}

/*
 * The project's oldest run passes 30 days, out of the run log's window, and
 * the count kept in Valkey lapses (its TTL), so it is read again.
 */
async function oldestRunPasses30Days(): Promise<void> {
  const oldest: number = runLog.findIndex((row: RunLogRow): boolean => {
    return row.workflowStatus === WorkflowStatus.Success;
  });

  expect(oldest).toBeGreaterThanOrEqual(0);
  runLog.splice(oldest, 1);
  await client.del(QueueWorkflow.getQuotaCacheKey(projectId));
}

function addRuns(count: number): void {
  for (let i: number = 0; i < count; i++) {
    runLog.push({
      _id: ObjectID.generate().toString(),
      projectId: projectId.toString(),
      workflowStatus: WorkflowStatus.Success,
    });
  }
}

// The count kept in Valkey, or null when none is.
async function keptCount(): Promise<number | null> {
  const value: string | null = await client.get(
    QueueWorkflow.getQuotaCacheKey(projectId),
  );

  return value === null ? null : Number(value);
}

// A run asked for, as a webhook or the Run button asks: how many were queued.
async function attempt(times: number = 1): Promise<number> {
  const before: number = queued;

  for (let i: number = 0; i < times; i++) {
    await QueueWorkflow.addWorkflowToQueue({
      workflowId: workflowId,
      returnValues: {},
    });
  }

  return queued - before;
}

// A firing of the workflow's schedule, run by the runner as the queue's worker runs it.
async function scheduleFires(): Promise<void> {
  const runner: RunWorkflow = new RunWorkflow();

  jest.spyOn(runner, "makeRunStack").mockResolvedValue({
    startWithComponentId: TRIGGER_NODE.id,
    stack: { [TRIGGER_NODE.id]: { node: TRIGGER_NODE, outPorts: {} } },
  });
  jest.spyOn(runner, "getVariables").mockResolvedValue({
    storageMap: {
      local: { variables: {}, components: {} },
      global: { variables: {} },
    },
    variables: [],
  });

  await runner.runWorkflow({
    arguments: {},
    workflowId: workflowId,
    workflowLogId: null,
    timeout: 5_000,
  });
}

beforeAll(async () => {
  await Redis.connect();
  client = Redis.getClient()!;
});

afterAll(async () => {
  await Redis.disconnect();
});

beforeEach(() => {
  runLog = [];
  queued = 0;
  fired = 0;
  projectId = ObjectID.generate();
  workflowId = ObjectID.generate();

  registry[TRIGGER_ID] = {
    run: async (): Promise<RunReturnType> => {
      fired++;
      return { returnValues: {}, executePort: undefined };
    },
  } as unknown as ComponentCode;

  // A scheduled workflow that is on, of a project on the Growth plan.
  jest
    .spyOn(WorkflowService, "findOneById")
    .mockImplementation((async (): Promise<Workflow> => {
      const workflow: Workflow = new Workflow();
      workflow._id = workflowId.toString();
      workflow.id = workflowId;
      workflow.projectId = projectId;
      workflow.isEnabled = true;
      workflow.name = "Nightly export";
      workflow.graph = { nodes: [], edges: [] };
      return workflow;
    }) as never);

  jest.spyOn(ProjectService, "getCurrentPlan").mockResolvedValue({
    plan: PlanType.Growth,
    isSubscriptionUnpaid: false,
  } as never);
  jest.spyOn(ProjectService, "isProjectBlocked").mockResolvedValue(false);
  jest.spyOn(WorkflowVariableService, "findBy").mockResolvedValue([] as never);

  jest.spyOn(WorkflowLogService, "create").mockImplementation((async (args: {
    data: WorkflowLog;
  }): Promise<WorkflowLog> => {
    args.data._id = ObjectID.generate().toString();
    runLog.push({
      _id: args.data._id,
      projectId: args.data.projectId!.toString(),
      workflowStatus: args.data.workflowStatus!,
      logs: args.data.logs,
    });
    return args.data;
  }) as never);

  jest.spyOn(WorkflowLogService, "countBy").mockImplementation((async (args: {
    query: Record<string, unknown>;
  }): Promise<PositiveNumber> => {
    return new PositiveNumber(countAsAsked(args.query));
  }) as never);

  jest
    .spyOn(WorkflowLogService, "updateColumnsByIdWithoutHooks")
    .mockImplementation((async (args: {
      id: ObjectID;
      data: { workflowStatus?: WorkflowStatus };
    }): Promise<void> => {
      const row: RunLogRow | undefined = runLog.find((each: RunLogRow) => {
        return each._id === args.id.toString();
      });

      if (row && args.data.workflowStatus) {
        row.workflowStatus = args.data.workflowStatus;
      }
    }) as never);

  jest.spyOn(Queue, "addJob").mockImplementation((async () => {
    queued++;
    return {};
  }) as never);
});

afterEach(async () => {
  delete registry[TRIGGER_ID];
  await client.del(QueueWorkflow.getQuotaCacheKey(projectId));
  jest.restoreAllMocks();
});

describe("the count kept in Valkey, against the run log", () => {
  test("agrees with the run log after runs, a schedule's firings, refusals and a schedule that could not be set", async () => {
    addRuns(GROWTH_LIMIT - 5);

    // Read from the run log once, then kept: 496, 497.
    expect(await attempt(2)).toBe(2);
    expect(await keptCount()).toBe(GROWTH_LIMIT - 3);

    // The schedule fires twice: 498, 499.
    await scheduleFires();
    await scheduleFires();
    expect(rowsOf(WorkflowStatus.Success)).toBe(GROWTH_LIMIT - 3);
    expect(await keptCount()).toBe(GROWTH_LIMIT - 1);

    // The last run the plan allows, then three refused.
    expect(await attempt(4)).toBe(1);
    expect(rowsOf(WorkflowStatus.WorkflowCountExceeded)).toBe(3);

    // A schedule saved with a cron that does not resolve.
    await QueueWorkflow.addWorkflowToQueue(
      { workflowId: workflowId, returnValues: {} },
      "every day at noon",
    );
    expect(rowsOf(WorkflowStatus.NotScheduled)).toBe(1);

    expect(runsInRunLog()).toBe(GROWTH_LIMIT);
    expect(await keptCount()).toBe(GROWTH_LIMIT);

    // The count lapses, and is read again from the run log: the same.
    await client.del(QueueWorkflow.getQuotaCacheKey(projectId));

    expect(
      (await QueueWorkflow.getMonthlyWorkflowRunCount(projectId)).toNumber(),
    ).toBe(GROWTH_LIMIT);
    expect(await keptCount()).toBe(GROWTH_LIMIT);

    // And the plan's answer is the same either way: refused.
    expect(await attempt()).toBe(0);
    expect(await keptCount()).toBe(GROWTH_LIMIT);
  });

  test("a schedule's firing is one more run in the count kept, as its row is written", async () => {
    addRuns(10);

    /*
     * Nothing kept yet: the firing asks the plan (#12521), which reads the
     * count from the run log and keeps it, and its row is one more.
     */
    await scheduleFires();
    expect(await keptCount()).toBe(11);
    expect(runsInRunLog()).toBe(11);

    await scheduleFires();
    expect(await keptCount()).toBe(12);
    expect(runsInRunLog()).toBe(12);

    // Read again from the run log: the same.
    await client.del(QueueWorkflow.getQuotaCacheKey(projectId));
    expect(
      (await QueueWorkflow.getMonthlyWorkflowRunCount(projectId)).toNumber(),
    ).toBe(12);
  });

  test("refusals keep a project at its limit only while its runs are in the last 30 days", async () => {
    addRuns(GROWTH_LIMIT);

    expect(await attempt(25)).toBe(0);
    expect(rowsOf(WorkflowStatus.WorkflowCountExceeded)).toBe(25);
    expect(await keptCount()).toBe(GROWTH_LIMIT);

    // More refused since, as a webhook firing every hour or so for a month would be.
    for (let i: number = 0; i < 575; i++) {
      runLog.push({
        _id: ObjectID.generate().toString(),
        projectId: projectId.toString(),
        workflowStatus: WorkflowStatus.WorkflowCountExceeded,
      });
    }

    // Its runs pass 30 days (out of the run log's window); its 600 refusals do not.
    runLog = runLog.filter((row: RunLogRow): boolean => {
      return row.workflowStatus !== WorkflowStatus.Success;
    });
    await client.del(QueueWorkflow.getQuotaCacheKey(projectId));

    expect(await attempt()).toBe(1);
    expect(await keptCount()).toBe(1);
  });
});

describe("a schedule's firings, at the plan's limit (#12521)", () => {
  // The schedules the Workflow queue holds for the workflow.
  async function schedulesOnQueue(): Promise<
    Array<{ key: string; pattern: string | null }>
  > {
    return (await Queue.getQueue(QueueName.Workflow).getRepeatableJobs())
      .filter((schedule: { name: string }): boolean => {
        return schedule.name === workflowId.toString();
      })
      .map((schedule: { key: string; pattern?: string | null }) => {
        return { key: schedule.key, pattern: schedule.pattern || null };
      });
  }

  afterEach(async () => {
    await Queue.getQueue(QueueName.Workflow).obliterate({ force: true });
  });

  afterAll(async () => {
    await Queue.getQueue(QueueName.Workflow).close();
  });

  test("a firing at the limit does not run: its row says why in a refused webhook run's words, and the count kept stays at the limit", async () => {
    addRuns(GROWTH_LIMIT);

    // A call to the workflow's webhook, refused; then its schedule fires.
    expect(await attempt()).toBe(0);
    await scheduleFires();

    expect(fired).toBe(0);
    expect(refusalLines()).toEqual([
      `Workflow cannot run because it already ran ${GROWTH_LIMIT} in the last 30 days. Your current plan limit is ${GROWTH_LIMIT}`,
      `Workflow cannot run because it already ran ${GROWTH_LIMIT} in the last 30 days. Your current plan limit is ${GROWTH_LIMIT}`,
    ]);
    expect(runsInRunLog()).toBe(GROWTH_LIMIT);
    expect(await keptCount()).toBe(GROWTH_LIMIT);
  });

  test("its schedule keeps firing, refused, while the project is at its limit, and runs again once its runs in the last 30 days are under it", async () => {
    addRuns(GROWTH_LIMIT);

    // An hour of a schedule every five minutes.
    for (let i: number = 0; i < 12; i++) {
      await scheduleFires();
    }

    expect(fired).toBe(0);
    expect(rowsOf(WorkflowStatus.WorkflowCountExceeded)).toBe(12);
    expect(await keptCount()).toBe(GROWTH_LIMIT);

    // Its refusals did not keep it at the limit: one run passing 30 days lets the next firing run.
    await oldestRunPasses30Days();
    await scheduleFires();

    expect(fired).toBe(1);
    expect(await keptCount()).toBe(GROWTH_LIMIT);

    // That firing was the last run the plan allows.
    await scheduleFires();

    expect(fired).toBe(1);
    expect(rowsOf(WorkflowStatus.WorkflowCountExceeded)).toBe(13);
    expect(runsInRunLog()).toBe(GROWTH_LIMIT);

    // And the count read again from the run log is the one kept.
    await client.del(QueueWorkflow.getQuotaCacheKey(projectId));
    expect(
      (await QueueWorkflow.getMonthlyWorkflowRunCount(projectId)).toNumber(),
    ).toBe(GROWTH_LIMIT);
  });

  test("on the Workflow queue, the schedule stays registered on its cron through refused firings, and its next firing runs once the project is under its limit", async () => {
    // The real queue, and a workflow on a schedule.
    (Queue.addJob as unknown as { mockRestore: () => void }).mockRestore();

    jest
      .spyOn(WorkflowService, "findOneById")
      .mockImplementation((async (): Promise<Workflow> => {
        const workflow: Workflow = new Workflow();
        workflow._id = workflowId.toString();
        workflow.id = workflowId;
        workflow.projectId = projectId;
        workflow.isEnabled = true;
        workflow.isArchived = false;
        workflow.name = "Nightly export";
        workflow.triggerId = ComponentID.Schedule;
        workflow.triggerArguments = { schedule: EVERY_FIVE_MINUTES };
        workflow.graph = { nodes: [], edges: [] };
        return workflow;
      }) as never);
    jest
      .spyOn(WorkflowService, "updateOneById")
      .mockResolvedValue(undefined as never);

    // What the worker runs the workflow as: its one trigger.
    jest.spyOn(RunWorkflow.prototype, "makeRunStack").mockResolvedValue({
      startWithComponentId: TRIGGER_NODE.id,
      stack: { [TRIGGER_NODE.id]: { node: TRIGGER_NODE, outPorts: {} } },
    });
    jest.spyOn(RunWorkflow.prototype, "getVariables").mockResolvedValue({
      storageMap: {
        local: { variables: {}, components: {} },
        global: { variables: {} },
      },
      variables: [],
    });

    // Saved under the limit: its schedule goes on the queue.
    addRuns(10);
    await QueueWorkflow.addWorkflowToQueue(
      { workflowId: workflowId, returnValues: {} },
      EVERY_FIVE_MINUTES,
    );

    const registered: Array<{ key: string; pattern: string | null }> =
      await schedulesOnQueue();

    expect(registered).toHaveLength(1);
    expect(registered[0]!.pattern).toBe(EVERY_FIVE_MINUTES);

    // The firing BullMQ holds for the schedule's next tick, as its worker is handed it.
    const delayed: Array<{ name: string; data: JSONObject }> =
      await Queue.getQueue(QueueName.Workflow).getDelayed();
    const next: { name: string; data: JSONObject } | undefined = delayed.find(
      (job: { name: string }): boolean => {
        return job.name === workflowId.toString();
      },
    );

    expect(next).toBeDefined();
    expect(next!.data["workflowLogId"]).toBeNull();

    const fire: () => Promise<void> = async (): Promise<void> => {
      await RunWorkflowJob.run(getRunPropsFromJobData(next!.data, 5_000));
    };

    // Then the project reaches its plan's limit, and the schedule fires twice.
    addRuns(GROWTH_LIMIT - 10);
    await client.del(QueueWorkflow.getQuotaCacheKey(projectId));

    await fire();
    await fire();

    expect(fired).toBe(0);
    expect(rowsOf(WorkflowStatus.WorkflowCountExceeded)).toBe(2);
    expect(await schedulesOnQueue()).toEqual(registered);

    // Under the limit again: the schedule's next firing runs, and it is still on the queue.
    await oldestRunPasses30Days();
    await fire();

    expect(fired).toBe(1);
    expect(runsInRunLog()).toBe(GROWTH_LIMIT);
    expect(await schedulesOnQueue()).toEqual(registered);
  });
});
