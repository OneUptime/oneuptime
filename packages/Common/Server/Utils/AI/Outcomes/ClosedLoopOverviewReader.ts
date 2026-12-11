import AIAgentTaskPullRequest from "../../../../Models/DatabaseModels/AIAgentTaskPullRequest";
import AIRun from "../../../../Models/DatabaseModels/AIRun";
import CodeRepository from "../../../../Models/DatabaseModels/CodeRepository";
import Project from "../../../../Models/DatabaseModels/Project";
import Runner from "../../../../Models/DatabaseModels/Runner";
import ServiceLevelObjective from "../../../../Models/DatabaseModels/ServiceLevelObjective";
import {
  AutonomyDemotionRecord,
  AutonomyProjectOptInConfig,
  AutonomyRepositoryOptInConfig,
  AutonomyTaskOutcomeRecord,
  AutonomyTrustEvaluation,
  AutonomyTrustLevel,
  AutonomyTrustLevelHelper,
  DEFAULT_AUTO_MERGE_ALLOWLISTED_TASK_TYPES,
} from "../../../../Types/AI/AutonomyTrustLevel";
import {
  CLOSED_LOOP_CORE_AUTONOMY_LANES,
  CLOSED_LOOP_OVERVIEW_DEFAULT_WINDOW_DAYS,
  CLOSED_LOOP_OVERVIEW_MAX_PENDING_APPROVALS,
  ClosedLoopAdvancedSettingsSummary,
  ClosedLoopAutonomyAdjustmentRequest,
  ClosedLoopAutonomyAdjustmentResponse,
  ClosedLoopAutonomyLaneSummary,
  ClosedLoopFunnelData,
  ClosedLoopOverviewData,
  ClosedLoopPendingApprovalItem,
  clampClosedLoopWindowDays,
  getClosedLoopLaneLabel,
  isValidAutonomyTrustLevel,
} from "../../../../Types/AI/ClosedLoopOverview";
import CodeFixTaskType, {
  CodeFixTaskTypeHelper,
} from "../../../../Types/AI/CodeFixTaskType";
import { CodeRepositoryLesson } from "../../../../Types/AI/CodeRepositoryLesson";
import {
  UNIFIED_APPROVAL_ENGINE_LABELS,
  UnifiedApprovalItem,
  UnifiedApprovalListResult,
} from "../../../../Types/Approval/UnifiedApproval";
import DatabaseCommonInteractionProps from "../../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import DatabaseCommonInteractionPropsUtil from "../../../../Types/BaseDatabase/DatabaseCommonInteractionPropsUtil";
import SortOrder from "../../../../Types/BaseDatabase/SortOrder";
import OneUptimeDate from "../../../../Types/Date";
import BadDataException from "../../../../Types/Exception/BadDataException";
import DatabaseNotConnectedException from "../../../../Types/Exception/DatabaseNotConnectedException";
import NotAuthorizedException from "../../../../Types/Exception/NotAuthorizedException";
import NotFoundException from "../../../../Types/Exception/NotFoundException";
import PaymentRequiredException from "../../../../Types/Exception/PaymentRequiredException";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import Permission from "../../../../Types/Permission";
import PositiveNumber from "../../../../Types/PositiveNumber";
import {
  GlobalRunnerSandboxReport,
  GlobalRunnerStepNetwork,
  GlobalRunnerStepUser,
  parseGlobalRunnerSandboxReport,
} from "../../../../Types/Runner/GlobalRunnerSandbox";
import AutonomyTrustScorer from "../../../../Utils/AI/AutonomyTrustScorer";
import GlobalCache from "../../../Infrastructure/GlobalCache";
import AIAgentTaskPullRequestService, {
  AIFixOutcomeStats,
} from "../../../Services/AIAgentTaskPullRequestService";
import AIInsightService from "../../../Services/AIInsightService";
import AIRunService from "../../../Services/AIRunService";
import AutoRemediationRuleService from "../../../Services/AutoRemediationRuleService";
import ProjectService from "../../../Services/ProjectService";
import RunnerService from "../../../Services/RunnerService";
import ServiceLevelObjectiveService from "../../../Services/ServiceLevelObjectiveService";
import QueryHelper from "../../../Types/Database/QueryHelper";
import UnifiedApprovalService from "../../Approval/UnifiedApprovalService";
import logger from "../../Logger";
import CallerPermission from "../../Permission/CallerPermission";
import PolicyGatewayService from "../../Policy/PolicyGatewayService";
import {
  SloErrorBudgetEvaluation,
  evaluateSloErrorBudgetState,
} from "../../Policy/SloBudgetPolicyCheck";
import CaptureSpan from "../../Telemetry/CaptureSpan";
import AutoMergeEligibilityGate, {
  AUTONOMY_OPT_IN_TTL_SECONDS,
  MAX_HISTORICAL_OUTCOMES_SCAN,
} from "../CodeFix/AutoMergeEligibilityGate";
import CodeRepositoryLessonStore from "../CodeFix/CodeRepositoryLessonStore";
import CodeTaskAccess from "../CodeTask/CodeTaskAccess";

/*
 * CLOSED-LOOP OVERVIEW READER & AUTONOMY PREFERENCE CONTROLLER (Issue #13223).
 *
 * Strictly tenant-scoped, non-root RBAC-respecting server reader assembling:
 *   1. Pending unified approvals (UnifiedApprovalService.listPendingApprovals)
 *   2. Closed-loop funnel (AIInsight -> AIAgentTaskPullRequest ->
 *      FixProductionVerifier verdicts -> CodeRepositoryLessonStore)
 *   3. Per-lane earned autonomy badges (AutonomyTrustScorer +
 *      AutoMergeEligibilityGate opt-ins & demotion locks)
 *   4. Folded "More settings" safety/policy/SLO/sandbox summary
 *
 * Also handles fail-closed autonomy tightening/loosening strictly within each
 * lane's quantitatively earned bounds — never allowing a lane to exceed its
 * earned level or bypass a regression demotion lock or non-allowlisted recipe.
 *
 * Zero Postgres schema changes: per-lane active ceilings below Level 3 live in
 * GlobalCache alongside AutoMergeEligibilityGate's opt-in keys with explicit TTL.
 */

export const AUTONOMY_LANE_CAP_NAMESPACE: string = "ai-autonomy-lane-cap";

export const CLOSED_LOOP_AUTONOMY_MANAGE_PERMISSIONS: Array<Permission> = [
  Permission.ProjectOwner,
  Permission.ProjectAdmin,
  Permission.EditProject,
];

export const CLOSED_LOOP_AUTONOMY_PERMISSION_DENIED_MESSAGE: string =
  "Changing AI autonomy preferences requires Project Owner, Project Admin, or Edit Project permission.";

const MAX_REPOSITORIES_FOR_LESSONS_AND_DEMOTIONS: number = 100;
const MAX_SLOS_SUMMARY_SCAN: number = 100;
const MAX_RUNNERS_SUMMARY_SCAN: number = 25;
const PROJECT_SCOPE_REPOSITORY_SENTINEL: string = "project-scope";
const CODE_AGENT_SANDBOX_HOST_INFO_KEY: string = "codeAgentSandbox";

interface StoredLaneCap {
  projectId: string;
  taskType: CodeFixTaskType;
  maxLevel: AutonomyTrustLevel;
  updatedAt?: string | undefined;
  updatedByUserId?: string | undefined;
}

export interface ReadClosedLoopOverviewOptions {
  projectId: ObjectID;
  props: DatabaseCommonInteractionProps;
  windowDays?: number | undefined;
  codeRepositoryId?: ObjectID | undefined;
  now?: Date | undefined;
}

