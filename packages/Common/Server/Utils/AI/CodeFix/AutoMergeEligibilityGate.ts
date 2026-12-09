import crypto from "crypto";
import AIAgentTaskPullRequest from "../../../../Models/DatabaseModels/AIAgentTaskPullRequest";
import AIRun from "../../../../Models/DatabaseModels/AIRun";
import Alert from "../../../../Models/DatabaseModels/Alert";
import CodeRepository from "../../../../Models/DatabaseModels/CodeRepository";
import Incident from "../../../../Models/DatabaseModels/Incident";
import Project from "../../../../Models/DatabaseModels/Project";
import AIRunType from "../../../../Types/AI/AIRunType";
import {
  AUTONOMY_TRUST_LEVEL_LABELS,
  AutoMergeApprovalToken,
  AutoMergeCheckResult,
  AutoMergeGateDecision,
  AutoMergeGateReasonCode,
  AutonomyDemotionRecord,
  AutonomyProjectOptInConfig,
  AutonomyRepositoryOptInConfig,
  AutonomyTaskOutcomeRecord,
  AutonomyTrustEvaluation,
  AutonomyTrustLevel,
  AutonomyTrustLevelHelper,
  AutonomyTrustThresholds,
  CodeHostMergeMethod,
  DEFAULT_AUTO_MERGE_ALLOWLISTED_TASK_TYPES,
} from "../../../../Types/AI/AutonomyTrustLevel";
import CarriedRecords, {
  CarriedRecordIds,
} from "../../../../Types/AI/CarriedRecords";
import CodeFixTaskType, {
  CodeFixTaskTypeHelper,
} from "../../../../Types/AI/CodeFixTaskType";
import FixPullRequestCiStatus from "../../../../Types/AI/FixPullRequestCiStatus";
import FixReproductionStatus, {
  FixReproductionEvidence,
} from "../../../../Types/AI/FixReproductionStatus";
import FixVerificationStatus from "../../../../Types/AI/FixVerificationStatus";
import SortOrder from "../../../../Types/BaseDatabase/SortOrder";
import {
  ProductionReviewReport,
  ProductionReviewSection,
} from "../../../../Types/CodeRepository/ProductionReview";
import { ProductionReviewSensitiveDataUtil } from "../../../../Types/CodeRepository/ProductionReviewSensitiveData";
import PullRequestState from "../../../../Types/CodeRepository/PullRequestState";
import OneUptimeDate from "../../../../Types/Date";
import DatabaseNotConnectedException from "../../../../Types/Exception/DatabaseNotConnectedException";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import {
  PolicyActionCategory,
  PolicyAuditRecord,
  PolicyDecisionEffect,
  PolicyEvaluationContext,
  PolicyEvaluationDecision,
  PolicyExecutionPlane,
  PolicyGatewayEvaluationResult,
  PolicyRiskTier,
  PolicyTarget,
} from "../../../../Types/Policy/PolicyGateway";
import AutonomyTrustScorer from "../../../../Utils/AI/AutonomyTrustScorer";
import OldestKeyMap from "../../../../Utils/OldestKeyMap";
import GlobalCache from "../../../Infrastructure/GlobalCache";
import PostgresAppInstance from "../../../Infrastructure/PostgresDatabase";
import AIAgentTaskPullRequestService from "../../../Services/AIAgentTaskPullRequestService";
import AIRunService from "../../../Services/AIRunService";
import AlertService from "../../../Services/AlertService";
import CodeRepositoryService from "../../../Services/CodeRepositoryService";
import IncidentService from "../../../Services/IncidentService";
import ProjectService from "../../../Services/ProjectService";
import QueryHelper from "../../../Types/Database/QueryHelper";
import logger, { LogAttributes } from "../../Logger";
import PolicyGatewayService from "../../Policy/PolicyGatewayService";
import SloBudgetPolicyCheck, {
  SloErrorBudgetCheckResult,
} from "../../Policy/SloBudgetPolicyCheck";
import CaptureSpan from "../../Telemetry/CaptureSpan";

/*
 * FAIL-CLOSED AUTO-MERGE ELIGIBILITY GATE (Issue #13221).
 *
 * Evaluates whether an open, OneUptime-authored pull request is eligible for
 * Level 3 Policy-Gated Auto-Merge into Canary. Every prerequisite is checked
 * fail-closed — any missing, failing, stale, unverifiable, or throwing input
 * results in denial with explicit structured reason codes and NO approval
 * token minted:
 *
 *   1. Valid tenant-scoped input & full commit SHA lock (`expectedHeadSha`)
 *   2. Master AI kill switch (`Project.enableAi !== false`) & repository active
 *   3. Explicit project-level AND repository-level opt-in
 *   4. Allowlisted low-risk `CodeFixTaskType` (never open-ended/IaC/cost/tests)
 *   5. Open, non-draft, non-fork, OneUptime-authored pull request
 *   6. Non-private record fencing (zero private or unverifiable incidents/alerts
 *      or security cases carried/triggered by the pull request or its AI run)
 *   7. Earned Level 3 trust via `AutonomyTrustScorer` from real `AI Results`
 *      outcomes (>= 20 corpus, high acceptance/CI/verified rates, unbroken
 *      zero-regression streak) AND zero active post-regression demotion lock
 *   8. Strictly green CI (`FixPullRequestCiStatus.Green`)
 *   9. Passing `ProductionReview` matching `expectedHeadSha` with zero
 *      sensitive-data leaks, complete `SensitiveData` scan, and no SLO freeze
 *  10. Passing `BuildVerification` (`FixVerificationStatus.Passed`) and/or
 *      Red-to-Green reproduction verification (`VerifiedRedToGreen`, mandatory
 *      for behavioral fixes such as `FixException`), with zero test weakening
 *  11. Live SLO error-budget gate `deploymentsAllowed === true` via
 *      `SloBudgetPolicyCheck` (unattended auto-merge never bypasses SLO freezes)
 *  12. G1 `PolicyGatewayService` approval (`PolicyDecisionEffect.Allow`) with
 *      tamper-evident policy audit record
 *
 * Zero Postgres schema changes: opt-in configs and instant regression demotion
 * records persist in `GlobalCache` with explicit TTLs (#12180), backed by a
 * bounded in-process `OldestKeyMap` mirror for demotion safety.
 */

export const AUTO_MERGE_POLICY_ACTION: string = "pull_request.auto_merge";

export const AUTONOMY_PROJECT_OPT_IN_NAMESPACE: string =
  "ai-autonomy-project-opt-in";
export const AUTONOMY_REPO_OPT_IN_NAMESPACE: string = "ai-autonomy-repo-opt-in";
export const AUTONOMY_DEMOTION_NAMESPACE: string =
  "ai-autonomy-regression-demotion";

const SECONDS_PER_DAY: number = 24 * 60 * 60;
export const AUTONOMY_OPT_IN_TTL_SECONDS: number = 365 * SECONDS_PER_DAY;
export const AUTONOMY_DEMOTION_TTL_SECONDS: number = 90 * SECONDS_PER_DAY;
export const AUTO_MERGE_APPROVAL_TOKEN_TTL_MS: number = 5 * 60 * 1000;

export const MAX_HISTORICAL_OUTCOMES_SCAN: number = 500;
const MAX_PRODUCTION_REVIEW_RUNS_SCAN: number = 50;
const MAX_IN_MEMORY_DEMOTIONS: number = 2_000;
const MAX_CARRIED_RECORDS_CHECK: number = 100;

const RUNTIME_TOKEN_SIGNING_SECRET: Buffer = crypto.randomBytes(32);

export interface AutoMergeEligibilityRequest {
  projectId: ObjectID | string;
  codeRepositoryId: ObjectID | string;
  pullRequestNumber: number;
  expectedHeadSha: string;
  taskType: CodeFixTaskType;
  pullRequestState: PullRequestState;
  headRefName: string;
  baseRefName: string;
  repositoryMainBranchName?: string | undefined;
  repositoryFullName?: string | undefined;
  isBaseBranchProtected?: boolean | undefined;
  isDraft?: boolean | undefined;
  isFromFork?: boolean | undefined;
  isOneUptimeAuthored?: boolean | undefined;
  pullRequestId?: string | undefined;
  aiRunId?: string | undefined;
  ciStatus?: FixPullRequestCiStatus | null | undefined;
  runnerVerificationStatus?: FixVerificationStatus | null | undefined;
  reproductionEvidence?: FixReproductionEvidence | null | undefined;
  /*
   * Pre-loaded ProductionReviewReport. Pass `null` explicitly when none exists,
   * or omit (`undefined`) to look up the latest review run from Postgres.
   */
  productionReview?: ProductionReviewReport | null | undefined;
  changedFilePaths?: Array<string> | undefined;
  serviceIds?: Array<string> | undefined;
  targetEnvironment?: string | undefined;
  // Private-record fencing metadata (or pre-loaded rows).
  carriedIncidentIds?: Array<string> | undefined;
  carriedAlertIds?: Array<string> | undefined;
  triggeredByIncidentId?: string | undefined;
  triggeredByAlertId?: string | undefined;
  securityCaseId?: string | undefined;
  /*
   * Optional explicit private-record override for pure/mocked tests.
   * When omitted and carried/triggered incident or alert IDs exist, live
   * tenant-scoped Postgres verification runs and fails closed on any error.
   */
  hasPrivateRecord?: boolean | undefined;
  // Optional pre-loaded/overridden state (read live from DB/cache when omitted).
  projectEnableAi?: boolean | null | undefined;
  repositoryMaxOpenFixPullRequests?: number | null | undefined;
  projectOptIn?: AutonomyProjectOptInConfig | null | undefined;
  repositoryOptIn?: AutonomyRepositoryOptInConfig | null | undefined;
  outcomes?: ReadonlyArray<AutonomyTaskOutcomeRecord> | undefined;
  activeDemotion?: AutonomyDemotionRecord | null | undefined;
  sloCheckResult?: SloErrorBudgetCheckResult | undefined;
  policyContext?: PolicyEvaluationContext | undefined;
  thresholds?: Partial<AutonomyTrustThresholds> | undefined;
  // Optional existing DB rows for defense-in-depth tenant validation.
  pullRequestRow?: Partial<AIAgentTaskPullRequest> | undefined;
  codeRepositoryRow?: Partial<CodeRepository> | undefined;
  aiRunRow?: Partial<AIRun> | undefined;
  now?: Date | undefined;
}

export interface AutoMergeApprovalTokenVerification {
  valid: boolean;
  reason?: string | undefined;
  expired?: boolean | undefined;
  mismatch?: boolean | undefined;
}

interface ResolvedOptInState {
  projectOptIn: AutonomyProjectOptInConfig | null;
  repositoryOptIn: AutonomyRepositoryOptInConfig | null;
  error?: string | undefined;
}

interface ResolvedDemotionState {
  demotion: AutonomyDemotionRecord | null;
  error?: string | undefined;
}

function normalizeUuid(
  value: ObjectID | string | null | undefined,
): string | null {
  if (value === null || value === undefined) {
    return null;
  }

  const trimmed: string = value.toString().trim().toLowerCase();

  return ObjectID.isValidUUID(trimmed) ? trimmed : null;
}

function parseTaskTypeList(value: unknown): Array<CodeFixTaskType> | undefined {
  if (!Array.isArray(value)) {
    return undefined;
  }

  const out: Array<CodeFixTaskType> = [];

  for (const entry of value) {
    if (
      typeof entry === "string" &&
      CodeFixTaskTypeHelper.isValidTaskType(entry) &&
      !out.includes(entry)
    ) {
      out.push(entry);
    }
  }

  return out;
}

