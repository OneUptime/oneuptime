import { sha256Hex } from "../../Utils/DataSecurity/Sha256Hex";
import { JSONObject } from "../JSON";
import WorkspaceType from "../Workspace/WorkspaceType";

/*
 * CANONICAL UNIFIED APPROVAL ABSTRACTION.
 *
 * Normalizes pending human approvals across all 5 existing OneUptime approval
 * engines (Auto-Remediation, Runbook Steps, Security Playbooks, Public Notes,
 * and Ask AI) plus extensible support for Workflow approvals (P4.8), while
 * preserving every engine's existing underlying tables, compare-and-set
 * transitions, plan fingerprints, 2-person distinct-approver guarantees, and
 * separation-of-duties invariants.
 *
 * Pure TypeScript: no database, server, or React imports so both the server
 * and any client surface (Dashboard, Mobile, Chat) evaluate the same rules.
 */

export enum UnifiedApprovalEngine {
  AutoRemediation = "AutoRemediation",
  RunbookStep = "RunbookStep",
  SecurityPlaybook = "SecurityPlaybook",
  PublicNote = "PublicNote",
  AskAi = "AskAi",
  Workflow = "Workflow",
}

export enum UnifiedApprovalStatus {
  Pending = "Pending",
  AwaitingSecondApproval = "AwaitingSecondApproval",
  Approved = "Approved",
  Dismissed = "Dismissed",
  Expired = "Expired",
}

export enum UnifiedApprovalRiskLevel {
  Low = "Low",
  Medium = "Medium",
  High = "High",
  Critical = "Critical",
}

export enum UnifiedApprovalDecisionAction {
  Approve = "Approve",
  Dismiss = "Dismiss",
}

export enum UnifiedApprovalSubjectType {
  Incident = "Incident",
  Alert = "Alert",
  IncidentEpisode = "IncidentEpisode",
  ScheduledMaintenance = "ScheduledMaintenance",
  SecurityCase = "SecurityCase",
  Runbook = "Runbook",
  AIConversation = "AIConversation",
  Workflow = "Workflow",
  Other = "Other",
}

export enum UnifiedApprovalIneligibilityCode {
  MissingActor = "MissingActor",
  MissingPermission = "MissingPermission",
  NotActionableStatus = "NotActionableStatus",
  Expired = "Expired",
  SelfApprovalForbidden = "SelfApprovalForbidden",
  AlreadyApprovedByUser = "AlreadyApprovedByUser",
  FingerprintRequired = "FingerprintRequired",
  FingerprintMismatch = "FingerprintMismatch",
  DismissReasonRequired = "DismissReasonRequired",
}

export const UNIFIED_APPROVAL_ENGINES: ReadonlyArray<UnifiedApprovalEngine> = [
  UnifiedApprovalEngine.AutoRemediation,
  UnifiedApprovalEngine.RunbookStep,
  UnifiedApprovalEngine.SecurityPlaybook,
  UnifiedApprovalEngine.PublicNote,
  UnifiedApprovalEngine.AskAi,
  UnifiedApprovalEngine.Workflow,
];

export const UNIFIED_APPROVAL_ENGINE_LABELS: Readonly<
  Record<UnifiedApprovalEngine, string>
> = {
  [UnifiedApprovalEngine.AutoRemediation]: "Auto-Remediation",
  [UnifiedApprovalEngine.RunbookStep]: "Runbook Step",
  [UnifiedApprovalEngine.SecurityPlaybook]: "Security Playbook",
  [UnifiedApprovalEngine.PublicNote]: "Public Note",
  [UnifiedApprovalEngine.AskAi]: "Ask AI",
  [UnifiedApprovalEngine.Workflow]: "Workflow",
};

export const UNIFIED_APPROVAL_RISK_LABELS: Readonly<
  Record<UnifiedApprovalRiskLevel, string>
> = {
  [UnifiedApprovalRiskLevel.Low]: "Low",
  [UnifiedApprovalRiskLevel.Medium]: "Medium",
  [UnifiedApprovalRiskLevel.High]: "High",
  [UnifiedApprovalRiskLevel.Critical]: "Critical",
};

