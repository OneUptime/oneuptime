import { SpanStatus } from "../../../../Models/AnalyticsModels/Span";
import ServiceLevelObjective from "../../../../Models/DatabaseModels/ServiceLevelObjective";
import TelemetryException from "../../../../Models/DatabaseModels/TelemetryException";
import FixProductionStatus from "../../../../Types/AI/FixProductionStatus";
import AnalyticsTableName from "../../../../Types/AnalyticsDatabase/AnalyticsTableName";
import TableColumnType from "../../../../Types/AnalyticsDatabase/TableColumnType";
import InBetween from "../../../../Types/BaseDatabase/InBetween";
import Includes from "../../../../Types/BaseDatabase/Includes";
import SortOrder from "../../../../Types/BaseDatabase/SortOrder";
import OneUptimeDate from "../../../../Types/Date";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import SloHistoryMetricName from "../../../../Types/ServiceLevelObjective/SloHistoryMetricName";
import {
  DbJSONResponse,
  Results,
} from "../../../Services/AnalyticsDatabaseService";
import ExceptionInstanceService, {
  EXCEPTION_ORIGINALS_SQL,
} from "../../../Services/ExceptionInstanceService";
import ServiceLevelObjectiveService from "../../../Services/ServiceLevelObjectiveService";
import SloHistoryService from "../../../Services/SloHistoryService";
import TelemetryExceptionService from "../../../Services/TelemetryExceptionService";
import TraceAggregationService, {
  ServiceLatencyProfile,
  ServiceLatencyProfileRow,
} from "../../../Services/TraceAggregationService";
import QueryHelper from "../../../Types/Database/QueryHelper";
import { getQuerySettings } from "../../AnalyticsDatabase/QuerySettingsHelper";
import { SQL, Statement } from "../../AnalyticsDatabase/Statement";
import logger from "../../Logger";
import CaptureSpan from "../../Telemetry/CaptureSpan";
import {
  CHANGE_IMPACT_THRESHOLDS,
  ChangeImpact,
  ChangeWindowStats,
  MAX_REASON_TEXT_LENGTH,
  NewExceptionType,
  assessChangeImpact,
} from "../SRE/ChangeImpact";
import { NEW_EXCEPTION_LEAD_MINUTES } from "../SRE/RecentChangesContext";
import { quotedUntrustedLine } from "../SRE/UntrustedText";
import { FIX_TELEMETRY_READ_SECONDS } from "./FixProductionTelemetry";
import {
  FIX_PRODUCTION_THRESHOLDS,
  FixProductionVerdict,
  HOUR_IN_MS,
  describeDeploy,
  fitVerdict,
} from "./FixProductionVerdict";

/*
 * Global side-effect regression guardrail for FixProductionVerifier (#13178).
 *
 * Before any deployed fix PR settles as FixProductionStatus.Verified, this
 * guard checks service-wide production health around the deploy so a fix
 * that solved its target symptom while breaking something else is settled as
 * Regressed with an explicit explanation:
 *
 *   - Service-wide span error rate spike (via ChangeImpact thresholds)
 *   - Service-wide p99 latency spike (via ChangeImpact thresholds)
 *   - Service-wide exception rate spike (via ChangeImpact thresholds)
 *   - New exception types first seen in the deployed version (via ChangeImpact)
 *   - SLO error-budget burn-rate spike on SLOs covering the service/monitors
 *
 * Conservative and fail-safe:
 *   - Thin or missing telemetry never false-fails (stays Verified).
 *   - Reader failures log a warning and fail open so transient telemetry
 *     outages never crash FixProductionVerifier or block settlement.
 */

export const SIDE_EFFECT_GUARD_THRESHOLDS: {
  // Reused directly from ChangeImpact for span error rate, p99, exceptions, and new exception types.
  readonly changeImpact: typeof CHANGE_IMPACT_THRESHOLDS;
  // Minimum post-deploy SLO burn rate to flag (2x = consuming error budget at twice the sustainable pace).
  readonly minSloBurnRateAfter: number;
  // Post-deploy SLO burn rate must be at least this multiple of pre-deploy burn rate.
  readonly sloBurnRateRatio: number;
  // Minimum absolute burn-rate increase (1x), so tiny fluctuations like 0.1x -> 0.5x never flag.
  readonly sloBurnRateMinIncrease: number;
  // Maximum symmetric comparison window (hours) before vs. after deploy rollout grace.
  readonly maxComparisonWindowHours: number;
  // Cap on enabled SLOs checked per fix.
  readonly maxSlosChecked: number;
  // Maximum SLO burn-rate regressions named in productionSummary.
  readonly maxSloReasonsCited: number;
  // Maximum new exception rows read from TelemetryException.
  readonly maxNewExceptionsRead: number;
} = {
  changeImpact: CHANGE_IMPACT_THRESHOLDS,
  minSloBurnRateAfter: 2,
  sloBurnRateRatio: CHANGE_IMPACT_THRESHOLDS.errorRateRatio,
  sloBurnRateMinIncrease: 1,
  maxComparisonWindowHours: 24,
  maxSlosChecked: 10,
  maxSloReasonsCited: 2,
  maxNewExceptionsRead: 10,
};

