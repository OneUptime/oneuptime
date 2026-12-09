import { beforeEach, describe, expect, test } from "@jest/globals";
import {
  UnifiedApprovalDecisionAction,
  UnifiedApprovalDecisionResult,
  UnifiedApprovalEngine,
  UnifiedApprovalItem,
  UnifiedApprovalListResult,
  UnifiedApprovalRiskLevel,
  UnifiedApprovalStatus,
  UnifiedApprovalSubjectType,
} from "../../../../../Types/Approval/UnifiedApproval";
import DatabaseCommonInteractionProps from "../../../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import Email from "../../../../../Types/Email";
import BadDataException from "../../../../../Types/Exception/BadDataException";
import Exception from "../../../../../Types/Exception/Exception";
import NotAuthorizedException from "../../../../../Types/Exception/NotAuthorizedException";
import NotFoundException from "../../../../../Types/Exception/NotFoundException";
import { JSONArray, JSONObject, JSONValue } from "../../../../../Types/JSON";
import ObjectID from "../../../../../Types/ObjectID";
import Permission, {
  UserPermission,
  UserTenantAccessPermission,
} from "../../../../../Types/Permission";
import { Port } from "../../../../../Types/Workflow/Component";
import ComponentID from "../../../../../Types/Workflow/ComponentID";
import { MAX_WORKFLOW_APPROVAL_NOTIFY_CHANNELS } from "../../../../../Types/Workflow/Components/Approval";
import {
  RunOptions,
  RunReturnType,
} from "../../../../../Server/Types/Workflow/ComponentCode";
import RequestApproval from "../../../../../Server/Types/Workflow/Components/Approval/RequestApproval";
import { UnifiedApprovalServiceClass } from "../../../../../Server/Utils/Approval/UnifiedApprovalService";
import WorkflowApprovalAdapter from "../../../../../Server/Utils/Approval/WorkflowApprovalAdapter";
import {
  WorkflowApprovalNotificationTransport,
  WorkflowApprovalNotifyTarget,
  parseWorkflowApprovalNotifyTargets,
} from "../../../../../Server/Utils/Approval/WorkflowApprovalNotifier";
import {
  InMemoryWorkflowApprovalStorageBackend,
  RecordWorkflowApprovalDecisionResult,
  WorkflowApprovalRecord,
  WorkflowApprovalResumer,
  WorkflowApprovalStoreClass,
} from "../../../../../Server/Utils/Approval/WorkflowApprovalStore";
import {
  MattermostApprovalCard,
  SlackApprovalCard,
  TeamsAdaptiveCard,
} from "../../../../../Server/Utils/Workspace/UnifiedApprovalCardBuilder";

const PROJECT_A: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const PROJECT_B: ObjectID = new ObjectID(
  "22222222-2222-4222-8222-222222222222",
);
const WORKFLOW_ID: ObjectID = new ObjectID(
  "33333333-3333-4333-8333-333333333333",
);
const WORKFLOW_LOG_ID: ObjectID = new ObjectID(
  "44444444-4444-4444-8444-444444444444",
);
const USER_REQUESTER: ObjectID = new ObjectID(
  "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa",
);
const USER_APPROVER_1: ObjectID = new ObjectID(
  "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb",
);
const USER_APPROVER_2: ObjectID = new ObjectID(
  "cccccccc-cccc-4ccc-8ccc-cccccccccccc",
);
const USER_VIEWER: ObjectID = new ObjectID(
  "dddddddd-dddd-4ddd-8ddd-dddddddddddd",
);

function buildTenantProps(data: {
  projectId?: ObjectID | undefined;
  userId: ObjectID;
  permissions?: Array<Permission> | undefined;
}): DatabaseCommonInteractionProps {
  const projectId: ObjectID = data.projectId || PROJECT_A;
  const permissionList: Array<Permission> = data.permissions || [
    Permission.ProjectAdmin,
  ];
  const rows: Array<UserPermission> = permissionList.map(
    (permission: Permission): UserPermission => {
      return {
        _type: "UserPermission",
        permission,
        labelIds: [],
      };
    },
  );
  const tenantAccess: UserTenantAccessPermission = {
    _type: "UserTenantAccessPermission",
    projectId,
    permissions: rows,
  };

  return {
    tenantId: projectId,
    userId: data.userId,
    userTenantAccessPermission: {
      [projectId.toString()]: tenantAccess,
    },
    isMultiTenantRequest: false,
  };
}

