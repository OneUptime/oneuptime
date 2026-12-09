import AIAgentTaskPullRequest from "../../../../Models/DatabaseModels/AIAgentTaskPullRequest";
import AIInsight from "../../../../Models/DatabaseModels/AIInsight";
import AIRun from "../../../../Models/DatabaseModels/AIRun";
import RumProductAnalyticsSavedView from "../../../../Models/DatabaseModels/RumProductAnalyticsSavedView";
import {
  PRODUCT_ANALYTICS_SOURCE_APP_VERSION_SQL,
  productAnalyticsPageOfUrlSql,
} from "../../../../Models/AnalyticsModels/RumProductAnalyticsSession";
import {
  ProductFunnelDropInsightEvidence,
  RumFrustrationInsightEvidence,
  RumWebVitalsInsightEvidence,
} from "../../../../Types/AI/AIInsightEvidence";
import AIInsightType from "../../../../Types/AI/AIInsightType";
import {
  RumUxFixTaskContext,
  getRumUxFixTaskContext,
} from "../../../../Types/AI/CodeFixTaskContext";
import {
  RumUxFixBaseline,
  RumUxFixKind,
} from "../../../../Types/AI/FixProductionBaseline";
import FixProductionStatus from "../../../../Types/AI/FixProductionStatus";
import AnalyticsTableName from "../../../../Types/AnalyticsDatabase/AnalyticsTableName";
import TableColumnType from "../../../../Types/AnalyticsDatabase/TableColumnType";
import Includes from "../../../../Types/BaseDatabase/Includes";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import {
  ProductAnalyticsFunnelDto,
  ProductAnalyticsFunnelStepDto,
} from "../../../../Types/Rum/ProductAnalyticsEventReads";
import { ProductAnalyticsEventKind } from "../../../../Types/Rum/ProductAnalyticsEvents";
import {
  ProductAnalyticsDefinitionRead,
  ProductAnalyticsFunnelDefinition,
  readProductAnalyticsFunnelDefinition,
} from "../../../../Types/Rum/ProductAnalyticsSavedViews";
import { WebVitalRouteAttributeKeys } from "../../../../Types/Rum/WebVitals";
import ServiceType from "../../../../Types/Telemetry/ServiceType";
import AIInsightService from "../../../Services/AIInsightService";
import {
  DbJSONResponse,
  Results,
} from "../../../Services/AnalyticsDatabaseService";
import MetricService from "../../../Services/MetricService";
import RumProductAnalyticsEventService from "../../../Services/RumProductAnalyticsEventService";
import RumProductAnalyticsSavedViewService from "../../../Services/RumProductAnalyticsSavedViewService";
import RumSessionService from "../../../Services/RumSessionService";
import { getQuerySettings } from "../../AnalyticsDatabase/QuerySettingsHelper";
import { SQL, Statement } from "../../AnalyticsDatabase/Statement";
import logger from "../../Logger";
import RumProductAnalyticsEventReadService from "../../RumProductAnalytics/RumProductAnalyticsEventReadService";
import { primaryEntityTypeIs } from "../../Telemetry/PrimaryEntityTypeCondition";
import {
  PRODUCT_FUNNEL_MAX_COMPLETION_WINDOW_MS,
  PRODUCT_FUNNEL_MAX_STEPS_PER_SESSION,
} from "../SRE/Insights/Detectors/ProductFunnelDropDetector";
import {
  normalizeRumRouteForFingerprint,
  readNonNegativeInt,
  readOptionalFiniteNumber,
  readTrimmedString,
} from "../SRE/Insights/Detectors/RumUxHelpers";
import {
  CORE_WEB_VITAL_RULES,
  CoreWebVitalKey,
} from "../SRE/Insights/Detectors/RumWebVitalsRegressionDetector";
import FixProductionSideEffectGuard from "./FixProductionSideEffectGuard";
import { FIX_TELEMETRY_READ_SECONDS } from "./FixProductionTelemetry";
import {
  FixProductionVerdict,
  HOUR_IN_MS,
  decideDeployWait,
  isMeasureDue,
  watchedMilliseconds,
} from "./FixProductionVerdict";
import FixProductionVerifier, {
  ShippedFix,
  VerifierRun,
} from "./FixProductionVerifier";
import {
  RUM_UX_FIX_THRESHOLDS,
  RumUxMeasure,
  decideRumUxBaseline,
  decideRumUxVerdict,
  describeRumUxSubject,
} from "./RumUxFixVerdict";

/*
 * A merged AI frontend UX fix (FixRumUx or a CodeRequest opened for a
 * RumFrustrationSpike, RumWebVitalsRegression, or ProductFunnelDrop insight),
 * watched in production: the RumUx check of FixProductionVerifier (#13208).
 *
 * Captures the pre-merge baseline once on the fix's first check (persisted in
 * productionBaseline.rumUx), waits for a deploy containing the fix's merge
 * commit, then measures post-deploy RUM frustration, p75 Web Vitals, or
 * funnel step conversion once the fix has run minWatchHours and about hourly
 * thereafter. Runs FixProductionSideEffectGuard before settling Verified, and
 * resolves or reopens the originating RUM AIInsight on terminal Verified /
 * Regressed verdicts.
 */

const MAX_FRUSTRATION_ROUTES_READ: number = 500;
const PRIMARY_ROUTE_ATTR: string = WebVitalRouteAttributeKeys[0] || "app.route";
const FALLBACK_ROUTE_ATTR: string =
  WebVitalRouteAttributeKeys[1] || "url.template";

