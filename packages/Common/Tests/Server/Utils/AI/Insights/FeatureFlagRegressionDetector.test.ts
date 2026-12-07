import { describe, expect, jest, test } from "@jest/globals";
import type { Mock } from "jest-mock";
import AIInsightSeverity from "../../../../../Types/AI/AIInsightSeverity";
import AIInsightType from "../../../../../Types/AI/AIInsightType";
import ObjectID from "../../../../../Types/ObjectID";
import {
  FeatureFlagCohortComparison,
  compareFeatureFlagVariants,
} from "../../../../../Utils/Telemetry/FeatureFlagAttributes";
import InsightDetectors from "../../../../../Server/Utils/AI/SRE/Insights/Detectors/Index";
import FeatureFlagRegressionDetector, {
  FEATURE_FLAG_REGRESSION_MAX_CANDIDATES_PER_SCAN,
  FEATURE_FLAG_REGRESSION_WINDOW_MINUTES,
} from "../../../../../Server/Utils/AI/SRE/Insights/Detectors/FeatureFlagRegressionDetector";
import {
  InsightCandidate,
  InsightDetector,
} from "../../../../../Server/Utils/AI/SRE/Insights/Types";
import {
  FeatureFlagCohortAnalysisRequest,
  FeatureFlagCohortAnalysisResult,
} from "../../../../../Server/Utils/Telemetry/FeatureFlagCohortAnalyzer";

const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const SERVICE_ID: ObjectID = new ObjectID(
  "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa",
);
const NOW: Date = new Date("2026-12-07T16:00:00.000Z");

function makeRegressedComparison(options: {
  flagKey?: string | undefined;
  serviceId?: string | undefined;
  serviceName?: string | undefined;
  providerName?: string | undefined;
  suspectVariant?: string | undefined;
  baselineErrorCount?: number | undefined;
  suspectErrorCount?: number | undefined;
  baselineP99Ms?: number | undefined;
  suspectP99Ms?: number | undefined;
  suspectExceptionCount?: number | undefined;
  sampleTraceId?: string | undefined;
  sensitivityMultiplier?: number | undefined;
}): FeatureFlagCohortComparison {
  return compareFeatureFlagVariants({
    flagKey: options.flagKey || "checkout-v2",
    serviceId: options.serviceId || SERVICE_ID.toString(),
    serviceName: options.serviceName || "checkout-api",
    providerName: options.providerName ?? "launchdarkly",
    sensitivityMultiplier: options.sensitivityMultiplier,
    variants: [
      {
        variant: "false",
        spanCount: 500,
        errorSpanCount: options.baselineErrorCount ?? 2,
        p99LatencyMs: options.baselineP99Ms ?? 150,
        exceptionCount: 0,
      },
      {
        variant: options.suspectVariant || "true",
        spanCount: 500,
        errorSpanCount: options.suspectErrorCount ?? 60, // 12%
        p99LatencyMs: options.suspectP99Ms ?? 900, // 6x
        exceptionCount: options.suspectExceptionCount ?? 30,
        sampleTraceId:
          options.sampleTraceId ?? "4bf92f3577b34da6a3ce929d0e0e4736",
      },
    ],
  });
}

