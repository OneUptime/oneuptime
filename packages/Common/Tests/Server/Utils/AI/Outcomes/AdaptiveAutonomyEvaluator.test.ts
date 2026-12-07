import { afterEach, describe, expect, test } from "@jest/globals";
import GlobalCache from "../../../../../Server/Infrastructure/GlobalCache";
import AIInsightService from "../../../../../Server/Services/AIInsightService";
import AIRunService from "../../../../../Server/Services/AIRunService";
import AlertFeedService from "../../../../../Server/Services/AlertFeedService";
import AutoRemediationRuleService from "../../../../../Server/Services/AutoRemediationRuleService";
import AutoRemediationSuggestionService from "../../../../../Server/Services/AutoRemediationSuggestionService";
import IncidentFeedService from "../../../../../Server/Services/IncidentFeedService";
import ProjectService from "../../../../../Server/Services/ProjectService";
import AdaptiveAutonomyEvaluator, {
  ADAPTIVE_AUTONOMY_CURSOR_NAMESPACE,
  ADAPTIVE_AUTONOMY_DEMOTION_FENCE_NAMESPACE,
  ADAPTIVE_AUTONOMY_DETECTOR_TUNING_NAMESPACE,
  ADAPTIVE_AUTONOMY_PROMOTION_RECS_NAMESPACE,
  ADAPTIVE_AUTONOMY_RULE_STATE_NAMESPACE,
  AdaptiveAutonomyProjectReport,
  AdaptiveAutonomySweepResult,
  DetectorEffectiveTuning,
} from "../../../../../Server/Utils/AI/Outcomes/AdaptiveAutonomyEvaluator";
import InsightScanner from "../../../../../Server/Utils/AI/SRE/Insights/InsightScanner";
import InsightStore from "../../../../../Server/Utils/AI/SRE/Insights/InsightStore";
import InsightDetectors from "../../../../../Server/Utils/AI/SRE/Insights/Detectors/Index";
import ErrorLogSpikeDetector from "../../../../../Server/Utils/AI/SRE/Insights/Detectors/ErrorLogSpikeDetector";
import ExceptionSpikeDetector from "../../../../../Server/Utils/AI/SRE/Insights/Detectors/ExceptionSpikeDetector";
import TraceLatencyRegressionDetector from "../../../../../Server/Utils/AI/SRE/Insights/Detectors/TraceLatencyRegressionDetector";
import MetricDriftDetector from "../../../../../Server/Utils/AI/SRE/Insights/Detectors/MetricDriftDetector";
import { MetricDriftWindowRow } from "../../../../../Server/Services/MetricBaselineService";
import {
  InsightCandidate,
  InsightDetector,
  InsightScanContext,
} from "../../../../../Server/Utils/AI/SRE/Insights/Types";
import JobDeadline from "../../../../../Server/Utils/JobDeadline";
import AIInsight from "../../../../../Models/DatabaseModels/AIInsight";
import AIRun from "../../../../../Models/DatabaseModels/AIRun";
import AutoRemediationRule from "../../../../../Models/DatabaseModels/AutoRemediationRule";
import AutoRemediationSuggestion from "../../../../../Models/DatabaseModels/AutoRemediationSuggestion";
import Project from "../../../../../Models/DatabaseModels/Project";
import AIInsightHumanVerdict from "../../../../../Types/AI/AIInsightHumanVerdict";
import AIInsightSeverity from "../../../../../Types/AI/AIInsightSeverity";
import AIInsightType from "../../../../../Types/AI/AIInsightType";
import AIRunAutoGrade from "../../../../../Types/AI/AIRunAutoGrade";
import AutoRemediationExecutionMode from "../../../../../Types/AutoRemediation/AutoRemediationExecutionMode";
import AutoRemediationSuggestionStatus from "../../../../../Types/AutoRemediation/AutoRemediationSuggestionStatus";
import AutoRemediationTriggerEntity from "../../../../../Types/AutoRemediation/AutoRemediationTriggerEntity";
import AutoRemediationVerificationStatus from "../../../../../Types/AutoRemediation/AutoRemediationVerificationStatus";
import DatabaseNotConnectedException from "../../../../../Types/Exception/DatabaseNotConnectedException";
import { JSONObject } from "../../../../../Types/JSON";
import ObjectID from "../../../../../Types/ObjectID";
import {
  AdaptiveAutonomyMode,
  AdaptiveAutonomyPromotionRecommendation,
  DetectorNoiseTuningAction,
} from "../../../../../Utils/AI/AdaptiveAutonomyPolicy";

const HOUR_MS: number = 60 * 60 * 1000;
const DAY_MS: number = 24 * HOUR_MS;
const NOW: Date = new Date("2026-12-07T12:00:00.000Z");

function hoursAgo(hours: number): Date {
  return new Date(NOW.getTime() - hours * HOUR_MS);
}

function daysAgo(days: number): Date {
  return new Date(NOW.getTime() - days * DAY_MS);
}

// In-memory GlobalCache harness for deterministic server unit tests.
interface CacheStoreHarness {
  jsonStore: Map<string, JSONObject>;
  stringStore: Map<string, string>;
}