export interface RumUxTarget {
  kind: RumUxFixKind;
  rumApplicationId: ObjectID;
  rumApplicationName?: string | undefined;
  insightId?: ObjectID | undefined;
  route?: string | undefined;
  dominantSignal?: string | undefined;
  elementOrSignal?: string | undefined;
  vitalKey?: CoreWebVitalKey | undefined;
  vitalName?: string | undefined;
  savedViewId?: string | undefined;
  funnelName?: string | undefined;
  funnelSource?: "saved-funnel" | "inferred-transition" | undefined;
  stepIndex?: number | undefined;
  fromStepKind?: string | undefined;
  fromStepName?: string | undefined;
  toStepKind?: string | undefined;
  toStepName?: string | undefined;
  // Funnel only: prior healthy conversion rate (0-100%) before the regression.
  priorHealthyConversionRatePercent?: number | undefined;
}

function getStrictQuerySettings(): string {
  return getQuerySettings({
    maxExecutionTimeInSeconds: FIX_TELEMETRY_READ_SECONDS,
    timeoutOverflowMode: "throw",
  });
}

function isCoreWebVitalKey(value: unknown): value is CoreWebVitalKey {
  return value === "lcp" || value === "inp" || value === "cls";
}

export default class RumUxFixWatch {
  public static async verify(
    fix: AIAgentTaskPullRequest,
    run: VerifierRun,
  ): Promise<void> {
    const mergedAt: Date = FixProductionVerifier.mergedAtOf(fix, run);
    let baseline: RumUxFixBaseline | undefined = fix.productionBaseline?.rumUx;

    if (!baseline) {
      const target: RumUxTarget | FixProductionVerdict =
        await RumUxFixWatch.readTarget(fix);

      if ("status" in target) {
        await FixProductionVerifier.settle(fix, run, target);
        return;
      }

      const from: Date = new Date(
        mergedAt.getTime() -
          RUM_UX_FIX_THRESHOLDS.baselineWindowHours * HOUR_IN_MS,
      );

      const measure: RumUxMeasure | null =
        await FixProductionVerifier.readOrSettle({
          fix,
          run,
          isOver: Boolean(decideDeployWait({ mergedAt, now: run.now })),
          summary:
            "The RUM UX baseline before the merge could not be read in the 14 days after the fix merged, so whether user experience improved cannot be told.",
          read: (): Promise<RumUxMeasure> => {
            return RumUxFixWatch.measureWindow({
              projectId: fix.projectId!,
              kind: target.kind,
              rumApplicationId: target.rumApplicationId,
              route: target.route,
              vitalKey: target.vitalKey,
              vitalName: target.vitalName,
              savedViewId: target.savedViewId,
              stepIndex: target.stepIndex,
              fromStepKind: target.fromStepKind,
              fromStepName: target.fromStepName,
              toStepKind: target.toStepKind,
              toStepName: target.toStepName,
              from,
              to: mergedAt,
              now: mergedAt,
            });
          },
        });

      if (!measure) {
        return;
      }

      baseline = {
        kind: target.kind,
        rumApplicationId: target.rumApplicationId.toString(),
        ...(target.rumApplicationName
          ? { rumApplicationName: target.rumApplicationName }
          : {}),
        ...(target.insightId ? { insightId: target.insightId.toString() } : {}),
        ...(target.route ? { route: target.route } : {}),
        ...(target.dominantSignal
          ? { dominantSignal: target.dominantSignal }
          : {}),
        ...(target.elementOrSignal
          ? { elementOrSignal: target.elementOrSignal }
          : {}),
        ...(target.vitalKey ? { vitalKey: target.vitalKey } : {}),
        ...(target.vitalName ? { vitalName: target.vitalName } : {}),
        ...(target.savedViewId ? { savedViewId: target.savedViewId } : {}),
        ...(target.funnelName ? { funnelName: target.funnelName } : {}),
        ...(target.funnelSource ? { funnelSource: target.funnelSource } : {}),
        ...(target.stepIndex !== undefined
          ? { stepIndex: target.stepIndex }
          : {}),
        ...(target.fromStepKind ? { fromStepKind: target.fromStepKind } : {}),
        ...(target.fromStepName ? { fromStepName: target.fromStepName } : {}),
        ...(target.toStepKind ? { toStepKind: target.toStepKind } : {}),
        ...(target.toStepName ? { toStepName: target.toStepName } : {}),
        ...(target.kind === RumUxFixKind.Frustration
          ? { baselineFrustrationRate: measure.value }
          : {}),
        ...(target.kind === RumUxFixKind.WebVitals
          ? { baselineP75: measure.value }
          : {}),
        ...(target.kind === RumUxFixKind.Funnel
          ? { baselineConversionRatePercent: measure.value }
          : {}),
        ...(target.priorHealthyConversionRatePercent !== undefined
          ? {
              priorHealthyConversionRatePercent:
                target.priorHealthyConversionRatePercent,
            }
          : {}),
        baselineSampleCount: measure.sampleCount,
        from: from.toISOString(),
        to: mergedAt.toISOString(),
      };

      await FixProductionVerifier.saveBaseline(fix, { rumUx: baseline });

      const thin: FixProductionVerdict | null = decideRumUxBaseline({
        kind: baseline.kind,
        baseline: measure,
        targetValue: baseline.priorHealthyConversionRatePercent,
        vitalKey: baseline.vitalKey,
        subjectLabel: describeRumUxSubject({
          kind: baseline.kind,
          rumApplicationName: baseline.rumApplicationName,
          route: baseline.route,
          vitalKey: baseline.vitalKey,
          vitalName: baseline.vitalName,
          funnelName: baseline.funnelName,
          fromStepName: baseline.fromStepName,
          toStepName: baseline.toStepName,
        }),
      });

      if (thin) {
        await FixProductionVerifier.settle(fix, run, thin);
        return;
      }
    }

    if (!ObjectID.isValidUUID(baseline.rumApplicationId)) {
      await FixProductionVerifier.settle(fix, run, {
        status: FixProductionStatus.Unverifiable,
        summary:
          "The RUM UX baseline carries no valid RUM application ID, so post-deploy telemetry cannot be measured.",
      });
      return;
    }

    const rumApplicationId: ObjectID = new ObjectID(baseline.rumApplicationId);

    const shipped: ShippedFix | null = await FixProductionVerifier.awaitDeploy({
      fix,
      run,
      serviceId: rumApplicationId,
      mergedAt,
    });

    if (!shipped) {
      return;
    }

    const watched: number = watchedMilliseconds({
      deployedAt: shipped.deployedAt,
      now: run.now,
      rolloutGraceMinutes: RUM_UX_FIX_THRESHOLDS.rolloutGraceMinutes,
    });
    const hasRunADay: boolean =
      watched >= RUM_UX_FIX_THRESHOLDS.minWatchHours * HOUR_IN_MS;

    if (
      hasRunADay &&
      !shipped.isNew &&
      !isMeasureDue({
        watchedMs: watched,
        minWatchHours: RUM_UX_FIX_THRESHOLDS.minWatchHours,
        maxWatchDays: RUM_UX_FIX_THRESHOLDS.maxWatchDays,
      })
    ) {
      return;
    }

    let sinceDeploy: RumUxMeasure | null = null;

    if (hasRunADay) {
      const measured: RumUxFixBaseline = baseline;

      sinceDeploy = await FixProductionVerifier.readOrSettle({
        fix,
        run,
        isOver: watched >= RUM_UX_FIX_THRESHOLDS.maxWatchDays * 24 * HOUR_IN_MS,
        summary:
          "The RUM UX telemetry since the deploy could not be read before the watch ended, so whether user experience improved cannot be told.",
        read: async (): Promise<RumUxMeasure> => {
          const version: string | undefined =
            await RumUxFixWatch.rumVersionToRead({
              projectId: fix.projectId!,
              rumApplicationId,
              kind: measured.kind,
              shipped,
              now: run.now,
            });
          const from: Date = FixProductionVerifier.sinceDeployWindowStart({
            shipped,
            version,
          });

          return RumUxFixWatch.measureWindow({
            projectId: fix.projectId!,
            kind: measured.kind,
            rumApplicationId,
            route: measured.route,
            vitalKey: measured.vitalKey,
            vitalName: measured.vitalName,
            savedViewId: measured.savedViewId,
            stepIndex: measured.stepIndex,
            fromStepKind: measured.fromStepKind,
            fromStepName: measured.fromStepName,
            toStepKind: measured.toStepKind,
            toStepName: measured.toStepName,
            from,
            to: run.now,
            now: run.now,
            version,
          });
        },
      });

      if (!sinceDeploy) {
        return;
      }
    }

    const baselineValue: number = RumUxFixWatch.baselineValueOf(baseline);
    const targetVerdict: FixProductionVerdict = decideRumUxVerdict({
      kind: baseline.kind,
      deployedAt: shipped.deployedAt,
      now: run.now,
      baseline: {
        value: baselineValue,
        sampleCount: baseline.baselineSampleCount,
      },
      targetValue: baseline.priorHealthyConversionRatePercent,
      sinceDeploy,
      deployLabel: FixProductionVerifier.deployLabelOf(shipped),
      subjectLabel: describeRumUxSubject({
        kind: baseline.kind,
        rumApplicationName: baseline.rumApplicationName,
        route: baseline.route,
        vitalKey: baseline.vitalKey,
        vitalName: baseline.vitalName,
        funnelName: baseline.funnelName,
        fromStepName: baseline.fromStepName,
        toStepName: baseline.toStepName,
      }),
      vitalKey: baseline.vitalKey,
    });

    const verdict: FixProductionVerdict =
      await FixProductionSideEffectGuard.guardVerdict({
        verdict: targetVerdict,
        projectId: fix.projectId!,
        serviceId: rumApplicationId,
        shipped,
        now: run.now,
      });

    await FixProductionVerifier.settle(
      fix,
      run,
      verdict,
      shipped.isNew ? shipped : undefined,
    );

    if (
      baseline.insightId &&
      ObjectID.isValidUUID(baseline.insightId) &&
      (verdict.status === FixProductionStatus.Verified ||
        verdict.status === FixProductionStatus.Regressed)
    ) {
      await FixProductionVerifier.markInsight({
        fix,
        insightId: new ObjectID(baseline.insightId),
        status: verdict.status,
      });
    }
  }

