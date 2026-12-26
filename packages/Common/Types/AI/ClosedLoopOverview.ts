import {
  AutonomyTrustLevel,
  AutonomyTrustLevelHelper,
  DEFAULT_AUTO_MERGE_ALLOWLISTED_TASK_TYPES,
  DEFAULT_AUTONOMY_LOOKBACK_WINDOW_DAYS,
} from "./AutonomyTrustLevel";
import CodeFixTaskType, { CodeFixTaskTypeHelper } from "./CodeFixTaskType";
import {
  UNIFIED_APPROVAL_ENGINE_LABELS,
  UnifiedApprovalEngine,
  UnifiedApprovalRiskLevel,
  UnifiedApprovalStatus,
  isUnifiedApprovalEngine,
  isUnifiedApprovalRiskLevel,
} from "../Approval/UnifiedApproval";
import { JSONObject } from "../JSON";

/*
 * CLOSED-LOOP COMMAND CENTER & EARNED AUTONOMY OVERVIEW CONTRACT (Issue #13223).
 *
 * Pure, IO-free wire types shared by:
 *   - ClosedLoopOverviewReader (server aggregation & fail-closed preference writes)
 *   - ClosedLoopOverviewAPI (POST /closed-loop-overview/summary & /autonomy)
 *   - ClosedLoopOverviewView & ClosedLoopOverview page (Dashboard UI)
 */

export const CLOSED_LOOP_OVERVIEW_SUMMARY_PATH: string =
  "/closed-loop-overview/summary";

export const CLOSED_LOOP_OVERVIEW_AUTONOMY_PATH: string =
  "/closed-loop-overview/autonomy";

export const CLOSED_LOOP_OVERVIEW_DEFAULT_WINDOW_DAYS: number =
  DEFAULT_AUTONOMY_LOOKBACK_WINDOW_DAYS;

export const CLOSED_LOOP_OVERVIEW_MIN_WINDOW_DAYS: number = 7;

export const CLOSED_LOOP_OVERVIEW_MAX_WINDOW_DAYS: number = 365;

export const CLOSED_LOOP_OVERVIEW_MAX_PENDING_APPROVALS: number = 20;

export const CLOSED_LOOP_CORE_AUTONOMY_LANES: ReadonlyArray<CodeFixTaskType> =
  DEFAULT_AUTO_MERGE_ALLOWLISTED_TASK_TYPES;

export const CLOSED_LOOP_LANE_LABELS: Readonly<
  Record<CodeFixTaskType, string>
> = {
  [CodeFixTaskType.FixException]: "Exception Fixes",
  [CodeFixTaskType.ImproveInstrumentation]: "Instrumentation Improvements",
  [CodeFixTaskType.ImproveLogging]: "Logging Hygiene",
  [CodeFixTaskType.ImproveTracing]: "Tracing Hygiene",
  [CodeFixTaskType.FixSensitiveDataInTelemetry]: "Telemetry Leak Scrubbing",
  [CodeFixTaskType.ImproveExceptionHandling]: "Exception Handling",
  [CodeFixTaskType.WriteRegressionTest]: "Regression Tests",
  [CodeFixTaskType.FixPerformance]: "Performance Fixes",
  [CodeFixTaskType.FixFromIncident]: "Incident Root Cause Fixes",
  [CodeFixTaskType.GitHubIssueFix]: "GitHub Issue Fixes",
  [CodeFixTaskType.GitHubPullRequestRevision]: "Pull Request Revisions",
  [CodeFixTaskType.GitHubPullRequestReview]: "Pull Request Reviews",
  [CodeFixTaskType.GitHubPullRequestProductionReview]: "Production Reviews",
  [CodeFixTaskType.CodeRequest]: "Code Requests",
  [CodeFixTaskType.FixInfrastructureCode]: "Infrastructure Code Fixes",
  [CodeFixTaskType.FixRumUx]: "Frontend UX Fixes",
  [CodeFixTaskType.FixCostOptimization]: "Cost Optimization Fixes",
  [CodeFixTaskType.FixLlmQuality]: "LLM Quality & Eval Fixes",
};

