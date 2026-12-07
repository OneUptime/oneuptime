/*
 * A SCHEDULE'S FIRING ASKS THE PLAN (#12521).
 *
 * A plan allows so many workflow runs in any 30 days (WorkflowPlan: Growth
 * 500, Scale 2,000). A run started by a webhook, an event, the Run button or
 * another workflow is asked before it is queued
 * (QueueWorkflow.addWorkflowToQueue, then checkPlan). A schedule was asked
 * only when it was registered. After that every firing ran (the runner
 * writes its row), so a project at its limit kept running every schedule it
 * had, and since #12482 those runs counted and kept it at the limit.
 *
 * Here the runner fires a schedule as the Workflow queue's worker hands it a
 * firing (no run log yet), with the plan, the run log and the count faked:
 *
 *   - at the limit, the firing does not run. Its row is Execution Exceeded
 *     Current Plan, in the words a refused webhook run's row has, and keeps
 *     what the firing started with. It is not counted, and the schedule is
 *     kept;
 *   - under the limit it runs and is counted, as before, and so again once
 *     the project's runs in the last 30 days are under the limit;
 *   - the Free plan and an unpaid subscription refuse it, as they refuse
 *     every other run;
 *   - with billing off, as on every self-hosted install, nothing is read for
 *     the plan, and it runs as before;
 *   - a run the queue let through, and a run waking from a Sleep step, are
 *     not asked again: each was asked, and counted, when it started.
 *
 * WorkflowRunQuotaValkey and WorkflowRunQuotaPostgres hold it to a real
 * Valkey, BullMQ and Postgres.
 */

/*
 * Billing is on unless a test turns it off. CI's config.env turns it on and
 * a local one may not, so it is served through a getter (defineProperty: an
 * object spread would copy the getter's value once).
 */
let mockBillingEnabled: boolean = true;

jest.mock("Common/Server/EnvironmentConfig", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "Common/Server/EnvironmentConfig",
  ) as Record<string, unknown>;

  const mocked: Record<string, unknown> = { ...actual, __esModule: true };

  Object.defineProperty(mocked, "IsBillingEnabled", {
    get: (): boolean => {
      return mockBillingEnabled;
    },
  });

  return mocked;
});

import QueueWorkflow from "../../../FeatureSet/Workflow/Services/QueueWorkflow";
import RunWorkflow from "../../../FeatureSet/Workflow/Services/RunWorkflow";
import Workflow from "Common/Models/DatabaseModels/Workflow";
import WorkflowLog from "Common/Models/DatabaseModels/WorkflowLog";
import Queue from "Common/Server/Infrastructure/Queue";
import Redis from "Common/Server/Infrastructure/Redis";
import ProjectService from "Common/Server/Services/ProjectService";
import WorkflowLogService from "Common/Server/Services/WorkflowLogService";
import WorkflowService from "Common/Server/Services/WorkflowService";
import WorkflowVariableService from "Common/Server/Services/WorkflowVariableService";
import Components from "Common/Server/Types/Workflow/Components/Index";
import ComponentCode, {
  RunReturnType,
} from "Common/Server/Types/Workflow/ComponentCode";
import logger from "Common/Server/Utils/Logger";
import { ProjectBillingRefusals } from "Common/Types/Billing/ProjectBillingRefusals";
import { PlanType } from "Common/Types/Billing/SubscriptionPlan";
import BadDataException from "Common/Types/Exception/BadDataException";
import IconProp from "Common/Types/Icon/IconProp";
import ObjectID from "Common/Types/ObjectID";
import PositiveNumber from "Common/Types/PositiveNumber";
import ComponentMetadata, {
  ComponentType,
  NodeDataProp,
  NodeType,
} from "Common/Types/Workflow/Component";
import WorkflowPlan from "Common/Types/Workflow/WorkflowPlan";
import WorkflowStatus, {
  WORKFLOW_STATUSES_THAT_ARE_NOT_RUNS,
} from "Common/Types/Workflow/WorkflowStatus";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";

const WORKFLOW_ID: ObjectID = new ObjectID(
  "12521000-0000-4000-8000-000000000001",
);
const WORKFLOW_LOG_ID: ObjectID = new ObjectID(
  "12521000-0000-4000-8000-000000000002",
);
const PROJECT_ID: ObjectID = new ObjectID(
  "12521000-0000-4000-8000-0000000000b1",
);

