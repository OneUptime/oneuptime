import ChangeEvent from "../../../../../../Models/AnalyticsModels/ChangeEvent";
import { SpanStatus } from "../../../../../../Models/AnalyticsModels/Span";
import RumProductAnalyticsSavedView from "../../../../../../Models/DatabaseModels/RumProductAnalyticsSavedView";
import {
  ProductFunnelCorrelationEvidence,
  RumUxReleaseCorrelationEvidence,
} from "../../../../../../Types/AI/AIInsightEvidence";
import AIInsightSeverity from "../../../../../../Types/AI/AIInsightSeverity";
import AIInsightType from "../../../../../../Types/AI/AIInsightType";
import AnalyticsTableName from "../../../../../../Types/AnalyticsDatabase/AnalyticsTableName";
import TableColumnType from "../../../../../../Types/AnalyticsDatabase/TableColumnType";
import Includes from "../../../../../../Types/BaseDatabase/Includes";
import OneUptimeDate from "../../../../../../Types/Date";
import { JSONObject } from "../../../../../../Types/JSON";
import ObjectID from "../../../../../../Types/ObjectID";
import {
  ProductAnalyticsFunnelDto,
  ProductAnalyticsFunnelStepDto,
} from "../../../../../../Types/Rum/ProductAnalyticsEventReads";
import { ProductAnalyticsEventKind } from "../../../../../../Types/Rum/ProductAnalyticsEvents";
import {
  ProductAnalyticsDefinitionRead,
  ProductAnalyticsFunnelDefinition,
  ProductAnalyticsSavedViewType,
  readProductAnalyticsFunnelDefinition,
} from "../../../../../../Types/Rum/ProductAnalyticsSavedViews";
import ServiceType from "../../../../../../Types/Telemetry/ServiceType";
import {
  DbJSONResponse,
  Results,
} from "../../../../../Services/AnalyticsDatabaseService";
import RumProductAnalyticsEventService from "../../../../../Services/RumProductAnalyticsEventService";
import RumProductAnalyticsSavedViewService from "../../../../../Services/RumProductAnalyticsSavedViewService";
import RumProductAnalyticsSessionService from "../../../../../Services/RumProductAnalyticsSessionService";
import SpanService from "../../../../../Services/SpanService";
import {
  getQuerySettings,
  INTERACTIVE_READ_TIME_LIMIT,
} from "../../../../AnalyticsDatabase/QuerySettingsHelper";
import { SQL, Statement } from "../../../../AnalyticsDatabase/Statement";
import logger from "../../../../Logger";
import { primaryEntityTypeIs } from "../../../../Telemetry/PrimaryEntityTypeCondition";
import RumProductAnalyticsEventReadService from "../../../../RumProductAnalytics/RumProductAnalyticsEventReadService";
import {
  InsightCandidate,
  InsightDetector,
  InsightScanContext,
} from "../Types";
import {
  ActiveRumApplication,
  formatCodeSpan,
  formatReleaseCorrelationBullet,
  loadActiveRumApplications,
  loadRecentChangeEvents,
  matchReleaseCorrelation,
  normalizeRumRouteForFingerprint,
  normalizeSensitivityMultiplier,
  readNonNegativeInt,
  readOptionalFiniteNumber,
  readTrimmedString,
  roundTo,
} from "./RumUxHelpers";

/*
 * ProductFunnelDrop — deterministic zero-LLM detector flagging significant
 * step-conversion drops in product analytics funnels (both team-saved funnels
 * in RumProductAnalyticsSavedView and inferred multi-step transitions over
 * RumProductAnalyticsEventV1), enriched with client-error, slow/failing
 * network span, and release/deploy correlation.
 *
 * Right-censoring protection: for saved funnels, the recent entry window is
 * offset back by the effective completion window (capped at 1h) so entrants
 * in both recent and baseline windows have the exact same time to convert.
 */

export const PRODUCT_FUNNEL_RECENT_WINDOW_HOURS: number = 6;
export const PRODUCT_FUNNEL_BASELINE_WINDOW_HOURS: number = 24;
export const PRODUCT_FUNNEL_MAX_COMPLETION_WINDOW_MS: number = 60 * 60 * 1000;

// Noise floors: require statistically meaningful volume before flagging.
export const PRODUCT_FUNNEL_MIN_ENTERED_SESSIONS: number = 30;
export const PRODUCT_FUNNEL_MIN_BASELINE_CONVERTED: number = 5;
export const PRODUCT_FUNNEL_MIN_INFERRED_BASELINE_RATE: number = 0.1;

// Conversion-drop thresholds (>= 15pp absolute OR >= 25% relative with >= 5pp floor).
export const PRODUCT_FUNNEL_MIN_PP_DROP: number = 15;
export const PRODUCT_FUNNEL_MIN_RELATIVE_DROP_PERCENT: number = 25;
export const PRODUCT_FUNNEL_MIN_PP_DROP_FOR_RELATIVE: number = 5;

// Severity escalation thresholds.
export const PRODUCT_FUNNEL_HIGH_SEVERITY_PP_DROP: number = 25;
export const PRODUCT_FUNNEL_HIGH_SEVERITY_RELATIVE_DROP_PERCENT: number = 40;

// Multi-signal correlation thresholds.
export const PRODUCT_FUNNEL_CORRELATION_MIN_ERROR_DELTA_PP: number = 2;
export const PRODUCT_FUNNEL_CORRELATION_MIN_ERROR_RATIO: number = 1.5;
export const PRODUCT_FUNNEL_CORRELATION_MIN_NETWORK_P95_MS: number = 1000;
export const PRODUCT_FUNNEL_CORRELATION_MIN_NETWORK_P95_RATIO: number = 1.5;
export const PRODUCT_FUNNEL_CORRELATION_MIN_NETWORK_ERROR_DELTA_PP: number = 2;
export const PRODUCT_FUNNEL_CORRELATION_MIN_SESSIONS: number = 10;
export const PRODUCT_FUNNEL_CORRELATION_MIN_SPANS: number = 10;

// Query & emission caps.
export const PRODUCT_FUNNEL_MAX_SAVED_FUNNELS: number = 20;
export const PRODUCT_FUNNEL_MAX_STEPS_PER_SESSION: number = 15;
export const PRODUCT_FUNNEL_MAX_INFERRED_ROWS: number = 150;
export const PRODUCT_FUNNEL_MAX_INSIGHTS: number = 5;

export interface FunnelStepComparisonInput {
  stepIndex: number;
  fromStepKind: string;
  fromStepName: string;
  toStepKind: string;
  toStepName: string;
  recentEntered: number;
  recentConverted: number;
  baselineEntered: number;
  baselineConverted: number;
}