describe("FeatureFlagRegressionDetector", () => {
  test("is registered in InsightDetectors.getAllDetectors()", () => {
    const detectors: Array<InsightDetector> =
      InsightDetectors.getAllDetectors();
    const matched: InsightDetector | undefined = detectors.find(
      (d: InsightDetector): boolean => {
        return d.insightType === AIInsightType.FeatureFlagRegression;
      },
    );

    expect(matched).toBeInstanceOf(FeatureFlagRegressionDetector);
  });

  test("emits a FeatureFlagRegression insight with full evidence, deterministic fingerprint, and High severity for multi-signal regression", async () => {
    const capturedRequests: Array<FeatureFlagCohortAnalysisRequest> = [];
    const comparison: FeatureFlagCohortComparison = makeRegressedComparison({});

    const detector: FeatureFlagRegressionDetector =
      new FeatureFlagRegressionDetector({
        analyzeFn: async (
          request: FeatureFlagCohortAnalysisRequest,
        ): Promise<FeatureFlagCohortAnalysisResult> => {
          capturedRequests.push(request);
          return {
            comparisons: [comparison],
            spansScanned: 1000,
            exceptionsScanned: 30,
            rumSessionsScanned: 0,
            truncatedFlags: false,
          };
        },
      });

    const candidates: Array<InsightCandidate> = await detector.detect({
      projectId: PROJECT_ID,
      now: NOW,
    });

    expect(capturedRequests).toHaveLength(1);
    expect(capturedRequests[0]!.projectId.toString()).toBe(
      PROJECT_ID.toString(),
    );
    expect(
      (capturedRequests[0]!.endTime.getTime() -
        capturedRequests[0]!.startTime.getTime()) /
        60_000,
    ).toBe(FEATURE_FLAG_REGRESSION_WINDOW_MINUTES);

    expect(candidates).toHaveLength(1);
    const candidate: InsightCandidate = candidates[0]!;
    expect(candidate.insightType).toBe(AIInsightType.FeatureFlagRegression);
    expect(candidate.fingerprint).toBe(
      FeatureFlagRegressionDetector.buildFingerprint(
        SERVICE_ID.toString(),
        "checkout-v2",
        "true",
      ),
    );
    expect(candidate.severity).toBe(AIInsightSeverity.High);
    expect(candidate.telemetryServiceId?.toString()).toBe(
      SERVICE_ID.toString(),
    );
    expect(candidate.traceId).toBe("4bf92f3577b34da6a3ce929d0e0e4736");
    expect(candidate.title).toContain("checkout-v2");
    expect(candidate.title).toContain("checkout-api");
    expect(candidate.detailMarkdown).toContain("| Metric | Baseline");
    expect(candidate.detailMarkdown).toContain("launchdarkly");
    expect(candidate.detailMarkdown).toContain("rolling back feature flag");

    expect(candidate.evidence.featureFlagRegression).toMatchObject({
      serviceId: SERVICE_ID.toString(),
      flagKey: "checkout-v2",
      providerName: "launchdarkly",
      suspectVariant: "true",
      baselineVariant: "false",
      variantCount: 2,
      sampleTraceId: "4bf92f3577b34da6a3ce929d0e0e4736",
    });
    expect(candidate.evidence.featureFlagRegression?.signals).toEqual([
      "error_rate",
      "p99_latency",
      "exception_rate",
    ]);
  });

  test("grades a single moderate signal as Medium severity", async () => {
    // Only error rate rose moderately: 1% -> 4% (< 10% High floor), p99 flat, exceptions 0.
    const moderate: FeatureFlagCohortComparison = makeRegressedComparison({
      baselineErrorCount: 5, // 1%
      suspectErrorCount: 20, // 4%
      baselineP99Ms: 150,
      suspectP99Ms: 160,
      suspectExceptionCount: 0,
    });

    const detector: FeatureFlagRegressionDetector =
      new FeatureFlagRegressionDetector({
        analyzeFn: async (): Promise<FeatureFlagCohortAnalysisResult> => {
          return {
            comparisons: [moderate],
            spansScanned: 1000,
            exceptionsScanned: 0,
            rumSessionsScanned: 0,
            truncatedFlags: false,
          };
        },
      });

    const candidates: Array<InsightCandidate> = await detector.detect({
      projectId: PROJECT_ID,
      now: NOW,
    });

    expect(candidates).toHaveLength(1);
    expect(candidates[0]!.severity).toBe(AIInsightSeverity.Medium);
  });

  test("forwards sensitivityMultiplier and suppresses marginal regressions when raised", async () => {
    const analyzeSpy: Mock<
      (
        request: FeatureFlagCohortAnalysisRequest,
      ) => Promise<FeatureFlagCohortAnalysisResult>
    > = jest.fn(
      async (
        request: FeatureFlagCohortAnalysisRequest,
      ): Promise<FeatureFlagCohortAnalysisResult> => {
        const cmp: FeatureFlagCohortComparison = makeRegressedComparison({
          baselineErrorCount: 10, // 2%
          suspectErrorCount: 25, // 5% (2.5x)
          baselineP99Ms: 150,
          suspectP99Ms: 160,
          suspectExceptionCount: 0,
          sensitivityMultiplier: request.sensitivityMultiplier,
        });
        return {
          comparisons: [cmp],
          spansScanned: 1000,
          exceptionsScanned: 0,
          rumSessionsScanned: 0,
          truncatedFlags: false,
        };
      },
    );

    const detector: FeatureFlagRegressionDetector =
      new FeatureFlagRegressionDetector({ analyzeFn: analyzeSpy });

    const baselineCandidates: Array<InsightCandidate> = await detector.detect({
      projectId: PROJECT_ID,
      now: NOW,
      sensitivityMultiplier: 1.0,
    });
    expect(baselineCandidates).toHaveLength(1);

    const dampenedCandidates: Array<InsightCandidate> = await detector.detect({
      projectId: PROJECT_ID,
      now: NOW,
      sensitivityMultiplier: 2.0,
    });
    expect(dampenedCandidates).toEqual([]);
    expect(analyzeSpy).toHaveBeenLastCalledWith(
      expect.objectContaining({ sensitivityMultiplier: 2.0 }),
    );
  });

  test("honors suppressedFingerprints and deduplicates by (serviceId, flagKey, suspectVariant)", async () => {
    const cmpA: FeatureFlagCohortComparison = makeRegressedComparison({
      flagKey: "flag-alpha",
      suspectVariant: "on",
    });
    const cmpB: FeatureFlagCohortComparison = makeRegressedComparison({
      flagKey: "flag-beta",
      suspectVariant: "on",
    });

    const suppressedFp: string = FeatureFlagRegressionDetector.buildFingerprint(
      SERVICE_ID.toString(),
      "flag-alpha",
      "on",
    );

    const detector: FeatureFlagRegressionDetector =
      new FeatureFlagRegressionDetector({
        analyzeFn: async (): Promise<FeatureFlagCohortAnalysisResult> => {
          // Include duplicate of cmpB to verify fingerprint deduplication.
          return {
            comparisons: [cmpA, cmpB, cmpB],
            spansScanned: 2000,
            exceptionsScanned: 60,
            rumSessionsScanned: 0,
            truncatedFlags: false,
          };
        },
      });

    const candidates: Array<InsightCandidate> = await detector.detect({
      projectId: PROJECT_ID,
      now: NOW,
      suppressedFingerprints: [suppressedFp],
    });

    expect(candidates).toHaveLength(1);
    expect(candidates[0]!.evidence.featureFlagRegression?.flagKey).toBe(
      "flag-beta",
    );
  });

  test("caps candidates per scan at FEATURE_FLAG_REGRESSION_MAX_CANDIDATES_PER_SCAN and sanitizes untrusted text", async () => {
    const comparisons: Array<FeatureFlagCohortComparison> = [];
    for (
      let i: number = 0;
      i < FEATURE_FLAG_REGRESSION_MAX_CANDIDATES_PER_SCAN + 5;
      i++
    ) {
      comparisons.push(
        makeRegressedComparison({
          flagKey: `flag-\`${i}\`\n[injected](http://bad)`,
          suspectVariant: `var|${i}`,
          suspectErrorCount: 25 + i * 5,
        }),
      );
    }

    const detector: FeatureFlagRegressionDetector =
      new FeatureFlagRegressionDetector({
        analyzeFn: async (): Promise<FeatureFlagCohortAnalysisResult> => {
          return {
            comparisons,
            spansScanned: 10000,
            exceptionsScanned: 500,
            rumSessionsScanned: 0,
            truncatedFlags: false,
          };
        },
      });

    const candidates: Array<InsightCandidate> = await detector.detect({
      projectId: PROJECT_ID,
      now: NOW,
    });

    expect(candidates).toHaveLength(
      FEATURE_FLAG_REGRESSION_MAX_CANDIDATES_PER_SCAN,
    );
    for (const candidate of candidates) {
      expect(candidate.title).not.toContain("\n");
      expect(candidate.detailMarkdown).not.toContain("``");
    }
  });

  test("fails safe and returns [] when the cohort analyzer throws", async () => {
    const detector: FeatureFlagRegressionDetector =
      new FeatureFlagRegressionDetector({
        analyzeFn: async (): Promise<FeatureFlagCohortAnalysisResult> => {
          throw new Error("ClickHouse cluster unavailable");
        },
      });

    await expect(
      detector.detect({
        projectId: PROJECT_ID,
        now: NOW,
      }),
    ).resolves.toEqual([]);
  });
});
