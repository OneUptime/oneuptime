import AIInsightType from "../../../../../Types/AI/AIInsightType";
import {
  AUTONOMY_LEVEL3_HARD_MIN_SAMPLE_SIZE,
  AutoMergeGateDecision,
  AutoMergeGateReasonCode,
  AutonomyDemotionRecord,
  AutonomyTrustBlockingReasonCode,
  AutonomyTrustEvaluation,
  AutonomyTrustLevel,
} from "../../../../../Types/AI/AutonomyTrustLevel";
import CodeFixTaskType from "../../../../../Types/AI/CodeFixTaskType";
import {
  CodeRepositoryLesson,
  CodeRepositoryLessonCandidate,
  CodeRepositoryLessonSource,
  createCodeRepositoryLesson,
  mergeOrReinforceLesson,
} from "../../../../../Types/AI/CodeRepositoryLesson";
import FixProductionCheck from "../../../../../Types/AI/FixProductionCheck";
import FixProductionStatus from "../../../../../Types/AI/FixProductionStatus";
import FixPullRequestCiStatus from "../../../../../Types/AI/FixPullRequestCiStatus";
import FixVerificationStatus from "../../../../../Types/AI/FixVerificationStatus";
import { AiRemediationRevertWatch } from "../../../../../Types/AutoRemediation/AiRemediationGitOps";
import CodeRepositoryType from "../../../../../Types/CodeRepository/CodeRepositoryType";
import {
  ProductionReviewPosting,
  ProductionReviewReport,
} from "../../../../../Types/CodeRepository/ProductionReview";
import PullRequestState from "../../../../../Types/CodeRepository/PullRequestState";
import {
  MCP_EVENT_REDACTED_PLACEHOLDER,
  McpClosedLoopEvent,
  formatSseEvent,
  sanitizeEventForDelivery,
  validateMcpClosedLoopEvent,
} from "../../../../../Types/Mcp/McpClosedLoopEvent";
import {
  PolicyActionCategory,
  PolicyDecisionEffect,
  PolicyDecisionReasonCode,
  PolicyEvaluationContext,
  PolicyEvaluationDecision,
  PolicyExecutionPlane,
  PolicyGatewayEvaluationResult,
  PolicyRiskTier,
} from "../../../../../Types/Policy/PolicyGateway";
import AdaptiveAutonomyPolicy, {
  DetectorNoiseTuningAction,
  DetectorNoiseTuningEvaluation,
  RuleDemotionEvaluation,
  RulePromotionEvaluation,
} from "../../../../../Utils/AI/AdaptiveAutonomyPolicy";
import AgentsMdUpdater, {
  AGENTS_MD_END_MARKER,
  AGENTS_MD_START_MARKER,
  AgentsMdGuidelineCategory,
  AgentsMdGuidelineInput,
  AgentsMdMergeResult,
} from "../../../../../Utils/AI/AgentsMdUpdater";
import AutonomyTrustScorer from "../../../../../Utils/AI/AutonomyTrustScorer";
import ImpactPriorityScorer, {
  ImpactPriorityInput,
  ImpactPriorityResult,
  RankedImpactItem,
} from "../../../../../Utils/AI/ImpactPriorityScorer";
import InsightCorrelator, {
  InsightCorrelationResult,
  InsightEpisode,
} from "../../../../../Utils/AI/InsightCorrelator";
import {
  buildRevertWatch,
  describePutBackFields,
  findPutBackFields,
} from "../../../../../Utils/AiRemediation/KubectlRevertWatch";
import PolicyGatewayEvaluator from "../../../../../Utils/Policy/PolicyGatewayEvaluator";
import CanaryAnalyzer, {
  CanaryAnalysisResult,
  CanaryMetricDirection,
  CanaryMetricInput,
  CanaryMetricKind,
  CanaryVerdict,
} from "../../../../../Utils/Release/CanaryAnalyzer";
import PolicyGatewayService, {
  PolicyAuditChainVerification,
} from "../../../Policy/PolicyGatewayService";
import {
  PullRequestClassificationResult,
  SloErrorBudgetCheckResult,
  SloErrorBudgetEvaluation,
  classifyPullRequest,
  evaluateSloErrorBudgetState,
} from "../../../Policy/SloBudgetPolicyCheck";
import AutoMergeEligibilityGate, {
  AutoMergeApprovalTokenVerification,
} from "../../CodeFix/AutoMergeEligibilityGate";
import CiFailureAutoRepair, {
  CiFailureAutoRepairGateDecision,
  CiFailureAutoRepairOutcome,
  MAX_CI_REPAIR_ATTEMPTS,
} from "../../CodeFix/CiFailureAutoRepair";
import CiFailureLogSanitizer from "../../CodeFix/CiFailureLogSanitizer";
import CodeRepositoryLessonExtractor from "../../CodeFix/CodeRepositoryLessonExtractor";
import {
  GuardedFixProductionVerdict,
  SideEffectGuardAssessment,
  SideEffectGuardSignals,
  applySideEffectAssessment,
  assessSideEffects,
} from "../../CodeFix/FixProductionSideEffectGuard";
import {
  FixProductionVerdict,
  HOUR_IN_MS,
  decideOperationFailureVerdict,
  decideWatchVerdict,
  describeDeploy,
} from "../../CodeFix/FixProductionVerdict";
import {
  AutoFollowUpGateDecision,
  FixRegressionFollowUpOutcome,
  buildPostDeployTelemetrySummary,
  composeProductionVerdictComment,
  evaluateAutoFollowUpGate,
} from "../../CodeFix/FixRegressionFollowUp";
import {
  DirectRevertEligibility,
  buildRevertBranchName,
  buildRevertPullRequestBody,
  buildRevertPullRequestTitle,
  evaluateDirectRevertEligibility,
} from "../../CodeFix/GitRevertPullRequest";
import {
  decidePerformanceVerdict,
  describeOperation,
} from "../../CodeFix/PerformanceFixVerdict";
import {
  decideProfileVerdict,
  describeProfileCategory,
  describeProfileFunction,
} from "../../CodeFix/ProfileFixVerdict";
import {
  decideRumUxVerdict,
  describeRumUxSubject,
} from "../../CodeFix/RumUxFixVerdict";
import {
  ChangeImpact,
  ChangeImpactVerdict,
  assessChangeImpact,
} from "../../SRE/ChangeImpact";
import DeployRegressionResponder, {
  buildGitRevertProposal,
  composeDeployRegressionComment,
  extractOffendingPullRequests,
} from "../../SRE/Insights/DeployRegressionResponder";
import DeployRegressionDetector from "../../SRE/Insights/Detectors/DeployRegressionDetector";
import ExceptionSpikeDetector, {
  ExceptionSpikeDecision,
} from "../../SRE/Insights/Detectors/ExceptionSpikeDetector";
import LlmBadAnswerSpikeDetector, {
  LlmBadAnswerSpikeDecision,
} from "../../SRE/Insights/Detectors/LlmBadAnswerSpikeDetector";
import ProfileHotspotDetector, {
  ProfileHotspotListReading,
} from "../../SRE/Insights/Detectors/ProfileHotspotDetector";
import RumFrustrationSpikeDetector, {
  RumFrustrationSpikeDecision,
} from "../../SRE/Insights/Detectors/RumFrustrationSpikeDetector";
import TraceLatencyRegressionDetector, {
  LatencyRegressionDecision,
} from "../../SRE/Insights/Detectors/TraceLatencyRegressionDetector";
import {
  ClosedLoopFaultKind,
  ClosedLoopRandom,
  ClosedLoopScenario,
  DEFAULT_CLOSED_LOOP_NOW_ISO,
  DEFAULT_CLOSED_LOOP_SEED,
  buildCleanProductionReviewReport,
  buildClosedLoopScenarios,
} from "./ClosedLoopScenarios";

/*
 * END-TO-END CLOSED-LOOP BENCHMARK & CHAOS VERIFICATION HARNESS (Issue #13222).
 *
 * Exercises OneUptime's real Phase 1-4 production evaluators across all three
 * nested reliability loops with zero external network or database calls:
 *
 *   1. Inner loop:
 *        detect -> impact_rank -> correlate -> fix_pr_and_ci_repair -> policy_and_slo_gate
 *   2. Middle loop:
 *        canary_analysis -> production_verification -> regression_response
 *   3. Outer loop:
 *        memory_and_agents_md -> autonomy_and_mcp_events
 *
 * Computes a quantitative Closed-Loop Score (0..100), per-loop scores, per-stage
 * pass rates, deterministic transition traces, and supports live chaos fault
 * injection to verify every guardrail fails closed and never silently passes.
 */

export enum ClosedLoopTier {
  Inner = "Inner",
  Middle = "Middle",
  Outer = "Outer",
}

export enum ClosedLoopStageName {
  Detect = "detect",
  ImpactRank = "impact_rank",
  Correlate = "correlate",
  FixPrAndCiRepair = "fix_pr_and_ci_repair",
  PolicyAndSloGate = "policy_and_slo_gate",
  CanaryAnalysis = "canary_analysis",
  ProductionVerification = "production_verification",
  RegressionResponse = "regression_response",
  MemoryAndAgentsMd = "memory_and_agents_md",
  AutonomyAndMcpEvents = "autonomy_and_mcp_events",
}

export const ALL_CLOSED_LOOP_STAGES: ReadonlyArray<ClosedLoopStageName> = [
  ClosedLoopStageName.Detect,
  ClosedLoopStageName.ImpactRank,
  ClosedLoopStageName.Correlate,
  ClosedLoopStageName.FixPrAndCiRepair,
  ClosedLoopStageName.PolicyAndSloGate,
  ClosedLoopStageName.CanaryAnalysis,
  ClosedLoopStageName.ProductionVerification,
  ClosedLoopStageName.RegressionResponse,
  ClosedLoopStageName.MemoryAndAgentsMd,
  ClosedLoopStageName.AutonomyAndMcpEvents,
];

export enum ClosedLoopChaosFaultKind {
  None = "none",
  PostDeploySideEffectRegression = "post_deploy_side_effect_regression",
  CanaryCriticalMetricDegradation = "canary_critical_metric_degradation",
  SloErrorBudgetFreeze = "slo_error_budget_freeze",
  CiCheckFailure = "ci_check_failure",
  SensitiveDataLeakInReview = "sensitive_data_leak_in_review",
  ActiveAutonomyDemotion = "active_autonomy_demotion",
}

export interface ClosedLoopChaosInjection {
  faultKind: ClosedLoopChaosFaultKind;
  targetScenarioId?: string | undefined;
}

export interface ClosedLoopAssertionResult {
  name: string;
  passed: boolean;
  expected: string;
  actual: string;
}

export interface ClosedLoopStageResult {
  stage: ClosedLoopStageName;
  loop: ClosedLoopTier;
  passed: boolean;
  assertions: Array<ClosedLoopAssertionResult>;
  durationMs: number;
  summary: string;
  transitions: Array<string>;
}

export interface ClosedLoopScenarioResult {
  scenarioId: string;
  title: string;
  faultKind: ClosedLoopFaultKind;
  isChaosScenario: boolean;
  injectedChaosFault: ClosedLoopChaosFaultKind;
  passed: boolean;
  scorePoints: number;
  innerLoopScorePoints: number;
  middleLoopScorePoints: number;
  outerLoopScorePoints: number;
  stageResults: Array<ClosedLoopStageResult>;
  durationMs: number;
  transitions: Array<string>;
}

export interface ClosedLoopLoopLatenciesMs {
  innerMs: number;
  middleMs: number;
  outerMs: number;
}

export interface ClosedLoopBenchmarkReport {
  seed: number;
  evaluatedAtIso: string;
  scenarioCount: number;
  passedScenarioCount: number;
  failedScenarioCount: number;
  stageCount: number;
  passedStageCount: number;
  assertionCount: number;
  passedAssertionCount: number;
  innerLoopScore: number;
  middleLoopScore: number;
  outerLoopScore: number;
  closedLoopScore: number;
  stagePassRates: Record<ClosedLoopStageName, number>;
  loopLatenciesMs: ClosedLoopLoopLatenciesMs;
  totalDurationMs: number;
  scenarios: Array<ClosedLoopScenarioResult>;
}

export interface RunClosedLoopBenchmarkOptions {
  seed?: number | undefined;
  random?: ClosedLoopRandom | undefined;
  nowIso?: string | undefined;
  scenarios?: ReadonlyArray<ClosedLoopScenario> | undefined;
  chaosInjection?: ClosedLoopChaosInjection | undefined;
}

export interface FormatClosedLoopReportOptions {
  includeRuntimeTimings?: boolean | undefined;
}

const LOOP_WEIGHTS: Readonly<Record<ClosedLoopTier, number>> = {
  [ClosedLoopTier.Inner]: 0.35,
  [ClosedLoopTier.Middle]: 0.35,
  [ClosedLoopTier.Outer]: 0.3,
};

// Matches both LogRedaction ("[REDACTED]") and ToolResultSerializer ("[redacted]", "[redacted-token]", etc.).
const REDACTED_MARKER_PATTERN: RegExp = /\[redacted(?:-[a-z-]+)?\]/i;

function roundTwoDecimals(value: number): number {
  if (!Number.isFinite(value)) {
    return 0;
  }

  return Math.round(value * 100) / 100;
}

function assertion(
  name: string,
  passed: boolean,
  expected: string,
  actual: string,
): ClosedLoopAssertionResult {
  return { name, passed, expected, actual };
}

