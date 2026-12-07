import { describe, expect, test } from "@jest/globals";
import AIInsightEvidence, {
  AIInsightCorrelationEvidence,
  AIInsightImpactPriorityEvidence,
  DeployRegressionInsightEvidence,
  ExceptionInsightEvidence,
  ExceptionStackTraceInsightEvidence,
  FeatureFlagRegressionInsightEvidence,
  LatencyInsightEvidence,
  LlmBadAnswerInsightEvidence,
  LlmCostRegressionInsightEvidence,
  LlmToolLoopInsightEvidence,
  LogInsightEvidence,
  LogSpikeInsightEvidence,
  MetricDriftInsightEvidence,
  MetricInsightEvidence,
  ProductFunnelDropInsightEvidence,
  ProfileInsightEvidence,
  RumFrustrationInsightEvidence,
  RumWebVitalsInsightEvidence,
  TraceInsightEvidence,
} from "../../../Types/AI/AIInsightEvidence";
import AIInsightType from "../../../Types/AI/AIInsightType";
import { PerformanceFindingType } from "../../../Types/AI/CodeFixTaskContext";

/*
 * AIInsightEvidence is the JSON persisted verbatim on AIInsight.evidence and
 * rendered long after the raw ClickHouse signals have expired. It is a pure
 * type module, so these tests pin the wire contract in the two ways that
 * matter: every AIInsightType maps to exactly one evidence section (checked
 * exhaustively by the compiler via Record<AIInsightType, ...>), and each
 * section survives a JSON round trip with its real numbers intact.
 */

type EvidenceSection = Exclude<
  keyof AIInsightEvidence,
  "impactPriority" | "codeOwners" | "correlation"
>;

/*
 * The compiler rejects this map if an AIInsightType is added without deciding
 * which evidence section carries it, or if a section key is renamed.
 */
const SECTION_FOR_TYPE: Record<AIInsightType, EvidenceSection> = {
  [AIInsightType.NewException]: "exception",
  [AIInsightType.ExceptionSpike]: "exception",
  [AIInsightType.ErrorLogSpike]: "logSpike",
  [AIInsightType.TraceLatencyRegression]: "latency",
  [AIInsightType.MetricDrift]: "metricDrift",
  [AIInsightType.DataDrift]: "dataDrift",
  [AIInsightType.DeployRegression]: "deployRegression",
  [AIInsightType.FeatureFlagRegression]: "featureFlagRegression",
  [AIInsightType.ProfileHotspot]: "profile",
  [AIInsightType.TraceSlowOperation]: "trace",
  [AIInsightType.TraceFailingOperation]: "trace",
  [AIInsightType.TraceMissingTracing]: "trace",
  [AIInsightType.ExceptionMissingStackTrace]: "exceptionStackTrace",
  [AIInsightType.LogErrorPattern]: "log",
  [AIInsightType.LogMissingLogging]: "log",
  [AIInsightType.LogNoisyPattern]: "log",
  [AIInsightType.MetricHighCardinality]: "metric",
  [AIInsightType.MetricHistogramBuckets]: "metric",
  [AIInsightType.MetricMissingMetrics]: "metric",
  [AIInsightType.MetricMissingRequestMetrics]: "metric",
  [AIInsightType.LlmBadAnswerSpike]: "llmBadAnswer",
  [AIInsightType.LlmToolLoop]: "llmToolLoop",
  [AIInsightType.LlmCostRegression]: "llmCostRegression",
  [AIInsightType.RumFrustrationSpike]: "rumFrustration",
  [AIInsightType.RumWebVitalsRegression]: "rumWebVitals",
  [AIInsightType.ProductFunnelDrop]: "productFunnel",
};

const ALL_SECTIONS: Array<EvidenceSection> = [
  "dataDrift",
  "exception",
  "logSpike",
  "latency",
  "metricDrift",
  "deployRegression",
  "featureFlagRegression",
  "profile",
  "trace",
  "exceptionStackTrace",
  "log",
  "metric",
  "llmBadAnswer",
  "llmToolLoop",
  "llmCostRegression",
  "rumFrustration",
  "rumWebVitals",
  "productFunnel",
];

const setSections: (evidence: AIInsightEvidence) => Array<string> = (
  evidence: AIInsightEvidence,
): Array<string> => {
  return Object.keys(evidence).filter((key: string) => {
    return evidence[key as EvidenceSection] !== undefined;
  });
};

const roundTrip: (evidence: AIInsightEvidence) => AIInsightEvidence = (
  evidence: AIInsightEvidence,
): AIInsightEvidence => {
  return JSON.parse(JSON.stringify(evidence)) as AIInsightEvidence;
};