export interface FunnelStepDropDecision {
  isDrop: boolean;
  stepIndex: number;
  fromStepKind: string;
  fromStepName: string;
  toStepKind: string;
  toStepName: string;
  recentEntered: number;
  recentConverted: number;
  recentConversionRatePercent: number;
  baselineEntered: number;
  baselineConverted: number;
  baselineConversionRatePercent: number;
  percentagePointDrop: number;
  relativeDropPercent: number;
  severity: AIInsightSeverity;
}

export interface InferredStepEntryRow {
  rumApplicationId: string;
  stepKey: string;
  recentEntered: number;
  baselineEntered: number;
}

export interface InferredTransitionRow {
  rumApplicationId: string;
  fromStepKey: string;
  toStepKey: string;
  recentConverted: number;
  baselineConverted: number;
}

export interface RumSessionErrorSummary {
  rumApplicationId: string;
  recentSessions: number;
  recentErrorSessions: number;
  baselineSessions: number;
  baselineErrorSessions: number;
  recentAppVersion?: string | undefined;
  baselineAppVersion?: string | undefined;
}

export interface RumNetworkSpanSummary {
  rumApplicationId: string;
  recentSpans: number;
  recentErrorSpans: number;
  recentP95Ms: number;
  baselineSpans: number;
  baselineErrorSpans: number;
  baselineP95Ms: number;
}

interface QualifiedFunnelDrop {
  app: ActiveRumApplication;
  savedViewId?: string | undefined;
  funnelName: string;
  funnelSource: "saved-funnel" | "inferred-transition";
  funnelKey: string;
  decision: FunnelStepDropDecision;
  windowStart: Date;
  windowEnd: Date;
  baselineStart: Date;
  baselineEnd: Date;
}

function parseStepKey(stepKey: string): { kind: string; name: string } {
  const colonIndex: number = stepKey.indexOf(":");
  if (colonIndex === -1) {
    return { kind: ProductAnalyticsEventKind.Custom, name: stepKey };
  }
  return {
    kind: stepKey.slice(0, colonIndex),
    name: stepKey.slice(colonIndex + 1),
  };
}

function normalizeStepToken(kind: string, name: string): string {
  if (kind === ProductAnalyticsEventKind.Page) {
    return `page:${normalizeRumRouteForFingerprint(name)}`;
  }
  const clean: string = (name || "")
    .trim()
    .toLowerCase()
    .replace(/\s+/g, "_")
    .slice(0, 80);
  return `${(kind || "event").trim().toLowerCase()}:${clean || "unnamed"}`;
}

function formatStepLabel(kind: string, name: string): string {
  if (kind === ProductAnalyticsEventKind.Session) {
    return "Session start";
  }
  return name || kind;
}

export default class ProductFunnelDropDetector implements InsightDetector {
  public insightType: AIInsightType = AIInsightType.ProductFunnelDrop;

  /*
   * Pure decision for one funnel step transition (Step i-1 -> Step i).
   * Flags drop when entered volume clears floor in both windows and conversion
   * fell by >= 15pp OR >= 25% relative (with >= 5pp minimum absolute drop),
   * scaled by adaptive sensitivityMultiplier.
   */
  public static evaluateStepDrop(
    input: FunnelStepComparisonInput,
    sensitivityMultiplier: number = 1,
  ): FunnelStepDropDecision {
    const effectiveSensitivity: number = normalizeSensitivityMultiplier(
      sensitivityMultiplier,
    );

    const recentEntered: number = Math.max(0, Math.floor(input.recentEntered));
    const recentConverted: number = Math.max(
      0,
      Math.min(recentEntered, Math.floor(input.recentConverted)),
    );
    const baselineEntered: number = Math.max(
      0,
      Math.floor(input.baselineEntered),
    );
    const baselineConverted: number = Math.max(
      0,
      Math.min(baselineEntered, Math.floor(input.baselineConverted)),
    );

    const recentRate: number =
      recentEntered > 0 ? recentConverted / recentEntered : 0;
    const baselineRate: number =
      baselineEntered > 0 ? baselineConverted / baselineEntered : 0;

    const recentRatePercent: number = recentRate * 100;
    const baselineRatePercent: number = baselineRate * 100;
    const percentagePointDrop: number = baselineRatePercent - recentRatePercent;
    const relativeDropPercent: number =
      baselineRate > 0 ? ((baselineRate - recentRate) / baselineRate) * 100 : 0;

    if (
      recentEntered < PRODUCT_FUNNEL_MIN_ENTERED_SESSIONS ||
      baselineEntered < PRODUCT_FUNNEL_MIN_ENTERED_SESSIONS ||
      baselineConverted < PRODUCT_FUNNEL_MIN_BASELINE_CONVERTED ||
      baselineRate <= 0 ||
      percentagePointDrop <= 0
    ) {
      return {
        isDrop: false,
        stepIndex: input.stepIndex,
        fromStepKind: input.fromStepKind,
        fromStepName: input.fromStepName,
        toStepKind: input.toStepKind,
        toStepName: input.toStepName,
        recentEntered,
        recentConverted,
        recentConversionRatePercent: recentRatePercent,
        baselineEntered,
        baselineConverted,
        baselineConversionRatePercent: baselineRatePercent,
        percentagePointDrop,
        relativeDropPercent,
        severity: AIInsightSeverity.Medium,
      };
    }

    const minPpDrop: number = Math.min(
      95,
      PRODUCT_FUNNEL_MIN_PP_DROP * effectiveSensitivity,
    );
    const minRelativeDrop: number = Math.min(
      95,
      PRODUCT_FUNNEL_MIN_RELATIVE_DROP_PERCENT * effectiveSensitivity,
    );

    const clearsPpThreshold: boolean = percentagePointDrop >= minPpDrop;
    const clearsRelativeThreshold: boolean =
      relativeDropPercent >= minRelativeDrop &&
      percentagePointDrop >= PRODUCT_FUNNEL_MIN_PP_DROP_FOR_RELATIVE;

    const isDrop: boolean = clearsPpThreshold || clearsRelativeThreshold;

    const isHigh: boolean =
      percentagePointDrop >= PRODUCT_FUNNEL_HIGH_SEVERITY_PP_DROP ||
      relativeDropPercent >= PRODUCT_FUNNEL_HIGH_SEVERITY_RELATIVE_DROP_PERCENT;

    return {
      isDrop,
      stepIndex: input.stepIndex,
      fromStepKind: input.fromStepKind,
      fromStepName: input.fromStepName,
      toStepKind: input.toStepKind,
      toStepName: input.toStepName,
      recentEntered,
      recentConverted,
      recentConversionRatePercent: recentRatePercent,
      baselineEntered,
      baselineConverted,
      baselineConversionRatePercent: baselineRatePercent,
      percentagePointDrop,
      relativeDropPercent,
      severity: isHigh ? AIInsightSeverity.High : AIInsightSeverity.Medium,
    };
  }