  public static baselineValueOf(baseline: RumUxFixBaseline): number {
    switch (baseline.kind) {
      case RumUxFixKind.Frustration:
        return baseline.baselineFrustrationRate ?? 0;
      case RumUxFixKind.WebVitals:
        return baseline.baselineP75 ?? 0;
      case RumUxFixKind.Funnel:
        return baseline.baselineConversionRatePercent ?? 0;
    }
  }

  /*
   * Resolves what RUM UX signal this merged fix targets: either from its
   * originating RUM AIInsight (RumFrustrationSpike, RumWebVitalsRegression,
   * ProductFunnelDrop) or from AIRun.taskContext.rumUxFix.
   */
  public static async readTarget(
    fix: AIAgentTaskPullRequest,
  ): Promise<RumUxTarget | FixProductionVerdict> {
    const aiRun: AIRun | null = await FixProductionVerifier.readRun(fix);

    if (!aiRun) {
      return {
        status: FixProductionStatus.Unverifiable,
        summary:
          "The task that opened this UX fix no longer exists, so it cannot be verified in production.",
      };
    }

    if (aiRun.triggeredByAiInsightId) {
      const insight: AIInsight | null = await AIInsightService.findOneBy({
        query: {
          _id: aiRun.triggeredByAiInsightId.toString(),
          projectId: fix.projectId!,
        },
        select: {
          _id: true,
          insightType: true,
          evidence: true,
        },
        props: { isRoot: true },
      });

      const fromInsight: RumUxTarget | null =
        RumUxFixWatch.targetFromInsight(insight);

      if (fromInsight) {
        return fromInsight;
      }
    }

    const fromContext: RumUxTarget | null = RumUxFixWatch.targetFromTaskContext(
      getRumUxFixTaskContext(aiRun.taskContext?.rumUxFix),
      aiRun.triggeredByAiInsightId,
    );

    if (fromContext) {
      return fromContext;
    }

    return {
      status: FixProductionStatus.Unverifiable,
      summary:
        "The RUM UX fix carries no verifiable RUM application, route, Web Vital, or funnel target, so it cannot be verified in production.",
    };
  }