export type ClosedLoopSandboxMode =
  | "isolated-container"
  | "host"
  | "unconfigured"
  | "unknown";

export interface ClosedLoopFunnelData {
  windowDays: number;
  // Null when the caller does not have permission to read that source.
  detected: number | null;
  fixed: number | null;
  openFixes: number | null;
  verifiedInProduction: number | null;
  regressedInProduction: number | null;
  lessonsLearned: number | null;
  /*
   * verifiedInProduction / (verifiedInProduction + regressedInProduction) in
   * whole percent. Null when zero outcomes have settled (G9 honesty rule).
   */
  verificationRatePercent: number | null;
}

export interface ClosedLoopAutonomyLaneSummary {
  taskType: CodeFixTaskType;
  label: string;
  earnedLevel: AutonomyTrustLevel;
  earnedLevelLabel: string;
  activeLevel: AutonomyTrustLevel;
  activeLevelLabel: string;
  verifiedStreak: number;
  sampleCount: number;
  verifiedCount: number;
  regressedCount: number;
  verifiedRatePercent: number | null;
  acceptanceRatePercent: number | null;
  isAllowlisted: boolean;
  isOptedIn: boolean;
  isDemoted: boolean;
  demotionReason: string | null;
  nextLevel: AutonomyTrustLevel | null;
  nextLevelLabel: string | null;
  nextLevelSummary: string | null;
  requirementsMet: number;
  requirementsTotal: number;
  canLoosen: boolean;
  canTighten: boolean;
}

export interface ClosedLoopPendingApprovalItem {
  id: string;
  engine: UnifiedApprovalEngine;
  engineLabel: string;
  sourceRecordId: string;
  title: string;
  summary: string;
  riskLevel: UnifiedApprovalRiskLevel;
  status: UnifiedApprovalStatus;
  requiredApprovals: number;
  receivedApprovals: number;
  planFingerprint?: string | undefined;
  createdAt: string;
  expiresAt?: string | undefined;
  deepLinkPath?: string | undefined;
  canCurrentUserApprove: boolean;
  cannotApproveReason?: string | undefined;
  requiresDismissReason?: boolean | undefined;
  expectedApprovalStep?: string | undefined;
}

export interface ClosedLoopAdvancedSettingsSummary {
  /*
   * The project's AI switch, as its caller reads it. Null when it could not
   * be read: shown as unknown, never as Enabled (#13481).
   */
  projectAiEnabled: boolean | null;
  projectAutoMergeOptIn: boolean;
  optedInTaskTypes: Array<CodeFixTaskType>;
  sloDeploymentsAllowed: boolean;
  frozenSloCount: number;
  evaluatedSloCount: number;
  /*
   * The policy gateway's rules and the project's enabled AI rules, and the
   * AI rules alone. Both null when the AI rules could not be counted: shown
   * as unknown, never as no rules (#13507).
   */
  activePolicyRuleCount: number | null;
  autoRemediationRuleCount: number | null;
  connectedRepositoryCount: number;
  productionReviewEnabledRepositoryCount: number;
  /*
   * What the project's Runners say of their sandboxes. Both null when the
   * Runners could not be read: shown as unknown, never as Not configured
   * (#13507).
   */
  sandboxMode: ClosedLoopSandboxMode | null;
  sandboxRuntimeLabel: string | null;
}

export interface ClosedLoopOverviewData {
  projectId: string;
  generatedAt: string;
  windowDays: number;
  canManageAutonomy: boolean;
  pendingApprovals: Array<ClosedLoopPendingApprovalItem>;
  pendingApprovalsTotalCount: number;
  funnel: ClosedLoopFunnelData;
  autonomyLanes: Array<ClosedLoopAutonomyLaneSummary>;
  advancedSettings: ClosedLoopAdvancedSettingsSummary;
  degradedSources: Array<string>;
}

