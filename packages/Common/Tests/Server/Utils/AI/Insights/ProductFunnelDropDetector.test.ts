import { afterEach, describe, expect, test } from "@jest/globals";
import ChangeEvent from "../../../../../Models/AnalyticsModels/ChangeEvent";
import RumApplication from "../../../../../Models/DatabaseModels/RumApplication";
import RumProductAnalyticsSavedView from "../../../../../Models/DatabaseModels/RumProductAnalyticsSavedView";
import { Results } from "../../../../../Server/Services/AnalyticsDatabaseService";
import ChangeEventService from "../../../../../Server/Services/ChangeEventService";
import RumApplicationService from "../../../../../Server/Services/RumApplicationService";
import RumProductAnalyticsEventService from "../../../../../Server/Services/RumProductAnalyticsEventService";
import RumProductAnalyticsSavedViewService from "../../../../../Server/Services/RumProductAnalyticsSavedViewService";
import RumProductAnalyticsSessionService from "../../../../../Server/Services/RumProductAnalyticsSessionService";
import SpanService from "../../../../../Server/Services/SpanService";
import { Statement } from "../../../../../Server/Utils/AnalyticsDatabase/Statement";
import RumProductAnalyticsEventReadService from "../../../../../Server/Utils/RumProductAnalytics/RumProductAnalyticsEventReadService";
import ProductFunnelDropDetector, {
  FunnelStepComparisonInput,
  FunnelStepDropDecision,
  PRODUCT_FUNNEL_MAX_COMPLETION_WINDOW_MS,
  PRODUCT_FUNNEL_MAX_INSIGHTS,
  PRODUCT_FUNNEL_MIN_BASELINE_CONVERTED,
  PRODUCT_FUNNEL_MIN_ENTERED_SESSIONS,
} from "../../../../../Server/Utils/AI/SRE/Insights/Detectors/ProductFunnelDropDetector";
import { InsightCandidate } from "../../../../../Server/Utils/AI/SRE/Insights/Types";
import { ProductFunnelCorrelationEvidence } from "../../../../../Types/AI/AIInsightEvidence";
import AIInsightSeverity from "../../../../../Types/AI/AIInsightSeverity";
import AIInsightType from "../../../../../Types/AI/AIInsightType";
import AnalyticsTableName from "../../../../../Types/AnalyticsDatabase/AnalyticsTableName";
import { JSONObject } from "../../../../../Types/JSON";
import ObjectID from "../../../../../Types/ObjectID";
import { ProductAnalyticsFunnelDto } from "../../../../../Types/Rum/ProductAnalyticsEventReads";
import { ProductAnalyticsEventKind } from "../../../../../Types/Rum/ProductAnalyticsEvents";
import { ProductAnalyticsSavedViewType } from "../../../../../Types/Rum/ProductAnalyticsSavedViews";
import ServiceType from "../../../../../Types/Telemetry/ServiceType";
import { ChangeEventSource } from "../../../../../Utils/Telemetry/ChangeEventFields";

const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const APP_ID: ObjectID = new ObjectID("22222222-2222-4222-8222-222222222222");
const OTHER_APP_ID: ObjectID = new ObjectID(
  "33333333-3333-4333-8333-333333333333",
);
const SAVED_VIEW_ID: ObjectID = new ObjectID(
  "44444444-4444-4444-8444-444444444444",
);
const NOW: Date = new Date("2026-12-07T15:00:00.000Z");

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

interface FunnelStepInput {
  kind: ProductAnalyticsEventKind;
  name: string;
  people: number;
}

function makeFunnelDto(
  steps: Array<FunnelStepInput>,
): ProductAnalyticsFunnelDto {
  const first: number = steps[0]?.people || 0;
  return {
    windowMs: PRODUCT_FUNNEL_MAX_COMPLETION_WINDOW_MS,
    steps: steps.map((step: FunnelStepInput, index: number) => {
      const prev: number = index === 0 ? step.people : steps[index - 1]!.people;
      return {
        kind: step.kind,
        name: step.name,
        people: step.people,
        conversionFromStart: first > 0 ? step.people / first : 0,
        conversionFromPrevious:
          index === 0 ? 1 : prev > 0 ? step.people / prev : 0,
        droppedOff: index === 0 ? 0 : Math.max(0, prev - step.people),
        medianMsFromPrevious: index === 0 ? null : 15000,
      };
    }),
  };
}

