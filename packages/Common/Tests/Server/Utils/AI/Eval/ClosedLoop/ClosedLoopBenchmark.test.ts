import { describe, expect, test } from "@jest/globals";
import { LlmAnswerIssue } from "../../../../../../Types/Telemetry/LlmAnswerIssue";
import { ChangeImpactVerdict } from "../../../../../../Server/Utils/AI/SRE/ChangeImpact";
import ClosedLoopBenchmark, {
  ALL_CLOSED_LOOP_STAGES,
  ClosedLoopBenchmarkReport,
  ClosedLoopChaosFaultKind,
  ClosedLoopScenarioResult,
  ClosedLoopStageName,
  ClosedLoopStageResult,
  formatClosedLoopBenchmarkReport,
} from "../../../../../../Server/Utils/AI/Eval/ClosedLoop/ClosedLoopBenchmark";
import {
  ClosedLoopFaultKind,
  ClosedLoopScenario,
  DEFAULT_CLOSED_LOOP_NOW_ISO,
  DEFAULT_CLOSED_LOOP_SEED,
  buildClosedLoopScenarios,
  createDeterministicRandom,
} from "../../../../../../Server/Utils/AI/Eval/ClosedLoop/ClosedLoopScenarios";
import { seededRandom } from "../../../../../Helpers/SeededRandom";

/*
 * Zero out wall-clock durations so structural determinism assertions compare
 * every score, assertion, transition, and summary strictly without runtime
 * millisecond jitter.
 */
function stripVolatileTimings(
  report: ClosedLoopBenchmarkReport,
): ClosedLoopBenchmarkReport {
  return {
    ...report,
    totalDurationMs: 0,
    loopLatenciesMs: {
      innerMs: 0,
      middleMs: 0,
      outerMs: 0,
    },
    scenarios: report.scenarios.map(
      (scenario: ClosedLoopScenarioResult): ClosedLoopScenarioResult => {
        return {
          ...scenario,
          durationMs: 0,
          stageResults: scenario.stageResults.map(
            (stage: ClosedLoopStageResult): ClosedLoopStageResult => {
              return {
                ...stage,
                durationMs: 0,
              };
            },
          ),
        };
      },
    ),
  };
}

function findScenarioResult(
  report: ClosedLoopBenchmarkReport,
  scenarioId: string,
): ClosedLoopScenarioResult {
  const found: ClosedLoopScenarioResult | undefined = report.scenarios.find(
    (entry: ClosedLoopScenarioResult): boolean => {
      return entry.scenarioId === scenarioId;
    },
  );

  if (!found) {
    throw new Error(`Expected scenario result for "${scenarioId}".`);
  }

  return found;
}

function findStageResult(
  scenario: ClosedLoopScenarioResult,
  stageName: ClosedLoopStageName,
): ClosedLoopStageResult {
  const found: ClosedLoopStageResult | undefined = scenario.stageResults.find(
    (entry: ClosedLoopStageResult): boolean => {
      return entry.stage === stageName;
    },
  );

  if (!found) {
    throw new Error(
      `Expected stage "${stageName}" in scenario "${scenario.scenarioId}".`,
    );
  }

  return found;
}