function parseStringList(value: unknown): Array<string> | undefined {
  if (!Array.isArray(value)) {
    return undefined;
  }

  const out: Array<string> = [];

  for (const entry of value) {
    if (typeof entry === "string" && entry.trim().length > 0) {
      out.push(entry.trim());
    }
  }

  return out;
}

function parseMergeMethod(value: unknown): CodeHostMergeMethod | undefined {
  if (value === "squash" || value === "merge" || value === "rebase") {
    return value;
  }

  return undefined;
}

function parseProjectOptIn(
  raw: JSONObject | null,
): AutonomyProjectOptInConfig | null {
  if (!raw || typeof raw !== "object") {
    return null;
  }

  const projectId: string | null = normalizeUuid(
    typeof raw["projectId"] === "string" ? raw["projectId"] : null,
  );

  if (!projectId) {
    return null;
  }

  const allowedTaskTypes: Array<CodeFixTaskType> | undefined =
    parseTaskTypeList(raw["allowedTaskTypes"]);

  return {
    projectId,
    enabled: raw["enabled"] === true,
    ...(allowedTaskTypes ? { allowedTaskTypes } : {}),
    ...(typeof raw["updatedAt"] === "string"
      ? { updatedAt: raw["updatedAt"] }
      : {}),
    ...(typeof raw["updatedByUserId"] === "string"
      ? { updatedByUserId: raw["updatedByUserId"] }
      : {}),
  };
}

function parseRepositoryOptIn(
  raw: JSONObject | null,
): AutonomyRepositoryOptInConfig | null {
  if (!raw || typeof raw !== "object") {
    return null;
  }

  const projectId: string | null = normalizeUuid(
    typeof raw["projectId"] === "string" ? raw["projectId"] : null,
  );
  const codeRepositoryId: string | null = normalizeUuid(
    typeof raw["codeRepositoryId"] === "string"
      ? raw["codeRepositoryId"]
      : null,
  );

  if (!projectId || !codeRepositoryId) {
    return null;
  }

  const allowedTaskTypes: Array<CodeFixTaskType> | undefined =
    parseTaskTypeList(raw["allowedTaskTypes"]);
  const allowedBaseBranches: Array<string> | undefined = parseStringList(
    raw["allowedBaseBranches"],
  );
  const mergeMethod: CodeHostMergeMethod | undefined = parseMergeMethod(
    raw["mergeMethod"],
  );

  return {
    projectId,
    codeRepositoryId,
    enabled: raw["enabled"] === true,
    ...(allowedTaskTypes ? { allowedTaskTypes } : {}),
    ...(allowedBaseBranches ? { allowedBaseBranches } : {}),
    ...(raw["allowMergeIntoDefaultBranchWithCanaryPipeline"] === true
      ? { allowMergeIntoDefaultBranchWithCanaryPipeline: true }
      : {}),
    ...(mergeMethod ? { mergeMethod } : {}),
    ...(typeof raw["deleteSourceBranch"] === "boolean"
      ? { deleteSourceBranch: raw["deleteSourceBranch"] }
      : {}),
    ...(typeof raw["updatedAt"] === "string"
      ? { updatedAt: raw["updatedAt"] }
      : {}),
    ...(typeof raw["updatedByUserId"] === "string"
      ? { updatedByUserId: raw["updatedByUserId"] }
      : {}),
  };
}

function parseDemotionRecord(
  raw: JSONObject | null,
): AutonomyDemotionRecord | null {
  if (!raw || typeof raw !== "object") {
    return null;
  }

  const projectId: string | null = normalizeUuid(
    typeof raw["projectId"] === "string" ? raw["projectId"] : null,
  );
  const codeRepositoryId: string | null = normalizeUuid(
    typeof raw["codeRepositoryId"] === "string"
      ? raw["codeRepositoryId"]
      : null,
  );
  const taskTypeRaw: unknown = raw["taskType"];
  const demotedAt: unknown = raw["demotedAt"];

  if (
    !projectId ||
    !codeRepositoryId ||
    typeof taskTypeRaw !== "string" ||
    !CodeFixTaskTypeHelper.isValidTaskType(taskTypeRaw) ||
    typeof demotedAt !== "string" ||
    !Number.isFinite(Date.parse(demotedAt))
  ) {
    return null;
  }

  const previousLevelNum: number = Number(raw["previousLevel"]);
  const demotedToLevelNum: number = Number(raw["demotedToLevel"]);

  return {
    projectId,
    codeRepositoryId,
    taskType: taskTypeRaw,
    previousLevel:
      Number.isInteger(previousLevelNum) &&
      previousLevelNum >= AutonomyTrustLevel.Manual &&
      previousLevelNum <= AutonomyTrustLevel.AutoMergeCanary
        ? (previousLevelNum as AutonomyTrustLevel)
        : AutonomyTrustLevel.AutoMergeCanary,
    demotedToLevel:
      Number.isInteger(demotedToLevelNum) &&
      demotedToLevelNum >= AutonomyTrustLevel.Manual &&
      demotedToLevelNum <= AutonomyTrustLevel.AutoPullRequestWithCiRepair
        ? (demotedToLevelNum as AutonomyTrustLevel)
        : AutonomyTrustLevel.AutoPullRequestWithCiRepair,
    demotedAt,
    reason:
      typeof raw["reason"] === "string" && raw["reason"].trim()
        ? raw["reason"].trim()
        : "Production verification settled as Regressed.",
    ...(typeof raw["regressedPullRequestId"] === "string"
      ? { regressedPullRequestId: raw["regressedPullRequestId"] }
      : {}),
    ...(typeof raw["regressedPullRequestNumber"] === "number" &&
    Number.isFinite(raw["regressedPullRequestNumber"])
      ? { regressedPullRequestNumber: raw["regressedPullRequestNumber"] }
      : {}),
    ...(typeof raw["productionSummary"] === "string"
      ? { productionSummary: raw["productionSummary"] }
      : {}),
  };
}

function buildCanonicalTokenPayload(
  token: Omit<AutoMergeApprovalToken, "signature">,
): string {
  return JSON.stringify({
    tokenId: token.tokenId,
    projectId: token.projectId.toLowerCase(),
    codeRepositoryId: token.codeRepositoryId.toLowerCase(),
    pullRequestNumber: token.pullRequestNumber,
    expectedHeadSha: token.expectedHeadSha.toLowerCase(),
    baseBranchName: token.baseBranchName,
    taskType: token.taskType,
    earnedTrustLevel: token.earnedTrustLevel,
    policyAuditRecordId: token.policyAuditRecordId,
    policyAuditDigest: token.policyAuditDigest,
    issuedAt: token.issuedAt,
    expiresAt: token.expiresAt,
  });
}

function computeTokenSignature(
  token: Omit<AutoMergeApprovalToken, "signature">,
): string {
  return crypto
    .createHmac("sha256", RUNTIME_TOKEN_SIGNING_SECRET)
    .update(buildCanonicalTokenPayload(token), "utf8")
    .digest("hex");
}

function constantTimeHexEqual(a: string, b: string): boolean {
  if (typeof a !== "string" || typeof b !== "string") {
    return false;
  }

  const aBuf: Buffer = Buffer.from(a, "utf8");
  const bBuf: Buffer = Buffer.from(b, "utf8");

  if (aBuf.length !== bBuf.length) {
    return false;
  }

  return crypto.timingSafeEqual(aBuf, bBuf);
}

function intersectAllowlists(
  ...lists: Array<ReadonlyArray<CodeFixTaskType> | undefined>
): Array<CodeFixTaskType> {
  let current: Array<CodeFixTaskType> = [
    ...DEFAULT_AUTO_MERGE_ALLOWLISTED_TASK_TYPES,
  ];

  for (const list of lists) {
    if (list === undefined) {
      continue;
    }

    current = current.filter((taskType: CodeFixTaskType): boolean => {
      return (
        list.includes(taskType) &&
        !AutonomyTrustLevelHelper.isNeverAutoMergeTaskType(taskType)
      );
    });
  }

  return current;
}

export default class AutoMergeEligibilityGate {
  /*
   * Bounded in-process mirror of regression demotions so instant demotion from
   * FixProductionVerifier.settle takes effect immediately even during transient
   * cache outages or unit tests without Redis.
   */
  private static demotionMemory: OldestKeyMap<string, AutonomyDemotionRecord> =
    new OldestKeyMap<string, AutonomyDemotionRecord>();

  public static getProjectOptInCacheKey(projectId: ObjectID | string): string {
    return projectId.toString().trim().toLowerCase();
  }

  public static getRepositoryOptInCacheKey(
    projectId: ObjectID | string,
    codeRepositoryId: ObjectID | string,
  ): string {
    return `${projectId.toString().trim().toLowerCase()}:${codeRepositoryId.toString().trim().toLowerCase()}`;
  }

  public static getDemotionCacheKey(
    projectId: ObjectID | string,
    codeRepositoryId: ObjectID | string,
    taskType: CodeFixTaskType,
  ): string {
    return `${projectId.toString().trim().toLowerCase()}:${codeRepositoryId.toString().trim().toLowerCase()}:${taskType}`;
  }

  public static resetForTests(): void {
    this.demotionMemory.clear();
  }

  // Persist explicit project-level opt-in configuration in GlobalCache.
  @CaptureSpan()
  public static async setProjectOptIn(
    config: AutonomyProjectOptInConfig,
  ): Promise<void> {
    const projectId: string | null = normalizeUuid(config.projectId);

    if (!projectId) {
      throw new Error("Invalid projectId for autonomy opt-in configuration.");
    }

    const payload: JSONObject = {
      projectId,
      enabled: config.enabled === true,
      ...(config.allowedTaskTypes
        ? { allowedTaskTypes: [...config.allowedTaskTypes] }
        : {}),
      updatedAt:
        config.updatedAt || OneUptimeDate.getCurrentDate().toISOString(),
      ...(config.updatedByUserId
        ? { updatedByUserId: config.updatedByUserId }
        : {}),
    };

    await GlobalCache.setJSON(
      AUTONOMY_PROJECT_OPT_IN_NAMESPACE,
      this.getProjectOptInCacheKey(projectId),
      payload,
      { expiresInSeconds: AUTONOMY_OPT_IN_TTL_SECONDS },
    );
  }

  // Read explicit project-level opt-in configuration (returns null if unset).
  @CaptureSpan()
  public static async getProjectOptIn(
    projectId: ObjectID | string,
  ): Promise<AutonomyProjectOptInConfig | null> {
    const normalized: string | null = normalizeUuid(projectId);

    if (!normalized) {
      return null;
    }

    const raw: JSONObject | null = await GlobalCache.getJSONObject(
      AUTONOMY_PROJECT_OPT_IN_NAMESPACE,
      this.getProjectOptInCacheKey(normalized),
    );

    const parsed: AutonomyProjectOptInConfig | null = parseProjectOptIn(raw);

    if (!parsed || parsed.projectId !== normalized) {
      return null;
    }

    return parsed;
  }