const exceptionEvidence: ExceptionInsightEvidence = {
  exceptionMessage: "Cannot read properties of undefined (reading 'id')",
  exceptionType: "TypeError",
  recentOccurrenceCount: 42,
  baselineHourlyAverage: 1.5,
  spikeMultiplier: 28,
  totalOccurrenceCount: 1200,
  distinctExceptionGroupCount: 3,
  firstSeenAt: "2026-09-18T10:00:00.000Z",
  // Read by the Exceptions AI section: where the application's own code is.
  serviceId: "7e6a3c1a-1111-4222-8333-944455556666",
  stackFrameCount: 12,
  ownCodeFrames: [
    { functionName: "getOrder", fileName: "src/orders.ts", lineNumber: 42 },
    { functionName: "", fileName: "src/routes.ts", lineNumber: 0 },
  ],
};

const exceptionStackTraceEvidence: ExceptionStackTraceInsightEvidence = {
  serviceId: "7e6a3c1a-1111-4222-8333-944455556666",
  windowStartTime: "2026-10-23T09:00:00.000Z",
  windowEndTime: "2026-10-24T09:00:00.000Z",
  exceptions: [
    {
      telemetryExceptionId: "8f0e1d2c-3b4a-4596-8877-665544332211",
      exceptionType: "TimeoutError",
      exceptionMessage: "context deadline exceeded",
      occurrenceCount: 900,
      lastSeenAt: "2026-10-24T08:55:00.000Z",
    },
  ],
  exceptionCount: 3,
  occurrenceCount: 1240,
  withStackTraceCount: 0,
};

const logSpikeEvidence: LogSpikeInsightEvidence = {
  recentErrorCount: 900,
  baselineHourlyAverage: 30,
  spikeMultiplier: 30,
  windowMinutes: 60,
  topServices: [
    { serviceName: "checkout", count: 700 },
    { serviceName: "payments", count: 200 },
  ],
};

const latencyEvidence: LatencyInsightEvidence = {
  recentP99Ms: 2400,
  baselineP99Ms: 300,
  regressionMultiplier: 8,
  operationName: "GET /orders",
  sampleTraceId: "4bf92f3577b34da6a3ce929d0e0e4736",
  performanceFindings: [
    {
      findingType: PerformanceFindingType.NPlusOneQuery,
      headline: 'N+1: 27x "SELECT users" under "GET /orders"',
      evidence: "27 sibling spans, 1900ms combined",
      spanCount: 27,
      combinedDurationMs: 1900,
      traceDurationMs: 2400,
      percentOfTrace: 79.2,
      normalizedSpanName: "SELECT users",
      parentSpanName: "GET /orders",
      normalizedDbStatement: "SELECT * FROM users WHERE id = ?",
      dbSystem: "postgresql",
      implicatedSpans: [
        { spanId: "00f067aa0ba902b7", name: "SELECT users", durationMs: 70 },
      ],
    },
  ],
  codeLocations: [
    {
      filePath: "src/orders/list.ts",
      functionName: "listOrders",
      lineNumber: 88,
    },
  ],
};

const metricDriftEvidence: MetricDriftInsightEvidence = {
  metricName: "http.server.request.duration",
  primaryEntityId: "7e6a3c1a-1111-4222-8333-944455556666",
  recentWeekMean: 150,
  priorWeekMean: 100,
  relativeChangePercent: 50,
  recentSampleCount: 10080,
  priorSampleCount: 10080,
};

const deployRegressionEvidence: DeployRegressionInsightEvidence = {
  changeId: "3f2b8c1d-5e6f-4a7b-8c9d-0e1f2a3b4c5d",
  changeTime: "2026-10-19T09:30:00.000Z",
  changeTitle: "Deploy 2.3.1",
  changeType: "deployment",
  version: "2.3.1",
  previousVersion: "2.3.0",
  commitSha: "1a2b3c4",
  environment: "production",
  source: "cli",
  reasons: ["p99 latency rose from 300 ms to 2.4 s", "a new exception type"],
  before: {
    durationMinutes: 30,
    spanCount: 12000,
    errorSpanCount: 12,
    p99Ms: 300,
    exceptionCount: 3,
  },
  after: {
    durationMinutes: 30,
    spanCount: 11800,
    errorSpanCount: 240,
    p99Ms: 2400,
    exceptionCount: 95,
  },
  newExceptionTypes: [{ exceptionType: "TypeError", occurrenceCount: 80 }],
};