// Minimal deploy metadata needed by the side-effect guardrail.
export interface SideEffectDeployInfo {
  deployedAt: Date;
  deployedVersion?: string | undefined;
  deployedCommitSha?: string | undefined;
}

// Symmetric pre-/post-deploy comparison windows for one deployed fix.
export interface SideEffectGuardWindows {
  beforeStart: Date;
  beforeEnd: Date;
  afterStart: Date;
  afterEnd: Date;
  durationMinutes: number;
  newExceptionFirstSeenFrom: Date;
  newExceptionFirstSeenTo: Date;
}

// Before vs. after average error-budget burn rate for one SLO.
export interface SloBurnComparison {
  sloId: string;
  sloName: string;
  // Average burn rate in the baseline window before deploy (null when no history).
  burnRateBefore: number | null;
  // Average burn rate in the post-deploy window (null when no history).
  burnRateAfter: number | null;
  // Optional history sample counts; 0 treats that side as missing.
  samplesBefore?: number | undefined;
  samplesAfter?: number | undefined;
}

// All telemetry inputs evaluated by the pure side-effect assessment.
export interface SideEffectGuardSignals {
  before?: ChangeWindowStats | undefined;
  after?: ChangeWindowStats | undefined;
  newExceptionTypes?: Array<NewExceptionType> | undefined;
  version?: string | undefined;
  sloBurns?: Array<SloBurnComparison> | undefined;
}

// Pure evaluation output of the side-effect guardrail.
export interface SideEffectGuardAssessment {
  hasRegression: boolean;
  reasons: Array<string>;
  changeImpact: ChangeImpact;
  regressedSlos: Array<SloBurnComparison>;
}

// Verdict returned after applying the side-effect guardrail.
export interface GuardedFixProductionVerdict extends FixProductionVerdict {
  // True when the target fix passed, but collateral regressions downgraded Verified -> Regressed.
  sideEffectRegressed?: boolean | undefined;
  sideEffectReasons?: Array<string> | undefined;
}

export interface SideEffectGuardInput {
  verdict: FixProductionVerdict;
  projectId: ObjectID;
  serviceId?: ObjectID | undefined;
  monitorIds?: Array<ObjectID> | undefined;
  shipped: SideEffectDeployInfo;
  now: Date;
  // Fingerprints belonging to the target exception fix, excluded from "new exception" checks.
  excludeExceptionFingerprints?: Array<string> | undefined;
}

// "0x", "0.25x", "3.5x", "14.4x".
export function formatBurnRate(burnRate: number): string {
  if (!Number.isFinite(burnRate) || burnRate <= 0) {
    return "0x";
  }

  if (burnRate < 1) {
    return `${burnRate.toFixed(2).replace(/0+$/, "").replace(/\.$/, "")}x`;
  }

  return `${burnRate.toFixed(1).replace(/\.0$/, "")}x`;
}

/*
 * Computes symmetric before/after windows around a deploy (capped at
 * maxComparisonWindowHours so diurnal traffic aligns, ClickHouse scans stay
 * bounded, and unrelated deploys days later are not attributed to this fix).
 * New exception types remain bounded by deployedVersion across the full time
 * since deploy (with NEW_EXCEPTION_LEAD_MINUTES lead for post-rollout deploy
 * event timestamps).
 */