export interface UpdateClosedLoopAutonomyOptions {
  projectId: ObjectID;
  props: DatabaseCommonInteractionProps;
  request: ClosedLoopAutonomyAdjustmentRequest;
  windowDays?: number | undefined;
  now?: Date | undefined;
}

interface ScopedOutcomeLoadResult {
  outcomes: Array<AutonomyTaskOutcomeRecord>;
  demotionsByTaskType: Map<CodeFixTaskType, AutonomyDemotionRecord>;
  degraded: boolean;
}

function normalizeId(value: ObjectID | string | null | undefined): string {
  if (!value) {
    return "";
  }

  return value.toString().trim().toLowerCase();
}

function pinCallerProps(
  projectId: ObjectID,
  props: DatabaseCommonInteractionProps,
): DatabaseCommonInteractionProps {
  return {
    ...props,
    tenantId: projectId,
    isMultiTenantRequest: false,
  };
}

function isPermissionOrPlanError(error: unknown): boolean {
  return (
    error instanceof NotAuthorizedException ||
    error instanceof PaymentRequiredException
  );
}

function toPendingApprovalItem(
  item: UnifiedApprovalItem,
): ClosedLoopPendingApprovalItem {
  const metadataStep: unknown = item.metadata?.["approvalStep"];
  const expectedApprovalStep: string | undefined =
    typeof metadataStep === "string" && metadataStep.trim()
      ? metadataStep.trim()
      : undefined;

  return {
    id: item.id,
    engine: item.engine,
    engineLabel: UNIFIED_APPROVAL_ENGINE_LABELS[item.engine] || item.engine,
    sourceRecordId: item.sourceRecordId,
    title: item.title,
    summary: item.summary,
    riskLevel: item.riskLevel,
    status: item.status,
    requiredApprovals: item.requiredApprovals,
    receivedApprovals: item.receivedApprovals,
    ...(item.planFingerprint ? { planFingerprint: item.planFingerprint } : {}),
    createdAt: item.createdAt,
    ...(item.expiresAt ? { expiresAt: item.expiresAt } : {}),
    ...(item.deepLinkPath ? { deepLinkPath: item.deepLinkPath } : {}),
    canCurrentUserApprove: item.canCurrentUserApprove,
    ...(item.cannotApproveReason
      ? { cannotApproveReason: item.cannotApproveReason }
      : {}),
    ...(item.requiresDismissReason !== undefined
      ? { requiresDismissReason: item.requiresDismissReason }
      : {}),
    ...(expectedApprovalStep ? { expectedApprovalStep } : {}),
  };
}

function getEffectiveOptedInTaskTypes(
  projectOptIn: AutonomyProjectOptInConfig | null,
  repositoryOptIn?: AutonomyRepositoryOptInConfig | null | undefined,
): Array<CodeFixTaskType> {
  if (!projectOptIn || projectOptIn.enabled !== true) {
    return [];
  }

  let list: Array<CodeFixTaskType> = projectOptIn.allowedTaskTypes
    ? projectOptIn.allowedTaskTypes.filter(
        (taskType: CodeFixTaskType): boolean => {
          return AutonomyTrustScorer.isAllowlistedTaskType(taskType);
        },
      )
    : [...DEFAULT_AUTO_MERGE_ALLOWLISTED_TASK_TYPES];

  if (repositoryOptIn !== undefined) {
    if (!repositoryOptIn || repositoryOptIn.enabled !== true) {
      return [];
    }

    if (repositoryOptIn.allowedTaskTypes) {
      const repoAllowed: Set<CodeFixTaskType> = new Set<CodeFixTaskType>(
        repositoryOptIn.allowedTaskTypes,
      );
      list = list.filter((taskType: CodeFixTaskType): boolean => {
        return repoAllowed.has(taskType);
      });
    }
  }

  return list;
}

export function canManageProjectAutonomy(
  props: DatabaseCommonInteractionProps,
  projectId: ObjectID,
): boolean {
  if (props.isReadOnlyCredential) {
    return false;
  }

  if (props.isMasterAdmin) {
    return true;
  }

  return CallerPermission.holdsAnyOf(
    props,
    CLOSED_LOOP_AUTONOMY_MANAGE_PERMISSIONS,
    { projectId },
  );
}

export function deriveSandboxSummary(
  runners: ReadonlyArray<Runner> | null,
): Pick<
  ClosedLoopAdvancedSettingsSummary,
  "sandboxMode" | "sandboxRuntimeLabel"
> {
  // Runners that could not be read: unknown, never Not configured (#13507).
  if (runners === null) {
    return {
      sandboxMode: null,
      sandboxRuntimeLabel: null,
    };
  }

  if (runners.length === 0) {
    return {
      sandboxMode: "unconfigured",
      sandboxRuntimeLabel: "Not configured",
    };
  }

  let sawIsolated: boolean = false;
  let isolatedLabel: string = "Container";
  let sawHost: boolean = false;

  for (const runner of runners) {
    const hostInfo: unknown = runner.hostInfo;

    if (!hostInfo || typeof hostInfo !== "object" || Array.isArray(hostInfo)) {
      continue;
    }

    const record: Record<string, unknown> = hostInfo as Record<string, unknown>;
    const codeSandbox: unknown = record[CODE_AGENT_SANDBOX_HOST_INFO_KEY];

    if (
      codeSandbox &&
      typeof codeSandbox === "object" &&
      !Array.isArray(codeSandbox)
    ) {
      const mode: unknown = (codeSandbox as Record<string, unknown>)["mode"];

      if (
        mode === "docker" ||
        mode === "podman" ||
        mode === "gvisor" ||
        mode === "kata"
      ) {
        sawIsolated = true;
        isolatedLabel =
          mode === "gvisor"
            ? "gVisor"
            : mode === "kata"
              ? "Kata Containers"
              : mode === "podman"
                ? "Podman"
                : "Docker";
        continue;
      }

      if (mode === "host") {
        sawHost = true;
        continue;
      }
    }

    const jsReport: GlobalRunnerSandboxReport | null =
      parseGlobalRunnerSandboxReport(hostInfo);

    if (jsReport) {
      if (
        jsReport.user === GlobalRunnerStepUser.OwnUser &&
        jsReport.network === GlobalRunnerStepNetwork.None
      ) {
        sawIsolated = true;
        isolatedLabel = "Isolated Runner";
      } else {
        sawHost = true;
      }
    }
  }

  if (sawIsolated && !sawHost) {
    return {
      sandboxMode: "isolated-container",
      sandboxRuntimeLabel: isolatedLabel,
    };
  }

  if (sawHost) {
    return {
      sandboxMode: "host",
      sandboxRuntimeLabel: sawIsolated
        ? `Mixed (${isolatedLabel} and Host)`
        : "Host Process",
    };
  }

  return {
    sandboxMode: "unknown",
    sandboxRuntimeLabel: "Runner reported no sandbox status",
  };
}

