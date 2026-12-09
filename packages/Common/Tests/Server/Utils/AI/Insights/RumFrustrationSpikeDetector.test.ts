import { afterEach, describe, expect, test } from "@jest/globals";
import ChangeEvent from "../../../../../Models/AnalyticsModels/ChangeEvent";
import RumApplication from "../../../../../Models/DatabaseModels/RumApplication";
import ChangeEventService from "../../../../../Server/Services/ChangeEventService";
import RumApplicationService from "../../../../../Server/Services/RumApplicationService";
import RumSessionService from "../../../../../Server/Services/RumSessionService";
import { Results } from "../../../../../Server/Services/AnalyticsDatabaseService";
import { Statement as ClickhouseStatement } from "../../../../../Server/Utils/AnalyticsDatabase/Statement";
import RumFrustrationSpikeDetector, {
  RUM_FRUSTRATION_MAX_INSIGHTS,
  RUM_FRUSTRATION_MIN_BASELINE_SESSIONS,
  RUM_FRUSTRATION_MIN_RECENT_EVENTS,
  RUM_FRUSTRATION_MIN_RECENT_SESSIONS,
  RumFrustrationRouteRow,
  RumFrustrationSpikeDecision,
} from "../../../../../Server/Utils/AI/SRE/Insights/Detectors/RumFrustrationSpikeDetector";
import { normalizeRumRouteForFingerprint } from "../../../../../Server/Utils/AI/SRE/Insights/Detectors/RumUxHelpers";
import { InsightCandidate } from "../../../../../Server/Utils/AI/SRE/Insights/Types";
import AIInsightSeverity from "../../../../../Types/AI/AIInsightSeverity";
import AIInsightType from "../../../../../Types/AI/AIInsightType";
import AnalyticsTableName from "../../../../../Types/AnalyticsDatabase/AnalyticsTableName";
import { JSONObject } from "../../../../../Types/JSON";
import ObjectID from "../../../../../Types/ObjectID";
import {
  ChangeEventAttribute,
  ChangeEventSource,
} from "../../../../../Utils/Telemetry/ChangeEventFields";

const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const APP_ID: ObjectID = new ObjectID("22222222-2222-4222-8222-222222222222");
const OTHER_APP_ID: ObjectID = new ObjectID(
  "33333333-3333-4333-8333-333333333333",
);
const NOW: Date = new Date("2026-12-07T15:00:00.000Z");

function makeRow(
  overrides: Partial<RumFrustrationRouteRow> = {},
): RumFrustrationRouteRow {
  return {
    rumApplicationId: APP_ID.toString(),
    route: "/checkout",
    recentSessions: 100,
    recentFrustratedSessions: 20,
    recentSignals: {
      rageClicks: 24,
      deadClicks: 2,
      errorClicks: 0,
      refreshRage: 0,
      customFrustrationSignals: 0,
    },
    baselineSessions: 1000,
    baselineFrustratedSessions: 40,
    baselineSignals: {
      rageClicks: 40,
      deadClicks: 10,
      errorClicks: 0,
      refreshRage: 0,
      customFrustrationSignals: 0,
    },
    ...overrides,
  };
}

function mockQueryResult(rows: Array<JSONObject>): Results {
  return {
    json: () => {
      return Promise.resolve({ data: rows });
    },
  } as unknown as Results;
}

function mockActiveApp(
  id: ObjectID = APP_ID,
  name: string = "storefront-web",
  appIdentifier: string = "storefront-web",
): RumApplication {
  return {
    id,
    _id: id,
    name,
    appIdentifier,
  } as unknown as RumApplication;
}

