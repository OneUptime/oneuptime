import ChangeEvent from "../../../../../../Models/AnalyticsModels/ChangeEvent";
import {
  PRODUCT_ANALYTICS_SOURCE_APP_VERSION_SQL,
  productAnalyticsPageOfUrlSql,
} from "../../../../../../Models/AnalyticsModels/RumProductAnalyticsSession";
import {
  RumFrustrationSignalBreakdown,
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
  DbJSONResponse,
  Results,
} from "../../../../../Services/AnalyticsDatabaseService";
import RumSessionService from "../../../../../Services/RumSessionService";
import {
  getQuerySettings,
  INTERACTIVE_READ_TIME_LIMIT,
} from "../../../../AnalyticsDatabase/QuerySettingsHelper";
import { SQL, Statement } from "../../../../AnalyticsDatabase/Statement";
import logger from "../../../../Logger";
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
  readStringArray,
  readTrimmedString,
  roundTo,
} from "./RumUxHelpers";

/*
 * RumFrustrationSpike — deterministic zero-LLM detector over RumSessionV1
 * frustration signals (rage clicks, dead clicks, error clicks, refresh rage,
 * and application custom frustration signals).
 *
 * Compares each route's per-session frustration rate in the last hour
 * against its prior 24-hour baseline, gated by minimum session and
 * frustration-event noise floors so quiet routes never spam the inbox.
 * Correlates spikes with appVersion transitions or recent ChangeEvents.
 */

export const RUM_FRUSTRATION_RECENT_WINDOW_MINUTES: number = 60;
export const RUM_FRUSTRATION_BASELINE_WINDOW_HOURS: number = 24;

// Noise floors: ignore low-traffic routes and tiny counts.
export const RUM_FRUSTRATION_MIN_RECENT_SESSIONS: number = 20;
export const RUM_FRUSTRATION_MIN_BASELINE_SESSIONS: number = 20;
export const RUM_FRUSTRATION_MIN_RECENT_EVENTS: number = 5;

// >= 3x baseline rate counts as a frustration spike; >= 6x escalates to High.
export const RUM_FRUSTRATION_MIN_SPIKE_MULTIPLIER: number = 3;
export const RUM_FRUSTRATION_HIGH_SEVERITY_MULTIPLIER: number = 6;
export const RUM_FRUSTRATION_HIGH_SEVERITY_FRUSTRATED_SESSION_RATE: number = 0.25;
export const RUM_FRUSTRATION_HIGH_SEVERITY_ERROR_CLICK_SESSION_RATE: number = 0.15;

/*
 * Floor applied to baseline per-session rate (1 event per 100 sessions) when
 * computing multipliers so a zero-frustration baseline never divides by zero
 * and a tiny 0.5% background click rate on high-traffic routes does not alert.
 */
export const RUM_FRUSTRATION_MIN_BASELINE_RATE_FLOOR: number = 0.01;

export const RUM_FRUSTRATION_RELEASE_LOOKBACK_HOURS: number = 6;
export const RUM_FRUSTRATION_QUERY_ROW_LIMIT: number = 100;
export const RUM_FRUSTRATION_MAX_INSIGHTS: number = 5;
export const RUM_FRUSTRATION_SAMPLE_SESSIONS_LIMIT: number = 5;

export type FrustrationDominantSignal =
  | "rageClick"
  | "deadClick"
  | "errorClick"
  | "refreshRage"
  | "customSignal"
  | "total";

export interface RumFrustrationRouteRow {
  rumApplicationId: string;
  route: string;
  recentSessions: number;
  recentFrustratedSessions: number;
  recentSignals: RumFrustrationSignalBreakdown;
  baselineSessions: number;
  baselineFrustratedSessions: number;
  baselineSignals: RumFrustrationSignalBreakdown;
  elementOrSignal?: string | undefined;
  recentAppVersion?: string | undefined;
  baselineAppVersion?: string | undefined;
  sampleSessionIds?: Array<string> | undefined;
}

export interface RumFrustrationSpikeDecision {
  isSpike: boolean;
  dominantSignal: FrustrationDominantSignal;
  spikeMultiplier: number;
  severity: AIInsightSeverity;
  recentEventCount: number;
  baselineEventCount: number;
  recentTotalEvents: number;
  baselineTotalEvents: number;
  recentRatePerSession: number;
  baselineRatePerSession: number;
  recentFrustratedSessionRate: number;
}