export const UNIFIED_APPROVAL_DEFAULT_LIMIT: number = 100;
export const UNIFIED_APPROVAL_MAX_LIMIT: number = 200;
export const UNIFIED_APPROVAL_MAX_REASON_LENGTH: number = 2000;
export const UNIFIED_APPROVAL_FINGERPRINT_LENGTH: number = 16;

// Items expiring within this window receive an urgency boost in inbox sorting.
const EXPIRING_SOON_WINDOW_MS: number = 60 * 60 * 1000;

export interface UnifiedApprovalItem {
  // Canonical composite identifier: `${engine}:${sourceRecordId}`.
  id: string;
  engine: UnifiedApprovalEngine;
  sourceRecordId: string;
  projectId: string;
  title: string;
  summary: string;
  riskLevel: UnifiedApprovalRiskLevel;
  status: UnifiedApprovalStatus;
  requiredApprovals: number;
  receivedApprovals: number;
  approverUserIds: Array<string>;
  requestedByUserId?: string | undefined;
  planFingerprint?: string | undefined;
  createdAt: string;
  expiresAt?: string | undefined;
  subjectType?: UnifiedApprovalSubjectType | string | undefined;
  subjectId?: string | undefined;
  subjectName?: string | undefined;
  actionPreview?: string | undefined;
  deepLinkPath?: string | undefined;
  canCurrentUserApprove: boolean;
  cannotApproveReason?: string | undefined;
  /*
   * Engine policy flags evaluated consistently by evaluateApprovalEligibility:
   * - enforceSeparationOfDuties: requester cannot self-approve
   * - separationOfDutiesAppliesToDismiss: requester cannot dismiss/reject either (e.g. Public Notes)
   * - requiresPlanFingerprint: decision must carry a matching planFingerprint
   * - requiresDismissReason: dismissing requires a non-empty reason (e.g. Public Notes)
   */
  enforceSeparationOfDuties?: boolean | undefined;
  separationOfDutiesAppliesToDismiss?: boolean | undefined;
  requiresPlanFingerprint?: boolean | undefined;
  requiresDismissReason?: boolean | undefined;
  metadata?: JSONObject | undefined;
}

export interface UnifiedApprovalToolDecision {
  toolCallId: string;
  approved: boolean;
}

export interface UnifiedApprovalDecisionRequest {
  action: UnifiedApprovalDecisionAction;
  planFingerprint?: string | undefined;
  reason?: string | undefined;
  expectedApprovalStep?: string | undefined;
  targets?: Array<string> | undefined;
  toolDecisions?: Array<UnifiedApprovalToolDecision> | undefined;
  from?: WorkspaceType | undefined;
}

export interface UnifiedApprovalDecisionResult {
  id: string;
  engine: UnifiedApprovalEngine;
  sourceRecordId: string;
  action: UnifiedApprovalDecisionAction;
  status: UnifiedApprovalStatus;
  receivedApprovals: number;
  requiredApprovals: number;
  isAwaitingMoreApprovals: boolean;
  decidedByUserId: string;
  decidedAt: string;
  message: string;
  engineResult?: JSONObject | undefined;
}

export interface UnifiedApprovalEligibilityInput {
  item: Pick<
    UnifiedApprovalItem,
    | "status"
    | "requiredApprovals"
    | "receivedApprovals"
    | "approverUserIds"
    | "requestedByUserId"
    | "planFingerprint"
    | "expiresAt"
    | "enforceSeparationOfDuties"
    | "separationOfDutiesAppliesToDismiss"
    | "requiresPlanFingerprint"
    | "requiresDismissReason"
  >;
  actorUserId?: { toString: () => string } | string | null | undefined;
  action?: UnifiedApprovalDecisionAction | undefined;
  providedPlanFingerprint?: string | undefined;
  providedReason?: string | undefined;
  enforceDismissReason?: boolean | undefined;
  hasPermission?: boolean | undefined;
  missingPermissionReason?: string | undefined;
  now?: Date | undefined;
}

export interface UnifiedApprovalEligibilityResult {
  eligible: boolean;
  code?: UnifiedApprovalIneligibilityCode | undefined;
  reason?: string | undefined;
}