export interface ClosedLoopAutonomyAdjustmentRequest {
  taskType: CodeFixTaskType;
  targetLevel: AutonomyTrustLevel;
  codeRepositoryId?: string | undefined;
}

export interface ClosedLoopAutonomyAdjustmentResponse {
  lane: ClosedLoopAutonomyLaneSummary;
  projectAutoMergeOptIn: boolean;
  optedInTaskTypes: Array<CodeFixTaskType>;
}

export function isValidAutonomyTrustLevel(
  value: unknown,
): value is AutonomyTrustLevel {
  return (
    typeof value === "number" &&
    Number.isInteger(value) &&
    value >= AutonomyTrustLevel.Manual &&
    value <= AutonomyTrustLevel.AutoMergeCanary
  );
}

export function clampClosedLoopWindowDays(value: unknown): number {
  if (typeof value === "number" && Number.isFinite(value)) {
    return Math.min(
      CLOSED_LOOP_OVERVIEW_MAX_WINDOW_DAYS,
      Math.max(CLOSED_LOOP_OVERVIEW_MIN_WINDOW_DAYS, Math.floor(value)),
    );
  }

  return CLOSED_LOOP_OVERVIEW_DEFAULT_WINDOW_DAYS;
}

export function getClosedLoopLaneLabel(taskType: CodeFixTaskType): string {
  return CLOSED_LOOP_LANE_LABELS[taskType] || taskType;
}

function asObject(value: unknown): Record<string, unknown> | null {
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    return null;
  }

  return value as Record<string, unknown>;
}

function asNullableNonNegativeInt(value: unknown): number | null {
  if (value === null || value === undefined) {
    return null;
  }

  if (typeof value === "number" && Number.isFinite(value) && value >= 0) {
    return Math.floor(value);
  }

  return null;
}

function asNonNegativeInt(value: unknown, fallback: number = 0): number {
  const parsed: number | null = asNullableNonNegativeInt(value);
  return parsed === null ? fallback : parsed;
}

function asNullablePercent(value: unknown): number | null {
  if (value === null || value === undefined) {
    return null;
  }

  if (typeof value === "number" && Number.isFinite(value)) {
    return Math.min(100, Math.max(0, Math.round(value)));
  }

  return null;
}

// Unknown unless the server said: unread Runners are never Not configured.
function asNullableSandboxMode(value: unknown): ClosedLoopSandboxMode | null {
  if (
    value === "isolated-container" ||
    value === "host" ||
    value === "unconfigured" ||
    value === "unknown"
  ) {
    return value;
  }

  return null;
}