function installInMemoryCache(): CacheStoreHarness {
  const jsonStore: Map<string, JSONObject> = new Map();
  const stringStore: Map<string, string> = new Map();

  jest
    .spyOn(GlobalCache, "getJSONObject")
    .mockImplementation(
      async (namespace: string, key: string): Promise<JSONObject | null> => {
        return jsonStore.get(`${namespace}:${key}`) || null;
      },
    );

  jest
    .spyOn(GlobalCache, "getJSONObjects")
    .mockImplementation(
      async (
        namespace: string,
        keys: Array<string>,
      ): Promise<Array<JSONObject | null>> => {
        return keys.map((key: string): JSONObject | null => {
          return jsonStore.get(`${namespace}:${key}`) || null;
        });
      },
    );

  jest
    .spyOn(GlobalCache, "setJSON")
    .mockImplementation(
      async (
        namespace: string,
        key: string,
        value: JSONObject,
      ): Promise<void> => {
        jsonStore.set(`${namespace}:${key}`, value);
      },
    );

  jest
    .spyOn(GlobalCache, "getString")
    .mockImplementation(
      async (namespace: string, key: string): Promise<string | null> => {
        return stringStore.get(`${namespace}:${key}`) || null;
      },
    );

  jest
    .spyOn(GlobalCache, "setString")
    .mockImplementation(
      async (namespace: string, key: string, value: string): Promise<void> => {
        stringStore.set(`${namespace}:${key}`, value);
      },
    );

  jest
    .spyOn(GlobalCache, "setStringIfNotExists")
    .mockImplementation(
      async (
        namespace: string,
        key: string,
        value: string,
      ): Promise<boolean> => {
        const fullKey: string = `${namespace}:${key}`;

        if (stringStore.has(fullKey)) {
          return false;
        }

        stringStore.set(fullKey, value);
        return true;
      },
    );

  jest
    .spyOn(GlobalCache, "deleteKey")
    .mockImplementation(
      async (namespace: string, key: string): Promise<void> => {
        jsonStore.delete(`${namespace}:${key}`);
        stringStore.delete(`${namespace}:${key}`);
      },
    );

  return { jsonStore, stringStore };
}

function makeRule(data: {
  id?: ObjectID;
  projectId: ObjectID;
  name: string;
  executionMode: AutoRemediationExecutionMode;
  triggerEntityType?: AutoRemediationTriggerEntity;
  updatedAt?: Date;
}): AutoRemediationRule {
  return {
    id: data.id || ObjectID.generate(),
    projectId: data.projectId,
    name: data.name,
    executionMode: data.executionMode,
    triggerEntityType:
      data.triggerEntityType || AutoRemediationTriggerEntity.Incident,
    updatedAt: data.updatedAt || daysAgo(10),
  } as unknown as AutoRemediationRule;
}

function makeSuggestion(data: {
  projectId: ObjectID;
  ruleId: ObjectID;
  status: AutoRemediationSuggestionStatus;
  verificationStatus?: AutoRemediationVerificationStatus;
  createdAt: Date;
  incidentId?: ObjectID;
  alertId?: ObjectID;
}): AutoRemediationSuggestion {
  return {
    id: ObjectID.generate(),
    projectId: data.projectId,
    autoRemediationRuleId: data.ruleId,
    status: data.status,
    verificationStatus: data.verificationStatus,
    verificationCompletedAt: data.verificationStatus
      ? data.createdAt
      : undefined,
    createdAt: data.createdAt,
    incidentId: data.incidentId,
    alertId: data.alertId,
  } as unknown as AutoRemediationSuggestion;
}

function makeInsightVerdict(data: {
  projectId: ObjectID;
  insightType: AIInsightType;
  verdict: AIInsightHumanVerdict;
  verdictAt: Date;
  fingerprint?: string;
}): AIInsight {
  return {
    id: ObjectID.generate(),
    projectId: data.projectId,
    insightType: data.insightType,
    humanVerdict: data.verdict,
    humanVerdictAt: data.verdictAt,
    fingerprint: data.fingerprint || `${data.insightType}:fp`,
  } as unknown as AIInsight;
}