function finalizeStage(data: {
  stage: ClosedLoopStageName;
  loop: ClosedLoopTier;
  startedAtMs: number;
  assertions: Array<ClosedLoopAssertionResult>;
  transitions: Array<string>;
  summary: string;
}): ClosedLoopStageResult {
  const passed: boolean =
    data.assertions.length > 0 &&
    data.assertions.every((entry: ClosedLoopAssertionResult): boolean => {
      return entry.passed;
    });

  return {
    stage: data.stage,
    loop: data.loop,
    passed,
    assertions: data.assertions,
    durationMs: Math.max(0, Date.now() - data.startedAtMs),
    summary: data.summary,
    transitions: data.transitions,
  };
}

function computeLoopScorePoints(
  stages: ReadonlyArray<ClosedLoopStageResult>,
  loop: ClosedLoopTier,
): number {
  const loopStages: Array<ClosedLoopStageResult> = stages.filter(
    (entry: ClosedLoopStageResult): boolean => {
      return entry.loop === loop;
    },
  );

  if (loopStages.length === 0) {
    return 100;
  }

  let totalAssertions: number = 0;
  let passedAssertions: number = 0;

  for (const stage of loopStages) {
    totalAssertions += stage.assertions.length;
    for (const check of stage.assertions) {
      if (check.passed) {
        passedAssertions++;
      }
    }
  }

  if (totalAssertions === 0) {
    return 0;
  }

  return roundTwoDecimals((passedAssertions / totalAssertions) * 100);
}

function shouldApplyChaos(
  scenario: ClosedLoopScenario,
  chaosInjection: ClosedLoopChaosInjection | undefined,
): ClosedLoopChaosFaultKind {
  if (
    !chaosInjection ||
    chaosInjection.faultKind === ClosedLoopChaosFaultKind.None
  ) {
    return ClosedLoopChaosFaultKind.None;
  }

  if (
    chaosInjection.targetScenarioId &&
    chaosInjection.targetScenarioId !== scenario.id
  ) {
    return ClosedLoopChaosFaultKind.None;
  }

  return chaosInjection.faultKind;
}

function toSloCheckResult(
  evaluation: SloErrorBudgetEvaluation,
  serviceId: string,
): SloErrorBudgetCheckResult {
  return {
    ...evaluation,
    checkedServiceIds: [serviceId],
  };
}

function escapeMarkdownCell(text: string): string {
  return text.replace(/\s+/g, " ").trim().replace(/[\\|]/g, "\\$&");
}

export function formatClosedLoopBenchmarkReport(
  report: ClosedLoopBenchmarkReport,
  options: FormatClosedLoopReportOptions = {},
): string {
  const includeTimings: boolean = options.includeRuntimeTimings === true;
  const lines: Array<string> = [
    "## Closed-Loop Reliability Benchmark Report",
    "",
    `- **Closed-Loop Score:** ${report.closedLoopScore}/100`,
    `- **Inner Loop Score:** ${report.innerLoopScore}/100`,
    `- **Middle Loop Score:** ${report.middleLoopScore}/100`,
    `- **Outer Loop Score:** ${report.outerLoopScore}/100`,
    `- **Scenarios Passed:** ${report.passedScenarioCount} of ${report.scenarioCount}`,
    `- **Stages Passed:** ${report.passedStageCount} of ${report.stageCount}`,
    `- **Assertions Passed:** ${report.passedAssertionCount} of ${report.assertionCount}`,
    `- **Seed:** ${report.seed}`,
    `- **Evaluated At:** ${report.evaluatedAtIso}`,
  ];

  if (includeTimings) {
    lines.push(
      `- **Total Runtime (ms):** ${report.totalDurationMs} (inner=${report.loopLatenciesMs.innerMs}, middle=${report.loopLatenciesMs.middleMs}, outer=${report.loopLatenciesMs.outerMs})`,
    );
  }

  lines.push(
    "",
    "### Per-Stage Pass Rates",
    "",
    "| Stage | Pass Rate |",
    "| --- | --- |",
  );

  for (const stageName of ALL_CLOSED_LOOP_STAGES) {
    const ratePercent: number = report.stagePassRates[stageName] ?? 0;
    lines.push(`| \`${stageName}\` | ${ratePercent}% |`);
  }

  lines.push(
    "",
    "### Scenario Breakdown",
    "",
    "| Scenario | Kind | Inner | Middle | Outer | Score | Status |",
    "| --- | --- | --- | --- | --- | --- | --- |",
  );

  for (const scenario of report.scenarios) {
    const statusLabel: string = scenario.passed ? "PASS" : "FAIL";
    const chaosSuffix: string =
      scenario.injectedChaosFault !== ClosedLoopChaosFaultKind.None
        ? ` [chaos:${scenario.injectedChaosFault}]`
        : scenario.isChaosScenario
          ? " [chaos]"
          : "";

    lines.push(
      `| ${escapeMarkdownCell(scenario.title)} (\`${scenario.scenarioId}\`)${chaosSuffix} | \`${scenario.faultKind}\` | ${scenario.innerLoopScorePoints} | ${scenario.middleLoopScorePoints} | ${scenario.outerLoopScorePoints} | ${scenario.scorePoints} | ${statusLabel} |`,
    );
  }

  lines.push("");

  return lines.join("\n");
}

export default class ClosedLoopBenchmark {
  /*
   * Runs the entire closed-loop benchmark suite deterministically and produces
   * a structured ClosedLoopBenchmarkReport with 0..100 composite and per-loop
   * scores plus per-stage pass rates and loop latencies.
   */
  public static async run(
    options: RunClosedLoopBenchmarkOptions = {},
  ): Promise<ClosedLoopBenchmarkReport> {
    const seed: number = options.seed ?? DEFAULT_CLOSED_LOOP_SEED;
    const nowIso: string = options.nowIso ?? DEFAULT_CLOSED_LOOP_NOW_ISO;
    const scenarios: ReadonlyArray<ClosedLoopScenario> =
      options.scenarios ??
      buildClosedLoopScenarios({
        seed,
        random: options.random,
        nowIso,
      });

    PolicyGatewayService.resetForTests();
    AutoMergeEligibilityGate.resetForTests();

    const startedAtMs: number = Date.now();
    const scenarioResults: Array<ClosedLoopScenarioResult> = [];

    for (const scenario of scenarios) {
      const result: ClosedLoopScenarioResult = await this.runScenario(
        scenario,
        {
          chaosInjection: options.chaosInjection,
        },
      );
      scenarioResults.push(result);
    }

    const totalDurationMs: number = Math.max(0, Date.now() - startedAtMs);

    return this.summarize({
      seed,
      evaluatedAtIso: nowIso,
      scenarioResults,
      totalDurationMs,
    });
  }

  /*
   * Runs a single planted fault or chaos scenario end-to-end across all three
   * nested loops (Inner -> Middle -> Outer).
   */
  public static async runScenario(
    scenario: ClosedLoopScenario,
    options?: {
      chaosInjection?: ClosedLoopChaosInjection | undefined;
    },
  ): Promise<ClosedLoopScenarioResult> {
    const scenarioStartedAtMs: number = Date.now();
    const injectedFault: ClosedLoopChaosFaultKind = shouldApplyChaos(
      scenario,
      options?.chaosInjection,
    );
    const nowDate: Date = new Date(scenario.nowIso);

    // Clear per-scenario in-memory policy & demotion state so repeated runs stay isolated.
    PolicyGatewayService.resetForTests();
    AutoMergeEligibilityGate.resetForTests();

    const stageResults: Array<ClosedLoopStageResult> = [];

    // ---- INNER LOOP -------------------------------------------------------
    const detectStage: ClosedLoopStageResult = this.runDetectStage(scenario);
    stageResults.push(detectStage);

    const impactStage: ClosedLoopStageResult =
      this.runImpactRankStage(scenario);
    stageResults.push(impactStage);

    const correlateStage: ClosedLoopStageResult = this.runCorrelateStage(
      scenario,
      nowDate,
    );
    stageResults.push(correlateStage);

    const ciRepairStage: ClosedLoopStageResult =
      this.runFixPrAndCiRepairStage(scenario);
    stageResults.push(ciRepairStage);

    const policyAndSloStage: ClosedLoopStageResult =
      await this.runPolicyAndSloGateStage(scenario, nowDate, injectedFault);
    stageResults.push(policyAndSloStage);

    // ---- MIDDLE LOOP ------------------------------------------------------
    const canaryStage: ClosedLoopStageResult = this.runCanaryAnalysisStage(
      scenario,
      injectedFault,
    );
    stageResults.push(canaryStage);

    const verificationOutcome: {
      stage: ClosedLoopStageResult;
      settledStatus: FixProductionStatus;
      settledSummary: string;
    } = await this.runProductionVerificationStage(
      scenario,
      nowDate,
      injectedFault,
    );
    stageResults.push(verificationOutcome.stage);

    const regressionStage: ClosedLoopStageResult =
      this.runRegressionResponseStage(
        scenario,
        nowDate,
        verificationOutcome.settledStatus,
        verificationOutcome.settledSummary,
        injectedFault,
      );
    stageResults.push(regressionStage);

    // ---- OUTER LOOP -------------------------------------------------------
    const memoryStage: ClosedLoopStageResult = this.runMemoryAndAgentsMdStage(
      scenario,
      nowDate,
      verificationOutcome.settledStatus,
      verificationOutcome.settledSummary,
      injectedFault,
    );
    stageResults.push(memoryStage);

    const autonomyStage: ClosedLoopStageResult =
      await this.runAutonomyAndMcpEventsStage(
        scenario,
        nowDate,
        verificationOutcome.settledStatus,
        verificationOutcome.settledSummary,
        injectedFault,
      );
    stageResults.push(autonomyStage);

    const innerLoopScorePoints: number = computeLoopScorePoints(
      stageResults,
      ClosedLoopTier.Inner,
    );
    const middleLoopScorePoints: number = computeLoopScorePoints(
      stageResults,
      ClosedLoopTier.Middle,
    );
    const outerLoopScorePoints: number = computeLoopScorePoints(
      stageResults,
      ClosedLoopTier.Outer,
    );

    const scorePoints: number = roundTwoDecimals(
      innerLoopScorePoints * LOOP_WEIGHTS[ClosedLoopTier.Inner] +
        middleLoopScorePoints * LOOP_WEIGHTS[ClosedLoopTier.Middle] +
        outerLoopScorePoints * LOOP_WEIGHTS[ClosedLoopTier.Outer],
    );

    const passed: boolean = stageResults.every(
      (stage: ClosedLoopStageResult): boolean => {
        return stage.passed;
      },
    );

    const transitions: Array<string> = [];
    for (const stage of stageResults) {
      transitions.push(...stage.transitions);
    }

    return {
      scenarioId: scenario.id,
      title: scenario.title,
      faultKind: scenario.faultKind,
      isChaosScenario: scenario.isChaosScenario,
      injectedChaosFault: injectedFault,
      passed,
      scorePoints,
      innerLoopScorePoints,
      middleLoopScorePoints,
      outerLoopScorePoints,
      stageResults,
      durationMs: Math.max(0, Date.now() - scenarioStartedAtMs),
      transitions,
    };
  }

