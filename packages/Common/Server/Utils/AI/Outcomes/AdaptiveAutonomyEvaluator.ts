import { DashboardClientUrl } from "../../../EnvironmentConfig";
import GlobalCache from "../../../Infrastructure/GlobalCache";
import AIInsightService from "../../../Services/AIInsightService";
import AIRunService from "../../../Services/AIRunService";
import AlertFeedService from "../../../Services/AlertFeedService";
import AutoRemediationRuleService from "../../../Services/AutoRemediationRuleService";
import AutoRemediationSuggestionService from "../../../Services/AutoRemediationSuggestionService";
import IncidentFeedService from "../../../Services/IncidentFeedService";
import ProjectService from "../../../Services/ProjectService";
import QueryHelper from "../../../Types/Database/QueryHelper";
import JobDeadline from "../../JobDeadline";
import logger, { LogAttributes } from "../../Logger";
import CaptureSpan from "../../Telemetry/CaptureSpan";
import { MINIMUM_TRUSTWORTHY_CORPUS_SIZE } from "../Eval/EvalScores";
import AIInsight from "../../../../Models/DatabaseModels/AIInsight";
import AIRun from "../../../../Models/DatabaseModels/AIRun";
import { AlertFeedEventType } from "../../../../Models/DatabaseModels/AlertFeed";
import AutoRemediationRule from "../../../../Models/DatabaseModels/AutoRemediationRule";
import AutoRemediationSuggestion from "../../../../Models/DatabaseModels/AutoRemediationSuggestion";
import { IncidentFeedEventType } from "../../../../Models/DatabaseModels/IncidentFeed";
import Project from "../../../../Models/DatabaseModels/Project";
import AIInsightHumanVerdict from "../../../../Types/AI/AIInsightHumanVerdict";
import AIInsightType from "../../../../Types/AI/AIInsightType";
import AIRunAutoGrade from "../../../../Types/AI/AIRunAutoGrade";
import AIRunStatus from "../../../../Types/AI/AIRunStatus";
import AIRunType from "../../../../Types/AI/AIRunType";
import URL from "../../../../Types/API/URL";
import AutoRemediationExecutionMode from "../../../../Types/AutoRemediation/AutoRemediationExecutionMode";
import AutoRemediationSuggestionStatus from "../../../../Types/AutoRemediation/AutoRemediationSuggestionStatus";
import AutoRemediationTriggerEntity from "../../../../Types/AutoRemediation/AutoRemediationTriggerEntity";
import SortOrder from "../../../../Types/BaseDatabase/SortOrder";
import { Yellow500 } from "../../../../Types/BrandColors";
import OneUptimeDate from "../../../../Types/Date";
import DatabaseNotConnectedException from "../../../../Types/Exception/DatabaseNotConnectedException";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import SafeHtml from "../../../../Types/SafeHtml";
import AdaptiveAutonomyPolicy, {
  AdaptiveAutonomyConfig,
  AdaptiveAutonomyOwnerNotification,
  AdaptiveAutonomyPromotionRecommendation,
  AdaptiveRuleHysteresisState,
  DEFAULT_DETECTOR_MAX_SENSITIVITY_MULTIPLIER,
  DEFAULT_DETECTOR_MIN_SENSITIVITY_MULTIPLIER,
  DetectorNoiseTuningAction,
  DetectorNoiseTuningEvaluation,
  DetectorNoiseTuningState,
  DetectorVerdictRecord,
  InvestigationGradeRecord,
  InvestigationHealthEvaluation,
  RuleDemotionEvaluation,
  RulePromotionEvaluation,
  RuleRunOutcome,
} from "../../../../Utils/AI/AdaptiveAutonomyPolicy";

/*
 * Adaptive Autonomy Evaluator (Issue #13196).
 *
 * Server-side orchestration closing the Eval-to-Policy loop without changing
 * Postgres schema:
 *
 *   1. Reads rolling AutoRemediationSuggestion outcomes and enabled
 *      AutoRemediationRule policies per project.
 *   2. Auto-demotes chronically failing FullAuto rules back to Suggest
 *      (approval required) via a Postgres conditional CAS update guarded by a
 *      Valkey/Redis cooldown fence, emits an audit log + timeline feed note,
 *      and emails project owners (HTML-escaped).
 *   3. Computes promotion-readiness recommendations for high-performing
 *      Suggest rules and caches them per project in GlobalCache.
 *   4. Reads rolling AIInsight human verdicts (Confirmed / Dismissed),
 *      computes bounded per-(project, insightType) detector sensitivity
 *      multipliers and chronic noise suppressions (with recovery decay), and
 *      caches them in GlobalCache for InsightScanner and detectors to read.
 *   5. Computes rolling AIRun.autoGrade investigation precision health
 *      respecting EvalScores.MINIMUM_TRUSTWORTHY_CORPUS_SIZE.
 *
 * Every read and write is tenant-scoped by projectId, bounded by explicit
 * query limits, keyset-paged across projects, and deadline-aware so worker
 * sweeps never overrun or pile up.
 */

// Maximum runtime for one scheduled sweep across projects (25 minutes).
export const ADAPTIVE_AUTONOMY_TIME_LIMIT_IN_MS: number = 25 * 60 * 1000;

// Stop starting new projects once less than this remains before the deadline.
export const ADAPTIVE_AUTONOMY_START_RESERVE_IN_MS: number = 2 * 60 * 1000;

// Projects read per keyset page.
export const ADAPTIVE_AUTONOMY_PROJECT_PAGE_SIZE: number = 100;

// Per-project query caps so a runaway tenant never starves the sweep.
export const ADAPTIVE_AUTONOMY_MAX_RULES_PER_PROJECT: number = 200;
export const ADAPTIVE_AUTONOMY_MAX_SUGGESTIONS_PER_PROJECT: number = 2000;
export const ADAPTIVE_AUTONOMY_MAX_INSIGHTS_PER_PROJECT: number = 2000;
export const ADAPTIVE_AUTONOMY_MAX_INVESTIGATIONS_PER_PROJECT: number = 1000;

// GlobalCache namespaces and explicit TTLs (#12180: every write names its TTL).
export const ADAPTIVE_AUTONOMY_DETECTOR_TUNING_NAMESPACE: string =
  "ai-adaptive-detector-tuning";
export const ADAPTIVE_AUTONOMY_RULE_STATE_NAMESPACE: string =
  "ai-adaptive-rule-state";
export const ADAPTIVE_AUTONOMY_PROMOTION_RECS_NAMESPACE: string =
  "ai-adaptive-promotion-recs";
export const ADAPTIVE_AUTONOMY_DEMOTION_FENCE_NAMESPACE: string =
  "ai-adaptive-demotion-fence";
export const ADAPTIVE_AUTONOMY_CURSOR_NAMESPACE: string =
  "ai-adaptive-autonomy-cursor";