describe("AdaptiveAutonomyEvaluator.evaluateProject — demotions, promotions, detector tuning", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("demotes failing FullAuto rule via CAS, persists hysteresis state, posts timeline note, and emails HTML-escaped owner notice", async () => {
    const cache: CacheStoreHarness = installInMemoryCache();
    const projectId: ObjectID = ObjectID.generate();
    const incidentId: ObjectID = ObjectID.generate();
    const rule: AutoRemediationRule = makeRule({
      projectId,
      name: 'Restart <script>alert("xss")</script> pods',
      executionMode: AutoRemediationExecutionMode.FullAuto,
    });

    jest.spyOn(AutoRemediationRuleService, "findBy").mockResolvedValue([rule]);
    jest.spyOn(AutoRemediationSuggestionService, "findBy").mockResolvedValue([
      makeSuggestion({
        projectId,
        ruleId: rule.id!,
        status: AutoRemediationSuggestionStatus.AutoExecuted,
        verificationStatus: AutoRemediationVerificationStatus.Failed,
        createdAt: hoursAgo(1),
        incidentId,
      }),
      makeSuggestion({
        projectId,
        ruleId: rule.id!,
        status: AutoRemediationSuggestionStatus.AutoExecuted,
        verificationStatus: AutoRemediationVerificationStatus.Failed,
        createdAt: hoursAgo(2),
      }),
      makeSuggestion({
        projectId,
        ruleId: rule.id!,
        status: AutoRemediationSuggestionStatus.AutoExecuted,
        verificationStatus: AutoRemediationVerificationStatus.Failed,
        createdAt: hoursAgo(3),
      }),
      makeSuggestion({
        projectId,
        ruleId: rule.id!,
        status: AutoRemediationSuggestionStatus.AutoExecuted,
        verificationStatus: AutoRemediationVerificationStatus.Verified,
        createdAt: hoursAgo(4),
      }),
      makeSuggestion({
        projectId,
        ruleId: rule.id!,
        status: AutoRemediationSuggestionStatus.AutoExecuted,
        verificationStatus: AutoRemediationVerificationStatus.Verified,
        createdAt: hoursAgo(5),
      }),
    ]);
    jest.spyOn(AIInsightService, "findBy").mockResolvedValue([]);
    jest.spyOn(AIRunService, "findBy").mockResolvedValue([]);

    const updateSpy: jest.SpyInstance = jest
      .spyOn(AutoRemediationRuleService, "updateOneBy")
      .mockResolvedValue(1);
    const incidentFeedSpy: jest.SpyInstance = jest
      .spyOn(IncidentFeedService, "createIncidentFeedItem")
      .mockResolvedValue(undefined as never);
    const emailSpy: jest.SpyInstance = jest
      .spyOn(ProjectService, "sendEmailToProjectOwners")
      .mockResolvedValue(undefined);

    const report: AdaptiveAutonomyProjectReport =
      await AdaptiveAutonomyEvaluator.evaluateProject({
        projectId,
        projectName: "Payments <Prod>",
        now: NOW,
      });

    expect(report.demotions).toHaveLength(1);
    expect(report.demotions[0]!.applied).toBe(true);
    expect(report.demotions[0]!.notification?.newExecutionMode).toBe(
      AutoRemediationExecutionMode.Suggest,
    );

    // Postgres conditional CAS update verified.
    expect(updateSpy).toHaveBeenCalledTimes(1);
    expect(updateSpy).toHaveBeenCalledWith({
      query: {
        _id: rule.id!,
        projectId,
        executionMode: AutoRemediationExecutionMode.FullAuto,
      },
      data: {
        executionMode: AutoRemediationExecutionMode.Suggest,
      },
      props: { isRoot: true },
    });

    // Timeline note posted on the incident.
    expect(incidentFeedSpy).toHaveBeenCalledTimes(1);
    expect(incidentFeedSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        incidentId,
        projectId,
      }),
    );

    // Owner email HTML-escapes dynamic values (XSS-safe for triple-stache).
    expect(emailSpy).toHaveBeenCalledTimes(1);
    const emailHtml: string = emailSpy.mock.calls[0]![2] as string;
    expect(emailHtml).not.toContain("<script>");
    expect(emailHtml).toContain("&lt;script&gt;");

    // Hysteresis state and demotion fence persisted in GlobalCache.
    const ruleStateKey: string = `${ADAPTIVE_AUTONOMY_RULE_STATE_NAMESPACE}:${projectId.toString()}:${rule.id!.toString()}`;
    expect(cache.jsonStore.get(ruleStateKey)).toMatchObject({
      demotionCount: 1,
      lastDemotedAt: NOW.toISOString(),
    });
    const fenceKey: string = `${ADAPTIVE_AUTONOMY_DEMOTION_FENCE_NAMESPACE}:${projectId.toString()}:${rule.id!.toString()}`;
    expect(cache.stringStore.has(fenceKey)).toBe(true);
  });

  test("idempotency: concurrent/repeat tick blocked by fence or CAS miss emits zero duplicate writes or emails", async () => {
    const cache: CacheStoreHarness = installInMemoryCache();
    const projectId: ObjectID = ObjectID.generate();
    const rule: AutoRemediationRule = makeRule({
      projectId,
      name: "Flaky rule",
      executionMode: AutoRemediationExecutionMode.FullAuto,
    });

    jest.spyOn(AutoRemediationRuleService, "findBy").mockResolvedValue([rule]);
    jest.spyOn(AutoRemediationSuggestionService, "findBy").mockResolvedValue(
      Array.from({ length: 5 }, (_: unknown, idx: number) => {
        return makeSuggestion({
          projectId,
          ruleId: rule.id!,
          status: AutoRemediationSuggestionStatus.AutoExecuted,
          verificationStatus: AutoRemediationVerificationStatus.Failed,
          createdAt: hoursAgo(idx + 1),
        });
      }),
    );
    jest.spyOn(AIInsightService, "findBy").mockResolvedValue([]);
    jest.spyOn(AIRunService, "findBy").mockResolvedValue([]);

    // Case 1: Redis fence already active -> skips DB update and email.
    cache.stringStore.set(
      `${ADAPTIVE_AUTONOMY_DEMOTION_FENCE_NAMESPACE}:${projectId.toString()}:${rule.id!.toString()}`,
      hoursAgo(1).toISOString(),
    );
    const updateSpy: jest.SpyInstance = jest
      .spyOn(AutoRemediationRuleService, "updateOneBy")
      .mockResolvedValue(1);
    const emailSpy: jest.SpyInstance = jest
      .spyOn(ProjectService, "sendEmailToProjectOwners")
      .mockResolvedValue(undefined);

    const fencedReport: AdaptiveAutonomyProjectReport =
      await AdaptiveAutonomyEvaluator.evaluateProject({ projectId, now: NOW });

    expect(fencedReport.demotions[0]!.applied).toBe(false);
    expect(fencedReport.demotions[0]!.skippedReason).toBe("fence_active");
    expect(updateSpy).not.toHaveBeenCalled();
    expect(emailSpy).not.toHaveBeenCalled();

    // Case 2: Fence cleared, but Postgres CAS returns 0 (another worker won) -> zero emails.
    cache.stringStore.clear();
    updateSpy.mockResolvedValue(0);

    const casMissedReport: AdaptiveAutonomyProjectReport =
      await AdaptiveAutonomyEvaluator.evaluateProject({ projectId, now: NOW });

    expect(casMissedReport.demotions[0]!.applied).toBe(false);
    expect(casMissedReport.demotions[0]!.skippedReason).toBe("cas_missed");
    expect(updateSpy).toHaveBeenCalledTimes(1);
    expect(emailSpy).not.toHaveBeenCalled();
  });

  test("manual re-enable hysteresis: rule updated after prior demotion ignores stale pre-update failures", async () => {
    const cache: CacheStoreHarness = installInMemoryCache();
    const projectId: ObjectID = ObjectID.generate();
    const rule: AutoRemediationRule = makeRule({
      projectId,
      name: "Fixed and re-enabled",
      executionMode: AutoRemediationExecutionMode.FullAuto,
      updatedAt: daysAgo(2), // Admin fixed and re-enabled 2 days ago (past 24h cooldown).
    });

    cache.jsonStore.set(
      `${ADAPTIVE_AUTONOMY_RULE_STATE_NAMESPACE}:${projectId.toString()}:${rule.id!.toString()}`,
      {
        lastDemotedAt: daysAgo(5).toISOString(),
        lastModeChangedAt: daysAgo(5).toISOString(),
        demotionCount: 1,
      },
    );

    jest.spyOn(AutoRemediationRuleService, "findBy").mockResolvedValue([rule]);
    jest.spyOn(AutoRemediationSuggestionService, "findBy").mockResolvedValue([
      // 6 stale failures from before re-enable.
      ...Array.from({ length: 6 }, (_: unknown, idx: number) => {
        return makeSuggestion({
          projectId,
          ruleId: rule.id!,
          status: AutoRemediationSuggestionStatus.AutoExecuted,
          verificationStatus: AutoRemediationVerificationStatus.Failed,
          createdAt: daysAgo(6 + idx),
        });
      }),
      // Only 2 runs since re-enable (< 5 minRuns).
      makeSuggestion({
        projectId,
        ruleId: rule.id!,
        status: AutoRemediationSuggestionStatus.AutoExecuted,
        verificationStatus: AutoRemediationVerificationStatus.Failed,
        createdAt: daysAgo(1),
      }),
      makeSuggestion({
        projectId,
        ruleId: rule.id!,
        status: AutoRemediationSuggestionStatus.AutoExecuted,
        verificationStatus: AutoRemediationVerificationStatus.Verified,
        createdAt: hoursAgo(6),
      }),
    ]);
    jest.spyOn(AIInsightService, "findBy").mockResolvedValue([]);
    jest.spyOn(AIRunService, "findBy").mockResolvedValue([]);

    const updateSpy: jest.SpyInstance = jest
      .spyOn(AutoRemediationRuleService, "updateOneBy")
      .mockResolvedValue(1);

    const report: AdaptiveAutonomyProjectReport =
      await AdaptiveAutonomyEvaluator.evaluateProject({ projectId, now: NOW });

    expect(report.demotions).toHaveLength(0);
    expect(updateSpy).not.toHaveBeenCalled();
  });

  test("computes and caches promotion recommendations for Suggest rules and detector tuning for noisy insights", async () => {
    installInMemoryCache();
    const projectId: ObjectID = ObjectID.generate();
    const suggestRule: AutoRemediationRule = makeRule({
      projectId,
      name: "Scale checkout deployment",
      executionMode: AutoRemediationExecutionMode.Suggest,
    });

    jest
      .spyOn(AutoRemediationRuleService, "findBy")
      .mockResolvedValue([suggestRule]);
    jest.spyOn(AutoRemediationSuggestionService, "findBy").mockResolvedValue(
      Array.from({ length: 20 }, (_: unknown, idx: number) => {
        return makeSuggestion({
          projectId,
          ruleId: suggestRule.id!,
          status: AutoRemediationSuggestionStatus.Approved,
          verificationStatus: AutoRemediationVerificationStatus.Verified,
          createdAt: hoursAgo(idx + 1),
        });
      }),
    );

    // 18 dismissed + 2 confirmed = 90% dismiss rate -> ErrorLogSpike suppressed & 3.0x.
    jest.spyOn(AIInsightService, "findBy").mockResolvedValue([
      ...Array.from({ length: 18 }, (_: unknown, idx: number) => {
        return makeInsightVerdict({
          projectId,
          insightType: AIInsightType.ErrorLogSpike,
          verdict: AIInsightHumanVerdict.Dismissed,
          verdictAt: hoursAgo(idx + 1),
          fingerprint: "error-log-spike:noisy-svc",
        });
      }),
      ...Array.from({ length: 2 }, (_: unknown, idx: number) => {
        return makeInsightVerdict({
          projectId,
          insightType: AIInsightType.ErrorLogSpike,
          verdict: AIInsightHumanVerdict.Confirmed,
          verdictAt: hoursAgo(idx + 20),
          fingerprint: "error-log-spike:real-svc",
        });
      }),
    ]);

    jest.spyOn(AIRunService, "findBy").mockResolvedValue(
      Array.from({ length: 20 }, (_: unknown, idx: number) => {
        return {
          id: ObjectID.generate(),
          projectId,
          autoGrade: idx < 10 ? AIRunAutoGrade.Match : AIRunAutoGrade.Mismatch,
          autoGradeAt: hoursAgo(idx + 1),
        } as unknown as AIRun;
      }),
    );

    const report: AdaptiveAutonomyProjectReport =
      await AdaptiveAutonomyEvaluator.evaluateProject({ projectId, now: NOW });

    expect(report.promotionRecommendations).toHaveLength(1);
    expect(report.promotionRecommendations[0]!.recommendedMode).toBe(
      AdaptiveAutonomyMode.FullAuto,
    );

    const cachedRecs: Array<AdaptiveAutonomyPromotionRecommendation> =
      await AdaptiveAutonomyEvaluator.getPromotionRecommendations(projectId);
    expect(cachedRecs).toHaveLength(1);
    expect(cachedRecs[0]!.ruleId).toBe(suggestRule.id!.toString());

    const detectorTuning: DetectorEffectiveTuning =
      await AdaptiveAutonomyEvaluator.getDetectorTuning(
        projectId,
        AIInsightType.ErrorLogSpike,
      );
    expect(detectorTuning.suppressed).toBe(true);
    expect(detectorTuning.sensitivityMultiplier).toBe(3.0);
    expect(detectorTuning.suppressedFingerprints).toEqual([
      "error-log-spike:noisy-svc",
    ]);

    // Untouched detectors remain at baseline 1.0x.
    const untouched: DetectorEffectiveTuning =
      await AdaptiveAutonomyEvaluator.getDetectorTuning(
        projectId,
        AIInsightType.TraceLatencyRegression,
      );
    expect(untouched.sensitivityMultiplier).toBe(1.0);
    expect(untouched.suppressed).toBe(false);

    // Investigation health flags 50% precision < 60% floor over 20 graded runs.
    expect(report.investigationHealth.belowSafetyFloor).toBe(true);
    expect(report.investigationHealth.precisionRate).toBeCloseTo(0.5, 5);
  });

  test("quiet recovery: previously suppressed detector auto-releases after quiet window with zero new verdicts", async () => {
    const cache: CacheStoreHarness = installInMemoryCache();
    const projectId: ObjectID = ObjectID.generate();

    cache.jsonStore.set(
      `${ADAPTIVE_AUTONOMY_DETECTOR_TUNING_NAMESPACE}:${projectId.toString()}:${AIInsightType.MetricDrift}`,
      {
        sensitivityMultiplier: 3.0,
        suppressed: true,
        suppressedFingerprints: [],
        dismissRate: 0.9,
        verdictCount: 25,
        lastEvaluatedAt: daysAgo(1).toISOString(),
        lastTightenedAt: daysAgo(15).toISOString(),
      },
    );

    jest.spyOn(AutoRemediationRuleService, "findBy").mockResolvedValue([]);
    jest
      .spyOn(AutoRemediationSuggestionService, "findBy")
      .mockResolvedValue([]);
    jest.spyOn(AIInsightService, "findBy").mockResolvedValue([]);
    jest.spyOn(AIRunService, "findBy").mockResolvedValue([]);

    const report: AdaptiveAutonomyProjectReport =
      await AdaptiveAutonomyEvaluator.evaluateProject({
        projectId,
        now: NOW,
      });

    expect(report.detectorTunings).toHaveLength(1);
    expect(report.detectorTunings[0]!.action).toBe(
      DetectorNoiseTuningAction.ReleaseSuppression,
    );
    expect(report.detectorTunings[0]!.suppressed).toBe(false);
    expect(report.detectorTunings[0]!.sensitivityMultiplier).toBeLessThan(3.0);

    const updatedTuning: DetectorEffectiveTuning =
      await AdaptiveAutonomyEvaluator.getDetectorTuning(
        projectId,
        AIInsightType.MetricDrift,
      );
    expect(updatedTuning.suppressed).toBe(false);
    expect(updatedTuning.sensitivityMultiplier).toBeLessThan(3.0);
  });

  test("tenant isolation: ignores cross-tenant rows and scopes cache keys per project", async () => {
    const cache: CacheStoreHarness = installInMemoryCache();
    const projectA: ObjectID = ObjectID.generate();
    const projectB: ObjectID = ObjectID.generate();
    const ruleA: AutoRemediationRule = makeRule({
      projectId: projectA,
      name: "Rule A",
      executionMode: AutoRemediationExecutionMode.FullAuto,
    });

    jest.spyOn(AutoRemediationRuleService, "findBy").mockResolvedValue([
      ruleA,
      // Foreign rule accidentally returned must be dropped.
      makeRule({
        projectId: projectB,
        name: "Foreign Rule B",
        executionMode: AutoRemediationExecutionMode.FullAuto,
      }),
    ]);

    // Foreign suggestions with projectB must NOT poison ruleA's verified rate.
    jest.spyOn(AutoRemediationSuggestionService, "findBy").mockResolvedValue(
      Array.from({ length: 6 }, (_: unknown, idx: number) => {
        return makeSuggestion({
          projectId: projectB,
          ruleId: ruleA.id!,
          status: AutoRemediationSuggestionStatus.AutoExecuted,
          verificationStatus: AutoRemediationVerificationStatus.Failed,
          createdAt: hoursAgo(idx + 1),
        });
      }),
    );

    // Foreign insights must NOT tighten projectA's detector.
    jest.spyOn(AIInsightService, "findBy").mockResolvedValue(
      Array.from({ length: 25 }, (_: unknown, idx: number) => {
        return makeInsightVerdict({
          projectId: projectB,
          insightType: AIInsightType.MetricDrift,
          verdict: AIInsightHumanVerdict.Dismissed,
          verdictAt: hoursAgo(idx + 1),
        });
      }),
    );
    jest.spyOn(AIRunService, "findBy").mockResolvedValue([]);

    const updateSpy: jest.SpyInstance = jest
      .spyOn(AutoRemediationRuleService, "updateOneBy")
      .mockResolvedValue(1);

    const report: AdaptiveAutonomyProjectReport =
      await AdaptiveAutonomyEvaluator.evaluateProject({
        projectId: projectA,
        now: NOW,
      });

    expect(report.demotions).toHaveLength(0);
    expect(updateSpy).not.toHaveBeenCalled();

    const tuningA: DetectorEffectiveTuning =
      await AdaptiveAutonomyEvaluator.getDetectorTuning(
        projectA,
        AIInsightType.MetricDrift,
      );
    expect(tuningA.sensitivityMultiplier).toBe(1.0);
    expect(tuningA.suppressed).toBe(false);

    // Poisoned cached recommendation with foreign projectId is dropped on read.
    cache.jsonStore.set(
      `${ADAPTIVE_AUTONOMY_PROMOTION_RECS_NAMESPACE}:${projectA.toString()}`,
      {
        recommendations: [
          {
            ruleId: "foreign-rule",
            ruleName: "Foreign",
            projectId: projectB.toString(),
          },
        ],
      },
    );
    expect(
      await AdaptiveAutonomyEvaluator.getPromotionRecommendations(projectA),
    ).toEqual([]);
  });

  test("fail-safe error handling: cache outages, email errors, and feed errors never crash evaluation", async () => {
    const projectId: ObjectID = ObjectID.generate();
    const alertId: ObjectID = ObjectID.generate();
    const rule: AutoRemediationRule = makeRule({
      projectId,
      name: "Alert rule",
      executionMode: AutoRemediationExecutionMode.FullAuto,
      triggerEntityType: AutoRemediationTriggerEntity.Alert,
    });

    // Simulate Redis completely disconnected.
    jest
      .spyOn(GlobalCache, "getJSONObject")
      .mockRejectedValue(new DatabaseNotConnectedException("down"));
    jest
      .spyOn(GlobalCache, "getJSONObjects")
      .mockRejectedValue(new DatabaseNotConnectedException("down"));
    jest
      .spyOn(GlobalCache, "setJSON")
      .mockRejectedValue(new DatabaseNotConnectedException("down"));
    jest
      .spyOn(GlobalCache, "setStringIfNotExists")
      .mockRejectedValue(new DatabaseNotConnectedException("down"));

    jest.spyOn(AutoRemediationRuleService, "findBy").mockResolvedValue([rule]);
    jest.spyOn(AutoRemediationSuggestionService, "findBy").mockResolvedValue(
      Array.from({ length: 5 }, (_: unknown, idx: number) => {
        return makeSuggestion({
          projectId,
          ruleId: rule.id!,
          status: AutoRemediationSuggestionStatus.AutoExecuted,
          verificationStatus: AutoRemediationVerificationStatus.Failed,
          createdAt: hoursAgo(idx + 1),
          alertId,
        });
      }),
    );
    jest.spyOn(AIInsightService, "findBy").mockResolvedValue([]);
    jest.spyOn(AIRunService, "findBy").mockResolvedValue([]);
    jest.spyOn(AutoRemediationRuleService, "updateOneBy").mockResolvedValue(1);
    jest
      .spyOn(AlertFeedService, "createAlertFeedItem")
      .mockRejectedValue(new Error("feed error"));
    jest
      .spyOn(ProjectService, "sendEmailToProjectOwners")
      .mockRejectedValue(new Error("smtp down"));

    // Demotion still applies via Postgres CAS even when Redis, feed, and SMTP fail!
    const report: AdaptiveAutonomyProjectReport =
      await AdaptiveAutonomyEvaluator.evaluateProject({ projectId, now: NOW });

    expect(report.demotions).toHaveLength(1);
    expect(report.demotions[0]!.applied).toBe(true);
    expect(report.demotions[0]!.notification?.dashboardPath).toBe(
      "alerts/ai/settings",
    );

    // Cache reads fall back cleanly to baseline defaults.
    const tuning: DetectorEffectiveTuning =
      await AdaptiveAutonomyEvaluator.getDetectorTuning(
        projectId,
        AIInsightType.ErrorLogSpike,
      );
    expect(tuning.sensitivityMultiplier).toBe(1.0);
    expect(tuning.suppressed).toBe(false);
    expect(
      await AdaptiveAutonomyEvaluator.getPromotionRecommendations(projectId),
    ).toEqual([]);
  });
});