  /*
   * Compare two ProductAnalyticsFunnelDto responses (recent vs baseline) and
   * return the worst qualifying step conversion drop, or null if healthy.
   */
  public static evaluateFunnelDtoComparison(data: {
    recent: ProductAnalyticsFunnelDto;
    baseline: ProductAnalyticsFunnelDto;
    sensitivityMultiplier?: number | undefined;
  }): FunnelStepDropDecision | null {
    const stepCount: number = Math.min(
      data.recent.steps.length,
      data.baseline.steps.length,
    );

    if (stepCount < 2) {
      return null;
    }

    let worst: FunnelStepDropDecision | null = null;

    for (let index: number = 1; index < stepCount; index++) {
      const recentFrom: ProductAnalyticsFunnelStepDto = data.recent.steps[
        index - 1
      ] as ProductAnalyticsFunnelStepDto;
      const recentTo: ProductAnalyticsFunnelStepDto = data.recent.steps[
        index
      ] as ProductAnalyticsFunnelStepDto;
      const baselineFrom: ProductAnalyticsFunnelStepDto = data.baseline.steps[
        index - 1
      ] as ProductAnalyticsFunnelStepDto;
      const baselineTo: ProductAnalyticsFunnelStepDto = data.baseline.steps[
        index
      ] as ProductAnalyticsFunnelStepDto;

      const decision: FunnelStepDropDecision =
        ProductFunnelDropDetector.evaluateStepDrop(
          {
            stepIndex: index,
            fromStepKind: recentFrom.kind,
            fromStepName: recentFrom.name,
            toStepKind: recentTo.kind,
            toStepName: recentTo.name,
            recentEntered: recentFrom.people,
            recentConverted: recentTo.people,
            baselineEntered: baselineFrom.people,
            baselineConverted: baselineTo.people,
          },
          data.sensitivityMultiplier,
        );

      if (!decision.isDrop) {
        continue;
      }

      if (
        !worst ||
        decision.percentagePointDrop > worst.percentagePointDrop ||
        (decision.percentagePointDrop === worst.percentagePointDrop &&
          decision.relativeDropPercent > worst.relativeDropPercent)
      ) {
        worst = decision;
      }
    }

    return worst;
  }

  /*
   * Join inferred step-entry counts and consecutive transitions from
   * RumProductAnalyticsEventV1, filtering out low-baseline transitions (< 10%
   * normal transition rate) and returning qualifying drops.
   */
  public static evaluateInferredTransitions(data: {
    entries: Array<InferredStepEntryRow>;
    transitions: Array<InferredTransitionRow>;
    sensitivityMultiplier?: number | undefined;
  }): Array<{ rumApplicationId: string; decision: FunnelStepDropDecision }> {
    const entryByKey: Map<string, InferredStepEntryRow> = new Map();
    for (const entry of data.entries) {
      entryByKey.set(
        `${entry.rumApplicationId.toLowerCase()}\u0000${entry.stepKey}`,
        entry,
      );
    }

    const drops: Array<{
      rumApplicationId: string;
      decision: FunnelStepDropDecision;
    }> = [];

    for (const transition of data.transitions) {
      if (transition.fromStepKey === transition.toStepKey) {
        continue;
      }

      const entry: InferredStepEntryRow | undefined = entryByKey.get(
        `${transition.rumApplicationId.toLowerCase()}\u0000${transition.fromStepKey}`,
      );
      if (!entry || entry.baselineEntered <= 0) {
        continue;
      }

      const baselineRate: number =
        transition.baselineConverted / entry.baselineEntered;
      if (baselineRate < PRODUCT_FUNNEL_MIN_INFERRED_BASELINE_RATE) {
        continue;
      }

      const fromStep: { kind: string; name: string } = parseStepKey(
        transition.fromStepKey,
      );
      const toStep: { kind: string; name: string } = parseStepKey(
        transition.toStepKey,
      );

      const decision: FunnelStepDropDecision =
        ProductFunnelDropDetector.evaluateStepDrop(
          {
            stepIndex: 1,
            fromStepKind: fromStep.kind,
            fromStepName: fromStep.name,
            toStepKind: toStep.kind,
            toStepName: toStep.name,
            recentEntered: entry.recentEntered,
            recentConverted: transition.recentConverted,
            baselineEntered: entry.baselineEntered,
            baselineConverted: transition.baselineConverted,
          },
          data.sensitivityMultiplier,
        );

      if (decision.isDrop) {
        drops.push({
          rumApplicationId: transition.rumApplicationId,
          decision,
        });
      }
    }

    return drops;
  }