export interface UnifiedApprovalListOptions {
  engines?: Array<UnifiedApprovalEngine> | undefined;
  riskLevels?: Array<UnifiedApprovalRiskLevel> | undefined;
  // Only what waits on this record: an item's subjectId.
  subjectId?: string | undefined;
  onlyActionableByCurrentUser?: boolean | undefined;
  limit?: number | undefined;
  now?: Date | undefined;
}

export interface UnifiedApprovalDegradedEngine {
  engine: UnifiedApprovalEngine;
  error: string;
}

export interface UnifiedApprovalListResult {
  items: Array<UnifiedApprovalItem>;
  totalCount: number;
  countsByEngine: Record<UnifiedApprovalEngine, number>;
  degradedEngines: Array<UnifiedApprovalDegradedEngine>;
}

export function isUnifiedApprovalEngine(
  value: unknown,
): value is UnifiedApprovalEngine {
  return (
    typeof value === "string" &&
    (UNIFIED_APPROVAL_ENGINES as ReadonlyArray<string>).includes(value)
  );
}

export function isUnifiedApprovalDecisionAction(
  value: unknown,
): value is UnifiedApprovalDecisionAction {
  return (
    value === UnifiedApprovalDecisionAction.Approve ||
    value === UnifiedApprovalDecisionAction.Dismiss
  );
}

export function isUnifiedApprovalRiskLevel(
  value: unknown,
): value is UnifiedApprovalRiskLevel {
  return (
    value === UnifiedApprovalRiskLevel.Low ||
    value === UnifiedApprovalRiskLevel.Medium ||
    value === UnifiedApprovalRiskLevel.High ||
    value === UnifiedApprovalRiskLevel.Critical
  );
}

export function isUnifiedApprovalActionableStatus(
  status: UnifiedApprovalStatus,
): boolean {
  return (
    status === UnifiedApprovalStatus.Pending ||
    status === UnifiedApprovalStatus.AwaitingSecondApproval
  );
}

export function normalizeApprovalUserId(
  userId: { toString: () => string } | string | null | undefined,
): string {
  if (!userId) {
    return "";
  }

  return userId.toString().trim().toLowerCase();
}

export function isSameApprovalUser(
  first: { toString: () => string } | string | null | undefined,
  second: { toString: () => string } | string | null | undefined,
): boolean {
  const firstId: string = normalizeApprovalUserId(first);
  const secondId: string = normalizeApprovalUserId(second);

  return Boolean(firstId) && firstId === secondId;
}

export function buildUnifiedApprovalId(
  engine: UnifiedApprovalEngine,
  sourceRecordId: string,
): string {
  return `${engine}:${sourceRecordId.trim()}`;
}

export function createEmptyCountsByEngine(): Record<
  UnifiedApprovalEngine,
  number
> {
  return {
    [UnifiedApprovalEngine.AutoRemediation]: 0,
    [UnifiedApprovalEngine.RunbookStep]: 0,
    [UnifiedApprovalEngine.SecurityPlaybook]: 0,
    [UnifiedApprovalEngine.PublicNote]: 0,
    [UnifiedApprovalEngine.AskAi]: 0,
    [UnifiedApprovalEngine.Workflow]: 0,
  };
}

export function clampUnifiedApprovalLimit(limit: unknown): number {
  const numeric: number = typeof limit === "number" ? limit : Number(limit);

  if (!Number.isFinite(numeric) || numeric <= 0) {
    return UNIFIED_APPROVAL_DEFAULT_LIMIT;
  }

  return Math.min(Math.floor(numeric), UNIFIED_APPROVAL_MAX_LIMIT);
}

/*
 * Canonical JSON serialization with recursively sorted object keys so two
 * structurally identical payloads always produce the exact same fingerprint.
 */
function canonicalizeForFingerprint(value: unknown): unknown {
  if (value === null || value === undefined) {
    return null;
  }

  if (Array.isArray(value)) {
    return value.map(canonicalizeForFingerprint);
  }

  if (typeof value === "object") {
    const record: Record<string, unknown> = value as Record<string, unknown>;
    const sorted: Record<string, unknown> = {};

    for (const key of Object.keys(record).sort()) {
      const entry: unknown = record[key];

      if (entry !== undefined) {
        sorted[key] = canonicalizeForFingerprint(entry);
      }
    }

    return sorted;
  }

  return value;
}

