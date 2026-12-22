import { describe, expect, test } from "@jest/globals";
import AIInsightSeverity from "../../../Types/AI/AIInsightSeverity";
import AIInsightType from "../../../Types/AI/AIInsightType";
import { AIInsightCorrelationEvidence } from "../../../Types/AI/AIInsightEvidence";
import InsightCorrelator, {
  CorrelatableInsightInput,
  DEFAULT_CORRELATION_WINDOW_MINUTES,
  InsightCorrelationResult,
  InsightEpisode,
  InsightEpisodeMember,
  MAX_CORRELATED_SERVICES,
  MAX_CORRELATED_SUMMARIES,
  MAX_CORRELATED_TITLE_LENGTH,
  MAX_UNIFIED_SUMMARY_LENGTH,
} from "../../../Utils/AI/InsightCorrelator";

const CHECKOUT_SVC_ID: string = "11111111-1111-4111-8111-000000000001";
const AUTH_SVC_ID: string = "11111111-1111-4111-8111-000000000002";
const API_SVC_ID: string = "11111111-1111-4111-8111-000000000003";
const FRONTEND_SVC_ID: string = "11111111-1111-4111-8111-000000000004";
const SEARCH_SVC_ID: string = "11111111-1111-4111-8111-000000000005";

const BASE_TIME: Date = new Date("2026-12-07T10:00:00.000Z");

function minutesAfterBase(minutes: number, extraMs: number = 0): Date {
  return new Date(BASE_TIME.getTime() + minutes * 60 * 1000 + extraMs);
}

function makeItem(
  overrides: Partial<CorrelatableInsightInput> = {},
): CorrelatableInsightInput {
  return {
    fingerprint: "new-exception:default",
    insightType: AIInsightType.NewException,
    title: "New exception: TypeError in checkout",
    severity: AIInsightSeverity.Medium,
    telemetryServiceId: CHECKOUT_SVC_ID,
    serviceName: "checkout",
    detectedAt: BASE_TIME,
    ...overrides,
  };
}

function makeSevenDetectorOutage(data?: {
  includeDeployRegression?: boolean | undefined;
}): Array<CorrelatableInsightInput> {
  const items: Array<CorrelatableInsightInput> = [
    makeItem({
      fingerprint: "log-error-pattern:checkout:timeout",
      insightType: AIInsightType.LogErrorPattern,
      title: "Repeated error log: payment gateway timeout",
      severity: AIInsightSeverity.Medium,
      detectedAt: minutesAfterBase(8),
    }),
    makeItem({
      fingerprint: "error-log-spike:checkout",
      insightType: AIInsightType.ErrorLogSpike,
      title: "Error log spike in checkout (14x baseline)",
      severity: AIInsightSeverity.High,
      detectedAt: minutesAfterBase(6),
    }),
    makeItem({
      fingerprint: "latency:checkout:POST /checkout",
      insightType: AIInsightType.TraceLatencyRegression,
      title: "p99 latency regressed 5.4x on POST /checkout",
      severity: AIInsightSeverity.High,
      detectedAt: minutesAfterBase(5),
    }),
    makeItem({
      fingerprint: "trace-failing:checkout:POST /checkout",
      insightType: AIInsightType.TraceFailingOperation,
      title: "Failing operation POST /checkout (22% error rate)",
      severity: AIInsightSeverity.High,
      detectedAt: minutesAfterBase(4),
    }),
    makeItem({
      fingerprint: "exception-spike:checkout:db-pool",
      insightType: AIInsightType.ExceptionSpike,
      title: "Exception spike: PoolExhaustedError in checkout",
      severity: AIInsightSeverity.High,
      impactPriorityScore: 78,
      detectedAt: minutesAfterBase(3),
    }),
    makeItem({
      fingerprint: "new-exception:checkout:null-cart",
      insightType: AIInsightType.NewException,
      title: "New exception: TypeError reading cartId in checkout",
      severity: AIInsightSeverity.High,
      impactPriorityScore: 86,
      detectedAt: minutesAfterBase(2),
    }),
  ];

  if (data?.includeDeployRegression !== false) {
    items.push(
      makeItem({
        fingerprint: "deploy-regression:checkout:chg-2026-12-07",
        insightType: AIInsightType.DeployRegression,
        title: "Deploy 2.3.1 regressed checkout",
        severity: AIInsightSeverity.High,
        impactPriorityScore: 70,
        commitSha: "a1b2c3d",
        releaseVersion: "2.3.1",
        detectedAt: minutesAfterBase(1),
        evidence: {
          deployRegression: {
            changeId: "chg-2026-12-07",
            changeTime: BASE_TIME.toISOString(),
            changeTitle: "Deploy 2.3.1",
            changeType: "deployment",
            version: "2.3.1",
            commitSha: "a1b2c3d",
            reasons: ["error rate rose from 0.1% to 18%"],
            before: {
              durationMinutes: 30,
              spanCount: 10000,
              errorSpanCount: 10,
              p99Ms: 250,
              exceptionCount: 2,
            },
            after: {
              durationMinutes: 30,
              spanCount: 9800,
              errorSpanCount: 1764,
              p99Ms: 1850,
              exceptionCount: 240,
            },
            newExceptionTypes: [
              { exceptionType: "TypeError", occurrenceCount: 180 },
            ],
          },
        },
      }),
    );
  }

  return items;
}