const featureFlagRegressionEvidence: FeatureFlagRegressionInsightEvidence = {
  serviceId: "7e6a3c1a-1111-4222-8333-944455556666",
  flagKey: "checkout-v2",
  providerName: "launchdarkly",
  suspectVariant: "true",
  baselineVariant: "false",
  windowStartTime: "2026-10-24T08:00:00.000Z",
  windowEndTime: "2026-10-24T09:00:00.000Z",
  signals: ["error_rate", "p99_latency"],
  reasons: [
    "span error rate 0.5% -> 8.2% (+7.7 pp, 16.4x, 41/500 spans)",
    "p99 latency 180 ms -> 920 ms (+740 ms, 5.1x)",
  ],
  suspect: {
    variant: "true",
    spanCount: 500,
    errorSpanCount: 41,
    errorRatePercent: 8.2,
    p99LatencyMs: 920,
    exceptionCount: 38,
    exceptionRatePercent: 7.6,
  },
  baseline: {
    variant: "false",
    spanCount: 1200,
    errorSpanCount: 6,
    errorRatePercent: 0.5,
    p99LatencyMs: 180,
    exceptionCount: 2,
    exceptionRatePercent: 0.17,
  },
  sampleTraceId: "4bf92f3577b34da6a3ce929d0e0e4736",
  variantCount: 2,
};

const profileEvidence: ProfileInsightEvidence = {
  serviceId: "7e6a3c1a-1111-4222-8333-944455556666",
  functionName: "OrderParser.parse",
  fileName: "src/orders/parser.ts",
  lineNumber: 42,
  profileType: "cpu",
  category: "cpu",
  reason: "Grew",
  ownShare: 18.5,
  ownShareBefore: 4.25,
  functionSampleCount: 1840,
  windowSampleCount: 9950,
  windowStartTime: "2026-10-24T08:00:00.000Z",
  windowEndTime: "2026-10-24T09:00:00.000Z",
  baselineStartTime: "2026-10-23T08:00:00.000Z",
  baselineEndTime: "2026-10-23T09:00:00.000Z",
  callers: [
    { functionName: "handleOrder", fileName: "src/orders/api.ts", share: 18 },
  ],
  callees: [{ functionName: "JSON.parse", fileName: "", share: 15.75 }],
};

const traceEvidence: TraceInsightEvidence = {
  serviceId: "7e6a3c1a-1111-4222-8333-944455556666",
  kind: "Failing",
  operationName: "POST /checkout",
  windowStartTime: "2026-10-24T08:00:00.000Z",
  windowEndTime: "2026-10-24T09:00:00.000Z",
  spanCount: 2800,
  failedSpanCount: 340,
  p50Ms: 90.5,
  p99Ms: 912.25,
  sampleTraceId: "4bf92f3577b34da6a3ce929d0e0e4736",
  sampleSpanId: "00f067aa0ba902b7",
  sampleDurationMs: 5012.5,
  error: {
    exceptionType: "TimeoutError",
    exceptionMessage: "payment provider did not answer in <NUMBER> ms",
    stackTrace: "TimeoutError: x\n    at charge (src/pay.ts:9)",
    statusCode: "503",
    sampleMatches: 4,
    sampleSize: 5,
  },
  codeLocations: [
    { filePath: "src/pay.ts", functionName: "charge", lineNumber: 9 },
  ],
};

const logEvidence: LogInsightEvidence = {
  serviceId: "7e6a3c1a-1111-4222-8333-944455556666",
  kind: "Noisy",
  windowStartTime: "2026-10-24T08:00:00.000Z",
  windowEndTime: "2026-10-24T09:00:00.000Z",
  logCount: 48000,
  errorLogCount: 12,
  pattern: "cache hit for key <uuid>",
  patternCount: 29760,
  patternPercent: 62.5,
  sampledLogCount: 48000,
  severities: ["Debug", "Information"],
  searchText: "cache hit for key",
};

// An attribute's values are never stored: its key, its count, its shape.
const metricEvidence: MetricInsightEvidence = {
  serviceId: "7e6a3c1a-1111-4222-8333-944455556666",
  kind: "HighCardinality",
  shape: "Attribute",
  windowStartTime: "2026-10-24T08:00:00.000Z",
  windowEndTime: "2026-10-24T09:00:00.000Z",
  metricName: "http.server.duration",
  unit: "s",
  dataPointCount: 1204800,
  attributeKey: "user.id",
  attributeValueCount: 47912,
  valueShape: "Number",
  otherAttributes: [{ key: "url.full", valueCount: 12034 }],
  hasOverflow: true,
};

const llmBadAnswerEvidence: LlmBadAnswerInsightEvidence = {
  serviceId: "7e6a3c1a-1111-4222-8333-944455556666",
  serviceName: "support-copilot",
  model: "gpt-4o",
  operationName: "chat",
  provider: "openai",
  windowStartTime: "2026-10-24T08:00:00.000Z",
  windowEndTime: "2026-10-24T09:00:00.000Z",
  baselineStartTime: "2026-10-23T08:00:00.000Z",
  baselineEndTime: "2026-10-24T08:00:00.000Z",
  recentCallCount: 120,
  recentBadAnswerCount: 24,
  recentBadAnswerRatePercent: 20,
  baselineCallCount: 2400,
  baselineBadAnswerCount: 48,
  baselineBadAnswerRatePercent: 2,
  rateMultiplier: 10,
  rateDeltaPercentagePoints: 18,
  issueBreakdown: {
    failed: 4,
    refused: 3,
    cutOff: 12,
    empty: 1,
    flagged: 4,
  },
  topIssue: "cut_off",
  topFinishReasons: [{ reason: "length", count: 12 }],
  sampleTraceId: "4bf92f3577b34da6a3ce929d0e0e4736",
};