export function computeGuardWindows(data: {
  shipped: SideEffectDeployInfo;
  now: Date;
}): SideEffectGuardWindows {
  const deployedAt: Date = data.shipped.deployedAt;
  const afterStart: Date = OneUptimeDate.addRemoveMinutes(
    deployedAt,
    FIX_PRODUCTION_THRESHOLDS.rolloutGraceMinutes,
  );
  const maxWindowMs: number =
    SIDE_EFFECT_GUARD_THRESHOLDS.maxComparisonWindowHours * HOUR_IN_MS;
  const availableAfterMs: number = Math.max(
    0,
    data.now.getTime() - afterStart.getTime(),
  );
  const windowMs: number = Math.min(availableAfterMs, maxWindowMs);
  const afterEnd: Date = new Date(afterStart.getTime() + windowMs);
  const beforeEnd: Date = deployedAt;
  const beforeStart: Date = new Date(deployedAt.getTime() - windowMs);

  return {
    beforeStart,
    beforeEnd,
    afterStart,
    afterEnd,
    durationMinutes: windowMs / (60 * 1000),
    newExceptionFirstSeenFrom: OneUptimeDate.addRemoveMinutes(
      deployedAt,
      -NEW_EXCEPTION_LEAD_MINUTES,
    ),
    newExceptionFirstSeenTo: data.now,
  };
}

/*
 * Whether one SLO experienced a post-deploy error-budget burn spike. Missing
 * history on either side never false-fails.
 */
export function isSloBurnSpike(comparison: SloBurnComparison): boolean {
  if (
    comparison.burnRateBefore === null ||
    comparison.burnRateAfter === null ||
    !Number.isFinite(comparison.burnRateBefore) ||
    !Number.isFinite(comparison.burnRateAfter)
  ) {
    return false;
  }

  if (
    (comparison.samplesBefore !== undefined && comparison.samplesBefore <= 0) ||
    (comparison.samplesAfter !== undefined && comparison.samplesAfter <= 0)
  ) {
    return false;
  }

  const before: number = Math.max(0, comparison.burnRateBefore);
  const after: number = Math.max(0, comparison.burnRateAfter);
  const thresholds: typeof SIDE_EFFECT_GUARD_THRESHOLDS =
    SIDE_EFFECT_GUARD_THRESHOLDS;

  return (
    after >= thresholds.minSloBurnRateAfter &&
    after >= before * thresholds.sloBurnRateRatio &&
    after - before >= thresholds.sloBurnRateMinIncrease
  );
}

/*
 * Evaluates all service-wide side-effect signals deterministically using
 * ChangeImpact thresholds plus SLO burn-rate spike thresholds.
 */
export function assessSideEffects(
  signals: SideEffectGuardSignals,
): SideEffectGuardAssessment {
  const changeImpact: ChangeImpact = assessChangeImpact({
    before: signals.before,
    after: signals.after,
    newExceptionTypes: signals.newExceptionTypes,
    version: signals.version,
  });

  const reasons: Array<string> = [...changeImpact.reasons];

  const regressedSlos: Array<SloBurnComparison> = (signals.sloBurns || [])
    .filter(isSloBurnSpike)
    .sort((a: SloBurnComparison, b: SloBurnComparison): number => {
      const deltaA: number =
        Math.max(0, a.burnRateAfter!) - Math.max(0, a.burnRateBefore!);
      const deltaB: number =
        Math.max(0, b.burnRateAfter!) - Math.max(0, b.burnRateBefore!);

      if (deltaB !== deltaA) {
        return deltaB - deltaA;
      }

      return (a.sloName || a.sloId).localeCompare(b.sloName || b.sloId);
    });

  if (regressedSlos.length > 0) {
    const cited: Array<SloBurnComparison> = regressedSlos.slice(
      0,
      SIDE_EFFECT_GUARD_THRESHOLDS.maxSloReasonsCited,
    );

    for (const slo of cited) {
      reasons.push(
        `SLO ${quotedUntrustedLine(
          slo.sloName || "SLO",
          MAX_REASON_TEXT_LENGTH,
        )} error-budget burn ${formatBurnRate(
          Math.max(0, slo.burnRateBefore!),
        )} → ${formatBurnRate(Math.max(0, slo.burnRateAfter!))}`,
      );
    }

    const extra: number = regressedSlos.length - cited.length;

    if (extra > 0) {
      reasons.push(
        `${extra} additional SLO${extra === 1 ? "" : "s"} burning faster`,
      );
    }
  }

  return {
    hasRegression: reasons.length > 0,
    reasons,
    changeImpact,
    regressedSlos,
  };
}

/*
 * Downgrades a Verified verdict to Regressed when collateral side effects
 * were detected, placing the side-effect reasons first in productionSummary
 * so truncation to MAX_PRODUCTION_SUMMARY_LENGTH never hides them.
 * Non-Verified verdicts and clean assessments pass through untouched.
 */