describe("ProductFunnelDropDetector — pure step-drop and correlation logic", () => {
  test("flags >= 15pp absolute conversion drop above entered-session floor", () => {
    // 80% -> 64% (-16pp, -20% relative) triggers on >= 15pp rule
    const decision: FunnelStepDropDecision =
      ProductFunnelDropDetector.evaluateStepDrop({
        stepIndex: 1,
        fromStepKind: "page",
        fromStepName: "/cart",
        toStepKind: "page",
        toStepName: "/checkout",
        recentEntered: 100,
        recentConverted: 64,
        baselineEntered: 400,
        baselineConverted: 320,
      });

    expect(decision.isDrop).toBe(true);
    expect(decision.percentagePointDrop).toBeCloseTo(16, 4);
    expect(decision.relativeDropPercent).toBeCloseTo(20, 4);
    expect(decision.severity).toBe(AIInsightSeverity.Medium);
  });

  test("flags >= 25% relative conversion drop when absolute drop clears >= 5pp noise floor", () => {
    // 25% -> 17% (-8pp, -32% relative) triggers on >= 25% relative rule
    const decision: FunnelStepDropDecision =
      ProductFunnelDropDetector.evaluateStepDrop({
        stepIndex: 2,
        fromStepKind: "page",
        fromStepName: "/checkout",
        toStepKind: "custom",
        toStepName: "purchase",
        recentEntered: 100,
        recentConverted: 17,
        baselineEntered: 400,
        baselineConverted: 100,
      });

    expect(decision.isDrop).toBe(true);
    expect(decision.percentagePointDrop).toBeCloseTo(8, 4);
    expect(decision.relativeDropPercent).toBeCloseTo(32, 4);
  });

  test("escalates severe drops (>= 25pp or >= 40% relative) to High severity", () => {
    const decision: FunnelStepDropDecision =
      ProductFunnelDropDetector.evaluateStepDrop({
        stepIndex: 1,
        fromStepKind: "page",
        fromStepName: "/checkout",
        toStepKind: "custom",
        toStepName: "order_placed",
        recentEntered: 100,
        recentConverted: 30,
        baselineEntered: 500,
        baselineConverted: 300, // 60% -> 30% (-30pp, -50% relative)
      });

    expect(decision.isDrop).toBe(true);
    expect(decision.severity).toBe(AIInsightSeverity.High);
  });

  test("rejects drops below entered-session floor, below baseline converted floor, tiny low-rate relative noise, or conversion improvements", () => {
    expect(
      ProductFunnelDropDetector.evaluateStepDrop({
        stepIndex: 1,
        fromStepKind: "page",
        fromStepName: "/a",
        toStepKind: "page",
        toStepName: "/b",
        recentEntered: PRODUCT_FUNNEL_MIN_ENTERED_SESSIONS - 1,
        recentConverted: 5,
        baselineEntered: 200,
        baselineConverted: 160,
      }).isDrop,
    ).toBe(false);

    expect(
      ProductFunnelDropDetector.evaluateStepDrop({
        stepIndex: 1,
        fromStepKind: "page",
        fromStepName: "/a",
        toStepKind: "page",
        toStepName: "/b",
        recentEntered: 100,
        recentConverted: 10,
        baselineEntered: PRODUCT_FUNNEL_MIN_ENTERED_SESSIONS - 1,
        baselineConverted: 20,
      }).isDrop,
    ).toBe(false);

    expect(
      ProductFunnelDropDetector.evaluateStepDrop({
        stepIndex: 1,
        fromStepKind: "page",
        fromStepName: "/a",
        toStepKind: "page",
        toStepName: "/b",
        recentEntered: 100,
        recentConverted: 0,
        baselineEntered: 100,
        baselineConverted: PRODUCT_FUNNEL_MIN_BASELINE_CONVERTED - 1,
      }).isDrop,
    ).toBe(false);

    // Tiny baseline rate 3% -> 1% (-2pp < 5pp floor) suppressed as noise.
    expect(
      ProductFunnelDropDetector.evaluateStepDrop({
        stepIndex: 1,
        fromStepKind: "page",
        fromStepName: "/a",
        toStepKind: "page",
        toStepName: "/b",
        recentEntered: 300,
        recentConverted: 3,
        baselineEntered: 300,
        baselineConverted: 9,
      }).isDrop,
    ).toBe(false);

    // Improvement (40% -> 70%) must never trigger.
    expect(
      ProductFunnelDropDetector.evaluateStepDrop({
        stepIndex: 1,
        fromStepKind: "page",
        fromStepName: "/a",
        toStepKind: "page",
        toStepName: "/b",
        recentEntered: 100,
        recentConverted: 70,
        baselineEntered: 400,
        baselineConverted: 160,
      }).isDrop,
    ).toBe(false);
  });

  test("scales required conversion drop with sensitivityMultiplier", () => {
    // 60% -> 42% (-18pp, -30% relative): triggers at 1.0x, suppressed at 1.5x (needs >= 22.5pp or >= 37.5% relative)
    const input: FunnelStepComparisonInput = {
      stepIndex: 1,
      fromStepKind: "page",
      fromStepName: "/cart",
      toStepKind: "page",
      toStepName: "/checkout",
      recentEntered: 100,
      recentConverted: 42,
      baselineEntered: 400,
      baselineConverted: 240,
    };

    expect(ProductFunnelDropDetector.evaluateStepDrop(input, 1).isDrop).toBe(
      true,
    );
    expect(ProductFunnelDropDetector.evaluateStepDrop(input, 1.5).isDrop).toBe(
      false,
    );
  });

  test("evaluateCorrelation identifies client errors, slow/failing browser network spans, and releases together", () => {
    const correlation: ProductFunnelCorrelationEvidence | undefined =
      ProductFunnelDropDetector.evaluateCorrelation({
        sessionErrors: {
          rumApplicationId: APP_ID.toString(),
          recentSessions: 120,
          recentErrorSessions: 24, // 20%
          baselineSessions: 500,
          baselineErrorSessions: 10, // 2%
        },
        networkSpans: {
          rumApplicationId: APP_ID.toString(),
          recentSpans: 300,
          recentErrorSpans: 30, // 10%
          recentP95Ms: 2400,
          baselineSpans: 1500,
          baselineErrorSpans: 15, // 1%
          baselineP95Ms: 400,
        },
        release: {
          changeTitle: "Deploy checkout v4.2.0",
          appVersion: "4.2.0",
          previousAppVersion: "4.1.9",
        },
      });

    expect(correlation).toBeDefined();
    expect(correlation!.recentErrorSessionRatePercent).toBe(20);
    expect(correlation!.baselineErrorSessionRatePercent).toBe(2);
    expect(correlation!.errorRateDeltaPercentagePoints).toBe(18);
    expect(correlation!.recentNetworkP95Ms).toBe(2400);
    expect(correlation!.recentNetworkErrorRatePercent).toBe(10);
    expect(correlation!.release?.appVersion).toBe("4.2.0");
    expect(correlation!.reasons).toHaveLength(4);
  });

  test("evaluateCorrelation returns undefined when signals are normal or below sample floor", () => {
    expect(
      ProductFunnelDropDetector.evaluateCorrelation({
        sessionErrors: {
          rumApplicationId: APP_ID.toString(),
          recentSessions: 100,
          recentErrorSessions: 2,
          baselineSessions: 400,
          baselineErrorSessions: 8,
        },
        networkSpans: {
          rumApplicationId: APP_ID.toString(),
          recentSpans: 200,
          recentErrorSpans: 2,
          recentP95Ms: 350,
          baselineSpans: 800,
          baselineErrorSpans: 8,
          baselineP95Ms: 320,
        },
      }),
    ).toBeUndefined();
  });
});