  private static targetFromInsight(
    insight: AIInsight | null,
  ): RumUxTarget | null {
    if (!insight?.id) {
      return null;
    }

    if (insight.insightType === AIInsightType.RumFrustrationSpike) {
      const ev: RumFrustrationInsightEvidence | undefined =
        insight.evidence?.rumFrustration;

      if (!ev || !ObjectID.isValidUUID(ev.rumApplicationId)) {
        return null;
      }

      return {
        kind: RumUxFixKind.Frustration,
        rumApplicationId: new ObjectID(ev.rumApplicationId),
        rumApplicationName: ev.rumApplicationName,
        insightId: insight.id,
        route: ev.route,
        dominantSignal: ev.dominantSignal,
        elementOrSignal: ev.elementOrSignal,
      };
    }

    if (insight.insightType === AIInsightType.RumWebVitalsRegression) {
      const ev: RumWebVitalsInsightEvidence | undefined =
        insight.evidence?.rumWebVitals;

      if (
        !ev ||
        !ObjectID.isValidUUID(ev.rumApplicationId) ||
        !isCoreWebVitalKey(ev.vitalKey)
      ) {
        return null;
      }

      return {
        kind: RumUxFixKind.WebVitals,
        rumApplicationId: new ObjectID(ev.rumApplicationId),
        rumApplicationName: ev.rumApplicationName,
        insightId: insight.id,
        route: ev.route,
        vitalKey: ev.vitalKey,
        vitalName: ev.metricName,
      };
    }

    if (insight.insightType === AIInsightType.ProductFunnelDrop) {
      const ev: ProductFunnelDropInsightEvidence | undefined =
        insight.evidence?.productFunnel;

      if (!ev || !ObjectID.isValidUUID(ev.rumApplicationId)) {
        return null;
      }

      return {
        kind: RumUxFixKind.Funnel,
        rumApplicationId: new ObjectID(ev.rumApplicationId),
        rumApplicationName: ev.rumApplicationName,
        insightId: insight.id,
        savedViewId: ev.savedViewId,
        funnelName: ev.funnelName,
        funnelSource: ev.funnelSource,
        stepIndex: ev.stepIndex,
        fromStepKind: ev.fromStepKind,
        fromStepName: ev.fromStepName,
        toStepKind: ev.toStepKind,
        toStepName: ev.toStepName,
        priorHealthyConversionRatePercent: ev.baselineConversionRatePercent,
      };
    }

    return null;
  }

  private static targetFromTaskContext(
    ctx: RumUxFixTaskContext | null,
    triggeredByAiInsightId?: ObjectID | undefined,
  ): RumUxTarget | null {
    if (!ctx || !ObjectID.isValidUUID(ctx.rumApplicationId)) {
      return null;
    }

    const insightId: ObjectID | undefined =
      triggeredByAiInsightId ||
      (ctx.insightId && ObjectID.isValidUUID(ctx.insightId)
        ? new ObjectID(ctx.insightId)
        : undefined);
    const rumApplicationId: ObjectID = new ObjectID(ctx.rumApplicationId);

    switch (ctx.kind) {
      case RumUxFixKind.Frustration:
        return {
          kind: RumUxFixKind.Frustration,
          rumApplicationId,
          rumApplicationName: ctx.rumApplicationName,
          insightId,
          route: ctx.route,
          dominantSignal: ctx.frustration?.dominantSignal,
          elementOrSignal: ctx.failingSelector,
        };

      case RumUxFixKind.WebVitals: {
        if (!ctx.webVitals || !isCoreWebVitalKey(ctx.webVitals.vitalKey)) {
          return null;
        }

        return {
          kind: RumUxFixKind.WebVitals,
          rumApplicationId,
          rumApplicationName: ctx.rumApplicationName,
          insightId,
          route: ctx.route,
          vitalKey: ctx.webVitals.vitalKey,
          vitalName:
            ctx.webVitals.metricName ||
            CORE_WEB_VITAL_RULES[ctx.webVitals.vitalKey].aliases[0],
        };
      }

      case RumUxFixKind.Funnel: {
        if (!ctx.funnel) {
          return null;
        }

        return {
          kind: RumUxFixKind.Funnel,
          rumApplicationId,
          rumApplicationName: ctx.rumApplicationName,
          insightId,
          savedViewId: ctx.funnel.savedViewId,
          funnelName: ctx.funnel.funnelName,
          funnelSource: ctx.funnel.funnelSource,
          stepIndex: ctx.funnel.stepIndex,
          fromStepKind: ctx.funnel.fromStepKind,
          fromStepName: ctx.funnel.fromStepName,
          toStepKind: ctx.funnel.toStepKind,
          toStepName: ctx.funnel.toStepName,
          priorHealthyConversionRatePercent:
            ctx.funnel.baselineConversionRatePercent,
        };
      }
    }
  }