describe("RumFrustrationSpikeDetector — pure route normalization & fingerprints", () => {
  test("collapses numeric IDs, UUIDs, long hex IDs, query strings, and trailing slashes into one stable fingerprint", () => {
    const base: string = RumFrustrationSpikeDetector.buildFingerprint(
      APP_ID.toString(),
      "/orders/12345/payment/",
    );
    const otherNum: string = RumFrustrationSpikeDetector.buildFingerprint(
      APP_ID.toString(),
      "/orders/98765/payment?tab=card#top",
    );
    const uuidRoute: string = RumFrustrationSpikeDetector.buildFingerprint(
      APP_ID.toString(),
      "/orders/550e8400-e29b-41d4-a716-446655440000/payment",
    );
    const hexRoute: string = RumFrustrationSpikeDetector.buildFingerprint(
      APP_ID.toString(),
      "/orders/abcdef0123456789abcdef01/payment",
    );

    expect(base).toBe(
      `rum-frustration:${APP_ID.toString()}:/orders/:id/payment`,
    );
    expect(otherNum).toBe(base);
    expect(uuidRoute).toBe(base);
    expect(hexRoute).toBe(base);
  });

  test("preserves hash-router paths and normalizes full URLs", () => {
    expect(
      normalizeRumRouteForFingerprint(
        "https://shop.example.com/#/orders/42?x=1",
      ),
    ).toBe("/orders/:id");
    expect(normalizeRumRouteForFingerprint("")).toBe("/");
  });
});