describe("ProductFunnelDropDetector — ClickHouse query parameterization & tenant scope", () => {
  test("binds projectId, rumApplicationIds, and time windows as parameters in all SQL builders", () => {
    const recentStart: Date = new Date("2026-12-07T09:00:00.000Z");
    const baselineStart: Date = new Date("2026-12-06T09:00:00.000Z");

    const statements: Array<Statement> = [
      ProductFunnelDropDetector.buildInferredStepEntriesQuery({
        projectId: PROJECT_ID,
        rumApplicationIds: [APP_ID],
        baselineStart,
        recentStart,
        now: NOW,
      }),
      ProductFunnelDropDetector.buildInferredTransitionsQuery({
        projectId: PROJECT_ID,
        rumApplicationIds: [APP_ID],
        baselineStart,
        recentStart,
        now: NOW,
      }),
      ProductFunnelDropDetector.buildSessionErrorsQuery({
        projectId: PROJECT_ID,
        rumApplicationIds: [APP_ID],
        baselineStart,
        recentStart,
        now: NOW,
      }),
      ProductFunnelDropDetector.buildNetworkSpansQuery({
        projectId: PROJECT_ID,
        rumApplicationIds: [APP_ID],
        baselineStart,
        recentStart,
        now: NOW,
      }),
    ];

    for (const stmt of statements) {
      expect(stmt.query).toContain("WHERE projectId = {");
      expect(stmt.query).not.toContain(PROJECT_ID.toString());
      expect(stmt.query).not.toContain(APP_ID.toString());
      expect(Object.values(stmt.query_params)).toContain(PROJECT_ID.toString());
    }

    expect(statements[0]!.query).toMatch(/FROM \{p\d+:Identifier\}/);
    expect(Object.values(statements[0]!.query_params)).toContain(
      AnalyticsTableName.RumProductAnalyticsEvent,
    );
    expect(Object.values(statements[2]!.query_params)).toContain(
      AnalyticsTableName.RumProductAnalyticsSession,
    );
    expect(Object.values(statements[3]!.query_params)).toContain(
      AnalyticsTableName.Span,
    );
    expect(Object.values(statements[3]!.query_params)).toContain(
      ServiceType.RealUserMonitor,
    );
  });
});

