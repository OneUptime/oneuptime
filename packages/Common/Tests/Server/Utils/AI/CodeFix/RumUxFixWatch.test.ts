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
import AIInsight from "../../../../../Models/DatabaseModels/AIInsight";
import AIRun from "../../../../../Models/DatabaseModels/AIRun";
import RumProductAnalyticsSavedView from "../../../../../Models/DatabaseModels/RumProductAnalyticsSavedView";
import AIAgentDataAPI from "../../../../../Server/API/AIAgentDataAPI";
import AIAgentTaskPullRequestService from "../../../../../Server/Services/AIAgentTaskPullRequestService";
import AIInsightService from "../../../../../Server/Services/AIInsightService";
import AIRunService from "../../../../../Server/Services/AIRunService";
import ChangeEventService from "../../../../../Server/Services/ChangeEventService";
import MetricService from "../../../../../Server/Services/MetricService";
import RumProductAnalyticsEventService from "../../../../../Server/Services/RumProductAnalyticsEventService";
import RumProductAnalyticsSavedViewService from "../../../../../Server/Services/RumProductAnalyticsSavedViewService";
import RumSessionService from "../../../../../Server/Services/RumSessionService";
import { Statement } from "../../../../../Server/Utils/AnalyticsDatabase/Statement";
import FixProductionSideEffectGuard from "../../../../../Server/Utils/AI/CodeFix/FixProductionSideEffectGuard";
import FixProductionVerifier, {
  VerifierRun,
} from "../../../../../Server/Utils/AI/CodeFix/FixProductionVerifier";
import { RUM_UX_FIX_THRESHOLDS } from "../../../../../Server/Utils/AI/CodeFix/RumUxFixVerdict";
import RumUxFixWatch from "../../../../../Server/Utils/AI/CodeFix/RumUxFixWatch";
import GitHubUtil from "../../../../../Server/Utils/CodeRepository/GitHub/GitHub";
import GitHubInstallationBinding from "../../../../../Server/Utils/CodeRepository/GitHub/GitHubInstallationBinding";
import RumProductAnalyticsEventReadService from "../../../../../Server/Utils/RumProductAnalytics/RumProductAnalyticsEventReadService";
import ExceptionStackFrameEnricher from "../../../../../Server/Utils/Telemetry/ExceptionStackFrameEnricher";
import AIInsightStatus from "../../../../../Types/AI/AIInsightStatus";
import AIInsightType from "../../../../../Types/AI/AIInsightType";
import { RumUxFixTaskContext } from "../../../../../Types/AI/CodeFixTaskContext";
import CodeFixTaskType from "../../../../../Types/AI/CodeFixTaskType";
import {
  RumUxFixBaseline,
  RumUxFixKind,
} from "../../../../../Types/AI/FixProductionBaseline";
import FixProductionCheck from "../../../../../Types/AI/FixProductionCheck";
import FixProductionStatus from "../../../../../Types/AI/FixProductionStatus";
import PullRequestState from "../../../../../Types/CodeRepository/PullRequestState";
import { JSONObject } from "../../../../../Types/JSON";
import ObjectID from "../../../../../Types/ObjectID";
import { ProductAnalyticsEventKind } from "../../../../../Types/Rum/ProductAnalyticsEvents";

const PROJECT_ID: ObjectID = new ObjectID(
  "9f1a0b50-0000-4000-8000-000000000001",
);
const RUM_APP_ID: ObjectID = new ObjectID(
  "9f1a0b50-0000-4000-8000-000000000002",
);
const INSIGHT_ID: ObjectID = new ObjectID(
  "9f1a0b50-0000-4000-8000-000000000003",
);
const RUN_ID: ObjectID = new ObjectID("9f1a0b50-0000-4000-8000-000000000004");
const FIX_ID: ObjectID = new ObjectID("9f1a0b50-0000-4000-8000-000000000005");
const SAVED_VIEW_ID: ObjectID = new ObjectID(
  "9f1a0b50-0000-4000-8000-000000000006",
);
const FIX_SHA: string = "1a2b3c4d5e6f7a8b9c0d1e2f3a4b5c6d7e8f9a0b";