function parsePendingApprovalItem(
  value: unknown,
): ClosedLoopPendingApprovalItem | null {
  const obj: Record<string, unknown> | null = asObject(value);

  if (!obj) {
    return null;
  }

  const id: string = typeof obj["id"] === "string" ? obj["id"].trim() : "";
  const sourceRecordId: string =
    typeof obj["sourceRecordId"] === "string"
      ? obj["sourceRecordId"].trim()
      : "";
  const title: string =
    typeof obj["title"] === "string" ? obj["title"].trim() : "";
  const engine: unknown = obj["engine"];
  const riskLevel: unknown = obj["riskLevel"];

  if (
    !id ||
    !sourceRecordId ||
    !title ||
    !isUnifiedApprovalEngine(engine) ||
    !isUnifiedApprovalRiskLevel(riskLevel)
  ) {
    return null;
  }

  const statusRaw: unknown = obj["status"];
  const status: UnifiedApprovalStatus =
    statusRaw === UnifiedApprovalStatus.AwaitingSecondApproval
      ? UnifiedApprovalStatus.AwaitingSecondApproval
      : statusRaw === UnifiedApprovalStatus.Approved
        ? UnifiedApprovalStatus.Approved
        : statusRaw === UnifiedApprovalStatus.Dismissed
          ? UnifiedApprovalStatus.Dismissed
          : statusRaw === UnifiedApprovalStatus.Expired
            ? UnifiedApprovalStatus.Expired
            : UnifiedApprovalStatus.Pending;

  return {
    id,
    engine,
    engineLabel:
      typeof obj["engineLabel"] === "string" && obj["engineLabel"].trim()
        ? obj["engineLabel"].trim()
        : UNIFIED_APPROVAL_ENGINE_LABELS[engine],
    sourceRecordId,
    title,
    summary: typeof obj["summary"] === "string" ? obj["summary"] : title,
    riskLevel,
    status,
    requiredApprovals: Math.max(
      1,
      asNonNegativeInt(obj["requiredApprovals"], 1),
    ),
    receivedApprovals: asNonNegativeInt(obj["receivedApprovals"], 0),
    ...(typeof obj["planFingerprint"] === "string" && obj["planFingerprint"]
      ? { planFingerprint: obj["planFingerprint"] }
      : {}),
    createdAt: typeof obj["createdAt"] === "string" ? obj["createdAt"] : "",
    ...(typeof obj["expiresAt"] === "string" && obj["expiresAt"]
      ? { expiresAt: obj["expiresAt"] }
      : {}),
    ...(typeof obj["deepLinkPath"] === "string" && obj["deepLinkPath"]
      ? { deepLinkPath: obj["deepLinkPath"] }
      : {}),
    canCurrentUserApprove: obj["canCurrentUserApprove"] === true,
    ...(typeof obj["cannotApproveReason"] === "string" &&
    obj["cannotApproveReason"]
      ? { cannotApproveReason: obj["cannotApproveReason"] }
      : {}),
    ...(typeof obj["requiresDismissReason"] === "boolean"
      ? { requiresDismissReason: obj["requiresDismissReason"] }
      : {}),
    ...(typeof obj["expectedApprovalStep"] === "string" &&
    obj["expectedApprovalStep"]
      ? { expectedApprovalStep: obj["expectedApprovalStep"] }
      : {}),
  };
}

// The approvals in a list of the server's. One that cannot be read is left out.
export function parsePendingApprovalItems(
  value: unknown,
): Array<ClosedLoopPendingApprovalItem> {
  const items: Array<ClosedLoopPendingApprovalItem> = [];

  for (const entry of Array.isArray(value) ? value : []) {
    const parsed: ClosedLoopPendingApprovalItem | null =
      parsePendingApprovalItem(entry);

    if (parsed) {
      items.push(parsed);
    }
  }

  return items;
}