export function computeApprovalFingerprint(parts: unknown): string {
  const canonicalJson: string = JSON.stringify(
    canonicalizeForFingerprint(parts),
  );

  return sha256Hex(canonicalJson).slice(0, UNIFIED_APPROVAL_FINGERPRINT_LENGTH);
}

export function isUnifiedApprovalExpired(
  item: Pick<UnifiedApprovalItem, "expiresAt" | "status">,
  now: Date = new Date(),
): boolean {
  if (item.status === UnifiedApprovalStatus.Expired) {
    return true;
  }

  if (!item.expiresAt) {
    return false;
  }

  const expiresMs: number = Date.parse(item.expiresAt);

  if (!Number.isFinite(expiresMs)) {
    return false;
  }

  return expiresMs <= now.getTime();
}

/*
 * Evaluates whether `actorUserId` is eligible to perform `action` (defaulting
 * to Approve) on `item` right now. Enforces fail-closed invariants:
 *
 *  1. Actor must be a signed-in user.
 *  2. Caller permission check (`hasPermission === false` is refused).
 *  3. Item must be in an actionable status (Pending or AwaitingSecondApproval).
 *  4. Item must not be expired (`expiresAt <= now`).
 *  5. Separation of duties: requester cannot self-approve when enforced
 *     (and cannot dismiss when `separationOfDutiesAppliesToDismiss` is true).
 *  6. 2-person / multi-step distinct approvers: someone who already approved
 *     cannot cast another approval on the same item.
 *  7. Plan fingerprint integrity: mismatched fingerprint is rejected; missing
 *     fingerprint is rejected when `requiresPlanFingerprint` is true.
 *  8. Dismiss reason requirement when `requiresDismissReason` and
 *     `enforceDismissReason` are true.
 */
export function evaluateApprovalEligibility(
  input: UnifiedApprovalEligibilityInput,
): UnifiedApprovalEligibilityResult {
  const { item } = input;
  const action: UnifiedApprovalDecisionAction =
    input.action || UnifiedApprovalDecisionAction.Approve;
  const now: Date = input.now || new Date();
  const actorId: string = normalizeApprovalUserId(input.actorUserId);

  if (!actorId) {
    return {
      eligible: false,
      code: UnifiedApprovalIneligibilityCode.MissingActor,
      reason: "Only a signed-in person can act on an approval.",
    };
  }

  if (input.hasPermission === false) {
    return {
      eligible: false,
      code: UnifiedApprovalIneligibilityCode.MissingPermission,
      reason:
        input.missingPermissionReason ||
        "You do not have permission to act on this approval.",
    };
  }

  if (isUnifiedApprovalExpired(item, now)) {
    return {
      eligible: false,
      code: UnifiedApprovalIneligibilityCode.Expired,
      reason: "This approval request has expired and can no longer be decided.",
    };
  }

  if (!isUnifiedApprovalActionableStatus(item.status)) {
    return {
      eligible: false,
      code: UnifiedApprovalIneligibilityCode.NotActionableStatus,
      reason: `This approval is no longer pending (current status: ${item.status}).`,
    };
  }

  const isRequester: boolean = isSameApprovalUser(
    item.requestedByUserId,
    actorId,
  );

  if (
    item.enforceSeparationOfDuties &&
    isRequester &&
    (action === UnifiedApprovalDecisionAction.Approve ||
      item.separationOfDutiesAppliesToDismiss === true)
  ) {
    return {
      eligible: false,
      code: UnifiedApprovalIneligibilityCode.SelfApprovalForbidden,
      reason:
        action === UnifiedApprovalDecisionAction.Dismiss
          ? "You initiated this request, so someone else must approve or dismiss it."
          : "You initiated this request, so someone else must approve it.",
    };
  }

  if (action === UnifiedApprovalDecisionAction.Approve) {
    const alreadyApproved: boolean = (item.approverUserIds || []).some(
      (existingApproverId: string): boolean => {
        return isSameApprovalUser(existingApproverId, actorId);
      },
    );

    if (alreadyApproved) {
      return {
        eligible: false,
        code: UnifiedApprovalIneligibilityCode.AlreadyApprovedByUser,
        reason:
          item.requiredApprovals > 1
            ? "You already approved this item. A different approver must provide the remaining approval."
            : "You have already approved this item.",
      };
    }
  }

  if (item.planFingerprint) {
    if (input.providedPlanFingerprint !== undefined) {
      if (
        input.providedPlanFingerprint.trim() !== item.planFingerprint.trim()
      ) {
        return {
          eligible: false,
          code: UnifiedApprovalIneligibilityCode.FingerprintMismatch,
          reason:
            "The underlying action changed since this approval was shown. Refresh and review the latest version before deciding.",
        };
      }
    } else if (item.requiresPlanFingerprint === true) {
      return {
        eligible: false,
        code: UnifiedApprovalIneligibilityCode.FingerprintRequired,
        reason:
          "A matching plan fingerprint is required to act on this approval.",
      };
    }
  }

  if (
    action === UnifiedApprovalDecisionAction.Dismiss &&
    item.requiresDismissReason === true &&
    input.enforceDismissReason === true
  ) {
    const trimmedReason: string = (input.providedReason || "").trim();

    if (!trimmedReason) {
      return {
        eligible: false,
        code: UnifiedApprovalIneligibilityCode.DismissReasonRequired,
        reason: "A reason is required to reject or dismiss this item.",
      };
    }
  }

  return { eligible: true };
}

