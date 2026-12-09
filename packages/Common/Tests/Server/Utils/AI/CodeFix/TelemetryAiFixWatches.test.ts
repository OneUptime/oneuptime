import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";
import AIAgentTaskPullRequest from "../../../../../Models/DatabaseModels/AIAgentTaskPullRequest";
import AIAgentTaskPullRequestService from "../../../../../Server/Services/AIAgentTaskPullRequestService";
import AIInsightService from "../../../../../Server/Services/AIInsightService";
import AIRunService from "../../../../../Server/Services/AIRunService";
import ChangeEventService from "../../../../../Server/Services/ChangeEventService";
import MetricAggregationService from "../../../../../Server/Services/MetricAggregationService";
import ProfileAggregationService from "../../../../../Server/Services/ProfileAggregationService";
import ServiceService from "../../../../../Server/Services/ServiceService";
import FixProductionTelemetry from "../../../../../Server/Utils/AI/CodeFix/FixProductionTelemetry";
import {
  FixProductionVerdict,
  decideMissingStackTraceBaseline,
  decideMissingStackTraceVerdict,
  decideOperationFailureBaseline,
  decideOperationFailureVerdict,
} from "../../../../../Server/Utils/AI/CodeFix/FixProductionVerdict";
import FixProductionVerifier, {
  VerifierRun,
} from "../../../../../Server/Utils/AI/CodeFix/FixProductionVerifier";
import LogFixWatch from "../../../../../Server/Utils/AI/CodeFix/LogFixWatch";
import MetricFixWatch from "../../../../../Server/Utils/AI/CodeFix/MetricFixWatch";
import ProfileFixWatch from "../../../../../Server/Utils/AI/CodeFix/ProfileFixWatch";
import { TelemetryArrivalKind } from "../../../../../Server/Utils/AI/CodeFix/TelemetryFixVerdict";
import GitHubUtil from "../../../../../Server/Utils/CodeRepository/GitHub/GitHub";
import GitHubCommits from "../../../../../Server/Utils/CodeRepository/GitHub/GitHubCommits";
import GitHubInstallationBinding from "../../../../../Server/Utils/CodeRepository/GitHub/GitHubInstallationBinding";
import logger from "../../../../../Server/Utils/Logger";
import ProfileEvidence from "../../../../../Server/Utils/Profile/ProfileEvidence";
import AIInsightStatus from "../../../../../Types/AI/AIInsightStatus";
import AIInsightType from "../../../../../Types/AI/AIInsightType";
import CodeFixTaskType from "../../../../../Types/AI/CodeFixTaskType";
import FixProductionBaseline from "../../../../../Types/AI/FixProductionBaseline";
import FixProductionCheck from "../../../../../Types/AI/FixProductionCheck";
import FixProductionStatus from "../../../../../Types/AI/FixProductionStatus";
import URL from "../../../../../Types/API/URL";
import PullRequestState from "../../../../../Types/CodeRepository/PullRequestState";
import OneUptimeDate from "../../../../../Types/Date";
import { JSONObject } from "../../../../../Types/JSON";
import ObjectID from "../../../../../Types/ObjectID";
import { LogLoggingGap } from "../../../../../Utils/Logs/LogInsight";
import {
  MetricBucketProblem,
  MetricCardinalityShape,
} from "../../../../../Utils/Metrics/MetricInsight";
import {
  ProfileCategory,
  ProfileValueUnit,
} from "../../../../../Utils/Profiles/ProfileTypes";

const PROJECT_ID: ObjectID = new ObjectID(
  "3b1c0f50-0000-4000-8000-000000000001",
);
const OTHER_PROJECT_ID: ObjectID = new ObjectID(
  "3b1c0f50-0000-4000-8000-000000000099",
);
const SERVICE_ID: ObjectID = new ObjectID(
  "3b1c0f50-0000-4000-8000-000000000002",
);
const RUN_ID: ObjectID = new ObjectID("3b1c0f50-0000-4000-8000-000000000003");
const FIRST_TURN_ID: ObjectID = new ObjectID(
  "3b1c0f50-0000-4000-8000-000000000004",
);
const FIX_ID: ObjectID = new ObjectID("3b1c0f50-0000-4000-8000-000000000005");
const INSIGHT_ID: ObjectID = new ObjectID(
  "3b1c0f50-0000-4000-8000-000000000006",
);
const FIX_SHA: string = "1a2b3c4d5e6f7a8b9c0d1e2f3a4b5c6d7e8f9a0b";
const MERGED_AT: Date = new Date("2026-11-10T10:00:00.000Z");
const HOUR: number = 60 * 60 * 1000;
const GRACE: number = 10 * 60 * 1000;
const DEPLOYED_AT: Date = new Date(MERGED_AT.getTime() + 2 * HOUR);

function runAt(hoursSinceGrace: number): VerifierRun {
  return {
    now: new Date(DEPLOYED_AT.getTime() + GRACE + hoursSinceGrace * HOUR),
    tokens: new Map<string, string | null>(),
    failedCompares: new Set<string>(),
  };
}

function makeFix(
  check: FixProductionCheck,
  overrides: JSONObject = {},
): AIAgentTaskPullRequest {
  return {
    id: FIX_ID,
    _id: FIX_ID.toString(),
    projectId: PROJECT_ID,
    aiRunId: RUN_ID,
    createdAt: new Date(MERGED_AT.getTime() - 5 * HOUR),
    pullRequestState: PullRequestState.Merged,
    pullRequestNumber: 88,
    pullRequestUrl: URL.fromString("https://github.com/acme/api/pull/88"),
    mergeCommitSha: FIX_SHA,
    mergedAt: MERGED_AT,
    productionCheck: check,
    productionStatus: FixProductionStatus.AwaitingDeploy,
    productionStatusAt: MERGED_AT,
    productionSummary:
      "Merged. Waiting for a recorded deploy of the service that contains the fix.",
    repoOrganizationName: "acme",
    repoName: "api",
    codeRepository: {
      _id: "3b1c0f50-0000-4000-8000-000000000010",
      projectId: PROJECT_ID,
      organizationName: "acme",
      repositoryName: "api",
      gitHubAppInstallationId: "4242",
    },
    ...overrides,
  } as unknown as AIAgentTaskPullRequest;
}