const MERGED_AT: Date = new Date("2026-11-10T10:00:00.000Z");
const DEPLOYED_AT: Date = new Date("2026-11-10T11:00:00.000Z");
const HOUR_MS: number = 60 * 60 * 1000;
const GRACE_MS: number = RUM_UX_FIX_THRESHOLDS.rolloutGraceMinutes * 60 * 1000;

function runAtHoursAfterDeploy(hours: number): VerifierRun {
  return {
    now: new Date(DEPLOYED_AT.getTime() + GRACE_MS + hours * HOUR_MS),
    tokens: new Map<string, string | null>(),
    failedCompares: new Set<string>(),
  };
}

function makeQueryResult(rows: Array<JSONObject>): {
  json: () => Promise<{ data: Array<JSONObject> }>;
} {
  return {
    json: async (): Promise<{ data: Array<JSONObject> }> => {
      return { data: rows };
    },
  };
}

function makeFix(
  overrides: Record<string, unknown> = {},
): AIAgentTaskPullRequest {
  return {
    id: FIX_ID,
    _id: FIX_ID.toString(),
    projectId: PROJECT_ID,
    aiRunId: RUN_ID,
    pullRequestState: PullRequestState.Merged,
    mergeCommitSha: FIX_SHA,
    mergedAt: MERGED_AT,
    productionCheck: FixProductionCheck.RumUx,
    productionStatus: FixProductionStatus.AwaitingDeploy,
    productionStatusAt: MERGED_AT,
    productionSummary: "Merged. Waiting for deploy.",
    repoOrganizationName: "acme",
    repoName: "storefront-web",
    codeRepository: {
      _id: "9f1a0b50-0000-4000-8000-000000000009",
      projectId: PROJECT_ID,
      organizationName: "acme",
      repositoryName: "storefront-web",
      gitHubAppInstallationId: "1234",
    },
    ...overrides,
  } as unknown as AIAgentTaskPullRequest;
}