export function applySideEffectAssessment(data: {
  verdict: FixProductionVerdict;
  assessment: SideEffectGuardAssessment;
  deployLabel: string;
}): GuardedFixProductionVerdict {
  if (
    data.verdict.status !== FixProductionStatus.Verified ||
    !data.assessment.hasRegression
  ) {
    return data.verdict;
  }

  const reasonText: string = data.assessment.reasons.join("; ");
  const prefix: string = `Regressed due to collateral side effects after ${data.deployLabel} shipped the fix: ${reasonText}.`;
  const targetSummary: string = data.verdict.summary.trim();
  const combined: string = targetSummary
    ? `${prefix} (Target check passed: ${targetSummary})`
    : prefix;

  const fitted: FixProductionVerdict = fitVerdict({
    status: FixProductionStatus.Regressed,
    summary: combined,
  });

  return {
    ...fitted,
    sideEffectRegressed: true,
    sideEffectReasons: data.assessment.reasons,
  };
}

function readFiniteNumber(value: unknown): number | null {
  if (typeof value === "number") {
    return Number.isFinite(value) ? value : null;
  }

  if (typeof value === "string" && value.trim() !== "") {
    const parsed: number = Number(value);

    return Number.isFinite(parsed) ? parsed : null;
  }

  return null;
}

export default class FixProductionSideEffectGuard {
  /*
   * Guards a verdict before FixProductionVerifier (or any FixWatch) settles
   * it. Only runs when verdict.status === Verified and at least one service
   * or monitor scope exists. Never throws: reader failures log a warning and
   * leave the Verified verdict intact.
   */
  @CaptureSpan()
  public static async guardVerdict(
    input: SideEffectGuardInput,
  ): Promise<GuardedFixProductionVerdict> {
    if (input.verdict.status !== FixProductionStatus.Verified) {
      return input.verdict;
    }

    const hasService: boolean = Boolean(input.serviceId);
    const hasMonitors: boolean = Boolean(
      input.monitorIds && input.monitorIds.length > 0,
    );

    if (!hasService && !hasMonitors) {
      return input.verdict;
    }

    try {
      const signals: SideEffectGuardSignals =
        await FixProductionSideEffectGuard.readSignals({
          projectId: input.projectId,
          serviceId: input.serviceId,
          monitorIds: input.monitorIds,
          shipped: input.shipped,
          now: input.now,
          excludeExceptionFingerprints: input.excludeExceptionFingerprints,
        });
      const assessment: SideEffectGuardAssessment = assessSideEffects(signals);

      return applySideEffectAssessment({
        verdict: input.verdict,
        assessment,
        deployLabel: describeDeploy({
          version: input.shipped.deployedVersion,
          commitSha: input.shipped.deployedCommitSha,
        }),
      });
    } catch (error) {
      logger.warn(
        `Fix verification side-effect guardrail failed for project ${input.projectId.toString()}; leaving Verified verdict untouched: ${error}`,
      );
      return input.verdict;
    }
  }

  /*
   * Reads service-wide telemetry and SLO burn-rate signals around the deploy.
   * Each signal group fails open independently (logging a warning) so a single
   * unavailable store cannot crash verification or blind the other signals.
   */
  public static async readSignals(data: {
    projectId: ObjectID;
    serviceId?: ObjectID | undefined;
    monitorIds?: Array<ObjectID> | undefined;
    shipped: SideEffectDeployInfo;
    now: Date;
    excludeExceptionFingerprints?: Array<string> | undefined;
  }): Promise<SideEffectGuardSignals> {
    const windows: SideEffectGuardWindows = computeGuardWindows({
      shipped: data.shipped,
      now: data.now,
    });

    const [windowStats, newExceptionTypes, sloBurns]: [
      {
        before?: ChangeWindowStats | undefined;
        after?: ChangeWindowStats | undefined;
      },
      Array<NewExceptionType>,
      Array<SloBurnComparison>,
    ] = await Promise.all([
      data.serviceId
        ? FixProductionSideEffectGuard.readWindowStatsPairSafe({
            projectId: data.projectId,
            serviceId: data.serviceId,
            windows,
          })
        : Promise.resolve({}),
      data.serviceId && data.shipped.deployedVersion
        ? FixProductionSideEffectGuard.readNewExceptionTypesSafe({
            projectId: data.projectId,
            serviceId: data.serviceId,
            version: data.shipped.deployedVersion,
            firstSeenFrom: windows.newExceptionFirstSeenFrom,
            firstSeenTo: windows.newExceptionFirstSeenTo,
            excludeFingerprints: data.excludeExceptionFingerprints,
          })
        : Promise.resolve([]),
      FixProductionSideEffectGuard.readSloBurnComparisonsSafe({
        projectId: data.projectId,
        serviceId: data.serviceId,
        monitorIds: data.monitorIds,
        windows,
      }),
    ]);

    return {
      before: windowStats.before,
      after: windowStats.after,
      newExceptionTypes,
      version: data.shipped.deployedVersion,
      sloBurns,
    };
  }