export function buildAutonomyLaneSummary(data: {
  evaluation: AutonomyTrustEvaluation;
  isOptedIn: boolean;
  laneCap: AutonomyTrustLevel | null;
  canManageAutonomy: boolean;
}): ClosedLoopAutonomyLaneSummary {
  const { evaluation, isOptedIn, laneCap, canManageAutonomy } = data;
  const earnedLevel: AutonomyTrustLevel = evaluation.earnedLevel;

  /*
   * Active level can NEVER exceed earnedLevel. Level 3 additionally requires
   * explicit opt-in, an allowlisted task type, and no active demotion lock.
   */
  let activeLevel: AutonomyTrustLevel = earnedLevel;

  if (activeLevel === AutonomyTrustLevel.AutoMergeCanary) {
    if (
      !isOptedIn ||
      !evaluation.isAllowlistedTaskType ||
      evaluation.isDemoted
    ) {
      activeLevel = AutonomyTrustLevel.AutoPullRequestWithCiRepair;
    }
  }

  if (laneCap !== null && laneCap < activeLevel) {
    activeLevel = laneCap;
  }

  const nextLevel: AutonomyTrustLevel | null = evaluation.nextLevel;
  const requirementsMet: number =
    evaluation.promotionProgress?.requirementsMet ??
    (earnedLevel === AutonomyTrustLevel.AutoMergeCanary ? 1 : 0);
  const requirementsTotal: number =
    evaluation.promotionProgress?.requirementsTotal ??
    (earnedLevel === AutonomyTrustLevel.AutoMergeCanary ? 1 : 0);

  let nextLevelSummary: string | null = null;

  if (evaluation.isDemoted) {
    nextLevelSummary =
      evaluation.blockingReasons[0] ||
      evaluation.activeDemotion?.reason ||
      null;
  } else if (nextLevel !== null) {
    nextLevelSummary = evaluation.blockingReasons[0] || null;
  }

  const canTighten: boolean =
    canManageAutonomy && activeLevel > AutonomyTrustLevel.Manual;

  const nextStepUp: number = activeLevel + 1;
  const canStepToLevel3: boolean =
    nextStepUp !== AutonomyTrustLevel.AutoMergeCanary ||
    (evaluation.isAllowlistedTaskType && !evaluation.isDemoted);
  const canLoosen: boolean =
    canManageAutonomy &&
    !evaluation.isDemoted &&
    activeLevel < earnedLevel &&
    canStepToLevel3;

  const verifiedRatePercent: number | null =
    evaluation.metrics.verifiedRate !== null
      ? Math.round(evaluation.metrics.verifiedRate * 100)
      : null;
  const acceptanceRatePercent: number | null =
    evaluation.metrics.acceptanceRate !== null
      ? Math.round(evaluation.metrics.acceptanceRate * 100)
      : null;

  return {
    taskType: evaluation.taskType,
    label: getClosedLoopLaneLabel(evaluation.taskType),
    earnedLevel,
    earnedLevelLabel: AutonomyTrustLevelHelper.getLabel(earnedLevel),
    activeLevel,
    activeLevelLabel: AutonomyTrustLevelHelper.getLabel(activeLevel),
    verifiedStreak: evaluation.isDemoted
      ? evaluation.metrics.postDemotionVerifiedStreak
      : evaluation.metrics.zeroRegressionStreak,
    sampleCount: evaluation.metrics.totalPullRequests,
    verifiedCount: evaluation.metrics.verifiedCount,
    regressedCount: evaluation.metrics.regressedCount,
    verifiedRatePercent,
    acceptanceRatePercent,
    isAllowlisted: evaluation.isAllowlistedTaskType,
    isOptedIn:
      isOptedIn &&
      evaluation.isAllowlistedTaskType &&
      !evaluation.isDemoted &&
      activeLevel === AutonomyTrustLevel.AutoMergeCanary,
    isDemoted: evaluation.isDemoted,
    demotionReason: evaluation.activeDemotion?.reason ?? null,
    nextLevel,
    nextLevelLabel:
      nextLevel !== null ? AutonomyTrustLevelHelper.getLabel(nextLevel) : null,
    nextLevelSummary,
    requirementsMet,
    requirementsTotal,
    canLoosen,
    canTighten,
  };
}

export default class ClosedLoopOverviewReader {
  public static getLaneCapCacheKey(
    projectId: ObjectID | string,
    taskType: CodeFixTaskType,
    codeRepositoryId?: ObjectID | string | undefined,
  ): string {
    const projectKey: string = normalizeId(projectId);
    const repoKey: string = codeRepositoryId
      ? normalizeId(codeRepositoryId)
      : "project";

    return `${projectKey}:${repoKey}:${taskType}`;
  }

  public static async getLaneCap(data: {
    projectId: ObjectID | string;
    taskType: CodeFixTaskType;
    codeRepositoryId?: ObjectID | string | undefined;
  }): Promise<AutonomyTrustLevel | null> {
    const cacheKey: string = this.getLaneCapCacheKey(
      data.projectId,
      data.taskType,
      data.codeRepositoryId,
    );

    try {
      const raw: JSONObject | null = await GlobalCache.getJSONObject(
        AUTONOMY_LANE_CAP_NAMESPACE,
        cacheKey,
      );

      if (!raw || typeof raw !== "object") {
        return null;
      }

      if (
        normalizeId(
          typeof raw["projectId"] === "string" ? raw["projectId"] : "",
        ) !== normalizeId(data.projectId) ||
        raw["taskType"] !== data.taskType
      ) {
        return null;
      }

      const maxLevel: unknown = raw["maxLevel"];

      return isValidAutonomyTrustLevel(maxLevel) ? maxLevel : null;
    } catch (error) {
      if (error instanceof DatabaseNotConnectedException) {
        return null;
      }

      logger.debug(
        `ClosedLoopOverviewReader: could not read lane cap for ${cacheKey}: ${error}`,
      );
      return null;
    }
  }

  public static async setLaneCap(data: {
    projectId: ObjectID | string;
    taskType: CodeFixTaskType;
    maxLevel: AutonomyTrustLevel | null;
    codeRepositoryId?: ObjectID | string | undefined;
    updatedByUserId?: string | undefined;
    now?: Date | undefined;
  }): Promise<void> {
    const cacheKey: string = this.getLaneCapCacheKey(
      data.projectId,
      data.taskType,
      data.codeRepositoryId,
    );

    if (data.maxLevel === null) {
      try {
        await GlobalCache.deleteKey(AUTONOMY_LANE_CAP_NAMESPACE, cacheKey);
      } catch (error) {
        if (!(error instanceof DatabaseNotConnectedException)) {
          throw error;
        }
      }
      return;
    }

    const payload: StoredLaneCap = {
      projectId: normalizeId(data.projectId),
      taskType: data.taskType,
      maxLevel: data.maxLevel,
      updatedAt: (data.now || OneUptimeDate.getCurrentDate()).toISOString(),
      ...(data.updatedByUserId
        ? { updatedByUserId: data.updatedByUserId }
        : {}),
    };

    await GlobalCache.setJSON(
      AUTONOMY_LANE_CAP_NAMESPACE,
      cacheKey,
      payload as unknown as JSONObject,
      { expiresInSeconds: AUTONOMY_OPT_IN_TTL_SECONDS },
    );
  }