describe("RumUxFixWatch", () => {
  let prUpdates: Array<JSONObject>;
  let insightUpdates: Array<JSONObject>;
  let insightRow: AIInsight | null;
  let aiRunRow: AIRun | null;

  beforeEach(() => {
    prUpdates = [];
    insightUpdates = [];
    insightRow = null;
    aiRunRow = {
      id: RUN_ID,
      _id: RUN_ID.toString(),
      projectId: PROJECT_ID,
      codeFixTaskType: CodeFixTaskType.FixRumUx,
      triggeredByAiInsightId: INSIGHT_ID,
    } as unknown as AIRun;

    FixProductionVerifier.forgetCompares();

    jest.spyOn(AIRunService, "findOneById").mockImplementation((async () => {
      return aiRunRow;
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
        prUpdates.push(data);
      }) as never);
    jest.spyOn(ChangeEventService, "findBy").mockResolvedValue([
      {
        _id: ObjectID.generate().toString(),
        time: DEPLOYED_AT,
        primaryEntityId: RUM_APP_ID,
        attributes: {
          "vcs.ref.head.revision": FIX_SHA,
          "service.version": "2.4.0",
          "oneuptime.change.source": "api",
        },
      },
    ] as never);
    jest
      .spyOn(GitHubUtil, "getInstallationAccessToken")
      .mockResolvedValue({ token: "tok", expiresAt: new Date() });
    jest
      .spyOn(GitHubInstallationBinding, "isRepositoryInstallationBound")
      .mockResolvedValue(true);
    // Default side-effect guard passes target verdict through unchanged.
    jest
      .spyOn(FixProductionSideEffectGuard, "guardVerdict")
      .mockImplementation(
        async (
          input: Parameters<
            typeof FixProductionSideEffectGuard.guardVerdict
          >[0],
        ) => {
          return input.verdict;
        },
      );
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("FixProductionVerifier dispatches FixProductionCheck.RumUx to RumUxFixWatch.verify", async () => {
    const spy: SpyInstance<typeof RumUxFixWatch.verify> = jest
      .spyOn(RumUxFixWatch, "verify")
      .mockResolvedValue(undefined);
    const pr: AIAgentTaskPullRequest = makeFix();
    const run: VerifierRun = runAtHoursAfterDeploy(24);

    await FixProductionVerifier.verifyFix(pr, run);

    expect(spy).toHaveBeenCalledWith(pr, run);
  });

  test("Frustration fix: captures baseline, verifies post-deploy drop (>=40%), and resolves originating RumFrustrationSpike insight", async () => {
    insightRow = {
      id: INSIGHT_ID,
      _id: INSIGHT_ID.toString(),
      status: AIInsightStatus.ActionRequired,
      insightType: AIInsightType.RumFrustrationSpike,
      evidence: {
        rumFrustration: {
          rumApplicationId: RUM_APP_ID.toString(),
          rumApplicationName: "storefront-web",
          route: "/checkout",
          dominantSignal: "rageClick",
          elementOrSignal: "button#pay-now",
          windowStartTime: "2026-11-10T09:00:00.000Z",
          windowEndTime: "2026-11-10T10:00:00.000Z",
          baselineStartTime: "2026-11-09T09:00:00.000Z",
          baselineEndTime: "2026-11-10T09:00:00.000Z",
          recentSessionCount: 100,
          recentFrustratedSessionCount: 40,
          recentFrustrationEventCount: 60,
          recentFrustrationRatePerSession: 0.6,
          recentSignals: {
            rageClicks: 50,
            deadClicks: 5,
            errorClicks: 5,
            refreshRage: 0,
            customFrustrationSignals: 0,
          },
          baselineSessionCount: 500,
          baselineFrustratedSessionCount: 10,
          baselineFrustrationEventCount: 15,
          baselineFrustrationRatePerSession: 0.03,
          baselineSignals: {
            rageClicks: 10,
            deadClicks: 3,
            errorClicks: 2,
            refreshRage: 0,
            customFrustrationSignals: 0,
          },
          spikeMultiplier: 20,
        },
      },
    } as unknown as AIInsight;

    // 1st call: pre-merge baseline; 2nd call: version probe; 3rd call: post-deploy measure.
    jest
      .spyOn(RumSessionService, "executeQuery")
      .mockResolvedValueOnce(
        makeQueryResult([
          { route: "/checkout", sessionCount: 200, frustrationEventCount: 100 }, // 0.50/session
          { route: "/other", sessionCount: 300, frustrationEventCount: 0 },
        ]) as never,
      )
      .mockResolvedValueOnce(makeQueryResult([{ cnt: 12 }]) as never)
      .mockResolvedValueOnce(
        makeQueryResult([
          { route: "/checkout/", sessionCount: 250, frustrationEventCount: 25 }, // 0.10/session (80% drop)
        ]) as never,
      );

    const pr: AIAgentTaskPullRequest = makeFix();
    await RumUxFixWatch.verify(pr, runAtHoursAfterDeploy(24));

    expect(pr.productionBaseline?.rumUx).toMatchObject({
      kind: RumUxFixKind.Frustration,
      rumApplicationId: RUM_APP_ID.toString(),
      route: "/checkout",
      baselineFrustrationRate: 0.5,
      baselineSampleCount: 200,
      insightId: INSIGHT_ID.toString(),
    });
    expect(pr.productionStatus).toBe(FixProductionStatus.Verified);
    expect(pr.productionSummary).toContain("0.50/session");
    expect(pr.productionSummary).toContain("0.10/session");
    expect(insightUpdates).toEqual([
      expect.objectContaining({
        id: INSIGHT_ID,
        data: { status: AIInsightStatus.Resolved },
      }),
    ]);
  });

  test("Frustration fix: reopens originating insight when post-deploy frustration stays elevated", async () => {
    insightRow = {
      id: INSIGHT_ID,
      _id: INSIGHT_ID.toString(),
      status: AIInsightStatus.Resolved,
      insightType: AIInsightType.RumFrustrationSpike,
    } as unknown as AIInsight;

    const baseline: RumUxFixBaseline = {
      kind: RumUxFixKind.Frustration,
      rumApplicationId: RUM_APP_ID.toString(),
      rumApplicationName: "storefront-web",
      route: "/checkout",
      insightId: INSIGHT_ID.toString(),
      baselineFrustrationRate: 0.5,
      baselineSampleCount: 200,
      from: "2026-11-09T10:00:00.000Z",
      to: MERGED_AT.toISOString(),
    };

    // Version probe returns 0 -> falls back to rollout-grace window without version filter.
    jest
      .spyOn(RumSessionService, "executeQuery")
      .mockResolvedValueOnce(makeQueryResult([{ cnt: 0 }]) as never)
      .mockResolvedValueOnce(
        makeQueryResult([
          { route: "/checkout", sessionCount: 150, frustrationEventCount: 90 }, // 0.60/session
        ]) as never,
      );

    const pr: AIAgentTaskPullRequest = makeFix({
      deployedAt: DEPLOYED_AT,
      deployedVersion: "2.4.0",
      deployedCommitSha: FIX_SHA,
      productionStatus: FixProductionStatus.Watching,
      productionBaseline: { rumUx: baseline },
    });

    await RumUxFixWatch.verify(pr, runAtHoursAfterDeploy(24));

    expect(pr.productionStatus).toBe(FixProductionStatus.Regressed);
    expect(insightUpdates).toEqual([
      expect.objectContaining({
        id: INSIGHT_ID,
        data: { status: AIInsightStatus.ActionRequired },
      }),
    ]);
  });

  test("Side-effect guardrail downgrading Verified -> Regressed settles Regressed and reopens originating RUM insight", async () => {
    insightRow = {
      id: INSIGHT_ID,
      _id: INSIGHT_ID.toString(),
      status: AIInsightStatus.Resolved,
      insightType: AIInsightType.RumWebVitalsRegression,
    } as unknown as AIInsight;

    const baseline: RumUxFixBaseline = {
      kind: RumUxFixKind.WebVitals,
      rumApplicationId: RUM_APP_ID.toString(),
      rumApplicationName: "storefront-web",
      route: "/home",
      vitalKey: "lcp",
      vitalName: "web_vital.lcp",
      insightId: INSIGHT_ID.toString(),
      baselineP75: 4600,
      baselineSampleCount: 300,
      from: "2026-11-09T10:00:00.000Z",
      to: MERGED_AT.toISOString(),
    };

    jest
      .spyOn(MetricService, "executeQuery")
      .mockResolvedValueOnce(makeQueryResult([{ cnt: 5 }]) as never)
      .mockResolvedValueOnce(
        makeQueryResult([{ p75: 2200, sampleCount: 250 }]) as never,
      );

    const guardSpy: SpyInstance<
      typeof FixProductionSideEffectGuard.guardVerdict
    > = jest
      .spyOn(FixProductionSideEffectGuard, "guardVerdict")
      .mockResolvedValue({
        status: FixProductionStatus.Regressed,
        summary:
          "Target p75 LCP improved, but collateral regressions occurred after deploy: new TypeError exception spike.",
        sideEffectRegressed: true,
        sideEffectReasons: ["new TypeError exception spike"],
      });

    const pr: AIAgentTaskPullRequest = makeFix({
      deployedAt: DEPLOYED_AT,
      deployedVersion: "2.4.0",
      deployedCommitSha: FIX_SHA,
      productionStatus: FixProductionStatus.Watching,
      productionBaseline: { rumUx: baseline },
    });

    await RumUxFixWatch.verify(pr, runAtHoursAfterDeploy(24));

    expect(guardSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        projectId: PROJECT_ID,
        serviceId: RUM_APP_ID,
        verdict: expect.objectContaining({
          status: FixProductionStatus.Verified,
        }),
      }),
    );
    expect(pr.productionStatus).toBe(FixProductionStatus.Regressed);
    expect(pr.productionSummary).toContain("collateral regressions");
    // Reopens insight instead of resolving it!
    expect(insightUpdates).toEqual([
      expect.objectContaining({
        id: INSIGHT_ID,
        data: { status: AIInsightStatus.ActionRequired },
      }),
    ]);
  });

  test("Web Vitals fix (INP): verifies post-deploy p75 drop out of Poor and resolves insight", async () => {
    insightRow = {
      id: INSIGHT_ID,
      _id: INSIGHT_ID.toString(),
      status: AIInsightStatus.ActionRequired,
      insightType: AIInsightType.RumWebVitalsRegression,
      evidence: {
        rumWebVitals: {
          rumApplicationId: RUM_APP_ID.toString(),
          rumApplicationName: "storefront-web",
          vitalKey: "inp",
          vitalLabel: "Interaction to Next Paint",
          metricName: "web_vital.inp",
          unit: "ms",
          route: "/search",
          windowStartTime: "2026-11-10T09:00:00.000Z",
          windowEndTime: "2026-11-10T10:00:00.000Z",
          baselineStartTime: "2026-11-09T09:00:00.000Z",
          baselineEndTime: "2026-11-10T09:00:00.000Z",
          recentP75: 620,
          baselineP75: 180,
          recentSampleCount: 150,
          baselineSampleCount: 1200,
          absoluteDelta: 440,
          relativeChangePercent: 244.4,
          recentRating: "Poor",
          baselineRating: "Good",
          reasons: ["crossed into Poor"],
        },
      },
    } as unknown as AIInsight;

    jest
      .spyOn(MetricService, "executeQuery")
      .mockResolvedValueOnce(
        makeQueryResult([{ p75: 610, sampleCount: 180 }]) as never,
      )
      .mockResolvedValueOnce(makeQueryResult([{ cnt: 8 }]) as never)
      .mockResolvedValueOnce(
        makeQueryResult([{ p75: 240, sampleCount: 220 }]) as never,
      );

    const pr: AIAgentTaskPullRequest = makeFix();
    await RumUxFixWatch.verify(pr, runAtHoursAfterDeploy(24));

    expect(pr.productionBaseline?.rumUx).toMatchObject({
      kind: RumUxFixKind.WebVitals,
      vitalKey: "inp",
      vitalName: "web_vital.inp",
      baselineP75: 610,
      baselineSampleCount: 180,
    });
    expect(pr.productionStatus).toBe(FixProductionStatus.Verified);
    expect(insightUpdates).toEqual([
      expect.objectContaining({
        id: INSIGHT_ID,
        data: { status: AIInsightStatus.Resolved },
      }),
    ]);
  });

  test("Funnel fix (saved funnel): evaluates saved view via RumProductAnalyticsEventReadService and verifies recovery", async () => {
    insightRow = {
      id: INSIGHT_ID,
      _id: INSIGHT_ID.toString(),
      status: AIInsightStatus.ActionRequired,
      insightType: AIInsightType.ProductFunnelDrop,
      evidence: {
        productFunnel: {
          rumApplicationId: RUM_APP_ID.toString(),
          rumApplicationName: "storefront-web",
          savedViewId: SAVED_VIEW_ID.toString(),
          funnelName: "Checkout Funnel",
          funnelSource: "saved-funnel",
          stepIndex: 1,
          fromStepKind: ProductAnalyticsEventKind.Page,
          fromStepName: "/cart",
          toStepKind: ProductAnalyticsEventKind.Page,
          toStepName: "/checkout/success",
          windowStartTime: "2026-11-10T04:00:00.000Z",
          windowEndTime: "2026-11-10T10:00:00.000Z",
          baselineStartTime: "2026-11-09T04:00:00.000Z",
          baselineEndTime: "2026-11-10T04:00:00.000Z",
          recentEnteredCount: 200,
          recentConvertedCount: 90,
          recentConversionRatePercent: 45,
          baselineEnteredCount: 800,
          baselineConvertedCount: 600,
          baselineConversionRatePercent: 75,
          percentagePointDrop: 30,
          relativeDropPercent: 40,
        },
      },
    } as unknown as AIInsight;

    jest
      .spyOn(RumProductAnalyticsSavedViewService, "findOneBy")
      .mockResolvedValue({
        _id: SAVED_VIEW_ID.toString(),
        definition: {
          windowMs: 60 * 60 * 1000, // 1h valid funnel completion window
          steps: [
            { kind: ProductAnalyticsEventKind.Page, name: "/cart" },
            { kind: ProductAnalyticsEventKind.Page, name: "/checkout/success" },
          ],
          filters: [],
        },
      } as unknown as RumProductAnalyticsSavedView);

    const getFunnelSpy: SpyInstance<
      typeof RumProductAnalyticsEventReadService.getFunnel
    > = jest
      .spyOn(RumProductAnalyticsEventReadService, "getFunnel")
      // 1st call: pre-merge baseline (45% conversion)
      .mockResolvedValueOnce({
        steps: [
          {
            kind: ProductAnalyticsEventKind.Page,
            name: "/cart",
            people: 200,
          },
          {
            kind: ProductAnalyticsEventKind.Page,
            name: "/checkout/success",
            people: 90,
          },
        ],
      } as never)
      // 2nd call: post-deploy (66% conversion => 70% of 30pp drop recovered!)
      .mockResolvedValueOnce({
        steps: [
          {
            kind: ProductAnalyticsEventKind.Page,
            name: "/cart",
            people: 250,
          },
          {
            kind: ProductAnalyticsEventKind.Page,
            name: "/checkout/success",
            people: 165,
          },
        ],
      } as never);

    const pr: AIAgentTaskPullRequest = makeFix();
    await RumUxFixWatch.verify(pr, runAtHoursAfterDeploy(24));

    expect(getFunnelSpy).toHaveBeenCalledTimes(2);
    expect(pr.productionBaseline?.rumUx).toMatchObject({
      kind: RumUxFixKind.Funnel,
      baselineConversionRatePercent: 45,
      priorHealthyConversionRatePercent: 75,
      baselineSampleCount: 200,
    });
    expect(pr.productionStatus).toBe(FixProductionStatus.Verified);
    expect(insightUpdates).toEqual([
      expect.objectContaining({
        id: INSIGHT_ID,
        data: { status: AIInsightStatus.Resolved },
      }),
    ]);
  });

  test("Funnel fix (inferred transition from taskContext.rumUxFix): works without an AIInsight", async () => {
    aiRunRow = {
      id: RUN_ID,
      _id: RUN_ID.toString(),
      projectId: PROJECT_ID,
      codeFixTaskType: CodeFixTaskType.FixRumUx,
      taskContext: {
        rumUxFix: {
          kind: RumUxFixKind.Funnel,
          rumApplicationId: RUM_APP_ID.toString(),
          rumApplicationName: "storefront-web",
          title: "Fix signup funnel drop",
          funnel: {
            funnelName: "/signup -> signup_completed",
            funnelSource: "inferred-transition",
            stepIndex: 1,
            fromStepKind: ProductAnalyticsEventKind.Page,
            fromStepName: "/signup",
            toStepKind: ProductAnalyticsEventKind.Custom,
            toStepName: "signup_completed",
            recentEnteredCount: 150,
            recentConvertedCount: 60,
            recentConversionRatePercent: 40,
            baselineConversionRatePercent: 70,
          },
        },
      },
    } as unknown as AIRun;

    jest
      .spyOn(RumProductAnalyticsEventService, "executeQuery")
      .mockResolvedValueOnce(
        makeQueryResult([{ enteredCount: 150, convertedCount: 60 }]) as never, // 40%
      )
      .mockResolvedValueOnce(
        makeQueryResult([{ enteredCount: 180, convertedCount: 70 }]) as never, // 38.9% -> Regressed
      );

    const pr: AIAgentTaskPullRequest = makeFix();
    await RumUxFixWatch.verify(pr, runAtHoursAfterDeploy(24));

    expect(pr.productionStatus).toBe(FixProductionStatus.Regressed);
    expect(insightUpdates).toHaveLength(0);
  });

  test("settles Unverifiable when task is missing or baseline volume is too thin", async () => {
    aiRunRow = null;
    const missingRunPr: AIAgentTaskPullRequest = makeFix();
    await RumUxFixWatch.verify(missingRunPr, runAtHoursAfterDeploy(24));
    expect(missingRunPr.productionStatus).toBe(
      FixProductionStatus.Unverifiable,
    );

    // Thin baseline sessions
    aiRunRow = {
      id: RUN_ID,
      _id: RUN_ID.toString(),
      projectId: PROJECT_ID,
      codeFixTaskType: CodeFixTaskType.FixRumUx,
      taskContext: {
        rumUxFix: {
          kind: RumUxFixKind.Frustration,
          rumApplicationId: RUM_APP_ID.toString(),
          title: "Fix quiet route frustration",
          route: "/rare-route",
        },
      },
    } as unknown as AIRun;
    jest
      .spyOn(RumSessionService, "executeQuery")
      .mockResolvedValueOnce(
        makeQueryResult([
          { route: "/rare-route", sessionCount: 5, frustrationEventCount: 3 },
        ]) as never,
      );

    const thinPr: AIAgentTaskPullRequest = makeFix();
    await RumUxFixWatch.verify(thinPr, runAtHoursAfterDeploy(1));
    expect(thinPr.productionStatus).toBe(FixProductionStatus.Unverifiable);
    expect(prUpdates.length).toBeGreaterThan(0);
  });

  test("query builders are parameterized and tenant-scoped to projectId and rumApplicationId", () => {
    const frustrationStmt: Statement =
      RumUxFixWatch.buildFrustrationMeasureStatement({
        projectId: PROJECT_ID,
        rumApplicationId: RUM_APP_ID,
        hasRouteFilter: true,
        from: new Date("2026-11-09T10:00:00.000Z"),
        to: MERGED_AT,
        version: "2.4.0",
      });
    const vitalsStmt: Statement = RumUxFixWatch.buildWebVitalsMeasureStatement({
      projectId: PROJECT_ID,
      rumApplicationId: RUM_APP_ID,
      vitalKey: "cls",
      vitalName: "web_vital.cls",
      route: "/checkout",
      from: new Date("2026-11-09T10:00:00.000Z"),
      to: MERGED_AT,
      version: "2.4.0",
    });
    const funnelStmt: Statement =
      RumUxFixWatch.buildInferredFunnelMeasureStatement({
        projectId: PROJECT_ID,
        rumApplicationId: RUM_APP_ID,
        fromStepKey: "page:/cart",
        toStepKey: "custom:order_placed",
        from: new Date("2026-11-09T10:00:00.000Z"),
        to: MERGED_AT,
      });

    expect(frustrationStmt.query).toContain("WHERE projectId =");
    expect(frustrationStmt.query).toContain("AND rumApplicationId =");
    expect(frustrationStmt.query).toContain("sessionAppVersion =");
    expect(frustrationStmt.query).not.toContain(PROJECT_ID.toString());

    expect(vitalsStmt.query).toContain("WHERE projectId =");
    expect(vitalsStmt.query).toContain("assumeNotNull(primaryEntityType) =");
    expect(vitalsStmt.query).toContain("AND primaryEntityId =");
    expect(vitalsStmt.query).toContain("quantile(0.75)");
    expect(vitalsStmt.query).not.toContain("/checkout");

    expect(funnelStmt.query).toContain("WHERE projectId =");
    expect(funnelStmt.query).toContain("AND rumApplicationId =");
    expect(funnelStmt.query).not.toContain("page:/cart");
  });
});