describe("InsightCorrelator — same-service & deploy/time-window clustering", () => {
  test("empty input returns empty correlation result", () => {
    const result: InsightCorrelationResult = InsightCorrelator.correlate([]);

    expect(result.episodes).toEqual([]);
    expect(result.correlatedEpisodes).toEqual([]);
    expect(result.memberByFingerprint.size).toBe(0);
    expect(result.correlationByFingerprint.size).toBe(0);
  });

  test("7 co-occurring multi-detector findings on the same service collapse into 1 episode with DeployRegression as primary", () => {
    const items: Array<CorrelatableInsightInput> = makeSevenDetectorOutage({
      includeDeployRegression: true,
    });

    const result: InsightCorrelationResult = InsightCorrelator.correlate(
      items,
      { now: minutesAfterBase(10) },
    );

    expect(result.episodes).toHaveLength(1);
    expect(result.correlatedEpisodes).toHaveLength(1);

    const episode: InsightEpisode = result.episodes[0]!;
    expect(episode.isCorrelated).toBe(true);
    expect(episode.correlatedCount).toBe(7);
    expect(episode.primary.insightType).toBe(AIInsightType.DeployRegression);
    expect(episode.primary.fingerprint).toBe(
      "deploy-regression:checkout:chg-2026-12-07",
    );
    expect(episode.primary.isPrimary).toBe(true);
    expect(episode.primary.suppressDuplicateFixDispatch).toBe(false);
    expect(episode.siblings).toHaveLength(6);
    expect(episode.commitSha).toBe("a1b2c3d");
    expect(episode.releaseVersion).toBe("2.3.1");
    expect(episode.correlatedServices).toEqual(["checkout"]);
    expect(episode.correlatedTypes).toEqual([
      AIInsightType.DeployRegression,
      AIInsightType.NewException,
      AIInsightType.ExceptionSpike,
      AIInsightType.TraceFailingOperation,
      AIInsightType.TraceLatencyRegression,
      AIInsightType.ErrorLogSpike,
      AIInsightType.LogErrorPattern,
    ]);

    // Every secondary sibling is linked to the primary and suppresses duplicate fix dispatch.
    for (const sibling of episode.siblings) {
      expect(sibling.isPrimary).toBe(false);
      expect(sibling.suppressDuplicateFixDispatch).toBe(true);
      expect(sibling.correlation.episodeKey).toBe(episode.episodeKey);
      expect(sibling.correlation.primaryFingerprint).toBe(
        episode.primary.fingerprint,
      );
      expect(sibling.correlation.correlatedCount).toBe(7);
      expect(sibling.correlation.suppressDuplicateFixDispatch).toBe(true);
      expect(result.correlationByFingerprint.get(sibling.fingerprint)).toEqual(
        sibling.correlation,
      );
    }

    // Primary also carries correlation evidence with suppressDuplicateFixDispatch: false.
    const primaryCorr: AIInsightCorrelationEvidence | undefined =
      result.correlationByFingerprint.get(episode.primary.fingerprint);
    expect(primaryCorr).toBeDefined();
    expect(primaryCorr?.isPrimary).toBe(true);
    expect(primaryCorr?.suppressDuplicateFixDispatch).toBe(false);
    expect(primaryCorr?.primaryFingerprint).toBe(episode.primary.fingerprint);
    expect(primaryCorr?.correlatedCount).toBe(7);
    expect(primaryCorr?.correlatedAt).toBe(minutesAfterBase(10).toISOString());
  });

  test("6 co-occurring multi-detector findings without DeployRegression collapse into 1 episode with NewException as primary", () => {
    const items: Array<CorrelatableInsightInput> = makeSevenDetectorOutage({
      includeDeployRegression: false,
    });

    const result: InsightCorrelationResult = InsightCorrelator.correlate(items);

    expect(result.episodes).toHaveLength(1);
    expect(result.correlatedEpisodes).toHaveLength(1);

    const episode: InsightEpisode = result.episodes[0]!;
    expect(episode.correlatedCount).toBe(6);
    expect(episode.primary.insightType).toBe(AIInsightType.NewException);
    expect(episode.primary.fingerprint).toBe(
      "new-exception:checkout:null-cart",
    );
    expect(episode.primary.suppressDuplicateFixDispatch).toBe(false);
    expect(episode.siblings).toHaveLength(5);
    expect(
      episode.siblings.every((s: InsightEpisodeMember): boolean => {
        return !s.isPrimary && s.suppressDuplicateFixDispatch;
      }),
    ).toBe(true);
  });

  test("time window boundary is inclusive at 30 minutes and rejects 30m + 1ms", () => {
    const first: CorrelatableInsightInput = makeItem({
      fingerprint: "new-exception:a",
      detectedAt: BASE_TIME,
    });
    const atBoundary: CorrelatableInsightInput = makeItem({
      fingerprint: "error-log-spike:b",
      insightType: AIInsightType.ErrorLogSpike,
      detectedAt: minutesAfterBase(DEFAULT_CORRELATION_WINDOW_MINUTES, 0),
    });
    const pastBoundary: CorrelatableInsightInput = makeItem({
      fingerprint: "log-error-pattern:c",
      insightType: AIInsightType.LogErrorPattern,
      detectedAt: minutesAfterBase(DEFAULT_CORRELATION_WINDOW_MINUTES, 1),
    });

    const result: InsightCorrelationResult = InsightCorrelator.correlate([
      first,
      atBoundary,
      pastBoundary,
    ]);

    expect(result.episodes).toHaveLength(2);
    expect(result.correlatedEpisodes).toHaveLength(1);
    expect(
      result.correlatedEpisodes[0]?.members.map(
        (m: InsightEpisodeMember): string => {
          return m.fingerprint;
        },
      ),
    ).toEqual(["new-exception:a", "error-log-spike:b"]);
    expect(result.correlationByFingerprint.has("log-error-pattern:c")).toBe(
      false,
    );
  });

  test("configurable windowMinutes overrides default 30-minute window", () => {
    const a: CorrelatableInsightInput = makeItem({
      fingerprint: "new-exception:a",
      detectedAt: BASE_TIME,
    });
    const b: CorrelatableInsightInput = makeItem({
      fingerprint: "error-log-spike:b",
      insightType: AIInsightType.ErrorLogSpike,
      detectedAt: minutesAfterBase(15),
    });

    const tight: InsightCorrelationResult = InsightCorrelator.correlate(
      [a, b],
      { windowMinutes: 10 },
    );
    expect(tight.episodes).toHaveLength(2);
    expect(tight.correlatedEpisodes).toHaveLength(0);

    const wide: InsightCorrelationResult = InsightCorrelator.correlate([a, b], {
      windowMinutes: 20,
    });
    expect(wide.episodes).toHaveLength(1);
    expect(wide.correlatedEpisodes).toHaveLength(1);
  });

  test("shared commitSha (including short vs full SHA) or releaseVersion correlates findings outside the 30-min time window", () => {
    const deploy: CorrelatableInsightInput = makeItem({
      fingerprint: "deploy-regression:checkout:1",
      insightType: AIInsightType.DeployRegression,
      commitSha: "9f8e7d6",
      releaseVersion: "3.4.0",
      detectedAt: BASE_TIME,
    });
    const laterByFullSha: CorrelatableInsightInput = makeItem({
      fingerprint: "new-exception:checkout:late-sha",
      insightType: AIInsightType.NewException,
      commitSha: "9f8e7d6c5b4a32109876543210fedcba98765432",
      detectedAt: minutesAfterBase(75),
    });
    const laterByVersion: CorrelatableInsightInput = makeItem({
      fingerprint: "latency:checkout:late-version",
      insightType: AIInsightType.TraceLatencyRegression,
      releaseVersion: "3.4.0",
      detectedAt: minutesAfterBase(90),
    });

    const result: InsightCorrelationResult = InsightCorrelator.correlate([
      deploy,
      laterByFullSha,
      laterByVersion,
    ]);

    expect(result.episodes).toHaveLength(1);
    expect(result.episodes[0]?.correlatedCount).toBe(3);
    expect(result.episodes[0]?.primary.fingerprint).toBe(
      "deploy-regression:checkout:1",
    );
  });

  test("DeployRegression with changeTime 30 min prior spans deploy-to-detection window without pulling stale or much-later faults", () => {
    const deployDetectedAt35m: CorrelatableInsightInput = makeItem({
      fingerprint: "deploy-regression:checkout:chg-1",
      insightType: AIInsightType.DeployRegression,
      detectedAt: minutesAfterBase(35),
      evidence: {
        deployRegression: {
          changeId: "chg-1",
          changeTime: BASE_TIME.toISOString(),
          changeTitle: "Deploy 2.3.1",
          changeType: "deployment",
          reasons: ["new exceptions"],
          before: {
            durationMinutes: 30,
            spanCount: 1000,
            errorSpanCount: 1,
            p99Ms: 100,
            exceptionCount: 0,
          },
          after: {
            durationMinutes: 30,
            spanCount: 1000,
            errorSpanCount: 90,
            p99Ms: 900,
            exceptionCount: 40,
          },
          newExceptionTypes: [],
        },
      },
    });
    const rightAfterDeploy: CorrelatableInsightInput = makeItem({
      fingerprint: "new-exception:at-5m",
      detectedAt: minutesAfterBase(5),
    });
    const sameTickLatency: CorrelatableInsightInput = makeItem({
      fingerprint: "latency:at-35m",
      insightType: AIInsightType.TraceLatencyRegression,
      detectedAt: minutesAfterBase(35),
    });
    const staleBeforeDeploy: CorrelatableInsightInput = makeItem({
      fingerprint: "new-exception:stale-minus-45m",
      detectedAt: minutesAfterBase(-45),
    });
    const unrelatedMuchLater: CorrelatableInsightInput = makeItem({
      fingerprint: "error-log-spike:at-80m",
      insightType: AIInsightType.ErrorLogSpike,
      detectedAt: minutesAfterBase(80),
    });

    const result: InsightCorrelationResult = InsightCorrelator.correlate([
      deployDetectedAt35m,
      rightAfterDeploy,
      sameTickLatency,
      staleBeforeDeploy,
      unrelatedMuchLater,
    ]);

    expect(result.correlatedEpisodes).toHaveLength(1);
    expect(
      result.correlatedEpisodes[0]?.members.map(
        (m: InsightEpisodeMember): string => {
          return m.fingerprint;
        },
      ),
    ).toEqual([
      "deploy-regression:checkout:chg-1",
      "new-exception:at-5m",
      "latency:at-35m",
    ]);
    expect(
      result.correlationByFingerprint.has("new-exception:stale-minus-45m"),
    ).toBe(false);
    expect(result.correlationByFingerprint.has("error-log-spike:at-80m")).toBe(
      false,
    );
  });

  test("resolves unambiguous serviceName to serviceId when one finding omits telemetryServiceId (e.g. ErrorLogSpike topServices)", () => {
    const excWithId: CorrelatableInsightInput = makeItem({
      fingerprint: "new-exception:checkout:1",
      telemetryServiceId: CHECKOUT_SVC_ID,
      serviceName: "checkout",
    });
    const logSpikeNameOnly: CorrelatableInsightInput = {
      fingerprint: "error-log-spike:project-checkout",
      insightType: AIInsightType.ErrorLogSpike,
      title: "Error log spike led by checkout",
      severity: AIInsightSeverity.High,
      detectedAt: minutesAfterBase(3),
      evidence: {
        logSpike: {
          recentErrorCount: 800,
          baselineHourlyAverage: 20,
          spikeMultiplier: 40,
          windowMinutes: 60,
          topServices: [{ serviceName: "Checkout", count: 750 }],
        },
      },
    };

    const result: InsightCorrelationResult = InsightCorrelator.correlate([
      excWithId,
      logSpikeNameOnly,
    ]);

    expect(result.episodes).toHaveLength(1);
    expect(result.episodes[0]?.correlatedCount).toBe(2);
    expect(result.episodes[0]?.primary.fingerprint).toBe(
      "new-exception:checkout:1",
    );
  });
});