  /*
   * Reads symmetric before/after service-wide span counts, p99 latency, and
   * exception counts. Both windows are read together so a failed read on one
   * side can never be compared as 0 against a real reading on the other.
   */
  public static async readWindowStatsPair(data: {
    projectId: ObjectID;
    serviceId: ObjectID;
    windows: SideEffectGuardWindows;
  }): Promise<{
    before?: ChangeWindowStats | undefined;
    after?: ChangeWindowStats | undefined;
  }> {
    if (
      data.windows.durationMinutes <
      CHANGE_IMPACT_THRESHOLDS.minAfterWindowMinutes
    ) {
      return {};
    }

    const serviceIdStr: string = data.serviceId.toString();

    const readFacetEnd: (start: Date, end: Date) => Date = (
      start: Date,
      end: Date,
    ): Date => {
      const candidate: Date = OneUptimeDate.addRemoveMinutes(end, -1);

      return candidate.getTime() >= start.getTime() ? candidate : start;
    };

    const [beforeCounts, afterCounts, beforeLatency, afterLatency]: [
      { serviceCounts: Map<string, number>; statusCounts: Map<string, number> },
      { serviceCounts: Map<string, number>; statusCounts: Map<string, number> },
      ServiceLatencyProfile,
      ServiceLatencyProfile,
    ] = await Promise.all([
      TraceAggregationService.getResourceFacetCounts({
        projectId: data.projectId,
        startTime: data.windows.beforeStart,
        endTime: readFacetEnd(data.windows.beforeStart, data.windows.beforeEnd),
        facetKeys: [],
        serviceIds: [data.serviceId],
      }),
      TraceAggregationService.getResourceFacetCounts({
        projectId: data.projectId,
        startTime: data.windows.afterStart,
        endTime: readFacetEnd(data.windows.afterStart, data.windows.afterEnd),
        facetKeys: [],
        serviceIds: [data.serviceId],
      }),
      TraceAggregationService.getServiceLatencyProfile({
        projectId: data.projectId,
        startTime: data.windows.beforeStart,
        endTime: data.windows.beforeEnd,
        limit: 1,
        serviceIds: [data.serviceId],
      }),
      TraceAggregationService.getServiceLatencyProfile({
        projectId: data.projectId,
        startTime: data.windows.afterStart,
        endTime: data.windows.afterEnd,
        limit: 1,
        serviceIds: [data.serviceId],
      }),
    ]);

    const [beforeExceptions, afterExceptions]: [number, number] =
      await FixProductionSideEffectGuard.readExceptionCountPairSafe({
        projectId: data.projectId,
        serviceId: data.serviceId,
        windows: data.windows,
      });

    const sumSpans: (statusCounts: Map<string, number>) => number = (
      statusCounts: Map<string, number>,
    ): number => {
      let total: number = 0;

      for (const count of statusCounts.values()) {
        total += count;
      }

      return total;
    };

    const beforeLatencyRow: ServiceLatencyProfileRow | undefined =
      beforeLatency.isPartial
        ? undefined
        : beforeLatency.rows.find((row: ServiceLatencyProfileRow): boolean => {
            return row.primaryEntityId === serviceIdStr;
          });
    const afterLatencyRow: ServiceLatencyProfileRow | undefined =
      afterLatency.isPartial
        ? undefined
        : afterLatency.rows.find((row: ServiceLatencyProfileRow): boolean => {
            return row.primaryEntityId === serviceIdStr;
          });

    /*
     * Only compare p99 when both windows produced non-partial latency rows;
     * otherwise zero both so a missing/partial baseline cannot look like a
     * 0 ms -> X ms spike.
     */
    const canCompareP99: boolean = Boolean(beforeLatencyRow && afterLatencyRow);

    return {
      before: {
        durationMinutes: data.windows.durationMinutes,
        spanCount: sumSpans(beforeCounts.statusCounts),
        errorSpanCount:
          beforeCounts.statusCounts.get(String(SpanStatus.Error)) || 0,
        p99Ms: canCompareP99 ? beforeLatencyRow!.p99DurationMs : 0,
        exceptionCount: beforeExceptions,
      },
      after: {
        durationMinutes: data.windows.durationMinutes,
        spanCount: sumSpans(afterCounts.statusCounts),
        errorSpanCount:
          afterCounts.statusCounts.get(String(SpanStatus.Error)) || 0,
        p99Ms: canCompareP99 ? afterLatencyRow!.p99DurationMs : 0,
        exceptionCount: afterExceptions,
      },
    };
  }