const SIGNAL_LABELS: Record<FrustrationDominantSignal, string> = {
  rageClick: "rage clicks",
  deadClick: "dead clicks",
  errorClick: "error clicks",
  refreshRage: "refresh rage",
  customSignal: "custom frustration signals",
  total: "frustration events",
};

function sumSignals(signals: RumFrustrationSignalBreakdown): number {
  return (
    Math.max(0, signals.rageClicks) +
    Math.max(0, signals.deadClicks) +
    Math.max(0, signals.errorClicks) +
    Math.max(0, signals.refreshRage) +
    Math.max(0, signals.customFrustrationSignals)
  );
}

export default class RumFrustrationSpikeDetector implements InsightDetector {
  public insightType: AIInsightType = AIInsightType.RumFrustrationSpike;

  /*
   * Build the parameterized ClickHouse query over RumSessionV1. Exported for
   * direct query-shape & parameterization verification in tests.
   */
  public static buildQueryStatement(data: {
    projectId: ObjectID;
    rumApplicationIds: Array<ObjectID>;
    baselineStart: Date;
    recentStart: Date;
    now: Date;
  }): Statement {
    const routeExpr: string = productAnalyticsPageOfUrlSql("rawRoute");
    const entryExpr: string = productAnalyticsPageOfUrlSql("aggEntryUrl");
    const appVersionExpr: string = PRODUCT_ANALYTICS_SOURCE_APP_VERSION_SQL;

    const statement: Statement = SQL`SELECT
      rumApplicationId,
      route,
      toFloat64(countIf(sessionStart >= ${{
        type: TableColumnType.DateTime64,
        value: data.recentStart,
      }})) AS recentSessions,
      toFloat64(countIf(sessionStart >= ${{
        type: TableColumnType.DateTime64,
        value: data.recentStart,
      }} AND sessionFrustrationTotal > 0)) AS recentFrustratedSessions,
      toFloat64(sumIf(rageClicks, sessionStart >= ${{
        type: TableColumnType.DateTime64,
        value: data.recentStart,
      }})) AS recentRageClicks,
      toFloat64(sumIf(deadClicks, sessionStart >= ${{
        type: TableColumnType.DateTime64,
        value: data.recentStart,
      }})) AS recentDeadClicks,
      toFloat64(sumIf(errorClicks, sessionStart >= ${{
        type: TableColumnType.DateTime64,
        value: data.recentStart,
      }})) AS recentErrorClicks,
      toFloat64(sumIf(refreshRage, sessionStart >= ${{
        type: TableColumnType.DateTime64,
        value: data.recentStart,
      }})) AS recentRefreshRage,
      toFloat64(sumIf(customFrustration, sessionStart >= ${{
        type: TableColumnType.DateTime64,
        value: data.recentStart,
      }})) AS recentCustomFrustration,
      toFloat64(countIf(sessionStart < ${{
        type: TableColumnType.DateTime64,
        value: data.recentStart,
      }})) AS baselineSessions,
      toFloat64(countIf(sessionStart < ${{
        type: TableColumnType.DateTime64,
        value: data.recentStart,
      }} AND sessionFrustrationTotal > 0)) AS baselineFrustratedSessions,
      toFloat64(sumIf(rageClicks, sessionStart < ${{
        type: TableColumnType.DateTime64,
        value: data.recentStart,
      }})) AS baselineRageClicks,
      toFloat64(sumIf(deadClicks, sessionStart < ${{
        type: TableColumnType.DateTime64,
        value: data.recentStart,
      }})) AS baselineDeadClicks,
      toFloat64(sumIf(errorClicks, sessionStart < ${{
        type: TableColumnType.DateTime64,
        value: data.recentStart,
      }})) AS baselineErrorClicks,
      toFloat64(sumIf(refreshRage, sessionStart < ${{
        type: TableColumnType.DateTime64,
        value: data.recentStart,
      }})) AS baselineRefreshRage,
      toFloat64(sumIf(customFrustration, sessionStart < ${{
        type: TableColumnType.DateTime64,
        value: data.recentStart,
      }})) AS baselineCustomFrustration,
      anyIf(topCustomSignal, sessionStart >= ${{
        type: TableColumnType.DateTime64,
        value: data.recentStart,
      }} AND topCustomSignal != '' AND customFrustration > 0) AS elementOrSignal,
      arrayElement(topKIf(1)(sessionAppVersion, sessionStart >= ${{
        type: TableColumnType.DateTime64,
        value: data.recentStart,
      }} AND sessionAppVersion != ''), 1) AS recentAppVersion,
      arrayElement(topKIf(1)(sessionAppVersion, sessionStart < ${{
        type: TableColumnType.DateTime64,
        value: data.recentStart,
      }} AND sessionAppVersion != ''), 1) AS baselineAppVersion,
      arraySlice(groupArrayIf(sessionId, sessionStart >= ${{
        type: TableColumnType.DateTime64,
        value: data.recentStart,
      }} AND sessionFrustrationTotal > 0), 1, ${{
        type: TableColumnType.Number,
        value: RUM_FRUSTRATION_SAMPLE_SESSIONS_LIMIT,
      }}) AS sampleSessionIds
    FROM (
      SELECT
        rumApplicationId,
        sessionId,
        min(startTime) AS sessionStart,
        toInt64(argMax(rageClickCount, version)) AS rageClicks,
        toInt64(argMax(deadClickCount, version)) AS deadClicks,
        toInt64(argMax(errorClickCount, version)) AS errorClicks,
        toInt64(argMax(refreshRageCount, version)) AS refreshRage,
        toInt64(argMax(customSignalFrustrationCount, version)) AS customFrustration,
        toInt64(argMax(rageClickCount + deadClickCount + errorClickCount + refreshRageCount + customSignalFrustrationCount, version)) AS sessionFrustrationTotal,
        arrayElement(argMax(customSignalNames, version), 1) AS topCustomSignal,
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
        AND retentionDate >= today()
      GROUP BY rumApplicationId, sessionId
    )
    ARRAY JOIN if(notEmpty(normalizedRoutes), normalizedRoutes, ['/']) AS route
    GROUP BY rumApplicationId, route
    HAVING recentSessions >= ${{
      type: TableColumnType.Number,
      value: RUM_FRUSTRATION_MIN_RECENT_SESSIONS,
    }}
      AND (recentRageClicks + recentDeadClicks + recentErrorClicks + recentRefreshRage + recentCustomFrustration) >= ${{
        type: TableColumnType.Number,
        value: RUM_FRUSTRATION_MIN_RECENT_EVENTS,
      }}
    ORDER BY (recentRageClicks + recentDeadClicks + recentErrorClicks + recentRefreshRage + recentCustomFrustration) DESC, recentSessions DESC
    LIMIT ${{
      type: TableColumnType.Number,
      value: RUM_FRUSTRATION_QUERY_ROW_LIMIT,
    }}`,
    );