describe("ClosedLoopBenchmark end-to-end closed-loop and chaos verification suite", () => {
  test("passes all 8 planted fault and chaos scenarios with Closed-Loop Score 100 in under 2 seconds", async () => {
    const report: ClosedLoopBenchmarkReport = await ClosedLoopBenchmark.run({
      seed: DEFAULT_CLOSED_LOOP_SEED,
      random: seededRandom(DEFAULT_CLOSED_LOOP_SEED),
      nowIso: DEFAULT_CLOSED_LOOP_NOW_ISO,
    });

    expect(report.scenarioCount).toBe(8);
    expect(report.passedScenarioCount).toBe(8);
    expect(report.failedScenarioCount).toBe(0);
    expect(report.stageCount).toBe(8 * ALL_CLOSED_LOOP_STAGES.length);
    expect(report.passedStageCount).toBe(report.stageCount);
    expect(report.passedAssertionCount).toBe(report.assertionCount);
    expect(report.assertionCount).toBeGreaterThanOrEqual(120);

    expect(report.innerLoopScore).toBe(100);
    expect(report.middleLoopScore).toBe(100);
    expect(report.outerLoopScore).toBe(100);
    expect(report.closedLoopScore).toBe(100);

    for (const stageName of ALL_CLOSED_LOOP_STAGES) {
      expect(report.stagePassRates[stageName]).toBe(100);
    }

    // Zero external network/DB latency sanity check.
    expect(report.totalDurationMs).toBeLessThan(2000);

    for (const scenario of report.scenarios) {
      expect(scenario.passed).toBe(true);
      expect(scenario.scorePoints).toBe(100);
      expect(scenario.innerLoopScorePoints).toBe(100);
      expect(scenario.middleLoopScorePoints).toBe(100);
      expect(scenario.outerLoopScorePoints).toBe(100);
      expect(scenario.injectedChaosFault).toBe(ClosedLoopChaosFaultKind.None);
    }
  });

  test("verifies key end-to-end transitions for every planted fault and chaos scenario", async () => {
    const report: ClosedLoopBenchmarkReport = await ClosedLoopBenchmark.run({
      seed: 424242,
      random: seededRandom(424242),
    });

    // 1. Exception Crash -> Level 3 Canary Auto-Merge -> Verified -> Learned
    const exceptionScenario: ClosedLoopScenarioResult = findScenarioResult(
      report,
      "exception-crash-closed-loop",
    );
    expect(exceptionScenario.faultKind).toBe(
      ClosedLoopFaultKind.ExceptionCrash,
    );
    expect(exceptionScenario.transitions).toEqual(
      expect.arrayContaining([
        "detect:ExceptionSpike(High)",
        "correlate:primary=exc-checkout-percentoff,suppressed=1",
        "ciRepair:ci-repair-enqueued",
        "autoMerge:Approved(tokenVerified)",
        "verify:Verified",
        "regressionResponse:Skipped(Verified)",
        "autonomy:initial=L3",
        "adaptivePolicy:PromotionReady",
        "mcpEvent:fix.verified",
      ]),
    );

    // 2. N+1 Trace Latency Regression
    const latencyScenario: ClosedLoopScenarioResult = findScenarioResult(
      report,
      "n-plus-one-latency-closed-loop",
    );
    expect(latencyScenario.transitions).toEqual(
      expect.arrayContaining([
        "detect:TraceLatencyRegression(High)",
        "correlate:primary=trace-orders-n-plus-one,suppressed=1",
        "verify:Verified",
        "autonomy:initial=L2",
      ]),
    );

    // 3. CPU Profile Hotspot (including 1-hop Service Map correlation & CI repair attempt cap)
    const profileScenario: ClosedLoopScenarioResult = findScenarioResult(
      report,
      "cpu-profile-hotspot-closed-loop",
    );
    expect(profileScenario.transitions).toEqual(
      expect.arrayContaining([
        "detect:ProfileHotspot(serializeInvoiceGraph)",
        "correlate:primary=trace-gateway-billing-latency,suppressed=1",
        "ciRepair:ci-repair-max-attempts-reached",
        "verify:Verified",
      ]),
    );

    // 4. RUM Rage-Click Frustration Spike
    const rumScenario: ClosedLoopScenarioResult = findScenarioResult(
      report,
      "rum-rage-click-ux-closed-loop",
    );
    expect(rumScenario.transitions).toEqual(
      expect.arrayContaining([
        "detect:RumFrustrationSpike(rageClick,High)",
        "correlate:primary=rum-frustration-checkout-payment,suppressed=1",
        "verify:Verified",
      ]),
    );

    // 5. LLM Bad-Answer / Cost Spike
    const llmScenario: ClosedLoopScenarioResult = findScenarioResult(
      report,
      "llm-bad-answer-cost-spike-closed-loop",
    );
    expect(llmScenario.transitions).toEqual(
      expect.arrayContaining([
        `detect:LlmBadAnswerSpike(${LlmAnswerIssue.CutOff},High)`,
        "correlate:primary=llm-bad-answer-copilot,suppressed=1",
        "verify:Verified",
      ]),
    );

    // 6. Deploy Regression & Chaos Bad-Fix Rollback + Instant Level 3 -> Level 2 Demotion
    const rollbackScenario: ClosedLoopScenarioResult = findScenarioResult(
      report,
      "deploy-regression-chaos-rollback-demotion",
    );
    expect(rollbackScenario.isChaosScenario).toBe(true);
    expect(rollbackScenario.transitions).toEqual(
      expect.arrayContaining([
        `detect:DeployRegression(${ChangeImpactVerdict.Suspect},High)`,
        "correlate:primary=deploy-reg-payments-v4120,suppressed=2",
        "canary:Fail(score=0)",
        "verify:Regressed(sideEffectGuard)",
        "regressionResponse:Round2Enqueued,GitRevertReady",
        "autonomy:initial=L3",
        "autonomy:Demoted(L3->L2)",
        "adaptivePolicy:Demoted(FullAuto->Suggest)",
        "mcpEvent:fix.regressed",
        "mcpEvent:PrivateRecordRedacted",
      ]),
    );

    // 7. GitOps Drift Recovery
    const gitOpsScenario: ClosedLoopScenarioResult = findScenarioResult(
      report,
      "gitops-drift-recovery-closed-loop",
    );
    expect(gitOpsScenario.transitions).toEqual(
      expect.arrayContaining([
        "detect:GitOpsDrift(spec.replicas)",
        "policy:RequireApproval",
        "verify:GitOpsHeld(Verified)",
        "autonomy:initial=L2",
        "mcpEvent:insight.code_fault",
      ]),
    );

    // 8. Chaos: SLO Error-Budget Freeze & PolicyGateway Fail-Closed Gate
    const sloFreezeScenario: ClosedLoopScenarioResult = findScenarioResult(
      report,
      "chaos-slo-freeze-policy-gateway-gate",
    );
    expect(sloFreezeScenario.isChaosScenario).toBe(true);
    expect(sloFreezeScenario.transitions).toEqual(
      expect.arrayContaining([
        "detect:SloFreeze(frozen)",
        "policy:Deny",
        "sloFreeze:featureBlocked,reliabilityExempted",
        "canary:InsufficientData(score=0)",
        "verify:ChaosFailClosed(sloFreeze,redCi,sensitiveLeak,privateRecord)",
        "mcpEvent:pr.ci_failed",
        "mcpEvent:PrivateRecordRedacted",
      ]),
    );
  });

  test("is strictly deterministic with both seededRandom and built-in SHA-256 stream", async () => {
    const seed: number = 90012026;

    // 1. Canonical Common/Tests/Helpers/SeededRandom
    const runSeeded1: ClosedLoopBenchmarkReport = await ClosedLoopBenchmark.run(
      {
        seed,
        random: seededRandom(seed),
      },
    );
    const runSeeded2: ClosedLoopBenchmarkReport = await ClosedLoopBenchmark.run(
      {
        seed,
        random: seededRandom(seed),
      },
    );

    expect(stripVolatileTimings(runSeeded1)).toEqual(
      stripVolatileTimings(runSeeded2),
    );
    expect(formatClosedLoopBenchmarkReport(runSeeded1)).toBe(
      formatClosedLoopBenchmarkReport(runSeeded2),
    );

    // 2. Built-in default SHA-256 counter-mode deterministic stream
    const runDefault1: ClosedLoopBenchmarkReport =
      await ClosedLoopBenchmark.run({ seed });
    const runDefault2: ClosedLoopBenchmarkReport =
      await ClosedLoopBenchmark.run({ seed });

    expect(stripVolatileTimings(runDefault1)).toEqual(
      stripVolatileTimings(runDefault2),
    );
    expect(formatClosedLoopBenchmarkReport(runDefault1)).toBe(
      formatClosedLoopBenchmarkReport(runDefault2),
    );

    // 3. Different seeds generate distinct synthetic IDs/SHAs while still passing 100%
    const scenariosA: Array<ClosedLoopScenario> = buildClosedLoopScenarios({
      seed: 101,
      random: seededRandom(101),
    });
    const scenariosB: Array<ClosedLoopScenario> = buildClosedLoopScenarios({
      seed: 202,
      random: seededRandom(202),
    });

    expect(scenariosA[0]!.projectId).not.toBe(scenariosB[0]!.projectId);
    expect(scenariosA[0]!.headSha).not.toBe(scenariosB[0]!.headSha);
    expect(scenariosA[0]!.headSha).toMatch(/^[0-9a-f]{40}$/);

    const differentSeedReport: ClosedLoopBenchmarkReport =
      await ClosedLoopBenchmark.run({
        seed: 202,
        random: seededRandom(202),
      });
    expect(differentSeedReport.closedLoopScore).toBe(100);
  });

  test("validates createDeterministicRandom input bounds", () => {
    expect(() => {
      return createDeterministicRandom(1.5);
    }).toThrow(RangeError);

    const draw: (limit?: number) => number = createDeterministicRandom(77);
    const first: number = draw();
    expect(first).toBeGreaterThanOrEqual(0);
    expect(first).toBeLessThan(1);

    const bounded: number = draw(10);
    expect(Number.isInteger(bounded)).toBe(true);
    expect(bounded).toBeGreaterThanOrEqual(0);
    expect(bounded).toBeLessThan(10);

    expect(() => {
      return draw(0);
    }).toThrow(RangeError);
  });

  describe("chaos fault injection forces exact rollback, refusal, and demotion transitions", () => {
    test("injected PostDeploySideEffectRegression downgrades Verified -> Regressed, triggers Round-2/Revert, and demotes L3 -> L2", async () => {
      const report: ClosedLoopBenchmarkReport = await ClosedLoopBenchmark.run({
        seed: DEFAULT_CLOSED_LOOP_SEED,
        random: seededRandom(DEFAULT_CLOSED_LOOP_SEED),
        chaosInjection: {
          faultKind: ClosedLoopChaosFaultKind.PostDeploySideEffectRegression,
          targetScenarioId: "exception-crash-closed-loop",
        },
      });

      const target: ClosedLoopScenarioResult = findScenarioResult(
        report,
        "exception-crash-closed-loop",
      );
      const unaffected: ClosedLoopScenarioResult = findScenarioResult(
        report,
        "n-plus-one-latency-closed-loop",
      );

      expect(target.passed).toBe(false);
      expect(target.injectedChaosFault).toBe(
        ClosedLoopChaosFaultKind.PostDeploySideEffectRegression,
      );
      expect(target.middleLoopScorePoints).toBeLessThan(100);
      expect(target.outerLoopScorePoints).toBeLessThan(100);
      expect(target.transitions).toEqual(
        expect.arrayContaining([
          "verify:Regressed(sideEffectGuard)",
          "regressionResponse:Round2Enqueued,GitRevertReady",
          "autonomy:Demoted(L3->L2)",
        ]),
      );

      const verifyStage: ClosedLoopStageResult = findStageResult(
        target,
        ClosedLoopStageName.ProductionVerification,
      );
      expect(verifyStage.passed).toBe(false);

      // Targeted chaos leaves other scenarios cleanly passing at 100.
      expect(unaffected.passed).toBe(true);
      expect(unaffected.scorePoints).toBe(100);

      // Overall score must drop below 100 (never silently passes).
      expect(report.passedScenarioCount).toBe(7);
      expect(report.failedScenarioCount).toBe(1);
      expect(report.closedLoopScore).toBeLessThan(100);
    });

    test("injected CanaryCriticalMetricDegradation fails canary analysis with score 0", async () => {
      const report: ClosedLoopBenchmarkReport = await ClosedLoopBenchmark.run({
        seed: DEFAULT_CLOSED_LOOP_SEED,
        random: seededRandom(DEFAULT_CLOSED_LOOP_SEED),
        chaosInjection: {
          faultKind: ClosedLoopChaosFaultKind.CanaryCriticalMetricDegradation,
          targetScenarioId: "exception-crash-closed-loop",
        },
      });

      const target: ClosedLoopScenarioResult = findScenarioResult(
        report,
        "exception-crash-closed-loop",
      );
      const canaryStage: ClosedLoopStageResult = findStageResult(
        target,
        ClosedLoopStageName.CanaryAnalysis,
      );

      expect(target.passed).toBe(false);
      expect(canaryStage.passed).toBe(false);
      expect(canaryStage.transitions).toContain("canary:Fail(score=0)");
      expect(report.closedLoopScore).toBeLessThan(100);
    });

    test("injected SloErrorBudgetFreeze causes AutoMergeEligibilityGate to fail closed with SloDeploymentsNotAllowed", async () => {
      const report: ClosedLoopBenchmarkReport = await ClosedLoopBenchmark.run({
        seed: DEFAULT_CLOSED_LOOP_SEED,
        random: seededRandom(DEFAULT_CLOSED_LOOP_SEED),
        chaosInjection: {
          faultKind: ClosedLoopChaosFaultKind.SloErrorBudgetFreeze,
          targetScenarioId: "exception-crash-closed-loop",
        },
      });

      const target: ClosedLoopScenarioResult = findScenarioResult(
        report,
        "exception-crash-closed-loop",
      );
      const policyStage: ClosedLoopStageResult = findStageResult(
        target,
        ClosedLoopStageName.PolicyAndSloGate,
      );

      expect(target.passed).toBe(false);
      expect(policyStage.passed).toBe(false);
      expect(
        policyStage.transitions.some((entry: string): boolean => {
          return (
            entry.startsWith("autoMerge:Denied(") &&
            entry.includes("slo_deployments_not_allowed")
          );
        }),
      ).toBe(true);
      expect(report.closedLoopScore).toBeLessThan(100);
    });

    test("injected CiCheckFailure causes AutoMergeEligibilityGate to fail closed with CiNotGreen", async () => {
      const report: ClosedLoopBenchmarkReport = await ClosedLoopBenchmark.run({
        seed: DEFAULT_CLOSED_LOOP_SEED,
        random: seededRandom(DEFAULT_CLOSED_LOOP_SEED),
        chaosInjection: {
          faultKind: ClosedLoopChaosFaultKind.CiCheckFailure,
          targetScenarioId: "exception-crash-closed-loop",
        },
      });

      const target: ClosedLoopScenarioResult = findScenarioResult(
        report,
        "exception-crash-closed-loop",
      );
      const policyStage: ClosedLoopStageResult = findStageResult(
        target,
        ClosedLoopStageName.PolicyAndSloGate,
      );

      expect(target.passed).toBe(false);
      expect(policyStage.passed).toBe(false);
      expect(
        policyStage.transitions.some((entry: string): boolean => {
          return (
            entry.startsWith("autoMerge:Denied(") &&
            entry.includes("ci_not_green")
          );
        }),
      ).toBe(true);
    });

    test("injected SensitiveDataLeakInReview causes AutoMergeEligibilityGate to fail closed", async () => {
      const report: ClosedLoopBenchmarkReport = await ClosedLoopBenchmark.run({
        seed: DEFAULT_CLOSED_LOOP_SEED,
        random: seededRandom(DEFAULT_CLOSED_LOOP_SEED),
        chaosInjection: {
          faultKind: ClosedLoopChaosFaultKind.SensitiveDataLeakInReview,
          targetScenarioId: "exception-crash-closed-loop",
        },
      });

      const target: ClosedLoopScenarioResult = findScenarioResult(
        report,
        "exception-crash-closed-loop",
      );
      const policyStage: ClosedLoopStageResult = findStageResult(
        target,
        ClosedLoopStageName.PolicyAndSloGate,
      );

      expect(target.passed).toBe(false);
      expect(policyStage.passed).toBe(false);
      expect(
        policyStage.transitions.some((entry: string): boolean => {
          return (
            entry.startsWith("autoMerge:Denied(") &&
            entry.includes("production_review_sensitive_data_leak")
          );
        }),
      ).toBe(true);
    });

    test("injected ActiveAutonomyDemotion causes AutoMergeEligibilityGate to fail closed", async () => {
      const report: ClosedLoopBenchmarkReport = await ClosedLoopBenchmark.run({
        seed: DEFAULT_CLOSED_LOOP_SEED,
        random: seededRandom(DEFAULT_CLOSED_LOOP_SEED),
        chaosInjection: {
          faultKind: ClosedLoopChaosFaultKind.ActiveAutonomyDemotion,
          targetScenarioId: "exception-crash-closed-loop",
        },
      });

      const target: ClosedLoopScenarioResult = findScenarioResult(
        report,
        "exception-crash-closed-loop",
      );
      const policyStage: ClosedLoopStageResult = findStageResult(
        target,
        ClosedLoopStageName.PolicyAndSloGate,
      );

      expect(target.passed).toBe(false);
      expect(policyStage.passed).toBe(false);
      expect(
        policyStage.transitions.some((entry: string): boolean => {
          return (
            entry.startsWith("autoMerge:Denied(") &&
            entry.includes("active_regression_demotion")
          );
        }),
      ).toBe(true);
    });
  });

  describe("report formatting, secret redaction, and edge cases", () => {
    test("formats deterministic markdown summary without leaking any synthetic secret tokens", async () => {
      const scenarios: Array<ClosedLoopScenario> = buildClosedLoopScenarios({
        seed: DEFAULT_CLOSED_LOOP_SEED,
        random: seededRandom(DEFAULT_CLOSED_LOOP_SEED),
      });
      const report: ClosedLoopBenchmarkReport = await ClosedLoopBenchmark.run({
        seed: DEFAULT_CLOSED_LOOP_SEED,
        scenarios,
      });

      const markdownDefault: string = formatClosedLoopBenchmarkReport(report);
      const markdownWithTimings: string = formatClosedLoopBenchmarkReport(
        report,
        { includeRuntimeTimings: true },
      );

      expect(markdownDefault).toContain(
        "## Closed-Loop Reliability Benchmark Report",
      );
      expect(markdownDefault).toContain("**Closed-Loop Score:** 100/100");
      expect(markdownDefault).toContain("**Scenarios Passed:** 8 of 8");
      expect(markdownDefault).not.toContain("**Total Runtime (ms):**");
      expect(markdownWithTimings).toContain("**Total Runtime (ms):**");

      for (const scenario of scenarios) {
        expect(markdownDefault).toContain(`\`${scenario.id}\``);
        // No synthetic secret token may ever appear in report markdown or JSON output.
        expect(markdownDefault).not.toContain(
          scenario.ciRepair.syntheticSecretValue,
        );
        expect(JSON.stringify(report)).not.toContain(
          scenario.ciRepair.syntheticSecretValue,
        );
      }
    });

    test("handles empty scenario list cleanly in summarize without NaN", () => {
      const emptyReport: ClosedLoopBenchmarkReport =
        ClosedLoopBenchmark.summarize({
          seed: 1,
          evaluatedAtIso: DEFAULT_CLOSED_LOOP_NOW_ISO,
          scenarioResults: [],
          totalDurationMs: 0,
        });

      expect(emptyReport.scenarioCount).toBe(0);
      expect(emptyReport.closedLoopScore).toBe(0);
      expect(Number.isFinite(emptyReport.closedLoopScore)).toBe(true);
      expect(formatClosedLoopBenchmarkReport(emptyReport)).toContain(
        "**Closed-Loop Score:** 0/100",
      );
    });

    test("enforces tenant state isolation across scenarios and never discloses private record payloads in reports", async () => {
      const scenarios: Array<ClosedLoopScenario> = buildClosedLoopScenarios({
        seed: DEFAULT_CLOSED_LOOP_SEED,
        random: seededRandom(DEFAULT_CLOSED_LOOP_SEED),
      });

      // Run Scenario 6 (records L3 -> L2 demotion) immediately before Scenario 1 (requires L3 auto-merge approval).
      const rollbackScenario: ClosedLoopScenario = scenarios.find(
        (entry: ClosedLoopScenario): boolean => {
          return entry.id === "deploy-regression-chaos-rollback-demotion";
        },
      )!;
      const exceptionScenario: ClosedLoopScenario = scenarios.find(
        (entry: ClosedLoopScenario): boolean => {
          return entry.id === "exception-crash-closed-loop";
        },
      )!;

      const reversedOrderReport: ClosedLoopBenchmarkReport =
        await ClosedLoopBenchmark.run({
          seed: DEFAULT_CLOSED_LOOP_SEED,
          scenarios: [rollbackScenario, exceptionScenario],
        });

      expect(reversedOrderReport.passedScenarioCount).toBe(2);
      expect(reversedOrderReport.closedLoopScore).toBe(100);

      const serializedReport: string = JSON.stringify(reversedOrderReport);
      expect(serializedReport).not.toContain("CONFIDENTIAL INCIDENT TITLE");
      expect(serializedReport).not.toContain("999888777");
      expect(serializedReport).not.toContain("PRIVATE SECURITY INCIDENT");
    });

    test("supports suite-wide chaos injection and tags injected chaos in markdown report", async () => {
      const report: ClosedLoopBenchmarkReport = await ClosedLoopBenchmark.run({
        seed: DEFAULT_CLOSED_LOOP_SEED,
        random: seededRandom(DEFAULT_CLOSED_LOOP_SEED),
        chaosInjection: {
          faultKind: ClosedLoopChaosFaultKind.CanaryCriticalMetricDegradation,
        },
      });

      expect(report.failedScenarioCount).toBeGreaterThanOrEqual(6);
      expect(report.closedLoopScore).toBeLessThan(100);

      const markdown: string = formatClosedLoopBenchmarkReport(report);
      expect(markdown).toContain(
        `[chaos:${ClosedLoopChaosFaultKind.CanaryCriticalMetricDegradation}]`,
      );
      expect(markdown).toContain("| FAIL |");
    });
  });
});