const SECONDS_PER_DAY: number = 24 * 60 * 60;
export const ADAPTIVE_AUTONOMY_DETECTOR_TUNING_TTL_SECONDS: number =
  30 * SECONDS_PER_DAY;
export const ADAPTIVE_AUTONOMY_RULE_STATE_TTL_SECONDS: number =
  90 * SECONDS_PER_DAY;
export const ADAPTIVE_AUTONOMY_PROMOTION_RECS_TTL_SECONDS: number =
  7 * SECONDS_PER_DAY;
export const ADAPTIVE_AUTONOMY_CURSOR_TTL_SECONDS: number = 7 * SECONDS_PER_DAY;

const ALL_INSIGHT_TYPES: ReadonlyArray<AIInsightType> =
  Object.values(AIInsightType);

export interface DetectorEffectiveTuning {
  insightType: AIInsightType;
  sensitivityMultiplier: number;
  suppressed: boolean;
  suppressedFingerprints: Array<string>;
  dismissRate: number | null;
  verdictCount: number;
  lastEvaluatedAt: string | null;
}

export interface AdaptiveAutonomyDemotionRecord {
  evaluation: RuleDemotionEvaluation;
  applied: boolean;
  skippedReason?: "fence_active" | "cas_missed" | undefined;
  notification?: AdaptiveAutonomyOwnerNotification | undefined;
}

export interface AdaptiveAutonomyProjectReport {
  projectId: string;
  evaluatedAt: string;
  rulesEvaluated: number;
  demotions: Array<AdaptiveAutonomyDemotionRecord>;
  promotionEvaluations: Array<RulePromotionEvaluation>;
  promotionRecommendations: Array<AdaptiveAutonomyPromotionRecommendation>;
  detectorTunings: Array<DetectorNoiseTuningEvaluation>;
  investigationHealth: InvestigationHealthEvaluation;
  auditNotes: Array<string>;
}

export interface AdaptiveAutonomySweepResult {
  projectsEvaluated: number;
  projectsFailed: number;
  rulesDemoted: number;
  promotionRecommendations: number;
  detectorsAdjusted: number;
  stoppedAtDeadline: boolean;
}

export interface AdaptiveAutonomyConfigOverrides {
  demotion?: Partial<AdaptiveAutonomyConfig["demotion"]> | undefined;
  promotion?: Partial<AdaptiveAutonomyConfig["promotion"]> | undefined;
  detector?: Partial<AdaptiveAutonomyConfig["detector"]> | undefined;
  investigation?: Partial<AdaptiveAutonomyConfig["investigation"]> | undefined;
}

interface EvaluatorSweepState {
  deadline: JobDeadline;
  now: Date;
  jobName: string;
  config: AdaptiveAutonomyConfig;
  startAfter: ObjectID | null;
  lastStartedProjectId: ObjectID | null;
  stoppedAtDeadline: boolean;
  projectsEvaluated: number;
  projectsFailed: number;
  rulesDemoted: number;
  promotionRecommendations: number;
  detectorsAdjusted: number;
}

function getDefaultDetectorEffectiveTuning(
  insightType: AIInsightType,
): DetectorEffectiveTuning {
  return {
    insightType,
    sensitivityMultiplier: DEFAULT_DETECTOR_MIN_SENSITIVITY_MULTIPLIER,
    suppressed: false,
    suppressedFingerprints: [],
    dismissRate: null,
    verdictCount: 0,
    lastEvaluatedAt: null,
  };
}

function isCacheDisconnectedError(error: unknown): boolean {
  return error instanceof DatabaseNotConnectedException;
}

function logCacheReadFailure(context: string, error: unknown): void {
  if (isCacheDisconnectedError(error)) {
    logger.debug(`AdaptiveAutonomyEvaluator: ${context} (cache unavailable)`);
    return;
  }

  logger.warn(`AdaptiveAutonomyEvaluator: ${context}: ${error}`);
}

function parseStringArray(value: unknown): Array<string> {
  if (!Array.isArray(value)) {
    return [];
  }

  return value.filter((item: unknown): item is string => {
    return typeof item === "string" && item.trim().length > 0;
  });
}

function parseCachedDetectorState(
  raw: JSONObject | null,
): DetectorNoiseTuningState | null {
  if (!raw || typeof raw !== "object") {
    return null;
  }

  const rawMultiplier: unknown = raw["sensitivityMultiplier"];
  const sensitivityMultiplier: number =
    typeof rawMultiplier === "number"
      ? AdaptiveAutonomyPolicy.clampSensitivityMultiplier(
          rawMultiplier,
          DEFAULT_DETECTOR_MIN_SENSITIVITY_MULTIPLIER,
          DEFAULT_DETECTOR_MAX_SENSITIVITY_MULTIPLIER,
        )
      : DEFAULT_DETECTOR_MIN_SENSITIVITY_MULTIPLIER;

  const suppressed: boolean = raw["suppressed"] === true;
  const suppressedFingerprints: Array<string> = parseStringArray(
    raw["suppressedFingerprints"],
  );
  const dismissRate: number | null =
    typeof raw["dismissRate"] === "number" &&
    Number.isFinite(raw["dismissRate"])
      ? raw["dismissRate"]
      : null;
  const verdictCount: number =
    typeof raw["verdictCount"] === "number" &&
    Number.isFinite(raw["verdictCount"]) &&
    raw["verdictCount"] >= 0
      ? Math.floor(raw["verdictCount"])
      : 0;

  return {
    sensitivityMultiplier,
    suppressed,
    suppressedFingerprints,
    dismissRate,
    verdictCount,
    lastEvaluatedAt:
      typeof raw["lastEvaluatedAt"] === "string"
        ? raw["lastEvaluatedAt"]
        : null,
    lastVerdictAt:
      typeof raw["lastVerdictAt"] === "string" ? raw["lastVerdictAt"] : null,
    lastTightenedAt:
      typeof raw["lastTightenedAt"] === "string"
        ? raw["lastTightenedAt"]
        : null,
    action:
      typeof raw["action"] === "string"
        ? (raw["action"] as DetectorNoiseTuningAction)
        : undefined,
  };
}

function parseCachedRuleState(
  raw: JSONObject | null,
): AdaptiveRuleHysteresisState | null {
  if (!raw || typeof raw !== "object") {
    return null;
  }

  return {
    lastDemotedAt:
      typeof raw["lastDemotedAt"] === "string" ? raw["lastDemotedAt"] : null,
    lastPromotedAt:
      typeof raw["lastPromotedAt"] === "string" ? raw["lastPromotedAt"] : null,
    lastModeChangedAt:
      typeof raw["lastModeChangedAt"] === "string"
        ? raw["lastModeChangedAt"]
        : null,
    demotionCount:
      typeof raw["demotionCount"] === "number" &&
      Number.isFinite(raw["demotionCount"]) &&
      raw["demotionCount"] >= 0
        ? Math.floor(raw["demotionCount"])
        : 0,
    lastEvaluatedAt:
      typeof raw["lastEvaluatedAt"] === "string"
        ? raw["lastEvaluatedAt"]
        : null,
    lastAuditNote:
      typeof raw["lastAuditNote"] === "string" ? raw["lastAuditNote"] : null,
  };
}