  // Persist explicit repository-level opt-in configuration in GlobalCache.
  @CaptureSpan()
  public static async setRepositoryOptIn(
    config: AutonomyRepositoryOptInConfig,
  ): Promise<void> {
    const projectId: string | null = normalizeUuid(config.projectId);
    const codeRepositoryId: string | null = normalizeUuid(
      config.codeRepositoryId,
    );

    if (!projectId || !codeRepositoryId) {
      throw new Error(
        "Invalid projectId or codeRepositoryId for repository autonomy opt-in configuration.",
      );
    }

    const payload: JSONObject = {
      projectId,
      codeRepositoryId,
      enabled: config.enabled === true,
      ...(config.allowedTaskTypes
        ? { allowedTaskTypes: [...config.allowedTaskTypes] }
        : {}),
      ...(config.allowedBaseBranches
        ? { allowedBaseBranches: [...config.allowedBaseBranches] }
        : {}),
      ...(config.allowMergeIntoDefaultBranchWithCanaryPipeline === true
        ? { allowMergeIntoDefaultBranchWithCanaryPipeline: true }
        : {}),
      ...(config.mergeMethod ? { mergeMethod: config.mergeMethod } : {}),
      ...(typeof config.deleteSourceBranch === "boolean"
        ? { deleteSourceBranch: config.deleteSourceBranch }
        : {}),
      updatedAt:
        config.updatedAt || OneUptimeDate.getCurrentDate().toISOString(),
      ...(config.updatedByUserId
        ? { updatedByUserId: config.updatedByUserId }
        : {}),
    };

    await GlobalCache.setJSON(
      AUTONOMY_REPO_OPT_IN_NAMESPACE,
      this.getRepositoryOptInCacheKey(projectId, codeRepositoryId),
      payload,
      { expiresInSeconds: AUTONOMY_OPT_IN_TTL_SECONDS },
    );
  }

  // Read explicit repository-level opt-in configuration (returns null if unset).
  @CaptureSpan()
  public static async getRepositoryOptIn(
    projectId: ObjectID | string,
    codeRepositoryId: ObjectID | string,
  ): Promise<AutonomyRepositoryOptInConfig | null> {
    const normalizedProjectId: string | null = normalizeUuid(projectId);
    const normalizedRepoId: string | null = normalizeUuid(codeRepositoryId);

    if (!normalizedProjectId || !normalizedRepoId) {
      return null;
    }

    const raw: JSONObject | null = await GlobalCache.getJSONObject(
      AUTONOMY_REPO_OPT_IN_NAMESPACE,
      this.getRepositoryOptInCacheKey(normalizedProjectId, normalizedRepoId),
    );

    const parsed: AutonomyRepositoryOptInConfig | null =
      parseRepositoryOptIn(raw);

    if (
      !parsed ||
      parsed.projectId !== normalizedProjectId ||
      parsed.codeRepositoryId !== normalizedRepoId
    ) {
      return null;
    }

    return parsed;
  }