describe("InsightCorrelator — 1-hop connected service topology clustering", () => {
  test("clusters downstream auth DeployRegression with upstream api ErrorLogSpike and TraceFailingOperation over a 1-hop edge", () => {
    const authDeploy: CorrelatableInsightInput = makeItem({
      fingerprint: "deploy-regression:auth:v4",
      insightType: AIInsightType.DeployRegression,
      title: "Deploy 4.1.0 regressed auth-service",
      severity: AIInsightSeverity.High,
      telemetryServiceId: AUTH_SVC_ID,
      serviceName: "auth-service",
      detectedAt: BASE_TIME,
    });
    const apiFailingTrace: CorrelatableInsightInput = makeItem({
      fingerprint: "trace-failing:api:GET /session",
      insightType: AIInsightType.TraceFailingOperation,
      title: "Failing operation GET /session in api-gateway",
      severity: AIInsightSeverity.High,
      telemetryServiceId: API_SVC_ID,
      serviceName: "api-gateway",
      detectedAt: minutesAfterBase(4),
    });
    const apiLogSpike: CorrelatableInsightInput = makeItem({
      fingerprint: "error-log-spike:api",
      insightType: AIInsightType.ErrorLogSpike,
      title: "Error log spike in api-gateway (12x)",
      severity: AIInsightSeverity.High,
      telemetryServiceId: API_SVC_ID,
      serviceName: "api-gateway",
      detectedAt: minutesAfterBase(5),
    });

    // Asymmetric single-direction adjacency (api calls auth) is automatically treated symmetrically.
    const connectedServices: Map<string, Set<string>> = new Map<
      string,
      Set<string>
    >([[API_SVC_ID.toUpperCase(), new Set<string>([AUTH_SVC_ID])]]);

    const result: InsightCorrelationResult = InsightCorrelator.correlate(
      [apiLogSpike, apiFailingTrace, authDeploy],
      { connectedServices },
    );

    expect(result.episodes).toHaveLength(1);
    expect(result.correlatedEpisodes).toHaveLength(1);

    const episode: InsightEpisode = result.episodes[0]!;
    expect(episode.primary.fingerprint).toBe("deploy-regression:auth:v4");
    expect(episode.correlatedCount).toBe(3);
    expect(episode.correlatedServices).toEqual(["auth-service", "api-gateway"]);
    expect(episode.unifiedSummary).toContain("auth-service, api-gateway");
    expect(episode.unifiedSummary).toContain("on api-gateway");
    expect(
      result.memberByFingerprint.get("trace-failing:api:GET /session")
        ?.suppressDuplicateFixDispatch,
    ).toBe(true);
    expect(
      result.memberByFingerprint.get("error-log-spike:api")
        ?.suppressDuplicateFixDispatch,
    ).toBe(true);
  });

  test("strictly enforces 1-hop topology: 2-hop services (frontend -> api -> auth) do NOT cluster together", () => {
    const authFailure: CorrelatableInsightInput = makeItem({
      fingerprint: "new-exception:auth:token",
      insightType: AIInsightType.NewException,
      telemetryServiceId: AUTH_SVC_ID,
      serviceName: "auth-service",
    });
    const frontendError: CorrelatableInsightInput = makeItem({
      fingerprint: "error-log-spike:frontend",
      insightType: AIInsightType.ErrorLogSpike,
      telemetryServiceId: FRONTEND_SVC_ID,
      serviceName: "frontend",
      detectedAt: minutesAfterBase(2),
    });

    // frontend -> api -> auth (no direct frontend <-> auth edge).
    const connectedServices: Record<string, Array<string>> = {
      [FRONTEND_SVC_ID]: [API_SVC_ID],
      [API_SVC_ID]: [FRONTEND_SVC_ID, AUTH_SVC_ID],
      [AUTH_SVC_ID]: [API_SVC_ID],
    };

    const result: InsightCorrelationResult = InsightCorrelator.correlate(
      [authFailure, frontendError],
      { connectedServices },
    );

    expect(result.episodes).toHaveLength(2);
    expect(result.correlatedEpisodes).toHaveLength(0);
    expect(result.correlationByFingerprint.size).toBe(0);
  });

  test("prevents transitive multi-hop chaining even when the middle service also has a finding", () => {
    // auth (Tier 0 anchor) <-> api (1-hop from auth) <-> frontend (2-hop from auth).
    const authDeploy: CorrelatableInsightInput = makeItem({
      fingerprint: "deploy-regression:auth",
      insightType: AIInsightType.DeployRegression,
      telemetryServiceId: AUTH_SVC_ID,
      serviceName: "auth-service",
    });
    const apiSpike: CorrelatableInsightInput = makeItem({
      fingerprint: "error-log-spike:api",
      insightType: AIInsightType.ErrorLogSpike,
      telemetryServiceId: API_SVC_ID,
      serviceName: "api-gateway",
      detectedAt: minutesAfterBase(2),
    });
    const frontendSpike: CorrelatableInsightInput = makeItem({
      fingerprint: "error-log-spike:frontend",
      insightType: AIInsightType.ErrorLogSpike,
      telemetryServiceId: FRONTEND_SVC_ID,
      serviceName: "frontend",
      detectedAt: minutesAfterBase(3),
    });

    const connectedServices: Record<string, Array<string>> = {
      [AUTH_SVC_ID]: [API_SVC_ID],
      [API_SVC_ID]: [AUTH_SVC_ID, FRONTEND_SVC_ID],
      [FRONTEND_SVC_ID]: [API_SVC_ID],
    };

    const result: InsightCorrelationResult = InsightCorrelator.correlate(
      [authDeploy, apiSpike, frontendSpike],
      { connectedServices },
    );

    expect(result.episodes).toHaveLength(2);
    expect(result.correlatedEpisodes).toHaveLength(1);
    expect(
      result.correlatedEpisodes[0]?.members.map(
        (m: InsightEpisodeMember): string => {
          return m.fingerprint;
        },
      ),
    ).toEqual(["deploy-regression:auth", "error-log-spike:api"]);
    expect(
      result.memberByFingerprint.get("error-log-spike:frontend")?.isPrimary,
    ).toBe(true);
    expect(
      result.correlationByFingerprint.has("error-log-spike:frontend"),
    ).toBe(false);
  });

  test("prefers same-service episode over 1-hop neighbour episode when both connected services have distinct deploys", () => {
    const authDeploy: CorrelatableInsightInput = makeItem({
      fingerprint: "deploy-regression:auth:v1",
      insightType: AIInsightType.DeployRegression,
      telemetryServiceId: AUTH_SVC_ID,
      serviceName: "auth-service",
      releaseVersion: "auth-1.0",
      impactPriorityScore: 95,
    });
    const apiDeploy: CorrelatableInsightInput = makeItem({
      fingerprint: "deploy-regression:api:v2",
      insightType: AIInsightType.DeployRegression,
      telemetryServiceId: API_SVC_ID,
      serviceName: "api-gateway",
      releaseVersion: "api-2.0",
      impactPriorityScore: 80,
    });
    const apiException: CorrelatableInsightInput = makeItem({
      fingerprint: "new-exception:api:handler",
      insightType: AIInsightType.NewException,
      telemetryServiceId: API_SVC_ID,
      serviceName: "api-gateway",
      detectedAt: minutesAfterBase(2),
    });

    const connectedServices: Record<string, Array<string>> = {
      [AUTH_SVC_ID]: [API_SVC_ID],
      [API_SVC_ID]: [AUTH_SVC_ID],
    };

    const result: InsightCorrelationResult = InsightCorrelator.correlate(
      [authDeploy, apiDeploy, apiException],
      { connectedServices },
    );

    expect(result.episodes).toHaveLength(2);
    const apiMember: InsightEpisodeMember | undefined =
      result.memberByFingerprint.get("new-exception:api:handler");
    expect(apiMember?.correlation.primaryFingerprint).toBe(
      "deploy-regression:api:v2",
    );
  });
});

