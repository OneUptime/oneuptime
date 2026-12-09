import { afterEach, describe, expect, test } from "@jest/globals";
import ChangeEvent from "../../../../../Models/AnalyticsModels/ChangeEvent";
import RumApplication from "../../../../../Models/DatabaseModels/RumApplication";
import ChangeEventService from "../../../../../Server/Services/ChangeEventService";
import MetricService from "../../../../../Server/Services/MetricService";
import RumApplicationService from "../../../../../Server/Services/RumApplicationService";
import { Results } from "../../../../../Server/Services/AnalyticsDatabaseService";
import { Statement } from "../../../../../Server/Utils/AnalyticsDatabase/Statement";
import RumWebVitalsRegressionDetector, {
  RUM_WEB_VITALS_MAX_INSIGHTS,
  RUM_WEB_VITALS_MIN_BASELINE_SAMPLES,
  RUM_WEB_VITALS_MIN_RECENT_SAMPLES,
  RumWebVitalRegressionDecision,
  RumWebVitalWindowRow,
} from "../../../../../Server/Utils/AI/SRE/Insights/Detectors/RumWebVitalsRegressionDetector";
import { InsightCandidate } from "../../../../../Server/Utils/AI/SRE/Insights/Types";
import AIInsightSeverity from "../../../../../Types/AI/AIInsightSeverity";
import AIInsightType from "../../../../../Types/AI/AIInsightType";
import AnalyticsTableName from "../../../../../Types/AnalyticsDatabase/AnalyticsTableName";
import { JSONObject } from "../../../../../Types/JSON";
import ObjectID from "../../../../../Types/ObjectID";
import ServiceType from "../../../../../Types/Telemetry/ServiceType";
import { ChangeEventSource } from "../../../../../Utils/Telemetry/ChangeEventFields";

const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const APP_ID: ObjectID = new ObjectID("22222222-2222-4222-8222-222222222222");
const OTHER_APP_ID: ObjectID = new ObjectID(
  "33333333-3333-4333-8333-333333333333",
);
const NOW: Date = new Date("2026-12-07T15:00:00.000Z");