  /*
   * Assembles the complete Closed-Loop Overview payload strictly under the
   * caller's tenant scope and RBAC permissions. Partial failures in secondary
   * sources degrade gracefully and are recorded in `degradedSources`.
   */
  @CaptureSpan()
  public static async readSummary(
    options: ReadClosedLoopOverviewOptions,
  ): Promise<ClosedLoopOverviewData> {
    const now: Date = options.now || OneUptimeDate.getCurrentDate();
    const windowDays: number = clampClosedLoopWindowDays(
      options.windowDays ?? CLOSED_LOOP_OVERVIEW_DEFAULT_WINDOW_DAYS,
    );
    const windowStart: Date = OneUptimeDate.addRemoveDurationInDays(
      now,
      -windowDays,
    );
    const scopedProps: DatabaseCommonInteractionProps = pinCallerProps(
      options.projectId,
      options.props,
    );
    const projectIdStr: string = options.projectId.toString();
    const degradedSources: Array<string> = [];

    // If a specific repository is requested, validate access strictly first.
    let scopedRepository: CodeRepository | null = null;
    if (options.codeRepositoryId) {
      scopedRepository = await CodeTaskAccess.findReadableRepository({
        props: scopedProps,
        projectId: options.projectId,
        repositoryId: options.codeRepositoryId,
      });

      if (!scopedRepository) {
        throw new NotFoundException(
          "Repository not found, or you do not have access to it.",
        );
      }
    }

    const [
      pendingApprovalsResult,
      detectedCount,
      outcomeStats,
      readableRepositories,
      projectOptIn,
      repositoryOptIn,
      projectAiEnabled,
      sloSummary,
      autoRemediationRuleCount,
      runners,
    ]: [
      {
        items: Array<ClosedLoopPendingApprovalItem>;
        totalCount: number;
      },
      number | null,
      AIFixOutcomeStats | null,
      Array<CodeRepository> | null,
      AutonomyProjectOptInConfig | null,
      AutonomyRepositoryOptInConfig | null | undefined,
      boolean | null,
      SloErrorBudgetEvaluation,
      number | null,
      Array<Runner> | null,
    ] = await Promise.all([
      this.readPendingApprovals({
        projectId: options.projectId,
        props: scopedProps,
        now,
        degradedSources,
      }),
      this.readDetectedInsightsCount({
        projectId: options.projectId,
        props: scopedProps,
        windowStart,
        degradedSources,
      }),
      this.readOutcomeStats({
        props: scopedProps,
        degradedSources,
      }),
      this.readReadableRepositories({
        projectId: options.projectId,
        props: scopedProps,
        scopedRepository,
        degradedSources,
      }),
      this.readProjectOptInSafe(options.projectId, degradedSources),
      options.codeRepositoryId
        ? this.readRepositoryOptInSafe(
            options.projectId,
            options.codeRepositoryId,
            degradedSources,
          )
        : Promise.resolve(undefined),
      this.readProjectAiSwitchSafe(
        options.projectId,
        scopedProps,
        degradedSources,
      ),
      this.readSloSummarySafe(options.projectId, scopedProps, degradedSources),
      this.readAutoRemediationRuleCountSafe(
        options.projectId,
        scopedProps,
        degradedSources,
      ),
      this.readRunnersSafe(options.projectId, scopedProps, degradedSources),
    ]);

    const repositoriesForScan: Array<CodeRepository> =
      readableRepositories || [];

    const [lessonsLearned, historicalData]: [
      number | null,
      ScopedOutcomeLoadResult,
    ] = await Promise.all([
      readableRepositories === null
        ? Promise.resolve(null)
        : this.readLessonsCount({
            projectId: options.projectId,
            repositories: repositoriesForScan,
            now,
            degradedSources,
          }),
      this.readScopedHistoricalOutcomes({
        projectId: options.projectId,
        props: scopedProps,
        repositories: repositoriesForScan,
        codeRepositoryId: options.codeRepositoryId,
        windowStart,
        now,
      }),
    ]);

    if (historicalData.degraded) {
      degradedSources.push("autonomy-outcomes");
    }

    const canManageAutonomy: boolean = canManageProjectAutonomy(
      scopedProps,
      options.projectId,
    );

    const optedInTaskTypes: Array<CodeFixTaskType> =
      getEffectiveOptedInTaskTypes(projectOptIn, repositoryOptIn);

    const laneTaskTypes: Array<CodeFixTaskType> = this.collectDisplayTaskTypes(
      historicalData.outcomes,
      historicalData.demotionsByTaskType,
    );

    const autonomyLanes: Array<ClosedLoopAutonomyLaneSummary> =
      await Promise.all(
        laneTaskTypes.map(
          async (
            taskType: CodeFixTaskType,
          ): Promise<ClosedLoopAutonomyLaneSummary> => {
            const scopeRepoId: string = options.codeRepositoryId
              ? normalizeId(options.codeRepositoryId)
              : PROJECT_SCOPE_REPOSITORY_SENTINEL;

            const laneOutcomes: Array<AutonomyTaskOutcomeRecord> =
              historicalData.outcomes
                .filter((item: AutonomyTaskOutcomeRecord): boolean => {
                  return item.taskType === taskType;
                })
                .map(
                  (
                    item: AutonomyTaskOutcomeRecord,
                  ): AutonomyTaskOutcomeRecord => {
                    return options.codeRepositoryId
                      ? item
                      : { ...item, codeRepositoryId: scopeRepoId };
                  },
                );

            const rawDemotion: AutonomyDemotionRecord | null =
              historicalData.demotionsByTaskType.get(taskType) || null;
            const scopedDemotion: AutonomyDemotionRecord | null = rawDemotion
              ? options.codeRepositoryId
                ? rawDemotion
                : { ...rawDemotion, codeRepositoryId: scopeRepoId }
              : null;

            const evaluation: AutonomyTrustEvaluation =
              AutonomyTrustScorer.score({
                projectId: projectIdStr,
                codeRepositoryId: scopeRepoId,
                taskType,
                outcomes: laneOutcomes,
                activeDemotion: scopedDemotion,
                thresholds: { lookbackWindowDays: windowDays },
                now,
              });

            const laneCap: AutonomyTrustLevel | null = await this.getLaneCap({
              projectId: options.projectId,
              taskType,
              codeRepositoryId: options.codeRepositoryId,
            });

            return buildAutonomyLaneSummary({
              evaluation,
              isOptedIn: optedInTaskTypes.includes(taskType),
              laneCap,
              canManageAutonomy,
            });
          },
        ),
      );

    const verifiedInProduction: number | null =
      outcomeStats !== null ? outcomeStats.verifiedInProduction : null;
    const regressedInProduction: number | null =
      outcomeStats !== null ? outcomeStats.regressedInProduction : null;
    const settledCount: number =
      (verifiedInProduction ?? 0) + (regressedInProduction ?? 0);
    const verificationRatePercent: number | null =
      verifiedInProduction !== null &&
      regressedInProduction !== null &&
      settledCount > 0
        ? Math.round((verifiedInProduction / settledCount) * 100)
        : null;

    const funnel: ClosedLoopFunnelData = {
      windowDays,
      detected: detectedCount,
      fixed: outcomeStats !== null ? outcomeStats.merged : null,
      openFixes: outcomeStats !== null ? outcomeStats.open : null,
      verifiedInProduction,
      regressedInProduction,
      lessonsLearned,
      verificationRatePercent,
    };

    const gatewayPolicyRuleCount: number = PolicyGatewayService.getProjectRules(
      options.projectId,
    ).filter((rule: { enabled?: boolean | undefined }): boolean => {
      return rule.enabled !== false;
    }).length;

    const productionReviewEnabledRepositoryCount: number =
      repositoriesForScan.filter((repo: CodeRepository): boolean => {
        return repo.isProductionReviewEnabled === true;
      }).length;

    const sandboxSummary: Pick<
      ClosedLoopAdvancedSettingsSummary,
      "sandboxMode" | "sandboxRuntimeLabel"
    > = deriveSandboxSummary(runners);

    const advancedSettings: ClosedLoopAdvancedSettingsSummary = {
      projectAiEnabled,
      projectAutoMergeOptIn: projectOptIn?.enabled === true,
      optedInTaskTypes,
      sloDeploymentsAllowed: sloSummary.deploymentsAllowed,
      frozenSloCount: sloSummary.frozenSlos.length,
      evaluatedSloCount: sloSummary.evaluatedSloCount,
      // Without the AI rules' count, the total is not known either (#13507).
      activePolicyRuleCount:
        autoRemediationRuleCount === null
          ? null
          : gatewayPolicyRuleCount + autoRemediationRuleCount,
      autoRemediationRuleCount,
      connectedRepositoryCount: repositoriesForScan.length,
      productionReviewEnabledRepositoryCount,
      sandboxMode: sandboxSummary.sandboxMode,
      sandboxRuntimeLabel: sandboxSummary.sandboxRuntimeLabel,
    };

    return {
      projectId: projectIdStr,
      generatedAt: now.toISOString(),
      windowDays,
      canManageAutonomy,
      pendingApprovals: pendingApprovalsResult.items,
      pendingApprovalsTotalCount: pendingApprovalsResult.totalCount,
      funnel,
      autonomyLanes,
      advancedSettings,
      degradedSources: Array.from(new Set(degradedSources)),
    };
  }