  /*
   * Immediately records a regression demotion back to Level 2 for a
   * (projectId, codeRepositoryId, taskType) tuple. Writes to both in-process
   * memory and GlobalCache (best-effort on disconnected cache so callers such
   * as FixProductionVerifier.settle never fail).
   */
  @CaptureSpan()
  public static async recordRegressionDemotion(data: {
    projectId: ObjectID | string;
    codeRepositoryId: ObjectID | string;
    taskType: CodeFixTaskType;
    previousLevel?: AutonomyTrustLevel | undefined;
    pullRequestId?: string | undefined;
    pullRequestNumber?: number | undefined;
    productionSummary?: string | undefined;
    reason?: string | undefined;
    now?: Date | undefined;
  }): Promise<AutonomyDemotionRecord> {
    const projectId: string = data.projectId.toString().trim().toLowerCase();
    const codeRepositoryId: string = data.codeRepositoryId
      .toString()
      .trim()
      .toLowerCase();
    const now: Date = data.now || OneUptimeDate.getCurrentDate();

    const record: AutonomyDemotionRecord = {
      projectId,
      codeRepositoryId,
      taskType: data.taskType,
      previousLevel: data.previousLevel ?? AutonomyTrustLevel.AutoMergeCanary,
      demotedToLevel: AutonomyTrustLevel.AutoPullRequestWithCiRepair,
      demotedAt: now.toISOString(),
      reason:
        data.reason ||
        `Instantly demoted to ${AUTONOMY_TRUST_LEVEL_LABELS[AutonomyTrustLevel.AutoPullRequestWithCiRepair]} after production regression${
          data.pullRequestNumber ? ` on PR #${data.pullRequestNumber}` : ""
        }.`,
      ...(data.pullRequestId
        ? { regressedPullRequestId: data.pullRequestId }
        : {}),
      ...(data.pullRequestNumber !== undefined
        ? { regressedPullRequestNumber: data.pullRequestNumber }
        : {}),
      ...(data.productionSummary
        ? { productionSummary: data.productionSummary.slice(0, 500) }
        : {}),
    };

    const cacheKey: string = this.getDemotionCacheKey(
      projectId,
      codeRepositoryId,
      data.taskType,
    );

    this.rememberDemotionInMemory(cacheKey, record);

    const payload: JSONObject = {
      projectId: record.projectId,
      codeRepositoryId: record.codeRepositoryId,
      taskType: record.taskType,
      previousLevel: record.previousLevel,
      demotedToLevel: record.demotedToLevel,
      demotedAt: record.demotedAt,
      reason: record.reason,
      ...(record.regressedPullRequestId
        ? { regressedPullRequestId: record.regressedPullRequestId }
        : {}),
      ...(record.regressedPullRequestNumber !== undefined
        ? { regressedPullRequestNumber: record.regressedPullRequestNumber }
        : {}),
      ...(record.productionSummary
        ? { productionSummary: record.productionSummary }
        : {}),
    };

    try {
      await GlobalCache.setJSON(
        AUTONOMY_DEMOTION_NAMESPACE,
        cacheKey,
        payload,
        {
          expiresInSeconds: AUTONOMY_DEMOTION_TTL_SECONDS,
        },
      );
    } catch (error) {
      if (error instanceof DatabaseNotConnectedException) {
        logger.debug(
          `AutoMergeEligibilityGate: recorded in-memory regression demotion for ${cacheKey} (cache unavailable).`,
        );
      } else {
        logger.warn(
          `AutoMergeEligibilityGate: could not persist regression demotion in cache for ${cacheKey}: ${error}`,
        );
      }
    }

    logger.warn(`AutoMergeEligibilityGate: ${record.reason}`, {
      projectId: record.projectId,
    } as LogAttributes);

    return record;
  }

  /*
   * Non-blocking hook called by FixProductionVerifier.settle whenever a merged
   * OneUptime AI fix pull request transitions to FixProductionStatus.Regressed.
   * Resolves the originating CodeFixTaskType from AIRun and records an instant
   * demotion back to Level 2. Never throws.
   */
  @CaptureSpan()
  public static async recordRegressionDemotionForFix(data: {
    fix: AIAgentTaskPullRequest;
    productionSummary?: string | undefined;
    now?: Date | undefined;
  }): Promise<AutonomyDemotionRecord | null> {
    try {
      const projectId: string | null = normalizeUuid(data.fix.projectId);
      const codeRepositoryId: string | null = normalizeUuid(
        data.fix.codeRepositoryId ||
          data.fix.codeRepository?.id ||
          data.fix.codeRepository?._id,
      );

      if (!projectId || !codeRepositoryId) {
        return null;
      }

      let taskType: CodeFixTaskType = CodeFixTaskType.FixException;

      if (data.fix.aiRunId) {
        try {
          const run: AIRun | null = await AIRunService.findOneById({
            id: data.fix.aiRunId,
            select: {
              _id: true,
              projectId: true,
              codeFixTaskType: true,
            },
            props: { isRoot: true },
          });

          if (
            run &&
            (!run.projectId || normalizeUuid(run.projectId) === projectId)
          ) {
            taskType = CodeFixTaskTypeHelper.fromDatabaseValue(
              run.codeFixTaskType,
            );
          }
        } catch (error) {
          logger.debug(
            `AutoMergeEligibilityGate: could not resolve AIRun taskType for regression demotion of PR ${data.fix.id?.toString()}: ${error}`,
          );
        }
      }

      return await this.recordRegressionDemotion({
        projectId,
        codeRepositoryId,
        taskType,
        pullRequestId: data.fix.id?.toString() || data.fix._id?.toString(),
        pullRequestNumber: data.fix.pullRequestNumber,
        productionSummary: data.productionSummary || data.fix.productionSummary,
        now: data.now,
      });
    } catch (error) {
      logger.error(
        `AutoMergeEligibilityGate: failed to record regression demotion for fix ${data.fix.id?.toString()}: ${error}`,
      );
      return null;
    }
  }

  // Reads the newest active demotion record across GlobalCache and in-memory state.
  @CaptureSpan()
  public static async getActiveDemotion(data: {
    projectId: ObjectID | string;
    codeRepositoryId: ObjectID | string;
    taskType: CodeFixTaskType;
  }): Promise<AutonomyDemotionRecord | null> {
    const projectId: string | null = normalizeUuid(data.projectId);
    const codeRepositoryId: string | null = normalizeUuid(
      data.codeRepositoryId,
    );

    if (!projectId || !codeRepositoryId) {
      return null;
    }

    const cacheKey: string = this.getDemotionCacheKey(
      projectId,
      codeRepositoryId,
      data.taskType,
    );
    const memoryRecord: AutonomyDemotionRecord | null =
      this.demotionMemory.get(cacheKey) || null;

    let cachedRecord: AutonomyDemotionRecord | null = null;

    try {
      const raw: JSONObject | null = await GlobalCache.getJSONObject(
        AUTONOMY_DEMOTION_NAMESPACE,
        cacheKey,
      );
      const parsed: AutonomyDemotionRecord | null = parseDemotionRecord(raw);

      if (
        parsed &&
        parsed.projectId === projectId &&
        parsed.codeRepositoryId === codeRepositoryId &&
        parsed.taskType === data.taskType
      ) {
        cachedRecord = parsed;
      }
    } catch (error) {
      if (!(error instanceof DatabaseNotConnectedException)) {
        throw error;
      }
    }

    if (memoryRecord && cachedRecord) {
      return Date.parse(memoryRecord.demotedAt) >=
        Date.parse(cachedRecord.demotedAt)
        ? memoryRecord
        : cachedRecord;
    }

    return cachedRecord || memoryRecord;
  }

  // Clears a stored demotion record (for tests or explicit admin override).
  @CaptureSpan()
  public static async clearDemotion(data: {
    projectId: ObjectID | string;
    codeRepositoryId: ObjectID | string;
    taskType: CodeFixTaskType;
  }): Promise<void> {
    const cacheKey: string = this.getDemotionCacheKey(
      data.projectId,
      data.codeRepositoryId,
      data.taskType,
    );

    this.demotionMemory.delete(cacheKey);

    try {
      await GlobalCache.deleteKey(AUTONOMY_DEMOTION_NAMESPACE, cacheKey);
    } catch (error) {
      if (!(error instanceof DatabaseNotConnectedException)) {
        logger.warn(
          `AutoMergeEligibilityGate: failed to delete demotion key ${cacheKey}: ${error}`,
        );
      }
    }
  }

  /*
   * Reads real historical AIAgentTaskPullRequest outcomes (joined with AIRun
   * codeFixTaskType) for one (projectId, codeRepositoryId, taskType) tuple
   * within the rolling lookback window. Strictly tenant- and repo-scoped.
   */
  @CaptureSpan()
  public static async readHistoricalOutcomes(data: {
    projectId: ObjectID | string;
    codeRepositoryId: ObjectID | string;
    taskType: CodeFixTaskType;
    lookbackWindowDays?: number | undefined;
    now?: Date | undefined;
  }): Promise<Array<AutonomyTaskOutcomeRecord>> {
    const projectIdStr: string | null = normalizeUuid(data.projectId);
    const repoIdStr: string | null = normalizeUuid(data.codeRepositoryId);

    if (!projectIdStr || !repoIdStr) {
      return [];
    }

    const projectId: ObjectID = new ObjectID(projectIdStr);
    const codeRepositoryId: ObjectID = new ObjectID(repoIdStr);
    const now: Date = data.now || OneUptimeDate.getCurrentDate();
    const lookbackDays: number = Math.max(
      1,
      Math.floor(
        data.lookbackWindowDays ??
          AutonomyTrustScorer.getDefaultThresholds().lookbackWindowDays,
      ),
    );
    const lookbackStart: Date = OneUptimeDate.addRemoveDurationInDays(
      now,
      -lookbackDays,
    );

    const pullRequests: Array<AIAgentTaskPullRequest> =
      await AIAgentTaskPullRequestService.findBy({
        query: {
          projectId,
          codeRepositoryId,
          createdAt: QueryHelper.greaterThanEqualTo(lookbackStart),
        } as never,
        select: {
          _id: true,
          projectId: true,
          codeRepositoryId: true,
          aiRunId: true,
          pullRequestNumber: true,
          pullRequestState: true,
          ciStatus: true,
          productionStatus: true,
          productionStatusAt: true,
          runnerVerificationStatus: true,
          mergedAt: true,
          createdAt: true,
        } as never,
        sort: { createdAt: SortOrder.Descending } as never,
        limit: MAX_HISTORICAL_OUTCOMES_SCAN,
        skip: 0,
        props: { isRoot: true },
      });

    const runIdStrings: Array<string> = [];
    const seenRunIds: Set<string> = new Set<string>();

    for (const pr of pullRequests) {
      if (
        normalizeUuid(pr.projectId) !== projectIdStr ||
        normalizeUuid(pr.codeRepositoryId) !== repoIdStr
      ) {
        continue;
      }

      const runIdStr: string | null = normalizeUuid(pr.aiRunId);

      if (runIdStr && !seenRunIds.has(runIdStr)) {
        seenRunIds.add(runIdStr);
        runIdStrings.push(runIdStr);
      }
    }

    const taskTypeByRunId: Map<string, CodeFixTaskType> = new Map<
      string,
      CodeFixTaskType
    >();

    if (runIdStrings.length > 0) {
      const runs: Array<AIRun> = await AIRunService.findBy({
        query: {
          projectId,
          _id: QueryHelper.any(
            runIdStrings.map((id: string): ObjectID => {
              return new ObjectID(id);
            }),
          ),
        } as never,
        select: {
          _id: true,
          projectId: true,
          codeFixTaskType: true,
        } as never,
        limit: runIdStrings.length,
        skip: 0,
        props: { isRoot: true },
      });

      for (const run of runs) {
        const runId: string | null = normalizeUuid(run.id || run._id);

        if (
          !runId ||
          (run.projectId && normalizeUuid(run.projectId) !== projectIdStr)
        ) {
          continue;
        }

        taskTypeByRunId.set(
          runId,
          CodeFixTaskTypeHelper.fromDatabaseValue(run.codeFixTaskType),
        );
      }
    }

    const outcomes: Array<AutonomyTaskOutcomeRecord> = [];

    for (const pr of pullRequests) {
      if (
        normalizeUuid(pr.projectId) !== projectIdStr ||
        normalizeUuid(pr.codeRepositoryId) !== repoIdStr ||
        !pr.pullRequestState ||
        !pr.createdAt
      ) {
        continue;
      }

      const runIdStr: string | null = normalizeUuid(pr.aiRunId);
      const rowTaskType: CodeFixTaskType = runIdStr
        ? taskTypeByRunId.get(runIdStr) ?? CodeFixTaskType.FixException
        : CodeFixTaskType.FixException;

      if (rowTaskType !== data.taskType) {
        continue;
      }

      outcomes.push({
        pullRequestId: pr.id?.toString() || pr._id?.toString(),
        pullRequestNumber: pr.pullRequestNumber,
        projectId: projectIdStr,
        codeRepositoryId: repoIdStr,
        taskType: rowTaskType,
        pullRequestState: pr.pullRequestState,
        ciStatus: pr.ciStatus ?? null,
        productionStatus: pr.productionStatus ?? null,
        runnerVerificationStatus: pr.runnerVerificationStatus ?? null,
        createdAt: pr.createdAt,
        mergedAt: pr.mergedAt ?? null,
        settledAt: pr.productionStatusAt ?? pr.mergedAt ?? pr.createdAt,
      });
    }

    return outcomes;
  }

  /*
   * Verifies that an AutoMergeApprovalToken was genuinely minted by
   * AutoMergeEligibilityGate for this exact (project, repo, PR, head SHA),
   * has not been tampered with, and has not expired.
   */
  public static verifyApprovalToken(data: {
    token: AutoMergeApprovalToken | null | undefined;
    projectId: ObjectID | string;
    codeRepositoryId: ObjectID | string;
    pullRequestNumber: number;
    expectedHeadSha: string;
    now?: Date | undefined;
  }): AutoMergeApprovalTokenVerification {
    const token: AutoMergeApprovalToken | null | undefined = data.token;

    if (!token || typeof token !== "object") {
      return {
        valid: false,
        reason: "Missing AutoMergeEligibilityGate approval token.",
      };
    }

    const projectId: string | null = normalizeUuid(data.projectId);
    const codeRepositoryId: string | null = normalizeUuid(
      data.codeRepositoryId,
    );
    const expectedSha: string | null =
      AutonomyTrustLevelHelper.normalizeCommitSha(data.expectedHeadSha);

    if (!projectId || !codeRepositoryId || !expectedSha) {
      return {
        valid: false,
        reason:
          "Invalid projectId, codeRepositoryId, or expectedHeadSha supplied for token verification.",
      };
    }

    if (
      typeof token.tokenId !== "string" ||
      !token.tokenId.trim() ||
      typeof token.signature !== "string" ||
      !token.signature.trim() ||
      typeof token.policyAuditRecordId !== "string" ||
      !token.policyAuditRecordId.trim() ||
      typeof token.policyAuditDigest !== "string" ||
      !token.policyAuditDigest.trim() ||
      token.earnedTrustLevel !== AutonomyTrustLevel.AutoMergeCanary
    ) {
      return {
        valid: false,
        reason: "Approval token is malformed or lacks Level 3 policy metadata.",
      };
    }

    const { signature, ...unsigned } = token;
    const recomputed: string = computeTokenSignature(unsigned);

    if (!constantTimeHexEqual(signature, recomputed)) {
      return {
        valid: false,
        reason:
          "Approval token signature verification failed; refusing untrusted decision.",
      };
    }

    const tokenSha: string | null = AutonomyTrustLevelHelper.normalizeCommitSha(
      token.expectedHeadSha,
    );

    if (
      normalizeUuid(token.projectId) !== projectId ||
      normalizeUuid(token.codeRepositoryId) !== codeRepositoryId ||
      token.pullRequestNumber !== Math.floor(data.pullRequestNumber) ||
      !tokenSha ||
      tokenSha !== expectedSha
    ) {
      return {
        valid: false,
        mismatch: true,
        reason:
          "Approval token does not match the target project, repository, pull request, or head commit SHA.",
      };
    }

    const nowMs: number = (
      data.now || OneUptimeDate.getCurrentDate()
    ).getTime();
    const issuedAtMs: number = Date.parse(token.issuedAt);
    const expiresAtMs: number = Date.parse(token.expiresAt);

    if (
      !Number.isFinite(issuedAtMs) ||
      !Number.isFinite(expiresAtMs) ||
      expiresAtMs <= issuedAtMs ||
      nowMs > expiresAtMs
    ) {
      return {
        valid: false,
        expired: true,
        reason:
          "Approval token has expired; re-evaluate AutoMergeEligibilityGate.",
      };
    }

    return { valid: true };
  }

  /*
   * Primary fail-closed gate entry point. Evaluates every prerequisite in order
   * and ONLY mints an HMAC-signed AutoMergeApprovalToken when ALL pass.
   */
  @CaptureSpan()
  public static async evaluate(
    request: AutoMergeEligibilityRequest,
  ): Promise<AutoMergeGateDecision> {
    const now: Date = request?.now || OneUptimeDate.getCurrentDate();
    const evaluatedAt: string = now.toISOString();
    const checks: Array<AutoMergeCheckResult> = [];

    const recordCheck: (check: AutoMergeCheckResult) => void = (
      check: AutoMergeCheckResult,
    ): void => {
      checks.push(check);
    };

    try {
      if (!request || typeof request !== "object") {
        return this.buildDeniedDecision({
          checks: [
            {
              name: "input_validation",
              passed: false,
              code: AutoMergeGateReasonCode.InvalidInput,
              message: "Auto-merge eligibility request must be an object.",
            },
          ],
          trustEvaluation: null,
          sloDeploymentsAllowed: null,
          policyDecision: null,
          policyAuditRecord: null,
          evaluatedAt,
        });
      }

      // 1. Validate core identifiers and commit SHA lock.
      const projectId: string | null = normalizeUuid(request.projectId);
      const codeRepositoryId: string | null = normalizeUuid(
        request.codeRepositoryId,
      );
      const pullRequestNumber: number = Number(request.pullRequestNumber);
      const hasValidPrNumber: boolean =
        Number.isSafeInteger(pullRequestNumber) && pullRequestNumber > 0;
      const hasValidTaskType: boolean =
        typeof request.taskType === "string" &&
        CodeFixTaskTypeHelper.isValidTaskType(request.taskType);

      if (
        !projectId ||
        !codeRepositoryId ||
        !hasValidPrNumber ||
        !hasValidTaskType
      ) {
        recordCheck({
          name: "input_validation",
          passed: false,
          code: AutoMergeGateReasonCode.InvalidInput,
          message:
            "Missing or invalid projectId, codeRepositoryId, pullRequestNumber, or taskType.",
        });

        return this.buildDeniedDecision({
          checks,
          trustEvaluation: null,
          sloDeploymentsAllowed: null,
          policyDecision: null,
          policyAuditRecord: null,
          evaluatedAt,
        });
      }

      // Cross-tenant row validation when DB rows are attached.
      const tenantMismatchReasons: Array<string> = [];

      if (
        request.pullRequestRow?.projectId &&
        normalizeUuid(request.pullRequestRow.projectId) !== projectId
      ) {
        tenantMismatchReasons.push("pull request belongs to another project");
      }

      if (
        request.pullRequestRow?.codeRepositoryId &&
        normalizeUuid(request.pullRequestRow.codeRepositoryId) !==
          codeRepositoryId
      ) {
        tenantMismatchReasons.push(
          "pull request belongs to another repository",
        );
      }

      if (
        request.codeRepositoryRow?.projectId &&
        normalizeUuid(request.codeRepositoryRow.projectId) !== projectId
      ) {
        tenantMismatchReasons.push("repository belongs to another project");
      }

      if (
        request.aiRunRow?.projectId &&
        normalizeUuid(request.aiRunRow.projectId) !== projectId
      ) {
        tenantMismatchReasons.push("AI run belongs to another project");
      }

      if (tenantMismatchReasons.length > 0) {
        recordCheck({
          name: "tenant_isolation",
          passed: false,
          code: AutoMergeGateReasonCode.TenantMismatch,
          message: `Tenant isolation check failed: ${tenantMismatchReasons.join("; ")}.`,
        });

        return this.buildDeniedDecision({
          checks,
          trustEvaluation: null,
          sloDeploymentsAllowed: null,
          policyDecision: null,
          policyAuditRecord: null,
          evaluatedAt,
        });
      }

      recordCheck({
        name: "tenant_isolation",
        passed: true,
        code: AutoMergeGateReasonCode.Approved,
        message: "Tenant and repository ownership validated.",
      });

      const normalizedHeadSha: string | null =
        AutonomyTrustLevelHelper.normalizeCommitSha(request.expectedHeadSha);

      if (!normalizedHeadSha) {
        recordCheck({
          name: "head_sha_lock",
          passed: false,
          code: AutoMergeGateReasonCode.MissingOrInvalidHeadSha,
          message:
            "A full 40- or 64-character hexadecimal expectedHeadSha commit SHA lock is mandatory for auto-merge.",
        });
      } else {
        recordCheck({
          name: "head_sha_lock",
          passed: true,
          code: AutoMergeGateReasonCode.Approved,
          message: `Commit SHA lock validated (${normalizedHeadSha.slice(0, 12)}).`,
        });
      }

      // 2. Pull request state, draft, fork, and authorship checks.
      const isOpen: boolean =
        request.pullRequestState === PullRequestState.Open;
      recordCheck({
        name: "pull_request_open",
        passed: isOpen,
        code: isOpen
          ? AutoMergeGateReasonCode.Approved
          : AutoMergeGateReasonCode.PullRequestNotOpen,
        message: isOpen
          ? "Pull request is open."
          : `Pull request is not open (state: ${String(request.pullRequestState)}).`,
      });

      const isNotDraft: boolean = request.isDraft !== true;
      recordCheck({
        name: "pull_request_not_draft",
        passed: isNotDraft,
        code: isNotDraft
          ? AutoMergeGateReasonCode.Approved
          : AutoMergeGateReasonCode.PullRequestIsDraft,
        message: isNotDraft
          ? "Pull request is ready for review (not draft)."
          : "Draft pull requests are never eligible for auto-merge.",
      });

      const isNotFork: boolean = request.isFromFork !== true;
      recordCheck({
        name: "pull_request_not_fork",
        passed: isNotFork,
        code: isNotFork
          ? AutoMergeGateReasonCode.Approved
          : AutoMergeGateReasonCode.PullRequestFromFork,
        message: isNotFork
          ? "Pull request originates from an internal repository branch."
          : "Pull requests from forks are never eligible for auto-merge.",
      });

      const isOneUptimeAuthored: boolean =
        request.isOneUptimeAuthored !== false;
      recordCheck({
        name: "oneuptime_authored",
        passed: isOneUptimeAuthored,
        code: isOneUptimeAuthored
          ? AutoMergeGateReasonCode.Approved
          : AutoMergeGateReasonCode.NotOneUptimeAuthored,
        message: isOneUptimeAuthored
          ? "Pull request is OneUptime-authored."
          : "Only OneUptime-authored pull requests may be auto-merged.",
      });

      // 3. Project AI master kill switch & repository kill switch.
      let projectEnableAi: boolean | null | undefined = request.projectEnableAi;
      let repoMaxOpenFixPrs: number | null | undefined =
        request.repositoryMaxOpenFixPullRequests ??
        request.codeRepositoryRow?.maxOpenFixPullRequests;

      if (projectEnableAi === undefined && PostgresAppInstance.isConnected()) {
        try {
          const projectRow: Project | null = await ProjectService.findOneById({
            id: new ObjectID(projectId),
            select: { _id: true, enableAi: true },
            props: { isRoot: true },
          });
          projectEnableAi = projectRow ? projectRow.enableAi !== false : false;
        } catch {
          // Fail closed if project kill switch cannot be verified.
          projectEnableAi = false;
        }
      }

      const aiEnabled: boolean = projectEnableAi !== false;
      recordCheck({
        name: "project_ai_enabled",
        passed: aiEnabled,
        code: aiEnabled
          ? AutoMergeGateReasonCode.Approved
          : AutoMergeGateReasonCode.ProjectAiDisabled,
        message: aiEnabled
          ? "Project AI is enabled."
          : "AI is disabled for this project or could not be verified.",
      });

      if (
        repoMaxOpenFixPrs === undefined &&
        PostgresAppInstance.isConnected()
      ) {
        try {
          const repoRow: CodeRepository | null =
            await CodeRepositoryService.findOneBy({
              query: {
                _id: codeRepositoryId,
                projectId: new ObjectID(projectId),
              },
              select: { _id: true, maxOpenFixPullRequests: true },
              props: { isRoot: true },
            });
          repoMaxOpenFixPrs = repoRow?.maxOpenFixPullRequests;
        } catch {
          // Fail closed if repository state cannot be verified.
          repoMaxOpenFixPrs = 0;
        }
      }

      const repoActive: boolean =
        repoMaxOpenFixPrs === null ||
        repoMaxOpenFixPrs === undefined ||
        repoMaxOpenFixPrs > 0;
      recordCheck({
        name: "repository_active",
        passed: repoActive,
        code: repoActive
          ? AutoMergeGateReasonCode.Approved
          : AutoMergeGateReasonCode.RepositoryDisabled,
        message: repoActive
          ? "Repository allows automated AI pull request work."
          : "Repository disables AI pull requests (maxOpenFixPullRequests <= 0).",
      });

      // 4. Explicit project-level AND repository-level opt-in (strictly fail-closed).
      const optInState: ResolvedOptInState = await this.resolveOptInState({
        projectId,
        codeRepositoryId,
        projectOptInOverride: request.projectOptIn,
        repositoryOptInOverride: request.repositoryOptIn,
      });

      const projectOptedIn: boolean = Boolean(
        !optInState.error &&
          optInState.projectOptIn &&
          optInState.projectOptIn.enabled === true &&
          normalizeUuid(optInState.projectOptIn.projectId) === projectId,
      );
      recordCheck({
        name: "project_opt_in",
        passed: projectOptedIn,
        code: projectOptedIn
          ? AutoMergeGateReasonCode.Approved
          : AutoMergeGateReasonCode.ProjectNotOptedIn,
        message: projectOptedIn
          ? "Project explicitly opted in to policy-gated auto-merge."
          : optInState.error
            ? `Project auto-merge opt-in could not be verified: ${optInState.error}`
            : "Project has not explicitly opted in to Level 3 policy-gated auto-merge.",
      });

      const repositoryOptedIn: boolean = Boolean(
        !optInState.error &&
          optInState.repositoryOptIn &&
          optInState.repositoryOptIn.enabled === true &&
          normalizeUuid(optInState.repositoryOptIn.projectId) === projectId &&
          normalizeUuid(optInState.repositoryOptIn.codeRepositoryId) ===
            codeRepositoryId,
      );
      recordCheck({
        name: "repository_opt_in",
        passed: repositoryOptedIn,
        code: repositoryOptedIn
          ? AutoMergeGateReasonCode.Approved
          : AutoMergeGateReasonCode.RepositoryNotOptedIn,
        message: repositoryOptedIn
          ? "Repository explicitly opted in to policy-gated auto-merge."
          : optInState.error
            ? `Repository auto-merge opt-in could not be verified: ${optInState.error}`
            : "Repository has not explicitly opted in to Level 3 policy-gated auto-merge.",
      });

      // 5. Allowlisted low-risk task type & target base branch check.
      const effectiveAllowlist: Array<CodeFixTaskType> = intersectAllowlists(
        optInState.projectOptIn?.allowedTaskTypes,
        optInState.repositoryOptIn?.allowedTaskTypes,
      );
      const taskTypeAllowlisted: boolean =
        AutonomyTrustScorer.isAllowlistedTaskType(
          request.taskType,
          effectiveAllowlist,
        );
      recordCheck({
        name: "task_type_allowlisted",
        passed: taskTypeAllowlisted,
        code: taskTypeAllowlisted
          ? AutoMergeGateReasonCode.Approved
          : AutoMergeGateReasonCode.TaskTypeNotAllowlisted,
        message: taskTypeAllowlisted
          ? `Task type ${request.taskType} is allowlisted for low-risk auto-merge.`
          : `Task type ${request.taskType} is not allowlisted for Level 3 policy-gated auto-merge.`,
      });

      const baseBranchName: string = (request.baseRefName || "").trim();
      const headBranchName: string = (request.headRefName || "").trim();
      const allowedBaseBranches: Array<string> | undefined =
        optInState.repositoryOptIn?.allowedBaseBranches;
      const baseBranchAllowed: boolean =
        Boolean(baseBranchName) &&
        Boolean(headBranchName) &&
        headBranchName.toLowerCase() !== baseBranchName.toLowerCase() &&
        (!allowedBaseBranches ||
          allowedBaseBranches.length === 0 ||
          allowedBaseBranches.some((branch: string): boolean => {
            return branch.trim().toLowerCase() === baseBranchName.toLowerCase();
          }));

      recordCheck({
        name: "base_branch_allowed",
        passed: baseBranchAllowed,
        code: baseBranchAllowed
          ? AutoMergeGateReasonCode.Approved
          : AutoMergeGateReasonCode.BaseBranchNotAllowed,
        message: baseBranchAllowed
          ? `Target base branch "${baseBranchName}" is valid for auto-merge.`
          : `Target base branch "${baseBranchName || "(empty)"}" is not permitted for auto-merge.`,
      });

      // 6. Private record fencing (private incidents, private alerts, security cases).
      const privateCheck: AutoMergeCheckResult =
        await this.evaluatePrivateRecordFence({
          projectId,
          request,
        });
      recordCheck(privateCheck);

      // 7. Earned Level 3 trust & instant regression demotion lock.
      const demotionState: ResolvedDemotionState =
        await this.resolveActiveDemotion({
          projectId,
          codeRepositoryId,
          taskType: request.taskType,
          override: request.activeDemotion,
        });

      let trustEvaluation: AutonomyTrustEvaluation | null = null;

      if (demotionState.error) {
        recordCheck({
          name: "regression_demotion_lock",
          passed: false,
          code: AutoMergeGateReasonCode.ActiveRegressionDemotion,
          message: `Regression demotion state could not be verified; failing closed: ${demotionState.error}`,
        });
      } else {
        let outcomes: ReadonlyArray<AutonomyTaskOutcomeRecord>;

        if (request.outcomes !== undefined) {
          outcomes = request.outcomes;
        } else {
          outcomes = await this.readHistoricalOutcomes({
            projectId,
            codeRepositoryId,
            taskType: request.taskType,
            lookbackWindowDays: request.thresholds?.lookbackWindowDays,
            now,
          });
        }

        trustEvaluation = AutonomyTrustScorer.score({
          projectId,
          codeRepositoryId,
          taskType: request.taskType,
          outcomes,
          activeDemotion: demotionState.demotion,
          allowedTaskTypes: effectiveAllowlist,
          thresholds: request.thresholds,
          now,
        });

        const noDemotionLock: boolean = !trustEvaluation.isDemoted;
        recordCheck({
          name: "regression_demotion_lock",
          passed: noDemotionLock,
          code: noDemotionLock
            ? AutoMergeGateReasonCode.Approved
            : AutoMergeGateReasonCode.ActiveRegressionDemotion,
          message: noDemotionLock
            ? "No active post-regression demotion lock."
            : trustEvaluation.activeDemotion?.reason ||
              "Trust is currently demoted to Level 2 following a production regression.",
        });

        const hasLevel3Trust: boolean =
          trustEvaluation.earnedLevel >= AutonomyTrustLevel.AutoMergeCanary;
        recordCheck({
          name: "earned_trust_level",
          passed: hasLevel3Trust,
          code: hasLevel3Trust
            ? AutoMergeGateReasonCode.Approved
            : AutoMergeGateReasonCode.InsufficientTrustLevel,
          message: hasLevel3Trust
            ? `Earned ${trustEvaluation.earnedLevelLabel} (${trustEvaluation.metrics.decidedPullRequests} decided PRs, ${trustEvaluation.metrics.zeroRegressionStreak} consecutive verified).`
            : `Earned trust is ${trustEvaluation.earnedLevelLabel}; Level 3 is required (${trustEvaluation.blockingReasons[0] || "thresholds not yet met"}).`,
        });
      }

      // 8. Strictly green CI check.
      const ciStatus: FixPullRequestCiStatus | null | undefined =
        request.ciStatus !== undefined
          ? request.ciStatus
          : request.pullRequestRow?.ciStatus;
      const ciGreen: boolean = ciStatus === FixPullRequestCiStatus.Green;
      recordCheck({
        name: "ci_green",
        passed: ciGreen,
        code: ciGreen
          ? AutoMergeGateReasonCode.Approved
          : AutoMergeGateReasonCode.CiNotGreen,
        message: ciGreen
          ? "Repository CI status is strictly Green."
          : `Repository CI status must be Green for auto-merge (observed: ${String(ciStatus ?? "none")}).`,
      });

      // 9. Passing ProductionReview check with zero sensitive-data leaks.
      const productionReview: ProductionReviewReport | null =
        request.productionReview !== undefined
          ? request.productionReview
          : await this.readLatestProductionReview({
              projectId,
              codeRepositoryId,
              pullRequestNumber,
            });
      const productionReviewChecks: Array<AutoMergeCheckResult> =
        this.evaluateProductionReviewChecks({
          report: productionReview,
          expectedHeadSha: normalizedHeadSha,
        });
      for (const check of productionReviewChecks) {
        recordCheck(check);
      }

      // 10. Passing BuildVerification / Red-to-Green verification check.
      const verificationCheck: AutoMergeCheckResult =
        this.evaluateBuildAndReproductionCheck({
          taskType: request.taskType,
          runnerVerificationStatus:
            request.runnerVerificationStatus !== undefined
              ? request.runnerVerificationStatus
              : request.pullRequestRow?.runnerVerificationStatus,
          reproductionEvidence:
            request.reproductionEvidence !== undefined
              ? request.reproductionEvidence
              : request.pullRequestRow?.productionBaseline?.reproduction,
        });
      recordCheck(verificationCheck);

      // 11. SLO deploymentsAllowed === true via SloBudgetPolicyCheck (fail-closed).
      const sloCheckOutcome: {
        check: AutoMergeCheckResult;
        deploymentsAllowed: boolean | null;
      } = await this.evaluateSloDeploymentsGate({
        projectId,
        codeRepositoryId,
        serviceIds: request.serviceIds,
        sloCheckOverride: request.sloCheckResult,
      });
      recordCheck(sloCheckOutcome.check);

      // 12. G1 PolicyGatewayService approval.
      const allowDefaultBranchMerge: boolean =
        optInState.repositoryOptIn
          ?.allowMergeIntoDefaultBranchWithCanaryPipeline === true;
      const policyOutcome: {
        check: AutoMergeCheckResult;
        decision: PolicyEvaluationDecision | null;
        auditRecord: PolicyAuditRecord | null;
      } = await this.evaluatePolicyGateway({
        projectId,
        codeRepositoryId,
        pullRequestNumber,
        expectedHeadSha: normalizedHeadSha || "",
        taskType: request.taskType,
        headRefName: headBranchName,
        baseRefName: baseBranchName,
        repositoryMainBranchName: request.repositoryMainBranchName,
        repositoryFullName: request.repositoryFullName,
        isBaseBranchProtected: request.isBaseBranchProtected,
        allowDefaultBranchMerge,
        changedFilePaths: request.changedFilePaths,
        serviceIds: request.serviceIds,
        targetEnvironment: request.targetEnvironment || "canary",
        earnedTrustLevel:
          trustEvaluation?.earnedLevel ?? AutonomyTrustLevel.Manual,
        correlationId:
          request.pullRequestId || `${codeRepositoryId}#${pullRequestNumber}`,
        policyContext: request.policyContext,
        now,
      });
      recordCheck(policyOutcome.check);

      const allPassed: boolean = checks.every(
        (check: AutoMergeCheckResult): boolean => {
          return check.passed;
        },
      );

      if (
        !allPassed ||
        !normalizedHeadSha ||
        !trustEvaluation ||
        !policyOutcome.decision ||
        !policyOutcome.auditRecord
      ) {
        return this.buildDeniedDecision({
          checks,
          trustEvaluation,
          sloDeploymentsAllowed: sloCheckOutcome.deploymentsAllowed,
          policyDecision: policyOutcome.decision,
          policyAuditRecord: policyOutcome.auditRecord,
          evaluatedAt,
        });
      }

      const approvalToken: AutoMergeApprovalToken = this.mintApprovalToken({
        projectId,
        codeRepositoryId,
        pullRequestNumber,
        expectedHeadSha: normalizedHeadSha,
        baseBranchName,
        taskType: request.taskType,
        earnedTrustLevel: trustEvaluation.earnedLevel,
        policyAuditRecordId: policyOutcome.auditRecord.recordId,
        policyAuditDigest: policyOutcome.auditRecord.digest,
        now,
      });

      return {
        allowed: true,
        failClosed: false,
        reasonCode: AutoMergeGateReasonCode.Approved,
        reasonCodes: [AutoMergeGateReasonCode.Approved],
        summary: `Auto-merge into "${baseBranchName}" approved for PR #${pullRequestNumber} (${request.taskType}, ${trustEvaluation.earnedLevelLabel}).`,
        checks,
        trustEvaluation,
        sloDeploymentsAllowed: sloCheckOutcome.deploymentsAllowed,
        policyDecision: policyOutcome.decision,
        policyAuditRecord: policyOutcome.auditRecord,
        approvalToken,
        evaluatedAt,
      };
    } catch (error) {
      const errorText: string =
        error instanceof Error ? error.message : String(error);

      logger.error(
        `AutoMergeEligibilityGate: unexpected error while evaluating eligibility; failing closed: ${errorText}`,
      );

      checks.push({
        name: "gate_execution",
        passed: false,
        code: AutoMergeGateReasonCode.GateEvaluationError,
        message: `Auto-merge eligibility gate failed closed due to an internal evaluation error: ${errorText}`,
      });

      return this.buildDeniedDecision({
        checks,
        trustEvaluation: null,
        sloDeploymentsAllowed: null,
        policyDecision: null,
        policyAuditRecord: null,
        evaluatedAt,
      });
    }
  }

  private static rememberDemotionInMemory(
    cacheKey: string,
    record: AutonomyDemotionRecord,
  ): void {
    this.demotionMemory.set(cacheKey, record);

    if (this.demotionMemory.size > MAX_IN_MEMORY_DEMOTIONS) {
      const oldestKey: string | undefined = this.demotionMemory.oldestKey();

      if (oldestKey !== undefined) {
        this.demotionMemory.delete(oldestKey);
      }
    }
  }

  private static async resolveOptInState(data: {
    projectId: string;
    codeRepositoryId: string;
    projectOptInOverride?: AutonomyProjectOptInConfig | null | undefined;
    repositoryOptInOverride?: AutonomyRepositoryOptInConfig | null | undefined;
  }): Promise<ResolvedOptInState> {
    try {
      const projectOptIn: AutonomyProjectOptInConfig | null =
        data.projectOptInOverride !== undefined
          ? data.projectOptInOverride
          : await this.getProjectOptIn(data.projectId);

      const repositoryOptIn: AutonomyRepositoryOptInConfig | null =
        data.repositoryOptInOverride !== undefined
          ? data.repositoryOptInOverride
          : await this.getRepositoryOptIn(
              data.projectId,
              data.codeRepositoryId,
            );

      return { projectOptIn, repositoryOptIn };
    } catch (error) {
      return {
        projectOptIn: null,
        repositoryOptIn: null,
        error: error instanceof Error ? error.message : String(error),
      };
    }
  }

  private static async resolveActiveDemotion(data: {
    projectId: string;
    codeRepositoryId: string;
    taskType: CodeFixTaskType;
    override?: AutonomyDemotionRecord | null | undefined;
  }): Promise<ResolvedDemotionState> {
    if (data.override !== undefined) {
      return { demotion: data.override };
    }

    try {
      const demotion: AutonomyDemotionRecord | null =
        await this.getActiveDemotion({
          projectId: data.projectId,
          codeRepositoryId: data.codeRepositoryId,
          taskType: data.taskType,
        });

      return { demotion };
    } catch (error) {
      return {
        demotion: null,
        error: error instanceof Error ? error.message : String(error),
      };
    }
  }

  private static async evaluatePrivateRecordFence(data: {
    projectId: string;
    request: AutoMergeEligibilityRequest;
  }): Promise<AutoMergeCheckResult> {
    const { projectId, request } = data;

    if (request.hasPrivateRecord === true) {
      return {
        name: "private_record_fence",
        passed: false,
        code: AutoMergeGateReasonCode.PrivateRecordFenced,
        message:
          "Pull request is associated with a private record and cannot be auto-merged.",
      };
    }

    const securityCaseId: string | null = normalizeUuid(
      request.securityCaseId ||
        request.pullRequestRow?.securityCaseId ||
        request.aiRunRow?.triggeredBySecurityCaseId,
    );

    if (securityCaseId) {
      return {
        name: "private_record_fence",
        passed: false,
        code: AutoMergeGateReasonCode.PrivateRecordFenced,
        message:
          "Pull requests linked to security cases are fenced from autonomous auto-merge.",
      };
    }

    const carried: CarriedRecordIds = CarriedRecords.merge(
      CarriedRecords.of({
        incidentIds: [
          ...(request.carriedIncidentIds || []),
          ...(request.triggeredByIncidentId
            ? [request.triggeredByIncidentId]
            : []),
          ...(request.aiRunRow?.triggeredByIncidentId
            ? [request.aiRunRow.triggeredByIncidentId]
            : []),
        ],
        alertIds: [
          ...(request.carriedAlertIds || []),
          ...(request.triggeredByAlertId ? [request.triggeredByAlertId] : []),
          ...(request.aiRunRow?.triggeredByAlertId
            ? [request.aiRunRow.triggeredByAlertId]
            : []),
        ],
      }),
      CarriedRecords.ofRow(request.pullRequestRow),
      CarriedRecords.ofRow(request.aiRunRow),
    );

    if (CarriedRecords.isNone(carried)) {
      return {
        name: "private_record_fence",
        passed: true,
        code: AutoMergeGateReasonCode.Approved,
        message: "Pull request carries no private incidents or alerts.",
      };
    }

    if (request.hasPrivateRecord === false) {
      return {
        name: "private_record_fence",
        passed: true,
        code: AutoMergeGateReasonCode.Approved,
        message: "Carried incidents and alerts verified non-private.",
      };
    }

    if (
      carried.incidentIds.length > MAX_CARRIED_RECORDS_CHECK ||
      carried.alertIds.length > MAX_CARRIED_RECORDS_CHECK
    ) {
      return {
        name: "private_record_fence",
        passed: false,
        code: AutoMergeGateReasonCode.PrivateRecordFenced,
        message:
          "Pull request carries too many incidents or alerts to verify privacy bounds; failing closed.",
      };
    }

    try {
      const projectObjectId: ObjectID = new ObjectID(projectId);

      if (carried.incidentIds.length > 0) {
        const incidents: Array<Incident> = await IncidentService.findBy({
          query: {
            projectId: projectObjectId,
            _id: QueryHelper.any(
              carried.incidentIds.map((id: string): ObjectID => {
                return new ObjectID(id);
              }),
            ),
          },
          select: { _id: true, projectId: true, isPrivate: true },
          limit: carried.incidentIds.length,
          skip: 0,
          props: { isRoot: true },
        });

        const foundIds: Set<string> = new Set<string>();

        for (const incident of incidents) {
          const id: string | null = normalizeUuid(incident.id || incident._id);

          if (
            !id ||
            (incident.projectId &&
              normalizeUuid(incident.projectId) !== projectId)
          ) {
            continue;
          }

          if (incident.isPrivate === true) {
            return {
              name: "private_record_fence",
              passed: false,
              code: AutoMergeGateReasonCode.PrivateRecordFenced,
              message:
                "Pull request carries or references a private incident and is fenced from auto-merge.",
            };
          }

          foundIds.add(id);
        }

        if (foundIds.size !== carried.incidentIds.length) {
          return {
            name: "private_record_fence",
            passed: false,
            code: AutoMergeGateReasonCode.PrivateRecordFenced,
            message:
              "One or more carried incidents could not be verified in this project; failing closed.",
          };
        }
      }

      if (carried.alertIds.length > 0) {
        const alerts: Array<Alert> = await AlertService.findBy({
          query: {
            projectId: projectObjectId,
            _id: QueryHelper.any(
              carried.alertIds.map((id: string): ObjectID => {
                return new ObjectID(id);
              }),
            ),
          },
          select: { _id: true, projectId: true, isPrivate: true },
          limit: carried.alertIds.length,
          skip: 0,
          props: { isRoot: true },
        });

        const foundIds: Set<string> = new Set<string>();

        for (const alert of alerts) {
          const id: string | null = normalizeUuid(alert.id || alert._id);

          if (
            !id ||
            (alert.projectId && normalizeUuid(alert.projectId) !== projectId)
          ) {
            continue;
          }

          if (alert.isPrivate === true) {
            return {
              name: "private_record_fence",
              passed: false,
              code: AutoMergeGateReasonCode.PrivateRecordFenced,
              message:
                "Pull request carries or references a private alert and is fenced from auto-merge.",
            };
          }

          foundIds.add(id);
        }

        if (foundIds.size !== carried.alertIds.length) {
          return {
            name: "private_record_fence",
            passed: false,
            code: AutoMergeGateReasonCode.PrivateRecordFenced,
            message:
              "One or more carried alerts could not be verified in this project; failing closed.",
          };
        }
      }

      return {
        name: "private_record_fence",
        passed: true,
        code: AutoMergeGateReasonCode.Approved,
        message: "All carried incidents and alerts verified non-private.",
      };
    } catch (error) {
      return {
        name: "private_record_fence",
        passed: false,
        code: AutoMergeGateReasonCode.PrivateRecordFenced,
        message: `Could not verify privacy status of carried records; failing closed: ${
          error instanceof Error ? error.message : String(error)
        }`,
      };
    }
  }

  private static async readLatestProductionReview(data: {
    projectId: string;
    codeRepositoryId: string;
    pullRequestNumber: number;
  }): Promise<ProductionReviewReport | null> {
    if (!PostgresAppInstance.isConnected()) {
      return null;
    }

    try {
      const runs: Array<AIRun> = await AIRunService.findBy({
        query: {
          projectId: new ObjectID(data.projectId),
          runType: AIRunType.CodeFix,
          codeFixTaskType: CodeFixTaskType.GitHubPullRequestProductionReview,
          codeRepositoryId: new ObjectID(data.codeRepositoryId),
        } as never,
        select: {
          _id: true,
          projectId: true,
          taskOutcome: true,
          createdAt: true,
        } as never,
        sort: { createdAt: SortOrder.Descending } as never,
        limit: MAX_PRODUCTION_REVIEW_RUNS_SCAN,
        skip: 0,
        props: { isRoot: true },
      });

      for (const run of runs) {
        if (run.projectId && normalizeUuid(run.projectId) !== data.projectId) {
          continue;
        }

        const report: ProductionReviewReport | undefined =
          run.taskOutcome?.productionReview;

        if (
          report &&
          report.pullRequest?.number === Math.floor(data.pullRequestNumber)
        ) {
          return report;
        }
      }

      return null;
    } catch (error) {
      logger.warn(
        `AutoMergeEligibilityGate: failed to read ProductionReview for PR #${data.pullRequestNumber}: ${error}`,
      );
      return null;
    }
  }

  private static evaluateProductionReviewChecks(data: {
    report: ProductionReviewReport | null;
    expectedHeadSha: string | null;
  }): Array<AutoMergeCheckResult> {
    const { report, expectedHeadSha } = data;

    if (!report) {
      return [
        {
          name: "production_review",
          passed: false,
          code: AutoMergeGateReasonCode.ProductionReviewMissing,
          message:
            "A passing ProductionReview report for the current head commit is required before auto-merge.",
        },
      ];
    }

    const checks: Array<AutoMergeCheckResult> = [];

    if (report.pullRequest?.isFromFork === true) {
      checks.push({
        name: "production_review_not_fork",
        passed: false,
        code: AutoMergeGateReasonCode.PullRequestFromFork,
        message: "ProductionReview indicates the pull request is from a fork.",
      });
    }

    const reviewSha: string | null =
      AutonomyTrustLevelHelper.normalizeCommitSha(report.pullRequest?.headSha);
    const shaMatches: boolean = Boolean(
      expectedHeadSha && reviewSha && reviewSha === expectedHeadSha,
    );
    checks.push({
      name: "production_review_sha",
      passed: shaMatches,
      code: shaMatches
        ? AutoMergeGateReasonCode.Approved
        : AutoMergeGateReasonCode.ProductionReviewStaleSha,
      message: shaMatches
        ? `ProductionReview matches head commit ${reviewSha!.slice(0, 12)}.`
        : `ProductionReview head SHA (${reviewSha || "missing"}) does not match expectedHeadSha (${expectedHeadSha || "invalid"}).`,
    });

    const unreadSections: Array<ProductionReviewSection> = Array.isArray(
      report.unreadSections,
    )
      ? report.unreadSections
      : [];
    const sensitiveDataScanned: boolean = !unreadSections.includes(
      ProductionReviewSection.SensitiveData,
    );
    checks.push({
      name: "production_review_sensitive_data_scanned",
      passed: sensitiveDataScanned,
      code: sensitiveDataScanned
        ? AutoMergeGateReasonCode.Approved
        : AutoMergeGateReasonCode.ProductionReviewIncomplete,
      message: sensitiveDataScanned
        ? "ProductionReview completed the SensitiveData scan."
        : "ProductionReview could not complete the SensitiveData scan; failing closed.",
    });

    const leakPointsCount: number = ProductionReviewSensitiveDataUtil.getPoints(
      report.sensitiveData,
    ).length;
    const extraLeaksCount: number = Math.max(
      0,
      report.sensitiveData?.moreCount ?? 0,
    );
    const failsLeakCheck: boolean =
      ProductionReviewSensitiveDataUtil.failsCheck(report.sensitiveData);
    const zeroSensitiveLeaks: boolean =
      leakPointsCount === 0 && extraLeaksCount === 0 && !failsLeakCheck;

    checks.push({
      name: "production_review_zero_leaks",
      passed: zeroSensitiveLeaks,
      code: zeroSensitiveLeaks
        ? AutoMergeGateReasonCode.Approved
        : AutoMergeGateReasonCode.ProductionReviewSensitiveDataLeak,
      message: zeroSensitiveLeaks
        ? "ProductionReview found zero sensitive-data leaks."
        : `ProductionReview detected ${leakPointsCount + extraLeaksCount} sensitive-data leak finding(s); auto-merge denied.`,
    });

    const sloFrozenInReview: boolean = Boolean(
      report.sloErrorBudget &&
        (report.sloErrorBudget.isFrozen === true ||
          report.sloErrorBudget.deploymentsAllowed === false),
    );
    checks.push({
      name: "production_review_slo_clear",
      passed: !sloFrozenInReview,
      code: !sloFrozenInReview
        ? AutoMergeGateReasonCode.Approved
        : AutoMergeGateReasonCode.ProductionReviewSloFrozen,
      message: !sloFrozenInReview
        ? "ProductionReview reports no SLO deploy freeze."
        : "ProductionReview flagged an active SLO deploy freeze; auto-merge denied.",
    });

    return checks;
  }

  private static evaluateBuildAndReproductionCheck(data: {
    taskType: CodeFixTaskType;
    runnerVerificationStatus?: FixVerificationStatus | null | undefined;
    reproductionEvidence?: FixReproductionEvidence | null | undefined;
  }): AutoMergeCheckResult {
    const { taskType, runnerVerificationStatus, reproductionEvidence } = data;

    if (runnerVerificationStatus === FixVerificationStatus.Failed) {
      return {
        name: "build_and_reproduction_verification",
        passed: false,
        code: AutoMergeGateReasonCode.BuildVerificationFailed,
        message: "Runner build/test verification failed; auto-merge denied.",
      };
    }

    if (reproductionEvidence) {
      if (reproductionEvidence.status === FixReproductionStatus.NotReproduced) {
        return {
          name: "build_and_reproduction_verification",
          passed: false,
          code: AutoMergeGateReasonCode.RedToGreenVerificationFailed,
          message:
            "Red-to-Green reproduction verification failed (NotReproduced); auto-merge denied.",
        };
      }

      if (
        reproductionEvidence.testWeakeningCheck &&
        reproductionEvidence.testWeakeningCheck.passed !== true
      ) {
        return {
          name: "build_and_reproduction_verification",
          passed: false,
          code: AutoMergeGateReasonCode.RedToGreenVerificationFailed,
          message:
            "Red-to-Green test-weakening check failed; auto-merge denied.",
        };
      }

      if (
        reproductionEvidence.baseBranchCheck?.ran === true &&
        reproductionEvidence.baseBranchCheck.failedOnBase !== true
      ) {
        return {
          name: "build_and_reproduction_verification",
          passed: false,
          code: AutoMergeGateReasonCode.RedToGreenVerificationFailed,
          message:
            "Reproduction test did not fail on unmodified base code; auto-merge denied.",
        };
      }

      if (
        reproductionEvidence.status ===
          FixReproductionStatus.VerifiedRedToGreen &&
        (reproductionEvidence.redPhase?.confirmed === false ||
          reproductionEvidence.greenPhase?.confirmed === false)
      ) {
        return {
          name: "build_and_reproduction_verification",
          passed: false,
          code: AutoMergeGateReasonCode.RedToGreenVerificationFailed,
          message:
            "Red-to-Green verification phases are not both confirmed; auto-merge denied.",
        };
      }
    }

    const buildPassed: boolean =
      runnerVerificationStatus === FixVerificationStatus.Passed;
    const redToGreenPassed: boolean =
      reproductionEvidence?.status === FixReproductionStatus.VerifiedRedToGreen;

    if (AutonomyTrustLevelHelper.requiresRedToGreenForAutoMerge(taskType)) {
      if (!redToGreenPassed) {
        return {
          name: "build_and_reproduction_verification",
          passed: false,
          code: AutoMergeGateReasonCode.RedToGreenVerificationFailed,
          message: `Task type ${taskType} requires VerifiedRedToGreen reproduction evidence before auto-merge.`,
        };
      }

      return {
        name: "build_and_reproduction_verification",
        passed: true,
        code: AutoMergeGateReasonCode.Approved,
        message: buildPassed
          ? "BuildVerification passed and VerifiedRedToGreen reproduction check confirmed."
          : "VerifiedRedToGreen reproduction check confirmed.",
      };
    }

    if (!buildPassed && !redToGreenPassed) {
      return {
        name: "build_and_reproduction_verification",
        passed: false,
        code: AutoMergeGateReasonCode.VerificationMissing,
        message:
          "Neither BuildVerification (Passed) nor Red-to-Green reproduction verification (VerifiedRedToGreen) passed; failing closed.",
      };
    }

    return {
      name: "build_and_reproduction_verification",
      passed: true,
      code: AutoMergeGateReasonCode.Approved,
      message:
        buildPassed && redToGreenPassed
          ? "BuildVerification passed and VerifiedRedToGreen confirmed."
          : buildPassed
            ? "BuildVerification passed."
            : "VerifiedRedToGreen reproduction check confirmed.",
    };
  }

  private static async evaluateSloDeploymentsGate(data: {
    projectId: string;
    codeRepositoryId: string;
    serviceIds?: Array<string> | undefined;
    sloCheckOverride?: SloErrorBudgetCheckResult | undefined;
  }): Promise<{
    check: AutoMergeCheckResult;
    deploymentsAllowed: boolean | null;
  }> {
    let result: SloErrorBudgetCheckResult;

    try {
      if (data.sloCheckOverride !== undefined) {
        result = data.sloCheckOverride;
      } else if (data.serviceIds && data.serviceIds.length > 0) {
        result = await SloBudgetPolicyCheck.checkForServices(
          data.projectId,
          data.serviceIds,
        );
      } else {
        result = await SloBudgetPolicyCheck.checkForRepository(
          data.projectId,
          data.codeRepositoryId,
        );
      }
    } catch (error) {
      return {
        deploymentsAllowed: null,
        check: {
          name: "slo_deployments_allowed",
          passed: false,
          code: AutoMergeGateReasonCode.SloCheckUnavailable,
          message: `SLO error-budget check threw an error; failing closed: ${
            error instanceof Error ? error.message : String(error)
          }`,
        },
      };
    }

    if (result.checkError || result.skippedBecauseDisconnected === true) {
      return {
        deploymentsAllowed: null,
        check: {
          name: "slo_deployments_allowed",
          passed: false,
          code: AutoMergeGateReasonCode.SloCheckUnavailable,
          message: result.checkError
            ? `SLO error-budget state could not be verified: ${result.checkError}`
            : "SLO error-budget state could not be verified (database disconnected); failing closed.",
        },
      };
    }

    const allowed: boolean =
      result.deploymentsAllowed === true && result.isFrozen !== true;

    return {
      deploymentsAllowed: allowed,
      check: {
        name: "slo_deployments_allowed",
        passed: allowed,
        code: allowed
          ? AutoMergeGateReasonCode.Approved
          : AutoMergeGateReasonCode.SloDeploymentsNotAllowed,
        message: allowed
          ? "SLO error-budget gate confirms deploymentsAllowed === true."
          : `SLO error-budget gate blocks deployments (${
              result.frozenSlos.length > 0
                ? result.frozenSlos
                    .map((s: { sloName: string }): string => {
                      return s.sloName;
                    })
                    .slice(0, 3)
                    .join(", ")
                : "deploymentsAllowed is false"
            }).`,
      },
    };
  }

  private static async evaluatePolicyGateway(data: {
    projectId: string;
    codeRepositoryId: string;
    pullRequestNumber: number;
    expectedHeadSha: string;
    taskType: CodeFixTaskType;
    headRefName: string;
    baseRefName: string;
    repositoryMainBranchName?: string | undefined;
    repositoryFullName?: string | undefined;
    isBaseBranchProtected?: boolean | undefined;
    allowDefaultBranchMerge: boolean;
    changedFilePaths?: Array<string> | undefined;
    serviceIds?: Array<string> | undefined;
    targetEnvironment: string;
    earnedTrustLevel: AutonomyTrustLevel;
    correlationId: string;
    policyContext?: PolicyEvaluationContext | undefined;
    now: Date;
  }): Promise<{
    check: AutoMergeCheckResult;
    decision: PolicyEvaluationDecision | null;
    auditRecord: PolicyAuditRecord | null;
  }> {
    const serviceIds: Array<string> = Array.isArray(data.serviceIds)
      ? data.serviceIds.filter((id: string): boolean => {
          return typeof id === "string" && id.trim().length > 0;
        })
      : [];

    const target: PolicyTarget = {
      ...(data.repositoryFullName
        ? { repository: data.repositoryFullName }
        : {}),
      repositoryId: data.codeRepositoryId,
      codeRepositoryId: data.codeRepositoryId,
      branchName: data.allowDefaultBranchMerge
        ? data.headRefName
        : data.baseRefName,
      ...(data.repositoryMainBranchName
        ? { defaultBranchName: data.repositoryMainBranchName }
        : {}),
      ...(!data.allowDefaultBranchMerge &&
      data.isBaseBranchProtected !== undefined
        ? { isBranchProtected: data.isBaseBranchProtected }
        : {}),
      ...(data.changedFilePaths && data.changedFilePaths.length > 0
        ? { filePaths: data.changedFilePaths }
        : {}),
      environment: data.targetEnvironment,
      ...(serviceIds.length === 1 ? { serviceId: serviceIds[0] } : {}),
      ...(serviceIds.length > 0 ? { serviceIds } : {}),
    };

    try {
      const result: PolicyGatewayEvaluationResult =
        await PolicyGatewayService.evaluate(
          {
            projectId: data.projectId,
            plane: PolicyExecutionPlane.CodeWrite,
            action: AUTO_MERGE_POLICY_ACTION,
            riskTier: PolicyRiskTier.LowRiskWrite,
            category: PolicyActionCategory.ConfigurationChange,
            /*
             * Unattended auto-merge NEVER bypasses maintenance change freezes,
             * critical incident freezes, or SLO error-budget freezes.
             */
            isReliabilityFix: false,
            isAutomated: true,
            target,
            evaluatedAt: data.now.toISOString(),
            correlationId: data.correlationId,
            metadata: {
              pullRequestNumber: data.pullRequestNumber,
              expectedHeadSha: data.expectedHeadSha,
              headRefName: data.headRefName,
              baseRefName: data.baseRefName,
              taskType: data.taskType,
              earnedTrustLevel: data.earnedTrustLevel,
            },
          },
          data.policyContext ? { context: data.policyContext } : {},
        );

      const allowed: boolean =
        result.decision.allowed === true &&
        result.decision.effect === PolicyDecisionEffect.Allow;

      return {
        decision: result.decision,
        auditRecord: result.auditRecord,
        check: {
          name: "policy_gateway",
          passed: allowed,
          code: allowed
            ? AutoMergeGateReasonCode.Approved
            : AutoMergeGateReasonCode.PolicyGatewayDenied,
          message: allowed
            ? `G1 PolicyGatewayService allowed ${AUTO_MERGE_POLICY_ACTION} (audit ${result.auditRecord.recordId}).`
            : `G1 PolicyGatewayService blocked auto-merge (${result.decision.effect}): ${result.decision.summary}`,
        },
      };
    } catch (error) {
      return {
        decision: null,
        auditRecord: null,
        check: {
          name: "policy_gateway",
          passed: false,
          code: AutoMergeGateReasonCode.PolicyGatewayUnavailable,
          message: `G1 PolicyGatewayService evaluation failed; failing closed: ${
            error instanceof Error ? error.message : String(error)
          }`,
        },
      };
    }
  }

  private static mintApprovalToken(data: {
    projectId: string;
    codeRepositoryId: string;
    pullRequestNumber: number;
    expectedHeadSha: string;
    baseBranchName: string;
    taskType: CodeFixTaskType;
    earnedTrustLevel: AutonomyTrustLevel;
    policyAuditRecordId: string;
    policyAuditDigest: string;
    now: Date;
  }): AutoMergeApprovalToken {
    const unsigned: Omit<AutoMergeApprovalToken, "signature"> = {
      tokenId: ObjectID.generate().toString(),
      projectId: data.projectId,
      codeRepositoryId: data.codeRepositoryId,
      pullRequestNumber: Math.floor(data.pullRequestNumber),
      expectedHeadSha: data.expectedHeadSha,
      baseBranchName: data.baseBranchName,
      taskType: data.taskType,
      earnedTrustLevel: data.earnedTrustLevel,
      policyAuditRecordId: data.policyAuditRecordId,
      policyAuditDigest: data.policyAuditDigest,
      issuedAt: data.now.toISOString(),
      expiresAt: new Date(
        data.now.getTime() + AUTO_MERGE_APPROVAL_TOKEN_TTL_MS,
      ).toISOString(),
    };

    return {
      ...unsigned,
      signature: computeTokenSignature(unsigned),
    };
  }

  private static buildDeniedDecision(data: {
    checks: Array<AutoMergeCheckResult>;
    trustEvaluation: AutonomyTrustEvaluation | null;
    sloDeploymentsAllowed: boolean | null;
    policyDecision: PolicyEvaluationDecision | null;
    policyAuditRecord: PolicyAuditRecord | null;
    evaluatedAt: string;
  }): AutoMergeGateDecision {
    const failedChecks: Array<AutoMergeCheckResult> = data.checks.filter(
      (check: AutoMergeCheckResult): boolean => {
        return !check.passed;
      },
    );

    const reasonCodes: Array<AutoMergeGateReasonCode> = [];

    for (const check of failedChecks) {
      if (!reasonCodes.includes(check.code)) {
        reasonCodes.push(check.code);
      }
    }

    const primaryReasonCode: AutoMergeGateReasonCode =
      reasonCodes[0] || AutoMergeGateReasonCode.GateEvaluationError;
    const summary: string =
      failedChecks.length > 0
        ? failedChecks[0]!.message
        : "Auto-merge eligibility gate denied the request.";

    return {
      allowed: false,
      failClosed: true,
      reasonCode: primaryReasonCode,
      reasonCodes:
        reasonCodes.length > 0
          ? reasonCodes
          : [AutoMergeGateReasonCode.GateEvaluationError],
      summary,
      checks: data.checks,
      trustEvaluation: data.trustEvaluation,
      sloDeploymentsAllowed: data.sloDeploymentsAllowed,
      policyDecision: data.policyDecision,
      policyAuditRecord: data.policyAuditRecord,
      approvalToken: null,
      evaluatedAt: data.evaluatedAt,
    };
  }
}