// "2026-12-03 10:00:01: <line>", as every run log line is stamped.
const STAMPED_LINE: RegExp = /^.+?: (.*)$/;

// A trigger that counts its runs: the first step of a schedule's firing.
const TRIGGER_ID: string = "ScheduledFiringPlanLimitTrigger";

const TRIGGER_METADATA: ComponentMetadata = {
  id: TRIGGER_ID,
  title: "Scheduled firing trigger",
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
  id: "plan-limit-trigger-1",
  internalId: "plan-limit-trigger-1-internal",
  nodeType: NodeType.Node,
  metadata: TRIGGER_METADATA,
  metadataId: TRIGGER_ID,
  arguments: {},
  returnValues: {},
  componentType: ComponentType.Trigger,
};

const registry: Record<string, ComponentCode | undefined> =
  Components as unknown as Record<string, ComponentCode | undefined>;

/*
 * The surface of a spy this suite reads: the @jest/globals and @types/jest
 * spy types disagree in this repo.
 */
interface RecordedSpy {
  mock: {
    calls: Array<Array<unknown>>;
    results: Array<{ value: unknown }>;
  };
}

interface LogUpdate {
  id: string;
  data: Record<string, unknown>;
}

// The rows written, in order, and the writes to them after.
let rows: Array<WorkflowLog> = [];
let updates: Array<LogUpdate> = [];

// How often the workflow's steps were put together, and its trigger ran.
let runStacksMade: number = 0;
let triggerRuns: number = 0;

// The project's runs in the last 30 days, as the run log counts them.
let runsInLast30Days: number = 0;

let currentPlan: RecordedSpy;
let countRuns: RecordedSpy;
let countOneMore: RecordedSpy;
let addJob: RecordedSpy;
let takeOffQueue: RecordedSpy;

// The project's plan, as ProjectService gives it with billing on.
function onPlan(
  plan: PlanType,
  options: { isSubscriptionUnpaid?: boolean } = {},
): void {
  currentPlan = jest.spyOn(ProjectService, "getCurrentPlan").mockResolvedValue({
    plan: plan,
    isSubscriptionUnpaid: options.isSubscriptionUnpaid === true,
  } as never) as unknown as RecordedSpy;
}

// A row's log, a line each, without the time each is stamped with.
function lines(row: WorkflowLog): Array<string> {
  return String(row.logs || "")
    .split("\n")
    .map((line: string): string => {
      return line.match(STAMPED_LINE)?.[1] ?? line;
    });
}

function statuses(): Array<WorkflowStatus | undefined> {
  return rows.map((row: WorkflowLog): WorkflowStatus | undefined => {
    return row.workflowStatus;
  });
}

function lastUpdate(): Record<string, unknown> {
  expect(updates.length).toBeGreaterThan(0);
  return updates[updates.length - 1]!.data;
}

// A runner whose workflow is its one trigger.
function newRunner(): RunWorkflow {
  const runner: RunWorkflow = new RunWorkflow();

  jest.spyOn(runner, "makeRunStack").mockImplementation((async () => {
    runStacksMade++;
    return {
      startWithComponentId: TRIGGER_NODE.id,
      stack: { [TRIGGER_NODE.id]: { node: TRIGGER_NODE, outPorts: {} } },
    };
  }) as never);
  jest.spyOn(runner, "getVariables").mockResolvedValue({
    storageMap: {
      local: { variables: {}, components: {} },
      global: { variables: {} },
    },
    variables: [],
  } as never);

  return runner;
}

// A firing of the workflow's schedule, as the queue's worker hands it: no run log yet.
async function scheduleFires(): Promise<void> {
  await newRunner().runWorkflow({
    arguments: {},
    workflowId: WORKFLOW_ID,
    workflowLogId: null,
    timeout: 5_000,
  });
}

// A run asked for by a call to the workflow's webhook.
async function webhookCall(): Promise<void> {
  await QueueWorkflow.addWorkflowToQueue({
    workflowId: WORKFLOW_ID,
    returnValues: {},
  });
}