function belongsToProject(
  rowProjectId: ObjectID | undefined | null,
  expectedProjectId: ObjectID,
): boolean {
  if (!rowProjectId) {
    return true;
  }

  return rowProjectId.toString() === expectedProjectId.toString();
}

export default class AdaptiveAutonomyEvaluator {
  public static resolveConfig(
    overrides?: AdaptiveAutonomyConfigOverrides | undefined,
  ): AdaptiveAutonomyConfig {
    return {
      demotion: AdaptiveAutonomyPolicy.resolveDemotionConfig(
        overrides?.demotion,
      ),
      promotion: AdaptiveAutonomyPolicy.resolvePromotionConfig({
        minCorpusSize: MINIMUM_TRUSTWORTHY_CORPUS_SIZE,
        ...overrides?.promotion,
      }),
      detector: AdaptiveAutonomyPolicy.resolveDetectorConfig({
        minVerdictCorpusSize: MINIMUM_TRUSTWORTHY_CORPUS_SIZE,
        ...overrides?.detector,
      }),
      investigation: AdaptiveAutonomyPolicy.resolveInvestigationConfig({
        minCorpusSize: MINIMUM_TRUSTWORTHY_CORPUS_SIZE,
        ...overrides?.investigation,
      }),
    };
  }

  public static getDetectorTuningCacheKey(
    projectId: ObjectID,
    insightType: AIInsightType,
  ): string {
    return `${projectId.toString()}:${insightType}`;
  }

  public static getRuleStateCacheKey(
    projectId: ObjectID,
    ruleId: ObjectID | string,
  ): string {
    return `${projectId.toString()}:${ruleId.toString()}`;
  }

  public static getDemotionFenceCacheKey(
    projectId: ObjectID,
    ruleId: ObjectID | string,
  ): string {
    return `${projectId.toString()}:${ruleId.toString()}`;
  }

  // Sweep across all AI-enabled projects, keyset-paged and stopping at deadline.
  @CaptureSpan()
  public static async evaluateAllProjects(options?: {
    deadline?: JobDeadline | undefined;
    now?: Date | undefined;
    config?: AdaptiveAutonomyConfigOverrides | undefined;
    jobName?: string | undefined;
  }): Promise<AdaptiveAutonomySweepResult> {
    const deadline: JobDeadline = options?.deadline || JobDeadline.none();
    const now: Date = options?.now || OneUptimeDate.getCurrentDate();
    const jobName: string = options?.jobName || "AI:EvaluateAdaptiveAutonomy";
    const config: AdaptiveAutonomyConfig = this.resolveConfig(options?.config);

    const state: EvaluatorSweepState = {
      deadline,
      now,
      jobName,
      config,
      startAfter: await this.readSweepCursor(jobName),
      lastStartedProjectId: null,
      stoppedAtDeadline: false,
      projectsEvaluated: 0,
      projectsFailed: 0,
      rulesDemoted: 0,
      promotionRecommendations: 0,
      detectorsAdjusted: 0,
    };

    const passes: Array<{
      afterId: ObjectID | null;
      beforeId: ObjectID | null;
    }> = state.startAfter
      ? [
          { afterId: state.startAfter, beforeId: null },
          { afterId: null, beforeId: state.startAfter },
        ]
      : [{ afterId: null, beforeId: null }];

    for (const pass of passes) {
      await this.evaluateProjectPass({
        afterId: pass.afterId,
        beforeId: pass.beforeId,
        state,
      });

      if (state.stoppedAtDeadline) {
        break;
      }
    }

    if (!state.stoppedAtDeadline) {
      await this.saveSweepCursor(jobName, null);
    }

    return {
      projectsEvaluated: state.projectsEvaluated,
      projectsFailed: state.projectsFailed,
      rulesDemoted: state.rulesDemoted,
      promotionRecommendations: state.promotionRecommendations,
      detectorsAdjusted: state.detectorsAdjusted,
      stoppedAtDeadline: state.stoppedAtDeadline,
    };
  }

  private static async evaluateProjectPass(data: {
    afterId: ObjectID | null;
    beforeId: ObjectID | null;
    state: EvaluatorSweepState;
  }): Promise<void> {
    let afterId: ObjectID | null = data.afterId;
    const endKey: string | null = data.beforeId
      ? data.beforeId.toString()
      : null;

    for (;;) {
      if (this.isOutOfTime(data.state.deadline)) {
        await this.stopSweepAtDeadline(data.state);
        return;
      }

      let projects: Array<Project>;

      try {
        projects = await ProjectService.findBy({
          query: afterId ? { _id: QueryHelper.greaterThan(afterId) } : {},
          select: {
            _id: true,
            name: true,
            enableAi: true,
          },
          sort: { _id: SortOrder.Ascending },
          limit: ADAPTIVE_AUTONOMY_PROJECT_PAGE_SIZE,
          skip: 0,
          props: { isRoot: true },
        });
      } catch (error) {
        logger.error(
          `AdaptiveAutonomyEvaluator: failed to list projects, stopping sweep: ${error}`,
        );
        await this.stopSweepAtDeadline(data.state);
        return;
      }

      if (projects.length === 0) {
        return;
      }

      let reachedEnd: boolean = false;

      for (const project of projects) {
        if (!project.id) {
          continue;
        }

        if (endKey && project.id.toString() >= endKey) {
          reachedEnd = true;
          break;
        }

        if (project.enableAi === false) {
          continue;
        }

        if (this.isOutOfTime(data.state.deadline)) {
          await this.stopSweepAtDeadline(data.state);
          return;
        }

        data.state.lastStartedProjectId = project.id;

        try {
          const report: AdaptiveAutonomyProjectReport =
            await this.evaluateProject({
              projectId: project.id,
              projectName: project.name,
              now: data.state.now,
              config: data.state.config,
            });

          data.state.projectsEvaluated++;
          data.state.rulesDemoted += report.demotions.filter(
            (record: AdaptiveAutonomyDemotionRecord): boolean => {
              return record.applied;
            },
          ).length;
          data.state.promotionRecommendations +=
            report.promotionRecommendations.length;
          data.state.detectorsAdjusted += report.detectorTunings.filter(
            (tuning: DetectorNoiseTuningEvaluation): boolean => {
              return tuning.changed;
            },
          ).length;
        } catch (error) {
          data.state.projectsFailed++;
          logger.error(
            `AdaptiveAutonomyEvaluator: evaluation failed for project ${project.id.toString()} — continuing: ${error}`,
            { projectId: project.id.toString() } as LogAttributes,
          );
        }
      }

      if (
        data.state.stoppedAtDeadline ||
        reachedEnd ||
        projects.length < ADAPTIVE_AUTONOMY_PROJECT_PAGE_SIZE
      ) {
        return;
      }

      afterId = projects[projects.length - 1]!.id!;
    }
  }

