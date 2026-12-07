import ChangeEvent from "../../../../../../Models/AnalyticsModels/ChangeEvent";
import { RumUxReleaseCorrelationEvidence } from "../../../../../../Types/AI/AIInsightEvidence";
import AIInsightSeverity from "../../../../../../Types/AI/AIInsightSeverity";
import AIInsightType from "../../../../../../Types/AI/AIInsightType";
import AnalyticsTableName from "../../../../../../Types/AnalyticsDatabase/AnalyticsTableName";
import TableColumnType from "../../../../../../Types/AnalyticsDatabase/TableColumnType";
import Includes from "../../../../../../Types/BaseDatabase/Includes";
import OneUptimeDate from "../../../../../../Types/Date";
import { JSONObject } from "../../../../../../Types/JSON";
import ObjectID from "../../../../../../Types/ObjectID";
import {
  WebVitalDefinition,
  WebVitalDefinitions,
  WebVitalRouteAttributeKeys,
} from "../../../../../../Types/Rum/WebVitals";
import ServiceType from "../../../../../../Types/Telemetry/ServiceType";
import {
  DbJSONResponse,
  Results,
} from "../../../../../Services/AnalyticsDatabaseService";
import MetricService from "../../../../../Services/MetricService";
import {
  getQuerySettings,
  INTERACTIVE_READ_TIME_LIMIT,
} from "../../../../AnalyticsDatabase/QuerySettingsHelper";
import { SQL, Statement } from "../../../../AnalyticsDatabase/Statement";
import logger from "../../../../Logger";
import { primaryEntityTypeIs } from "../../../../Telemetry/PrimaryEntityTypeCondition";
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
 * RumWebVitalsRegression — deterministic zero-LLM detector over Core Web
 * Vitals metrics (LCP, INP, CLS) in MetricItemV3 for RealUserMonitor
 * applications, broken down by route pattern (app.route / url.template) when
 * reported or application-wide otherwise.
 *
 * Flags applications/routes whose p75 crosses into Poor or regresses
 * significantly against the prior 24h baseline, subject to sample floors and
 * alias deduplication.
 */

export type CoreWebVitalKey = "lcp" | "inp" | "cls";

export const CORE_WEB_VITAL_KEYS: ReadonlyArray<CoreWebVitalKey> = [
  "lcp",
  "inp",
  "cls",
];

export const RUM_WEB_VITALS_RECENT_WINDOW_HOURS: number = 1;
export const RUM_WEB_VITALS_BASELINE_WINDOW_HOURS: number = 24;

// Sample floors: p75 over tiny counts is noise.
export const RUM_WEB_VITALS_MIN_RECENT_SAMPLES: number = 20;
export const RUM_WEB_VITALS_MIN_BASELINE_SAMPLES: number = 50;

export const RUM_WEB_VITALS_RELEASE_LOOKBACK_HOURS: number = 6;
export const RUM_WEB_VITALS_QUERY_ROW_LIMIT: number = 200;
export const RUM_WEB_VITALS_MAX_INSIGHTS: number = 5;

export interface CoreWebVitalRegressionRule {
  key: CoreWebVitalKey;
  label: string;
  unit: "ms" | "score";
  warnThreshold: number;
  poorThreshold: number;
  // Minimum relative increase (0.25 = +25%), or 0 for absolute-only rules (CLS).
  minRelativeIncrease: number;
  // Minimum absolute jump required for regression (ms or CLS score).
  minAbsoluteIncrease: number;
  // Small hysteresis margin when crossing the Poor boundary to avoid jitter.
  poorCrossingMinDelta: number;
  // Escalation thresholds for High severity even outside Poor.
  highRelativeIncrease: number;
  highAbsoluteIncrease: number;
  aliases: ReadonlyArray<string>;
}

function getVitalDefinition(key: CoreWebVitalKey): WebVitalDefinition {
  const found: WebVitalDefinition | undefined = WebVitalDefinitions.find(
    (def: WebVitalDefinition): boolean => {
      return def.key === key;
    },
  );
  if (!found) {
    throw new Error(`Missing WebVitalDefinition for key "${key}".`);
  }
  return found;
}

const LCP_DEF: WebVitalDefinition = getVitalDefinition("lcp");
const INP_DEF: WebVitalDefinition = getVitalDefinition("inp");
const CLS_DEF: WebVitalDefinition = getVitalDefinition("cls");