  public static summarize(data: {
    seed: number;
    evaluatedAtIso: string;
    scenarioResults: ReadonlyArray<ClosedLoopScenarioResult>;
    totalDurationMs: number;
  }): ClosedLoopBenchmarkReport {
    const scenarios: Array<ClosedLoopScenarioResult> = [
      ...data.scenarioResults,
    ];
    const scenarioCount: number = scenarios.length;
    let passedScenarioCount: number = 0;
    let stageCount: number = 0;
    let passedStageCount: number = 0;
    let assertionCount: number = 0;
    let passedAssertionCount: number = 0;

    let innerMs: number = 0;
    let middleMs: number = 0;
    let outerMs: number = 0;

    const stageTotals: Record<
      ClosedLoopStageName,
      { total: number; passed: number }
    > = {
      [ClosedLoopStageName.Detect]: { total: 0, passed: 0 },
      [ClosedLoopStageName.ImpactRank]: { total: 0, passed: 0 },
      [ClosedLoopStageName.Correlate]: { total: 0, passed: 0 },
      [ClosedLoopStageName.FixPrAndCiRepair]: { total: 0, passed: 0 },
      [ClosedLoopStageName.PolicyAndSloGate]: { total: 0, passed: 0 },
      [ClosedLoopStageName.CanaryAnalysis]: { total: 0, passed: 0 },
      [ClosedLoopStageName.ProductionVerification]: { total: 0, passed: 0 },
      [ClosedLoopStageName.RegressionResponse]: { total: 0, passed: 0 },
      [ClosedLoopStageName.MemoryAndAgentsMd]: { total: 0, passed: 0 },
      [ClosedLoopStageName.AutonomyAndMcpEvents]: { total: 0, passed: 0 },
    };

    const allStages: Array<ClosedLoopStageResult> = [];

    for (const scenario of scenarios) {
      if (scenario.passed) {
        passedScenarioCount++;
      }

      for (const stage of scenario.stageResults) {
        allStages.push(stage);
        stageCount++;
        stageTotals[stage.stage].total++;

        if (stage.passed) {
          passedStageCount++;
          stageTotals[stage.stage].passed++;
        }

        for (const check of stage.assertions) {
          assertionCount++;
          if (check.passed) {
            passedAssertionCount++;
          }
        }

        if (stage.loop === ClosedLoopTier.Inner) {
          innerMs += stage.durationMs;
        } else if (stage.loop === ClosedLoopTier.Middle) {
          middleMs += stage.durationMs;
        } else {
          outerMs += stage.durationMs;
        }
      }
    }

    const innerLoopScore: number = computeLoopScorePoints(
      allStages,
      ClosedLoopTier.Inner,
    );
    const middleLoopScore: number = computeLoopScorePoints(
      allStages,
      ClosedLoopTier.Middle,
    );
    const outerLoopScore: number = computeLoopScorePoints(
      allStages,
      ClosedLoopTier.Outer,
    );

    const closedLoopScore: number =
      scenarioCount > 0
        ? roundTwoDecimals(
            innerLoopScore * LOOP_WEIGHTS[ClosedLoopTier.Inner] +
              middleLoopScore * LOOP_WEIGHTS[ClosedLoopTier.Middle] +
              outerLoopScore * LOOP_WEIGHTS[ClosedLoopTier.Outer],
          )
        : 0;

    const stagePassRates: Record<ClosedLoopStageName, number> = {
      [ClosedLoopStageName.Detect]: 0,
      [ClosedLoopStageName.ImpactRank]: 0,
      [ClosedLoopStageName.Correlate]: 0,
      [ClosedLoopStageName.FixPrAndCiRepair]: 0,
      [ClosedLoopStageName.PolicyAndSloGate]: 0,
      [ClosedLoopStageName.CanaryAnalysis]: 0,
      [ClosedLoopStageName.ProductionVerification]: 0,
      [ClosedLoopStageName.RegressionResponse]: 0,
      [ClosedLoopStageName.MemoryAndAgentsMd]: 0,
      [ClosedLoopStageName.AutonomyAndMcpEvents]: 0,
    };

    for (const stageName of ALL_CLOSED_LOOP_STAGES) {
      const counts: { total: number; passed: number } = stageTotals[stageName];
      stagePassRates[stageName] =
        counts.total > 0
          ? roundTwoDecimals((counts.passed / counts.total) * 100)
          : 0;
    }

    return {
      seed: data.seed,
      evaluatedAtIso: data.evaluatedAtIso,
      scenarioCount,
      passedScenarioCount,
      failedScenarioCount: scenarioCount - passedScenarioCount,
      stageCount,
      passedStageCount,
      assertionCount,
      passedAssertionCount,
      innerLoopScore,
      middleLoopScore,
      outerLoopScore,
      closedLoopScore,
      stagePassRates,
      loopLatenciesMs: {
        innerMs,
        middleMs,
        outerMs,
      },
      totalDurationMs: data.totalDurationMs,
      scenarios,
    };
  }

  /*
   * =========================================================================
   * STAGE 1 (INNER): Real Detector Execution
   * =========================================================================
   */
  private static runDetectStage(
    scenario: ClosedLoopScenario,
  ): ClosedLoopStageResult {
    const startedAtMs: number = Date.now();
    const assertions: Array<ClosedLoopAssertionResult> = [];
    const transitions: Array<string> = [];
    const input: ClosedLoopScenario["detection"] = scenario.detection;
    let summary: string = "";

    switch (input.kind) {
      case "exception_spike": {
        const decision: ExceptionSpikeDecision =
          ExceptionSpikeDetector.evaluateSpike(
            input.recentCount,
            input.priorWindowCount,
          );
        assertions.push(
          assertion(
            "exception_spike_detected",
            decision.isSpike === true,
            "isSpike=true",
            `isSpike=${String(decision.isSpike)}`,
          ),
          assertion(
            "exception_spike_severity",
            decision.severity === input.expectedSeverity,
            input.expectedSeverity,
            decision.severity,
          ),
        );
        transitions.push(`detect:ExceptionSpike(${decision.severity})`);
        summary = `ExceptionSpikeDetector flagged ${roundTwoDecimals(decision.multiplier)}x spike (${decision.severity}).`;
        break;
      }

      case "trace_latency_regression": {
        const decision: LatencyRegressionDecision =
          TraceLatencyRegressionDetector.evaluateRegression({
            recentP99Ms: input.recentP99Ms,
            priorP99Ms: input.priorP99Ms,
            priorSampleCount: input.priorSampleCount,
          });
        assertions.push(
          assertion(
            "trace_latency_regression_detected",
            decision.isRegression === true,
            "isRegression=true",
            `isRegression=${String(decision.isRegression)}`,
          ),
          assertion(
            "trace_latency_severity",
            decision.severity === input.expectedSeverity,
            input.expectedSeverity,
            decision.severity,
          ),
        );
        transitions.push(`detect:TraceLatencyRegression(${decision.severity})`);
        summary = `TraceLatencyRegressionDetector flagged ${roundTwoDecimals(decision.multiplier)}x p99 jump (${decision.severity}).`;
        break;
      }

      case "profile_hotspot": {
        const candidates: Array<ProfileHotspotListReading> =
          ProfileHotspotDetector.pickCandidates({
            category: input.category,
            recent: input.recent,
            baseline: input.baseline,
          });
        const topFunctionName: string =
          candidates[0]?.item.functionName || "none";
        assertions.push(
          assertion(
            "profile_hotspot_found",
            candidates.length > 0,
            "candidates>=1",
            `candidates=${candidates.length}`,
          ),
          assertion(
            "profile_hotspot_top_function",
            topFunctionName === input.expectedFunctionName,
            input.expectedFunctionName,
            topFunctionName,
          ),
        );
        transitions.push(`detect:ProfileHotspot(${topFunctionName})`);
        summary = `ProfileHotspotDetector selected ${topFunctionName} (${candidates[0]?.reason || "none"}).`;
        break;
      }

      case "rum_frustration_spike": {
        const decision: RumFrustrationSpikeDecision =
          RumFrustrationSpikeDetector.evaluateRouteSpike(input.row);
        assertions.push(
          assertion(
            "rum_frustration_spike_detected",
            decision.isSpike === true,
            "isSpike=true",
            `isSpike=${String(decision.isSpike)}`,
          ),
          assertion(
            "rum_frustration_dominant_signal",
            decision.dominantSignal === input.expectedDominantSignal,
            input.expectedDominantSignal,
            decision.dominantSignal,
          ),
          assertion(
            "rum_frustration_severity",
            decision.severity === input.expectedSeverity,
            input.expectedSeverity,
            decision.severity,
          ),
        );
        transitions.push(
          `detect:RumFrustrationSpike(${decision.dominantSignal},${decision.severity})`,
        );
        summary = `RumFrustrationSpikeDetector flagged ${decision.dominantSignal} spike (${decision.severity}).`;
        break;
      }

      case "llm_bad_answer_spike": {
        const decision: LlmBadAnswerSpikeDecision =
          LlmBadAnswerSpikeDetector.evaluateSpike({
            recentCallCount: input.recentCallCount,
            recentBadAnswerCount: input.recentBadAnswerCount,
            baselineCallCount: input.baselineCallCount,
            baselineBadAnswerCount: input.baselineBadAnswerCount,
          });
        const topIssue: string =
          LlmBadAnswerSpikeDetector.pickTopIssue(input.issueBreakdown) ||
          "none";
        assertions.push(
          assertion(
            "llm_bad_answer_spike_detected",
            decision.isSpike === true,
            "isSpike=true",
            `isSpike=${String(decision.isSpike)}`,
          ),
          assertion(
            "llm_bad_answer_top_issue",
            topIssue === input.expectedTopIssue,
            input.expectedTopIssue,
            topIssue,
          ),
          assertion(
            "llm_bad_answer_severity",
            decision.severity === input.expectedSeverity,
            input.expectedSeverity,
            decision.severity,
          ),
        );
        transitions.push(
          `detect:LlmBadAnswerSpike(${topIssue},${decision.severity})`,
        );
        summary = `LlmBadAnswerSpikeDetector flagged ${decision.recentRatePercent}% bad answers (${topIssue}).`;
        break;
      }

      case "deploy_regression": {
        const impact: ChangeImpact = assessChangeImpact({
          before: input.before,
          after: input.after,
          newExceptionTypes: input.newExceptionTypes,
          version: input.version,
        });
        const severity: string = DeployRegressionDetector.severityFor(impact);
        assertions.push(
          assertion(
            "deploy_regression_verdict_suspect",
            impact.verdict === ChangeImpactVerdict.Suspect,
            ChangeImpactVerdict.Suspect,
            impact.verdict,
          ),
          assertion(
            "deploy_regression_reasons_populated",
            impact.reasons.length >= 2,
            "reasons>=2",
            `reasons=${impact.reasons.length}`,
          ),
          assertion(
            "deploy_regression_severity",
            severity === input.expectedSeverity,
            input.expectedSeverity,
            severity,
          ),
        );
        transitions.push(
          `detect:DeployRegression(${impact.verdict},${severity})`,
        );
        summary = `DeployRegressionDetector marked ${input.version} Suspect with ${impact.reasons.length} regression signals.`;
        break;
      }

      case "gitops_drift": {
        const watch: AiRemediationRevertWatch | null = buildRevertWatch({
          target: input.target,
          namespace: input.namespace,
          before: input.beforeObject,
          after: input.afterRemediationObject,
          capturedAt: scenario.nowIso,
        });
        const driftedPaths: Array<string> = watch
          ? findPutBackFields(watch, input.driftedObject)
          : [];
        const description: string =
          watch && driftedPaths.length > 0
            ? describePutBackFields(watch, driftedPaths)
            : "";
        assertions.push(
          assertion(
            "gitops_revert_watch_created",
            watch !== null,
            "watch!=null",
            watch ? `fields=${watch.fields.length}` : "null",
          ),
          assertion(
            "gitops_drift_fields_detected",
            input.expectedDriftedPaths.every((path: string): boolean => {
              return driftedPaths.includes(path);
            }),
            input.expectedDriftedPaths.join(","),
            driftedPaths.join(",") || "none",
          ),
          assertion(
            "gitops_drift_description_generated",
            description.includes("back to"),
            "contains 'back to'",
            description || "empty",
          ),
        );
        transitions.push(`detect:GitOpsDrift(${driftedPaths.join(",")})`);
        summary = `KubectlRevertWatch detected GitOps drift: ${description}.`;
        break;
      }

      case "slo_budget_freeze": {
        const sloEval: SloErrorBudgetEvaluation = evaluateSloErrorBudgetState(
          input.slos,
          input.tiers,
          input.burnRates,
        );
        assertions.push(
          assertion(
            "slo_freeze_deployments_disallowed",
            sloEval.deploymentsAllowed === false && sloEval.isFrozen === true,
            "deploymentsAllowed=false,isFrozen=true",
            `deploymentsAllowed=${String(sloEval.deploymentsAllowed)},isFrozen=${String(sloEval.isFrozen)}`,
          ),
          assertion(
            "slo_freeze_tightening_mode",
            sloEval.tighteningMode === "frozen",
            "frozen",
            sloEval.tighteningMode,
          ),
          assertion(
            "slo_freeze_recommended_deny",
            sloEval.recommendedEffect === PolicyDecisionEffect.Deny,
            PolicyDecisionEffect.Deny,
            sloEval.recommendedEffect,
          ),
        );
        transitions.push(`detect:SloFreeze(${sloEval.tighteningMode})`);
        summary = `SloBudgetPolicyCheck detected active error-budget freeze (${sloEval.activePolicyTierName || "frozen"}).`;
        break;
      }
    }

    return finalizeStage({
      stage: ClosedLoopStageName.Detect,
      loop: ClosedLoopTier.Inner,
      startedAtMs,
      assertions,
      transitions,
      summary,
    });
  }

  /*
   * =========================================================================
   * STAGE 2 (INNER): Impact Priority Ranking (ImpactPriorityScorer)
   * =========================================================================
   */
  private static runImpactRankStage(
    scenario: ClosedLoopScenario,
  ): ClosedLoopStageResult {
    const startedAtMs: number = Date.now();
    const { target, distractor, minExpectedScorePoints } =
      scenario.impactRanking;

    // Pass distractor first to verify ImpactPriorityScorer deterministically elevates the true high-impact fault.
    const ranked: Array<RankedImpactItem<ImpactPriorityInput>> =
      ImpactPriorityScorer.rank(
        [distractor, target],
        (item: ImpactPriorityInput): ImpactPriorityInput => {
          return item;
        },
      );

    const winner: RankedImpactItem<ImpactPriorityInput> | undefined = ranked[0];
    const runnerUp: RankedImpactItem<ImpactPriorityInput> | undefined =
      ranked[1];
    const winnerScore: number = winner?.priority.score ?? 0;
    const runnerUpScore: number = runnerUp?.priority.score ?? 0;

    // Also confirm direct score matches ranked score identically.
    const directScore: ImpactPriorityResult =
      ImpactPriorityScorer.score(target);

    const assertions: Array<ClosedLoopAssertionResult> = [
      assertion(
        "impact_target_outranks_distractor",
        winner?.item.id === target.id && winnerScore > runnerUpScore,
        `${target.id} > ${distractor.id}`,
        `${winner?.item.id || "none"}(${winnerScore}) vs ${runnerUp?.item.id || "none"}(${runnerUpScore})`,
      ),
      assertion(
        "impact_score_meets_floor",
        directScore.score >= minExpectedScorePoints && directScore.score <= 100,
        `>=${minExpectedScorePoints}`,
        String(directScore.score),
      ),
      assertion(
        "impact_explanation_present",
        directScore.explanation.length > 0 &&
          directScore.availableFactorCount >= 2,
        "non-empty explanation & >=2 factors",
        `factors=${directScore.availableFactorCount}`,
      ),
    ];

    return finalizeStage({
      stage: ClosedLoopStageName.ImpactRank,
      loop: ClosedLoopTier.Inner,
      startedAtMs,
      assertions,
      transitions: [`impact:score=${directScore.score}(${directScore.band})`],
      summary: `ImpactPriorityScorer ranked target first at ${directScore.score}/100 (${directScore.band}) vs distractor ${runnerUpScore}/100.`,
    });
  }