  /*
   * Only filter post-deploy RUM queries by shipped.deployedVersion when the
   * application's browser telemetry actually reports that appVersion (so a
   * deploy tagged "2.3.2" beside a browser SDK reporting "v2.3.2" or nothing
   * never produces 0 sessions / false verdicts).
   */
  public static async rumVersionToRead(data: {
    projectId: ObjectID;
    rumApplicationId: ObjectID;
    kind: RumUxFixKind;
    shipped: ShippedFix;
    now: Date;
  }): Promise<string | undefined> {
    if (!data.shipped.deployedVersion || data.kind === RumUxFixKind.Funnel) {
      return undefined;
    }

    try {
      if (data.kind === RumUxFixKind.Frustration) {
        const stmt: Statement = SQL`SELECT count() AS cnt FROM ${AnalyticsTableName.RumSession}
          WHERE projectId = ${{
            type: TableColumnType.ObjectID,
            value: data.projectId,
          }}
            AND rumApplicationId = ${{
              type: TableColumnType.ObjectID,
              value: data.rumApplicationId,
            }}
            AND startTime >= ${{
              type: TableColumnType.DateTime64,
              value: data.shipped.deployedAt,
            }}
            AND startTime <= ${{
              type: TableColumnType.DateTime64,
              value: data.now,
            }}
            AND retentionDate >= today()
            AND `;
        stmt.append(PRODUCT_ANALYTICS_SOURCE_APP_VERSION_SQL);
        stmt.append(
          SQL` = ${{
            type: TableColumnType.Text,
            value: data.shipped.deployedVersion,
          }} LIMIT 1`,
        );
        stmt.append(getStrictQuerySettings());

        const res: Results = await RumSessionService.executeQuery(stmt);
        const json: DbJSONResponse = await res.json<{
          data?: Array<JSONObject>;
        }>();
        const cnt: number = readNonNegativeInt(json.data?.[0], "cnt");

        return cnt > 0 ? data.shipped.deployedVersion : undefined;
      }

      // WebVitals: check MetricItemV3 app.version / service.version attributes.
      const stmt: Statement = SQL`SELECT count() AS cnt FROM ${AnalyticsTableName.Metric}
        WHERE projectId = ${{
          type: TableColumnType.ObjectID,
          value: data.projectId,
        }}
          AND `;
      // Written so idx_service_type skips granules of other entity types (#12641).
      stmt.append(primaryEntityTypeIs(ServiceType.RealUserMonitor));
      stmt.append(
        SQL` AND primaryEntityId = ${{
          type: TableColumnType.ObjectID,
          value: data.rumApplicationId,
        }}
          AND time >= ${{
            type: TableColumnType.DateTime64,
            value: data.shipped.deployedAt,
          }}
          AND time <= ${{
            type: TableColumnType.DateTime64,
            value: data.now,
          }}
          AND (attributes['app.version'] = ${{
            type: TableColumnType.Text,
            value: data.shipped.deployedVersion,
          }} OR attributes['service.version'] = ${{
            type: TableColumnType.Text,
            value: data.shipped.deployedVersion,
          }})
        LIMIT 1`,
      );
      stmt.append(getStrictQuerySettings());

      const res: Results = await MetricService.executeQuery(stmt);
      const json: DbJSONResponse = await res.json<{
        data?: Array<JSONObject>;
      }>();
      const cnt: number = readNonNegativeInt(json.data?.[0], "cnt");

      return cnt > 0 ? data.shipped.deployedVersion : undefined;
    } catch (error) {
      logger.debug(
        `RumUxFixWatch: could not check deployed version reporting for RUM application ${data.rumApplicationId.toString()}; reading by deploy time instead: ${error}`,
      );
      return undefined;
    }
  }

  public static async measureWindow(data: {
    projectId: ObjectID;
    kind: RumUxFixKind;
    rumApplicationId: ObjectID;
    route?: string | undefined;
    vitalKey?: CoreWebVitalKey | undefined;
    vitalName?: string | undefined;
    savedViewId?: string | undefined;
    stepIndex?: number | undefined;
    fromStepKind?: string | undefined;
    fromStepName?: string | undefined;
    toStepKind?: string | undefined;
    toStepName?: string | undefined;
    from: Date;
    to: Date;
    now: Date;
    version?: string | undefined;
  }): Promise<RumUxMeasure> {
    if (data.to.getTime() <= data.from.getTime()) {
      return { value: 0, sampleCount: 0 };
    }

    switch (data.kind) {
      case RumUxFixKind.Frustration:
        return RumUxFixWatch.measureFrustration({
          projectId: data.projectId,
          rumApplicationId: data.rumApplicationId,
          route: data.route,
          from: data.from,
          to: data.to,
          version: data.version,
        });

      case RumUxFixKind.WebVitals:
        return RumUxFixWatch.measureWebVitals({
          projectId: data.projectId,
          rumApplicationId: data.rumApplicationId,
          vitalKey: data.vitalKey || "lcp",
          vitalName: data.vitalName,
          route: data.route,
          from: data.from,
          to: data.to,
          version: data.version,
        });

      case RumUxFixKind.Funnel:
        return RumUxFixWatch.measureFunnel({
          projectId: data.projectId,
          rumApplicationId: data.rumApplicationId,
          savedViewId: data.savedViewId,
          stepIndex: data.stepIndex,
          fromStepKind: data.fromStepKind,
          fromStepName: data.fromStepName,
          toStepKind: data.toStepKind,
          toStepName: data.toStepName,
          from: data.from,
          to: data.to,
          now: data.now,
        });
    }
  }