describe("RumFrustrationSpikeDetector.evaluateRouteSpike (pure decision matrix)", () => {
  test("flags rage-click spike >= 3x per-session baseline above noise floors", () => {
    // recent rage rate = 24/100 = 0.24, baseline rage rate = 40/1000 = 0.04 => 6.0x (High)
    const decision: RumFrustrationSpikeDecision =
      RumFrustrationSpikeDetector.evaluateRouteSpike(makeRow());

    expect(decision.isSpike).toBe(true);
    expect(decision.dominantSignal).toBe("rageClick");
    expect(decision.spikeMultiplier).toBeCloseTo(6, 5);
    expect(decision.severity).toBe(AIInsightSeverity.High);
  });

  test("flags Medium severity for 3x-5.9x spike below high frustrated-session rate", () => {
    // recent rage rate = 12/100 = 0.12, baseline rage rate = 40/1000 = 0.04 => 3.0x
    const decision: RumFrustrationSpikeDecision =
      RumFrustrationSpikeDetector.evaluateRouteSpike(
        makeRow({
          recentFrustratedSessions: 10,
          recentSignals: {
            rageClicks: 12,
            deadClicks: 0,
            errorClicks: 0,
            refreshRage: 0,
            customFrustrationSignals: 0,
          },
        }),
      );

    expect(decision.isSpike).toBe(true);
    expect(decision.dominantSignal).toBe("rageClick");
    expect(decision.spikeMultiplier).toBeCloseTo(3, 5);
    expect(decision.severity).toBe(AIInsightSeverity.Medium);
  });

  test("detects isolated error-click spike even when high dead-click baseline masks total multiplier", () => {
    /*
     * Baseline has heavy deadClicks (0.50/session) and 0 errorClicks.
     * Recent has deadClicks 0.50/session + 10 errorClicks in 50 sessions (0.20/session).
     * Total only moves 0.50 -> 0.70 (1.4x), yet errorClicks jumped 20x against 0.01 floor!
     */
    const decision: RumFrustrationSpikeDecision =
      RumFrustrationSpikeDetector.evaluateRouteSpike(
        makeRow({
          recentSessions: 50,
          recentFrustratedSessions: 10,
          recentSignals: {
            rageClicks: 0,
            deadClicks: 25,
            errorClicks: 10,
            refreshRage: 0,
            customFrustrationSignals: 0,
          },
          baselineSessions: 500,
          baselineFrustratedSessions: 100,
          baselineSignals: {
            rageClicks: 0,
            deadClicks: 250,
            errorClicks: 0,
            refreshRage: 0,
            customFrustrationSignals: 0,
          },
        }),
      );

    expect(decision.isSpike).toBe(true);
    expect(decision.dominantSignal).toBe("errorClick");
    expect(decision.spikeMultiplier).toBeCloseTo(20, 5);
    expect(decision.severity).toBe(AIInsightSeverity.High);
  });

  test("detects dead-click spike on zero baseline without dividing by zero", () => {
    // 6 dead clicks in 40 sessions = 0.15/session vs 0.01 floor => 15x
    const decision: RumFrustrationSpikeDecision =
      RumFrustrationSpikeDetector.evaluateRouteSpike(
        makeRow({
          recentSessions: 40,
          recentFrustratedSessions: 6,
          recentSignals: {
            rageClicks: 0,
            deadClicks: 6,
            errorClicks: 0,
            refreshRage: 0,
            customFrustrationSignals: 0,
          },
          baselineSessions: 200,
          baselineFrustratedSessions: 0,
          baselineSignals: {
            rageClicks: 0,
            deadClicks: 0,
            errorClicks: 0,
            refreshRage: 0,
            customFrustrationSignals: 0,
          },
        }),
      );

    expect(decision.isSpike).toBe(true);
    expect(decision.dominantSignal).toBe("deadClick");
    expect(Number.isFinite(decision.spikeMultiplier)).toBe(true);
    expect(decision.spikeMultiplier).toBeCloseTo(15, 5);
  });

  test("suppresses tiny noise on zero baseline for very high traffic (rate floor protection)", () => {
    // 5 rage clicks across 1000 sessions = 0.005/session < 0.03 (3x * 0.01 floor)
    const decision: RumFrustrationSpikeDecision =
      RumFrustrationSpikeDetector.evaluateRouteSpike(
        makeRow({
          recentSessions: 1000,
          recentFrustratedSessions: 5,
          recentSignals: {
            rageClicks: 5,
            deadClicks: 0,
            errorClicks: 0,
            refreshRage: 0,
            customFrustrationSignals: 0,
          },
          baselineSessions: 5000,
          baselineFrustratedSessions: 0,
          baselineSignals: {
            rageClicks: 0,
            deadClicks: 0,
            errorClicks: 0,
            refreshRage: 0,
            customFrustrationSignals: 0,
          },
        }),
      );

    expect(decision.isSpike).toBe(false);
  });

  test("enforces minimum recent session, baseline session, and frustration event floors", () => {
    expect(
      RumFrustrationSpikeDetector.evaluateRouteSpike(
        makeRow({ recentSessions: RUM_FRUSTRATION_MIN_RECENT_SESSIONS - 1 }),
      ).isSpike,
    ).toBe(false);

    expect(
      RumFrustrationSpikeDetector.evaluateRouteSpike(
        makeRow({
          baselineSessions: RUM_FRUSTRATION_MIN_BASELINE_SESSIONS - 1,
        }),
      ).isSpike,
    ).toBe(false);

    expect(
      RumFrustrationSpikeDetector.evaluateRouteSpike(
        makeRow({
          recentSignals: {
            rageClicks: RUM_FRUSTRATION_MIN_RECENT_EVENTS - 1,
            deadClicks: 0,
            errorClicks: 0,
            refreshRage: 0,
            customFrustrationSignals: 0,
          },
        }),
      ).isSpike,
    ).toBe(false);
  });

  test("scales required multiplier cleanly with sensitivityMultiplier and ignores invalid multipliers", () => {
    // 4.0x spike: passes at 1.0x (threshold 3.0x), rejected at 1.5x (threshold 4.5x)
    const row: RumFrustrationRouteRow = makeRow({
      recentSessions: 100,
      recentFrustratedSessions: 14,
      recentSignals: {
        rageClicks: 16,
        deadClicks: 0,
        errorClicks: 0,
        refreshRage: 0,
        customFrustrationSignals: 0,
      },
      baselineSessions: 1000,
      baselineSignals: {
        rageClicks: 40,
        deadClicks: 0,
        errorClicks: 0,
        refreshRage: 0,
        customFrustrationSignals: 0,
      },
    });

    expect(RumFrustrationSpikeDetector.evaluateRouteSpike(row, 1).isSpike).toBe(
      true,
    );
    expect(
      RumFrustrationSpikeDetector.evaluateRouteSpike(row, 1.5).isSpike,
    ).toBe(false);
    expect(
      RumFrustrationSpikeDetector.evaluateRouteSpike(row, Number.NaN).isSpike,
    ).toBe(true);
    expect(
      RumFrustrationSpikeDetector.evaluateRouteSpike(row, 0.5).isSpike,
    ).toBe(true);
  });
});