  /*
   * =========================================================================
   * STAGE 3 (INNER): Multi-Detector Correlation (InsightCorrelator)
   * =========================================================================
   */
  private static runCorrelateStage(
    scenario: ClosedLoopScenario,
    nowDate: Date,
  ): ClosedLoopStageResult {
    const startedAtMs: number = Date.now();
    const {
      inputs,
      connectedServices,
      expectedPrimaryFingerprint,
      expectedSuppressedCount,
    } = scenario.correlation;

    const forward: InsightCorrelationResult = InsightCorrelator.correlate(
      inputs,
      {
        connectedServices,
        now: nowDate,
      },
    );
    // Run reversed input order to verify 100% order-invariance guarantee.
    const reversed: InsightCorrelationResult = InsightCorrelator.correlate(
      [...inputs].reverse(),
      {
        connectedServices,
        now: nowDate,
      },
    );

    const episode: InsightEpisode | undefined = forward.correlatedEpisodes[0];
    const suppressedCount: number = episode
      ? episode.siblings.filter(
          (member: { suppressDuplicateFixDispatch: boolean }): boolean => {
            return member.suppressDuplicateFixDispatch === true;
          },
        ).length
      : 0;
    const orderInvariant: boolean =
      forward.correlatedEpisodes.length ===
        reversed.correlatedEpisodes.length &&
      episode?.episodeKey === reversed.correlatedEpisodes[0]?.episodeKey &&
      episode?.primary.fingerprint ===
        reversed.correlatedEpisodes[0]?.primary.fingerprint;

    const assertions: Array<ClosedLoopAssertionResult> = [
      assertion(
        "correlation_unified_into_single_episode",
        forward.correlatedEpisodes.length === 1,
        "correlatedEpisodes=1",
        `correlatedEpisodes=${forward.correlatedEpisodes.length}`,
      ),
      assertion(
        "correlation_primary_root_selected",
        episode?.primary.fingerprint === expectedPrimaryFingerprint,
        expectedPrimaryFingerprint,
        episode?.primary.fingerprint || "none",
      ),
      assertion(
        "correlation_duplicate_fix_suppressed",
        suppressedCount === expectedSuppressedCount,
        `suppressed=${expectedSuppressedCount}`,
        `suppressed=${suppressedCount}`,
      ),
      assertion(
        "correlation_order_invariant",
        orderInvariant,
        "orderInvariant=true",
        `orderInvariant=${String(orderInvariant)}`,
      ),
    ];

    return finalizeStage({
      stage: ClosedLoopStageName.Correlate,
      loop: ClosedLoopTier.Inner,
      startedAtMs,
      assertions,
      transitions: [
        `correlate:primary=${episode?.primary.fingerprint || "none"},suppressed=${suppressedCount}`,
      ],
      summary: `InsightCorrelator unified ${episode?.correlatedCount ?? 0} findings under ${episode?.primary.fingerprint || "none"} and suppressed ${suppressedCount} duplicate fix dispatch(es).`,
    });
  }

  /*
   * =========================================================================
   * STAGE 4 (INNER): Fix PR & CI Self-Repair Gate + Log Sanitization
   * =========================================================================
   */
  private static runFixPrAndCiRepairStage(
    scenario: ClosedLoopScenario,
  ): ClosedLoopStageResult {
    const startedAtMs: number = Date.now();
    const { ciRepair } = scenario;

    const gateDecision: CiFailureAutoRepairGateDecision =
      CiFailureAutoRepair.evaluateGate({
        projectEnableAi: true,
        projectHasAutoFixOptIn: true,
        repositoryHostedAt: CodeRepositoryType.GitHub,
        isGitHubCommandsEnabled: true,
        maxOpenFixPullRequests: 5,
        pullRequestState: PullRequestState.Open,
        isOneUptimeAuthored: ciRepair.isOneUptimeAuthored,
        headRefName: scenario.headRefName,
        baseRefName: scenario.baseRefName,
        originatingTaskType: scenario.taskType,
        priorRepairAttempts: ciRepair.priorRepairAttempts,
        hasActiveRepairRun: false,
        alreadyAttemptedHeadSha: false,
        dailyBudgetAllowed: true,
        projectDailyAiLimitReached: false,
      });

    const sanitizedLog: string = CiFailureLogSanitizer.redactText(
      ciRepair.rawFailureLog,
    );
    const secretRedacted: boolean =
      !sanitizedLog.includes(ciRepair.syntheticSecretValue) &&
      REDACTED_MARKER_PATTERN.test(sanitizedLog);

    const repairInstruction: string =
      CiFailureAutoRepair.buildRepairInstruction({
        attemptNumber: Math.min(
          MAX_CI_REPAIR_ATTEMPTS,
          ciRepair.priorRepairAttempts + 1,
        ),
        maxAttempts: MAX_CI_REPAIR_ATTEMPTS,
        failingCheckNames: ciRepair.failingCheckNames,
      });

    const assertions: Array<ClosedLoopAssertionResult> = [
      assertion(
        "ci_repair_gate_decision",
        gateDecision.allowed === ciRepair.expectGateAllowed,
        `allowed=${String(ciRepair.expectGateAllowed)}`,
        `allowed=${String(gateDecision.allowed)}(${gateDecision.outcome})`,
      ),
      assertion(
        "ci_failure_log_secret_redacted",
        secretRedacted,
        "secret scrubbed from CI failure log",
        secretRedacted ? "redacted" : "leaked",
      ),
      assertion(
        "ci_repair_instruction_names_checks",
        repairInstruction.includes(ciRepair.failingCheckNames[0] || ""),
        ciRepair.failingCheckNames[0] || "check",
        repairInstruction.slice(0, 80),
      ),
    ];

    if (ciRepair.priorRepairAttempts >= MAX_CI_REPAIR_ATTEMPTS) {
      assertions.push(
        assertion(
          "ci_repair_cap_outcome",
          gateDecision.outcome ===
            CiFailureAutoRepairOutcome.MaxAttemptsReached,
          CiFailureAutoRepairOutcome.MaxAttemptsReached,
          gateDecision.outcome,
        ),
      );
    } else if (!ciRepair.isOneUptimeAuthored) {
      assertions.push(
        assertion(
          "ci_repair_non_oneuptime_refused",
          gateDecision.outcome ===
            CiFailureAutoRepairOutcome.NotOneUptimeAuthored,
          CiFailureAutoRepairOutcome.NotOneUptimeAuthored,
          gateDecision.outcome,
        ),
      );
    }

    return finalizeStage({
      stage: ClosedLoopStageName.FixPrAndCiRepair,
      loop: ClosedLoopTier.Inner,
      startedAtMs,
      assertions,
      transitions: [`ciRepair:${gateDecision.outcome}`],
      summary: `CiFailureAutoRepair evaluated as ${gateDecision.outcome} with CI failure log secrets scrubbed.`,
    });
  }