    statement.append(getQuerySettings({ ...INTERACTIVE_READ_TIME_LIMIT }));
    return statement;
  }

  /*
   * Pure decision: checks each built-in frustration signal (rage clicks,
   * dead clicks, error clicks, refresh rage, custom frustration signals) and
   * total frustration rate per session against its 24h baseline.
   */
  public static evaluateRouteSpike(
    row: RumFrustrationRouteRow,
    sensitivityMultiplier: number = 1,
  ): RumFrustrationSpikeDecision {
    const effectiveSensitivity: number = normalizeSensitivityMultiplier(
      sensitivityMultiplier,
    );
    const minMultiplier: number =
      RUM_FRUSTRATION_MIN_SPIKE_MULTIPLIER * effectiveSensitivity;

    const recentTotal: number = sumSignals(row.recentSignals);
    const baselineTotal: number = sumSignals(row.baselineSignals);
    const recentRate: number =
      row.recentSessions > 0 ? recentTotal / row.recentSessions : 0;
    const baselineRate: number =
      row.baselineSessions > 0 ? baselineTotal / row.baselineSessions : 0;
    const recentFrustratedSessionRate: number =
      row.recentSessions > 0
        ? Math.min(1, row.recentFrustratedSessions / row.recentSessions)
        : 0;

    if (
      row.recentSessions < RUM_FRUSTRATION_MIN_RECENT_SESSIONS ||
      row.baselineSessions < RUM_FRUSTRATION_MIN_BASELINE_SESSIONS ||
      recentTotal < RUM_FRUSTRATION_MIN_RECENT_EVENTS
    ) {
      return {
        isSpike: false,
        dominantSignal: "total",
        spikeMultiplier: 0,
        severity: AIInsightSeverity.Medium,
        recentEventCount: recentTotal,
        baselineEventCount: baselineTotal,
        recentTotalEvents: recentTotal,
        baselineTotalEvents: baselineTotal,
        recentRatePerSession: recentRate,
        baselineRatePerSession: baselineRate,
        recentFrustratedSessionRate,
      };
    }

    const candidates: Array<{
      signal: FrustrationDominantSignal;
      recentCount: number;
      baselineCount: number;
    }> = [
      {
        signal: "rageClick",
        recentCount: Math.max(0, row.recentSignals.rageClicks),
        baselineCount: Math.max(0, row.baselineSignals.rageClicks),
      },
      {
        signal: "deadClick",
        recentCount: Math.max(0, row.recentSignals.deadClicks),
        baselineCount: Math.max(0, row.baselineSignals.deadClicks),
      },
      {
        signal: "errorClick",
        recentCount: Math.max(0, row.recentSignals.errorClicks),
        baselineCount: Math.max(0, row.baselineSignals.errorClicks),
      },
      {
        signal: "refreshRage",
        recentCount: Math.max(0, row.recentSignals.refreshRage),
        baselineCount: Math.max(0, row.baselineSignals.refreshRage),
      },
      {
        signal: "customSignal",
        recentCount: Math.max(0, row.recentSignals.customFrustrationSignals),
        baselineCount: Math.max(
          0,
          row.baselineSignals.customFrustrationSignals,
        ),
      },
      {
        signal: "total",
        recentCount: recentTotal,
        baselineCount: baselineTotal,
      },
    ];

    let best: {
      signal: FrustrationDominantSignal;
      multiplier: number;
      recentCount: number;
      baselineCount: number;
      recentSignalRate: number;
      baselineSignalRate: number;
    } | null = null;

    for (const candidate of candidates) {
      if (candidate.recentCount < RUM_FRUSTRATION_MIN_RECENT_EVENTS) {
        continue;
      }

      const recentSignalRate: number =
        candidate.recentCount / row.recentSessions;
      const baselineSignalRate: number =
        candidate.baselineCount / row.baselineSessions;
      const effectiveBaselineRate: number = Math.max(
        baselineSignalRate,
        RUM_FRUSTRATION_MIN_BASELINE_RATE_FLOOR,
      );
      const multiplier: number = recentSignalRate / effectiveBaselineRate;

      if (multiplier < minMultiplier) {
        continue;
      }

      // Prefer specific signals over "total" on equal multiplier, otherwise highest multiplier.
      if (
        !best ||
        multiplier > best.multiplier ||
        (multiplier === best.multiplier &&
          best.signal === "total" &&
          candidate.signal !== "total")
      ) {
        best = {
          signal: candidate.signal,
          multiplier,
          recentCount: candidate.recentCount,
          baselineCount: candidate.baselineCount,
          recentSignalRate,
          baselineSignalRate,
        };
      }
    }

    if (!best) {
      const effectiveTotalBaseline: number = Math.max(
        baselineRate,
        RUM_FRUSTRATION_MIN_BASELINE_RATE_FLOOR,
      );
      return {
        isSpike: false,
        dominantSignal: "total",
        spikeMultiplier: recentRate / effectiveTotalBaseline,
        severity: AIInsightSeverity.Medium,
        recentEventCount: recentTotal,
        baselineEventCount: baselineTotal,
        recentTotalEvents: recentTotal,
        baselineTotalEvents: baselineTotal,
        recentRatePerSession: recentRate,
        baselineRatePerSession: baselineRate,
        recentFrustratedSessionRate,
      };
    }

    const isHighSeverity: boolean =
      best.multiplier >= RUM_FRUSTRATION_HIGH_SEVERITY_MULTIPLIER ||
      recentFrustratedSessionRate >=
        RUM_FRUSTRATION_HIGH_SEVERITY_FRUSTRATED_SESSION_RATE ||
      (best.signal === "errorClick" &&
        recentFrustratedSessionRate >=
          RUM_FRUSTRATION_HIGH_SEVERITY_ERROR_CLICK_SESSION_RATE);

    return {
      isSpike: true,
      dominantSignal: best.signal,
      spikeMultiplier: best.multiplier,
      severity: isHighSeverity
        ? AIInsightSeverity.High
        : AIInsightSeverity.Medium,
      recentEventCount: best.recentCount,
      baselineEventCount: best.baselineCount,
      recentTotalEvents: recentTotal,
      baselineTotalEvents: baselineTotal,
      recentRatePerSession: best.recentSignalRate,
      baselineRatePerSession: best.baselineSignalRate,
      recentFrustratedSessionRate,
    };
  }

  /*
   * Stable dedupe fingerprint: per RUM application and normalized route, so
   * dynamic IDs in URLs collapse to one insight and shifting between rage and
   * error clicks on the same broken page refreshes instead of duplicating.
   */
  public static buildFingerprint(
    rumApplicationId: string,
    route: string,
  ): string {
    return `rum-frustration:${rumApplicationId.trim().toLowerCase()}:${normalizeRumRouteForFingerprint(route)}`;
  }

  public static buildCandidate(data: {
    app: ActiveRumApplication;
    row: RumFrustrationRouteRow;
    decision: RumFrustrationSpikeDecision;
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
    const signalLabel: string = SIGNAL_LABELS[decision.dominantSignal];
    const cleanRoute: string = row.route.trim() || "/";
    const multiplierText: string = `${decision.spikeMultiplier.toFixed(1)}x`;
    const recentFrustratedPct: string = (
      decision.recentFrustratedSessionRate * 100
    ).toFixed(1);

    const detailLines: Array<string> = [
      `**User frustration spike on ${formatCodeSpan(cleanRoute)} in ${formatCodeSpan(app.name)}**`,
      "",
      `- Dominant signal: **${signalLabel}** jumped **${multiplierText}** vs prior ${RUM_FRUSTRATION_BASELINE_WINDOW_HOURS}h baseline`,
      `- Recent (${RUM_FRUSTRATION_RECENT_WINDOW_MINUTES}m): ${decision.recentEventCount} ${signalLabel} across ${row.recentSessions} sessions (${decision.recentRatePerSession.toFixed(2)}/session; ${row.recentFrustratedSessions} frustrated sessions, ${recentFrustratedPct}%)`,
      `- Baseline (prior ${RUM_FRUSTRATION_BASELINE_WINDOW_HOURS}h): ${decision.baselineEventCount} ${signalLabel} across ${row.baselineSessions} sessions (${decision.baselineRatePerSession.toFixed(2)}/session)`,
    ];

    if (row.elementOrSignal) {
      detailLines.push(
        `- Triggered element/custom signal: ${formatCodeSpan(row.elementOrSignal)}`,
      );
    }

    const releaseBullet: string | null =
      formatReleaseCorrelationBullet(releaseCorrelation);
    if (releaseBullet) {
      detailLines.push(releaseBullet);
    }

    detailLines.push(
      "",
      "| Signal | Last 1h | Prior 24h |",
      "| --- | --- | --- |",
      `| Rage clicks | ${row.recentSignals.rageClicks} | ${row.baselineSignals.rageClicks} |`,
      `| Dead clicks | ${row.recentSignals.deadClicks} | ${row.baselineSignals.deadClicks} |`,
      `| Error clicks | ${row.recentSignals.errorClicks} | ${row.baselineSignals.errorClicks} |`,
      `| Refresh rage | ${row.recentSignals.refreshRage} | ${row.baselineSignals.refreshRage} |`,
      `| Custom frustration signals | ${row.recentSignals.customFrustrationSignals} | ${row.baselineSignals.customFrustrationSignals} |`,
      `| Sessions | ${row.recentSessions} | ${row.baselineSessions} |`,
    );

    if (row.sampleSessionIds && row.sampleSessionIds.length > 0) {
      detailLines.push(
        "",
        `Sample frustrated replay sessions: ${row.sampleSessionIds
          .map((sessionId: string): string => {
            return formatCodeSpan(sessionId, 64);
          })
          .join(", ")}`,
      );
    }

    const titleTarget: string = row.elementOrSignal
      ? `${cleanRoute} (${row.elementOrSignal})`
      : cleanRoute;

    return {
      insightType: AIInsightType.RumFrustrationSpike,
      fingerprint: RumFrustrationSpikeDetector.buildFingerprint(
        app.id,
        cleanRoute,
      ),
      title: `RUM frustration spike: ${signalLabel} ${multiplierText} on ${titleTarget} in ${app.name}`,
      detailMarkdown: detailLines.join("\n"),
      severity: decision.severity,
      serviceName: app.name,
      evidence: {
        rumFrustration: {
          rumApplicationId: app.id,
          rumApplicationName: app.name,
          route: cleanRoute,
          ...(row.elementOrSignal
            ? { elementOrSignal: row.elementOrSignal }
            : {}),
          dominantSignal: decision.dominantSignal,
          windowStartTime: recentStart.toISOString(),
          windowEndTime: now.toISOString(),
          baselineStartTime: baselineStart.toISOString(),
          baselineEndTime: recentStart.toISOString(),
          recentSessionCount: row.recentSessions,
          recentFrustratedSessionCount: row.recentFrustratedSessions,
          recentFrustrationEventCount: decision.recentTotalEvents,
          recentFrustrationRatePerSession: roundTo(
            decision.recentRatePerSession,
            4,
          ),
          recentSignals: row.recentSignals,
          baselineSessionCount: row.baselineSessions,
          baselineFrustratedSessionCount: row.baselineFrustratedSessions,
          baselineFrustrationEventCount: decision.baselineTotalEvents,
          baselineFrustrationRatePerSession: roundTo(
            decision.baselineRatePerSession,
            4,
          ),
          baselineSignals: row.baselineSignals,
          spikeMultiplier: roundTo(decision.spikeMultiplier, 2),
          ...(row.sampleSessionIds && row.sampleSessionIds.length > 0
            ? { sampleSessionIds: row.sampleSessionIds }
            : {}),
          ...(releaseCorrelation ? { releaseCorrelation } : {}),
        },
      },
    };
  }

  public static parseRows(
    rawRows: Array<JSONObject>,
  ): Array<RumFrustrationRouteRow> {
    const parsed: Array<RumFrustrationRouteRow> = [];

    for (const raw of rawRows) {
      const rumApplicationId: string = readTrimmedString(
        raw,
        "rumApplicationId",
      );
      if (!rumApplicationId) {
        continue;
      }

      const route: string = readTrimmedString(raw, "route") || "/";
      const elementOrSignal: string = readTrimmedString(raw, "elementOrSignal");
      const recentAppVersion: string = readTrimmedString(
        raw,
        "recentAppVersion",
      );
      const baselineAppVersion: string = readTrimmedString(
        raw,
        "baselineAppVersion",
      );
      const sampleSessionIds: Array<string> = readStringArray(
        raw,
        "sampleSessionIds",
        RUM_FRUSTRATION_SAMPLE_SESSIONS_LIMIT,
      );

      parsed.push({
        rumApplicationId,
        route,
        recentSessions: readNonNegativeInt(raw, "recentSessions"),
        recentFrustratedSessions: readNonNegativeInt(
          raw,
          "recentFrustratedSessions",
        ),
        recentSignals: {
          rageClicks: readNonNegativeInt(raw, "recentRageClicks"),
          deadClicks: readNonNegativeInt(raw, "recentDeadClicks"),
          errorClicks: readNonNegativeInt(raw, "recentErrorClicks"),
          refreshRage: readNonNegativeInt(raw, "recentRefreshRage"),
          customFrustrationSignals: readNonNegativeInt(
            raw,
            "recentCustomFrustration",
          ),
        },
        baselineSessions: readNonNegativeInt(raw, "baselineSessions"),
        baselineFrustratedSessions: readNonNegativeInt(
          raw,
          "baselineFrustratedSessions",
        ),
        baselineSignals: {
          rageClicks: readNonNegativeInt(raw, "baselineRageClicks"),
          deadClicks: readNonNegativeInt(raw, "baselineDeadClicks"),
          errorClicks: readNonNegativeInt(raw, "baselineErrorClicks"),
          refreshRage: readNonNegativeInt(raw, "baselineRefreshRage"),
          customFrustrationSignals: readNonNegativeInt(
            raw,
            "baselineCustomFrustration",
          ),
        },
        ...(elementOrSignal ? { elementOrSignal } : {}),
        ...(recentAppVersion ? { recentAppVersion } : {}),
        ...(baselineAppVersion ? { baselineAppVersion } : {}),
        ...(sampleSessionIds.length > 0 ? { sampleSessionIds } : {}),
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

    const recentStart: Date = OneUptimeDate.addRemoveMinutes(
      context.now,
      -1 * RUM_FRUSTRATION_RECENT_WINDOW_MINUTES,
    );
    const baselineStart: Date = OneUptimeDate.addRemoveHours(
      recentStart,
      -1 * RUM_FRUSTRATION_BASELINE_WINDOW_HOURS,
    );

    let rawRows: Array<JSONObject> = [];
    try {
      const statement: Statement =
        RumFrustrationSpikeDetector.buildQueryStatement({
          projectId: context.projectId,
          rumApplicationIds: apps.map((app: ActiveRumApplication): ObjectID => {
            return app.objectId;
          }),
          baselineStart,
          recentStart,
          now: context.now,
        });

      const resultSet: Results =
        await RumSessionService.executeQuery(statement);
      const response: DbJSONResponse = await resultSet.json<{
        data?: Array<JSONObject>;
      }>();
      rawRows = response.data || [];
    } catch (error) {
      logger.debug(
        `RumFrustrationSpikeDetector: failed to query RumSession for project ${context.projectId.toString()} (missing table or unavailable): ${error}`,
      );
      return [];
    }

    const rows: Array<RumFrustrationRouteRow> =
      RumFrustrationSpikeDetector.parseRows(rawRows);

    const qualifying: Array<{
      app: ActiveRumApplication;
      row: RumFrustrationRouteRow;
      decision: RumFrustrationSpikeDecision;
    }> = [];

    for (const row of rows) {
      const app: ActiveRumApplication | undefined = appById.get(
        row.rumApplicationId.toLowerCase(),
      );
      if (!app) {
        continue;
      }

      const decision: RumFrustrationSpikeDecision =
        RumFrustrationSpikeDetector.evaluateRouteSpike(
          row,
          context.sensitivityMultiplier,
        );

      if (!decision.isSpike) {
        continue;
      }

      qualifying.push({ app, row, decision });
    }

    if (qualifying.length === 0) {
      return [];
    }

    // Rank worst spikes first, deterministically, and cap emitted insights.
    qualifying.sort(
      (
        a: {
          app: ActiveRumApplication;
          row: RumFrustrationRouteRow;
          decision: RumFrustrationSpikeDecision;
        },
        b: {
          app: ActiveRumApplication;
          row: RumFrustrationRouteRow;
          decision: RumFrustrationSpikeDecision;
        },
      ): number => {
        const aHigh: number =
          a.decision.severity === AIInsightSeverity.High ? 1 : 0;
        const bHigh: number =
          b.decision.severity === AIInsightSeverity.High ? 1 : 0;
        if (bHigh !== aHigh) {
          return bHigh - aHigh;
        }
        if (b.decision.spikeMultiplier !== a.decision.spikeMultiplier) {
          return b.decision.spikeMultiplier - a.decision.spikeMultiplier;
        }
        if (b.decision.recentEventCount !== a.decision.recentEventCount) {
          return b.decision.recentEventCount - a.decision.recentEventCount;
        }
        return `${a.app.id}:${a.row.route}`.localeCompare(
          `${b.app.id}:${b.row.route}`,
        );
      },
    );

    // Deduplicate normalized route fingerprints before capping (e.g., /orders/1 vs /orders/2).
    const deduped: Array<{
      app: ActiveRumApplication;
      row: RumFrustrationRouteRow;
      decision: RumFrustrationSpikeDecision;
    }> = [];
    const seenFingerprints: Set<string> = new Set<string>();

    for (const item of qualifying) {
      const fingerprint: string = RumFrustrationSpikeDetector.buildFingerprint(
        item.app.id,
        item.row.route,
      );
      if (seenFingerprints.has(fingerprint)) {
        continue;
      }
      seenFingerprints.add(fingerprint);
      deduped.push(item);
      if (deduped.length >= RUM_FRUSTRATION_MAX_INSIGHTS) {
        break;
      }
    }

    // Stage 2: best-effort release correlation only when spikes exist.
    const changeEvents: Array<ChangeEvent> = await loadRecentChangeEvents({
      projectId: context.projectId,
      startTime: OneUptimeDate.addRemoveHours(
        context.now,
        -1 * RUM_FRUSTRATION_RELEASE_LOOKBACK_HOURS,
      ),
      endTime: context.now,
    });

    return deduped.map(
      (item: {
        app: ActiveRumApplication;
        row: RumFrustrationRouteRow;
        decision: RumFrustrationSpikeDecision;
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

        return RumFrustrationSpikeDetector.buildCandidate({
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