describe("RumFrustrationSpikeDetector.buildQueryStatement (parameterization & tenant scope)", () => {
  test("binds projectId, rumApplicationIds, windows, and floors as ClickHouse parameters without raw interpolation", () => {
    const recentStart: Date = new Date("2026-12-07T14:00:00.000Z");
    const baselineStart: Date = new Date("2026-12-06T14:00:00.000Z");

    const statement: ClickhouseStatement =
      RumFrustrationSpikeDetector.buildQueryStatement({
        projectId: PROJECT_ID,
        rumApplicationIds: [APP_ID],
        baselineStart,
        recentStart,
        now: NOW,
      });

    expect(statement.query).toMatch(/FROM \{p\d+:Identifier\}/);
    expect(statement.query).toContain("WHERE projectId = {");
    expect(statement.query).toContain("AND rumApplicationId IN (");
    expect(statement.query).toContain("retentionDate >= today()");
    // SQL expressions must be rendered inline, never bound as ClickHouse Identifiers.
    expect(statement.query).toContain("arrayMap(rawRoute -> if(");
    expect(statement.query).toContain("argMax(multiIf(");
    // IDs must be bound in query_params, never interpolated directly into SQL text.
    expect(statement.query).not.toContain(PROJECT_ID.toString());
    expect(statement.query).not.toContain(APP_ID.toString());

    const boundValues: Array<unknown> = Object.values(statement.query_params);
    expect(boundValues).toContain(AnalyticsTableName.RumSession);
    expect(boundValues).toContain(PROJECT_ID.toString());
  });
});

