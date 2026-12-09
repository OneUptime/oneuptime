import Workflow from "../../../Models/DatabaseModels/Workflow";
import {
  UnifiedApprovalDecisionAction,
  UnifiedApprovalDecisionRequest,
  UnifiedApprovalDecisionResult,
  UnifiedApprovalEligibilityResult,
  UnifiedApprovalEngine,
  UnifiedApprovalItem,
  UnifiedApprovalStatus,
  UnifiedApprovalSubjectType,
  buildUnifiedApprovalId,
  evaluateApprovalEligibility,
  isUnifiedApprovalExpired,
} from "../../../Types/Approval/UnifiedApproval";
import OneUptimeDate from "../../../Types/Date";
import NotAuthorizedException from "../../../Types/Exception/NotAuthorizedException";
import Permission from "../../../Types/Permission";
import {
  WORKFLOW_RUN_PERMISSIONS,
  WORKFLOW_RUN_WILDCARD,
} from "../../../Types/Workflow/WorkflowRunPermissions";
import CallerPermission from "../Permission/CallerPermission";
import {
  UnifiedApprovalContext,
  UnifiedApprovalEngineAdapter,
} from "./UnifiedApprovalService";
import WorkflowApprovalStore, {
  RecordWorkflowApprovalDecisionResult,
  WorkflowApprovalRecord,
  WorkflowApprovalStoreClass,
} from "./WorkflowApprovalStore";

/*
 * UNIFIED APPROVAL ADAPTER FOR WORKFLOW APPROVAL STEPS (Issue #13220).
 *
 * Bridges RequestApproval workflow steps into UnifiedApprovalService under
 * UnifiedApprovalEngine.Workflow, enforcing:
 *   - Strict single-project tenant isolation
 *   - Workflow read & run/approve RBAC permissions
 *   - Separation of duties (requester cannot self-approve unless allowed)
 *   - 2-person / multi-person distinct approver rules
 *   - Plan fingerprint tamper detection
 *   - Atomic compare-and-swap transitions + immediate workflow resume
 */

export const WORKFLOW_APPROVAL_DECIDE_PERMISSIONS: ReadonlyArray<Permission> = [
  ...WORKFLOW_RUN_PERMISSIONS,
  WORKFLOW_RUN_WILDCARD,
];

export const WORKFLOW_APPROVAL_DECIDE_DENIED_MESSAGE: string =
  "You do not have permission to approve or reject workflow approval steps in this project.";