  /*
   * Safely tightens or loosens autonomy for a single code-fix lane strictly
   * within its quantitatively earned bounds.
   *
   * Fail-closed invariants:
   *   1. Refuses read-only credentials and callers lacking edit RBAC.
   *   2. Validates codeRepositoryId ownership and repository edit access when
   *      repository-scoped.
   *   3. Re-scores real earned trust from historical outcomes + active demotions;
   *      never trusts client-supplied levels.
   *   4. Refuses any targetLevel > earnedLevel.
   *   5. Refuses Level 3 for non-allowlisted task types or demoted lanes.
   *   6. Wires Level 3 opt-in/opt-out cleanly through
   *      AutoMergeEligibilityGate.setProjectOptIn / setRepositoryOptIn.
   */
  @CaptureSpan()
  public static async updateAutonomyPreference(
    options: UpdateClosedLoopAutonomyOptions,
  ): Promise<ClosedLoopAutonomyAdjustmentResponse> {
    const now: Date = options.now || OneUptimeDate.getCurrentDate();
    const scopedProps: DatabaseCommonInteractionProps = pinCallerProps(
      options.projectId,
      options.props,
    );

    DatabaseCommonInteractionPropsUtil.assertCredentialCanWrite(scopedProps);

    const { taskType, targetLevel, codeRepositoryId } = options.request;

    if (!CodeFixTaskTypeHelper.isValidTaskType(taskType)) {
      throw new BadDataException(
        "A valid code-fix task type is required to update autonomy preferences.",
      );
    }

    if (!isValidAutonomyTrustLevel(targetLevel)) {
      throw new BadDataException(
        "Target autonomy level must be an integer between 0 (Manual) and 3 (Policy-Gated Auto-Merge).",
      );
    }

    let repositoryObjectId: ObjectID | undefined = undefined;

    if (codeRepositoryId !== undefined && codeRepositoryId !== "") {
      const trimmedRepoId: string = codeRepositoryId.trim();

      if (!ObjectID.isValidUUID(trimmedRepoId)) {
        throw new BadDataException("Repository ID must be a valid UUID.");
      }

      repositoryObjectId = new ObjectID(trimmedRepoId);
    }

    const hasProjectManagePermission: boolean = canManageProjectAutonomy(
      scopedProps,
      options.projectId,
    );

    let scopedRepo: CodeRepository | null = null;

    if (repositoryObjectId) {
      scopedRepo = await CodeTaskAccess.findReadableRepository({
        props: scopedProps,
        projectId: options.projectId,
        repositoryId: repositoryObjectId,
      });

      if (!scopedRepo) {
        throw new NotFoundException(
          "Repository not found, or you do not have access to it.",
        );
      }

      if (!hasProjectManagePermission) {
        const canAskRepo: boolean = await CodeTaskAccess.canAskInRepository({
          props: scopedProps,
          projectId: options.projectId,
          repositoryId: repositoryObjectId,
        });

        if (!canAskRepo) {
          throw new NotAuthorizedException(
            CLOSED_LOOP_AUTONOMY_PERMISSION_DENIED_MESSAGE,
          );
        }
      }
    } else if (!hasProjectManagePermission) {
      throw new NotAuthorizedException(
        CLOSED_LOOP_AUTONOMY_PERMISSION_DENIED_MESSAGE,
      );
    }

    const windowDays: number = clampClosedLoopWindowDays(
      options.windowDays ?? CLOSED_LOOP_OVERVIEW_DEFAULT_WINDOW_DAYS,
    );
    const windowStart: Date = OneUptimeDate.addRemoveDurationInDays(
      now,
      -windowDays,
    );

    const readableRepositories: Array<CodeRepository> = scopedRepo
      ? [scopedRepo]
      : await CodeTaskAccess.listReadableRepositories({
          props: scopedProps,
          projectId: options.projectId,
        });

    const historicalData: ScopedOutcomeLoadResult =
      await this.readScopedHistoricalOutcomes({
        projectId: options.projectId,
        props: scopedProps,
        repositories: readableRepositories,
        codeRepositoryId: repositoryObjectId,
        windowStart,
        now,
      });

    if (historicalData.degraded) {
      throw new BadDataException(
        "Historical verification outcomes could not be loaded. Refusing to change autonomy bounds until verification data is available.",
      );
    }

    const scopeRepoId: string = repositoryObjectId
      ? normalizeId(repositoryObjectId)
      : PROJECT_SCOPE_REPOSITORY_SENTINEL;

    const laneOutcomes: Array<AutonomyTaskOutcomeRecord> =
      historicalData.outcomes
        .filter((item: AutonomyTaskOutcomeRecord): boolean => {
          return item.taskType === taskType;
        })
        .map((item: AutonomyTaskOutcomeRecord): AutonomyTaskOutcomeRecord => {
          return repositoryObjectId
            ? item
            : { ...item, codeRepositoryId: scopeRepoId };
        });

    const rawDemotion: AutonomyDemotionRecord | null =
      historicalData.demotionsByTaskType.get(taskType) || null;
    const scopedDemotion: AutonomyDemotionRecord | null = rawDemotion
      ? repositoryObjectId
        ? rawDemotion
        : { ...rawDemotion, codeRepositoryId: scopeRepoId }
      : null;

    const evaluation: AutonomyTrustEvaluation = AutonomyTrustScorer.score({
      projectId: options.projectId.toString(),
      codeRepositoryId: scopeRepoId,
      taskType,
      outcomes: laneOutcomes,
      activeDemotion: scopedDemotion,
      thresholds: { lookbackWindowDays: windowDays },
      now,
    });

    // Fail-closed bounds enforcement: never allow exceeding earned trust.
    if (targetLevel === AutonomyTrustLevel.AutoMergeCanary) {
      if (!evaluation.isAllowlistedTaskType) {
        throw new BadDataException(
          `${getClosedLoopLaneLabel(taskType)} is not allowlisted for Level 3 policy-gated auto-merge.`,
        );
      }

      if (evaluation.isDemoted) {
        throw new BadDataException(
          "Level 3 auto-merge cannot be enabled while a post-regression demotion lock is active for this lane.",
        );
      }
    }

    if (targetLevel > evaluation.earnedLevel) {
      throw new BadDataException(
        `Cannot set ${getClosedLoopLaneLabel(taskType)} to ${AutonomyTrustLevelHelper.getLabel(targetLevel)} because its current earned trust level is ${AutonomyTrustLevelHelper.getLabel(evaluation.earnedLevel)}.`,
      );
    }

    const actorUserId: string | undefined = scopedProps.userId?.toString();
    const existingProjectOptIn: AutonomyProjectOptInConfig | null =
      await AutoMergeEligibilityGate.getProjectOptIn(options.projectId);
    const existingRepoOptIn: AutonomyRepositoryOptInConfig | null =
      repositoryObjectId
        ? await AutoMergeEligibilityGate.getRepositoryOptIn(
            options.projectId,
            repositoryObjectId,
          )
        : null;

    let nextProjectOptIn: AutonomyProjectOptInConfig | null =
      existingProjectOptIn;
    let nextRepoOptIn: AutonomyRepositoryOptInConfig | null | undefined =
      repositoryObjectId ? existingRepoOptIn : undefined;

    if (targetLevel === AutonomyTrustLevel.AutoMergeCanary) {
      // Opt in ONLY this task type without silently enabling unrelated lanes.
      const currentProjectAllowed: Array<CodeFixTaskType> =
        existingProjectOptIn?.enabled === true
          ? getEffectiveOptedInTaskTypes(existingProjectOptIn)
          : [];
      const nextProjectAllowed: Array<CodeFixTaskType> =
        currentProjectAllowed.includes(taskType)
          ? currentProjectAllowed
          : [...currentProjectAllowed, taskType];

      const updatedProjectConfig: AutonomyProjectOptInConfig = {
        projectId: options.projectId.toString(),
        enabled: true,
        allowedTaskTypes: nextProjectAllowed,
        updatedAt: now.toISOString(),
        ...(actorUserId ? { updatedByUserId: actorUserId } : {}),
      };

      await AutoMergeEligibilityGate.setProjectOptIn(updatedProjectConfig);
      nextProjectOptIn = updatedProjectConfig;

      if (repositoryObjectId) {
        const currentRepoAllowed: Array<CodeFixTaskType> =
          existingRepoOptIn?.enabled === true
            ? existingRepoOptIn.allowedTaskTypes || [
                ...DEFAULT_AUTO_MERGE_ALLOWLISTED_TASK_TYPES,
              ]
            : [];
        const nextRepoAllowed: Array<CodeFixTaskType> =
          currentRepoAllowed.includes(taskType)
            ? currentRepoAllowed
            : [...currentRepoAllowed, taskType];

        const updatedRepoConfig: AutonomyRepositoryOptInConfig = {
          ...(existingRepoOptIn || {}),
          projectId: options.projectId.toString(),
          codeRepositoryId: repositoryObjectId.toString(),
          enabled: true,
          allowedTaskTypes: nextRepoAllowed,
          updatedAt: now.toISOString(),
          ...(actorUserId ? { updatedByUserId: actorUserId } : {}),
        };

        await AutoMergeEligibilityGate.setRepositoryOptIn(updatedRepoConfig);
        nextRepoOptIn = updatedRepoConfig;
      }

      await this.setLaneCap({
        projectId: options.projectId,
        taskType,
        maxLevel: null,
        codeRepositoryId: repositoryObjectId,
        updatedByUserId: actorUserId,
        now,
      });
    } else {
      // Tighten below Level 3: remove this lane from auto-merge opt-in if set.
      if (repositoryObjectId && existingRepoOptIn?.enabled === true) {
        const currentRepoAllowed: Array<CodeFixTaskType> =
          existingRepoOptIn.allowedTaskTypes || [
            ...DEFAULT_AUTO_MERGE_ALLOWLISTED_TASK_TYPES,
          ];
        const remainingRepoAllowed: Array<CodeFixTaskType> =
          currentRepoAllowed.filter((item: CodeFixTaskType): boolean => {
            return item !== taskType;
          });

        const updatedRepoConfig: AutonomyRepositoryOptInConfig = {
          ...existingRepoOptIn,
          projectId: options.projectId.toString(),
          codeRepositoryId: repositoryObjectId.toString(),
          enabled: remainingRepoAllowed.length > 0,
          allowedTaskTypes: remainingRepoAllowed,
          updatedAt: now.toISOString(),
          ...(actorUserId ? { updatedByUserId: actorUserId } : {}),
        };

        await AutoMergeEligibilityGate.setRepositoryOptIn(updatedRepoConfig);
        nextRepoOptIn = updatedRepoConfig;
      } else if (
        !repositoryObjectId &&
        existingProjectOptIn?.enabled === true
      ) {
        const currentProjectAllowed: Array<CodeFixTaskType> =
          getEffectiveOptedInTaskTypes(existingProjectOptIn);
        const remainingProjectAllowed: Array<CodeFixTaskType> =
          currentProjectAllowed.filter((item: CodeFixTaskType): boolean => {
            return item !== taskType;
          });

        const updatedProjectConfig: AutonomyProjectOptInConfig = {
          projectId: options.projectId.toString(),
          enabled: remainingProjectAllowed.length > 0,
          allowedTaskTypes: remainingProjectAllowed,
          updatedAt: now.toISOString(),
          ...(actorUserId ? { updatedByUserId: actorUserId } : {}),
        };

        await AutoMergeEligibilityGate.setProjectOptIn(updatedProjectConfig);
        nextProjectOptIn = updatedProjectConfig;
      }

      const uncappedNonAutoMergeMax: AutonomyTrustLevel = Math.min(
        evaluation.earnedLevel,
        AutonomyTrustLevel.AutoPullRequestWithCiRepair,
      ) as AutonomyTrustLevel;

      await this.setLaneCap({
        projectId: options.projectId,
        taskType,
        maxLevel: targetLevel < uncappedNonAutoMergeMax ? targetLevel : null,
        codeRepositoryId: repositoryObjectId,
        updatedByUserId: actorUserId,
        now,
      });
    }

    const optedInTaskTypes: Array<CodeFixTaskType> =
      getEffectiveOptedInTaskTypes(nextProjectOptIn, nextRepoOptIn);
    const effectiveLaneCap: AutonomyTrustLevel | null =
      targetLevel <
      Math.min(
        evaluation.earnedLevel,
        AutonomyTrustLevel.AutoPullRequestWithCiRepair,
      )
        ? targetLevel
        : null;

    const updatedLane: ClosedLoopAutonomyLaneSummary = buildAutonomyLaneSummary(
      {
        evaluation,
        isOptedIn: optedInTaskTypes.includes(taskType),
        laneCap: effectiveLaneCap,
        canManageAutonomy: true,
      },
    );

    return {
      lane: updatedLane,
      projectAutoMergeOptIn: nextProjectOptIn?.enabled === true,
      optedInTaskTypes,
    };
  }

