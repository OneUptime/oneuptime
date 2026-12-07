import AutoRemediationSuggestion from "../../../Models/DatabaseModels/AutoRemediationSuggestion";
import AIConversation from "../../../Models/DatabaseModels/AIConversation";
import AIConversationMessage from "../../../Models/DatabaseModels/AIConversationMessage";
import AIRun from "../../../Models/DatabaseModels/AIRun";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import RunbookExecution from "../../../Models/DatabaseModels/RunbookExecution";
import SecurityPlaybookRun from "../../../Models/DatabaseModels/SecurityPlaybookRun";
import AIChatMessageStatus from "../../../Types/AI/AIChatMessageStatus";
import AIChatPermissionMode, {
  AIChatPermissionModeHelper,
} from "../../../Types/AI/AIChatPermissionMode";
import {
  AIChatToolAction,
  AIChatToolActionStatus,
} from "../../../Types/AI/AIChatTypes";
import AIRunStatus from "../../../Types/AI/AIRunStatus";
import { CALL_MCP_TOOL_WITH_APPROVAL_TOOL_NAME } from "../../../Types/AI/ExternalMcpServer/ExternalMcpToolNames";
import {
  UnifiedApprovalDegradedEngine,
  UnifiedApprovalDecisionAction,
  UnifiedApprovalDecisionRequest,
  UnifiedApprovalDecisionResult,
  UnifiedApprovalEligibilityResult,
  UnifiedApprovalEngine,
  UnifiedApprovalIneligibilityCode,
  UnifiedApprovalItem,
  UnifiedApprovalListOptions,
  UnifiedApprovalListResult,
  UnifiedApprovalRiskLevel,
  UnifiedApprovalStatus,
  UnifiedApprovalSubjectType,
  UNIFIED_APPROVAL_ENGINES,
  UNIFIED_APPROVAL_MAX_REASON_LENGTH,
  buildUnifiedApprovalId,
  clampUnifiedApprovalLimit,
  computeApprovalFingerprint,
  createEmptyCountsByEngine,
  evaluateApprovalEligibility,
  isSameApprovalUser,
  isUnifiedApprovalDecisionAction,
  isUnifiedApprovalEngine,
  isUnifiedApprovalExpired,
  sortUnifiedApprovalItems,
} from "../../../Types/Approval/UnifiedApproval";
import {
  AiRemediationCommandPlan,
  AiRemediationCommandPlanUtil,
} from "../../../Types/AutoRemediation/AiRemediationCommandPlan";
import AutoRemediationSuggestionStatus from "../../../Types/AutoRemediation/AutoRemediationSuggestionStatus";
import AutoRemediationSuggestionType from "../../../Types/AutoRemediation/AutoRemediationSuggestionType";
import {
  ExternalMcpToolCallPlan,
  ExternalMcpToolCallPlanUtil,
} from "../../../Types/AutoRemediation/ExternalMcpToolCallPlan";
import {
  encodeRemediationApprovalStep,
  RemediationApprovalStep,
} from "../../../Types/AutoRemediation/RemediationApprovals";
import { getRemediationPlanFingerprint } from "../../../Types/AutoRemediation/RemediationPlanFingerprint";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import PartialEntity from "../../../Types/Database/PartialEntity";
import OneUptimeDate from "../../../Types/Date";
import BadDataException from "../../../Types/Exception/BadDataException";
import NotAuthorizedException from "../../../Types/Exception/NotAuthorizedException";
import NotFoundException from "../../../Types/Exception/NotFoundException";
import { JSONArray, JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import ProductKey from "../../../Types/Product/ProductKey";
import { DEFAULT_READER_LANGUAGE } from "../../../Types/ReaderLanguage";
import RunbookExecutionStatus from "../../../Types/Runbook/RunbookExecutionStatus";
import {
  applyRunbookStepAction,
  decideRunbookStepAction,
  RunbookStepAction,
  RunbookStepActionDecision,
} from "../../../Types/Runbook/RunbookStepAction";
import {
  getRunbookStepWait,
  RunbookStepWait,
} from "../../../Types/Runbook/RunbookStepApproval";
import { RunbookStepExecutionState } from "../../../Types/Runbook/RunbookStepExecution";
import RunbookStepType from "../../../Types/Runbook/RunbookStepType";
import {
  SecurityPlaybookActionDefinition,
  actsOnSecurityEntities,
  actsThroughBlocklist,
  getSecurityPlaybookAction,
} from "../../../Types/SecurityPlaybook/SecurityPlaybookAction";
import SecurityPlaybookRunStatus from "../../../Types/SecurityPlaybook/SecurityPlaybookRunStatus";
import {
  SecurityPlaybookApprovalDecision,
  SecurityPlaybookTarget,
  SecurityPlaybookTargetState,
} from "../../../Types/SecurityPlaybook/SecurityPlaybookStepResult";
import PublicNoteApproval, {
  PublicNoteApprovalColumns,
  PublicNoteApprovalDecision,
  PublicNoteApprovalEventType,
  PublicNoteApprovalGiven,
  PublicNoteApprovalPosition,
  PublicNoteApprovalRound,
  PublicNoteApprovalState,
  PublicNoteApprovalStatus,
  PublicNoteApprovalStepRule,
} from "../../../Types/StatusPage/PublicNoteApproval";
import CommonAPI from "../../API/CommonAPI";
import AIConversationMessageService from "../../Services/AIConversationMessageService";
import AIConversationService from "../../Services/AIConversationService";
import AIRunService from "../../Services/AIRunService";
import AuditLogService from "../../Services/AuditLogService";
import AutoRemediationSuggestionService from "../../Services/AutoRemediationSuggestionService";
import IncidentEpisodePublicNoteService from "../../Services/IncidentEpisodePublicNoteService";
import IncidentPublicNoteService from "../../Services/IncidentPublicNoteService";
import RunbookExecutionService from "../../Services/RunbookExecutionService";
import ScheduledMaintenancePublicNoteService from "../../Services/ScheduledMaintenancePublicNoteService";
import SecurityPlaybookRunService from "../../Services/SecurityPlaybookRunService";
import Query from "../../Types/Database/Query";
import Select from "../../Types/Database/Select";
import ChatAgentRunner, {
  ResumeToolDecision,
} from "../AI/Chat/ChatAgentRunner";
import RemediationApproval from "../AutoRemediation/RemediationApproval";
import {
  getCountedFirstApproverId,
  getFixApprovalsNeeded,
  getFixApprovalStep,
  hasRiskierChangeNow,
  readTwoApprovalsRule,
} from "../AutoRemediation/RemediationApprovalsNeeded";
import logger from "../Logger";
import PublicNoteApprovalEngine, {
  PublicNoteApprovalHost,
  PublicNoteApprovalOutcome,
  PublicNoteKind,
} from "../Notes/PublicNoteApprovalEngine";
import PublicNoteApprovalPolicy from "../Notes/PublicNoteApprovalPolicy";
import CallerPermission from "../Permission/CallerPermission";
import {
  RUNBOOK_ADVANCE_PERMISSIONS,
  RUNBOOK_EXECUTE_PERMISSIONS,
  assertCanAdvanceRunbookExecutions,
} from "../Runbook/RunbookExecutePermission";
import RunbookPrivateRecordAccess from "../Runbook/RunbookPrivateRecordAccess";
import RunbookRunAccess from "../Runbook/RunbookRunAccess";
import RunbookStarter from "../Runbook/RunbookStarter";
import SecurityPlaybookApprovalReader from "../SecurityPlaybook/SecurityPlaybookApprovalReader";
import { getStepTitle } from "../SecurityPlaybook/SecurityPlaybookEngine";
import SecurityPlaybookRunDecision from "../SecurityPlaybook/SecurityPlaybookRunDecision";
import ServerProducts from "../ServerProducts/ServerProducts";
import CaptureSpan from "../Telemetry/CaptureSpan";
import WorkspacePublicNoteApproval from "../Workspace/WorkspacePublicNoteApproval";
import WorkflowApprovalAdapter from "./WorkflowApprovalAdapter";

/*
 * UNIFIED APPROVAL INBOX SERVICE (Issue #13219).
 *
 * Consolidates pending human approvals across all 5 existing OneUptime
 * approval engines (AutoRemediation, RunbookStep, SecurityPlaybook,
 * PublicNote, AskAi) plus an extensible adapter registry ready for Workflow
 * approvals (P4.8).
 *
 * Preserves every underlying table, RBAC permission check, private-record
 * filter, compare-and-set transition, plan fingerprint, 2-person distinct
 * approver rule, and separation-of-duties invariant.
 */

export interface UnifiedApprovalContext {
  projectId: ObjectID;
  userId: ObjectID;
  props: DatabaseCommonInteractionProps;
  now: Date;
}

export interface UnifiedApprovalEngineAdapter {
  readonly engine: UnifiedApprovalEngine;
  listPending(
    context: UnifiedApprovalContext,
    limit: number,
  ): Promise<Array<UnifiedApprovalItem>>;
  getBySourceRecordId(
    context: UnifiedApprovalContext,
    sourceRecordId: string,
  ): Promise<UnifiedApprovalItem | null>;
  decide(
    context: UnifiedApprovalContext,
    sourceRecordId: string,
    request: UnifiedApprovalDecisionRequest,
    currentItem?: UnifiedApprovalItem | undefined,
  ): Promise<UnifiedApprovalDecisionResult>;
}

const PREVIEW_MAX_LENGTH: number = 400;

function truncateText(text: string | undefined | null, maxLen: number): string {
  if (!text) {
    return "";
  }

  const normalized: string = text.trim();

  if (normalized.length <= maxLen) {
    return normalized;
  }

  return `${normalized.slice(0, Math.max(0, maxLen - 1)).trimEnd()}…`;
}

function toIsoString(value: Date | string | undefined | null): string {
  if (value instanceof Date && Number.isFinite(value.getTime())) {
    return value.toISOString();
  }

  if (typeof value === "string" && value.trim()) {
    const parsed: number = Date.parse(value);

    if (Number.isFinite(parsed)) {
      return new Date(parsed).toISOString();
    }
  }

  return OneUptimeDate.getCurrentDate().toISOString();
}

function cleanReason(reason: string | undefined): string | undefined {
  if (typeof reason !== "string") {
    return undefined;
  }

  const trimmed: string = reason
    .trim()
    .slice(0, UNIFIED_APPROVAL_MAX_REASON_LENGTH);

  return trimmed || undefined;
}

/*
 * Pins props to the requested project and user and disables multi-tenant
 * widening so every underlying database query stays strictly scoped.
 */
function pinViewerProps(data: {
  projectId: ObjectID;
  userId: ObjectID;
  props: DatabaseCommonInteractionProps;
}): DatabaseCommonInteractionProps {
  return {
    ...data.props,
    tenantId: data.projectId,
    userId: data.userId,
    isMultiTenantRequest: false,
  };
}

// ---------- Source record ID parsers ----------

export function parseRunbookStepSourceRecordId(
  sourceRecordId: string,
): { executionId: ObjectID; stepId: string } | null {
  const separatorIndex: number = sourceRecordId.indexOf(":");

  if (separatorIndex <= 0) {
    return null;
  }

  const executionIdRaw: string = sourceRecordId.slice(0, separatorIndex).trim();
  const stepId: string = sourceRecordId.slice(separatorIndex + 1).trim();

  if (!ObjectID.isValidUUID(executionIdRaw) || !stepId) {
    return null;
  }

  return {
    executionId: new ObjectID(executionIdRaw),
    stepId,
  };
}

export function parsePublicNoteSourceRecordId(
  sourceRecordId: string,
): { kind: PublicNoteKind; noteId: ObjectID } | null {
  const separatorIndex: number = sourceRecordId.indexOf(":");

  if (separatorIndex <= 0) {
    return null;
  }

  const kindRaw: string = sourceRecordId.slice(0, separatorIndex).trim();
  const noteIdRaw: string = sourceRecordId.slice(separatorIndex + 1).trim();

  const validKinds: ReadonlyArray<string> = Object.values(PublicNoteKind);

  if (!validKinds.includes(kindRaw) || !ObjectID.isValidUUID(noteIdRaw)) {
    return null;
  }

  return {
    kind: kindRaw as PublicNoteKind,
    noteId: new ObjectID(noteIdRaw),
  };
}

export function parseAskAiSourceRecordId(sourceRecordId: string): {
  conversationId?: ObjectID | undefined;
  assistantMessageId: ObjectID;
} | null {
  const trimmed: string = sourceRecordId.trim();

  if (!trimmed) {
    return null;
  }

  const separatorIndex: number = trimmed.indexOf(":");

  if (separatorIndex === -1) {
    if (!ObjectID.isValidUUID(trimmed)) {
      return null;
    }

    return { assistantMessageId: new ObjectID(trimmed) };
  }

  const conversationIdRaw: string = trimmed.slice(0, separatorIndex).trim();
  const messageIdRaw: string = trimmed.slice(separatorIndex + 1).trim();

  if (
    !ObjectID.isValidUUID(conversationIdRaw) ||
    !ObjectID.isValidUUID(messageIdRaw)
  ) {
    return null;
  }

  return {
    conversationId: new ObjectID(conversationIdRaw),
    assistantMessageId: new ObjectID(messageIdRaw),
  };
}

/*
 * ============================================================================
 * Adapter 1: Auto-Remediation
 * ============================================================================
 */

export class AutoRemediationApprovalAdapter
  implements UnifiedApprovalEngineAdapter
{
  public readonly engine: UnifiedApprovalEngine =
    UnifiedApprovalEngine.AutoRemediation;

  private static readonly SUGGESTION_SELECT: Select<AutoRemediationSuggestion> =
    {
      _id: true,
      projectId: true,
      status: true,
      suggestionType: true,
      ruleNameSnapshot: true,
      runbookId: true,
      runbookNameSnapshot: true,
      incidentId: true,
      alertId: true,
      commandPlan: true,
      mcpToolCallPlan: true,
      rationaleMarkdown: true,
      firstApprovedByUserId: true,
      firstApprovedAt: true,
      firstApprovedPlanFingerprint: true,
      createdAt: true,
    };

  private static canRead(context: UnifiedApprovalContext): boolean {
    if (context.props.isRoot || context.props.isMasterAdmin) {
      return true;
    }

    return CallerPermission.holdsAnyOf(
      context.props,
      new AutoRemediationSuggestion().getReadPermissions(),
      { projectId: context.projectId },
    );
  }

  private static canExecute(context: UnifiedApprovalContext): boolean {
    if (context.props.isRoot || context.props.isMasterAdmin) {
      return true;
    }

    return CallerPermission.holdsAnyOf(
      context.props,
      RUNBOOK_EXECUTE_PERMISSIONS,
      { projectId: context.projectId },
    );
  }

  private static normalizeSuggestion(data: {
    suggestion: AutoRemediationSuggestion;
    isTwoApprovalsRuleOn: boolean;
    context: UnifiedApprovalContext;
  }): UnifiedApprovalItem {
    const { suggestion, isTwoApprovalsRuleOn, context } = data;
    const suggestionId: string = (
      suggestion.id ||
      suggestion._id ||
      ""
    ).toString();
    const projectId: string = (
      suggestion.projectId || context.projectId
    ).toString();
    const plan: AiRemediationCommandPlan | null =
      suggestion.suggestionType === AutoRemediationSuggestionType.CommandPlan
        ? AiRemediationCommandPlanUtil.parse(suggestion.commandPlan)
        : null;
    const mcpPlan: ExternalMcpToolCallPlan | null =
      suggestion.suggestionType === AutoRemediationSuggestionType.McpToolCalls
        ? ExternalMcpToolCallPlanUtil.parse(suggestion.mcpToolCallPlan)
        : null;

    const fingerprint: string = getRemediationPlanFingerprint(suggestion);
    const projectStub: { requireTwoApprovalsForRiskierFixes: boolean } = {
      requireTwoApprovalsForRiskierFixes: isTwoApprovalsRuleOn,
    };
    const requiredApprovals: number = getFixApprovalsNeeded({
      project: projectStub,
      suggestionType: suggestion.suggestionType,
      plan,
    });
    const countedFirstApproverId: ObjectID | undefined =
      getCountedFirstApproverId(suggestion);
    const approverUserIds: Array<string> = countedFirstApproverId
      ? [countedFirstApproverId.toString()]
      : [];
    const receivedApprovals: number = approverUserIds.length;
    const step: RemediationApprovalStep = getFixApprovalStep({
      project: projectStub,
      suggestion,
    });

    const status: UnifiedApprovalStatus =
      receivedApprovals > 0 && requiredApprovals > 1
        ? UnifiedApprovalStatus.AwaitingSecondApproval
        : UnifiedApprovalStatus.Pending;

    let riskLevel: UnifiedApprovalRiskLevel = UnifiedApprovalRiskLevel.Low;
    let title: string = suggestion.runbookNameSnapshot
      ? `Run remediation runbook: ${suggestion.runbookNameSnapshot}`
      : "Approve auto-remediation fix";
    let actionPreview: string | undefined;

    if (
      suggestion.suggestionType === AutoRemediationSuggestionType.McpToolCalls
    ) {
      riskLevel = UnifiedApprovalRiskLevel.Critical;
      const callsCount: number = mcpPlan
        ? ExternalMcpToolCallPlanUtil.getProposedCalls(mcpPlan).length
        : 0;
      title = `Approve MCP remediation (${callsCount} tool ${callsCount === 1 ? "call" : "calls"})`;
      const toolNames: Array<string> = mcpPlan
        ? ExternalMcpToolCallPlanUtil.getProposedCalls(mcpPlan).map(
            (call: { serverNameSnapshot?: string; toolName: string }) => {
              return call.serverNameSnapshot
                ? `${call.serverNameSnapshot}.${call.toolName}`
                : call.toolName;
            },
          )
        : [];
      actionPreview = truncateText(toolNames.join(", "), PREVIEW_MAX_LENGTH);
    } else if (
      suggestion.suggestionType === AutoRemediationSuggestionType.CommandPlan
    ) {
      riskLevel = hasRiskierChangeNow(plan)
        ? UnifiedApprovalRiskLevel.High
        : UnifiedApprovalRiskLevel.Medium;
      const commandCount: number = plan?.commands.length || 0;
      title = `Approve AI command plan (${commandCount} ${commandCount === 1 ? "command" : "commands"})`;
      const commandSummary: string = (plan?.commands || [])
        .slice(0, 3)
        .map((cmd: { command: string }) => {
          return cmd.command;
        })
        .join(" && ");
      actionPreview = truncateText(commandSummary, PREVIEW_MAX_LENGTH);
    } else if (suggestion.runbookNameSnapshot) {
      actionPreview = truncateText(
        `Start runbook "${suggestion.runbookNameSnapshot}"`,
        PREVIEW_MAX_LENGTH,
      );
    }

    const subjectType: UnifiedApprovalSubjectType = suggestion.incidentId
      ? UnifiedApprovalSubjectType.Incident
      : suggestion.alertId
        ? UnifiedApprovalSubjectType.Alert
        : UnifiedApprovalSubjectType.Other;
    const subjectId: string | undefined =
      suggestion.incidentId?.toString() || suggestion.alertId?.toString();
    const deepLinkPath: string | undefined = suggestion.incidentId
      ? `/dashboard/${projectId}/incidents/${suggestion.incidentId.toString()}`
      : suggestion.alertId
        ? `/dashboard/${projectId}/alerts/${suggestion.alertId.toString()}`
        : undefined;

    const hasPermission: boolean =
      AutoRemediationApprovalAdapter.canExecute(context);

    const draftItem: UnifiedApprovalItem = {
      id: buildUnifiedApprovalId(
        UnifiedApprovalEngine.AutoRemediation,
        suggestionId,
      ),
      engine: UnifiedApprovalEngine.AutoRemediation,
      sourceRecordId: suggestionId,
      projectId,
      title,
      summary:
        truncateText(suggestion.rationaleMarkdown, PREVIEW_MAX_LENGTH) ||
        suggestion.ruleNameSnapshot ||
        title,
      riskLevel,
      status,
      requiredApprovals,
      receivedApprovals,
      approverUserIds,
      planFingerprint: fingerprint,
      createdAt: toIsoString(suggestion.createdAt),
      subjectType,
      subjectId,
      subjectName: suggestion.ruleNameSnapshot || undefined,
      actionPreview,
      deepLinkPath,
      canCurrentUserApprove: false,
      enforceSeparationOfDuties: false,
      requiresPlanFingerprint: false,
      requiresDismissReason: false,
      metadata: {
        suggestionType:
          suggestion.suggestionType || AutoRemediationSuggestionType.Runbook,
        approvalStep: encodeRemediationApprovalStep(step),
        ...(suggestion.incidentId
          ? { incidentId: suggestion.incidentId.toString() }
          : {}),
        ...(suggestion.alertId
          ? { alertId: suggestion.alertId.toString() }
          : {}),
        ...(suggestion.runbookId
          ? { runbookId: suggestion.runbookId.toString() }
          : {}),
      },
    };

    const eligibility: UnifiedApprovalEligibilityResult =
      evaluateApprovalEligibility({
        item: draftItem,
        actorUserId: context.userId,
        action: UnifiedApprovalDecisionAction.Approve,
        hasPermission,
        missingPermissionReason:
          "You do not have permission to execute runbooks or approve fixes in this project.",
        now: context.now,
      });

    draftItem.canCurrentUserApprove = eligibility.eligible;
    draftItem.cannotApproveReason = eligibility.reason;

    return draftItem;
  }

  public async listPending(
    context: UnifiedApprovalContext,
    limit: number,
  ): Promise<Array<UnifiedApprovalItem>> {
    if (!AutoRemediationApprovalAdapter.canRead(context)) {
      return [];
    }

    const suggestions: Array<AutoRemediationSuggestion> =
      await AutoRemediationSuggestionService.findBy({
        query: {
          projectId: context.projectId,
          status: AutoRemediationSuggestionStatus.Suggested,
        },
        select: AutoRemediationApprovalAdapter.SUGGESTION_SELECT,
        sort: { createdAt: SortOrder.Descending },
        limit,
        skip: 0,
        props: context.props,
      });

    if (suggestions.length === 0) {
      return [];
    }

    const twoApprovalsRule: boolean | null = await readTwoApprovalsRule(
      context.projectId,
    );

    return suggestions.map(
      (suggestion: AutoRemediationSuggestion): UnifiedApprovalItem => {
        return AutoRemediationApprovalAdapter.normalizeSuggestion({
          suggestion,
          isTwoApprovalsRuleOn: twoApprovalsRule === true,
          context,
        });
      },
    );
  }

  public async getBySourceRecordId(
    context: UnifiedApprovalContext,
    sourceRecordId: string,
  ): Promise<UnifiedApprovalItem | null> {
    if (
      !ObjectID.isValidUUID(sourceRecordId) ||
      !AutoRemediationApprovalAdapter.canRead(context)
    ) {
      return null;
    }

    const suggestion: AutoRemediationSuggestion | null =
      await AutoRemediationSuggestionService.findOneBy({
        query: {
          _id: sourceRecordId,
          projectId: context.projectId,
        },
        select: AutoRemediationApprovalAdapter.SUGGESTION_SELECT,
        props: context.props,
      });

    if (
      !suggestion ||
      suggestion.status !== AutoRemediationSuggestionStatus.Suggested
    ) {
      return null;
    }

    const twoApprovalsRule: boolean | null = await readTwoApprovalsRule(
      context.projectId,
    );

    return AutoRemediationApprovalAdapter.normalizeSuggestion({
      suggestion,
      isTwoApprovalsRuleOn: twoApprovalsRule === true,
      context,
    });
  }

  public async decide(
    context: UnifiedApprovalContext,
    sourceRecordId: string,
    request: UnifiedApprovalDecisionRequest,
    currentItem?: UnifiedApprovalItem | undefined,
  ): Promise<UnifiedApprovalDecisionResult> {
    if (!ObjectID.isValidUUID(sourceRecordId)) {
      throw new BadDataException(
        "A valid auto-remediation suggestion ID is required.",
      );
    }

    const decidedAt: string = OneUptimeDate.getCurrentDate().toISOString();
    const expectedRequired: number = currentItem?.requiredApprovals || 1;
    const priorReceived: number = currentItem?.receivedApprovals || 0;

    if (request.action === UnifiedApprovalDecisionAction.Dismiss) {
      const result: JSONObject = await RemediationApproval.dismiss({
        props: context.props,
        suggestionId: sourceRecordId,
        expectedPlanFingerprint: request.planFingerprint,
        from: request.from,
      });

      return {
        id: buildUnifiedApprovalId(this.engine, sourceRecordId),
        engine: this.engine,
        sourceRecordId,
        action: request.action,
        status: UnifiedApprovalStatus.Dismissed,
        receivedApprovals: priorReceived,
        requiredApprovals: expectedRequired,
        isAwaitingMoreApprovals: false,
        decidedByUserId: context.userId.toString(),
        decidedAt,
        message: "Auto-remediation suggestion dismissed.",
        engineResult: result,
      };
    }

    const result: JSONObject = await RemediationApproval.approve({
      props: context.props,
      suggestionId: sourceRecordId,
      expectedPlanFingerprint: request.planFingerprint,
      expectedApprovalStep: request.expectedApprovalStep,
      from: request.from,
    });

    const isWaitingForSecond: boolean =
      result["isWaitingForSecondApproval"] === true;
    const requiredApprovals: number = isWaitingForSecond
      ? Math.max(expectedRequired, 2)
      : expectedRequired;
    const receivedApprovals: number = isWaitingForSecond
      ? 1
      : Math.max(priorReceived + 1, requiredApprovals);

    return {
      id: buildUnifiedApprovalId(this.engine, sourceRecordId),
      engine: this.engine,
      sourceRecordId,
      action: request.action,
      status: isWaitingForSecond
        ? UnifiedApprovalStatus.AwaitingSecondApproval
        : UnifiedApprovalStatus.Approved,
      receivedApprovals,
      requiredApprovals,
      isAwaitingMoreApprovals: isWaitingForSecond,
      decidedByUserId: context.userId.toString(),
      decidedAt,
      message: isWaitingForSecond
        ? "First approval recorded. Waiting for a second approver before execution."
        : "Auto-remediation suggestion approved and execution started.",
      engineResult: result,
    };
  }
}

/*
 * ============================================================================
 * Adapter 2: Runbook Step
 * ============================================================================
 */

export class RunbookStepApprovalAdapter
  implements UnifiedApprovalEngineAdapter
{
  public readonly engine: UnifiedApprovalEngine =
    UnifiedApprovalEngine.RunbookStep;

  private static readonly EXECUTION_SELECT: Select<RunbookExecution> = {
    _id: true,
    projectId: true,
    runbookId: true,
    runbookNameSnapshot: true,
    status: true,
    stepExecutions: true,
    triggeredByUserId: true,
    incidentId: true,
    alertId: true,
    scheduledMaintenanceId: true,
    version: true,
    createdAt: true,
  };

  private static canRead(context: UnifiedApprovalContext): boolean {
    if (context.props.isRoot || context.props.isMasterAdmin) {
      return true;
    }

    return CallerPermission.holdsAnyOf(
      context.props,
      new RunbookExecution().getReadPermissions(),
      { projectId: context.projectId },
    );
  }

  private static canAdvance(context: UnifiedApprovalContext): boolean {
    if (context.props.isRoot || context.props.isMasterAdmin) {
      return true;
    }

    return CallerPermission.holdsAnyOf(
      context.props,
      RUNBOOK_ADVANCE_PERMISSIONS,
      { projectId: context.projectId },
    );
  }

  private static computeStepFingerprint(data: {
    executionId: string;
    stepExecution: RunbookStepExecutionState;
    version: number | undefined;
  }): string {
    return computeApprovalFingerprint({
      engine: UnifiedApprovalEngine.RunbookStep,
      executionId: data.executionId.toLowerCase(),
      stepId: data.stepExecution.step.id,
      stepType: data.stepExecution.step.type,
      title: data.stepExecution.step.title || "",
      config: data.stepExecution.step.config || {},
      version: data.version ?? 0,
    });
  }

  private static inferStepRiskLevel(
    stepExecution: RunbookStepExecutionState,
    wait: RunbookStepWait,
  ): UnifiedApprovalRiskLevel {
    const type: RunbookStepType = stepExecution.step.type;

    if (
      type === RunbookStepType.Kubectl ||
      type === RunbookStepType.Kubernetes ||
      type === RunbookStepType.Bash ||
      type === RunbookStepType.SSH ||
      type === RunbookStepType.ResourceCommand
    ) {
      return UnifiedApprovalRiskLevel.High;
    }

    if (
      wait === RunbookStepWait.ApprovalToRun ||
      type === RunbookStepType.HttpRequest ||
      type === RunbookStepType.JavaScript
    ) {
      return UnifiedApprovalRiskLevel.Medium;
    }

    return UnifiedApprovalRiskLevel.Low;
  }

  private static normalizeStep(data: {
    execution: RunbookExecution;
    stepExecution: RunbookStepExecutionState;
    wait: RunbookStepWait;
    context: UnifiedApprovalContext;
  }): UnifiedApprovalItem {
    const { execution, stepExecution, wait, context } = data;
    const executionId: string = (
      execution.id ||
      execution._id ||
      ""
    ).toString();
    const projectId: string = (
      execution.projectId || context.projectId
    ).toString();
    const stepId: string = stepExecution.step.id;
    const sourceRecordId: string = `${executionId}:${stepId}`;
    const runbookName: string = execution.runbookNameSnapshot || "Runbook";
    const stepTitle: string = stepExecution.step.title || `Step ${stepId}`;
    const version: number | undefined =
      typeof execution.version === "number" ? execution.version : undefined;

    const fingerprint: string =
      RunbookStepApprovalAdapter.computeStepFingerprint({
        executionId,
        stepExecution,
        version,
      });

    const waitDescription: string =
      wait === RunbookStepWait.ApprovalToRun
        ? `Waiting for approval before running ${stepExecution.step.type} step "${stepTitle}".`
        : wait === RunbookStepWait.ApprovalToContinue
          ? `Waiting for approval to continue after step "${stepTitle}".`
          : `Manual step "${stepTitle}" waiting to be completed.`;

    const subjectType: UnifiedApprovalSubjectType = execution.incidentId
      ? UnifiedApprovalSubjectType.Incident
      : execution.alertId
        ? UnifiedApprovalSubjectType.Alert
        : execution.scheduledMaintenanceId
          ? UnifiedApprovalSubjectType.ScheduledMaintenance
          : UnifiedApprovalSubjectType.Runbook;
    const subjectId: string | undefined =
      execution.incidentId?.toString() ||
      execution.alertId?.toString() ||
      execution.scheduledMaintenanceId?.toString() ||
      execution.runbookId?.toString();

    const hasPermission: boolean =
      RunbookStepApprovalAdapter.canAdvance(context);

    const draftItem: UnifiedApprovalItem = {
      id: buildUnifiedApprovalId(
        UnifiedApprovalEngine.RunbookStep,
        sourceRecordId,
      ),
      engine: UnifiedApprovalEngine.RunbookStep,
      sourceRecordId,
      projectId,
      title: `${runbookName}: ${stepTitle}`,
      summary:
        truncateText(stepExecution.step.description, PREVIEW_MAX_LENGTH) ||
        waitDescription,
      riskLevel: RunbookStepApprovalAdapter.inferStepRiskLevel(
        stepExecution,
        wait,
      ),
      status: UnifiedApprovalStatus.Pending,
      requiredApprovals: 1,
      receivedApprovals: 0,
      approverUserIds: [],
      requestedByUserId: execution.triggeredByUserId?.toString(),
      planFingerprint: fingerprint,
      createdAt: toIsoString(stepExecution.startedAt || execution.createdAt),
      subjectType,
      subjectId,
      subjectName: runbookName,
      actionPreview: truncateText(waitDescription, PREVIEW_MAX_LENGTH),
      deepLinkPath: `/dashboard/${projectId}/runbooks/executions/${executionId}`,
      canCurrentUserApprove: false,
      enforceSeparationOfDuties: false,
      requiresPlanFingerprint: false,
      requiresDismissReason: false,
      metadata: {
        executionId,
        stepId,
        stepType: stepExecution.step.type,
        waitKind: wait,
        ...(execution.runbookId
          ? { runbookId: execution.runbookId.toString() }
          : {}),
      },
    };

    const eligibility: UnifiedApprovalEligibilityResult =
      evaluateApprovalEligibility({
        item: draftItem,
        actorUserId: context.userId,
        action: UnifiedApprovalDecisionAction.Approve,
        hasPermission,
        missingPermissionReason:
          "You do not have permission to advance runbook executions in this project.",
        now: context.now,
      });

    draftItem.canCurrentUserApprove = eligibility.eligible;
    draftItem.cannotApproveReason = eligibility.reason;

    return draftItem;
  }

  public async listPending(
    context: UnifiedApprovalContext,
    limit: number,
  ): Promise<Array<UnifiedApprovalItem>> {
    if (!RunbookStepApprovalAdapter.canRead(context)) {
      return [];
    }

    const executions: Array<RunbookExecution> =
      await RunbookExecutionService.findBy({
        query: {
          projectId: context.projectId,
          status: RunbookExecutionStatus.WaitingForManualStep,
        },
        select: RunbookStepApprovalAdapter.EXECUTION_SELECT,
        sort: { createdAt: SortOrder.Descending },
        limit,
        skip: 0,
        props: context.props,
      });

    const items: Array<UnifiedApprovalItem> = [];

    for (const execution of executions) {
      const stepExecutions: Array<RunbookStepExecutionState> =
        (execution.stepExecutions as unknown as Array<RunbookStepExecutionState>) ||
        [];

      for (const stepExecution of stepExecutions) {
        const wait: RunbookStepWait | undefined =
          getRunbookStepWait(stepExecution);

        if (!wait) {
          continue;
        }

        items.push(
          RunbookStepApprovalAdapter.normalizeStep({
            execution,
            stepExecution,
            wait,
            context,
          }),
        );
      }
    }

    return items;
  }

  public async getBySourceRecordId(
    context: UnifiedApprovalContext,
    sourceRecordId: string,
  ): Promise<UnifiedApprovalItem | null> {
    if (!RunbookStepApprovalAdapter.canRead(context)) {
      return null;
    }

    const parsed: { executionId: ObjectID; stepId: string } | null =
      parseRunbookStepSourceRecordId(sourceRecordId);

    if (!parsed) {
      return null;
    }

    const execution: RunbookExecution | null =
      await RunbookExecutionService.findOneBy({
        query: {
          _id: parsed.executionId.toString(),
          projectId: context.projectId,
        },
        select: RunbookStepApprovalAdapter.EXECUTION_SELECT,
        props: context.props,
      });

    if (
      !execution ||
      execution.status !== RunbookExecutionStatus.WaitingForManualStep
    ) {
      return null;
    }

    const stepExecutions: Array<RunbookStepExecutionState> =
      (execution.stepExecutions as unknown as Array<RunbookStepExecutionState>) ||
      [];
    const stepExecution: RunbookStepExecutionState | undefined =
      stepExecutions.find((candidate: RunbookStepExecutionState): boolean => {
        return candidate.step?.id === parsed.stepId;
      });
    const wait: RunbookStepWait | undefined = getRunbookStepWait(stepExecution);

    if (!stepExecution || !wait) {
      return null;
    }

    return RunbookStepApprovalAdapter.normalizeStep({
      execution,
      stepExecution,
      wait,
      context,
    });
  }

  public async decide(
    context: UnifiedApprovalContext,
    sourceRecordId: string,
    request: UnifiedApprovalDecisionRequest,
  ): Promise<UnifiedApprovalDecisionResult> {
    await ServerProducts.assertProductIsOn(ProductKey.Runbooks);

    const parsed: { executionId: ObjectID; stepId: string } | null =
      parseRunbookStepSourceRecordId(sourceRecordId);

    if (!parsed) {
      throw new BadDataException(
        'Runbook step approval sourceRecordId must have the format "<executionId>:<stepId>".',
      );
    }

    assertCanAdvanceRunbookExecutions(context.props, context.projectId);

    const execution: RunbookExecution | null =
      await RunbookExecutionService.findOneById({
        id: parsed.executionId,
        select: RunbookStepApprovalAdapter.EXECUTION_SELECT,
        props: { isRoot: true },
      });

    if (!execution) {
      throw new NotFoundException(
        "OneUptime could not find this runbook run. It may have been deleted.",
      );
    }

    CommonAPI.assertResourceBelongsToProject({
      resourceProjectId: execution.projectId,
      projectId: context.projectId,
    });

    await RunbookPrivateRecordAccess.assertMayAdvance({
      props: context.props,
      execution,
    });

    if (execution.runbookId) {
      await RunbookRunAccess.assertMayAdvance({
        databaseProps: context.props,
        projectId: context.projectId,
        runbookId: execution.runbookId,
      });
    }

    const stepExecutions: Array<RunbookStepExecutionState> =
      (execution.stepExecutions as unknown as Array<RunbookStepExecutionState>) ||
      [];
    const stepExec: RunbookStepExecutionState | undefined = stepExecutions.find(
      (candidate: RunbookStepExecutionState): boolean => {
        return candidate.step?.id === parsed.stepId;
      },
    );

    if (!stepExec) {
      throw new NotFoundException(
        "OneUptime could not find this step in its runbook run. Refresh the run to see the steps waiting for approval.",
      );
    }

    const version: number | undefined =
      typeof execution.version === "number" ? execution.version : undefined;

    if (request.planFingerprint !== undefined) {
      const expectedFingerprint: string =
        RunbookStepApprovalAdapter.computeStepFingerprint({
          executionId: parsed.executionId.toString(),
          stepExecution: stepExec,
          version,
        });

      if (request.planFingerprint.trim() !== expectedFingerprint) {
        throw new BadDataException(
          "This runbook step changed since it was shown to you, so nothing was updated. Refresh and review the latest version.",
        );
      }
    }

    const stepAction: RunbookStepAction =
      request.action === UnifiedApprovalDecisionAction.Approve
        ? RunbookStepAction.Complete
        : RunbookStepAction.Skip;

    const decision: RunbookStepActionDecision = decideRunbookStepAction({
      action: stepAction,
      executionStatus: execution.status,
      stepExecutions,
      stepId: parsed.stepId,
    });

    if (!decision.allowed) {
      throw new BadDataException(decision.reason);
    }

    const stepExecutionsBefore: JSONArray = JSON.parse(
      JSON.stringify(stepExecutions),
    ) as JSONArray;

    const now: Date = OneUptimeDate.getCurrentDate();

    applyRunbookStepAction({
      stepExecution: stepExec,
      action: stepAction,
      at: now,
      userId: context.userId.toString(),
      notes: cleanReason(request.reason),
    });

    const written: boolean =
      await RunbookExecutionService.compareAndSetColumnsByIdWithoutHooks({
        id: parsed.executionId,
        data: {
          stepExecutions: stepExecutions as unknown as JSONArray,
          ...(decision.resumesExecution
            ? { status: RunbookExecutionStatus.Scheduled }
            : {}),
          ...(version !== undefined ? { version: version + 1 } : {}),
        } as unknown as PartialEntity<RunbookExecution>,
        expectedData: {
          status: RunbookExecutionStatus.WaitingForManualStep,
          ...(version !== undefined ? { version } : {}),
        } as unknown as PartialEntity<RunbookExecution>,
      });

    if (!written) {
      throw new BadDataException(
        "This execution changed while your request was being handled, so nothing was updated. Someone may have just acted on it — refresh and try again.",
      );
    }

    const recordAudit: () => Promise<void> = async (): Promise<void> => {
      const before: RunbookExecution = new RunbookExecution(parsed.executionId);

      if (execution.projectId) {
        before.projectId = execution.projectId;
      }

      if (execution.runbookId) {
        before.runbookId = execution.runbookId;
      }

      if (execution.runbookNameSnapshot) {
        before.runbookNameSnapshot = execution.runbookNameSnapshot;
      }

      if (execution.status) {
        before.status = execution.status;
      }

      before.stepExecutions = stepExecutionsBefore;

      await AuditLogService.recordUpdate({
        model: new RunbookExecution(),
        before,
        updatedFields: {
          stepExecutions: stepExecutions as unknown as JSONArray,
        },
        itemId: parsed.executionId,
        props: context.props,
      });
    };

    if (decision.resumesExecution) {
      try {
        await RunbookStarter.enqueueExecution(parsed.executionId);
      } catch (err) {
        let isPauseRestored: boolean = false;

        try {
          isPauseRestored =
            await RunbookExecutionService.compareAndSetColumnsByIdWithoutHooks({
              id: parsed.executionId,
              data: {
                stepExecutions: stepExecutionsBefore,
                status: RunbookExecutionStatus.WaitingForManualStep,
                ...(version !== undefined ? { version: version + 2 } : {}),
              } as unknown as PartialEntity<RunbookExecution>,
              expectedData: {
                status: RunbookExecutionStatus.Scheduled,
                ...(version !== undefined ? { version: version + 1 } : {}),
              } as unknown as PartialEntity<RunbookExecution>,
            });
        } catch (rollbackError) {
          logger.error(
            `UnifiedApprovalService: runbook execution ${parsed.executionId.toString()} could not be queued to resume, and its pause could not be restored: ${rollbackError}`,
          );
        }

        if (!isPauseRestored) {
          await recordAudit();
        }

        throw err;
      }
    }

    await recordAudit();

    const isApprove: boolean =
      request.action === UnifiedApprovalDecisionAction.Approve;

    return {
      id: buildUnifiedApprovalId(this.engine, sourceRecordId),
      engine: this.engine,
      sourceRecordId,
      action: request.action,
      status: isApprove
        ? UnifiedApprovalStatus.Approved
        : UnifiedApprovalStatus.Dismissed,
      receivedApprovals: isApprove ? 1 : 0,
      requiredApprovals: 1,
      isAwaitingMoreApprovals: false,
      decidedByUserId: context.userId.toString(),
      decidedAt: now.toISOString(),
      message: isApprove
        ? "Runbook step approved and execution resumed."
        : "Runbook step skipped.",
      engineResult: {
        executionId: parsed.executionId.toString(),
        stepId: parsed.stepId,
        resumesExecution: decision.resumesExecution,
      },
    };
  }
}

/*
 * ============================================================================
 * Adapter 3: Security Playbook
 * ============================================================================
 */

export class SecurityPlaybookApprovalAdapter
  implements UnifiedApprovalEngineAdapter
{
  public readonly engine: UnifiedApprovalEngine =
    UnifiedApprovalEngine.SecurityPlaybook;

  private static canRead(context: UnifiedApprovalContext): boolean {
    if (context.props.isRoot || context.props.isMasterAdmin) {
      return true;
    }

    return CallerPermission.holdsAnyOf(
      context.props,
      new SecurityPlaybookRun().getReadPermissions(),
      { projectId: context.projectId },
    );
  }

  private static canDecide(context: UnifiedApprovalContext): boolean {
    if (context.props.isRoot || context.props.isMasterAdmin) {
      return true;
    }

    return CallerPermission.holdsAnyOf(
      context.props,
      new SecurityPlaybookRun().getUpdatePermissions(),
      { projectId: context.projectId },
    );
  }

  private static normalizeRun(data: {
    run: SecurityPlaybookRun;
    context: UnifiedApprovalContext;
  }): UnifiedApprovalItem | null {
    const { run, context } = data;
    const found: ReturnType<typeof SecurityPlaybookApprovalReader.getStep> =
      SecurityPlaybookApprovalReader.getStep({ run });

    if (!found) {
      return null;
    }

    const { step, result, stepIndex } = found;
    const runId: string = (run.id || run._id || "").toString();
    const projectId: string = (run.projectId || context.projectId).toString();
    const targetsDigest: string =
      SecurityPlaybookApprovalReader.getTargetsDigest({
        step,
        targets: result.targets,
      });
    const definition: SecurityPlaybookActionDefinition | undefined =
      getSecurityPlaybookAction(step.action);
    const stepTitle: string = getStepTitle(step);
    const proposedTargets: Array<string> = (result.targets || [])
      .filter((target: SecurityPlaybookTarget): boolean => {
        return target.state === SecurityPlaybookTargetState.Proposed;
      })
      .map((target: SecurityPlaybookTarget): string => {
        return target.value;
      });

    const isHighImpactContainment: boolean =
      actsOnSecurityEntities(definition) || actsThroughBlocklist(step.action);
    const riskLevel: UnifiedApprovalRiskLevel = isHighImpactContainment
      ? UnifiedApprovalRiskLevel.Critical
      : UnifiedApprovalRiskLevel.High;

    const triggeredByUserId: string | undefined =
      run.triggeredByUserId?.toString();
    const hasPermission: boolean =
      SecurityPlaybookApprovalAdapter.canDecide(context);

    const draftItem: UnifiedApprovalItem = {
      id: buildUnifiedApprovalId(UnifiedApprovalEngine.SecurityPlaybook, runId),
      engine: UnifiedApprovalEngine.SecurityPlaybook,
      sourceRecordId: runId,
      projectId,
      title: `${run.playbookName || "Security Playbook"}: ${stepTitle}`,
      summary:
        proposedTargets.length > 0
          ? truncateText(
              `${stepTitle} on ${proposedTargets.join(", ")}`,
              PREVIEW_MAX_LENGTH,
            )
          : `Step ${stepIndex + 1} (${stepTitle}) is waiting for approval.`,
      riskLevel,
      status: UnifiedApprovalStatus.Pending,
      requiredApprovals: 1,
      receivedApprovals: 0,
      approverUserIds: [],
      requestedByUserId: triggeredByUserId,
      planFingerprint: targetsDigest,
      createdAt: toIsoString(run.startedAt || run.createdAt),
      subjectType: UnifiedApprovalSubjectType.SecurityCase,
      subjectId: run.securityCaseId?.toString(),
      subjectName: run.playbookName || undefined,
      actionPreview:
        proposedTargets.length > 0
          ? truncateText(
              `Targets: ${proposedTargets.join(", ")}`,
              PREVIEW_MAX_LENGTH,
            )
          : stepTitle,
      deepLinkPath: run.securityCaseId
        ? `/dashboard/${projectId}/security/cases/${run.securityCaseId.toString()}/playbook-runs`
        : undefined,
      canCurrentUserApprove: false,
      enforceSeparationOfDuties: Boolean(triggeredByUserId),
      separationOfDutiesAppliesToDismiss: false,
      requiresPlanFingerprint: false,
      requiresDismissReason: false,
      metadata: {
        stepIndex,
        stepId: step.id,
        action: step.action,
        targetsDigest,
        ...(run.securityCaseId
          ? { securityCaseId: run.securityCaseId.toString() }
          : {}),
      },
    };

    const eligibility: UnifiedApprovalEligibilityResult =
      evaluateApprovalEligibility({
        item: draftItem,
        actorUserId: context.userId,
        action: UnifiedApprovalDecisionAction.Approve,
        hasPermission,
        missingPermissionReason:
          "Approving or rejecting a playbook step takes a role that can run playbooks.",
        now: context.now,
      });

    draftItem.canCurrentUserApprove = eligibility.eligible;
    draftItem.cannotApproveReason = eligibility.reason;

    return draftItem;
  }

  public async listPending(
    context: UnifiedApprovalContext,
    limit: number,
  ): Promise<Array<UnifiedApprovalItem>> {
    if (!SecurityPlaybookApprovalAdapter.canRead(context)) {
      return [];
    }

    const runs: Array<SecurityPlaybookRun> =
      await SecurityPlaybookRunService.findBy({
        query: {
          projectId: context.projectId,
          status: SecurityPlaybookRunStatus.WaitingForApproval,
        },
        select: {
          ...SecurityPlaybookApprovalReader.RUN_SELECT,
          startedAt: true,
          createdAt: true,
        },
        sort: { createdAt: SortOrder.Descending },
        limit,
        skip: 0,
        props: context.props,
      });

    const items: Array<UnifiedApprovalItem> = [];

    for (const run of runs) {
      const normalized: UnifiedApprovalItem | null =
        SecurityPlaybookApprovalAdapter.normalizeRun({ run, context });

      if (normalized) {
        items.push(normalized);
      }
    }

    return items;
  }

  public async getBySourceRecordId(
    context: UnifiedApprovalContext,
    sourceRecordId: string,
  ): Promise<UnifiedApprovalItem | null> {
    if (
      !ObjectID.isValidUUID(sourceRecordId) ||
      !SecurityPlaybookApprovalAdapter.canRead(context)
    ) {
      return null;
    }

    const run: SecurityPlaybookRun | null =
      await SecurityPlaybookRunService.findOneBy({
        query: {
          _id: sourceRecordId,
          projectId: context.projectId,
        },
        select: {
          ...SecurityPlaybookApprovalReader.RUN_SELECT,
          startedAt: true,
          createdAt: true,
        },
        props: context.props,
      });

    if (!run || run.status !== SecurityPlaybookRunStatus.WaitingForApproval) {
      return null;
    }

    return SecurityPlaybookApprovalAdapter.normalizeRun({ run, context });
  }

  public async decide(
    context: UnifiedApprovalContext,
    sourceRecordId: string,
    request: UnifiedApprovalDecisionRequest,
  ): Promise<UnifiedApprovalDecisionResult> {
    await ServerProducts.assertProductIsOn(ProductKey.SecurityEvents);

    if (!ObjectID.isValidUUID(sourceRecordId)) {
      throw new BadDataException(
        "A valid security playbook run ID is required.",
      );
    }

    CommonAPI.assertPermittedInProject({
      databaseProps: context.props,
      allowedPermissions: new SecurityPlaybookRun().getUpdatePermissions(),
      errorMessage:
        "Approving or rejecting a playbook step takes a role that can run playbooks.",
    });

    const runId: ObjectID = new ObjectID(sourceRecordId);
    let expected: { stepId: string; targetsDigest: string } | undefined;

    if (request.planFingerprint !== undefined) {
      const run: SecurityPlaybookRun | null =
        await SecurityPlaybookApprovalReader.readRun({
          projectId: context.projectId,
          runId,
        });
      const stepInfo: ReturnType<
        typeof SecurityPlaybookApprovalReader.getStep
      > = run ? SecurityPlaybookApprovalReader.getStep({ run }) : null;

      if (stepInfo) {
        expected = {
          stepId: stepInfo.step.id,
          targetsDigest: request.planFingerprint.trim(),
        };
      }
    }

    const decision: SecurityPlaybookApprovalDecision =
      request.action === UnifiedApprovalDecisionAction.Approve
        ? SecurityPlaybookApprovalDecision.Approved
        : SecurityPlaybookApprovalDecision.Rejected;

    await SecurityPlaybookRunDecision.decide({
      projectId: context.projectId,
      runId,
      decision,
      props: context.props,
      comment: cleanReason(request.reason),
      targets: request.targets,
      from: request.from,
      expected,
    });

    const isApprove: boolean =
      request.action === UnifiedApprovalDecisionAction.Approve;

    return {
      id: buildUnifiedApprovalId(this.engine, sourceRecordId),
      engine: this.engine,
      sourceRecordId,
      action: request.action,
      status: isApprove
        ? UnifiedApprovalStatus.Approved
        : UnifiedApprovalStatus.Dismissed,
      receivedApprovals: isApprove ? 1 : 0,
      requiredApprovals: 1,
      isAwaitingMoreApprovals: false,
      decidedByUserId: context.userId.toString(),
      decidedAt: OneUptimeDate.getCurrentDate().toISOString(),
      message: isApprove
        ? "Security playbook step approved and queued to execute."
        : "Security playbook step rejected and run cancelled.",
      engineResult: {
        runId: runId.toString(),
        decision,
      },
    };
  }
}

/*
 * ============================================================================
 * Adapter 4: Public Note
 * ============================================================================
 */

interface PublicNoteRow extends PublicNoteApprovalColumns {
  _id?: string | undefined;
  id?: ObjectID | null | undefined;
  projectId?: ObjectID | undefined;
  note?: string | undefined;
  pendingNote?: string | null | undefined;
  createdByUserId?: ObjectID | undefined;
  createdAt?: Date | undefined;
  incidentId?: ObjectID | undefined;
  incidentEpisodeId?: ObjectID | undefined;
  scheduledMaintenanceId?: ObjectID | undefined;
}

export class PublicNoteApprovalAdapter implements UnifiedApprovalEngineAdapter {
  public readonly engine: UnifiedApprovalEngine =
    UnifiedApprovalEngine.PublicNote;

  private static getHosts(): Array<PublicNoteApprovalHost<BaseModel>> {
    return [
      IncidentPublicNoteService.getApprovalHost() as unknown as PublicNoteApprovalHost<BaseModel>,
      IncidentEpisodePublicNoteService.getApprovalHost() as unknown as PublicNoteApprovalHost<BaseModel>,
      ScheduledMaintenancePublicNoteService.getApprovalHost() as unknown as PublicNoteApprovalHost<BaseModel>,
    ];
  }

  private static getHostForKind(
    kind: PublicNoteKind,
  ): PublicNoteApprovalHost<BaseModel> {
    switch (kind) {
      case PublicNoteKind.Incident:
        return IncidentPublicNoteService.getApprovalHost() as unknown as PublicNoteApprovalHost<BaseModel>;
      case PublicNoteKind.IncidentEpisode:
        return IncidentEpisodePublicNoteService.getApprovalHost() as unknown as PublicNoteApprovalHost<BaseModel>;
      case PublicNoteKind.ScheduledMaintenance:
        return ScheduledMaintenancePublicNoteService.getApprovalHost() as unknown as PublicNoteApprovalHost<BaseModel>;
    }
  }

  private static canReadHost(
    context: UnifiedApprovalContext,
    host: PublicNoteApprovalHost<BaseModel>,
  ): boolean {
    if (context.props.isRoot || context.props.isMasterAdmin) {
      return true;
    }

    return CallerPermission.holdsAnyOf(
      context.props,
      new host.modelType().getReadPermissions(),
      { projectId: context.projectId },
    );
  }

  private static computeNoteFingerprint(data: {
    kind: PublicNoteKind;
    noteId: string;
    round: PublicNoteApprovalRound | null;
    position: PublicNoteApprovalPosition;
    noteText: string;
  }): string {
    return computeApprovalFingerprint({
      engine: UnifiedApprovalEngine.PublicNote,
      kind: data.kind,
      noteId: data.noteId.toLowerCase(),
      submittedAt: data.round?.submittedAt || "",
      stepId: data.position.step?.id || "",
      isFinal: data.position.isFinal,
      textDigest: WorkspacePublicNoteApproval.getTextDigest(data.noteText),
    });
  }

  private static getParentId(
    row: PublicNoteRow,
    host: PublicNoteApprovalHost<BaseModel>,
  ): string | undefined {
    const raw: unknown = (row as unknown as Record<string, unknown>)[
      host.parentIdColumn
    ];

    return raw ? raw.toString() : undefined;
  }

  private static getSubjectType(
    kind: PublicNoteKind,
  ): UnifiedApprovalSubjectType {
    switch (kind) {
      case PublicNoteKind.Incident:
        return UnifiedApprovalSubjectType.Incident;
      case PublicNoteKind.IncidentEpisode:
        return UnifiedApprovalSubjectType.IncidentEpisode;
      case PublicNoteKind.ScheduledMaintenance:
        return UnifiedApprovalSubjectType.ScheduledMaintenance;
    }
  }

  private static getDeepLinkPath(data: {
    projectId: string;
    kind: PublicNoteKind;
    parentId?: string | undefined;
  }): string | undefined {
    if (!data.parentId) {
      return undefined;
    }

    switch (data.kind) {
      case PublicNoteKind.Incident:
        return `/dashboard/${data.projectId}/incidents/${data.parentId}/public-notes`;
      case PublicNoteKind.IncidentEpisode:
        return `/dashboard/${data.projectId}/incidents/episodes/${data.parentId}/public-notes`;
      case PublicNoteKind.ScheduledMaintenance:
        return `/dashboard/${data.projectId}/scheduled-maintenance-events/${data.parentId}/public-notes`;
    }
  }

  private static normalizeNote(data: {
    host: PublicNoteApprovalHost<BaseModel>;
    row: PublicNoteRow;
    steps: ReadonlyArray<PublicNoteApprovalStepRule>;
    userTeamIds: ReadonlyArray<string>;
    context: UnifiedApprovalContext;
  }): UnifiedApprovalItem | null {
    const { host, row, steps, userTeamIds, context } = data;
    const state: PublicNoteApprovalState = PublicNoteApproval.getState(row);

    if (!PublicNoteApproval.isWaiting(state)) {
      return null;
    }

    const noteId: string = (row.id || row._id || "").toString();

    if (!noteId) {
      return null;
    }

    const projectId: string = (row.projectId || context.projectId).toString();
    const sourceRecordId: string = `${host.kind}:${noteId}`;
    const round: PublicNoteApprovalRound | null = PublicNoteApproval.readRound(
      row.approval,
    );
    const position: PublicNoteApprovalPosition = PublicNoteApproval.getPosition(
      round,
      steps,
    );
    const isEdit: boolean =
      state === PublicNoteApprovalState.EditWaitingForApproval;
    const noteText: string = isEdit ? row.pendingNote || "" : row.note || "";
    const approverUserIds: Array<string> = (round?.approvals || []).map(
      (given: PublicNoteApprovalGiven): string => {
        return given.userId;
      },
    );
    const requiredApprovals: number = Math.max(position.count, 1);
    const receivedApprovals: number = approverUserIds.length;
    const status: UnifiedApprovalStatus =
      receivedApprovals > 0 && requiredApprovals > receivedApprovals
        ? UnifiedApprovalStatus.AwaitingSecondApproval
        : UnifiedApprovalStatus.Pending;

    const fingerprint: string =
      PublicNoteApprovalAdapter.computeNoteFingerprint({
        kind: host.kind,
        noteId,
        round,
        position,
        noteText,
      });

    const refusal: string | null = PublicNoteApproval.getDecisionRefusal({
      state,
      round,
      steps,
      userId: context.userId.toString(),
      userTeamIds,
      decision: PublicNoteApprovalDecision.Approve,
    });

    const parentId: string | undefined = PublicNoteApprovalAdapter.getParentId(
      row,
      host,
    );
    const kindLabel: string =
      host.kind === PublicNoteKind.ScheduledMaintenance
        ? "Scheduled Maintenance"
        : host.kind === PublicNoteKind.IncidentEpisode
          ? "Incident Episode"
          : "Incident";
    const stepSuffix: string =
      position.count > 1
        ? ` (Step ${position.number} of ${position.count}${position.step?.name ? `: ${position.step.name}` : ""})`
        : "";

    const draftItem: UnifiedApprovalItem = {
      id: buildUnifiedApprovalId(
        UnifiedApprovalEngine.PublicNote,
        sourceRecordId,
      ),
      engine: UnifiedApprovalEngine.PublicNote,
      sourceRecordId,
      projectId,
      title: `${isEdit ? "Edit to " : ""}${kindLabel} public note${stepSuffix}`,
      summary:
        truncateText(noteText, PREVIEW_MAX_LENGTH) ||
        "Public note waiting for approval before publishing to Status Page.",
      riskLevel: position.isFinal
        ? UnifiedApprovalRiskLevel.High
        : UnifiedApprovalRiskLevel.Medium,
      status,
      requiredApprovals,
      receivedApprovals,
      approverUserIds,
      requestedByUserId:
        round?.submittedByUserId || row.createdByUserId?.toString(),
      planFingerprint: fingerprint,
      createdAt: toIsoString(round?.submittedAt || row.createdAt),
      subjectType: PublicNoteApprovalAdapter.getSubjectType(host.kind),
      subjectId: parentId,
      actionPreview: truncateText(noteText, PREVIEW_MAX_LENGTH),
      deepLinkPath: PublicNoteApprovalAdapter.getDeepLinkPath({
        projectId,
        kind: host.kind,
        parentId,
      }),
      canCurrentUserApprove: refusal === null,
      cannotApproveReason: refusal || undefined,
      enforceSeparationOfDuties: true,
      separationOfDutiesAppliesToDismiss: true,
      requiresPlanFingerprint: false,
      requiresDismissReason: true,
      metadata: {
        publicNoteKind: host.kind,
        noteId,
        isEdit,
        isFinalStep: position.isFinal,
        stepNumber: position.number,
        stepCount: position.count,
        ...(position.step?.id ? { stepId: position.step.id } : {}),
        ...(position.step?.name ? { stepName: position.step.name } : {}),
      },
    };

    return draftItem;
  }

  public async listPending(
    context: UnifiedApprovalContext,
    limit: number,
  ): Promise<Array<UnifiedApprovalItem>> {
    const hosts: Array<PublicNoteApprovalHost<BaseModel>> =
      PublicNoteApprovalAdapter.getHosts();
    const readableHosts: Array<PublicNoteApprovalHost<BaseModel>> =
      hosts.filter((host: PublicNoteApprovalHost<BaseModel>): boolean => {
        return PublicNoteApprovalAdapter.canReadHost(context, host);
      });

    if (readableHosts.length === 0) {
      return [];
    }

    const userTeamIds: Array<string> =
      await PublicNoteApprovalPolicy.getUserTeamIds({
        projectId: context.projectId,
        userId: context.userId,
      });

    const stepsByEventType: Map<
      PublicNoteApprovalEventType,
      Array<PublicNoteApprovalStepRule>
    > = new Map();

    const items: Array<UnifiedApprovalItem> = [];

    for (const host of readableHosts) {
      let steps: Array<PublicNoteApprovalStepRule> | undefined =
        stepsByEventType.get(host.eventType);

      if (!steps) {
        steps = await PublicNoteApprovalPolicy.getSteps({
          projectId: context.projectId,
          eventType: host.eventType,
        });
        stepsByEventType.set(host.eventType, steps);
      }

      const select: Record<string, boolean> = {
        _id: true,
        projectId: true,
        note: true,
        pendingNote: true,
        isPublished: true,
        approvalStatus: true,
        approval: true,
        createdByUserId: true,
        createdAt: true,
        [host.parentIdColumn]: true,
      };

      const rows: Array<BaseModel> = await host.service.findBy({
        query: {
          projectId: context.projectId,
          approvalStatus: PublicNoteApprovalStatus.WaitingForApproval,
        } as Query<BaseModel>,
        select: select as Select<BaseModel>,
        sort: { createdAt: SortOrder.Descending } as Record<string, SortOrder>,
        limit,
        skip: 0,
        props: context.props,
      });

      for (const row of rows) {
        const normalized: UnifiedApprovalItem | null =
          PublicNoteApprovalAdapter.normalizeNote({
            host,
            row: row as unknown as PublicNoteRow,
            steps,
            userTeamIds,
            context,
          });

        if (normalized) {
          items.push(normalized);
        }
      }
    }

    return items;
  }

  public async getBySourceRecordId(
    context: UnifiedApprovalContext,
    sourceRecordId: string,
  ): Promise<UnifiedApprovalItem | null> {
    const parsed: { kind: PublicNoteKind; noteId: ObjectID } | null =
      parsePublicNoteSourceRecordId(sourceRecordId);

    if (!parsed) {
      return null;
    }

    const host: PublicNoteApprovalHost<BaseModel> =
      PublicNoteApprovalAdapter.getHostForKind(parsed.kind);

    if (!PublicNoteApprovalAdapter.canReadHost(context, host)) {
      return null;
    }

    const select: Record<string, boolean> = {
      _id: true,
      projectId: true,
      note: true,
      pendingNote: true,
      isPublished: true,
      approvalStatus: true,
      approval: true,
      createdByUserId: true,
      createdAt: true,
      [host.parentIdColumn]: true,
    };

    const row: BaseModel | null = await host.service.findOneBy({
      query: {
        _id: parsed.noteId.toString(),
        projectId: context.projectId,
      } as Query<BaseModel>,
      select: select as Select<BaseModel>,
      props: context.props,
    });

    if (!row) {
      return null;
    }

    const [steps, userTeamIds]: [
      Array<PublicNoteApprovalStepRule>,
      Array<string>,
    ] = await Promise.all([
      PublicNoteApprovalPolicy.getSteps({
        projectId: context.projectId,
        eventType: host.eventType,
      }),
      PublicNoteApprovalPolicy.getUserTeamIds({
        projectId: context.projectId,
        userId: context.userId,
      }),
    ]);

    return PublicNoteApprovalAdapter.normalizeNote({
      host,
      row: row as unknown as PublicNoteRow,
      steps,
      userTeamIds,
      context,
    });
  }

  public async decide(
    context: UnifiedApprovalContext,
    sourceRecordId: string,
    request: UnifiedApprovalDecisionRequest,
    currentItem?: UnifiedApprovalItem | undefined,
  ): Promise<UnifiedApprovalDecisionResult> {
    const parsed: { kind: PublicNoteKind; noteId: ObjectID } | null =
      parsePublicNoteSourceRecordId(sourceRecordId);

    if (!parsed) {
      throw new BadDataException(
        'Public note approval sourceRecordId must have the format "<PublicNoteKind>:<noteId>".',
      );
    }

    const product: ProductKey =
      parsed.kind === PublicNoteKind.ScheduledMaintenance
        ? ProductKey.ScheduledMaintenance
        : ProductKey.Incidents;

    await ServerProducts.assertProductIsOn(product);

    const host: PublicNoteApprovalHost<BaseModel> =
      PublicNoteApprovalAdapter.getHostForKind(parsed.kind);

    const decision: PublicNoteApprovalDecision =
      request.action === UnifiedApprovalDecisionAction.Approve
        ? PublicNoteApprovalDecision.Approve
        : PublicNoteApprovalDecision.Reject;

    const outcome: PublicNoteApprovalOutcome =
      await PublicNoteApprovalEngine.decide({
        host,
        noteId: parsed.noteId,
        decision,
        props: context.props,
        text: cleanReason(request.reason) || "",
      });

    const isApprove: boolean =
      request.action === UnifiedApprovalDecisionAction.Approve;
    const isStillWaiting: boolean =
      isApprove && PublicNoteApproval.isWaiting(outcome.state);
    const priorReceived: number = currentItem?.receivedApprovals || 0;
    const expectedRequired: number = currentItem?.requiredApprovals || 1;
    const requiredApprovals: number = isStillWaiting
      ? Math.max(expectedRequired, priorReceived + 2)
      : expectedRequired;
    const receivedApprovals: number = isApprove
      ? isStillWaiting
        ? priorReceived + 1
        : Math.max(priorReceived + 1, requiredApprovals)
      : priorReceived;

    return {
      id: buildUnifiedApprovalId(this.engine, sourceRecordId),
      engine: this.engine,
      sourceRecordId,
      action: request.action,
      status: !isApprove
        ? UnifiedApprovalStatus.Dismissed
        : isStillWaiting
          ? UnifiedApprovalStatus.AwaitingSecondApproval
          : UnifiedApprovalStatus.Approved,
      receivedApprovals,
      requiredApprovals,
      isAwaitingMoreApprovals: isStillWaiting,
      decidedByUserId: context.userId.toString(),
      decidedAt: OneUptimeDate.getCurrentDate().toISOString(),
      message: !isApprove
        ? "Public note rejected."
        : isStillWaiting
          ? "Public note step approved. Waiting for the next approval step."
          : "Public note approved and published.",
      engineResult: outcome as unknown as JSONObject,
    };
  }
}

/*
 * ============================================================================
 * Adapter 5: Ask AI
 * ============================================================================
 */

export class AskAiApprovalAdapter implements UnifiedApprovalEngineAdapter {
  public readonly engine: UnifiedApprovalEngine = UnifiedApprovalEngine.AskAi;

  private static readonly MESSAGE_SELECT: Select<AIConversationMessage> = {
    _id: true,
    projectId: true,
    conversationId: true,
    userId: true,
    status: true,
    aiRunId: true,
    toolActions: true,
    createdAt: true,
  };

  private static canRead(context: UnifiedApprovalContext): boolean {
    if (context.props.isRoot || context.props.isMasterAdmin) {
      return true;
    }

    return CallerPermission.holdsAnyOf(
      context.props,
      new AIConversationMessage().getReadPermissions(),
      { projectId: context.projectId },
    );
  }

  private static getPendingActions(
    message: Pick<AIConversationMessage, "toolActions">,
  ): Array<AIChatToolAction> {
    return (message.toolActions || []).filter(
      (action: AIChatToolAction): boolean => {
        return (
          action.status === AIChatToolActionStatus.Pending &&
          action.requiresApproval === true
        );
      },
    );
  }

  private static computeAskAiFingerprint(data: {
    conversationId: string;
    messageId: string;
    aiRunId: string;
    pendingActions: ReadonlyArray<AIChatToolAction>;
  }): string {
    return computeApprovalFingerprint({
      engine: UnifiedApprovalEngine.AskAi,
      conversationId: data.conversationId.toLowerCase(),
      messageId: data.messageId.toLowerCase(),
      aiRunId: data.aiRunId.toLowerCase(),
      actions: data.pendingActions.map((action: AIChatToolAction) => {
        return {
          id: action.id,
          toolName: action.toolName,
          arguments: action.arguments || {},
        };
      }),
    });
  }

  private static inferRiskLevel(
    pendingActions: ReadonlyArray<AIChatToolAction>,
  ): UnifiedApprovalRiskLevel {
    const hasHighRiskTool: boolean = pendingActions.some(
      (action: AIChatToolAction): boolean => {
        const lowerName: string = (action.toolName || "").toLowerCase();

        return (
          action.toolName === CALL_MCP_TOOL_WITH_APPROVAL_TOOL_NAME ||
          lowerName.includes("delete") ||
          lowerName.includes("remove") ||
          lowerName.includes("runbook") ||
          lowerName.includes("kubectl")
        );
      },
    );

    return hasHighRiskTool
      ? UnifiedApprovalRiskLevel.High
      : UnifiedApprovalRiskLevel.Medium;
  }

  private static normalizeMessage(data: {
    message: AIConversationMessage;
    context: UnifiedApprovalContext;
  }): UnifiedApprovalItem | null {
    const { message, context } = data;

    if (
      message.status !== AIChatMessageStatus.WaitingForApproval ||
      !message.aiRunId ||
      !message.conversationId
    ) {
      return null;
    }

    const pendingActions: Array<AIChatToolAction> =
      AskAiApprovalAdapter.getPendingActions(message);

    if (pendingActions.length === 0) {
      return null;
    }

    // Ask AI conversations are personal: enforce owner privacy check explicitly.
    if (message.userId && !isSameApprovalUser(message.userId, context.userId)) {
      return null;
    }

    const messageId: string = (message.id || message._id || "").toString();
    const conversationId: string = message.conversationId.toString();
    const projectId: string = (
      message.projectId || context.projectId
    ).toString();
    const sourceRecordId: string = `${conversationId}:${messageId}`;
    const fingerprint: string = AskAiApprovalAdapter.computeAskAiFingerprint({
      conversationId,
      messageId,
      aiRunId: message.aiRunId.toString(),
      pendingActions,
    });

    const firstAction: AIChatToolAction = pendingActions[0]!;
    const title: string =
      pendingActions.length === 1
        ? truncateText(
            firstAction.title || `Approve AI action: ${firstAction.toolName}`,
            160,
          )
        : `Approve ${pendingActions.length} Ask AI actions`;

    const summary: string =
      pendingActions.length === 1
        ? truncateText(
            firstAction.description ||
              firstAction.title ||
              firstAction.toolName,
            PREVIEW_MAX_LENGTH,
          )
        : truncateText(
            pendingActions
              .map((action: AIChatToolAction): string => {
                return action.title || action.toolName;
              })
              .join("; "),
            PREVIEW_MAX_LENGTH,
          );

    const draftItem: UnifiedApprovalItem = {
      id: buildUnifiedApprovalId(UnifiedApprovalEngine.AskAi, sourceRecordId),
      engine: UnifiedApprovalEngine.AskAi,
      sourceRecordId,
      projectId,
      title,
      summary,
      riskLevel: AskAiApprovalAdapter.inferRiskLevel(pendingActions),
      status: UnifiedApprovalStatus.Pending,
      requiredApprovals: 1,
      receivedApprovals: 0,
      approverUserIds: [],
      requestedByUserId: message.userId?.toString(),
      planFingerprint: fingerprint,
      createdAt: toIsoString(message.createdAt),
      subjectType: UnifiedApprovalSubjectType.AIConversation,
      subjectId: conversationId,
      actionPreview: truncateText(
        pendingActions
          .map((action: AIChatToolAction): string => {
            return `${action.toolName}: ${action.title || ""}`.trim();
          })
          .join("\n"),
        PREVIEW_MAX_LENGTH,
      ),
      deepLinkPath: `/dashboard/${projectId}`,
      canCurrentUserApprove: true,
      enforceSeparationOfDuties: false,
      requiresPlanFingerprint: false,
      requiresDismissReason: false,
      metadata: {
        conversationId,
        assistantMessageId: messageId,
        aiRunId: message.aiRunId.toString(),
        pendingToolCount: pendingActions.length,
        toolCallIds: pendingActions.map((action: AIChatToolAction): string => {
          return action.id;
        }),
      },
    };

    const eligibility: UnifiedApprovalEligibilityResult =
      evaluateApprovalEligibility({
        item: draftItem,
        actorUserId: context.userId,
        action: UnifiedApprovalDecisionAction.Approve,
        now: context.now,
      });

    draftItem.canCurrentUserApprove = eligibility.eligible;
    draftItem.cannotApproveReason = eligibility.reason;

    return draftItem;
  }

  public async listPending(
    context: UnifiedApprovalContext,
    limit: number,
  ): Promise<Array<UnifiedApprovalItem>> {
    if (!AskAiApprovalAdapter.canRead(context)) {
      return [];
    }

    const messages: Array<AIConversationMessage> =
      await AIConversationMessageService.findBy({
        query: {
          projectId: context.projectId,
          status: AIChatMessageStatus.WaitingForApproval,
        },
        select: AskAiApprovalAdapter.MESSAGE_SELECT,
        sort: { createdAt: SortOrder.Descending },
        limit,
        skip: 0,
        props: context.props,
      });

    const items: Array<UnifiedApprovalItem> = [];

    for (const message of messages) {
      const normalized: UnifiedApprovalItem | null =
        AskAiApprovalAdapter.normalizeMessage({ message, context });

      if (normalized) {
        items.push(normalized);
      }
    }

    return items;
  }

  public async getBySourceRecordId(
    context: UnifiedApprovalContext,
    sourceRecordId: string,
  ): Promise<UnifiedApprovalItem | null> {
    if (!AskAiApprovalAdapter.canRead(context)) {
      return null;
    }

    const parsed: {
      conversationId?: ObjectID | undefined;
      assistantMessageId: ObjectID;
    } | null = parseAskAiSourceRecordId(sourceRecordId);

    if (!parsed) {
      return null;
    }

    const message: AIConversationMessage | null =
      await AIConversationMessageService.findOneBy({
        query: {
          _id: parsed.assistantMessageId.toString(),
          projectId: context.projectId,
        },
        select: AskAiApprovalAdapter.MESSAGE_SELECT,
        props: context.props,
      });

    if (!message) {
      return null;
    }

    if (
      parsed.conversationId &&
      message.conversationId?.toString() !== parsed.conversationId.toString()
    ) {
      return null;
    }

    return AskAiApprovalAdapter.normalizeMessage({ message, context });
  }

  public async decide(
    context: UnifiedApprovalContext,
    sourceRecordId: string,
    request: UnifiedApprovalDecisionRequest,
  ): Promise<UnifiedApprovalDecisionResult> {
    await ServerProducts.assertProductIsOn(ProductKey.AIChat);

    const parsed: {
      conversationId?: ObjectID | undefined;
      assistantMessageId: ObjectID;
    } | null = parseAskAiSourceRecordId(sourceRecordId);

    if (!parsed) {
      throw new BadDataException(
        'Ask AI approval sourceRecordId must be "<conversationId>:<assistantMessageId>" or "<assistantMessageId>".',
      );
    }

    const message: AIConversationMessage | null =
      await AIConversationMessageService.findOneBy({
        query: {
          _id: parsed.assistantMessageId.toString(),
          projectId: context.projectId,
        },
        select: AskAiApprovalAdapter.MESSAGE_SELECT,
        props: context.props,
      });

    if (!message || !message.conversationId) {
      throw new NotFoundException("Ask AI approval message not found.");
    }

    if (
      parsed.conversationId &&
      message.conversationId.toString() !== parsed.conversationId.toString()
    ) {
      throw new NotFoundException("Ask AI approval message not found.");
    }

    const conversation: AIConversation | null =
      await AIConversationService.findOneById({
        id: message.conversationId,
        select: { _id: true, llmProviderId: true, permissionMode: true },
        props: context.props,
      });

    if (!conversation) {
      throw new NotFoundException("Conversation not found.");
    }

    if (
      message.status !== AIChatMessageStatus.WaitingForApproval ||
      !message.aiRunId
    ) {
      throw new BadDataException("This message is not waiting for approval.");
    }

    const pendingActions: Array<AIChatToolAction> =
      AskAiApprovalAdapter.getPendingActions(message);

    if (pendingActions.length === 0) {
      throw new BadDataException(
        "There are no actions waiting for approval on this message.",
      );
    }

    const run: AIRun | null = await AIRunService.findOneById({
      id: message.aiRunId,
      select: { _id: true, status: true },
      props: { isRoot: true },
    });

    if (!run || run.status !== AIRunStatus.WaitingForApproval) {
      throw new BadDataException("This turn is no longer awaiting approval.");
    }

    const isApprove: boolean =
      request.action === UnifiedApprovalDecisionAction.Approve;

    const decisions: Array<ResumeToolDecision> =
      Array.isArray(request.toolDecisions) && request.toolDecisions.length > 0
        ? request.toolDecisions.map(
            (item: {
              toolCallId: string;
              approved: boolean;
            }): ResumeToolDecision => {
              return {
                toolCallId: item.toolCallId,
                approved: isApprove ? item.approved === true : false,
              };
            },
          )
        : pendingActions.map((action: AIChatToolAction): ResumeToolDecision => {
            return {
              toolCallId: action.id,
              approved: isApprove,
            };
          });

    const permissionMode: AIChatPermissionMode =
      AIChatPermissionModeHelper.parse(conversation.permissionMode);

    ChatAgentRunner.resumeTurn(
      {
        projectId: context.projectId,
        userId: context.userId,
        conversationId: message.conversationId,
        assistantMessageId: parsed.assistantMessageId,
        aiRunId: message.aiRunId,
        llmProviderId: conversation.llmProviderId,
        permissionMode,
        props: context.props,
        offersPageInfrastructure: true,
        offersExternalMcpServers: true,
        language: DEFAULT_READER_LANGUAGE,
      },
      decisions,
    ).catch((error: Error) => {
      logger.error(
        `UnifiedApprovalService: Ask AI turn resume failed: ${error.message}`,
      );
    });

    return {
      id: buildUnifiedApprovalId(this.engine, sourceRecordId),
      engine: this.engine,
      sourceRecordId,
      action: request.action,
      status: isApprove
        ? UnifiedApprovalStatus.Approved
        : UnifiedApprovalStatus.Dismissed,
      receivedApprovals: isApprove ? 1 : 0,
      requiredApprovals: 1,
      isAwaitingMoreApprovals: false,
      decidedByUserId: context.userId.toString(),
      decidedAt: OneUptimeDate.getCurrentDate().toISOString(),
      message: isApprove
        ? "Ask AI actions approved and turn resumed."
        : "Ask AI actions denied and turn resumed.",
      engineResult: {
        conversationId: message.conversationId.toString(),
        assistantMessageId: parsed.assistantMessageId.toString(),
        aiRunId: message.aiRunId.toString(),
      },
    };
  }
}

/*
 * ============================================================================
 * Unified Approval Inbox Orchestrator
 * ============================================================================
 */

export class UnifiedApprovalServiceClass {
  private readonly adapters: Map<
    UnifiedApprovalEngine,
    UnifiedApprovalEngineAdapter
  > = new Map();

  public constructor(
    initialAdapters?: ReadonlyArray<UnifiedApprovalEngineAdapter>,
  ) {
    const defaults: ReadonlyArray<UnifiedApprovalEngineAdapter> =
      initialAdapters || [
        new AutoRemediationApprovalAdapter(),
        new RunbookStepApprovalAdapter(),
        new SecurityPlaybookApprovalAdapter(),
        new PublicNoteApprovalAdapter(),
        new AskAiApprovalAdapter(),
        new WorkflowApprovalAdapter(),
      ];

    for (const adapter of defaults) {
      this.adapters.set(adapter.engine, adapter);
    }
  }

  public registerAdapter(adapter: UnifiedApprovalEngineAdapter): void {
    this.adapters.set(adapter.engine, adapter);
  }

  public unregisterAdapter(engine: UnifiedApprovalEngine): void {
    this.adapters.delete(engine);
  }

  public getAdapter(
    engine: UnifiedApprovalEngine,
  ): UnifiedApprovalEngineAdapter | undefined {
    return this.adapters.get(engine);
  }

  public getRegisteredEngines(): Array<UnifiedApprovalEngine> {
    return Array.from(this.adapters.keys());
  }

  /*
   * Lists pending approvals across all requested (or registered) engines.
   * Each engine executes in isolation so a transient failure in one engine
   * logs a warning, surfaces in `degradedEngines`, and never breaks the rest
   * of the approval inbox.
   */
  @CaptureSpan()
  public async listPendingApprovals(data: {
    projectId: ObjectID;
    userId: ObjectID;
    props: DatabaseCommonInteractionProps;
    options?: UnifiedApprovalListOptions | undefined;
  }): Promise<UnifiedApprovalListResult> {
    const options: UnifiedApprovalListOptions = data.options || {};
    const now: Date = options.now || OneUptimeDate.getCurrentDate();
    const limit: number = clampUnifiedApprovalLimit(options.limit);
    const context: UnifiedApprovalContext = {
      projectId: data.projectId,
      userId: data.userId,
      props: pinViewerProps({
        projectId: data.projectId,
        userId: data.userId,
        props: data.props,
      }),
      now,
    };

    const requestedEngines: Array<UnifiedApprovalEngine> =
      options.engines && options.engines.length > 0
        ? Array.from(new Set(options.engines))
        : this.getRegisteredEngines();

    const activeAdapters: Array<UnifiedApprovalEngineAdapter> = [];

    for (const engine of requestedEngines) {
      const adapter: UnifiedApprovalEngineAdapter | undefined =
        this.adapters.get(engine);

      if (adapter) {
        activeAdapters.push(adapter);
      }
    }

    const degradedEngines: Array<UnifiedApprovalDegradedEngine> = [];
    const collectedById: Map<string, UnifiedApprovalItem> = new Map();

    const settled: Array<
      PromiseSettledResult<{
        engine: UnifiedApprovalEngine;
        items: Array<UnifiedApprovalItem>;
      }>
    > = await Promise.allSettled(
      activeAdapters.map(
        async (
          adapter: UnifiedApprovalEngineAdapter,
        ): Promise<{
          engine: UnifiedApprovalEngine;
          items: Array<UnifiedApprovalItem>;
        }> => {
          const items: Array<UnifiedApprovalItem> = await adapter.listPending(
            context,
            limit,
          );

          return { engine: adapter.engine, items };
        },
      ),
    );

    settled.forEach(
      (
        outcome: PromiseSettledResult<{
          engine: UnifiedApprovalEngine;
          items: Array<UnifiedApprovalItem>;
        }>,
        index: number,
      ): void => {
        const adapter: UnifiedApprovalEngineAdapter = activeAdapters[index]!;

        if (outcome.status === "rejected") {
          const message: string =
            outcome.reason instanceof Error
              ? outcome.reason.message
              : String(outcome.reason);

          logger.warn(
            `UnifiedApprovalService: failed to load pending approvals for engine ${adapter.engine}: ${message}`,
            { projectId: data.projectId.toString() },
          );
          degradedEngines.push({
            engine: adapter.engine,
            error: message,
          });
          return;
        }

        for (const rawItem of outcome.value.items) {
          // Strict tenant isolation defense-in-depth: never surface another project's row.
          if (
            rawItem.projectId.toLowerCase() !==
            data.projectId.toString().toLowerCase()
          ) {
            continue;
          }

          const item: UnifiedApprovalItem = isUnifiedApprovalExpired(
            rawItem,
            now,
          )
            ? {
                ...rawItem,
                status: UnifiedApprovalStatus.Expired,
                canCurrentUserApprove: false,
                cannotApproveReason:
                  "This approval request has expired and can no longer be decided.",
              }
            : rawItem;

          if (!collectedById.has(item.id)) {
            collectedById.set(item.id, item);
          }
        }
      },
    );

    let items: Array<UnifiedApprovalItem> = Array.from(collectedById.values());

    if (options.riskLevels && options.riskLevels.length > 0) {
      const allowedRiskLevels: Set<UnifiedApprovalRiskLevel> = new Set(
        options.riskLevels,
      );
      items = items.filter((item: UnifiedApprovalItem): boolean => {
        return allowedRiskLevels.has(item.riskLevel);
      });
    }

    if (options.onlyActionableByCurrentUser === true) {
      items = items.filter((item: UnifiedApprovalItem): boolean => {
        return item.canCurrentUserApprove;
      });
    }

    const sorted: Array<UnifiedApprovalItem> = sortUnifiedApprovalItems(
      items,
      now,
    );

    const countsByEngine: Record<UnifiedApprovalEngine, number> =
      createEmptyCountsByEngine();

    for (const item of sorted) {
      if (UNIFIED_APPROVAL_ENGINES.includes(item.engine)) {
        countsByEngine[item.engine] = (countsByEngine[item.engine] || 0) + 1;
      }
    }

    return {
      items: sorted.slice(0, limit),
      totalCount: sorted.length,
      countsByEngine,
      degradedEngines,
    };
  }

  /*
   * Validates RBAC, separation of duties, 2-person distinct approver rules,
   * expiration, and planFingerprint integrity before delegating cleanly to
   * the target engine's existing CAS-guarded approve/dismiss workflow.
   */
  @CaptureSpan()
  public async decideApproval(data: {
    projectId: ObjectID;
    engine: UnifiedApprovalEngine;
    sourceRecordId: string;
    userId: ObjectID;
    props: DatabaseCommonInteractionProps;
    request: UnifiedApprovalDecisionRequest;
    now?: Date | undefined;
  }): Promise<UnifiedApprovalDecisionResult> {
    if (!data.userId) {
      throw new NotAuthorizedException(
        "Only a signed-in person can act on an approval.",
      );
    }

    if (!isUnifiedApprovalEngine(data.engine)) {
      throw new BadDataException(
        `Unknown approval engine "${String(data.engine)}".`,
      );
    }

    const sourceRecordId: string =
      typeof data.sourceRecordId === "string" ? data.sourceRecordId.trim() : "";

    if (!sourceRecordId) {
      throw new BadDataException(
        "Send the ID of the record to approve or dismiss, as sourceRecordId.",
      );
    }

    if (
      !data.request ||
      !isUnifiedApprovalDecisionAction(data.request.action)
    ) {
      throw new BadDataException(
        `Send action as "${UnifiedApprovalDecisionAction.Approve}" or "${UnifiedApprovalDecisionAction.Dismiss}".`,
      );
    }

    const adapter: UnifiedApprovalEngineAdapter | undefined = this.adapters.get(
      data.engine,
    );

    if (!adapter) {
      throw new BadDataException(
        `Approval engine "${data.engine}" is not enabled in this deployment.`,
      );
    }

    const now: Date = data.now || OneUptimeDate.getCurrentDate();
    const context: UnifiedApprovalContext = {
      projectId: data.projectId,
      userId: data.userId,
      props: pinViewerProps({
        projectId: data.projectId,
        userId: data.userId,
        props: data.props,
      }),
      now,
    };

    const currentItem: UnifiedApprovalItem | null =
      await adapter.getBySourceRecordId(context, sourceRecordId);

    if (!currentItem) {
      throw new NotFoundException(
        "Approval item not found (or you do not have access to it).",
      );
    }

    if (
      currentItem.projectId.toLowerCase() !==
      data.projectId.toString().toLowerCase()
    ) {
      throw new NotFoundException(
        "Approval item not found (or you do not have access to it).",
      );
    }

    const eligibility: UnifiedApprovalEligibilityResult =
      evaluateApprovalEligibility({
        item: currentItem,
        actorUserId: data.userId,
        action: data.request.action,
        providedPlanFingerprint: data.request.planFingerprint,
        providedReason: data.request.reason,
        enforceDismissReason: true,
        now,
      });

    if (!eligibility.eligible) {
      if (
        eligibility.code === UnifiedApprovalIneligibilityCode.MissingActor ||
        eligibility.code === UnifiedApprovalIneligibilityCode.MissingPermission
      ) {
        throw new NotAuthorizedException(
          eligibility.reason ||
            "You are not authorized to act on this approval.",
        );
      }

      throw new BadDataException(
        eligibility.reason || "This approval item cannot be decided right now.",
      );
    }

    return await adapter.decide(
      context,
      sourceRecordId,
      data.request,
      currentItem,
    );
  }
}

const UnifiedApprovalService: UnifiedApprovalServiceClass =
  new UnifiedApprovalServiceClass();

export default UnifiedApprovalService;
