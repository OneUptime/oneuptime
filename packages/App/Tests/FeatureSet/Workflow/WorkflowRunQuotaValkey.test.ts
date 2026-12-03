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
 */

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
import Workflow from "Common/Models/DatabaseModels/Workflow";
import WorkflowLog from "Common/Models/DatabaseModels/WorkflowLog";
import Queue from "Common/Server/Infrastructure/Queue";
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
import ObjectID from "Common/Types/ObjectID";
import PositiveNumber from "Common/Types/PositiveNumber";
import ComponentMetadata, {
  ComponentType,
  NodeDataProp,
  NodeType,
} from "Common/Types/Workflow/Component";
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

// A row of the run log, as much of it as the count reads.
interface RunLogRow {
  _id: string;
  projectId: string;
  workflowStatus: WorkflowStatus;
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

let client: ClientType;

// The project's run log, every row of it in the last 30 days.
let runLog: Array<RunLogRow> = [];
let projectId: ObjectID = ObjectID.generate();
let workflowId: ObjectID = ObjectID.generate();
let queued: number = 0;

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
  projectId = ObjectID.generate();
  workflowId = ObjectID.generate();

  registry[TRIGGER_ID] = {
    run: async (): Promise<RunReturnType> => {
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

    // Nothing kept yet: the firing leaves Valkey as it is.
    await scheduleFires();
    expect(await keptCount()).toBeNull();

    // Read from the run log: the firing's row is in it.
    expect(
      (await QueueWorkflow.getMonthlyWorkflowRunCount(projectId)).toNumber(),
    ).toBe(11);

    await scheduleFires();
    expect(await keptCount()).toBe(12);
    expect(runsInRunLog()).toBe(12);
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