function buildRunOptions(overrides?: Partial<RunOptions>): {
  options: RunOptions;
  logs: Array<string>;
} {
  const logs: Array<string> = [];
  const options: RunOptions = {
    log: (value: string | JSONObject | Error | JSONArray | JSONValue): void => {
      logs.push(typeof value === "string" ? value : JSON.stringify(value));
    },
    workflowId: overrides?.workflowId || WORKFLOW_ID,
    workflowLogId: overrides?.workflowLogId || WORKFLOW_LOG_ID,
    workflowName: overrides?.workflowName || "Production Rollout Guard",
    projectId: overrides?.projectId || PROJECT_A,
    nodeId: overrides?.nodeId || "approval-step-1",
    isResume: overrides?.isResume ?? false,
    onError: (exception: Exception): Exception => {
      return exception;
    },
    executeWorkflow: async (): Promise<void> => {},
  };

  return { options, logs };
}

describe("RequestApproval Workflow Component + WorkflowApprovalAdapter", () => {
  let currentNow: Date;
  let backend: InMemoryWorkflowApprovalStorageBackend;
  let store: WorkflowApprovalStoreClass;
  let adapter: WorkflowApprovalAdapter;
  let unifiedService: UnifiedApprovalServiceClass;
  let resumerCalls: Array<{
    projectId: ObjectID;
    workflowId: ObjectID;
    workflowLogId: ObjectID;
    approvalId: string;
    status: UnifiedApprovalStatus;
  }>;

  beforeEach(() => {
    currentNow = new Date("2026-07-01T10:00:00.000Z");
    backend = new InMemoryWorkflowApprovalStorageBackend(() => {
      return currentNow;
    });
    store = new WorkflowApprovalStoreClass(backend);
    resumerCalls = [];

    const resumer: WorkflowApprovalResumer = async (data: {
      projectId: ObjectID;
      workflowId: ObjectID;
      workflowLogId: ObjectID;
      approvalId: string;
      status: UnifiedApprovalStatus;
    }): Promise<void> => {
      resumerCalls.push(data);
    };

    store.registerResumer(resumer);
    adapter = new WorkflowApprovalAdapter(store);
    unifiedService = new UnifiedApprovalServiceClass([adapter]);
  });

  test("metadata registers request-approval with approved, rejected, and timed-out ports", () => {
    const component: RequestApproval = new RequestApproval({
      store,
      nowProvider: () => {
        return currentNow;
      },
    });

    expect(component.getMetadata().id).toBe(ComponentID.RequestApproval);
    expect(
      component.getMetadata().outPorts.map((port: Port): string => {
        return port.id;
      }),
    ).toEqual(["approved", "rejected", "timed-out"]);
  });

  test("creates pending approval in UnifiedApproval inbox, suspends, and routes to Approved on decision", async () => {
    const component: RequestApproval = new RequestApproval({
      store,
      nowProvider: () => {
        return currentNow;
      },
    });

    const { options: initialOptions } = buildRunOptions();
    const firstResult: RunReturnType = await component.run(
      {
        title: "Promote payment-api v2.14.0 to production",
        summary: "Canary passed with 0.02% error rate; ready for 100% traffic.",
        "risk-level": "High",
        "timeout-minutes": 30,
        "required-approvals": 1,
        "action-preview": "kubectl rollout promote deploy/payment-api",
        "requested-by-user-id": USER_REQUESTER.toString(),
      },
      initialOptions,
    );

    expect(firstResult.executePort).toBeUndefined();
    expect(firstResult.suspendForMs).toBe(30 * 60 * 1000);
    expect(firstResult.reenterCurrentComponentOnResume).toBe(true);

    const approvalId: string = String(firstResult.returnValues["approval-id"]);
    const fingerprint: string = String(
      firstResult.returnValues["plan-fingerprint"],
    );
    expect(approvalId).toBe(`${WORKFLOW_LOG_ID.toString()}:approval-step-1`);
    expect(firstResult.returnValues["status"]).toBe("Pending");
    expect(fingerprint.length).toBeGreaterThan(8);

    // Appears in Unified Approval Inbox under Workflow engine.
    const approverProps: DatabaseCommonInteractionProps = buildTenantProps({
      userId: USER_APPROVER_1,
      permissions: [Permission.ReadWorkflow, Permission.EditWorkflow],
    });

    const inbox: UnifiedApprovalListResult =
      await unifiedService.listPendingApprovals({
        projectId: PROJECT_A,
        userId: USER_APPROVER_1,
        props: approverProps,
        options: {
          engines: [UnifiedApprovalEngine.Workflow],
          now: currentNow,
        },
      });

    expect(inbox.items).toHaveLength(1);
    const inboxItem: UnifiedApprovalItem = inbox.items[0]!;
    expect(inboxItem.engine).toBe(UnifiedApprovalEngine.Workflow);
    expect(inboxItem.sourceRecordId).toBe(approvalId);
    expect(inboxItem.title).toBe("Promote payment-api v2.14.0 to production");
    expect(inboxItem.riskLevel).toBe(UnifiedApprovalRiskLevel.High);
    expect(inboxItem.subjectType).toBe(UnifiedApprovalSubjectType.Workflow);
    expect(inboxItem.subjectId).toBe(WORKFLOW_ID.toString());
    expect(inboxItem.canCurrentUserApprove).toBe(true);
    expect(inboxItem.requiresPlanFingerprint).toBe(false);
    expect(inboxItem.enforceSeparationOfDuties).toBe(true);
    expect(inboxItem.planFingerprint).toBe(fingerprint);

    // Approve via UnifiedApprovalService.
    currentNow = new Date("2026-07-01T10:05:00.000Z");
    const decisionResult: UnifiedApprovalDecisionResult =
      await unifiedService.decideApproval({
        projectId: PROJECT_A,
        engine: UnifiedApprovalEngine.Workflow,
        sourceRecordId: approvalId,
        userId: USER_APPROVER_1,
        props: approverProps,
        request: {
          action: UnifiedApprovalDecisionAction.Approve,
          reason: "Canary metrics look solid, approved.",
          planFingerprint: fingerprint,
        },
        now: currentNow,
      });

    expect(decisionResult.status).toBe(UnifiedApprovalStatus.Approved);
    expect(resumerCalls).toHaveLength(1);
    expect(resumerCalls[0]!.workflowLogId.toString()).toBe(
      WORKFLOW_LOG_ID.toString(),
    );
    expect(resumerCalls[0]!.status).toBe(UnifiedApprovalStatus.Approved);

    // Re-entering RequestApproval on resume routes deterministically to Approved port.
    const { options: resumeOptions } = buildRunOptions({ isResume: true });
    const resumedResult: RunReturnType = await component.run(
      {
        title: "Promote payment-api v2.14.0 to production",
        summary: "Canary passed with 0.02% error rate; ready for 100% traffic.",
      },
      resumeOptions,
    );

    expect(resumedResult.executePort?.id).toBe("approved");
    expect(resumedResult.reenterCurrentComponentOnResume).toBeUndefined();
    expect(resumedResult.returnValues["approval-id"]).toBe(approvalId);
    expect(resumedResult.returnValues["status"]).toBe("Approved");
    expect(resumedResult.returnValues["approved-by-user-id"]).toBe(
      USER_APPROVER_1.toString(),
    );
    expect(resumedResult.returnValues["approver-user-ids"]).toEqual([
      USER_APPROVER_1.toString(),
    ]);
    expect(resumedResult.returnValues["decision-reason"]).toBe(
      "Canary metrics look solid, approved.",
    );
    expect(resumedResult.returnValues["decided-at"]).toBe(
      "2026-07-01T10:05:00.000Z",
    );
    expect(resumedResult.returnValues["plan-fingerprint"]).toBe(fingerprint);
  });

  test("routes to Rejected port with actor and reason when dismissed in UnifiedApprovalService", async () => {
    const component: RequestApproval = new RequestApproval({
      store,
      nowProvider: () => {
        return currentNow;
      },
    });

    const { options: initialOptions } = buildRunOptions();
    const created: RunReturnType = await component.run(
      {
        title: "Drop staging replicas",
        summary: "Scale staging replicas down to 0 during maintenance.",
      },
      initialOptions,
    );

    const approvalId: string = String(created.returnValues["approval-id"]);
    const approverProps: DatabaseCommonInteractionProps = buildTenantProps({
      userId: USER_APPROVER_1,
      permissions: [Permission.ProjectAdmin],
    });

    currentNow = new Date("2026-07-01T10:03:00.000Z");
    const decision: UnifiedApprovalDecisionResult =
      await unifiedService.decideApproval({
        projectId: PROJECT_A,
        engine: UnifiedApprovalEngine.Workflow,
        sourceRecordId: approvalId,
        userId: USER_APPROVER_1,
        props: approverProps,
        request: {
          action: UnifiedApprovalDecisionAction.Dismiss,
          reason: "QA regression suite is still running on staging.",
        },
        now: currentNow,
      });

    expect(decision.status).toBe(UnifiedApprovalStatus.Dismissed);
    expect(resumerCalls).toHaveLength(1);
    expect(resumerCalls[0]!.status).toBe(UnifiedApprovalStatus.Dismissed);

    const { options: resumeOptions } = buildRunOptions({ isResume: true });
    const resumed: RunReturnType = await component.run(
      { title: "Drop staging replicas", summary: "..." },
      resumeOptions,
    );

    expect(resumed.executePort?.id).toBe("rejected");
    expect(resumed.returnValues["status"]).toBe("Rejected");
    expect(resumed.returnValues["approved-by-user-id"]).toBe(
      USER_APPROVER_1.toString(),
    );
    expect(resumed.returnValues["decision-reason"]).toBe(
      "QA regression suite is still running on staging.",
    );
    expect(resumed.returnValues["approver-user-ids"]).toEqual([]);
  });

  test("routes to TimedOut port when timeout expires and blocks late approvals", async () => {
    const component: RequestApproval = new RequestApproval({
      store,
      nowProvider: () => {
        return currentNow;
      },
    });

    const { options: initialOptions } = buildRunOptions();
    const created: RunReturnType = await component.run(
      {
        title: "Failover primary database",
        summary: "Promote read replica in us-east-2.",
        "timeout-minutes": 15,
      },
      initialOptions,
    );

    const approvalId: string = String(created.returnValues["approval-id"]);
    const fingerprint: string = String(
      created.returnValues["plan-fingerprint"],
    );

    // Advance past 15-minute deadline.
    currentNow = new Date("2026-07-01T10:16:00.000Z");

    // Late decision attempt fails closed.
    const approverProps: DatabaseCommonInteractionProps = buildTenantProps({
      userId: USER_APPROVER_1,
      permissions: [Permission.ProjectAdmin],
    });
    await expect(
      unifiedService.decideApproval({
        projectId: PROJECT_A,
        engine: UnifiedApprovalEngine.Workflow,
        sourceRecordId: approvalId,
        userId: USER_APPROVER_1,
        props: approverProps,
        request: {
          action: UnifiedApprovalDecisionAction.Approve,
          planFingerprint: fingerprint,
        },
        now: currentNow,
      }),
    ).rejects.toThrow(BadDataException);

    // Resumed step marks record expired and routes to timed-out port.
    const { options: resumeOptions } = buildRunOptions({ isResume: true });
    const resumed: RunReturnType = await component.run(
      { title: "Failover primary database", summary: "..." },
      resumeOptions,
    );

    expect(resumed.executePort?.id).toBe("timed-out");
    expect(resumed.returnValues["status"]).toBe("TimedOut");
    expect(resumed.returnValues["approval-id"]).toBe(approvalId);
  });

  test("fails closed to TimedOut on resume if cache entry was evicted by TTL", async () => {
    const component: RequestApproval = new RequestApproval({
      store,
      nowProvider: () => {
        return currentNow;
      },
    });

    const { options: resumeOptions } = buildRunOptions({ isResume: true });
    const resumed: RunReturnType = await component.run(
      { title: "Evicted request", summary: "Cache entry no longer exists." },
      resumeOptions,
    );

    expect(resumed.executePort?.id).toBe("timed-out");
    expect(resumed.returnValues["status"]).toBe("TimedOut");
    expect(resumed.reenterCurrentComponentOnResume).toBeUndefined();
    expect(
      await store.getApproval(
        PROJECT_A,
        `${WORKFLOW_LOG_ID.toString()}:approval-step-1`,
      ),
    ).toBeNull();
  });

  test("enforces 2-person approval: distinct approvers required, blocks duplicate approval, suspends until quorum", async () => {
    const component: RequestApproval = new RequestApproval({
      store,
      nowProvider: () => {
        return currentNow;
      },
    });

    const { options: initialOptions } = buildRunOptions();
    const created: RunReturnType = await component.run(
      {
        title: "Rotate production signing keys",
        summary: "Requires dual sign-off before execution.",
        "risk-level": "Critical",
        "timeout-minutes": 60,
        "required-approvals": 2,
        "requested-by-user-id": USER_REQUESTER.toString(),
      },
      initialOptions,
    );

    const approvalId: string = String(created.returnValues["approval-id"]);
    const fingerprint: string = String(
      created.returnValues["plan-fingerprint"],
    );

    const approver1Props: DatabaseCommonInteractionProps = buildTenantProps({
      userId: USER_APPROVER_1,
      permissions: [Permission.ProjectAdmin],
    });
    const approver2Props: DatabaseCommonInteractionProps = buildTenantProps({
      userId: USER_APPROVER_2,
      permissions: [Permission.ProjectAdmin],
    });

    // First approval moves to AwaitingSecondApproval without resuming workflow to completion.
    currentNow = new Date("2026-07-01T10:10:00.000Z");
    const firstDecision: UnifiedApprovalDecisionResult =
      await unifiedService.decideApproval({
        projectId: PROJECT_A,
        engine: UnifiedApprovalEngine.Workflow,
        sourceRecordId: approvalId,
        userId: USER_APPROVER_1,
        props: approver1Props,
        request: {
          action: UnifiedApprovalDecisionAction.Approve,
          reason: "First sign-off complete",
          planFingerprint: fingerprint,
        },
        now: currentNow,
      });

    expect(firstDecision.status).toBe(
      UnifiedApprovalStatus.AwaitingSecondApproval,
    );
    expect(resumerCalls).toHaveLength(0);

    // Same approver cannot approve a second time.
    const itemForApprover1: UnifiedApprovalItem | null =
      await adapter.getBySourceRecordId(
        {
          projectId: PROJECT_A,
          userId: USER_APPROVER_1,
          props: approver1Props,
          now: currentNow,
        },
        approvalId,
      );
    expect(itemForApprover1?.canCurrentUserApprove).toBe(false);

    await expect(
      unifiedService.decideApproval({
        projectId: PROJECT_A,
        engine: UnifiedApprovalEngine.Workflow,
        sourceRecordId: approvalId,
        userId: USER_APPROVER_1,
        props: approver1Props,
        request: {
          action: UnifiedApprovalDecisionAction.Approve,
          planFingerprint: fingerprint,
        },
        now: currentNow,
      }),
    ).rejects.toThrow(BadDataException);

    // If step is re-entered early while awaiting 2nd approval, it stays suspended.
    const { options: earlyResumeOptions } = buildRunOptions({ isResume: true });
    const midResult: RunReturnType = await component.run(
      { title: "Rotate production signing keys", summary: "..." },
      earlyResumeOptions,
    );
    expect(midResult.executePort).toBeUndefined();
    expect(midResult.reenterCurrentComponentOnResume).toBe(true);
    expect(midResult.suspendForMs).toBe(50 * 60 * 1000);

    // Second distinct approver satisfies quorum and triggers resumer.
    currentNow = new Date("2026-07-01T10:12:00.000Z");
    const secondDecision: UnifiedApprovalDecisionResult =
      await unifiedService.decideApproval({
        projectId: PROJECT_A,
        engine: UnifiedApprovalEngine.Workflow,
        sourceRecordId: approvalId,
        userId: USER_APPROVER_2,
        props: approver2Props,
        request: {
          action: UnifiedApprovalDecisionAction.Approve,
          reason: "Second sign-off verified",
          planFingerprint: fingerprint,
        },
        now: currentNow,
      });

    expect(secondDecision.status).toBe(UnifiedApprovalStatus.Approved);
    expect(resumerCalls).toHaveLength(1);

    const { options: finalResumeOptions } = buildRunOptions({ isResume: true });
    const finalResult: RunReturnType = await component.run(
      { title: "Rotate production signing keys", summary: "..." },
      finalResumeOptions,
    );

    expect(finalResult.executePort?.id).toBe("approved");
    expect(finalResult.returnValues["approved-by-user-id"]).toBe(
      USER_APPROVER_2.toString(),
    );
    expect(finalResult.returnValues["approver-user-ids"]).toEqual([
      USER_APPROVER_1.toString(),
      USER_APPROVER_2.toString(),
    ]);
    expect(finalResult.returnValues["decision-reason"]).toBe(
      "Second sign-off verified",
    );
  });

  test("enforces separation of duties by default and honors allow-self-approval override", async () => {
    const component: RequestApproval = new RequestApproval({
      store,
      nowProvider: () => {
        return currentNow;
      },
    });

    // Default: allow-self-approval is false.
    const { options: opts1 } = buildRunOptions({ nodeId: "sod-strict" });
    const strictCreated: RunReturnType = await component.run(
      {
        title: "Strict SoD Change",
        summary: "Requester cannot self-approve.",
        "requested-by-user-id": USER_REQUESTER.toString(),
      },
      opts1,
    );
    const strictId: string = String(strictCreated.returnValues["approval-id"]);
    const strictFp: string = String(
      strictCreated.returnValues["plan-fingerprint"],
    );

    const requesterProps: DatabaseCommonInteractionProps = buildTenantProps({
      userId: USER_REQUESTER,
      permissions: [Permission.ProjectAdmin],
    });

    const itemForRequester: UnifiedApprovalItem | null =
      await adapter.getBySourceRecordId(
        {
          projectId: PROJECT_A,
          userId: USER_REQUESTER,
          props: requesterProps,
          now: currentNow,
        },
        strictId,
      );
    expect(itemForRequester?.canCurrentUserApprove).toBe(false);
    expect(itemForRequester?.cannotApproveReason).toBeTruthy();

    await expect(
      unifiedService.decideApproval({
        projectId: PROJECT_A,
        engine: UnifiedApprovalEngine.Workflow,
        sourceRecordId: strictId,
        userId: USER_REQUESTER,
        props: requesterProps,
        request: {
          action: UnifiedApprovalDecisionAction.Approve,
          planFingerprint: strictFp,
        },
        now: currentNow,
      }),
    ).rejects.toThrow(BadDataException);

    // Explicit opt-in: allow-self-approval = true.
    const { options: opts2 } = buildRunOptions({ nodeId: "sod-opt-out" });
    const relaxedCreated: RunReturnType = await component.run(
      {
        title: "Self-Approval Allowed Change",
        summary: "Low-risk solo maintenance task.",
        "requested-by-user-id": USER_REQUESTER.toString(),
        "allow-self-approval": true,
      },
      opts2,
    );
    const relaxedId: string = String(
      relaxedCreated.returnValues["approval-id"],
    );
    const relaxedFp: string = String(
      relaxedCreated.returnValues["plan-fingerprint"],
    );

    const selfDecision: UnifiedApprovalDecisionResult =
      await unifiedService.decideApproval({
        projectId: PROJECT_A,
        engine: UnifiedApprovalEngine.Workflow,
        sourceRecordId: relaxedId,
        userId: USER_REQUESTER,
        props: requesterProps,
        request: {
          action: UnifiedApprovalDecisionAction.Approve,
          planFingerprint: relaxedFp,
        },
        now: currentNow,
      });

    expect(selfDecision.status).toBe(UnifiedApprovalStatus.Approved);
  });

  test("rejects mismatched planFingerprint fail-closed", async () => {
    const component: RequestApproval = new RequestApproval({
      store,
      nowProvider: () => {
        return currentNow;
      },
    });

    const { options } = buildRunOptions();
    const created: RunReturnType = await component.run(
      {
        title: "Restart checkout pods",
        summary: "Rolling restart of checkout deployment.",
      },
      options,
    );
    const approvalId: string = String(created.returnValues["approval-id"]);

    const approverProps: DatabaseCommonInteractionProps = buildTenantProps({
      userId: USER_APPROVER_1,
      permissions: [Permission.ProjectAdmin],
    });

    await expect(
      unifiedService.decideApproval({
        projectId: PROJECT_A,
        engine: UnifiedApprovalEngine.Workflow,
        sourceRecordId: approvalId,
        userId: USER_APPROVER_1,
        props: approverProps,
        request: {
          action: UnifiedApprovalDecisionAction.Approve,
          planFingerprint: "0000000000000000",
        },
        now: currentNow,
      }),
    ).rejects.toThrow(BadDataException);
  });

  test("enforces RBAC and strict cross-tenant isolation", async () => {
    const component: RequestApproval = new RequestApproval({
      store,
      nowProvider: () => {
        return currentNow;
      },
    });

    const { options } = buildRunOptions({ projectId: PROJECT_A });
    const created: RunReturnType = await component.run(
      {
        title: "Tenant A secret operation",
        summary: "Must remain isolated to Project A.",
      },
      options,
    );
    const approvalId: string = String(created.returnValues["approval-id"]);
    const fingerprint: string = String(
      created.returnValues["plan-fingerprint"],
    );

    // Project A viewer (ReadWorkflow only) can see item but cannot approve or dismiss.
    const viewerProps: DatabaseCommonInteractionProps = buildTenantProps({
      projectId: PROJECT_A,
      userId: USER_VIEWER,
      permissions: [Permission.ReadWorkflow],
    });

    const viewerItem: UnifiedApprovalItem | null =
      await adapter.getBySourceRecordId(
        {
          projectId: PROJECT_A,
          userId: USER_VIEWER,
          props: viewerProps,
          now: currentNow,
        },
        approvalId,
      );
    expect(viewerItem).not.toBeNull();
    expect(viewerItem?.canCurrentUserApprove).toBe(false);

    await expect(
      unifiedService.decideApproval({
        projectId: PROJECT_A,
        engine: UnifiedApprovalEngine.Workflow,
        sourceRecordId: approvalId,
        userId: USER_VIEWER,
        props: viewerProps,
        request: {
          action: UnifiedApprovalDecisionAction.Approve,
          planFingerprint: fingerprint,
        },
        now: currentNow,
      }),
    ).rejects.toThrow(NotAuthorizedException);

    // Project B admin cannot list, read, or decide Project A's workflow approval.
    const projectBAdminProps: DatabaseCommonInteractionProps = buildTenantProps(
      {
        projectId: PROJECT_B,
        userId: USER_APPROVER_2,
        permissions: [Permission.ProjectAdmin],
      },
    );

    const projectBInbox: UnifiedApprovalListResult =
      await unifiedService.listPendingApprovals({
        projectId: PROJECT_B,
        userId: USER_APPROVER_2,
        props: projectBAdminProps,
        options: {
          engines: [UnifiedApprovalEngine.Workflow],
          now: currentNow,
        },
      });
    expect(projectBInbox.items).toHaveLength(0);

    const projectBItem: UnifiedApprovalItem | null =
      await adapter.getBySourceRecordId(
        {
          projectId: PROJECT_B,
          userId: USER_APPROVER_2,
          props: projectBAdminProps,
          now: currentNow,
        },
        approvalId,
      );
    expect(projectBItem).toBeNull();

    await expect(
      unifiedService.decideApproval({
        projectId: PROJECT_B,
        engine: UnifiedApprovalEngine.Workflow,
        sourceRecordId: approvalId,
        userId: USER_APPROVER_2,
        props: projectBAdminProps,
        request: {
          action: UnifiedApprovalDecisionAction.Approve,
          planFingerprint: fingerprint,
        },
        now: currentNow,
      }),
    ).rejects.toThrow(NotFoundException);

    // Direct store lookup with Project B also returns null.
    expect(await store.getApproval(PROJECT_B, approvalId)).toBeNull();
  });

  test("delivers interactive cards via UnifiedApprovalCardBuilder, tolerates partial failure, deduplicates, and caps targets", async () => {
    const slackCards: Array<{ channel: string; card: SlackApprovalCard }> = [];
    const teamsCards: Array<{ channel: string; card: TeamsAdaptiveCard }> = [];
    const mattermostCards: Array<{
      channel: string;
      card: MattermostApprovalCard;
    }> = [];
    const emails: Array<{ to: string; subject: string; message: string }> = [];

    const transport: WorkflowApprovalNotificationTransport = {
      sendSlackCard: async (data: {
        projectId: ObjectID;
        channel: string;
        card: SlackApprovalCard;
      }): Promise<void> => {
        slackCards.push({ channel: data.channel, card: data.card });
      },
      sendTeamsCard: async (data: {
        projectId: ObjectID;
        channel: string;
        card: TeamsAdaptiveCard;
      }): Promise<void> => {
        teamsCards.push({ channel: data.channel, card: data.card });
      },
      sendMattermostCard: async (): Promise<void> => {
        throw new Error("Mattermost workspace not connected");
      },
      sendEmail: async (data: {
        projectId: ObjectID;
        toEmail: Email;
        subject: string;
        message: string;
      }): Promise<void> => {
        emails.push({
          to: data.toEmail.toString(),
          subject: data.subject,
          message: data.message,
        });
      },
    };

    const component: RequestApproval = new RequestApproval({
      store,
      notificationTransport: transport,
      nowProvider: () => {
        return currentNow;
      },
    });

    const { options } = buildRunOptions();
    const result: RunReturnType = await component.run(
      {
        title: "Apply firewall update",
        summary: "Update ingress rules on prod edge.",
        "notify-channels":
          "slack:#ops-approvals, slack:#OPS-APPROVALS, teams:19:ops-channel@thread.tacv2, mattermost:#edge-ops, email:oncall@example.com",
      },
      options,
    );

    expect(result.executePort).toBeUndefined();
    expect(result.reenterCurrentComponentOnResume).toBe(true);
    expect(slackCards).toHaveLength(1);
    expect(slackCards[0]!.channel).toBe("#ops-approvals");
    expect(slackCards[0]!.card.blocks.length).toBeGreaterThan(0);
    expect(teamsCards).toHaveLength(1);
    expect(teamsCards[0]!.channel).toBe("19:ops-channel@thread.tacv2");
    expect(teamsCards[0]!.card.type).toBe("AdaptiveCard");
    expect(mattermostCards).toHaveLength(0);
    expect(emails).toHaveLength(1);
    expect(emails[0]!.to).toBe("oncall@example.com");
    expect(emails[0]!.subject).toContain("Apply firewall update");

    // Partial failure did not fail approval creation; notified-channels lists only delivered channels.
    expect(result.returnValues["notified-channels"]).toEqual([
      "slack:#ops-approvals",
      "teams:19:ops-channel@thread.tacv2",
      "email:oncall@example.com",
    ]);

    // Parser enforces MAX_WORKFLOW_APPROVAL_NOTIFY_CHANNELS cap and deduplication.
    const manyTargets: Array<string> = [];
    for (
      let i: number = 0;
      i < MAX_WORKFLOW_APPROVAL_NOTIFY_CHANNELS + 5;
      i++
    ) {
      manyTargets.push(`slack:#chan-${i}`);
    }
    const parsedTargets: Array<WorkflowApprovalNotifyTarget> =
      parseWorkflowApprovalNotifyTargets(JSON.stringify(manyTargets));
    expect(parsedTargets).toHaveLength(MAX_WORKFLOW_APPROVAL_NOTIFY_CHANNELS);
    expect(Email.isValid("oncall@example.com")).toBe(true);
  });

  test("fails closed to Rejected port on invalid arguments without persisting an approval", async () => {
    const component: RequestApproval = new RequestApproval({
      store,
      nowProvider: () => {
        return currentNow;
      },
    });

    const { options: missingTitleOpts } = buildRunOptions({
      nodeId: "invalid-1",
    });
    const missingTitle: RunReturnType = await component.run(
      { summary: "No title provided" },
      missingTitleOpts,
    );
    expect(missingTitle.executePort?.id).toBe("rejected");
    expect(missingTitle.returnValues["status"]).toBe("Rejected");

    const { options: badTimeoutOpts } = buildRunOptions({
      nodeId: "invalid-2",
    });
    const badTimeout: RunReturnType = await component.run(
      {
        title: "Valid title",
        summary: "Valid summary",
        "timeout-minutes": 999_999,
      },
      badTimeoutOpts,
    );
    expect(badTimeout.executePort?.id).toBe("rejected");
    expect(String(badTimeout.returnValues["decision-reason"])).toContain(
      "Timeout (Minutes)",
    );

    const { options: badApprovalsOpts } = buildRunOptions({
      nodeId: "invalid-3",
    });
    const badApprovals: RunReturnType = await component.run(
      {
        title: "Valid title",
        summary: "Valid summary",
        "required-approvals": 9,
      },
      badApprovalsOpts,
    );
    expect(badApprovals.executePort?.id).toBe("rejected");
    expect(String(badApprovals.returnValues["decision-reason"])).toContain(
      "Required Approvals",
    );

    const { options: badRequesterOpts } = buildRunOptions({
      nodeId: "invalid-4",
    });
    const badRequester: RunReturnType = await component.run(
      {
        title: "Valid title",
        summary: "Valid summary",
        "requested-by-user-id": "not-a-uuid",
      },
      badRequesterOpts,
    );
    expect(badRequester.executePort?.id).toBe("rejected");

    const pending: Array<WorkflowApprovalRecord> =
      await store.listPendingApprovals({
        projectId: PROJECT_A,
        now: currentNow,
      });
    expect(pending).toHaveLength(0);
  });

  test("atomic CAS ensures concurrent Approve and Dismiss never double-decide or corrupt state", async () => {
    const created: WorkflowApprovalRecord = await store.createApproval({
      projectId: PROJECT_A,
      workflowId: WORKFLOW_ID,
      workflowLogId: WORKFLOW_LOG_ID,
      nodeId: "cas-race",
      title: "CAS concurrency test",
      summary: "Race approve vs dismiss",
      riskLevel: UnifiedApprovalRiskLevel.High,
      timeoutMinutes: 30,
      requiredApprovals: 1,
      now: currentNow,
    });

    const settled: Array<
      PromiseSettledResult<RecordWorkflowApprovalDecisionResult>
    > = await Promise.allSettled([
      store.recordDecision({
        projectId: PROJECT_A,
        approvalId: created.approvalId,
        actorUserId: USER_APPROVER_1,
        action: UnifiedApprovalDecisionAction.Approve,
        planFingerprint: created.planFingerprint,
        now: currentNow,
      }),
      store.recordDecision({
        projectId: PROJECT_A,
        approvalId: created.approvalId,
        actorUserId: USER_APPROVER_2,
        action: UnifiedApprovalDecisionAction.Dismiss,
        reason: "Cancel immediately",
        now: currentNow,
      }),
    ]);

    const fulfilled: Array<
      PromiseSettledResult<RecordWorkflowApprovalDecisionResult>
    > = settled.filter(
      (
        r: PromiseSettledResult<RecordWorkflowApprovalDecisionResult>,
      ): boolean => {
        return r.status === "fulfilled";
      },
    );
    const rejected: Array<
      PromiseSettledResult<RecordWorkflowApprovalDecisionResult>
    > = settled.filter(
      (
        r: PromiseSettledResult<RecordWorkflowApprovalDecisionResult>,
      ): boolean => {
        return r.status === "rejected";
      },
    );

    expect(fulfilled).toHaveLength(1);
    expect(rejected).toHaveLength(1);
    expect(resumerCalls).toHaveLength(1);

    const finalRecord: WorkflowApprovalRecord | null = await store.getApproval(
      PROJECT_A,
      created.approvalId,
    );
    expect(finalRecord).not.toBeNull();
    expect([
      UnifiedApprovalStatus.Approved,
      UnifiedApprovalStatus.Dismissed,
    ]).toContain(finalRecord?.status);
  });
});