  /*
   * Exception types first seen in the deployed version around/after deploy,
   * excluding any fingerprints belonging to the fix's own target exception.
   */
  public static async readNewExceptionTypes(data: {
    projectId: ObjectID;
    serviceId: ObjectID;
    version?: string | undefined;
    firstSeenFrom: Date;
    firstSeenTo: Date;
    excludeFingerprints?: Array<string> | undefined;
  }): Promise<Array<NewExceptionType>> {
    if (!data.version) {
      return [];
    }

    const exceptions: Array<TelemetryException> =
      await TelemetryExceptionService.findBy({
        query: {
          projectId: data.projectId,
          primaryEntityId: data.serviceId,
          firstSeenInRelease: data.version,
          firstSeenAt: new InBetween(data.firstSeenFrom, data.firstSeenTo),
        } as never,
        select: {
          exceptionType: true,
          message: true,
          occuranceCount: true,
          fingerprint: true,
        },
        sort: { occuranceCount: SortOrder.Descending } as never,
        limit: SIDE_EFFECT_GUARD_THRESHOLDS.maxNewExceptionsRead,
        skip: 0,
        props: { isRoot: true },
      });

    const excluded: Set<string> = new Set<string>(
      (data.excludeFingerprints || []).filter((fp: string): boolean => {
        return fp.length > 0;
      }),
    );

    return exceptions
      .filter((exception: TelemetryException): boolean => {
        return !exception.fingerprint || !excluded.has(exception.fingerprint);
      })
      .map((exception: TelemetryException): NewExceptionType => {
        return {
          exceptionType: exception.exceptionType || "",
          message: exception.message || "",
          occurrenceCount: Number(exception.occuranceCount || 0),
        };
      });
  }

  /*
   * Enabled, non-archived SLOs covering the fix's service and/or monitors,
   * paired with their average burn rate in the before vs. after windows from
   * SloHistory.
   */
  public static async readSloBurnComparisons(data: {
    projectId: ObjectID;
    serviceId?: ObjectID | undefined;
    monitorIds?: Array<ObjectID> | undefined;
    windows: SideEffectGuardWindows;
  }): Promise<Array<SloBurnComparison>> {
    if (
      data.windows.durationMinutes <
      CHANGE_IMPACT_THRESHOLDS.minAfterWindowMinutes
    ) {
      return [];
    }

    const hasService: boolean = Boolean(data.serviceId);
    const hasMonitors: boolean = Boolean(
      data.monitorIds && data.monitorIds.length > 0,
    );

    if (!hasService && !hasMonitors) {
      return [];
    }

    const baseQuery: Record<string, unknown> = {
      projectId: data.projectId,
      isEnabled: true,
      isArchived: false,
    };
    const select: Record<string, unknown> = {
      _id: true,
      name: true,
    };

    const [serviceSlos, monitorSlos]: [
      Array<ServiceLevelObjective>,
      Array<ServiceLevelObjective>,
    ] = await Promise.all([
      data.serviceId
        ? ServiceLevelObjectiveService.findBy({
            query: {
              ...baseQuery,
              services: QueryHelper.inRelationArray([data.serviceId]),
            } as never,
            select: select as never,
            sort: { name: SortOrder.Ascending },
            limit: SIDE_EFFECT_GUARD_THRESHOLDS.maxSlosChecked,
            skip: 0,
            props: { isRoot: true },
          })
        : Promise.resolve([]),
      hasMonitors
        ? ServiceLevelObjectiveService.findBy({
            query: {
              ...baseQuery,
              monitors: QueryHelper.inRelationArray(data.monitorIds!),
            } as never,
            select: select as never,
            sort: { name: SortOrder.Ascending },
            limit: SIDE_EFFECT_GUARD_THRESHOLDS.maxSlosChecked,
            skip: 0,
            props: { isRoot: true },
          })
        : Promise.resolve([]),
    ]);

    const slosById: Map<string, { id: ObjectID; name: string }> = new Map<
      string,
      { id: ObjectID; name: string }
    >();

    for (const slo of [...serviceSlos, ...monitorSlos]) {
      const idStr: string = slo.id?.toString() || String(slo._id || "");

      if (!idStr || slosById.has(idStr)) {
        continue;
      }

      if (slosById.size >= SIDE_EFFECT_GUARD_THRESHOLDS.maxSlosChecked) {
        break;
      }

      slosById.set(idStr, {
        id: slo.id || new ObjectID(idStr),
        name: slo.name || "",
      });
    }

    if (slosById.size === 0) {
      return [];
    }

    const sloIds: Array<ObjectID> = Array.from(slosById.values()).map(
      (entry: { id: ObjectID; name: string }): ObjectID => {
        return entry.id;
      },
    );

    const statement: Statement =
      FixProductionSideEffectGuard.buildSloBurnComparisonStatement({
        projectId: data.projectId,
        sloIds,
        windows: data.windows,
      });

    const result: Results = await SloHistoryService.executeQuery(statement);
    const response: DbJSONResponse = await result.json<{
      data?: Array<JSONObject>;
    }>();
    const rows: Array<JSONObject> = response.data || [];

    const bySloId: Map<string, JSONObject> = new Map<string, JSONObject>();

    for (const row of rows) {
      const id: string = String(row["sloId"] || "");

      if (id) {
        bySloId.set(id, row);
      }
    }

    const comparisons: Array<SloBurnComparison> = [];

    for (const [idStr, slo] of slosById.entries()) {
      const row: JSONObject | undefined = bySloId.get(idStr);

      if (!row) {
        comparisons.push({
          sloId: idStr,
          sloName: slo.name,
          burnRateBefore: null,
          burnRateAfter: null,
          samplesBefore: 0,
          samplesAfter: 0,
        });
        continue;
      }

      const samplesBefore: number = Number(row["beforeCnt"] || 0);
      const samplesAfter: number = Number(row["afterCnt"] || 0);

      comparisons.push({
        sloId: idStr,
        sloName: slo.name,
        burnRateBefore:
          samplesBefore > 0 ? readFiniteNumber(row["beforeBurn"]) : null,
        burnRateAfter:
          samplesAfter > 0 ? readFiniteNumber(row["afterBurn"]) : null,
        samplesBefore,
        samplesAfter,
      });
    }

    return comparisons;
  }

