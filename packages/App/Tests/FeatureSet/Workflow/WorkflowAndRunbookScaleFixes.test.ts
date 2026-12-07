import QueueWorkflow from "../../../FeatureSet/Workflow/Services/QueueWorkflow";
import RunWorkflow, {
  assertResumeDataWithinLimit,
  capWorkflowLogsText,
} from "../../../FeatureSet/Workflow/Services/RunWorkflow";
import RunRunbook from "../../../FeatureSet/Runbook/Services/RunRunbook";
import * as StepExecutors from "../../../FeatureSet/Runbook/Services/StepExecutors";
import RunbookExecution from "Common/Models/DatabaseModels/RunbookExecution";
import Workflow from "Common/Models/DatabaseModels/Workflow";
import WorkflowLog from "Common/Models/DatabaseModels/WorkflowLog";
import Queue from "Common/Server/Infrastructure/Queue";
import Redis from "Common/Server/Infrastructure/Redis";
import ProjectService from "Common/Server/Services/ProjectService";
import RunbookExecutionService from "Common/Server/Services/RunbookExecutionService";
import WorkflowLogService from "Common/Server/Services/WorkflowLogService";
import WorkflowService from "Common/Server/Services/WorkflowService";
import WorkflowVariableService from "Common/Server/Services/WorkflowVariableService";
import Components from "Common/Server/Types/Workflow/Components/Index";
import ComponentCode, {
  RunReturnType,
} from "Common/Server/Types/Workflow/ComponentCode";
import logger from "Common/Server/Utils/Logger";
import { PlanType } from "Common/Types/Billing/SubscriptionPlan";
import BadDataException from "Common/Types/Exception/BadDataException";
import IconProp from "Common/Types/Icon/IconProp";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import PositiveNumber from "Common/Types/PositiveNumber";
import RunbookExecutionStatus from "Common/Types/Runbook/RunbookExecutionStatus";
import { RunbookStep } from "Common/Types/Runbook/RunbookStep";
import { RunbookStepExecutionState } from "Common/Types/Runbook/RunbookStepExecution";
import RunbookStepExecutionStatus from "Common/Types/Runbook/RunbookStepExecutionStatus";
import RunbookStepType from "Common/Types/Runbook/RunbookStepType";
import ComponentMetadata, {
  ComponentType,
  NodeDataProp,
  NodeType,
} from "Common/Types/Workflow/Component";
import { WorkflowRunAs } from "Common/Types/Workflow/WorkflowRunAs";
import WorkflowStatus from "Common/Types/Workflow/WorkflowStatus";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

const WORKFLOW_ID: ObjectID = new ObjectID(
  "91910000-0000-4000-8000-000000000001",
);
const WORKFLOW_LOG_ID: ObjectID = new ObjectID(
  "91910000-0000-4000-8000-000000000002",
);
const PROJECT_ID: ObjectID = new ObjectID(
  "91910000-0000-4000-8000-000000000003",
);

interface FakeRedisStore {
  values: Map<string, string>;
  get: ReturnType<typeof jest.fn>;
  set: ReturnType<typeof jest.fn>;
  eval: ReturnType<typeof jest.fn>;
}

function createFakeRedisStore(): FakeRedisStore {
  const values: Map<string, string> = new Map<string, string>();
  const get: ReturnType<typeof jest.fn> = jest.fn(
    async (key: string): Promise<string | null> => {
      return values.has(key) ? values.get(key)! : null;
    },
  );
  const set: ReturnType<typeof jest.fn> = jest.fn(
    async (
      key: string,
      val: string,
      _ex?: string,
      _ttl?: number,
      nx?: string,
    ): Promise<string | null> => {
      if (nx === "NX" && values.has(key)) {
        return null;
      }
      values.set(key, val);
      return "OK";
    },
  );
  const evalFn: ReturnType<typeof jest.fn> = jest.fn(
    async (_script: string, _numKeys: number, key: string): Promise<number> => {
      if (!values.has(key)) {
        return -1;
      }
      const next: number = parseInt(values.get(key)!, 10) + 1;
      values.set(key, next.toString());
      return next;
    },
  );

  return { values, get, set, eval: evalFn };
}