function makeWatchingFix(
  check: FixProductionCheck,
  baseline: FixProductionBaseline,
  overrides: JSONObject = {},
): AIAgentTaskPullRequest {
  return makeFix(check, {
    productionStatus: FixProductionStatus.Watching,
    productionSummary: "still watching",
    deployedAt: DEPLOYED_AT,
    deployedVersion: "2.3.2",
    deployedCommitSha: FIX_SHA,
    productionBaseline: baseline as unknown as JSONObject,
    ...overrides,
  });
}

let updates: Array<JSONObject>;
let insightUpdates: Array<JSONObject>;
let runRow: JSONObject | null;
let insightRow: JSONObject | null;

function lastVerdict(): JSONObject {
  const verdicts: Array<JSONObject> = updates
    .map((u: JSONObject): JSONObject => {
      return u["data"] as JSONObject;
    })
    .filter((d: JSONObject): boolean => {
      return d["productionStatus"] !== undefined;
    });

  expect(verdicts.length).toBeGreaterThan(0);
  return verdicts[verdicts.length - 1]!;
}

beforeEach(() => {
  updates = [];
  insightUpdates = [];
  runRow = {
    _id: RUN_ID.toString(),
    id: RUN_ID,
    projectId: PROJECT_ID,
    codeFixTaskType: CodeFixTaskType.CodeRequest,
    triggeredByAiInsightId: INSIGHT_ID,
  };
  insightRow = null;

  FixProductionVerifier.forgetCompares();

  jest.spyOn(OneUptimeDate, "getCurrentDate").mockReturnValue(runAt(24).now);
  for (const level of ["debug", "warn", "error"] as const) {
    jest.spyOn(logger, level).mockImplementation(() => {
      return undefined;
    });
  }
  jest.spyOn(AIRunService, "findOneById").mockImplementation((async () => {
    return runRow;
  }) as never);
  jest.spyOn(AIInsightService, "findOneBy").mockImplementation((async () => {
    return insightRow;
  }) as never);
  jest.spyOn(AIInsightService, "updateOneById").mockImplementation((async (
    data: JSONObject,
  ) => {
    insightUpdates.push(data);
  }) as never);
  jest
    .spyOn(AIAgentTaskPullRequestService, "updateOneById")
    .mockImplementation((async (data: JSONObject) => {
      updates.push(data);
    }) as never);
  jest.spyOn(ServiceService, "findOneBy").mockResolvedValue({
    _id: SERVICE_ID.toString(),
    id: SERVICE_ID,
    name: "checkout",
  } as never);
  jest.spyOn(ChangeEventService, "findBy").mockResolvedValue([
    {
      _id: ObjectID.generate().toString(),
      time: DEPLOYED_AT,
      primaryEntityId: SERVICE_ID,
      attributes: {
        "vcs.ref.head.revision": FIX_SHA,
        "service.version": "2.3.2",
        "oneuptime.change.source": "api",
      },
    },
  ] as never);
  jest.spyOn(FixProductionTelemetry, "reportsVersion").mockResolvedValue(true);
  jest
    .spyOn(GitHubUtil, "getInstallationAccessToken")
    .mockResolvedValue({ token: "tok", expiresAt: new Date() });
  jest
    .spyOn(GitHubInstallationBinding, "isRepositoryInstallationBound")
    .mockResolvedValue(true);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("FixProductionVerifier dispatch for new Telemetry AI checks", () => {
  test.each([
    [FixProductionCheck.Profile, ProfileFixWatch],
    [FixProductionCheck.LogPattern, LogFixWatch],
    [FixProductionCheck.MetricHealth, MetricFixWatch],
  ])(
    "routes %s check to its watch module",
    async (
      check: FixProductionCheck,
      watch: {
        verify: (
          fix: AIAgentTaskPullRequest,
          run: VerifierRun,
        ) => Promise<void>;
      },
    ): Promise<void> => {
      const spy: SpyInstance<typeof watch.verify> = jest
        .spyOn(watch, "verify")
        .mockResolvedValue(undefined);
      const pr: AIAgentTaskPullRequest = makeFix(check);
      const run: VerifierRun = runAt(24);

      await FixProductionVerifier.verifyFix(pr, run);

      expect(spy).toHaveBeenCalledWith(pr, run);
    },
  );
});

describe("ProfileFixWatch end-to-end through FixProductionVerifier", () => {
  test("captures baseline, verifies optimized function (including 0% share), and resolves insight", async () => {
    insightRow = {
      id: INSIGHT_ID,
      _id: INSIGHT_ID.toString(),
      insightType: AIInsightType.ProfileHotspot,
      status: AIInsightStatus.FixOpened,
      telemetryServiceId: SERVICE_ID,
      evidence: {
        profile: {
          serviceId: SERVICE_ID.toString(),
          functionName: "parseJsonPayload",
          fileName: "src/parser.ts",
          lineNumber: 42,
          profileType: "cpu",
          category: "cpu",
          reason: "Hot",
          ownShare: 45,
          functionSampleCount: 900,
          windowSampleCount: 2000,
          windowStartTime: MERGED_AT.toISOString(),
          windowEndTime: MERGED_AT.toISOString(),
          callers: [],
          callees: [],
        },
      },
    };

    jest.spyOn(ProfileEvidence, "resolveKind").mockResolvedValue({
      selection: "cpu",
      category: ProfileCategory.Cpu,
      queryTypes: ["cpu"],
      unit: ProfileValueUnit.Nanoseconds,
    });
    jest
      .spyOn(ProfileAggregationService, "getFunctionFocus")
      // Baseline before merge: 40% share across 1000 samples
      .mockResolvedValueOnce({
        functionName: "parseJsonPayload",
        fileName: "src/parser.ts",
        lineNumber: 42,
        selfValue: 400,
        totalValue: 400,
        sampleCount: 400,
        windowTotal: 1000,
        windowSampleCount: 1000,
        callers: {
          functionName: "parseJsonPayload",
          fileName: "src/parser.ts",
          lineNumber: 0,
          selfValue: 400,
          totalValue: 400,
          children: [],
          frameType: "",
        },
        callees: {
          functionName: "parseJsonPayload",
          fileName: "src/parser.ts",
          lineNumber: 0,
          selfValue: 400,
          totalValue: 400,
          children: [],
          frameType: "",
        },
        truncated: false,
      })
      // Since deploy: completely optimized away (0 samples through function, 1200 service samples)
      .mockResolvedValueOnce({
        functionName: "parseJsonPayload",
        fileName: "src/parser.ts",
        lineNumber: 0,
        selfValue: 0,
        totalValue: 0,
        sampleCount: 0,
        windowTotal: 1200,
        windowSampleCount: 1200,
        callers: {
          functionName: "parseJsonPayload",
          fileName: "src/parser.ts",
          lineNumber: 0,
          selfValue: 0,
          totalValue: 0,
          children: [],
          frameType: "",
        },
        callees: {
          functionName: "parseJsonPayload",
          fileName: "src/parser.ts",
          lineNumber: 0,
          selfValue: 0,
          totalValue: 0,
          children: [],
          frameType: "",
        },
        truncated: false,
      });

    await FixProductionVerifier.verifyFix(
      makeFix(FixProductionCheck.Profile),
      runAt(24),
    );

    expect(lastVerdict()["productionStatus"]).toBe(
      FixProductionStatus.Verified,
    );
    expect(lastVerdict()["productionSummary"]).toContain("fell from 40% to 0%");
    expect(insightUpdates).toHaveLength(1);
    expect(insightUpdates[0]!["data"]).toEqual({
      status: AIInsightStatus.Resolved,
    });
  });

  test("reopens ProfileHotspot insight on Regressed, and leaves Dismissed insight untouched", async () => {
    const baseline: FixProductionBaseline = {
      profile: {
        serviceId: SERVICE_ID.toString(),
        functionName: "parseJsonPayload",
        fileName: "src/parser.ts",
        profileType: "cpu",
        category: "cpu",
        insightId: INSIGHT_ID.toString(),
        ownShare: 35,
        windowSampleCount: 1000,
        functionSampleCount: 350,
        from: new Date(MERGED_AT.getTime() - 7 * 24 * HOUR).toISOString(),
        to: MERGED_AT.toISOString(),
      },
    };

    jest.spyOn(ProfileFixWatch, "measureFunction").mockResolvedValue({
      ownShare: 42,
      windowSampleCount: 1000,
      functionSampleCount: 420,
    });

    insightRow = {
      id: INSIGHT_ID,
      _id: INSIGHT_ID.toString(),
      status: AIInsightStatus.FixOpened,
    };
    await FixProductionVerifier.verifyFix(
      makeWatchingFix(FixProductionCheck.Profile, baseline),
      runAt(24),
    );
    expect(lastVerdict()["productionStatus"]).toBe(
      FixProductionStatus.Regressed,
    );
    expect(insightUpdates).toHaveLength(1);
    expect(insightUpdates[0]!["data"]).toEqual({
      status: AIInsightStatus.ActionRequired,
    });

    // Dismissed insight must remain Dismissed.
    insightUpdates = [];
    insightRow = {
      id: INSIGHT_ID,
      _id: INSIGHT_ID.toString(),
      status: AIInsightStatus.Dismissed,
    };
    await FixProductionVerifier.verifyFix(
      makeWatchingFix(FixProductionCheck.Profile, baseline),
      runAt(24),
    );
    expect(insightUpdates).toHaveLength(0);
  });

  test("inherits ProfileHotspot insight from first turn on a reply turn", async () => {
    runRow = {
      _id: RUN_ID.toString(),
      id: RUN_ID,
      projectId: PROJECT_ID,
      codeFixTaskType: CodeFixTaskType.CodeRequest,
      codeTaskId: FIRST_TURN_ID,
      triggeredByAiInsightId: undefined,
    };
    jest.spyOn(AIRunService, "findOneBy").mockResolvedValue({
      _id: FIRST_TURN_ID.toString(),
      id: FIRST_TURN_ID,
      triggeredByAiInsightId: INSIGHT_ID,
    } as never);
    insightRow = {
      id: INSIGHT_ID,
      _id: INSIGHT_ID.toString(),
      insightType: AIInsightType.ProfileHotspot,
      status: AIInsightStatus.FixOpened,
      telemetryServiceId: SERVICE_ID,
      evidence: {
        profile: {
          serviceId: SERVICE_ID.toString(),
          functionName: "slowSort",
          fileName: "src/sort.ts",
          profileType: "cpu",
          category: "cpu",
        },
      },
    };
    jest
      .spyOn(ProfileFixWatch, "measureFunction")
      .mockResolvedValueOnce({
        ownShare: 40,
        windowSampleCount: 1000,
        functionSampleCount: 400,
      })
      .mockResolvedValueOnce({
        ownShare: 10,
        windowSampleCount: 1000,
        functionSampleCount: 100,
      });

    await FixProductionVerifier.verifyFix(
      makeFix(FixProductionCheck.Profile),
      runAt(24),
    );

    expect(lastVerdict()["productionStatus"]).toBe(
      FixProductionStatus.Verified,
    );
    expect(insightUpdates[0]!["data"]).toEqual({
      status: AIInsightStatus.Resolved,
    });
  });

  test("enforces tenant boundary when AIRun belongs to another project", async () => {
    runRow = {
      _id: RUN_ID.toString(),
      id: RUN_ID,
      projectId: OTHER_PROJECT_ID,
      codeFixTaskType: CodeFixTaskType.CodeRequest,
      triggeredByAiInsightId: INSIGHT_ID,
    };

    await FixProductionVerifier.verifyFix(
      makeFix(FixProductionCheck.Profile),
      runAt(24),
    );

    expect(lastVerdict()["productionStatus"]).toBe(
      FixProductionStatus.Unverifiable,
    );
    expect(insightUpdates).toHaveLength(0);
  });
});

describe("LogFixWatch end-to-end through FixProductionVerifier", () => {
  test("verifies LogErrorPattern fix and resolves originating AIInsight", async () => {
    insightRow = {
      id: INSIGHT_ID,
      _id: INSIGHT_ID.toString(),
      insightType: AIInsightType.LogErrorPattern,
      status: AIInsightStatus.FixOpened,
      telemetryServiceId: SERVICE_ID,
      serviceName: "checkout",
      evidence: {
        log: {
          serviceId: SERVICE_ID.toString(),
          kind: "Error",
          pattern: "Failed to charge card <id>",
          searchText: "Failed to charge card",
          logCount: 10000,
        },
      },
    };
    jest
      .spyOn(FixProductionTelemetry, "measureErrorLogs")
      // Baseline 7 days: 1680 occurrences (10/hr)
      .mockResolvedValueOnce({ matchedCount: 1680, totalCount: 1680 })
      // Since deploy 24h: 12 occurrences (0.5/hr = 95% drop)
      .mockResolvedValueOnce({ matchedCount: 12, totalCount: 12 });

    await FixProductionVerifier.verifyFix(
      makeFix(FixProductionCheck.LogPattern),
      runAt(24),
    );

    expect(lastVerdict()["productionStatus"]).toBe(
      FixProductionStatus.Verified,
    );
    expect(insightUpdates).toHaveLength(1);
    expect(insightUpdates[0]!["data"]).toEqual({
      status: AIInsightStatus.Resolved,
    });
  });

  test("reopens LogMissingLogging (NoTraceContext) insight on Regressed", async () => {
    insightRow = {
      id: INSIGHT_ID,
      _id: INSIGHT_ID.toString(),
      insightType: AIInsightType.LogMissingLogging,
      status: AIInsightStatus.FixOpened,
      telemetryServiceId: SERVICE_ID,
      serviceName: "checkout",
      evidence: {
        log: {
          serviceId: SERVICE_ID.toString(),
          kind: "MissingLogging",
          gap: LogLoggingGap.NoTraceContext,
          logCount: 1000,
          tracedLogCount: 0,
        },
      },
    };
    jest
      .spyOn(FixProductionTelemetry, "measureLogTraceContext")
      .mockResolvedValueOnce({ matchedCount: 0, totalCount: 1000 })
      .mockResolvedValueOnce({ matchedCount: 0, totalCount: 500 });

    await FixProductionVerifier.verifyFix(
      makeFix(FixProductionCheck.LogPattern),
      runAt(24),
    );

    expect(lastVerdict()["productionStatus"]).toBe(
      FixProductionStatus.Regressed,
    );
    expect(insightUpdates[0]!["data"]).toEqual({
      status: AIInsightStatus.ActionRequired,
    });
  });

  test("verifies LogNoisyPattern and LogMissingLogging (SilentFailures) and ErrorLogSpike", async () => {
    // 1. NoisyPattern
    insightRow = {
      id: INSIGHT_ID,
      _id: INSIGHT_ID.toString(),
      insightType: AIInsightType.LogNoisyPattern,
      status: AIInsightStatus.FixOpened,
      telemetryServiceId: SERVICE_ID,
      evidence: {
        log: {
          serviceId: SERVICE_ID.toString(),
          kind: "Noisy",
          pattern: "Healthcheck OK",
          searchText: "Healthcheck OK",
          logCount: 50000,
        },
      },
    };
    jest
      .spyOn(FixProductionTelemetry, "measureNoisyLog")
      .mockResolvedValueOnce({ matchedCount: 5000, totalCount: 10000 })
      .mockResolvedValueOnce({ matchedCount: 200, totalCount: 10000 });

    await FixProductionVerifier.verifyFix(
      makeFix(FixProductionCheck.LogPattern),
      runAt(24),
    );
    expect(lastVerdict()["productionStatus"]).toBe(
      FixProductionStatus.Verified,
    );

    // 2. SilentFailures
    updates = [];
    insightUpdates = [];
    insightRow = {
      id: INSIGHT_ID,
      _id: INSIGHT_ID.toString(),
      insightType: AIInsightType.LogMissingLogging,
      status: AIInsightStatus.FixOpened,
      telemetryServiceId: SERVICE_ID,
      evidence: {
        log: {
          serviceId: SERVICE_ID.toString(),
          kind: "MissingLogging",
          gap: LogLoggingGap.SilentFailures,
          operationName: "POST /checkout",
          logCount: 1000,
        },
      },
    };
    jest
      .spyOn(FixProductionTelemetry, "measureSilentFailures")
      .mockResolvedValueOnce({ matchedCount: 0, totalCount: 15 })
      .mockResolvedValueOnce({ matchedCount: 9, totalCount: 10 });

    await FixProductionVerifier.verifyFix(
      makeFix(FixProductionCheck.LogPattern),
      runAt(24),
    );
    expect(lastVerdict()["productionStatus"]).toBe(
      FixProductionStatus.Verified,
    );
    expect(insightUpdates[0]!["data"]).toEqual({
      status: AIInsightStatus.Resolved,
    });
  });
});

describe("MetricFixWatch end-to-end through FixProductionVerifier", () => {
  test("verifies MetricHighCardinality (Attribute) with equal 24h windows and resolves insight", async () => {
    insightRow = {
      id: INSIGHT_ID,
      _id: INSIGHT_ID.toString(),
      insightType: AIInsightType.MetricHighCardinality,
      status: AIInsightStatus.FixOpened,
      telemetryServiceId: SERVICE_ID,
      metricName: "http.server.request.duration",
      evidence: {
        metric: {
          serviceId: SERVICE_ID.toString(),
          kind: "HighCardinality",
          shape: MetricCardinalityShape.Attribute,
          metricName: "http.server.request.duration",
          attributeKey: "user.id",
        },
      },
    };
    jest.spyOn(MetricAggregationService, "getMetricShapes").mockResolvedValue([
      {
        metricName: "http.server.request.duration",
        serviceId: SERVICE_ID.toString(),
        pointType: "Histogram",
        temporality: "Delta",
        bounds: [],
        bucketCounts: [],
        countSum: 5000,
        countMax: 5000,
        minValue: 1,
        maxValue: 50,
        dataPointCount: 5000,
        overflowDataPointCount: 0,
      },
    ]);
    const cardSpy: SpyInstance<
      typeof MetricAggregationService.getMetricAttributeCardinality
    > = jest
      .spyOn(MetricAggregationService, "getMetricAttributeCardinality")
      // Baseline 24h before merge: 4000 distinct user.id values
      .mockResolvedValueOnce([
        {
          metricName: "http.server.request.duration",
          serviceId: SERVICE_ID.toString(),
          key: "user.id",
          valueCount: 4000,
          sampleValues: [],
        },
      ])
      // Most recent 24h after deploy: user.id attribute removed (empty)
      .mockResolvedValueOnce([]);

    // Run 72h after deploy: post-deploy window should be clamped to 24h (apples-to-apples!)
    await FixProductionVerifier.verifyFix(
      makeFix(FixProductionCheck.MetricHealth),
      runAt(72),
    );

    expect(lastVerdict()["productionStatus"]).toBe(
      FixProductionStatus.Verified,
    );
    expect(insightUpdates[0]!["data"]).toEqual({
      status: AIInsightStatus.Resolved,
    });

    // Verify both cardinality queries spanned exactly 24 hours.
    const baselineCall: { startTime: Date; endTime: Date } =
      cardSpy.mock.calls[0]![0];
    const postCall: { startTime: Date; endTime: Date } =
      cardSpy.mock.calls[1]![0];

    expect(
      baselineCall.endTime.getTime() - baselineCall.startTime.getTime(),
    ).toBe(24 * HOUR);
    expect(postCall.endTime.getTime() - postCall.startTime.getTime()).toBe(
      24 * HOUR,
    );
  });

  test("verifies MetricHistogramBuckets, MetricMissingRequestMetrics, and reopens MetricDrift on Regressed", async () => {
    // 1. HistogramBuckets
    insightRow = {
      id: INSIGHT_ID,
      _id: INSIGHT_ID.toString(),
      insightType: AIInsightType.MetricHistogramBuckets,
      status: AIInsightStatus.FixOpened,
      telemetryServiceId: SERVICE_ID,
      metricName: "db.query.duration",
      evidence: {
        metric: {
          serviceId: SERVICE_ID.toString(),
          kind: "HistogramBuckets",
          metricName: "db.query.duration",
          bucketProblem: MetricBucketProblem.BelowSmallestBucket,
        },
      },
    };
    jest
      .spyOn(MetricAggregationService, "getMetricShapes")
      .mockResolvedValueOnce([
        {
          metricName: "db.query.duration",
          serviceId: SERVICE_ID.toString(),
          pointType: "Histogram",
          temporality: "Delta",
          bounds: [5, 10, 50],
          bucketCounts: [960, 20, 15, 5],
          countSum: 1000,
          countMax: 100,
          minValue: 0.01,
          maxValue: 0.5,
          dataPointCount: 100,
          overflowDataPointCount: 0,
        },
      ])
      .mockResolvedValueOnce([
        {
          metricName: "db.query.duration",
          serviceId: SERVICE_ID.toString(),
          pointType: "Histogram",
          temporality: "Delta",
          bounds: [0.01, 0.05, 0.1, 0.5],
          bucketCounts: [150, 350, 300, 150, 50],
          countSum: 1000,
          countMax: 100,
          minValue: 0.005,
          maxValue: 0.8,
          dataPointCount: 100,
          overflowDataPointCount: 0,
        },
      ]);

    await FixProductionVerifier.verifyFix(
      makeFix(FixProductionCheck.MetricHealth),
      runAt(24),
    );
    expect(lastVerdict()["productionStatus"]).toBe(
      FixProductionStatus.Verified,
    );

    // 2. MissingRequestMetrics
    updates = [];
    insightUpdates = [];
    insightRow = {
      id: INSIGHT_ID,
      _id: INSIGHT_ID.toString(),
      insightType: AIInsightType.MetricMissingRequestMetrics,
      status: AIInsightStatus.FixOpened,
      telemetryServiceId: SERVICE_ID,
      evidence: {
        metric: {
          serviceId: SERVICE_ID.toString(),
          kind: "MissingRequestMetrics",
        },
      },
    };
    jest
      .spyOn(FixProductionTelemetry, "measureServiceMetrics")
      .mockResolvedValueOnce(0)
      .mockResolvedValueOnce(500);
    jest
      .spyOn(FixProductionTelemetry, "countSignals")
      .mockResolvedValue({ spans: 2000, logs: 0 });

    await FixProductionVerifier.verifyFix(
      makeFix(FixProductionCheck.MetricHealth),
      runAt(24),
    );
    expect(lastVerdict()["productionStatus"]).toBe(
      FixProductionStatus.Verified,
    );

    // 3. MetricDrift regressed -> reopens insight
    updates = [];
    insightUpdates = [];
    insightRow = {
      id: INSIGHT_ID,
      _id: INSIGHT_ID.toString(),
      insightType: AIInsightType.MetricDrift,
      status: AIInsightStatus.FixOpened,
      telemetryServiceId: SERVICE_ID,
      metricName: "jvm.memory.used",
      evidence: {
        metricDrift: {
          metricName: "jvm.memory.used",
          primaryEntityId: SERVICE_ID.toString(),
          recentWeekMean: 800,
          priorWeekMean: 400,
          relativeChangePercent: 100,
          recentSampleCount: 100,
          priorSampleCount: 100,
        },
      },
    };
    jest
      .spyOn(FixProductionTelemetry, "measureMetricMean")
      .mockResolvedValueOnce({ value: 800, sampleCount: 100 })
      .mockResolvedValueOnce({ value: 850, sampleCount: 100 });

    await FixProductionVerifier.verifyFix(
      makeFix(FixProductionCheck.MetricHealth),
      runAt(24),
    );
    expect(lastVerdict()["productionStatus"]).toBe(
      FixProductionStatus.Regressed,
    );
    expect(insightUpdates[0]!["data"]).toEqual({
      status: AIInsightStatus.ActionRequired,
    });
  });
});

describe("Trace-lane & ExceptionMissingStackTrace watches through FixProductionVerifier", () => {
  test("PerformanceFixWatch verifies TraceSlowOperation insight and resolves it", async () => {
    insightRow = {
      id: INSIGHT_ID,
      _id: INSIGHT_ID.toString(),
      insightType: AIInsightType.TraceSlowOperation,
      status: AIInsightStatus.FixOpened,
      telemetryServiceId: SERVICE_ID,
      serviceName: "checkout",
      evidence: {
        trace: {
          serviceId: SERVICE_ID.toString(),
          kind: "Slow",
          operationName: "POST /checkout",
          spanCount: 500,
        },
      },
    };
    jest
      .spyOn(FixProductionTelemetry, "measureLatency")
      .mockResolvedValueOnce({ spanCount: 1000, p99Ms: 1200 })
      .mockResolvedValueOnce({ spanCount: 500, p99Ms: 400 });

    await FixProductionVerifier.verifyFix(
      makeFix(FixProductionCheck.Performance),
      runAt(24),
    );

    expect(lastVerdict()["productionStatus"]).toBe(
      FixProductionStatus.Verified,
    );
    expect(insightUpdates[0]!["data"]).toEqual({
      status: AIInsightStatus.Resolved,
    });
  });

  test("FixProductionVerifier verifies TraceFailingOperation under Exception check and resolves insight", async () => {
    insightRow = {
      id: INSIGHT_ID,
      _id: INSIGHT_ID.toString(),
      insightType: AIInsightType.TraceFailingOperation,
      status: AIInsightStatus.FixOpened,
      telemetryServiceId: SERVICE_ID,
      serviceName: "checkout",
      evidence: {
        trace: {
          serviceId: SERVICE_ID.toString(),
          kind: "Failing",
          operationName: "POST /pay",
          spanCount: 1000,
          failedSpanCount: 200,
        },
      },
    };
    jest
      .spyOn(FixProductionTelemetry, "measureOperationFailure")
      // Baseline: 20% error rate
      .mockResolvedValueOnce({ spanCount: 1000, failedSpanCount: 200 })
      // Since deploy: 0.5% error rate
      .mockResolvedValueOnce({ spanCount: 400, failedSpanCount: 2 });

    await FixProductionVerifier.verifyFix(
      makeFix(FixProductionCheck.Exception),
      runAt(24),
    );

    expect(lastVerdict()["productionStatus"]).toBe(
      FixProductionStatus.Verified,
    );
    expect(insightUpdates[0]!["data"]).toEqual({
      status: AIInsightStatus.Resolved,
    });
  });

  test("FixProductionVerifier verifies ExceptionMissingStackTrace under Exception check and resolves insight", async () => {
    insightRow = {
      id: INSIGHT_ID,
      _id: INSIGHT_ID.toString(),
      insightType: AIInsightType.ExceptionMissingStackTrace,
      status: AIInsightStatus.FixOpened,
      telemetryServiceId: SERVICE_ID,
      serviceName: "checkout",
      evidence: {
        exceptionStackTrace: {
          serviceId: SERVICE_ID.toString(),
          exceptionCount: 5,
          occurrenceCount: 50,
          withStackTraceCount: 0,
        },
      },
    };
    jest
      .spyOn(FixProductionTelemetry, "measureServiceStackTraces")
      // Baseline: 0 of 50 had stack traces
      .mockResolvedValueOnce({ totalCount: 50, withStackTraceCount: 0 })
      // Since deploy: 12 of 12 carry stack traces
      .mockResolvedValueOnce({ totalCount: 12, withStackTraceCount: 12 });

    await FixProductionVerifier.verifyFix(
      makeFix(FixProductionCheck.Exception),
      runAt(24),
    );

    expect(lastVerdict()["productionStatus"]).toBe(
      FixProductionStatus.Verified,
    );
    expect(insightUpdates[0]!["data"]).toEqual({
      status: AIInsightStatus.Resolved,
    });
  });

  test("TelemetryFixWatch verifies TraceMissingTracing insight and resolves it", async () => {
    insightRow = {
      id: INSIGHT_ID,
      _id: INSIGHT_ID.toString(),
      insightType: AIInsightType.TraceMissingTracing,
      status: AIInsightStatus.FixOpened,
      telemetryServiceId: SERVICE_ID,
      evidence: {
        trace: {
          serviceId: SERVICE_ID.toString(),
          kind: "MissingTracing",
          gap: "NoChildSpans",
          spanCount: 1000,
        },
      },
    };
    jest.spyOn(GitHubCommits, "listPullRequestFilePatches").mockResolvedValue({
      files: [
        {
          path: "src/checkout.ts",
          patch: '+ tracer.startSpan("checkout.validateCart");\n',
        },
      ],
      isTruncated: false,
    });
    jest
      .spyOn(FixProductionTelemetry, "findTexts")
      .mockResolvedValueOnce([])
      .mockResolvedValueOnce([
        {
          text: "checkout.validateCart",
          kind: TelemetryArrivalKind.SpanName,
        },
      ]);
    jest
      .spyOn(FixProductionTelemetry, "countSignals")
      .mockResolvedValue({ spans: 500, logs: 0 });

    await FixProductionVerifier.verifyFix(
      makeFix(FixProductionCheck.Telemetry),
      runAt(24),
    );

    expect(lastVerdict()["productionStatus"]).toBe(
      FixProductionStatus.Verified,
    );
    expect(insightUpdates[0]!["data"]).toEqual({
      status: AIInsightStatus.Resolved,
    });
  });
});

describe("Pure OperationFailure & MissingStackTrace verdicts", () => {
  test("decideOperationFailureBaseline and decideOperationFailureVerdict cover all outcomes", () => {
    expect(
      decideOperationFailureBaseline({
        baseline: { spanCount: 50, failedSpanCount: 20 },
        operationName: "POST /pay",
      })?.status,
    ).toBe(FixProductionStatus.Unverifiable);

    const verified: FixProductionVerdict = decideOperationFailureVerdict({
      deployedAt: DEPLOYED_AT,
      now: runAt(24).now,
      baseline: { spanCount: 1000, failedSpanCount: 200 },
      sinceDeploy: { spanCount: 200, failedSpanCount: 4 },
      deployLabel: "version 2.3.2",
      operationName: "POST /pay",
    });
    const regressed: FixProductionVerdict = decideOperationFailureVerdict({
      deployedAt: DEPLOYED_AT,
      now: runAt(24).now,
      baseline: { spanCount: 1000, failedSpanCount: 200 },
      sinceDeploy: { spanCount: 200, failedSpanCount: 45 },
      deployLabel: "version 2.3.2",
      operationName: "POST /pay",
    });
    const unverifiable: FixProductionVerdict = decideOperationFailureVerdict({
      deployedAt: DEPLOYED_AT,
      now: runAt(7 * 24).now,
      baseline: { spanCount: 1000, failedSpanCount: 200 },
      sinceDeploy: { spanCount: 200, failedSpanCount: 30 }, // 15% vs 20% = 25% drop < 50%
      deployLabel: "version 2.3.2",
      operationName: "POST /pay",
    });

    expect(verified.status).toBe(FixProductionStatus.Verified);
    expect(regressed.status).toBe(FixProductionStatus.Regressed);
    expect(unverifiable.status).toBe(FixProductionStatus.Unverifiable);
  });

  test("decideMissingStackTraceBaseline and decideMissingStackTraceVerdict cover all outcomes", () => {
    expect(
      decideMissingStackTraceBaseline({
        baseline: { totalCount: 10, withStackTraceCount: 10 },
        serviceLabel: '"checkout"',
      })?.status,
    ).toBe(FixProductionStatus.Unverifiable);

    const verified: FixProductionVerdict = decideMissingStackTraceVerdict({
      deployedAt: DEPLOYED_AT,
      now: runAt(24).now,
      baseline: { totalCount: 20, withStackTraceCount: 0 },
      sinceDeploy: { totalCount: 5, withStackTraceCount: 5 },
      deployLabel: "version 2.3.2",
      serviceLabel: '"checkout"',
    });
    const regressed: FixProductionVerdict = decideMissingStackTraceVerdict({
      deployedAt: DEPLOYED_AT,
      now: runAt(24).now,
      baseline: { totalCount: 20, withStackTraceCount: 0 },
      sinceDeploy: { totalCount: 5, withStackTraceCount: 0 },
      deployLabel: "version 2.3.2",
      serviceLabel: '"checkout"',
    });
    const unverifiable: FixProductionVerdict = decideMissingStackTraceVerdict({
      deployedAt: DEPLOYED_AT,
      now: runAt(7 * 24).now,
      baseline: { totalCount: 20, withStackTraceCount: 0 },
      sinceDeploy: { totalCount: 0, withStackTraceCount: 0 },
      deployLabel: "version 2.3.2",
      serviceLabel: '"checkout"',
    });

    expect(verified.status).toBe(FixProductionStatus.Verified);
    expect(regressed.status).toBe(FixProductionStatus.Regressed);
    expect(unverifiable.status).toBe(FixProductionStatus.Unverifiable);
  });
});

describe("FixProductionTelemetry SQL statement builders", () => {
  const from: Date = new Date("2026-11-01T00:00:00.000Z");
  const to: Date = new Date("2026-11-08T00:00:00.000Z");

  test("new ClickHouse queries scope to projectId, retentionDate, optional version, and timeout settings", () => {
    const stackSql: string =
      FixProductionTelemetry.buildServiceStackTracesStatement({
        projectId: PROJECT_ID,
        serviceId: SERVICE_ID,
        from,
        to,
        version: "2.3.2",
      }).query;
    expect(stackSql).toContain("projectId =");
    expect(stackSql).toContain("retentionDate >= now()");
    expect(stackSql).toContain("release =");
    expect(stackSql).toContain("max_execution_time");

    const errorLogSql: string = FixProductionTelemetry.buildErrorLogsStatement({
      projectId: PROJECT_ID,
      serviceId: SERVICE_ID,
      from,
      to,
      searchText: "timeout",
      version: "2.3.2",
    }).query;
    expect(errorLogSql).toContain("projectId =");
    expect(errorLogSql).toContain("severityText IN");
    expect(errorLogSql).toContain("position(ifNull(body, '')");
    expect(errorLogSql).toContain("retentionDate >= now()");

    const traceCtxSql: string =
      FixProductionTelemetry.buildLogTraceContextStatement({
        projectId: PROJECT_ID,
        serviceId: SERVICE_ID,
        from,
        to,
      }).query;
    expect(traceCtxSql).toContain("countIf(ifNull(traceId, '') != '')");

    const explodedSql: string =
      FixProductionTelemetry.buildExplodedMetricNamesStatement({
        projectId: PROJECT_ID,
        serviceId: SERVICE_ID,
        namePattern: "job.{id}.duration",
        from,
        to,
      }).query;
    expect(explodedSql).toContain("uniqExactIf");
    expect(explodedSql).toContain("replaceRegexpAll");

    const prefixSql: string =
      FixProductionTelemetry.buildServiceMetricsStatement({
        projectId: PROJECT_ID,
        serviceId: SERVICE_ID,
        namePrefixes: ["http.server.", "rpc.server."],
        from,
        to,
      }).query;
    expect(prefixSql).toContain("startsWith(lowerUTF8(name)");

    const meanSql: string = FixProductionTelemetry.buildMetricMeanStatement({
      projectId: PROJECT_ID,
      serviceId: SERVICE_ID,
      metricName: "jvm.memory.used",
      from,
      to,
    }).query;
    expect(meanSql).toContain("avg(value)");
    expect(meanSql).toContain("value IS NOT NULL");
  });

  test("verifies ErrorLogSpike, MetricHighCardinality (Name), and MetricMissingMetrics end-to-end", async () => {
    // ErrorLogSpike
    insightRow = {
      id: INSIGHT_ID,
      _id: INSIGHT_ID.toString(),
      insightType: AIInsightType.ErrorLogSpike,
      status: AIInsightStatus.FixOpened,
      telemetryServiceId: SERVICE_ID,
      serviceName: "checkout",
      evidence: {
        logSpike: {
          recentErrorCount: 500,
          baselineHourlyAverage: 20,
          spikeMultiplier: 25,
          windowMinutes: 60,
          topServices: [],
        },
      },
    };
    jest
      .spyOn(FixProductionTelemetry, "measureErrorLogs")
      .mockResolvedValueOnce({ matchedCount: 3360, totalCount: 3360 })
      .mockResolvedValueOnce({ matchedCount: 10, totalCount: 10 });

    await FixProductionVerifier.verifyFix(
      makeFix(FixProductionCheck.LogPattern),
      runAt(24),
    );
    expect(lastVerdict()["productionStatus"]).toBe(
      FixProductionStatus.Verified,
    );

    // MetricHighCardinality (Name)
    updates = [];
    insightUpdates = [];
    insightRow = {
      id: INSIGHT_ID,
      _id: INSIGHT_ID.toString(),
      insightType: AIInsightType.MetricHighCardinality,
      status: AIInsightStatus.FixOpened,
      telemetryServiceId: SERVICE_ID,
      evidence: {
        metric: {
          serviceId: SERVICE_ID.toString(),
          kind: "HighCardinality",
          shape: MetricCardinalityShape.Name,
          namePattern: "job.{id}.duration",
          nameCount: 200,
        },
      },
    };
    jest
      .spyOn(FixProductionTelemetry, "measureExplodedMetricNames")
      .mockResolvedValueOnce({ value: 200, sampleCount: 5000 })
      .mockResolvedValueOnce({ value: 0, sampleCount: 5000 });

    await FixProductionVerifier.verifyFix(
      makeFix(FixProductionCheck.MetricHealth),
      runAt(24),
    );
    expect(lastVerdict()["productionStatus"]).toBe(
      FixProductionStatus.Verified,
    );

    // MetricMissingMetrics regressed -> reopens insight
    updates = [];
    insightUpdates = [];
    insightRow = {
      id: INSIGHT_ID,
      _id: INSIGHT_ID.toString(),
      insightType: AIInsightType.MetricMissingMetrics,
      status: AIInsightStatus.FixOpened,
      telemetryServiceId: SERVICE_ID,
      evidence: {
        metric: {
          serviceId: SERVICE_ID.toString(),
          kind: "MissingMetrics",
        },
      },
    };
    jest
      .spyOn(FixProductionTelemetry, "measureServiceMetrics")
      .mockResolvedValueOnce(0)
      .mockResolvedValueOnce(0);
    jest
      .spyOn(FixProductionTelemetry, "countSignals")
      .mockResolvedValue({ spans: 2000, logs: 0 });

    await FixProductionVerifier.verifyFix(
      makeFix(FixProductionCheck.MetricHealth),
      runAt(24),
    );
    expect(lastVerdict()["productionStatus"]).toBe(
      FixProductionStatus.Regressed,
    );
    expect(insightUpdates[0]!["data"]).toEqual({
      status: AIInsightStatus.ActionRequired,
    });
  });
});