export const CORE_WEB_VITAL_RULES: Record<
  CoreWebVitalKey,
  CoreWebVitalRegressionRule
> = {
  lcp: {
    key: "lcp",
    label: LCP_DEF.label,
    unit: "ms",
    warnThreshold: LCP_DEF.thresholds.warn,
    poorThreshold: LCP_DEF.thresholds.danger,
    minRelativeIncrease: 0.25,
    minAbsoluteIncrease: 500,
    poorCrossingMinDelta: 50,
    highRelativeIncrease: 0.5,
    highAbsoluteIncrease: 1500,
    aliases: LCP_DEF.names,
  },
  inp: {
    key: "inp",
    label: INP_DEF.label,
    unit: "ms",
    warnThreshold: INP_DEF.thresholds.warn,
    poorThreshold: INP_DEF.thresholds.danger,
    minRelativeIncrease: 0.25,
    minAbsoluteIncrease: 100,
    poorCrossingMinDelta: 10,
    highRelativeIncrease: 0.5,
    highAbsoluteIncrease: 250,
    aliases: INP_DEF.names,
  },
  cls: {
    key: "cls",
    label: CLS_DEF.label,
    unit: "score",
    warnThreshold: CLS_DEF.thresholds.warn,
    poorThreshold: CLS_DEF.thresholds.danger,
    minRelativeIncrease: 0,
    minAbsoluteIncrease: 0.1,
    poorCrossingMinDelta: 0.01,
    highRelativeIncrease: 0,
    highAbsoluteIncrease: 0.2,
    aliases: CLS_DEF.names,
  },
};

export const ALL_CORE_WEB_VITAL_METRIC_NAMES: Array<string> = [
  ...CORE_WEB_VITAL_RULES.lcp.aliases,
  ...CORE_WEB_VITAL_RULES.inp.aliases,
  ...CORE_WEB_VITAL_RULES.cls.aliases,
];

export type WebVitalRating = "Good" | "Needs Improvement" | "Poor";

export interface RumWebVitalWindowRow {
  rumApplicationId: string;
  metricName: string;
  route?: string | undefined;
  routeAttribute?: string | undefined;
  recentP75: number;
  recentSampleCount: number;
  baselineP75: number;
  baselineSampleCount: number;
  recentAppVersion?: string | undefined;
  baselineAppVersion?: string | undefined;
}

export interface RumWebVitalRegressionDecision {
  isRegression: boolean;
  vitalKey: CoreWebVitalKey;
  severity: AIInsightSeverity;
  crossedIntoPoor: boolean;
  significantRegression: boolean;
  absoluteDelta: number;
  relativeChangePercent: number;
  recentRating: WebVitalRating;
  baselineRating: WebVitalRating;
  reasons: Array<string>;
}

const PRIMARY_ROUTE_ATTR: string = WebVitalRouteAttributeKeys[0] || "app.route";
const FALLBACK_ROUTE_ATTR: string =
  WebVitalRouteAttributeKeys[1] || "url.template";

export default class RumWebVitalsRegressionDetector implements InsightDetector {
  public insightType: AIInsightType = AIInsightType.RumWebVitalsRegression;

  public static resolveVitalKey(metricName: string): {
    vitalKey: CoreWebVitalKey;
    aliasPriority: number;
  } | null {
    const trimmed: string = (metricName || "").trim();
    if (!trimmed) {
      return null;
    }

    for (const key of CORE_WEB_VITAL_KEYS) {
      const idx: number = CORE_WEB_VITAL_RULES[key].aliases.indexOf(trimmed);
      if (idx !== -1) {
        return { vitalKey: key, aliasPriority: idx };
      }
    }

    return null;
  }

  public static rateVital(
    vitalKey: CoreWebVitalKey,
    value: number,
  ): WebVitalRating {
    const rule: CoreWebVitalRegressionRule = CORE_WEB_VITAL_RULES[vitalKey];
    if (value > rule.poorThreshold) {
      return "Poor";
    }
    if (value >= rule.warnThreshold) {
      return "Needs Improvement";
    }
    return "Good";
  }

  public static formatVitalValue(
    vitalKey: CoreWebVitalKey,
    value: number,
  ): string {
    const rule: CoreWebVitalRegressionRule = CORE_WEB_VITAL_RULES[vitalKey];
    if (rule.unit === "score") {
      return value.toFixed(3);
    }
    // The insight's title shows it: a no-break space keeps "ms" on its figure's line.
    return `${Math.round(value)}\u00A0ms`;
  }