describe("InsightCorrelator — preservation of distinct unrelated faults", () => {
  test("unconnected services failing simultaneously remain separate standalone episodes", () => {
    const checkoutExc: CorrelatableInsightInput = makeItem({
      fingerprint: "new-exception:checkout:1",
      telemetryServiceId: CHECKOUT_SVC_ID,
      serviceName: "checkout",
    });
    const searchExc: CorrelatableInsightInput = makeItem({
      fingerprint: "new-exception:search:1",
      telemetryServiceId: SEARCH_SVC_ID,
      serviceName: "search",
    });

    const result: InsightCorrelationResult = InsightCorrelator.correlate([
      checkoutExc,
      searchExc,
    ]);

    expect(result.episodes).toHaveLength(2);
    expect(result.correlatedEpisodes).toHaveLength(0);
    expect(result.correlationByFingerprint.size).toBe(0);
    expect(result.episodes[0]?.primary.isPrimary).toBe(true);
    expect(result.episodes[0]?.primary.suppressDuplicateFixDispatch).toBe(
      false,
    );
    expect(result.episodes[1]?.primary.isPrimary).toBe(true);
    expect(result.episodes[1]?.primary.suppressDuplicateFixDispatch).toBe(
      false,
    );
    expect(result.episodes[0]?.episodeKey).not.toBe(
      result.episodes[1]?.episodeKey,
    );
  });

  test("distinct releases on the same service within 30 minutes stay separate episodes, and untagged findings attach to the nearest release", () => {
    const deployV1: CorrelatableInsightInput = makeItem({
      fingerprint: "deploy-regression:checkout:v1",
      insightType: AIInsightType.DeployRegression,
      releaseVersion: "1.0.0",
      commitSha: "1111111",
      detectedAt: BASE_TIME,
    });
    const deployV2: CorrelatableInsightInput = makeItem({
      fingerprint: "deploy-regression:checkout:v2",
      insightType: AIInsightType.DeployRegression,
      releaseVersion: "2.0.0",
      commitSha: "2222222",
      detectedAt: minutesAfterBase(20),
    });
    const excNearV1: CorrelatableInsightInput = makeItem({
      fingerprint: "new-exception:near-v1",
      detectedAt: minutesAfterBase(3),
    });
    const excNearV2: CorrelatableInsightInput = makeItem({
      fingerprint: "new-exception:near-v2",
      detectedAt: minutesAfterBase(22),
    });

    const result: InsightCorrelationResult = InsightCorrelator.correlate([
      deployV1,
      deployV2,
      excNearV1,
      excNearV2,
    ]);

    expect(result.episodes).toHaveLength(2);
    expect(result.correlatedEpisodes).toHaveLength(2);
    expect(
      result.memberByFingerprint.get("new-exception:near-v1")?.correlation
        .primaryFingerprint,
    ).toBe("deploy-regression:checkout:v1");
    expect(
      result.memberByFingerprint.get("new-exception:near-v2")?.correlation
        .primaryFingerprint,
    ).toBe("deploy-regression:checkout:v2");
  });

  test("unconnected services sharing a generic releaseVersion do NOT merge", () => {
    const svcA: CorrelatableInsightInput = makeItem({
      fingerprint: "deploy-regression:checkout:v1",
      insightType: AIInsightType.DeployRegression,
      telemetryServiceId: CHECKOUT_SVC_ID,
      serviceName: "checkout",
      releaseVersion: "1.0.0",
    });
    const svcB: CorrelatableInsightInput = makeItem({
      fingerprint: "deploy-regression:search:v1",
      insightType: AIInsightType.DeployRegression,
      telemetryServiceId: SEARCH_SVC_ID,
      serviceName: "search",
      releaseVersion: "1.0.0",
    });

    const result: InsightCorrelationResult = InsightCorrelator.correlate([
      svcA,
      svcB,
    ]);

    expect(result.episodes).toHaveLength(2);
    expect(result.correlatedEpisodes).toHaveLength(0);
  });

  test("findings with no service identity at all never cluster together", () => {
    const a: CorrelatableInsightInput = {
      fingerprint: "data-drift:orders-table",
      insightType: AIInsightType.DataDrift,
      title: "Row count dropped on public.orders",
      severity: AIInsightSeverity.Medium,
      detectedAt: BASE_TIME,
    };
    const b: CorrelatableInsightInput = {
      fingerprint: "error-log-spike:project",
      insightType: AIInsightType.ErrorLogSpike,
      title: "Project-wide error log spike",
      severity: AIInsightSeverity.High,
      detectedAt: BASE_TIME,
    };

    const result: InsightCorrelationResult = InsightCorrelator.correlate([
      a,
      b,
    ]);

    expect(result.episodes).toHaveLength(2);
    expect(result.correlatedEpisodes).toHaveLength(0);
  });

  test("findings without timestamps fail closed when no reference clock or shared release is supplied", () => {
    const a: CorrelatableInsightInput = makeItem({
      fingerprint: "new-exception:no-ts-a",
      detectedAt: undefined,
    });
    const b: CorrelatableInsightInput = makeItem({
      fingerprint: "error-log-spike:no-ts-b",
      insightType: AIInsightType.ErrorLogSpike,
      detectedAt: undefined,
    });

    const withoutNow: InsightCorrelationResult = InsightCorrelator.correlate([
      a,
      b,
    ]);
    expect(withoutNow.episodes).toHaveLength(2);
    expect(withoutNow.correlatedEpisodes).toHaveLength(0);

    const withNow: InsightCorrelationResult = InsightCorrelator.correlate(
      [a, b],
      { now: BASE_TIME },
    );
    expect(withNow.episodes).toHaveLength(1);
    expect(withNow.correlatedEpisodes).toHaveLength(1);
  });
});

