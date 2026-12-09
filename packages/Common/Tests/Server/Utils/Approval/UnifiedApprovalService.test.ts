import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { Mock, SpyInstance } from "jest-mock";
import AutoRemediationSuggestion from "../../../../Models/DatabaseModels/AutoRemediationSuggestion";
import BaseModel from "../../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import AIConversation from "../../../../Models/DatabaseModels/AIConversation";
import AIConversationMessage from "../../../../Models/DatabaseModels/AIConversationMessage";
import AIRun from "../../../../Models/DatabaseModels/AIRun";
import IncidentPublicNote from "../../../../Models/DatabaseModels/IncidentPublicNote";
import Project from "../../../../Models/DatabaseModels/Project";
import RunbookExecution from "../../../../Models/DatabaseModels/RunbookExecution";
import SecurityPlaybookRun from "../../../../Models/DatabaseModels/SecurityPlaybookRun";
import AIChatMessageStatus from "../../../../Types/AI/AIChatMessageStatus";
import AIChatPermissionMode from "../../../../Types/AI/AIChatPermissionMode";
import {
  AIChatToolAction,
  AIChatToolActionStatus,
} from "../../../../Types/AI/AIChatTypes";
import AIRunStatus from "../../../../Types/AI/AIRunStatus";
import { CALL_MCP_TOOL_WITH_APPROVAL_TOOL_NAME } from "../../../../Types/AI/ExternalMcpServer/ExternalMcpToolNames";
import {
  UnifiedApprovalDecisionAction,
  UnifiedApprovalDecisionRequest,
  UnifiedApprovalDecisionResult,
  UnifiedApprovalEligibilityResult,
  UnifiedApprovalEngine,
  UnifiedApprovalIneligibilityCode,
  UnifiedApprovalItem,
  UnifiedApprovalListResult,
  UnifiedApprovalRiskLevel,
  UnifiedApprovalStatus,
  UnifiedApprovalSubjectType,
  buildUnifiedApprovalId,
  clampUnifiedApprovalLimit,
  computeApprovalFingerprint,
  evaluateApprovalEligibility,
  sortUnifiedApprovalItems,
} from "../../../../Types/Approval/UnifiedApproval";
import { AiRemediationCommandPolicyVerdict } from "../../../../Types/AutoRemediation/AiRemediationCommandPolicyVerdict";
import AutoRemediationSuggestionStatus from "../../../../Types/AutoRemediation/AutoRemediationSuggestionStatus";
import AutoRemediationSuggestionType from "../../../../Types/AutoRemediation/AutoRemediationSuggestionType";
import { getRemediationPlanFingerprint } from "../../../../Types/AutoRemediation/RemediationPlanFingerprint";
import DatabaseCommonInteractionProps from "../../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import BadDataException from "../../../../Types/Exception/BadDataException";
import NotAuthorizedException from "../../../../Types/Exception/NotAuthorizedException";
import NotFoundException from "../../../../Types/Exception/NotFoundException";
import { JSONArray, JSONObject } from "../../../../Types/JSON";
import { KubectlCommandTier } from "../../../../Types/Kubernetes/KubernetesClusterAiAccess";
import ObjectID from "../../../../Types/ObjectID";
import Permission, {
  UserPermission,
  UserTenantAccessPermission,
} from "../../../../Types/Permission";
import RunbookExecutionStatus from "../../../../Types/Runbook/RunbookExecutionStatus";
import { RunbookStepExecutionState } from "../../../../Types/Runbook/RunbookStepExecution";
import RunbookStepExecutionStatus from "../../../../Types/Runbook/RunbookStepExecutionStatus";
import RunbookStepType from "../../../../Types/Runbook/RunbookStepType";
import { SecurityPlaybookActionType } from "../../../../Types/SecurityPlaybook/SecurityPlaybookAction";
import SecurityPlaybookRunStatus, {
  SecurityPlaybookStepStatus,
} from "../../../../Types/SecurityPlaybook/SecurityPlaybookRunStatus";
import {
  SecurityPlaybookApprovalDecision,
  SecurityPlaybookTargetReason,
  SecurityPlaybookTargetState,
} from "../../../../Types/SecurityPlaybook/SecurityPlaybookStepResult";
import {
  PublicNoteApprovalDecision,
  PublicNoteApprovalState,
  PublicNoteApprovalStatus,
} from "../../../../Types/StatusPage/PublicNoteApproval";
import WorkspaceType from "../../../../Types/Workspace/WorkspaceType";
import AIConversationMessageService from "../../../../Server/Services/AIConversationMessageService";
import AIConversationService from "../../../../Server/Services/AIConversationService";
import AIRunService from "../../../../Server/Services/AIRunService";
import AuditLogService from "../../../../Server/Services/AuditLogService";
import AutoRemediationSuggestionService from "../../../../Server/Services/AutoRemediationSuggestionService";
import IncidentEpisodePublicNoteService from "../../../../Server/Services/IncidentEpisodePublicNoteService";
import IncidentPublicNoteService from "../../../../Server/Services/IncidentPublicNoteService";
import ProjectService from "../../../../Server/Services/ProjectService";
import RunbookExecutionService from "../../../../Server/Services/RunbookExecutionService";
import ScheduledMaintenancePublicNoteService from "../../../../Server/Services/ScheduledMaintenancePublicNoteService";
import SecurityPlaybookRunService from "../../../../Server/Services/SecurityPlaybookRunService";
import ChatAgentRunner from "../../../../Server/Utils/AI/Chat/ChatAgentRunner";
import {
  AskAiApprovalAdapter,
  AutoRemediationApprovalAdapter,
  PublicNoteApprovalAdapter,
  RunbookStepApprovalAdapter,
  SecurityPlaybookApprovalAdapter,
  UnifiedApprovalContext,
  UnifiedApprovalEngineAdapter,
  UnifiedApprovalServiceClass,
  parseAskAiSourceRecordId,
  parsePublicNoteSourceRecordId,
  parseRunbookStepSourceRecordId,
} from "../../../../Server/Utils/Approval/UnifiedApprovalService";
import RemediationApproval from "../../../../Server/Utils/AutoRemediation/RemediationApproval";
import logger from "../../../../Server/Utils/Logger";
import PublicNoteApprovalEngine, {
  PublicNoteApprovalHost,
  PublicNoteApprovalOutcome,
  PublicNoteKind,
} from "../../../../Server/Utils/Notes/PublicNoteApprovalEngine";
import PublicNoteApprovalPolicy from "../../../../Server/Utils/Notes/PublicNoteApprovalPolicy";
import RunbookPrivateRecordAccess from "../../../../Server/Utils/Runbook/RunbookPrivateRecordAccess";
import RunbookRunAccess from "../../../../Server/Utils/Runbook/RunbookRunAccess";
import RunbookStarter from "../../../../Server/Utils/Runbook/RunbookStarter";
import SecurityPlaybookApprovalReader from "../../../../Server/Utils/SecurityPlaybook/SecurityPlaybookApprovalReader";
import SecurityPlaybookRunDecision from "../../../../Server/Utils/SecurityPlaybook/SecurityPlaybookRunDecision";
import ServerProducts from "../../../../Server/Utils/ServerProducts/ServerProducts";