describe("AdaptiveAutonomyEvaluator.evaluateAllProjects — deadline stop, rotation, isolation", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("stops cleanly at JobDeadline and persists cursor for next run while isolating project errors", async () => {
    const cache: CacheStoreHarness = installInMemoryCache();
    const project1: Project = {
      id: new ObjectID("00000000-0000-0000-0000-000000000001"),
      name: "P1",
      enableAi: true,
    } as unknown as Project;
    const project2: Project = {
      id: new ObjectID("00000000-0000-0000-0000-000000000002"),
      name: "P2",
      enableAi: false, // Skipped
    } as unknown as Project;
    const project3: Project = {
      id: new ObjectID("00000000-0000-0000-0000-000000000003"),
      name: "P3",
      enableAi: true,
    } as unknown as Project;
    const project4: Project = {
      id: new ObjectID("00000000-0000-0000-0000-000000000004"),
      name: "P4",
      enableAi: true,
    } as unknown as Project;

    jest
      .spyOn(ProjectService, "findBy")
      .mockResolvedValue([project1, project2, project3, project4]);

    const deadline: JobDeadline = new JobDeadline();
    const evalSpy: jest.SpyInstance = jest
      .spyOn(AdaptiveAutonomyEvaluator, "evaluateProject")
      .mockImplementation(async (opts: { projectId: ObjectID }) => {
        if (opts.projectId.toString() === project1.id!.toString()) {
          throw new Error("transient failure on P1");
        }

        // End deadline right after starting P3 so P4 is NOT started.
        deadline.end();

        return {
          projectId: opts.projectId.toString(),
          evaluatedAt: NOW.toISOString(),
          rulesEvaluated: 1,
          demotions: [],
          promotionEvaluations: [],
          promotionRecommendations: [],
          detectorTunings: [],
          investigationHealth: {
            projectId: opts.projectId.toString(),
            matchCount: 0,
            partialCount: 0,
            mismatchCount: 0,
            gradedCount: 0,
            precisionRate: null,
            sampleTooSmall: true,
            belowSafetyFloor: false,
            safetyFloorRate: 0.6,
            minCorpusSize: 20,
            lookbackWindowDays: 30,
          },
          auditNotes: [],
        };
      });

    const sweep: AdaptiveAutonomySweepResult =
      await AdaptiveAutonomyEvaluator.evaluateAllProjects({
        deadline,
        now: NOW,
        jobName: "AI:EvaluateAdaptiveAutonomy",
      });

    // P1 failed (isolated), P2 skipped (enableAi=false), P3 succeeded, P4 stopped at deadline.
    expect(evalSpy).toHaveBeenCalledTimes(2);
    expect(sweep.projectsFailed).toBe(1);
    expect(sweep.projectsEvaluated).toBe(1);
    expect(sweep.stoppedAtDeadline).toBe(true);
    expect(
      cache.stringStore.get(
        `${ADAPTIVE_AUTONOMY_CURSOR_NAMESPACE}:AI:EvaluateAdaptiveAutonomy`,
      ),
    ).toBe(project3.id!.toString());
  });
});