  public static buildServiceExceptionCountStatement(data: {
    projectId: ObjectID;
    serviceId: ObjectID;
    start: Date;
    end: Date;
  }): Statement {
    const statement: Statement = SQL`SELECT count() AS cnt FROM ${AnalyticsTableName.ExceptionInstance} WHERE projectId = ${{
      type: TableColumnType.ObjectID,
      value: data.projectId,
    }} AND time >= ${{
      type: TableColumnType.Date,
      value: data.start,
    }} AND time < ${{
      type: TableColumnType.Date,
      value: data.end,
    }} AND retentionDate >= now() AND primaryEntityId = ${{
      type: TableColumnType.ObjectID,
      value: data.serviceId,
    }}`;

    statement.append(` AND ${EXCEPTION_ORIGINALS_SQL}`);
    statement.append(FixProductionSideEffectGuard.querySettings());

    return statement;
  }

  /*
   * Deduplicates ReplacingMergeTree rows by (sloId, bucketStart) using
   * argMax(value, version), then averages burn.rate across the symmetric
   * before [beforeStart, beforeEnd) and after [afterStart, afterEnd) windows
   * in a single ClickHouse pass.
   */
  public static buildSloBurnComparisonStatement(data: {
    projectId: ObjectID;
    sloIds: Array<ObjectID>;
    windows: SideEffectGuardWindows;
  }): Statement {
    const statement: Statement = SQL`SELECT sloId, avgIf(val, bucketStart >= ${{
      type: TableColumnType.Date,
      value: data.windows.beforeStart,
    }} AND bucketStart < ${{
      type: TableColumnType.Date,
      value: data.windows.beforeEnd,
    }}) AS beforeBurn, countIf(bucketStart >= ${{
      type: TableColumnType.Date,
      value: data.windows.beforeStart,
    }} AND bucketStart < ${{
      type: TableColumnType.Date,
      value: data.windows.beforeEnd,
    }}) AS beforeCnt, avgIf(val, bucketStart >= ${{
      type: TableColumnType.Date,
      value: data.windows.afterStart,
    }} AND bucketStart < ${{
      type: TableColumnType.Date,
      value: data.windows.afterEnd,
    }}) AS afterBurn, countIf(bucketStart >= ${{
      type: TableColumnType.Date,
      value: data.windows.afterStart,
    }} AND bucketStart < ${{
      type: TableColumnType.Date,
      value: data.windows.afterEnd,
    }}) AS afterCnt FROM (SELECT sloId, bucketStart, argMax(value, version) AS val FROM ${AnalyticsTableName.SloHistory} WHERE projectId = ${{
      type: TableColumnType.ObjectID,
      value: data.projectId,
    }} AND sloId IN (${{
      type: TableColumnType.ObjectID,
      value: new Includes(data.sloIds),
    }}) AND metricName = ${{
      type: TableColumnType.Text,
      value: SloHistoryMetricName.BurnRate,
    }} AND bucketStart >= ${{
      type: TableColumnType.Date,
      value: data.windows.beforeStart,
    }} AND bucketStart < ${{
      type: TableColumnType.Date,
      value: data.windows.afterEnd,
    }} GROUP BY sloId, bucketStart) GROUP BY sloId`;

    statement.append(FixProductionSideEffectGuard.querySettings());

    return statement;
  }