const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const OTHER_PROJECT_ID: ObjectID = new ObjectID(
  "22222222-2222-4222-8222-222222222222",
);
const USER_A: ObjectID = new ObjectID("aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa");
const USER_B: ObjectID = new ObjectID("bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb");
const FIXED_NOW: Date = new Date("2026-06-01T12:00:00.000Z");

function buildProps(data: {
  projectId?: ObjectID | undefined;
  userId?: ObjectID | undefined;
  permissions?: Array<Permission> | undefined;
}): DatabaseCommonInteractionProps {
  const projectId: ObjectID = data.projectId || PROJECT_ID;
  const userId: ObjectID = data.userId || USER_A;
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
    userId,
    userTenantAccessPermission: {
      [projectId.toString()]: tenantAccess,
    },
    isMultiTenantRequest: false,
  };
}

function makeItem(
  overrides: Partial<UnifiedApprovalItem> = {},
): UnifiedApprovalItem {
  const engine: UnifiedApprovalEngine =
    overrides.engine || UnifiedApprovalEngine.AutoRemediation;
  const sourceRecordId: string =
    overrides.sourceRecordId || "33333333-3333-4333-8333-333333333333";

  return {
    id: overrides.id || buildUnifiedApprovalId(engine, sourceRecordId),
    engine,
    sourceRecordId,
    projectId: overrides.projectId || PROJECT_ID.toString(),
    title: overrides.title || "Restart pods",
    summary: overrides.summary || "Restart crashing pods in checkout namespace",
    riskLevel: overrides.riskLevel || UnifiedApprovalRiskLevel.High,
    status: overrides.status || UnifiedApprovalStatus.Pending,
    requiredApprovals: overrides.requiredApprovals ?? 1,
    receivedApprovals: overrides.receivedApprovals ?? 0,
    approverUserIds: overrides.approverUserIds || [],
    requestedByUserId: overrides.requestedByUserId,
    planFingerprint: overrides.planFingerprint || "0123456789abcdef",
    createdAt: overrides.createdAt || "2026-06-01T11:30:00.000Z",
    expiresAt: overrides.expiresAt,
    subjectType: overrides.subjectType || UnifiedApprovalSubjectType.Incident,
    subjectId: overrides.subjectId,
    subjectName: overrides.subjectName,
    actionPreview: overrides.actionPreview,
    deepLinkPath: overrides.deepLinkPath,
    canCurrentUserApprove: overrides.canCurrentUserApprove ?? true,
    cannotApproveReason: overrides.cannotApproveReason,
    enforceSeparationOfDuties: overrides.enforceSeparationOfDuties ?? false,
    separationOfDutiesAppliesToDismiss:
      overrides.separationOfDutiesAppliesToDismiss ?? false,
    requiresPlanFingerprint: overrides.requiresPlanFingerprint ?? false,
    requiresDismissReason: overrides.requiresDismissReason ?? false,
    metadata: overrides.metadata,
  };
}