  /*
   * Pure multi-signal correlation: evaluates whether a funnel drop coincided
   * with rising client errors, slow/failing browser network spans, or a
   * recent release/deploy.
   */
  public static evaluateCorrelation(data: {
    sessionErrors?: RumSessionErrorSummary | undefined;
    networkSpans?: RumNetworkSpanSummary | undefined;
    release?: RumUxReleaseCorrelationEvidence | undefined;
  }): ProductFunnelCorrelationEvidence | undefined {
    const reasons: Array<string> = [];
    const correlation: ProductFunnelCorrelationEvidence = { reasons };

    if (
      data.sessionErrors &&
      data.sessionErrors.recentSessions >=
        PRODUCT_FUNNEL_CORRELATION_MIN_SESSIONS &&
      data.sessionErrors.baselineSessions >=
        PRODUCT_FUNNEL_CORRELATION_MIN_SESSIONS
    ) {
      const recentErrorPct: number =
        (data.sessionErrors.recentErrorSessions /
          data.sessionErrors.recentSessions) *
        100;
      const baselineErrorPct: number =
        (data.sessionErrors.baselineErrorSessions /
          data.sessionErrors.baselineSessions) *
        100;
      const errorDeltaPp: number = recentErrorPct - baselineErrorPct;
      const errorRatioMet: boolean =
        baselineErrorPct === 0 ||
        recentErrorPct >=
          baselineErrorPct * PRODUCT_FUNNEL_CORRELATION_MIN_ERROR_RATIO;

      if (
        errorDeltaPp >= PRODUCT_FUNNEL_CORRELATION_MIN_ERROR_DELTA_PP &&
        errorRatioMet
      ) {
        correlation.recentErrorSessionRatePercent = roundTo(recentErrorPct, 2);
        correlation.baselineErrorSessionRatePercent = roundTo(
          baselineErrorPct,
          2,
        );
        correlation.errorRateDeltaPercentagePoints = roundTo(errorDeltaPp, 2);
        reasons.push(
          `client error session rate rose from ${baselineErrorPct.toFixed(1)}% to ${recentErrorPct.toFixed(1)}% (+${errorDeltaPp.toFixed(1)}pp)`,
        );
      }
    }

    if (
      data.networkSpans &&
      data.networkSpans.recentSpans >= PRODUCT_FUNNEL_CORRELATION_MIN_SPANS &&
      data.networkSpans.baselineSpans >= PRODUCT_FUNNEL_CORRELATION_MIN_SPANS
    ) {
      const recentP95: number = data.networkSpans.recentP95Ms;
      const baselineP95: number = data.networkSpans.baselineP95Ms;

      if (
        Number.isFinite(recentP95) &&
        Number.isFinite(baselineP95) &&
        recentP95 >= PRODUCT_FUNNEL_CORRELATION_MIN_NETWORK_P95_MS &&
        baselineP95 > 0 &&
        recentP95 >=
          baselineP95 * PRODUCT_FUNNEL_CORRELATION_MIN_NETWORK_P95_RATIO
      ) {
        correlation.recentNetworkP95Ms = roundTo(recentP95, 1);
        correlation.baselineNetworkP95Ms = roundTo(baselineP95, 1);
        reasons.push(
          `browser network p95 latency rose from ${Math.round(baselineP95)}\u00A0ms to ${Math.round(recentP95)}\u00A0ms`,
        );
      }

      const recentNetErrPct: number =
        (data.networkSpans.recentErrorSpans / data.networkSpans.recentSpans) *
        100;
      const baselineNetErrPct: number =
        (data.networkSpans.baselineErrorSpans /
          data.networkSpans.baselineSpans) *
        100;
      const netErrDeltaPp: number = recentNetErrPct - baselineNetErrPct;

      if (
        netErrDeltaPp >=
          PRODUCT_FUNNEL_CORRELATION_MIN_NETWORK_ERROR_DELTA_PP &&
        (baselineNetErrPct === 0 ||
          recentNetErrPct >=
            baselineNetErrPct * PRODUCT_FUNNEL_CORRELATION_MIN_ERROR_RATIO)
      ) {
        correlation.recentNetworkErrorRatePercent = roundTo(recentNetErrPct, 2);
        correlation.baselineNetworkErrorRatePercent = roundTo(
          baselineNetErrPct,
          2,
        );
        reasons.push(
          `browser network error rate rose from ${baselineNetErrPct.toFixed(1)}% to ${recentNetErrPct.toFixed(1)}% (+${netErrDeltaPp.toFixed(1)}pp)`,
        );
      }
    }

    if (data.release) {
      correlation.release = data.release;
      const releaseParts: Array<string> = [];
      if (data.release.changeTitle) {
        releaseParts.push(data.release.changeTitle);
      }
      if (data.release.appVersion) {
        releaseParts.push(
          data.release.previousAppVersion
            ? `v${data.release.previousAppVersion} -> v${data.release.appVersion}`
            : `version ${data.release.appVersion}`,
        );
      }
      reasons.push(
        `coincided with recent release${releaseParts.length > 0 ? ` (${releaseParts.join(", ")})` : ""}`,
      );
    }

    if (reasons.length === 0) {
      return undefined;
    }

    return correlation;
  }

  public static buildFingerprint(
    rumApplicationId: string,
    funnelKey: string,
    stepIndex: number,
  ): string {
    return `product-funnel:${rumApplicationId.trim().toLowerCase()}:${funnelKey}:step-${stepIndex}`;
  }

  public static buildInferredStepEntriesQuery(data: {
    projectId: ObjectID;
    rumApplicationIds: Array<ObjectID>;
    baselineStart: Date;
    recentStart: Date;
    now: Date;
  }): Statement {
    const statement: Statement = SQL`SELECT
      rumApplicationId,
      stepKey,
      toFloat64(countIf(sessionStart >= ${{
        type: TableColumnType.DateTime64,
        value: data.recentStart,
      }})) AS recentEntered,
      toFloat64(countIf(sessionStart < ${{
        type: TableColumnType.DateTime64,
        value: data.recentStart,
      }})) AS baselineEntered
    FROM (
      SELECT
        rumApplicationId,
        sessionId,
        min(time) AS sessionStart,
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
        AND rumApplicationId IN (${{
          type: TableColumnType.ObjectID,
          value: new Includes(data.rumApplicationIds),
        }})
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
          value: data.baselineStart,
        }}
        AND time <= ${{
          type: TableColumnType.DateTime64,
          value: data.now,
        }}
      GROUP BY rumApplicationId, sessionId
    )
    ARRAY JOIN orderedSteps AS stepKey
    GROUP BY rumApplicationId, stepKey
    HAVING recentEntered >= ${{
      type: TableColumnType.Number,
      value: PRODUCT_FUNNEL_MIN_ENTERED_SESSIONS,
    }}
      AND baselineEntered >= ${{
        type: TableColumnType.Number,
        value: PRODUCT_FUNNEL_MIN_ENTERED_SESSIONS,
      }}
    ORDER BY recentEntered DESC
    LIMIT ${{
      type: TableColumnType.Number,
      value: PRODUCT_FUNNEL_MAX_INFERRED_ROWS,
    }}`;

    statement.append(getQuerySettings({ ...INTERACTIVE_READ_TIME_LIMIT }));
    return statement;
  }

  public static buildInferredTransitionsQuery(data: {
    projectId: ObjectID;
    rumApplicationIds: Array<ObjectID>;
    baselineStart: Date;
    recentStart: Date;
    now: Date;
  }): Statement {
    const statement: Statement = SQL`SELECT
      rumApplicationId,
      stepPair.1 AS fromStepKey,
      stepPair.2 AS toStepKey,
      toFloat64(countIf(sessionStart >= ${{
        type: TableColumnType.DateTime64,
        value: data.recentStart,
      }})) AS recentConverted,
      toFloat64(countIf(sessionStart < ${{
        type: TableColumnType.DateTime64,
        value: data.recentStart,
      }})) AS baselineConverted
    FROM (
      SELECT
        rumApplicationId,
        sessionStart,
        arrayMap(
          idx -> (orderedSteps[idx], orderedSteps[idx + 1]),
          range(1, length(orderedSteps))
        ) AS stepPairs
      FROM (
        SELECT
          rumApplicationId,
          sessionId,
          min(time) AS sessionStart,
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
          AND rumApplicationId IN (${{
            type: TableColumnType.ObjectID,
            value: new Includes(data.rumApplicationIds),
          }})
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
            value: data.baselineStart,
          }}
          AND time <= ${{
            type: TableColumnType.DateTime64,
            value: data.now,
          }}
        GROUP BY rumApplicationId, sessionId
        HAVING length(orderedSteps) >= 2
      )
    )
    ARRAY JOIN stepPairs AS stepPair
    GROUP BY rumApplicationId, fromStepKey, toStepKey
    HAVING baselineConverted >= ${{
      type: TableColumnType.Number,
      value: PRODUCT_FUNNEL_MIN_BASELINE_CONVERTED,
    }}
    ORDER BY baselineConverted DESC
    LIMIT ${{
      type: TableColumnType.Number,
      value: PRODUCT_FUNNEL_MAX_INFERRED_ROWS,
    }}`;

    statement.append(getQuerySettings({ ...INTERACTIVE_READ_TIME_LIMIT }));
    return statement;
  }