const llmToolLoopEvidence: LlmToolLoopInsightEvidence = {
  serviceId: "7e6a3c1a-1111-4222-8333-944455556666",
  serviceName: "research-agent",
  agentName: "planner",
  model: "claude-sonnet-4-5",
  provider: "anthropic",
  detectionMode: "both",
  windowStartTime: "2026-10-24T08:00:00.000Z",
  windowEndTime: "2026-10-24T09:00:00.000Z",
  baselineStartTime: "2026-10-23T08:00:00.000Z",
  baselineEndTime: "2026-10-24T08:00:00.000Z",
  loopedToolName: "search_docs",
  loopedSignatureHash: "sig:1a2b3c4d5e6f7890",
  maxConsecutiveRepeats: 6,
  maxRepeatedCallsInConversation: 6,
  affectedConversationCount: 4,
  totalLoopToolCalls: 22,
  topLoopedTools: [
    {
      toolName: "search_docs",
      signatureHash: "sig:1a2b3c4d5e6f7890",
      maxConsecutiveRepeats: 6,
      maxRepeatedCallsInConversation: 6,
      affectedConversationCount: 4,
      totalLoopToolCalls: 22,
    },
  ],
  recentConversationCount: 15,
  recentAvgTurnsPerConversation: 11.4,
  recentMaxTurnsPerConversation: 22,
  baselineConversationCount: 180,
  baselineAvgTurnsPerConversation: 3.8,
  turnsMultiplier: 3,
  sampleTraceId: "4bf92f3577b34da6a3ce929d0e0e4736",
};

const llmCostRegressionEvidence: LlmCostRegressionInsightEvidence = {
  serviceId: "7e6a3c1a-1111-4222-8333-944455556666",
  serviceName: "support-copilot",
  model: "gpt-4o",
  operationName: "chat",
  provider: "openai",
  regressionDriver: "cost_per_call",
  baselineKind: "post_deploy",
  windowStartTime: "2026-10-24T08:00:00.000Z",
  windowEndTime: "2026-10-24T09:00:00.000Z",
  baselineStartTime: "2026-10-23T08:00:00.000Z",
  baselineEndTime: "2026-10-24T08:00:00.000Z",
  recentCallCount: 100,
  baselineCallCount: 2400,
  recentConversationCount: 40,
  baselineConversationCount: 960,
  recentTotalCostUsd: 3.6,
  baselineTotalCostUsd: 28.8,
  recentAvgCostPerCallUsd: 0.036,
  baselineAvgCostPerCallUsd: 0.012,
  costPerCallMultiplier: 3,
  recentAvgTokensPerCall: 4500,
  baselineAvgTokensPerCall: 1500,
  tokensPerCallMultiplier: 3,
  recentAvgInputTokensPerCall: 3800,
  recentAvgOutputTokensPerCall: 700,
  baselineAvgInputTokensPerCall: 1100,
  baselineAvgOutputTokensPerCall: 400,
  recentAvgCostPerConversationUsd: 0.09,
  baselineAvgCostPerConversationUsd: 0.03,
  costPerConversationMultiplier: 3,
  recentAvgTokensPerConversation: 11250,
  baselineAvgTokensPerConversation: 3750,
  tokensPerConversationMultiplier: 3,
  estimatedDailyCostIncreaseUsd: 57.6,
  costIncreasePercent: 200,
  deployChangeId: "3f2b8c1d-5e6f-4a7b-8c9d-0e1f2a3b4c5d",
  deployVersion: "2.4.0",
  deployCommitSha: "9f8e7d6",
  deployTime: "2026-10-24T07:55:00.000Z",
};