export function parseClosedLoopAutonomyLane(
  value: unknown,
): ClosedLoopAutonomyLaneSummary | null {
  const obj: Record<string, unknown> | null = asObject(value);

  if (!obj) {
    return null;
  }

  const taskTypeRaw: unknown = obj["taskType"];

  if (
    typeof taskTypeRaw !== "string" ||
    !CodeFixTaskTypeHelper.isValidTaskType(taskTypeRaw)
  ) {
    return null;
  }

  const earnedLevelRaw: unknown = obj["earnedLevel"];
  const activeLevelRaw: unknown = obj["activeLevel"];

  if (
    !isValidAutonomyTrustLevel(earnedLevelRaw) ||
    !isValidAutonomyTrustLevel(activeLevelRaw)
  ) {
    return null;
  }

  const nextLevelRaw: unknown = obj["nextLevel"];
  const nextLevel: AutonomyTrustLevel | null = isValidAutonomyTrustLevel(
    nextLevelRaw,
  )
    ? nextLevelRaw
    : null;

  return {
    taskType: taskTypeRaw,
    label:
      typeof obj["label"] === "string" && obj["label"].trim()
        ? obj["label"].trim()
        : getClosedLoopLaneLabel(taskTypeRaw),
    earnedLevel: earnedLevelRaw,
    earnedLevelLabel:
      typeof obj["earnedLevelLabel"] === "string" &&
      obj["earnedLevelLabel"].trim()
        ? obj["earnedLevelLabel"].trim()
        : AutonomyTrustLevelHelper.getLabel(earnedLevelRaw),
    activeLevel: activeLevelRaw,
    activeLevelLabel:
      typeof obj["activeLevelLabel"] === "string" &&
      obj["activeLevelLabel"].trim()
        ? obj["activeLevelLabel"].trim()
        : AutonomyTrustLevelHelper.getLabel(activeLevelRaw),
    verifiedStreak: asNonNegativeInt(obj["verifiedStreak"], 0),
    sampleCount: asNonNegativeInt(obj["sampleCount"], 0),
    verifiedCount: asNonNegativeInt(obj["verifiedCount"], 0),
    regressedCount: asNonNegativeInt(obj["regressedCount"], 0),
    verifiedRatePercent: asNullablePercent(obj["verifiedRatePercent"]),
    acceptanceRatePercent: asNullablePercent(obj["acceptanceRatePercent"]),
    isAllowlisted: obj["isAllowlisted"] === true,
    isOptedIn: obj["isOptedIn"] === true,
    isDemoted: obj["isDemoted"] === true,
    demotionReason:
      typeof obj["demotionReason"] === "string" && obj["demotionReason"].trim()
        ? obj["demotionReason"].trim()
        : null,
    nextLevel,
    nextLevelLabel:
      nextLevel !== null
        ? typeof obj["nextLevelLabel"] === "string" &&
          obj["nextLevelLabel"].trim()
          ? obj["nextLevelLabel"].trim()
          : AutonomyTrustLevelHelper.getLabel(nextLevel)
        : null,
    nextLevelSummary:
      typeof obj["nextLevelSummary"] === "string" &&
      obj["nextLevelSummary"].trim()
        ? obj["nextLevelSummary"].trim()
        : null,
    requirementsMet: asNonNegativeInt(obj["requirementsMet"], 0),
    requirementsTotal: asNonNegativeInt(obj["requirementsTotal"], 0),
    canLoosen: obj["canLoosen"] === true,
    canTighten: obj["canTighten"] === true,
  };
}

