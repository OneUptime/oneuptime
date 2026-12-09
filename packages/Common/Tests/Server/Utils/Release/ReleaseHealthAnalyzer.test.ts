import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import ChangeEventService from "../../../../Server/Services/ChangeEventService";
import ExceptionInstanceService, {
  EXCEPTION_ORIGINALS_SQL,
} from "../../../../Server/Services/ExceptionInstanceService";
import RumSessionService from "../../../../Server/Services/RumSessionService";
import SpanService from "../../../../Server/Services/SpanService";
import TelemetryExceptionService from "../../../../Server/Services/TelemetryExceptionService";
import { Statement } from "../../../../Server/Utils/AnalyticsDatabase/Statement";
import logger from "../../../../Server/Utils/Logger";
import ReleaseHealthAnalyzer, {
  DefaultReleaseHealthDataReader,
  MAX_ADOPTION_BUCKETS,
  MAX_RELEASE_HEALTH_WINDOW_HOURS,
  ReleaseChangeEventRecord,
  ReleaseExceptionMetricsRow,
  ReleaseHealthDataReader,
  ReleaseHealthQueryParams,
  ReleaseSessionBucketRow,
  ReleaseSpanBucketRow,
} from "../../../../Server/Utils/Release/ReleaseHealthAnalyzer";
import BadDataException from "../../../../Types/Exception/BadDataException";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import PositiveNumber from "../../../../Types/PositiveNumber";
import {
  ReleaseAdoptionPoint,
  ReleaseHealthSummary,
  ReleaseStatus,
} from "../../../../Types/Release/ReleaseHealth";
import {
  ChangeEventAttribute,
  ChangeEventSource,
  ChangeEventType,
} from "../../../../Utils/Telemetry/ChangeEventFields";

const PROJECT_ID: ObjectID = new ObjectID(
  "2a4c6e80-0000-4000-8000-000000000001",
);
const SERVICE_ID: ObjectID = new ObjectID(
  "2a4c6e80-0000-4000-8000-000000000002",
);
const RUM_APP_ID: ObjectID = new ObjectID(
  "2a4c6e80-0000-4000-8000-000000000003",
);

const WINDOW_START: Date = new Date("2026-10-19T10:00:00.000Z");
const WINDOW_END: Date = new Date("2026-10-19T11:00:00.000Z");
const BUCKET_15M: number = 15 * 60 * 1000;

function createMockReader(
  overrides: Partial<{
    changeEvents: Array<ReleaseChangeEventRecord>;
    spanBuckets: Array<ReleaseSpanBucketRow>;
    sessionBuckets: Array<ReleaseSessionBucketRow>;
    exceptionMetrics: ReleaseExceptionMetricsRow;
    readChangeEvents: (
      params: ReleaseHealthQueryParams,
    ) => Promise<Array<ReleaseChangeEventRecord>>;
    readSpanBuckets: (
      params: ReleaseHealthQueryParams,
    ) => Promise<Array<ReleaseSpanBucketRow>>;
    readSessionBuckets: (
      params: ReleaseHealthQueryParams,
    ) => Promise<Array<ReleaseSessionBucketRow>>;
    readExceptionMetrics: (
      params: ReleaseHealthQueryParams,
    ) => Promise<ReleaseExceptionMetricsRow>;
  }> = {},
): ReleaseHealthDataReader {
  return {
    readChangeEvents:
      overrides.readChangeEvents ||
      (async (): Promise<Array<ReleaseChangeEventRecord>> => {
        return overrides.changeEvents || [];
      }),
    readSpanBuckets:
      overrides.readSpanBuckets ||
      (async (): Promise<Array<ReleaseSpanBucketRow>> => {
        return overrides.spanBuckets || [];
      }),
    readSessionBuckets:
      overrides.readSessionBuckets ||
      (async (): Promise<Array<ReleaseSessionBucketRow>> => {
        return overrides.sessionBuckets || [];
      }),
    readExceptionMetrics:
      overrides.readExceptionMetrics ||
      (async (): Promise<ReleaseExceptionMetricsRow> => {
        return (
          overrides.exceptionMetrics || {
            unhandledExceptionCount: 0,
            newExceptionCount: 0,
          }
        );
      }),
  };
}