describe("UnifiedApproval pure helpers", () => {
  test("computeApprovalFingerprint is deterministic regardless of object key order", () => {
    const first: string = computeApprovalFingerprint({
      b: 2,
      a: { z: "hello", y: [1, 2] },
    });
    const second: string = computeApprovalFingerprint({
      a: { y: [1, 2], z: "hello" },
      b: 2,
    });
    const different: string = computeApprovalFingerprint({
      a: { y: [1, 3], z: "hello" },
      b: 2,
    });

    expect(first).toBe(second);
    expect(first).toMatch(/^[0-9a-f]{16}$/);
    expect(different).not.toBe(first);
  });

  test("evaluateApprovalEligibility enforces separation of duties, distinct 2-person approvers, expiry, fingerprint, and dismiss reason", () => {
    // 1. Missing actor fails closed.
    const missingActor: UnifiedApprovalEligibilityResult =
      evaluateApprovalEligibility({
        item: makeItem(),
        actorUserId: undefined,
        now: FIXED_NOW,
      });
    expect(missingActor.eligible).toBe(false);
    expect(missingActor.code).toBe(
      UnifiedApprovalIneligibilityCode.MissingActor,
    );

    // 2. Requester cannot self-approve when separation of duties is enforced (case-insensitive).
    const selfApprove: UnifiedApprovalEligibilityResult =
      evaluateApprovalEligibility({
        item: makeItem({
          enforceSeparationOfDuties: true,
          requestedByUserId: USER_A.toString().toUpperCase(),
        }),
        actorUserId: USER_A.toString().toLowerCase(),
        action: UnifiedApprovalDecisionAction.Approve,
        now: FIXED_NOW,
      });
    expect(selfApprove.eligible).toBe(false);
    expect(selfApprove.code).toBe(
      UnifiedApprovalIneligibilityCode.SelfApprovalForbidden,
    );

    // 3. Requester CAN dismiss when separationOfDutiesAppliesToDismiss is false (e.g. Security Playbook reject).
    const requesterCanDismiss: UnifiedApprovalEligibilityResult =
      evaluateApprovalEligibility({
        item: makeItem({
          enforceSeparationOfDuties: true,
          separationOfDutiesAppliesToDismiss: false,
          requestedByUserId: USER_A.toString(),
        }),
        actorUserId: USER_A.toString(),
        action: UnifiedApprovalDecisionAction.Dismiss,
        now: FIXED_NOW,
      });
    expect(requesterCanDismiss.eligible).toBe(true);

    // 4. Requester CANNOT dismiss when separationOfDutiesAppliesToDismiss is true (e.g. Public Note).
    const requesterCannotDismissNote: UnifiedApprovalEligibilityResult =
      evaluateApprovalEligibility({
        item: makeItem({
          enforceSeparationOfDuties: true,
          separationOfDutiesAppliesToDismiss: true,
          requestedByUserId: USER_A.toString(),
        }),
        actorUserId: USER_A.toString(),
        action: UnifiedApprovalDecisionAction.Dismiss,
        now: FIXED_NOW,
      });
    expect(requesterCannotDismissNote.eligible).toBe(false);
    expect(requesterCannotDismissNote.code).toBe(
      UnifiedApprovalIneligibilityCode.SelfApprovalForbidden,
    );

    // 5. Same user cannot cast the second approval on a 2-person item.
    const doubleApprove: UnifiedApprovalEligibilityResult =
      evaluateApprovalEligibility({
        item: makeItem({
          status: UnifiedApprovalStatus.AwaitingSecondApproval,
          requiredApprovals: 2,
          receivedApprovals: 1,
          approverUserIds: [USER_A.toString()],
        }),
        actorUserId: USER_A.toString(),
        action: UnifiedApprovalDecisionAction.Approve,
        now: FIXED_NOW,
      });
    expect(doubleApprove.eligible).toBe(false);
    expect(doubleApprove.code).toBe(
      UnifiedApprovalIneligibilityCode.AlreadyApprovedByUser,
    );

    // 6. Distinct second user IS eligible for the second approval.
    const distinctSecondApprover: UnifiedApprovalEligibilityResult =
      evaluateApprovalEligibility({
        item: makeItem({
          status: UnifiedApprovalStatus.AwaitingSecondApproval,
          requiredApprovals: 2,
          receivedApprovals: 1,
          approverUserIds: [USER_A.toString()],
        }),
        actorUserId: USER_B.toString(),
        action: UnifiedApprovalDecisionAction.Approve,
        now: FIXED_NOW,
      });
    expect(distinctSecondApprover.eligible).toBe(true);

    // 7. Expired item is rejected even when status still says Pending.
    const expired: UnifiedApprovalEligibilityResult =
      evaluateApprovalEligibility({
        item: makeItem({
          status: UnifiedApprovalStatus.Pending,
          expiresAt: "2026-06-01T11:59:59.000Z",
        }),
        actorUserId: USER_B.toString(),
        now: FIXED_NOW,
      });
    expect(expired.eligible).toBe(false);
    expect(expired.code).toBe(UnifiedApprovalIneligibilityCode.Expired);

    // 8. Fingerprint mismatch is rejected; required missing fingerprint is rejected.
    const fpMismatch: UnifiedApprovalEligibilityResult =
      evaluateApprovalEligibility({
        item: makeItem({ planFingerprint: "aaaaaaaaaaaaaaaa" }),
        actorUserId: USER_B.toString(),
        providedPlanFingerprint: "bbbbbbbbbbbbbbbb",
        now: FIXED_NOW,
      });
    expect(fpMismatch.eligible).toBe(false);
    expect(fpMismatch.code).toBe(
      UnifiedApprovalIneligibilityCode.FingerprintMismatch,
    );

    const fpRequired: UnifiedApprovalEligibilityResult =
      evaluateApprovalEligibility({
        item: makeItem({
          planFingerprint: "aaaaaaaaaaaaaaaa",
          requiresPlanFingerprint: true,
        }),
        actorUserId: USER_B.toString(),
        now: FIXED_NOW,
      });
    expect(fpRequired.eligible).toBe(false);
    expect(fpRequired.code).toBe(
      UnifiedApprovalIneligibilityCode.FingerprintRequired,
    );

    // 9. Required dismiss reason enforced when deciding.
    const missingReason: UnifiedApprovalEligibilityResult =
      evaluateApprovalEligibility({
        item: makeItem({ requiresDismissReason: true }),
        actorUserId: USER_B.toString(),
        action: UnifiedApprovalDecisionAction.Dismiss,
        providedReason: "   ",
        enforceDismissReason: true,
        now: FIXED_NOW,
      });
    expect(missingReason.eligible).toBe(false);
    expect(missingReason.code).toBe(
      UnifiedApprovalIneligibilityCode.DismissReasonRequired,
    );
  });

  test("sortUnifiedApprovalItems prioritizes actionable items, expiring soon, higher risk, awaiting 2nd approval, then newest", () => {
    const blockedCritical: UnifiedApprovalItem = makeItem({
      id: "blocked",
      riskLevel: UnifiedApprovalRiskLevel.Critical,
      canCurrentUserApprove: false,
      createdAt: "2026-06-01T11:59:00.000Z",
    });
    const expiringSoonLow: UnifiedApprovalItem = makeItem({
      id: "expiring-soon",
      riskLevel: UnifiedApprovalRiskLevel.Low,
      canCurrentUserApprove: true,
      expiresAt: "2026-06-01T12:15:00.000Z",
      createdAt: "2026-06-01T10:00:00.000Z",
    });
    const criticalSecond: UnifiedApprovalItem = makeItem({
      id: "critical-second",
      riskLevel: UnifiedApprovalRiskLevel.Critical,
      status: UnifiedApprovalStatus.AwaitingSecondApproval,
      canCurrentUserApprove: true,
      createdAt: "2026-06-01T11:00:00.000Z",
    });
    const criticalPendingNewer: UnifiedApprovalItem = makeItem({
      id: "critical-pending",
      riskLevel: UnifiedApprovalRiskLevel.Critical,
      status: UnifiedApprovalStatus.Pending,
      canCurrentUserApprove: true,
      createdAt: "2026-06-01T11:50:00.000Z",
    });
    const mediumPending: UnifiedApprovalItem = makeItem({
      id: "medium-pending",
      riskLevel: UnifiedApprovalRiskLevel.Medium,
      canCurrentUserApprove: true,
      createdAt: "2026-06-01T11:55:00.000Z",
    });

    const sorted: Array<UnifiedApprovalItem> = sortUnifiedApprovalItems(
      [
        blockedCritical,
        mediumPending,
        criticalPendingNewer,
        criticalSecond,
        expiringSoonLow,
      ],
      FIXED_NOW,
    );

    expect(
      sorted.map((item: UnifiedApprovalItem): string => {
        return item.id;
      }),
    ).toEqual([
      "expiring-soon",
      "critical-second",
      "critical-pending",
      "medium-pending",
      "blocked",
    ]);
  });

  test("clampUnifiedApprovalLimit and sourceRecordId parsers handle valid and malformed inputs", () => {
    expect(clampUnifiedApprovalLimit(undefined)).toBe(100);
    expect(clampUnifiedApprovalLimit(-5)).toBe(100);
    expect(clampUnifiedApprovalLimit(500)).toBe(200);
    expect(clampUnifiedApprovalLimit(25)).toBe(25);

    const execId: string = "44444444-4444-4444-8444-444444444444";
    expect(parseRunbookStepSourceRecordId(`${execId}:step-1`)).toEqual({
      executionId: new ObjectID(execId),
      stepId: "step-1",
    });
    expect(parseRunbookStepSourceRecordId("not-a-uuid:step-1")).toBeNull();
    expect(parseRunbookStepSourceRecordId(`${execId}:`)).toBeNull();

    expect(parsePublicNoteSourceRecordId(`Incident:${execId}`)).toEqual({
      kind: PublicNoteKind.Incident,
      noteId: new ObjectID(execId),
    });
    expect(parsePublicNoteSourceRecordId(`InvalidKind:${execId}`)).toBeNull();

    const msgId: string = "55555555-5555-4555-8555-555555555555";
    expect(parseAskAiSourceRecordId(`${execId}:${msgId}`)).toEqual({
      conversationId: new ObjectID(execId),
      assistantMessageId: new ObjectID(msgId),
    });
    expect(parseAskAiSourceRecordId(msgId)).toEqual({
      assistantMessageId: new ObjectID(msgId),
    });
    expect(parseAskAiSourceRecordId("bad-id")).toBeNull();
  });
});