  public static buildSessionErrorsQuery(data: {
    projectId: ObjectID;
    rumApplicationIds: Array<ObjectID>;
    baselineStart: Date;
    recentStart: Date;
    now: Date;
  }): Statement {
    const statement: Statement = SQL`SELECT
      rumApplicationId,
      toFloat64(countIf(sessionStart >= ${{
        type: TableColumnType.DateTime64,
        value: data.recentStart,
      }})) AS recentSessions,
      toFloat64(countIf(sessionStart >= ${{
        type: TableColumnType.DateTime64,
        value: data.recentStart,
      }} AND sessionErrors > 0)) AS recentErrorSessions,
      toFloat64(countIf(sessionStart < ${{
        type: TableColumnType.DateTime64,
        value: data.recentStart,
      }})) AS baselineSessions,
      toFloat64(countIf(sessionStart < ${{
        type: TableColumnType.DateTime64,
        value: data.recentStart,
      }} AND sessionErrors > 0)) AS baselineErrorSessions,
      arrayElement(topKIf(1)(sessionAppVersion, sessionStart >= ${{
        type: TableColumnType.DateTime64,
        value: data.recentStart,
      }} AND sessionAppVersion != ''), 1) AS recentAppVersion,
      arrayElement(topKIf(1)(sessionAppVersion, sessionStart < ${{
        type: TableColumnType.DateTime64,
        value: data.recentStart,
      }} AND sessionAppVersion != ''), 1) AS baselineAppVersion
    FROM (
      SELECT
        rumApplicationId,
        sessionId,
        startTime AS sessionStart,
        max(errorCount) AS sessionErrors,
        max(appVersion) AS sessionAppVersion
      FROM ${AnalyticsTableName.RumProductAnalyticsSession}
      WHERE projectId = ${{
        type: TableColumnType.ObjectID,
        value: data.projectId,
      }}
        AND rumApplicationId IN (${{
          type: TableColumnType.ObjectID,
          value: new Includes(data.rumApplicationIds),
        }})
        AND startTime >= ${{
          type: TableColumnType.DateTime64,
          value: data.baselineStart,
        }}
        AND startTime <= ${{
          type: TableColumnType.DateTime64,
          value: data.now,
        }}
      GROUP BY rumApplicationId, sessionId, startTime
    )
    GROUP BY rumApplicationId`;

    statement.append(getQuerySettings({ ...INTERACTIVE_READ_TIME_LIMIT }));
    return statement;
  }

  public static buildNetworkSpansQuery(data: {
    projectId: ObjectID;
    rumApplicationIds: Array<ObjectID>;
    baselineStart: Date;
    recentStart: Date;
    now: Date;
  }): Statement {
    const statement: Statement = SQL`SELECT
      primaryEntityId AS rumApplicationId,
      toFloat64(countIf(startTime >= ${{
        type: TableColumnType.DateTime64,
        value: data.recentStart,
      }})) AS recentSpans,
      toFloat64(countIf(startTime >= ${{
        type: TableColumnType.DateTime64,
        value: data.recentStart,
      }} AND statusCode = ${{
        type: TableColumnType.Number,
        value: SpanStatus.Error,
      }})) AS recentErrorSpans,
      toFloat64(ifNotFinite(quantileIf(0.95)(durationUnixNano / 1000000.0, startTime >= ${{
        type: TableColumnType.DateTime64,
        value: data.recentStart,
      }}), 0)) AS recentP95Ms,
      toFloat64(countIf(startTime < ${{
        type: TableColumnType.DateTime64,
        value: data.recentStart,
      }})) AS baselineSpans,
      toFloat64(countIf(startTime < ${{
        type: TableColumnType.DateTime64,
        value: data.recentStart,
      }} AND statusCode = ${{
        type: TableColumnType.Number,
        value: SpanStatus.Error,
      }})) AS baselineErrorSpans,
      toFloat64(ifNotFinite(quantileIf(0.95)(durationUnixNano / 1000000.0, startTime < ${{
        type: TableColumnType.DateTime64,
        value: data.recentStart,
      }}), 0)) AS baselineP95Ms
    FROM ${AnalyticsTableName.Span}
    WHERE projectId = ${{
      type: TableColumnType.ObjectID,
      value: data.projectId,
    }}
      AND `;

    // Written so idx_service_type skips granules of other entity types (#12641).
    statement.append(primaryEntityTypeIs(ServiceType.RealUserMonitor));
    statement.append(
      SQL` AND primaryEntityId IN (${{
        type: TableColumnType.ObjectID,
        value: new Includes(data.rumApplicationIds),
      }})
      AND startTime >= ${{
        type: TableColumnType.DateTime64,
        value: data.baselineStart,
      }}
      AND startTime <= ${{
        type: TableColumnType.DateTime64,
        value: data.now,
      }}
    GROUP BY primaryEntityId`,
    );

    statement.append(getQuerySettings({ ...INTERACTIVE_READ_TIME_LIMIT }));
    return statement;
  }