  private static async readWindowStatsPairSafe(data: {
    projectId: ObjectID;
    serviceId: ObjectID;
    windows: SideEffectGuardWindows;
  }): Promise<{
    before?: ChangeWindowStats | undefined;
    after?: ChangeWindowStats | undefined;
  }> {
    try {
      return await FixProductionSideEffectGuard.readWindowStatsPair(data);
    } catch (error) {
      logger.warn(
        `Fix verification side-effect guardrail: could not read service-wide span stats for service ${data.serviceId.toString()} (project ${data.projectId.toString()}): ${error}`,
      );
      return {};
    }
  }

  private static async readExceptionCountPairSafe(data: {
    projectId: ObjectID;
    serviceId: ObjectID;
    windows: SideEffectGuardWindows;
  }): Promise<[number, number]> {
    try {
      const readCount: (start: Date, end: Date) => Promise<number> = async (
        start: Date,
        end: Date,
      ): Promise<number> => {
        const result: Results = await ExceptionInstanceService.executeQuery(
          FixProductionSideEffectGuard.buildServiceExceptionCountStatement({
            projectId: data.projectId,
            serviceId: data.serviceId,
            start,
            end,
          }),
        );
        const response: DbJSONResponse = await result.json<{
          data?: Array<JSONObject>;
        }>();
        const rows: Array<JSONObject> = response.data || [];

        return Number(rows[0]?.["cnt"] || 0);
      };

      return await Promise.all([
        readCount(data.windows.beforeStart, data.windows.beforeEnd),
        readCount(data.windows.afterStart, data.windows.afterEnd),
      ]);
    } catch (error) {
      logger.warn(
        `Fix verification side-effect guardrail: could not read service-wide exception counts for service ${data.serviceId.toString()} (project ${data.projectId.toString()}): ${error}`,
      );
      // Return equal zeros so a failed exception count read never triggers a false spike.
      return [0, 0];
    }
  }

  private static async readNewExceptionTypesSafe(data: {
    projectId: ObjectID;
    serviceId: ObjectID;
    version?: string | undefined;
    firstSeenFrom: Date;
    firstSeenTo: Date;
    excludeFingerprints?: Array<string> | undefined;
  }): Promise<Array<NewExceptionType>> {
    try {
      return await FixProductionSideEffectGuard.readNewExceptionTypes(data);
    } catch (error) {
      logger.warn(
        `Fix verification side-effect guardrail: could not read new exception types for service ${data.serviceId.toString()} (project ${data.projectId.toString()}): ${error}`,
      );
      return [];
    }
  }

  private static async readSloBurnComparisonsSafe(data: {
    projectId: ObjectID;
    serviceId?: ObjectID | undefined;
    monitorIds?: Array<ObjectID> | undefined;
    windows: SideEffectGuardWindows;
  }): Promise<Array<SloBurnComparison>> {
    try {
      return await FixProductionSideEffectGuard.readSloBurnComparisons(data);
    } catch (error) {
      logger.warn(
        `Fix verification side-effect guardrail: could not read SLO burn-rate comparisons for project ${data.projectId.toString()}: ${error}`,
      );
      return [];
    }
  }

  private static querySettings(): string {
    return getQuerySettings({
      maxExecutionTimeInSeconds: FIX_TELEMETRY_READ_SECONDS,
      timeoutOverflowMode: "throw",
      boundScanMemory: true,
    });
  }
}