beforeEach(() => {
  jest.spyOn(logger, "debug").mockImplementation(() => {
    return undefined;
  });
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("ReleaseHealthAnalyzer.analyzeRelease", () => {
  test("builds a complete Healthy release summary with manifest, adoption curve, and crash-free rates", async () => {
    const t0: number = WINDOW_START.getTime();
    const reader: ReleaseHealthDataReader = createMockReader({
      changeEvents: [
        {
          id: "evt-prev",
          time: new Date("2026-10-18T10:00:00.000Z"),
          eventType: ChangeEventType.Deployment,
          title: "Deployed checkout 2.3.0",
          serviceId: SERVICE_ID.toString(),
          attributes: {
            [ChangeEventAttribute.ServiceVersion]: "2.3.0",
            [ChangeEventAttribute.CommitSha]:
              "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            [ChangeEventAttribute.Environment]: "production",
          },
        },
        {
          id: "evt-curr",
          time: new Date("2026-10-19T10:00:00.000Z"),
          eventType: ChangeEventType.Deployment,
          title: "Deployed checkout 2.3.1",
          serviceId: SERVICE_ID.toString(),
          attributes: {
            [ChangeEventAttribute.Source]: ChangeEventSource.GitHub,
            [ChangeEventAttribute.ServiceVersion]: "2.3.1",
            [ChangeEventAttribute.PreviousVersion]: "2.3.0",
            [ChangeEventAttribute.CommitSha]:
              "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
            [ChangeEventAttribute.CommitCount]: "7",
            [ChangeEventAttribute.PullRequest]: "101,102",
            [ChangeEventAttribute.Branch]: "main",
            [ChangeEventAttribute.Environment]: "production",
            [ChangeEventAttribute.RepositoryUrl]:
              "https://github.com/acme/checkout",
            [ChangeEventAttribute.ReleaseTag]: "v2.3.1",
            [ChangeEventAttribute.ReleaseUrl]:
              "https://github.com/acme/checkout/releases/tag/v2.3.1",
          },
        },
      ],
      spanBuckets: [
        {
          bucketStartMs: t0,
          releaseSpanCount: 250,
          totalSpanCount: 1000,
          releaseErrorSpanCount: 1,
        },
        {
          bucketStartMs: t0 + BUCKET_15M,
          releaseSpanCount: 600,
          totalSpanCount: 1000,
          releaseErrorSpanCount: 1,
        },
        {
          bucketStartMs: t0 + 2 * BUCKET_15M,
          releaseSpanCount: 950,
          totalSpanCount: 1000,
          releaseErrorSpanCount: 2,
        },
        {
          bucketStartMs: t0 + 3 * BUCKET_15M,
          releaseSpanCount: 1000,
          totalSpanCount: 1000,
          releaseErrorSpanCount: 1,
        },
      ],
      sessionBuckets: [
        {
          bucketStartMs: t0,
          releaseSessionCount: 20,
          totalSessionCount: 100,
          releaseCrashedSessionCount: 0,
        },
        {
          bucketStartMs: t0 + BUCKET_15M,
          releaseSessionCount: 55,
          totalSessionCount: 100,
          releaseCrashedSessionCount: 0,
        },
        {
          bucketStartMs: t0 + 2 * BUCKET_15M,
          releaseSessionCount: 92,
          totalSessionCount: 100,
          releaseCrashedSessionCount: 1,
        },
        {
          bucketStartMs: t0 + 3 * BUCKET_15M,
          releaseSessionCount: 98,
          totalSessionCount: 100,
          releaseCrashedSessionCount: 0,
        },
      ],
      exceptionMetrics: {
        unhandledExceptionCount: 1,
        newExceptionCount: 0,
      },
    });

    const summary: ReleaseHealthSummary =
      await ReleaseHealthAnalyzer.analyzeRelease({
        projectId: PROJECT_ID,
        version: "2.3.1",
        serviceId: SERVICE_ID,
        rumApplicationId: RUM_APP_ID,
        environment: "production",
        windowStart: WINDOW_START,
        windowEnd: WINDOW_END,
        bucketSizeInMinutes: 15,
        reader,
      });

    expect(summary.status).toBe(ReleaseStatus.Healthy);
    expect(summary.isRolledBack).toBe(false);
    expect(summary.adoptionPercentage).toBe(98);
    expect(summary.adoptionCurve.points).toHaveLength(4);
    expect(
      summary.adoptionCurve.points.map((point: ReleaseAdoptionPoint) => {
        return point.adoptionPercentage;
      }),
    ).toEqual([20, 55, 92, 98]);
    expect(summary.adoptionCurve.currentAdoptionPercentage).toBe(98);
    expect(summary.adoptionCurve.peakAdoptionPercentage).toBe(98);
    expect(summary.spanAdoptionPercentage).toBe(70);
    expect(summary.sessionAdoptionPercentage).toBe(66.25);

    expect(summary.crashFreeMetrics).toEqual({
      totalSessions: 265,
      crashedSessions: 1,
      crashFreeSessionRate: 99.62,
      totalRequests: 2800,
      errorRequests: 5,
      crashFreeRequestRate: 99.82,
      unhandledExceptionCount: 1,
      newExceptionCount: 0,
    });

    expect(summary.manifest).toEqual({
      version: "2.3.1",
      previousVersion: "2.3.0",
      commitSha: "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
      previousCommitSha: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
      commitCount: 7,
      pullRequestNumbers: [101, 102],
      branch: "main",
      repositoryUrl: "https://github.com/acme/checkout",
      environment: "production",
      deployedAt: new Date("2026-10-19T10:00:00.000Z"),
      source: ChangeEventSource.GitHub,
      releaseTag: "v2.3.1",
      releaseUrl: "https://github.com/acme/checkout/releases/tag/v2.3.1",
    });
  });

  test("derives RollingOut when adoption is still ramping up and crash-free rates are healthy", async () => {
    const t0: number = WINDOW_START.getTime();
    const reader: ReleaseHealthDataReader = createMockReader({
      spanBuckets: [
        {
          bucketStartMs: t0,
          releaseSpanCount: 100,
          totalSpanCount: 1000,
          releaseErrorSpanCount: 0,
        },
        {
          bucketStartMs: t0 + BUCKET_15M,
          releaseSpanCount: 350,
          totalSpanCount: 1000,
          releaseErrorSpanCount: 1,
        },
      ],
    });

    const summary: ReleaseHealthSummary =
      await ReleaseHealthAnalyzer.analyzeRelease({
        projectId: PROJECT_ID,
        version: "2.4.0",
        windowStart: WINDOW_START,
        windowEnd: new Date(t0 + 2 * BUCKET_15M),
        bucketSizeInMinutes: 15,
        reader,
      });

    expect(summary.status).toBe(ReleaseStatus.RollingOut);
    expect(summary.adoptionPercentage).toBe(35);
    expect(summary.crashFreeMetrics.crashFreeSessionRate).toBeNull();
    expect(summary.crashFreeMetrics.crashFreeRequestRate).toBe(99.78);
  });

  test("derives Degraded when crash-free request rate drops or exceptions spike", async () => {
    const t0: number = WINDOW_START.getTime();
    const reader: ReleaseHealthDataReader = createMockReader({
      spanBuckets: [
        {
          bucketStartMs: t0,
          releaseSpanCount: 500,
          totalSpanCount: 500,
          releaseErrorSpanCount: 40,
        },
      ],
      exceptionMetrics: {
        unhandledExceptionCount: 18,
        newExceptionCount: 4,
      },
    });

    const summary: ReleaseHealthSummary =
      await ReleaseHealthAnalyzer.analyzeRelease({
        projectId: PROJECT_ID,
        version: "2.5.0",
        windowStart: WINDOW_START,
        windowEnd: new Date(t0 + BUCKET_15M),
        bucketSizeInMinutes: 15,
        reader,
      });

    expect(summary.status).toBe(ReleaseStatus.Degraded);
    expect(summary.crashFreeMetrics.crashFreeRequestRate).toBe(92);
    expect(summary.healthReasons.length).toBe(3);
  });

  test("derives RolledBack when a subsequent rollback ChangeEvent supersedes the release", async () => {
    const rollbackTime: Date = new Date("2026-10-19T10:35:00.000Z");
    const reader: ReleaseHealthDataReader = createMockReader({
      changeEvents: [
        {
          id: "evt-deploy",
          time: new Date("2026-10-19T10:00:00.000Z"),
          eventType: ChangeEventType.Deployment,
          title: "Deployed checkout 3.0.0",
          attributes: {
            [ChangeEventAttribute.ServiceVersion]: "3.0.0",
            [ChangeEventAttribute.PreviousVersion]: "2.9.0",
          },
        },
        {
          id: "evt-rollback",
          time: rollbackTime,
          eventType: ChangeEventType.Rollback,
          title: "Rolled back checkout to 2.9.0",
          attributes: {
            [ChangeEventAttribute.ServiceVersion]: "2.9.0",
            [ChangeEventAttribute.PreviousVersion]: "3.0.0",
            [ChangeEventAttribute.IsRollback]: "true",
          },
        },
      ],
      spanBuckets: [
        {
          bucketStartMs: WINDOW_START.getTime(),
          releaseSpanCount: 100,
          totalSpanCount: 100,
          releaseErrorSpanCount: 0,
        },
      ],
    });

    const summary: ReleaseHealthSummary =
      await ReleaseHealthAnalyzer.analyzeRelease({
        projectId: PROJECT_ID,
        version: "3.0.0",
        windowStart: WINDOW_START,
        windowEnd: WINDOW_END,
        reader,
      });

    expect(summary.status).toBe(ReleaseStatus.RolledBack);
    expect(summary.isRolledBack).toBe(true);
    expect(summary.rolledBackAt).toEqual(rollbackTime);
    expect(summary.rolledBackToVersion).toBe("2.9.0");
  });

  test("does not mark a release RolledBack when it was re-deployed after an earlier rollback", async () => {
    const reader: ReleaseHealthDataReader = createMockReader({
      changeEvents: [
        {
          id: "evt-1",
          time: new Date("2026-10-19T08:00:00.000Z"),
          eventType: ChangeEventType.Deployment,
          title: "Deployed 3.0.0",
          attributes: { [ChangeEventAttribute.ServiceVersion]: "3.0.0" },
        },
        {
          id: "evt-2",
          time: new Date("2026-10-19T08:30:00.000Z"),
          eventType: ChangeEventType.Rollback,
          title: "Rolled back to 2.9.0",
          attributes: {
            [ChangeEventAttribute.ServiceVersion]: "2.9.0",
            [ChangeEventAttribute.PreviousVersion]: "3.0.0",
            [ChangeEventAttribute.IsRollback]: "true",
          },
        },
        {
          id: "evt-3",
          time: new Date("2026-10-19T10:00:00.000Z"),
          eventType: ChangeEventType.Deployment,
          title: "Re-deployed 3.0.0",
          attributes: {
            [ChangeEventAttribute.ServiceVersion]: "3.0.0",
            [ChangeEventAttribute.PreviousVersion]: "2.9.0",
          },
        },
      ],
      spanBuckets: [
        {
          bucketStartMs: WINDOW_START.getTime(),
          releaseSpanCount: 1000,
          totalSpanCount: 1000,
          releaseErrorSpanCount: 0,
        },
      ],
    });

    const summary: ReleaseHealthSummary =
      await ReleaseHealthAnalyzer.analyzeRelease({
        projectId: PROJECT_ID,
        version: "3.0.0",
        windowStart: WINDOW_START,
        windowEnd: WINDOW_END,
        reader,
      });

    expect(summary.isRolledBack).toBe(false);
    expect(summary.status).toBe(ReleaseStatus.Healthy);
  });

  test("degrades gracefully when RUM sessions, spans, or exception readers fail", async () => {
    const t0: number = WINDOW_START.getTime();
    const reader: ReleaseHealthDataReader = createMockReader({
      readChangeEvents: async () => {
        throw new Error("ChangeEvent table unavailable");
      },
      readSpanBuckets: async () => {
        return [
          {
            bucketStartMs: t0,
            releaseSpanCount: 95,
            totalSpanCount: 100,
            releaseErrorSpanCount: 0,
          },
        ];
      },
      readSessionBuckets: async () => {
        throw new Error("RUM disabled");
      },
      readExceptionMetrics: async () => {
        throw new Error("Postgres timeout");
      },
    });

    const summary: ReleaseHealthSummary =
      await ReleaseHealthAnalyzer.analyzeRelease({
        projectId: PROJECT_ID,
        version: "4.0.0",
        windowStart: WINDOW_START,
        windowEnd: new Date(t0 + BUCKET_15M),
        bucketSizeInMinutes: 15,
        reader,
      });

    expect(summary.status).toBe(ReleaseStatus.Healthy);
    expect(summary.adoptionPercentage).toBe(95);
    expect(summary.crashFreeMetrics.crashFreeSessionRate).toBeNull();
    expect(summary.crashFreeMetrics.crashFreeRequestRate).toBe(100);
    expect(summary.crashFreeMetrics.unhandledExceptionCount).toBe(0);
    expect(summary.crashFreeMetrics.newExceptionCount).toBe(0);
    expect(summary.manifest.version).toBe("4.0.0");
    expect(summary.manifest.pullRequestNumbers).toEqual([]);
  });

  test("propagates reader errors when gracefulDegradation is false", async () => {
    const reader: ReleaseHealthDataReader = createMockReader({
      readSpanBuckets: async () => {
        throw new Error("ClickHouse unreachable");
      },
    });

    await expect(
      ReleaseHealthAnalyzer.analyzeRelease({
        projectId: PROJECT_ID,
        version: "4.0.0",
        windowStart: WINDOW_START,
        windowEnd: WINDOW_END,
        reader,
        gracefulDegradation: false,
      }),
    ).rejects.toThrow("ClickHouse unreachable");
  });

  test("rejects blank release version", async () => {
    await expect(
      ReleaseHealthAnalyzer.analyzeRelease({
        projectId: PROJECT_ID,
        version: "   ",
        reader: createMockReader(),
      }),
    ).rejects.toThrow(BadDataException);
  });

  test("bounds oversized windows and bucket counts", async () => {
    const capturedParams: Array<ReleaseHealthQueryParams> = [];
    const reader: ReleaseHealthDataReader = createMockReader({
      readSpanBuckets: async (params: ReleaseHealthQueryParams) => {
        capturedParams.push(params);
        return [];
      },
    });

    const veryOldStart: Date = new Date(
      WINDOW_END.getTime() - 30 * 24 * 60 * 60 * 1000,
    );

    const summary: ReleaseHealthSummary =
      await ReleaseHealthAnalyzer.analyzeRelease({
        projectId: PROJECT_ID,
        version: "5.0.0",
        windowStart: veryOldStart,
        windowEnd: WINDOW_END,
        bucketSizeInMinutes: 1,
        reader,
      });

    expect(capturedParams).toHaveLength(1);
    const spanHours: number =
      (summary.windowEnd.getTime() - summary.windowStart.getTime()) /
      (60 * 60 * 1000);
    expect(spanHours).toBeLessThanOrEqual(MAX_RELEASE_HEALTH_WINDOW_HOURS);
    expect(summary.adoptionCurve.points.length).toBeLessThanOrEqual(
      MAX_ADOPTION_BUCKETS,
    );
  });
});

describe("ReleaseHealthAnalyzer ClickHouse SQL builders", () => {
  const maliciousVersion: string = "v1.0.0'; DROP TABLE SpanV2; --";
  const maliciousEnv: string = "prod' OR '1'='1";

  const params: ReleaseHealthQueryParams = {
    projectId: PROJECT_ID,
    version: maliciousVersion,
    serviceId: SERVICE_ID,
    rumApplicationId: RUM_APP_ID,
    environment: maliciousEnv,
    windowStart: WINDOW_START,
    windowEnd: WINDOW_END,
    bucketSizeInMinutes: 15,
  };

  test("parameterizes untrusted inputs and pins tenant + retention on every ClickHouse statement", () => {
    const statements: Array<Statement> = [
      ReleaseHealthAnalyzer.buildChangeEventsStatement(params),
      ReleaseHealthAnalyzer.buildSpanBucketsStatement(params),
      ReleaseHealthAnalyzer.buildSessionBucketsStatement(params),
      ReleaseHealthAnalyzer.buildUnhandledExceptionsStatement(params),
    ];

    for (const statement of statements) {
      expect(statement.query).toContain("projectId = ");
      expect(statement.query).toContain("retentionDate >= now()");
      expect(statement.query).not.toContain("DROP TABLE");
      expect(statement.query).not.toContain("OR '1'='1");
      expect(Object.values(statement.query_params)).toContain(
        PROJECT_ID.toString(),
      );
    }
  });

  test("Span statement filters entry spans and resource.service.version", () => {
    const query: string =
      ReleaseHealthAnalyzer.buildSpanBucketsStatement(params).query;

    expect(query).toContain("isEntrySpan = 1");
    expect(query).toContain("statusCode = ");
    expect(query).toContain("primaryEntityId = ");
    expect(query).toContain("GROUP BY bucketStartSec");
  });

  test("RumSession statement collapses ReplacingMergeTree rows with argMax(..., version)", () => {
    const query: string =
      ReleaseHealthAnalyzer.buildSessionBucketsStatement(params).query;

    expect(query).toContain("argMax(");
    expect(query).toContain("GROUP BY projectId, rumApplicationId, sessionId");
    expect(query).toContain("rumApplicationId = ");
  });

  test("ExceptionInstance statement excludes duplicate crash reports and counts escaped exceptions", () => {
    const query: string =
      ReleaseHealthAnalyzer.buildUnhandledExceptionsStatement(params).query;

    expect(query).toContain("countIf(escaped = 1)");
    expect(query).toContain(EXCEPTION_ORIGINALS_SQL);
    expect(query).toContain("primaryEntityId = ");
    expect(query).toContain("environment = ");
  });
});

describe("DefaultReleaseHealthDataReader", () => {
  test("reads and maps rows from ClickHouse services and Postgres TelemetryExceptionService", async () => {
    const mockJsonResult: (rows: Array<JSONObject>) => {
      json: () => Promise<{ data: Array<JSONObject> }>;
    } = (rows: Array<JSONObject>) => {
      return {
        json: async (): Promise<{ data: Array<JSONObject> }> => {
          return { data: rows };
        },
      };
    };

    jest.spyOn(ChangeEventService, "executeQuery").mockResolvedValue(
      mockJsonResult([
        {
          _id: "chg-1",
          primaryEntityId: SERVICE_ID.toString(),
          time: "2026-10-19 10:00:00.000000000",
          eventType: "deployment",
          title: "Deploy 6.0.0",
          description: "Release 6.0.0",
          attributes: {
            "service.version": "6.0.0",
            "vcs.ref.head.revision": "abcdef1234567890",
            "vcs.change.id": "77",
          },
        },
      ]) as never,
    );

    jest.spyOn(SpanService, "executeQuery").mockResolvedValue(
      mockJsonResult([
        {
          bucketStartSec: Math.floor(WINDOW_START.getTime() / 1000),
          releaseSpanCount: "200",
          totalSpanCount: "200",
          releaseErrorSpanCount: "1",
        },
      ]) as never,
    );

    jest.spyOn(RumSessionService, "executeQuery").mockResolvedValue(
      mockJsonResult([
        {
          bucketStartSec: Math.floor(WINDOW_START.getTime() / 1000),
          releaseSessionCount: "50",
          totalSessionCount: "50",
          releaseCrashedSessionCount: "0",
        },
      ]) as never,
    );

    jest
      .spyOn(ExceptionInstanceService, "executeQuery")
      .mockResolvedValue(
        mockJsonResult([{ unhandledExceptionCount: "2" }]) as never,
      );

    const countBySpy: jest.SpyInstance = jest
      .spyOn(TelemetryExceptionService, "countBy")
      .mockResolvedValue(new PositiveNumber(1));

    const summary: ReleaseHealthSummary =
      await ReleaseHealthAnalyzer.analyzeRelease({
        projectId: PROJECT_ID,
        version: "6.0.0",
        serviceId: SERVICE_ID,
        rumApplicationId: RUM_APP_ID,
        environment: "production",
        windowStart: WINDOW_START,
        windowEnd: new Date(WINDOW_START.getTime() + BUCKET_15M),
        bucketSizeInMinutes: 15,
        reader: new DefaultReleaseHealthDataReader(),
      });

    expect(summary.status).toBe(ReleaseStatus.Healthy);
    expect(summary.manifest.commitSha).toBe("abcdef1234567890");
    expect(summary.manifest.pullRequestNumbers).toEqual([77]);
    expect(summary.crashFreeMetrics).toEqual({
      totalSessions: 50,
      crashedSessions: 0,
      crashFreeSessionRate: 100,
      totalRequests: 200,
      errorRequests: 1,
      crashFreeRequestRate: 99.5,
      unhandledExceptionCount: 2,
      newExceptionCount: 1,
    });
    expect(countBySpy).toHaveBeenCalledWith(
      expect.objectContaining({
        query: expect.objectContaining({
          projectId: PROJECT_ID,
          firstSeenInRelease: "6.0.0",
          primaryEntityId: SERVICE_ID,
          environment: "production",
        }),
      }),
    );
  });
});