beforeEach(() => {
  mockBillingEnabled = true;
  rows = [];
  updates = [];
  runStacksMade = 0;
  triggerRuns = 0;
  runsInLast30Days = 0;

  registry[TRIGGER_ID] = {
    run: async (): Promise<RunReturnType> => {
      triggerRuns++;
      return { returnValues: {}, executePort: undefined };
    },
  } as unknown as ComponentCode;

  for (const level of ["debug", "info", "warn", "error"] as const) {
    jest.spyOn(logger, level).mockImplementation((() => {
      return undefined;
    }) as never);
  }

  // A scheduled workflow that is on.
  jest
    .spyOn(WorkflowService, "findOneById")
    .mockImplementation((async (): Promise<Workflow> => {
      const workflow: Workflow = new Workflow();
      workflow._id = WORKFLOW_ID.toString();
      workflow.id = WORKFLOW_ID;
      workflow.projectId = PROJECT_ID;
      workflow.isEnabled = true;
      workflow.name = "Nightly export";
      workflow.graph = { nodes: [], edges: [] };
      return workflow;
    }) as never);

  jest.spyOn(ProjectService, "isProjectBlocked").mockResolvedValue(false);
  jest.spyOn(WorkflowVariableService, "findBy").mockResolvedValue([] as never);

  // Every count read from the run log, none kept in Valkey.
  jest.spyOn(Redis, "isConnected").mockReturnValue(false);
  countRuns = jest
    .spyOn(WorkflowLogService, "countBy")
    .mockImplementation((async (): Promise<PositiveNumber> => {
      return new PositiveNumber(runsInLast30Days);
    }) as never) as unknown as RecordedSpy;
  countOneMore = jest.spyOn(
    QueueWorkflow,
    "incrementMonthlyWorkflowRunCount",
  ) as unknown as RecordedSpy;

  jest.spyOn(WorkflowLogService, "create").mockImplementation((async (args: {
    data: WorkflowLog;
  }): Promise<WorkflowLog> => {
    args.data._id = ObjectID.generate().toString();
    rows.push(args.data);
    return args.data;
  }) as never);
  jest
    .spyOn(WorkflowLogService, "updateColumnsByIdWithoutHooks")
    .mockImplementation((async (args: {
      id: ObjectID;
      data: Record<string, unknown>;
    }): Promise<void> => {
      updates.push({ id: args.id.toString(), data: args.data });
    }) as never);

  addJob = jest
    .spyOn(Queue, "addJob")
    .mockResolvedValue({} as never) as unknown as RecordedSpy;
  takeOffQueue = jest
    .spyOn(Queue, "removeRepeatableByName")
    .mockResolvedValue(undefined as never) as unknown as RecordedSpy;
});

afterEach(() => {
  delete registry[TRIGGER_ID];
  jest.restoreAllMocks();
});

describe("a schedule's firing, with the project at its plan's limit", () => {
  test.each([
    [PlanType.Growth, WorkflowPlan.Growth],
    [PlanType.Scale, WorkflowPlan.Scale],
  ])(
    "on %s, at its %i runs: does not run, and its row says why in the words a refused webhook run's does",
    async (plan: PlanType, limit: number) => {
      onPlan(plan);
      runsInLast30Days = limit;

      await webhookCall();
      await scheduleFires();

      expect(rows).toHaveLength(2);

      const webhookRow: WorkflowLog = rows[0]!;
      const firingRow: WorkflowLog = rows[1]!;

      expect(webhookRow.workflowStatus).toBe(
        WorkflowStatus.WorkflowCountExceeded,
      );
      expect(firingRow.workflowStatus).toBe(
        WorkflowStatus.WorkflowCountExceeded,
      );
      expect(lines(firingRow)).toEqual(lines(webhookRow));
      expect(lines(firingRow)).toEqual([
        `Workflow cannot run because it already ran ${limit} in the last 30 days. Your current plan limit is ${limit}`,
      ]);
      expect(String(firingRow.workflowId)).toBe(WORKFLOW_ID.toString());
      expect(String(firingRow.projectId)).toBe(PROJECT_ID.toString());

      // Nothing ran: no step, no Running row, and nothing written after.
      expect(runStacksMade).toBe(0);
      expect(triggerRuns).toBe(0);
      expect(updates).toHaveLength(0);
    },
  );

  test("asks the plan at every firing, and none of the refusals is a run: none is counted", async () => {
    onPlan(PlanType.Growth);
    runsInLast30Days = WorkflowPlan.Growth;

    await scheduleFires();
    await scheduleFires();
    await scheduleFires();

    expect(currentPlan.mock.calls).toHaveLength(3);
    expect(String(currentPlan.mock.calls[0]![0])).toBe(PROJECT_ID.toString());
    expect(statuses()).toEqual([
      WorkflowStatus.WorkflowCountExceeded,
      WorkflowStatus.WorkflowCountExceeded,
      WorkflowStatus.WorkflowCountExceeded,
    ]);
    expect(WORKFLOW_STATUSES_THAT_ARE_NOT_RUNS).toContain(
      WorkflowStatus.WorkflowCountExceeded,
    );
    expect(countOneMore.mock.calls).toHaveLength(0);
    expect(triggerRuns).toBe(0);
  });

  test("keeps its schedule: nothing is taken off the Workflow queue, or put on it", async () => {
    onPlan(PlanType.Growth);
    runsInLast30Days = WorkflowPlan.Growth;
    const removeWorkflow: RecordedSpy = jest.spyOn(
      QueueWorkflow,
      "removeWorkflow",
    ) as unknown as RecordedSpy;

    await scheduleFires();

    expect(removeWorkflow.mock.calls).toHaveLength(0);
    expect(takeOffQueue.mock.calls).toHaveLength(0);
    expect(addJob.mock.calls).toHaveLength(0);
  });

  test("keeps what the firing started with, as a refused webhook run's row does, so a person can run it again", async () => {
    onPlan(PlanType.Growth);
    runsInLast30Days = WorkflowPlan.Growth;

    await webhookCall();
    await scheduleFires();

    expect(rows[1]!.canRunAgain).toBe(true);
    expect(rows[1]!.triggerValues).toBe("{}");
    expect(rows[1]!.canRunAgain).toBe(rows[0]!.canRunAgain);
    expect(rows[1]!.triggerValues).toBe(rows[0]!.triggerValues);
  });
});