  /*
   * Parameterized ClickHouse query over RumSessionV1 measuring session count
   * and total frustration events per route (or application-wide). Exported for
   * direct SQL/parameterization testing.
   */
  public static buildFrustrationMeasureStatement(data: {
    projectId: ObjectID;
    rumApplicationId: ObjectID;
    hasRouteFilter: boolean;
    from: Date;
    to: Date;
    version?: string | undefined;
  }): Statement {
    const routeExpr: string = productAnalyticsPageOfUrlSql("rawRoute");
    const entryExpr: string = productAnalyticsPageOfUrlSql("aggEntryUrl");
    const appVersionExpr: string = PRODUCT_ANALYTICS_SOURCE_APP_VERSION_SQL;

    if (!data.hasRouteFilter) {
      const statement: Statement = SQL`SELECT
        '' AS route,
        toFloat64(count()) AS sessionCount,
        toFloat64(sum(sessionFrustrationTotal)) AS frustrationEventCount
      FROM (
        SELECT
          sessionId,
          toInt64(argMax(rageClickCount + deadClickCount + errorClickCount + refreshRageCount + customSignalFrustrationCount, version)) AS sessionFrustrationTotal,
          argMax(`;
      statement.append(appVersionExpr);
      statement.append(`, version) AS sessionAppVersion
        FROM `);
      statement.append(
        SQL`${AnalyticsTableName.RumSession}
        WHERE projectId = ${{
          type: TableColumnType.ObjectID,
          value: data.projectId,
        }}
          AND rumApplicationId = ${{
            type: TableColumnType.ObjectID,
            value: data.rumApplicationId,
          }}
          AND startTime >= ${{
            type: TableColumnType.DateTime64,
            value: data.from,
          }}
          AND startTime <= ${{
            type: TableColumnType.DateTime64,
            value: data.to,
          }}
          AND retentionDate >= today()
        GROUP BY sessionId
      )`,
      );

      if (data.version) {
        statement.append(
          SQL` WHERE sessionAppVersion = ${{
            type: TableColumnType.Text,
            value: data.version,
          }}`,
        );
      }

      statement.append(getStrictQuerySettings());
      return statement;
    }

    const statement: Statement = SQL`SELECT
      route,
      toFloat64(count()) AS sessionCount,
      toFloat64(sum(sessionFrustrationTotal)) AS frustrationEventCount
    FROM (
      SELECT
        sessionId,
        toInt64(argMax(rageClickCount + deadClickCount + errorClickCount + refreshRageCount + customSignalFrustrationCount, version)) AS sessionFrustrationTotal,
        argMax(`;
    statement.append(appVersionExpr);
    statement.append(`, version) AS sessionAppVersion,
        argMax(entryUrl, version) AS aggEntryUrl,
        argMax(routes, version) AS aggRoutes,
        arrayDistinct(
          arrayFilter(
            normalizedRoute -> normalizedRoute != '',
            if(
              notEmpty(aggRoutes),
              arrayMap(rawRoute -> `);
    statement.append(routeExpr);
    statement.append(`, aggRoutes),
              if(aggEntryUrl != '', [`);
    statement.append(entryExpr);
    statement.append(`], ['/'])
            )
          )
        ) AS normalizedRoutes
      FROM `);
    statement.append(
      SQL`${AnalyticsTableName.RumSession}
      WHERE projectId = ${{
        type: TableColumnType.ObjectID,
        value: data.projectId,
      }}
        AND rumApplicationId = ${{
          type: TableColumnType.ObjectID,
          value: data.rumApplicationId,
        }}
        AND startTime >= ${{
          type: TableColumnType.DateTime64,
          value: data.from,
        }}
        AND startTime <= ${{
          type: TableColumnType.DateTime64,
          value: data.to,
        }}
        AND retentionDate >= today()
      GROUP BY sessionId
    )
    ARRAY JOIN if(notEmpty(normalizedRoutes), normalizedRoutes, ['/']) AS route`,
    );

    if (data.version) {
      statement.append(
        SQL` WHERE sessionAppVersion = ${{
          type: TableColumnType.Text,
          value: data.version,
        }}`,
      );
    }

    statement.append(
      SQL` GROUP BY route
    ORDER BY sessionCount DESC
    LIMIT ${{
      type: TableColumnType.Number,
      value: MAX_FRUSTRATION_ROUTES_READ,
    }}`,
    );
    statement.append(getStrictQuerySettings());
    return statement;
  }