export function getRiskLevelWeight(
  riskLevel: UnifiedApprovalRiskLevel,
): number {
  switch (riskLevel) {
    case UnifiedApprovalRiskLevel.Critical:
      return 4;
    case UnifiedApprovalRiskLevel.High:
      return 3;
    case UnifiedApprovalRiskLevel.Medium:
      return 2;
    case UnifiedApprovalRiskLevel.Low:
      return 1;
  }
}

function getExpiringSoonRank(item: UnifiedApprovalItem, nowMs: number): number {
  if (!item.expiresAt) {
    return Number.POSITIVE_INFINITY;
  }

  const expiresMs: number = Date.parse(item.expiresAt);

  if (!Number.isFinite(expiresMs)) {
    return Number.POSITIVE_INFINITY;
  }

  const remainingMs: number = expiresMs - nowMs;

  if (remainingMs > 0 && remainingMs <= EXPIRING_SOON_WINDOW_MS) {
    return remainingMs;
  }

  return Number.POSITIVE_INFINITY;
}

/*
 * Sorts inbox items by urgency and recency:
 *   1. Items the current user can approve ahead of items they cannot.
 *   2. Items expiring within 1 hour, earliest expiration first.
 *   3. Higher risk level first (Critical -> High -> Medium -> Low).
 *   4. AwaitingSecondApproval ahead of Pending (nearly ready to unblock).
 *   5. Most recently created first, deterministic tie-breaker by canonical id.
 */
export function sortUnifiedApprovalItems(
  items: ReadonlyArray<UnifiedApprovalItem>,
  now: Date = new Date(),
): Array<UnifiedApprovalItem> {
  const nowMs: number = now.getTime();

  return [...items].sort(
    (a: UnifiedApprovalItem, b: UnifiedApprovalItem): number => {
      if (a.canCurrentUserApprove !== b.canCurrentUserApprove) {
        return a.canCurrentUserApprove ? -1 : 1;
      }

      const aExpiryRank: number = getExpiringSoonRank(a, nowMs);
      const bExpiryRank: number = getExpiringSoonRank(b, nowMs);

      if (aExpiryRank !== bExpiryRank) {
        return aExpiryRank - bExpiryRank;
      }

      const riskDiff: number =
        getRiskLevelWeight(b.riskLevel) - getRiskLevelWeight(a.riskLevel);

      if (riskDiff !== 0) {
        return riskDiff;
      }

      const aSecond: number =
        a.status === UnifiedApprovalStatus.AwaitingSecondApproval ? 1 : 0;
      const bSecond: number =
        b.status === UnifiedApprovalStatus.AwaitingSecondApproval ? 1 : 0;

      if (aSecond !== bSecond) {
        return bSecond - aSecond;
      }

      const aCreated: number = Date.parse(a.createdAt) || 0;
      const bCreated: number = Date.parse(b.createdAt) || 0;

      if (aCreated !== bCreated) {
        return bCreated - aCreated;
      }

      return a.id.localeCompare(b.id);
    },
  );
}