describe("ProductFunnelDropDetector.detect (saved funnels, inferred flows, correlation, fail-safe)", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("evaluates saved funnels with right-censoring offset and attaches client-error, network, and deploy correlation", async () => {
    jest
      .spyOn(RumApplicationService, "findBy")
      .mockResolvedValue([mockActiveApp(APP_ID, "storefront-web")]);

    jest
      .spyOn(RumProductAnalyticsSavedViewService, "findBy")
      .mockResolvedValue([
        {
          id: SAVED_VIEW_ID,
          _id: SAVED_VIEW_ID,
          name: "Checkout Funnel",
          rumApplicationId: APP_ID,
          viewType: ProductAnalyticsSavedViewType.Funnel,
          definition: {
            steps: [
              { kind: ProductAnalyticsEventKind.Page, name: "/cart" },
              { kind: ProductAnalyticsEventKind.Page, name: "/checkout" },
              {
                kind: ProductAnalyticsEventKind.Custom,
                name: "order_completed",
              },
            ],
            windowMs: 24 * 60 * 60 * 1000,
            filters: [],
          },
        } as unknown as RumProductAnalyticsSavedView,
      ]);

    const getFunnelSpy: jest.SpyInstance = jest
      .spyOn(RumProductAnalyticsEventReadService, "getFunnel")
      // Recent window: 200 -> 160 (80%) -> 48 (30% on step 2!)
      .mockResolvedValueOnce(
        makeFunnelDto([
          { kind: ProductAnalyticsEventKind.Page, name: "/cart", people: 200 },
          {
            kind: ProductAnalyticsEventKind.Page,
            name: "/checkout",
            people: 160,
          },
          {
            kind: ProductAnalyticsEventKind.Custom,
            name: "order_completed",
            people: 48,
          },
        ]),
      )
      // Baseline window: 800 -> 640 (80%) -> 384 (60% on step 2)
      .mockResolvedValueOnce(
        makeFunnelDto([
          { kind: ProductAnalyticsEventKind.Page, name: "/cart", people: 800 },
          {
            kind: ProductAnalyticsEventKind.Page,
            name: "/checkout",
            people: 640,
          },
          {
            kind: ProductAnalyticsEventKind.Custom,
            name: "order_completed",
            people: 384,
          },
        ]),
      );

    jest
      .spyOn(RumProductAnalyticsSessionService, "executeQuery")
      .mockResolvedValue(
        mockQueryResult([
          {
            rumApplicationId: APP_ID.toString(),
            recentSessions: "200",
            recentErrorSessions: "40",
            baselineSessions: "800",
            baselineErrorSessions: "16",
            recentAppVersion: "4.3.0",
            baselineAppVersion: "4.2.9",
          },
        ]),
      );

    jest.spyOn(SpanService, "executeQuery").mockResolvedValue(
      mockQueryResult([
        {
          rumApplicationId: APP_ID.toString(),
          recentSpans: "500",
          recentErrorSpans: "60",
          recentP95Ms: "2100",
          baselineSpans: "2000",
          baselineErrorSpans: "20",
          baselineP95Ms: "350",
        },
      ]),
    );

    jest.spyOn(ChangeEventService, "findBy").mockResolvedValue([
      {
        id: new ObjectID("55555555-5555-4555-8555-555555555555"),
        primaryEntityId: APP_ID,
        time: new Date("2026-12-07T09:15:00.000Z"),
        eventType: "deployment",
        title: "Deploy storefront-web 4.3.0",
        attributes: {
          "service.version": "4.3.0",
          "oneuptime.change.source": ChangeEventSource.Api,
        },
      } as unknown as ChangeEvent,
    ]);

    const detector: ProductFunnelDropDetector = new ProductFunnelDropDetector();
    const candidates: Array<InsightCandidate> = await detector.detect({
      projectId: PROJECT_ID,
      now: NOW,
    });

    // Verify right-censoring protection: recent window ends 1h before NOW with capped 1h completion window.
    expect(getFunnelSpy).toHaveBeenCalledTimes(2);
    const recentCallArg: { windowMs: number; endTime: Date } = getFunnelSpy.mock
      .calls[0]![0] as { windowMs: number; endTime: Date };
    expect(recentCallArg.windowMs).toBe(
      PRODUCT_FUNNEL_MAX_COMPLETION_WINDOW_MS,
    );
    expect(recentCallArg.endTime.toISOString()).toBe(
      "2026-12-07T14:00:00.000Z",
    );

    expect(candidates).toHaveLength(1);
    const candidate: InsightCandidate = candidates[0]!;
    expect(candidate.insightType).toBe(AIInsightType.ProductFunnelDrop);
    expect(candidate.severity).toBe(AIInsightSeverity.High);
    expect(candidate.fingerprint).toBe(
      `product-funnel:${APP_ID.toString()}:view-${SAVED_VIEW_ID.toString()}:step-2`,
    );
    expect(candidate.evidence.productFunnel).toMatchObject({
      rumApplicationId: APP_ID.toString(),
      savedViewId: SAVED_VIEW_ID.toString(),
      funnelName: "Checkout Funnel",
      funnelSource: "saved-funnel",
      stepIndex: 2,
      fromStepName: "/checkout",
      toStepName: "order_completed",
      recentEnteredCount: 160,
      recentConvertedCount: 48,
      recentConversionRatePercent: 30,
      baselineEnteredCount: 640,
      baselineConvertedCount: 384,
      baselineConversionRatePercent: 60,
      percentagePointDrop: 30,
      relativeDropPercent: 50,
    });
    expect(candidate.evidence.productFunnel?.correlation?.reasons.length).toBe(
      4,
    );
    expect(candidate.detailMarkdown).toContain("Correlated signals");
    expect(candidate.detailMarkdown).toContain("Deploy storefront-web 4.3.0");
  });

  test("falls back to inferred product analytics transitions when an app has no saved funnels, ignoring foreign apps and capping at MAX_INSIGHTS", async () => {
    jest
      .spyOn(RumApplicationService, "findBy")
      .mockResolvedValue([mockActiveApp(APP_ID, "storefront-web")]);
    jest
      .spyOn(RumProductAnalyticsSavedViewService, "findBy")
      .mockResolvedValue([]);

    const entryRows: Array<JSONObject> = [
      {
        rumApplicationId: APP_ID.toString(),
        stepKey: "page:/pricing",
        recentEntered: "100",
        baselineEntered: "400",
      },
      {
        rumApplicationId: OTHER_APP_ID.toString(),
        stepKey: "page:/foreign",
        recentEntered: "100",
        baselineEntered: "400",
      },
    ];
    const transitionRows: Array<JSONObject> = [];
    for (let i: number = 1; i <= 7; i++) {
      transitionRows.push({
        rumApplicationId: APP_ID.toString(),
        fromStepKey: "page:/pricing",
        toStepKey: `custom:plan_${i}`,
        recentConverted: "5",
        baselineConverted: String(80 + i * 20), // 25%..55% -> 5%
      });
    }
    transitionRows.push({
      rumApplicationId: OTHER_APP_ID.toString(),
      fromStepKey: "page:/foreign",
      toStepKey: "custom:buy",
      recentConverted: "2",
      baselineConverted: "200",
    });

    jest
      .spyOn(RumProductAnalyticsEventService, "executeQuery")
      .mockResolvedValueOnce(mockQueryResult(entryRows))
      .mockResolvedValueOnce(mockQueryResult(transitionRows));

    // Correlation tables fail gracefully — insight still emits without throwing!
    jest
      .spyOn(RumProductAnalyticsSessionService, "executeQuery")
      .mockRejectedValue(new Error("UNKNOWN_TABLE"));
    jest
      .spyOn(SpanService, "executeQuery")
      .mockRejectedValue(new Error("UNKNOWN_TABLE"));
    jest.spyOn(ChangeEventService, "findBy").mockResolvedValue([]);

    const detector: ProductFunnelDropDetector = new ProductFunnelDropDetector();
    const candidates: Array<InsightCandidate> = await detector.detect({
      projectId: PROJECT_ID,
      now: NOW,
    });

    expect(candidates).toHaveLength(PRODUCT_FUNNEL_MAX_INSIGHTS);
    expect(candidates[0]!.evidence.productFunnel?.funnelSource).toBe(
      "inferred-transition",
    );
    expect(candidates[0]!.evidence.productFunnel?.toStepName).toBe("plan_7");
    for (const c of candidates) {
      expect(c.evidence.productFunnel?.rumApplicationId).toBe(
        APP_ID.toString(),
      );
    }
  });

  test("fails safely and returns [] when product analytics tables are missing or empty", async () => {
    jest
      .spyOn(RumApplicationService, "findBy")
      .mockResolvedValue([mockActiveApp()]);
    jest
      .spyOn(RumProductAnalyticsSavedViewService, "findBy")
      .mockRejectedValue(new Error("relation does not exist"));
    jest
      .spyOn(RumProductAnalyticsEventService, "executeQuery")
      .mockRejectedValue(
        new Error("UNKNOWN_TABLE: RumProductAnalyticsEventV1"),
      );

    const detector: ProductFunnelDropDetector = new ProductFunnelDropDetector();
    await expect(
      detector.detect({ projectId: PROJECT_ID, now: NOW }),
    ).resolves.toEqual([]);
  });
});
