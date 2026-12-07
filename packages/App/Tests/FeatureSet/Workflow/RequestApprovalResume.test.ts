import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import Workflow from "Common/Models/DatabaseModels/Workflow";
import WorkflowLog from "Common/Models/DatabaseModels/WorkflowLog";
import ProjectService from "Common/Server/Services/ProjectService";
import WorkflowLogService from "Common/Server/Services/WorkflowLogService";
import WorkflowService from "Common/Server/Services/WorkflowService";
import ComponentCode, {
  RunOptions,
  RunReturnType,
} from "Common/Server/Types/Workflow/ComponentCode";
import RequestApproval from "Common/Server/Types/Workflow/Components/Approval/RequestApproval";
import Components from "Common/Server/Types/Workflow/Components/Index";
import { UnifiedApprovalServiceClass } from "Common/Server/Utils/Approval/UnifiedApprovalService";
import WorkflowApprovalAdapter from "Common/Server/Utils/Approval/WorkflowApprovalAdapter";
import {
  InMemoryWorkflowApprovalStorageBackend,
  WorkflowApprovalRecord,
  WorkflowApprovalStoreClass,
} from "Common/Server/Utils/Approval/WorkflowApprovalStore";
import {
  UnifiedApprovalDecisionAction,
  UnifiedApprovalDecisionResult,
  UnifiedApprovalEngine,
  UnifiedApprovalStatus,
} from "Common/Types/Approval/UnifiedApproval";
import DatabaseCommonInteractionProps from "Common/Types/BaseDatabase/DatabaseCommonInteractionProps";
import IconProp from "Common/Types/Icon/IconProp";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import Permission, {
  UserPermission,
  UserTenantAccessPermission,
} from "Common/Types/Permission";
import ComponentMetadata, {
  ComponentType,
  NodeDataProp,
  NodeType,
} from "Common/Types/Workflow/Component";
import ComponentID from "Common/Types/Workflow/ComponentID";
import WorkflowStatus from "Common/Types/Workflow/WorkflowStatus";
import QueueWorkflow from "../../../FeatureSet/Workflow/Services/QueueWorkflow";
import RunWorkflow, {
  RunStack,
  StorageMap,
} from "../../../FeatureSet/Workflow/Services/RunWorkflow";

const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const WORKFLOW_ID: ObjectID = new ObjectID(
  "22222222-2222-4222-8222-222222222222",
);
const WORKFLOW_LOG_ID: ObjectID = new ObjectID(
  "33333333-3333-4333-8333-333333333333",
);
const APPROVER_ID: ObjectID = new ObjectID(
  "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb",
);

const EMPTY_STORAGE_MAP: StorageMap = {
  local: {
    variables: {},
    components: {},
  },
  global: {
    variables: {},
  },
};

function buildApproverProps(): DatabaseCommonInteractionProps {
  const rows: Array<UserPermission> = [
    {
      _type: "UserPermission",
      permission: Permission.ProjectAdmin,
      labelIds: [],
    },
  ];
  const tenantAccess: UserTenantAccessPermission = {
    _type: "UserTenantAccessPermission",
    projectId: PROJECT_ID,
    permissions: rows,
  };

  return {
    tenantId: PROJECT_ID,
    userId: APPROVER_ID,
    userTenantAccessPermission: {
      [PROJECT_ID.toString()]: tenantAccess,
    },
    isMultiTenantRequest: false,
  };
}

function makeSimpleMetadata(
  id: string,
  componentType: ComponentType,
  outPortId?: string,
): ComponentMetadata {
  return {
    id,
    title: id,
    category: "Test",
    description: `${id} test component`,
    iconProp: IconProp.Workflow,
    componentType,
    arguments: [],
    returnValues: [],
    inPorts:
      componentType === ComponentType.Component
        ? [{ id: "in", title: "In", description: "In" }]
        : [],
    outPorts: outPortId
      ? [{ id: outPortId, title: outPortId, description: outPortId }]
      : [],
  };
}