  private static isOutOfTime(deadline: JobDeadline): boolean {
    if (deadline.hasPassed()) {
      return true;
    }

    const remainingMs: number | null = deadline.getRemainingMs(
      OneUptimeDate.getCurrentDate(),
    );

    return (
      remainingMs !== null &&
      remainingMs < ADAPTIVE_AUTONOMY_START_RESERVE_IN_MS
    );
  }

  private static async stopSweepAtDeadline(
    state: EvaluatorSweepState,
  ): Promise<void> {
    if (state.stoppedAtDeadline) {
      return;
    }

    state.stoppedAtDeadline = true;

    const cursorId: ObjectID | null =
      state.lastStartedProjectId || state.startAfter;
    await this.saveSweepCursor(state.jobName, cursorId);
  }

  private static async readSweepCursor(
    jobName: string,
  ): Promise<ObjectID | null> {
    try {
      const value: string | null = await GlobalCache.getString(
        ADAPTIVE_AUTONOMY_CURSOR_NAMESPACE,
        jobName,
      );

      if (!value) {
        return null;
      }

      return new ObjectID(value);
    } catch (error) {
      logCacheReadFailure(`could not read sweep cursor for ${jobName}`, error);
      return null;
    }
  }

  private static async saveSweepCursor(
    jobName: string,
    projectId: ObjectID | null,
  ): Promise<void> {
    try {
      if (!projectId) {
        await GlobalCache.deleteKey(
          ADAPTIVE_AUTONOMY_CURSOR_NAMESPACE,
          jobName,
        );
        return;
      }

      await GlobalCache.setString(
        ADAPTIVE_AUTONOMY_CURSOR_NAMESPACE,
        jobName,
        projectId.toString(),
        {
          expiresInSeconds: ADAPTIVE_AUTONOMY_CURSOR_TTL_SECONDS,
        },
      );
    } catch (error) {
      logCacheReadFailure(`could not save sweep cursor for ${jobName}`, error);
    }
  }

  /*
   * Evaluates one project's rules, insight detectors, and investigation health:
   * applies safe demotions, persists per-project detector tuning and promotion
   * recommendations in GlobalCache, emits audit logs/timeline notes, and
   * notifies project owners on demotion.
   */
  @CaptureSpan()
  public static async evaluateProject(options: {
    projectId: ObjectID;
    projectName?: string | undefined;
    now?: Date | undefined;
    config?: AdaptiveAutonomyConfigOverrides | undefined;
  }): Promise<AdaptiveAutonomyProjectReport> {
    const projectId: ObjectID = options.projectId;
    const now: Date = options.now || OneUptimeDate.getCurrentDate();
    const config: AdaptiveAutonomyConfig = this.resolveConfig(options.config);
    const auditNotes: Array<string> = [];

    const maxLookbackDays: number = Math.max(
      config.demotion.lookbackWindowDays,
      config.promotion.lookbackWindowDays,
      config.detector.lookbackWindowDays,
      config.investigation.lookbackWindowDays,
    );
    const lookbackStart: Date = OneUptimeDate.addRemoveDurationInDays(
      now,
      -maxLookbackDays,
    );

    const [rules, suggestions, insights, investigations]: [
      Array<AutoRemediationRule>,
      Array<AutoRemediationSuggestion>,
      Array<AIInsight>,
      Array<AIRun>,
    ] = await Promise.all([
      this.readEnabledFixingRules(projectId),
      this.readRollingSuggestions(projectId, lookbackStart),
      this.readRollingInsightVerdicts(projectId, lookbackStart),
      this.readRollingInvestigationGrades(projectId, lookbackStart),
    ]);

    // Group suggestions by ruleId (strict tenant isolation defense-in-depth).
    const suggestionsByRuleId: Map<
      string,
      Array<AutoRemediationSuggestion>
    > = new Map();

    for (const suggestion of suggestions) {
      if (!belongsToProject(suggestion.projectId, projectId)) {
        continue;
      }

      const ruleIdStr: string | undefined =
        suggestion.autoRemediationRuleId?.toString();

      if (!ruleIdStr) {
        continue;
      }

      const bucket: Array<AutoRemediationSuggestion> =
        suggestionsByRuleId.get(ruleIdStr) || [];
      bucket.push(suggestion);
      suggestionsByRuleId.set(ruleIdStr, bucket);
    }

    const demotions: Array<AdaptiveAutonomyDemotionRecord> = [];
    const promotionEvaluations: Array<RulePromotionEvaluation> = [];
    const promotionRecommendations: Array<AdaptiveAutonomyPromotionRecommendation> =
      [];

    for (const rule of rules) {
      if (!rule.id || !belongsToProject(rule.projectId, projectId)) {
        continue;
      }

      const ruleIdStr: string = rule.id.toString();
      const ruleName: string = rule.name || "AI Rule";
      const ruleSuggestions: Array<AutoRemediationSuggestion> =
        suggestionsByRuleId.get(ruleIdStr) || [];
      const outcomes: Array<RuleRunOutcome> = ruleSuggestions
        .filter((suggestion: AutoRemediationSuggestion): boolean => {
          return Boolean(suggestion.status && suggestion.createdAt);
        })
        .map((suggestion: AutoRemediationSuggestion): RuleRunOutcome => {
          return {
            suggestionId: suggestion.id?.toString(),
            executedAt: new Date(
              suggestion.verificationCompletedAt ||
                suggestion.approvedAt ||
                suggestion.createdAt!,
            ),
            status: suggestion.status as AutoRemediationSuggestionStatus,
            verificationStatus: suggestion.verificationStatus || null,
            incidentId: suggestion.incidentId?.toString(),
            alertId: suggestion.alertId?.toString(),
          };
        });

      const cachedRuleState: AdaptiveRuleHysteresisState | null =
        await this.getRuleHysteresisState(projectId, rule.id);
      const effectiveRuleState: AdaptiveRuleHysteresisState | null =
        this.mergeRuleStateWithRow(cachedRuleState, rule);

      if (rule.executionMode === AutoRemediationExecutionMode.FullAuto) {
        const evaluation: RuleDemotionEvaluation =
          AdaptiveAutonomyPolicy.evaluateRuleDemotion({
            ruleId: ruleIdStr,
            ruleName,
            projectId: projectId.toString(),
            currentMode: rule.executionMode,
            outcomes,
            previousState: effectiveRuleState,
            now,
            config: config.demotion,
          });

        if (evaluation.shouldDemote) {
          const record: AdaptiveAutonomyDemotionRecord =
            await this.applySafeRuleDemotion({
              projectId,
              projectName: options.projectName,
              rule,
              ruleSuggestions,
              evaluation,
              previousState: effectiveRuleState,
              cooldownHours: config.demotion.hysteresisCooldownHours,
              now,
            });
          demotions.push(record);

          if (record.applied && record.notification) {
            auditNotes.push(record.notification.auditMarkdown);
          }
        }
      } else if (rule.executionMode === AutoRemediationExecutionMode.Suggest) {
        const evaluation: RulePromotionEvaluation =
          AdaptiveAutonomyPolicy.evaluateRulePromotionReadiness({
            ruleId: ruleIdStr,
            ruleName,
            projectId: projectId.toString(),
            currentMode: rule.executionMode,
            outcomes,
            previousState: effectiveRuleState,
            now,
            config: config.promotion,
          });

        promotionEvaluations.push(evaluation);

        if (evaluation.isReadyForPromotion) {
          const recommendation: AdaptiveAutonomyPromotionRecommendation =
            AdaptiveAutonomyPolicy.buildPromotionRecommendationSummary({
              evaluation,
              now,
            });
          promotionRecommendations.push(recommendation);
        }
      }
    }

    await this.savePromotionRecommendations(
      projectId,
      promotionRecommendations,
      now,
    );

    // Evaluate per-(projectId, insightType) detector noise and recovery decay.
    const detectorTunings: Array<DetectorNoiseTuningEvaluation> =
      await this.evaluateAndPersistDetectorTunings({
        projectId,
        insights,
        now,
        config: config.detector,
      });

    for (const tuning of detectorTunings) {
      if (tuning.changed) {
        const note: string =
          AdaptiveAutonomyPolicy.buildDetectorTuningAuditNote(tuning);
        auditNotes.push(note);
        logger.info(note, {
          projectId: projectId.toString(),
        } as LogAttributes);
      }
    }

    // Evaluate rolling investigation auto-grade health.
    const gradeRecords: Array<InvestigationGradeRecord> = investigations
      .filter((run: AIRun): boolean => {
        return Boolean(
          belongsToProject(run.projectId, projectId) &&
            run.autoGrade &&
            (run.autoGradeAt || run.createdAt),
        );
      })
      .map((run: AIRun): InvestigationGradeRecord => {
        return {
          runId: run.id?.toString(),
          autoGrade: run.autoGrade as AIRunAutoGrade,
          gradedAt: new Date(run.autoGradeAt || run.createdAt!),
        };
      });

    const investigationHealth: InvestigationHealthEvaluation =
      AdaptiveAutonomyPolicy.evaluateProjectInvestigationHealth({
        projectId: projectId.toString(),
        grades: gradeRecords,
        now,
        config: config.investigation,
      });

    if (investigationHealth.belowSafetyFloor) {
      const healthNote: string =
        `Adaptive Autonomy investigation health warning for project ${projectId.toString()}: ` +
        `rolling ${investigationHealth.lookbackWindowDays}d auto-grade precision is ` +
        `${Math.round((investigationHealth.precisionRate || 0) * 100)}% ` +
        `(${investigationHealth.matchCount}/${investigationHealth.gradedCount}), ` +
        `below ${Math.round(investigationHealth.safetyFloorRate * 100)}% floor.`;
      auditNotes.push(healthNote);
      logger.warn(healthNote, {
        projectId: projectId.toString(),
      } as LogAttributes);
    }

    return {
      projectId: projectId.toString(),
      evaluatedAt: now.toISOString(),
      rulesEvaluated: rules.length,
      demotions,
      promotionEvaluations,
      promotionRecommendations,
      detectorTunings,
      investigationHealth,
      auditNotes,
    };
  }