describe("Adaptive detector tuning closed loop — InsightScanner and statistical detectors", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("statistical detectors tighten thresholds when sensitivityMultiplier > 1 and clamp values < 1", () => {
    // ErrorLogSpike: baseline 100/hr -> recent 400 = 4x. At 1x (min 3x) -> spike; at 2x (min 6x) -> not spike!
    expect(ErrorLogSpikeDetector.evaluateSpike(400, 2400, 1).isSpike).toBe(
      true,
    );
    expect(ErrorLogSpikeDetector.evaluateSpike(400, 2400, 2).isSpike).toBe(
      false,
    );
    expect(ErrorLogSpikeDetector.evaluateSpike(600, 2400, 2).isSpike).toBe(
      true,
    );
    // Clamped >= 1 so 0.1 cannot loosen detection below built-in floor.
    expect(ErrorLogSpikeDetector.evaluateSpike(250, 2400, 0.1).isSpike).toBe(
      false,
    );

    // ExceptionSpike: baseline 2/hr -> recent 14 = 7x. At 1x (min 5x) -> spike; at 2x (min 10x) -> not spike!
    expect(ExceptionSpikeDetector.evaluateSpike(14, 48, 1).isSpike).toBe(true);
    expect(ExceptionSpikeDetector.evaluateSpike(14, 48, 2).isSpike).toBe(false);

    // TraceLatencyRegression: 500ms -> 1500ms = 3x. At 1x (min 2x) -> regression; at 2x (min 4x) -> not regression!
    expect(
      TraceLatencyRegressionDetector.evaluateRegression({
        recentP99Ms: 1500,
        priorP99Ms: 500,
        priorSampleCount: 200,
        sensitivityMultiplier: 1,
      }).isRegression,
    ).toBe(true);
    expect(
      TraceLatencyRegressionDetector.evaluateRegression({
        recentP99Ms: 1500,
        priorP99Ms: 500,
        priorSampleCount: 200,
        sensitivityMultiplier: 2,
      }).isRegression,
    ).toBe(false);

    // MetricDrift: +70% drift. At 1x (min 50%) -> finding; at 2x (min 100%) -> suppressed!
    const driftRows: Array<MetricDriftWindowRow> = [
      {
        window: "recent",
        name: "cpu.usage",
        primaryEntityId: "svc-1",
        mean: 170,
        sampleCount: 150,
      },
      {
        window: "prior",
        name: "cpu.usage",
        primaryEntityId: "svc-1",
        mean: 100,
        sampleCount: 150,
      },
    ];
    expect(MetricDriftDetector.evaluateDrift(driftRows, 1)).toHaveLength(1);
    expect(MetricDriftDetector.evaluateDrift(driftRows, 2)).toHaveLength(0);
  });

  test("InsightScanner skips suppressed detectors, forwards sensitivityMultiplier, and filters suppressed fingerprints", async () => {
    const cache: CacheStoreHarness = installInMemoryCache();
    const projectId: ObjectID = ObjectID.generate();
    const project: Project = {
      id: projectId,
      enableAiInsights: true,
      enableInsightFixTasks: false,
      enableAi: true,
    } as unknown as Project;

    // Suppress MetricDrift entirely; tighten ErrorLogSpike to 2.0x and suppress one noisy fingerprint.
    cache.jsonStore.set(
      `${ADAPTIVE_AUTONOMY_DETECTOR_TUNING_NAMESPACE}:${projectId.toString()}:${AIInsightType.MetricDrift}`,
      {
        sensitivityMultiplier: 3.0,
        suppressed: true,
        suppressedFingerprints: [],
      },
    );
    cache.jsonStore.set(
      `${ADAPTIVE_AUTONOMY_DETECTOR_TUNING_NAMESPACE}:${projectId.toString()}:${AIInsightType.ErrorLogSpike}`,
      {
        sensitivityMultiplier: 2.0,
        suppressed: false,
        suppressedFingerprints: ["error-log-spike:noisy-svc"],
      },
    );

    const metricDriftDetect: jest.Mock = jest.fn(async () => {
      return [];
    });
    let observedContext: InsightScanContext | undefined;
    const errorLogSpikeDetect: jest.Mock = jest.fn(
      async (ctx: InsightScanContext): Promise<Array<InsightCandidate>> => {
        observedContext = ctx;
        return [
          {
            insightType: AIInsightType.ErrorLogSpike,
            fingerprint: "error-log-spike:noisy-svc",
            title: "Noisy",
            detailMarkdown: "noisy",
            severity: AIInsightSeverity.Medium,
            evidence: {},
          },
          {
            insightType: AIInsightType.ErrorLogSpike,
            fingerprint: "error-log-spike:real-svc",
            title: "Real",
            detailMarkdown: "real",
            severity: AIInsightSeverity.High,
            evidence: {},
          },
        ];
      },
    );

    const fakeDetectors: Array<InsightDetector> = [
      {
        insightType: AIInsightType.MetricDrift,
        detect: metricDriftDetect as unknown as InsightDetector["detect"],
      },
      {
        insightType: AIInsightType.ErrorLogSpike,
        detect: errorLogSpikeDetect as unknown as InsightDetector["detect"],
      },
    ];

    jest
      .spyOn(InsightDetectors, "getAllDetectors")
      .mockReturnValue(fakeDetectors);
    jest.spyOn(AIInsightService, "findBy").mockResolvedValue([]);
    const upsertSpy: jest.SpyInstance = jest
      .spyOn(InsightStore, "upsertCandidates")
      .mockResolvedValue({
        created: [],
        refreshed: 0,
        suppressed: 0,
        droppedByCap: 0,
      });

    await InsightScanner.scanProjectForInsights(project, NOW);

    // Suppressed detector was never executed.
    expect(metricDriftDetect).not.toHaveBeenCalled();

    // Active tightened detector received multiplier and suppressed fingerprint was filtered before upsert.
    expect(errorLogSpikeDetect).toHaveBeenCalledTimes(1);
    expect(observedContext?.sensitivityMultiplier).toBe(2.0);
    expect(upsertSpy).toHaveBeenCalledTimes(1);
    const upsertedCandidates: Array<InsightCandidate> =
      upsertSpy.mock.calls[0]![0].candidates;
    expect(upsertedCandidates).toHaveLength(1);
    expect(upsertedCandidates[0]!.fingerprint).toBe("error-log-spike:real-svc");
  });
});