  private static collectDisplayTaskTypes(
    outcomes: ReadonlyArray<AutonomyTaskOutcomeRecord>,
    demotions: ReadonlyMap<CodeFixTaskType, AutonomyDemotionRecord>,
  ): Array<CodeFixTaskType> {
    const ordered: Array<CodeFixTaskType> = [
      ...CLOSED_LOOP_CORE_AUTONOMY_LANES,
    ];
    const seen: Set<CodeFixTaskType> = new Set<CodeFixTaskType>(ordered);

    for (const outcome of outcomes) {
      if (!seen.has(outcome.taskType)) {
        seen.add(outcome.taskType);
        ordered.push(outcome.taskType);
      }
    }

    for (const taskType of demotions.keys()) {
      if (!seen.has(taskType)) {
        seen.add(taskType);
        ordered.push(taskType);
      }
    }

    return ordered;
  }

  private static async readPendingApprovals(data: {
    projectId: ObjectID;
    props: DatabaseCommonInteractionProps;
    now: Date;
    degradedSources: Array<string>;
  }): Promise<{
    items: Array<ClosedLoopPendingApprovalItem>;
    totalCount: number;
  }> {
    if (!data.props.userId) {
      return { items: [], totalCount: 0 };
    }

    try {
      const result: UnifiedApprovalListResult =
        await UnifiedApprovalService.listPendingApprovals({
          projectId: data.projectId,
          userId: data.props.userId,
          props: data.props,
          options: {
            limit: CLOSED_LOOP_OVERVIEW_MAX_PENDING_APPROVALS,
            now: data.now,
          },
        });

      if (result.degradedEngines.length > 0) {
        data.degradedSources.push("approvals");
      }

      return {
        items: result.items.map(toPendingApprovalItem),
        totalCount: result.totalCount,
      };
    } catch (error) {
      if (isPermissionOrPlanError(error)) {
        return { items: [], totalCount: 0 };
      }

      logger.warn(
        `ClosedLoopOverviewReader: failed to read pending approvals for project ${data.projectId.toString()}: ${error}`,
      );
      data.degradedSources.push("approvals");
      return { items: [], totalCount: 0 };
    }
  }