export function parseClosedLoopOverviewData(
  raw: JSONObject | unknown,
): ClosedLoopOverviewData | null {
  const obj: Record<string, unknown> | null = asObject(raw);

  if (!obj) {
    return null;
  }

  const projectId: string =
    typeof obj["projectId"] === "string" ? obj["projectId"].trim() : "";

  if (!projectId) {
    return null;
  }

  const funnelObj: Record<string, unknown> | null = asObject(obj["funnel"]);
  const advObj: Record<string, unknown> | null = asObject(
    obj["advancedSettings"],
  );

  if (!funnelObj || !advObj) {
    return null;
  }

  const windowDays: number = clampClosedLoopWindowDays(obj["windowDays"]);

  const pendingApprovals: Array<ClosedLoopPendingApprovalItem> =
    parsePendingApprovalItems(obj["pendingApprovals"]);

  const rawLanes: Array<unknown> = Array.isArray(obj["autonomyLanes"])
    ? obj["autonomyLanes"]
    : [];
  const autonomyLanes: Array<ClosedLoopAutonomyLaneSummary> = [];

  for (const item of rawLanes) {
    const parsed: ClosedLoopAutonomyLaneSummary | null =
      parseClosedLoopAutonomyLane(item);

    if (parsed) {
      autonomyLanes.push(parsed);
    }
  }

  const rawOptedIn: Array<unknown> = Array.isArray(advObj["optedInTaskTypes"])
    ? advObj["optedInTaskTypes"]
    : [];
  const optedInTaskTypes: Array<CodeFixTaskType> = [];

  for (const entry of rawOptedIn) {
    if (
      typeof entry === "string" &&
      CodeFixTaskTypeHelper.isValidTaskType(entry) &&
      !optedInTaskTypes.includes(entry)
    ) {
      optedInTaskTypes.push(entry);
    }
  }

  const rawDegraded: Array<unknown> = Array.isArray(obj["degradedSources"])
    ? obj["degradedSources"]
    : [];
  const degradedSources: Array<string> = rawDegraded.filter(
    (item: unknown): item is string => {
      return typeof item === "string" && item.trim().length > 0;
    },
  );

  return {
    projectId,
    generatedAt:
      typeof obj["generatedAt"] === "string" ? obj["generatedAt"] : "",
    windowDays,
    canManageAutonomy: obj["canManageAutonomy"] === true,
    pendingApprovals,
    pendingApprovalsTotalCount: asNonNegativeInt(
      obj["pendingApprovalsTotalCount"],
      pendingApprovals.length,
    ),
    funnel: {
      windowDays: clampClosedLoopWindowDays(
        funnelObj["windowDays"] ?? windowDays,
      ),
      detected: asNullableNonNegativeInt(funnelObj["detected"]),
      fixed: asNullableNonNegativeInt(funnelObj["fixed"]),
      openFixes: asNullableNonNegativeInt(funnelObj["openFixes"]),
      verifiedInProduction: asNullableNonNegativeInt(
        funnelObj["verifiedInProduction"],
      ),
      regressedInProduction: asNullableNonNegativeInt(
        funnelObj["regressedInProduction"],
      ),
      lessonsLearned: asNullableNonNegativeInt(funnelObj["lessonsLearned"]),
      verificationRatePercent: asNullablePercent(
        funnelObj["verificationRatePercent"],
      ),
    },
    autonomyLanes,
    advancedSettings: {
      // Unknown unless the server said: an unread switch is never Enabled.
      projectAiEnabled:
        typeof advObj["projectAiEnabled"] === "boolean"
          ? advObj["projectAiEnabled"]
          : null,
      projectAutoMergeOptIn: advObj["projectAutoMergeOptIn"] === true,
      optedInTaskTypes,
      sloDeploymentsAllowed: advObj["sloDeploymentsAllowed"] !== false,
      frozenSloCount: asNonNegativeInt(advObj["frozenSloCount"], 0),
      evaluatedSloCount: asNonNegativeInt(advObj["evaluatedSloCount"], 0),
      // Unknown unless the server counted them: an unread count is never 0.
      activePolicyRuleCount: asNullableNonNegativeInt(
        advObj["activePolicyRuleCount"],
      ),
      autoRemediationRuleCount: asNullableNonNegativeInt(
        advObj["autoRemediationRuleCount"],
      ),
      connectedRepositoryCount: asNonNegativeInt(
        advObj["connectedRepositoryCount"],
        0,
      ),
      productionReviewEnabledRepositoryCount: asNonNegativeInt(
        advObj["productionReviewEnabledRepositoryCount"],
        0,
      ),
      sandboxMode: asNullableSandboxMode(advObj["sandboxMode"]),
      sandboxRuntimeLabel:
        typeof advObj["sandboxRuntimeLabel"] === "string"
          ? advObj["sandboxRuntimeLabel"]
          : null,
    },
    degradedSources,
  };
}

export function parseClosedLoopAutonomyAdjustmentResponse(
  raw: JSONObject | unknown,
): ClosedLoopAutonomyAdjustmentResponse | null {
  const obj: Record<string, unknown> | null = asObject(raw);

  if (!obj) {
    return null;
  }

  const lane: ClosedLoopAutonomyLaneSummary | null =
    parseClosedLoopAutonomyLane(obj["lane"]);

  if (!lane) {
    return null;
  }

  const rawOptedIn: Array<unknown> = Array.isArray(obj["optedInTaskTypes"])
    ? obj["optedInTaskTypes"]
    : [];
  const optedInTaskTypes: Array<CodeFixTaskType> = [];

  for (const entry of rawOptedIn) {
    if (
      typeof entry === "string" &&
      CodeFixTaskTypeHelper.isValidTaskType(entry) &&
      !optedInTaskTypes.includes(entry)
    ) {
      optedInTaskTypes.push(entry);
    }
  }

  return {
    lane,
    projectAutoMergeOptIn: obj["projectAutoMergeOptIn"] === true,
    optedInTaskTypes,
  };
}