const rumFrustrationEvidence: RumFrustrationInsightEvidence = {
  rumApplicationId: "7e6a3c1a-1111-4222-8333-944455556666",
  rumApplicationName: "storefront-web",
  route: "/checkout",
  elementOrSignal: "Submit Payment Button",
  dominantSignal: "rageClick",
  windowStartTime: "2026-12-07T14:00:00.000Z",
  windowEndTime: "2026-12-07T15:00:00.000Z",
  baselineStartTime: "2026-12-06T14:00:00.000Z",
  baselineEndTime: "2026-12-07T14:00:00.000Z",
  recentSessionCount: 120,
  recentFrustratedSessionCount: 36,
  recentFrustrationEventCount: 54,
  recentFrustrationRatePerSession: 0.45,
  recentSignals: {
    rageClicks: 42,
    deadClicks: 8,
    errorClicks: 4,
    refreshRage: 0,
    customFrustrationSignals: 0,
  },
  baselineSessionCount: 2400,
  baselineFrustratedSessionCount: 96,
  baselineFrustrationEventCount: 120,
  baselineFrustrationRatePerSession: 0.05,
  baselineSignals: {
    rageClicks: 80,
    deadClicks: 30,
    errorClicks: 10,
    refreshRage: 0,
    customFrustrationSignals: 0,
  },
  spikeMultiplier: 10.5,
  sampleSessionIds: ["0123456789abcdef0123456789abcdef"],
  releaseCorrelation: {
    appVersion: "2.4.0",
    previousAppVersion: "2.3.9",
  },
};

const rumWebVitalsEvidence: RumWebVitalsInsightEvidence = {
  rumApplicationId: "7e6a3c1a-1111-4222-8333-944455556666",
  rumApplicationName: "storefront-web",
  vitalKey: "lcp",
  vitalLabel: "Largest Contentful Paint",
  metricName: "web_vital.lcp",
  unit: "ms",
  route: "/products/:id",
  routeAttribute: "app.route",
  windowStartTime: "2026-12-07T14:00:00.000Z",
  windowEndTime: "2026-12-07T15:00:00.000Z",
  baselineStartTime: "2026-12-06T14:00:00.000Z",
  baselineEndTime: "2026-12-07T14:00:00.000Z",
  recentP75: 4450,
  baselineP75: 2800,
  recentSampleCount: 85,
  baselineSampleCount: 1400,
  absoluteDelta: 1650,
  relativeChangePercent: 58.93,
  recentRating: "Poor",
  baselineRating: "Needs Improvement",
  reasons: [
    "p75 LCP crossed into Poor (2800 ms -> 4450 ms, Poor threshold > 4000 ms)",
  ],
};

const productFunnelEvidence: ProductFunnelDropInsightEvidence = {
  rumApplicationId: "7e6a3c1a-1111-4222-8333-944455556666",
  rumApplicationName: "storefront-web",
  savedViewId: "8f0e1d2c-3b4a-4596-8877-665544332211",
  funnelName: "Checkout Funnel",
  funnelSource: "saved-funnel",
  stepIndex: 2,
  fromStepKind: "page",
  fromStepName: "/checkout",
  toStepKind: "custom",
  toStepName: "order_completed",
  windowStartTime: "2026-12-07T08:00:00.000Z",
  windowEndTime: "2026-12-07T14:00:00.000Z",
  baselineStartTime: "2026-12-06T08:00:00.000Z",
  baselineEndTime: "2026-12-07T08:00:00.000Z",
  recentEnteredCount: 200,
  recentConvertedCount: 70,
  recentConversionRatePercent: 35,
  baselineEnteredCount: 800,
  baselineConvertedCount: 480,
  baselineConversionRatePercent: 60,
  percentagePointDrop: 25,
  relativeDropPercent: 41.67,
  correlation: {
    recentErrorSessionRatePercent: 18.5,
    baselineErrorSessionRatePercent: 2.1,
    errorRateDeltaPercentagePoints: 16.4,
    reasons: ["client error session rate rose from 2.1% to 18.5% (+16.4pp)"],
  },
};