describe("InsightCorrelator — deterministic primary selection, tie-breaking, stability & deduplication", () => {
  test("primary hierarchy strictly orders every tier: DeployRegression > NewException/ExceptionSpike > TraceFailingOperation > TraceLatencyRegression > ErrorLogSpike/LogErrorPattern > MetricDrift/ProfileHotspot > others", () => {
    const rankedTypes: Array<AIInsightType> = [
      AIInsightType.DeployRegression,
      AIInsightType.NewException,
      AIInsightType.TraceFailingOperation,
      AIInsightType.TraceLatencyRegression,
      AIInsightType.ErrorLogSpike,
      AIInsightType.MetricDrift,
      AIInsightType.TraceSlowOperation,
    ];

    for (let i: number = 0; i < rankedTypes.length - 1; i++) {
      const higher: AIInsightType = rankedTypes[i]!;
      const lower: AIInsightType = rankedTypes[i + 1]!;

      const result: InsightCorrelationResult = InsightCorrelator.correlate([
        makeItem({
          fingerprint: `lower:${lower}`,
          insightType: lower,
          severity: AIInsightSeverity.High,
          impactPriorityScore: 99,
        }),
        makeItem({
          fingerprint: `higher:${higher}`,
          insightType: higher,
          severity: AIInsightSeverity.Low,
          impactPriorityScore: 10,
        }),
      ]);

      expect(result.episodes).toHaveLength(1);
      expect(result.episodes[0]?.primary.insightType).toBe(higher);
    }

    // Peer tiers share equal rank so impact priority / severity / fingerprint breaks ties.
    expect(
      InsightCorrelator.getPrimaryTypeRank(AIInsightType.NewException),
    ).toBe(InsightCorrelator.getPrimaryTypeRank(AIInsightType.ExceptionSpike));
    expect(
      InsightCorrelator.getPrimaryTypeRank(AIInsightType.ErrorLogSpike),
    ).toBe(InsightCorrelator.getPrimaryTypeRank(AIInsightType.LogErrorPattern));
    expect(
      InsightCorrelator.getPrimaryTypeRank(AIInsightType.MetricDrift),
    ).toBe(InsightCorrelator.getPrimaryTypeRank(AIInsightType.ProfileHotspot));
  });

  test("within the same tier, breaks ties by highest impactPriorityScore, then severity, then deterministic ASCII fingerprint", () => {
    // 1. Impact priority score breaks tie between NewException and ExceptionSpike.
    const byScore: InsightCorrelationResult = InsightCorrelator.correlate([
      makeItem({
        fingerprint: "a-new-exception",
        insightType: AIInsightType.NewException,
        severity: AIInsightSeverity.High,
        evidence: {
          impactPriority: {
            score: 52,
            band: "Medium",
            explanation: "Medium",
            availableFactorCount: 2,
            totalFactorCount: 7,
            factors: [],
            scoredAt: BASE_TIME.toISOString(),
          },
        },
      }),
      makeItem({
        fingerprint: "z-exception-spike",
        insightType: AIInsightType.ExceptionSpike,
        severity: AIInsightSeverity.Medium,
        evidence: {
          impactPriority: {
            score: 91,
            band: "Critical",
            explanation: "Critical",
            availableFactorCount: 3,
            totalFactorCount: 7,
            factors: [],
            scoredAt: BASE_TIME.toISOString(),
          },
        },
      }),
    ]);
    expect(byScore.episodes[0]?.primary.fingerprint).toBe("z-exception-spike");

    // 2. Severity breaks tie when type tier and impactPriorityScore match.
    const bySeverity: InsightCorrelationResult = InsightCorrelator.correlate([
      makeItem({
        fingerprint: "a-medium",
        insightType: AIInsightType.NewException,
        severity: AIInsightSeverity.Medium,
        impactPriorityScore: 70,
      }),
      makeItem({
        fingerprint: "z-high",
        insightType: AIInsightType.ExceptionSpike,
        severity: AIInsightSeverity.High,
        impactPriorityScore: 70,
      }),
    ]);
    expect(bySeverity.episodes[0]?.primary.fingerprint).toBe("z-high");

    // 3. Deterministic ASCII fingerprint order breaks exact ties.
    const byFingerprint: InsightCorrelationResult = InsightCorrelator.correlate(
      [
        makeItem({
          fingerprint: "new-exception:z",
          insightType: AIInsightType.NewException,
          severity: AIInsightSeverity.High,
          impactPriorityScore: 70,
        }),
        makeItem({
          fingerprint: "new-exception:a",
          insightType: AIInsightType.NewException,
          severity: AIInsightSeverity.High,
          impactPriorityScore: 70,
        }),
      ],
    );
    expect(byFingerprint.episodes[0]?.primary.fingerprint).toBe(
      "new-exception:a",
    );
  });

  test("clustering and episodeKey are 100% invariant to input permutation", () => {
    const canonical: Array<CorrelatableInsightInput> = makeSevenDetectorOutage({
      includeDeployRegression: true,
    });
    const reversed: Array<CorrelatableInsightInput> = [...canonical].reverse();
    const rotated: Array<CorrelatableInsightInput> = [
      ...canonical.slice(3),
      ...canonical.slice(0, 3),
    ];

    const r1: InsightCorrelationResult = InsightCorrelator.correlate(canonical);
    const r2: InsightCorrelationResult = InsightCorrelator.correlate(reversed);
    const r3: InsightCorrelationResult = InsightCorrelator.correlate(rotated);

    expect(r2.episodes).toEqual(r1.episodes);
    expect(r3.episodes).toEqual(r1.episodes);
  });

  test("episodeKey remains stable across ticks as additional siblings join the same primary", () => {
    const deploy: CorrelatableInsightInput = makeItem({
      fingerprint: "deploy-regression:checkout:chg-77",
      insightType: AIInsightType.DeployRegression,
      commitSha: "abcdef1",
    });
    const exc: CorrelatableInsightInput = makeItem({
      fingerprint: "new-exception:checkout:1",
      detectedAt: minutesAfterBase(2),
    });
    const latency: CorrelatableInsightInput = makeItem({
      fingerprint: "latency:checkout:1",
      insightType: AIInsightType.TraceLatencyRegression,
      detectedAt: minutesAfterBase(12),
    });

    const tick1: InsightCorrelationResult = InsightCorrelator.correlate([
      deploy,
      exc,
    ]);
    const tick2: InsightCorrelationResult = InsightCorrelator.correlate([
      {
        ...deploy,
        source: "openInsight",
        evidence: {
          ...deploy.evidence,
          correlation: tick1.episodes[0]!.primary.correlation,
        },
      },
      exc,
      latency,
    ]);

    expect(tick2.episodes[0]?.episodeKey).toBe(tick1.episodes[0]?.episodeKey);
    expect(tick2.episodes[0]?.correlatedCount).toBe(3);
  });

  test("deduplicates matching fingerprint between candidate and openInsight without self-correlating", () => {
    const openRow: CorrelatableInsightInput = makeItem({
      fingerprint: "new-exception:solo",
      source: "openInsight",
      insightId: "99999999-9999-4999-8999-000000000001",
      firstSeenAt: minutesAfterBase(-15),
      lastSeenAt: BASE_TIME,
      hasFixDispatched: true,
      fixAiRunId: "88888888-8888-4888-8888-000000000001",
    });
    const refreshedCandidate: CorrelatableInsightInput = makeItem({
      fingerprint: "new-exception:solo",
      source: "candidate",
      title: "New exception: TypeError in checkout (50 occurrences)",
      severity: AIInsightSeverity.High,
      detectedAt: minutesAfterBase(15),
    });

    const result: InsightCorrelationResult = InsightCorrelator.correlate([
      openRow,
      refreshedCandidate,
    ]);

    expect(result.episodes).toHaveLength(1);
    expect(result.correlatedEpisodes).toHaveLength(0);
    expect(result.episodes[0]?.correlatedCount).toBe(1);
    expect(result.episodes[0]?.primary.title).toContain("50 occurrences");
    expect(result.episodes[0]?.primary.hasFixDispatched).toBe(true);
    expect(result.episodes[0]?.primary.fixAiRunId).toBe(
      "88888888-8888-4888-8888-000000000001",
    );
  });

  test("suppresses duplicate fix dispatch when an existing open sibling in the episode already dispatched a fix", () => {
    const existingFixedLatency: CorrelatableInsightInput = makeItem({
      fingerprint: "latency:checkout:slow",
      insightType: AIInsightType.TraceLatencyRegression,
      source: "openInsight",
      hasFixDispatched: true,
      fixAiRunId: "77777777-7777-4777-8777-000000000001",
      lastSeenAt: BASE_TIME,
    });
    const newHigherTierException: CorrelatableInsightInput = makeItem({
      fingerprint: "new-exception:checkout:new",
      insightType: AIInsightType.NewException,
      source: "candidate",
      detectedAt: minutesAfterBase(5),
    });

    const result: InsightCorrelationResult = InsightCorrelator.correlate([
      existingFixedLatency,
      newHigherTierException,
    ]);

    expect(result.episodes).toHaveLength(1);
    const episode: InsightEpisode = result.episodes[0]!;
    expect(episode.hasActiveFix).toBe(true);
    expect(episode.existingFixAiRunId).toBe(
      "77777777-7777-4777-8777-000000000001",
    );
    expect(episode.primary.fingerprint).toBe("new-exception:checkout:new");
    // Another member already opened a fix PR for this episode, so duplicate fix dispatch is suppressed.
    expect(episode.primary.suppressDuplicateFixDispatch).toBe(true);
  });
});