  public static buildCandidate(data: {
    drop: QualifiedFunnelDrop;
    correlation?: ProductFunnelCorrelationEvidence | undefined;
  }): InsightCandidate {
    const { drop, correlation } = data;
    const { decision } = drop;
    const fromLabel: string = formatStepLabel(
      decision.fromStepKind,
      decision.fromStepName,
    );
    const toLabel: string = formatStepLabel(
      decision.toStepKind,
      decision.toStepName,
    );

    const hasCorrelation: boolean = Boolean(
      correlation && correlation.reasons.length > 0,
    );
    const severity: AIInsightSeverity =
      decision.severity === AIInsightSeverity.High ||
      (hasCorrelation &&
        decision.percentagePointDrop >= PRODUCT_FUNNEL_MIN_PP_DROP)
        ? AIInsightSeverity.High
        : AIInsightSeverity.Medium;

    const detailLines: Array<string> = [
      `**Product funnel conversion drop in ${formatCodeSpan(drop.app.name)}**`,
      "",
      `- Funnel: ${formatCodeSpan(drop.funnelName)} (${drop.funnelSource === "saved-funnel" ? "saved funnel" : "inferred product flow"})`,
      `- Regressing step: ${formatCodeSpan(fromLabel)} -> ${formatCodeSpan(toLabel)}`,
      `- Conversion drop: **${decision.baselineConversionRatePercent.toFixed(1)}% -> ${decision.recentConversionRatePercent.toFixed(1)}%** (-${decision.percentagePointDrop.toFixed(1)}pp, -${decision.relativeDropPercent.toFixed(1)}% relative)`,
    ];

    if (correlation && correlation.reasons.length > 0) {
      detailLines.push("", "**Correlated signals:**");
      for (const reason of correlation.reasons) {
        detailLines.push(`- ${reason}`);
      }
      const releaseBullet: string | null = formatReleaseCorrelationBullet(
        correlation.release,
      );
      if (releaseBullet) {
        detailLines.push(releaseBullet);
      }
    }

    detailLines.push(
      "",
      "| Window | Entered | Converted | Conversion rate |",
      "| --- | --- | --- | --- |",
      `| Recent (${PRODUCT_FUNNEL_RECENT_WINDOW_HOURS}h) | ${decision.recentEntered} | ${decision.recentConverted} | ${decision.recentConversionRatePercent.toFixed(1)}% |`,
      `| Baseline (prior ${PRODUCT_FUNNEL_BASELINE_WINDOW_HOURS}h) | ${decision.baselineEntered} | ${decision.baselineConverted} | ${decision.baselineConversionRatePercent.toFixed(1)}% |`,
    );

    return {
      insightType: AIInsightType.ProductFunnelDrop,
      fingerprint: ProductFunnelDropDetector.buildFingerprint(
        drop.app.id,
        drop.funnelKey,
        decision.stepIndex,
      ),
      title: `Funnel conversion drop: ${drop.funnelName} (${fromLabel} -> ${toLabel}) fell -${decision.percentagePointDrop.toFixed(1)}pp in ${drop.app.name}`,
      detailMarkdown: detailLines.join("\n"),
      severity,
      serviceName: drop.app.name,
      evidence: {
        productFunnel: {
          rumApplicationId: drop.app.id,
          rumApplicationName: drop.app.name,
          ...(drop.savedViewId ? { savedViewId: drop.savedViewId } : {}),
          funnelName: drop.funnelName,
          funnelSource: drop.funnelSource,
          stepIndex: decision.stepIndex,
          fromStepKind: decision.fromStepKind,
          fromStepName: decision.fromStepName,
          toStepKind: decision.toStepKind,
          toStepName: decision.toStepName,
          windowStartTime: drop.windowStart.toISOString(),
          windowEndTime: drop.windowEnd.toISOString(),
          baselineStartTime: drop.baselineStart.toISOString(),
          baselineEndTime: drop.baselineEnd.toISOString(),
          recentEnteredCount: decision.recentEntered,
          recentConvertedCount: decision.recentConverted,
          recentConversionRatePercent: roundTo(
            decision.recentConversionRatePercent,
            2,
          ),
          baselineEnteredCount: decision.baselineEntered,
          baselineConvertedCount: decision.baselineConverted,
          baselineConversionRatePercent: roundTo(
            decision.baselineConversionRatePercent,
            2,
          ),
          percentagePointDrop: roundTo(decision.percentagePointDrop, 2),
          relativeDropPercent: roundTo(decision.relativeDropPercent, 2),
          ...(correlation ? { correlation } : {}),
        },
      },
    };
  }