describe("UnifiedApprovalServiceClass orchestration", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("aggregates across all 5 engines + Workflow extension, isolates engine errors, deduplicates, and filters tenant leaks", async () => {
    const warnSpy: SpyInstance<typeof logger.warn> = jest
      .spyOn(logger, "warn")
      .mockImplementation(() => {
        return undefined as unknown as ReturnType<typeof logger.warn>;
      });

    const autoItem: UnifiedApprovalItem = makeItem({
      engine: UnifiedApprovalEngine.AutoRemediation,
      sourceRecordId: "33333333-3333-4333-8333-333333333331",
      riskLevel: UnifiedApprovalRiskLevel.High,
    });
    const crossTenantLeak: UnifiedApprovalItem = makeItem({
      engine: UnifiedApprovalEngine.AutoRemediation,
      sourceRecordId: "33333333-3333-4333-8333-333333333399",
      projectId: OTHER_PROJECT_ID.toString(),
    });
    const runbookItem: UnifiedApprovalItem = makeItem({
      engine: UnifiedApprovalEngine.RunbookStep,
      sourceRecordId: "44444444-4444-4444-8444-444444444441:step-2",
      riskLevel: UnifiedApprovalRiskLevel.Medium,
    });
    const securityItem: UnifiedApprovalItem = makeItem({
      engine: UnifiedApprovalEngine.SecurityPlaybook,
      sourceRecordId: "55555555-5555-4555-8555-555555555551",
      riskLevel: UnifiedApprovalRiskLevel.Critical,
      enforceSeparationOfDuties: true,
      requestedByUserId: USER_B.toString(),
    });
    const publicNoteItem: UnifiedApprovalItem = makeItem({
      engine: UnifiedApprovalEngine.PublicNote,
      sourceRecordId: "Incident:66666666-6666-4666-8666-666666666661",
      riskLevel: UnifiedApprovalRiskLevel.High,
      expiresAt: "2026-06-01T11:00:00.000Z", // expired
    });
    const workflowItem: UnifiedApprovalItem = makeItem({
      engine: UnifiedApprovalEngine.Workflow,
      sourceRecordId: "77777777-7777-4777-8777-777777777771",
      riskLevel: UnifiedApprovalRiskLevel.Low,
    });

    const stubAdapter: (
      engine: UnifiedApprovalEngine,
      items: Array<UnifiedApprovalItem> | Error,
    ) => UnifiedApprovalEngineAdapter = (
      engine: UnifiedApprovalEngine,
      items: Array<UnifiedApprovalItem> | Error,
    ): UnifiedApprovalEngineAdapter => {
      return {
        engine,
        listPending: async (): Promise<Array<UnifiedApprovalItem>> => {
          if (items instanceof Error) {
            throw items;
          }

          return items;
        },
        getBySourceRecordId: async (): Promise<UnifiedApprovalItem | null> => {
          return null;
        },
        decide: async (): Promise<UnifiedApprovalDecisionResult> => {
          throw new Error("not used");
        },
      };
    };

    const service: UnifiedApprovalServiceClass =
      new UnifiedApprovalServiceClass([
        stubAdapter(UnifiedApprovalEngine.AutoRemediation, [
          autoItem,
          autoItem, // duplicate must be deduplicated
          crossTenantLeak, // other project must be stripped
        ]),
        stubAdapter(UnifiedApprovalEngine.RunbookStep, [runbookItem]),
        stubAdapter(UnifiedApprovalEngine.SecurityPlaybook, [securityItem]),
        stubAdapter(UnifiedApprovalEngine.PublicNote, [publicNoteItem]),
        stubAdapter(
          UnifiedApprovalEngine.AskAi,
          new Error("transient AI store timeout"),
        ),
      ]);

    // P4.8 extensibility: register Workflow adapter cleanly.
    service.registerAdapter(
      stubAdapter(UnifiedApprovalEngine.Workflow, [workflowItem]),
    );

    const result: UnifiedApprovalListResult =
      await service.listPendingApprovals({
        projectId: PROJECT_ID,
        userId: USER_A,
        props: buildProps({}),
        options: { now: FIXED_NOW },
      });

    expect(result.degradedEngines).toEqual([
      {
        engine: UnifiedApprovalEngine.AskAi,
        error: "transient AI store timeout",
      },
    ]);
    expect(warnSpy).toHaveBeenCalledTimes(1);
    expect(result.totalCount).toBe(5);
    expect(result.countsByEngine).toEqual({
      AutoRemediation: 1,
      RunbookStep: 1,
      SecurityPlaybook: 1,
      PublicNote: 1,
      AskAi: 0,
      Workflow: 1,
    });
    // Cross-tenant record was filtered out.
    expect(
      result.items.some((item: UnifiedApprovalItem): boolean => {
        return item.projectId === OTHER_PROJECT_ID.toString();
      }),
    ).toBe(false);
    // Expired item is marked Expired and cannot be approved.
    const expiredResult: UnifiedApprovalItem | undefined = result.items.find(
      (item: UnifiedApprovalItem): boolean => {
        return item.engine === UnifiedApprovalEngine.PublicNote;
      },
    );
    expect(expiredResult?.status).toBe(UnifiedApprovalStatus.Expired);
    expect(expiredResult?.canCurrentUserApprove).toBe(false);
    // Critical security playbook item sorts first.
    expect(result.items[0]?.engine).toBe(
      UnifiedApprovalEngine.SecurityPlaybook,
    );

    // Filter by onlyActionableByCurrentUser excludes expired item.
    const actionableOnly: UnifiedApprovalListResult =
      await service.listPendingApprovals({
        projectId: PROJECT_ID,
        userId: USER_A,
        props: buildProps({}),
        options: {
          onlyActionableByCurrentUser: true,
          riskLevels: [
            UnifiedApprovalRiskLevel.Critical,
            UnifiedApprovalRiskLevel.High,
          ],
          now: FIXED_NOW,
        },
      });
    expect(actionableOnly.totalCount).toBe(2);
    expect(
      actionableOnly.items.map((item: UnifiedApprovalItem): string => {
        return item.engine;
      }),
    ).toEqual([
      UnifiedApprovalEngine.SecurityPlaybook,
      UnifiedApprovalEngine.AutoRemediation,
    ]);
  });

  test("decideApproval enforces separation of duties, 2-person distinct approver, fingerprint integrity, and expiration before delegating", async () => {
    const decideMock: Mock<UnifiedApprovalEngineAdapter["decide"]> = jest.fn(
      async (
        context: UnifiedApprovalContext,
        sourceRecordId: string,
        request: UnifiedApprovalDecisionRequest,
      ): Promise<UnifiedApprovalDecisionResult> => {
        return {
          id: buildUnifiedApprovalId(
            UnifiedApprovalEngine.SecurityPlaybook,
            sourceRecordId,
          ),
          engine: UnifiedApprovalEngine.SecurityPlaybook,
          sourceRecordId,
          action: request.action,
          status: UnifiedApprovalStatus.Approved,
          receivedApprovals: 2,
          requiredApprovals: 2,
          isAwaitingMoreApprovals: false,
          decidedByUserId: context.userId.toString(),
          decidedAt: FIXED_NOW.toISOString(),
          message: "Approved",
        };
      },
    );

    let storedItem: UnifiedApprovalItem | null = makeItem({
      engine: UnifiedApprovalEngine.SecurityPlaybook,
      sourceRecordId: "88888888-8888-4888-8888-888888888888",
      status: UnifiedApprovalStatus.AwaitingSecondApproval,
      requiredApprovals: 2,
      receivedApprovals: 1,
      approverUserIds: [USER_A.toString()],
      requestedByUserId: "cccccccc-cccc-4ccc-8ccc-cccccccccccc",
      enforceSeparationOfDuties: true,
      planFingerprint: "abcdef0123456789",
    });

    const service: UnifiedApprovalServiceClass =
      new UnifiedApprovalServiceClass([
        {
          engine: UnifiedApprovalEngine.SecurityPlaybook,
          listPending: async (): Promise<Array<UnifiedApprovalItem>> => {
            return storedItem ? [storedItem] : [];
          },
          getBySourceRecordId:
            async (): Promise<UnifiedApprovalItem | null> => {
              return storedItem;
            },
          decide: decideMock,
        },
      ]);

    // Unregistered engine (Workflow) refused cleanly.
    await expect(
      service.decideApproval({
        projectId: PROJECT_ID,
        engine: UnifiedApprovalEngine.Workflow,
        sourceRecordId: "88888888-8888-4888-8888-888888888888",
        userId: USER_B,
        props: buildProps({ userId: USER_B }),
        request: { action: UnifiedApprovalDecisionAction.Approve },
        now: FIXED_NOW,
      }),
    ).rejects.toBeInstanceOf(BadDataException);

    // First approver cannot cast second approval.
    await expect(
      service.decideApproval({
        projectId: PROJECT_ID,
        engine: UnifiedApprovalEngine.SecurityPlaybook,
        sourceRecordId: "88888888-8888-4888-8888-888888888888",
        userId: USER_A,
        props: buildProps({ userId: USER_A }),
        request: {
          action: UnifiedApprovalDecisionAction.Approve,
          planFingerprint: "abcdef0123456789",
        },
        now: FIXED_NOW,
      }),
    ).rejects.toBeInstanceOf(BadDataException);
    expect(decideMock).not.toHaveBeenCalled();

    // Fingerprint mismatch rejected before delegation.
    await expect(
      service.decideApproval({
        projectId: PROJECT_ID,
        engine: UnifiedApprovalEngine.SecurityPlaybook,
        sourceRecordId: "88888888-8888-4888-8888-888888888888",
        userId: USER_B,
        props: buildProps({ userId: USER_B }),
        request: {
          action: UnifiedApprovalDecisionAction.Approve,
          planFingerprint: "0000000000000000",
        },
        now: FIXED_NOW,
      }),
    ).rejects.toBeInstanceOf(BadDataException);
    expect(decideMock).not.toHaveBeenCalled();

    // Distinct second user with matching fingerprint succeeds and delegates.
    const decisionResult: UnifiedApprovalDecisionResult =
      await service.decideApproval({
        projectId: PROJECT_ID,
        engine: UnifiedApprovalEngine.SecurityPlaybook,
        sourceRecordId: "88888888-8888-4888-8888-888888888888",
        userId: USER_B,
        props: buildProps({ userId: USER_B }),
        request: {
          action: UnifiedApprovalDecisionAction.Approve,
          planFingerprint: "abcdef0123456789",
        },
        now: FIXED_NOW,
      });
    expect(decisionResult.status).toBe(UnifiedApprovalStatus.Approved);
    expect(decideMock).toHaveBeenCalledTimes(1);

    // Cross-tenant record returned by adapter fails closed as NotFoundException.
    storedItem = makeItem({
      engine: UnifiedApprovalEngine.SecurityPlaybook,
      projectId: OTHER_PROJECT_ID.toString(),
    });
    await expect(
      service.decideApproval({
        projectId: PROJECT_ID,
        engine: UnifiedApprovalEngine.SecurityPlaybook,
        sourceRecordId: "88888888-8888-4888-8888-888888888888",
        userId: USER_B,
        props: buildProps({ userId: USER_B }),
        request: { action: UnifiedApprovalDecisionAction.Approve },
        now: FIXED_NOW,
      }),
    ).rejects.toBeInstanceOf(NotFoundException);
  });
});