  /*
   * Look up the active adaptive tuning for one (project, detector).
   * Fail-safe: returns baseline (1.0x, unsuppressed) on cache miss or error.
   */
  public static async getDetectorTuning(
    projectId: ObjectID,
    insightType: AIInsightType,
  ): Promise<DetectorEffectiveTuning> {
    try {
      const raw: JSONObject | null = await GlobalCache.getJSONObject(
        ADAPTIVE_AUTONOMY_DETECTOR_TUNING_NAMESPACE,
        this.getDetectorTuningCacheKey(projectId, insightType),
      );
      const parsed: DetectorNoiseTuningState | null =
        parseCachedDetectorState(raw);

      if (!parsed) {
        return getDefaultDetectorEffectiveTuning(insightType);
      }

      return {
        insightType,
        sensitivityMultiplier: parsed.sensitivityMultiplier,
        suppressed: parsed.suppressed,
        suppressedFingerprints: parsed.suppressedFingerprints,
        dismissRate: parsed.dismissRate ?? null,
        verdictCount: parsed.verdictCount ?? 0,
        lastEvaluatedAt:
          typeof parsed.lastEvaluatedAt === "string"
            ? parsed.lastEvaluatedAt
            : null,
      };
    } catch (error) {
      logCacheReadFailure(
        `could not read detector tuning for project ${projectId.toString()} (${insightType})`,
        error,
      );
      return getDefaultDetectorEffectiveTuning(insightType);
    }
  }

  /*
   * Batched lookup of all detector tunings for a project in one Redis MGET.
   * Fail-safe: returns baseline defaults on miss or cache error.
   */
  public static async getAllDetectorTunings(
    projectId: ObjectID,
  ): Promise<Record<AIInsightType, DetectorEffectiveTuning>> {
    const defaults: Record<AIInsightType, DetectorEffectiveTuning> =
      {} as Record<AIInsightType, DetectorEffectiveTuning>;

    for (const insightType of ALL_INSIGHT_TYPES) {
      defaults[insightType] = getDefaultDetectorEffectiveTuning(insightType);
    }

    const keys: Array<string> = ALL_INSIGHT_TYPES.map(
      (insightType: AIInsightType): string => {
        return this.getDetectorTuningCacheKey(projectId, insightType);
      },
    );

    try {
      const rawObjects: Array<JSONObject | null> =
        await GlobalCache.getJSONObjects(
          ADAPTIVE_AUTONOMY_DETECTOR_TUNING_NAMESPACE,
          keys,
        );

      for (let i: number = 0; i < ALL_INSIGHT_TYPES.length; i++) {
        const insightType: AIInsightType = ALL_INSIGHT_TYPES[i]!;
        const parsed: DetectorNoiseTuningState | null =
          parseCachedDetectorState(rawObjects[i] || null);

        if (parsed) {
          defaults[insightType] = {
            insightType,
            sensitivityMultiplier: parsed.sensitivityMultiplier,
            suppressed: parsed.suppressed,
            suppressedFingerprints: parsed.suppressedFingerprints,
            dismissRate: parsed.dismissRate ?? null,
            verdictCount: parsed.verdictCount ?? 0,
            lastEvaluatedAt:
              typeof parsed.lastEvaluatedAt === "string"
                ? parsed.lastEvaluatedAt
                : null,
          };
        }
      }
    } catch (error) {
      logCacheReadFailure(
        `could not read detector tunings for project ${projectId.toString()}`,
        error,
      );
    }

    return defaults;
  }