describe("RumFrustrationSpikeDetector.detect (end-to-end IO wiring & resilience)", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("short-circuits with zero ClickHouse queries when project has no active RUM applications", async () => {
    jest.spyOn(RumApplicationService, "findBy").mockResolvedValue([]);
    const querySpy: jest.SpyInstance = jest.spyOn(
      RumSessionService,
      "executeQuery",
    );

    const detector: RumFrustrationSpikeDetector =
      new RumFrustrationSpikeDetector();
    const candidates: Array<InsightCandidate> = await detector.detect({
      projectId: PROJECT_ID,
      now: NOW,
    });

    expect(candidates).toEqual([]);
    expect(querySpy).not.toHaveBeenCalled();
  });

  test("emits structured candidate with release correlation, custom signal attribution, and ignores foreign app rows", async () => {
    jest
      .spyOn(RumApplicationService, "findBy")
      .mockResolvedValue([mockActiveApp(APP_ID, "storefront-web")]);
    jest.spyOn(RumSessionService, "executeQuery").mockResolvedValue(
      mockQueryResult([
        {
          rumApplicationId: APP_ID.toString(),
          route: "/checkout/12345",
          recentSessions: "80",
          recentFrustratedSessions: "24",
          recentRageClicks: "30",
          recentDeadClicks: "4",
          recentErrorClicks: "2",
          recentRefreshRage: "0",
          recentCustomFrustration: "0",
          baselineSessions: "800",
          baselineFrustratedSessions: "20",
          baselineRageClicks: "24",
          baselineDeadClicks: "10",
          baselineErrorClicks: "4",
          baselineRefreshRage: "0",
          baselineCustomFrustration: "0",
          elementOrSignal: "Submit Payment",
          recentAppVersion: "2.5.0",
          baselineAppVersion: "2.4.9",
          sampleSessionIds: ["sess-aaa", "sess-bbb"],
        },
        // Duplicate normalized route (/checkout/99999) should dedupe to single fingerprint.
        {
          rumApplicationId: APP_ID.toString(),
          route: "/checkout/99999",
          recentSessions: "40",
          recentFrustratedSessions: "10",
          recentRageClicks: "10",
          recentDeadClicks: "0",
          recentErrorClicks: "0",
          recentRefreshRage: "0",
          recentCustomFrustration: "0",
          baselineSessions: "400",
          baselineFrustratedSessions: "10",
          baselineRageClicks: "10",
          baselineDeadClicks: "0",
          baselineErrorClicks: "0",
          baselineRefreshRage: "0",
          baselineCustomFrustration: "0",
        },
        // Row for another tenant/unowned app must be dropped.
        {
          rumApplicationId: OTHER_APP_ID.toString(),
          route: "/foreign",
          recentSessions: "100",
          recentFrustratedSessions: "50",
          recentRageClicks: "80",
          recentDeadClicks: "0",
          recentErrorClicks: "0",
          recentRefreshRage: "0",
          recentCustomFrustration: "0",
          baselineSessions: "1000",
          baselineFrustratedSessions: "10",
          baselineRageClicks: "10",
          baselineDeadClicks: "0",
          baselineErrorClicks: "0",
          baselineRefreshRage: "0",
          baselineCustomFrustration: "0",
        },
      ]),
    );
    jest.spyOn(ChangeEventService, "findBy").mockResolvedValue([
      {
        id: new ObjectID("44444444-4444-4444-8444-444444444444"),
        primaryEntityId: APP_ID,
        time: new Date("2026-12-07T14:10:00.000Z"),
        eventType: "deployment",
        title: "Deploy storefront-web 2.5.0",
        attributes: {
          "service.version": "2.5.0",
          "oneuptime.change.previous_version": "2.4.9",
          [ChangeEventAttribute.CommitSha]: "a1b2c3d4e5f60718293a",
          "oneuptime.change.source": ChangeEventSource.Api,
        },
      } as unknown as ChangeEvent,
    ]);

    const detector: RumFrustrationSpikeDetector =
      new RumFrustrationSpikeDetector();
    const candidates: Array<InsightCandidate> = await detector.detect({
      projectId: PROJECT_ID,
      now: NOW,
    });

    expect(candidates).toHaveLength(1);
    const candidate: InsightCandidate = candidates[0]!;
    expect(candidate.insightType).toBe(AIInsightType.RumFrustrationSpike);
    expect(candidate.fingerprint).toBe(
      `rum-frustration:${APP_ID.toString()}:/checkout/:id`,
    );
    expect(candidate.severity).toBe(AIInsightSeverity.High);
    expect(candidate.serviceName).toBe("storefront-web");
    expect(candidate.telemetryServiceId).toBeUndefined();
    expect(candidate.evidence.rumFrustration).toMatchObject({
      rumApplicationId: APP_ID.toString(),
      rumApplicationName: "storefront-web",
      route: "/checkout/12345",
      elementOrSignal: "Submit Payment",
      dominantSignal: "rageClick",
      recentSessionCount: 80,
      recentFrustratedSessionCount: 24,
      baselineSessionCount: 800,
      sampleSessionIds: ["sess-aaa", "sess-bbb"],
      releaseCorrelation: {
        changeTitle: "Deploy storefront-web 2.5.0",
        appVersion: "2.5.0",
        previousAppVersion: "2.4.9",
        commitSha: "a1b2c3d",
      },
    });
    expect(candidate.detailMarkdown).toContain("Deploy storefront-web 2.5.0");
    expect(candidate.detailMarkdown).toContain("Submit Payment");
  });

  test("caps emitted candidates at RUM_FRUSTRATION_MAX_INSIGHTS ranked deterministically", async () => {
    jest
      .spyOn(RumApplicationService, "findBy")
      .mockResolvedValue([mockActiveApp(APP_ID, "storefront-web")]);

    const manyRows: Array<JSONObject> = [];
    for (let i: number = 1; i <= 8; i++) {
      manyRows.push({
        rumApplicationId: APP_ID.toString(),
        route: `/step-${i}`,
        recentSessions: "50",
        recentFrustratedSessions: String(5 + i),
        recentRageClicks: String(10 + i * 2),
        recentDeadClicks: "0",
        recentErrorClicks: "0",
        recentRefreshRage: "0",
        recentCustomFrustration: "0",
        baselineSessions: "500",
        baselineFrustratedSessions: "10",
        baselineRageClicks: "10",
        baselineDeadClicks: "0",
        baselineErrorClicks: "0",
        baselineRefreshRage: "0",
        baselineCustomFrustration: "0",
      });
    }

    jest
      .spyOn(RumSessionService, "executeQuery")
      .mockResolvedValue(mockQueryResult(manyRows));
    jest.spyOn(ChangeEventService, "findBy").mockResolvedValue([]);

    const detector: RumFrustrationSpikeDetector =
      new RumFrustrationSpikeDetector();
    const candidates: Array<InsightCandidate> = await detector.detect({
      projectId: PROJECT_ID,
      now: NOW,
    });

    expect(candidates).toHaveLength(RUM_FRUSTRATION_MAX_INSIGHTS);
    // Highest multiplier route (/step-8) ranks first.
    expect(candidates[0]!.evidence.rumFrustration?.route).toBe("/step-8");
  });

  test("fails safely and returns [] when RumSessionV1 table is missing or ClickHouse rejects", async () => {
    jest
      .spyOn(RumApplicationService, "findBy")
      .mockResolvedValue([mockActiveApp()]);
    jest
      .spyOn(RumSessionService, "executeQuery")
      .mockRejectedValue(
        new Error("UNKNOWN_TABLE: Table default.RumSessionV1 does not exist"),
      );

    const detector: RumFrustrationSpikeDetector =
      new RumFrustrationSpikeDetector();
    await expect(
      detector.detect({ projectId: PROJECT_ID, now: NOW }),
    ).resolves.toEqual([]);
  });

  test("fails safely when ChangeEventService rejects during release correlation", async () => {
    jest
      .spyOn(RumApplicationService, "findBy")
      .mockResolvedValue([mockActiveApp()]);
    jest.spyOn(RumSessionService, "executeQuery").mockResolvedValue(
      mockQueryResult([
        {
          rumApplicationId: APP_ID.toString(),
          route: "/cart",
          recentSessions: "50",
          recentFrustratedSessions: "15",
          recentRageClicks: "20",
          recentDeadClicks: "0",
          recentErrorClicks: "0",
          recentRefreshRage: "0",
          recentCustomFrustration: "0",
          baselineSessions: "500",
          baselineFrustratedSessions: "10",
          baselineRageClicks: "10",
          baselineDeadClicks: "0",
          baselineErrorClicks: "0",
          baselineRefreshRage: "0",
          baselineCustomFrustration: "0",
        },
      ]),
    );
    jest
      .spyOn(ChangeEventService, "findBy")
      .mockRejectedValue(new Error("UNKNOWN_TABLE: ChangeEventV1"));

    const detector: RumFrustrationSpikeDetector =
      new RumFrustrationSpikeDetector();
    const candidates: Array<InsightCandidate> = await detector.detect({
      projectId: PROJECT_ID,
      now: NOW,
    });

    expect(candidates).toHaveLength(1);
    expect(
      candidates[0]!.evidence.rumFrustration?.releaseCorrelation,
    ).toBeUndefined();
  });
});