  private static async readDetectedInsightsCount(data: {
    projectId: ObjectID;
    props: DatabaseCommonInteractionProps;
    windowStart: Date;
    degradedSources: Array<string>;
  }): Promise<number | null> {
    try {
      const count: PositiveNumber = await AIInsightService.countBy({
        query: {
          projectId: data.projectId,
          createdAt: QueryHelper.greaterThanEqualTo(data.windowStart),
        },
        props: data.props,
      });

      return count.toNumber();
    } catch (error) {
      if (isPermissionOrPlanError(error)) {
        return null;
      }

      logger.warn(
        `ClosedLoopOverviewReader: failed to count AI insights for project ${data.projectId.toString()}: ${error}`,
      );
      data.degradedSources.push("insights");
      return null;
    }
  }

  private static async readOutcomeStats(data: {
    props: DatabaseCommonInteractionProps;
    degradedSources: Array<string>;
  }): Promise<AIFixOutcomeStats | null> {
    try {
      return await AIAgentTaskPullRequestService.getOutcomeStats(data.props);
    } catch (error) {
      if (isPermissionOrPlanError(error)) {
        return null;
      }

      logger.warn(
        `ClosedLoopOverviewReader: failed to read AI fix outcome stats: ${error}`,
      );
      data.degradedSources.push("pull-request-outcomes");
      return null;
    }
  }

  private static async readReadableRepositories(data: {
    projectId: ObjectID;
    props: DatabaseCommonInteractionProps;
    scopedRepository: CodeRepository | null;
    degradedSources: Array<string>;
  }): Promise<Array<CodeRepository> | null> {
    if (data.scopedRepository) {
      return [data.scopedRepository];
    }

    try {
      return await CodeTaskAccess.listReadableRepositories({
        props: data.props,
        projectId: data.projectId,
      });
    } catch (error) {
      if (isPermissionOrPlanError(error)) {
        return null;
      }

      logger.warn(
        `ClosedLoopOverviewReader: failed to list readable repositories for project ${data.projectId.toString()}: ${error}`,
      );
      data.degradedSources.push("repositories");
      return [];
    }
  }

  private static async readLessonsCount(data: {
    projectId: ObjectID;
    repositories: ReadonlyArray<CodeRepository>;
    now: Date;
    degradedSources: Array<string>;
  }): Promise<number> {
    const cappedRepos: ReadonlyArray<CodeRepository> = data.repositories.slice(
      0,
      MAX_REPOSITORIES_FOR_LESSONS_AND_DEMOTIONS,
    );

    if (cappedRepos.length === 0) {
      return 0;
    }

    let total: number = 0;
    let hadFailure: boolean = false;

    const settled: Array<PromiseSettledResult<Array<CodeRepositoryLesson>>> =
      await Promise.allSettled(
        cappedRepos.map(
          async (
            repo: CodeRepository,
          ): Promise<Array<CodeRepositoryLesson>> => {
            const repoId: string = (repo.id || repo._id || "").toString();

            if (!repoId) {
              return [];
            }

            return await CodeRepositoryLessonStore.listLessons(
              data.projectId,
              repoId,
              { now: data.now },
            );
          },
        ),
      );

    for (const entry of settled) {
      if (entry.status === "fulfilled") {
        total += entry.value.length;
      } else {
        hadFailure = true;
      }
    }

    if (hadFailure) {
      data.degradedSources.push("lessons");
    }

    return total;
  }