describe("InsightCorrelator — unified evidence summary construction, capping & immutability", () => {
  test("caps correlatedSummaries, services, title lengths, and unifiedSummary cleanly while keeping exact correlatedCount", () => {
    const longTitle: string = `Line1\n\tLine2 ${"x".repeat(MAX_CORRELATED_TITLE_LENGTH + 80)}`;
    const items: Array<CorrelatableInsightInput> = Array.from(
      { length: 15 },
      (_v: unknown, idx: number): CorrelatableInsightInput => {
        return makeItem({
          fingerprint: `new-exception:checkout:${String(idx).padStart(2, "0")}`,
          insightType:
            idx === 0
              ? AIInsightType.DeployRegression
              : AIInsightType.NewException,
          title: idx === 0 ? longTitle : `Exception finding ${idx}`,
          severity: AIInsightSeverity.High,
          detectedAt: minutesAfterBase(idx),
        });
      },
    );

    const result: InsightCorrelationResult = InsightCorrelator.correlate(items);

    expect(result.episodes).toHaveLength(1);
    const episode: InsightEpisode = result.episodes[0]!;
    expect(episode.correlatedCount).toBe(15);
    expect(episode.correlatedSummaries).toHaveLength(MAX_CORRELATED_SUMMARIES);
    expect(episode.truncatedSiblingCount).toBe(15 - MAX_CORRELATED_SUMMARIES);
    expect(episode.correlatedSummaries[0]?.title.length).toBeLessThanOrEqual(
      MAX_CORRELATED_TITLE_LENGTH,
    );
    expect(episode.correlatedSummaries[0]?.title).not.toContain("\n");
    expect(episode.correlatedSummaries[0]?.title).not.toContain("\t");
    expect(episode.unifiedSummary.length).toBeLessThanOrEqual(
      MAX_UNIFIED_SUMMARY_LENGTH,
    );
    expect(episode.unifiedSummary).toContain("(+5 more)");

    // Custom tight caps also hold.
    const tight: InsightCorrelationResult = InsightCorrelator.correlate(items, {
      maxSummaries: 3,
      maxTitleLength: 30,
      maxUnifiedSummaryLength: 120,
      maxServices: 1,
    });
    const tightEp: InsightEpisode = tight.episodes[0]!;
    expect(tightEp.correlatedSummaries).toHaveLength(3);
    expect(tightEp.truncatedSiblingCount).toBe(12);
    expect(tightEp.correlatedSummaries[0]?.title.length).toBeLessThanOrEqual(
      30,
    );
    expect(tightEp.unifiedSummary.length).toBeLessThanOrEqual(120);
    expect(tightEp.correlatedServices.length).toBeLessThanOrEqual(
      MAX_CORRELATED_SERVICES,
    );
    expect(tightEp.correlatedServices).toHaveLength(1);
  });

  test("never mutates caller input arrays or evidence objects", () => {
    const items: Array<CorrelatableInsightInput> = makeSevenDetectorOutage({
      includeDeployRegression: true,
    });
    const snapshot: string = JSON.stringify(items);

    InsightCorrelator.correlate(items, { now: BASE_TIME });

    expect(JSON.stringify(items)).toBe(snapshot);
  });

  test("isDuplicateFixSuppressed handles absent, primary, and secondary evidence cleanly", () => {
    expect(InsightCorrelator.isDuplicateFixSuppressed(undefined)).toBe(false);
    expect(InsightCorrelator.isDuplicateFixSuppressed({})).toBe(false);
    expect(
      InsightCorrelator.isDuplicateFixSuppressed({
        correlation: {
          episodeKey: "ep-1",
          isPrimary: true,
          primaryFingerprint: "fp-1",
          correlatedCount: 2,
          correlatedTypes: [AIInsightType.DeployRegression],
          correlatedSummaries: [],
          suppressDuplicateFixDispatch: false,
        },
      }),
    ).toBe(false);
    expect(
      InsightCorrelator.isDuplicateFixSuppressed({
        correlation: {
          episodeKey: "ep-1",
          isPrimary: false,
          primaryFingerprint: "fp-1",
          correlatedCount: 2,
          correlatedTypes: [AIInsightType.DeployRegression],
          correlatedSummaries: [],
          suppressDuplicateFixDispatch: true,
        },
      }),
    ).toBe(true);
  });

  test("correlates co-occurring LLM quality, tool-loop, and post-deploy cost insights on the same service", () => {
    const serviceId: string = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
    const result: InsightCorrelationResult = InsightCorrelator.correlate([
      {
        insightType: AIInsightType.LlmBadAnswerSpike,
        fingerprint: `llm-bad-answer:${serviceId}:gpt-4o:chat`,
        title: "AI bad-answer rate jumped 4.0x on gpt-4o chat",
        severity: AIInsightSeverity.High,
        evidence: {
          llmBadAnswer: {
            serviceId,
            serviceName: "support-copilot",
            model: "gpt-4o",
            operationName: "chat",
            windowStartTime: "2026-12-07T14:00:00.000Z",
            windowEndTime: "2026-12-07T15:00:00.000Z",
            baselineStartTime: "2026-12-06T14:00:00.000Z",
            baselineEndTime: "2026-12-07T14:00:00.000Z",
            recentCallCount: 100,
            recentBadAnswerCount: 24,
            recentBadAnswerRatePercent: 24,
            baselineCallCount: 500,
            baselineBadAnswerCount: 30,
            baselineBadAnswerRatePercent: 6,
            rateMultiplier: 4,
            rateDeltaPercentagePoints: 18,
            topIssue: "refused",
            issueBreakdown: {
              failed: 0,
              refused: 20,
              cutOff: 2,
              empty: 2,
              flagged: 0,
            },
          },
        },
        detectedAt: new Date("2026-12-07T15:00:00.000Z"),
      },
      {
        insightType: AIInsightType.LlmCostRegression,
        fingerprint: `llm-cost-regression:${serviceId}:gpt-4o:chat`,
        title: "AI cost per call jumped 2.5x on gpt-4o chat",
        severity: AIInsightSeverity.Medium,
        evidence: {
          llmCostRegression: {
            serviceId,
            serviceName: "support-copilot",
            model: "gpt-4o",
            operationName: "chat",
            regressionDriver: "cost_per_call",
            baselineKind: "post_deploy",
            windowStartTime: "2026-12-07T14:00:00.000Z",
            windowEndTime: "2026-12-07T15:00:00.000Z",
            baselineStartTime: "2026-12-06T14:00:00.000Z",
            baselineEndTime: "2026-12-07T14:00:00.000Z",
            recentCallCount: 100,
            baselineCallCount: 1000,
            recentTotalCostUsd: 3.0,
            baselineTotalCostUsd: 12.0,
            recentAvgCostPerCallUsd: 0.03,
            baselineAvgCostPerCallUsd: 0.012,
            costPerCallMultiplier: 2.5,
            recentAvgTokensPerCall: 3000,
            baselineAvgTokensPerCall: 1200,
            tokensPerCallMultiplier: 2.5,
            recentAvgInputTokensPerCall: 2400,
            recentAvgOutputTokensPerCall: 600,
            baselineAvgInputTokensPerCall: 900,
            baselineAvgOutputTokensPerCall: 300,
            deployVersion: "2.4.0",
            deployCommitSha: "9f8e7d6",
          },
        },
        detectedAt: new Date("2026-12-07T15:01:00.000Z"),
      },
    ]);

    expect(result.episodes).toHaveLength(1);
    expect(result.episodes[0]!.primary.fingerprint).toBe(
      `llm-bad-answer:${serviceId}:gpt-4o:chat`,
    );
    expect(result.episodes[0]!.members).toHaveLength(2);
    expect(
      InsightCorrelator.getPrimaryTypeRank(AIInsightType.LlmBadAnswerSpike),
    ).toBeLessThan(
      InsightCorrelator.getPrimaryTypeRank(AIInsightType.LlmToolLoop),
    );
    expect(
      InsightCorrelator.getPrimaryTypeRank(AIInsightType.LlmToolLoop),
    ).toBeLessThan(
      InsightCorrelator.getPrimaryTypeRank(AIInsightType.LlmCostRegression),
    );
  });
});