function makeRow(
  overrides: Partial<RumWebVitalWindowRow> = {},
): RumWebVitalWindowRow {
  return {
    rumApplicationId: APP_ID.toString(),
    metricName: "web_vital.lcp",
    route: "/products/:id",
    routeAttribute: "app.route",
    recentP75: 4300,
    recentSampleCount: 60,
    baselineP75: 2800,
    baselineSampleCount: 400,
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
): RumApplication {
  return {
    id,
    _id: id,
    name,
    appIdentifier: name,
  } as unknown as RumApplication;
}

describe("RumWebVitalsRegressionDetector — pure evaluation matrix", () => {
  test("LCP: flags crossing into Poor (> 4000 ms) as High severity", () => {
    const decision: RumWebVitalRegressionDecision | null =
      RumWebVitalsRegressionDetector.evaluateRegression(
        makeRow({
          metricName: "web_vital.lcp",
          baselineP75: 3600,
          recentP75: 4150,
        }),
      );

    expect(decision).not.toBeNull();
    expect(decision!.isRegression).toBe(true);
    expect(decision!.crossedIntoPoor).toBe(true);
    expect(decision!.significantRegression).toBe(false);
    expect(decision!.recentRating).toBe("Poor");
    expect(decision!.baselineRating).toBe("Needs Improvement");
    expect(decision!.severity).toBe(AIInsightSeverity.High);
  });

  test("LCP: flags significant regression (>= 25% AND >= 500 ms) even before Poor threshold", () => {
    // 2000 -> 2600 (+30%, +600ms)
    const decision: RumWebVitalRegressionDecision | null =
      RumWebVitalsRegressionDetector.evaluateRegression(
        makeRow({
          metricName: "browser.largest_contentful_paint",
          baselineP75: 2000,
          recentP75: 2600,
        }),
      );

    expect(decision).not.toBeNull();
    expect(decision!.isRegression).toBe(true);
    expect(decision!.crossedIntoPoor).toBe(false);
    expect(decision!.significantRegression).toBe(true);
    expect(decision!.severity).toBe(AIInsightSeverity.Medium);
  });

  test("LCP: rejects +30% jump when absolute delta < 500 ms (sub-floor noise)", () => {
    // 1000 -> 1350 (+35%, +350ms < 500ms)
    const decision: RumWebVitalRegressionDecision | null =
      RumWebVitalsRegressionDetector.evaluateRegression(
        makeRow({
          baselineP75: 1000,
          recentP75: 1350,
        }),
      );

    expect(decision!.isRegression).toBe(false);
  });

  test("LCP: rejects chronically Poor page with tiny jitter (+100 ms / +2%)", () => {
    const decision: RumWebVitalRegressionDecision | null =
      RumWebVitalsRegressionDetector.evaluateRegression(
        makeRow({
          baselineP75: 4500,
          recentP75: 4600,
        }),
      );

    expect(decision!.isRegression).toBe(false);
  });

  test("INP: flags crossing into Poor (> 500 ms) and >= 25% + >= 100 ms regression", () => {
    const poorCross: RumWebVitalRegressionDecision | null =
      RumWebVitalsRegressionDetector.evaluateRegression(
        makeRow({
          metricName: "web_vital.inp",
          baselineP75: 440,
          recentP75: 530,
        }),
      );
    expect(poorCross!.isRegression).toBe(true);
    expect(poorCross!.crossedIntoPoor).toBe(true);
    expect(poorCross!.severity).toBe(AIInsightSeverity.High);

    const midReg: RumWebVitalRegressionDecision | null =
      RumWebVitalsRegressionDetector.evaluateRegression(
        makeRow({
          metricName: "interaction_to_next_paint",
          baselineP75: 200,
          recentP75: 310, // +55%, +110ms
        }),
      );
    expect(midReg!.isRegression).toBe(true);
    expect(midReg!.significantRegression).toBe(true);
    expect(midReg!.severity).toBe(AIInsightSeverity.High);

    const minorNoise: RumWebVitalRegressionDecision | null =
      RumWebVitalsRegressionDetector.evaluateRegression(
        makeRow({
          metricName: "web_vital.inp",
          baselineP75: 100,
          recentP75: 150, // +50% but only +50ms < 100ms
        }),
      );
    expect(minorNoise!.isRegression).toBe(false);
  });

  test("CLS: flags crossing into Poor (> 0.25) and >= 0.10 jump even from 0.00 baseline", () => {
    const zeroToShift: RumWebVitalRegressionDecision | null =
      RumWebVitalsRegressionDetector.evaluateRegression(
        makeRow({
          metricName: "web_vital.cls",
          baselineP75: 0,
          recentP75: 0.12,
        }),
      );
    expect(zeroToShift!.isRegression).toBe(true);
    expect(zeroToShift!.vitalKey).toBe("cls");
    expect(zeroToShift!.significantRegression).toBe(true);
    expect(zeroToShift!.severity).toBe(AIInsightSeverity.Medium);

    const poorShift: RumWebVitalRegressionDecision | null =
      RumWebVitalsRegressionDetector.evaluateRegression(
        makeRow({
          metricName: "web.vitals.cls",
          baselineP75: 0.2,
          recentP75: 0.28,
        }),
      );
    expect(poorShift!.isRegression).toBe(true);
    expect(poorShift!.crossedIntoPoor).toBe(true);
    expect(poorShift!.severity).toBe(AIInsightSeverity.High);

    const tinyShift: RumWebVitalRegressionDecision | null =
      RumWebVitalsRegressionDetector.evaluateRegression(
        makeRow({
          metricName: "web_vital.cls",
          baselineP75: 0.04,
          recentP75: 0.09,
        }),
      );
    expect(tinyShift!.isRegression).toBe(false);
  });

  test("enforces recent and baseline sample floors and ignores improvements or unknown metrics", () => {
    expect(
      RumWebVitalsRegressionDetector.evaluateRegression(
        makeRow({ recentSampleCount: RUM_WEB_VITALS_MIN_RECENT_SAMPLES - 1 }),
      )!.isRegression,
    ).toBe(false);

    expect(
      RumWebVitalsRegressionDetector.evaluateRegression(
        makeRow({
          baselineSampleCount: RUM_WEB_VITALS_MIN_BASELINE_SAMPLES - 1,
        }),
      )!.isRegression,
    ).toBe(false);

    // Improvement (lower LCP) must never fire.
    expect(
      RumWebVitalsRegressionDetector.evaluateRegression(
        makeRow({ baselineP75: 4500, recentP75: 2000 }),
      )!.isRegression,
    ).toBe(false);

    expect(
      RumWebVitalsRegressionDetector.evaluateRegression(
        makeRow({ metricName: "http.server.duration" }),
      ),
    ).toBeNull();
  });

  test("applies sensitivityMultiplier to both regression jump and Poor crossing hysteresis", () => {
    // 2000 -> 2600 (+30%, +600ms): triggers at 1.0x, rejected at 1.5x (needs +37.5% & +750ms).
    const row: RumWebVitalWindowRow = makeRow({
      baselineP75: 2000,
      recentP75: 2600,
    });
    expect(
      RumWebVitalsRegressionDetector.evaluateRegression(row, 1)!.isRegression,
    ).toBe(true);
    expect(
      RumWebVitalsRegressionDetector.evaluateRegression(row, 1.5)!.isRegression,
    ).toBe(false);
  });

  test("deduplicateAliases prefers canonical WebVitalDefinitions alias order per (app, vital, normalized route)", () => {
    const deduped: Array<RumWebVitalWindowRow> =
      RumWebVitalsRegressionDetector.deduplicateAliases([
        makeRow({
          metricName: "web.vitals.lcp",
          route: "/orders/123",
          recentP75: 5500,
        }),
        makeRow({
          metricName: "web_vital.lcp",
          route: "/orders/456",
          recentP75: 4200,
        }),
      ]);

    expect(deduped).toHaveLength(1);
    expect(deduped[0]!.metricName).toBe("web_vital.lcp");
    expect(deduped[0]!.recentP75).toBe(4200);
  });

  test("buildFingerprint normalizes route segments and falls back to 'app' when app-wide", () => {
    expect(
      RumWebVitalsRegressionDetector.buildFingerprint(
        APP_ID.toString(),
        "inp",
        "/items/999/details/",
      ),
    ).toBe(`rum-web-vitals:${APP_ID.toString()}:inp:/items/:id/details`);

    expect(
      RumWebVitalsRegressionDetector.buildFingerprint(
        APP_ID.toString(),
        "cls",
        undefined,
      ),
    ).toBe(`rum-web-vitals:${APP_ID.toString()}:cls:app`);
  });
});

describe("RumWebVitalsRegressionDetector.buildQueryStatement (parameterization & tenant scope)", () => {
  test("binds projectId, primaryEntityType=RealUserMonitor, app IDs, metric names, and windows safely", () => {
    const recentStart: Date = new Date("2026-12-07T14:00:00.000Z");
    const baselineStart: Date = new Date("2026-12-06T14:00:00.000Z");

    const statement: Statement =
      RumWebVitalsRegressionDetector.buildQueryStatement({
        projectId: PROJECT_ID,
        rumApplicationIds: [APP_ID],
        baselineStart,
        recentStart,
        now: NOW,
      });

    expect(statement.query).toMatch(/FROM \{p\d+:Identifier\}/);
    expect(statement.query).toContain("WHERE projectId = {");
    expect(statement.query).toContain(
      "AND assumeNotNull(primaryEntityType) = {",
    );
    expect(statement.query).toContain("quantileIf(0.75)(if(isNotNull(value)");
    expect(statement.query).not.toContain(PROJECT_ID.toString());
    expect(statement.query).not.toContain(APP_ID.toString());

    const boundValues: Array<unknown> = Object.values(statement.query_params);
    expect(boundValues).toContain(AnalyticsTableName.Metric);
    expect(boundValues).toContain(PROJECT_ID.toString());
    expect(boundValues).toContain(ServiceType.RealUserMonitor);
  });
});

describe("RumWebVitalsRegressionDetector.detect (end-to-end IO wiring & resilience)", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("short-circuits when project has no active RUM applications", async () => {
    jest.spyOn(RumApplicationService, "findBy").mockResolvedValue([]);
    const querySpy: jest.SpyInstance = jest.spyOn(
      MetricService,
      "executeQuery",
    );

    const detector: RumWebVitalsRegressionDetector =
      new RumWebVitalsRegressionDetector();
    await expect(
      detector.detect({ projectId: PROJECT_ID, now: NOW }),
    ).resolves.toEqual([]);
    expect(querySpy).not.toHaveBeenCalled();
  });

  test("emits candidates with metricName, route attribution, release correlation, and ignores foreign apps", async () => {
    jest
      .spyOn(RumApplicationService, "findBy")
      .mockResolvedValue([mockActiveApp(APP_ID, "storefront-web")]);
    jest.spyOn(MetricService, "executeQuery").mockResolvedValue(
      mockQueryResult([
        {
          rumApplicationId: APP_ID.toString(),
          metricName: "web_vital.lcp",
          route: "/products/:id",
          routeAttribute: "app.route",
          recentP75: "4450",
          recentSampleCount: "90",
          baselineP75: "2600",
          baselineSampleCount: "1200",
          recentAppVersion: "3.1.0",
          baselineAppVersion: "3.0.9",
        },
        // Lower-priority alias for the same vital/route must be deduplicated.
        {
          rumApplicationId: APP_ID.toString(),
          metricName: "web.vitals.lcp",
          route: "/products/:id",
          routeAttribute: "app.route",
          recentP75: "4800",
          recentSampleCount: "90",
          baselineP75: "2600",
          baselineSampleCount: "1200",
        },
        // App-wide CLS regression (no route attribute).
        {
          rumApplicationId: APP_ID.toString(),
          metricName: "web_vital.cls",
          route: "",
          routeAttribute: "",
          recentP75: "0.31",
          recentSampleCount: "80",
          baselineP75: "0.04",
          baselineSampleCount: "900",
        },
        // Foreign app row must be ignored.
        {
          rumApplicationId: OTHER_APP_ID.toString(),
          metricName: "web_vital.inp",
          route: "/checkout",
          routeAttribute: "app.route",
          recentP75: "900",
          recentSampleCount: "100",
          baselineP75: "150",
          baselineSampleCount: "800",
        },
      ]),
    );
    jest.spyOn(ChangeEventService, "findBy").mockResolvedValue([
      {
        id: new ObjectID("55555555-5555-4555-8555-555555555555"),
        primaryEntityId: APP_ID,
        time: new Date("2026-12-07T14:05:00.000Z"),
        eventType: "deployment",
        title: "Release storefront-web 3.1.0",
        attributes: {
          "service.version": "3.1.0",
          "oneuptime.change.source": ChangeEventSource.Api,
        },
      } as unknown as ChangeEvent,
    ]);

    const detector: RumWebVitalsRegressionDetector =
      new RumWebVitalsRegressionDetector();
    const candidates: Array<InsightCandidate> = await detector.detect({
      projectId: PROJECT_ID,
      now: NOW,
    });

    expect(candidates).toHaveLength(2);
    const lcpCandidate: InsightCandidate | undefined = candidates.find(
      (c: InsightCandidate): boolean => {
        return c.evidence.rumWebVitals?.vitalKey === "lcp";
      },
    );
    expect(lcpCandidate).toBeDefined();
    expect(lcpCandidate!.insightType).toBe(
      AIInsightType.RumWebVitalsRegression,
    );
    expect(lcpCandidate!.metricName).toBe("web_vital.lcp");
    expect(lcpCandidate!.serviceName).toBe("storefront-web");
    expect(lcpCandidate!.fingerprint).toBe(
      `rum-web-vitals:${APP_ID.toString()}:lcp:/products/:id`,
    );
    expect(
      lcpCandidate!.evidence.rumWebVitals?.releaseCorrelation,
    ).toMatchObject({
      changeTitle: "Release storefront-web 3.1.0",
      appVersion: "3.1.0",
      previousAppVersion: "3.0.9",
    });

    const clsCandidate: InsightCandidate | undefined = candidates.find(
      (c: InsightCandidate): boolean => {
        return c.evidence.rumWebVitals?.vitalKey === "cls";
      },
    );
    expect(clsCandidate).toBeDefined();
    expect(clsCandidate!.fingerprint).toBe(
      `rum-web-vitals:${APP_ID.toString()}:cls:app`,
    );
    expect(clsCandidate!.evidence.rumWebVitals?.route).toBeUndefined();
  });

  test("caps emitted regressions at RUM_WEB_VITALS_MAX_INSIGHTS", async () => {
    jest
      .spyOn(RumApplicationService, "findBy")
      .mockResolvedValue([mockActiveApp(APP_ID, "storefront-web")]);

    const rows: Array<JSONObject> = [];
    for (let i: number = 1; i <= 7; i++) {
      rows.push({
        rumApplicationId: APP_ID.toString(),
        metricName: "web_vital.lcp",
        route: `/page-${i}`,
        routeAttribute: "app.route",
        recentP75: String(4100 + i * 200),
        recentSampleCount: "50",
        baselineP75: "2000",
        baselineSampleCount: "500",
      });
    }

    jest
      .spyOn(MetricService, "executeQuery")
      .mockResolvedValue(mockQueryResult(rows));
    jest.spyOn(ChangeEventService, "findBy").mockResolvedValue([]);

    const detector: RumWebVitalsRegressionDetector =
      new RumWebVitalsRegressionDetector();
    const candidates: Array<InsightCandidate> = await detector.detect({
      projectId: PROJECT_ID,
      now: NOW,
    });

    expect(candidates).toHaveLength(RUM_WEB_VITALS_MAX_INSIGHTS);
    expect(candidates[0]!.evidence.rumWebVitals?.route).toBe("/page-7");
  });

  test("fails safely and returns [] when MetricItemV3 query throws", async () => {
    jest
      .spyOn(RumApplicationService, "findBy")
      .mockResolvedValue([mockActiveApp()]);
    jest
      .spyOn(MetricService, "executeQuery")
      .mockRejectedValue(new Error("UNKNOWN_TABLE: MetricItemV3"));

    const detector: RumWebVitalsRegressionDetector =
      new RumWebVitalsRegressionDetector();
    await expect(
      detector.detect({ projectId: PROJECT_ID, now: NOW }),
    ).resolves.toEqual([]);
  });
});