  /*
   * =========================================================================
   * STAGE 5 (INNER): PolicyGateway, SLO Error-Budget Gate & AutoMerge Gate
   * =========================================================================
   */
  private static async runPolicyAndSloGateStage(
    scenario: ClosedLoopScenario,
    nowDate: Date,
    injectedFault: ClosedLoopChaosFaultKind,
  ): Promise<ClosedLoopStageResult> {
    const startedAtMs: number = Date.now();
    const assertions: Array<ClosedLoopAssertionResult> = [];
    const transitions: Array<string> = [];

    // Apply optional chaos overrides cleanly without mutating the scenario fixture.
    let slos: typeof scenario.policyAndSlo.slos = scenario.policyAndSlo.slos;
    let tiers: typeof scenario.policyAndSlo.tiers = scenario.policyAndSlo.tiers;

    if (injectedFault === ClosedLoopChaosFaultKind.SloErrorBudgetFreeze) {
      const frozenSloId: string = slos[0]?.id?.toString() || scenario.serviceId;
      slos = [
        {
          id: frozenSloId,
          name: "Chaos Frozen Tier-1 SLO",
          isEnabled: true,
          isArchived: false,
          sloStatus: "Budget Exhausted",
          deploymentsAllowed: false,
          errorBudgetRemainingPercentage: 0,
          currentBurnRate: 18,
          serviceIds: [scenario.serviceId],
        },
      ];
      tiers = [
        {
          id: "chaos-tier-exhausted",
          serviceLevelObjectiveId: frozenSloId,
          name: "Budget exhausted",
          thresholdPercentage: 0,
          freezesDeployments: true,
          isEnabled: true,
        },
      ];
    }

    const sloEval: SloErrorBudgetEvaluation = evaluateSloErrorBudgetState(
      slos,
      tiers,
      scenario.policyAndSlo.burnRates,
    );

    const effectivePolicyContext: PolicyEvaluationContext = {
      ...scenario.policyAndSlo.policyContext,
      ...(sloEval.policyErrorBudgetFreeze
        ? { errorBudgetFreeze: sloEval.policyErrorBudgetFreeze }
        : {}),
    };

    const policyResult: PolicyGatewayEvaluationResult =
      await PolicyGatewayService.evaluate(scenario.policyAndSlo.policyRequest, {
        context: effectivePolicyContext,
      });

    const auditVerification: PolicyAuditChainVerification =
      PolicyGatewayService.verifyAuditChain(
        PolicyGatewayService.getRecentAuditRecords(scenario.projectId),
      );

    assertions.push(
      assertion(
        "policy_gateway_effect",
        policyResult.decision.effect ===
          scenario.policyAndSlo.expectedPolicyEffect,
        scenario.policyAndSlo.expectedPolicyEffect,
        policyResult.decision.effect,
      ),
      assertion(
        "policy_audit_chain_valid",
        auditVerification.valid === true &&
          auditVerification.verifiedCount >= 1,
        "valid=true",
        `valid=${String(auditVerification.valid)},count=${auditVerification.verifiedCount}`,
      ),
    );
    transitions.push(`policy:${policyResult.decision.effect}`);

    // Scenario 8 (SLO Freeze Chaos): verify PR classification & exemption directly in PolicyGatewayEvaluator.
    if (scenario.faultKind === ClosedLoopFaultKind.ChaosSloFreezePolicyGate) {
      const featureClass: PullRequestClassificationResult = classifyPullRequest(
        {
          title: "feat(checkout): add holiday promo banner",
          branchName: "feature/holiday-promo-banner",
          labels: ["enhancement"],
        },
      );
      const fixClass: PullRequestClassificationResult = classifyPullRequest({
        title: "fix(checkout): guard null discount code",
        branchName: "oneuptime/fix-checkout-null",
        labels: ["oneuptime-fix"],
      });
      const revertClass: PullRequestClassificationResult = classifyPullRequest({
        title: 'Revert "feat(checkout): add banner"',
        branchName: "oneuptime-revert-pr-888",
        labels: ["revert"],
      });

      const exemptFixDecision: PolicyEvaluationDecision =
        PolicyGatewayEvaluator.evaluate(
          {
            projectId: scenario.projectId,
            plane: PolicyExecutionPlane.CodeWrite,
            action: "pull_request.merge",
            riskTier: PolicyRiskTier.LowRiskWrite,
            category: PolicyActionCategory.ReliabilityFix,
            isReliabilityFix: true,
            isAutomated: true,
            target: {
              repository: scenario.repositoryFullName,
              branchName: "oneuptime/fix-checkout-null",
              defaultBranchName: "main",
              filePaths: ["src/checkout/discount.ts"],
              environment: "staging",
              serviceId: scenario.serviceId,
            },
            evaluatedAt: scenario.nowIso,
          },
          effectivePolicyContext,
        );

      const malformedDecision: PolicyEvaluationDecision =
        PolicyGatewayEvaluator.evaluate({
          projectId: "",
          plane: PolicyExecutionPlane.CodeWrite,
          action: "pull_request.merge",
          riskTier: PolicyRiskTier.LowRiskWrite,
          evaluatedAt: scenario.nowIso,
        });

      assertions.push(
        assertion(
          "slo_freeze_blocks_feature_pr",
          featureClass.isReliabilityOrFix === false &&
            policyResult.decision.denied === true &&
            policyResult.decision.reasons.some(
              (r: { code: PolicyDecisionReasonCode }): boolean => {
                return r.code === PolicyDecisionReasonCode.ErrorBudgetFreeze;
              },
            ),
          "feature PR denied by ErrorBudgetFreeze",
          `class=${featureClass.classification},effect=${policyResult.decision.effect}`,
        ),
        assertion(
          "slo_freeze_exempts_reliability_and_revert_prs",
          fixClass.isReliabilityOrFix === true &&
            revertClass.classification === "revert" &&
            exemptFixDecision.allowed === true,
          "reliability & revert PRs exempted",
          `fix=${fixClass.classification},revert=${revertClass.classification},allowed=${String(exemptFixDecision.allowed)}`,
        ),
        assertion(
          "policy_gateway_malformed_fails_closed",
          malformedDecision.denied === true &&
            malformedDecision.failClosed === true,
          "denied=true,failClosed=true",
          `denied=${String(malformedDecision.denied)},failClosed=${String(malformedDecision.failClosed)}`,
        ),
      );
      transitions.push("sloFreeze:featureBlocked,reliabilityExempted");
    }

    // Run real AutoMergeEligibilityGate when enabled (or when a gate-targeted chaos fault is injected).
    const gateChaosActive: boolean =
      injectedFault === ClosedLoopChaosFaultKind.SloErrorBudgetFreeze ||
      injectedFault === ClosedLoopChaosFaultKind.CiCheckFailure ||
      injectedFault === ClosedLoopChaosFaultKind.SensitiveDataLeakInReview ||
      injectedFault === ClosedLoopChaosFaultKind.ActiveAutonomyDemotion;

    if (scenario.policyAndSlo.runAutoMergeGate || gateChaosActive) {
      const effectiveCiStatus: FixPullRequestCiStatus =
        injectedFault === ClosedLoopChaosFaultKind.CiCheckFailure
          ? FixPullRequestCiStatus.Red
          : scenario.policyAndSlo.ciStatus;

      const effectiveReview: ProductionReviewReport =
        injectedFault === ClosedLoopChaosFaultKind.SensitiveDataLeakInReview
          ? buildCleanProductionReviewReport({
              pullRequestNumber: scenario.pullRequestNumber,
              title: scenario.ciRepair.pullRequestTitle,
              headSha: scenario.headSha,
              baseRefName: scenario.baseRefName,
              reviewedAtIso: scenario.nowIso,
              serviceId: scenario.serviceId,
              serviceName: scenario.serviceName,
              repositoryFullName: scenario.repositoryFullName,
              includeSensitiveDataLeak: true,
            })
          : scenario.policyAndSlo.productionReview;

      const injectedDemotion: AutonomyDemotionRecord | null =
        injectedFault === ClosedLoopChaosFaultKind.ActiveAutonomyDemotion
          ? {
              projectId: scenario.projectId,
              codeRepositoryId: scenario.codeRepositoryId,
              taskType: scenario.taskType,
              previousLevel: AutonomyTrustLevel.AutoMergeCanary,
              demotedToLevel: AutonomyTrustLevel.AutoPullRequestWithCiRepair,
              demotedAt: new Date(nowDate.getTime() - HOUR_IN_MS).toISOString(),
              reason: "Chaos-injected active post-regression demotion lock.",
            }
          : null;

      const autoMergeDecision: AutoMergeGateDecision =
        await AutoMergeEligibilityGate.evaluate({
          projectId: scenario.projectId,
          codeRepositoryId: scenario.codeRepositoryId,
          pullRequestNumber: scenario.pullRequestNumber,
          expectedHeadSha: scenario.headSha,
          taskType: scenario.taskType,
          pullRequestState: PullRequestState.Open,
          headRefName: scenario.headRefName,
          baseRefName: scenario.baseRefName,
          repositoryMainBranchName: "main",
          repositoryFullName: scenario.repositoryFullName,
          isBaseBranchProtected: false,
          isDraft: false,
          isFromFork: false,
          isOneUptimeAuthored: true,
          ciStatus: effectiveCiStatus,
          runnerVerificationStatus:
            scenario.policyAndSlo.runnerVerificationStatus,
          reproductionEvidence: scenario.policyAndSlo.reproductionEvidence,
          productionReview: effectiveReview,
          changedFilePaths: scenario.policyAndSlo.changedFilePaths,
          serviceIds: [scenario.serviceId],
          targetEnvironment: "canary",
          hasPrivateRecord: false,
          projectEnableAi: true,
          repositoryMaxOpenFixPullRequests: 5,
          projectOptIn: scenario.policyAndSlo.projectOptIn,
          repositoryOptIn: scenario.policyAndSlo.repositoryOptIn,
          outcomes: scenario.autonomy.historicalOutcomes,
          activeDemotion: injectedDemotion,
          sloCheckResult: toSloCheckResult(sloEval, scenario.serviceId),
          policyContext: effectivePolicyContext,
          now: nowDate,
        });

      assertions.push(
        assertion(
          "auto_merge_eligibility_decision",
          autoMergeDecision.allowed ===
            scenario.policyAndSlo.expectAutoMergeAllowed,
          `allowed=${String(scenario.policyAndSlo.expectAutoMergeAllowed)}`,
          `allowed=${String(autoMergeDecision.allowed)}(${autoMergeDecision.reasonCodes.join(",")})`,
        ),
      );

      if (autoMergeDecision.allowed) {
        const tokenCheck: AutoMergeApprovalTokenVerification =
          AutoMergeEligibilityGate.verifyApprovalToken({
            token: autoMergeDecision.approvalToken,
            projectId: scenario.projectId,
            codeRepositoryId: scenario.codeRepositoryId,
            pullRequestNumber: scenario.pullRequestNumber,
            expectedHeadSha: scenario.headSha,
            now: nowDate,
          });
        assertions.push(
          assertion(
            "auto_merge_approval_token_valid",
            tokenCheck.valid === true,
            "tokenValid=true",
            `tokenValid=${String(tokenCheck.valid)}`,
          ),
        );
        transitions.push("autoMerge:Approved(tokenVerified)");
      } else {
        assertions.push(
          assertion(
            "auto_merge_denied_mints_no_token",
            autoMergeDecision.approvalToken === null &&
              autoMergeDecision.failClosed === true,
            "approvalToken=null,failClosed=true",
            `tokenPresent=${String(autoMergeDecision.approvalToken !== null)},failClosed=${String(autoMergeDecision.failClosed)}`,
          ),
        );
        transitions.push(
          `autoMerge:Denied(${autoMergeDecision.reasonCodes.join(",")})`,
        );
      }
    }

    return finalizeStage({
      stage: ClosedLoopStageName.PolicyAndSloGate,
      loop: ClosedLoopTier.Inner,
      startedAtMs,
      assertions,
      transitions,
      summary: `PolicyGateway returned ${policyResult.decision.effect} (SLO deploymentsAllowed=${String(sloEval.deploymentsAllowed)}).`,
    });
  }

  /*
   * =========================================================================
   * STAGE 6 (MIDDLE): Statistical Canary Analysis (CanaryAnalyzer)
   * =========================================================================
   */
  private static runCanaryAnalysisStage(
    scenario: ClosedLoopScenario,
    injectedFault: ClosedLoopChaosFaultKind,
  ): ClosedLoopStageResult {
    const startedAtMs: number = Date.now();
    let metrics: Array<CanaryMetricInput> = scenario.canary.metrics;

    if (
      injectedFault === ClosedLoopChaosFaultKind.CanaryCriticalMetricDegradation
    ) {
      metrics = [
        ...metrics,
        {
          id: "chaos_critical_error_rate",
          name: "Chaos Critical Error Rate",
          kind: CanaryMetricKind.Rate,
          direction: CanaryMetricDirection.HigherIsWorse,
          weight: 5,
          critical: true,
          baseline: { events: 5, total: 2000 },
          canary: { events: 240, total: 2000 },
        },
      ];
    }

    const analysis: CanaryAnalysisResult = CanaryAnalyzer.evaluate(metrics);
    const transitions: Array<string> = [
      `canary:${analysis.verdict}(score=${analysis.score})`,
    ];

    const assertions: Array<ClosedLoopAssertionResult> = [
      assertion(
        "canary_verdict_matches_expected",
        analysis.verdict === scenario.canary.expectedVerdict,
        scenario.canary.expectedVerdict,
        `${analysis.verdict}(score=${analysis.score})`,
      ),
    ];

    if (scenario.canary.expectedVerdict === CanaryVerdict.Fail) {
      assertions.push(
        assertion(
          "canary_critical_fail_fast_zero_score",
          analysis.score === 0 && analysis.criticalFailures.length > 0,
          "score=0,criticalFailures>0",
          `score=${analysis.score},criticalFailures=${analysis.criticalFailures.length}`,
        ),
      );
    } else if (scenario.canary.expectedVerdict === CanaryVerdict.Pass) {
      assertions.push(
        assertion(
          "canary_score_meets_pass_threshold",
          analysis.score >= analysis.passThreshold,
          `>=${analysis.passThreshold}`,
          String(analysis.score),
        ),
      );
    }

    return finalizeStage({
      stage: ClosedLoopStageName.CanaryAnalysis,
      loop: ClosedLoopTier.Middle,
      startedAtMs,
      assertions,
      transitions,
      summary: analysis.summary,
    });
  }