export default class WorkflowApprovalAdapter
  implements UnifiedApprovalEngineAdapter
{
  public readonly engine: UnifiedApprovalEngine =
    UnifiedApprovalEngine.Workflow;

  private readonly store: WorkflowApprovalStoreClass;

  public constructor(
    store: WorkflowApprovalStoreClass = WorkflowApprovalStore,
  ) {
    this.store = store;
  }

  public static canRead(context: UnifiedApprovalContext): boolean {
    if (context.props.isRoot || context.props.isMasterAdmin) {
      return true;
    }

    return CallerPermission.holdsAnyOf(
      context.props,
      new Workflow().getReadPermissions(),
      { projectId: context.projectId },
    );
  }

  public static canDecide(context: UnifiedApprovalContext): boolean {
    if (context.props.isRoot || context.props.isMasterAdmin) {
      return true;
    }

    return CallerPermission.holdsAnyOf(
      context.props,
      [...WORKFLOW_APPROVAL_DECIDE_PERMISSIONS],
      { projectId: context.projectId },
    );
  }

  public static normalizeRecord(data: {
    record: WorkflowApprovalRecord;
    context: UnifiedApprovalContext;
  }): UnifiedApprovalItem {
    const { record, context } = data;
    const hasPermission: boolean = WorkflowApprovalAdapter.canDecide(context);
    const effectiveStatus: UnifiedApprovalStatus = isUnifiedApprovalExpired(
      record,
      context.now,
    )
      ? UnifiedApprovalStatus.Expired
      : record.status;

    const eligibility: UnifiedApprovalEligibilityResult =
      evaluateApprovalEligibility({
        item: {
          status: effectiveStatus,
          requiredApprovals: record.requiredApprovals,
          receivedApprovals: record.receivedApprovals,
          approverUserIds: record.approverUserIds,
          requestedByUserId: record.requestedByUserId,
          planFingerprint: record.planFingerprint,
          expiresAt: record.expiresAt,
          enforceSeparationOfDuties: record.enforceSeparationOfDuties,
          separationOfDutiesAppliesToDismiss: false,
          requiresPlanFingerprint: false,
          requiresDismissReason: false,
        },
        actorUserId: context.userId,
        action: UnifiedApprovalDecisionAction.Approve,
        hasPermission,
        missingPermissionReason: WORKFLOW_APPROVAL_DECIDE_DENIED_MESSAGE,
        now: context.now,
      });

    return {
      id: buildUnifiedApprovalId(
        UnifiedApprovalEngine.Workflow,
        record.approvalId,
      ),
      engine: UnifiedApprovalEngine.Workflow,
      sourceRecordId: record.approvalId,
      projectId: record.projectId,
      title: record.title,
      summary: record.summary,
      riskLevel: record.riskLevel,
      status: effectiveStatus,
      requiredApprovals: record.requiredApprovals,
      receivedApprovals: record.receivedApprovals,
      approverUserIds: [...record.approverUserIds],
      ...(record.requestedByUserId
        ? { requestedByUserId: record.requestedByUserId }
        : {}),
      planFingerprint: record.planFingerprint,
      createdAt: record.createdAt,
      expiresAt: record.expiresAt,
      subjectType: UnifiedApprovalSubjectType.Workflow,
      subjectId: record.workflowId,
      ...(record.workflowName ? { subjectName: record.workflowName } : {}),
      ...(record.actionPreview ? { actionPreview: record.actionPreview } : {}),
      ...(record.deepLinkPath ? { deepLinkPath: record.deepLinkPath } : {}),
      canCurrentUserApprove: eligibility.eligible,
      ...(eligibility.eligible
        ? {}
        : { cannotApproveReason: eligibility.reason }),
      enforceSeparationOfDuties: record.enforceSeparationOfDuties,
      separationOfDutiesAppliesToDismiss: false,
      requiresPlanFingerprint: false,
      requiresDismissReason: false,
      metadata: {
        workflowId: record.workflowId,
        workflowLogId: record.workflowLogId,
        nodeId: record.nodeId,
        ...(record.workflowName ? { workflowName: record.workflowName } : {}),
      },
    };
  }

  public async listPending(
    context: UnifiedApprovalContext,
    limit: number,
  ): Promise<Array<UnifiedApprovalItem>> {
    if (!WorkflowApprovalAdapter.canRead(context)) {
      return [];
    }

    const records: Array<WorkflowApprovalRecord> =
      await this.store.listPendingApprovals({
        projectId: context.projectId,
        now: context.now,
        limit,
      });

    return records.map(
      (record: WorkflowApprovalRecord): UnifiedApprovalItem => {
        return WorkflowApprovalAdapter.normalizeRecord({ record, context });
      },
    );
  }

  public async getBySourceRecordId(
    context: UnifiedApprovalContext,
    sourceRecordId: string,
  ): Promise<UnifiedApprovalItem | null> {
    if (!WorkflowApprovalAdapter.canRead(context)) {
      return null;
    }

    const record: WorkflowApprovalRecord | null = await this.store.getApproval(
      context.projectId,
      sourceRecordId,
    );

    if (!record) {
      return null;
    }

    return WorkflowApprovalAdapter.normalizeRecord({ record, context });
  }

  public async decide(
    context: UnifiedApprovalContext,
    sourceRecordId: string,
    request: UnifiedApprovalDecisionRequest,
  ): Promise<UnifiedApprovalDecisionResult> {
    if (!WorkflowApprovalAdapter.canDecide(context)) {
      throw new NotAuthorizedException(WORKFLOW_APPROVAL_DECIDE_DENIED_MESSAGE);
    }

    const decision: RecordWorkflowApprovalDecisionResult =
      await this.store.recordDecision({
        projectId: context.projectId,
        approvalId: sourceRecordId,
        actorUserId: context.userId,
        action: request.action,
        reason: request.reason,
        planFingerprint: request.planFingerprint,
        now: context.now,
      });

    const record: WorkflowApprovalRecord = decision.record;
    const isAwaitingMoreApprovals: boolean =
      record.status === UnifiedApprovalStatus.AwaitingSecondApproval;
    const isDismiss: boolean =
      request.action === UnifiedApprovalDecisionAction.Dismiss;

    let message: string;

    if (isDismiss) {
      message = "Workflow approval rejected and run resumed on Rejected port.";
    } else if (isAwaitingMoreApprovals) {
      message = `Approval ${record.receivedApprovals} of ${record.requiredApprovals} recorded. Waiting for another distinct approver.`;
    } else {
      message = "Workflow approval granted and run resumed on Approved port.";
    }

    return {
      id: buildUnifiedApprovalId(this.engine, record.approvalId),
      engine: this.engine,
      sourceRecordId: record.approvalId,
      action: request.action,
      status: record.status,
      receivedApprovals: record.receivedApprovals,
      requiredApprovals: record.requiredApprovals,
      isAwaitingMoreApprovals,
      decidedByUserId: context.userId.toString(),
      decidedAt:
        record.decidedAt || OneUptimeDate.getCurrentDate().toISOString(),
      message,
      engineResult: {
        workflowId: record.workflowId,
        workflowLogId: record.workflowLogId,
        nodeId: record.nodeId,
        approvalId: record.approvalId,
        approverUserIds: record.approverUserIds,
        ...(record.decisionReason
          ? { decisionReason: record.decisionReason }
          : {}),
      },
    };
  }
}