describe("a schedule's firing, with the project under its plan's limit", () => {
  test("runs, and is counted, as before", async () => {
    onPlan(PlanType.Growth);
    runsInLast30Days = WorkflowPlan.Growth - 1;

    await scheduleFires();

    expect(triggerRuns).toBe(1);
    expect(statuses()).toEqual([WorkflowStatus.Running]);
    expect(lastUpdate()["workflowStatus"]).toBe(WorkflowStatus.Success);
    expect(countOneMore.mock.calls).toHaveLength(1);
    expect(String(countOneMore.mock.calls[0]![0])).toBe(PROJECT_ID.toString());
  });

  test("runs again once the project's runs in the last 30 days are under the limit, and not one more", async () => {
    onPlan(PlanType.Growth);

    runsInLast30Days = WorkflowPlan.Growth;
    await scheduleFires();
    await scheduleFires();
    expect(triggerRuns).toBe(0);

    // The oldest run passes 30 days.
    runsInLast30Days = WorkflowPlan.Growth - 1;
    await scheduleFires();
    expect(triggerRuns).toBe(1);

    // That firing was the last run the plan allows.
    runsInLast30Days = WorkflowPlan.Growth;
    await scheduleFires();
    expect(triggerRuns).toBe(1);

    expect(statuses()).toEqual([
      WorkflowStatus.WorkflowCountExceeded,
      WorkflowStatus.WorkflowCountExceeded,
      WorkflowStatus.Running,
      WorkflowStatus.WorkflowCountExceeded,
    ]);
    expect(countOneMore.mock.calls).toHaveLength(1);
  });

  test("Enterprise runs far past any other plan's limit", async () => {
    onPlan(PlanType.Enterprise);
    runsInLast30Days = 1_000_000;

    await scheduleFires();

    expect(triggerRuns).toBe(1);
  });
});