  // Read cached promotion-readiness recommendations for a project.
  public static async getPromotionRecommendations(
    projectId: ObjectID,
  ): Promise<Array<AdaptiveAutonomyPromotionRecommendation>> {
    try {
      const raw: JSONObject | null = await GlobalCache.getJSONObject(
        ADAPTIVE_AUTONOMY_PROMOTION_RECS_NAMESPACE,
        projectId.toString(),
      );

      if (!raw || !Array.isArray(raw["recommendations"])) {
        return [];
      }

      const recommendations: Array<AdaptiveAutonomyPromotionRecommendation> =
        [];

      for (const item of raw["recommendations"]) {
        if (!item || typeof item !== "object" || Array.isArray(item)) {
          continue;
        }

        const record: Record<string, unknown> = item as Record<string, unknown>;

        if (
          typeof record["ruleId"] !== "string" ||
          typeof record["ruleName"] !== "string" ||
          typeof record["projectId"] !== "string" ||
          record["projectId"] !== projectId.toString()
        ) {
          continue;
        }

        recommendations.push(
          record as unknown as AdaptiveAutonomyPromotionRecommendation,
        );
      }

      return recommendations;
    } catch (error) {
      logCacheReadFailure(
        `could not read promotion recommendations for project ${projectId.toString()}`,
        error,
      );
      return [];
    }
  }

  // Read cached hysteresis state for a rule.
  public static async getRuleHysteresisState(
    projectId: ObjectID,
    ruleId: ObjectID,
  ): Promise<AdaptiveRuleHysteresisState | null> {
    try {
      const raw: JSONObject | null = await GlobalCache.getJSONObject(
        ADAPTIVE_AUTONOMY_RULE_STATE_NAMESPACE,
        this.getRuleStateCacheKey(projectId, ruleId),
      );
      return parseCachedRuleState(raw);
    } catch (error) {
      logCacheReadFailure(
        `could not read rule hysteresis state for project ${projectId.toString()} rule ${ruleId.toString()}`,
        error,
      );
      return null;
    }
  }

  /*
   * If an operator manually edited the rule (e.g. re-enabled FullAuto) after
   * our last demotion, incorporate rule.updatedAt as lastModeChangedAt so
   * stale pre-demotion failures do not immediately re-trip the rule.
   */
  private static mergeRuleStateWithRow(
    cached: AdaptiveRuleHysteresisState | null,
    rule: AutoRemediationRule,
  ): AdaptiveRuleHysteresisState | null {
    if (!cached) {
      return null;
    }

    const updatedAtMs: number | null = rule.updatedAt
      ? new Date(rule.updatedAt).getTime()
      : null;
    const lastDemotedMs: number | null = cached.lastDemotedAt
      ? new Date(cached.lastDemotedAt).getTime()
      : null;
    const lastModeChangedMs: number | null = cached.lastModeChangedAt
      ? new Date(cached.lastModeChangedAt).getTime()
      : null;

    if (
      updatedAtMs !== null &&
      Number.isFinite(updatedAtMs) &&
      lastDemotedMs !== null &&
      Number.isFinite(lastDemotedMs) &&
      updatedAtMs > lastDemotedMs &&
      (lastModeChangedMs === null || updatedAtMs > lastModeChangedMs)
    ) {
      return {
        ...cached,
        lastModeChangedAt: new Date(updatedAtMs).toISOString(),
      };
    }

    return cached;
  }

  private static async applySafeRuleDemotion(data: {
    projectId: ObjectID;
    projectName?: string | undefined;
    rule: AutoRemediationRule;
    ruleSuggestions: Array<AutoRemediationSuggestion>;
    evaluation: RuleDemotionEvaluation;
    previousState: AdaptiveRuleHysteresisState | null;
    cooldownHours: number;
    now: Date;
  }): Promise<AdaptiveAutonomyDemotionRecord> {
    const ruleId: ObjectID = data.rule.id!;
    const fenceTtlSeconds: number = Math.max(
      60,
      Math.round(data.cooldownHours * 60 * 60),
    );
    const fenceKey: string = this.getDemotionFenceCacheKey(
      data.projectId,
      ruleId,
    );

    try {
      const acquired: boolean = await GlobalCache.setStringIfNotExists(
        ADAPTIVE_AUTONOMY_DEMOTION_FENCE_NAMESPACE,
        fenceKey,
        data.now.toISOString(),
        { expiresInSeconds: fenceTtlSeconds },
      );

      if (!acquired) {
        return {
          evaluation: data.evaluation,
          applied: false,
          skippedReason: "fence_active",
        };
      }
    } catch (error) {
      /*
       * Fail-safe: if Redis is unavailable, fall through to Postgres CAS so a
       * cache outage never prevents demoting a failing autonomous rule.
       */
      logCacheReadFailure(
        `demotion fence unavailable for rule ${ruleId.toString()}; relying on Postgres CAS`,
        error,
      );
    }

    const updatedCount: number = await AutoRemediationRuleService.updateOneBy({
      query: {
        _id: ruleId,
        projectId: data.projectId,
        executionMode: AutoRemediationExecutionMode.FullAuto,
      },
      data: {
        executionMode: AutoRemediationExecutionMode.Suggest,
      },
      props: { isRoot: true },
    });

    if (updatedCount === 0) {
      return {
        evaluation: data.evaluation,
        applied: false,
        skippedReason: "cas_missed",
      };
    }

    const dashboardPath: string =
      data.rule.triggerEntityType === AutoRemediationTriggerEntity.Alert
        ? "alerts/ai/settings"
        : "incidents/ai/settings";

    const notification: AdaptiveAutonomyOwnerNotification =
      AdaptiveAutonomyPolicy.buildDemotionOwnerNotification({
        evaluation: data.evaluation,
        projectName: data.projectName,
        dashboardPath,
      });

    await this.saveRuleHysteresisState(data.projectId, ruleId, {
      lastDemotedAt: data.now.toISOString(),
      lastPromotedAt: data.previousState?.lastPromotedAt || null,
      lastModeChangedAt: data.now.toISOString(),
      demotionCount: (data.previousState?.demotionCount || 0) + 1,
      lastEvaluatedAt: data.now.toISOString(),
      lastAuditNote: notification.auditMarkdown,
    });

    logger.info(
      `AdaptiveAutonomyEvaluator: auto-demoted rule "${notification.ruleName}" (${ruleId.toString()}) in project ${data.projectId.toString()} from ${notification.previousMode} to ${notification.newMode} (verified=${data.evaluation.verifiedCount}/${data.evaluation.settledRuns}).`,
      { projectId: data.projectId.toString() } as LogAttributes,
    );

    await this.postDemotionTimelineNote({
      projectId: data.projectId,
      ruleSuggestions: data.ruleSuggestions,
      auditMarkdown: notification.auditMarkdown,
    });

    await this.sendDemotionOwnerEmail({
      projectId: data.projectId,
      notification,
    });

    return {
      evaluation: data.evaluation,
      applied: true,
      notification,
    };
  }