  public async detect(
    context: InsightScanContext,
  ): Promise<Array<InsightCandidate>> {
    const apps: Array<ActiveRumApplication> = await loadActiveRumApplications(
      context.projectId,
    );

    if (apps.length === 0) {
      return [];
    }

    const appById: Map<string, ActiveRumApplication> = new Map<
      string,
      ActiveRumApplication
    >();
    for (const app of apps) {
      appById.set(app.id.toLowerCase(), app);
    }

    const qualifiedDrops: Array<QualifiedFunnelDrop> = [];
    const appsWithSavedFunnels: Set<string> = new Set<string>();

    // Path A: evaluate team-saved funnels from RumProductAnalyticsSavedView.
    let savedViews: Array<RumProductAnalyticsSavedView> = [];
    try {
      savedViews = await RumProductAnalyticsSavedViewService.findBy({
        query: {
          projectId: context.projectId,
          viewType: ProductAnalyticsSavedViewType.Funnel,
        },
        select: {
          _id: true,
          name: true,
          rumApplicationId: true,
          definition: true,
        },
        limit: PRODUCT_FUNNEL_MAX_SAVED_FUNNELS,
        skip: 0,
        props: { isRoot: true },
      });
    } catch (error) {
      logger.debug(
        `ProductFunnelDropDetector: could not load saved funnels for project ${context.projectId.toString()}: ${error}`,
      );
      savedViews = [];
    }

    for (const view of savedViews) {
      const rumAppId: string | undefined = view.rumApplicationId?.toString();
      if (!rumAppId) {
        continue;
      }

      const app: ActiveRumApplication | undefined = appById.get(
        rumAppId.toLowerCase(),
      );
      if (!app) {
        continue;
      }

      const parsed: ProductAnalyticsDefinitionRead<ProductAnalyticsFunnelDefinition> =
        readProductAnalyticsFunnelDefinition(view.definition);
      if (!parsed.definition) {
        continue;
      }

      appsWithSavedFunnels.add(app.id.toLowerCase());

      const completionWindowMs: number = Math.min(
        parsed.definition.windowMs,
        PRODUCT_FUNNEL_MAX_COMPLETION_WINDOW_MS,
      );
      const recentEnd: Date = new Date(
        context.now.getTime() - completionWindowMs,
      );
      const recentStart: Date = OneUptimeDate.addRemoveHours(
        recentEnd,
        -1 * PRODUCT_FUNNEL_RECENT_WINDOW_HOURS,
      );
      const baselineStart: Date = OneUptimeDate.addRemoveHours(
        recentStart,
        -1 * PRODUCT_FUNNEL_BASELINE_WINDOW_HOURS,
      );

      try {
        const [recentFunnel, baselineFunnel]: [
          ProductAnalyticsFunnelDto,
          ProductAnalyticsFunnelDto,
        ] = await Promise.all([
          RumProductAnalyticsEventReadService.getFunnel({
            projectId: context.projectId,
            rumApplicationId: app.objectId,
            startTime: recentStart,
            endTime: recentEnd,
            steps: parsed.definition.steps,
            filters: parsed.definition.filters,
            windowMs: completionWindowMs,
            now: context.now,
          }),
          RumProductAnalyticsEventReadService.getFunnel({
            projectId: context.projectId,
            rumApplicationId: app.objectId,
            startTime: baselineStart,
            endTime: recentStart,
            steps: parsed.definition.steps,
            filters: parsed.definition.filters,
            windowMs: completionWindowMs,
            now: context.now,
          }),
        ]);

        const decision: FunnelStepDropDecision | null =
          ProductFunnelDropDetector.evaluateFunnelDtoComparison({
            recent: recentFunnel,
            baseline: baselineFunnel,
            sensitivityMultiplier: context.sensitivityMultiplier,
          });

        if (decision) {
          const savedViewId: string | undefined = (
            view.id || view._id
          )?.toString();
          qualifiedDrops.push({
            app,
            savedViewId,
            funnelName: (view.name || "Saved funnel").trim(),
            funnelSource: "saved-funnel",
            funnelKey: savedViewId
              ? `view-${savedViewId.toLowerCase()}`
              : `${normalizeStepToken(decision.fromStepKind, decision.fromStepName)}->${normalizeStepToken(decision.toStepKind, decision.toStepName)}`,
            decision,
            windowStart: recentStart,
            windowEnd: recentEnd,
            baselineStart,
            baselineEnd: recentStart,
          });
        }
      } catch (error) {
        logger.debug(
          `ProductFunnelDropDetector: failed to evaluate saved funnel ${view.id?.toString()} in project ${context.projectId.toString()}: ${error}`,
        );
      }
    }

    // Path B: inferred event transitions for active RUM apps without saved funnels.
    const appsForInferred: Array<ActiveRumApplication> = apps.filter(
      (app: ActiveRumApplication): boolean => {
        return !appsWithSavedFunnels.has(app.id.toLowerCase());
      },
    );

    const inferredRecentStart: Date = OneUptimeDate.addRemoveHours(
      context.now,
      -1 * PRODUCT_FUNNEL_RECENT_WINDOW_HOURS,
    );
    const inferredBaselineStart: Date = OneUptimeDate.addRemoveHours(
      inferredRecentStart,
      -1 * PRODUCT_FUNNEL_BASELINE_WINDOW_HOURS,
    );

    if (appsForInferred.length > 0) {
      const inferredDrops: Array<QualifiedFunnelDrop> =
        await this.detectInferredDrops({
          projectId: context.projectId,
          apps: appsForInferred,
          appById,
          baselineStart: inferredBaselineStart,
          recentStart: inferredRecentStart,
          now: context.now,
          sensitivityMultiplier: context.sensitivityMultiplier,
        });
      qualifiedDrops.push(...inferredDrops);
    }

    if (qualifiedDrops.length === 0) {
      return [];
    }

    // Rank worst drops first, deduplicate fingerprints, and cap.
    qualifiedDrops.sort(
      (a: QualifiedFunnelDrop, b: QualifiedFunnelDrop): number => {
        if (b.decision.percentagePointDrop !== a.decision.percentagePointDrop) {
          return (
            b.decision.percentagePointDrop - a.decision.percentagePointDrop
          );
        }
        if (b.decision.relativeDropPercent !== a.decision.relativeDropPercent) {
          return (
            b.decision.relativeDropPercent - a.decision.relativeDropPercent
          );
        }
        return `${a.app.id}:${a.funnelKey}`.localeCompare(
          `${b.app.id}:${b.funnelKey}`,
        );
      },
    );

    const topDrops: Array<QualifiedFunnelDrop> = [];
    const seenFingerprints: Set<string> = new Set<string>();

    for (const drop of qualifiedDrops) {
      const fp: string = ProductFunnelDropDetector.buildFingerprint(
        drop.app.id,
        drop.funnelKey,
        drop.decision.stepIndex,
      );
      if (seenFingerprints.has(fp)) {
        continue;
      }
      seenFingerprints.add(fp);
      topDrops.push(drop);
      if (topDrops.length >= PRODUCT_FUNNEL_MAX_INSIGHTS) {
        break;
      }
    }

    // Stage 2: correlate with client errors, slow/failing network spans, and releases.
    const correlatedAppIds: Array<ObjectID> = Array.from(
      new Map(
        topDrops.map((drop: QualifiedFunnelDrop): [string, ObjectID] => {
          return [drop.app.id.toLowerCase(), drop.app.objectId];
        }),
      ).values(),
    );

    const earliestWindowStart: Date = topDrops.reduce(
      (earliest: Date, drop: QualifiedFunnelDrop): Date => {
        return drop.windowStart.getTime() < earliest.getTime()
          ? drop.windowStart
          : earliest;
      },
      topDrops[0]!.windowStart,
    );
    const earliestBaselineStart: Date = topDrops.reduce(
      (earliest: Date, drop: QualifiedFunnelDrop): Date => {
        return drop.baselineStart.getTime() < earliest.getTime()
          ? drop.baselineStart
          : earliest;
      },
      topDrops[0]!.baselineStart,
    );

    const [sessionErrorsByApp, networkSpansByApp, changeEvents]: [
      Map<string, RumSessionErrorSummary>,
      Map<string, RumNetworkSpanSummary>,
      Array<ChangeEvent>,
    ] = await Promise.all([
      this.readSessionErrors({
        projectId: context.projectId,
        rumApplicationIds: correlatedAppIds,
        baselineStart: earliestBaselineStart,
        recentStart: earliestWindowStart,
        now: context.now,
      }),
      this.readNetworkSpans({
        projectId: context.projectId,
        rumApplicationIds: correlatedAppIds,
        baselineStart: earliestBaselineStart,
        recentStart: earliestWindowStart,
        now: context.now,
      }),
      loadRecentChangeEvents({
        projectId: context.projectId,
        startTime: OneUptimeDate.addRemoveHours(earliestWindowStart, -2),
        endTime: context.now,
      }),
    ]);

    return topDrops.map((drop: QualifiedFunnelDrop): InsightCandidate => {
      const appKey: string = drop.app.id.toLowerCase();
      const sessionErrors: RumSessionErrorSummary | undefined =
        sessionErrorsByApp.get(appKey);
      const networkSpans: RumNetworkSpanSummary | undefined =
        networkSpansByApp.get(appKey);
      const release: RumUxReleaseCorrelationEvidence | undefined =
        matchReleaseCorrelation({
          rumApplicationId: drop.app.id,
          rumApplicationName: drop.app.name,
          appIdentifier: drop.app.appIdentifier,
          recentAppVersion: sessionErrors?.recentAppVersion,
          baselineAppVersion: sessionErrors?.baselineAppVersion,
          changeEvents,
        });

      const correlation: ProductFunnelCorrelationEvidence | undefined =
        ProductFunnelDropDetector.evaluateCorrelation({
          sessionErrors,
          networkSpans,
          release,
        });

      return ProductFunnelDropDetector.buildCandidate({
        drop,
        correlation,
      });
    });
  }