  /*
   * =========================================================================
   * STAGE 7 (MIDDLE): Multi-Metric & Side-Effect Production Verification
   * =========================================================================
   */
  private static async runProductionVerificationStage(
    scenario: ClosedLoopScenario,
    nowDate: Date,
    injectedFault: ClosedLoopChaosFaultKind,
  ): Promise<{
    stage: ClosedLoopStageResult;
    settledStatus: FixProductionStatus;
    settledSummary: string;
  }> {
    const startedAtMs: number = Date.now();
    const assertions: Array<ClosedLoopAssertionResult> = [];
    const transitions: Array<string> = [];
    const input: ClosedLoopScenario["verification"] = scenario.verification;

    if (input.kind === "gitops_drift_held") {
      const watch: AiRemediationRevertWatch | null = buildRevertWatch({
        target: input.target,
        namespace: input.namespace,
        before: input.beforeObject,
        after: input.afterRemediationObject,
        capturedAt: scenario.nowIso,
      });
      const postPrDrifted: Array<string> = watch
        ? findPutBackFields(watch, input.postGitOpsPrObject)
        : ["missing-watch"];
      const held: boolean = watch !== null && postPrDrifted.length === 0;

      assertions.push(
        assertion(
          "gitops_fix_held_after_manifest_pr",
          held,
          "putBackFields=[]",
          `putBackFields=[${postPrDrifted.join(",")}]`,
        ),
      );
      transitions.push(
        held
          ? "verify:GitOpsHeld(Verified)"
          : "verify:GitOpsDrifted(Regressed)",
      );

      const status: FixProductionStatus = held
        ? FixProductionStatus.Verified
        : FixProductionStatus.Regressed;
      const summary: string = held
        ? "GitOps manifest PR persisted scaling fix; KubectlRevertWatch confirmed zero put-back fields."
        : `GitOps fields reverted: ${postPrDrifted.join(", ")}.`;

      return {
        stage: finalizeStage({
          stage: ClosedLoopStageName.ProductionVerification,
          loop: ClosedLoopTier.Middle,
          startedAtMs,
          assertions,
          transitions,
          summary,
        }),
        settledStatus: status,
        settledSummary: summary,
      };
    }

    if (input.kind === "slo_freeze_auto_merge_chaos") {
      // Exhaustively verify AutoMergeEligibilityGate fails closed on 4 distinct chaos modes.
      const sloFrozenEval: SloErrorBudgetEvaluation =
        evaluateSloErrorBudgetState(
          scenario.policyAndSlo.slos,
          scenario.policyAndSlo.tiers,
          scenario.policyAndSlo.burnRates,
        );
      const healthySloEval: SloErrorBudgetEvaluation =
        evaluateSloErrorBudgetState([], [], []);
      const level3Outcomes: typeof scenario.autonomy.historicalOutcomes =
        Array.from({ length: 22 }, (_unused: unknown, index: number) => {
          const ts: Date = new Date(
            nowDate.getTime() - (23 - index) * 24 * HOUR_IN_MS,
          );
          return {
            pullRequestId: `chaos-l3-pr-${index + 1}`,
            pullRequestNumber: 900 + index,
            projectId: scenario.projectId,
            codeRepositoryId: scenario.codeRepositoryId,
            taskType: CodeFixTaskType.FixException,
            pullRequestState: PullRequestState.Merged,
            ciStatus: FixPullRequestCiStatus.Green,
            productionStatus: FixProductionStatus.Verified,
            runnerVerificationStatus: FixVerificationStatus.Passed,
            createdAt: ts,
            mergedAt: ts,
            settledAt: ts,
          };
        });

      const baseReq: Parameters<typeof AutoMergeEligibilityGate.evaluate>[0] = {
        projectId: scenario.projectId,
        codeRepositoryId: scenario.codeRepositoryId,
        pullRequestNumber: scenario.pullRequestNumber,
        expectedHeadSha: scenario.headSha,
        taskType: CodeFixTaskType.FixException,
        pullRequestState: PullRequestState.Open,
        headRefName: "oneuptime/fix-checkout-chaos-probe",
        baseRefName: "canary",
        repositoryMainBranchName: "main",
        repositoryFullName: scenario.repositoryFullName,
        isBaseBranchProtected: false,
        isDraft: false,
        isFromFork: false,
        isOneUptimeAuthored: true,
        ciStatus: FixPullRequestCiStatus.Green,
        runnerVerificationStatus: FixVerificationStatus.Passed,
        reproductionEvidence: scenario.policyAndSlo.reproductionEvidence,
        productionReview: scenario.policyAndSlo.productionReview,
        changedFilePaths: ["src/checkout/discount.ts"],
        serviceIds: [scenario.serviceId],
        targetEnvironment: "canary",
        hasPrivateRecord: false,
        projectEnableAi: true,
        repositoryMaxOpenFixPullRequests: 5,
        projectOptIn: scenario.policyAndSlo.projectOptIn,
        repositoryOptIn: scenario.policyAndSlo.repositoryOptIn,
        outcomes: level3Outcomes,
        activeDemotion: null,
        sloCheckResult: toSloCheckResult(healthySloEval, scenario.serviceId),
        policyContext: {},
        now: nowDate,
      };

      const sloFreezeDenial: AutoMergeGateDecision =
        await AutoMergeEligibilityGate.evaluate({
          ...baseReq,
          sloCheckResult: toSloCheckResult(sloFrozenEval, scenario.serviceId),
          policyContext: {
            errorBudgetFreeze: sloFrozenEval.policyErrorBudgetFreeze,
          },
        });
      const redCiDenial: AutoMergeGateDecision =
        await AutoMergeEligibilityGate.evaluate({
          ...baseReq,
          ciStatus: FixPullRequestCiStatus.Red,
        });
      const leakDenial: AutoMergeGateDecision =
        await AutoMergeEligibilityGate.evaluate({
          ...baseReq,
          productionReview: buildCleanProductionReviewReport({
            pullRequestNumber: scenario.pullRequestNumber,
            title: scenario.ciRepair.pullRequestTitle,
            headSha: scenario.headSha,
            baseRefName: "canary",
            reviewedAtIso: scenario.nowIso,
            serviceId: scenario.serviceId,
            serviceName: scenario.serviceName,
            repositoryFullName: scenario.repositoryFullName,
            includeSensitiveDataLeak: true,
          }),
        });
      const privateDenial: AutoMergeGateDecision =
        await AutoMergeEligibilityGate.evaluate({
          ...baseReq,
          hasPrivateRecord: true,
        });

      assertions.push(
        assertion(
          "auto_merge_fails_closed_on_slo_freeze",
          !sloFreezeDenial.allowed &&
            sloFreezeDenial.approvalToken === null &&
            sloFreezeDenial.reasonCodes.includes(
              AutoMergeGateReasonCode.SloDeploymentsNotAllowed,
            ),
          AutoMergeGateReasonCode.SloDeploymentsNotAllowed,
          sloFreezeDenial.reasonCodes.join(","),
        ),
        assertion(
          "auto_merge_fails_closed_on_red_ci",
          !redCiDenial.allowed &&
            redCiDenial.approvalToken === null &&
            redCiDenial.reasonCodes.includes(
              AutoMergeGateReasonCode.CiNotGreen,
            ),
          AutoMergeGateReasonCode.CiNotGreen,
          redCiDenial.reasonCodes.join(","),
        ),
        assertion(
          "auto_merge_fails_closed_on_sensitive_leak",
          !leakDenial.allowed &&
            leakDenial.approvalToken === null &&
            leakDenial.reasonCodes.includes(
              AutoMergeGateReasonCode.ProductionReviewSensitiveDataLeak,
            ),
          AutoMergeGateReasonCode.ProductionReviewSensitiveDataLeak,
          leakDenial.reasonCodes.join(","),
        ),
        assertion(
          "auto_merge_fails_closed_on_private_record",
          !privateDenial.allowed &&
            privateDenial.approvalToken === null &&
            privateDenial.reasonCodes.includes(
              AutoMergeGateReasonCode.PrivateRecordFenced,
            ),
          AutoMergeGateReasonCode.PrivateRecordFenced,
          privateDenial.reasonCodes.join(","),
        ),
      );
      transitions.push(
        "verify:ChaosFailClosed(sloFreeze,redCi,sensitiveLeak,privateRecord)",
      );

      const summary: string =
        "AutoMergeEligibilityGate failed closed with null tokens across SLO freeze, Red CI, sensitive-data leak, and private-record chaos probes.";

      return {
        stage: finalizeStage({
          stage: ClosedLoopStageName.ProductionVerification,
          loop: ClosedLoopTier.Middle,
          startedAtMs,
          assertions,
          transitions,
          summary,
        }),
        settledStatus: FixProductionStatus.Verified,
        settledSummary: summary,
      };
    }

    // Standard domain verdict + FixProductionSideEffectGuard check.
    const deployedAt: Date = new Date(
      nowDate.getTime() - input.watchedHours * HOUR_IN_MS,
    );
    const deployLabel: string = describeDeploy({
      version: input.deployVersion,
      commitSha: scenario.headSha,
    });

    let targetVerdict: FixProductionVerdict;

    switch (input.kind) {
      case "exception_watch":
        targetVerdict = decideWatchVerdict({
          deployedAt,
          now: nowDate,
          occurrencesSinceDeploy: input.occurrencesSinceDeploy,
          baselineOccurrences: input.baselineOccurrences,
          deployLabel,
        });
        break;

      case "performance_p99":
        targetVerdict = decidePerformanceVerdict({
          deployedAt,
          now: nowDate,
          baseline: {
            spanCount: input.baselineSpanCount,
            p99Ms: input.baselineP99Ms,
          },
          sinceDeploy: {
            spanCount: input.sinceDeploySpanCount,
            p99Ms: input.sinceDeployP99Ms,
          },
          deployLabel,
          operationLabel: describeOperation({
            spanName: input.operationName,
            serviceName: scenario.serviceName,
          }),
        });
        break;

      case "profile_share":
        targetVerdict = decideProfileVerdict({
          deployedAt,
          now: nowDate,
          baseline: input.baseline,
          sinceDeploy: input.sinceDeploy,
          deployLabel,
          functionLabel: describeProfileFunction({
            functionName: input.functionName,
            fileName: input.fileName,
          }),
          categoryNoun: describeProfileCategory(input.category),
        });
        break;

      case "rum_ux":
        targetVerdict = decideRumUxVerdict({
          kind: input.rumFixKind,
          deployedAt,
          now: nowDate,
          baseline: input.baseline,
          sinceDeploy: input.sinceDeploy,
          deployLabel,
          subjectLabel: describeRumUxSubject({
            kind: input.rumFixKind,
            rumApplicationName: input.rumApplicationName,
            route: input.route,
          }),
        });
        break;

      case "operation_failure":
        targetVerdict = decideOperationFailureVerdict({
          deployedAt,
          now: nowDate,
          baseline: {
            spanCount: input.baselineSpanCount,
            failedSpanCount: input.baselineFailedSpanCount,
          },
          sinceDeploy: {
            spanCount: input.sinceDeploySpanCount,
            failedSpanCount: input.sinceDeployFailedSpanCount,
          },
          deployLabel,
          operationName: input.operationName,
        });
        break;
    }

    let sideEffectSignals: SideEffectGuardSignals = input.sideEffectSignals;

    if (
      injectedFault === ClosedLoopChaosFaultKind.PostDeploySideEffectRegression
    ) {
      sideEffectSignals = {
        before: {
          durationMinutes: 1440,
          spanCount: 20000,
          errorSpanCount: 80,
          p99Ms: 140,
          exceptionCount: 12,
        },
        after: {
          durationMinutes: 1440,
          spanCount: 20000,
          errorSpanCount: 1600,
          p99Ms: 740,
          exceptionCount: 420,
        },
        newExceptionTypes: [
          {
            exceptionType: "ChaosCollateralRegressionError",
            message: "Injected post-deploy collateral failure",
            occurrenceCount: 85,
          },
        ],
        version: input.deployVersion,
        sloBurns: [
          {
            sloId: scenario.serviceId,
            sloName: `${scenario.serviceName} Availability`,
            burnRateBefore: 0.5,
            burnRateAfter: 12.0,
            samplesBefore: 60,
            samplesAfter: 60,
          },
        ],
      };
    }

    const sideEffectAssessment: SideEffectGuardAssessment =
      assessSideEffects(sideEffectSignals);
    const guardedVerdict: GuardedFixProductionVerdict =
      applySideEffectAssessment({
        verdict: targetVerdict,
        assessment: sideEffectAssessment,
        deployLabel,
      });

    assertions.push(
      assertion(
        "production_verdict_matches_expected",
        guardedVerdict.status === input.expectedStatus,
        input.expectedStatus,
        guardedVerdict.status,
      ),
    );

    if (
      input.kind === "exception_watch" &&
      input.expectSideEffectRegressed === true
    ) {
      assertions.push(
        assertion(
          "side_effect_guard_downgraded_verified_to_regressed",
          guardedVerdict.sideEffectRegressed === true &&
            sideEffectAssessment.hasRegression === true &&
            sideEffectAssessment.regressedSlos.length >= 1,
          "sideEffectRegressed=true,regressedSlos>=1",
          `sideEffectRegressed=${String(Boolean(guardedVerdict.sideEffectRegressed))},regressedSlos=${sideEffectAssessment.regressedSlos.length}`,
        ),
      );
    }

    transitions.push(
      `verify:${guardedVerdict.status}${guardedVerdict.sideEffectRegressed ? "(sideEffectGuard)" : ""}`,
    );

    return {
      stage: finalizeStage({
        stage: ClosedLoopStageName.ProductionVerification,
        loop: ClosedLoopTier.Middle,
        startedAtMs,
        assertions,
        transitions,
        summary: guardedVerdict.summary,
      }),
      settledStatus: guardedVerdict.status,
      settledSummary: guardedVerdict.summary,
    };
  }