function makeNode(
  id: string,
  metadata: ComponentMetadata,
  args: JSONObject = {},
): NodeDataProp {
  return {
    error: "",
    id,
    internalId: `${id}-internal`,
    nodeType: NodeType.Node,
    metadata,
    metadataId: metadata.id,
    arguments: args,
    returnValues: {},
    componentType: metadata.componentType,
  };
}

function makeWorkflow(): Workflow {
  const wf: Workflow = new Workflow();
  wf.id = WORKFLOW_ID;
  wf.projectId = PROJECT_ID;
  wf.isEnabled = true;
  wf.isArchived = false;
  wf.name = "Safe Production Deployment";
  wf.graph = {
    nodes: [],
    edges: [],
  };
  return wf;
}

describe("RunWorkflow durable suspend & resume with RequestApproval", () => {
  let currentNow: Date;
  let store: WorkflowApprovalStoreClass;
  let unifiedService: UnifiedApprovalServiceClass;
  let requestApprovalComponent: RequestApproval;
  let savedLogState: {
    workflowStatus?: WorkflowStatus;
    logs?: string;
    resumeData?: JSONObject | null;
    resumeAt?: Date | null;
    stepTrace?: unknown;
  };
  let executedBranches: Array<{ branch: string; args: JSONObject }>;
  let queuedResumeJobs: Array<{
    workflowId: ObjectID;
    workflowLogId: ObjectID;
    delayInMs: number;
    jobIdDiscriminator: string;
  }>;
  let originalRequestApproval: ComponentCode | undefined;

  const TRIGGER_META_ID: string = "test-approval-trigger";
  const APPROVED_META_ID: string = "test-approved-branch";
  const REJECTED_META_ID: string = "test-rejected-branch";
  const TIMED_OUT_META_ID: string = "test-timed-out-branch";

  beforeEach(() => {
    currentNow = new Date("2026-07-01T14:00:00.000Z");
    savedLogState = {};
    executedBranches = [];
    queuedResumeJobs = [];

    const backend: InMemoryWorkflowApprovalStorageBackend =
      new InMemoryWorkflowApprovalStorageBackend(() => {
        return currentNow;
      });
    store = new WorkflowApprovalStoreClass(backend);
    store.registerResumer(
      async (data: {
        projectId: ObjectID;
        workflowId: ObjectID;
        workflowLogId: ObjectID;
        approvalId: string;
        status: UnifiedApprovalStatus;
      }): Promise<void> => {
        await QueueWorkflow.addResumeJobToQueue({
          workflowId: data.workflowId,
          workflowLogId: data.workflowLogId,
          delayInMs: 0,
          jobIdDiscriminator: `approval-${data.status.toLowerCase()}-${Date.now()}`,
        });
      },
    );

    const adapter: WorkflowApprovalAdapter = new WorkflowApprovalAdapter(store);
    unifiedService = new UnifiedApprovalServiceClass([adapter]);

    requestApprovalComponent = new RequestApproval({
      store,
      nowProvider: () => {
        return currentNow;
      },
    });

    const registry: Record<string, ComponentCode> = Components as Record<
      string,
      ComponentCode
    >;
    originalRequestApproval = registry[ComponentID.RequestApproval];
    registry[ComponentID.RequestApproval] = requestApprovalComponent;

    const triggerMeta: ComponentMetadata = makeSimpleMetadata(
      TRIGGER_META_ID,
      ComponentType.Trigger,
      "out",
    );
    const approvedMeta: ComponentMetadata = makeSimpleMetadata(
      APPROVED_META_ID,
      ComponentType.Component,
    );
    const rejectedMeta: ComponentMetadata = makeSimpleMetadata(
      REJECTED_META_ID,
      ComponentType.Component,
    );
    const timedOutMeta: ComponentMetadata = makeSimpleMetadata(
      TIMED_OUT_META_ID,
      ComponentType.Component,
    );

    registry[TRIGGER_META_ID] = {
      getMetadata: () => {
        return triggerMeta;
      },
      run: async (): Promise<RunReturnType> => {
        return {
          returnValues: { started: true },
          executePort: triggerMeta.outPorts[0],
        };
      },
    } as unknown as ComponentCode;

    const makeBranchComponent: (
      branchName: string,
      meta: ComponentMetadata,
    ) => ComponentCode = (
      branchName: string,
      meta: ComponentMetadata,
    ): ComponentCode => {
      return {
        getMetadata: () => {
          return meta;
        },
        run: async (
          args: JSONObject,
          _options: RunOptions,
        ): Promise<RunReturnType> => {
          executedBranches.push({ branch: branchName, args });
          return {
            returnValues: { branch: branchName },
            executePort: undefined,
          };
        },
      } as unknown as ComponentCode;
    };

    registry[APPROVED_META_ID] = makeBranchComponent("approved", approvedMeta);
    registry[REJECTED_META_ID] = makeBranchComponent("rejected", rejectedMeta);
    registry[TIMED_OUT_META_ID] = makeBranchComponent(
      "timed-out",
      timedOutMeta,
    );

    jest.spyOn(ProjectService, "isProjectBlocked").mockResolvedValue(false);
    jest
      .spyOn(WorkflowService, "findOneById")
      .mockResolvedValue(makeWorkflow());
    jest
      .spyOn(WorkflowLogService, "updateColumnsByIdWithoutHooks")
      .mockImplementation(async (update: { data: Record<string, unknown> }) => {
        savedLogState = {
          ...savedLogState,
          ...(update.data as typeof savedLogState),
        };
      });
    jest
      .spyOn(WorkflowLogService, "findOneById")
      .mockImplementation(async () => {
        const log: WorkflowLog = new WorkflowLog();
        log.id = WORKFLOW_LOG_ID;
        if (savedLogState.workflowStatus !== undefined) {
          log.workflowStatus = savedLogState.workflowStatus;
        }
        if (savedLogState.logs !== undefined) {
          log.logs = savedLogState.logs;
        }
        log.resumeData = savedLogState.resumeData as JSONObject;
        log.stepTrace = savedLogState.stepTrace as JSONObject;
        log.isTestRun = false;
        return log;
      });
    jest
      .spyOn(QueueWorkflow, "addResumeJobToQueue")
      .mockImplementation(
        async (props: {
          workflowId: ObjectID;
          workflowLogId: ObjectID;
          delayInMs: number;
          jobIdDiscriminator: string;
        }): Promise<void> => {
          queuedResumeJobs.push(props);
        },
      );
  });

  afterEach(() => {
    const registry: Record<string, ComponentCode> = Components as Record<
      string,
      ComponentCode
    >;
    if (originalRequestApproval) {
      registry[ComponentID.RequestApproval] = originalRequestApproval;
    }
    delete registry[TRIGGER_META_ID];
    delete registry[APPROVED_META_ID];
    delete registry[REJECTED_META_ID];
    delete registry[TIMED_OUT_META_ID];
    jest.restoreAllMocks();
  });

  function buildRunStack(): RunStack {
    const triggerNode: NodeDataProp = makeNode(
      "trigger-node",
      makeSimpleMetadata(TRIGGER_META_ID, ComponentType.Trigger, "out"),
    );
    const approvalNode: NodeDataProp = makeNode(
      "approval-node",
      requestApprovalComponent.getMetadata(),
      {
        title: "Approve production deploy",
        summary: "Deploy billing-service v4.2.0",
        "risk-level": "High",
        "timeout-minutes": 20,
        "required-approvals": 1,
      },
    );
    const approvedNode: NodeDataProp = makeNode(
      "approved-node",
      makeSimpleMetadata(APPROVED_META_ID, ComponentType.Component),
    );
    const rejectedNode: NodeDataProp = makeNode(
      "rejected-node",
      makeSimpleMetadata(REJECTED_META_ID, ComponentType.Component),
    );
    const timedOutNode: NodeDataProp = makeNode(
      "timed-out-node",
      makeSimpleMetadata(TIMED_OUT_META_ID, ComponentType.Component),
    );

    return {
      startWithComponentId: triggerNode.id,
      stack: {
        [triggerNode.id]: {
          node: triggerNode,
          outPorts: { out: [approvalNode.id] },
        },
        [approvalNode.id]: {
          node: approvalNode,
          outPorts: {
            approved: [approvedNode.id],
            rejected: [rejectedNode.id],
            "timed-out": [timedOutNode.id],
          },
        },
        [approvedNode.id]: { node: approvedNode, outPorts: {} },
        [rejectedNode.id]: { node: rejectedNode, outPorts: {} },
        [timedOutNode.id]: { node: timedOutNode, outPorts: {} },
      },
    };
  }

  function makePreparedRunner(runStack: RunStack): RunWorkflow {
    const runner: RunWorkflow = new RunWorkflow();
    jest.spyOn(runner, "makeRunStack").mockResolvedValue(runStack);
    jest.spyOn(runner, "getVariables").mockResolvedValue({
      storageMap: {
        local: {
          variables: { ...EMPTY_STORAGE_MAP.local.variables },
          components: {},
        },
        global: {
          variables: {},
        },
      },
      variables: [],
    });
    return runner;
  }

  test("suspends at RequestApproval, wakes on UnifiedApproval Approve, runs Approved branch, and ignores late timeout job", async () => {
    const runStack: RunStack = buildRunStack();
    const initialRunner: RunWorkflow = makePreparedRunner(runStack);

    await initialRunner.runWorkflow({
      arguments: {},
      workflowId: WORKFLOW_ID,
      workflowLogId: WORKFLOW_LOG_ID,
      timeout: 30_000,
    });

    // Workflow parked in Waiting state with approval-node at the front of pendingStack.
    expect(savedLogState.workflowStatus).toBe(WorkflowStatus.Waiting);
    expect(savedLogState.resumeData).toBeTruthy();
    expect(savedLogState.resumeData!["pendingStack"]).toEqual([
      "approval-node",
    ]);
    expect(savedLogState.resumeData!["executedComponents"]).toEqual([
      "trigger-node",
    ]);
    expect(executedBranches).toHaveLength(0);
    // Timeout resume job queued with 20-minute delay.
    expect(queuedResumeJobs).toHaveLength(1);
    expect(queuedResumeJobs[0]!.delayInMs).toBe(20 * 60 * 1000);

    // Approver decides Approve via UnifiedApprovalService.
    const approvalId: string = `${WORKFLOW_LOG_ID.toString()}:approval-node`;
    const record: WorkflowApprovalRecord | null = await store.getApproval(
      PROJECT_ID,
      approvalId,
    );
    expect(record).not.toBeNull();

    currentNow = new Date("2026-07-01T14:04:00.000Z");
    await unifiedService.decideApproval({
      projectId: PROJECT_ID,
      engine: UnifiedApprovalEngine.Workflow,
      sourceRecordId: approvalId,
      userId: APPROVER_ID,
      props: buildApproverProps(),
      request: {
        action: UnifiedApprovalDecisionAction.Approve,
        reason: "Looks good",
        planFingerprint: record!.planFingerprint,
      },
      now: currentNow,
    });

    // Resumer scheduled an immediate resume job (delayInMs === 0).
    expect(queuedResumeJobs).toHaveLength(2);
    expect(queuedResumeJobs[1]!.delayInMs).toBe(0);

    // Execute the resumed run.
    const resumeRunner: RunWorkflow = makePreparedRunner(runStack);
    await resumeRunner.runWorkflow({
      arguments: {},
      workflowId: WORKFLOW_ID,
      workflowLogId: WORKFLOW_LOG_ID,
      timeout: 30_000,
      isResume: true,
    });

    expect(savedLogState.workflowStatus).toBe(WorkflowStatus.Success);
    expect(savedLogState.resumeData).toBeNull();
    expect(
      executedBranches.map(
        (b: { branch: string; args: JSONObject }): string => {
          return b.branch;
        },
      ),
    ).toEqual(["approved"]);

    // Late timeout resume job arrives after workflow already completed -> exits cleanly without clobbering status.
    const staleRunner: RunWorkflow = makePreparedRunner(runStack);
    await staleRunner.runWorkflow({
      arguments: {},
      workflowId: WORKFLOW_ID,
      workflowLogId: WORKFLOW_LOG_ID,
      timeout: 30_000,
      isResume: true,
    });

    expect(savedLogState.workflowStatus).toBe(WorkflowStatus.Success);
    expect(
      executedBranches.map(
        (b: { branch: string; args: JSONObject }): string => {
          return b.branch;
        },
      ),
    ).toEqual(["approved"]);
  });

  test("wakes on UnifiedApproval Dismiss and executes Rejected branch", async () => {
    const runStack: RunStack = buildRunStack();
    const initialRunner: RunWorkflow = makePreparedRunner(runStack);

    await initialRunner.runWorkflow({
      arguments: {},
      workflowId: WORKFLOW_ID,
      workflowLogId: WORKFLOW_LOG_ID,
      timeout: 30_000,
    });

    const approvalId: string = `${WORKFLOW_LOG_ID.toString()}:approval-node`;
    currentNow = new Date("2026-07-01T14:03:00.000Z");

    const decision: UnifiedApprovalDecisionResult =
      await unifiedService.decideApproval({
        projectId: PROJECT_ID,
        engine: UnifiedApprovalEngine.Workflow,
        sourceRecordId: approvalId,
        userId: APPROVER_ID,
        props: buildApproverProps(),
        request: {
          action: UnifiedApprovalDecisionAction.Dismiss,
          reason: "Hold deploy until incident clears",
        },
        now: currentNow,
      });
    expect(decision.status).toBe(UnifiedApprovalStatus.Dismissed);

    const resumeRunner: RunWorkflow = makePreparedRunner(runStack);
    await resumeRunner.runWorkflow({
      arguments: {},
      workflowId: WORKFLOW_ID,
      workflowLogId: WORKFLOW_LOG_ID,
      timeout: 30_000,
      isResume: true,
    });

    expect(savedLogState.workflowStatus).toBe(WorkflowStatus.Success);
    expect(
      executedBranches.map(
        (b: { branch: string; args: JSONObject }): string => {
          return b.branch;
        },
      ),
    ).toEqual(["rejected"]);
  });

  test("executes TimedOut branch when delayed timeout resume fires past expiry", async () => {
    const runStack: RunStack = buildRunStack();
    const initialRunner: RunWorkflow = makePreparedRunner(runStack);

    await initialRunner.runWorkflow({
      arguments: {},
      workflowId: WORKFLOW_ID,
      workflowLogId: WORKFLOW_LOG_ID,
      timeout: 30_000,
    });

    // Advance past the 20-minute timeout without any human decision.
    currentNow = new Date("2026-07-01T14:21:00.000Z");

    const timeoutRunner: RunWorkflow = makePreparedRunner(runStack);
    await timeoutRunner.runWorkflow({
      arguments: {},
      workflowId: WORKFLOW_ID,
      workflowLogId: WORKFLOW_LOG_ID,
      timeout: 30_000,
      isResume: true,
    });

    expect(savedLogState.workflowStatus).toBe(WorkflowStatus.Success);
    expect(
      executedBranches.map(
        (b: { branch: string; args: JSONObject }): string => {
          return b.branch;
        },
      ),
    ).toEqual(["timed-out"]);
  });
});