  private static async measureFrustration(data: {
    projectId: ObjectID;
    rumApplicationId: ObjectID;
    route?: string | undefined;
    from: Date;
    to: Date;
    version?: string | undefined;
  }): Promise<RumUxMeasure> {
    const normalizedTargetRoute: string | undefined = data.route
      ? normalizeRumRouteForFingerprint(data.route)
      : undefined;
    const stmt: Statement = RumUxFixWatch.buildFrustrationMeasureStatement({
      projectId: data.projectId,
      rumApplicationId: data.rumApplicationId,
      hasRouteFilter: Boolean(normalizedTargetRoute),
      from: data.from,
      to: data.to,
      version: data.version,
    });

    const res: Results = await RumSessionService.executeQuery(stmt);
    const json: DbJSONResponse = await res.json<{ data?: Array<JSONObject> }>();

    let totalSessions: number = 0;
    let totalEvents: number = 0;

    for (const row of json.data || []) {
      if (normalizedTargetRoute) {
        const rowRoute: string = readTrimmedString(row, "route");
        if (
          !rowRoute ||
          normalizeRumRouteForFingerprint(rowRoute) !== normalizedTargetRoute
        ) {
          continue;
        }
      }

      totalSessions += readNonNegativeInt(row, "sessionCount");
      totalEvents += readNonNegativeInt(row, "frustrationEventCount");
    }

    return {
      value: totalSessions > 0 ? totalEvents / totalSessions : 0,
      sampleCount: totalSessions,
      eventCount: totalEvents,
    };
  }

  /*
   * Parameterized ClickHouse query over MetricItemV3 measuring p75 LCP, INP,
   * or CLS for a RUM application (and optional route pattern / app version).
   */
  public static buildWebVitalsMeasureStatement(data: {
    projectId: ObjectID;
    rumApplicationId: ObjectID;
    vitalKey: CoreWebVitalKey;
    vitalName?: string | undefined;
    route?: string | undefined;
    from: Date;
    to: Date;
    version?: string | undefined;
  }): Statement {
    const metricNames: Array<string> = [
      ...CORE_WEB_VITAL_RULES[data.vitalKey].aliases,
    ];
    if (data.vitalName && !metricNames.includes(data.vitalName)) {
      metricNames.push(data.vitalName);
    }

    const statement: Statement = SQL`SELECT
      toFloat64(quantile(0.75)(if(isNotNull(value), value, if(isNotNull(count) AND count > 0, sum / count, NULL)))) AS p75,
      toFloat64(countIf(isNotNull(value) OR (isNotNull(count) AND count > 0))) AS sampleCount
    FROM ${AnalyticsTableName.Metric}
    WHERE projectId = ${{
      type: TableColumnType.ObjectID,
      value: data.projectId,
    }}
      AND `;
    // Written so idx_service_type skips granules of other entity types (#12641).
    statement.append(primaryEntityTypeIs(ServiceType.RealUserMonitor));
    statement.append(
      SQL` AND primaryEntityId = ${{
        type: TableColumnType.ObjectID,
        value: data.rumApplicationId,
      }}
      AND name IN (${{
        type: TableColumnType.Text,
        value: new Includes(metricNames),
      }})
      AND time >= ${{
        type: TableColumnType.DateTime64,
        value: data.from,
      }}
      AND time <= ${{
        type: TableColumnType.DateTime64,
        value: data.to,
      }}
      AND (isNotNull(value) OR (isNotNull(count) AND count > 0))`,
    );

    if (data.route) {
      statement.append(
        SQL` AND multiIf(
          attributes[${{
            type: TableColumnType.Text,
            value: PRIMARY_ROUTE_ATTR,
          }}] != '', attributes[${{
            type: TableColumnType.Text,
            value: PRIMARY_ROUTE_ATTR,
          }}],
          attributes[${{
            type: TableColumnType.Text,
            value: FALLBACK_ROUTE_ATTR,
          }}] != '', attributes[${{
            type: TableColumnType.Text,
            value: FALLBACK_ROUTE_ATTR,
          }}],
          ''
        ) = ${{
          type: TableColumnType.Text,
          value: data.route,
        }}`,
      );
    }

    if (data.version) {
      statement.append(
        SQL` AND (attributes['app.version'] = ${{
          type: TableColumnType.Text,
          value: data.version,
        }} OR attributes['service.version'] = ${{
          type: TableColumnType.Text,
          value: data.version,
        }})`,
      );
    }

    statement.append(getStrictQuerySettings());
    return statement;
  }

  private static async measureWebVitals(data: {
    projectId: ObjectID;
    rumApplicationId: ObjectID;
    vitalKey: CoreWebVitalKey;
    vitalName?: string | undefined;
    route?: string | undefined;
    from: Date;
    to: Date;
    version?: string | undefined;
  }): Promise<RumUxMeasure> {
    const stmt: Statement = RumUxFixWatch.buildWebVitalsMeasureStatement(data);
    const res: Results = await MetricService.executeQuery(stmt);
    const json: DbJSONResponse = await res.json<{ data?: Array<JSONObject> }>();
    const row: JSONObject | undefined = json.data?.[0];

    const sampleCount: number = readNonNegativeInt(row, "sampleCount");
    const p75: number = readOptionalFiniteNumber(row, "p75") ?? 0;

    return {
      value: sampleCount > 0 ? Math.max(0, p75) : 0,
      sampleCount,
    };
  }