describe("the plan's other refusals, as every other run gets them", () => {
  test("the Free plan refuses every firing, in its own words, and counts nothing", async () => {
    onPlan(PlanType.Free);

    await scheduleFires();

    expect(triggerRuns).toBe(0);
    expect(statuses()).toEqual([WorkflowStatus.WorkflowCountExceeded]);
    expect(lines(rows[0]!)).toEqual([
      "Workflows do not run on the Free plan. Upgrade to the Growth plan or above to run them.",
    ]);
    expect(countRuns.mock.calls).toHaveLength(0);
    expect(countOneMore.mock.calls).toHaveLength(0);
  });

  test("an unpaid subscription refuses the firing, as it refuses a webhook run", async () => {
    onPlan(PlanType.Growth, { isSubscriptionUnpaid: true });
    runsInLast30Days = 3;

    await webhookCall();
    await scheduleFires();

    expect(triggerRuns).toBe(0);
    expect(
      rows.map((row: WorkflowLog): Array<string> => {
        return lines(row);
      }),
    ).toEqual([
      ["Workflow cannot run because subscription is unpaid."],
      ["Workflow cannot run because subscription is unpaid."],
    ]);
    expect(statuses()).toEqual([
      WorkflowStatus.WorkflowCountExceeded,
      WorkflowStatus.WorkflowCountExceeded,
    ]);
  });

  test("a plan that cannot be read stops the firing as any read before its row does: logged, with no row", async () => {
    const noPlanYet: BadDataException = new BadDataException(
      ProjectBillingRefusals.noPlanYet,
    );
    currentPlan = jest
      .spyOn(ProjectService, "getCurrentPlan")
      .mockRejectedValue(noPlanYet as never) as unknown as RecordedSpy;

    await scheduleFires();

    expect(currentPlan.mock.calls).toHaveLength(1);
    expect(triggerRuns).toBe(0);
    expect(rows).toHaveLength(0);
    expect(logger.error).toHaveBeenCalledWith(noPlanYet, expect.anything());
  });
});

describe("with billing off, as on every self-hosted install", () => {
  test("the firing runs as before: nothing is read for the plan, and nothing is counted", async () => {
    mockBillingEnabled = false;
    runsInLast30Days = 1_000_000;

    // The real answer: with billing off it reads nothing.
    const getCurrentPlan: RecordedSpy = jest.spyOn(
      ProjectService,
      "getCurrentPlan",
    ) as unknown as RecordedSpy;
    const readProject: RecordedSpy = jest.spyOn(
      ProjectService,
      "findOneById",
    ) as unknown as RecordedSpy;

    await scheduleFires();

    expect(triggerRuns).toBe(1);
    expect(statuses()).toEqual([WorkflowStatus.Running]);
    expect(lastUpdate()["workflowStatus"]).toBe(WorkflowStatus.Success);

    expect(getCurrentPlan.mock.calls).toHaveLength(1);
    await expect(getCurrentPlan.mock.results[0]!.value).resolves.toEqual({
      plan: null,
      isSubscriptionUnpaid: false,
    });
    expect(readProject.mock.calls).toHaveLength(0);
    expect(countRuns.mock.calls).toHaveLength(0);
    expect(countOneMore.mock.calls).toHaveLength(0);
  });
});

describe("what started before the limit is not asked again", () => {
  test("a run the queue let through runs: it was asked, and counted, when it was queued", async () => {
    onPlan(PlanType.Growth);
    runsInLast30Days = WorkflowPlan.Growth;

    await newRunner().runWorkflow({
      arguments: {},
      workflowId: WORKFLOW_ID,
      workflowLogId: WORKFLOW_LOG_ID,
      timeout: 5_000,
    });

    expect(triggerRuns).toBe(1);
    expect(rows).toHaveLength(0);
    expect(lastUpdate()["workflowStatus"]).toBe(WorkflowStatus.Success);
    expect(currentPlan.mock.calls).toHaveLength(0);
    expect(countOneMore.mock.calls).toHaveLength(0);
  });

  test("a run waking from a Sleep step carries on: it was counted when it started", async () => {
    onPlan(PlanType.Growth);
    runsInLast30Days = WorkflowPlan.Growth;

    const sleeping: WorkflowLog = new WorkflowLog();
    sleeping.logs =
      "2026-12-03 10:00:00: Workflow suspended for 60000ms. It will resume automatically.";
    sleeping.resumeData = {
      pendingStack: [],
      executedComponents: [TRIGGER_NODE.id],
      componentReturnValues: {},
    };
    jest
      .spyOn(WorkflowLogService, "findOneById")
      .mockResolvedValue(sleeping as never);

    await newRunner().runWorkflow({
      arguments: {},
      workflowId: WORKFLOW_ID,
      workflowLogId: WORKFLOW_LOG_ID,
      timeout: 5_000,
      isResume: true,
    });

    expect(rows).toHaveLength(0);
    expect(lastUpdate()["workflowStatus"]).toBe(WorkflowStatus.Success);
    expect(currentPlan.mock.calls).toHaveLength(0);
    expect(countOneMore.mock.calls).toHaveLength(0);
  });
});