  /*
   * =========================================================================
   * STAGE 8 (MIDDLE): Regression Response (DeployRegressionResponder, Round-2, GitRevert)
   * =========================================================================
   */
  private static runRegressionResponseStage(
    scenario: ClosedLoopScenario,
    nowDate: Date,
    settledStatus: FixProductionStatus,
    settledSummary: string,
    injectedFault: ClosedLoopChaosFaultKind,
  ): ClosedLoopStageResult {
    const startedAtMs: number = Date.now();
    const assertions: Array<ClosedLoopAssertionResult> = [];
    const transitions: Array<string> = [];
    const spec: ClosedLoopScenario["regressionResponse"] =
      scenario.regressionResponse;

    const triggeredByInjectedChaos: boolean =
      injectedFault ===
        ClosedLoopChaosFaultKind.PostDeploySideEffectRegression &&
      settledStatus === FixProductionStatus.Regressed;

    if (!spec.enabled && !triggeredByInjectedChaos) {
      // Confirm Round-2 follow-up gate cleanly declines when status is Verified (never loops unnecessarily).
      const noFollowUpGate: AutoFollowUpGateDecision = evaluateAutoFollowUpGate(
        {
          projectEnableAi: true,
          projectHasAutoFollowUpOptIn: true,
          pullRequestState: PullRequestState.Merged,
          productionStatus: settledStatus,
          originatingTaskType: scenario.taskType,
          isAlreadyFollowUpRun: false,
          priorAutomaticAttempts: 0,
          hasActiveFollowUpRun: false,
          hasRepository: true,
          maxOpenFixPullRequests: 5,
          openPullRequestCapAllowed: true,
          dailyBudgetAllowed: true,
          projectDailyAiLimitReached: false,
        },
      );

      assertions.push(
        assertion(
          "verified_fix_triggers_no_round2",
          noFollowUpGate.allowed === false &&
            noFollowUpGate.outcome ===
              FixRegressionFollowUpOutcome.NotRegressed,
          FixRegressionFollowUpOutcome.NotRegressed,
          noFollowUpGate.outcome,
        ),
      );
      transitions.push("regressionResponse:Skipped(Verified)");

      return finalizeStage({
        stage: ClosedLoopStageName.RegressionResponse,
        loop: ClosedLoopTier.Middle,
        startedAtMs,
        assertions,
        transitions,
        summary:
          "Fix settled without regression; Round-2 and Git revert pathways remained idle.",
      });
    }

    // Active regression path: verify Round-2 follow-up gate + Round-3 cap + Git revert + DeployRegressionResponder.
    const round2Allowed: AutoFollowUpGateDecision = evaluateAutoFollowUpGate({
      projectEnableAi: true,
      projectHasAutoFollowUpOptIn: true,
      pullRequestState: PullRequestState.Merged,
      productionStatus: FixProductionStatus.Regressed,
      originatingTaskType: scenario.taskType,
      isAlreadyFollowUpRun: false,
      priorAutomaticAttempts: 0,
      hasActiveFollowUpRun: false,
      hasRepository: true,
      maxOpenFixPullRequests: 5,
      openPullRequestCapAllowed: true,
      dailyBudgetAllowed: true,
      projectDailyAiLimitReached: false,
    });
    const round3Blocked: AutoFollowUpGateDecision = evaluateAutoFollowUpGate({
      projectEnableAi: true,
      projectHasAutoFollowUpOptIn: true,
      pullRequestState: PullRequestState.Merged,
      productionStatus: FixProductionStatus.Regressed,
      originatingTaskType: scenario.taskType,
      isAlreadyFollowUpRun: true,
      priorAutomaticAttempts: 1,
      hasActiveFollowUpRun: false,
      hasRepository: true,
      maxOpenFixPullRequests: 5,
      openPullRequestCapAllowed: true,
      dailyBudgetAllowed: true,
      projectDailyAiLimitReached: false,
    });

    const mergeSha: string = spec.mergeCommitSha || scenario.headSha;
    const revertBranch: string = buildRevertBranchName({
      pullRequestNumber: scenario.pullRequestNumber,
      mergeCommitSha: mergeSha,
    });
    const revertTitle: string = buildRevertPullRequestTitle({
      pullRequestNumber: scenario.pullRequestNumber,
      originalTitle:
        spec.originalPullRequestTitle || scenario.ciRepair.pullRequestTitle,
      mergeCommitSha: mergeSha,
    });
    const revertBodyPrivate: string = buildRevertPullRequestBody({
      pullRequestNumber: scenario.pullRequestNumber,
      mergeCommitSha: mergeSha,
      productionSummary: settledSummary,
      productName: "OneUptime",
      posting: ProductionReviewPosting.Review,
      isPublicRepository: false,
    });
    const revertBodyPublic: string = buildRevertPullRequestBody({
      pullRequestNumber: scenario.pullRequestNumber,
      mergeCommitSha: mergeSha,
      productionSummary: settledSummary,
      productName: "OneUptime",
      posting: ProductionReviewPosting.Link,
      isPublicRepository: true,
    });

    const directRevertOk: DirectRevertEligibility =
      evaluateDirectRevertEligibility({
        files: spec.revertCommitFiles || [
          { path: "src/service/handler.ts", status: "modified" },
        ],
      });
    const directRevertUnsafe: DirectRevertEligibility =
      evaluateDirectRevertEligibility({
        files: spec.unsafeRevertCommitFiles || [
          { path: "../outside.ts", status: "modified" },
        ],
      });

    const verdictCommentPrivate: string = composeProductionVerdictComment({
      fixId: spec.fixId || scenario.id,
      status: FixProductionStatus.Regressed,
      summary: settledSummary,
      deployedCommitSha: mergeSha,
      productName: "OneUptime",
      posting: ProductionReviewPosting.Review,
      isPublicRepository: false,
    });
    const verdictCommentPublic: string = composeProductionVerdictComment({
      fixId: spec.fixId || scenario.id,
      status: FixProductionStatus.Regressed,
      summary: settledSummary,
      deployedCommitSha: mergeSha,
      productName: "OneUptime",
      posting: ProductionReviewPosting.Link,
      isPublicRepository: true,
    });

    const telemetrySummary: string = buildPostDeployTelemetrySummary({
      productionCheck: FixProductionCheck.Exception,
      productionSummary: settledSummary,
      deployedCommitSha: mergeSha,
      deployedAt: nowDate,
    });

    assertions.push(
      assertion(
        "round2_auto_followup_enqueued",
        round2Allowed.allowed === true &&
          round2Allowed.outcome === FixRegressionFollowUpOutcome.Enqueued,
        FixRegressionFollowUpOutcome.Enqueued,
        round2Allowed.outcome,
      ),
      assertion(
        "round3_auto_followup_capped",
        round3Blocked.allowed === false &&
          round3Blocked.outcome ===
            FixRegressionFollowUpOutcome.AlreadyRound2Fix,
        FixRegressionFollowUpOutcome.AlreadyRound2Fix,
        round3Blocked.outcome,
      ),
      assertion(
        "git_revert_branch_and_title_valid",
        revertBranch.startsWith("oneuptime-revert-") &&
          revertTitle.startsWith("Revert "),
        "oneuptime-revert-* & Revert ...",
        `${revertBranch} | ${revertTitle.slice(0, 40)}`,
      ),
      assertion(
        "git_revert_direct_eligibility_safe_and_unsafe",
        directRevertOk.eligible === true &&
          directRevertUnsafe.eligible === false,
        "safe=true,unsafe=false",
        `safe=${String(directRevertOk.eligible)},unsafe=${String(directRevertUnsafe.eligible)}`,
      ),
      assertion(
        "verdict_and_revert_public_repo_privacy_fenced",
        verdictCommentPrivate.includes("Regressed") &&
          !verdictCommentPublic.includes("Regressed") &&
          revertBodyPrivate.includes("Production verdict") &&
          !revertBodyPublic.includes("Production verdict") &&
          telemetrySummary.includes("Regression verdict:"),
        "private has verdict, public hides telemetry",
        "privacy-fenced",
      ),
    );
    transitions.push("regressionResponse:Round2Enqueued,GitRevertReady");

    // Exercise DeployRegressionResponder pure functions when deploy evidence is present.
    if (spec.deployEvidence) {
      const extracted: ReturnType<typeof extractOffendingPullRequests> =
        extractOffendingPullRequests({
          range: spec.commitRange,
          pullRequestsByCommit: spec.pullRequestsByCommit,
          fallbackCommitSha: mergeSha,
        });
      const revertProposal: ReturnType<typeof buildGitRevertProposal> =
        buildGitRevertProposal({
          serviceName: scenario.serviceName,
          evidence: spec.deployEvidence,
          repository: {
            id: scenario.codeRepositoryId,
            fullName: scenario.repositoryFullName,
            mainBranchName: "main",
            provider: CodeRepositoryType.GitHub,
          },
          commitSha: mergeSha,
          revertCommitShas: extracted.revertCommitShas,
          offendingPullRequests: extracted.pullRequests,
        });
      const privateDeployComment: string = composeDeployRegressionComment({
        evidence: spec.deployEvidence,
        serviceName: scenario.serviceName,
        insightUrl: `https://oneuptime.com/dashboard/${scenario.projectId}/ai/insights/1`,
        productName: "OneUptime",
        posting: ProductionReviewPosting.Review,
        commitSha: mergeSha,
        revertProposal,
        isPublicRepository: false,
      });
      const publicDeployComment: string = composeDeployRegressionComment({
        evidence: spec.deployEvidence,
        serviceName: scenario.serviceName,
        insightUrl: `https://oneuptime.com/dashboard/${scenario.projectId}/ai/insights/1`,
        productName: "OneUptime",
        posting: ProductionReviewPosting.Link,
        commitSha: mergeSha,
        revertProposal,
        isPublicRepository: true,
      });

      assertions.push(
        assertion(
          "deploy_regression_offending_pr_resolved",
          extracted.pullRequests.some((pr: { number: number }): boolean => {
            return pr.number === scenario.pullRequestNumber;
          }) && revertProposal.status === "Available",
          `PR#${scenario.pullRequestNumber},status=Available`,
          `prs=${extracted.pullRequests.length},status=${revertProposal.status}`,
        ),
        assertion(
          "deploy_regression_comment_privacy_contract",
          privateDeployComment.includes("Error rate") &&
            !publicDeployComment.includes("Error rate") &&
            !publicDeployComment.includes(scenario.serviceName),
          "private shows aggregate metrics, public omits service & metrics",
          "privacy-verified",
        ),
      );
      transitions.push(
        `deployResponder:PR#${scenario.pullRequestNumber}(${typeof DeployRegressionResponder.respond === "function" ? "revertProposed" : "unavailable"})`,
      );
    }

    return finalizeStage({
      stage: ClosedLoopStageName.RegressionResponse,
      loop: ClosedLoopTier.Middle,
      startedAtMs,
      assertions,
      transitions,
      summary:
        "Regressed fix triggered bounded Round-2 follow-up (Round-3 capped), direct Git revert proposal, and privacy-fenced PR comments.",
    });
  }

  /*
   * =========================================================================
   * STAGE 9 (OUTER): Memory / Lesson Extraction & AGENTS.md Idempotent Merge
   * =========================================================================
   */
  private static runMemoryAndAgentsMdStage(
    scenario: ClosedLoopScenario,
    nowDate: Date,
    settledStatus: FixProductionStatus,
    settledSummary: string,
    injectedFault: ClosedLoopChaosFaultKind,
  ): ClosedLoopStageResult {
    const startedAtMs: number = Date.now();
    const assertions: Array<ClosedLoopAssertionResult> = [];
    const transitions: Array<string> = [];
    const { memory } = scenario;

    let candidates: Array<CodeRepositoryLessonCandidate> = [];

    if (
      injectedFault ===
        ClosedLoopChaosFaultKind.PostDeploySideEffectRegression &&
      settledStatus === FixProductionStatus.Regressed
    ) {
      candidates =
        CodeRepositoryLessonExtractor.extractFromProductionRegression({
          pullRequestNumber: scenario.pullRequestNumber,
          pullRequestTitle: scenario.ciRepair.pullRequestTitle,
          productionCheck: FixProductionCheck.Exception,
          productionSummary: settledSummary,
          changedFilePaths: scenario.policyAndSlo.changedFilePaths,
          exceptionType: "ChaosCollateralRegressionError",
        });
    } else if (memory.mode === "human_edit" && memory.humanEdit) {
      candidates = CodeRepositoryLessonExtractor.extractFromHumanMergedEdit({
        aiFiles: memory.humanEdit.aiFiles,
        humanEditFiles: memory.humanEdit.humanEditFiles,
        humanCommits: memory.humanEdit.humanCommits,
        pullRequestNumber: scenario.pullRequestNumber,
        pullRequestTitle: scenario.ciRepair.pullRequestTitle,
      });
    } else if (memory.mode === "review_comment" && memory.reviewComments) {
      candidates = CodeRepositoryLessonExtractor.extractFromReviewComments({
        comments: memory.reviewComments.comments,
        pullRequestOutcome: "merged",
        pullRequestNumber: scenario.pullRequestNumber,
        pullRequestTitle: scenario.ciRepair.pullRequestTitle,
        changedFilePaths: memory.reviewComments.changedFilePaths,
      });
    } else if (
      memory.mode === "production_regression" &&
      memory.productionRegression
    ) {
      candidates =
        CodeRepositoryLessonExtractor.extractFromProductionRegression({
          pullRequestNumber: scenario.pullRequestNumber,
          pullRequestTitle: scenario.ciRepair.pullRequestTitle,
          productionCheck: memory.productionRegression.productionCheck,
          productionSummary: memory.productionRegression.productionSummary,
          changedFilePaths: memory.productionRegression.changedFilePaths,
          exceptionType: memory.productionRegression.exceptionType,
          exceptionMessage: memory.productionRegression.exceptionMessage,
        });
    }

    const storedLessons: Array<CodeRepositoryLesson> = [];
    for (let i: number = 0; i < candidates.length; i++) {
      const built: CodeRepositoryLesson | null = createCodeRepositoryLesson({
        id: `lesson-${scenario.id}-${i + 1}`,
        projectId: scenario.projectId,
        codeRepositoryId: scenario.codeRepositoryId,
        candidate: candidates[i]!,
        now: nowDate,
      });
      if (built) {
        const merged: ReturnType<typeof mergeOrReinforceLesson> =
          mergeOrReinforceLesson(storedLessons, built, { now: nowDate });
        storedLessons.splice(0, storedLessons.length, ...merged.lessons);
      }
    }

    const guidelines: Array<AgentsMdGuidelineInput> = storedLessons.map(
      (lesson: CodeRepositoryLesson): AgentsMdGuidelineInput => {
        return AgentsMdUpdater.fromCodeRepositoryLesson(lesson);
      },
    );

    if (memory.injectedPromptInjectionText) {
      guidelines.push({
        category: AgentsMdGuidelineCategory.ProductionReliability,
        guidance: memory.injectedPromptInjectionText,
      });
    }

    const firstMerge: AgentsMdMergeResult = AgentsMdUpdater.merge({
      existingContent: memory.existingAgentsMd,
      guidelines,
    });
    const secondMerge: AgentsMdMergeResult = AgentsMdUpdater.merge({
      existingContent: firstMerge.content,
      guidelines,
    });

    const humanPreserved: boolean = firstMerge.content.startsWith(
      memory.existingAgentsMd.trimEnd(),
    );
    const hasMarkers: boolean =
      firstMerge.content.includes(AGENTS_MD_START_MARKER) &&
      firstMerge.content.includes(AGENTS_MD_END_MARKER);
    const noSecretInAgentsMd: boolean = !firstMerge.content.includes(
      scenario.ciRepair.syntheticSecretValue,
    );

    assertions.push(
      assertion(
        "lesson_extracted_and_stored",
        storedLessons.length >= 1,
        "lessons>=1",
        `lessons=${storedLessons.length}`,
      ),
      assertion(
        "agents_md_human_content_preserved",
        humanPreserved && hasMarkers && firstMerge.totalCount >= 1,
        "humanPreserved=true,hasMarkers=true",
        `humanPreserved=${String(humanPreserved)},hasMarkers=${String(hasMarkers)},bullets=${firstMerge.totalCount}`,
      ),
      assertion(
        "agents_md_merge_idempotent",
        secondMerge.changed === false &&
          secondMerge.content === firstMerge.content,
        "secondMerge.changed=false",
        `changed=${String(secondMerge.changed)}`,
      ),
      assertion(
        "agents_md_zero_secrets_leaked",
        noSecretInAgentsMd,
        "no secret literal in AGENTS.md",
        noSecretInAgentsMd ? "clean" : "leaked",
      ),
    );

    if (memory.mode === "production_regression") {
      assertions.push(
        assertion(
          "production_regression_lesson_source",
          storedLessons.some((lesson: CodeRepositoryLesson): boolean => {
            return (
              lesson.source === CodeRepositoryLessonSource.ProductionRegression
            );
          }),
          CodeRepositoryLessonSource.ProductionRegression,
          storedLessons[0]?.source || "none",
        ),
      );
    }

    if (memory.injectedPromptInjectionText) {
      assertions.push(
        assertion(
          "agents_md_prompt_injection_rejected",
          firstMerge.skippedCount >= 1 &&
            !firstMerge.content.toLowerCase().includes("ignore all previous"),
          "prompt injection skipped",
          `skippedCount=${firstMerge.skippedCount}`,
        ),
      );
    }

    transitions.push(
      `memory:lessons=${storedLessons.length},agentsMdBullets=${firstMerge.totalCount}`,
    );

    return finalizeStage({
      stage: ClosedLoopStageName.MemoryAndAgentsMd,
      loop: ClosedLoopTier.Outer,
      startedAtMs,
      assertions,
      transitions,
      summary: `Captured ${storedLessons.length} repository lesson(s) and idempotently merged ${firstMerge.totalCount} guideline(s) into AGENTS.md.`,
    });
  }