  private static async readScopedHistoricalOutcomes(data: {
    projectId: ObjectID;
    props: DatabaseCommonInteractionProps;
    repositories: ReadonlyArray<CodeRepository>;
    codeRepositoryId?: ObjectID | undefined;
    windowStart: Date;
    now: Date;
  }): Promise<ScopedOutcomeLoadResult> {
    const projectIdStr: string = normalizeId(data.projectId);
    const readableRepoIds: Set<string> = new Set<string>();

    for (const repo of data.repositories) {
      const repoId: string = normalizeId(repo.id || repo._id);

      if (repoId) {
        readableRepoIds.add(repoId);
      }
    }

    let pullRequests: Array<AIAgentTaskPullRequest> = [];
    let degraded: boolean = false;

    try {
      pullRequests = await AIAgentTaskPullRequestService.findBy({
        query: {
          projectId: data.projectId,
          ...(data.codeRepositoryId
            ? { codeRepositoryId: data.codeRepositoryId }
            : {}),
          createdAt: QueryHelper.greaterThanEqualTo(data.windowStart),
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
        props: data.props,
      });
    } catch (error) {
      if (!isPermissionOrPlanError(error)) {
        logger.warn(
          `ClosedLoopOverviewReader: failed to read historical pull requests for project ${projectIdStr}: ${error}`,
        );
        degraded = true;
      }
      pullRequests = [];
    }

    const runIdStrings: Array<string> = [];
    const seenRunIds: Set<string> = new Set<string>();

    for (const pr of pullRequests) {
      const prProjectId: string = normalizeId(pr.projectId);
      const prRepoId: string = normalizeId(pr.codeRepositoryId);

      if (prProjectId !== projectIdStr) {
        continue;
      }

      if (
        readableRepoIds.size > 0 &&
        prRepoId &&
        !readableRepoIds.has(prRepoId)
      ) {
        continue;
      }

      const runIdStr: string = normalizeId(pr.aiRunId);

      if (
        runIdStr &&
        ObjectID.isValidUUID(runIdStr) &&
        !seenRunIds.has(runIdStr)
      ) {
        seenRunIds.add(runIdStr);
        runIdStrings.push(runIdStr);
      }
    }

    const taskTypeByRunId: Map<string, CodeFixTaskType> = new Map<
      string,
      CodeFixTaskType
    >();

    if (runIdStrings.length > 0 && data.props.userId) {
      try {
        const runs: Array<AIRun> = await AIRunService.findBy({
          query: {
            projectId: data.projectId,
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
          props: data.props,
        });

        for (const run of runs) {
          const runId: string = normalizeId(run.id || run._id);
          const runProjectId: string = normalizeId(run.projectId);

          if (!runId || (runProjectId && runProjectId !== projectIdStr)) {
            continue;
          }

          taskTypeByRunId.set(
            runId,
            CodeFixTaskTypeHelper.fromDatabaseValue(run.codeFixTaskType),
          );
        }
      } catch (error) {
        if (!isPermissionOrPlanError(error)) {
          logger.debug(
            `ClosedLoopOverviewReader: could not resolve AIRun task types for project ${projectIdStr}: ${error}`,
          );
        }
      }
    }

    const outcomes: Array<AutonomyTaskOutcomeRecord> = [];

    for (const pr of pullRequests) {
      const prProjectId: string = normalizeId(pr.projectId);
      const prRepoId: string = normalizeId(pr.codeRepositoryId);

      if (
        prProjectId !== projectIdStr ||
        !pr.pullRequestState ||
        !pr.createdAt
      ) {
        continue;
      }

      if (
        readableRepoIds.size > 0 &&
        prRepoId &&
        !readableRepoIds.has(prRepoId)
      ) {
        continue;
      }

      const runIdStr: string = normalizeId(pr.aiRunId);
      const taskType: CodeFixTaskType = runIdStr
        ? taskTypeByRunId.get(runIdStr) ?? CodeFixTaskType.FixException
        : CodeFixTaskType.FixException;

      outcomes.push({
        pullRequestId: pr.id?.toString() || pr._id?.toString(),
        pullRequestNumber: pr.pullRequestNumber,
        projectId: projectIdStr,
        codeRepositoryId: prRepoId || PROJECT_SCOPE_REPOSITORY_SENTINEL,
        taskType,
        pullRequestState: pr.pullRequestState,
        ciStatus: pr.ciStatus ?? null,
        productionStatus: pr.productionStatus ?? null,
        runnerVerificationStatus: pr.runnerVerificationStatus ?? null,
        createdAt: pr.createdAt,
        mergedAt: pr.mergedAt ?? null,
        settledAt: pr.productionStatusAt ?? pr.mergedAt ?? pr.createdAt,
      });
    }

    // Check active post-regression demotions across readable repositories.
    const demotionsByTaskType: Map<CodeFixTaskType, AutonomyDemotionRecord> =
      new Map<CodeFixTaskType, AutonomyDemotionRecord>();

    const repoIdsForDemotions: Array<string> = Array.from(
      readableRepoIds,
    ).slice(0, MAX_REPOSITORIES_FOR_LESSONS_AND_DEMOTIONS);
    const taskTypesToCheck: Set<CodeFixTaskType> = new Set<CodeFixTaskType>(
      CLOSED_LOOP_CORE_AUTONOMY_LANES,
    );

    for (const outcome of outcomes) {
      taskTypesToCheck.add(outcome.taskType);
    }

    if (repoIdsForDemotions.length > 0) {
      const checks: Array<Promise<AutonomyDemotionRecord | null>> = [];

      for (const repoId of repoIdsForDemotions) {
        for (const taskType of taskTypesToCheck) {
          checks.push(
            AutoMergeEligibilityGate.getActiveDemotion({
              projectId: data.projectId,
              codeRepositoryId: repoId,
              taskType,
            }).catch((): AutonomyDemotionRecord | null => {
              return null;
            }),
          );
        }
      }

      const demotionResults: Array<AutonomyDemotionRecord | null> =
        await Promise.all(checks);

      for (const record of demotionResults) {
        if (!record) {
          continue;
        }

        const existing: AutonomyDemotionRecord | undefined =
          demotionsByTaskType.get(record.taskType);

        if (
          !existing ||
          Date.parse(record.demotedAt) > Date.parse(existing.demotedAt)
        ) {
          demotionsByTaskType.set(record.taskType, record);
        }
      }
    }

    return {
      outcomes,
      demotionsByTaskType,
      degraded,
    };
  }

  private static async readProjectOptInSafe(
    projectId: ObjectID,
    degradedSources: Array<string>,
  ): Promise<AutonomyProjectOptInConfig | null> {
    try {
      return await AutoMergeEligibilityGate.getProjectOptIn(projectId);
    } catch (error) {
      if (!(error instanceof DatabaseNotConnectedException)) {
        logger.debug(
          `ClosedLoopOverviewReader: could not read project auto-merge opt-in: ${error}`,
        );
        degradedSources.push("autonomy-opt-in");
      }
      return null;
    }
  }

  private static async readRepositoryOptInSafe(
    projectId: ObjectID,
    codeRepositoryId: ObjectID,
    degradedSources: Array<string>,
  ): Promise<AutonomyRepositoryOptInConfig | null> {
    try {
      return await AutoMergeEligibilityGate.getRepositoryOptIn(
        projectId,
        codeRepositoryId,
      );
    } catch (error) {
      if (!(error instanceof DatabaseNotConnectedException)) {
        logger.debug(
          `ClosedLoopOverviewReader: could not read repository auto-merge opt-in: ${error}`,
        );
        degradedSources.push("autonomy-opt-in");
      }
      return null;
    }
  }

  /*
   * The project's AI switch, as its caller reads it - or null, shown as
   * unknown and never as Enabled (#13481), when it cannot be read. As the
   * overview's other reads, a refusal is the caller's to hold, and any
   * other failure is marked degraded.
   */
  private static async readProjectAiSwitchSafe(
    projectId: ObjectID,
    props: DatabaseCommonInteractionProps,
    degradedSources: Array<string>,
  ): Promise<boolean | null> {
    try {
      const project: Project | null = await ProjectService.findOneById({
        id: projectId,
        select: {
          _id: true,
          enableAi: true,
        },
        props,
      });

      return project ? project.enableAi !== false : null;
    } catch (error) {
      if (!isPermissionOrPlanError(error)) {
        logger.warn(
          `ClosedLoopOverviewReader: failed to read the AI switch of project ${projectId.toString()}: ${error}`,
        );
        degradedSources.push("project-ai");
      }

      return null;
    }
  }

  private static async readSloSummarySafe(
    projectId: ObjectID,
    props: DatabaseCommonInteractionProps,
    degradedSources: Array<string>,
  ): Promise<SloErrorBudgetEvaluation> {
    try {
      const slos: Array<ServiceLevelObjective> =
        await ServiceLevelObjectiveService.findBy({
          query: {
            projectId,
            isEnabled: true,
            isArchived: false,
          } as never,
          select: {
            _id: true,
            name: true,
            isEnabled: true,
            isArchived: true,
            sloStatus: true,
            deploymentsAllowed: true,
            deploymentsFrozenAt: true,
            currentErrorBudgetPolicyTierId: true,
            currentErrorBudgetPolicyTierName: true,
            errorBudgetRemainingPercentage: true,
            currentBurnRate: true,
          } as never,
          sort: { name: SortOrder.Ascending },
          limit: MAX_SLOS_SUMMARY_SCAN,
          skip: 0,
          props,
        });

      return evaluateSloErrorBudgetState(slos, [], []);
    } catch (error) {
      if (!isPermissionOrPlanError(error)) {
        logger.debug(
          `ClosedLoopOverviewReader: could not evaluate SLO freeze summary for project ${projectId.toString()}: ${error}`,
        );
        degradedSources.push("slo-status");
      }

      return evaluateSloErrorBudgetState([], [], []);
    }
  }

  /*
   * The project's enabled AI rules, as its caller may count them - or null,
   * shown as unknown and never as no rules (#13507), when they cannot be
   * counted. As the overview's other reads, a refusal is the caller's to
   * hold, and any other failure is marked degraded (#13500): it was
   * swallowed, and the overview said the project had no rules.
   */
  private static async readAutoRemediationRuleCountSafe(
    projectId: ObjectID,
    props: DatabaseCommonInteractionProps,
    degradedSources: Array<string>,
  ): Promise<number | null> {
    try {
      const count: PositiveNumber = await AutoRemediationRuleService.countBy({
        query: {
          projectId,
          isEnabled: true,
        },
        props,
      });

      return count.toNumber();
    } catch (error) {
      if (!isPermissionOrPlanError(error)) {
        logger.warn(
          `ClosedLoopOverviewReader: failed to count the AI rules of project ${projectId.toString()}: ${error}`,
        );
        degradedSources.push("auto-remediation-rules");
      }

      return null;
    }
  }

  /*
   * The project's Runners, whose sandboxes the overview sums up, as its
   * caller may read them - or null, a sandbox shown as unknown and never
   * as Not configured (#13507), when they cannot be read. As the
   * overview's other reads, a refusal is the caller's to hold, and any
   * other failure is marked degraded (#13500): it was swallowed, and the
   * overview said no Runner was set up.
   */
  private static async readRunnersSafe(
    projectId: ObjectID,
    props: DatabaseCommonInteractionProps,
    degradedSources: Array<string>,
  ): Promise<Array<Runner> | null> {
    try {
      return await RunnerService.findBy({
        query: {
          projectId,
        },
        select: {
          _id: true,
          hostInfo: true,
          connectionStatus: true,
        },
        limit: MAX_RUNNERS_SUMMARY_SCAN,
        skip: 0,
        props,
      });
    } catch (error) {
      if (!isPermissionOrPlanError(error)) {
        logger.warn(
          `ClosedLoopOverviewReader: failed to read the Runners of project ${projectId.toString()}: ${error}`,
        );
        degradedSources.push("runners");
      }

      return null;
    }
  }
}