  /*
   * Parameterized ClickHouse query over RumProductAnalyticsEventV1 measuring
   * entered and converted sessions for an inferred funnel transition
   * (fromStepKey -> toStepKey).
   */
  public static buildInferredFunnelMeasureStatement(data: {
    projectId: ObjectID;
    rumApplicationId: ObjectID;
    fromStepKey: string;
    toStepKey: string;
    from: Date;
    to: Date;
  }): Statement {
    const statement: Statement = SQL`SELECT
      toFloat64(countIf(has(orderedSteps, ${{
        type: TableColumnType.Text,
        value: data.fromStepKey,
      }}))) AS enteredCount,
      toFloat64(countIf(has(
        arrayMap(
          idx -> (orderedSteps[idx], orderedSteps[idx + 1]),
          range(1, length(orderedSteps))
        ),
        (${{
          type: TableColumnType.Text,
          value: data.fromStepKey,
        }}, ${{
          type: TableColumnType.Text,
          value: data.toStepKey,
        }})
      ))) AS convertedCount
    FROM (
      SELECT
        sessionId,
        arraySlice(
          arrayDistinct(
            arrayMap(
              ev -> ev.2,
              arraySort(
                ev -> ev.1,
                groupArray((toUnixTimestamp64Milli(time), concat(toString(kind), ':', name)))
              )
            )
          ),
          1,
          ${{
            type: TableColumnType.Number,
            value: PRODUCT_FUNNEL_MAX_STEPS_PER_SESSION,
          }}
        ) AS orderedSteps
      FROM ${AnalyticsTableName.RumProductAnalyticsEvent}
      WHERE projectId = ${{
        type: TableColumnType.ObjectID,
        value: data.projectId,
      }}
        AND rumApplicationId = ${{
          type: TableColumnType.ObjectID,
          value: data.rumApplicationId,
        }}
        AND kind IN (${{
          type: TableColumnType.Text,
          value: new Includes([
            ProductAnalyticsEventKind.Page,
            ProductAnalyticsEventKind.Custom,
          ]),
        }})
        AND name != ''
        AND time >= ${{
          type: TableColumnType.DateTime64,
          value: data.from,
        }}
        AND time <= ${{
          type: TableColumnType.DateTime64,
          value: data.to,
        }}
      GROUP BY sessionId
    )`;
    statement.append(getStrictQuerySettings());
    return statement;
  }

  private static async measureFunnel(data: {
    projectId: ObjectID;
    rumApplicationId: ObjectID;
    savedViewId?: string | undefined;
    stepIndex?: number | undefined;
    fromStepKind?: string | undefined;
    fromStepName?: string | undefined;
    toStepKind?: string | undefined;
    toStepName?: string | undefined;
    from: Date;
    to: Date;
    now: Date;
  }): Promise<RumUxMeasure> {
    if (data.savedViewId && ObjectID.isValidUUID(data.savedViewId)) {
      const savedView: RumProductAnalyticsSavedView | null =
        await RumProductAnalyticsSavedViewService.findOneBy({
          query: {
            _id: data.savedViewId,
            projectId: data.projectId,
            rumApplicationId: data.rumApplicationId,
          },
          select: {
            _id: true,
            definition: true,
          },
          props: { isRoot: true },
        });

      if (savedView?.definition) {
        const parsed: ProductAnalyticsDefinitionRead<ProductAnalyticsFunnelDefinition> =
          readProductAnalyticsFunnelDefinition(savedView.definition);

        if (parsed.definition) {
          const completionWindowMs: number = Math.min(
            parsed.definition.windowMs,
            PRODUCT_FUNNEL_MAX_COMPLETION_WINDOW_MS,
          );
          // Apply right-censoring so entrants have time to complete the step.
          const effectiveEnd: Date =
            data.to.getTime() - completionWindowMs > data.from.getTime()
              ? new Date(data.to.getTime() - completionWindowMs)
              : data.to;

          const funnel: ProductAnalyticsFunnelDto =
            await RumProductAnalyticsEventReadService.getFunnel({
              projectId: data.projectId,
              rumApplicationId: data.rumApplicationId,
              startTime: data.from,
              endTime: effectiveEnd,
              steps: parsed.definition.steps,
              filters: parsed.definition.filters,
              windowMs: completionWindowMs,
              now: data.now,
            });

          const stepIndex: number =
            data.stepIndex !== undefined && data.stepIndex >= 1
              ? data.stepIndex
              : 1;
          const fromStep: ProductAnalyticsFunnelStepDto | undefined =
            funnel.steps[stepIndex - 1];
          const toStep: ProductAnalyticsFunnelStepDto | undefined =
            funnel.steps[stepIndex];

          if (fromStep && toStep) {
            const entered: number = Math.max(0, Math.floor(fromStep.people));
            const converted: number = Math.max(
              0,
              Math.min(entered, Math.floor(toStep.people)),
            );

            return {
              value: entered > 0 ? (converted / entered) * 100 : 0,
              sampleCount: entered,
              convertedCount: converted,
            };
          }
        }
      }
    }

    if (
      !data.fromStepKind ||
      !data.fromStepName ||
      !data.toStepKind ||
      !data.toStepName
    ) {
      return { value: 0, sampleCount: 0 };
    }

    const fromStepKey: string = `${data.fromStepKind}:${data.fromStepName}`;
    const toStepKey: string = `${data.toStepKind}:${data.toStepName}`;
    const stmt: Statement = RumUxFixWatch.buildInferredFunnelMeasureStatement({
      projectId: data.projectId,
      rumApplicationId: data.rumApplicationId,
      fromStepKey,
      toStepKey,
      from: data.from,
      to: data.to,
    });

    const res: Results =
      await RumProductAnalyticsEventService.executeQuery(stmt);
    const json: DbJSONResponse = await res.json<{ data?: Array<JSONObject> }>();
    const row: JSONObject | undefined = json.data?.[0];

    const entered: number = readNonNegativeInt(row, "enteredCount");
    const converted: number = Math.min(
      entered,
      readNonNegativeInt(row, "convertedCount"),
    );

    return {
      value: entered > 0 ? (converted / entered) * 100 : 0,
      sampleCount: entered,
      convertedCount: converted,
    };
  }
}