  /*
   * Build parameterized ClickHouse query over MetricItemV3 computing p75 for
   * recent vs prior 24h windows per (application, metric alias, route).
   */
  public static buildQueryStatement(data: {
    projectId: ObjectID;
    rumApplicationIds: Array<ObjectID>;
    baselineStart: Date;
    recentStart: Date;
    now: Date;
  }): Statement {
    const statement: Statement = SQL`SELECT
      primaryEntityId AS rumApplicationId,
      name AS metricName,
      multiIf(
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
      ) AS route,
      multiIf(
        attributes[${{
          type: TableColumnType.Text,
          value: PRIMARY_ROUTE_ATTR,
        }}] != '', ${{
          type: TableColumnType.Text,
          value: PRIMARY_ROUTE_ATTR,
        }},
        attributes[${{
          type: TableColumnType.Text,
          value: FALLBACK_ROUTE_ATTR,
        }}] != '', ${{
          type: TableColumnType.Text,
          value: FALLBACK_ROUTE_ATTR,
        }},
        ''
      ) AS routeAttribute,
      toFloat64(quantileIf(0.75)(if(isNotNull(value), value, if(isNotNull(count) AND count > 0, sum / count, NULL)), time >= ${{
        type: TableColumnType.DateTime64,
        value: data.recentStart,
      }} AND (isNotNull(value) OR (isNotNull(count) AND count > 0)))) AS recentP75,
      toFloat64(countIf(time >= ${{
        type: TableColumnType.DateTime64,
        value: data.recentStart,
      }} AND (isNotNull(value) OR (isNotNull(count) AND count > 0)))) AS recentSampleCount,
      toFloat64(quantileIf(0.75)(if(isNotNull(value), value, if(isNotNull(count) AND count > 0, sum / count, NULL)), time < ${{
        type: TableColumnType.DateTime64,
        value: data.recentStart,
      }} AND (isNotNull(value) OR (isNotNull(count) AND count > 0)))) AS baselineP75,
      toFloat64(countIf(time < ${{
        type: TableColumnType.DateTime64,
        value: data.recentStart,
      }} AND (isNotNull(value) OR (isNotNull(count) AND count > 0)))) AS baselineSampleCount,
      arrayElement(
        topKIf(1)(
          multiIf(
            attributes['app.version'] != '', attributes['app.version'],
            attributes['service.version'] != '', attributes['service.version'],
            ''
          ),
          time >= ${{
            type: TableColumnType.DateTime64,
            value: data.recentStart,
          }} AND (attributes['app.version'] != '' OR attributes['service.version'] != '')
        ),
        1
      ) AS recentAppVersion,
      arrayElement(
        topKIf(1)(
          multiIf(
            attributes['app.version'] != '', attributes['app.version'],
            attributes['service.version'] != '', attributes['service.version'],
            ''
          ),
          time < ${{
            type: TableColumnType.DateTime64,
            value: data.recentStart,
          }} AND (attributes['app.version'] != '' OR attributes['service.version'] != '')
        ),
        1
      ) AS baselineAppVersion
    FROM ${AnalyticsTableName.Metric}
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
      AND name IN (${{
        type: TableColumnType.Text,
        value: new Includes(ALL_CORE_WEB_VITAL_METRIC_NAMES),
      }})
      AND time >= ${{
        type: TableColumnType.DateTime64,
        value: data.baselineStart,
      }}
      AND time <= ${{
        type: TableColumnType.DateTime64,
        value: data.now,
      }}
    GROUP BY primaryEntityId, name, route, routeAttribute
    HAVING recentSampleCount >= ${{
      type: TableColumnType.Number,
      value: RUM_WEB_VITALS_MIN_RECENT_SAMPLES,
    }}
    ORDER BY recentSampleCount DESC
    LIMIT ${{
      type: TableColumnType.Number,
      value: RUM_WEB_VITALS_QUERY_ROW_LIMIT,
    }}`,
    );