describe("AIAgentDataAPI.enrichRumUxBrowserErrors", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("source-maps linked browser JS errors via ExceptionStackFrameEnricher, redacts PII, and populates startFiles", async () => {
    const enrichSpy: SpyInstance<typeof ExceptionStackFrameEnricher.enrich> =
      jest.spyOn(ExceptionStackFrameEnricher, "enrich").mockResolvedValue({
        frames: [
          {
            functionName: "t",
            fileName: "https://cdn.example.com/assets/app.8f12c.js",
            lineNumber: 1,
            columnNumber: 48219,
            inApp: true,
            resolved: true,
            originalFileName: "src/components/CheckoutButton.tsx",
            originalLineNumber: 87,
            originalColumnNumber: 14,
            originalFunctionName: "handlePayClick",
            sourceCodeSnippet: {
              startLine: 85,
              highlightLine: 87,
              lines: [
                "const handlePayClick = () => {",
                "  if (!cart) return;",
                "  submitOrder(cart.paymentMethod.id);",
              ],
            },
          },
        ],
        resolvedCount: 1,
        sourceMapCount: 1,
        sourceMapsSkippedForSize: 0,
        enrichedStackTrace:
          "at handlePayClick (src/components/CheckoutButton.tsx:87:14)",
        fromCache: false,
        timedOut: false,
      });

    const input: RumUxFixTaskContext = {
      kind: RumUxFixKind.Frustration,
      rumApplicationId: RUM_APP_ID.toString(),
      rumApplicationName: "storefront-web",
      title: "Fix rage clicks on /checkout",
      route: "/checkout",
      appVersion: "2.4.0",
      browserErrors: [
        {
          exceptionType: "TypeError",
          message:
            "Cannot read properties of undefined for customer alice@example.com",
          stackTrace:
            "TypeError: crash\n    at t (https://cdn.example.com/assets/app.8f12c.js:1:48219)",
        },
      ],
    };

    const result: RumUxFixTaskContext =
      await AIAgentDataAPI.enrichRumUxBrowserErrors({
        projectId: PROJECT_ID,
        fix: input,
      });

    expect(enrichSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        projectId: PROJECT_ID,
        serviceId: RUM_APP_ID.toString(),
        serviceVersion: "2.4.0",
      }),
    );
    expect(result.browserErrors?.[0]?.message).not.toContain(
      "alice@example.com",
    );
    expect(result.browserErrors?.[0]?.resolvedFrames?.[0]).toMatchObject({
      resolved: true,
      originalFileName: "src/components/CheckoutButton.tsx",
      originalLineNumber: 87,
      originalFunctionName: "handlePayClick",
    });
    expect(result.browserErrors?.[0]?.sourceCodeContext).toContain(
      "submitOrder(cart.paymentMethod.id)",
    );
    expect(result.startFiles).toContain("src/components/CheckoutButton.tsx");
  });

  test("degrades gracefully when ExceptionStackFrameEnricher throws", async () => {
    jest
      .spyOn(ExceptionStackFrameEnricher, "enrich")
      .mockRejectedValue(new Error("source map store unavailable"));

    const input: RumUxFixTaskContext = {
      kind: RumUxFixKind.Frustration,
      rumApplicationId: RUM_APP_ID.toString(),
      title: "Fix error clicks on /checkout",
      route: "/checkout",
      browserErrors: [
        {
          exceptionType: "TypeError",
          message: "Failed to submit form",
          stackTrace: "    at onSubmit (app.js:1:100)",
        },
      ],
    };

    const result: RumUxFixTaskContext =
      await AIAgentDataAPI.enrichRumUxBrowserErrors({
        projectId: PROJECT_ID,
        fix: input,
      });

    expect(result.browserErrors?.[0]?.message).toBe("Failed to submit form");
    expect(result.browserErrors?.[0]?.stackTrace).toContain("app.js:1:100");
    expect(result.browserErrors?.[0]?.resolvedFrames).toBeUndefined();
  });
});