  private static async saveRuleHysteresisState(
    projectId: ObjectID,
    ruleId: ObjectID,
    state: AdaptiveRuleHysteresisState,
  ): Promise<void> {
    try {
      await GlobalCache.setJSON(
        ADAPTIVE_AUTONOMY_RULE_STATE_NAMESPACE,
        this.getRuleStateCacheKey(projectId, ruleId),
        {
          lastDemotedAt:
            state.lastDemotedAt instanceof Date
              ? state.lastDemotedAt.toISOString()
              : state.lastDemotedAt || null,
          lastPromotedAt:
            state.lastPromotedAt instanceof Date
              ? state.lastPromotedAt.toISOString()
              : state.lastPromotedAt || null,
          lastModeChangedAt:
            state.lastModeChangedAt instanceof Date
              ? state.lastModeChangedAt.toISOString()
              : state.lastModeChangedAt || null,
          demotionCount: state.demotionCount || 0,
          lastEvaluatedAt:
            state.lastEvaluatedAt instanceof Date
              ? state.lastEvaluatedAt.toISOString()
              : state.lastEvaluatedAt || null,
          lastAuditNote: state.lastAuditNote || null,
        } as JSONObject,
        { expiresInSeconds: ADAPTIVE_AUTONOMY_RULE_STATE_TTL_SECONDS },
      );
    } catch (error) {
      logCacheReadFailure(
        `could not persist rule hysteresis state for project ${projectId.toString()} rule ${ruleId.toString()}`,
        error,
      );
    }
  }

  private static async savePromotionRecommendations(
    projectId: ObjectID,
    recommendations: Array<AdaptiveAutonomyPromotionRecommendation>,
    now: Date,
  ): Promise<void> {
    try {
      await GlobalCache.setJSON(
        ADAPTIVE_AUTONOMY_PROMOTION_RECS_NAMESPACE,
        projectId.toString(),
        {
          evaluatedAt: now.toISOString(),
          recommendations: recommendations as unknown as Array<JSONObject>,
        } as JSONObject,
        { expiresInSeconds: ADAPTIVE_AUTONOMY_PROMOTION_RECS_TTL_SECONDS },
      );
    } catch (error) {
      logCacheReadFailure(
        `could not persist promotion recommendations for project ${projectId.toString()}`,
        error,
      );
    }
  }

  private static async evaluateAndPersistDetectorTunings(data: {
    projectId: ObjectID;
    insights: Array<AIInsight>;
    now: Date;
    config: AdaptiveAutonomyConfig["detector"];
  }): Promise<Array<DetectorNoiseTuningEvaluation>> {
    const verdictsByType: Map<
      AIInsightType,
      Array<DetectorVerdictRecord>
    > = new Map();

    for (const insight of data.insights) {
      if (
        !belongsToProject(insight.projectId, data.projectId) ||
        !insight.insightType ||
        !insight.humanVerdict
      ) {
        continue;
      }

      const verdictAt: Date | undefined =
        insight.humanVerdictAt || insight.updatedAt || insight.createdAt;

      if (!verdictAt) {
        continue;
      }

      const list: Array<DetectorVerdictRecord> =
        verdictsByType.get(insight.insightType) || [];
      list.push({
        insightId: insight.id?.toString(),
        verdict: insight.humanVerdict as AIInsightHumanVerdict,
        verdictAt: new Date(verdictAt),
        fingerprint: insight.fingerprint || null,
      });
      verdictsByType.set(insight.insightType, list);
    }

    const keys: Array<string> = ALL_INSIGHT_TYPES.map(
      (insightType: AIInsightType): string => {
        return this.getDetectorTuningCacheKey(data.projectId, insightType);
      },
    );

    let cachedRaw: Array<JSONObject | null> = ALL_INSIGHT_TYPES.map(() => {
      return null;
    });

    try {
      cachedRaw = await GlobalCache.getJSONObjects(
        ADAPTIVE_AUTONOMY_DETECTOR_TUNING_NAMESPACE,
        keys,
      );
    } catch (error) {
      logCacheReadFailure(
        `could not batch-read detector tuning states for project ${data.projectId.toString()}`,
        error,
      );
    }

    const evaluations: Array<DetectorNoiseTuningEvaluation> = [];

    for (let i: number = 0; i < ALL_INSIGHT_TYPES.length; i++) {
      const insightType: AIInsightType = ALL_INSIGHT_TYPES[i]!;
      const verdicts: Array<DetectorVerdictRecord> =
        verdictsByType.get(insightType) || [];
      const previousState: DetectorNoiseTuningState | null =
        parseCachedDetectorState(cachedRaw[i] || null);

      // Idle detectors with zero verdicts and no prior tuned state need no work or cache writes.
      if (verdicts.length === 0 && !previousState) {
        continue;
      }

      const evaluation: DetectorNoiseTuningEvaluation =
        AdaptiveAutonomyPolicy.evaluateDetectorNoiseTuning({
          projectId: data.projectId.toString(),
          insightType,
          verdicts,
          previousTuning: previousState,
          now: data.now,
          config: data.config,
        });

      evaluations.push(evaluation);

      const isDefaultBaseline: boolean =
        evaluation.sensitivityMultiplier ===
          DEFAULT_DETECTOR_MIN_SENSITIVITY_MULTIPLIER &&
        !evaluation.suppressed &&
        evaluation.suppressedFingerprints.length === 0 &&
        evaluation.totalVerdicts === 0;

      try {
        if (isDefaultBaseline && previousState) {
          await GlobalCache.deleteKey(
            ADAPTIVE_AUTONOMY_DETECTOR_TUNING_NAMESPACE,
            keys[i]!,
          );
        } else {
          await GlobalCache.setJSON(
            ADAPTIVE_AUTONOMY_DETECTOR_TUNING_NAMESPACE,
            keys[i]!,
            {
              sensitivityMultiplier: evaluation.sensitivityMultiplier,
              suppressed: evaluation.suppressed,
              suppressedFingerprints: evaluation.suppressedFingerprints,
              dismissRate: evaluation.dismissRate,
              verdictCount: evaluation.totalVerdicts,
              lastEvaluatedAt: evaluation.evaluatedAt.toISOString(),
              lastVerdictAt: evaluation.lastVerdictAt
                ? evaluation.lastVerdictAt.toISOString()
                : null,
              lastTightenedAt: evaluation.lastTightenedAt
                ? evaluation.lastTightenedAt.toISOString()
                : null,
              action: evaluation.action,
            } as JSONObject,
            { expiresInSeconds: ADAPTIVE_AUTONOMY_DETECTOR_TUNING_TTL_SECONDS },
          );
        }
      } catch (error) {
        logCacheReadFailure(
          `could not persist detector tuning for project ${data.projectId.toString()} (${insightType})`,
          error,
        );
      }
    }

    return evaluations;
  }