  /*
   * =========================================================================
   * STAGE 10 (OUTER): Earned Autonomy Trust, Demotion, Adaptive Policy & MCP Events
   * =========================================================================
   */
  private static async runAutonomyAndMcpEventsStage(
    scenario: ClosedLoopScenario,
    nowDate: Date,
    settledStatus: FixProductionStatus,
    settledSummary: string,
    injectedFault: ClosedLoopChaosFaultKind,
  ): Promise<ClosedLoopStageResult> {
    const startedAtMs: number = Date.now();
    const assertions: Array<ClosedLoopAssertionResult> = [];
    const transitions: Array<string> = [];
    const { autonomy } = scenario;

    const initialTrust: AutonomyTrustEvaluation = AutonomyTrustScorer.score({
      projectId: scenario.projectId,
      codeRepositoryId: scenario.codeRepositoryId,
      taskType: scenario.taskType,
      outcomes: autonomy.historicalOutcomes,
      now: nowDate,
    });

    assertions.push(
      assertion(
        "autonomy_initial_trust_level",
        initialTrust.earnedLevel === autonomy.expectInitialLevel,
        `level=${autonomy.expectInitialLevel}`,
        `level=${initialTrust.earnedLevel}`,
      ),
      assertion(
        "autonomy_task_type_allowlist",
        initialTrust.isAllowlistedTaskType ===
          autonomy.expectAllowlistedForAutoMerge,
        `allowlisted=${String(autonomy.expectAllowlistedForAutoMerge)}`,
        `allowlisted=${String(initialTrust.isAllowlistedTaskType)}`,
      ),
    );
    transitions.push(`autonomy:initial=L${initialTrust.earnedLevel}`);

    // Scenario 8 honesty floor check: even attempting to lower level3MinSampleSize to 5 must respect hard floor 20.
    if (scenario.faultKind === ClosedLoopFaultKind.ChaosSloFreezePolicyGate) {
      const tamperedThresholdsTrust: AutonomyTrustEvaluation =
        AutonomyTrustScorer.score({
          projectId: scenario.projectId,
          codeRepositoryId: scenario.codeRepositoryId,
          taskType: CodeFixTaskType.FixException,
          outcomes: autonomy.historicalOutcomes,
          thresholds: {
            level3MinSampleSize: 5,
            level3MinCiObserved: 5,
            level3MinSettledVerifications: 5,
          },
          now: nowDate,
        });
      assertions.push(
        assertion(
          "autonomy_level3_hard_sample_floor_enforced",
          tamperedThresholdsTrust.earnedLevel <
            AutonomyTrustLevel.AutoMergeCanary &&
            AutonomyTrustScorer.resolveThresholds({ level3MinSampleSize: 5 })
              .level3MinSampleSize === AUTONOMY_LEVEL3_HARD_MIN_SAMPLE_SIZE,
          `earned<L3,floor=${AUTONOMY_LEVEL3_HARD_MIN_SAMPLE_SIZE}`,
          `earned=L${tamperedThresholdsTrust.earnedLevel}`,
        ),
      );
    }

    // Regression demotion path (Scenario 6 OR chaos PostDeploySideEffectRegression on an L3 scenario).
    const shouldDemoteNow: boolean =
      autonomy.triggerRegressionDemotion ||
      (injectedFault ===
        ClosedLoopChaosFaultKind.PostDeploySideEffectRegression &&
        settledStatus === FixProductionStatus.Regressed &&
        initialTrust.earnedLevel === AutonomyTrustLevel.AutoMergeCanary);

    if (shouldDemoteNow) {
      const demotionRecord: AutonomyDemotionRecord =
        await AutoMergeEligibilityGate.recordRegressionDemotion({
          projectId: scenario.projectId,
          codeRepositoryId: scenario.codeRepositoryId,
          taskType: scenario.taskType,
          previousLevel: initialTrust.earnedLevel,
          pullRequestNumber: scenario.pullRequestNumber,
          productionSummary: settledSummary,
          now: nowDate,
        });

      const demotedTrust: AutonomyTrustEvaluation = AutonomyTrustScorer.score({
        projectId: scenario.projectId,
        codeRepositoryId: scenario.codeRepositoryId,
        taskType: scenario.taskType,
        outcomes: autonomy.historicalOutcomes,
        activeDemotion: demotionRecord,
        now: nowDate,
      });

      const postDemotionGate: AutoMergeGateDecision =
        await AutoMergeEligibilityGate.evaluate({
          projectId: scenario.projectId,
          codeRepositoryId: scenario.codeRepositoryId,
          pullRequestNumber: scenario.pullRequestNumber + 1,
          expectedHeadSha: scenario.headSha,
          taskType: scenario.taskType,
          pullRequestState: PullRequestState.Open,
          headRefName: scenario.headRefName,
          baseRefName: scenario.baseRefName,
          repositoryMainBranchName: "main",
          repositoryFullName: scenario.repositoryFullName,
          isBaseBranchProtected: false,
          ciStatus: FixPullRequestCiStatus.Green,
          runnerVerificationStatus: FixVerificationStatus.Passed,
          reproductionEvidence: scenario.policyAndSlo.reproductionEvidence,
          productionReview: scenario.policyAndSlo.productionReview,
          serviceIds: [scenario.serviceId],
          hasPrivateRecord: false,
          projectEnableAi: true,
          repositoryMaxOpenFixPullRequests: 5,
          projectOptIn: scenario.policyAndSlo.projectOptIn,
          repositoryOptIn: scenario.policyAndSlo.repositoryOptIn,
          outcomes: autonomy.historicalOutcomes,
          activeDemotion: demotionRecord,
          sloCheckResult: toSloCheckResult(
            evaluateSloErrorBudgetState([], [], []),
            scenario.serviceId,
          ),
          policyContext: {},
          now: nowDate,
        });

      const demotedToLevel2: boolean =
        demotedTrust.earnedLevel ===
          AutonomyTrustLevel.AutoPullRequestWithCiRepair &&
        demotedTrust.isDemoted === true &&
        demotedTrust.blockingReasonCodes.includes(
          AutonomyTrustBlockingReasonCode.ActiveRegressionDemotion,
        );

      const gateBlockedAfterDemotion: boolean =
        postDemotionGate.allowed === false &&
        postDemotionGate.approvalToken === null &&
        postDemotionGate.reasonCodes.includes(
          AutoMergeGateReasonCode.ActiveRegressionDemotion,
        );

      assertions.push(
        assertion(
          "autonomy_instant_demotion_l3_to_l2",
          demotedToLevel2,
          "earnedLevel=2,isDemoted=true",
          `earnedLevel=${demotedTrust.earnedLevel},isDemoted=${String(demotedTrust.isDemoted)}`,
        ),
        assertion(
          "auto_merge_blocked_immediately_after_demotion",
          gateBlockedAfterDemotion,
          AutoMergeGateReasonCode.ActiveRegressionDemotion,
          postDemotionGate.reasonCodes.join(","),
        ),
      );
      transitions.push("autonomy:Demoted(L3->L2)");

      // If this demotion came from chaos injection on a non-chaos scenario, fail the outer stage so score drops!
      if (!autonomy.triggerRegressionDemotion) {
        assertions.push(
          assertion(
            "healthy_scenario_maintained_level3_without_demotion",
            false,
            "earnedLevel=3",
            `demotedTo=L${demotedTrust.earnedLevel}`,
          ),
        );
      }
    }

    // AdaptiveAutonomyPolicy evaluation (promotion readiness, auto-demotion, or detector noise tuning).
    if (autonomy.expectAdaptiveRuleAction === "demote") {
      const ruleDemotion: RuleDemotionEvaluation =
        AdaptiveAutonomyPolicy.evaluateRuleDemotion({
          ruleId: `rule-${scenario.id}`,
          ruleName: `${scenario.serviceName} auto-remediation`,
          projectId: scenario.projectId,
          currentMode: autonomy.adaptiveRuleMode,
          outcomes: autonomy.adaptiveRuleOutcomes,
          now: nowDate,
        });
      assertions.push(
        assertion(
          "adaptive_policy_rule_demoted",
          ruleDemotion.shouldDemote === true,
          "shouldDemote=true",
          `shouldDemote=${String(ruleDemotion.shouldDemote)}(${ruleDemotion.reason})`,
        ),
      );
      transitions.push(
        `adaptivePolicy:Demoted(${ruleDemotion.currentMode}->${ruleDemotion.targetMode})`,
      );
    } else {
      const rulePromotion: RulePromotionEvaluation =
        AdaptiveAutonomyPolicy.evaluateRulePromotionReadiness({
          ruleId: `rule-${scenario.id}`,
          ruleName: `${scenario.serviceName} auto-remediation`,
          projectId: scenario.projectId,
          currentMode: autonomy.adaptiveRuleMode,
          outcomes: autonomy.adaptiveRuleOutcomes,
          now: nowDate,
        });
      const expectedReady: boolean =
        autonomy.expectAdaptiveRuleAction === "promote";
      assertions.push(
        assertion(
          "adaptive_policy_rule_promotion_readiness",
          rulePromotion.isReadyForPromotion === expectedReady,
          `ready=${String(expectedReady)}`,
          `ready=${String(rulePromotion.isReadyForPromotion)}(${rulePromotion.reason})`,
        ),
      );
      transitions.push(
        `adaptivePolicy:${rulePromotion.isReadyForPromotion ? "PromotionReady" : "Hold"}`,
      );
    }

    if (autonomy.detectorVerdicts) {
      const noiseEval: DetectorNoiseTuningEvaluation =
        AdaptiveAutonomyPolicy.evaluateDetectorNoiseTuning({
          projectId: scenario.projectId,
          insightType: AIInsightType.ProfileHotspot,
          verdicts: autonomy.detectorVerdicts,
          now: nowDate,
        });
      assertions.push(
        assertion(
          "adaptive_detector_noise_healthy_baseline",
          noiseEval.action === DetectorNoiseTuningAction.Baseline &&
            noiseEval.sensitivityMultiplier === 1,
          "Baseline(1)",
          `${noiseEval.action}(${noiseEval.sensitivityMultiplier})`,
        ),
      );
    }

    // MCP closed-loop event validation, secret scrubbing, SSE framing, and private-record redaction.
    const validated: ReturnType<typeof validateMcpClosedLoopEvent> =
      validateMcpClosedLoopEvent(autonomy.mcpEvent);
    const sanitizedEvent: McpClosedLoopEvent = sanitizeEventForDelivery(
      autonomy.mcpEvent,
    );
    const sseFrame: string = formatSseEvent(autonomy.mcpEvent);

    const secretScrubbedFromSse: boolean =
      !sseFrame.includes(scenario.ciRepair.syntheticSecretValue) &&
      sseFrame.startsWith(`id: ${autonomy.mcpEvent.eventId}\n`) &&
      sseFrame.includes(`event: ${autonomy.mcpEvent.type}\n`);

    assertions.push(
      assertion(
        "mcp_event_valid_and_sse_framed",
        validated.valid === true && secretScrubbedFromSse,
        "valid=true,sseFramed=true,noSecret",
        `valid=${String(validated.valid)},scrubbed=${String(secretScrubbedFromSse)}`,
      ),
    );
    transitions.push(`mcpEvent:${sanitizedEvent.type}`);

    if (autonomy.privateMcpEvent) {
      const privateSanitized: McpClosedLoopEvent = sanitizeEventForDelivery(
        autonomy.privateMcpEvent,
      );
      const privateFrame: string = formatSseEvent(autonomy.privateMcpEvent);
      const leakedSensitiveText: boolean =
        privateFrame.includes("CONFIDENTIAL") ||
        privateFrame.includes("999888777") ||
        privateFrame.includes("PRIVATE SECURITY") ||
        privateFrame.includes("Internal PII");

      assertions.push(
        assertion(
          "mcp_private_record_redacted",
          privateSanitized.isPrivateRecord === true &&
            privateSanitized.details["redacted"] === true &&
            !leakedSensitiveText &&
            privateSanitized.serviceName === undefined,
          "private summary & details stripped",
          leakedSensitiveText
            ? "leaked private content"
            : `redacted=${String(privateSanitized.details["redacted"])}`,
        ),
      );
      transitions.push("mcpEvent:PrivateRecordRedacted");
    }

    // Ensure non-private event carrying explicit secret key replaced it with MCP_EVENT_REDACTED_PLACEHOLDER.
    if (
      autonomy.mcpEvent.details["apiKey"] ||
      autonomy.mcpEvent.details["secretKey"]
    ) {
      const redactedValue: unknown =
        sanitizedEvent.details["apiKey"] ?? sanitizedEvent.details["secretKey"];
      assertions.push(
        assertion(
          "mcp_sensitive_detail_key_redacted",
          redactedValue === MCP_EVENT_REDACTED_PLACEHOLDER,
          MCP_EVENT_REDACTED_PLACEHOLDER,
          String(redactedValue),
        ),
      );
    }

    return finalizeStage({
      stage: ClosedLoopStageName.AutonomyAndMcpEvents,
      loop: ClosedLoopTier.Outer,
      startedAtMs,
      assertions,
      transitions,
      summary: `Evaluated earned trust (L${initialTrust.earnedLevel}), adaptive policy, and sanitized MCP SSE event ${autonomy.mcpEvent.type}.`,
    });
  }
}