describe("Built-in engine adapters (all 5 approval engines)", () => {
  beforeEach(() => {
    jest
      .spyOn(ServerProducts, "assertProductIsOn")
      .mockResolvedValue(undefined);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("AutoRemediationApprovalAdapter normalizes 2-person risky command plan and delegates approve/dismiss with fingerprint", async () => {
    const suggestionId: ObjectID = new ObjectID(
      "31111111-1111-4111-8111-111111111111",
    );
    const incidentId: ObjectID = new ObjectID(
      "32222222-2222-4222-8222-222222222222",
    );
    const suggestion: AutoRemediationSuggestion =
      new AutoRemediationSuggestion();
    suggestion._id = suggestionId.toString();
    suggestion.projectId = PROJECT_ID;
    suggestion.incidentId = incidentId;
    suggestion.status = AutoRemediationSuggestionStatus.Suggested;
    suggestion.suggestionType = AutoRemediationSuggestionType.CommandPlan;
    suggestion.ruleNameSnapshot = "Restart OOM pods";
    suggestion.rationaleMarkdown = "Pod checkout-api is CrashLoopBackOff.";
    suggestion.commandPlan = {
      commands: [
        {
          sequence: 1,
          stepType: RunbookStepType.Kubectl,
          runnerId: "99999999-9999-4999-8999-999999999999",
          runnerNameSnapshot: "k8s-agent",
          kubernetesClusterId: "88888888-8888-4888-8888-888888888888",
          kubernetesClusterNameSnapshot: "prod-us-east",
          command: "kubectl delete pod checkout-api-0 -n prod",
          kubectlTier: KubectlCommandTier.RiskyWrite,
          policyVerdict: AiRemediationCommandPolicyVerdict.RequiresApproval,
          rationale: "Force restart",
        },
      ],
    } as unknown as JSONObject;
    const expectedFingerprint: string =
      getRemediationPlanFingerprint(suggestion);
    suggestion.firstApprovedByUserId = USER_A;
    suggestion.firstApprovedPlanFingerprint = expectedFingerprint;
    suggestion.createdAt = FIXED_NOW;

    jest
      .spyOn(AutoRemediationSuggestionService, "findBy")
      .mockResolvedValue([suggestion]);
    jest
      .spyOn(AutoRemediationSuggestionService, "findOneBy")
      .mockResolvedValue(suggestion);

    const project: Project = new Project();
    project._id = PROJECT_ID.toString();
    project.requireTwoApprovalsForRiskierFixes = true;
    jest.spyOn(ProjectService, "findOneById").mockResolvedValue(project);

    const adapter: AutoRemediationApprovalAdapter =
      new AutoRemediationApprovalAdapter();

    // First approver (USER_A) sees AwaitingSecondApproval and cannot self-cast 2nd approval.
    const listForFirstApprover: Array<UnifiedApprovalItem> =
      await adapter.listPending(
        {
          projectId: PROJECT_ID,
          userId: USER_A,
          props: buildProps({ userId: USER_A }),
          now: FIXED_NOW,
        },
        50,
      );
    expect(listForFirstApprover).toHaveLength(1);
    expect(listForFirstApprover[0]!.status).toBe(
      UnifiedApprovalStatus.AwaitingSecondApproval,
    );
    expect(listForFirstApprover[0]!.requiredApprovals).toBe(2);
    expect(listForFirstApprover[0]!.receivedApprovals).toBe(1);
    expect(listForFirstApprover[0]!.planFingerprint).toBe(expectedFingerprint);
    expect(listForFirstApprover[0]!.canCurrentUserApprove).toBe(false);

    // Distinct second approver (USER_B) CAN approve.
    const listForSecondApprover: Array<UnifiedApprovalItem> =
      await adapter.listPending(
        {
          projectId: PROJECT_ID,
          userId: USER_B,
          props: buildProps({ userId: USER_B }),
          now: FIXED_NOW,
        },
        50,
      );
    expect(listForSecondApprover[0]!.canCurrentUserApprove).toBe(true);

    // Viewer without read permissions on AutoRemediationSuggestion sees nothing.
    const listForViewer: Array<UnifiedApprovalItem> = await adapter.listPending(
      {
        projectId: PROJECT_ID,
        userId: USER_B,
        props: buildProps({
          userId: USER_B,
          permissions: [Permission.Viewer],
        }),
        now: FIXED_NOW,
      },
      50,
    );
    expect(listForViewer).toEqual([]);

    // Decide delegates cleanly to RemediationApproval.approve.
    const approveSpy: SpyInstance<typeof RemediationApproval.approve> = jest
      .spyOn(RemediationApproval, "approve")
      .mockResolvedValue({
        suggestionId: suggestionId.toString(),
        status: AutoRemediationSuggestionStatus.Approved,
      });

    const service: UnifiedApprovalServiceClass =
      new UnifiedApprovalServiceClass([adapter]);
    const decision: UnifiedApprovalDecisionResult =
      await service.decideApproval({
        projectId: PROJECT_ID,
        engine: UnifiedApprovalEngine.AutoRemediation,
        sourceRecordId: suggestionId.toString(),
        userId: USER_B,
        props: buildProps({ userId: USER_B }),
        request: {
          action: UnifiedApprovalDecisionAction.Approve,
          planFingerprint: expectedFingerprint,
          from: WorkspaceType.Mattermost,
        },
        now: FIXED_NOW,
      });

    expect(approveSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        suggestionId: suggestionId.toString(),
        expectedPlanFingerprint: expectedFingerprint,
        from: WorkspaceType.Mattermost,
      }),
    );
    expect(decision.status).toBe(UnifiedApprovalStatus.Approved);
    expect(decision.receivedApprovals).toBe(2);
    expect(decision.requiredApprovals).toBe(2);
  });

  test("RunbookStepApprovalAdapter normalizes paused step, enforces RBAC/CAS, resumes queue, and rolls back on enqueue failure", async () => {
    const executionId: ObjectID = new ObjectID(
      "41111111-1111-4111-8111-111111111111",
    );
    const runbookId: ObjectID = new ObjectID(
      "42222222-2222-4222-8222-222222222222",
    );
    const makeExecution: () => RunbookExecution = (): RunbookExecution => {
      const execution: RunbookExecution = new RunbookExecution();
      execution._id = executionId.toString();
      execution.projectId = PROJECT_ID;
      execution.runbookId = runbookId;
      execution.runbookNameSnapshot = "Failover Primary DB";
      execution.status = RunbookExecutionStatus.WaitingForManualStep;
      execution.version = 3;
      execution.triggeredByUserId = USER_A;
      execution.createdAt = FIXED_NOW;
      const steps: Array<RunbookStepExecutionState> = [
        {
          step: {
            id: "step-promote",
            order: 0,
            type: RunbookStepType.Bash,
            title: "Promote replica to primary",
            description: "Runs pg_ctl promote on replica-2",
            requireApprovalBeforeRunning: true,
            config: {
              agentId: "99999999-9999-4999-8999-999999999999",
              script: "pg_ctl promote",
            },
          },
          status: RunbookStepExecutionStatus.WaitingForUser,
          startedAt: FIXED_NOW.toISOString(),
        },
      ];
      execution.stepExecutions = steps as unknown as JSONArray;
      return execution;
    };

    jest
      .spyOn(RunbookExecutionService, "findBy")
      .mockImplementation(async () => {
        return [makeExecution()];
      });
    jest
      .spyOn(RunbookExecutionService, "findOneBy")
      .mockImplementation(async () => {
        return makeExecution();
      });
    jest
      .spyOn(RunbookExecutionService, "findOneById")
      .mockImplementation(async () => {
        return makeExecution();
      });
    jest
      .spyOn(RunbookPrivateRecordAccess, "assertMayAdvance")
      .mockResolvedValue(undefined);
    jest
      .spyOn(RunbookRunAccess, "assertMayAdvance")
      .mockResolvedValue(undefined);
    jest
      .spyOn(AuditLogService, "recordUpdate")
      .mockResolvedValue(undefined as never);

    const casSpy: SpyInstance<
      typeof RunbookExecutionService.compareAndSetColumnsByIdWithoutHooks
    > = jest
      .spyOn(RunbookExecutionService, "compareAndSetColumnsByIdWithoutHooks")
      .mockResolvedValue(true);

    const enqueueSpy: SpyInstance<typeof RunbookStarter.enqueueExecution> = jest
      .spyOn(RunbookStarter, "enqueueExecution")
      .mockResolvedValue();

    const adapter: RunbookStepApprovalAdapter =
      new RunbookStepApprovalAdapter();

    // Viewer can read execution, but cannot approve/advance it.
    const viewerItems: Array<UnifiedApprovalItem> = await adapter.listPending(
      {
        projectId: PROJECT_ID,
        userId: USER_B,
        props: buildProps({
          userId: USER_B,
          permissions: [Permission.RunbookViewer],
        }),
        now: FIXED_NOW,
      },
      50,
    );
    expect(viewerItems).toHaveLength(1);
    expect(viewerItems[0]!.riskLevel).toBe(UnifiedApprovalRiskLevel.High);
    expect(viewerItems[0]!.canCurrentUserApprove).toBe(false);

    const service: UnifiedApprovalServiceClass =
      new UnifiedApprovalServiceClass([adapter]);

    // Viewer attempting to approve is rejected with NotAuthorizedException.
    await expect(
      service.decideApproval({
        projectId: PROJECT_ID,
        engine: UnifiedApprovalEngine.RunbookStep,
        sourceRecordId: `${executionId.toString()}:step-promote`,
        userId: USER_B,
        props: buildProps({
          userId: USER_B,
          permissions: [Permission.RunbookViewer],
        }),
        request: {
          action: UnifiedApprovalDecisionAction.Approve,
          planFingerprint: viewerItems[0]!.planFingerprint,
        },
        now: FIXED_NOW,
      }),
    ).rejects.toBeInstanceOf(NotAuthorizedException);

    // RunbookMember approves and resumes execution via CAS + enqueueExecution.
    const approved: UnifiedApprovalDecisionResult =
      await service.decideApproval({
        projectId: PROJECT_ID,
        engine: UnifiedApprovalEngine.RunbookStep,
        sourceRecordId: `${executionId.toString()}:step-promote`,
        userId: USER_B,
        props: buildProps({
          userId: USER_B,
          permissions: [Permission.RunbookMember],
        }),
        request: {
          action: UnifiedApprovalDecisionAction.Approve,
          planFingerprint: viewerItems[0]!.planFingerprint,
          reason: "Replica lag is 0ms, safe to promote",
        },
        now: FIXED_NOW,
      });

    expect(approved.status).toBe(UnifiedApprovalStatus.Approved);
    expect(casSpy).toHaveBeenCalledTimes(1);
    expect(enqueueSpy).toHaveBeenCalledWith(executionId);

    // If enqueueExecution throws, adapter restores pause via rollback CAS!
    casSpy.mockClear();
    enqueueSpy.mockRejectedValueOnce(new Error("Redis unavailable"));
    await expect(
      service.decideApproval({
        projectId: PROJECT_ID,
        engine: UnifiedApprovalEngine.RunbookStep,
        sourceRecordId: `${executionId.toString()}:step-promote`,
        userId: USER_B,
        props: buildProps({
          userId: USER_B,
          permissions: [Permission.RunbookMember],
        }),
        request: {
          action: UnifiedApprovalDecisionAction.Approve,
          planFingerprint: viewerItems[0]!.planFingerprint,
        },
        now: FIXED_NOW,
      }),
    ).rejects.toThrow("Redis unavailable");
    expect(casSpy).toHaveBeenCalledTimes(2);
  });

  test("SecurityPlaybookApprovalAdapter enforces separation of duties and delegates targetsDigest to SecurityPlaybookRunDecision", async () => {
    const runId: ObjectID = new ObjectID(
      "51111111-1111-4111-8111-111111111111",
    );
    const caseId: ObjectID = new ObjectID(
      "52222222-2222-4222-8222-222222222222",
    );
    const run: SecurityPlaybookRun = new SecurityPlaybookRun();
    run._id = runId.toString();
    run.projectId = PROJECT_ID;
    run.securityCaseId = caseId;
    run.playbookName = "Contain Compromised Account";
    run.status = SecurityPlaybookRunStatus.WaitingForApproval;
    run.currentStepIndex = 0;
    run.triggeredByUserId = USER_A;
    run.createdAt = FIXED_NOW;
    run.steps = [
      {
        id: "step-suspend",
        action: SecurityPlaybookActionType.SuspendOktaUser,
        requiresApproval: true,
        config: { connectionId: "53333333-3333-4333-8333-333333333333" },
      },
    ] as unknown as JSONArray;
    run.stepResults = [
      {
        stepId: "step-suspend",
        action: SecurityPlaybookActionType.SuspendOktaUser,
        status: SecurityPlaybookStepStatus.WaitingForApproval,
        targets: [
          {
            type: "User",
            value: "compromised@example.com",
            reason: SecurityPlaybookTargetReason.ThreatIntel,
            state: SecurityPlaybookTargetState.Proposed,
          },
        ],
      },
    ] as unknown as JSONArray;

    jest.spyOn(SecurityPlaybookRunService, "findBy").mockResolvedValue([run]);
    jest.spyOn(SecurityPlaybookRunService, "findOneBy").mockResolvedValue(run);
    jest
      .spyOn(SecurityPlaybookApprovalReader, "readRun")
      .mockResolvedValue(run);

    const decideSpy: SpyInstance<typeof SecurityPlaybookRunDecision.decide> =
      jest
        .spyOn(SecurityPlaybookRunDecision, "decide")
        .mockResolvedValue(undefined);

    const adapter: SecurityPlaybookApprovalAdapter =
      new SecurityPlaybookApprovalAdapter();

    // Requester (USER_A) cannot self-approve.
    const itemsForRequester: Array<UnifiedApprovalItem> =
      await adapter.listPending(
        {
          projectId: PROJECT_ID,
          userId: USER_A,
          props: buildProps({
            userId: USER_A,
            permissions: [Permission.SecurityAdmin],
          }),
          now: FIXED_NOW,
        },
        50,
      );
    expect(itemsForRequester).toHaveLength(1);
    expect(itemsForRequester[0]!.riskLevel).toBe(
      UnifiedApprovalRiskLevel.Critical,
    );
    expect(itemsForRequester[0]!.canCurrentUserApprove).toBe(false);
    expect(itemsForRequester[0]!.enforceSeparationOfDuties).toBe(true);

    const digest: string = itemsForRequester[0]!.planFingerprint!;
    const service: UnifiedApprovalServiceClass =
      new UnifiedApprovalServiceClass([adapter]);

    // Self-approval attempt rejected before delegation.
    await expect(
      service.decideApproval({
        projectId: PROJECT_ID,
        engine: UnifiedApprovalEngine.SecurityPlaybook,
        sourceRecordId: runId.toString(),
        userId: USER_A,
        props: buildProps({
          userId: USER_A,
          permissions: [Permission.SecurityAdmin],
        }),
        request: {
          action: UnifiedApprovalDecisionAction.Approve,
          planFingerprint: digest,
        },
        now: FIXED_NOW,
      }),
    ).rejects.toBeInstanceOf(BadDataException);
    expect(decideSpy).not.toHaveBeenCalled();

    // Second security responder (USER_B) approves with expected targetsDigest.
    const approved: UnifiedApprovalDecisionResult =
      await service.decideApproval({
        projectId: PROJECT_ID,
        engine: UnifiedApprovalEngine.SecurityPlaybook,
        sourceRecordId: runId.toString(),
        userId: USER_B,
        props: buildProps({
          userId: USER_B,
          permissions: [Permission.SecurityMember],
        }),
        request: {
          action: UnifiedApprovalDecisionAction.Approve,
          planFingerprint: digest,
          reason: "Confirmed anomalous login",
          from: WorkspaceType.Slack,
        },
        now: FIXED_NOW,
      });
    expect(approved.status).toBe(UnifiedApprovalStatus.Approved);
    expect(decideSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        runId,
        decision: SecurityPlaybookApprovalDecision.Approved,
        expected: { stepId: "step-suspend", targetsDigest: digest },
        from: WorkspaceType.Slack,
      }),
    );
  });

  test("PublicNoteApprovalAdapter normalizes multi-step notes, enforces author/step rules, and delegates to PublicNoteApprovalEngine", async () => {
    const noteId: ObjectID = new ObjectID(
      "61111111-1111-4111-8111-111111111111",
    );
    const incidentId: ObjectID = new ObjectID(
      "62222222-2222-4222-8222-222222222222",
    );
    const note: IncidentPublicNote = new IncidentPublicNote();
    note._id = noteId.toString();
    note.projectId = PROJECT_ID;
    note.incidentId = incidentId;
    note.note = "We are investigating elevated checkout errors.";
    note.isPublished = false;
    note.approvalStatus = PublicNoteApprovalStatus.WaitingForApproval;
    note.approval = {
      submittedAt: FIXED_NOW.toISOString(),
      submittedByUserId: USER_A.toString(),
      isEdit: false,
      approvals: [],
    };
    note.createdAt = FIXED_NOW;

    jest.spyOn(IncidentPublicNoteService, "findBy").mockResolvedValue([note]);
    jest.spyOn(IncidentPublicNoteService, "findOneBy").mockResolvedValue(note);
    jest
      .spyOn(IncidentEpisodePublicNoteService, "findBy")
      .mockResolvedValue([]);
    jest
      .spyOn(ScheduledMaintenancePublicNoteService, "findBy")
      .mockResolvedValue([]);
    jest
      .spyOn(PublicNoteApprovalPolicy, "getUserTeamIds")
      .mockResolvedValue([]);
    jest.spyOn(PublicNoteApprovalPolicy, "getSteps").mockResolvedValue([
      {
        id: "step-1",
        name: "Comms",
        order: 1,
        userIds: [USER_B.toString()],
        teamIds: [],
      },
      {
        id: "step-2",
        name: "Legal",
        order: 2,
        userIds: ["cccccccc-cccc-4ccc-8ccc-cccccccccccc"],
        teamIds: [],
      },
    ]);

    const engineDecideSpy: SpyInstance<
      (data: {
        host: PublicNoteApprovalHost<BaseModel>;
        noteId: ObjectID;
        decision: PublicNoteApprovalDecision;
        props: DatabaseCommonInteractionProps;
        text?: string | null | undefined;
      }) => Promise<PublicNoteApprovalOutcome>
    > = jest.spyOn(PublicNoteApprovalEngine, "decide").mockResolvedValue({
      noteId: noteId.toString(),
      state: PublicNoteApprovalState.WaitingForApproval,
      isPublished: false,
    });

    const adapter: PublicNoteApprovalAdapter = new PublicNoteApprovalAdapter();

    // Author (USER_A) cannot approve or reject.
    const authorItems: Array<UnifiedApprovalItem> = await adapter.listPending(
      {
        projectId: PROJECT_ID,
        userId: USER_A,
        props: buildProps({ userId: USER_A }),
        now: FIXED_NOW,
      },
      50,
    );
    expect(authorItems).toHaveLength(1);
    expect(authorItems[0]!.canCurrentUserApprove).toBe(false);
    expect(authorItems[0]!.requiredApprovals).toBe(2);
    expect(authorItems[0]!.receivedApprovals).toBe(0);

    // Step 1 approver (USER_B) CAN approve.
    const approverItems: Array<UnifiedApprovalItem> = await adapter.listPending(
      {
        projectId: PROJECT_ID,
        userId: USER_B,
        props: buildProps({ userId: USER_B }),
        now: FIXED_NOW,
      },
      50,
    );
    expect(approverItems[0]!.canCurrentUserApprove).toBe(true);

    const service: UnifiedApprovalServiceClass =
      new UnifiedApprovalServiceClass([adapter]);

    // Rejecting without a reason fails closed before reaching engine.
    await expect(
      service.decideApproval({
        projectId: PROJECT_ID,
        engine: UnifiedApprovalEngine.PublicNote,
        sourceRecordId: `Incident:${noteId.toString()}`,
        userId: USER_B,
        props: buildProps({ userId: USER_B }),
        request: {
          action: UnifiedApprovalDecisionAction.Dismiss,
        },
        now: FIXED_NOW,
      }),
    ).rejects.toBeInstanceOf(BadDataException);
    expect(engineDecideSpy).not.toHaveBeenCalled();

    // Approving Step 1 advances to AwaitingSecondApproval (1/2).
    const step1Result: UnifiedApprovalDecisionResult =
      await service.decideApproval({
        projectId: PROJECT_ID,
        engine: UnifiedApprovalEngine.PublicNote,
        sourceRecordId: `Incident:${noteId.toString()}`,
        userId: USER_B,
        props: buildProps({ userId: USER_B }),
        request: {
          action: UnifiedApprovalDecisionAction.Approve,
          planFingerprint: approverItems[0]!.planFingerprint,
          reason: "Wording looks clear",
        },
        now: FIXED_NOW,
      });

    expect(step1Result.status).toBe(
      UnifiedApprovalStatus.AwaitingSecondApproval,
    );
    expect(step1Result.receivedApprovals).toBe(1);
    expect(step1Result.requiredApprovals).toBe(2);
    expect(step1Result.isAwaitingMoreApprovals).toBe(true);
    expect(engineDecideSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        noteId,
        decision: PublicNoteApprovalDecision.Approve,
        text: "Wording looks clear",
      }),
    );
  });

  test("AskAiApprovalAdapter enforces owner privacy isolation and delegates to ChatAgentRunner.resumeTurn", async () => {
    const conversationId: ObjectID = new ObjectID(
      "71111111-1111-4111-8111-111111111111",
    );
    const messageId: ObjectID = new ObjectID(
      "72222222-2222-4222-8222-222222222222",
    );
    const aiRunId: ObjectID = new ObjectID(
      "73333333-3333-4333-8333-333333333333",
    );

    const toolAction: AIChatToolAction = {
      id: "call_1",
      toolName: CALL_MCP_TOOL_WITH_APPROVAL_TOOL_NAME,
      title: "Drain node worker-04",
      description: "Call external MCP cluster tool",
      arguments: { server: "ops-mcp", tool: "drain_node" },
      isMutation: true,
      requiresApproval: true,
      status: AIChatToolActionStatus.Pending,
    };

    const message: AIConversationMessage = new AIConversationMessage();
    message._id = messageId.toString();
    message.projectId = PROJECT_ID;
    message.conversationId = conversationId;
    message.userId = USER_A;
    message.status = AIChatMessageStatus.WaitingForApproval;
    message.aiRunId = aiRunId;
    message.toolActions = [toolAction];
    message.createdAt = FIXED_NOW;

    const conversation: AIConversation = new AIConversation();
    conversation._id = conversationId.toString();
    conversation.permissionMode = AIChatPermissionMode.AskForApproval;

    const run: AIRun = new AIRun();
    run._id = aiRunId.toString();
    run.status = AIRunStatus.WaitingForApproval;

    jest
      .spyOn(AIConversationMessageService, "findBy")
      .mockResolvedValue([message]);
    jest
      .spyOn(AIConversationMessageService, "findOneBy")
      .mockResolvedValue(message);
    jest
      .spyOn(AIConversationService, "findOneById")
      .mockResolvedValue(conversation);
    jest.spyOn(AIRunService, "findOneById").mockResolvedValue(run);

    const resumeSpy: SpyInstance<typeof ChatAgentRunner.resumeTurn> = jest
      .spyOn(ChatAgentRunner, "resumeTurn")
      .mockResolvedValue(undefined);

    const adapter: AskAiApprovalAdapter = new AskAiApprovalAdapter();

    // Another user (USER_B) NEVER sees USER_A's personal Ask AI approval!
    const otherUserItems: Array<UnifiedApprovalItem> =
      await adapter.listPending(
        {
          projectId: PROJECT_ID,
          userId: USER_B,
          props: buildProps({ userId: USER_B }),
          now: FIXED_NOW,
        },
        50,
      );
    expect(otherUserItems).toEqual([]);

    // Owner (USER_A) sees the high-risk MCP tool action.
    const ownerItems: Array<UnifiedApprovalItem> = await adapter.listPending(
      {
        projectId: PROJECT_ID,
        userId: USER_A,
        props: buildProps({ userId: USER_A }),
        now: FIXED_NOW,
      },
      50,
    );
    expect(ownerItems).toHaveLength(1);
    expect(ownerItems[0]!.riskLevel).toBe(UnifiedApprovalRiskLevel.High);
    expect(ownerItems[0]!.canCurrentUserApprove).toBe(true);

    const service: UnifiedApprovalServiceClass =
      new UnifiedApprovalServiceClass([adapter]);

    const approved: UnifiedApprovalDecisionResult =
      await service.decideApproval({
        projectId: PROJECT_ID,
        engine: UnifiedApprovalEngine.AskAi,
        sourceRecordId: `${conversationId.toString()}:${messageId.toString()}`,
        userId: USER_A,
        props: buildProps({ userId: USER_A }),
        request: {
          action: UnifiedApprovalDecisionAction.Approve,
          planFingerprint: ownerItems[0]!.planFingerprint,
        },
        now: FIXED_NOW,
      });

    expect(approved.status).toBe(UnifiedApprovalStatus.Approved);
    expect(resumeSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        projectId: PROJECT_ID,
        userId: USER_A,
        conversationId,
        assistantMessageId: messageId,
        aiRunId,
      }),
      [{ toolCallId: "call_1", approved: true }],
    );
  });
});