describe("Workflow & Runbook scale fixes (#11749)", () => {
  beforeEach(() => {
    jest.spyOn(ProjectService, "isProjectBlocked").mockResolvedValue(false);
    jest.spyOn(logger, "error").mockImplementation((): void => {});
    jest.spyOn(logger, "debug").mockImplementation((): void => {});
    jest.spyOn(logger, "warn").mockImplementation((): void => {});
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  describe("QueueWorkflow Redis rolling quota counter and skipExistenceCheck", () => {
    function setupWorkflowEnqueueMocks(initialPostgresCount: number): {
      countBySpy: ReturnType<typeof jest.spyOn>;
      addJobSpy: ReturnType<typeof jest.spyOn>;
      createLogSpy: ReturnType<typeof jest.spyOn>;
    } {
      const workflow: Workflow = new Workflow();
      workflow._id = WORKFLOW_ID.toString();
      workflow.isEnabled = true;
      workflow.projectId = PROJECT_ID;

      jest
        .spyOn(WorkflowService, "findOneById")
        .mockResolvedValue(workflow as never);

      jest.spyOn(ProjectService, "getCurrentPlan").mockResolvedValue({
        plan: PlanType.Growth,
        isSubscriptionUnpaid: false,
      } as never);

      jest
        .spyOn(WorkflowVariableService, "findBy")
        .mockResolvedValue([] as never);

      const countBySpy: ReturnType<typeof jest.spyOn> = jest
        .spyOn(WorkflowLogService, "countBy")
        .mockResolvedValue(new PositiveNumber(initialPostgresCount) as never);

      const createLogSpy: ReturnType<typeof jest.spyOn> = jest
        .spyOn(WorkflowLogService, "create")
        .mockImplementation(async (args: { data: WorkflowLog }) => {
          args.data._id = ObjectID.generate().toString();
          return args.data as never;
        });

      const addJobSpy: ReturnType<typeof jest.spyOn> = jest
        .spyOn(Queue, "addJob")
        .mockResolvedValue({} as never);

      return { countBySpy, addJobSpy, createLogSpy };
    }

    test("lazily seeds the 30-day quota from Postgres once, serves subsequent triggers from Redis, increments on enqueue, and enforces the limit", async () => {
      const fakeRedis: FakeRedisStore = createFakeRedisStore();
      jest.spyOn(Redis, "isConnected").mockReturnValue(true);
      jest.spyOn(Redis, "getClient").mockReturnValue(fakeRedis as never);

      // Growth plan limit is 500; seed at 498 so 2 runs succeed and the 3rd is refused.
      const { countBySpy, addJobSpy, createLogSpy } =
        setupWorkflowEnqueueMocks(498);

      // Trigger 1: misses Redis -> reads Postgres once, seeds Redis with 498, increments to 499.
      await QueueWorkflow.addWorkflowToQueue({
        workflowId: WORKFLOW_ID,
        returnValues: {},
      });
      // Trigger 2: hits Redis (499 < 500) -> 0 Postgres countBy, increments to 500.
      await QueueWorkflow.addWorkflowToQueue({
        workflowId: WORKFLOW_ID,
        returnValues: {},
      });
      // Trigger 3: hits Redis (500 >= 500) -> refused without calling Postgres or Queue.addJob!
      await QueueWorkflow.addWorkflowToQueue({
        workflowId: WORKFLOW_ID,
        returnValues: {},
      });

      expect(countBySpy).toHaveBeenCalledTimes(1);
      expect(fakeRedis.set).toHaveBeenCalledTimes(1);
      expect(fakeRedis.eval).toHaveBeenCalledTimes(2);
      expect(addJobSpy).toHaveBeenCalledTimes(2);

      // One-off runs pass skipExistenceCheck: true.
      const firstOptions: Record<string, unknown> = addJobSpy.mock
        .calls[0]![4] as Record<string, unknown>;
      expect(firstOptions["skipExistenceCheck"]).toBe(true);

      // Third log recorded WorkflowCountExceeded.
      const thirdLog: WorkflowLog = (
        createLogSpy.mock.calls[2]![0] as { data: WorkflowLog }
      ).data;
      expect(thirdLog.workflowStatus).toBe(
        WorkflowStatus.WorkflowCountExceeded,
      );
    });

    test("falls back cleanly to Postgres countBy when Redis fails", async () => {
      jest.spyOn(Redis, "isConnected").mockReturnValue(true);
      jest.spyOn(Redis, "getClient").mockReturnValue({
        get: jest.fn(async () => {
          throw new Error("Valkey read timeout");
        }),
        set: jest.fn(async () => {
          throw new Error("Valkey write timeout");
        }),
        eval: jest.fn(async () => {
          throw new Error("Valkey eval timeout");
        }),
      } as never);

      const { countBySpy, addJobSpy } = setupWorkflowEnqueueMocks(10);

      await QueueWorkflow.addWorkflowToQueue({
        workflowId: WORKFLOW_ID,
        returnValues: {},
      });

      expect(countBySpy).toHaveBeenCalledTimes(1);
      expect(addJobSpy).toHaveBeenCalledTimes(1);
    });

    test("addResumeJobToQueue passes skipExistenceCheck: true", async () => {
      const addJobSpy: ReturnType<typeof jest.spyOn> = jest
        .spyOn(Queue, "addJob")
        .mockResolvedValue({} as never);

      await QueueWorkflow.addResumeJobToQueue({
        workflowId: WORKFLOW_ID,
        workflowLogId: WORKFLOW_LOG_ID,
        delayInMs: 5_000,
        jobIdDiscriminator: "1",
      });

      expect(addJobSpy).toHaveBeenCalledTimes(1);
      expect(addJobSpy.mock.calls[0]![4]).toEqual({
        delayInMs: 5_000,
        skipExistenceCheck: true,
      });
    });
  });

  describe("RunWorkflow startup coalescing and log/resumeData size caps", () => {
    const registry: Record<string, ComponentCode | undefined> =
      Components as unknown as Record<string, ComponentCode | undefined>;

    const TEST_COMPONENT_ID: string = "ScaleTestTriggerComponent";
    const TEST_METADATA: ComponentMetadata = {
      id: TEST_COMPONENT_ID,
      title: "Scale Test Trigger",
      category: "Test",
      description: "Test trigger",
      iconProp: IconProp.Workflow,
      componentType: ComponentType.Trigger,
      arguments: [],
      returnValues: [],
      inPorts: [],
      outPorts: [],
    };
    const TEST_NODE: NodeDataProp = {
      error: "",
      id: "scale-trigger-1",
      internalId: "scale-trigger-1-internal",
      nodeType: NodeType.Node,
      metadata: TEST_METADATA,
      metadataId: TEST_COMPONENT_ID,
      arguments: {},
      returnValues: {},
      componentType: ComponentType.Trigger,
    };

    afterEach(() => {
      delete registry[TEST_COMPONENT_ID];
    });

    test("coalesces Running status, startedAt, and runAs columns into a single startup DB update", async () => {
      registry[TEST_COMPONENT_ID] = {
        run: async (): Promise<RunReturnType> => {
          return { returnValues: {}, executePort: undefined };
        },
      } as unknown as ComponentCode;

      const workflow: Workflow = new Workflow();
      workflow.id = WORKFLOW_ID;
      workflow.projectId = PROJECT_ID;
      workflow.isEnabled = true;
      workflow.name = "Coalesced Startup Workflow";
      workflow.graph = { nodes: [], edges: [] };

      jest
        .spyOn(WorkflowService, "findOneById")
        .mockResolvedValue(workflow as never);

      const updateSpy: ReturnType<typeof jest.spyOn> = jest
        .spyOn(WorkflowLogService, "updateColumnsByIdWithoutHooks")
        .mockResolvedValue(undefined as never);

      const runner: RunWorkflow = new RunWorkflow();
      jest.spyOn(runner, "makeRunStack").mockResolvedValue({
        startWithComponentId: TEST_NODE.id,
        stack: { [TEST_NODE.id]: { node: TEST_NODE, outPorts: {} } },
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
        workflowId: WORKFLOW_ID,
        workflowLogId: WORKFLOW_LOG_ID,
        timeout: 5_000,
      });

      // Exactly 2 writes total: 1 coalesced startup write + 1 completion write (previously 3!).
      expect(updateSpy).toHaveBeenCalledTimes(2);
      const startupData: Record<string, unknown> = (
        updateSpy.mock.calls[0]![0] as { data: Record<string, unknown> }
      ).data;
      expect(startupData["workflowStatus"]).toBe(WorkflowStatus.Running);
      expect(startupData["startedAt"]).toBeInstanceOf(Date);
      expect(startupData["runAs"]).toBe(WorkflowRunAs.Default);
    });

    /*
     * A schedule's firing is counted in Valkey for the plan as its row is
     * written (#12482; WorkflowRunQuotaValkey, with billing on). Here the
     * project has no plan, as with billing off on every self-hosted install:
     * there is no count, so a firing does not ask Valkey for one. The plan
     * is pinned to none, as the firing asks for it (#12521) and CI's
     * config.env turns billing on.
     */
    test("a schedule's firing does not touch the plan's run count where there are no plans", async () => {
      registry[TEST_COMPONENT_ID] = {
        run: async (): Promise<RunReturnType> => {
          return { returnValues: {}, executePort: undefined };
        },
      } as unknown as ComponentCode;

      const workflow: Workflow = new Workflow();
      workflow.id = WORKFLOW_ID;
      workflow.projectId = PROJECT_ID;
      workflow.isEnabled = true;
      workflow.name = "Nightly export";
      workflow.graph = { nodes: [], edges: [] };

      jest
        .spyOn(WorkflowService, "findOneById")
        .mockResolvedValue(workflow as never);

      jest.spyOn(ProjectService, "getCurrentPlan").mockResolvedValue({
        plan: null,
        isSubscriptionUnpaid: false,
      } as never);

      const createLogSpy: ReturnType<typeof jest.spyOn> = jest
        .spyOn(WorkflowLogService, "create")
        .mockImplementation(async (args: { data: WorkflowLog }) => {
          args.data._id = WORKFLOW_LOG_ID.toString();
          return args.data as never;
        });

      jest
        .spyOn(WorkflowLogService, "updateColumnsByIdWithoutHooks")
        .mockResolvedValue(undefined as never);

      const countSpy: ReturnType<typeof jest.spyOn> = jest.spyOn(
        QueueWorkflow,
        "incrementMonthlyWorkflowRunCount",
      );
      const runner: RunWorkflow = new RunWorkflow();
      jest.spyOn(runner, "makeRunStack").mockResolvedValue({
        startWithComponentId: TEST_NODE.id,
        stack: { [TEST_NODE.id]: { node: TEST_NODE, outPorts: {} } },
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
        workflowId: WORKFLOW_ID,
        workflowLogId: null,
        timeout: 5_000,
      });

      // The firing's row was written: it is a run, and it ran.
      expect(createLogSpy).toHaveBeenCalledTimes(1);
      expect(
        (createLogSpy.mock.calls[0]![0] as { data: WorkflowLog }).data
          .workflowStatus,
      ).toBe(WorkflowStatus.Running);
      expect(countSpy).not.toHaveBeenCalled();
    });

    test("capWorkflowLogsText truncates oversized logs while preserving both head and tail", () => {
      const head: string = "START_MARKER_" + "A".repeat(3000);
      const tail: string = "B".repeat(3000) + "_END_MARKER";
      const capped: string = capWorkflowLogsText(head + tail, 2000);

      expect(capped.length).toBeLessThanOrEqual(2000);
      expect(capped).toContain("START_MARKER_");
      expect(capped).toContain("_END_MARKER");
      expect(capped).toContain("truncated");
    });

    test("assertResumeDataWithinLimit allows small payloads and rejects oversized resumeData", () => {
      expect(() => {
        assertResumeDataWithinLimit(
          { pendingStack: ["a"], executedComponents: [] },
          4096,
        );
      }).not.toThrow();

      expect(() => {
        assertResumeDataWithinLimit(
          { huge: "x".repeat(5000) } as unknown as JSONObject,
          2048,
        );
      }).toThrow(BadDataException);
    });
  });

  describe("RunRunbook hook-free step persistence", () => {
    function makeStep(id: string): RunbookStep {
      return {
        id,
        order: 0,
        type: RunbookStepType.JavaScript,
        title: `Step ${id}`,
        config: { code: "return 'ok';" } as unknown as RunbookStep["config"],
      };
    }

    function makeExecution(steps: Array<RunbookStep>): RunbookExecution {
      const stepExecs: Array<RunbookStepExecutionState> = steps.map(
        (step: RunbookStep): RunbookStepExecutionState => {
          return {
            step,
            status: RunbookStepExecutionStatus.Pending,
          };
        },
      );

      return {
        _id: ObjectID.generate().toString(),
        projectId: PROJECT_ID,
        runbookId: ObjectID.generate(),
        runbookNameSnapshot: "Restart API",
        status: RunbookExecutionStatus.Scheduled,
        stepExecutions: stepExecs,
      } as unknown as RunbookExecution;
    }

    test("uses updateColumnsByIdWithoutHooks for startup and intermediate steps, and one updateOneById on terminal completion", async () => {
      const execution: RunbookExecution = makeExecution([
        makeStep("step-1"),
        makeStep("step-2"),
        makeStep("step-3"),
      ]);

      jest
        .spyOn(RunbookExecutionService, "findOneById")
        .mockResolvedValue(execution);

      const hookFreeSpy: ReturnType<typeof jest.spyOn> = jest
        .spyOn(RunbookExecutionService, "updateColumnsByIdWithoutHooks")
        .mockResolvedValue(undefined as never);

      const fullUpdateSpy: ReturnType<typeof jest.spyOn> = jest
        .spyOn(RunbookExecutionService, "updateOneById")
        .mockResolvedValue(1 as never);

      jest.spyOn(StepExecutors, "runJavaScriptStep").mockResolvedValue({
        success: true,
        output: "done",
      });

      const runner: RunRunbook = new RunRunbook();
      await runner.runExecution({
        runbookExecutionId: new ObjectID(execution._id!),
      });

      // Startup + 2 writes per step (Running + post-step Running) = 7 hook-free writes.
      expect(hookFreeSpy).toHaveBeenCalledTimes(7);

      // Terminal completion is a single updateOneById combining stepExecutions, status, and completedAt.
      expect(fullUpdateSpy).toHaveBeenCalledTimes(1);
      const terminalData: Record<string, unknown> = (
        fullUpdateSpy.mock.calls[0]![0] as { data: Record<string, unknown> }
      ).data;
      expect(terminalData["status"]).toBe(RunbookExecutionStatus.Completed);
      expect(terminalData["completedAt"]).toBeInstanceOf(Date);
      expect(Array.isArray(terminalData["stepExecutions"])).toBe(true);
    });

    test("performs one updateOneById on terminal failure including stepExecutions and failureReason", async () => {
      const execution: RunbookExecution = makeExecution([
        makeStep("step-1"),
        makeStep("step-2"),
      ]);

      jest
        .spyOn(RunbookExecutionService, "findOneById")
        .mockResolvedValue(execution);

      const hookFreeSpy: ReturnType<typeof jest.spyOn> = jest
        .spyOn(RunbookExecutionService, "updateColumnsByIdWithoutHooks")
        .mockResolvedValue(undefined as never);

      const fullUpdateSpy: ReturnType<typeof jest.spyOn> = jest
        .spyOn(RunbookExecutionService, "updateOneById")
        .mockResolvedValue(1 as never);

      jest.spyOn(StepExecutors, "runJavaScriptStep").mockResolvedValue({
        success: false,
        output: "",
        errorMessage: "boom",
      });

      const runner: RunRunbook = new RunRunbook();
      await runner.runExecution({
        runbookExecutionId: new ObjectID(execution._id!),
      });

      // Startup + step-1 Running = 2 hook-free writes; no extra Running write before Failed!
      expect(hookFreeSpy).toHaveBeenCalledTimes(2);
      expect(fullUpdateSpy).toHaveBeenCalledTimes(1);

      const failedData: Record<string, unknown> = (
        fullUpdateSpy.mock.calls[0]![0] as { data: Record<string, unknown> }
      ).data;
      expect(failedData["status"]).toBe(RunbookExecutionStatus.Failed);
      expect(failedData["completedAt"]).toBeInstanceOf(Date);
      expect(String(failedData["failureReason"])).toContain("boom");
      expect(Array.isArray(failedData["stepExecutions"])).toBe(true);
    });
  });
});