  private async detectInferredDrops(data: {
    projectId: ObjectID;
    apps: Array<ActiveRumApplication>;
    appById: Map<string, ActiveRumApplication>;
    baselineStart: Date;
    recentStart: Date;
    now: Date;
    sensitivityMultiplier?: number | undefined;
  }): Promise<Array<QualifiedFunnelDrop>> {
    const appIds: Array<ObjectID> = data.apps.map(
      (app: ActiveRumApplication): ObjectID => {
        return app.objectId;
      },
    );

    let entryRawRows: Array<JSONObject> = [];
    try {
      const entryStmt: Statement =
        ProductFunnelDropDetector.buildInferredStepEntriesQuery({
          projectId: data.projectId,
          rumApplicationIds: appIds,
          baselineStart: data.baselineStart,
          recentStart: data.recentStart,
          now: data.now,
        });
      const res: Results =
        await RumProductAnalyticsEventService.executeQuery(entryStmt);
      const json: DbJSONResponse = await res.json<{
        data?: Array<JSONObject>;
      }>();
      entryRawRows = json.data || [];
    } catch (error) {
      logger.debug(
        `ProductFunnelDropDetector: failed to query inferred step entries for project ${data.projectId.toString()}: ${error}`,
      );
      return [];
    }

    if (entryRawRows.length === 0) {
      return [];
    }

    const entries: Array<InferredStepEntryRow> = entryRawRows
      .map((row: JSONObject): InferredStepEntryRow => {
        return {
          rumApplicationId: readTrimmedString(row, "rumApplicationId"),
          stepKey: readTrimmedString(row, "stepKey"),
          recentEntered: readNonNegativeInt(row, "recentEntered"),
          baselineEntered: readNonNegativeInt(row, "baselineEntered"),
        };
      })
      .filter((entry: InferredStepEntryRow): boolean => {
        return Boolean(entry.rumApplicationId && entry.stepKey);
      });

    if (entries.length === 0) {
      return [];
    }

    let transitionRawRows: Array<JSONObject> = [];
    try {
      const transStmt: Statement =
        ProductFunnelDropDetector.buildInferredTransitionsQuery({
          projectId: data.projectId,
          rumApplicationIds: appIds,
          baselineStart: data.baselineStart,
          recentStart: data.recentStart,
          now: data.now,
        });
      const res: Results =
        await RumProductAnalyticsEventService.executeQuery(transStmt);
      const json: DbJSONResponse = await res.json<{
        data?: Array<JSONObject>;
      }>();
      transitionRawRows = json.data || [];
    } catch (error) {
      logger.debug(
        `ProductFunnelDropDetector: failed to query inferred transitions for project ${data.projectId.toString()}: ${error}`,
      );
      return [];
    }

    const transitions: Array<InferredTransitionRow> = transitionRawRows
      .map((row: JSONObject): InferredTransitionRow => {
        return {
          rumApplicationId: readTrimmedString(row, "rumApplicationId"),
          fromStepKey: readTrimmedString(row, "fromStepKey"),
          toStepKey: readTrimmedString(row, "toStepKey"),
          recentConverted: readNonNegativeInt(row, "recentConverted"),
          baselineConverted: readNonNegativeInt(row, "baselineConverted"),
        };
      })
      .filter((row: InferredTransitionRow): boolean => {
        return Boolean(
          row.rumApplicationId && row.fromStepKey && row.toStepKey,
        );
      });

    const evaluated: Array<{
      rumApplicationId: string;
      decision: FunnelStepDropDecision;
    }> = ProductFunnelDropDetector.evaluateInferredTransitions({
      entries,
      transitions,
      sensitivityMultiplier: data.sensitivityMultiplier,
    });

    const drops: Array<QualifiedFunnelDrop> = [];

    for (const item of evaluated) {
      const app: ActiveRumApplication | undefined = data.appById.get(
        item.rumApplicationId.toLowerCase(),
      );
      if (!app) {
        continue;
      }

      const fromLabel: string = formatStepLabel(
        item.decision.fromStepKind,
        item.decision.fromStepName,
      );
      const toLabel: string = formatStepLabel(
        item.decision.toStepKind,
        item.decision.toStepName,
      );

      drops.push({
        app,
        funnelName: `${fromLabel} -> ${toLabel}`,
        funnelSource: "inferred-transition",
        funnelKey: `${normalizeStepToken(item.decision.fromStepKind, item.decision.fromStepName)}->${normalizeStepToken(item.decision.toStepKind, item.decision.toStepName)}`,
        decision: item.decision,
        windowStart: data.recentStart,
        windowEnd: data.now,
        baselineStart: data.baselineStart,
        baselineEnd: data.recentStart,
      });
    }

    return drops;
  }

  private async readSessionErrors(data: {
    projectId: ObjectID;
    rumApplicationIds: Array<ObjectID>;
    baselineStart: Date;
    recentStart: Date;
    now: Date;
  }): Promise<Map<string, RumSessionErrorSummary>> {
    const map: Map<string, RumSessionErrorSummary> = new Map();
    if (data.rumApplicationIds.length === 0) {
      return map;
    }

    try {
      const stmt: Statement =
        ProductFunnelDropDetector.buildSessionErrorsQuery(data);
      const res: Results =
        await RumProductAnalyticsSessionService.executeQuery(stmt);
      const json: DbJSONResponse = await res.json<{
        data?: Array<JSONObject>;
      }>();

      for (const row of json.data || []) {
        const appId: string = readTrimmedString(row, "rumApplicationId");
        if (!appId) {
          continue;
        }
        const recentAppVersion: string = readTrimmedString(
          row,
          "recentAppVersion",
        );
        const baselineAppVersion: string = readTrimmedString(
          row,
          "baselineAppVersion",
        );
        map.set(appId.toLowerCase(), {
          rumApplicationId: appId,
          recentSessions: readNonNegativeInt(row, "recentSessions"),
          recentErrorSessions: readNonNegativeInt(row, "recentErrorSessions"),
          baselineSessions: readNonNegativeInt(row, "baselineSessions"),
          baselineErrorSessions: readNonNegativeInt(
            row,
            "baselineErrorSessions",
          ),
          ...(recentAppVersion ? { recentAppVersion } : {}),
          ...(baselineAppVersion ? { baselineAppVersion } : {}),
        });
      }
    } catch (error) {
      logger.debug(
        `ProductFunnelDropDetector: failed to read session errors for correlation in project ${data.projectId.toString()}: ${error}`,
      );
    }

    return map;
  }

  private async readNetworkSpans(data: {
    projectId: ObjectID;
    rumApplicationIds: Array<ObjectID>;
    baselineStart: Date;
    recentStart: Date;
    now: Date;
  }): Promise<Map<string, RumNetworkSpanSummary>> {
    const map: Map<string, RumNetworkSpanSummary> = new Map();
    if (data.rumApplicationIds.length === 0) {
      return map;
    }

    try {
      const stmt: Statement =
        ProductFunnelDropDetector.buildNetworkSpansQuery(data);
      const res: Results = await SpanService.executeQuery(stmt);
      const json: DbJSONResponse = await res.json<{
        data?: Array<JSONObject>;
      }>();

      for (const row of json.data || []) {
        const appId: string = readTrimmedString(row, "rumApplicationId");
        if (!appId) {
          continue;
        }
        map.set(appId.toLowerCase(), {
          rumApplicationId: appId,
          recentSpans: readNonNegativeInt(row, "recentSpans"),
          recentErrorSpans: readNonNegativeInt(row, "recentErrorSpans"),
          recentP95Ms: readOptionalFiniteNumber(row, "recentP95Ms") ?? 0,
          baselineSpans: readNonNegativeInt(row, "baselineSpans"),
          baselineErrorSpans: readNonNegativeInt(row, "baselineErrorSpans"),
          baselineP95Ms: readOptionalFiniteNumber(row, "baselineP95Ms") ?? 0,
        });
      }
    } catch (error) {
      logger.debug(
        `ProductFunnelDropDetector: failed to read browser network spans for correlation in project ${data.projectId.toString()}: ${error}`,
      );
    }

    return map;
  }
}