  /*
   * Posts the demotion audit note to the newest failed suggestion's incident
   * or alert timeline. Never throws.
   */
  private static async postDemotionTimelineNote(data: {
    projectId: ObjectID;
    ruleSuggestions: Array<AutoRemediationSuggestion>;
    auditMarkdown: string;
  }): Promise<void> {
    const candidate: AutoRemediationSuggestion | undefined =
      data.ruleSuggestions.find(
        (suggestion: AutoRemediationSuggestion): boolean => {
          return Boolean(
            belongsToProject(suggestion.projectId, data.projectId) &&
              (suggestion.incidentId || suggestion.alertId),
          );
        },
      );

    if (!candidate) {
      return;
    }

    try {
      if (candidate.incidentId) {
        await IncidentFeedService.createIncidentFeedItem({
          incidentId: candidate.incidentId,
          projectId: data.projectId,
          incidentFeedEventType: IncidentFeedEventType.AutoRemediation,
          displayColor: Yellow500,
          feedInfoInMarkdown: data.auditMarkdown,
          workspaceNotification: {
            sendWorkspaceNotification: false,
          },
        });
      } else if (candidate.alertId) {
        await AlertFeedService.createAlertFeedItem({
          alertId: candidate.alertId,
          projectId: data.projectId,
          alertFeedEventType: AlertFeedEventType.AutoRemediation,
          displayColor: Yellow500,
          feedInfoInMarkdown: data.auditMarkdown,
          workspaceNotification: {
            sendWorkspaceNotification: false,
          },
        });
      }
    } catch (error) {
      logger.error(
        `AdaptiveAutonomyEvaluator: failed to post demotion timeline note for project ${data.projectId.toString()}: ${error}`,
        { projectId: data.projectId.toString() } as LogAttributes,
      );
    }
  }

  /*
   * Emails project owners about an auto-demoted rule. All dynamic values are
   * HTML-escaped because ProjectService.sendEmailToProjectOwners renders the
   * body inside a Handlebars triple-stache block. Never throws.
   */
  private static async sendDemotionOwnerEmail(data: {
    projectId: ObjectID;
    notification: AdaptiveAutonomyOwnerNotification;
  }): Promise<void> {
    try {
      const htmlBody: string = this.buildDemotionOwnerEmailHtml({
        projectId: data.projectId,
        notification: data.notification,
      });

      await ProjectService.sendEmailToProjectOwners(
        data.projectId,
        data.notification.subject,
        htmlBody,
      );
    } catch (error) {
      logger.error(
        `AdaptiveAutonomyEvaluator: failed to email owners of project ${data.projectId.toString()} about demoted rule ${data.notification.ruleId}: ${error}`,
        { projectId: data.projectId.toString() } as LogAttributes,
      );
    }
  }

  public static buildDemotionOwnerEmailHtml(data: {
    projectId: ObjectID;
    notification: AdaptiveAutonomyOwnerNotification;
  }): string {
    const parts: Array<string> = [
      SafeHtml.escape(data.notification.summaryText),
    ];

    try {
      const rulesUrl: string = URL.fromString(DashboardClientUrl.toString())
        .addRoute(
          `/${data.projectId.toString()}/${data.notification.dashboardPath}`,
        )
        .toString();

      parts.push(
        `Review AI rule settings here: <a href="${SafeHtml.escape(rulesUrl)}">${SafeHtml.escape(rulesUrl)}</a>`,
      );
    } catch {
      // Omit link if DashboardClientUrl is malformed in a test environment.
    }

    return parts.join(" <br/> <br/> ");
  }

  private static async readEnabledFixingRules(
    projectId: ObjectID,
  ): Promise<Array<AutoRemediationRule>> {
    return await AutoRemediationRuleService.findBy({
      query: {
        projectId,
        isEnabled: true,
        fixes: true,
      },
      select: {
        _id: true,
        projectId: true,
        name: true,
        executionMode: true,
        triggerEntityType: true,
        updatedAt: true,
      },
      sort: { _id: SortOrder.Ascending },
      limit: ADAPTIVE_AUTONOMY_MAX_RULES_PER_PROJECT,
      skip: 0,
      props: { isRoot: true },
    });
  }

  private static async readRollingSuggestions(
    projectId: ObjectID,
    windowStart: Date,
  ): Promise<Array<AutoRemediationSuggestion>> {
    return await AutoRemediationSuggestionService.findBy({
      query: {
        projectId,
        autoRemediationRuleId: QueryHelper.notNull(),
        createdAt: QueryHelper.greaterThanEqualTo(windowStart),
      },
      select: {
        _id: true,
        projectId: true,
        autoRemediationRuleId: true,
        status: true,
        verificationStatus: true,
        verificationCompletedAt: true,
        approvedAt: true,
        createdAt: true,
        incidentId: true,
        alertId: true,
      },
      sort: { createdAt: SortOrder.Descending },
      limit: ADAPTIVE_AUTONOMY_MAX_SUGGESTIONS_PER_PROJECT,
      skip: 0,
      props: { isRoot: true },
    });
  }

  private static async readRollingInsightVerdicts(
    projectId: ObjectID,
    windowStart: Date,
  ): Promise<Array<AIInsight>> {
    return await AIInsightService.findBy({
      query: {
        projectId,
        humanVerdict: QueryHelper.notNull(),
        humanVerdictAt: QueryHelper.greaterThanEqualTo(windowStart),
      },
      select: {
        _id: true,
        projectId: true,
        insightType: true,
        humanVerdict: true,
        humanVerdictAt: true,
        fingerprint: true,
        updatedAt: true,
        createdAt: true,
      },
      sort: { humanVerdictAt: SortOrder.Descending },
      limit: ADAPTIVE_AUTONOMY_MAX_INSIGHTS_PER_PROJECT,
      skip: 0,
      props: { isRoot: true },
    });
  }

  private static async readRollingInvestigationGrades(
    projectId: ObjectID,
    windowStart: Date,
  ): Promise<Array<AIRun>> {
    return await AIRunService.findBy({
      query: {
        projectId,
        runType: AIRunType.Investigation,
        status: AIRunStatus.Completed,
        autoGrade: QueryHelper.notNull(),
        createdAt: QueryHelper.greaterThanEqualTo(windowStart),
      },
      select: {
        _id: true,
        projectId: true,
        autoGrade: true,
        autoGradeAt: true,
        createdAt: true,
      },
      sort: { createdAt: SortOrder.Descending },
      limit: ADAPTIVE_AUTONOMY_MAX_INVESTIGATIONS_PER_PROJECT,
      skip: 0,
      props: { isRoot: true },
    });
  }
}