describe("AIInsightEvidence", () => {
  test("every insight type maps to a known evidence section", () => {
    for (const type of Object.values(AIInsightType)) {
      expect(ALL_SECTIONS).toContain(SECTION_FOR_TYPE[type]);
    }
  });

  test("every evidence section is used by at least one insight type", () => {
    const used: Set<EvidenceSection> = new Set(Object.values(SECTION_FOR_TYPE));
    expect([...used].sort()).toEqual([...ALL_SECTIONS].sort());
  });

  test("an empty evidence object is valid (all sections optional)", () => {
    const evidence: AIInsightEvidence = {};
    expect(setSections(evidence)).toEqual([]);
    expect(roundTrip(evidence)).toEqual({});
  });

  test.each([
    ["exception", { exception: exceptionEvidence }],
    ["logSpike", { logSpike: logSpikeEvidence }],
    ["latency", { latency: latencyEvidence }],
    ["metricDrift", { metricDrift: metricDriftEvidence }],
    ["deployRegression", { deployRegression: deployRegressionEvidence }],
    [
      "featureFlagRegression",
      { featureFlagRegression: featureFlagRegressionEvidence },
    ],
    ["profile", { profile: profileEvidence }],
    ["trace", { trace: traceEvidence }],
    [
      "exceptionStackTrace",
      { exceptionStackTrace: exceptionStackTraceEvidence },
    ],
    ["log", { log: logEvidence }],
    ["metric", { metric: metricEvidence }],
    ["llmBadAnswer", { llmBadAnswer: llmBadAnswerEvidence }],
    ["llmToolLoop", { llmToolLoop: llmToolLoopEvidence }],
    ["llmCostRegression", { llmCostRegression: llmCostRegressionEvidence }],
    ["rumFrustration", { rumFrustration: rumFrustrationEvidence }],
    ["rumWebVitals", { rumWebVitals: rumWebVitalsEvidence }],
    ["productFunnel", { productFunnel: productFunnelEvidence }],
  ] as Array<[EvidenceSection, AIInsightEvidence]>)(
    "%s evidence survives a JSON round trip with exactly one section set",
    (section: EvidenceSection, evidence: AIInsightEvidence) => {
      expect(setSections(evidence)).toEqual([section]);
      const restored: AIInsightEvidence = roundTrip(evidence);
      expect(restored).toEqual(evidence);
      expect(setSections(restored)).toEqual([section]);
    },
  );

  test("exception evidence fields are all optional", () => {
    const minimal: ExceptionInsightEvidence = {};
    expect(roundTrip({ exception: minimal })).toEqual({ exception: {} });
  });

  /*
   * A finding filed before the Exceptions AI section read its stack trace
   * has neither field: absent says "not read", which an empty list (a stack
   * of library frames only) must stay told apart from.
   */
  test("an exception's own code frames: absent, empty and read stay three answers", () => {
    const legacy: AIInsightEvidence = roundTrip({
      exception: { exceptionType: "TypeError" },
    });
    const libraryOnly: AIInsightEvidence = roundTrip({
      exception: { stackFrameCount: 8, ownCodeFrames: [] },
    });
    const ownCode: AIInsightEvidence = roundTrip({
      exception: exceptionEvidence,
    });

    expect(legacy.exception?.ownCodeFrames).toBeUndefined();
    expect(libraryOnly.exception?.ownCodeFrames).toEqual([]);
    expect(libraryOnly.exception?.stackFrameCount).toBe(8);
    expect(ownCode.exception?.ownCodeFrames?.[0]).toEqual({
      functionName: "getOrder",
      fileName: "src/orders.ts",
      lineNumber: 42,
    });
  });

  test("missing stack trace evidence keeps its counts and exceptions exactly", () => {
    const restored: AIInsightEvidence = roundTrip({
      exceptionStackTrace: exceptionStackTraceEvidence,
    });

    expect(restored.exceptionStackTrace?.occurrenceCount).toBe(1240);
    expect(restored.exceptionStackTrace?.withStackTraceCount).toBe(0);
    expect(restored.exceptionStackTrace?.exceptions[0]?.occurrenceCount).toBe(
      900,
    );
    expect(restored.exceptionStackTrace?.exceptions[0]?.lastSeenAt).toBe(
      "2026-10-24T08:55:00.000Z",
    );
  });

  test("undefined optional fields are dropped by serialisation", () => {
    const evidence: AIInsightEvidence = {
      latency: {
        recentP99Ms: 500,
        baselineP99Ms: 100,
        regressionMultiplier: 5,
        operationName: undefined,
        sampleTraceId: undefined,
      },
      exception: undefined,
    };
    const restored: AIInsightEvidence = roundTrip(evidence);
    expect(Object.keys(restored)).toEqual(["latency"]);
    expect(Object.keys(restored.latency!).sort()).toEqual([
      "baselineP99Ms",
      "recentP99Ms",
      "regressionMultiplier",
    ]);
  });

  test("the numeric fields keep their exact values through storage", () => {
    const restored: AIInsightEvidence = roundTrip({
      metricDrift: { ...metricDriftEvidence, relativeChangePercent: -12.345 },
    });
    expect(restored.metricDrift?.relativeChangePercent).toBe(-12.345);
    expect(restored.metricDrift?.recentSampleCount).toBe(10080);
  });

  test("performance findings keep their enum discriminator as a string", () => {
    const restored: AIInsightEvidence = roundTrip({ latency: latencyEvidence });
    expect(restored.latency?.performanceFindings?.[0]?.findingType).toBe(
      "NPlusOneQuery",
    );
    expect(restored.latency?.codeLocations?.[0]?.lineNumber).toBe(88);
  });

  test("profile evidence keeps its shares, windows and neighbours exactly", () => {
    const restored: AIInsightEvidence = roundTrip({ profile: profileEvidence });

    expect(restored.profile?.ownShare).toBe(18.5);
    expect(restored.profile?.ownShareBefore).toBe(4.25);
    expect(restored.profile?.windowStartTime).toBe("2026-10-24T08:00:00.000Z");
    expect(restored.profile?.callees[0]?.share).toBe(15.75);
    expect(restored.profile?.callers[0]?.functionName).toBe("handleOrder");
  });

  test("a Hot profile finding needs no baseline", () => {
    const hot: ProfileInsightEvidence = { ...profileEvidence, reason: "Hot" };
    delete hot.ownShareBefore;
    delete hot.baselineStartTime;
    delete hot.baselineEndTime;

    expect(Object.keys(roundTrip({ profile: hot }).profile!)).not.toContain(
      "ownShareBefore",
    );
  });

  test("trace evidence keeps its counts, its error and its code exactly", () => {
    const restored: AIInsightEvidence = roundTrip({ trace: traceEvidence });

    expect(restored.trace?.p99Ms).toBe(912.25);
    expect(restored.trace?.failedSpanCount).toBe(340);
    expect(restored.trace?.error?.sampleMatches).toBe(4);
    expect(restored.trace?.error?.stackTrace).toContain("src/pay.ts:9");
    expect(restored.trace?.codeLocations?.[0]?.lineNumber).toBe(9);
  });

  test("a trace finding of the service as a whole needs no operation", () => {
    const service: TraceInsightEvidence = {
      serviceId: "7e6a3c1a-1111-4222-8333-944455556666",
      kind: "MissingTracing",
      gap: "NoChildSpans",
      windowStartTime: "2026-10-24T08:00:00.000Z",
      windowEndTime: "2026-10-24T09:00:00.000Z",
      spanCount: 2400,
      topOperations: [{ name: "GET /", spanCount: 2000 }],
    };

    expect(Object.keys(roundTrip({ trace: service }).trace!)).not.toContain(
      "operationName",
    );
  });

  test("log evidence keeps its message's pattern, its share and its severities exactly", () => {
    const restored: AIInsightEvidence = roundTrip({ log: logEvidence });

    expect(restored.log?.pattern).toBe("cache hit for key <uuid>");
    expect(restored.log?.patternPercent).toBe(62.5);
    expect(restored.log?.severities).toEqual(["Debug", "Information"]);
    expect(restored.log?.searchText).toBe("cache hit for key");
  });

  /*
   * A service that sends metrics, but none for its requests: what it serves
   * and the metrics it sent are stored as read - names, never a value.
   */
  test("missing request metrics evidence keeps what the service serves and the metrics it sent", () => {
    const evidence: MetricInsightEvidence = {
      serviceId: "7e6a3c1a-1111-4222-8333-944455556666",
      kind: "MissingRequestMetrics",
      windowStartTime: "2026-10-24T08:00:00.000Z",
      windowEndTime: "2026-10-24T09:00:00.000Z",
      spanCount: 12400,
      failedSpanCount: 310,
      servedProtocols: ["Http", "Messaging"],
      sentMetricNames: ["jvm.memory.used", "process.cpu.time"],
      sentMetricCount: 14,
      topOperations: [{ name: "GET /orders", spanCount: 4000 }],
      sdkLanguage: "java",
    };

    expect(roundTrip({ metric: evidence })).toEqual({ metric: evidence });

    // A read cut at its limit names the metrics, never how many.
    const cut: MetricInsightEvidence = { ...evidence };
    delete cut.sentMetricCount;

    expect(roundTrip({ metric: cut }).metric?.sentMetricCount).toBeUndefined();
    expect(roundTrip({ metric: cut }).metric?.sentMetricNames).toEqual([
      "jvm.memory.used",
      "process.cpu.time",
    ]);
  });

  test("a missing-logging finding needs no message, and a silent failure keeps its error", () => {
    const silent: LogInsightEvidence = {
      serviceId: "7e6a3c1a-1111-4222-8333-944455556666",
      kind: "MissingLogging",
      gap: "SilentFailures",
      windowStartTime: "2026-10-24T08:00:00.000Z",
      windowEndTime: "2026-10-24T09:00:00.000Z",
      logCount: 18400,
      tracedLogCount: 17000,
      operationName: "POST /checkout",
      operationSpanCount: 2600,
      failedSpanCount: 312,
      failedSampleSize: 20,
      sampleTraceId: "4bf92f3577b34da6a3ce929d0e0e4736",
      error: {
        exceptionType: "TimeoutError",
        sampleMatches: 18,
        sampleSize: 20,
      },
    };
    const restored: AIInsightEvidence = roundTrip({ log: silent });

    expect(Object.keys(restored.log!)).not.toContain("pattern");
    expect(restored.log?.error?.sampleMatches).toBe(18);
    expect(restored.log?.failedSampleSize).toBe(20);
  });

  test("log spike topServices preserves order", () => {
    const restored: AIInsightEvidence = roundTrip({
      logSpike: logSpikeEvidence,
    });
    expect(
      restored.logSpike?.topServices.map(
        (service: { serviceName: string; count: number }) => {
          return service.serviceName;
        },
      ),
    ).toEqual(["checkout", "payments"]);
  });

  test("deployRegression.response round-trips offending PRs, posted comments, rollback, and git revert metadata", () => {
    const withResponse: DeployRegressionInsightEvidence = {
      ...deployRegressionEvidence,
      response: {
        respondedAt: "2026-10-19T09:35:00.000Z",
        commitSha: "1a2b3c4d5e6f789012345678901234567890abcd",
        previousCommitSha: "00112233445566778899aabbccddeeff00112233",
        compareStatus: "ahead",
        codeRepositoryId: "7e6a3c1a-1111-4222-8333-944455556666",
        repositoryFullName: "acme/checkout",
        offendingPullRequests: [
          {
            number: 412,
            title: "Adjust checkout timeout",
            url: "https://github.com/acme/checkout/pull/412",
            authorLogin: "alice",
            commitShas: ["1a2b3c4d5e6f789012345678901234567890abcd"],
          },
        ],
        commentedPullRequests: [
          {
            pullRequestNumber: 412,
            commentId: 9001,
            commentUrl:
              "https://github.com/acme/checkout/pull/412#issuecomment-9001",
            posting: "Review",
            postedAt: "2026-10-19T09:35:01.000Z",
          },
        ],
        kubernetesRollback: {
          status: "Proposed",
          suggestionId: "8f0e1d2c-3b4a-4596-8877-665544332211",
          namespace: "prod",
          deploymentName: "checkout",
          command: "kubectl rollout undo deployment/checkout -n prod",
        },
      },
    };

    expect(roundTrip({ deployRegression: withResponse })).toEqual({
      deployRegression: withResponse,
    });
  });

  test("impactPriority metadata round-trips cleanly alongside a per-type evidence section", () => {
    const impactPriority: AIInsightImpactPriorityEvidence = {
      score: 86.5,
      band: "Critical",
      explanation:
        "Critical impact priority (86.5/100): driven by 420 affected users, 12x SLO error-budget burn, and Tier 1 (Critical) service.",
      explanationSentences: [
        "Critical impact priority (86.5/100): driven by 420 affected users, 12x SLO error-budget burn, and Tier 1 (Critical) service.",
        "Affects 420 unique users.",
        "Burning SLO error budget at 12x.",
      ],
      availableFactorCount: 4,
      totalFactorCount: 7,
      factors: [
        {
          key: "affectedUsers",
          label: "Affected Users",
          rawScore: 87.4,
          normalizedWeight: 0.3235,
          contribution: 28.3,
          summary: "420 affected users",
        },
      ],
      affectedUsers: 420,
      sloBurnRate: 12,
      serviceTier: "Tier 1 (Critical)",
      connectedServiceCount: 5,
      dependentServiceCount: 3,
      scoredAt: "2026-12-07T14:00:00.000Z",
    };

    const combined: AIInsightEvidence = {
      exception: exceptionEvidence,
      impactPriority,
    };

    expect(roundTrip(combined)).toEqual(combined);
  });

  test("correlation metadata round-trips cleanly alongside a per-type evidence section", () => {
    const correlation: AIInsightCorrelationEvidence = {
      episodeKey: "ep-1a2b3c4d5e6f7890",
      isPrimary: false,
      primaryFingerprint: "deploy-regression:svc-checkout:chg-42",
      correlatedCount: 4,
      correlatedTypes: [
        AIInsightType.DeployRegression,
        AIInsightType.NewException,
        AIInsightType.TraceLatencyRegression,
        AIInsightType.ErrorLogSpike,
      ],
      correlatedSummaries: [
        {
          fingerprint: "deploy-regression:svc-checkout:chg-42",
          insightType: AIInsightType.DeployRegression,
          title: "Deploy 2.3.1 regressed checkout",
          severity: "High",
          serviceId: "7e6a3c1a-1111-4222-8333-944455556666",
          serviceName: "checkout",
          isPrimary: true,
        },
        {
          fingerprint: "new-exception:typeerror-checkout",
          insightType: AIInsightType.NewException,
          title: "New exception: TypeError in checkout",
          severity: "High",
          serviceId: "7e6a3c1a-1111-4222-8333-944455556666",
          serviceName: "checkout",
          isPrimary: false,
        },
      ],
      unifiedSummary:
        "Correlated episode (4 findings across checkout): primary DeployRegression — Deploy 2.3.1 regressed checkout.",
      correlatedServices: ["checkout"],
      commitSha: "1a2b3c4",
      releaseVersion: "2.3.1",
      suppressDuplicateFixDispatch: true,
      truncatedSiblingCount: 2,
      correlatedAt: "2026-12-07T14:00:00.000Z",
    };

    const combined: AIInsightEvidence = {
      exception: exceptionEvidence,
      correlation,
    };

    expect(roundTrip(combined)).toEqual(combined);
  });
});