    statement.append(getQuerySettings({ ...INTERACTIVE_READ_TIME_LIMIT }));
    return statement;
  }

  /*
   * Keep at most one metric alias per (application, vitalKey, normalized route)
   * following WebVitalDefinitions alias priority so dual-emitting SDKs never
   * produce duplicate insights for the same vital.
   */
  public static deduplicateAliases(
    rows: Array<RumWebVitalWindowRow>,
  ): Array<RumWebVitalWindowRow> {
    const bestByKey: Map<
      string,
      { row: RumWebVitalWindowRow; priority: number }
    > = new Map();

    for (const row of rows) {
      const resolved: {
        vitalKey: CoreWebVitalKey;
        aliasPriority: number;
      } | null = RumWebVitalsRegressionDetector.resolveVitalKey(row.metricName);

      if (!resolved) {
        continue;
      }

      const routeKey: string = row.route
        ? normalizeRumRouteForFingerprint(row.route)
        : "app";
      const cellKey: string = `${row.rumApplicationId.toLowerCase()}\u0000${resolved.vitalKey}\u0000${routeKey}`;
      const existing:
        | { row: RumWebVitalWindowRow; priority: number }
        | undefined = bestByKey.get(cellKey);

      if (
        !existing ||
        resolved.aliasPriority < existing.priority ||
        (resolved.aliasPriority === existing.priority &&
          row.recentSampleCount > existing.row.recentSampleCount)
      ) {
        bestByKey.set(cellKey, { row, priority: resolved.aliasPriority });
      }
    }

    return Array.from(bestByKey.values()).map(
      (entry: {
        row: RumWebVitalWindowRow;
        priority: number;
      }): RumWebVitalWindowRow => {
        return entry.row;
      },
    );
  }

  /*
   * Pure decision: evaluates one (application, vital, route) row against
   * sample floors, Poor threshold crossing, and significant regression rules.
   */
  public static evaluateRegression(
    row: RumWebVitalWindowRow,
    sensitivityMultiplier: number = 1,
  ): RumWebVitalRegressionDecision | null {
    const resolved: {
      vitalKey: CoreWebVitalKey;
      aliasPriority: number;
    } | null = RumWebVitalsRegressionDetector.resolveVitalKey(row.metricName);

    if (!resolved) {
      return null;
    }

    const vitalKey: CoreWebVitalKey = resolved.vitalKey;
    const rule: CoreWebVitalRegressionRule = CORE_WEB_VITAL_RULES[vitalKey];
    const effectiveSensitivity: number = normalizeSensitivityMultiplier(
      sensitivityMultiplier,
    );

    if (
      !Number.isFinite(row.recentP75) ||
      !Number.isFinite(row.baselineP75) ||
      row.recentP75 < 0 ||
      row.baselineP75 < 0
    ) {
      return null;
    }

    const recentRating: WebVitalRating =
      RumWebVitalsRegressionDetector.rateVital(vitalKey, row.recentP75);
    const baselineRating: WebVitalRating =
      RumWebVitalsRegressionDetector.rateVital(vitalKey, row.baselineP75);
    const absoluteDelta: number = row.recentP75 - row.baselineP75;
    const relativeChange: number =
      row.baselineP75 > 0 ? absoluteDelta / row.baselineP75 : 0;
    const relativeChangePercent: number = relativeChange * 100;

    if (
      row.recentSampleCount < RUM_WEB_VITALS_MIN_RECENT_SAMPLES ||
      row.baselineSampleCount < RUM_WEB_VITALS_MIN_BASELINE_SAMPLES ||
      absoluteDelta <= 0
    ) {
      return {
        isRegression: false,
        vitalKey,
        severity: AIInsightSeverity.Medium,
        crossedIntoPoor: false,
        significantRegression: false,
        absoluteDelta,
        relativeChangePercent,
        recentRating,
        baselineRating,
        reasons: [],
      };
    }

    const minCrossingDelta: number =
      rule.poorCrossingMinDelta * effectiveSensitivity;
    const crossedIntoPoor: boolean =
      row.baselineP75 <= rule.poorThreshold &&
      row.recentP75 > rule.poorThreshold &&
      absoluteDelta >= minCrossingDelta;

    const minAbsoluteJump: number =
      rule.minAbsoluteIncrease * effectiveSensitivity;
    const minRelativeJump: number =
      rule.minRelativeIncrease * effectiveSensitivity;

    let significantRegression: boolean = false;
    if (rule.minRelativeIncrease === 0) {
      // CLS: absolute score jump rule (handles zero baselines cleanly).
      significantRegression = absoluteDelta >= minAbsoluteJump;
    } else if (row.baselineP75 > 0) {
      significantRegression =
        relativeChange >= minRelativeJump && absoluteDelta >= minAbsoluteJump;
    } else {
      significantRegression =
        absoluteDelta >= minAbsoluteJump && row.recentP75 >= rule.warnThreshold;
    }

    const reasons: Array<string> = [];

    if (crossedIntoPoor) {
      reasons.push(
        `p75 ${vitalKey.toUpperCase()} crossed into Poor (${RumWebVitalsRegressionDetector.formatVitalValue(vitalKey, row.baselineP75)} -> ${RumWebVitalsRegressionDetector.formatVitalValue(vitalKey, row.recentP75)}, Poor threshold > ${RumWebVitalsRegressionDetector.formatVitalValue(vitalKey, rule.poorThreshold)})`,
      );
    }

    if (significantRegression) {
      const deltaText: string =
        rule.unit === "score"
          ? `+${absoluteDelta.toFixed(3)}`
          : `+${Math.round(absoluteDelta)}\u00A0ms`;
      const pctText: string =
        row.baselineP75 > 0 ? ` (+${Math.round(relativeChangePercent)}%)` : "";
      reasons.push(
        `p75 ${vitalKey.toUpperCase()} regressed by ${deltaText}${pctText} vs prior ${RUM_WEB_VITALS_BASELINE_WINDOW_HOURS}h baseline`,
      );
    }

    const isRegression: boolean = crossedIntoPoor || significantRegression;

    const isHighSeverity: boolean =
      row.recentP75 > rule.poorThreshold ||
      absoluteDelta >= rule.highAbsoluteIncrease ||
      (rule.highRelativeIncrease > 0 &&
        row.baselineP75 > 0 &&
        relativeChange >= rule.highRelativeIncrease);

    return {
      isRegression,
      vitalKey,
      severity: isHighSeverity
        ? AIInsightSeverity.High
        : AIInsightSeverity.Medium,
      crossedIntoPoor,
      significantRegression,
      absoluteDelta,
      relativeChangePercent,
      recentRating,
      baselineRating,
      reasons,
    };
  }

  public static buildFingerprint(
    rumApplicationId: string,
    vitalKey: CoreWebVitalKey,
    route?: string | undefined,
  ): string {
    const scopeKey: string = route
      ? normalizeRumRouteForFingerprint(route)
      : "app";
    return `rum-web-vitals:${rumApplicationId.trim().toLowerCase()}:${vitalKey}:${scopeKey}`;
  }

  public static buildCandidate(data: {
    app: ActiveRumApplication;
    row: RumWebVitalWindowRow;
    decision: RumWebVitalRegressionDecision;
    recentStart: Date;
    baselineStart: Date;
    now: Date;
    releaseCorrelation?: RumUxReleaseCorrelationEvidence | undefined;
  }): InsightCandidate {
    const {
      app,
      row,
      decision,
      recentStart,
      baselineStart,
      now,
      releaseCorrelation,
    } = data;
    const rule: CoreWebVitalRegressionRule =
      CORE_WEB_VITAL_RULES[decision.vitalKey];
    const vitalUpper: string = decision.vitalKey.toUpperCase();
    const recentFormatted: string =
      RumWebVitalsRegressionDetector.formatVitalValue(
        decision.vitalKey,
        row.recentP75,
      );
    const baselineFormatted: string =
      RumWebVitalsRegressionDetector.formatVitalValue(
        decision.vitalKey,
        row.baselineP75,
      );
    const scopeLabel: string = row.route ? ` on ${row.route}` : "";

    const detailLines: Array<string> = [
      `**Web Vitals p75 regression (${vitalUpper}) in ${formatCodeSpan(app.name)}${row.route ? ` on ${formatCodeSpan(row.route)}` : ""}**`,
      "",
      ...decision.reasons.map((reason: string): string => {
        return `- ${reason}`;
      }),
      `- Metric: ${formatCodeSpan(row.metricName)}`,
    ];

    if (row.route) {
      detailLines.push(
        `- Route: ${formatCodeSpan(row.route)}${row.routeAttribute ? ` (${row.routeAttribute})` : ""}`,
      );
    }

    const releaseBullet: string | null =
      formatReleaseCorrelationBullet(releaseCorrelation);
    if (releaseBullet) {
      detailLines.push(releaseBullet);
    }

    detailLines.push(
      "",
      "| Window | p75 | Rating | Samples |",
      "| --- | --- | --- | --- |",
      `| Last ${RUM_WEB_VITALS_RECENT_WINDOW_HOURS}h | ${recentFormatted} | ${decision.recentRating} | ${row.recentSampleCount} |`,
      `| Prior ${RUM_WEB_VITALS_BASELINE_WINDOW_HOURS}h | ${baselineFormatted} | ${decision.baselineRating} | ${row.baselineSampleCount} |`,
    );

    const decimals: number = rule.unit === "score" ? 4 : 2;

    return {
      insightType: AIInsightType.RumWebVitalsRegression,
      fingerprint: RumWebVitalsRegressionDetector.buildFingerprint(
        app.id,
        decision.vitalKey,
        row.route,
      ),
      title: `Web Vitals regression: ${vitalUpper} p75 ${baselineFormatted} -> ${recentFormatted} (${decision.recentRating})${scopeLabel} in ${app.name}`,
      detailMarkdown: detailLines.join("\n"),
      severity: decision.severity,
      serviceName: app.name,
      metricName: row.metricName,
      evidence: {
        rumWebVitals: {
          rumApplicationId: app.id,
          rumApplicationName: app.name,
          vitalKey: decision.vitalKey,
          vitalLabel: rule.label,
          metricName: row.metricName,
          unit: rule.unit,
          ...(row.route ? { route: row.route } : {}),
          ...(row.routeAttribute ? { routeAttribute: row.routeAttribute } : {}),
          windowStartTime: recentStart.toISOString(),
          windowEndTime: now.toISOString(),
          baselineStartTime: baselineStart.toISOString(),
          baselineEndTime: recentStart.toISOString(),
          recentP75: roundTo(row.recentP75, decimals),
          baselineP75: roundTo(row.baselineP75, decimals),
          recentSampleCount: row.recentSampleCount,
          baselineSampleCount: row.baselineSampleCount,
          absoluteDelta: roundTo(decision.absoluteDelta, decimals),
          relativeChangePercent: roundTo(decision.relativeChangePercent, 2),
          recentRating: decision.recentRating,
          baselineRating: decision.baselineRating,
          reasons: decision.reasons,
          ...(releaseCorrelation ? { releaseCorrelation } : {}),
        },
      },
    };
  }

  public static parseRows(
    rawRows: Array<JSONObject>,
  ): Array<RumWebVitalWindowRow> {
    const parsed: Array<RumWebVitalWindowRow> = [];

    for (const raw of rawRows) {
      const rumApplicationId: string = readTrimmedString(
        raw,
        "rumApplicationId",
      );
      const metricName: string = readTrimmedString(raw, "metricName");
      const recentP75: number | null = readOptionalFiniteNumber(
        raw,
        "recentP75",
      );
      const baselineP75: number | null = readOptionalFiniteNumber(
        raw,
        "baselineP75",
      );

      if (
        !rumApplicationId ||
        !metricName ||
        recentP75 === null ||
        baselineP75 === null
      ) {
        continue;
      }

      const route: string = readTrimmedString(raw, "route");
      const routeAttribute: string = readTrimmedString(raw, "routeAttribute");
      const recentAppVersion: string = readTrimmedString(
        raw,
        "recentAppVersion",
      );
      const baselineAppVersion: string = readTrimmedString(
        raw,
        "baselineAppVersion",
      );

      parsed.push({
        rumApplicationId,
        metricName,
        ...(route ? { route } : {}),
        ...(route && routeAttribute ? { routeAttribute } : {}),
        recentP75,
        recentSampleCount: readNonNegativeInt(raw, "recentSampleCount"),
        baselineP75,
        baselineSampleCount: readNonNegativeInt(raw, "baselineSampleCount"),
        ...(recentAppVersion ? { recentAppVersion } : {}),
        ...(baselineAppVersion ? { baselineAppVersion } : {}),
      });
    }

    return parsed;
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

    const recentStart: Date = OneUptimeDate.addRemoveHours(
      context.now,
      -1 * RUM_WEB_VITALS_RECENT_WINDOW_HOURS,
    );
    const baselineStart: Date = OneUptimeDate.addRemoveHours(
      recentStart,
      -1 * RUM_WEB_VITALS_BASELINE_WINDOW_HOURS,
    );

    let rawRows: Array<JSONObject> = [];
    try {
      const statement: Statement =
        RumWebVitalsRegressionDetector.buildQueryStatement({
          projectId: context.projectId,
          rumApplicationIds: apps.map((app: ActiveRumApplication): ObjectID => {
            return app.objectId;
          }),
          baselineStart,
          recentStart,
          now: context.now,
        });

      const resultSet: Results = await MetricService.executeQuery(statement);
      const response: DbJSONResponse = await resultSet.json<{
        data?: Array<JSONObject>;
      }>();
      rawRows = response.data || [];
    } catch (error) {
      logger.debug(
        `RumWebVitalsRegressionDetector: failed to query MetricItemV3 for project ${context.projectId.toString()}: ${error}`,
      );
      return [];
    }

    const rows: Array<RumWebVitalWindowRow> =
      RumWebVitalsRegressionDetector.deduplicateAliases(
        RumWebVitalsRegressionDetector.parseRows(rawRows),
      );

    const qualifying: Array<{
      app: ActiveRumApplication;
      row: RumWebVitalWindowRow;
      decision: RumWebVitalRegressionDecision;
    }> = [];

    for (const row of rows) {
      const app: ActiveRumApplication | undefined = appById.get(
        row.rumApplicationId.toLowerCase(),
      );
      if (!app) {
        continue;
      }

      const decision: RumWebVitalRegressionDecision | null =
        RumWebVitalsRegressionDetector.evaluateRegression(
          row,
          context.sensitivityMultiplier,
        );

      if (!decision || !decision.isRegression) {
        continue;
      }

      qualifying.push({ app, row, decision });
    }

    if (qualifying.length === 0) {
      return [];
    }

    // Rank worst regressions first deterministically.
    qualifying.sort(
      (
        a: {
          app: ActiveRumApplication;
          row: RumWebVitalWindowRow;
          decision: RumWebVitalRegressionDecision;
        },
        b: {
          app: ActiveRumApplication;
          row: RumWebVitalWindowRow;
          decision: RumWebVitalRegressionDecision;
        },
      ): number => {
        const aHigh: number =
          a.decision.severity === AIInsightSeverity.High ? 1 : 0;
        const bHigh: number =
          b.decision.severity === AIInsightSeverity.High ? 1 : 0;
        if (bHigh !== aHigh) {
          return bHigh - aHigh;
        }
        const aPoor: number = a.decision.crossedIntoPoor ? 1 : 0;
        const bPoor: number = b.decision.crossedIntoPoor ? 1 : 0;
        if (bPoor !== aPoor) {
          return bPoor - aPoor;
        }
        if (
          b.decision.relativeChangePercent !== a.decision.relativeChangePercent
        ) {
          return (
            b.decision.relativeChangePercent - a.decision.relativeChangePercent
          );
        }
        return `${a.app.id}:${a.decision.vitalKey}:${a.row.route || ""}`.localeCompare(
          `${b.app.id}:${b.decision.vitalKey}:${b.row.route || ""}`,
        );
      },
    );

    const top: Array<{
      app: ActiveRumApplication;
      row: RumWebVitalWindowRow;
      decision: RumWebVitalRegressionDecision;
    }> = qualifying.slice(0, RUM_WEB_VITALS_MAX_INSIGHTS);

    // Stage 2: release correlation only when regressions exist.
    const changeEvents: Array<ChangeEvent> = await loadRecentChangeEvents({
      projectId: context.projectId,
      startTime: OneUptimeDate.addRemoveHours(
        context.now,
        -1 * RUM_WEB_VITALS_RELEASE_LOOKBACK_HOURS,
      ),
      endTime: context.now,
    });

    return top.map(
      (item: {
        app: ActiveRumApplication;
        row: RumWebVitalWindowRow;
        decision: RumWebVitalRegressionDecision;
      }): InsightCandidate => {
        const releaseCorrelation: RumUxReleaseCorrelationEvidence | undefined =
          matchReleaseCorrelation({
            rumApplicationId: item.app.id,
            rumApplicationName: item.app.name,
            appIdentifier: item.app.appIdentifier,
            recentAppVersion: item.row.recentAppVersion,
            baselineAppVersion: item.row.baselineAppVersion,
            changeEvents,
          });

        return RumWebVitalsRegressionDetector.buildCandidate({
          app: item.app,
          row: item.row,
          decision: item.decision,
          recentStart,
          baselineStart,
          now: context.now,
          releaseCorrelation,
        });
      },
    );
  }
}
